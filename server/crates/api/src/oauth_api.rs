//! Google / GitHub login (RHEA-827): provider configuration, the authorization flow and
//! account linking.
//!
//! - Third-party login never creates users and never links by e-mail: an account must be
//!   linked by its logged-in owner first.
//! - `state` is single-use and bound to the browser that started the flow by a cookie; the
//!   provider leg uses PKCE S256.
//! - The browser only ever carries a single-use exchange code. Tokens are returned by
//!   `POST /api/auth/oauth/exchange`, which also needs the flow cookie (web) or the app's PKCE
//!   verifier (Android). Links are written there too, for the authenticated initiator only, so
//!   a forwarded authorization link cannot attach someone else's Google / GitHub account.
//!
//! Pending flows live in memory, like TOTP tickets: a restart only means starting over.
use crate::auth::*;
use crate::auth_api::{create_session, public_base, ua, TokenPair};
use crate::error::ApiError;
use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Extension, Json,
};
use data_encoding::BASE64URL_NOPAD;
use drivehub_core::{acl, crypto::MasterKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

pub const PROVIDERS: [&str; 2] = ["github", "google"];
const STATE_TTL: Duration = Duration::from_secs(600);
const EXCHANGE_TTL: Duration = Duration::from_secs(90);
const TICKET_TTL: Duration = Duration::from_secs(60);
const MAX_PENDING: usize = 10_000;
const MAX_STATES_PER_IP: usize = 100;
/// Fixed Android return address; callers can never choose one.
const ANDROID_CALLBACK: &str = "drivehub://oauth/callback";
const COOKIE_PATH: &str = "/api/auth/oauth";

// ---------------------------------------------------------------- errors

/// Stable error codes. Clients map these to text; the English message is only a fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    InvalidRequest,
    UnknownProvider,
    ProviderDisabled,
    StateInvalid,
    Cancelled,
    ProviderError,
    RedirectMismatch,
    ExchangeFailed,
    CodeInvalid,
    TicketInvalid,
    NotLinked,
    AccountDisabled,
    IdentityInUse,
    AlreadyLinked,
    IdentityNotFound,
    LastLoginMethod,
    LoginRequired,
    SessionRequired,
    TooManyRequests,
    ConfigIncomplete,
    ConfigChanged,
    Internal,
}

impl Code {
    fn parts(self) -> (StatusCode, &'static str, &'static str) {
        use StatusCode as S;
        match self {
            Code::InvalidRequest => (S::BAD_REQUEST, "OAUTH_INVALID_REQUEST", "invalid request"),
            Code::UnknownProvider => (
                S::NOT_FOUND,
                "OAUTH_UNKNOWN_PROVIDER",
                "unknown oauth provider",
            ),
            Code::ProviderDisabled => (
                S::NOT_FOUND,
                "OAUTH_PROVIDER_DISABLED",
                "oauth provider not enabled",
            ),
            Code::StateInvalid => (
                S::BAD_REQUEST,
                "OAUTH_STATE_INVALID",
                "invalid or expired authorization flow",
            ),
            Code::Cancelled => (S::BAD_REQUEST, "OAUTH_CANCELLED", "authorization cancelled"),
            Code::ProviderError => (
                S::BAD_GATEWAY,
                "OAUTH_PROVIDER_ERROR",
                "provider returned an error",
            ),
            Code::RedirectMismatch => (
                S::BAD_GATEWAY,
                "OAUTH_REDIRECT_MISMATCH",
                "callback address not registered at the provider",
            ),
            Code::ExchangeFailed => (
                S::BAD_GATEWAY,
                "OAUTH_EXCHANGE_FAILED",
                "could not verify the account with the provider",
            ),
            Code::CodeInvalid => (
                S::BAD_REQUEST,
                "OAUTH_CODE_INVALID",
                "invalid or expired exchange code",
            ),
            Code::TicketInvalid => (
                S::BAD_REQUEST,
                "OAUTH_TICKET_INVALID",
                "invalid or expired link ticket",
            ),
            Code::NotLinked => (
                S::FORBIDDEN,
                "OAUTH_NOT_LINKED",
                "this external account is not linked",
            ),
            Code::AccountDisabled => (S::FORBIDDEN, "OAUTH_ACCOUNT_DISABLED", "account disabled"),
            Code::IdentityInUse => (
                S::CONFLICT,
                "OAUTH_IDENTITY_IN_USE",
                "this external account is linked to another user",
            ),
            Code::AlreadyLinked => (
                S::CONFLICT,
                "OAUTH_PROVIDER_ALREADY_LINKED",
                "an account of this provider is already linked",
            ),
            Code::IdentityNotFound => (
                S::NOT_FOUND,
                "OAUTH_IDENTITY_NOT_FOUND",
                "no linked account of this provider",
            ),
            Code::LastLoginMethod => (
                S::CONFLICT,
                "OAUTH_LAST_LOGIN_METHOD",
                "cannot remove the last login method; set a password first",
            ),
            Code::LoginRequired => (S::UNAUTHORIZED, "OAUTH_LOGIN_REQUIRED", "login required"),
            Code::SessionRequired => (
                S::FORBIDDEN,
                "OAUTH_SESSION_REQUIRED",
                "API tokens and app passwords cannot manage login methods",
            ),
            Code::TooManyRequests => (
                S::TOO_MANY_REQUESTS,
                "OAUTH_TOO_MANY_REQUESTS",
                "too many pending authorizations",
            ),
            Code::ConfigIncomplete => (
                S::BAD_REQUEST,
                "OAUTH_CONFIG_INCOMPLETE",
                "client id and client secret are required",
            ),
            Code::ConfigChanged => (
                S::CONFLICT,
                "OAUTH_CONFIG_CHANGED",
                "configuration changed during the check",
            ),
            Code::Internal => (S::INTERNAL_SERVER_ERROR, "OAUTH_INTERNAL", "internal error"),
        }
    }
    pub fn as_str(self) -> &'static str {
        self.parts().1
    }
}

#[derive(Serialize, ToSchema)]
pub struct OAuthErrorBody {
    pub error: String,
    /// Stable code, e.g. `OAUTH_NOT_LINKED`.
    pub code: String,
}

pub enum Fail {
    Code(Code),
    Api(ApiError),
}
impl From<Code> for Fail {
    fn from(c: Code) -> Self {
        Fail::Code(c)
    }
}
impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Self {
        Fail::Api(e)
    }
}
impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Fail::Api(e.into())
    }
}
impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        Fail::Api(e.into())
    }
}
impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Fail::Api(e) => e.into_response(),
            Fail::Code(c) => {
                let (status, code, msg) = c.parts();
                let body = OAuthErrorBody {
                    error: msg.into(),
                    code: code.into(),
                };
                (status, Json(body)).into_response()
            }
        }
    }
}
impl Fail {
    /// Code for a browser redirect; unexpected errors are logged, not shown.
    fn redirect_code(self) -> Code {
        match self {
            Fail::Code(c) => c,
            Fail::Api(e) => {
                tracing::error!(error = %e.1, "oauth flow failed");
                Code::Internal
            }
        }
    }
}
type Res<T> = Result<T, Fail>;

// ---------------------------------------------------------------- pending flows

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Web,
    /// The app's own S256 challenge and the opaque state it wants back.
    Android {
        challenge: String,
        app_state: String,
    },
}

#[derive(Debug, Clone)]
pub struct Flow {
    pub provider: String,
    pub link_user: Option<i64>,
    pub target: Target,
    pub redirect_uri: String,
    pub verifier: String,
    /// sha256 of the value in the initiating browser's cookie.
    pub cookie_hash: String,
    pub ip: String,
    pub expires: Instant,
}

#[derive(Debug, Clone)]
pub struct LinkTicket {
    pub provider: String,
    pub user_id: i64,
    pub expires: Instant,
}

#[derive(Debug, Clone)]
pub struct Exchange {
    pub provider: String,
    pub subject: String,
    pub email: Option<String>,
    /// The linking user, or the owner of the identity when logging in.
    pub user_id: i64,
    pub link: bool,
    pub target: Target,
    pub cookie_hash: String,
    pub expires: Instant,
}

pub trait Expires {
    fn expires(&self) -> Instant;
}
macro_rules! expires {
    ($($t:ty),*) => {$(impl Expires for $t { fn expires(&self) -> Instant { self.expires } })*};
}
expires!(Flow, LinkTicket, Exchange);

/// Single-use entries keyed by the sha256 of the secret handed out.
pub struct Pending<T>(pub Mutex<HashMap<String, T>>);

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<T: Expires> Pending<T> {
    fn put(&self, secret: &str, v: T) {
        let mut m = self.0.lock().unwrap();
        let now = Instant::now();
        m.retain(|_, x| x.expires() > now);
        if m.len() >= MAX_PENDING {
            let oldest = m
                .iter()
                .min_by_key(|(_, x)| x.expires())
                .map(|(k, _)| k.clone());
            oldest.and_then(|k| m.remove(&k));
        }
        m.insert(sha256_hex(secret), v);
    }
    /// Removes the entry whatever happens next, so each secret is tried at most once.
    fn take(&self, secret: &str) -> Option<T> {
        let v = self.0.lock().unwrap().remove(&sha256_hex(secret))?;
        (v.expires() > Instant::now()).then_some(v)
    }
}

#[derive(Debug, Clone)]
struct Check {
    code: String,
    at: i64,
}

/// Provider configuration and pending flows (part of [`Auth`]).
pub struct OAuth {
    /// Endpoints plus environment credentials (blank when not set) per provider.
    base: RwLock<HashMap<String, OAuthProvider>>,
    /// Providers that can be used right now.
    active: RwLock<HashMap<String, OAuthProvider>>,
    /// Check results of environment credentials (those have no database row).
    env_checks: Mutex<HashMap<String, Check>>,
    write_lock: tokio::sync::Mutex<()>,
    pub flows: Pending<Flow>,
    pub tickets: Pending<LinkTicket>,
    pub exchanges: Pending<Exchange>,
}

fn configured(p: &OAuthProvider) -> bool {
    !p.client_id.is_empty() && !p.client_secret.is_empty()
}

impl OAuth {
    pub fn from_env() -> Self {
        let base: HashMap<_, _> = PROVIDERS
            .iter()
            .filter_map(|n| Some((n.to_string(), OAuthProvider::from_env(n)?)))
            .collect();
        Self {
            active: RwLock::new(
                base.iter()
                    .filter(|(_, p)| configured(p))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
            base: RwLock::new(base),
            env_checks: Mutex::default(),
            write_lock: tokio::sync::Mutex::new(()),
            flows: Pending::default(),
            tickets: Pending::default(),
            exchanges: Pending::default(),
        }
    }

    pub fn active_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.active.read().unwrap().keys().cloned().collect();
        v.sort();
        v
    }
    fn active(&self, name: &str) -> Res<OAuthProvider> {
        self.active
            .read()
            .unwrap()
            .get(name)
            .cloned()
            .ok_or(Fail::Code(Code::ProviderDisabled))
    }
    fn base(&self, name: &str) -> Res<OAuthProvider> {
        self.base
            .read()
            .unwrap()
            .get(name)
            .cloned()
            .ok_or(Fail::Code(Code::UnknownProvider))
    }
    fn set_active(&self, name: &str, p: Option<OAuthProvider>) {
        let mut m = self.active.write().unwrap();
        match p {
            Some(p) => m.insert(name.into(), p),
            None => m.remove(name),
        };
    }
    /// Replaces the environment configuration of a provider (tests).
    pub fn set_env_provider(&self, p: OAuthProvider) {
        self.set_active(&p.name, configured(&p).then(|| p.clone()));
        self.base.write().unwrap().insert(p.name.clone(), p);
    }

    /// Applies database configuration on top of the environment.
    pub async fn load_db(&self, db: &SqlitePool, crypto: &MasterKey) -> sqlx::Result<()> {
        for name in PROVIDERS {
            if let Some(row) = Row::load(db, name).await? {
                if let Ok(base) = self.base(name) {
                    self.set_active(name, row.active(base, crypto));
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- stored configuration

#[derive(Debug, Clone, sqlx::FromRow)]
struct Row {
    enabled: bool,
    client_id: String,
    client_secret: Option<String>,
    last_check_code: Option<String>,
    last_check_at: Option<i64>,
    updated_at: i64,
}

impl Row {
    async fn load(db: &SqlitePool, name: &str) -> sqlx::Result<Option<Self>> {
        sqlx::query_as(
            "SELECT enabled, client_id, client_secret, last_check_code, last_check_at, updated_at \
             FROM oauth_providers WHERE provider = ?",
        )
        .bind(name)
        .fetch_optional(db)
        .await
    }
    /// None when no secret is stored or it cannot be decrypted (master key changed).
    fn secret(&self, crypto: &MasterKey) -> Option<String> {
        match crypto.decrypt(self.client_secret.as_deref()?) {
            Ok(s) => Some(s).filter(|s| !s.is_empty()),
            Err(e) => {
                tracing::warn!(error = %e, "stored oauth client secret is unreadable");
                None
            }
        }
    }
    fn credentials(&self, base: OAuthProvider, crypto: &MasterKey) -> Option<OAuthProvider> {
        let p = OAuthProvider {
            client_id: self.client_id.clone(),
            client_secret: self.secret(crypto)?,
            ..base
        };
        configured(&p).then_some(p)
    }
    fn active(&self, base: OAuthProvider, crypto: &MasterKey) -> Option<OAuthProvider> {
        self.enabled
            .then(|| self.credentials(base, crypto))
            .flatten()
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OAuthCheckResult {
    /// CREDENTIALS_OK | INVALID_CREDENTIALS | REDIRECT_MISMATCH | UNREACHABLE | UNEXPECTED_RESPONSE
    pub code: String,
    pub at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OAuthProviderConfig {
    pub provider: String,
    /// Where the effective configuration comes from: database | env | none
    pub source: String,
    pub enabled: bool,
    /// Enabled with complete, readable credentials.
    pub active: bool,
    pub client_id: String,
    pub secret_set: bool,
    /// A secret is stored but cannot be decrypted; it has to be entered again.
    pub secret_unreadable: bool,
    pub env_configured: bool,
    /// Callback address to register at the provider.
    pub callback_url: String,
    pub console_url: String,
    pub last_check: Option<OAuthCheckResult>,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OAuthProvidersResp {
    /// False when `DRIVEHUB_PUBLIC_URL` is unset and addresses follow the request host.
    pub public_url_configured: bool,
    pub providers: Vec<OAuthProviderConfig>,
}

#[derive(Deserialize, ToSchema)]
pub struct OAuthProviderBody {
    pub enabled: bool,
    pub client_id: String,
    /// Omit or leave blank to keep the current secret.
    pub client_secret: Option<String>,
}

fn callback_url(st: &AppState, h: &HeaderMap, name: &str) -> String {
    format!("{}/api/auth/oauth/{name}/callback", public_base(st, h))
}

async fn describe(st: &AppState, h: &HeaderMap, name: &str) -> Res<OAuthProviderConfig> {
    let oauth = &st.auth.oauth;
    let base = oauth.base(name)?;
    let env = configured(&base);
    let row = Row::load(&st.db, name).await?;
    let env_check = oauth.env_checks.lock().unwrap().get(name).cloned();
    let (source, enabled, client_id, secret_set, unreadable, check, updated_at) = match row {
        Some(r) => {
            let stored = r.client_secret.is_some();
            let readable = r.secret(&st.crypto).is_some();
            (
                "database",
                r.enabled,
                r.client_id,
                stored,
                stored && !readable,
                r.last_check_code
                    .zip(r.last_check_at)
                    .map(|(code, at)| Check { code, at }),
                Some(r.updated_at),
            )
        }
        None if env => ("env", true, base.client_id, true, false, env_check, None),
        None => ("none", false, String::new(), false, false, None, None),
    };
    Ok(OAuthProviderConfig {
        provider: name.into(),
        source: source.into(),
        enabled,
        active: oauth.active(name).is_ok(),
        client_id,
        secret_set,
        secret_unreadable: unreadable,
        env_configured: env,
        callback_url: callback_url(st, h, name),
        console_url: match name {
            "github" => "https://github.com/settings/developers",
            _ => "https://console.cloud.google.com/apis/credentials",
        }
        .into(),
        last_check: check.map(|c| OAuthCheckResult {
            code: c.code,
            at: c.at,
        }),
        updated_at,
    })
}

/// Third-party login configuration (admin). Secrets are never returned.
#[utoipa::path(get, path = "/api/admin/oauth/providers", responses((status = 200, body = OAuthProvidersResp)))]
pub async fn admin_list(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> Res<Json<OAuthProvidersResp>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let mut providers = Vec::new();
    for name in PROVIDERS {
        providers.push(describe(&st, &headers, name).await?);
    }
    Ok(Json(OAuthProvidersResp {
        public_url_configured: st.auth.public_url.is_some(),
        providers,
    }))
}

/// Saves a provider and applies it immediately (admin). Overrides environment variables.
#[utoipa::path(put, path = "/api/admin/oauth/providers/{provider}", params(("provider" = String, Path)), request_body = OAuthProviderBody, responses((status = 200, body = OAuthProviderConfig), (status = 400, body = OAuthErrorBody)))]
pub async fn admin_save(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(b): Json<OAuthProviderBody>,
) -> Res<Json<OAuthProviderConfig>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let oauth = &st.auth.oauth;
    let base = oauth.base(&name)?;
    let client_id = b.client_id.trim().to_string();
    let new_secret = b.client_secret.as_deref().map(str::trim).unwrap_or("");
    if [client_id.as_str(), new_secret]
        .iter()
        .any(|v| v.len() > 512 || v.chars().any(|c| c.is_control() || c.is_whitespace()))
    {
        return Err(Code::InvalidRequest.into());
    }
    let _guard = oauth.write_lock.lock().await;
    let old = Row::load(&st.db, &name).await?;
    let secret = if !new_secret.is_empty() {
        Some(st.crypto.encrypt(new_secret)?)
    } else if let Some(o) = &old {
        o.client_secret.clone()
    } else if configured(&base) && client_id == base.client_id {
        // First save on top of the environment without retyping its secret.
        Some(st.crypto.encrypt(&base.client_secret)?)
    } else {
        None
    };
    let mut row = Row {
        enabled: b.enabled,
        client_id,
        client_secret: secret,
        last_check_code: None,
        last_check_at: None,
        updated_at: now(),
    };
    if row.enabled && row.credentials(base.clone(), &st.crypto).is_none() {
        return Err(Code::ConfigIncomplete.into());
    }
    if let Some(o) = old {
        if o.client_id == row.client_id && o.client_secret == row.client_secret {
            row.last_check_code = o.last_check_code;
            row.last_check_at = o.last_check_at;
        }
    }
    sqlx::query(
        "INSERT OR REPLACE INTO oauth_providers \
         (provider, enabled, client_id, client_secret, last_check_code, last_check_at, updated_at) \
         VALUES (?,?,?,?,?,?,?)",
    )
    .bind(&name)
    .bind(row.enabled)
    .bind(&row.client_id)
    .bind(&row.client_secret)
    .bind(&row.last_check_code)
    .bind(row.last_check_at)
    .bind(row.updated_at)
    .execute(&st.db)
    .await?;
    oauth.set_active(&name, row.active(base, &st.crypto));
    st.audit(
        &p,
        CH_AUTH,
        "oauth_config",
        "",
        true,
        &format!(
            "{name} enabled={} secret_set={} secret_changed={}",
            row.enabled,
            row.client_secret.is_some(),
            !new_secret.is_empty()
        ),
    );
    Ok(Json(describe(&st, &headers, &name).await?))
}

/// Removes the stored configuration; environment variables apply again if set (admin).
#[utoipa::path(delete, path = "/api/admin/oauth/providers/{provider}", params(("provider" = String, Path)), responses((status = 200, body = OAuthProviderConfig)))]
pub async fn admin_clear(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Res<Json<OAuthProviderConfig>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let oauth = &st.auth.oauth;
    let base = oauth.base(&name)?;
    let _guard = oauth.write_lock.lock().await;
    sqlx::query("DELETE FROM oauth_providers WHERE provider = ?")
        .bind(&name)
        .execute(&st.db)
        .await?;
    oauth.set_active(&name, configured(&base).then_some(base));
    st.audit(
        &p,
        CH_AUTH,
        "oauth_config",
        "",
        true,
        &format!("{name} cleared"),
    );
    Ok(Json(describe(&st, &headers, &name).await?))
}

/// Tests the saved credentials with an invalid authorization code (admin).
#[utoipa::path(post, path = "/api/admin/oauth/providers/{provider}/check", params(("provider" = String, Path)), responses((status = 200, body = OAuthProviderConfig), (status = 400, body = OAuthErrorBody), (status = 409, body = OAuthErrorBody)))]
pub async fn admin_check(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Res<Json<OAuthProviderConfig>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let oauth = &st.auth.oauth;
    let base = oauth.base(&name)?;
    let row = Row::load(&st.db, &name).await?;
    let prov = match &row {
        Some(r) => r.credentials(base, &st.crypto),
        None => configured(&base).then_some(base),
    }
    .ok_or(Code::ConfigIncomplete)?;
    let code = check_credentials(&prov, &callback_url(&st, &headers, &name)).await;

    let _guard = oauth.write_lock.lock().await;
    let at = now();
    let current = Row::load(&st.db, &name).await?;
    match (&row, &current) {
        (Some(a), Some(b)) if a.client_id == b.client_id && a.client_secret == b.client_secret => {
            sqlx::query("UPDATE oauth_providers SET last_check_code = ?, last_check_at = ? WHERE provider = ?")
                .bind(code)
                .bind(at)
                .bind(&name)
                .execute(&st.db)
                .await?;
        }
        (None, None) => {
            let check = Check {
                code: code.into(),
                at,
            };
            oauth.env_checks.lock().unwrap().insert(name.clone(), check);
        }
        _ => return Err(Code::ConfigChanged.into()),
    }
    let ok = code == "CREDENTIALS_OK";
    st.audit(
        &p,
        CH_AUTH,
        "oauth_check",
        "",
        ok,
        &format!("{name} {code}"),
    );
    Ok(Json(describe(&st, &headers, &name).await?))
}

// ---------------------------------------------------------------- provider requests

fn http() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("DriveHub")
        .build()
}

fn token_request(
    http: &reqwest::Client,
    prov: &OAuthProvider,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> reqwest::RequestBuilder {
    http.post(&prov.token_url)
        .header("accept", "application/json")
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", &prov.client_id),
            ("client_secret", &prov.client_secret),
            ("code_verifier", verifier),
        ])
}

async fn check_credentials(prov: &OAuthProvider, redirect_uri: &str) -> &'static str {
    let Ok(http) = http() else {
        return "UNREACHABLE";
    };
    let verifier = random_token(32);
    let req = token_request(
        &http,
        prov,
        "drivehub-config-check",
        redirect_uri,
        &verifier,
    );
    let Ok(res) = req.send().await else {
        return "UNREACHABLE";
    };
    let status = res.status();
    if status.is_server_error() {
        return "UNREACHABLE";
    }
    let body: Value = res.json().await.unwrap_or(Value::Null);
    match body["error"].as_str() {
        Some("invalid_grant" | "bad_verification_code") => "CREDENTIALS_OK",
        Some("invalid_client" | "incorrect_client_credentials" | "unauthorized_client") => {
            "INVALID_CREDENTIALS"
        }
        Some("redirect_uri_mismatch") => "REDIRECT_MISMATCH",
        // GitHub answers 404 for an unknown client id.
        _ if status == StatusCode::NOT_FOUND => "INVALID_CREDENTIALS",
        _ => "UNEXPECTED_RESPONSE",
    }
}

struct ExtUser {
    subject: String,
    /// Display only; never used to find a local account.
    email: Option<String>,
}

async fn fetch_ext_user(prov: &OAuthProvider, code: &str, flow: &Flow) -> anyhow::Result<ExtUser> {
    let http = http()?;
    let tok: Value = token_request(&http, prov, code, &flow.redirect_uri, &flow.verifier)
        .send()
        .await?
        .json()
        .await?;
    let at = tok["access_token"].as_str().ok_or_else(|| {
        let e = tok["error"].as_str().unwrap_or("unknown");
        anyhow::anyhow!("token endpoint returned no access_token (error: {e})")
    })?;
    let get = |url: &str| {
        http.get(url)
            .bearer_auth(at)
            .header("accept", "application/json")
            .send()
    };
    let info: Value = get(&prov.userinfo_url)
        .await?
        .error_for_status()?
        .json()
        .await?;
    let subject = match (&info["sub"], &info["id"]) {
        (Value::String(s), _) | (_, Value::String(s)) if !s.is_empty() => s.clone(),
        (_, Value::Number(n)) => n.to_string(),
        _ => anyhow::bail!("userinfo has no subject"),
    };
    let mut email = info["email"].as_str().map(str::to_lowercase);
    if let Some(eu) = &prov.emails_url {
        if let Ok(r) = get(eu).await {
            let list = r.json::<Vec<Value>>().await.unwrap_or_default();
            let verified = |e: &&Value| e["verified"].as_bool() == Some(true);
            let best = list
                .iter()
                .filter(verified)
                .find(|e| e["primary"].as_bool() == Some(true))
                .or_else(|| list.iter().find(verified));
            if let Some(e) = best.and_then(|e| e["email"].as_str()) {
                email = Some(e.to_lowercase());
            }
        }
    }
    Ok(ExtUser { subject, email })
}

// ---------------------------------------------------------------- flow helpers

fn s256(verifier: &str) -> String {
    BASE64URL_NOPAD.encode(&Sha256::digest(verifier.as_bytes()))
}

fn url_safe(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}

fn cookie_name(cookie_hash: &str) -> String {
    format!("dh_oauth_{}", &cookie_hash[..12])
}

/// Whether the request carries the cookie set when this flow started.
fn has_flow_cookie(h: &HeaderMap, cookie_hash: &str) -> bool {
    let name = cookie_name(cookie_hash);
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .any(|(k, v)| k == name && ct_eq(sha256_hex(v).as_bytes(), cookie_hash.as_bytes()))
}

fn flow_cookie(st: &AppState, h: &HeaderMap, hash: &str, value: &str, max_age: u64) -> String {
    let secure = if public_base(st, h).starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{}={value}; Path={COOKIE_PATH}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}",
        cookie_name(hash)
    )
}

fn redirect(to: &str, cookie: Option<String>) -> Response {
    let mut res = Redirect::to(to).into_response();
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Some(v) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        h.insert(header::SET_COOKIE, v);
    }
    res
}

/// Return address carrying `code` or `error` only.
fn return_url(st: &AppState, h: &HeaderMap, target: &Target, key: &str, val: &str) -> String {
    match target {
        Target::Web => format!("{}/#/oauth?{key}={val}", public_base(st, h)),
        Target::Android { app_state, .. } => {
            format!("{ANDROID_CALLBACK}?{key}={val}&state={app_state}")
        }
    }
}

/// The flow cookie only works when start and callback share a host, so start moves to
/// `DRIVEHUB_PUBLIC_URL` first. `hop` stops loops behind proxies that rewrite `Host`.
fn public_start(st: &AppState, h: &HeaderMap, provider: &str, q: &StartParams) -> Option<String> {
    let public = url::Url::parse(st.auth.public_url.as_ref()?).ok()?;
    if q.contains_key("hop") {
        return None;
    }
    let host = h
        .get("x-forwarded-host")
        .or_else(|| h.get(header::HOST))?
        .to_str()
        .ok()?;
    let seen = url::Url::parse(&format!("{}://{host}", public.scheme())).ok()?;
    if (seen.host_str(), seen.port_or_known_default())
        == (public.host_str(), public.port_or_known_default())
    {
        return None;
    }
    let mut u = url::Url::parse(&format!(
        "{}/api/auth/oauth/{provider}/start",
        public_base(st, h)
    ))
    .ok()?;
    u.query_pairs_mut().extend_pairs(q).append_pair("hop", "1");
    Some(u.into())
}

/// Managing login methods needs a real login session, not an API token or app password.
fn session_user(p: &Principal) -> Res<i64> {
    let uid = p.uid().ok_or(Code::LoginRequired)?;
    if p.via != "jwt" {
        return Err(Code::SessionRequired.into());
    }
    Ok(uid)
}

/// Fails when `user` may not link this external account.
async fn ensure_linkable(
    db: &mut sqlx::SqliteConnection,
    provider: &str,
    subject: &str,
    user: i64,
) -> Res<()> {
    let owner: Option<i64> =
        sqlx::query_scalar("SELECT user_id FROM identities WHERE provider = ? AND subject = ?")
            .bind(provider)
            .bind(subject)
            .fetch_optional(&mut *db)
            .await?;
    if owner.is_some_and(|o| o != user) {
        return Err(Code::IdentityInUse.into());
    }
    if owner.is_some() || has_identity(db, provider, user).await? {
        return Err(Code::AlreadyLinked.into());
    }
    Ok(())
}

async fn has_identity(
    db: &mut sqlx::SqliteConnection,
    provider: &str,
    user: i64,
) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM identities WHERE provider = ? AND user_id = ?)")
        .bind(provider)
        .bind(user)
        .fetch_one(db)
        .await
}

// ---------------------------------------------------------------- flow endpoints

#[derive(Debug, Serialize, ToSchema)]
pub struct LinkTicketResp {
    /// Single-use; pass as `link_ticket` to the start endpoint.
    pub ticket: String,
    pub expires_in: u64,
    /// Start address including the ticket, to be opened in the browser. Android appends
    /// `platform`, `code_challenge` and `app_state`.
    pub start_url: String,
}

/// Exchanges the login session for a short-lived ticket that starts linking in a browser.
#[utoipa::path(post, path = "/api/auth/oauth/{provider}/link-ticket", params(("provider" = String, Path)), responses((status = 200, body = LinkTicketResp), (status = 401, body = OAuthErrorBody), (status = 403, body = OAuthErrorBody), (status = 404, body = OAuthErrorBody), (status = 409, body = OAuthErrorBody)))]
pub async fn oauth_link_ticket(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(provider): Path<String>,
) -> Res<Json<LinkTicketResp>> {
    let user_id = session_user(&p)?;
    st.auth.oauth.active(&provider)?;
    let mut db = st.db.acquire().await?;
    if has_identity(&mut db, &provider, user_id).await? {
        return Err(Code::AlreadyLinked.into());
    }
    let ticket = random_token(32);
    let start_url = format!(
        "{}/api/auth/oauth/{provider}/start?link_ticket={ticket}",
        public_base(&st, &headers)
    );
    st.auth.oauth.tickets.put(
        &ticket,
        LinkTicket {
            provider,
            user_id,
            expires: Instant::now() + TICKET_TTL,
        },
    );
    Ok(Json(LinkTicketResp {
        ticket,
        expires_in: TICKET_TTL.as_secs(),
        start_url,
    }))
}

type StartParams = HashMap<String, String>;

fn parse_target(q: &StartParams) -> Res<Target> {
    const KNOWN: [&str; 6] = [
        "platform",
        "code_challenge",
        "code_challenge_method",
        "app_state",
        "link_ticket",
        "hop",
    ];
    // Unknown parameters include any attempt to choose a return address.
    if q.keys().any(|k| !KNOWN.contains(&k.as_str())) {
        return Err(Code::InvalidRequest.into());
    }
    let get = |k: &str| q.get(k).map(String::as_str);
    let (challenge, app_state) = (get("code_challenge"), get("app_state"));
    match get("platform").unwrap_or("web") {
        "web" if challenge.is_none() && app_state.is_none() => Ok(Target::Web),
        "android" => match (challenge, app_state) {
            (Some(c), Some(s))
                if c.len() == 43
                    && url_safe(c)
                    && (16..=256).contains(&s.len())
                    && url_safe(s)
                    && get("code_challenge_method").unwrap_or("S256") == "S256" =>
            {
                Ok(Target::Android {
                    challenge: c.into(),
                    app_state: s.into(),
                })
            }
            _ => Err(Code::InvalidRequest.into()),
        },
        _ => Err(Code::InvalidRequest.into()),
    }
}

/// Starts login (or linking, with `link_ticket`): sets the flow cookie and redirects to the
/// provider. Must be opened as a browser navigation. Return addresses are fixed: the web app,
/// or `drivehub://oauth/callback` for `platform=android`.
#[utoipa::path(get, path = "/api/auth/oauth/{provider}/start", params(
    ("provider" = String, Path),
    ("platform" = Option<String>, Query, description = "`web` (default) or `android`"),
    ("code_challenge" = Option<String>, Query, description = "Android, required: the app's own PKCE S256 challenge"),
    ("code_challenge_method" = Option<String>, Query, description = "Only `S256`"),
    ("app_state" = Option<String>, Query, description = "Android, required: 16-256 URL-safe characters, returned as `state`"),
    ("link_ticket" = Option<String>, Query, description = "Link to the ticket's user instead of logging in"),
), responses((status = 303, description = "redirect to the provider, or back to the client with `error=<code>`"), (status = 400, body = OAuthErrorBody), (status = 429, body = OAuthErrorBody)))]
pub async fn oauth_start(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(provider): Path<String>,
    Query(q): Query<StartParams>,
) -> Res<Response> {
    let oauth = &st.auth.oauth;
    oauth.base(&provider)?;
    let target = parse_target(&q)?;
    if let Some(u) = public_start(&st, &headers, &provider, &q) {
        return Ok(redirect(&u, None));
    }
    let back = |c: Code| {
        redirect(
            &return_url(&st, &headers, &target, "error", c.as_str()),
            None,
        )
    };
    let Ok(prov) = oauth.active(&provider) else {
        return Ok(back(Code::ProviderDisabled));
    };
    let pending_of_ip = {
        let m = oauth.flows.0.lock().unwrap();
        let now = Instant::now();
        m.values()
            .filter(|f| f.ip == p.ip && f.expires > now)
            .count()
    };
    if pending_of_ip >= MAX_STATES_PER_IP {
        return Err(Code::TooManyRequests.into());
    }
    let link_user = match q.get("link_ticket") {
        None => None,
        Some(t) => match oauth.tickets.take(t) {
            Some(t) if t.provider == provider => Some(t.user_id),
            _ => return Ok(back(Code::TicketInvalid)),
        },
    };
    let (state, verifier, cookie) = (random_token(32), random_token(32), random_token(32));
    let cookie_hash = sha256_hex(&cookie);
    let redirect_uri = callback_url(&st, &headers, &provider);
    let mut u = url::Url::parse(&prov.auth_url).map_err(|e| ApiError::bad(e.to_string()))?;
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &prov.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", &prov.scope)
        .append_pair("state", &state)
        .append_pair("code_challenge", &s256(&verifier))
        .append_pair("code_challenge_method", "S256");
    let set = flow_cookie(&st, &headers, &cookie_hash, &cookie, STATE_TTL.as_secs());
    oauth.flows.put(
        &state,
        Flow {
            provider,
            link_user,
            target,
            redirect_uri,
            verifier,
            cookie_hash,
            ip: p.ip,
            expires: Instant::now() + STATE_TTL,
        },
    );
    Ok(redirect(u.as_str(), Some(set)))
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

/// Provider callback: verifies the flow and returns to the client with a single-use exchange
/// code (`#/oauth?code=…` or `drivehub://oauth/callback?code=…&state=…`), or `error=<code>`.
/// Never carries tokens.
#[utoipa::path(get, path = "/api/auth/oauth/{provider}/callback", params(("provider" = String, Path)), responses((status = 303, description = "redirect to the web app or Android app")))]
pub async fn oauth_callback(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(provider): Path<String>,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let flow = q.state.as_deref().and_then(|s| st.auth.oauth.flows.take(s));
    let Some(flow) = flow.filter(|f| f.provider == provider) else {
        let e = Code::StateInvalid.as_str();
        return redirect(&return_url(&st, &headers, &Target::Web, "error", e), None);
    };
    let clear = flow_cookie(&st, &headers, &flow.cookie_hash, "", 0);
    match verify_callback(&st, &headers, &flow, q.code, q.error).await {
        Ok(code) => {
            // The web app still needs the cookie to redeem the code.
            let cookie = (flow.target != Target::Web).then_some(clear);
            redirect(
                &return_url(&st, &headers, &flow.target, "code", &code),
                cookie,
            )
        }
        Err(e) => {
            let code = e.redirect_code().as_str();
            let action = if flow.link_user.is_some() {
                "oauth_link"
            } else {
                "oauth_login"
            };
            st.audit(
                &p,
                CH_AUTH,
                action,
                "",
                false,
                &format!("{provider} {code}"),
            );
            redirect(
                &return_url(&st, &headers, &flow.target, "error", code),
                Some(clear),
            )
        }
    }
}

async fn verify_callback(
    st: &AppState,
    headers: &HeaderMap,
    flow: &Flow,
    code: Option<String>,
    error: Option<String>,
) -> Res<String> {
    if !has_flow_cookie(headers, &flow.cookie_hash) {
        return Err(Code::StateInvalid.into());
    }
    if let Some(e) = error {
        return Err(match e.as_str() {
            "access_denied" => Code::Cancelled,
            "redirect_uri_mismatch" => Code::RedirectMismatch,
            _ => Code::ProviderError,
        }
        .into());
    }
    let code = code.ok_or(Code::ProviderError)?;
    let provider = flow.provider.as_str();
    let prov = st.auth.oauth.active(provider)?;
    let ext = fetch_ext_user(&prov, &code, flow).await.map_err(|e| {
        tracing::warn!(%provider, error = %e, "oauth exchange failed");
        Code::ExchangeFailed
    })?;
    let user_id = match flow.link_user {
        Some(me) => {
            let mut db = st.db.acquire().await?;
            ensure_linkable(&mut db, provider, &ext.subject, me).await?;
            me
        }
        None => login_user(st, provider, &ext.subject).await?.0,
    };
    let secret = random_token(32);
    st.auth.oauth.exchanges.put(
        &secret,
        Exchange {
            provider: provider.into(),
            subject: ext.subject,
            email: ext.email,
            user_id,
            link: flow.link_user.is_some(),
            target: flow.target.clone(),
            cookie_hash: flow.cookie_hash.clone(),
            expires: Instant::now() + EXCHANGE_TTL,
        },
    );
    Ok(secret)
}

/// Enabled owner of a linked identity: (user id, has TOTP).
async fn login_user(st: &AppState, provider: &str, subject: &str) -> Res<(i64, bool)> {
    let row: Option<(i64, bool, bool)> = sqlx::query_as(
        "SELECT u.id, u.disabled != 0, u.totp_secret IS NOT NULL FROM identities i \
         JOIN users u ON u.id = i.user_id WHERE i.provider = ? AND i.subject = ?",
    )
    .bind(provider)
    .bind(subject)
    .fetch_optional(&st.db)
    .await?;
    match row {
        None => Err(Code::NotLinked.into()),
        Some((_, true, _)) => Err(Code::AccountDisabled.into()),
        Some((id, false, totp)) => Ok((id, totp)),
    }
}

#[derive(Deserialize, ToSchema)]
pub struct OAuthExchangeBody {
    pub code: String,
    /// Android: the verifier matching the `code_challenge` sent to start.
    pub code_verifier: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OAuthExchangeResp {
    /// session | totp_required | linked
    pub result: String,
    pub provider: String,
    /// Set for `session`.
    pub session: Option<TokenPair>,
    /// Set for `totp_required`: finish with `POST /api/auth/login/totp`.
    pub totp_ticket: Option<String>,
}

/// Redeems an exchange code once, within 90 seconds. The web app is recognised by its flow
/// cookie, Android by `code_verifier`; finishing a link also needs the initiator's session.
#[utoipa::path(post, path = "/api/auth/oauth/exchange", request_body = OAuthExchangeBody, responses((status = 200, body = OAuthExchangeResp), (status = 400, body = OAuthErrorBody), (status = 401, body = OAuthErrorBody), (status = 403, body = OAuthErrorBody), (status = 409, body = OAuthErrorBody)))]
pub async fn oauth_exchange(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Json(b): Json<OAuthExchangeBody>,
) -> Res<Response> {
    let x = (st.auth.oauth.exchanges.take(&b.code)).ok_or(Code::CodeInvalid)?;
    let bound = match &x.target {
        Target::Web => has_flow_cookie(&headers, &x.cookie_hash),
        Target::Android { challenge, .. } => b
            .code_verifier
            .as_deref()
            .is_some_and(|v| ct_eq(s256(v).as_bytes(), challenge.as_bytes())),
    };
    let done = if !bound {
        Err(Code::CodeInvalid.into())
    } else if x.link {
        finish_link(&st, &p, &x).await
    } else {
        finish_login(&st, &p, &headers, &x).await
    };
    let mut res = match done {
        Ok(r) => Json(r).into_response(),
        Err(e) => {
            if let Fail::Code(c) = &e {
                let action = if x.link { "oauth_link" } else { "oauth_login" };
                let detail = format!("{} {}", x.provider, c.as_str());
                st.audit(&p, CH_AUTH, action, "", false, &detail);
            }
            e.into_response()
        }
    };
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if x.target == Target::Web {
        let clear = flow_cookie(&st, &headers, &x.cookie_hash, "", 0);
        if let Ok(v) = HeaderValue::from_str(&clear) {
            h.insert(header::SET_COOKIE, v);
        }
    }
    Ok(res)
}

async fn finish_link(st: &AppState, p: &Principal, x: &Exchange) -> Res<OAuthExchangeResp> {
    if session_user(p)? != x.user_id {
        return Err(Code::CodeInvalid.into());
    }
    let mut tx = st.db.begin_with("BEGIN IMMEDIATE").await?;
    ensure_linkable(&mut tx, &x.provider, &x.subject, x.user_id).await?;
    sqlx::query(
        "INSERT INTO identities (provider, subject, user_id, email, created_at) VALUES (?,?,?,?,?)",
    )
    .bind(&x.provider)
    .bind(&x.subject)
    .bind(x.user_id)
    .bind(&x.email)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    st.audit(p, CH_AUTH, "oauth_link", "", true, &x.provider);
    Ok(OAuthExchangeResp {
        result: "linked".into(),
        provider: x.provider.clone(),
        session: None,
        totp_ticket: None,
    })
}

async fn finish_login(
    st: &AppState,
    p: &Principal,
    headers: &HeaderMap,
    x: &Exchange,
) -> Res<OAuthExchangeResp> {
    // Unlinked or disabled since the callback?
    let (uid, totp) = login_user(st, &x.provider, &x.subject).await?;
    if uid != x.user_id {
        return Err(Code::CodeInvalid.into());
    }
    let method = format!("oauth:{}", x.provider);
    let mut out = OAuthExchangeResp {
        result: "totp_required".into(),
        provider: x.provider.clone(),
        session: None,
        totp_ticket: None,
    };
    if totp {
        out.totp_ticket = Some(st.auth.issue_totp_ticket(uid, method));
    } else {
        out.result = "session".into();
        out.session = Some(create_session(st, uid, &ua(headers), &p.ip, &method).await?);
        let detail = format!("{} uid={uid}", x.provider);
        st.audit(p, CH_AUTH, "oauth_login", "", true, &detail);
    }
    Ok(out)
}

// ---------------------------------------------------------------- linked accounts

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct LinkedIdentity {
    pub provider: String,
    pub subject: String,
    pub email: Option<String>,
    pub created_at: i64,
}

/// Linked external login methods of the current user.
#[utoipa::path(get, path = "/api/auth/identities", responses((status = 200, body = Vec<LinkedIdentity>)))]
pub async fn identities(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> Res<Json<Vec<LinkedIdentity>>> {
    let u = p.require_user()?;
    Ok(Json(
        sqlx::query_as(
            "SELECT provider, subject, email, created_at FROM identities WHERE user_id = ? \
             ORDER BY provider, created_at",
        )
        .bind(u.id)
        .fetch_all(&st.db)
        .await?,
    ))
}

/// Unlinks a provider. Refused when no usable login method would remain: a password, or
/// another linked provider that is currently enabled.
#[utoipa::path(delete, path = "/api/auth/identities/{provider}", params(("provider" = String, Path)), responses((status = 200, description = "unlinked"), (status = 403, body = OAuthErrorBody), (status = 404, body = OAuthErrorBody), (status = 409, body = OAuthErrorBody)))]
pub async fn unlink_identity(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(provider): Path<String>,
) -> Res<Json<Value>> {
    let uid = session_user(&p)?;
    let mut tx = st.db.begin_with("BEGIN IMMEDIATE").await?;
    let removed = sqlx::query("DELETE FROM identities WHERE user_id = ? AND provider = ?")
        .bind(uid)
        .bind(&provider)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if removed == 0 {
        return Err(Code::IdentityNotFound.into());
    }
    let has_password: bool =
        sqlx::query_scalar("SELECT password_hash IS NOT NULL FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&mut *tx)
            .await?;
    let rest: Vec<String> = sqlx::query_scalar("SELECT provider FROM identities WHERE user_id = ?")
        .bind(uid)
        .fetch_all(&mut *tx)
        .await?;
    let active = st.auth.oauth.active_names();
    if !has_password && !rest.iter().any(|r| active.contains(r)) {
        return Err(Code::LastLoginMethod.into()); // dropping `tx` rolls the delete back
    }
    tx.commit().await?;
    st.audit(&p, CH_AUTH, "oauth_unlink", "", true, &provider);
    Ok(Json(serde_json::json!({"ok": true})))
}
