//! Server-side Office document (`.pptx`, `.ppt`, `.doc`, `.odt`, `.odp`) to PDF preview conversion
//! using headless LibreOffice with strict isolation, caching, single-flight dedup,
//! concurrency/queue limits, per-mount rate-limit compliance, and Range streaming.
use crate::auth::{sha256_hex, Principal, CH_API};
use crate::error::{ApiError, ErrorBody};
use crate::fs_api::{counts_as_download, parse_range, pct};
use crate::vfs::Mount;
use crate::AppState;
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use drivehub_core::acl::{DOWNLOAD, READ};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{watch, Mutex as AsyncMutex, Notify, Semaphore};
use tokio_util::io::ReaderStream;
use utoipa::{IntoParams, ToSchema};

pub const DEFAULT_MAX_FILE_BYTES: u64 = 50 * 1024 * 1024; // 50 MiB
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;
pub const DEFAULT_CONCURRENCY: usize = 2;
pub const DEFAULT_MAX_QUEUE: usize = 8;
pub const DEFAULT_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB

const MAX_ZIP_ENTRIES: usize = 10_000;
const MAX_XML_INSPECT_BYTES: usize = 4 * 1024 * 1024;
const MAX_UNCOMPRESSED_ZIP_BYTES: u64 = 256 * 1024 * 1024;

/// Stable machine-readable preview error codes.
pub mod codes {
    pub const UNAVAILABLE: &str = "preview_converter_unavailable";
    pub const UNSUPPORTED_FORMAT: &str = "preview_unsupported_format";
    pub const INVALID_FORMAT: &str = "preview_invalid_format";
    pub const ENCRYPTED: &str = "preview_encrypted";
    pub const FILE_TOO_LARGE: &str = "preview_file_too_large";
    pub const BUSY: &str = "preview_busy";
    pub const TIMEOUT: &str = "preview_timeout";
    pub const CONVERSION_FAILED: &str = "preview_conversion_failed";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewFormat {
    Doc,
    Ppt,
    Pptx,
    Odt,
    Odp,
}

impl PreviewFormat {
    pub fn from_filename(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        let dot = trimmed.rfind('.')?;
        if dot == 0 || dot + 1 >= trimmed.len() {
            return None;
        }
        match trimmed[dot + 1..].to_ascii_lowercase().as_str() {
            "doc" => Some(Self::Doc),
            "ppt" => Some(Self::Ppt),
            "pptx" => Some(Self::Pptx),
            "odt" => Some(Self::Odt),
            "odp" => Some(Self::Odp),
            _ => None,
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Doc => "doc",
            Self::Ppt => "ppt",
            Self::Pptx => "pptx",
            Self::Odt => "odt",
            Self::Odp => "odp",
        }
    }
}

/// Network isolation strategy detected at startup for LibreOffice child processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetIsolationMode {
    /// `unshare --user --net --map-root-user`: isolated network namespace (no routes, lo down).
    UnshareUserNet,
    /// `unshare --net`: isolated network namespace using existing CAP_SYS_ADMIN.
    UnshareNet,
    /// Fallback when kernel/container disallows network namespaces: relies on
    /// hardened `registrymodifications.xcu`, blackhole proxy, and OOXML external-link stripping.
    FallbackProfileOnly,
}

impl NetIsolationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnshareUserNet => "unshare-user-net",
            Self::UnshareNet => "unshare-net",
            Self::FallbackProfileOnly => "profile-only-fallback",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConverterInfo {
    pub bin: PathBuf,
    pub version: String,
    pub net_isolation: NetIsolationMode,
}

#[derive(Debug, Clone)]
pub struct PreviewConfig {
    pub converter: Option<ConverterInfo>,
    pub cache_dir: PathBuf,
    pub max_file_bytes: u64,
    pub timeout: Duration,
    pub concurrency: usize,
    pub max_queue: usize,
    pub cache_max_bytes: u64,
}

impl PreviewConfig {
    pub fn from_env(data_dir: Option<&Path>) -> Self {
        let cache_dir = data_dir
            .map(|d| d.join("preview_cache"))
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!(
                    "drivehub-preview-{}-{:x}",
                    std::process::id(),
                    rand::random::<u32>()
                ))
            });
        let max_file_bytes = env_u64("DRIVEHUB_PREVIEW_MAX_FILE_BYTES", DEFAULT_MAX_FILE_BYTES)
            .clamp(1024, 512 * 1024 * 1024);
        let timeout_secs =
            env_u64("DRIVEHUB_PREVIEW_TIMEOUT_SECS", DEFAULT_TIMEOUT_SECS).clamp(5, 600);
        let concurrency = (env_u64("DRIVEHUB_PREVIEW_CONCURRENCY", DEFAULT_CONCURRENCY as u64)
            as usize)
            .clamp(1, 16);
        let max_queue = (env_u64("DRIVEHUB_PREVIEW_MAX_QUEUE", DEFAULT_MAX_QUEUE as u64) as usize)
            .clamp(0, 128);
        let cache_max_bytes = env_u64("DRIVEHUB_PREVIEW_CACHE_MAX_BYTES", DEFAULT_CACHE_MAX_BYTES)
            .clamp(1024 * 1024, 64 * 1024 * 1024 * 1024);

        let converter = detect_converter();
        match &converter {
            Some(c) => tracing::info!(
                bin = %c.bin.display(),
                version = %c.version,
                net_isolation = c.net_isolation.as_str(),
                max_file_bytes,
                timeout_secs,
                concurrency,
                max_queue,
                cache_max_bytes,
                "office PDF preview converter ready"
            ),
            None => tracing::info!(
                "office PDF preview converter (LibreOffice) not found; .pptx/.ppt/.doc/.odt/.odp preview will return unavailable"
            ),
        }

        Self {
            converter,
            cache_dir,
            max_file_bytes,
            timeout: Duration::from_secs(timeout_secs),
            concurrency,
            max_queue,
            cache_max_bytes,
        }
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

fn detect_converter() -> Option<ConverterInfo> {
    let explicit = std::env::var("DRIVEHUB_PREVIEW_LIBREOFFICE_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let candidates: Vec<PathBuf> = if let Some(b) = explicit {
        if b.eq_ignore_ascii_case("disabled") || b.eq_ignore_ascii_case("none") {
            return None;
        }
        vec![PathBuf::from(b)]
    } else {
        vec![
            PathBuf::from("soffice"),
            PathBuf::from("libreoffice"),
            PathBuf::from("/usr/bin/soffice"),
            PathBuf::from("/usr/bin/libreoffice"),
        ]
    };

    for cand in candidates {
        if let Some(version) = probe_version(&cand) {
            let net_isolation = probe_net_isolation();
            return Some(ConverterInfo {
                bin: cand,
                version,
                net_isolation,
            });
        }
    }
    None
}

fn probe_version(bin: &Path) -> Option<String> {
    let out = std::process::Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("unknown");
    Some(line.to_string())
}

fn probe_net_isolation() -> NetIsolationMode {
    #[cfg(target_os = "linux")]
    {
        if std::env::var("DRIVEHUB_PREVIEW_DISABLE_NETNS")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
        {
            return NetIsolationMode::FallbackProfileOnly;
        }
        if std::process::Command::new("unshare")
            .args(["-rn", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return NetIsolationMode::UnshareUserNet;
        }
        if std::process::Command::new("unshare")
            .args(["-n", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return NetIsolationMode::UnshareNet;
        }
    }
    NetIsolationMode::FallbackProfileOnly
}

#[derive(Debug, Clone)]
pub struct PreviewError {
    pub status: StatusCode,
    pub code: Option<String>,
    pub message: String,
    pub retry_after: Option<u64>,
}

impl PreviewError {
    pub fn coded(status: StatusCode, code: &'static str, msg: impl Into<String>) -> Self {
        Self {
            status,
            code: Some(code.into()),
            message: msg.into(),
            retry_after: None,
        }
    }

    pub fn busy() -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: Some(codes::BUSY.into()),
            message: "预览转换队列已满，请稍后重试".into(),
            retry_after: Some(5),
        }
    }
}

impl From<ApiError> for PreviewError {
    fn from(e: ApiError) -> Self {
        Self {
            status: e.status,
            code: e.error_code,
            message: e.message,
            retry_after: e.retry_after_secs,
        }
    }
}

impl From<drivehub_storage::StorageError> for PreviewError {
    fn from(e: drivehub_storage::StorageError) -> Self {
        PreviewError::from(ApiError::from(e))
    }
}

impl IntoResponse for PreviewError {
    fn into_response(self) -> Response {
        let mut resp = (
            self.status,
            Json(ErrorBody {
                error: self.message,
                error_code: self.code,
                retry_after_secs: self.retry_after,
            }),
        )
            .into_response();
        if let Some(secs) = self.retry_after {
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, v);
            }
        }
        resp
    }
}

type InFlightOutcome = Result<PathBuf, PreviewError>;

struct InFlightSlot {
    rx: watch::Receiver<Option<InFlightOutcome>>,
    waiters: AtomicUsize,
    zero_waiters: Notify,
}

impl InFlightSlot {
    fn new(rx: watch::Receiver<Option<InFlightOutcome>>) -> Arc<Self> {
        Arc::new(Self {
            rx,
            waiters: AtomicUsize::new(1),
            zero_waiters: Notify::new(),
        })
    }

    fn try_add_waiter(&self) -> bool {
        let mut cur = self.waiters.load(Ordering::Acquire);
        loop {
            if cur == 0 {
                return false;
            }
            match self.waiters.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(next) => cur = next,
            }
        }
    }

    fn is_abandoned(&self) -> bool {
        self.waiters.load(Ordering::Acquire) == 0
    }

    async fn abandoned(&self) {
        loop {
            let notified = self.zero_waiters.notified();
            if self.is_abandoned() {
                return;
            }
            notified.await;
            if self.is_abandoned() {
                return;
            }
        }
    }
}

type InFlightMap = HashMap<String, Arc<InFlightSlot>>;

struct WaiterGuard {
    map: Arc<Mutex<InFlightMap>>,
    key: String,
    slot: Arc<InFlightSlot>,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if self.slot.waiters.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Ok(mut g) = self.map.lock() {
                if g.get(&self.key)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &self.slot))
                {
                    g.remove(&self.key);
                }
            }
            self.slot.zero_waiters.notify_waiters();
        }
    }
}

struct InFlightGuard {
    map: Arc<Mutex<InFlightMap>>,
    key: String,
    slot: Arc<InFlightSlot>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.map.lock() {
            if g.get(&self.key)
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.slot))
            {
                g.remove(&self.key);
            }
        }
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Manages Office-to-PDF conversion, single-flight dedup, queue/concurrency caps,
/// per-mount pacing, and bounded on-disk caching.
pub struct PreviewEngine {
    cfg: PreviewConfig,
    exec_sem: Arc<Semaphore>,
    queue_sem: Arc<Semaphore>,
    in_flight: Arc<Mutex<InFlightMap>>,
    mount_pacers: Mutex<HashMap<String, Arc<AsyncMutex<Option<Instant>>>>>,
    cache_evict_lock: AsyncMutex<()>,
}

impl PreviewEngine {
    pub fn from_env(data_dir: Option<&Path>) -> Self {
        Self::with_config(PreviewConfig::from_env(data_dir))
    }

    pub fn with_config(cfg: PreviewConfig) -> Self {
        let total_slots = cfg.concurrency.saturating_add(cfg.max_queue).max(1);
        Self {
            exec_sem: Arc::new(Semaphore::new(cfg.concurrency.max(1))),
            queue_sem: Arc::new(Semaphore::new(total_slots)),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            mount_pacers: Mutex::new(HashMap::new()),
            cache_evict_lock: AsyncMutex::new(()),
            cfg,
        }
    }

    pub fn converter(&self) -> Option<&ConverterInfo> {
        self.cfg.converter.as_ref()
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cfg.cache_dir
    }

    /// Computes a deterministic cache key incorporating mount, relative path, size,
    /// modification timestamp, converter version, and document format.
    pub fn cache_key(
        &self,
        mount: &str,
        rel: &str,
        size: u64,
        modified_unix: Option<i64>,
        fmt: PreviewFormat,
    ) -> Option<String> {
        let conv = self.cfg.converter.as_ref()?;
        let mtime = modified_unix.unwrap_or(0);
        Some(sha256_hex(&format!(
            "office-pdf:v1|{}|{}|{}|{}|{}|{}",
            mount,
            rel,
            size,
            mtime,
            conv.version,
            fmt.ext()
        )))
    }

    fn cache_path(&self, key: &str) -> PathBuf {
        self.cfg.cache_dir.join(format!("{key}.pdf"))
    }

    /// Honors the mount's configured `index_rate_limit` (requests/sec) before fetching a remote file.
    async fn pace_mount(&self, mount: &Mount) {
        let rps = mount.cfg.rate_limit();
        if rps == 0 {
            return;
        }
        let pacer = {
            let mut map = self.mount_pacers.lock().unwrap();
            map.entry(mount.cfg.name.clone())
                .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
                .clone()
        };
        let min_gap = Duration::from_secs_f64(1.0 / rps.max(1) as f64);
        let mut last = pacer.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < min_gap {
                tokio::time::sleep(min_gap - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }

    /// Returns `(cached_pdf_path, was_cache_hit)`.
    pub async fn get_or_convert(
        self: &Arc<Self>,
        mount: Arc<Mount>,
        rel: String,
        size: u64,
        modified_unix: Option<i64>,
        fmt: PreviewFormat,
    ) -> Result<(PathBuf, bool), PreviewError> {
        let Some(conv) = self.cfg.converter.clone() else {
            return Err(PreviewError::coded(
                StatusCode::SERVICE_UNAVAILABLE,
                codes::UNAVAILABLE,
                "服务器未启用此格式的预览",
            ));
        };

        if size > self.cfg.max_file_bytes {
            return Err(PreviewError::coded(
                StatusCode::PAYLOAD_TOO_LARGE,
                codes::FILE_TOO_LARGE,
                format!(
                    "文件大小超过在线预览上限（最大 {} MiB）",
                    self.cfg.max_file_bytes / (1024 * 1024)
                ),
            ));
        }

        let key = self
            .cache_key(&mount.cfg.name, &rel, size, modified_unix, fmt)
            .ok_or_else(|| {
                PreviewError::coded(
                    StatusCode::SERVICE_UNAVAILABLE,
                    codes::UNAVAILABLE,
                    "服务器未启用此格式的预览",
                )
            })?;
        let target_pdf = self.cache_path(&key);

        // Fast path: cache hit.
        if is_valid_cached_pdf(&target_pdf).await {
            touch_mtime(&target_pdf);
            return Ok((target_pdf, true));
        }

        // Single-flight join or initiate with active-waiter tracking.
        enum Action {
            Wait(Arc<InFlightSlot>),
            Start {
                tx: watch::Sender<Option<InFlightOutcome>>,
                slot: Arc<InFlightSlot>,
            },
        }

        let action = {
            let mut map = self.in_flight.lock().unwrap();
            if let Some(existing) = map.get(&key).cloned() {
                if existing.try_add_waiter() {
                    Action::Wait(existing)
                } else {
                    // Existing job has 0 active waiters and is tearing down; replace it.
                    let (tx, rx) = watch::channel(None);
                    let slot = InFlightSlot::new(rx);
                    map.insert(key.clone(), Arc::clone(&slot));
                    Action::Start { tx, slot }
                }
            } else {
                let (tx, rx) = watch::channel(None);
                let slot = InFlightSlot::new(rx);
                map.insert(key.clone(), Arc::clone(&slot));
                Action::Start { tx, slot }
            }
        };

        let (slot, _waiter_guard) = match action {
            Action::Wait(slot) => {
                let guard = WaiterGuard {
                    map: Arc::clone(&self.in_flight),
                    key: key.clone(),
                    slot: Arc::clone(&slot),
                };
                (slot, guard)
            }
            Action::Start { tx, slot } => {
                let guard = WaiterGuard {
                    map: Arc::clone(&self.in_flight),
                    key: key.clone(),
                    slot: Arc::clone(&slot),
                };
                // Enforce queue limit before spawning the conversion job.
                let queue_permit = match self.queue_sem.clone().try_acquire_owned() {
                    Ok(p) => p,
                    Err(_) => {
                        if let Ok(mut map) = self.in_flight.lock() {
                            if map.get(&key).is_some_and(|cur| Arc::ptr_eq(cur, &slot)) {
                                map.remove(&key);
                            }
                        }
                        let err = PreviewError::busy();
                        let _ = tx.send(Some(Err(err.clone())));
                        return Err(err);
                    }
                };

                let engine = Arc::clone(self);
                let key_clone = key.clone();
                let target_clone = target_pdf.clone();
                let slot_clone = Arc::clone(&slot);
                tokio::spawn(async move {
                    let _guard = InFlightGuard {
                        map: Arc::clone(&engine.in_flight),
                        key: key_clone.clone(),
                        slot: Arc::clone(&slot_clone),
                    };
                    let _queue_permit = queue_permit;
                    let outcome = engine
                        .run_conversion_job(
                            &slot_clone,
                            conv,
                            mount,
                            &rel,
                            fmt,
                            &key_clone,
                            &target_clone,
                        )
                        .await;
                    let _ = tx.send(Some(outcome));
                });
                (slot, guard)
            }
        };

        // Wait for single-flight result. When every HTTP client disconnects, dropping all
        // `WaiterGuard`s drives `slot.waiters` to 0 and immediately cancels the job.
        let mut rx = slot.rx.clone();
        loop {
            if let Some(res) = rx.borrow().clone() {
                return res.map(|p| (p, false));
            }
            if rx.changed().await.is_err() {
                return Err(PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    "转换任务意外终止",
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_conversion_job(
        &self,
        slot: &InFlightSlot,
        conv: ConverterInfo,
        mount: Arc<Mount>,
        rel: &str,
        fmt: PreviewFormat,
        key: &str,
        target_pdf: &Path,
    ) -> InFlightOutcome {
        // Acquire execution slot while still listening for all callers cancelling.
        let _exec_permit = tokio::select! {
            biased;
            _ = slot.abandoned() => {
                return Err(PreviewError::coded(
                    StatusCode::REQUEST_TIMEOUT,
                    codes::CONVERSION_FAILED,
                    "预览已取消",
                ));
            }
            permit = self.exec_sem.clone().acquire_owned() => {
                permit.map_err(|_| PreviewError::busy())?
            }
        };

        if slot.is_abandoned() {
            return Err(PreviewError::coded(
                StatusCode::REQUEST_TIMEOUT,
                codes::CONVERSION_FAILED,
                "预览已取消",
            ));
        }

        // Re-check cache in case another run just finished.
        if is_valid_cached_pdf(target_pdf).await {
            touch_mtime(target_pdf);
            return Ok(target_pdf.to_path_buf());
        }

        // Share conversion timeout budget across remote download and LibreOffice execution
        // so a stalled remote storage driver cannot hold a conversion slot indefinitely.
        let deadline = tokio::time::Instant::now() + self.cfg.timeout;

        tokio::fs::create_dir_all(&self.cfg.cache_dir)
            .await
            .map_err(|e| {
                PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    format!("创建缓存目录失败：{e}"),
                )
            })?;

        let tmp_root = self.cfg.cache_dir.join(format!(
            ".work-{}-{:08x}",
            std::process::id(),
            rand::random::<u32>()
        ));
        let _tmp_guard = TempDirGuard {
            path: tmp_root.clone(),
        };
        let in_dir = tmp_root.join("in");
        let out_dir = tmp_root.join("out");
        let profile_dir = tmp_root.join("profile");
        let home_dir = tmp_root.join("home");
        let sub_tmp = tmp_root.join("tmp");
        let xdg_cfg = tmp_root.join("xdg_config");
        let xdg_cache = tmp_root.join("xdg_cache");

        for d in [
            &in_dir,
            &out_dir,
            &profile_dir,
            &home_dir,
            &sub_tmp,
            &xdg_cfg,
            &xdg_cache,
        ] {
            tokio::fs::create_dir_all(d).await.map_err(|e| {
                PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    format!("准备转换目录失败：{e}"),
                )
            })?;
        }

        write_hardened_profile(&profile_dir).await.map_err(|e| {
            PreviewError::coded(
                StatusCode::INTERNAL_SERVER_ERROR,
                codes::CONVERSION_FAILED,
                format!("初始化转换隔离配置失败：{e}"),
            )
        })?;

        // Respect mount rate-limit and perform a single bounded download (no automatic retries).
        tokio::select! {
            biased;
            _ = slot.abandoned() => {
                return Err(PreviewError::coded(
                    StatusCode::REQUEST_TIMEOUT,
                    codes::CONVERSION_FAILED,
                    "预览已取消",
                ));
            }
            res = tokio::time::timeout_at(deadline, self.pace_mount(&mount)) => {
                if res.is_err() {
                    return Err(PreviewError::coded(
                        StatusCode::GATEWAY_TIMEOUT,
                        codes::TIMEOUT,
                        "等待网盘限流超时，请稍后重试",
                    ));
                }
            }
        }

        let raw_path = in_dir.join(format!("raw.{}", fmt.ext()));
        let staged_path = in_dir.join(format!("input.{}", fmt.ext()));

        tokio::select! {
            biased;
            _ = slot.abandoned() => {
                return Err(PreviewError::coded(
                    StatusCode::REQUEST_TIMEOUT,
                    codes::CONVERSION_FAILED,
                    "预览已取消",
                ));
            }
            res = tokio::time::timeout_at(
                deadline,
                stream_mount_file_bounded(&mount, rel, &raw_path, self.cfg.max_file_bytes),
            ) => {
                match res {
                    Ok(inner) => inner?,
                    Err(_) => {
                        return Err(PreviewError::coded(
                            StatusCode::GATEWAY_TIMEOUT,
                            codes::TIMEOUT,
                            "读取源文件超时，请稍后重试或下载原文件查看",
                        ));
                    }
                }
            }
        }

        // Validate content against extension, detect encryption, and sanitize OOXML/ODF external refs.
        let raw_clone = raw_path.clone();
        let staged_clone = staged_path.clone();
        tokio::task::spawn_blocking(move || validate_and_stage(fmt, &raw_clone, &staged_clone))
            .await
            .map_err(|e| {
                PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    format!("文档校验任务异常：{e}"),
                )
            })??;

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(PreviewError::coded(
                StatusCode::GATEWAY_TIMEOUT,
                codes::TIMEOUT,
                "文档转换超时，请稍后重试或下载原文件查看",
            ));
        }

        // Run LibreOffice in an isolated process group & network namespace (when available).
        run_libreoffice(
            &conv,
            &staged_path,
            &out_dir,
            &profile_dir,
            &home_dir,
            &sub_tmp,
            &xdg_cfg,
            &xdg_cache,
            remaining,
            slot,
        )
        .await?;

        let generated_pdf = out_dir.join("input.pdf");
        if !is_valid_cached_pdf(&generated_pdf).await {
            return Err(PreviewError::coded(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::CONVERSION_FAILED,
                "转换未生成有效的 PDF 文件",
            ));
        }

        // Atomic write into cache directory (copy to sibling temp file, then rename).
        let atomic_tmp = self
            .cfg
            .cache_dir
            .join(format!(".tmp-{key}-{:08x}", rand::random::<u32>()));
        if let Err(e) = tokio::fs::rename(&generated_pdf, &atomic_tmp).await {
            // Cross-device fallback (should not happen since work dir is inside cache_dir).
            tokio::fs::copy(&generated_pdf, &atomic_tmp)
                .await
                .map_err(|ce| {
                    PreviewError::coded(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        codes::CONVERSION_FAILED,
                        format!("写入预览缓存失败：{e} / {ce}"),
                    )
                })?;
        }
        if let Err(e) = tokio::fs::rename(&atomic_tmp, target_pdf).await {
            let _ = tokio::fs::remove_file(&atomic_tmp).await;
            return Err(PreviewError::coded(
                StatusCode::INTERNAL_SERVER_ERROR,
                codes::CONVERSION_FAILED,
                format!("提交预览缓存失败：{e}"),
            ));
        }
        touch_mtime(target_pdf);

        // Enforce cache size cap (evict oldest accessed entries).
        self.evict_if_needed(target_pdf).await;

        Ok(target_pdf.to_path_buf())
    }

    async fn evict_if_needed(&self, keep: &Path) {
        let _lock = self.cache_evict_lock.lock().await;
        let cache_dir = self.cfg.cache_dir.clone();
        let max_bytes = self.cfg.cache_max_bytes;
        let keep = keep.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(rd) = std::fs::read_dir(&cache_dir) else {
                return;
            };
            let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
            let mut total: u64 = 0;
            for ent in rd.flatten() {
                let path = ent.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with('.') || !name.ends_with(".pdf") {
                    continue;
                }
                let Ok(meta) = ent.metadata() else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let size = meta.len();
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                total = total.saturating_add(size);
                files.push((path, size, mtime));
            }
            if total <= max_bytes {
                return;
            }
            files.sort_by_key(|(_, _, m)| *m);
            for (path, size, _) in files {
                if total <= max_bytes {
                    break;
                }
                if path == keep {
                    continue;
                }
                if std::fs::remove_file(&path).is_ok() {
                    total = total.saturating_sub(size);
                }
            }
        })
        .await;
    }
}

async fn is_valid_cached_pdf(path: &Path) -> bool {
    let Ok(mut f) = File::open(path).await else {
        return false;
    };
    let mut magic = [0u8; 5];
    f.read_exact(&mut magic).await.is_ok() && &magic == b"%PDF-"
}

fn touch_mtime(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

async fn stream_mount_file_bounded(
    mount: &Mount,
    rel: &str,
    dst: &Path,
    max_bytes: u64,
) -> Result<(), PreviewError> {
    let mut stream = mount.driver.read(rel, None).await?;
    let mut out = File::create(dst).await.map_err(|e| {
        PreviewError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::CONVERSION_FAILED,
            format!("创建临时输入文件失败：{e}"),
        )
    })?;
    let mut written: u64 = 0;
    while let Some(chunk) = stream.try_next().await.map_err(|e| {
        PreviewError::coded(
            StatusCode::BAD_GATEWAY,
            codes::CONVERSION_FAILED,
            format!("读取源文件失败：{e}"),
        )
    })? {
        written = written.saturating_add(chunk.len() as u64);
        if written > max_bytes {
            return Err(PreviewError::coded(
                StatusCode::PAYLOAD_TOO_LARGE,
                codes::FILE_TOO_LARGE,
                format!(
                    "文件大小超过在线预览上限（最大 {} MiB）",
                    max_bytes / (1024 * 1024)
                ),
            ));
        }
        out.write_all(&chunk).await.map_err(|e| {
            PreviewError::coded(
                StatusCode::INTERNAL_SERVER_ERROR,
                codes::CONVERSION_FAILED,
                format!("写入临时输入文件失败：{e}"),
            )
        })?;
    }
    out.flush().await.map_err(|e| {
        PreviewError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::CONVERSION_FAILED,
            format!("刷新临时输入文件失败：{e}"),
        )
    })?;
    Ok(())
}

/// Writes a locked-down LibreOffice `registrymodifications.xcu` into the isolated profile.
async fn write_hardened_profile(profile_dir: &Path) -> std::io::Result<()> {
    let user_dir = profile_dir.join("user");
    tokio::fs::create_dir_all(&user_dir).await?;
    let xcu = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <item oor:path="/org.openoffice.Office.Common/Security/Scripting">
    <prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop>
    <prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop>
    <prop oor:name="BlockUntrustedRefererLinks" oor:op="fuse"><value>true</value></prop>
  </item>
  <item oor:path="/org.openoffice.Office.Common/Security/Options">
    <prop oor:name="WarnLoadExternalLinks" oor:op="fuse"><value>0</value></prop>
  </item>
  <item oor:path="/org.openoffice.Office.Writer/Content/Update">
    <prop oor:name="Link" oor:op="fuse"><value>0</value></prop>
  </item>
  <item oor:path="/org.openoffice.Office.Calc/Content/Update">
    <prop oor:name="LinkUpdateMode" oor:op="fuse"><value>0</value></prop>
  </item>
  <item oor:path="/org.openoffice.Office.Common/Misc">
    <prop oor:name="UseLocking" oor:op="fuse"><value>false</value></prop>
    <prop oor:name="FirstRun" oor:op="fuse"><value>false</value></prop>
  </item>
  <item oor:path="/org.openoffice.Inet/Settings">
    <prop oor:name="ooInetProxyType" oor:op="fuse"><value>2</value></prop>
    <prop oor:name="ooInetHTTPProxyName" oor:op="fuse"><value>127.0.0.1</value></prop>
    <prop oor:name="ooInetHTTPProxyPort" oor:op="fuse"><value>9</value></prop>
    <prop oor:name="ooInetHTTPSProxyName" oor:op="fuse"><value>127.0.0.1</value></prop>
    <prop oor:name="ooInetHTTPSProxyPort" oor:op="fuse"><value>9</value></prop>
    <prop oor:name="ooInetNoProxy" oor:op="fuse"><value></value></prop>
  </item>
</oor:items>
"#;
    tokio::fs::write(user_dir.join("registrymodifications.xcu"), xcu).await
}

#[allow(clippy::too_many_arguments)]
async fn run_libreoffice(
    conv: &ConverterInfo,
    input: &Path,
    out_dir: &Path,
    profile_dir: &Path,
    home_dir: &Path,
    sub_tmp: &Path,
    xdg_cfg: &Path,
    xdg_cache: &Path,
    timeout: Duration,
    slot: &InFlightSlot,
) -> Result<(), PreviewError> {
    let profile_url = format!("file://{}", profile_dir.display());
    let lo_args: Vec<std::ffi::OsString> = vec![
        format!("-env:UserInstallation={profile_url}").into(),
        "--headless".into(),
        "--invisible".into(),
        "--nocrashreport".into(),
        "--nodefault".into(),
        "--nofirststartwizard".into(),
        "--nologo".into(),
        "--norestore".into(),
        "--nolockcheck".into(),
        "--convert-to".into(),
        "pdf".into(),
        "--outdir".into(),
        out_dir.as_os_str().to_os_string(),
        input.as_os_str().to_os_string(),
    ];

    let mut cmd = match conv.net_isolation {
        NetIsolationMode::UnshareUserNet => {
            let mut c = tokio::process::Command::new("unshare");
            c.args(["-rn", "--"]);
            c.arg(&conv.bin);
            c.args(&lo_args);
            c
        }
        NetIsolationMode::UnshareNet => {
            let mut c = tokio::process::Command::new("unshare");
            c.args(["-n", "--"]);
            c.arg(&conv.bin);
            c.args(&lo_args);
            c
        }
        NetIsolationMode::FallbackProfileOnly => {
            let mut c = tokio::process::Command::new(&conv.bin);
            c.args(&lo_args);
            c
        }
    };

    // Whitelist environment: never leak DriveHub secrets (JWT, MasterKey, API keys, DB URLs).
    let safe_path =
        std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string());
    cmd.env_clear()
        .env("PATH", safe_path)
        .env("HOME", home_dir)
        .env("TMPDIR", sub_tmp)
        .env("XDG_CONFIG_HOME", xdg_cfg)
        .env("XDG_CACHE_HOME", xdg_cache)
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8")
        .env("SAL_USE_VCLPLUGIN", "svp")
        .env("http_proxy", "http://127.0.0.1:9")
        .env("https_proxy", "http://127.0.0.1:9")
        .env("HTTP_PROXY", "http://127.0.0.1:9")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("all_proxy", "http://127.0.0.1:9")
        .env("ALL_PROXY", "http://127.0.0.1:9")
        .env("NO_PROXY", "")
        .env("no_proxy", "")
        .current_dir(sub_tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn().map_err(|e| {
        PreviewError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::CONVERSION_FAILED,
            format!("启动转换进程失败：{e}"),
        )
    })?;

    let pid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stdout_pipe {
            let _ = s.take(32 * 1024).read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stderr_pipe {
            let _ = s.take(32 * 1024).read_to_end(&mut buf).await;
        }
        buf
    });

    enum WaitOutcome {
        Done(std::io::Result<std::process::ExitStatus>),
        Timeout,
        Cancelled,
    }

    let wait_res = tokio::select! {
        biased;
        _ = slot.abandoned() => WaitOutcome::Cancelled,
        res = tokio::time::timeout(timeout, child.wait()) => match res {
            Ok(status) => WaitOutcome::Done(status),
            Err(_) => WaitOutcome::Timeout,
        }
    };

    match wait_res {
        WaitOutcome::Timeout => {
            kill_process_group(pid, &mut child).await;
            out_task.abort();
            err_task.abort();
            return Err(PreviewError::coded(
                StatusCode::GATEWAY_TIMEOUT,
                codes::TIMEOUT,
                "文档转换超时，请稍后重试或下载原文件查看",
            ));
        }
        WaitOutcome::Cancelled => {
            kill_process_group(pid, &mut child).await;
            out_task.abort();
            err_task.abort();
            return Err(PreviewError::coded(
                StatusCode::REQUEST_TIMEOUT,
                codes::CONVERSION_FAILED,
                "预览已取消",
            ));
        }
        WaitOutcome::Done(res) => {
            let status = res.map_err(|e| {
                PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    format!("等待转换进程失败：{e}"),
                )
            })?;
            // Ensure no stray grandchild outlives the converter and keeps stdout/stderr open.
            #[cfg(unix)]
            if let Some(p) = pid {
                unsafe {
                    libc::kill(-(p as libc::pid_t), libc::SIGKILL);
                }
            }
            let out_bytes = tokio::time::timeout(Duration::from_secs(2), out_task)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
            let err_bytes = tokio::time::timeout(Duration::from_secs(2), err_task)
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
            let stdout = String::from_utf8_lossy(&out_bytes).to_string();
            let stderr = String::from_utf8_lossy(&err_bytes).to_string();
            if !status.success() {
                let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
                if combined.contains("password") || combined.contains("encrypt") {
                    return Err(PreviewError::coded(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        codes::ENCRYPTED,
                        "文档已加密，无法在线预览",
                    ));
                }
                tracing::warn!(
                    code = ?status.code(),
                    stderr = %stderr.trim(),
                    "libreoffice conversion failed"
                );
                return Err(PreviewError::coded(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::CONVERSION_FAILED,
                    "文档转换失败，文件可能已损坏或格式不受支持",
                ));
            }
        }
    }

    Ok(())
}

async fn kill_process_group(pid: Option<u32>, child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(p) = pid {
        let pgid = -(p as libc::pid_t);
        unsafe {
            libc::kill(pgid, libc::SIGTERM);
        }
        let _ = tokio::time::timeout(Duration::from_millis(250), child.wait()).await;
        // Always SIGKILL the entire process group so grandchildren that ignore SIGTERM
        // or outlived the leader are terminated and cannot hold pipes or slots open.
        unsafe {
            libc::kill(pgid, libc::SIGKILL);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        return;
    }
    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

// ---------------------------------------------------------------- format validation & sanitization

const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const ZIP_MAGIC: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];

/// Validates that the downloaded file matches `fmt`, detects password encryption,
/// and writes a safe staged copy to `dst` (stripping external non-hyperlink refs from `.pptx`).
pub(crate) fn validate_and_stage(
    fmt: PreviewFormat,
    src: &Path,
    dst: &Path,
) -> Result<(), PreviewError> {
    let data = std::fs::read(src).map_err(|e| {
        PreviewError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::CONVERSION_FAILED,
            format!("读取临时文件失败：{e}"),
        )
    })?;
    if data.len() < 8 {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "文件内容不完整或与扩展名不符",
        ));
    }

    match fmt {
        PreviewFormat::Pptx => validate_and_sanitize_pptx(&data, dst),
        PreviewFormat::Odt | PreviewFormat::Odp => validate_and_sanitize_odf(fmt, &data, dst),
        PreviewFormat::Doc => {
            validate_ole2(&data, PreviewFormat::Doc)?;
            std::fs::copy(src, dst).map_err(|e| {
                PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    format!("准备转换文件失败：{e}"),
                )
            })?;
            Ok(())
        }
        PreviewFormat::Ppt => {
            validate_ole2(&data, PreviewFormat::Ppt)?;
            std::fs::copy(src, dst).map_err(|e| {
                PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    format!("准备转换文件失败：{e}"),
                )
            })?;
            Ok(())
        }
    }
}

fn validate_ole2(data: &[u8], fmt: PreviewFormat) -> Result<(), PreviewError> {
    if data.len() < 512 || data[..8] != OLE2_MAGIC {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "文件内容与扩展名不符（非有效的旧版 Office 文档）",
        ));
    }
    let sector_shift = u16::from_le_bytes([data[30], data[31]]) as u32;
    if !(9..=12).contains(&sector_shift) {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "无效的复合文档头",
        ));
    }
    let sector_size = 1usize << sector_shift;
    let first_dir_sector = u32::from_le_bytes([data[48], data[49], data[50], data[51]]);

    // Build FAT table from DIFAT (first 109 entries in header).
    let mut fat_sectors: Vec<u32> = Vec::new();
    for i in 0..109 {
        let off = 76 + i * 4;
        let sec = u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
        if sec >= 0xFFFF_FFFC {
            break;
        }
        fat_sectors.push(sec);
    }
    let mut fat: Vec<u32> = Vec::new();
    for sec in fat_sectors {
        let off = 512usize.saturating_add((sec as usize).saturating_mul(sector_size));
        if off.saturating_add(sector_size) > data.len() {
            break;
        }
        for chunk in data[off..off + sector_size].as_chunks::<4>().0 {
            fat.push(u32::from_le_bytes(*chunk));
        }
    }

    // Walk directory sector chain (bounded to avoid cyclic FAT DoS).
    let mut dir_names: Vec<(String, u32, u64)> = Vec::new();
    let mut cur = first_dir_sector;
    let mut visited = 0usize;
    while cur < 0xFFFF_FFFC && visited < 2048 {
        visited += 1;
        let off = 512usize.saturating_add((cur as usize).saturating_mul(sector_size));
        if off.saturating_add(sector_size) > data.len() {
            break;
        }
        let sec_slice = &data[off..off + sector_size];
        for entry in sec_slice.as_chunks::<128>().0 {
            let obj_type = entry[66];
            if obj_type == 0 {
                continue;
            }
            let name_bytes = u16::from_le_bytes([entry[64], entry[65]]) as usize;
            if (2..=64).contains(&name_bytes) {
                let u16s: Vec<u16> = entry[..name_bytes - 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .collect();
                let name = String::from_utf16_lossy(&u16s);
                let start_sec =
                    u32::from_le_bytes([entry[116], entry[117], entry[118], entry[119]]);
                let stream_size = u64::from_le_bytes([
                    entry[120], entry[121], entry[122], entry[123], entry[124], entry[125],
                    entry[126], entry[127],
                ]);
                dir_names.push((name, start_sec, stream_size));
            }
        }
        cur = fat.get(cur as usize).copied().unwrap_or(0xFFFF_FFFE);
    }

    let has_stream = |target: &str| {
        dir_names
            .iter()
            .any(|(n, _, _)| n.eq_ignore_ascii_case(target))
    };

    if has_stream("EncryptedPackage") || has_stream("EncryptionInfo") {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::ENCRYPTED,
            "文档已加密，无法在线预览",
        ));
    }

    match fmt {
        PreviewFormat::Doc => {
            let Some((_, start_sec, stream_size)) = dir_names
                .iter()
                .find(|(n, _, _)| n.eq_ignore_ascii_case("WordDocument"))
                .cloned()
            else {
                return Err(PreviewError::coded(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::INVALID_FORMAT,
                    "文件内容与 .doc 扩展名不符",
                ));
            };
            // Inspect Word FIB flags (offset 0x0A, bit 0x0100 = fEncrypted) when stored in regular sectors.
            if stream_size >= 4096 && start_sec < 0xFFFF_FFFC {
                let off = 512usize.saturating_add((start_sec as usize).saturating_mul(sector_size));
                if off + 12 <= data.len() {
                    let flags = u16::from_le_bytes([data[off + 10], data[off + 11]]);
                    if flags & 0x0100 != 0 {
                        return Err(PreviewError::coded(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            codes::ENCRYPTED,
                            "文档已加密，无法在线预览",
                        ));
                    }
                }
            }
            Ok(())
        }
        PreviewFormat::Ppt => {
            if has_stream("EncryptedSummary") {
                return Err(PreviewError::coded(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::ENCRYPTED,
                    "文档已加密，无法在线预览",
                ));
            }
            if !has_stream("PowerPoint Document") {
                return Err(PreviewError::coded(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::INVALID_FORMAT,
                    "文件内容与 .ppt 扩展名不符",
                ));
            }
            Ok(())
        }
        PreviewFormat::Pptx | PreviewFormat::Odt | PreviewFormat::Odp => Ok(()),
    }
}

struct ZipEntryMeta {
    name: String,
    compression: u16,
    compressed_size: usize,
    uncompressed_size: usize,
    local_header_offset: usize,
}

fn parse_zip_central_dir(data: &[u8]) -> Result<Vec<ZipEntryMeta>, PreviewError> {
    if data.len() < 22 || data[..4] != ZIP_MAGIC {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "文件内容与 .pptx 扩展名不符",
        ));
    }
    let min_eocd = data.len().saturating_sub(65557 + 22);
    let mut eocd = None;
    for i in (min_eocd..=data.len() - 22).rev() {
        if data[i..i + 4] == [0x50, 0x4B, 0x05, 0x06] {
            eocd = Some(i);
            break;
        }
    }
    let Some(e) = eocd else {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "无效的 .pptx 压缩结构",
        ));
    };
    let cd_size =
        u32::from_le_bytes([data[e + 12], data[e + 13], data[e + 14], data[e + 15]]) as usize;
    let cd_off =
        u32::from_le_bytes([data[e + 16], data[e + 17], data[e + 18], data[e + 19]]) as usize;
    if cd_off.saturating_add(cd_size) > data.len() {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "损坏的 .pptx 目录索引",
        ));
    }

    let mut out = Vec::new();
    let mut p = cd_off;
    let end = cd_off + cd_size;
    let mut total_uncompressed: u64 = 0;
    while p + 46 <= end && data[p..p + 4] == [0x50, 0x4B, 0x01, 0x02] {
        if out.len() >= MAX_ZIP_ENTRIES {
            return Err(PreviewError::coded(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::INVALID_FORMAT,
                "文档内部条目过多",
            ));
        }
        let compression = u16::from_le_bytes([data[p + 10], data[p + 11]]);
        let compressed_size =
            u32::from_le_bytes([data[p + 20], data[p + 21], data[p + 22], data[p + 23]]) as usize;
        let uncompressed_size =
            u32::from_le_bytes([data[p + 24], data[p + 25], data[p + 26], data[p + 27]]) as usize;
        let name_len = u16::from_le_bytes([data[p + 28], data[p + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[p + 30], data[p + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[p + 32], data[p + 33]]) as usize;
        let local_off =
            u32::from_le_bytes([data[p + 42], data[p + 43], data[p + 44], data[p + 45]]) as usize;
        if p + 46 + name_len + extra_len + comment_len > end {
            return Err(PreviewError::coded(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::INVALID_FORMAT,
                "损坏的 .pptx 条目",
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(uncompressed_size as u64);
        if total_uncompressed > MAX_UNCOMPRESSED_ZIP_BYTES {
            return Err(PreviewError::coded(
                StatusCode::PAYLOAD_TOO_LARGE,
                codes::FILE_TOO_LARGE,
                "文档解压后体积超过安全上限",
            ));
        }
        let name = String::from_utf8_lossy(&data[p + 46..p + 46 + name_len]).to_string();
        out.push(ZipEntryMeta {
            name,
            compression,
            compressed_size,
            uncompressed_size,
            local_header_offset: local_off,
        });
        p += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

fn read_zip_entry(
    data: &[u8],
    entry: &ZipEntryMeta,
    max_bytes: usize,
) -> Result<Vec<u8>, PreviewError> {
    let off = entry.local_header_offset;
    if off + 30 > data.len() || data[off..off + 4] != ZIP_MAGIC {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "损坏的 .pptx 本地头",
        ));
    }
    let name_len = u16::from_le_bytes([data[off + 26], data[off + 27]]) as usize;
    let extra_len = u16::from_le_bytes([data[off + 28], data[off + 29]]) as usize;
    let start = off + 30 + name_len + extra_len;
    let end = start.saturating_add(entry.compressed_size);
    if end > data.len() {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "损坏的 .pptx 条目数据",
        ));
    }
    let raw = &data[start..end];
    match entry.compression {
        0 => {
            if raw.len() > max_bytes {
                return Err(PreviewError::coded(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    codes::FILE_TOO_LARGE,
                    "文档元数据过大",
                ));
            }
            Ok(raw.to_vec())
        }
        8 => {
            let mut dec = DeflateDecoder::new(raw).take((max_bytes + 1) as u64);
            let mut out = Vec::with_capacity(entry.uncompressed_size.min(max_bytes));
            dec.read_to_end(&mut out).map_err(|_| {
                PreviewError::coded(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    codes::INVALID_FORMAT,
                    "解压 .pptx 内容失败",
                )
            })?;
            if out.len() > max_bytes {
                return Err(PreviewError::coded(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    codes::FILE_TOO_LARGE,
                    "文档元数据过大",
                ));
            }
            Ok(out)
        }
        _ => Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "不支持的 .pptx 压缩方式",
        )),
    }
}

fn validate_and_sanitize_pptx(data: &[u8], dst: &Path) -> Result<(), PreviewError> {
    // Password-protected Office Open XML files are wrapped in an OLE2 container with EncryptedPackage.
    if data.len() >= 512 && data[..8] == OLE2_MAGIC {
        // Confirm encryption container (will return ENCRYPTED if EncryptedPackage/EncryptionInfo exist).
        validate_ole2(data, PreviewFormat::Pptx)?;
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "文件内容与 .pptx 扩展名不符",
        ));
    }

    let entries = parse_zip_central_dir(data)?;
    let has_ct = entries
        .iter()
        .any(|e| e.name.eq_ignore_ascii_case("[Content_Types].xml"));
    let has_pres = entries
        .iter()
        .any(|e| e.name.eq_ignore_ascii_case("ppt/presentation.xml"));
    if !has_ct || !has_pres {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            "文件内容与 .pptx 扩展名不符",
        ));
    }

    // Inspect `.rels` entries for external resource fetch targets (external images, templates, OLE, local files).
    let mut sanitized_rels: HashMap<String, Vec<u8>> = HashMap::new();
    for entry in &entries {
        if entry.name.to_ascii_lowercase().ends_with(".rels") {
            let xml_bytes = read_zip_entry(data, entry, MAX_XML_INSPECT_BYTES)?;
            let xml = String::from_utf8_lossy(&xml_bytes);
            let cleaned = strip_dangerous_external_relationships(&xml);
            if cleaned != xml {
                sanitized_rels.insert(entry.name.clone(), cleaned.into_bytes());
            }
        }
    }

    if sanitized_rels.is_empty() {
        std::fs::write(dst, data).map_err(|e| {
            PreviewError::coded(
                StatusCode::INTERNAL_SERVER_ERROR,
                codes::CONVERSION_FAILED,
                format!("写入暂存文档失败：{e}"),
            )
        })?;
        return Ok(());
    }

    // Rebuild ZIP with sanitized `.rels` entries (and stripped vbaProject.bin macros if present).
    rewrite_zip_with_replacements(data, &entries, &sanitized_rels, dst)
}

fn validate_and_sanitize_odf(
    fmt: PreviewFormat,
    data: &[u8],
    dst: &Path,
) -> Result<(), PreviewError> {
    let entries = parse_zip_central_dir(data)?;
    let expected_mime = match fmt {
        PreviewFormat::Odt => "application/vnd.oasis.opendocument.text",
        PreviewFormat::Odp => "application/vnd.oasis.opendocument.presentation",
        _ => unreachable!(),
    };
    let Some(mime_entry) = entries.iter().find(|e| e.name == "mimetype") else {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            format!("文件内容与 .{} 扩展名不符", fmt.ext()),
        ));
    };
    let mime_bytes = read_zip_entry(data, mime_entry, 256)?;
    let mime_str = String::from_utf8_lossy(&mime_bytes).trim().to_string();
    if mime_str != expected_mime {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            format!("文件内容与 .{} 扩展名不符", fmt.ext()),
        ));
    }

    if let Some(manifest) = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case("META-INF/manifest.xml"))
    {
        let m_bytes = read_zip_entry(data, manifest, MAX_XML_INSPECT_BYTES)?;
        let m_xml = String::from_utf8_lossy(&m_bytes).to_ascii_lowercase();
        if m_xml.contains("encryption-data") {
            return Err(PreviewError::coded(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::ENCRYPTED,
                "文档已加密，无法在线预览",
            ));
        }
    }

    if !entries
        .iter()
        .any(|e| e.name.eq_ignore_ascii_case("content.xml"))
    {
        return Err(PreviewError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
            format!("文件内容与 .{} 扩展名不符", fmt.ext()),
        ));
    }

    let mut replacements: HashMap<String, Vec<u8>> = HashMap::new();
    let mut has_macros = false;
    for entry in &entries {
        let lower = entry.name.to_ascii_lowercase();
        if lower.starts_with("basic/") || lower.starts_with("scripts/") {
            has_macros = true;
            continue;
        }
        if lower == "content.xml" || lower == "styles.xml" {
            let xml_bytes = read_zip_entry(data, entry, MAX_XML_INSPECT_BYTES)?;
            let xml = String::from_utf8_lossy(&xml_bytes);
            let cleaned = strip_dangerous_odf_refs(&xml);
            if cleaned != xml {
                replacements.insert(entry.name.clone(), cleaned.into_bytes());
            }
        }
    }

    if replacements.is_empty() && !has_macros {
        std::fs::write(dst, data).map_err(|e| {
            PreviewError::coded(
                StatusCode::INTERNAL_SERVER_ERROR,
                codes::CONVERSION_FAILED,
                format!("写入暂存文档失败：{e}"),
            )
        })?;
        return Ok(());
    }

    rewrite_zip_with_replacements(data, &entries, &replacements, dst)
}

/// Removes external resource-loading elements (`text:section-source`, `office:dde-source`,
/// and external `xlink:href` on `draw:image`/`draw:object`/`draw:object-ole`/`draw:floating-frame`)
/// from ODF XML while keeping passive `<text:a>` clickable hyperlinks intact.
fn strip_dangerous_odf_refs(xml: &str) -> String {
    const DANGEROUS_TAGS: &[&str] = &[
        "text:section-source",
        "office:dde-source",
        "draw:image",
        "draw:object",
        "draw:object-ole",
        "draw:plugin",
        "draw:applet",
        "draw:floating-frame",
    ];
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        let after = &rest[lt..];
        let Some(gt) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let tag = &after[..=gt];
        let matched_tag = DANGEROUS_TAGS.iter().find(|&&name| {
            tag.len() > name.len() + 1
                && tag[1..].starts_with(name)
                && matches!(
                    tag.as_bytes()[1 + name.len()],
                    b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>'
                )
        });
        let should_strip = if let Some(&name) = matched_tag {
            let lower = tag.to_ascii_lowercase();
            let is_always_external = name == "text:section-source" || name == "office:dde-source";
            let has_external_href = lower.contains("xlink:href=\"http:")
                || lower.contains("xlink:href=\"https:")
                || lower.contains("xlink:href=\"ftp:")
                || lower.contains("xlink:href=\"file:")
                || lower.contains("xlink:href='http:")
                || lower.contains("xlink:href='https:")
                || lower.contains("xlink:href='ftp:")
                || lower.contains("xlink:href='file:")
                || lower.contains("xlink:href=\"/")
                || lower.contains("xlink:href='/");
            is_always_external || has_external_href
        } else {
            false
        };
        if should_strip {
            let name = matched_tag.unwrap();
            rest = &after[gt + 1..];
            if !tag.ends_with("/>") {
                let close_pat = format!("</{name}>");
                if let Some(close) = rest.find(&close_pat) {
                    rest = &rest[close + close_pat.len()..];
                }
            }
        } else {
            out.push_str(tag);
            rest = &after[gt + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// Removes `<Relationship .../>` elements with `TargetMode="External"` whose `Type` is NOT
/// a passive clickable hyperlink (blocking external images, templates, OLE objects, frames,
/// media, and `file://` local references before LibreOffice ever sees the document).
fn strip_dangerous_external_relationships(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find("<Relationship") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(end_rel) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let tag = &after[..=end_rel];
        let lower = tag.to_ascii_lowercase();
        let is_external = lower.contains("targetmode=\"external\"")
            || lower.contains("targetmode='external'")
            || lower.contains("target=\"file:")
            || lower.contains("target='file:");
        let is_hyperlink = lower.contains("/hyperlink\"") || lower.contains("/hyperlink'");
        if is_external && !is_hyperlink {
            // Drop external resource relationship (and closing tag if non-self-closing).
            rest = &after[end_rel + 1..];
            if !tag.ends_with("/>") {
                if let Some(close) = rest.find("</Relationship>") {
                    rest = &rest[close + "</Relationship>".len()..];
                }
            }
        } else {
            out.push_str(tag);
            rest = &after[end_rel + 1..];
        }
    }
    out.push_str(rest);
    out
}

fn rewrite_zip_with_replacements(
    data: &[u8],
    entries: &[ZipEntryMeta],
    replacements: &HashMap<String, Vec<u8>>,
    dst: &Path,
) -> Result<(), PreviewError> {
    let mut out = Vec::with_capacity(data.len());
    struct CdRec {
        name: Vec<u8>,
        compression: u16,
        crc: u32,
        comp_size: u32,
        uncomp_size: u32,
        local_off: u32,
    }
    let mut cd_recs = Vec::with_capacity(entries.len());

    for entry in entries {
        // Also drop embedded VBA/ODF macro binaries/scripts when rewriting.
        let lower_name = entry.name.to_ascii_lowercase();
        if lower_name.ends_with("vbaproject.bin")
            || lower_name.starts_with("basic/")
            || lower_name.starts_with("scripts/")
        {
            continue;
        }
        let local_off = out.len() as u32;
        let name_bytes = entry.name.as_bytes();
        let (compression, comp_bytes, uncomp_len, crc) =
            if let Some(rep) = replacements.get(&entry.name) {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
                let _ = enc.write_all(rep);
                let comp = enc.finish().unwrap_or_else(|_| rep.clone());
                let crc = crc32fast::hash(rep);
                (8u16, comp, rep.len() as u32, crc)
            } else {
                let off = entry.local_header_offset;
                let nl = u16::from_le_bytes([data[off + 26], data[off + 27]]) as usize;
                let xl = u16::from_le_bytes([data[off + 28], data[off + 29]]) as usize;
                let start = off + 30 + nl + xl;
                let end = start + entry.compressed_size;
                let crc = u32::from_le_bytes([
                    data[off + 14],
                    data[off + 15],
                    data[off + 16],
                    data[off + 17],
                ]);
                // If data descriptor flag was set (bit 3), crc in local header may be 0; recompute via read if needed.
                let crc = if crc == 0 && entry.uncompressed_size > 0 {
                    read_zip_entry(data, entry, MAX_UNCOMPRESSED_ZIP_BYTES as usize)
                        .map(|b| crc32fast::hash(&b))
                        .unwrap_or(0)
                } else {
                    crc
                };
                (
                    entry.compression,
                    data[start..end].to_vec(),
                    entry.uncompressed_size as u32,
                    crc,
                )
            };

        // Local file header
        out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&compression.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&comp_bytes);

        cd_recs.push(CdRec {
            name: name_bytes.to_vec(),
            compression,
            crc,
            comp_size: comp_bytes.len() as u32,
            uncomp_size: uncomp_len,
            local_off,
        });
    }

    let cd_start = out.len() as u32;
    for r in &cd_recs {
        out.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&r.compression.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&r.crc.to_le_bytes());
        out.extend_from_slice(&r.comp_size.to_le_bytes());
        out.extend_from_slice(&r.uncomp_size.to_le_bytes());
        out.extend_from_slice(&(r.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&r.local_off.to_le_bytes());
        out.extend_from_slice(&r.name);
    }
    let cd_size = (out.len() as u32).saturating_sub(cd_start);

    // EOCD
    out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(cd_recs.len() as u16).to_le_bytes());
    out.extend_from_slice(&(cd_recs.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    std::fs::write(dst, out).map_err(|e| {
        PreviewError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::CONVERSION_FAILED,
            format!("写入净化后的文档失败：{e}"),
        )
    })
}

// ---------------------------------------------------------------- HTTP endpoint

#[derive(Debug, Deserialize, IntoParams)]
pub struct PreviewPdfQuery {
    /// Virtual file path `/mount/...`
    pub path: String,
    /// When true, prepares/validates the PDF conversion and returns JSON metadata instead of PDF bytes.
    pub prepare: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PreviewPdfPrepareResp {
    pub ready: bool,
    pub size: u64,
    pub cached: bool,
}

/// Converts a supported Office document (`.pptx`, `.ppt`, `.doc`, `.odt`, `.odp`) into PDF via LibreOffice
/// and serves the cached PDF with `Range` support. Enforces full file ACL, mount visibility,
/// directory password gates, and audit logging on every request (including cache hits).
#[utoipa::path(
    get,
    path = "/api/fs/preview/pdf",
    params(PreviewPdfQuery),
    responses(
        (status = 200, description = "Converted PDF bytes (or JSON readiness when prepare=true)"),
        (status = 206, description = "Partial PDF content"),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 413, body = ErrorBody),
        (status = 415, body = ErrorBody),
        (status = 416, description = "Invalid Range"),
        (status = 422, body = ErrorBody),
        (status = 429, body = ErrorBody),
        (status = 503, body = ErrorBody),
        (status = 504, body = ErrorBody),
    )
)]
pub async fn preview_pdf(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Query(q): Query<PreviewPdfQuery>,
) -> Result<Response, PreviewError> {
    // 1. Always enforce path jail, ACL (READ | DOWNLOAD), mount visibility, and path gates first.
    let real = p.map_in(&q.path)?;
    st.authorize(&p, &real, READ | DOWNLOAD, CH_API, "preview")?;
    let (mount, rel) = st.vfs.resolve_in(&real, false)?;
    let entry = mount.driver.stat(&rel).await?;
    if entry.is_dir {
        return Err(ApiError::bad("is a directory").into());
    }

    let Some(fmt) = PreviewFormat::from_filename(&entry.name) else {
        return Err(PreviewError::coded(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            codes::UNSUPPORTED_FORMAT,
            "此格式不支持服务端 PDF 预览",
        ));
    };

    // 2. Convert or hit cache (keyed by mount, path, size, mtime, converter version, format).
    let (pdf_path, cached) = st
        .preview
        .get_or_convert(mount, rel, entry.size, entry.modified_unix, fmt)
        .await?;

    let meta = tokio::fs::metadata(&pdf_path).await.map_err(|e| {
        PreviewError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::CONVERSION_FAILED,
            format!("读取转换结果失败：{e}"),
        )
    })?;
    let pdf_size = meta.len();

    if q.prepare.unwrap_or(false) {
        if !cached {
            st.audit_ev(
                crate::audit::AuditEvent::new(&p, CH_API, "preview", &real, true, "office_pdf")
                    .bytes(pdf_size as i64),
            );
        }
        return Ok(Json(PreviewPdfPrepareResp {
            ready: true,
            size: pdf_size,
            cached,
        })
        .into_response());
    }

    // 3. Audit preview access (skip continuation Range chunks).
    if counts_as_download(&headers) {
        st.audit_ev(
            crate::audit::AuditEvent::new(
                &p,
                CH_API,
                "preview",
                &real,
                true,
                if cached {
                    "office_pdf_cache"
                } else {
                    "office_pdf"
                },
            )
            .bytes(pdf_size as i64),
        );
    }

    // 4. Serve PDF with full HTTP Range support.
    serve_pdf_file(&pdf_path, pdf_size, &entry.name, cached, &headers).await
}

async fn serve_pdf_file(
    pdf_path: &Path,
    size: u64,
    orig_name: &str,
    cached: bool,
    headers: &HeaderMap,
) -> Result<Response, PreviewError> {
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let parsed = match range {
        Some(r) => match parse_range(r, size) {
            Ok(v) => v,
            Err(()) => {
                return Ok((
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(header::CONTENT_RANGE, format!("bytes */{size}"))],
                )
                    .into_response());
            }
        },
        None => None,
    };

    let mut file = File::open(pdf_path).await.map_err(|e| {
        PreviewError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::CONVERSION_FAILED,
            format!("打开缓存 PDF 失败：{e}"),
        )
    })?;

    let (status, len, stream_body) = match parsed {
        Some((s, en)) => {
            let chunk_len = en - s + 1;
            file.seek(std::io::SeekFrom::Start(s)).await.map_err(|e| {
                PreviewError::coded(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    codes::CONVERSION_FAILED,
                    format!("定位 PDF 分片失败：{e}"),
                )
            })?;
            let stream = ReaderStream::new(file.take(chunk_len));
            (
                StatusCode::PARTIAL_CONTENT,
                chunk_len,
                Body::from_stream(stream),
            )
        }
        None => {
            let stream = ReaderStream::new(file);
            (StatusCode::OK, size, Body::from_stream(stream))
        }
    };

    let stem = orig_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(orig_name);
    let pdf_name = format!("{stem}.pdf");
    let disp = format!("inline; filename*=UTF-8''{}", pct(&pdf_name));

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/pdf")
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, disp)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(
            "x-drivehub-preview-cache",
            if cached { "hit" } else { "miss" },
        )
        .header("x-drivehub-transfer", "proxy");

    if let Some((s, en)) = parsed {
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {s}-{en}/{size}"));
    }

    Ok(builder.body(stream_body).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_whitelist_only_accepts_supported_formats() {
        assert_eq!(
            PreviewFormat::from_filename("deck.pptx"),
            Some(PreviewFormat::Pptx)
        );
        assert_eq!(
            PreviewFormat::from_filename("SLIDES.PPT"),
            Some(PreviewFormat::Ppt)
        );
        assert_eq!(
            PreviewFormat::from_filename("report.doc"),
            Some(PreviewFormat::Doc)
        );
        assert_eq!(
            PreviewFormat::from_filename("open.odt"),
            Some(PreviewFormat::Odt)
        );
        assert_eq!(
            PreviewFormat::from_filename("slides.ODP"),
            Some(PreviewFormat::Odp)
        );
        assert_eq!(
            PreviewFormat::from_filename("-weird 'name' 中文.pptx"),
            Some(PreviewFormat::Pptx)
        );
        assert_eq!(PreviewFormat::from_filename("doc.docx"), None);
        assert_eq!(PreviewFormat::from_filename("sheet.xlsx"), None);
        assert_eq!(PreviewFormat::from_filename("sheet.ods"), None);
        assert_eq!(PreviewFormat::from_filename("table.csv"), None);
        assert_eq!(PreviewFormat::from_filename("plain.pdf"), None);
    }

    #[test]
    fn strips_odf_external_images_and_local_sections_but_keeps_links() {
        let xml = r#"<office:text><text:p><text:a xlink:href="https://example.com">ok</text:a></text:p><draw:image xlink:href="http://127.0.0.1:9999/img.png"/><draw:image xlink:href="Pictures/local.png"/><text:section-source xlink:href="file:///etc/passwd"/></office:text>"#;
        let cleaned = strip_dangerous_odf_refs(xml);
        assert!(cleaned.contains("https://example.com"));
        assert!(cleaned.contains("Pictures/local.png"));
        assert!(!cleaned.contains("127.0.0.1:9999"));
        assert!(!cleaned.contains("/etc/passwd"));
    }

    #[test]
    fn strips_external_images_and_templates_but_keeps_hyperlinks() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="http://127.0.0.1:9999/leak.png" TargetMode="External"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/attachedTemplate" Target="file:///etc/passwd" TargetMode="External"/>
  <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
</Relationships>"#;
        let cleaned = strip_dangerous_external_relationships(xml);
        assert!(!cleaned.contains("127.0.0.1:9999"));
        assert!(!cleaned.contains("/etc/passwd"));
        assert!(cleaned.contains("https://example.com"));
        assert!(cleaned.contains("slideLayout1.xml"));
    }
}
