//! Comprehensive integration tests for RHEA-933:
//! Public gallery video & audio support (default off, visitor inline playback only by default,
//! Range handling, access controls, video/audio covers, concurrency limits & immediate release,
//! deduplicated play auditing & stats, AI image-only isolation, 0017->0018 upgrade,
//! slow/failing remote mount backoff, and 115 no auto-batch video read).
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use data_encoding::BASE64URL_NOPAD;
use drivehub_api::auth::LogMailer;
use drivehub_api::gallery::playback::PlayLimitConfig;
use drivehub_api::{connect, redact_sensitive_uri, router, AppState};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::SqlitePool;
use std::collections::HashMap;
use std::io::Cursor;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

struct Resp {
    status: StatusCode,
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
    app: Router,
    st: AppState,
    _mount_dir: tempfile::TempDir,
    data_dir: tempfile::TempDir,
    admin_tok: String,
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
            data_dir,
            admin_tok: String::new(),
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
        assert_eq!(r.status, StatusCode::OK, "mount failed: {}", r.text());

        let init = env
            .call(
                "POST",
                "/api/auth/init",
                None,
                Some(json!({
                    "username": "admin",
                    "email": "admin@example.com",
                    "password": "Password123!"
                })),
            )
            .await;
        assert_eq!(init.status, StatusCode::OK, "init failed: {}", init.text());
        env.admin_tok = init.json()["access_token"].as_str().unwrap().to_string();
        env
    }

    async fn raw(&self, req: Request<Body>) -> Resp {
        let r = self.app.clone().oneshot(req).await.unwrap();
        let status = r.status();
        let headers = r.headers().clone();
        let body = r.into_body().collect().await.unwrap().to_bytes().to_vec();
        Resp {
            status,
            headers,
            body,
        }
    }

    async fn call(&self, method: &str, uri: &str, tok: Option<&str>, body: Option<Value>) -> Resp {
        let mut b = Request::builder().method(method).uri(uri);
        if let Some(t) = tok {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        let req = match body {
            Some(v) => b
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        };
        self.raw(req).await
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
        let req = Request::builder()
            .method("PUT")
            .uri(format!("/api/fs/upload?path={encoded}"))
            .header("authorization", format!("Bearer {}", self.admin_tok))
            .body(Body::from(bytes))
            .unwrap();
        let r = self.raw(req).await;
        assert_eq!(r.status, StatusCode::OK, "upload {vpath}: {}", r.text());
    }
}

fn make_png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    for p in img.pixels_mut() {
        *p = Rgb(rgb);
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn make_mp4(duration_secs: u32) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("clip.mp4");
    let st = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=duration={duration_secs}:size=320x240:rate=15"),
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:duration={duration_secs}"),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("ffmpeg must be installed to run gallery_media tests");
    assert!(st.success(), "ffmpeg failed to create sample mp4");
    std::fs::read(out).unwrap()
}

fn make_mp3(duration_secs: u32, with_cover: bool) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("audio.mp3");
    let mut args: Vec<String> = vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!("sine=frequency=520:duration={duration_secs}"),
    ];
    if with_cover {
        let cover = dir.path().join("cover.jpg");
        let cs = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=orange:s=240x240:d=1",
                "-frames:v",
                "1",
                cover.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(cs.success());
        args.extend([
            "-i".into(),
            cover.to_str().unwrap().into(),
            "-map".into(),
            "0:a".into(),
            "-map".into(),
            "1:v".into(),
            "-c:a".into(),
            "libmp3lame".into(),
            "-id3v2_version".into(),
            "3".into(),
            "-disposition:v:0".into(),
            "attached_pic".into(),
        ]);
    } else {
        args.extend(["-c:a".into(), "libmp3lame".into()]);
    }
    args.push(out.to_str().unwrap().into());
    let st = Command::new("ffmpeg").args(&args).status().unwrap();
    assert!(st.success(), "ffmpeg failed to create sample mp3");
    std::fs::read(out).unwrap()
}

fn forge_expired_guest_token(st: &AppState, slug: &str, pw_hash: &str) -> String {
    type HmacSha256 = Hmac<Sha256>;
    let ptag = drivehub_api::auth::sha256_hex(pw_hash)[..16].to_string();
    let payload = json!({
        "s": slug,
        "p": ptag,
        "e": drivehub_api::auth::now() - 120,
    });
    let encoded = BASE64URL_NOPAD.encode(payload.to_string().as_bytes());
    let mut m = HmacSha256::new_from_slice(&st.auth.jwt_secret).unwrap();
    m.update(b"drivehub-gallery\0");
    m.update(encoded.as_bytes());
    let sig = BASE64URL_NOPAD.encode(&m.finalize().into_bytes()[..24]);
    format!("{encoded}.{sig}")
}

#[tokio::test]
async fn toggles_default_off_isolation_range_playback_and_covers() {
    let env = Env::new().await;
    env.mkdir("/local/Mixed").await;

    let img_bytes = make_png(200, 150, [210, 130, 80]);
    let mp4_bytes = make_mp4(2);
    let avi_bytes = b"RIFF0000AVI fake avi bytes".to_vec();
    let mp3_cover_bytes = make_mp3(3, true);
    let mp3_plain_bytes = make_mp3(2, false);

    env.upload("/local/Mixed/photo.png", img_bytes).await;
    env.upload("/local/Mixed/clip.mp4", mp4_bytes.clone()).await;
    env.upload("/local/Mixed/legacy.avi", avi_bytes).await;
    env.upload("/local/Mixed/song_cover.mp3", mp3_cover_bytes.clone())
        .await;
    env.upload("/local/Mixed/song_plain.mp3", mp3_plain_bytes.clone())
        .await;

    // 1. Default creation: both switches OFF -> behavior matches image-only baseline
    let created = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "mixed-show",
                "title": "Mixed Showcase",
                "root_path": "/local/Mixed",
                "allow_download": false
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text());
    let cj = created.json();
    let gid = cj["id"].as_i64().unwrap();
    assert_eq!(cj["include_videos"], false);
    assert_eq!(cj["include_audio"], false);
    assert_eq!(cj["photo_count"], 1);

    let pub_off = env.call("GET", "/api/g/mixed-show", None, None).await;
    assert_eq!(pub_off.status, StatusCode::OK);
    let pj = pub_off.json();
    assert_eq!(pj["include_videos"], false);
    assert_eq!(pj["include_audio"], false);
    assert_eq!(pj["photo_count"], 1);
    assert_eq!(pj["items"].as_array().unwrap().len(), 1);
    assert_eq!(pj["items"][0]["rel"], "photo.png");
    assert_eq!(pj["items"][0]["media_kind"], "image");
    assert_eq!(pj["items"][0]["playable"], false);
    assert!(pj["items"][0].get("play_url").is_none());
    assert!(pj["items"][0].get("original_url").is_none());

    // Search returns only images when switches are off
    let search_off = env
        .call(
            "GET",
            "/api/g/mixed-show/search?q=clip&mode=keyword",
            None,
            None,
        )
        .await
        .json();
    assert_eq!(search_off["hits"].as_array().unwrap().len(), 0);

    // Every visitor endpoint rejects video/audio when switches are off
    for uri in [
        "/api/g/mixed-show/play/clip.mp4",
        "/api/g/mixed-show/thumb/clip.mp4?size=sm",
        "/api/g/mixed-show/original/clip.mp4",
        "/api/g/mixed-show/play/song_cover.mp3",
        "/api/g/mixed-show/thumb/song_cover.mp3?size=sm",
        "/api/g/mixed-show/original/song_cover.mp3",
    ] {
        let r = env
            .raw(Request::get(uri).body(Body::empty()).unwrap())
            .await;
        assert!(
            r.status == StatusCode::NOT_FOUND || r.status == StatusCode::FORBIDDEN,
            "disabled media {uri} must not be accessible, got {}",
            r.status
        );
    }
    // Even with allow_download=true, original of disabled video/audio is STILL 404
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"allow_download": true})),
        )
        .await;
    assert_eq!(
        env.raw(
            Request::get("/api/g/mixed-show/original/clip.mp4")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.raw(
            Request::get("/api/g/mixed-show/original/song_cover.mp3")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"allow_download": false})),
        )
        .await;

    // 2. Enable videos ONLY
    let patched_v = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"include_videos": true, "include_audio": false})),
        )
        .await;
    assert_eq!(patched_v.status, StatusCode::OK);
    assert_eq!(patched_v.json()["photo_count"], 3); // photo.png + clip.mp4 + legacy.avi

    let detail_v = env
        .call("GET", "/api/g/mixed-show", None, None)
        .await
        .json();
    let items_v = detail_v["items"].as_array().unwrap();
    assert_eq!(items_v.len(), 3);
    let mp4_item = items_v.iter().find(|it| it["rel"] == "clip.mp4").unwrap();
    assert_eq!(mp4_item["media_kind"], "video");
    assert_eq!(mp4_item["playable"], true);
    assert_eq!(mp4_item["play_url"], "/api/g/mixed-show/play/clip.mp4");
    assert!(mp4_item.get("original_url").is_none());
    let avi_item = items_v.iter().find(|it| it["rel"] == "legacy.avi").unwrap();
    assert_eq!(avi_item["media_kind"], "video");
    assert_eq!(avi_item["playable"], false);

    // Audio is still blocked
    assert_eq!(
        env.raw(
            Request::get("/api/g/mixed-show/play/song_cover.mp3")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );

    // 3. Enable audio ONLY (video turned off -> video immediately inaccessible)
    let patched_a = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"include_videos": false, "include_audio": true})),
        )
        .await;
    assert_eq!(patched_a.status, StatusCode::OK);
    assert_eq!(patched_a.json()["photo_count"], 3); // photo.png + 2 mp3s
    assert_eq!(
        env.raw(
            Request::get("/api/g/mixed-show/play/clip.mp4")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.raw(
            Request::get("/api/g/mixed-show/thumb/clip.mp4?size=sm")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );

    // 4. Enable BOTH video and audio
    let patched_both = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"include_videos": true, "include_audio": true})),
        )
        .await;
    assert_eq!(patched_both.status, StatusCode::OK);
    assert_eq!(patched_both.json()["photo_count"], 5);

    // Trigger public_get so background ffprobe starts and wait briefly for local ffprobe to populate duration & dimensions
    let _ = env.call("GET", "/api/g/mixed-show", None, None).await;
    let mut probed_ok = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let d = env
            .call("GET", "/api/g/mixed-show", None, None)
            .await
            .json();
        let items = d["items"].as_array().unwrap();
        let vid = items.iter().find(|i| i["rel"] == "clip.mp4").unwrap();
        let aud = items.iter().find(|i| i["rel"] == "song_cover.mp3").unwrap();
        if vid["duration_secs"].as_f64().is_some()
            && vid["width"].as_i64() == Some(320)
            && vid["height"].as_i64() == Some(240)
            && aud["duration_secs"].as_f64().is_some()
        {
            probed_ok = true;
            break;
        }
    }
    assert!(
        probed_ok,
        "background ffprobe should populate duration_secs and video width/height"
    );

    // 5. Range playback: full 200, first/middle/end/suffix 206, out-of-bounds 416, inline headers
    let total = mp4_bytes.len();
    let full = env
        .raw(
            Request::get("/api/g/mixed-show/play/clip.mp4")
                .header("x-forwarded-for", "198.51.100.10")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(full.status, StatusCode::OK);
    assert_eq!(full.headers.get(header::CONTENT_TYPE).unwrap(), "video/mp4");
    assert_eq!(
        full.headers.get(header::CONTENT_DISPOSITION).unwrap(),
        "inline"
    );
    assert_eq!(full.headers.get(header::ACCEPT_RANGES).unwrap(), "bytes");
    assert_eq!(full.body, mp4_bytes);

    // First segment
    let r_first = env
        .raw(
            Request::get("/api/g/mixed-show/play/clip.mp4")
                .header("x-forwarded-for", "198.51.100.10")
                .header(header::RANGE, "bytes=0-511")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_first.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        r_first.headers.get(header::CONTENT_RANGE).unwrap(),
        &format!("bytes 0-511/{total}")
    );
    assert_eq!(r_first.body, &mp4_bytes[0..512]);

    // Middle segment
    let r_mid = env
        .raw(
            Request::get("/api/g/mixed-show/play/clip.mp4")
                .header("x-forwarded-for", "198.51.100.10")
                .header(header::RANGE, "bytes=512-1023")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_mid.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        r_mid.headers.get(header::CONTENT_RANGE).unwrap(),
        &format!("bytes 512-1023/{total}")
    );
    assert_eq!(r_mid.body, &mp4_bytes[512..1024]);

    // End segment (open-ended)
    let end_start = total - 256;
    let r_end = env
        .raw(
            Request::get("/api/g/mixed-show/play/clip.mp4")
                .header("x-forwarded-for", "198.51.100.10")
                .header(header::RANGE, format!("bytes={end_start}-"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_end.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        r_end.headers.get(header::CONTENT_RANGE).unwrap(),
        &format!("bytes {end_start}-{}/{total}", total - 1)
    );
    assert_eq!(r_end.body, &mp4_bytes[end_start..]);

    // Suffix range
    let r_suf = env
        .raw(
            Request::get("/api/g/mixed-show/play/clip.mp4")
                .header("x-forwarded-for", "198.51.100.10")
                .header(header::RANGE, "bytes=-128")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_suf.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r_suf.body, &mp4_bytes[total - 128..]);

    // Out-of-bounds ranges -> 416
    for bad_range in [
        format!("bytes={total}-"),
        format!("bytes={}-{}", total + 10, total + 100),
        "bytes=500-100".to_string(),
        "bytes=-0".to_string(),
    ] {
        let r_oob = env
            .raw(
                Request::get("/api/g/mixed-show/play/clip.mp4")
                    .header(header::RANGE, bad_range.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(
            r_oob.status,
            StatusCode::RANGE_NOT_SATISFIABLE,
            "range {bad_range} should be 416"
        );
        assert_eq!(
            r_oob.headers.get(header::CONTENT_RANGE).unwrap(),
            &format!("bytes */{total}")
        );
    }

    // HEAD does not count as play
    let r_head = env
        .raw(
            Request::builder()
                .method(Method::HEAD)
                .uri("/api/g/mixed-show/play/clip.mp4")
                .header("x-forwarded-for", "198.51.100.10")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_head.status, StatusCode::OK);
    assert!(r_head.body.is_empty());

    // Original download is STILL 403 when allow_download = false
    assert_eq!(
        env.raw(
            Request::get("/api/g/mixed-show/original/clip.mp4")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    // Type mismatch: image on /play -> 400 media_type_mismatch
    let play_img = env
        .raw(
            Request::get("/api/g/mixed-show/play/photo.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(play_img.status, StatusCode::BAD_REQUEST);
    assert_eq!(play_img.json()["error_code"], "media_type_mismatch");

    // Audio playback
    let play_mp3 = env
        .raw(
            Request::get("/api/g/mixed-show/play/song_cover.mp3")
                .header("x-forwarded-for", "198.51.100.10")
                .header(header::RANGE, "bytes=0-255")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(play_mp3.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        play_mp3.headers.get(header::CONTENT_TYPE).unwrap(),
        "audio/mpeg"
    );
    assert_eq!(
        play_mp3.headers.get(header::CONTENT_DISPOSITION).unwrap(),
        "inline"
    );
    assert_eq!(play_mp3.body, &mp3_cover_bytes[0..256]);

    // 6. Audit & access stats: multiple Range requests for clip.mp4 counted ONLY ONCE!
    env.st.audit_log.flush().await;
    let play_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT path, detail FROM audit_log WHERE channel = 'gallery' AND action = 'gallery_play'",
    )
    .fetch_all(&env.st.db)
    .await
    .unwrap();
    let clip_plays = play_rows
        .iter()
        .filter(|(p, _)| p == "/local/Mixed/clip.mp4")
        .count();
    let song_plays = play_rows
        .iter()
        .filter(|(p, _)| p == "/local/Mixed/song_cover.mp3")
        .count();
    assert_eq!(
        clip_plays, 1,
        "multiple Range requests must count once: {play_rows:?}"
    );
    assert_eq!(song_plays, 1, "audio play recorded once: {play_rows:?}");

    let stats = env
        .call(
            "GET",
            "/api/stats/access?scope=files",
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(stats.status, StatusCode::OK);
    let sj = stats.json();
    assert!(sj["summary"]["previews"].as_i64().unwrap() >= 2);
    let by_action = sj["summary"]["by_action"].as_array().unwrap();
    assert!(
        by_action
            .iter()
            .any(|a| a["action"] == "gallery_play" && a["count"] == 2),
        "access stats should include gallery_play=2: {sj}"
    );

    // 7. Video cover (reuses video_cover.rs cache & 304) and audio embedded cover vs no-cover
    let v_thumb = env
        .raw(
            Request::get("/api/g/mixed-show/thumb/clip.mp4?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(v_thumb.status, StatusCode::OK, "{}", v_thumb.text());
    assert_eq!(
        v_thumb.headers.get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );
    let v_etag = v_thumb
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let v_304 = env
        .raw(
            Request::get("/api/g/mixed-show/thumb/clip.mp4?size=sm")
                .header(header::IF_NONE_MATCH, &v_etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(v_304.status, StatusCode::NOT_MODIFIED);
    // Verify file landed in video_covers cache dir (reusing video_cover.rs)
    assert!(env.data_dir.path().join("video_covers").exists());

    // Audio WITH embedded cover
    let a_thumb = env
        .raw(
            Request::get("/api/g/mixed-show/thumb/song_cover.mp3?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(a_thumb.status, StatusCode::OK, "{}", a_thumb.text());
    assert_eq!(
        a_thumb.headers.get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );
    assert_eq!(
        a_thumb.headers.get("x-drivehub-cover-source").unwrap(),
        "audio-embedded"
    );
    let a_etag = a_thumb
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let a_304 = env
        .raw(
            Request::get("/api/g/mixed-show/thumb/song_cover.mp3?size=sm")
                .header(header::IF_NONE_MATCH, &a_etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(a_304.status, StatusCode::NOT_MODIFIED);

    // Audio WITHOUT embedded cover -> explicit 404 audio_no_cover
    let a_nocover = env
        .raw(
            Request::get("/api/g/mixed-show/thumb/song_plain.mp3?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(a_nocover.status, StatusCode::NOT_FOUND);
    assert_eq!(a_nocover.json()["error_code"], "audio_no_cover");
}

#[tokio::test]
async fn access_controls_password_token_log_redaction_hidden_and_traversal() {
    let env = Env::new().await;
    env.mkdir("/local/Vault").await;
    env.mkdir("/local/Vault/sub").await;
    env.mkdir("/local/Outside").await;

    let mp4 = make_mp4(1);
    let mp3 = make_mp3(1, false);
    env.upload("/local/Vault/video.mp4", mp4.clone()).await;
    env.upload("/local/Vault/sub/nested.mp4", mp4.clone()).await;
    env.upload("/local/Vault/track.mp3", mp3.clone()).await;
    env.upload("/local/Outside/secret.mp4", mp4.clone()).await;

    // 1. Password gallery
    let created = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "pw-media",
                "title": "Password Media",
                "root_path": "/local/Vault",
                "visibility": "password",
                "password": "my-secret-pass",
                "recursive": false,
                "include_videos": true,
                "include_audio": true,
                "allow_download": false
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text());
    let gid = created.json()["id"].as_i64().unwrap();

    // No token -> 401
    let no_tok = env
        .raw(
            Request::get("/api/g/pw-media/play/video.mp4")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(no_tok.status, StatusCode::UNAUTHORIZED);
    assert_eq!(no_tok.json()["need_password"], true);

    // Wrong token -> 401
    let bad_tok = env
        .raw(
            Request::get("/api/g/pw-media/play/video.mp4?t=wrong.token")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_tok.status, StatusCode::UNAUTHORIZED);

    // Expired token -> 401
    let pw_hash: String = sqlx::query_scalar("SELECT password_hash FROM galleries WHERE id = ?")
        .bind(gid)
        .fetch_one(&env.st.db)
        .await
        .unwrap();
    let expired = forge_expired_guest_token(&env.st, "pw-media", &pw_hash);
    let exp_resp = env
        .raw(
            Request::get(format!("/api/g/pw-media/play/video.mp4?t={expired}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(exp_resp.status, StatusCode::UNAUTHORIZED);

    // Unlock and obtain valid token -> works via ?t= query parameter (for <video>/<audio>)
    let unlock = env
        .call(
            "POST",
            "/api/g/pw-media/unlock",
            None,
            Some(json!({"password": "my-secret-pass"})),
        )
        .await;
    assert_eq!(unlock.status, StatusCode::OK);
    let token = unlock.json()["token"].as_str().unwrap().to_string();

    // Check log URI redaction helper strips ?t= completely
    let uri: axum::http::Uri = format!("/api/g/pw-media/play/video.mp4?t={token}&size=sm")
        .parse()
        .unwrap();
    let redacted = redact_sensitive_uri(&uri);
    assert!(
        !redacted.contains(&token),
        "token leaked into URI log: {redacted}"
    );
    assert!(
        redacted.contains("t=[REDACTED]"),
        "expected redaction marker: {redacted}"
    );

    // Play with valid ?t=
    let ok_play = env
        .raw(
            Request::get(format!("/api/g/pw-media/play/video.mp4?t={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(ok_play.status, StatusCode::OK);
    assert_eq!(ok_play.body, mp4);

    // Verify audit log NEVER contains the guest token
    env.st.audit_log.flush().await;
    let all_audit: Vec<(String, String)> = sqlx::query_as("SELECT path, detail FROM audit_log")
        .fetch_all(&env.st.db)
        .await
        .unwrap();
    for (p, d) in &all_audit {
        assert!(
            !p.contains(&token) && !d.contains(&token),
            "token leaked into audit: {p} / {d}"
        );
    }

    // Path traversal & non-recursive subpath rejected even with valid token
    for bad in [
        format!("/api/g/pw-media/play/../Outside/secret.mp4?t={token}"),
        format!("/api/g/pw-media/play/%2e%2e/Outside/secret.mp4?t={token}"),
        format!("/api/g/pw-media/play/sub/nested.mp4?t={token}"),
    ] {
        let r = env
            .raw(Request::get(bad).body(Body::empty()).unwrap())
            .await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::NOT_FOUND,
            "traversal/non-recursive must be blocked, got {}",
            r.status
        );
    }

    // 2. Hidden video/audio disappears and returns 404 for guest, still accessible for admin
    let hide = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({"rel": "video.mp4", "hidden": true})),
        )
        .await;
    assert_eq!(hide.status, StatusCode::OK);
    assert_eq!(
        env.raw(
            Request::get(format!("/api/g/pw-media/play/video.mp4?t={token}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    let admin_hidden = env
        .raw(
            Request::get("/api/g/pw-media/play/video.mp4")
                .header("authorization", format!("Bearer {}", env.admin_tok))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(admin_hidden.status, StatusCode::OK);

    // 3. Private (admin-only) gallery -> 404 for anonymous/guest, 200 for admin
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"visibility": "private"})),
        )
        .await;
    assert_eq!(
        env.raw(
            Request::get(format!("/api/g/pw-media/play/track.mp3?t={token}"))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.raw(
            Request::get("/api/g/pw-media/play/track.mp3")
                .header("authorization", format!("Bearer {}", env.admin_tok))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::OK
    );

    // 4. Disabled gallery -> 404 for anonymous, 200 for admin
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"visibility": "public", "enabled": false})),
        )
        .await;
    assert_eq!(
        env.raw(
            Request::get("/api/g/pw-media/play/track.mp3")
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        env.raw(
            Request::get("/api/g/pw-media/play/track.mp3")
                .header("authorization", format!("Bearer {}", env.admin_tok))
                .body(Body::empty())
                .unwrap()
        )
        .await
        .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn concurrency_limits_global_gallery_visitor_and_release_on_disconnect() {
    let env = Env::new().await;
    env.mkdir("/local/G1").await;
    env.mkdir("/local/G2").await;

    // 64 KiB sample videos so the response body stays open until dropped/consumed.
    let mp4 = make_mp4(1);
    env.upload("/local/G1/v1.mp4", mp4.clone()).await;
    env.upload("/local/G2/v2.mp4", mp4).await;

    let g1_id = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "conc-g1",
                "title": "Conc G1",
                "root_path": "/local/G1",
                "include_videos": true
            })),
        )
        .await
        .json()["id"]
        .as_i64()
        .unwrap();
    let g2_id = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "conc-g2",
                "title": "Conc G2",
                "root_path": "/local/G2",
                "include_videos": true
            })),
        )
        .await
        .json()["id"]
        .as_i64()
        .unwrap();

    // Configure deterministic limits: global=3, per_gallery=2, per_visitor=1, retry_after=7
    env.st.gallery.playback.set_config(PlayLimitConfig {
        max_global: 3,
        max_per_gallery: 2,
        max_per_visitor: 1,
        retry_after_secs: 7,
        dedup_secs: 300,
    });

    let open_stream = |slug: &str, file: &str, ip: &str| {
        let app = env.app.clone();
        let uri = format!("/api/g/{slug}/play/{file}");
        let ip = ip.to_string();
        async move {
            app.oneshot(
                Request::get(uri)
                    .header("x-forwarded-for", ip)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };

    // Visitor A opens stream 1 on G1 (hold response unconsumed to simulate active streaming)
    let r_a1 = open_stream("conc-g1", "v1.mp4", "203.0.113.1").await;
    assert_eq!(r_a1.status(), StatusCode::OK);
    let snap = env
        .st
        .gallery
        .playback
        .active_snapshot(g1_id, "203.0.113.1");
    assert_eq!((snap.global, snap.gallery, snap.visitor), (1, 1, 1));

    // Visitor A opens stream 2 on G1 -> 429 per-visitor limit
    let r_a2 = open_stream("conc-g1", "v1.mp4", "203.0.113.1").await;
    assert_eq!(r_a2.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r_a2.headers().get(header::RETRY_AFTER).unwrap(), "7");
    let b_a2: Value =
        serde_json::from_slice(&r_a2.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_a2["error_code"], "gallery_play_limit_visitor");
    assert_eq!(b_a2["retry_after_secs"], 7);

    // Visitor B opens stream 1 on G1 -> 200 (G1 now at 2/2)
    let r_b1 = open_stream("conc-g1", "v1.mp4", "203.0.113.2").await;
    assert_eq!(r_b1.status(), StatusCode::OK);

    // Visitor C opens stream 1 on G1 -> 429 per-gallery limit
    let r_c1 = open_stream("conc-g1", "v1.mp4", "203.0.113.3").await;
    assert_eq!(r_c1.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r_c1.headers().get(header::RETRY_AFTER).unwrap(), "7");
    let b_c1: Value =
        serde_json::from_slice(&r_c1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_c1["error_code"], "gallery_play_limit_gallery");

    // Visitor C opens stream 1 on G2 -> 200 (global now at 3/3)
    let r_c2 = open_stream("conc-g2", "v2.mp4", "203.0.113.3").await;
    assert_eq!(r_c2.status(), StatusCode::OK);

    // Visitor D opens stream 1 on G2 -> 429 global limit
    let r_d1 = open_stream("conc-g2", "v2.mp4", "203.0.113.4").await;
    assert_eq!(r_d1.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r_d1.headers().get(header::RETRY_AFTER).unwrap(), "7");
    let b_d1: Value =
        serde_json::from_slice(&r_d1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b_d1["error_code"], "gallery_play_limit_global");

    // Drop Visitor A's response (client disconnect) -> immediately releases slot!
    drop(r_a1);
    let snap_after = env
        .st
        .gallery
        .playback
        .active_snapshot(g1_id, "203.0.113.1");
    assert_eq!(
        (snap_after.global, snap_after.gallery, snap_after.visitor),
        (2, 1, 0),
        "dropping stream must immediately release all counters"
    );

    // Visitor A can immediately play again
    let r_a3 = open_stream("conc-g1", "v1.mp4", "203.0.113.1").await;
    assert_eq!(r_a3.status(), StatusCode::OK);

    // Drop all remaining streams -> everything returns to 0
    drop(r_a3);
    drop(r_b1);
    drop(r_c2);
    let snap_zero = env
        .st
        .gallery
        .playback
        .active_snapshot(g2_id, "203.0.113.3");
    assert_eq!(
        (snap_zero.global, snap_zero.gallery, snap_zero.visitor),
        (0, 0, 0)
    );
}

#[tokio::test]
async fn ai_isolation_only_processes_images_and_keyword_search_covers_all_types() {
    let env = Env::new().await;
    env.mkdir("/local/AiMix").await;
    env.upload(
        "/local/AiMix/sunset.png",
        make_png(160, 120, [230, 120, 60]),
    )
    .await;
    env.upload("/local/AiMix/ocean_wave.mp4", make_mp4(1)).await;
    env.upload("/local/AiMix/rain_piano.mp3", make_mp3(1, false))
        .await;

    // Spin up a local mock OpenAI-compatible AI server to count every single AI call.
    let vision_calls = Arc::new(AtomicUsize::new(0));
    let embed_calls = Arc::new(AtomicUsize::new(0));
    let vc = vision_calls.clone();
    let ec = embed_calls.clone();
    let ai_app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move || {
                let vc = vc.clone();
                async move {
                    vc.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "choices": [{
                            "message": {
                                "content": "{\"title\":\"暮色海湾\",\"caption\":\"金色夕阳洒在海面上\",\"tags\":[\"夕阳\",\"海湾\"]}"
                            }
                        }],
                        "usage": {"prompt_tokens": 100, "completion_tokens": 30}
                    }))
                }
            }),
        )
        .route(
            "/v1/embeddings",
            post(move || {
                let ec = ec.clone();
                async move {
                    ec.fetch_add(1, Ordering::SeqCst);
                    let vec_data: Vec<f32> =
                        (0..256).map(|i| if i == 0 { 1.0 } else { 0.0 }).collect();
                    Json(json!({
                        "data": [{"embedding": vec_data}],
                        "usage": {"prompt_tokens": 20, "total_tokens": 20}
                    }))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ai_base = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, ai_app).await.unwrap() });

    let cfg_res = env
        .call(
            "PUT",
            "/api/admin/ai/settings",
            Some(&env.admin_tok),
            Some(json!({
                "vision_provider": "openai",
                "vision_model": "gpt-4o-mini",
                "embed_provider": "openai",
                "embed_model": "text-embedding-3-small",
                "embed_dim": 256,
                "providers": {
                    "openai": {
                        "base_url": ai_base,
                        "api_key": "sk-test-mock-key"
                    }
                }
            })),
        )
        .await;
    assert_eq!(cfg_res.status, StatusCode::OK, "{}", cfg_res.text());

    let gid = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "ai-mix",
                "title": "AI Mix",
                "root_path": "/local/AiMix",
                "include_videos": true,
                "include_audio": true
            })),
        )
        .await
        .json()["id"]
        .as_i64()
        .unwrap();

    // 1. Cost estimates ONLY count the 1 image (never video/audio)
    let est_cap = env
        .call(
            "GET",
            &format!("/api/galleries/{gid}/ai/estimate?task=caption"),
            Some(&env.admin_tok),
            None,
        )
        .await
        .json();
    assert_eq!(est_cap["total_photos"], 1);
    assert_eq!(est_cap["pending_photos"], 1);

    let est_emb = env
        .call(
            "GET",
            &format!("/api/galleries/{gid}/ai/estimate?task=embed"),
            Some(&env.admin_tok),
            None,
        )
        .await
        .json();
    assert_eq!(est_emb["total_photos"], 1);
    assert_eq!(est_emb["pending_photos"], 1);

    // 2. Single AI caption on video or audio -> 400 media_type_mismatch, 0 AI calls
    for rel in ["ocean_wave.mp4", "rain_piano.mp3"] {
        let r = env
            .call(
                "POST",
                &format!("/api/galleries/{gid}/ai/caption"),
                Some(&env.admin_tok),
                Some(json!({"rel": rel})),
            )
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(r.json()["error_code"], "media_type_mismatch");
    }
    assert_eq!(vision_calls.load(Ordering::SeqCst), 0);

    // 3. Batch AI caption -> processes ONLY the 1 image
    let start_cap = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/caption-batch"),
            Some(&env.admin_tok),
            Some(json!({})),
        )
        .await;
    assert_eq!(start_cap.status, StatusCode::OK);
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let j = env
            .call(
                "GET",
                &format!("/api/galleries/{gid}/ai/jobs"),
                Some(&env.admin_tok),
                None,
            )
            .await
            .json();
        if j["caption_job"]["running"] == false {
            assert_eq!(j["total_photos"], 1, "{j}");
            assert_eq!(j["caption_job"]["total"], 1, "{j}");
            assert_eq!(j["caption_job"]["done"], 1, "{j}");
            assert_eq!(j["captioned_count"], 1, "{j}");
            break;
        }
    }
    assert_eq!(
        vision_calls.load(Ordering::SeqCst),
        1,
        "only the single image may call vision AI"
    );

    // 4. Batch AI embed -> processes ONLY the 1 image
    let start_emb = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/ai/embed-batch"),
            Some(&env.admin_tok),
            Some(json!({})),
        )
        .await;
    assert_eq!(start_emb.status, StatusCode::OK);
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let j = env
            .call(
                "GET",
                &format!("/api/galleries/{gid}/ai/jobs"),
                Some(&env.admin_tok),
                None,
            )
            .await
            .json();
        if j["embed_job"]["running"] == false {
            assert_eq!(j["embed_job"]["total"], 1);
            assert_eq!(j["embed_job"]["done"], 1);
            assert_eq!(j["embedded_count"], 1);
            break;
        }
    }
    assert_eq!(
        embed_calls.load(Ordering::SeqCst),
        1,
        "only the single image may call embedding AI"
    );

    // 5. User title/caption/hidden work on video & audio too
    assert_eq!(
        env.call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({
                "rel": "ocean_wave.mp4",
                "user_title": "太平洋海浪",
                "user_caption": "傍晚拍下的海风与涛声"
            })),
        )
        .await
        .status,
        StatusCode::OK
    );
    assert_eq!(
        env.call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({
                "rel": "rain_piano.mp3",
                "user_title": "雨夜钢琴",
                "user_caption": "窗外淅沥雨声伴奏"
            })),
        )
        .await
        .status,
        StatusCode::OK
    );

    // 6. Keyword search covers filename, title, and caption across all 3 types
    for (q, want_rel) in [
        ("ocean_wave", "ocean_wave.mp4"),
        ("太平洋海浪", "ocean_wave.mp4"),
        ("涛声", "ocean_wave.mp4"),
        ("rain_piano", "rain_piano.mp3"),
        ("雨夜钢琴", "rain_piano.mp3"),
        ("淅沥雨声", "rain_piano.mp3"),
    ] {
        let enc: String = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("q", q)
            .append_pair("mode", "keyword")
            .finish();
        let sr = env
            .call("GET", &format!("/api/g/ai-mix/search?{enc}"), None, None)
            .await
            .json();
        let hits = sr["hits"].as_array().unwrap();
        assert!(
            hits.iter().any(|h| h["item"]["rel"] == want_rel),
            "keyword query '{q}' should match {want_rel}, got {sr}"
        );
    }

    // 7. Semantic search ONLY returns images (never video/audio)
    let sem = env
        .call(
            "GET",
            "/api/g/ai-mix/search?q=sunset&mode=semantic",
            None,
            None,
        )
        .await
        .json();
    let sem_hits = sem["hits"].as_array().unwrap();
    assert!(!sem_hits.is_empty());
    assert!(
        sem_hits.iter().all(|h| h["item"]["media_kind"] == "image"),
        "semantic search must only match images: {sem}"
    );

    // 8. /similar rejects video/audio as target
    let sim_vid = env
        .call(
            "GET",
            "/api/g/ai-mix/similar?rel=ocean_wave.mp4",
            None,
            None,
        )
        .await;
    assert_eq!(sim_vid.status, StatusCode::BAD_REQUEST);
    assert_eq!(sim_vid.json()["error_code"], "media_type_mismatch");
}

#[tokio::test]
async fn upgrade_from_0017_preserves_data_defaults_off_and_restarts_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_0017.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());

    // Build a database with ONLY migrations 0001..=0017 (using a temp copy of migrations dir without 0018).
    let mig_tmp = tempfile::tempdir().unwrap();
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for entry in std::fs::read_dir(&src_dir).unwrap() {
        let entry = entry.unwrap();
        let fname = entry.file_name();
        let s = fname.to_string_lossy();
        if s.ends_with(".sql") && !s.starts_with("0018_") {
            std::fs::copy(entry.path(), mig_tmp.path().join(fname)).unwrap();
        }
    }
    let migrator_0017 = sqlx::migrate::Migrator::new(mig_tmp.path()).await.unwrap();
    let pool_0017 = SqlitePool::connect(&url).await.unwrap();
    migrator_0017.run(&pool_0017).await.unwrap();

    // Seed pre-upgrade gallery & photo_meta rows
    sqlx::query(
        "INSERT INTO galleries (slug, title, root_path, created_at, updated_at)
         VALUES ('old-album', 'Old Album', '/local/Old', 1700000000, 1700000000)",
    )
    .execute(&pool_0017)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO photo_meta (path, size, user_title, updated_at)
         VALUES ('/local/Old/p1.png', 1234, 'Keep Me', 1700000000)",
    )
    .execute(&pool_0017)
    .await
    .unwrap();
    pool_0017.close().await;

    // Upgrade via drivehub_api::connect (applies 0018)
    let upgraded = connect(&url).await.unwrap();
    let g_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM galleries")
        .fetch_one(&upgraded)
        .await
        .unwrap();
    let m_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM photo_meta")
        .fetch_one(&upgraded)
        .await
        .unwrap();
    assert_eq!(g_cnt, 1);
    assert_eq!(m_cnt, 1);

    let (inc_v, inc_a): (i64, i64) = sqlx::query_as(
        "SELECT include_videos, include_audio FROM galleries WHERE slug = 'old-album'",
    )
    .fetch_one(&upgraded)
    .await
    .unwrap();
    assert_eq!(
        (inc_v, inc_a),
        (0, 0),
        "existing galleries must default both toggles to 0"
    );

    let (title, dur): (Option<String>, Option<f64>) = sqlx::query_as(
        "SELECT user_title, duration_secs FROM photo_meta WHERE path = '/local/Old/p1.png'",
    )
    .fetch_one(&upgraded)
    .await
    .unwrap();
    assert_eq!(title.as_deref(), Some("Keep Me"));
    assert_eq!(dur, None);
    upgraded.close().await;

    // Repeated startup must succeed cleanly with data intact
    let restarted = connect(&url).await.unwrap();
    let g_cnt2: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM galleries")
        .fetch_one(&restarted)
        .await
        .unwrap();
    assert_eq!(g_cnt2, 1);
    restarted.close().await;
}

#[derive(Clone)]
struct MockDavState {
    files: Arc<HashMap<String, Vec<u8>>>,
    delay: Duration,
    fail_reads: bool,
    read_hits: Arc<AtomicUsize>,
}

fn serve_range(bytes: &[u8], headers: &HeaderMap) -> Response {
    let total = bytes.len() as u64;
    if let Some(rh) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Ok(Some((s, e))) = drivehub_api::fs_api::parse_range(rh, total) {
            let slice = bytes[s as usize..=e as usize].to_vec();
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_LENGTH, slice.len())
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_RANGE, format!("bytes {s}-{e}/{total}"))
                .body(Body::from(slice))
                .unwrap();
        }
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_LENGTH, total)
        .header(header::ACCEPT_RANGES, "bytes")
        .body(Body::from(bytes.to_vec()))
        .unwrap()
}

async fn mock_dav_handler(
    State(st): State<MockDavState>,
    method: Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    let path = uri.path().trim_matches('/');
    if method.as_str() == "PROPFIND" {
        let mut xml =
            String::from(r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#);
        if path.is_empty() || path == "Media" {
            let base = if path.is_empty() { "/" } else { "/Media/" };
            xml.push_str(&format!(
                r#"<D:response><D:href>{base}</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype><D:getlastmodified>Wed, 01 Jan 2025 00:00:00 GMT</D:getlastmodified></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"#
            ));
            let depth = headers
                .get("depth")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("1");
            if depth != "0" {
                if path.is_empty() {
                    xml.push_str(
                        r#"<D:response><D:href>/Media/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype><D:getlastmodified>Wed, 01 Jan 2025 00:00:00 GMT</D:getlastmodified></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"#,
                    );
                } else {
                    for (name, data) in st.files.iter() {
                        xml.push_str(&format!(
                            r#"<D:response><D:href>/Media/{name}</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getlastmodified>Wed, 01 Jan 2025 00:00:00 GMT</D:getlastmodified></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"#,
                            data.len()
                        ));
                    }
                }
            }
        } else if let Some(name) = path.strip_prefix("Media/") {
            if let Some(data) = st.files.get(name) {
                xml.push_str(&format!(
                    r#"<D:response><D:href>/Media/{name}</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getlastmodified>Wed, 01 Jan 2025 00:00:00 GMT</D:getlastmodified></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"#,
                    data.len()
                ));
            } else {
                return StatusCode::NOT_FOUND.into_response();
            }
        } else {
            return StatusCode::NOT_FOUND.into_response();
        }
        xml.push_str("</D:multistatus>");
        return Response::builder()
            .status(StatusCode::MULTI_STATUS)
            .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
            .body(Body::from(xml))
            .unwrap();
    }

    if let Some(name) = path.strip_prefix("Media/") {
        if let Some(data) = st.files.get(name) {
            if method == Method::HEAD {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, data.len())
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::empty())
                    .unwrap();
            }
            st.read_hits.fetch_add(1, Ordering::SeqCst);
            if !st.delay.is_zero() {
                tokio::time::sleep(st.delay).await;
            }
            if st.fail_reads {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            return serve_range(data, &headers);
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

#[tokio::test]
async fn slow_and_failing_mock_drives_never_slow_list_or_retry_densely() {
    let env = Env::new().await;
    let mp4 = make_mp4(2);
    let mut files = HashMap::new();
    files.insert("slow_clip.mp4".to_string(), mp4.clone());
    files.insert("slow_clip2.mp4".to_string(), mp4.clone());
    let files = Arc::new(files);

    // 1. Slow mock WebDAV drive (800ms delay per file read)
    let slow_hits = Arc::new(AtomicUsize::new(0));
    let slow_state = MockDavState {
        files: files.clone(),
        delay: Duration::from_millis(800),
        fail_reads: false,
        read_hits: slow_hits.clone(),
    };
    let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_url = format!("http://{}", slow_listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            slow_listener,
            Router::new()
                .fallback(any(mock_dav_handler))
                .with_state(slow_state),
        )
        .await
        .unwrap();
    });

    let m_slow = env
        .call(
            "POST",
            "/api/mounts",
            Some(&env.admin_tok),
            Some(json!({
                "name": "slowdav",
                "kind": "webdav",
                "options": {
                    "endpoint": slow_url,
                    "cover_interval_ms": "10"
                }
            })),
        )
        .await;
    assert_eq!(m_slow.status, StatusCode::OK, "{}", m_slow.text());

    let g_slow = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "slow-gal",
                "title": "Slow Gallery",
                "root_path": "/slowdav/Media",
                "include_videos": true
            })),
        )
        .await;
    assert_eq!(g_slow.status, StatusCode::OK, "{}", g_slow.text());

    // First public_get MUST return immediately (< 400ms), NOT waiting for 800ms+ probe reads!
    let t0 = Instant::now();
    let resp = env.call("GET", "/api/g/slow-gal", None, None).await;
    let elapsed = t0.elapsed();
    assert_eq!(resp.status, StatusCode::OK);
    assert!(
        elapsed < Duration::from_millis(400),
        "gallery list waited on slow media probe: {elapsed:?}"
    );
    let body = resp.json();
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
    assert!(
        body["items"][0]["duration_secs"].is_null(),
        "initial list should leave unprobed duration empty"
    );

    // 2. Failing mock WebDAV drive (every file read returns 502)
    let fail_hits = Arc::new(AtomicUsize::new(0));
    let fail_state = MockDavState {
        files,
        delay: Duration::from_millis(10),
        fail_reads: true,
        read_hits: fail_hits.clone(),
    };
    let fail_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fail_url = format!("http://{}", fail_listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            fail_listener,
            Router::new()
                .fallback(any(mock_dav_handler))
                .with_state(fail_state),
        )
        .await
        .unwrap();
    });

    let m_fail = env
        .call(
            "POST",
            "/api/mounts",
            Some(&env.admin_tok),
            Some(json!({
                "name": "faildav",
                "kind": "webdav",
                "options": {
                    "endpoint": fail_url,
                    "cover_interval_ms": "10"
                }
            })),
        )
        .await;
    assert_eq!(m_fail.status, StatusCode::OK, "{}", m_fail.text());

    let g_fail = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "fail-gal",
                "title": "Fail Gallery",
                "root_path": "/faildav/Media",
                "include_videos": true
            })),
        )
        .await;
    assert_eq!(g_fail.status, StatusCode::OK, "{}", g_fail.text());

    // Repeatedly hit GET /api/g/fail-gal 6 times over 400ms; backoff must prevent dense retries!
    for _ in 0..6 {
        let r = env.call("GET", "/api/g/fail-gal", None, None).await;
        assert_eq!(r.status, StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    let hits = fail_hits.load(Ordering::SeqCst);
    assert!(
        hits <= 4,
        "failing mock drive must back off without dense retries, got {hits} read attempts"
    );
}

#[tokio::test]
async fn p115_gallery_list_never_auto_reads_raw_videos() {
    let env = Env::new().await;
    let downurl_hits = Arc::new(AtomicUsize::new(0));
    let dh = downurl_hits.clone();
    let mock_115 = Router::new()
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|| async { Json(json!({"state": 0, "data": {"user_id": 12345}})) }),
        )
        .route(
            "/files",
            get(|axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>| async move {
                let cid = q.get("cid").map(String::as_str).unwrap_or("0");
                if cid == "0" {
                    return Json(json!({
                        "state": true,
                        "cid": "0",
                        "count": 1,
                        "offset": 0,
                        "data": [{"cid": "10", "pid": "0", "n": "movies", "t": "1700000000"}]
                    }));
                }
                let mut rows = Vec::new();
                for i in 1..=5 {
                    rows.push(json!({
                        "fid": format!("100{i}"),
                        "cid": "10",
                        "n": format!("movie_{i:02}.mp4"),
                        "s": 5000000,
                        "pc": format!("pc{i:02}"),
                        "te": "1700000000"
                    }));
                }
                Json(json!({"state": true, "cid": "10", "count": 5, "offset": 0, "data": rows}))
            }),
        )
        .route(
            "/app/chrome/downurl",
            post(move || {
                let dh = dh.clone();
                async move {
                    dh.fetch_add(1, Ordering::SeqCst);
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, mock_115).await.unwrap() });

    let m = env
        .call(
            "POST",
            "/api/mounts",
            Some(&env.admin_tok),
            Some(json!({
                "name": "p115gal",
                "kind": "p115",
                "options": {
                    "cookie": "UID=12345_A1_1700000000; CID=abc; SEID=def",
                    "webapi_endpoint": base,
                    "proapi_endpoint": base,
                    "passport_endpoint": base,
                    "cover_concurrency": "1",
                    "cover_interval_ms": "10"
                }
            })),
        )
        .await;
    assert_eq!(m.status, StatusCode::OK, "{}", m.text());

    let g = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "p115-videos",
                "title": "115 Videos",
                "root_path": "/p115gal/movies",
                "recursive": false,
                "include_videos": true
            })),
        )
        .await;
    assert_eq!(g.status, StatusCode::OK, "{}", g.text());

    let list = env.call("GET", "/api/g/p115-videos", None, None).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text());
    assert_eq!(list.json()["items"].as_array().unwrap().len(), 5);

    // Wait briefly to confirm NO background probe ever calls 115 downurl on raw videos!
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        downurl_hits.load(Ordering::SeqCst),
        0,
        "115 gallery must never auto-batch-read raw videos"
    );
}

#[tokio::test]
async fn p115_recursive_scan_with_default_cover_interval_is_fast() {
    let env = Env::new().await;
    let mock_115 = Router::new()
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|| async { Json(json!({"state": 0, "data": {"user_id": 12345}})) }),
        )
        .route(
            "/files",
            get(
                |axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>| async move {
                    let cid = q.get("cid").map(String::as_str).unwrap_or("0");
                    if cid == "0" {
                        return Json(json!({
                            "state": true,
                            "cid": "0",
                            "count": 1,
                            "offset": 0,
                            "data": [{"cid": "100", "pid": "0", "n": "Album", "t": "1700000000"}]
                        }));
                    }
                    if cid == "100" {
                        let dirs: Vec<Value> = (1..=12)
                            .map(|i| {
                                json!({
                                    "cid": format!("{}", 200 + i),
                                    "pid": "100",
                                    "n": format!("sub_{i:02}"),
                                    "t": "1700000000"
                                })
                            })
                            .collect();
                        return Json(json!({
                            "state": true,
                            "cid": "100",
                            "count": dirs.len(),
                            "offset": 0,
                            "data": dirs
                        }));
                    }
                    let cid_num: u32 = cid.parse().unwrap_or(0);
                    if (201..=212).contains(&cid_num) {
                        let sub = cid_num - 200;
                        let imgs = vec![
                            json!({
                                "fid": format!("f{sub}1"),
                                "cid": cid,
                                "n": format!("img_{sub:02}_1.jpg"),
                                "s": 102400,
                                "pc": format!("pc_{sub}_1"),
                                "te": "1700000000"
                            }),
                            json!({
                                "fid": format!("f{sub}2"),
                                "cid": cid,
                                "n": format!("img_{sub:02}_2.jpg"),
                                "s": 102400,
                                "pc": format!("pc_{sub}_2"),
                                "te": "1700000000"
                            }),
                        ];
                        return Json(json!({
                            "state": true,
                            "cid": cid,
                            "count": 2,
                            "offset": 0,
                            "data": imgs
                        }));
                    }
                    Json(json!({"state": true, "cid": cid, "count": 0, "offset": 0, "data": []}))
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, mock_115).await.unwrap() });

    // Intentionally omit `cover_interval_ms` so 115 uses the default 1500ms video cover pacing.
    let m = env
        .call(
            "POST",
            "/api/mounts",
            Some(&env.admin_tok),
            Some(json!({
                "name": "p115fast",
                "kind": "p115",
                "options": {
                    "cookie": "UID=12345_A1_1700000000; CID=abc; SEID=def",
                    "webapi_endpoint": base,
                    "proapi_endpoint": base,
                    "passport_endpoint": base
                }
            })),
        )
        .await;
    assert_eq!(m.status, StatusCode::OK, "{}", m.text());

    let g = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "p115-imgs",
                "title": "115 Images",
                "root_path": "/p115fast/Album",
                "recursive": true,
                "include_videos": false,
                "include_audio": false
            })),
        )
        .await;
    assert_eq!(g.status, StatusCode::OK, "{}", g.text());
    let gid = g.json()["id"].as_i64().unwrap();
    // Invalidate manifest cache so GET /api/g/p115-imgs performs a real cold recursive scan.
    env.st.gallery.invalidate_gallery_manifest(gid);

    let t0 = Instant::now();
    let list = env.call("GET", "/api/g/p115-imgs", None, None).await;
    let elapsed = t0.elapsed();
    assert_eq!(list.status, StatusCode::OK, "{}", list.text());
    assert_eq!(list.json()["items"].as_array().unwrap().len(), 24);
    assert!(
        elapsed < Duration::from_secs(2),
        "115 recursive scan must not sleep 1.5s per subdir (elapsed={elapsed:?})"
    );
}

#[tokio::test]
async fn play_dedup_sliding_window_long_stream_idle_reset_and_original_stats_unchanged() {
    let env = Env::new().await;
    env.mkdir("/local/Dedup").await;
    env.upload("/local/Dedup/pic.png", make_png(120, 90, [100, 150, 200]))
        .await;
    env.upload("/local/Dedup/movie.mp4", make_mp4(2)).await;

    let created = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "dedup-gal",
                "title": "Dedup Gallery",
                "root_path": "/local/Dedup",
                "include_videos": true,
                "allow_download": true
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text());

    // Configure a 2s sliding dedup window for fast deterministic testing.
    env.st.gallery.playback.set_config(PlayLimitConfig {
        max_global: 16,
        max_per_gallery: 8,
        max_per_visitor: 2,
        retry_after_secs: 5,
        dedup_secs: 2,
    });

    let count_plays = || {
        let st = env.st.clone();
        async move {
            st.audit_log.flush().await;
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM audit_log WHERE channel = 'gallery' AND action = 'gallery_play' AND path = '/local/Dedup/movie.mp4'",
            )
            .fetch_one(&st.db)
            .await
            .unwrap()
        }
    };

    // 1. Continuous Range requests spanning 2.8s (> 2s window), spaced 700ms apart -> still ONLY 1 play!
    for i in 0..5u64 {
        let start = i * 256;
        let end = start + 255;
        let r = env
            .raw(
                Request::get("/api/g/dedup-gal/play/movie.mp4")
                    .header("x-forwarded-for", "198.51.100.55")
                    .header(header::RANGE, format!("bytes={start}-{end}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
        if i < 4 {
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
    }
    assert_eq!(
        count_plays().await,
        1,
        "continuous Range requests renewing sliding window must count as 1 play"
    );

    // 2. Single long-lived stream held open for 2.3s (> 2s window), then dropped and immediately seeked -> STILL 1 play!
    let long_stream = env
        .app
        .clone()
        .oneshot(
            Request::get("/api/g/dedup-gal/play/movie.mp4")
                .header("x-forwarded-for", "198.51.100.55")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(long_stream.status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(2300)).await;
    // Drop the long stream (renews last-activity timestamp on stream close).
    drop(long_stream);
    let immediate_seek = env
        .raw(
            Request::get("/api/g/dedup-gal/play/movie.mp4")
                .header("x-forwarded-for", "198.51.100.55")
                .header(header::RANGE, "bytes=1024-1279")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(immediate_seek.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        count_plays().await,
        1,
        "seeking right after a long-lived playback stream ends must not double-count"
    );

    // 3. Stop completely for > 2s window, then play again -> counts as play #2!
    tokio::time::sleep(Duration::from_millis(2300)).await;
    let fresh_play = env
        .raw(
            Request::get("/api/g/dedup-gal/play/movie.mp4")
                .header("x-forwarded-for", "198.51.100.55")
                .header(header::RANGE, "bytes=0-255")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(fresh_play.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        count_plays().await,
        2,
        "playing again after idling past the dedup window must count as a new play"
    );

    // 4. Verify `gallery_original` is NOT included in `/api/stats/access?scope=files` (only `gallery_play` is).
    let orig = env
        .raw(
            Request::get("/api/g/dedup-gal/original/pic.png")
                .header("x-forwarded-for", "198.51.100.55")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(orig.status, StatusCode::OK);
    env.st.audit_log.flush().await;
    let stats = env
        .call(
            "GET",
            "/api/stats/access?scope=files",
            Some(&env.admin_tok),
            None,
        )
        .await
        .json();
    assert_eq!(stats["summary"]["downloads"], 0);
    assert_eq!(stats["summary"]["previews"], 2);
    let by_action = stats["summary"]["by_action"].as_array().unwrap();
    assert!(
        !by_action.iter().any(|a| a["action"] == "gallery_original"),
        "gallery_original must not alter /api/stats/access counts: {stats}"
    );
    assert!(
        by_action
            .iter()
            .any(|a| a["action"] == "gallery_play" && a["count"] == 2),
        "gallery_play must be counted in /api/stats/access: {stats}"
    );
}
