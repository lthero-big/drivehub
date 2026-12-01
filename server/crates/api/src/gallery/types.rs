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
