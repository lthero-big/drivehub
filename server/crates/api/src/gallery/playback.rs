//! Visitor playback concurrency limiter (global / per-gallery / per-visitor),
//! play-event Range deduplication, RAII guarded stream, and non-blocking background
//! media metadata prober (duration, video dimensions, embedded audio cover flag).
use crate::auth::now;
use crate::error::ApiError;
use crate::mount_guard::{is_p115_kind, with_op_kind, OpKind};
use crate::vfs::Mount;
use crate::video_cover::{MediaProbeError, ProbedMediaMeta};
use crate::AppState;
use bytes::Bytes;
use drivehub_storage::{ByteStream, Entry};
use futures::Stream;
use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Semaphore};

/// Default global concurrent visitor playback stream limit.
pub const DEFAULT_PLAY_MAX_GLOBAL: usize = 16;
/// Default per-gallery concurrent visitor playback stream limit.
pub const DEFAULT_PLAY_MAX_PER_GALLERY: usize = 8;
/// Default per-visitor (IP) concurrent playback stream limit.
pub const DEFAULT_PLAY_MAX_PER_VISITOR: usize = 2;
/// Default Retry-After (seconds) when a playback concurrency limit is reached.
pub const DEFAULT_PLAY_RETRY_AFTER_SECS: u64 = 5;
/// Default deduplication window (seconds) so multiple Range requests for one playback count once.
pub const DEFAULT_PLAY_DEDUP_SECS: u64 = 300;

/// Default background media probe concurrency.
pub const DEFAULT_PROBE_CONCURRENCY: usize = 2;
/// Default background media probe timeout per file (seconds).
pub const DEFAULT_PROBE_TIMEOUT_SECS: u64 = 10;
/// Default remote read budget per file for background media probing (4 MiB).
pub const DEFAULT_PROBE_MAX_READ_BYTES: u64 = 4 * 1024 * 1024;
/// Default initial backoff (seconds) after a transient background probe error.
pub const DEFAULT_PROBE_BACKOFF_SECS: u64 = 60;
const MAX_PROBE_BACKOFF_SECS: u64 = 1800;
const PROBE_QUEUE_CAPACITY: usize = 256;

fn env_usize(key: &str) -> Option<usize> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
}

fn env_u64(key: &str) -> Option<u64> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
}

// =========================================================================
// Visitor playback concurrency limiter + play dedup
// =========================================================================

#[derive(Debug, Clone, Copy)]
pub struct PlayLimitConfig {
    pub max_global: usize,
    pub max_per_gallery: usize,
    pub max_per_visitor: usize,
    pub retry_after_secs: u64,
    pub dedup_secs: u64,
}

impl PlayLimitConfig {
    pub fn from_env() -> Self {
        let max_global = env_usize("DRIVEHUB_GALLERY_PLAY_MAX_GLOBAL")
            .unwrap_or(DEFAULT_PLAY_MAX_GLOBAL)
            .clamp(1, 1024);
        let max_per_gallery = env_usize("DRIVEHUB_GALLERY_PLAY_MAX_PER_GALLERY")
            .unwrap_or(DEFAULT_PLAY_MAX_PER_GALLERY)
            .clamp(1, 512);
        let max_per_visitor = env_usize("DRIVEHUB_GALLERY_PLAY_MAX_PER_VISITOR")
            .unwrap_or(DEFAULT_PLAY_MAX_PER_VISITOR)
            .clamp(1, 64);
        let retry_after_secs = env_u64("DRIVEHUB_GALLERY_PLAY_RETRY_AFTER_SECS")
            .unwrap_or(DEFAULT_PLAY_RETRY_AFTER_SECS)
            .clamp(1, 300);
        let dedup_secs = env_u64("DRIVEHUB_GALLERY_PLAY_DEDUP_SECS")
            .unwrap_or(DEFAULT_PLAY_DEDUP_SECS)
            .min(86400);
        Self {
            max_global,
            max_per_gallery,
            max_per_visitor,
            retry_after_secs,
            dedup_secs,
        }
    }
}

#[derive(Default)]
struct LimiterState {
    cfg: Option<PlayLimitConfig>,
    global: usize,
    per_gallery: HashMap<i64, usize>,
    per_visitor: HashMap<String, usize>,
    /// Number of currently open playback streams per `(visitor_key, gallery_id, real_path)`.
    active_play_keys: HashMap<(String, i64, String), usize>,
    /// Last activity timestamp per `(visitor_key, gallery_id, real_path)` for sliding-window dedup.
    recent_plays: HashMap<(String, i64, String), Instant>,
}

/// Snapshot of currently active visitor playback stream counts.
#[derive(Debug, Clone, Default)]
pub struct PlayActiveSnapshot {
    pub global: usize,
    pub gallery: usize,
    pub visitor: usize,
}

pub struct GalleryPlaybackLimiter {
    inner: Arc<Mutex<LimiterState>>,
}

impl GalleryPlaybackLimiter {
    pub fn from_env() -> Self {
        Self::new(PlayLimitConfig::from_env())
    }

    pub fn new(cfg: PlayLimitConfig) -> Self {
        Self {
            inner: Arc::new(Mutex::new(LimiterState {
                cfg: Some(cfg),
                ..Default::default()
            })),
        }
    }

    /// Updates playback concurrency and dedup settings at runtime (primarily for deterministic tests).
    pub fn set_config(&self, cfg: PlayLimitConfig) {
        let mut st = self.inner.lock().unwrap();
        st.cfg = Some(cfg);
    }

    pub fn config(&self) -> PlayLimitConfig {
        let st = self.inner.lock().unwrap();
        st.cfg.unwrap_or_else(PlayLimitConfig::from_env)
    }

    pub fn active_snapshot(&self, gallery_id: i64, visitor_key: &str) -> PlayActiveSnapshot {
        let st = self.inner.lock().unwrap();
        PlayActiveSnapshot {
            global: st.global,
            gallery: st.per_gallery.get(&gallery_id).copied().unwrap_or(0),
            visitor: st.per_visitor.get(visitor_key).copied().unwrap_or(0),
        }
    }

    /// Atomically checks global, per-gallery, and per-visitor limits and acquires a slot.
    /// The returned [`PlaybackGuard`] releases all three counters immediately when dropped
    /// and renews the sliding-window deduplication timestamp if playback succeeded.
    pub fn try_acquire(
        &self,
        gallery_id: i64,
        visitor_key: String,
        real_path: String,
    ) -> Result<PlaybackGuard, ApiError> {
        let mut st = self.inner.lock().unwrap();
        let cfg = st.cfg.unwrap_or_else(PlayLimitConfig::from_env);

        if st.global >= cfg.max_global {
            return Err(ApiError::rate_limited(
                "gallery_play_limit_global",
                format!("当前同时播放人数较多，请 {} 秒后重试", cfg.retry_after_secs),
                cfg.retry_after_secs,
            ));
        }
        let g_cur = st.per_gallery.get(&gallery_id).copied().unwrap_or(0);
        if g_cur >= cfg.max_per_gallery {
            return Err(ApiError::rate_limited(
                "gallery_play_limit_gallery",
                format!(
                    "当前相册同时播放人数已达上限，请 {} 秒后重试",
                    cfg.retry_after_secs
                ),
                cfg.retry_after_secs,
            ));
        }
        let v_cur = st.per_visitor.get(&visitor_key).copied().unwrap_or(0);
        if v_cur >= cfg.max_per_visitor {
            return Err(ApiError::rate_limited(
                "gallery_play_limit_visitor",
                format!(
                    "您当前同时播放的连接数已达上限，请关闭其他播放或 {} 秒后重试",
                    cfg.retry_after_secs
                ),
                cfg.retry_after_secs,
            ));
        }

        st.global += 1;
        *st.per_gallery.entry(gallery_id).or_insert(0) += 1;
        *st.per_visitor.entry(visitor_key.clone()).or_insert(0) += 1;
        let play_key = (visitor_key.clone(), gallery_id, real_path.clone());
        *st.active_play_keys.entry(play_key).or_insert(0) += 1;

        Ok(PlaybackGuard {
            inner: Arc::clone(&self.inner),
            gallery_id,
            visitor_key,
            real_path,
            renew_on_drop: false,
        })
    }

    /// Sliding-window deduplication for play auditing: returns `true` only when this stream
    /// starts a new playback session (no other concurrent stream for the same `(visitor, gallery, file)`
    /// and last activity was at least `dedup_secs` ago). Always renews last-activity time on every
    /// call and marks `guard` to also renew on stream close, so long-running streams or continuous
    /// Range seeks never double-count.
    pub fn record_or_renew_play(&self, guard: &mut PlaybackGuard) -> bool {
        let mut st = self.inner.lock().unwrap();
        let dedup_secs = st.cfg.unwrap_or_else(PlayLimitConfig::from_env).dedup_secs;
        if dedup_secs == 0 {
            return true;
        }
        let ttl = Duration::from_secs(dedup_secs);
        let now_inst = Instant::now();
        if st.recent_plays.len() >= 4096 {
            st.recent_plays
                .retain(|_, ts| now_inst.saturating_duration_since(*ts) < ttl);
        }
        let key = (
            guard.visitor_key.clone(),
            guard.gallery_id,
            guard.real_path.clone(),
        );
        let other_active = st.active_play_keys.get(&key).copied().unwrap_or(0) > 1;
        let within_window = st
            .recent_plays
            .get(&key)
            .is_some_and(|&prev| now_inst.saturating_duration_since(prev) < ttl);

        // Renew sliding-window timestamp on EVERY play/seek activity and on stream drop.
        st.recent_plays.insert(key, now_inst);
        guard.renew_on_drop = true;

        !(other_active || within_window)
    }
}

/// RAII token holding one active visitor playback slot; releases immediately on drop.
pub struct PlaybackGuard {
    inner: Arc<Mutex<LimiterState>>,
    gallery_id: i64,
    visitor_key: String,
    real_path: String,
    renew_on_drop: bool,
}

impl Drop for PlaybackGuard {
    fn drop(&mut self) {
        if let Ok(mut st) = self.inner.lock() {
            st.global = st.global.saturating_sub(1);
            if let Some(c) = st.per_gallery.get_mut(&self.gallery_id) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    st.per_gallery.remove(&self.gallery_id);
                }
            }
            if let Some(c) = st.per_visitor.get_mut(&self.visitor_key) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    st.per_visitor.remove(&self.visitor_key);
                }
            }
            let key = (
                self.visitor_key.clone(),
                self.gallery_id,
                self.real_path.clone(),
            );
            if let Some(c) = st.active_play_keys.get_mut(&key) {
                *c = c.saturating_sub(1);
                if *c == 0 {
                    st.active_play_keys.remove(&key);
                }
            }
            if self.renew_on_drop {
                let dedup_secs = st.cfg.unwrap_or_else(PlayLimitConfig::from_env).dedup_secs;
                if dedup_secs > 0 {
                    st.recent_plays.insert(key, Instant::now());
                }
            }
        }
    }
}

/// Wraps a storage `ByteStream` so `PlaybackGuard` stays alive for the exact lifetime of the
/// HTTP response body and drops immediately when streaming completes or the client disconnects.
pub struct GuardedPlayStream {
    stream: ByteStream,
    _guard: PlaybackGuard,
}

impl GuardedPlayStream {
    pub fn new(stream: ByteStream, guard: PlaybackGuard) -> Self {
        Self {
            stream,
            _guard: guard,
        }
    }
}

impl Stream for GuardedPlayStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.stream.as_mut().poll_next(cx)
    }
}

// =========================================================================
// Background media metadata prober (duration, dimensions, embedded cover)
// =========================================================================

pub struct MediaProbeJob {
    pub real_path: String,
    pub mount_name: String,
    pub driver_rel: String,
    pub entry: Entry,
    pub is_video: bool,
    pub sig: String,
}

struct ProbeRuntime {
    in_flight: Mutex<HashSet<String>>,
    /// Per `(real_path|sig)` transient failure backoff: `(retry_after, consecutive_failures)`.
    item_backoff: Mutex<HashMap<String, (Instant, u32)>>,
    /// Per mount transient failure backoff: `(retry_after, consecutive_failures)`.
    mount_backoff: Mutex<HashMap<String, (Instant, u32)>>,
    ffprobe_missing: AtomicBool,
    base_backoff: Duration,
    timeout: Duration,
    max_read_bytes: u64,
    concurrency: usize,
}

impl ProbeRuntime {
    fn from_env() -> Self {
        let concurrency = env_usize("DRIVEHUB_GALLERY_PROBE_CONCURRENCY")
            .unwrap_or(DEFAULT_PROBE_CONCURRENCY)
            .clamp(1, 8);
        let timeout = Duration::from_secs(
            env_u64("DRIVEHUB_GALLERY_PROBE_TIMEOUT_SECS")
                .unwrap_or(DEFAULT_PROBE_TIMEOUT_SECS)
                .clamp(2, 60),
        );
        let max_read_bytes = env_u64("DRIVEHUB_GALLERY_PROBE_MAX_READ_BYTES")
            .unwrap_or(DEFAULT_PROBE_MAX_READ_BYTES)
            .max(256 * 1024);
        let base_backoff = Duration::from_secs(
            env_u64("DRIVEHUB_GALLERY_PROBE_BACKOFF_SECS")
                .unwrap_or(DEFAULT_PROBE_BACKOFF_SECS)
                .clamp(1, 600),
        );
        Self {
            in_flight: Mutex::new(HashSet::new()),
            item_backoff: Mutex::new(HashMap::new()),
            mount_backoff: Mutex::new(HashMap::new()),
            ffprobe_missing: AtomicBool::new(false),
            base_backoff,
            timeout,
            max_read_bytes,
            concurrency,
        }
    }

    fn is_backed_off(&self, item_key: &str, mount_name: &str) -> bool {
        let now_inst = Instant::now();
        if let Ok(g) = self.mount_backoff.lock() {
            if g.get(mount_name)
                .is_some_and(|(until, _)| *until > now_inst)
            {
                return true;
            }
        }
        if let Ok(g) = self.item_backoff.lock() {
            if g.get(item_key).is_some_and(|(until, _)| *until > now_inst) {
                return true;
            }
        }
        false
    }

    fn record_transient_failure(&self, item_key: &str, mount_name: &str) {
        let base_secs = self.base_backoff.as_secs().max(1);
        let now_inst = Instant::now();
        if let Ok(mut g) = self.item_backoff.lock() {
            if g.len() >= 4096 {
                g.retain(|_, (until, _)| *until > now_inst);
            }
            let hits = g
                .get(item_key)
                .map(|(_, c)| *c)
                .unwrap_or(0)
                .saturating_add(1);
            let dur = Duration::from_secs(
                base_secs
                    .saturating_mul(1u64 << (hits - 1).min(6))
                    .min(MAX_PROBE_BACKOFF_SECS),
            );
            g.insert(item_key.to_string(), (now_inst + dur, hits));
        }
        if let Ok(mut g) = self.mount_backoff.lock() {
            let hits = g
                .get(mount_name)
                .map(|(_, c)| *c)
                .unwrap_or(0)
                .saturating_add(1);
            // After 2 consecutive failures on a mount, pause background probing on that mount
            // so a broken/slow remote drive is never hammered with dense retries.
            if hits >= 2 {
                let dur = Duration::from_secs(
                    base_secs
                        .saturating_mul(1u64 << (hits - 2).min(6))
                        .min(MAX_PROBE_BACKOFF_SECS),
                );
                g.insert(mount_name.to_string(), (now_inst + dur, hits));
            } else {
                g.insert(mount_name.to_string(), (now_inst, hits));
            }
        }
    }

    fn record_success(&self, item_key: &str, mount_name: &str) {
        if let Ok(mut g) = self.item_backoff.lock() {
            g.remove(item_key);
        }
        if let Ok(mut g) = self.mount_backoff.lock() {
            g.remove(mount_name);
        }
    }
}

pub struct MediaProbeEngine {
    rt: Arc<ProbeRuntime>,
    tx: Mutex<Option<mpsc::Sender<MediaProbeJob>>>,
}

impl Default for MediaProbeEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaProbeEngine {
    pub fn new() -> Self {
        Self {
            rt: Arc::new(ProbeRuntime::from_env()),
            tx: Mutex::new(None),
        }
    }

    /// Non-blocking enqueue for background metadata probing.
    /// Never blocks the caller, skips 115 mounts (never auto-reads raw 115 videos/audio),
    /// skips cooling-down or backed-off mounts, and deduplicates in-flight items.
    pub fn enqueue_many(&self, st: &AppState, mount: &Mount, jobs: Vec<MediaProbeJob>) {
        if jobs.is_empty() || self.rt.ffprobe_missing.load(Ordering::Relaxed) {
            return;
        }
        // Strict 115 protection: never auto-batch-read raw video/audio files on 115 mounts.
        if is_p115_kind(&mount.cfg.kind) || mount.runtime.is_in_cooldown() {
            return;
        }

        let tx = {
            let mut slot = self.tx.lock().unwrap();
            if let Some(existing) = slot.as_ref() {
                if !existing.is_closed() {
                    existing.clone()
                } else {
                    let new_tx = spawn_probe_worker(st.clone(), Arc::clone(&self.rt));
                    *slot = Some(new_tx.clone());
                    new_tx
                }
            } else {
                let new_tx = spawn_probe_worker(st.clone(), Arc::clone(&self.rt));
                *slot = Some(new_tx.clone());
                new_tx
            }
        };

        for job in jobs {
            let key = format!("{}|{}", job.real_path, job.sig);
            if self.rt.is_backed_off(&key, &job.mount_name) {
                continue;
            }
            {
                let mut inf = self.rt.in_flight.lock().unwrap();
                if !inf.insert(key.clone()) {
                    continue;
                }
            }
            if tx.try_send(job).is_err() {
                // Queue full or closed: release in_flight and drop silently (never block list).
                self.rt.in_flight.lock().unwrap().remove(&key);
                break;
            }
        }
    }
}

fn spawn_probe_worker(st: AppState, rt: Arc<ProbeRuntime>) -> mpsc::Sender<MediaProbeJob> {
    let (tx, mut rx) = mpsc::channel::<MediaProbeJob>(PROBE_QUEUE_CAPACITY);
    let sem = Arc::new(Semaphore::new(rt.concurrency));
    tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            let key = format!("{}|{}", job.real_path, job.sig);
            if rt.ffprobe_missing.load(Ordering::Relaxed) || rt.is_backed_off(&key, &job.mount_name)
            {
                rt.in_flight.lock().unwrap().remove(&key);
                continue;
            }
            let Ok(permit) = Arc::clone(&sem).acquire_owned().await else {
                rt.in_flight.lock().unwrap().remove(&key);
                break;
            };
            let st_c = st.clone();
            let rt_c = Arc::clone(&rt);
            tokio::spawn(async move {
                let _permit = permit;
                run_one_probe(&st_c, &rt_c, &job, &key).await;
                rt_c.in_flight.lock().unwrap().remove(&key);
            });
        }
    });
    tx
}

async fn run_one_probe(st: &AppState, rt: &ProbeRuntime, job: &MediaProbeJob, key: &str) {
    let Some(mount) = st.vfs.get(&job.mount_name) else {
        return;
    };
    if is_p115_kind(&mount.cfg.kind) || mount.runtime.is_in_cooldown() {
        return;
    }
    if rt.is_backed_off(key, &job.mount_name) {
        return;
    }

    // Re-check DB in case another task already probed this exact version.
    let existing: Option<Option<String>> =
        sqlx::query_scalar("SELECT media_probe_sig FROM photo_meta WHERE path = ?")
            .bind(&job.real_path)
            .fetch_optional(&st.db)
            .await
            .ok()
            .flatten();
    if existing.flatten().as_deref() == Some(job.sig.as_str()) {
        return;
    }

    let res = with_op_kind(
        OpKind::Background,
        st.video_covers.probe_media_meta(
            &mount,
            &job.driver_rel,
            &job.entry,
            job.is_video,
            rt.timeout,
            rt.max_read_bytes,
        ),
    )
    .await;

    match res {
        Ok(probed) => {
            rt.record_success(key, &job.mount_name);
            if let Err(e) =
                persist_probed_meta(&st.db, &job.real_path, &job.entry, &job.sig, &probed).await
            {
                tracing::warn!(path = %job.real_path, error = %e, "failed to persist probed media meta");
            }
        }
        Err(MediaProbeError::FfprobeUnavailable) => {
            if !rt.ffprobe_missing.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    "ffprobe not found; background gallery media duration probing disabled"
                );
            }
        }
        Err(MediaProbeError::RateLimited) => {
            rt.record_transient_failure(key, &job.mount_name);
        }
        Err(MediaProbeError::Transient(msg)) => {
            tracing::debug!(
                mount = %job.mount_name,
                path = %job.real_path,
                error = %msg,
                "transient media probe error; backing off"
            );
            rt.record_transient_failure(key, &job.mount_name);
        }
        Err(MediaProbeError::Permanent(msg)) => {
            tracing::debug!(
                mount = %job.mount_name,
                path = %job.real_path,
                error = %msg,
                "permanent media probe failure; caching empty probe signature"
            );
            rt.record_success(key, &job.mount_name);
            let empty = ProbedMediaMeta::default();
            let _ = persist_probed_meta(&st.db, &job.real_path, &job.entry, &job.sig, &empty).await;
        }
    }
}

async fn persist_probed_meta(
    db: &sqlx::SqlitePool,
    real_path: &str,
    entry: &Entry,
    sig: &str,
    probed: &ProbedMediaMeta,
) -> Result<(), sqlx::Error> {
    let ts = now();
    let has_cover = probed.has_cover.map(|b| b as i64);
    sqlx::query(
        "INSERT INTO photo_meta (
            path, size, modified_unix, width, height, duration_secs, media_probe_sig, has_cover, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?)
        ON CONFLICT(path) DO UPDATE SET
            size = excluded.size,
            modified_unix = excluded.modified_unix,
            width = COALESCE(excluded.width, photo_meta.width),
            height = COALESCE(excluded.height, photo_meta.height),
            duration_secs = excluded.duration_secs,
            media_probe_sig = excluded.media_probe_sig,
            has_cover = COALESCE(excluded.has_cover, photo_meta.has_cover),
            updated_at = excluded.updated_at",
    )
    .bind(real_path)
    .bind(entry.size as i64)
    .bind(entry.modified_unix)
    .bind(probed.width)
    .bind(probed.height)
    .bind(probed.duration_secs)
    .bind(sig)
    .bind(has_cover)
    .bind(ts)
    .execute(db)
    .await?;
    Ok(())
}
