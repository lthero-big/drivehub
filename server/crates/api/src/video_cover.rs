//! Server-side video cover thumbnail service (`GET /api/fs/cover`).
//!
//! Source order:
//! 1. Disk cache (`<data_dir>/video_covers/<2hex>/<hash>.webp`, LRU-evicted with capacity cap)
//! 2. Cloud-drive remote thumbnail (`StorageDriver::thumbnail`, SSRF-safe + per-driver domain allowlist)
//! 3. Safe `ffmpeg` frame extraction (no shell, strict protocol whitelist, read-byte budget,
//!    black-frame skipping, process-group timeout kill, no credentials in CLI args)
use crate::auth::{sha256_hex, Principal, CH_API};
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::mount_covers::is_public_ip;
use crate::mount_guard::{with_op_kind, OpKind};
use crate::vfs::Mount;
use crate::AppState;
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Extension, Router,
};
use drivehub_core::acl::DOWNLOAD;
use drivehub_storage::{ByteRange, Entry, RemoteThumbnail, StorageError};
use futures::TryStreamExt;
use image::GenericImageView;
use reqwest::redirect::Policy;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::AsyncReadExt;
use tokio::net::lookup_host;
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch, Semaphore};
use url::Url;
use utoipa::IntoParams;

pub const VIDEO_COVER_CACHE_VERSION: &str = "v1:video-cover";
pub const DEFAULT_COVER_MAX_EDGE: u32 = 480;
pub const DEFAULT_GLOBAL_CONCURRENCY: usize = 4;
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB
pub const DEFAULT_NEG_TTL_SECS: u64 = 300;
pub const DEFAULT_FFMPEG_TIMEOUT_SECS: u64 = 15;
pub const DEFAULT_MAX_READ_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
const DEFAULT_MAX_RANGE_REQUESTS: usize = 24;
const SINGLE_RANGE_SLICE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB per upstream Range slice
const MAX_REMOTE_THUMB_BYTES: usize = 10 * 1024 * 1024;
const MAX_FFMPEG_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const REMOTE_THUMB_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECT_HOPS: usize = 3;
const WEBP_QUALITY: f32 = 78.0;

#[derive(Debug, Deserialize, IntoParams)]
pub struct CoverQuery {
    /// Virtual path `/mount/...`
    pub path: String,
    /// Longest edge in pixels (default 480, range 128–720).
    pub size: Option<u32>,
    /// Optional client cache-busting fingerprint (ignored for cache key; backend uses file metadata).
    pub v: Option<String>,
}

/// Returns true if the filename has a supported video extension.
pub fn is_supported_video(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4"
            | "m4v"
            | "webm"
            | "mov"
            | "mkv"
            | "avi"
            | "ts"
            | "m2ts"
            | "flv"
            | "wmv"
            | "ogv"
            | "3gp"
            | "mpg"
            | "mpeg"
    )
}

fn safe_video_ext(name: &str) -> String {
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or("mp4")
        .to_ascii_lowercase();
    if !ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        ext
    } else {
        "mp4".into()
    }
}

fn env_u64(key: &str) -> Option<u64> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
}

fn env_usize(key: &str) -> Option<usize> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
}

#[derive(Debug, Clone)]
pub struct VideoCoverConfig {
    pub cache_dir: PathBuf,
    pub cache_max_bytes: u64,
    pub global_concurrency: usize,
    pub neg_ttl: Duration,
    pub ffmpeg_bin: String,
    pub ffmpeg_timeout: Duration,
    pub max_read_bytes: u64,
}

impl VideoCoverConfig {
    pub fn from_env(data_dir: Option<&Path>) -> Self {
        let cache_dir = data_dir.map(|d| d.join("video_covers")).unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "drivehub-video-covers-{}-{:x}",
                std::process::id(),
                rand::random::<u32>()
            ))
        });
        let cache_max_bytes =
            env_u64("DRIVEHUB_VIDEO_COVER_CACHE_MAX_BYTES").unwrap_or(DEFAULT_CACHE_MAX_BYTES);
        let global_concurrency = env_usize("DRIVEHUB_VIDEO_COVER_CONCURRENCY")
            .unwrap_or(DEFAULT_GLOBAL_CONCURRENCY)
            .clamp(1, 16);
        let neg_ttl = Duration::from_secs(
            env_u64("DRIVEHUB_VIDEO_COVER_NEG_TTL_SECS").unwrap_or(DEFAULT_NEG_TTL_SECS),
        );
        let ffmpeg_bin = std::env::var("DRIVEHUB_FFMPEG_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ffmpeg".into());
        let ffmpeg_timeout = Duration::from_secs(
            env_u64("DRIVEHUB_VIDEO_COVER_TIMEOUT_SECS")
                .unwrap_or(DEFAULT_FFMPEG_TIMEOUT_SECS)
                .clamp(2, 120),
        );
        let max_read_bytes = env_u64("DRIVEHUB_VIDEO_COVER_MAX_READ_BYTES")
            .unwrap_or(DEFAULT_MAX_READ_BYTES)
            .max(256 * 1024);
        Self {
            cache_dir,
            cache_max_bytes,
            global_concurrency,
            neg_ttl,
            ffmpeg_bin,
            ffmpeg_timeout,
            max_read_bytes,
        }
    }
}

#[derive(Debug, Clone)]
struct CoverResult {
    bytes: Vec<u8>,
    source: &'static str,
}

#[derive(Debug, Clone)]
struct CoverErr {
    status: u16,
    message: String,
    error_code: Option<String>,
    retry_after_secs: Option<u64>,
    cacheable: bool,
}

impl CoverErr {
    fn from_api(e: ApiError, cacheable: bool) -> Self {
        Self {
            status: e.status.as_u16(),
            message: e.message,
            error_code: e.error_code,
            retry_after_secs: e.retry_after_secs,
            cacheable,
        }
    }

    fn into_api(self) -> ApiError {
        ApiError {
            status: StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            message: self.message,
            error_code: self.error_code,
            retry_after_secs: self.retry_after_secs,
        }
    }

    fn unavailable(code: &str, msg: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND.as_u16(),
            message: msg.into(),
            error_code: Some(code.into()),
            retry_after_secs: None,
            cacheable: true,
        }
    }

    fn transient(status: StatusCode, code: Option<&str>, msg: impl Into<String>) -> Self {
        Self {
            status: status.as_u16(),
            message: msg.into(),
            error_code: code.map(String::from),
            retry_after_secs: None,
            cacheable: false,
        }
    }
}

type InFlightVal = Result<CoverResult, CoverErr>;
type InFlightMap = HashMap<String, watch::Receiver<Option<InFlightVal>>>;
type NegCacheMap = HashMap<String, (Instant, CoverErr)>;

struct InFlightGuard {
    map: Arc<Mutex<InFlightMap>>,
    key: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.map.lock() {
            g.remove(&self.key);
        }
    }
}

pub struct VideoCoverEngine {
    pub cfg: VideoCoverConfig,
    global_semaphore: Arc<Semaphore>,
    in_flight: Arc<Mutex<InFlightMap>>,
    neg_cache: Arc<Mutex<NegCacheMap>>,
    evict_lock: tokio::sync::Mutex<()>,
    writes_since_evict: AtomicUsize,
}

impl VideoCoverEngine {
    pub fn new(data_dir: Option<&Path>) -> Self {
        Self::with_config(VideoCoverConfig::from_env(data_dir))
    }

    pub fn with_config(cfg: VideoCoverConfig) -> Self {
        let conc = cfg.global_concurrency.clamp(1, 16);
        Self {
            cfg,
            global_semaphore: Arc::new(Semaphore::new(conc)),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            neg_cache: Arc::new(Mutex::new(HashMap::new())),
            evict_lock: tokio::sync::Mutex::new(()),
            writes_since_evict: AtomicUsize::new(0),
        }
    }

    pub fn cache_hash(
        mount: &str,
        rel: &str,
        size: u64,
        modified_unix: Option<i64>,
        max_edge: u32,
    ) -> String {
        let m = modified_unix.unwrap_or(0);
        sha256_hex(&format!(
            "{VIDEO_COVER_CACHE_VERSION}:{mount}|{rel}|{size}|{m}|{max_edge}"
        ))
    }

    pub fn cache_path(&self, hash: &str) -> PathBuf {
        let prefix = &hash[..2];
        self.cfg.cache_dir.join(prefix).join(format!("{hash}.webp"))
    }

    pub fn etag_for(hash: &str) -> String {
        format!("\"{hash}\"")
    }

    pub async fn read_cached(&self, hash: &str) -> Option<Vec<u8>> {
        let p = self.cache_path(hash);
        let bytes = tokio::fs::read(&p).await.ok()?;
        // Opportunistically refresh mtime for LRU ordering without blocking the response.
        let p_touch = p.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(meta) = std::fs::metadata(&p_touch) {
                let stale_mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_none_or(|d| d > Duration::from_secs(60));
                if stale_mtime {
                    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&p_touch) {
                        let _ = f.set_modified(SystemTime::now());
                    }
                }
            }
        })
        .await;
        Some(bytes)
    }

    async fn write_cache(&self, hash: &str, data: &[u8]) -> std::io::Result<()> {
        let dst = self.cache_path(hash);
        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = dst.with_extension(format!("webp.tmp.{:08x}", rand::random::<u32>()));
        tokio::fs::write(&tmp, data).await?;
        if let Err(e) = tokio::fs::rename(&tmp, &dst).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
        // Trigger LRU eviction check on every write when budget is small, or every 8 writes.
        let count = self.writes_since_evict.fetch_add(1, Ordering::Relaxed) + 1;
        if self.cfg.cache_max_bytes <= 2 * 1024 * 1024 || count.is_multiple_of(8) {
            let _ = self.evict_if_needed(Some(&dst)).await;
        }
        Ok(())
    }

    /// Scans `<cache_dir>` and removes least-recently-used `.webp` files when total size
    /// exceeds `cache_max_bytes`.
    pub async fn evict_if_needed(&self, keep: Option<&Path>) -> std::io::Result<usize> {
        let max_bytes = self.cfg.cache_max_bytes;
        if max_bytes == 0 {
            return Ok(0);
        }
        let _guard = self.evict_lock.lock().await;
        let dir = self.cfg.cache_dir.clone();
        let keep_owned = keep.map(Path::to_path_buf);
        tokio::task::spawn_blocking(move || evict_lru_sync(&dir, max_bytes, keep_owned.as_deref()))
            .await
            .map_err(std::io::Error::other)?
    }

    fn get_negative(&self, hash: &str) -> Option<CoverErr> {
        if self.cfg.neg_ttl.is_zero() {
            return None;
        }
        let mut map = self.neg_cache.lock().unwrap();
        if let Some((ts, err)) = map.get(hash) {
            let ttl = if err.error_code.as_deref() == Some("ffmpeg_unavailable") {
                self.cfg.neg_ttl.min(Duration::from_secs(60))
            } else {
                self.cfg.neg_ttl
            };
            if ts.elapsed() < ttl {
                return Some(err.clone());
            }
            map.remove(hash);
        }
        None
    }

    fn put_negative(&self, hash: String, err: CoverErr) {
        if !err.cacheable || self.cfg.neg_ttl.is_zero() {
            return;
        }
        let mut map = self.neg_cache.lock().unwrap();
        if map.len() >= 2048 {
            let ttl = self.cfg.neg_ttl;
            map.retain(|_, (ts, _)| ts.elapsed() < ttl);
        }
        map.insert(hash, (Instant::now(), err));
    }

    /// Generates or fetches a cached WebP video cover `(bytes, etag, source)`.
    pub async fn get_or_create(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
    ) -> ApiResult<(Vec<u8>, String, &'static str)> {
        let hash = Self::cache_hash(
            &mount.cfg.name,
            driver_rel,
            entry.size,
            entry.modified_unix,
            max_edge,
        );
        let etag = Self::etag_for(&hash);

        // 1. Fast path: disk cache hit (zero upstream calls even during mount cooldown).
        if let Some(bytes) = self.read_cached(&hash).await {
            return Ok((bytes, etag, "cache"));
        }

        // 2. Short-term negative cache (never stores rate-limit or transient errors).
        if let Some(neg) = self.get_negative(&hash) {
            return Err(neg.into_api());
        }

        // 3. Fast-fail if the mount is cooling down before taking any queue/single-flight slot.
        if mount.runtime.is_in_cooldown() {
            let cd = mount.runtime.snapshot();
            return Err(ApiError::rate_limited(
                cd.code.unwrap_or_else(|| "p115_rate_limited".into()),
                cd.message
                    .unwrap_or_else(|| "115 访问过于频繁，请稍后再试".into()),
                cd.retry_after_secs.unwrap_or(60),
            ));
        }

        // 4. Single-flight deduplication for concurrent requests targeting the same video.
        enum Role {
            Leader(watch::Sender<Option<InFlightVal>>, InFlightGuard),
            Follower(watch::Receiver<Option<InFlightVal>>),
        }
        let role = {
            let mut map = self.in_flight.lock().unwrap();
            if let Some(rx) = map.get(&hash) {
                Role::Follower(rx.clone())
            } else {
                let (tx, rx) = watch::channel(None);
                map.insert(hash.clone(), rx);
                Role::Leader(
                    tx,
                    InFlightGuard {
                        map: self.in_flight.clone(),
                        key: hash.clone(),
                    },
                )
            }
        };

        match role {
            Role::Follower(mut rx) => loop {
                if let Some(res) = rx.borrow().clone() {
                    return match res {
                        Ok(ok) => Ok((ok.bytes, etag, ok.source)),
                        Err(err) => Err(err.into_api()),
                    };
                }
                if rx.changed().await.is_err() {
                    if let Some(bytes) = self.read_cached(&hash).await {
                        return Ok((bytes, etag, "cache"));
                    }
                    return Err(ApiError(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "video cover generation cancelled".into(),
                    ));
                }
            },
            Role::Leader(tx, _guard) => {
                let res = self
                    .generate_single(mount, driver_rel, entry, max_edge, &hash)
                    .await;
                match res {
                    Ok(ok) => {
                        let _ = tx.send(Some(Ok(ok.clone())));
                        Ok((ok.bytes, etag, ok.source))
                    }
                    Err(err) => {
                        if err.cacheable {
                            self.put_negative(hash.clone(), err.clone());
                        }
                        let _ = tx.send(Some(Err(err.clone())));
                        Err(err.into_api())
                    }
                }
            }
        }
    }

    async fn generate_single(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
        hash: &str,
    ) -> Result<CoverResult, CoverErr> {
        if let Some(bytes) = self.read_cached(hash).await {
            return Ok(CoverResult {
                bytes,
                source: "cache",
            });
        }

        // Per-mount concurrency + pacing (115 defaults to concurrency 1 & conservative interval).
        let _mount_permit = mount
            .runtime
            .acquire_cover_slot()
            .await
            .map_err(|e| CoverErr::from_api(e.into(), false))?;

        let _global_permit = self.global_semaphore.acquire().await.map_err(|_| {
            CoverErr::transient(
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                "cover semaphore closed",
            )
        })?;

        if let Some(bytes) = self.read_cached(hash).await {
            return Ok(CoverResult {
                bytes,
                source: "cache",
            });
        }

        // Source 1: Cloud-drive native thumbnail (PikPak, OneDrive, 115 when available).
        match with_op_kind(OpKind::Background, mount.driver.thumbnail(driver_rel)).await {
            Ok(Some(remote)) => match fetch_trusted_thumbnail(&remote).await {
                Ok(raw_img) => {
                    match tokio::task::spawn_blocking(move || {
                        encode_image_to_webp(&raw_img, max_edge)
                    })
                    .await
                    {
                        Ok(Ok(webp)) => {
                            let _ = self.write_cache(hash, &webp).await;
                            return Ok(CoverResult {
                                bytes: webp,
                                source: "remote-thumb",
                            });
                        }
                        Ok(Err(e)) => {
                            tracing::debug!(mount = %mount.cfg.name, error = %e.message, "remote thumbnail decode failed, falling back to ffmpeg");
                        }
                        Err(_) => {}
                    }
                }
                Err(e) => {
                    tracing::debug!(mount = %mount.cfg.name, error = %e.message, "remote thumbnail fetch skipped/failed, falling back to ffmpeg");
                }
            },
            Ok(None) => {}
            Err(e @ StorageError::RateLimited { .. }) => {
                return Err(CoverErr::from_api(e.into(), false));
            }
            Err(StorageError::NotFound(m)) => {
                return Err(CoverErr::from_api(StorageError::NotFound(m).into(), false));
            }
            Err(e) => {
                tracing::debug!(mount = %mount.cfg.name, error = %e, "driver thumbnail query failed, falling back to ffmpeg");
            }
        }

        // Re-check cooldown before starting ffmpeg extraction.
        if mount.runtime.is_in_cooldown() {
            let cd = mount.runtime.snapshot();
            return Err(CoverErr::from_api(
                ApiError::rate_limited(
                    cd.code.unwrap_or_else(|| "p115_rate_limited".into()),
                    cd.message
                        .unwrap_or_else(|| "115 访问过于频繁，请稍后再试".into()),
                    cd.retry_after_secs.unwrap_or(60),
                ),
                false,
            ));
        }

        // Source 2: Safe ffmpeg frame extraction.
        let jpeg = self
            .extract_frame_ffmpeg(mount, driver_rel, entry, max_edge)
            .await?;
        let webp = tokio::task::spawn_blocking(move || encode_image_to_webp(&jpeg, max_edge))
            .await
            .map_err(|_| {
                CoverErr::transient(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    None,
                    "cover encoder panicked",
                )
            })?
            .map_err(|e| CoverErr::unavailable("cover_unavailable", e.message))?;

        if let Err(e) = self.write_cache(hash, &webp).await {
            tracing::warn!(mount = %mount.cfg.name, error = %e, "failed to write video cover cache");
        }
        Ok(CoverResult {
            bytes: webp,
            source: "ffmpeg",
        })
    }

    async fn extract_frame_ffmpeg(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
    ) -> Result<Vec<u8>, CoverErr> {
        // Local fs mounts read directly from disk (no network, instant seek to moov at EOF).
        if let Some(local_path) = resolve_local_fs_path(mount, driver_rel) {
            return run_ffmpeg_extract(
                &self.cfg.ffmpeg_bin,
                &local_path.to_string_lossy(),
                false,
                max_edge,
                self.cfg.ffmpeg_timeout,
            )
            .await;
        }

        // Remote mounts use a per-job ephemeral loopback HTTP Range bridge so credentials,
        // cookies, and signed CDN URLs NEVER appear in ffmpeg CLI arguments.
        let ext = safe_video_ext(&entry.name);
        let bridge = VideoRangeBridge::start(
            mount.driver.clone(),
            driver_rel.to_string(),
            entry.size,
            self.cfg.max_read_bytes,
            DEFAULT_MAX_RANGE_REQUESTS,
            &ext,
        )
        .await
        .map_err(|e| {
            CoverErr::transient(
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                format!("cover range bridge failed: {e}"),
            )
        })?;

        let input_url = bridge.url.clone();
        let res = run_ffmpeg_extract(
            &self.cfg.ffmpeg_bin,
            &input_url,
            true,
            max_edge,
            self.cfg.ffmpeg_timeout,
        )
        .await;
        let bridge_err = bridge.take_driver_error();
        let exceeded = bridge.budget_exceeded();
        bridge.shutdown();

        if let Some(StorageError::RateLimited {
            code,
            message,
            retry_after_secs,
        }) = bridge_err
        {
            return Err(CoverErr::from_api(
                ApiError::rate_limited(code, message, retry_after_secs),
                false,
            ));
        }

        match res {
            Ok(bytes) => Ok(bytes),
            Err(err) => {
                if exceeded {
                    return Err(CoverErr::unavailable(
                        "cover_read_limit",
                        "video cover read limit exceeded",
                    ));
                }
                if let Some(StorageError::Backend(msg)) = bridge_err {
                    // Transient upstream failure: do not long-term negative-cache as "no cover".
                    return Err(CoverErr::transient(
                        StatusCode::BAD_GATEWAY,
                        Some("upstream_error"),
                        msg,
                    ));
                }
                Err(err)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Local fs path resolution (verified inside mount root)
// ---------------------------------------------------------------------------

fn resolve_local_fs_path(mount: &Mount, driver_rel: &str) -> Option<PathBuf> {
    if mount.cfg.kind != "fs" {
        return None;
    }
    let root = mount.cfg.options.get("root")?.trim();
    if root.is_empty() {
        return None;
    }
    let root_canon = std::fs::canonicalize(root).ok()?;
    let target = root_canon.join(driver_rel);
    let target_canon = std::fs::canonicalize(&target).ok()?;
    if target_canon.starts_with(&root_canon) && target_canon.is_file() {
        Some(target_canon)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// LRU disk cache eviction
// ---------------------------------------------------------------------------

fn evict_lru_sync(dir: &Path, max_bytes: u64, keep: Option<&Path>) -> std::io::Result<usize> {
    if !dir.exists() {
        return Ok(0);
    }
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.is_dir() {
            let Ok(sub) = std::fs::read_dir(&path) else {
                continue;
            };
            for f in sub.flatten() {
                let fp = f.path();
                if fp.extension().and_then(|e| e.to_str()) != Some("webp") {
                    continue;
                }
                if let Ok(meta) = f.metadata() {
                    if meta.is_file() {
                        let len = meta.len();
                        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        total = total.saturating_add(len);
                        files.push((fp, len, mtime));
                    }
                }
            }
        }
    }
    if total <= max_bytes {
        return Ok(0);
    }
    // Evict oldest-accessed files down to 80% of cap (or <= max_bytes when cap is tiny).
    let target = ((max_bytes as f64) * 0.80) as u64;
    files.sort_by_key(|(_, _, mtime)| *mtime);
    let mut removed = 0usize;
    for (fp, len, _) in files {
        if total <= target {
            break;
        }
        if keep.is_some_and(|k| k == fp) {
            continue;
        }
        if std::fs::remove_file(&fp).is_ok() {
            total = total.saturating_sub(len);
            removed += 1;
        }
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------
// SSRF-safe trusted-domain remote thumbnail fetcher
// ---------------------------------------------------------------------------

pub fn is_trusted_thumb_host(host: &str, trusted_hosts: &[String]) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    trusted_hosts.iter().any(|allowed| {
        let a = allowed.trim().trim_end_matches('.').to_ascii_lowercase();
        !a.is_empty() && (h == a || h.ends_with(&format!(".{a}")))
    })
}

fn validate_remote_thumb_url(raw: &str, thumb: &RemoteThumbnail) -> ApiResult<(Url, bool)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(ApiError::bad("invalid thumbnail URL"));
    }
    let parsed = Url::parse(trimmed).map_err(|_| ApiError::bad("invalid thumbnail URL"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ApiError::bad("credentials in thumbnail URL rejected"));
    }
    let host = parsed
        .host_str()
        .map(str::to_ascii_lowercase)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| ApiError::bad("thumbnail URL missing host"))?;
    let authority = match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };

    // Allow explicit loopback test host when configured by mock driver endpoint overrides.
    if let Some(allowed_loopback) = &thumb.allow_loopback_host {
        if authority == allowed_loopback.to_ascii_lowercase()
            && matches!(parsed.scheme(), "http" | "https")
        {
            return Ok((parsed, true));
        }
    }

    if parsed.scheme() != "https" {
        return Err(ApiError::bad("only https:// remote thumbnails are allowed"));
    }
    if let Some(port) = parsed.port() {
        if port != 443 {
            return Err(ApiError::bad("non-443 remote thumbnail port rejected"));
        }
    }
    if !is_trusted_thumb_host(&host, &thumb.trusted_hosts) {
        return Err(ApiError::bad("untrusted thumbnail domain rejected"));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        if !is_public_ip(ip) {
            return Err(ApiError::bad("private IP thumbnail target rejected"));
        }
    }
    Ok((parsed, false))
}

async fn resolve_public_thumb_addrs(host: &str) -> ApiResult<Vec<SocketAddr>> {
    let addrs: Vec<SocketAddr> = lookup_host((host, 443))
        .await
        .map_err(|_| ApiError::bad("thumbnail host DNS resolution failed"))?
        .collect();
    if addrs.is_empty() || addrs.iter().any(|a| !is_public_ip(a.ip())) {
        return Err(ApiError::bad(
            "thumbnail host resolved to non-public address",
        ));
    }
    Ok(addrs)
}

pub async fn fetch_trusted_thumbnail(thumb: &RemoteThumbnail) -> ApiResult<Vec<u8>> {
    let (mut current, mut is_loopback) = validate_remote_thumb_url(&thumb.url, thumb)?;
    for _ in 0..=MAX_REDIRECT_HOPS {
        let host = current
            .host_str()
            .ok_or_else(|| ApiError::bad("thumbnail URL missing host"))?
            .to_string();
        let mut builder = reqwest::Client::builder()
            .timeout(REMOTE_THUMB_TIMEOUT)
            .redirect(Policy::none());
        if !is_loopback {
            let addrs = resolve_public_thumb_addrs(&host).await?;
            builder = builder.resolve_to_addrs(&host, &addrs);
        }
        let client = builder
            .build()
            .map_err(|_| ApiError(StatusCode::BAD_GATEWAY, "thumbnail client error".into()))?;
        let mut req = client.get(current.clone());
        for (k, v) in &thumb.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.send().await.map_err(|_| {
            ApiError(
                StatusCode::BAD_GATEWAY,
                "remote thumbnail fetch failed".into(),
            )
        })?;
        if resp.status().is_redirection() {
            let Some(loc) = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(ApiError(
                    StatusCode::BAD_GATEWAY,
                    "thumbnail redirect missing Location".into(),
                ));
            };
            let next = current
                .join(loc)
                .map_err(|_| ApiError::bad("invalid thumbnail redirect"))?;
            let (validated, lb) = validate_remote_thumb_url(next.as_str(), thumb)?;
            current = validated;
            is_loopback = lb;
            continue;
        }
        if !resp.status().is_success() {
            return Err(ApiError(
                StatusCode::BAD_GATEWAY,
                format!("remote thumbnail HTTP {}", resp.status().as_u16()),
            ));
        }
        if let Some(len) = resp.content_length() {
            if len as usize > MAX_REMOTE_THUMB_BYTES {
                return Err(ApiError::bad("remote thumbnail exceeds size limit"));
            }
        }
        let bytes = resp.bytes().await.map_err(|_| {
            ApiError(
                StatusCode::BAD_GATEWAY,
                "remote thumbnail read failed".into(),
            )
        })?;
        if bytes.is_empty() || bytes.len() > MAX_REMOTE_THUMB_BYTES {
            return Err(ApiError::bad("remote thumbnail size invalid"));
        }
        return Ok(bytes.to_vec());
    }
    Err(ApiError(
        StatusCode::BAD_GATEWAY,
        "remote thumbnail redirect limit exceeded".into(),
    ))
}

// ---------------------------------------------------------------------------
// Image resize & WebP encoder
// ---------------------------------------------------------------------------

fn encode_image_to_webp(raw: &[u8], max_edge: u32) -> ApiResult<Vec<u8>> {
    let img = image::load_from_memory(raw).map_err(|e| {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("invalid cover image: {e}"),
        )
    })?;
    let (w, h) = img.dimensions();
    let resized = if w <= max_edge && h <= max_edge {
        img
    } else {
        img.resize(max_edge, max_edge, image::imageops::FilterType::CatmullRom)
    };
    let encoded = if resized.color().has_alpha() {
        let rgba = resized.to_rgba8();
        let (rw, rh) = rgba.dimensions();
        webp::Encoder::from_rgba(rgba.as_raw(), rw, rh).encode(WEBP_QUALITY)
    } else {
        let rgb = resized.to_rgb8();
        let (rw, rh) = rgb.dimensions();
        webp::Encoder::from_rgb(rgb.as_raw(), rw, rh).encode(WEBP_QUALITY)
    };
    if encoded.is_empty() {
        return Err(ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "webp encode produced empty output".into(),
        ));
    }
    Ok(encoded.to_vec())
}

// ---------------------------------------------------------------------------
// Ephemeral loopback HTTP Range bridge for remote video ffmpeg extraction
// ---------------------------------------------------------------------------

struct BridgeState {
    driver: Arc<dyn drivehub_storage::StorageDriver>,
    rel: String,
    total_size: u64,
    max_read_bytes: u64,
    max_requests: usize,
    bytes_read: AtomicU64,
    requests: AtomicUsize,
    budget_exceeded: std::sync::atomic::AtomicBool,
    driver_err: Mutex<Option<StorageError>>,
}

struct VideoRangeBridge {
    url: String,
    state: Arc<BridgeState>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl VideoRangeBridge {
    async fn start(
        driver: Arc<dyn drivehub_storage::StorageDriver>,
        rel: String,
        total_size: u64,
        max_read_bytes: u64,
        max_requests: usize,
        ext: &str,
    ) -> std::io::Result<Self> {
        let state = Arc::new(BridgeState {
            driver,
            rel,
            total_size,
            max_read_bytes,
            max_requests,
            bytes_read: AtomicU64::new(0),
            requests: AtomicUsize::new(0),
            budget_exceeded: std::sync::atomic::AtomicBool::new(false),
            driver_err: Mutex::new(None),
        });
        let app = Router::new()
            .route("/video/{name}", get(bridge_get).head(bridge_head))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (tx, rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Ok(Self {
            url: format!("http://{addr}/video/input.{ext}"),
            state,
            shutdown_tx: Some(tx),
        })
    }

    fn take_driver_error(&self) -> Option<StorageError> {
        self.state.driver_err.lock().unwrap().take()
    }

    fn budget_exceeded(&self) -> bool {
        self.state.budget_exceeded.load(Ordering::Relaxed)
    }

    fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for VideoRangeBridge {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

async fn bridge_head(State(s): State<Arc<BridgeState>>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_LENGTH, s.total_size)
        .header(header::ACCEPT_RANGES, "bytes")
        .body(Body::empty())
        .unwrap()
}

async fn bridge_get(State(s): State<Arc<BridgeState>>, headers: HeaderMap) -> Response {
    if s.total_size == 0 {
        return StatusCode::NO_CONTENT.into_response();
    }
    let req_no = s.requests.fetch_add(1, Ordering::Relaxed) + 1;
    let already = s.bytes_read.load(Ordering::Relaxed);
    if req_no > s.max_requests || already >= s.max_read_bytes {
        s.budget_exceeded.store(true, Ordering::Relaxed);
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }

    let remaining_budget = s.max_read_bytes.saturating_sub(already);
    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, req_end_inclusive, is_partial) = match range_hdr {
        Some(h) => match crate::fs_api::parse_range(h, s.total_size) {
            Ok(Some((a, b))) => (a, b, true),
            Ok(None) => (0, s.total_size - 1, false),
            Err(()) => {
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{}", s.total_size))],
                )
                    .into_response();
            }
        },
        None => (0, s.total_size - 1, false),
    };

    // Cap each individual upstream slice so an open-ended `bytes=0-` request from ffmpeg
    // never downloads hundreds of megabytes from a cloud drive.
    let slice_limit = SINGLE_RANGE_SLICE_BYTES.min(remaining_budget).max(1);
    let end_inclusive = req_end_inclusive.min(start.saturating_add(slice_limit - 1));
    let len = end_inclusive - start + 1;
    let use_partial = is_partial || end_inclusive + 1 < s.total_size;

    let stream = match with_op_kind(
        OpKind::Background,
        s.driver.read(
            &s.rel,
            Some(ByteRange {
                start,
                end: Some(end_inclusive + 1),
            }),
        ),
    )
    .await
    {
        Ok(st) => st,
        Err(e) => {
            let status = match &e {
                StorageError::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
                StorageError::NotFound(_) => StatusCode::NOT_FOUND,
                _ => StatusCode::BAD_GATEWAY,
            };
            let mut slot = s.driver_err.lock().unwrap();
            if slot.is_none() || matches!(&e, StorageError::RateLimited { .. }) {
                *slot = Some(e);
            }
            return status.into_response();
        }
    };

    let s_stream = s.clone();
    let metered = futures::stream::unfold(
        (stream, s_stream, 0u64, len, false),
        |(mut inner, st, mut sent, limit, done)| async move {
            if done || sent >= limit {
                return None;
            }
            loop {
                match inner.try_next().await {
                    Ok(Some(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        let prev = st
                            .bytes_read
                            .fetch_add(chunk.len() as u64, Ordering::Relaxed);
                        if prev.saturating_add(chunk.len() as u64) > st.max_read_bytes {
                            st.budget_exceeded.store(true, Ordering::Relaxed);
                            return Some((
                                Err(std::io::Error::other("read budget exceeded")),
                                (inner, st, sent, limit, true),
                            ));
                        }
                        sent += chunk.len() as u64;
                        let finished = sent >= limit;
                        return Some((Ok(chunk), (inner, st, sent, limit, finished)));
                    }
                    Ok(None) => return None,
                    Err(e) => return Some((Err(e), (inner, st, sent, limit, true))),
                }
            }
        },
    );

    let mut resp = Response::builder()
        .status(if use_partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, "application/octet-stream");
    if use_partial {
        resp = resp.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end_inclusive}/{}", s.total_size),
        );
    }
    resp.body(Body::from_stream(metered)).unwrap()
}

// ---------------------------------------------------------------------------
// Safe ffmpeg execution with process-group isolation & timeout kill
// ---------------------------------------------------------------------------

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    if pid > 0 && pid <= i32::MAX as u32 {
        // Negative PID targets the entire process group created via `.process_group(0)`.
        unsafe {
            let _ = kill(-(pid as i32), 9); // SIGKILL
        }
    }
}

struct ChildGroupGuard {
    pid: Option<u32>,
    active: bool,
}

impl ChildGroupGuard {
    fn new(child: &Child) -> Self {
        Self {
            pid: child.id(),
            active: true,
        }
    }
    fn disarm(&mut self) {
        self.active = false;
    }
    fn terminate_now(&mut self) {
        if self.active {
            #[cfg(unix)]
            if let Some(pid) = self.pid {
                kill_process_group(pid);
            }
            self.active = false;
        }
    }
}

impl Drop for ChildGroupGuard {
    fn drop(&mut self) {
        self.terminate_now();
    }
}

async fn run_ffmpeg_extract(
    ffmpeg_bin: &str,
    input: &str,
    is_http: bool,
    max_edge: u32,
    timeout: Duration,
) -> Result<Vec<u8>, CoverErr> {
    // Pass 1: seek past potential black intro frames (1s) and pick a representative non-black frame.
    let pass1_timeout = timeout.mul_f32(0.75).max(Duration::from_secs(2));
    match run_ffmpeg_once(
        ffmpeg_bin,
        input,
        is_http,
        max_edge,
        Some("1"),
        30,
        pass1_timeout,
    )
    .await
    {
        Ok(bytes) if !bytes.is_empty() => return Ok(bytes),
        Ok(_) => {
            // Video may be shorter than 1 second; retry from t=0 with remaining budget.
        }
        Err(e) if e.error_code.as_deref() == Some("ffmpeg_unavailable") => return Err(e),
        Err(e) if e.error_code.as_deref() == Some("cover_timeout") => return Err(e),
        Err(_) => {
            // Some streams fail fast-seek to 1s; attempt fallback from t=0.
        }
    }

    let pass2_timeout = timeout.mul_f32(0.5).max(Duration::from_secs(2));
    let bytes = run_ffmpeg_once(
        ffmpeg_bin,
        input,
        is_http,
        max_edge,
        None,
        16,
        pass2_timeout,
    )
    .await?;
    if bytes.is_empty() {
        return Err(CoverErr::unavailable(
            "cover_unavailable",
            "no video frame could be extracted",
        ));
    }
    Ok(bytes)
}

async fn run_ffmpeg_once(
    ffmpeg_bin: &str,
    input: &str,
    is_http: bool,
    max_edge: u32,
    seek_secs: Option<&str>,
    thumb_window: u32,
    timeout: Duration,
) -> Result<Vec<u8>, CoverErr> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        if is_http {
            "http,tcp,pipe".into()
        } else {
            "file,pipe".into()
        },
        "-probesize".into(),
        "4M".into(),
        "-analyzeduration".into(),
        "4000000".into(),
    ];
    if is_http {
        let rw_us = timeout.as_micros().clamp(2_000_000, 30_000_000);
        args.push("-rw_timeout".into());
        args.push(rw_us.to_string());
    }
    if let Some(ss) = seek_secs {
        args.push("-ss".into());
        args.push(ss.into());
    }
    let vf = format!(
        "thumbnail=n={thumb_window},scale='min({max_edge},iw)':'min({max_edge},ih)':force_original_aspect_ratio=decrease"
    );
    args.extend([
        "-i".into(),
        input.into(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-map".into(),
        "0:v:0".into(),
        "-threads".into(),
        "2".into(),
        "-frames:v".into(),
        "1".into(),
        "-vf".into(),
        vf,
        "-f".into(),
        "image2pipe".into(),
        "-vcodec".into(),
        "mjpeg".into(),
        "-q:v".into(),
        "4".into(),
        "pipe:1".into(),
    ]);

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(CoverErr::unavailable(
                "ffmpeg_unavailable",
                "ffmpeg is not installed",
            ));
        }
        Err(e) => {
            return Err(CoverErr::transient(
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                format!("failed to spawn ffmpeg: {e}"),
            ));
        }
    };

    let mut group_guard = ChildGroupGuard::new(&child);
    let mut stdout = child.stdout.take().ok_or_else(|| {
        CoverErr::transient(
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            "ffmpeg stdout missing",
        )
    })?;

    let read_and_wait = async {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let n = stdout.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len().saturating_add(n) > MAX_FFMPEG_STDOUT_BYTES {
                return Err(std::io::Error::other("ffmpeg output exceeded limit"));
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let status = child.wait().await?;
        Ok::<(std::process::ExitStatus, Vec<u8>), std::io::Error>((status, buf))
    };

    match tokio::time::timeout(timeout, read_and_wait).await {
        Ok(Ok((status, bytes))) => {
            group_guard.disarm();
            if status.success() {
                Ok(bytes)
            } else {
                Err(CoverErr::unavailable(
                    "cover_unavailable",
                    "ffmpeg could not extract a frame",
                ))
            }
        }
        Ok(Err(_)) => {
            group_guard.terminate_now();
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(CoverErr::unavailable(
                "cover_unavailable",
                "ffmpeg failed to produce a valid frame",
            ))
        }
        Err(_) => {
            group_guard.terminate_now();
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(CoverErr::unavailable(
                "cover_timeout",
                "video cover extraction timed out",
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP handler: GET /api/fs/cover
// ---------------------------------------------------------------------------

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let trimmed = inm.trim();
    if trimmed == "*" {
        return true;
    }
    trimmed.split(',').any(|part| {
        let p = part.trim();
        let p = p.strip_prefix("W/").unwrap_or(p);
        p == etag
    })
}

/// Returns a small cached WebP cover image (default 480px max edge) for a video file.
/// Enforces the exact same ACL check as file preview on every request (including cache hits)
/// without emitting per-item `preview` audit log records.
#[utoipa::path(
    get,
    path = "/api/fs/cover",
    params(CoverQuery),
    responses(
        (status = 200, description = "image/webp video cover"),
        (status = 304, description = "Not Modified"),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 429, body = ErrorBody)
    )
)]
pub async fn get_cover(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Query(q): Query<CoverQuery>,
) -> ApiResult<Response> {
    // 1. Always enforce the exact same permission check as `/api/fs/download` BEFORE any cache hit.
    let real = p.map_in(&q.path)?;
    st.authorize(&p, &real, DOWNLOAD, CH_API, "cover")?;
    let (mount, rel) = st.vfs.resolve_in(&real, false)?;
    if rel.is_empty() {
        return Err(ApiError::bad("is a directory"));
    }
    let name = rel.rsplit('/').next().unwrap_or(&rel);
    if !is_supported_video(name) {
        return Err(ApiError::bad("unsupported video format").with_code("not_a_video"));
    }

    let max_edge = q.size.unwrap_or(DEFAULT_COVER_MAX_EDGE).clamp(128, 720);

    // 2. Resolve entry metadata (local fs always stats directly; remote mounts reuse fresh
    //    VFS directory cache to avoid extra upstream calls per tile).
    let entry = if mount.cfg.kind == "fs" {
        mount.driver.stat(&rel).await?
    } else if let Some(cached) =
        st.vfs
            .cached_entry(&mount.cfg.name, &rel, mount.runtime.is_in_cooldown())
    {
        cached
    } else {
        with_op_kind(OpKind::Background, mount.driver.stat(&rel)).await?
    };

    if entry.is_dir {
        return Err(ApiError::bad("is a directory"));
    }

    let hash = VideoCoverEngine::cache_hash(
        &mount.cfg.name,
        &rel,
        entry.size,
        entry.modified_unix,
        max_edge,
    );
    let etag = VideoCoverEngine::etag_for(&hash);

    // 3. Support conditional GET (304) ONLY after permission check & cache presence check.
    if etag_matches(&headers, &etag) && st.video_covers.read_cached(&hash).await.is_some() {
        return Ok(Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag)
            .header(header::CACHE_CONTROL, "private, max-age=3600")
            .header(header::VARY, "Authorization, X-DriveHub-Path-Password")
            .body(Body::empty())
            .unwrap());
    }

    let (bytes, etag, source) = st
        .video_covers
        .get_or_create(&mount, &rel, &entry, max_edge)
        .await?;

    let mut resp = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/webp")
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .header(header::VARY, "Authorization, X-DriveHub-Path-Password")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::from(bytes))
        .unwrap();
    resp.headers_mut().insert(
        HeaderName::from_static("x-drivehub-cover-source"),
        HeaderValue::from_static(source),
    );
    Ok(resp)
}
