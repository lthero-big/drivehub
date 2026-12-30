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

fn p115_html_json(v: Value) -> axum::response::Response {
    (
        StatusCode::OK,
        [("content-type", "text/html; charset=UTF-8")],
        v.to_string(),
    )
        .into_response()
}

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
                p115_html_json(json!({"state": 0, "data": {"user_id": 1}}))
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
                        return p115_html_json(json!({
                            "state": true,
                            "cid": "0",
                            "count": 2,
                            "offset": 0,
                            "data": [
                                {"cid": "10", "pid": "0", "n": "movies", "t": "1763520000"},
                                {"cid": "20", "pid": "0", "n": "uncached_dir", "t": "1763520000"}
                            ]
                        }));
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
                        return p115_html_json(json!({
                            "state": true,
                            "cid": "10",
                            "count": 100,
                            "offset": 0,
                            "data": data
                        }));
                    }
                    p115_html_json(
                        json!({"state": true, "cid": cid, "count": 0, "offset": 0, "data": []}),
                    )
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
                    p115_html_json(json!({
                        "state": true,
                        "msg": "",
                        "data": p115_server_encode(info.to_string().as_bytes(), &key)
                    }))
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

// ---------------------------------------------------------------------------
// 4. Security & robustness regressions (PR #43 review items 2, 3, 4, 5, 6, 8)
// ---------------------------------------------------------------------------

fn make_black_intro_mp4_with_durations(
    path: &std::path::Path,
    black_secs: f64,
    color: &str,
    color_secs: f64,
) {
    run_ffmpeg_gen(
        &[
            "-f",
            "lavfi",
            "-i",
            &format!("color=c=black:s=320x180:d={black_secs}:r=24"),
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={color}:s=320x180:d={color_secs}:r=24"),
            "-filter_complex",
            "[0:v][1:v]concat=n=2:v=1:a=0",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ],
        path,
    );
}

fn make_large_moov_mp4(path: &std::path::Path, faststart: bool, pad_bytes: usize) {
    let parent = path.parent().unwrap();
    let base = parent.join(format!("base_{}.mp4", rand::random::<u32>()));
    let meta = parent.join(format!("meta_{}.txt", rand::random::<u32>()));
    run_ffmpeg_gen(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=yellow:s=320x180:d=1.5:r=24",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ],
        &base,
    );
    let mut meta_content = String::with_capacity(pad_bytes + 32);
    meta_content.push_str(";FFMETADATA1\ncomment=");
    for _ in 0..pad_bytes {
        meta_content.push('M');
    }
    meta_content.push('\n');
    std::fs::write(&meta, meta_content).unwrap();

    let mut args = vec![
        "-i",
        base.to_str().unwrap(),
        "-i",
        meta.to_str().unwrap(),
        "-map_metadata",
        "1",
        "-c",
        "copy",
    ];
    if faststart {
        args.extend(["-movflags", "+faststart"]);
    }
    run_ffmpeg_gen(&args, path);
    let _ = std::fs::remove_file(&base);
    let _ = std::fs::remove_file(&meta);
}

fn mp4_box_positions(data: &[u8]) -> Vec<([u8; 4], usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= data.len() {
        let mut sz = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
        let typ: [u8; 4] = data[i + 4..i + 8].try_into().unwrap();
        if sz == 0 {
            sz = data.len() - i;
        } else if sz < 8 || i + sz > data.len() {
            break;
        }
        out.push((typ, i, sz));
        i += sz;
    }
    out
}

fn mean_luma(webp_bytes: &[u8]) -> f64 {
    let img = image::load_from_memory(webp_bytes)
        .expect("valid webp")
        .to_rgb8();
    let n = (img.width() as u64 * img.height() as u64).max(1) as f64;
    let sum: f64 = img
        .pixels()
        .map(|p| 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64)
        .sum();
    sum / n
}

#[tokio::test]
async fn video_cover_blocks_ffconcat_and_m3u8_disguised_as_mp4() {
    let tmp = tempfile::tempdir().unwrap();
    let media_dir = tmp.path().join("media");
    let private_dir = media_dir.join("private");
    std::fs::create_dir_all(&private_dir).unwrap();

    // Put a real bright red video inside `/local/private/secret.mp4`.
    let secret_mp4 = private_dir.join("secret.mp4");
    make_black_intro_mp4_with_durations(&secret_mp4, 0.1, "red", 1.5);

    // Disguised ffconcat and HLS m3u8 playlists referencing `private/secret.mp4`.
    let evil_concat = media_dir.join("evil_concat.mp4");
    std::fs::write(
        &evil_concat,
        "ffconcat version 1.0\nfile private/secret.mp4\n",
    )
    .unwrap();
    let evil_m3u8 = media_dir.join("evil_m3u8.mp4");
    std::fs::write(
        &evil_m3u8,
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXTINF:2.0,\nprivate/secret.mp4\n#EXT-X-ENDLIST\n",
    )
    .unwrap();

    // Also serve disguised payloads from a remote mock mount to verify HTTP `-format_whitelist`.
    #[derive(Clone)]
    struct EvilRemoteState {
        base: String,
        concat_bytes: Arc<Vec<u8>>,
        m3u8_bytes: Arc<Vec<u8>>,
    }
    let rem_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rem_base = format!("http://{}", rem_l.local_addr().unwrap());
    let rem_st = EvilRemoteState {
        base: rem_base.clone(),
        concat_bytes: Arc::new(
            format!("ffconcat version 1.0\nfile {}/dl/secret.mp4\n", rem_base).into_bytes(),
        ),
        m3u8_bytes: Arc::new(
            format!(
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXTINF:2.0,\n{}/dl/secret.mp4\n#EXT-X-ENDLIST\n",
                rem_base
            )
            .into_bytes(),
        ),
    };
    let secret_bytes = Arc::new(std::fs::read(&secret_mp4).unwrap());
    let secret_for_route = secret_bytes.clone();
    let rem_app = Router::new()
        .route(
            "/common/oauth2/v2.0/token",
            post(|| async {
                Json(json!({"access_token": "tok", "refresh_token": "ref", "expires_in": 3600}))
            }),
        )
        .route(
            "/me/drive/root:/evil_concat.mp4:",
            get(|State(s): State<EvilRemoteState>| async move {
                Json(json!({
                    "id": "ec", "name": "evil_concat.mp4", "size": s.concat_bytes.len(),
                    "@microsoft.graph.downloadUrl": format!("{}/dl/evil_concat.mp4", s.base)
                }))
            }),
        )
        .route(
            "/me/drive/root:/evil_concat.mp4:/thumbnails",
            get(|| async { Json(json!({"value": []})) }),
        )
        .route(
            "/me/drive/root:/evil_m3u8.mp4:",
            get(|State(s): State<EvilRemoteState>| async move {
                Json(json!({
                    "id": "em", "name": "evil_m3u8.mp4", "size": s.m3u8_bytes.len(),
                    "@microsoft.graph.downloadUrl": format!("{}/dl/evil_m3u8.mp4", s.base)
                }))
            }),
        )
        .route(
            "/me/drive/root:/evil_m3u8.mp4:/thumbnails",
            get(|| async { Json(json!({"value": []})) }),
        )
        .route(
            "/dl/evil_concat.mp4",
            get(
                |State(s): State<EvilRemoteState>, h: HeaderMap| async move {
                    serve_range_bytes(&s.concat_bytes, &h)
                },
            ),
        )
        .route(
            "/dl/evil_m3u8.mp4",
            get(
                |State(s): State<EvilRemoteState>, h: HeaderMap| async move {
                    serve_range_bytes(&s.m3u8_bytes, &h)
                },
            ),
        )
        .route(
            "/dl/secret.mp4",
            get(move |h: HeaderMap| {
                let sb = secret_for_route.clone();
                async move { serve_range_bytes(&sb, &h) }
            }),
        )
        .with_state(rem_st);
    tokio::spawn(async move { axum::serve(rem_l, rem_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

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

    let (ms2, _, mv2) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "rem",
            "kind": "onedrive",
            "options": {
                "client_id": "cid",
                "refresh_token": "ref",
                "auth_endpoint": rem_base,
                "graph_endpoint": rem_base,
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;
    assert_eq!(ms2, StatusCode::OK, "{mv2}");

    // Create user `bob`: allow `/local`, explicitly deny `/local/private`.
    let (_, _, uv) = req_json(
        &app,
        "POST",
        "/api/admin/users",
        Some(&admin),
        Some(json!({"username": "bob", "password": "password123", "role": "guest"})),
    )
    .await;
    let bob_id = uv["id"].as_i64().unwrap();
    for (path, allow, deny) in [
        ("/local", json!(["read", "download"]), json!([])),
        ("/local/private", json!([]), json!(["read", "download"])),
    ] {
        let (rs, _, rv) = req_json(
            &app,
            "POST",
            "/api/acl/rules",
            Some(&admin),
            Some(json!({
                "path": path,
                "subject": "user",
                "subject_id": bob_id,
                "allow": allow,
                "deny": deny
            })),
        )
        .await;
        assert_eq!(rs, StatusCode::OK, "{rv}");
    }
    let (_, _, lv) = req_json(
        &app,
        "POST",
        "/api/auth/login",
        None,
        Some(json!({"login": "bob", "password": "password123"})),
    )
    .await;
    let bob_tok = lv["access_token"].as_str().unwrap().to_string();

    // Direct request to `/local/private/secret.mp4` is 403.
    let (s_priv, _, _) = req_json(
        &app,
        "GET",
        "/api/fs/cover?path=/local/private/secret.mp4",
        Some(&bob_tok),
        None,
    )
    .await;
    assert_eq!(s_priv, StatusCode::FORBIDDEN);

    // Local disguised ffconcat and m3u8 MUST be rejected (NOT 200!).
    for name in ["evil_concat.mp4", "evil_m3u8.mp4"] {
        let (st_e, _, v_e) = req_json(
            &app,
            "GET",
            &format!("/api/fs/cover?path=/local/{name}"),
            Some(&bob_tok),
            None,
        )
        .await;
        assert_eq!(
            st_e,
            StatusCode::NOT_FOUND,
            "local {name} must be rejected by -format_whitelist: {v_e}"
        );
        assert_eq!(v_e["error_code"], "cover_unavailable");
    }

    // Remote disguised ffconcat and m3u8 MUST also be rejected.
    for name in ["evil_concat.mp4", "evil_m3u8.mp4"] {
        let (st_e, _, v_e) = req_json(
            &app,
            "GET",
            &format!("/api/fs/cover?path=/rem/{name}"),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(
            st_e,
            StatusCode::NOT_FOUND,
            "remote {name} must be rejected by -format_whitelist: {v_e}"
        );
        assert_eq!(v_e["error_code"], "cover_unavailable");
    }
}

#[tokio::test]
async fn remote_large_moov_over_2mib_at_start_and_end_succeeds() {
    let tmp = tempfile::tempdir().unwrap();
    let moov_start_path = tmp.path().join("large_moov_start.mp4");
    let moov_end_path = tmp.path().join("large_moov_end.mp4");
    // 4.5 MiB moov (> 2 MiB single-slice size, forces multiple internal 2 MiB chunks).
    let pad = 4_500_000usize;
    make_large_moov_mp4(&moov_start_path, true, pad);
    make_large_moov_mp4(&moov_end_path, false, pad);

    let start_bytes = Arc::new(std::fs::read(&moov_start_path).unwrap());
    let end_bytes = Arc::new(std::fs::read(&moov_end_path).unwrap());

    let sb = mp4_box_positions(&start_bytes);
    let (_, s_moov_pos, s_moov_sz) = sb.iter().find(|(t, _, _)| t == b"moov").unwrap();
    let (_, s_mdat_pos, _) = sb.iter().find(|(t, _, _)| t == b"mdat").unwrap();
    assert!(*s_moov_sz > 2 * 1024 * 1024, "moov must exceed 2 MiB");
    assert!(s_moov_pos < s_mdat_pos, "moov must precede mdat");

    let eb = mp4_box_positions(&end_bytes);
    let (_, e_moov_pos, e_moov_sz) = eb.iter().find(|(t, _, _)| t == b"moov").unwrap();
    let (_, e_mdat_pos, _) = eb.iter().find(|(t, _, _)| t == b"mdat").unwrap();
    assert!(*e_moov_sz > 2 * 1024 * 1024, "moov must exceed 2 MiB");
    assert!(e_moov_pos > e_mdat_pos, "moov must follow mdat");

    #[derive(Clone)]
    struct LargeMoovState {
        base: String,
        start_mp4: Arc<Vec<u8>>,
        end_mp4: Arc<Vec<u8>>,
        max_upstream_range_len: Arc<AtomicUsize>,
    }
    let max_range = Arc::new(AtomicUsize::new(0));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let state = LargeMoovState {
        base: base.clone(),
        start_mp4: start_bytes,
        end_mp4: end_bytes,
        max_upstream_range_len: max_range.clone(),
    };
    let mock_app = Router::new()
        .route(
            "/common/oauth2/v2.0/token",
            post(|| async {
                Json(json!({"access_token": "tok", "refresh_token": "ref", "expires_in": 3600}))
            }),
        )
        .route(
            "/me/drive/root:/moov_start.mp4:",
            get(|State(s): State<LargeMoovState>| async move {
                Json(json!({
                    "id": "ms", "name": "moov_start.mp4", "size": s.start_mp4.len(),
                    "@microsoft.graph.downloadUrl": format!("{}/dl/start", s.base)
                }))
            }),
        )
        .route(
            "/me/drive/root:/moov_start.mp4:/thumbnails",
            get(|| async { Json(json!({"value": []})) }),
        )
        .route(
            "/me/drive/root:/moov_end.mp4:",
            get(|State(s): State<LargeMoovState>| async move {
                Json(json!({
                    "id": "me", "name": "moov_end.mp4", "size": s.end_mp4.len(),
                    "@microsoft.graph.downloadUrl": format!("{}/dl/end", s.base)
                }))
            }),
        )
        .route(
            "/me/drive/root:/moov_end.mp4:/thumbnails",
            get(|| async { Json(json!({"value": []})) }),
        )
        .route(
            "/dl/{which}",
            get(
                |State(s): State<LargeMoovState>, Path(which): Path<String>, h: HeaderMap| async move {
                    let data = if which == "start" {
                        &s.start_mp4
                    } else {
                        &s.end_mp4
                    };
                    if let Some(r) = h.get(header::RANGE).and_then(|v| v.to_str().ok()) {
                        if let Ok(Some((a, b))) =
                            drivehub_api::fs_api::parse_range(r, data.len() as u64)
                        {
                            let len = (b - a + 1) as usize;
                            s.max_upstream_range_len.fetch_max(len, Ordering::SeqCst);
                        }
                    }
                    serve_range_bytes(data, &h)
                },
            ),
        )
        .with_state(state);
    tokio::spawn(async move { axum::serve(l, mock_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

    let (ms, _, mv) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "od",
            "kind": "onedrive",
            "options": {
                "client_id": "cid",
                "refresh_token": "ref",
                "auth_endpoint": base,
                "graph_endpoint": base,
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;
    assert_eq!(ms, StatusCode::OK, "{mv}");

    for name in ["moov_start.mp4", "moov_end.mp4"] {
        let (st_c, hdr_c, bytes_c) = send_req(
            &app,
            Request::builder()
                .uri(format!("/api/fs/cover?path=/od/{name}"))
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(
            st_c,
            StatusCode::OK,
            "large >2MiB moov cover must succeed for {name}: {}",
            String::from_utf8_lossy(&bytes_c)
        );
        assert_eq!(hdr_c["content-type"], "image/webp");
        assert!(
            mean_luma(&bytes_c) > 80.0,
            "expected bright yellow cover for {name}"
        );
    }
    assert!(
        max_range.load(Ordering::SeqCst) <= 2 * 1024 * 1024,
        "upstream Range reads must stay segmented at <= 2 MiB, got {}",
        max_range.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn black_intro_3s_5s_and_all_black_videos_pick_brightest_frame() {
    let tmp = tempfile::tempdir().unwrap();
    let media_dir = tmp.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();

    make_black_intro_mp4_with_durations(&media_dir.join("black_3s.mp4"), 3.2, "green", 1.5);
    make_black_intro_mp4_with_durations(&media_dir.join("black_5s.mp4"), 5.2, "red", 1.5);
    run_ffmpeg_gen(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:d=3.0:r=24",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ],
        &media_dir.join("all_black.mp4"),
    );

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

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

    for name in ["black_3s.mp4", "black_5s.mp4"] {
        let (st_c, hdr_c, bytes_c) = send_req(
            &app,
            Request::builder()
                .uri(format!("/api/fs/cover?path=/local/{name}"))
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st_c, StatusCode::OK, "{name} failed");
        assert_eq!(hdr_c["content-type"], "image/webp");
        let luma = mean_luma(&bytes_c);
        assert!(
            luma > 40.0,
            "expected non-black cover after skipping long black intro for {name}, got mean_luma={luma}"
        );
    }

    // All-black video still returns 200 with a valid WebP (brightest frame found).
    let (s_ab, h_ab, b_ab) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/local/all_black.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(s_ab, StatusCode::OK);
    assert_eq!(h_ab["content-type"], "image/webp");
    assert!(image::load_from_memory(&b_ab).is_ok());
}

#[tokio::test]
async fn onedrive_and_pikpak_upstream_errors_never_leak_tokenized_urls() {
    // Bind and immediately drop a TCP listener so its port refuses connections deterministically.
    let dead_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_l.local_addr().unwrap();
    drop(dead_l);

    let od_secret_url = format!("http://{dead_addr}/dl?tempauth=ONEDRIVE_SECRET_TOKEN_999");
    let pp_secret_url = format!("http://{dead_addr}/dl?token=PIKPAK_SECRET_TOKEN_888");

    // Mock OneDrive returning a broken downloadUrl with tempauth token and no thumbnails.
    let od_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let od_base = format!("http://{}", od_l.local_addr().unwrap());
    let od_dl = od_secret_url.clone();
    let od_app = Router::new()
        .route(
            "/common/oauth2/v2.0/token",
            post(|| async {
                Json(json!({"access_token": "od_acc", "refresh_token": "od_ref", "expires_in": 3600}))
            }),
        )
        .route(
            "/me/drive/root:/broken.mp4:",
            get(move || {
                let u = od_dl.clone();
                async move {
                    Json(json!({
                        "id": "od_broken",
                        "name": "broken.mp4",
                        "size": 102400,
                        "@microsoft.graph.downloadUrl": u
                    }))
                }
            }),
        )
        .route(
            "/me/drive/root:/broken.mp4:/thumbnails",
            get(|| async { Json(json!({"value": []})) }),
        );
    tokio::spawn(async move { axum::serve(od_l, od_app).await.unwrap() });

    // Mock PikPak returning a broken web_content_link with secret query token and no thumbnail.
    let pp_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pp_base = format!("http://{}", pp_l.local_addr().unwrap());
    let pp_dl = pp_secret_url.clone();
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
            get(|| async {
                Json(json!({
                    "files": [{
                        "id": "pp_broken",
                        "kind": "drive#file",
                        "name": "broken.mp4",
                        "size": "102400",
                        "modified_time": "2026-12-29T10:00:00Z"
                    }]
                }))
            }),
        )
        .route(
            "/drive/v1/files/{id}",
            get(move || {
                let u = pp_dl.clone();
                async move {
                    Json(json!({
                        "id": "pp_broken",
                        "web_content_link": u
                    }))
                }
            }),
        );
    tokio::spawn(async move { axum::serve(pp_l, pp_app).await.unwrap() });

    // Direct driver error sanitization check (neither OneDrive nor PikPak may leak URL/tokens).
    let od_drv = drivehub_storage::build_driver(
        "onedrive",
        &HashMap::from([
            ("client_id".into(), "cid".into()),
            ("refresh_token".into(), "od_ref".into()),
            ("auth_endpoint".into(), od_base.clone()),
            ("graph_endpoint".into(), od_base.clone()),
            ("retry_base_ms".into(), "1".into()),
        ]),
    )
    .unwrap();
    let od_err = od_drv
        .read("broken.mp4", None)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(
        !od_err.contains("ONEDRIVE_SECRET_TOKEN_999") && !od_err.contains("tempauth"),
        "OneDriveDriver error leaked URL/token: {od_err}"
    );

    let pp_drv = drivehub_storage::build_driver(
        "pikpak",
        &HashMap::from([
            ("username".into(), "u@example.com".into()),
            ("password".into(), "pw".into()),
            ("user_endpoint".into(), pp_base.clone()),
            ("api_endpoint".into(), pp_base.clone()),
            ("retry_base_ms".into(), "1".into()),
        ]),
    )
    .unwrap();
    let pp_err = pp_drv
        .read("broken.mp4", None)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(
        !pp_err.contains("PIKPAK_SECRET_TOKEN_888") && !pp_err.contains("http://"),
        "PikPakDriver error leaked URL/token: {pp_err}"
    );

    // Cover API check: returns 502 with fixed Chinese message, never leaks URL or token.
    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

    req_json(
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
                "retry_base_ms": "1",
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;
    req_json(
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
                "retry_base_ms": "1",
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;

    for (path, forbidden) in [
        ("/od/broken.mp4", "ONEDRIVE_SECRET_TOKEN_999"),
        ("/pp/broken.mp4", "PIKPAK_SECRET_TOKEN_888"),
    ] {
        let (sc, _, vc) = req_json(
            &app,
            "GET",
            &format!("/api/fs/cover?path={path}"),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(sc, StatusCode::BAD_GATEWAY, "{vc}");
        assert_eq!(vc["error_code"], "upstream_error");
        let raw = vc.to_string();
        assert!(
            !raw.contains(forbidden) && !raw.contains("127.0.0.1") && !raw.contains("http://"),
            "cover API leaked upstream URL/token for {path}: {raw}"
        );
    }
}

#[tokio::test]
async fn p115_inflight_cdn_download_and_cache_hit_never_clear_cooldown() {
    let tmp = tempfile::tempdir().unwrap();
    let vid_path = tmp.path().join("v.mp4");
    make_black_intro_mp4(&vid_path, true);
    let vid_bytes = Arc::new(std::fs::read(&vid_path).unwrap());

    let blocked = Arc::new(AtomicBool::new(false));
    let api_hits = Arc::new(AtomicUsize::new(0));
    let cdn_entered = Arc::new(tokio::sync::Notify::new());
    let cdn_release = Arc::new(tokio::sync::Notify::new());

    #[derive(Clone)]
    struct RaceMock {
        base: String,
        video: Arc<Vec<u8>>,
        blocked: Arc<AtomicBool>,
        api_hits: Arc<AtomicUsize>,
        cdn_entered: Arc<tokio::sync::Notify>,
        cdn_release: Arc<tokio::sync::Notify>,
        hold_cdn: Arc<AtomicBool>,
    }
    let hold_cdn = Arc::new(AtomicBool::new(true));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let mock = RaceMock {
        base: base.clone(),
        video: vid_bytes,
        blocked: blocked.clone(),
        api_hits: api_hits.clone(),
        cdn_entered: cdn_entered.clone(),
        cdn_release: cdn_release.clone(),
        hold_cdn: hold_cdn.clone(),
    };

    let mock_app = Router::new()
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|State(m): State<RaceMock>| async move {
                m.api_hits.fetch_add(1, Ordering::SeqCst);
                if m.blocked.load(Ordering::SeqCst) {
                    return (
                        StatusCode::METHOD_NOT_ALLOWED,
                        [("content-type", "text/html")],
                        "<html>405 Not Allowed</html>",
                    )
                        .into_response();
                }
                p115_html_json(json!({"state": 0, "data": {"user_id": 1}}))
            }),
        )
        .route(
            "/files",
            get(
                |State(m): State<RaceMock>, Query(q): Query<HashMap<String, String>>| async move {
                    m.api_hits.fetch_add(1, Ordering::SeqCst);
                    if m.blocked.load(Ordering::SeqCst) {
                        return (
                            StatusCode::METHOD_NOT_ALLOWED,
                            [("content-type", "text/html")],
                            "<html>405 Not Allowed</html>",
                        )
                            .into_response();
                    }
                    let cid = q.get("cid").map(String::as_str).unwrap_or("0");
                    if cid == "0" {
                        return p115_html_json(json!({
                            "state": true, "cid": "0", "count": 2, "offset": 0,
                            "data": [
                                {"fid": "f1", "cid": "0", "n": "v1.mp4", "s": m.video.len(), "pc": "pc1", "te": "1763520000"},
                                {"cid": "99", "pid": "0", "n": "sub", "t": "1763520000"}
                            ]
                        }));
                    }
                    p115_html_json(
                        json!({"state": true, "cid": cid, "count": 0, "offset": 0, "data": []}),
                    )
                },
            ),
        )
        .route(
            "/app/chrome/downurl",
            post(
                |State(m): State<RaceMock>, Form(f): Form<HashMap<String, String>>| async move {
                    m.api_hits.fetch_add(1, Ordering::SeqCst);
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
                    let info = json!({ "f1": {
                        "file_name": "v1.mp4",
                        "file_size": m.video.len().to_string(),
                        "pick_code": pc,
                        "url": {"url": format!("{}/cdn/f1", m.base)}
                    }});
                    p115_html_json(json!({
                        "state": true,
                        "msg": "",
                        "data": p115_server_encode(info.to_string().as_bytes(), &key)
                    }))
                },
            ),
        )
        .route(
            "/cdn/{id}",
            get(|State(m): State<RaceMock>, h: HeaderMap| async move {
                if m.hold_cdn.swap(false, Ordering::SeqCst) {
                    m.cdn_entered.notify_one();
                    m.cdn_release.notified().await;
                }
                serve_range_bytes(&m.video, &h)
            }),
        )
        .with_state(mock);
    tokio::spawn(async move { axum::serve(l, mock_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st.clone(), None);
    let admin = init_admin(&app).await;

    let (sm, _, vm) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "p115race",
            "kind": "p115",
            "options": {
                "cookie": P115_COOKIE,
                "webapi_endpoint": base,
                "proapi_endpoint": base,
                "passport_endpoint": base,
                "m115_n": TEST_N,
                "cooldown_base_ms": "350",
                "cooldown_max_ms": "1000",
                "probe_interval_ms": "250",
                "cover_concurrency": "1",
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;
    assert_eq!(sm, StatusCode::OK, "{vm}");

    // Warm root listing so `v1.mp4` is known and P115Driver internal cache is populated.
    let (sl, _, _) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/p115race",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(sl, StatusCode::OK);

    // 1. Start a download that will pause inside CDN (BEFORE cooldown begins).
    let app_dl = app.clone();
    let tok_dl = admin.clone();
    let dl_task = tokio::spawn(async move {
        send_req(
            &app_dl,
            Request::builder()
                .uri("/api/fs/download?path=/p115race/v1.mp4")
                .header("authorization", format!("Bearer {tok_dl}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    });
    cdn_entered.notified().await;

    // 2. While download waits on CDN, 115 starts blocking with 405 HTML -> list `/sub` enters cooldown.
    blocked.store(true, Ordering::SeqCst);
    let (s429, _, _) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/p115race/sub",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(s429, StatusCode::TOO_MANY_REQUESTS);

    // 3. Release the pre-cooldown CDN download -> it completes with 200 OK.
    cdn_release.notify_one();
    let (s_dl, _, _) = dl_task.await.unwrap();
    assert_eq!(s_dl, StatusCode::OK);

    // 4. Cooldown MUST still be active, health MUST remain `rate_limited`, and cover request MUST NOT hit 115!
    let hits_before_cover = api_hits.load(Ordering::SeqCst);
    let mount = st.vfs.get("p115race").unwrap();
    assert!(
        mount.runtime.is_in_cooldown(),
        "pre-cooldown CDN download must NOT clear cooldown"
    );
    let (_, _, vh) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    let mh = vh
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "p115race")
        .unwrap();
    assert_eq!(mh["health_status"], "rate_limited");

    let (s_cov, _, _) = req_json(
        &app,
        "GET",
        "/api/fs/cover?path=/p115race/v1.mp4",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(s_cov, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        api_hits.load(Ordering::SeqCst),
        hits_before_cover,
        "cover request during cooldown must make 0 115 API calls"
    );

    // 5. After cooldown expires while 115 API is STILL blocked, a cached `stat()` or cached-downurl CDN `read()`
    //    succeeds without hitting 115 API -> MUST NOT clear cooldown / consecutive_hits!
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _ = mount.driver.stat("v1.mp4").await.unwrap();
    let _ = mount.driver.read("v1.mp4", None).await.unwrap();
    assert!(
        mount.runtime.snapshot().consecutive_hits > 0,
        "driver internal cache hit and CDN read must NOT clear rate-limit state"
    );
    let (_, _, vh_still) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    let mh_still = vh_still
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "p115race")
        .unwrap();
    assert_eq!(
        mh_still["health_status"], "rate_limited",
        "health must stay rate_limited until a real 115 API request succeeds"
    );

    // 6. Once 115 API actually recovers, a real API call (`list`) clears cooldown and restores `ok`.
    blocked.store(false, Ordering::SeqCst);
    let (s_ok, _, _) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/p115race/sub",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(s_ok, StatusCode::OK);
    assert_eq!(mount.runtime.snapshot().consecutive_hits, 0);
    let (_, _, vh_ok) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    let mh_ok = vh_ok
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "p115race")
        .unwrap();
    assert_eq!(mh_ok["health_status"], "ok");
}

#[tokio::test]
async fn single_flight_follower_succeeds_when_first_requester_disconnects() {
    let tmp = tempfile::tempdir().unwrap();
    let vid_path = tmp.path().join("shared.mp4");
    make_black_intro_mp4(&vid_path, true);
    let vid_bytes = Arc::new(std::fs::read(&vid_path).unwrap());

    let dl_entered = Arc::new(tokio::sync::Notify::new());
    let dl_release = Arc::new(tokio::sync::Notify::new());
    let dl_count = Arc::new(AtomicUsize::new(0));

    #[derive(Clone)]
    struct SfState {
        base: String,
        video: Arc<Vec<u8>>,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        dl_count: Arc<AtomicUsize>,
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let sf = SfState {
        base: base.clone(),
        video: vid_bytes,
        entered: dl_entered.clone(),
        release: dl_release.clone(),
        dl_count: dl_count.clone(),
    };

    let mock_app = Router::new()
        .route(
            "/common/oauth2/v2.0/token",
            post(|| async {
                Json(json!({"access_token": "tok", "refresh_token": "ref", "expires_in": 3600}))
            }),
        )
        .route(
            "/me/drive/root:/shared.mp4:",
            get(|State(s): State<SfState>| async move {
                Json(json!({
                    "id": "sf1",
                    "name": "shared.mp4",
                    "size": s.video.len(),
                    "@microsoft.graph.downloadUrl": format!("{}/dl/sf1", s.base)
                }))
            }),
        )
        .route(
            "/me/drive/root:/shared.mp4:/thumbnails",
            get(|| async { Json(json!({"value": []})) }),
        )
        .route(
            "/dl/sf1",
            get(|State(s): State<SfState>, h: HeaderMap| async move {
                let n = s.dl_count.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    s.entered.notify_one();
                    s.release.notified().await;
                }
                serve_range_bytes(&s.video, &h)
            }),
        )
        .with_state(sf);
    tokio::spawn(async move { axum::serve(l, mock_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

    let (sm, _, vm) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "odsf",
            "kind": "onedrive",
            "options": {
                "client_id": "cid",
                "refresh_token": "ref",
                "auth_endpoint": base,
                "graph_endpoint": base,
                "cover_interval_ms": "0"
            }
        })),
    )
    .await;
    assert_eq!(sm, StatusCode::OK, "{vm}");

    // Start caller 1 -> blocks inside upstream `/dl/sf1`.
    let app1 = app.clone();
    let tok1 = admin.clone();
    let caller1 = tokio::spawn(async move {
        send_req(
            &app1,
            Request::builder()
                .uri("/api/fs/cover?path=/odsf/shared.mp4")
                .header("authorization", format!("Bearer {tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    });
    dl_entered.notified().await;

    // Start caller 2 concurrently -> joins single-flight for the same cover.
    let app2 = app.clone();
    let tok2 = admin.clone();
    let caller2 = tokio::spawn(async move {
        send_req(
            &app2,
            Request::builder()
                .uri("/api/fs/cover?path=/odsf/shared.mp4")
                .header("authorization", format!("Bearer {tok2}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    });
    // Give caller 2 a moment to attach to the single-flight receiver.
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Caller 1 disconnects!
    caller1.abort();
    let _ = caller1.await;

    // Release upstream download: caller 2 must still receive 200 OK (never 503).
    dl_release.notify_one();
    let (s2, h2, b2) = caller2.await.unwrap();
    assert_eq!(
        s2,
        StatusCode::OK,
        "follower must not fail with 503 when leader disconnects"
    );
    assert_eq!(h2["content-type"], "image/webp");
    assert!(image::load_from_memory(&b2).is_ok());
}

#[tokio::test]
async fn p115_abandoned_queued_covers_do_not_call_upstream_or_delay_next_request() {
    let tmp = tempfile::tempdir().unwrap();
    let vid_path = tmp.path().join("v.mp4");
    make_black_intro_mp4(&vid_path, true);
    let vid_bytes = Arc::new(std::fs::read(&vid_path).unwrap());

    let v1_entered = Arc::new(tokio::sync::Notify::new());
    let v1_release = Arc::new(tokio::sync::Notify::new());
    let v10_started_at = Arc::new(std::sync::Mutex::new(None::<std::time::Instant>));
    let downurl_ids = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let cdn_ids = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));

    #[derive(Clone)]
    struct QueueMock {
        base: String,
        video: Arc<Vec<u8>>,
        v1_entered: Arc<tokio::sync::Notify>,
        v1_release: Arc<tokio::sync::Notify>,
        hold_v1: Arc<AtomicBool>,
        v10_started_at: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
        downurl_ids: Arc<std::sync::Mutex<Vec<String>>>,
        cdn_ids: Arc<std::sync::Mutex<Vec<String>>>,
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let mock = QueueMock {
        base: base.clone(),
        video: vid_bytes,
        v1_entered: v1_entered.clone(),
        v1_release: v1_release.clone(),
        hold_v1: Arc::new(AtomicBool::new(true)),
        v10_started_at: v10_started_at.clone(),
        downurl_ids: downurl_ids.clone(),
        cdn_ids: cdn_ids.clone(),
    };

    let mock_app = Router::new()
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|| async { p115_html_json(json!({"state": 0, "data": {"user_id": 1}})) }),
        )
        .route(
            "/files",
            get(|State(m): State<QueueMock>| async move {
                let data: Vec<Value> = (1..=20)
                    .map(|i| {
                        json!({
                            "fid": format!("v{i}"),
                            "cid": "0",
                            "n": format!("video_{i:03}.mp4"),
                            "s": m.video.len(),
                            "pc": format!("pc_v{i}"),
                            "te": "1763520000"
                        })
                    })
                    .collect();
                p115_html_json(json!({
                    "state": true,
                    "cid": "0",
                    "count": 20,
                    "offset": 0,
                    "data": data
                }))
            }),
        )
        .route(
            "/app/chrome/downurl",
            post(
                |State(m): State<QueueMock>, Form(f): Form<HashMap<String, String>>| async move {
                    let (key, body) = p115_server_decode(&f["data"]);
                    let req: Value = serde_json::from_slice(&body).unwrap();
                    let pc = req["pickcode"].as_str().unwrap().to_string();
                    let id = pc.trim_start_matches("pc_").to_string();
                    if id == "v10" {
                        *m.v10_started_at.lock().unwrap() = Some(std::time::Instant::now());
                    }
                    m.downurl_ids.lock().unwrap().push(id.clone());
                    let info = json!({ id.clone(): {
                        "file_name": format!("{id}.mp4"),
                        "file_size": m.video.len().to_string(),
                        "pick_code": pc,
                        "url": {"url": format!("{}/cdn/{id}", m.base)}
                    }});
                    p115_html_json(json!({
                        "state": true,
                        "msg": "",
                        "data": p115_server_encode(info.to_string().as_bytes(), &key)
                    }))
                },
            ),
        )
        .route(
            "/cdn/{id}",
            get(
                |State(m): State<QueueMock>, Path(id): Path<String>, h: HeaderMap| async move {
                    m.cdn_ids.lock().unwrap().push(id.clone());
                    if id == "v1" && m.hold_v1.swap(false, Ordering::SeqCst) {
                        m.v1_entered.notify_one();
                        m.v1_release.notified().await;
                    }
                    serve_range_bytes(&m.video, &h)
                },
            ),
        )
        .with_state(mock);
    tokio::spawn(async move { axum::serve(l, mock_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

    // Calibrate real cover extraction latency (including ffmpeg) on this environment so the
    // pacing interval always leaves ample wait time after v10 finishes, independent of
    // machine speed or slow ffmpeg.
    let (scal_m, _, vcal_m) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "cal",
            "kind": "fs",
            "options": { "root": tmp.path().to_string_lossy() }
        })),
    )
    .await;
    assert_eq!(scal_m, StatusCode::OK, "{vcal_m}");
    let t_cal = std::time::Instant::now();
    let (scal, _, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/cal/v.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(scal, StatusCode::OK);
    let cover_dur = t_cal.elapsed();
    let pacing_interval =
        cover_dur.mul_f32(2.0).max(Duration::from_millis(200)) + Duration::from_millis(800);
    let cover_interval_ms = pacing_interval.as_millis() as u64;

    let (sm, _, vm) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "p115q",
            "kind": "p115",
            "options": {
                "cookie": P115_COOKIE,
                "webapi_endpoint": base,
                "proapi_endpoint": base,
                "passport_endpoint": base,
                "m115_n": TEST_N,
                "cover_concurrency": "1",
                "cover_interval_ms": cover_interval_ms.to_string()
            }
        })),
    )
    .await;
    assert_eq!(sm, StatusCode::OK, "{vm}");

    // Populate VFS directory cache so cover requests don't need stat().
    let (sl, _, _) = req_json(&app, "GET", "/api/fs/list?path=/p115q", Some(&admin), None).await;
    assert_eq!(sl, StatusCode::OK);

    // 1. Start v1 -> acquires the single 115 cover slot and pauses inside `/cdn/v1`.
    let app1 = app.clone();
    let tok1 = admin.clone();
    let t_v1 = tokio::spawn(async move {
        send_req(
            &app1,
            Request::builder()
                .uri("/api/fs/cover?path=/p115q/video_001.mp4")
                .header("authorization", format!("Bearer {tok1}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    });
    v1_entered.notified().await;

    // 2. Enqueue 8 more cover requests (v2..v9) that must queue behind v1, then disconnect all 8!
    let mut queued = Vec::new();
    for i in 2..=9 {
        let a = app.clone();
        let tok = admin.clone();
        queued.push(tokio::spawn(async move {
            send_req(
                &a,
                Request::builder()
                    .uri(format!("/api/fs/cover?path=/p115q/video_{i:03}.mp4"))
                    .header("authorization", format!("Bearer {tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        }));
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    for h in queued {
        h.abort();
        let _ = h.await;
    }

    // 3. Release v1 -> finishes normally.
    v1_release.notify_one();
    let (sv1, _, _) = t_v1.await.unwrap();
    assert_eq!(sv1, StatusCode::OK);

    // 4. Immediately request v10 (the tile the user actually stopped on).
    //    If v2..v9 consumed pacing intervals, v10 would wait >= 8 * pacing_interval.
    let t0 = std::time::Instant::now();
    let (sv10, hv10, bv10) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/p115q/video_010.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let elapsed_v10 = t0.elapsed();
    assert_eq!(sv10, StatusCode::OK);
    assert_eq!(hv10["content-type"], "image/webp");
    assert!(image::load_from_memory(&bv10).is_ok());
    let v10_max = pacing_interval + cover_dur.mul_f32(2.0) + Duration::from_millis(1000);
    assert!(
        elapsed_v10 < v10_max,
        "v10 must not wait behind abandoned v2..v9 pacing intervals, elapsed={elapsed_v10:?}, max={v10_max:?}, interval={pacing_interval:?}, cover_dur={cover_dur:?}"
    );

    // 5. Also verify abandoning DURING the pacing sleep (v11 enters sleep, disconnects at 80ms):
    //    v11 must neither hit 115 nor reset the pacing interval for v12.
    let v10_started = v10_started_at
        .lock()
        .unwrap()
        .expect("v10 must have called downurl");
    let v10_dur = v10_started.elapsed();
    let remaining_before_v11 = pacing_interval.saturating_sub(v10_dur);
    assert!(
        remaining_before_v11 > Duration::from_millis(250),
        "test setup invariant: v11 must enter pacing sleep with ample margin, remaining={remaining_before_v11:?}, interval={pacing_interval:?}, v10_dur={v10_dur:?}, cover_dur={cover_dur:?}"
    );
    let a11 = app.clone();
    let tok11 = admin.clone();
    let t_v11 = tokio::spawn(async move {
        send_req(
            &a11,
            Request::builder()
                .uri("/api/fs/cover?path=/p115q/video_011.mp4")
                .header("authorization", format!("Bearer {tok11}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    t_v11.abort();
    let _ = t_v11.await;

    let remaining_before_v12 = pacing_interval.saturating_sub(v10_started.elapsed());
    let t1 = std::time::Instant::now();
    let (sv12, _, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/p115q/video_012.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let elapsed_v12 = t1.elapsed();
    assert_eq!(sv12, StatusCode::OK);
    let v12_max = remaining_before_v12 + pacing_interval.mul_f32(0.6) + v10_dur;
    assert!(
        elapsed_v12 < v12_max,
        "v12 must not be delayed by abandoned v11, elapsed={elapsed_v12:?}, max={v12_max:?}, remaining={remaining_before_v12:?}, interval={pacing_interval:?}, v10_dur={v10_dur:?}"
    );

    // Only v1, v10, v12 should ever have touched 115 downurl API or CDN!
    let du = downurl_ids.lock().unwrap().clone();
    assert_eq!(
        du,
        vec!["v1".to_string(), "v10".to_string(), "v12".to_string()],
        "abandoned queued covers must not hit 115 downurl API: {du:?}"
    );
    let cdns = cdn_ids.lock().unwrap().clone();
    assert!(
        cdns.iter()
            .all(|id| matches!(id.as_str(), "v1" | "v10" | "v12")),
        "abandoned queued covers must not hit 115 CDN: {cdns:?}"
    );
}

#[tokio::test]
async fn abandoning_queued_cover_while_new_requester_joins_never_returns_503() {
    let tmp = tempfile::tempdir().unwrap();
    let vid_path = tmp.path().join("r.mp4");
    make_black_intro_mp4(&vid_path, true);
    let vid_bytes = Arc::new(std::fs::read(&vid_path).unwrap());

    #[derive(Clone)]
    struct RaceJoinMock {
        base: String,
        video: Arc<Vec<u8>>,
    }
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let mock = RaceJoinMock {
        base: base.clone(),
        video: vid_bytes,
    };

    let mock_app = Router::new()
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|| async { p115_html_json(json!({"state": 0, "data": {"user_id": 1}})) }),
        )
        .route(
            "/files",
            get(|State(m): State<RaceJoinMock>| async move {
                let data: Vec<Value> = (1..=24)
                    .map(|i| {
                        json!({
                            "fid": format!("r{i}"),
                            "cid": "0",
                            "n": format!("race_{i:02}.mp4"),
                            "s": m.video.len(),
                            "pc": format!("pc_r{i}"),
                            "te": "1763520000"
                        })
                    })
                    .collect();
                p115_html_json(json!({
                    "state": true,
                    "cid": "0",
                    "count": 24,
                    "offset": 0,
                    "data": data
                }))
            }),
        )
        .route(
            "/app/chrome/downurl",
            post(
                |State(m): State<RaceJoinMock>, Form(f): Form<HashMap<String, String>>| async move {
                    let (key, body) = p115_server_decode(&f["data"]);
                    let req: Value = serde_json::from_slice(&body).unwrap();
                    let pc = req["pickcode"].as_str().unwrap().to_string();
                    let id = pc.trim_start_matches("pc_").to_string();
                    let info = json!({ id.clone(): {
                        "file_name": format!("{id}.mp4"),
                        "file_size": m.video.len().to_string(),
                        "pick_code": pc,
                        "url": {"url": format!("{}/cdn/{id}", m.base)}
                    }});
                    p115_html_json(json!({
                        "state": true,
                        "msg": "",
                        "data": p115_server_encode(info.to_string().as_bytes(), &key)
                    }))
                },
            ),
        )
        .route(
            "/cdn/{id}",
            get(|State(m): State<RaceJoinMock>, h: HeaderMap| async move {
                serve_range_bytes(&m.video, &h)
            }),
        )
        .with_state(mock);
    tokio::spawn(async move { axum::serve(l, mock_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st, None);
    let admin = init_admin(&app).await;

    let (sm, _, vm) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "p115j",
            "kind": "p115",
            "options": {
                "cookie": P115_COOKIE,
                "webapi_endpoint": base,
                "proapi_endpoint": base,
                "passport_endpoint": base,
                "m115_n": TEST_N,
                "cover_concurrency": "1",
                "cover_interval_ms": "25"
            }
        })),
    )
    .await;
    assert_eq!(sm, StatusCode::OK, "{vm}");

    let (sl, _, _) = req_json(&app, "GET", "/api/fs/list?path=/p115j", Some(&admin), None).await;
    assert_eq!(sl, StatusCode::OK);

    // Prime pacing interval with race_01 so subsequent requests hit the pacing wait window.
    let (s0, _, _) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/cover?path=/p115j/race_01.mp4")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(s0, StatusCode::OK);

    // Repeatedly abort Caller A while Caller B joins for the exact same video across varying
    // timings (0ms..16ms) to exercise both sides of the atomic `abandon_if_no_waiters` lock.
    for i in 2..=24 {
        let uri = format!("/api/fs/cover?path=/p115j/race_{i:02}.mp4");
        let a1 = app.clone();
        let t1 = admin.clone();
        let u1 = uri.clone();
        let caller_a = tokio::spawn(async move {
            send_req(
                &a1,
                Request::builder()
                    .uri(&u1)
                    .header("authorization", format!("Bearer {t1}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        });

        let jitter_ms = (i as u64 % 5) * 4;
        if jitter_ms > 0 {
            tokio::time::sleep(Duration::from_millis(jitter_ms)).await;
        }
        let a2 = app.clone();
        let t2 = admin.clone();
        let u2 = uri.clone();
        // Fire Caller B and abort Caller A concurrently.
        let caller_b = tokio::spawn(async move {
            send_req(
                &a2,
                Request::builder()
                    .uri(&u2)
                    .header("authorization", format!("Bearer {t2}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        });
        caller_a.abort();
        let _ = caller_a.await;

        let (sb, hb, bb) = caller_b.await.unwrap();
        assert_eq!(
            sb,
            StatusCode::OK,
            "new requester joining during abandonment must get 200 (never 503) at iter {i}: {}",
            String::from_utf8_lossy(&bb)
        );
        assert_eq!(hb["content-type"], "image/webp");
        assert!(image::load_from_memory(&bb).is_ok());
    }
}

#[tokio::test]
async fn p115_text_html_json_keyword_filenames_and_html_download_stay_ok() {
    let html_bytes = Arc::new(
        b"<!DOCTYPE html><html><head><title>\xe5\xae\x89\xe5\x85\xa8\xe9\xaa\x8c\xe8\xaf\x81</title></head><body><p>\xe8\xae\xbf\xe9\x97\xae\xe8\xbf\x87\xe4\xba\x8e\xe9\xa2\x91\xe7\xb9\x81</p></body></html>"
            .to_vec(),
    );
    let block_429 = Arc::new(AtomicBool::new(false));

    #[derive(Clone)]
    struct HtmlMock {
        base: String,
        html: Arc<Vec<u8>>,
        block_429: Arc<AtomicBool>,
    }

    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let mock = HtmlMock {
        base: base.clone(),
        html: html_bytes.clone(),
        block_429: block_429.clone(),
    };

    let mock_app = Router::new()
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|| async { p115_html_json(json!({"state": 0, "data": {"user_id": 1}})) }),
        )
        .route(
            "/files",
            get(|State(m): State<HtmlMock>, Query(q): Query<HashMap<String, String>>| async move {
                if m.block_429.load(Ordering::SeqCst) {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("content-type", "text/html; charset=UTF-8"), ("retry-after", "1")],
                        "too many requests",
                    )
                        .into_response();
                }
                let cid = q.get("cid").map(String::as_str).unwrap_or("0");
                if cid == "0" {
                    return p115_html_json(json!({
                        "state": true,
                        "cid": "0",
                        "count": 3,
                        "offset": 0,
                        "data": [
                            {"fid": "f1", "cid": "0", "n": "安全验证.txt", "s": 5, "pc": "pc_f1", "te": "1763520000"},
                            {"fid": "f2", "cid": "0", "n": "访问过于频繁.mp4", "s": 12, "pc": "pc_f2", "te": "1763520000"},
                            {"fid": "f3", "cid": "0", "n": "report.html", "s": m.html.len(), "pc": "pc_f3", "te": "1763520000"}
                        ]
                    }));
                }
                p115_html_json(
                    json!({"state": true, "cid": cid, "count": 0, "offset": 0, "data": []}),
                )
            }),
        )
        .route(
            "/app/chrome/downurl",
            post(
                |State(m): State<HtmlMock>, Form(f): Form<HashMap<String, String>>| async move {
                    let (key, body) = p115_server_decode(&f["data"]);
                    let req: Value = serde_json::from_slice(&body).unwrap();
                    let pc = req["pickcode"].as_str().unwrap().to_string();
                    let info = json!({ "f3": {
                        "file_name": "report.html",
                        "file_size": m.html.len().to_string(),
                        "pick_code": pc,
                        "url": {"url": format!("{}/cdn/report.html", m.base)}
                    }});
                    p115_html_json(json!({
                        "state": true,
                        "msg": "",
                        "data": p115_server_encode(info.to_string().as_bytes(), &key)
                    }))
                },
            ),
        )
        .route(
            "/cdn/report.html",
            get(|State(m): State<HtmlMock>| async move {
                (
                    StatusCode::OK,
                    [("content-type", "text/html; charset=UTF-8")],
                    (*m.html).clone(),
                )
            }),
        )
        .with_state(mock);
    tokio::spawn(async move { axum::serve(l, mock_app).await.unwrap() });

    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, None).await.unwrap();
    let app = router(st.clone(), None);
    let admin = init_admin(&app).await;

    let (sm, _, vm) = req_json(
        &app,
        "POST",
        "/api/mounts",
        Some(&admin),
        Some(json!({
            "name": "p115ok",
            "kind": "p115",
            "options": {
                "cookie": P115_COOKIE,
                "webapi_endpoint": base,
                "proapi_endpoint": base,
                "passport_endpoint": base,
                "m115_n": TEST_N,
                "cooldown_base_ms": "150",
                "cooldown_max_ms": "500",
                "probe_interval_ms": "100"
            }
        })),
    )
    .await;
    assert_eq!(sm, StatusCode::OK, "{vm}");

    // 1. Listing succeeds with text/html JSON and keyword filenames, and mount health stays ok.
    let (sl, _, vl) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/p115ok&refresh=true",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(sl, StatusCode::OK, "{vl}");
    assert!(vl["warning_code"].is_null(), "must not warn: {vl}");
    let mut names: Vec<&str> = vl["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["report.html", "安全验证.txt", "访问过于频繁.mp4"]
    );

    st.vfs.check_all_enabled().await;
    let (sh, _, vh) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    assert_eq!(sh, StatusCode::OK);
    let m_ok = vh
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "p115ok")
        .unwrap();
    assert_eq!(m_ok["health_status"], "ok", "{m_ok}");
    assert!(m_ok["retry_at"].is_null(), "{m_ok}");

    // 2. Downloading an .html file returns exact bytes and never triggers cooldown.
    let (sd, _, bd) = send_req(
        &app,
        Request::builder()
            .uri("/api/fs/download?path=/p115ok/report.html")
            .header("authorization", format!("Bearer {admin}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(sd, StatusCode::OK);
    assert_eq!(&bd[..], &html_bytes[..]);

    let (_, _, vh2) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    let m_ok2 = vh2
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "p115ok")
        .unwrap();
    assert_eq!(
        m_ok2["health_status"], "ok",
        "HTML download must not trigger cooldown: {m_ok2}"
    );
    assert!(m_ok2["retry_at"].is_null(), "{m_ok2}");

    // 3. Real 429 still enters cooldown (stale fallback on cached dir, 429 on write/uncached, health=rate_limited) and recovers to ok.
    block_429.store(true, Ordering::SeqCst);
    let (s_stale, _, v_stale) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/p115ok&refresh=true",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(s_stale, StatusCode::OK, "{v_stale}");
    assert_eq!(v_stale["stale"], true, "{v_stale}");
    assert_eq!(v_stale["warning_code"], "p115_rate_limited", "{v_stale}");

    let (s429, _, v429) = req_json(
        &app,
        "POST",
        "/api/fs/mkdir",
        Some(&admin),
        Some(json!({"path": "/p115ok/newdir"})),
    )
    .await;
    assert_eq!(s429, StatusCode::TOO_MANY_REQUESTS, "{v429}");
    assert_eq!(v429["error_code"], "p115_rate_limited");

    let (_, _, vh3) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    let m_lim = vh3
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "p115ok")
        .unwrap();
    assert_eq!(m_lim["health_status"], "rate_limited", "{m_lim}");

    block_429.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (srec, _, vrec) = req_json(
        &app,
        "GET",
        "/api/fs/list?path=/p115ok&refresh=true",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(srec, StatusCode::OK, "{vrec}");
    assert!(!vrec.get("stale").and_then(|x| x.as_bool()).unwrap_or(false));
    let (_, _, vh4) = req_json(&app, "GET", "/api/mounts/health", Some(&admin), None).await;
    let m_rec = vh4
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "p115ok")
        .unwrap();
    assert_eq!(m_rec["health_status"], "ok", "{m_rec}");
}
