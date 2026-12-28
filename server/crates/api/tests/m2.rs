//! M2 integration tests (DEPTAI-471/472/473): auth, registration toggle, rate limit, TOTP,
//! refresh/sessions/force logout, API tokens, app passwords, mail (log + fake SMTP),
//! mock OAuth (login, auto-link, explicit link), ACL deny + audit, quota, jail, gates,
//! and API vs WebDAV vs search permission consistency.
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use drivehub_api::auth::{totp_at, LogMailer, Mail, Mailer, OAuthProvider, SmtpConfig, SmtpMailer};
use drivehub_api::{connect, router, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;
use tower::ServiceExt;

struct T {
    app: axum::Router,
    st: AppState,
    outbox: Arc<LogMailer>,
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

fn b64(s: &str) -> String {
    data_encoding::BASE64.encode(s.as_bytes())
}

impl T {
    async fn new() -> T {
        let db = connect("sqlite::memory:").await.unwrap();
        let st = AppState::new(db, None).await.unwrap();
        let outbox = Arc::new(LogMailer::default());
        st.auth.set_mailer(outbox.clone());
        let dir = tempfile::tempdir().unwrap();
        let app = router(st.clone(), None);
        let mut t = T {
            app,
            st,
            outbox,
            _dir: dir,
            admin: String::new(),
        };
        // setup mode: mount + files created before init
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
            ("pub/a.txt", "alpha"),
            ("team/b.txt", "bravo"),
            ("secret/c.txt", "charlie"),
            ("pub/big.bin", "0123456789abcdef"),
        ] {
            let r = t
                .raw(
                    Request::put(format!("/api/fs/upload?path=/local/{p}"))
                        .body(Body::from(c))
                        .unwrap(),
                )
                .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text());
        }
        let r = t.call("POST", "/api/auth/init", None, Some(json!({"username": "admin", "email": "admin@example.com", "password": "admin-pass-1"}))).await;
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

    async fn login(&self, login: &str, pw: &str) -> Resp {
        self.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": login, "password": pw})),
        )
        .await
    }

    async fn user(&self, name: &str, role: &str) -> (i64, String) {
        let r = self.adm("POST", "/api/admin/users", Some(json!({"username": name, "email": format!("{name}@example.com"), "password": format!("{name}-pass-1"), "role": role}))).await;
        let id = r.json()["id"].as_i64().unwrap();
        let tok = self.login(name, &format!("{name}-pass-1")).await.json()["access_token"]
            .as_str()
            .unwrap()
            .to_string();
        (id, tok)
    }

    async fn dav(
        &self,
        method: &str,
        path: &str,
        basic: (&str, &str),
        body: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Resp {
        let mut b = Request::builder().method(method).uri(path).header(
            header::AUTHORIZATION,
            format!("Basic {}", b64(&format!("{}:{}", basic.0, basic.1))),
        );
        for (k, v) in extra {
            b = b.header(*k, *v);
        }
        self.raw(
            b.body(
                body.map(|s| Body::from(s.to_string()))
                    .unwrap_or_else(Body::empty),
            )
            .unwrap(),
        )
        .await
    }
}

fn dav_names(xml: &str, base: &str) -> BTreeSet<String> {
    xml.split("<D:href>")
        .skip(1)
        .filter_map(|s| s.split("</D:href>").next())
        .map(|h| h.trim_end_matches('/').to_string())
        .filter(|h| h != base.trim_end_matches('/'))
        .filter_map(|h| h.rsplit('/').next().map(String::from))
        .collect()
}

#[tokio::test]
async fn init_once_status_and_anonymous_denied() {
    let t = T::new().await;
    let r = t
        .call(
            "POST",
            "/api/auth/init",
            None,
            Some(json!({"username": "x", "password": "xxxxxxxxxx"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    let s = t.call("GET", "/api/auth/status", None, None).await.json();
    assert_eq!(s["initialized"], true);
    assert_eq!(s["open_registration"], false);
    assert_eq!(s["mail_transport"], "log");
    // anonymous after init: root listing empty, mount 401, admin APIs 401
    let r = t.call("GET", "/api/fs/list?path=/", None, None).await;
    assert_eq!(r.json()["total"], 0);
    assert_eq!(
        t.call("GET", "/api/fs/list?path=/local", None, None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.call("GET", "/api/mounts", None, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.call("GET", "/api/fs/list?path=/local", Some("garbage"), None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // admin sees everything
    let r = t.adm("GET", "/api/fs/list?path=/local", None).await;
    assert_eq!(r.json()["total"], 3);
    let me = t.adm("GET", "/api/auth/me", None).await.json();
    assert_eq!(me["role"], "admin");
}

#[tokio::test]
async fn registration_toggle_and_roles() {
    let t = T::new().await;
    let reg = json!({"email": "eve@example.com", "password": "eve-pass-123"});
    let r = t
        .call("POST", "/api/auth/register", None, Some(reg.clone()))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    t.adm(
        "PUT",
        "/api/admin/settings",
        Some(json!({"open_registration": true})),
    )
    .await;
    let r = t
        .call("POST", "/api/auth/register", None, Some(reg.clone()))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let tok = r.json()["tokens"]["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    let me = t.call("GET", "/api/auth/me", Some(&tok), None).await.json();
    assert_eq!(me["role"], "user");
    assert_eq!(me["username"], "eve");
    // duplicate
    assert_eq!(
        t.call("POST", "/api/auth/register", None, Some(reg))
            .await
            .status,
        StatusCode::CONFLICT
    );
    // non-admin can't touch admin APIs
    assert_eq!(
        t.call("GET", "/api/admin/users", Some(&tok), None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.call(
            "PUT",
            "/api/admin/settings",
            Some(&tok),
            Some(json!({"open_registration": false}))
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    // turn off again
    t.adm(
        "PUT",
        "/api/admin/settings",
        Some(json!({"open_registration": false})),
    )
    .await;
    let r = t
        .call(
            "POST",
            "/api/auth/register",
            None,
            Some(json!({"email": "z@example.com", "password": "zzzzzzzzzz"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // guest role is capped at read+download even with a broad grant
    let (gid, gtok) = t.user("gus", "guest").await;
    t.adm("POST", "/api/acl/rules", Some(json!({"path": "/local/team", "subject": "user", "subject_id": gid, "allow": ["upload", "delete"]}))).await;
    let e = t
        .call(
            "GET",
            "/api/acl/effective?path=/local/team",
            Some(&gtok),
            None,
        )
        .await
        .json();
    assert_eq!(e["permissions"], json!(["read", "download"]));
}

#[tokio::test]
async fn login_rate_limit() {
    let t = T::new().await;
    t.user("rita", "user").await;
    for _ in 0..5 {
        assert_eq!(
            t.login("rita", "wrong-password").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let r = t.login("rita", "rita-pass-1").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // other accounts unaffected
    assert_eq!(
        t.login("admin", "admin-pass-1").await.status,
        StatusCode::OK
    );
    let audit = t
        .adm("GET", "/api/admin/audit?denied=true&channel=auth", None)
        .await
        .json();
    assert!(audit.as_array().unwrap().len() >= 5);
}

#[tokio::test]
async fn totp_flow() {
    let t = T::new().await;
    let (_, tok) = t.user("tom", "user").await;
    let s = t
        .call("POST", "/api/auth/totp/setup", Some(&tok), None)
        .await
        .json();
    let secret = s["secret"].as_str().unwrap().to_string();
    assert!(s["otpauth_url"]
        .as_str()
        .unwrap()
        .starts_with("otpauth://totp/DriveHub:"));
    let bad = t
        .call(
            "POST",
            "/api/auth/totp/enable",
            Some(&tok),
            Some(json!({"code": "000000"})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let code = totp_at(&secret, now).unwrap();
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/totp/enable",
            Some(&tok),
            Some(json!({"code": code}))
        )
        .await
        .status,
        StatusCode::OK
    );
    let r = t.login("tom", "tom-pass-1").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.json()["totp_required"], true);
    let r = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "tom", "password": "tom-pass-1", "totp_code": "123456x"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = t.call("POST", "/api/auth/login", None, Some(json!({"login": "tom", "password": "tom-pass-1", "totp_code": totp_at(&secret, now).unwrap()}))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    // with TOTP on, the account password is refused for WebDAV Basic
    let r = t
        .dav(
            "PROPFIND",
            "/dav/",
            ("tom", "tom-pass-1"),
            None,
            &[("depth", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn refresh_sessions_force_logout() {
    let t = T::new().await;
    let (uid, _) = t.user("sam", "user").await;
    let a = t.login("sam", "sam-pass-1").await.json();
    let (at, rt) = (
        a["access_token"].as_str().unwrap().to_string(),
        a["refresh_token"].as_str().unwrap().to_string(),
    );
    let sess = t
        .call("GET", "/api/auth/sessions", Some(&at), None)
        .await
        .json();
    assert_eq!(sess.as_array().unwrap().len(), 2);
    let r = t
        .call(
            "POST",
            "/api/auth/refresh",
            None,
            Some(json!({"refresh_token": rt})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let rt2 = r.json()["refresh_token"].as_str().unwrap().to_string();
    // reuse of the rotated token → session revoked (theft detection)
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/refresh",
            None,
            Some(json!({"refresh_token": rt}))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/refresh",
            None,
            Some(json!({"refresh_token": rt2}))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&at), None).await.status,
        StatusCode::UNAUTHORIZED
    );
    // admin force logout
    let b = t.login("sam", "sam-pass-1").await.json();
    let bt = b["access_token"].as_str().unwrap().to_string();
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&bt), None).await.status,
        StatusCode::OK
    );
    let r = t
        .adm("POST", &format!("/api/admin/users/{uid}/logout"), None)
        .await;
    assert!(r.json()["revoked"].as_u64().unwrap() >= 1);
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&bt), None).await.status,
        StatusCode::UNAUTHORIZED
    );
    // logout (own session)
    let c = t.login("sam", "sam-pass-1").await.json();
    let ct = c["access_token"].as_str().unwrap().to_string();
    t.call("POST", "/api/auth/logout", Some(&ct), None).await;
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&ct), None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn api_tokens_and_app_passwords() {
    let t = T::new().await;
    let (_, tok) = t.user("pat", "user").await;
    let r = t
        .call(
            "POST",
            "/api/auth/tokens",
            Some(&tok),
            Some(json!({"name": "ci"})),
        )
        .await
        .json();
    let pat = r["token"].as_str().unwrap().to_string();
    assert!(pat.starts_with("dh_pat_"));
    let me = t.call("GET", "/api/auth/me", Some(&pat), None).await.json();
    assert_eq!(me["username"], "pat");
    assert_eq!(me["auth_via"], "api_token");
    // token works as WebDAV password
    assert_eq!(
        t.dav(
            "PROPFIND",
            "/dav/local/",
            ("pat", &pat),
            None,
            &[("depth", "1")]
        )
        .await
        .status
        .as_u16(),
        207
    );
    let ap = t
        .call(
            "POST",
            "/api/auth/app-passwords",
            Some(&tok),
            Some(json!({"name": "rclone"})),
        )
        .await
        .json();
    let app_pw = ap["password"].as_str().unwrap().to_string();
    assert_eq!(
        t.dav(
            "PROPFIND",
            "/dav/local/",
            ("pat", &app_pw),
            None,
            &[("depth", "1")]
        )
        .await
        .status
        .as_u16(),
        207
    );
    assert_eq!(
        t.dav(
            "PROPFIND",
            "/dav/local/",
            ("pat", "pat-pass-1"),
            None,
            &[("depth", "1")]
        )
        .await
        .status
        .as_u16(),
        207
    );
    assert_eq!(
        t.dav(
            "PROPFIND",
            "/dav/local/",
            ("pat", "nope-nope"),
            None,
            &[("depth", "1")]
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    // no creds → challenge
    let r = t
        .raw(
            Request::builder()
                .method("PROPFIND")
                .uri("/dav/")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.headers.get(header::WWW_AUTHENTICATE).is_some());
    // revoke both
    let id = ap["id"].as_i64().unwrap();
    t.call(
        "DELETE",
        &format!("/api/auth/app-passwords/{id}"),
        Some(&tok),
        None,
    )
    .await;
    assert_eq!(
        t.dav(
            "PROPFIND",
            "/dav/local/",
            ("pat", &app_pw),
            None,
            &[("depth", "1")]
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    let tid = r_id(
        &t.call("GET", "/api/auth/tokens", Some(&tok), None)
            .await
            .json(),
    );
    t.call(
        "DELETE",
        &format!("/api/auth/tokens/{tid}"),
        Some(&tok),
        None,
    )
    .await;
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&pat), None).await.status,
        StatusCode::UNAUTHORIZED
    );
}

fn r_id(v: &Value) -> i64 {
    v.as_array().unwrap()[0]["id"].as_i64().unwrap()
}

fn token_from_mail(m: &Mail) -> String {
    m.body.split("token: ").nth(1).unwrap().trim().to_string()
}

#[tokio::test]
async fn email_verification_and_password_reset() {
    let t = T::new().await;
    t.adm(
        "PUT",
        "/api/admin/settings",
        Some(json!({"open_registration": true, "require_email_verification": true})),
    )
    .await;
    let r = t
        .call(
            "POST",
            "/api/auth/register",
            None,
            Some(
                json!({"username": "vera", "email": "vera@example.com", "password": "vera-pass-1"}),
            ),
        )
        .await;
    assert_eq!(r.json()["verification_required"], true);
    assert_eq!(
        t.login("vera", "vera-pass-1").await.status,
        StatusCode::FORBIDDEN
    );
    let mail = t.outbox.outbox.lock().unwrap().last().cloned().unwrap();
    assert_eq!(mail.to, "vera@example.com");
    assert!(mail.body.contains("/#/verify?token="));
    let r = t
        .call(
            "POST",
            "/api/auth/email/verify",
            None,
            Some(json!({"token": token_from_mail(&mail)})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(t.login("vera", "vera-pass-1").await.status, StatusCode::OK);
    // token is single-use
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/email/verify",
            None,
            Some(json!({"token": token_from_mail(&mail)}))
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    // reset
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/password/forgot",
            None,
            Some(json!({"email": "nobody@example.com"}))
        )
        .await
        .status,
        StatusCode::OK
    );
    let n = t.outbox.outbox.lock().unwrap().len();
    t.call(
        "POST",
        "/api/auth/password/forgot",
        None,
        Some(json!({"email": "VERA@example.com"})),
    )
    .await;
    let mail = t.outbox.outbox.lock().unwrap().last().cloned().unwrap();
    assert_eq!(t.outbox.outbox.lock().unwrap().len(), n + 1);
    assert!(mail.body.contains("/#/reset?token="));
    let r = t
        .call(
            "POST",
            "/api/auth/password/reset",
            None,
            Some(json!({"token": token_from_mail(&mail), "new_password": "vera-new-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        t.login("vera", "vera-pass-1").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.login("vera", "vera-new-pass").await.status,
        StatusCode::OK
    );
}

/// Minimal fake SMTP server: proves the real lettre SMTP transport path end-to-end.
#[tokio::test]
async fn smtp_transport_against_fake_server() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let (r, mut w) = s.into_split();
        let mut r = BufReader::new(r);
        w.write_all(b"220 fake ESMTP\r\n").await.unwrap();
        let mut data = String::new();
        let mut in_data = false;
        let mut line = String::new();
        loop {
            line.clear();
            if r.read_line(&mut line).await.unwrap() == 0 {
                break;
            }
            if in_data {
                if line == ".\r\n" {
                    in_data = false;
                    w.write_all(b"250 queued\r\n").await.unwrap();
                } else {
                    data.push_str(&line);
                }
                continue;
            }
            let up = line.to_uppercase();
            let reply: &[u8] = if up.starts_with("EHLO") || up.starts_with("HELO") {
                b"250-fake\r\n250 OK\r\n"
            } else if up.starts_with("DATA") {
                in_data = true;
                b"354 go\r\n"
            } else if up.starts_with("QUIT") {
                w.write_all(b"221 bye\r\n").await.unwrap();
                break;
            } else {
                b"250 OK\r\n"
            };
            w.write_all(reply).await.unwrap();
        }
        data
    });
    let m = SmtpMailer {
        cfg: SmtpConfig {
            host: "127.0.0.1".into(),
            port,
            username: None,
            password: None,
            from: "DriveHub <noreply@example.com>".into(),
            security: "none".into(),
        },
    };
    m.send(Mail {
        to: "u@example.com".into(),
        subject: "Hello SMTP".into(),
        body: "token: abc".into(),
    })
    .await
    .unwrap();
    let data = server.await.unwrap();
    assert!(data.contains("Subject: Hello SMTP"), "{data}");
    assert!(data.contains("token: abc"));
}

/// Mock OAuth provider (authorization-code flow) served on a random local port.
async fn mock_oauth() -> String {
    use axum::routing::{get, post};
    let app = axum::Router::new()
        .route(
            "/token",
            post(|body: String| async move {
                if body.contains("code=good-gh") {
                    axum::Json(json!({"access_token": "gh-at", "token_type": "bearer"}))
                } else if body.contains("code=good-g") {
                    axum::Json(json!({"access_token": "g-at", "token_type": "bearer"}))
                } else {
                    axum::Json(json!({"error": "bad_verification_code"}))
                }
            }),
        )
        .route(
            "/user",
            get(|h: axum::http::HeaderMap| async move {
                let a = h
                    .get("authorization")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string();
                if a.ends_with("gh-at") {
                    axum::Json(json!({"id": 4242, "login": "octo", "email": null}))
                } else {
                    axum::Json(
                        json!({"sub": "g-1", "email": "OCTO@example.com", "email_verified": true}),
                    )
                }
            }),
        )
        .route(
            "/emails",
            get(|| async {
                axum::Json(
                    json!([{"email": "octo@example.com", "primary": true, "verified": true}]),
                )
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

fn provider(name: &str, base: &str, emails: bool) -> OAuthProvider {
    OAuthProvider {
        name: name.into(),
        client_id: format!("{name}-cid"),
        client_secret: "sec".into(),
        auth_url: format!("{base}/authorize"),
        token_url: format!("{base}/token"),
        userinfo_url: format!("{base}/user"),
        emails_url: emails.then(|| format!("{base}/emails")),
        scope: "email".into(),
    }
}

fn frag(loc: &str) -> Vec<(String, String)> {
    let f = loc.split("#/oauth?").nth(1).unwrap_or("");
    url::form_urlencoded::parse(f.as_bytes())
        .into_owned()
        .collect()
}

async fn oauth_round(t: &T, prov: &str, code: &str, tok: Option<&str>) -> Vec<(String, String)> {
    let start = if tok.is_some() {
        format!("/api/auth/oauth/{prov}/start?link=true&format=json")
    } else {
        format!("/api/auth/oauth/{prov}/start")
    };
    let r = t.call("GET", &start, tok, None).await;
    let url = if tok.is_some() {
        r.json()["url"].as_str().unwrap().to_string()
    } else {
        assert_eq!(r.status, StatusCode::SEE_OTHER);
        r.headers[header::LOCATION].to_str().unwrap().to_string()
    };
    let u = url::Url::parse(&url).unwrap();
    let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
    assert_eq!(q["client_id"], format!("{prov}-cid"));
    assert!(q["redirect_uri"].ends_with(&format!("/api/auth/oauth/{prov}/callback")));
    let r = t
        .raw(
            Request::get(format!(
                "/api/auth/oauth/{prov}/callback?code={code}&state={}",
                q["state"]
            ))
            .header("host", "dh.test")
            .body(Body::empty())
            .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    frag(r.headers[header::LOCATION].to_str().unwrap())
}

#[tokio::test]
async fn oauth_mock_login_autolink_and_explicit_link() {
    let t = T::new().await;
    let base = mock_oauth().await;
    t.st.auth
        .set_oauth_provider(provider("github", &base, true));
    t.st.auth
        .set_oauth_provider(provider("google", &base, false));
    let s = t.call("GET", "/api/auth/status", None, None).await.json();
    assert_eq!(s["oauth_providers"], json!(["github", "google"]));
    // unknown user + closed registration → error
    let f = oauth_round(&t, "github", "good-gh", None).await;
    assert_eq!(f[0].0, "error", "{f:?}");
    // bad code → error
    assert_eq!(oauth_round(&t, "github", "bad", None).await[0].0, "error");
    // invalid state → error
    let r = t
        .raw(
            Request::get("/api/auth/oauth/github/callback?code=good-gh&state=forged")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert!(r.headers[header::LOCATION]
        .to_str()
        .unwrap()
        .contains("error="));
    // existing local account with the same verified e-mail → auto-linked
    let (uid, tok) = t.user("octo", "user").await;
    let f = oauth_round(&t, "github", "good-gh", None).await;
    let at = &f
        .iter()
        .find(|(k, _)| k == "access_token")
        .expect("tokens")
        .1;
    let me = t.call("GET", "/api/auth/me", Some(at), None).await.json();
    assert_eq!(me["id"], uid);
    assert_eq!(me["identities"], json!(["github"]));
    // explicit link of a second login method while logged in
    let f = oauth_round(&t, "google", "good-g", Some(&tok)).await;
    assert_eq!(f[0], ("linked".to_string(), "google".to_string()));
    let ids = t
        .call("GET", "/api/auth/identities", Some(&tok), None)
        .await
        .json();
    assert_eq!(ids.as_array().unwrap().len(), 2);
    // google login now resolves to the same user
    let f = oauth_round(&t, "google", "good-g", None).await;
    let at = &f.iter().find(|(k, _)| k == "access_token").unwrap().1;
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(at), None).await.json()["id"],
        uid
    );
    // linking an identity owned by someone else is refused
    let (_, other) = t.user("mallory", "user").await;
    assert_eq!(
        oauth_round(&t, "google", "good-g", Some(&other)).await[0].0,
        "error"
    );
    // open registration → new OAuth-only user
    t.adm("DELETE", &format!("/api/admin/users/{uid}"), None)
        .await;
    t.adm(
        "PUT",
        "/api/admin/settings",
        Some(json!({"open_registration": true})),
    )
    .await;
    let f = oauth_round(&t, "github", "good-gh", None).await;
    let at = &f
        .iter()
        .find(|(k, _)| k == "access_token")
        .expect("new user")
        .1;
    let me = t.call("GET", "/api/auth/me", Some(at), None).await.json();
    assert_eq!(me["username"], "octo");
    assert_eq!(me["has_password"], false);
}

/// ACL setup shared by the deny / consistency tests.
async fn acl_world(t: &T) -> (i64, String, String) {
    let g = t
        .adm("POST", "/api/admin/groups", Some(json!({"name": "team"})))
        .await
        .json();
    let gid = g["id"].as_i64().unwrap();
    let (bid, btok) = t.user("bob", "user").await;
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bid}"),
        Some(json!({"groups": [gid]})),
    )
    .await;
    t.adm(
        "POST",
        "/api/acl/rules",
        Some(
            json!({"path": "/local/secret", "subject": "logged_in", "deny": ["read", "download"]}),
        ),
    )
    .await;
    t.adm("POST", "/api/acl/rules", Some(json!({"path": "/local/team", "subject": "group", "subject_id": gid, "allow": ["upload", "create", "edit", "rename", "move", "delete"]}))).await;
    let ap = t
        .call(
            "POST",
            "/api/auth/app-passwords",
            Some(&btok),
            Some(json!({"name": "dav"})),
        )
        .await
        .json();
    t.adm("POST", "/api/search/reindex", None).await;
    (bid, btok, ap["password"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn acl_deny_is_enforced_and_audited_on_api_and_webdav() {
    let t = T::new().await;
    let (_, tok, app) = acl_world(&t).await;
    // read denied on /local/secret
    assert_eq!(
        t.call("GET", "/api/fs/list?path=/local/secret", Some(&tok), None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.call(
            "GET",
            "/api/fs/download?path=/local/secret/c.txt",
            Some(&tok),
            None
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.dav("GET", "/dav/local/secret/c.txt", ("bob", &app), None, &[])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.dav(
            "PROPFIND",
            "/dav/local/secret/",
            ("bob", &app),
            None,
            &[("depth", "1")]
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    // upload denied on /local/pub (read-only for users)
    let r = t
        .raw(
            Request::put("/api/fs/upload?path=/local/pub/x.txt")
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::from("x"))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        t.dav("PUT", "/dav/local/pub/x.txt", ("bob", &app), Some("x"), &[])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.dav("DELETE", "/dav/local/pub/a.txt", ("bob", &app), None, &[])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.dav("MKCOL", "/dav/local/pub/newdir", ("bob", &app), None, &[])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.call(
            "POST",
            "/api/fs/delete",
            Some(&tok),
            Some(json!({"path": "/local/pub/a.txt"}))
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    // allowed in team: upload, mkdir, rename, delete — via both entries
    let r = t
        .raw(
            Request::put("/api/fs/upload?path=/local/team/api.txt")
                .header("authorization", format!("Bearer {tok}"))
                .body(Body::from("api"))
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    assert!(t
        .dav(
            "PUT",
            "/dav/local/team/dav.txt",
            ("bob", &app),
            Some("hello dav"),
            &[]
        )
        .await
        .status
        .is_success());
    assert_eq!(
        t.dav("MKCOL", "/dav/local/team/sub", ("bob", &app), None, &[])
            .await
            .status,
        StatusCode::CREATED
    );
    assert!(t
        .dav(
            "MOVE",
            "/dav/local/team/dav.txt",
            ("bob", &app),
            None,
            &[("destination", "/dav/local/team/sub/moved.txt")]
        )
        .await
        .status
        .is_success());
    let r = t
        .dav(
            "GET",
            "/dav/local/team/sub/moved.txt",
            ("bob", &app),
            None,
            &[],
        )
        .await;
    assert_eq!(r.text(), "hello dav");
    // Range over WebDAV
    let r = t
        .dav(
            "GET",
            "/dav/local/pub/big.bin",
            ("bob", &app),
            None,
            &[("range", "bytes=4-7")],
        )
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.text(), "4567");
    assert!(t
        .dav(
            "DELETE",
            "/dav/local/team/sub/moved.txt",
            ("bob", &app),
            None,
            &[]
        )
        .await
        .status
        .is_success());
    // audit: denials from both channels
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let a = t
        .adm("GET", "/api/admin/audit?denied=true&limit=200", None)
        .await
        .json();
    let chans: BTreeSet<String> = a
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["username"] == "bob")
        .map(|e| e["channel"].as_str().unwrap().to_string())
        .collect();
    assert!(
        chans.contains("api") && chans.contains("webdav"),
        "{chans:?}"
    );
    let ok = t
        .adm("GET", "/api/admin/audit?channel=webdav&limit=200", None)
        .await
        .json();
    assert!(ok
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["allowed"] == true && e["action"] == "upload"));
}

/// Same user ⇒ identical visibility/permissions through API, WebDAV and search.
#[tokio::test]
async fn permissions_consistent_across_api_webdav_search() {
    let t = T::new().await;
    let (_, tok, app) = acl_world(&t).await;
    for dir in ["/local", "/local/pub", "/local/team"] {
        let api: BTreeSet<String> = t
            .call("GET", &format!("/api/fs/list?path={dir}"), Some(&tok), None)
            .await
            .json()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap().to_string())
            .collect();
        let r = t
            .dav(
                "PROPFIND",
                &format!("/dav{dir}/"),
                ("bob", &app),
                None,
                &[("depth", "1")],
            )
            .await;
        assert_eq!(r.status.as_u16(), 207);
        let dav = dav_names(&r.text(), &format!("/dav{dir}"));
        assert_eq!(api, dav, "listing mismatch in {dir}");
    }
    let root: BTreeSet<String> = t
        .call("GET", "/api/fs/list?path=/local", Some(&tok), None)
        .await
        .json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        root,
        ["pub", "team"].iter().map(|s| s.to_string()).collect()
    );
    // search shows exactly the readable files
    let s = t
        .call("GET", "/api/search?q=ext:txt", Some(&tok), None)
        .await
        .json();
    let found: BTreeSet<String> = s["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["path"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        found,
        ["/local/pub/a.txt", "/local/team/b.txt"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    );
    assert_eq!(s["total"], 2);
    let s = t.adm("GET", "/api/search?q=ext:txt", None).await.json();
    assert_eq!(s["total"], 3);
    // per-file: effective READ/DOWNLOAD ⇔ API download ⇔ WebDAV GET
    for f in [
        "/local/pub/a.txt",
        "/local/team/b.txt",
        "/local/secret/c.txt",
    ] {
        let e = t
            .call(
                "GET",
                &format!("/api/acl/effective?path={f}"),
                Some(&tok),
                None,
            )
            .await
            .json();
        let can = e["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "download");
        let api = t
            .call(
                "GET",
                &format!("/api/fs/download?path={f}"),
                Some(&tok),
                None,
            )
            .await
            .status
            == StatusCode::OK;
        let dav = t
            .dav("GET", &format!("/dav{f}"), ("bob", &app), None, &[])
            .await
            .status
            == StatusCode::OK;
        let srch = found.contains(f);
        assert_eq!((can, api, dav, srch), (can, can, can, can), "{f}");
    }
    // admin effective viewer for another user explains the decision
    let bob = t
        .adm("GET", "/api/admin/users", None)
        .await
        .json()
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "bob")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let e = t
        .adm(
            "GET",
            &format!("/api/acl/effective?path=/local/secret/c.txt&user_id={bob}"),
            None,
        )
        .await
        .json();
    assert_eq!(e["permissions"], json!([]));
    assert_eq!(e["trace"].as_array().unwrap().len(), 2);
    // a user may not inspect others
    assert_eq!(
        t.call(
            "GET",
            "/api/acl/effective?path=/local&user_id=1",
            Some(&tok),
            None
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn quota_jail_visible_mounts_and_password_gate() {
    let t = T::new().await;
    let (_, tok, _) = acl_world(&t).await;
    let bob = 2;
    // quota
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bob}"),
        Some(json!({"quota_bytes": 8})),
    )
    .await;
    let up = |p: &str, data: &'static str| {
        Request::put(format!("/api/fs/upload?path={p}"))
            .header("authorization", format!("Bearer {tok}"))
            .header("content-length", data.len())
            .body(Body::from(data))
            .unwrap()
    };
    assert_eq!(
        t.raw(up("/local/team/q1.txt", "12345")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        t.raw(up("/local/team/q2.txt", "12345")).await.status,
        StatusCode::INSUFFICIENT_STORAGE
    );
    let me = t.call("GET", "/api/auth/me", Some(&tok), None).await.json();
    assert_eq!(me["used_bytes"], 5);
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bob}"),
        Some(json!({"quota_bytes": -1})),
    )
    .await;
    // jail: bob's root becomes /local/team
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bob}"),
        Some(json!({"root_path": "/local/team"})),
    )
    .await;
    let l = t
        .call("GET", "/api/fs/list?path=/", Some(&tok), None)
        .await
        .json();
    let names: BTreeSet<String> = l["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["path"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains("/b.txt"), "{names:?}");
    let s = t
        .call("GET", "/api/search?q=ext:txt", Some(&tok), None)
        .await
        .json();
    assert!(s["hits"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| !h["path"].as_str().unwrap().starts_with("/local")));
    assert_eq!(
        t.call("GET", "/api/fs/download?path=/b.txt", Some(&tok), None)
            .await
            .text(),
        "bravo"
    );
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bob}"),
        Some(json!({"root_path": "/"})),
    )
    .await;
    // visible mounts
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bob}"),
        Some(json!({"visible_mounts": ["other"]})),
    )
    .await;
    assert_eq!(
        t.call("GET", "/api/fs/list?path=/", Some(&tok), None)
            .await
            .json()["total"],
        0
    );
    assert_eq!(
        t.call("GET", "/api/fs/list?path=/local", Some(&tok), None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bob}"),
        Some(json!({"clear_visible_mounts": true})),
    )
    .await;
    // password gate on /local/pub (+ anonymous may read with the password)
    t.adm(
        "PUT",
        "/api/acl/gates",
        Some(json!({"path": "/local/pub", "modes": ["password"], "password": "open-sesame"})),
    )
    .await;
    t.adm(
        "POST",
        "/api/acl/rules",
        Some(json!({"path": "/local/pub", "subject": "anonymous", "allow": ["read", "download"]})),
    )
    .await;
    assert_eq!(
        t.call("GET", "/api/fs/list?path=/local/pub", Some(&tok), None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let r = t
        .raw(
            Request::get("/api/fs/list?path=/local/pub")
                .header("authorization", format!("Bearer {tok}"))
                .header("x-drivehub-path-password", "open-sesame")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = t
        .raw(
            Request::get("/api/fs/download?path=/local/pub/a.txt&path_password=open-sesame")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(r.text(), "alpha");
    assert_eq!(
        t.call("GET", "/api/fs/download?path=/local/pub/a.txt", None, None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // combine modes: logged-in OR password
    t.adm(
        "PUT",
        "/api/acl/gates",
        Some(json!({"path": "/local/pub", "modes": ["logged_in", "password"]})),
    )
    .await;
    assert_eq!(
        t.call("GET", "/api/fs/list?path=/local/pub", Some(&tok), None)
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn roles_crud_and_assignment_grant_permissions() {
    let t = T::new().await;
    // builtin roles are seeded
    let roles = t.adm("GET", "/api/admin/roles", None).await.json();
    let names: Vec<_> = roles
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"viewer".into()) && names.contains(&"manager".into()));
    // create / update / conflict
    let r = t
        .adm(
            "POST",
            "/api/admin/roles",
            Some(json!({"name": "uploader", "permissions": ["read", "upload"]})),
        )
        .await
        .json();
    let rid = r["id"].as_i64().unwrap();
    assert_eq!(
        t.call(
            "POST",
            "/api/admin/roles",
            Some(&t.admin.clone()),
            Some(json!({"name": "uploader"}))
        )
        .await
        .status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        t.call(
            "POST",
            "/api/admin/roles",
            Some(&t.admin.clone()),
            Some(json!({"name": "x", "permissions": ["fly"]}))
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    // bob has no access to /local/team beyond the default logged_in read; deny upload by default
    let (bid, btok) = t.user("bob", "user").await;
    let up = |tok: String, p: &'static str| {
        let t = &t;
        async move {
            t.raw(
                Request::put(format!("/api/fs/upload?path=/local/team/{p}"))
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .body(Body::from("x"))
                    .unwrap(),
            )
            .await
            .status
        }
    };
    assert_eq!(up(btok.clone(), "u1.txt").await, StatusCode::FORBIDDEN);
    // assign role directly to the user
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{bid}"),
        Some(json!({"roles": [rid]})),
    )
    .await;
    assert_eq!(up(btok.clone(), "u1.txt").await, StatusCode::OK);
    let u = t.adm("GET", "/api/admin/users", None).await.json();
    let bob = u
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == bid)
        .unwrap()
        .clone();
    assert_eq!(bob["roles"][0]["name"], "uploader");
    // an explicit deny rule deeper still wins over the role
    t.adm("POST", "/api/acl/rules", Some(json!({"path": "/local/team", "subject": "user", "subject_id": bid, "deny": ["upload"]}))).await;
    assert_eq!(up(btok.clone(), "u2.txt").await, StatusCode::FORBIDDEN);
    // synthetic role rules are not listed as ACL rules
    let rules = t.adm("GET", "/api/acl/rules", None).await.json();
    assert!(rules
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["id"].as_i64().unwrap() > 0));
    // group role: carol via group
    let g = t
        .adm("POST", "/api/admin/groups", Some(json!({"name": "ops"})))
        .await
        .json();
    let gid = g["id"].as_i64().unwrap();
    let (cid, ctok) = t.user("carol", "user").await;
    assert_eq!(up(ctok.clone(), "c1.txt").await, StatusCode::FORBIDDEN);
    let g = t
        .adm(
            "PATCH",
            &format!("/api/admin/groups/{gid}"),
            Some(json!({"name": "ops2", "members": [cid], "roles": [rid]})),
        )
        .await
        .json();
    assert_eq!(g["name"], "ops2");
    assert_eq!(g["members"], 1);
    assert_eq!(g["roles"][0]["id"], rid);
    assert_eq!(up(ctok.clone(), "c1.txt").await, StatusCode::OK);
    // update role permissions removes the grant
    t.adm(
        "PATCH",
        &format!("/api/admin/roles/{rid}"),
        Some(json!({"name": "uploader", "permissions": ["read"]})),
    )
    .await;
    assert_eq!(up(ctok.clone(), "c2.txt").await, StatusCode::FORBIDDEN);
    // builtin role keeps its name
    let vid = roles
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "viewer")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let v = t
        .adm(
            "PATCH",
            &format!("/api/admin/roles/{vid}"),
            Some(json!({"name": "renamed", "permissions": ["read"]})),
        )
        .await
        .json();
    assert_eq!(v["name"], "viewer");
    // delete role clears assignments; non-admin is refused
    assert_eq!(
        t.call("GET", "/api/admin/roles", Some(&btok), None)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    t.adm("DELETE", &format!("/api/admin/roles/{rid}"), None)
        .await;
    let g = t.adm("GET", "/api/admin/groups", None).await.json();
    assert_eq!(g[0]["roles"].as_array().unwrap().len(), 0);
}

// ------------------------------------------------------------------ TOTP recovery codes (RHEA-792)

async fn enable_totp_for(t: &T, tok: &str) -> (String, Vec<String>) {
    let s = t
        .call("POST", "/api/auth/totp/setup", Some(tok), None)
        .await;
    assert_eq!(s.status, StatusCode::OK, "{}", s.text());
    let secret = s.json()["secret"].as_str().unwrap().to_string();
    let now = drivehub_api::auth::now();
    let code = totp_at(&secret, now).unwrap();
    let en = t
        .call(
            "POST",
            "/api/auth/totp/enable",
            Some(tok),
            Some(json!({"code": code})),
        )
        .await;
    assert_eq!(en.status, StatusCode::OK, "{}", en.text());
    let body = en.json();
    assert_eq!(body["ok"], true);
    let codes: Vec<String> = body["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    (secret, codes)
}

#[tokio::test]
async fn totp_recovery_codes_lifecycle_login_oauth_audit_and_exhaustion() {
    let t = T::new().await;
    let base = mock_oauth().await;
    t.st.auth
        .set_oauth_provider(provider("github", &base, true));

    let (octo_id, octo_tok) = t.user("octo", "user").await;
    let (_bob_id, bob_tok) = t.user("bob", "user").await;

    // Before TOTP enabled: remaining/total are 0.
    let me0 = t
        .call("GET", "/api/auth/me", Some(&octo_tok), None)
        .await
        .json();
    assert_eq!(me0["totp_enabled"], false);
    assert_eq!(me0["totp_recovery_codes_remaining"], 0);
    assert_eq!(me0["totp_recovery_codes_total"], 0);

    // Enable TOTP for octo and bob.
    let (octo_secret, octo_codes) = enable_totp_for(&t, &octo_tok).await;
    let (_bob_secret, _bob_codes) = enable_totp_for(&t, &bob_tok).await;
    assert_eq!(octo_codes.len(), 10);
    assert_eq!(
        octo_codes.iter().collect::<BTreeSet<_>>().len(),
        10,
        "all 10 recovery codes must be distinct"
    );
    for c in &octo_codes {
        assert_eq!(c.len(), 19, "expected XXXX-XXXX-XXXX-XXXX: {c}");
        assert!(!c.contains(['0', '1', 'I', 'O']), "confusable char in {c}");
    }

    // Plaintext cannot be fetched again via enable / me / status.
    let again = t
        .call(
            "POST",
            "/api/auth/totp/enable",
            Some(&octo_tok),
            Some(json!({"code": totp_at(&octo_secret, drivehub_api::auth::now()).unwrap()})),
        )
        .await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST);

    let me = t.call("GET", "/api/auth/me", Some(&octo_tok), None).await;
    let me_text = me.text();
    let me_json = me.json();
    assert_eq!(me_json["totp_enabled"], true);
    assert_eq!(me_json["totp_recovery_codes_remaining"], 10);
    assert_eq!(me_json["totp_recovery_codes_total"], 10);
    let st_resp = t
        .call("GET", "/api/auth/status", Some(&octo_tok), None)
        .await;
    assert_eq!(st_resp.json()["me"]["totp_recovery_codes_remaining"], 10);
    for c in &octo_codes {
        assert!(!me_text.contains(c));
        assert!(!st_resp.text().contains(c));
    }

    // Valid recovery code with WRONG password must fail AND not consume the code.
    let bad_pw = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "octo",
                "password": "wrong-password",
                "recovery_code": octo_codes[0]
            })),
        )
        .await;
    assert_eq!(bad_pw.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&octo_tok), None)
            .await
            .json()["totp_recovery_codes_remaining"],
        10
    );

    // Cross-user isolation: bob cannot log in with octo's recovery code.
    let cross = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "bob",
                "password": "bob-pass-1",
                "recovery_code": octo_codes[0]
            })),
        )
        .await;
    assert_eq!(cross.status, StatusCode::UNAUTHORIZED);

    // Password login using recovery code with lowercase + spaces + no hyphens succeeds.
    let formatted_variant = format!("  {}  ", octo_codes[0].to_lowercase().replace('-', " "));
    let ok_login = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "octo",
                "password": "octo-pass-1",
                "recovery_code": formatted_variant
            })),
        )
        .await;
    assert_eq!(ok_login.status, StatusCode::OK, "{}", ok_login.text());
    assert!(ok_login.json()["access_token"].as_str().is_some());

    // Reusing the same recovery code fails with identical status/body to a nonexistent code.
    let reuse = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "octo",
                "password": "octo-pass-1",
                "recovery_code": octo_codes[0]
            })),
        )
        .await;
    let fake = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "octo",
                "password": "octo-pass-1",
                "recovery_code": "2222-3333-4444-5555"
            })),
        )
        .await;
    assert_eq!(reuse.status, StatusCode::UNAUTHORIZED);
    assert_eq!(fake.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        reuse.text(),
        fake.text(),
        "must not leak whether recovery code is used vs nonexistent"
    );

    // OAuth login second step with recovery code succeeds (and legacy TOTP `code` still works).
    let f = oauth_round(&t, "github", "good-gh", None).await;
    assert_eq!(f[0].0, "totp_ticket", "{f:?}");
    let ticket = f[0].1.clone();
    // Reuse of already-used code on OAuth ticket fails identically to nonexistent code.
    let oauth_reuse = t
        .call(
            "POST",
            "/api/auth/login/totp",
            None,
            Some(json!({"ticket": ticket, "recovery_code": octo_codes[0]})),
        )
        .await;
    let oauth_fake = t
        .call(
            "POST",
            "/api/auth/login/totp",
            None,
            Some(json!({"ticket": ticket, "recovery_code": "2222-3333-4444-5555"})),
        )
        .await;
    assert_eq!(oauth_reuse.status, StatusCode::UNAUTHORIZED);
    assert_eq!(oauth_fake.status, StatusCode::UNAUTHORIZED);
    assert_eq!(oauth_reuse.text(), oauth_fake.text());

    let oauth_ok = t
        .call(
            "POST",
            "/api/auth/login/totp",
            None,
            Some(json!({
                "ticket": ticket,
                "recovery_code": octo_codes[1].replace('-', "")
            })),
        )
        .await;
    assert_eq!(oauth_ok.status, StatusCode::OK, "{}", oauth_ok.text());

    // Legacy OAuth TOTP `code` path still works untouched.
    let f2 = oauth_round(&t, "github", "good-gh", None).await;
    let ticket2 = f2[0].1.clone();
    let oauth_totp = t
        .call(
            "POST",
            "/api/auth/login/totp",
            None,
            Some(json!({
                "ticket": ticket2,
                "code": totp_at(&octo_secret, drivehub_api::auth::now()).unwrap()
            })),
        )
        .await;
    assert_eq!(oauth_totp.status, StatusCode::OK, "{}", oauth_totp.text());

    // Consume the remaining 8 codes to verify exhaustion state and audit event.
    for c in &octo_codes[2..] {
        let r = t
            .call(
                "POST",
                "/api/auth/login",
                None,
                Some(json!({
                    "login": "octo",
                    "password": "octo-pass-1",
                    "recovery_code": c
                })),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    }
    let me_empty = t
        .call("GET", "/api/auth/me", Some(&octo_tok), None)
        .await
        .json();
    assert_eq!(me_empty["totp_recovery_codes_remaining"], 0);
    assert_eq!(me_empty["totp_recovery_codes_total"], 10);

    // Flush audit log and inspect both DB tables for plaintext/hash leaks.
    t.st.audit_log.flush().await;
    let stored_hashes: Vec<String> =
        sqlx::query_scalar("SELECT code_hash FROM totp_recovery_codes WHERE user_id = ?")
            .bind(octo_id)
            .fetch_all(&t.st.db)
            .await
            .unwrap();
    assert_eq!(stored_hashes.len(), 10);
    let audit_rows: Vec<(String, String)> =
        sqlx::query_as("SELECT action, detail FROM audit_log WHERE channel = 'auth'")
            .fetch_all(&t.st.db)
            .await
            .unwrap();
    assert!(
        audit_rows.iter().any(|(a, _)| a == "totp_recovery_login"),
        "expected totp_recovery_login in audit_log: {audit_rows:?}"
    );
    assert!(
        audit_rows
            .iter()
            .any(|(a, _)| a == "totp_recovery_exhausted"),
        "expected totp_recovery_exhausted in audit_log: {audit_rows:?}"
    );
    for c in &octo_codes {
        let norm = drivehub_api::auth::normalize_recovery_code(c);
        for h in &stored_hashes {
            assert!(!h.contains(c), "plaintext found in totp_recovery_codes");
            assert!(!h.contains(&norm), "normalized plaintext found in DB");
        }
        for (_, detail) in &audit_rows {
            assert!(!detail.contains(c), "plaintext leaked to audit_log");
            assert!(
                !detail.contains(&norm),
                "normalized code leaked to audit_log"
            );
        }
    }
    for h in &stored_hashes {
        for (_, detail) in &audit_rows {
            assert!(!detail.contains(h), "code_hash leaked to audit_log");
        }
    }
}

#[tokio::test]
async fn totp_recovery_codes_concurrent_single_use() {
    // Use a real file-backed SQLite WAL database so multiple pool connections race concurrently.
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("concurrent.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    let db = connect(&url).await.unwrap();
    let st = AppState::new(db, Some(dir.path())).await.unwrap();
    let app = router(st.clone(), None);

    let call = |app: axum::Router,
                method: &'static str,
                uri: &'static str,
                tok: Option<String>,
                body: Option<Value>| async move {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = tok {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let res = app
            .oneshot(
                b.body(
                    body.map(|v| Body::from(v.to_string()))
                        .unwrap_or_else(Body::empty),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    };

    let (s, init_j) = call(
        app.clone(),
        "POST",
        "/api/auth/init",
        None,
        Some(json!({"username": "race", "email": "race@example.com", "password": "race-pass-123"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let tok = init_j["access_token"].as_str().unwrap().to_string();

    let (_, setup_j) = call(
        app.clone(),
        "POST",
        "/api/auth/totp/setup",
        Some(tok.clone()),
        None,
    )
    .await;
    let secret = setup_j["secret"].as_str().unwrap().to_string();
    let code = totp_at(&secret, drivehub_api::auth::now()).unwrap();
    let (s, en_j) = call(
        app.clone(),
        "POST",
        "/api/auth/totp/enable",
        Some(tok.clone()),
        Some(json!({"code": code})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let target_code = en_j["recovery_codes"][0].as_str().unwrap().to_string();

    // Raise IP/account rate limit only for this concurrency burst? No: 16 concurrent calls
    // may hit 401 or 429 for losers, but strictly ONE must succeed with 200 and zero 500s!
    let mut futs = Vec::new();
    for _ in 0..16 {
        let app_c = app.clone();
        let rc = target_code.clone();
        futs.push(tokio::spawn(async move {
            call(
                app_c,
                "POST",
                "/api/auth/login",
                None,
                Some(json!({
                    "login": "race",
                    "password": "race-pass-123",
                    "recovery_code": rc
                })),
            )
            .await
            .0
        }));
    }
    let mut ok_count = 0;
    let mut rejected_count = 0;
    for f in futs {
        let status = f.await.unwrap();
        match status {
            StatusCode::OK => ok_count += 1,
            StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS => rejected_count += 1,
            other => panic!("unexpected status under concurrent recovery login: {other}"),
        }
    }
    assert_eq!(
        ok_count, 1,
        "exactly one concurrent request may consume a recovery code"
    );
    assert_eq!(rejected_count, 15);

    let (_, me_j) = call(app.clone(), "GET", "/api/auth/me", Some(tok), None).await;
    assert_eq!(me_j["totp_recovery_codes_remaining"], 9);
}

#[tokio::test]
async fn totp_recovery_codes_rate_limit_no_bypass() {
    let t = T::new().await;
    let base = mock_oauth().await;
    t.st.auth
        .set_oauth_provider(provider("github", &base, true));

    // Password login: alternating TOTP and recovery code failures cannot bypass 429.
    let (_, tok) = t.user("lim", "user").await;
    let (secret, codes) = enable_totp_for(&t, &tok).await;
    for i in 0..5 {
        let body = if i % 2 == 0 {
            json!({"login": "lim", "password": "lim-pass-1", "totp_code": "000000"})
        } else {
            json!({"login": "lim", "password": "lim-pass-1", "recovery_code": "2222-3333-4444-5555"})
        };
        assert_eq!(
            t.call("POST", "/api/auth/login", None, Some(body))
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
    // 6th attempt with a VALID recovery code is blocked (429) and code is NOT consumed.
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "lim", "password": "lim-pass-1", "recovery_code": codes[0]}))
        )
        .await
        .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Switching back to a VALID TOTP code is ALSO blocked (429).
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "lim",
                "password": "lim-pass-1",
                "totp_code": totp_at(&secret, drivehub_api::auth::now()).unwrap()
            }))
        )
        .await
        .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Valid code was not burned while rate limited.
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&tok), None).await.json()
            ["totp_recovery_codes_remaining"],
        10
    );

    // OAuth login/totp: alternating TOTP and recovery code failures also hits 429.
    let (_, otok) = t.user("octo", "user").await;
    let (osecret, ocodes) = enable_totp_for(&t, &otok).await;
    let f = oauth_round(&t, "github", "good-gh", None).await;
    let ticket = f[0].1.clone();
    for i in 0..5 {
        let body = if i % 2 == 0 {
            json!({"ticket": ticket, "recovery_code": "2222-3333-4444-5555"})
        } else {
            json!({"ticket": ticket, "code": "000000"})
        };
        assert_eq!(
            t.call("POST", "/api/auth/login/totp", None, Some(body))
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login/totp",
            None,
            Some(json!({"ticket": ticket, "recovery_code": ocodes[0]}))
        )
        .await
        .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login/totp",
            None,
            Some(json!({"ticket": ticket, "code": totp_at(&osecret, drivehub_api::auth::now()).unwrap()}))
        )
        .await
        .status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn totp_recovery_codes_regenerate_disable_admin_reset_and_delete() {
    let t = T::new().await;
    let (uid, tok) = t.user("regen", "user").await;

    // Cannot regenerate before TOTP is enabled.
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/totp/recovery-codes/regenerate",
            Some(&tok),
            Some(json!({"code": "123456"}))
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );

    let (secret, batch1) = enable_totp_for(&t, &tok).await;

    // Regeneration requires valid confirmation.
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/totp/recovery-codes/regenerate",
            Some(&tok),
            Some(json!({}))
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/totp/recovery-codes/regenerate",
            Some(&tok),
            Some(json!({"code": "000000"}))
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/totp/recovery-codes/regenerate",
            Some(&tok),
            Some(json!({"recovery_code": "2222-3333-4444-5555"}))
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );

    // Regenerate with TOTP code invalidates batch1 completely.
    let r2 = t
        .call(
            "POST",
            "/api/auth/totp/recovery-codes/regenerate",
            Some(&tok),
            Some(json!({"code": totp_at(&secret, drivehub_api::auth::now()).unwrap()})),
        )
        .await;
    assert_eq!(r2.status, StatusCode::OK, "{}", r2.text());
    let batch2: Vec<String> = r2.json()["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(batch2.len(), 10);
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "regen", "password": "regen-pass-1", "recovery_code": batch1[0]}))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // Regenerate with a valid recovery code from batch2 invalidates batch2 completely.
    let r3 = t
        .call(
            "POST",
            "/api/auth/totp/recovery-codes/regenerate",
            Some(&tok),
            Some(json!({"recovery_code": batch2[0]})),
        )
        .await;
    assert_eq!(r3.status, StatusCode::OK, "{}", r3.text());
    let batch3: Vec<String> = r3.json()["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(batch3.len(), 10);
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "regen", "password": "regen-pass-1", "recovery_code": batch2[1]}))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // Disable TOTP using a valid recovery code clears all recovery codes.
    let dis = t
        .call(
            "POST",
            "/api/auth/totp/disable",
            Some(&tok),
            Some(json!({"recovery_code": batch3[0]})),
        )
        .await;
    assert_eq!(dis.status, StatusCode::OK, "{}", dis.text());
    let me = t.call("GET", "/api/auth/me", Some(&tok), None).await.json();
    assert_eq!(me["totp_enabled"], false);
    assert_eq!(me["totp_recovery_codes_remaining"], 0);
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM totp_recovery_codes WHERE user_id = ?")
        .bind(uid)
        .fetch_one(&t.st.db)
        .await
        .unwrap();
    assert_eq!(cnt, 0);

    // Re-enabling TOTP does not revive old codes from batch3.
    let (_secret2, batch4) = enable_totp_for(&t, &tok).await;
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "regen", "password": "regen-pass-1", "recovery_code": batch3[1]}))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // Admin reset_totp clears recovery codes; re-enabling does not revive batch4.
    t.adm(
        "PATCH",
        &format!("/api/admin/users/{uid}"),
        Some(json!({"reset_totp": true})),
    )
    .await;
    let cnt_after_reset: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM totp_recovery_codes WHERE user_id = ?")
            .bind(uid)
            .fetch_one(&t.st.db)
            .await
            .unwrap();
    assert_eq!(cnt_after_reset, 0);
    let (_secret3, _batch5) = enable_totp_for(&t, &tok).await;
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "regen", "password": "regen-pass-1", "recovery_code": batch4[0]}))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // Deleting user removes all their recovery codes.
    t.adm("DELETE", &format!("/api/admin/users/{uid}"), None)
        .await;
    let cnt_after_del: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM totp_recovery_codes WHERE user_id = ?")
            .bind(uid)
            .fetch_one(&t.st.db)
            .await
            .unwrap();
    assert_eq!(cnt_after_del, 0);

    // Audit records regeneration.
    t.st.audit_log.flush().await;
    let regen_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE channel = 'auth' AND action = 'totp_recovery_regenerate' AND allowed = 1",
    )
    .fetch_one(&t.st.db)
    .await
    .unwrap();
    assert_eq!(regen_events, 2);
}

#[tokio::test]
async fn totp_recovery_codes_webdav_rejected_app_password_allowed() {
    let t = T::new().await;
    let (_, tok) = t.user("davuser", "user").await;
    let (_secret, codes) = enable_totp_for(&t, &tok).await;
    let ap = t
        .call(
            "POST",
            "/api/auth/app-passwords",
            Some(&tok),
            Some(json!({"name": "rclone"})),
        )
        .await
        .json();
    let app_pw = ap["password"].as_str().unwrap().to_string();

    // WebDAV Basic rejects recovery code (and does NOT consume it).
    let r = t
        .dav(
            "PROPFIND",
            "/dav/local/",
            ("davuser", &codes[0]),
            None,
            &[("depth", "1")],
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Bearer API auth rejects recovery code.
    let r = t.call("GET", "/api/auth/me", Some(&codes[0]), None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // App password still works on WebDAV.
    let r = t
        .dav(
            "PROPFIND",
            "/dav/local/",
            ("davuser", &app_pw),
            None,
            &[("depth", "1")],
        )
        .await;
    assert_eq!(r.status.as_u16(), 207);

    // Recovery code remains unconsumed.
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&tok), None).await.json()
            ["totp_recovery_codes_remaining"],
        10
    );
}

#[tokio::test]
async fn totp_recovery_codes_legacy_db_upgrade() {
    // Simulate a pre-0015 database: run migrations 0001..=0014 only, insert a TOTP-enabled
    // user, then open via drivehub_api::connect() to apply 0015_totp_recovery_codes.sql.
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());

    {
        let opts = sqlx::sqlite::SqliteConnectOptions::from_str(&url).unwrap();
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        let migrator = sqlx::migrate!("./migrations");
        let legacy_migrator = sqlx::migrate::Migrator {
            migrations: std::borrow::Cow::Owned(
                migrator
                    .migrations
                    .iter()
                    .filter(|m| m.version < 15)
                    .cloned()
                    .collect(),
            ),
            ignore_missing: migrator.ignore_missing,
            locking: migrator.locking,
            no_tx: migrator.no_tx,
        };
        legacy_migrator.run(&pool).await.unwrap();

        // Confirm totp_recovery_codes does not exist before 0015.
        let tbl: Option<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'totp_recovery_codes'",
        )
        .fetch_optional(&pool)
        .await
        .unwrap();
        assert!(tbl.is_none());

        // Seed a legacy TOTP-enabled admin user directly into pre-0015 schema.
        let pw_hash = drivehub_api::auth::hash_password("legacy-pass-1").unwrap();
        let secret = drivehub_api::auth::totp_new_secret();
        sqlx::query(
            "INSERT INTO users (username, email, password_hash, role, email_verified, totp_secret, created_at) VALUES ('legacy', 'legacy@example.com', ?, 'admin', 1, ?, ?)",
        )
        .bind(pw_hash)
        .bind(&secret)
        .bind(drivehub_api::auth::now())
        .execute(&pool)
        .await
        .unwrap();
        let uid: i64 = sqlx::query_scalar("SELECT id FROM users WHERE username = 'legacy'")
            .fetch_one(&pool)
            .await
            .unwrap();
        drivehub_api::auth::set_level_role(&mut pool.acquire().await.unwrap(), uid, "admin")
            .await
            .unwrap();
        pool.close().await;

        // Upgrade via connect() (applies 0015_totp_recovery_codes.sql).
        let upgraded = connect(&url).await.unwrap();
        let st = AppState::new(upgraded, Some(dir.path())).await.unwrap();
        let app = router(st, None);

        // Legacy user still logs in with TOTP code.
        let login_res = app
            .clone()
            .oneshot(
                Request::post("/api/auth/login")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "login": "legacy",
                            "password": "legacy-pass-1",
                            "totp_code": totp_at(&secret, drivehub_api::auth::now()).unwrap()
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login_res.status(), StatusCode::OK);
        let tok_json: Value =
            serde_json::from_slice(&login_res.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let tok = tok_json["access_token"].as_str().unwrap().to_string();

        // /api/auth/me reports totp_enabled=true and 0/0 recovery codes (legacy state).
        let me_res = app
            .clone()
            .oneshot(
                Request::get("/api/auth/me")
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(me_res.status(), StatusCode::OK);
        let me_json: Value =
            serde_json::from_slice(&me_res.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(me_json["totp_enabled"], true);
        assert_eq!(me_json["totp_recovery_codes_remaining"], 0);
        assert_eq!(me_json["totp_recovery_codes_total"], 0);

        // Legacy user can generate their first set of recovery codes using TOTP.
        let gen_res = app
            .clone()
            .oneshot(
                Request::post("/api/auth/totp/recovery-codes/regenerate")
                    .header("content-type", "application/json")
                    .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                    .body(Body::from(
                        json!({"code": totp_at(&secret, drivehub_api::auth::now()).unwrap()})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(gen_res.status(), StatusCode::OK);
        let gen_json: Value =
            serde_json::from_slice(&gen_res.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        let codes = gen_json["recovery_codes"].as_array().unwrap();
        assert_eq!(codes.len(), 10);

        // Newly generated recovery code works for login.
        let rc_login = app
            .clone()
            .oneshot(
                Request::post("/api/auth/login")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "login": "legacy",
                            "password": "legacy-pass-1",
                            "recovery_code": codes[0].as_str().unwrap()
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rc_login.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn totp_setup_and_enable_rejected_when_already_enabled() {
    let t = T::new().await;
    let (uid, tok) = t.user("locked", "user").await;
    let (orig_secret, orig_codes) = enable_totp_for(&t, &tok).await;

    // 1. Calling /totp/setup when TOTP is already enabled must fail with 400 and leave totp_pending NULL.
    let setup_again = t
        .call("POST", "/api/auth/totp/setup", Some(&tok), None)
        .await;
    assert_eq!(setup_again.status, StatusCode::BAD_REQUEST);
    assert!(
        setup_again.text().contains("totp already enabled"),
        "{}",
        setup_again.text()
    );
    let pending: Option<String> = sqlx::query_scalar("SELECT totp_pending FROM users WHERE id = ?")
        .bind(uid)
        .fetch_one(&t.st.db)
        .await
        .unwrap();
    assert!(pending.is_none());

    // 2. Calling /totp/enable directly when already enabled must fail with 400.
    let enable_again = t
        .call(
            "POST",
            "/api/auth/totp/enable",
            Some(&tok),
            Some(json!({"code": totp_at(&orig_secret, drivehub_api::auth::now()).unwrap()})),
        )
        .await;
    assert_eq!(enable_again.status, StatusCode::BAD_REQUEST);
    assert!(
        enable_again.text().contains("totp already enabled"),
        "{}",
        enable_again.text()
    );

    // 3. Even if a stale/pre-existing totp_pending row is in the DB, /totp/enable must still reject inside tx.
    let attacker_secret = drivehub_api::auth::totp_new_secret();
    sqlx::query("UPDATE users SET totp_pending = ? WHERE id = ?")
        .bind(&attacker_secret)
        .bind(uid)
        .execute(&t.st.db)
        .await
        .unwrap();
    let enable_with_pending = t
        .call(
            "POST",
            "/api/auth/totp/enable",
            Some(&tok),
            Some(json!({"code": totp_at(&attacker_secret, drivehub_api::auth::now()).unwrap()})),
        )
        .await;
    assert_eq!(enable_with_pending.status, StatusCode::BAD_REQUEST);
    assert!(
        enable_with_pending.text().contains("totp already enabled"),
        "{}",
        enable_with_pending.text()
    );

    // 4. Original TOTP secret and original recovery codes remain valid and untouched.
    let totp_login = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "locked",
                "password": "locked-pass-1",
                "totp_code": totp_at(&orig_secret, drivehub_api::auth::now()).unwrap()
            })),
        )
        .await;
    assert_eq!(totp_login.status, StatusCode::OK, "{}", totp_login.text());

    let rc_login = t
        .call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "locked",
                "password": "locked-pass-1",
                "recovery_code": orig_codes[0]
            })),
        )
        .await;
    assert_eq!(rc_login.status, StatusCode::OK, "{}", rc_login.text());
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&tok), None).await.json()
            ["totp_recovery_codes_remaining"],
        9
    );
}

#[tokio::test]
async fn login_password_rate_limit_does_not_correlate_aliases_while_2fa_shares_uid() {
    let t = T::new().await;
    let (_, alice_tok) = t.user("alice", "user").await;
    let (_alice_secret, _alice_codes) = enable_totp_for(&t, &alice_tok).await;

    // 5 wrong passwords on username "alice" trigger 429 on "alice"...
    for _ in 0..5 {
        assert_eq!(
            t.login("alice", "wrong-password").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        t.login("alice", "wrong-password").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // ...but trying alice's email with a wrong password must still return 401 (same as an
    // unrelated email), never leaking that alice@example.com belongs to alice.
    assert_eq!(
        t.login("alice@example.com", "wrong-password").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.login("nobody@example.com", "wrong-password").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Once the password IS verified (2FA stage), switching between username/email aliases and
    // between TOTP/recovery_code MUST share `uid:{id}` rate limiting so 429 cannot be bypassed.
    let (_, carol_tok) = t.user("carol", "user").await;
    let (carol_secret, carol_codes) = enable_totp_for(&t, &carol_tok).await;
    for i in 0..5 {
        let login_alias = if i % 2 == 0 {
            "carol"
        } else {
            "carol@example.com"
        };
        let body = if i % 2 == 0 {
            json!({"login": login_alias, "password": "carol-pass-1", "totp_code": "000000"})
        } else {
            json!({"login": login_alias, "password": "carol-pass-1", "recovery_code": "2222-3333-4444-5555"})
        };
        assert_eq!(
            t.call("POST", "/api/auth/login", None, Some(body))
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "carol@example.com",
                "password": "carol-pass-1",
                "recovery_code": carol_codes[0]
            }))
        )
        .await
        .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        t.call(
            "POST",
            "/api/auth/login",
            None,
            Some(json!({
                "login": "carol",
                "password": "carol-pass-1",
                "totp_code": totp_at(&carol_secret, drivehub_api::auth::now()).unwrap()
            }))
        )
        .await
        .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        t.call("GET", "/api/auth/me", Some(&carol_tok), None)
            .await
            .json()["totp_recovery_codes_remaining"],
        10
    );
}

#[tokio::test]
async fn oauth_totp_ticket_concurrent_different_recovery_codes_consumes_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("oauth_race.db");
    let url = format!("sqlite://{}?mode=rwc", db_path.display());
    let db = connect(&url).await.unwrap();
    let st = AppState::new(db, Some(dir.path())).await.unwrap();
    let base = mock_oauth().await;
    st.auth.set_oauth_provider(provider("github", &base, true));
    let app = router(st.clone(), None);

    let call = |app: axum::Router,
                method: &'static str,
                uri: &'static str,
                tok: Option<String>,
                body: Option<Value>| async move {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = tok {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let res = app
            .oneshot(
                b.body(
                    body.map(|v| Body::from(v.to_string()))
                        .unwrap_or_else(Body::empty),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    };

    let (s, init_j) = call(
        app.clone(),
        "POST",
        "/api/auth/init",
        None,
        Some(json!({"username": "octo", "email": "octo@example.com", "password": "octo-pass-123"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let tok = init_j["access_token"].as_str().unwrap().to_string();

    let (_, setup_j) = call(
        app.clone(),
        "POST",
        "/api/auth/totp/setup",
        Some(tok.clone()),
        None,
    )
    .await;
    let secret = setup_j["secret"].as_str().unwrap().to_string();
    let (s, en_j) = call(
        app.clone(),
        "POST",
        "/api/auth/totp/enable",
        Some(tok.clone()),
        Some(json!({"code": totp_at(&secret, drivehub_api::auth::now()).unwrap()})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let codes: Vec<String> = en_j["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();

    // Perform OAuth login to obtain one totp_ticket.
    let start_res = app
        .clone()
        .oneshot(
            Request::get("/api/auth/oauth/github/start")
                .header("host", "dh.test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_res.status(), StatusCode::SEE_OTHER);
    let loc = start_res.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_string();
    let u = url::Url::parse(&loc).unwrap();
    let state_param = u
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    let cb_res = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/auth/oauth/github/callback?code=good-gh&state={state_param}"
            ))
            .header("host", "dh.test")
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cb_res.status(), StatusCode::SEE_OTHER);
    let f = frag(cb_res.headers()[header::LOCATION].to_str().unwrap());
    assert_eq!(f[0].0, "totp_ticket", "{f:?}");
    let ticket = f[0].1.clone();

    // Wrong code must fail with 401 while keeping the ticket alive for retry.
    let (bad_s, _) = call(
        app.clone(),
        "POST",
        "/api/auth/login/totp",
        None,
        Some(json!({"ticket": ticket, "recovery_code": "2222-3333-4444-5555"})),
    )
    .await;
    assert_eq!(bad_s, StatusCode::UNAUTHORIZED);

    // Concurrently submit 4 DIFFERENT valid recovery codes on the SAME ticket.
    let mut futs = Vec::new();
    for rc in codes.iter().take(4).cloned() {
        let app_c = app.clone();
        let tk = ticket.clone();
        futs.push(tokio::spawn(async move {
            let (status, _) = call(
                app_c,
                "POST",
                "/api/auth/login/totp",
                None,
                Some(json!({"ticket": tk, "recovery_code": rc})),
            )
            .await;
            (rc, status)
        }));
    }
    let mut winners = Vec::new();
    let mut losers = Vec::new();
    for f in futs {
        let (rc, status) = f.await.unwrap();
        match status {
            StatusCode::OK => winners.push(rc),
            StatusCode::UNAUTHORIZED => losers.push(rc),
            other => panic!("unexpected status under concurrent OAuth recovery login: {other}"),
        }
    }
    assert_eq!(
        winners.len(),
        1,
        "exactly one request may consume the ticket"
    );
    assert_eq!(losers.len(), 3);

    // Crucially, ONLY ONE recovery code was consumed; the 3 losing valid codes remain unused!
    let (_, me_j) = call(app.clone(), "GET", "/api/auth/me", Some(tok.clone()), None).await;
    assert_eq!(me_j["totp_recovery_codes_remaining"], 9);

    // Verify all 3 losing codes are still genuinely usable for login.
    for rc in losers {
        let (s, _) = call(
            app.clone(),
            "POST",
            "/api/auth/login",
            None,
            Some(json!({"login": "octo", "password": "octo-pass-123", "recovery_code": rc})),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::OK,
            "losing recovery code should not have been burned"
        );
    }
    let (_, me_after) = call(app.clone(), "GET", "/api/auth/me", Some(tok), None).await;
    assert_eq!(me_after["totp_recovery_codes_remaining"], 6);
}
