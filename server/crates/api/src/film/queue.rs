//! Global single-render film task queue, persistence, cancellation, restart recovery,
//! double permission verification, remote mount protection (115 rate-limit stop, thumbnail
//! preference, concurrency/size/count caps), and non-destructive quota enforcement.
use crate::auth::{now, Principal};
use crate::error::{ApiError, ApiResult};
use crate::film::audio::check_ffmpeg_available;
use crate::film::layout::fill_missing_boxes;
use crate::film::music::{resolve_track, ResolvedTrack};
use crate::film::picker::{
    analyze_image_features, build_rule_plan, decode_embedding_blob, AnalyzedPhoto,
};
use crate::film::render::{render_plan_to_mp4, LoadedPhoto, RenderContext};
use crate::film::schema::{
    FilmPlan, FilmTemplate, PhotoBoxes, FILM_SCHEMA_VERSION, MIN_PHOTOS_REQUIRED,
};
use crate::gallery::media::{is_supported_image, parse_exif_and_orientation, ThumbSize};
use crate::mount_guard::{is_p115_kind, with_op_kind, OpKind};
use crate::video_cover::fetch_trusted_thumbnail;
use crate::AppState;
use axum::http::StatusCode;
use drivehub_core::acl::{DOWNLOAD, READ};
use drivehub_storage::StorageError;
use futures::{stream, StreamExt, TryStreamExt};
use image::RgbImage;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::Notify;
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
}

/// Persisted payload stored in `film_jobs.plan_json` covering both pending-auto-pick jobs
/// (before candidate photos are analyzed) and materialized `FilmPlan`s.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum StoredJobPlan {
    /// Initial auto-pick request waiting for worker execution; replaced with `Materialized`
    /// once photos are fetched & planned.
    PendingAutoPick {
        seed: u64,
        template: FilmTemplate,
        music_id: String,
        candidate_paths: Vec<String>,
        #[serde(default)]
        photo_boxes: HashMap<String, PhotoBoxes>,
        #[serde(default)]
        caption_overrides: HashMap<String, CaptionOverride>,
        #[serde(default)]
        explicit_order: bool,
    },
    /// Complete deterministic plan (preserved after render so editing captions / swapping photos
    /// can re-render from the exact same recipe).
    Materialized(Box<FilmPlan>),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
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

/// Global film rendering engine & single-concurrency queue coordinator.
pub struct FilmEngine {
    cfg: Mutex<FilmConfig>,
    notify: Notify,
    active_cancels: Mutex<HashMap<i64, Arc<AtomicBool>>>,
    /// Optional test hook pausing right after a job enters `running` (used for deterministic concurrency/cancel tests).
    test_hold_before_fetch: Mutex<Option<Duration>>,
}

impl FilmEngine {
    pub fn new(data_dir: Option<&Path>) -> Arc<Self> {
        Self::with_config(FilmConfig::from_env(data_dir))
    }

    pub fn with_config(cfg: FilmConfig) -> Arc<Self> {
        Arc::new(Self {
            cfg: Mutex::new(cfg),
            notify: Notify::new(),
            active_cancels: Mutex::new(HashMap::new()),
            test_hold_before_fetch: Mutex::new(None),
        })
    }

    pub fn config(&self) -> FilmConfig {
        self.cfg.lock().unwrap().clone()
    }

    pub fn set_config(&self, cfg: FilmConfig) {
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

        let recovered = recover_interrupted_jobs(&st.db).await?;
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

    /// Cancels a queued or running job. Returns updated status (`"cancelled"`).
    pub async fn cancel_job(&self, db: &sqlx::SqlitePool, job_id: i64) -> ApiResult<bool> {
        let ts = now();
        // Fast path: cancel while still queued.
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

        // Running path: signal cancellation token and mark cancelled.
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

                    let res = self.execute_job(&st, &job, Arc::clone(&cancel_flag)).await;

                    {
                        self.active_cancels.lock().unwrap().remove(&job.id);
                    }

                    match res {
                        Ok(done) => {
                            // If user cancelled right at the end, do not overwrite cancelled state & remove output residue.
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
        std::fs::create_dir_all(&job_tmp)
            .map_err(|e| FilmExecErr::fail("io_error", format!("创建临时目录失败: {e}")))?;
        let _tmp_guard = TempDirGuard(job_tmp.clone());

        // 2. Check free disk space BEFORE heavy work.
        check_free_disk_space(&cfg.films_dir, cfg.min_free_disk_bytes)?;

        // 3. Check ffmpeg availability.
        check_ffmpeg_available(&cfg.ffmpeg_bin)
            .await
            .map_err(|m| FilmExecErr::fail("ffmpeg_missing", m))?;

        // 4. Reload owner user & build fresh Principal for render-time permission re-check.
        let owner_principal = load_owner_principal(st, job.owner_id).await?;

        // 5. Parse stored plan.
        let stored: StoredJobPlan = serde_json::from_str(&job.plan_json)
            .map_err(|e| FilmExecErr::fail("invalid_plan", format!("任务方案损坏: {e}")))?;

        let _ = update_job_stage(&st.db, job.id, "fetching", 0.05).await;

        let (plan, resolved_track, loaded_photos) = match stored {
            StoredJobPlan::PendingAutoPick {
                seed,
                template,
                music_id,
                candidate_paths,
                photo_boxes,
                caption_overrides,
                explicit_order,
            } => {
                let track = resolve_track(&cfg.music_dir(), &cfg.music_cache_dir(), &music_id)
                    .map_err(|m| FilmExecErr::fail("music_not_found", m))?;

                let fetched = fetch_and_analyze_candidates(
                    st,
                    &owner_principal,
                    &cfg,
                    &candidate_paths,
                    &photo_boxes,
                    &cancel_flag,
                    false,
                )
                .await?;

                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }

                let _ = update_job_stage(&st.db, job.id, "selecting", 0.16).await;

                let mut output = build_rule_plan(
                    &fetched.analyzed,
                    &template,
                    &track.meta,
                    seed,
                    fetched.skipped_corrupt,
                    explicit_order,
                )
                .map_err(|m| FilmExecErr::fail("insufficient_photos", m))?;

                // Apply any user-supplied caption overrides.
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

                let loaded = materialize_loaded_photos(&output.plan, fetched.images_by_path)?;
                (output.plan, track, loaded)
            }
            StoredJobPlan::Materialized(plan_box) => {
                let plan = *plan_box;
                let track = resolve_track(&cfg.music_dir(), &cfg.music_cache_dir(), &plan.music_id)
                    .map_err(|m| FilmExecErr::fail("music_not_found", m))?;

                let paths: Vec<String> = plan.photos.iter().map(|p| p.path.clone()).collect();
                let mut boxes_map = HashMap::new();
                for p in &plan.photos {
                    boxes_map.insert(p.path.clone(), p.boxes.clone());
                }
                let fetched = fetch_and_analyze_candidates(
                    st,
                    &owner_principal,
                    &cfg,
                    &paths,
                    &boxes_map,
                    &cancel_flag,
                    true,
                )
                .await?;

                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }

                let mut updated_plan = plan;
                // Update any newly filled boxes & dimensions if a photo was swapped.
                let analyzed_map: HashMap<&str, &AnalyzedPhoto> = fetched
                    .analyzed
                    .iter()
                    .map(|a| (a.path.as_str(), a))
                    .collect();
                for pp in &mut updated_plan.photos {
                    if let Some(a) = analyzed_map.get(pp.path.as_str()) {
                        pp.width = a.width;
                        pp.height = a.height;
                        pp.boxes = a.boxes.clone();
                    }
                }
                let loaded = materialize_loaded_photos(&updated_plan, fetched.images_by_path)?;
                (updated_plan, track, loaded)
            }
        };

        // Persist materialized plan immediately so clients can inspect it even while rendering.
        let plan_json_str = serde_json::to_string(&StoredJobPlan::Materialized(Box::new(
            plan.clone(),
        )))
        .map_err(|e| FilmExecErr::fail("serialize_error", format!("序列化方案失败: {e}")))?;
        let _ = sqlx::query("UPDATE film_jobs SET plan_json=?, stage='rendering', progress=0.20, updated_at=? WHERE id=?")
            .bind(&plan_json_str)
            .bind(now())
            .bind(job.id)
            .execute(&st.db)
            .await;

        let ctx = Arc::new(RenderContext::new(plan.clone(), loaded_photos));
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
        .await
        .map_err(|m| {
            if cancel_flag.load(Ordering::SeqCst) || m == "任务已取消" {
                FilmExecErr::Cancelled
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
        // Setup-mode owner (no user accounts created yet).
        return Ok(Principal::anonymous(true, String::new()));
    }
    let user = st
        .load_user(owner_id)
        .await
        .map_err(|e| FilmExecErr::fail("db_error", format!("读取用户信息失败: {}", e.message)))?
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

struct FetchedCandidates {
    analyzed: Vec<AnalyzedPhoto>,
    images_by_path: HashMap<String, RgbImage>,
    skipped_corrupt: Vec<String>,
}

/// Fetches candidate photos with:
/// - Render-time ACL re-verification per photo
/// - Per-mount concurrency & pacing (`OpKind::Background`)
/// - Immediate stop without auto-retry on 115 / mount rate-limiting
/// - Preference for local `gallery` `lg` cache or remote provider thumbnail for large files
/// - EXIF orientation correction & corrupt-file handling
async fn fetch_and_analyze_candidates(
    st: &AppState,
    owner: &Principal,
    cfg: &FilmConfig,
    paths: &[String],
    provided_boxes: &HashMap<String, PhotoBoxes>,
    cancel_flag: &Arc<AtomicBool>,
    strict_all_required: bool,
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

    if !strict_all_required && unique_paths.len() < MIN_PHOTOS_REQUIRED {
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

    // Group paths by mount so per-mount concurrency (1 for p115, 2 for remote, 4 for fs) is strictly enforced.
    let mut analyzed = Vec::with_capacity(unique_paths.len());
    let mut images_by_path = HashMap::new();
    let mut skipped_corrupt = Vec::new();

    // Pre-fetch embeddings and photo_meta for these paths in bulk.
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

    for (mount_name, mpaths) in by_mount {
        let mount = st.vfs.get(&mount_name).ok_or_else(|| {
            FilmExecErr::fail(
                "mount_unavailable",
                format!("挂载点 {mount_name} 不存在或已停用"),
            )
        })?;
        let conc = if is_p115_kind(&mount.cfg.kind) {
            1
        } else if mount.cfg.kind == "fs" {
            4
        } else {
            2
        };

        // For 115 mounts, fetch sequentially so rate-limit stops immediately on the very first error.
        let mut results = Vec::with_capacity(mpaths.len());
        if conc == 1 {
            for p in mpaths {
                if cancel_flag.load(Ordering::SeqCst) {
                    return Err(FilmExecErr::Cancelled);
                }
                let r = fetch_one_photo(
                    st,
                    owner,
                    cfg,
                    &p,
                    provided_boxes.get(&p).cloned().unwrap_or_default(),
                    meta_map.get(&p),
                    embed_map.get(&p).cloned(),
                )
                .await;
                match r {
                    Ok(item) => results.push(Ok(item)),
                    Err(e @ PhotoFetchErr::RateLimited(_)) => return Err(e.into_exec_err()),
                    Err(e @ PhotoFetchErr::PermissionDenied(_)) => return Err(e.into_exec_err()),
                    Err(e @ PhotoFetchErr::NotFound(_)) if strict_all_required => {
                        return Err(e.into_exec_err())
                    }
                    Err(e @ PhotoFetchErr::Corrupt(_)) if strict_all_required => {
                        return Err(e.into_exec_err())
                    }
                    Err(e) => results.push(Err((p, e))),
                }
            }
        } else {
            let mut strm = stream::iter(mpaths.into_iter().map(|p| {
                let st = st.clone();
                let owner = owner.clone();
                let cfg = cfg.clone();
                let pbox = provided_boxes.get(&p).cloned().unwrap_or_default();
                let meta = meta_map.get(&p).cloned();
                let emb = embed_map.get(&p).cloned();
                async move {
                    let res =
                        fetch_one_photo(&st, &owner, &cfg, &p, pbox, meta.as_ref(), emb).await;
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
                    Err(e @ PhotoFetchErr::NotFound(_)) if strict_all_required => {
                        return Err(e.into_exec_err())
                    }
                    Err(e @ PhotoFetchErr::Corrupt(_)) if strict_all_required => {
                        return Err(e.into_exec_err())
                    }
                    Err(e) => results.push(Err((p, e))),
                }
            }
        }

        for r in results {
            match r {
                Ok((ap, img)) => {
                    images_by_path.insert(ap.path.clone(), img);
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
    }

    // Preserve original input order for deterministic behavior across concurrent fetches.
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

    if !strict_all_required && analyzed.len() < MIN_PHOTOS_REQUIRED {
        let missing = MIN_PHOTOS_REQUIRED - analyzed.len();
        return Err(FilmExecErr::fail(
            "insufficient_photos",
            format!(
                "有效照片数量不足：跳过 {} 张损坏或已删除文件后仅剩 {} 张，一键成片至少需要 {} 张（还差 {} 张）",
                skipped_corrupt.len(),
                analyzed.len(),
                MIN_PHOTOS_REQUIRED,
                missing
            ),
        ));
    }

    Ok(FetchedCandidates {
        analyzed,
        images_by_path,
        skipped_corrupt,
    })
}

enum PhotoFetchErr {
    PermissionDenied(String),
    RateLimited(String),
    NotFound(String),
    Corrupt(String),
    Other(String),
}

impl PhotoFetchErr {
    fn into_exec_err(self) -> FilmExecErr {
        match self {
            PhotoFetchErr::PermissionDenied(m) => FilmExecErr::fail("permission_denied", m),
            PhotoFetchErr::RateLimited(m) => FilmExecErr::fail("rate_limited", m),
            PhotoFetchErr::NotFound(m) => FilmExecErr::fail("photo_not_found", m),
            PhotoFetchErr::Corrupt(m) => FilmExecErr::fail("photo_corrupt", m),
            PhotoFetchErr::Other(m) => FilmExecErr::fail("fetch_failed", m),
        }
    }
}

async fn fetch_one_photo(
    st: &AppState,
    owner: &Principal,
    cfg: &FilmConfig,
    real_path: &str,
    provided_boxes: PhotoBoxes,
    cached_meta: Option<&(Option<i64>, bool, String)>,
    embedding: Option<Vec<f32>>,
) -> Result<(AnalyzedPhoto, RgbImage), PhotoFetchErr> {
    let real_no_slash = real_path.trim_start_matches('/');

    // 1. Render-time ACL re-check!
    if !st.perms(owner, real_no_slash).has(READ | DOWNLOAD) {
        return Err(PhotoFetchErr::PermissionDenied(format!(
            "无权读取照片 {real_path}（访问权限已被收回）"
        )));
    }

    let (mount, rel) = st
        .vfs
        .resolve_in(real_no_slash, false)
        .map_err(|e| PhotoFetchErr::NotFound(format!("无法定位照片 {real_path}: {}", e.message)))?;

    // Check mount cooldown BEFORE touching upstream (115 protection).
    if mount.runtime.is_in_cooldown() {
        let cd = mount.runtime.snapshot();
        return Err(PhotoFetchErr::RateLimited(cd.message.unwrap_or_else(
            || "网盘触发访问限流，已停止读取，请稍后再试".into(),
        )));
    }

    // Stat the entry under OpKind::Background.
    let entry = with_op_kind(OpKind::Background, mount.driver.stat(&rel))
        .await
        .map_err(|e| match e {
            StorageError::RateLimited { message, .. } => PhotoFetchErr::RateLimited(format!(
                "网盘触发访问限流，已停止读取且不自动重试：{message}"
            )),
            StorageError::NotFound(_) => {
                PhotoFetchErr::NotFound(format!("照片已被删除或不存在：{real_path}"))
            }
            other => PhotoFetchErr::Other(format!("读取照片信息失败：{other}")),
        })?;

    if entry.is_dir {
        return Err(PhotoFetchErr::Corrupt("路径是目录而非照片".into()));
    }

    // 2. Try local gallery `lg` WebP cache first (fast, zero remote bandwidth).
    let mut raw_bytes: Option<Vec<u8>> = None;
    let lg_hash = crate::gallery::media::GalleryEngine::cache_hash(
        real_path,
        entry.size,
        entry.modified_unix,
        ThumbSize::Lg,
    );
    if let Some(cached) = st.gallery.read_cached(&lg_hash).await {
        raw_bytes = Some(cached);
    }

    // 3. For large remote photos, prefer provider's remote thumbnail when resolution is sufficient.
    if raw_bytes.is_none()
        && mount.cfg.kind != "fs"
        && entry.size > cfg.thumb_prefer_threshold_bytes
    {
        match with_op_kind(OpKind::Background, mount.driver.thumbnail(&rel)).await {
            Ok(Some(remote_thumb)) => {
                if let Ok(tbytes) = fetch_trusted_thumbnail(&remote_thumb).await {
                    if let Ok(reader) =
                        image::ImageReader::new(std::io::Cursor::new(&tbytes)).with_guessed_format()
                    {
                        if let Ok((tw, th)) = reader.into_dimensions() {
                            if tw.max(th) >= 1080 || tw.min(th) >= 720 {
                                raw_bytes = Some(tbytes);
                            }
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

    // 4. Fallback: read original bytes within single-photo byte cap.
    let bytes = match raw_bytes {
        Some(b) => b,
        None => {
            if entry.size > cfg.max_photo_bytes {
                return Err(PhotoFetchErr::Corrupt(format!(
                    "单张照片超过大小限制（{} MiB）",
                    cfg.max_photo_bytes / (1024 * 1024)
                )));
            }
            // Pace 115 requests via existing MountRuntime cover pacing guard.
            let _pacing_permit = if is_p115_kind(&mount.cfg.kind) {
                Some(mount.runtime.acquire_cover_slot().await)
            } else {
                None
            };
            let mut stream = with_op_kind(OpKind::Background, mount.driver.read(&rel, None))
                .await
                .map_err(|e| match e {
                    StorageError::RateLimited { message, .. } => PhotoFetchErr::RateLimited(
                        format!("网盘触发访问限流，已停止读取且不自动重试：{message}"),
                    ),
                    StorageError::NotFound(_) => {
                        PhotoFetchErr::NotFound(format!("照片已被删除或不存在：{real_path}"))
                    }
                    other => PhotoFetchErr::Other(format!("下载照片失败：{other}")),
                })?;

            let mut buf = Vec::with_capacity((entry.size as usize).min(4 * 1024 * 1024));
            let limit = cfg.max_photo_bytes as usize;
            while let Some(chunk) = stream
                .try_next()
                .await
                .map_err(|e| PhotoFetchErr::Other(format!("读取照片流失败：{e}")))?
            {
                if buf.len() + chunk.len() > limit {
                    return Err(PhotoFetchErr::Corrupt("照片体积超出单张限制".into()));
                }
                buf.extend_from_slice(&chunk);
            }
            buf
        }
    };

    // 5. Decode image, apply EXIF orientation, compute quality + dHash + boxes in spawn_blocking.
    let featured = cached_meta.is_some_and(|m| m.1);
    let text_hint = cached_meta.map(|m| m.2.clone()).unwrap_or_default();
    let db_taken_at = cached_meta.and_then(|m| m.0);
    let mod_unix = entry.modified_unix;
    let real_path_owned = real_path.to_string();

    tokio::task::spawn_blocking(move || {
        let (orientation, exif_meta) = parse_exif_and_orientation(&bytes);
        let mut dyn_img = image::load_from_memory(&bytes)
            .map_err(|_| PhotoFetchErr::Corrupt("图片文件已损坏或格式不支持".into()))?;
        if let Some(orient) = orientation {
            dyn_img.apply_orientation(orient);
        }
        let rgb = dyn_img.to_rgb8();
        let (w, h) = rgb.dimensions();
        if w < 16 || h < 16 {
            return Err(PhotoFetchErr::Corrupt("图片尺寸过小".into()));
        }

        // Downsample very large working images early to save peak RAM.
        let rgb_work = if w.max(h) > 2160 {
            let scale = 2160.0 / w.max(h) as f32;
            let nw = ((w as f32 * scale).round() as u32).max(16);
            let nh = ((h as f32 * scale).round() as u32).max(16);
            image::imageops::resize(&rgb, nw, nh, image::imageops::FilterType::Triangle)
        } else {
            rgb
        };

        let (quality_score, dhash, color_hist) =
            analyze_image_features(&rgb_work, featured, &text_hint);
        let boxes = fill_missing_boxes(&rgb_work, &provided_boxes);
        let taken_at = db_taken_at.or(exif_meta.taken_at);

        Ok((
            AnalyzedPhoto {
                path: real_path_owned,
                taken_at,
                modified_unix: mod_unix,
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
            },
            rgb_work,
        ))
    })
    .await
    .map_err(|_| PhotoFetchErr::Other("图片解码线程异常".into()))?
}

fn materialize_loaded_photos(
    plan: &FilmPlan,
    images_by_path: HashMap<String, RgbImage>,
) -> Result<Vec<LoadedPhoto>, FilmExecErr> {
    let mut need_frame_bg: HashSet<usize> = HashSet::new();
    for s in &plan.shots {
        if s.framed || s.layout == crate::film::schema::LayoutKind::Frame {
            for &pi in &s.photo_indices {
                need_frame_bg.insert(pi);
            }
        }
    }

    let mut out = Vec::with_capacity(plan.photos.len());
    for (idx, pp) in plan.photos.iter().enumerate() {
        let rgb = images_by_path.get(&pp.path).cloned().ok_or_else(|| {
            FilmExecErr::fail(
                "photo_not_found",
                format!("渲染所需照片缺失或已被删除：{}", pp.path),
            )
        })?;
        out.push(LoadedPhoto::from_rgb(
            rgb,
            pp.boxes.clone(),
            need_frame_bg.contains(&idx),
        ));
    }
    Ok(out)
}

/// Helper for collecting candidate photos from a directory (optionally filtered by `"YYYY-MM"`).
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

    let target_ym = month_filter
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| -> ApiResult<(i32, u32)> {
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
            Ok((y, m))
        })
        .transpose()?;

    let mut out = Vec::new();
    for e in entries {
        if e.is_dir || !is_supported_image(&e.name) {
            continue;
        }
        let real = format!("{}/{}", mount.cfg.name, e.path);
        if !st.perms(p, &real).has(READ | DOWNLOAD) {
            continue;
        }
        let full = format!("/{real}");
        if let Some((ty, tm)) = target_ym {
            let db_ts: Option<Option<i64>> =
                sqlx::query_scalar("SELECT taken_at FROM photo_meta WHERE path = ?")
                    .bind(&full)
                    .fetch_optional(&st.db)
                    .await?;
            let ts = db_ts.flatten().or(e.modified_unix);
            let Some(t) = ts else { continue };
            let (y, m, _) = crate::film::picker::unix_to_ymd(t + 8 * 3600);
            if (y, m) != (ty, tm) {
                continue;
            }
        }
        out.push(full);
        if out.len() >= max_candidates {
            break;
        }
    }
    Ok(out)
}

/// Validates and applies a rerender request against a saved `FilmPlan`.
pub fn apply_rerender_patches(
    base_plan: &FilmPlan,
    new_template: Option<FilmTemplate>,
    new_music: Option<&ResolvedTrack>,
    caption_patches: &HashMap<String, CaptionOverride>,
    photo_swaps: &[(usize, String, Option<PhotoBoxes>)],
    new_seed: Option<u64>,
) -> Result<FilmPlan, String> {
    let mut plan = base_plan.clone();
    if let Some(s) = new_seed {
        plan.seed = s;
    }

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
        } else {
            slot.boxes = PhotoBoxes::default();
        }
    }

    // Apply caption edits.
    for cap in &mut plan.captions {
        if let Some(ov) = caption_patches.get(&cap.id) {
            if let Some(ref t) = ov.text {
                if t.chars().count() > 60 {
                    return Err(format!("文案 {} 长度超过 60 字限制", cap.id));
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

    // If music changed, re-align all shot & caption timestamps onto the new track's beat table!
    if let Some(track) = new_music {
        plan.music_id = track.meta.id.clone();
        plan.music_bpm = track.meta.bpm;
        plan.music_is_test = track.meta.is_test;
        let beat0 = track.meta.time_at_beat(0.0);
        for s in &mut plan.shots {
            s.start_secs = (track.meta.time_at_beat(s.start_beat) - beat0).max(0.0);
            s.end_secs = (track.meta.time_at_beat(s.end_beat) - beat0)
                .max(s.start_secs + 1.0 / crate::film::schema::FILM_FPS as f64);
            s.start_frame = (s.start_secs * crate::film::schema::FILM_FPS as f64).round() as u32;
            s.end_frame = ((s.end_secs * crate::film::schema::FILM_FPS as f64).round() as u32)
                .max(s.start_frame + 1);
        }
        for k in 0..plan.shots.len().saturating_sub(1) {
            let next_start = plan.shots[k + 1].start_frame;
            plan.shots[k].end_frame = next_start.max(plan.shots[k].start_frame + 1);
        }
        plan.total_frames = plan
            .shots
            .last()
            .map(|s| s.end_frame)
            .unwrap_or(crate::film::schema::FILM_FPS * 30);
        plan.duration_secs = plan.total_frames as f64 / crate::film::schema::FILM_FPS as f64;
        for c in &mut plan.captions {
            c.start_secs = (track.meta.time_at_beat(c.start_beat) - beat0).max(0.0);
            c.end_secs = (track.meta.time_at_beat(c.end_beat) - beat0)
                .min(plan.duration_secs)
                .max(c.start_secs + 0.25);
        }
    }

    if let Some(tpl) = new_template {
        plan.template_id = tpl.id.clone();
        plan.template = tpl;
    }
    plan.schema_version = FILM_SCHEMA_VERSION;
    Ok(plan)
}
