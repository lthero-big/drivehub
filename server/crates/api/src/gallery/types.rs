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
    pub include_videos: i64,
    pub include_audio: i64,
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
    pub duration_secs: Option<f64>,
    pub media_probe_sig: Option<String>,
    pub has_cover: Option<i64>,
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
    pub include_videos: bool,
    pub include_audio: bool,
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
    /// `image` | `video` | `audio`
    pub media_kind: String,
    pub mime_type: String,
    pub size: u64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_secs: Option<f64>,
    pub playable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_cover: Option<bool>,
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
    pub play_url: Option<String>,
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
    pub include_videos: bool,
    pub include_audio: bool,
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
    pub include_videos: bool,
    pub include_audio: bool,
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
    /// Include video files in this gallery (default `false`).
    pub include_videos: Option<bool>,
    /// Include audio files in this gallery (default `false`).
    pub include_audio: Option<bool>,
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
    pub include_videos: Option<bool>,
    pub include_audio: Option<bool>,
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

/// Per-provider masked channel configuration returned inside `AiSettingsView`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiProviderConfigView {
    pub id: String,
    pub display_name: String,
    /// `gemini` | `anthropic` | `ollama` | `openai_compatible`
    pub protocol: String,
    pub default_base_url: String,
    pub base_url: String,
    pub has_api_key: bool,
    pub key_hint: Option<String>,
    /// `db` | `env` | `none`
    pub key_source: String,
    pub requires_api_key: bool,
    pub supports_vision: bool,
    pub supports_embedding: bool,
    pub default_vision_model: String,
    pub default_embed_model: String,
}

/// Patch payload for a single provider inside `AiSettingsPatch.providers`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct AiProviderPatch {
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub clear_api_key: Option<bool>,
}

/// Daily/monthly spend cap & circuit-breaker settings.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiBudgetConfig {
    pub daily_limit_usd: Option<f64>,
    pub monthly_limit_usd: Option<f64>,
    /// Warning threshold percentage (1–100, default 80).
    pub alert_threshold_pct: u32,
    /// Stop incurring paid AI calls when limit is reached (default true).
    pub hard_stop: bool,
}

impl Default for AiBudgetConfig {
    fn default() -> Self {
        Self {
            daily_limit_usd: None,
            monthly_limit_usd: None,
            alert_threshold_pct: 80,
            hard_stop: true,
        }
    }
}

/// Patch payload for budget controls inside `AiSettingsPatch`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct AiBudgetPatch {
    /// Set to `0` or negative (or `clear_daily_limit: true`) to remove the daily limit.
    pub daily_limit_usd: Option<f64>,
    pub clear_daily_limit: Option<bool>,
    /// Set to `0` or negative (or `clear_monthly_limit: true`) to remove the monthly limit.
    pub monthly_limit_usd: Option<f64>,
    pub clear_monthly_limit: Option<bool>,
    pub alert_threshold_pct: Option<u32>,
    pub hard_stop: Option<bool>,
}

/// Per-1M token USD pricing override supplied in `AiSettingsPatch`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiModelPriceOverride {
    pub input_per_1m_usd: f64,
    pub output_per_1m_usd: f64,
}

/// Effective pricing row returned inside `AiSettingsView`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiModelPriceEntry {
    pub model: String,
    pub provider: String,
    pub input_per_1m_usd: f64,
    pub output_per_1m_usd: f64,
    pub is_override: bool,
}

/// Film AI & music composition settings (RHEA-987).
/// Model names and per-call music pricing are runtime-configurable, never hardcoded.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AiFilmConfig {
    /// Optional provider override for film director/vision/copy/template (defaults to active `vision_provider`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Optional model override for film director/vision/copy/template (defaults to active `vision_model`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Gemini thinkingLevel for director/arrangement (`none` | `low` | `medium` | `high`, default `low`).
    pub director_thinking_level: String,
    /// Gemini thinkingLevel for vision box detection (`none` | `low` | `medium` | `high`, default `low`).
    pub vision_thinking_level: String,
    /// Gemini thinkingLevel for copywriting (`none` | `low` | `medium` | `high`, default `medium`).
    pub copy_thinking_level: String,
    /// Provider for AI music composition (default `gemini`).
    pub music_provider: String,
    /// Model for AI music composition (default `lyria-4`).
    pub music_model: String,
    /// `Api-Revision` header for `/v1beta/interactions` (default `2026-05-20`).
    pub music_api_revision: String,
    /// Per-call USD price for AI music composition (default `0.10`).
    pub music_price_per_call_usd: f64,
    /// Whether film text/vision AI has a usable configured provider + credentials.
    pub configured: bool,
    /// Whether AI music composition has a usable configured provider + credentials.
    pub music_configured: bool,
}

impl Default for AiFilmConfig {
    fn default() -> Self {
        Self {
            provider: None,
            model: None,
            director_thinking_level: "low".into(),
            vision_thinking_level: "low".into(),
            copy_thinking_level: "medium".into(),
            music_provider: "gemini".into(),
            music_model: "lyria-4".into(),
            music_api_revision: "2026-05-20".into(),
            music_price_per_call_usd: 0.10,
            configured: false,
            music_configured: false,
        }
    }
}

/// Patch payload for `AiSettingsPatch.film`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct AiFilmPatch {
    /// Empty string clears override and inherits `vision_provider`.
    pub provider: Option<String>,
    /// Empty string clears override and inherits `vision_model`.
    pub model: Option<String>,
    pub director_thinking_level: Option<String>,
    pub vision_thinking_level: Option<String>,
    pub copy_thinking_level: Option<String>,
    pub music_provider: Option<String>,
    pub music_model: Option<String>,
    pub music_api_revision: Option<String>,
    pub music_price_per_call_usd: Option<f64>,
}

/// Masked AI runtime settings view returned by `GET/PUT /api/admin/ai/settings`.
/// Never contains raw API keys.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiSettingsView {
    /// Active vision provider id (`gemini`, `openai`, `anthropic`, `deepseek`, `qwen`, `siliconflow`, `openrouter`, `ollama`, `openai_compatible`).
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
    /// Active embedding provider id (`gemini`, `openai`, `deepseek`, `qwen`, `siliconflow`, `openrouter`, `ollama`, `openai_compatible`).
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
    /// Per-provider masked channel pool & metadata.
    pub providers: Vec<AiProviderConfigView>,
    /// Budget & hard-stop configuration.
    pub budget: AiBudgetConfig,
    /// Built-in & overridden model reference pricing (USD per 1M tokens).
    pub model_prices: Vec<AiModelPriceEntry>,
    /// Number of stored `photo_embeddings` rows whose `(model, dim)` no longer matches current config.
    pub stale_embedding_count: usize,
    /// One-click film AI & music composition settings.
    pub film: AiFilmConfig,
}

/// Request body for `PUT /api/admin/ai/settings`.
/// Empty API key strings never overwrite stored keys; use `clear_*` flags to clear explicitly.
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
    /// Per-provider base URL / key updates keyed by provider id.
    pub providers: Option<std::collections::HashMap<String, AiProviderPatch>>,
    /// Budget & hard-stop configuration update.
    pub budget: Option<AiBudgetPatch>,
    /// Custom per-1M token USD pricing overrides keyed by model id.
    pub model_price_overrides: Option<std::collections::HashMap<String, AiModelPriceOverride>>,
    /// When true, clears all custom pricing overrides and restores built-in reference prices.
    pub reset_model_price_overrides: Option<bool>,
    /// One-click film AI & music composition settings update.
    pub film: Option<AiFilmPatch>,
}

/// Request body for `POST /api/admin/ai/models`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AiModelsReq {
    pub provider: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    /// `vision` | `embedding` | `all` (default `all`)
    pub capability: Option<String>,
    #[serde(default)]
    pub force_refresh: bool,
}

/// Normalized model option returned by `POST /api/admin/ai/models`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiModelItem {
    pub id: String,
    pub display_name: String,
    pub capability_hints: Vec<String>,
    pub recommended: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

/// Response body for `POST /api/admin/ai/models`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiModelsResp {
    pub provider: String,
    /// `upstream` | `cache` | `fallback`
    pub source: String,
    pub fetched_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub models: Vec<AiModelItem>,
}

/// Live budget progress snapshot returned by usage & estimate endpoints.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiBudgetStatus {
    pub daily_limit_usd: Option<f64>,
    pub monthly_limit_usd: Option<f64>,
    pub alert_threshold_pct: u32,
    pub hard_stop: bool,
    pub daily_spent_usd: f64,
    pub monthly_spent_usd: f64,
    pub daily_used_pct: Option<f64>,
    pub monthly_used_pct: Option<f64>,
    pub daily_remaining_usd: Option<f64>,
    pub monthly_remaining_usd: Option<f64>,
    pub warning: bool,
    pub blocked: bool,
}

/// Aggregated headline metrics for `GET /api/admin/ai/usage`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiUsageSummary {
    pub total_requests: u64,
    pub ok_requests: u64,
    pub error_requests: u64,
    pub blocked_requests: u64,
    pub success_rate: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub image_count: u64,
    pub avg_latency_ms: u64,
    pub estimated_cost_usd: f64,
}

/// Single day point in `AiUsageResp.daily`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiUsageDailyPoint {
    pub day: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub image_count: u64,
    pub estimated_cost_usd: f64,
}

/// Per-model usage breakdown in `AiUsageResp.by_model`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiUsageByModel {
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub ok_requests: u64,
    pub error_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub image_count: u64,
    pub estimated_cost_usd: f64,
}

/// Per-gallery usage breakdown in `AiUsageResp.by_gallery`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiUsageByGallery {
    pub gallery_id: i64,
    pub gallery_title: String,
    pub requests: u64,
    pub failed_requests: u64,
    pub total_tokens: u64,
    pub image_count: u64,
    pub estimated_cost_usd: f64,
}

/// Response body for `GET /api/admin/ai/usage`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiUsageResp {
    pub range: String,
    pub summary: AiUsageSummary,
    pub budget: AiBudgetStatus,
    pub daily: Vec<AiUsageDailyPoint>,
    pub by_model: Vec<AiUsageByModel>,
    pub by_gallery: Vec<AiUsageByGallery>,
}

/// Single invocation log row returned by `GET /api/admin/ai/logs`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiUsageLogItem {
    pub id: i64,
    pub ts: i64,
    pub provider: String,
    pub model: String,
    pub task_type: String,
    pub gallery_id: Option<i64>,
    pub gallery_title: Option<String>,
    pub photo_rel: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub image_count: u32,
    pub latency_ms: u64,
    pub estimated_cost_usd: f64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_msg: Option<String>,
}

/// Response body for `GET /api/admin/ai/logs`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiLogsResp {
    pub total: u64,
    pub items: Vec<AiUsageLogItem>,
}

/// Request body for `POST /api/admin/ai/logs/retry`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct AiRetryLogsReq {
    pub log_ids: Vec<i64>,
}

/// Per-item retry result inside `AiRetryLogsResp`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiRetryLogItemResult {
    pub log_id: i64,
    pub ok: bool,
    pub task_type: String,
    pub gallery_id: Option<i64>,
    pub photo_rel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Response body for `POST /api/admin/ai/logs/retry`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiRetryLogsResp {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub results: Vec<AiRetryLogItemResult>,
}

/// Response body for `GET /api/galleries/{id}/ai/estimate`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AiEstimateResp {
    /// `caption` | `embed`
    pub task: String,
    pub provider: String,
    pub model: String,
    pub total_photos: usize,
    pub pending_photos: usize,
    pub estimated_input_tokens: u64,
    pub estimated_output_tokens: u64,
    pub estimated_total_tokens: u64,
    pub estimated_cost_usd: f64,
    pub budget: AiBudgetStatus,
    pub would_exceed_budget: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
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
    pub stale_embedding_count: usize,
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
