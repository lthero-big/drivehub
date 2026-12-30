//! Integration tests for server-side Office-to-PDF preview (`GET /api/fs/preview/pdf`).
//! Uses self-contained mock converter scripts so tests never depend on host-installed LibreOffice.
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::IntoResponse;
use drivehub_api::preview::{codes, ConverterInfo, NetIsolationMode, PreviewConfig, PreviewEngine};
use drivehub_api::{connect, router, AppState};
use flate2::write::DeflateEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

/// Builds a minimal valid ZIP file from `(name, bytes)` pairs.
fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    struct Rec {
        name: Vec<u8>,
        crc: u32,
        comp: u32,
        uncomp: u32,
        off: u32,
    }
    let mut recs = Vec::new();
    for (name, content) in entries {
        let off = out.len() as u32;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(content).unwrap();
        let comp = enc.finish().unwrap();
        let crc = crc32fast::hash(content);
        let nb = name.as_bytes();
        out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        out.extend_from_slice(&(content.len() as u32).to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(&comp);
        recs.push(Rec {
            name: nb.to_vec(),
            crc,
            comp: comp.len() as u32,
            uncomp: content.len() as u32,
            off,
        });
    }
    let cd_start = out.len() as u32;
    for r in &recs {
        out.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&r.crc.to_le_bytes());
        out.extend_from_slice(&r.comp.to_le_bytes());
        out.extend_from_slice(&r.uncomp.to_le_bytes());
        out.extend_from_slice(&(r.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&r.off.to_le_bytes());
        out.extend_from_slice(&r.name);
    }
    let cd_size = (out.len() as u32) - cd_start;
    out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(recs.len() as u16).to_le_bytes());
    out.extend_from_slice(&(recs.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn minimal_pptx() -> Vec<u8> {
    build_zip(&[
        (
            "[Content_Types].xml",
            br#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#,
        ),
        (
            "ppt/presentation.xml",
            br#"<?xml version="1.0"?><p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>"#,
        ),
    ])
}

/// Builds a minimal valid OLE2 Compound Binary File containing the given stream names.
fn build_ole2(streams: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    // Layout:
    // Header (512 bytes)
    // Sector 0: FAT
    // Sector 1: Directory (up to 4 entries: Root + 3 streams)
    // Sector 2..N: optional stream data sectors
    let mut extra_sectors: Vec<Vec<u8>> = Vec::new();
    let mut stream_locs: Vec<(u32, u64)> = Vec::new();
    let mut next_sec = 2u32;
    for (_, data_opt) in streams {
        if let Some(bytes) = data_opt {
            let start = next_sec;
            let mut pad = bytes.to_vec();
            while pad.len() < 4096 {
                pad.push(0);
            }
            for chunk in pad.chunks(512) {
                let mut s = vec![0u8; 512];
                s[..chunk.len()].copy_from_slice(chunk);
                extra_sectors.push(s);
                next_sec += 1;
            }
            stream_locs.push((start, pad.len() as u64));
        } else {
            stream_locs.push((0xFFFF_FFFE, 0));
        }
    }

    let mut hdr = vec![0u8; 512];
    hdr[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    hdr[24..26].copy_from_slice(&0x003Eu16.to_le_bytes()); // minor version
    hdr[26..28].copy_from_slice(&0x0003u16.to_le_bytes()); // major version 3
    hdr[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // byte order
    hdr[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector shift = 512
    hdr[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini sector shift = 64
    hdr[44..48].copy_from_slice(&1u32.to_le_bytes()); // 1 FAT sector
    hdr[48..52].copy_from_slice(&1u32.to_le_bytes()); // first dir sector = 1
    hdr[56..60].copy_from_slice(&4096u32.to_le_bytes()); // mini stream cutoff
    hdr[60..64].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
    hdr[68..72].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
    // DIFAT: sector 0 is FAT, rest FREESECT
    hdr[76..80].copy_from_slice(&0u32.to_le_bytes());
    for i in 1..109 {
        let off = 76 + i * 4;
        hdr[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    }

    // FAT sector (sector 0)
    let mut fat = vec![0xFFu8; 512];
    fat[0..4].copy_from_slice(&0xFFFF_FFFDu32.to_le_bytes()); // FATSECT
    fat[4..8].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes()); // ENDOFCHAIN (dir)
    for sec in 2..next_sec {
        let off = (sec as usize) * 4;
        let next = if sec + 1 < next_sec {
            sec + 1
        } else {
            0xFFFF_FFFE
        };
        if off + 4 <= 512 {
            fat[off..off + 4].copy_from_slice(&next.to_le_bytes());
        }
    }

    // Directory sector (sector 1)
    let mut dir = vec![0u8; 512];
    let write_entry =
        |buf: &mut [u8], idx: usize, name: &str, obj_type: u8, start: u32, size: u64| {
            let e = &mut buf[idx * 128..(idx + 1) * 128];
            let mut u16s: Vec<u16> = name.encode_utf16().collect();
            u16s.push(0);
            for (i, ch) in u16s.iter().enumerate() {
                e[i * 2..i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
            }
            e[64..66].copy_from_slice(&((u16s.len() * 2) as u16).to_le_bytes());
            e[66] = obj_type;
            e[116..120].copy_from_slice(&start.to_le_bytes());
            e[120..128].copy_from_slice(&size.to_le_bytes());
        };
    write_entry(&mut dir, 0, "Root Entry", 5, 0xFFFF_FFFE, 0);
    for (i, (name, _)) in streams.iter().enumerate().take(3) {
        let (start, size) = stream_locs[i];
        write_entry(&mut dir, i + 1, name, 2, start, size);
    }

    let mut out = Vec::new();
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&fat);
    out.extend_from_slice(&dir);
    for s in extra_sectors {
        out.extend_from_slice(&s);
    }
    out
}

fn write_exec_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    let mut perms = std::fs::metadata(&p).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&p, perms).unwrap();
    p
}

fn mock_converter_script(
    dir: &Path,
    counter_file: &Path,
    env_dump: Option<&Path>,
    sleep_secs: Option<u64>,
) -> PathBuf {
    let dump_cmd = env_dump
        .map(|p| format!("env > '{}'\n", p.display()))
        .unwrap_or_default();
    let sleep_cmd = sleep_secs
        .map(|s| format!("sleep {s} &\nCHILD=$!\nwait $CHILD\n"))
        .unwrap_or_default();
    let body = format!(
        r#"#!/bin/sh
set -eu
if [ "${{1:-}}" = "--version" ]; then
  echo "LibreOffice Mock 24.8.0"
  exit 0
fi
OUTDIR=""
INPUT=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --outdir)
      OUTDIR="$2"
      shift 2
      ;;
    *)
      INPUT="$1"
      shift
      ;;
  esac
done
{dump_cmd}{sleep_cmd}echo 1 >> '{}'
printf '%%PDF-1.4\n%% mock converted from %s\n1 0 obj << /Type /Catalog >> endobj\n%%%%EOF\n' "$(basename "$INPUT")" > "$OUTDIR/input.pdf"
"#,
        counter_file.display()
    );
    write_exec_script(dir, "mock-soffice.sh", &body)
}

async fn setup_app_with_preview(
    data_dir: &Path,
    mount_root: &Path,
    preview_cfg: PreviewConfig,
) -> (axum::Router, AppState, String) {
    let pool = connect("sqlite::memory:").await.unwrap();
    let mut st = AppState::new(pool, Some(data_dir)).await.unwrap();
    st.preview = Arc::new(PreviewEngine::with_config(preview_cfg));
    let app = router(st.clone(), None);

    // Initialize admin account.
    let init_req = Request::builder()
        .method("POST")
        .uri("/api/auth/init")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"username": "admin", "password": "password123"}).to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(init_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let token = body["access_token"].as_str().unwrap().to_string();

    // Add local fs mount `docs`.
    let m_req = Request::builder()
        .method("POST")
        .uri("/api/mounts")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "name": "docs",
                "kind": "fs",
                "options": { "root": mount_root.display().to_string() },
                "auto_index": false
            })
            .to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(m_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    (app, st, token)
}

async fn send_req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    for (k, v) in extra_headers {
        b = b.header(*k, *v);
    }
    let req = if let Some(json_body) = body {
        b.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json_body.to_string()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, hdrs, bytes)
}

#[tokio::test]
async fn preview_pdf_cache_range_invalidation_and_special_names() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(&mount_dir).unwrap();
    let counter = tmp.path().join("count.txt");
    let env_dump = tmp.path().join("env.txt");
    let bin = mock_converter_script(tmp.path(), &counter, Some(&env_dump), None);

    // Put a secret env var in parent process to verify child env scrubbing.
    std::env::set_var("DRIVEHUB_TEST_SECRET_KEY", "super-secret-value");

    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockLO 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_secs(10),
        concurrency: 2,
        max_queue: 4,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app, _st, token) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;

    // Special filename: leading dash, spaces, quotes, Chinese characters.
    let weird_name = "-report '2026' 季度总结.pptx";
    let file_path = mount_dir.join(weird_name);
    std::fs::write(&file_path, minimal_pptx()).unwrap();
    let q_path = url::form_urlencoded::byte_serialize(format!("/docs/{weird_name}").as_bytes())
        .collect::<String>();

    // 1. First request -> cache miss, valid PDF returned.
    let (st1, hdr1, body1) = send_req(
        &app,
        "GET",
        &format!("/api/fs/preview/pdf?path={q_path}"),
        Some(&token),
        &[],
        None,
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    assert_eq!(hdr1.get(header::CONTENT_TYPE).unwrap(), "application/pdf");
    assert_eq!(hdr1.get(header::ACCEPT_RANGES).unwrap(), "bytes");
    assert_eq!(hdr1.get("x-drivehub-preview-cache").unwrap(), "miss");
    assert!(body1.starts_with(b"%PDF-"));
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        1
    );

    // Verify secrets were NOT leaked to converter child process.
    let dumped_env = std::fs::read_to_string(&env_dump).unwrap();
    assert!(!dumped_env.contains("DRIVEHUB_TEST_SECRET_KEY"));
    assert!(!dumped_env.contains("super-secret-value"));

    // 2. Second request with Range -> cache hit, 206 Partial Content, converter NOT re-invoked.
    let (st2, hdr2, body2) = send_req(
        &app,
        "GET",
        &format!("/api/fs/preview/pdf?path={q_path}"),
        Some(&token),
        &[("range", "bytes=0-7")],
        None,
    )
    .await;
    assert_eq!(st2, StatusCode::PARTIAL_CONTENT);
    assert_eq!(hdr2.get("x-drivehub-preview-cache").unwrap(), "hit");
    assert_eq!(body2.len(), 8);
    assert_eq!(&body2, &body1[..8]);
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        1
    );

    // 3. Update file content (changes size) -> must NOT return stale cache.
    let updated = build_zip(&[
        ("[Content_Types].xml", br#"<?xml version="1.0"?><Types/>"#),
        (
            "ppt/presentation.xml",
            br#"<?xml version="1.0"?><p:presentation attr="updated-version-content"/>"#,
        ),
    ]);
    std::fs::write(&file_path, updated).unwrap();
    let (st3, hdr3, _) = send_req(
        &app,
        "GET",
        &format!("/api/fs/preview/pdf?path={q_path}"),
        Some(&token),
        &[],
        None,
    )
    .await;
    assert_eq!(st3, StatusCode::OK);
    assert_eq!(hdr3.get("x-drivehub-preview-cache").unwrap(), "miss");
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        2
    );

    // Verify no leftover `.work-*` temp directories.
    let leftover_work = std::fs::read_dir(data_dir.join("preview_cache"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".work-"))
        .count();
    assert_eq!(leftover_work, 0);
}

#[tokio::test]
async fn preview_pdf_enforces_acl_mount_visibility_root_jail_and_password_gate() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(mount_dir.join("secret")).unwrap();
    std::fs::write(mount_dir.join("secret/plan.pptx"), minimal_pptx()).unwrap();

    let counter = tmp.path().join("count.txt");
    let bin = mock_converter_script(tmp.path(), &counter, None, None);
    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockLO 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_secs(10),
        concurrency: 2,
        max_queue: 4,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app, _st, admin_tok) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;

    // Admin warms the cache first.
    let (st, _, _) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/docs/secret/plan.pptx",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Anonymous user cannot read cached PDF -> 401.
    let (st_anon, _, _) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/docs/secret/plan.pptx",
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st_anon, StatusCode::UNAUTHORIZED);

    // Create a restricted user (cannot see mount `docs`).
    let (c1, _, bob_user_body) = send_req(
        &app,
        "POST",
        "/api/admin/users",
        Some(&admin_tok),
        &[],
        Some(json!({"username": "bob", "password": "password123", "role": "guest"})),
    )
    .await;
    assert_eq!(c1, StatusCode::OK);
    let bob_id = serde_json::from_slice::<Value>(&bob_user_body).unwrap()["id"]
        .as_i64()
        .unwrap();
    let (p1, _, _) = send_req(
        &app,
        "PATCH",
        &format!("/api/admin/users/{bob_id}"),
        Some(&admin_tok),
        &[],
        Some(json!({"visible_mounts": ["other"]})),
    )
    .await;
    assert_eq!(p1, StatusCode::OK);
    let (l1, _, bob_login) = send_req(
        &app,
        "POST",
        "/api/auth/login",
        None,
        &[],
        Some(json!({"login": "bob", "password": "password123"})),
    )
    .await;
    assert_eq!(l1, StatusCode::OK);
    let bob_tok = serde_json::from_slice::<Value>(&bob_login).unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_string();

    // Bob cannot see mount `docs` -> 403 even though PDF is cached!
    let (st_bob, _, _) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/docs/secret/plan.pptx",
        Some(&bob_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(st_bob, StatusCode::FORBIDDEN);

    // Create read-only user Alice jailed to /docs/secret, then put a password gate on /docs/secret.
    let (c2, _, alice_user_body) = send_req(
        &app,
        "POST",
        "/api/admin/users",
        Some(&admin_tok),
        &[],
        Some(json!({"username": "alice", "password": "password123", "role": "guest"})),
    )
    .await;
    assert_eq!(c2, StatusCode::OK);
    let alice_id = serde_json::from_slice::<Value>(&alice_user_body).unwrap()["id"]
        .as_i64()
        .unwrap();
    let (p2, _, _) = send_req(
        &app,
        "PATCH",
        &format!("/api/admin/users/{alice_id}"),
        Some(&admin_tok),
        &[],
        Some(json!({"root_path": "/docs/secret"})),
    )
    .await;
    assert_eq!(p2, StatusCode::OK);
    let (l2, _, alice_login) = send_req(
        &app,
        "POST",
        "/api/auth/login",
        None,
        &[],
        Some(json!({"login": "alice", "password": "password123"})),
    )
    .await;
    assert_eq!(l2, StatusCode::OK);
    let alice_tok = serde_json::from_slice::<Value>(&alice_login).unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_string();

    // Grant logged_in read+download on /docs/secret, plus password gate.
    let (r_st, _, _) = send_req(
        &app,
        "POST",
        "/api/acl/rules",
        Some(&admin_tok),
        &[],
        Some(json!({"path": "/docs/secret", "subject": "logged_in", "allow": ["read", "download"], "deny": []})),
    )
    .await;
    assert_eq!(r_st, StatusCode::OK);
    let (g_st, _, _) = send_req(
        &app,
        "PUT",
        "/api/acl/gates",
        Some(&admin_tok),
        &[],
        Some(json!({"path": "/docs/secret", "modes": ["password"], "password": "gate-pass"})),
    )
    .await;
    assert_eq!(g_st, StatusCode::OK);

    // Alice without gate password -> 403.
    let (st_no_pw, _, _) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/plan.pptx",
        Some(&alice_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(st_no_pw, StatusCode::FORBIDDEN);

    // Alice WITH correct gate password (via header) in her jailed root -> 200 cache hit!
    let (st_ok, hdr_ok, body_ok) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/plan.pptx",
        Some(&alice_tok),
        &[("x-drivehub-path-password", "gate-pass")],
        None,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK);
    assert_eq!(hdr_ok.get("x-drivehub-preview-cache").unwrap(), "hit");
    assert!(body_ok.starts_with(b"%PDF-"));
}

#[tokio::test]
async fn preview_pdf_rejects_fake_encrypted_oversized_and_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(&mount_dir).unwrap();

    // Fake .pptx (actually plain text)
    std::fs::write(mount_dir.join("fake.pptx"), b"not a zip at all").unwrap();
    // Fake .pptx (valid ZIP but actually a .docx, not presentation)
    std::fs::write(
        mount_dir.join("docx-as.pptx"),
        build_zip(&[
            ("[Content_Types].xml", b"<Types/>"),
            ("word/document.xml", b"<w:document/>"),
        ]),
    )
    .unwrap();
    // Encrypted .pptx (OLE2 container with EncryptedPackage)
    std::fs::write(
        mount_dir.join("locked.pptx"),
        build_ole2(&[("EncryptionInfo", None), ("EncryptedPackage", None)]),
    )
    .unwrap();
    // Encrypted .doc (WordDocument FIB with fEncrypted bit 0x0100 set)
    let mut fib = vec![0u8; 4096];
    fib[0..2].copy_from_slice(&0xA5ECu16.to_le_bytes());
    fib[10..12].copy_from_slice(&0x0100u16.to_le_bytes());
    std::fs::write(
        mount_dir.join("locked.doc"),
        build_ole2(&[("WordDocument", Some(&fib))]),
    )
    .unwrap();
    // Oversized file (> 8192 bytes limit in test)
    std::fs::write(mount_dir.join("huge.pptx"), vec![0u8; 16384]).unwrap();
    // Unsupported extension (.ods is rendered in browser, not server PDF)
    std::fs::write(mount_dir.join("sheet.ods"), b"ods").unwrap();
    // Fake .odt (wrong mimetype) & encrypted .odt (manifest:encryption-data)
    std::fs::write(
        mount_dir.join("fake.odt"),
        build_zip(&[
            ("mimetype", b"application/octet-stream"),
            ("content.xml", b"<office:document-content/>"),
        ]),
    )
    .unwrap();
    std::fs::write(
        mount_dir.join("locked.odt"),
        build_zip(&[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            (
                "META-INF/manifest.xml",
                b"<manifest:manifest><manifest:file-entry><manifest:encryption-data/></manifest:file-entry></manifest:manifest>",
            ),
            ("content.xml", b"encrypted"),
        ]),
    )
    .unwrap();
    // Valid .odt & .odp
    std::fs::write(
        mount_dir.join("valid.odt"),
        build_zip(&[
            ("mimetype", b"application/vnd.oasis.opendocument.text"),
            ("content.xml", b"<office:document-content/>"),
        ]),
    )
    .unwrap();
    std::fs::write(
        mount_dir.join("valid.odp"),
        build_zip(&[
            (
                "mimetype",
                b"application/vnd.oasis.opendocument.presentation",
            ),
            ("content.xml", b"<office:document-content/>"),
        ]),
    )
    .unwrap();

    let counter = tmp.path().join("count.txt");
    let bin = mock_converter_script(tmp.path(), &counter, None, None);
    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockLO 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 8192,
        timeout: Duration::from_secs(10),
        concurrency: 2,
        max_queue: 4,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app, _st, tok) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;

    let cases = [
        (
            "/docs/fake.pptx",
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
        ),
        (
            "/docs/docx-as.pptx",
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
        ),
        (
            "/docs/locked.pptx",
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::ENCRYPTED,
        ),
        (
            "/docs/locked.doc",
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::ENCRYPTED,
        ),
        (
            "/docs/fake.odt",
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::INVALID_FORMAT,
        ),
        (
            "/docs/locked.odt",
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::ENCRYPTED,
        ),
        (
            "/docs/huge.pptx",
            StatusCode::PAYLOAD_TOO_LARGE,
            codes::FILE_TOO_LARGE,
        ),
        (
            "/docs/sheet.ods",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            codes::UNSUPPORTED_FORMAT,
        ),
    ];
    for (path, expected_status, expected_code) in cases {
        let (st, _, body) = send_req(
            &app,
            "GET",
            &format!("/api/fs/preview/pdf?path={path}"),
            Some(&tok),
            &[],
            None,
        )
        .await;
        assert_eq!(st, expected_status, "path={path}");
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            v["error_code"].as_str(),
            Some(expected_code),
            "path={path} body={v}"
        );
    }
    assert!(
        !counter.exists(),
        "invalid/encrypted/oversized files must never invoke converter"
    );

    // Valid .odt and .odp convert cleanly.
    for path in ["/docs/valid.odt", "/docs/valid.odp"] {
        let (st, hdr, body) = send_req(
            &app,
            "GET",
            &format!("/api/fs/preview/pdf?path={path}"),
            Some(&tok),
            &[],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "path={path}");
        assert_eq!(hdr.get(header::CONTENT_TYPE).unwrap(), "application/pdf");
        assert!(body.starts_with(b"%PDF-"));
    }

    // Converter unavailable -> 503 with stable code, while /api/v1/health stays 200.
    let data2 = tmp.path().join("data2");
    let cfg_off = PreviewConfig {
        converter: None,
        cache_dir: data2.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_secs(10),
        concurrency: 2,
        max_queue: 4,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    std::fs::write(mount_dir.join("ok.pptx"), minimal_pptx()).unwrap();
    let (app2, _, tok2) = setup_app_with_preview(&data2, &mount_dir, cfg_off).await;
    let (st_off, _, body_off) = send_req(
        &app2,
        "GET",
        "/api/fs/preview/pdf?path=/docs/ok.pptx",
        Some(&tok2),
        &[],
        None,
    )
    .await;
    assert_eq!(st_off, StatusCode::SERVICE_UNAVAILABLE);
    let v: Value = serde_json::from_slice(&body_off).unwrap();
    assert_eq!(v["error_code"].as_str(), Some(codes::UNAVAILABLE));
    let (st_h, _, _) = send_req(&app2, "GET", "/api/v1/health", None, &[], None).await;
    assert_eq!(st_h, StatusCode::OK);
}

#[tokio::test]
async fn preview_pdf_single_flight_queue_limit_timeout_and_eviction() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(&mount_dir).unwrap();
    std::fs::write(mount_dir.join("a.pptx"), minimal_pptx()).unwrap();
    std::fs::write(mount_dir.join("b.pptx"), minimal_pptx()).unwrap();
    std::fs::write(mount_dir.join("c.pptx"), minimal_pptx()).unwrap();

    // 1. Single-flight: 4 concurrent requests to same file -> converter runs ONCE.
    let counter = tmp.path().join("sf_count.txt");
    let bin = mock_converter_script(tmp.path(), &counter, None, Some(1));
    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockLO 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_secs(10),
        concurrency: 1,
        max_queue: 0, // total slots = 1: second distinct file immediately gets 429 busy!
        cache_max_bytes: 120, // tiny cache budget so 2nd distinct PDF evicts 1st!
    };
    let (app, _, tok) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;

    let futs = (0..4).map(|_| {
        let a = app.clone();
        let t = tok.clone();
        async move {
            send_req(
                &a,
                "GET",
                "/api/fs/preview/pdf?path=/docs/a.pptx",
                Some(&t),
                &[],
                None,
            )
            .await
        }
    });
    let results = futures::future::join_all(futs).await;
    for (st, _, body) in results {
        assert_eq!(st, StatusCode::OK);
        assert!(body.starts_with(b"%PDF-"));
    }
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        1
    );

    // 2. Queue overflow: start slow conversion of b.pptx, while in flight request c.pptx -> 429 busy,
    //    and /api/v1/health still responds 200 immediately!
    let app_b = app.clone();
    let tok_b = tok.clone();
    let h_b = tokio::spawn(async move {
        send_req(
            &app_b,
            "GET",
            "/api/fs/preview/pdf?path=/docs/b.pptx",
            Some(&tok_b),
            &[],
            None,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (st_c, hdr_c, body_c) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/docs/c.pptx",
        Some(&tok),
        &[],
        None,
    )
    .await;
    assert_eq!(st_c, StatusCode::TOO_MANY_REQUESTS);
    assert!(hdr_c.contains_key(header::RETRY_AFTER));
    let vc: Value = serde_json::from_slice(&body_c).unwrap();
    assert_eq!(vc["error_code"].as_str(), Some(codes::BUSY));
    let (st_h, _, _) = send_req(&app, "GET", "/api/v1/health", None, &[], None).await;
    assert_eq!(st_h, StatusCode::OK);
    let (st_b, _, _) = h_b.await.unwrap();
    assert_eq!(st_b, StatusCode::OK);

    // 3. Cache eviction: cache_max_bytes = 120, each PDF ~85 bytes -> only 1 PDF should remain.
    let pdf_count = std::fs::read_dir(data_dir.join("preview_cache"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".pdf"))
        .count();
    assert_eq!(pdf_count, 1, "oldest cached PDF should have been evicted");

    // 4. Timeout kills entire process group and leaves no temp dirs.
    let data_to = tmp.path().join("data_to");
    let to_counter = tmp.path().join("to_count.txt");
    let slow_bin = mock_converter_script(tmp.path(), &to_counter, None, Some(30));
    let cfg_to = PreviewConfig {
        converter: Some(ConverterInfo {
            bin: slow_bin,
            version: "MockLO 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_to.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_millis(500),
        concurrency: 1,
        max_queue: 2,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app_to, _, tok_to) = setup_app_with_preview(&data_to, &mount_dir, cfg_to).await;
    let (st_to, _, body_to) = send_req(
        &app_to,
        "GET",
        "/api/fs/preview/pdf?path=/docs/a.pptx",
        Some(&tok_to),
        &[],
        None,
    )
    .await;
    assert_eq!(st_to, StatusCode::GATEWAY_TIMEOUT);
    let vto: Value = serde_json::from_slice(&body_to).unwrap();
    assert_eq!(vto["error_code"].as_str(), Some(codes::TIMEOUT));
    let leftover = std::fs::read_dir(data_to.join("preview_cache"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".work-"))
        .count();
    assert_eq!(leftover, 0);
}

#[tokio::test]
async fn preview_pdf_works_on_mock_remote_webdav_mount_with_rate_limit() {
    // Spin up a tiny in-process mock WebDAV server serving a valid .pptx.
    let pptx = Arc::new(minimal_pptx());
    let pptx_get = Arc::clone(&pptx);
    let pptx_len = pptx.len();

    let dav_app = axum::Router::new().fallback(move |req: Request<Body>| {
        let data = Arc::clone(&pptx_get);
        async move {
            let method = req.method().as_str();
            if method == "PROPFIND" {
                let xml = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/remote.pptx</D:href>
    <D:propstat>
      <D:prop>
        <D:getcontentlength>{pptx_len}</D:getcontentlength>
        <D:getlastmodified>Tue, 29 Dec 2026 12:00:00 GMT</D:getlastmodified>
        <D:resourcetype/>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>"#
                );
                return (
                    StatusCode::MULTI_STATUS,
                    [(header::CONTENT_TYPE, "application/xml")],
                    xml,
                )
                    .into_response();
            }
            if method == "HEAD" {
                return (
                    StatusCode::OK,
                    [
                        (header::CONTENT_LENGTH, pptx_len.to_string()),
                        (
                            header::LAST_MODIFIED,
                            "Tue, 29 Dec 2026 12:00:00 GMT".into(),
                        ),
                    ],
                )
                    .into_response();
            }
            (
                StatusCode::OK,
                [(header::CONTENT_LENGTH, pptx_len.to_string())],
                data.as_ref().clone(),
            )
                .into_response()
        }
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, dav_app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(&mount_dir).unwrap();
    let counter = tmp.path().join("dav_count.txt");
    let bin = mock_converter_script(tmp.path(), &counter, None, None);
    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockLO 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_secs(10),
        concurrency: 2,
        max_queue: 4,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app, _st, tok) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;

    let mut opts = HashMap::new();
    opts.insert("endpoint".to_string(), format!("http://{addr}"));
    let (ms, _, mbody) = send_req(
        &app,
        "POST",
        "/api/mounts",
        Some(&tok),
        &[],
        Some(json!({
            "name": "remote_dav",
            "kind": "webdav",
            "options": opts,
            "auto_index": false,
            "index_rate_limit": 20
        })),
    )
    .await;
    assert_eq!(
        ms,
        StatusCode::OK,
        "mount add failed: {}",
        String::from_utf8_lossy(&mbody)
    );

    let (st, hdr, body) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/remote_dav/remote.pptx",
        Some(&tok),
        &[],
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "body={}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(hdr.get(header::CONTENT_TYPE).unwrap(), "application/pdf");
    assert!(body.starts_with(b"%PDF-"));
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        1
    );
}

#[tokio::test]
async fn preview_pdf_cancels_when_all_waiters_disconnect_and_frees_slots() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(&mount_dir).unwrap();
    std::fs::write(mount_dir.join("slow1.pptx"), minimal_pptx()).unwrap();
    std::fs::write(mount_dir.join("slow2.pptx"), minimal_pptx()).unwrap();
    std::fs::write(mount_dir.join("fast3.pptx"), minimal_pptx()).unwrap();

    let pid_file = tmp.path().join("slow.pid");
    let fast_marker = tmp.path().join("fast.ok");
    let script_body = format!(
        r#"#!/bin/sh
set -eu
if [ "${{1:-}}" = "--version" ]; then
  echo "LibreOffice Mock Cancel 1.0"
  exit 0
fi
OUTDIR=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --outdir) OUTDIR="$2"; shift 2 ;;
    *) shift ;;
  esac
done
if [ ! -f '{fast}' ]; then
  echo $$ > '{pid}'
  sleep 30
fi
printf '%%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n%%%%EOF\n' > "$OUTDIR/input.pdf"
"#,
        fast = fast_marker.display(),
        pid = pid_file.display()
    );
    let bin = write_exec_script(tmp.path(), "mock-cancel.sh", &script_body);
    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockCancel 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_secs(30),
        concurrency: 1,
        max_queue: 1, // total 2 slots: slow1 runs, slow2 queues
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app, _, tok) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;

    let app1 = app.clone();
    let tok1 = tok.clone();
    let h1 = tokio::spawn(async move {
        send_req(
            &app1,
            "GET",
            "/api/fs/preview/pdf?path=/docs/slow1.pptx",
            Some(&tok1),
            &[],
            None,
        )
        .await
    });
    for _ in 0..40 {
        if pid_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        pid_file.exists(),
        "slow1 mock converter should have started"
    );
    let spawned_pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let app2 = app.clone();
    let tok2 = tok.clone();
    let h2 = tokio::spawn(async move {
        send_req(
            &app2,
            "GET",
            "/api/fs/preview/pdf?path=/docs/slow2.pptx",
            Some(&tok2),
            &[],
            None,
        )
        .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Both clients disconnect (close preview).
    h1.abort();
    h2.abort();
    let _ = h1.await;
    let _ = h2.await;

    // Switch mock to fast mode and wait briefly for cancellation & cleanup.
    std::fs::write(&fast_marker, "1").unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;

    let alive = unsafe { libc::kill(spawned_pid, 0) } == 0;
    assert!(
        !alive,
        "abandoned converter pid {spawned_pid} should have been killed"
    );

    // 3rd request must succeed immediately (slots freed, not 429).
    let (st3, _, body3) = send_req(
        &app,
        "GET",
        "/api/fs/preview/pdf?path=/docs/fast3.pptx",
        Some(&tok),
        &[],
        None,
    )
    .await;
    assert_eq!(
        st3,
        StatusCode::OK,
        "body={}",
        String::from_utf8_lossy(&body3)
    );
    assert!(body3.starts_with(b"%PDF-"));
}

#[tokio::test]
async fn preview_pdf_timeout_kills_sigterm_ignoring_grandchild_without_hanging() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(&mount_dir).unwrap();
    std::fs::write(mount_dir.join("hang.pptx"), minimal_pptx()).unwrap();

    let grandchild_pid_file = tmp.path().join("grandchild.pid");
    // Parent exits on SIGTERM while leaving a SIGTERM-ignoring grandchild holding stdout/stderr open.
    let script_body = format!(
        r#"#!/bin/sh
if [ "${{1:-}}" = "--version" ]; then
  echo "LibreOffice Mock Hang 1.0"
  exit 0
fi
sh -c 'trap "" TERM; echo $$ > "{gpid}"; sleep 60' &
trap 'exit 143' TERM
sleep 60 &
wait
"#,
        gpid = grandchild_pid_file.display()
    );
    let bin = write_exec_script(tmp.path(), "mock-hang.sh", &script_body);
    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockHang 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_millis(500),
        concurrency: 1,
        max_queue: 1,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app, _, tok) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;

    let started = std::time::Instant::now();
    let (st, _, body) = tokio::time::timeout(
        Duration::from_secs(5),
        send_req(
            &app,
            "GET",
            "/api/fs/preview/pdf?path=/docs/hang.pptx",
            Some(&tok),
            &[],
            None,
        ),
    )
    .await
    .expect("timeout response must return promptly without hanging on pipes");

    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error_code"].as_str(), Some(codes::TIMEOUT));
    assert!(started.elapsed() < Duration::from_secs(4));

    tokio::time::sleep(Duration::from_millis(150)).await;
    if let Ok(raw) = std::fs::read_to_string(&grandchild_pid_file) {
        if let Ok(gpid) = raw.trim().parse::<i32>() {
            let alive = unsafe { libc::kill(gpid, 0) } == 0;
            assert!(
                !alive,
                "SIGTERM-ignoring grandchild pid {gpid} must be killed by SIGKILL"
            );
        }
    }

    let leftover = std::fs::read_dir(data_dir.join("preview_cache"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".work-"))
        .count();
    assert_eq!(leftover, 0);
}

#[tokio::test]
async fn preview_pdf_times_out_when_remote_download_stalls() {
    let pptx_len = minimal_pptx().len();
    let dav_app = axum::Router::new().fallback(move |req: Request<Body>| async move {
        let method = req.method().as_str();
        if method == "PROPFIND" {
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/stalled.pptx</D:href>
    <D:propstat>
      <D:prop>
        <D:getcontentlength>{pptx_len}</D:getcontentlength>
        <D:getlastmodified>Tue, 29 Dec 2026 12:00:00 GMT</D:getlastmodified>
        <D:resourcetype/>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>"#
            );
            return (
                StatusCode::MULTI_STATUS,
                [(header::CONTENT_TYPE, "application/xml")],
                xml,
            )
                .into_response();
        }
        if method == "HEAD" {
            return (
                StatusCode::OK,
                [(header::CONTENT_LENGTH, pptx_len.to_string())],
            )
                .into_response();
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
        StatusCode::OK.into_response()
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, dav_app).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let mount_dir = tmp.path().join("files");
    std::fs::create_dir_all(&mount_dir).unwrap();
    let counter = tmp.path().join("stall_cnt.txt");
    let bin = mock_converter_script(tmp.path(), &counter, None, None);
    let cfg = PreviewConfig {
        converter: Some(ConverterInfo {
            bin,
            version: "MockLO 1.0".into(),
            net_isolation: NetIsolationMode::FallbackProfileOnly,
        }),
        cache_dir: data_dir.join("preview_cache"),
        max_file_bytes: 1024 * 1024,
        timeout: Duration::from_millis(600),
        concurrency: 1,
        max_queue: 1,
        cache_max_bytes: 10 * 1024 * 1024,
    };
    let (app, _, tok) = setup_app_with_preview(&data_dir, &mount_dir, cfg).await;
    let mut opts = HashMap::new();
    opts.insert("endpoint".to_string(), format!("http://{addr}"));
    let (ms, _, _) = send_req(
        &app,
        "POST",
        "/api/mounts",
        Some(&tok),
        &[],
        Some(json!({"name": "slow_dav", "kind": "webdav", "options": opts, "auto_index": false})),
    )
    .await;
    assert_eq!(ms, StatusCode::OK);

    let (st, _, body) = tokio::time::timeout(
        Duration::from_secs(4),
        send_req(
            &app,
            "GET",
            "/api/fs/preview/pdf?path=/slow_dav/stalled.pptx",
            Some(&tok),
            &[],
            None,
        ),
    )
    .await
    .expect("stalled remote read must respect preview timeout");
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error_code"].as_str(), Some(codes::TIMEOUT));
}
