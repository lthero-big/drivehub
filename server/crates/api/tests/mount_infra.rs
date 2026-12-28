//! Integration tests for RHEA-776 mount infrastructure hardening:
//! - AES-256-GCM at-rest encryption for `mounts.options` and `meta` `ai.*_api_key`
//! - Transparent backward compatibility & auto-upgrade for legacy plaintext SQLite rows
//! - `POST /api/mounts/test` (success, failure, nonexistent fs dir not created, masked secret reuse, zero credential leak)
//! - `POST /api/mounts/{name}/check` and `GET /api/mounts/health`
//! - `fs` space capacity reporting (`total / used / free`)
//! - `auto_index = false` skips automatic recursive scan; manual `POST /api/search/reindex?mount=...` works with rate limiting.

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use base64::Engine as _;
use drivehub_api::{connect, router, AppState};
use drivehub_core::crypto::{is_encrypted, MASTER_KEY_FILE};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use tower::ServiceExt;

async fn req(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let r = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(
            body.map(|v| Body::from(v.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let res = app.clone().oneshot(r).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Starts a minimal WebDAV server requiring `alice:<expected_pass>` Basic Auth.
/// Deliberately echoes any wrong password in the 401 response body to verify server-side redaction.
async fn spawn_mock_webdav(expected_pass: &'static str) -> String {
    let expected_auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("alice:{expected_pass}"))
    );
    let dav_app = Router::new().fallback(any(move |headers: HeaderMap| {
        let expected_auth = expected_auth.clone();
        async move {
            let auth = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if auth != expected_auth {
                // Intentionally echo decoded password to prove DriveHub redacts secrets from backend errors.
                let leaked = auth
                    .strip_prefix("Basic ")
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .unwrap_or_default();
                return (
                    StatusCode::UNAUTHORIZED,
                    format!("unauthorized credentials: {leaked}"),
                )
                    .into_response();
            }
            let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/</D:href>
    <D:propstat>
      <D:prop>
        <D:resourcetype><D:collection/></D:resourcetype>
        <D:getlastmodified>Thu, 01 Jan 2026 00:00:00 GMT</D:getlastmodified>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>"#;
            (
                StatusCode::MULTI_STATUS,
                [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
                xml,
            )
                .into_response()
        }
    }));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, dav_app).await;
    });
    format!("http://{addr}/")
}

#[tokio::test]
async fn credentials_encrypted_at_rest_and_legacy_plaintext_upgrades() {
    let data_dir = tempfile::tempdir().unwrap();
    let db_path = data_dir.path().join("drivehub.db");
    let db_url = format!("sqlite://{}?mode=rwc", db_path.display());

    // 1. Seed a legacy database with plaintext mount options and plaintext AI keys.
    let db = connect(&db_url).await.unwrap();
    let legacy_opts = json!({
        "bucket": "legacy-bucket",
        "endpoint": "http://127.0.0.1:19000",
        "access_key_id": "AKIA_LEGACY",
        "secret_access_key": "LEGACY_S3_PLAIN_SECRET_999"
    });
    sqlx::query(
        "INSERT INTO mounts (name, kind, options, read_only, hidden, sort_order, transfer_mode, enabled, created_at)
         VALUES ('legacy_s3', 's3', ?, 0, 0, 0, 'auto', 1, 1700000000)",
    )
    .bind(legacy_opts.to_string())
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES ('ai.gemini_api_key', 'AIzaLegacyPlainGemini1234')",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO meta (key, value) VALUES ('ai.openai_api_key', 'sk-legacy-plain-openai-5678')",
    )
    .execute(&db)
    .await
    .unwrap();

    // 2. Boot AppState: .master.key should be generated with 0600 permissions, and legacy rows must load cleanly.
    let state = AppState::new(db.clone(), Some(data_dir.path()))
        .await
        .unwrap();
    let key_file = data_dir.path().join(MASTER_KEY_FILE);
    assert!(key_file.exists(), ".master.key must be created in data_dir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let app = router(state.clone(), None);

    // Mount loaded cleanly with decrypted plaintext in memory and masked in API response.
    assert_eq!(
        state.vfs.get("legacy_s3").unwrap().cfg.options["secret_access_key"],
        "LEGACY_S3_PLAIN_SECRET_999"
    );
    let (s, v) = req(&app, "GET", "/api/mounts", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(!v.to_string().contains("LEGACY_S3_PLAIN_SECRET_999"));
    assert_eq!(v[0]["options"]["secret_access_key"], "***");

    // AI settings load legacy plaintext keys without data loss.
    let (s, ai_view) = req(&app, "GET", "/api/admin/ai/settings", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ai_view["has_gemini_api_key"], true);
    assert_eq!(ai_view["gemini_key_hint"], "...1234");
    assert_eq!(ai_view["has_openai_api_key"], true);
    assert_eq!(ai_view["openai_key_hint"], "...5678");

    // 3. Re-saving the legacy mount with "***" must preserve the secret AND upgrade SQLite row to enc:v1:...
    let (s, _) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "legacy_s3",
            "kind": "s3",
            "options": {
                "bucket": "legacy-bucket",
                "endpoint": "http://127.0.0.1:19000",
                "access_key_id": "AKIA_LEGACY",
                "secret_access_key": "***"
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let stored_json: String =
        sqlx::query_scalar("SELECT options FROM mounts WHERE name = 'legacy_s3'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(!stored_json.contains("LEGACY_S3_PLAIN_SECRET_999"));
    let stored_map: HashMap<String, String> = serde_json::from_str(&stored_json).unwrap();
    assert!(is_encrypted(&stored_map["secret_access_key"]));
    assert_eq!(stored_map["bucket"], "legacy-bucket");

    // 4. Updating AI settings without re-entering openai key upgrades it to enc:v1: too,
    // and saving a new gemini key encrypts it with enc:v1:.
    let (s, ai_after) = req(
        &app,
        "PUT",
        "/api/admin/ai/settings",
        Some(json!({
            "gemini_api_key": "AIzaBrandNewSecret9876",
            "vision_style": "concise"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(ai_after["gemini_key_hint"], "...9876");
    assert_eq!(ai_after["openai_key_hint"], "...5678");

    let db_gemini: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'ai.gemini_api_key'")
            .fetch_one(&db)
            .await
            .unwrap();
    let db_openai: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE key = 'ai.openai_api_key'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(is_encrypted(&db_gemini), "gemini key must be encrypted");
    assert!(!db_gemini.contains("AIzaBrandNewSecret9876"));
    assert!(
        is_encrypted(&db_openai),
        "legacy plaintext openai key must auto-upgrade to ciphertext"
    );
    assert!(!db_openai.contains("sk-legacy-plain-openai-5678"));

    // 5. Cold reload from disk using the persisted .master.key must decrypt everything cleanly.
    let reloaded_key =
        std::sync::Arc::new(drivehub_core::crypto::MasterKey::load(Some(data_dir.path())).unwrap());
    let reloaded_vfs = drivehub_api::vfs::Vfs::load(
        db.clone(),
        std::time::Duration::from_secs(30),
        reloaded_key.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        reloaded_vfs.get("legacy_s3").unwrap().cfg.options["secret_access_key"],
        "LEGACY_S3_PLAIN_SECRET_999"
    );
    let ai_reloaded = drivehub_api::gallery::ai::ResolvedAiConfig::load(&db, &reloaded_key)
        .await
        .unwrap();
    assert_eq!(
        ai_reloaded.gemini_api_key.as_deref(),
        Some("AIzaBrandNewSecret9876")
    );
    assert_eq!(
        ai_reloaded.openai_api_key.as_deref(),
        Some("sk-legacy-plain-openai-5678")
    );
}

#[tokio::test]
async fn mount_test_and_health_check_cover_fs_webdav_mask_reuse_and_redaction() {
    let db = connect("sqlite::memory:").await.unwrap();
    let state = AppState::new(db, None).await.unwrap();
    let app = router(state, None);

    // 1. Valid local fs mount test returns ok + latency + real space capacity.
    let dir = tempfile::tempdir().unwrap();
    let (s, v) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "kind": "fs",
            "options": {"root": dir.path().display().to_string()}
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["latency_ms"].as_u64().is_some());
    let total = v["space"]["total"].as_u64().expect("fs total bytes");
    let used = v["space"]["used"].as_u64().expect("fs used bytes");
    let free = v["space"]["free"].as_u64().expect("fs free bytes");
    assert!(total > 0);
    assert_eq!(used + free, total);

    // 2. Nonexistent fs path returns ok=false AND does NOT create the directory.
    let missing = dir.path().join("does-not-exist-yet");
    let (s, v) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "kind": "fs",
            "options": {"root": missing.display().to_string()}
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ok"], false);
    assert!(v["error"].as_str().unwrap_or("").contains("不存在"));
    assert!(
        !missing.exists(),
        "POST /api/mounts/test must not create missing directories"
    );

    // 3. Mock WebDAV server: valid credentials succeed, wrong password fails WITHOUT leaking password.
    let dav_url = spawn_mock_webdav("CorrectDavSecret77").await;
    let (s, v) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "kind": "webdav",
            "options": {
                "endpoint": dav_url,
                "username": "alice",
                "password": "CorrectDavSecret77"
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ok"], true, "{v}");

    let (s, v) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "kind": "webdav",
            "options": {
                "endpoint": dav_url,
                "username": "alice",
                "password": "WrongLeakPassword99"
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ok"], false);
    let err_str = v["error"].as_str().unwrap_or("");
    assert!(!err_str.is_empty());
    assert!(
        !v.to_string().contains("WrongLeakPassword99"),
        "error response must never echo credentials: {v}"
    );

    // 4. Save the WebDAV mount and verify masked "***" and omitted secret reuse in /api/mounts/test.
    let (s, _) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "my_dav",
            "kind": "webdav",
            "options": {
                "endpoint": dav_url,
                "username": "alice",
                "password": "CorrectDavSecret77"
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Masked "***" reuses stored password.
    let (s, v) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "name": "my_dav",
            "kind": "webdav",
            "options": {
                "endpoint": dav_url,
                "username": "alice",
                "password": "***"
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ok"], true, "masked secret reuse failed: {v}");

    // Testing by mount name alone works too.
    let (s, v) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({"name": "my_dav"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["ok"], true, "{v}");

    // 5. Health check endpoint updates GET /api/mounts and GET /api/mounts/health.
    let (s, chk) = req(&app, "POST", "/api/mounts/my_dav/check", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(chk["health_status"], "ok");
    assert!(chk["health_checked_at"].as_i64().unwrap_or(0) > 0);

    let (s, list) = req(&app, "GET", "/api/mounts", None).await;
    assert_eq!(s, StatusCode::OK);
    let dav_item = list
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "my_dav")
        .unwrap();
    assert_eq!(dav_item["health_status"], "ok");
    assert_eq!(
        dav_item["auto_index"], false,
        "remote mount defaults to auto_index=false"
    );

    let (s, health_list) = req(&app, "GET", "/api/mounts/health", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(health_list[0]["name"], "my_dav");
    assert_eq!(health_list[0]["health_status"], "ok");

    // 6. Broken mount check records error without leaking password.
    let (s, _) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "bad_dav",
            "kind": "webdav",
            "options": {
                "endpoint": dav_url,
                "username": "alice",
                "password": "BadCheckPassword88"
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, bad_chk) = req(&app, "POST", "/api/mounts/bad_dav/check", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(bad_chk["health_status"], "error");
    assert!(bad_chk["health_error"].as_str().is_some());
    assert!(!bad_chk.to_string().contains("BadCheckPassword88"));
}

#[tokio::test]
async fn auto_index_false_skips_scan_and_manual_rate_limited_reindex_works() {
    let db = connect("sqlite::memory:").await.unwrap();
    let state = AppState::new(db.clone(), None).await.unwrap();
    let app = router(state, None);

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("alpha/nested")).unwrap();
    std::fs::create_dir_all(dir.path().join("beta")).unwrap();
    std::fs::write(dir.path().join("alpha/nested/invoice_2026.pdf"), b"pdf").unwrap();
    std::fs::write(dir.path().join("beta/notes_manual.txt"), b"txt").unwrap();

    // Save mount with auto_index = false and index_rate_limit = 50 req/s.
    let (s, _) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "manual_disk",
            "kind": "fs",
            "options": {"root": dir.path().display().to_string()},
            "auto_index": false,
            "index_rate_limit": 50
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    // Give any accidental background task a chance to run; index must remain empty.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM files WHERE mount = 'manual_disk'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(
        count, 0,
        "auto_index=false must not trigger background scan"
    );

    let (s, sr) = req(&app, "GET", "/api/search?q=invoice_2026", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(sr["total"], 0);

    // Verify GET /api/mounts reports auto_index=false, index_rate_limit=50, and fs space.
    let (s, list) = req(&app, "GET", "/api/mounts", None).await;
    assert_eq!(s, StatusCode::OK);
    let m = &list[0];
    assert_eq!(m["auto_index"], false);
    assert_eq!(m["index_rate_limit"], 50);
    assert!(m["space"]["total"].as_u64().unwrap_or(0) > 0);

    // Manual single-mount reindex populates both SQLite `files` and Tantivy search index.
    let (s, reidx) = req(&app, "POST", "/api/search/reindex?mount=manual_disk", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(reidx["mounts"], json!(["manual_disk"]));
    assert!(reidx["files"].as_u64().unwrap_or(0) >= 5, "{reidx}");

    let (s, sr2) = req(&app, "GET", "/api/search?q=invoice_2026", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(sr2["total"], 1, "{sr2}");
    assert_eq!(sr2["hits"][0]["name"], "invoice_2026.pdf");

    // Default auto_index for fs when omitted must be true.
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(dir2.path().join("auto_found.txt"), b"ok").unwrap();
    let (s, _) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "auto_disk",
            "kind": "fs",
            "options": {"root": dir2.path().display().to_string()}
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, list2) = req(&app, "GET", "/api/mounts", None).await;
    assert_eq!(s, StatusCode::OK);
    let auto_m = list2
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "auto_disk")
        .unwrap();
    assert_eq!(auto_m["auto_index"], true);
}
