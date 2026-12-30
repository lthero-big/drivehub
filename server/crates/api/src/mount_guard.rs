//! Per-mount rate-limit cooldown circuit breaker, low-frequency probe serialization,
//! and independent per-mount concurrency / pacing controls for video cover generation.
use async_trait::async_trait;
use bytes::Bytes;
use drivehub_storage::{
    ByteRange, ByteStream, DriveSpace, Entry, OptionSink, RemoteThumbnail, Result, StorageDriver,
    StorageError,
};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Default base cooldown (seconds) after 115 or upstream returns a rate-limit / block response.
pub const DEFAULT_COOLDOWN_BASE_SECS: u64 = 60;
/// Default maximum cooldown (seconds) under exponential backoff (30 minutes).
pub const DEFAULT_COOLDOWN_MAX_SECS: u64 = 1800;
/// Default minimum interval (seconds) between interactive probe attempts during cooldown.
pub const DEFAULT_PROBE_INTERVAL_SECS: u64 = 15;

/// Default per-mount video cover concurrency for 115 mounts.
pub const DEFAULT_P115_COVER_CONCURRENCY: usize = 1;
/// Default per-mount video cover concurrency for non-115 remote mounts.
pub const DEFAULT_REMOTE_COVER_CONCURRENCY: usize = 2;
/// Default per-mount video cover concurrency for local `fs` mounts.
pub const DEFAULT_FS_COVER_CONCURRENCY: usize = 4;

/// Default minimum pacing interval (ms) between upstream cover requests on 115 mounts.
pub const DEFAULT_P115_COVER_INTERVAL_MS: u64 = 1500;
/// Default minimum pacing interval (ms) between upstream cover requests on other remote mounts.
pub const DEFAULT_REMOTE_COVER_INTERVAL_MS: u64 = 200;

/// Operation priority used by [`GuardedDriver`] when a mount is cooling down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    /// Background / best-effort work (cover generation, periodic health checks, auto-indexing, warmup).
    /// Never probes upstream while cooling down.
    Background,
    /// User explicitly browsing a directory with no cache (or clicking Retry).
    /// Allowed at most one low-frequency non-concurrent probe per `probe_interval`.
    InteractiveProbe,
    /// User-initiated action (upload, download, move, copy, rename, delete, mkdir, stat).
    /// Fails fast with a clear Chinese rate-limit prompt while cooling down; never silently dropped.
    InteractiveAction,
}

tokio::task_local! {
    static CURRENT_OP_KIND: OpKind;
}

/// Runs `fut` under the given [`OpKind`] for any [`GuardedDriver`] calls inside it.
pub async fn with_op_kind<F: Future>(kind: OpKind, fut: F) -> F::Output {
    CURRENT_OP_KIND.scope(kind, fut).await
}

fn current_op_kind(default: OpKind) -> OpKind {
    CURRENT_OP_KIND.try_with(|k| *k).unwrap_or(default)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn env_u64(key: &str) -> Option<u64> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
}

fn env_usize(key: &str) -> Option<usize> {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
}

/// Snapshot of a mount's current cooldown state.
#[derive(Debug, Clone, Default)]
pub struct CooldownSnapshot {
    pub in_cooldown: bool,
    pub retry_at: Option<i64>,
    pub retry_after_secs: Option<u64>,
    pub code: Option<String>,
    pub message: Option<String>,
    pub consecutive_hits: u32,
}

/// Event emitted when a mount enters rate-limited cooldown or recovers from it.
#[derive(Debug, Clone)]
pub enum CooldownEvent {
    RateLimited {
        code: String,
        message: String,
        retry_at: i64,
        retry_after_secs: u64,
    },
    Recovered,
}

pub type CooldownCallback = Arc<dyn Fn(CooldownEvent) + Send + Sync>;

#[derive(Default)]
struct CooldownInner {
    active_until: Option<Instant>,
    retry_at_unix: Option<i64>,
    consecutive_hits: u32,
    /// Monotonically incremented every time a rate-limit event occurs.
    /// Ensures in-flight requests started before cooldown (or stale probes) can never clear it.
    epoch: u64,
    last_probe_at: Option<Instant>,
    probe_in_flight: bool,
    last_code: Option<String>,
    last_message: Option<String>,
}

/// Per-mount runtime controller: cooldown state machine + per-mount cover concurrency & pacing.
pub struct MountRuntime {
    pub kind: String,
    cooldown: Arc<Mutex<CooldownInner>>,
    cooldown_base: Duration,
    cooldown_max: Duration,
    probe_interval: Duration,
    /// True when explicit millisecond test overrides were configured on the mount options.
    custom_ms_override: bool,
    cover_semaphore: Arc<Semaphore>,
    cover_min_interval: Duration,
    last_cover_at: tokio::sync::Mutex<Option<Instant>>,
    on_event: Option<CooldownCallback>,
}

/// RAII guard that releases `probe_in_flight` even if a probe errors or is cancelled.
pub struct ProbeGuard {
    cooldown: Arc<Mutex<CooldownInner>>,
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.cooldown.lock() {
            g.probe_in_flight = false;
        }
    }
}

/// Ticket returned by [`MountRuntime::acquire_access`].
/// `recovery_epoch` is `Some(epoch)` ONLY for requests initiated after cooldown started
/// (either an interactive probe during cooldown or the serialized recovery probe after expiry).
pub struct AccessTicket {
    _probe: Option<ProbeGuard>,
    pub recovery_epoch: Option<u64>,
}

pub fn is_p115_kind(kind: &str) -> bool {
    matches!(kind, "p115" | "115")
}

impl MountRuntime {
    pub fn new(
        kind: &str,
        options: &HashMap<String, String>,
        on_event: Option<CooldownCallback>,
    ) -> Self {
        let opt_u64 = |k: &str| options.get(k).and_then(|v| v.trim().parse::<u64>().ok());
        let opt_usize = |k: &str| options.get(k).and_then(|v| v.trim().parse::<usize>().ok());

        let custom_ms_override = opt_u64("cooldown_base_ms").is_some();
        let cooldown_base = opt_u64("cooldown_base_ms")
            .map(|ms| Duration::from_millis(ms.max(10)))
            .unwrap_or_else(|| {
                Duration::from_secs(
                    env_u64("DRIVEHUB_P115_COOLDOWN_BASE_SECS")
                        .unwrap_or(DEFAULT_COOLDOWN_BASE_SECS)
                        .clamp(1, 3600),
                )
            });
        let cooldown_max = opt_u64("cooldown_max_ms")
            .map(|ms| Duration::from_millis(ms.max(cooldown_base.as_millis() as u64)))
            .unwrap_or_else(|| {
                Duration::from_secs(
                    env_u64("DRIVEHUB_P115_COOLDOWN_MAX_SECS")
                        .unwrap_or(DEFAULT_COOLDOWN_MAX_SECS)
                        .max(cooldown_base.as_secs().max(1)),
                )
            });
        let probe_interval = opt_u64("probe_interval_ms")
            .map(Duration::from_millis)
            .unwrap_or_else(|| {
                Duration::from_secs(
                    env_u64("DRIVEHUB_P115_PROBE_INTERVAL_SECS")
                        .unwrap_or(DEFAULT_PROBE_INTERVAL_SECS)
                        .clamp(1, 600),
                )
            });

        let cover_conc = opt_usize("cover_concurrency")
            .unwrap_or_else(|| {
                if is_p115_kind(kind) {
                    env_usize("DRIVEHUB_VIDEO_COVER_P115_CONCURRENCY")
                        .unwrap_or(DEFAULT_P115_COVER_CONCURRENCY)
                } else if kind == "fs" {
                    env_usize("DRIVEHUB_VIDEO_COVER_FS_CONCURRENCY")
                        .unwrap_or(DEFAULT_FS_COVER_CONCURRENCY)
                } else {
                    env_usize("DRIVEHUB_VIDEO_COVER_MOUNT_CONCURRENCY")
                        .unwrap_or(DEFAULT_REMOTE_COVER_CONCURRENCY)
                }
            })
            .clamp(1, 16);

        let cover_interval_ms = opt_u64("cover_interval_ms").unwrap_or_else(|| {
            if is_p115_kind(kind) {
                env_u64("DRIVEHUB_VIDEO_COVER_P115_INTERVAL_MS")
                    .unwrap_or(DEFAULT_P115_COVER_INTERVAL_MS)
            } else if kind == "fs" {
                0
            } else {
                env_u64("DRIVEHUB_VIDEO_COVER_MOUNT_INTERVAL_MS")
                    .unwrap_or(DEFAULT_REMOTE_COVER_INTERVAL_MS)
            }
        });

        Self {
            kind: kind.to_string(),
            cooldown: Arc::new(Mutex::new(CooldownInner::default())),
            cooldown_base,
            cooldown_max,
            probe_interval,
            custom_ms_override,
            cover_semaphore: Arc::new(Semaphore::new(cover_conc)),
            cover_min_interval: Duration::from_millis(cover_interval_ms),
            last_cover_at: tokio::sync::Mutex::new(None),
            on_event,
        }
    }

    pub fn snapshot(&self) -> CooldownSnapshot {
        let g = self.cooldown.lock().unwrap();
        let now = Instant::now();
        let (in_cooldown, retry_after_secs, retry_at) = match g.active_until {
            Some(until) if until > now => {
                let rem = until.saturating_duration_since(now);
                let secs = rem.as_secs().max(1);
                (true, Some(secs), g.retry_at_unix)
            }
            _ => (false, None, None),
        };
        CooldownSnapshot {
            in_cooldown,
            retry_at,
            retry_after_secs,
            code: g.last_code.clone(),
            message: g.last_message.clone(),
            consecutive_hits: g.consecutive_hits,
        }
    }

    pub fn is_in_cooldown(&self) -> bool {
        let g = self.cooldown.lock().unwrap();
        g.active_until.is_some_and(|u| u > Instant::now())
    }

    fn rate_limit_error(g: &CooldownInner) -> StorageError {
        let secs = g
            .active_until
            .map(|u| u.saturating_duration_since(Instant::now()).as_secs().max(1))
            .unwrap_or(1);
        StorageError::RateLimited {
            code: g
                .last_code
                .clone()
                .unwrap_or_else(|| "p115_rate_limited".into()),
            message: g
                .last_message
                .clone()
                .unwrap_or_else(|| "115 访问过于频繁，请稍后再试".into()),
            retry_after_secs: secs,
        }
    }

    /// Checks whether an upstream call is permitted right now.
    /// Normal requests started outside cooldown receive `recovery_epoch: None` so they can never
    /// clear a cooldown that begins while they are in flight. Only probes initiated after cooldown
    /// began receive `recovery_epoch: Some(epoch)`.
    pub fn acquire_access(&self, op: OpKind) -> Result<AccessTicket> {
        let mut g = self.cooldown.lock().unwrap();
        let now = Instant::now();
        let active = g.active_until.is_some_and(|u| u > now);

        if !active && g.consecutive_hits == 0 {
            return Ok(AccessTicket {
                _probe: None,
                recovery_epoch: None,
            });
        }

        if active {
            match op {
                OpKind::Background | OpKind::InteractiveAction => {
                    return Err(Self::rate_limit_error(&g));
                }
                OpKind::InteractiveProbe => {
                    let recently_probed = g
                        .last_probe_at
                        .is_some_and(|t| t.elapsed() < self.probe_interval);
                    if g.probe_in_flight || recently_probed {
                        return Err(Self::rate_limit_error(&g));
                    }
                    g.probe_in_flight = true;
                    g.last_probe_at = Some(now);
                    return Ok(AccessTicket {
                        _probe: Some(ProbeGuard {
                            cooldown: self.cooldown.clone(),
                        }),
                        recovery_epoch: Some(g.epoch),
                    });
                }
            }
        }

        // Cooldown expired, but mount has not yet proven recovered: serialize a single recovery probe.
        if g.probe_in_flight {
            return Err(Self::rate_limit_error(&g));
        }
        g.probe_in_flight = true;
        g.last_probe_at = Some(now);
        Ok(AccessTicket {
            _probe: Some(ProbeGuard {
                cooldown: self.cooldown.clone(),
            }),
            recovery_epoch: Some(g.epoch),
        })
    }

    /// Records a rate-limit / block response, escalates exponential backoff, and notifies health state.
    pub fn record_rate_limited(
        &self,
        code: &str,
        message: &str,
        server_retry_after_secs: u64,
    ) -> CooldownSnapshot {
        let (event, snap) = {
            let mut g = self.cooldown.lock().unwrap();
            g.probe_in_flight = false;
            g.epoch = g.epoch.wrapping_add(1);
            g.consecutive_hits = g.consecutive_hits.saturating_add(1);
            let exp_shift = (g.consecutive_hits - 1).min(10);
            let base_ms = self.cooldown_base.as_millis() as u64;
            let max_ms = self.cooldown_max.as_millis() as u64;
            let mut dur_ms = base_ms.saturating_mul(1u64 << exp_shift).min(max_ms);
            if !self.custom_ms_override && server_retry_after_secs > 0 {
                dur_ms = dur_ms
                    .max(server_retry_after_secs.saturating_mul(1000))
                    .min(max_ms);
            }
            let dur = Duration::from_millis(dur_ms.max(10));
            let secs = dur.as_secs().max(1);
            let now = Instant::now();
            let retry_at = unix_now() + secs as i64;
            g.active_until = Some(now + dur);
            g.retry_at_unix = Some(retry_at);
            g.last_probe_at = Some(now);
            g.last_code = Some(code.to_string());
            g.last_message = Some(message.to_string());
            let snap = CooldownSnapshot {
                in_cooldown: true,
                retry_at: Some(retry_at),
                retry_after_secs: Some(secs),
                code: g.last_code.clone(),
                message: g.last_message.clone(),
                consecutive_hits: g.consecutive_hits,
            };
            let ev = CooldownEvent::RateLimited {
                code: code.to_string(),
                message: message.to_string(),
                retry_at,
                retry_after_secs: secs,
            };
            (ev, snap)
        };
        if let Some(cb) = &self.on_event {
            cb(event);
        }
        snap
    }

    /// Clears cooldown state ONLY when the request was initiated after the current cooldown epoch
    /// started AND (for 115 mounts) actually completed a real upstream API call (not a CDN read
    /// or driver internal cache hit).
    pub fn record_success_for(&self, recovery_epoch: Option<u64>, touched_api: bool) -> bool {
        let Some(ep) = recovery_epoch else {
            return false;
        };
        if is_p115_kind(&self.kind) && !touched_api {
            return false;
        }
        let recovered = {
            let mut g = self.cooldown.lock().unwrap();
            if g.epoch != ep {
                return false;
            }
            g.probe_in_flight = false;
            let was_limited = g.active_until.is_some() || g.consecutive_hits > 0;
            g.active_until = None;
            g.retry_at_unix = None;
            g.consecutive_hits = 0;
            g.last_code = None;
            g.last_message = None;
            was_limited
        };
        if recovered {
            if let Some(cb) = &self.on_event {
                cb(CooldownEvent::Recovered);
            }
        }
        recovered
    }

    fn check_not_cooling_down(&self) -> Result<()> {
        let g = self.cooldown.lock().unwrap();
        if g.active_until.is_some_and(|u| u > Instant::now()) {
            return Err(Self::rate_limit_error(&g));
        }
        Ok(())
    }

    /// Acquires this mount's independent video cover concurrency permit without waiting for
    /// or consuming the pacing interval yet. Fails immediately if cooling down.
    pub async fn acquire_cover_permit(&self) -> Result<OwnedSemaphorePermit> {
        self.check_not_cooling_down()?;
        let permit = self
            .cover_semaphore
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| StorageError::Backend("cover semaphore closed".into()))?;
        self.check_not_cooling_down()?;
        Ok(permit)
    }

    /// Returns how long the caller must wait before making the next upstream cover request on
    /// this mount, without recording a new timestamp. Fails immediately if cooling down.
    pub async fn cover_pacing_wait(&self) -> Result<Duration> {
        self.check_not_cooling_down()?;
        if self.cover_min_interval.is_zero() {
            return Ok(Duration::ZERO);
        }
        let last = self.last_cover_at.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.cover_min_interval {
                return Ok(self.cover_min_interval - elapsed);
            }
        }
        Ok(Duration::ZERO)
    }

    /// Atomically verifies cooldown & pacing right before starting an upstream cover request.
    /// Returns `Ok(None)` and records `last_cover_at = now` if ready to proceed; returns
    /// `Ok(Some(wait))` if another concurrent slot recently started and more wait is needed.
    pub async fn try_commit_cover_start(&self) -> Result<Option<Duration>> {
        self.check_not_cooling_down()?;
        if self.cover_min_interval.is_zero() {
            return Ok(None);
        }
        let mut last = self.last_cover_at.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.cover_min_interval {
                return Ok(Some(self.cover_min_interval - elapsed));
            }
        }
        *last = Some(Instant::now());
        Ok(None)
    }

    /// Acquires this mount's independent video cover concurrency slot and enforces pacing.
    /// Fails immediately if the mount is currently cooling down.
    pub async fn acquire_cover_slot(&self) -> Result<OwnedSemaphorePermit> {
        let permit = self.acquire_cover_permit().await?;
        loop {
            let wait = self.cover_pacing_wait().await?;
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
                continue;
            }
            match self.try_commit_cover_start().await? {
                None => return Ok(permit),
                Some(more) => tokio::time::sleep(more).await,
            }
        }
    }
}

/// Wrapper around any [`StorageDriver`] that enforces [`MountRuntime`] cooldown protection
/// and updates health state on rate-limit / recovery transitions.
pub struct GuardedDriver {
    inner: Arc<dyn StorageDriver>,
    runtime: Arc<MountRuntime>,
}

impl GuardedDriver {
    pub fn new(inner: Arc<dyn StorageDriver>, runtime: Arc<MountRuntime>) -> Self {
        Self { inner, runtime }
    }

    async fn run_guarded<T, F, Fut>(&self, default_op: OpKind, f: F) -> Result<T>
    where
        F: FnOnce(Arc<dyn StorageDriver>) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let op = current_op_kind(default_op);
        let ticket = self.runtime.acquire_access(op)?;
        let (res, touched_api) = drivehub_storage::track_upstream_api(f(self.inner.clone())).await;
        match res {
            Ok(v) => {
                self.runtime
                    .record_success_for(ticket.recovery_epoch, touched_api);
                Ok(v)
            }
            Err(StorageError::RateLimited {
                code,
                message,
                retry_after_secs,
            }) => {
                let snap = self
                    .runtime
                    .record_rate_limited(&code, &message, retry_after_secs);
                Err(StorageError::RateLimited {
                    code,
                    message,
                    retry_after_secs: snap.retry_after_secs.unwrap_or(retry_after_secs).max(1),
                })
            }
            Err(e) => Err(e),
        }
    }
}

#[async_trait]
impl StorageDriver for GuardedDriver {
    fn kind(&self) -> &'static str {
        self.inner.kind()
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let p = path.to_string();
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.list(&p).await
        })
        .await
    }

    async fn list_recursive(&self, path: &str) -> Result<Vec<Entry>> {
        let p = path.to_string();
        self.run_guarded(OpKind::Background, move |d| async move {
            d.list_recursive(&p).await
        })
        .await
    }

    async fn stat(&self, path: &str) -> Result<Entry> {
        let p = path.to_string();
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.stat(&p).await
        })
        .await
    }

    async fn read(&self, path: &str, range: Option<ByteRange>) -> Result<ByteStream> {
        let p = path.to_string();
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.read(&p, range).await
        })
        .await
    }

    async fn write(&self, path: &str, data: Bytes) -> Result<()> {
        let p = path.to_string();
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.write(&p, data).await
        })
        .await
    }

    async fn write_stream(
        &self,
        path: &str,
        data: ByteStream,
        on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<u64> {
        let op = current_op_kind(OpKind::InteractiveAction);
        let ticket = self.runtime.acquire_access(op)?;
        let (res, touched_api) =
            drivehub_storage::track_upstream_api(self.inner.write_stream(path, data, on_progress))
                .await;
        match res {
            Ok(v) => {
                self.runtime
                    .record_success_for(ticket.recovery_epoch, touched_api);
                Ok(v)
            }
            Err(StorageError::RateLimited {
                code,
                message,
                retry_after_secs,
            }) => {
                let snap = self
                    .runtime
                    .record_rate_limited(&code, &message, retry_after_secs);
                Err(StorageError::RateLimited {
                    code,
                    message,
                    retry_after_secs: snap.retry_after_secs.unwrap_or(retry_after_secs).max(1),
                })
            }
            Err(e) => Err(e),
        }
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        let p = path.to_string();
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.mkdir(&p).await
        })
        .await
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        let (f, t) = (from.to_string(), to.to_string());
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.rename(&f, &t).await
        })
        .await
    }

    async fn r#move(&self, from: &str, to: &str) -> Result<()> {
        let (f, t) = (from.to_string(), to.to_string());
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.r#move(&f, &t).await
        })
        .await
    }

    async fn copy(&self, from: &str, to: &str) -> Result<()> {
        let (f, t) = (from.to_string(), to.to_string());
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.copy(&f, &t).await
        })
        .await
    }

    async fn delete(&self, path: &str) -> Result<()> {
        let p = path.to_string();
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.delete(&p).await
        })
        .await
    }

    async fn link(&self, path: &str, expire: Duration) -> Result<Option<String>> {
        let p = path.to_string();
        self.run_guarded(OpKind::InteractiveAction, move |d| async move {
            d.link(&p, expire).await
        })
        .await
    }

    async fn space(&self) -> Result<Option<DriveSpace>> {
        self.run_guarded(OpKind::Background, move |d| async move { d.space().await })
            .await
    }

    async fn thumbnail(&self, path: &str) -> Result<Option<RemoteThumbnail>> {
        let p = path.to_string();
        self.run_guarded(
            OpKind::Background,
            move |d| async move { d.thumbnail(&p).await },
        )
        .await
    }

    fn set_option_sink(&self, sink: OptionSink) {
        self.inner.set_option_sink(sink);
    }
}
