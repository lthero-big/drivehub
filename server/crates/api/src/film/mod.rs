//! One-click vertical short-film engine (RHEA-986):
//! - Versioned template JSON schema & strict validation (`schema`, `templates`)
//! - Beat-table music catalog & Stage 1 test audio synthesizer (`music`)
//! - Rule-based AI-free photo selection & deduplication (`picker`)
//! - Subject/text-preserving cropping & geometric caption avoidance (`layout`)
//! - 6 fancy text styles with embedded Google Fonts + Noto CJK fallback (`fancy`)
//! - In-process 1080×1920 @ 30fps compositor + two-pass loudnorm ffmpeg muxer (`render`, `audio`)
//! - Global single-render task queue, restart recovery, ACL & remote mount guard (`queue`, `api`)
pub mod api;
pub mod audio;
pub mod fancy;
pub mod layout;
pub mod music;
pub mod picker;
pub mod queue;
pub mod render;
pub mod schema;
pub mod templates;

pub use queue::{FilmConfig, FilmEngine};
