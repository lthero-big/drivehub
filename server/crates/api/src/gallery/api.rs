//! HTTP handlers for anonymous public galleries (`/api/g/*`), admin management (`/api/galleries/*`),
//! and AI settings / caption / embedding / search / similarity endpoints.
use crate::audit::AuditEvent;
use crate::auth::{hash_password, now, verify_password, Principal, CH_AI, CH_GALLERY};
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::fs_api::{counts_as_download, parse_range, serve_entry};
use crate::gallery::ai::{
    self, build_photo_embed_text, load_gallery_embedding_paths, load_gallery_embedding_sigs,
    load_gallery_embeddings, parse_ai_tags, source_sig, ResolvedAiConfig, ALLOWED_VISION_STYLES,
};
use crate::gallery::ai_usage::{
    compute_budget_status, count_gallery_stale_embeddings, count_stale_embeddings,
    estimate_batch_cost, query_usage_logs, query_usage_report,
};
use crate::gallery::media::{
    classify_media, format_year_month, gallery_media_mime, is_browser_playable, is_supported_image,
    media_probe_sig, thumb_version_tag, MediaKind, ThumbSize,
};
use crate::gallery::playback::{GuardedPlayStream, MediaProbeJob};
use crate::gallery::types::*;
use crate::gallery::{
    can_manage_gallery, encode_rel_url, issue_guest_token, normalize_real_path,
    scan_gallery_entries, validate_rel_path, validate_slug, verify_guest_token,
    ALLOWED_SORT_ORDERS, ALLOWED_THEMES, ALLOWED_VIEWS, ALLOWED_VISIBILITIES, GALLERY_TOKEN_HEADER,
    GALLERY_TOKEN_TTL,
};
use crate::video_cover::{VideoCoverEngine, DEFAULT_COVER_MAX_EDGE};
use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use drivehub_core::acl::{self, EDIT, READ};
use drivehub_storage::{ByteRange, Entry};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use utoipa::IntoParams;

// ---------------------------------------------------------------- query params

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct PublicGalleryQuery {
    /// Guest access token (for `password` visibility galleries).
    pub t: Option<String>,
    /// When true and caller has `can_edit`, includes hidden photos in the response.
    pub include_hidden: Option<bool>,
}

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct ThumbQuery {
    /// `sm` (480px, default) | `lg` (1440px)
    pub size: Option<String>,
    /// Guest access token (for `password` visibility galleries).
    pub t: Option<String>,
    /// Optional content version fingerprint enabling immutable caching on public galleries.
    pub v: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct OriginalQuery {
    /// Guest access token (for `password` visibility galleries).
    pub t: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct PlayQuery {
    /// Guest access token (for `password` visibility galleries, usable in `<video>` / `<audio>` src URLs).
    pub t: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct PublicSearchQuery {
    /// Natural-language or keyword search query.
    pub q: Option<String>,
    /// `hybrid` (default) | `semantic` | `keyword`
    pub mode: Option<String>,
    /// Maximum hits to return (default 30, range 1–100).
    pub limit: Option<usize>,
    /// Guest access token (for `password` visibility galleries).
    pub t: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct PublicSimilarQuery {
    /// Target photo relative path within the gallery.
    pub rel: String,
    /// Maximum similar photos to return (default 12, range 1–60).
    pub limit: Option<usize>,
    /// Guest access token (for `password` visibility galleries).
    pub t: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct AdminAiUsageQuery {
    /// `today` | `7d` | `30d` (default) | `all`
    pub range: Option<String>,
    /// `all` | `caption` | `embed` | `embed_image` | `embed_text` | `test`
    pub task_type: Option<String>,
    pub model: Option<String>,
    pub gallery_id: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct AdminAiLogsQuery {
    /// Maximum rows to return (default 50, max 200).
    pub limit: Option<usize>,
    /// `all` | `ok` | `error` | `budget_blocked`
    pub status: Option<String>,
    pub gallery_id: Option<i64>,
    pub task_type: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams, Default)]
pub struct GalleryAiEstimateQuery {
    /// `caption` | `embed`
    pub task: Option<String>,
    #[serde(default)]
    pub overwrite: Option<bool>,
    #[serde(default)]
    pub force: Option<bool>,
}

// ---------------------------------------------------------------- helpers

fn extract_guest_token(headers: &HeaderMap, query_t: Option<&str>) -> Option<String> {
    query_t
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| {
            headers
                .get(GALLERY_TOKEN_HEADER)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(inm) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let trimmed = inm.trim();
    if trimmed == "*" {
        return true;
    }
    trimmed.split(',').any(|part| {
        let p = part.trim();
        let p = p.strip_prefix("W/").unwrap_or(p);
        p == etag
    })
}

async fn load_gallery_by_id(st: &AppState, id: i64) -> ApiResult<GalleryRow> {
    sqlx::query_as("SELECT * FROM galleries WHERE id = ?")
        .bind(id)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| ApiError::not_found("gallery not found"))
}

async fn load_gallery_by_slug(st: &AppState, slug: &str) -> ApiResult<Option<GalleryRow>> {
    Ok(sqlx::query_as("SELECT * FROM galleries WHERE slug = ?")
        .bind(slug)
        .fetch_optional(&st.db)
        .await?)
}

async fn load_meta_map(st: &AppState, root_path: &str) -> ApiResult<HashMap<String, PhotoMetaRow>> {
    let root_trim = root_path.trim_end_matches('/');
    let prefix = format!("{root_trim}/");
    let n = prefix.chars().count() as i64;
    let rows: Vec<PhotoMetaRow> =
        sqlx::query_as("SELECT * FROM photo_meta WHERE substr(path, 1, ?) = ?")
            .bind(n)
            .bind(&prefix)
            .fetch_all(&st.db)
            .await?;
    Ok(rows.into_iter().map(|r| (r.path.clone(), r)).collect())
}

fn clean_opt_text(v: Option<String>) -> Option<String> {
    v.and_then(|s| {
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_string())
    })
}

fn validate_enum<'a>(val: &'a str, allowed: &[&str], field: &str) -> ApiResult<&'a str> {
    if allowed.contains(&val) {
        Ok(val)
    } else {
        Err(ApiError::bad(format!(
            "{field} must be one of {}",
            allowed.join("|")
        )))
    }
}

fn build_photo_urls(
    slug: &str,
    rel: &str,
    kind: MediaKind,
    version_tag: Option<&str>,
    allow_download: bool,
    guest_token: Option<&str>,
) -> (String, String, Option<String>, Option<String>) {
    let enc = encode_rel_url(rel);
    let v_amp = version_tag.map(|v| format!("&v={v}")).unwrap_or_default();
    let t_amp = guest_token
        .map(|t| format!("&t={}", crate::fs_api::pct(t)))
        .unwrap_or_default();
    let t_q = guest_token
        .map(|t| format!("?t={}", crate::fs_api::pct(t)))
        .unwrap_or_default();
    let sm = format!("/api/g/{slug}/thumb/{enc}?size=sm{v_amp}{t_amp}");
    let lg = format!("/api/g/{slug}/thumb/{enc}?size=lg{v_amp}{t_amp}");
    let play = match kind {
        MediaKind::Image => None,
        MediaKind::Video | MediaKind::Audio => Some(format!("/api/g/{slug}/play/{enc}{t_q}")),
    };
    let orig = allow_download.then(|| format!("/api/g/{slug}/original/{enc}{t_q}"));
    (sm, lg, play, orig)
}

fn build_public_item(
    g: &GalleryRow,
    rel: &str,
    entry: &Entry,
    meta: Option<&PhotoMetaRow>,
    has_embedding: bool,
    guest_token: Option<&str>,
) -> PublicPhotoItem {
    let kind = classify_media(&entry.name).unwrap_or(MediaKind::Image);
    let taken_at = meta.and_then(|m| m.taken_at);
    let modified_unix = entry
        .modified_unix
        .or_else(|| meta.and_then(|m| m.modified_unix));

    let chapter = match rel.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
        _ => taken_at
            .or(modified_unix)
            .map(format_year_month)
            .unwrap_or_else(|| "Other".into()),
    };

    let user_title = meta
        .and_then(|m| m.user_title.clone())
        .filter(|s| !s.is_empty());
    let user_caption = meta
        .and_then(|m| m.user_caption.clone())
        .filter(|s| !s.is_empty());
    let (ai_title, ai_caption, ai_tags, item_has_embedding) = if kind == MediaKind::Image {
        (
            meta.and_then(|m| m.ai_title.clone())
                .filter(|s| !s.is_empty()),
            meta.and_then(|m| m.ai_caption.clone())
                .filter(|s| !s.is_empty()),
            parse_ai_tags(meta.and_then(|m| m.ai_tags.as_deref())),
            has_embedding,
        )
    } else {
        (None, None, Vec::new(), false)
    };

    let title = user_title.clone().or_else(|| ai_title.clone());
    let caption = user_caption.clone().or_else(|| ai_caption.clone());
    let caption_source = if user_title.is_some() || user_caption.is_some() {
        "user".to_string()
    } else if ai_title.is_some() || ai_caption.is_some() {
        "ai".to_string()
    } else {
        "none".to_string()
    };

    let exif = if kind == MediaKind::Image && g.show_exif != 0 {
        meta.and_then(|m| {
            let (gps_lat, gps_lon) = if g.strip_gps != 0 {
                (None, None)
            } else {
                (m.gps_lat, m.gps_lon)
            };
            let has_any = m.camera_make.is_some()
                || m.camera_model.is_some()
                || m.lens_model.is_some()
                || m.focal_length.is_some()
                || m.aperture.is_some()
                || m.shutter_speed.is_some()
                || m.iso.is_some()
                || gps_lat.is_some()
                || gps_lon.is_some();
            has_any.then(|| PublicExif {
                camera_make: m.camera_make.clone(),
                camera_model: m.camera_model.clone(),
                lens_model: m.lens_model.clone(),
                focal_length: m.focal_length.clone(),
                aperture: m.aperture.clone(),
                shutter_speed: m.shutter_speed.clone(),
                iso: m.iso,
                gps_lat,
                gps_lon,
            })
        })
    } else {
        None
    };

    let version_tag = thumb_version_tag(entry.size, modified_unix);
    let (thumb_sm_url, thumb_lg_url, play_url, original_url) = build_photo_urls(
        &g.slug,
        rel,
        kind,
        version_tag.as_deref(),
        g.allow_download != 0,
        guest_token,
    );
    let playable = match kind {
        MediaKind::Image => false,
        MediaKind::Video | MediaKind::Audio => is_browser_playable(&entry.name),
    };
    let duration_secs = match kind {
        MediaKind::Image => None,
        MediaKind::Video | MediaKind::Audio => meta.and_then(|m| m.duration_secs),
    };
    let has_cover = match kind {
        MediaKind::Image => Some(true),
        MediaKind::Video | MediaKind::Audio => meta.and_then(|m| m.has_cover).map(|v| v != 0),
    };

    PublicPhotoItem {
        rel: rel.to_string(),
        chapter,
        name: entry.name.clone(),
        media_kind: kind.as_str().to_string(),
        mime_type: gallery_media_mime(&entry.name, kind).to_string(),
        size: entry.size,
        width: meta.and_then(|m| m.width),
        height: meta.and_then(|m| m.height),
        duration_secs,
        playable,
        has_cover,
        dominant_color: meta.and_then(|m| m.dominant_color.clone()),
        taken_at,
        modified_unix,
        title,
        caption,
        caption_source,
        user_title,
        user_caption,
        ai_title,
        ai_caption,
        ai_tags,
        has_embedding: item_has_embedding,
        location_label: meta
            .and_then(|m| m.location_label.clone())
            .filter(|s| !s.is_empty()),
        featured: meta.is_some_and(|m| m.featured != 0),
        hidden: meta.is_some_and(|m| m.hidden != 0),
        exif,
        thumb_sm_url,
        thumb_lg_url,
        play_url,
        original_url,
    }
}

fn sort_items(items: &mut [PublicPhotoItem], sort_order: &str) {
    items.sort_by(|a, b| match sort_order {
        "taken_asc" => a
            .taken_at
            .or(a.modified_unix)
            .cmp(&b.taken_at.or(b.modified_unix))
            .then_with(|| a.rel.cmp(&b.rel)),
        "name_asc" => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.rel.cmp(&b.rel)),
        "modified_desc" => b
            .modified_unix
            .cmp(&a.modified_unix)
            .then_with(|| a.rel.cmp(&b.rel)),
        _ => b
            .taken_at
            .or(b.modified_unix)
            .cmp(&a.taken_at.or(a.modified_unix))
            .then_with(|| a.rel.cmp(&b.rel)),
    });
}

fn pick_cover_url(
    g: &GalleryRow,
    items: &[PublicPhotoItem],
    hide_for_password: bool,
) -> Option<String> {
    if hide_for_password && g.visibility == "password" {
        return None;
    }
    let chosen = g
        .cover_path
        .as_deref()
        .and_then(|cp| items.iter().find(|it| it.rel == cp && !it.hidden))
        .or_else(|| {
            items
                .iter()
                .find(|it| !it.hidden && it.featured && it.media_kind == "image")
        })
        .or_else(|| {
            items
                .iter()
                .find(|it| !it.hidden && it.featured && it.has_cover != Some(false))
        })
        .or_else(|| {
            items
                .iter()
                .find(|it| !it.hidden && it.media_kind == "image")
        })
        .or_else(|| {
            items
                .iter()
                .find(|it| !it.hidden && it.media_kind == "video")
        })
        .or_else(|| {
            items
                .iter()
                .find(|it| !it.hidden && it.has_cover != Some(false))
        });
    chosen.map(|it| it.thumb_sm_url.clone())
}

async fn collect_items_for_gallery(
    st: &AppState,
    g: &GalleryRow,
    include_hidden: bool,
    embed_paths: Option<&HashSet<String>>,
    guest_token: Option<&str>,
    schedule_probe: bool,
) -> ApiResult<Vec<PublicPhotoItem>> {
    let entries = scan_gallery_entries(st, g).await?;
    let meta_map = load_meta_map(st, &g.root_path).await?;
    let root_trim = g.root_path.trim_end_matches('/');
    let mut items = Vec::with_capacity(entries.len());
    let mut probe_jobs = Vec::new();
    let mount_info = if schedule_probe && (g.include_videos != 0 || g.include_audio != 0) {
        st.vfs
            .resolve_in(g.root_path.trim_start_matches('/'), false)
            .ok()
    } else {
        None
    };

    for (rel, entry) in entries.iter() {
        let real = format!("{root_trim}/{rel}");
        let meta = meta_map.get(&real);
        if !include_hidden && meta.is_some_and(|m| m.hidden != 0) {
            continue;
        }
        let kind = classify_media(&entry.name).unwrap_or(MediaKind::Image);
        if let Some((mount, base_rel)) = &mount_info {
            if matches!(kind, MediaKind::Video | MediaKind::Audio) {
                let expected_sig = media_probe_sig(entry.size, entry.modified_unix);
                let already_probed = meta
                    .and_then(|m| m.media_probe_sig.as_deref())
                    .is_some_and(|s| s == expected_sig);
                if !already_probed {
                    let driver_rel = if base_rel.is_empty() {
                        rel.clone()
                    } else {
                        format!("{base_rel}/{rel}")
                    };
                    probe_jobs.push(MediaProbeJob {
                        real_path: real.clone(),
                        mount_name: mount.cfg.name.clone(),
                        driver_rel,
                        entry: entry.clone(),
                        is_video: kind == MediaKind::Video,
                        sig: expected_sig,
                    });
                }
            }
        }
        let has_embedding =
            kind == MediaKind::Image && embed_paths.is_some_and(|set| set.contains(&real));
        items.push(build_public_item(
            g,
            rel,
            entry,
            meta,
            has_embedding,
            guest_token,
        ));
    }
    if let Some((mount, _)) = &mount_info {
        if !probe_jobs.is_empty() {
            st.gallery.prober.enqueue_many(st, mount, probe_jobs);
        }
    }
    sort_items(&mut items, &g.sort_order);
    Ok(items)
}

async fn to_admin_gallery(st: &AppState, g: &GalleryRow) -> AdminGallery {
    let items = collect_items_for_gallery(st, g, false, None, None, false)
        .await
        .unwrap_or_default();
    let cover_url = pick_cover_url(g, &items, false);
    AdminGallery {
        id: g.id,
        slug: g.slug.clone(),
        title: g.title.clone(),
        subtitle: g.subtitle.clone(),
        description: g.description.clone(),
        root_path: g.root_path.clone(),
        cover_path: g.cover_path.clone(),
        default_view: g.default_view.clone(),
        theme: g.theme.clone(),
        visibility: g.visibility.clone(),
        has_password: g.password_hash.is_some(),
        allow_download: g.allow_download != 0,
        include_videos: g.include_videos != 0,
        include_audio: g.include_audio != 0,
        strip_gps: g.strip_gps != 0,
        show_exif: g.show_exif != 0,
        recursive: g.recursive != 0,
        sort_order: g.sort_order.clone(),
        enabled: g.enabled != 0,
        owner_id: g.owner_id,
        photo_count: items.len(),
        cover_url,
        created_at: g.created_at,
        updated_at: g.updated_at,
    }
}

enum PublicAccess {
    Allowed {
        gallery: Box<GalleryRow>,
        can_edit: bool,
        guest_token: Option<String>,
    },
    Denied(Box<Response>),
}

struct ResolvedPhoto {
    real_path: String,
    mount: std::sync::Arc<crate::vfs::Mount>,
    driver_rel: String,
    entry: Entry,
    kind: MediaKind,
    is_hidden: bool,
}

/// Checks anonymous/guest/admin access to a gallery.
async fn resolve_public_access(
    st: &AppState,
    p: &Principal,
    slug: &str,
    headers: &HeaderMap,
    query_t: Option<&str>,
) -> PublicAccess {
    let g = match load_gallery_by_slug(st, slug).await {
        Ok(Some(g)) => g,
        Ok(None) => {
            return PublicAccess::Denied(Box::new(
                ApiError::not_found("gallery not found").into_response(),
            ))
        }
        Err(e) => return PublicAccess::Denied(Box::new(e.into_response())),
    };
    let can_edit = can_manage_gallery(st, p, &g);
    if g.enabled == 0 && !can_edit {
        return PublicAccess::Denied(Box::new(
            ApiError::not_found("gallery not found").into_response(),
        ));
    }
    if g.visibility == "private" && !can_edit {
        return PublicAccess::Denied(Box::new(
            ApiError::not_found("gallery not found").into_response(),
        ));
    }
    let mut verified_tok = None;
    if g.visibility == "password" && !can_edit {
        let tok = extract_guest_token(headers, query_t);
        let ok = tok
            .as_deref()
            .is_some_and(|t| verify_guest_token(st, &g, t));
        if !ok {
            let body = UnlockNeeded {
                need_password: true,
                slug: g.slug,
                title: g.title,
                subtitle: g.subtitle,
                theme: g.theme,
            };
            return PublicAccess::Denied(Box::new(
                (StatusCode::UNAUTHORIZED, Json(body)).into_response(),
            ));
        }
        verified_tok = tok;
    }
    PublicAccess::Allowed {
        gallery: Box::new(g),
        can_edit,
        guest_token: verified_tok,
    }
}

/// Resolves a gallery-relative media path into `ResolvedPhoto`.
/// Enforces anti-traversal, `recursive`, enabled media toggles (`include_videos`/`include_audio`),
/// and `hidden` visibility.
async fn resolve_gallery_photo(
    st: &AppState,
    g: &GalleryRow,
    rel: &str,
    can_edit: bool,
) -> ApiResult<ResolvedPhoto> {
    let clean_rel = validate_rel_path(rel)?;
    if g.recursive == 0 && clean_rel.contains('/') {
        return Err(ApiError::not_found("media not found"));
    }
    let name = clean_rel.rsplit('/').next().unwrap_or(&clean_rel);
    let kind = match classify_media(name) {
        Some(MediaKind::Image) => MediaKind::Image,
        Some(MediaKind::Video) if g.include_videos != 0 => MediaKind::Video,
        Some(MediaKind::Audio) if g.include_audio != 0 => MediaKind::Audio,
        Some(MediaKind::Video | MediaKind::Audio) => {
            return Err(ApiError::not_found("media not found"));
        }
        None => return Err(ApiError::bad("unsupported media format")),
    };
    let root_trim = g.root_path.trim_end_matches('/');
    let real = format!("{root_trim}/{clean_rel}");
    // Belt-and-suspenders: verify normalized path stays strictly inside g.root_path.
    let norm_real = normalize_real_path(&real)?;
    if !norm_real.starts_with(&format!("{root_trim}/")) {
        return Err(ApiError::bad("path escapes gallery root"));
    }

    let hidden: Option<i64> = sqlx::query_scalar("SELECT hidden FROM photo_meta WHERE path = ?")
        .bind(&norm_real)
        .fetch_optional(&st.db)
        .await?;
    let is_hidden = hidden.unwrap_or(0) != 0;
    if is_hidden && !can_edit {
        return Err(ApiError::not_found("media not found"));
    }

    let (mount, driver_rel) = st
        .vfs
        .resolve_in(norm_real.trim_start_matches('/'), false)?;
    let entry = mount.driver.stat(&driver_rel).await?;
    if entry.is_dir {
        return Err(ApiError::not_found("media not found"));
    }
    Ok(ResolvedPhoto {
        real_path: norm_real,
        mount,
        driver_rel,
        entry,
        kind,
        is_hidden,
    })
}

fn require_logged_in(p: &Principal) -> ApiResult<i64> {
    if let Some(uid) = p.uid() {
        return Ok(uid);
    }
    if p.is_admin() {
        return Ok(0);
    }
    Err(ApiError(StatusCode::UNAUTHORIZED, "login required".into()))
}

fn require_manage_gallery(st: &AppState, p: &Principal, g: &GalleryRow) -> ApiResult<()> {
    let _ = require_logged_in(p)?;
    if can_manage_gallery(st, p, g) {
        return Ok(());
    }
    Err(ApiError::forbidden("permission denied on gallery"))
}

// ================================================================
// Anonymous Public Gallery API (`/api/g/*`)
// ================================================================

/// Lists all enabled public and password-protected galleries (never exposes private galleries or `root_path`).
#[utoipa::path(
    operation_id = "gallery_public_list",
    get,
    path = "/api/g",
    responses((status = 200, body = Vec<PublicGallerySummary>))
)]
pub async fn public_list(State(st): State<AppState>) -> ApiResult<Json<Vec<PublicGallerySummary>>> {
    let rows: Vec<GalleryRow> = sqlx::query_as(
        "SELECT * FROM galleries WHERE enabled = 1 AND visibility != 'private' ORDER BY updated_at DESC, id DESC",
    )
    .fetch_all(&st.db)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for g in rows {
        let items = collect_items_for_gallery(&st, &g, false, None, None, false)
            .await
            .unwrap_or_default();
        let cover_url = pick_cover_url(&g, &items, true);
        out.push(PublicGallerySummary {
            slug: g.slug,
            title: g.title,
            subtitle: g.subtitle,
            description: g.description,
            default_view: g.default_view,
            theme: g.theme,
            visibility: g.visibility,
            include_videos: g.include_videos != 0,
            include_audio: g.include_audio != 0,
            photo_count: items.len(),
            cover_url,
            updated_at: g.updated_at,
        });
    }
    Ok(Json(out))
}

/// Gets a single public gallery and its visible photo list.
#[utoipa::path(
    operation_id = "gallery_public_get",
    get,
    path = "/api/g/{slug}",
    params(("slug" = String, Path), PublicGalleryQuery),
    responses(
        (status = 200, body = PublicGalleryDetail),
        (status = 401, body = UnlockNeeded),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn public_get(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<PublicGalleryQuery>,
) -> Response {
    let (g, can_edit, guest_tok) =
        match resolve_public_access(&st, &p, &slug, &headers, q.t.as_deref()).await {
            PublicAccess::Allowed {
                gallery,
                can_edit,
                guest_token,
            } => (*gallery, can_edit, guest_token),
            PublicAccess::Denied(r) => return *r,
        };
    let include_hidden = can_edit && q.include_hidden.unwrap_or(false);
    let ai_cfg = match ResolvedAiConfig::load(&st.db, &st.crypto).await {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let embed_paths = match load_gallery_embedding_paths(
        &st.db,
        &g.root_path,
        &ai_cfg.embed_model,
        ai_cfg.embed_dim,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return ApiError::from(e).into_response(),
    };
    let items = match collect_items_for_gallery(
        &st,
        &g,
        include_hidden,
        Some(&embed_paths),
        guest_tok.as_deref(),
        true,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let embedded_count = items
        .iter()
        .filter(|it| !it.hidden && it.media_kind == "image" && it.has_embedding)
        .count();
    let search_capabilities = SearchCapabilities {
        keyword: true,
        semantic: ai_cfg.embedding_configured() && embedded_count > 0,
        embedded_count,
        ai_vision_configured: ai_cfg.vision_configured(),
    };
    let cover_url = pick_cover_url(&g, &items, false);
    let cover_path = if can_edit {
        g.cover_path
    } else {
        g.cover_path
            .filter(|cp| items.iter().any(|it| it.rel == *cp && !it.hidden))
    };
    let detail = PublicGalleryDetail {
        id: can_edit.then_some(g.id),
        slug: g.slug,
        title: g.title,
        subtitle: g.subtitle,
        description: g.description,
        default_view: g.default_view,
        theme: g.theme,
        visibility: g.visibility,
        allow_download: g.allow_download != 0,
        include_videos: g.include_videos != 0,
        include_audio: g.include_audio != 0,
        strip_gps: g.strip_gps != 0,
        show_exif: g.show_exif != 0,
        sort_order: g.sort_order,
        cover_path,
        cover_url,
        can_edit,
        photo_count: items.len(),
        updated_at: g.updated_at,
        search_capabilities,
        items,
    };
    Json(detail).into_response()
}

/// Unlocks a password-protected gallery and returns a 24h HMAC-SHA256 guest token.
#[utoipa::path(
    operation_id = "gallery_public_unlock",
    post,
    path = "/api/g/{slug}/unlock",
    params(("slug" = String, Path)),
    request_body = UnlockBody,
    responses(
        (status = 200, body = UnlockResp),
        (status = 401, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 429, body = ErrorBody)
    )
)]
pub async fn public_unlock(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(slug): Path<String>,
    Json(b): Json<UnlockBody>,
) -> ApiResult<Json<UnlockResp>> {
    let guard_key = format!("g:{slug}");
    if st.share_guard.blocked(&p.ip, &guard_key) {
        st.audit(
            &p,
            CH_GALLERY,
            "gallery_unlock",
            &slug,
            false,
            "rate limited",
        );
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "too many failed attempts, try again later".into(),
        ));
    }
    let Some(g) = load_gallery_by_slug(&st, &slug).await? else {
        st.share_guard.fail(&p.ip, &guard_key);
        st.audit(&p, CH_GALLERY, "gallery_unlock", &slug, false, "not found");
        return Err(ApiError::not_found("gallery not found"));
    };
    if g.enabled == 0 || g.visibility == "private" {
        st.share_guard.fail(&p.ip, &guard_key);
        st.audit(&p, CH_GALLERY, "gallery_unlock", &slug, false, "not found");
        return Err(ApiError::not_found("gallery not found"));
    }
    if g.visibility != "password" {
        return Err(ApiError::bad("gallery does not require a password"));
    }
    let pw_hash = g
        .password_hash
        .as_deref()
        .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "invalid password".into()))?;
    if !verify_password(&b.password, pw_hash) {
        st.share_guard.fail(&p.ip, &guard_key);
        st.audit(
            &p,
            CH_GALLERY,
            "gallery_unlock",
            &g.root_path,
            false,
            &format!("wrong password slug={slug}"),
        );
        return Err(ApiError(StatusCode::UNAUTHORIZED, "wrong password".into()));
    }
    st.share_guard.success(&p.ip, &guard_key);
    st.audit(
        &p,
        CH_GALLERY,
        "gallery_unlock",
        &g.root_path,
        true,
        &format!("slug={slug}"),
    );
    let token = issue_guest_token(&st, &g.slug, pw_hash);
    Ok(Json(UnlockResp {
        token,
        expires_in: GALLERY_TOKEN_TTL,
    }))
}

/// Serves an on-demand cached WebP thumbnail (`sm` 480px or `lg` 1440px) with `ETag` / `304`.
#[utoipa::path(
    operation_id = "gallery_public_thumb",
    get,
    path = "/api/g/{slug}/thumb/{rel}",
    params(("slug" = String, Path), ("rel" = String, Path), ThumbQuery),
    responses(
        (status = 200, description = "image/webp"),
        (status = 304, description = "Not Modified"),
        (status = 401, body = UnlockNeeded),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn public_thumb(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path((slug, rel)): Path<(String, String)>,
    Query(q): Query<ThumbQuery>,
) -> Response {
    let variant = match ThumbSize::parse(q.size.as_deref().unwrap_or("sm")) {
        Some(v) => v,
        None => return ApiError::bad("size must be sm or lg").into_response(),
    };
    let (g, can_edit) = match resolve_public_access(&st, &p, &slug, &headers, q.t.as_deref()).await
    {
        PublicAccess::Allowed {
            gallery, can_edit, ..
        } => (*gallery, can_edit),
        PublicAccess::Denied(r) => return *r,
    };
    let photo = match resolve_gallery_photo(&st, &g, &rel, can_edit).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };

    let has_version = q.v.as_deref().map(str::trim).is_some_and(|s| !s.is_empty());
    let cache_control = if g.enabled != 0 && g.visibility == "public" && !photo.is_hidden {
        if has_version {
            "public, max-age=31536000, immutable"
        } else {
            "public, max-age=86400"
        }
    } else {
        "private, max-age=86400"
    };
    let vary = HeaderValue::from_static("Authorization, x-drivehub-gallery-token");

    match photo.kind {
        MediaKind::Image => {
            let hash = crate::gallery::GalleryEngine::cache_hash(
                &photo.real_path,
                photo.entry.size,
                photo.entry.modified_unix,
                variant,
            );
            let etag = crate::gallery::GalleryEngine::etag_for(&hash);

            if etag_matches(&headers, &etag) && st.gallery.has_cached(&hash).await {
                let resp = Response::builder()
                    .status(StatusCode::NOT_MODIFIED)
                    .header(header::ETAG, etag)
                    .header(header::CACHE_CONTROL, cache_control)
                    .header(header::VARY, vary)
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
                return resp
                    .body(axum::body::Body::empty())
                    .unwrap_or_else(|_| StatusCode::NOT_MODIFIED.into_response());
            }

            match st
                .gallery
                .get_or_create_thumb(
                    &st,
                    &photo.real_path,
                    &photo.mount,
                    &photo.driver_rel,
                    &photo.entry,
                    variant,
                )
                .await
            {
                Ok((bytes, etag)) => Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "image/webp")
                    .header(header::CONTENT_LENGTH, bytes.len())
                    .header(header::ETAG, etag)
                    .header(header::CACHE_CONTROL, cache_control)
                    .header(header::VARY, vary)
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                    .body(axum::body::Body::from(bytes))
                    .unwrap(),
                Err(e) => e.into_response(),
            }
        }
        MediaKind::Video => {
            let max_edge = match variant {
                ThumbSize::Sm => DEFAULT_COVER_MAX_EDGE,
                ThumbSize::Lg => 720,
            };
            let hash = VideoCoverEngine::cache_hash(
                &photo.mount.cfg.name,
                &photo.driver_rel,
                photo.entry.size,
                photo.entry.modified_unix,
                max_edge,
            );
            let etag = VideoCoverEngine::etag_for(&hash);

            if etag_matches(&headers, &etag) && st.video_covers.read_cached(&hash).await.is_some() {
                return Response::builder()
                    .status(StatusCode::NOT_MODIFIED)
                    .header(header::ETAG, etag)
                    .header(header::CACHE_CONTROL, cache_control)
                    .header(header::VARY, vary)
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                    .body(axum::body::Body::empty())
                    .unwrap_or_else(|_| StatusCode::NOT_MODIFIED.into_response());
            }

            match st
                .video_covers
                .get_or_create(photo.mount, &photo.driver_rel, &photo.entry, max_edge)
                .await
            {
                Ok((bytes, etag, source)) => {
                    let mut resp = Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "image/webp")
                        .header(header::CONTENT_LENGTH, bytes.len())
                        .header(header::ETAG, etag)
                        .header(header::CACHE_CONTROL, cache_control)
                        .header(header::VARY, vary)
                        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                        .body(axum::body::Body::from(bytes))
                        .unwrap();
                    resp.headers_mut().insert(
                        HeaderName::from_static("x-drivehub-cover-source"),
                        HeaderValue::from_static(source),
                    );
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
        MediaKind::Audio => {
            let max_edge = match variant {
                ThumbSize::Sm => DEFAULT_COVER_MAX_EDGE,
                ThumbSize::Lg => 720,
            };
            let hash = VideoCoverEngine::audio_cover_cache_hash(
                &photo.mount.cfg.name,
                &photo.driver_rel,
                photo.entry.size,
                photo.entry.modified_unix,
                max_edge,
            );
            let etag = VideoCoverEngine::etag_for(&hash);

            if etag_matches(&headers, &etag) && st.video_covers.read_cached(&hash).await.is_some() {
                return Response::builder()
                    .status(StatusCode::NOT_MODIFIED)
                    .header(header::ETAG, etag)
                    .header(header::CACHE_CONTROL, cache_control)
                    .header(header::VARY, vary)
                    .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                    .body(axum::body::Body::empty())
                    .unwrap_or_else(|_| StatusCode::NOT_MODIFIED.into_response());
            }

            match st
                .video_covers
                .get_or_create_audio_cover(photo.mount, &photo.driver_rel, &photo.entry, max_edge)
                .await
            {
                Ok((bytes, etag, source)) => {
                    let ts = now();
                    let _ = sqlx::query(
                        "INSERT INTO photo_meta (path, size, modified_unix, has_cover, updated_at)
                         VALUES (?,?,?,1,?)
                         ON CONFLICT(path) DO UPDATE SET has_cover = 1, updated_at = excluded.updated_at",
                    )
                    .bind(&photo.real_path)
                    .bind(photo.entry.size as i64)
                    .bind(photo.entry.modified_unix)
                    .bind(ts)
                    .execute(&st.db)
                    .await;
                    let mut resp = Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "image/webp")
                        .header(header::CONTENT_LENGTH, bytes.len())
                        .header(header::ETAG, etag)
                        .header(header::CACHE_CONTROL, cache_control)
                        .header(header::VARY, vary)
                        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
                        .body(axum::body::Body::from(bytes))
                        .unwrap();
                    resp.headers_mut().insert(
                        HeaderName::from_static("x-drivehub-cover-source"),
                        HeaderValue::from_static(source),
                    );
                    resp
                }
                Err(e) => {
                    if e.error_code.as_deref() == Some("audio_no_cover") {
                        let ts = now();
                        let _ = sqlx::query(
                            "INSERT INTO photo_meta (path, size, modified_unix, has_cover, updated_at)
                             VALUES (?,?,?,0,?)
                             ON CONFLICT(path) DO UPDATE SET has_cover = 0, updated_at = excluded.updated_at",
                        )
                        .bind(&photo.real_path)
                        .bind(photo.entry.size as i64)
                        .bind(photo.entry.modified_unix)
                        .bind(ts)
                        .execute(&st.db)
                        .await;
                    }
                    e.into_response()
                }
            }
        }
    }
}

/// Streams a video or audio file inline with HTTP `Range` support for visitor playback.
/// Available even when `allow_download = 0`; enforces gallery access checks, enabled media
/// toggles, concurrent playback limits (global/gallery/visitor), and deduplicated play auditing.
#[utoipa::path(
    operation_id = "gallery_public_play",
    get,
    path = "/api/g/{slug}/play/{rel}",
    params(("slug" = String, Path), ("rel" = String, Path), PlayQuery),
    responses(
        (status = 200, description = "inline media stream"),
        (status = 206, description = "partial inline media stream"),
        (status = 400, body = ErrorBody),
        (status = 401, body = UnlockNeeded),
        (status = 404, body = ErrorBody),
        (status = 416, description = "Range Not Satisfiable"),
        (status = 429, body = ErrorBody)
    )
)]
pub async fn public_play(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    method: Method,
    headers: HeaderMap,
    Path((slug, rel)): Path<(String, String)>,
    Query(q): Query<PlayQuery>,
) -> Response {
    let (g, can_edit) = match resolve_public_access(&st, &p, &slug, &headers, q.t.as_deref()).await
    {
        PublicAccess::Allowed {
            gallery, can_edit, ..
        } => (*gallery, can_edit),
        PublicAccess::Denied(r) => return *r,
    };
    let media = match resolve_gallery_photo(&st, &g, &rel, can_edit).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    if !matches!(media.kind, MediaKind::Video | MediaKind::Audio) {
        return ApiError::bad("only video and audio files can be played")
            .with_code("media_type_mismatch")
            .into_response();
    }

    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let parsed = match range_hdr {
        Some(r) => match parse_range(r, media.entry.size) {
            Ok(v) => v,
            Err(()) => {
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [(
                        header::CONTENT_RANGE,
                        format!("bytes */{}", media.entry.size),
                    )],
                )
                    .into_response();
            }
        },
        None => None,
    };
    let (status, br, len) = match parsed {
        Some((s, en)) => (
            StatusCode::PARTIAL_CONTENT,
            Some(ByteRange {
                start: s,
                end: Some(en + 1),
            }),
            en - s + 1,
        ),
        None => (StatusCode::OK, None, media.entry.size),
    };

    let mime = gallery_media_mime(&media.entry.name, media.kind);
    let cache_control = if g.enabled != 0 && g.visibility == "public" && !media.is_hidden {
        "private, max-age=60"
    } else {
        "private, no-store"
    };
    let vary = HeaderValue::from_static("Authorization, x-drivehub-gallery-token");

    if method == Method::HEAD {
        let mut resp = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, len)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_DISPOSITION, "inline")
            .header(header::CACHE_CONTROL, cache_control)
            .header(header::VARY, vary)
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header("x-drivehub-transfer", "proxy");
        if let Some((s, en)) = parsed {
            resp = resp.header(
                header::CONTENT_RANGE,
                format!("bytes {s}-{en}/{}", media.entry.size),
            );
        }
        return resp.body(axum::body::Body::empty()).unwrap();
    }

    let visitor_key = p.ip.clone();
    let mut guard =
        match st
            .gallery
            .playback
            .try_acquire(g.id, visitor_key, media.real_path.clone())
        {
            Ok(guard) => guard,
            Err(e) => return e.into_response(),
        };

    let stream = match media.mount.driver.read(&media.driver_rel, br).await {
        Ok(s) => s,
        Err(e) => return ApiError::from(e).into_response(),
    };

    if st.gallery.playback.record_or_renew_play(&mut guard) {
        st.audit_ev(
            AuditEvent::new(
                &p,
                CH_GALLERY,
                "gallery_play",
                &media.real_path,
                true,
                &format!("slug={} kind={}", g.slug, media.kind.as_str()),
            )
            .bytes(media.entry.size as i64),
        );
    }

    let guarded = GuardedPlayStream::new(stream, guard);
    let mut resp = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, len)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, "inline")
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::VARY, vary)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header("x-drivehub-transfer", "proxy");
    if let Some((s, en)) = parsed {
        resp = resp.header(
            header::CONTENT_RANGE,
            format!("bytes {s}-{en}/{}", media.entry.size),
        );
    }
    resp.body(axum::body::Body::from_stream(guarded)).unwrap()
}

/// Streams the original photo file (with `Range` support) when `allow_download = 1` or caller can edit.
#[utoipa::path(
    operation_id = "gallery_public_original",
    get,
    path = "/api/g/{slug}/original/{rel}",
    params(("slug" = String, Path), ("rel" = String, Path), OriginalQuery),
    responses(
        (status = 200, description = "original image bytes"),
        (status = 206, description = "partial content"),
        (status = 401, body = UnlockNeeded),
        (status = 403, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn public_original(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path((slug, rel)): Path<(String, String)>,
    Query(q): Query<OriginalQuery>,
) -> Response {
    let (g, can_edit) = match resolve_public_access(&st, &p, &slug, &headers, q.t.as_deref()).await
    {
        PublicAccess::Allowed {
            gallery, can_edit, ..
        } => (*gallery, can_edit),
        PublicAccess::Denied(r) => return *r,
    };
    if g.allow_download == 0 && !can_edit {
        return ApiError::forbidden("original download is disabled for this gallery")
            .into_response();
    }
    let photo = match resolve_gallery_photo(&st, &g, &rel, can_edit).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    match serve_entry(
        &photo.mount,
        &photo.driver_rel,
        &photo.entry,
        &headers,
        false,
    )
    .await
    {
        Ok(resp) => {
            if counts_as_download(&headers) {
                st.audit_ev(
                    AuditEvent::new(
                        &p,
                        CH_GALLERY,
                        "gallery_original",
                        &photo.real_path,
                        true,
                        &format!("slug={slug}"),
                    )
                    .bytes(photo.entry.size as i64),
                );
            }
            resp
        }
        Err(e) => e.into_response(),
    }
}

// ================================================================
// Admin & Authorized Management API (`/api/galleries/*`)
// ================================================================

/// Lists galleries manageable by the authenticated user.
#[utoipa::path(
    operation_id = "galleries_list",
    get,
    path = "/api/galleries",
    responses((status = 200, body = Vec<AdminGallery>))
)]
pub async fn admin_list(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<Vec<AdminGallery>>> {
    let _ = require_logged_in(&p)?;
    let rows: Vec<GalleryRow> =
        sqlx::query_as("SELECT * FROM galleries ORDER BY updated_at DESC, id DESC")
            .fetch_all(&st.db)
            .await?;
    let mut out = Vec::new();
    for g in rows {
        if can_manage_gallery(&st, &p, &g) {
            out.push(to_admin_gallery(&st, &g).await);
        }
    }
    Ok(Json(out))
}

/// Creates a new gallery.
#[utoipa::path(
    operation_id = "galleries_create",
    post,
    path = "/api/galleries",
    request_body = CreateGalleryBody,
    responses(
        (status = 200, body = AdminGallery),
        (status = 400, body = ErrorBody),
        (status = 409, body = ErrorBody)
    )
)]
pub async fn admin_create(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<CreateGalleryBody>,
) -> ApiResult<Json<AdminGallery>> {
    let uid = require_logged_in(&p)?;
    let slug = validate_slug(&b.slug)?;
    let title = b.title.trim();
    if title.is_empty() || title.chars().count() > 120 {
        return Err(ApiError::bad("title must be 1–120 characters"));
    }

    let mapped = p.map_in(&b.root_path)?;
    let root_path = normalize_real_path(&mapped)?;
    let root_no_slash = root_path.trim_start_matches('/');
    st.authorize(&p, root_no_slash, READ | EDIT, CH_GALLERY, "gallery_create")?;
    let (mount, driver_rel) = st.vfs.resolve_in(root_no_slash, false)?;
    let stat = mount.driver.stat(&driver_rel).await?;
    if !stat.is_dir {
        return Err(ApiError::bad("root_path must be an existing directory"));
    }

    let cover_path = match clean_opt_text(b.cover_path) {
        Some(cp) => Some(validate_rel_path(&cp)?),
        None => None,
    };
    let default_view = validate_enum(
        b.default_view.as_deref().unwrap_or("wall"),
        ALLOWED_VIEWS,
        "default_view",
    )?;
    let theme = validate_enum(
        b.theme.as_deref().unwrap_or("auto"),
        ALLOWED_THEMES,
        "theme",
    )?;
    let visibility = validate_enum(
        b.visibility.as_deref().unwrap_or("public"),
        ALLOWED_VISIBILITIES,
        "visibility",
    )?;
    let sort_order = validate_enum(
        b.sort_order.as_deref().unwrap_or("taken_desc"),
        ALLOWED_SORT_ORDERS,
        "sort_order",
    )?;

    let password_hash = if visibility == "password" {
        let pw = b
            .password
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::bad("password is required when visibility is 'password'"))?;
        Some(hash_password(pw)?)
    } else if let Some(pw) = b.password.as_deref().filter(|s| !s.is_empty()) {
        Some(hash_password(pw)?)
    } else {
        None
    };

    let ts = now();
    let res = sqlx::query(
        "INSERT INTO galleries (
            slug, title, subtitle, description, root_path, cover_path,
            default_view, theme, visibility, password_hash,
            allow_download, include_videos, include_audio, strip_gps, show_exif, recursive, sort_order,
            enabled, owner_id, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&slug)
    .bind(title)
    .bind(b.subtitle.trim())
    .bind(b.description.trim())
    .bind(&root_path)
    .bind(&cover_path)
    .bind(default_view)
    .bind(theme)
    .bind(visibility)
    .bind(&password_hash)
    .bind(b.allow_download.unwrap_or(false) as i64)
    .bind(b.include_videos.unwrap_or(false) as i64)
    .bind(b.include_audio.unwrap_or(false) as i64)
    .bind(b.strip_gps.unwrap_or(true) as i64)
    .bind(b.show_exif.unwrap_or(true) as i64)
    .bind(b.recursive.unwrap_or(true) as i64)
    .bind(sort_order)
    .bind(b.enabled.unwrap_or(true) as i64)
    .bind(uid)
    .bind(ts)
    .bind(ts)
    .execute(&st.db)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            ApiError(
                StatusCode::CONFLICT,
                format!("slug '{slug}' already exists"),
            )
        } else {
            ApiError::from(e)
        }
    })?;

    let id = res.last_insert_rowid();
    st.gallery.invalidate_gallery_manifest(id);
    st.audit(
        &p,
        CH_GALLERY,
        "gallery_create",
        &root_path,
        true,
        &format!("id={id} slug={slug} visibility={visibility}"),
    );
    let row = load_gallery_by_id(&st, id).await?;
    Ok(Json(to_admin_gallery(&st, &row).await))
}

/// Gets one gallery by id.
#[utoipa::path(
    operation_id = "galleries_get",
    get,
    path = "/api/galleries/{id}",
    params(("id" = i64, Path)),
    responses((status = 200, body = AdminGallery), (status = 404, body = ErrorBody))
)]
pub async fn admin_get(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
) -> ApiResult<Json<AdminGallery>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;
    Ok(Json(to_admin_gallery(&st, &g).await))
}

/// Updates an existing gallery.
#[utoipa::path(
    operation_id = "galleries_patch",
    patch,
    path = "/api/galleries/{id}",
    params(("id" = i64, Path)),
    request_body = PatchGalleryBody,
    responses(
        (status = 200, body = AdminGallery),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 409, body = ErrorBody)
    )
)]
pub async fn admin_patch(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
    Json(b): Json<PatchGalleryBody>,
) -> ApiResult<Json<AdminGallery>> {
    let mut g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;

    if let Some(slug) = b.slug {
        g.slug = validate_slug(&slug)?;
    }
    if let Some(title) = b.title {
        let t = title.trim();
        if t.is_empty() || t.chars().count() > 120 {
            return Err(ApiError::bad("title must be 1–120 characters"));
        }
        g.title = t.to_string();
    }
    if let Some(subtitle) = b.subtitle {
        g.subtitle = subtitle.trim().to_string();
    }
    if let Some(description) = b.description {
        g.description = description.trim().to_string();
    }
    if let Some(rp) = b.root_path {
        let mapped = p.map_in(&rp)?;
        let root_path = normalize_real_path(&mapped)?;
        let root_no_slash = root_path.trim_start_matches('/');
        st.authorize(&p, root_no_slash, READ | EDIT, CH_GALLERY, "gallery_update")?;
        let (mount, driver_rel) = st.vfs.resolve_in(root_no_slash, false)?;
        let stat = mount.driver.stat(&driver_rel).await?;
        if !stat.is_dir {
            return Err(ApiError::bad("root_path must be an existing directory"));
        }
        g.root_path = root_path;
    }
    if let Some(cp) = b.cover_path {
        let t = cp.trim();
        g.cover_path = if t.is_empty() {
            None
        } else {
            Some(validate_rel_path(t)?)
        };
    }
    if let Some(v) = b.default_view {
        g.default_view = validate_enum(&v, ALLOWED_VIEWS, "default_view")?.to_string();
    }
    if let Some(t) = b.theme {
        g.theme = validate_enum(&t, ALLOWED_THEMES, "theme")?.to_string();
    }
    if let Some(vis) = b.visibility {
        g.visibility = validate_enum(&vis, ALLOWED_VISIBILITIES, "visibility")?.to_string();
    }
    if let Some(pw) = b.password {
        if !pw.is_empty() {
            g.password_hash = Some(hash_password(&pw)?);
        }
    }
    if g.visibility == "password" && g.password_hash.is_none() {
        return Err(ApiError::bad(
            "password is required when visibility is 'password'",
        ));
    }
    if let Some(v) = b.allow_download {
        g.allow_download = v as i64;
    }
    if let Some(v) = b.include_videos {
        g.include_videos = v as i64;
    }
    if let Some(v) = b.include_audio {
        g.include_audio = v as i64;
    }
    if let Some(v) = b.strip_gps {
        g.strip_gps = v as i64;
    }
    if let Some(v) = b.show_exif {
        g.show_exif = v as i64;
    }
    if let Some(v) = b.recursive {
        g.recursive = v as i64;
    }
    if let Some(s) = b.sort_order {
        g.sort_order = validate_enum(&s, ALLOWED_SORT_ORDERS, "sort_order")?.to_string();
    }
    if let Some(v) = b.enabled {
        g.enabled = v as i64;
    }
    g.updated_at = now();

    sqlx::query(
        "UPDATE galleries SET
            slug=?, title=?, subtitle=?, description=?, root_path=?, cover_path=?,
            default_view=?, theme=?, visibility=?, password_hash=?,
            allow_download=?, include_videos=?, include_audio=?, strip_gps=?, show_exif=?, recursive=?, sort_order=?,
            enabled=?, updated_at=?
         WHERE id=?",
    )
    .bind(&g.slug)
    .bind(&g.title)
    .bind(&g.subtitle)
    .bind(&g.description)
    .bind(&g.root_path)
    .bind(&g.cover_path)
    .bind(&g.default_view)
    .bind(&g.theme)
    .bind(&g.visibility)
    .bind(&g.password_hash)
    .bind(g.allow_download)
    .bind(g.include_videos)
    .bind(g.include_audio)
    .bind(g.strip_gps)
    .bind(g.show_exif)
    .bind(g.recursive)
    .bind(&g.sort_order)
    .bind(g.enabled)
    .bind(g.updated_at)
    .bind(id)
    .execute(&st.db)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            ApiError(
                StatusCode::CONFLICT,
                format!("slug '{}' already exists", g.slug),
            )
        } else {
            ApiError::from(e)
        }
    })?;

    st.gallery.invalidate_gallery_manifest(id);
    st.audit(
        &p,
        CH_GALLERY,
        "gallery_update",
        &g.root_path,
        true,
        &format!("id={id} slug={} visibility={}", g.slug, g.visibility),
    );
    Ok(Json(to_admin_gallery(&st, &g).await))
}

/// Deletes a gallery configuration (files and photo_meta captions are preserved).
#[utoipa::path(
    operation_id = "galleries_delete",
    delete,
    path = "/api/galleries/{id}",
    params(("id" = i64, Path)),
    responses((status = 200, description = "deleted"), (status = 404, body = ErrorBody))
)]
pub async fn admin_delete(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;
    sqlx::query("DELETE FROM galleries WHERE id = ?")
        .bind(id)
        .execute(&st.db)
        .await?;
    st.gallery.invalidate_gallery_manifest(id);
    st.audit(
        &p,
        CH_GALLERY,
        "gallery_delete",
        &g.root_path,
        true,
        &format!("id={id} slug={}", g.slug),
    );
    Ok(Json(json!({ "ok": true })))
}

/// Starts asynchronous thumbnail & EXIF/color pre-generation for all photos in a gallery.
#[utoipa::path(
    operation_id = "galleries_warmup_start",
    post,
    path = "/api/galleries/{id}/warmup",
    params(("id" = i64, Path)),
    responses((status = 200, body = WarmupStatus), (status = 404, body = ErrorBody))
)]
pub async fn admin_warmup_start(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
) -> ApiResult<Json<WarmupStatus>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;
    st.audit(
        &p,
        CH_GALLERY,
        "gallery_warmup",
        &g.root_path,
        true,
        &format!("id={id} slug={}", g.slug),
    );
    let status = st.gallery.start_warmup(st.clone(), g);
    Ok(Json(status))
}

/// Returns the current warmup progress for a gallery.
#[utoipa::path(
    operation_id = "galleries_warmup_status",
    get,
    path = "/api/galleries/{id}/warmup",
    params(("id" = i64, Path)),
    responses((status = 200, body = WarmupStatus), (status = 404, body = ErrorBody))
)]
pub async fn admin_warmup_status(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
) -> ApiResult<Json<WarmupStatus>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;
    Ok(Json(st.gallery.warmup_status(id)))
}

/// Updates handwritten caption/title/location/hidden/featured metadata of a photo in-place.
#[utoipa::path(
    operation_id = "galleries_photo_meta_patch",
    patch,
    path = "/api/galleries/{id}/photo-meta",
    params(("id" = i64, Path)),
    request_body = PatchPhotoMetaBody,
    responses(
        (status = 200, body = PublicPhotoItem),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn admin_patch_photo_meta(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
    Json(b): Json<PatchPhotoMetaBody>,
) -> ApiResult<Json<PublicPhotoItem>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;

    let clean_rel = validate_rel_path(&b.rel)?;
    let photo = resolve_gallery_photo(&st, &g, &clean_rel, true).await?;
    let real = photo.real_path;
    let entry = photo.entry;
    let ts = now();

    // Ensure a row exists for `real` while preserving any already-extracted EXIF/AI data.
    sqlx::query(
        "INSERT INTO photo_meta (path, size, modified_unix, updated_at)
         VALUES (?,?,?,?)
         ON CONFLICT(path) DO UPDATE SET
            size = excluded.size,
            modified_unix = excluded.modified_unix,
            updated_at = excluded.updated_at",
    )
    .bind(&real)
    .bind(entry.size as i64)
    .bind(entry.modified_unix)
    .bind(ts)
    .execute(&st.db)
    .await?;

    if let Some(ut) = b.user_title {
        let v = clean_opt_text(Some(ut));
        sqlx::query("UPDATE photo_meta SET user_title = ?, updated_at = ? WHERE path = ?")
            .bind(v)
            .bind(ts)
            .bind(&real)
            .execute(&st.db)
            .await?;
    }
    if let Some(uc) = b.user_caption {
        let v = clean_opt_text(Some(uc));
        sqlx::query("UPDATE photo_meta SET user_caption = ?, updated_at = ? WHERE path = ?")
            .bind(v)
            .bind(ts)
            .bind(&real)
            .execute(&st.db)
            .await?;
    }
    if let Some(loc) = b.location_label {
        let v = clean_opt_text(Some(loc));
        sqlx::query("UPDATE photo_meta SET location_label = ?, updated_at = ? WHERE path = ?")
            .bind(v)
            .bind(ts)
            .bind(&real)
            .execute(&st.db)
            .await?;
    }
    if let Some(hidden) = b.hidden {
        sqlx::query("UPDATE photo_meta SET hidden = ?, updated_at = ? WHERE path = ?")
            .bind(hidden as i64)
            .bind(ts)
            .bind(&real)
            .execute(&st.db)
            .await?;
    }
    if let Some(featured) = b.featured {
        sqlx::query("UPDATE photo_meta SET featured = ?, updated_at = ? WHERE path = ?")
            .bind(featured as i64)
            .bind(ts)
            .bind(&real)
            .execute(&st.db)
            .await?;
    }
    if b.set_as_cover == Some(true) {
        sqlx::query("UPDATE galleries SET cover_path = ?, updated_at = ? WHERE id = ?")
            .bind(&clean_rel)
            .bind(ts)
            .bind(id)
            .execute(&st.db)
            .await?;
    }

    st.audit(
        &p,
        CH_GALLERY,
        "photo_meta_update",
        &real,
        true,
        &format!("gallery_id={id} rel={clean_rel}"),
    );

    let meta: Option<PhotoMetaRow> = sqlx::query_as("SELECT * FROM photo_meta WHERE path = ?")
        .bind(&real)
        .fetch_optional(&st.db)
        .await?;
    let ai_cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let has_emb: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM photo_embeddings WHERE path = ? AND model = ? AND dim = ?",
    )
    .bind(&real)
    .bind(&ai_cfg.embed_model)
    .bind(ai_cfg.embed_dim as i64)
    .fetch_one(&st.db)
    .await?
        > 0;
    let item = build_public_item(&g, &clean_rel, &entry, meta.as_ref(), has_emb, None);
    Ok(Json(item))
}

// ================================================================
// Anonymous Public Gallery AI Search & Similar API (`/api/g/{slug}/search|similar`)
// ================================================================

/// Searches visible photos in a public gallery by keyword, semantic embedding, or hybrid ranking.
/// Strictly isolated to the target gallery and never returns hidden (`hidden = 1`) photos.
#[utoipa::path(
    operation_id = "gallery_public_search",
    get,
    path = "/api/g/{slug}/search",
    params(("slug" = String, Path), PublicSearchQuery),
    responses(
        (status = 200, body = GallerySearchResp),
        (status = 400, body = ErrorBody),
        (status = 401, body = UnlockNeeded),
        (status = 404, body = ErrorBody),
        (status = 429, body = ErrorBody)
    )
)]
pub async fn public_search(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<PublicSearchQuery>,
) -> Response {
    let req_mode = q.mode.as_deref().unwrap_or("hybrid").trim();
    if !matches!(req_mode, "hybrid" | "semantic" | "keyword") {
        return ApiError::bad("mode must be one of hybrid|semantic|keyword").into_response();
    }
    let limit = q.limit.unwrap_or(30).clamp(1, 100);
    let (g, guest_tok) = match resolve_public_access(&st, &p, &slug, &headers, q.t.as_deref()).await
    {
        PublicAccess::Allowed {
            gallery,
            guest_token,
            ..
        } => (*gallery, guest_token),
        PublicAccess::Denied(r) => return *r,
    };

    let query = q.q.unwrap_or_default().trim().to_string();
    if query.chars().count() > 256 {
        return ApiError::bad("search query must be at most 256 characters").into_response();
    }

    if !st.gallery.ai.check_search_rate_limit(&p.ip) {
        return ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "too many search requests, please slow down".into(),
        )
        .into_response();
    }

    let ai_cfg = match ResolvedAiConfig::load(&st.db, &st.crypto).await {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let embeddings =
        match load_gallery_embeddings(&st.db, &g.root_path, &ai_cfg.embed_model, ai_cfg.embed_dim)
            .await
        {
            Ok(m) => m,
            Err(e) => return ApiError::from(e).into_response(),
        };
    let embed_paths: HashSet<String> = embeddings.keys().cloned().collect();
    // Strict isolation: NEVER include hidden=1 items in public search.
    let items = match collect_items_for_gallery(
        &st,
        &g,
        false,
        Some(&embed_paths),
        guest_tok.as_deref(),
        false,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };

    let total_photos = items.len();
    let embedded_count = items
        .iter()
        .filter(|it| it.media_kind == "image" && it.has_embedding)
        .count();
    let semantic_available = ai_cfg.embedding_configured() && embedded_count > 0;

    if query.is_empty() {
        let mode_used = if req_mode == "keyword" || !semantic_available {
            "keyword".to_string()
        } else {
            req_mode.to_string()
        };
        return Json(GallerySearchResp {
            query,
            mode_used,
            semantic_available,
            embedded_count,
            total_photos,
            hits: Vec::new(),
        })
        .into_response();
    }

    let (mode_used, query_vec) = if req_mode == "keyword" || !semantic_available {
        ("keyword".to_string(), None)
    } else {
        match st
            .gallery
            .ai
            .embed_text_cached(&st.db, &ai_cfg, Some(g.id), &query)
            .await
        {
            Ok(vec) => (req_mode.to_string(), Some(vec)),
            Err(e) => {
                tracing::warn!(
                    slug = %g.slug,
                    error = %e.message,
                    "semantic query embedding failed, falling back to keyword search"
                );
                ("keyword".to_string(), None)
            }
        }
    };

    let hits = ai::rank_search_hits(
        items,
        &g.root_path,
        &embeddings,
        &query,
        query_vec.as_deref(),
        &mode_used,
        limit,
    );

    Json(GallerySearchResp {
        query,
        mode_used,
        semantic_available,
        embedded_count,
        total_photos,
        hits,
    })
    .into_response()
}

/// Finds visually similar photos within the same public gallery (zero external API calls).
/// Uses cosine similarity on stored embeddings when available, falling back to Lab color distance.
#[utoipa::path(
    operation_id = "gallery_public_similar",
    get,
    path = "/api/g/{slug}/similar",
    params(("slug" = String, Path), PublicSimilarQuery),
    responses(
        (status = 200, body = GallerySimilarResp),
        (status = 400, body = ErrorBody),
        (status = 401, body = UnlockNeeded),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn public_similar(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(q): Query<PublicSimilarQuery>,
) -> Response {
    let limit = q.limit.unwrap_or(12).clamp(1, 60);
    let (g, guest_tok) = match resolve_public_access(&st, &p, &slug, &headers, q.t.as_deref()).await
    {
        PublicAccess::Allowed {
            gallery,
            guest_token,
            ..
        } => (*gallery, guest_token),
        PublicAccess::Denied(r) => return *r,
    };

    let clean_rel = match validate_rel_path(&q.rel) {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    // Strictly require target photo to exist inside this gallery, be an image, and NOT be hidden.
    let target = match resolve_gallery_photo(&st, &g, &clean_rel, false).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    if target.kind != MediaKind::Image {
        return ApiError::bad("similar search is only supported for images")
            .with_code("media_type_mismatch")
            .into_response();
    }

    let ai_cfg = match ResolvedAiConfig::load(&st.db, &st.crypto).await {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let embeddings =
        match load_gallery_embeddings(&st.db, &g.root_path, &ai_cfg.embed_model, ai_cfg.embed_dim)
            .await
        {
            Ok(m) => m,
            Err(e) => return ApiError::from(e).into_response(),
        };
    let embed_paths: HashSet<String> = embeddings.keys().cloned().collect();
    let items: Vec<PublicPhotoItem> = match collect_items_for_gallery(
        &st,
        &g,
        false,
        Some(&embed_paths),
        guest_tok.as_deref(),
        false,
    )
    .await
    {
        Ok(v) => v
            .into_iter()
            .filter(|it| it.media_kind == "image")
            .collect(),
        Err(e) => return e.into_response(),
    };

    let (method, hits) = ai::rank_similar_hits(items, &g.root_path, &clean_rel, &embeddings, limit);

    Json(GallerySimilarResp {
        rel: clean_rel,
        method,
        hits,
    })
    .into_response()
}

// ================================================================
// Admin AI Settings & Connectivity API (`/api/admin/ai/*`)
// ================================================================

/// Returns masked AI model runtime settings (never exposes raw API keys).
#[utoipa::path(
    operation_id = "admin_ai_get_settings",
    get,
    path = "/api/admin/ai/settings",
    responses((status = 200, body = AiSettingsView), (status = 403, body = ErrorBody))
)]
pub async fn admin_ai_get_settings(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<AiSettingsView>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let stale = count_stale_embeddings(&st.db, &cfg.embed_model, cfg.embed_dim).await?;
    Ok(Json(cfg.to_view(stale)))
}

/// Updates AI model runtime settings (empty key fields never overwrite existing keys).
#[utoipa::path(
    operation_id = "admin_ai_put_settings",
    put,
    path = "/api/admin/ai/settings",
    request_body = AiSettingsPatch,
    responses(
        (status = 200, body = AiSettingsView),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody)
    )
)]
pub async fn admin_ai_put_settings(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<AiSettingsPatch>,
) -> ApiResult<Json<AiSettingsView>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let cfg = ResolvedAiConfig::apply(&st.db, &st.crypto, &b).await?;
    st.gallery.ai.clear_query_cache();
    let stale = count_stale_embeddings(&st.db, &cfg.embed_model, cfg.embed_dim).await?;
    let view = cfg.to_view(stale);
    st.audit(
        &p,
        CH_AI,
        "ai_settings_update",
        "",
        true,
        &format!(
            "vision={}/{} style={} embed={}/{} dim={} gemini_key={} openai_key={}",
            view.vision_provider,
            cfg.active_vision_model(),
            view.vision_style,
            view.embed_provider,
            view.embed_model,
            view.embed_dim,
            view.gemini_key_source,
            view.openai_key_source
        ),
    );
    Ok(Json(view))
}

/// Fetches live available models from an upstream AI provider (5m cache, 10s timeout, fallback to built-ins).
#[utoipa::path(
    operation_id = "admin_ai_models",
    post,
    path = "/api/admin/ai/models",
    request_body = AiModelsReq,
    responses(
        (status = 200, body = AiModelsResp),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody)
    )
)]
pub async fn admin_ai_models(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<AiModelsReq>,
) -> ApiResult<Json<AiModelsResp>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let resp = st.gallery.ai.fetch_models(&cfg, &b).await?;
    Ok(Json(resp))
}

/// Probes live connectivity to the configured Vision and Embedding providers.
#[utoipa::path(
    operation_id = "admin_ai_test",
    post,
    path = "/api/admin/ai/test",
    responses((status = 200, body = AiTestResp), (status = 403, body = ErrorBody))
)]
pub async fn admin_ai_test(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<AiTestResp>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let resp = st.gallery.ai.test_connectivity(&st.db, &cfg).await;
    st.audit(
        &p,
        CH_AI,
        "ai_test",
        "",
        resp.vision.ok && resp.embedding.ok,
        &format!(
            "vision_ok={}({}ms) embed_ok={}({}ms)",
            resp.vision.ok, resp.vision.latency_ms, resp.embedding.ok, resp.embedding.latency_ms
        ),
    );
    Ok(Json(resp))
}

/// Returns aggregated AI usage, token/cost statistics, daily trends, model & gallery breakdowns, and budget progress.
#[utoipa::path(
    operation_id = "admin_ai_usage",
    get,
    path = "/api/admin/ai/usage",
    params(AdminAiUsageQuery),
    responses((status = 200, body = AiUsageResp), (status = 403, body = ErrorBody))
)]
pub async fn admin_ai_usage(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<AdminAiUsageQuery>,
) -> ApiResult<Json<AiUsageResp>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let range = match q.range.as_deref().unwrap_or("30d").trim() {
        "today" => "today",
        "7d" => "7d",
        "30d" => "30d",
        "all" => "all",
        other => {
            return Err(ApiError::bad(format!(
                "range must be one of today|7d|30d|all, got '{other}'"
            )))
        }
    };
    let report = query_usage_report(
        &st.db,
        &cfg.budget,
        range,
        q.task_type.as_deref(),
        q.model.as_deref(),
        q.gallery_id,
    )
    .await?;
    Ok(Json(report))
}

/// Returns recent AI invocation & error logs with filtering.
#[utoipa::path(
    operation_id = "admin_ai_logs",
    get,
    path = "/api/admin/ai/logs",
    params(AdminAiLogsQuery),
    responses((status = 200, body = AiLogsResp), (status = 403, body = ErrorBody))
)]
pub async fn admin_ai_logs(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<AdminAiLogsQuery>,
) -> ApiResult<Json<AiLogsResp>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    let resp = query_usage_logs(
        &st.db,
        q.limit.unwrap_or(50),
        q.status.as_deref(),
        q.gallery_id,
        q.task_type.as_deref(),
    )
    .await?;
    Ok(Json(resp))
}

/// Retries one or more failed AI photo caption / embedding invocations from `ai_usage_logs`.
#[utoipa::path(
    operation_id = "admin_ai_logs_retry",
    post,
    path = "/api/admin/ai/logs/retry",
    request_body = AiRetryLogsReq,
    responses(
        (status = 200, body = AiRetryLogsResp),
        (status = 400, body = ErrorBody),
        (status = 403, body = ErrorBody)
    )
)]
pub async fn admin_ai_logs_retry(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(b): Json<AiRetryLogsReq>,
) -> ApiResult<Json<AiRetryLogsResp>> {
    st.require_cap(&p, acl::ADMIN_SETTINGS)?;
    if b.log_ids.is_empty() || b.log_ids.len() > 50 {
        return Err(ApiError::bad("log_ids must contain 1–50 log ids"));
    }
    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let mut results = Vec::with_capacity(b.log_ids.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;

    for log_id in b.log_ids {
        let row: Option<(String, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT task_type, gallery_id, photo_rel FROM ai_usage_logs WHERE id = ?",
        )
        .bind(log_id)
        .fetch_optional(&st.db)
        .await?;

        let Some((task_type, gallery_id, photo_rel)) = row else {
            failed += 1;
            results.push(AiRetryLogItemResult {
                log_id,
                ok: false,
                task_type: "unknown".into(),
                gallery_id: None,
                photo_rel: None,
                error: Some("日志记录不存在".into()),
            });
            continue;
        };

        let (Some(gid), Some(rel)) = (gallery_id, photo_rel.clone()) else {
            failed += 1;
            results.push(AiRetryLogItemResult {
                log_id,
                ok: false,
                task_type,
                gallery_id,
                photo_rel,
                error: Some("该日志未关联具体展厅照片，无法直接重试".into()),
            });
            continue;
        };

        let res: ApiResult<()> = async {
            let g = load_gallery_by_id(&st, gid).await?;
            let clean_rel = validate_rel_path(&rel)?;
            let photo = resolve_gallery_photo(&st, &g, &clean_rel, true).await?;
            if photo.kind != MediaKind::Image {
                return Err(ApiError::bad("AI tasks are only supported for images")
                    .with_code("media_type_mismatch"));
            }
            match task_type.as_str() {
                "caption" => {
                    if !cfg.vision_configured() {
                        return Err(ApiError::bad("AI vision provider is not configured"));
                    }
                    let jpeg = st
                        .gallery
                        .get_or_create_thumb_jpeg(
                            &st,
                            &photo.real_path,
                            &photo.mount,
                            &photo.driver_rel,
                            &photo.entry,
                        )
                        .await?;
                    let cap = st
                        .gallery
                        .ai
                        .caption_photo_logged(
                            &st.db,
                            &cfg,
                            &jpeg,
                            None,
                            Some(gid),
                            Some(&clean_rel),
                            "caption",
                            true,
                        )
                        .await?;
                    ai::upsert_ai_caption(
                        &st.db,
                        &photo.real_path,
                        &photo.entry,
                        cfg.active_vision_model(),
                        &cap,
                    )
                    .await?;
                    Ok(())
                }
                "embed_image" => {
                    if !cfg.embedding_configured() {
                        return Err(ApiError::bad("AI embedding provider is not configured"));
                    }
                    let jpeg = if cfg.embed_provider == "gemini" {
                        st.gallery
                            .get_or_create_thumb_jpeg(
                                &st,
                                &photo.real_path,
                                &photo.mount,
                                &photo.driver_rel,
                                &photo.entry,
                            )
                            .await?
                    } else {
                        Vec::new()
                    };
                    let meta: Option<PhotoMetaRow> =
                        sqlx::query_as("SELECT * FROM photo_meta WHERE path = ?")
                            .bind(&photo.real_path)
                            .fetch_optional(&st.db)
                            .await?;
                    let fallback_text =
                        build_photo_embed_text(&clean_rel, &photo.entry.name, meta.as_ref());
                    let vec = st
                        .gallery
                        .ai
                        .embed_photo_logged(
                            &st.db,
                            &cfg,
                            &jpeg,
                            &fallback_text,
                            Some(gid),
                            Some(&clean_rel),
                            true,
                        )
                        .await?;
                    let sig = source_sig(&photo.entry);
                    ai::upsert_embedding(
                        &st.db,
                        &photo.real_path,
                        &cfg.embed_model,
                        vec.len() as u32,
                        &vec,
                        &sig,
                    )
                    .await?;
                    Ok(())
                }
                other => Err(ApiError::bad(format!("任务类型 '{other}' 不支持单条重试"))),
            }
        }
        .await;

        match res {
            Ok(()) => {
                succeeded += 1;
                results.push(AiRetryLogItemResult {
                    log_id,
                    ok: true,
                    task_type,
                    gallery_id,
                    photo_rel,
                    error: None,
                });
            }
            Err(e) => {
                failed += 1;
                results.push(AiRetryLogItemResult {
                    log_id,
                    ok: false,
                    task_type,
                    gallery_id,
                    photo_rel,
                    error: Some(e.message),
                });
            }
        }
    }

    st.audit(
        &p,
        CH_AI,
        "ai_logs_retry",
        "",
        failed == 0,
        &format!("total={} ok={} fail={}", results.len(), succeeded, failed),
    );
    Ok(Json(AiRetryLogsResp {
        total: results.len(),
        succeeded,
        failed,
        results,
    }))
}

// ================================================================
// Gallery AI Caption & Embedding Management API (`/api/galleries/{id}/ai/*`)
// ================================================================

/// Estimates pending photos, token volume, and USD cost before starting a gallery batch AI job.
#[utoipa::path(
    operation_id = "galleries_ai_estimate",
    get,
    path = "/api/galleries/{id}/ai/estimate",
    params(("id" = i64, Path), GalleryAiEstimateQuery),
    responses(
        (status = 200, body = AiEstimateResp),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn admin_ai_estimate(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
    Query(q): Query<GalleryAiEstimateQuery>,
) -> ApiResult<Json<AiEstimateResp>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;

    let task = match q.task.as_deref().unwrap_or("caption").trim() {
        "caption" => "caption",
        "embed" => "embed",
        other => {
            return Err(ApiError::bad(format!(
                "task must be caption or embed, got '{other}'"
            )))
        }
    };

    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let entries = scan_gallery_entries(&st, &g).await?;
    let meta_map = load_meta_map(&st, &g.root_path).await?;
    let root_trim = g.root_path.trim_end_matches('/');

    let visible: Vec<(&String, &Entry)> = entries
        .iter()
        .filter(|(rel, entry)| {
            if !is_supported_image(&entry.name) {
                return false;
            }
            let real = format!("{root_trim}/{rel}");
            meta_map.get(&real).is_none_or(|m| m.hidden == 0)
        })
        .map(|(r, e)| (r, e))
        .collect();
    let total_photos = visible.len();

    let uncaptioned_photos = visible
        .iter()
        .filter(|(rel, _)| {
            let real = format!("{root_trim}/{rel}");
            meta_map
                .get(&real)
                .and_then(|m| m.ai_caption.as_deref())
                .is_none_or(|c| c.trim().is_empty())
        })
        .count();

    let stale_embedding_count =
        count_gallery_stale_embeddings(&st.db, &g.root_path, &cfg.embed_model, cfg.embed_dim)
            .await?;

    let (provider, model, pending_photos) = if task == "caption" {
        let pending = if q.overwrite.unwrap_or(false) {
            total_photos
        } else {
            uncaptioned_photos
        };
        (
            cfg.vision_provider.as_str(),
            cfg.active_vision_model(),
            pending,
        )
    } else {
        let force = q.force.unwrap_or(false);
        let pending = if force {
            total_photos
        } else {
            let sigs =
                load_gallery_embedding_sigs(&st.db, &g.root_path, &cfg.embed_model, cfg.embed_dim)
                    .await?;
            visible
                .iter()
                .filter(|(rel, entry)| {
                    let real = format!("{root_trim}/{rel}");
                    let sig = source_sig(entry);
                    sigs.get(&real)
                        .is_none_or(|old| old.as_deref() != Some(sig.as_str()))
                })
                .count()
        };
        (
            cfg.embed_provider.as_str(),
            cfg.embed_model.as_str(),
            pending,
        )
    };

    let budget = compute_budget_status(&st.db, &cfg.budget).await?;
    let resp = estimate_batch_cost(
        task,
        provider,
        model,
        pending_photos,
        total_photos,
        uncaptioned_photos,
        stale_embedding_count,
        &cfg.price_overrides,
        budget,
    );
    Ok(Json(resp))
}

/// Generates an AI title, caption, and tags for a single photo (never overwrites user_title/user_caption).
#[utoipa::path(
    operation_id = "galleries_ai_caption",
    post,
    path = "/api/galleries/{id}/ai/caption",
    params(("id" = i64, Path)),
    request_body = AiCaptionBody,
    responses(
        (status = 200, body = PublicPhotoItem),
        (status = 400, body = ErrorBody),
        (status = 402, body = ErrorBody),
        (status = 404, body = ErrorBody),
        (status = 502, body = ErrorBody)
    )
)]
pub async fn admin_ai_caption(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
    Json(b): Json<AiCaptionBody>,
) -> ApiResult<Json<PublicPhotoItem>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;

    let clean_rel = validate_rel_path(&b.rel)?;
    let photo = resolve_gallery_photo(&st, &g, &clean_rel, true).await?;
    if photo.kind != MediaKind::Image {
        return Err(ApiError::bad("AI caption is only supported for images")
            .with_code("media_type_mismatch"));
    }
    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;

    if let Some(style) = b.style.as_deref() {
        validate_enum(style.trim(), ALLOWED_VISION_STYLES, "style")?;
    }

    let force = b.force.unwrap_or(true);
    let existing_meta: Option<PhotoMetaRow> =
        sqlx::query_as("SELECT * FROM photo_meta WHERE path = ?")
            .bind(&photo.real_path)
            .fetch_optional(&st.db)
            .await?;
    let already_has_ai = existing_meta
        .as_ref()
        .and_then(|m| m.ai_caption.as_deref())
        .is_some_and(|c| !c.trim().is_empty());

    if force || !already_has_ai {
        if !cfg.vision_configured() {
            return Err(ApiError::bad("AI vision provider is not configured"));
        }
        let jpeg = st
            .gallery
            .get_or_create_thumb_jpeg(
                &st,
                &photo.real_path,
                &photo.mount,
                &photo.driver_rel,
                &photo.entry,
            )
            .await?;
        let cap = st
            .gallery
            .ai
            .caption_photo_logged(
                &st.db,
                &cfg,
                &jpeg,
                b.style.as_deref(),
                Some(id),
                Some(&clean_rel),
                "caption",
                true,
            )
            .await?;
        ai::upsert_ai_caption(
            &st.db,
            &photo.real_path,
            &photo.entry,
            cfg.active_vision_model(),
            &cap,
        )
        .await?;
        st.audit(
            &p,
            CH_AI,
            "gallery_ai_caption",
            &photo.real_path,
            true,
            &format!(
                "gallery_id={id} rel={clean_rel} model={}",
                cfg.active_vision_model()
            ),
        );
    }

    let meta: Option<PhotoMetaRow> = sqlx::query_as("SELECT * FROM photo_meta WHERE path = ?")
        .bind(&photo.real_path)
        .fetch_optional(&st.db)
        .await?;
    let has_emb: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM photo_embeddings WHERE path = ? AND model = ? AND dim = ?",
    )
    .bind(&photo.real_path)
    .bind(&cfg.embed_model)
    .bind(cfg.embed_dim as i64)
    .fetch_one(&st.db)
    .await?
        > 0;
    let item = build_public_item(&g, &clean_rel, &photo.entry, meta.as_ref(), has_emb, None);
    Ok(Json(item))
}

/// Starts an asynchronous batch AI captioning job for a gallery.
#[utoipa::path(
    operation_id = "galleries_ai_caption_batch",
    post,
    path = "/api/galleries/{id}/ai/caption-batch",
    params(("id" = i64, Path)),
    request_body = AiCaptionBatchBody,
    responses(
        (status = 200, body = AiJobStatus),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn admin_ai_caption_batch(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
    Json(b): Json<AiCaptionBatchBody>,
) -> ApiResult<Json<AiJobStatus>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;

    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    if !cfg.vision_configured() {
        return Err(ApiError::bad("AI vision provider is not configured"));
    }
    let style = match b.style {
        Some(s) => Some(validate_enum(s.trim(), ALLOWED_VISION_STYLES, "style")?.to_string()),
        None => None,
    };

    st.audit(
        &p,
        CH_AI,
        "gallery_ai_caption_batch",
        &g.root_path,
        true,
        &format!(
            "gallery_id={id} slug={} overwrite={}",
            g.slug, b.overwrite_existing
        ),
    );
    let status = st
        .gallery
        .ai
        .start_caption_batch(st.clone(), g, cfg, style, b.overwrite_existing);
    Ok(Json(status))
}

/// Starts an asynchronous batch embedding job for a gallery.
#[utoipa::path(
    operation_id = "galleries_ai_embed_batch",
    post,
    path = "/api/galleries/{id}/ai/embed-batch",
    params(("id" = i64, Path)),
    request_body = AiEmbedBatchBody,
    responses(
        (status = 200, body = AiJobStatus),
        (status = 400, body = ErrorBody),
        (status = 404, body = ErrorBody)
    )
)]
pub async fn admin_ai_embed_batch(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
    Json(b): Json<AiEmbedBatchBody>,
) -> ApiResult<Json<AiJobStatus>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;

    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    if !cfg.embedding_configured() {
        return Err(ApiError::bad("AI embedding provider is not configured"));
    }

    st.audit(
        &p,
        CH_AI,
        "gallery_ai_embed_batch",
        &g.root_path,
        true,
        &format!("gallery_id={id} slug={} force={}", g.slug, b.force),
    );
    let status = st.gallery.ai.start_embed_batch(st.clone(), g, cfg, b.force);
    Ok(Json(status))
}

/// Returns AI caption/embedding coverage summary, stale embedding count, and current batch job progress for a gallery.
#[utoipa::path(
    operation_id = "galleries_ai_jobs",
    get,
    path = "/api/galleries/{id}/ai/jobs",
    params(("id" = i64, Path)),
    responses((status = 200, body = GalleryAiJobsResp), (status = 404, body = ErrorBody))
)]
pub async fn admin_ai_jobs(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<i64>,
) -> ApiResult<Json<GalleryAiJobsResp>> {
    let g = load_gallery_by_id(&st, id).await?;
    require_manage_gallery(&st, &p, &g)?;

    let cfg = ResolvedAiConfig::load(&st.db, &st.crypto).await?;
    let embed_paths =
        load_gallery_embedding_paths(&st.db, &g.root_path, &cfg.embed_model, cfg.embed_dim).await?;
    let stale_embedding_count =
        count_gallery_stale_embeddings(&st.db, &g.root_path, &cfg.embed_model, cfg.embed_dim)
            .await?;
    let items = collect_items_for_gallery(&st, &g, false, Some(&embed_paths), None, false).await?;
    let image_items: Vec<&PublicPhotoItem> =
        items.iter().filter(|it| it.media_kind == "image").collect();
    let total_photos = image_items.len();
    let captioned_count = image_items
        .iter()
        .filter(|it| it.ai_caption.is_some())
        .count();
    let embedded_count = image_items.iter().filter(|it| it.has_embedding).count();

    Ok(Json(GalleryAiJobsResp {
        total_photos,
        captioned_count,
        embedded_count,
        stale_embedding_count,
        ai_configured: AiConfiguredFlags {
            vision: cfg.vision_configured(),
            embedding: cfg.embedding_configured(),
        },
        caption_job: st.gallery.ai.caption_job_status(id),
        embed_job: st.gallery.ai.embed_job_status(id),
    }))
}
