//! Phase 2 & Phase 3 AI engine for DriveHub creative galleries (RHEA-334):
//! - Runtime AI configuration stored in SQLite `meta` (`ai.*`) with env fallback & key masking
//! - Gemini Vision (`gemini-2.5-flash`) & OpenAI-compatible image captioning (dual-track non-overwrite)
//! - Native multimodal `gemini-embedding-2` image/text embeddings (L2-normalized LE f32 in SQLite)
//! - Background batch caption & embedding workers with bounded concurrency and retry backoff
//! - TTL query embedding cache, per-IP search rate limiting, keyword/hybrid/semantic search, and Lab color fallback.
use crate::auth::now;
use crate::error::{ApiError, ApiResult};
use crate::gallery::types::*;
use crate::settings::{
    delete_meta, get_meta, get_secret_meta, set_meta, set_secret_meta,
    upgrade_secret_meta_if_plaintext,
};
use crate::AppState;
use axum::http::StatusCode;
use base64::Engine as _;
use drivehub_core::crypto::MasterKey;
use drivehub_storage::Entry;
use futures::{stream, StreamExt};
use image::{Rgb, RgbImage};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_VISION_PROVIDER: &str = "gemini";
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
pub const DEFAULT_VISION_MODEL: &str = "gemini-2.5-flash";
pub const DEFAULT_VISION_STYLE: &str = "editorial";
pub const DEFAULT_EMBED_PROVIDER: &str = "gemini";
pub const DEFAULT_EMBED_MODEL: &str = "gemini-embedding-2";
pub const DEFAULT_EMBED_DIM: u32 = 768;
pub const MIN_EMBED_DIM: u32 = 256;
pub const MAX_EMBED_DIM: u32 = 3072;

pub const ALLOWED_VISION_PROVIDERS: &[&str] = &["gemini", "openai_compatible"];
pub const ALLOWED_VISION_STYLES: &[&str] = &["editorial", "diary", "concise"];
pub const ALLOWED_EMBED_PROVIDERS: &[&str] = &["gemini"];

const QUERY_CACHE_MAX: usize = 128;
const QUERY_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const SEARCH_RL_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_SEARCH_RPM: usize = 60;
const SEMANTIC_MIN_SCORE: f32 = 0.15;

// ---------------------------------------------------------------- Meta keys & Config

const K_VISION_PROVIDER: &str = "ai.vision_provider";
const K_GEMINI_API_KEY: &str = "ai.gemini_api_key";
const K_GEMINI_BASE_URL: &str = "ai.gemini_base_url";
const K_VISION_MODEL: &str = "ai.vision_model";
const K_VISION_STYLE: &str = "ai.vision_style";
const K_VISION_CUSTOM_PROMPT: &str = "ai.vision_custom_prompt";
const K_EMBED_PROVIDER: &str = "ai.embed_provider";
const K_EMBED_MODEL: &str = "ai.embed_model";
const K_EMBED_DIM: &str = "ai.embed_dim";
const K_OPENAI_BASE_URL: &str = "ai.openai_base_url";
const K_OPENAI_API_KEY: &str = "ai.openai_api_key";
const K_OPENAI_VISION_MODEL: &str = "ai.openai_vision_model";

#[derive(Clone)]
pub struct ResolvedAiConfig {
    pub vision_provider: String,
    pub gemini_api_key: Option<String>,
    pub gemini_key_source: String,
    pub gemini_base_url: String,
    pub vision_model: String,
    pub vision_style: String,
    pub vision_custom_prompt: String,
    pub embed_provider: String,
    pub embed_model: String,
    pub embed_dim: u32,
    pub openai_base_url: String,
    pub openai_api_key: Option<String>,
    pub openai_key_source: String,
    pub openai_vision_model: String,
}

impl fmt::Debug for ResolvedAiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedAiConfig")
            .field("vision_provider", &self.vision_provider)
            .field(
                "gemini_api_key",
                &self.gemini_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("gemini_key_source", &self.gemini_key_source)
            .field("gemini_base_url", &self.gemini_base_url)
            .field("vision_model", &self.vision_model)
            .field("vision_style", &self.vision_style)
            .field("embed_provider", &self.embed_provider)
            .field("embed_model", &self.embed_model)
            .field("embed_dim", &self.embed_dim)
            .field("openai_base_url", &self.openai_base_url)
            .field(
                "openai_api_key",
                &self.openai_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("openai_key_source", &self.openai_key_source)
            .field("openai_vision_model", &self.openai_vision_model)
            .finish()
    }
}

fn non_empty_env(names: &[&str]) -> Option<String> {
    for name in names {
        if let Ok(v) = std::env::var(name) {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn mask_key_hint(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() >= 6 {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("...{tail}")
    } else {
        "••••".to_string()
    }
}

fn clean_model_name(raw: &str) -> ApiResult<String> {
    let trimmed = raw.trim().trim_start_matches("models/");
    if trimmed.is_empty() || trimmed.chars().count() > 120 {
        return Err(ApiError::bad("model name must be 1–120 characters"));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '?' || c == '#' || c == '\\')
        || trimmed.contains("..")
    {
        return Err(ApiError::bad("model name contains invalid characters"));
    }
    Ok(trimmed.to_string())
}

fn validate_base_url(raw: &str, field: &str) -> ApiResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(ApiError::bad(format!(
            "{field} must start with http:// or https://"
        )));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(ApiError::bad(format!(
            "{field} contains invalid characters"
        )));
    }
    Ok(trimmed.to_string())
}

impl ResolvedAiConfig {
    pub async fn load(db: &SqlitePool, crypto: &MasterKey) -> ApiResult<Self> {
        let vision_provider = get_meta(db, K_VISION_PROVIDER)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| ALLOWED_VISION_PROVIDERS.contains(&s.as_str()))
            .unwrap_or_else(|| DEFAULT_VISION_PROVIDER.to_string());

        let db_gemini = get_secret_meta(db, crypto, K_GEMINI_API_KEY).await?;
        let (gemini_api_key, gemini_key_source) = if let Some(k) = db_gemini {
            (Some(k), "db".to_string())
        } else if let Some(k) = non_empty_env(&["DRIVEHUB_GEMINI_API_KEY", "GEMINI_API_KEY"]) {
            (Some(k), "env".to_string())
        } else {
            (None, "none".to_string())
        };

        let gemini_base_url = get_meta(db, K_GEMINI_BASE_URL)
            .await?
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                non_empty_env(&["DRIVEHUB_GEMINI_BASE_URL"])
                    .map(|s| s.trim_end_matches('/').to_string())
            })
            .unwrap_or_else(|| DEFAULT_GEMINI_BASE_URL.to_string());

        let vision_model = get_meta(db, K_VISION_MODEL)
            .await?
            .map(|s| s.trim().trim_start_matches("models/").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_VISION_MODEL.to_string());

        let vision_style = get_meta(db, K_VISION_STYLE)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| ALLOWED_VISION_STYLES.contains(&s.as_str()))
            .unwrap_or_else(|| DEFAULT_VISION_STYLE.to_string());

        let vision_custom_prompt = get_meta(db, K_VISION_CUSTOM_PROMPT)
            .await?
            .unwrap_or_default();

        let embed_provider = get_meta(db, K_EMBED_PROVIDER)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| ALLOWED_EMBED_PROVIDERS.contains(&s.as_str()))
            .unwrap_or_else(|| DEFAULT_EMBED_PROVIDER.to_string());

        let embed_model = get_meta(db, K_EMBED_MODEL)
            .await?
            .map(|s| s.trim().trim_start_matches("models/").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_EMBED_MODEL.to_string());

        let embed_dim = get_meta(db, K_EMBED_DIM)
            .await?
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|d| (MIN_EMBED_DIM..=MAX_EMBED_DIM).contains(d))
            .unwrap_or(DEFAULT_EMBED_DIM);

        let openai_base_url = get_meta(db, K_OPENAI_BASE_URL)
            .await?
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .unwrap_or_default();

        let db_openai = get_secret_meta(db, crypto, K_OPENAI_API_KEY).await?;
        let (openai_api_key, openai_key_source) = if let Some(k) = db_openai {
            (Some(k), "db".to_string())
        } else if let Some(k) = non_empty_env(&["DRIVEHUB_OPENAI_API_KEY", "OPENAI_API_KEY"]) {
            (Some(k), "env".to_string())
        } else {
            (None, "none".to_string())
        };

        let openai_vision_model = get_meta(db, K_OPENAI_VISION_MODEL)
            .await?
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        Ok(Self {
            vision_provider,
            gemini_api_key,
            gemini_key_source,
            gemini_base_url,
            vision_model,
            vision_style,
            vision_custom_prompt,
            embed_provider,
            embed_model,
            embed_dim,
            openai_base_url,
            openai_api_key,
            openai_key_source,
            openai_vision_model,
        })
    }

    pub async fn apply(
        db: &SqlitePool,
        crypto: &MasterKey,
        p: &AiSettingsPatch,
    ) -> ApiResult<Self> {
        if let Some(vp) = &p.vision_provider {
            let v = vp.trim();
            if !ALLOWED_VISION_PROVIDERS.contains(&v) {
                return Err(ApiError::bad(format!(
                    "vision_provider must be one of {}",
                    ALLOWED_VISION_PROVIDERS.join("|")
                )));
            }
            set_meta(db, K_VISION_PROVIDER, v).await?;
        }
        if p.clear_gemini_api_key == Some(true) {
            delete_meta(db, K_GEMINI_API_KEY).await?;
        } else if let Some(k) = &p.gemini_api_key {
            let trimmed = k.trim();
            if !trimmed.is_empty() {
                set_secret_meta(db, crypto, K_GEMINI_API_KEY, trimmed).await?;
            } else {
                upgrade_secret_meta_if_plaintext(db, crypto, K_GEMINI_API_KEY).await?;
            }
        } else {
            upgrade_secret_meta_if_plaintext(db, crypto, K_GEMINI_API_KEY).await?;
        }
        if let Some(u) = &p.gemini_base_url {
            let trimmed = u.trim();
            if trimmed.is_empty() {
                delete_meta(db, K_GEMINI_BASE_URL).await?;
            } else {
                let valid = validate_base_url(trimmed, "gemini_base_url")?;
                set_meta(db, K_GEMINI_BASE_URL, &valid).await?;
            }
        }
        if let Some(m) = &p.vision_model {
            let valid = clean_model_name(m)?;
            set_meta(db, K_VISION_MODEL, &valid).await?;
        }
        if let Some(s) = &p.vision_style {
            let v = s.trim();
            if !ALLOWED_VISION_STYLES.contains(&v) {
                return Err(ApiError::bad(format!(
                    "vision_style must be one of {}",
                    ALLOWED_VISION_STYLES.join("|")
                )));
            }
            set_meta(db, K_VISION_STYLE, v).await?;
        }
        if let Some(cp) = &p.vision_custom_prompt {
            let trimmed = cp.trim();
            if trimmed.chars().count() > 2000 {
                return Err(ApiError::bad(
                    "vision_custom_prompt must be at most 2000 characters",
                ));
            }
            set_meta(db, K_VISION_CUSTOM_PROMPT, trimmed).await?;
        }
        if let Some(ep) = &p.embed_provider {
            let v = ep.trim();
            if !ALLOWED_EMBED_PROVIDERS.contains(&v) {
                return Err(ApiError::bad(format!(
                    "embed_provider must be one of {}",
                    ALLOWED_EMBED_PROVIDERS.join("|")
                )));
            }
            set_meta(db, K_EMBED_PROVIDER, v).await?;
        }
        if let Some(m) = &p.embed_model {
            let valid = clean_model_name(m)?;
            set_meta(db, K_EMBED_MODEL, &valid).await?;
        }
        if let Some(dim) = p.embed_dim {
            if !(MIN_EMBED_DIM..=MAX_EMBED_DIM).contains(&dim) {
                return Err(ApiError::bad(format!(
                    "embed_dim must be between {MIN_EMBED_DIM} and {MAX_EMBED_DIM}"
                )));
            }
            set_meta(db, K_EMBED_DIM, &dim.to_string()).await?;
        }
        if let Some(u) = &p.openai_base_url {
            let trimmed = u.trim();
            if trimmed.is_empty() {
                delete_meta(db, K_OPENAI_BASE_URL).await?;
            } else {
                let valid = validate_base_url(trimmed, "openai_base_url")?;
                set_meta(db, K_OPENAI_BASE_URL, &valid).await?;
            }
        }
        if p.clear_openai_api_key == Some(true) {
            delete_meta(db, K_OPENAI_API_KEY).await?;
        } else if let Some(k) = &p.openai_api_key {
            let trimmed = k.trim();
            if !trimmed.is_empty() {
                set_secret_meta(db, crypto, K_OPENAI_API_KEY, trimmed).await?;
            } else {
                upgrade_secret_meta_if_plaintext(db, crypto, K_OPENAI_API_KEY).await?;
            }
        } else {
            upgrade_secret_meta_if_plaintext(db, crypto, K_OPENAI_API_KEY).await?;
        }
        if let Some(m) = &p.openai_vision_model {
            let trimmed = m.trim();
            if trimmed.is_empty() {
                delete_meta(db, K_OPENAI_VISION_MODEL).await?;
            } else {
                let valid = clean_model_name(trimmed)?;
                set_meta(db, K_OPENAI_VISION_MODEL, &valid).await?;
            }
        }
        Self::load(db, crypto).await
    }

    pub fn vision_configured(&self) -> bool {
        if self.vision_provider == "openai_compatible" {
            !self.openai_base_url.is_empty()
                && self.openai_api_key.is_some()
                && !self.openai_vision_model.is_empty()
        } else {
            self.gemini_api_key.is_some() && !self.vision_model.is_empty()
        }
    }

    pub fn embedding_configured(&self) -> bool {
        self.embed_provider == "gemini"
            && self.gemini_api_key.is_some()
            && !self.embed_model.is_empty()
    }

    pub fn active_vision_model(&self) -> &str {
        if self.vision_provider == "openai_compatible" {
            &self.openai_vision_model
        } else {
            &self.vision_model
        }
    }

    pub fn to_view(&self) -> AiSettingsView {
        AiSettingsView {
            vision_provider: self.vision_provider.clone(),
            has_gemini_api_key: self.gemini_api_key.is_some(),
            gemini_key_hint: self.gemini_api_key.as_deref().map(mask_key_hint),
            gemini_key_source: self.gemini_key_source.clone(),
            gemini_base_url: self.gemini_base_url.clone(),
            vision_model: self.vision_model.clone(),
            vision_style: self.vision_style.clone(),
            vision_custom_prompt: self.vision_custom_prompt.clone(),
            embed_provider: self.embed_provider.clone(),
            embed_model: self.embed_model.clone(),
            embed_dim: self.embed_dim,
            openai_base_url: self.openai_base_url.clone(),
            has_openai_api_key: self.openai_api_key.is_some(),
            openai_key_hint: self.openai_api_key.as_deref().map(mask_key_hint),
            openai_key_source: self.openai_key_source.clone(),
            openai_vision_model: self.openai_vision_model.clone(),
            vision_configured: self.vision_configured(),
            embedding_configured: self.embedding_configured(),
        }
    }
}

// ---------------------------------------------------------------- Vector & Color Math

pub fn source_sig(entry: &Entry) -> String {
    format!("{}:{}", entry.size, entry.modified_unix.unwrap_or(0))
}

pub fn l2_normalize(values: &[f32]) -> ApiResult<Vec<f32>> {
    if values.is_empty() {
        return Err(ApiError(
            StatusCode::BAD_GATEWAY,
            "embedding provider returned an empty vector".into(),
        ));
    }
    if !values.iter().all(|v| v.is_finite()) {
        return Err(ApiError(
            StatusCode::BAD_GATEWAY,
            "embedding provider returned non-finite values".into(),
        ));
    }
    let norm = values
        .iter()
        .map(|&v| (v as f64) * (v as f64))
        .sum::<f64>()
        .sqrt();
    if norm <= 1e-12 {
        return Err(ApiError(
            StatusCode::BAD_GATEWAY,
            "embedding provider returned a zero vector".into(),
        ));
    }
    Ok(values.iter().map(|&v| (v as f64 / norm) as f32).collect())
}

pub fn encode_f32_le(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn decode_f32_le(blob: &[u8], expected_dim: usize) -> Option<Vec<f32>> {
    if blob.len() != expected_dim * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(expected_dim);
    let (chunks, _) = blob.as_chunks::<4>();
    for &arr in chunks {
        let v = f32::from_le_bytes(arr);
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

pub fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    let sum: f64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| (x as f64) * (y as f64))
        .sum();
    sum as f32
}

fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.trim().strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Converts sRGB (0..255) to CIE L*a*b* (D65) for perceptually uniform color similarity.
fn rgb_to_lab(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let to_lin = |c: u8| {
        let v = c as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (rl, gl, bl) = (to_lin(r), to_lin(g), to_lin(b));
    let x = (rl * 0.4124564 + gl * 0.3575761 + bl * 0.1804375) / 0.95047;
    let y = rl * 0.2126729 + gl * 0.7151522 + bl * 0.0721750;
    let z = (rl * 0.0193339 + gl * 0.1191920 + bl * 0.9503041) / 1.08883;

    let f = |t: f64| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
}

/// Returns perceptual color similarity in `[0.0, 1.0]` based on CIE Lab Delta E.
pub fn color_similarity(a: Option<&str>, b: Option<&str>) -> f32 {
    let (Some((r1, g1, b1)), Some((r2, g2, b2))) =
        (a.and_then(parse_hex_rgb), b.and_then(parse_hex_rgb))
    else {
        return 0.1;
    };
    let (l1, a1, b1_lab) = rgb_to_lab(r1, g1, b1);
    let (l2, a2, b2_lab) = rgb_to_lab(r2, g2, b2);
    let de = ((l1 - l2).powi(2) + (a1 - a2).powi(2) + (b1_lab - b2_lab).powi(2)).sqrt();
    (1.0 - (de / 100.0)).clamp(0.0, 1.0) as f32
}

// ---------------------------------------------------------------- Tags & Keyword Search

pub fn parse_ai_tags(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    if let Ok(arr) = serde_json::from_str::<Vec<String>>(s) {
        return sanitize_tags(arr);
    }
    sanitize_tags(s.split([',', '，', '、']).map(String::from).collect())
}

fn sanitize_tags(raw: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for t in raw {
        let cleaned = t.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() || cleaned.chars().count() > 32 {
            continue;
        }
        let key = cleaned.to_lowercase();
        if seen.insert(key) {
            out.push(cleaned.to_string());
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

fn tokenize_query(q: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut tokens = Vec::new();
    for part in q.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                ',' | '，' | '、' | '·' | '/' | '-' | '_' | ';' | '；' | '|' | ':' | '：' | '。'
            )
    }) {
        let t = part.trim().to_lowercase();
        if !t.is_empty() && seen.insert(t.clone()) {
            tokens.push(t);
        }
    }
    tokens
}

/// Scores keyword match across visible photo fields (`0.0` = no match, up to `1.0`).
pub fn keyword_score(item: &PublicPhotoItem, query: &str) -> f32 {
    let q_norm = query.trim().to_lowercase();
    if q_norm.is_empty() {
        return 0.0;
    }
    let mut primary = String::new();
    for s in [
        item.title.as_deref(),
        item.user_title.as_deref(),
        item.ai_title.as_deref(),
        item.location_label.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        primary.push_str(&s.to_lowercase());
        primary.push(' ');
    }
    for tag in &item.ai_tags {
        primary.push_str(&tag.to_lowercase());
        primary.push(' ');
    }

    let mut secondary = String::new();
    for s in [
        item.caption.as_deref(),
        item.user_caption.as_deref(),
        item.ai_caption.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        secondary.push_str(&s.to_lowercase());
        secondary.push(' ');
    }
    secondary.push_str(&item.chapter.to_lowercase());
    secondary.push(' ');
    secondary.push_str(&item.name.to_lowercase());

    if primary.contains(&q_norm) {
        return 1.0;
    }
    if secondary.contains(&q_norm) {
        return 0.85;
    }

    let tokens = tokenize_query(&q_norm);
    if tokens.is_empty() {
        return 0.0;
    }
    let mut primary_hits = 0usize;
    let mut secondary_hits = 0usize;
    for tok in &tokens {
        if primary.contains(tok) {
            primary_hits += 1;
        } else if secondary.contains(tok) {
            secondary_hits += 1;
        }
    }
    let matched = primary_hits + secondary_hits;
    if matched == 0 {
        return 0.0;
    }
    let weighted =
        (primary_hits as f32 * 0.95 + secondary_hits as f32 * 0.72) / tokens.len() as f32;
    weighted.clamp(0.05, 0.98)
}

// ---------------------------------------------------------------- Prompts & JSON Parsing

#[derive(Debug, Clone)]
pub struct VisionCaptionResult {
    pub title: String,
    pub caption: String,
    pub tags: Vec<String>,
}

fn build_vision_prompt(style: &str, custom_prompt: &str) -> String {
    let style_hint = match style {
        "diary" => {
            "风格要求（温柔随笔风 diary）：温暖、松弛、富有旅行手账与胶片记忆质感，带一点克制的情绪留白。"
        }
        "concise" => {
            "风格要求（极简纪实风 concise）：客观克制、干净凝练，直接交代画面主体、场景、光线与色调，不堆砌辞藻。"
        }
        _ => {
            "风格要求（摄影画册风 editorial）：克制、高级、具有展览画册感，关注光影层次、构图节奏与氛围质感。"
        }
    };
    let mut prompt = format!(
        "你是一位专业摄影策展人。请观察这张照片，用简体中文输出严格合法的 JSON 对象（不要输出任何额外说明或 Markdown 围栏）：\n\
         {{\"title\": \"简短标题（6-18字）\", \"caption\": \"1-3句画面说明（30-120字）\", \"tags\": [\"3-6个适合检索的关键词标签\"]}}\n\
         {style_hint}"
    );
    let extra = custom_prompt.trim();
    if !extra.is_empty() {
        prompt.push_str("\n补充要求：");
        prompt.push_str(extra);
    }
    prompt
}

#[derive(Deserialize)]
struct RawVisionJson {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    caption: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
}

fn parse_vision_json(raw_text: &str) -> ApiResult<VisionCaptionResult> {
    let trimmed = raw_text.trim();
    let stripped = if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-');
        rest.trim().trim_end_matches("```").trim()
    } else {
        trimmed
    };
    let parsed: RawVisionJson = serde_json::from_str(stripped)
        .or_else(|_| {
            let start = stripped.find('{').ok_or_else(|| {
                serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "no json object",
                ))
            })?;
            let end = stripped.rfind('}').ok_or_else(|| {
                serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "unterminated json object",
                ))
            })?;
            serde_json::from_str(&stripped[start..=end])
        })
        .map_err(|e| {
            ApiError(
                StatusCode::BAD_GATEWAY,
                format!("failed to parse vision JSON response: {e}"),
            )
        })?;

    let title = parsed
        .title
        .unwrap_or_default()
        .trim()
        .chars()
        .take(120)
        .collect::<String>();
    let caption = parsed
        .caption
        .unwrap_or_default()
        .trim()
        .chars()
        .take(1000)
        .collect::<String>();
    let tags = sanitize_tags(parsed.tags.unwrap_or_default());
    if title.is_empty() && caption.is_empty() {
        return Err(ApiError(
            StatusCode::BAD_GATEWAY,
            "vision model returned empty title and caption".into(),
        ));
    }
    Ok(VisionCaptionResult {
        title,
        caption,
        tags,
    })
}

fn tiny_probe_jpeg() -> Vec<u8> {
    let img = RgbImage::from_pixel(16, 16, Rgb([64, 128, 192]));
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
    let _ = enc.encode_image(&img);
    out
}

fn sanitize_err_snippet(body: &str, secret: Option<&str>) -> String {
    let mut s = body.trim().replace(['\n', '\r'], " ");
    if let Some(sec) = secret.filter(|k| !k.is_empty()) {
        s = s.replace(sec, "[REDACTED]");
    }
    s.chars().take(240).collect()
}

fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    matches!(
        parsed.host_str(),
        Some("127.0.0.1") | Some("localhost") | Some("::1") | Some("[::1]")
    )
}

// ---------------------------------------------------------------- Database helpers

pub async fn upsert_ai_caption(
    db: &SqlitePool,
    real_path: &str,
    entry: &Entry,
    model: &str,
    cap: &VisionCaptionResult,
) -> Result<(), sqlx::Error> {
    let ts = now();
    let tags_json = serde_json::to_string(&cap.tags).unwrap_or_else(|_| "[]".into());
    let title_opt = (!cap.title.is_empty()).then_some(cap.title.as_str());
    let caption_opt = (!cap.caption.is_empty()).then_some(cap.caption.as_str());
    // Dual-track non-overwrite guarantee: NEVER touches user_title / user_caption / location_label / hidden / featured.
    sqlx::query(
        "INSERT INTO photo_meta (
            path, size, modified_unix, ai_title, ai_caption, ai_tags, ai_model, ai_updated_at, updated_at
         ) VALUES (?,?,?,?,?,?,?,?,?)
         ON CONFLICT(path) DO UPDATE SET
            size = excluded.size,
            modified_unix = excluded.modified_unix,
            ai_title = excluded.ai_title,
            ai_caption = excluded.ai_caption,
            ai_tags = excluded.ai_tags,
            ai_model = excluded.ai_model,
            ai_updated_at = excluded.ai_updated_at,
            updated_at = excluded.updated_at",
    )
    .bind(real_path)
    .bind(entry.size as i64)
    .bind(entry.modified_unix)
    .bind(title_opt)
    .bind(caption_opt)
    .bind(&tags_json)
    .bind(model)
    .bind(ts)
    .bind(ts)
    .execute(db)
    .await?;
    Ok(())
}

pub async fn upsert_embedding(
    db: &SqlitePool,
    real_path: &str,
    model: &str,
    dim: u32,
    vector: &[f32],
    sig: &str,
) -> Result<(), sqlx::Error> {
    let ts = now();
    let blob = encode_f32_le(vector);
    sqlx::query(
        "INSERT INTO photo_embeddings (path, model, dim, vector, source_sig, updated_at)
         VALUES (?,?,?,?,?,?)
         ON CONFLICT(path) DO UPDATE SET
            model = excluded.model,
            dim = excluded.dim,
            vector = excluded.vector,
            source_sig = excluded.source_sig,
            updated_at = excluded.updated_at",
    )
    .bind(real_path)
    .bind(model)
    .bind(dim as i64)
    .bind(&blob)
    .bind(sig)
    .bind(ts)
    .execute(db)
    .await?;
    Ok(())
}

/// Loads only paths (no BLOBs) that have an embedding matching `(model, dim)` under `root_path`.
pub async fn load_gallery_embedding_paths(
    db: &SqlitePool,
    root_path: &str,
    model: &str,
    dim: u32,
) -> Result<HashSet<String>, sqlx::Error> {
    let root_trim = root_path.trim_end_matches('/');
    let prefix = format!("{root_trim}/");
    let n = prefix.chars().count() as i64;
    let paths: Vec<String> = sqlx::query_scalar(
        "SELECT path FROM photo_embeddings
         WHERE model = ? AND dim = ? AND substr(path, 1, ?) = ?",
    )
    .bind(model)
    .bind(dim as i64)
    .bind(n)
    .bind(&prefix)
    .fetch_all(db)
    .await?;
    Ok(paths.into_iter().collect())
}

/// Loads `(path -> source_sig)` for existing embeddings matching `(model, dim)` under `root_path`.
pub async fn load_gallery_embedding_sigs(
    db: &SqlitePool,
    root_path: &str,
    model: &str,
    dim: u32,
) -> Result<HashMap<String, Option<String>>, sqlx::Error> {
    let root_trim = root_path.trim_end_matches('/');
    let prefix = format!("{root_trim}/");
    let n = prefix.chars().count() as i64;
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT path, source_sig FROM photo_embeddings
         WHERE model = ? AND dim = ? AND substr(path, 1, ?) = ?",
    )
    .bind(model)
    .bind(dim as i64)
    .bind(n)
    .bind(&prefix)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Loads `(path -> L2-normalized vector)` matching `(model, dim)` under `root_path`.
pub async fn load_gallery_embeddings(
    db: &SqlitePool,
    root_path: &str,
    model: &str,
    dim: u32,
) -> Result<HashMap<String, Vec<f32>>, sqlx::Error> {
    let root_trim = root_path.trim_end_matches('/');
    let prefix = format!("{root_trim}/");
    let n = prefix.chars().count() as i64;
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT path, vector FROM photo_embeddings
         WHERE model = ? AND dim = ? AND substr(path, 1, ?) = ?",
    )
    .bind(model)
    .bind(dim as i64)
    .bind(n)
    .bind(&prefix)
    .fetch_all(db)
    .await?;
    let expected_dim = dim as usize;
    let mut out = HashMap::with_capacity(rows.len());
    for (path, blob) in rows {
        if let Some(vec) = decode_f32_le(&blob, expected_dim) {
            out.insert(path, vec);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- AiEngine

type QueryCacheKey = (String, u32, String);
type QueryCacheMap = HashMap<QueryCacheKey, (Instant, Vec<f32>)>;

pub struct AiEngine {
    http: reqwest::Client,
    http_local: reqwest::Client,
    caption_jobs: Arc<Mutex<HashMap<i64, AiJobStatus>>>,
    embed_jobs: Arc<Mutex<HashMap<i64, AiJobStatus>>>,
    query_cache: Arc<Mutex<QueryCacheMap>>,
    search_rl: Arc<Mutex<HashMap<String, VecDeque<Instant>>>>,
    search_rpm: usize,
}

impl Default for AiEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AiEngine {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let http_local = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let search_rpm = std::env::var("DRIVEHUB_GALLERY_SEARCH_RPM")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_SEARCH_RPM)
            .clamp(5, 1000);
        Self {
            http,
            http_local,
            caption_jobs: Arc::new(Mutex::new(HashMap::new())),
            embed_jobs: Arc::new(Mutex::new(HashMap::new())),
            query_cache: Arc::new(Mutex::new(HashMap::new())),
            search_rl: Arc::new(Mutex::new(HashMap::new())),
            search_rpm,
        }
    }

    fn client_for(&self, url: &str) -> &reqwest::Client {
        if is_loopback_url(url) {
            &self.http_local
        } else {
            &self.http
        }
    }

    /// Sliding-window per-IP rate limiter for anonymous gallery search.
    pub fn check_search_rate_limit(&self, ip: &str) -> bool {
        let now = Instant::now();
        let mut map = self.search_rl.lock().unwrap();
        let key = if ip.is_empty() { "unknown" } else { ip };
        let q = map.entry(key.to_string()).or_default();
        while let Some(&front) = q.front() {
            if now.duration_since(front) > SEARCH_RL_WINDOW {
                q.pop_front();
            } else {
                break;
            }
        }
        if q.len() >= self.search_rpm {
            return false;
        }
        q.push_back(now);
        // Periodically keep map bounded.
        if map.len() > 2048 {
            map.retain(|_, v| {
                v.back()
                    .is_some_and(|t| now.duration_since(*t) <= SEARCH_RL_WINDOW)
            });
        }
        true
    }

    pub fn clear_query_cache(&self) {
        self.query_cache.lock().unwrap().clear();
    }

    pub fn caption_job_status(&self, gallery_id: i64) -> AiJobStatus {
        self.caption_jobs
            .lock()
            .unwrap()
            .get(&gallery_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn embed_job_status(&self, gallery_id: i64) -> AiJobStatus {
        self.embed_jobs
            .lock()
            .unwrap()
            .get(&gallery_id)
            .cloned()
            .unwrap_or_default()
    }

    async fn post_json_with_retry(
        &self,
        url: &str,
        auth_header: (&str, &str),
        body: &Value,
        secret_to_redact: Option<&str>,
    ) -> ApiResult<Value> {
        let client = self.client_for(url);
        let backoffs_ms = [250u64, 750u64, 1500u64];
        let mut last_err: Option<ApiError> = None;

        for attempt in 0..=backoffs_ms.len() {
            let res = client
                .post(url)
                .header(auth_header.0, auth_header.1)
                .json(body)
                .send()
                .await;

            match res {
                Ok(resp) => {
                    let status = resp.status();
                    if status.is_success() {
                        return resp.json::<Value>().await.map_err(|e| {
                            ApiError(
                                StatusCode::BAD_GATEWAY,
                                format!("invalid JSON from AI provider: {e}"),
                            )
                        });
                    }
                    let text = resp.text().await.unwrap_or_default();
                    let snippet = sanitize_err_snippet(&text, secret_to_redact);
                    let retryable =
                        status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
                    let err = ApiError(
                        StatusCode::BAD_GATEWAY,
                        format!("AI provider HTTP {}: {}", status.as_u16(), snippet),
                    );
                    if !retryable || attempt == backoffs_ms.len() {
                        return Err(err);
                    }
                    last_err = Some(err);
                }
                Err(e) => {
                    let err = ApiError(
                        StatusCode::BAD_GATEWAY,
                        format!("AI provider request failed: {e}"),
                    );
                    if attempt == backoffs_ms.len() {
                        return Err(err);
                    }
                    last_err = Some(err);
                }
            }
            tokio::time::sleep(Duration::from_millis(backoffs_ms[attempt])).await;
        }
        Err(last_err.unwrap_or_else(|| {
            ApiError(StatusCode::BAD_GATEWAY, "AI provider request failed".into())
        }))
    }

    /// Generates `{ title, caption, tags }` for a 480px JPEG thumbnail using the configured vision provider.
    pub async fn generate_caption(
        &self,
        cfg: &ResolvedAiConfig,
        jpeg_bytes: &[u8],
        style_override: Option<&str>,
    ) -> ApiResult<VisionCaptionResult> {
        let style = match style_override {
            Some(s) => {
                let t = s.trim();
                if !ALLOWED_VISION_STYLES.contains(&t) {
                    return Err(ApiError::bad(format!(
                        "style must be one of {}",
                        ALLOWED_VISION_STYLES.join("|")
                    )));
                }
                t
            }
            None => cfg.vision_style.as_str(),
        };
        let prompt = build_vision_prompt(style, &cfg.vision_custom_prompt);
        let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg_bytes);

        if cfg.vision_provider == "openai_compatible" {
            let api_key = cfg.openai_api_key.as_deref().ok_or_else(|| {
                ApiError::bad("OpenAI-compatible vision API key is not configured")
            })?;
            if cfg.openai_base_url.is_empty() || cfg.openai_vision_model.is_empty() {
                return Err(ApiError::bad(
                    "OpenAI-compatible base_url and vision_model must be configured",
                ));
            }
            let url = if cfg.openai_base_url.ends_with("/v1") {
                format!("{}/chat/completions", cfg.openai_base_url)
            } else {
                format!("{}/v1/chat/completions", cfg.openai_base_url)
            };
            let body = json!({
                "model": cfg.openai_vision_model,
                "messages": [{
                    "role": "user",
                    "content": [
                        { "type": "text", "text": prompt },
                        { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{b64}") } }
                    ]
                }],
                "response_format": { "type": "json_object" },
                "temperature": 0.4
            });
            let bearer = format!("Bearer {api_key}");
            let resp = self
                .post_json_with_retry(&url, ("authorization", &bearer), &body, Some(api_key))
                .await?;
            let content = resp["choices"][0]["message"]["content"]
                .as_str()
                .map(String::from)
                .or_else(|| {
                    resp["choices"][0]["message"]["content"]
                        .as_array()
                        .map(|parts| {
                            parts
                                .iter()
                                .filter_map(|p| p["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                })
                .ok_or_else(|| {
                    ApiError(
                        StatusCode::BAD_GATEWAY,
                        "OpenAI-compatible vision response missing content".into(),
                    )
                })?;
            return parse_vision_json(&content);
        }

        // Default: Google Gemini API
        let api_key = cfg
            .gemini_api_key
            .as_deref()
            .ok_or_else(|| ApiError::bad("Gemini API key is not configured"))?;
        let url = format!(
            "{}/v1beta/models/{}:generateContent",
            cfg.gemini_base_url, cfg.vision_model
        );
        let body = json!({
            "contents": [{
                "parts": [
                    { "text": prompt },
                    { "inline_data": { "mime_type": "image/jpeg", "data": b64 } }
                ]
            }],
            "generationConfig": {
                "responseMimeType": "application/json",
                "temperature": 0.4
            }
        });
        let resp = self
            .post_json_with_retry(&url, ("x-goog-api-key", api_key), &body, Some(api_key))
            .await?;

        let parts = resp["candidates"][0]["content"]["parts"]
            .as_array()
            .ok_or_else(|| {
                ApiError(
                    StatusCode::BAD_GATEWAY,
                    "Gemini vision response missing candidates content parts".into(),
                )
            })?;
        let text = parts
            .iter()
            .filter(|p| p["thought"].as_bool() != Some(true))
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        parse_vision_json(&text)
    }

    fn extract_embedding_vec(resp: &Value) -> ApiResult<Vec<f32>> {
        let vals = resp["embedding"]["values"].as_array().ok_or_else(|| {
            ApiError(
                StatusCode::BAD_GATEWAY,
                "Gemini embedContent response missing embedding.values".into(),
            )
        })?;
        let mut raw = Vec::with_capacity(vals.len());
        for v in vals {
            let f = v.as_f64().ok_or_else(|| {
                ApiError(
                    StatusCode::BAD_GATEWAY,
                    "Gemini embedContent returned non-numeric value".into(),
                )
            })?;
            raw.push(f as f32);
        }
        l2_normalize(&raw)
    }

    /// Computes an L2-normalized multimodal image embedding via `gemini-embedding-2`.
    pub async fn embed_image(
        &self,
        cfg: &ResolvedAiConfig,
        jpeg_bytes: &[u8],
    ) -> ApiResult<Vec<f32>> {
        let api_key = cfg
            .gemini_api_key
            .as_deref()
            .ok_or_else(|| ApiError::bad("Gemini API key is not configured"))?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg_bytes);
        let url = format!(
            "{}/v1beta/models/{}:embedContent",
            cfg.gemini_base_url, cfg.embed_model
        );
        let body = json!({
            "content": {
                "parts": [{
                    "inline_data": {
                        "mime_type": "image/jpeg",
                        "data": b64
                    }
                }]
            },
            "outputDimensionality": cfg.embed_dim
        });
        let resp = self
            .post_json_with_retry(&url, ("x-goog-api-key", api_key), &body, Some(api_key))
            .await?;
        Self::extract_embedding_vec(&resp)
    }

    /// Computes an L2-normalized text query embedding with an in-memory TTL cache (128 items / 10m).
    pub async fn embed_text_cached(
        &self,
        cfg: &ResolvedAiConfig,
        query: &str,
    ) -> ApiResult<Vec<f32>> {
        let norm_q = query.trim().to_lowercase();
        let cache_key = (cfg.embed_model.clone(), cfg.embed_dim, norm_q.clone());
        {
            let mut cache = self.query_cache.lock().unwrap();
            if let Some((ts, vec)) = cache.get(&cache_key) {
                if ts.elapsed() <= QUERY_CACHE_TTL {
                    return Ok(vec.clone());
                }
                cache.remove(&cache_key);
            }
        }

        let vec = self.embed_text_uncached(cfg, query.trim()).await?;

        {
            let mut cache = self.query_cache.lock().unwrap();
            let now = Instant::now();
            cache.retain(|_, (ts, _)| now.duration_since(*ts) <= QUERY_CACHE_TTL);
            if cache.len() >= QUERY_CACHE_MAX {
                if let Some(oldest_key) = cache
                    .iter()
                    .min_by_key(|(_, (ts, _))| *ts)
                    .map(|(k, _)| k.clone())
                {
                    cache.remove(&oldest_key);
                }
            }
            cache.insert(cache_key, (now, vec.clone()));
        }
        Ok(vec)
    }

    async fn embed_text_uncached(&self, cfg: &ResolvedAiConfig, text: &str) -> ApiResult<Vec<f32>> {
        let api_key = cfg
            .gemini_api_key
            .as_deref()
            .ok_or_else(|| ApiError::bad("Gemini API key is not configured"))?;
        let url = format!(
            "{}/v1beta/models/{}:embedContent",
            cfg.gemini_base_url, cfg.embed_model
        );
        let body = json!({
            "content": {
                "parts": [{ "text": text }]
            },
            "outputDimensionality": cfg.embed_dim
        });
        let resp = self
            .post_json_with_retry(&url, ("x-goog-api-key", api_key), &body, Some(api_key))
            .await?;
        Self::extract_embedding_vec(&resp)
    }

    /// Probes both Vision and Embedding endpoints concurrently and reports latency & status.
    pub async fn test_connectivity(&self, cfg: &ResolvedAiConfig) -> AiTestResp {
        let vision_fut = async {
            let model = cfg.active_vision_model().to_string();
            let provider = cfg.vision_provider.clone();
            if !cfg.vision_configured() {
                return AiVisionTestResult {
                    ok: false,
                    provider,
                    model,
                    latency_ms: 0,
                    error: Some("Vision provider or API key is not configured".into()),
                };
            }
            let probe_jpg = tiny_probe_jpeg();
            let t0 = Instant::now();
            match self
                .generate_caption(cfg, &probe_jpg, Some("concise"))
                .await
            {
                Ok(_) => AiVisionTestResult {
                    ok: true,
                    provider,
                    model,
                    latency_ms: t0.elapsed().as_millis() as u64,
                    error: None,
                },
                Err(e) => AiVisionTestResult {
                    ok: false,
                    provider,
                    model,
                    latency_ms: t0.elapsed().as_millis() as u64,
                    error: Some(e.1),
                },
            }
        };

        let embed_fut = async {
            let model = cfg.embed_model.clone();
            let provider = cfg.embed_provider.clone();
            if !cfg.embedding_configured() {
                return AiEmbedTestResult {
                    ok: false,
                    provider,
                    model,
                    dim: None,
                    latency_ms: 0,
                    error: Some("Embedding provider or Gemini API key is not configured".into()),
                };
            }
            let t0 = Instant::now();
            match self
                .embed_text_uncached(cfg, "drivehub connectivity test")
                .await
            {
                Ok(v) => AiEmbedTestResult {
                    ok: true,
                    provider,
                    model,
                    dim: Some(v.len()),
                    latency_ms: t0.elapsed().as_millis() as u64,
                    error: None,
                },
                Err(e) => AiEmbedTestResult {
                    ok: false,
                    provider,
                    model,
                    dim: None,
                    latency_ms: t0.elapsed().as_millis() as u64,
                    error: Some(e.1),
                },
            }
        };

        let (vision, embedding) = tokio::join!(vision_fut, embed_fut);
        AiTestResp { vision, embedding }
    }

    /// Starts (or returns status of an already-running) background batch AI caption job.
    /// Concurrency limit: 2. Default skips photos with existing `ai_caption`.
    pub fn start_caption_batch(
        &self,
        st: AppState,
        g: GalleryRow,
        cfg: ResolvedAiConfig,
        style_override: Option<String>,
        overwrite_existing: bool,
    ) -> AiJobStatus {
        let gid = g.id;
        {
            let mut m = self.caption_jobs.lock().unwrap();
            if let Some(cur) = m.get(&gid) {
                if cur.running {
                    return cur.clone();
                }
            }
            m.insert(
                gid,
                AiJobStatus {
                    running: true,
                    total: 0,
                    done: 0,
                    skipped: 0,
                    failed: 0,
                    last_error: None,
                },
            );
        }

        let jobs = self.caption_jobs.clone();
        tokio::spawn(async move {
            let entries = match super::scan_gallery_entries(&st, &g).await {
                Ok(v) => v,
                Err(e) => {
                    let mut m = jobs.lock().unwrap();
                    if let Some(s) = m.get_mut(&gid) {
                        s.running = false;
                        s.last_error = Some(e.1);
                    }
                    return;
                }
            };

            let root_trim = g.root_path.trim_end_matches('/').to_string();
            let prefix = format!("{root_trim}/");
            let n = prefix.chars().count() as i64;
            let meta_rows: Vec<(String, i64, Option<String>)> = sqlx::query_as(
                "SELECT path, hidden, ai_caption FROM photo_meta WHERE substr(path, 1, ?) = ?",
            )
            .bind(n)
            .bind(&prefix)
            .fetch_all(&st.db)
            .await
            .unwrap_or_default();
            let meta_map: HashMap<String, (bool, bool)> = meta_rows
                .into_iter()
                .map(|(p, hidden, cap)| {
                    let has_cap = cap.as_deref().is_some_and(|c| !c.trim().is_empty());
                    (p, (hidden != 0, has_cap))
                })
                .collect();

            let visible_entries: Vec<(String, Entry)> = entries
                .iter()
                .filter(|(rel, _)| {
                    let real = format!("{root_trim}/{rel}");
                    !meta_map.get(&real).is_some_and(|(hidden, _)| *hidden)
                })
                .cloned()
                .collect();
            let total = visible_entries.len();
            {
                let mut m = jobs.lock().unwrap();
                if let Some(s) = m.get_mut(&gid) {
                    s.total = total;
                }
            }

            let root_no_slash = g.root_path.trim_start_matches('/');
            let Ok((mount, base_rel)) = st.vfs.resolve_in(root_no_slash, false) else {
                let mut m = jobs.lock().unwrap();
                if let Some(s) = m.get_mut(&gid) {
                    s.running = false;
                    s.failed = total;
                    s.last_error = Some("failed to resolve gallery mount".into());
                }
                return;
            };

            let model_name = cfg.active_vision_model().to_string();
            let cfg = Arc::new(cfg);
            let jobs_c = jobs.clone();
            let st_c = st.clone();
            let style_c = style_override;
            let meta_map = Arc::new(meta_map);

            stream::iter(visible_entries)
                .map(|(rel, entry)| {
                    let st = st_c.clone();
                    let mount = mount.clone();
                    let cfg = cfg.clone();
                    let jobs = jobs_c.clone();
                    let style = style_c.clone();
                    let model_name = model_name.clone();
                    let meta_map = meta_map.clone();
                    let real_path = format!("{root_trim}/{rel}");
                    let driver_rel = if base_rel.is_empty() {
                        rel
                    } else {
                        format!("{base_rel}/{rel}")
                    };
                    async move {
                        if !overwrite_existing
                            && meta_map
                                .get(&real_path)
                                .is_some_and(|(_, has_cap)| *has_cap)
                        {
                            let mut m = jobs.lock().unwrap();
                            if let Some(s) = m.get_mut(&gid) {
                                s.skipped += 1;
                            }
                            return;
                        }
                        let res = async {
                            let jpeg = st
                                .gallery
                                .get_or_create_thumb_jpeg(
                                    &st,
                                    &real_path,
                                    &mount,
                                    &driver_rel,
                                    &entry,
                                )
                                .await?;
                            let cap = st
                                .gallery
                                .ai
                                .generate_caption(&cfg, &jpeg, style.as_deref())
                                .await?;
                            upsert_ai_caption(&st.db, &real_path, &entry, &model_name, &cap)
                                .await
                                .map_err(ApiError::from)?;
                            Ok::<(), ApiError>(())
                        }
                        .await;
                        let mut m = jobs.lock().unwrap();
                        if let Some(s) = m.get_mut(&gid) {
                            match res {
                                Ok(()) => s.done += 1,
                                Err(e) => {
                                    s.failed += 1;
                                    s.last_error = Some(e.1);
                                }
                            }
                        }
                    }
                })
                .buffer_unordered(2)
                .collect::<Vec<()>>()
                .await;

            let mut m = jobs.lock().unwrap();
            if let Some(s) = m.get_mut(&gid) {
                s.running = false;
            }
        });

        self.caption_job_status(gid)
    }

    /// Starts (or returns status of an already-running) background batch multimodal embedding job.
    /// Concurrency limit: 3. Default skips photos with matching `(model, dim, source_sig)`.
    pub fn start_embed_batch(
        &self,
        st: AppState,
        g: GalleryRow,
        cfg: ResolvedAiConfig,
        force: bool,
    ) -> AiJobStatus {
        let gid = g.id;
        {
            let mut m = self.embed_jobs.lock().unwrap();
            if let Some(cur) = m.get(&gid) {
                if cur.running {
                    return cur.clone();
                }
            }
            m.insert(
                gid,
                AiJobStatus {
                    running: true,
                    total: 0,
                    done: 0,
                    skipped: 0,
                    failed: 0,
                    last_error: None,
                },
            );
        }

        let jobs = self.embed_jobs.clone();
        tokio::spawn(async move {
            let entries = match super::scan_gallery_entries(&st, &g).await {
                Ok(v) => v,
                Err(e) => {
                    let mut m = jobs.lock().unwrap();
                    if let Some(s) = m.get_mut(&gid) {
                        s.running = false;
                        s.last_error = Some(e.1);
                    }
                    return;
                }
            };

            let root_trim = g.root_path.trim_end_matches('/').to_string();
            let prefix = format!("{root_trim}/");
            let n = prefix.chars().count() as i64;
            let hidden_paths: HashSet<String> = sqlx::query_scalar(
                "SELECT path FROM photo_meta WHERE hidden != 0 AND substr(path, 1, ?) = ?",
            )
            .bind(n)
            .bind(&prefix)
            .fetch_all(&st.db)
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();

            let visible_entries: Vec<(String, Entry)> = entries
                .iter()
                .filter(|(rel, _)| !hidden_paths.contains(&format!("{root_trim}/{rel}")))
                .cloned()
                .collect();
            let total = visible_entries.len();
            {
                let mut m = jobs.lock().unwrap();
                if let Some(s) = m.get_mut(&gid) {
                    s.total = total;
                }
            }

            let existing_sigs = Arc::new(
                load_gallery_embedding_sigs(&st.db, &g.root_path, &cfg.embed_model, cfg.embed_dim)
                    .await
                    .unwrap_or_default(),
            );

            let root_no_slash = g.root_path.trim_start_matches('/');
            let Ok((mount, base_rel)) = st.vfs.resolve_in(root_no_slash, false) else {
                let mut m = jobs.lock().unwrap();
                if let Some(s) = m.get_mut(&gid) {
                    s.running = false;
                    s.failed = total;
                    s.last_error = Some("failed to resolve gallery mount".into());
                }
                return;
            };

            let cfg = Arc::new(cfg);
            let jobs_c = jobs.clone();
            let st_c = st.clone();

            stream::iter(visible_entries)
                .map(|(rel, entry)| {
                    let st = st_c.clone();
                    let mount = mount.clone();
                    let cfg = cfg.clone();
                    let jobs = jobs_c.clone();
                    let existing_sigs = existing_sigs.clone();
                    let real_path = format!("{root_trim}/{rel}");
                    let driver_rel = if base_rel.is_empty() {
                        rel
                    } else {
                        format!("{base_rel}/{rel}")
                    };
                    async move {
                        let sig = source_sig(&entry);
                        if !force
                            && existing_sigs
                                .get(&real_path)
                                .is_some_and(|old| old.as_deref() == Some(sig.as_str()))
                        {
                            let mut m = jobs.lock().unwrap();
                            if let Some(s) = m.get_mut(&gid) {
                                s.skipped += 1;
                            }
                            return;
                        }
                        let res = async {
                            let jpeg = st
                                .gallery
                                .get_or_create_thumb_jpeg(
                                    &st,
                                    &real_path,
                                    &mount,
                                    &driver_rel,
                                    &entry,
                                )
                                .await?;
                            let vec = st.gallery.ai.embed_image(&cfg, &jpeg).await?;
                            upsert_embedding(
                                &st.db,
                                &real_path,
                                &cfg.embed_model,
                                vec.len() as u32,
                                &vec,
                                &sig,
                            )
                            .await
                            .map_err(ApiError::from)?;
                            Ok::<(), ApiError>(())
                        }
                        .await;
                        let mut m = jobs.lock().unwrap();
                        if let Some(s) = m.get_mut(&gid) {
                            match res {
                                Ok(()) => s.done += 1,
                                Err(e) => {
                                    s.failed += 1;
                                    s.last_error = Some(e.1);
                                }
                            }
                        }
                    }
                })
                .buffer_unordered(3)
                .collect::<Vec<()>>()
                .await;

            let mut m = jobs.lock().unwrap();
            if let Some(s) = m.get_mut(&gid) {
                s.running = false;
            }
        });

        self.embed_job_status(gid)
    }
}

/// Filters semantic score noise and computes hybrid/semantic/keyword hits.
pub fn rank_search_hits(
    items: Vec<PublicPhotoItem>,
    root_path: &str,
    embeddings: &HashMap<String, Vec<f32>>,
    query: &str,
    query_vec: Option<&[f32]>,
    mode_used: &str,
    limit: usize,
) -> Vec<GallerySearchHit> {
    let root_trim = root_path.trim_end_matches('/');
    let mut hits = Vec::new();
    for item in items {
        let real = format!("{root_trim}/{}", item.rel);
        let kw = keyword_score(&item, query);
        let sem = query_vec
            .and_then(|qv| embeddings.get(&real).map(|iv| dot_product(qv, iv)))
            .map(|s| s.clamp(0.0, 1.0));

        let ranked = match mode_used {
            "semantic" => sem
                .filter(|&s| s >= SEMANTIC_MIN_SCORE)
                .map(|s| (s, "semantic")),
            "hybrid" => match (sem.filter(|&s| s >= SEMANTIC_MIN_SCORE), kw > 0.0) {
                (Some(s), true) => {
                    let sv = s * 0.85;
                    let kv = kw * 0.80;
                    Some(((sv.max(kv) + 0.25 * sv.min(kv)).min(1.0), "hybrid"))
                }
                (Some(s), false) => Some((s * 0.85, "semantic")),
                (None, true) => Some((kw * 0.80, "keyword")),
                (None, false) => None,
            },
            _ => (kw > 0.0).then_some((kw, "keyword")),
        };

        if let Some((score, kind)) = ranked {
            hits.push(GallerySearchHit {
                score: (score * 10000.0).round() / 10000.0,
                match_kind: kind.to_string(),
                item,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.item.rel.cmp(&b.item.rel))
    });
    hits.truncate(limit);
    hits
}

/// Ranks similar photos using cosine similarity on stored embeddings (0 external API calls),
/// gracefully falling back to CIE Lab dominant-color distance when vectors are absent.
pub fn rank_similar_hits(
    items: Vec<PublicPhotoItem>,
    root_path: &str,
    target_rel: &str,
    embeddings: &HashMap<String, Vec<f32>>,
    limit: usize,
) -> (String, Vec<GallerySimilarHit>) {
    let root_trim = root_path.trim_end_matches('/');
    let target_real = format!("{root_trim}/{target_rel}");
    let target_color = items
        .iter()
        .find(|it| it.rel == target_rel)
        .and_then(|it| it.dominant_color.clone());

    let target_vec = embeddings.get(&target_real);
    let has_other_vec = target_vec.is_some()
        && items.iter().any(|it| {
            it.rel != target_rel && embeddings.contains_key(&format!("{root_trim}/{}", it.rel))
        });

    let mut hits = Vec::new();
    let method = if let (Some(tv), true) = (target_vec, has_other_vec) {
        for item in items {
            if item.rel == target_rel {
                continue;
            }
            let real = format!("{root_trim}/{}", item.rel);
            let Some(ov) = embeddings.get(&real) else {
                continue;
            };
            let score = dot_product(tv, ov).clamp(0.0, 1.0);
            hits.push(GallerySimilarHit {
                score: (score * 10000.0).round() / 10000.0,
                item,
            });
        }
        "embedding".to_string()
    } else {
        for item in items {
            if item.rel == target_rel {
                continue;
            }
            let score = color_similarity(target_color.as_deref(), item.dominant_color.as_deref());
            hits.push(GallerySimilarHit {
                score: (score * 10000.0).round() / 10000.0,
                item,
            });
        }
        "color_fallback".to_string()
    };

    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.item.rel.cmp(&b.item.rel))
    });
    hits.truncate(limit);
    (method, hits)
}
