//! Integration tests for RHEA-777 native driver auth & mount APIs:
//! - 115 QR login flow (`/api/mounts/p115/qr/start` & `/poll` -> opaque `qr_token` -> test -> encrypted save)
//! - OneDrive OAuth2 flow (`/api/mounts/onedrive/oauth/config`, `/start`, `/callback` -> opaque `oauth_token` -> test -> encrypted save -> health check + rotated refresh_token persistence)
//! - PikPak captcha verification guidance (`error_code = "captcha_required"`, `verification_url`) with zero secret echo.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use drivehub_api::mount_auth_api::MountAuthEndpoints;
use drivehub_api::{connect, router, AppState};
use drivehub_core::crypto::is_encrypted;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

async fn req(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let r = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "drive.example.test")
        .header("x-forwarded-proto", "https")
        .header("content-type", "application/json")
        .body(
            body.map(|v| Body::from(v.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let res = app.clone().oneshot(r).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[derive(Default)]
struct UpstreamMock {
    p115_qr_queue: VecDeque<i64>,
    onedrive_refreshes: u32,
}

fn p115_html_json(v: Value) -> Response {
    (
        StatusCode::OK,
        [("content-type", "text/html; charset=UTF-8")],
        v.to_string(),
    )
        .into_response()
}

async fn spawn_upstream_mock() -> (Arc<Mutex<UpstreamMock>>, String) {
    let st = Arc::new(Mutex::new(UpstreamMock {
        p115_qr_queue: VecDeque::from([0, 1, 2]),
        onedrive_refreshes: 0,
    }));

    let app = Router::new()
        // 115 QR + SSO + files + space (real 115 returns text/html; charset=UTF-8 with JSON body)
        .route(
            "/api/1.0/web/1.0/token/",
            get(|| async {
                p115_html_json(json!({
                    "state": 1,
                    "code": 0,
                    "data": {
                        "uid": "api-qr-uid-1",
                        "time": 1763520000,
                        "sign": "api-qr-sign",
                        "qrcode": "https://115.com/scan/dg-api-qr-uid-1"
                    }
                }))
            }),
        )
        .route(
            "/get/status/",
            get(|State(s): State<Arc<Mutex<UpstreamMock>>>| async move {
                let st_code = s.lock().unwrap().p115_qr_queue.pop_front().unwrap_or(2);
                p115_html_json(json!({"state": 1, "code": 0, "data": {"status": st_code}}))
            }),
        )
        .route(
            "/app/1.0/{app}/1.0/login/qrcode",
            post(|Path(_app): Path<String>| async {
                p115_html_json(json!({
                    "state": 1,
                    "code": 0,
                    "data": {
                        "user_id": 7777,
                        "user_name": "Alice115",
                        "cookie": {
                            "UID": "7777_A1_1",
                            "CID": "secret_cid_115",
                            "SEID": "secret_seid_115",
                            "KID": "secret_kid_115"
                        }
                    }
                }))
            }),
        )
        .route(
            "/app/1.0/web/1.0/check/sso",
            get(|h: HeaderMap| async move {
                let c = h.get("cookie").and_then(|v| v.to_str().ok()).unwrap_or("");
                if c.contains("secret_seid_115") {
                    p115_html_json(json!({"state": 0, "data": {"user_id": 7777}}))
                } else {
                    p115_html_json(json!({"state": 1, "code": 99}))
                }
            }),
        )
        .route(
            "/files",
            get(|| async {
                p115_html_json(
                    json!({"state": true, "cid": "0", "count": 0, "offset": 0, "data": []}),
                )
            }),
        )
        .route(
            "/files/index_info",
            get(|| async {
                p115_html_json(json!({
                    "state": true,
                    "data": {
                        "space_info": {
                            "all_total": {"size": 2_000_000_000u64},
                            "all_use": {"size": 500_000_000u64},
                            "all_remain": {"size": 1_500_000_000u64}
                        }
                    }
                }))
            }),
        )
        // OneDrive OAuth2 + Graph
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(
                |State(s): State<Arc<Mutex<UpstreamMock>>>,
                 Form(f): Form<HashMap<String, String>>| async move {
                    let mut m = s.lock().unwrap();
                    let cid = f.get("client_id").map(String::as_str).unwrap_or("");
                    let csec = f.get("client_secret").map(String::as_str).unwrap_or("");
                    if f.get("grant_type").map(String::as_str) == Some("authorization_code") {
                        match f.get("code").map(String::as_str) {
                            Some("ms-auth-code-ok") => {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "access_token": "od_at_0",
                                        "refresh_token": "od_secret_rt_initial",
                                        "expires_in": 3600
                                    })),
                                );
                            }
                            Some("ms-auth-code-v2") => {
                                if cid != "azure-app-id-2" || csec != "azure-new-secret-v2" {
                                    return (
                                        StatusCode::BAD_REQUEST,
                                        Json(json!({"error": "invalid_client", "error_description": "wrong v2 client credentials"})),
                                    );
                                }
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "access_token": "od_at_v2_0",
                                        "refresh_token": "od_secret_rt_v2_initial",
                                        "expires_in": 3600
                                    })),
                                );
                            }
                            _ => {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant"})),
                                );
                            }
                        }
                    }
                    let rt = f.get("refresh_token").map(String::as_str).unwrap_or("");
                    if rt.starts_with("od_secret_rt_v2")
                        && (cid != "azure-app-id-2" || csec != "azure-new-secret-v2")
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "error": "invalid_client",
                                "error_description": "v2 refresh_token requires new client_secret"
                            })),
                        );
                    }
                    m.onedrive_refreshes += 1;
                    let prefix = if rt.starts_with("od_secret_rt_v2") {
                        "od_secret_rt_v2_rot"
                    } else {
                        "od_secret_rt_rot"
                    };
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": format!("od_at_{}", m.onedrive_refreshes),
                            "refresh_token": format!("{prefix}_{}", m.onedrive_refreshes),
                            "expires_in": 3600
                        })),
                    )
                },
            ),
        )
        .route(
            "/v1.0/me/drive",
            get(|| async {
                Json(json!({
                    "id": "drv-1",
                    "driveType": "personal",
                    "owner": {"user": {"displayName": "Bob MS"}},
                    "quota": {"total": 1_000_000_000u64, "used": 250_000_000u64, "remaining": 750_000_000u64}
                }))
            }),
        )
        .route(
            "/v1.0/me/drive/root/children",
            get(|| async { Json(json!({"value": []})) }),
        )
        // PikPak captcha challenge mock
        .route(
            "/v1/shield/captcha/init",
            post(|| async {
                Json(json!({
                    "url": "https://verify.mypikpak.com/captcha?ticket=t123",
                    "captcha_token": ""
                }))
            }),
        )
        .with_state(st.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (st, base)
}

#[tokio::test]
async fn p115_qr_flow_encrypts_cookie_and_never_leaks_secret() {
    let (_mock, base) = spawn_upstream_mock().await;
    let db = connect("sqlite::memory:").await.unwrap();
    let state = AppState::new(db.clone(), None).await.unwrap();
    state.mount_auth.set_endpoints(MountAuthEndpoints {
        p115_qrcode: base.clone(),
        p115_passport: base.clone(),
        onedrive_auth: base.clone(),
        onedrive_graph: format!("{base}/v1.0"),
    });
    let app = router(state.clone(), None);

    // 1. Start QR session
    let (s, _, start) = req(
        &app,
        "POST",
        "/api/mounts/p115/qr/start",
        Some(json!({"app": "android"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{start}");
    assert_eq!(start["uid"], "api-qr-uid-1");
    assert_eq!(start["app"], "android");

    let poll_uri = format!(
        "/api/mounts/p115/qr/poll?uid={}&time={}&sign={}",
        start["uid"].as_str().unwrap(),
        start["time"].as_i64().unwrap(),
        start["sign"].as_str().unwrap()
    );

    // 2. Poll waiting -> scanned -> confirmed
    let (s, _, p1) = req(&app, "GET", &poll_uri, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(p1["status"], "waiting");

    let (s, _, p2) = req(&app, "GET", &poll_uri, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(p2["status"], "scanned");

    let (s, _, p3) = req(&app, "GET", &poll_uri, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(p3["status"], "confirmed");
    assert_eq!(p3["account_hint"], "Alice115 (#7777)");
    let token = p3["credential_token"].as_str().expect("opaque qr token");
    assert!(
        !p3.to_string().contains("secret_seid_115"),
        "raw 115 cookie must never appear in poll response: {p3}"
    );

    // 3. Test mount using qr_token (non-destructive peek) -> succeeds + reports space
    let (s, _, tested) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "kind": "p115",
            "options": {
                "qr_token": token,
                "webapi_endpoint": base,
                "proapi_endpoint": base,
                "passport_endpoint": base
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(tested["ok"], true, "{tested}");
    assert_eq!(tested["space"]["total"], 2_000_000_000u64);

    // 4. Save mount using qr_token (consumes token & encrypts cookie in SQLite)
    let (s, _, saved) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "my_115",
            "kind": "p115",
            "options": {
                "qr_token": token,
                "webapi_endpoint": base,
                "proapi_endpoint": base,
                "passport_endpoint": base
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{saved}");

    let raw_db: String = sqlx::query_scalar("SELECT options FROM mounts WHERE name = 'my_115'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(
        !raw_db.contains("secret_seid_115"),
        "cookie must be encrypted in SQLite"
    );
    let db_map: HashMap<String, String> = serde_json::from_str(&raw_db).unwrap();
    assert!(is_encrypted(&db_map["cookie"]));
    assert!(!db_map.contains_key("qr_token"));

    // 5. Reusing consumed qr_token is rejected.
    let (s, _, _) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "replay_115",
            "kind": "p115",
            "options": {"qr_token": token}
        })),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn onedrive_oauth_flow_and_pikpak_captcha_guidance() {
    let (_mock, base) = spawn_upstream_mock().await;
    let db = connect("sqlite::memory:").await.unwrap();
    let state = AppState::new(db.clone(), None).await.unwrap();
    state.mount_auth.set_endpoints(MountAuthEndpoints {
        p115_qrcode: base.clone(),
        p115_passport: base.clone(),
        onedrive_auth: base.clone(),
        onedrive_graph: format!("{base}/v1.0"),
    });
    let app = router(state.clone(), None);

    // 1. OAuth config returns exact callback URL
    let (s, _, cfg) = req(&app, "GET", "/api/mounts/onedrive/oauth/config", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        cfg["callback_url"],
        "https://drive.example.test/api/mounts/onedrive/callback"
    );

    // 2. Start OAuth with per-mount client_id / client_secret
    let (s, _, started) = req(
        &app,
        "POST",
        "/api/mounts/onedrive/oauth/start",
        Some(json!({
            "client_id": "azure-app-id-1",
            "client_secret": "azure-super-secret-xyz",
            "tenant": "common"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{started}");
    let auth_url = started["url"].as_str().unwrap();
    assert!(auth_url.contains("client_id=azure-app-id-1"));
    assert!(auth_url.contains("Files.ReadWrite.All"));
    let oauth_state = started["state"].as_str().unwrap();

    // 3. OAuth callback exchanges code and redirects with opaque token (NO refresh_token in URL!)
    let cb_uri = format!("/api/mounts/onedrive/callback?code=ms-auth-code-ok&state={oauth_state}");
    let (s, headers, _) = req(&app, "GET", &cb_uri, None).await;
    assert_eq!(s, StatusCode::FOUND);
    let loc = headers
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        loc.contains("#/admin/mounts?onedrive_oauth=ok&token="),
        "{loc}"
    );
    assert!(
        !loc.contains("od_secret_rt_initial") && !loc.contains("azure-super-secret-xyz"),
        "redirect URL must never leak secrets: {loc}"
    );
    let opaque_tok = loc
        .split("token=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();

    // 4. Test mount with oauth_token -> succeeds + returns OneDrive quota
    let (s, _, test_od) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "kind": "onedrive",
            "options": {
                "oauth_token": opaque_tok,
                "auth_endpoint": base,
                "graph_endpoint": format!("{base}/v1.0")
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(test_od["ok"], true, "{test_od}");
    assert_eq!(test_od["space"]["total"], 1_000_000_000u64);

    // 5. Save mount -> client_secret & refresh_token encrypted at rest and masked in GET /api/mounts
    let (s, _, _) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "my_od",
            "kind": "onedrive",
            "options": {
                "oauth_token": opaque_tok,
                "auth_endpoint": base,
                "graph_endpoint": format!("{base}/v1.0")
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);

    let raw_db: String = sqlx::query_scalar("SELECT options FROM mounts WHERE name = 'my_od'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(!raw_db.contains("od_secret_rt_initial"));
    assert!(!raw_db.contains("azure-super-secret-xyz"));
    let db_map: HashMap<String, String> = serde_json::from_str(&raw_db).unwrap();
    assert!(is_encrypted(&db_map["refresh_token"]));
    assert!(is_encrypted(&db_map["client_secret"]));

    let (s, _, list) = req(&app, "GET", "/api/mounts", None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(!list.to_string().contains("od_secret_rt_initial"));
    assert!(!list.to_string().contains("azure-super-secret-xyz"));

    // 6. Health check triggers refresh_token rotation and persists encrypted rotated token!
    let (s, _, chk) = req(&app, "POST", "/api/mounts/my_od/check", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(chk["health_status"], "ok");
    assert_eq!(chk["space"]["total"], 1_000_000_000u64);
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let raw_db_after: String =
        sqlx::query_scalar("SELECT options FROM mounts WHERE name = 'my_od'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(
        !raw_db_after.contains("od_secret_rt_rot"),
        "rotated refresh_token must also be stored encrypted"
    );

    // 7. Regression: editing an existing OneDrive mount with a rotated client_id & client_secret
    // via OAuth must let oauth_token override the previously saved client_secret (even when the
    // follow-up test/save requests omit plaintext client_secret after stripping sessionStorage).
    let (s, _, started_v2) = req(
        &app,
        "POST",
        "/api/mounts/onedrive/oauth/start",
        Some(json!({
            "mount_name": "my_od",
            "client_id": "azure-app-id-2",
            "client_secret": "azure-new-secret-v2",
            "tenant": "common"
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{started_v2}");
    let state_v2 = started_v2["state"].as_str().unwrap();

    let cb_v2 = format!("/api/mounts/onedrive/callback?code=ms-auth-code-v2&state={state_v2}");
    let (s, hdrs_v2, _) = req(&app, "GET", &cb_v2, None).await;
    assert_eq!(s, StatusCode::FOUND);
    let loc_v2 = hdrs_v2.get(header::LOCATION).unwrap().to_str().unwrap();
    assert!(
        !loc_v2.contains("azure-new-secret-v2") && !loc_v2.contains("od_secret_rt_v2_initial"),
        "redirect URL must never leak rotated secrets: {loc_v2}"
    );
    let tok_v2 = loc_v2
        .split("token=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();

    // Test existing mount with omitted client_secret -> must use new client_secret from oauth_token
    // (mock rejects old secret with invalid_client).
    let (s, _, test_v2) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "name": "my_od",
            "kind": "onedrive",
            "options": {
                "oauth_token": tok_v2,
                "client_id": "azure-app-id-2",
                "auth_endpoint": base,
                "graph_endpoint": format!("{base}/v1.0")
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        test_v2["ok"], true,
        "test_mount must prefer new client_secret from oauth_token over old DB secret: {test_v2}"
    );

    // Save existing mount with omitted client_secret -> must persist new encrypted client_secret.
    let (s, _, save_v2) = req(
        &app,
        "POST",
        "/api/mounts",
        Some(json!({
            "name": "my_od",
            "kind": "onedrive",
            "options": {
                "oauth_token": tok_v2,
                "client_id": "azure-app-id-2",
                "auth_endpoint": base,
                "graph_endpoint": format!("{base}/v1.0")
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{save_v2}");

    let raw_db_v2: String = sqlx::query_scalar("SELECT options FROM mounts WHERE name = 'my_od'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(!raw_db_v2.contains("azure-new-secret-v2"));
    assert!(!raw_db_v2.contains("azure-super-secret-xyz"));
    assert!(!raw_db_v2.contains("od_secret_rt_v2_initial"));
    let db_map_v2: HashMap<String, String> = serde_json::from_str(&raw_db_v2).unwrap();
    assert!(is_encrypted(&db_map_v2["client_secret"]));
    assert!(is_encrypted(&db_map_v2["refresh_token"]));

    let saved_mount = state.vfs.get("my_od").expect("saved my_od mount");
    assert_eq!(saved_mount.cfg.options["client_id"], "azure-app-id-2");
    assert_eq!(
        saved_mount.cfg.options["client_secret"],
        "azure-new-secret-v2"
    );

    let (s, _, chk_v2) = req(&app, "POST", "/api/mounts/my_od/check", None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        chk_v2["health_status"], "ok",
        "health check must succeed with newly rotated client_secret: {chk_v2}"
    );

    // 8. PikPak captcha verification guidance surfaced cleanly in /api/mounts/test without leaking password.
    let (s, _, pp_test) = req(
        &app,
        "POST",
        "/api/mounts/test",
        Some(json!({
            "kind": "pikpak",
            "options": {
                "username": "u@example.com",
                "password": "PikPakSecretPassword99",
                "user_endpoint": base,
                "api_endpoint": base
            }
        })),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(pp_test["ok"], false);
    assert_eq!(pp_test["error_code"], "captcha_required");
    assert_eq!(
        pp_test["verification_url"],
        "https://verify.mypikpak.com/captcha?ticket=t123"
    );
    assert!(!pp_test.to_string().contains("PikPakSecretPassword99"));
}
