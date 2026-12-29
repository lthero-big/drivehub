//! Google / GitHub login (RHEA-827): linking, login, unlinking, flow binding, Android
//! contract, admin configuration and the 0016 → 0017 upgrade.
use axum::body::Body;
use axum::extract::{Form, State};
use axum::http::{header, HeaderMap, Request, StatusCode};
use drivehub_api::auth::{totp_at, OAuthProvider};
use drivehub_api::{connect, router, AppState};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tower::ServiceExt;

type Params = HashMap<String, String>;

fn s256(v: &str) -> String {
    data_encoding::BASE64URL_NOPAD.encode(&Sha256::digest(v.as_bytes()))
}

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}
impl Resp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
    fn location(&self) -> &str {
        self.headers[header::LOCATION].to_str().unwrap()
    }
    fn cookie(&self) -> String {
        let c = self.headers[header::SET_COOKIE].to_str().unwrap();
        c.split(';').next().unwrap().to_string()
    }
    /// `code` / `error` / `state` of a return address.
    fn back(&self) -> Params {
        let q = self.location().split_once('?').unwrap().1;
        url::form_urlencoded::parse(q.as_bytes())
            .into_owned()
            .collect()
    }
    #[track_caller]
    fn fails(&self, status: StatusCode, code: &str) {
        assert_eq!(self.status, status, "{}", self.text);
        assert_eq!(self.json()["code"], code, "{}", self.text);
    }
}

/// Mock provider. The authorization code names the account: `octo` → subject / e-mail of
/// octo. Client secret must be `sec-<something>`; token requests are recorded.
#[derive(Clone, Default)]
struct Mock {
    base: String,
    seen: Arc<Mutex<Vec<Params>>>,
}

async fn mock() -> Mock {
    use axum::routing::{get, post};
    async fn token(
        State(m): State<Mock>,
        Form(f): Form<Params>,
    ) -> (StatusCode, axum::Json<Value>) {
        m.seen.lock().unwrap().push(f.clone());
        let github = f["client_id"].starts_with("github");
        let err = |s: StatusCode, e: &str| (s, axum::Json(json!({"error": e})));
        if f["client_id"].contains("badredirect") {
            return err(StatusCode::BAD_REQUEST, "redirect_uri_mismatch");
        }
        if !f["client_secret"].starts_with("sec-") {
            return if github {
                err(StatusCode::OK, "incorrect_client_credentials")
            } else {
                err(StatusCode::UNAUTHORIZED, "invalid_client")
            };
        }
        match f["code"].strip_prefix("ok-") {
            Some(who) => (
                StatusCode::OK,
                axum::Json(json!({"access_token": format!("at-{who}")})),
            ),
            None if github => err(StatusCode::OK, "bad_verification_code"),
            None => err(StatusCode::BAD_REQUEST, "invalid_grant"),
        }
    }
    fn who(h: &HeaderMap) -> String {
        let a = h["authorization"].to_str().unwrap();
        a.strip_prefix("Bearer at-").unwrap().to_string()
    }
    let mut m = Mock::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    m.base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new()
        .route("/token", post(token))
        .route(
            "/github",
            get(|h: HeaderMap| async move {
                let id = who(&h).bytes().map(u64::from).sum::<u64>();
                axum::Json(json!({"id": id, "login": who(&h), "email": null}))
            }),
        )
        .route(
            "/emails",
            get(|h: HeaderMap| async move {
                let e = format!("{}@example.com", who(&h));
                axum::Json(json!([{"email": e, "primary": true, "verified": true}]))
            }),
        )
        .route(
            "/google",
            get(|h: HeaderMap| async move {
                let w = who(&h);
                axum::Json(json!({"sub": format!("g-{w}"), "email": format!("{w}@example.com"), "email_verified": true}))
            }),
        )
        .with_state(m.clone());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    m
}

fn provider(m: &Mock, name: &str, creds: bool) -> OAuthProvider {
    let c = |s: String| if creds { s } else { String::new() };
    OAuthProvider {
        name: name.into(),
        client_id: c(format!("{name}-env")),
        client_secret: c("sec-env".into()),
        auth_url: format!("{}/authorize", m.base),
        token_url: format!("{}/token", m.base),
        userinfo_url: format!("{}/{name}", m.base),
        emails_url: (name == "github").then(|| format!("{}/emails", m.base)),
        scope: "email".into(),
    }
}

struct T {
    app: axum::Router,
    st: AppState,
    mock: Mock,
    admin: String,
}

/// One authorization in progress: provider address parameters and the browser cookie.
struct Started {
    q: Params,
    cookie: String,
}

impl T {
    async fn new() -> T {
        Self::with(true, None).await
    }
    async fn with(creds: bool, public_url: Option<&str>) -> T {
        let db = connect("sqlite::memory:").await.unwrap();
        let mut st = AppState::new(db, None).await.unwrap();
        if let Some(u) = public_url {
            let mut a = drivehub_api::auth::Auth::load(&st.db).await.unwrap();
            a.public_url = Some(u.into());
            st.auth = Arc::new(a);
        }
        let mock = mock().await;
        for p in ["github", "google"] {
            st.auth.set_oauth_provider(provider(&mock, p, creds));
        }
        let mut t = T {
            app: router(st.clone(), None),
            st,
            mock,
            admin: String::new(),
        };
        let r = t.call("POST", "/api/auth/init", "", json!({"username": "admin", "email": "admin@example.com", "password": "admin-pass-1"})).await;
        t.admin = r.json()["access_token"].as_str().unwrap().into();
        t
    }
    async fn send(
        &self,
        method: &str,
        uri: &str,
        tok: &str,
        cookie: &str,
        body: Option<Value>,
    ) -> Resp {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "dh.test")
            .header("content-type", "application/json");
        if !tok.is_empty() {
            b = b.header(header::AUTHORIZATION, format!("Bearer {tok}"));
        }
        if !cookie.is_empty() {
            b = b.header(header::COOKIE, format!("other=1; {cookie}"));
        }
        let body = body.map_or_else(Body::empty, |v| Body::from(v.to_string()));
        let res = self
            .app
            .clone()
            .oneshot(b.body(body).unwrap())
            .await
            .unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Resp {
            status,
            headers,
            text: String::from_utf8_lossy(&bytes).into(),
        }
    }
    async fn call(&self, method: &str, uri: &str, tok: &str, body: Value) -> Resp {
        self.send(method, uri, tok, "", Some(body)).await
    }
    async fn get(&self, uri: &str, tok: &str) -> Resp {
        self.send("GET", uri, tok, "", None).await
    }
    async fn user(&self, name: &str) -> (i64, String) {
        let r = self.call("POST", "/api/admin/users", &self.admin, json!({"username": name, "email": format!("{name}@example.com"), "password": "user-pass-1", "role": "user"})).await;
        let id = r.json()["id"].as_i64().unwrap();
        let body = json!({"login": name, "password": "user-pass-1"});
        let r = self.call("POST", "/api/auth/login", "", body).await;
        (id, r.json()["access_token"].as_str().unwrap().into())
    }
    async fn ticket(&self, prov: &str, tok: &str) -> Resp {
        let uri = format!("/api/auth/oauth/{prov}/link-ticket");
        self.send("POST", &uri, tok, "", None).await
    }
    async fn start(&self, prov: &str, query: &str) -> Started {
        let r = self
            .get(&format!("/api/auth/oauth/{prov}/start?{query}"), "")
            .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.text);
        assert!(
            r.location().starts_with(&self.mock.base),
            "{}",
            r.location()
        );
        Started {
            q: r.back(),
            cookie: r.cookie(),
        }
    }
    async fn callback(&self, prov: &str, s: &Started, code: &str) -> Resp {
        let uri = format!(
            "/api/auth/oauth/{prov}/callback?code={code}&state={}",
            s.q["state"]
        );
        let r = self.send("GET", &uri, "", &s.cookie, None).await;
        assert_eq!(r.status, StatusCode::SEE_OTHER);
        assert!(!r.location().contains("token"), "{}", r.location());
        r
    }
    async fn exchange(&self, code: &str, cookie: &str, tok: &str) -> Resp {
        let body = Some(json!({"code": code}));
        self.send("POST", "/api/auth/oauth/exchange", tok, cookie, body)
            .await
    }
    /// Full web round. Err = error code carried by the redirect.
    async fn web(&self, prov: &str, who: &str, link: Option<&str>) -> Result<Resp, String> {
        let mut q = String::new();
        if let Some(tok) = link {
            let r = self.ticket(prov, tok).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.text);
            q = format!("link_ticket={}", r.json()["ticket"].as_str().unwrap());
        }
        let s = self.start(prov, &q).await;
        let back = self.callback(prov, &s, &format!("ok-{who}")).await.back();
        match back.get("code") {
            Some(c) => Ok(self.exchange(c, &s.cookie, link.unwrap_or("")).await),
            None => Err(back["error"].clone()),
        }
    }
    async fn link(&self, prov: &str, who: &str, tok: &str) {
        let r = self.web(prov, who, Some(tok)).await.unwrap();
        assert_eq!(r.json()["result"], "linked", "{}", r.text);
    }
    async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&self.st.db)
            .await
            .unwrap()
    }
    async fn drop_password(&self, uid: i64) {
        sqlx::query("UPDATE users SET password_hash = NULL WHERE id = ?")
            .bind(uid)
            .execute(&self.st.db)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn link_login_unlink_for_both_providers() {
    let t = T::new().await;
    let (uid, tok) = t.user("octo").await;
    for p in ["github", "google"] {
        assert_eq!(
            t.web(p, "octo", None).await.err().unwrap(),
            "OAUTH_NOT_LINKED"
        );
        t.link(p, "octo", &tok).await;
        let ids = t.get("/api/auth/identities", &tok).await.json();
        assert_eq!(ids[0]["provider"], p);
        assert_eq!(ids[0]["email"], "octo@example.com");
        let r = t.web(p, "octo", None).await.unwrap();
        assert_eq!(r.json()["result"], "session");
        let at = r.json()["session"]["access_token"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(t.get("/api/auth/me", &at).await.json()["id"], uid);
        let uri = format!("/api/auth/identities/{p}");
        let r = t.send("DELETE", &uri, &tok, "", None).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.text);
        assert_eq!(
            t.web(p, "octo", None).await.err().unwrap(),
            "OAUTH_NOT_LINKED"
        );
        t.send("DELETE", &uri, &tok, "", None)
            .await
            .fails(StatusCode::NOT_FOUND, "OAUTH_IDENTITY_NOT_FOUND");
    }
}

#[tokio::test]
async fn never_links_by_email_or_creates_users() {
    let t = T::new().await;
    t.user("octo").await;
    let r = t
        .call(
            "PUT",
            "/api/admin/settings",
            &t.admin,
            json!({"open_registration": true}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let users = t.count("users").await;
    for p in ["github", "google"] {
        // Same answer whether or not the e-mail belongs to a local user.
        for who in ["octo", "stranger"] {
            assert_eq!(t.web(p, who, None).await.err().unwrap(), "OAUTH_NOT_LINKED");
        }
    }
    assert_eq!(t.count("users").await, users);
    assert_eq!(t.count("identities").await, 0);
}

#[tokio::test]
async fn state_is_single_use_and_bound_to_browser_and_provider() {
    let t = T::new().await;
    let (_, tok) = t.user("octo").await;
    t.link("github", "octo", &tok).await;
    let invalid = |r: Resp| {
        assert_eq!(r.back()["error"], "OAUTH_STATE_INVALID");
        assert!(!r.back().contains_key("code"));
    };
    let cookie = |s: &str| s.to_string();

    let mut s = t.start("github", "").await;
    s.q.insert("state".into(), "forged".into());
    invalid(t.callback("github", &s, "ok-octo").await);

    let s = t.start("github", "").await;
    for f in t.st.auth.oauth.flows.0.lock().unwrap().values_mut() {
        f.expires = Instant::now();
    }
    invalid(t.callback("github", &s, "ok-octo").await);

    let s = t.start("github", "").await;
    assert!(t
        .callback("github", &s, "ok-octo")
        .await
        .back()
        .contains_key("code"));
    invalid(t.callback("github", &s, "ok-octo").await);

    let s = t.start("github", "").await;
    invalid(t.callback("google", &s, "ok-octo").await);

    let other = t.start("github", "").await.cookie;
    let name = |c: &str| c.split('=').next().unwrap().to_string();
    for bad in [cookie(""), other, "SAME_NAME=wrong".into()] {
        let mut s = t.start("github", "").await;
        s.cookie = bad.replace("SAME_NAME", &name(&s.cookie));
        invalid(t.callback("github", &s, "ok-octo").await);
    }
}

/// Behind a proxy all visitors can share one address; abandoned flows must not lock them out.
#[tokio::test]
async fn many_pending_flows_from_one_address_do_not_block_login() {
    let t = T::new().await;
    let (_, tok) = t.user("octo").await;
    t.link("github", "octo", &tok).await;
    let early = t.start("github", "").await;
    for _ in 0..150 {
        t.start("github", "").await;
    }
    let late = t.start("github", "").await;
    for s in [early, late] {
        let c = t.callback("github", &s, "ok-octo").await.back()["code"].clone();
        let r = t.exchange(&c, &s.cookie, "").await;
        assert_eq!(r.json()["result"], "session", "{}", r.text);
    }
}

#[tokio::test]
async fn pkce_cookie_attributes_and_cancel() {
    let t = T::new().await;
    let r = t.get("/api/auth/oauth/github/start", "").await;
    let c = r.headers[header::SET_COOKIE].to_str().unwrap();
    assert!(c.contains("HttpOnly") && c.contains("SameSite=Lax") && !c.contains("Secure"));
    assert!(c.contains("Max-Age=600"), "{c}");
    let r = t
        .app
        .clone()
        .oneshot(
            Request::get("/api/auth/oauth/github/start")
                .header("host", "dh.test")
                .header("x-forwarded-proto", "https")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(r.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .contains("Secure"));

    let s = t.start("google", "").await;
    assert_eq!(s.q["code_challenge_method"], "S256");
    t.callback("google", &s, "ok-octo").await;
    let sent = t.mock.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(s256(&sent["code_verifier"]), s.q["code_challenge"]);
    assert_eq!(sent["redirect_uri"], s.q["redirect_uri"]);
    assert_eq!(
        sent["redirect_uri"],
        "http://dh.test/api/auth/oauth/google/callback"
    );

    let s = t.start("google", "").await;
    let uri = format!(
        "/api/auth/oauth/google/callback?error=access_denied&state={}",
        s.q["state"]
    );
    let r = t.send("GET", &uri, "", &s.cookie, None).await;
    assert_eq!(r.location(), "http://dh.test/#/oauth?error=OAUTH_CANCELLED");
    let s = t.start("google", "").await;
    let r = t.callback("google", &s, "rejected").await;
    assert_eq!(r.back()["error"], "OAUTH_EXCHANGE_FAILED");
}

#[tokio::test]
async fn exchange_code_is_single_use_short_lived_and_hashed() {
    let t = T::new().await;
    let (_, tok) = t.user("octo").await;
    t.link("github", "octo", &tok).await;
    let code = || async {
        let s = t.start("github", "").await;
        let c = t.callback("github", &s, "ok-octo").await.back()["code"].clone();
        (c, s.cookie)
    };
    const BAD: StatusCode = StatusCode::BAD_REQUEST;
    const INVALID: &str = "OAUTH_CODE_INVALID";

    let (c, ck) = code().await;
    {
        let mut m = t.st.auth.oauth.exchanges.0.lock().unwrap();
        assert!(!m.contains_key(&c), "only the hash may be stored");
        for x in m.values_mut() {
            assert!(x.expires <= Instant::now() + std::time::Duration::from_secs(90));
            x.expires = Instant::now();
        }
    }
    t.exchange(&c, &ck, "").await.fails(BAD, INVALID);

    let (c, ck) = code().await;
    assert_eq!(t.exchange(&c, &ck, "").await.status, StatusCode::OK);
    t.exchange(&c, &ck, "").await.fails(BAD, INVALID);

    // A code opened in another browser is useless.
    let (c, _) = code().await;
    t.exchange(&c, "", "").await.fails(BAD, INVALID);

    let (c, ck) = code().await;
    let all = futures::future::join_all((0..8).map(|_| t.exchange(&c, &ck, ""))).await;
    let ok = all.iter().filter(|r| r.status == StatusCode::OK).count();
    assert_eq!(ok, 1);
}

#[tokio::test]
async fn linking_conflicts_and_initiator_binding() {
    let t = T::new().await;
    let (_, octo) = t.user("octo").await;
    let (_, eve) = t.user("eve").await;
    t.link("github", "octo", &octo).await;

    // Same external account, other user.
    assert_eq!(
        t.web("github", "octo", Some(&eve)).await.err().unwrap(),
        "OAUTH_IDENTITY_IN_USE"
    );
    // Second account of the same provider: refused up front …
    t.ticket("github", &octo)
        .await
        .fails(StatusCode::CONFLICT, "OAUTH_PROVIDER_ALREADY_LINKED");
    // … and when two links race.
    let pending = |who: &'static str| {
        let (t, eve) = (&t, eve.clone());
        async move {
            let k = t.ticket("github", &eve).await.json()["ticket"]
                .as_str()
                .unwrap()
                .to_string();
            let s = t.start("github", &format!("link_ticket={k}")).await;
            let c = t.callback("github", &s, &format!("ok-{who}")).await.back()["code"].clone();
            (c, s.cookie)
        }
    };
    let (a, b) = (pending("eve1").await, pending("eve2").await);
    let (ra, rb) = tokio::join!(t.exchange(&a.0, &a.1, &eve), t.exchange(&b.0, &b.1, &eve));
    let (won, lost) = if ra.status == StatusCode::OK {
        (ra, rb)
    } else {
        (rb, ra)
    };
    assert_eq!(won.json()["result"], "linked");
    lost.fails(StatusCode::CONFLICT, "OAUTH_PROVIDER_ALREADY_LINKED");

    // A forwarded link: whoever authorizes, only the initiator's session can finish it.
    let (_, mallory) = t.user("mallory").await;
    for (tok, status, code) in [
        ("", StatusCode::UNAUTHORIZED, "OAUTH_LOGIN_REQUIRED"),
        (octo.as_str(), StatusCode::BAD_REQUEST, "OAUTH_CODE_INVALID"),
    ] {
        let k = t.ticket("google", &mallory).await.json()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        let s = t.start("google", &format!("link_ticket={k}")).await;
        let c = t.callback("google", &s, "ok-victim").await.back()["code"].clone();
        t.exchange(&c, &s.cookie, tok).await.fails(status, code);
    }
    assert_eq!(t.count("identities").await, 2);

    // API tokens cannot add or remove login methods.
    let r = t
        .call("POST", "/api/auth/tokens", &octo, json!({"name": "ci"}))
        .await;
    let pat = r.json()["token"].as_str().unwrap().to_string();
    let no = (StatusCode::FORBIDDEN, "OAUTH_SESSION_REQUIRED");
    t.ticket("google", &pat).await.fails(no.0, no.1);
    let r = t
        .send("DELETE", "/api/auth/identities/github", &pat, "", None)
        .await;
    r.fails(no.0, no.1);
    t.ticket("google", "")
        .await
        .fails(StatusCode::UNAUTHORIZED, "OAUTH_LOGIN_REQUIRED");
}

#[tokio::test]
async fn last_login_method_is_protected() {
    let t = T::new().await;
    let (uid, tok) = t.user("octo").await;
    t.link("github", "octo", &tok).await;
    t.link("google", "octo", &tok).await;
    t.drop_password(uid).await;
    let del = |p: &'static str| t.send("DELETE", p, &tok, "", None);
    let (gh, gg) = ("/api/auth/identities/github", "/api/auth/identities/google");
    let last = |r: Resp| r.fails(StatusCode::CONFLICT, "OAUTH_LAST_LOGIN_METHOD");

    // GitHub login switched off by the admin: Google is the only usable method left.
    let cfg = "/api/admin/oauth/providers/github";
    let body = json!({"enabled": false, "client_id": "github-env"});
    assert_eq!(
        t.call("PUT", cfg, &t.admin, body).await.status,
        StatusCode::OK
    );
    last(del(gg).await);
    assert_eq!(t.count("identities").await, 2, "refusal must roll back");
    // Unlinking the disabled one is fine; then Google really is the last.
    assert_eq!(del(gh).await.status, StatusCode::OK);
    last(del(gg).await);

    // Legacy data: two GitHub accounts of one user must not count as two methods.
    let (old, old_tok) = t.user("legacy").await;
    for s in ["1", "2"] {
        sqlx::query("INSERT INTO identities VALUES ('github', ?, ?, NULL, 1)")
            .bind(s)
            .bind(old)
            .execute(&t.st.db)
            .await
            .unwrap();
    }
    t.drop_password(old).await;
    last(t.send("DELETE", gh, &old_tok, "", None).await);
    // Concurrent unlinks cannot leave a user without any method.
    t.send("DELETE", cfg, &t.admin, "", None).await;
    let (id, tk) = t.user("racer").await;
    t.link("github", "racer", &tk).await;
    t.link("google", "racer", &tk).await;
    t.drop_password(id).await;
    let (a, b) = tokio::join!(
        t.send("DELETE", gh, &tk, "", None),
        t.send("DELETE", gg, &tk, "", None)
    );
    assert_eq!(
        (a.status == StatusCode::OK) as u8 + (b.status == StatusCode::OK) as u8,
        1
    );
}

#[tokio::test]
async fn totp_and_disabled_accounts() {
    let t = T::new().await;
    let (uid, tok) = t.user("octo").await;
    t.link("google", "octo", &tok).await;
    let secret = t
        .call("POST", "/api/auth/totp/setup", &tok, json!({}))
        .await
        .json()["secret"]
        .as_str()
        .unwrap()
        .to_string();
    let otp = || totp_at(&secret, drivehub_api::auth::now()).unwrap();
    let r = t
        .call(
            "POST",
            "/api/auth/totp/enable",
            &tok,
            json!({"code": otp()}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let sessions = t.count("sessions").await;
    let r = t.web("google", "octo", None).await.unwrap().json();
    assert_eq!(r["result"], "totp_required");
    assert!(r["session"].is_null());
    assert_eq!(t.count("sessions").await, sessions);
    let k = &r["totp_ticket"];
    let r = t
        .call(
            "POST",
            "/api/auth/login/totp",
            "",
            json!({"ticket": k, "code": "000000"}),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = t
        .call(
            "POST",
            "/api/auth/login/totp",
            "",
            json!({"ticket": k, "code": otp()}),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);

    // Disabled between callback and exchange, then before the callback.
    let s = t.start("google", "").await;
    let c = t.callback("google", &s, "ok-octo").await.back()["code"].clone();
    let uri = format!("/api/admin/users/{uid}");
    t.call("PATCH", &uri, &t.admin, json!({"disabled": true}))
        .await;
    t.exchange(&c, &s.cookie, "")
        .await
        .fails(StatusCode::FORBIDDEN, "OAUTH_ACCOUNT_DISABLED");
    assert_eq!(
        t.web("google", "octo", None).await.err().unwrap(),
        "OAUTH_ACCOUNT_DISABLED"
    );
}

#[tokio::test]
async fn android_login_and_link() {
    let t = T::new().await;
    let (_, tok) = t.user("octo").await;
    let verifier = "app-verifier-0123456789-0123456789-0123456789";
    let app = format!(
        "platform=android&code_challenge={}&app_state=app-state-0123456789",
        s256(verifier)
    );
    let redeem = |c: String, v: Option<&'static str>, tok: String| {
        let t = &t;
        async move {
            let body = json!({"code": c, "code_verifier": v});
            t.call("POST", "/api/auth/oauth/exchange", &tok, body).await
        }
    };
    let k = t.ticket("github", &tok).await.json();
    let start = k["start_url"].as_str().unwrap();
    assert!(start.ends_with(&format!("?link_ticket={}", k["ticket"].as_str().unwrap())));
    assert!(!start.contains(&tok));
    let q = format!("{app}&link_ticket={}", k["ticket"].as_str().unwrap());
    let s = t.start("github", &q).await;
    // Ticket reuse returns to the app with an error and its own state.
    let r = t
        .get(&format!("/api/auth/oauth/github/start?{q}"), "")
        .await;
    assert_eq!(
        r.location(),
        "drivehub://oauth/callback?error=OAUTH_TICKET_INVALID&state=app-state-0123456789"
    );
    let r = t.callback("github", &s, "ok-octo").await;
    assert!(r.location().starts_with("drivehub://oauth/callback?code="));
    assert_eq!(r.back()["state"], "app-state-0123456789");
    let r = redeem(r.back()["code"].clone(), Some(verifier), tok.clone()).await;
    assert_eq!(r.json()["result"], "linked", "{}", r.text);

    for (v, ok) in [
        (None, false),
        (Some("wrong"), false),
        (Some(verifier), true),
    ] {
        let s = t.start("github", &app).await;
        let c = t.callback("github", &s, "ok-octo").await.back()["code"].clone();
        let r = redeem(c.clone(), v, String::new()).await;
        if ok {
            assert_eq!(r.json()["result"], "session", "{}", r.text);
        } else {
            r.fails(StatusCode::BAD_REQUEST, "OAUTH_CODE_INVALID");
            // The failed attempt burned the code.
            redeem(c, Some(verifier), String::new())
                .await
                .fails(StatusCode::BAD_REQUEST, "OAUTH_CODE_INVALID");
        }
    }
    // Expired and cross-provider tickets.
    let k = t.ticket("google", &tok).await.json()["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let r = t
        .get(&format!("/api/auth/oauth/github/start?link_ticket={k}"), "")
        .await;
    assert_eq!(r.back()["error"], "OAUTH_TICKET_INVALID");
    let k = t.ticket("google", &tok).await.json()["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    for x in t.st.auth.oauth.tickets.0.lock().unwrap().values_mut() {
        x.expires = Instant::now();
    }
    let r = t
        .get(&format!("/api/auth/oauth/google/start?link_ticket={k}"), "")
        .await;
    assert_eq!(r.back()["error"], "OAUTH_TICKET_INVALID");

    for bad in [
        format!("{app}&redirect_uri=evil://x"),
        format!("{app}&return_to=https://evil.test"),
        format!("{app}&code_challenge_method=plain"),
        "platform=android".into(),
        "platform=android&code_challenge=short&app_state=app-state-0123456789".into(),
        format!(
            "platform=android&code_challenge={}&app_state=a%26code%3Dinjected-value",
            s256("x")
        ),
        "platform=ios".into(),
        "link=true&format=json".into(),
    ] {
        t.get(&format!("/api/auth/oauth/github/start?{bad}"), "")
            .await
            .fails(StatusCode::BAD_REQUEST, "OAUTH_INVALID_REQUEST");
    }
}

#[tokio::test]
async fn start_moves_to_public_url_without_looping() {
    let t = T::with(true, Some("https://drive.example.com")).await;
    let r = t.get("/api/auth/oauth/github/start", "").await;
    let to = "https://drive.example.com/api/auth/oauth/github/start?hop=1";
    assert_eq!(r.location(), to);
    assert!(!r.headers.contains_key(header::SET_COOKIE));
    // Proxy that rewrites Host: the second visit proceeds.
    let s = t.start("github", "hop=1").await;
    assert_eq!(
        s.q["redirect_uri"],
        "https://drive.example.com/api/auth/oauth/github/callback"
    );
}

#[tokio::test]
async fn admin_configuration() {
    let t = T::with(false, None).await;
    let (_, user) = t.user("octo").await;
    let list = "/api/admin/oauth/providers";
    let gh = "/api/admin/oauth/providers/github";
    let check = "/api/admin/oauth/providers/github/check";
    for (tok, want) in [
        (user.as_str(), StatusCode::FORBIDDEN),
        ("", StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(t.get(list, tok).await.status, want);
        let body = json!({"enabled": true, "client_id": "a", "client_secret": "b"});
        assert_eq!(t.call("PUT", gh, tok, body).await.status, want);
        assert_eq!(t.send("DELETE", gh, tok, "", None).await.status, want);
        assert_eq!(t.send("POST", check, tok, "", None).await.status, want);
    }
    let providers =
        || async { t.get("/api/auth/status", "").await.json()["oauth_providers"].clone() };
    assert_eq!(providers().await, json!([]));
    let l = t.get(list, &t.admin).await.json();
    assert_eq!(l["public_url_configured"], false);
    assert_eq!(l["providers"][0]["source"], "none");
    assert_eq!(
        l["providers"][0]["callback_url"],
        "http://dh.test/api/auth/oauth/github/callback"
    );
    let r = t.get("/api/auth/oauth/github/start", "").await;
    assert_eq!(r.back()["error"], "OAUTH_PROVIDER_DISABLED");

    let put = |b: Value| t.call("PUT", gh, &t.admin, b);
    let bad = StatusCode::BAD_REQUEST;
    put(json!({"enabled": true, "client_id": "github-db"}))
        .await
        .fails(bad, "OAUTH_CONFIG_INCOMPLETE");
    t.send("POST", check, &t.admin, "", None)
        .await
        .fails(bad, "OAUTH_CONFIG_INCOMPLETE");

    // Saved → effective immediately; the secret appears nowhere in clear text.
    let secret = "sec-super-private";
    let r = put(json!({"enabled": true, "client_id": "github-db", "client_secret": secret})).await;
    assert_eq!(r.json()["source"], "database", "{}", r.text);
    assert_eq!(r.json()["secret_set"], true);
    assert!(!r.text.contains(secret));
    assert_eq!(providers().await, json!(["github"]));
    let stored = || async {
        sqlx::query_scalar::<_, String>("SELECT client_secret FROM oauth_providers")
            .fetch_one(&t.st.db)
            .await
            .unwrap()
    };
    let enc = stored().await;
    assert!(enc.starts_with("enc:v1:") && !enc.contains(secret));
    assert_eq!(t.start("github", "").await.q["client_id"], "github-db");

    // Check results; a blank secret keeps the stored one and its result.
    let run = || async {
        t.send("POST", check, &t.admin, "", None).await.json()["last_check"]["code"].clone()
    };
    assert_eq!(run().await, "CREDENTIALS_OK");
    assert_eq!(
        t.mock.seen.lock().unwrap().last().unwrap()["client_secret"],
        secret
    );
    let r = put(json!({"enabled": false, "client_id": "github-db", "client_secret": " "}))
        .await
        .json();
    assert_eq!(r["last_check"]["code"], "CREDENTIALS_OK");
    assert_eq!(stored().await, enc);
    assert_eq!(providers().await, json!([]));
    let r = put(json!({"enabled": true, "client_id": "github-db", "client_secret": "nope"}))
        .await
        .json();
    assert!(r["last_check"].is_null());
    assert_eq!(run().await, "INVALID_CREDENTIALS");
    put(json!({"enabled": true, "client_id": "github-badredirect", "client_secret": secret})).await;
    assert_eq!(run().await, "REDIRECT_MISMATCH");
    let mut dead = provider(&t.mock, "github", false);
    dead.token_url = "http://127.0.0.1:1/token".into();
    t.st.auth.set_oauth_provider(dead);
    assert_eq!(run().await, "UNREACHABLE");

    let r = t.send("DELETE", gh, &t.admin, "", None).await.json();
    assert_eq!(r["source"], "none");
    assert_eq!(providers().await, json!([]));

    // The audit writer is asynchronous; wait for the last event before scanning.
    for _ in 0..100 {
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE detail = 'github cleared'")
                .fetch_one(&t.st.db)
                .await
                .unwrap();
        if n > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let details: Vec<String> =
        sqlx::query_scalar("SELECT detail FROM audit_log WHERE action LIKE 'oauth%'")
            .fetch_all(&t.st.db)
            .await
            .unwrap();
    assert!(details.iter().any(|d| d == "github cleared"), "{details:?}");
    assert!(details
        .iter()
        .all(|d| !d.contains(secret) && !d.contains("enc:v1:")));
}

#[tokio::test]
async fn environment_configuration_and_database_priority() {
    let t = T::new().await;
    let gh = "/api/admin/oauth/providers/github";
    let first = || async {
        t.get("/api/admin/oauth/providers", &t.admin).await.json()["providers"][0].clone()
    };
    assert_eq!(first().await["source"], "env");
    assert_eq!(first().await["active"], true);
    let r = t
        .send("POST", &format!("{gh}/check"), &t.admin, "", None)
        .await;
    assert_eq!(r.json()["last_check"]["code"], "CREDENTIALS_OK");
    assert_eq!(
        t.count("oauth_providers").await,
        0,
        "checking must not take over the env"
    );
    // Turning env credentials off keeps them usable for turning back on without retyping.
    for on in [false, true] {
        let r = t
            .call(
                "PUT",
                gh,
                &t.admin,
                json!({"enabled": on, "client_id": "github-env"}),
            )
            .await;
        assert_eq!(r.json()["active"], on, "{}", r.text);
        assert_eq!(first().await["source"], "database");
    }
    let r = t.send("DELETE", gh, &t.admin, "", None).await;
    assert_eq!(r.json()["source"], "env");
    assert_eq!(r.json()["active"], true);
}

#[tokio::test]
async fn upgrade_from_0016_keeps_data_and_restart_restores_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("up.db");
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true);
    let old = sqlx::SqlitePool::connect_with(opts).await.unwrap();
    let migrations = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut m = sqlx::migrate::Migrator::new(migrations).await.unwrap();
    m.migrations.to_mut().retain(|m| m.version <= 16);
    m.run(&old).await.unwrap();
    for sql in [
        "INSERT INTO users (id, username, email, role, created_at) VALUES (7, 'octo', 'o@example.com', 'user', 1)",
        "INSERT INTO sessions (id, user_id, refresh_hash, created_at, last_used, expires_at) VALUES ('s1', 7, 'h', 1, 1, 9999999999)",
        // Two accounts of one provider were possible before; both must survive.
        "INSERT INTO identities VALUES ('google', 'g-octo', 7, 'o@example.com', 1), ('google', 'g-two', 7, NULL, 2)",
    ] {
        sqlx::query(sql).execute(&old).await.unwrap();
    }
    old.close().await;

    let mock = mock().await;
    let boot = || async {
        let st = AppState::new(connect(&url).await.unwrap(), Some(dir.path()))
            .await
            .unwrap();
        st.auth.set_oauth_provider(provider(&mock, "google", true));
        T {
            app: router(st.clone(), None),
            st,
            mock: mock.clone(),
            admin: String::new(),
        }
    };
    let t = boot().await;
    assert_eq!(t.count("users").await, 1);
    assert_eq!(t.count("identities").await, 2);
    for who in ["octo", "two"] {
        let r = t.web("google", who, None).await.unwrap();
        assert_eq!(r.json()["result"], "session", "{}", r.text);
    }
    assert_eq!(t.count("sessions").await, 3);

    // Stored configuration is loaded at startup; an unreadable secret only disables login.
    let enc = t.st.crypto.encrypt("sec-db").unwrap();
    for (secret, active) in [(enc.as_str(), true), ("enc:v1:AAAA", false)] {
        sqlx::query("INSERT OR REPLACE INTO oauth_providers (provider, enabled, client_id, client_secret, updated_at) VALUES ('github', 1, 'cid', ?, 1)")
            .bind(secret)
            .execute(&t.st.db)
            .await
            .unwrap();
        let auth = drivehub_api::auth::Auth::load(&t.st.db).await.unwrap();
        auth.oauth.load_db(&t.st.db, &t.st.crypto).await.unwrap();
        let names = auth.oauth.active_names();
        assert_eq!(names.contains(&"github".to_string()), active, "{names:?}");
    }
}
