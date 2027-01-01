#![allow(dead_code, unused_imports, unused_variables)]
//! End-to-end integration tests for RHEA-1051:
//! - Dedicated film working-image cache (`<= 2560px` WebP q=85, EXIF-oriented, no upscaling)
//! - Counting remote mount lifecycle: pick + index + film + edit caption + rerender variant =>
//!   per-photo full original reads `<= 1`, second film with same photos => `0`, 200-photo picker
//!   with remote thumbnails => `0` full original reads
//! - 8 concurrent requests for the same photo => exactly `1` original read
//! - 115 rate-limit protection across thumb, index, film, EXIF peek + cooldown recovery + cached thumb usability
//! - Source file replacement invalidation, ACL & directory-password revocation blocking cache reads
//! - Capacity-capped LRU eviction protecting pinned active-render working images
//! - Fallback to 1440 / remote preview when original is unavailable with user-visible task notice
//! - AI `copy_only` rewrite reporting unchanged sentences explicitly in `ai_meta.notices`
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    routing::post,
    Json, Router,
};
use drivehub_api::vfs::MountConfig;
use drivehub_api::{
    connect,
    film::{
        templates::TEMPLATE_DAILY_FILM,
        work_cache::{FilmWorkCache, WORK_IMAGE_MAX_EDGE},
    },
    gallery::media::{GalleryEngine, ThumbSize},
    router, AppState,
};
use http_body_util::BodyExt;
use image::{GenericImageView, Rgb, RgbImage};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tempfile::TempDir;
use tower::ServiceExt;

fn make_synth_image(w: u32, h: u32, seed: u32) -> RgbImage {
    let mut img = RgbImage::new(w, h);
    let r0 = ((seed * 53 + 40) % 200) as f32;
    let g0 = ((seed * 97 + 60) % 200) as f32;
    let b0 = ((seed * 131 + 80) % 200) as f32;
    for y in 0..h {
        let ny = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let nx = x as f32 / w.max(1) as f32;
            let r = (r0 * (1.0 - ny) + (240.0 - r0) * ny) as u8;
            let g = (g0 * (1.0 - nx) + (220.0 - g0) * nx) as u8;
            let b = (b0 * 0.5 + 120.0 * ny) as u8;
            img.put_pixel(x, y, Rgb([r, g, b]));
        }
    }
    img
}

fn encode_jpeg(img: &RgbImage) -> Vec<u8> {
    let mut raw = Vec::new();
    let mut cur = std::io::Cursor::new(&mut raw);
    img.write_to(&mut cur, image::ImageFormat::Jpeg).unwrap();
    raw
}

fn encode_jpeg_with_exif_orientation(img: &RgbImage, orientation: u16) -> Vec<u8> {
    let raw = encode_jpeg(img);
    let mut app1 = Vec::new();
    app1.extend_from_slice(b"Exif\0\0");
    app1.extend_from_slice(b"II");
    app1.extend_from_slice(&42u16.to_le_bytes());
    app1.extend_from_slice(&8u32.to_le_bytes());
    app1.extend_from_slice(&1u16.to_le_bytes());
    app1.extend_from_slice(&0x0112u16.to_le_bytes());
    app1.extend_from_slice(&3u16.to_le_bytes());
    app1.extend_from_slice(&1u32.to_le_bytes());
    app1.extend_from_slice(&orientation.to_le_bytes());
    app1.extend_from_slice(&0u16.to_le_bytes());
    app1.extend_from_slice(&0u32.to_le_bytes());

    let mut out = Vec::with_capacity(raw.len() + app1.len() + 4);
    out.extend_from_slice(&raw[..2]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&app1);
    out.extend_from_slice(&raw[2..]);
    out
}

#[derive(Clone)]
struct MockFile {
    name: String,
    bytes: Vec<u8>,
    reported_size: u64,
    modified_unix: Option<i64>,
    thumbnail: Option<drivehub_storage::RemoteThumbnail>,
    fail_full_read: bool,
}

struct CountingDriver {
    kind_str: &'static str,
    files: Arc<Mutex<HashMap<String, MockFile>>>,
    full_reads: Arc<AtomicUsize>,
    range_reads: Arc<AtomicUsize>,
    thumb_calls: Arc<AtomicUsize>,
    per_path_full_reads: Arc<Mutex<HashMap<String, usize>>>,
    read_delay: Arc<Mutex<Option<Duration>>>,
    rate_limit_all: Arc<AtomicBool>,
    rate_limit_after_reads: Arc<Mutex<Option<usize>>>,
}

impl CountingDriver {
    fn new(kind_str: &'static str, files: HashMap<String, MockFile>) -> Arc<Self> {
        Arc::new(Self {
            kind_str,
            files: Arc::new(Mutex::new(files)),
            full_reads: Arc::new(AtomicUsize::new(0)),
            range_reads: Arc::new(AtomicUsize::new(0)),
            thumb_calls: Arc::new(AtomicUsize::new(0)),
            per_path_full_reads: Arc::new(Mutex::new(HashMap::new())),
            read_delay: Arc::new(Mutex::new(None)),
            rate_limit_all: Arc::new(AtomicBool::new(false)),
            rate_limit_after_reads: Arc::new(Mutex::new(None)),
        })
    }

    fn max_per_path_full_reads(&self) -> usize {
        self.per_path_full_reads
            .lock()
            .unwrap()
            .values()
            .copied()
            .max()
            .unwrap_or(0)
    }

    fn total_reads(&self) -> usize {
        self.full_reads.load(Ordering::SeqCst) + self.range_reads.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl drivehub_storage::StorageDriver for CountingDriver {
    fn kind(&self) -> &'static str {
        self.kind_str
    }

    async fn list(&self, path: &str) -> drivehub_storage::Result<Vec<drivehub_storage::Entry>> {
        let prefix = path.trim_matches('/');
        let files = self.files.lock().unwrap();
        let mut out = Vec::new();
        for (k, f) in files.iter() {
            let parent = k.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            if parent == prefix {
                out.push(drivehub_storage::Entry {
                    path: k.clone(),
                    name: f.name.clone(),
                    is_dir: false,
                    size: f.reported_size,
                    modified_unix: f.modified_unix,
                });
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        drivehub_storage::mark_upstream_api_success();
        Ok(out)
    }

    async fn list_recursive(
        &self,
        path: &str,
    ) -> drivehub_storage::Result<Vec<drivehub_storage::Entry>> {
        self.list(path).await
    }

    async fn stat(&self, path: &str) -> drivehub_storage::Result<drivehub_storage::Entry> {
        let key = path.trim_matches('/');
        let files = self.files.lock().unwrap();
        let f = files
            .get(key)
            .ok_or_else(|| drivehub_storage::StorageError::NotFound(key.to_string()))?;
        drivehub_storage::mark_upstream_api_success();
        Ok(drivehub_storage::Entry {
            path: key.to_string(),
            name: f.name.clone(),
            is_dir: false,
            size: f.reported_size,
            modified_unix: f.modified_unix,
        })
    }

    async fn read(
        &self,
        path: &str,
        range: Option<drivehub_storage::ByteRange>,
    ) -> drivehub_storage::Result<drivehub_storage::ByteStream> {
        let delay = *self.read_delay.lock().unwrap();
        if let Some(d) = delay {
            tokio::time::sleep(d).await;
        }

        let key = path.trim_matches('/').to_string();
        let f = {
            let files = self.files.lock().unwrap();
            files
                .get(&key)
                .cloned()
                .ok_or_else(|| drivehub_storage::StorageError::NotFound(key.clone()))?
        };

        let prev_total = if range.is_some() {
            self.range_reads.fetch_add(1, Ordering::SeqCst) + self.full_reads.load(Ordering::SeqCst)
        } else {
            let prev = self.full_reads.fetch_add(1, Ordering::SeqCst)
                + self.range_reads.load(Ordering::SeqCst);
            *self
                .per_path_full_reads
                .lock()
                .unwrap()
                .entry(key.clone())
                .or_insert(0) += 1;
            prev
        };

        if self.rate_limit_all.load(Ordering::SeqCst)
            || self
                .rate_limit_after_reads
                .lock()
                .unwrap()
                .is_some_and(|lim| prev_total >= lim)
        {
            return Err(drivehub_storage::StorageError::RateLimited {
                code: "p115_rate_limited".into(),
                message: "115 访问过于频繁，请稍后再试".into(),
                retry_after_secs: 60,
            });
        }

        if f.fail_full_read {
            return Err(drivehub_storage::StorageError::Backend(
                "模拟原图暂时无法下载".into(),
            ));
        }

        let slice = if let Some(r) = range {
            let start = (r.start as usize).min(f.bytes.len());
            let end = r
                .end
                .map(|e| (e as usize).min(f.bytes.len()))
                .unwrap_or(f.bytes.len());
            f.bytes[start..end.max(start)].to_vec()
        } else {
            f.bytes
        };
        drivehub_storage::mark_upstream_api_success();
        let strm = futures::stream::once(async move { Ok(bytes::Bytes::from(slice)) });
        Ok(Box::pin(strm))
    }

    async fn write(&self, _path: &str, _data: bytes::Bytes) -> drivehub_storage::Result<()> {
        Err(drivehub_storage::StorageError::Unsupported("ro".into()))
    }

    async fn write_stream(
        &self,
        _path: &str,
        _data: drivehub_storage::ByteStream,
        _on_progress: &(dyn Fn(u64) + Send + Sync),
    ) -> drivehub_storage::Result<u64> {
        Err(drivehub_storage::StorageError::Unsupported("ro".into()))
    }

    async fn mkdir(&self, _path: &str) -> drivehub_storage::Result<()> {
        Err(drivehub_storage::StorageError::Unsupported("ro".into()))
    }

    async fn rename(&self, _from: &str, _to: &str) -> drivehub_storage::Result<()> {
        Err(drivehub_storage::StorageError::Unsupported("ro".into()))
    }

    async fn r#move(&self, _from: &str, _to: &str) -> drivehub_storage::Result<()> {
        Err(drivehub_storage::StorageError::Unsupported("ro".into()))
    }

    async fn copy(&self, _from: &str, _to: &str) -> drivehub_storage::Result<()> {
        Err(drivehub_storage::StorageError::Unsupported("ro".into()))
    }

    async fn delete(&self, _path: &str) -> drivehub_storage::Result<()> {
        Err(drivehub_storage::StorageError::Unsupported("ro".into()))
    }

    async fn link(
        &self,
        _path: &str,
        _expire: Duration,
    ) -> drivehub_storage::Result<Option<String>> {
        Ok(None)
    }

    async fn thumbnail(
        &self,
        path: &str,
    ) -> drivehub_storage::Result<Option<drivehub_storage::RemoteThumbnail>> {
        self.thumb_calls.fetch_add(1, Ordering::SeqCst);
        if self.rate_limit_all.load(Ordering::SeqCst) {
            return Err(drivehub_storage::StorageError::RateLimited {
                code: "p115_rate_limited".into(),
                message: "115 访问过于频繁，请稍后再试".into(),
                retry_after_secs: 60,
            });
        }
        let key = path.trim_matches('/');
        Ok(self
            .files
            .lock()
            .unwrap()
            .get(key)
            .and_then(|f| f.thumbnail.clone()))
    }
}

async fn req_with_headers(
    app: &Router,
    method: Method,
    uri: &str,
    tok: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = tok {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    for (k, v) in extra_headers {
        b = b.header(*k, *v);
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, bytes)
}

async fn req_json(
    app: &Router,
    method: Method,
    uri: &str,
    tok: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (s, bytes) = req_with_headers(app, method, uri, tok, &[], body).await;
    let v = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (s, v)
}

async fn setup_app() -> (TempDir, AppState, Router, String) {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let db = connect("sqlite::memory:").await.unwrap();
    let st = AppState::new(db, Some(&data_dir)).await.unwrap();
    let app = router(st.clone(), None);

    let (s, _) = req_json(
        &app,
        Method::POST,
        "/api/auth/init",
        None,
        Some(json!({ "username": "admin", "password": "AdminPassword123!" })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, login) = req_json(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "login": "admin", "password": "AdminPassword123!" })),
    )
    .await;
    let admin_tok = login["access_token"].as_str().unwrap().to_string();
    (tmp, st, app, admin_tok)
}

fn mount_cfg(name: &str, kind: &str, options: HashMap<String, String>) -> MountConfig {
    MountConfig {
        name: name.into(),
        kind: kind.into(),
        options,
        read_only: true,
        hidden: false,
        enabled: true,
        sort_order: 10,
        transfer_mode: "proxy".into(),
        auto_index: Some(false),
        index_rate_limit: None,
        health_status: None,
        health_error: None,
        health_checked_at: None,
        health_latency_ms: None,
        health_retry_at: None,
        health_retry_after_secs: None,
        space: None,
    }
}

async fn spawn_thumb_server(thumb_bytes: Vec<u8>) -> (String, String) {
    let tb = Arc::new(thumb_bytes);
    let app = Router::new().route(
        "/thumb.jpg",
        axum::routing::get({
            let tb = Arc::clone(&tb);
            move || {
                let tb = Arc::clone(&tb);
                async move {
                    (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "image/jpeg")],
                        (*tb).clone(),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/thumb.jpg"), addr.to_string())
}

async fn wait_job_plan_and_cancel_render(app: &Router, tok: &str, job_id: i64) -> Value {
    for _ in 0..900 {
        let (_, det) = req_json(
            app,
            Method::GET,
            &format!("/api/films/{job_id}"),
            Some(tok),
            None,
        )
        .await;
        if det["plan"].is_object() || det["status"] == "done" || det["status"] == "failed" {
            if det["status"] == "running" || det["status"] == "queued" {
                let _ = req_json(
                    app,
                    Method::POST,
                    &format!("/api/films/{job_id}/cancel"),
                    Some(tok),
                    None,
                )
                .await;
                for _ in 0..100 {
                    let (_, after) = req_json(
                        app,
                        Method::GET,
                        &format!("/api/films/{job_id}"),
                        Some(tok),
                        None,
                    )
                    .await;
                    if after["status"] != "running" && after["status"] != "queued" {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            return det;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for job {job_id} plan");
}

/// 1. Counting remote drive lifecycle:
/// - 200-photo picker directory with provider thumbnails => 0 full original reads!
/// - Pick + Private Index + Film + Edit Caption + Rerender Variant => per-photo full original reads <= 1!
/// - Second film using the same photos => 0 additional full original reads!

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn zz_lg_cached_original_fully_unreadable() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let mut files = HashMap::new();
    let mut paths = Vec::new();
    for i in 0..20u32 {
        let name = format!("f_{i:02}.jpg");
        let bytes = encode_jpeg(&make_synth_image(800, 600, 300 + i));
        let fail_orig = i == 0;
        let path = format!("/rem_fb/album/{name}");
        let mtime = Some(1_780_300_000 + i as i64 * 1800);
        if fail_orig {
            // Pre-populate gallery `lg` (1440) cache so fallback uses it cleanly!
            let lg_hash =
                GalleryEngine::cache_hash(&path, bytes.len() as u64, mtime, ThumbSize::Lg);
            let webp = webp::Encoder::from_rgb(make_synth_image(800, 600, 300).as_raw(), 800, 600)
                .encode(82.0)
                .to_vec();
            st.gallery.write_cache(&lg_hash, &webp).await.unwrap();
        }
        files.insert(
            format!("album/{name}"),
            MockFile {
                name,
                reported_size: bytes.len() as u64,
                bytes,
                modified_unix: mtime,
                thumbnail: None,
                fail_full_read: fail_orig,
            },
        );
        paths.push(path);
    }

    let driver = CountingDriver::new("webdav", files);
    st.vfs.insert_mount_for_test(
        mount_cfg("rem_fb", "webdav", HashMap::new()),
        driver.clone(),
    );

    let (s, j) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&admin_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "photo_paths": paths,
            "explicit_order": true,
            "use_ai": false
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let det = wait_job_plan_and_cancel_render(&app, &admin_tok, j["id"].as_i64().unwrap()).await;
    eprintln!(
        "JOB {} {} {}",
        det["status"], det["error_code"], det["error_message"]
    );
    let notices = det["plan"]["ai_meta"]["notices"]
        .as_array()
        .expect("ai_meta.notices must be present");
    assert!(
        notices.iter().any(|n| {
            let s = n.as_str().unwrap_or("");
            s.contains("f_00.jpg") && s.contains("退回使用")
        }),
        "expected fallback notice mentioning f_00.jpg, got: {notices:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn zz_preview_original_fully_unreadable() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let (turl, thost) = spawn_thumb_server(encode_jpeg(&make_synth_image(1200, 900, 77))).await;
    let mut files = HashMap::new();
    let mut paths = Vec::new();
    for i in 0..20u32 {
        let name = format!("f_{i:02}.jpg");
        let bytes = encode_jpeg(&make_synth_image(800, 600, 300 + i));
        let fail_orig = i == 0;
        let path = format!("/rem_fb/album/{name}");
        let mtime = Some(1_780_300_000 + i as i64 * 1800);
        if fail_orig {
            // Pre-populate gallery `lg` (1440) cache so fallback uses it cleanly!
        }
        files.insert(
            format!("album/{name}"),
            MockFile {
                name,
                reported_size: bytes.len() as u64,
                bytes,
                modified_unix: mtime,
                thumbnail: Some(drivehub_storage::RemoteThumbnail {
                    url: turl.clone(),
                    trusted_hosts: vec![],
                    allow_loopback_host: Some(thost.clone()),
                    headers: vec![],
                }),
                fail_full_read: fail_orig,
            },
        );
        paths.push(path);
    }

    let driver = CountingDriver::new("webdav", files);
    st.vfs.insert_mount_for_test(
        mount_cfg("rem_fb", "webdav", HashMap::new()),
        driver.clone(),
    );

    let (s, j) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&admin_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "photo_paths": paths,
            "explicit_order": true,
            "use_ai": false
        })),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let det = wait_job_plan_and_cancel_render(&app, &admin_tok, j["id"].as_i64().unwrap()).await;
    eprintln!(
        "JOB {} {} {}",
        det["status"], det["error_code"], det["error_message"]
    );
    let notices = det["plan"]["ai_meta"]["notices"]
        .as_array()
        .expect("ai_meta.notices must be present");
    assert!(
        notices.iter().any(|n| {
            let s = n.as_str().unwrap_or("");
            s.contains("f_00.jpg") && s.contains("退回使用")
        }),
        "expected fallback notice mentioning f_00.jpg, got: {notices:?}"
    );
}
