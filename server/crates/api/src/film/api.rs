//! HTTP API endpoints for one-click film rendering, templates, music catalog,
//! task management, editing/rerendering, and Range-capable MP4 video streaming.
use crate::auth::{now, Principal, CH_API};
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::film::music::{default_music_for_template, list_tracks, resolve_track};
use crate::film::queue::{
    apply_rerender_patches, collect_dir_photos, validate_caption_overrides, CaptionOverride,
    FilmJobRow, StoredJobPlan,
};
use crate::film::schema::{
    parse_and_validate_template, validate_template, FilmPlan, MusicTrack, PhotoBoxes,
    TemplateValidationSummary, MAX_PHOTO_BOXES_ENTRIES, MIN_PHOTOS_REQUIRED,
};
use crate::film::templates::{
    list_templates_for_user, load_template_for_user, TemplateListItem, TEMPLATE_FAST_BEAT,
};
use crate::AppState;
use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Response,
    Extension, Json,
};
use drivehub_core::acl::{DOWNLOAD, READ};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use utoipa::{IntoParams, ToSchema};

fn require_film_actor(p: &Principal) -> ApiResult<i64> {
    if let Some(uid) = p.uid() {
        return Ok(uid);
    }
    if p.setup {
        return Ok(0);
    }
    Err(ApiError(
        StatusCode::UNAUTHORIZED,
        "请先登录后使用一键成片".into(),
    ))
}

fn can_access_job(p: &Principal, owner_id: i64) -> bool {
    p.is_admin() || p.uid() == Some(owner_id) || (p.setup && owner_id == 0)
}

// =========================================================================
// Request / Response DTOs
// =========================================================================

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmTemplatesResponse {
    pub templates: Vec<TemplateListItem>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ValidateTemplateRequest {
    pub template: serde_json::Value,
    #[serde(default)]
    pub music_id: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmMusicListResponse {
    pub tracks: Vec<MusicTrack>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateFilmRequest {
    #[serde(default)]
    pub title: Option<String>,
    /// Built-in or saved template id (default: `fast_beat`).
    #[serde(default)]
    pub template_id: Option<String>,
    /// Optional inline custom template JSON (strictly validated; mutually overrides `template_id`).
    #[serde(default)]
    pub template: Option<serde_json::Value>,
    /// Music track id (defaults to matching track for selected template).
    #[serde(default)]
    pub music_id: Option<String>,
    /// Explicit list of user-visible photo paths (e.g. `["/local/a.jpg", ...]`).
    #[serde(default)]
    pub photo_paths: Option<Vec<String>>,
    /// Or scan a directory (optionally filtered by `month: "YYYY-MM"`).
    #[serde(default)]
    pub source_dir: Option<String>,
    #[serde(default)]
    pub month: Option<String>,
    /// Optional reproducible random seed (auto-generated if omitted).
    #[serde(default)]
    pub seed: Option<u64>,
    /// Optional semantic boxes per user-visible photo path (for smart crop & avoidance).
    #[serde(default)]
    pub photo_boxes: Option<HashMap<String, PhotoBoxes>>,
    /// Optional per-slot caption overrides (`slot_id -> override`).
    #[serde(default)]
    pub captions: Option<HashMap<String, CaptionOverride>>,
    /// Preserve exact input order instead of rule-based reordering (useful for custom/AI order).
    #[serde(default)]
    pub explicit_order: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PhotoSwap {
    /// Index into `plan.photos` to replace.
    pub index: usize,
    /// User-visible path of the replacement photo.
    pub new_path: String,
    #[serde(default)]
    pub boxes: Option<PhotoBoxes>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RerenderFilmRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub template_id: Option<String>,
    #[serde(default)]
    pub music_id: Option<String>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub captions: Option<HashMap<String, CaptionOverride>>,
    #[serde(default)]
    pub photo_swaps: Option<Vec<PhotoSwap>>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListFilmsQuery {
    /// Admin-only flag to list jobs across all users.
    #[serde(default)]
    pub all: Option<bool>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmJobSummary {
    pub id: i64,
    pub owner_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_job_id: Option<i64>,
    pub title: String,
    pub template_id: String,
    pub music_id: String,
    pub status: String,
    pub stage: String,
    pub progress: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_position: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loudness_lufs: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub true_peak_dbtp: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_url: Option<String>,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    pub updated_at: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmJobDetail {
    #[serde(flatten)]
    pub summary: FilmJobSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<FilmPlan>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ListFilmsResponse {
    pub items: Vec<FilmJobSummary>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CancelFilmResponse {
    pub id: i64,
    pub status: String,
    pub cancelled: bool,
}

async fn to_summary(st: &AppState, row: &FilmJobRow) -> FilmJobSummary {
    let qpos = st.films.queue_position(&st.db, row.id, &row.status).await;
    let video_url = (row.status == "done" && row.output_path.is_some())
        .then(|| format!("/api/films/{}/video", row.id));
    FilmJobSummary {
        id: row.id,
        owner_id: row.owner_id,
        source_job_id: row.source_job_id,
        title: row.title.clone(),
        template_id: row.template_id.clone(),
        music_id: row.music_id.clone(),
        status: row.status.clone(),
        stage: row.stage.clone(),
        progress: row.progress,
        queue_position: qpos,
        output_size: row.output_size,
        duration_secs: row.duration_secs,
        width: row.width,
        height: row.height,
        fps: row.fps,
        loudness_lufs: row.loudness_lufs,
        true_peak_dbtp: row.true_peak_dbtp,
        error_code: row.error_code.clone(),
        error_message: row.error_message.clone(),
        video_url,
        created_at: row.created_at,
        started_at: row.started_at,
        finished_at: row.finished_at,
        updated_at: row.updated_at,
    }
}

// =========================================================================
// Handlers
// =========================================================================

/// Lists built-in film templates and the current user's saved custom templates.
#[utoipa::path(
    get,
    path = "/api/films/templates",
    responses(
        (status = 200, body = FilmTemplatesResponse),
        (status = 401, body = ErrorBody)
    )
)]
pub async fn list_templates(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<FilmTemplatesResponse>> {
    let uid = require_film_actor(&p)?;
    let templates = list_templates_for_user(&st.db, uid, p.is_admin()).await?;
    Ok(Json(FilmTemplatesResponse { templates }))
}

/// Strictly validates a versioned template JSON against building-block, photo-count,
/// and duration constraints.
#[utoipa::path(
    post,
    path = "/api/films/templates/validate",
    request_body = ValidateTemplateRequest,
    responses(
        (status = 200, body = TemplateValidationSummary),
        (status = 400, body = TemplateValidationSummary),
        (status = 401, body = ErrorBody)
    )
)]
pub async fn validate_template_endpoint(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<ValidateTemplateRequest>,
) -> ApiResult<(StatusCode, Json<TemplateValidationSummary>)> {
    let _ = require_film_actor(&p)?;
    let cfg = st.films.config();
    let track = if let Some(ref mid) = req.music_id {
        Some(
            resolve_track(&cfg.music_dir(), &cfg.music_cache_dir(), mid)
                .map_err(ApiError::bad)?
                .meta,
        )
    } else {
        None
    };

    match parse_and_validate_template(&req.template, track.as_ref()) {
        Ok((_, summary)) => Ok((StatusCode::OK, Json(summary))),
        Err(errors) => Ok((
            StatusCode::BAD_REQUEST,
            Json(TemplateValidationSummary {
                valid: false,
                total_beats: 0.0,
                unique_photo_slots: 0,
                estimated_duration_secs: 0.0,
                errors,
            }),
        )),
    }
}

/// Lists available music tracks (including Stage 1 synthesized test tracks marked `is_test: true`).
#[utoipa::path(
    get,
    path = "/api/films/music",
    responses(
        (status = 200, body = FilmMusicListResponse),
        (status = 401, body = ErrorBody)
    )
)]
pub async fn list_music(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<FilmMusicListResponse>> {
    let _ = require_film_actor(&p)?;
    let cfg = st.films.config();
    let tracks = list_tracks(&cfg.music_dir());
    Ok(Json(FilmMusicListResponse { tracks }))
}

/// Streams a music track audio file (with HTTP Range support) for previewing.
#[utoipa::path(
    get,
    path = "/api/films/music/{id}/audio",
    params(("id" = String, Path, description = "Music track ID")),
    responses(
        (status = 200, description = "Audio stream"),
        (status = 206, description = "Partial audio stream"),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn stream_music_audio(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<Response> {
    let _ = require_film_actor(&p)?;
    let cfg = st.films.config();
    let resolved = resolve_track(&cfg.music_dir(), &cfg.music_cache_dir(), &id)
        .map_err(|m| ApiError(StatusCode::NOT_FOUND, m))?;
    let mime = match resolved
        .audio_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("wav")
        .to_ascii_lowercase()
        .as_str()
    {
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        _ => "audio/wav",
    };
    serve_local_media_file(&resolved.audio_path, mime, &headers).await
}

/// Lists the current user's film jobs (admins may pass `?all=true` to inspect all jobs).
#[utoipa::path(
    get,
    path = "/api/films",
    params(ListFilmsQuery),
    responses(
        (status = 200, body = ListFilmsResponse),
        (status = 401, body = ErrorBody)
    )
)]
pub async fn list_films(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<ListFilmsQuery>,
) -> ApiResult<Json<ListFilmsResponse>> {
    let uid = require_film_actor(&p)?;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let show_all = q.all.unwrap_or(false) && p.is_admin();
    let rows: Vec<FilmJobRow> = if show_all {
        sqlx::query_as("SELECT * FROM film_jobs ORDER BY id DESC LIMIT ?")
            .bind(limit)
            .fetch_all(&st.db)
            .await?
    } else {
        sqlx::query_as("SELECT * FROM film_jobs WHERE owner_id = ? ORDER BY id DESC LIMIT ?")
            .bind(uid)
            .bind(limit)
            .fetch_all(&st.db)
            .await?
    };

    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(to_summary(&st, row).await);
    }
    Ok(Json(ListFilmsResponse { items }))
}

/// Creates a new one-click film render job and enqueues it on the global single-render queue.
#[utoipa::path(
    post,
    path = "/api/films",
    request_body = CreateFilmRequest,
    responses(
        (status = 201, body = FilmJobSummary),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 507, body = ErrorBody)
    )
)]
pub async fn create_film(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<CreateFilmRequest>,
) -> ApiResult<(StatusCode, Json<FilmJobSummary>)> {
    let uid = require_film_actor(&p)?;
    let cfg = st.films.config();

    // 1. Check user film count & total disk cap WITHOUT auto-deleting user films.
    st.films.check_retention_limits(&st.db, uid).await?;

    // 2. Resolve & strictly validate template + music.
    let template = if let Some(ref raw_tpl) = req.template {
        parse_and_validate_template(raw_tpl, None)
            .map_err(|errs| ApiError::bad(format!("模板校验未通过：{}", errs.join("；"))))?
            .0
    } else {
        let tid = req.template_id.as_deref().unwrap_or(TEMPLATE_FAST_BEAT);
        load_template_for_user(&st.db, uid, p.is_admin(), tid)
            .await?
            .ok_or_else(|| ApiError::bad(format!("未找到指定模板：{tid}")))?
    };

    let music_id = req
        .music_id
        .clone()
        .unwrap_or_else(|| default_music_for_template(&template.id).to_string());
    let resolved_music = resolve_track(&cfg.music_dir(), &cfg.music_cache_dir(), &music_id)
        .map_err(ApiError::bad)?;

    let vsum = validate_template(&template, Some(&resolved_music.meta));
    if !vsum.valid {
        return Err(ApiError::bad(format!(
            "模板与音乐校验未通过：{}",
            vsum.errors.join("；")
        )));
    }

    // Validate caption overrides strictly BEFORE creating the job (same rules as rerender).
    let caption_overrides = req.captions.unwrap_or_default();
    validate_caption_overrides(&template, &caption_overrides).map_err(ApiError::bad)?;

    // Validate photo_boxes count & box bounds if provided.
    if let Some(ref bmap) = req.photo_boxes {
        if bmap.len() > MAX_PHOTO_BOXES_ENTRIES {
            return Err(ApiError::bad(format!(
                "photo_boxes 条目数超过上限（最多 {} 条）",
                MAX_PHOTO_BOXES_ENTRIES
            )));
        }
        for (k, pb) in bmap {
            for (field, bx) in [
                ("subject", pb.subject),
                ("text", pb.text),
                ("empty", pb.empty),
            ] {
                if let Some(b) = bx {
                    if !b.is_valid() {
                        return Err(ApiError::bad(format!(
                            "photo_boxes[`{k}`].{field} 坐标无效（须在 0..1000 且 ymax>ymin、xmax>xmin）"
                        )));
                    }
                }
            }
        }
    }

    // 3. Collect & authorize every candidate photo at creation time (render-time re-check also runs).
    let mut candidate_paths: Vec<String> = Vec::new();
    let mut normalized_boxes: HashMap<String, PhotoBoxes> = HashMap::new();

    if let Some(ref raw_paths) = req.photo_paths {
        for raw in raw_paths {
            let real_no_slash = p.map_in(raw)?;
            st.authorize(&p, &real_no_slash, READ | DOWNLOAD, CH_API, "film_create")?;
            let real_full = format!("/{real_no_slash}");
            if let Some(ref bmap) = req.photo_boxes {
                if let Some(b) = bmap.get(raw).or_else(|| bmap.get(&real_full)) {
                    normalized_boxes.insert(real_full.clone(), b.clone());
                }
            }
            candidate_paths.push(real_full);
            if candidate_paths.len() >= cfg.max_candidate_photos {
                break;
            }
        }
    } else if let Some(ref dir) = req.source_dir {
        candidate_paths =
            collect_dir_photos(&st, &p, dir, req.month.as_deref(), cfg.max_candidate_photos)
                .await?;
        // Normalize any user-supplied `photo_boxes` for `source_dir` candidates as well.
        if let Some(ref bmap) = req.photo_boxes {
            let cand_set: std::collections::HashSet<&str> =
                candidate_paths.iter().map(String::as_str).collect();
            for (raw_k, b) in bmap {
                let norm = if let Ok(mapped) = p.map_in(raw_k) {
                    format!("/{mapped}")
                } else {
                    format!("/{}", raw_k.trim_start_matches('/'))
                };
                if cand_set.contains(norm.as_str()) {
                    normalized_boxes.insert(norm, b.clone());
                }
            }
        }
    } else {
        return Err(ApiError::bad(
            "请提供 photo_paths 或 source_dir 作为候选照片来源",
        ));
    }

    // Deduplicate candidate paths before checking minimum count.
    let mut dedup_seen = std::collections::HashSet::new();
    candidate_paths.retain(|x| dedup_seen.insert(x.clone()));

    if candidate_paths.len() < MIN_PHOTOS_REQUIRED {
        let missing = MIN_PHOTOS_REQUIRED - candidate_paths.len();
        return Err(ApiError::bad(format!(
            "照片数量不足：当前仅找到 {} 张有效照片，一键成片至少需要 {} 张（还差 {} 张）",
            candidate_paths.len(),
            MIN_PHOTOS_REQUIRED,
            missing
        )));
    }

    let seed = req.seed.unwrap_or_else(rand::random::<u64>);
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&template.name)
        .chars()
        .take(64)
        .collect::<String>();

    let stored_plan = StoredJobPlan::PendingAutoPick {
        seed,
        template: template.clone(),
        music_id: resolved_music.meta.id.clone(),
        candidate_paths,
        photo_boxes: normalized_boxes,
        caption_overrides,
        explicit_order: req.explicit_order.unwrap_or(false),
    };
    let plan_json = serde_json::to_string(&stored_plan)
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let ts = now();
    let row: FilmJobRow = sqlx::query_as(
        "INSERT INTO film_jobs (owner_id, source_job_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, created_at, updated_at)
         VALUES (?, NULL, ?, ?, ?, 'queued', 'queued', 0.0, 0, ?, ?, ?)
         RETURNING *",
    )
    .bind(uid)
    .bind(&title)
    .bind(&template.id)
    .bind(&resolved_music.meta.id)
    .bind(plan_json)
    .bind(ts)
    .bind(ts)
    .fetch_one(&st.db)
    .await?;

    st.films.wake_worker();
    let summary = to_summary(&st, &row).await;
    Ok((StatusCode::CREATED, Json(summary)))
}

/// Gets detailed status, queue position, and saved render plan for a single film job.
#[utoipa::path(
    get,
    path = "/api/films/{id}",
    params(("id" = i64, Path, description = "Film job ID")),
    responses(
        (status = 200, body = FilmJobDetail),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn get_film(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<FilmJobDetail>> {
    let _ = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到该成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权查看其他用户的成片任务"));
    }

    let plan = match serde_json::from_str::<StoredJobPlan>(&row.plan_json) {
        Ok(StoredJobPlan::Materialized(fp)) => Some(*fp),
        _ => None,
    };
    let summary = to_summary(&st, &row).await;
    Ok(Json(FilmJobDetail { summary, plan }))
}

/// Streams a completed film MP4 (`video/mp4`) with HTTP Range support.
#[utoipa::path(
    get,
    path = "/api/films/{id}/video",
    params(("id" = i64, Path, description = "Film job ID")),
    responses(
        (status = 200, description = "MP4 video stream"),
        (status = 206, description = "Partial MP4 video stream"),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn stream_film_video(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Response> {
    let _ = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到该成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权访问其他用户的成片视频"));
    }
    if row.status != "done" {
        return Err(ApiError::bad("成片尚未生成完成"));
    }
    let rel = row
        .output_path
        .as_deref()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "成片文件不存在".into()))?;
    let abs = st
        .films
        .output_abs_path(rel)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "成片路径无效".into()))?;
    serve_local_media_file(&abs, "video/mp4", &headers).await
}

/// Cancels a queued or running film render job.
#[utoipa::path(
    post,
    path = "/api/films/{id}/cancel",
    params(("id" = i64, Path, description = "Film job ID")),
    responses(
        (status = 200, body = CancelFilmResponse),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn cancel_film(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Json<CancelFilmResponse>> {
    let _ = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到该成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权取消其他用户的成片任务"));
    }

    let cancelled = st.films.cancel_job(&st.db, id).await?;
    let status = if cancelled {
        "cancelled".to_string()
    } else {
        row.status
    };
    Ok(Json(CancelFilmResponse {
        id,
        status,
        cancelled,
    }))
}

/// Re-renders a film from its saved complete plan after editing captions, swapping photos,
/// or changing music/seed, creating a new version linked via `source_job_id` while preserving
/// the previous version until explicitly deleted.
#[utoipa::path(
    post,
    path = "/api/films/{id}/rerender",
    params(("id" = i64, Path, description = "Base film job ID")),
    request_body = RerenderFilmRequest,
    responses(
        (status = 201, body = FilmJobSummary),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 507, body = ErrorBody)
    )
)]
pub async fn rerender_film(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<RerenderFilmRequest>,
) -> ApiResult<(StatusCode, Json<FilmJobSummary>)> {
    let uid = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到原成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权基于其他用户的成片重渲染"));
    }

    // Check retention cap (never auto-deletes existing user films).
    st.films.check_retention_limits(&st.db, uid).await?;

    let base_plan = match serde_json::from_str::<StoredJobPlan>(&row.plan_json) {
        Ok(StoredJobPlan::Materialized(fp)) => *fp,
        _ => {
            return Err(ApiError::bad(
                "原任务尚未完成选片方案生成，暂不支持基于方案重渲染",
            ));
        }
    };

    let cfg = st.films.config();
    let template_changed = req
        .template_id
        .as_deref()
        .is_some_and(|tid| tid != base_plan.template_id);
    let seed_changed = req.seed.is_some_and(|s| s != base_plan.seed);

    let target_template = if let Some(ref tid) = req.template_id {
        load_template_for_user(&st.db, uid, p.is_admin(), tid)
            .await?
            .ok_or_else(|| ApiError::bad(format!("未找到指定模板：{tid}")))?
    } else {
        base_plan.template.clone()
    };

    let target_music_id = if let Some(ref mid) = req.music_id {
        mid.clone()
    } else if template_changed {
        // When switching templates without specifying music_id, keep old music only if compatible,
        // otherwise pick the new template's default track.
        let base_ok = resolve_track(
            &cfg.music_dir(),
            &cfg.music_cache_dir(),
            &base_plan.music_id,
        )
        .ok()
        .is_some_and(|t| validate_template(&target_template, Some(&t.meta)).valid);
        if base_ok {
            base_plan.music_id.clone()
        } else {
            default_music_for_template(&target_template.id).to_string()
        }
    } else {
        base_plan.music_id.clone()
    };

    let resolved_music = resolve_track(&cfg.music_dir(), &cfg.music_cache_dir(), &target_music_id)
        .map_err(ApiError::bad)?;

    // Validate template + music duration consistency BEFORE enqueuing.
    let vsum = validate_template(&target_template, Some(&resolved_music.meta));
    if !vsum.valid {
        return Err(ApiError::bad(format!(
            "重渲染方案校验未通过：{}",
            vsum.errors.join("；")
        )));
    }

    // Validate caption patches strictly against the target template.
    let req_captions = req.captions.unwrap_or_default();
    validate_caption_overrides(&target_template, &req_captions).map_err(ApiError::bad)?;

    let raw_swaps = req.photo_swaps.unwrap_or_default();
    for sw in &raw_swaps {
        if let Some(ref pb) = sw.boxes {
            for (field, bx) in [
                ("subject", pb.subject),
                ("text", pb.text),
                ("empty", pb.empty),
            ] {
                if let Some(b) = bx {
                    if !b.is_valid() {
                        return Err(ApiError::bad(format!(
                            "photo_swaps[{}].{field} 坐标无效（须在 0..1000 且 ymax>ymin、xmax>xmin）",
                            sw.index
                        )));
                    }
                }
            }
        }
    }

    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&row.title)
        .chars()
        .take(64)
        .collect::<String>();

    let (stored_plan, final_template_id, final_music_id) = if template_changed || seed_changed {
        if !raw_swaps.is_empty() {
            return Err(ApiError::bad(
                "更换模板或随机种子会重新选片和排布镜头，不支持同时按旧索引使用 photo_swaps；请先切换模板或种子后再替换单张照片",
            ));
        }

        // Rebuild full shot list from saved candidate pool (or base_plan.photos fallback).
        let mut pool: Vec<String> = if base_plan.candidate_paths.len() >= MIN_PHOTOS_REQUIRED {
            base_plan.candidate_paths.clone()
        } else {
            base_plan.photos.iter().map(|pp| pp.path.clone()).collect()
        };
        let mut dedup = std::collections::HashSet::new();
        pool.retain(|x| dedup.insert(x.clone()));
        if pool.len() < MIN_PHOTOS_REQUIRED {
            let missing = MIN_PHOTOS_REQUIRED - pool.len();
            return Err(ApiError::bad(format!(
                "原任务保存的候选照片不足（仅 {} 张，至少需要 {} 张，还差 {} 张），无法更换模板或重抽选片",
                pool.len(),
                MIN_PHOTOS_REQUIRED,
                missing
            )));
        }

        // Authorize every candidate photo for the caller at creation time.
        for path in &pool {
            let real_no_slash = path.trim_start_matches('/');
            st.authorize(&p, real_no_slash, READ | DOWNLOAD, CH_API, "film_rerender")?;
        }

        // Preserve ALL candidate photos' semantic boxes (including photos NOT picked in the
        // previous render!) so newly selected photos retain their exact subject/text/empty boxes.
        let mut photo_boxes: HashMap<String, PhotoBoxes> = base_plan.candidate_boxes.clone();
        for pp in &base_plan.photos {
            photo_boxes
                .entry(pp.path.clone())
                .or_insert_with(|| pp.boxes.clone());
        }

        // When only seed changed (same template), carry over existing caption customizations
        // and layer any newly provided caption patches on top.
        let mut merged_captions: HashMap<String, CaptionOverride> = HashMap::new();
        if !template_changed {
            for c in &base_plan.captions {
                merged_captions.insert(
                    c.id.clone(),
                    CaptionOverride {
                        text: Some(c.text.clone()),
                        style: Some(c.style),
                        color: Some(c.color),
                        deco: Some(c.deco),
                    },
                );
            }
        }
        for (k, ov) in req_captions {
            let entry = merged_captions.entry(k).or_default();
            if ov.text.is_some() {
                entry.text = ov.text;
            }
            if ov.style.is_some() {
                entry.style = ov.style;
            }
            if ov.color.is_some() {
                entry.color = ov.color;
            }
            if ov.deco.is_some() {
                entry.deco = ov.deco;
            }
        }
        validate_caption_overrides(&target_template, &merged_captions).map_err(ApiError::bad)?;

        let new_seed = req.seed.unwrap_or(base_plan.seed);
        let tid = target_template.id.clone();
        let mid = resolved_music.meta.id.clone();
        (
            StoredJobPlan::PendingAutoPick {
                seed: new_seed,
                template: target_template,
                music_id: mid.clone(),
                candidate_paths: pool,
                photo_boxes,
                caption_overrides: merged_captions,
                explicit_order: base_plan.explicit_order,
            },
            tid,
            mid,
        )
    } else {
        // Same template & same seed: patch existing plan deterministically (captions / photo swaps / music).
        let mut swaps = Vec::with_capacity(raw_swaps.len());
        for sw in &raw_swaps {
            let real_no_slash = p.map_in(&sw.new_path)?;
            st.authorize(&p, &real_no_slash, READ | DOWNLOAD, CH_API, "film_rerender")?;
            swaps.push((sw.index, format!("/{real_no_slash}"), sw.boxes.clone()));
        }

        let music_opt = (target_music_id != base_plan.music_id).then_some(&resolved_music);
        let patched = apply_rerender_patches(&base_plan, music_opt, &req_captions, &swaps)
            .map_err(ApiError::bad)?;

        // Re-authorize every photo in the resulting plan for the caller.
        for pp in &patched.photos {
            let real_no_slash = pp.path.trim_start_matches('/');
            st.authorize(&p, real_no_slash, READ | DOWNLOAD, CH_API, "film_rerender")?;
        }

        let tid = patched.template_id.clone();
        let mid = patched.music_id.clone();
        (StoredJobPlan::Materialized(Box::new(patched)), tid, mid)
    };

    let plan_json = serde_json::to_string(&stored_plan)
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let ts = now();

    let new_row: FilmJobRow = sqlx::query_as(
        "INSERT INTO film_jobs (owner_id, source_job_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 'queued', 'queued', 0.0, 0, ?, ?, ?)
         RETURNING *",
    )
    .bind(uid)
    .bind(row.id)
    .bind(&title)
    .bind(&final_template_id)
    .bind(&final_music_id)
    .bind(plan_json)
    .bind(ts)
    .bind(ts)
    .fetch_one(&st.db)
    .await?;

    st.films.wake_worker();
    let summary = to_summary(&st, &new_row).await;
    Ok((StatusCode::CREATED, Json(summary)))
}

/// Deletes a film job record and its rendered MP4 file (cancels first if still active).
#[utoipa::path(
    delete,
    path = "/api/films/{id}",
    params(("id" = i64, Path, description = "Film job ID")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn delete_film(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<StatusCode> {
    let _ = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到该成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权删除其他用户的成片任务"));
    }

    if row.status == "queued" || row.status == "running" {
        let _ = st.films.cancel_job(&st.db, id).await;
    }

    if let Some(ref rel) = row.output_path {
        if let Some(abs) = st.films.output_abs_path(rel) {
            let _ = tokio::fs::remove_file(abs).await;
        }
    }
    sqlx::query("DELETE FROM film_jobs WHERE id = ?")
        .bind(id)
        .execute(&st.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// =========================================================================
// Range-capable local file streaming helper (MP4 / WAV / MP3)
// =========================================================================

async fn serve_local_media_file(
    path: &std::path::Path,
    mime: &'static str,
    headers: &HeaderMap,
) -> ApiResult<Response> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "媒体文件不存在".into()))?;
    let total = meta.len();

    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_single_range(s, total));

    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "无法打开媒体文件".into()))?;

    if let Some((start, end)) = range {
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let len = end - start + 1;
        let stream = ReaderStream::new(file.take(len));
        let mut resp = Response::new(Body::from_stream(stream));
        *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
        let h = resp.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
        h.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")).unwrap(),
        );
        return Ok(resp);
    }

    let stream = ReaderStream::new(file);
    let mut resp = Response::new(Body::from_stream(stream));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(total));
    Ok(resp)
}

fn parse_single_range(raw: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = raw.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (a, b) = first.split_once('-')?;
    if a.is_empty() {
        let suffix: u64 = b.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = a.parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.is_empty() {
        total - 1
    } else {
        b.parse::<u64>().ok()?.min(total - 1)
    };
    (start <= end).then_some((start, end))
}
