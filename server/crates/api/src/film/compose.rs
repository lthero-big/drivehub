//! On-demand AI Music Composition (`lyria-4` via `/v1beta/interactions`) with:
//! - Official Interactions API `steps[]` (`type=model_output` -> `content[]` -> `type=audio`)
//!   parsing (with legacy `outputs[]` fallback) and raw-response preservation on parse failure
//! - Detached background task execution so client disconnect / page refresh NEVER cancels
//!   in-flight generation or loses paid results; polling with the same `idempotency_key`
//!   retrieves the completed track with zero double-charging
//! - Startup recovery marking stale `pending` compositions as failed ("可能已扣费") and
//!   conservatively logging uncertain/timed-out charges to `ai_usage_logs` & budget
//! - Real beat & climax alignment (climax deviation <= 1 beat) with automatic compliant
//!   library fallback + explicit cost notice.
use crate::auth::now;
use crate::film::ai::{redact_secret, sanitize_untrusted_text, FilmAiError};
use crate::film::beat::{align_analysis_to_template, analyze_audio_file, detect_audio_c2pa};
use crate::film::music::{
    composed_dir_for_user, resolve_track_for_user, select_default_music, ExternalTrackSidecar,
};
use crate::film::queue::FilmConfig;
use crate::film::schema::{FilmTemplate, MusicTrack, SectionKind};
use crate::gallery::ai::ResolvedAiConfig;
use crate::gallery::ai_catalog::find_provider;
use crate::gallery::ai_usage::{
    check_budget_block_reason, compute_budget_status, record_usage_log, NewUsageLog, TokenUsage,
};
use crate::gallery::types::AiBudgetStatus;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MusicComposeEstimateResponse {
    pub configured: bool,
    pub provider: String,
    pub model: String,
    pub api_revision: String,
    pub estimated_cost_usd: f64,
    pub currency: String,
    pub budget: AiBudgetStatus,
    pub would_exceed_budget: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ComposeMusicResponse {
    /// Effective music track ready to use (either the newly composed track or fallback library track).
    pub track: MusicTrack,
    /// ID of the composed audio asset (differs from `track.id` when alignment failed and fallback was used).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated_track_id: Option<String>,
    pub idempotency_key: String,
    pub reused_idempotency: bool,
    pub alignment_ok: bool,
    pub fallback_used: bool,
    pub charged: bool,
    pub charged_cost_usd: f64,
    pub provider: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_bpm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct CompositionRow {
    track_id: String,
    #[allow(dead_code)]
    owner_id: i64,
    idempotency_key: String,
    #[allow(dead_code)]
    template_id: String,
    status: String,
    provider: String,
    model: String,
    cost_usd: f64,
    charged: i64,
    detected_bpm: Option<f64>,
    alignment_ok: i64,
    fallback_music_id: Option<String>,
    notice: Option<String>,
    error_message: Option<String>,
}

/// In-memory single-flight coordinator preventing concurrent identical `(owner_id, idempotency_key)`
/// requests from racing or firing duplicate upstream billing calls, while allowing detached
/// background tasks to notify waiting HTTP handlers upon completion.
#[derive(Default)]
pub struct ComposeCoordinator {
    in_flight: Mutex<HashMap<(i64, String), Arc<Notify>>>,
}

impl ComposeCoordinator {
    fn register(&self, owner_id: i64, key: &str) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        self.in_flight
            .lock()
            .unwrap()
            .insert((owner_id, key.to_string()), Arc::clone(&notify));
        notify
    }

    fn get(&self, owner_id: i64, key: &str) -> Option<Arc<Notify>> {
        self.in_flight
            .lock()
            .unwrap()
            .get(&(owner_id, key.to_string()))
            .cloned()
    }

    fn finish(&self, owner_id: i64, key: &str) {
        if let Some(n) = self
            .in_flight
            .lock()
            .unwrap()
            .remove(&(owner_id, key.to_string()))
        {
            n.notify_waiters();
        }
    }
}

struct OwnedInFlightGuard {
    coord: Arc<ComposeCoordinator>,
    owner_id: i64,
    key: String,
}

impl Drop for OwnedInFlightGuard {
    fn drop(&mut self) {
        self.coord.finish(self.owner_id, &self.key);
    }
}

/// Recovers any compositions left in `pending` after an abrupt server restart:
/// marks them `failed` with `charged = 1` and a clear "可能已扣费" notice, and records
/// conservative `uncertain` usage entries in `ai_usage_logs` so budget accounting never undercounts.
pub async fn recover_stale_compositions(db: &SqlitePool) -> sqlx::Result<u64> {
    #[derive(sqlx::FromRow)]
    struct StaleRow {
        id: i64,
        provider: String,
        model: String,
        cost_usd: f64,
        charged: i64,
    }

    let stale: Vec<StaleRow> = sqlx::query_as(
        "SELECT id, provider, model, cost_usd, charged FROM film_music_compositions WHERE status = 'pending'",
    )
    .fetch_all(db)
    .await?;

    if stale.is_empty() {
        return Ok(0);
    }

    let ts = now();
    let msg = "服务重启导致作曲中断，本次可能已扣费，请检查账单与用量记录后再决定是否重新生成";
    for row in &stale {
        if row.charged == 0 && row.cost_usd > 0.0 {
            let _ = record_usage_log(
                db,
                NewUsageLog {
                    provider: &row.provider,
                    model: &row.model,
                    task_type: "film_music",
                    gallery_id: None,
                    photo_rel: None,
                    usage: TokenUsage::default(),
                    image_count: 0,
                    latency_ms: 0,
                    estimated_cost_usd: row.cost_usd,
                    status: "uncertain",
                    error_msg: Some(msg),
                },
            )
            .await;
        }
        let _ = sqlx::query(
            "UPDATE film_music_compositions
             SET status = 'failed', charged = 1, error_message = ?, updated_at = ?
             WHERE id = ? AND status = 'pending'",
        )
        .bind(msg)
        .bind(ts)
        .bind(row.id)
        .execute(db)
        .await;
    }

    Ok(stale.len() as u64)
}

/// Computes pre-click cost estimate for "为这条片作曲".
pub async fn estimate_music_compose(
    db: &SqlitePool,
    cfg: &ResolvedAiConfig,
) -> Result<MusicComposeEstimateResponse, sqlx::Error> {
    let budget = compute_budget_status(db, &cfg.budget).await?;
    let cost = cfg.film.music_price_per_call_usd.max(0.0);
    let would_exceed_daily = budget
        .daily_remaining_usd
        .is_some_and(|rem| cost > rem && cfg.budget.hard_stop);
    let would_exceed_monthly = budget
        .monthly_remaining_usd
        .is_some_and(|rem| cost > rem && cfg.budget.hard_stop);
    let would_exceed_budget = budget.blocked || would_exceed_daily || would_exceed_monthly;
    let configured = cfg.film_music_configured();
    let warning = if !configured {
        Some("尚未在 AI 中心配置作曲服务商或 API 密钥".into())
    } else if would_exceed_budget {
        Some("当前 AI 预算不足以完成本次作曲，已阻止扣费".into())
    } else {
        None
    };

    Ok(MusicComposeEstimateResponse {
        configured,
        provider: cfg.film.music_provider.clone(),
        model: cfg.film.music_model.clone(),
        api_revision: cfg.film.music_api_revision.clone(),
        estimated_cost_usd: cost,
        currency: "USD".into(),
        budget,
        would_exceed_budget,
        warning,
    })
}

/// Builds a pure-instrumental prompt specifying exact BPM, per-section instrumentation & drum
/// entry/exit, a deliberate +1.5s late climax drop, and extra duration headroom so start-trimming
/// reliably aligns the generated climax onto the template's Hero/Climax beat.
pub fn build_music_compose_prompt(template: &FilmTemplate, user_hint: Option<&str>) -> String {
    let sec_per_beat = 60.0 / template.bpm.max(40.0);
    // Shift requested section timestamps later by 1.5s so the track naturally starts with a
    // short atmospheric intro and hits the main drop 1–2s after the template's raw Hero time,
    // allowing exact downbeat alignment via start trimming.
    const LEAD_IN_SECS: f64 = 1.5;

    let section_cue = |kind: SectionKind| -> &'static str {
        match kind {
            SectionKind::Intro => {
                "Intro: soft atmospheric pads, piano or acoustic guitar only, NO full drum kit yet"
            }
            SectionKind::Verse | SectionKind::Day => {
                "Verse: light melodic groove and gentle bass pulse, soft rim/shaker only, hold back full drums"
            }
            SectionKind::Build | SectionKind::Quick => {
                "Build-up: rising synth/strings and snare roll tension building directly into the climax drop, still no heavy full kit until the drop"
            }
            SectionKind::Hero | SectionKind::Climax => {
                "CLIMAX DROP: full punchy drum kit (kick, crisp snare, hats) and full energetic lead instrumentation burst in loudly with a clear dynamic lift"
            }
            SectionKind::Tri | SectionKind::City => {
                "High-energy chorus: keep full driving drums, punchy bassline, and bright melody"
            }
            SectionKind::Calm => {
                "Calm bridge: drop out heavy drums completely to warm stripped-back piano, strings, or soft pads"
            }
            SectionKind::Again | SectionKind::Rewind => {
                "Energetic return: drums and main rhythm kick back in crisply"
            }
            SectionKind::Ending => {
                "Outro: gently release drums and resolve warmly with a smooth fade-out tail"
            }
        }
    };

    // Merge consecutive shots with the same SectionKind when `template.sections` is empty.
    let mut merged: Vec<(SectionKind, f64)> = Vec::new();
    if !template.sections.is_empty() {
        for sec in &template.sections {
            merged.push((sec.name, sec.beats));
        }
    } else {
        for shot in &template.shots {
            if let Some(last) = merged.last_mut() {
                if last.0 == shot.section {
                    last.1 += shot.beats;
                    continue;
                }
            }
            merged.push((shot.section, shot.beats));
        }
    }

    let mut section_lines = Vec::new();
    let mut beat_acc = 0.0f64;
    let mut hero_target_secs: Option<f64> = None;
    section_lines.push(format!(
        "0.0-{LEAD_IN_SECS:.1}s: Quiet clean rhythmic lead-in (soft pulse, no heavy drums)"
    ));
    for (kind, beats) in merged {
        let s0 = LEAD_IN_SECS + beat_acc * sec_per_beat;
        if hero_target_secs.is_none() && matches!(kind, SectionKind::Hero | SectionKind::Climax) {
            hero_target_secs = Some(s0);
        }
        beat_acc += beats;
        let s1 = LEAD_IN_SECS + beat_acc * sec_per_beat;
        section_lines.push(format!("{s0:.1}-{s1:.1}s: {}", section_cue(kind)));
    }
    let total_secs = beat_acc * sec_per_beat;
    let target_len = (total_secs + 5.0).clamp(34.0, 40.0);
    let hero_note = hero_target_secs
        .map(|h| {
            format!(
                " Place the primary dynamic climax drop right around {h:.1}s (about 1.5s after the raw template hero so trimming the start aligns cleanly); keep volume noticeably lower before {h:.1}s without full drums, then bring the full drum kit and full energy in decisively at {h:.1}s."
            )
        })
        .unwrap_or_default();

    let base_style = template
        .music_prompt
        .as_deref()
        .map(|s| sanitize_untrusted_text(s, 320))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            format!(
                "Modern cinematic background score matching {} mood",
                sanitize_untrusted_text(&template.name, 40)
            )
        });
    let extra = user_hint
        .map(|s| sanitize_untrusted_text(s, 180))
        .filter(|s| !s.is_empty())
        .map(|h| format!(" Additional mood cue: {h}."))
        .unwrap_or_default();

    format!(
        "Instrumental only, strictly no vocals, no singing, no spoken words. \
         Steady {:.0} BPM, total length around {:.0} seconds (leaving 4–6 seconds extra headroom at the end for beat trimming) with clear, crisp rhythmic downbeats. \
         Style: {base_style}.{extra}{hero_note} \
         Detailed timed arrangement with instrumentation and drum entry/exit: {}.",
        template.bpm,
        target_len,
        section_lines.join("; ")
    )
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

fn extract_audio_from_block(item: &Value) -> Result<Option<(Vec<u8>, String)>, String> {
    let is_audio = item.get("type").and_then(|v| v.as_str()) == Some("audio")
        || item
            .get("mime_type")
            .or_else(|| item.get("mimeType"))
            .and_then(|v| v.as_str())
            .is_some_and(|m| m.starts_with("audio/"))
        || item.get("audio").and_then(|v| v.as_str()).is_some();
    if !is_audio {
        return Ok(None);
    }
    let data_str = item
        .get("data")
        .and_then(|v| v.as_str())
        .or_else(|| item.get("audio").and_then(|v| v.as_str()))
        .or_else(|| item["audio"]["data"].as_str())
        .or_else(|| item["inline_data"]["data"].as_str())
        .or_else(|| item["inlineData"]["data"].as_str());
    let Some(b64) = data_str else {
        return Ok(None);
    };
    let mime = item
        .get("mime_type")
        .or_else(|| item.get("mimeType"))
        .and_then(|v| v.as_str())
        .or_else(|| item["audio"]["mime_type"].as_str())
        .or_else(|| item["audio"]["mimeType"].as_str())
        .or_else(|| item["inline_data"]["mime_type"].as_str())
        .or_else(|| item["inlineData"]["mimeType"].as_str())
        .unwrap_or("audio/mp3")
        .to_string();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| format!("作曲返回的 base64 音频解码失败: {e}"))?;
    if bytes.is_empty() {
        return Ok(None);
    }
    Ok(Some((bytes, mime)))
}

/// Extracts base64 audio from Google Gemini Interactions API response:
/// 1. Official 2026-05-20+ schema: `steps[]` (`type == "model_output"` -> `content[]` -> `type == "audio"`)
/// 2. Secondary compatibility fallback: legacy `outputs[]` and top-level `output_audio` / `audio`.
pub fn extract_audio_from_interactions_response(resp: &Value) -> Result<(Vec<u8>, String), String> {
    // 1. Official `steps[]` schema (preferred).
    if let Some(steps) = resp.get("steps").and_then(|v| v.as_array()) {
        // Prefer `model_output` steps first, then scan any step carrying `content[]`.
        for pass_model_only in [true, false] {
            for step in steps {
                let stype = step.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if pass_model_only && stype != "model_output" {
                    continue;
                }
                if let Some(contents) = step.get("content").and_then(|v| v.as_array()) {
                    for block in contents {
                        if let Some(found) = extract_audio_from_block(block)? {
                            return Ok(found);
                        }
                    }
                }
                if let Some(found) = extract_audio_from_block(step)? {
                    return Ok(found);
                }
            }
        }
    }

    // 2. Convenience shortcut `output_audio` / `audio`.
    for key in ["output_audio", "audio"] {
        if let Some(obj) = resp.get(key) {
            if let Some(found) = extract_audio_from_block(obj)? {
                return Ok(found);
            }
        }
    }

    // 3. Legacy `outputs[]` compatibility fallback.
    if let Some(outputs) = resp.get("outputs").and_then(|v| v.as_array()) {
        for item in outputs {
            if let Some(found) = extract_audio_from_block(item)? {
                return Ok(found);
            }
        }
    }

    Err("作曲接口响应中缺少音频数据（未在 steps[].content[] 中找到 audio 块）".into())
}

fn ext_from_mime(mime: &str) -> &'static str {
    let m = mime.to_ascii_lowercase();
    if m.contains("wav") {
        "wav"
    } else if m.contains("ogg") {
        "ogg"
    } else if m.contains("flac") {
        "flac"
    } else if m.contains("mp4") || m.contains("m4a") || m.contains("aac") {
        "m4a"
    } else {
        "mp3"
    }
}

/// Persists raw upstream response bytes when a paid 200 OK response fails parsing so the
/// paid audio payload is NEVER lost and can be inspected/recovered.
fn preserve_raw_paid_response(
    film_cfg: &FilmConfig,
    owner_id: i64,
    track_id: &str,
    raw_body: &str,
    secret: Option<&str>,
) -> Option<String> {
    let user_dir = composed_dir_for_user(&film_cfg.music_dir(), owner_id);
    if std::fs::create_dir_all(&user_dir).is_err() {
        return None;
    }
    let filename = format!("{track_id}.raw_response.json");
    let path = user_dir.join(&filename);
    let sanitized = if let Some(sec) = secret.filter(|k| !k.is_empty()) {
        raw_body.replace(sec, "[REDACTED]")
    } else {
        raw_body.to_string()
    };
    if std::fs::write(&path, sanitized.as_bytes()).is_ok() {
        Some(filename)
    } else {
        None
    }
}

/// Runs strictly idempotent on-demand AI music composition inside a detached background task.
/// Guarantees that:
/// - Rapid clicks, page refreshes, and client disconnects NEVER cancel in-flight generation
///   or trigger a second upstream billing call
/// - Re-querying with the same `idempotency_key` after disconnect/refresh retrieves the result
/// - Timeouts / uncertain failures record conservative `uncertain` cost into `ai_usage_logs`.
#[allow(clippy::too_many_arguments)]
pub async fn compose_music_idempotent(
    db: &SqlitePool,
    coord: &Arc<ComposeCoordinator>,
    film_cfg: &FilmConfig,
    ai_cfg: &ResolvedAiConfig,
    owner_id: i64,
    idempotency_key: &str,
    template: &FilmTemplate,
    user_hint: Option<&str>,
    film_job_id: Option<i64>,
) -> Result<ComposeMusicResponse, FilmAiError> {
    let key = idempotency_key.trim();
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(FilmAiError::InvalidFormat(
            "idempotency_key 必须为 1–128 位安全 ASCII 字符（字母/数字/-/_/.）".into(),
        ));
    }

    let provider = ai_cfg.film.music_provider.clone();
    let model = ai_cfg.film.music_model.clone();
    let price_usd = ai_cfg.film.music_price_per_call_usd.max(0.0);
    let prompt = build_music_compose_prompt(template, user_hint);
    let track_id = format!("ai_music_{}_{:08x}", now(), rand::random::<u32>());
    let ts = now();

    // 1. Atomic idempotency reservation in SQLite.
    let inserted = sqlx::query(
        "INSERT OR IGNORE INTO film_music_compositions (
            track_id, owner_id, idempotency_key, film_job_id, template_id, status,
            provider, model, prompt, cost_usd, charged, alignment_ok, created_at, updated_at
         ) VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, 0, 0, ?, ?)",
    )
    .bind(&track_id)
    .bind(owner_id)
    .bind(key)
    .bind(film_job_id)
    .bind(&template.id)
    .bind(&provider)
    .bind(&model)
    .bind(&prompt)
    .bind(price_usd)
    .bind(ts)
    .bind(ts)
    .execute(db)
    .await
    .map_err(|e| FilmAiError::Upstream(format!("写入作曲幂等记录失败: {e}")))?;

    if inserted.rows_affected() == 0 {
        // Another request already owns `(owner_id, key)`. If its background task is still running,
        // wait for completion; then load the persisted result (reused_idempotency = true).
        if let Some(notify) = coord.get(owner_id, key) {
            let _ = tokio::time::timeout(Duration::from_secs(130), notify.notified()).await;
        }
        return load_existing_composition(db, film_cfg, owner_id, key, true).await;
    }

    // 2. Register in-flight notifier and spawn DETACHED background task so client disconnect
    //    NEVER cancels the upstream call or abandons a paid response!
    let notify = coord.register(owner_id, key);
    let bg_db = db.clone();
    let bg_coord = Arc::clone(coord);
    let bg_film_cfg = film_cfg.clone();
    let bg_ai_cfg = ai_cfg.clone();
    let bg_key = key.to_string();
    let bg_track_id = track_id.clone();
    let bg_template = template.clone();
    let bg_prompt = prompt.clone();

    tokio::spawn(async move {
        let _guard = OwnedInFlightGuard {
            coord: bg_coord,
            owner_id,
            key: bg_key.clone(),
        };
        execute_compose_background(
            &bg_db,
            &bg_film_cfg,
            &bg_ai_cfg,
            owner_id,
            &bg_key,
            &bg_track_id,
            &bg_template,
            &bg_prompt,
        )
        .await;
    });

    // Wait for our background task to finish (if client disconnects here, background task continues!).
    let _ = tokio::time::timeout(Duration::from_secs(130), notify.notified()).await;
    load_existing_composition(db, film_cfg, owner_id, key, false).await
}

#[allow(clippy::too_many_arguments)]
async fn execute_compose_background(
    db: &SqlitePool,
    film_cfg: &FilmConfig,
    ai_cfg: &ResolvedAiConfig,
    owner_id: i64,
    key: &str,
    track_id: &str,
    template: &FilmTemplate,
    prompt: &str,
) {
    let provider = ai_cfg.film.music_provider.clone();
    let model = ai_cfg.film.music_model.clone();
    let price_usd = ai_cfg.film.music_price_per_call_usd.max(0.0);

    // 1. Validate configuration & budget BEFORE calling upstream (charged remains 0 on reject).
    if !ai_cfg.film_music_configured() {
        let msg = "尚未在 AI 中心配置作曲服务商或 API 密钥";
        mark_compose_failed(
            db,
            owner_id,
            key,
            false,
            0.0,
            &format!("not_configured:{msg}"),
        )
        .await;
        return;
    }

    let Some(tmpl) = find_provider(&provider) else {
        let msg = format!("not_configured:未知的作曲服务商: {provider}");
        mark_compose_failed(db, owner_id, key, false, 0.0, &msg).await;
        return;
    };
    let Some(cred) = ai_cfg.provider_cred(&provider) else {
        mark_compose_failed(
            db,
            owner_id,
            key,
            false,
            0.0,
            "not_configured:未找到作曲服务商凭据配置",
        )
        .await;
        return;
    };
    let secret = cred.api_key.as_deref();

    if let Ok(Some(reason)) = check_budget_block_reason(db, &ai_cfg.budget).await {
        let _ = record_usage_log(
            db,
            NewUsageLog {
                provider: &provider,
                model: &model,
                task_type: "film_music",
                gallery_id: None,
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
        mark_compose_failed(db, owner_id, key, false, 0.0, &format!("budget:{reason}")).await;
        return;
    }
    if ai_cfg.budget.hard_stop {
        if let Ok(st) = compute_budget_status(db, &ai_cfg.budget).await {
            let over_daily = st.daily_remaining_usd.is_some_and(|rem| price_usd > rem);
            let over_monthly = st.monthly_remaining_usd.is_some_and(|rem| price_usd > rem);
            if over_daily || over_monthly {
                let reason =
                    format!("剩余 AI 预算不足以支付本次作曲费用（约 ${price_usd:.2}），已阻止扣费");
                let _ = record_usage_log(
                    db,
                    NewUsageLog {
                        provider: &provider,
                        model: &model,
                        task_type: "film_music",
                        gallery_id: None,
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
                mark_compose_failed(db, owner_id, key, false, 0.0, &format!("budget:{reason}"))
                    .await;
                return;
            }
        }
    }

    // 2. Call upstream `POST /v1beta/interactions` ONCE (NO automatic retry to prevent double-charge!).
    let url = format!(
        "{}/v1beta/interactions",
        cred.base_url.trim_end_matches('/')
    );
    let timeout_secs = std::env::var("DRIVEHUB_FILM_MUSIC_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(120)
        .clamp(3, 300);
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(timeout_secs));
    if is_loopback_url(&url) {
        builder = builder.no_proxy();
    }
    let client = builder.build().unwrap_or_else(|_| reqwest::Client::new());

    let mut req = client
        .post(&url)
        .header("content-type", "application/json")
        .header("Api-Revision", &ai_cfg.film.music_api_revision);
    if tmpl.requires_api_key {
        if let Some(k) = secret {
            req = req.header("x-goog-api-key", k);
        }
    }
    let body = json!({
        "model": model,
        "input": prompt
    });

    let t0 = Instant::now();
    let send_res = req.json(&body).send().await;
    let latency_ms = t0.elapsed().as_millis() as u64;

    let resp = match send_res {
        Ok(r) => r,
        Err(e) => {
            // Timeout or network interruption AFTER request dispatch: upstream may have already
            // generated and billed! Conservatively record `uncertain` cost into usage & budget!
            let (prefix, msg) = if e.is_timeout() {
                (
                    "timeout",
                    format!(
                        "作曲请求超时（本次可能已扣费约 ${price_usd:.2}，已计入用量与预算；为避免重复扣费已锁定本次请求）"
                    ),
                )
            } else {
                let clean = redact_secret(&e.to_string(), secret);
                (
                    "upstream",
                    format!(
                        "作曲网络请求中断（本次可能已扣费约 ${price_usd:.2}，已计入用量与预算）：{clean}"
                    ),
                )
            };
            let _ = record_usage_log(
                db,
                NewUsageLog {
                    provider: &provider,
                    model: &model,
                    task_type: "film_music",
                    gallery_id: None,
                    photo_rel: None,
                    usage: TokenUsage::default(),
                    image_count: 0,
                    latency_ms,
                    estimated_cost_usd: price_usd,
                    status: "uncertain",
                    error_msg: Some(&msg),
                },
            )
            .await;
            mark_compose_failed(
                db,
                owner_id,
                key,
                true,
                price_usd,
                &format!("{prefix}:{msg}"),
            )
            .await;
            return;
        }
    };

    let status = resp.status();
    let resp_text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let snippet = redact_secret(&resp_text, secret);
        let lower = snippet.to_ascii_lowercase();
        let (prefix, msg) = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            (
                "rate_limit",
                "作曲服务商触发限流（HTTP 429），请稍后再试".to_string(),
            )
        } else if status == reqwest::StatusCode::GATEWAY_TIMEOUT
            || status == reqwest::StatusCode::REQUEST_TIMEOUT
        {
            (
                "timeout",
                format!(
                    "作曲服务商超时（HTTP {}，本次可能已扣费约 ${price_usd:.2}，已计入用量与预算）",
                    status.as_u16()
                ),
            )
        } else if lower.contains("safety")
            || lower.contains("blocked")
            || lower.contains("prohibited")
        {
            ("blocked", "作曲提示词被服务商安全策略拦截".to_string())
        } else {
            (
                "upstream",
                format!(
                    "作曲服务商返回错误（HTTP {}）：{}",
                    status.as_u16(),
                    snippet
                ),
            )
        };
        let uncertain_charge = prefix == "timeout";
        let _ = record_usage_log(
            db,
            NewUsageLog {
                provider: &provider,
                model: &model,
                task_type: "film_music",
                gallery_id: None,
                photo_rel: None,
                usage: TokenUsage::default(),
                image_count: 0,
                latency_ms,
                estimated_cost_usd: if uncertain_charge { price_usd } else { 0.0 },
                status: if uncertain_charge {
                    "uncertain"
                } else {
                    "error"
                },
                error_msg: Some(&msg),
            },
        )
        .await;
        mark_compose_failed(
            db,
            owner_id,
            key,
            uncertain_charge,
            if uncertain_charge { price_usd } else { 0.0 },
            &format!("{prefix}:{msg}"),
        )
        .await;
        return;
    }

    // Upstream returned 200 OK -> record per-call usage immediately!
    let _ = record_usage_log(
        db,
        NewUsageLog {
            provider: &provider,
            model: &model,
            task_type: "film_music",
            gallery_id: None,
            photo_rel: None,
            usage: TokenUsage::default(),
            image_count: 0,
            latency_ms,
            estimated_cost_usd: price_usd,
            status: "ok",
            error_msg: None,
        },
    )
    .await;

    let resp_json: Value = match serde_json::from_str(&resp_text) {
        Ok(v) => v,
        Err(e) => {
            let saved_raw =
                preserve_raw_paid_response(film_cfg, owner_id, track_id, &resp_text, secret);
            tracing::warn!(
                owner_id,
                track_id,
                raw_file = ?saved_raw,
                error = %e,
                "music compose returned non-JSON HTTP 200 payload; raw response preserved"
            );
            fallback_after_charge_bg(
                db,
                film_cfg,
                owner_id,
                key,
                template,
                price_usd,
                None,
                None,
                ComposeFallbackKind::InvalidResponse,
            )
            .await;
            return;
        }
    };

    let (audio_bytes, mime) = match extract_audio_from_interactions_response(&resp_json) {
        Ok(pair) => pair,
        Err(e) => {
            // Preserve the raw paid response on disk (log filename only; never expose to user).
            let saved_raw =
                preserve_raw_paid_response(film_cfg, owner_id, track_id, &resp_text, secret);
            tracing::warn!(
                owner_id,
                track_id,
                raw_file = ?saved_raw,
                error = %e,
                "music compose HTTP 200 payload contained no usable audio; raw response preserved"
            );
            fallback_after_charge_bg(
                db,
                film_cfg,
                owner_id,
                key,
                template,
                price_usd,
                None,
                None,
                ComposeFallbackKind::InvalidResponse,
            )
            .await;
            return;
        }
    };

    // 3. Persist raw audio bytes untouched (preserving SynthID & original C2PA credentials).
    let ext = ext_from_mime(&mime);
    let audio_filename = format!("{track_id}.{ext}");
    let user_dir = composed_dir_for_user(&film_cfg.music_dir(), owner_id);
    if let Err(e) = std::fs::create_dir_all(&user_dir) {
        let msg = format!("upstream:创建作曲存储目录失败: {e}");
        mark_compose_failed(db, owner_id, key, true, price_usd, &msg).await;
        return;
    }
    let audio_path = user_dir.join(&audio_filename);
    if let Err(e) = std::fs::write(&audio_path, &audio_bytes) {
        let msg = format!("upstream:写入作曲音频文件失败: {e}");
        mark_compose_failed(db, owner_id, key, true, price_usd, &msg).await;
        return;
    }

    let has_c2pa = detect_audio_c2pa(&audio_bytes);

    // 4. Run real beat & climax detection and align to template!
    let analysis_res = analyze_audio_file(&film_cfg.ffmpeg_bin, &audio_path, Some(template.bpm));
    let analysis = match analysis_res {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(
                owner_id,
                track_id,
                audio_file = %audio_filename,
                error = %e,
                "music compose audio beat analysis failed"
            );
            fallback_after_charge_bg(
                db,
                film_cfg,
                owner_id,
                key,
                template,
                price_usd,
                None,
                Some(&audio_filename),
                ComposeFallbackKind::AudioUnreadable(e),
            )
            .await;
            return;
        }
    };

    let alignment = align_analysis_to_template(&analysis, template);
    if !alignment.aligned {
        let reason = alignment
            .reason
            .unwrap_or_else(|| "实测节拍或高潮段落与模板无法对齐".into());

        // Still persist a playable sidecar in the user's personal music library whenever the
        // audio has valid detected beats so the paid track is NOT wasted and can be manually
        // previewed or selected by the user!
        let mut retained_title: Option<String> = None;
        if !analysis.is_silent && analysis.beats.len() >= 4 && analysis.duration_secs >= 10.0 {
            let source_label = format!("AI 作曲（{model}）");
            let unaligned_title = format!("AI 专属配乐 · {}（未自动对齐）", template.name);
            let sidecar = ExternalTrackSidecar {
                id: track_id.to_string(),
                title: unaligned_title.clone(),
                description: format!(
                    "{source_label} · 实测 {:.1} BPM（与模板未自动对齐，可手动试听或选用）",
                    analysis.bpm
                ),
                suggested_template: Some(template.id.clone()),
                bpm: Some(analysis.bpm),
                bpm_measured: Some(analysis.bpm),
                bpm_requested: Some(template.bpm),
                duration_secs: Some(analysis.duration_secs),
                is_test: false,
                source: Some(source_label),
                is_ai_generated: Some(true),
                has_c2pa: Some(has_c2pa),
                synthid_watermarked: Some(true),
                sha256: None,
                beats: analysis.beats.clone(),
                sections: analysis.sections.clone(),
                audio_file: audio_filename.clone(),
            };
            let sidecar_path = user_dir.join(format!("{track_id}.json"));
            if let Ok(sidecar_json) = serde_json::to_string_pretty(&sidecar) {
                if std::fs::write(&sidecar_path, sidecar_json).is_ok() {
                    retained_title = Some(unaligned_title);
                }
            }
        }

        let kind = if let Some(title) = retained_title {
            ComposeFallbackKind::MisalignedRetained {
                reason,
                generated_title: title,
            }
        } else {
            ComposeFallbackKind::AudioUnreadable(reason)
        };
        fallback_after_charge_bg(
            db,
            film_cfg,
            owner_id,
            key,
            template,
            price_usd,
            Some(analysis.bpm),
            Some(&audio_filename),
            kind,
        )
        .await;
        return;
    }

    // 5. Save aligned sidecar JSON so `resolve_track_for_user` serves it immediately for preview & render!
    let source_label = format!("AI 作曲（{model}）");
    let sidecar = ExternalTrackSidecar {
        id: track_id.to_string(),
        title: format!("AI 专属配乐 · {}", template.name),
        description: format!(
            "{source_label} · 实测 {:.1} BPM（已裁剪对齐至 {:.2}s）",
            analysis.bpm, alignment.trim_start_secs
        ),
        suggested_template: Some(template.id.clone()),
        bpm: Some(analysis.bpm),
        bpm_measured: Some(analysis.bpm),
        bpm_requested: Some(template.bpm),
        duration_secs: Some(analysis.duration_secs),
        is_test: false,
        source: Some(source_label),
        is_ai_generated: Some(true),
        has_c2pa: Some(has_c2pa),
        synthid_watermarked: Some(true),
        sha256: None,
        beats: alignment.beats,
        sections: analysis.sections,
        audio_file: audio_filename.clone(),
    };
    let sidecar_path = user_dir.join(format!("{track_id}.json"));
    let sidecar_json = serde_json::to_string_pretty(&sidecar).unwrap_or_default();
    let _ = std::fs::write(&sidecar_path, sidecar_json);

    let notice = format!(
        "AI 作曲已完成（模型 {model}，本次预计费用 ${price_usd:.2}，实测 {:.1} BPM，起点已对齐至 {:.2}s）。音频含 AI 水印，成片混音后将在成片信息中标注 AI 生成来源。",
        analysis.bpm, alignment.trim_start_secs
    );
    let _ = sqlx::query(
        "UPDATE film_music_compositions
         SET status='done', charged=1, audio_file=?, detected_bpm=?, alignment_ok=1, notice=?, updated_at=?
         WHERE owner_id=? AND idempotency_key=?",
    )
    .bind(&audio_filename)
    .bind(analysis.bpm)
    .bind(&notice)
    .bind(now())
    .bind(owner_id)
    .bind(key)
    .execute(db)
    .await;
}

enum ComposeFallbackKind {
    InvalidResponse,
    AudioUnreadable(String),
    MisalignedRetained {
        reason: String,
        generated_title: String,
    },
}

#[allow(clippy::too_many_arguments)]
async fn fallback_after_charge_bg(
    db: &SqlitePool,
    film_cfg: &FilmConfig,
    owner_id: i64,
    key: &str,
    template: &FilmTemplate,
    price_usd: f64,
    detected_bpm: Option<f64>,
    saved_file: Option<&str>,
    kind: ComposeFallbackKind,
) {
    let fallback_id = select_default_music(
        &film_cfg.music_dir(),
        &film_cfg.music_cache_dir(),
        &film_cfg.ffmpeg_bin,
        template,
        rand::random::<u64>(),
        None,
    );
    let fallback_title = resolve_track_for_user(
        &film_cfg.music_dir(),
        &film_cfg.music_cache_dir(),
        &film_cfg.ffmpeg_bin,
        &fallback_id,
        Some(owner_id),
        false,
    )
    .map(|r| r.meta.title)
    .unwrap_or_else(|_| fallback_id.clone());

    let notice = match kind {
        ComposeFallbackKind::InvalidResponse => format!(
            "AI 作曲请求已产生本次费用（约 ${price_usd:.2}），但服务商返回内容异常、未能提取到有效音频，已自动改用曲库配乐「{fallback_title}」（原始响应已留存服务端供排查）。"
        ),
        ComposeFallbackKind::AudioUnreadable(reason) => format!(
            "AI 作曲请求已产生本次费用（约 ${price_usd:.2}），但生成的音频无法解析有效节拍（{reason}），已自动改用曲库配乐「{fallback_title}」。"
        ),
        ComposeFallbackKind::MisalignedRetained {
            reason,
            generated_title,
        } => format!(
            "AI 作曲已完成并已产生本次费用（约 ${price_usd:.2}），但生成音频与模板节奏或高潮未能对齐（{reason}），已默认改用曲库配乐「{fallback_title}」。生成的音频「{generated_title}」已保留在您的个人曲目中，仍可手动试听和选用。"
        ),
    };

    let _ = sqlx::query(
        "UPDATE film_music_compositions
         SET status='fallback', charged=1, audio_file=?, detected_bpm=?, alignment_ok=0, fallback_music_id=?, notice=?, updated_at=?
         WHERE owner_id=? AND idempotency_key=?",
    )
    .bind(saved_file)
    .bind(detected_bpm)
    .bind(&fallback_id)
    .bind(&notice)
    .bind(now())
    .bind(owner_id)
    .bind(key)
    .execute(db)
    .await;
}

async fn mark_compose_failed(
    db: &SqlitePool,
    owner_id: i64,
    key: &str,
    charged: bool,
    cost_usd: f64,
    err_msg: &str,
) {
    let _ = sqlx::query(
        "UPDATE film_music_compositions
         SET status='failed', charged=?, cost_usd=?, error_message=?, updated_at=?
         WHERE owner_id=? AND idempotency_key=?",
    )
    .bind(i64::from(charged))
    .bind(cost_usd)
    .bind(err_msg)
    .bind(now())
    .bind(owner_id)
    .bind(key)
    .execute(db)
    .await;
}

async fn load_existing_composition(
    db: &SqlitePool,
    film_cfg: &FilmConfig,
    owner_id: i64,
    key: &str,
    reused_idempotency: bool,
) -> Result<ComposeMusicResponse, FilmAiError> {
    let row: CompositionRow = sqlx::query_as(
        "SELECT track_id, owner_id, idempotency_key, template_id, status, provider, model,
                cost_usd, charged, detected_bpm, alignment_ok, fallback_music_id, notice, error_message
         FROM film_music_compositions
         WHERE owner_id = ? AND idempotency_key = ?",
    )
    .bind(owner_id)
    .bind(key)
    .fetch_optional(db)
    .await
    .map_err(|e| FilmAiError::Upstream(format!("读取作曲记录失败: {e}")))?
    .ok_or_else(|| FilmAiError::Upstream("未找到对应的作曲记录".into()))?;

    match row.status.as_str() {
        "done" => {
            let resolved = resolve_track_for_user(
                &film_cfg.music_dir(),
                &film_cfg.music_cache_dir(),
                &film_cfg.ffmpeg_bin,
                &row.track_id,
                Some(owner_id),
                false,
            )
            .map_err(FilmAiError::Upstream)?;
            Ok(ComposeMusicResponse {
                track: resolved.meta,
                generated_track_id: Some(row.track_id),
                idempotency_key: row.idempotency_key,
                reused_idempotency,
                alignment_ok: row.alignment_ok != 0,
                fallback_used: false,
                charged: row.charged != 0,
                charged_cost_usd: row.cost_usd,
                provider: row.provider,
                model: row.model,
                detected_bpm: row.detected_bpm,
                notice: row.notice,
            })
        }
        "fallback" => {
            let fb_id = row
                .fallback_music_id
                .as_deref()
                .unwrap_or("test_upbeat_120");
            let resolved = resolve_track_for_user(
                &film_cfg.music_dir(),
                &film_cfg.music_cache_dir(),
                &film_cfg.ffmpeg_bin,
                fb_id,
                Some(owner_id),
                false,
            )
            .map_err(FilmAiError::Upstream)?;
            // Only advertise `generated_track_id` when a playable sidecar was retained in the
            // user's personal composed library (e.g. misaligned audio, NOT invalid/empty payload).
            let sidecar_exists = composed_dir_for_user(&film_cfg.music_dir(), owner_id)
                .join(format!("{}.json", row.track_id))
                .is_file();
            Ok(ComposeMusicResponse {
                track: resolved.meta,
                generated_track_id: sidecar_exists.then_some(row.track_id),
                idempotency_key: row.idempotency_key,
                reused_idempotency,
                alignment_ok: false,
                fallback_used: true,
                charged: row.charged != 0,
                charged_cost_usd: row.cost_usd,
                provider: row.provider,
                model: row.model,
                detected_bpm: row.detected_bpm,
                notice: row.notice,
            })
        }
        "pending" => Err(FilmAiError::Timeout(
            "该作曲请求仍在后台处理中，为防止重复扣费不会重复发起，请稍后用同一请求再次查询".into(),
        )),
        _ => {
            let raw = row
                .error_message
                .unwrap_or_else(|| "upstream:该作曲请求已失败（未重复扣费）".into());
            let (kind, msg) = raw.split_once(':').unwrap_or(("upstream", raw.as_str()));
            let err = match kind {
                "not_configured" => FilmAiError::NotConfigured(msg.into()),
                "budget" => FilmAiError::BudgetExceeded(msg.into()),
                "rate_limit" => FilmAiError::RateLimited(msg.into()),
                "timeout" => FilmAiError::Timeout(msg.into()),
                "blocked" => FilmAiError::ContentBlocked(msg.into()),
                _ => FilmAiError::Upstream(msg.into()),
            };
            Err(err)
        }
    }
}
