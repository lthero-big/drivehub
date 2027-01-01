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
        if let Some(f) = files.get(key) {
            drivehub_storage::mark_upstream_api_success();
            return Ok(drivehub_storage::Entry {
                path: key.to_string(),
                name: f.name.clone(),
                is_dir: false,
                size: f.reported_size,
                modified_unix: f.modified_unix,
            });
        }
        let dir_prefix = if key.is_empty() {
            String::new()
        } else {
            format!("{key}/")
        };
        if key.is_empty() || files.keys().any(|k| k.starts_with(&dir_prefix)) {
            drivehub_storage::mark_upstream_api_success();
            let name = key.rsplit('/').next().unwrap_or(key).to_string();
            return Ok(drivehub_storage::Entry {
                path: key.to_string(),
                name,
                is_dir: true,
                size: 0,
                modified_unix: None,
            });
        }
        Err(drivehub_storage::StorageError::NotFound(key.to_string()))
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

        if range.is_none() && f.fail_full_read {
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
#[tokio::test]
async fn remote_lifecycle_at_most_one_full_read_and_200_picker_zero_full_reads() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let thumb_jpg = encode_jpeg(&make_synth_image(240, 180, 11));
    let (thumb_url, loopback_host) = spawn_thumb_server(thumb_jpg).await;

    let remote_thumb = drivehub_storage::RemoteThumbnail {
        url: thumb_url,
        trusted_hosts: vec![],
        allow_loopback_host: Some(loopback_host),
        headers: vec![],
    };

    let mut files = HashMap::new();
    // 200-photo directory for picker test
    for i in 0..200u32 {
        let name = format!("p_{i:03}.jpg");
        let bytes = encode_jpeg(&make_synth_image(800, 600, i + 1));
        files.insert(
            format!("picker200/{name}"),
            MockFile {
                name,
                reported_size: bytes.len() as u64,
                bytes,
                modified_unix: Some(1_780_000_000 + i as i64 * 60),
                thumbnail: Some(remote_thumb.clone()),
                fail_full_read: false,
            },
        );
    }

    // 24 landscape photos for full lifecycle test: first 2 are 3000x2250 (verifying downscale
    // to 2560x1920 working image!) and remaining 22 are 800x600 so debug CI stays fast.
    let mut trip_paths = Vec::new();
    for i in 0..24u32 {
        let name = format!("trip_{i:02}.jpg");
        let (w, h) = if i < 2 { (3000, 2250) } else { (800, 600) };
        let bytes = encode_jpeg(&make_synth_image(w, h, 500 + i));
        files.insert(
            format!("trip/{name}"),
            MockFile {
                name: name.clone(),
                reported_size: bytes.len() as u64,
                bytes,
                modified_unix: Some(1_780_272_000 + i as i64 * 1800),
                thumbnail: Some(remote_thumb.clone()),
                fail_full_read: false,
            },
        );
        trip_paths.push(format!("/rem_cnt/trip/{name}"));
    }

    let driver = CountingDriver::new("webdav", files);
    st.vfs.insert_mount_for_test(
        mount_cfg("rem_cnt", "webdav", HashMap::new()),
        driver.clone(),
    );

    // A. Open picker on 200-photo remote dir with thumbnails -> 0 full original reads!
    for i in 0..200u32 {
        let uri = format!("/api/films/thumb?path=%2Frem_cnt%2Fpicker200%2Fp_{i:03}.jpg");
        let (s, body) =
            req_with_headers(&app, Method::GET, &uri, Some(&admin_tok), &[], None).await;
        assert_eq!(s, StatusCode::OK, "thumb {i} failed");
        assert!(!body.is_empty());
    }
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        0,
        "200-photo remote picker with thumbnails must perform 0 full original reads"
    );

    // B. Full lifecycle on `/rem_cnt/trip`:
    // B1. Pick thumbs for all 24 photos -> 0 full reads
    for p in &trip_paths {
        let uri = format!(
            "/api/films/thumb?path={}",
            url::form_urlencoded::byte_serialize(p.as_bytes()).collect::<String>()
        );
        let (s, _) = req_with_headers(&app, Method::GET, &uri, Some(&admin_tok), &[], None).await;
        assert_eq!(s, StatusCode::OK);
    }
    assert_eq!(driver.full_reads.load(Ordering::SeqCst), 0);

    // B2. Private dir index -> 0 full reads (uses cached sm + 64 KiB EXIF peek)
    let (s_idx, _) = req_json(
        &app,
        Method::POST,
        "/api/films/months/index",
        Some(&admin_tok),
        Some(json!({ "path": "/rem_cnt/trip" })),
    )
    .await;
    assert_eq!(s_idx, StatusCode::OK);
    for _ in 0..100 {
        let (_, m) = req_json(
            &app,
            Method::GET,
            "/api/films/months?path=%2Frem_cnt%2Ftrip",
            Some(&admin_tok),
            None,
        )
        .await;
        if !m["index_status"]["running"].as_bool().unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        0,
        "private index on remote dir with thumbs must perform 0 full original reads"
    );

    // B3. First film (`daily_film`, 16 selected photos) -> wait for plan & work image load
    let (s_c1, j1) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&admin_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "photo_paths": trip_paths,
            "explicit_order": true,
            "use_ai": false
        })),
    )
    .await;
    assert_eq!(s_c1, StatusCode::CREATED, "film 1 failed: {j1}");
    let id1 = j1["id"].as_i64().unwrap();
    let d1 = wait_job_plan_and_cancel_render(&app, &admin_tok, id1).await;
    let selected1: Vec<String> = d1["plan"]["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["path"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(selected1.len(), 16);
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        16,
        "first film should read only the 16 selected originals once"
    );
    assert!(driver.max_per_path_full_reads() <= 1);

    // Verify work image dimensions on disk (3000x2250 -> 2560x1920, <= WORK_IMAGE_MAX_EDGE)
    let sample_path = &selected1[0];
    let sample_rel = sample_path.strip_prefix("/rem_cnt/").unwrap();
    let sample_file = driver
        .files
        .lock()
        .unwrap()
        .get(sample_rel)
        .cloned()
        .unwrap();
    let wh = FilmWorkCache::work_hash(
        sample_path,
        sample_file.reported_size,
        sample_file.modified_unix,
    );
    let wbytes = st
        .films
        .work_cache()
        .read_cached_work(&wh)
        .await
        .expect("work image must be cached");
    let wimg = image::load_from_memory(&wbytes).unwrap();
    assert_eq!(wimg.dimensions(), (WORK_IMAGE_MAX_EDGE, 1920));

    // Mark job 1 done in DB so rerender API accepts it cleanly without waiting for full MP4 encode.
    sqlx::query("UPDATE film_jobs SET status='done', stage='done' WHERE id=?")
        .bind(id1)
        .execute(&st.db)
        .await
        .unwrap();

    // B4. Edit caption rerender -> 0 additional full reads!
    let first_cap_id = d1["plan"]["captions"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let reads_before_edit = driver.full_reads.load(Ordering::SeqCst);
    let (s_edit, j_edit) = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id1}/rerender"),
        Some(&admin_tok),
        Some(json!({
            "mode": "patch",
            "captions": { first_cap_id: { "text": "换个新标题" } }
        })),
    )
    .await;
    assert_eq!(
        s_edit,
        StatusCode::CREATED,
        "caption rerender failed: {j_edit}"
    );
    let _ = wait_job_plan_and_cancel_render(&app, &admin_tok, j_edit["id"].as_i64().unwrap()).await;
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        reads_before_edit,
        "caption edit rerender must perform 0 additional full original reads"
    );

    // B5. Copy-only variant rerender -> 0 additional full reads!
    let (s_var, j_var) = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id1}/rerender"),
        Some(&admin_tok),
        Some(json!({ "mode": "copy_only", "use_ai": false })),
    )
    .await;
    assert_eq!(
        s_var,
        StatusCode::CREATED,
        "variant rerender failed: {j_var}"
    );
    let _ = wait_job_plan_and_cancel_render(&app, &admin_tok, j_var["id"].as_i64().unwrap()).await;
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        reads_before_edit,
        "copy_only variant rerender must perform 0 additional full original reads"
    );

    // B6. Second brand-new film using the exact same selected photos (plus 4 from the same pool
    //     with explicit_order=true so the exact 16 cached photos are selected) -> 0 additional full reads!
    let mut second_pool = selected1.clone();
    for p in &trip_paths {
        if !second_pool.contains(p) {
            second_pool.push(p.clone());
        }
        if second_pool.len() >= 20 {
            break;
        }
    }
    let (s_c2, j2) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&admin_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "photo_paths": second_pool,
            "explicit_order": true,
            "use_ai": false
        })),
    )
    .await;
    assert_eq!(s_c2, StatusCode::CREATED);
    let _ = wait_job_plan_and_cancel_render(&app, &admin_tok, j2["id"].as_i64().unwrap()).await;
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        reads_before_edit,
        "second film using the same photos must perform 0 additional full original reads"
    );
    assert!(
        driver.max_per_path_full_reads() <= 1,
        "no photo may ever be full-read more than once"
    );
}

/// 2. 8 concurrent requests for the exact same photo -> only 1 original read!
#[tokio::test]
async fn eight_concurrent_requests_single_original_read() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let img = encode_jpeg(&make_synth_image(1200, 900, 42));
    let mut files = HashMap::new();
    files.insert(
        "solo.jpg".to_string(),
        MockFile {
            name: "solo.jpg".into(),
            reported_size: img.len() as u64,
            bytes: img,
            modified_unix: Some(1_780_100_000),
            thumbnail: None, // no remote thumb -> must read original
            fail_full_read: false,
        },
    );
    let driver = CountingDriver::new("webdav", files);
    *driver.read_delay.lock().unwrap() = Some(Duration::from_millis(80));
    st.vfs
        .insert_mount_for_test(mount_cfg("rem8", "webdav", HashMap::new()), driver.clone());

    let mut handles = Vec::new();
    for _ in 0..8 {
        let app_c = app.clone();
        let tok_c = admin_tok.clone();
        handles.push(tokio::spawn(async move {
            req_with_headers(
                &app_c,
                Method::GET,
                "/api/films/thumb?path=%2Frem8%2Fsolo.jpg",
                Some(&tok_c),
                &[],
                None,
            )
            .await
        }));
    }
    for h in handles {
        let (s, body) = h.await.unwrap();
        assert_eq!(s, StatusCode::OK);
        assert!(!body.is_empty());
    }
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        1,
        "8 concurrent requests for the same photo must read original exactly ONCE"
    );
}

/// 3. 115 rate-limit protection across thumb, index, and recovery after cooldown:
/// - Cached thumb stays usable during cooldown
/// - Triggering rate limit stops all subsequent upstream reads immediately with 429
/// - Directory index stops immediately on rate limit and records `rate_limited: true`
/// - After cooldown expires, reads resume normally
#[tokio::test]
async fn p115_rate_limit_stops_reads_keeps_cached_thumbs_and_recovers() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let mut files = HashMap::new();
    for i in 0..6u32 {
        let name = format!("p{i}.jpg");
        let bytes = encode_jpeg(&make_synth_image(640, 480, 100 + i));
        files.insert(
            format!("dir/{name}"),
            MockFile {
                name,
                reported_size: bytes.len() as u64,
                bytes,
                modified_unix: Some(1_780_200_000 + i as i64 * 10),
                thumbnail: None,
                fail_full_read: false,
            },
        );
    }
    let driver = CountingDriver::new("p115", files);
    let mut opts = HashMap::new();
    opts.insert("cooldown_base_ms".into(), "200".into());
    opts.insert("cooldown_max_ms".into(), "400".into());
    opts.insert("cover_interval_ms".into(), "1".into());
    st.vfs
        .insert_mount_for_test(mount_cfg("p115_rl", "p115", opts), driver.clone());

    // Pre-cache p0.jpg so it has both work image and 480 thumb on disk.
    let (s0, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Fp115_rl%2Fdir%2Fp0.jpg",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s0, StatusCode::OK);
    assert_eq!(driver.full_reads.load(Ordering::SeqCst), 1);

    // Trigger rate limit on upstream.
    driver.rate_limit_all.store(true, Ordering::SeqCst);
    let (s1, body1) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Fp115_rl%2Fdir%2Fp1.jpg",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(
        s1,
        StatusCode::TOO_MANY_REQUESTS,
        "expected 429, got {s1}: {}",
        String::from_utf8_lossy(&body1)
    );
    let reads_after_first_429 = driver.total_reads();

    // During cooldown: p2 MUST fail fast with 429 and 0 new upstream reads!
    let (s2, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Fp115_rl%2Fdir%2Fp2.jpg",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s2, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        driver.total_reads(),
        reads_after_first_429,
        "cooldown must prevent any further upstream reads"
    );

    // During cooldown: already-cached p0 MUST still return 200 OK!
    let (s0_cached, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Fp115_rl%2Fdir%2Fp0.jpg",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s0_cached, StatusCode::OK);

    // During cooldown: starting dir index fails fast with 429 and 0 new reads!
    let (s_idx, _) = req_json(
        &app,
        Method::POST,
        "/api/films/months/index",
        Some(&admin_tok),
        Some(json!({ "path": "/p115_rl/dir" })),
    )
    .await;
    assert_eq!(s_idx, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(driver.total_reads(), reads_after_first_429);

    // Wait for cooldown to expire (200ms) and clear rate limit -> p2 succeeds!
    tokio::time::sleep(Duration::from_millis(260)).await;
    driver.rate_limit_all.store(false, Ordering::SeqCst);
    // Clear mount cooldown recovery state via a successful stat/read probe:
    let (s2_ok, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Fp115_rl%2Fdir%2Fp2.jpg",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(
        s2_ok,
        StatusCode::OK,
        "thumb should succeed after cooldown expires"
    );

    // Test mid-index rate limit stop: allow 1 read then rate-limit -> index halts immediately!
    let before_idx_reads = driver.total_reads();
    *driver.rate_limit_after_reads.lock().unwrap() = Some(before_idx_reads + 1);
    let (s_idx2, _) = req_json(
        &app,
        Method::POST,
        "/api/films/months/index",
        Some(&admin_tok),
        Some(json!({ "path": "/p115_rl/dir" })),
    )
    .await;
    assert_eq!(s_idx2, StatusCode::OK);
    let mut final_idx = Value::Null;
    for _ in 0..100 {
        let (_, m) = req_json(
            &app,
            Method::GET,
            "/api/films/months?path=%2Fp115_rl%2Fdir",
            Some(&admin_tok),
            None,
        )
        .await;
        if !m["index_status"]["running"].as_bool().unwrap_or(false) {
            final_idx = m["index_status"].clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        final_idx["rate_limited"], true,
        "expected rate_limited status: {final_idx}"
    );
    assert!(
        driver.total_reads() <= before_idx_reads + 2,
        "dir index must halt immediately on first rate-limit without reading remaining photos"
    );
}

/// 4. Source replacement invalidation + EXIF orientation & no upscaling + ACL/password revocation:
#[tokio::test]
async fn source_replacement_orientation_no_upscale_and_acl_password_revocation() {
    let (tmp, st, app, admin_tok) = setup_app().await;
    let m_dir = tmp.path().join("local_m");
    std::fs::create_dir_all(m_dir.join("secret")).unwrap();

    let (ms, _) = req_json(
        &app,
        Method::POST,
        "/api/mounts",
        Some(&admin_tok),
        Some(json!({
            "name": "loc",
            "kind": "fs",
            "options": { "root": m_dir.to_string_lossy() }
        })),
    )
    .await;
    assert!(ms.is_success());

    // Create regular user alice with READ+DOWNLOAD on `loc`
    let (su, ua) = req_json(
        &app,
        Method::POST,
        "/api/admin/users",
        Some(&admin_tok),
        Some(json!({
            "username": "alice",
            "password": "AlicePassword123!",
            "role": "user",
            "visible_mounts": ["loc"]
        })),
    )
    .await;
    assert!(su.is_success(), "create alice failed: {ua}");
    let alice_id = ua["id"].as_i64().unwrap();
    let (sr, _) = req_json(
        &app,
        Method::POST,
        "/api/acl/rules",
        Some(&admin_tok),
        Some(json!({
            "subject": "user",
            "subject_id": alice_id,
            "path": "loc",
            "allow": ["read", "download"],
            "deny": []
        })),
    )
    .await;
    assert!(sr.is_success());
    let (_, login_alice) = req_json(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "login": "alice", "password": "AlicePassword123!" })),
    )
    .await;
    let alice_tok = login_alice["access_token"].as_str().unwrap().to_string();

    // A. Small image (600x400) with EXIF Orientation 6 (90° CW -> 400x600 upright, never upscaled!)
    let small_path = m_dir.join("small_rot.jpg");
    std::fs::write(
        &small_path,
        encode_jpeg_with_exif_orientation(&make_synth_image(600, 400, 7), 6),
    )
    .unwrap();
    let (s_sm, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Floc%2Fsmall_rot.jpg",
        Some(&alice_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s_sm, StatusCode::OK);
    let m_small = std::fs::metadata(&small_path).unwrap();
    let mtime_small = m_small
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let wh_small = FilmWorkCache::work_hash("/loc/small_rot.jpg", m_small.len(), Some(mtime_small));
    assert!(
        !st.films.work_cache().has_cached_work(&wh_small).await,
        "local fs /api/films/thumb must generate only 480px sm thumb, NOT 2560px work image"
    );
    // Explicitly generating the working image (as film Phase 2 does for selected photos) must
    // apply EXIF orientation=6 and never upscale smaller originals:
    let (loc_mount, loc_rel) = st.vfs.resolve_in("loc/small_rot.jpg", false).unwrap();
    let loc_entry = loc_mount.driver.stat(&loc_rel).await.unwrap();
    let bundle = st
        .films
        .work_cache()
        .ensure_work_from_original(
            &st,
            "/loc/small_rot.jpg",
            loc_mount,
            &loc_rel,
            &loc_entry,
            st.films.config().max_photo_bytes,
        )
        .await
        .expect("work image must be generated for selected photo");
    let w_small_img = image::load_from_memory(&bundle.work_bytes).unwrap();
    assert_eq!(
        w_small_img.dimensions(),
        (400, 600),
        "EXIF orientation=6 must be upright and small image must never be upscaled"
    );

    // B. Source replacement: solid red -> replaced with larger solid blue
    let repl_path = m_dir.join("replace_me.jpg");
    let red_img = RgbImage::from_pixel(400, 300, Rgb([230, 20, 20]));
    std::fs::write(&repl_path, encode_jpeg(&red_img)).unwrap();
    let (s_r1, b_r1) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Floc%2Freplace_me.jpg",
        Some(&alice_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s_r1, StatusCode::OK);
    let px1 = image::load_from_memory(&b_r1).unwrap().to_rgb8();
    assert!(px1.get_pixel(50, 50)[0] > 180 && px1.get_pixel(50, 50)[2] < 80);

    // Replace with larger blue image (different size -> new cache key!)
    let blue_img = RgbImage::from_pixel(900, 600, Rgb([20, 40, 230]));
    std::fs::write(&repl_path, encode_jpeg(&blue_img)).unwrap();
    let (s_r2, b_r2) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Floc%2Freplace_me.jpg",
        Some(&alice_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s_r2, StatusCode::OK);
    let px2 = image::load_from_memory(&b_r2).unwrap().to_rgb8();
    assert!(
        px2.get_pixel(50, 50)[2] > 180 && px2.get_pixel(50, 50)[0] < 80,
        "replaced source file must bypass old cache and serve new blue image"
    );

    // C. Directory password gate blocks cached thumb without password, allows with password
    let secret_photo = m_dir.join("secret/p.jpg");
    std::fs::write(&secret_photo, encode_jpeg(&make_synth_image(500, 400, 9))).unwrap();
    // Warm cache before setting gate
    let (s_pre, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Floc%2Fsecret%2Fp.jpg",
        Some(&alice_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s_pre, StatusCode::OK);
    // Add directory password gate on `loc/secret`
    let (sg, sg_body) = req_json(
        &app,
        Method::PUT,
        "/api/acl/gates",
        Some(&admin_tok),
        Some(json!({
            "path": "loc/secret",
            "modes": ["password"],
            "password": "MyDirPassword1!"
        })),
    )
    .await;
    assert!(sg.is_success(), "put gate failed: {sg} {sg_body}");
    // Without password -> MUST be 403 even with warm disk cache!
    let (s_nopw, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Floc%2Fsecret%2Fp.jpg",
        Some(&alice_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s_nopw, StatusCode::FORBIDDEN);
    // With correct password header -> 200 OK!
    let (s_okpw, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Floc%2Fsecret%2Fp.jpg",
        Some(&alice_tok),
        &[("x-drivehub-path-password", "MyDirPassword1!")],
        None,
    )
    .await;
    assert_eq!(s_okpw, StatusCode::OK);

    // D. Revoking READ|DOWNLOAD permission (explicit ACL deny) rejects BOTH cached thumb and film creation!
    let (s_deny, deny_body) = req_json(
        &app,
        Method::POST,
        "/api/acl/rules",
        Some(&admin_tok),
        Some(json!({
            "subject": "user",
            "subject_id": alice_id,
            "path": "loc",
            "allow": [],
            "deny": ["read", "download"]
        })),
    )
    .await;
    assert!(
        s_deny.is_success(),
        "deny rule failed: {s_deny} {deny_body}"
    );
    let (s_rev_thumb, _) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=%2Floc%2Freplace_me.jpg",
        Some(&alice_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(
        s_rev_thumb,
        StatusCode::FORBIDDEN,
        "revoked permission must reject cached thumb"
    );
    let (s_rev_film, _) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&alice_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "photo_paths": ["/loc/replace_me.jpg"],
            "use_ai": false
        })),
    )
    .await;
    assert_eq!(
        s_rev_film,
        StatusCode::FORBIDDEN,
        "revoked permission must reject film creation"
    );
}

/// 5. Work cache LRU eviction protects pinned active-render images:
#[tokio::test]
async fn work_cache_lru_eviction_protects_pinned_images() {
    let tmp = TempDir::new().unwrap();
    let sem = Arc::new(tokio::sync::Semaphore::new(1));
    // Budget fits ~2.5 entries (each entry ~100 KiB)
    let cache = FilmWorkCache::new(tmp.path().join("work"), 250_000, sem);

    let payload = vec![0xABu8; 100_000];
    let h_a = FilmWorkCache::work_hash("/m/a.jpg", 1, Some(1));
    let h_b = FilmWorkCache::work_hash("/m/b.jpg", 1, Some(2));
    let h_c = FilmWorkCache::work_hash("/m/c.jpg", 1, Some(3));
    let h_d = FilmWorkCache::work_hash("/m/d.jpg", 1, Some(4));

    // Pin A (oldest) to simulate an active render job needing A.
    let pin_a = cache.pin(&h_a);
    cache.write_work_image(&h_a, &payload, None).await.unwrap();
    cache.write_work_image(&h_b, &payload, None).await.unwrap();
    // Touch C last so B is the oldest unpinned entry.
    cache.write_work_image(&h_c, &payload, None).await.unwrap();
    // Writing D pushes total to 400 KiB > 250 KiB -> must evict B (and/or C), NEVER pinned A!
    cache.write_work_image(&h_d, &payload, None).await.unwrap();

    assert!(
        cache.has_cached_work(&h_a).await,
        "pinned working image A must NEVER be evicted while active render holds pin"
    );
    assert!(
        !cache.has_cached_work(&h_b).await,
        "oldest unpinned entry B must be evicted by LRU"
    );
    assert!(
        cache.has_cached_work(&h_d).await,
        "newly written entry D must remain"
    );

    // Release pin on A and write another file -> now unpinned A can be evicted!
    drop(pin_a);
    let h_e = FilmWorkCache::work_hash("/m/e.jpg", 1, Some(5));
    let h_f = FilmWorkCache::work_hash("/m/f.jpg", 1, Some(6));
    cache.write_work_image(&h_e, &payload, None).await.unwrap();
    cache.write_work_image(&h_f, &payload, None).await.unwrap();
    assert!(
        !cache.has_cached_work(&h_a).await,
        "unpinned oldest entry A should be evicted once render pin is dropped"
    );
}

/// 6. Fallback to 1440 / remote preview when original cannot be fetched records a clear task notice:
#[tokio::test]
async fn fallback_to_preview_when_original_unavailable_records_notice() {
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

/// 7. Issue 3.3: AI `copy_only` rewrite leaving some sentences unchanged reports which ones failed!
#[tokio::test]
async fn copy_only_ai_reports_unchanged_sentences_in_notices() {
    let (tmp, st, app, admin_tok) = setup_app().await;
    let m_dir = tmp.path().join("photos");
    std::fs::create_dir_all(&m_dir).unwrap();
    let mut paths = Vec::new();
    for i in 0..20u32 {
        let p = m_dir.join(format!("p_{i:02}.jpg"));
        std::fs::write(&p, encode_jpeg(&make_synth_image(640, 480, 20 + i))).unwrap();
        paths.push(format!("/loc_ai/p_{i:02}.jpg"));
    }
    let (ms, _) = req_json(
        &app,
        Method::POST,
        "/api/mounts",
        Some(&admin_tok),
        Some(json!({
            "name": "loc_ai",
            "kind": "fs",
            "options": { "root": m_dir.to_string_lossy() }
        })),
    )
    .await;
    assert!(ms.is_success());

    // Create baseline film (rule mode) to materialize real plan & captions without waiting for full MP4 encode
    let (s1, j1) = req_json(
        &app,
        Method::POST,
        "/api/films",
        Some(&admin_tok),
        Some(json!({
            "template_id": TEMPLATE_DAILY_FILM,
            "photo_paths": paths,
            "use_ai": false
        })),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED);
    let id1 = j1["id"].as_i64().unwrap();
    let d1 = wait_job_plan_and_cancel_render(&app, &admin_tok, id1).await;
    sqlx::query("UPDATE film_jobs SET status='done', stage='done' WHERE id=?")
        .bind(id1)
        .execute(&st.db)
        .await
        .unwrap();
    let caps = d1["plan"]["captions"].as_array().unwrap();
    let first_id = caps[0]["id"].as_str().unwrap().to_string();
    let first_old_text = caps[0]["text"].as_str().unwrap().to_string();

    // Build mock AI JSON response that stubbornly repeats `first_id`'s old text on BOTH attempts
    // while giving fresh texts for all other non-date slots!
    let mut mock_copy_obj = serde_json::Map::new();
    for (idx, c) in caps.iter().enumerate() {
        let cid = c["id"].as_str().unwrap();
        if cid == "date" {
            continue;
        }
        let txt = if cid == first_id {
            first_old_text.clone() // stubbornly identical!
        } else {
            format!("全新句{idx}")
        };
        mock_copy_obj.insert(
            cid.to_string(),
            json!({ "t": txt, "style": "serif", "color": "white", "deco": "none" }),
        );
    }
    let mock_content = serde_json::to_string(&Value::Object(mock_copy_obj)).unwrap();

    // Start mock Gemini-compatible AI server
    let ai_app = Router::new().route(
        "/v1beta/models/{model_action}",
        post(move || {
            let content = mock_content.clone();
            async move {
                Json(json!({
                    "candidates": [{
                        "finishReason": "STOP",
                        "content": { "parts": [{ "text": content }] }
                    }],
                    "usageMetadata": { "promptTokenCount": 50, "candidatesTokenCount": 40 }
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, ai_app).await;
    });

    // Configure film AI to point at the local mock Gemini server
    let (s_cfg, cfg_resp) = req_json(
        &app,
        Method::PUT,
        "/api/admin/ai/settings",
        Some(&admin_tok),
        Some(json!({
            "vision_provider": "gemini",
            "gemini_base_url": format!("http://{addr}"),
            "gemini_api_key": "test-key",
            "vision_model": "gemini-4-helium",
            "film": {
                "provider": "gemini",
                "model": "gemini-4-helium",
                "director_thinking_level": "low",
                "vision_thinking_level": "low",
                "copy_thinking_level": "low"
            }
        })),
    )
    .await;
    assert!(
        s_cfg.is_success(),
        "configure AI failed: {s_cfg} {cfg_resp}"
    );

    // Run `copy_only` with `use_ai: true`
    let (s2, j2) = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id1}/rerender"),
        Some(&admin_tok),
        Some(json!({ "mode": "copy_only", "use_ai": true })),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED);
    let d2 = wait_job_plan_and_cancel_render(&app, &admin_tok, j2["id"].as_i64().unwrap()).await;
    let notices = d2["plan"]["ai_meta"]["notices"]
        .as_array()
        .expect("ai_meta.notices must exist");
    assert!(
        notices.iter().any(|n| {
            let s = n.as_str().unwrap_or("");
            s.contains("未能换成功") && s.contains("第 1 句")
        }),
        "expected notice naming unchanged sentence 1, got: {notices:?}"
    );
}

/// 8. Sub-480px remote provider thumbnail must stay usable in film picker WITHOUT polluting the
///    shared public gallery 480px cache: public gallery still builds a crisp 480px thumb.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn small_remote_preview_does_not_pollute_public_gallery_cache() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    // Provider returns a tiny 100x75 preview, while the original photo is 1200x900!
    let (thumb_url, thumb_host) =
        spawn_thumb_server(encode_jpeg(&make_synth_image(100, 75, 42))).await;
    let orig_bytes = encode_jpeg(&make_synth_image(1200, 900, 99));
    let mtime = Some(1_780_400_000);
    let mut files = HashMap::new();
    files.insert(
        "album/tiny_prev.jpg".to_string(),
        MockFile {
            name: "tiny_prev.jpg".to_string(),
            reported_size: orig_bytes.len() as u64,
            bytes: orig_bytes,
            modified_unix: mtime,
            thumbnail: Some(drivehub_storage::RemoteThumbnail {
                url: thumb_url,
                trusted_hosts: vec![],
                allow_loopback_host: Some(thumb_host),
                headers: vec![],
            }),
            fail_full_read: false,
        },
    );
    let driver = CountingDriver::new("webdav", files);
    st.vfs.insert_mount_for_test(
        mount_cfg("rem_tiny", "webdav", HashMap::new()),
        driver.clone(),
    );

    // 1. Film picker fetches `/api/films/thumb` -> succeeds using the 100px provider preview
    //    with 0 original reads!
    let (s_picker, picker_bytes) = req_with_headers(
        &app,
        Method::GET,
        "/api/films/thumb?path=/rem_tiny/album/tiny_prev.jpg",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(s_picker, StatusCode::OK);
    let picker_img = image::load_from_memory(&picker_bytes).unwrap();
    assert_eq!(picker_img.dimensions(), (100, 75));
    assert_eq!(
        driver.full_reads.load(Ordering::SeqCst),
        0,
        "picker must not download original when provider preview exists"
    );

    // Shared gallery `sm` cache MUST NOT have been polluted by the 100px preview!
    let sm_hash = GalleryEngine::cache_hash(
        "/rem_tiny/album/tiny_prev.jpg",
        driver
            .files
            .lock()
            .unwrap()
            .get("album/tiny_prev.jpg")
            .unwrap()
            .reported_size,
        mtime,
        ThumbSize::Sm,
    );
    assert!(
        !st.gallery.has_cached(&sm_hash).await,
        "100px remote preview must NOT be written into shared public gallery 480px cache"
    );

    // 2. Create a public gallery over `/rem_tiny/album` and fetch its `sm` thumbnail ->
    //    must generate from the 1200x900 original and return a crisp 480px long-edge WebP!
    let (sg, gal) = req_json(
        &app,
        Method::POST,
        "/api/galleries",
        Some(&admin_tok),
        Some(json!({
            "title": "Public Tiny Preview Guard",
            "root_path": "/rem_tiny/album",
            "slug": "tiny-preview-guard",
            "public_access": "public"
        })),
    )
    .await;
    assert!(sg.is_success(), "create gallery failed: {sg} {gal}");
    let (s_gal_thumb, gal_bytes) = req_with_headers(
        &app,
        Method::GET,
        "/api/g/tiny-preview-guard/thumb/tiny_prev.jpg?size=sm",
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(s_gal_thumb, StatusCode::OK);
    let gal_img = image::load_from_memory(&gal_bytes).unwrap();
    let (gw, gh) = gal_img.dimensions();
    assert_eq!(
        gw.max(gh),
        480,
        "public gallery sm thumb must be crisp 480px long edge, got {gw}x{gh}"
    );
}

/// 9. Rerendering after manually editing an unchanged caption and/or recovering an original photo
///    clears the resolved notices while preserving still-valid notices.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rerender_clears_resolved_caption_and_fallback_notices_and_keeps_active() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let mut files = HashMap::new();
    let mut paths = Vec::new();
    for i in 0..20u32 {
        let name = format!("n_{i:02}.jpg");
        let bytes = encode_jpeg(&make_synth_image(800, 600, 700 + i));
        let path = format!("/rem_notice/album/{name}");
        let mtime = Some(1_780_500_000 + i as i64 * 1800);
        if i == 0 {
            let lg_hash =
                GalleryEngine::cache_hash(&path, bytes.len() as u64, mtime, ThumbSize::Lg);
            let webp = webp::Encoder::from_rgb(make_synth_image(800, 600, 700).as_raw(), 800, 600)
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
                fail_full_read: i == 0,
            },
        );
        paths.push(path);
    }

    let driver = CountingDriver::new("webdav", files);
    st.vfs.insert_mount_for_test(
        mount_cfg("rem_notice", "webdav", HashMap::new()),
        driver.clone(),
    );

    // 1. Create initial film where `n_00.jpg` falls back to 1440 cache.
    let (s1, j1) = req_json(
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
    assert_eq!(s1, StatusCode::CREATED);
    let id1 = j1["id"].as_i64().unwrap();
    let d1 = wait_job_plan_and_cancel_render(&app, &admin_tok, id1).await;
    let caps = d1["plan"]["captions"].as_array().unwrap();
    let cap1_id = caps[0]["id"].as_str().unwrap().to_string();
    let cap3_id = caps[2]["id"].as_str().unwrap().to_string();

    // Inject multi-sentence unchanged notice + an unrelated valid notice alongside the live
    // fallback notice into job 1's saved plan_json (simulating a finished job with all 3 notices).
    let (raw_plan,): (String,) = sqlx::query_as("SELECT plan_json FROM film_jobs WHERE id = ?")
        .bind(id1)
        .fetch_one(&st.db)
        .await
        .unwrap();
    let mut stored: Value = serde_json::from_str(&raw_plan).unwrap();
    let plan_obj = if stored.get("plan").is_some() {
        stored.get_mut("plan").unwrap()
    } else {
        &mut stored
    };
    let notices_arr = plan_obj
        .get_mut("ai_meta")
        .and_then(|m| m.get_mut("notices"))
        .and_then(Value::as_array_mut)
        .expect("notices array");
    assert!(
        notices_arr
            .iter()
            .any(|v| v.as_str().unwrap_or("").contains("n_00.jpg")
                && v.as_str().unwrap_or("").contains("退回使用")),
        "job 1 must initially record fallback notice for n_00.jpg"
    );
    notices_arr.push(json!(
        "AI 重写后以下文案仍与上一版相同，未能换成功：第 1 句（标题）、第 3 句（镜头字幕）（已保留原句，可在右侧手动修改）"
    ));
    notices_arr.push(json!("其他有效提示信息"));
    sqlx::query("UPDATE film_jobs SET plan_json = ? WHERE id = ?")
        .bind(serde_json::to_string(&stored).unwrap())
        .bind(id1)
        .execute(&st.db)
        .await
        .unwrap();

    // 2. Recover original for `n_00.jpg`, manually edit sentence 1 ONLY, and rerender!
    driver
        .files
        .lock()
        .unwrap()
        .get_mut("album/n_00.jpg")
        .unwrap()
        .fail_full_read = false;

    let (s2, j2) = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id1}/rerender"),
        Some(&admin_tok),
        Some(json!({
            "mode": "patch",
            "captions": {
                cap1_id.clone(): { "text": "手动改后的新标题" }
            }
        })),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED, "rerender 1 failed: {j2}");
    let id2 = j2["id"].as_i64().unwrap();
    // Wait until the worker actually finishes Phase 2 (`load_selected_photos`) and enters rendering
    // so live fallback notice recomputation is genuinely verified!
    let mut d2 = json!({});
    for _ in 0..600 {
        let (_, det) = req_json(
            &app,
            Method::GET,
            &format!("/api/films/{id2}"),
            Some(&admin_tok),
            None,
        )
        .await;
        if det["stage"] == "rendering" || det["status"] == "done" || det["status"] == "failed" {
            d2 = det;
            let _ = req_json(
                &app,
                Method::POST,
                &format!("/api/films/{id2}/cancel"),
                Some(&admin_tok),
                None,
            )
            .await;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_ne!(d2["status"], "failed", "rerender 1 must not fail: {d2}");
    let notices2: Vec<String> = d2["plan"]["ai_meta"]["notices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    assert!(
        !notices2.iter().any(|n| n.contains("退回使用")),
        "recovered original must clear stale fallback notice, got: {notices2:?}"
    );
    assert!(
        !notices2.iter().any(|n| n.contains("第 1 句")),
        "manually edited sentence 1 must be pruned from unchanged notice, got: {notices2:?}"
    );
    assert!(
        notices2
            .iter()
            .any(|n| n.contains("未能换成功") && n.contains("第 3 句")),
        "unedited sentence 3 must remain in unchanged notice, got: {notices2:?}"
    );
    assert!(
        notices2.iter().any(|n| n == "其他有效提示信息"),
        "unrelated valid notice must be preserved, got: {notices2:?}"
    );

    // 3. Now manually edit sentence 3 and rerender -> unchanged notice must disappear completely!
    let (s3, j3) = req_json(
        &app,
        Method::POST,
        &format!("/api/films/{id2}/rerender"),
        Some(&admin_tok),
        Some(json!({
            "mode": "patch",
            "captions": {
                cap3_id: { "text": "手动改后的第三句" }
            }
        })),
    )
    .await;
    assert_eq!(s3, StatusCode::CREATED, "rerender 2 failed: {j3}");
    let d3 = wait_job_plan_and_cancel_render(&app, &admin_tok, j3["id"].as_i64().unwrap()).await;
    let notices3: Vec<String> = d3["plan"]["ai_meta"]["notices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    assert!(
        !notices3.iter().any(|n| n.contains("未能换成功")),
        "all edited sentences must remove unchanged notice completely, got: {notices3:?}"
    );
    assert!(
        notices3.iter().any(|n| n == "其他有效提示信息"),
        "unrelated valid notice must still be preserved, got: {notices3:?}"
    );
}

/// 10. Closing picker window cancels queued 115 original reads (even with early-sm background
///     work-image encoding); if 1 caller disconnects while another still awaits the same photo,
///     the remaining caller gets the result with exactly 1 original read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn p115_picker_disconnect_cancels_queued_original_reads_and_keeps_active_waiter() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let mut files = HashMap::new();
    for i in 0..9u32 {
        let name = format!("q_{i:02}.jpg");
        let bytes = encode_jpeg(&make_synth_image(640, 480, 900 + i));
        files.insert(
            format!("album/{name}"),
            MockFile {
                name,
                reported_size: bytes.len() as u64,
                bytes,
                modified_unix: Some(1_780_600_000 + i as i64 * 60),
                thumbnail: None, // Force original read path (`ensure_remote_sm_with_bg_work`)!
                fail_full_read: false,
            },
        );
    }
    let driver = CountingDriver::new("p115", files);
    *driver.read_delay.lock().unwrap() = Some(Duration::from_millis(400));

    let mut opts = HashMap::new();
    opts.insert("cover_interval_ms".into(), "100".into());
    st.vfs
        .insert_mount_for_test(mount_cfg("p115_cancel", "p115", opts), driver.clone());

    // Part A: Launch 8 concurrent `/api/films/thumb` requests, disconnect ALL 8 after 250ms,
    // wait 3s -> at most 3 originals may be read (only those already started before abort!).
    let mut handles = Vec::new();
    for i in 0..8u32 {
        let app_c = app.clone();
        let tok_c = admin_tok.clone();
        handles.push(tokio::spawn(async move {
            let _ = req_with_headers(
                &app_c,
                Method::GET,
                &format!("/api/films/thumb?path=/p115_cancel/album/q_{i:02}.jpg"),
                Some(&tok_c),
                &[],
                None,
            )
            .await;
        }));
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    for h in handles {
        h.abort();
    }
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let reads_after_cancel = driver.full_reads.load(Ordering::SeqCst);
    assert!(
        reads_after_cancel <= 3,
        "closing picker must cancel queued 115 reads (expected <= 3 started, got {reads_after_cancel})"
    );

    // Part B: Two concurrent callers request the exact same uncached photo `q_08.jpg`;
    // Caller 1 disconnects while queued/reading, Caller 2 stays -> Caller 2 succeeds with 200 OK
    // and `q_08.jpg` is read EXACTLY ONCE!
    let app1 = app.clone();
    let tok1 = admin_tok.clone();
    let h1 = tokio::spawn(async move {
        req_with_headers(
            &app1,
            Method::GET,
            "/api/films/thumb?path=/p115_cancel/album/q_08.jpg",
            Some(&tok1),
            &[],
            None,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let app2 = app.clone();
    let tok2 = admin_tok.clone();
    let h2 = tokio::spawn(async move {
        req_with_headers(
            &app2,
            Method::GET,
            "/api/films/thumb?path=/p115_cancel/album/q_08.jpg",
            Some(&tok2),
            &[],
            None,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    h1.abort();

    let (status2, bytes2) = h2.await.unwrap();
    assert_eq!(status2, StatusCode::OK, "remaining waiter must succeed");
    assert!(image::load_from_memory(&bytes2).is_ok());
    let q08_reads = driver
        .per_path_full_reads
        .lock()
        .unwrap()
        .get("album/q_08.jpg")
        .copied()
        .unwrap_or(0);
    assert_eq!(
        q08_reads, 1,
        "photo q_08.jpg must be read exactly once when 1 waiter drops and 1 stays"
    );
}

/// 11. Exact area-weighted downscaler (`downscale_rgb_area`) must achieve PSNR within 1 dB of
///     `FilterType::Triangle` (measured against `FilterType::Lanczos3` reference) on BOTH
///     fine-line patterns and high-frequency textures for BOTH < 2x (4000x3000) and > 2x (5568x3712).
#[test]
fn downscale_rgb_area_psnr_matches_or_beats_triangle() {
    use drivehub_api::film::work_cache::downscale_rgb_area;
    use image::imageops::{resize, FilterType};

    fn make_fine_lines(w: u32, h: u32) -> RgbImage {
        let mut img = RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let diag = ((x + y) % 5 == 0) || (x % 4 == 0) || (y % 6 == 0);
                let v = if diag { 235u8 } else { 25u8 };
                img.put_pixel(x, y, Rgb([v, v.saturating_sub(10), v.saturating_sub(20)]));
            }
        }
        img
    }

    fn make_texture(w: u32, h: u32) -> RgbImage {
        let mut img = RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let r = (((x as f32 * 0.17).sin() * 60.0 + (y as f32 * 0.23).cos() * 60.0 + 128.0)
                    as i32)
                    .clamp(0, 255) as u8;
                let g = ((((x + y) as f32 * 0.11).sin() * 55.0 + 128.0) as i32).clamp(0, 255) as u8;
                let b = ((((x as i32 - y as i32) as f32 * 0.13).cos() * 55.0 + 128.0) as i32)
                    .clamp(0, 255) as u8;
                img.put_pixel(x, y, Rgb([r, g, b]));
            }
        }
        img
    }

    fn psnr_db(a: &RgbImage, b: &RgbImage) -> f64 {
        assert_eq!(a.dimensions(), b.dimensions());
        let mut mse = 0.0f64;
        let ar = a.as_raw();
        let br = b.as_raw();
        for (&pa, &pb) in ar.iter().zip(br.iter()) {
            let d = pa as f64 - pb as f64;
            mse += d * d;
        }
        mse /= ar.len() as f64;
        if mse <= 1e-9 {
            return 99.0;
        }
        10.0 * (255.0f64 * 255.0 / mse).log10()
    }

    for (sw, sh, dw, dh) in [
        (4000u32, 3000u32, 2560u32, 1920u32),
        (5568, 3712, 2560, 1707),
    ] {
        for (kind, src) in [
            ("fine_lines", make_fine_lines(sw, sh)),
            ("texture", make_texture(sw, sh)),
        ] {
            let ref_lanczos = resize(&src, dw, dh, FilterType::Lanczos3);
            let tri = resize(&src, dw, dh, FilterType::Triangle);
            let area = downscale_rgb_area(&src, dw, dh);
            let p_tri = psnr_db(&ref_lanczos, &tri);
            let p_area = psnr_db(&ref_lanczos, &area);
            eprintln!("PSNR {kind} {sw}x{sh}->{dw}x{dh}: triangle={p_tri:.2} dB, area={p_area:.2} dB (delta={:+.2} dB)", p_area - p_tri);
            assert!(
                p_area + 1.0 >= p_tri,
                "{kind} {sw}x{sh}->{dw}x{dh}: area PSNR {p_area:.2} dB is >1 dB below triangle {p_tri:.2} dB"
            );
        }
    }
}

/// 12. Real film-level LRU eviction order (A -> B -> A -> C): re-using group A refreshes A's LRU
///     timestamp via `touch_cached_work`, so group C evicts older group B first while keeping A!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn film_work_cache_lru_evicts_older_group_b_after_a_b_a_c() {
    let (_tmp, st, app, admin_tok) = setup_app().await;
    let m_dir = _tmp.path().join("lru_mount");
    std::fs::create_dir_all(&m_dir).unwrap();

    // Generate 3 distinct groups (A, B, C) of 20 textured landscape photos (~400 KB WebP each,
    // ~16 selected per film => ~6.5 MB per group). Cap cache at 14 MB so 2 groups fit and 3rd
    // triggers LRU eviction!
    let make_group = |prefix: &str, seed_base: u32| -> Vec<(String, String)> {
        let mut out = Vec::new();
        for i in 0..20u32 {
            let name = format!("{prefix}_{i:02}.jpg");
            let fp = m_dir.join(&name);
            let mut img = make_synth_image(800, 600, seed_base + i);
            for y in (0..600).step_by(2) {
                for x in (0..800).step_by(2) {
                    let v = ((x * 31 + y * 17 + (seed_base + i) * 13) % 255) as u8;
                    img.put_pixel(x, y, Rgb([v, v.wrapping_add(70), v.wrapping_add(140)]));
                }
            }
            std::fs::write(&fp, encode_jpeg(&img)).unwrap();
            let meta = std::fs::metadata(&fp).unwrap();
            let mtime = meta
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            let vfs_path = format!("/lru/{name}");
            let wh = FilmWorkCache::work_hash(&vfs_path, meta.len(), Some(mtime));
            out.push((vfs_path, wh));
        }
        out
    };

    let group_a = make_group("a", 10);
    let group_b = make_group("b", 100);
    let group_c = make_group("c", 200);

    let mut opts: HashMap<String, String> = HashMap::new();
    opts.insert("root".into(), m_dir.to_string_lossy().to_string());
    let (sm, _) = req_json(
        &app,
        Method::POST,
        "/api/mounts",
        Some(&admin_tok),
        Some(json!({ "name": "lru", "kind": "fs", "options": opts })),
    )
    .await;
    assert!(sm.is_success(), "add lru mount failed: {sm}");

    let run_group = |group: &[(String, String)]| {
        let app_c = app.clone();
        let tok_c = admin_tok.clone();
        let paths: Vec<String> = group.iter().map(|(p, _)| p.clone()).collect();
        async move {
            let (s, j) = req_json(
                &app_c,
                Method::POST,
                "/api/films",
                Some(&tok_c),
                Some(json!({
                    "template_id": TEMPLATE_DAILY_FILM,
                    "photo_paths": paths,
                    "explicit_order": true,
                    "use_ai": false
                })),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED);
            let jid = j["id"].as_i64().unwrap();
            let det = wait_job_plan_and_cancel_render(&app_c, &tok_c, jid).await;
            assert_ne!(det["status"], "failed", "film failed: {det}");
        }
    };

    // Measure actual size of group A (after running A) so budget fits ~2.1 groups cleanly!
    run_group(&group_a).await;
    let mut a_bytes = 0u64;
    let mut a_cached = 0usize;
    for (_, h) in &group_a {
        if let Ok(m) = std::fs::metadata(st.films.work_cache().work_path(h)) {
            a_bytes += m.len();
            a_cached += 1;
        }
    }
    assert!(
        a_cached >= 14,
        "group A should cache >= 14 selected work images"
    );
    // Budget = 2.2x one group's size -> A + B fit, A -> B -> A -> C must evict B before A!
    let cap = ((a_bytes as f64) * 2.2) as u64;
    st.films
        .work_cache()
        .reconfigure(st.films.work_cache().cache_dir(), cap);

    // B -> A (refreshes A's LRU!) -> C (automatically triggers LRU eviction -> must evict B first!)
    run_group(&group_b).await;
    run_group(&group_a).await;
    run_group(&group_c).await;

    let mut a_remaining = 0usize;
    let mut b_remaining = 0usize;
    for (_, h) in &group_a {
        if st.films.work_cache().has_cached_work(h).await {
            a_remaining += 1;
        }
    }
    for (_, h) in &group_b {
        if st.films.work_cache().has_cached_work(h).await {
            b_remaining += 1;
        }
    }
    assert!(
        a_remaining > b_remaining,
        "after A->B->A->C, recently re-used group A ({a_remaining}) must retain MORE cached work images than older group B ({b_remaining})"
    );
    assert_eq!(
        a_remaining, a_cached,
        "group A was just used before C and must retain all {a_cached} images, got {a_remaining} (B remaining: {b_remaining})"
    );
}
