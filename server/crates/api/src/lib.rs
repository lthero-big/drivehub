pub mod admin_api;
pub mod audit;
pub mod audit_api;
pub mod auth;
pub mod auth_api;
pub mod dav;
pub mod error;
pub mod film;
pub mod fs_api;
pub mod gallery;
pub mod geoip;
pub mod mount_auth_api;
pub mod mount_covers;
pub mod mount_guard;
pub mod oauth_api;
pub mod preview;
pub mod roles_api;
pub mod search_api;
pub mod settings;
pub mod share_api;
pub mod stats_api;
pub mod tags_api;
pub mod tasks;
pub mod transfer_api;
pub mod update;
pub mod update_api;
pub mod vfs;
pub mod video_cover;

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, delete, get, post, put},
    Json, Router,
};
use drivehub_core::version::{negotiate, ClientKind, Compat, VersionInfo};
use drivehub_search::{Embedder, NoopEmbedder, SearchIndex};
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use sqlx::SqlitePool;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tower_http::compression::{CompressionLayer, Predicate};
use tower_http::services::{ServeDir, ServeFile};
use utoipa::{OpenApi, ToSchema};

pub const HDR_CLIENT: &str = "x-drivehub-client"; // "app/0.1.0" or "web/0.1.0"
pub const HDR_API: &str = "x-drivehub-api"; // client's API major

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    /// Application-layer AES-256-GCM master key for SQLite-stored credentials.
    pub crypto: Arc<drivehub_core::crypto::MasterKey>,
    pub vfs: Arc<vfs::Vfs>,
    pub tasks: Arc<tasks::Tasks>,
    pub search: Arc<SearchIndex>,
    pub embedder: Arc<dyn Embedder>,
    pub index_lock: Arc<tokio::sync::Mutex<()>>,
    pub auth: Arc<auth::Auth>,
    /// Staging area for resumable upload sessions (`<data_dir>/uploads`).
    pub upload_dir: PathBuf,
    /// Ordered hash-chained audit writer + alert engine (DEPTAI-475).
    pub audit_log: Arc<audit::AuditLog>,
    /// Share PIN brute-force protection (DEPTAI-474).
    pub share_guard: Arc<share_api::ShareGuard>,
    /// Directory of the built web bundle (for version.json / web_build).
    pub web_dir: Option<PathBuf>,
    /// Persistent data directory (None = in-memory test instance).
    pub data_dir: Option<PathBuf>,
    /// Auto-update engine (DEPTAI-484).
    pub updater: Arc<update::Updater>,
    /// Public gallery thumbnail / EXIF / warmup engine (RHEA-325).
    pub gallery: Arc<gallery::GalleryEngine>,
    /// Server-side video cover thumbnail cache + ffmpeg extractor (RHEA-832).
    pub video_covers: Arc<video_cover::VideoCoverEngine>,
    /// Ephemeral state for 115 QR login and OneDrive OAuth2 authorization (RHEA-777).
    pub mount_auth: Arc<mount_auth_api::MountAuthState>,
    /// Server-side Office-to-PDF preview converter & cache (RHEA-830).
    pub preview: Arc<preview::PreviewEngine>,
    /// One-click short-film renderer, templates, and single-render queue (RHEA-986).
    pub films: Arc<film::FilmEngine>,
}

impl AppState {
    /// Loads mounts, opens the search index (`<data_dir>/index`, or in-RAM when None)
    /// and starts the background task worker (resuming interrupted tasks).
    pub async fn new(db: SqlitePool, data_dir: Option<&std::path::Path>) -> anyhow::Result<Self> {
        let ttl = std::env::var("DRIVEHUB_LIST_TTL_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);
        let crypto = Arc::new(drivehub_core::crypto::MasterKey::load(data_dir)?);
        let vfs = Arc::new(
            vfs::Vfs::load(
                db.clone(),
                std::time::Duration::from_secs(ttl),
                crypto.clone(),
            )
            .await?,
        );
        let search = Arc::new(SearchIndex::open(
            data_dir.map(|d| d.join("index")).as_deref(),
        )?);
        let auth = Arc::new(auth::Auth::load(&db).await?);
        auth.oauth.load_db(&db, &crypto).await?;
        geoip::init(data_dir);
        let upload_dir = data_dir.map(|d| d.join("uploads")).unwrap_or_else(|| {
            std::env::temp_dir().join(format!(
                "drivehub-uploads-{}-{:x}",
                std::process::id(),
                rand::random::<u32>()
            ))
        });
        let audit_log = audit::AuditLog::start(db.clone(), auth.clone()).await?;
        let updater =
            update::Updater::new(db.clone(), data_dir, audit_log.clone(), auth.clone()).await;
        let gallery = Arc::new(gallery::GalleryEngine::new(data_dir));
        let video_covers = Arc::new(video_cover::VideoCoverEngine::new(data_dir));
        let mount_auth = Arc::new(mount_auth_api::MountAuthState::new());
        let preview = Arc::new(preview::PreviewEngine::from_env(data_dir));
        let films = film::FilmEngine::new(data_dir);
        let st = Self {
            updater,
            gallery,
            video_covers,
            mount_auth,
            preview,
            films,
            data_dir: data_dir.map(|d| d.to_path_buf()),
            audit_log,
            share_guard: Arc::new(share_api::ShareGuard::from_env()),
            web_dir: None,
            auth,
            upload_dir,
            tasks: tasks::Tasks::new(db.clone()),
            db,
            crypto,
            vfs: vfs.clone(),
            search,
            embedder: Arc::new(NoopEmbedder),
            index_lock: Arc::new(tokio::sync::Mutex::new(())),
        };
        let st2 = st.clone();
        let resumed = st
            .tasks
            .start(
                vfs,
                Arc::new(move |m: String| {
                    st2.after_change(&m);
                }),
            )
            .await?;
        if resumed > 0 {
            tracing::info!(resumed, "resumed interrupted tasks");
        }
        let recovered_films = st.films.start(st.clone()).await?;
        if recovered_films > 0 {
            tracing::info!(recovered_films, "recovered interrupted film render jobs");
        }
        st.sweep_uploads();
        if data_dir.is_some() {
            let health_interval = std::env::var("DRIVEHUB_HEALTH_INTERVAL_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(300);
            if health_interval > 0 {
                let vfs_health = st.vfs.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    loop {
                        vfs_health.check_all_enabled().await;
                        tokio::time::sleep(Duration::from_secs(health_interval)).await;
                    }
                });
            }
            let st3 = st.clone();
            tokio::spawn(async move {
                loop {
                    share_api::sweep_rooms(&st3).await;
                    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
                }
            });
            let db = st.db.clone();
            tokio::spawn(async move {
                loop {
                    let days = audit::retention_days(&db).await;
                    if days > 0 {
                        match audit::purge(&db, days).await {
                            Ok((n, a)) if n > 0 => {
                                tracing::info!(deleted = n, anchor = a, "audit retention purge")
                            }
                            Err(e) => tracing::warn!(error = %e, "audit retention purge failed"),
                            _ => {}
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
                }
            });
        }
        Ok(st)
    }

    /// Invalidates the listing & gallery manifest caches and re-indexes the mount in the
    /// background only when `auto_index` is enabled on the mount.
    pub fn after_change(&self, mount: &str) {
        self.vfs.invalidate(mount);
        self.gallery.invalidate_manifest_for_mount(mount);
        if self
            .vfs
            .get(mount)
            .is_some_and(|m| m.cfg.enabled && m.cfg.should_auto_index())
        {
            self.reindex_later(mount);
        }
    }

    pub fn reindex_later(&self, mount: &str) {
        let (st, m) = (self.clone(), mount.to_string());
        tokio::spawn(async move {
            if let Err(e) = search_api::index_mount(&st, &m).await {
                tracing::warn!(mount = %m, error = %e.message, "reindex failed");
            }
        });
    }

    /// Rejects writes that would exceed the user's quota (507).
    pub async fn check_quota(&self, p: &auth::Principal, add: u64) -> error::ApiResult<()> {
        let Some(uid) = p.uid() else { return Ok(()) };
        let row: Option<(Option<i64>, i64)> =
            sqlx::query_as("SELECT quota_bytes, used_bytes FROM users WHERE id = ?")
                .bind(uid)
                .fetch_optional(&self.db)
                .await?;
        if let Some((Some(q), used)) = row {
            if used + add as i64 > q || (add == 0 && used >= q) {
                return Err(error::ApiError(
                    StatusCode::INSUFFICIENT_STORAGE,
                    format!("quota exceeded ({used}/{q} bytes)"),
                ));
            }
        }
        Ok(())
    }

    /// Tracks bytes written by a user (uploads add, deletes subtract).
    pub async fn add_usage(&self, p: &auth::Principal, delta: i64) {
        if let Some(uid) = p.uid() {
            let _ =
                sqlx::query("UPDATE users SET used_bytes = MAX(0, used_bytes + ?) WHERE id = ?")
                    .bind(delta)
                    .bind(uid)
                    .execute(&self.db)
                    .await;
        }
    }

    /// Cheap incremental index update for a single uploaded file.
    pub async fn index_upsert(&self, mount: &str, e: &drivehub_storage::Entry) {
        let d = search_api::to_doc(mount, e);
        let _ = search_api::upsert_rows(&self.db, std::slice::from_ref(&d)).await;
        let s = self.search.clone();
        let _ = tokio::task::spawn_blocking(move || s.upsert(&[d])).await;
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "DriveHub API",
        description = "DriveHub multi-cloud-drive manager"
    ),
    paths(
        version,
        health,
        fs_api::list,
        fs_api::stat,
        fs_api::download,
        preview::preview_pdf,
        video_cover::get_cover,
        fs_api::upload,
        fs_api::mkdir,
        fs_api::rename,
        fs_api::copy,
        fs_api::move_,
        fs_api::delete,
        transfer_api::create,
        transfer_api::get_session,
        transfer_api::put_chunk,
        transfer_api::complete,
        transfer_api::cancel,
        transfer_api::zip,
        fs_api::mounts,
        fs_api::add_mount,
        fs_api::remove_mount,
        fs_api::test_mount,
        fs_api::mounts_health,
        fs_api::check_mount,
        mount_auth_api::p115_qr_start,
        mount_auth_api::p115_qr_poll,
        mount_auth_api::onedrive_oauth_config,
        mount_auth_api::onedrive_oauth_start,
        mount_auth_api::onedrive_oauth_callback,
        mount_covers::search_mount_covers,
        mount_covers::cache_mount_cover,
        mount_covers::upload_mount_cover,
        mount_covers::serve_mount_cover,
        fs_api::tasks,
        fs_api::task,
        search_api::search,
        search_api::reindex,
        auth_api::status,
        auth_api::init,
        auth_api::register,
        auth_api::login,
        auth_api::login_totp,
        auth_api::refresh,
        auth_api::logout,
        auth_api::me,
        auth_api::change_password,
        auth_api::forgot_password,
        auth_api::reset_password,
        auth_api::verify_email,
        auth_api::resend_verification,
        auth_api::sessions,
        auth_api::revoke_session,
        auth_api::totp_setup,
        auth_api::totp_enable,
        auth_api::totp_disable,
        auth_api::totp_recovery_regenerate,
        auth_api::list_tokens,
        auth_api::create_token,
        auth_api::delete_token,
        auth_api::list_app_passwords,
        auth_api::create_app_password,
        auth_api::delete_app_password,
        oauth_api::identities,
        oauth_api::unlink_identity,
        oauth_api::oauth_link_ticket,
        oauth_api::oauth_start,
        oauth_api::oauth_callback,
        oauth_api::oauth_exchange,
        oauth_api::admin_list,
        oauth_api::admin_save,
        oauth_api::admin_clear,
        oauth_api::admin_check,
        admin_api::get_settings,
        admin_api::put_settings,
        admin_api::list_users,
        admin_api::add_user,
        admin_api::patch_user,
        admin_api::delete_user,
        admin_api::user_sessions,
        admin_api::force_logout,
        admin_api::list_groups,
        admin_api::add_group,
        admin_api::delete_group,
        roles_api::list_roles,
        roles_api::add_role,
        roles_api::patch_role,
        roles_api::delete_role,
        roles_api::patch_group,
        audit_api::list,
        audit_api::export,
        audit_api::verify,
        audit_api::get_policy,
        audit_api::put_policy,
        audit_api::purge,
        audit_api::dashboard,
        audit_api::list_alerts,
        audit_api::add_alert,
        audit_api::put_alert,
        audit_api::delete_alert,
        audit_api::test_alert,
        audit_api::alert_events,
        share_api::create,
        share_api::list,
        share_api::get_one,
        share_api::patch,
        share_api::revoke,
        share_api::delete,
        share_api::open,
        share_api::claim,
        share_api::captcha,
        share_api::visit_list,
        share_api::visit_download,
        share_api::visit_zip,
        share_api::visit_direct,
        share_api::visit_upload,
        stats_api::access,
        stats_api::ips,
        tags_api::list,
        tags_api::create,
        tags_api::patch,
        tags_api::delete,
        tags_api::assign,
        tags_api::of,
        tags_api::files,
        admin_api::list_rules,
        admin_api::catalog,
        admin_api::add_rule,
        admin_api::delete_rule,
        admin_api::list_gates,
        admin_api::put_gate,
        admin_api::effective,
        update_api::status,
        update_api::check,
        update_api::apply,
        update_api::put_settings,
        update_api::android_latest,
        update_api::android_download,
        gallery::api::public_list,
        gallery::api::public_get,
        gallery::api::public_unlock,
        gallery::api::public_thumb,
        gallery::api::public_play,
        gallery::api::public_original,
        gallery::api::public_search,
        gallery::api::public_similar,
        gallery::api::admin_list,
        gallery::api::admin_create,
        gallery::api::admin_get,
        gallery::api::admin_patch,
        gallery::api::admin_delete,
        gallery::api::admin_warmup_start,
        gallery::api::admin_warmup_status,
        gallery::api::admin_patch_photo_meta,
        gallery::api::admin_ai_get_settings,
        gallery::api::admin_ai_put_settings,
        gallery::api::admin_ai_models,
        gallery::api::admin_ai_test,
        gallery::api::admin_ai_usage,
        gallery::api::admin_ai_logs,
        gallery::api::admin_ai_logs_retry,
        gallery::api::admin_ai_estimate,
        gallery::api::admin_ai_caption,
        gallery::api::admin_ai_caption_batch,
        gallery::api::admin_ai_embed_batch,
        gallery::api::admin_ai_jobs,
        film::api::get_film_ai_config,
        film::api::list_film_months,
        film::api::start_film_dir_index,
        film::api::stream_film_thumb,
        film::api::list_templates,
        film::api::save_template,
        film::api::update_template,
        film::api::delete_template,
        film::api::design_template,
        film::api::validate_template_endpoint,
        film::api::list_music,
        film::api::stream_music_audio,
        film::api::estimate_compose_music,
        film::api::compose_music,
        film::api::list_films,
        film::api::create_film,
        film::api::get_film,
        film::api::stream_film_video,
        film::api::stream_film_cover,
        film::api::cancel_film,
        film::api::rerender_film,
        film::api::save_film_to_drive,
        film::api::retry_film,
        film::api::delete_film
    ),
    components(schemas(
        VersionInfo,
        Health,
        Compat,
        error::ErrorBody,
        fs_api::FsItem,
        transfer_api::NewUpload,
        transfer_api::UploadSession,
        fs_api::ListResp,
        fs_api::PathBody,
        fs_api::OkResp,
        preview::PreviewPdfPrepareResp,
        fs_api::RenameBody,
        fs_api::SrcDst,
        fs_api::MountTestReq,
        fs_api::MountTestResp,
        mount_auth_api::P115QrStartReq,
        mount_auth_api::P115QrStartResp,
        mount_auth_api::P115QrPollResp,
        mount_auth_api::OneDriveOAuthConfigResp,
        mount_auth_api::OneDriveOAuthStartReq,
        mount_auth_api::OneDriveOAuthStartResp,
        mount_covers::CoverSearchItem,
        mount_covers::CoverSearchResp,
        mount_covers::CoverCacheReq,
        mount_covers::StoredCoverResp,
        vfs::MountConfig,
        vfs::MountSpace,
        vfs::MountHealthItem,
        tasks::TaskInfo,
        search_api::SearchResp,
        search_api::SearchHitDto,
        search_api::ReindexResp,
        settings::Settings,
        settings::SettingsPatch,
        auth_api::TokenPair,
        auth_api::AuthStatus,
        auth_api::InitBody,
        auth_api::RegisterBody,
        auth_api::LoginBody,
        auth_api::TicketBody,
        auth_api::RefreshBody,
        auth_api::ChangePwBody,
        auth_api::ForgotBody,
        auth_api::ResetBody,
        auth_api::TokenBody,
        auth_api::CodeBody,
        auth_api::TotpVerifyBody,
        auth_api::RecoveryCodesResp,
        auth_api::NewTokenBody,
        auth_api::NameBody,
        oauth_api::OAuthErrorBody,
        oauth_api::OAuthCheckResult,
        oauth_api::OAuthProviderConfig,
        oauth_api::OAuthProvidersResp,
        oauth_api::OAuthProviderBody,
        oauth_api::LinkTicketResp,
        oauth_api::OAuthExchangeBody,
        oauth_api::OAuthExchangeResp,
        oauth_api::LinkedIdentity,
        admin_api::NewUserBody,
        admin_api::PatchUserBody,
        admin_api::GroupBody,
        roles_api::RoleBody,
        roles_api::PatchGroupBody,
        admin_api::RuleBody,
        admin_api::GateBody,
        audit_api::PolicyBody,
        audit_api::AlertBody,
        share_api::NewShare,
        share_api::ClaimBody,
        share_api::Captcha,
        tags_api::TagBody,
        tags_api::AssignBody,
        update_api::UpdateOverview,
        update_api::ApplyBody,
        update_api::ClientPackage,
        update::UpdateSettings,
        update::UpdateStatus,
        update::LastCheck,
        update::Effective,
        update::manifest::Manifest,
        update::manifest::Artifact,
        gallery::types::PublicGallerySummary,
        gallery::types::PublicGalleryDetail,
        gallery::types::PublicPhotoItem,
        gallery::types::PublicExif,
        gallery::types::SearchCapabilities,
        gallery::types::UnlockNeeded,
        gallery::types::UnlockBody,
        gallery::types::UnlockResp,
        gallery::types::AdminGallery,
        gallery::types::CreateGalleryBody,
        gallery::types::PatchGalleryBody,
        gallery::types::PatchPhotoMetaBody,
        gallery::types::WarmupStatus,
        gallery::types::AiProviderConfigView,
        gallery::types::AiProviderPatch,
        gallery::types::AiBudgetConfig,
        gallery::types::AiBudgetPatch,
        gallery::types::AiModelPriceOverride,
        gallery::types::AiModelPriceEntry,
        gallery::types::AiFilmConfig,
        gallery::types::AiFilmPatch,
        gallery::types::AiSettingsView,
        gallery::types::AiSettingsPatch,
        gallery::types::AiModelsReq,
        gallery::types::AiModelItem,
        gallery::types::AiModelsResp,
        gallery::types::AiBudgetStatus,
        gallery::types::AiUsageSummary,
        gallery::types::AiUsageDailyPoint,
        gallery::types::AiUsageByModel,
        gallery::types::AiUsageByGallery,
        gallery::types::AiUsageResp,
        gallery::types::AiUsageLogItem,
        gallery::types::AiLogsResp,
        gallery::types::AiRetryLogsReq,
        gallery::types::AiRetryLogItemResult,
        gallery::types::AiRetryLogsResp,
        gallery::types::AiEstimateResp,
        gallery::types::AiVisionTestResult,
        gallery::types::AiEmbedTestResult,
        gallery::types::AiTestResp,
        gallery::types::AiCaptionBody,
        gallery::types::AiCaptionBatchBody,
        gallery::types::AiEmbedBatchBody,
        gallery::types::AiConfiguredFlags,
        gallery::types::AiJobStatus,
        gallery::types::GalleryAiJobsResp,
        gallery::types::GallerySearchHit,
        gallery::types::GallerySearchResp,
        gallery::types::GallerySimilarHit,
        gallery::types::GallerySimilarResp
    ))
)]
pub struct ApiDoc;

#[derive(Serialize, ToSchema)]
pub struct Health {
    pub status: &'static str,
    pub db: bool,
}

/// Server / API versions and minimum client versions for negotiation.
#[utoipa::path(get, path = "/api/version", responses((status = 200, body = VersionInfo)))]
pub async fn version(State(st): State<AppState>) -> Json<VersionInfo> {
    Json(st.updater.version_info())
}

/// Liveness plus database check.
#[utoipa::path(get, path = "/api/v1/health", responses((status = 200, body = Health)))]
pub async fn health(State(st): State<AppState>) -> Response {
    let db = sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&st.db)
        .await
        .is_ok();
    // Rollback drills: a build stamped DRIVEHUB_BUILD_FAULT=unhealthy reports itself down.
    if drivehub_core::version::fault().as_deref() == Some("unhealthy") {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(Health {
                status: "fault",
                db,
            }),
        )
            .into_response();
    }
    Json(Health { status: "ok", db }).into_response()
}

async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

/// Rejects incompatible clients on /api/v1/* with 426 and a machine-readable Compat body.
/// Requests without the header pass (curl, WebDAV, third-party API users).
async fn version_gate(headers: HeaderMap, req: Request, next: Next) -> Response {
    let client = headers.get(HDR_CLIENT).and_then(|v| v.to_str().ok());
    if let Some((kind, ver)) = client.and_then(|c| c.split_once('/')) {
        let kind = match kind {
            "app" => Some(ClientKind::App),
            "web" => Some(ClientKind::Web),
            _ => None,
        };
        if let Some(kind) = kind {
            let api = headers
                .get(HDR_API)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok());
            match negotiate(kind, ver, api) {
                Compat::Ok => {}
                c @ Compat::Invalid { .. } => {
                    return (StatusCode::BAD_REQUEST, Json(c)).into_response()
                }
                c => return (StatusCode::UPGRADE_REQUIRED, Json(c)).into_response(),
            }
        }
    }
    next.run(req).await
}

pub fn router(mut state: AppState, web_dir: Option<PathBuf>) -> Router {
    state.web_dir = web_dir.clone();
    state.updater.set_web_dir(web_dir.clone());
    let v1 = Router::new()
        .route("/health", get(health))
        .layer(middleware::from_fn(version_gate));
    // M1 resource API. Same version gate as /api/v1 (header-less clients pass).
    let m1 = Router::new()
        .route("/fs/list", get(fs_api::list))
        .route("/fs/stat", get(fs_api::stat))
        .route("/fs/download", get(fs_api::download))
        .route("/fs/preview/pdf", get(preview::preview_pdf))
        .route("/fs/cover", get(video_cover::get_cover))
        .route("/fs/upload", put(fs_api::upload).post(fs_api::upload))
        .route("/fs/mkdir", post(fs_api::mkdir))
        .route("/fs/rename", post(fs_api::rename))
        .route("/fs/copy", post(fs_api::copy))
        .route("/fs/move", post(fs_api::move_))
        .route("/fs/delete", post(fs_api::delete))
        .route("/fs/uploads", post(transfer_api::create))
        .route(
            "/fs/uploads/{id}",
            get(transfer_api::get_session)
                .put(transfer_api::put_chunk)
                .delete(transfer_api::cancel),
        )
        .route("/fs/uploads/{id}/complete", post(transfer_api::complete))
        .route("/fs/zip", get(transfer_api::zip))
        .route("/mounts", get(fs_api::mounts).post(fs_api::add_mount))
        .route("/mounts/test", post(fs_api::test_mount))
        .route("/mounts/health", get(fs_api::mounts_health))
        .route("/mounts/p115/qr/start", post(mount_auth_api::p115_qr_start))
        .route("/mounts/p115/qr/poll", get(mount_auth_api::p115_qr_poll))
        .route(
            "/mounts/onedrive/oauth/config",
            get(mount_auth_api::onedrive_oauth_config),
        )
        .route(
            "/mounts/onedrive/oauth/start",
            post(mount_auth_api::onedrive_oauth_start),
        )
        .route(
            "/mounts/onedrive/callback",
            get(mount_auth_api::onedrive_oauth_callback),
        )
        .route(
            "/mounts/covers/search",
            get(mount_covers::search_mount_covers),
        )
        .route(
            "/mounts/covers/cache",
            post(mount_covers::cache_mount_cover),
        )
        .route(
            "/mounts/covers/upload",
            post(mount_covers::upload_mount_cover),
        )
        .route("/mounts/{name}", delete(fs_api::remove_mount))
        .route("/mounts/{name}/check", post(fs_api::check_mount))
        .route("/tasks", get(fs_api::tasks))
        .route("/tasks/{id}", get(fs_api::task))
        .route("/search", get(search_api::search))
        .route("/search/reindex", post(search_api::reindex))
        // M2 auth / admin / ACL
        .route("/auth/status", get(auth_api::status))
        .route("/auth/init", post(auth_api::init))
        .route("/auth/register", post(auth_api::register))
        .route("/auth/login", post(auth_api::login))
        .route("/auth/login/totp", post(auth_api::login_totp))
        .route("/auth/refresh", post(auth_api::refresh))
        .route("/auth/logout", post(auth_api::logout))
        .route("/auth/me", get(auth_api::me))
        .route("/auth/password/change", post(auth_api::change_password))
        .route("/auth/password/forgot", post(auth_api::forgot_password))
        .route("/auth/password/reset", post(auth_api::reset_password))
        .route("/auth/email/verify", post(auth_api::verify_email))
        .route("/auth/email/resend", post(auth_api::resend_verification))
        .route("/auth/sessions", get(auth_api::sessions))
        .route("/auth/sessions/{id}", delete(auth_api::revoke_session))
        .route("/auth/totp/setup", post(auth_api::totp_setup))
        .route("/auth/totp/enable", post(auth_api::totp_enable))
        .route("/auth/totp/disable", post(auth_api::totp_disable))
        .route(
            "/auth/totp/recovery-codes/regenerate",
            post(auth_api::totp_recovery_regenerate),
        )
        .route(
            "/auth/tokens",
            get(auth_api::list_tokens).post(auth_api::create_token),
        )
        .route("/auth/tokens/{id}", delete(auth_api::delete_token))
        .route(
            "/auth/app-passwords",
            get(auth_api::list_app_passwords).post(auth_api::create_app_password),
        )
        .route(
            "/auth/app-passwords/{id}",
            delete(auth_api::delete_app_password),
        )
        .route("/auth/identities", get(oauth_api::identities))
        .route(
            "/auth/identities/{provider}",
            delete(oauth_api::unlink_identity),
        )
        .route("/auth/oauth/exchange", post(oauth_api::oauth_exchange))
        .route(
            "/auth/oauth/{provider}/link-ticket",
            post(oauth_api::oauth_link_ticket),
        )
        .route("/auth/oauth/{provider}/start", get(oauth_api::oauth_start))
        .route(
            "/auth/oauth/{provider}/callback",
            get(oauth_api::oauth_callback),
        )
        .route("/admin/oauth/providers", get(oauth_api::admin_list))
        .route(
            "/admin/oauth/providers/{provider}",
            axum::routing::put(oauth_api::admin_save).delete(oauth_api::admin_clear),
        )
        .route(
            "/admin/oauth/providers/{provider}/check",
            post(oauth_api::admin_check),
        )
        .route(
            "/admin/settings",
            get(admin_api::get_settings).put(admin_api::put_settings),
        )
        .route(
            "/admin/users",
            get(admin_api::list_users).post(admin_api::add_user),
        )
        .route(
            "/admin/users/{id}",
            axum::routing::patch(admin_api::patch_user).delete(admin_api::delete_user),
        )
        .route("/admin/users/{id}/sessions", get(admin_api::user_sessions))
        .route("/admin/users/{id}/logout", post(admin_api::force_logout))
        .route(
            "/admin/groups",
            get(admin_api::list_groups).post(admin_api::add_group),
        )
        .route(
            "/admin/groups/{id}",
            delete(admin_api::delete_group).patch(roles_api::patch_group),
        )
        .route(
            "/admin/roles",
            get(roles_api::list_roles).post(roles_api::add_role),
        )
        .route(
            "/admin/roles/{id}",
            delete(roles_api::delete_role).patch(roles_api::patch_role),
        )
        .route("/admin/audit", get(audit_api::list))
        .route("/admin/audit/export", get(audit_api::export))
        .route("/admin/audit/verify", get(audit_api::verify))
        .route(
            "/admin/audit/policy",
            get(audit_api::get_policy).put(audit_api::put_policy),
        )
        .route("/admin/audit/purge", post(audit_api::purge))
        .route("/admin/audit/dashboard", get(audit_api::dashboard))
        .route(
            "/admin/alerts",
            get(audit_api::list_alerts).post(audit_api::add_alert),
        )
        .route("/admin/alerts/events", get(audit_api::alert_events))
        .route(
            "/admin/alerts/{id}",
            put(audit_api::put_alert).delete(audit_api::delete_alert),
        )
        .route("/admin/alerts/{id}/test", post(audit_api::test_alert))
        // M3 shares (DEPTAI-474)
        .route("/shares", get(share_api::list).post(share_api::create))
        .route(
            "/shares/{id}",
            get(share_api::get_one)
                .patch(share_api::patch)
                .delete(share_api::delete),
        )
        .route("/shares/{id}/revoke", post(share_api::revoke))
        // DEPTAI-485 r4: access statistics + tags
        .route("/stats/access", get(stats_api::access))
        .route("/stats/ips", get(stats_api::ips))
        .route("/tags", get(tags_api::list).post(tags_api::create))
        .route("/tags/assign", post(tags_api::assign))
        .route("/tags/of", get(tags_api::of))
        .route("/tags/files", get(tags_api::files))
        .route(
            "/tags/{id}",
            axum::routing::patch(tags_api::patch).delete(tags_api::delete),
        )
        .route("/s/captcha", get(share_api::captcha))
        .route("/s/claim", post(share_api::claim))
        .route("/s/{code}", get(share_api::open))
        .route("/s/{code}/list", get(share_api::visit_list))
        .route("/s/{code}/download", get(share_api::visit_download))
        .route("/s/{code}/zip", get(share_api::visit_zip))
        .route("/s/{code}/direct", get(share_api::visit_direct))
        .route(
            "/s/{code}/upload",
            put(share_api::visit_upload).post(share_api::visit_upload),
        )
        .route(
            "/acl/rules",
            get(admin_api::list_rules).post(admin_api::add_rule),
        )
        .route("/acl/rules/{id}", delete(admin_api::delete_rule))
        .route(
            "/acl/gates",
            get(admin_api::list_gates).put(admin_api::put_gate),
        )
        .route("/acl/effective", get(admin_api::effective))
        .route("/acl/catalog", get(admin_api::catalog))
        .route("/admin/update/status", get(update_api::status))
        .route("/admin/update/check", post(update_api::check))
        .route("/admin/update/apply", post(update_api::apply))
        .route("/admin/update/settings", put(update_api::put_settings))
        // Admin AI model settings, live discovery, usage/budget & logs (RHEA-334 / RHEA-778)
        .route(
            "/admin/ai/settings",
            get(gallery::api::admin_ai_get_settings).put(gallery::api::admin_ai_put_settings),
        )
        .route("/admin/ai/models", post(gallery::api::admin_ai_models))
        .route("/admin/ai/test", post(gallery::api::admin_ai_test))
        .route("/admin/ai/usage", get(gallery::api::admin_ai_usage))
        .route("/admin/ai/logs", get(gallery::api::admin_ai_logs))
        .route(
            "/admin/ai/logs/retry",
            post(gallery::api::admin_ai_logs_retry),
        )
        // Public gallery admin & inline edit API (RHEA-325 / RHEA-334)
        .route(
            "/galleries",
            get(gallery::api::admin_list).post(gallery::api::admin_create),
        )
        .route(
            "/galleries/{id}",
            get(gallery::api::admin_get)
                .patch(gallery::api::admin_patch)
                .delete(gallery::api::admin_delete),
        )
        .route(
            "/galleries/{id}/warmup",
            get(gallery::api::admin_warmup_status).post(gallery::api::admin_warmup_start),
        )
        .route(
            "/galleries/{id}/photo-meta",
            axum::routing::patch(gallery::api::admin_patch_photo_meta),
        )
        .route(
            "/galleries/{id}/ai/estimate",
            get(gallery::api::admin_ai_estimate),
        )
        .route(
            "/galleries/{id}/ai/caption",
            post(gallery::api::admin_ai_caption),
        )
        .route(
            "/galleries/{id}/ai/caption-batch",
            post(gallery::api::admin_ai_caption_batch),
        )
        .route(
            "/galleries/{id}/ai/embed-batch",
            post(gallery::api::admin_ai_embed_batch),
        )
        .route("/galleries/{id}/ai/jobs", get(gallery::api::admin_ai_jobs))
        // One-click short-film engine (RHEA-986, RHEA-987, RHEA-988)
        .route("/films/ai/config", get(film::api::get_film_ai_config))
        .route("/films/months", get(film::api::list_film_months))
        .route("/films/months/index", post(film::api::start_film_dir_index))
        .route("/films/thumb", get(film::api::stream_film_thumb))
        .route(
            "/films/templates",
            get(film::api::list_templates).post(film::api::save_template),
        )
        .route("/films/templates/design", post(film::api::design_template))
        .route(
            "/films/templates/validate",
            post(film::api::validate_template_endpoint),
        )
        .route(
            "/films/templates/{id}",
            axum::routing::patch(film::api::update_template).delete(film::api::delete_template),
        )
        .route("/films/music", get(film::api::list_music))
        .route(
            "/films/music/compose/estimate",
            get(film::api::estimate_compose_music),
        )
        .route("/films/music/compose", post(film::api::compose_music))
        .route(
            "/films/music/{id}/audio",
            get(film::api::stream_music_audio),
        )
        .route(
            "/films",
            get(film::api::list_films).post(film::api::create_film),
        )
        .route(
            "/films/{id}",
            get(film::api::get_film).delete(film::api::delete_film),
        )
        .route("/films/{id}/video", get(film::api::stream_film_video))
        .route("/films/{id}/cover", get(film::api::stream_film_cover))
        .route("/films/{id}/cancel", post(film::api::cancel_film))
        .route("/films/{id}/rerender", post(film::api::rerender_film))
        .route("/films/{id}/save", post(film::api::save_film_to_drive))
        .route("/films/{id}/retry", post(film::api::retry_film))
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(state.clone(), auth::authn))
        .layer(middleware::from_fn(version_gate));
    // Android package discovery/download and anonymous public gallery endpoints keep the
    // same authn boundary (anonymous is allowed; optional bearer identifies admins for
    // inline editing) without version_gate so <img> / WebGL texture requests work cleanly.
    let client_pkg = Router::new()
        .route("/client/android/latest", get(update_api::android_latest))
        .route(
            "/client/android/download",
            get(update_api::android_download),
        )
        .route(
            "/mounts/covers/file/{filename}",
            get(mount_covers::serve_mount_cover),
        )
        .route("/g", get(gallery::api::public_list))
        .route("/g/{slug}", get(gallery::api::public_get))
        .route("/g/{slug}/unlock", post(gallery::api::public_unlock))
        .route("/g/{slug}/search", get(gallery::api::public_search))
        .route("/g/{slug}/similar", get(gallery::api::public_similar))
        .route("/g/{slug}/thumb/{*rel}", get(gallery::api::public_thumb))
        .route("/g/{slug}/play/{*rel}", get(gallery::api::public_play))
        .route(
            "/g/{slug}/original/{*rel}",
            get(gallery::api::public_original),
        )
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(state.clone(), auth::authn));
    // WebDAV (M2 / DEPTAI-473): same authn middleware, ACL enforced per operation.
    let dav = Router::new()
        .route("/dav", any(dav::serve))
        .route("/dav/", any(dav::serve))
        .route("/dav/{*rest}", any(dav::serve))
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn_with_state(state.clone(), auth::authn));
    // Public share entry points: short link + signed direct link (DEPTAI-474).
    let index = web_dir.as_ref().map(|d| d.join("index.html"));
    let public = Router::new()
        // Drop room link (DEPTAI-464r): same visitor flow as /s/<code>[-pin].
        .route(
            "/r/{code}",
            get(|axum::extract::Path(code): axum::extract::Path<String>| async move {
                axum::response::Redirect::temporary(&format!("/s/{code}"))
            }),
        )
        .route(
            "/s/{code}",
            get(
                move |State(st): State<AppState>,
                      axum::Extension(p): axum::Extension<auth::Principal>,
                      headers: HeaderMap,
                      axum::extract::Path(code): axum::extract::Path<String>,
                      axum::extract::Query(q): axum::extract::Query<share_api::OpenQuery>| {
                    let index = index.clone();
                    async move { share_api::short_link(st, p, headers, code, q, index).await }
                },
            ),
        )
        .route("/d/{token}/{name}", get(share_api::direct))
        .layer(middleware::from_fn_with_state(state.clone(), auth::authn));
    let mut app = Router::new()
        .route("/api/version", get(version))
        .route("/api/openapi.json", get(openapi_json))
        .nest("/api/v1", v1)
        .nest("/api", client_pkg.merge(m1))
        .merge(dav)
        .merge(public)
        .with_state(state);
    if let Some(dir) = web_dir {
        let index = dir.join("index.html");
        app = app.fallback_service(
            ServeDir::new(dir)
                .precompressed_br()
                .precompressed_gzip()
                .fallback(ServeFile::new(index)),
        );
        app = app.layer(middleware::from_fn(static_headers));
    }
    app.layer(middleware::from_fn(mark_range_no_compress))
        .layer(CompressionLayer::new().compress_when(ApiCompressionPredicate))
        .layer(middleware::map_response(server_version_header))
        .layer(
            tower_http::trace::TraceLayer::new_for_http().make_span_with(
                |req: &axum::http::Request<_>| {
                    let safe_uri = redact_sensitive_uri(req.uri());
                    tracing::debug_span!(
                        "request",
                        method = %req.method(),
                        uri = %safe_uri,
                        version = ?req.version(),
                    )
                },
            ),
        )
}

/// Redacts sensitive query parameters (`t`, `token`, `access_token`, `password`, `pin`, `code`, `secret`, `key`)
/// so visitor tokens passed via query string never leak into server tracing logs.
pub fn redact_sensitive_uri(uri: &axum::http::Uri) -> String {
    let path = uri.path();
    let Some(query) = uri.query() else {
        return path.to_string();
    };
    let redacted: Vec<String> = query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            let lower = k.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "t" | "token" | "access_token" | "password" | "pin" | "code" | "secret" | "key"
            ) {
                format!("{k}=[REDACTED]")
            } else if part.contains('=') {
                format!("{k}={v}")
            } else {
                k.to_string()
            }
        })
        .collect();
    if redacted.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", redacted.join("&"))
    }
}

#[derive(Clone, Copy, Debug)]
struct SkipCompression;

#[derive(Clone, Copy, Debug)]
struct ApiCompressionPredicate;

impl Predicate for ApiCompressionPredicate {
    fn should_compress<B>(&self, response: &axum::http::Response<B>) -> bool
    where
        B: axum::body::HttpBody,
    {
        use axum::http::header;
        if response.extensions().get::<SkipCompression>().is_some() {
            return false;
        }
        if response.status() == StatusCode::PARTIAL_CONTENT
            || response.headers().contains_key(header::CONTENT_RANGE)
            || response.headers().contains_key(header::CONTENT_ENCODING)
            || response.headers().contains_key("x-drivehub-transfer")
        {
            return false;
        }
        if let Some(len) = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
        {
            if len < 32 {
                return false;
            }
        } else if let Some(exact) = response.body().size_hint().exact() {
            if exact < 32 {
                return false;
            }
        }
        let Some(ct) = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
        else {
            return false;
        };
        let mime = ct.split(';').next().unwrap_or("").trim();
        if mime.eq_ignore_ascii_case("text/event-stream") {
            return false;
        }
        mime.eq_ignore_ascii_case("application/json")
            || mime.to_ascii_lowercase().ends_with("+json")
            || mime.eq_ignore_ascii_case("application/javascript")
            || mime.eq_ignore_ascii_case("application/x-javascript")
            || mime.eq_ignore_ascii_case("image/svg+xml")
            || mime.eq_ignore_ascii_case("application/xml")
            || mime
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("text/"))
    }
}

/// Marks responses to `Range` requests so `CompressionLayer` never compresses range streams
/// or drops `Content-Length`.
async fn mark_range_no_compress(req: Request, next: Next) -> Response {
    let has_range = req.headers().contains_key(axum::http::header::RANGE);
    let mut res = next.run(req).await;
    if has_range {
        res.extensions_mut().insert(SkipCompression);
    }
    res
}

/// Every response names the running server version so open web pages notice an upgrade.
async fn server_version_header(mut res: Response) -> Response {
    if let Ok(v) = axum::http::HeaderValue::from_str(drivehub_core::version::server_version()) {
        res.headers_mut().insert("x-drivehub-server-version", v);
    }
    res
}

/// Long-lived caching for hashed build assets, no-cache for the SPA shell, and baseline
/// security headers on every web response.
async fn static_headers(req: Request, next: Next) -> Response {
    use axum::http::{header, HeaderValue};
    let path = req.uri().path().to_string();
    let mut res = next.run(req).await;
    if path.starts_with("/api/") || path.starts_with("/dav") || path.starts_with("/d/") {
        return res;
    }
    let h = res.headers_mut();
    let cc = if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cc));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    res
}

pub async fn connect(url: &str) -> anyhow::Result<SqlitePool> {
    let mut opts = SqliteConnectOptions::from_str(url)?.busy_timeout(Duration::from_secs(10));
    if update::install::sqlite_file(url).is_some() {
        opts = opts
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal);
    }
    let pool = SqlitePool::connect_with(opts).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connect_file_db_enables_wal_and_supports_vacuum_into() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("drivehub.db");
        let url = format!("sqlite://{}?mode=rwc", db_path.display());

        let pool = connect(&url).await.unwrap();

        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

        let busy_timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(busy_timeout, 10_000);

        let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(synchronous, 1, "expected NORMAL (1) synchronous mode");

        // Write a row so the WAL file has live state, then verify VACUUM INTO snapshot compatibility.
        settings::set_meta(&pool, "wal_probe", "ok").await.unwrap();

        let backup_path = dir.path().join("backup.db");
        sqlx::query("VACUUM INTO ?")
            .bind(backup_path.display().to_string())
            .execute(&pool)
            .await
            .unwrap();
        assert!(backup_path.exists());

        let backup_url = format!("sqlite://{}?mode=ro", backup_path.display());
        let backup_pool = SqlitePool::connect(&backup_url).await.unwrap();
        assert_eq!(
            settings::get_meta(&backup_pool, "wal_probe")
                .await
                .unwrap()
                .as_deref(),
            Some("ok")
        );

        backup_pool.close().await;
        pool.close().await;
    }

    #[tokio::test]
    async fn connect_memory_db_keeps_memory_journal_and_busy_timeout() {
        let pool = connect("sqlite::memory:").await.unwrap();

        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(journal_mode.to_ascii_lowercase(), "memory");

        let busy_timeout: i64 = sqlx::query_scalar("PRAGMA busy_timeout")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(busy_timeout, 10_000);

        pool.close().await;
    }
}
