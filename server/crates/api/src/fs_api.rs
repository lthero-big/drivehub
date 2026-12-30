//! Core file API (DEPTAI-469): mounts, unified tree, list/stat/download(Range)/upload/
//! mkdir/rename/move/copy/delete, tasks.
use crate::auth::{Principal, CH_API};
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::tasks::TaskInfo;
use crate::vfs::{collect_secret_values, MountConfig, MountHealthItem, MountSpace, Resolved};
use crate::AppState;
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use drivehub_core::acl::{COPY, CREATE, DELETE, DOWNLOAD, EDIT, MOVE, READ, RENAME, SHARE, UPLOAD};
use drivehub_core::crypto::{is_secret_option_key, redact_secrets};
use drivehub_storage::{build_driver, ByteRange, Entry, TransferMode};
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use utoipa::{IntoParams, ToSchema};

#[derive(Debug, Serialize, ToSchema)]
pub struct FsItem {
    pub name: String,
    /// Virtual path `/mount/...`
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_unix: Option<i64>,
    /// Set on virtual-root entries (mount points).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mount_kind: Option<String>,
    /// Inferred or user-selected mount brand (e.g. `onedrive`, `p115`, `pikpak`, `openlist`, `rclone`, `fs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mount_brand: Option<String>,
    /// Optional custom cached cover URL (`/api/mounts/covers/file/...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    /// Optional cover display fit (`auto` | `contain` | `cover`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_fit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

fn infer_mount_brand(cfg: &MountConfig) -> String {
    if let Some(b) = cfg
        .options
        .get("cover_brand")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return b.to_lowercase();
    }
    let k = cfg.kind.to_lowercase();
    if k == "115" || k == "p115" {
        return "p115".into();
    }
    if matches!(k.as_str(), "onedrive" | "pikpak" | "fs" | "s3") {
        return k;
    }
    let ep = cfg
        .options
        .get("endpoint")
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    if ep.contains("openlist") || ep.contains(":8471") || ep.contains("/dav") {
        return "openlist".into();
    }
    if ep.contains("rclone") || ep.contains(":8090") {
        return "rclone".into();
    }
    k
}

fn mount_cover_meta(cfg: &MountConfig) -> (Option<String>, Option<String>, Option<String>) {
    let brand = Some(infer_mount_brand(cfg));
    let cover_url = cfg
        .options
        .get("cover_url")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cover_fit = cfg
        .options
        .get("cover_fit")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    (brand, cover_url, cover_fit)
}

fn vjoin(mount: &str, rel: &str) -> String {
    if rel.is_empty() {
        format!("/{mount}")
    } else {
        format!("/{mount}/{rel}")
    }
}

pub(crate) fn item(mount: &str, e: &Entry) -> FsItem {
    FsItem {
        name: e.name.clone(),
        path: vjoin(mount, &e.path),
        is_dir: e.is_dir,
        size: e.size,
        modified_unix: e.modified_unix,
        mount_kind: None,
        mount_brand: None,
        cover_url: None,
        cover_fit: None,
        read_only: None,
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListQuery {
    /// Virtual directory path, default "/"
    pub path: Option<String>,
    /// 1-based page, default 1
    pub page: Option<usize>,
    /// default 100, max 1000
    pub per_page: Option<usize>,
    /// name | size | modified (dirs always first)
    pub sort: Option<String>,
    /// asc | desc
    pub order: Option<String>,
    /// bypass the TTL listing cache
    pub refresh: Option<bool>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ListResp {
    pub path: String,
    pub total: usize,
    pub page: usize,
    pub per_page: usize,
    pub items: Vec<FsItem>,
    /// True when served from stale directory cache (e.g. while mount is cooling down).
    #[serde(default, skip_serializing_if = "is_false")]
    pub stale: bool,
    /// Optional user-facing notice banner when returning cached/degraded results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Optional machine-readable warning code (e.g. `p115_rate_limited`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning_code: Option<String>,
    /// Remaining cooldown seconds before retrying upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
    /// Storage driver kind of the active mount (omitted on virtual root `/`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_kind: Option<String>,
    /// Whether the current principal may create shares in this directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_share: Option<bool>,
}

/// Lists a virtual directory ("/" lists visible mount points).
#[utoipa::path(get, path = "/api/fs/list", params(ListQuery),
    responses((status = 200, body = ListResp), (status = 404, body = ErrorBody)))]
pub async fn list(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<ListResp>> {
    let path = q.path.clone().unwrap_or_else(|| "/".into());
    let real = p.map_in(&path)?;
    if !real.is_empty() {
        st.authorize(&p, &real, READ, CH_API, "list")?;
        if q.page.unwrap_or(1) <= 1 {
            st.audit(&p, CH_API, "list", &real, true, "");
        }
    }
    let mut stale = false;
    let mut warning = None;
    let mut warning_code = None;
    let mut retry_after_secs = None;
    let mut mount_kind = None;
    let mut items: Vec<FsItem> = match st.vfs.resolve(&real)? {
        Resolved::Root => st
            .vfs
            .mounts()
            .into_iter()
            .filter(|m| m.cfg.listed() && st.can_see_mount(&p, &m.cfg.name))
            .map(|m| {
                let (mount_brand, cover_url, cover_fit) = mount_cover_meta(&m.cfg);
                FsItem {
                    name: m.cfg.name.clone(),
                    path: format!("/{}", m.cfg.name),
                    is_dir: true,
                    size: 0,
                    modified_unix: None,
                    mount_kind: Some(m.cfg.kind.clone()),
                    mount_brand,
                    cover_url,
                    cover_fit,
                    read_only: Some(m.cfg.read_only),
                }
            })
            .collect(),
        Resolved::InMount { mount, rel } => {
            mount_kind = Some(mount.cfg.kind.clone());
            let outcome = st
                .vfs
                .list_with_meta(&mount, &rel, q.refresh.unwrap_or(false))
                .await?;
            stale = outcome.stale;
            warning = outcome.warning;
            warning_code = outcome.warning_code;
            retry_after_secs = outcome.retry_after_secs;
            outcome
                .entries
                .iter()
                .map(|e| item(&mount.cfg.name, e))
                .filter(|i| i.name != crate::share_api::ROOMS_DIR)
                .filter(|i| st.perms(&p, &i.path).has(READ))
                .filter_map(|mut i| {
                    i.path = p.map_out(&i.path)?;
                    Some(i)
                })
                .collect()
        }
    };
    let root = items.iter().any(|i| i.mount_kind.is_some());
    if !(root && q.sort.is_none()) {
        let desc = q.order.as_deref() == Some("desc");
        let sort = q.sort.clone().unwrap_or_else(|| "name".into());
        items.sort_by(|a, b| {
            let o = match sort.as_str() {
                "size" => a.size.cmp(&b.size),
                "modified" => a.modified_unix.cmp(&b.modified_unix),
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            };
            let o = if desc { o.reverse() } else { o };
            b.is_dir.cmp(&a.is_dir).then(o)
        });
    }
    let per_page = q.per_page.unwrap_or(100).clamp(1, 1000);
    let page = q.page.unwrap_or(1).max(1);
    let total = items.len();
    let items = items
        .into_iter()
        .skip((page - 1) * per_page)
        .take(per_page)
        .collect();
    let can_share = Some(if real.is_empty() {
        p.user.is_some()
            && (p.is_admin()
                || st.perms(&p, "").has(SHARE)
                || st.vfs.mounts().iter().any(|m| {
                    m.cfg.listed()
                        && st.can_see_mount(&p, &m.cfg.name)
                        && st.perms(&p, &m.cfg.name).has(SHARE)
                }))
    } else {
        p.user.is_some() && st.perms(&p, &real).has(SHARE)
    });
    Ok(Json(ListResp {
        path: format!("/{}", drivehub_storage::norm(&path)?),
        total,
        page,
        per_page,
        items,
        stale,
        warning,
        warning_code,
        retry_after_secs,
        mount_kind,
        can_share,
    }))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct PathQuery {
    /// Virtual path `/mount/...`
    pub path: String,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct DownloadQuery {
    /// Virtual path `/mount/...`
    pub path: String,
    /// In-browser preview (audited as `preview` instead of `download`)
    pub preview: Option<bool>,
    /// Force server-side streaming proxy instead of a 302 direct-link redirect
    /// (keeps same-origin Range reads working for PDF preview and cover thumbnails).
    pub proxy: Option<bool>,
}

/// File / directory metadata.
#[utoipa::path(get, path = "/api/fs/stat", params(PathQuery),
    responses((status = 200, body = FsItem), (status = 404, body = ErrorBody)))]
pub async fn stat(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Json<FsItem>> {
    let real = p.map_in(&q.path)?;
    if !real.is_empty() {
        st.authorize(&p, &real, READ, CH_API, "stat")?;
    }
    let user_path = format!("/{}", drivehub_storage::norm(&q.path)?);
    match st.vfs.resolve(&real)? {
        Resolved::Root => Ok(Json(FsItem {
            name: String::new(),
            path: "/".into(),
            is_dir: true,
            size: 0,
            modified_unix: None,
            mount_kind: None,
            mount_brand: None,
            cover_url: None,
            cover_fit: None,
            read_only: Some(true),
        })),
        Resolved::InMount { mount, rel } => {
            let e = mount.driver.stat(&rel).await?;
            let mut it = item(&mount.cfg.name, &e);
            it.path = user_path;
            if rel.is_empty() {
                let (mount_brand, cover_url, cover_fit) = mount_cover_meta(&mount.cfg);
                it.name = mount.cfg.name.clone();
                it.mount_kind = Some(mount.cfg.kind.clone());
                it.mount_brand = mount_brand;
                it.cover_url = cover_url;
                it.cover_fit = cover_fit;
                it.read_only = Some(mount.cfg.read_only);
            }
            Ok(Json(it))
        }
    }
}

/// Parses a single `bytes=` range against `size`. Ok(None) = no/ignored header.
#[allow(clippy::result_unit_err)]
pub fn parse_range(h: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = h.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    if spec.contains(',') {
        return Ok(None); // multi-range not supported: serve whole body
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        (size.saturating_sub(n), size.saturating_sub(1))
    } else {
        let s: u64 = a.parse().map_err(|_| ())?;
        let e: u64 = if b.is_empty() {
            size.saturating_sub(1)
        } else {
            b.parse::<u64>()
                .map_err(|_| ())?
                .min(size.saturating_sub(1))
        };
        (s, e)
    };
    if size == 0 || start > end || start >= size {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// Downloads a file. Supports `Range: bytes=a-b`; honours the mount transfer mode
/// (direct/auto → 302 to a presigned link when the backend offers one, else proxy).
#[utoipa::path(get, path = "/api/fs/download", params(DownloadQuery),
    responses((status = 200, description = "file bytes"), (status = 206, description = "partial content"),
              (status = 302, description = "redirect to direct link"), (status = 416, description = "bad range"),
              (status = 404, body = ErrorBody)))]
pub async fn download(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Query(q): Query<DownloadQuery>,
) -> ApiResult<Response> {
    let real = p.map_in(&q.path)?;
    st.authorize(&p, &real, DOWNLOAD, CH_API, "download")?;
    let (mount, rel) = st.vfs.resolve_in(&real, false)?;
    let e = mount.driver.stat(&rel).await?;
    if e.is_dir {
        return Err(ApiError::bad("is a directory"));
    }
    let preview = q.preview.unwrap_or(false);
    let force_proxy = q.proxy.unwrap_or(false);
    let r = serve_entry_opts(&mount, &rel, &e, &headers, false, force_proxy).await?;
    if counts_as_download(&headers) {
        st.audit_ev(
            crate::audit::AuditEvent::new(
                &p,
                CH_API,
                if preview { "preview" } else { "download" },
                &real,
                true,
                "",
            )
            .bytes(e.size as i64),
        );
    }
    Ok(r)
}

/// True unless this is a Range continuation (`bytes=N-` with N > 0).
pub fn counts_as_download(headers: &HeaderMap) -> bool {
    let Some(r) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    match r
        .trim()
        .strip_prefix("bytes=")
        .and_then(|x| x.split_once('-'))
    {
        Some((a, _)) if !a.is_empty() => a.trim().parse::<u64>().map(|n| n == 0).unwrap_or(true),
        Some(_) => false, // suffix range
        None => true,
    }
}

/// Serves one file entry (Range, mime, sandbox CSP; direct-link redirect when allowed).
pub(crate) async fn serve_entry(
    mount: &crate::vfs::Mount,
    rel: &str,
    e: &Entry,
    headers: &HeaderMap,
    attachment: bool,
) -> ApiResult<Response> {
    serve_entry_opts(mount, rel, e, headers, attachment, false).await
}

pub(crate) async fn serve_entry_opts(
    mount: &crate::vfs::Mount,
    rel: &str,
    e: &Entry,
    headers: &HeaderMap,
    attachment: bool,
    force_proxy: bool,
) -> ApiResult<Response> {
    let rel = rel.to_string();
    if !force_proxy && mount.cfg.mode() != TransferMode::Proxy {
        if let Some(url) = mount.driver.link(&rel, Duration::from_secs(3600)).await? {
            return Ok((
                StatusCode::FOUND,
                [
                    (header::LOCATION, url),
                    ("x-drivehub-transfer".parse().unwrap(), "direct".to_string()),
                ],
            )
                .into_response());
        }
    }
    let mime = mime_of(&e.name);
    let disp = format!(
        "{}; filename*=UTF-8''{}",
        if attachment { "attachment" } else { "inline" },
        pct(&e.name)
    );
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let parsed = match range {
        Some(r) => match parse_range(r, e.size) {
            Ok(v) => v,
            Err(()) => {
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{}", e.size))],
                )
                    .into_response());
            }
        },
        None => None,
    };
    let (status, br, len) = match parsed {
        Some((s, en)) => (
            StatusCode::PARTIAL_CONTENT,
            Some(ByteRange {
                start: s,
                end: Some(en + 1),
            }),
            en - s + 1,
        ),
        None => (StatusCode::OK, None, e.size),
    };
    let stream = mount.driver.read(&rel, br).await?;
    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, disp)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header("x-drivehub-transfer", "proxy");
    // Active content (html/svg/…) from user storage must not run with this origin's rights.
    if !(mime.starts_with("image/") && mime != "image/svg+xml"
        || mime.starts_with("video/")
        || mime.starts_with("audio/")
        || mime == "application/pdf")
    {
        resp = resp.header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:",
        );
    }
    if let Some((s, en)) = parsed {
        resp = resp.header(header::CONTENT_RANGE, format!("bytes {s}-{en}/{}", e.size));
    }
    Ok(resp.body(Body::from_stream(stream)).unwrap())
}

pub(crate) fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

pub(crate) fn mime_of(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "txt" | "log" | "md" | "markdown" | "csv" | "tsv" | "ini" | "conf" | "toml" | "yaml"
        | "yml" | "rs" | "go" | "py" | "js" | "ts" | "tsx" | "jsx" | "java" | "kt" | "c" | "h"
        | "cpp" | "hpp" | "cs" | "sh" | "sql" | "xml" | "css" | "vue" | "rb" | "php" | "swift"
        | "lua" | "srt" | "vtt" => "text/plain; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "m2ts" => "video/mp2t",
        "flv" => "video/x-flv",
        "wmv" => "video/x-ms-wmv",
        "ogv" => "video/ogg",
        "3gp" => "video/3gpp",
        "mpg" | "mpeg" => "video/mpeg",
        "m3u8" => "application/vnd.apple.mpegurl",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "flac" => "audio/flac",
        "weba" => "audio/webm",
        "mka" => "audio/x-matroska",
        "aiff" | "aif" => "audio/aiff",
        "wma" => "audio/x-ms-wma",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct UploadQuery {
    /// Target virtual file path `/mount/dir/name.ext`
    pub path: String,
    /// Overwrite an existing file (default true)
    pub overwrite: Option<bool>,
}

/// Uploads a file; the request body is the raw file content (streamed).
#[utoipa::path(put, path = "/api/fs/upload", params(UploadQuery), request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses((status = 200, body = FsItem), (status = 403, body = ErrorBody), (status = 409, body = ErrorBody)))]
pub async fn upload(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> ApiResult<Json<FsItem>> {
    let real = p.map_in(&q.path)?;
    let (mount, rel) = st.vfs.resolve_in(&real, true)?;
    let exists = mount.driver.stat(&rel).await.ok();
    if exists.as_ref().is_some_and(|e| e.is_dir) {
        return Err(ApiError(StatusCode::CONFLICT, "is a directory".into()));
    }
    let need = if exists.is_some() {
        UPLOAD | EDIT
    } else {
        UPLOAD
    };
    st.authorize(&p, &real, need, CH_API, "upload")?;
    if exists.is_some() && !q.overwrite.unwrap_or(true) {
        return Err(ApiError(StatusCode::CONFLICT, "file exists".into()));
    }
    let len = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    st.check_quota(&p, len.unwrap_or(0)).await?;
    let stream = body.into_data_stream().map_err(std::io::Error::other);
    let n = mount
        .driver
        .write_stream(&rel, Box::pin(stream), &|_| {})
        .await?;
    st.vfs.invalidate(&mount.cfg.name);
    st.gallery.invalidate_manifest_for_path(&real);
    st.add_usage(&p, n as i64 - exists.map(|e| e.size as i64).unwrap_or(0))
        .await;
    st.audit_ev(
        crate::audit::AuditEvent::new(&p, CH_API, "upload", &real, true, "").bytes(n as i64),
    );
    let e = mount.driver.stat(&rel).await?;
    st.index_upsert(&mount.cfg.name, &e).await;
    let mut it = item(&mount.cfg.name, &e);
    it.path = p.map_out(&it.path).unwrap_or_default();
    Ok(Json(it))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PathBody {
    pub path: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct OkResp {
    pub ok: bool,
    /// Present when the operation runs as a background task (cross-storage copy/move).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<i64>,
}

/// Creates a directory (parents included).
#[utoipa::path(post, path = "/api/fs/mkdir", request_body = PathBody, responses((status = 200, body = OkResp)))]
pub async fn mkdir(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<PathBody>,
) -> ApiResult<Json<OkResp>> {
    let real = p.map_in(&b.path)?;
    st.authorize(&p, &real, CREATE, CH_API, "mkdir")?;
    let (mount, rel) = st.vfs.resolve_in(&real, true)?;
    mount.driver.mkdir(&rel).await?;
    st.audit(&p, CH_API, "mkdir", &real, true, "");
    st.after_change(&mount.cfg.name);
    Ok(Json(OkResp {
        ok: true,
        task_id: None,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RenameBody {
    pub path: String,
    pub new_name: String,
}

/// Renames a file or directory in place.
#[utoipa::path(post, path = "/api/fs/rename", request_body = RenameBody, responses((status = 200, body = OkResp)))]
pub async fn rename(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<RenameBody>,
) -> ApiResult<Json<OkResp>> {
    if b.new_name.is_empty() || b.new_name.contains('/') || b.new_name == ".." {
        return Err(ApiError::bad("invalid new_name"));
    }
    let real = p.map_in(&b.path)?;
    st.authorize(&p, &real, RENAME, CH_API, "rename")?;
    let (mount, rel) = st.vfs.resolve_in(&real, true)?;
    let to = match rel.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{}", b.new_name),
        None => b.new_name.clone(),
    };
    st.authorize(
        &p,
        &format!("{}/{to}", mount.cfg.name),
        RENAME,
        CH_API,
        "rename",
    )?;
    mount.driver.rename(&rel, &to).await?;
    let to_real = format!("{}/{to}", mount.cfg.name);
    crate::tags_api::on_move(&st, &real, &to_real).await;
    crate::gallery::on_move(&st, &real, &to_real).await;
    st.audit(&p, CH_API, "rename", &real, true, &b.new_name);
    st.after_change(&mount.cfg.name);
    Ok(Json(OkResp {
        ok: true,
        task_id: None,
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SrcDst {
    /// Source virtual path
    pub src: String,
    /// Full destination virtual path (including the new name)
    pub dst: String,
}

async fn copy_or_move(
    st: AppState,
    p: Principal,
    b: SrcDst,
    kind: &str,
) -> ApiResult<Json<OkResp>> {
    let (src, dst) = (p.map_in(&b.src)?, p.map_in(&b.dst)?);
    let (sm, srel) = st.vfs.resolve_in(&src, kind == "move")?;
    let (dm, drel) = st.vfs.resolve_in(&dst, true)?;
    let se = sm.driver.stat(&srel).await?;
    let src_need = if kind == "move" {
        MOVE
    } else {
        READ | DOWNLOAD | COPY
    };
    st.authorize(&p, &src, src_need, CH_API, kind)?;
    let dst_need = if se.is_dir { CREATE } else { UPLOAD };
    let dst_need = if kind == "move" {
        dst_need | MOVE
    } else {
        dst_need
    };
    st.authorize(&p, &dst, dst_need, CH_API, kind)?;
    st.audit(&p, CH_API, kind, &src, true, &format!("-> /{dst}"));
    if sm.cfg.name == dm.cfg.name {
        if drel == srel || drel.starts_with(&format!("{srel}/")) {
            return Err(ApiError::bad("destination is inside source"));
        }
        if kind == "move" {
            sm.driver.r#move(&srel, &drel).await?;
            crate::tags_api::on_move(&st, &src, &dst).await;
            crate::gallery::on_move(&st, &src, &dst).await;
        } else {
            sm.driver.copy(&srel, &drel).await?;
        }
        st.after_change(&sm.cfg.name);
        return Ok(Json(OkResp {
            ok: true,
            task_id: None,
        }));
    }
    let id = st
        .tasks
        .enqueue(kind, &format!("/{src}"), &format!("/{dst}"))
        .await?;
    Ok(Json(OkResp {
        ok: true,
        task_id: Some(id),
    }))
}

/// Copies; same storage = synchronous, cross-storage = background task (see /api/tasks).
#[utoipa::path(post, path = "/api/fs/copy", request_body = SrcDst, responses((status = 200, body = OkResp)))]
pub async fn copy(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<SrcDst>,
) -> ApiResult<Json<OkResp>> {
    copy_or_move(st, p, b, "copy").await
}

/// Moves; same storage = synchronous rename, cross-storage = background copy+delete task.
#[utoipa::path(post, path = "/api/fs/move", request_body = SrcDst, responses((status = 200, body = OkResp)))]
pub async fn move_(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<SrcDst>,
) -> ApiResult<Json<OkResp>> {
    copy_or_move(st, p, b, "move").await
}

/// Deletes a file or directory (recursive).
#[utoipa::path(post, path = "/api/fs/delete", request_body = PathBody, responses((status = 200, body = OkResp)))]
pub async fn delete(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<PathBody>,
) -> ApiResult<Json<OkResp>> {
    let real = p.map_in(&b.path)?;
    st.authorize(&p, &real, DELETE, CH_API, "delete")?;
    let (mount, rel) = st.vfs.resolve_in(&real, true)?;
    let size = mount
        .driver
        .stat(&rel)
        .await
        .ok()
        .filter(|e| !e.is_dir)
        .map(|e| e.size as i64);
    mount.driver.delete(&rel).await?;
    crate::tags_api::on_delete(&st, &real).await;
    crate::gallery::on_delete(&st, &real).await;
    if let Some(sz) = size {
        st.add_usage(&p, -sz).await;
    }
    st.audit(&p, CH_API, "delete", &real, true, "");
    st.after_change(&mount.cfg.name);
    Ok(Json(OkResp {
        ok: true,
        task_id: None,
    }))
}

/// Accept split 115 fields, persist only the composed cookie, and drop the
/// split keys so they are not stored in cleartext next to the cookie.
fn normalize_p115_options_map(kind: &str, options: &mut HashMap<String, String>) {
    if kind != "p115" && kind != "115" {
        return;
    }
    if let Ok(cookie) = drivehub_storage::drivers::p115::cookie_from_options(options) {
        options.insert("cookie".into(), cookie);
        for k in ["uid", "cid", "seid", "kid", "UID", "CID", "SEID", "KID"] {
            options.remove(k);
        }
    }
}

/// Merges stored secret options when the caller sends `"***"` or omits an existing secret key
/// while editing/testing a saved mount of the same kind.
fn merge_saved_secrets(old: &MountConfig, kind: &str, options: &mut HashMap<String, String>) {
    let same_kind = old.kind == kind
        || ((old.kind == "p115" || old.kind == "115") && (kind == "p115" || kind == "115"));
    if !same_kind {
        return;
    }
    for (k, old_v) in &old.options {
        match options.get(k) {
            Some(v) if v == "***" => {
                options.insert(k.clone(), old_v.clone());
            }
            None if is_secret_option_key(k) => {
                // For 115, only reuse stored cookie if the caller did not supply split UID/CID/SEID/KID fields.
                if (kind == "p115" || kind == "115") && k == "cookie" {
                    let has_split = ["uid", "cid", "seid", "kid", "UID", "CID", "SEID", "KID"]
                        .iter()
                        .any(|sk| {
                            options
                                .get(*sk)
                                .is_some_and(|v| !v.trim().is_empty() && v != "***")
                        });
                    if has_split {
                        continue;
                    }
                }
                options.insert(k.clone(), old_v.clone());
            }
            _ => {}
        }
    }
}

#[utoipa::path(get, path = "/api/mounts", responses((status = 200, body = Vec<MountConfig>)))]
pub async fn mounts(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<Vec<MountConfig>>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    Ok(Json(
        st.vfs
            .mounts()
            .iter()
            .map(|m| {
                let mut c = m.cfg.clone();
                for (k, v) in c.options.iter_mut() {
                    if is_secret_option_key(k) {
                        *v = "***".into(); // never echo credentials
                    }
                }
                let h = st.vfs.health_of(&m.cfg.name);
                c.health_status = Some(h.status);
                c.health_error = h.error;
                c.health_checked_at = h.checked_at;
                c.health_latency_ms = h.latency_ms;
                c.health_retry_at = h.retry_at;
                c.health_retry_after_secs = h.retry_after_secs;
                c.space = h.space;
                c
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MountTestReq {
    /// Optional saved mount name; when matched, `"***"` or omitted secrets reuse stored credentials.
    #[serde(default)]
    pub name: Option<String>,
    /// Driver kind (`fs` | `s3` | `webdav` | `p115` | `pikpak` | `onedrive`). Optional when `name` refers to a saved mount.
    #[serde(default)]
    pub kind: Option<String>,
    /// Driver options to test (merged with saved secrets when `name` matches an existing mount).
    #[serde(default)]
    pub options: HashMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct MountTestResp {
    pub ok: bool,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional structured diagnostic code (e.g. `captcha_required`, `cookie_expired`, `oauth_expired`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Optional human-verification URL surfaced by drivers such as PikPak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<MountSpace>,
}

/// Resolves ephemeral one-time tokens (`qr_token` for 115, `oauth_token` for OneDrive)
/// into real driver credentials stored in `AppState::mount_auth`.
fn resolve_ephemeral_mount_tokens(
    st: &AppState,
    p: &Principal,
    kind: &str,
    options: &mut HashMap<String, String>,
    consume: bool,
) -> ApiResult<()> {
    if (kind == "p115" || kind == "115")
        && options
            .get("qr_token")
            .is_some_and(|v| !v.trim().is_empty())
    {
        let token = options.remove("qr_token").unwrap_or_default();
        let resolved = if consume {
            st.mount_auth.take_pending(token.trim(), "p115", p.uid())
        } else {
            st.mount_auth.peek_pending(token.trim(), "p115", p.uid())
        };
        let Some(creds) = resolved else {
            return Err(ApiError::bad("115 扫码凭据无效或已过期，请重新扫码"));
        };
        for (k, v) in creds {
            options.insert(k, v);
        }
    }
    if kind == "onedrive"
        && options
            .get("oauth_token")
            .is_some_and(|v| !v.trim().is_empty())
    {
        let token = options.remove("oauth_token").unwrap_or_default();
        let resolved = if consume {
            st.mount_auth
                .take_pending(token.trim(), "onedrive", p.uid())
        } else {
            st.mount_auth
                .peek_pending(token.trim(), "onedrive", p.uid())
        };
        let Some(creds) = resolved else {
            return Err(ApiError::bad(
                "OneDrive 授权凭据无效或已过期，请重新连接 Microsoft 账号授权",
            ));
        };
        for (k, v) in creds {
            if k == "refresh_token"
                || !options
                    .get(&k)
                    .is_some_and(|cur| !cur.trim().is_empty() && cur != "***")
            {
                options.insert(k, v);
            }
        }
    }
    Ok(())
}

/// Extracts structured diagnostic hints (`error_code`, `verification_url`) from driver errors.
fn classify_mount_error(kind: &str, redacted_error: &str) -> (Option<String>, Option<String>) {
    if kind == "pikpak"
        && (redacted_error.contains("captcha_required")
            || redacted_error.contains("verification_url=")
            || redacted_error.contains("need human verification"))
    {
        let url = redacted_error
            .split("verification_url=")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .map(|u| u.trim_end_matches([')', ',', ';']).to_string())
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"));
        return (Some("captcha_required".into()), url);
    }
    if (kind == "p115" || kind == "115") && redacted_error.contains("访问过于频繁") {
        return (Some("p115_rate_limited".into()), None);
    }
    if (kind == "p115" || kind == "115")
        && (redacted_error.contains("Cookie 过期")
            || redacted_error.contains("登录已失效")
            || redacted_error.contains("错误码 99")
            || redacted_error.contains("错误码 401"))
    {
        return (Some("cookie_expired".into()), None);
    }
    if kind == "onedrive"
        && (redacted_error.contains("invalid_grant")
            || redacted_error.contains("授权已过期")
            || redacted_error.contains("HTTP 401"))
    {
        return (Some("oauth_expired".into()), None);
    }
    (None, None)
}

/// Tests connectivity and optional storage capacity for a draft or saved mount configuration.
/// Never persists the mount, never creates missing local directories, and never echoes secrets.
#[utoipa::path(
    post,
    path = "/api/mounts/test",
    request_body = MountTestReq,
    responses((status = 200, body = MountTestResp), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody))
)]
pub async fn test_mount(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<MountTestReq>,
) -> ApiResult<Json<MountTestResp>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    let existing = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|n| st.vfs.get(n));

    let kind = match req.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(k) => k.to_string(),
        None => existing
            .as_ref()
            .map(|m| m.cfg.kind.clone())
            .ok_or_else(|| ApiError::bad("missing mount kind or saved mount name"))?,
    };

    let mut raw_secrets = collect_secret_values(&req.options);
    let mut options: HashMap<String, String> = if req.options.is_empty() && req.kind.is_none() {
        existing
            .as_ref()
            .map(|m| m.cfg.options.clone())
            .unwrap_or_default()
    } else {
        req.options
            .into_iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .collect()
    };
    // Resolve one-time QR / OAuth tokens FIRST so newly authorized credentials (including
    // updated client_id/client_secret overrides) take precedence over saved mount secrets.
    if let Err(err) = resolve_ephemeral_mount_tokens(&st, &p, &kind, &mut options, false) {
        return Ok(Json(MountTestResp {
            ok: false,
            latency_ms: 0,
            error: Some(err.message),
            error_code: err.error_code,
            verification_url: None,
            space: None,
        }));
    }
    if let Some(old) = &existing {
        merge_saved_secrets(&old.cfg, &kind, &mut options);
    }
    normalize_p115_options_map(&kind, &mut options);
    raw_secrets.extend(collect_secret_values(&options));
    let secret_refs: Vec<&str> = raw_secrets.iter().map(String::as_str).collect();

    let t0 = Instant::now();

    // For local fs, verify the directory exists BEFORE build_driver (which calls create_dir_all).
    if kind == "fs" {
        let Some(root) = options
            .get("root")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        else {
            return Ok(Json(MountTestResp {
                ok: false,
                latency_ms: t0.elapsed().as_millis() as u64,
                error: Some("fs: missing 'root'".into()),
                error_code: None,
                verification_url: None,
                space: None,
            }));
        };
        let path = std::path::Path::new(root);
        if !path.exists() {
            return Ok(Json(MountTestResp {
                ok: false,
                latency_ms: t0.elapsed().as_millis() as u64,
                error: Some(format!("目录不存在：{root}")),
                error_code: None,
                verification_url: None,
                space: None,
            }));
        }
        if !path.is_dir() {
            return Ok(Json(MountTestResp {
                ok: false,
                latency_ms: t0.elapsed().as_millis() as u64,
                error: Some(format!("路径不是目录：{root}")),
                error_code: None,
                verification_url: None,
                space: None,
            }));
        }
    }

    let driver = match build_driver(&kind, &options) {
        Ok(d) => d,
        Err(e) => {
            let redacted = redact_secrets(&e.to_string(), &secret_refs);
            let (error_code, verification_url) = classify_mount_error(&kind, &redacted);
            return Ok(Json(MountTestResp {
                ok: false,
                latency_ms: t0.elapsed().as_millis() as u64,
                error: Some(redacted),
                error_code,
                verification_url,
                space: None,
            }));
        }
    };

    let probe = tokio::time::timeout(Duration::from_secs(15), driver.list("")).await;
    let latency_ms = t0.elapsed().as_millis() as u64;

    match probe {
        Ok(Ok(_)) => {
            let space = tokio::time::timeout(Duration::from_secs(5), driver.space())
                .await
                .ok()
                .and_then(|r| r.ok())
                .flatten()
                .map(MountSpace::from);
            Ok(Json(MountTestResp {
                ok: true,
                latency_ms,
                error: None,
                error_code: None,
                verification_url: None,
                space,
            }))
        }
        Ok(Err(e)) => {
            let redacted = redact_secrets(&e.to_string(), &secret_refs);
            let (error_code, verification_url) = classify_mount_error(&kind, &redacted);
            Ok(Json(MountTestResp {
                ok: false,
                latency_ms,
                error: Some(redacted),
                error_code,
                verification_url,
                space: None,
            }))
        }
        Err(_) => Ok(Json(MountTestResp {
            ok: false,
            latency_ms,
            error: Some("连接超时（15s）".into()),
            error_code: None,
            verification_url: None,
            space: None,
        })),
    }
}

/// Returns the latest cached health status and space quota for all mounts.
#[utoipa::path(
    get,
    path = "/api/mounts/health",
    responses((status = 200, body = Vec<MountHealthItem>), (status = 403, body = ErrorBody))
)]
pub async fn mounts_health(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<Vec<MountHealthItem>>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    Ok(Json(st.vfs.health_snapshot()))
}

/// Triggers an immediate connectivity and space probe for a single mount point.
#[utoipa::path(
    post,
    path = "/api/mounts/{name}/check",
    params(("name" = String, Path)),
    responses((status = 200, body = MountHealthItem), (status = 403, body = ErrorBody), (status = 404, body = ErrorBody))
)]
pub async fn check_mount(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> ApiResult<Json<MountHealthItem>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    let item = st.vfs.check_mount(&name).await?;
    Ok(Json(item))
}

/// Creates or updates a mount point, then indexes it in the background when `enabled && auto_index`.
#[utoipa::path(post, path = "/api/mounts", request_body = MountConfig, responses((status = 200, body = OkResp), (status = 400, body = ErrorBody)))]
pub async fn add_mount(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(mut cfg): Json<MountConfig>,
) -> ApiResult<Json<OkResp>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    // Resolve one-time QR / OAuth tokens BEFORE merging saved secrets so newly authorized
    // credentials override previous values while untouched historical secrets are preserved.
    resolve_ephemeral_mount_tokens(&st, &p, &cfg.kind, &mut cfg.options, true)?;
    // Editing from the UI echoes masked credentials back as "***" or leaves secret inputs blank: keep the stored value.
    if let Some(old) = st.vfs.get(&cfg.name) {
        merge_saved_secrets(&old.cfg, &cfg.kind, &mut cfg.options);
    }
    normalize_p115_options_map(&cfg.kind, &mut cfg.options);
    let name = cfg.name.clone();
    let enabled = cfg.enabled;
    let auto_index = cfg.should_auto_index();
    let summary = format!(
        "kind={} read_only={} enabled={} auto_index={} rate_limit={} mode={:?}",
        cfg.kind,
        cfg.read_only,
        enabled,
        auto_index,
        cfg.rate_limit(),
        cfg.transfer_mode
    );
    st.vfs.add(cfg).await?;
    st.audit(
        &p,
        crate::auth::CH_ADMIN,
        "mount_save",
        &name,
        true,
        &summary,
    );
    if enabled {
        st.after_change(&name);
    } else {
        st.vfs.invalidate(&name);
        st.gallery.invalidate_manifest_for_mount(&name);
        let _ = st.search.remove_mount(&name);
    }
    Ok(Json(OkResp {
        ok: true,
        task_id: None,
    }))
}

/// Removes a mount point (files on the backend are untouched).
#[utoipa::path(delete, path = "/api/mounts/{name}", params(("name" = String, Path)), responses((status = 200, body = OkResp), (status = 404, body = ErrorBody)))]
pub async fn remove_mount(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(name): Path<String>,
) -> ApiResult<Json<OkResp>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    if !st.vfs.remove(&name).await? {
        return Err(ApiError::not_found("no such mount"));
    }
    st.gallery.invalidate_manifest_for_mount(&name);
    let _ = st.search.remove_mount(&name);
    st.audit(&p, crate::auth::CH_ADMIN, "mount_remove", &name, true, "");
    Ok(Json(OkResp {
        ok: true,
        task_id: None,
    }))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct TasksQuery {
    /// pending | running | done | failed
    pub status: Option<String>,
    pub limit: Option<i64>,
}

/// Background tasks with progress.
#[utoipa::path(get, path = "/api/tasks", params(TasksQuery), responses((status = 200, body = Vec<TaskInfo>)))]
pub async fn tasks(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<TasksQuery>,
) -> ApiResult<Json<Vec<TaskInfo>>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    Ok(Json(
        st.tasks
            .list(q.status.as_deref(), q.limit.unwrap_or(100).clamp(1, 1000))
            .await?,
    ))
}

/// One task.
#[utoipa::path(get, path = "/api/tasks/{id}", params(("id" = i64, Path)), responses((status = 200, body = TaskInfo), (status = 404, body = ErrorBody)))]
pub async fn task(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
) -> ApiResult<Json<TaskInfo>> {
    st.require_cap(&p, drivehub_core::acl::ADMIN_MOUNTS)?;
    st.tasks
        .get(id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("no such task"))
}
