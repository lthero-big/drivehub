//! Mount registry + unified virtual tree (`/<mount>/<path>`) + TTL directory cache + health state.
use crate::error::{ApiError, ApiResult};
use drivehub_core::crypto::{is_secret_option_key, redact_secrets, MasterKey};
use drivehub_storage::{build_driver, norm, DriveSpace, Entry, StorageDriver, TransferMode};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use utoipa::ToSchema;

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const SPACE_TIMEOUT: Duration = Duration::from_secs(5);

/// Storage capacity / quota in bytes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct MountSpace {
    pub total: Option<u64>,
    pub used: Option<u64>,
    pub free: Option<u64>,
}

impl From<DriveSpace> for MountSpace {
    fn from(s: DriveSpace) -> Self {
        Self {
            total: s.total,
            used: s.used,
            free: s.free,
        }
    }
}

/// Persisted + cached health snapshot for a mount point.
#[derive(Debug, Clone)]
pub struct MountHealth {
    /// ok | error | unknown
    pub status: String,
    pub error: Option<String>,
    pub checked_at: Option<i64>,
    pub latency_ms: Option<u64>,
    pub space: Option<MountSpace>,
}

impl Default for MountHealth {
    fn default() -> Self {
        Self {
            status: "unknown".into(),
            error: None,
            checked_at: None,
            latency_ms: None,
            space: None,
        }
    }
}

/// Mount health summary returned by `GET /api/mounts/health` and `POST /api/mounts/{name}/check`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MountHealthItem {
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    /// ok | error | unknown
    pub health_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_checked_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<MountSpace>,
}

/// Mount point definition (stored in SQLite `mounts`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MountConfig {
    /// Top-level folder name in the virtual tree (no '/').
    pub name: String,
    /// Driver kind: fs | s3 | webdav | p115 | pikpak | onedrive.
    pub kind: String,
    /// Driver options, e.g. {"root": "/srv/files"} for fs.
    #[serde(default)]
    pub options: HashMap<String, String>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub hidden: bool,
    /// When false the mount keeps its config but is omitted from listings and cannot be accessed.
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i64,
    /// direct | proxy | auto
    #[serde(default = "default_mode")]
    pub transfer_mode: String,
    /// Automatically run recursive background indexing on save/changes (default: true for `fs`, false for remote drives).
    #[serde(default)]
    pub auto_index: Option<bool>,
    /// Optional max directory-list requests per second during recursive indexing (0 or omitted = unlimited).
    #[serde(default)]
    pub index_rate_limit: Option<u32>,
    /// Read-only runtime field: last health status (`ok` | `error` | `unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_status: Option<String>,
    /// Read-only runtime field: redacted diagnostic error from the last health check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_error: Option<String>,
    /// Read-only runtime field: Unix timestamp (seconds) of the last health check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_checked_at: Option<i64>,
    /// Read-only runtime field: round-trip latency in milliseconds from the last health check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_latency_ms: Option<u64>,
    /// Read-only runtime field: storage capacity / quota when supported by the driver.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<MountSpace>,
}

fn default_mode() -> String {
    "auto".into()
}

fn default_true() -> bool {
    true
}

pub fn default_auto_index_for_kind(kind: &str) -> bool {
    kind == "fs"
}

impl MountConfig {
    pub fn mode(&self) -> TransferMode {
        TransferMode::parse(&self.transfer_mode).unwrap_or_default()
    }

    /// Shown in the virtual root / sidebar (enabled and not hidden).
    pub fn listed(&self) -> bool {
        self.enabled && !self.hidden
    }

    /// Effective auto-index setting (defaults to `true` for `fs`, `false` for remote drives).
    pub fn should_auto_index(&self) -> bool {
        self.auto_index
            .unwrap_or_else(|| default_auto_index_for_kind(&self.kind))
    }

    /// Effective index rate limit in directory requests per second (0 = unlimited).
    pub fn rate_limit(&self) -> u32 {
        self.index_rate_limit.unwrap_or(0)
    }
}

pub struct Mount {
    pub cfg: MountConfig,
    pub driver: Arc<dyn StorageDriver>,
}

/// A resolved virtual path.
pub enum Resolved {
    Root,
    InMount { mount: Arc<Mount>, rel: String },
}

type ListCache = HashMap<(String, String), (Instant, Arc<Vec<Entry>>)>;

pub struct Vfs {
    db: SqlitePool,
    crypto: Arc<MasterKey>,
    mounts: Arc<RwLock<HashMap<String, Arc<Mount>>>>,
    health: RwLock<HashMap<String, MountHealth>>,
    cache: Mutex<ListCache>,
    pub ttl: Duration,
}

/// Persists driver-rotated option values (e.g. PikPak/OneDrive refresh_token) back into
/// `mounts.options` (encrypted when sensitive) and keeps the in-memory mount config in sync.
fn option_sink(
    db: SqlitePool,
    crypto: Arc<MasterKey>,
    mounts: Arc<RwLock<HashMap<String, Arc<Mount>>>>,
    mount: String,
) -> drivehub_storage::OptionSink {
    Arc::new(move |key: &str, value: &str| {
        if !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return;
        }
        // Keep in-memory MountConfig plaintext options up to date so edits with "***" preserve rotated tokens.
        if let Ok(mut guard) = mounts.write() {
            if let Some(existing) = guard.get(&mount) {
                let mut cfg = existing.cfg.clone();
                cfg.options.insert(key.to_string(), value.to_string());
                let driver = existing.driver.clone();
                guard.insert(mount.clone(), Arc::new(Mount { cfg, driver }));
            }
        }
        let stored_val = if is_secret_option_key(key) && !value.is_empty() {
            match crypto.encrypt(value) {
                Ok(ct) => ct,
                Err(e) => {
                    tracing::warn!(mount = %mount, key = %key, error = %e, "encrypting rotated mount option failed");
                    return;
                }
            }
        } else {
            value.to_string()
        };
        let (db, mount, path) = (db.clone(), mount.clone(), format!("$.{key}"));
        tokio::spawn(async move {
            let r =
                sqlx::query("UPDATE mounts SET options = json_set(options, ?, ?) WHERE name = ?")
                    .bind(&path)
                    .bind(&stored_val)
                    .bind(&mount)
                    .execute(&db)
                    .await;
            if let Err(e) = r {
                tracing::warn!(mount = %mount, error = %e, "persisting rotated mount option failed");
            }
        });
    })
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub fn collect_secret_values(opts: &HashMap<String, String>) -> Vec<String> {
    let mut secrets = Vec::new();
    for (k, v) in opts {
        if is_secret_option_key(k) {
            let trimmed = v.trim();
            if !trimmed.is_empty() && trimmed != "***" {
                secrets.push(trimmed.to_string());
                // Also extract individual key=value tokens from semicolon-delimited cookies.
                if k.eq_ignore_ascii_case("cookie") {
                    for part in trimmed.split(';') {
                        if let Some((_, val)) = part.split_once('=') {
                            let val = val.trim();
                            if val.len() >= 3 {
                                secrets.push(val.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    secrets
}

impl Vfs {
    pub async fn load(
        db: SqlitePool,
        ttl: Duration,
        crypto: Arc<MasterKey>,
    ) -> anyhow::Result<Self> {
        let vfs = Self {
            db,
            crypto,
            mounts: Arc::new(RwLock::new(HashMap::new())),
            health: RwLock::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
            ttl,
        };
        #[allow(clippy::type_complexity)]
        type MountRow = (
            String,
            String,
            String,
            i64,
            i64,
            i64,
            String,
            i64,
            i64,
            i64,
            String,
            Option<String>,
            Option<i64>,
        );
        let rows: Vec<MountRow> = sqlx::query_as(
            "SELECT name, kind, options, read_only, hidden, sort_order, transfer_mode, enabled,
                    auto_index, index_rate_limit, health_status, health_error, health_checked_at
             FROM mounts",
        )
        .fetch_all(&vfs.db)
        .await?;
        for (
            name,
            kind,
            options_json,
            ro,
            hidden,
            sort_order,
            mode,
            enabled,
            auto_index,
            index_rate_limit,
            health_status,
            health_error,
            health_checked_at,
        ) in rows
        {
            let raw_opts: HashMap<String, String> =
                serde_json::from_str(&options_json).unwrap_or_default();
            let options = match vfs.crypto.decrypt_options(&raw_opts) {
                Ok(opts) => opts,
                Err(e) => {
                    tracing::warn!(mount = %name, error = %e, "mount credentials failed to decrypt");
                    continue;
                }
            };
            let cfg = MountConfig {
                name: name.clone(),
                kind,
                options,
                read_only: ro != 0,
                hidden: hidden != 0,
                enabled: enabled != 0,
                sort_order,
                transfer_mode: mode,
                auto_index: Some(auto_index != 0),
                index_rate_limit: Some(index_rate_limit.max(0) as u32),
                health_status: None,
                health_error: None,
                health_checked_at: None,
                health_latency_ms: None,
                space: None,
            };
            match build_driver(&cfg.kind, &cfg.options) {
                Ok(d) => {
                    d.set_option_sink(option_sink(
                        vfs.db.clone(),
                        vfs.crypto.clone(),
                        vfs.mounts.clone(),
                        name.clone(),
                    ));
                    let space = if cfg.kind == "fs" {
                        d.space().await.ok().flatten().map(MountSpace::from)
                    } else {
                        None
                    };
                    vfs.health.write().unwrap().insert(
                        name.clone(),
                        MountHealth {
                            status: if health_status.is_empty() {
                                "unknown".into()
                            } else {
                                health_status
                            },
                            error: health_error,
                            checked_at: health_checked_at,
                            latency_ms: None,
                            space,
                        },
                    );
                    vfs.mounts.write().unwrap().insert(
                        name,
                        Arc::new(Mount {
                            cfg,
                            driver: Arc::from(d),
                        }),
                    );
                }
                Err(e) => tracing::warn!(mount = %name, error = %e, "mount failed to load"),
            }
        }
        Ok(vfs)
    }

    pub fn mounts(&self) -> Vec<Arc<Mount>> {
        let mut v: Vec<_> = self.mounts.read().unwrap().values().cloned().collect();
        v.sort_by(|a, b| (a.cfg.sort_order, &a.cfg.name).cmp(&(b.cfg.sort_order, &b.cfg.name)));
        v
    }

    pub fn get(&self, name: &str) -> Option<Arc<Mount>> {
        self.mounts.read().unwrap().get(name).cloned()
    }

    pub fn health_of(&self, name: &str) -> MountHealth {
        self.health
            .read()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    pub fn health_snapshot(&self) -> Vec<MountHealthItem> {
        self.mounts()
            .into_iter()
            .map(|m| {
                let h = self.health_of(&m.cfg.name);
                MountHealthItem {
                    name: m.cfg.name.clone(),
                    kind: m.cfg.kind.clone(),
                    enabled: m.cfg.enabled,
                    health_status: h.status,
                    health_error: h.error,
                    health_checked_at: h.checked_at,
                    latency_ms: h.latency_ms,
                    space: h.space,
                }
            })
            .collect()
    }

    pub async fn add(&self, mut cfg: MountConfig) -> ApiResult<()> {
        if cfg.name.is_empty() || cfg.name.contains('/') || cfg.name.starts_with('.') {
            return Err(ApiError::bad("invalid mount name"));
        }
        if TransferMode::parse(&cfg.transfer_mode).is_none() {
            return Err(ApiError::bad("transfer_mode must be direct|proxy|auto"));
        }
        let auto_index = cfg.should_auto_index();
        let index_rate_limit = cfg.rate_limit().min(1000);
        cfg.auto_index = Some(auto_index);
        cfg.index_rate_limit = Some(index_rate_limit);
        // Strip transient runtime fields before persisting/storing in memory.
        cfg.health_status = None;
        cfg.health_error = None;
        cfg.health_checked_at = None;
        cfg.health_latency_ms = None;
        cfg.space = None;

        let prev_same_conn = self
            .get(&cfg.name)
            .is_some_and(|old| old.cfg.kind == cfg.kind && old.cfg.options == cfg.options);

        let driver = build_driver(&cfg.kind, &cfg.options)?;
        driver.set_option_sink(option_sink(
            self.db.clone(),
            self.crypto.clone(),
            self.mounts.clone(),
            cfg.name.clone(),
        ));
        let encrypted_opts = self.crypto.encrypt_options(&cfg.options)?;

        let prev_health = if prev_same_conn {
            self.health_of(&cfg.name)
        } else {
            MountHealth::default()
        };
        let space = if cfg.kind == "fs" {
            driver
                .space()
                .await
                .ok()
                .flatten()
                .map(MountSpace::from)
                .or(prev_health.space)
        } else {
            prev_health.space
        };

        sqlx::query(
            "INSERT INTO mounts (name, kind, options, read_only, hidden, sort_order, transfer_mode, enabled, auto_index, index_rate_limit, health_status, health_error, health_checked_at, created_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(name) DO UPDATE SET
               kind=excluded.kind,
               options=excluded.options,
               read_only=excluded.read_only,
               hidden=excluded.hidden,
               sort_order=excluded.sort_order,
               transfer_mode=excluded.transfer_mode,
               enabled=excluded.enabled,
               auto_index=excluded.auto_index,
               index_rate_limit=excluded.index_rate_limit,
               health_status=excluded.health_status,
               health_error=excluded.health_error,
               health_checked_at=excluded.health_checked_at",
        )
        .bind(&cfg.name)
        .bind(&cfg.kind)
        .bind(serde_json::to_string(&encrypted_opts).unwrap())
        .bind(cfg.read_only as i64)
        .bind(cfg.hidden as i64)
        .bind(cfg.sort_order)
        .bind(&cfg.transfer_mode)
        .bind(cfg.enabled as i64)
        .bind(auto_index as i64)
        .bind(index_rate_limit as i64)
        .bind(&prev_health.status)
        .bind(&prev_health.error)
        .bind(prev_health.checked_at)
        .bind(now())
        .execute(&self.db)
        .await?;

        self.health.write().unwrap().insert(
            cfg.name.clone(),
            MountHealth {
                space,
                ..prev_health
            },
        );
        self.invalidate(&cfg.name);
        self.mounts.write().unwrap().insert(
            cfg.name.clone(),
            Arc::new(Mount {
                cfg,
                driver: Arc::from(driver),
            }),
        );
        Ok(())
    }

    pub async fn remove(&self, name: &str) -> ApiResult<bool> {
        let r = sqlx::query("DELETE FROM mounts WHERE name = ?")
            .bind(name)
            .execute(&self.db)
            .await?;
        sqlx::query("DELETE FROM files WHERE mount = ?")
            .bind(name)
            .execute(&self.db)
            .await?;
        self.mounts.write().unwrap().remove(name);
        self.health.write().unwrap().remove(name);
        self.invalidate(name);
        Ok(r.rows_affected() > 0)
    }

    /// Runs a live connectivity + capacity probe on a saved mount and persists the health result.
    pub async fn check_mount(&self, name: &str) -> ApiResult<MountHealthItem> {
        let mount = self
            .get(name)
            .ok_or_else(|| ApiError::not_found("no such mount"))?;
        let secrets = collect_secret_values(&mount.cfg.options);
        let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let t0 = Instant::now();
        let probe = tokio::time::timeout(PROBE_TIMEOUT, mount.driver.list("")).await;
        let latency_ms = t0.elapsed().as_millis() as u64;
        let checked_at = now();

        let (status, error, space) = match probe {
            Ok(Ok(_)) => {
                let sp = tokio::time::timeout(SPACE_TIMEOUT, mount.driver.space())
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .flatten()
                    .map(MountSpace::from);
                ("ok".to_string(), None, sp)
            }
            Ok(Err(e)) => {
                let redacted = redact_secrets(&e.to_string(), &secret_refs);
                ("error".to_string(), Some(redacted), None)
            }
            Err(_) => (
                "error".to_string(),
                Some("连接超时（15s）".to_string()),
                None,
            ),
        };

        let health = MountHealth {
            status: status.clone(),
            error: error.clone(),
            checked_at: Some(checked_at),
            latency_ms: Some(latency_ms),
            space,
        };
        self.health
            .write()
            .unwrap()
            .insert(name.to_string(), health);
        let _ = sqlx::query(
            "UPDATE mounts SET health_status = ?, health_error = ?, health_checked_at = ? WHERE name = ?",
        )
        .bind(&status)
        .bind(&error)
        .bind(checked_at)
        .bind(name)
        .execute(&self.db)
        .await;

        Ok(MountHealthItem {
            name: mount.cfg.name.clone(),
            kind: mount.cfg.kind.clone(),
            enabled: mount.cfg.enabled,
            health_status: status,
            health_error: error,
            health_checked_at: Some(checked_at),
            latency_ms: Some(latency_ms),
            space,
        })
    }

    /// Probes all enabled mounts sequentially to avoid bursting remote cloud APIs.
    pub async fn check_all_enabled(&self) {
        let names: Vec<String> = self
            .mounts()
            .into_iter()
            .filter(|m| m.cfg.enabled)
            .map(|m| m.cfg.name.clone())
            .collect();
        for name in names {
            if let Err(e) = self.check_mount(&name).await {
                tracing::debug!(mount = %name, error = %e.1, "periodic mount health check skipped");
            }
        }
    }

    /// Resolves `/mount/rel/path` to a mount + driver-relative path.
    pub fn resolve(&self, vpath: &str) -> ApiResult<Resolved> {
        let p = norm(vpath)?;
        if p.is_empty() {
            return Ok(Resolved::Root);
        }
        let (name, rel) = p.split_once('/').unwrap_or((&p, ""));
        let mount = self
            .get(name)
            .ok_or_else(|| ApiError::not_found(format!("no such mount: {name}")))?;
        if !mount.cfg.enabled {
            return Err(ApiError::forbidden(format!("mount '{name}' is disabled")));
        }
        Ok(Resolved::InMount {
            mount,
            rel: rel.to_string(),
        })
    }

    /// Resolves and requires a path inside a mount (optionally writable, optionally non-root).
    pub fn resolve_in(&self, vpath: &str, write: bool) -> ApiResult<(Arc<Mount>, String)> {
        match self.resolve(vpath)? {
            Resolved::Root => Err(ApiError::bad("operation not allowed on virtual root")),
            Resolved::InMount { mount, rel } => {
                if write && mount.cfg.read_only {
                    return Err(ApiError::forbidden(format!(
                        "mount '{}' is read-only",
                        mount.cfg.name
                    )));
                }
                if write && rel.is_empty() {
                    return Err(ApiError::bad("operation not allowed on mount root"));
                }
                Ok((mount, rel))
            }
        }
    }

    /// Cached directory listing.
    pub async fn list(
        &self,
        mount: &Mount,
        rel: &str,
        refresh: bool,
    ) -> ApiResult<Arc<Vec<Entry>>> {
        let key = (mount.cfg.name.clone(), rel.to_string());
        if !refresh {
            if let Some((t, v)) = self.cache.lock().unwrap().get(&key) {
                if t.elapsed() < self.ttl {
                    return Ok(v.clone());
                }
            }
        }
        let v = Arc::new(mount.driver.list(rel).await?);
        self.cache
            .lock()
            .unwrap()
            .insert(key, (Instant::now(), v.clone()));
        Ok(v)
    }

    pub fn invalidate(&self, mount: &str) {
        self.cache.lock().unwrap().retain(|(m, _), _| m != mount);
    }
}
