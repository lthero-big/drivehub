//! HTTP API endpoints for one-click film rendering, templates, music catalog,
//! task management, editing/rerendering, and Range-capable MP4 video streaming.
use crate::auth::{now, Principal, CH_API};
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::film::ai::{run_ai_design_template, FilmAiError};
use crate::film::compose::{
    compose_music_idempotent, estimate_music_compose, ComposeMusicResponse,
    MusicComposeEstimateResponse,
};
use crate::film::music::{list_tracks_with_cache, resolve_track_for_user, select_default_music};
use crate::film::picker::{unix_to_ymd, utc_to_local_wall_clock};
use crate::film::queue::{
    apply_rerender_patches, collect_dir_photos, validate_caption_overrides, CaptionOverride,
    CreateIdemSlot, FilmDirIndexStatus, FilmJobRow, StoredJobPlan,
};
use crate::film::schema::{
    parse_and_validate_template, validate_template, AiStageSource, FilmAiMeta, FilmPlan,
    FilmTemplate, MusicTrack, PhotoBoxes, RerenderMode, TemplateValidationSummary,
    MAX_PHOTO_BOXES_ENTRIES, MIN_PHOTOS_REQUIRED,
};
use crate::film::templates::{
    delete_custom_template, find_builtin_template, get_custom_template_row,
    list_templates_for_user, load_template_for_user, save_custom_template, to_list_item,
    TemplateListItem, TEMPLATE_FAST_BEAT,
};
use crate::gallery::ai::ResolvedAiConfig;
use crate::gallery::ai_usage::compute_budget_status;
use crate::gallery::media::{is_supported_image, ThumbSize};
use crate::gallery::types::AiBudgetStatus;
use crate::AppState;
use axum::{
    body::Body,
    extract::{Path as AxumPath, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Response,
    Extension, Json,
};
use drivehub_core::acl::{DOWNLOAD, EDIT, READ, UPLOAD};
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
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

fn map_film_ai_err(e: FilmAiError) -> ApiError {
    let status = match &e {
        FilmAiError::NotConfigured(_) => StatusCode::PRECONDITION_FAILED,
        FilmAiError::BudgetExceeded(_) => StatusCode::PAYMENT_REQUIRED,
        FilmAiError::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
        FilmAiError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        FilmAiError::ContentBlocked(_) => StatusCode::UNPROCESSABLE_ENTITY,
        FilmAiError::InvalidFormat(_) => StatusCode::BAD_GATEWAY,
        FilmAiError::Upstream(_) => StatusCode::BAD_GATEWAY,
    };
    ApiError(status, e.user_message().to_string())
}

// =========================================================================
// Request / Response DTOs
// =========================================================================

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmAiConfigResponse {
    pub ai_configured: bool,
    pub provider: String,
    pub model: String,
    pub music_compose_configured: bool,
    pub music_provider: String,
    pub music_model: String,
    pub music_estimated_cost_usd: f64,
    pub budget: AiBudgetStatus,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct DesignTemplateRequest {
    /// One-sentence natural-language description of the desired film template.
    pub prompt: String,
    #[serde(default)]
    pub preferred_bpm: Option<f64>,
    #[serde(default)]
    pub music_id: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DesignTemplateResponse {
    pub template: FilmTemplate,
    pub validation: TemplateValidationSummary,
    pub model: String,
    pub estimated_cost_usd: f64,
    pub ai_generated: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SaveTemplateRequest {
    pub template: serde_json::Value,
    /// Optional explicit display name override.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateTemplateRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub template: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ComposeMusicRequest {
    /// Client-generated idempotency key (1–128 safe ASCII chars) guaranteeing zero double-charge.
    pub idempotency_key: String,
    #[serde(default)]
    pub template_id: Option<String>,
    #[serde(default)]
    pub template: Option<serde_json::Value>,
    /// Optional extra style/mood prompt cue.
    #[serde(default)]
    pub prompt_hint: Option<String>,
    #[serde(default)]
    pub film_job_id: Option<i64>,
}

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
    /// Optional AI switch: `None` = auto (use AI when configured), `false` = rule-only, `true` = request AI with fallback notice.
    #[serde(default)]
    pub use_ai: Option<bool>,
    /// Marks inline template as AI-designed for provenance display.
    #[serde(default)]
    pub template_is_ai: Option<bool>,
    /// Optional client-generated idempotency key preventing duplicate jobs on rapid double-clicks.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct FilmMonthsQuery {
    /// User-visible directory path to inspect (e.g. `"/local/Photos"`).
    pub path: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmMonthBucket {
    /// `"YYYY-MM"` wall-clock month bucket.
    pub month: String,
    pub count: usize,
    /// Number of photos in this month whose timestamp came from gallery EXIF index (`photo_meta.taken_at`).
    pub indexed_count: usize,
    pub sufficient: bool,
    pub missing: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmMonthSubfolder {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilmMonthsResponse {
    pub path: String,
    pub total_photos: usize,
    /// Photos with an EXIF capture timestamp (`photo_meta.taken_at IS NOT NULL`).
    pub indexed_photos: usize,
    /// Photos already indexed in `photo_meta` whose EXIF contains no capture timestamp (grouped by file mtime).
    pub indexed_without_taken_at: usize,
    /// Photos not yet present in `photo_meta` (grouped by file mtime until indexed).
    pub unindexed_photos: usize,
    /// True when at least one photo fell back to file modification time (either unindexed or lacking EXIF taken_at).
    pub uses_mtime_fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gallery_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gallery_title: Option<String>,
    /// Live private indexing progress for this directory (when active or recently completed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index_status: Option<FilmDirIndexStatus>,
    /// Immediate readable subdirectories under `path` (helpful when a directory has no direct photos).
    pub subfolders: Vec<FilmMonthSubfolder>,
    pub months: Vec<FilmMonthBucket>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmIndexDirRequest {
    /// User-visible directory path to privately index (never creates or exposes a public gallery).
    pub path: String,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct FilmThumbQuery {
    /// User-visible photo path (e.g. `"/local/trip/a.jpg"`).
    pub path: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveFilmRequest {
    /// Target directory in the user's VFS (e.g. `"/local/Films"`).
    pub dir: String,
    /// Optional target filename (defaults to `<title>_<id>.mp4`; `.mp4` is ensured).
    #[serde(default)]
    pub filename: Option<String>,
    /// Whether to overwrite an existing file with the same name (defaults to `false`; auto-suffixes when default name collides).
    #[serde(default)]
    pub overwrite: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SaveFilmResponse {
    /// User-visible VFS path of the saved MP4 file.
    pub path: String,
    pub name: String,
    pub size: u64,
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
    /// Rerender mode: `patch` (default), `copy_only` (只换文案), `selection_only` (只换选片), `all` (全部重来).
    #[serde(default)]
    pub mode: Option<RerenderMode>,
    /// Optional AI switch for regeneration modes (`None` = auto, `false` = rule-only).
    #[serde(default)]
    pub use_ai: Option<bool>,
    /// When true (or in `all` mode without explicit `music_id`), rotates to another matching library track.
    #[serde(default)]
    pub rotate_music: Option<bool>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    /// Structured AI generation provenance & notices (when available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_meta: Option<FilmAiMeta>,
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
    let cover_url = (row.status == "done" && row.output_path.is_some())
        .then(|| format!("/api/films/{}/cover", row.id));
    let ai_meta = match serde_json::from_str::<StoredJobPlan>(&row.plan_json) {
        Ok(StoredJobPlan::Materialized(fp)) => fp
            .ai_meta
            .and_then(|v| serde_json::from_value::<FilmAiMeta>(v).ok()),
        _ => None,
    };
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
        cover_url,
        ai_meta,
        created_at: row.created_at,
        started_at: row.started_at,
        finished_at: row.finished_at,
        updated_at: row.updated_at,
    }
}

// =========================================================================
// Handlers
// =========================================================================

/// Returns non-sensitive film AI capability flags, active model names, budget status,
/// and estimated per-call music composition cost for any authenticated user.
#[utoipa::path(
    get,
    path = "/api/films/ai/config",
    responses(
        (status = 200, body = FilmAiConfigResponse),
        (status = 401, body = ErrorBody)
    )
)]
pub async fn get_film_ai_config(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<FilmAiConfigResponse>> {
    let _ = require_film_actor(&p)?;
    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let budget = compute_budget_status(&st.db, &cfg.budget).await?;
    Ok(Json(FilmAiConfigResponse {
        ai_configured: cfg.film_configured(),
        provider: cfg.active_film_provider().to_string(),
        model: cfg.active_film_model().to_string(),
        music_compose_configured: cfg.film_music_configured(),
        music_provider: cfg.film.music_provider.clone(),
        music_model: cfg.film.music_model.clone(),
        music_estimated_cost_usd: cfg.film.music_price_per_call_usd,
        budget,
    }))
}

/// Uses the configured AI provider to design a new film template from a one-sentence description.
/// Strictly validated against existing building blocks; not auto-saved (user can try or save it).
#[utoipa::path(
    post,
    path = "/api/films/templates/design",
    request_body = DesignTemplateRequest,
    responses(
        (status = 200, body = DesignTemplateResponse),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 402, body = ErrorBody),
        (status = 412, body = ErrorBody),
        (status = 422, body = ErrorBody),
        (status = 429, body = ErrorBody),
        (status = 502, body = ErrorBody),
        (status = 504, body = ErrorBody)
    )
)]
pub async fn design_template(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<DesignTemplateRequest>,
) -> ApiResult<Json<DesignTemplateResponse>> {
    let uid = require_film_actor(&p)?;
    if req.prompt.trim().is_empty() {
        return Err(ApiError::bad("请填写一句话风格描述"));
    }
    let film_cfg = st.films.config();
    let track = if let Some(ref mid) = req.music_id {
        Some(
            resolve_track_for_user(
                &film_cfg.music_dir(),
                &film_cfg.music_cache_dir(),
                &film_cfg.ffmpeg_bin,
                mid,
                Some(uid),
                p.is_admin(),
            )
            .map_err(ApiError::bad)?
            .meta,
        )
    } else {
        None
    };

    let ai_cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let res = run_ai_design_template(
        &st.db,
        &ai_cfg,
        &req.prompt,
        req.preferred_bpm,
        track.as_ref(),
    )
    .await
    .map_err(map_film_ai_err)?;

    let cost: f64 = res.stats.iter().map(|s| s.cost_usd).sum();
    let model = res
        .stats
        .last()
        .map(|s| s.model.clone())
        .unwrap_or_else(|| ai_cfg.active_film_model().to_string());

    Ok(Json(DesignTemplateResponse {
        template: res.template,
        validation: res.validation,
        model,
        estimated_cost_usd: (cost * 1_000_000.0).round() / 1_000_000.0,
        ai_generated: true,
    }))
}

/// Saves a validated custom film template owned by the current user.
#[utoipa::path(
    post,
    path = "/api/films/templates",
    request_body = SaveTemplateRequest,
    responses(
        (status = 201, body = TemplateListItem),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 409, body = ErrorBody)
    )
)]
pub async fn save_template(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<SaveTemplateRequest>,
) -> ApiResult<(StatusCode, Json<TemplateListItem>)> {
    let uid = require_film_actor(&p)?;
    let mut raw = req.template;
    if let Some(obj) = raw.as_object_mut() {
        if let Some(ref name) = req.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                obj.insert("name".into(), serde_json::json!(trimmed));
            }
        }
        let assign_new_id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .is_none_or(str::is_empty);
        if assign_new_id {
            obj.insert(
                "id".into(),
                serde_json::json!(format!(
                    "tpl_{}_{:06x}",
                    now(),
                    rand::random::<u32>() & 0xffffff
                )),
            );
        }
    }

    let (tpl, _) = parse_and_validate_template(&raw, None)
        .map_err(|errs| ApiError::bad(format!("模板校验未通过：{}", errs.join("；"))))?;

    if !tpl
        .id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(ApiError::bad("模板 id 只能包含字母、数字、下划线或短横线"));
    }
    if find_builtin_template(&tpl.id).is_some() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            format!("模板 id `{}` 为内置模板保留标识，请使用其他 id", tpl.id),
        ));
    }
    if let Some((existing_owner, _)) = get_custom_template_row(&st.db, &tpl.id).await? {
        if existing_owner != uid && !p.is_admin() {
            return Err(ApiError(
                StatusCode::CONFLICT,
                format!("模板 id `{}` 已被其他用户使用", tpl.id),
            ));
        }
    }

    save_custom_template(&st.db, uid, &tpl).await?;
    Ok((StatusCode::CREATED, Json(to_list_item(tpl, false))))
}

/// Renames or updates a custom film template owned by the current user.
#[utoipa::path(
    patch,
    path = "/api/films/templates/{id}",
    params(("id" = String, Path, description = "Custom template ID")),
    request_body = UpdateTemplateRequest,
    responses(
        (status = 200, body = TemplateListItem),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn update_template(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateTemplateRequest>,
) -> ApiResult<Json<TemplateListItem>> {
    let uid = require_film_actor(&p)?;
    if find_builtin_template(&id).is_some() {
        return Err(ApiError::bad("内置模板不可修改"));
    }
    let Some((owner_id, raw_existing)) = get_custom_template_row(&st.db, &id).await? else {
        return Err(ApiError(StatusCode::NOT_FOUND, "未找到该自定义模板".into()));
    };
    if owner_id != uid && !p.is_admin() {
        return Err(ApiError::forbidden("无权修改其他用户的自定义模板"));
    }

    let existing_tpl: FilmTemplate = serde_json::from_str(&raw_existing)
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let mut tpl: FilmTemplate = if let Some(raw_new) = req.template {
        let mut v = raw_new;
        let explicit_ai_flag = v.get("ai_designed").is_some();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("id".into(), serde_json::json!(&id));
        }
        let mut parsed = parse_and_validate_template(&v, None)
            .map_err(|errs| ApiError::bad(format!("模板校验未通过：{}", errs.join("；"))))?
            .0;
        if !explicit_ai_flag {
            parsed.ai_designed = existing_tpl.ai_designed;
        }
        parsed
    } else {
        existing_tpl
    };

    if let Some(ref name) = req.name {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 64 {
            return Err(ApiError::bad("模板名称必须为 1–64 字"));
        }
        tpl.name = trimmed.to_string();
    }
    if let Some(ref desc) = req.description {
        tpl.description = desc.trim().chars().take(240).collect();
    }

    let vsum = validate_template(&tpl, None);
    if !vsum.valid {
        return Err(ApiError::bad(format!(
            "模板校验未通过：{}",
            vsum.errors.join("；")
        )));
    }

    save_custom_template(&st.db, owner_id, &tpl).await?;
    Ok(Json(to_list_item(tpl, false)))
}

/// Deletes a custom film template owned by the current user.
#[utoipa::path(
    delete,
    path = "/api/films/templates/{id}",
    params(("id" = String, Path, description = "Custom template ID")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn delete_template(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<String>,
) -> ApiResult<StatusCode> {
    let uid = require_film_actor(&p)?;
    if find_builtin_template(&id).is_some() {
        return Err(ApiError::bad("内置模板不可删除"));
    }
    let Some((owner_id, _)) = get_custom_template_row(&st.db, &id).await? else {
        return Err(ApiError(StatusCode::NOT_FOUND, "未找到该自定义模板".into()));
    };
    if owner_id != uid && !p.is_admin() {
        return Err(ApiError::forbidden("无权删除其他用户的自定义模板"));
    }
    delete_custom_template(&st.db, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Returns estimated cost and budget availability before manually triggering AI music composition.
#[utoipa::path(
    get,
    path = "/api/films/music/compose/estimate",
    responses(
        (status = 200, body = MusicComposeEstimateResponse),
        (status = 401, body = ErrorBody)
    )
)]
pub async fn estimate_compose_music(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<MusicComposeEstimateResponse>> {
    let _ = require_film_actor(&p)?;
    let ai_cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let est = estimate_music_compose(&st.db, &ai_cfg).await?;
    Ok(Json(est))
}

/// Manually invokes AI music composition (`lyria-4`) with strict `(owner_id, idempotency_key)`
/// deduplication, real beat/climax alignment, and automatic library fallback on misalignment.
#[utoipa::path(
    post,
    path = "/api/films/music/compose",
    request_body = ComposeMusicRequest,
    responses(
        (status = 200, body = ComposeMusicResponse),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 402, body = ErrorBody),
        (status = 412, body = ErrorBody),
        (status = 422, body = ErrorBody),
        (status = 429, body = ErrorBody),
        (status = 502, body = ErrorBody),
        (status = 504, body = ErrorBody)
    )
)]
pub async fn compose_music(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<ComposeMusicRequest>,
) -> ApiResult<Json<ComposeMusicResponse>> {
    let uid = require_film_actor(&p)?;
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

    let film_cfg = st.films.config();
    let ai_cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let res = compose_music_idempotent(
        &st.db,
        st.films.compose_coord(),
        &film_cfg,
        &ai_cfg,
        uid,
        &req.idempotency_key,
        &template,
        req.prompt_hint.as_deref(),
        req.film_job_id,
    )
    .await
    .map_err(map_film_ai_err)?;

    Ok(Json(res))
}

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
    let uid = require_film_actor(&p)?;
    let cfg = st.films.config();
    let track = if let Some(ref mid) = req.music_id {
        Some(
            resolve_track_for_user(
                &cfg.music_dir(),
                &cfg.music_cache_dir(),
                &cfg.ffmpeg_bin,
                mid,
                Some(uid),
                p.is_admin(),
            )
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
    let uid = require_film_actor(&p)?;
    let cfg = st.films.config();
    let tracks = tokio::task::spawn_blocking(move || {
        list_tracks_with_cache(
            &cfg.music_dir(),
            &cfg.music_cache_dir(),
            &cfg.ffmpeg_bin,
            Some(uid),
        )
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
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
    let uid = require_film_actor(&p)?;
    let cfg = st.films.config();
    let is_admin = p.is_admin();
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_track_for_user(
            &cfg.music_dir(),
            &cfg.music_cache_dir(),
            &cfg.ffmpeg_bin,
            &id,
            Some(uid),
            is_admin,
        )
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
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

    let clean_idem = req
        .idempotency_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(String::from);
    let mut idem_guard = None;
    if let Some(ref key) = clean_idem {
        match st.films.acquire_create_idempotency(uid, key).await {
            CreateIdemSlot::Existing(existing_id) => {
                if let Some(existing_row) =
                    sqlx::query_as::<_, FilmJobRow>("SELECT * FROM film_jobs WHERE id = ?")
                        .bind(existing_id)
                        .fetch_optional(&st.db)
                        .await?
                {
                    if can_access_job(&p, existing_row.owner_id) {
                        let summary = to_summary(&st, &existing_row).await;
                        return Ok((StatusCode::OK, Json(summary)));
                    }
                }
            }
            CreateIdemSlot::Leader(guard) => {
                idem_guard = Some(guard);
            }
        }
    }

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

    let seed = req.seed.unwrap_or_else(rand::random::<u64>);

    let music_id = if let Some(mid) = req.music_id.clone() {
        mid
    } else {
        let mdir = cfg.music_dir();
        let cdir = cfg.music_cache_dir();
        let fbin = cfg.ffmpeg_bin.clone();
        let tpl_for_music = template.clone();
        tokio::task::spawn_blocking(move || {
            select_default_music(&mdir, &cdir, &fbin, &tpl_for_music, seed, None)
        })
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    };
    let resolved_music = {
        let mdir = cfg.music_dir();
        let cdir = cfg.music_cache_dir();
        let fbin = cfg.ffmpeg_bin.clone();
        let mid = music_id.clone();
        let is_admin = p.is_admin();
        tokio::task::spawn_blocking(move || {
            resolve_track_for_user(&mdir, &cdir, &fbin, &mid, Some(uid), is_admin)
        })
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(ApiError::bad)?
    };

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
    let mut candidate_paths: Vec<String>;
    let mut normalized_boxes: HashMap<String, PhotoBoxes> = HashMap::new();

    if let Some(ref raw_paths) = req.photo_paths {
        let mut all_authorized: Vec<String> = Vec::with_capacity(raw_paths.len().min(2000));
        let mut seen = std::collections::HashSet::new();
        for raw in raw_paths.iter().take(2000) {
            let real_no_slash = p.map_in(raw)?;
            st.authorize(&p, &real_no_slash, READ | DOWNLOAD, CH_API, "film_create")?;
            let real_full = format!("/{real_no_slash}");
            if seen.insert(real_full.clone()) {
                if let Some(ref bmap) = req.photo_boxes {
                    if let Some(b) = bmap.get(raw).or_else(|| bmap.get(&real_full)) {
                        normalized_boxes.insert(real_full.clone(), b.clone());
                    }
                }
                all_authorized.push(real_full);
            }
        }
        // When user selected more than `max_candidate_photos` (60), uniformly sample across the
        // entire list (preserving first & last spread) instead of silently truncating the tail.
        if all_authorized.len() > cfg.max_candidate_photos {
            let n = all_authorized.len();
            let k = cfg.max_candidate_photos;
            let mut sampled = Vec::with_capacity(k);
            for i in 0..k {
                let idx = if k <= 1 { 0 } else { (i * (n - 1)) / (k - 1) };
                sampled.push(all_authorized[idx].clone());
            }
            candidate_paths = sampled;
        } else {
            candidate_paths = all_authorized;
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

    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&template.name)
        .chars()
        .take(64)
        .collect::<String>();

    let normalized_month = req
        .month
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let stored_plan = StoredJobPlan::PendingAutoPick {
        seed,
        template: template.clone(),
        music_id: resolved_music.meta.id.clone(),
        candidate_paths,
        month_filter: normalized_month,
        photo_boxes: normalized_boxes,
        caption_overrides,
        explicit_order: req.explicit_order.unwrap_or(false),
        use_ai: req.use_ai,
        ai_skip_copy: false,
        template_is_ai: req.template_is_ai.unwrap_or(false) || template.ai_designed,
        inherited_copy_source: None,
        inherited_vision_source: None,
        inherited_models: Vec::new(),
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

    if let Some(guard) = idem_guard {
        guard.commit(row.id);
    }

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

/// Returns a cached portrait JPEG cover frame (320px wide) for a completed film job.
#[utoipa::path(
    get,
    path = "/api/films/{id}/cover",
    params(("id" = i64, Path, description = "Film job ID")),
    responses(
        (status = 200, description = "Portrait JPEG cover image"),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn stream_film_cover(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<Response> {
    let _ = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到该成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权访问其他用户的成片封面"));
    }
    if row.status != "done" {
        return Err(ApiError::bad("成片尚未生成完成"));
    }
    let rel = row
        .output_path
        .as_deref()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "成片文件不存在".into()))?;
    let abs_mp4 = st
        .films
        .output_abs_path(rel)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "成片路径无效".into()))?;
    let cover_path = st.films.cover_abs_path(row.id);

    if tokio::fs::metadata(&cover_path).await.is_err() {
        let ffmpeg_bin = st.films.config().ffmpeg_bin.clone();
        let mp4_c = abs_mp4.clone();
        let cov_c = cover_path.clone();
        let gen_ok = tokio::task::spawn_blocking(move || {
            let tmp = cov_c.with_extension("tmp.jpg");
            let try_extract = |ss: &str| -> bool {
                std::process::Command::new(&ffmpeg_bin)
                    .args([
                        "-y",
                        "-v",
                        "error",
                        "-ss",
                        ss,
                        "-i",
                        mp4_c.to_str().unwrap_or(""),
                        "-frames:v",
                        "1",
                        "-vf",
                        "scale=320:-2",
                        "-q:v",
                        "5",
                        tmp.to_str().unwrap_or(""),
                    ])
                    .status()
                    .is_ok_and(|s| {
                        s.success() && std::fs::metadata(&tmp).is_ok_and(|m| m.len() > 0)
                    })
            };
            let ok = try_extract("0.8") || try_extract("0.0");
            if ok {
                let _ = std::fs::rename(&tmp, &cov_c);
                true
            } else {
                let _ = std::fs::remove_file(&tmp);
                false
            }
        })
        .await
        .unwrap_or(false);
        if !gen_ok {
            return Err(ApiError(StatusCode::NOT_FOUND, "无法生成成片封面".into()));
        }
    }

    let bytes = tokio::fs::read(&cover_path)
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "无法读取成片封面".into()))?;
    let mut resp = Response::new(Body::from(bytes));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

/// Returns a small cached WebP thumbnail (max 480px) for a photo in the user's VFS:
/// - Always verifies `READ | DOWNLOAD` permissions and directory password BEFORE any cache hit.
/// - Serves from disk caches (`sm` -> `work` -> `lg`) with zero upstream calls even in cooldown.
/// - On remote mounts, prefers provider thumbnail (0 original reads for 200-photo picker).
/// - Otherwise reads original ONCE into the shared working-image cache (populating both work image
///   and 480px thumbnail), enforcing 115 pacing and cancellable queuing.
#[utoipa::path(
    get,
    path = "/api/films/thumb",
    params(FilmThumbQuery),
    responses(
        (status = 200, description = "WebP thumbnail (max 480px)"),
        (status = 304, description = "Not modified"),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 429, body = ErrorBody)
    )
)]
pub async fn stream_film_thumb(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Query(q): Query<FilmThumbQuery>,
) -> ApiResult<Response> {
    let _ = require_film_actor(&p)?;
    let real_no_slash = p.map_in(&q.path)?;
    st.authorize(&p, &real_no_slash, READ | DOWNLOAD, CH_API, "film_thumb")?;
    let (mount, rel) = st.vfs.resolve_in(&real_no_slash, false)?;
    let full = format!("/{real_no_slash}");
    let entry = if mount.cfg.kind == "fs" {
        mount.driver.stat(&rel).await.map_err(|e| match e {
            drivehub_storage::StorageError::NotFound(_) => {
                ApiError(StatusCode::NOT_FOUND, "照片不存在".into())
            }
            other => ApiError::from(other),
        })?
    } else if let Some(cached) =
        st.vfs
            .cached_entry(&mount.cfg.name, &rel, mount.runtime.is_in_cooldown())
    {
        st.films.work_cache().remember_entry(&full, &cached);
        cached
    } else if mount.runtime.is_in_cooldown() {
        // During upstream cooldown, serve already-cached thumbnails using last known metadata
        // (from memory or `photo_meta`) without touching upstream; uncached photos fail fast 429.
        if let Some(known) = st.films.work_cache().known_entry(&full) {
            known
        } else if let Ok(Some((sz, mtime))) = sqlx::query_as::<_, (i64, Option<i64>)>(
            "SELECT size, modified_unix FROM photo_meta WHERE path = ?",
        )
        .bind(&full)
        .fetch_optional(&st.db)
        .await
        {
            let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
            drivehub_storage::Entry {
                path: rel.clone(),
                name,
                is_dir: false,
                size: sz.max(0) as u64,
                modified_unix: mtime,
            }
        } else {
            return Err(crate::film::work_cache::cooldown_rate_limit_error(&mount));
        }
    } else {
        let e = crate::mount_guard::with_op_kind(
            crate::mount_guard::OpKind::Background,
            mount.driver.stat(&rel),
        )
        .await
        .map_err(|e| match e {
            drivehub_storage::StorageError::NotFound(_) => {
                ApiError(StatusCode::NOT_FOUND, "照片不存在".into())
            }
            other => ApiError::from(other),
        })?;
        st.films.work_cache().remember_entry(&full, &e);
        e
    };
    if entry.is_dir || !is_supported_image(&entry.name) {
        return Err(ApiError::bad("仅支持图片缩略图"));
    }
    let sm_hash = crate::gallery::media::GalleryEngine::cache_hash(
        &full,
        entry.size,
        entry.modified_unix,
        ThumbSize::Sm,
    );
    let expected_etag = crate::gallery::media::GalleryEngine::etag_for(&sm_hash);
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == expected_etag)
        && st.gallery.has_cached(&sm_hash).await
    {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        let h = resp.headers_mut();
        if let Ok(ev) = HeaderValue::from_str(&expected_etag) {
            h.insert(header::ETAG, ev);
        }
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=3600"),
        );
        h.insert(
            header::VARY,
            HeaderValue::from_static("Authorization, X-DriveHub-Path-Password"),
        );
        return Ok(resp);
    }

    let max_photo_bytes = st.films.config().max_photo_bytes;
    let (bytes, etag) = st
        .films
        .work_cache()
        .get_or_create_film_thumb(&st, &full, mount, &rel, &entry, max_photo_bytes)
        .await?;

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == etag)
    {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        let h = resp.headers_mut();
        if let Ok(ev) = HeaderValue::from_str(&etag) {
            h.insert(header::ETAG, ev);
        }
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=3600"),
        );
        h.insert(
            header::VARY,
            HeaderValue::from_static("Authorization, X-DriveHub-Path-Password"),
        );
        return Ok(resp);
    }

    let mut resp = Response::new(Body::from(bytes));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/webp"));
    if let Ok(ev) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, ev);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    h.insert(
        header::VARY,
        HeaderValue::from_static("Authorization, X-DriveHub-Path-Password"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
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
    let mode = req.mode.unwrap_or(RerenderMode::Patch);
    let template_changed = req
        .template_id
        .as_deref()
        .is_some_and(|tid| tid != base_plan.template_id);
    let seed_changed = req.seed.is_some_and(|s| s != base_plan.seed);
    let new_seed = req.seed.unwrap_or_else(|| {
        if matches!(
            mode,
            RerenderMode::CopyOnly | RerenderMode::SelectionOnly | RerenderMode::All
        ) {
            base_plan
                .seed
                .wrapping_add(1)
                .wrapping_mul(6364136223846793005)
                ^ (now() as u64)
        } else {
            base_plan.seed
        }
    });

    let target_template = if let Some(ref tid) = req.template_id {
        load_template_for_user(&st.db, uid, p.is_admin(), tid)
            .await?
            .ok_or_else(|| ApiError::bad(format!("未找到指定模板：{tid}")))?
    } else {
        base_plan.template.clone()
    };

    let want_rotate_music = req
        .rotate_music
        .unwrap_or(matches!(mode, RerenderMode::All));
    let target_music_id = if let Some(ref mid) = req.music_id {
        mid.clone()
    } else if want_rotate_music {
        let mdir = cfg.music_dir();
        let cdir = cfg.music_cache_dir();
        let fbin = cfg.ffmpeg_bin.clone();
        let tpl_for_music = target_template.clone();
        let prev = base_plan.music_id.clone();
        tokio::task::spawn_blocking(move || {
            select_default_music(&mdir, &cdir, &fbin, &tpl_for_music, new_seed, Some(&prev))
        })
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    } else if template_changed {
        let base_ok = resolve_track_for_user(
            &cfg.music_dir(),
            &cfg.music_cache_dir(),
            &cfg.ffmpeg_bin,
            &base_plan.music_id,
            Some(uid),
            p.is_admin(),
        )
        .ok()
        .is_some_and(|t| validate_template(&target_template, Some(&t.meta)).valid);
        if base_ok {
            base_plan.music_id.clone()
        } else {
            let mdir = cfg.music_dir();
            let cdir = cfg.music_cache_dir();
            let fbin = cfg.ffmpeg_bin.clone();
            let tpl_for_music = target_template.clone();
            tokio::task::spawn_blocking(move || {
                select_default_music(&mdir, &cdir, &fbin, &tpl_for_music, new_seed, None)
            })
            .await
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        }
    } else {
        base_plan.music_id.clone()
    };

    let resolved_music = {
        let mdir = cfg.music_dir();
        let cdir = cfg.music_cache_dir();
        let fbin = cfg.ffmpeg_bin.clone();
        let mid = target_music_id.clone();
        let is_admin = p.is_admin();
        tokio::task::spawn_blocking(move || {
            resolve_track_for_user(&mdir, &cdir, &fbin, &mid, Some(uid), is_admin)
        })
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(ApiError::bad)?
    };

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

    let (stored_plan, final_template_id, final_music_id) = if mode == RerenderMode::CopyOnly {
        if template_changed || !raw_swaps.is_empty() {
            return Err(ApiError::bad(
                "仅换文案模式（copy_only）不支持同时更换模板或替换照片",
            ));
        }
        let music_opt = (target_music_id != base_plan.music_id).then_some(&resolved_music);
        let patched_base = apply_rerender_patches(&base_plan, music_opt, &HashMap::new(), &[])
            .map_err(ApiError::bad)?;
        for pp in &patched_base.photos {
            let real_no_slash = pp.path.trim_start_matches('/');
            st.authorize(&p, real_no_slash, READ | DOWNLOAD, CH_API, "film_rerender")?;
        }
        let tid = patched_base.template_id.clone();
        let mid = patched_base.music_id.clone();
        (
            StoredJobPlan::PendingCopyRegen {
                base_plan: Box::new(patched_base),
                seed: new_seed,
                use_ai: req.use_ai,
                explicit_captions: req_captions,
            },
            tid,
            mid,
        )
    } else if template_changed
        || seed_changed
        || matches!(mode, RerenderMode::SelectionOnly | RerenderMode::All)
    {
        if !raw_swaps.is_empty() {
            return Err(ApiError::bad(
                "更换模板、随机种子或重选照片会重新排布镜头，不支持同时按旧索引使用 photo_swaps；请先完成选片后再替换单张照片",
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

        let base_ai_meta: Option<FilmAiMeta> = base_plan
            .ai_meta
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        let base_vision = base_ai_meta.as_ref().map(|m| m.vision.clone());

        // Preserve caller-provided or AI-detected semantic boxes without polluting `photo_boxes`
        // with heuristic fallback boxes from rule-only runs.
        let mut photo_boxes: HashMap<String, PhotoBoxes> = if matches!(
            base_vision,
            Some(AiStageSource::RuleOnly | AiStageSource::RuleFallback)
        ) {
            HashMap::new()
        } else {
            base_plan.candidate_boxes.clone()
        };
        if matches!(
            base_vision,
            Some(AiStageSource::Manual | AiStageSource::Ai) | None
        ) {
            for pp in &base_plan.photos {
                if pp.boxes.subject.is_some() || pp.boxes.text.is_some() || pp.boxes.empty.is_some()
                {
                    photo_boxes
                        .entry(pp.path.clone())
                        .or_insert_with(|| pp.boxes.clone());
                }
            }
        }

        // Keep existing captions when only seed changed or `selection_only` (same template),
        // but regenerate all captions fresh in `all` mode!
        let mut merged_captions: HashMap<String, CaptionOverride> = HashMap::new();
        let keep_old_captions = !template_changed && mode != RerenderMode::All;
        let has_req_captions = !req_captions.is_empty();
        if keep_old_captions {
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

        let inherited_copy_source = if keep_old_captions {
            let base_copy = base_ai_meta.as_ref().map(|m| m.copy.clone());
            if !has_req_captions {
                base_copy
            } else if matches!(
                base_copy,
                Some(AiStageSource::Ai | AiStageSource::PartialFallback)
            ) {
                Some(AiStageSource::PartialFallback)
            } else {
                Some(AiStageSource::Manual)
            }
        } else {
            None
        };
        let inherited_vision_source = if !photo_boxes.is_empty() {
            base_vision
        } else {
            None
        };
        let inherited_models = base_ai_meta
            .as_ref()
            .map(|m| m.models_used.clone())
            .unwrap_or_default();
        let template_is_ai = target_template.ai_designed
            || (!template_changed
                && base_ai_meta
                    .as_ref()
                    .is_some_and(|m| m.template == AiStageSource::Ai));

        let tid = target_template.id.clone();
        let mid = resolved_music.meta.id.clone();
        let ai_skip_copy = mode == RerenderMode::SelectionOnly && keep_old_captions;
        let explicit_order = if matches!(mode, RerenderMode::SelectionOnly | RerenderMode::All) {
            false
        } else {
            base_plan.explicit_order
        };
        (
            StoredJobPlan::PendingAutoPick {
                seed: new_seed,
                template: target_template,
                music_id: mid.clone(),
                candidate_paths: pool,
                month_filter: None,
                photo_boxes,
                caption_overrides: merged_captions,
                explicit_order,
                use_ai: req.use_ai,
                ai_skip_copy,
                template_is_ai,
                inherited_copy_source,
                inherited_vision_source,
                inherited_models,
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

/// Lists monthly photo counts inside a directory (zero photo-byte reads; uses gallery EXIF index
/// when available and falls back to file modification time with an explicit flag).
#[utoipa::path(
    get,
    path = "/api/films/months",
    params(FilmMonthsQuery),
    responses(
        (status = 200, body = FilmMonthsResponse),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody)
    )
)]
pub async fn list_film_months(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<FilmMonthsQuery>,
) -> ApiResult<Json<FilmMonthsResponse>> {
    let _ = require_film_actor(&p)?;
    let real_dir = p.map_in(&q.path)?;
    st.authorize(&p, &real_dir, READ | DOWNLOAD, CH_API, "film_months")?;
    let (mount, rel) = st.vfs.resolve_in(&real_dir, false)?;
    let entries = st.vfs.list(&mount, &rel, false).await?;

    let full_dir = format!("/{}", real_dir.trim_start_matches('/'));
    let prefix = if full_dir == "/" {
        "/".to_string()
    } else {
        format!("{}/", full_dir.trim_end_matches('/'))
    };
    let pref_len = prefix.chars().count() as i64;

    // Preload `photo_meta` rows for this directory in one indexed query (INCLUDING rows where
    // `taken_at IS NULL`, so already-indexed photos without EXIF date are NOT reported as unindexed).
    let meta_rows: Vec<(String, Option<i64>)> =
        sqlx::query_as("SELECT path, taken_at FROM photo_meta WHERE substr(path, 1, ?) = ?")
            .bind(pref_len)
            .bind(&prefix)
            .fetch_all(&st.db)
            .await?;
    let meta_map: HashMap<String, Option<i64>> = meta_rows.into_iter().collect();

    // Check whether this directory or an ancestor is already registered as a gallery (for warmup status).
    let galleries: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, title, root_path FROM galleries WHERE enabled = 1 ORDER BY length(root_path) DESC",
    )
    .fetch_all(&st.db)
    .await?;
    let gallery_match = galleries.into_iter().find(|(_, _, root)| {
        let nr = root.trim_end_matches('/');
        let nf = full_dir.trim_end_matches('/');
        nf == nr || nf.starts_with(&format!("{nr}/"))
    });

    let mut buckets: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut subfolders: Vec<FilmMonthSubfolder> = Vec::new();
    let mut total_photos = 0usize;
    let mut indexed_photos = 0usize;
    let mut indexed_without_taken_at = 0usize;
    let mut unindexed_photos = 0usize;
    let vis_dir = q.path.trim_end_matches('/');

    for e in entries.iter() {
        if e.is_dir {
            let real = format!("{}/{}", mount.cfg.name, e.path);
            if st.perms(&p, &real).has(READ) {
                let child_vis = if vis_dir.is_empty() || vis_dir == "/" {
                    format!("/{}", e.name)
                } else {
                    format!("{vis_dir}/{}", e.name)
                };
                subfolders.push(FilmMonthSubfolder {
                    name: e.name.clone(),
                    path: child_vis,
                });
            }
            continue;
        }
        if !is_supported_image(&e.name) {
            continue;
        }
        let real = format!("{}/{}", mount.cfg.name, e.path);
        if !st.perms(&p, &real).has(READ | DOWNLOAD) {
            continue;
        }
        total_photos += 1;
        let full = format!("/{real}");
        let (ts_opt, from_index) = match meta_map.get(&full) {
            Some(Some(taken)) => {
                indexed_photos += 1;
                (Some(*taken), true)
            }
            Some(None) => {
                indexed_without_taken_at += 1;
                (e.modified_unix.map(utc_to_local_wall_clock), false)
            }
            None => {
                unindexed_photos += 1;
                (e.modified_unix.map(utc_to_local_wall_clock), false)
            }
        };
        let Some(ts) = ts_opt.filter(|&x| x > 946_684_800) else {
            continue;
        };
        let (y, m, _) = unix_to_ymd(ts);
        let key = format!("{y:04}-{m:02}");
        let slot = buckets.entry(key).or_insert((0, 0));
        slot.0 += 1;
        if from_index {
            slot.1 += 1;
        }
    }
    subfolders.sort_by(|a, b| a.name.cmp(&b.name));

    let index_status = st.films.dir_index_status(&full_dir).or_else(|| {
        gallery_match.as_ref().and_then(|(gid, _, _)| {
            let ws = st.gallery.warmup_status(*gid);
            (ws.running || ws.total > 0).then(|| FilmDirIndexStatus {
                path: q.path.clone(),
                running: ws.running,
                total: ws.total,
                done: ws.done,
                failed: ws.failed,
                rate_limited: false,
                error_message: None,
                retry_after_secs: None,
            })
        })
    });

    let months: Vec<FilmMonthBucket> = buckets
        .into_iter()
        .rev()
        .map(|(month, (count, idx_cnt))| FilmMonthBucket {
            month,
            count,
            indexed_count: idx_cnt,
            sufficient: count >= MIN_PHOTOS_REQUIRED,
            missing: MIN_PHOTOS_REQUIRED.saturating_sub(count),
        })
        .collect();

    Ok(Json(FilmMonthsResponse {
        path: q.path,
        total_photos,
        indexed_photos,
        indexed_without_taken_at,
        unindexed_photos,
        uses_mtime_fallback: unindexed_photos > 0 || indexed_without_taken_at > 0,
        gallery_id: gallery_match.as_ref().map(|g| g.0),
        gallery_title: gallery_match.map(|g| g.1),
        index_status,
        subfolders,
        months,
    }))
}

/// Starts private background EXIF & thumbnail indexing for a directory WITHOUT creating or
/// exposing any public gallery.
#[utoipa::path(
    post,
    path = "/api/films/months/index",
    request_body = FilmIndexDirRequest,
    responses(
        (status = 200, body = FilmDirIndexStatus),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 429, body = ErrorBody)
    )
)]
pub async fn start_film_dir_index(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<FilmIndexDirRequest>,
) -> ApiResult<Json<FilmDirIndexStatus>> {
    let _ = require_film_actor(&p)?;
    let real_dir = p.map_in(&req.path)?;
    st.authorize(&p, &real_dir, READ | DOWNLOAD, CH_API, "film_dir_index")?;
    let (mount, rel) = st.vfs.resolve_in(&real_dir, false)?;
    if mount.runtime.is_in_cooldown() {
        return Err(crate::film::work_cache::cooldown_rate_limit_error(&mount));
    }
    let entries = st.vfs.list(&mount, &rel, false).await?;

    let mut photo_entries = Vec::new();
    for e in entries.iter() {
        if e.is_dir || !is_supported_image(&e.name) {
            continue;
        }
        let real = format!("{}/{}", mount.cfg.name, e.path);
        if st.perms(&p, &real).has(READ | DOWNLOAD) {
            photo_entries.push(e.clone());
        }
    }

    let full_dir = format!("/{}", real_dir.trim_start_matches('/'));
    let status =
        st.films
            .start_dir_index(st.clone(), full_dir, req.path, mount, rel, photo_entries);
    Ok(Json(status))
}

fn sanitize_film_filename(raw: &str, job_id: i64) -> String {
    let base: String = raw
        .trim()
        .chars()
        .filter(|&c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .take(80)
        .collect();
    let trimmed = base.trim_matches('.').trim();
    let stem = if trimmed.is_empty() {
        format!("film_{job_id}")
    } else {
        trimmed.to_string()
    };
    if stem.to_ascii_lowercase().ends_with(".mp4") {
        stem
    } else {
        format!("{stem}.mp4")
    }
}

/// Saves a completed film MP4 into a user-selected DriveHub directory (with ACL, quota, audit & index updates).
#[utoipa::path(
    post,
    path = "/api/films/{id}/save",
    params(("id" = i64, Path, description = "Film job ID")),
    request_body = SaveFilmRequest,
    responses(
        (status = 200, body = SaveFilmResponse),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody),
        (status = 507, body = ErrorBody)
    )
)]
pub async fn save_film_to_drive(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<SaveFilmRequest>,
) -> ApiResult<Json<SaveFilmResponse>> {
    let _ = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到该成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权保存其他用户的成片"));
    }
    if row.status != "done" {
        return Err(ApiError::bad("成片尚未生成完成，无法保存到网盘"));
    }
    let rel_out = row
        .output_path
        .as_deref()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "成片文件不存在".into()))?;
    let abs_mp4 = st
        .films
        .output_abs_path(rel_out)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "成片路径无效".into()))?;
    let meta = tokio::fs::metadata(&abs_mp4)
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "成片文件已丢失".into()))?;
    let file_size = meta.len();

    let dir_clean = req.dir.trim();
    if dir_clean.is_empty() || dir_clean == "/" {
        return Err(ApiError::bad("请选择具体的挂载点目录保存成片"));
    }
    let default_raw = format!("{}_{}", row.title, row.id);
    let custom_name = req
        .filename
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut fname = sanitize_film_filename(custom_name.unwrap_or(&default_raw), row.id);

    let dir_trimmed = dir_clean.trim_end_matches('/');
    let mut visible_path = format!("{dir_trimmed}/{fname}");
    let mut real = p.map_in(&visible_path)?;
    let (mount, mut rel) = st.vfs.resolve_in(&real, true)?;

    let mut exists = mount.driver.stat(&rel).await.ok();
    if exists.is_some() && !req.overwrite.unwrap_or(false) {
        if custom_name.is_some() {
            return Err(ApiError(
                StatusCode::CONFLICT,
                format!("目标目录已存在同名文件：{fname}"),
            ));
        }
        // Auto-disambiguate default filename to avoid silently overwriting previous saves.
        let stem = fname.strip_suffix(".mp4").unwrap_or(&fname).to_string();
        for n in 2..=99 {
            let cand = format!("{stem}_{n}.mp4");
            let cand_vis = format!("{dir_trimmed}/{cand}");
            let cand_real = p.map_in(&cand_vis)?;
            let (_, cand_rel) = st.vfs.resolve_in(&cand_real, true)?;
            if mount.driver.stat(&cand_rel).await.is_err() {
                fname = cand;
                visible_path = cand_vis;
                real = cand_real;
                rel = cand_rel;
                exists = None;
                break;
            }
        }
    }
    if exists.as_ref().is_some_and(|e| e.is_dir) {
        return Err(ApiError(StatusCode::CONFLICT, "目标路径是文件夹".into()));
    }

    let need = if exists.is_some() {
        UPLOAD | EDIT
    } else {
        UPLOAD
    };
    st.authorize(&p, &real, need, CH_API, "film_save")?;
    st.check_quota(&p, file_size).await?;

    let file = tokio::fs::File::open(&abs_mp4)
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "无法读取成片文件".into()))?;
    let stream = ReaderStream::new(file).map_err(std::io::Error::other);
    let written = mount
        .driver
        .write_stream(&rel, Box::pin(stream), &|_| {})
        .await?;

    st.vfs.invalidate(&mount.cfg.name);
    st.gallery.invalidate_manifest_for_path(&real);
    st.add_usage(
        &p,
        written as i64 - exists.map(|e| e.size as i64).unwrap_or(0),
    )
    .await;
    st.audit_ev(
        crate::audit::AuditEvent::new(&p, CH_API, "film_save", &real, true, "")
            .bytes(written as i64),
    );
    if let Ok(entry) = mount.driver.stat(&rel).await {
        st.index_upsert(&mount.cfg.name, &entry).await;
    }

    Ok(Json(SaveFilmResponse {
        path: visible_path,
        name: fname,
        size: written,
    }))
}

/// Retries a failed or cancelled film job by creating a new queued job with the same saved plan.
#[utoipa::path(
    post,
    path = "/api/films/{id}/retry",
    params(("id" = i64, Path, description = "Failed or cancelled film job ID")),
    responses(
        (status = 201, body = FilmJobSummary),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 507, body = ErrorBody)
    )
)]
pub async fn retry_film(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult<(StatusCode, Json<FilmJobSummary>)> {
    let uid = require_film_actor(&p)?;
    let row: FilmJobRow = sqlx::query_as("SELECT * FROM film_jobs WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "未找到该成片任务".into()))?;

    if !can_access_job(&p, row.owner_id) {
        return Err(ApiError::forbidden("无权重试其他用户的成片任务"));
    }
    if row.status != "failed" && row.status != "cancelled" {
        return Err(ApiError::bad("仅支持重试失败或已取消的成片任务"));
    }

    st.films.check_retention_limits(&st.db, uid).await?;

    // Re-authorize every referenced photo path before enqueueing.
    let parsed: StoredJobPlan = serde_json::from_str(&row.plan_json)
        .map_err(|_| ApiError::bad("原任务方案损坏，无法重试，请重新创建"))?;
    match &parsed {
        StoredJobPlan::PendingAutoPick {
            candidate_paths, ..
        } => {
            for path in candidate_paths {
                let real_no_slash = path.trim_start_matches('/');
                st.authorize(&p, real_no_slash, READ | DOWNLOAD, CH_API, "film_retry")?;
            }
        }
        StoredJobPlan::PendingCopyRegen { base_plan, .. } => {
            for pp in &base_plan.photos {
                let real_no_slash = pp.path.trim_start_matches('/');
                st.authorize(&p, real_no_slash, READ | DOWNLOAD, CH_API, "film_retry")?;
            }
        }
        StoredJobPlan::Materialized(fp) => {
            for pp in &fp.photos {
                let real_no_slash = pp.path.trim_start_matches('/');
                st.authorize(&p, real_no_slash, READ | DOWNLOAD, CH_API, "film_retry")?;
            }
        }
    }

    let ts = now();
    let new_row: FilmJobRow = sqlx::query_as(
        "INSERT INTO film_jobs (owner_id, source_job_id, title, template_id, music_id, status, stage, progress, attempt_count, plan_json, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 'queued', 'queued', 0.0, 0, ?, ?, ?)
         RETURNING *",
    )
    .bind(uid)
    .bind(row.id)
    .bind(&row.title)
    .bind(&row.template_id)
    .bind(&row.music_id)
    .bind(&row.plan_json)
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
    let _ = tokio::fs::remove_file(st.films.cover_abs_path(id)).await;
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
