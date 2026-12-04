//! Integration tests for RHEA-325: Public creative photo gallery backend
//! (`/api/g/*`, `/api/galleries/*`, WebP thumbnail engine, EXIF orientation & GPS stripping,
//! dominant color, path traversal protection, password unlock & rate limit, rename linkage, warmup).
use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use drivehub_api::auth::LogMailer;
use drivehub_api::{connect, router, AppState};
use flate2::read::GzDecoder;
use http_body_util::BodyExt;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use serde_json::{json, Value};
use std::io::{Cursor, Read};
use std::sync::Arc;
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
    app: axum::Router,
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
}

/// Builds a valid JPEG of `(w, h)` filled with `color` and embeds a real EXIF APP1 segment
/// containing Orientation (`orientation`), camera Make/Model, Lens, FocalLength 35mm, FNumber f/2.8,
/// ExposureTime 1/250s, ISO 400, DateTimeOriginal "2025:11:15 08:30:00", and Kyoto GPS coordinates.
fn make_jpeg_with_exif(w: u32, h: u32, color: [u8; 3], orientation: u16) -> Vec<u8> {
    let img = RgbImage::from_pixel(w, h, Rgb(color));
    let mut jpeg = Vec::new();
    DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
        .unwrap();
    assert_eq!(&jpeg[0..2], &[0xFF, 0xD8]);

    let tiff = build_exif_tiff_le(orientation);
    let mut app1 = Vec::new();
    app1.extend_from_slice(&[0xFF, 0xE1]);
    let seg_len = (2 + 6 + tiff.len()) as u16;
    app1.extend_from_slice(&seg_len.to_be_bytes());
    app1.extend_from_slice(b"Exif\0\0");
    app1.extend_from_slice(&tiff);

    let mut out = Vec::with_capacity(jpeg.len() + app1.len());
    out.extend_from_slice(&jpeg[0..2]);
    out.extend_from_slice(&app1);
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// Constructs a minimal Little-Endian TIFF EXIF payload with IFD0 + ExifIFD + GPSIFD.
fn build_exif_tiff_le(orientation: u16) -> Vec<u8> {
    struct EntrySpec {
        tag: u16,
        typ: u16,
        count: u32,
        data: Vec<u8>,
    }

    fn write_ifd(buf: &mut Vec<u8>, entries: &[EntrySpec]) {
        let count = entries.len() as u16;
        let ifd_start = buf.len();
        let data_start = ifd_start + 2 + entries.len() * 12 + 4;
        buf.extend_from_slice(&count.to_le_bytes());
        let mut extra = Vec::new();
        for e in entries {
            buf.extend_from_slice(&e.tag.to_le_bytes());
            buf.extend_from_slice(&e.typ.to_le_bytes());
            buf.extend_from_slice(&e.count.to_le_bytes());
            if e.data.len() <= 4 {
                let mut inline = [0u8; 4];
                inline[..e.data.len()].copy_from_slice(&e.data);
                buf.extend_from_slice(&inline);
            } else {
                let offset = (data_start + extra.len()) as u32;
                buf.extend_from_slice(&offset.to_le_bytes());
                extra.extend_from_slice(&e.data);
                if extra.len() % 2 == 1 {
                    extra.push(0);
                }
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0
        buf.extend_from_slice(&extra);
    }

    fn ascii(tag: u16, s: &str) -> EntrySpec {
        let mut d = s.as_bytes().to_vec();
        d.push(0);
        EntrySpec {
            tag,
            typ: 2,
            count: d.len() as u32,
            data: d,
        }
    }
    fn short(tag: u16, v: u16) -> EntrySpec {
        EntrySpec {
            tag,
            typ: 3,
            count: 1,
            data: v.to_le_bytes().to_vec(),
        }
    }
    fn long(tag: u16, v: u32) -> EntrySpec {
        EntrySpec {
            tag,
            typ: 4,
            count: 1,
            data: v.to_le_bytes().to_vec(),
        }
    }
    fn rationals(tag: u16, pairs: &[(u32, u32)]) -> EntrySpec {
        let mut d = Vec::with_capacity(pairs.len() * 8);
        for (n, den) in pairs {
            d.extend_from_slice(&n.to_le_bytes());
            d.extend_from_slice(&den.to_le_bytes());
        }
        EntrySpec {
            tag,
            typ: 5,
            count: pairs.len() as u32,
            data: d,
        }
    }

    // Build header + IFD0 with placeholder offsets for ExifIFD (0x8769) and GPSIFD (0x8825).
    let mut buf = Vec::new();
    buf.extend_from_slice(b"II"); // little-endian
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8

    let ifd0_entries = vec![
        ascii(0x010F, "Fujifilm"), // Make
        ascii(0x0110, "X100VI"),   // Model
        short(0x0112, orientation),
        long(0x8769, 0), // placeholder for ExifIFD
        long(0x8825, 0), // placeholder for GPSIFD
    ];
    let exif_ptr_pos = 8 + 2 + 3 * 12 + 8;
    let gps_ptr_pos = 8 + 2 + 4 * 12 + 8;
    write_ifd(&mut buf, &ifd0_entries);

    let exif_ifd_offset = buf.len() as u32;
    buf[exif_ptr_pos..exif_ptr_pos + 4].copy_from_slice(&exif_ifd_offset.to_le_bytes());
    let exif_entries = vec![
        rationals(0x829A, &[(1, 250)]),       // ExposureTime 1/250s
        rationals(0x829D, &[(28, 10)]),       // FNumber f/2.8
        short(0x8827, 400),                   // ISO 400
        ascii(0x9003, "2025:11:15 08:30:00"), // DateTimeOriginal
        rationals(0x920A, &[(35, 1)]),        // FocalLength 35mm
        ascii(0xA434, "Fujinon 23mm F2"),     // LensModel
    ];
    write_ifd(&mut buf, &exif_entries);

    let gps_ifd_offset = buf.len() as u32;
    buf[gps_ptr_pos..gps_ptr_pos + 4].copy_from_slice(&gps_ifd_offset.to_le_bytes());
    let gps_entries = vec![
        ascii(0x0001, "N"),
        rationals(0x0002, &[(35, 1), (0, 1), (42, 1)]), // 35.01167° N
        ascii(0x0003, "E"),
        rationals(0x0004, &[(135, 1), (46, 1), (35, 1)]), // 135.77639° E
    ];
    write_ifd(&mut buf, &gps_entries);

    buf
}

fn make_png(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let img = RgbImage::from_pixel(w, h, Rgb(color));
    let mut out = Vec::new();
    DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .unwrap();
    out
}

#[tokio::test]
async fn migration_runs_on_file_wal_and_memory_db() {
    // Memory DB
    let mem = connect("sqlite::memory:").await.unwrap();
    let cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('galleries', 'photo_meta')",
    )
    .fetch_one(&mem)
    .await
    .unwrap();
    assert_eq!(cnt, 2);

    // File DB (WAL)
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("gallery_wal.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    let file_db = connect(&url).await.unwrap();
    let jm: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&file_db)
        .await
        .unwrap();
    assert_eq!(jm.to_ascii_lowercase(), "wal");
    let cnt_file: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('galleries', 'photo_meta')",
    )
    .fetch_one(&file_db)
    .await
    .unwrap();
    assert_eq!(cnt_file, 2);
    file_db.close().await;
}

#[tokio::test]
async fn gallery_crud_slug_validation_and_reserved_words() {
    let env = Env::new().await;
    env.mkdir("/local/Photos").await;
    env.upload("/local/Photos/a.png", make_png(320, 240, [40, 120, 200]))
        .await;

    // Anonymous cannot create or list admin galleries
    let r = env.call("GET", "/api/galleries", None, None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = env
        .call(
            "POST",
            "/api/galleries",
            None,
            Some(json!({"slug": "kyoto-2025", "title": "Kyoto", "root_path": "/local/Photos"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Invalid slugs & reserved words rejected
    for bad_slug in [
        "ab",
        "-kyoto",
        "kyoto-",
        "Kyoto2025",
        "kyoto_2025",
        "api",
        "admin",
        "dav",
        "new",
        "login",
        "g",
        "s",
        "r",
        "d",
        &"a".repeat(65),
    ] {
        let r = env
            .call(
                "POST",
                "/api/galleries",
                Some(&env.admin_tok),
                Some(json!({
                    "slug": bad_slug,
                    "title": "Test",
                    "root_path": "/local/Photos"
                })),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "expected 400 for slug={bad_slug}, got {} {}",
            r.status,
            r.text()
        );
    }

    // Create valid gallery
    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "kyoto-autumn",
                "title": "京都秋日",
                "subtitle": "2025 胶片纪行",
                "description": "清水寺与岚山",
                "root_path": "/local/Photos",
                "default_view": "corridor",
                "theme": "light"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let created = r.json();
    let id = created["id"].as_i64().unwrap();
    assert_eq!(created["slug"], "kyoto-autumn");
    assert_eq!(created["root_path"], "/local/Photos");
    assert_eq!(created["default_view"], "corridor");
    assert_eq!(created["allow_download"], false);
    assert_eq!(created["strip_gps"], true);
    assert_eq!(created["photo_count"], 1);

    // Duplicate slug -> 409
    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "kyoto-autumn",
                "title": "Duplicate",
                "root_path": "/local/Photos"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // GET list & single
    let list = env
        .call("GET", "/api/galleries", Some(&env.admin_tok), None)
        .await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.json().as_array().unwrap().len(), 1);

    let one = env
        .call(
            "GET",
            &format!("/api/galleries/{id}"),
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(one.status, StatusCode::OK);
    assert_eq!(one.json()["title"], "京都秋日");

    // PATCH update
    let patched = env
        .call(
            "PATCH",
            &format!("/api/galleries/{id}"),
            Some(&env.admin_tok),
            Some(json!({"title": "京都秋日·修订版", "default_view": "deck", "theme": "dark"})),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.text());
    assert_eq!(patched.json()["title"], "京都秋日·修订版");
    assert_eq!(patched.json()["default_view"], "deck");
    assert_eq!(patched.json()["theme"], "dark");

    // DELETE
    let del = env
        .call(
            "DELETE",
            &format!("/api/galleries/{id}"),
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(del.status, StatusCode::OK);
    let gone = env
        .call(
            "GET",
            &format!("/api/galleries/{id}"),
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);

    // Verify audit log recorded gallery channel events
    env.st.audit_log.flush().await;
    let audit_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE channel = 'gallery'")
            .fetch_one(&env.st.db)
            .await
            .unwrap();
    assert!(
        audit_cnt >= 3,
        "expected gallery audit events, got {audit_cnt}"
    );
}

#[tokio::test]
async fn thumb_exif_orientation_dominant_color_cache_and_304() {
    let env = Env::new().await;
    env.mkdir("/local/Kyoto").await;
    // Landscape 1800x900 warm terracotta JPEG with EXIF Orientation=6 (Rotate 90° CW -> Portrait 900x1800) + GPS
    let jpg = make_jpeg_with_exif(1800, 900, [196, 102, 58], 6);
    env.upload("/local/Kyoto/kiyomizu.jpg", jpg).await;
    // Also upload a corrupted jpg to verify graceful error without panic
    env.upload("/local/Kyoto/broken.jpg", b"not a valid jpeg".to_vec())
        .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "kyoto-exif",
                "title": "EXIF Test",
                "root_path": "/local/Kyoto"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let gid = r.json()["id"].as_i64().unwrap();

    // 1. Request sm WebP thumbnail (also pass an old x-drivehub-client to verify /api/g/* bypasses version_gate)
    let sm_req = Request::get("/api/g/kyoto-exif/thumb/kiyomizu.jpg?size=sm")
        .header("x-drivehub-client", "app/0.0.1")
        .body(Body::empty())
        .unwrap();
    let sm_res = env.raw(sm_req).await;
    assert_eq!(sm_res.status, StatusCode::OK, "{}", sm_res.text());
    assert_eq!(
        sm_res.headers.get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );
    assert_eq!(
        sm_res.headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=86400"
    );
    let etag_sm = sm_res
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(&sm_res.body[0..4], b"RIFF");
    assert_eq!(&sm_res.body[8..12], b"WEBP");

    // Verify orientation corrected to portrait: 240x480
    let sm_img = image::load_from_memory(&sm_res.body).unwrap();
    assert_eq!(sm_img.dimensions(), (240, 480));

    // 2. Request lg WebP thumbnail -> portrait 720x1440
    let lg_res = env
        .raw(
            Request::get("/api/g/kyoto-exif/thumb/kiyomizu.jpg?size=lg")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(lg_res.status, StatusCode::OK);
    let lg_img = image::load_from_memory(&lg_res.body).unwrap();
    assert_eq!(lg_img.dimensions(), (720, 1440));

    // 3. Cache file exists on disk under <data_dir>/thumbs/
    let thumbs_dir = env.data_dir.path().join("thumbs");
    let mut cached_files = 0usize;
    for entry in std::fs::read_dir(&thumbs_dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            for f in std::fs::read_dir(p).unwrap() {
                if f.unwrap().path().extension().and_then(|s| s.to_str()) == Some("webp") {
                    cached_files += 1;
                }
            }
        }
    }
    assert_eq!(cached_files, 2, "expected sm and lg webp cached on disk");

    // 4. Second request with If-None-Match returns 304 Not Modified
    let r304 = env
        .raw(
            Request::get("/api/g/kyoto-exif/thumb/kiyomizu.jpg?size=sm")
                .header(header::IF_NONE_MATCH, &etag_sm)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r304.status, StatusCode::NOT_MODIFIED);
    assert!(r304.body.is_empty());
    assert_eq!(
        r304.headers.get(header::ETAG).unwrap().to_str().unwrap(),
        etag_sm
    );

    // 5. Verify public gallery metadata: oriented dimensions, dominant color, EXIF, NO GPS, NO root_path
    let pub_r = env.call("GET", "/api/g/kyoto-exif", None, None).await;
    assert_eq!(pub_r.status, StatusCode::OK, "{}", pub_r.text());
    let detail = pub_r.json();
    assert!(detail.get("root_path").is_none());
    assert!(detail.get("owner_id").is_none());
    assert_eq!(detail["can_edit"], false);

    let item = detail["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["rel"] == "kiyomizu.jpg")
        .unwrap();
    assert_eq!(item["width"], 900);
    assert_eq!(item["height"], 1800);
    let dom = item["dominant_color"].as_str().unwrap();
    assert!(
        dom.starts_with('#') && dom.len() == 7,
        "bad dominant_color: {dom}"
    );
    assert!(item["taken_at"].as_i64().is_some());
    assert_eq!(item["exif"]["camera_make"], "Fujifilm");
    assert_eq!(item["exif"]["camera_model"], "X100VI");
    assert_eq!(item["exif"]["lens_model"], "Fujinon 23mm F2");
    assert_eq!(item["exif"]["focal_length"], "35mm");
    assert_eq!(item["exif"]["aperture"], "f/2.8");
    assert_eq!(item["exif"]["shutter_speed"], "1/250s");
    assert_eq!(item["exif"]["iso"], 400);
    assert!(
        item["exif"].get("gps_lat").is_none(),
        "gps_lat must be stripped when strip_gps=1: {item}"
    );
    assert!(
        item["exif"].get("gps_lon").is_none(),
        "gps_lon must be stripped when strip_gps=1: {item}"
    );

    // Confirm GPS was actually extracted & stored in photo_meta internally
    let (lat, lon): (Option<f64>, Option<f64>) = sqlx::query_as(
        "SELECT gps_lat, gps_lon FROM photo_meta WHERE path = '/local/Kyoto/kiyomizu.jpg'",
    )
    .fetch_one(&env.st.db)
    .await
    .unwrap();
    assert!((lat.unwrap() - 35.01167).abs() < 0.01);
    assert!((lon.unwrap() - 135.77639).abs() < 0.01);

    // When strip_gps = false, GPS is included
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"strip_gps": false})),
        )
        .await;
    let pub_r2 = env.call("GET", "/api/g/kyoto-exif", None, None).await;
    let item2 = pub_r2.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["rel"] == "kiyomizu.jpg")
        .unwrap()
        .clone();
    assert!(item2["exif"]["gps_lat"].as_f64().is_some());
    assert!(item2["exif"]["gps_lon"].as_f64().is_some());

    // Corrupted image returns 422 gracefully (no panic)
    let bad = env
        .raw(
            Request::get("/api/g/kyoto-exif/thumb/broken.jpg?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn visibility_isolation_public_and_private() {
    let env = Env::new().await;
    env.mkdir("/local/PubDir").await;
    env.mkdir("/local/PrivDir").await;
    env.upload("/local/PubDir/p1.png", make_png(100, 80, [10, 200, 120]))
        .await;
    env.upload("/local/PrivDir/s1.png", make_png(100, 80, [200, 10, 20]))
        .await;

    let r1 = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "open-wall",
                "title": "Open Wall",
                "root_path": "/local/PubDir",
                "visibility": "public"
            })),
        )
        .await;
    assert_eq!(r1.status, StatusCode::OK);

    let r2 = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "secret-vault",
                "title": "Secret Vault",
                "root_path": "/local/PrivDir",
                "visibility": "private"
            })),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK);

    // GET /api/g anonymously: only public gallery appears, no root_path/owner_id
    let list = env.call("GET", "/api/g", None, None).await;
    assert_eq!(list.status, StatusCode::OK);
    let arr = list.json();
    let arr = arr.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["slug"], "open-wall");
    assert!(arr[0].get("root_path").is_none());
    assert!(arr[0].get("owner_id").is_none());
    assert!(arr[0]["cover_url"]
        .as_str()
        .unwrap()
        .contains("/api/g/open-wall/thumb/p1.png"));

    // Anonymous accessing private gallery -> 404 (not 401/403, does not leak existence)
    let priv_anon = env.call("GET", "/api/g/secret-vault", None, None).await;
    assert_eq!(priv_anon.status, StatusCode::NOT_FOUND);
    let priv_thumb = env
        .raw(
            Request::get("/api/g/secret-vault/thumb/s1.png?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(priv_thumb.status, StatusCode::NOT_FOUND);

    // Logged-in admin can view private gallery with can_edit = true
    let priv_adm = env
        .call("GET", "/api/g/secret-vault", Some(&env.admin_tok), None)
        .await;
    assert_eq!(priv_adm.status, StatusCode::OK);
    assert_eq!(priv_adm.json()["can_edit"], true);
}

#[tokio::test]
async fn password_gallery_unlock_token_rotation_and_rate_limit() {
    let env = Env::new().await;
    env.mkdir("/local/Locked").await;
    env.upload("/local/Locked/night.png", make_png(200, 150, [30, 40, 80]))
        .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "night-album",
                "title": "夜色私藏",
                "subtitle": "需要口令",
                "root_path": "/local/Locked",
                "visibility": "password",
                "password": "secret-pass-123",
                "theme": "dark"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let gid = r.json()["id"].as_i64().unwrap();

    // 1. Public list includes password gallery metadata but hides cover_url
    let list = env.call("GET", "/api/g", None, None).await;
    let arr = list.json();
    assert_eq!(arr[0]["slug"], "night-album");
    assert_eq!(arr[0]["visibility"], "password");
    assert!(arr[0]["cover_url"].is_null());

    // 2. Unauthenticated GET /api/g/night-album -> 401 { need_password: true, ... } without items
    let locked = env.call("GET", "/api/g/night-album", None, None).await;
    assert_eq!(locked.status, StatusCode::UNAUTHORIZED);
    let lv = locked.json();
    assert_eq!(lv["need_password"], true);
    assert_eq!(lv["slug"], "night-album");
    assert_eq!(lv["title"], "夜色私藏");
    assert_eq!(lv["subtitle"], "需要口令");
    assert_eq!(lv["theme"], "dark");
    assert!(lv.get("items").is_none());

    // Unauthenticated thumb -> 401
    let locked_thumb = env
        .raw(
            Request::get("/api/g/night-album/thumb/night.png?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(locked_thumb.status, StatusCode::UNAUTHORIZED);

    // 3. Wrong password -> 401
    let wrong = env
        .call(
            "POST",
            "/api/g/night-album/unlock",
            None,
            Some(json!({"password": "wrong"})),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);

    // 4. Correct password -> 200 with token
    let ok = env
        .call(
            "POST",
            "/api/g/night-album/unlock",
            None,
            Some(json!({"password": "secret-pass-123"})),
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    let tok = ok.json()["token"].as_str().unwrap().to_string();
    assert_eq!(ok.json()["expires_in"], 86400);

    // 5. Access manifest via header AND thumb via ?t=
    let g_hdr = env
        .raw(
            Request::get("/api/g/night-album")
                .header("x-drivehub-gallery-token", &tok)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(g_hdr.status, StatusCode::OK, "{}", g_hdr.text());
    assert_eq!(g_hdr.json()["items"].as_array().unwrap().len(), 1);

    let th_ok = env
        .raw(
            Request::get(format!(
                "/api/g/night-album/thumb/night.png?size=sm&t={tok}"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await;
    assert_eq!(th_ok.status, StatusCode::OK);
    assert_eq!(
        th_ok.headers.get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );

    // 6. Change password -> old token is immediately invalidated!
    let ch = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"password": "new-pass-456"})),
        )
        .await;
    assert_eq!(ch.status, StatusCode::OK);

    let stale = env
        .raw(
            Request::get(format!("/api/g/night-album?t={tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(stale.status, StatusCode::UNAUTHORIZED);

    // 7. Repeated wrong passwords trigger 429 rate limiting
    let mut got_429 = false;
    for _ in 0..15 {
        let r = env
            .call(
                "POST",
                "/api/g/night-album/unlock",
                None,
                Some(json!({"password": "bad-guess"})),
            )
            .await;
        if r.status == StatusCode::TOO_MANY_REQUESTS {
            got_429 = true;
            break;
        }
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    assert!(
        got_429,
        "expected 429 rate limit after repeated wrong passwords"
    );
}

#[tokio::test]
async fn path_traversal_blocked_and_original_download_gated() {
    let env = Env::new().await;
    env.mkdir("/local/Album").await;
    env.mkdir("/local/Outside").await;
    let img_bytes = make_png(200, 120, [90, 150, 210]);
    env.upload("/local/Album/pic.png", img_bytes.clone()).await;
    env.upload("/local/Outside/secret.png", make_png(64, 64, [255, 0, 0]))
        .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "safe-album",
                "title": "Safe Album",
                "root_path": "/local/Album",
                "allow_download": false
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let gid = r.json()["id"].as_i64().unwrap();

    // Path traversal attempts must all be rejected
    for bad_uri in [
        "/api/g/safe-album/thumb/..%2FOutside%2Fsecret.png?size=sm",
        "/api/g/safe-album/thumb/%2Flocal%2FOutside%2Fsecret.png?size=sm",
        "/api/g/safe-album/thumb/sub%2F..%2F..%2FOutside%2Fsecret.png?size=sm",
        "/api/g/safe-album/original/..%2FOutside%2Fsecret.png",
        "/api/g/safe-album/original/%2Fetc%2Fpasswd",
    ] {
        let res = env
            .raw(Request::get(bad_uri).body(Body::empty()).unwrap())
            .await;
        assert!(
            res.status == StatusCode::BAD_REQUEST
                || res.status == StatusCode::FORBIDDEN
                || res.status == StatusCode::NOT_FOUND,
            "expected traversal rejection for {bad_uri}, got {}",
            res.status
        );
    }

    // allow_download = 0 -> original_url absent & /original returns 403 for anonymous
    let detail = env
        .call("GET", "/api/g/safe-album", None, None)
        .await
        .json();
    assert!(detail["items"][0].get("original_url").is_none());

    let orig_403 = env
        .raw(
            Request::get("/api/g/safe-album/original/pic.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(orig_403.status, StatusCode::FORBIDDEN);

    // Enable allow_download = 1 -> original_url present & /original returns 200 + Range 206
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"allow_download": true})),
        )
        .await;
    let detail2 = env
        .call("GET", "/api/g/safe-album", None, None)
        .await
        .json();
    assert_eq!(
        detail2["items"][0]["original_url"],
        "/api/g/safe-album/original/pic.png"
    );

    let orig_200 = env
        .raw(
            Request::get("/api/g/safe-album/original/pic.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(orig_200.status, StatusCode::OK);
    assert_eq!(orig_200.body, img_bytes);

    let orig_206 = env
        .raw(
            Request::get("/api/g/safe-album/original/pic.png")
                .header(header::RANGE, "bytes=0-15")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(orig_206.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(orig_206.body, &img_bytes[..16]);

    // Hidden photo disappears from public manifest and returns 404 on /thumb and /original
    let hide = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({"rel": "pic.png", "hidden": true})),
        )
        .await;
    assert_eq!(hide.status, StatusCode::OK);
    assert_eq!(hide.json()["hidden"], true);

    let detail_hidden = env
        .call("GET", "/api/g/safe-album", None, None)
        .await
        .json();
    assert_eq!(detail_hidden["items"].as_array().unwrap().len(), 0);
    let th_hidden = env
        .raw(
            Request::get("/api/g/safe-album/thumb/pic.png?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(th_hidden.status, StatusCode::NOT_FOUND);
    let orig_hidden = env
        .raw(
            Request::get("/api/g/safe-album/original/pic.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(orig_hidden.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn handwritten_captions_survive_file_and_folder_rename() {
    let env = Env::new().await;
    env.mkdir("/local/Trip/Day1").await;
    env.upload(
        "/local/Trip/Day1/sunset.png",
        make_png(240, 160, [230, 140, 90]),
    )
    .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "japan-trip",
                "title": "关西纪行",
                "root_path": "/local/Trip"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let gid = r.json()["id"].as_i64().unwrap();

    // Edit user_title, user_caption, location_label, featured, set_as_cover
    let edited = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({
                "rel": "Day1/sunset.png",
                "user_title": "鸭川日落",
                "user_caption": "傍晚六点的暖橘色河面与归人。",
                "location_label": "京都 · 鸭川",
                "featured": true,
                "set_as_cover": true
            })),
        )
        .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.text());
    let ev = edited.json();
    assert_eq!(ev["title"], "鸭川日落");
    assert_eq!(ev["caption"], "傍晚六点的暖橘色河面与归人。");
    assert_eq!(ev["caption_source"], "user");
    assert_eq!(ev["location_label"], "京都 · 鸭川");
    assert_eq!(ev["featured"], true);
    assert_eq!(ev["chapter"], "Day1");

    // Rename the photo via /api/fs/rename
    let ren = env
        .call(
            "POST",
            "/api/fs/rename",
            Some(&env.admin_tok),
            Some(json!({"path": "/local/Trip/Day1/sunset.png", "new_name": "kamogawa.png"})),
        )
        .await;
    assert_eq!(ren.status, StatusCode::OK, "{}", ren.text());

    // Caption & cover_path survive photo rename!
    let pub_after_file_ren = env
        .call("GET", "/api/g/japan-trip", None, None)
        .await
        .json();
    assert_eq!(pub_after_file_ren["cover_path"], "Day1/kamogawa.png");
    let item = &pub_after_file_ren["items"][0];
    assert_eq!(item["rel"], "Day1/kamogawa.png");
    assert_eq!(item["user_title"], "鸭川日落");
    assert_eq!(item["user_caption"], "傍晚六点的暖橘色河面与归人。");
    assert_eq!(item["location_label"], "京都 · 鸭川");
    assert_eq!(item["featured"], true);

    // Rename the gallery's root folder via /api/fs/rename
    let ren_dir = env
        .call(
            "POST",
            "/api/fs/rename",
            Some(&env.admin_tok),
            Some(json!({"path": "/local/Trip", "new_name": "Trip2025"})),
        )
        .await;
    assert_eq!(ren_dir.status, StatusCode::OK, "{}", ren_dir.text());

    // Gallery root_path and photo_meta both followed the directory rename!
    let adm_g = env
        .call(
            "GET",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            None,
        )
        .await
        .json();
    assert_eq!(adm_g["root_path"], "/local/Trip2025");

    let pub_after_dir_ren = env
        .call("GET", "/api/g/japan-trip", None, None)
        .await
        .json();
    assert_eq!(pub_after_dir_ren["items"][0]["user_title"], "鸭川日落");
    assert_eq!(
        pub_after_dir_ren["items"][0]["location_label"],
        "京都 · 鸭川"
    );
}

#[tokio::test]
async fn warmup_pregenerates_thumbs_and_reports_counts() {
    let env = Env::new().await;
    env.mkdir("/local/Warm/Sub").await;
    env.upload(
        "/local/Warm/one.jpg",
        make_jpeg_with_exif(600, 400, [80, 140, 200], 1),
    )
    .await;
    env.upload(
        "/local/Warm/Sub/two.png",
        make_png(500, 500, [180, 90, 120]),
    )
    .await;
    env.upload("/local/Warm/corrupt.jpg", b"broken-image-data".to_vec())
        .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "warmup-test",
                "title": "Warmup",
                "root_path": "/local/Warm"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let gid = r.json()["id"].as_i64().unwrap();

    let start = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/warmup"),
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.text());

    // Poll until background warmup finishes
    let mut final_st = Value::Null;
    for _ in 0..100 {
        let s = env
            .call(
                "GET",
                &format!("/api/galleries/{gid}/warmup"),
                Some(&env.admin_tok),
                None,
            )
            .await
            .json();
        if s["running"] == false && s["total"].as_u64().unwrap_or(0) == 3 {
            final_st = s;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        final_st["running"], false,
        "warmup did not finish: {final_st}"
    );
    assert_eq!(final_st["total"], 3);
    assert_eq!(final_st["done"], 2);
    assert_eq!(final_st["failed"], 1);

    // Verify photo_meta was populated for both valid images
    let pub_detail = env
        .call("GET", "/api/g/warmup-test", None, None)
        .await
        .json();
    let items = pub_detail["items"].as_array().unwrap();
    let one = items.iter().find(|i| i["rel"] == "one.jpg").unwrap();
    assert_eq!(one["width"], 600);
    assert_eq!(one["height"], 400);
    assert!(one["dominant_color"].as_str().unwrap().starts_with('#'));

    let two = items.iter().find(|i| i["rel"] == "Sub/two.png").unwrap();
    assert_eq!(two["width"], 500);
    assert_eq!(two["height"], 500);
    assert_eq!(two["chapter"], "Sub");
}

#[tokio::test]
async fn single_flight_concurrent_thumbs_and_cache_invalidation_on_edit() {
    let env = Env::new().await;
    env.mkdir("/local/Conc/京都 01").await;
    env.upload(
        "/local/Conc/京都 01/清水寺.png",
        make_png(800, 400, [50, 160, 220]),
    )
    .await;

    let r = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "conc-test",
                "title": "Concurrency",
                "root_path": "/local/Conc"
            })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let gid = r.json()["id"].as_i64().unwrap();

    // Save handwritten caption first
    let cap = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({
                "rel": "京都 01/清水寺.png",
                "user_title": "初见清水寺"
            })),
        )
        .await;
    assert_eq!(cap.status, StatusCode::OK, "{}", cap.text());

    let detail = env.call("GET", "/api/g/conc-test", None, None).await.json();
    let thumb_url = detail["items"][0]["thumb_sm_url"]
        .as_str()
        .unwrap()
        .to_string();

    // Fire 12 concurrent requests for the exact same uncached thumbnail
    let env_ref = &env;
    let futs = (0..12).map(|_| {
        let u = thumb_url.clone();
        async move {
            env_ref
                .raw(Request::get(u).body(Body::empty()).unwrap())
                .await
        }
    });
    let results = futures::future::join_all(futs).await;
    let first_etag = results[0]
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    for res in &results {
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(
            res.headers.get(header::ETAG).unwrap().to_str().unwrap(),
            first_etag
        );
        assert_eq!(res.body, results[0].body);
    }

    // Overwrite source file with a different dimension image -> cache key & ETag rotate, handwritten caption stays
    env.upload(
        "/local/Conc/京都 01/清水寺.png",
        make_png(400, 800, [220, 60, 80]),
    )
    .await;
    let updated = env
        .raw(Request::get(&thumb_url).body(Body::empty()).unwrap())
        .await;
    assert_eq!(updated.status, StatusCode::OK);
    let new_etag = updated
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert_ne!(
        new_etag, first_etag,
        "ETag must rotate when source file changes"
    );
    let img = image::load_from_memory(&updated.body).unwrap();
    assert_eq!(img.dimensions(), (240, 480));

    let after = env.call("GET", "/api/g/conc-test", None, None).await.json();
    assert_eq!(after["items"][0]["user_title"], "初见清水寺");
    assert_eq!(after["items"][0]["width"], 400);
    assert_eq!(after["items"][0]["height"], 800);
}

#[tokio::test]
async fn non_admin_acl_and_delete_cleanup() {
    let env = Env::new().await;
    env.mkdir("/local/Shared").await;
    env.upload("/local/Shared/a.png", make_png(120, 120, [10, 100, 10]))
        .await;

    // Create a plain user without write permission on /local/Shared
    let u_resp = env
        .call(
            "POST",
            "/api/admin/users",
            Some(&env.admin_tok),
            Some(json!({
                "username": "curator",
                "email": "curator@example.com",
                "password": "curator-pass-1",
                "role": "user"
            })),
        )
        .await;
    assert_eq!(u_resp.status, StatusCode::OK, "{}", u_resp.text());
    let uid = u_resp.json()["id"].as_i64().unwrap();

    let login = env
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "curator", "password": "curator-pass-1"})),
        )
        .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text());
    let user_tok = login.json()["access_token"].as_str().unwrap().to_string();

    // Without READ+EDIT on /local/Shared, curator cannot create gallery (403)
    let denied = env
        .call(
            "POST",
            "/api/galleries",
            Some(&user_tok),
            Some(json!({
                "slug": "team-show",
                "title": "Team Show",
                "root_path": "/local/Shared"
            })),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);

    // Grant curator READ + EDIT on /local/Shared
    let grant = env
        .call(
            "POST",
            "/api/acl/rules",
            Some(&env.admin_tok),
            Some(json!({
                "path": "/local/Shared",
                "subject": "user",
                "subject_id": uid,
                "allow": ["read", "edit"]
            })),
        )
        .await;
    assert_eq!(grant.status, StatusCode::OK, "{}", grant.text());

    // Now curator can create gallery and edit photo_meta
    let ok = env
        .call(
            "POST",
            "/api/galleries",
            Some(&user_tok),
            Some(json!({
                "slug": "team-show",
                "title": "Team Show",
                "root_path": "/local/Shared"
            })),
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    let gid = ok.json()["id"].as_i64().unwrap();

    let pub_as_curator = env
        .call("GET", "/api/g/team-show", Some(&user_tok), None)
        .await
        .json();
    assert_eq!(pub_as_curator["can_edit"], true);
    assert_eq!(pub_as_curator["id"], gid);

    let pm = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&user_tok),
            Some(json!({"rel": "a.png", "user_title": "绿叶"})),
        )
        .await;
    assert_eq!(pm.status, StatusCode::OK, "{}", pm.text());

    // Deleting the file via /api/fs/delete removes its photo_meta row
    let del = env
        .call(
            "POST",
            "/api/fs/delete",
            Some(&env.admin_tok),
            Some(json!({"path": "/local/Shared/a.png"})),
        )
        .await;
    assert_eq!(del.status, StatusCode::OK);

    let rem: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM photo_meta WHERE path = '/local/Shared/a.png'")
            .fetch_one(&env.st.db)
            .await
            .unwrap();
    assert_eq!(rem, 0, "photo_meta should be cleaned up on file delete");
}

#[tokio::test]
async fn thumb_cache_control_and_vary_headers_by_visibility_and_hidden() {
    let env = Env::new().await;
    env.mkdir("/local/CachePub").await;
    env.mkdir("/local/CachePw").await;
    env.mkdir("/local/CachePriv").await;
    env.upload(
        "/local/CachePub/visible.png",
        make_png(160, 120, [50, 140, 210]),
    )
    .await;
    env.upload(
        "/local/CachePub/hidden.png",
        make_png(160, 120, [210, 80, 50]),
    )
    .await;
    env.upload("/local/CachePw/pw.png", make_png(160, 120, [100, 50, 180]))
        .await;
    env.upload(
        "/local/CachePriv/priv.png",
        make_png(160, 120, [40, 180, 90]),
    )
    .await;

    let g_pub = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "cache-pub",
                "title": "Cache Public",
                "root_path": "/local/CachePub",
                "visibility": "public"
            })),
        )
        .await
        .json();
    let pub_id = g_pub["id"].as_i64().unwrap();

    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{pub_id}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({"rel": "hidden.png", "hidden": true})),
        )
        .await;

    let _ = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "cache-pw",
                "title": "Cache Password",
                "root_path": "/local/CachePw",
                "visibility": "password",
                "password": "pw-cache-1"
            })),
        )
        .await;

    let _ = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "cache-priv",
                "title": "Cache Private",
                "root_path": "/local/CachePriv",
                "visibility": "private"
            })),
        )
        .await;

    let want_vary = "Authorization, x-drivehub-gallery-token";

    // 1. Public visible photo -> public, max-age=86400 + Vary on both 200 and 304
    let r_pub = env
        .raw(
            Request::get("/api/g/cache-pub/thumb/visible.png?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_pub.status, StatusCode::OK);
    assert_eq!(
        r_pub.headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=86400"
    );
    assert_eq!(r_pub.headers.get(header::VARY).unwrap(), want_vary);
    let etag_pub = r_pub
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let r_pub_304 = env
        .raw(
            Request::get("/api/g/cache-pub/thumb/visible.png?size=sm")
                .header(header::IF_NONE_MATCH, &etag_pub)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_pub_304.status, StatusCode::NOT_MODIFIED);
    assert_eq!(
        r_pub_304.headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=86400"
    );
    assert_eq!(r_pub_304.headers.get(header::VARY).unwrap(), want_vary);

    // 2. Hidden photo inside public gallery accessed by admin -> private, max-age=86400 + Vary
    let r_hid = env
        .raw(
            Request::get("/api/g/cache-pub/thumb/hidden.png?size=sm")
                .header(header::AUTHORIZATION, format!("Bearer {}", env.admin_tok))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_hid.status, StatusCode::OK);
    assert_eq!(
        r_hid.headers.get(header::CACHE_CONTROL).unwrap(),
        "private, max-age=86400"
    );
    assert_eq!(r_hid.headers.get(header::VARY).unwrap(), want_vary);

    // 3. Password gallery unlocked photo -> private, max-age=86400 + Vary on both 200 and 304
    let unlock = env
        .call(
            "POST",
            "/api/g/cache-pw/unlock",
            None,
            Some(json!({"password": "pw-cache-1"})),
        )
        .await;
    assert_eq!(unlock.status, StatusCode::OK);
    let tok = unlock.json()["token"].as_str().unwrap().to_string();

    let r_pw = env
        .raw(
            Request::get(format!("/api/g/cache-pw/thumb/pw.png?size=sm&t={tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_pw.status, StatusCode::OK);
    assert_eq!(
        r_pw.headers.get(header::CACHE_CONTROL).unwrap(),
        "private, max-age=86400"
    );
    assert_eq!(r_pw.headers.get(header::VARY).unwrap(), want_vary);
    let etag_pw = r_pw
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let r_pw_304 = env
        .raw(
            Request::get(format!("/api/g/cache-pw/thumb/pw.png?size=sm&t={tok}"))
                .header(header::IF_NONE_MATCH, &etag_pw)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_pw_304.status, StatusCode::NOT_MODIFIED);
    assert_eq!(
        r_pw_304.headers.get(header::CACHE_CONTROL).unwrap(),
        "private, max-age=86400"
    );
    assert_eq!(r_pw_304.headers.get(header::VARY).unwrap(), want_vary);

    // 4. Private gallery accessed by admin -> private, max-age=86400 + Vary
    let r_priv = env
        .raw(
            Request::get("/api/g/cache-priv/thumb/priv.png?size=sm")
                .header(header::AUTHORIZATION, format!("Bearer {}", env.admin_tok))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_priv.status, StatusCode::OK);
    assert_eq!(
        r_priv.headers.get(header::CACHE_CONTROL).unwrap(),
        "private, max-age=86400"
    );
    assert_eq!(r_priv.headers.get(header::VARY).unwrap(), want_vary);
}

#[tokio::test]
async fn extensionless_files_ignored_and_hidden_cover_path_redacted() {
    assert!(!drivehub_api::gallery::media::is_supported_image("jpg"));
    assert!(!drivehub_api::gallery::media::is_supported_image("png"));
    assert!(!drivehub_api::gallery::media::is_supported_image(".jpg"));
    assert!(drivehub_api::gallery::media::is_supported_image(
        "photo.JPG"
    ));
    assert!(drivehub_api::gallery::media::is_supported_image("a.b.webp"));

    let env = Env::new().await;
    env.mkdir("/local/Edge").await;
    env.upload("/local/Edge/jpg", b"not an image".to_vec())
        .await;
    env.upload("/local/Edge/png", b"not an image".to_vec())
        .await;
    env.upload("/local/Edge/cover.png", make_png(120, 120, [200, 120, 60]))
        .await;
    env.upload("/local/Edge/other.png", make_png(120, 120, [60, 120, 200]))
        .await;

    let created = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "edge-cases",
                "title": "Edge Cases",
                "root_path": "/local/Edge",
                "cover_path": "cover.png"
            })),
        )
        .await
        .json();
    let gid = created["id"].as_i64().unwrap();
    // Extensionless files named "jpg" / "png" are not counted as images
    assert_eq!(created["photo_count"], 2);

    // Requesting /thumb on extensionless "jpg" is rejected as unsupported image format
    let bad_ext = env
        .raw(
            Request::get("/api/g/edge-cases/thumb/jpg?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bad_ext.status, StatusCode::BAD_REQUEST);

    // Hide the photo referenced by cover_path
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({"rel": "cover.png", "hidden": true})),
        )
        .await;

    // Anonymous visitor must not see hidden cover_path, and cover_url falls back to visible photo
    let anon = env
        .call("GET", "/api/g/edge-cases", None, None)
        .await
        .json();
    assert!(
        anon["cover_path"].is_null(),
        "hidden cover_path must not leak to anonymous visitor: {anon}"
    );
    assert!(anon["cover_url"].as_str().unwrap().contains("other.png"));

    // Admin with can_edit = true still sees the stored cover_path
    let adm = env
        .call("GET", "/api/g/edge-cases", Some(&env.admin_tok), None)
        .await
        .json();
    assert_eq!(adm["cover_path"], "cover.png");
}

/// Builds a realistic textured multi-gradient JPEG (non-solid, simulating camera sensor detail)
/// with embedded EXIF orientation.
fn make_textured_jpeg_with_exif(w: u32, h: u32, orientation: u16) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for y in 0..h {
        let fy = (y as f32) / (h.max(1) as f32);
        for x in 0..w {
            let fx = (x as f32) / (w.max(1) as f32);
            // Deterministic lightweight LCG sensor noise + multi-frequency scene texture
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let noise = (((state >> 48) & 0x1F) as i32) - 16;
            let wave = (((x as f32 * 0.04).sin() + (y as f32 * 0.035).cos()) * 28.0) as i32;
            let r = ((fx * 210.0) as i32 + wave + noise).clamp(0, 255) as u8;
            let g =
                ((fy * 185.0 + (1.0 - fx) * 50.0) as i32 - wave / 2 + noise).clamp(0, 255) as u8;
            let b =
                (((1.0 - fy) * 200.0 + fx * 40.0) as i32 + wave / 3 + noise).clamp(0, 255) as u8;
            img.put_pixel(x, y, Rgb([r, g, b]));
        }
    }
    let mut jpeg = Vec::new();
    DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
        .unwrap();
    let tiff = build_exif_tiff_le(orientation);
    let mut app1 = Vec::new();
    app1.extend_from_slice(&[0xFF, 0xE1]);
    let seg_len = (2 + 6 + tiff.len()) as u16;
    app1.extend_from_slice(&seg_len.to_be_bytes());
    app1.extend_from_slice(b"Exif\0\0");
    app1.extend_from_slice(&tiff);

    let mut out = Vec::with_capacity(jpeg.len() + app1.len());
    out.extend_from_slice(&jpeg[0..2]);
    out.extend_from_slice(&app1);
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn make_rgba_alpha_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let alpha = if x < w / 3 {
                0
            } else if x < (2 * w) / 3 {
                128
            } else {
                255
            };
            let r = ((x * 255) / w.max(1)) as u8;
            let g = ((y * 255) / h.max(1)) as u8;
            img.put_pixel(x, y, Rgba([r, g, 180, alpha]));
        }
    }
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .unwrap();
    out
}

#[tokio::test]
async fn lossy_webp_compression_ratio_alpha_and_v2_cache_isolation() {
    let env = Env::new().await;
    env.mkdir("/local/Lossy").await;

    // 1200x800 textured JPEG with EXIF orientation=6 (rotates to 800x1200 portrait)
    let raw_jpg = make_textured_jpeg_with_exif(1200, 800, 6);
    env.upload("/local/Lossy/scene.jpg", raw_jpg.clone()).await;
    // 600x400 RGBA PNG with transparent, semi-transparent, and opaque bands
    env.upload("/local/Lossy/overlay.png", make_rgba_alpha_png(600, 400))
        .await;

    let created = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "lossy-bench",
                "title": "Lossy WebP Bench",
                "root_path": "/local/Lossy"
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text());

    // Pre-seed a dummy legacy v1 cache file to verify v2 isolation and opportunistic cleanup
    let (mount, rel) = env
        .st
        .vfs
        .resolve_in("local/Lossy/scene.jpg", false)
        .unwrap();
    let entry = mount.driver.stat(&rel).await.unwrap();
    let v1_hash = drivehub_api::auth::sha256_hex(&format!(
        "/local/Lossy/scene.jpg|{}|{}|sm",
        entry.size,
        entry.modified_unix.unwrap_or(0)
    ));
    let v2_hash = drivehub_api::gallery::GalleryEngine::cache_hash(
        "/local/Lossy/scene.jpg",
        entry.size,
        entry.modified_unix,
        drivehub_api::gallery::media::ThumbSize::Sm,
    );
    assert_ne!(v1_hash, v2_hash, "v2 cache hash must differ from legacy v1");
    let v1_path = env.st.gallery.cache_path(&v1_hash);
    std::fs::create_dir_all(v1_path.parent().unwrap()).unwrap();
    std::fs::write(&v1_path, b"LEGACY-V1-LOSSLESS-SENTINEL").unwrap();

    // Fetch sm & lg lossy WebP thumbnails
    let sm_res = env
        .raw(
            Request::get("/api/g/lossy-bench/thumb/scene.jpg?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(sm_res.status, StatusCode::OK, "{}", sm_res.text());
    assert_eq!(
        sm_res.headers.get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );
    assert_eq!(&sm_res.body[0..4], b"RIFF");
    assert_eq!(&sm_res.body[8..12], b"WEBP");
    assert_ne!(sm_res.body.as_slice(), b"LEGACY-V1-LOSSLESS-SENTINEL");

    // Verify legacy v1 cache was cleaned up and v2 cache exists
    assert!(
        !v1_path.exists(),
        "legacy v1 cache file should be cleaned up after writing v2 cache"
    );
    assert!(env.st.gallery.cache_path(&v2_hash).exists());

    // Verify EXIF orientation restored (320x480)
    let sm_img = image::load_from_memory(&sm_res.body).unwrap();
    assert_eq!(sm_img.dimensions(), (320, 480));

    // Compare against lossless WebP baseline of the exact same resized frame
    let mut lossless_sm = Vec::new();
    let mut src_img = image::load_from_memory(&raw_jpg).unwrap();
    src_img.apply_orientation(image::metadata::Orientation::Rotate90);
    let resized_sm = src_img.resize(480, 480, image::imageops::FilterType::CatmullRom);
    DynamicImage::ImageRgb8(resized_sm.to_rgb8())
        .write_to(&mut Cursor::new(&mut lossless_sm), ImageFormat::WebP)
        .unwrap();

    assert!(
        sm_res.body.len() <= 45 * 1024,
        "expected sm lossy WebP <= 45 KB, got {} bytes (lossless baseline was {} bytes)",
        sm_res.body.len(),
        lossless_sm.len()
    );
    assert!(
        sm_res.body.len() * 4 < lossless_sm.len(),
        "expected sm lossy WebP ({} B) to be >4x smaller than lossless WebP ({} B)",
        sm_res.body.len(),
        lossless_sm.len()
    );

    // Fetch lg lossy WebP and verify dimensions (800x1200) and strong compression vs lossless
    let lg_res = env
        .raw(
            Request::get("/api/g/lossy-bench/thumb/scene.jpg?size=lg")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(lg_res.status, StatusCode::OK);
    let lg_img = image::load_from_memory(&lg_res.body).unwrap();
    assert_eq!(lg_img.dimensions(), (800, 1200));

    let mut lossless_lg = Vec::new();
    let resized_lg = src_img.resize(1440, 1440, image::imageops::FilterType::CatmullRom);
    DynamicImage::ImageRgb8(resized_lg.to_rgb8())
        .write_to(&mut Cursor::new(&mut lossless_lg), ImageFormat::WebP)
        .unwrap();
    eprintln!(
        "Lossy WebP bench (1200x800 textured): sm={} B vs lossless={} B ({:.1}x), lg={} B vs lossless={} B ({:.1}x)",
        sm_res.body.len(),
        lossless_sm.len(),
        lossless_sm.len() as f64 / sm_res.body.len() as f64,
        lg_res.body.len(),
        lossless_lg.len(),
        lossless_lg.len() as f64 / lg_res.body.len() as f64,
    );
    assert!(
        lg_res.body.len() <= 250 * 1024,
        "expected lg lossy WebP <= 250 KB, got {} bytes (lossless baseline was {} bytes)",
        lg_res.body.len(),
        lossless_lg.len()
    );
    assert!(
        lg_res.body.len() * 4 < lossless_lg.len(),
        "expected lg lossy WebP ({} B) to be >4x smaller than lossless WebP ({} B)",
        lg_res.body.len(),
        lossless_lg.len()
    );

    // Verify RGBA alpha channel is preserved in lossy WebP
    let alpha_res = env
        .raw(
            Request::get("/api/g/lossy-bench/thumb/overlay.png?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(alpha_res.status, StatusCode::OK);
    assert_eq!(
        alpha_res.headers.get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );
    let alpha_img = image::load_from_memory(&alpha_res.body).unwrap();
    assert!(
        alpha_img.color().has_alpha(),
        "alpha channel must be preserved"
    );
    assert_eq!(alpha_img.dimensions(), (480, 320));
    let rgba = alpha_img.to_rgba8();
    assert!(
        rgba.get_pixel(10, 160)[3] < 20,
        "left band should remain transparent, got alpha={}",
        rgba.get_pixel(10, 160)[3]
    );
    assert!(
        rgba.get_pixel(460, 160)[3] > 235,
        "right band should remain opaque, got alpha={}",
        rgba.get_pixel(460, 160)[3]
    );
}

#[tokio::test]
async fn api_response_gzip_and_brotli_compression_skips_media_and_range() {
    let env = Env::new().await;
    env.mkdir("/local/Comp").await;
    for i in 0..12 {
        env.upload(
            &format!("/local/Comp/photo_{i:02}.png"),
            make_png(160, 120, [(i * 17) as u8, 120, 200]),
        )
        .await;
    }
    let big_text = "DriveHub range & compression verification line.\n".repeat(40);
    env.upload("/local/Comp/notes.txt", big_text.as_bytes().to_vec())
        .await;

    let created = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "comp-gallery",
                "title": "Compression Gallery",
                "description": "Verifying gzip and brotli negotiation on gallery JSON APIs",
                "root_path": "/local/Comp",
                "allow_download": true
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text());

    // 1. Plain uncompressed baseline
    let plain = env
        .raw(
            Request::get("/api/g/comp-gallery")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(plain.status, StatusCode::OK);
    assert!(plain.headers.get(header::CONTENT_ENCODING).is_none());
    let plain_json: Value = serde_json::from_slice(&plain.body).unwrap();
    assert_eq!(plain_json["photo_count"], 12);

    // 2. Gzip negotiated on GET /api/g/{slug}
    let gz = env
        .raw(
            Request::get("/api/g/comp-gallery")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(gz.status, StatusCode::OK);
    assert_eq!(
        gz.headers
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert!(
        gz.body.len() * 2 < plain.body.len(),
        "expected gzip body ({} B) < 50% of plain JSON ({} B)",
        gz.body.len(),
        plain.body.len()
    );
    let mut dec = GzDecoder::new(gz.body.as_slice());
    let mut gunzipped = Vec::new();
    dec.read_to_end(&mut gunzipped).unwrap();
    let gz_json: Value = serde_json::from_slice(&gunzipped).unwrap();
    assert_eq!(gz_json, plain_json);

    // 3. Brotli negotiated on GET /api/g/{slug}
    let br = env
        .raw(
            Request::get("/api/g/comp-gallery")
                .header(header::ACCEPT_ENCODING, "br")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(br.status, StatusCode::OK);
    assert_eq!(
        br.headers
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("br")
    );
    assert!(
        br.body.len() * 2 < plain.body.len(),
        "expected brotli body ({} B) < 50% of plain JSON ({} B)",
        br.body.len(),
        plain.body.len()
    );

    // 4. WebP thumbnail MUST NOT be gzip-wrapped even when Accept-Encoding: gzip, br is sent
    let thumb = env
        .raw(
            Request::get("/api/g/comp-gallery/thumb/photo_00.png?size=sm")
                .header(header::ACCEPT_ENCODING, "gzip, br")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(thumb.status, StatusCode::OK);
    assert_eq!(
        thumb.headers.get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );
    assert!(
        thumb.headers.get(header::CONTENT_ENCODING).is_none(),
        "image/webp must not be double-compressed"
    );
    assert_eq!(
        thumb
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<usize>().ok()),
        Some(thumb.body.len())
    );

    // 5. Range download on original image & text file MUST NOT be compressed and preserves Content-Length
    let orig_range = env
        .raw(
            Request::get("/api/g/comp-gallery/original/photo_00.png")
                .header(header::ACCEPT_ENCODING, "gzip, br")
                .header(header::RANGE, "bytes=0-31")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(orig_range.status, StatusCode::PARTIAL_CONTENT);
    assert!(orig_range.headers.get(header::CONTENT_ENCODING).is_none());
    assert_eq!(orig_range.body.len(), 32);
    assert_eq!(
        orig_range.headers.get(header::CONTENT_LENGTH).unwrap(),
        "32"
    );

    let txt_range = env
        .raw(
            Request::get("/api/fs/download?path=/local/Comp/notes.txt")
                .header(header::AUTHORIZATION, format!("Bearer {}", env.admin_tok))
                .header(header::ACCEPT_ENCODING, "gzip, br")
                .header(header::RANGE, "bytes=0-99")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(txt_range.status, StatusCode::PARTIAL_CONTENT);
    assert!(
        txt_range.headers.get(header::CONTENT_ENCODING).is_none(),
        "Range response on text/plain must never be compressed"
    );
    assert_eq!(txt_range.body.as_slice(), &big_text.as_bytes()[0..100]);
    assert_eq!(
        txt_range.headers.get(header::CONTENT_LENGTH).unwrap(),
        "100"
    );
}

#[tokio::test]
async fn thumb_url_fingerprint_and_immutable_cache_isolation() {
    let env = Env::new().await;
    env.mkdir("/local/ImmPub").await;
    env.mkdir("/local/ImmPw").await;
    env.mkdir("/local/ImmPriv").await;
    env.upload("/local/ImmPub/a.png", make_png(140, 100, [90, 150, 220]))
        .await;
    env.upload("/local/ImmPub/hidden.png", make_png(140, 100, [40, 40, 40]))
        .await;
    env.upload("/local/ImmPw/b.png", make_png(140, 100, [200, 120, 60]))
        .await;
    env.upload("/local/ImmPriv/c.png", make_png(140, 100, [60, 200, 120]))
        .await;

    let pub_g = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "imm-pub",
                "title": "Immutable Public",
                "root_path": "/local/ImmPub",
                "visibility": "public"
            })),
        )
        .await
        .json();
    let pub_gid = pub_g["id"].as_i64().unwrap();
    let _ = env
        .call(
            "PATCH",
            &format!("/api/galleries/{pub_gid}/photo-meta"),
            Some(&env.admin_tok),
            Some(json!({"rel": "hidden.png", "hidden": true})),
        )
        .await;

    let _ = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "imm-pw",
                "title": "Immutable Password",
                "root_path": "/local/ImmPw",
                "visibility": "password",
                "password": "secret-imm-1"
            })),
        )
        .await;
    let _ = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "imm-priv",
                "title": "Immutable Private",
                "root_path": "/local/ImmPriv",
                "visibility": "private"
            })),
        )
        .await;

    // 1. Public list & detail URLs include &v=<8hex>
    let list = env.call("GET", "/api/g", None, None).await.json();
    let pub_summary = list
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["slug"] == "imm-pub")
        .unwrap();
    let summary_cover = pub_summary["cover_url"].as_str().unwrap();
    assert!(
        summary_cover.contains("&v="),
        "PublicGallerySummary.cover_url must include &v= fingerprint: {summary_cover}"
    );

    let detail = env.call("GET", "/api/g/imm-pub", None, None).await.json();
    let item = &detail["items"][0];
    let sm_url = item["thumb_sm_url"].as_str().unwrap();
    let lg_url = item["thumb_lg_url"].as_str().unwrap();
    assert!(sm_url.contains("&v="), "thumb_sm_url missing &v=: {sm_url}");
    assert!(lg_url.contains("&v="), "thumb_lg_url missing &v=: {lg_url}");

    // 2. Public thumb WITH v= -> public, max-age=31536000, immutable + 304
    let r_imm = env
        .raw(Request::get(sm_url).body(Body::empty()).unwrap())
        .await;
    assert_eq!(r_imm.status, StatusCode::OK);
    assert_eq!(
        r_imm.headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );
    let etag = r_imm
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let r_imm_304 = env
        .raw(
            Request::get(sm_url)
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_imm_304.status, StatusCode::NOT_MODIFIED);
    assert_eq!(
        r_imm_304.headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );

    // 3. Public thumb WITHOUT v= -> public, max-age=86400 (not immutable)
    let r_nov = env
        .raw(
            Request::get("/api/g/imm-pub/thumb/a.png?size=sm")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_nov.status, StatusCode::OK);
    assert_eq!(
        r_nov.headers.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=86400"
    );

    // 4. Hidden photo in public gallery EVEN WITH v= -> strictly private
    let r_hidden = env
        .raw(
            Request::get("/api/g/imm-pub/thumb/hidden.png?size=sm&v=deadbeef")
                .header(header::AUTHORIZATION, format!("Bearer {}", env.admin_tok))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_hidden.status, StatusCode::OK);
    let cc_hidden = r_hidden
        .headers
        .get(header::CACHE_CONTROL)
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(cc_hidden, "private, max-age=86400");
    assert!(!cc_hidden.contains("public") && !cc_hidden.contains("immutable"));

    // 5. Password gallery EVEN WITH v= -> strictly private + Vary
    let unlock = env
        .call(
            "POST",
            "/api/g/imm-pw/unlock",
            None,
            Some(json!({"password": "secret-imm-1"})),
        )
        .await
        .json();
    let tok = unlock["token"].as_str().unwrap();
    let pw_detail = env
        .call("GET", &format!("/api/g/imm-pw?t={tok}"), None, None)
        .await
        .json();
    let pw_sm_url = pw_detail["items"][0]["thumb_sm_url"].as_str().unwrap();
    assert!(pw_sm_url.contains("&v="));
    let r_pw = env
        .raw(Request::get(pw_sm_url).body(Body::empty()).unwrap())
        .await;
    assert_eq!(r_pw.status, StatusCode::OK);
    let cc_pw = r_pw
        .headers
        .get(header::CACHE_CONTROL)
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(cc_pw, "private, max-age=86400");
    assert!(!cc_pw.contains("public") && !cc_pw.contains("immutable"));
    assert_eq!(
        r_pw.headers.get(header::VARY).unwrap(),
        "Authorization, x-drivehub-gallery-token"
    );

    // 6. Private gallery EVEN WITH v= -> strictly private + Vary
    let r_priv = env
        .raw(
            Request::get("/api/g/imm-priv/thumb/c.png?size=sm&v=12345678")
                .header(header::AUTHORIZATION, format!("Bearer {}", env.admin_tok))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r_priv.status, StatusCode::OK);
    let cc_priv = r_priv
        .headers
        .get(header::CACHE_CONTROL)
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(cc_priv, "private, max-age=86400");
    assert!(!cc_priv.contains("public") && !cc_priv.contains("immutable"));
    assert_eq!(
        r_priv.headers.get(header::VARY).unwrap(),
        "Authorization, x-drivehub-gallery-token"
    );
}

#[tokio::test]
async fn concurrent_recursive_scan_manifest_cache_and_invalidation() {
    let env = Env::new().await;
    env.mkdir("/local/MultiDir").await;
    env.upload(
        "/local/MultiDir/root.png",
        make_png(100, 100, [100, 100, 100]),
    )
    .await;
    for i in 0..12 {
        let dir = format!("/local/MultiDir/ch-{i:02}");
        env.mkdir(&dir).await;
        env.upload(
            &format!("{dir}/a.png"),
            make_png(100, 80, [(i * 20) as u8, 100, 180]),
        )
        .await;
        env.upload(
            &format!("{dir}/b.png"),
            make_png(100, 80, [180, (i * 20) as u8, 100]),
        )
        .await;
    }
    env.mkdir("/local/MultiDir/ch-00/nested").await;
    env.upload(
        "/local/MultiDir/ch-00/nested/deep.png",
        make_png(100, 80, [20, 220, 180]),
    )
    .await;

    let created = env
        .call(
            "POST",
            "/api/galleries",
            Some(&env.admin_tok),
            Some(json!({
                "slug": "multi-dir",
                "title": "Multi Dir",
                "root_path": "/local/MultiDir",
                "recursive": true
            })),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text());
    let gid = created.json()["id"].as_i64().unwrap();
    // 1 root + 12*2 subdir + 1 deep nested = 26 photos
    assert_eq!(created.json()["photo_count"], 26);

    // 1. Prime manifest cache via GET /api/g/multi-dir
    let first = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(first["photo_count"], 26);

    // 2. Verify cache hit: drop a file directly on disk bypassing DriveHub API hooks
    let stealth_path = env._mount_dir.path().join("MultiDir").join("stealth.png");
    std::fs::write(&stealth_path, make_png(80, 80, [10, 20, 30])).unwrap();
    let cached = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(
        cached["photo_count"], 26,
        "manifest cache should serve cached 26 entries within TTL"
    );

    // 3. Upload via API -> immediately invalidates manifest cache (26 + stealth + uploaded = 28)
    env.upload(
        "/local/MultiDir/uploaded.png",
        make_png(100, 80, [240, 120, 40]),
    )
    .await;
    let after_up = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(after_up["photo_count"], 28);
    assert!(after_up["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["rel"] == "uploaded.png"));

    // 4. Rename via API -> immediately invalidates manifest cache
    let ren = env
        .call(
            "POST",
            "/api/fs/rename",
            Some(&env.admin_tok),
            Some(json!({"path": "/local/MultiDir/uploaded.png", "new_name": "renamed.png"})),
        )
        .await;
    assert_eq!(ren.status, StatusCode::OK);
    let after_ren = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(after_ren["photo_count"], 28);
    assert!(after_ren["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["rel"] == "renamed.png"));
    assert!(!after_ren["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["rel"] == "uploaded.png"));

    // 5. Delete via API -> immediately invalidates manifest cache
    let del = env
        .call(
            "POST",
            "/api/fs/delete",
            Some(&env.admin_tok),
            Some(json!({"path": "/local/MultiDir/renamed.png"})),
        )
        .await;
    assert_eq!(del.status, StatusCode::OK);
    let after_del = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(after_del["photo_count"], 27);
    assert!(!after_del["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["rel"] == "renamed.png"));

    // 6. PATCH gallery (recursive=false -> only root-level photos, then back to true)
    let p1 = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"recursive": false})),
        )
        .await;
    assert_eq!(p1.status, StatusCode::OK);
    let non_rec = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(non_rec["photo_count"], 2); // root.png + stealth.png

    let p2 = env
        .call(
            "PATCH",
            &format!("/api/galleries/{gid}"),
            Some(&env.admin_tok),
            Some(json!({"recursive": true})),
        )
        .await;
    assert_eq!(p2.status, StatusCode::OK);
    let rec_again = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(rec_again["photo_count"], 27);

    // 7. Warmup invalidates manifest cache (pick up a new disk file)
    let post_warm = env
        ._mount_dir
        .path()
        .join("MultiDir")
        .join("after_warmup.png");
    std::fs::write(&post_warm, make_png(80, 80, [50, 90, 130])).unwrap();
    let w = env
        .call(
            "POST",
            &format!("/api/galleries/{gid}/warmup"),
            Some(&env.admin_tok),
            None,
        )
        .await;
    assert_eq!(w.status, StatusCode::OK);
    for _ in 0..100 {
        let st = env
            .call(
                "GET",
                &format!("/api/galleries/{gid}/warmup"),
                Some(&env.admin_tok),
                None,
            )
            .await
            .json();
        if !st["running"].as_bool().unwrap_or(true) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let after_warm = env.call("GET", "/api/g/multi-dir", None, None).await.json();
    assert_eq!(after_warm["photo_count"], 28);
}
