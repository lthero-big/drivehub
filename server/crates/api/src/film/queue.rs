//! Global single-render film task queue, persistence, cancellation, restart recovery,
//! double permission verification, remote mount protection (115 rate-limit stop, thumbnail
//! preference, concurrency/size/count caps), two-phase low-memory photo loading,
//! panic-safe worker isolation, and non-destructive quota enforcement.
use crate::auth::{now, Principal};
use crate::error::{ApiError, ApiResult};
use crate::film::ai::{
    normalize_caption_for_repeat_check, run_ai_copy, run_ai_director, run_ai_vision,
};
use crate::film::audio::check_ffmpeg_available;
use crate::film::compose::{recover_stale_compositions, ComposeCoordinator};
use crate::film::layout::{fill_missing_boxes, needs_frame_for_photo_boxes};
use crate::film::music::{resolve_track_for_user, ResolvedTrack};
use crate::film::picker::{
    analyze_image_features, build_rule_plan, cap_fast_template_frames, decode_embedding_blob,
    utc_to_local_wall_clock, ymd_to_unix, AnalyzedPhoto,
};
use crate::film::render::{render_plan_to_mp4, LoadedPhoto, RenderContext};
use crate::film::schema::{
    AiStageSource, FilmAiMeta, FilmPlan, FilmTemplate, LayoutKind, MusicProvenance, PhotoBoxes,
    FILM_FPS, FILM_SCHEMA_VERSION, MAX_CAPTION_CHARS, MAX_DURATION_SECS, MIN_DURATION_SECS,
    MIN_PHOTOS_REQUIRED,
};
use crate::film::templates::find_builtin_template;
use crate::film::work_cache::{
    cooldown_rate_limit_error, derive_sm_webp, FilmWorkCache, WorkPinGuard,
    DEFAULT_WORK_CACHE_MAX_BYTES,
};
use crate::gallery::ai::ResolvedAiConfig;
use crate::gallery::media::{
    compute_dominant_color, is_supported_image, parse_exif_and_orientation,
    parse_exif_wall_clock_ts, upsert_extracted_meta, ExtractedMeta, GalleryEngine, ThumbSize,
};
use crate::mount_guard::{is_p115_kind, with_op_kind, OpKind};
use crate::video_cover::fetch_trusted_thumbnail;
use crate::AppState;
use axum::http::StatusCode;
use drivehub_core::acl::{DOWNLOAD, READ};
use drivehub_storage::StorageError;
use futures::{stream, StreamExt};
use image::{metadata::Orientation, GenericImageView};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::{watch, Notify, Semaphore};
use utoipa::ToSchema;

pub const DEFAULT_MAX_FILMS_PER_USER: usize = 20;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const DEFAULT_MIN_FREE_DISK_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB
pub const DEFAULT_MAX_PHOTO_BYTES: u64 = 50 * 1024 * 1024; // 50 MiB per photo
pub const DEFAULT_MAX_CANDIDATES: usize = 60;
pub const DEFAULT_THUMB_PREFER_BYTES: u64 = 4 * 1024 * 1024; // 4 MiB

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
pub struct FilmConfig {
    pub films_dir: PathBuf,
    pub render_threads: usize,
    pub max_films_per_user: usize,
    pub max_total_bytes: u64,
    pub min_free_disk_bytes: u64,
    pub max_photo_bytes: u64,
    pub max_candidate_photos: usize,
    pub thumb_prefer_threshold_bytes: u64,
    pub work_cache_max_bytes: u64,
    pub ffmpeg_bin: String,
}

impl FilmConfig {
    pub fn from_env(data_dir: Option<&Path>) -> Self {
        let films_dir = data_dir.map(|d| d.join("films")).unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "drivehub-films-{}-{:x}",
                std::process::id(),
                rand::random::<u32>()
            ))
        });
        let default_threads = std::thread::available_parallelism()
            .map(|n| n.get().min(4))
            .unwrap_or(4);
        let render_threads = env_usize("DRIVEHUB_FILM_THREADS")
            .unwrap_or(default_threads)
            .clamp(1, 8);
        let max_films_per_user = env_usize("DRIVEHUB_FILM_MAX_PER_USER")
            .unwrap_or(DEFAULT_MAX_FILMS_PER_USER)
            .clamp(1, 500);
        let max_total_bytes = env_u64("DRIVEHUB_FILM_MAX_TOTAL_BYTES")
            .unwrap_or(DEFAULT_MAX_TOTAL_BYTES)
            .max(1024 * 1024);
        let min_free_disk_bytes =
            env_u64("DRIVEHUB_FILM_MIN_FREE_DISK_BYTES").unwrap_or(DEFAULT_MIN_FREE_DISK_BYTES);
        let max_photo_bytes = env_u64("DRIVEHUB_FILM_MAX_PHOTO_BYTES")
            .unwrap_or(DEFAULT_MAX_PHOTO_BYTES)
            .max(1024 * 1024);
        let max_candidate_photos = env_usize("DRIVEHUB_FILM_MAX_CANDIDATES")
            .unwrap_or(DEFAULT_MAX_CANDIDATES)
            .clamp(20, 200);
        let thumb_prefer_threshold_bytes =
            env_u64("DRIVEHUB_FILM_THUMB_THRESHOLD_BYTES").unwrap_or(DEFAULT_THUMB_PREFER_BYTES);
        let work_cache_max_bytes =
            env_u64("DRIVEHUB_FILM_WORK_CACHE_MAX_BYTES").unwrap_or(DEFAULT_WORK_CACHE_MAX_BYTES);
        let ffmpeg_bin = std::env::var("DRIVEHUB_FFMPEG_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "ffmpeg".into());

        Self {
            films_dir,
            render_threads,
            max_films_per_user,
            max_total_bytes,
            min_free_disk_bytes,
            max_photo_bytes,
            max_candidate_photos,
            thumb_prefer_threshold_bytes,
            work_cache_max_bytes,
            ffmpeg_bin,
        }
    }

    pub fn outputs_dir(&self) -> PathBuf {
        self.films_dir.join("outputs")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.films_dir.join("tmp")
    }

    pub fn music_dir(&self) -> PathBuf {
        self.films_dir.join("music")
    }

    pub fn music_cache_dir(&self) -> PathBuf {
        self.films_dir.join("music_cache")
    }

    pub fn work_images_dir(&self) -> PathBuf {
        self.films_dir.join("work_images")
    }
}

/// Persisted payload stored in `film_jobs.plan_json` covering both pending-auto-pick jobs
/// (before candidate photos are analyzed) and materialized `FilmPlan`s.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum StoredJobPlan {
    /// Initial auto-pick (or template/seed-changed rerender) request waiting for worker execution;
    /// replaced with `Materialized` once photos are fetched & planned.
    PendingAutoPick {
        seed: u64,
        template: FilmTemplate,
        music_id: String,
        candidate_paths: Vec<String>,
        /// Optional `"YYYY-MM"` wall-clock month filter applied after Phase-1 EXIF analysis so
        /// `POST /api/films` never reads remote photo bytes synchronously during creation.
        #[serde(default)]
        month_filter: Option<String>,
        #[serde(default)]
        photo_boxes: HashMap<String, PhotoBoxes>,
        #[serde(default)]
        caption_overrides: HashMap<String, CaptionOverride>,
        #[serde(default)]
        explicit_order: bool,
        /// `None` = auto (use AI when configured, fall back cleanly to rules); `Some(false)` = rule-only; `Some(true)` = attempt AI with fallback notice.
        #[serde(default)]
        use_ai: Option<bool>,
        /// When true (e.g. `rerender_mode == selection_only`), preserve provided/existing captions instead of regenerating via AI.
        #[serde(default)]
        ai_skip_copy: bool,
        /// Marks templates created via `POST /api/films/templates/design` for provenance tracking.
        #[serde(default)]
        template_is_ai: bool,
        /// Preserved copywriting provenance when rerendering with existing captions (e.g. `selection_only`).
        #[serde(default)]
        inherited_copy_source: Option<AiStageSource>,
        /// Preserved vision provenance when reusing existing AI vision boxes across rerenders.
        #[serde(default)]
        inherited_vision_source: Option<AiStageSource>,
        /// Models recorded on the parent film when inheriting AI copy or vision results.
        #[serde(default)]
        inherited_models: Vec<String>,
    },
    /// Copy-only rerender (`rerender_mode == copy_only`): keeps exact selected photos, order,
    /// boxes, template, and music while regenerating captions & fancy styles.
    PendingCopyRegen {
        base_plan: Box<FilmPlan>,
        seed: u64,
        #[serde(default)]
        use_ai: Option<bool>,
        #[serde(default)]
        explicit_captions: HashMap<String, CaptionOverride>,
    },
    /// Complete deterministic plan (preserved after render so editing captions / swapping photos
    /// can re-render from the exact same recipe).
    Materialized(Box<FilmPlan>),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptionOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<crate::film::schema::TextStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<crate::film::schema::TextColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deco: Option<crate::film::schema::DecoKind>,
}

/// Unified caption override validator used by BOTH create and rerender endpoints:
/// rejects unknown slot IDs, texts exceeding the slot's `max_chars` (capped at `MAX_CAPTION_CHARS`),
/// and control/newline characters.
pub fn validate_caption_overrides(
    template: &FilmTemplate,
    overrides: &HashMap<String, CaptionOverride>,
) -> Result<(), String> {
    let slot_map: HashMap<&str, &crate::film::schema::CaptionSlotSpec> = template
        .caption_slots
        .iter()
        .map(|s| (s.id.as_str(), s))
        .collect();

    for (id, ov) in overrides {
        let Some(slot) = slot_map.get(id.as_str()) else {
            return Err(format!("文案编号 `{id}` 在模板 `{}` 中不存在", template.id));
        };
        if let Some(ref text) = ov.text {
            let max_c = slot.max_chars.min(MAX_CAPTION_CHARS);
            let len = text.chars().count();
            if len > max_c {
                return Err(format!(
                    "文案 `{id}` 长度为 {len} 字，超过该位置上限 {max_c} 字"
                ));
            }
            if text.chars().any(|c| c.is_control()) {
                return Err(format!("文案 `{id}` 不能包含换行或控制字符"));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FilmJobRow {
    pub id: i64,
    pub owner_id: i64,
    pub source_job_id: Option<i64>,
    pub title: String,
    pub template_id: String,
    pub music_id: String,
    pub status: String,
    pub stage: String,
    pub progress: f64,
    pub attempt_count: i64,
    pub plan_json: String,
    pub output_path: Option<String>,
    pub output_size: Option<i64>,
    pub duration_secs: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<f64>,
    pub loudness_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub updated_at: i64,
}

/// RAII temporary directory guard that deletes the temp directory on drop (success, error, cancel, panic).
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn is_false_bool(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct FilmDirIndexStatus {
    pub path: String,
    pub running: bool,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    /// True when indexing halted early due to upstream rate-limiting (e.g. 115 cooldown).
    #[serde(default, skip_serializing_if = "is_false_bool")]
    pub rate_limited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

enum CreateIdemState {
    InFlight(watch::Receiver<Option<i64>>),
    Ready(i64, i64),
}

pub enum CreateIdemSlot {
    Existing(i64),
    Leader(CreateIdemGuard),
}

pub struct CreateIdemGuard {
    map: Arc<Mutex<HashMap<(i64, String), CreateIdemState>>>,
    owner_id: i64,
    key: String,
    tx: Option<watch::Sender<Option<i64>>>,
    committed: bool,
}

impl CreateIdemGuard {
    pub fn commit(mut self, job_id: i64) {
        self.committed = true;
        let now_ts = now();
        {
            let mut m = self.map.lock().unwrap();
            m.retain(|_, st| match st {
                CreateIdemState::InFlight(_) => true,
                CreateIdemState::Ready(_, ts) => now_ts - *ts <= 600,
            });
            m.insert(
                (self.owner_id, self.key.clone()),
                CreateIdemState::Ready(job_id, now_ts),
            );
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(job_id));
        }
    }
}

impl Drop for CreateIdemGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        {
            let mut m = self.map.lock().unwrap();
            if matches!(
                m.get(&(self.owner_id, self.key.clone())),
                Some(CreateIdemState::InFlight(_))
            ) {
                m.remove(&(self.owner_id, self.key.clone()));
            }
        }
        // Dropping `self.tx` closes the watch channel so every waiting follower wakes immediately
        // with zero possibility of a lost wakeup.
        drop(self.tx.take());
    }
}

/// Global film rendering engine & single-concurrency queue coordinator.
pub struct FilmEngine {
    cfg: Mutex<FilmConfig>,
    notify: Notify,
    active_cancels: Mutex<HashMap<i64, Arc<AtomicBool>>>,
    /// Strict 1-at-a-time decode gate so multiple huge (12MP/48MP) photos are never decoded in RAM simultaneously.
    decode_sem: Arc<Semaphore>,
    /// Shared working-image (`<= 2560px` WebP q=85) & 115-safe thumbnail cache/coordinator.
    work_cache: Arc<FilmWorkCache>,
    /// Single-flight idempotency coordinator for on-demand AI music composition.
    compose_coord: Arc<ComposeCoordinator>,
    /// Atomic single-flight create-film idempotency map `(owner_id, key) -> InFlight | Ready(job_id, ts)`
    /// preventing duplicate render jobs under concurrent requests and rapid double-clicks.
    create_idempotency: Arc<Mutex<HashMap<(i64, String), CreateIdemState>>>,
    /// Background private directory EXIF/thumbnail indexing status keyed by normalized real directory path.
    dir_indexes: Arc<Mutex<HashMap<String, FilmDirIndexStatus>>>,
    /// Optional test hook pausing right after a job enters `running` (used for deterministic concurrency/cancel tests).
    test_hold_before_fetch: Mutex<Option<Duration>>,
}

impl FilmEngine {
    pub fn new(data_dir: Option<&Path>) -> Arc<Self> {
        Self::with_config(FilmConfig::from_env(data_dir))
    }

    pub fn with_config(cfg: FilmConfig) -> Arc<Self> {
        let decode_sem = Arc::new(Semaphore::new(1));
        let work_cache = FilmWorkCache::new(
            cfg.work_images_dir(),
            cfg.work_cache_max_bytes,
            Arc::clone(&decode_sem),
        );
        Arc::new(Self {
            cfg: Mutex::new(cfg),
            notify: Notify::new(),
            active_cancels: Mutex::new(HashMap::new()),
            decode_sem,
            work_cache,
            compose_coord: Arc::new(ComposeCoordinator::default()),
            create_idempotency: Arc::new(Mutex::new(HashMap::new())),
            dir_indexes: Arc::new(Mutex::new(HashMap::new())),
            test_hold_before_fetch: Mutex::new(None),
        })
    }

    pub fn work_cache(&self) -> &Arc<FilmWorkCache> {
        &self.work_cache
    }

    /// Atomically acquires a create-film idempotency slot for `(owner_id, key)`:
    /// - If a job was already created within the 10-minute TTL, returns `Existing(job_id)`.
    /// - If another concurrent request holds the same key in flight, awaits its completion and
    ///   returns `Existing(job_id)` if it succeeded (or retries as leader if it failed).
    /// - Otherwise atomically reserves `InFlight` and returns `Leader(guard)`; dropping the guard
    ///   without calling `guard.commit(job_id)` automatically releases the reservation.
    pub async fn acquire_create_idempotency(&self, owner_id: i64, key: &str) -> CreateIdemSlot {
        let map_key = (owner_id, key.to_string());
        loop {
            let mut wait_rx = {
                let now_ts = now();
                let mut m = self.create_idempotency.lock().unwrap();
                m.retain(|_, st| match st {
                    CreateIdemState::InFlight(_) => true,
                    CreateIdemState::Ready(_, ts) => now_ts - *ts <= 600,
                });
                match m.get(&map_key) {
                    Some(CreateIdemState::Ready(job_id, _)) => {
                        return CreateIdemSlot::Existing(*job_id);
                    }
                    Some(CreateIdemState::InFlight(rx)) => rx.clone(),
                    None => {
                        let (tx, rx) = watch::channel(None);
                        m.insert(map_key.clone(), CreateIdemState::InFlight(rx));
                        return CreateIdemSlot::Leader(CreateIdemGuard {
                            map: Arc::clone(&self.create_idempotency),
                            owner_id,
                            key: key.to_string(),
                            tx: Some(tx),
                            committed: false,
                        });
                    }
                }
            };
            // Check current value first, then await change — `watch` guarantees zero lost wakeups
            // even if the leader commits or drops between releasing the mutex and awaiting here.
            loop {
                if let Some(job_id) = *wait_rx.borrow() {
                    return CreateIdemSlot::Existing(job_id);
                }
                if wait_rx.changed().await.is_err() {
                    // Leader dropped without committing (or committed just before drop); re-check map.
                    break;
                }
            }
        }
    }

    /// Returns the private directory indexing status for a normalized real directory path.
    pub fn dir_index_status(&self, full_dir: &str) -> Option<FilmDirIndexStatus> {
        let key = full_dir.trim_end_matches('/');
        let key = if key.is_empty() { "/" } else { key };
        self.dir_indexes.lock().unwrap().get(key).cloned()
    }

    /// Starts (or returns existing active) private EXIF + thumbnail indexing for photos directly
    /// inside `full_dir` WITHOUT creating or exposing any public gallery.
    /// - Remote mounts with thumbnails use provider thumbnail + 64 KiB EXIF header peek (0 full reads!).
    /// - Local mounts (or remote mounts without thumbnails) read original ONCE into the shared
    ///   working-image cache (populating `work` + `sm` + `photo_meta`).
    /// - Respects 115 pacing (`acquire_cover_slot`) and stops immediately without auto-retry on
    ///   the first rate-limit / cooldown hit.
    pub fn start_dir_index(
        &self,
        st: AppState,
        full_dir: String,
        visible_path: String,
        mount: Arc<crate::vfs::Mount>,
        base_rel: String,
        entries: Vec<drivehub_storage::Entry>,
    ) -> FilmDirIndexStatus {
        let key = full_dir.trim_end_matches('/').to_string();
        let key = if key.is_empty() { "/".to_string() } else { key };
        let total = entries.len();
        {
            let mut m = self.dir_indexes.lock().unwrap();
            if let Some(cur) = m.get(&key) {
                if cur.running {
                    return cur.clone();
                }
            }
            let init = FilmDirIndexStatus {
                path: visible_path.clone(),
                running: total > 0,
                total,
                done: 0,
                failed: 0,
                rate_limited: false,
                error_message: None,
                retry_after_secs: None,
            };
            m.insert(key.clone(), init.clone());
            if total == 0 {
                return init;
            }
        }

        let dir_indexes = Arc::clone(&self.dir_indexes);
        let work_cache = Arc::clone(&self.work_cache);
        let max_photo_bytes = self.config().max_photo_bytes;
        let key_c = key.clone();
        let is_p115 = is_p115_kind(&mount.cfg.kind);
        let conc = if is_p115 { 1 } else { 2 };
        let stop_flag = Arc::new(AtomicBool::new(false));

        tokio::spawn(async move {
            with_op_kind(OpKind::Background, async move {
                let prefix = if key_c == "/" {
                    "/".to_string()
                } else {
                    format!("{}/", key_c.trim_end_matches('/'))
                };

                if conc == 1 {
                    for entry in entries {
                        if stop_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        if mount.runtime.is_in_cooldown() {
                            let err = cooldown_rate_limit_error(&mount);
                            stop_flag.store(true, Ordering::SeqCst);
                            let mut m = dir_indexes.lock().unwrap();
                            if let Some(s) = m.get_mut(&key_c) {
                                s.rate_limited = true;
                                s.error_message = Some(err.message);
                                s.retry_after_secs = err.retry_after_secs;
                            }
                            break;
                        }
                        let real_path = format!("{prefix}{}", entry.name);
                        let driver_rel = if base_rel.is_empty() {
                            entry.name.clone()
                        } else {
                            format!("{}/{}", base_rel.trim_end_matches('/'), entry.name)
                        };
                        match index_one_photo(
                            &st,
                            &work_cache,
                            &real_path,
                            Arc::clone(&mount),
                            &driver_rel,
                            &entry,
                            max_photo_bytes,
                        )
                        .await
                        {
                            Ok(()) => {
                                let mut m = dir_indexes.lock().unwrap();
                                if let Some(s) = m.get_mut(&key_c) {
                                    s.done += 1;
                                }
                            }
                            Err(err) if err.status == StatusCode::TOO_MANY_REQUESTS => {
                                stop_flag.store(true, Ordering::SeqCst);
                                let mut m = dir_indexes.lock().unwrap();
                                if let Some(s) = m.get_mut(&key_c) {
                                    s.failed += 1;
                                    s.rate_limited = true;
                                    s.error_message = Some(err.message);
                                    s.retry_after_secs = err.retry_after_secs;
                                }
                                break;
                            }
                            Err(_) => {
                                let mut m = dir_indexes.lock().unwrap();
                                if let Some(s) = m.get_mut(&key_c) {
                                    s.failed += 1;
                                }
                            }
                        }
                    }
                } else {
                    stream::iter(entries)
                        .map(|entry| {
                            let st = st.clone();
                            let mount = Arc::clone(&mount);
                            let work_cache = Arc::clone(&work_cache);
                            let dir_indexes = Arc::clone(&dir_indexes);
                            let stop_flag = Arc::clone(&stop_flag);
                            let key_c = key_c.clone();
                            let real_path = format!("{prefix}{}", entry.name);
                            let driver_rel = if base_rel.is_empty() {
                                entry.name.clone()
                            } else {
                                format!("{}/{}", base_rel.trim_end_matches('/'), entry.name)
                            };
                            async move {
                                if stop_flag.load(Ordering::SeqCst) {
                                    return;
                                }
                                if mount.runtime.is_in_cooldown() {
                                    let err = cooldown_rate_limit_error(&mount);
                                    stop_flag.store(true, Ordering::SeqCst);
                                    let mut m = dir_indexes.lock().unwrap();
                                    if let Some(s) = m.get_mut(&key_c) {
                                        s.rate_limited = true;
                                        s.error_message = Some(err.message);
                                        s.retry_after_secs = err.retry_after_secs;
                                    }
                                    return;
                                }
                                match index_one_photo(
                                    &st,
                                    &work_cache,
                                    &real_path,
                                    mount,
                                    &driver_rel,
                                    &entry,
                                    max_photo_bytes,
                                )
                                .await
                                {
                                    Ok(()) => {
                                        let mut m = dir_indexes.lock().unwrap();
                                        if let Some(s) = m.get_mut(&key_c) {
                                            s.done += 1;
                                        }
                                    }
                                    Err(err) if err.status == StatusCode::TOO_MANY_REQUESTS => {
                                        stop_flag.store(true, Ordering::SeqCst);
                                        let mut m = dir_indexes.lock().unwrap();
                                        if let Some(s) = m.get_mut(&key_c) {
                                            s.failed += 1;
                                            s.rate_limited = true;
                                            s.error_message = Some(err.message);
                                            s.retry_after_secs = err.retry_after_secs;
                                        }
                                    }
                                    Err(_) => {
                                        let mut m = dir_indexes.lock().unwrap();
                                        if let Some(s) = m.get_mut(&key_c) {
                                            s.failed += 1;
                                        }
                                    }
                                }
                            }
                        })
                        .buffer_unordered(conc)
                        .collect::<Vec<()>>()
                        .await;
                }

                let mut m = dir_indexes.lock().unwrap();
                if let Some(s) = m.get_mut(&key_c) {
                    s.running = false;
                }
            })
            .await;
        });

        self.dir_indexes.lock().unwrap().get(&key).cloned().unwrap()
    }

    pub fn cover_abs_path(&self, job_id: i64) -> PathBuf {
        self.config()
            .outputs_dir()
            .join(format!("film_{job_id}.cover.jpg"))
    }

    pub fn compose_coord(&self) -> &Arc<ComposeCoordinator> {
        &self.compose_coord
    }

    pub fn config(&self) -> FilmConfig {
        self.cfg.lock().unwrap().clone()
    }

    pub fn set_config(&self, cfg: FilmConfig) {
        self.work_cache
            .reconfigure(cfg.work_images_dir(), cfg.work_cache_max_bytes);
        *self.cfg.lock().unwrap() = cfg;
    }

    pub fn set_test_hold(&self, d: Option<Duration>) {
        *self.test_hold_before_fetch.lock().unwrap() = d;
    }

    /// Cleans stale temporary files & recovers interrupted `running` jobs on startup,
    /// then spawns the single global worker loop.
    pub async fn start(self: &Arc<Self>, st: AppState) -> sqlx::Result<u64> {
        let cfg = self.config();
        let _ = std::fs::remove_dir_all(cfg.tmp_dir());
        let _ = std::fs::create_dir_all(cfg.outputs_dir());
        let _ = std::fs::create_dir_all(cfg.tmp_dir());
        let _ = std::fs::create_dir_all(cfg.work_images_dir());
        self.work_cache.sweep_stale_tmp();

        let recovered = recover_interrupted_jobs(&st.db).await?;
        if let Err(e) = recover_stale_compositions(&st.db).await {
            tracing::warn!(error = %e, "recover_stale_compositions failed on startup");
        }
        let me = Arc::clone(self);
        tokio::spawn(async move {
            me.worker_loop(st).await;
        });
        if recovered > 0 {
            self.notify.notify_one();
        }
        Ok(recovered)
    }

    pub fn wake_worker(&self) {
        self.notify.notify_one();
    }

    /// Computes live 1-based queue position for a `queued` job (`None` for non-queued jobs).
    pub async fn queue_position(
        &self,
        db: &sqlx::SqlitePool,
        job_id: i64,
        status: &str,
    ) -> Option<usize> {
        if status != "queued" {
            return None;
        }
        let pos: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM film_jobs WHERE status = 'queued' AND id <= ?",
        )
        .bind(job_id)
        .fetch_one(db)
        .await
        .unwrap_or(1);
        Some(pos.max(1) as usize)
    }

    /// Enforces retention limits WITHOUT auto-deleting any user films: rejects creation cleanly
    /// when user film count or global film storage cap is reached.
    pub async fn check_retention_limits(
        &self,
        db: &sqlx::SqlitePool,
        owner_id: i64,
    ) -> ApiResult<()> {
        let cfg = self.config();
        let user_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM film_jobs WHERE owner_id = ? AND status IN ('queued', 'running', 'done')",
        )
        .bind(owner_id)
        .fetch_one(db)
        .await?;
        if user_count as usize >= cfg.max_films_per_user {
            return Err(ApiError(
                StatusCode::INSUFFICIENT_STORAGE,
                format!(
                    "您的成片数量已达上限（最多保留 {} 条），请先删除不需要的成片后再创建",
                    cfg.max_films_per_user
                ),
            ));
        }

        let total_bytes: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(output_size), 0) FROM film_jobs WHERE status = 'done'",
        )
        .fetch_one(db)
        .await?;
        if total_bytes as u64 >= cfg.max_total_bytes {
            let max_mb = cfg.max_total_bytes / (1024 * 1024);
            return Err(ApiError(
                StatusCode::INSUFFICIENT_STORAGE,
                format!(
                    "服务器成片总占用已达上限（{} MiB），请先删除旧成片后再创建",
                    max_mb
                ),
            ));
        }
        Ok(())
    }

    /// Cancels a queued or running job. Returns `true` if cancellation was triggered.
    pub async fn cancel_job(&self, db: &sqlx::SqlitePool, job_id: i64) -> ApiResult<bool> {
        let ts = now();
        let r = sqlx::query(
            "UPDATE film_jobs SET status='cancelled', stage='cancelled', error_code='cancelled', error_message='任务已取消', finished_at=?, updated_at=? WHERE id=? AND status='queued'",
        )
        .bind(ts)
        .bind(ts)
        .bind(job_id)
        .execute(db)
        .await?;
        if r.rows_affected() > 0 {
            return Ok(true);
        }

        let signalled = {
            let map = self.active_cancels.lock().unwrap();
            if let Some(flag) = map.get(&job_id) {
                flag.store(true, Ordering::SeqCst);
                true
            } else {
                false
            }
        };
        if signalled {
            let _ = sqlx::query(
                "UPDATE film_jobs SET status='cancelled', stage='cancelled', error_code='cancelled', error_message='任务已取消', finished_at=?, updated_at=? WHERE id=? AND status='running'",
            )
            .bind(ts)
            .bind(ts)
            .bind(job_id)
            .execute(db)
            .await;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn output_abs_path(&self, rel: &str) -> Option<PathBuf> {
        if rel.contains("..") || rel.starts_with('/') || rel.contains('\\') {
            return None;
        }
        Some(self.config().outputs_dir().join(rel))
    }

    async fn worker_loop(self: Arc<Self>, st: AppState) {
        loop {
            match self.claim_next(&st.db).await {
                Ok(Some(job)) => {
                    let cancel_flag = Arc::new(AtomicBool::new(false));
                    {
                        self.active_cancels
                            .lock()
                            .unwrap()
                            .insert(job.id, Arc::clone(&cancel_flag));
                    }

                    // Run each job inside an isolated spawned task so a panic in preparation
                    // or rendering only fails THIS job and never stops the global queue.
                    let me = Arc::clone(&self);
                    let st_run = st.clone();
                    let job_run = job.clone();
                    let cf_run = Arc::clone(&cancel_flag);
                    let res = match tokio::spawn(async move {
                        me.execute_job(&st_run, &job_run, cf_run).await
                    })
                    .await
                    {
                        Ok(r) => r,
                        Err(e) => {
                            tracing::error!(job_id = job.id, error = %e, "film job panicked");
                            Err(FilmExecErr::fail(
                                "internal_error",
                                "渲染任务发生内部异常，已终止该任务，请重试",
                            ))
                        }
                    };

                    {
                        self.active_cancels.lock().unwrap().remove(&job.id);
                    }

                    match res {
                        Ok(done) => {
                            if cancel_flag.load(Ordering::SeqCst) {
                                let _ = tokio::fs::remove_file(&done.abs_output_path).await;
                                let _ = mark_job_cancelled(&st.db, job.id).await;
                            } else {
                                let _ = sqlx::query(
                                    "UPDATE film_jobs SET status='done', stage='done', progress=1.0,
                                     plan_json=?, output_path=?, output_size=?, duration_secs=?,
                                     width=?, height=?, fps=?, loudness_lufs=?, true_peak_dbtp=?,
                                     error_code=NULL, error_message=NULL, finished_at=?, updated_at=?
                                     WHERE id=? AND status='running'",
                                )
                                .bind(done.plan_json)
                                .bind(done.rel_output_path)
                                .bind(done.output_size as i64)
                                .bind(done.duration_secs)
                                .bind(done.width as i64)
                                .bind(done.height as i64)
                                .bind(done.fps)
                                .bind(done.loudness_lufs)
                                .bind(done.true_peak_dbtp)
                                .bind(now())
                                .bind(now())
                                .bind(job.id)
                                .execute(&st.db)
                                .await;
                            }
                        }
                        Err(FilmExecErr::Cancelled) => {
                            self.cleanup_failed_output(job.owner_id, job.id).await;
                            let _ = mark_job_cancelled(&st.db, job.id).await;
                        }
                        Err(FilmExecErr::Failed { code, message }) => {
                            self.cleanup_failed_output(job.owner_id, job.id).await;
                            let ts = now();
                            let _ = sqlx::query(
                                "UPDATE film_jobs SET status='failed', stage='failed', error_code=?, error_message=?, finished_at=?, updated_at=? WHERE id=? AND status='running'",
                            )
                            .bind(code)
                            .bind(message)
                            .bind(ts)
                            .bind(ts)
                            .bind(job.id)
                            .execute(&st.db)
                            .await;
                        }
                    }
                }
                Ok(None) => {
                    let _ =
                        tokio::time::timeout(Duration::from_secs(2), self.notify.notified()).await;
                }
                Err(e) => {
                    tracing::error!(error = %e, "film queue claim failed");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }

    async fn claim_next(&self, db: &sqlx::SqlitePool) -> sqlx::Result<Option<FilmJobRow>> {
        let ts = now();
        sqlx::query_as(
            "UPDATE film_jobs
             SET status='running', stage='preparing', progress=0.0, attempt_count=attempt_count+1, started_at=?, updated_at=?
             WHERE id = (SELECT id FROM film_jobs WHERE status='queued' ORDER BY id ASC LIMIT 1)
             RETURNING *",
        )
        .bind(ts)
        .bind(ts)
        .fetch_optional(db)
        .await
    }

    async fn cleanup_failed_output(&self, owner_id: i64, job_id: i64) {
        let p = self
            .config()
            .outputs_dir()
            .join(owner_id.to_string())
            .join(format!("{job_id}.mp4"));
        let _ = tokio::fs::remove_file(p).await;
    }

    async fn execute_job(
        &self,
        st: &AppState,
        job: &FilmJobRow,
        cancel_flag: Arc<AtomicBool>,
    ) -> Result<DoneJobPayload, FilmExecErr> {
        let cfg = self.config();

        // Optional deterministic pause hook for integration tests (cancel / queue position).
        let hold = *self.test_hold_before_fetch.lock().unwrap();
        if let Some(d) = hold {
            let mut waited = Duration::ZERO;
            while waited < d {
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }
                let step = Duration::from_millis(25).min(d - waited);
                tokio::time::sleep(step).await;
                waited += step;
            }
        }

        if cancel_flag.load(Ordering::SeqCst) {
            return Err(FilmExecErr::Cancelled);
        }

        // 1. Create per-job temp directory with RAII cleanup guard.
        let job_tmp = cfg
            .tmp_dir()
            .join(format!("job-{}-{:08x}", job.id, rand::random::<u32>()));
        std::fs::create_dir_all(&job_tmp).map_err(|e| {
            tracing::warn!(error = %e, "create job temp dir failed");
            if e.raw_os_error() == Some(libc::ENOSPC) {
                FilmExecErr::fail(
                    "disk_full",
                    "服务器磁盘空间已满，无法创建临时目录，请清理空间后重试",
                )
            } else {
                FilmExecErr::fail("io_error", "无法创建渲染临时目录，请检查存储目录权限")
            }
        })?;
        let _tmp_guard = TempDirGuard(job_tmp.clone());
        let mut pinned_work: Vec<WorkPinGuard> = Vec::new();

        // 2. Check free disk space BEFORE heavy work.
        check_free_disk_space(&cfg.films_dir, cfg.min_free_disk_bytes)?;

        // 3. Check ffmpeg availability.
        check_ffmpeg_available(&cfg.ffmpeg_bin)
            .await
            .map_err(|m| FilmExecErr::fail("ffmpeg_missing", m))?;

        // 4. Reload owner user & build fresh Principal for render-time permission re-check.
        let owner_principal = load_owner_principal(st, job.owner_id).await?;

        // 5. Parse stored plan.
        let stored: StoredJobPlan = serde_json::from_str(&job.plan_json).map_err(|e| {
            tracing::warn!(job_id = job.id, error = %e, "invalid stored film plan json");
            FilmExecErr::fail("invalid_plan", "任务方案数据损坏，请重新创建任务")
        })?;

        let _ = update_job_stage(&st.db, job.id, "fetching", 0.05).await;

        let (plan, resolved_track, loaded_photos) = match stored {
            StoredJobPlan::PendingAutoPick {
                seed,
                template,
                music_id,
                candidate_paths,
                month_filter,
                photo_boxes,
                caption_overrides,
                explicit_order,
                use_ai,
                ai_skip_copy,
                template_is_ai,
                inherited_copy_source,
                inherited_vision_source,
                inherited_models,
            } => {
                validate_caption_overrides(&template, &caption_overrides)
                    .map_err(|m| FilmExecErr::fail("invalid_caption", m))?;

                let month_bounds = month_filter
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(parse_month_bounds)
                    .transpose()
                    .map_err(|e| FilmExecErr::fail("invalid_month", e.message))?;

                let track = resolve_track_for_user(
                    &cfg.music_dir(),
                    &cfg.music_cache_dir(),
                    &cfg.ffmpeg_bin,
                    &music_id,
                    Some(job.owner_id),
                    owner_principal.is_admin(),
                )
                .map_err(|m| FilmExecErr::fail("music_not_found", m))?;

                let ai_cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await.ok();
                let want_ai = match use_ai {
                    Some(false) => false,
                    Some(true) => true,
                    None => ai_cfg.as_ref().is_some_and(|c| c.film_configured()),
                };

                // Phase 1: Analyze all candidates using work cache / gallery cache / remote thumb
                // (never reading originals for unselected remote photos that have thumbnails),
                // decoding 1-at-a-time under `decode_sem` and dropping full-res immediately.
                let fetched = fetch_and_analyze_candidates(
                    st,
                    &owner_principal,
                    &cfg,
                    &self.work_cache,
                    &mut pinned_work,
                    &candidate_paths,
                    month_bounds,
                    &photo_boxes,
                    &self.decode_sem,
                    &cancel_flag,
                )
                .await?;

                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }

                let _ = update_job_stage(&st.db, job.id, "selecting", 0.12).await;

                let mut ai_meta = build_initial_ai_meta(&template, &track.meta, template_is_ai);
                let mut models_seen: HashSet<String> = HashSet::new();
                let mut record_model = |m: &str, meta: &mut FilmAiMeta| {
                    if !m.is_empty() && models_seen.insert(m.to_string()) {
                        meta.models_used.push(m.to_string());
                    }
                };

                // Stage A: AI Director (选片编排) with 1 repair round and graceful rule fallback.
                let mut active_template = template.clone();
                let mut output = if want_ai && !explicit_order {
                    match ai_cfg.as_ref() {
                        Some(acfg) => {
                            match run_ai_director(
                                &st.db,
                                acfg,
                                &fetched.analyzed,
                                &template,
                                &track.meta,
                                seed,
                            )
                            .await
                            {
                                Ok(dir_res) => {
                                    for st_item in &dir_res.stats {
                                        ai_meta.total_estimated_cost_usd += st_item.cost_usd;
                                        record_model(&st_item.model, &mut ai_meta);
                                    }
                                    ai_meta.director = AiStageSource::Ai;
                                    active_template = dir_res.template;
                                    let mut ordered_candidates: Vec<AnalyzedPhoto> = dir_res
                                        .ordered_candidate_indices
                                        .iter()
                                        .map(|&ci| {
                                            let mut p = fetched.analyzed[ci].clone();
                                            if dir_res.framed_candidate_indices.contains(&ci) {
                                                p.force_frame = true;
                                            }
                                            p
                                        })
                                        .collect();
                                    // Preserve any remaining candidates at the end so `candidate_paths` keeps full pool.
                                    let chosen_set: HashSet<usize> =
                                        dir_res.ordered_candidate_indices.iter().copied().collect();
                                    for (ci, ap) in fetched.analyzed.iter().enumerate() {
                                        if !chosen_set.contains(&ci) {
                                            ordered_candidates.push(ap.clone());
                                        }
                                    }
                                    build_rule_plan(
                                        &ordered_candidates,
                                        &active_template,
                                        &track.meta,
                                        seed,
                                        fetched.skipped_corrupt.clone(),
                                        true,
                                    )
                                    .map_err(|m| FilmExecErr::fail("insufficient_photos", m))?
                                }
                                Err(err) => {
                                    ai_meta.total_estimated_cost_usd += err.incurred_cost_usd;
                                    for m in &err.models {
                                        record_model(m, &mut ai_meta);
                                    }
                                    ai_meta.director = AiStageSource::RuleFallback;
                                    ai_meta.notices.push(format!(
                                        "AI 选片编排未成功（{}），已自动改用规则选片",
                                        err.user_message()
                                    ));
                                    build_rule_plan(
                                        &fetched.analyzed,
                                        &template,
                                        &track.meta,
                                        seed,
                                        fetched.skipped_corrupt.clone(),
                                        false,
                                    )
                                    .map_err(|m| FilmExecErr::fail("insufficient_photos", m))?
                                }
                            }
                        }
                        None => {
                            ai_meta.director = AiStageSource::RuleFallback;
                            ai_meta
                                .notices
                                .push("未能读取 AI 配置，已自动改用规则选片".into());
                            build_rule_plan(
                                &fetched.analyzed,
                                &template,
                                &track.meta,
                                seed,
                                fetched.skipped_corrupt.clone(),
                                false,
                            )
                            .map_err(|m| FilmExecErr::fail("insufficient_photos", m))?
                        }
                    }
                } else {
                    ai_meta.director = if explicit_order {
                        AiStageSource::Manual
                    } else {
                        AiStageSource::RuleOnly
                    };
                    build_rule_plan(
                        &fetched.analyzed,
                        &template,
                        &track.meta,
                        seed,
                        fetched.skipped_corrupt.clone(),
                        explicit_order,
                    )
                    .map_err(|m| FilmExecErr::fail("insufficient_photos", m))?
                };

                // Preserve ALL candidate paths and only caller/inherited explicit boxes (never
                // leaking heuristic Phase-1 boxes into `candidate_boxes`, so rerenders can tell
                // which photos already have real AI/manual boxes vs still need AI vision).
                output.plan.candidate_paths =
                    fetched.analyzed.iter().map(|a| a.path.clone()).collect();
                output.plan.candidate_boxes = photo_boxes.clone();

                // Phase 2: Load ONLY the selected 16..27 photos sequentially from the shared
                // working-image cache (`<=2560` landscape / `<=1920` portrait), reading each
                // uncached original at most once and recording any fallback-to-preview notices.
                let (mut loaded, fallback_notices) = load_selected_photos(
                    st,
                    &owner_principal,
                    &cfg,
                    &self.work_cache,
                    &mut pinned_work,
                    &mut output.plan,
                    &self.decode_sem,
                    &cancel_flag,
                    false,
                )
                .await?;
                for n in fallback_notices {
                    if !ai_meta.notices.contains(&n) {
                        ai_meta.notices.push(n);
                    }
                }

                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }

                // Stage B: AI Vision (看图) on ONLY the selected photos that lack explicit caller boxes.
                let vision_indices: Vec<usize> = output
                    .plan
                    .photos
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| !photo_boxes.contains_key(&p.path))
                    .map(|(i, _)| i)
                    .collect();

                if want_ai && !vision_indices.is_empty() {
                    if let Some(acfg) = ai_cfg.as_ref() {
                        let _ = update_job_stage(&st.db, job.id, "vision", 0.15).await;
                        let vision_refs: Vec<(usize, &image::RgbImage)> = vision_indices
                            .iter()
                            .map(|&i| (i, loaded[i].preview_or_rgb()))
                            .collect();
                        match run_ai_vision(&st.db, acfg, &vision_refs).await {
                            Ok(vis) => {
                                ai_meta.total_estimated_cost_usd += vis.stats.cost_usd;
                                record_model(&vis.stats.model, &mut ai_meta);
                                ai_meta.vision = AiStageSource::Ai;
                                for (i, raw_boxes) in vis.boxes {
                                    if let (Some(pp), Some(lp)) =
                                        (output.plan.photos.get_mut(i), loaded.get_mut(i))
                                    {
                                        // Out-of-bounds or missing coordinates filled via heuristic estimation.
                                        let merged =
                                            fill_missing_boxes(lp.preview_or_rgb(), &raw_boxes);
                                        pp.boxes = merged.clone();
                                        lp.boxes = merged.clone();
                                        output.plan.candidate_boxes.insert(pp.path.clone(), merged);
                                    }
                                }
                                // Recompute shot framing with subject_type awareness + fast-beat 1/4 cap!
                                recompute_plan_framing(&mut output.plan, &mut loaded);
                            }
                            Err(err) => {
                                ai_meta.total_estimated_cost_usd += err.incurred_cost_usd;
                                for m in &err.models {
                                    record_model(m, &mut ai_meta);
                                }
                                ai_meta.vision = AiStageSource::RuleFallback;
                                ai_meta.notices.push(format!(
                                    "AI 看图认主体未成功（{}），已自动使用规则估算主体与空白区",
                                    err.user_message()
                                ));
                            }
                        }
                    }
                } else if !photo_boxes.is_empty() && vision_indices.is_empty() {
                    ai_meta.vision = inherited_vision_source.unwrap_or(AiStageSource::Manual);
                    if ai_meta.vision == AiStageSource::Ai {
                        for m in &inherited_models {
                            record_model(m, &mut ai_meta);
                        }
                    }
                } else {
                    ai_meta.vision = AiStageSource::RuleOnly;
                }

                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }

                // Stage C: AI Copywriting (文案和花字) unless skipped or all slots manually provided.
                let non_date_slot_count = active_template
                    .caption_slots
                    .iter()
                    .filter(|s| s.default_text != "{DATE}")
                    .count();
                let all_overridden = non_date_slot_count > 0
                    && active_template
                        .caption_slots
                        .iter()
                        .filter(|s| s.default_text != "{DATE}")
                        .all(|s| caption_overrides.contains_key(&s.id));

                if want_ai && !ai_skip_copy && !all_overridden && non_date_slot_count > 0 {
                    if let Some(acfg) = ai_cfg.as_ref() {
                        let _ = update_job_stage(&st.db, job.id, "copywriting", 0.18).await;
                        let hint_map: HashMap<String, String> = fetched
                            .analyzed
                            .iter()
                            .map(|a| (a.path.clone(), a.text_hint.clone()))
                            .collect();
                        match run_ai_copy(
                            &st.db,
                            acfg,
                            &active_template,
                            &output.plan.photos,
                            &output.plan.shots,
                            &hint_map,
                            output.plan.duration_secs,
                            seed,
                            None,
                        )
                        .await
                        {
                            Ok(copy_res) => {
                                for st_item in &copy_res.stats {
                                    ai_meta.total_estimated_cost_usd += st_item.cost_usd;
                                    record_model(&st_item.model, &mut ai_meta);
                                }
                                for cap in &mut output.plan.captions {
                                    if caption_overrides.contains_key(&cap.id) {
                                        continue;
                                    }
                                    if let Some(gen) = copy_res.captions.get(&cap.id) {
                                        cap.text = gen.text.clone();
                                        cap.style = gen.style;
                                        cap.color = gen.color;
                                        cap.deco = gen.deco;
                                    }
                                }
                                if copy_res.fallback_slots.is_empty() {
                                    ai_meta.copy = AiStageSource::Ai;
                                } else if copy_res.captions.is_empty() {
                                    ai_meta.copy = AiStageSource::RuleFallback;
                                    ai_meta
                                        .notices
                                        .push("AI 文案超长或格式不合规，已改用模板默认文案".into());
                                } else {
                                    ai_meta.copy = AiStageSource::PartialFallback;
                                    ai_meta.notices.push(format!(
                                        "部分 AI 文案超长未通过修正（{}），对应位置已回退默认文案",
                                        copy_res.fallback_slots.join(", ")
                                    ));
                                }
                            }
                            Err(err) => {
                                ai_meta.total_estimated_cost_usd += err.incurred_cost_usd;
                                for m in &err.models {
                                    record_model(m, &mut ai_meta);
                                }
                                ai_meta.copy = AiStageSource::RuleFallback;
                                ai_meta.notices.push(format!(
                                    "AI 文案生成未成功（{}），已自动使用默认文案",
                                    err.user_message()
                                ));
                            }
                        }
                    }
                } else if all_overridden || ai_skip_copy {
                    ai_meta.copy = inherited_copy_source.unwrap_or(AiStageSource::Manual);
                    if matches!(
                        ai_meta.copy,
                        AiStageSource::Ai | AiStageSource::PartialFallback
                    ) {
                        for m in &inherited_models {
                            record_model(m, &mut ai_meta);
                        }
                    }
                } else {
                    ai_meta.copy = AiStageSource::RuleOnly;
                }

                // Apply validated user-supplied caption overrides on top.
                for cap in &mut output.plan.captions {
                    if let Some(ov) = caption_overrides.get(&cap.id) {
                        if let Some(ref t) = ov.text {
                            cap.text = t.clone();
                        }
                        if let Some(s) = ov.style {
                            cap.style = s;
                        }
                        if let Some(c) = ov.color {
                            cap.color = c;
                        }
                        if let Some(d) = ov.deco {
                            cap.deco = d;
                        }
                    }
                }

                finalize_ai_meta(&mut ai_meta);
                output.plan.ai_meta = serde_json::to_value(&ai_meta).ok();
                (output.plan, track, loaded)
            }
            StoredJobPlan::PendingCopyRegen {
                base_plan,
                seed,
                use_ai,
                explicit_captions,
            } => {
                let mut plan = *base_plan;
                let track = resolve_track_for_user(
                    &cfg.music_dir(),
                    &cfg.music_cache_dir(),
                    &cfg.ffmpeg_bin,
                    &plan.music_id,
                    Some(job.owner_id),
                    owner_principal.is_admin(),
                )
                .map_err(|m| FilmExecErr::fail("music_not_found", m))?;

                let (loaded, fallback_notices) = load_selected_photos(
                    st,
                    &owner_principal,
                    &cfg,
                    &self.work_cache,
                    &mut pinned_work,
                    &mut plan,
                    &self.decode_sem,
                    &cancel_flag,
                    false,
                )
                .await?;

                let ai_cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await.ok();
                let want_ai = match use_ai {
                    Some(false) => false,
                    Some(true) => true,
                    None => ai_cfg.as_ref().is_some_and(|c| c.film_configured()),
                };

                let mut ai_meta: FilmAiMeta = plan
                    .ai_meta
                    .as_ref()
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_else(|| build_initial_ai_meta(&plan.template, &track.meta, false));
                ai_meta.notices.clear();
                for n in fallback_notices {
                    if !ai_meta.notices.contains(&n) {
                        ai_meta.notices.push(n);
                    }
                }

                if want_ai {
                    if let Some(acfg) = ai_cfg.as_ref() {
                        let _ = update_job_stage(&st.db, job.id, "copywriting", 0.16).await;
                        let mut hint_map: HashMap<String, String> = HashMap::new();
                        for p in &plan.photos {
                            if let Ok(Some((ut, uc, at, ac))) = sqlx::query_as::<
                                _,
                                (
                                    Option<String>,
                                    Option<String>,
                                    Option<String>,
                                    Option<String>,
                                ),
                            >(
                                "SELECT user_title, user_caption, ai_title, ai_caption FROM photo_meta WHERE path = ?",
                            )
                            .bind(&p.path)
                            .fetch_optional(&st.db)
                            .await
                            {
                                let h = [ut, uc, at, ac]
                                    .into_iter()
                                    .flatten()
                                    .collect::<Vec<_>>()
                                    .join(" ");
                                hint_map.insert(p.path.clone(), h);
                            }
                        }

                        let prev_captions: HashMap<String, String> = plan
                            .captions
                            .iter()
                            .filter(|c| !c.text.trim().is_empty())
                            .map(|c| (c.id.clone(), c.text.clone()))
                            .collect();
                        match run_ai_copy(
                            &st.db,
                            acfg,
                            &plan.template,
                            &plan.photos,
                            &plan.shots,
                            &hint_map,
                            plan.duration_secs,
                            seed,
                            (!prev_captions.is_empty()).then_some(&prev_captions),
                        )
                        .await
                        {
                            Ok(copy_res) => {
                                for st_item in &copy_res.stats {
                                    ai_meta.total_estimated_cost_usd += st_item.cost_usd;
                                    if !ai_meta.models_used.contains(&st_item.model) {
                                        ai_meta.models_used.push(st_item.model.clone());
                                    }
                                }
                                for cap in &mut plan.captions {
                                    if let Some(gen) = copy_res.captions.get(&cap.id) {
                                        cap.text = gen.text.clone();
                                        cap.style = gen.style;
                                        cap.color = gen.color;
                                        cap.deco = gen.deco;
                                    }
                                }
                                let unchanged_set: HashSet<&str> = copy_res
                                    .unchanged_slots
                                    .iter()
                                    .map(String::as_str)
                                    .collect();
                                let mut unchanged_labels = Vec::new();
                                let mut non_date_total = 0usize;
                                for (idx, cap) in plan.captions.iter().enumerate() {
                                    let is_date = plan
                                        .template
                                        .caption_slots
                                        .iter()
                                        .find(|s| s.id == cap.id)
                                        .is_some_and(|s| s.default_text == "{DATE}");
                                    if is_date || explicit_captions.contains_key(&cap.id) {
                                        continue;
                                    }
                                    non_date_total += 1;
                                    let same_as_prev = unchanged_set.contains(cap.id.as_str())
                                        || prev_captions.get(&cap.id).is_some_and(|old| {
                                            let p = normalize_caption_for_repeat_check(old);
                                            let n = normalize_caption_for_repeat_check(&cap.text);
                                            !p.is_empty() && p == n
                                        });
                                    if same_as_prev {
                                        unchanged_labels.push(format!(
                                            "第 {} 句（{}）",
                                            idx + 1,
                                            caption_slot_role_zh(&cap.id, cap.is_side_note)
                                        ));
                                    }
                                }
                                if !unchanged_labels.is_empty() {
                                    ai_meta.notices.push(format!(
                                        "AI 重写后以下文案仍与上一版相同，未能换成功：{}（已保留原句，可在右侧手动修改）",
                                        unchanged_labels.join("、")
                                    ));
                                }
                                ai_meta.copy = if copy_res.fallback_slots.is_empty()
                                    && unchanged_labels.is_empty()
                                {
                                    AiStageSource::Ai
                                } else if copy_res.captions.is_empty()
                                    || (non_date_total > 0
                                        && unchanged_labels.len() >= non_date_total)
                                {
                                    if copy_res.captions.is_empty() {
                                        ai_meta
                                            .notices
                                            .push("AI 换文案未通过校验，已保留原文案".into());
                                    }
                                    AiStageSource::RuleFallback
                                } else {
                                    if !copy_res.fallback_slots.is_empty() {
                                        ai_meta.notices.push(format!(
                                            "部分 AI 文案超长（{}），对应位置保留原文案",
                                            copy_res.fallback_slots.join(", ")
                                        ));
                                    }
                                    AiStageSource::PartialFallback
                                };
                            }
                            Err(err) => {
                                ai_meta.total_estimated_cost_usd += err.incurred_cost_usd;
                                for m in &err.models {
                                    if !ai_meta.models_used.contains(m) {
                                        ai_meta.models_used.push(m.clone());
                                    }
                                }
                                ai_meta.copy = AiStageSource::RuleFallback;
                                ai_meta.notices.push(format!(
                                    "AI 换文案未成功（{}），已保留原文案",
                                    err.user_message()
                                ));
                            }
                        }
                    }
                } else {
                    ai_meta.copy = AiStageSource::RuleOnly;
                    // Reset to template defaults when explicitly running copy_only without AI.
                    for cap in &mut plan.captions {
                        if let Some(slot) =
                            plan.template.caption_slots.iter().find(|s| s.id == cap.id)
                        {
                            if slot.default_text != "{DATE}" {
                                cap.text = slot.default_text.clone();
                                cap.style = slot.style;
                                cap.color = slot.color;
                                cap.deco = slot.deco;
                            }
                        }
                    }
                }

                for cap in &mut plan.captions {
                    if let Some(ov) = explicit_captions.get(&cap.id) {
                        if let Some(ref t) = ov.text {
                            cap.text = t.clone();
                        }
                        if let Some(s) = ov.style {
                            cap.style = s;
                        }
                        if let Some(c) = ov.color {
                            cap.color = c;
                        }
                        if let Some(d) = ov.deco {
                            cap.deco = d;
                        }
                    }
                }

                plan.seed = seed;
                finalize_ai_meta(&mut ai_meta);
                plan.ai_meta = serde_json::to_value(&ai_meta).ok();
                (plan, track, loaded)
            }
            StoredJobPlan::Materialized(plan_box) => {
                let mut plan = *plan_box;
                let track = resolve_track_for_user(
                    &cfg.music_dir(),
                    &cfg.music_cache_dir(),
                    &cfg.ffmpeg_bin,
                    &plan.music_id,
                    Some(job.owner_id),
                    owner_principal.is_admin(),
                )
                .map_err(|m| FilmExecErr::fail("music_not_found", m))?;

                // Sequentially load ONLY the photos referenced by this plan from work cache,
                // updating dims/boxes and recomputing `shot.framed` (e.g. when a photo was swapped).
                let (loaded, fallback_notices) = load_selected_photos(
                    st,
                    &owner_principal,
                    &cfg,
                    &self.work_cache,
                    &mut pinned_work,
                    &mut plan,
                    &self.decode_sem,
                    &cancel_flag,
                    true,
                )
                .await?;
                let mut m: FilmAiMeta = plan
                    .ai_meta
                    .as_ref()
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_else(|| build_initial_ai_meta(&plan.template, &track.meta, false));
                // Drop stale preview-fallback notices from previous versions; `load_selected_photos`
                // just recomputed exact live fallback notices for THIS render!
                m.notices.retain(|n| !is_fallback_preview_notice(n));
                for n in fallback_notices {
                    if !m.notices.contains(&n) {
                        m.notices.push(n);
                    }
                }
                finalize_ai_meta(&mut m);
                plan.ai_meta = serde_json::to_value(&m).ok();
                (plan, track, loaded)
            }
        };

        if cancel_flag.load(Ordering::SeqCst) {
            return Err(FilmExecErr::Cancelled);
        }

        // Persist materialized plan immediately so clients can inspect it even while rendering.
        let plan_json_str = serde_json::to_string(&StoredJobPlan::Materialized(Box::new(
            plan.clone(),
        )))
        .map_err(|e| {
            tracing::warn!(job_id = job.id, error = %e, "serialize film plan failed");
            FilmExecErr::fail("serialize_error", "保存任务方案失败，请重试")
        })?;
        let _ = sqlx::query("UPDATE film_jobs SET plan_json=?, stage='rendering', progress=0.20, updated_at=? WHERE id=?")
            .bind(&plan_json_str)
            .bind(now())
            .bind(job.id)
            .execute(&st.db)
            .await;

        // Prepare RenderContext (caption rasterization & LUTs) on blocking thread with cancellation!
        let plan_for_ctx = plan.clone();
        let cancel_for_ctx = Arc::clone(&cancel_flag);
        let ctx = tokio::task::spawn_blocking(move || {
            RenderContext::new_cancellable(plan_for_ctx, loaded_photos, Some(&cancel_for_ctx))
        })
        .await
        .map_err(|e| {
            tracing::error!(job_id = job.id, error = %e, "RenderContext prep panicked");
            FilmExecErr::fail("internal_error", "渲染准备阶段发生内部异常，请重试")
        })?
        .ok_or(FilmExecErr::Cancelled)?;
        let ctx = Arc::new(ctx);
        let ctx_for_cleanup = Arc::clone(&ctx);

        let rel_output_path = format!("{}/{}.mp4", job.owner_id, job.id);
        let abs_output_path = cfg.outputs_dir().join(&rel_output_path);

        let db_prog = st.db.clone();
        let job_id = job.id;
        let last_pct = Arc::new(Mutex::new(20u32));
        let render_out = render_plan_to_mp4(
            ctx,
            &cfg.ffmpeg_bin,
            &resolved_track.audio_path,
            &job_tmp,
            &abs_output_path,
            cfg.render_threads,
            Arc::clone(&cancel_flag),
            move |p| {
                let scaled = (0.20 + p * 0.78).clamp(0.20, 0.98);
                let bucket = (scaled * 100.0) as u32;
                let mut g = last_pct.lock().unwrap();
                if bucket >= *g + 4 {
                    *g = bucket;
                    let db = db_prog.clone();
                    tokio::spawn(async move {
                        let _ = update_job_stage(&db, job_id, "rendering", scaled as f64).await;
                    });
                }
            },
        )
        .await;
        ctx_for_cleanup.clear_decoded_cache();
        drop(ctx_for_cleanup);
        trim_allocator_heaps();
        let render_out = render_out.map_err(|m| {
            if cancel_flag.load(Ordering::SeqCst) || m == "任务已取消" {
                FilmExecErr::Cancelled
            } else if m == "DISK_FULL" {
                FilmExecErr::fail(
                    "disk_full",
                    "服务器磁盘空间已满，渲染已中断，请清理磁盘空间后重试",
                )
            } else {
                FilmExecErr::fail("render_failed", m)
            }
        })?;

        let output_size = tokio::fs::metadata(&abs_output_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        Ok(DoneJobPayload {
            plan_json: plan_json_str,
            rel_output_path,
            abs_output_path,
            output_size,
            duration_secs: render_out.duration_secs,
            width: render_out.width,
            height: render_out.height,
            fps: render_out.fps,
            loudness_lufs: render_out.loudness.integrated_lufs,
            true_peak_dbtp: render_out.loudness.true_peak_dbtp,
        })
    }
}

struct DoneJobPayload {
    plan_json: String,
    rel_output_path: String,
    abs_output_path: PathBuf,
    output_size: u64,
    duration_secs: f64,
    width: u32,
    height: u32,
    fps: f64,
    loudness_lufs: f64,
    true_peak_dbtp: f64,
}

enum FilmExecErr {
    Cancelled,
    Failed { code: &'static str, message: String },
}

impl FilmExecErr {
    fn fail(code: &'static str, message: impl Into<String>) -> Self {
        Self::Failed {
            code,
            message: message.into(),
        }
    }
}

/// Recovers any jobs left in `running` after an abrupt server restart:
/// - `attempt_count < 2`: re-queue so they automatically run again
/// - `attempt_count >= 2`: mark `failed` with a clear user-readable message
pub async fn recover_interrupted_jobs(db: &sqlx::SqlitePool) -> sqlx::Result<u64> {
    let ts = now();
    let r1 = sqlx::query(
        "UPDATE film_jobs SET status='queued', stage='queued', progress=0.0, updated_at=?
         WHERE status='running' AND attempt_count < 2",
    )
    .bind(ts)
    .execute(db)
    .await?;

    let r2 = sqlx::query(
        "UPDATE film_jobs SET status='failed', stage='failed', error_code='restart_interrupted',
         error_message='服务重启导致渲染多次中断，请重新尝试', finished_at=?, updated_at=?
         WHERE status='running' AND attempt_count >= 2",
    )
    .bind(ts)
    .bind(ts)
    .execute(db)
    .await?;

    Ok(r1.rows_affected() + r2.rows_affected())
}

async fn update_job_stage(
    db: &sqlx::SqlitePool,
    job_id: i64,
    stage: &str,
    progress: f64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE film_jobs SET stage=?, progress=?, updated_at=? WHERE id=? AND status='running'",
    )
    .bind(stage)
    .bind(progress)
    .bind(now())
    .bind(job_id)
    .execute(db)
    .await?;
    Ok(())
}

async fn mark_job_cancelled(db: &sqlx::SqlitePool, job_id: i64) -> sqlx::Result<()> {
    let ts = now();
    sqlx::query(
        "UPDATE film_jobs SET status='cancelled', stage='cancelled', error_code='cancelled', error_message='任务已取消', finished_at=?, updated_at=? WHERE id=?",
    )
    .bind(ts)
    .bind(ts)
    .bind(job_id)
    .execute(db)
    .await?;
    Ok(())
}

async fn load_owner_principal(st: &AppState, owner_id: i64) -> Result<Principal, FilmExecErr> {
    if owner_id == 0 {
        return Ok(Principal::anonymous(true, String::new()));
    }
    let user = st
        .load_user(owner_id)
        .await
        .map_err(|e| {
            tracing::warn!(owner_id, error = %e.message, "load_owner_principal failed");
            FilmExecErr::fail("db_error", "读取用户信息失败，请稍后重试")
        })?
        .ok_or_else(|| {
            FilmExecErr::fail("permission_denied", "账号已禁用或不存在，无法继续生成短片")
        })?;
    Ok(Principal {
        user: Some(user),
        setup: false,
        session_id: None,
        via: "film_worker",
        path_password: None,
        ip: String::new(),
        ua: String::new(),
        client: "api",
    })
}

fn check_free_disk_space(dir: &Path, min_bytes: u64) -> Result<(), FilmExecErr> {
    if min_bytes == 0 {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let target = if dir.exists() {
            dir
        } else {
            dir.parent().unwrap_or_else(|| Path::new("/"))
        };
        if let Ok(cpath) = CString::new(target.as_os_str().as_bytes()) {
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
            if rc == 0 {
                #[allow(clippy::unnecessary_cast)]
                let avail = (st.f_bavail as u64).saturating_mul(st.f_frsize as u64);
                if avail < min_bytes {
                    let avail_mb = avail / (1024 * 1024);
                    let need_mb = min_bytes / (1024 * 1024);
                    return Err(FilmExecErr::fail(
                        "disk_full",
                        format!(
                            "服务器可用磁盘空间不足（剩余 {avail_mb} MiB，至少需要 {need_mb} MiB），请清理空间后再试"
                        ),
                    ));
                }
            }
        }
    }
    let _ = (dir, min_bytes);
    Ok(())
}

fn caption_slot_role_zh(slot_id: &str, is_side_note: bool) -> &'static str {
    let id = slot_id.trim().to_ascii_lowercase();
    match id.as_str() {
        "title" | "open" | "opening" => "片头标题",
        "date" | "day_date" => "日期印",
        "hero" | "climax" => "高潮字幕",
        "end" | "ending" | "final" | "ps" => "结尾字幕",
        "tri" | "stack3" => "三格字幕",
        "re" | "rewind" => "回看字幕",
        _ if id.starts_with('q') && id[1..].bytes().all(|b| b.is_ascii_digit()) => "卡点大字",
        _ if is_side_note
            || id == "note"
            || (id.starts_with('n')
                && id.len() > 1
                && id[1..].bytes().all(|b| b.is_ascii_digit())) =>
        {
            "画面旁注"
        }
        _ if id.len() > 1
            && matches!(id.as_bytes()[0], b'v' | b'l' | b'c' | b's' | b'a')
            && id[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            "镜头字幕"
        }
        _ => "画面字幕",
    }
}

/// Privately indexes one photo (EXIF capture time + 480px thumb + `photo_meta`) for `start_dir_index`:
/// - Never creates or exposes a public gallery.
/// - Remote mounts with thumbnails use provider thumbnail + 64 KiB paced EXIF header peek (0 full reads!).
/// - Local mounts (or remote mounts without thumbnails) read original ONCE into the shared working-image
///   cache (populating `work` + `sm` + `meta.json` + `photo_meta`).
/// - Propagates `RateLimited` (HTTP 429) immediately so callers stop without auto-retry.
async fn index_one_photo(
    st: &AppState,
    work_cache: &Arc<FilmWorkCache>,
    real_path: &str,
    mount: Arc<crate::vfs::Mount>,
    driver_rel: &str,
    entry: &drivehub_storage::Entry,
    max_photo_bytes: u64,
) -> ApiResult<()> {
    let sm_hash =
        GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Sm);
    let work_hash = FilmWorkCache::work_hash(real_path, entry.size, entry.modified_unix);

    let has_sm = st.gallery.has_cached(&sm_hash).await;
    let has_work = work_cache.has_cached_work(&work_hash).await;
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

    if has_fresh_meta && (has_sm || has_work) {
        return Ok(());
    }

    // If working image already exists on disk, derive missing `sm` / `photo_meta` locally with 0 upstream reads!
    if let Some(work_bytes) = work_cache.read_cached_work(&work_hash).await {
        let sidecar = work_cache.read_meta(&work_hash).await.unwrap_or_default();
        if !has_sm {
            let wb = work_bytes.clone();
            if let Ok(Ok(sm)) = tokio::task::spawn_blocking(move || derive_sm_webp(&wb)).await {
                let _ = st.gallery.write_cache(&sm_hash, &sm).await;
            }
        }
        if !has_fresh_meta {
            let (w, h, dom) = tokio::task::spawn_blocking(move || {
                let img = image::load_from_memory(&work_bytes).ok();
                if let Some(im) = img {
                    let (dw, dh) = im.dimensions();
                    (dw as i64, dh as i64, compute_dominant_color(&im))
                } else {
                    (0, 0, "#808080".to_string())
                }
            })
            .await
            .unwrap_or((0, 0, "#808080".to_string()));
            let meta = ExtractedMeta {
                width: if sidecar.orig_w > 0 {
                    sidecar.orig_w as i64
                } else {
                    w
                },
                height: if sidecar.orig_h > 0 {
                    sidecar.orig_h as i64
                } else {
                    h
                },
                dominant_color: dom,
                taken_at: sidecar.exif_wall_clock_ts,
                ..Default::default()
            };
            let _ = upsert_extracted_meta(&st.db, real_path, entry, &meta).await;
        }
        return Ok(());
    }

    if mount.runtime.is_in_cooldown() {
        return Err(cooldown_rate_limit_error(&mount));
    }

    // Local fs mount: generate ONLY 480px `sm` + metadata during indexing (no 2560px work image!).
    if mount.cfg.kind == "fs" {
        let _ = work_cache
            .ensure_local_sm_only(st, real_path, &mount, driver_rel, entry, max_photo_bytes)
            .await?;
        return Ok(());
    }

    // Remote mounts: prefer provider thumbnail + 64 KiB EXIF header peek so indexing a whole
    // directory triggers 0 full original downloads when thumbnails are available!
    // Sub-480px provider previews stay in film's private cache (never polluting shared gallery).
    let thumb_bytes_opt = if let Some(cached_sm) = st.gallery.read_cached(&sm_hash).await {
        Some(cached_sm)
    } else if let Some(prev_sm) = work_cache.read_preview_thumb(&sm_hash).await {
        Some(prev_sm)
    } else {
        match with_op_kind(OpKind::Background, mount.driver.thumbnail(driver_rel)).await {
            Ok(Some(remote)) => match fetch_trusted_thumbnail(&remote).await {
                Ok(raw_thumb) => work_cache
                    .save_remote_preview_sm(st, &sm_hash, raw_thumb, None)
                    .await
                    .map(|(sm, _, _, _)| sm),
                Err(_) => None,
            },
            Ok(None) => None,
            Err(e @ StorageError::RateLimited { .. }) => return Err(ApiError::from(e)),
            Err(_) => None,
        }
    };

    if let Some(sm_bytes) = thumb_bytes_opt {
        let (_wall_ts, mut exif_meta) = work_cache
            .peek_exif_header(real_path, &mount, driver_rel, entry)
            .await?;
        let (tw, th, dom) = tokio::task::spawn_blocking(move || {
            if let Ok(im) = image::load_from_memory(&sm_bytes) {
                let (dw, dh) = im.dimensions();
                (dw as i64, dh as i64, compute_dominant_color(&im))
            } else {
                (0, 0, "#808080".to_string())
            }
        })
        .await
        .unwrap_or((0, 0, "#808080".to_string()));
        if exif_meta.width <= 0 {
            exif_meta.width = tw;
        }
        if exif_meta.height <= 0 {
            exif_meta.height = th;
        }
        exif_meta.dominant_color = dom;
        upsert_extracted_meta(&st.db, real_path, entry, &exif_meta).await?;
        return Ok(());
    }

    // Remote mount without usable thumbnail: read original ONCE to populate working image (<=2560),
    // 480px thumb, EXIF sidecar, and `photo_meta`.
    let _ = work_cache
        .ensure_work_from_original(st, real_path, mount, driver_rel, entry, max_photo_bytes)
        .await?;
    Ok(())
}

struct FetchedCandidates {
    analyzed: Vec<AnalyzedPhoto>,
    skipped_corrupt: Vec<String>,
}

/// Phase 1: Fetches & analyzes candidate photos WITHOUT retaining full-resolution bitmaps in RAM.
/// - Render-time ACL + directory password re-verification per photo
/// - Per-mount concurrency & 115 pacing (`OpKind::Background`)
/// - Immediate stop without auto-retry on 115 / mount rate-limiting
/// - Prefers work cache -> gallery `lg`/`sm` cache -> remote provider thumbnail (0 full reads for
///   unselected remote photos), falling back to single-pass `ensure_work_from_original`
/// - 1-at-a-time decode semaphore so peak RAM stays well below 1.5 GB even on 60 × 48MP pools
#[allow(clippy::too_many_arguments)]
async fn fetch_and_analyze_candidates(
    st: &AppState,
    owner: &Principal,
    cfg: &FilmConfig,
    work_cache: &Arc<FilmWorkCache>,
    pinned_work: &mut Vec<WorkPinGuard>,
    paths: &[String],
    month_bounds: Option<(i64, i64)>,
    provided_boxes: &HashMap<String, PhotoBoxes>,
    decode_sem: &Arc<Semaphore>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<FetchedCandidates, FilmExecErr> {
    let mut unique_paths = Vec::new();
    let mut seen = HashSet::new();
    for raw in paths {
        let norm = format!("/{}", raw.trim_start_matches('/'));
        if seen.insert(norm.clone()) {
            unique_paths.push(norm);
        }
        if unique_paths.len() >= cfg.max_candidate_photos {
            break;
        }
    }

    if unique_paths.len() < MIN_PHOTOS_REQUIRED {
        let missing = MIN_PHOTOS_REQUIRED - unique_paths.len();
        return Err(FilmExecErr::fail(
            "insufficient_photos",
            format!(
                "照片数量不足：当前仅提供 {} 张照片，一键成片至少需要 {} 张（还差 {} 张）",
                unique_paths.len(),
                MIN_PHOTOS_REQUIRED,
                missing
            ),
        ));
    }

    let mut analyzed = Vec::with_capacity(unique_paths.len());
    let mut skipped_corrupt = Vec::new();

    // Pre-fetch embeddings and photo_meta for these paths.
    let mut meta_map: HashMap<String, (Option<i64>, bool, String)> = HashMap::new();
    let mut embed_map: HashMap<String, Vec<f32>> = HashMap::new();
    for p in &unique_paths {
        if let Ok(Some((taken_at, featured, ut, uc, at, ac))) = sqlx::query_as::<
            _,
            (
                Option<i64>,
                i64,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            ),
        >(
            "SELECT taken_at, featured, user_title, user_caption, ai_title, ai_caption FROM photo_meta WHERE path = ?",
        )
        .bind(p)
        .fetch_optional(&st.db)
        .await
        {
            let hint = [ut, uc, at, ac]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            meta_map.insert(p.clone(), (taken_at, featured != 0, hint));
        }
        if let Ok(Some((blob,))) =
            sqlx::query_as::<_, (Vec<u8>,)>("SELECT vector FROM photo_embeddings WHERE path = ?")
                .bind(p)
                .fetch_optional(&st.db)
                .await
        {
            if let Some(vec) = decode_embedding_blob(&blob) {
                embed_map.insert(p.clone(), vec);
            }
        }
    }

    // Partition by mount name.
    let mut by_mount: Vec<(String, Vec<String>)> = Vec::new();
    let mut mount_idx: HashMap<String, usize> = HashMap::new();
    for p in &unique_paths {
        let mname = p
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("")
            .to_string();
        if let Some(&idx) = mount_idx.get(&mname) {
            by_mount[idx].1.push(p.clone());
        } else {
            mount_idx.insert(mname.clone(), by_mount.len());
            by_mount.push((mname, vec![p.clone()]));
        }
    }

    let total_candidates = unique_paths.len();
    let mut failed_candidates = 0usize;

    'mount_loop: for (mount_name, mpaths) in by_mount {
        let mount = st.vfs.get(&mount_name).ok_or_else(|| {
            FilmExecErr::fail(
                "mount_unavailable",
                format!("挂载点 {mount_name} 不存在或已停用"),
            )
        })?;
        // 115 stays strictly sequential (`conc = 1`) so rate-limit stops on the very first error;
        // local fs and other remote mounts pipeline up to 2 items (`decode_sem(1)` still strictly
        // bounds full-res decoding to 1 photo at a time so 48MP RAM never doubles, while
        // `encode_sem(2)` keeps peak RSS tight without extra blocking-pool malloc arenas).
        let conc = if is_p115_kind(&mount.cfg.kind) { 1 } else { 2 };

        let mut results = Vec::with_capacity(mpaths.len());
        let mut short_circuited = false;
        if conc == 1 {
            for p in mpaths {
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }
                let r = analyze_one_candidate(
                    st,
                    owner,
                    cfg,
                    work_cache,
                    &p,
                    provided_boxes.get(&p).cloned().unwrap_or_default(),
                    meta_map.get(&p),
                    embed_map.get(&p).cloned(),
                    decode_sem,
                )
                .await;
                match r {
                    Ok(item) => results.push(Ok(item)),
                    Err(e @ PhotoFetchErr::RateLimited(_)) => return Err(e.into_exec_err()),
                    Err(e @ PhotoFetchErr::PermissionDenied(_)) => return Err(e.into_exec_err()),
                    Err(e @ PhotoFetchErr::DiskFull) => return Err(e.into_exec_err()),
                    Err(e) => {
                        results.push(Err((p, e)));
                        failed_candidates += 1;
                        if total_candidates.saturating_sub(failed_candidates) < MIN_PHOTOS_REQUIRED
                        {
                            short_circuited = true;
                            break;
                        }
                    }
                }
            }
        } else {
            let mut strm = stream::iter(mpaths.into_iter().map(|p| {
                let st = st.clone();
                let owner = owner.clone();
                let cfg = cfg.clone();
                let wc = Arc::clone(work_cache);
                let pbox = provided_boxes.get(&p).cloned().unwrap_or_default();
                let meta = meta_map.get(&p).cloned();
                let emb = embed_map.get(&p).cloned();
                let dsem = Arc::clone(decode_sem);
                async move {
                    let res = analyze_one_candidate(
                        &st,
                        &owner,
                        &cfg,
                        &wc,
                        &p,
                        pbox,
                        meta.as_ref(),
                        emb,
                        &dsem,
                    )
                    .await;
                    (p, res)
                }
            }))
            .buffer_unordered(conc);

            while let Some((p, r)) = strm.next().await {
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }
                match r {
                    Ok(item) => results.push(Ok(item)),
                    Err(e @ PhotoFetchErr::RateLimited(_)) => return Err(e.into_exec_err()),
                    Err(e @ PhotoFetchErr::PermissionDenied(_)) => return Err(e.into_exec_err()),
                    Err(e @ PhotoFetchErr::DiskFull) => return Err(e.into_exec_err()),
                    Err(e) => {
                        results.push(Err((p, e)));
                        failed_candidates += 1;
                        if total_candidates.saturating_sub(failed_candidates) < MIN_PHOTOS_REQUIRED
                        {
                            short_circuited = true;
                            break;
                        }
                    }
                }
            }
        }

        for r in results {
            match r {
                Ok((ap, pin_opt)) => {
                    if let Some(pin) = pin_opt {
                        pinned_work.push(pin);
                    }
                    analyzed.push(ap);
                }
                Err((p, PhotoFetchErr::NotFound(_))) => {
                    skipped_corrupt.push(format!("{p} (已删除或不存在)"));
                }
                Err((p, PhotoFetchErr::Corrupt(reason))) => {
                    skipped_corrupt.push(format!("{p} ({reason})"));
                }
                Err((_, e)) => return Err(e.into_exec_err()),
            }
        }
        if short_circuited {
            break 'mount_loop;
        }
    }

    // Preserve original input order for deterministic behavior across concurrent fetches.
    trim_allocator_heaps();
    let order_idx: HashMap<&str, usize> = unique_paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i))
        .collect();
    analyzed.sort_by_key(|a| {
        order_idx
            .get(a.path.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });

    // Apply strict wall-clock month filtering AFTER Phase-1 EXIF analysis so boundary photos
    // (kept ±1 day during `collect_dir_photos` with zero remote reads) are accurately kept or
    // excluded based on their true shooting-location wall-clock time.
    let mut excluded_out_of_month = 0usize;
    if let Some((m_start, m_end)) = month_bounds {
        let before = analyzed.len();
        analyzed.retain(|ap| {
            ap.taken_at
                .or(ap.modified_unix)
                .is_some_and(|ts| ts >= m_start && ts < m_end)
        });
        excluded_out_of_month = before.saturating_sub(analyzed.len());
    }

    if analyzed.len() < MIN_PHOTOS_REQUIRED {
        let missing = MIN_PHOTOS_REQUIRED - analyzed.len();
        let detail = if excluded_out_of_month > 0 {
            format!(
                "该月份有效照片数量不足：跳过 {} 张损坏/已删除文件并剔除 {} 张非目标月份边界照片后仅剩 {} 张，一键成片至少需要 {} 张（还差 {} 张）",
                skipped_corrupt.len(),
                excluded_out_of_month,
                analyzed.len(),
                MIN_PHOTOS_REQUIRED,
                missing
            )
        } else {
            format!(
                "有效照片数量不足：跳过 {} 张损坏或已删除文件后仅剩 {} 张，一键成片至少需要 {} 张（还差 {} 张）",
                skipped_corrupt.len(),
                analyzed.len(),
                MIN_PHOTOS_REQUIRED,
                missing
            )
        };
        return Err(FilmExecErr::fail("insufficient_photos", detail));
    }

    Ok(FetchedCandidates {
        analyzed,
        skipped_corrupt,
    })
}

/// Releases freed heap arenas back to the OS on glibc Linux after heavy image decode phases,
/// preventing retained decode arenas from inflating peak RSS while `ffmpeg` runs.
#[inline]
fn trim_allocator_heaps() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::os::raw::c_int;
        }
        let _ = malloc_trim(0);
    }
}

enum PhotoFetchErr {
    PermissionDenied(String),
    RateLimited(String),
    NotFound(String),
    Corrupt(String),
    DiskFull,
    Other(String),
}

impl PhotoFetchErr {
    fn from_api_err(e: ApiError, real_path: &str) -> Self {
        if e.status == StatusCode::TOO_MANY_REQUESTS {
            Self::RateLimited(format!(
                "网盘触发访问限流，已停止读取且不自动重试：{}",
                e.message
            ))
        } else if e.status == StatusCode::FORBIDDEN || e.status == StatusCode::UNAUTHORIZED {
            Self::PermissionDenied(e.message)
        } else if e.error_code.as_deref() == Some("disk_full")
            || e.status == StatusCode::INSUFFICIENT_STORAGE
        {
            Self::DiskFull
        } else if e.status == StatusCode::NOT_FOUND {
            Self::NotFound(format!("照片已被删除或不存在：{real_path}"))
        } else if e.status == StatusCode::UNPROCESSABLE_ENTITY
            || e.status == StatusCode::PAYLOAD_TOO_LARGE
            || e.error_code.as_deref() == Some("photo_corrupt")
            || e.error_code.as_deref() == Some("photo_too_large")
        {
            Self::Corrupt(e.message)
        } else {
            Self::Other(e.message)
        }
    }

    fn into_exec_err(self) -> FilmExecErr {
        match self {
            PhotoFetchErr::PermissionDenied(m) => FilmExecErr::fail("permission_denied", m),
            PhotoFetchErr::RateLimited(m) => FilmExecErr::fail("rate_limited", m),
            PhotoFetchErr::NotFound(m) => FilmExecErr::fail("photo_not_found", m),
            PhotoFetchErr::Corrupt(m) => FilmExecErr::fail("photo_corrupt", m),
            PhotoFetchErr::DiskFull => FilmExecErr::fail(
                "disk_full",
                "服务器磁盘空间已满，无法缓存照片，请清理磁盘空间后重试",
            ),
            PhotoFetchErr::Other(m) => FilmExecErr::fail("fetch_failed", m),
        }
    }
}

struct AnalysisPhotoFetch {
    bytes: Vec<u8>,
    modified_unix: Option<i64>,
    orig_dims: Option<(u32, u32)>,
    exif_wall_clock_ts: Option<i64>,
    pin_guard: Option<WorkPinGuard>,
}

/// Phase-1 photo fetch for scoring/dedup/time analysis ONLY:
/// Prefers local work cache -> gallery `lg`/`sm` cache -> remote provider thumbnail (so unselected
/// remote photos never download full originals!), falling back to single-pass
/// `ensure_work_from_original` when neither cache nor remote thumbnail is available.
async fn read_photo_for_analysis(
    st: &AppState,
    owner: &Principal,
    cfg: &FilmConfig,
    work_cache: &Arc<FilmWorkCache>,
    real_path: &str,
) -> Result<AnalysisPhotoFetch, PhotoFetchErr> {
    let real_no_slash = real_path.trim_start_matches('/');

    // 1. Render-time ACL & directory password re-check!
    if !st.perms(owner, real_no_slash).has(READ | DOWNLOAD) {
        return Err(PhotoFetchErr::PermissionDenied(format!(
            "无权读取照片 {real_path}（访问权限已被收回）"
        )));
    }

    let (mount, rel) = st.vfs.resolve_in(real_no_slash, false).map_err(|e| {
        tracing::warn!(path = real_path, error = %e.message, "vfs resolve_in failed");
        PhotoFetchErr::NotFound(format!("无法定位照片：{real_path}"))
    })?;

    // Check mount cooldown BEFORE touching upstream (115 protection).
    if mount.runtime.is_in_cooldown() {
        let cd = mount.runtime.snapshot();
        return Err(PhotoFetchErr::RateLimited(cd.message.unwrap_or_else(
            || "网盘触发访问限流，已停止读取，请稍后再试".into(),
        )));
    }

    // Stat entry under OpKind::Background (fresh size/mtime ensures replaced files invalidate cache!).
    let entry = with_op_kind(OpKind::Background, mount.driver.stat(&rel))
        .await
        .map_err(|e| match e {
            StorageError::RateLimited { message, .. } => PhotoFetchErr::RateLimited(format!(
                "网盘触发访问限流，已停止读取且不自动重试：{message}"
            )),
            StorageError::NotFound(_) => {
                PhotoFetchErr::NotFound(format!("照片已被删除或不存在：{real_path}"))
            }
            other => {
                tracing::warn!(path = real_path, error = %other, "driver stat failed");
                PhotoFetchErr::Other(format!("读取照片信息失败：{real_path}"))
            }
        })?;

    if entry.is_dir {
        return Err(PhotoFetchErr::Corrupt("路径是目录而非照片".into()));
    }

    let work_hash = FilmWorkCache::work_hash(real_path, entry.size, entry.modified_unix);
    let lg_hash =
        GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Lg);
    let sm_hash =
        GalleryEngine::cache_hash(real_path, entry.size, entry.modified_unix, ThumbSize::Sm);

    // 2. Priority 1: Shared film working-image cache hit (0 upstream reads!).
    //    Refresh LRU timestamp on hit so recently used working images are never evicted ahead of
    //    older ones, and prefer the companion 480px `sm` WebP for 256px scoring.
    if work_cache.touch_cached_work(&work_hash).await {
        let pin = work_cache.pin(&work_hash);
        let sidecar = work_cache.read_meta(&work_hash).await.unwrap_or_default();
        let exif_wall_clock_ts = if sidecar.exif_checked {
            sidecar.exif_wall_clock_ts
        } else {
            work_cache
                .peek_exif_header(real_path, &mount, &rel, &entry)
                .await
                .map_err(|e| PhotoFetchErr::from_api_err(e, real_path))?
                .0
        };
        let orig_dims =
            (sidecar.orig_w > 0 && sidecar.orig_h > 0).then_some((sidecar.orig_w, sidecar.orig_h));
        let analysis_bytes = if let Some(sm) = st.gallery.read_cached(&sm_hash).await {
            sm
        } else {
            work_cache
                .read_cached_work(&work_hash)
                .await
                .unwrap_or_default()
        };
        if !analysis_bytes.is_empty() {
            return Ok(AnalysisPhotoFetch {
                bytes: analysis_bytes,
                modified_unix: entry.modified_unix,
                orig_dims,
                exif_wall_clock_ts,
                pin_guard: Some(pin),
            });
        }
    }

    // 3. Priority 2 & 3: Local gallery `lg` (1440) or `sm` (480) cache hit (used for scoring ONLY).
    if let Some(cached) = st.gallery.read_cached(&lg_hash).await {
        let exif_wall_clock_ts = match parse_exif_wall_clock_ts(&cached) {
            Some(ts) => Some(ts),
            None => {
                work_cache
                    .peek_exif_header(real_path, &mount, &rel, &entry)
                    .await
                    .map_err(|e| PhotoFetchErr::from_api_err(e, real_path))?
                    .0
            }
        };
        return Ok(AnalysisPhotoFetch {
            bytes: cached,
            modified_unix: entry.modified_unix,
            orig_dims: None,
            exif_wall_clock_ts,
            pin_guard: None,
        });
    }

    if let Some(cached) = st.gallery.read_cached(&sm_hash).await {
        let sidecar = work_cache.read_meta(&work_hash).await.unwrap_or_default();
        let exif_wall_clock_ts = if sidecar.exif_checked {
            sidecar.exif_wall_clock_ts
        } else {
            match parse_exif_wall_clock_ts(&cached) {
                Some(ts) => Some(ts),
                None => {
                    work_cache
                        .peek_exif_header(real_path, &mount, &rel, &entry)
                        .await
                        .map_err(|e| PhotoFetchErr::from_api_err(e, real_path))?
                        .0
                }
            }
        };
        let orig_dims =
            (sidecar.orig_w > 0 && sidecar.orig_h > 0).then_some((sidecar.orig_w, sidecar.orig_h));
        return Ok(AnalysisPhotoFetch {
            bytes: cached,
            modified_unix: entry.modified_unix,
            orig_dims,
            exif_wall_clock_ts,
            pin_guard: None,
        });
    }

    // 3b. Film-private `< 480px` preview thumb cache hit (remote mounts).
    if mount.cfg.kind != "fs" {
        if let Some(cached) = work_cache.read_preview_thumb(&sm_hash).await {
            let exif_wall_clock_ts = work_cache
                .peek_exif_header(real_path, &mount, &rel, &entry)
                .await
                .map_err(|e| PhotoFetchErr::from_api_err(e, real_path))?
                .0;
            return Ok(AnalysisPhotoFetch {
                bytes: cached,
                modified_unix: entry.modified_unix,
                orig_dims: None,
                exif_wall_clock_ts,
                pin_guard: None,
            });
        }
    }

    // 4. Priority 4 (remote mounts): Use provider thumbnail for scoring/selection so unselected
    //    remote photos NEVER download full originals! Sub-480px previews go only into film's
    //    private cache (never polluting shared public gallery cache).
    if mount.cfg.kind != "fs" {
        match with_op_kind(OpKind::Background, mount.driver.thumbnail(&rel)).await {
            Ok(Some(remote_thumb)) => {
                if let Ok(tbytes) = fetch_trusted_thumbnail(&remote_thumb).await {
                    let exif_from_thumb = parse_exif_wall_clock_ts(&tbytes);
                    if let Some((sm_bytes, tw, th, _wrote_shared)) = work_cache
                        .save_remote_preview_sm(st, &sm_hash, tbytes, None)
                        .await
                    {
                        if tw.max(th) >= 64 {
                            let exif_wall_clock_ts = match exif_from_thumb {
                                Some(ts) => Some(ts),
                                None => {
                                    work_cache
                                        .peek_exif_header(real_path, &mount, &rel, &entry)
                                        .await
                                        .map_err(|e| PhotoFetchErr::from_api_err(e, real_path))?
                                        .0
                                }
                            };
                            return Ok(AnalysisPhotoFetch {
                                bytes: sm_bytes,
                                modified_unix: entry.modified_unix,
                                orig_dims: None,
                                exif_wall_clock_ts,
                                pin_guard: None,
                            });
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(StorageError::RateLimited { message, .. }) => {
                return Err(PhotoFetchErr::RateLimited(format!(
                    "网盘触发访问限流，已停止读取且不自动重试：{message}"
                )));
            }
            Err(_) => {}
        }
    }

    // 5a. Local fs mount: generate ONLY 480px `sm` + metadata in Phase 1 (no 2560px working image
    //     for unselected candidates!). Phase 2 generates working images ONLY for selected photos.
    if mount.cfg.kind == "fs" {
        let (sm_bytes, meta) = work_cache
            .ensure_local_sm_only(st, real_path, &mount, &rel, &entry, cfg.max_photo_bytes)
            .await
            .map_err(|e| PhotoFetchErr::from_api_err(e, real_path))?;
        let orig_dims = (meta.orig_w > 0 && meta.orig_h > 0).then_some((meta.orig_w, meta.orig_h));
        return Ok(AnalysisPhotoFetch {
            bytes: sm_bytes,
            modified_unix: entry.modified_unix,
            orig_dims,
            exif_wall_clock_ts: meta.exif_wall_clock_ts,
            pin_guard: None,
        });
    }

    // 5b. Remote mount without usable thumbnail: read original ONCE into the shared working-image
    //     cache (populating `work` + `sm` + `meta.json` + `photo_meta`) so Phase 2 and subsequent
    //     runs hit `work_cache` with 0 additional original reads!
    let pin = work_cache.pin(&work_hash);
    let bundle = work_cache
        .ensure_work_from_original(st, real_path, mount, &rel, &entry, cfg.max_photo_bytes)
        .await
        .map_err(|e| PhotoFetchErr::from_api_err(e, real_path))?;

    let orig_dims = (bundle.meta.orig_w > 0 && bundle.meta.orig_h > 0)
        .then_some((bundle.meta.orig_w, bundle.meta.orig_h));
    // Use the tiny 480px `sm_bytes` generated in the same pass for Phase-1 256px scoring so we
    // avoid re-decoding the 2560px working image just to downsample it!
    let analysis_bytes = if !bundle.sm_bytes.is_empty() {
        bundle.sm_bytes
    } else {
        bundle.work_bytes
    };
    Ok(AnalysisPhotoFetch {
        bytes: analysis_bytes,
        modified_unix: entry.modified_unix,
        orig_dims,
        exif_wall_clock_ts: bundle.meta.exif_wall_clock_ts,
        pin_guard: Some(pin),
    })
}

/// Phase 1 per-photo helper: fetches analysis image (preferring caches / remote thumb, or building
/// shared work image once), decodes under the 1-at-a-time decode semaphore, computes features/boxes
/// on a tiny 256px thumbnail, and IMMEDIATELY drops the larger bitmap so peak RAM stays tiny!
#[allow(clippy::too_many_arguments)]
async fn analyze_one_candidate(
    st: &AppState,
    owner: &Principal,
    cfg: &FilmConfig,
    work_cache: &Arc<FilmWorkCache>,
    real_path: &str,
    provided_boxes: PhotoBoxes,
    cached_meta: Option<&(Option<i64>, bool, String)>,
    embedding: Option<Vec<f32>>,
    decode_sem: &Arc<Semaphore>,
) -> Result<(AnalyzedPhoto, Option<WorkPinGuard>), PhotoFetchErr> {
    let fetched = read_photo_for_analysis(st, owner, cfg, work_cache, real_path).await?;
    let bytes = fetched.bytes;
    let mod_unix = fetched.modified_unix;
    let orig_dims = fetched.orig_dims;
    let pre_exif_wall_ts = fetched.exif_wall_clock_ts;
    let pin_guard = fetched.pin_guard;

    let featured = cached_meta.is_some_and(|m| m.1);
    let text_hint = cached_meta.map(|m| m.2.clone()).unwrap_or_default();
    let db_taken_at = cached_meta.and_then(|m| m.0);
    let real_path_owned = real_path.to_string();

    // Acquire strict 1-at-a-time decode semaphore BEFORE decoding!
    let _decode_permit = decode_sem
        .acquire()
        .await
        .map_err(|_| PhotoFetchErr::Other("解码队列不可用".into()))?;

    let ap = tokio::task::spawn_blocking(move || {
        let (orientation, _exif_meta) = parse_exif_and_orientation(&bytes);
        let exif_wall_ts = pre_exif_wall_ts.or_else(|| parse_exif_wall_clock_ts(&bytes));
        let mut dyn_img = image::load_from_memory(&bytes)
            .map_err(|_| PhotoFetchErr::Corrupt("图片文件已损坏或格式不支持".into()))?;
        drop(bytes);
        if let Some(orient) = orientation {
            if orient != Orientation::NoTransforms {
                dyn_img.apply_orientation(orient);
            }
        }
        let rgb = dyn_img.into_rgb8();
        let (dw, dh) = rgb.dimensions();
        if dw < 16 || dh < 16 {
            return Err(PhotoFetchErr::Corrupt("图片尺寸过小".into()));
        }
        let (w, h) = orig_dims.unwrap_or((dw, dh));

        // Immediately downsample to max 256px for scoring + box estimation, then DROP full-res!
        let max_e = dw.max(dh);
        let tiny = if max_e > 256 {
            let scale = 256.0 / max_e as f32;
            let nw = ((dw as f32 * scale).round() as u32).max(16);
            let nh = ((dh as f32 * scale).round() as u32).max(16);
            image::imageops::resize(&rgb, nw, nh, image::imageops::FilterType::Triangle)
        } else {
            rgb.clone()
        };
        drop(rgb);

        let (quality_score, dhash, color_hist) =
            analyze_image_features(&tiny, featured, &text_hint);
        let boxes = fill_missing_boxes(&tiny, &provided_boxes);
        let taken_at = exif_wall_ts.or(db_taken_at);
        let wall_modified_unix = mod_unix.map(utc_to_local_wall_clock);

        Ok(AnalyzedPhoto {
            path: real_path_owned,
            taken_at,
            modified_unix: wall_modified_unix,
            width: w,
            height: h,
            quality_score,
            dhash,
            color_hist,
            embedding,
            boxes,
            force_frame: false,
            featured,
            text_hint,
        })
    })
    .await
    .map_err(|_| PhotoFetchErr::Other("图片解码线程异常".into()))??;

    Ok((ap, pin_guard))
}

/// Phase 2: Sequentially loads ONLY the selected `plan.photos` (typically 16..27 photos) for final
/// rendering using the dedicated film working image (`<= 2560px` WebP q=85):
/// - Enforces render-time ACL & directory password BEFORE any cache read.
/// - Pins every working image hash into `pinned_work` so LRU eviction never deletes active assets.
/// - Hits `work_cache` with 0 upstream reads when cached; otherwise reads original ONCE into
///   `work_cache` (enforcing 115 pacing and stopping immediately on `RateLimited`).
/// - Only falls back to 1440 gallery cache / remote preview / 480 thumb when the original genuinely
///   cannot be obtained (NOT on `RateLimited` or `PermissionDenied`), returning user-visible notices.
#[allow(clippy::too_many_arguments)]
async fn load_selected_photos(
    st: &AppState,
    owner: &Principal,
    cfg: &FilmConfig,
    work_cache: &Arc<FilmWorkCache>,
    pinned_work: &mut Vec<WorkPinGuard>,
    plan: &mut FilmPlan,
    decode_sem: &Arc<Semaphore>,
    cancel_flag: &Arc<AtomicBool>,
    refresh_boxes_and_framing: bool,
) -> Result<(Vec<LoadedPhoto>, Vec<String>), FilmExecErr> {
    let mut need_frame_bg: HashSet<usize> = HashSet::new();
    for s in &plan.shots {
        if s.framed || matches!(s.layout, LayoutKind::Frame | LayoutKind::Stack3) {
            for &pi in &s.photo_indices {
                need_frame_bg.insert(pi);
            }
        }
    }

    let mut loaded_idx_by_path: HashMap<String, (usize, u32, u32, PhotoBoxes)> = HashMap::new();
    let mut out: Vec<LoadedPhoto> = Vec::with_capacity(plan.photos.len());
    let mut fallback_notices: Vec<String> = Vec::new();
    let mut dims_changed = false;

    for (idx, pp) in plan.photos.iter_mut().enumerate() {
        if cancel_flag.load(Ordering::SeqCst) {
            return Err(FilmExecErr::Cancelled);
        }

        // Always enforce render-time ACL & directory password BEFORE using any cache or VFS bytes.
        let real_no_slash = pp.path.trim_start_matches('/');
        if !st.perms(owner, real_no_slash).has(READ | DOWNLOAD) {
            return Err(FilmExecErr::fail(
                "permission_denied",
                format!("无权读取照片 {}（访问权限已被收回）", pp.path),
            ));
        }

        if let Some(&(prev_idx, orig_w, orig_h, ref boxes)) = loaded_idx_by_path.get(&pp.path) {
            if refresh_boxes_and_framing {
                pp.width = orig_w;
                pp.height = orig_h;
                pp.boxes = boxes.clone();
            }
            let mut cloned = out[prev_idx].clone();
            cloned.boxes = pp.boxes.clone();
            if need_frame_bg.contains(&idx) {
                cloned.ensure_frame_bg();
            }
            out.push(cloned);
            continue;
        }

        let (mount, rel) = st.vfs.resolve_in(real_no_slash, false).map_err(|e| {
            tracing::warn!(path = %pp.path, error = %e.message, "vfs resolve_in failed");
            FilmExecErr::fail("photo_not_found", format!("无法定位照片：{}", pp.path))
        })?;

        let entry = with_op_kind(OpKind::Background, mount.driver.stat(&rel))
            .await
            .map_err(|e| match e {
                StorageError::RateLimited { message, .. } => FilmExecErr::fail(
                    "rate_limited",
                    format!("网盘触发访问限流，已停止读取且不自动重试：{message}"),
                ),
                StorageError::NotFound(_) => FilmExecErr::fail(
                    "photo_not_found",
                    format!("照片已被删除或不存在：{}", pp.path),
                ),
                other => {
                    tracing::warn!(path = %pp.path, error = %other, "driver stat failed");
                    FilmExecErr::fail("fetch_failed", format!("读取照片信息失败：{}", pp.path))
                }
            })?;
        if entry.is_dir {
            return Err(FilmExecErr::fail("photo_corrupt", "路径是目录而非照片"));
        }

        let work_hash = FilmWorkCache::work_hash(&pp.path, entry.size, entry.modified_unix);
        let sm_hash =
            GalleryEngine::cache_hash(&pp.path, entry.size, entry.modified_unix, ThumbSize::Sm);
        pinned_work.push(work_cache.pin(&work_hash));
        let disk_work_path = work_cache.work_path(&work_hash);

        // 1. Prefer cached working image on disk (0 extra RAM copy, updating LRU timestamp!);
        //    else build it ONCE from original; else (only when original genuinely cannot be
        //    fetched, never on RateLimited/PermissionDenied) fall back with notice.
        let (bytes_opt, work_path_opt, meta_orig_dims, sm_preview_bytes, is_work_webp) =
            if work_cache.touch_cached_work(&work_hash).await {
                let m = work_cache.read_meta(&work_hash).await.unwrap_or_default();
                let dims = (m.orig_w > 0 && m.orig_h > 0).then_some((m.orig_w, m.orig_h));
                let sm = st.gallery.read_cached(&sm_hash).await;
                (None, Some(disk_work_path.clone()), dims, sm, true)
            } else {
                match work_cache
                    .ensure_work_from_original(
                        st,
                        &pp.path,
                        Arc::clone(&mount),
                        &rel,
                        &entry,
                        cfg.max_photo_bytes,
                    )
                    .await
                {
                    Ok(bundle) => {
                        let dims = (bundle.meta.orig_w > 0 && bundle.meta.orig_h > 0)
                            .then_some((bundle.meta.orig_w, bundle.meta.orig_h));
                        let sm = (!bundle.sm_bytes.is_empty()).then_some(bundle.sm_bytes);
                        if work_cache.has_cached_work(&work_hash).await {
                            (None, Some(disk_work_path.clone()), dims, sm, true)
                        } else {
                            (Some(bundle.work_bytes), None, dims, sm, true)
                        }
                    }
                    Err(api_err) => {
                        // Never silently degrade on 115 rate limit, permission denial, or disk full.
                        if api_err.status == StatusCode::TOO_MANY_REQUESTS
                            || api_err.status == StatusCode::FORBIDDEN
                            || api_err.status == StatusCode::UNAUTHORIZED
                            || api_err.error_code.as_deref() == Some("disk_full")
                            || api_err.status == StatusCode::INSUFFICIENT_STORAGE
                        {
                            return Err(
                                PhotoFetchErr::from_api_err(api_err, &pp.path).into_exec_err()
                            );
                        }

                        // Attempt fallback to 1440 cache -> remote preview -> 480 cache.
                        let lg_hash = GalleryEngine::cache_hash(
                            &pp.path,
                            entry.size,
                            entry.modified_unix,
                            ThumbSize::Lg,
                        );
                        let fallback = if let Some(b) = st.gallery.read_cached(&lg_hash).await {
                            Some((b, "1440 缓存图"))
                        } else if mount.cfg.kind != "fs" {
                            match with_op_kind(OpKind::Background, mount.driver.thumbnail(&rel))
                                .await
                            {
                                Ok(Some(remote)) => fetch_trusted_thumbnail(&remote)
                                    .await
                                    .ok()
                                    .map(|b| (b, "网盘预览图")),
                                Err(StorageError::RateLimited { message, .. }) => {
                                    return Err(FilmExecErr::fail(
                                        "rate_limited",
                                        format!(
                                            "网盘触发访问限流，已停止读取且不自动重试：{message}"
                                        ),
                                    ));
                                }
                                _ => st
                                    .gallery
                                    .read_cached(&sm_hash)
                                    .await
                                    .map(|b| (b, "480 缩略图")),
                            }
                        } else {
                            st.gallery
                                .read_cached(&sm_hash)
                                .await
                                .map(|b| (b, "480 缩略图"))
                        };

                        if let Some((fb_bytes, source_label)) = fallback {
                            let fname = pp.path.rsplit('/').next().unwrap_or(&pp.path);
                            fallback_notices.push(format!(
                                "照片「{fname}」无法读取原图（{}），最终画面已退回使用{source_label}，清晰度可能略低",
                                api_err.message
                            ));
                            (Some(fb_bytes), None, None, None, false)
                        } else {
                            return Err(
                                PhotoFetchErr::from_api_err(api_err, &pp.path).into_exec_err()
                            );
                        }
                    }
                }
            };

        let existing_boxes = pp.boxes.clone();
        let want_bg = need_frame_bg.contains(&idx);
        let _decode_permit = decode_sem
            .acquire()
            .await
            .map_err(|_| FilmExecErr::fail("internal_error", "解码队列不可用"))?;

        let (loaded_photo, orig_w, orig_h, final_boxes) = tokio::task::spawn_blocking(move || {
            if is_work_webp {
                let header_dims = if let Some(ref wp) = work_path_opt {
                    image::ImageReader::open(wp)
                        .ok()
                        .and_then(|r| r.with_guessed_format().ok())
                        .and_then(|r| r.into_dimensions().ok())
                } else if let Some(ref bytes) = bytes_opt {
                    image::ImageReader::new(std::io::Cursor::new(bytes))
                        .with_guessed_format()
                        .ok()
                        .and_then(|r| r.into_dimensions().ok())
                } else {
                    None
                };
                if let Some((dw, dh)) = header_dims {
                    if dw < 16 || dh < 16 {
                        return Err(PhotoFetchErr::Corrupt("图片尺寸过小".into()));
                    }
                    let preview_rgb = if let Some(sm_b) = sm_preview_bytes {
                        image::load_from_memory(&sm_b).map(|im| im.into_rgb8()).ok()
                    } else {
                        None
                    };
                    let preview_rgb = match preview_rgb {
                        Some(p) => Arc::new(p),
                        None => {
                            let full_bytes_owned;
                            let slice: &[u8] = if let Some(ref wp) = work_path_opt {
                                full_bytes_owned = std::fs::read(wp).map_err(|_| {
                                    PhotoFetchErr::Corrupt("工作图缓存读取失败".into())
                                })?;
                                &full_bytes_owned
                            } else {
                                bytes_opt.as_deref().unwrap_or(&[])
                            };
                            let full = image::load_from_memory(slice)
                                .map_err(|_| {
                                    PhotoFetchErr::Corrupt("图片文件已损坏或格式不支持".into())
                                })?
                                .into_rgb8();
                            let max_e = dw.max(dh);
                            let p = if max_e > 480 {
                                let sc = 480.0 / max_e as f32;
                                image::imageops::resize(
                                    &full,
                                    ((dw as f32 * sc).round() as u32).max(16),
                                    ((dh as f32 * sc).round() as u32).max(16),
                                    image::imageops::FilterType::Triangle,
                                )
                            } else {
                                full
                            };
                            Arc::new(p)
                        }
                    };
                    let (ow, oh) = meta_orig_dims.unwrap_or((dw, dh));
                    let boxes = if refresh_boxes_and_framing {
                        fill_missing_boxes(&preview_rgb, &existing_boxes)
                    } else {
                        existing_boxes
                    };
                    let lp = if let Some(wp) = work_path_opt {
                        LoadedPhoto::from_work_path(
                            wp,
                            dw,
                            dh,
                            ow,
                            oh,
                            preview_rgb,
                            boxes.clone(),
                            want_bg,
                        )
                    } else {
                        LoadedPhoto::from_work_webp(
                            Arc::new(bytes_opt.unwrap_or_default()),
                            dw,
                            dh,
                            ow,
                            oh,
                            preview_rgb,
                            boxes.clone(),
                            want_bg,
                        )
                    };
                    return Ok((lp, ow, oh, boxes));
                }
            }

            let bytes = match bytes_opt {
                Some(b) => b,
                None => match work_path_opt.and_then(|wp| std::fs::read(wp).ok()) {
                    Some(b) => b,
                    None => {
                        return Err(PhotoFetchErr::Corrupt("图片文件已损坏或格式不支持".into()))
                    }
                },
            };

            let (orientation, _exif) = parse_exif_and_orientation(&bytes);
            let mut dyn_img = image::load_from_memory(&bytes)
                .map_err(|_| PhotoFetchErr::Corrupt("图片文件已损坏或格式不支持".into()))?;
            drop(bytes);
            if let Some(orient) = orientation {
                if orient != Orientation::NoTransforms {
                    dyn_img.apply_orientation(orient);
                }
            }
            let rgb = dyn_img.into_rgb8();
            let (dw, dh) = rgb.dimensions();
            if dw < 16 || dh < 16 {
                return Err(PhotoFetchErr::Corrupt("图片尺寸过小".into()));
            }
            let (ow, oh) = meta_orig_dims.unwrap_or((dw, dh));
            // Keep landscape up to 2560px (native 1920px height on 4:3!) and portrait up to 1920px.
            let max_edge = LoadedPhoto::max_working_edge(dw, dh);
            let working = if dw.max(dh) > max_edge {
                let scale = max_edge as f32 / dw.max(dh) as f32;
                let nw = ((dw as f32 * scale).round() as u32).max(16);
                let nh = ((dh as f32 * scale).round() as u32).max(16);
                image::imageops::resize(&rgb, nw, nh, image::imageops::FilterType::Triangle)
            } else {
                rgb
            };
            let boxes = if refresh_boxes_and_framing {
                fill_missing_boxes(&working, &existing_boxes)
            } else {
                existing_boxes
            };
            let lp = LoadedPhoto::from_rgb(working, boxes.clone(), want_bg);
            Ok((lp, ow, oh, boxes))
        })
        .await
        .map_err(|_| FilmExecErr::fail("internal_error", "图片解码线程异常"))?
        .map_err(PhotoFetchErr::into_exec_err)?;

        if pp.width != orig_w || pp.height != orig_h {
            pp.width = orig_w;
            pp.height = orig_h;
            dims_changed = true;
        }
        if refresh_boxes_and_framing {
            pp.boxes = final_boxes.clone();
        }

        loaded_idx_by_path.insert(pp.path.clone(), (idx, orig_w, orig_h, final_boxes));
        out.push(loaded_photo);
    }
    trim_allocator_heaps();

    // Recompute `shot.framed` on rerender (or when Phase 2 work-image dimensions updated Phase 1 thumb dims).
    if refresh_boxes_and_framing || dims_changed {
        recompute_plan_framing(plan, &mut out);
    }

    Ok((out, fallback_notices))
}

fn recompute_plan_framing(plan: &mut FilmPlan, loaded: &mut [LoadedPhoto]) {
    for s in &mut plan.shots {
        if s.layout == LayoutKind::Single {
            if let Some(&pi) = s.photo_indices.first() {
                if let Some(p) = plan.photos.get(pi) {
                    let want_frame = p.force_frame
                        || needs_frame_for_photo_boxes(
                            p.width,
                            p.height,
                            s.motion,
                            s.transition,
                            &p.boxes,
                        );
                    s.framed = want_frame;
                }
            }
        }
    }
    cap_fast_template_frames(&plan.template, &plan.photos, &mut plan.shots);
    for s in &plan.shots {
        if s.framed {
            for &pi in &s.photo_indices {
                if let Some(lp) = loaded.get_mut(pi) {
                    lp.ensure_frame_bg();
                }
            }
        }
    }
}

fn build_initial_ai_meta(
    template: &FilmTemplate,
    music: &crate::film::schema::MusicTrack,
    template_is_ai: bool,
) -> FilmAiMeta {
    let music_kind = if music.is_test {
        "test_synth"
    } else if music.id.starts_with("ai_music_") {
        "composed_ai"
    } else if music.is_ai_generated {
        "library_ai"
    } else {
        "library"
    };
    FilmAiMeta {
        used_ai: false,
        director: AiStageSource::RuleOnly,
        vision: AiStageSource::RuleOnly,
        copy: AiStageSource::RuleOnly,
        template: if template_is_ai || template.ai_designed {
            AiStageSource::Ai
        } else if find_builtin_template(&template.id).is_some() {
            AiStageSource::Builtin
        } else {
            AiStageSource::Custom
        },
        music: MusicProvenance {
            kind: music_kind.into(),
            source_label: music.source.clone(),
            model: music
                .source
                .as_deref()
                .filter(|s| s.contains("lyria") || s.contains("AI"))
                .map(String::from),
            is_ai_generated: music.is_ai_generated,
            synthid_watermarked: music.synthid_watermarked,
            c2pa_in_source: music.has_c2pa,
            // Re-encoding/loudnorm + H.264/AAC MP4 muxing does not preserve original ID3 C2PA signatures.
            c2pa_preserved_in_mp4: false,
        },
        models_used: Vec::new(),
        ai_components: Vec::new(),
        notices: Vec::new(),
        total_estimated_cost_usd: 0.0,
    }
}

fn finalize_ai_meta(meta: &mut FilmAiMeta) {
    let mut comps = Vec::new();
    if meta.director == AiStageSource::Ai {
        comps.push("选片编排".to_string());
    }
    if meta.vision == AiStageSource::Ai {
        comps.push("看图认主体".to_string());
    }
    if matches!(
        meta.copy,
        AiStageSource::Ai | AiStageSource::PartialFallback
    ) {
        comps.push("文案与花字".to_string());
    }
    if meta.template == AiStageSource::Ai {
        comps.push("模板设计".to_string());
    }
    if meta.music.is_ai_generated {
        comps.push("AI 配乐".to_string());
    }
    meta.used_ai = !comps.is_empty();
    meta.ai_components = comps;
    meta.total_estimated_cost_usd =
        (meta.total_estimated_cost_usd * 1_000_000.0).round() / 1_000_000.0;
}

/// Parses `"YYYY-MM"` into exact wall-clock bounds `[month_start, month_end)` in seconds.
pub fn parse_month_bounds(month: &str) -> ApiResult<(i64, i64)> {
    let s = month.trim();
    let (ys, ms) = s
        .split_once('-')
        .ok_or_else(|| ApiError::bad("month 格式必须为 YYYY-MM"))?;
    let y: i32 = ys
        .parse()
        .map_err(|_| ApiError::bad("month 年份格式无效"))?;
    let m: u32 = ms
        .parse()
        .map_err(|_| ApiError::bad("month 月份格式无效"))?;
    if !(1..=12).contains(&m) {
        return Err(ApiError::bad("month 月份必须在 01–12 之间"));
    }
    let start = ymd_to_unix(y, m, 1);
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let end = ymd_to_unix(ny, nm, 1);
    Ok((start, end))
}

/// Collects candidate photos from a directory (optionally filtered by `"YYYY-MM"`).
/// Never reads photo file contents synchronously during creation: when `month_filter` is set,
/// filters using indexed `photo_meta.taken_at` or local-adjusted `modified_unix` widened by ±1 day
/// so boundary files stay as candidates and are strictly filtered after background Phase-1 EXIF
/// analysis. When more than `max_candidates` readable images match, sorts chronologically and
/// samples evenly across the timeline.
pub async fn collect_dir_photos(
    st: &AppState,
    p: &Principal,
    source_dir: &str,
    month_filter: Option<&str>,
    max_candidates: usize,
) -> ApiResult<Vec<String>> {
    let real_dir = p.map_in(source_dir)?;
    st.authorize(
        p,
        &real_dir,
        READ | DOWNLOAD,
        crate::auth::CH_API,
        "film_scan",
    )?;
    let (mount, rel) = st.vfs.resolve_in(&real_dir, false)?;
    let entries = mount.driver.list(&rel).await?;

    let month_bounds = month_filter
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(parse_month_bounds)
        .transpose()?;

    // Collect readable image paths using ONLY directory metadata + `photo_meta` (zero photo reads!).
    let mut core_timed: Vec<(i64, String)> = Vec::new();
    let mut boundary_timed: Vec<(i64, String)> = Vec::new();
    for e in entries {
        if e.is_dir || !is_supported_image(&e.name) {
            continue;
        }
        let real = format!("{}/{}", mount.cfg.name, e.path);
        if !st.perms(p, &real).has(READ | DOWNLOAD) {
            continue;
        }
        let full = format!("/{real}");
        let db_ts: Option<Option<i64>> =
            sqlx::query_scalar("SELECT taken_at FROM photo_meta WHERE path = ?")
                .bind(&full)
                .fetch_optional(&st.db)
                .await?;
        let db_taken = db_ts.flatten();
        let mod_wall = e.modified_unix.map(utc_to_local_wall_clock);

        if let Some((m_start, m_end)) = month_bounds {
            // Coarse pre-filter widened by ±1 day to cover any UTC/timezone offset difference
            // (e.g. Beijing 2026-06-01 03:00 with UTC taken_at 2026-05-31 19:00, or Americas
            // 2026-06-30 23:00 with UTC taken_at 2026-07-01 04:00). Strict wall-clock exclusion
            // runs in background Phase 1 after EXIF is read.
            let coarse_ts = db_taken.or(mod_wall);
            let Some(ct) = coarse_ts else { continue };
            if ct < m_start - 86_400 || ct >= m_end + 86_400 {
                continue;
            }
            if ct >= m_start && ct < m_end {
                core_timed.push((ct, full));
            } else {
                boundary_timed.push((ct, full));
            }
        } else {
            let ts = db_taken.or(mod_wall);
            core_timed.push((ts.unwrap_or(i64::MAX), full));
        }
    }

    core_timed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    boundary_timed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    if boundary_timed.is_empty() {
        let paths: Vec<String> = core_timed.into_iter().map(|(_, path)| path).collect();
        return Ok(uniform_sample_paths(&paths, max_candidates));
    }

    if core_timed.len() + boundary_timed.len() <= max_candidates || max_candidates == 0 {
        let mut combined = core_timed;
        combined.extend(boundary_timed);
        combined.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        return Ok(combined.into_iter().map(|(_, path)| path).collect());
    }

    // Reserve up to 1/4 of candidate slots (or whatever core doesn't fill) for ±1-day boundary
    // files so out-of-month neighbors never crowd out core-month photos while true timezone-shifted
    // boundary photos still get a fair chance to enter Phase 1.
    let boundary_cap = boundary_timed
        .len()
        .min((max_candidates / 4).max(max_candidates.saturating_sub(core_timed.len())));
    let core_cap = max_candidates.saturating_sub(boundary_cap);

    let core_paths: Vec<String> = core_timed.into_iter().map(|(_, path)| path).collect();
    let boundary_paths: Vec<String> = boundary_timed.into_iter().map(|(_, path)| path).collect();
    let mut out = uniform_sample_paths(&core_paths, core_cap);
    out.extend(uniform_sample_paths(&boundary_paths, boundary_cap));
    Ok(out)
}

/// Uniformly samples up to `max_count` items spanning the full ordered slice `[0..len-1]`.
pub fn uniform_sample_paths(paths: &[String], max_count: usize) -> Vec<String> {
    let n = paths.len();
    if n <= max_count || max_count == 0 {
        return paths.to_vec();
    }
    if max_count == 1 {
        return vec![paths[0].clone()];
    }
    (0..max_count)
        .map(|i| {
            let idx = i * (n - 1) / (max_count - 1);
            paths[idx].clone()
        })
        .collect()
}

/// Validates and applies a same-template / same-seed rerender patch (caption edits, photo swaps,
/// and/or music change) against a saved `FilmPlan`.
pub fn apply_rerender_patches(
    base_plan: &FilmPlan,
    new_music: Option<&ResolvedTrack>,
    caption_patches: &HashMap<String, CaptionOverride>,
    photo_swaps: &[(usize, String, Option<PhotoBoxes>)],
) -> Result<FilmPlan, String> {
    let mut plan = base_plan.clone();

    // Validate caption overrides using the exact same rules as creation.
    validate_caption_overrides(&plan.template, caption_patches)?;

    // Apply photo swaps by index in `plan.photos`.
    for (idx, new_path, boxes_opt) in photo_swaps {
        let Some(slot) = plan.photos.get_mut(*idx) else {
            return Err(format!(
                "替换的照片索引越界: {idx}（共 {} 张）",
                plan.photos.len()
            ));
        };
        slot.path = new_path.clone();
        if let Some(b) = boxes_opt {
            slot.boxes = b.clone();
            plan.candidate_boxes.insert(new_path.clone(), b.clone());
        } else {
            slot.boxes = PhotoBoxes::default();
        }
        if !plan.candidate_paths.iter().any(|p| p == new_path) {
            plan.candidate_paths.push(new_path.clone());
        }
    }

    // Recompute `framed` right away for ALL single shots (including rewind shots!).
    for s in &mut plan.shots {
        if s.layout == LayoutKind::Single {
            if let Some(&pi) = s.photo_indices.first() {
                if let Some(p) = plan.photos.get(pi) {
                    s.framed = p.force_frame
                        || needs_frame_for_photo_boxes(
                            p.width,
                            p.height,
                            s.motion,
                            s.transition,
                            &p.boxes,
                        );
                }
            }
        }
    }
    cap_fast_template_frames(&plan.template, &plan.photos, &mut plan.shots);

    // Apply validated caption edits and track which 1-based sentences / slot IDs changed.
    let mut edited_caption_nums: HashSet<usize> = HashSet::new();
    let mut edited_caption_ids: HashSet<String> = HashSet::new();
    for (idx, cap) in plan.captions.iter_mut().enumerate() {
        if let Some(ov) = caption_patches.get(&cap.id) {
            if let Some(ref t) = ov.text {
                let changed = normalize_caption_for_repeat_check(t)
                    != normalize_caption_for_repeat_check(&cap.text)
                    || t != &cap.text;
                if changed {
                    edited_caption_nums.insert(idx + 1);
                    edited_caption_ids.insert(cap.id.clone());
                }
                cap.text = t.clone();
            }
            if let Some(s) = ov.style {
                cap.style = s;
            }
            if let Some(c) = ov.color {
                cap.color = c;
            }
            if let Some(d) = ov.deco {
                cap.deco = d;
            }
        }
    }

    // Always clear previous render's preview-fallback notices when creating a new version
    // (the worker's `load_selected_photos` recomputes exact live fallback notices for THIS render),
    // and prune stale "unchanged sentence" / "overlength caption" notices for manually edited slots.
    if let Some(mut m) = plan
        .ai_meta
        .as_ref()
        .and_then(|v| serde_json::from_value::<FilmAiMeta>(v.clone()).ok())
    {
        m.notices.retain(|n| !is_fallback_preview_notice(n));
        if !edited_caption_nums.is_empty() {
            prune_edited_caption_notices(&mut m, &edited_caption_nums, &edited_caption_ids);
        }
        finalize_ai_meta(&mut m);
        plan.ai_meta = serde_json::to_value(&m).ok();
    }

    // If music changed, re-align all shot & caption timestamps onto the new track's beat table!
    if let Some(track) = new_music {
        plan.music_id = track.meta.id.clone();
        plan.music_bpm = track.meta.bpm;
        plan.music_is_test = track.meta.is_test;
        let beat0 = track.meta.time_at_beat(0.0).max(0.0);
        plan.music_beat0_secs = beat0;
        for s in &mut plan.shots {
            s.start_secs = (track.meta.time_at_beat(s.start_beat) - beat0).max(0.0);
            s.end_secs = (track.meta.time_at_beat(s.end_beat) - beat0)
                .max(s.start_secs + 1.0 / FILM_FPS as f64);
            s.start_frame = (s.start_secs * FILM_FPS as f64).round() as u32;
            s.end_frame = ((s.end_secs * FILM_FPS as f64).round() as u32).max(s.start_frame + 1);
        }
        for k in 0..plan.shots.len().saturating_sub(1) {
            let next_start = plan.shots[k + 1].start_frame;
            plan.shots[k].end_frame = next_start.max(plan.shots[k].start_frame + 1);
        }
        plan.total_frames = plan
            .shots
            .last()
            .map(|s| s.end_frame)
            .unwrap_or(FILM_FPS * 30);
        plan.duration_secs = plan.total_frames as f64 / FILM_FPS as f64;
        for c in &mut plan.captions {
            c.start_secs = (track.meta.time_at_beat(c.start_beat) - beat0).max(0.0);
            c.end_secs = (track.meta.time_at_beat(c.end_beat) - beat0)
                .min(plan.duration_secs)
                .max(c.start_secs + 0.25);
        }
    }

    // Strictly verify actual resulting plan duration is within [28, 33] seconds!
    if !(MIN_DURATION_SECS..=MAX_DURATION_SECS).contains(&plan.duration_secs) {
        return Err(format!(
            "重渲染后的实际片长为 {:.2}s，不在允许范围 {:.0}–{:.0}s 内，请搭配节奏匹配的模板与音乐",
            plan.duration_secs, MIN_DURATION_SECS, MAX_DURATION_SECS
        ));
    }

    plan.schema_version = FILM_SCHEMA_VERSION;
    Ok(plan)
}

fn is_fallback_preview_notice(notice: &str) -> bool {
    notice.contains("退回使用") && (notice.starts_with("照片「") || notice.contains("无法读取原图"))
}

fn extract_sentence_number(segment: &str) -> Option<usize> {
    let rest = segment.split_once('第')?.1;
    let digits: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    let after = rest.trim_start().strip_prefix(&digits)?.trim_start();
    if !after.starts_with('句') {
        return None;
    }
    digits.parse::<usize>().ok()
}

fn prune_edited_caption_notices(
    ai_meta: &mut FilmAiMeta,
    edited_nums: &HashSet<usize>,
    edited_ids: &HashSet<String>,
) {
    let mut updated = Vec::with_capacity(ai_meta.notices.len());
    for notice in ai_meta.notices.drain(..) {
        if notice.contains("未能换成功") {
            // Standard format:
            // "AI 重写后以下文案仍与上一版相同，未能换成功：第 1 句（标题）、第 3 句（结尾）（已保留原句，可在右侧手动修改）"
            if let Some((prefix, rest)) = notice.split_once("未能换成功：") {
                let (list_part, suffix) = if let Some((l, s)) = rest.split_once("（已保留原句")
                {
                    (l, format!("（已保留原句{s}"))
                } else {
                    (rest, String::new())
                };
                let remaining: Vec<&str> = list_part
                    .split('、')
                    .map(str::trim)
                    .filter(|seg| !seg.is_empty())
                    .filter(|seg| {
                        extract_sentence_number(seg).is_none_or(|n| !edited_nums.contains(&n))
                    })
                    .collect();
                if !remaining.is_empty() {
                    updated.push(format!(
                        "{prefix}未能换成功：{}{suffix}",
                        remaining.join("、")
                    ));
                }
                continue;
            }
            // Fallback format (e.g. "第 1 句未能换成功" or "第 1 句、第 3 句未能换成功"):
            let mut mentioned = Vec::new();
            let mut cursor = notice.as_str();
            while let Some(pos) = cursor.find('第') {
                let sub = &cursor[pos..];
                if let Some(n) = extract_sentence_number(sub) {
                    mentioned.push(n);
                }
                cursor = &sub['第'.len_utf8()..];
            }
            if !mentioned.is_empty() && mentioned.iter().all(|n| edited_nums.contains(n)) {
                continue;
            }
        } else if notice.contains("部分 AI 文案超长") {
            if let Some((prefix, rest)) = notice.split_once('（') {
                if let Some((slots_str, tail)) = rest.split_once('）') {
                    let remaining: Vec<&str> = slots_str
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !edited_ids.contains(*s))
                        .collect();
                    if remaining.is_empty() {
                        continue;
                    }
                    updated.push(format!("{prefix}（{}）{tail}", remaining.join(", ")));
                    continue;
                }
            }
        }
        updated.push(notice);
    }
    ai_meta.notices = updated;
}
