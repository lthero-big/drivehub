//! Provider presets, built-in model catalogs, reference pricing (USD per 1M tokens),
//! and live upstream model discovery with 5-minute in-memory caching & 10-second timeout fallback.
use crate::auth::{now, sha256_hex};
use crate::error::{ApiError, ApiResult};
use crate::gallery::types::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MODEL_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
pub const MODEL_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderProtocol {
    Gemini,
    Anthropic,
    Ollama,
    OpenAiCompatible,
}

impl ProviderProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::Anthropic => "anthropic",
            Self::Ollama => "ollama",
            Self::OpenAiCompatible => "openai_compatible",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ProviderTemplate {
    pub id: &'static str,
    pub display_name: &'static str,
    pub protocol: ProviderProtocol,
    pub default_base_url: &'static str,
    pub requires_api_key: bool,
    pub supports_vision: bool,
    pub supports_embedding: bool,
    pub default_vision_model: &'static str,
    pub default_embed_model: &'static str,
    pub env_keys: &'static [&'static str],
}

pub const PROVIDER_TEMPLATES: &[ProviderTemplate] = &[
    ProviderTemplate {
        id: "gemini",
        display_name: "Google Gemini",
        protocol: ProviderProtocol::Gemini,
        default_base_url: "https://generativelanguage.googleapis.com",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "gemini-2.5-flash",
        default_embed_model: "gemini-embedding-2",
        env_keys: &["DRIVEHUB_GEMINI_API_KEY", "GEMINI_API_KEY"],
    },
    ProviderTemplate {
        id: "openai",
        display_name: "OpenAI",
        protocol: ProviderProtocol::OpenAiCompatible,
        default_base_url: "https://api.openai.com/v1",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "gpt-4o-mini",
        default_embed_model: "text-embedding-3-small",
        env_keys: &["DRIVEHUB_OPENAI_API_KEY", "OPENAI_API_KEY"],
    },
    ProviderTemplate {
        id: "anthropic",
        display_name: "Anthropic (Claude)",
        protocol: ProviderProtocol::Anthropic,
        default_base_url: "https://api.anthropic.com",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: false,
        default_vision_model: "claude-sonnet-4-20250514",
        default_embed_model: "",
        env_keys: &["DRIVEHUB_ANTHROPIC_API_KEY", "ANTHROPIC_API_KEY"],
    },
    ProviderTemplate {
        id: "deepseek",
        display_name: "DeepSeek",
        protocol: ProviderProtocol::OpenAiCompatible,
        default_base_url: "https://api.deepseek.com/v1",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "deepseek-chat",
        default_embed_model: "deepseek-embed",
        env_keys: &["DRIVEHUB_DEEPSEEK_API_KEY", "DEEPSEEK_API_KEY"],
    },
    ProviderTemplate {
        id: "qwen",
        display_name: "通义千问 (Qwen)",
        protocol: ProviderProtocol::OpenAiCompatible,
        default_base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "qwen-vl-max",
        default_embed_model: "text-embedding-v3",
        env_keys: &["DRIVEHUB_QWEN_API_KEY", "DASHSCOPE_API_KEY", "QWEN_API_KEY"],
    },
    ProviderTemplate {
        id: "siliconflow",
        display_name: "SiliconFlow (硅基流动)",
        protocol: ProviderProtocol::OpenAiCompatible,
        default_base_url: "https://api.siliconflow.cn/v1",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "Qwen/Qwen2.5-VL-72B-Instruct",
        default_embed_model: "BAAI/bge-m3",
        env_keys: &["DRIVEHUB_SILICONFLOW_API_KEY", "SILICONFLOW_API_KEY"],
    },
    ProviderTemplate {
        id: "openrouter",
        display_name: "OpenRouter",
        protocol: ProviderProtocol::OpenAiCompatible,
        default_base_url: "https://openrouter.ai/api/v1",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "google/gemini-2.5-flash",
        default_embed_model: "openai/text-embedding-3-small",
        env_keys: &["DRIVEHUB_OPENROUTER_API_KEY", "OPENROUTER_API_KEY"],
    },
    ProviderTemplate {
        id: "ollama",
        display_name: "Ollama (本地)",
        protocol: ProviderProtocol::Ollama,
        default_base_url: "http://127.0.0.1:11434",
        requires_api_key: false,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "qwen2.5vl:7b",
        default_embed_model: "nomic-embed-text",
        env_keys: &["DRIVEHUB_OLLAMA_API_KEY"],
    },
    ProviderTemplate {
        id: "openai_compatible",
        display_name: "通用 OpenAI-compatible",
        protocol: ProviderProtocol::OpenAiCompatible,
        default_base_url: "",
        requires_api_key: true,
        supports_vision: true,
        supports_embedding: true,
        default_vision_model: "gpt-4o-mini",
        default_embed_model: "text-embedding-3-small",
        env_keys: &["DRIVEHUB_OPENAI_API_KEY", "OPENAI_API_KEY"],
    },
];

pub fn find_provider(id: &str) -> Option<&'static ProviderTemplate> {
    PROVIDER_TEMPLATES.iter().find(|p| p.id == id)
}

pub fn is_valid_vision_provider(id: &str) -> bool {
    find_provider(id).is_some_and(|p| p.supports_vision)
}

pub fn is_valid_embed_provider(id: &str) -> bool {
    find_provider(id).is_some_and(|p| p.supports_embedding)
}

// ---------------------------------------------------------------- Built-in Reference Prices (USD per 1M tokens)

#[derive(Debug, Clone, Copy)]
pub struct BuiltinPrice {
    pub model: &'static str,
    pub provider: &'static str,
    pub input_per_1m_usd: f64,
    pub output_per_1m_usd: f64,
}

pub const BUILTIN_MODEL_PRICES: &[BuiltinPrice] = &[
    // Google Gemini
    BuiltinPrice {
        model: "gemini-4-helium",
        provider: "gemini",
        input_per_1m_usd: 0.30,
        output_per_1m_usd: 2.50,
    },
    BuiltinPrice {
        model: "gemini-2.5-flash",
        provider: "gemini",
        input_per_1m_usd: 0.30,
        output_per_1m_usd: 2.50,
    },
    BuiltinPrice {
        model: "gemini-2.5-pro",
        provider: "gemini",
        input_per_1m_usd: 1.25,
        output_per_1m_usd: 10.00,
    },
    BuiltinPrice {
        model: "gemini-2.5-flash-lite",
        provider: "gemini",
        input_per_1m_usd: 0.10,
        output_per_1m_usd: 0.40,
    },
    BuiltinPrice {
        model: "gemini-2.0-flash",
        provider: "gemini",
        input_per_1m_usd: 0.10,
        output_per_1m_usd: 0.40,
    },
    BuiltinPrice {
        model: "gemini-embedding-2",
        provider: "gemini",
        input_per_1m_usd: 0.15,
        output_per_1m_usd: 0.0,
    },
    BuiltinPrice {
        model: "gemini-embedding-001",
        provider: "gemini",
        input_per_1m_usd: 0.15,
        output_per_1m_usd: 0.0,
    },
    // OpenAI
    BuiltinPrice {
        model: "gpt-4o-mini",
        provider: "openai",
        input_per_1m_usd: 0.15,
        output_per_1m_usd: 0.60,
    },
    BuiltinPrice {
        model: "gpt-4o",
        provider: "openai",
        input_per_1m_usd: 2.50,
        output_per_1m_usd: 10.00,
    },
    BuiltinPrice {
        model: "gpt-4.1-mini",
        provider: "openai",
        input_per_1m_usd: 0.40,
        output_per_1m_usd: 1.60,
    },
    BuiltinPrice {
        model: "gpt-4.1",
        provider: "openai",
        input_per_1m_usd: 2.00,
        output_per_1m_usd: 8.00,
    },
    BuiltinPrice {
        model: "text-embedding-3-small",
        provider: "openai",
        input_per_1m_usd: 0.02,
        output_per_1m_usd: 0.0,
    },
    BuiltinPrice {
        model: "text-embedding-3-large",
        provider: "openai",
        input_per_1m_usd: 0.13,
        output_per_1m_usd: 0.0,
    },
    // Anthropic
    BuiltinPrice {
        model: "claude-sonnet-4-20250514",
        provider: "anthropic",
        input_per_1m_usd: 3.00,
        output_per_1m_usd: 15.00,
    },
    BuiltinPrice {
        model: "claude-3-7-sonnet-latest",
        provider: "anthropic",
        input_per_1m_usd: 3.00,
        output_per_1m_usd: 15.00,
    },
    BuiltinPrice {
        model: "claude-3-5-haiku-latest",
        provider: "anthropic",
        input_per_1m_usd: 0.80,
        output_per_1m_usd: 4.00,
    },
    // DeepSeek
    BuiltinPrice {
        model: "deepseek-chat",
        provider: "deepseek",
        input_per_1m_usd: 0.27,
        output_per_1m_usd: 1.10,
    },
    // Qwen / DashScope
    BuiltinPrice {
        model: "qwen-vl-max",
        provider: "qwen",
        input_per_1m_usd: 0.42,
        output_per_1m_usd: 1.25,
    },
    BuiltinPrice {
        model: "qwen-vl-plus",
        provider: "qwen",
        input_per_1m_usd: 0.21,
        output_per_1m_usd: 0.63,
    },
    BuiltinPrice {
        model: "text-embedding-v3",
        provider: "qwen",
        input_per_1m_usd: 0.07,
        output_per_1m_usd: 0.0,
    },
    // SiliconFlow
    BuiltinPrice {
        model: "Qwen/Qwen2.5-VL-72B-Instruct",
        provider: "siliconflow",
        input_per_1m_usd: 0.56,
        output_per_1m_usd: 0.56,
    },
    BuiltinPrice {
        model: "BAAI/bge-m3",
        provider: "siliconflow",
        input_per_1m_usd: 0.01,
        output_per_1m_usd: 0.0,
    },
    // Local Ollama (free)
    BuiltinPrice {
        model: "qwen2.5vl:7b",
        provider: "ollama",
        input_per_1m_usd: 0.0,
        output_per_1m_usd: 0.0,
    },
    BuiltinPrice {
        model: "nomic-embed-text",
        provider: "ollama",
        input_per_1m_usd: 0.0,
        output_per_1m_usd: 0.0,
    },
];

/// Resolves `(input_per_1m_usd, output_per_1m_usd)` for a model with custom overrides taking priority.
pub fn resolve_model_price(
    provider: &str,
    model: &str,
    overrides: &HashMap<String, AiModelPriceOverride>,
) -> (f64, f64) {
    if provider == "ollama" {
        if let Some(ov) = overrides.get(model) {
            return (ov.input_per_1m_usd.max(0.0), ov.output_per_1m_usd.max(0.0));
        }
        return (0.0, 0.0);
    }
    if let Some(ov) = overrides.get(model) {
        return (ov.input_per_1m_usd.max(0.0), ov.output_per_1m_usd.max(0.0));
    }
    let lower = model.to_lowercase();
    // Exact or suffix match (e.g. "google/gemini-2.5-flash" matches "gemini-2.5-flash").
    if let Some(bp) = BUILTIN_MODEL_PRICES.iter().find(|p| {
        let pm = p.model.to_lowercase();
        lower == pm || lower.ends_with(&format!("/{pm}")) || lower.starts_with(&format!("{pm}-"))
    }) {
        return (bp.input_per_1m_usd, bp.output_per_1m_usd);
    }
    // Conservative generic fallback if unknown model.
    if lower.contains("embed") || lower.contains("bge") {
        (0.05, 0.0)
    } else {
        (0.30, 1.20)
    }
}

pub fn estimate_cost_usd(
    provider: &str,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    overrides: &HashMap<String, AiModelPriceOverride>,
) -> f64 {
    let (in_p, out_p) = resolve_model_price(provider, model, overrides);
    let cost =
        (input_tokens as f64 / 1_000_000.0) * in_p + (output_tokens as f64 / 1_000_000.0) * out_p;
    (cost * 1_000_000.0).round() / 1_000_000.0
}

pub fn build_price_table_view(
    overrides: &HashMap<String, AiModelPriceOverride>,
) -> Vec<AiModelPriceEntry> {
    let mut seen = HashSet::new();
    let mut list = Vec::new();
    for bp in BUILTIN_MODEL_PRICES {
        seen.insert(bp.model.to_string());
        if let Some(ov) = overrides.get(bp.model) {
            list.push(AiModelPriceEntry {
                model: bp.model.to_string(),
                provider: bp.provider.to_string(),
                input_per_1m_usd: ov.input_per_1m_usd.max(0.0),
                output_per_1m_usd: ov.output_per_1m_usd.max(0.0),
                is_override: true,
            });
        } else {
            list.push(AiModelPriceEntry {
                model: bp.model.to_string(),
                provider: bp.provider.to_string(),
                input_per_1m_usd: bp.input_per_1m_usd,
                output_per_1m_usd: bp.output_per_1m_usd,
                is_override: false,
            });
        }
    }
    let mut custom_keys: Vec<_> = overrides
        .keys()
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    custom_keys.sort();
    for k in custom_keys {
        if let Some(ov) = overrides.get(&k) {
            list.push(AiModelPriceEntry {
                model: k,
                provider: "custom".to_string(),
                input_per_1m_usd: ov.input_per_1m_usd.max(0.0),
                output_per_1m_usd: ov.output_per_1m_usd.max(0.0),
                is_override: true,
            });
        }
    }
    list
}

// ---------------------------------------------------------------- Built-in Recommended Models

type BuiltinModelSpec<'a> = (&'a str, &'a str, &'a [&'a str], bool, Option<u64>);

pub fn builtin_models_for_provider(provider: &str, capability: &str) -> Vec<AiModelItem> {
    let raw: &[BuiltinModelSpec<'_>] = match provider {
        "gemini" => &[
            (
                "gemini-4-helium",
                "Gemini 4 Helium",
                &["vision"],
                true,
                Some(1_048_576),
            ),
            (
                "gemini-2.5-flash",
                "Gemini 2.5 Flash",
                &["vision"],
                true,
                Some(1_048_576),
            ),
            (
                "gemini-2.5-pro",
                "Gemini 2.5 Pro",
                &["vision"],
                true,
                Some(1_048_576),
            ),
            (
                "gemini-2.5-flash-lite",
                "Gemini 2.5 Flash-Lite",
                &["vision"],
                false,
                Some(1_048_576),
            ),
            (
                "gemini-2.0-flash",
                "Gemini 2.0 Flash",
                &["vision"],
                false,
                Some(1_048_576),
            ),
            (
                "gemini-embedding-2",
                "Gemini Embedding 2 (Multimodal)",
                &["embedding"],
                true,
                Some(8_192),
            ),
            (
                "gemini-embedding-001",
                "Gemini Embedding 001",
                &["embedding"],
                false,
                Some(2_048),
            ),
        ],
        "openai" => &[
            (
                "gpt-4o-mini",
                "GPT-4o mini",
                &["vision"],
                true,
                Some(128_000),
            ),
            ("gpt-4o", "GPT-4o", &["vision"], true, Some(128_000)),
            (
                "gpt-4.1-mini",
                "GPT-4.1 mini",
                &["vision"],
                true,
                Some(1_047_576),
            ),
            ("gpt-4.1", "GPT-4.1", &["vision"], false, Some(1_047_576)),
            (
                "text-embedding-3-small",
                "text-embedding-3-small",
                &["embedding"],
                true,
                Some(8_191),
            ),
            (
                "text-embedding-3-large",
                "text-embedding-3-large",
                &["embedding"],
                true,
                Some(8_191),
            ),
        ],
        "anthropic" => &[
            (
                "claude-sonnet-4-20250514",
                "Claude Sonnet 4",
                &["vision"],
                true,
                Some(200_000),
            ),
            (
                "claude-3-7-sonnet-latest",
                "Claude 3.7 Sonnet",
                &["vision"],
                true,
                Some(200_000),
            ),
            (
                "claude-3-5-haiku-latest",
                "Claude 3.5 Haiku",
                &["vision"],
                false,
                Some(200_000),
            ),
        ],
        "deepseek" => &[
            (
                "deepseek-chat",
                "DeepSeek Chat",
                &["vision"],
                true,
                Some(64_000),
            ),
            (
                "deepseek-reasoner",
                "DeepSeek Reasoner",
                &["vision"],
                false,
                Some(64_000),
            ),
        ],
        "qwen" => &[
            (
                "qwen-vl-max",
                "Qwen-VL-Max",
                &["vision"],
                true,
                Some(32_768),
            ),
            (
                "qwen-vl-plus",
                "Qwen-VL-Plus",
                &["vision"],
                true,
                Some(32_768),
            ),
            (
                "qwen2.5-vl-72b-instruct",
                "Qwen2.5-VL-72B-Instruct",
                &["vision"],
                false,
                Some(32_768),
            ),
            (
                "text-embedding-v3",
                "text-embedding-v3",
                &["embedding"],
                true,
                Some(8_192),
            ),
        ],
        "siliconflow" => &[
            (
                "Qwen/Qwen2.5-VL-72B-Instruct",
                "Qwen2.5-VL-72B-Instruct",
                &["vision"],
                true,
                Some(32_768),
            ),
            (
                "Pro/Qwen/Qwen2.5-VL-7B-Instruct",
                "Qwen2.5-VL-7B-Instruct (Pro)",
                &["vision"],
                true,
                Some(32_768),
            ),
            (
                "BAAI/bge-m3",
                "BAAI/bge-m3",
                &["embedding"],
                true,
                Some(8_192),
            ),
            (
                "BAAI/bge-large-zh-v1.5",
                "BAAI/bge-large-zh-v1.5",
                &["embedding"],
                false,
                Some(512),
            ),
        ],
        "openrouter" => &[
            (
                "google/gemini-2.5-flash",
                "Google: Gemini 2.5 Flash",
                &["vision"],
                true,
                Some(1_048_576),
            ),
            (
                "openai/gpt-4o-mini",
                "OpenAI: GPT-4o mini",
                &["vision"],
                true,
                Some(128_000),
            ),
            (
                "anthropic/claude-sonnet-4",
                "Anthropic: Claude Sonnet 4",
                &["vision"],
                true,
                Some(200_000),
            ),
            (
                "openai/text-embedding-3-small",
                "OpenAI: text-embedding-3-small",
                &["embedding"],
                true,
                Some(8_191),
            ),
        ],
        "ollama" => &[
            (
                "qwen2.5vl:7b",
                "Qwen2.5-VL 7B (Local)",
                &["vision"],
                true,
                Some(32_768),
            ),
            (
                "llava:latest",
                "LLaVA (Local)",
                &["vision"],
                false,
                Some(4_096),
            ),
            (
                "nomic-embed-text",
                "nomic-embed-text (Local)",
                &["embedding"],
                true,
                Some(8_192),
            ),
            (
                "bge-m3",
                "bge-m3 (Local)",
                &["embedding"],
                true,
                Some(8_192),
            ),
        ],
        _ => &[
            (
                "gpt-4o-mini",
                "gpt-4o-mini",
                &["vision"],
                true,
                Some(128_000),
            ),
            (
                "text-embedding-3-small",
                "text-embedding-3-small",
                &["embedding"],
                true,
                Some(8_191),
            ),
        ],
    };

    raw.iter()
        .filter(|(_, _, caps, _, _)| capability == "all" || caps.contains(&capability))
        .map(|(id, name, caps, rec, ctx)| AiModelItem {
            id: (*id).to_string(),
            display_name: (*name).to_string(),
            capability_hints: caps.iter().map(|c| (*c).to_string()).collect(),
            recommended: *rec,
            context_window: *ctx,
        })
        .collect()
}

fn infer_capability_hints(model_id: &str, methods: &[&str]) -> Vec<String> {
    let lower = model_id.to_lowercase();
    let mut hints = Vec::new();
    let is_embed = lower.contains("embed")
        || lower.contains("bge")
        || lower.contains("e5-")
        || lower.contains("gte-")
        || lower.contains("jina-embeddings")
        || methods
            .iter()
            .any(|m| m.eq_ignore_ascii_case("embedContent"));
    if is_embed {
        hints.push("embedding".to_string());
    }
    let is_vision = lower.contains("vision")
        || lower.contains("-vl")
        || lower.contains("vl:")
        || lower.contains("vl-")
        || lower.contains("llava")
        || lower.contains("minicpm-v")
        || lower.contains("pixtral")
        || lower.contains("gpt-4o")
        || lower.contains("gpt-4.1")
        || lower.contains("gpt-5")
        || lower.contains("o4-")
        || lower.contains("claude-3")
        || lower.contains("claude-sonnet-4")
        || lower.contains("claude-opus-4")
        || lower.contains("claude-haiku-4")
        || (lower.contains("gemini") && !is_embed)
        || lower.contains("qwen2.5vl")
        || lower.contains("qwen3-vl")
        || methods
            .iter()
            .any(|m| m.eq_ignore_ascii_case("generateContent") && !is_embed);
    if is_vision {
        hints.push("vision".to_string());
    }
    if hints.is_empty() {
        // Unknown generic chat/multimodal model: keep selectable under "vision" / "all" if not obviously audio/tts/whisper.
        let excluded = lower.contains("whisper")
            || lower.contains("tts")
            || lower.contains("dall-e")
            || lower.contains("moderation")
            || lower.contains("realtime")
            || lower.contains("aqa")
            || lower.contains("imagen")
            || lower.contains("veo");
        if !excluded {
            hints.push("chat".to_string());
        }
    }
    hints
}

fn filter_by_capability(models: Vec<AiModelItem>, capability: &str) -> Vec<AiModelItem> {
    if capability == "all" {
        return models;
    }
    let mut matched: Vec<AiModelItem> = models
        .iter()
        .filter(|m| m.capability_hints.iter().any(|c| c == capability))
        .cloned()
        .collect();
    // If provider lists generic chat/local models without explicit vision tags, include chat models as fallback for vision so user can pick custom proxies.
    if capability == "vision" && matched.is_empty() {
        matched = models
            .into_iter()
            .filter(|m| !m.capability_hints.iter().any(|c| c == "embedding"))
            .collect();
    }
    matched
}

fn parse_gemini_models(body: &Value, recommended_ids: &HashSet<String>) -> Vec<AiModelItem> {
    let Some(arr) = body["models"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(raw_name) = item["name"].as_str() else {
            continue;
        };
        let id = raw_name.trim_start_matches("models/").trim().to_string();
        if id.is_empty() {
            continue;
        }
        let methods: Vec<&str> = item["supportedGenerationMethods"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let hints = infer_capability_hints(&id, &methods);
        if hints.is_empty() {
            continue;
        }
        let display_name = item["displayName"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let context_window = item["inputTokenLimit"].as_u64();
        out.push(AiModelItem {
            recommended: recommended_ids.contains(&id),
            id,
            display_name,
            capability_hints: hints,
            context_window,
        });
    }
    out
}

fn parse_openai_models(body: &Value, recommended_ids: &HashSet<String>) -> Vec<AiModelItem> {
    let arr = body["data"]
        .as_array()
        .or_else(|| body["models"].as_array())
        .or_else(|| body.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(id_raw) = item["id"].as_str() else {
            continue;
        };
        let id = id_raw.trim().to_string();
        if id.is_empty() {
            continue;
        }
        let hints = infer_capability_hints(&id, &[]);
        if hints.is_empty() {
            continue;
        }
        let display_name = item["name"]
            .as_str()
            .or_else(|| item["display_name"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let context_window = item["context_length"]
            .as_u64()
            .or_else(|| item["context_window"].as_u64());
        out.push(AiModelItem {
            recommended: recommended_ids.contains(&id),
            id,
            display_name,
            capability_hints: hints,
            context_window,
        });
    }
    out
}

fn parse_ollama_models(body: &Value, recommended_ids: &HashSet<String>) -> Vec<AiModelItem> {
    let Some(arr) = body["models"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(name_raw) = item["name"].as_str().or_else(|| item["model"].as_str()) else {
            continue;
        };
        let id = name_raw.trim().to_string();
        if id.is_empty() {
            continue;
        }
        let hints = infer_capability_hints(&id, &[]);
        let display_name = item["details"]["parameter_size"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|sz| format!("{id} ({sz})"))
            .unwrap_or_else(|| id.clone());
        out.push(AiModelItem {
            recommended: recommended_ids.contains(&id),
            id,
            display_name,
            capability_hints: if hints.is_empty() {
                vec!["chat".to_string()]
            } else {
                hints
            },
            context_window: None,
        });
    }
    out
}

// ---------------------------------------------------------------- Model List Cache & Live Fetcher

#[derive(Clone)]
struct CachedModels {
    fetched_at_instant: Instant,
    fetched_at_unix: i64,
    models: Vec<AiModelItem>,
}

#[derive(Clone, Default)]
pub struct ModelListCache {
    entries: Arc<Mutex<HashMap<String, CachedModels>>>,
}

impl ModelListCache {
    pub fn clear(&self) {
        self.entries.lock().unwrap().clear();
    }

    pub fn get(&self, key: &str) -> Option<(i64, Vec<AiModelItem>)> {
        let mut map = self.entries.lock().unwrap();
        if let Some(entry) = map.get(key) {
            if entry.fetched_at_instant.elapsed() <= MODEL_CACHE_TTL {
                return Some((entry.fetched_at_unix, entry.models.clone()));
            }
            map.remove(key);
        }
        None
    }

    pub fn put(&self, key: String, fetched_at_unix: i64, models: Vec<AiModelItem>) {
        let mut map = self.entries.lock().unwrap();
        map.retain(|_, v| v.fetched_at_instant.elapsed() <= MODEL_CACHE_TTL);
        if map.len() >= 64 {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, v)| v.fetched_at_instant)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(
            key,
            CachedModels {
                fetched_at_instant: Instant::now(),
                fetched_at_unix,
                models,
            },
        );
    }
}

fn sanitize_secret_text(raw: &str, secret: Option<&str>) -> String {
    let mut s = raw.trim().replace(['\n', '\r'], " ");
    if let Some(sec) = secret.filter(|k| !k.is_empty()) {
        s = s.replace(sec, "[REDACTED]");
    }
    s.chars().take(240).collect()
}

pub fn normalize_openai_v1_url(base_url: &str, suffix: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    let sfx = suffix.trim_start_matches('/');
    if trimmed.ends_with("/v1")
        || trimmed.ends_with("/compatible-mode/v1")
        || trimmed.ends_with("/api/v1")
    {
        format!("{trimmed}/{sfx}")
    } else {
        format!("{trimmed}/v1/{sfx}")
    }
}

/// Fetches models from the upstream provider with 5-minute caching and 10-second timeout.
/// On network error, timeout, missing credentials, or HTTP error, gracefully falls back to
/// built-in recommended models and surfaces a sanitized `warning` message.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_provider_models(
    http: &reqwest::Client,
    http_local: &reqwest::Client,
    cache: &ModelListCache,
    provider: &str,
    base_url: &str,
    api_key: Option<&str>,
    capability: &str,
    force_refresh: bool,
) -> ApiResult<AiModelsResp> {
    fetch_provider_models_with_timeout(
        http,
        http_local,
        cache,
        provider,
        base_url,
        api_key,
        capability,
        force_refresh,
        MODEL_FETCH_TIMEOUT,
    )
    .await
}

/// Same as `fetch_provider_models`, with an explicit per-request timeout (used in tests).
#[allow(clippy::too_many_arguments)]
pub async fn fetch_provider_models_with_timeout(
    http: &reqwest::Client,
    http_local: &reqwest::Client,
    cache: &ModelListCache,
    provider: &str,
    base_url: &str,
    api_key: Option<&str>,
    capability: &str,
    force_refresh: bool,
    timeout: Duration,
) -> ApiResult<AiModelsResp> {
    let tmpl = find_provider(provider)
        .ok_or_else(|| ApiError::bad(format!("unknown AI provider '{provider}'")))?;
    let cap = match capability.trim() {
        "" | "all" => "all",
        "vision" => "vision",
        "embedding" => "embedding",
        other => {
            return Err(ApiError::bad(format!(
                "capability must be one of vision|embedding|all, got '{other}'"
            )))
        }
    };

    let effective_base = if base_url.trim().is_empty() {
        tmpl.default_base_url.to_string()
    } else {
        base_url.trim().trim_end_matches('/').to_string()
    };

    let fallback = |warning: String| AiModelsResp {
        provider: provider.to_string(),
        source: "fallback".to_string(),
        fetched_at: now(),
        warning: Some(warning),
        models: builtin_models_for_provider(provider, cap),
    };

    if effective_base.is_empty() {
        return Ok(fallback(
            "未配置 Base URL，已显示内置推荐模型列表".to_string(),
        ));
    }
    if tmpl.requires_api_key && api_key.is_none_or(|k| k.trim().is_empty()) {
        return Ok(fallback(
            "尚未配置该服务商 API Key，已显示内置推荐模型列表".to_string(),
        ));
    }

    let key_fp = api_key
        .filter(|k| !k.trim().is_empty())
        .map(sha256_hex)
        .unwrap_or_else(|| "nokey".to_string());
    let cache_key = format!("{provider}|{effective_base}|{key_fp}");

    if !force_refresh {
        if let Some((fetched_at, all_models)) = cache.get(&cache_key) {
            return Ok(AiModelsResp {
                provider: provider.to_string(),
                source: "cache".to_string(),
                fetched_at,
                warning: None,
                models: filter_by_capability(all_models, cap),
            });
        }
    }

    let url = match tmpl.protocol {
        ProviderProtocol::Gemini => format!("{effective_base}/v1beta/models?pageSize=200"),
        ProviderProtocol::Anthropic => {
            if effective_base.ends_with("/v1") {
                format!("{effective_base}/models?limit=100")
            } else {
                format!("{effective_base}/v1/models?limit=100")
            }
        }
        ProviderProtocol::Ollama => format!("{effective_base}/api/tags"),
        ProviderProtocol::OpenAiCompatible => normalize_openai_v1_url(&effective_base, "models"),
    };

    let is_local = url::Url::parse(&url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| matches!(h, "127.0.0.1" | "localhost" | "::1" | "[::1]"))
        })
        .unwrap_or(false);
    let client = if is_local { http_local } else { http };

    let mut req = client.get(&url).timeout(timeout);
    match tmpl.protocol {
        ProviderProtocol::Gemini => {
            if let Some(k) = api_key.filter(|k| !k.is_empty()) {
                req = req.header("x-goog-api-key", k);
            }
        }
        ProviderProtocol::Anthropic => {
            if let Some(k) = api_key.filter(|k| !k.is_empty()) {
                req = req
                    .header("x-api-key", k)
                    .header("anthropic-version", "2023-06-01");
            }
        }
        ProviderProtocol::OpenAiCompatible => {
            if let Some(k) = api_key.filter(|k| !k.is_empty()) {
                req = req.header("authorization", format!("Bearer {k}"));
            }
        }
        ProviderProtocol::Ollama => {
            if let Some(k) = api_key.filter(|k| !k.is_empty()) {
                req = req.header("authorization", format!("Bearer {k}"));
            }
        }
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let reason = if e.is_timeout() {
                "请求上游模型列表超时（10s），已回退至内置推荐列表".to_string()
            } else {
                format!(
                    "拉取上游模型列表失败（{}），已回退至内置推荐列表",
                    sanitize_secret_text(&e.to_string(), api_key)
                )
            };
            return Ok(fallback(reason));
        }
    };

    let status = resp.status();
    if !status.is_success() {
        let body_text = resp.text().await.unwrap_or_default();
        let snippet = sanitize_secret_text(&body_text, api_key);
        return Ok(fallback(format!(
            "上游返回 HTTP {}（{}），已回退至内置推荐列表",
            status.as_u16(),
            snippet
        )));
    }

    let body: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            return Ok(fallback(format!(
                "解析上游模型列表 JSON 失败（{}），已回退至内置推荐列表",
                sanitize_secret_text(&e.to_string(), api_key)
            )));
        }
    };

    let rec_ids: HashSet<String> = builtin_models_for_provider(provider, "all")
        .into_iter()
        .filter(|m| m.recommended)
        .map(|m| m.id)
        .collect();

    let mut parsed = match tmpl.protocol {
        ProviderProtocol::Gemini => parse_gemini_models(&body, &rec_ids),
        ProviderProtocol::Ollama => parse_ollama_models(&body, &rec_ids),
        ProviderProtocol::Anthropic | ProviderProtocol::OpenAiCompatible => {
            parse_openai_models(&body, &rec_ids)
        }
    };

    // Deduplicate & sort recommended first, then alphabetically.
    let mut seen = HashSet::new();
    parsed.retain(|m| seen.insert(m.id.clone()));
    parsed.sort_by(|a, b| {
        b.recommended
            .cmp(&a.recommended)
            .then_with(|| a.id.cmp(&b.id))
    });

    if parsed.is_empty() {
        return Ok(fallback(
            "上游返回空模型列表，已回退至内置推荐列表".to_string(),
        ));
    }

    let fetched_at = now();
    cache.put(cache_key, fetched_at, parsed.clone());

    Ok(AiModelsResp {
        provider: provider.to_string(),
        source: "upstream".to_string(),
        fetched_at,
        warning: None,
        models: filter_by_capability(parsed, cap),
    })
}
