//! On-demand AI Music Composition (`lyria-4` via `/v1beta/interactions`) with:
//! - Explicit pre-call cost estimation (never triggered automatically during film creation)
//! - Strict `(owner_id, idempotency_key)` deduplication in SQLite + in-flight single-flight lock
//!   so rapid clicks, page refreshes, or network disconnects NEVER double-charge
//! - Per-call usage logging & budget enforcement in `ai_usage_logs`
//! - Real beat/climax detection & alignment after generation; automatic fallback to matching
//!   library track with explicit cost notice when generated audio cannot align to the template
//! - Raw audio bytes persisted untouched so SynthID & original C2PA credentials remain intact
//!   on the source track file.
use crate::auth::now;
use crate::film::ai::{redact_secret, sanitize_untrusted_text, FilmAiError};
use crate::film::beat::{align_analysis_to_template, analyze_audio_file, detect_audio_c2pa};
use crate::film::music::{
    composed_dir_for_user, resolve_track_for_user, select_default_music, ExternalTrackSidecar,
};
use crate::film::queue::FilmConfig;
use crate::film::schema::{FilmTemplate, MusicTrack};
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
/// requests from racing or firing duplicate upstream billing calls.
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

struct InFlightGuard<'a> {
    coord: &'a ComposeCoordinator,
    owner_id: i64,
    key: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.coord.finish(self.owner_id, &self.key);
    }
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

/// Builds a pure-instrumental prompt specifying exact BPM and timestamped sections for `template`.
pub fn build_music_compose_prompt(template: &FilmTemplate, user_hint: Option<&str>) -> String {
    let mut section_lines = Vec::new();
    let mut beat_acc = 0.0f64;
    let sec_per_beat = 60.0 / template.bpm.max(40.0);

    if !template.sections.is_empty() {
        for sec in &template.sections {
            let s0 = beat_acc * sec_per_beat;
            beat_acc += sec.beats;
            let s1 = beat_acc * sec_per_beat;
            section_lines.push(format!("{s0:.1}-{s1:.1}s: {:?}", sec.name));
        }
    } else {
        for shot in &template.shots {
            let s0 = beat_acc * sec_per_beat;
            beat_acc += shot.beats;
            let s1 = beat_acc * sec_per_beat;
            section_lines.push(format!("{s0:.1}-{s1:.1}s: {:?}", shot.section));
        }
    }
    let total_secs = beat_acc * sec_per_beat;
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
         Steady {:.0} BPM, total length around {:.0} seconds with clear rhythmic downbeats. \
         Style: {base_style}.{extra} \
         Timed structure: {}.",
        template.bpm,
        (total_secs + 3.0).clamp(32.0, 38.0),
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

fn extract_audio_from_interactions_response(resp: &Value) -> Result<(Vec<u8>, String), String> {
    // Official `/v1beta/interactions` schema: `outputs: [{ type: "audio", mime_type: "audio/mp3", data: "<b64>" }]`
    if let Some(outputs) = resp.get("outputs").and_then(|v| v.as_array()) {
        for item in outputs {
            let is_audio = item.get("type").and_then(|v| v.as_str()) == Some("audio")
                || item
                    .get("mime_type")
                    .or_else(|| item.get("mimeType"))
                    .and_then(|v| v.as_str())
                    .is_some_and(|m| m.starts_with("audio/"));
            if !is_audio {
                continue;
            }
            let data_str = item
                .get("data")
                .and_then(|v| v.as_str())
                .or_else(|| item["inline_data"]["data"].as_str())
                .or_else(|| item["inlineData"]["data"].as_str());
            if let Some(b64) = data_str {
                let mime = item
                    .get("mime_type")
                    .or_else(|| item.get("mimeType"))
                    .and_then(|v| v.as_str())
                    .or_else(|| item["inline_data"]["mime_type"].as_str())
                    .or_else(|| item["inlineData"]["mimeType"].as_str())
                    .unwrap_or("audio/mp3")
                    .to_string();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64.trim())
                    .map_err(|e| format!("作曲返回的 base64 音频解码失败: {e}"))?;
                if !bytes.is_empty() {
                    return Ok((bytes, mime));
                }
            }
        }
    }
    // Fallback shape: `audio: { data, mime_type }`
    if let Some(b64) = resp["audio"]["data"].as_str() {
        let mime = resp["audio"]["mime_type"]
            .as_str()
            .unwrap_or("audio/mp3")
            .to_string();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("作曲返回的 base64 音频解码失败: {e}"))?;
        if !bytes.is_empty() {
            return Ok((bytes, mime));
        }
    }
    Err("作曲接口响应中缺少音频数据".into())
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

/// Runs strictly idempotent on-demand AI music composition.
/// Guarantees that rapid double-clicks, page refreshes, and network disconnects for the
/// same `(owner_id, idempotency_key)` NEVER trigger a second upstream billing call.
#[allow(clippy::too_many_arguments)]
pub async fn compose_music_idempotent(
    db: &SqlitePool,
    coord: &ComposeCoordinator,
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
        // Another request already owns `(owner_id, key)`. If still in-flight in this process, wait once.
        if let Some(notify) = coord.get(owner_id, key) {
            let _ = tokio::time::timeout(Duration::from_secs(125), notify.notified()).await;
        }
        return load_existing_composition(db, film_cfg, owner_id, key).await;
    }

    // We own this idempotency key; register in-flight notifier with Drop guard.
    let _notify = coord.register(owner_id, key);
    let _guard = InFlightGuard {
        coord,
        owner_id,
        key: key.to_string(),
    };

    // 2. Validate configuration & budget BEFORE calling upstream (charged remains 0 on reject).
    if !ai_cfg.film_music_configured() {
        let msg = "尚未在 AI 中心配置作曲服务商或 API 密钥".to_string();
        mark_compose_failed(db, owner_id, key, false, 0.0, &msg).await;
        return Err(FilmAiError::NotConfigured(msg));
    }

    let tmpl = find_provider(&provider)
        .ok_or_else(|| FilmAiError::NotConfigured(format!("未知的作曲服务商: {provider}")))?;
    let cred = ai_cfg
        .provider_cred(&provider)
        .ok_or_else(|| FilmAiError::NotConfigured("未找到作曲服务商凭据配置".into()))?;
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
        mark_compose_failed(db, owner_id, key, false, 0.0, &reason).await;
        return Err(FilmAiError::BudgetExceeded(reason));
    }
    // Also check if THIS call's per-call price would exceed remaining hard-stop budget.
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
                mark_compose_failed(db, owner_id, key, false, 0.0, &reason).await;
                return Err(FilmAiError::BudgetExceeded(reason));
            }
        }
    }

    // 3. Call upstream `POST /v1beta/interactions` ONCE (NO automatic retry to prevent double-charge!).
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
            let err = if e.is_timeout() {
                FilmAiError::Timeout(
                    "作曲请求超时或网络中断，为避免重复扣费已锁定本次请求，请确认账单或使用新请求重试"
                        .into(),
                )
            } else {
                let clean = redact_secret(&e.to_string(), secret);
                FilmAiError::Upstream(format!("作曲网络请求中断：{clean}"))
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
                    estimated_cost_usd: 0.0,
                    status: "error",
                    error_msg: Some(err.user_message()),
                },
            )
            .await;
            mark_compose_failed(db, owner_id, key, false, 0.0, err.user_message()).await;
            return Err(err);
        }
    };

    let status = resp.status();
    let resp_text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let snippet = redact_secret(&resp_text, secret);
        let lower = snippet.to_ascii_lowercase();
        let err = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            FilmAiError::RateLimited("作曲服务商触发限流（HTTP 429），请稍后再试".into())
        } else if lower.contains("safety")
            || lower.contains("blocked")
            || lower.contains("prohibited")
        {
            FilmAiError::ContentBlocked("作曲提示词被服务商安全策略拦截".into())
        } else {
            FilmAiError::Upstream(format!(
                "作曲服务商返回错误（HTTP {}）：{}",
                status.as_u16(),
                snippet
            ))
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
                estimated_cost_usd: 0.0,
                status: "error",
                error_msg: Some(err.user_message()),
            },
        )
        .await;
        mark_compose_failed(db, owner_id, key, false, 0.0, err.user_message()).await;
        return Err(err);
    }

    let resp_json: Value = match serde_json::from_str(&resp_text) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("作曲接口返回非 JSON 数据：{e}");
            mark_compose_failed(db, owner_id, key, true, price_usd, &msg).await;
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
                    status: "error",
                    error_msg: Some(&msg),
                },
            )
            .await;
            return Err(FilmAiError::InvalidFormat(msg));
        }
    };

    // Upstream returned 200 OK -> record per-call usage & mark charged=1 immediately!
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

    let (audio_bytes, mime) = match extract_audio_from_interactions_response(&resp_json) {
        Ok(pair) => pair,
        Err(e) => {
            // Audio missing even after 200 OK -> fallback to library and tell user cost was incurred.
            return fallback_after_charge(
                db, film_cfg, owner_id, key, &track_id, template, &provider, &model, price_usd,
                None, &e,
            )
            .await;
        }
    };

    // 4. Persist raw audio bytes untouched (preserving SynthID & original C2PA credentials).
    let ext = ext_from_mime(&mime);
    let audio_filename = format!("{track_id}.{ext}");
    let user_dir = composed_dir_for_user(&film_cfg.music_dir(), owner_id);
    if let Err(e) = std::fs::create_dir_all(&user_dir) {
        let msg = format!("创建作曲存储目录失败: {e}");
        mark_compose_failed(db, owner_id, key, true, price_usd, &msg).await;
        return Err(FilmAiError::Upstream(msg));
    }
    let audio_path = user_dir.join(&audio_filename);
    if let Err(e) = std::fs::write(&audio_path, &audio_bytes) {
        let msg = format!("写入作曲音频文件失败: {e}");
        mark_compose_failed(db, owner_id, key, true, price_usd, &msg).await;
        return Err(FilmAiError::Upstream(msg));
    }

    let has_c2pa = detect_audio_c2pa(&audio_bytes);

    // 5. Run real beat & section detection and align to template!
    let analysis_res = analyze_audio_file(&film_cfg.ffmpeg_bin, &audio_path, Some(template.bpm));
    let analysis = match analysis_res {
        Ok(a) => a,
        Err(e) => {
            return fallback_after_charge(
                db, film_cfg, owner_id, key, &track_id, template, &provider, &model, price_usd,
                None, &e,
            )
            .await;
        }
    };

    let alignment = align_analysis_to_template(&analysis, template);
    if !alignment.aligned {
        let reason = alignment
            .reason
            .unwrap_or_else(|| "实测节拍或段落与模板不匹配".into());
        return fallback_after_charge(
            db,
            film_cfg,
            owner_id,
            key,
            &track_id,
            template,
            &provider,
            &model,
            price_usd,
            Some(analysis.bpm),
            &reason,
        )
        .await;
    }

    // 6. Save aligned sidecar JSON so `resolve_track_for_user` serves it immediately for preview & render!
    let source_label = format!("AI 作曲（{model}）");
    let sidecar = ExternalTrackSidecar {
        id: track_id.clone(),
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
        source: Some(source_label.clone()),
        is_ai_generated: Some(true),
        has_c2pa: Some(has_c2pa),
        synthid_watermarked: Some(true),
        sha256: None,
        beats: alignment.beats.clone(),
        sections: analysis.sections.clone(),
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

    let resolved = resolve_track_for_user(
        &film_cfg.music_dir(),
        &film_cfg.music_cache_dir(),
        &film_cfg.ffmpeg_bin,
        &track_id,
        Some(owner_id),
        false,
    )
    .map_err(FilmAiError::Upstream)?;

    Ok(ComposeMusicResponse {
        track: resolved.meta,
        generated_track_id: Some(track_id),
        idempotency_key: key.to_string(),
        reused_idempotency: false,
        alignment_ok: true,
        fallback_used: false,
        charged: true,
        charged_cost_usd: price_usd,
        provider,
        model,
        detected_bpm: Some(analysis.bpm),
        notice: Some(notice),
    })
}

#[allow(clippy::too_many_arguments)]
async fn fallback_after_charge(
    db: &SqlitePool,
    film_cfg: &FilmConfig,
    owner_id: i64,
    key: &str,
    track_id: &str,
    template: &FilmTemplate,
    provider: &str,
    model: &str,
    price_usd: f64,
    detected_bpm: Option<f64>,
    reason: &str,
) -> Result<ComposeMusicResponse, FilmAiError> {
    let fallback_id = select_default_music(
        &film_cfg.music_dir(),
        &film_cfg.music_cache_dir(),
        &film_cfg.ffmpeg_bin,
        &template.id,
        template.bpm,
        rand::random::<u64>(),
        None,
    );
    let fallback_resolved = resolve_track_for_user(
        &film_cfg.music_dir(),
        &film_cfg.music_cache_dir(),
        &film_cfg.ffmpeg_bin,
        &fallback_id,
        Some(owner_id),
        false,
    )
    .map_err(FilmAiError::Upstream)?;

    let notice = format!(
        "AI 作曲已完成并已产生本次费用（约 ${price_usd:.2}），但生成音频与模板无法对齐（{reason}），已自动改用曲库配乐「{}」",
        fallback_resolved.meta.title
    );

    let _ = sqlx::query(
        "UPDATE film_music_compositions
         SET status='fallback', charged=1, detected_bpm=?, alignment_ok=0, fallback_music_id=?, notice=?, updated_at=?
         WHERE owner_id=? AND idempotency_key=?",
    )
    .bind(detected_bpm)
    .bind(&fallback_id)
    .bind(&notice)
    .bind(now())
    .bind(owner_id)
    .bind(key)
    .execute(db)
    .await;

    Ok(ComposeMusicResponse {
        track: fallback_resolved.meta,
        generated_track_id: Some(track_id.to_string()),
        idempotency_key: key.to_string(),
        reused_idempotency: false,
        alignment_ok: false,
        fallback_used: true,
        charged: true,
        charged_cost_usd: price_usd,
        provider: provider.to_string(),
        model: model.to_string(),
        detected_bpm,
        notice: Some(notice),
    })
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
                reused_idempotency: true,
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
            Ok(ComposeMusicResponse {
                track: resolved.meta,
                generated_track_id: Some(row.track_id),
                idempotency_key: row.idempotency_key,
                reused_idempotency: true,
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
            "该作曲请求仍在处理中或上次连接中断，为防止重复扣费不会重复发起，请稍后刷新查看结果"
                .into(),
        )),
        _ => {
            let msg = row
                .error_message
                .unwrap_or_else(|| "该作曲请求已失败（未重复扣费）".into());
            Err(FilmAiError::Upstream(msg))
        }
    }
}
