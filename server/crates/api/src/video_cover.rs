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
    body::{Body, Bytes},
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
use tokio::sync::{oneshot, watch, Notify, Semaphore};
use url::Url;
use utoipa::IntoParams;

pub const VIDEO_COVER_CACHE_VERSION: &str = "v1:video-cover";
pub const AUDIO_COVER_CACHE_VERSION: &str = "v1:audio-cover";
pub const DEFAULT_COVER_MAX_EDGE: u32 = 480;
pub const DEFAULT_GLOBAL_CONCURRENCY: usize = 4;
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB
pub const DEFAULT_NEG_TTL_SECS: u64 = 300;
pub const DEFAULT_FFMPEG_TIMEOUT_SECS: u64 = 15;
pub const DEFAULT_MAX_READ_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB
const DEFAULT_MAX_RANGE_REQUESTS: usize = 48;
const SINGLE_RANGE_SLICE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB per upstream Range slice
const MAX_REMOTE_THUMB_BYTES: usize = 10 * 1024 * 1024;
const MAX_FFMPEG_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_FFMPEG_STDERR_BYTES: usize = 16 * 1024;
const REMOTE_THUMB_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECT_HOPS: usize = 3;
const WEBP_QUALITY: f32 = 78.0;
const DARK_FRAME_LUMA_THRESHOLD: f64 = 18.0;
const UPSTREAM_COVER_ERR_MSG: &str = "获取视频封面时读取上游文件失败，请稍后重试";
/// Explicit ffmpeg container demuxer whitelist: excludes `concat`, `hls`, `dash`, `sdp`,
/// `image2`, etc., so crafted playlists or ffconcat scripts disguised as `.mp4` cannot read
/// arbitrary files or URLs outside the user's authorized path.
const FFMPEG_FORMAT_WHITELIST: &str =
    "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpegts,flv,asf,ogg,mpeg";
const AUDIO_FORMAT_WHITELIST: &str =
    "mp3,mov,mp4,m4a,3gp,3g2,mj2,flac,ogg,wav,aac,matroska,webm,asf,aiff";
const PROBE_FORMAT_WHITELIST: &str =
    "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpegts,flv,asf,ogg,mpeg,mp3,flac,wav,aac,aiff";
const MAX_FFPROBE_STDOUT_BYTES: usize = 512 * 1024;
const DEFAULT_AUDIO_COVER_MAX_READ_BYTES: u64 = 8 * 1024 * 1024;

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

/// Returns true if the filename has a supported audio extension.
pub fn is_supported_audio(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp3"
            | "m4a"
            | "aac"
            | "wav"
            | "ogg"
            | "oga"
            | "opus"
            | "flac"
            | "weba"
            | "mka"
            | "aiff"
            | "aif"
            | "wma"
    )
}

fn safe_media_ext(name: &str, fallback: &str) -> String {
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or(fallback)
        .to_ascii_lowercase();
    if !ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        ext
    } else {
        fallback.into()
    }
}

fn safe_video_ext(name: &str) -> String {
    safe_media_ext(name, "mp4")
}

/// Extracted technical metadata from `ffprobe` for background gallery caching.
#[derive(Debug, Clone, Default)]
pub struct ProbedMediaMeta {
    pub duration_secs: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub has_cover: Option<bool>,
}

/// Categorized failure from `probe_media_meta` so callers can back off without dense retries.
#[derive(Debug, Clone)]
pub enum MediaProbeError {
    FfprobeUnavailable,
    RateLimited,
    Transient(String),
    Permanent(String),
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

struct InFlightEntry {
    id: u64,
    rx: watch::Receiver<Option<InFlightVal>>,
    waiter_dropped: Arc<Notify>,
}

type InFlightMap = HashMap<String, InFlightEntry>;
type NegCacheMap = HashMap<String, (Instant, CoverErr)>;

struct InFlightGuard {
    map: Arc<Mutex<InFlightMap>>,
    key: String,
    id: u64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.map.lock() {
            if g.get(&self.key).is_some_and(|e| e.id == self.id) {
                g.remove(&self.key);
            }
        }
    }
}

/// Drops the caller's `watch::Receiver` BEFORE notifying the background single-flight task,
/// so `tx.receiver_count()` is already decremented when the task wakes to check waiters.
struct WaiterDropGuard {
    rx: Option<watch::Receiver<Option<InFlightVal>>>,
    notify: Arc<Notify>,
}

impl Drop for WaiterDropGuard {
    fn drop(&mut self) {
        self.rx.take();
        self.notify.notify_waiters();
    }
}

pub struct VideoCoverEngine {
    pub cfg: VideoCoverConfig,
    global_semaphore: Arc<Semaphore>,
    in_flight: Arc<Mutex<InFlightMap>>,
    next_job_id: AtomicU64,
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
            next_job_id: AtomicU64::new(1),
            neg_cache: Arc::new(Mutex::new(HashMap::new())),
            evict_lock: tokio::sync::Mutex::new(()),
            writes_since_evict: AtomicUsize::new(0),
        }
    }

    /// Atomically checks whether any external HTTP caller is still awaiting `tx`; if none remain,
    /// removes this job from `in_flight` under the SAME mutex lock so a newly arriving caller can
    /// never attach to an abandoning job and receive a spurious 503.
    fn abandon_if_no_waiters(
        &self,
        hash: &str,
        job_id: u64,
        tx: &watch::Sender<Option<InFlightVal>>,
    ) -> bool {
        let mut map = self.in_flight.lock().unwrap();
        let in_map = map.get(hash).is_some_and(|e| e.id == job_id);
        let external_waiters = tx.receiver_count().saturating_sub(usize::from(in_map));
        if external_waiters == 0 {
            if in_map {
                map.remove(hash);
            }
            true
        } else {
            false
        }
    }

    /// Awaits `fut` while waking immediately if all external HTTP waiters disconnect.
    /// Returns `None` once the job has been atomically removed from `in_flight` with 0 waiters.
    async fn wait_cancellable<T, F>(
        &self,
        hash: &str,
        job_id: u64,
        tx: &watch::Sender<Option<InFlightVal>>,
        waiter_dropped: &Notify,
        fut: F,
    ) -> Option<T>
    where
        F: std::future::Future<Output = T>,
    {
        tokio::pin!(fut);
        loop {
            // Register Notify listener BEFORE checking `abandon_if_no_waiters` to prevent lost wakeups.
            let notified = waiter_dropped.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if self.abandon_if_no_waiters(hash, job_id, tx) {
                return None;
            }

            tokio::select! {
                biased;
                res = &mut fut => return Some(res),
                _ = &mut notified => {
                    // A waiter dropped; loop re-checks `abandon_if_no_waiters`.
                }
            }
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

    pub fn audio_cover_cache_hash(
        mount: &str,
        rel: &str,
        size: u64,
        modified_unix: Option<i64>,
        max_edge: u32,
    ) -> String {
        let m = modified_unix.unwrap_or(0);
        sha256_hex(&format!(
            "{AUDIO_COVER_CACHE_VERSION}:{mount}|{rel}|{size}|{m}|{max_edge}"
        ))
    }

    pub fn ffprobe_bin(&self) -> String {
        if let Ok(v) = std::env::var("DRIVEHUB_FFPROBE_BIN") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        let ffmpeg_path = Path::new(&self.cfg.ffmpeg_bin);
        if let Some(parent) = ffmpeg_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let candidate = parent.join("ffprobe");
            if candidate.exists() {
                return candidate.to_string_lossy().to_string();
            }
        }
        "ffprobe".into()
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
        self: &Arc<Self>,
        mount: Arc<Mount>,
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

        // 4. Single-flight deduplication: run generation in a detached task so one caller
        //    disconnecting never cancels the job for another concurrent waiter, while queued
        //    jobs whose waiters have all disconnected exit promptly without touching upstream
        //    or consuming mount pacing intervals.
        let mut waiter = {
            let mut map = self.in_flight.lock().unwrap();
            if let Some(existing) = map.get(&hash) {
                WaiterDropGuard {
                    rx: Some(existing.rx.clone()),
                    notify: existing.waiter_dropped.clone(),
                }
            } else {
                let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = watch::channel(None);
                let waiter_dropped = Arc::new(Notify::new());
                map.insert(
                    hash.clone(),
                    InFlightEntry {
                        id: job_id,
                        rx: rx.clone(),
                        waiter_dropped: waiter_dropped.clone(),
                    },
                );
                let guard = InFlightGuard {
                    map: self.in_flight.clone(),
                    key: hash.clone(),
                    id: job_id,
                };
                let engine = Arc::clone(self);
                let mount_bg = Arc::clone(&mount);
                let rel_bg = driver_rel.to_string();
                let entry_bg = entry.clone();
                let hash_bg = hash.clone();
                let notify_bg = waiter_dropped.clone();
                tokio::spawn(async move {
                    let _guard = guard;
                    match engine
                        .generate_single(
                            &mount_bg, &rel_bg, &entry_bg, max_edge, &hash_bg, job_id, &tx,
                            &notify_bg,
                        )
                        .await
                    {
                        Some(Ok(ok)) => {
                            let _ = tx.send(Some(Ok(ok)));
                        }
                        Some(Err(err)) => {
                            if err.cacheable {
                                engine.put_negative(hash_bg, err.clone());
                            }
                            let _ = tx.send(Some(Err(err)));
                        }
                        None => {
                            // Abandoned with zero remaining waiters (already removed atomically).
                        }
                    }
                });
                WaiterDropGuard {
                    rx: Some(rx),
                    notify: waiter_dropped,
                }
            }
        };

        let rx = waiter.rx.as_mut().unwrap();
        loop {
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
                    "视频封面生成已取消，请稍后重试".into(),
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn generate_single(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
        hash: &str,
        job_id: u64,
        tx: &watch::Sender<Option<InFlightVal>>,
        waiter_dropped: &Notify,
    ) -> Option<Result<CoverResult, CoverErr>> {
        if let Some(bytes) = self.read_cached(hash).await {
            return Some(Ok(CoverResult {
                bytes,
                source: "cache",
            }));
        }

        // Checkpoint 0: abandon before waiting for per-mount concurrency permit if nobody waits.
        if self.abandon_if_no_waiters(hash, job_id, tx) {
            return None;
        }

        // Acquire per-mount concurrency permit (cancellable while queued).
        let _mount_permit = match self
            .wait_cancellable(
                hash,
                job_id,
                tx,
                waiter_dropped,
                mount.runtime.acquire_cover_permit(),
            )
            .await?
        {
            Ok(p) => p,
            Err(e) => return Some(Err(CoverErr::from_api(e.into(), false))),
        };

        // Checkpoint 1: re-check right after acquiring the mount permit, BEFORE pacing sleep.
        if self.abandon_if_no_waiters(hash, job_id, tx) {
            return None;
        }

        if let Some(bytes) = self.read_cached(hash).await {
            return Some(Ok(CoverResult {
                bytes,
                source: "cache",
            }));
        }

        // Enforce per-mount pacing interval (e.g. 1500ms for 115) without consuming the interval
        // if all waiters disconnect before upstream is actually contacted.
        let _global_permit = loop {
            let wait = match mount.runtime.cover_pacing_wait().await {
                Ok(w) => w,
                Err(e) => return Some(Err(CoverErr::from_api(e.into(), false))),
            };
            if !wait.is_zero() {
                self.wait_cancellable(hash, job_id, tx, waiter_dropped, tokio::time::sleep(wait))
                    .await?;
                // Re-check immediately after pacing sleep ends.
                if self.abandon_if_no_waiters(hash, job_id, tx) {
                    return None;
                }
                continue;
            }

            // Acquire global cover concurrency slot (cancellable while waiting).
            let global_permit = match self
                .wait_cancellable(
                    hash,
                    job_id,
                    tx,
                    waiter_dropped,
                    self.global_semaphore.acquire(),
                )
                .await?
            {
                Ok(p) => p,
                Err(_) => {
                    return Some(Err(CoverErr::transient(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        None,
                        "cover semaphore closed",
                    )));
                }
            };

            if let Some(bytes) = self.read_cached(hash).await {
                return Some(Ok(CoverResult {
                    bytes,
                    source: "cache",
                }));
            }

            // Checkpoint 2: final atomic waiter check right before committing mount pacing
            // timestamp and contacting upstream.
            if self.abandon_if_no_waiters(hash, job_id, tx) {
                return None;
            }

            match mount.runtime.try_commit_cover_start().await {
                Ok(None) => break global_permit,
                Ok(Some(more_wait)) => {
                    drop(global_permit);
                    self.wait_cancellable(
                        hash,
                        job_id,
                        tx,
                        waiter_dropped,
                        tokio::time::sleep(more_wait),
                    )
                    .await?;
                }
                Err(e) => return Some(Err(CoverErr::from_api(e.into(), false))),
            }
        };

        // Once upstream reading begins, let the job finish and populate cache even if one caller
        // disconnects so concurrent waiters remain unaffected.
        Some(
            self.fetch_and_cache_upstream(mount, driver_rel, entry, max_edge, hash)
                .await,
        )
    }

    async fn fetch_and_cache_upstream(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
        hash: &str,
    ) -> Result<CoverResult, CoverErr> {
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
                None,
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
        .map_err(|_| {
            CoverErr::transient(
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                "视频封面服务初始化失败，请稍后重试",
            )
        })?;

        let input_url = bridge.url.clone();
        let res = run_ffmpeg_extract(
            &self.cfg.ffmpeg_bin,
            &input_url,
            true,
            max_edge,
            self.cfg.ffmpeg_timeout,
            Some(&bridge.state),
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
                    tracing::debug!(mount = %mount.cfg.name, error = %msg, "upstream video read failed during cover extraction");
                    // Always return a fixed Chinese message so upstream transport details/URLs never leak.
                    return Err(CoverErr::transient(
                        StatusCode::BAD_GATEWAY,
                        Some("upstream_error"),
                        UPSTREAM_COVER_ERR_MSG,
                    ));
                }
                Err(err)
            }
        }
    }

    /// Extracts or fetches a cached WebP embedded cover image for an audio file,
    /// reusing the same cache, single-flight, per-mount pacing, read-byte budget, and timeout limits.
    /// Returns `404` with `error_code = "audio_no_cover"` when the audio file has no embedded cover.
    pub async fn get_or_create_audio_cover(
        self: &Arc<Self>,
        mount: Arc<Mount>,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
    ) -> ApiResult<(Vec<u8>, String, &'static str)> {
        let hash = Self::audio_cover_cache_hash(
            &mount.cfg.name,
            driver_rel,
            entry.size,
            entry.modified_unix,
            max_edge,
        );
        let etag = Self::etag_for(&hash);

        if let Some(bytes) = self.read_cached(&hash).await {
            return Ok((bytes, etag, "cache"));
        }
        if let Some(neg) = self.get_negative(&hash) {
            return Err(neg.into_api());
        }
        if mount.runtime.is_in_cooldown() {
            let cd = mount.runtime.snapshot();
            return Err(ApiError::rate_limited(
                cd.code.unwrap_or_else(|| "p115_rate_limited".into()),
                cd.message
                    .unwrap_or_else(|| "115 访问过于频繁，请稍后再试".into()),
                cd.retry_after_secs.unwrap_or(60),
            ));
        }

        let mut waiter = {
            let mut map = self.in_flight.lock().unwrap();
            if let Some(existing) = map.get(&hash) {
                WaiterDropGuard {
                    rx: Some(existing.rx.clone()),
                    notify: existing.waiter_dropped.clone(),
                }
            } else {
                let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = watch::channel(None);
                let waiter_dropped = Arc::new(Notify::new());
                map.insert(
                    hash.clone(),
                    InFlightEntry {
                        id: job_id,
                        rx: rx.clone(),
                        waiter_dropped: waiter_dropped.clone(),
                    },
                );
                let guard = InFlightGuard {
                    map: self.in_flight.clone(),
                    key: hash.clone(),
                    id: job_id,
                };
                let engine = Arc::clone(self);
                let mount_bg = Arc::clone(&mount);
                let rel_bg = driver_rel.to_string();
                let entry_bg = entry.clone();
                let hash_bg = hash.clone();
                let notify_bg = waiter_dropped.clone();
                tokio::spawn(async move {
                    let _guard = guard;
                    match engine
                        .generate_audio_cover_single(
                            &mount_bg, &rel_bg, &entry_bg, max_edge, &hash_bg, job_id, &tx,
                            &notify_bg,
                        )
                        .await
                    {
                        Some(Ok(ok)) => {
                            let _ = tx.send(Some(Ok(ok)));
                        }
                        Some(Err(err)) => {
                            if err.cacheable {
                                engine.put_negative(hash_bg, err.clone());
                            }
                            let _ = tx.send(Some(Err(err)));
                        }
                        None => {}
                    }
                });
                WaiterDropGuard {
                    rx: Some(rx),
                    notify: waiter_dropped,
                }
            }
        };

        let rx = waiter.rx.as_mut().unwrap();
        loop {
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
                    "音频封面提取已取消，请稍后重试".into(),
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn generate_audio_cover_single(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
        hash: &str,
        job_id: u64,
        tx: &watch::Sender<Option<InFlightVal>>,
        waiter_dropped: &Notify,
    ) -> Option<Result<CoverResult, CoverErr>> {
        if let Some(bytes) = self.read_cached(hash).await {
            return Some(Ok(CoverResult {
                bytes,
                source: "cache",
            }));
        }
        if self.abandon_if_no_waiters(hash, job_id, tx) {
            return None;
        }
        let _mount_permit = match self
            .wait_cancellable(
                hash,
                job_id,
                tx,
                waiter_dropped,
                mount.runtime.acquire_cover_permit(),
            )
            .await?
        {
            Ok(p) => p,
            Err(e) => return Some(Err(CoverErr::from_api(e.into(), false))),
        };
        if self.abandon_if_no_waiters(hash, job_id, tx) {
            return None;
        }
        let _global_permit = loop {
            let wait = match mount.runtime.cover_pacing_wait().await {
                Ok(w) => w,
                Err(e) => return Some(Err(CoverErr::from_api(e.into(), false))),
            };
            if !wait.is_zero() {
                self.wait_cancellable(hash, job_id, tx, waiter_dropped, tokio::time::sleep(wait))
                    .await?;
                if self.abandon_if_no_waiters(hash, job_id, tx) {
                    return None;
                }
                continue;
            }
            let global_permit = match self
                .wait_cancellable(
                    hash,
                    job_id,
                    tx,
                    waiter_dropped,
                    self.global_semaphore.acquire(),
                )
                .await?
            {
                Ok(p) => p,
                Err(_) => {
                    return Some(Err(CoverErr::transient(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        None,
                        "cover semaphore closed",
                    )));
                }
            };
            if self.abandon_if_no_waiters(hash, job_id, tx) {
                return None;
            }
            match mount.runtime.try_commit_cover_start().await {
                Ok(None) => break global_permit,
                Ok(Some(more_wait)) => {
                    drop(global_permit);
                    self.wait_cancellable(
                        hash,
                        job_id,
                        tx,
                        waiter_dropped,
                        tokio::time::sleep(more_wait),
                    )
                    .await?;
                }
                Err(e) => return Some(Err(CoverErr::from_api(e.into(), false))),
            }
        };

        let jpeg = match self
            .extract_audio_cover_ffmpeg(mount, driver_rel, entry, max_edge)
            .await
        {
            Ok(b) => b,
            Err(e) => return Some(Err(e)),
        };
        let webp = match tokio::task::spawn_blocking(move || encode_image_to_webp(&jpeg, max_edge))
            .await
        {
            Ok(Ok(b)) => b,
            Ok(Err(_)) => {
                return Some(Err(CoverErr::unavailable(
                    "audio_no_cover",
                    "该音频文件没有内嵌封面",
                )));
            }
            Err(_) => {
                return Some(Err(CoverErr::transient(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    None,
                    "cover encoder panicked",
                )));
            }
        };
        if let Err(e) = self.write_cache(hash, &webp).await {
            tracing::warn!(mount = %mount.cfg.name, error = %e, "failed to write audio cover cache");
        }
        Some(Ok(CoverResult {
            bytes: webp,
            source: "audio-embedded",
        }))
    }

    async fn extract_audio_cover_ffmpeg(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_edge: u32,
    ) -> Result<Vec<u8>, CoverErr> {
        if let Some(local_path) = resolve_local_fs_path(mount, driver_rel) {
            return run_ffmpeg_audio_cover(
                &self.cfg.ffmpeg_bin,
                &local_path.to_string_lossy(),
                false,
                max_edge,
                self.cfg.ffmpeg_timeout,
            )
            .await;
        }

        let ext = safe_media_ext(&entry.name, "mp3");
        let max_read = self
            .cfg
            .max_read_bytes
            .min(DEFAULT_AUDIO_COVER_MAX_READ_BYTES);
        let bridge = VideoRangeBridge::start(
            mount.driver.clone(),
            driver_rel.to_string(),
            entry.size,
            max_read,
            24,
            &ext,
        )
        .await
        .map_err(|_| {
            CoverErr::transient(
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                "音频封面服务初始化失败，请稍后重试",
            )
        })?;

        let input_url = bridge.url.clone();
        let res = run_ffmpeg_audio_cover(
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
                        "audio_no_cover",
                        "该音频文件没有内嵌封面",
                    ));
                }
                if let Some(StorageError::Backend(msg)) = bridge_err {
                    tracing::debug!(mount = %mount.cfg.name, error = %msg, "upstream audio read failed during cover extraction");
                    return Err(CoverErr::transient(
                        StatusCode::BAD_GATEWAY,
                        Some("upstream_error"),
                        "获取音频封面时读取上游文件失败，请稍后重试",
                    ));
                }
                Err(err)
            }
        }
    }

    /// Probes duration, dimensions (for video), and embedded cover presence (for audio)
    /// using `ffprobe` with bounded read budget, timeout, and per-mount pacing.
    pub async fn probe_media_meta(
        &self,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        is_video: bool,
        timeout: Duration,
        max_read_bytes: u64,
    ) -> Result<ProbedMediaMeta, MediaProbeError> {
        if mount.runtime.is_in_cooldown() {
            return Err(MediaProbeError::RateLimited);
        }
        let ffprobe = self.ffprobe_bin();
        if let Some(local_path) = resolve_local_fs_path(mount, driver_rel) {
            return run_ffprobe(
                &ffprobe,
                &local_path.to_string_lossy(),
                false,
                is_video,
                timeout,
            )
            .await;
        }

        // Respect per-mount cover permit and pacing before touching remote storage.
        let _mount_permit = mount
            .runtime
            .acquire_cover_permit()
            .await
            .map_err(|e| match e {
                StorageError::RateLimited { .. } => MediaProbeError::RateLimited,
                other => MediaProbeError::Transient(other.to_string()),
            })?;
        loop {
            let wait = mount
                .runtime
                .cover_pacing_wait()
                .await
                .map_err(|e| match e {
                    StorageError::RateLimited { .. } => MediaProbeError::RateLimited,
                    other => MediaProbeError::Transient(other.to_string()),
                })?;
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
                continue;
            }
            match mount.runtime.try_commit_cover_start().await {
                Ok(None) => break,
                Ok(Some(more)) => tokio::time::sleep(more).await,
                Err(StorageError::RateLimited { .. }) => return Err(MediaProbeError::RateLimited),
                Err(other) => return Err(MediaProbeError::Transient(other.to_string())),
            }
        }

        let ext = safe_media_ext(&entry.name, if is_video { "mp4" } else { "mp3" });
        let bridge = VideoRangeBridge::start(
            mount.driver.clone(),
            driver_rel.to_string(),
            entry.size,
            max_read_bytes.max(256 * 1024),
            16,
            &ext,
        )
        .await
        .map_err(|e| MediaProbeError::Transient(e.to_string()))?;

        let input_url = bridge.url.clone();
        let res = run_ffprobe(&ffprobe, &input_url, true, is_video, timeout).await;
        let bridge_err = bridge.take_driver_error();
        let exceeded = bridge.budget_exceeded();
        bridge.shutdown();

        if matches!(bridge_err, Some(StorageError::RateLimited { .. })) {
            return Err(MediaProbeError::RateLimited);
        }
        match res {
            Ok(meta) => Ok(meta),
            Err(MediaProbeError::FfprobeUnavailable) => Err(MediaProbeError::FfprobeUnavailable),
            Err(err) => {
                if let Some(StorageError::Backend(msg)) = bridge_err {
                    return Err(MediaProbeError::Transient(msg));
                }
                if exceeded {
                    return Err(MediaProbeError::Permanent(
                        "probe read budget exceeded".into(),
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
    /// Per-job in-memory cache of upstream ranges fetched so far (bounded by `max_read_bytes`).
    /// Avoids re-downloading large `moov` atoms across multiple ffmpeg seek/retry passes.
    cache: Mutex<Vec<(u64, Bytes)>>,
}

struct StreamSegment {
    stream: drivehub_storage::ByteStream,
    state: Arc<BridgeState>,
    seg_start: u64,
    seg_expected_end: u64,
    buf: Vec<u8>,
}

impl StreamSegment {
    fn flush_cache(&mut self) {
        if !self.buf.is_empty() {
            let data = Bytes::from(std::mem::take(&mut self.buf));
            self.state.store_cache(self.seg_start, data);
        }
    }
}

impl Drop for StreamSegment {
    fn drop(&mut self) {
        self.flush_cache();
    }
}

enum BridgeSegment {
    Cached(Bytes),
    Stream(StreamSegment),
}

impl BridgeState {
    fn lookup_cache(&self, pos: u64, limit_end: u64) -> Option<Bytes> {
        let g = self.cache.lock().unwrap();
        for (start, data) in g.iter() {
            let end = start.saturating_add(data.len() as u64);
            if *start <= pos && pos < end {
                let from = (pos - *start) as usize;
                let to = (limit_end.min(end) - *start) as usize;
                if to > from {
                    return Some(data.slice(from..to));
                }
            }
        }
        None
    }

    fn next_cached_start_after(&self, pos: u64) -> Option<u64> {
        let g = self.cache.lock().unwrap();
        g.iter()
            .filter_map(|(start, data)| {
                if *start > pos && !data.is_empty() {
                    Some(*start)
                } else {
                    None
                }
            })
            .min()
    }

    fn store_cache(&self, start: u64, data: Bytes) {
        if data.is_empty() {
            return;
        }
        let mut g = self.cache.lock().unwrap();
        let new_end = start.saturating_add(data.len() as u64);
        // Avoid storing exact duplicates.
        if g.iter()
            .any(|(s, d)| *s <= start && s.saturating_add(d.len() as u64) >= new_end)
        {
            return;
        }
        g.push((start, data));
    }

    fn record_driver_err(&self, e: StorageError) {
        let mut slot = self.driver_err.lock().unwrap();
        if slot.is_none() || matches!(&e, StorageError::RateLimited { .. }) {
            *slot = Some(e);
        }
    }

    async fn open_next_segment(
        self: &Arc<Self>,
        cursor: u64,
        req_end_excl: u64,
    ) -> Result<BridgeSegment, StatusCode> {
        if let Some(cached) = self.lookup_cache(cursor, req_end_excl) {
            return Ok(BridgeSegment::Cached(cached));
        }

        let already = self.bytes_read.load(Ordering::Relaxed);
        if already >= self.max_read_bytes {
            self.budget_exceeded.store(true, Ordering::Relaxed);
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        let remaining_budget = self.max_read_bytes.saturating_sub(already);
        let mut seg_end = req_end_excl
            .min(cursor.saturating_add(SINGLE_RANGE_SLICE_BYTES))
            .min(cursor.saturating_add(remaining_budget));
        if let Some(next_cached) = self.next_cached_start_after(cursor) {
            seg_end = seg_end.min(next_cached);
        }
        if seg_end <= cursor {
            self.budget_exceeded.store(true, Ordering::Relaxed);
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }

        match with_op_kind(
            OpKind::Background,
            self.driver.read(
                &self.rel,
                Some(ByteRange {
                    start: cursor,
                    end: Some(seg_end),
                }),
            ),
        )
        .await
        {
            Ok(stream) => Ok(BridgeSegment::Stream(StreamSegment {
                stream,
                state: Arc::clone(self),
                seg_start: cursor,
                seg_expected_end: seg_end,
                buf: Vec::new(),
            })),
            Err(e) => {
                let status = match &e {
                    StorageError::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
                    StorageError::NotFound(_) => StatusCode::NOT_FOUND,
                    _ => StatusCode::BAD_GATEWAY,
                };
                self.record_driver_err(e);
                Err(status)
            }
        }
    }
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
            cache: Mutex::new(Vec::new()),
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
    if req_no > s.max_requests {
        s.budget_exceeded.store(true, Ordering::Relaxed);
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }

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

    // Return the FULL range requested by ffmpeg (e.g. `bytes=0-` for a >2 MiB `moov` atom),
    // while lazily pulling from the cloud driver in bounded 2 MiB internal chunks and stopping
    // immediately when ffmpeg closes the connection or the total read budget is exhausted.
    let req_end_excl = req_end_inclusive + 1;
    let len = req_end_excl - start;

    let first_seg = match s.open_next_segment(start, req_end_excl).await {
        Ok(seg) => seg,
        Err(status) => return status.into_response(),
    };

    let metered = futures::stream::unfold(
        (s.clone(), start, req_end_excl, Some(first_seg), false),
        |(st, mut cursor, end_excl, mut current, done)| async move {
            if done || cursor >= end_excl {
                return None;
            }
            loop {
                if current.is_none() {
                    if cursor >= end_excl {
                        return None;
                    }
                    match st.open_next_segment(cursor, end_excl).await {
                        Ok(seg) => current = Some(seg),
                        Err(_) => {
                            return Some((
                                Err(std::io::Error::other("upstream range read failed")),
                                (st, cursor, end_excl, None, true),
                            ));
                        }
                    }
                }

                match current.as_mut().unwrap() {
                    BridgeSegment::Cached(_) => {
                        let Some(BridgeSegment::Cached(bytes)) = current.take() else {
                            unreachable!();
                        };
                        cursor += bytes.len() as u64;
                        return Some((Ok(bytes), (st, cursor, end_excl, None, false)));
                    }
                    BridgeSegment::Stream(seg) => match seg.stream.try_next().await {
                        Ok(Some(mut chunk)) => {
                            if chunk.is_empty() {
                                continue;
                            }
                            let seg_rem = seg.seg_expected_end.saturating_sub(cursor) as usize;
                            if seg_rem == 0 {
                                seg.flush_cache();
                                current = None;
                                continue;
                            }
                            if chunk.len() > seg_rem {
                                chunk = chunk.slice(..seg_rem);
                            }
                            let prev = st
                                .bytes_read
                                .fetch_add(chunk.len() as u64, Ordering::Relaxed);
                            if prev.saturating_add(chunk.len() as u64) > st.max_read_bytes {
                                seg.flush_cache();
                                st.budget_exceeded.store(true, Ordering::Relaxed);
                                return Some((
                                    Err(std::io::Error::other("read budget exceeded")),
                                    (st, cursor, end_excl, None, true),
                                ));
                            }
                            seg.buf.extend_from_slice(&chunk);
                            cursor += chunk.len() as u64;
                            if cursor >= seg.seg_expected_end {
                                seg.flush_cache();
                                current = None;
                            }
                            return Some((Ok(chunk), (st, cursor, end_excl, current, false)));
                        }
                        Ok(None) => {
                            let got_any = cursor > seg.seg_start;
                            seg.flush_cache();
                            current = None;
                            if !got_any {
                                // Upstream returned premature EOF; stop instead of looping forever.
                                return None;
                            }
                        }
                        Err(e) => {
                            seg.flush_cache();
                            st.record_driver_err(StorageError::Backend(e.to_string()));
                            return Some((Err(e), (st, cursor, end_excl, None, true)));
                        }
                    },
                }
            }
        },
    );

    let mut resp = Response::builder()
        .status(if is_partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, "application/octet-stream");
    if is_partial {
        resp = resp.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{req_end_inclusive}/{}", s.total_size),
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

struct FfmpegAttempt {
    bytes: Vec<u8>,
    duration_secs: Option<f64>,
    success: bool,
}

fn parse_ffmpeg_duration(stderr: &str) -> Option<f64> {
    let idx = stderr.find("Duration:")?;
    let rest = stderr[idx + "Duration:".len()..].trim_start();
    let tok = rest.split([',', ' ', '\r', '\n']).next()?;
    if tok.eq_ignore_ascii_case("N/A") {
        return None;
    }
    let mut parts = tok.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    if h.is_finite() && m.is_finite() && s.is_finite() && h >= 0.0 && m >= 0.0 && s >= 0.0 {
        let total = h * 3600.0 + m * 60.0 + s;
        if total > 0.0 {
            return Some(total);
        }
    }
    None
}

fn frame_mean_luma(raw: &[u8]) -> Option<f64> {
    let img = image::load_from_memory(raw).ok()?.to_rgb8();
    let count = (img.width() as u64) * (img.height() as u64);
    if count == 0 {
        return None;
    }
    let mut sum = 0.0f64;
    for p in img.pixels() {
        sum += 0.299 * (p[0] as f64) + 0.587 * (p[1] as f64) + 0.114 * (p[2] as f64);
    }
    Some(sum / (count as f64))
}

fn build_brightness_retry_seeks(duration_secs: Option<f64>) -> Vec<String> {
    let raw_points: Vec<f64> = match duration_secs {
        Some(d) if d > 1.25 => {
            let max_t = (d - 0.25).max(1.2);
            vec![
                (d * 0.10).max(3.2).min(max_t),
                (d * 0.30).max(5.2).min(max_t),
                (d * 0.60).min(max_t),
                (d * 0.85).min(max_t),
            ]
        }
        Some(_) => Vec::new(),
        None => vec![3.5, 6.0, 15.0],
    };
    let mut tried = vec![1.0f64];
    let mut out = Vec::new();
    for t in raw_points {
        if t <= 1.15 {
            continue;
        }
        if tried.iter().any(|prev| (t - prev).abs() < 0.5) {
            continue;
        }
        tried.push(t);
        out.push(format!("{t:.2}"));
    }
    out
}

async fn run_ffmpeg_extract(
    ffmpeg_bin: &str,
    input: &str,
    is_http: bool,
    max_edge: u32,
    timeout: Duration,
    bridge: Option<&Arc<BridgeState>>,
) -> Result<Vec<u8>, CoverErr> {
    let deadline = Instant::now() + timeout;
    let mut best: Option<(f64, Vec<u8>)> = None;
    let mut duration_secs: Option<f64> = None;

    // Pass 1: seek past short black intro frames (1s) and parse media duration from stderr.
    let pass1_timeout = timeout
        .mul_f32(0.6)
        .max(Duration::from_secs(2))
        .min(timeout);
    let pass1 = run_ffmpeg_once(
        ffmpeg_bin,
        input,
        is_http,
        max_edge,
        Some("1"),
        24,
        pass1_timeout,
    )
    .await?;
    duration_secs = pass1.duration_secs.or(duration_secs);

    if pass1.success && !pass1.bytes.is_empty() {
        let luma = frame_mean_luma(&pass1.bytes).unwrap_or(0.0);
        if luma >= DARK_FRAME_LUMA_THRESHOLD {
            return Ok(pass1.bytes);
        }
        best = Some((luma, pass1.bytes));
    }

    // Build follow-up seek candidates:
    // - If Pass 1 failed with no duration parsed (e.g. corrupt file, rejected playlist, or
    //   unseekable stream), try at most one fallback from t=0.
    // - If Pass 1 returned a dark frame (or duration was parsed), probe later timestamps
    //   (e.g. 10% / 30% / 60% / 85% of duration) within remaining timeout and read budget.
    let mut candidates: Vec<(Option<String>, u32)> = Vec::new();
    if best.is_none() {
        candidates.push((None, 16));
    }
    if best.is_some() || duration_secs.is_some_and(|d| d > 1.25) {
        for seek in build_brightness_retry_seeks(duration_secs) {
            candidates.push((Some(seek), 12));
        }
    }

    let mut last_timeout_err: Option<CoverErr> = None;
    for (seek, window) in candidates {
        if bridge.is_some_and(|b| b.budget_exceeded.load(Ordering::Relaxed)) {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(800) {
            break;
        }
        let attempt_timeout = remaining.min(Duration::from_secs(6));
        match run_ffmpeg_once(
            ffmpeg_bin,
            input,
            is_http,
            max_edge,
            seek.as_deref(),
            window,
            attempt_timeout,
        )
        .await
        {
            Ok(att) => {
                duration_secs = att.duration_secs.or(duration_secs);
                if att.success && !att.bytes.is_empty() {
                    let luma = frame_mean_luma(&att.bytes).unwrap_or(0.0);
                    if best.as_ref().is_none_or(|(b, _)| luma > *b) {
                        best = Some((luma, att.bytes.clone()));
                    }
                    if luma >= DARK_FRAME_LUMA_THRESHOLD {
                        return Ok(att.bytes);
                    }
                }
            }
            Err(e) if e.error_code.as_deref() == Some("ffmpeg_unavailable") => return Err(e),
            Err(e) if e.error_code.as_deref() == Some("cover_timeout") => {
                last_timeout_err = Some(e);
                break;
            }
            Err(_) => {}
        }
    }

    if let Some((_, bytes)) = best {
        return Ok(bytes);
    }
    if let Some(err) = last_timeout_err {
        return Err(err);
    }
    Err(CoverErr::unavailable(
        "cover_unavailable",
        "no video frame could be extracted",
    ))
}

async fn run_ffmpeg_once(
    ffmpeg_bin: &str,
    input: &str,
    is_http: bool,
    max_edge: u32,
    seek_secs: Option<&str>,
    thumb_window: u32,
    timeout: Duration,
) -> Result<FfmpegAttempt, CoverErr> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "info".into(),
        "-nostdin".into(),
        "-protocol_whitelist".into(),
        if is_http {
            "http,tcp,pipe".into()
        } else {
            "file,pipe".into()
        },
        "-format_whitelist".into(),
        FFMPEG_FORMAT_WHITELIST.into(),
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
        .stderr(Stdio::piped())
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
    let mut stderr = child.stderr.take().ok_or_else(|| {
        CoverErr::transient(
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            "ffmpeg stderr missing",
        )
    })?;

    let read_and_wait = async {
        let read_out = async {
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
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let read_err = async {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4 * 1024];
            loop {
                let n = stderr.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                if buf.len() < MAX_FFMPEG_STDERR_BYTES {
                    let take = n.min(MAX_FFMPEG_STDERR_BYTES - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let (out_bytes, err_bytes) = tokio::try_join!(read_out, read_err)?;
        let status = child.wait().await?;
        Ok::<(std::process::ExitStatus, Vec<u8>, Vec<u8>), std::io::Error>((
            status, out_bytes, err_bytes,
        ))
    };

    match tokio::time::timeout(timeout, read_and_wait).await {
        Ok(Ok((status, bytes, err_bytes))) => {
            group_guard.disarm();
            let stderr_text = String::from_utf8_lossy(&err_bytes);
            let duration_secs = parse_ffmpeg_duration(&stderr_text);
            Ok(FfmpegAttempt {
                bytes,
                duration_secs,
                success: status.success(),
            })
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

async fn run_ffmpeg_audio_cover(
    ffmpeg_bin: &str,
    input: &str,
    is_http: bool,
    max_edge: u32,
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
        "-format_whitelist".into(),
        AUDIO_FORMAT_WHITELIST.into(),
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
    let vf = format!(
        "scale='min({max_edge},iw)':'min({max_edge},ih)':force_original_aspect_ratio=decrease"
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
        .stderr(Stdio::piped())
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
    let mut stderr = child.stderr.take().ok_or_else(|| {
        CoverErr::transient(
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            "ffmpeg stderr missing",
        )
    })?;

    let read_and_wait = async {
        let read_out = async {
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
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let read_err = async {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4 * 1024];
            loop {
                let n = stderr.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                if buf.len() < MAX_FFMPEG_STDERR_BYTES {
                    let take = n.min(MAX_FFMPEG_STDERR_BYTES - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            Ok::<Vec<u8>, std::io::Error>(buf)
        };
        let (out_bytes, _err_bytes) = tokio::try_join!(read_out, read_err)?;
        let status = child.wait().await?;
        Ok::<(std::process::ExitStatus, Vec<u8>), std::io::Error>((status, out_bytes))
    };

    match tokio::time::timeout(timeout, read_and_wait).await {
        Ok(Ok((status, bytes))) if status.success() && !bytes.is_empty() => {
            group_guard.disarm();
            Ok(bytes)
        }
        Ok(Ok(_)) => {
            group_guard.disarm();
            Err(CoverErr::unavailable(
                "audio_no_cover",
                "该音频文件没有内嵌封面",
            ))
        }
        Ok(Err(_)) => {
            group_guard.terminate_now();
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(CoverErr::unavailable(
                "audio_no_cover",
                "该音频文件没有内嵌封面",
            ))
        }
        Err(_) => {
            group_guard.terminate_now();
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(CoverErr::unavailable(
                "cover_timeout",
                "audio cover extraction timed out",
            ))
        }
    }
}

async fn run_ffprobe(
    ffprobe_bin: &str,
    input: &str,
    is_http: bool,
    is_video: bool,
    timeout: Duration,
) -> Result<ProbedMediaMeta, MediaProbeError> {
    let mut args: Vec<String> = vec![
        "-v".into(),
        "quiet".into(),
        "-print_format".into(),
        "json".into(),
        "-show_format".into(),
        "-show_streams".into(),
        "-protocol_whitelist".into(),
        if is_http {
            "http,tcp,pipe".into()
        } else {
            "file,pipe".into()
        },
        "-format_whitelist".into(),
        PROBE_FORMAT_WHITELIST.into(),
        "-probesize".into(),
        "2M".into(),
        "-analyzeduration".into(),
        "2000000".into(),
    ];
    if is_http {
        let rw_us = timeout.as_micros().clamp(2_000_000, 30_000_000);
        args.push("-rw_timeout".into());
        args.push(rw_us.to_string());
    }
    args.push(input.into());

    let mut cmd = Command::new(ffprobe_bin);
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
            return Err(MediaProbeError::FfprobeUnavailable);
        }
        Err(e) => {
            return Err(MediaProbeError::Transient(format!(
                "failed to spawn ffprobe: {e}"
            )));
        }
    };

    let mut group_guard = ChildGroupGuard::new(&child);
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| MediaProbeError::Transient("ffprobe stdout missing".into()))?;

    let read_and_wait = async {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8 * 1024];
        loop {
            let n = stdout.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len().saturating_add(n) > MAX_FFPROBE_STDOUT_BYTES {
                return Err(std::io::Error::other("ffprobe output exceeded limit"));
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let status = child.wait().await?;
        Ok::<(std::process::ExitStatus, Vec<u8>), std::io::Error>((status, buf))
    };

    match tokio::time::timeout(timeout, read_and_wait).await {
        Ok(Ok((status, bytes))) => {
            group_guard.disarm();
            if !status.success() || bytes.is_empty() {
                return Err(MediaProbeError::Permanent("ffprobe failed".into()));
            }
            parse_ffprobe_json(&bytes, is_video)
        }
        Ok(Err(e)) => {
            group_guard.terminate_now();
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(MediaProbeError::Transient(e.to_string()))
        }
        Err(_) => {
            group_guard.terminate_now();
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(MediaProbeError::Transient("ffprobe timed out".into()))
        }
    }
}

fn parse_ffprobe_json(raw: &[u8], is_video: bool) -> Result<ProbedMediaMeta, MediaProbeError> {
    let v: serde_json::Value = serde_json::from_slice(raw)
        .map_err(|e| MediaProbeError::Permanent(format!("invalid ffprobe json: {e}")))?;

    let parse_dur = |val: Option<&serde_json::Value>| -> Option<f64> {
        let s = val?.as_str()?;
        let d: f64 = s.parse().ok()?;
        (d.is_finite() && d > 0.0).then_some((d * 100.0).round() / 100.0)
    };

    let mut duration_secs = parse_dur(v.get("format").and_then(|f| f.get("duration")));
    let mut width = None;
    let mut height = None;
    let mut has_attached_pic = false;

    if let Some(streams) = v.get("streams").and_then(|s| s.as_array()) {
        for s in streams {
            if duration_secs.is_none() {
                duration_secs = parse_dur(s.get("duration"));
            }
            let codec_type = s.get("codec_type").and_then(|c| c.as_str()).unwrap_or("");
            let attached_pic = s
                .get("disposition")
                .and_then(|d| d.get("attached_pic"))
                .and_then(|a| a.as_i64())
                .unwrap_or(0)
                != 0;
            if codec_type == "video" && attached_pic {
                has_attached_pic = true;
            }
            if is_video && codec_type == "video" && !attached_pic && width.is_none() {
                let mut w = s.get("width").and_then(|x| x.as_i64()).filter(|&n| n > 0);
                let mut h = s.get("height").and_then(|x| x.as_i64()).filter(|&n| n > 0);
                let rot_tag = s
                    .get("tags")
                    .and_then(|t| t.get("rotate"))
                    .and_then(|r| r.as_str())
                    .and_then(|r| r.parse::<i64>().ok());
                let rot_side = s
                    .get("side_data_list")
                    .and_then(|a| a.as_array())
                    .and_then(|arr| {
                        arr.iter()
                            .find_map(|item| item.get("rotation").and_then(|r| r.as_i64()))
                    });
                let rot = rot_tag.or(rot_side).unwrap_or(0).abs() % 360;
                if rot == 90 || rot == 270 {
                    std::mem::swap(&mut w, &mut h);
                }
                width = w;
                height = h;
            }
        }
    }

    let has_cover = if is_video {
        None
    } else {
        Some(has_attached_pic)
    };
    Ok(ProbedMediaMeta {
        duration_secs,
        width,
        height,
        has_cover,
    })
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
        match with_op_kind(OpKind::Background, mount.driver.stat(&rel)).await {
            Ok(e) => e,
            Err(e @ StorageError::RateLimited { .. }) => return Err(e.into()),
            Err(e @ StorageError::NotFound(_)) => return Err(e.into()),
            Err(e @ StorageError::Config(_)) => return Err(e.into()),
            Err(e) => {
                tracing::debug!(mount = %mount.cfg.name, error = %e, "upstream stat failed during cover request");
                return Err(
                    ApiError(StatusCode::BAD_GATEWAY, UPSTREAM_COVER_ERR_MSG.into())
                        .with_code("upstream_error"),
                );
            }
        }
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
        .get_or_create(mount, &rel, &entry, max_edge)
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
