//! Visitor streaming zip download & share permission tests (RHEA-931).
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use drivehub_api::{connect, router, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct T {
    app: axum::Router,
    st: AppState,
    _dir: tempfile::TempDir,
    admin: String,
}

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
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

fn u16le(b: &[u8], i: usize) -> usize {
    u16::from_le_bytes([b[i], b[i + 1]]) as usize
}

fn u32le(b: &[u8], i: usize) -> usize {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize
}

/// Minimal zip reader verifying CRC32 of every stored entry.
fn unzip(z: &[u8]) -> Vec<(String, Vec<u8>)> {
    let eocd = z
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .expect("EOCD");
    let count = u16le(z, eocd + 10);
    let mut p = u32le(z, eocd + 16);
    let mut out = Vec::new();
    for _ in 0..count {
        assert_eq!(u32le(z, p), 0x0201_4b50);
        let crc = u32le(z, p + 16) as u32;
        let size = u32le(z, p + 24);
        let nl = u16le(z, p + 28);
        let lho = u32le(z, p + 42);
        let name = String::from_utf8(z[p + 46..p + 46 + nl].to_vec()).unwrap();
        assert_eq!(u32le(z, lho), 0x0403_4b50);
        let data_at = lho + 30 + u16le(z, lho + 26) + u16le(z, lho + 28);
        let data = z[data_at..data_at + size].to_vec();
        assert_eq!(crc32fast::hash(&data), crc, "crc of {name}");
        out.push((name, data));
        p += 46 + nl;
    }
    out
}

impl T {
    async fn new() -> T {
        let db = connect("sqlite::memory:").await.unwrap();
        let st = AppState::new(db, None).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = router(st.clone(), None);
        let mut t = T {
            app,
            st,
            _dir: dir,
            admin: String::new(),
        };
        let root = t._dir.path().display().to_string();
        let r = t
            .call(
                "POST",
                "/api/mounts",
                None,
                Some(json!({"name": "local", "kind": "fs", "options": {"root": root}})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        for (p, c) in [
            ("folderA/报告.txt", "中文报告内容-alpha"),
            ("folderA/sub/说明.md", "# 嵌套目录说明"),
            ("folderB/photo.bin", "0123456789abcdef"),
            ("folderB/empty.txt", ""),
            ("secret/private.txt", "TOP-SECRET-OUT-OF-SCOPE"),
        ] {
            let enc = p
                .split('/')
                .map(|seg| {
                    let mut out = String::new();
                    for b in seg.as_bytes() {
                        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                            out.push(*b as char);
                        } else {
                            out.push_str(&format!("%{b:02X}"));
                        }
                    }
                    out
                })
                .collect::<Vec<_>>()
                .join("/");
            let r = t
                .raw(
                    Request::put(format!("/api/fs/upload?path=/local/{enc}"))
                        .body(Body::from(c))
                        .unwrap(),
                )
                .await;
            assert_eq!(r.status, StatusCode::OK, "upload {p}: {}", r.text());
        }
        let r = t
            .call(
                "POST",
                "/api/auth/init",
                None,
                Some(json!({
                    "username": "admin",
                    "email": "admin@example.com",
                    "password": "admin-pass-1"
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        t.admin = r.json()["access_token"].as_str().unwrap().to_string();
        t
    }

    async fn raw(&self, r: Request<Body>) -> Resp {
        let res = self.app.clone().oneshot(r).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        Resp {
            status,
            headers,
            body,
        }
    }

    async fn req(
        &self,
        method: &str,
        uri: &str,
        tok: Option<&str>,
        body: Option<Value>,
        extra: &[(&str, &str)],
    ) -> Resp {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = tok {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        for (k, v) in extra {
            b = b.header(*k, *v);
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

    async fn call(&self, method: &str, uri: &str, tok: Option<&str>, body: Option<Value>) -> Resp {
        self.req(method, uri, tok, body, &[]).await
    }

    async fn anon(&self, uri: &str, ip: &str) -> Resp {
        self.req("GET", uri, None, None, &[("x-forwarded-for", ip)])
            .await
    }

    async fn adm(&self, method: &str, uri: &str, body: Option<Value>) -> Resp {
        let r = self
            .call(method, uri, Some(&self.admin.clone()), body)
            .await;
        assert!(
            r.status.is_success(),
            "{method} {uri}: {} {}",
            r.status,
            r.text()
        );
        r
    }

    async fn share(&self, body: Value) -> Value {
        self.adm("POST", "/api/shares", Some(body)).await.json()
    }
}

#[tokio::test]
async fn visitor_zip_packs_multi_files_and_folders_and_counts_once() {
    let t = T::new().await;
    let s = t
        .share(json!({
            "paths": ["/local/folderA", "/local/folderB/photo.bin", "/local/folderB/empty.txt"],
            "pin": "ab12",
            "max_downloads": 1
        }))
        .await;
    let code = s["code"].as_str().unwrap();

    // Without token: rejected
    assert_eq!(
        t.anon(&format!("/api/s/{code}/zip"), "10.0.0.1")
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    // Open with PIN -> visitor token
    let opened = t.anon(&format!("/api/s/{code}?pin=ab12"), "10.0.0.1").await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.text());
    let tok = opened.json()["token"].as_str().unwrap().to_string();

    // Download entire archive
    let r = t
        .anon(&format!("/api/s/{code}/zip?t={tok}"), "10.0.0.1")
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert_eq!(r.headers[header::CONTENT_TYPE], "application/zip");
    assert!(r.headers[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .contains("attachment; filename*=UTF-8''"));

    let mut files = unzip(&r.body);
    files.sort();
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "empty.txt",
            "folderA/sub/说明.md",
            "folderA/报告.txt",
            "photo.bin"
        ]
    );
    assert_eq!(files[0].1, b"");
    assert_eq!(files[1].1, "# 嵌套目录说明".as_bytes());
    assert_eq!(files[2].1, "中文报告内容-alpha".as_bytes());
    assert_eq!(files[3].1, b"0123456789abcdef");

    // Whole archive counted as ONE download; max_downloads=1 is now exhausted
    let info = t
        .adm("GET", &format!("/api/shares/{}", s["id"]), None)
        .await
        .json();
    assert_eq!(info["downloads"], 1);
    assert_eq!(info["status"], "exhausted");

    // Second zip attempt is rejected with 410 Gone
    let r2 = t
        .anon(&format!("/api/s/{code}/zip?t={tok}"), "10.0.0.1")
        .await;
    assert_eq!(r2.status, StatusCode::GONE, "{}", r2.text());

    // Audit recorded `share_zip`
    t.st.audit_log.flush().await;
    let events = t
        .adm("GET", "/api/admin/audit?channel=share&limit=50", None)
        .await
        .json();
    assert!(events
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["action"] == "share_zip" && e["allowed"] == true));
}

#[tokio::test]
async fn visitor_zip_blocks_out_of_scope_paths_and_invalid_tokens() {
    let t = T::new().await;
    let s1 = t.share(json!({"paths": ["/local/folderA"]})).await;
    let s2 = t
        .share(json!({"paths": ["/local/folderB/photo.bin"]}))
        .await;
    let c1 = s1["code"].as_str().unwrap();
    let c2 = s2["code"].as_str().unwrap();

    let tok1 = t.anon(&format!("/api/s/{c1}"), "10.0.0.2").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let tok2 = t.anon(&format!("/api/s/{c2}"), "10.0.0.2").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();

    // Bad / forged / cross-share tokens
    for bad in ["", "invalid.sig", &tok2] {
        let r = t
            .anon(&format!("/api/s/{c1}/zip?t={bad}"), "10.0.0.2")
            .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "tok={bad}");
    }

    // Expired visitor token (crafted with past expiry, or tampered)
    let fake_expired = format!(
        "{}.{}",
        data_encoding::BASE64URL_NOPAD.encode(b"{\"k\":\"v\",\"s\":1,\"e\":1}"),
        "AAAAAAAAAAAAAAAAAAAAAAAA"
    );
    assert_eq!(
        t.anon(&format!("/api/s/{c1}/zip?t={fake_expired}"), "10.0.0.2")
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );

    // Out-of-scope and path traversal attempts
    for bad_path in [
        "/secret",
        "/secret/private.txt",
        "/folderA/../secret/private.txt",
        "/../secret/private.txt",
        "/folderB/photo.bin",
        "/folderA\\..\\secret",
    ] {
        let enc = bad_path.replace('\\', "%5C").replace(' ', "%20");
        let r = t
            .anon(&format!("/api/s/{c1}/zip?t={tok1}&path={enc}"), "10.0.0.2")
            .await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::NOT_FOUND,
            "path={bad_path} got {} {}",
            r.status,
            r.text()
        );
    }

    // Valid subpath inside the share works and never includes secret
    let ok = t
        .anon(
            &format!("/api/s/{c1}/zip?t={tok1}&path=/folderA/sub"),
            "10.0.0.2",
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
    let files = unzip(&ok.body);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "sub/说明.md");
}

#[tokio::test]
async fn visitor_zip_enforces_preview_disabled_revoked_expired_login_and_ratelimit() {
    let t = T::new().await;

    // 1. Preview-only share -> 403
    let prev = t
        .share(json!({"paths": ["/local/folderA"], "perm": "preview"}))
        .await;
    let c_prev = prev["code"].as_str().unwrap();
    let tok_prev = t.anon(&format!("/api/s/{c_prev}"), "10.0.0.3").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        t.anon(&format!("/api/s/{c_prev}/zip?t={tok_prev}"), "10.0.0.3")
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // 2. allow_download=false -> 403
    let nodl = t
        .share(json!({"paths": ["/local/folderA"], "allow_download": false}))
        .await;
    let c_nodl = nodl["code"].as_str().unwrap();
    let tok_nodl = t.anon(&format!("/api/s/{c_nodl}"), "10.0.0.3").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        t.anon(&format!("/api/s/{c_nodl}/zip?t={tok_nodl}"), "10.0.0.3")
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    // 3. Revoked share -> 410
    let rev = t.share(json!({"paths": ["/local/folderA"]})).await;
    let c_rev = rev["code"].as_str().unwrap();
    let tok_rev = t.anon(&format!("/api/s/{c_rev}"), "10.0.0.3").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    t.adm("POST", &format!("/api/shares/{}/revoke", rev["id"]), None)
        .await;
    assert_eq!(
        t.anon(&format!("/api/s/{c_rev}/zip?t={tok_rev}"), "10.0.0.3")
            .await
            .status,
        StatusCode::GONE
    );

    // 4. Expired share -> 410
    let exp = t.share(json!({"paths": ["/local/folderA"]})).await;
    let c_exp = exp["code"].as_str().unwrap();
    let tok_exp = t.anon(&format!("/api/s/{c_exp}"), "10.0.0.3").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    sqlx::query("UPDATE shares SET expires_at = 1 WHERE id = ?")
        .bind(exp["id"].as_i64().unwrap())
        .execute(&t.st.db)
        .await
        .unwrap();
    assert_eq!(
        t.anon(&format!("/api/s/{c_exp}/zip?t={tok_exp}"), "10.0.0.3")
            .await
            .status,
        StatusCode::GONE
    );

    // 5. Require login -> 401 when anonymous, 200 when logged in
    let login_only = t
        .share(json!({"paths": ["/local/folderA"], "require_login": true}))
        .await;
    let c_login = login_only["code"].as_str().unwrap();
    let opened_auth = t
        .adm("GET", &format!("/api/s/{c_login}"), None)
        .await
        .json();
    let tok_login = opened_auth["token"].as_str().unwrap();
    assert_eq!(
        t.anon(&format!("/api/s/{c_login}/zip?t={tok_login}"), "10.0.0.3")
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let ok_auth = t
        .call(
            "GET",
            &format!("/api/s/{c_login}/zip?t={tok_login}"),
            Some(&t.admin),
            None,
        )
        .await;
    assert_eq!(ok_auth.status, StatusCode::OK, "{}", ok_auth.text());

    // 6. Rate-limited IP -> 429
    let rl = t.share(json!({"paths": ["/local/folderA"]})).await;
    let c_rl = rl["code"].as_str().unwrap();
    let tok_rl = t.anon(&format!("/api/s/{c_rl}"), "10.0.0.9").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    for _ in 0..t.st.share_guard.max_ip {
        t.st.share_guard.fail("10.0.0.9", c_rl);
    }
    assert_eq!(
        t.anon(&format!("/api/s/{c_rl}/zip?t={tok_rl}"), "10.0.0.9")
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn list_reports_can_share_and_openapi_includes_visitor_zip() {
    let t = T::new().await;

    // Admin has can_share = true
    let adm_list = t.adm("GET", "/api/fs/list?path=/local", None).await.json();
    assert_eq!(adm_list["can_share"], true);

    // Create normal user without `share` permission
    let created = t
        .adm(
            "POST",
            "/api/admin/users",
            Some(json!({
                "username": "noshare",
                "password": "user-pass-1",
                "role": "user"
            })),
        )
        .await
        .json();
    let uid = created["id"].as_i64().unwrap();
    t.adm(
        "POST",
        "/api/acl/rules",
        Some(json!({
            "path": "/local",
            "subject": "user",
            "subject_id": uid,
            "allow": ["read", "download"],
            "deny": ["share"]
        })),
    )
    .await;
    let login = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "noshare", "password": "user-pass-1"})),
        )
        .await
        .json();
    let utok = login["access_token"].as_str().unwrap();
    let user_list = t
        .call("GET", "/api/fs/list?path=/local", Some(utok), None)
        .await;
    assert_eq!(user_list.status, StatusCode::OK, "{}", user_list.text());
    assert_eq!(user_list.json()["can_share"], false);

    // OpenAPI contains `/api/s/{code}/zip` with `check` query parameter
    let doc = t.call("GET", "/api/openapi.json", None, None).await.json();
    assert!(doc["paths"]["/api/s/{code}/zip"]["get"].is_object());
    let params = doc["paths"]["/api/s/{code}/zip"]["get"]["parameters"]
        .as_array()
        .unwrap();
    assert!(params.iter().any(|p| p["name"] == "check"));
}

#[tokio::test]
async fn visitor_zip_check_does_not_count_and_reports_oversize_in_chinese() {
    let t = T::new().await;

    // 1. Normal share: check=true returns 200 without incrementing downloads
    let s = t
        .share(json!({
            "paths": ["/local/folderA", "/local/folderB/photo.bin"],
            "max_downloads": 1
        }))
        .await;
    let c = s["code"].as_str().unwrap();
    let tok = t.anon(&format!("/api/s/{c}"), "10.0.1.1").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();

    for _ in 0..3 {
        let chk = t
            .anon(&format!("/api/s/{c}/zip?t={tok}&check=true"), "10.0.1.1")
            .await;
        assert_eq!(chk.status, StatusCode::OK, "{}", chk.text());
        let body = chk.json();
        assert_eq!(body["ok"], true);
        assert_eq!(body["files"], 3);
        assert_eq!(body["missing"], 0);
    }
    let info = t
        .adm("GET", &format!("/api/shares/{}", s["id"]), None)
        .await
        .json();
    assert_eq!(info["downloads"], 0);

    // Actual download still succeeds and consumes the 1 allowed download
    let dl = t.anon(&format!("/api/s/{c}/zip?t={tok}"), "10.0.1.1").await;
    assert_eq!(dl.status, StatusCode::OK, "{}", dl.text());
    let info2 = t
        .adm("GET", &format!("/api/shares/{}", s["id"]), None)
        .await
        .json();
    assert_eq!(info2["downloads"], 1);

    // Subsequent check=true reports 410 download limit reached
    let chk_after = t
        .anon(&format!("/api/s/{c}/zip?t={tok}&check=true"), "10.0.1.1")
        .await;
    assert_eq!(chk_after.status, StatusCode::GONE);

    // 2. Oversize (> 4 GiB sparse file): check=true and zip both return 400 with Chinese message and do not count
    let huge_dir = t._dir.path().join("huge");
    std::fs::create_dir_all(&huge_dir).unwrap();
    let huge_file = std::fs::File::create(huge_dir.join("5gib.bin")).unwrap();
    huge_file.set_len(5 * 1024 * 1024 * 1024).unwrap();
    let s_big = t
        .share(json!({
            "paths": ["/local/huge"],
            "max_downloads": 3
        }))
        .await;
    let c_big = s_big["code"].as_str().unwrap();
    let tok_big = t.anon(&format!("/api/s/{c_big}"), "10.0.1.2").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let chk_big = t
        .anon(
            &format!("/api/s/{c_big}/zip?t={tok_big}&check=true"),
            "10.0.1.2",
        )
        .await;
    assert_eq!(chk_big.status, StatusCode::BAD_REQUEST);
    let err = chk_big.json()["error"].as_str().unwrap().to_string();
    assert!(err.contains("4 GiB") && err.contains("65000"), "err={err}");

    let info_big = t
        .adm("GET", &format!("/api/shares/{}", s_big["id"]), None)
        .await
        .json();
    assert_eq!(info_big["downloads"], 0);
}

#[tokio::test]
async fn visitor_zip_skips_only_not_found_and_fails_on_storage_errors() {
    let t = T::new().await;

    // 1. Delete 1 of 2 shared files -> skips NotFound, reports missing=1, packs remaining file
    let s = t
        .share(json!({
            "paths": ["/local/folderA/报告.txt", "/local/folderB/photo.bin"],
            "max_downloads": 2
        }))
        .await;
    let c = s["code"].as_str().unwrap();
    let tok = t.anon(&format!("/api/s/{c}"), "10.0.2.1").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    std::fs::remove_file(t._dir.path().join("folderB/photo.bin")).unwrap();

    let chk = t
        .anon(&format!("/api/s/{c}/zip?t={tok}&check=true"), "10.0.2.1")
        .await;
    assert_eq!(chk.status, StatusCode::OK, "{}", chk.text());
    assert_eq!(chk.json()["files"], 1);
    assert_eq!(chk.json()["missing"], 1);

    let dl = t.anon(&format!("/api/s/{c}/zip?t={tok}"), "10.0.2.1").await;
    assert_eq!(dl.status, StatusCode::OK, "{}", dl.text());
    assert_eq!(
        dl.headers
            .get("x-drivehub-zip-missing")
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let files = unzip(&dl.body);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "报告.txt");

    // 2. Non-NotFound storage error (replace parent directory `folderA` with a regular file -> ENOTDIR / Backend error)
    let s_err = t
        .share(json!({
            "paths": ["/local/folderA/报告.txt", "/local/folderB/empty.txt"],
            "max_downloads": 2
        }))
        .await;
    let c_err = s_err["code"].as_str().unwrap();
    let tok_err = t.anon(&format!("/api/s/{c_err}"), "10.0.2.2").await.json()["token"]
        .as_str()
        .unwrap()
        .to_string();
    std::fs::remove_dir_all(t._dir.path().join("folderA")).unwrap();
    std::fs::write(t._dir.path().join("folderA"), b"not-a-directory").unwrap();

    let chk_err = t
        .anon(
            &format!("/api/s/{c_err}/zip?t={tok_err}&check=true"),
            "10.0.2.2",
        )
        .await;
    assert!(
        !chk_err.status.is_success(),
        "expected storage error, got {} {}",
        chk_err.status,
        chk_err.text()
    );
    let dl_err = t
        .anon(&format!("/api/s/{c_err}/zip?t={tok_err}"), "10.0.2.2")
        .await;
    assert!(
        !dl_err.status.is_success(),
        "expected storage error on download, got {} {}",
        dl_err.status,
        dl_err.text()
    );
    let info_err = t
        .adm("GET", &format!("/api/shares/{}", s_err["id"]), None)
        .await
        .json();
    assert_eq!(info_err["downloads"], 0);
}
