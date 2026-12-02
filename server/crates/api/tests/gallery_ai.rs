//! Offline integration tests for RHEA-334:
//! Creative gallery AI engine (Gemini Vision captioning + OpenAI-compatible fallback +
//! gemini-embedding-2 multimodal semantic search & visual similarity + key masking +
//! dual-track non-overwrite + incremental skip + strict anonymous isolation + rename/delete linkage).
use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use drivehub_api::auth::LogMailer;
use drivehub_api::{connect, router, AppState};
use http_body_util::BodyExt;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};
use serde_json::{json, Value};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::net::TcpListener;
use tokio::sync::Mutex as AsyncMutex;
use tower::ServiceExt;

/// Serializes tests that touch process-wide `GEMINI_API_KEY` / `DRIVEHUB_GEMINI_API_KEY` env vars.
fn env_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

struct Resp {
    status: StatusCode,
    #[allow(dead_code)]
    headers: HeaderMap,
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
    st: AppState,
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
            st,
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

        // Create a regular non-admin user for permission boundary checks.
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
        let headers = res.headers().clone();
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        Resp {
            status,
            headers,
            body,
        }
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

// ---------------------------------------------------------------- Local Mock AI Server

#[derive(Default)]
struct MockAiState {
    expected_gemini_key: String,
    expected_openai_key: String,
    vision_calls: AtomicUsize,
    embed_image_calls: AtomicUsize,
    embed_text_calls: AtomicUsize,
    openai_vision_calls: AtomicUsize,
    fail_first_vision_429: AtomicUsize,
}

/// Decodes an inline JPEG and classifies its dominant RGB channel into a deterministic 3-axis semantic signature:
/// - Red-dominant -> axis 0 (sunset / warm)
/// - Blue-dominant -> axis 1 (ocean / cool)
/// - Green-dominant -> axis 2 (forest / nature)
fn classify_jpeg_axis(b64: &str) -> usize {
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else {
        return 0;
    };
    let Ok(img) = image::load_from_memory(&bytes) else {
        return 0;
    };
    let rgb = img.to_rgb8();
    let (w, h) = img.dimensions();
    let p = rgb.get_pixel(w / 2, h / 2).0;
    if p[0] >= p[1] && p[0] >= p[2] {
        0
    } else if p[2] >= p[0] && p[2] >= p[1] {
        1
    } else {
        2
    }
}

/// Builds an intentionally un-normalized `dim`-dimensional vector concentrated on `axis`
/// so tests can verify the backend applies L2 normalization properly.
fn axis_vector(dim: usize, axis: usize) -> Vec<f32> {
    let mut v = vec![0.01f32; dim];
    let primary = (axis % 3) * 10;
    v[primary] = 5.0;
    v[primary + 1] = 2.0;
    v
}

async fn mock_gemini_vision(
    AxumState(st): AxumState<Arc<MockAiState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let key = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !st.expected_gemini_key.is_empty() && key != st.expected_gemini_key {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "invalid api key"}})),
        );
    }

    let should_429 = loop {
        let cur = st.fail_first_vision_429.load(Ordering::SeqCst);
        if cur == 0 {
            break false;
        }
        if st
            .fail_first_vision_429
            .compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            break true;
        }
    };
    if should_429 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": {"message": "rate limit test"}})),
        );
    }

    st.vision_calls.fetch_add(1, Ordering::SeqCst);

    let parts = body["contents"][0]["parts"].as_array();
    let b64 = parts
        .and_then(|arr| arr.iter().find_map(|p| p["inline_data"]["data"].as_str()))
        .unwrap_or("");
    let mime = parts
        .and_then(|arr| {
            arr.iter()
                .find_map(|p| p["inline_data"]["mime_type"].as_str())
        })
        .unwrap_or("");
    assert_eq!(
        mime, "image/jpeg",
        "vision request must send JPEG inline_data"
    );

    let axis = classify_jpeg_axis(b64);
    let payload = match axis {
        0 => json!({
            "title": "暮色余晖",
            "caption": "温暖的橘红色光线洒满海平线，勾勒出柔和的黄昏氛围。",
            "tags": ["日落", "暖色调", "海边"]
        }),
        1 => json!({
            "title": "深海静蓝",
            "caption": "克制而清澈的蓝色层次，像傍晚时分的静谧海面。",
            "tags": ["海洋", "蓝色", "宁静"]
        }),
        _ => json!({
            "title": "林间青苔",
            "caption": "雨后森林里饱满的绿意与安静的光影。",
            "tags": ["森林", "自然", "绿意"]
        }),
    };

    (
        StatusCode::OK,
        Json(json!({
            "candidates": [{
                "content": {
                    "parts": [{ "text": payload.to_string() }]
                }
            }]
        })),
    )
}

async fn mock_gemini_embed(
    AxumState(st): AxumState<Arc<MockAiState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let key = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !st.expected_gemini_key.is_empty() && key != st.expected_gemini_key {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "invalid api key"}})),
        );
    }

    let dim = body["outputDimensionality"].as_u64().unwrap_or(768) as usize;
    let part = &body["content"]["parts"][0];

    let vec = if let Some(b64) = part["inline_data"]["data"].as_str() {
        assert_eq!(
            part["inline_data"]["mime_type"].as_str(),
            Some("image/jpeg"),
            "image embed must send image/jpeg"
        );
        st.embed_image_calls.fetch_add(1, Ordering::SeqCst);
        let axis = classify_jpeg_axis(b64);
        axis_vector(dim, axis)
    } else if let Some(text) = part["text"].as_str() {
        st.embed_text_calls.fetch_add(1, Ordering::SeqCst);
        let lower = text.to_lowercase();
        let axis = if lower.contains("日落") || lower.contains("sunset") || lower.contains("暖")
        {
            0
        } else if lower.contains("海") || lower.contains("ocean") || lower.contains("蓝") {
            1
        } else if lower.contains("森") || lower.contains("forest") || lower.contains("绿") {
            2
        } else {
            0
        };
        axis_vector(dim, axis)
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "missing text or inline_data"}})),
        );
    };

    (
        StatusCode::OK,
        Json(json!({
            "embedding": { "values": vec }
        })),
    )
}

async fn mock_openai_vision(
    AxumState(st): AxumState<Arc<MockAiState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let want = format!("Bearer {}", st.expected_openai_key);
    if !st.expected_openai_key.is_empty() && auth != want {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "bad bearer"}})),
        );
    }
    st.openai_vision_calls.fetch_add(1, Ordering::SeqCst);
    assert!(body["model"].as_str().is_some());
    let content = json!({
        "title": "兼容通道视角",
        "caption": "来自 OpenAI-compatible 视觉接口生成的画面说明。",
        "tags": ["兼容接口", "测试"]
    })
    .to_string();
    (
        StatusCode::OK,
        Json(json!({
            "choices": [{
                "message": { "content": format!("```json\n{content}\n```") }
            }]
        })),
    )
}

async fn spawn_mock_ai(state: Arc<MockAiState>) -> String {
    let app = Router::new()
        .route(
            "/v1beta/models/gemini-2.5-flash:generateContent",
            post(mock_gemini_vision),
        )
        .route(
            "/v1beta/models/gemini-embedding-2:embedContent",
            post(mock_gemini_embed),
        )
        .route("/v1/chat/completions", post(mock_openai_vision))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn wait_job_done(env: &Env, gid: i64, field: &str) -> Value {
    for _ in 0..100 {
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

// ================================================================ Tests

#[tokio::test]
async fn migration_0013_works_on_wal_file_db() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("gallery_ai_wal.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    let pool = connect(&url).await.unwrap();
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM photo_embeddings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cnt, 0);
}

#[tokio::test]
async fn admin_ai_settings_masking_env_fallback_and_connectivity_test() {
    let _guard = env_lock().lock().await;
    std::env::remove_var("DRIVEHUB_GEMINI_API_KEY");
    std::env::remove_var("GEMINI_API_KEY");
    std::env::remove_var("DRIVEHUB_OPENAI_API_KEY");
    std::env::remove_var("OPENAI_API_KEY");

    let env = Env::new().await;

    // Non-admin user is forbidden from reading/updating AI settings or testing connectivity.
    let r = env
        .call("GET", "/api/admin/ai/settings", Some(&env.user_tok), None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.user_tok),
            Some(json!({"vision_style": "diary"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = env
        .call("POST", "/api/admin/ai/test", Some(&env.user_tok), None)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    // Default state with neither DB nor env key.
    let r = env
        .call("GET", "/api/admin/ai/settings", Some(&env.admin_tok), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    assert_eq!(v["vision_provider"], "gemini");
    assert_eq!(v["has_gemini_api_key"], false);
    assert!(v["gemini_key_hint"].is_null());
    assert_eq!(v["gemini_key_source"], "none");
    assert_eq!(v["vision_model"], "gemini-2.5-flash");
    assert_eq!(v["embed_model"], "gemini-embedding-2");
    assert_eq!(v["embed_dim"], 768);
    assert_eq!(v["vision_configured"], false);
    assert_eq!(v["embedding_configured"], false);

    // Env fallback: DRIVEHUB_GEMINI_API_KEY works and is strictly masked.
    let env_secret = "AIzaSyEnvSecretKey9876";
    std::env::set_var("DRIVEHUB_GEMINI_API_KEY", env_secret);
    let r = env
        .call("GET", "/api/admin/ai/settings", Some(&env.admin_tok), None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let raw_text = r.text();
    assert!(
        !raw_text.contains(env_secret),
        "raw env key must NEVER appear in response: {raw_text}"
    );
    let v = r.json();
    assert_eq!(v["has_gemini_api_key"], true);
    assert_eq!(v["gemini_key_source"], "env");
    assert_eq!(v["gemini_key_hint"], "...9876");
    assert_eq!(v["vision_configured"], true);
    assert_eq!(v["embedding_configured"], true);

    // DB key overrides env key; empty string does NOT overwrite stored DB key.
    let db_secret = "AIzaSyDbSecretKey4321";
    let mock_state = Arc::new(MockAiState {
        expected_gemini_key: db_secret.into(),
        expected_openai_key: "sk-openai-mock-7788".into(),
        ..Default::default()
    });
    let mock_url = spawn_mock_ai(mock_state.clone()).await;

    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "gemini_api_key": db_secret,
                "gemini_base_url": mock_url,
                "vision_style": "diary",
                "embed_dim": 768
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(
        !r.text().contains(db_secret),
        "raw db key must NEVER appear in PUT response"
    );
    let v = r.json();
    assert_eq!(v["has_gemini_api_key"], true);
    assert_eq!(v["gemini_key_source"], "db");
    assert_eq!(v["gemini_key_hint"], "...4321");
    assert_eq!(v["vision_style"], "diary");

    // Empty string must NOT wipe out the stored DB key.
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({"gemini_api_key": "", "vision_style": "editorial"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let v = r.json();
    assert_eq!(v["has_gemini_api_key"], true);
    assert_eq!(v["gemini_key_source"], "db");
    assert_eq!(v["gemini_key_hint"], "...4321");
    assert_eq!(v["vision_style"], "editorial");

    // Validation errors.
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({"embed_dim": 128})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({"vision_style": "unknown"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Live connectivity test against local mock Gemini endpoints.
    let r = env
        .call("POST", "/api/admin/ai/test", Some(&env.admin_tok), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let t = r.json();
    assert_eq!(t["vision"]["ok"], true, "{t}");
    assert_eq!(t["vision"]["model"], "gemini-2.5-flash");
    assert!(t["vision"]["latency_ms"].is_u64());
    assert_eq!(t["embedding"]["ok"], true, "{t}");
    assert_eq!(t["embedding"]["model"], "gemini-embedding-2");
    assert_eq!(t["embedding"]["dim"], 768);
    assert!(t["embedding"]["latency_ms"].is_u64());

    // Switch vision to OpenAI-compatible backup and verify connectivity test works too.
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "vision_provider": "openai_compatible",
                "openai_base_url": mock_url,
                "openai_api_key": "sk-openai-mock-7788",
                "openai_vision_model": "gpt-4o-mini"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(!r.text().contains("sk-openai-mock-7788"));
    assert_eq!(r.json()["openai_key_hint"], "...7788");
    assert_eq!(r.json()["openai_key_source"], "db");

    let r = env
        .call("POST", "/api/admin/ai/test", Some(&env.admin_tok), None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let t = r.json();
    assert_eq!(t["vision"]["ok"], true, "{t}");
    assert_eq!(t["vision"]["provider"], "openai_compatible");
    assert_eq!(t["vision"]["model"], "gpt-4o-mini");
    assert_eq!(t["embedding"]["ok"], true, "{t}");
    assert!(mock_state.openai_vision_calls.load(Ordering::SeqCst) >= 1);

    // Explicit clear falls back to env, then removing env yields "none".
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({"clear_gemini_api_key": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["gemini_key_source"], "env");

    std::env::remove_var("DRIVEHUB_GEMINI_API_KEY");
    let r = env
        .call("GET", "/api/admin/ai/settings", Some(&env.admin_tok), None)
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["has_gemini_api_key"], false);
    assert_eq!(r.json()["gemini_key_source"], "none");
}

#[tokio::test]
async fn ai_caption_single_and_batch_respect_dual_track_and_retry() {
    let _guard = env_lock().lock().await;
    std::env::remove_var("DRIVEHUB_GEMINI_API_KEY");
    std::env::remove_var("GEMINI_API_KEY");

    let env = Env::new().await;
    let mock_state = Arc::new(MockAiState {
        expected_gemini_key: "AIzaSyCaptionKey0001".into(),
        fail_first_vision_429: AtomicUsize::new(1),
        ..Default::default()
    });
    let mock_url = spawn_mock_ai(mock_state.clone()).await;

    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "gemini_api_key": "AIzaSyCaptionKey0001",
                "gemini_base_url": mock_url
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    env.mkdir("/local/AlbumCap").await;
    env.upload(
        "/local/AlbumCap/sunset.jpg",
        make_solid_jpeg(120, 80, [220, 70, 40]),
    )
    .await;
    env.upload(
        "/local/AlbumCap/ocean.jpg",
        make_solid_jpeg(120, 80, [30, 80, 210]),
    )
    .await;
    env.upload(
        "/local/AlbumCap/forest.jpg",
        make_solid_jpeg(120, 80, [40, 180, 70]),
    )
    .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "caption-demo",
                "title": "Caption Demo",
                "root_path": "/local/AlbumCap",
                "visibility": "public"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let gid = r.json()["id"].as_i64().unwrap();

    // Write handwritten title & caption on sunset.jpg BEFORE running AI captioning.
    let r = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({
                "rel": "sunset.jpg",
                "user_title": "我的手写标题",
                "user_caption": "这段手写回忆绝对不能被 AI 覆盖。"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // Single AI caption on sunset.jpg (also exercises 429 retry on first attempt!).
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption"),
            Some(&env.admin_tok),
            Some(json!({"rel": "sunset.jpg", "style": "editorial"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let item = r.json();
    // Dual-track invariant: user_title & user_caption MUST remain intact and take display priority.
    assert_eq!(item["user_title"], "我的手写标题");
    assert_eq!(item["user_caption"], "这段手写回忆绝对不能被 AI 覆盖。");
    assert_eq!(item["title"], "我的手写标题");
    assert_eq!(item["caption"], "这段手写回忆绝对不能被 AI 覆盖。");
    assert_eq!(item["caption_source"], "user");
    // AI fields were still written cleanly on the AI track.
    assert_eq!(item["ai_title"], "暮色余晖");
    assert!(item["ai_caption"].as_str().unwrap().contains("黄昏"));
    assert_eq!(item["ai_tags"], json!(["日落", "暖色调", "海边"]));

    // Single AI caption on ocean.jpg (no user caption -> display falls back to AI track).
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption"),
            Some(&env.admin_tok),
            Some(json!({"rel": "ocean.jpg"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let ocean = r.json();
    assert_eq!(ocean["caption_source"], "ai");
    assert_eq!(ocean["title"], "深海静蓝");
    assert_eq!(ocean["ai_tags"], json!(["海洋", "蓝色", "宁静"]));

    // `force: false` skips re-calling Vision API for already-captioned ocean.jpg.
    let calls_before = mock_state.vision_calls.load(Ordering::SeqCst);
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption"),
            Some(&env.admin_tok),
            Some(json!({"rel": "ocean.jpg", "force": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(mock_state.vision_calls.load(Ordering::SeqCst), calls_before);

    // Batch AI caption with default overwrite_existing=false: skips sunset & ocean, captions forest.
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption-batch"),
            Some(&env.admin_tok),
            Some(json!({"overwrite_existing": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let jobs = wait_job_done(&env, gid, "caption_job").await;
    assert_eq!(jobs["total_photos"], 3);
    assert_eq!(jobs["captioned_count"], 3);
    assert_eq!(jobs["ai_configured"]["vision"], true);
    assert_eq!(jobs["caption_job"]["total"], 3);
    assert_eq!(jobs["caption_job"]["done"], 1);
    assert_eq!(jobs["caption_job"]["skipped"], 2);
    assert_eq!(jobs["caption_job"]["failed"], 0);

    // Verify public GET exposes ai_tags and preserves user_caption on sunset.jpg.
    let r = env.call("GET", "/api/g/caption-demo", None, None).await;
    assert_eq!(r.status, StatusCode::OK);
    let gjson = r.json();
    assert_eq!(gjson["search_capabilities"]["ai_vision_configured"], true);
    let items = gjson["items"].as_array().unwrap();
    let sunset = items.iter().find(|it| it["rel"] == "sunset.jpg").unwrap();
    assert_eq!(sunset["user_title"], "我的手写标题");
    assert_eq!(sunset["ai_tags"], json!(["日落", "暖色调", "海边"]));
    let forest = items.iter().find(|it| it["rel"] == "forest.jpg").unwrap();
    assert_eq!(forest["ai_title"], "林间青苔");
    assert_eq!(forest["caption_source"], "ai");
}

#[tokio::test]
async fn embeddings_search_similar_isolation_and_rename_lifecycle() {
    let _guard = env_lock().lock().await;
    std::env::remove_var("DRIVEHUB_GEMINI_API_KEY");
    std::env::remove_var("GEMINI_API_KEY");

    let env = Env::new().await;
    let mock_state = Arc::new(MockAiState {
        expected_gemini_key: "AIzaSyEmbedKey5555".into(),
        ..Default::default()
    });
    let mock_url = spawn_mock_ai(mock_state.clone()).await;

    // Create two galleries: main public gallery + isolated second gallery + password & private galleries.
    env.mkdir("/local/Main").await;
    env.upload(
        "/local/Main/a_warm1.jpg",
        make_solid_jpeg(100, 100, [230, 50, 40]),
    )
    .await;
    env.upload(
        "/local/Main/b_warm2.jpg",
        make_solid_jpeg(100, 100, [215, 65, 50]),
    )
    .await;
    env.upload(
        "/local/Main/c_cool.jpg",
        make_solid_jpeg(100, 100, [30, 70, 225]),
    )
    .await;
    env.upload(
        "/local/Main/d_hidden_secret.jpg",
        make_solid_jpeg(100, 100, [235, 45, 35]),
    )
    .await;

    env.mkdir("/local/Other").await;
    env.upload(
        "/local/Other/leak_sunset.jpg",
        make_solid_jpeg(100, 100, [240, 40, 30]),
    )
    .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "main-art",
                "title": "Main Art",
                "root_path": "/local/Main",
                "visibility": "public"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let main_id = r.json()["id"].as_i64().unwrap();

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "other-art",
                "title": "Other Art",
                "root_path": "/local/Other",
                "visibility": "public"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let other_id = r.json()["id"].as_i64().unwrap();

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "secret-pass",
                "title": "Locked Gallery",
                "root_path": "/local/Main",
                "visibility": "password",
                "password": "gallery-pass-99"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "private-vault",
                "title": "Private Vault",
                "root_path": "/local/Main",
                "visibility": "private"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // Annotate photos and hide d_hidden_secret.jpg.
    for (rel, title, loc, hidden) in [
        ("a_warm1.jpg", "京都红叶", "京都 · 清水寺", false),
        ("b_warm2.jpg", "秋日黄昏", "奈良公园", false),
        ("c_cool.jpg", "镰仓海风", "湘南海岸", false),
        ("d_hidden_secret.jpg", "京都隐藏秘密", "京都", true),
    ] {
        let r = env
            .call(
                "PATCH",
                &format!("/api/galleries/{main_id}/photo-meta"),
                Some(&env.admin_tok),
                Some(json!({
                    "rel": rel,
                    "user_title": title,
                    "location_label": loc,
                    "hidden": hidden
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }

    // Warm up thumbnails so dominant_color is persisted before testing color_fallback.
    for rel in ["a_warm1.jpg", "b_warm2.jpg", "c_cool.jpg"] {
        let r = env
            .call(
                "GET",
                &format!("/api/g/main-art/thumb/{rel}?size=sm"),
                None,
                None,
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
    }

    // 1) Before AI is configured: /search gracefully degrades to keyword; /similar uses color_fallback.
    let r = env
        .call(
            "GET",
            "/api/g/main-art/search?q=%E4%BA%AC%E9%83%BD&mode=hybrid",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let sr = r.json();
    assert_eq!(sr["mode_used"], "keyword");
    assert_eq!(sr["semantic_available"], false);
    assert_eq!(sr["embedded_count"], 0);
    assert_eq!(sr["total_photos"], 3);
    let hits = sr["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["match_kind"], "keyword");
    assert_eq!(hits[0]["item"]["rel"], "a_warm1.jpg"); // hidden photo d_hidden_secret.jpg MUST NOT appear!

    // Color fallback similarity: a_warm1.jpg (warm red) should rank b_warm2.jpg above c_cool.jpg, excluding self.
    let r = env
        .call("GET", "/api/g/main-art/similar?rel=a_warm1.jpg", None, None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let sim = r.json();
    assert_eq!(sim["rel"], "a_warm1.jpg");
    assert_eq!(sim["method"], "color_fallback");
    let sim_hits = sim["hits"].as_array().unwrap();
    assert_eq!(sim_hits.len(), 2);
    assert_eq!(sim_hits[0]["item"]["rel"], "b_warm2.jpg");
    assert_eq!(sim_hits[1]["item"]["rel"], "c_cool.jpg");
    assert!(
        sim_hits[0]["score"].as_f64().unwrap() > sim_hits[1]["score"].as_f64().unwrap(),
        "warm photo should score closer in Lab color space than blue photo: {sim}"
    );

    // 2) Configure Gemini mock and run batch embeddings on both galleries.
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "gemini_api_key": "AIzaSyEmbedKey5555",
                "gemini_base_url": mock_url,
                "embed_dim": 768
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    // Also insert a fake embedding directly for d_hidden_secret.jpg to prove search/similar NEVER leak hidden photos even if embedded!
    let fake_vec = vec![1.0f32 / (768.0f32).sqrt(); 768];
    let fake_blob: Vec<u8> = fake_vec.iter().flat_map(|v| v.to_le_bytes()).collect();
    sqlx::query(
        "INSERT INTO photo_embeddings (path, model, dim, vector, source_sig, updated_at) VALUES (?,?,?,?,?,?)",
    )
    .bind("/local/Main/d_hidden_secret.jpg")
    .bind("gemini-embedding-2")
    .bind(768i64)
    .bind(&fake_blob)
    .bind("manual")
    .bind(1_700_000_000i64)
    .execute(&env.st.db)
    .await
    .unwrap();

    // Run embed-batch on main-art (3 visible photos) and other-art (1 photo).
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{main_id}/ai/embed-batch"),
            Some(&env.admin_tok),
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let jobs = wait_job_done(&env, main_id, "embed_job").await;
    assert_eq!(jobs["total_photos"], 3);
    assert_eq!(jobs["embedded_count"], 3);
    assert_eq!(jobs["embed_job"]["done"], 3);
    assert_eq!(jobs["embed_job"]["skipped"], 0);
    assert_eq!(jobs["embed_job"]["failed"], 0);

    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{other_id}/ai/embed-batch"),
            Some(&env.admin_tok),
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let _ = wait_job_done(&env, other_id, "embed_job").await;

    // Verify stored vector in SQLite is 768-dim (3072 bytes) and L2-normalized.
    let (model, dim, blob): (String, i64, Vec<u8>) = sqlx::query_as(
        "SELECT model, dim, vector FROM photo_embeddings WHERE path = '/local/Main/a_warm1.jpg'",
    )
    .fetch_one(&env.st.db)
    .await
    .unwrap();
    assert_eq!(model, "gemini-embedding-2");
    assert_eq!(dim, 768);
    assert_eq!(blob.len(), 768 * 4);
    let norm_sq: f64 = blob
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| {
            let v = f32::from_le_bytes(c) as f64;
            v * v
        })
        .sum();
    assert!(
        (norm_sq.sqrt() - 1.0).abs() < 1e-4,
        "stored vector must be L2-normalized, got norm={}",
        norm_sq.sqrt()
    );

    // Incremental skip: re-running embed-batch without force skips all 3 photos and makes 0 new API calls.
    let img_calls_before = mock_state.embed_image_calls.load(Ordering::SeqCst);
    let r = env
        .call(
            "POST",
            &format!("/api/galleries/{main_id}/ai/embed-batch"),
            Some(&env.admin_tok),
            Some(json!({"force": false})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let jobs2 = wait_job_done(&env, main_id, "embed_job").await;
    assert_eq!(jobs2["embed_job"]["done"], 0);
    assert_eq!(jobs2["embed_job"]["skipped"], 3);
    assert_eq!(
        mock_state.embed_image_calls.load(Ordering::SeqCst),
        img_calls_before
    );

    // Public gallery detail now advertises semantic search capability & has_embedding=true.
    let r = env.call("GET", "/api/g/main-art", None, None).await;
    assert_eq!(r.status, StatusCode::OK);
    let detail = r.json();
    assert_eq!(detail["search_capabilities"]["keyword"], true);
    assert_eq!(detail["search_capabilities"]["semantic"], true);
    assert_eq!(detail["search_capabilities"]["embedded_count"], 3);
    assert!(detail["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|it| it["has_embedding"] == true));

    // 3) Semantic search for "ocean" (zero keyword match with filename c_cool.jpg) finds c_cool.jpg first!
    let text_calls_before = mock_state.embed_text_calls.load(Ordering::SeqCst);
    let r = env
        .call(
            "GET",
            "/api/g/main-art/search?q=ocean&mode=semantic",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let sem_resp = r.json();
    assert_eq!(sem_resp["mode_used"], "semantic");
    assert_eq!(sem_resp["semantic_available"], true);
    let sem_hits = sem_resp["hits"].as_array().unwrap();
    assert!(!sem_hits.is_empty());
    assert_eq!(sem_hits[0]["item"]["rel"], "c_cool.jpg");
    assert_eq!(sem_hits[0]["match_kind"], "semantic");
    assert!(sem_hits.iter().all(
        |h| h["item"]["rel"] != "d_hidden_secret.jpg" && h["item"]["rel"] != "leak_sunset.jpg"
    ));
    assert_eq!(
        mock_state.embed_text_calls.load(Ordering::SeqCst),
        text_calls_before + 1
    );

    // Repeat same query -> served from TTL cache with 0 new external calls!
    let r = env
        .call(
            "GET",
            "/api/g/main-art/search?q=ocean&mode=semantic",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        mock_state.embed_text_calls.load(Ordering::SeqCst),
        text_calls_before + 1
    );

    // Updating AI settings clears query_cache so the same query re-embeds cleanly.
    let r = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({"vision_style": "editorial"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = env
        .call(
            "GET",
            "/api/g/main-art/search?q=ocean&mode=semantic",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        mock_state.embed_text_calls.load(Ordering::SeqCst),
        text_calls_before + 2
    );

    // Over-long search query (> 256 chars) is rejected with 400 Bad Request without calling provider.
    let long_q = "a".repeat(257);
    let r = env
        .call(
            "GET",
            &format!("/api/g/main-art/search?q={long_q}&mode=semantic"),
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        mock_state.embed_text_calls.load(Ordering::SeqCst),
        text_calls_before + 2
    );

    // Hybrid search combining semantic ("日落" -> axis 0) and keyword ("京都" -> a_warm1.jpg).
    let r = env
        .call(
            "GET",
            "/api/g/main-art/search?q=%E4%BA%AC%E9%83%BD%20%E6%97%A5%E8%90%BD&mode=hybrid",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let hyb = r.json();
    assert_eq!(hyb["mode_used"], "hybrid");
    let hyb_hits = hyb["hits"].as_array().unwrap();
    assert_eq!(hyb_hits[0]["item"]["rel"], "a_warm1.jpg");
    assert_eq!(hyb_hits[0]["match_kind"], "hybrid");
    assert!(hyb_hits.iter().all(
        |h| h["item"]["rel"] != "d_hidden_secret.jpg" && h["item"]["rel"] != "leak_sunset.jpg"
    ));

    // 4) Visual similarity with embeddings: ZERO external API calls, excludes self, ranks warm2 above cool.
    let img_calls = mock_state.embed_image_calls.load(Ordering::SeqCst);
    let txt_calls = mock_state.embed_text_calls.load(Ordering::SeqCst);
    let r = env
        .call("GET", "/api/g/main-art/similar?rel=a_warm1.jpg", None, None)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let sim = r.json();
    assert_eq!(sim["method"], "embedding");
    let sim_hits = sim["hits"].as_array().unwrap();
    assert_eq!(sim_hits.len(), 2);
    assert_eq!(sim_hits[0]["item"]["rel"], "b_warm2.jpg");
    assert_eq!(sim_hits[1]["item"]["rel"], "c_cool.jpg");
    assert!(sim_hits[0]["score"].as_f64().unwrap() > 0.95);
    assert!(sim_hits[1]["score"].as_f64().unwrap() < 0.3);
    assert_eq!(
        mock_state.embed_image_calls.load(Ordering::SeqCst),
        img_calls
    );
    assert_eq!(
        mock_state.embed_text_calls.load(Ordering::SeqCst),
        txt_calls
    );

    // Hidden photo cannot be queried via /similar and path traversal is rejected.
    let r = env
        .call(
            "GET",
            "/api/g/main-art/similar?rel=d_hidden_secret.jpg",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = env
        .call(
            "GET",
            "/api/g/main-art/similar?rel=../Other/leak_sunset.jpg",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // 5) Private & password gallery access boundaries on /search and /similar.
    let r = env
        .call("GET", "/api/g/private-vault/search?q=ocean", None, None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = env
        .call(
            "GET",
            "/api/g/private-vault/similar?rel=a_warm1.jpg",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    let r = env
        .call("GET", "/api/g/secret-pass/search?q=ocean", None, None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.json()["need_password"], true);
    let r = env
        .call(
            "GET",
            "/api/g/secret-pass/similar?rel=a_warm1.jpg",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Unlock password gallery and verify both /search and /similar work with the guest token.
    let r = env
        .call(
            "POST",
            "/api/g/secret-pass/unlock",
            None,
            Some(json!({"password": "gallery-pass-99"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let gtok = r.json()["token"].as_str().unwrap().to_string();

    let r = env
        .call(
            "GET",
            &format!("/api/g/secret-pass/search?q=ocean&mode=semantic&t={gtok}"),
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["hits"][0]["item"]["rel"], "c_cool.jpg");

    let r = env
        .call(
            "GET",
            &format!("/api/g/secret-pass/similar?rel=a_warm1.jpg&t={gtok}"),
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["method"], "embedding");
    assert_eq!(r.json()["hits"][0]["item"]["rel"], "b_warm2.jpg");

    // 6) File rename preserves photo_embeddings under the new path; delete cleans it up.
    let r = env
        .call(
            "POST",
            "/api/fs/rename",
            Some(&env.admin_tok),
            Some(json!({"path": "/local/Main/a_warm1.jpg", "new_name": "a_warm1_renamed.jpg"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());

    let old_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM photo_embeddings WHERE path = '/local/Main/a_warm1.jpg'",
    )
    .fetch_one(&env.st.db)
    .await
    .unwrap();
    let new_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM photo_embeddings WHERE path = '/local/Main/a_warm1_renamed.jpg'",
    )
    .fetch_one(&env.st.db)
    .await
    .unwrap();
    assert_eq!(old_cnt, 0);
    assert_eq!(new_cnt, 1);

    // Verify /similar works seamlessly on the renamed photo using its preserved embedding.
    let r = env
        .call(
            "GET",
            "/api/g/main-art/similar?rel=a_warm1_renamed.jpg",
            None,
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.json()["method"], "embedding");
    assert_eq!(r.json()["hits"][0]["item"]["rel"], "b_warm2.jpg");

    // Deleting the file cleans up its photo_embeddings row.
    let r = env
        .call(
            "POST",
            "/api/fs/delete",
            Some(&env.admin_tok),
            Some(json!({"path": "/local/Main/a_warm1_renamed.jpg"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let after_del: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM photo_embeddings WHERE path = '/local/Main/a_warm1_renamed.jpg'",
    )
    .fetch_one(&env.st.db)
    .await
    .unwrap();
    assert_eq!(after_del, 0);
}
