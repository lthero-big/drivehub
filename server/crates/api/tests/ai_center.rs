//! Offline integration tests for RHEA-778:
//! - Live upstream model discovery (`POST /api/admin/ai/models`) for Gemini, OpenAI-compatible,
//!   Anthropic, and Ollama with 5-minute caching, force refresh, error/timeout fallback & secret redaction.
//! - Token usage & USD cost accounting (`ai_usage_logs`), usage summary (`GET /api/admin/ai/usage`),
//!   logs & failed-item retry (`GET /api/admin/ai/logs`, `POST /api/admin/ai/logs/retry`),
//!   and pre-batch estimation (`GET /api/galleries/{id}/ai/estimate`).
//! - Daily/monthly budget hard-stop circuit breaker halting batch jobs immediately.
//! - Generic OpenAI-compatible (`/v1/embeddings`) & Ollama (`/api/embed`) embedding pipelines +
//!   `/api/g/{slug}/search` semantic hits + `stale_embedding_count` detection on model/dim switch.
use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use drivehub_api::auth::LogMailer;
use drivehub_api::{connect, router, AppState};
use http_body_util::BodyExt;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use serde_json::{json, Value};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;

struct Resp {
    status: StatusCode,
    body: Vec<u8>,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

struct Env {
    app: axum::Router,
    _st: AppState,
    _mount_dir: tempfile::TempDir,
    _data_dir: tempfile::TempDir,
    admin_tok: String,
    user_tok: String,
}

impl Env {
    async fn new() -> Self {
        let data_dir = tempfile::tempdir().unwrap();
        let db = connect("sqlite::memory:").await.unwrap();
        let st = AppState::new(db, Some(data_dir.path())).await.unwrap();
        st.auth.set_mailer(Arc::new(LogMailer::default()));
        let mount_dir = tempfile::tempdir().unwrap();
        let app = router(st.clone(), None);
        let mut env = Self {
            app,
            _st: st,
            _mount_dir: mount_dir,
            _data_dir: data_dir,
            admin_tok: String::new(),
            user_tok: String::new(),
        };

        let root = env._mount_dir.path().display().to_string();
        let r = env
            .call(
                "POST",
                "/api/mounts",
                None,
                Some(json!({"name": "local", "kind": "fs", "options": {"root": root}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());

        let r = env
            .call(
                "POST",
                "/api/auth/init",
                None,
                Some(json!({
                    "username": "admin",
                    "email": "admin@example.com",
                    "password": "admin-password-1"
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        env.admin_tok = r.json()["access_token"].as_str().unwrap().to_string();

        let r = env
            .call(
                "POST",
                "/api/admin/users",
                Some(&env.admin_tok),
                Some(json!({
                    "username": "viewer",
                    "email": "viewer@example.com",
                    "password": "viewer-password-1",
                    "role": "user"
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let r = env
            .call(
                "POST",
                "/api/auth/login",
                None,
                Some(json!({"login": "viewer", "password": "viewer-password-1"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        env.user_tok = r.json()["access_token"].as_str().unwrap().to_string();
        env
    }

    async fn raw(&self, req: Request<Body>) -> Resp {
        let res = self.app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        Resp { status, body }
    }

    async fn call(&self, method: &str, uri: &str, tok: Option<&str>, body: Option<Value>) -> Resp {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = tok {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        self.raw(
            b.body(
                body.map(|v| Body::from(v.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap(),
        )
        .await
    }

    async fn mkdir(&self, vpath: &str) {
        let r = self
            .call(
                "POST",
                "/api/fs/mkdir",
                Some(&self.admin_tok),
                Some(json!({"path": vpath})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "mkdir {vpath}: {}", r.text());
    }

    async fn upload(&self, vpath: &str, bytes: Vec<u8>) {
        let encoded: String = vpath
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let req = Request::put(format!("/api/fs/upload?path={encoded}"))
            .header(header::AUTHORIZATION, format!("Bearer {}", self.admin_tok))
            .body(Body::from(bytes))
            .unwrap();
        let r = self.raw(req).await;
        assert_eq!(r.status, StatusCode::OK, "upload {vpath}: {}", r.text());
    }
}

fn make_solid_jpeg(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = RgbImage::from_pixel(w, h, Rgb(rgb));
    let mut out = Vec::new();
    DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
        .unwrap();
    out
}

fn text_axis_vec(text: &str, dim: usize) -> Vec<f32> {
    let lower = text.to_lowercase();
    let axis = if lower.contains("sunset") || lower.contains("日落") || lower.contains("暖") {
        0
    } else if lower.contains("ocean") || lower.contains("海") || lower.contains("蓝") {
        1
    } else if lower.contains("forest") || lower.contains("森林") || lower.contains("绿") {
        2
    } else {
        0
    };
    let mut v = vec![0.01f32; dim];
    let p = axis * 10;
    v[p] = 6.0;
    v[p + 1] = 2.0;
    v
}

#[derive(Default)]
struct MockCenterState {
    gemini_models_hits: AtomicUsize,
    openai_models_hits: AtomicUsize,
    anthropic_models_hits: AtomicUsize,
    ollama_tags_hits: AtomicUsize,
    gemini_vision_hits: AtomicUsize,
    openai_vision_hits: AtomicUsize,
    openai_embed_hits: AtomicUsize,
    ollama_embed_hits: AtomicUsize,
    fail_vision: AtomicBool,
    fail_models_with_secret: AtomicBool,
    secret_leak_probe: String,
}

async fn mock_gemini_models(
    AxumState(st): AxumState<Arc<MockCenterState>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    st.gemini_models_hits.fetch_add(1, Ordering::SeqCst);
    let key = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if st.fail_models_with_secret.load(Ordering::SeqCst) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": format!("rejected key {}", key)}})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "models": [
                {
                    "name": "models/gemini-2.5-flash",
                    "displayName": "Gemini 2.5 Flash Live",
                    "inputTokenLimit": 1048576,
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-2.5-pro-live",
                    "displayName": "Gemini 2.5 Pro Live",
                    "inputTokenLimit": 2097152,
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-embedding-2",
                    "displayName": "Gemini Embedding 2",
                    "inputTokenLimit": 8192,
                    "supportedGenerationMethods": ["embedContent"]
                }
            ]
        })),
    )
}

async fn mock_openai_or_anthropic_models(
    AxumState(st): AxumState<Arc<MockCenterState>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    if headers.contains_key("x-api-key") {
        st.anthropic_models_hits.fetch_add(1, Ordering::SeqCst);
        return (
            StatusCode::OK,
            Json(json!({
                "data": [
                    { "id": "claude-sonnet-4-20250514", "display_name": "Claude Sonnet 4 Live" },
                    { "id": "claude-3-5-haiku-latest", "display_name": "Claude 3.5 Haiku Live" }
                ]
            })),
        );
    }
    st.openai_models_hits.fetch_add(1, Ordering::SeqCst);
    if st.fail_models_with_secret.load(Ordering::SeqCst) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("upstream failed for secret {}", st.secret_leak_probe)})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "data": [
                { "id": "gpt-4o-mini", "context_window": 128000 },
                { "id": "gpt-4.1-mini", "context_window": 1047576 },
                { "id": "text-embedding-3-small", "context_window": 8191 }
            ]
        })),
    )
}

async fn mock_ollama_tags(
    AxumState(st): AxumState<Arc<MockCenterState>>,
) -> (StatusCode, Json<Value>) {
    st.ollama_tags_hits.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        Json(json!({
            "models": [
                { "name": "qwen2.5vl:7b", "details": { "parameter_size": "7B" } },
                { "name": "nomic-embed-text", "details": { "parameter_size": "137M" } }
            ]
        })),
    )
}

async fn mock_gemini_vision(
    AxumState(st): AxumState<Arc<MockCenterState>>,
) -> (StatusCode, Json<Value>) {
    st.gemini_vision_hits.fetch_add(1, Ordering::SeqCst);
    if st.fail_vision.load(Ordering::SeqCst) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": format!("vision failure {}", st.secret_leak_probe)}})),
        );
    }
    let payload = json!({
        "title": "海岸日落",
        "caption": "夕阳映照下的金色海岸线与微风。",
        "tags": ["日落", "海岸", "暖色"]
    });
    (
        StatusCode::OK,
        Json(json!({
            "candidates": [{
                "content": { "parts": [{ "text": payload.to_string() }] }
            }],
            "usageMetadata": {
                "promptTokenCount": 1000,
                "candidatesTokenCount": 500,
                "totalTokenCount": 1500
            }
        })),
    )
}

async fn mock_openai_vision(
    AxumState(st): AxumState<Arc<MockCenterState>>,
) -> (StatusCode, Json<Value>) {
    st.openai_vision_hits.fetch_add(1, Ordering::SeqCst);
    let content = json!({
        "title": "深海静蓝",
        "caption": "克制而清澈的蓝色海面与远方地平线。",
        "tags": ["海洋", "蓝色"]
    })
    .to_string();
    (
        StatusCode::OK,
        Json(json!({
            "choices": [{
                "message": { "content": content }
            }],
            "usage": {
                "prompt_tokens": 2000,
                "completion_tokens": 1000,
                "total_tokens": 3000
            }
        })),
    )
}

async fn mock_openai_embeddings(
    AxumState(st): AxumState<Arc<MockCenterState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    st.openai_embed_hits.fetch_add(1, Ordering::SeqCst);
    let dim = body["dimensions"].as_u64().unwrap_or(768) as usize;
    let text = body["input"].as_str().unwrap_or("");
    let vec = text_axis_vec(text, dim);
    (
        StatusCode::OK,
        Json(json!({
            "data": [{ "embedding": vec, "index": 0 }],
            "usage": { "prompt_tokens": 120, "total_tokens": 120 }
        })),
    )
}

async fn mock_ollama_embed(
    AxumState(st): AxumState<Arc<MockCenterState>>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    st.ollama_embed_hits.fetch_add(1, Ordering::SeqCst);
    let dim = body["dimensions"].as_u64().unwrap_or(512) as usize;
    let text = body["input"].as_str().unwrap_or("");
    let vec = text_axis_vec(text, dim);
    (
        StatusCode::OK,
        Json(json!({
            "model": body["model"],
            "embeddings": [vec],
            "prompt_eval_count": 88
        })),
    )
}

async fn spawn_mock_center(st: Arc<MockCenterState>) -> String {
    let app = Router::new()
        .route("/v1beta/models", get(mock_gemini_models))
        .route(
            "/v1beta/models/gemini-2.5-flash:generateContent",
            post(mock_gemini_vision),
        )
        .route("/v1/models", get(mock_openai_or_anthropic_models))
        .route("/v1/chat/completions", post(mock_openai_vision))
        .route("/v1/embeddings", post(mock_openai_embeddings))
        .route("/api/tags", get(mock_ollama_tags))
        .route("/api/embed", post(mock_ollama_embed))
        .with_state(st);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn wait_job_done(env: &Env, gid: i64, field: &str) -> Value {
    for _ in 0..120 {
        let r = env
            .call(
                "GET",
                &format!("/api/galleries/{gid}/ai/jobs"),
                Some(&env.admin_tok),
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        let v = r.json();
        if v[field]["running"] == false {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("AI batch job '{field}' timed out");
}

#[tokio::test]
async fn migration_0016_works_on_wal_file_db() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ai_usage_wal.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    let pool = connect(&url).await.unwrap();
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ai_usage_logs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cnt, 0);
}

#[tokio::test]
async fn migration_0015_to_0016_upgrade_preserves_users_recovery_codes_and_mounts() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("upgrade_0015_to_0016.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());

    // 1) Simulate an existing production database migrated up through 0015_totp_recovery_codes.
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal);
    let legacy_pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();

    let migrations_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut migrator = sqlx::migrate::Migrator::new(migrations_dir).await.unwrap();
    migrator.migrations.to_mut().retain(|m| m.version <= 15);
    migrator.run(&legacy_pool).await.unwrap();

    // Seed pre-upgrade user, TOTP recovery codes, and mount rows.
    let uid: i64 = sqlx::query_scalar(
        "INSERT INTO users (username, email, password_hash, role, email_verified, totp_secret, created_at)
         VALUES ('lthero', 'lthero@example.com', '$argon2id$stub', 'admin', 1, 'JBSWY3DPEHPK3PXP', 1700000000)
         RETURNING id",
    )
    .fetch_one(&legacy_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO totp_recovery_codes (user_id, code_hash, created_at, used_at)
         VALUES (?, 'hash_unused_01', 1700000001, NULL),
                (?, 'hash_used_02', 1700000002, 1700000100)",
    )
    .bind(uid)
    .bind(uid)
    .execute(&legacy_pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO mounts (name, kind, options, read_only, hidden, enabled, auto_index, created_at)
         VALUES ('nas-main', 'fs', '{\"root\":\"/data/nas\"}', 0, 0, 1, 1, 1700000003)",
    )
    .execute(&legacy_pool)
    .await
    .unwrap();

    // Confirm ai_usage_logs does not exist yet on 0015 DB.
    let pre_has_ai_logs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'ai_usage_logs'",
    )
    .fetch_one(&legacy_pool)
    .await
    .unwrap();
    assert_eq!(pre_has_ai_logs, 0);
    legacy_pool.close().await;

    // 2) Upgrade to 0016 via standard `drivehub_api::connect`.
    let upgraded = connect(&url).await.unwrap();

    // Verify both 0015 and 0016 succeeded in _sqlx_migrations.
    let migrated_versions: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE version IN (15, 16) AND success = 1 ORDER BY version",
    )
    .fetch_all(&upgraded)
    .await
    .unwrap();
    assert_eq!(migrated_versions, vec![15, 16]);

    // Verify users row is preserved intact.
    let (uname, uemail, totp_secret): (String, String, Option<String>) =
        sqlx::query_as("SELECT username, email, totp_secret FROM users WHERE id = ?")
            .bind(uid)
            .fetch_one(&upgraded)
            .await
            .unwrap();
    assert_eq!(uname, "lthero");
    assert_eq!(uemail, "lthero@example.com");
    assert_eq!(totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));

    // Verify TOTP recovery codes are preserved intact.
    let codes: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT code_hash, used_at FROM totp_recovery_codes WHERE user_id = ? ORDER BY id",
    )
    .bind(uid)
    .fetch_all(&upgraded)
    .await
    .unwrap();
    assert_eq!(
        codes,
        vec![
            ("hash_unused_01".to_string(), None),
            ("hash_used_02".to_string(), Some(1700000100)),
        ]
    );

    // Verify mounts row is preserved intact.
    let (mname, mkind, mopts, mauto): (String, String, String, i64) = sqlx::query_as(
        "SELECT name, kind, options, auto_index FROM mounts WHERE name = 'nas-main'",
    )
    .fetch_one(&upgraded)
    .await
    .unwrap();
    assert_eq!(mname, "nas-main");
    assert_eq!(mkind, "fs");
    assert_eq!(mopts, "{\"root\":\"/data/nas\"}");
    assert_eq!(mauto, 1);

    // Verify new ai_usage_logs table exists and is writable.
    sqlx::query(
        "INSERT INTO ai_usage_logs (ts, provider, model, task_type, status)
         VALUES (1700000200, 'gemini', 'gemini-2.5-flash', 'test', 'ok')",
    )
    .execute(&upgraded)
    .await
    .unwrap();
    let log_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ai_usage_logs")
        .fetch_one(&upgraded)
        .await
        .unwrap();
    assert_eq!(log_cnt, 1);
    upgraded.close().await;
}

#[tokio::test]
async fn models_discovery_parses_all_protocols_caches_and_redacts_secrets_on_fallback() {
    let env = Env::new().await;
    let secret = "sk-super-secret-model-key-9911";
    let mock_st = Arc::new(MockCenterState {
        secret_leak_probe: secret.into(),
        ..Default::default()
    });
    let mock_url = spawn_mock_center(mock_st.clone()).await;

    // Non-admin cannot fetch models.
    let r = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.user_tok),
            Some(json!({"provider": "gemini"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Save provider keys via per-provider pool.
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "providers": {
                    "gemini": { "base_url": mock_url, "api_key": secret },
                    "openai": { "base_url": format!("{mock_url}/v1"), "api_key": secret },
                    "anthropic": { "base_url": mock_url, "api_key": secret },
                    "ollama": { "base_url": mock_url }
                }
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(!r.text().contains(secret), "settings response leaked key");

    // 1) Gemini models: upstream fetch + 5m cache hit + force_refresh.
    let r = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.admin_tok),
            Some(json!({"provider": "gemini", "capability": "vision"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let j = r.json();
    assert_eq!(j["source"], "upstream");
    assert!(j["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "gemini-2.5-pro-live"));
    assert_eq!(mock_st.gemini_models_hits.load(Ordering::SeqCst), 1);

    // Second call hits cache (no upstream request).
    let r2 = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.admin_tok),
            Some(json!({"provider": "gemini", "capability": "embedding"})),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK);
    assert_eq!(r2.json()["source"], "cache");
    assert!(r2.json()["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "gemini-embedding-2"));
    assert_eq!(mock_st.gemini_models_hits.load(Ordering::SeqCst), 1);

    // force_refresh=true bypasses cache.
    let r3 = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.admin_tok),
            Some(json!({"provider": "gemini", "capability": "all", "force_refresh": true})),
        )
        .await;
    assert_eq!(r3.status, StatusCode::OK);
    assert_eq!(r3.json()["source"], "upstream");
    assert_eq!(mock_st.gemini_models_hits.load(Ordering::SeqCst), 2);

    // 2) OpenAI-compatible models.
    let r = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.admin_tok),
            Some(json!({"provider": "openai", "capability": "all"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["source"], "upstream");
    assert!(r.json()["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "text-embedding-3-small"));
    assert_eq!(mock_st.openai_models_hits.load(Ordering::SeqCst), 1);

    // 3) Anthropic models.
    let r = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.admin_tok),
            Some(json!({"provider": "anthropic", "capability": "vision"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["source"], "upstream");
    assert_eq!(mock_st.anthropic_models_hits.load(Ordering::SeqCst), 1);

    // 4) Ollama /api/tags (no key required).
    let r = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.admin_tok),
            Some(json!({"provider": "ollama", "capability": "all"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["source"], "upstream");
    assert!(r.json()["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "nomic-embed-text"));
    assert_eq!(mock_st.ollama_tags_hits.load(Ordering::SeqCst), 1);

    // 5) Error fallback MUST return built-in recommendations AND redact secret from warning.
    mock_st
        .fail_models_with_secret
        .store(true, Ordering::SeqCst);
    let r = env
        .call(
            "POST",
            "/api/admin/ai/models",
            Some(&env.admin_tok),
            Some(json!({"provider": "openai", "capability": "vision", "force_refresh": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let raw = r.text();
    assert!(
        !raw.contains(secret),
        "fallback warning leaked secret: {raw}"
    );
    let j = r.json();
    assert_eq!(j["source"], "fallback");
    assert!(j["warning"].as_str().unwrap().contains("[REDACTED]"));
    assert!(!j["models"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn models_discovery_timeout_falls_back_gracefully_without_leaking_secret() {
    let slow_app = Router::new().route(
        "/v1beta/models",
        get(|| async {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            (StatusCode::OK, Json(json!({ "models": [] })))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, slow_app).await;
    });
    let slow_url = format!("http://{addr}");

    let http = reqwest::Client::new();
    let http_local = reqwest::Client::builder().no_proxy().build().unwrap();
    let cache = drivehub_api::gallery::ai_catalog::ModelListCache::default();
    let secret = "AIzaTimeoutSecretKey4455";

    let resp = drivehub_api::gallery::ai_catalog::fetch_provider_models_with_timeout(
        &http,
        &http_local,
        &cache,
        "gemini",
        &slow_url,
        Some(secret),
        "vision",
        true,
        std::time::Duration::from_millis(150),
    )
    .await
    .unwrap();

    assert_eq!(resp.source, "fallback");
    let warning = resp.warning.as_deref().unwrap_or("");
    assert!(
        warning.contains("超时"),
        "expected timeout warning, got: {warning}"
    );
    assert!(
        !warning.contains(secret),
        "timeout fallback warning leaked secret: {warning}"
    );
    assert!(
        !resp.models.is_empty(),
        "timeout fallback must return built-in recommended models"
    );
    assert!(resp.models.iter().any(|m| m.id == "gemini-2.5-flash"));
}

#[tokio::test]
async fn usage_accounting_cost_and_budget_hard_stop_halts_batch_and_single_calls() {
    let env = Env::new().await;
    let mock_st = Arc::new(MockCenterState::default());
    let mock_url = spawn_mock_center(mock_st.clone()).await;

    // Configure Gemini Vision (1000 in @ $0.30/1M + 500 out @ $2.50/1M = $0.0003 + $0.00125 = $0.00155 per call)
    // and set daily budget limit = $0.0020 so 1st photo succeeds ($0.00155) and 2nd/3rd are budget-blocked!
    // Actually wait: $0.00155 < $0.0020, so set daily_limit_usd = $0.0015 -> 1st photo runs (0 < 0.0015),
    // records $0.00155, then 2nd photo sees $0.00155 >= $0.0015 -> circuit breaker trips immediately!
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "vision_provider": "gemini",
                "vision_model": "gemini-2.5-flash",
                "providers": {
                    "gemini": { "base_url": mock_url, "api_key": "AIzaBudgetKey1234" },
                    "openai": { "base_url": format!("{mock_url}/v1"), "api_key": "sk-openai-budget-5678" }
                },
                "budget": {
                    "daily_limit_usd": 0.0015,
                    "monthly_limit_usd": 10.0,
                    "alert_threshold_pct": 80,
                    "hard_stop": true
                }
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    env.mkdir("/local/BudgetAlbum").await;
    for name in ["p1.jpg", "p2.jpg", "p3.jpg"] {
        env.upload(
            &format!("/local/BudgetAlbum/{name}"),
            make_solid_jpeg(100, 80, [210, 90, 50]),
        )
        .await;
    }

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "budget-album",
                "title": "Budget Album",
                "root_path": "/local/BudgetAlbum",
                "visibility": "public"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let gid = r.json()["id"].as_i64().unwrap();

    // Check pre-run cost estimate.
    let est = env
        .call(
            "GET",
            &format!("/api/galleries/{gid}/ai/estimate?task=caption"),
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(est.status, StatusCode::OK, "{}", est.text());
    let est_j = est.json();
    assert_eq!(est_j["pending_photos"], 3);
    assert_eq!(est_j["total_photos"], 3);
    assert!(est_j["estimated_cost_usd"].as_f64().unwrap() > 0.0);
    assert_eq!(est_j["would_exceed_budget"], true);

    // Run batch caption -> exactly 1 upstream call succeeds, remaining stopped by budget breaker!
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption-batch"),
            Some(&env.admin_tok),
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let done = wait_job_done(&env, gid, "caption_job").await;
    assert_eq!(done["caption_job"]["done"], 1, "{done}");
    assert_eq!(mock_st.gemini_vision_hits.load(Ordering::SeqCst), 1);
    assert!(done["caption_job"]["last_error"]
        .as_str()
        .unwrap_or("")
        .contains("预算上限"));

    // Usage endpoint reports exact Gemini token counts, cost ($0.00155), and blocked status.
    let u = env
        .call(
            "GET",
            "/api/admin/ai/usage?range=today",
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(u.status, StatusCode::OK, "{}", u.text());
    let uj = u.json();
    assert_eq!(uj["summary"]["ok_requests"], 1);
    assert!(uj["summary"]["blocked_requests"].as_u64().unwrap() >= 1);
    assert_eq!(uj["summary"]["input_tokens"], 1000);
    assert_eq!(uj["summary"]["output_tokens"], 500);
    assert_eq!(uj["summary"]["total_tokens"], 1500);
    let cost = uj["summary"]["estimated_cost_usd"].as_f64().unwrap();
    assert!(
        (cost - 0.00155).abs() < 1e-6,
        "expected exact Gemini cost $0.00155, got {cost}"
    );
    assert_eq!(uj["budget"]["blocked"], true);

    // Single caption call while blocked returns HTTP 402 Payment Required.
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption"),
            Some(&env.admin_tok),
            Some(json!({"rel": "p2.jpg"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PAYMENT_REQUIRED, "{}", r.text());

    // Raise budget, switch Vision to OpenAI gpt-4o-mini ($0.15/1M in, $0.60/1M out):
    // 2000 in + 1000 out = $0.0003 + $0.0006 = $0.0009.
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "vision_provider": "openai",
                "vision_model": "gpt-4o-mini",
                "budget": { "daily_limit_usd": 5.0 }
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption"),
            Some(&env.admin_tok),
            Some(json!({"rel": "p2.jpg"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(mock_st.openai_vision_hits.load(Ordering::SeqCst), 1);

    let logs = env
        .call(
            "GET",
            "/api/admin/ai/logs?limit=10&status=ok",
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(logs.status, StatusCode::OK);
    let openai_log = logs.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["model"] == "gpt-4o-mini")
        .cloned()
        .expect("missing gpt-4o-mini log");
    assert_eq!(openai_log["input_tokens"], 2000);
    assert_eq!(openai_log["output_tokens"], 1000);
    let o_cost = openai_log["estimated_cost_usd"].as_f64().unwrap();
    assert!(
        (o_cost - 0.0009).abs() < 1e-6,
        "expected OpenAI cost $0.0009, got {o_cost}"
    );
}

#[tokio::test]
async fn generic_embeddings_openai_and_ollama_stale_count_and_failed_log_retry() {
    let env = Env::new().await;
    let secret = "AIzaSecretRetryKey7788";
    let mock_st = Arc::new(MockCenterState {
        secret_leak_probe: secret.into(),
        ..Default::default()
    });
    let mock_url = spawn_mock_center(mock_st.clone()).await;

    env.mkdir("/local/MultiEmbed").await;
    env.upload(
        "/local/MultiEmbed/sunset_beach.jpg",
        make_solid_jpeg(100, 80, [220, 90, 40]),
    )
    .await;
    env.upload(
        "/local/MultiEmbed/ocean_wave.jpg",
        make_solid_jpeg(100, 80, [30, 90, 220]),
    )
    .await;
    env.upload(
        "/local/MultiEmbed/forest_moss.jpg",
        make_solid_jpeg(100, 80, [40, 180, 60]),
    )
    .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "multi-embed",
                "title": "Multi Embed",
                "root_path": "/local/MultiEmbed",
                "visibility": "public"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let gid = r.json()["id"].as_i64().unwrap();

    // 1) Configure OpenAI-compatible Embedding (`text-embedding-3-small`, 768d).
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "vision_provider": "gemini",
                "vision_model": "gemini-2.5-flash",
                "embed_provider": "openai",
                "embed_model": "text-embedding-3-small",
                "embed_dim": 768,
                "providers": {
                    "gemini": { "base_url": mock_url, "api_key": secret },
                    "openai": { "base_url": format!("{mock_url}/v1"), "api_key": "sk-embed-test-1234" },
                    "ollama": { "base_url": mock_url }
                }
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["embedding_configured"], true);

    // Build embeddings via OpenAI `/v1/embeddings` and verify semantic search hits `ocean_wave.jpg`.
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/embed-batch"),
            Some(&env.admin_tok),
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let jobs = wait_job_done(&env, gid, "embed_job").await;
    assert_eq!(jobs["embed_job"]["done"], 3, "{jobs}");
    assert_eq!(jobs["embedded_count"], 3);
    assert_eq!(jobs["stale_embedding_count"], 0);
    assert_eq!(mock_st.openai_embed_hits.load(Ordering::SeqCst), 3);

    let sr = env
        .call(
            "GET",
            "/api/g/multi-embed/search?q=ocean&mode=semantic",
            None,
            None,
        )
        .await;
    assert_eq!(sr.status, StatusCode::OK, "{}", sr.text());
    assert_eq!(sr.json()["mode_used"], "semantic");
    assert_eq!(sr.json()["hits"][0]["item"]["rel"], "ocean_wave.jpg");

    // 2) Switch to Ollama Embedding (`nomic-embed-text`, 512d) -> stale_embedding_count MUST become 3!
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "embed_provider": "ollama",
                "embed_model": "nomic-embed-text",
                "embed_dim": 512
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["stale_embedding_count"], 3);
    assert_eq!(r.json()["embedding_configured"], true);

    let jobs = env
        .call(
            "GET",
            &format!("/api/galleries/{gid}/ai/jobs"),
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(jobs.status, StatusCode::OK);
    assert_eq!(jobs.json()["stale_embedding_count"], 3);
    assert_eq!(jobs.json()["embedded_count"], 0);

    // Rebuild index with Ollama `/api/embed` -> stale_embedding_count drops to 0 and search hits `forest_moss.jpg`.
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/embed-batch"),
            Some(&env.admin_tok),
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let jobs = wait_job_done(&env, gid, "embed_job").await;
    assert_eq!(jobs["embed_job"]["done"], 3, "{jobs}");
    assert_eq!(jobs["embedded_count"], 3);
    assert_eq!(jobs["stale_embedding_count"], 0);
    assert_eq!(mock_st.ollama_embed_hits.load(Ordering::SeqCst), 3);

    let sr = env
        .call(
            "GET",
            "/api/g/multi-embed/search?q=forest&mode=semantic",
            None,
            None,
        )
        .await;
    assert_eq!(sr.status, StatusCode::OK, "{}", sr.text());
    assert_eq!(sr.json()["mode_used"], "semantic");
    assert_eq!(sr.json()["hits"][0]["item"]["rel"], "forest_moss.jpg");

    // 3) Failed caption logs error without leaking API key, then `POST /api/admin/ai/logs/retry` succeeds.
    mock_st.fail_vision.store(true, Ordering::SeqCst);
    let fail_r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption"),
            Some(&env.admin_tok),
            Some(json!({"rel": "sunset_beach.jpg"})),
        )
        .await;
    assert_eq!(fail_r.status, StatusCode::BAD_GATEWAY);
    assert!(
        !fail_r.text().contains(secret),
        "error response leaked secret"
    );

    let err_logs = env
        .call(
            "GET",
            "/api/admin/ai/logs?status=error",
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(err_logs.status, StatusCode::OK);
    assert!(
        !err_logs.text().contains(secret),
        "usage logs leaked secret"
    );
    let failed_id = err_logs.json()["items"][0]["id"].as_i64().unwrap();
    assert_eq!(err_logs.json()["items"][0]["photo_rel"], "sunset_beach.jpg");

    // Heal mock & retry via `/api/admin/ai/logs/retry`.
    mock_st.fail_vision.store(false, Ordering::SeqCst);
    let retry_r = env
        .call(
            "POST",
            "/api/admin/ai/logs/retry",
            Some(&env.admin_tok),
            Some(json!({"log_ids": [failed_id]})),
        )
        .await;
    assert_eq!(retry_r.status, StatusCode::OK, "{}", retry_r.text());
    assert_eq!(retry_r.json()["succeeded"], 1);
    assert_eq!(retry_r.json()["failed"], 0);
}
