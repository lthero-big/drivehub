//! Admin mount authentication endpoints:
//! - 115 QR-code login (`POST /api/mounts/p115/qr/start`, `GET /api/mounts/p115/qr/poll`)
//! - OneDrive OAuth2 authorization (`GET /api/mounts/onedrive/oauth/config`,
//!   `POST /api/mounts/onedrive/oauth/start`, `GET /api/mounts/onedrive/callback`)
//!
//! Sensitive credentials obtained via QR or OAuth callback are NEVER logged or echoed in
//! API responses/redirect URLs; instead they are kept in short-lived server-side memory
//! behind a random one-time opaque token bound to the initiating admin user.
use crate::auth::{random_token, Principal};
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::AppState;
use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Extension, Json,
};
use drivehub_core::crypto::redact_secrets;
use drivehub_storage::drivers::{onedrive, p115};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};
use utoipa::{IntoParams, ToSchema};

const STATE_TTL: Duration = Duration::from_secs(600);
const CRED_TTL: Duration = Duration::from_secs(900);

#[derive(Debug, Clone)]
pub struct MountAuthEndpoints {
    pub p115_qrcode: String,
    pub p115_passport: String,
    pub onedrive_auth: String,
    pub onedrive_graph: String,
}

impl Default for MountAuthEndpoints {
    fn default() -> Self {
        Self {
            p115_qrcode: p115::qr::QRCODE_API_DEFAULT.to_string(),
            p115_passport: p115::qr::PASSPORT_API_DEFAULT.to_string(),
            onedrive_auth: onedrive::DEFAULT_AUTH_ENDPOINT.to_string(),
            onedrive_graph: onedrive::DEFAULT_GRAPH_ENDPOINT.to_string(),
        }
    }
}

struct P115QrRecord {
    app: String,
    admin_uid: Option<i64>,
    created_at: Instant,
}

struct OneDriveStateRecord {
    admin_uid: Option<i64>,
    mount_name: Option<String>,
    client_id: String,
    client_secret: Option<String>,
    tenant: String,
    redirect_uri: String,
    save_client_id: Option<String>,
    save_client_secret: Option<String>,
    save_tenant: Option<String>,
    created_at: Instant,
}

struct PendingCredRecord {
    kind: String,
    admin_uid: Option<i64>,
    options: HashMap<String, String>,
    created_at: Instant,
}

pub struct MountAuthState {
    http: reqwest::Client,
    endpoints: RwLock<MountAuthEndpoints>,
    p115_sessions: Mutex<HashMap<String, P115QrRecord>>,
    onedrive_states: Mutex<HashMap<String, OneDriveStateRecord>>,
    pending_creds: Mutex<HashMap<String, PendingCredRecord>>,
}

impl Default for MountAuthState {
    fn default() -> Self {
        Self::new()
    }
}

impl MountAuthState {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(35))
            .build()
            .expect("mount auth http client");
        Self {
            http,
            endpoints: RwLock::new(MountAuthEndpoints::default()),
            p115_sessions: Mutex::new(HashMap::new()),
            onedrive_states: Mutex::new(HashMap::new()),
            pending_creds: Mutex::new(HashMap::new()),
        }
    }

    /// Overrides upstream endpoints for integration tests (never exposed via HTTP).
    pub fn set_endpoints(&self, eps: MountAuthEndpoints) {
        *self.endpoints.write().unwrap() = eps;
    }

    fn endpoints(&self) -> MountAuthEndpoints {
        self.endpoints.read().unwrap().clone()
    }

    fn store_pending(
        &self,
        prefix: &str,
        kind: &str,
        admin_uid: Option<i64>,
        options: HashMap<String, String>,
    ) -> String {
        let token = format!("{prefix}_{}", random_token(24));
        let mut g = self.pending_creds.lock().unwrap();
        g.retain(|_, v| v.created_at.elapsed() < CRED_TTL);
        g.insert(
            token.clone(),
            PendingCredRecord {
                kind: kind.to_string(),
                admin_uid,
                options,
                created_at: Instant::now(),
            },
        );
        token
    }

    /// Reads pending credentials without consuming them (used by `POST /api/mounts/test`).
    pub fn peek_pending(
        &self,
        token: &str,
        expected_kind: &str,
        admin_uid: Option<i64>,
    ) -> Option<HashMap<String, String>> {
        let mut g = self.pending_creds.lock().unwrap();
        g.retain(|_, v| v.created_at.elapsed() < CRED_TTL);
        g.get(token)
            .filter(|r| r.kind == expected_kind && r.admin_uid == admin_uid)
            .map(|r| r.options.clone())
    }

    /// Consumes pending credentials once (used by `POST /api/mounts`).
    pub fn take_pending(
        &self,
        token: &str,
        expected_kind: &str,
        admin_uid: Option<i64>,
    ) -> Option<HashMap<String, String>> {
        let mut g = self.pending_creds.lock().unwrap();
        g.retain(|_, v| v.created_at.elapsed() < CRED_TTL);
        let ok = g
            .get(token)
            .is_some_and(|r| r.kind == expected_kind && r.admin_uid == admin_uid);
        if ok {
            g.remove(token).map(|r| r.options)
        } else {
            None
        }
    }
}

pub(crate) fn public_base(st: &AppState, h: &HeaderMap) -> String {
    if let Some(u) = &st.auth.public_url {
        return u.trim_end_matches('/').to_string();
    }
    let host = h
        .get("x-forwarded-host")
        .or_else(|| h.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    let proto = h
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    format!("{proto}://{host}")
}

fn enc_query(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

// ---------------------------------------------------------------------------
// 115 QR-code login
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Default, ToSchema)]
pub struct P115QrStartReq {
    /// Client type: `web` (default) | `android` | `ios` | `tv` | `alipaymini` | `wechatmini` | `qandroid`.
    #[serde(default)]
    pub app: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct P115QrStartResp {
    pub uid: String,
    pub time: i64,
    pub sign: String,
    pub app: String,
    /// QR payload URL to encode as a QR image on the client.
    pub qr_content: String,
}

/// Starts a 115 QR-code login session (admin only).
#[utoipa::path(
    post,
    path = "/api/mounts/p115/qr/start",
    request_body = P115QrStartReq,
    responses(
        (status = 200, body = P115QrStartResp),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 502, body = ErrorBody)
    )
)]
pub async fn p115_qr_start(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<P115QrStartReq>,
) -> ApiResult<Json<P115QrStartResp>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    let app = p115::qr::normalize_app(req.app.as_deref())?;
    let eps = st.mount_auth.endpoints();
    let sess = p115::qr::start(&st.mount_auth.http, &eps.p115_qrcode, app).await?;

    {
        let mut g = st.mount_auth.p115_sessions.lock().unwrap();
        g.retain(|_, v| v.created_at.elapsed() < STATE_TTL);
        g.insert(
            sess.uid.clone(),
            P115QrRecord {
                app: sess.app.clone(),
                admin_uid: p.uid(),
                created_at: Instant::now(),
            },
        );
    }

    Ok(Json(P115QrStartResp {
        uid: sess.uid,
        time: sess.time,
        sign: sess.sign,
        app: sess.app,
        qr_content: sess.qr_content,
    }))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct P115QrPollQuery {
    pub uid: String,
    pub time: i64,
    pub sign: String,
    /// Optional client app override (defaults to the app recorded at `/qr/start` or `web`).
    pub app: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct P115QrPollResp {
    /// `waiting` | `scanned` | `confirmed` | `expired` | `cancelled`
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Opaque one-time server token returned when `status == "confirmed"` (pass as `options.qr_token`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_token: Option<String>,
    /// Non-sensitive account display hint (e.g. username or user ID) when confirmed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_hint: Option<String>,
}

/// Polls 115 QR-code login status. When confirmed, exchanges for Cookie server-side
/// and returns a one-time opaque `credential_token` without exposing raw Cookie values.
#[utoipa::path(
    get,
    path = "/api/mounts/p115/qr/poll",
    params(P115QrPollQuery),
    responses(
        (status = 200, body = P115QrPollResp),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 502, body = ErrorBody)
    )
)]
pub async fn p115_qr_poll(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<P115QrPollQuery>,
) -> ApiResult<Json<P115QrPollResp>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    if q.uid.trim().is_empty() || q.sign.trim().is_empty() {
        return Err(ApiError::bad("missing uid or sign"));
    }
    let recorded_app = {
        let g = st.mount_auth.p115_sessions.lock().unwrap();
        g.get(&q.uid)
            .filter(|r| r.admin_uid == p.uid() && r.created_at.elapsed() < STATE_TTL)
            .map(|r| r.app.clone())
    };
    let app = p115::qr::normalize_app(q.app.as_deref().or(recorded_app.as_deref()))?;
    let eps = st.mount_auth.endpoints();
    let status = p115::qr::poll(
        &st.mount_auth.http,
        &eps.p115_qrcode,
        &q.uid,
        q.time,
        &q.sign,
    )
    .await?;

    match status {
        p115::qr::QrStatus::Waiting => Ok(Json(P115QrPollResp {
            status: "waiting".into(),
            message: Some("等待 115 App 扫码".into()),
            credential_token: None,
            account_hint: None,
        })),
        p115::qr::QrStatus::Scanned => Ok(Json(P115QrPollResp {
            status: "scanned".into(),
            message: Some("已扫码，请在手机端确认登录".into()),
            credential_token: None,
            account_hint: None,
        })),
        p115::qr::QrStatus::Expired => {
            st.mount_auth.p115_sessions.lock().unwrap().remove(&q.uid);
            Ok(Json(P115QrPollResp {
                status: "expired".into(),
                message: Some("二维码已过期，请刷新重试".into()),
                credential_token: None,
                account_hint: None,
            }))
        }
        p115::qr::QrStatus::Cancelled => {
            st.mount_auth.p115_sessions.lock().unwrap().remove(&q.uid);
            Ok(Json(P115QrPollResp {
                status: "cancelled".into(),
                message: Some("已在手机端取消登录".into()),
                credential_token: None,
                account_hint: None,
            }))
        }
        p115::qr::QrStatus::Confirmed => {
            let creds =
                p115::qr::exchange(&st.mount_auth.http, &eps.p115_passport, &q.uid, app).await?;
            st.mount_auth.p115_sessions.lock().unwrap().remove(&q.uid);
            let opts = HashMap::from([("cookie".to_string(), creds.cookie)]);
            let token = st
                .mount_auth
                .store_pending("p115_qr", "p115", p.uid(), opts);
            let account_hint = match (creds.user_name, creds.user_id) {
                (Some(name), Some(id)) => Some(format!("{name} (#{id})")),
                (Some(name), None) => Some(name),
                (None, Some(id)) => Some(format!("115 用户 #{id}")),
                (None, None) => None,
            };
            st.audit(
                &p,
                crate::auth::CH_ADMIN,
                "p115_qr_login",
                "",
                true,
                &format!("app={app}"),
            );
            Ok(Json(P115QrPollResp {
                status: "confirmed".into(),
                message: Some("扫码授权成功，凭据已暂存待保存加密".into()),
                credential_token: Some(token),
                account_hint,
            }))
        }
    }
}

// ---------------------------------------------------------------------------
// OneDrive OAuth2 authorization flow
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct OneDriveOAuthConfigResp {
    /// True when `DRIVEHUB_ONEDRIVE_CLIENT_ID` is configured on the server.
    pub has_global_credentials: bool,
    pub default_tenant: String,
    /// Redirect URI to register in the Azure App Registration.
    pub callback_url: String,
}

/// Returns non-sensitive OneDrive OAuth2 configuration hints (global env availability + callback URL).
#[utoipa::path(
    get,
    path = "/api/mounts/onedrive/oauth/config",
    responses((status = 200, body = OneDriveOAuthConfigResp), (status = 403, body = ErrorBody))
)]
pub async fn onedrive_oauth_config(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
) -> ApiResult<Json<OneDriveOAuthConfigResp>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    let (env_id, _, default_tenant) = onedrive::global_credentials();
    let callback_url = format!(
        "{}/api/mounts/onedrive/callback",
        public_base(&st, &headers)
    );
    Ok(Json(OneDriveOAuthConfigResp {
        has_global_credentials: env_id.is_some(),
        default_tenant,
        callback_url,
    }))
}

#[derive(Debug, Deserialize, Default, ToSchema)]
pub struct OneDriveOAuthStartReq {
    /// Optional existing mount name (reuses saved per-mount client_id/client_secret when omitted or `"***"`).
    #[serde(default)]
    pub mount_name: Option<String>,
    /// Optional per-mount Azure App Client ID override.
    #[serde(default)]
    pub client_id: Option<String>,
    /// Optional per-mount Azure App Client Secret override.
    #[serde(default)]
    pub client_secret: Option<String>,
    /// Optional Azure tenant override (default: `DRIVEHUB_ONEDRIVE_TENANT` or `common`).
    #[serde(default)]
    pub tenant: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct OneDriveOAuthStartResp {
    /// Microsoft OAuth2 authorize URL to redirect the admin's browser to.
    pub url: String,
    pub state: String,
    pub callback_url: String,
}

/// Generates a CSRF-protected Microsoft OAuth2 authorization link for OneDrive mounts.
#[utoipa::path(
    post,
    path = "/api/mounts/onedrive/oauth/start",
    request_body = OneDriveOAuthStartReq,
    responses(
        (status = 200, body = OneDriveOAuthStartResp),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody)
    )
)]
pub async fn onedrive_oauth_start(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Json(req): Json<OneDriveOAuthStartReq>,
) -> ApiResult<Json<OneDriveOAuthStartResp>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    let (env_id, env_secret, env_tenant) = onedrive::global_credentials();
    let saved = req
        .mount_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|n| st.vfs.get(n))
        .filter(|m| m.cfg.kind == "onedrive");

    let clean = |v: Option<&str>| {
        v.map(str::trim)
            .filter(|s| !s.is_empty() && *s != "***")
            .map(String::from)
    };
    let saved_opt = |k: &str| {
        saved
            .as_ref()
            .and_then(|m| m.cfg.options.get(k))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    let req_client_id = clean(req.client_id.as_deref());
    let req_client_secret = clean(req.client_secret.as_deref());
    let req_tenant = clean(req.tenant.as_deref());

    let client_id = req_client_id
        .clone()
        .or_else(|| saved_opt("client_id"))
        .or(env_id)
        .ok_or_else(|| {
            ApiError::bad(
                "未配置 OneDrive Client ID：请设置环境变量 DRIVEHUB_ONEDRIVE_CLIENT_ID 或在高级选项中填写自定义 Azure App Client ID",
            )
        })?;
    let client_secret = req_client_secret
        .clone()
        .or_else(|| saved_opt("client_secret"))
        .or(env_secret);
    let tenant = req_tenant
        .clone()
        .or_else(|| saved_opt("tenant"))
        .unwrap_or(env_tenant);

    let callback_url = format!(
        "{}/api/mounts/onedrive/callback",
        public_base(&st, &headers)
    );
    let state = random_token(24);
    let eps = st.mount_auth.endpoints();
    let url = onedrive::oauth::build_authorize_url(
        &eps.onedrive_auth,
        &tenant,
        &client_id,
        &callback_url,
        &state,
    );

    {
        let mut g = st.mount_auth.onedrive_states.lock().unwrap();
        g.retain(|_, v| v.created_at.elapsed() < STATE_TTL);
        g.insert(
            state.clone(),
            OneDriveStateRecord {
                admin_uid: p.uid(),
                mount_name: req
                    .mount_name
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                client_id,
                client_secret,
                tenant,
                redirect_uri: callback_url.clone(),
                save_client_id: req_client_id,
                save_client_secret: req_client_secret,
                save_tenant: req_tenant,
                created_at: Instant::now(),
            },
        );
    }

    Ok(Json(OneDriveOAuthStartResp {
        url,
        state,
        callback_url,
    }))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct OneDriveCallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

/// Microsoft OAuth2 callback: validates CSRF state, exchanges authorization code for
/// `refresh_token` server-side, stores it behind a one-time opaque token, and redirects
/// back to the Mounts admin page.
#[utoipa::path(
    get,
    path = "/api/mounts/onedrive/callback",
    params(OneDriveCallbackQuery),
    responses((status = 302, description = "redirect back to Mounts admin page"))
)]
pub async fn onedrive_oauth_callback(
    State(st): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<OneDriveCallbackQuery>,
) -> Response {
    let base = public_base(&st, &headers);
    let err_redirect = |msg: &str, mount: Option<&str>| -> Response {
        let mut target = format!(
            "{base}/#/admin/mounts?onedrive_oauth=error&error={}",
            enc_query(msg)
        );
        if let Some(m) = mount.filter(|s| !s.is_empty()) {
            target.push_str("&mount=");
            target.push_str(&enc_query(m));
        }
        Redirect::to(&target).into_response()
    };

    let Some(state_key) = q.state.as_deref().filter(|s| !s.is_empty()) else {
        return err_redirect("缺少 OAuth state 参数，请重新发起授权", None);
    };
    let rec = {
        let mut g = st.mount_auth.onedrive_states.lock().unwrap();
        g.retain(|_, v| v.created_at.elapsed() < STATE_TTL);
        g.remove(state_key)
    };
    let Some(rec) = rec else {
        return err_redirect("OAuth 授权状态无效或已过期，请重新发起授权", None);
    };

    if let Some(e) = q.error.as_deref().filter(|s| !s.is_empty()) {
        let desc = q.error_description.as_deref().unwrap_or(e);
        let safe = redact_secrets(desc, &[]);
        return err_redirect(&safe, rec.mount_name.as_deref());
    }

    let Some(code) = q.code.as_deref().filter(|s| !s.is_empty()) else {
        return err_redirect("Microsoft 未返回授权码 code", rec.mount_name.as_deref());
    };

    let eps = st.mount_auth.endpoints();
    let tok = match onedrive::oauth::exchange_code(
        &st.mount_auth.http,
        &eps.onedrive_auth,
        &rec.tenant,
        &rec.client_id,
        rec.client_secret.as_deref(),
        code,
        &rec.redirect_uri,
    )
    .await
    {
        Ok(t) => t,
        Err(e) => {
            let mut secrets = Vec::new();
            if let Some(cs) = rec.client_secret.as_deref() {
                secrets.push(cs);
            }
            let safe = redact_secrets(&e.to_string(), &secrets);
            tracing::warn!(error = %safe, "onedrive oauth token exchange failed");
            return err_redirect(&safe, rec.mount_name.as_deref());
        }
    };

    let account_hint = onedrive::oauth::fetch_drive_hint(
        &st.mount_auth.http,
        &eps.onedrive_graph,
        &tok.access_token,
    )
    .await;

    let mut pending_opts = HashMap::from([("refresh_token".to_string(), tok.refresh_token)]);
    if let Some(cid) = rec.save_client_id {
        pending_opts.insert("client_id".into(), cid);
    }
    if let Some(cs) = rec.save_client_secret {
        pending_opts.insert("client_secret".into(), cs);
    }
    if let Some(t) = rec.save_tenant {
        pending_opts.insert("tenant".into(), t);
    }
    let opaque_token =
        st.mount_auth
            .store_pending("od_oauth", "onedrive", rec.admin_uid, pending_opts);

    let mut target = format!(
        "{base}/#/admin/mounts?onedrive_oauth=ok&token={}",
        enc_query(&opaque_token)
    );
    if let Some(m) = rec.mount_name.as_deref().filter(|s| !s.is_empty()) {
        target.push_str("&mount=");
        target.push_str(&enc_query(m));
    }
    if let Some(hint) = account_hint.as_deref().filter(|s| !s.is_empty()) {
        target.push_str("&account=");
        target.push_str(&enc_query(hint));
    }
    (StatusCode::FOUND, [(header::LOCATION, target)]).into_response()
}
