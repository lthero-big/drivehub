//! One-click vertical short-film engine (RHEA-986 & RHEA-987):
//! - Versioned template JSON schema & strict validation (`schema`, `templates`)
//! - Pure-Rust beat/tempo/section detection & C2PA inspection (`beat`)
//! - Beat-table music catalog (`manifest.json` + sidecars + cached beats + test synth) (`music`)
//! - Rule-based AI-free photo selection & deduplication (`picker`)
//! - Subject/text-preserving cropping & geometric caption avoidance (`layout`)
//! - 6 fancy text styles with embedded Google Fonts + Noto CJK fallback (`fancy`)
//! - In-process 1080×1920 @ 30fps compositor + two-pass loudnorm ffmpeg muxer (`render`, `audio`)
//! - AI director, privacy-safe vision, copywriting & template design (`ai`)
//! - Strictly idempotent on-demand AI music composition (`compose`)
//! - Global single-render task queue, restart recovery, ACL & remote mount guard (`queue`, `api`)
pub mod ai;
pub mod api;
pub mod audio;
pub mod beat;
pub mod compose;
pub mod fancy;
pub mod layout;
pub mod music;
pub mod picker;
pub mod queue;
pub mod render;
pub mod schema;
pub mod templates;
pub mod work_cache;

pub use queue::{FilmConfig, FilmEngine};
