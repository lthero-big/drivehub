//! AI usage logging, token/cost aggregation, daily/monthly budget enforcement,
//! stale embedding detection, and pre-batch cost estimation.
use crate::auth::now;
use crate::error::ApiResult;
use crate::gallery::ai_catalog::estimate_cost_usd;
use crate::gallery::types::*;
use sqlx::{QueryBuilder, Sqlite, SqlitePool};
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
}

impl TokenUsage {
    pub fn from_counts(input: u64, output: u64, total: Option<u64>) -> Self {
        let tot = total.unwrap_or_else(|| input.saturating_add(output));
        let final_total = if tot == 0 && (input > 0 || output > 0) {
            input.saturating_add(output)
        } else {
            tot
        };
        Self {
            input_tokens: input,
            output_tokens: output,
            total_tokens: final_total,
        }
    }
}

pub struct NewUsageLog<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub task_type: &'a str,
    pub gallery_id: Option<i64>,
    pub photo_rel: Option<&'a str>,
    pub usage: TokenUsage,
    pub image_count: u32,
    pub latency_ms: u64,
    pub estimated_cost_usd: f64,
    pub status: &'a str,
    pub error_msg: Option<&'a str>,
}

pub async fn record_usage_log(db: &SqlitePool, entry: NewUsageLog<'_>) -> Result<i64, sqlx::Error> {
    let ts = now();
    let res = sqlx::query(
        "INSERT INTO ai_usage_logs (
            ts, provider, model, task_type, gallery_id, photo_rel,
            input_tokens, output_tokens, total_tokens, image_count,
            latency_ms, estimated_cost_usd, status, error_msg
         ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(ts)
    .bind(entry.provider)
    .bind(entry.model)
    .bind(entry.task_type)
    .bind(entry.gallery_id)
    .bind(entry.photo_rel)
    .bind(entry.usage.input_tokens as i64)
    .bind(entry.usage.output_tokens as i64)
    .bind(entry.usage.total_tokens as i64)
    .bind(entry.image_count as i64)
    .bind(entry.latency_ms as i64)
    .bind(entry.estimated_cost_usd)
    .bind(entry.status)
    .bind(entry.error_msg)
    .execute(db)
    .await?;
    Ok(res.last_insert_rowid())
}

/// Exact civil date `(year, month 1..=12, day 1..=31)` from days since 1970-01-01 (Howard Hinnant).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32)
}

/// Exact days since 1970-01-01 from civil date `(year, month 1..=12, day 1..=31)`.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn format_utc_day(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// UTC midnight timestamp for today.
pub fn start_of_today_utc(now_ts: i64) -> i64 {
    now_ts.div_euclid(86_400) * 86_400
}

/// UTC start-of-month timestamp (day 1, 00:00:00 UTC).
pub fn start_of_month_utc(now_ts: i64) -> i64 {
    let (y, m, _) = civil_from_days(now_ts.div_euclid(86_400));
    days_from_civil(y, m, 1) * 86_400
}

pub async fn spend_since(db: &SqlitePool, since_ts: i64) -> Result<f64, sqlx::Error> {
    // Include `ok`, `uncertain` (timed-out or restart-interrupted paid music calls), and any
    // failed call that still consumed upstream tokens/cost, excluding only pre-call budget blocks.
    let sum: f64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(estimated_cost_usd), 0.0) FROM ai_usage_logs WHERE ts >= ? AND status != 'budget_blocked'",
    )
    .bind(since_ts)
    .fetch_one(db)
    .await?;
    Ok((sum * 1_000_000.0).round() / 1_000_000.0)
}

pub async fn compute_budget_status(
    db: &SqlitePool,
    budget: &AiBudgetConfig,
) -> Result<AiBudgetStatus, sqlx::Error> {
    let ts = now();
    let daily_spent_usd = spend_since(db, start_of_today_utc(ts)).await?;
    let monthly_spent_usd = spend_since(db, start_of_month_utc(ts)).await?;

    let daily_pct = budget
        .daily_limit_usd
        .filter(|&l| l > 0.0)
        .map(|l| ((daily_spent_usd / l) * 100.0 * 100.0).round() / 100.0);
    let monthly_pct = budget
        .monthly_limit_usd
        .filter(|&l| l > 0.0)
        .map(|l| ((monthly_spent_usd / l) * 100.0 * 100.0).round() / 100.0);

    let daily_exceeded = budget
        .daily_limit_usd
        .is_some_and(|l| l > 0.0 && daily_spent_usd >= l);
    let monthly_exceeded = budget
        .monthly_limit_usd
        .is_some_and(|l| l > 0.0 && monthly_spent_usd >= l);
    let threshold = budget.alert_threshold_pct as f64;
    let warning =
        daily_pct.is_some_and(|p| p >= threshold) || monthly_pct.is_some_and(|p| p >= threshold);
    let blocked = budget.hard_stop && (daily_exceeded || monthly_exceeded);

    Ok(AiBudgetStatus {
        daily_limit_usd: budget.daily_limit_usd,
        monthly_limit_usd: budget.monthly_limit_usd,
        alert_threshold_pct: budget.alert_threshold_pct,
        hard_stop: budget.hard_stop,
        daily_spent_usd,
        monthly_spent_usd,
        daily_used_pct: daily_pct,
        monthly_used_pct: monthly_pct,
        daily_remaining_usd: budget
            .daily_limit_usd
            .filter(|&l| l > 0.0)
            .map(|l| ((l - daily_spent_usd).max(0.0) * 1_000_000.0).round() / 1_000_000.0),
        monthly_remaining_usd: budget
            .monthly_limit_usd
            .filter(|&l| l > 0.0)
            .map(|l| ((l - monthly_spent_usd).max(0.0) * 1_000_000.0).round() / 1_000_000.0),
        warning,
        blocked,
    })
}

/// Returns `Some(reason)` if daily or monthly budget is reached and hard_stop is enabled.
pub async fn check_budget_block_reason(
    db: &SqlitePool,
    budget: &AiBudgetConfig,
) -> Result<Option<String>, sqlx::Error> {
    if !budget.hard_stop {
        return Ok(None);
    }
    let st = compute_budget_status(db, budget).await?;
    if let Some(limit) = st.daily_limit_usd.filter(|&l| l > 0.0) {
        if st.daily_spent_usd >= limit {
            return Ok(Some(format!(
                "已达到今日 AI 预算上限（${:.4} / ${:.2}），已触发熔断停止扣费",
                st.daily_spent_usd, limit
            )));
        }
    }
    if let Some(limit) = st.monthly_limit_usd.filter(|&l| l > 0.0) {
        if st.monthly_spent_usd >= limit {
            return Ok(Some(format!(
                "已达到本月 AI 预算上限（${:.4} / ${:.2}），已触发熔断停止扣费",
                st.monthly_spent_usd, limit
            )));
        }
    }
    Ok(None)
}

/// Counts total rows in `photo_embeddings` whose `(model, dim)` does not match the active config.
pub async fn count_stale_embeddings(
    db: &SqlitePool,
    active_model: &str,
    active_dim: u32,
) -> Result<usize, sqlx::Error> {
    let cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM photo_embeddings WHERE model != ? OR dim != ?")
            .bind(active_model)
            .bind(active_dim as i64)
            .fetch_one(db)
            .await?;
    Ok(cnt.max(0) as usize)
}

/// Counts rows in `photo_embeddings` under `root_path` whose `(model, dim)` does not match active config.
pub async fn count_gallery_stale_embeddings(
    db: &SqlitePool,
    root_path: &str,
    active_model: &str,
    active_dim: u32,
) -> Result<usize, sqlx::Error> {
    let root_trim = root_path.trim_end_matches('/');
    let prefix = format!("{root_trim}/");
    let n = prefix.chars().count() as i64;
    let cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM photo_embeddings
         WHERE substr(path, 1, ?) = ? AND (model != ? OR dim != ?)",
    )
    .bind(n)
    .bind(&prefix)
    .bind(active_model)
    .bind(active_dim as i64)
    .fetch_one(db)
    .await?;
    Ok(cnt.max(0) as usize)
}

#[derive(sqlx::FromRow)]
struct UsageLogRow {
    id: i64,
    ts: i64,
    provider: String,
    model: String,
    task_type: String,
    gallery_id: Option<i64>,
    photo_rel: Option<String>,
    input_tokens: i64,
    output_tokens: i64,
    total_tokens: i64,
    image_count: i64,
    latency_ms: i64,
    estimated_cost_usd: f64,
    status: String,
    error_msg: Option<String>,
}

fn push_filters<'a>(
    qb: &mut QueryBuilder<'a, Sqlite>,
    since_ts: Option<i64>,
    task_type: Option<&'a str>,
    model: Option<&'a str>,
    gallery_id: Option<i64>,
    status: Option<&'a str>,
) {
    let mut has_where = false;
    let mut sep = |q: &mut QueryBuilder<'a, Sqlite>| {
        if has_where {
            q.push(" AND ");
        } else {
            q.push(" WHERE ");
            has_where = true;
        }
    };
    if let Some(ts) = since_ts {
        sep(qb);
        qb.push("ts >= ");
        qb.push_bind(ts);
    }
    if let Some(tt) = task_type.filter(|s| !s.is_empty() && *s != "all") {
        sep(qb);
        if tt == "embed" {
            qb.push("task_type IN ('embed_image', 'embed_text')");
        } else {
            qb.push("task_type = ");
            qb.push_bind(tt);
        }
    }
    if let Some(m) = model.filter(|s| !s.is_empty() && *s != "all") {
        sep(qb);
        qb.push("model = ");
        qb.push_bind(m);
    }
    if let Some(gid) = gallery_id {
        sep(qb);
        qb.push("gallery_id = ");
        qb.push_bind(gid);
    }
    if let Some(st) = status.filter(|s| !s.is_empty() && *s != "all") {
        sep(qb);
        qb.push("status = ");
        qb.push_bind(st);
    }
}

pub async fn query_usage_report(
    db: &SqlitePool,
    budget: &AiBudgetConfig,
    range: &str,
    task_type: Option<&str>,
    model: Option<&str>,
    gallery_id: Option<i64>,
) -> ApiResult<AiUsageResp> {
    let now_ts = now();
    let since_ts = match range {
        "today" => Some(start_of_today_utc(now_ts)),
        "7d" => Some(start_of_today_utc(now_ts) - 6 * 86400),
        "30d" => Some(start_of_today_utc(now_ts) - 29 * 86400),
        "all" => None,
        _ => Some(start_of_today_utc(now_ts) - 29 * 86400),
    };

    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT id, ts, provider, model, task_type, gallery_id, photo_rel,
                input_tokens, output_tokens, total_tokens, image_count,
                latency_ms, estimated_cost_usd, status, error_msg
         FROM ai_usage_logs",
    );
    push_filters(&mut qb, since_ts, task_type, model, gallery_id, None);
    qb.push(" ORDER BY ts DESC");
    let rows: Vec<UsageLogRow> = qb.build_query_as().fetch_all(db).await?;

    let gallery_titles: HashMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT id, title FROM galleries")
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();

    let mut total_requests = 0u64;
    let mut ok_requests = 0u64;
    let mut error_requests = 0u64;
    let mut blocked_requests = 0u64;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut total_tokens = 0u64;
    let mut image_count = 0u64;
    let mut estimated_cost_usd = 0.0f64;
    let mut latency_sum = 0u64;

    let mut daily_map: HashMap<String, AiUsageDailyPoint> = HashMap::new();
    let mut model_map: HashMap<(String, String), AiUsageByModel> = HashMap::new();
    let mut gallery_map: HashMap<i64, AiUsageByGallery> = HashMap::new();

    for r in &rows {
        total_requests += 1;
        match r.status.as_str() {
            "ok" => ok_requests += 1,
            "budget_blocked" => blocked_requests += 1,
            _ => error_requests += 1,
        }
        let in_t = r.input_tokens.max(0) as u64;
        let out_t = r.output_tokens.max(0) as u64;
        let tot_t = r.total_tokens.max(0) as u64;
        let imgs = r.image_count.max(0) as u64;
        let lat = r.latency_ms.max(0) as u64;
        let cost = r.estimated_cost_usd.max(0.0);

        input_tokens += in_t;
        output_tokens += out_t;
        total_tokens += tot_t;
        image_count += imgs;
        estimated_cost_usd += cost;
        latency_sum += lat;

        let day = format_utc_day(r.ts);
        let dp = daily_map
            .entry(day.clone())
            .or_insert_with(|| AiUsageDailyPoint {
                day,
                requests: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                image_count: 0,
                estimated_cost_usd: 0.0,
            });
        dp.requests += 1;
        dp.input_tokens += in_t;
        dp.output_tokens += out_t;
        dp.total_tokens += tot_t;
        dp.image_count += imgs;
        dp.estimated_cost_usd += cost;

        let mp = model_map
            .entry((r.provider.clone(), r.model.clone()))
            .or_insert_with(|| AiUsageByModel {
                provider: r.provider.clone(),
                model: r.model.clone(),
                requests: 0,
                ok_requests: 0,
                error_requests: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                image_count: 0,
                estimated_cost_usd: 0.0,
            });
        mp.requests += 1;
        if r.status == "ok" {
            mp.ok_requests += 1;
        } else {
            mp.error_requests += 1;
        }
        mp.input_tokens += in_t;
        mp.output_tokens += out_t;
        mp.total_tokens += tot_t;
        mp.image_count += imgs;
        mp.estimated_cost_usd += cost;

        if let Some(gid) = r.gallery_id {
            let gp = gallery_map.entry(gid).or_insert_with(|| AiUsageByGallery {
                gallery_id: gid,
                gallery_title: gallery_titles
                    .get(&gid)
                    .cloned()
                    .unwrap_or_else(|| format!("展厅 #{gid}")),
                requests: 0,
                failed_requests: 0,
                total_tokens: 0,
                image_count: 0,
                estimated_cost_usd: 0.0,
            });
            gp.requests += 1;
            if r.status != "ok" {
                gp.failed_requests += 1;
            }
            gp.total_tokens += tot_t;
            gp.image_count += imgs;
            gp.estimated_cost_usd += cost;
        }
    }

    // Fill zero-day buckets for 7d / 30d / today so trend chart always renders clean continuous bars.
    let fill_days = match range {
        "today" => Some(1i64),
        "7d" => Some(7i64),
        "30d" => Some(30i64),
        _ => None,
    };
    if let Some(days) = fill_days {
        let today0 = start_of_today_utc(now_ts);
        for offset in (0..days).rev() {
            let ts = today0 - offset * 86400;
            let day = format_utc_day(ts);
            daily_map
                .entry(day.clone())
                .or_insert_with(|| AiUsageDailyPoint {
                    day,
                    requests: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    image_count: 0,
                    estimated_cost_usd: 0.0,
                });
        }
    }

    let mut daily: Vec<AiUsageDailyPoint> = daily_map
        .into_values()
        .map(|mut d| {
            d.estimated_cost_usd = (d.estimated_cost_usd * 1_000_000.0).round() / 1_000_000.0;
            d
        })
        .collect();
    daily.sort_by(|a, b| a.day.cmp(&b.day));

    let mut by_model: Vec<AiUsageByModel> = model_map
        .into_values()
        .map(|mut m| {
            m.estimated_cost_usd = (m.estimated_cost_usd * 1_000_000.0).round() / 1_000_000.0;
            m
        })
        .collect();
    by_model.sort_by(|a, b| {
        b.estimated_cost_usd
            .total_cmp(&a.estimated_cost_usd)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| b.requests.cmp(&a.requests))
    });

    let mut by_gallery: Vec<AiUsageByGallery> = gallery_map
        .into_values()
        .map(|mut g| {
            g.estimated_cost_usd = (g.estimated_cost_usd * 1_000_000.0).round() / 1_000_000.0;
            g
        })
        .collect();
    by_gallery.sort_by(|a, b| {
        b.estimated_cost_usd
            .total_cmp(&a.estimated_cost_usd)
            .then_with(|| b.requests.cmp(&a.requests))
    });

    let success_rate = if total_requests == 0 {
        100.0
    } else {
        ((ok_requests as f64 / total_requests as f64) * 10000.0).round() / 100.0
    };
    let avg_latency_ms = latency_sum.checked_div(total_requests).unwrap_or(0);

    let budget_status = compute_budget_status(db, budget).await?;

    Ok(AiUsageResp {
        range: range.to_string(),
        summary: AiUsageSummary {
            total_requests,
            ok_requests,
            error_requests,
            blocked_requests,
            success_rate,
            input_tokens,
            output_tokens,
            total_tokens,
            image_count,
            avg_latency_ms,
            estimated_cost_usd: (estimated_cost_usd * 1_000_000.0).round() / 1_000_000.0,
        },
        budget: budget_status,
        daily,
        by_model,
        by_gallery,
    })
}

pub async fn query_usage_logs(
    db: &SqlitePool,
    limit: usize,
    status: Option<&str>,
    gallery_id: Option<i64>,
    task_type: Option<&str>,
) -> ApiResult<AiLogsResp> {
    let lim = limit.clamp(1, 200) as i64;
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT id, ts, provider, model, task_type, gallery_id, photo_rel,
                input_tokens, output_tokens, total_tokens, image_count,
                latency_ms, estimated_cost_usd, status, error_msg
         FROM ai_usage_logs",
    );
    push_filters(&mut qb, None, task_type, None, gallery_id, status);
    qb.push(" ORDER BY ts DESC, id DESC LIMIT ");
    qb.push_bind(lim);
    let rows: Vec<UsageLogRow> = qb.build_query_as().fetch_all(db).await?;

    let mut count_qb = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM ai_usage_logs");
    push_filters(&mut count_qb, None, task_type, None, gallery_id, status);
    let total: i64 = count_qb.build_query_scalar().fetch_one(db).await?;

    let gallery_titles: HashMap<i64, String> =
        sqlx::query_as::<_, (i64, String)>("SELECT id, title FROM galleries")
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();

    let items = rows
        .into_iter()
        .map(|r| AiUsageLogItem {
            id: r.id,
            ts: r.ts,
            provider: r.provider,
            model: r.model,
            task_type: r.task_type,
            gallery_id: r.gallery_id,
            gallery_title: r
                .gallery_id
                .and_then(|gid| gallery_titles.get(&gid).cloned()),
            photo_rel: r.photo_rel,
            input_tokens: r.input_tokens.max(0) as u64,
            output_tokens: r.output_tokens.max(0) as u64,
            total_tokens: r.total_tokens.max(0) as u64,
            image_count: r.image_count.max(0) as u32,
            latency_ms: r.latency_ms.max(0) as u64,
            estimated_cost_usd: r.estimated_cost_usd.max(0.0),
            status: r.status,
            error_msg: r.error_msg,
        })
        .collect();

    Ok(AiLogsResp {
        total: total.max(0) as u64,
        items,
    })
}

/// Estimates tokens and USD cost for a batch gallery job (caption or embed).
#[allow(clippy::too_many_arguments)]
pub fn estimate_batch_cost(
    task: &str,
    provider: &str,
    model: &str,
    pending_photos: usize,
    total_photos: usize,
    uncaptioned_photos: usize,
    stale_embedding_count: usize,
    overrides: &HashMap<String, AiModelPriceOverride>,
    budget: AiBudgetStatus,
) -> AiEstimateResp {
    // Typical per-image token footprints for 480px JPEG thumbnails:
    // - Vision caption: ~450 input tokens (image + prompt) + ~180 output tokens
    // - Multimodal image embed (Gemini): ~260 input tokens + 0 output
    // - Text metadata embed (OpenAI/Ollama/etc.): ~120 input tokens + 0 output
    let (in_per_photo, out_per_photo) = if task == "caption" {
        (450u64, 180u64)
    } else if provider == "gemini" {
        (260u64, 0u64)
    } else {
        (120u64, 0u64)
    };
    let est_in = pending_photos as u64 * in_per_photo;
    let est_out = pending_photos as u64 * out_per_photo;
    let est_cost = estimate_cost_usd(provider, model, est_in, est_out, overrides);

    let mut note = None;
    if task == "embed" && provider != "gemini" && uncaptioned_photos > 0 {
        note = Some(format!(
            "当前向量模型基于文本元数据编码，其中 {uncaptioned_photos} 张照片尚未生成 AI 说明，建议先执行「批量 AI 解读」以提升检索准确度。"
        ));
    } else if task == "embed" && stale_embedding_count > 0 {
        note = Some(format!(
            "检测到 {stale_embedding_count} 张照片仍使用旧向量模型/维度索引，本次将按当前配置重新建立索引。"
        ));
    }

    let would_exceed_daily = budget
        .daily_remaining_usd
        .is_some_and(|rem| est_cost > rem && budget.hard_stop);
    let would_exceed_monthly = budget
        .monthly_remaining_usd
        .is_some_and(|rem| est_cost > rem && budget.hard_stop);

    AiEstimateResp {
        task: task.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
        total_photos,
        pending_photos,
        estimated_input_tokens: est_in,
        estimated_output_tokens: est_out,
        estimated_total_tokens: est_in + est_out,
        estimated_cost_usd: est_cost,
        budget,
        would_exceed_budget: would_exceed_daily || would_exceed_monthly,
        note,
    }
}
