//! Dedicated film working-image cache (`<= 2560px` long edge, EXIF-oriented, WebP q=85),
//! single-pass original decoding (simultaneously populating 480px `sm` thumb, 2560px working image,
//! EXIF wall-clock metadata sidecar, and `photo_meta`), single-flight deduplication, cancellable
//! queued reads, unified 115 pacing/cooldown protection, and pin-aware LRU disk eviction.
use crate::auth::sha256_hex;
use crate::error::{ApiError, ApiResult};
use crate::gallery::media::{
    compute_dominant_color, parse_exif_and_orientation, parse_exif_wall_clock_ts,
    upsert_extracted_meta, ExtractedMeta, GalleryEngine, ThumbSize,
};
use crate::mount_guard::{is_p115_kind, with_op_kind, OpKind};
use crate::vfs::Mount;
use crate::video_cover::fetch_trusted_thumbnail;
use crate::AppState;
use axum::http::StatusCode;
use drivehub_storage::{ByteRange, Entry, StorageError};
use futures::{StreamExt, TryStreamExt};
use image::{metadata::Orientation, DynamicImage, GenericImageView};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, SystemTime};
use tokio::sync::{watch, Notify, Semaphore};

/// Algorithm version isolating film working-image cache keys.
pub const WORK_IMAGE_CACHE_VERSION: &str = "v1:work-webp-2560-q85";
/// Maximum long edge of film working images (never upscales smaller originals).
pub const WORK_IMAGE_MAX_EDGE: u32 = 2560;
/// Lossy WebP quality for film working images.
pub const WORK_IMAGE_WEBP_QUALITY: f32 = 85.0;
/// Default total disk capacity cap for film working images (5 GiB).
pub const DEFAULT_WORK_CACHE_MAX_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// Persisted metadata sidecar stored next to `<hash>.webp` as `<hash>.meta.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkImageMeta {
    pub orig_w: u32,
    pub orig_h: u32,
    /// Shooting-location wall-clock EXIF timestamp (without OffsetTimeOriginal shift).
    #[serde(default)]
    pub exif_wall_clock_ts: Option<i64>,
    /// True once EXIF headers on the original file have been inspected (even when absent).
    #[serde(default)]
    pub exif_checked: bool,
}

/// Output returned by [`FilmWorkCache::ensure_work_from_original`].
#[derive(Debug, Clone)]
pub struct WorkImageBundle {
    pub work_hash: String,
    pub work_bytes: Vec<u8>,
    pub sm_bytes: Vec<u8>,
    pub meta: WorkImageMeta,
}

#[derive(Debug, Clone)]
struct SharedErr {
    status: u16,
    message: String,
    error_code: Option<String>,
    retry_after_secs: Option<u64>,
}

impl SharedErr {
    fn from_api(e: ApiError) -> Self {
        Self {
            status: e.status.as_u16(),
            message: e.message,
            error_code: e.error_code,
            retry_after_secs: e.retry_after_secs,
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
}

type WorkInFlightVal = Result<WorkImageBundle, SharedErr>;
type ThumbInFlightVal = Result<(Vec<u8>, String), SharedErr>;

struct InFlightSlot<V> {
    id: u64,
    rx: watch::Receiver<Option<V>>,
    waiter_dropped: Arc<Notify>,
}

struct InFlightSlotGuard<V> {
    map: Arc<Mutex<HashMap<String, InFlightSlot<V>>>>,
    key: String,
    id: u64,
}

impl<V> Drop for InFlightSlotGuard<V> {
    fn drop(&mut self) {
        if let Ok(mut g) = self.map.lock() {
            if g.get(&self.key).is_some_and(|s| s.id == self.id) {
                g.remove(&self.key);
            }
        }
    }
}

/// Drops the caller's `watch::Receiver` BEFORE notifying the background single-flight task so
/// `tx.receiver_count()` is already decremented when the task checks for remaining waiters.
struct WaiterDropGuard<V> {
    rx: Option<watch::Receiver<Option<V>>>,
    notify: Arc<Notify>,
}

impl<V> Drop for WaiterDropGuard<V> {
    fn drop(&mut self) {
        self.rx.take();
        self.notify.notify_waiters();
    }
}

/// RAII pin protecting a working image hash from LRU eviction while an active render job needs it.
pub struct WorkPinGuard {
    pinned: Arc<Mutex<HashMap<String, usize>>>,
    hash: String,
}

impl Drop for WorkPinGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.pinned.lock() {
            if let Some(cnt) = g.get_mut(&self.hash) {
                if *cnt <= 1 {
                    g.remove(&self.hash);
                } else {
                    *cnt -= 1;
                }
            }
        }
    }
}

/// Shared disk cache, single-flight coordinator, and 115-safe loader for film working images
/// and film thumbnails.
pub struct FilmWorkCache {
    dir: Mutex<PathBuf>,
    max_bytes: AtomicU64,
    decode_sem: Arc<Semaphore>,
    encode_sem: Arc<Semaphore>,
    local_thumb_sem: Arc<Semaphore>,
    work_in_flight: Arc<Mutex<HashMap<String, InFlightSlot<WorkInFlightVal>>>>,
    thumb_in_flight: Arc<Mutex<HashMap<String, InFlightSlot<ThumbInFlightVal>>>>,
    next_job_id: AtomicU64,
    pinned: Arc<Mutex<HashMap<String, usize>>>,
    access_seq: AtomicU64,
    last_access: Arc<Mutex<HashMap<String, u64>>>,
    known_entries: Mutex<HashMap<String, Entry>>,
    evict_lock: tokio::sync::Mutex<()>,
    writes_since_evict: AtomicUsize,
}

impl FilmWorkCache {
    pub fn new(dir: PathBuf, max_bytes: u64, decode_sem: Arc<Semaphore>) -> Arc<Self> {
        let local_thumb_conc = std::env::var("DRIVEHUB_THUMB_CONCURRENCY")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(4)
            .clamp(1, 16);
        Arc::new(Self {
            dir: Mutex::new(dir),
            max_bytes: AtomicU64::new(max_bytes),
            decode_sem,
            encode_sem: Arc::new(Semaphore::new(1)),
            local_thumb_sem: Arc::new(Semaphore::new(local_thumb_conc)),
            work_in_flight: Arc::new(Mutex::new(HashMap::new())),
            thumb_in_flight: Arc::new(Mutex::new(HashMap::new())),
            next_job_id: AtomicU64::new(1),
            pinned: Arc::new(Mutex::new(HashMap::new())),
            access_seq: AtomicU64::new(1),
            last_access: Arc::new(Mutex::new(HashMap::new())),
            known_entries: Mutex::new(HashMap::new()),
            evict_lock: tokio::sync::Mutex::new(()),
            writes_since_evict: AtomicUsize::new(0),
        })
    }

    /// Remembers the last observed file metadata for `real_path` so already-cached thumbnails can
    /// still be served during upstream 115 cooldown even when VFS list cache has expired.
    pub fn remember_entry(&self, real_path: &str, entry: &Entry) {
        let mut g = self.known_entries.lock().unwrap();
        if g.len() >= 4096 && !g.contains_key(real_path) {
            g.clear();
        }
        g.insert(real_path.to_string(), entry.clone());
    }

    pub fn known_entry(&self, real_path: &str) -> Option<Entry> {
        self.known_entries.lock().unwrap().get(real_path).cloned()
    }

    pub fn reconfigure(&self, dir: PathBuf, max_bytes: u64) {
        *self.dir.lock().unwrap() = dir;
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.dir.lock().unwrap().clone()
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes.load(Ordering::Relaxed)
    }

    /// Deterministic cache key incorporating algorithm version, normalized real path, size, and mtime.
    pub fn work_hash(real_path: &str, size: u64, modified_unix: Option<i64>) -> String {
        let norm = format!("/{}", real_path.trim_start_matches('/'));
        let m = modified_unix.unwrap_or(0);
        sha256_hex(&format!("{WORK_IMAGE_CACHE_VERSION}:{norm}|{size}|{m}"))
    }

    pub fn work_path(&self, hash: &str) -> PathBuf {
        let prefix = &hash[..2];
        self.cache_dir().join(prefix).join(format!("{hash}.webp"))
    }

    pub fn meta_path(&self, hash: &str) -> PathBuf {
        let prefix = &hash[..2];
        self.cache_dir()
            .join(prefix)
            .join(format!("{hash}.meta.json"))
    }

    /// Private film-only preview thumbnail path for remote provider thumbnails whose long edge
    /// is `< 480px`. Keeping them separate ensures low-res provider previews never pollute the
    /// shared public gallery 480px cache.
    pub fn preview_thumb_path(&self, sm_hash: &str) -> PathBuf {
        let prefix = &sm_hash[..2];
        self.cache_dir()
            .join("preview_thumbs")
            .join(prefix)
            .join(format!("{sm_hash}.webp"))
    }

    pub async fn read_preview_thumb(&self, sm_hash: &str) -> Option<Vec<u8>> {
        let p = self.preview_thumb_path(sm_hash);
        tokio::fs::read(&p).await.ok().filter(|b| !b.is_empty())
    }

    pub async fn write_preview_thumb(&self, sm_hash: &str, bytes: &[u8]) {
        let dst = self.preview_thumb_path(sm_hash);
        if let Some(parent) = dst.parent() {
            if tokio::fs::create_dir_all(parent).await.is_err() {
                return;
            }
        }
        let tmp = dst.with_extension(format!("webp.tmp.{:08x}", rand::random::<u32>()));
        if tokio::fs::write(&tmp, bytes).await.is_ok()
            && tokio::fs::rename(&tmp, &dst).await.is_err()
        {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
    }

    pub async fn remove_preview_thumb(&self, sm_hash: &str) {
        let _ = tokio::fs::remove_file(self.preview_thumb_path(sm_hash)).await;
    }

    /// Encodes a remote provider thumbnail to `<= 480px` WebP and stores it safely:
    /// - Only writes to the shared gallery 480px cache (`st.gallery`) when the decoded provider
    ///   thumbnail's long edge is `>= 480px` (or `>= orig_long_edge` if known and `< 480px`).
    /// - Smaller provider thumbnails (`< 480px`) are stored ONLY in film's private
    ///   `preview_thumbs/` cache so public galleries never receive blurry thumbnails.
    ///
    /// Returns `Some((webp_bytes, raw_w, raw_h, wrote_shared_gallery))`.
    pub async fn save_remote_preview_sm(
        &self,
        st: &AppState,
        sm_hash: &str,
        raw_thumb: Vec<u8>,
        known_orig_long_edge: Option<u32>,
    ) -> Option<(Vec<u8>, u32, u32, bool)> {
        let (sm_bytes, raw_w, raw_h) =
            tokio::task::spawn_blocking(move || derive_sm_webp_with_dims(&raw_thumb))
                .await
                .ok()?
                .ok()?;
        let long_edge = raw_w.max(raw_h);
        let qualifies_for_shared = long_edge >= ThumbSize::Sm.max_edge()
            || known_orig_long_edge.is_some_and(|orig| orig > 0 && long_edge >= orig);
        if qualifies_for_shared {
            let _ = st.gallery.write_cache(sm_hash, &sm_bytes).await;
            self.remove_preview_thumb(sm_hash).await;
        } else {
            self.write_preview_thumb(sm_hash, &sm_bytes).await;
        }
        Some((sm_bytes, raw_w, raw_h, qualifies_for_shared))
    }

    /// Pins `hash` so LRU eviction will not delete this working image while the guard is held.
    pub fn pin(&self, hash: &str) -> WorkPinGuard {
        let mut g = self.pinned.lock().unwrap();
        *g.entry(hash.to_string()).or_insert(0) += 1;
        WorkPinGuard {
            pinned: Arc::clone(&self.pinned),
            hash: hash.to_string(),
        }
    }

    fn note_access(&self, hash: &str) {
        let seq = self.access_seq.fetch_add(1, Ordering::Relaxed);
        self.last_access
            .lock()
            .unwrap()
            .insert(hash.to_string(), seq);
    }

    /// Cleans up stale interrupted `*.tmp.*` files on startup.
    pub fn sweep_stale_tmp(&self) {
        let root = self.cache_dir();
        if !root.exists() {
            return;
        }
        let Ok(rd) = std::fs::read_dir(&root) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Ok(sub) = std::fs::read_dir(&p) {
                    for f in sub.flatten() {
                        let fp = f.path();
                        if fp
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.contains(".tmp."))
                        {
                            let _ = std::fs::remove_file(fp);
                        }
                    }
                }
            }
        }
    }

    /// Reads cached working image bytes if present on disk and refreshes its LRU timestamp.
    pub async fn read_cached_work(&self, hash: &str) -> Option<Vec<u8>> {
        let p = self.work_path(hash);
        let bytes = tokio::fs::read(&p).await.ok()?;
        self.touch_lru_and_mtime(hash, &p).await;
        Some(bytes)
    }

    /// Checks if the working image exists on disk and refreshes its LRU timestamp (both in-memory
    /// monotonic sequence and on-disk mtime) WITHOUT reading the entire file into RAM.
    pub async fn touch_cached_work(&self, hash: &str) -> bool {
        let p = self.work_path(hash);
        match tokio::fs::metadata(&p).await {
            Ok(m) if m.is_file() && m.len() > 0 => {
                self.touch_lru_and_mtime(hash, &p).await;
                true
            }
            _ => false,
        }
    }

    async fn touch_lru_and_mtime(&self, hash: &str, p: &Path) {
        self.note_access(hash);
        let small_budget = self.max_bytes() <= 256 * 1024 * 1024;
        let p_touch = p.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(meta) = std::fs::metadata(&p_touch) {
                let stale = small_budget
                    || meta
                        .modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_none_or(|d| d > Duration::from_secs(30));
                if stale {
                    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&p_touch) {
                        let _ = f.set_modified(SystemTime::now());
                    }
                }
            }
        })
        .await;
    }

    /// Returns true if the working image file exists on disk (side-effect-free inspection).
    pub async fn has_cached_work(&self, hash: &str) -> bool {
        tokio::fs::try_exists(self.work_path(hash))
            .await
            .unwrap_or(false)
    }

    /// Reads the companion metadata sidecar `<hash>.meta.json` if present.
    pub async fn read_meta(&self, hash: &str) -> Option<WorkImageMeta> {
        let raw = tokio::fs::read(self.meta_path(hash)).await.ok()?;
        serde_json::from_slice(&raw).ok()
    }

    /// Atomically writes `<hash>.meta.json`.
    pub async fn write_meta(&self, hash: &str, meta: &WorkImageMeta) -> std::io::Result<()> {
        let dst = self.meta_path(hash);
        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let data = serde_json::to_vec(meta).map_err(std::io::Error::other)?;
        let tmp = dst.with_extension(format!("json.tmp.{:08x}", rand::random::<u32>()));
        tokio::fs::write(&tmp, &data).await?;
        if let Err(e) = tokio::fs::rename(&tmp, &dst).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
        Ok(())
    }

    /// Atomically writes `<hash>.webp` (and optional metadata sidecar) and triggers LRU eviction.
    pub async fn write_work_image(
        &self,
        hash: &str,
        data: &[u8],
        meta: Option<&WorkImageMeta>,
    ) -> std::io::Result<()> {
        let dst = self.work_path(hash);
        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = dst.with_extension(format!("webp.tmp.{:08x}", rand::random::<u32>()));
        tokio::fs::write(&tmp, data).await?;
        if let Err(e) = tokio::fs::rename(&tmp, &dst).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
        if let Some(m) = meta {
            let _ = self.write_meta(hash, m).await;
        }
        self.note_access(hash);

        let max_b = self.max_bytes();
        let count = self.writes_since_evict.fetch_add(1, Ordering::Relaxed) + 1;
        if max_b > 0 && (max_b <= 32 * 1024 * 1024 || count.is_multiple_of(4)) {
            let _ = self.evict_if_needed(Some(hash)).await;
        }
        Ok(())
    }

    /// Evicts least-recently-used working images when total size exceeds `max_bytes`,
    /// strictly skipping any hash currently pinned by an active render job or `keep_hash`.
    pub async fn evict_if_needed(&self, keep_hash: Option<&str>) -> std::io::Result<usize> {
        let max_bytes = self.max_bytes();
        if max_bytes == 0 {
            return Ok(0);
        }
        let _guard = self.evict_lock.lock().await;
        let dir = self.cache_dir();
        let pinned_snapshot: HashSet<String> = {
            let g = self.pinned.lock().unwrap();
            g.keys().cloned().collect()
        };
        let access_snapshot: HashMap<String, u64> = self.last_access.lock().unwrap().clone();
        let keep_owned = keep_hash.map(String::from);

        let removed_hashes = tokio::task::spawn_blocking(move || {
            evict_work_lru_sync(
                &dir,
                max_bytes,
                keep_owned.as_deref(),
                &pinned_snapshot,
                &access_snapshot,
            )
        })
        .await
        .map_err(std::io::Error::other)??;

        let count = removed_hashes.len();
        if count > 0 {
            let mut g = self.last_access.lock().unwrap();
            for h in removed_hashes {
                g.remove(&h);
            }
        }
        Ok(count)
    }

    fn abandon_if_no_waiters_with_early<V>(
        map: &Arc<Mutex<HashMap<String, InFlightSlot<V>>>>,
        key: &str,
        job_id: u64,
        tx: &watch::Sender<Option<V>>,
        early_sm_tx: Option<&tokio::sync::oneshot::Sender<ApiResult<Vec<u8>>>>,
    ) -> bool {
        let mut g = map.lock().unwrap();
        let in_map = g.get(key).is_some_and(|e| e.id == job_id);
        let external_waiters = tx.receiver_count().saturating_sub(usize::from(in_map));
        let early_alive = early_sm_tx.is_some_and(|stx| !stx.is_closed());
        if external_waiters == 0 && !early_alive {
            if in_map {
                g.remove(key);
            }
            true
        } else {
            false
        }
    }

    fn abandon_if_no_waiters<V>(
        map: &Arc<Mutex<HashMap<String, InFlightSlot<V>>>>,
        key: &str,
        job_id: u64,
        tx: &watch::Sender<Option<V>>,
    ) -> bool {
        Self::abandon_if_no_waiters_with_early(map, key, job_id, tx, None)
    }

    async fn wait_cancellable_with_early<T, V, F>(
        map: &Arc<Mutex<HashMap<String, InFlightSlot<V>>>>,
        key: &str,
        job_id: u64,
        tx: &watch::Sender<Option<V>>,
        waiter_dropped: &Notify,
        early_sm_tx: Option<&tokio::sync::oneshot::Sender<ApiResult<Vec<u8>>>>,
        fut: F,
    ) -> Option<T>
    where
        F: std::future::Future<Output = T>,
    {
        tokio::pin!(fut);
        loop {
            let notified = waiter_dropped.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if Self::abandon_if_no_waiters_with_early(map, key, job_id, tx, early_sm_tx) {
                return None;
            }

            tokio::select! {
                biased;
                res = &mut fut => return Some(res),
                _ = &mut notified => {}
            }
        }
    }

    async fn wait_cancellable<T, V, F>(
        map: &Arc<Mutex<HashMap<String, InFlightSlot<V>>>>,
        key: &str,
        job_id: u64,
        tx: &watch::Sender<Option<V>>,
        waiter_dropped: &Notify,
        fut: F,
    ) -> Option<T>
    where
        F: std::future::Future<Output = T>,
    {
        Self::wait_cancellable_with_early(map, key, job_id, tx, waiter_dropped, None, fut).await
    }

    /// Peeks at most the first 64 KiB of the original file to extract EXIF wall-clock timestamp
    /// and camera metadata, caching the result in `<work_hash>.meta.json` so subsequent calls
    /// perform 0 upstream reads. Enforces 115 pacing (`acquire_cover_slot`) and stops immediately
    /// on cooldown or `RateLimited`.
    pub async fn peek_exif_header(
        &self,
        real_path: &str,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
    ) -> ApiResult<(Option<i64>, ExtractedMeta)> {
        let hash = Self::work_hash(real_path, entry.size, entry.modified_unix);
        if let Some(meta) = self.read_meta(&hash).await {
            if meta.exif_checked {
                return Ok((meta.exif_wall_clock_ts, ExtractedMeta::default()));
            }
        }

        if mount.runtime.is_in_cooldown() {
            return Err(cooldown_rate_limit_error(mount));
        }

        let _pacing_permit = if is_p115_kind(&mount.cfg.kind) {
            Some(
                mount
                    .runtime
                    .acquire_cover_slot()
                    .await
                    .map_err(ApiError::from)?,
            )
        } else {
            None
        };

        let mut stream = match with_op_kind(
            OpKind::Background,
            mount.driver.read(
                driver_rel,
                Some(ByteRange {
                    start: 0,
                    end: Some(65_536),
                }),
            ),
        )
        .await
        {
            Ok(s) => s,
            Err(e @ StorageError::RateLimited { .. }) => return Err(ApiError::from(e)),
            Err(other) => {
                // Non-rate-limit read failures degrade to "no EXIF taken_at" without marking
                // `exif_checked = true`, so preview-backed flows still succeed and retry later.
                tracing::debug!(
                    path = %real_path,
                    error = %other,
                    "peek_exif_header ignored non-rate-limit read error"
                );
                return Ok((None, ExtractedMeta::default()));
            }
        };

        let mut buf = Vec::with_capacity(16 * 1024);
        let mut read_err = false;
        while let Some(chunk_res) = stream.next().await {
            match chunk_res {
                Ok(chunk) => {
                    let take = (65_536usize.saturating_sub(buf.len())).min(chunk.len());
                    buf.extend_from_slice(&chunk[..take]);
                    if buf.len() >= 65_536 {
                        break;
                    }
                }
                Err(other) => {
                    tracing::debug!(
                        path = %real_path,
                        error = %other,
                        "peek_exif_header stream interrupted by non-rate-limit error"
                    );
                    read_err = true;
                    break;
                }
            }
        }

        let wall_ts = parse_exif_wall_clock_ts(&buf);
        let (_, extracted) = parse_exif_and_orientation(&buf);

        if !read_err {
            // Merge with any existing sidecar (preserving orig_w/orig_h if present).
            let mut sidecar = self.read_meta(&hash).await.unwrap_or_default();
            sidecar.exif_wall_clock_ts = wall_ts;
            sidecar.exif_checked = true;
            let _ = self.write_meta(&hash, &sidecar).await;
        }

        Ok((wall_ts, extracted))
    }

    /// Local-disk fast path: reads a local `fs` photo and generates ONLY the 480px `sm` WebP
    /// thumbnail + EXIF metadata sidecar + `photo_meta` (NO 2560px working image!).
    /// Used by local picker (`/api/films/thumb`), local private indexing, and local Phase-1
    /// candidate analysis so unselected local photos never pay 2560px WebP encode cost.
    /// Large files (`>= 12 MiB`, e.g. 48MP) serialize through `decode_sem(1)` to cap peak RSS,
    /// while normal photos use `local_thumb_sem` (default 4, matching `GalleryEngine`).
    #[allow(clippy::too_many_arguments)]
    pub async fn ensure_local_sm_only(
        &self,
        st: &AppState,
        real_path: &str,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        max_photo_bytes: u64,
    ) -> ApiResult<(Vec<u8>, WorkImageMeta)> {
        let work_hash = Self::work_hash(real_path, entry.size, entry.modified_unix);
        let sm_hash =
            GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Sm);

        if let Some(cached_sm) = st.gallery.read_cached(&sm_hash).await {
            let sidecar = self.read_meta(&work_hash).await.unwrap_or_default();
            if sidecar.exif_checked && sidecar.orig_w > 0 && sidecar.orig_h > 0 {
                return Ok((cached_sm, sidecar));
            }
        }

        if entry.size > max_photo_bytes {
            return Err(ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "单张照片超过大小限制（{} MiB）",
                    max_photo_bytes / (1024 * 1024)
                ),
            )
            .with_code("photo_too_large"));
        }

        let large_original = entry.size >= 12 * 1024 * 1024;
        let _decode_permit = if large_original {
            Some(self.decode_sem.acquire().await.map_err(|_| {
                ApiError(StatusCode::INTERNAL_SERVER_ERROR, "解码队列不可用".into())
            })?)
        } else {
            None
        };
        let _thumb_permit = if !large_original {
            Some(self.local_thumb_sem.acquire().await.map_err(|_| {
                ApiError(StatusCode::INTERNAL_SERVER_ERROR, "缩略图队列不可用".into())
            })?)
        } else {
            None
        };

        let mut stream = with_op_kind(OpKind::Background, mount.driver.read(driver_rel, None))
            .await
            .map_err(ApiError::from)?;
        let limit = max_photo_bytes as usize;
        let mut raw = Vec::with_capacity((entry.size as usize).min(limit));
        while let Some(chunk_res) = stream.try_next().await.transpose() {
            match chunk_res {
                Ok(chunk) => {
                    if raw.len().saturating_add(chunk.len()) > limit {
                        return Err(ApiError(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "照片体积超出单张限制".into(),
                        )
                        .with_code("photo_too_large"));
                    }
                    raw.extend_from_slice(&chunk);
                }
                Err(e) => {
                    return Err(ApiError(
                        StatusCode::BAD_GATEWAY,
                        format!("读取照片内容中断：{e}"),
                    ));
                }
            }
        }

        let (sm_webp, work_meta, extracted_meta) =
            tokio::task::spawn_blocking(move || decode_and_encode_sm_only(raw))
                .await
                .map_err(|e| {
                    ApiError(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("图片缩略图线程异常: {e}"),
                    )
                })??;

        let _ = st.gallery.write_cache(&sm_hash, &sm_webp).await;
        self.remove_preview_thumb(&sm_hash).await;
        let _ = self.write_meta(&work_hash, &work_meta).await;
        let _ = upsert_extracted_meta(&st.db, real_path, entry, &extracted_meta).await;

        Ok((sm_webp, work_meta))
    }

    /// Reads the original photo ONCE (deduplicated across concurrent callers via single-flight,
    /// paced on 115, decoded 1-at-a-time under `decode_sem`), generates BOTH:
    /// - working image (`<= 2560px`, WebP q=85, EXIF oriented) + `<hash>.meta.json`
    /// - 480px `sm` WebP thumbnail in `st.gallery` cache + `photo_meta` upsert
    ///
    /// If `cancellable` is true and all awaiting callers drop while queued (before upstream read
    /// begins), aborts cleanly without touching upstream or consuming 115 pacing.
    #[allow(clippy::too_many_arguments)]
    pub async fn ensure_work_from_original(
        self: &Arc<Self>,
        st: &AppState,
        real_path: &str,
        mount: Arc<Mount>,
        driver_rel: &str,
        entry: &Entry,
        max_photo_bytes: u64,
    ) -> ApiResult<WorkImageBundle> {
        self.ensure_work_internal(
            st,
            real_path,
            mount,
            driver_rel,
            entry,
            max_photo_bytes,
            None,
        )
        .await
    }

    /// Remote-without-thumbnail fast-return variant for `/api/films/thumb`:
    /// Reads the remote original ONCE (under `work_in_flight` so concurrent or subsequent
    /// `ensure_work_from_original` calls never re-read the original!), immediately returns the
    /// 480px `sm` WebP as soon as decode finishes, and completes 2560px working-image encoding
    /// asynchronously in the background.
    #[allow(clippy::too_many_arguments)]
    async fn ensure_remote_sm_with_bg_work(
        self: &Arc<Self>,
        st: &AppState,
        real_path: &str,
        mount: Arc<Mount>,
        driver_rel: &str,
        entry: &Entry,
        max_photo_bytes: u64,
    ) -> ApiResult<Vec<u8>> {
        let sm_hash =
            GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Sm);
        let work_hash = Self::work_hash(real_path, entry.size, entry.modified_unix);

        if let Some(sm) = st.gallery.read_cached(&sm_hash).await {
            return Ok(sm);
        }
        if let Some(work_bytes) = self.read_cached_work(&work_hash).await {
            let sm = tokio::task::spawn_blocking(move || derive_sm_webp(&work_bytes))
                .await
                .map_err(|e| {
                    ApiError(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("sm thumb worker panicked: {e}"),
                    )
                })??;
            let _ = st.gallery.write_cache(&sm_hash, &sm).await;
            self.remove_preview_thumb(&sm_hash).await;
            return Ok(sm);
        }
        if mount.runtime.is_in_cooldown() {
            return Err(cooldown_rate_limit_error(&mount));
        }

        struct EarlySmWaiter {
            rx: Option<tokio::sync::oneshot::Receiver<ApiResult<Vec<u8>>>>,
            notify: Arc<Notify>,
        }
        impl Drop for EarlySmWaiter {
            fn drop(&mut self) {
                // Drop `oneshot::Receiver` FIRST so `early_sm_tx.is_closed()` is already true
                // before `notify_waiters()` wakes the queued background task.
                let _ = self.rx.take();
                self.notify.notify_waiters();
            }
        }

        let (sm_tx, sm_rx) = tokio::sync::oneshot::channel::<ApiResult<Vec<u8>>>();
        let started_waiter = {
            let mut map = self.work_in_flight.lock().unwrap();
            if map.contains_key(&work_hash) {
                None
            } else {
                let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = watch::channel(None);
                let waiter_dropped = Arc::new(Notify::new());
                map.insert(
                    work_hash.clone(),
                    InFlightSlot {
                        id: job_id,
                        rx,
                        waiter_dropped: Arc::clone(&waiter_dropped),
                    },
                );
                let guard = InFlightSlotGuard {
                    map: Arc::clone(&self.work_in_flight),
                    key: work_hash.clone(),
                    id: job_id,
                };
                let me = Arc::clone(self);
                let st_bg = st.clone();
                let real_bg = real_path.to_string();
                let mount_bg = Arc::clone(&mount);
                let rel_bg = driver_rel.to_string();
                let entry_bg = entry.clone();
                let wh_bg = work_hash.clone();
                let smh_bg = sm_hash.clone();
                let notify_bg = Arc::clone(&waiter_dropped);

                tokio::spawn(async move {
                    let _guard = guard;
                    // Notice: NO extra watch receiver is held here, so while queued before
                    // upstream read begins, dropping `EarlySmWaiter` (when no other caller awaits
                    // `work_in_flight`) immediately cancels the queued 115 read! Once upstream
                    // read starts, `generate_work_single` always finishes the background 2560px
                    // working-image encode even after `sm_tx` returns early.
                    match me
                        .generate_work_single(
                            &st_bg,
                            &real_bg,
                            &mount_bg,
                            &rel_bg,
                            &entry_bg,
                            &wh_bg,
                            &smh_bg,
                            max_photo_bytes,
                            job_id,
                            &tx,
                            &notify_bg,
                            Some(sm_tx),
                        )
                        .await
                    {
                        Some(Ok(bundle)) => {
                            let _ = tx.send(Some(Ok(bundle)));
                        }
                        Some(Err(err)) => {
                            let _ = tx.send(Some(Err(SharedErr::from_api(err))));
                        }
                        None => {}
                    }
                });
                Some(EarlySmWaiter {
                    rx: Some(sm_rx),
                    notify: waiter_dropped,
                })
            }
        };

        if let Some(mut sm_waiter) = started_waiter {
            let rx = sm_waiter.rx.as_mut().unwrap();
            match rx.await {
                Ok(res) => return res,
                Err(_) => {
                    if let Some(sm) = st.gallery.read_cached(&sm_hash).await {
                        return Ok(sm);
                    }
                    return Err(ApiError(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "缩略图读取已取消，请稍后重试".into(),
                    ));
                }
            }
        }

        // Another caller already started `work_in_flight` for this exact photo: await it!
        let bundle = self
            .ensure_work_from_original(st, real_path, mount, driver_rel, entry, max_photo_bytes)
            .await?;
        Ok(bundle.sm_bytes)
    }

    #[allow(clippy::too_many_arguments)]
    async fn ensure_work_internal(
        self: &Arc<Self>,
        st: &AppState,
        real_path: &str,
        mount: Arc<Mount>,
        driver_rel: &str,
        entry: &Entry,
        max_photo_bytes: u64,
        early_sm_tx: Option<tokio::sync::oneshot::Sender<ApiResult<Vec<u8>>>>,
    ) -> ApiResult<WorkImageBundle> {
        let work_hash = Self::work_hash(real_path, entry.size, entry.modified_unix);
        let sm_hash =
            GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Sm);

        // Fast path: disk cache hit (zero upstream calls even during mount cooldown).
        if let Some(work_bytes) = self.read_cached_work(&work_hash).await {
            let meta = self.read_meta(&work_hash).await.unwrap_or_default();
            let sm_bytes = match st.gallery.read_cached(&sm_hash).await {
                Some(b) => b,
                None => {
                    let wb = work_bytes.clone();
                    let sm = tokio::task::spawn_blocking(move || derive_sm_webp(&wb))
                        .await
                        .map_err(|e| {
                            ApiError(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                format!("sm thumb worker panicked: {e}"),
                            )
                        })??;
                    let _ = st.gallery.write_cache(&sm_hash, &sm).await;
                    sm
                }
            };
            return Ok(WorkImageBundle {
                work_hash,
                work_bytes,
                sm_bytes,
                meta,
            });
        }

        // Fast-fail during mount cooldown before taking any queue slot.
        if mount.runtime.is_in_cooldown() {
            return Err(cooldown_rate_limit_error(&mount));
        }

        // Single-flight deduplication across concurrent callers for the exact same photo version.
        let mut waiter = {
            let mut map = self.work_in_flight.lock().unwrap();
            if let Some(existing) = map.get(&work_hash) {
                WaiterDropGuard {
                    rx: Some(existing.rx.clone()),
                    notify: Arc::clone(&existing.waiter_dropped),
                }
            } else {
                let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = watch::channel(None);
                let waiter_dropped = Arc::new(Notify::new());
                map.insert(
                    work_hash.clone(),
                    InFlightSlot {
                        id: job_id,
                        rx: rx.clone(),
                        waiter_dropped: Arc::clone(&waiter_dropped),
                    },
                );
                let guard = InFlightSlotGuard {
                    map: Arc::clone(&self.work_in_flight),
                    key: work_hash.clone(),
                    id: job_id,
                };

                let me = Arc::clone(self);
                let st_bg = st.clone();
                let real_bg = real_path.to_string();
                let mount_bg = Arc::clone(&mount);
                let rel_bg = driver_rel.to_string();
                let entry_bg = entry.clone();
                let wh_bg = work_hash.clone();
                let smh_bg = sm_hash.clone();
                let notify_bg = Arc::clone(&waiter_dropped);

                tokio::spawn(async move {
                    let _guard = guard;
                    match me
                        .generate_work_single(
                            &st_bg,
                            &real_bg,
                            &mount_bg,
                            &rel_bg,
                            &entry_bg,
                            &wh_bg,
                            &smh_bg,
                            max_photo_bytes,
                            job_id,
                            &tx,
                            &notify_bg,
                            early_sm_tx,
                        )
                        .await
                    {
                        Some(Ok(bundle)) => {
                            let _ = tx.send(Some(Ok(bundle)));
                        }
                        Some(Err(err)) => {
                            let _ = tx.send(Some(Err(SharedErr::from_api(err))));
                        }
                        None => {
                            // Abandoned with zero remaining waiters before upstream read began.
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
                return res.map_err(SharedErr::into_api);
            }
            if rx.changed().await.is_err() {
                if let Some(work_bytes) = self.read_cached_work(&work_hash).await {
                    let meta = self.read_meta(&work_hash).await.unwrap_or_default();
                    let sm_bytes = st
                        .gallery
                        .read_cached(&sm_hash)
                        .await
                        .unwrap_or_else(|| work_bytes.clone());
                    return Ok(WorkImageBundle {
                        work_hash,
                        work_bytes,
                        sm_bytes,
                        meta,
                    });
                }
                return Err(ApiError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "照片读取已取消，请稍后重试".into(),
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn generate_work_single(
        &self,
        st: &AppState,
        real_path: &str,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        work_hash: &str,
        sm_hash: &str,
        max_photo_bytes: u64,
        job_id: u64,
        tx: &watch::Sender<Option<WorkInFlightVal>>,
        waiter_dropped: &Notify,
        mut early_sm_tx: Option<tokio::sync::oneshot::Sender<ApiResult<Vec<u8>>>>,
    ) -> Option<ApiResult<WorkImageBundle>> {
        fn send_early_err(
            early_sm_tx: &mut Option<tokio::sync::oneshot::Sender<ApiResult<Vec<u8>>>>,
            err: ApiError,
        ) -> Option<ApiResult<WorkImageBundle>> {
            if let Some(stx) = early_sm_tx.take() {
                let _ = stx.send(Err(err.clone()));
            }
            Some(Err(err))
        }

        // Re-check disk cache first.
        if let Some(work_bytes) = self.read_cached_work(work_hash).await {
            let meta = self.read_meta(work_hash).await.unwrap_or_default();
            let sm_bytes = match st.gallery.read_cached(sm_hash).await {
                Some(b) => b,
                None => {
                    let wb = work_bytes.clone();
                    match tokio::task::spawn_blocking(move || derive_sm_webp(&wb)).await {
                        Ok(Ok(sm)) => {
                            let _ = st.gallery.write_cache(sm_hash, &sm).await;
                            self.remove_preview_thumb(sm_hash).await;
                            sm
                        }
                        Ok(Err(e)) => return send_early_err(&mut early_sm_tx, e),
                        Err(e) => {
                            return send_early_err(
                                &mut early_sm_tx,
                                ApiError(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    format!("sm thumb worker panicked: {e}"),
                                ),
                            );
                        }
                    }
                }
            };
            if let Some(stx) = early_sm_tx.take() {
                let _ = stx.send(Ok(sm_bytes.clone()));
            }
            return Some(Ok(WorkImageBundle {
                work_hash: work_hash.to_string(),
                work_bytes,
                sm_bytes,
                meta,
            }));
        }

        if entry.size > max_photo_bytes {
            return send_early_err(
                &mut early_sm_tx,
                ApiError(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!(
                        "单张照片超过大小限制（{} MiB）",
                        max_photo_bytes / (1024 * 1024)
                    ),
                )
                .with_code("photo_too_large"),
            );
        }

        if Self::abandon_if_no_waiters_with_early(
            &self.work_in_flight,
            work_hash,
            job_id,
            tx,
            early_sm_tx.as_ref(),
        ) {
            return None;
        }

        // Enforce 115 concurrency & pacing (cancellable while queued for BOTH regular callers and
        // early-sm thumb callers before upstream read begins!).
        let _mount_permit = if is_p115_kind(&mount.cfg.kind) {
            let permit = match Self::wait_cancellable_with_early(
                &self.work_in_flight,
                work_hash,
                job_id,
                tx,
                waiter_dropped,
                early_sm_tx.as_ref(),
                mount.runtime.acquire_cover_permit(),
            )
            .await?
            {
                Ok(p) => p,
                Err(e) => return send_early_err(&mut early_sm_tx, ApiError::from(e)),
            };

            loop {
                if Self::abandon_if_no_waiters_with_early(
                    &self.work_in_flight,
                    work_hash,
                    job_id,
                    tx,
                    early_sm_tx.as_ref(),
                ) {
                    return None;
                }
                let wait = match mount.runtime.cover_pacing_wait().await {
                    Ok(w) => w,
                    Err(e) => return send_early_err(&mut early_sm_tx, ApiError::from(e)),
                };
                if !wait.is_zero() {
                    Self::wait_cancellable_with_early(
                        &self.work_in_flight,
                        work_hash,
                        job_id,
                        tx,
                        waiter_dropped,
                        early_sm_tx.as_ref(),
                        tokio::time::sleep(wait),
                    )
                    .await?;
                    continue;
                }
                if Self::abandon_if_no_waiters_with_early(
                    &self.work_in_flight,
                    work_hash,
                    job_id,
                    tx,
                    early_sm_tx.as_ref(),
                ) {
                    return None;
                }
                match mount.runtime.try_commit_cover_start().await {
                    Ok(None) => break,
                    Ok(Some(more)) => {
                        Self::wait_cancellable_with_early(
                            &self.work_in_flight,
                            work_hash,
                            job_id,
                            tx,
                            waiter_dropped,
                            early_sm_tx.as_ref(),
                            tokio::time::sleep(more),
                        )
                        .await?;
                    }
                    Err(e) => return send_early_err(&mut early_sm_tx, ApiError::from(e)),
                }
            }
            Some(permit)
        } else {
            if mount.runtime.is_in_cooldown() {
                return send_early_err(&mut early_sm_tx, cooldown_rate_limit_error(mount));
            }
            None
        };

        if Self::abandon_if_no_waiters_with_early(
            &self.work_in_flight,
            work_hash,
            job_id,
            tx,
            early_sm_tx.as_ref(),
        ) {
            return None;
        }

        // For very large originals (>= 12 MiB, e.g. 48MP photos), acquire `decode_sem` BEFORE
        // buffering raw bytes so concurrent tasks never stack multiple 20+ MiB raw files +
        // 144 MiB decoded bitmaps simultaneously in RAM.
        let large_original = entry.size >= 12 * 1024 * 1024;
        let mut decode_permit = if large_original {
            match Self::wait_cancellable_with_early(
                &self.work_in_flight,
                work_hash,
                job_id,
                tx,
                waiter_dropped,
                early_sm_tx.as_ref(),
                self.decode_sem.acquire(),
            )
            .await?
            {
                Ok(p) => Some(p),
                Err(_) => {
                    return send_early_err(
                        &mut early_sm_tx,
                        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "解码队列不可用".into()),
                    );
                }
            }
        } else {
            None
        };

        if Self::abandon_if_no_waiters_with_early(
            &self.work_in_flight,
            work_hash,
            job_id,
            tx,
            early_sm_tx.as_ref(),
        ) {
            return None;
        }

        // Point of no return: upstream read starts now; even if the thumb caller returns early
        // via `early_sm_tx`, the background 2560px working-image encode completes cleanly!
        let mut stream =
            match with_op_kind(OpKind::Background, mount.driver.read(driver_rel, None)).await {
                Ok(s) => s,
                Err(e) => return send_early_err(&mut early_sm_tx, ApiError::from(e)),
            };
        let limit = max_photo_bytes as usize;
        let init_cap = (entry.size as usize).min(limit);
        let mut raw = Vec::with_capacity(init_cap);
        while let Some(chunk_res) = stream.try_next().await.transpose() {
            match chunk_res {
                Ok(chunk) => {
                    if raw.len().saturating_add(chunk.len()) > limit {
                        return send_early_err(
                            &mut early_sm_tx,
                            ApiError(StatusCode::PAYLOAD_TOO_LARGE, "照片体积超出单张限制".into())
                                .with_code("photo_too_large"),
                        );
                    }
                    raw.extend_from_slice(&chunk);
                }
                Err(e) => {
                    return send_early_err(
                        &mut early_sm_tx,
                        ApiError(StatusCode::BAD_GATEWAY, format!("读取照片内容中断：{e}")),
                    );
                }
            }
        }
        // Release 115 mount permit as soon as upstream I/O completes.
        drop(_mount_permit);

        // Stage 1: Strict 1-at-a-time full-res decode -> immediately downscale to <=2560 and DROP
        // full-res buffer so 48MP photos never double RAM! Also build 480px `sm_webp` right away
        // (~5 ms) so remote-without-preview `/api/films/thumb` returns IMMEDIATELY while 2560px
        // WebP encoding completes in the background!
        if decode_permit.is_none() {
            decode_permit = match self.decode_sem.acquire().await {
                Ok(p) => Some(p),
                Err(_) => {
                    return send_early_err(
                        &mut early_sm_tx,
                        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "解码队列不可用".into()),
                    );
                }
            };
        }
        let decoded =
            match tokio::task::spawn_blocking(move || decode_and_downscale_work(raw)).await {
                Ok(Ok(d)) => d,
                Ok(Err(e)) => {
                    drop(decode_permit);
                    return send_early_err(&mut early_sm_tx, e);
                }
                Err(e) => {
                    drop(decode_permit);
                    return send_early_err(
                        &mut early_sm_tx,
                        ApiError(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("图片解码线程异常: {e}"),
                        ),
                    );
                }
            };
        drop(decode_permit);

        // Persist crisp 480px `sm` thumb immediately and wake any early thumb caller BEFORE
        // encoding the 2560px working image!
        let sm_webp = decoded.sm_webp.clone();
        if let Err(e) = st.gallery.write_cache(sm_hash, &sm_webp).await {
            tracing::warn!(path = %real_path, error = %e, "failed to write 480px sm thumb cache");
        } else {
            self.remove_preview_thumb(sm_hash).await;
        }
        if let Some(stx) = early_sm_tx.take() {
            let _ = stx.send(Ok(sm_webp.clone()));
        }

        // Stage 2: Encode 2560px work image (WebP q=85) under bounded `encode_sem`.
        let _encode_permit = match self.encode_sem.acquire().await {
            Ok(p) => p,
            Err(_) => {
                return Some(Err(ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "编码队列不可用".into(),
                )));
            }
        };
        let encoded = match tokio::task::spawn_blocking(move || encode_work_only(decoded)).await {
            Ok(Ok(e)) => e,
            Ok(Err(e)) => return Some(Err(e)),
            Err(e) => {
                return Some(Err(ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("图片编码线程异常: {e}"),
                )));
            }
        };
        drop(_encode_permit);

        // Persist working image + sidecar atomically, plus `photo_meta`.
        if let Err(e) = self
            .write_work_image(work_hash, &encoded.work_webp, Some(&encoded.work_meta))
            .await
        {
            tracing::warn!(path = %real_path, error = %e, "failed to write film work image cache");
            if e.raw_os_error() == Some(libc::ENOSPC) {
                return Some(Err(ApiError(
                    StatusCode::INSUFFICIENT_STORAGE,
                    "服务器磁盘空间已满，无法缓存工作图，请清理空间后重试".into(),
                )
                .with_code("disk_full")));
            }
        }
        if let Err(e) =
            upsert_extracted_meta(&st.db, real_path, entry, &encoded.extracted_meta).await
        {
            tracing::warn!(path = %real_path, error = %e, "failed to persist photo_meta");
        }

        Some(Ok(WorkImageBundle {
            work_hash: work_hash.to_string(),
            work_bytes: encoded.work_webp,
            sm_bytes: encoded.sm_webp,
            meta: encoded.work_meta,
        }))
    }

    /// Returns a 480px WebP thumbnail + ETag for `/api/films/thumb`:
    /// 1. Serves from disk caches (`sm` -> `work` -> `lg`) with 0 upstream reads even in cooldown.
    /// 2. On remote mounts, prefers `mount.driver.thumbnail()` so browsing a 200-photo directory
    ///    triggers 0 original-file reads.
    /// 3. On local mounts or remote mounts without thumbnails, delegates to
    ///    `ensure_work_from_original` so a single original read populates BOTH work image and 480
    ///    thumbnail (respecting 115 pacing, cooldown, and single-flight).
    /// 4. Cancellable while queued: if the caller disconnects before upstream starts, aborts
    ///    cleanly without touching upstream.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_or_create_film_thumb(
        self: &Arc<Self>,
        st: &AppState,
        real_path: &str,
        mount: Arc<Mount>,
        driver_rel: &str,
        entry: &Entry,
        max_photo_bytes: u64,
    ) -> ApiResult<(Vec<u8>, String)> {
        let sm_hash =
            GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Sm);
        let etag = GalleryEngine::etag_for(&sm_hash);

        // 1. Direct `sm` cache hit (works even during 115 cooldown).
        if let Some(bytes) = st.gallery.read_cached(&sm_hash).await {
            return Ok((bytes, etag));
        }

        // 2. Local `work` cache hit -> derive 480px `sm` locally (0 upstream reads).
        let work_hash = Self::work_hash(real_path, entry.size, entry.modified_unix);
        if let Some(work_bytes) = self.read_cached_work(&work_hash).await {
            let sm = tokio::task::spawn_blocking(move || derive_sm_webp(&work_bytes))
                .await
                .map_err(|e| {
                    ApiError(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("thumb worker panicked: {e}"),
                    )
                })??;
            let _ = st.gallery.write_cache(&sm_hash, &sm).await;
            return Ok((sm, etag));
        }

        // 3. Local gallery `lg` cache hit -> derive 480px `sm` locally (0 upstream reads).
        let lg_hash =
            GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Lg);
        if let Some(lg_bytes) = st.gallery.read_cached(&lg_hash).await {
            let sm = tokio::task::spawn_blocking(move || derive_sm_webp(&lg_bytes))
                .await
                .map_err(|e| {
                    ApiError(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("thumb worker panicked: {e}"),
                    )
                })??;
            let _ = st.gallery.write_cache(&sm_hash, &sm).await;
            self.remove_preview_thumb(&sm_hash).await;
            return Ok((sm, etag));
        }

        // 3b. Film-private `< 480px` preview thumb hit (0 upstream reads, works in cooldown,
        //     without polluting shared public gallery cache).
        if let Some(prev_bytes) = self.read_preview_thumb(&sm_hash).await {
            let prev_etag = GalleryEngine::etag_for(&format!("preview:{sm_hash}"));
            return Ok((prev_bytes, prev_etag));
        }

        // 4. Cooldown fast-fail before queuing.
        if mount.runtime.is_in_cooldown() {
            return Err(cooldown_rate_limit_error(&mount));
        }

        // 5. Cancellable single-flight per `sm_hash`.
        let mut waiter = {
            let mut map = self.thumb_in_flight.lock().unwrap();
            if let Some(existing) = map.get(&sm_hash) {
                WaiterDropGuard {
                    rx: Some(existing.rx.clone()),
                    notify: Arc::clone(&existing.waiter_dropped),
                }
            } else {
                let job_id = self.next_job_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = watch::channel(None);
                let waiter_dropped = Arc::new(Notify::new());
                map.insert(
                    sm_hash.clone(),
                    InFlightSlot {
                        id: job_id,
                        rx: rx.clone(),
                        waiter_dropped: Arc::clone(&waiter_dropped),
                    },
                );
                let guard = InFlightSlotGuard {
                    map: Arc::clone(&self.thumb_in_flight),
                    key: sm_hash.clone(),
                    id: job_id,
                };
                let me = Arc::clone(self);
                let st_bg = st.clone();
                let real_bg = real_path.to_string();
                let mount_bg = Arc::clone(&mount);
                let rel_bg = driver_rel.to_string();
                let entry_bg = entry.clone();
                let smh_bg = sm_hash.clone();
                let etag_bg = etag.clone();
                let notify_bg = Arc::clone(&waiter_dropped);

                tokio::spawn(async move {
                    let _guard = guard;
                    match me
                        .generate_film_thumb_single(
                            &st_bg,
                            &real_bg,
                            mount_bg,
                            &rel_bg,
                            &entry_bg,
                            &smh_bg,
                            &etag_bg,
                            max_photo_bytes,
                            job_id,
                            &tx,
                            &notify_bg,
                        )
                        .await
                    {
                        Some(Ok(ok)) => {
                            let _ = tx.send(Some(Ok(ok)));
                        }
                        Some(Err(err)) => {
                            let _ = tx.send(Some(Err(SharedErr::from_api(err))));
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
                return res.map_err(SharedErr::into_api);
            }
            if rx.changed().await.is_err() {
                if let Some(bytes) = st.gallery.read_cached(&sm_hash).await {
                    return Ok((bytes, etag));
                }
                return Err(ApiError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "缩略图请求已取消".into(),
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn generate_film_thumb_single(
        self: &Arc<Self>,
        st: &AppState,
        real_path: &str,
        mount: Arc<Mount>,
        driver_rel: &str,
        entry: &Entry,
        sm_hash: &str,
        etag: &str,
        max_photo_bytes: u64,
        job_id: u64,
        tx: &watch::Sender<Option<ThumbInFlightVal>>,
        waiter_dropped: &Notify,
    ) -> Option<ApiResult<(Vec<u8>, String)>> {
        if let Some(bytes) = st.gallery.read_cached(sm_hash).await {
            return Some(Ok((bytes, etag.to_string())));
        }

        if Self::abandon_if_no_waiters(&self.thumb_in_flight, sm_hash, job_id, tx) {
            return None;
        }

        // On remote mounts, ALWAYS prefer provider thumbnail so browsing 200-photo directories
        // triggers 0 full original downloads. Sub-480px previews stay in film's private cache so
        // they never pollute the shared public gallery cache.
        if mount.cfg.kind != "fs" {
            if mount.runtime.is_in_cooldown() {
                return Some(Err(cooldown_rate_limit_error(&mount)));
            }
            match with_op_kind(OpKind::Background, mount.driver.thumbnail(driver_rel)).await {
                Ok(Some(remote)) => {
                    if let Ok(raw_thumb) = fetch_trusted_thumbnail(&remote).await {
                        if let Some((sm, _tw, _th, wrote_shared)) = self
                            .save_remote_preview_sm(st, sm_hash, raw_thumb, None)
                            .await
                        {
                            let out_etag = if wrote_shared {
                                etag.to_string()
                            } else {
                                GalleryEngine::etag_for(&format!("preview:{sm_hash}"))
                            };
                            return Some(Ok((sm, out_etag)));
                        }
                    }
                }
                Ok(None) => {}
                Err(e @ StorageError::RateLimited { .. }) => {
                    return Some(Err(ApiError::from(e)));
                }
                Err(_) => {}
            }
        }

        if Self::abandon_if_no_waiters(&self.thumb_in_flight, sm_hash, job_id, tx) {
            return None;
        }

        // Local fs mount: generate ONLY 480px `sm` + metadata (no 2560px working image!), matching
        // old picker speed while keeping 48MP photos bounded.
        if mount.cfg.kind == "fs" {
            let sm_res = Self::wait_cancellable(
                &self.thumb_in_flight,
                sm_hash,
                job_id,
                tx,
                waiter_dropped,
                self.ensure_local_sm_only(
                    st,
                    real_path,
                    &mount,
                    driver_rel,
                    entry,
                    max_photo_bytes,
                ),
            )
            .await?;
            return match sm_res {
                Ok((sm, _meta)) => Some(Ok((sm, etag.to_string()))),
                Err(e) => Some(Err(e)),
            };
        }

        // Remote mount without usable provider thumbnail: read original ONCE, return 480px `sm`
        // immediately once decoded, and encode the 2560px working image in the background!
        let sm_res = Self::wait_cancellable(
            &self.thumb_in_flight,
            sm_hash,
            job_id,
            tx,
            waiter_dropped,
            self.ensure_remote_sm_with_bg_work(
                st,
                real_path,
                mount,
                driver_rel,
                entry,
                max_photo_bytes,
            ),
        )
        .await?;

        match sm_res {
            Ok(sm) => Some(Ok((sm, etag.to_string()))),
            Err(e) => Some(Err(e)),
        }
    }
}

pub fn cooldown_rate_limit_error(mount: &Mount) -> ApiError {
    let cd = mount.runtime.snapshot();
    ApiError::rate_limited(
        cd.code.unwrap_or_else(|| "p115_rate_limited".into()),
        cd.message
            .unwrap_or_else(|| "115 访问过于频繁，已暂停读取，请稍后再试".into()),
        cd.retry_after_secs.unwrap_or(60),
    )
}

struct DecodedWorkStage {
    work_img: DynamicImage,
    sm_webp: Vec<u8>,
    work_meta: WorkImageMeta,
    extracted_meta: ExtractedMeta,
}

struct EncodedWorkStage {
    work_webp: Vec<u8>,
    sm_webp: Vec<u8>,
    work_meta: WorkImageMeta,
    extracted_meta: ExtractedMeta,
}

fn decode_and_encode_sm_only(raw: Vec<u8>) -> ApiResult<(Vec<u8>, WorkImageMeta, ExtractedMeta)> {
    let (orientation, mut extracted_meta) = parse_exif_and_orientation(&raw);
    let exif_wall_clock_ts = parse_exif_wall_clock_ts(&raw);

    let mut dyn_img = image::load_from_memory(&raw).map_err(|e| {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("图片文件已损坏或格式不支持: {e}"),
        )
        .with_code("photo_corrupt")
    })?;
    drop(raw);

    if let Some(orient) = orientation {
        if orient != Orientation::NoTransforms {
            dyn_img.apply_orientation(orient);
        }
    }

    let (orig_w, orig_h) = dyn_img.dimensions();
    if orig_w < 16 || orig_h < 16 {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "图片尺寸过小".into(),
        ));
    }

    extracted_meta.width = orig_w as i64;
    extracted_meta.height = orig_h as i64;

    let sm_img = downscale_no_alpha_bloat(dyn_img, ThumbSize::Sm.max_edge());
    extracted_meta.dominant_color = compute_dominant_color(&sm_img);
    let sm_webp = encode_webp_exact(&sm_img, ThumbSize::Sm.quality())?;
    drop(sm_img);

    let work_meta = WorkImageMeta {
        orig_w,
        orig_h,
        exif_wall_clock_ts,
        exif_checked: true,
    };

    Ok((sm_webp, work_meta, extracted_meta))
}

fn decode_and_downscale_work(raw: Vec<u8>) -> ApiResult<DecodedWorkStage> {
    let (orientation, mut extracted_meta) = parse_exif_and_orientation(&raw);
    let exif_wall_clock_ts = parse_exif_wall_clock_ts(&raw);

    let mut dyn_img = image::load_from_memory(&raw).map_err(|e| {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("图片文件已损坏或格式不支持: {e}"),
        )
        .with_code("photo_corrupt")
    })?;
    drop(raw);

    if let Some(orient) = orientation {
        if orient != Orientation::NoTransforms {
            dyn_img.apply_orientation(orient);
        }
    }

    let (orig_w, orig_h) = dyn_img.dimensions();
    if orig_w < 16 || orig_h < 16 {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "图片尺寸过小".into(),
        ));
    }

    extracted_meta.width = orig_w as i64;
    extracted_meta.height = orig_h as i64;

    // Downscale immediately to <= 2560 long edge (never upscaling) directly in RGB8/RGBA8
    // without DynamicImage::resize's extra RGBA8 conversion copy (saves ~50-190 MB peak RAM!).
    let work_img = downscale_no_alpha_bloat(dyn_img, WORK_IMAGE_MAX_EDGE);

    // Derive crisp 480px `sm_webp` immediately (~5 ms) so remote-without-preview thumb callers
    // can return right away while 2560px WebP encoding runs in the background.
    let (w, h) = work_img.dimensions();
    let sm_edge = ThumbSize::Sm.max_edge();
    let sm_img = if w > sm_edge || h > sm_edge {
        let scale = sm_edge as f64 / w.max(h) as f64;
        let nw = ((w as f64 * scale).round() as u32).max(1);
        let nh = ((h as f64 * scale).round() as u32).max(1);
        if let Some(rgb) = work_img.as_rgb8() {
            DynamicImage::ImageRgb8(downscale_rgb_fast(rgb, nw, nh))
        } else if let Some(rgba) = work_img.as_rgba8() {
            DynamicImage::ImageRgba8(image::imageops::resize(
                rgba,
                nw,
                nh,
                image::imageops::FilterType::Triangle,
            ))
        } else {
            work_img.resize(sm_edge, sm_edge, image::imageops::FilterType::Triangle)
        }
    } else {
        work_img.clone()
    };
    extracted_meta.dominant_color = compute_dominant_color(&sm_img);
    let sm_webp = encode_webp_exact(&sm_img, ThumbSize::Sm.quality())?;
    drop(sm_img);

    let work_meta = WorkImageMeta {
        orig_w,
        orig_h,
        exif_wall_clock_ts,
        exif_checked: true,
    };

    Ok(DecodedWorkStage {
        work_img,
        sm_webp,
        work_meta,
        extracted_meta,
    })
}

#[inline]
fn trim_work_heaps() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::os::raw::c_int;
        }
        let _ = malloc_trim(0);
    }
}

/// Exact separable area-weighted (pixel-coverage / `INTER_AREA`) RGB8 downscaler streamed
/// row-by-row with ~150 KB scratch memory (zero 46 MB full-height intermediate buffer!).
/// Every downscale ratio (< 2x and >= 2x alike) integrates exact fractional boundary pixel
/// coverage, avoiding aliasing/striping on fine lines while keeping L1-cache integer speed.
pub fn downscale_rgb_area(src: &image::RgbImage, nw: u32, nh: u32) -> image::RgbImage {
    let (sw, sh) = src.dimensions();
    if sw == nw && sh == nh {
        return src.clone();
    }
    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let dw_u = nw as usize;
    let dh_u = nh as usize;
    let sraw = src.as_raw();

    fn build_area_spans(src_len: usize, dst_len: usize) -> (Vec<(usize, usize, usize)>, Vec<u32>) {
        let mut meta = Vec::with_capacity(dst_len);
        let mut weights = Vec::with_capacity(dst_len * ((src_len / dst_len) + 3));
        let scale = src_len as f64 / dst_len as f64;
        for d in 0..dst_len {
            let f0 = d as f64 * scale;
            let f1 = (d + 1) as f64 * scale;
            let span = (f1 - f0).max(1e-9);
            let s0 = (f0.floor() as usize).min(src_len - 1);
            let s1 = (f1.ceil() as usize).clamp(s0 + 1, src_len);
            let w_off = weights.len();
            let mut sum = 0u32;
            let mut max_idx = 0usize;
            let mut max_w = 0u32;
            for (k, s) in (s0..s1).enumerate() {
                let cov = ((s + 1) as f64).min(f1) - (s as f64).max(f0);
                let w = ((cov.max(0.0) / span) * 65536.0).round() as u32;
                weights.push(w);
                sum += w;
                if w >= max_w {
                    max_w = w;
                    max_idx = k;
                }
            }
            if sum != 65536 {
                let idx = w_off + max_idx;
                if sum < 65536 {
                    weights[idx] += 65536 - sum;
                } else {
                    weights[idx] = weights[idx].saturating_sub(sum - 65536);
                }
            }
            meta.push((s0, s1 - s0, w_off));
        }
        (meta, weights)
    }

    let (x_meta, x_weights) = build_area_spans(sw_u, dw_u);
    let (y_meta, y_weights) = build_area_spans(sh_u, dh_u);

    let mut dst = vec![0u8; dw_u * dh_u * 3];
    let mut hrow = vec![0u32; dw_u * 3];
    let mut acc = vec![0u64; dw_u * 3];
    let mut cached_sy: Option<usize> = None;

    for (dy, &(sy0, sy_cnt, yw_off)) in y_meta.iter().enumerate() {
        acc.fill(0);
        for ky in 0..sy_cnt {
            let wy = y_weights[yw_off + ky] as u64;
            if wy == 0 {
                continue;
            }
            let sy = sy0 + ky;
            if cached_sy != Some(sy) {
                let src_row = sy * sw_u * 3;
                for (dx, &(sx0, sx_cnt, xw_off)) in x_meta.iter().enumerate() {
                    let mut sr = 0u32;
                    let mut sg = 0u32;
                    let mut sb = 0u32;
                    let base = src_row + sx0 * 3;
                    for kx in 0..sx_cnt {
                        let wx = x_weights[xw_off + kx];
                        let off = base + kx * 3;
                        sr += sraw[off] as u32 * wx;
                        sg += sraw[off + 1] as u32 * wx;
                        sb += sraw[off + 2] as u32 * wx;
                    }
                    let ho = dx * 3;
                    hrow[ho] = sr;
                    hrow[ho + 1] = sg;
                    hrow[ho + 2] = sb;
                }
                cached_sy = Some(sy);
            }
            for (a, &h) in acc.iter_mut().zip(hrow.iter()) {
                *a += (h as u64) * wy;
            }
        }
        let dst_row = dy * dw_u * 3;
        for (j, &a) in acc.iter().enumerate() {
            dst[dst_row + j] = ((a + (1u64 << 31)) >> 32).min(255) as u8;
        }
    }

    image::RgbImage::from_raw(nw, nh, dst).expect("downscale_rgb_area buffer size")
}

fn downscale_rgb_fast(src: &image::RgbImage, nw: u32, nh: u32) -> image::RgbImage {
    downscale_rgb_area(src, nw, nh)
}

fn downscale_no_alpha_bloat(img: DynamicImage, max_edge: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w <= max_edge && h <= max_edge {
        return img;
    }
    let scale = max_edge as f64 / w.max(h) as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    let huge = (w as u64) * (h as u64) >= 12_000_000;
    let out = if img.color().has_alpha() {
        let rgba = img.into_rgba8();
        let resized = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        drop(rgba);
        DynamicImage::ImageRgba8(resized)
    } else {
        let rgb = img.into_rgb8();
        let resized = downscale_rgb_fast(&rgb, nw, nh);
        drop(rgb);
        DynamicImage::ImageRgb8(resized)
    };
    if huge {
        trim_work_heaps();
    }
    out
}

fn encode_work_only(stage: DecodedWorkStage) -> ApiResult<EncodedWorkStage> {
    let work_webp = encode_webp_exact(&stage.work_img, WORK_IMAGE_WEBP_QUALITY)?;
    drop(stage.work_img);
    trim_work_heaps();
    Ok(EncodedWorkStage {
        work_webp,
        sm_webp: stage.sm_webp,
        work_meta: stage.work_meta,
        extracted_meta: stage.extracted_meta,
    })
}

pub fn derive_sm_webp(bytes: &[u8]) -> ApiResult<Vec<u8>> {
    derive_sm_webp_with_dims(bytes).map(|(sm, _, _)| sm)
}

pub fn derive_sm_webp_with_dims(bytes: &[u8]) -> ApiResult<(Vec<u8>, u32, u32)> {
    let (orientation, _) = parse_exif_and_orientation(bytes);
    let mut img = image::load_from_memory(bytes).map_err(|e| {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("无法解码图片: {e}"),
        )
    })?;
    if let Some(orient) = orientation {
        if orient != Orientation::NoTransforms {
            img.apply_orientation(orient);
        }
    }
    let (w, h) = img.dimensions();
    if w < 16 || h < 16 {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "图片尺寸过小".into(),
        ));
    }
    let sm_img = downscale_no_alpha_bloat(img, ThumbSize::Sm.max_edge());
    let sm = encode_webp_exact(&sm_img, ThumbSize::Sm.quality())?;
    Ok((sm, w, h))
}

fn encode_webp_exact(img: &DynamicImage, quality: f32) -> ApiResult<Vec<u8>> {
    let mut cfg = webp::WebPConfig::new().map_err(|_| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "webp config init failed".into(),
        )
    })?;
    cfg.quality = quality;
    // Method 0 with single-threaded encoder (`thread_level = 0`, bounded by `encode_sem`) is ~10x
    // faster than default method 4 without spawning internal libwebp pthread arenas (+55 MB RSS).
    cfg.method = 0;
    cfg.thread_level = 0;

    let encode_res = if img.color().has_alpha() {
        if let Some(rgba) = img.as_rgba8() {
            let (rw, rh) = rgba.dimensions();
            webp::Encoder::from_rgba(rgba.as_raw(), rw, rh).encode_advanced(&cfg)
        } else {
            let rgba = img.to_rgba8();
            let (rw, rh) = rgba.dimensions();
            webp::Encoder::from_rgba(rgba.as_raw(), rw, rh).encode_advanced(&cfg)
        }
    } else if let Some(rgb) = img.as_rgb8() {
        let (rw, rh) = rgb.dimensions();
        webp::Encoder::from_rgb(rgb.as_raw(), rw, rh).encode_advanced(&cfg)
    } else {
        let rgb = img.to_rgb8();
        let (rw, rh) = rgb.dimensions();
        webp::Encoder::from_rgb(rgb.as_raw(), rw, rh).encode_advanced(&cfg)
    };
    let encoded = encode_res.map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("webp encode failed: {e:?}"),
        )
    })?;
    if encoded.is_empty() {
        return Err(ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "webp encode failed: empty output".into(),
        ));
    }
    Ok(encoded.to_vec())
}

fn evict_work_lru_sync(
    dir: &Path,
    max_bytes: u64,
    keep_hash: Option<&str>,
    pinned: &HashSet<String>,
    access_seq: &HashMap<String, u64>,
) -> std::io::Result<Vec<String>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    // Tuple: (hash, webp_path, meta_path, total_entry_bytes, mtime, in_mem_seq)
    let mut entries: Vec<(String, PathBuf, PathBuf, u64, SystemTime, Option<u64>)> = Vec::new();
    let mut total = 0u64;

    for sub_res in std::fs::read_dir(dir)? {
        let Ok(sub_entry) = sub_res else { continue };
        let sub_path = sub_entry.path();
        if !sub_path.is_dir() {
            continue;
        }
        if sub_path.file_name().and_then(|n| n.to_str()) == Some("preview_thumbs") {
            // Also include private sub-480px preview thumbnails in total capacity & LRU eviction
            // so `preview_thumbs/` can never grow unbounded.
            if let Ok(p_buckets) = std::fs::read_dir(&sub_path) {
                for pb in p_buckets.flatten() {
                    let pbp = pb.path();
                    if !pbp.is_dir() {
                        continue;
                    }
                    if let Ok(pfiles) = std::fs::read_dir(&pbp) {
                        for pf in pfiles.flatten() {
                            let fp = pf.path();
                            if fp.extension().and_then(|e| e.to_str()) != Some("webp") {
                                continue;
                            }
                            let Some(stem) = fp.file_stem().and_then(|s| s.to_str()) else {
                                continue;
                            };
                            let Ok(meta) = pf.metadata() else { continue };
                            if !meta.is_file() {
                                continue;
                            }
                            let len = meta.len();
                            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                            total = total.saturating_add(len);
                            entries.push((
                                format!("preview:{stem}"),
                                fp,
                                PathBuf::new(),
                                len,
                                mtime,
                                None,
                            ));
                        }
                    }
                }
            }
            continue;
        }
        let Ok(files) = std::fs::read_dir(&sub_path) else {
            continue;
        };
        for f in files.flatten() {
            let fp = f.path();
            if fp.extension().and_then(|e| e.to_str()) != Some("webp") {
                continue;
            }
            let Some(stem) = fp.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(meta) = f.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let mp = sub_path.join(format!("{stem}.meta.json"));
            let meta_len = std::fs::metadata(&mp).map(|m| m.len()).unwrap_or(0);
            let len = meta.len().saturating_add(meta_len);
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total = total.saturating_add(len);
            let seq = access_seq.get(stem).copied();
            entries.push((stem.to_string(), fp, mp, len, mtime, seq));
        }
    }

    if total <= max_bytes {
        return Ok(Vec::new());
    }

    // Evict down to 85% of cap (or <= max_bytes for small caps).
    let target = ((max_bytes as f64) * 0.85) as u64;

    // Sort oldest first: entries never accessed in this process sort by disk mtime before
    // in-process accessed entries, which sort deterministically by monotonic access sequence.
    entries.sort_by(|a, b| match (a.5, b.5) {
        (Some(sa), Some(sb)) => sa.cmp(&sb),
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, None) => a.4.cmp(&b.4),
    });

    let mut removed = Vec::new();
    for (hash, fp, mp, len, _, _) in entries {
        if total <= target {
            break;
        }
        if keep_hash.is_some_and(|k| k == hash) || pinned.contains(&hash) {
            continue;
        }
        if std::fs::remove_file(&fp).is_ok() {
            let _ = std::fs::remove_file(&mp);
            total = total.saturating_sub(len);
            removed.push(hash);
        }
    }
    Ok(removed)
}
