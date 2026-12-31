//! AI engine for DriveHub creative galleries & AI Center (RHEA-334 / RHEA-778):
//! - Multi-provider runtime configuration in SQLite `meta` (`ai.*`) with AES-256-GCM encryption & env fallback
//! - Live upstream model discovery (Gemini, OpenAI-compatible, Anthropic, Ollama) with 5m cache & fallback
//! - Vision captioning (Gemini, OpenAI-compatible, Anthropic, Ollama) & generic Embeddings (Gemini, OpenAI-compatible, Ollama)
//! - Token / latency / cost accounting in `ai_usage_logs` with daily & monthly budget circuit breaking
//! - Background batch caption & embedding workers, query embedding cache, search rate limiting & Lab fallback.
use crate::auth::now;
use crate::error::{ApiError, ApiResult};
use crate::gallery::ai_catalog::{
    build_price_table_view, estimate_cost_usd, fetch_provider_models, find_provider,
    is_valid_embed_provider, is_valid_vision_provider, normalize_openai_v1_url, ModelListCache,
    ProviderProtocol, PROVIDER_TEMPLATES,
};
use crate::gallery::ai_usage::{
    check_budget_block_reason, record_usage_log, NewUsageLog, TokenUsage,
};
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
use std::sync::atomic::{AtomicBool, Ordering};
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

pub const ALLOWED_VISION_PROVIDERS: &[&str] = &[
    "gemini",
    "openai",
    "anthropic",
    "deepseek",
    "qwen",
    "siliconflow",
    "openrouter",
    "ollama",
    "openai_compatible",
];
pub const ALLOWED_VISION_STYLES: &[&str] = &["editorial", "diary", "concise"];
pub const ALLOWED_EMBED_PROVIDERS: &[&str] = &[
    "gemini",
    "openai",
    "deepseek",
    "qwen",
    "siliconflow",
    "openrouter",
    "ollama",
    "openai_compatible",
];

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

const K_BUDGET_DAILY_USD: &str = "ai.budget_daily_usd";
const K_BUDGET_MONTHLY_USD: &str = "ai.budget_monthly_usd";
const K_BUDGET_ALERT_PCT: &str = "ai.budget_alert_pct";
const K_BUDGET_HARD_STOP: &str = "ai.budget_hard_stop";
const K_MODEL_PRICES_JSON: &str = "ai.model_prices_json";

const K_FILM_PROVIDER: &str = "ai.film.provider";
const K_FILM_MODEL: &str = "ai.film.model";
const K_FILM_DIRECTOR_THINKING: &str = "ai.film.director_thinking_level";
const K_FILM_VISION_THINKING: &str = "ai.film.vision_thinking_level";
const K_FILM_COPY_THINKING: &str = "ai.film.copy_thinking_level";
const K_FILM_MUSIC_PROVIDER: &str = "ai.film.music_provider";
const K_FILM_MUSIC_MODEL: &str = "ai.film.music_model";
const K_FILM_MUSIC_API_REVISION: &str = "ai.film.music_api_revision";
const K_FILM_MUSIC_PRICE_USD: &str = "ai.film.music_price_per_call_usd";

pub const ALLOWED_THINKING_LEVELS: &[&str] = &["none", "low", "medium", "high"];
pub const DEFAULT_FILM_MUSIC_PROVIDER: &str = "gemini";
pub const DEFAULT_FILM_MUSIC_MODEL: &str = "lyria-4";
pub const DEFAULT_FILM_MUSIC_API_REVISION: &str = "2026-05-20";
pub const DEFAULT_FILM_MUSIC_PRICE_USD: f64 = 0.10;

fn provider_key_meta(id: &str) -> String {
    match id {
        "gemini" => K_GEMINI_API_KEY.to_string(),
        "openai_compatible" => K_OPENAI_API_KEY.to_string(),
        other => format!("ai.provider.{other}.api_key"),
    }
}

fn provider_base_url_meta(id: &str) -> String {
    match id {
        "gemini" => K_GEMINI_BASE_URL.to_string(),
        "openai_compatible" => K_OPENAI_BASE_URL.to_string(),
        other => format!("ai.provider.{other}.base_url"),
    }
}

#[derive(Clone)]
pub struct ResolvedProviderCred {
    pub id: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub key_source: String,
}

impl fmt::Debug for ResolvedProviderCred {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedProviderCred")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("key_source", &self.key_source)
            .finish()
    }
}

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
    pub providers: HashMap<String, ResolvedProviderCred>,
    pub budget: AiBudgetConfig,
    pub price_overrides: HashMap<String, AiModelPriceOverride>,
    pub film: AiFilmConfig,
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
            .field("providers", &self.providers)
            .field("budget", &self.budget)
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

pub fn validate_base_url(raw: &str, field: &str) -> ApiResult<String> {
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
            .filter(|s| is_valid_vision_provider(s))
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
            .filter(|s| is_valid_embed_provider(s))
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

        // Load per-provider credential pool (backward-compatible with gemini & openai_compatible).
        let mut providers = HashMap::with_capacity(PROVIDER_TEMPLATES.len());
        for tmpl in PROVIDER_TEMPLATES {
            let cred = match tmpl.id {
                "gemini" => ResolvedProviderCred {
                    id: "gemini".to_string(),
                    base_url: gemini_base_url.clone(),
                    api_key: gemini_api_key.clone(),
                    key_source: gemini_key_source.clone(),
                },
                "openai_compatible" => ResolvedProviderCred {
                    id: "openai_compatible".to_string(),
                    base_url: openai_base_url.clone(),
                    api_key: openai_api_key.clone(),
                    key_source: openai_key_source.clone(),
                },
                id => {
                    let meta_key = provider_key_meta(id);
                    let meta_url = provider_base_url_meta(id);
                    let db_key = get_secret_meta(db, crypto, &meta_key).await?;
                    let (api_key, key_source) = if let Some(k) = db_key {
                        (Some(k), "db".to_string())
                    } else if let Some(k) = non_empty_env(tmpl.env_keys) {
                        (Some(k), "env".to_string())
                    } else if id == "openai" && openai_api_key.is_some() {
                        (openai_api_key.clone(), openai_key_source.clone())
                    } else {
                        (None, "none".to_string())
                    };
                    let base_url = get_meta(db, &meta_url)
                        .await?
                        .map(|s| s.trim().trim_end_matches('/').to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| tmpl.default_base_url.to_string());
                    ResolvedProviderCred {
                        id: id.to_string(),
                        base_url,
                        api_key,
                        key_source,
                    }
                }
            };
            providers.insert(tmpl.id.to_string(), cred);
        }

        // Load budget & pricing config.
        let daily_limit_usd = get_meta(db, K_BUDGET_DAILY_USD)
            .await?
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0);
        let monthly_limit_usd = get_meta(db, K_BUDGET_MONTHLY_USD)
            .await?
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0);
        let alert_threshold_pct = get_meta(db, K_BUDGET_ALERT_PCT)
            .await?
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(|v| v.clamp(1, 100))
            .unwrap_or(80);
        let hard_stop = get_meta(db, K_BUDGET_HARD_STOP)
            .await?
            .map(|s| s.trim() != "false")
            .unwrap_or(true);
        let budget = AiBudgetConfig {
            daily_limit_usd,
            monthly_limit_usd,
            alert_threshold_pct,
            hard_stop,
        };

        let price_overrides: HashMap<String, AiModelPriceOverride> =
            get_meta(db, K_MODEL_PRICES_JSON)
                .await?
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();

        // Load film AI & music composition configuration.
        let film_provider = get_meta(db, K_FILM_PROVIDER)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && is_valid_vision_provider(s));
        let film_model = get_meta(db, K_FILM_MODEL)
            .await?
            .map(|s| s.trim().trim_start_matches("models/").to_string())
            .filter(|s| !s.is_empty());
        let director_thinking_level = get_meta(db, K_FILM_DIRECTOR_THINKING)
            .await?
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| ALLOWED_THINKING_LEVELS.contains(&s.as_str()))
            .unwrap_or_else(|| "low".to_string());
        let vision_thinking_level = get_meta(db, K_FILM_VISION_THINKING)
            .await?
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| ALLOWED_THINKING_LEVELS.contains(&s.as_str()))
            .unwrap_or_else(|| "low".to_string());
        let copy_thinking_level = get_meta(db, K_FILM_COPY_THINKING)
            .await?
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| ALLOWED_THINKING_LEVELS.contains(&s.as_str()))
            .unwrap_or_else(|| "medium".to_string());
        let music_provider = get_meta(db, K_FILM_MUSIC_PROVIDER)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| find_provider(s).is_some())
            .unwrap_or_else(|| DEFAULT_FILM_MUSIC_PROVIDER.to_string());
        let music_model = get_meta(db, K_FILM_MUSIC_MODEL)
            .await?
            .map(|s| s.trim().trim_start_matches("models/").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_FILM_MUSIC_MODEL.to_string());
        let music_api_revision = get_meta(db, K_FILM_MUSIC_API_REVISION)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_FILM_MUSIC_API_REVISION.to_string());
        let music_price_per_call_usd = get_meta(db, K_FILM_MUSIC_PRICE_USD)
            .await?
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(DEFAULT_FILM_MUSIC_PRICE_USD);

        let mut cfg = Self {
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
            providers,
            budget,
            price_overrides,
            film: AiFilmConfig {
                provider: film_provider,
                model: film_model,
                director_thinking_level,
                vision_thinking_level,
                copy_thinking_level,
                music_provider,
                music_model,
                music_api_revision,
                music_price_per_call_usd,
                configured: false,
                music_configured: false,
            },
        };
        cfg.film.configured = cfg.film_configured();
        cfg.film.music_configured = cfg.film_music_configured();
        Ok(cfg)
    }

    pub async fn apply(
        db: &SqlitePool,
        crypto: &MasterKey,
        p: &AiSettingsPatch,
    ) -> ApiResult<Self> {
        let mut effective_vision_provider = get_meta(db, K_VISION_PROVIDER)
            .await?
            .map(|s| s.trim().to_string())
            .filter(|s| is_valid_vision_provider(s))
            .unwrap_or_else(|| DEFAULT_VISION_PROVIDER.to_string());

        if let Some(vp) = &p.vision_provider {
            let v = vp.trim();
            if !is_valid_vision_provider(v) {
                return Err(ApiError::bad(format!(
                    "vision_provider must be one of {}",
                    ALLOWED_VISION_PROVIDERS.join("|")
                )));
            }
            set_meta(db, K_VISION_PROVIDER, v).await?;
            effective_vision_provider = v.to_string();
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
            if effective_vision_provider == "openai_compatible" && p.openai_vision_model.is_none() {
                set_meta(db, K_OPENAI_VISION_MODEL, &valid).await?;
            }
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
            if !is_valid_embed_provider(v) {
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

        // Per-provider credential pool patch.
        if let Some(prov_map) = &p.providers {
            for (pid, patch) in prov_map {
                let id = pid.trim();
                if find_provider(id).is_none() {
                    return Err(ApiError::bad(format!("unknown AI provider '{id}'")));
                }
                let url_key = provider_base_url_meta(id);
                let secret_key = provider_key_meta(id);
                if let Some(u) = &patch.base_url {
                    let trimmed = u.trim();
                    if trimmed.is_empty() {
                        delete_meta(db, &url_key).await?;
                    } else {
                        let valid =
                            validate_base_url(trimmed, &format!("providers.{id}.base_url"))?;
                        set_meta(db, &url_key, &valid).await?;
                    }
                }
                if patch.clear_api_key == Some(true) {
                    delete_meta(db, &secret_key).await?;
                } else if let Some(k) = &patch.api_key {
                    let trimmed = k.trim();
                    if !trimmed.is_empty() {
                        set_secret_meta(db, crypto, &secret_key, trimmed).await?;
                    }
                }
            }
        }

        // Budget patch.
        if let Some(bp) = &p.budget {
            if bp.clear_daily_limit == Some(true) {
                delete_meta(db, K_BUDGET_DAILY_USD).await?;
            } else if let Some(v) = bp.daily_limit_usd {
                if !v.is_finite() {
                    return Err(ApiError::bad("daily_limit_usd must be a finite number"));
                }
                if v <= 0.0 {
                    delete_meta(db, K_BUDGET_DAILY_USD).await?;
                } else {
                    set_meta(db, K_BUDGET_DAILY_USD, &format!("{v:.6}")).await?;
                }
            }
            if bp.clear_monthly_limit == Some(true) {
                delete_meta(db, K_BUDGET_MONTHLY_USD).await?;
            } else if let Some(v) = bp.monthly_limit_usd {
                if !v.is_finite() {
                    return Err(ApiError::bad("monthly_limit_usd must be a finite number"));
                }
                if v <= 0.0 {
                    delete_meta(db, K_BUDGET_MONTHLY_USD).await?;
                } else {
                    set_meta(db, K_BUDGET_MONTHLY_USD, &format!("{v:.6}")).await?;
                }
            }
            if let Some(pct) = bp.alert_threshold_pct {
                if !(1..=100).contains(&pct) {
                    return Err(ApiError::bad(
                        "alert_threshold_pct must be between 1 and 100",
                    ));
                }
                set_meta(db, K_BUDGET_ALERT_PCT, &pct.to_string()).await?;
            }
            if let Some(hs) = bp.hard_stop {
                set_meta(db, K_BUDGET_HARD_STOP, if hs { "true" } else { "false" }).await?;
            }
        }

        // Pricing overrides patch.
        if p.reset_model_price_overrides == Some(true) {
            delete_meta(db, K_MODEL_PRICES_JSON).await?;
        } else if let Some(ov) = &p.model_price_overrides {
            let mut merged: HashMap<String, AiModelPriceOverride> =
                get_meta(db, K_MODEL_PRICES_JSON)
                    .await?
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
            for (model, price) in ov {
                let m = clean_model_name(model)?;
                if !price.input_per_1m_usd.is_finite()
                    || !price.output_per_1m_usd.is_finite()
                    || price.input_per_1m_usd < 0.0
                    || price.output_per_1m_usd < 0.0
                {
                    return Err(ApiError::bad(
                        "model prices must be non-negative finite numbers",
                    ));
                }
                merged.insert(m, price.clone());
            }
            let encoded = serde_json::to_string(&merged).unwrap_or_else(|_| "{}".into());
            set_meta(db, K_MODEL_PRICES_JSON, &encoded).await?;
        }

        // Film AI & music composition config patch.
        if let Some(fp) = &p.film {
            if let Some(prov) = &fp.provider {
                let v = prov.trim();
                if v.is_empty() {
                    delete_meta(db, K_FILM_PROVIDER).await?;
                } else {
                    if !is_valid_vision_provider(v) {
                        return Err(ApiError::bad(format!(
                            "film.provider must be one of {}",
                            ALLOWED_VISION_PROVIDERS.join("|")
                        )));
                    }
                    set_meta(db, K_FILM_PROVIDER, v).await?;
                }
            }
            if let Some(m) = &fp.model {
                let v = m.trim();
                if v.is_empty() {
                    delete_meta(db, K_FILM_MODEL).await?;
                } else {
                    let valid = clean_model_name(v)?;
                    set_meta(db, K_FILM_MODEL, &valid).await?;
                }
            }
            for (field, key, val) in [
                (
                    "film.director_thinking_level",
                    K_FILM_DIRECTOR_THINKING,
                    &fp.director_thinking_level,
                ),
                (
                    "film.vision_thinking_level",
                    K_FILM_VISION_THINKING,
                    &fp.vision_thinking_level,
                ),
                (
                    "film.copy_thinking_level",
                    K_FILM_COPY_THINKING,
                    &fp.copy_thinking_level,
                ),
            ] {
                if let Some(lvl) = val {
                    let norm = lvl.trim().to_ascii_lowercase();
                    if !ALLOWED_THINKING_LEVELS.contains(&norm.as_str()) {
                        return Err(ApiError::bad(format!(
                            "{field} must be one of {}",
                            ALLOWED_THINKING_LEVELS.join("|")
                        )));
                    }
                    set_meta(db, key, &norm).await?;
                }
            }
            if let Some(mp) = &fp.music_provider {
                let v = mp.trim();
                if find_provider(v).is_none() {
                    return Err(ApiError::bad(format!("unknown film.music_provider '{v}'")));
                }
                set_meta(db, K_FILM_MUSIC_PROVIDER, v).await?;
            }
            if let Some(mm) = &fp.music_model {
                let valid = clean_model_name(mm)?;
                set_meta(db, K_FILM_MUSIC_MODEL, &valid).await?;
            }
            if let Some(rev) = &fp.music_api_revision {
                let v = rev.trim();
                if v.is_empty()
                    || v.len() > 32
                    || v.chars().any(|c| c.is_control() || c.is_whitespace())
                {
                    return Err(ApiError::bad(
                        "film.music_api_revision must be 1–32 non-whitespace characters",
                    ));
                }
                set_meta(db, K_FILM_MUSIC_API_REVISION, v).await?;
            }
            if let Some(price) = fp.music_price_per_call_usd {
                if !price.is_finite() || !(0.0..=100.0).contains(&price) {
                    return Err(ApiError::bad(
                        "film.music_price_per_call_usd must be between 0 and 100",
                    ));
                }
                set_meta(db, K_FILM_MUSIC_PRICE_USD, &format!("{price:.6}")).await?;
            }
        }

        Self::load(db, crypto).await
    }

    pub fn provider_cred(&self, id: &str) -> Option<&ResolvedProviderCred> {
        self.providers.get(id)
    }

    pub fn active_vision_model(&self) -> &str {
        if self.vision_provider == "openai_compatible" && !self.openai_vision_model.is_empty() {
            &self.openai_vision_model
        } else {
            &self.vision_model
        }
    }

    pub fn active_film_provider(&self) -> &str {
        self.film
            .provider
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.vision_provider)
    }

    pub fn active_film_model(&self) -> &str {
        self.film
            .model
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.active_vision_model())
    }

    pub fn film_configured(&self) -> bool {
        let provider = self.active_film_provider();
        let model = self.active_film_model();
        if model.is_empty() {
            return false;
        }
        let Some(tmpl) = find_provider(provider) else {
            return false;
        };
        let Some(cred) = self.providers.get(provider) else {
            return false;
        };
        if cred.base_url.is_empty() {
            return false;
        }
        if tmpl.requires_api_key && cred.api_key.is_none() {
            return false;
        }
        true
    }

    pub fn film_music_configured(&self) -> bool {
        let provider = self.film.music_provider.as_str();
        if self.film.music_model.trim().is_empty() {
            return false;
        }
        let Some(tmpl) = find_provider(provider) else {
            return false;
        };
        let Some(cred) = self.providers.get(provider) else {
            return false;
        };
        if cred.base_url.is_empty() {
            return false;
        }
        if tmpl.requires_api_key && cred.api_key.is_none() {
            return false;
        }
        true
    }

    pub fn vision_configured(&self) -> bool {
        let model = self.active_vision_model();
        if model.is_empty() {
            return false;
        }
        let Some(tmpl) = find_provider(&self.vision_provider) else {
            return false;
        };
        let Some(cred) = self.providers.get(&self.vision_provider) else {
            return false;
        };
        if cred.base_url.is_empty() {
            return false;
        }
        if tmpl.requires_api_key && cred.api_key.is_none() {
            return false;
        }
        true
    }

    pub fn embedding_configured(&self) -> bool {
        if self.embed_model.is_empty() {
            return false;
        }
        let Some(tmpl) = find_provider(&self.embed_provider) else {
            return false;
        };
        if !tmpl.supports_embedding {
            return false;
        }
        let Some(cred) = self.providers.get(&self.embed_provider) else {
            return false;
        };
        if cred.base_url.is_empty() {
            return false;
        }
        if tmpl.requires_api_key && cred.api_key.is_none() {
            return false;
        }
        true
    }

    pub fn to_view(&self, stale_embedding_count: usize) -> AiSettingsView {
        let providers = PROVIDER_TEMPLATES
            .iter()
            .map(|tmpl| {
                let cred = self.providers.get(tmpl.id);
                let base_url = cred
                    .map(|c| c.base_url.clone())
                    .unwrap_or_else(|| tmpl.default_base_url.to_string());
                let api_key = cred.and_then(|c| c.api_key.as_deref());
                let key_source = cred
                    .map(|c| c.key_source.clone())
                    .unwrap_or_else(|| "none".to_string());
                AiProviderConfigView {
                    id: tmpl.id.to_string(),
                    display_name: tmpl.display_name.to_string(),
                    protocol: tmpl.protocol.as_str().to_string(),
                    default_base_url: tmpl.default_base_url.to_string(),
                    base_url,
                    has_api_key: api_key.is_some(),
                    key_hint: api_key.map(mask_key_hint),
                    key_source,
                    requires_api_key: tmpl.requires_api_key,
                    supports_vision: tmpl.supports_vision,
                    supports_embedding: tmpl.supports_embedding,
                    default_vision_model: tmpl.default_vision_model.to_string(),
                    default_embed_model: tmpl.default_embed_model.to_string(),
                }
            })
            .collect();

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
            providers,
            budget: self.budget.clone(),
            model_prices: build_price_table_view(&self.price_overrides),
            stale_embedding_count,
            film: self.film.clone(),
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

/// Builds rich descriptive text for text-only embedding providers (OpenAI-compatible / Ollama).
pub fn build_photo_embed_text(rel: &str, name: &str, meta: Option<&PhotoMetaRow>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(m) = meta {
        if let Some(t) = m
            .user_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(t.to_string());
        } else if let Some(t) = m
            .ai_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(t.to_string());
        }
        if let Some(c) = m
            .user_caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(c.to_string());
        } else if let Some(c) = m
            .ai_caption
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(c.to_string());
        }
        let tags = parse_ai_tags(m.ai_tags.as_deref());
        if !tags.is_empty() {
            parts.push(tags.join(", "));
        }
        if let Some(loc) = m
            .location_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(loc.to_string());
        }
    }
    if let Some((dir, _)) = rel.rsplit_once('/') {
        if !dir.is_empty() {
            parts.push(dir.replace('/', " "));
        }
    }
    let clean_name = name
        .rsplit_once('.')
        .map(|(base, _)| base)
        .unwrap_or(name)
        .replace(['_', '-'], " ");
    if !clean_name.trim().is_empty() {
        parts.push(clean_name.trim().to_string());
    }
    if parts.is_empty() {
        name.to_string()
    } else {
        parts.join(" | ")
    }
}

fn parse_gemini_usage(resp: &Value) -> TokenUsage {
    let meta = &resp["usageMetadata"];
    let input = meta["promptTokenCount"].as_u64().unwrap_or(0);
    let output = meta["candidatesTokenCount"]
        .as_u64()
        .unwrap_or(0)
        .saturating_add(meta["thoughtsTokenCount"].as_u64().unwrap_or(0));
    let total = meta["totalTokenCount"].as_u64();
    TokenUsage::from_counts(input, output, total)
}

fn parse_openai_usage(resp: &Value) -> TokenUsage {
    let usage = &resp["usage"];
    let input = usage["prompt_tokens"]
        .as_u64()
        .or_else(|| usage["input_tokens"].as_u64())
        .unwrap_or(0);
    let output = usage["completion_tokens"]
        .as_u64()
        .or_else(|| usage["output_tokens"].as_u64())
        .unwrap_or(0);
    let total = usage["total_tokens"].as_u64();
    TokenUsage::from_counts(input, output, total)
}

fn parse_anthropic_usage(resp: &Value) -> TokenUsage {
    let usage = &resp["usage"];
    let input = usage["input_tokens"].as_u64().unwrap_or(0);
    let output = usage["output_tokens"].as_u64().unwrap_or(0);
    TokenUsage::from_counts(input, output, None)
}

fn parse_ollama_usage(resp: &Value) -> TokenUsage {
    if resp.get("usage").is_some() {
        return parse_openai_usage(resp);
    }
    let input = resp["prompt_eval_count"].as_u64().unwrap_or(0);
    let output = resp["eval_count"].as_u64().unwrap_or(0);
    TokenUsage::from_counts(input, output, None)
}

// ---------------------------------------------------------------- AiEngine

type QueryCacheKey = (String, String, u32, String);
type QueryCacheMap = HashMap<QueryCacheKey, (Instant, Vec<f32>)>;

pub struct AiEngine {
    http: reqwest::Client,
    http_local: reqwest::Client,
    caption_jobs: Arc<Mutex<HashMap<i64, AiJobStatus>>>,
    embed_jobs: Arc<Mutex<HashMap<i64, AiJobStatus>>>,
    query_cache: Arc<Mutex<QueryCacheMap>>,
    model_cache: ModelListCache,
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
            model_cache: ModelListCache::default(),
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
        self.model_cache.clear();
    }

    /// Fetches live upstream models for `provider` (5m cache, 10s timeout, fallback to built-ins).
    pub async fn fetch_models(
        &self,
        cfg: &ResolvedAiConfig,
        req: &AiModelsReq,
    ) -> ApiResult<AiModelsResp> {
        let provider = req.provider.trim();
        let stored = cfg.provider_cred(provider);
        let base_url = match req
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(u) => validate_base_url(u, "base_url")?,
            None => stored.map(|c| c.base_url.clone()).unwrap_or_default(),
        };
        let api_key_owned = req
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| stored.and_then(|c| c.api_key.clone()));
        let capability = req.capability.as_deref().unwrap_or("all");

        fetch_provider_models(
            &self.http,
            &self.http_local,
            &self.model_cache,
            provider,
            &base_url,
            api_key_owned.as_deref(),
            capability,
            req.force_refresh,
        )
        .await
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
        headers: &[(&str, &str)],
        body: &Value,
        secret_to_redact: Option<&str>,
    ) -> ApiResult<Value> {
        let client = self.client_for(url);
        let backoffs_ms = [250u64, 750u64, 1500u64];
        let mut last_err: Option<ApiError> = None;

        for attempt in 0..=backoffs_ms.len() {
            let mut req = client.post(url);
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            let res = req.json(body).send().await;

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
                    let msg = sanitize_err_snippet(&e.to_string(), secret_to_redact);
                    let err = ApiError(
                        StatusCode::BAD_GATEWAY,
                        format!("AI provider request failed: {msg}"),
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

    /// Generates `{ title, caption, tags }` plus token usage for a 480px JPEG thumbnail.
    pub async fn generate_caption_with_usage(
        &self,
        cfg: &ResolvedAiConfig,
        jpeg_bytes: &[u8],
        style_override: Option<&str>,
    ) -> ApiResult<(VisionCaptionResult, TokenUsage)> {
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

        let tmpl = find_provider(&cfg.vision_provider).ok_or_else(|| {
            ApiError::bad(format!("unknown vision provider '{}'", cfg.vision_provider))
        })?;
        let cred = cfg
            .provider_cred(&cfg.vision_provider)
            .ok_or_else(|| ApiError::bad("vision provider credentials are not configured"))?;
        let model = cfg.active_vision_model();
        if model.is_empty() || cred.base_url.is_empty() {
            return Err(ApiError::bad(
                "vision provider base_url and model must be configured",
            ));
        }
        if tmpl.requires_api_key && cred.api_key.is_none() {
            return Err(ApiError::bad(format!(
                "{} API key is not configured",
                tmpl.display_name
            )));
        }

        match tmpl.protocol {
            ProviderProtocol::Gemini => {
                let api_key = cred.api_key.as_deref().unwrap_or("");
                let url = format!("{}/v1beta/models/{}:generateContent", cred.base_url, model);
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
                    .post_json_with_retry(
                        &url,
                        &[("x-goog-api-key", api_key)],
                        &body,
                        Some(api_key),
                    )
                    .await?;
                let usage = parse_gemini_usage(&resp);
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
                Ok((parse_vision_json(&text)?, usage))
            }
            ProviderProtocol::Anthropic => {
                let api_key = cred.api_key.as_deref().unwrap_or("");
                let url = if cred.base_url.ends_with("/v1") {
                    format!("{}/messages", cred.base_url)
                } else {
                    format!("{}/v1/messages", cred.base_url)
                };
                let body = json!({
                    "model": model,
                    "max_tokens": 1024,
                    "messages": [{
                        "role": "user",
                        "content": [
                            {
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": "image/jpeg",
                                    "data": b64
                                }
                            },
                            { "type": "text", "text": prompt }
                        ]
                    }]
                });
                let resp = self
                    .post_json_with_retry(
                        &url,
                        &[("x-api-key", api_key), ("anthropic-version", "2023-06-01")],
                        &body,
                        Some(api_key),
                    )
                    .await?;
                let usage = parse_anthropic_usage(&resp);
                let text = resp["content"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                if text.trim().is_empty() {
                    return Err(ApiError(
                        StatusCode::BAD_GATEWAY,
                        "Anthropic vision response missing text content".into(),
                    ));
                }
                Ok((parse_vision_json(&text)?, usage))
            }
            ProviderProtocol::OpenAiCompatible | ProviderProtocol::Ollama => {
                let url = normalize_openai_v1_url(&cred.base_url, "chat/completions");
                let mut body = json!({
                    "model": model,
                    "messages": [{
                        "role": "user",
                        "content": [
                            { "type": "text", "text": prompt },
                            { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{b64}") } }
                        ]
                    }],
                    "temperature": 0.4
                });
                if tmpl.protocol == ProviderProtocol::OpenAiCompatible {
                    body["response_format"] = json!({ "type": "json_object" });
                }
                let bearer = cred.api_key.as_deref().map(|k| format!("Bearer {k}"));
                let hdrs: Vec<(&str, &str)> = bearer
                    .as_deref()
                    .map(|b| vec![("authorization", b)])
                    .unwrap_or_default();
                let resp = self
                    .post_json_with_retry(&url, &hdrs, &body, cred.api_key.as_deref())
                    .await?;
                let usage = if tmpl.protocol == ProviderProtocol::Ollama {
                    parse_ollama_usage(&resp)
                } else {
                    parse_openai_usage(&resp)
                };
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
                Ok((parse_vision_json(&content)?, usage))
            }
        }
    }

    /// Generates caption, enforces budget, and records usage/cost/error to `ai_usage_logs`.
    #[allow(clippy::too_many_arguments)]
    pub async fn caption_photo_logged(
        &self,
        db: &SqlitePool,
        cfg: &ResolvedAiConfig,
        jpeg_bytes: &[u8],
        style_override: Option<&str>,
        gallery_id: Option<i64>,
        photo_rel: Option<&str>,
        task_type: &str,
        enforce_budget: bool,
    ) -> ApiResult<VisionCaptionResult> {
        let provider = cfg.vision_provider.as_str();
        let model = cfg.active_vision_model();
        if enforce_budget {
            if let Some(reason) = check_budget_block_reason(db, &cfg.budget).await? {
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider,
                        model,
                        task_type,
                        gallery_id,
                        photo_rel,
                        usage: TokenUsage::default(),
                        image_count: 1,
                        latency_ms: 0,
                        estimated_cost_usd: 0.0,
                        status: "budget_blocked",
                        error_msg: Some(&reason),
                    },
                )
                .await;
                return Err(ApiError(StatusCode::PAYMENT_REQUIRED, reason));
            }
        }

        let t0 = Instant::now();
        match self
            .generate_caption_with_usage(cfg, jpeg_bytes, style_override)
            .await
        {
            Ok((cap, usage)) => {
                let latency_ms = t0.elapsed().as_millis() as u64;
                let cost = estimate_cost_usd(
                    provider,
                    model,
                    usage.input_tokens,
                    usage.output_tokens,
                    &cfg.price_overrides,
                );
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider,
                        model,
                        task_type,
                        gallery_id,
                        photo_rel,
                        usage,
                        image_count: 1,
                        latency_ms,
                        estimated_cost_usd: cost,
                        status: "ok",
                        error_msg: None,
                    },
                )
                .await;
                Ok(cap)
            }
            Err(e) => {
                let latency_ms = t0.elapsed().as_millis() as u64;
                let secret = cfg
                    .provider_cred(provider)
                    .and_then(|c| c.api_key.as_deref());
                let clean_err = sanitize_err_snippet(&e.message, secret);
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider,
                        model,
                        task_type,
                        gallery_id,
                        photo_rel,
                        usage: TokenUsage::default(),
                        image_count: 1,
                        latency_ms,
                        estimated_cost_usd: 0.0,
                        status: "error",
                        error_msg: Some(&clean_err),
                    },
                )
                .await;
                Err(ApiError(e.status, clean_err))
            }
        }
    }

    fn extract_gemini_embedding_vec(resp: &Value) -> ApiResult<Vec<f32>> {
        let vals = resp["embedding"]["values"].as_array().ok_or_else(|| {
            ApiError(
                StatusCode::BAD_GATEWAY,
                "Gemini embedContent response missing embedding.values".into(),
            )
        })?;
        Self::parse_f32_array(vals, "Gemini embedContent")
    }

    fn extract_openai_embedding_vec(resp: &Value) -> ApiResult<Vec<f32>> {
        let vals = resp["data"][0]["embedding"].as_array().ok_or_else(|| {
            ApiError(
                StatusCode::BAD_GATEWAY,
                "OpenAI-compatible embeddings response missing data[0].embedding".into(),
            )
        })?;
        Self::parse_f32_array(vals, "OpenAI-compatible embeddings")
    }

    fn extract_ollama_embedding_vec(resp: &Value) -> ApiResult<Vec<f32>> {
        let vals = resp["embeddings"][0]
            .as_array()
            .or_else(|| resp["embedding"].as_array())
            .ok_or_else(|| {
                ApiError(
                    StatusCode::BAD_GATEWAY,
                    "Ollama embed response missing embeddings[0]".into(),
                )
            })?;
        Self::parse_f32_array(vals, "Ollama embed")
    }

    fn parse_f32_array(vals: &[Value], source: &str) -> ApiResult<Vec<f32>> {
        let mut raw = Vec::with_capacity(vals.len());
        for v in vals {
            let f = v.as_f64().ok_or_else(|| {
                ApiError(
                    StatusCode::BAD_GATEWAY,
                    format!("{source} returned non-numeric value"),
                )
            })?;
            raw.push(f as f32);
        }
        l2_normalize(&raw)
    }

    async fn embed_text_uncached_with_usage(
        &self,
        cfg: &ResolvedAiConfig,
        text: &str,
    ) -> ApiResult<(Vec<f32>, TokenUsage)> {
        let tmpl = find_provider(&cfg.embed_provider).ok_or_else(|| {
            ApiError::bad(format!(
                "unknown embedding provider '{}'",
                cfg.embed_provider
            ))
        })?;
        if !tmpl.supports_embedding {
            return Err(ApiError::bad(format!(
                "{} does not support embeddings",
                tmpl.display_name
            )));
        }
        let cred = cfg
            .provider_cred(&cfg.embed_provider)
            .ok_or_else(|| ApiError::bad("embedding provider credentials are not configured"))?;
        if cfg.embed_model.is_empty() || cred.base_url.is_empty() {
            return Err(ApiError::bad(
                "embedding provider base_url and model must be configured",
            ));
        }
        if tmpl.requires_api_key && cred.api_key.is_none() {
            return Err(ApiError::bad(format!(
                "{} API key is not configured",
                tmpl.display_name
            )));
        }

        match tmpl.protocol {
            ProviderProtocol::Gemini => {
                let api_key = cred.api_key.as_deref().unwrap_or("");
                let url = format!(
                    "{}/v1beta/models/{}:embedContent",
                    cred.base_url, cfg.embed_model
                );
                let body = json!({
                    "content": {
                        "parts": [{ "text": text }]
                    },
                    "outputDimensionality": cfg.embed_dim
                });
                let resp = self
                    .post_json_with_retry(
                        &url,
                        &[("x-goog-api-key", api_key)],
                        &body,
                        Some(api_key),
                    )
                    .await?;
                let vec = Self::extract_gemini_embedding_vec(&resp)?;
                let mut usage = parse_gemini_usage(&resp);
                if usage.total_tokens == 0 {
                    // Gemini embedContent sometimes omits usageMetadata; estimate conservatively.
                    let est = (text.chars().count() as u64 / 3).max(1);
                    usage = TokenUsage::from_counts(est, 0, Some(est));
                }
                Ok((vec, usage))
            }
            ProviderProtocol::OpenAiCompatible => {
                let url = normalize_openai_v1_url(&cred.base_url, "embeddings");
                let bearer = cred.api_key.as_deref().map(|k| format!("Bearer {k}"));
                let hdrs: Vec<(&str, &str)> = bearer
                    .as_deref()
                    .map(|b| vec![("authorization", b)])
                    .unwrap_or_default();
                let body_with_dim = json!({
                    "model": cfg.embed_model,
                    "input": text,
                    "dimensions": cfg.embed_dim
                });
                let resp = match self
                    .post_json_with_retry(&url, &hdrs, &body_with_dim, cred.api_key.as_deref())
                    .await
                {
                    Ok(r) => r,
                    Err(e)
                        if e.message.contains("HTTP 400")
                            && e.message.to_lowercase().contains("dimension") =>
                    {
                        let fallback_body = json!({
                            "model": cfg.embed_model,
                            "input": text
                        });
                        self.post_json_with_retry(
                            &url,
                            &hdrs,
                            &fallback_body,
                            cred.api_key.as_deref(),
                        )
                        .await?
                    }
                    Err(e) => return Err(e),
                };
                let vec = Self::extract_openai_embedding_vec(&resp)?;
                let usage = parse_openai_usage(&resp);
                Ok((vec, usage))
            }
            ProviderProtocol::Ollama => {
                let url = format!("{}/api/embed", cred.base_url.trim_end_matches('/'));
                let bearer = cred.api_key.as_deref().map(|k| format!("Bearer {k}"));
                let hdrs: Vec<(&str, &str)> = bearer
                    .as_deref()
                    .map(|b| vec![("authorization", b)])
                    .unwrap_or_default();
                let body = json!({
                    "model": cfg.embed_model,
                    "input": text,
                    "dimensions": cfg.embed_dim
                });
                let resp = self
                    .post_json_with_retry(&url, &hdrs, &body, cred.api_key.as_deref())
                    .await?;
                let vec = Self::extract_ollama_embedding_vec(&resp)?;
                let usage = parse_ollama_usage(&resp);
                Ok((vec, usage))
            }
            ProviderProtocol::Anthropic => Err(ApiError::bad(
                "Anthropic does not provide an embeddings endpoint",
            )),
        }
    }

    /// Computes an L2-normalized image embedding:
    /// - Gemini: native multimodal JPEG bytes (`inline_data`)
    /// - OpenAI-compatible / Ollama: rich text metadata fallback (`fallback_text`)
    pub async fn embed_image_with_usage(
        &self,
        cfg: &ResolvedAiConfig,
        jpeg_bytes: &[u8],
        fallback_text: &str,
    ) -> ApiResult<(Vec<f32>, TokenUsage)> {
        let tmpl = find_provider(&cfg.embed_provider).ok_or_else(|| {
            ApiError::bad(format!(
                "unknown embedding provider '{}'",
                cfg.embed_provider
            ))
        })?;
        if tmpl.protocol == ProviderProtocol::Gemini {
            let cred = cfg
                .provider_cred("gemini")
                .ok_or_else(|| ApiError::bad("Gemini API key is not configured"))?;
            let api_key = cred
                .api_key
                .as_deref()
                .ok_or_else(|| ApiError::bad("Gemini API key is not configured"))?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg_bytes);
            let url = format!(
                "{}/v1beta/models/{}:embedContent",
                cred.base_url, cfg.embed_model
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
                .post_json_with_retry(&url, &[("x-goog-api-key", api_key)], &body, Some(api_key))
                .await?;
            let vec = Self::extract_gemini_embedding_vec(&resp)?;
            let mut usage = parse_gemini_usage(&resp);
            if usage.total_tokens == 0 {
                usage = TokenUsage::from_counts(258, 0, Some(258));
            }
            return Ok((vec, usage));
        }

        self.embed_text_uncached_with_usage(cfg, fallback_text)
            .await
    }

    /// Embeds a gallery photo, enforces budget, and logs to `ai_usage_logs`.
    #[allow(clippy::too_many_arguments)]
    pub async fn embed_photo_logged(
        &self,
        db: &SqlitePool,
        cfg: &ResolvedAiConfig,
        jpeg_bytes: &[u8],
        fallback_text: &str,
        gallery_id: Option<i64>,
        photo_rel: Option<&str>,
        enforce_budget: bool,
    ) -> ApiResult<Vec<f32>> {
        let provider = cfg.embed_provider.as_str();
        let model = cfg.embed_model.as_str();
        if enforce_budget {
            if let Some(reason) = check_budget_block_reason(db, &cfg.budget).await? {
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider,
                        model,
                        task_type: "embed_image",
                        gallery_id,
                        photo_rel,
                        usage: TokenUsage::default(),
                        image_count: 1,
                        latency_ms: 0,
                        estimated_cost_usd: 0.0,
                        status: "budget_blocked",
                        error_msg: Some(&reason),
                    },
                )
                .await;
                return Err(ApiError(StatusCode::PAYMENT_REQUIRED, reason));
            }
        }

        let t0 = Instant::now();
        match self
            .embed_image_with_usage(cfg, jpeg_bytes, fallback_text)
            .await
        {
            Ok((vec, usage)) => {
                let latency_ms = t0.elapsed().as_millis() as u64;
                let cost = estimate_cost_usd(
                    provider,
                    model,
                    usage.input_tokens,
                    usage.output_tokens,
                    &cfg.price_overrides,
                );
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider,
                        model,
                        task_type: "embed_image",
                        gallery_id,
                        photo_rel,
                        usage,
                        image_count: 1,
                        latency_ms,
                        estimated_cost_usd: cost,
                        status: "ok",
                        error_msg: None,
                    },
                )
                .await;
                Ok(vec)
            }
            Err(e) => {
                let latency_ms = t0.elapsed().as_millis() as u64;
                let secret = cfg
                    .provider_cred(provider)
                    .and_then(|c| c.api_key.as_deref());
                let clean_err = sanitize_err_snippet(&e.message, secret);
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider,
                        model,
                        task_type: "embed_image",
                        gallery_id,
                        photo_rel,
                        usage: TokenUsage::default(),
                        image_count: 1,
                        latency_ms,
                        estimated_cost_usd: 0.0,
                        status: "error",
                        error_msg: Some(&clean_err),
                    },
                )
                .await;
                Err(ApiError(e.status, clean_err))
            }
        }
    }

    /// Computes an L2-normalized text query embedding with an in-memory TTL cache (128 items / 10m),
    /// budget protection, and usage logging.
    pub async fn embed_text_cached(
        &self,
        db: &SqlitePool,
        cfg: &ResolvedAiConfig,
        gallery_id: Option<i64>,
        query: &str,
    ) -> ApiResult<Vec<f32>> {
        let norm_q = query.trim().to_lowercase();
        let cache_key = (
            cfg.embed_provider.clone(),
            cfg.embed_model.clone(),
            cfg.embed_dim,
            norm_q,
        );
        {
            let mut cache = self.query_cache.lock().unwrap();
            if let Some((ts, vec)) = cache.get(&cache_key) {
                if ts.elapsed() <= QUERY_CACHE_TTL {
                    return Ok(vec.clone());
                }
                cache.remove(&cache_key);
            }
        }

        let provider = cfg.embed_provider.as_str();
        let model = cfg.embed_model.as_str();
        if let Some(reason) = check_budget_block_reason(db, &cfg.budget).await? {
            let _ = record_usage_log(
                db,
                NewUsageLog {
                    provider,
                    model,
                    task_type: "embed_text",
                    gallery_id,
                    photo_rel: None,
                    usage: TokenUsage::default(),
                    image_count: 0,
                    latency_ms: 0,
                    estimated_cost_usd: 0.0,
                    status: "budget_blocked",
                    error_msg: Some(&reason),
                },
            )
            .await;
            return Err(ApiError(StatusCode::PAYMENT_REQUIRED, reason));
        }

        let t0 = Instant::now();
        let (vec, usage) = match self.embed_text_uncached_with_usage(cfg, query.trim()).await {
            Ok(v) => v,
            Err(e) => {
                let latency_ms = t0.elapsed().as_millis() as u64;
                let secret = cfg
                    .provider_cred(provider)
                    .and_then(|c| c.api_key.as_deref());
                let clean_err = sanitize_err_snippet(&e.message, secret);
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider,
                        model,
                        task_type: "embed_text",
                        gallery_id,
                        photo_rel: None,
                        usage: TokenUsage::default(),
                        image_count: 0,
                        latency_ms,
                        estimated_cost_usd: 0.0,
                        status: "error",
                        error_msg: Some(&clean_err),
                    },
                )
                .await;
                return Err(ApiError(e.status, clean_err));
            }
        };
        let latency_ms = t0.elapsed().as_millis() as u64;
        let cost = estimate_cost_usd(
            provider,
            model,
            usage.input_tokens,
            usage.output_tokens,
            &cfg.price_overrides,
        );
        let _ = record_usage_log(
            db,
            NewUsageLog {
                provider,
                model,
                task_type: "embed_text",
                gallery_id,
                photo_rel: None,
                usage,
                image_count: 0,
                latency_ms,
                estimated_cost_usd: cost,
                status: "ok",
                error_msg: None,
            },
        )
        .await;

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

    /// Probes both Vision and Embedding endpoints concurrently and records `test` usage logs.
    pub async fn test_connectivity(&self, db: &SqlitePool, cfg: &ResolvedAiConfig) -> AiTestResp {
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
                .caption_photo_logged(
                    db,
                    cfg,
                    &probe_jpg,
                    Some("concise"),
                    None,
                    None,
                    "test",
                    false,
                )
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
                    error: Some(e.message),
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
                    error: Some("Embedding provider or API key is not configured".into()),
                };
            }
            let t0 = Instant::now();
            match self
                .embed_text_uncached_with_usage(cfg, "drivehub connectivity test")
                .await
            {
                Ok((v, usage)) => {
                    let latency_ms = t0.elapsed().as_millis() as u64;
                    let cost = estimate_cost_usd(
                        &provider,
                        &model,
                        usage.input_tokens,
                        usage.output_tokens,
                        &cfg.price_overrides,
                    );
                    let _ = record_usage_log(
                        db,
                        NewUsageLog {
                            provider: &provider,
                            model: &model,
                            task_type: "test",
                            gallery_id: None,
                            photo_rel: None,
                            usage,
                            image_count: 0,
                            latency_ms,
                            estimated_cost_usd: cost,
                            status: "ok",
                            error_msg: None,
                        },
                    )
                    .await;
                    AiEmbedTestResult {
                        ok: true,
                        provider,
                        model,
                        dim: Some(v.len()),
                        latency_ms,
                        error: None,
                    }
                }
                Err(e) => {
                    let latency_ms = t0.elapsed().as_millis() as u64;
                    let secret = cfg
                        .provider_cred(&provider)
                        .and_then(|c| c.api_key.as_deref());
                    let clean_err = sanitize_err_snippet(&e.message, secret);
                    let _ = record_usage_log(
                        db,
                        NewUsageLog {
                            provider: &provider,
                            model: &model,
                            task_type: "test",
                            gallery_id: None,
                            photo_rel: None,
                            usage: TokenUsage::default(),
                            image_count: 0,
                            latency_ms,
                            estimated_cost_usd: 0.0,
                            status: "error",
                            error_msg: Some(&clean_err),
                        },
                    )
                    .await;
                    AiEmbedTestResult {
                        ok: false,
                        provider,
                        model,
                        dim: None,
                        latency_ms,
                        error: Some(clean_err),
                    }
                }
            }
        };

        let (vision, embedding) = tokio::join!(vision_fut, embed_fut);
        AiTestResp { vision, embedding }
    }

    /// Starts (or returns status of an already-running) background batch AI caption job.
    /// Enforces daily/monthly budget circuit breaker and records every call to `ai_usage_logs`.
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
                        s.last_error = Some(e.message);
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
                .filter(|(rel, entry)| {
                    if !super::media::is_supported_image(&entry.name) {
                        return false;
                    }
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

            let strict_budget = cfg.budget.hard_stop
                && (cfg.budget.daily_limit_usd.is_some() || cfg.budget.monthly_limit_usd.is_some());
            let concurrency = if strict_budget { 1 } else { 2 };
            let budget_tripped = Arc::new(AtomicBool::new(false));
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
                    let budget_tripped = budget_tripped.clone();
                    let real_path = format!("{root_trim}/{rel}");
                    let photo_rel = rel.clone();
                    let driver_rel = if base_rel.is_empty() {
                        rel
                    } else {
                        format!("{base_rel}/{rel}")
                    };
                    async move {
                        if budget_tripped.load(Ordering::SeqCst) {
                            let mut m = jobs.lock().unwrap();
                            if let Some(s) = m.get_mut(&gid) {
                                s.skipped += 1;
                            }
                            return;
                        }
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
                                .caption_photo_logged(
                                    &st.db,
                                    &cfg,
                                    &jpeg,
                                    style.as_deref(),
                                    Some(gid),
                                    Some(&photo_rel),
                                    "caption",
                                    true,
                                )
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
                                    if e.status == StatusCode::PAYMENT_REQUIRED {
                                        budget_tripped.store(true, Ordering::SeqCst);
                                    }
                                    s.failed += 1;
                                    s.last_error = Some(e.message);
                                }
                            }
                        }
                    }
                })
                .buffer_unordered(concurrency)
                .collect::<Vec<()>>()
                .await;

            let mut m = jobs.lock().unwrap();
            if let Some(s) = m.get_mut(&gid) {
                s.running = false;
            }
        });

        self.caption_job_status(gid)
    }

    /// Starts (or returns status of an already-running) background batch embedding job.
    /// Supports Gemini native image embedding plus OpenAI-compatible & Ollama text-metadata embeddings.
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
                        s.last_error = Some(e.message);
                    }
                    return;
                }
            };

            let root_trim = g.root_path.trim_end_matches('/').to_string();
            let prefix = format!("{root_trim}/");
            let n = prefix.chars().count() as i64;
            let meta_rows: Vec<PhotoMetaRow> =
                sqlx::query_as("SELECT * FROM photo_meta WHERE substr(path, 1, ?) = ?")
                    .bind(n)
                    .bind(&prefix)
                    .fetch_all(&st.db)
                    .await
                    .unwrap_or_default();
            let meta_map: Arc<HashMap<String, PhotoMetaRow>> =
                Arc::new(meta_rows.into_iter().map(|r| (r.path.clone(), r)).collect());

            let visible_entries: Vec<(String, Entry)> = entries
                .iter()
                .filter(|(rel, entry)| {
                    if !super::media::is_supported_image(&entry.name) {
                        return false;
                    }
                    let real = format!("{root_trim}/{rel}");
                    meta_map.get(&real).is_none_or(|m| m.hidden == 0)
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

            let strict_budget = cfg.budget.hard_stop
                && (cfg.budget.daily_limit_usd.is_some() || cfg.budget.monthly_limit_usd.is_some());
            let concurrency = if strict_budget { 1 } else { 3 };
            let budget_tripped = Arc::new(AtomicBool::new(false));
            let needs_jpeg = cfg.embed_provider == "gemini";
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
                    let meta_map = meta_map.clone();
                    let budget_tripped = budget_tripped.clone();
                    let real_path = format!("{root_trim}/{rel}");
                    let photo_rel = rel.clone();
                    let driver_rel = if base_rel.is_empty() {
                        rel
                    } else {
                        format!("{base_rel}/{rel}")
                    };
                    async move {
                        if budget_tripped.load(Ordering::SeqCst) {
                            let mut m = jobs.lock().unwrap();
                            if let Some(s) = m.get_mut(&gid) {
                                s.skipped += 1;
                            }
                            return;
                        }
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
                            let jpeg = if needs_jpeg {
                                st.gallery
                                    .get_or_create_thumb_jpeg(
                                        &st,
                                        &real_path,
                                        &mount,
                                        &driver_rel,
                                        &entry,
                                    )
                                    .await?
                            } else {
                                Vec::new()
                            };
                            let fallback_text = build_photo_embed_text(
                                &photo_rel,
                                &entry.name,
                                meta_map.get(&real_path),
                            );
                            let vec = st
                                .gallery
                                .ai
                                .embed_photo_logged(
                                    &st.db,
                                    &cfg,
                                    &jpeg,
                                    &fallback_text,
                                    Some(gid),
                                    Some(&photo_rel),
                                    true,
                                )
                                .await?;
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
                                    if e.status == StatusCode::PAYMENT_REQUIRED {
                                        budget_tripped.store(true, Ordering::SeqCst);
                                    }
                                    s.failed += 1;
                                    s.last_error = Some(e.message);
                                }
                            }
                        }
                    }
                })
                .buffer_unordered(concurrency)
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
        let sem = if item.media_kind == "image" {
            query_vec
                .and_then(|qv| embeddings.get(&real).map(|iv| dot_product(qv, iv)))
                .map(|s| s.clamp(0.0, 1.0))
        } else {
            None
        };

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
