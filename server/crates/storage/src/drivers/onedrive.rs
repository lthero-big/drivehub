//! Native Microsoft OneDrive driver (RHEA-777), referencing Microsoft Graph Drive API v1.0
//! and OpenList `drivers/onedrive` protocol conventions (AGPL-3.0, see NOTICE / THIRD_PARTY.md).
//!
//! Supports OneDrive Personal and Microsoft 365 / SharePoint (OneDrive for Business) via
//! Microsoft Graph `/me/drive` or `/drives/{drive_id}`, with optional `root_path`.
//!
//! Options:
//! - `refresh_token` (required): OAuth2 refresh token (automatically rotated via `set_option_sink`)
//! - `client_id` / `client_secret` / `tenant`: optional per-mount Azure App overrides; fall back to
//!   `DRIVEHUB_ONEDRIVE_CLIENT_ID` / `DRIVEHUB_ONEDRIVE_CLIENT_SECRET` / `DRIVEHUB_ONEDRIVE_TENANT`
//!   (default tenant: `common`)
//! - `root_path`: optional sub-path inside the drive (default: drive root)
//! - `drive_id`: optional explicit Graph drive ID (default: `/me/drive`)
//! - `upload_part_size`: optional upload session chunk size in bytes (default: 10 MiB, Graph
//!   requires multiples of 320 KiB in production)
//! - Test overrides: `auth_endpoint`, `graph_endpoint`, `retry_base_ms`.
use super::Src;
use crate::{
    loopback_host_of, norm, ByteRange, ByteStream, DriveSpace, Entry, RemoteThumbnail, Result,
    StorageDriver, StorageError,
};
use async_trait::async_trait;
use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const ONEDRIVE_TRUSTED_THUMB_HOSTS: &[&str] = &[
    "1drv.com",
    "1drv.ms",
    "live.com",
    "live.net",
    "sharepoint.com",
    "sharepointonline.com",
    "microsoft.com",
    "microsoftonline.com",
    "msedge.net",
    "sfx.ms",
    "svc.ms",
    "onedrive.com",
    "akamaized.net",
    "office.net",
];

pub const ENV_CLIENT_ID: &str = "DRIVEHUB_ONEDRIVE_CLIENT_ID";
pub const ENV_CLIENT_SECRET: &str = "DRIVEHUB_ONEDRIVE_CLIENT_SECRET";
pub const ENV_TENANT: &str = "DRIVEHUB_ONEDRIVE_TENANT";

pub const DEFAULT_AUTH_ENDPOINT: &str = "https://login.microsoftonline.com";
pub const DEFAULT_GRAPH_ENDPOINT: &str = "https://graph.microsoft.com/v1.0";
pub const DEFAULT_TENANT: &str = "common";
pub const DEFAULT_SCOPE: &str = "offline_access Files.ReadWrite.All";

/// Graph simple PUT limit is 4 MiB; larger files must use `createUploadSession`.
const SIMPLE_UPLOAD_MAX: u64 = 4 << 20;
/// 32 * 320 KiB = 10 MiB (Graph requires upload session chunks to be multiples of 320 KiB).
const DEFAULT_PART_SIZE: u64 = 32 * 320 * 1024;
const CHUNK_GRANULARITY: u64 = 320 * 1024;

fn be(e: impl std::fmt::Display) -> StorageError {
    StorageError::Backend(format!("onedrive: {e}"))
}

/// Sanitizes reqwest transport errors by stripping request URLs (which may contain
/// pre-authenticated download tokens such as `tempauth=...`).
fn be_reqwest(e: reqwest::Error) -> StorageError {
    be(e.without_url())
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Returns `(client_id, client_secret, tenant)` from global environment variables.
pub fn global_credentials() -> (Option<String>, Option<String>, String) {
    (
        non_empty_env(ENV_CLIENT_ID),
        non_empty_env(ENV_CLIENT_SECRET),
        non_empty_env(ENV_TENANT).unwrap_or_else(|| DEFAULT_TENANT.to_string()),
    )
}

/// Percent-encode a single path segment for Microsoft Graph `/root:/{path}:` addressing.
fn encode_segment(seg: &str) -> String {
    seg.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn encode_graph_path(rel: &str) -> String {
    rel.split('/')
        .filter(|s| !s.is_empty())
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn encode_query_component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Minimal RFC3339 → unix seconds (UTC / offset honoured).
fn parse_rfc3339(s: &str) -> Option<i64> {
    if s.len() < 19 {
        return None;
    }
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        n(0, 4)?,
        n(5, 7)?,
        n(8, 10)?,
        n(11, 13)?,
        n(14, 16)?,
        n(17, 19)?,
    );
    let (yy, mm) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut t = days * 86400 + h * 3600 + mi * 60 + se;
    let tz = &s[19..];
    let tz = tz.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign) = tz.chars().next().filter(|c| *c == '+' || *c == '-') {
        let oh: i64 = tz.get(1..3)?.parse().ok()?;
        let om: i64 = tz.get(4..6).and_then(|x| x.parse().ok()).unwrap_or(0);
        let off = oh * 3600 + om * 60;
        t -= if sign == '+' { off } else { -off };
    }
    Some(t)
}

/// Microsoft OAuth2 helpers used by DriveHub's mount authorization endpoints.
pub mod oauth {
    use super::{be_reqwest, encode_query_component, DEFAULT_SCOPE, DEFAULT_TENANT};
    use crate::{Result, StorageError};
    use serde_json::Value;

    pub struct TokenExchange {
        pub access_token: String,
        pub refresh_token: String,
        pub expires_in: u64,
    }

    impl std::fmt::Debug for TokenExchange {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("TokenExchange")
                .field("access_token", &"[REDACTED]")
                .field("refresh_token", &"[REDACTED]")
                .field("expires_in", &self.expires_in)
                .finish()
        }
    }

    pub fn build_authorize_url(
        auth_endpoint: &str,
        tenant: &str,
        client_id: &str,
        redirect_uri: &str,
        state: &str,
    ) -> String {
        let tenant = if tenant.trim().is_empty() {
            DEFAULT_TENANT
        } else {
            tenant.trim()
        };
        let base = auth_endpoint.trim_end_matches('/');
        format!(
            "{base}/{tenant}/oauth2/v2.0/authorize?client_id={}&response_type=code&redirect_uri={}&response_mode=query&scope={}&state={}&prompt=select_account",
            encode_query_component(client_id),
            encode_query_component(redirect_uri),
            encode_query_component(DEFAULT_SCOPE),
            encode_query_component(state),
        )
    }

    pub async fn exchange_code(
        http: &reqwest::Client,
        auth_endpoint: &str,
        tenant: &str,
        client_id: &str,
        client_secret: Option<&str>,
        code: &str,
        redirect_uri: &str,
    ) -> Result<TokenExchange> {
        let tenant = if tenant.trim().is_empty() {
            DEFAULT_TENANT
        } else {
            tenant.trim()
        };
        let url = format!(
            "{}/{tenant}/oauth2/v2.0/token",
            auth_endpoint.trim_end_matches('/')
        );
        let mut form = vec![
            ("client_id", client_id.to_string()),
            ("code", code.to_string()),
            ("redirect_uri", redirect_uri.to_string()),
            ("grant_type", "authorization_code".to_string()),
            ("scope", DEFAULT_SCOPE.to_string()),
        ];
        if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
            form.push(("client_secret", secret.to_string()));
        }
        let resp = http
            .post(&url)
            .form(&form)
            .send()
            .await
            .map_err(be_reqwest)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(be_reqwest)?;
        if !status.is_success() {
            let code_s = v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("oauth_error");
            let desc = v
                .get("error_description")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            return Err(StorageError::Config(format!(
                "onedrive: OAuth token exchange failed ({code_s}): {desc}"
            )));
        }
        let access_token = v
            .get("access_token")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let refresh_token = v
            .get("refresh_token")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let expires_in = v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(3600);
        if access_token.is_empty() || refresh_token.is_empty() {
            return Err(StorageError::Config(
                "onedrive: OAuth response missing access_token or refresh_token (ensure offline_access scope is granted)".into(),
            ));
        }
        Ok(TokenExchange {
            access_token,
            refresh_token,
            expires_in,
        })
    }

    /// Best-effort non-sensitive account summary (e.g. `"Personal · Alice"`).
    pub async fn fetch_drive_hint(
        http: &reqwest::Client,
        graph_endpoint: &str,
        access_token: &str,
    ) -> Option<String> {
        let url = format!("{}/me/drive", graph_endpoint.trim_end_matches('/'));
        let resp = http.get(&url).bearer_auth(access_token).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let v: Value = resp.json().await.ok()?;
        let drive_type = v.get("driveType").and_then(|x| x.as_str()).unwrap_or("");
        let owner = v
            .pointer("/owner/user/displayName")
            .or_else(|| v.pointer("/owner/user/email"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let label = match drive_type {
            "personal" => "OneDrive Personal",
            "business" => "OneDrive Business",
            "documentLibrary" => "SharePoint",
            other if !other.is_empty() => other,
            _ => "OneDrive",
        };
        if owner.is_empty() {
            Some(label.to_string())
        } else {
            Some(format!("{label} · {owner}"))
        }
    }
}

struct TokenState {
    access: String,
    refresh: String,
    expires_at: Option<Instant>,
}

pub struct OneDriveDriver {
    http: reqwest::Client,
    client_id: String,
    client_secret: Option<String>,
    tenant: String,
    root_path: String,
    drive_id: Option<String>,
    auth_ep: String,
    graph_ep: String,
    part_size: u64,
    retry_base_ms: u64,
    tok: Mutex<TokenState>,
    sink: std::sync::Mutex<Option<crate::OptionSink>>,
}

impl OneDriveDriver {
    pub fn new(opts: &HashMap<String, String>) -> Result<Self> {
        let get = |k: &str| {
            opts.get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let (env_id, env_secret, env_tenant) = global_credentials();
        let client_id = get("client_id").or(env_id).ok_or_else(|| {
            StorageError::Config(
                "onedrive: missing client_id (configure DRIVEHUB_ONEDRIVE_CLIENT_ID or set client_id option)"
                    .into(),
            )
        })?;
        let client_secret = get("client_secret").or(env_secret);
        let tenant = get("tenant").unwrap_or(env_tenant);
        let refresh = get("refresh_token").ok_or_else(|| {
            StorageError::Config(
                "onedrive: missing refresh_token (please authorize Microsoft account first)".into(),
            )
        })?;
        let root_path = match get("root_path") {
            Some(r) => norm(&r)?,
            None => String::new(),
        };
        let part_size = match get("upload_part_size").and_then(|v| v.parse::<u64>().ok()) {
            Some(v) if v > 0 => {
                // Keep exact small values for mock tests; align larger production sizes to 320 KiB.
                if v >= CHUNK_GRANULARITY {
                    (v / CHUNK_GRANULARITY).max(1) * CHUNK_GRANULARITY
                } else {
                    v
                }
            }
            _ => DEFAULT_PART_SIZE,
        };
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(be_reqwest)?;
        Ok(Self {
            http,
            client_id,
            client_secret,
            tenant,
            root_path,
            drive_id: get("drive_id"),
            auth_ep: get("auth_endpoint").unwrap_or_else(|| DEFAULT_AUTH_ENDPOINT.to_string()),
            graph_ep: get("graph_endpoint").unwrap_or_else(|| DEFAULT_GRAPH_ENDPOINT.to_string()),
            part_size,
            retry_base_ms: get("retry_base_ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(250),
            tok: Mutex::new(TokenState {
                access: String::new(),
                refresh,
                expires_at: None,
            }),
            sink: std::sync::Mutex::new(None),
        })
    }

    fn drive_base(&self) -> String {
        let ep = self.graph_ep.trim_end_matches('/');
        match &self.drive_id {
            Some(id) => format!("{ep}/drives/{}", encode_segment(id)),
            None => format!("{ep}/me/drive"),
        }
    }

    fn full_path(&self, rel: &str) -> Result<String> {
        let p = norm(rel)?;
        Ok(match (self.root_path.is_empty(), p.is_empty()) {
            (true, _) => p,
            (false, true) => self.root_path.clone(),
            (false, false) => format!("{}/{p}", self.root_path),
        })
    }

    fn item_url(&self, full: &str) -> String {
        let base = self.drive_base();
        if full.is_empty() {
            format!("{base}/root")
        } else {
            format!("{base}/root:/{}:", encode_graph_path(full))
        }
    }

    fn item_suffix_url(&self, full: &str, suffix: &str) -> String {
        let base = self.drive_base();
        let suffix = suffix.trim_start_matches('/');
        if full.is_empty() {
            format!("{base}/root/{suffix}")
        } else {
            format!("{base}/root:/{}:/{suffix}", encode_graph_path(full))
        }
    }

    fn split(path: &str) -> Result<(String, String)> {
        let p = norm(path)?;
        if p.is_empty() {
            return Err(StorageError::Config(
                "onedrive: mount root has no parent".into(),
            ));
        }
        Ok(match p.rsplit_once('/') {
            Some((a, b)) => (a.into(), b.into()),
            None => (String::new(), p),
        })
    }

    fn parse_retry_after(resp: &reqwest::Response, fallback_ms: u64) -> Duration {
        if let Some(val) = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
        {
            // Cap wait to 5 seconds per retry so requests remain responsive; respect 0s in tests.
            return Duration::from_secs(val.min(5));
        }
        Duration::from_millis(fallback_ms)
    }

    async fn ensure_access_token(&self, force_refresh: bool) -> Result<String> {
        let mut g = self.tok.lock().await;
        if !force_refresh
            && !g.access.is_empty()
            && g.expires_at
                .is_some_and(|exp| exp > Instant::now() + Duration::from_secs(60))
        {
            return Ok(g.access.clone());
        }
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            self.auth_ep.trim_end_matches('/'),
            self.tenant
        );
        let mut form = vec![
            ("client_id", self.client_id.clone()),
            ("refresh_token", g.refresh.clone()),
            ("grant_type", "refresh_token".to_string()),
            ("scope", DEFAULT_SCOPE.to_string()),
        ];
        if let Some(secret) = &self.client_secret {
            form.push(("client_secret", secret.clone()));
        }
        let resp = self
            .http
            .post(&url)
            .form(&form)
            .send()
            .await
            .map_err(be_reqwest)?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(be_reqwest)?;
        if !status.is_success() {
            let err_code = v
                .get("error")
                .and_then(|x| x.as_str())
                .unwrap_or("token_error");
            let desc = v
                .get("error_description")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            if err_code == "invalid_grant" || status.as_u16() == 400 || status.as_u16() == 401 {
                return Err(StorageError::Config(format!(
                    "onedrive: 授权已过期或无效（{err_code}），请重新连接 Microsoft 账号授权: {desc}"
                )));
            }
            return Err(be(format!(
                "token refresh HTTP {status} ({err_code}): {desc}"
            )));
        }
        let access = v
            .get("access_token")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if access.is_empty() {
            return Err(be("token refresh returned empty access_token"));
        }
        let expires_in = v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(3600);
        g.access = access.clone();
        g.expires_at = Some(Instant::now() + Duration::from_secs(expires_in));
        if let Some(new_rt) = v
            .get("refresh_token")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
        {
            if g.refresh != new_rt {
                g.refresh = new_rt.to_string();
                if let Some(sink) = self.sink.lock().unwrap().as_ref() {
                    sink("refresh_token", new_rt);
                }
            }
        }
        Ok(access)
    }

    fn map_graph_error(status: reqwest::StatusCode, body: &str) -> StorageError {
        let parsed = serde_json::from_str::<Value>(body).ok();
        let code = parsed
            .as_ref()
            .and_then(|v| v.pointer("/error/code"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let msg = parsed
            .as_ref()
            .and_then(|v| v.pointer("/error/message"))
            .and_then(|x| x.as_str())
            .unwrap_or(body);
        if status.as_u16() == 404 || code.eq_ignore_ascii_case("itemNotFound") {
            return StorageError::NotFound(format!("onedrive: {msg}"));
        }
        if status.as_u16() == 409 || code.eq_ignore_ascii_case("nameAlreadyExists") {
            return StorageError::AlreadyExists(format!("onedrive: {msg}"));
        }
        if status.as_u16() == 401 {
            return StorageError::Config(format!(
                "onedrive: 访问令牌无效（HTTP 401 {code}），请重新授权: {msg}"
            ));
        }
        if status.as_u16() == 429 {
            return StorageError::Backend(format!(
                "onedrive: API 触发限流（HTTP 429 {code}），请稍后重试: {msg}"
            ));
        }
        be(format!("HTTP {status} ({code}): {msg}"))
    }

    async fn graph_request(
        &self,
        method: reqwest::Method,
        url: &str,
        json_body: Option<&Value>,
        raw_body: Option<(Bytes, &str)>,
    ) -> Result<reqwest::Response> {
        let mut refreshed_after_401 = false;
        let mut backoff_attempt = 0u32;
        loop {
            let token = self.ensure_access_token(false).await?;
            let mut rb = self.http.request(method.clone(), url).bearer_auth(token);
            if let Some(j) = json_body {
                rb = rb.json(j);
            } else if let Some((b, ctype)) = &raw_body {
                rb = rb.header("Content-Type", *ctype).body(b.clone());
            }
            let resp = match rb.send().await {
                Ok(r) => r,
                Err(e) if backoff_attempt < 3 => {
                    let delay = self.retry_base_ms.saturating_mul(1u64 << backoff_attempt);
                    if delay > 0 {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                    backoff_attempt += 1;
                    let _ = e;
                    continue;
                }
                Err(e) => return Err(be_reqwest(e)),
            };
            let st = resp.status();
            if st.as_u16() == 401 && !refreshed_after_401 {
                refreshed_after_401 = true;
                self.ensure_access_token(true).await?;
                continue;
            }
            if (st.as_u16() == 429 || st.as_u16() == 503 || st.as_u16() == 504)
                && backoff_attempt < 3
            {
                let delay = Self::parse_retry_after(
                    &resp,
                    self.retry_base_ms.saturating_mul(1u64 << backoff_attempt),
                );
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                backoff_attempt += 1;
                continue;
            }
            if !st.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(Self::map_graph_error(st, &body));
            }
            return Ok(resp);
        }
    }

    async fn graph_json(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let resp = self.graph_request(method, url, body, None).await?;
        let text = resp.text().await.map_err(be_reqwest)?;
        if text.trim().is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str(&text).map_err(be)
    }

    fn item_to_entry(parent_rel: &str, v: &Value) -> Entry {
        let name = v
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let is_dir = v.get("folder").is_some();
        let size = if is_dir {
            0
        } else {
            v.get("size").and_then(|x| x.as_u64()).unwrap_or(0)
        };
        let modified_unix = v
            .get("lastModifiedDateTime")
            .and_then(|x| x.as_str())
            .and_then(parse_rfc3339);
        let path = if parent_rel.is_empty() {
            name.clone()
        } else {
            format!("{parent_rel}/{name}")
        };
        Entry {
            path,
            name,
            is_dir,
            size,
            modified_unix,
        }
    }

    async fn get_item(&self, rel: &str) -> Result<Value> {
        let full = self.full_path(rel)?;
        self.graph_json(reqwest::Method::GET, &self.item_url(&full), None)
            .await
    }

    /// Ensures a directory exists and returns its `(id, drive_id)` from Graph.
    async fn ensure_dir_meta(&self, rel: &str) -> Result<(String, Option<String>)> {
        let p = norm(rel)?;
        let mut cur_rel = String::new();
        let mut meta = self.get_item("").await?;
        for seg in p.split('/').filter(|s| !s.is_empty()) {
            let next_rel = if cur_rel.is_empty() {
                seg.to_string()
            } else {
                format!("{cur_rel}/{seg}")
            };
            match self.get_item(&next_rel).await {
                Ok(existing) => {
                    if existing.get("folder").is_none() {
                        return Err(StorageError::AlreadyExists(format!(
                            "onedrive: '{next_rel}' is a file"
                        )));
                    }
                    meta = existing;
                }
                Err(StorageError::NotFound(_)) => {
                    let parent_full = self.full_path(&cur_rel)?;
                    let url = self.item_suffix_url(&parent_full, "children");
                    let body = json!({
                        "name": seg,
                        "folder": {},
                        "@microsoft.graph.conflictBehavior": "fail"
                    });
                    match self
                        .graph_json(reqwest::Method::POST, &url, Some(&body))
                        .await
                    {
                        Ok(created) => meta = created,
                        Err(StorageError::AlreadyExists(_)) => {
                            let existing = self.get_item(&next_rel).await?;
                            if existing.get("folder").is_none() {
                                return Err(StorageError::AlreadyExists(format!(
                                    "onedrive: '{next_rel}' is a file"
                                )));
                            }
                            meta = existing;
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(e) => return Err(e),
            }
            cur_rel = next_rel;
        }
        let id = meta
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            return Err(be(format!("missing folder id for '{p}'")));
        }
        let drive_id = meta
            .pointer("/parentReference/driveId")
            .and_then(|x| x.as_str())
            .map(String::from)
            .or_else(|| self.drive_id.clone());
        Ok((id, drive_id))
    }

    async fn upload_session(
        &self,
        full: &str,
        src: &Src,
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<()> {
        let create_url = self.item_suffix_url(full, "createUploadSession");
        let sess = self
            .graph_json(
                reqwest::Method::POST,
                &create_url,
                Some(&json!({
                    "item": {
                        "@microsoft.graph.conflictBehavior": "replace"
                    }
                })),
            )
            .await?;
        let upload_url = sess
            .get("uploadUrl")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| be("createUploadSession returned no uploadUrl"))?
            .to_string();

        let total = src.len();
        let mut off = 0u64;
        while off < total {
            let len = self.part_size.min(total - off);
            let end = off + len - 1;
            let chunk = src.slice(off, len).await?;
            let range_hdr = format!("bytes {off}-{end}/{total}");

            let mut attempt = 0u32;
            loop {
                // Note: Graph uploadUrl is pre-authenticated; omit Authorization header.
                let res = self
                    .http
                    .put(&upload_url)
                    .header("Content-Length", len.to_string())
                    .header("Content-Range", &range_hdr)
                    .header("Content-Type", "application/octet-stream")
                    .body(chunk.clone())
                    .send()
                    .await;
                match res {
                    Ok(r) if r.status().is_success() => break,
                    Ok(r) => {
                        let st = r.status();
                        let retryable = st.as_u16() == 408
                            || st.as_u16() == 429
                            || (500..=599).contains(&st.as_u16());
                        if retryable && attempt < 3 {
                            let delay = Self::parse_retry_after(
                                &r,
                                self.retry_base_ms.saturating_mul(1u64 << attempt),
                            );
                            if !delay.is_zero() {
                                tokio::time::sleep(delay).await;
                            }
                            attempt += 1;
                            continue;
                        }
                        let body = r.text().await.unwrap_or_default();
                        return Err(Self::map_graph_error(st, &body));
                    }
                    Err(e) if attempt < 3 => {
                        let delay = self.retry_base_ms.saturating_mul(1u64 << attempt);
                        if delay > 0 {
                            tokio::time::sleep(Duration::from_millis(delay)).await;
                        }
                        attempt += 1;
                        let _ = e;
                    }
                    Err(e) => {
                        return Err(be(format!("upload chunk {range_hdr}: {}", e.without_url())))
                    }
                }
            }
            off += len;
            on_progress(off);
        }
        Ok(())
    }

    async fn upload(
        &self,
        path: &str,
        src: Src,
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<()> {
        let (parent, _name) = Self::split(path)?;
        if !parent.is_empty() {
            self.ensure_dir_meta(&parent).await?;
        }
        let full = self.full_path(path)?;
        let n = src.len();
        let simple_limit = SIMPLE_UPLOAD_MAX.min(self.part_size);
        if n <= simple_limit {
            let data = src.slice(0, n).await?;
            let url = self.item_suffix_url(&full, "content");
            self.graph_request(
                reqwest::Method::PUT,
                &url,
                None,
                Some((data, "application/octet-stream")),
            )
            .await?;
            on_progress(n);
            Ok(())
        } else {
            self.upload_session(&full, &src, on_progress).await
        }
    }

    async fn poll_copy_monitor(&self, monitor_url: &str) -> Result<()> {
        for attempt in 0..60u32 {
            let resp = self
                .http
                .get(monitor_url)
                .send()
                .await
                .map_err(be_reqwest)?;
            let st = resp.status();
            if !st.is_success() {
                let body = resp.text().await.unwrap_or_default();
                return Err(Self::map_graph_error(st, &body));
            }
            let v: Value = resp.json().await.map_err(be_reqwest)?;
            let status = v
                .get("status")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            match status.as_str() {
                "completed" => return Ok(()),
                "failed" | "deletefailed" => {
                    let desc = v
                        .pointer("/error/message")
                        .or_else(|| v.get("statusDescription"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("copy failed");
                    return Err(be(format!("async copy failed: {desc}")));
                }
                _ => {
                    let delay = self
                        .retry_base_ms
                        .saturating_mul((attempt.min(4) + 1) as u64)
                        .min(1000);
                    if delay > 0 {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                }
            }
        }
        Err(be("async copy timed out waiting for monitor completion"))
    }
}

#[async_trait]
impl StorageDriver for OneDriveDriver {
    fn kind(&self) -> &'static str {
        "onedrive"
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let p = norm(path)?;
        let full = self.full_path(&p)?;
        let mut next_url = format!("{}?$top=200", self.item_suffix_url(&full, "children"));
        let mut out = Vec::new();
        loop {
            let v = self
                .graph_json(reqwest::Method::GET, &next_url, None)
                .await?;
            if let Some(arr) = v.get("value").and_then(|x| x.as_array()) {
                for item in arr {
                    out.push(Self::item_to_entry(&p, item));
                }
            }
            match v
                .get("@odata.nextLink")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
            {
                Some(next) => next_url = next.to_string(),
                None => break,
            }
        }
        Ok(out)
    }

    async fn list_recursive(&self, path: &str) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut stack = vec![norm(path)?];
        while let Some(dir) = stack.pop() {
            for e in self.list(&dir).await? {
                if e.is_dir {
                    stack.push(e.path.clone());
                }
                out.push(e);
            }
        }
        Ok(out)
    }

    async fn stat(&self, path: &str) -> Result<Entry> {
        let p = norm(path)?;
        let v = self.get_item(&p).await?;
        if p.is_empty() {
            return Ok(Entry {
                path: String::new(),
                name: String::new(),
                is_dir: true,
                size: 0,
                modified_unix: v
                    .get("lastModifiedDateTime")
                    .and_then(|x| x.as_str())
                    .and_then(parse_rfc3339),
            });
        }
        let parent = p.rsplit_once('/').map(|(a, _)| a).unwrap_or("");
        Ok(Self::item_to_entry(parent, &v))
    }

    async fn read(&self, path: &str, range: Option<ByteRange>) -> Result<ByteStream> {
        let p = norm(path)?;
        let meta = self.get_item(&p).await?;
        if meta.get("folder").is_some() {
            return Err(StorageError::Config(
                "onedrive: cannot read a directory".into(),
            ));
        }
        let dl_url = meta
            .get("@microsoft.graph.downloadUrl")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let range_hdr = range.map(|r| match r.end {
            Some(e) if e > r.start => format!("bytes={}-{}", r.start, e - 1),
            _ => format!("bytes={}-", r.start),
        });

        let resp = if let Some(url) = dl_url {
            // Pre-authenticated CDN download URL (no Authorization header).
            let mut rb = self.http.get(&url);
            if let Some(h) = &range_hdr {
                rb = rb.header("Range", h);
            }
            let r = rb.send().await.map_err(be_reqwest)?;
            if !r.status().is_success() {
                let st = r.status();
                let body = r.text().await.unwrap_or_default();
                return Err(Self::map_graph_error(st, &body));
            }
            r
        } else {
            let full = self.full_path(&p)?;
            let url = self.item_suffix_url(&full, "content");
            let token = self.ensure_access_token(false).await?;
            let mut rb = self.http.get(&url).bearer_auth(token);
            if let Some(h) = &range_hdr {
                rb = rb.header("Range", h);
            }
            let r = rb.send().await.map_err(be_reqwest)?;
            if !r.status().is_success() {
                let st = r.status();
                let body = r.text().await.unwrap_or_default();
                return Err(Self::map_graph_error(st, &body));
            }
            r
        };

        let partial = resp.status().as_u16() == 206;
        let s = resp
            .bytes_stream()
            .map_err(|e| std::io::Error::other(e.without_url()));
        if let (Some(r), false) = (range, partial) {
            let all: Vec<Bytes> = s.try_collect().await.map_err(be)?;
            let buf: Vec<u8> = all.concat();
            let st = (r.start as usize).min(buf.len());
            let en = r
                .end
                .map(|e| e as usize)
                .unwrap_or(buf.len())
                .min(buf.len());
            return Ok(futures::stream::iter(vec![Ok(Bytes::copy_from_slice(
                &buf[st..en.max(st)],
            ))])
            .boxed());
        }
        Ok(s.boxed())
    }

    async fn write(&self, path: &str, data: Bytes) -> Result<()> {
        self.upload(path, Src::Mem(data), &|_| {}).await
    }

    async fn write_stream(
        &self,
        path: &str,
        mut data: ByteStream,
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<u64> {
        let src = Src::spool(&mut data, "onedrive").await?;
        let n = src.len();
        self.upload(path, src, on_progress).await?;
        Ok(n)
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        let p = norm(path)?;
        if p.is_empty() {
            return Ok(());
        }
        self.ensure_dir_meta(&p).await.map(|_| ())
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        let (fp, fname) = Self::split(from)?;
        let (tp, tname) = Self::split(to)?;
        let full_from = self.full_path(from)?;
        let mut body = serde_json::Map::new();
        if fname != tname {
            body.insert("name".into(), json!(tname));
        }
        if fp != tp {
            let (dst_parent_id, _) = self.ensure_dir_meta(&tp).await?;
            body.insert("parentReference".into(), json!({ "id": dst_parent_id }));
        }
        if body.is_empty() {
            return Ok(());
        }
        self.graph_json(
            reqwest::Method::PATCH,
            &self.item_url(&full_from),
            Some(&Value::Object(body)),
        )
        .await?;
        Ok(())
    }

    async fn r#move(&self, from: &str, to: &str) -> Result<()> {
        self.rename(from, to).await
    }

    async fn copy(&self, from: &str, to: &str) -> Result<()> {
        let (tp, tname) = Self::split(to)?;
        let (dst_parent_id, drive_id) = self.ensure_dir_meta(&tp).await?;
        let full_from = self.full_path(from)?;
        let mut parent_ref = serde_json::Map::new();
        parent_ref.insert("id".into(), json!(dst_parent_id));
        if let Some(did) = drive_id {
            parent_ref.insert("driveId".into(), json!(did));
        }
        let body = json!({
            "parentReference": Value::Object(parent_ref),
            "name": tname,
        });
        let resp = self
            .graph_request(
                reqwest::Method::POST,
                &self.item_suffix_url(&full_from, "copy"),
                Some(&body),
                None,
            )
            .await?;
        if resp.status().as_u16() == 202 {
            if let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .filter(|s| !s.is_empty())
            {
                self.poll_copy_monitor(loc).await?;
            }
        }
        Ok(())
    }

    async fn delete(&self, path: &str) -> Result<()> {
        let p = norm(path)?;
        if p.is_empty() {
            return Err(StorageError::Config(
                "onedrive: refusing to delete mount root".into(),
            ));
        }
        let full = self.full_path(&p)?;
        match self
            .graph_request(reqwest::Method::DELETE, &self.item_url(&full), None, None)
            .await
        {
            Ok(_) | Err(StorageError::NotFound(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    async fn link(&self, path: &str, _expire: Duration) -> Result<Option<String>> {
        let p = norm(path)?;
        if p.is_empty() {
            return Ok(None);
        }
        let meta = self.get_item(&p).await?;
        if meta.get("folder").is_some() {
            return Ok(None);
        }
        Ok(meta
            .get("@microsoft.graph.downloadUrl")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from))
    }

    async fn thumbnail(&self, path: &str) -> Result<Option<RemoteThumbnail>> {
        let p = norm(path)?;
        if p.is_empty() {
            return Ok(None);
        }
        let full = self.full_path(&p)?;
        let url = self.item_suffix_url(&full, "thumbnails");
        let v = match self.graph_json(reqwest::Method::GET, &url, None).await {
            Ok(v) => v,
            Err(StorageError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let thumb_url = v
            .get("value")
            .and_then(|x| x.as_array())
            .and_then(|arr| arr.first())
            .and_then(|set| {
                ["large", "medium", "small"].iter().find_map(|k| {
                    set.get(*k)
                        .and_then(|o| o.get("url"))
                        .and_then(|u| u.as_str())
                })
            })
            .map(str::trim)
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(String::from);
        let Some(thumb_url) = thumb_url else {
            return Ok(None);
        };
        Ok(Some(RemoteThumbnail {
            url: thumb_url,
            trusted_hosts: ONEDRIVE_TRUSTED_THUMB_HOSTS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            allow_loopback_host: loopback_host_of(&self.graph_ep),
            headers: Vec::new(),
        }))
    }

    async fn space(&self) -> Result<Option<DriveSpace>> {
        let v = self
            .graph_json(reqwest::Method::GET, &self.drive_base(), None)
            .await?;
        let quota = v.get("quota").unwrap_or(&Value::Null);
        let total = quota.get("total").and_then(|x| x.as_u64());
        let used = quota.get("used").and_then(|x| x.as_u64());
        let remaining = quota.get("remaining").and_then(|x| x.as_u64());
        let Some(total_bytes) = total.filter(|t| *t > 0) else {
            return Ok(None);
        };
        let used_bytes = used
            .or_else(|| remaining.map(|r| total_bytes.saturating_sub(r)))
            .unwrap_or(0);
        let free_bytes = remaining.unwrap_or_else(|| total_bytes.saturating_sub(used_bytes));
        Ok(Some(DriveSpace {
            total: Some(total_bytes),
            used: Some(used_bytes),
            free: Some(free_bytes),
        }))
    }

    fn set_option_sink(&self, sink: crate::OptionSink) {
        *self.sink.lock().unwrap() = Some(sink);
    }
}
