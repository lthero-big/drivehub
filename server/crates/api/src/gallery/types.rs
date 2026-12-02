//! Data models and OpenAPI DTOs for public photo galleries (`/api/g/*` and `/api/galleries/*`).
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Row from SQLite `galleries` table.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GalleryRow {
    pub id: i64,
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub root_path: String,
    pub cover_path: Option<String>,
    pub default_view: String,
    pub theme: String,
    pub visibility: String,
    pub password_hash: Option<String>,
    pub allow_download: i64,
    pub strip_gps: i64,
    pub show_exif: i64,
    pub recursive: i64,
    pub sort_order: String,
    pub enabled: i64,
    pub owner_id: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Row from SQLite `photo_meta` table.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PhotoMetaRow {
    pub path: String,
    pub size: i64,
    pub modified_unix: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub dominant_color: Option<String>,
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
    pub location_label: Option<String>,
    pub user_title: Option<String>,
    pub user_caption: Option<String>,
    pub ai_title: Option<String>,
    pub ai_caption: Option<String>,
    pub ai_tags: Option<String>,
    pub ai_model: Option<String>,
    pub ai_updated_at: Option<i64>,
    pub hidden: i64,
    pub featured: i64,
    pub updated_at: i64,
}

/// Public gallery summary returned by `GET /api/g`. Never contains `root_path` or `owner_id`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PublicGallerySummary {
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub default_view: String,
    pub theme: String,
    pub visibility: String,
    pub photo_count: usize,
    pub cover_url: Option<String>,
    pub updated_at: i64,
}

/// Returned with HTTP 401 when visiting a password-protected gallery without a valid token.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UnlockNeeded {
    pub need_password: bool,
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub theme: String,
}

/// Request body for `POST /api/g/{slug}/unlock`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UnlockBody {
    pub password: String,
}

/// Response body for `POST /api/g/{slug}/unlock`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UnlockResp {
    pub token: String,
    pub expires_in: i64,
}

/// EXIF metadata exposed on public gallery items (GPS omitted when `strip_gps = 1`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PublicExif {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera_make: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_length: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aperture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shutter_speed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iso: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps_lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps_lon: Option<f64>,
}

/// One photo item inside `GET /api/g/{slug}` (and returned by `PATCH /api/galleries/{id}/photo-meta`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PublicPhotoItem {
    pub rel: String,
    pub chapter: String,
    pub name: String,
    pub size: u64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub dominant_color: Option<String>,
    pub taken_at: Option<i64>,
    pub modified_unix: Option<i64>,
    pub title: Option<String>,
    pub caption: Option<String>,
    /// `user` | `ai` | `none`
    pub caption_source: String,
    pub user_title: Option<String>,
    pub user_caption: Option<String>,
    pub ai_title: Option<String>,
    pub ai_caption: Option<String>,
    pub ai_tags: Vec<String>,
    pub has_embedding: bool,
    pub location_label: Option<String>,
    pub featured: bool,
    pub hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exif: Option<PublicExif>,
    pub thumb_sm_url: String,
    pub thumb_lg_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_url: Option<String>,
}

/// Lightweight AI/search readiness capabilities advertised on `GET /api/g/{slug}`.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct SearchCapabilities {
    pub keyword: bool,
    pub semantic: bool,
    pub embedded_count: usize,
    pub ai_vision_configured: bool,
}

/// Full public gallery response returned by `GET /api/g/{slug}`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PublicGalleryDetail {
    /// Gallery numeric id, only included when `can_edit` is true (for inline admin edits).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub default_view: String,
    pub theme: String,
    pub visibility: String,
    pub allow_download: bool,
    pub strip_gps: bool,
    pub show_exif: bool,
    pub sort_order: String,
    pub cover_path: Option<String>,
    pub cover_url: Option<String>,
    pub can_edit: bool,
    pub photo_count: usize,
    pub updated_at: i64,
    pub search_capabilities: SearchCapabilities,
    pub items: Vec<PublicPhotoItem>,
}

/// Admin view of a gallery returned by `/api/galleries/*`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AdminGallery {
    pub id: i64,
    pub slug: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub root_path: String,
    pub cover_path: Option<String>,
    pub default_view: String,
    pub theme: String,
    pub visibility: String,
    pub has_password: bool,
    pub allow_download: bool,
    pub strip_gps: bool,
    pub show_exif: bool,
    pub recursive: bool,
    pub sort_order: String,
    pub enabled: bool,
    pub owner_id: i64,
    pub photo_count: usize,
    pub cover_url: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Request body for `POST /api/galleries`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateGalleryBody {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub description: String,
    /// Virtual path inside a mount, e.g. `/local/Photos/Kyoto`.
    pub root_path: String,
    pub cover_path: Option<String>,
    /// `wall` | `deck` | `corridor`
    pub default_view: Option<String>,
    /// `auto` | `light` | `dark`
    pub theme: Option<String>,
    /// `public` | `password` | `private`
    pub visibility: Option<String>,
    /// Required when `visibility == "password"`.
    pub password: Option<String>,
    pub allow_download: Option<bool>,
    pub strip_gps: Option<bool>,
    pub show_exif: Option<bool>,
    pub recursive: Option<bool>,
    /// `taken_desc` | `taken_asc` | `name_asc` | `modified_desc`
    pub sort_order: Option<String>,
    pub enabled: Option<bool>,
}

/// Request body for `PATCH /api/galleries/{id}`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PatchGalleryBody {
    pub slug: Option<String>,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub description: Option<String>,
    pub root_path: Option<String>,
    /// Empty string clears `cover_path`.
    pub cover_path: Option<String>,
    pub default_view: Option<String>,
    pub theme: Option<String>,
    pub visibility: Option<String>,
    /// New password (invalidates previously issued guest tokens).
    pub password: Option<String>,
    pub allow_download: Option<bool>,
    pub strip_gps: Option<bool>,
    pub show_exif: Option<bool>,
    pub recursive: Option<bool>,
    pub sort_order: Option<String>,
    pub enabled: Option<bool>,
}

/// Request body for `PATCH /api/galleries/{id}/photo-meta`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PatchPhotoMetaBody {
    /// Gallery-relative path of the photo.
    pub rel: String,
    pub user_title: Option<String>,
    pub user_caption: Option<String>,
    pub location_label: Option<String>,
    pub hidden: Option<bool>,
    pub featured: Option<bool>,
    /// When true, sets this photo as the gallery's cover (`cover_path = rel`).
    pub set_as_cover: Option<bool>,
}

/// Progress snapshot for `POST/GET /api/galleries/{id}/warmup`.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct WarmupStatus {
    pub running: bool,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
}

// ================================================================
// Phase 2 & Phase 3 AI DTOs (`/api/admin/ai/*`, `/api/galleries/{id}/ai/*`, `/api/g/{slug}/search|similar`)
// ================================================================

/// Masked AI runtime settings view returned by `GET/PUT /api/admin/ai/settings`.
/// Never contains raw API keys.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiSettingsView {
    /// `gemini` (default) | `openai_compatible`
    pub vision_provider: String,
    pub has_gemini_api_key: bool,
    pub gemini_key_hint: Option<String>,
    /// `db` | `env` | `none`
    pub gemini_key_source: String,
    pub gemini_base_url: String,
    pub vision_model: String,
    /// `editorial` | `diary` | `concise`
    pub vision_style: String,
    pub vision_custom_prompt: String,
    /// `gemini` (default)
    pub embed_provider: String,
    pub embed_model: String,
    pub embed_dim: u32,
    pub openai_base_url: String,
    pub has_openai_api_key: bool,
    pub openai_key_hint: Option<String>,
    /// `db` | `env` | `none`
    pub openai_key_source: String,
    pub openai_vision_model: String,
    pub vision_configured: bool,
    pub embedding_configured: bool,
}

/// Request body for `PUT /api/admin/ai/settings`.
/// Empty `gemini_api_key` / `openai_api_key` strings never overwrite stored keys;
/// use `clear_gemini_api_key: true` / `clear_openai_api_key: true` to clear explicitly.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct AiSettingsPatch {
    pub vision_provider: Option<String>,
    pub gemini_api_key: Option<String>,
    pub clear_gemini_api_key: Option<bool>,
    pub gemini_base_url: Option<String>,
    pub vision_model: Option<String>,
    pub vision_style: Option<String>,
    pub vision_custom_prompt: Option<String>,
    pub embed_provider: Option<String>,
    pub embed_model: Option<String>,
    pub embed_dim: Option<u32>,
    pub openai_base_url: Option<String>,
    pub openai_api_key: Option<String>,
    pub clear_openai_api_key: Option<bool>,
    pub openai_vision_model: Option<String>,
}

/// Connectivity test outcome for Vision in `POST /api/admin/ai/test`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiVisionTestResult {
    pub ok: bool,
    pub provider: String,
    pub model: String,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Connectivity test outcome for Embedding in `POST /api/admin/ai/test`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiEmbedTestResult {
    pub ok: bool,
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dim: Option<usize>,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Response body for `POST /api/admin/ai/test`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiTestResp {
    pub vision: AiVisionTestResult,
    pub embedding: AiEmbedTestResult,
}

/// Request body for `POST /api/galleries/{id}/ai/caption`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AiCaptionBody {
    pub rel: String,
    /// `editorial` | `diary` | `concise` (defaults to configured `vision_style`).
    pub style: Option<String>,
    /// Defaults to `true` for single-photo generation; set `false` to skip if `ai_caption` already exists.
    pub force: Option<bool>,
}

/// Request body for `POST /api/galleries/{id}/ai/caption-batch`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct AiCaptionBatchBody {
    /// `editorial` | `diary` | `concise` (defaults to configured `vision_style`).
    pub style: Option<String>,
    /// When `false` (default), skips photos that already have an `ai_caption`.
    #[serde(default)]
    pub overwrite_existing: bool,
}

/// Request body for `POST /api/galleries/{id}/ai/embed-batch`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct AiEmbedBatchBody {
    /// When `false` (default), skips photos whose embedding already matches model, dim, and source_sig.
    #[serde(default)]
    pub force: bool,
}

/// Configured status flags returned in `GET /api/galleries/{id}/ai/jobs`.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct AiConfiguredFlags {
    pub vision: bool,
    pub embedding: bool,
}

/// Progress snapshot for an asynchronous gallery AI batch job (caption or embed).
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct AiJobStatus {
    pub running: bool,
    pub total: usize,
    pub done: usize,
    pub skipped: usize,
    pub failed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Response body for `GET /api/galleries/{id}/ai/jobs`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GalleryAiJobsResp {
    pub total_photos: usize,
    pub captioned_count: usize,
    pub embedded_count: usize,
    pub ai_configured: AiConfiguredFlags,
    pub caption_job: AiJobStatus,
    pub embed_job: AiJobStatus,
}

/// Single search hit returned by `GET /api/g/{slug}/search`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GallerySearchHit {
    pub score: f32,
    /// `semantic` | `keyword` | `hybrid`
    pub match_kind: String,
    pub item: PublicPhotoItem,
}

/// Response body for `GET /api/g/{slug}/search`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GallerySearchResp {
    pub query: String,
    /// `hybrid` | `semantic` | `keyword`
    pub mode_used: String,
    pub semantic_available: bool,
    pub embedded_count: usize,
    pub total_photos: usize,
    pub hits: Vec<GallerySearchHit>,
}

/// Single visual-similarity hit returned by `GET /api/g/{slug}/similar`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GallerySimilarHit {
    pub score: f32,
    pub item: PublicPhotoItem,
}

/// Response body for `GET /api/g/{slug}/similar`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GallerySimilarResp {
    pub rel: String,
    /// `embedding` | `color_fallback`
    pub method: String,
    pub hits: Vec<GallerySimilarHit>,
}
