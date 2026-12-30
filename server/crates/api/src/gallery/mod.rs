//! Public creative photo galleries (RHEA-325 / RHEA-334):
//! - WebP thumbnail + EXIF + dominant color cache engine (`media`)
//! - Multimodal AI captioning, embeddings, semantic search & visual similarity (`ai`)
//! - Anonymous public endpoints `/api/g/*` and admin endpoints `/api/galleries/*`, `/api/admin/ai/*` (`api`)
//! - VFS rename/move/delete hooks keeping `photo_meta`, `photo_embeddings`, and `galleries.root_path` in sync.
pub mod ai;
pub mod ai_catalog;
pub mod ai_usage;
pub mod api;
pub mod media;
pub mod playback;
pub mod types;

pub use ai::AiEngine;
pub use media::GalleryEngine;
pub use types::*;

use crate::auth::{ct_eq, now, sha256_hex, Principal};
use crate::error::{ApiError, ApiResult};
use crate::AppState;
use data_encoding::BASE64URL_NOPAD;
use drivehub_core::acl::{EDIT, READ};
use drivehub_storage::{Entry, StorageError};
use futures::{stream, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashSet;
use std::sync::Arc;

pub const GALLERY_TOKEN_TTL: i64 = 24 * 3600;
pub const GALLERY_TOKEN_HEADER: &str = "x-drivehub-gallery-token";

pub const RESERVED_SLUGS: &[&str] = &["api", "admin", "s", "r", "d", "dav", "g", "new", "login"];

pub const ALLOWED_VIEWS: &[&str] = &["wall", "deck", "corridor"];
pub const ALLOWED_THEMES: &[&str] = &["auto", "light", "dark"];
pub const ALLOWED_VISIBILITIES: &[&str] = &["public", "password", "private"];
pub const ALLOWED_SORT_ORDERS: &[&str] = &["taken_desc", "taken_asc", "name_asc", "modified_desc"];

/// Validates a gallery slug: `^[a-z0-9][a-z0-9-]{1,62}[a-z0-9]$`, excluding reserved words.
pub fn validate_slug(raw: &str) -> ApiResult<String> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if !(3..=64).contains(&bytes.len()) {
        return Err(ApiError::bad(
            "slug must be 3–64 characters matching ^[a-z0-9][a-z0-9-]{1,62}[a-z0-9]$",
        ));
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0])
        || !is_alnum(bytes[bytes.len() - 1])
        || !bytes.iter().all(|&b| is_alnum(b) || b == b'-')
    {
        return Err(ApiError::bad(
            "slug may only contain lowercase letters, digits, and hyphens, starting/ending with alphanumeric",
        ));
    }
    if RESERVED_SLUGS.contains(&s) {
        return Err(ApiError::bad(format!("slug '{s}' is reserved")));
    }
    Ok(s.to_string())
}

/// Strictly validates a gallery-relative path (rejects `..`, `.`, leading `/`, `\`, NUL, empty segments).
pub fn validate_rel_path(rel: &str) -> ApiResult<String> {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return Err(ApiError::bad("invalid relative photo path"));
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(ApiError::bad("invalid relative photo path"));
        }
    }
    Ok(rel.to_string())
}

/// Normalizes a real VFS path to `/mount/...` (must be inside a mount, not virtual root).
pub fn normalize_real_path(path: &str) -> ApiResult<String> {
    let n = drivehub_storage::norm(path)?;
    if n.is_empty() {
        return Err(ApiError::bad("root_path must be inside a mount"));
    }
    Ok(format!("/{n}"))
}

/// Percent-encodes each path segment of `rel` while preserving `/` separators.
pub fn encode_rel_url(rel: &str) -> String {
    rel.split('/')
        .map(crate::fs_api::pct)
        .collect::<Vec<_>>()
        .join("/")
}

/// Returns true if `p` can manage/edit `g` (admin, or logged-in user with read+write on `g.root_path`).
pub fn can_manage_gallery(st: &AppState, p: &Principal, g: &GalleryRow) -> bool {
    if p.user.is_none() && !p.setup {
        return false;
    }
    if p.is_admin() {
        return true;
    }
    let real_no_slash = g.root_path.trim_start_matches('/');
    st.perms(p, real_no_slash).has(READ | EDIT)
}

// ---------------------------------------------------------------- HMAC-SHA256 guest tokens

type HmacSha256 = Hmac<Sha256>;

fn sign_gallery(st: &AppState, payload: &str) -> String {
    let mut m = HmacSha256::new_from_slice(&st.auth.jwt_secret).unwrap();
    m.update(b"drivehub-gallery\0");
    m.update(payload.as_bytes());
    BASE64URL_NOPAD.encode(&m.finalize().into_bytes()[..24])
}

fn password_tag(password_hash: &str) -> String {
    sha256_hex(password_hash)[..16].to_string()
}

/// Issues a 24-hour HMAC-SHA256 visitor token bound to `slug` and the current `password_hash` prefix.
pub fn issue_guest_token(st: &AppState, slug: &str, password_hash: &str) -> String {
    let payload = json!({
        "s": slug,
        "p": password_tag(password_hash),
        "e": now() + GALLERY_TOKEN_TTL,
    });
    let encoded = BASE64URL_NOPAD.encode(payload.to_string().as_bytes());
    let sig = sign_gallery(st, &encoded);
    format!("{encoded}.{sig}")
}

/// Verifies a visitor token against the gallery's current `slug` and `password_hash`.
pub fn verify_guest_token(st: &AppState, g: &GalleryRow, tok: &str) -> bool {
    let Some(pw_hash) = g.password_hash.as_deref() else {
        return false;
    };
    let Some((encoded, sig)) = tok.split_once('.') else {
        return false;
    };
    let want = sign_gallery(st, encoded);
    if !ct_eq(want.as_bytes(), sig.as_bytes()) {
        return false;
    }
    let Ok(bytes) = BASE64URL_NOPAD.decode(encoded.as_bytes()) else {
        return false;
    };
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return false;
    };
    let Some(slug) = v["s"].as_str() else {
        return false;
    };
    let Some(ptag) = v["p"].as_str() else {
        return false;
    };
    let Some(exp) = v["e"].as_i64() else {
        return false;
    };
    exp > now() && slug == g.slug && ct_eq(ptag.as_bytes(), password_tag(pw_hash).as_bytes())
}

// ---------------------------------------------------------------- VFS scanning

/// Bounded-concurrency BFS directory walker for recursive gallery scans.
/// Uses flat `list_recursive` for S3 (single paginated ListObjectsV2 prefix call) and
/// concurrent `list()` (`buffer_unordered(8)`) for hierarchical drivers (fs/webdav/p115/pikpak).
async fn list_recursive_concurrent(
    mount: &crate::vfs::Mount,
    base_rel: &str,
) -> ApiResult<Vec<Entry>> {
    if mount.cfg.kind == "s3" {
        return Ok(mount.driver.list_recursive(base_rel).await?);
    }
    let is_p115 = crate::mount_guard::is_p115_kind(&mount.cfg.kind);
    let scan_concurrency: usize = if is_p115 { 1 } else { 8 };
    const MAX_DEPTH: usize = 64;

    let root_entries = mount.driver.list(base_rel).await?;
    let mut out = Vec::with_capacity(root_entries.len());
    let mut frontier = Vec::new();
    let mut visited = HashSet::new();
    visited.insert(base_rel.to_string());

    for e in root_entries {
        if e.is_dir && visited.insert(e.path.clone()) {
            frontier.push(e.path.clone());
        }
        out.push(e);
    }

    let mut depth = 0usize;
    while !frontier.is_empty() && depth < MAX_DEPTH {
        depth += 1;
        let batch = std::mem::take(&mut frontier);
        let driver = mount.driver.clone();
        let runtime = mount.runtime.clone();
        let results: Vec<(String, drivehub_storage::Result<Vec<Entry>>)> = stream::iter(batch)
            .map(|dir| {
                let driver = driver.clone();
                let runtime = runtime.clone();
                async move {
                    if is_p115 {
                        if let Ok(wait) = runtime.cover_pacing_wait().await {
                            if !wait.is_zero() {
                                tokio::time::sleep(wait).await;
                            }
                        }
                        let _ = runtime.try_commit_cover_start().await;
                    }
                    let res = driver.list(&dir).await;
                    (dir, res)
                }
            })
            .buffer_unordered(scan_concurrency)
            .collect()
            .await;

        for (dir, res) in results {
            match res {
                Ok(entries) => {
                    for e in entries {
                        if e.is_dir && visited.insert(e.path.clone()) {
                            frontier.push(e.path.clone());
                        }
                        out.push(e);
                    }
                }
                Err(e @ (StorageError::Backend(_) | StorageError::NotFound(_))) => {
                    tracing::warn!(dir = %dir, error = %e, "skipping unreadable gallery subdirectory");
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(out)
}

/// Returns true if `name` is allowed by the gallery's media toggles (`include_videos`, `include_audio`).
pub fn is_media_enabled_for_gallery(g: &GalleryRow, name: &str) -> Option<media::MediaKind> {
    let kind = media::classify_media(name)?;
    match kind {
        media::MediaKind::Image => Some(kind),
        media::MediaKind::Video if g.include_videos != 0 => Some(kind),
        media::MediaKind::Audio if g.include_audio != 0 => Some(kind),
        _ => None,
    }
}

/// Scans all enabled media entries under `g.root_path`, returning cached `(gallery_rel, Entry)`.
pub async fn scan_gallery_entries(
    st: &AppState,
    g: &GalleryRow,
) -> ApiResult<Arc<Vec<(String, Entry)>>> {
    let cache_key = (
        g.id,
        g.root_path.clone(),
        g.recursive != 0,
        g.include_videos != 0,
        g.include_audio != 0,
    );
    if let Some(cached) = st.gallery.get_cached_manifest(&cache_key) {
        return Ok(cached);
    }
    let root_no_slash = g.root_path.trim_start_matches('/');
    let (mount, base_rel) = st.vfs.resolve_in(root_no_slash, false)?;
    let raw_entries = if g.recursive != 0 {
        list_recursive_concurrent(&mount, &base_rel).await?
    } else {
        mount.driver.list(&base_rel).await?
    };
    let prefix = if base_rel.is_empty() {
        String::new()
    } else {
        format!("{base_rel}/")
    };
    let mut out = Vec::new();
    for e in raw_entries {
        if e.is_dir || is_media_enabled_for_gallery(g, &e.name).is_none() {
            continue;
        }
        let rel = if prefix.is_empty() {
            e.path.clone()
        } else if let Some(stripped) = e.path.strip_prefix(&prefix) {
            stripped.to_string()
        } else {
            continue;
        };
        if validate_rel_path(&rel).is_err() {
            continue;
        }
        out.push((rel, e));
    }
    let arc = Arc::new(out);
    st.gallery.put_cached_manifest(cache_key, Arc::clone(&arc));
    Ok(arc)
}

// ---------------------------------------------------------------- VFS path lifecycle hooks

/// Keeps `photo_meta.path`, `photo_embeddings.path`, `galleries.root_path`, and `galleries.cover_path` in sync after rename/move.
pub async fn on_move(st: &AppState, from: &str, to: &str) {
    let from_clean = from.trim_matches('/');
    let to_clean = to.trim_matches('/');
    if from_clean.is_empty() || to_clean.is_empty() {
        return;
    }
    let from_p = format!("/{from_clean}");
    let to_p = format!("/{to_clean}");
    let n = from_p.chars().count() as i64;
    let ts = now();

    let _ = sqlx::query(
        "UPDATE OR REPLACE photo_meta
         SET path = ? || substr(path, ? + 1), updated_at = ?
         WHERE path = ? OR substr(path, 1, ? + 1) = ? || '/'",
    )
    .bind(&to_p)
    .bind(n)
    .bind(ts)
    .bind(&from_p)
    .bind(n)
    .bind(&from_p)
    .execute(&st.db)
    .await;

    let _ = sqlx::query(
        "UPDATE OR REPLACE photo_embeddings
         SET path = ? || substr(path, ? + 1), updated_at = ?
         WHERE path = ? OR substr(path, 1, ? + 1) = ? || '/'",
    )
    .bind(&to_p)
    .bind(n)
    .bind(ts)
    .bind(&from_p)
    .bind(n)
    .bind(&from_p)
    .execute(&st.db)
    .await;

    let _ = sqlx::query(
        "UPDATE galleries
         SET root_path = ? || substr(root_path, ? + 1), updated_at = ?
         WHERE root_path = ? OR substr(root_path, 1, ? + 1) = ? || '/'",
    )
    .bind(&to_p)
    .bind(n)
    .bind(ts)
    .bind(&from_p)
    .bind(n)
    .bind(&from_p)
    .execute(&st.db)
    .await;

    // Also update cover_path if a file/dir inside a gallery was moved within that same gallery.
    let galleries: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT id, root_path, cover_path FROM galleries WHERE cover_path IS NOT NULL",
    )
    .fetch_all(&st.db)
    .await
    .unwrap_or_default();
    for (gid, root_path, cover_path) in galleries {
        let Some(cover_rel) = cover_path else {
            continue;
        };
        let root_trim = root_path.trim_end_matches('/');
        let cover_full = format!("{root_trim}/{cover_rel}");
        let new_full = if cover_full == from_p {
            Some(to_p.clone())
        } else {
            cover_full
                .strip_prefix(&format!("{from_p}/"))
                .map(|rest| format!("{to_p}/{rest}"))
        };
        if let Some(nf) = new_full {
            if let Some(new_rel) = nf.strip_prefix(&format!("{root_trim}/")) {
                let _ =
                    sqlx::query("UPDATE galleries SET cover_path = ?, updated_at = ? WHERE id = ?")
                        .bind(new_rel)
                        .bind(ts)
                        .bind(gid)
                        .execute(&st.db)
                        .await;
            }
        }
    }
    st.gallery.invalidate_manifest_for_path(from);
    st.gallery.invalidate_manifest_for_path(to);
}

/// Drops `photo_meta` and `photo_embeddings` rows of a deleted file or directory subtree.
pub async fn on_delete(st: &AppState, real: &str) {
    let real_clean = real.trim_matches('/');
    if real_clean.is_empty() {
        return;
    }
    st.gallery.invalidate_manifest_for_path(real);
    let real_p = format!("/{real_clean}");
    let n = real_p.chars().count() as i64;
    let _ =
        sqlx::query("DELETE FROM photo_meta WHERE path = ? OR substr(path, 1, ? + 1) = ? || '/'")
            .bind(&real_p)
            .bind(n)
            .bind(&real_p)
            .execute(&st.db)
            .await;
    let _ = sqlx::query(
        "DELETE FROM photo_embeddings WHERE path = ? OR substr(path, 1, ? + 1) = ? || '/'",
    )
    .bind(&real_p)
    .bind(n)
    .bind(&real_p)
    .execute(&st.db)
    .await;
}
