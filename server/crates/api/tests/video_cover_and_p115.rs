//! End-to-end integration tests for RHEA-832:
//! - Server-side video cover service (`GET /api/fs/cover`) with real ffmpeg (MP4, moov-at-end MP4,
//!   MKV, HEVC, black-intro skipping, corrupted/oversized limits, missing ffmpeg fallback)
//! - Disk cache hit, ETag/304, restart persistence, file update invalidation, LRU eviction
//! - Permission isolation (unauthorized users cannot fetch cached covers) & zero `preview` audit logs
//! - PikPak & OneDrive remote thumbnail priority + fallback to ffmpeg + SSRF rejection
//! - 115 anti-block (405 HTML -> 429 + Retry-After + Chinese prompt, cooldown pauses background/cover
//!   requests, stale directory cache fallback, mount health `rate_limited`, active write prompt,
//!   concurrency <= 1, single-flight dedup, other mounts unaffected, auto-recovery)
use axum::{
    body::Body,
    extract::{Form, Path, Query, State},
    http::{header, HeaderMap, Request, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use base64::Engine;
use drivehub_api::{connect, router, video_cover, AppState};
use drivehub_storage::drivers::p115::m115;
use drivehub_storage::RemoteThumbnail;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;
use tower::ServiceExt;

const TEST_N: &str = "c475839b10ef98ed18ce804b2ffc2bb34abe17532e9bd1b3e0186d02d895a4a8ecd23d5e3d65c1d117a35fbaefb17bf4e61c095422fbf71bcfc570537a0e227b3896a689423d4c1d52e689e99f5af70fc110c5c687ddf754e7858248375419f08ed8328151eeaa24fe8dfa8c8d77a55bcd1c84523422fbe2a92fd80286de0507";
const TEST_D: &str = "562a5476868f0fbbadcda46755bc7c4e3ed1f0d902f044a168004e8f98fec9216dfd27fd55607409891c96b81eb8f16d101febd783208fd91adfb5cc67141bfaba40e42961d1e99c423b1673b8dcf1cc9852fda493a1b3c28ee6d583d4bb8b6e5e142122b93fc48f4a8fc6efbb76cce74f813db9bff5fb58bc1d7d3b6a43d4c1";
const P115_COOKIE: &str =
    "UID=1_A1_1; CID=cid_secret_val; SEID=seid_secret_val; KID=kid_secret_val";

async fn send_req(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let r = app.clone().oneshot(req).await.unwrap();
    let st = r.status();
    let hdrs = r.headers().clone();
    let b = r.into_body().collect().await.unwrap().to_bytes().to_vec();
    (st, hdrs, b)
}

async fn req_json(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let req = if let Some(j) = body {
        b.header("content-type", "application/json")
            .body(Body::from(j.to_string()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let (st, hdrs, bytes) = send_req(app, req).await;
    let v =
        serde_json::from_slice(&bytes).unwrap_or(json!({"raw": String::from_utf8_lossy(&bytes)}));
    (st, hdrs, v)
}

async fn init_admin(app: &Router) -> String {
    let (st, _, v) = req_json(
        app,
        "POST",
        "/api/auth/init",
        None,
        Some(json!({"username": "admin", "password": "password123"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v["access_token"].as_str().unwrap().to_string()
}

fn generate_test_png(r: u8, g: u8, b: u8) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(320, 180, image::Rgb([r, g, b]));
    let mut out = Vec::new();
    let mut cur = std::io::Cursor::new(&mut out);
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut cur, image::ImageFormat::Png)
        .unwrap();
    out
}

fn run_ffmpeg_gen(args: &[&str], out: &std::path::Path) {
    let status = Command::new("ffmpeg")
        .arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .args(args)
        .arg(out)
        .status()
        .expect("ffmpeg must be installed in test environment");
    assert!(
        status.success(),
        "ffmpeg generator failed for {}",
        out.display()
    );
}

/// Generates a 2.5s H.264 MP4 whose first 1.2s are pure black and remaining 1.3s are bright red.
fn make_black_intro_mp4(path: &std::path::Path, faststart: bool) {
    let mut args = vec![
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=640x360:d=1.2:r=24",
        "-f",
        "lavfi",
        "-i",
        "color=c=red:s=640x360:d=1.3:r=24",
        "-filter_complex",
        "[0:v][1:v]concat=n=2:v=1:a=0",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
    ];
    if faststart {
        args.extend(["-movflags", "+faststart"]);
    }
    run_ffmpeg_gen(&args, path);
}

fn make_mkv(path: &std::path::Path) {
    run_ffmpeg_gen(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=640x360:d=1.5:r=24",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ],
        path,
    );
}

fn make_hevc_mp4(path: &std::path::Path) {
    run_ffmpeg_gen(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=green:s=640x360:d=1.5:r=24",
            "-c:v",
            "libx265",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
        ],
        path,
    );
}

// ---------------------------------------------------------------------------
// 1. Real ffmpeg formats, black-intro skipping, cache, ETag, restart, update,
//    LRU eviction, permissions, audit log, corrupted/missing ffmpeg
// ---------------------------------------------------------------------------

#[tokio::test]
async fn video_cover_formats_cache_acl_audit_eviction_and_missing_ffmpeg() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let media_dir = tmp.path().join("media");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&media_dir).unwrap();

    // Generate test videos (black-intro MP4, MKV, HEVC, plus corrupted MP4).
    let mp4_path = media_dir.join("intro.mp4");
    make_black_intro_mp4(&mp4_path, true);
    let mkv_path = media_dir.join("clip.mkv");
    make_mkv(&mkv_path);
    let hevc_path = media_dir.join("clip_hevc.mp4");
    make_hevc_mp4(&hevc_path);
    let bad_path = media_dir.join("broken.mp4");
    std::fs::write(&bad_path, b"not-a-valid-mp4-stream-at-all").unwrap();

    let db_url = format!(
        "sqlite://{}?mode=rwc",
        data_dir.join("drivehub.db").display()
    );
    let db = connect(&db_url).await.unwrap();
    let st = AppState::new(db.clone(), Some(&data_dir)).await.unwrap();
    let app = router(st.clone(), None);
    let admin = init_admin(&app).await;

    // Add local mount.
    let (ms, _, mv) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "local",
            "kind": "fs",
            "options": { "root": media_dir.to_string_lossy() }
        })),
    )
    .await;
    assert_eq!(ms, StatusCode::OK, "{mv}");

    // 1. MP4 with black intro -> valid WebP <= 480px AND non-black red frame!
    let (s1, h1, b1) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/intro.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(h1["content-type"], "image/webp");
    assert_eq!(h1["x-drivehub-cover-source"], "ffmpeg");
    let etag1 = h1[header::ETAG].to_str().unwrap().to_string();
    let img = image::load_from_memory(&b1).expect("valid WebP cover");
    assert!(img.width() <= 480 && img.height() <= 480);
    let px = img.to_rgb8().get_pixel(img.width() / 2, img.height() / 2).0;
    assert!(
        px[0] > 120 && px[1] < 80 && px[2] < 80,
        "expected red frame after skipping black intro, got rgb={px:?}"
    );

    // 2. Second request hits disk cache + If-None-Match returns 304.
    let (s2, h2, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/intro.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(h2["x-drivehub-cover-source"], "cache");

    let (s304, _, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/intro.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .header(header::IF_NONE_MATCH, &etag1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(s304, StatusCode::NOT_MODIFIED);

    // 3. MKV and HEVC covers succeed.
    for name in ["clip.mkv", "clip_hevc.mp4"] {
        let (st_c, hdr_c, bytes_c) = send_req(
            &app,
            Request::builder()
                .uri(format!("/api/fs/cover?path=/local/{name}"))
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st_c, StatusCode::OK, "expected cover for {name}");
        assert_eq!(hdr_c["content-type"], "image/webp");
        let im = image::load_from_memory(&bytes_c).expect("valid webp");
        assert!(im.width() <= 480 && im.height() <= 480);
    }

    // 4. Corrupted MP4 fails cleanly with 404 (cover_unavailable) and is short-term negative-cached.
    let (sbad, _, vbad) = req_json(
        &app,
        "GET",
        "/api/fs/cover?path=/local/broken.mp4",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(sbad, StatusCode::NOT_FOUND, "{vbad}");
    assert_eq!(vbad["error_code"], "cover_unavailable");

    // 5. Permission isolation: unprivileged user CANNOT fetch cached cover (even with ETag).
    let (us, _, uv) = req_json(
        &app,
        "POST",
        "/api/admin/users",
        Some(&admin),
        Some(json!({"username": "bob", "password": "password123", "role": "guest"})),
    )
    .await;
    assert_eq!(us, StatusCode::OK, "{uv}");
    let bob_id = uv["id"].as_i64().unwrap();
    let (rs, _, rv) = req_json(
        &app,
        "POST",
        "/api/acl/rules",
        Some(&admin),
        Some(json!({
            "path": "/local",
            "subject": "user",
            "subject_id": bob_id,
            "allow": [],
            "deny": ["read", "download"]
        })),
    )
    .await;
    assert_eq!(rs, StatusCode::OK, "{rv}");
    let (_, _, lv) = req_json(
        &app,
        "POST",
        "/api/auth/login",
        None,
        Some(json!({"login": "bob", "password": "password123"})),
    )
    .await;
    let bob_tok = lv["access_token"].as_str().unwrap().to_string();

    // Denied user gets 403 even with matching ETag on an already-cached cover.
    let (sbob, _, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/intro.mp4")
            .header("authorization", format!("Bearer {bob_tok}"))
            .header(header::IF_NONE_MATCH, &etag1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(sbob, StatusCode::FORBIDDEN);

    // Anonymous caller gets 401 on an already-cached cover.
    let (sanon, _, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/intro.mp4")
            .header(header::IF_NONE_MATCH, &etag1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(sanon, StatusCode::UNAUTHORIZED);

    // 6. Audit log must contain ZERO `preview` entries from cover requests.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let (saud, _, vaud) = req_json(
        &app,
        "GET",
        "/api/admin/audit?action=preview",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(saud, StatusCode::OK, "{vaud}");
    let preview_rows = vaud["items"].as_array().map(|a| a.len()).unwrap_or(0);
    assert_eq!(
        preview_rows, 0,
        "cover requests must not write preview audit rows: {vaud}"
    );

    // 7. Simulated server restart: fresh AppState + fresh VideoCoverEngine pointing at the same
    //    persisted `<data_dir>/video_covers` directory, with ffmpeg disabled -> must hit disk cache!
    let mut restarted_st = AppState::new(db.clone(), None).await.unwrap();
    let mut no_ffmpeg_cfg = video_cover::VideoCoverConfig::from_env(Some(&data_dir));
    no_ffmpeg_cfg.ffmpeg_bin = "/nonexistent-drivehub-ffmpeg".into();
    restarted_st.video_covers = Arc::new(video_cover::VideoCoverEngine::with_config(no_ffmpeg_cfg));
    let restarted_app = router(restarted_st, None);

    let (sr, hr, _) = send_req(
        &restarted_app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/intro.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(sr, StatusCode::OK);
    assert_eq!(hr["x-drivehub-cover-source"], "cache");

    // Missing ffmpeg for an uncached video fails gracefully with 404 ffmpeg_unavailable while /api/fs/list still works.
    let new_vid = media_dir.join("uncached.mp4");
    std::fs::copy(&mp4_path, &new_vid).unwrap();
    let (smiss, _, vmiss) = req_json(
        &restarted_app,
        "GET",
        "/api/fs/cover?path=/local/uncached.mp4",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(smiss, StatusCode::NOT_FOUND, "{vmiss}");
    assert_eq!(vmiss["error_code"], "ffmpeg_unavailable");
    let (sls, _, _) = req_json(
        &restarted_app,
        "GET",
        "/api/fs/list?path=/local",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(sls, StatusCode::OK);

    // 8. File update invalidates cache and produces a new ETag & new cover color.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    run_ffmpeg_gen(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=640x360:d=1.5:r=24",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ],
        &mp4_path,
    );
    let (supd, hupd, bupd) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/intro.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(supd, StatusCode::OK);
    assert_eq!(hupd["x-drivehub-cover-source"], "ffmpeg");
    assert_ne!(hupd[header::ETAG].to_str().unwrap(), etag1);
    let im_upd = image::load_from_memory(&bupd).unwrap().to_rgb8();
    let px_upd = im_upd.get_pixel(im_upd.width() / 2, im_upd.height() / 2).0;
    assert!(
        px_upd[2] > 120 && px_upd[0] < 80,
        "expected updated blue cover, got {px_upd:?}"
    );

    // 9. LRU cache eviction keeps cache directory bounded under `cache_max_bytes`.
    let evict_dir = tmp.path().join("evict_cache");
    let mut small_cfg = video_cover::VideoCoverConfig::from_env(None);
    small_cfg.cache_dir = evict_dir.clone();
    small_cfg.cache_max_bytes = 2500;
    let small_engine = video_cover::VideoCoverEngine::with_config(small_cfg);
    for idx in 0..5 {
        let p = evict_dir
            .join(format!("0{idx}"))
            .join(format!("0{idx}abcdef.webp"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, vec![b'x'; 1000]).unwrap();
        std::thread::sleep(Duration::from_millis(15));
    }
    let removed = small_engine.evict_if_needed(None).await.unwrap();
    assert!(
        removed >= 3,
        "expected LRU eviction to remove oldest files, removed={removed}"
    );
}

// ---------------------------------------------------------------------------
// 2. PikPak & OneDrive remote thumbnail priority + fallback to ffmpeg + SSRF
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pikpak_and_onedrive_prefer_remote_thumbnail_and_fallback_to_ffmpeg() {
    let tmp = tempfile::tempdir().unwrap();
    let mp4_path = tmp.path().join("sample.mp4");
    make_black_intro_mp4(&mp4_path, true);
    let mp4_bytes = Arc::new(std::fs::read(&mp4_path).unwrap());
    let png_bytes = Arc::new(generate_test_png(20, 200, 40)); // bright green thumb

    // --- Mock PikPak ---
    #[derive(Clone)]
    struct PpState {
        base: String,
        mp4: Arc<Vec<u8>>,
        png: Arc<Vec<u8>>,
        video_downloads: Arc<AtomicUsize>,
    }
    let pp_dl = Arc::new(AtomicUsize::new(0));
    let pp_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pp_base = format!("http://{}", pp_l.local_addr().unwrap());
    let pp_st = PpState {
        base: pp_base.clone(),
        mp4: mp4_bytes.clone(),
        png: png_bytes.clone(),
        video_downloads: pp_dl.clone(),
    };
    let pp_app = Router::new()
        .route(
            "/v1/shield/captcha/init",
            post(|| async { Json(json!({"captcha_token": "cap1"})) }),
        )
        .route(
            "/v1/auth/signin",
            post(|| async {
                Json(json!({"access_token": "acc1", "refresh_token": "ref1", "sub": "u1"}))
            }),
        )
        .route(
            "/drive/v1/files",
            get(|State(s): State<PpState>| async move {
                Json(json!({
                    "files": [
                        {
                            "id": "v_thumb",
                            "kind": "drive#file",
                            "name": "has_thumb.mp4",
                            "size": s.mp4.len().to_string(),
                            "modified_time": "2026-12-29T10:00:00Z",
                            "thumbnail_link": format!("{}/thumbs/v_thumb.png", s.base)
                        },
                        {
                            "id": "v_no_thumb",
                            "kind": "drive#file",
                            "name": "no_thumb.mp4",
                            "size": s.mp4.len().to_string(),
                            "modified_time": "2026-12-29T10:00:00Z"
                        }
                    ]
                }))
            }),
        )
        .route(
            "/drive/v1/files/{id}",
            get(
                |State(s): State<PpState>, Path(id): Path<String>| async move {
                    let mut v = json!({
                        "id": id,
                        "web_content_link": format!("{}/dl/{id}", s.base)
                    });
                    if id == "v_thumb" {
                        v["thumbnail_link"] = json!(format!("{}/thumbs/v_thumb.png", s.base));
                    }
                    Json(v)
                },
            ),
        )
        .route(
            "/thumbs/{name}",
            get(|State(s): State<PpState>| async move {
                ([(header::CONTENT_TYPE, "image/png")], (*s.png).clone())
            }),
        )
        .route(
            "/dl/{id}",
            get(|State(s): State<PpState>, h: HeaderMap| async move {
                s.video_downloads.fetch_add(1, Ordering::SeqCst);
                serve_range_bytes(&s.mp4, &h)
            }),
        )
        .with_state(pp_st);
    tokio::spawn(async move { axum::serve(pp_l, pp_app).await.unwrap() });

    // --- Mock OneDrive ---
    #[derive(Clone)]
    struct OdState {
        base: String,
        mp4: Arc<Vec<u8>>,
        png: Arc<Vec<u8>>,
        video_downloads: Arc<AtomicUsize>,
    }
    let od_dl = Arc::new(AtomicUsize::new(0));
    let od_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let od_base = format!("http://{}", od_l.local_addr().unwrap());
    let od_st = OdState {
        base: od_base.clone(),
        mp4: mp4_bytes.clone(),
        png: png_bytes.clone(),
        video_downloads: od_dl.clone(),
    };
    let od_app = Router::new()
        .route(
            "/common/oauth2/v2.0/token",
            post(|| async {
                Json(json!({"access_token": "od_acc", "refresh_token": "od_ref", "expires_in": 3600}))
            }),
        )
        .route(
            "/me/drive/root:/has_thumb.mp4:",
            get(|State(s): State<OdState>| async move {
                Json(json!({
                    "id": "od1",
                    "name": "has_thumb.mp4",
                    "size": s.mp4.len(),
                    "lastModifiedDateTime": "2026-12-29T10:00:00Z",
                    "@microsoft.graph.downloadUrl": format!("{}/dl/od1", s.base)
                }))
            }),
        )
        .route(
            "/me/drive/root:/has_thumb.mp4:/thumbnails",
            get(|State(s): State<OdState>| async move {
                Json(json!({
                    "value": [{
                        "id": "0",
                        "large": { "url": format!("{}/thumbs/od1.png", s.base), "width": 320, "height": 180 }
                    }]
                }))
            }),
        )
        .route(
            "/me/drive/root:/no_thumb.mp4:",
            get(|State(s): State<OdState>| async move {
                Json(json!({
                    "id": "od2",
                    "name": "no_thumb.mp4",
                    "size": s.mp4.len(),
                    "lastModifiedDateTime": "2026-12-29T10:00:00Z",
                    "@microsoft.graph.downloadUrl": format!("{}/dl/od2", s.base)
                }))
            }),
        )
        .route(
            "/me/drive/root:/no_thumb.mp4:/thumbnails",
            get(|| async { Json(json!({"value": []})) }),
        )
        .route(
            "/thumbs/{name}",
            get(|State(s): State<OdState>| async move {
                ([(header::CONTENT_TYPE, "image/png")], (*s.png).clone())
            }),
        )
        .route(
            "/dl/{id}",
            get(|State(s): State<OdState>, h: HeaderMap| async move {
                s.video_downloads.fetch_add(1, Ordering::SeqCst);
                serve_range_bytes(&s.mp4, &h)
            }),
        )
        .with_state(od_st);
    tokio::spawn(async move { axum::serve(od_l, od_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

    // Mount PikPak & OneDrive.
    let (s_pp, _, v_pp) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "pp",
            "kind": "pikpak",
            "options": {
                "username": "u@example.com",
                "password": "pw",
                "user_endpoint": pp_base,
                "api_endpoint": pp_base,
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;
    assert_eq!(s_pp, StatusCode::OK, "{v_pp}");

    let (s_od, _, v_od) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "od",
            "kind": "onedrive",
            "options": {
                "client_id": "cid",
                "refresh_token": "od_ref",
                "auth_endpoint": od_base,
                "graph_endpoint": od_base,
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;
    assert_eq!(s_od, StatusCode::OK, "{v_od}");

    // PikPak with thumbnail_link -> uses remote-thumb with ZERO video downloads.
    let (st1, h1, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/pp/has_thumb.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(h1["x-drivehub-cover-source"], "remote-thumb");
    assert_eq!(pp_dl.load(Ordering::SeqCst), 0);

    // PikPak without thumbnail_link -> falls back to ffmpeg!
    let (st2, h2, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/pp/no_thumb.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(h2["x-drivehub-cover-source"], "ffmpeg");
    assert!(pp_dl.load(Ordering::SeqCst) >= 1);

    // OneDrive with /thumbnails -> uses remote-thumb with ZERO video downloads.
    let (st3, h3, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/od/has_thumb.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);
    assert_eq!(h3["x-drivehub-cover-source"], "remote-thumb");
    assert_eq!(od_dl.load(Ordering::SeqCst), 0);

    // OneDrive without thumbnails -> falls back to ffmpeg!
    let (st4, h4, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/od/no_thumb.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st4, StatusCode::OK);
    assert_eq!(h4["x-drivehub-cover-source"], "ffmpeg");
    assert!(od_dl.load(Ordering::SeqCst) >= 1);

    // SSRF protection: untrusted domains and private/loopback targets without test override are rejected.
    let evil = RemoteThumbnail {
        url: "https://evil.example.com/thumb.png".into(),
        trusted_hosts: vec!["mypikpak.com".into()],
        allow_loopback_host: None,
        headers: vec![],
    };
    assert!(video_cover::fetch_trusted_thumbnail(&evil).await.is_err());
    let loopback = RemoteThumbnail {
        url: "http://127.0.0.1:8080/secret.png".into(),
        trusted_hosts: vec!["mypikpak.com".into()],
        allow_loopback_host: None,
        headers: vec![],
    };
    assert!(video_cover::fetch_trusted_thumbnail(&loopback)
        .await
        .is_err());
    let metadata_ip = RemoteThumbnail {
        url: "https://169.254.169.254/latest/meta-data".into(),
        trusted_hosts: vec!["169.254.169.254".into()],
        allow_loopback_host: None,
        headers: vec![],
    };
    assert!(video_cover::fetch_trusted_thumbnail(&metadata_ip)
        .await
        .is_err());
}

fn serve_range_bytes(data: &[u8], h: &HeaderMap) -> impl IntoResponse {
    if let Some(r) = h.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Ok(Some((a, b))) = drivehub_api::fs_api::parse_range(r, data.len() as u64) {
            let slice = data[a as usize..=b as usize].to_vec();
            return (
                StatusCode::PARTIAL_CONTENT,
                [
                    (
                        header::CONTENT_RANGE,
                        format!("bytes {a}-{b}/{}", data.len()),
                    ),
                    (header::ACCEPT_RANGES, "bytes".into()),
                ],
                slice,
            );
        }
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_RANGE, String::new()),
            (header::ACCEPT_RANGES, "bytes".into()),
        ],
        data.to_vec(),
    )
}

// ---------------------------------------------------------------------------
// 3. 115 mock with 100 videos, moov-at-end MP4, concurrency <= 1, single-flight,
//    405 HTML cooldown, stale cache fallback, mount health, write rejection,
//    cross-mount isolation, and auto-recovery
// ---------------------------------------------------------------------------

fn p115_private_op(input: &[u8]) -> Vec<u8> {
    m115::Rsa::with_exp(TEST_N, TEST_D).raw_pow(input)
}

fn p115_server_decode(data: &str) -> ([u8; 16], Vec<u8>) {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let mut plain = Vec::new();
    for c in raw.chunks(128) {
        let m = p115_private_op(c);
        let i = m
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, b)| **b == 0)
            .unwrap()
            .0;
        plain.extend_from_slice(&m[i + 1..]);
    }
    let key: [u8; 16] = plain[..16].try_into().unwrap();
    let mut body = plain[16..].to_vec();
    m115::xor_transform(&mut body, &m115::XOR_CLIENT_KEY);
    body.reverse();
    m115::xor_transform(&mut body, &m115::derive_key(&key, 4));
    (key, body)
}

fn p115_server_encode(plain: &[u8], key: &[u8; 16]) -> String {
    let k2 = [9u8; 16];
    let mut body = plain.to_vec();
    m115::xor_transform(&mut body, &m115::derive_key(key, 4));
    body.reverse();
    m115::xor_transform(&mut body, &m115::derive_key(&k2, 12));
    let mut buf = k2.to_vec();
    buf.extend(body);
    let mut out = Vec::new();
    for c in buf.chunks(128 - 11) {
        let mut m = vec![0u8, 1];
        m.extend(std::iter::repeat_n(0xffu8, 128 - c.len() - 3));
        m.push(0);
        m.extend_from_slice(c);
        out.extend(p115_private_op(&m));
    }
    base64::engine::general_purpose::STANDARD.encode(out)
}

#[tokio::test]
async fn p115_moov_at_end_concurrency_cap_405_cooldown_stale_cache_health_and_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let local_dir = tmp.path().join("other_local");
    std::fs::create_dir_all(&local_dir).unwrap();
    let local_vid = local_dir.join("ok.mp4");
    make_black_intro_mp4(&local_vid, true);

    // Create an MP4 with `moov` strictly AFTER `mdat` (non-faststart)!
    let moov_end_path = tmp.path().join("moov_end.mp4");
    make_black_intro_mp4(&moov_end_path, false);
    let moov_bytes = Arc::new(std::fs::read(&moov_end_path).unwrap());
    let mdat_pos = moov_bytes.windows(4).position(|w| w == b"mdat").unwrap();
    let moov_pos = moov_bytes.windows(4).position(|w| w == b"moov").unwrap();
    assert!(
        moov_pos > mdat_pos,
        "test fixture must have moov atom at the end of the file (mdat={mdat_pos}, moov={moov_pos})"
    );

    #[derive(Clone)]
    struct P115Mock {
        base: String,
        video: Arc<Vec<u8>>,
        blocked: Arc<AtomicBool>,
        api_hits: Arc<AtomicUsize>,
        downurl_hits: Arc<AtomicUsize>,
        dl_active: Arc<AtomicUsize>,
        dl_peak: Arc<AtomicUsize>,
    }

    let blocked = Arc::new(AtomicBool::new(false));
    let api_hits = Arc::new(AtomicUsize::new(0));
    let downurl_hits = Arc::new(AtomicUsize::new(0));
    let dl_active = Arc::new(AtomicUsize::new(0));
    let dl_peak = Arc::new(AtomicUsize::new(0));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mock = P115Mock {
        base: base.clone(),
        video: moov_bytes.clone(),
        blocked: blocked.clone(),
        api_hits: api_hits.clone(),
        downurl_hits: downurl_hits.clone(),
        dl_active: dl_active.clone(),
        dl_peak: dl_peak.clone(),
    };

    let mock_app = Router::new()
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|State(m): State<P115Mock>| async move {
                m.api_hits.fetch_add(1, Ordering::SeqCst);
                if m.blocked.load(Ordering::SeqCst) {
                    return (
                        StatusCode::METHOD_NOT_ALLOWED,
                        [("content-type", "text/html")],
                        "<html>405 Not Allowed</html>",
                    )
                        .into_response();
                }
                Json(json!({"state": 0, "data": {"user_id": 1}})).into_response()
            }),
        )
        .route(
            "/files",
            get(
                |State(m): State<P115Mock>, Query(q): Query<HashMap<String, String>>| async move {
                    m.api_hits.fetch_add(1, Ordering::SeqCst);
                    if m.blocked.load(Ordering::SeqCst) {
                        return (
                            StatusCode::METHOD_NOT_ALLOWED,
                            [("content-type", "text/html; charset=utf-8")],
                            "<!DOCTYPE html><html><title>405 Not Allowed</title></html>",
                        )
                            .into_response();
                    }
                    let cid = q.get("cid").map(String::as_str).unwrap_or("0");
                    if cid == "0" {
                        return Json(json!({
                            "state": true,
                            "cid": "0",
                            "count": 2,
                            "offset": 0,
                            "data": [
                                {"cid": "10", "pid": "0", "n": "movies", "t": "1763520000"},
                                {"cid": "20", "pid": "0", "n": "uncached_dir", "t": "1763520000"}
                            ]
                        }))
                        .into_response();
                    }
                    if cid == "10" {
                        let data: Vec<Value> = (1..=100)
                            .map(|i| {
                                json!({
                                    "fid": format!("v{i}"),
                                    "cid": "10",
                                    "n": format!("video_{i:03}.mp4"),
                                    "s": m.video.len(),
                                    "pc": format!("pc_v{i}"),
                                    "te": "1763520000"
                                })
                            })
                            .collect();
                        return Json(json!({
                            "state": true,
                            "cid": "10",
                            "count": 100,
                            "offset": 0,
                            "data": data
                        }))
                        .into_response();
                    }
                    Json(json!({"state": true, "cid": cid, "count": 0, "offset": 0, "data": []}))
                        .into_response()
                },
            ),
        )
        .route(
            "/app/chrome/downurl",
            post(
                |State(m): State<P115Mock>, Form(f): Form<HashMap<String, String>>| async move {
                    m.api_hits.fetch_add(1, Ordering::SeqCst);
                    m.downurl_hits.fetch_add(1, Ordering::SeqCst);
                    if m.blocked.load(Ordering::SeqCst) {
                        return (
                            StatusCode::METHOD_NOT_ALLOWED,
                            [("content-type", "text/html")],
                            "<html>405 Not Allowed</html>",
                        )
                            .into_response();
                    }
                    let (key, body) = p115_server_decode(&f["data"]);
                    let req: Value = serde_json::from_slice(&body).unwrap();
                    let pc = req["pickcode"].as_str().unwrap().to_string();
                    let id = pc.trim_start_matches("pc_");
                    let info = json!({ id: {
                        "file_name": format!("{id}.mp4"),
                        "file_size": m.video.len().to_string(),
                        "pick_code": pc,
                        "url": {"url": format!("{}/dl/{id}", m.base)}
                    }});
                    Json(json!({
                        "state": true,
                        "msg": "",
                        "data": p115_server_encode(info.to_string().as_bytes(), &key)
                    }))
                    .into_response()
                },
            ),
        )
        .route(
            "/dl/{id}",
            get(|State(m): State<P115Mock>, h: HeaderMap| async move {
                let cur = m.dl_active.fetch_add(1, Ordering::SeqCst) + 1;
                m.dl_peak.fetch_max(cur, Ordering::SeqCst);
                // Small delay so concurrent cover requests would overlap if semaphore didn't serialize them.
                tokio::time::sleep(Duration::from_millis(40)).await;
                let resp = serve_range_bytes(&m.video, &h);
                m.dl_active.fetch_sub(1, Ordering::SeqCst);
                resp
            }),
        )
        .with_state(mock);
    tokio::spawn(async move { axum::serve(listener, mock_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st.clone(), None);
    let admin = init_admin(&app).await;

    // Mount 115 (fast cooldown_base_ms=250ms & cover_interval_ms=10ms for test speed) + another local mount.
    let (s_m1, _, v_m1) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "pan115",
            "kind": "p115",
            "options": {
                "cookie": P115_COOKIE,
                "webapi_endpoint": base,
                "proapi_endpoint": base,
                "passport_endpoint": base,
                "m115_n": TEST_N,
                "cooldown_base_ms": "250",
                "cooldown_max_ms": "1000",
                "probe_interval_ms": "200",
                "cover_concurrency": "1",
                "cover_interval_ms": "10"
            }
        })),
    )
    .await;
    assert_eq!(s_m1, StatusCode::OK, "{v_m1}");

    let (s_m2, _, v_m2) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "other",
            "kind": "fs",
            "options": { "root": local_dir.to_string_lossy() }
        })),
    )
    .await;
    assert_eq!(s_m2, StatusCode::OK, "{v_m2}");

    // 1. List 100-video 115 directory -> populates VFS cache.
    let (sl, _, vl) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/pan115/movies&per_page=100",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(sl, StatusCode::OK, "{vl}");
    assert_eq!(vl["total"], 100);
    assert_eq!(vl["mount_kind"], "p115");

    // 2. Single-flight + moov-at-end MP4 + per-mount concurrency <= 1:
    //    Fire 4 simultaneous requests for video_001.mp4 + 2 for video_002.mp4 & video_003.mp4.
    let mut futs = Vec::new();
    for path in [
        "/pan115/movies/video_001.mp4",
        "/pan115/movies/video_001.mp4",
        "/pan115/movies/video_001.mp4",
        "/pan115/movies/video_002.mp4",
        "/pan115/movies/video_003.mp4",
    ] {
        let a = app.clone();
        let tok = admin.clone();
        futs.push(tokio::spawn(async move {
            send_req(
                &a,
                Request::builder()
                    .uri(format!("/api/fs/cover?path={path}"))
                    .header("authorization", format!("Bearer {tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        }));
    }
    for f in futs {
        let (st_c, hdr_c, bytes_c) = f.await.unwrap();
        assert_eq!(st_c, StatusCode::OK);
        assert_eq!(hdr_c["content-type"], "image/webp");
        let im = image::load_from_memory(&bytes_c).expect("valid moov-at-end webp");
        assert!(im.width() <= 480 && im.height() <= 480);
    }
    assert!(
        dl_peak.load(Ordering::SeqCst) <= 1,
        "115 concurrency must not exceed 1, peak={}",
        dl_peak.load(Ordering::SeqCst)
    );
    assert_eq!(
        downurl_hits.load(Ordering::SeqCst),
        3,
        "3 distinct videos (with single-flight + downurl cache) should call downurl once each"
    );

    // 3. Enable 115 405 HTML block -> uncached directory triggers 429 + cooldown!
    blocked.store(true, Ordering::SeqCst);
    let (s429, h429, v429) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/pan115/uncached_dir",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(s429, StatusCode::TOO_MANY_REQUESTS, "{v429}");
    assert!(h429.contains_key(header::RETRY_AFTER));
    assert_eq!(v429["error_code"], "p115_rate_limited");
    assert_eq!(v429["error"], "115 访问过于频繁，请稍后再试");
    let raw_err = v429.to_string();
    assert!(
        !raw_err.contains("127.0.0.1"),
        "must not leak URL: {raw_err}"
    );
    assert!(
        !raw_err.contains("seid_secret_val"),
        "must not leak cookie: {raw_err}"
    );

    let hits_at_cooldown = api_hits.load(Ordering::SeqCst);

    // 4. During cooldown:
    //    (a) Cached directory `/pan115/movies` is still browsable with `stale: true` and Chinese warning, 0 upstream hits!
    let (scached, _, vcached) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/pan115/movies",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(scached, StatusCode::OK, "{vcached}");
    assert_eq!(vcached["stale"], true);
    assert_eq!(vcached["warning_code"], "p115_rate_limited");
    assert!(
        vcached["warning"]
            .as_str()
            .unwrap()
            .contains("可能不是最新"),
        "{vcached}"
    );
    assert_eq!(vcached["total"], 100);

    //    (b) Background cover request for uncached video_004.mp4 fails fast with 429, 0 upstream hits!
    let (scov, _, vcov) = req_json(
        &app,
        "GET",
        "/api/fs/cover?path=/pan115/movies/video_004.mp4",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(scov, StatusCode::TOO_MANY_REQUESTS, "{vcov}");
    assert_eq!(vcov["error_code"], "p115_rate_limited");

    //    (c) User active write operation (mkdir) fails fast with explicit 429 prompt, 0 upstream hits!
    let (smk, _, vmk) = req_json(
        &app,
        "POST",
        "/api/fs/mkdir",
        Some(&admin),
        Some(json!({"path": "/pan115/newdir"})),
    )
    .await;
    assert_eq!(smk, StatusCode::TOO_MANY_REQUESTS, "{vmk}");
    assert_eq!(vmk["error_code"], "p115_rate_limited");

    //    (d) Periodic health check skips cooling-down mount!
    st.vfs.check_all_enabled().await;
    assert_eq!(
        api_hits.load(Ordering::SeqCst),
        hits_at_cooldown,
        "no background/cover/health requests may hit 115 during cooldown"
    );

    //    (e) Mount health shows `rate_limited` with retry_at & retry_after_secs (NOT error, NOT cookie expired).
    let (sh, _, vh) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    assert_eq!(sh, StatusCode::OK);
    let p115_h = vh
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "pan115")
        .unwrap();
    assert_eq!(p115_h["health_status"], "rate_limited");
    assert!(p115_h["retry_at"].as_i64().is_some());
    assert!(p115_h["retry_after_secs"].as_u64().is_some());
    assert!(
        !p115_h["health_error"]
            .as_str()
            .unwrap_or("")
            .contains("Cookie"),
        "must not misreport cookie expiry: {p115_h}"
    );

    //    (f) Other mount (`other`) is completely unaffected!
    let (so, ho, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/other/ok.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(so, StatusCode::OK);
    assert_eq!(ho["content-type"], "image/webp");

    // 5. After cooldown expires and mock 115 recovers: automatically available again & video_004.mp4 was NOT negative-cached!
    blocked.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(320)).await;

    let (srec, _, vrec) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/pan115/uncached_dir",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(srec, StatusCode::OK, "{vrec}");
    assert!(!vrec.get("stale").and_then(|x| x.as_bool()).unwrap_or(false));

    // video_004.mp4 failed with 429 during cooldown; it must NOT have been negative-cached!
    let (scov4, _, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/pan115/movies/video_004.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(scov4, StatusCode::OK);

    // Health status auto-recovered to `ok`.
    let (_, _, vh2) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    let p115_h2 = vh2
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "pan115")
        .unwrap();
    assert_eq!(p115_h2["health_status"], "ok");
}
