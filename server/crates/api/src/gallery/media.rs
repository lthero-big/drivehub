//! Thumbnail generation (WebP `sm` 480px / `lg` 1440px), EXIF & orientation extraction,
//! dominant color computation, single-flight concurrency protection, and background warmup.
use crate::auth::{now, sha256_hex};
use crate::error::{ApiError, ApiResult};
use crate::gallery::types::{GalleryRow, WarmupStatus};
use crate::vfs::Mount;
use crate::AppState;
use axum::http::StatusCode;
use drivehub_storage::Entry;
use futures::{stream, StreamExt, TryStreamExt};
use image::{DynamicImage, GenericImageView};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Semaphore};

/// Safety limit when reading a single source image into memory for thumbnailing (128 MiB).
const MAX_IMAGE_BYTES: usize = 128 * 1024 * 1024;

/// Cache algorithm prefix isolating v2 lossy WebP thumbnails from legacy v1 lossless caches.
pub const THUMB_CACHE_VERSION: &str = "v2:lossy-webp";

/// Default TTL (seconds) for the in-memory gallery photo manifest cache.
const DEFAULT_MANIFEST_TTL_SECS: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbSize {
    Sm,
    Lg,
}

impl ThumbSize {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sm" => Some(Self::Sm),
            "lg" => Some(Self::Lg),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Sm => "sm",
            Self::Lg => "lg",
        }
    }

    pub fn max_edge(&self) -> u32 {
        match self {
            Self::Sm => 480,
            Self::Lg => 1440,
        }
    }

    /// Lossy WebP encoding quality (0.0–100.0).
    pub fn quality(&self) -> f32 {
        match self {
            Self::Sm => 78.0,
            Self::Lg => 82.0,
        }
    }
}

/// Short 8-char content version fingerprint for immutable thumbnail URLs (`&v=<tag>`).
/// Incorporates the thumbnail algorithm version, file size, and modification time.
pub fn thumb_version_tag(size: u64, modified_unix: Option<i64>) -> Option<String> {
    if modified_unix.is_none() && size == 0 {
        return None;
    }
    let m = modified_unix.unwrap_or(0);
    let digest = sha256_hex(&format!("{THUMB_CACHE_VERSION}|{size}|{m}"));
    Some(digest[..8].to_string())
}

/// Media classification for public galleries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

impl MediaKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }
}

/// Returns true if the filename has a supported static image extension.
pub fn is_supported_image(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "tiff" | "tif"
    )
}

pub fn is_supported_video(name: &str) -> bool {
    crate::video_cover::is_supported_video(name)
}

pub fn is_supported_audio(name: &str) -> bool {
    crate::video_cover::is_supported_audio(name)
}

/// Classifies a filename into image, video, or audio (None if unsupported).
pub fn classify_media(name: &str) -> Option<MediaKind> {
    if is_supported_image(name) {
        Some(MediaKind::Image)
    } else if is_supported_video(name) {
        Some(MediaKind::Video)
    } else if is_supported_audio(name) {
        Some(MediaKind::Audio)
    } else {
        None
    }
}

/// Returns true if modern browsers can generally play the file natively in `<video>` / `<audio>`.
pub fn is_browser_playable(name: &str) -> bool {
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
            | "ogv"
            | "mp3"
            | "m4a"
            | "aac"
            | "wav"
            | "ogg"
            | "oga"
            | "opus"
            | "flac"
            | "weba"
    )
}

/// Signature identifying a media file version for background probe caching.
pub fn media_probe_sig(size: u64, modified_unix: Option<i64>) -> String {
    format!("{size}|{}", modified_unix.unwrap_or(0))
}

/// Returns the appropriate media MIME type for a gallery item (resolving `.ts` as `video/mp2t`).
pub fn gallery_media_mime(name: &str, kind: MediaKind) -> &'static str {
    if kind == MediaKind::Video
        && name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ts"))
    {
        return "video/mp2t";
    }
    crate::fs_api::mime_of(name)
}

#[derive(Debug, Clone, Default)]
pub struct ExtractedMeta {
    pub width: i64,
    pub height: i64,
    pub dominant_color: String,
    pub taken_at: Option<i64>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub lens_model: Option<String>,
    pub focal_length: Option<String>,
    pub aperture: Option<String>,
    pub shutter_speed: Option<String>,
    pub iso: Option<i64>,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
}

type InFlightResult = Result<Vec<u8>, (u16, String)>;
type InFlightMap = HashMap<String, watch::Receiver<Option<InFlightResult>>>;
pub type ManifestCacheKey = (i64, String, bool, bool, bool);
type ManifestCacheMap = HashMap<ManifestCacheKey, (Instant, Arc<Vec<(String, Entry)>>)>;

/// Runtime state for thumbnail caching, concurrency limiting, single-flight dedup,
/// manifest caching, warmups, visitor playback limits, background media probing, and AI jobs/caches.
pub struct GalleryEngine {
    pub thumbs_dir: PathBuf,
    semaphore: Arc<Semaphore>,
    in_flight: Arc<Mutex<InFlightMap>>,
    warmups: Arc<Mutex<HashMap<i64, WarmupStatus>>>,
    manifest_cache: Arc<Mutex<ManifestCacheMap>>,
    manifest_ttl: Duration,
    pub playback: super::playback::GalleryPlaybackLimiter,
    pub prober: super::playback::MediaProbeEngine,
    pub ai: super::ai::AiEngine,
}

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

impl GalleryEngine {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let thumbs_dir = data_dir.map(|d| d.join("thumbs")).unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "drivehub-thumbs-{}-{:x}",
                std::process::id(),
                rand::random::<u32>()
            ))
        });
        let conc = std::env::var("DRIVEHUB_THUMB_CONCURRENCY")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(4)
            .clamp(1, 16);
        let manifest_ttl_secs = std::env::var("DRIVEHUB_GALLERY_MANIFEST_TTL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_MANIFEST_TTL_SECS);
        Self {
            thumbs_dir,
            semaphore: Arc::new(Semaphore::new(conc)),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            warmups: Arc::new(Mutex::new(HashMap::new())),
            manifest_cache: Arc::new(Mutex::new(HashMap::new())),
            manifest_ttl: Duration::from_secs(manifest_ttl_secs),
            playback: super::playback::GalleryPlaybackLimiter::from_env(),
            prober: super::playback::MediaProbeEngine::new(),
            ai: super::ai::AiEngine::new(),
        }
    }

    /// Returns a cached gallery photo manifest if present and within TTL.
    pub fn get_cached_manifest(&self, key: &ManifestCacheKey) -> Option<Arc<Vec<(String, Entry)>>> {
        if self.manifest_ttl.is_zero() {
            return None;
        }
        let mut cache = self.manifest_cache.lock().unwrap();
        if let Some((ts, entries)) = cache.get(key) {
            if ts.elapsed() < self.manifest_ttl {
                return Some(Arc::clone(entries));
            }
            cache.remove(key);
        }
        None
    }

    /// Stores a scanned gallery photo manifest in the short-TTL in-memory cache.
    pub fn put_cached_manifest(&self, key: ManifestCacheKey, entries: Arc<Vec<(String, Entry)>>) {
        if self.manifest_ttl.is_zero() {
            return;
        }
        let mut cache = self.manifest_cache.lock().unwrap();
        if cache.len() >= 64 {
            let ttl = self.manifest_ttl;
            cache.retain(|_, (ts, _)| ts.elapsed() < ttl);
        }
        cache.insert(key, (Instant::now(), entries));
    }

    /// Invalidates cached manifests for a specific gallery id.
    pub fn invalidate_gallery_manifest(&self, gallery_id: i64) {
        let mut cache = self.manifest_cache.lock().unwrap();
        cache.retain(|(gid, _, _, _, _), _| *gid != gallery_id);
    }

    /// Invalidates cached manifests whose `root_path` overlaps with `real_path`
    /// (same path, inside the gallery root, or an ancestor of the gallery root).
    pub fn invalidate_manifest_for_path(&self, real_path: &str) {
        let clean = real_path.trim_matches('/');
        if clean.is_empty() {
            self.manifest_cache.lock().unwrap().clear();
            return;
        }
        let target = format!("/{clean}");
        let target_prefix = format!("{target}/");
        let mut cache = self.manifest_cache.lock().unwrap();
        cache.retain(|(_, root_path, _, _, _), _| {
            let root = root_path.trim_end_matches('/');
            let root_prefix = format!("{root}/");
            !(target == root
                || target.starts_with(&root_prefix)
                || root.starts_with(&target_prefix))
        });
    }

    /// Invalidates all cached gallery manifests belonging to `mount`.
    pub fn invalidate_manifest_for_mount(&self, mount: &str) {
        self.invalidate_manifest_for_path(mount);
    }

    /// Deterministic cache hash combining algorithm version, normalized real path, size, mtime, and variant.
    pub fn cache_hash(
        real_path: &str,
        size: u64,
        modified_unix: Option<i64>,
        variant: ThumbSize,
    ) -> String {
        let m = modified_unix.unwrap_or(0);
        sha256_hex(&format!(
            "{THUMB_CACHE_VERSION}:{real_path}|{size}|{m}|{}",
            variant.as_str()
        ))
    }

    /// Legacy v1 (lossless WebP) cache hash used for opportunistic cleanup after writing v2 cache.
    fn legacy_v1_cache_hash(
        real_path: &str,
        size: u64,
        modified_unix: Option<i64>,
        variant: ThumbSize,
    ) -> String {
        let m = modified_unix.unwrap_or(0);
        sha256_hex(&format!("{real_path}|{size}|{m}|{}", variant.as_str()))
    }

    async fn remove_legacy_v1_cache(
        &self,
        real_path: &str,
        size: u64,
        modified_unix: Option<i64>,
        variant: ThumbSize,
    ) {
        let old_hash = Self::legacy_v1_cache_hash(real_path, size, modified_unix, variant);
        let _ = tokio::fs::remove_file(self.cache_path(&old_hash)).await;
    }

    pub fn cache_path(&self, hash: &str) -> PathBuf {
        let prefix = &hash[..2];
        self.thumbs_dir.join(prefix).join(format!("{hash}.webp"))
    }

    pub fn etag_for(hash: &str) -> String {
        format!("\"{hash}\"")
    }

    /// Returns cached WebP bytes if present on disk.
    pub async fn read_cached(&self, hash: &str) -> Option<Vec<u8>> {
        tokio::fs::read(self.cache_path(hash)).await.ok()
    }

    /// Returns true if the cache file already exists on disk.
    pub async fn has_cached(&self, hash: &str) -> bool {
        tokio::fs::try_exists(self.cache_path(hash))
            .await
            .unwrap_or(false)
    }

    /// Writes WebP bytes atomically into `<thumbs_dir>/<2hex>/<hash>.webp`.
    pub async fn write_cache(&self, hash: &str, data: &[u8]) -> std::io::Result<()> {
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
        Ok(())
    }

    /// Returns `(webp_bytes, etag)` for a photo, using disk cache + single-flight + semaphore.
    pub async fn get_or_create_thumb(
        &self,
        st: &AppState,
        real_path: &str,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        variant: ThumbSize,
    ) -> ApiResult<(Vec<u8>, String)> {
        let hash = Self::cache_hash(real_path, entry.size, entry.modified_unix, variant);
        let etag = Self::etag_for(&hash);

        // Fast path: disk cache hit.
        if let Some(bytes) = self.read_cached(&hash).await {
            return Ok((bytes, etag));
        }

        // Single-flight deduplication: if another request is generating this exact key, await it.
        enum Role {
            Leader(watch::Sender<Option<InFlightResult>>, InFlightGuard),
            Follower(watch::Receiver<Option<InFlightResult>>),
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
            Role::Follower(mut rx) => {
                loop {
                    if let Some(res) = rx.borrow().clone() {
                        return match res {
                            Ok(bytes) => Ok((bytes, etag)),
                            Err((code, msg)) => Err(ApiError(
                                StatusCode::from_u16(code)
                                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                                msg,
                            )),
                        };
                    }
                    if rx.changed().await.is_err() {
                        // Leader cancelled/dropped; check disk cache once before erroring.
                        if let Some(bytes) = self.read_cached(&hash).await {
                            return Ok((bytes, etag));
                        }
                        return Err(ApiError(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "thumbnail generation cancelled".into(),
                        ));
                    }
                }
            }
            Role::Leader(tx, _guard) => {
                let res = self
                    .generate_single(
                        &st.db,
                        real_path,
                        mount,
                        driver_rel,
                        entry,
                        (variant, &hash),
                    )
                    .await;
                match res {
                    Ok(bytes) => {
                        let _ = tx.send(Some(Ok(bytes.clone())));
                        Ok((bytes, etag))
                    }
                    Err(e) => {
                        let _ = tx.send(Some(Err((e.status.as_u16(), e.message.clone()))));
                        Err(e)
                    }
                }
            }
        }
    }

    async fn generate_single(
        &self,
        db: &sqlx::SqlitePool,
        real_path: &str,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
        (variant, hash): (ThumbSize, &str),
    ) -> ApiResult<Vec<u8>> {
        // Re-check disk cache in case a previous leader just finished.
        if let Some(bytes) = self.read_cached(hash).await {
            return Ok(bytes);
        }
        let _permit = self.semaphore.acquire().await.map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "thumbnail semaphore closed".into(),
            )
        })?;
        if let Some(bytes) = self.read_cached(hash).await {
            return Ok(bytes);
        }

        let raw = read_driver_bytes(mount, driver_rel).await?;
        let (webp, meta) =
            tokio::task::spawn_blocking(move || decode_and_encode_one(&raw, variant))
                .await
                .map_err(|e| {
                    ApiError(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("image worker panicked: {e}"),
                    )
                })??;

        if let Err(e) = self.write_cache(hash, &webp).await {
            tracing::warn!(path = %real_path, error = %e, "failed to persist thumbnail cache");
        } else {
            self.remove_legacy_v1_cache(real_path, entry.size, entry.modified_unix, variant)
                .await;
        }
        if let Err(e) = upsert_extracted_meta(db, real_path, entry, &meta).await {
            tracing::warn!(path = %real_path, error = %e, "failed to persist photo_meta");
        }
        Ok(webp)
    }

    /// Returns JPEG bytes (480px max edge) derived from the cached `sm` WebP thumbnail,
    /// suitable for Gemini Vision / Embedding `inline_data` and OpenAI-compatible vision payloads.
    pub async fn get_or_create_thumb_jpeg(
        &self,
        st: &AppState,
        real_path: &str,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
    ) -> ApiResult<Vec<u8>> {
        let (webp, _) = self
            .get_or_create_thumb(st, real_path, mount, driver_rel, entry, ThumbSize::Sm)
            .await?;
        tokio::task::spawn_blocking(move || webp_to_jpeg(&webp))
            .await
            .map_err(|e| {
                ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("jpeg encode worker panicked: {e}"),
                )
            })?
    }

    /// Generates both `sm` and `lg` thumbnails + `photo_meta` in a single decode pass (used by warmup).
    pub async fn warmup_one(
        &self,
        st: &AppState,
        real_path: &str,
        mount: &Mount,
        driver_rel: &str,
        entry: &Entry,
    ) -> ApiResult<()> {
        let sm_hash = Self::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Sm);
        let lg_hash = Self::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Lg);
        let has_sm = self.has_cached(&sm_hash).await;
        let has_lg = self.has_cached(&lg_hash).await;
        let has_fresh_meta: bool = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM photo_meta WHERE path = ? AND size = ? AND IFNULL(modified_unix, 0) = ? AND width IS NOT NULL AND dominant_color IS NOT NULL",
        )
        .bind(real_path)
        .bind(entry.size as i64)
        .bind(entry.modified_unix.unwrap_or(0))
        .fetch_one(&st.db)
        .await
        .unwrap_or(0)
            > 0;

        if has_sm && has_lg && has_fresh_meta {
            return Ok(());
        }

        let _permit = self.semaphore.acquire().await.map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "thumbnail semaphore closed".into(),
            )
        })?;
        let raw = read_driver_bytes(mount, driver_rel).await?;
        let encoded =
            tokio::task::spawn_blocking(move || decode_and_encode_both(&raw, !has_sm, !has_lg))
                .await
                .map_err(|e| {
                    ApiError(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("image worker panicked: {e}"),
                    )
                })??;

        if let Some(b) = encoded.sm {
            if self.write_cache(&sm_hash, &b).await.is_ok() {
                self.remove_legacy_v1_cache(
                    real_path,
                    entry.size,
                    entry.modified_unix,
                    ThumbSize::Sm,
                )
                .await;
            }
        }
        if let Some(b) = encoded.lg {
            if self.write_cache(&lg_hash, &b).await.is_ok() {
                self.remove_legacy_v1_cache(
                    real_path,
                    entry.size,
                    entry.modified_unix,
                    ThumbSize::Lg,
                )
                .await;
            }
        }
        upsert_extracted_meta(&st.db, real_path, entry, &encoded.meta).await?;
        Ok(())
    }

    pub fn warmup_status(&self, gallery_id: i64) -> WarmupStatus {
        self.warmups
            .lock()
            .unwrap()
            .get(&gallery_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Starts (or returns current status of) an asynchronous warmup job for a gallery.
    pub fn start_warmup(&self, st: AppState, g: GalleryRow) -> WarmupStatus {
        let gid = g.id;
        {
            let mut m = self.warmups.lock().unwrap();
            if let Some(cur) = m.get(&gid) {
                if cur.running {
                    return cur.clone();
                }
            }
            let init = WarmupStatus {
                running: true,
                total: 0,
                done: 0,
                failed: 0,
            };
            m.insert(gid, init.clone());
        }
        let warmups = self.warmups.clone();
        tokio::spawn(async move {
            crate::mount_guard::with_op_kind(crate::mount_guard::OpKind::Background, async move {
                st.gallery.invalidate_gallery_manifest(gid);
                let scanned = super::scan_gallery_entries(&st, &g).await;
                let entries: Vec<(String, Entry)> = match scanned {
                    Ok(v) => v
                        .iter()
                        .filter(|(_, e)| is_supported_image(&e.name))
                        .cloned()
                        .collect(),
                    Err(e) => {
                        tracing::warn!(gallery_id = gid, error = %e.message, "gallery warmup scan failed");
                        let mut m = warmups.lock().unwrap();
                        if let Some(s) = m.get_mut(&gid) {
                            s.running = false;
                        }
                        return;
                    }
                };
                let total = entries.len();
                {
                    let mut m = warmups.lock().unwrap();
                    if let Some(s) = m.get_mut(&gid) {
                        s.total = total;
                    }
                }
                let root_no_slash = g.root_path.trim_start_matches('/');
                let resolved = st.vfs.resolve_in(root_no_slash, false);
                let Ok((mount, base_rel)) = resolved else {
                    let mut m = warmups.lock().unwrap();
                    if let Some(s) = m.get_mut(&gid) {
                        s.running = false;
                        s.failed = total;
                    }
                    return;
                };

                let warmups_c = warmups.clone();
                let st_c = st.clone();
                let root_path = g.root_path.trim_end_matches('/').to_string();
                stream::iter(entries)
                    .map(|(rel, entry)| {
                        let st = st_c.clone();
                        let mount = mount.clone();
                        let warmups = warmups_c.clone();
                        let real_path = format!("{root_path}/{rel}");
                        let driver_rel = if base_rel.is_empty() {
                            rel
                        } else {
                            format!("{base_rel}/{rel}")
                        };
                        async move {
                            let ok = st
                                .gallery
                                .warmup_one(&st, &real_path, &mount, &driver_rel, &entry)
                                .await
                                .is_ok();
                            let mut m = warmups.lock().unwrap();
                            if let Some(s) = m.get_mut(&gid) {
                                if ok {
                                    s.done += 1;
                                } else {
                                    s.failed += 1;
                                }
                            }
                        }
                    })
                    .buffer_unordered(4)
                    .collect::<Vec<()>>()
                    .await;

                st.gallery.invalidate_gallery_manifest(gid);
                let mut m = warmups.lock().unwrap();
                if let Some(s) = m.get_mut(&gid) {
                    s.running = false;
                }
            })
            .await;
        });
        self.warmup_status(gid)
    }
}

async fn read_driver_bytes(mount: &Mount, driver_rel: &str) -> ApiResult<Vec<u8>> {
    let mut stream = mount.driver.read(driver_rel, None).await?;
    let mut buf = Vec::new();
    while let Some(chunk) = stream
        .try_next()
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("read failed: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
            return Err(ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                "image exceeds maximum supported size".into(),
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn decode_and_encode_one(raw: &[u8], variant: ThumbSize) -> ApiResult<(Vec<u8>, ExtractedMeta)> {
    let (img, meta) = decode_oriented_and_meta(raw)?;
    let webp = encode_resized_webp(&img, variant)?;
    Ok((webp, meta))
}

struct EncodedBoth {
    sm: Option<Vec<u8>>,
    lg: Option<Vec<u8>>,
    meta: ExtractedMeta,
}

fn decode_and_encode_both(raw: &[u8], need_sm: bool, need_lg: bool) -> ApiResult<EncodedBoth> {
    let (img, meta) = decode_oriented_and_meta(raw)?;
    let sm = if need_sm {
        Some(encode_resized_webp(&img, ThumbSize::Sm)?)
    } else {
        None
    };
    let lg = if need_lg {
        Some(encode_resized_webp(&img, ThumbSize::Lg)?)
    } else {
        None
    };
    Ok(EncodedBoth { sm, lg, meta })
}

fn decode_oriented_and_meta(raw: &[u8]) -> ApiResult<(DynamicImage, ExtractedMeta)> {
    let (orientation, mut meta) = parse_exif_and_orientation(raw);
    let mut img = image::load_from_memory(raw).map_err(|e| {
        ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("unsupported or corrupted image: {e}"),
        )
    })?;
    if let Some(orient) = orientation {
        img.apply_orientation(orient);
    }
    let (w, h) = img.dimensions();
    meta.width = w as i64;
    meta.height = h as i64;
    meta.dominant_color = compute_dominant_color(&img);
    Ok((img, meta))
}

fn encode_resized_webp(img: &DynamicImage, variant: ThumbSize) -> ApiResult<Vec<u8>> {
    let max_edge = variant.max_edge();
    let quality = variant.quality();
    let (w, h) = img.dimensions();
    let resized = if w <= max_edge && h <= max_edge {
        img.clone()
    } else {
        img.resize(max_edge, max_edge, image::imageops::FilterType::CatmullRom)
    };
    let encoded = if resized.color().has_alpha() {
        let rgba = resized.to_rgba8();
        let (rw, rh) = rgba.dimensions();
        webp::Encoder::from_rgba(rgba.as_raw(), rw, rh).encode(quality)
    } else {
        let rgb = resized.to_rgb8();
        let (rw, rh) = rgb.dimensions();
        webp::Encoder::from_rgb(rgb.as_raw(), rw, rh).encode(quality)
    };
    if encoded.is_empty() {
        return Err(ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "webp encode failed: empty output".into(),
        ));
    }
    Ok(encoded.to_vec())
}

fn webp_to_jpeg(webp: &[u8]) -> ApiResult<Vec<u8>> {
    let img = image::load_from_memory(webp).map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("thumbnail decode failed: {e}"),
        )
    })?;
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    encoder.encode_image(&rgb).map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("jpeg encode failed: {e}"),
        )
    })?;
    Ok(out)
}

/// Computes a soft ambient representative hex color `#rrggbb` from a tiny downscaled version.
pub fn compute_dominant_color(img: &DynamicImage) -> String {
    let tiny = img.thumbnail_exact(24, 24).to_rgba8();
    let (mut wr, mut wg, mut wb, mut wsum) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let (mut fr, mut fg, mut fb, mut fcount) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for p in tiny.pixels() {
        let [r, g, b, a] = p.0;
        if a < 128 {
            continue;
        }
        let (rf, gf, bf) = (r as f64, g as f64, b as f64);
        fr += rf;
        fg += gf;
        fb += bf;
        fcount += 1.0;

        let max_c = r.max(g).max(b) as f64;
        let min_c = r.min(g).min(b) as f64;
        let sat = (max_c - min_c) / 255.0;
        let lum = (0.299 * rf + 0.587 * gf + 0.114 * bf) / 255.0;
        let w = if (0.08..=0.92).contains(&lum) {
            0.25 + sat * 1.5
        } else {
            0.05
        };
        wr += rf * w;
        wg += gf * w;
        wb += bf * w;
        wsum += w;
    }
    let (r, g, b) = if wsum > 0.01 {
        (
            (wr / wsum).round().clamp(0.0, 255.0) as u8,
            (wg / wsum).round().clamp(0.0, 255.0) as u8,
            (wb / wsum).round().clamp(0.0, 255.0) as u8,
        )
    } else if fcount > 0.0 {
        (
            (fr / fcount).round().clamp(0.0, 255.0) as u8,
            (fg / fcount).round().clamp(0.0, 255.0) as u8,
            (fb / fcount).round().clamp(0.0, 255.0) as u8,
        )
    } else {
        (128, 128, 128)
    };
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn exif_ascii(ex: &exif::Exif, tag: exif::Tag) -> Option<String> {
    let f = ex.get_field(tag, exif::In::PRIMARY)?;
    let s = match &f.value {
        exif::Value::Ascii(vs) => vs
            .iter()
            .filter_map(|b| std::str::from_utf8(b).ok())
            .map(|x| x.trim_matches('\0').trim())
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        _ => f.display_value().to_string(),
    };
    let s = s.trim().trim_matches('"').trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn exif_rational_f64(ex: &exif::Exif, tag: exif::Tag) -> Option<f64> {
    let f = ex.get_field(tag, exif::In::PRIMARY)?;
    match &f.value {
        exif::Value::Rational(v) => v
            .first()
            .filter(|r| r.denom != 0)
            .map(|r| r.num as f64 / r.denom as f64),
        _ => None,
    }
}

fn format_num_trimmed(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

fn exif_shutter(ex: &exif::Exif) -> Option<String> {
    let f = ex.get_field(exif::Tag::ExposureTime, exif::In::PRIMARY)?;
    if let exif::Value::Rational(v) = &f.value {
        let r = v.first()?;
        if r.num == 0 || r.denom == 0 {
            return None;
        }
        if r.num < r.denom {
            let recip = (r.denom as f64 / r.num as f64).round().max(1.0) as u64;
            return Some(format!("1/{recip}s"));
        }
        let secs = r.num as f64 / r.denom as f64;
        return Some(format!("{}s", format_num_trimmed(secs)));
    }
    None
}

fn exif_gps_coord(ex: &exif::Exif, coord_tag: exif::Tag, ref_tag: exif::Tag) -> Option<f64> {
    let f = ex.get_field(coord_tag, exif::In::PRIMARY)?;
    let exif::Value::Rational(v) = &f.value else {
        return None;
    };
    if v.len() < 3 || v[0].denom == 0 || v[1].denom == 0 || v[2].denom == 0 {
        return None;
    }
    let deg = v[0].num as f64 / v[0].denom as f64;
    let min = v[1].num as f64 / v[1].denom as f64;
    let sec = v[2].num as f64 / v[2].denom as f64;
    let mut dec = deg + min / 60.0 + sec / 3600.0;
    if !dec.is_finite() {
        return None;
    }
    if let Some(r) = exif_ascii(ex, ref_tag) {
        if r.starts_with('S') || r.starts_with('s') || r.starts_with('W') || r.starts_with('w') {
            dec = -dec;
        }
    }
    Some(dec)
}

/// Converts civil date (YYYY-MM-DD) to days since Unix epoch (1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

/// Converts Unix timestamp (UTC) into `"YYYY-MM"`.
pub fn format_year_month(ts: i64) -> String {
    let z = ts.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}")
}

fn parse_exif_datetime(raw: &str, offset: Option<&str>) -> Option<i64> {
    // Format: "YYYY:MM:DD HH:MM:SS"
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let mo: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    let h: i64 = s.get(11..13)?.parse().ok()?;
    let mi: i64 = s.get(14..16)?.parse().ok()?;
    let sc: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sc > 60 {
        return None;
    }
    let days = days_from_civil(y, mo, d);
    let mut ts = days * 86400 + h * 3600 + mi * 60 + sc;
    if let Some(off) = offset.map(str::trim) {
        if off.len() >= 6 {
            let sign = match off.as_bytes()[0] {
                b'+' => 1i64,
                b'-' => -1i64,
                _ => 0,
            };
            if sign != 0 {
                if let (Ok(oh), Ok(om)) = (off[1..3].parse::<i64>(), off[4..6].parse::<i64>()) {
                    ts -= sign * (oh * 3600 + om * 60);
                }
            }
        }
    }
    Some(ts)
}

/// Parses the shooting-location wall-clock timestamp from EXIF (`DateTimeOriginal` /
/// `DateTimeDigitized` / `DateTime`) WITHOUT applying `OffsetTimeOriginal` timezone shifts.
/// Used by one-click film ordering, captions, and date labels so photos with or without EXIF
/// timezone offsets consistently reflect local clock time at the shooting location.
pub(crate) fn parse_exif_wall_clock_ts(raw: &[u8]) -> Option<i64> {
    let ex = exif::Reader::new()
        .read_from_container(&mut Cursor::new(raw))
        .ok()?;
    let dt_str = exif_ascii(&ex, exif::Tag::DateTimeOriginal)
        .or_else(|| exif_ascii(&ex, exif::Tag::DateTimeDigitized))
        .or_else(|| exif_ascii(&ex, exif::Tag::DateTime))?;
    parse_exif_datetime(&dt_str, None)
}

pub(crate) fn parse_exif_and_orientation(
    raw: &[u8],
) -> (Option<image::metadata::Orientation>, ExtractedMeta) {
    let mut meta = ExtractedMeta::default();
    let Ok(ex) = exif::Reader::new().read_from_container(&mut Cursor::new(raw)) else {
        return (None, meta);
    };

    let orientation = ex
        .get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .and_then(|v| u8::try_from(v).ok())
        .and_then(image::metadata::Orientation::from_exif);

    meta.camera_make = exif_ascii(&ex, exif::Tag::Make);
    meta.camera_model = exif_ascii(&ex, exif::Tag::Model);
    meta.lens_model = exif_ascii(&ex, exif::Tag::LensModel);
    meta.focal_length = exif_rational_f64(&ex, exif::Tag::FocalLength)
        .filter(|&v| v > 0.0 && v.is_finite())
        .map(|v| format!("{}mm", format_num_trimmed(v)));
    meta.aperture = exif_rational_f64(&ex, exif::Tag::FNumber)
        .filter(|&v| v > 0.0 && v.is_finite())
        .map(|v| format!("f/{}", format_num_trimmed(v)));
    meta.shutter_speed = exif_shutter(&ex);
    meta.iso = ex
        .get_field(exif::Tag::PhotographicSensitivity, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .map(|v| v as i64);

    let offset = exif_ascii(&ex, exif::Tag::OffsetTimeOriginal)
        .or_else(|| exif_ascii(&ex, exif::Tag::OffsetTime));
    let dt_str = exif_ascii(&ex, exif::Tag::DateTimeOriginal)
        .or_else(|| exif_ascii(&ex, exif::Tag::DateTimeDigitized))
        .or_else(|| exif_ascii(&ex, exif::Tag::DateTime));
    meta.taken_at = dt_str
        .as_deref()
        .and_then(|s| parse_exif_datetime(s, offset.as_deref()));

    let lat = exif_gps_coord(&ex, exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef)
        .filter(|v| (-90.0..=90.0).contains(v));
    let lon = exif_gps_coord(&ex, exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef)
        .filter(|v| (-180.0..=180.0).contains(v));
    if let (Some(la), Some(lo)) = (lat, lon) {
        meta.gps_lat = Some(la);
        meta.gps_lon = Some(lo);
    }

    (orientation, meta)
}

/// Upserts extracted image metadata into `photo_meta` without overwriting user or AI captions.
pub async fn upsert_extracted_meta(
    db: &sqlx::SqlitePool,
    real_path: &str,
    entry: &Entry,
    meta: &ExtractedMeta,
) -> Result<(), sqlx::Error> {
    let ts = now();
    sqlx::query(
        "INSERT INTO photo_meta (
            path, size, modified_unix, width, height, dominant_color,
            taken_at, camera_make, camera_model, lens_model,
            focal_length, aperture, shutter_speed, iso, gps_lat, gps_lon, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
        ON CONFLICT(path) DO UPDATE SET
            size = excluded.size,
            modified_unix = excluded.modified_unix,
            width = excluded.width,
            height = excluded.height,
            dominant_color = excluded.dominant_color,
            taken_at = excluded.taken_at,
            camera_make = excluded.camera_make,
            camera_model = excluded.camera_model,
            lens_model = excluded.lens_model,
            focal_length = excluded.focal_length,
            aperture = excluded.aperture,
            shutter_speed = excluded.shutter_speed,
            iso = excluded.iso,
            gps_lat = excluded.gps_lat,
            gps_lon = excluded.gps_lon,
            updated_at = excluded.updated_at",
    )
    .bind(real_path)
    .bind(entry.size as i64)
    .bind(entry.modified_unix)
    .bind(meta.width)
    .bind(meta.height)
    .bind(&meta.dominant_color)
    .bind(meta.taken_at)
    .bind(&meta.camera_make)
    .bind(&meta.camera_model)
    .bind(&meta.lens_model)
    .bind(&meta.focal_length)
    .bind(&meta.aperture)
    .bind(&meta.shutter_speed)
    .bind(meta.iso)
    .bind(meta.gps_lat)
    .bind(meta.gps_lon)
    .bind(ts)
    .execute(db)
    .await?;
    Ok(())
}
