//! OneDrive native driver against an in-process mock of Microsoft Identity Platform (OAuth2)
//! and Microsoft Graph Drive API v1.0.
use axum::{
    body::Bytes as AxBytes,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post, put},
    Form, Json, Router,
};
use bytes::Bytes;
use drivehub_storage::drivers::onedrive;
use drivehub_storage::{build_driver, ByteRange, DriveSpace, StorageError};
use futures::StreamExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
struct Item {
    id: String,
    parent_id: String,
    name: String,
    is_dir: bool,
    data: Vec<u8>,
}

struct UploadSession {
    parent_id: String,
    name: String,
    buf: Vec<u8>,
}

struct CopyJob {
    polls_left: u32,
    failed: bool,
}

#[derive(Default)]
struct Mock {
    items: Vec<Item>,
    next_id: u64,
    base: String,
    access_token: String,
    refresh_token: String,
    token_refreshes: u32,
    expire_next_auth: bool,
    throttle_next_n: u32,
    fail_chunk_once: bool,
    chunk_failures: u32,
    simple_puts: u32,
    session_uploads: u32,
    sessions: HashMap<String, UploadSession>,
    copy_jobs: HashMap<String, CopyJob>,
    quota_total: u64,
    quota_used: u64,
}

type S = Arc<Mutex<Mock>>;

fn init_mock(m: &mut Mock) {
    m.items.push(Item {
        id: "root-id".into(),
        parent_id: String::new(),
        name: "root".into(),
        is_dir: true,
        data: vec![],
    });
    m.access_token = "at-init".into();
    m.refresh_token = "rt-0".into();
    m.quota_total = 1_099_511_627_776; // 1 TiB
    m.quota_used = 214_748_364_800; // 200 GiB
}

fn check_auth(m: &mut Mock, h: &HeaderMap) -> Option<axum::response::Response> {
    if m.throttle_next_n > 0 {
        m.throttle_next_n -= 1;
        return Some(
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "0")],
                Json(json!({"error": {"code": "activityLimitReached", "message": "throttled"}})),
            )
                .into_response(),
        );
    }
    if m.expire_next_auth {
        m.expire_next_auth = false;
        return Some(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": {"code": "InvalidAuthenticationToken", "message": "token expired"}})),
            )
                .into_response(),
        );
    }
    let auth = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", m.access_token) {
        return Some(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": {"code": "InvalidAuthenticationToken", "message": "bad token"}})),
            )
                .into_response(),
        );
    }
    None
}

fn resolve_path<'a>(m: &'a Mock, raw_path: &str) -> Option<&'a Item> {
    let trimmed = raw_path.trim_matches('/');
    let mut cur = m.items.iter().find(|i| i.id == "root-id")?;
    if trimmed.is_empty() {
        return Some(cur);
    }
    for seg in trimmed.split('/').filter(|s| !s.is_empty()) {
        let seg_dec = pct_decode(seg);
        cur = m
            .items
            .iter()
            .find(|i| i.parent_id == cur.id && i.name == seg_dec)?;
    }
    Some(cur)
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn item_json(base: &str, item: &Item) -> Value {
    let mut v = json!({
        "id": item.id,
        "name": item.name,
        "size": if item.is_dir { 0 } else { item.data.len() },
        "lastModifiedDateTime": "2026-12-28T08:00:00Z",
        "parentReference": {
            "driveId": "drv-main",
            "id": item.parent_id
        }
    });
    if item.is_dir {
        v["folder"] = json!({"childCount": 0});
    } else {
        v["file"] = json!({"mimeType": "application/octet-stream"});
        v["@microsoft.graph.downloadUrl"] = json!(format!("{base}/cdn/{}", item.id));
    }
    v
}

async fn oauth_token(
    State(s): State<S>,
    Path(_tenant): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let mut m = s.lock().unwrap();
    if f.get("grant_type").map(String::as_str) == Some("authorization_code") {
        if f.get("code").map(String::as_str) != Some("valid-auth-code") {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "invalid_grant", "error_description": "bad auth code"})),
            );
        }
        return (
            StatusCode::OK,
            Json(json!({
                "access_token": m.access_token,
                "refresh_token": "rt-from-code",
                "expires_in": 3600
            })),
        );
    }
    let rt = f.get("refresh_token").cloned().unwrap_or_default();
    if rt == "revoked-rt" || !rt.starts_with("rt-") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant", "error_description": "refresh token expired"})),
        );
    }
    m.token_refreshes += 1;
    m.access_token = format!("at-{}", m.token_refreshes);
    m.refresh_token = format!("rt-{}", m.token_refreshes);
    (
        StatusCode::OK,
        Json(json!({
            "access_token": m.access_token,
            "refresh_token": m.refresh_token,
            "expires_in": 3600
        })),
    )
}

async fn drive_info(State(s): State<S>, h: HeaderMap) -> impl IntoResponse {
    let mut m = s.lock().unwrap();
    if let Some(e) = check_auth(&mut m, &h) {
        return e;
    }
    Json(json!({
        "id": "drv-main",
        "driveType": "personal",
        "owner": { "user": { "displayName": "Test User" } },
        "quota": {
            "total": m.quota_total,
            "used": m.quota_used,
            "remaining": m.quota_total - m.quota_used,
            "state": "normal"
        }
    }))
    .into_response()
}

fn children_resp(m: &Mock, parent_id: &str, skip: usize, prefix: &str) -> axum::response::Response {
    let kids: Vec<Value> = m
        .items
        .iter()
        .filter(|i| i.parent_id == parent_id)
        .map(|i| item_json(&m.base, i))
        .collect();
    let page_size = 2usize;
    let slice: Vec<Value> = kids.iter().skip(skip).take(page_size).cloned().collect();
    let mut body = json!({ "value": slice });
    if skip + page_size < kids.len() {
        body["@odata.nextLink"] = json!(format!("{}{}?skip={}", m.base, prefix, skip + page_size));
    }
    Json(body).into_response()
}

fn upsert_file(m: &mut Mock, parent_id: &str, name: &str, data: Vec<u8>) -> Item {
    if let Some(existing) = m
        .items
        .iter_mut()
        .find(|i| i.parent_id == parent_id && i.name == name && !i.is_dir)
    {
        existing.data = data;
        return existing.clone();
    }
    m.next_id += 1;
    let item = Item {
        id: format!("i{}", m.next_id),
        parent_id: parent_id.to_string(),
        name: name.to_string(),
        is_dir: false,
        data,
    };
    m.items.push(item.clone());
    item
}

fn copy_subtree(m: &mut Mock, src_id: &str, dst_parent_id: &str, new_name: &str) {
    let src = m.items.iter().find(|i| i.id == src_id).unwrap().clone();
    let mut queue = vec![(
        src.id.clone(),
        dst_parent_id.to_string(),
        new_name.to_string(),
    )];
    while let Some((oid, pid, nm)) = queue.pop() {
        let orig = m.items.iter().find(|i| i.id == oid).unwrap().clone();
        m.next_id += 1;
        let nid = format!("i{}", m.next_id);
        m.items.push(Item {
            id: nid.clone(),
            parent_id: pid,
            name: nm,
            is_dir: orig.is_dir,
            data: orig.data.clone(),
        });
        if orig.is_dir {
            let kids: Vec<(String, String)> = m
                .items
                .iter()
                .filter(|i| i.parent_id == oid)
                .map(|i| (i.id.clone(), i.name.clone()))
                .collect();
            for (kid_id, kid_name) in kids {
                queue.push((kid_id, nid.clone(), kid_name));
            }
        }
    }
}

fn delete_subtree(m: &mut Mock, id: &str) {
    let mut doomed = vec![id.to_string()];
    let mut idx = 0;
    while idx < doomed.len() {
        let cur = doomed[idx].clone();
        idx += 1;
        for it in &m.items {
            if it.parent_id == cur {
                doomed.push(it.id.clone());
            }
        }
    }
    m.items.retain(|i| !doomed.contains(&i.id));
}

async fn graph_dispatch(
    State(s): State<S>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: AxBytes,
) -> impl IntoResponse {
    let mut m = s.lock().unwrap();
    if let Some(e) = check_auth(&mut m, &h) {
        return e;
    }
    let full_uri_path = uri.path();
    let rel_api = full_uri_path
        .strip_prefix("/v1.0/me/drive")
        .or_else(|| {
            full_uri_path
                .strip_prefix("/v1.0/drives/")
                .and_then(|rest| rest.find('/').map(|i| &rest[i..]))
        })
        .unwrap_or("");

    // Parse `/root`, `/root/children`, `/root:/a/b:`, `/root:/a/b:/children|content|createUploadSession|copy`
    let (item_path, action) = if rel_api == "/root" {
        ("", "")
    } else if let Some(act) = rel_api.strip_prefix("/root/") {
        ("", act)
    } else if let Some(rest) = rel_api.strip_prefix("/root:/") {
        if let Some((p, act)) = rest.split_once(":/") {
            (p, act)
        } else if let Some(p) = rest.strip_suffix(':') {
            (p, "")
        } else {
            (rest, "")
        }
    } else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": {"code": "itemNotFound"}})),
        )
            .into_response();
    };

    match (method, action) {
        (axum::http::Method::GET, "") => match resolve_path(&m, item_path) {
            Some(it) => Json(item_json(&m.base, it)).into_response(),
            None => (
                StatusCode::NOT_FOUND,
                Json(json!({"error": {"code": "itemNotFound", "message": "not found"}})),
            )
                .into_response(),
        },
        (axum::http::Method::GET, "children") => match resolve_path(&m, item_path) {
            Some(it) if it.is_dir => {
                let skip = q.get("skip").and_then(|s| s.parse().ok()).unwrap_or(0);
                children_resp(&m, &it.id.clone(), skip, full_uri_path)
            }
            _ => (
                StatusCode::NOT_FOUND,
                Json(json!({"error": {"code": "itemNotFound"}})),
            )
                .into_response(),
        },
        (axum::http::Method::POST, "children") => {
            let parent = match resolve_path(&m, item_path) {
                Some(it) if it.is_dir => it.id.clone(),
                _ => {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({"error": {"code": "itemNotFound"}})),
                    )
                        .into_response()
                }
            };
            let v: Value = serde_json::from_slice(&body).unwrap();
            let name = v["name"].as_str().unwrap().to_string();
            if m.items
                .iter()
                .any(|i| i.parent_id == parent && i.name == name)
            {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({"error": {"code": "nameAlreadyExists", "message": "exists"}})),
                )
                    .into_response();
            }
            m.next_id += 1;
            let it = Item {
                id: format!("i{}", m.next_id),
                parent_id: parent,
                name,
                is_dir: v.get("folder").is_some(),
                data: vec![],
            };
            m.items.push(it.clone());
            (StatusCode::CREATED, Json(item_json(&m.base, &it))).into_response()
        }
        (axum::http::Method::PUT, "content") => {
            let (parent_path, name) = match item_path.rsplit_once('/') {
                Some((p, n)) => (p, pct_decode(n)),
                None => ("", pct_decode(item_path)),
            };
            let Some(parent_id) = resolve_path(&m, parent_path).map(|i| i.id.clone()) else {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": {"code": "itemNotFound"}})),
                )
                    .into_response();
            };
            m.simple_puts += 1;
            let it = upsert_file(&mut m, &parent_id, &name, body.to_vec());
            (StatusCode::OK, Json(item_json(&m.base, &it))).into_response()
        }
        (axum::http::Method::POST, "createUploadSession") => {
            let (parent_path, name) = match item_path.rsplit_once('/') {
                Some((p, n)) => (p, pct_decode(n)),
                None => ("", pct_decode(item_path)),
            };
            let Some(parent_id) = resolve_path(&m, parent_path).map(|i| i.id.clone()) else {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": {"code": "itemNotFound"}})),
                )
                    .into_response();
            };
            m.next_id += 1;
            let sid = format!("sess{}", m.next_id);
            m.sessions.insert(
                sid.clone(),
                UploadSession {
                    parent_id,
                    name,
                    buf: Vec::new(),
                },
            );
            Json(json!({ "uploadUrl": format!("{}/upload/{sid}", m.base) })).into_response()
        }
        (axum::http::Method::PATCH, "") => {
            let Some(id) = resolve_path(&m, item_path).map(|i| i.id.clone()) else {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": {"code": "itemNotFound"}})),
                )
                    .into_response();
            };
            let v: Value = serde_json::from_slice(&body).unwrap();
            let it = m.items.iter_mut().find(|i| i.id == id).unwrap();
            if let Some(new_name) = v.get("name").and_then(|x| x.as_str()) {
                it.name = new_name.to_string();
            }
            if let Some(new_parent) = v.pointer("/parentReference/id").and_then(|x| x.as_str()) {
                it.parent_id = new_parent.to_string();
            }
            let clone = it.clone();
            Json(item_json(&m.base, &clone)).into_response()
        }
        (axum::http::Method::POST, "copy") => {
            let Some(src_id) = resolve_path(&m, item_path).map(|i| i.id.clone()) else {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": {"code": "itemNotFound"}})),
                )
                    .into_response();
            };
            let v: Value = serde_json::from_slice(&body).unwrap();
            let dst_parent = v
                .pointer("/parentReference/id")
                .and_then(|x| x.as_str())
                .unwrap()
                .to_string();
            let new_name = v["name"].as_str().unwrap().to_string();
            copy_subtree(&mut m, &src_id, &dst_parent, &new_name);
            m.next_id += 1;
            let jid = format!("job{}", m.next_id);
            m.copy_jobs.insert(
                jid.clone(),
                CopyJob {
                    polls_left: 1,
                    failed: false,
                },
            );
            (
                StatusCode::ACCEPTED,
                [(header::LOCATION, format!("{}/monitor/{jid}", m.base))],
            )
                .into_response()
        }
        (axum::http::Method::DELETE, "") => {
            let Some(id) = resolve_path(&m, item_path).map(|i| i.id.clone()) else {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": {"code": "itemNotFound"}})),
                )
                    .into_response();
            };
            delete_subtree(&mut m, &id);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

async fn upload_chunk(
    State(s): State<S>,
    Path(sid): Path<String>,
    h: HeaderMap,
    body: AxBytes,
) -> impl IntoResponse {
    // Graph uploadUrl must NOT receive Authorization header.
    assert!(
        h.get(header::AUTHORIZATION).is_none(),
        "uploadUrl must not carry Authorization header"
    );
    let mut m = s.lock().unwrap();
    if m.fail_chunk_once {
        m.fail_chunk_once = false;
        m.chunk_failures += 1;
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": {"code": "serviceNotAvailable", "message": "transient"}})),
        )
            .into_response();
    }
    let cr = h["content-range"].to_str().unwrap();
    let rest = cr.strip_prefix("bytes ").unwrap();
    let (range_part, total_part) = rest.split_once('/').unwrap();
    let (start_s, end_s) = range_part.split_once('-').unwrap();
    let start: usize = start_s.parse().unwrap();
    let end: usize = end_s.parse().unwrap();
    let total: usize = total_part.parse().unwrap();
    assert_eq!(body.len(), end - start + 1);

    let sess = m.sessions.get_mut(&sid).expect("known upload session");
    if sess.buf.len() < total {
        sess.buf.resize(total, 0);
    }
    sess.buf[start..=end].copy_from_slice(&body);
    if end + 1 >= total {
        let done = m.sessions.remove(&sid).unwrap();
        m.session_uploads += 1;
        let it = upsert_file(&mut m, &done.parent_id, &done.name, done.buf);
        return (StatusCode::CREATED, Json(item_json(&m.base, &it))).into_response();
    }
    (
        StatusCode::ACCEPTED,
        Json(json!({"nextExpectedRanges": [format!("{}-", end + 1)]})),
    )
        .into_response()
}

async fn monitor_copy(State(s): State<S>, Path(jid): Path<String>) -> impl IntoResponse {
    let mut m = s.lock().unwrap();
    let job = m.copy_jobs.get_mut(&jid).expect("copy job");
    if job.polls_left > 0 {
        job.polls_left -= 1;
        return Json(json!({"status": "inProgress", "percentageComplete": 50.0}));
    }
    if job.failed {
        return Json(json!({"status": "failed", "statusDescription": "mock copy failure"}));
    }
    Json(json!({"status": "completed", "percentageComplete": 100.0}))
}

async fn cdn_dl(State(s): State<S>, Path(id): Path<String>, h: HeaderMap) -> impl IntoResponse {
    let m = s.lock().unwrap();
    let data = m.items.iter().find(|i| i.id == id).unwrap().data.clone();
    if let Some(r) = h.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        let (a, b) = r.trim_start_matches("bytes=").split_once('-').unwrap();
        let a: usize = a.parse().unwrap();
        let b: usize = if b.is_empty() {
            data.len() - 1
        } else {
            b.parse().unwrap()
        };
        return (
            StatusCode::PARTIAL_CONTENT,
            data[a..=b.min(data.len() - 1)].to_vec(),
        );
    }
    (StatusCode::OK, data)
}

async fn start() -> (S, String) {
    let s: S = Arc::new(Mutex::new(Mock::default()));
    init_mock(&mut s.lock().unwrap());
    let app = Router::new()
        .route("/{tenant}/oauth2/v2.0/token", post(oauth_token))
        .route("/v1.0/me/drive", get(drive_info))
        .route("/v1.0/drives/{id}", get(drive_info))
        .route("/v1.0/me/drive/{*rest}", axum::routing::any(graph_dispatch))
        .route(
            "/v1.0/drives/{id}/{*rest}",
            axum::routing::any(graph_dispatch),
        )
        .route("/upload/{sid}", put(upload_chunk))
        .route("/monitor/{jid}", get(monitor_copy))
        .route("/cdn/{id}", get(cdn_dl))
        .with_state(s.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    s.lock().unwrap().base = base.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (s, base)
}

fn opts(base: &str, extra: &[(&str, &str)]) -> HashMap<String, String> {
    let mut o: HashMap<String, String> = [
        ("client_id", "mock-client-id"),
        ("client_secret", "mock-client-secret"),
        ("tenant", "common"),
        ("refresh_token", "rt-0"),
        ("auth_endpoint", base),
        ("graph_endpoint", &format!("{base}/v1.0")),
        ("retry_base_ms", "1"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for (k, v) in extra {
        o.insert(k.to_string(), v.to_string());
    }
    o
}

async fn collect(s: drivehub_storage::ByteStream) -> Vec<u8> {
    s.map(|c| c.unwrap().to_vec())
        .collect::<Vec<_>>()
        .await
        .concat()
}

#[tokio::test]
async fn onedrive_full_conformance_pagination_range_link_copy_and_space() {
    let (s, base) = start().await;
    let drv = build_driver("onedrive", &opts(&base, &[("upload_part_size", "8")])).unwrap();
    assert_eq!(drv.kind(), "onedrive");

    // Rotate refresh_token and persist via option sink.
    let rotated = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let rot2 = rotated.clone();
    drv.set_option_sink(Arc::new(move |k, v| {
        rot2.lock().unwrap().push((k.to_string(), v.to_string()))
    }));

    // space() returns total / used / free from /me/drive quota.
    let sp = drv.space().await.unwrap().expect("onedrive quota");
    assert_eq!(
        sp,
        DriveSpace {
            total: Some(1_099_511_627_776),
            used: Some(214_748_364_800),
            free: Some(1_099_511_627_776 - 214_748_364_800),
        }
    );
    assert_eq!(
        rotated.lock().unwrap().as_slice(),
        &[("refresh_token".to_string(), "rt-1".to_string())]
    );

    // mkdir (idempotent) + small file simple PUT (<= 8 bytes)
    drv.mkdir("docs/sub").await.unwrap();
    drv.mkdir("docs/sub").await.unwrap();
    drv.write("docs/a.txt", Bytes::from_static(b"01234567"))
        .await
        .unwrap();
    assert_eq!(s.lock().unwrap().simple_puts, 1);
    assert_eq!(drv.stat("docs/a.txt").await.unwrap().size, 8);

    // Direct link returns @microsoft.graph.downloadUrl
    let dl_link = drv
        .link("docs/a.txt", Duration::from_secs(60))
        .await
        .unwrap()
        .expect("direct link");
    assert!(dl_link.contains("/cdn/"));
    assert_eq!(
        drv.link("docs", Duration::from_secs(60)).await.unwrap(),
        None
    );

    // Range & full read
    assert_eq!(
        collect(
            drv.read(
                "docs/a.txt",
                Some(ByteRange {
                    start: 2,
                    end: Some(5)
                })
            )
            .await
            .unwrap()
        )
        .await,
        b"234"
    );
    assert_eq!(
        collect(
            drv.read(
                "docs/a.txt",
                Some(ByteRange {
                    start: 5,
                    end: None
                })
            )
            .await
            .unwrap()
        )
        .await,
        b"567"
    );

    // Large file Upload Session chunked upload (> 8 bytes) with transient 503 chunk retry!
    s.lock().unwrap().fail_chunk_once = true;
    let payload: Vec<u8> = (0..22u8).map(|i| b'a' + i).collect();
    let chunks: Vec<std::io::Result<Bytes>> = vec![
        Ok(Bytes::copy_from_slice(&payload[..10])),
        Ok(Bytes::copy_from_slice(&payload[10..])),
    ];
    let seen = Arc::new(Mutex::new(Vec::<u64>::new()));
    let seen2 = seen.clone();
    let n = drv
        .write_stream(
            "docs/big.bin",
            futures::stream::iter(chunks).boxed(),
            &move |p| seen2.lock().unwrap().push(p),
        )
        .await
        .unwrap();
    assert_eq!(n, 22);
    assert_eq!(*seen.lock().unwrap().last().unwrap(), 22);
    assert_eq!(s.lock().unwrap().chunk_failures, 1);
    assert_eq!(s.lock().unwrap().session_uploads, 1);
    assert_eq!(
        collect(drv.read("docs/big.bin", None).await.unwrap()).await,
        payload
    );

    // Pagination (> 2 children so @odata.nextLink is followed)
    drv.write("docs/b.txt", Bytes::from_static(b"b"))
        .await
        .unwrap();
    let list = drv.list("docs").await.unwrap();
    assert_eq!(list.len(), 4, "must follow @odata.nextLink: {list:?}");

    // copy (async 202 Accepted monitor polling), rename, move, list_recursive, delete
    drv.copy("docs/a.txt", "docs/a_copy.txt").await.unwrap();
    assert_eq!(
        collect(drv.read("docs/a_copy.txt", None).await.unwrap()).await,
        b"01234567"
    );
    drv.rename("docs/a_copy.txt", "docs/a_ren.txt")
        .await
        .unwrap();
    drv.r#move("docs/a_ren.txt", "docs/sub/a_moved.txt")
        .await
        .unwrap();
    assert!(matches!(
        drv.stat("docs/a_ren.txt").await,
        Err(StorageError::NotFound(_))
    ));
    assert_eq!(drv.stat("docs/sub/a_moved.txt").await.unwrap().size, 8);
    assert!(drv.list_recursive("docs").await.unwrap().len() >= 5);

    drv.delete("docs").await.unwrap();
    assert!(matches!(
        drv.stat("docs").await,
        Err(StorageError::NotFound(_))
    ));
    assert!(drv.delete("").await.is_err());
}

#[tokio::test]
async fn onedrive_401_refresh_429_retry_and_root_path_scoping() {
    let (s, base) = start().await;
    let drv = build_driver("onedrive", &opts(&base, &[("drive_id", "drv-main")])).unwrap();
    let rotated = Arc::new(Mutex::new(Vec::<String>::new()));
    let rot2 = rotated.clone();
    drv.set_option_sink(Arc::new(move |_, v| {
        rot2.lock().unwrap().push(v.to_string())
    }));

    drv.mkdir("Photos").await.unwrap();
    drv.write("Photos/pic.jpg", Bytes::from_static(b"jpeg"))
        .await
        .unwrap();

    // Force 401 -> automatic token refresh + rotation + retry succeeds!
    s.lock().unwrap().expire_next_auth = true;
    assert_eq!(drv.list("Photos").await.unwrap().len(), 1);
    assert_eq!(s.lock().unwrap().token_refreshes, 2);
    assert_eq!(rotated.lock().unwrap().last().unwrap(), "rt-2");

    // Transient 429 -> retries with Retry-After and succeeds.
    s.lock().unwrap().throttle_next_n = 2;
    assert_eq!(drv.list("Photos").await.unwrap().len(), 1);

    // Persistent 429 (> max retries) -> surfaces clear 429 error.
    s.lock().unwrap().throttle_next_n = 10;
    let err = drv.list("Photos").await.unwrap_err().to_string();
    assert!(err.contains("429"), "expected 429 error, got: {err}");
    s.lock().unwrap().throttle_next_n = 0;

    // root_path scoping sees only Photos contents at mount root.
    let scoped = build_driver("onedrive", &opts(&base, &[("root_path", "/Photos")])).unwrap();
    let entries = scoped.list("").await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "pic.jpg");

    // Revoked refresh_token surfaces actionable Config error.
    let revoked =
        build_driver("onedrive", &opts(&base, &[("refresh_token", "revoked-rt")])).unwrap();
    let err = revoked.list("").await.unwrap_err();
    assert!(matches!(err, StorageError::Config(_)), "{err:?}");
    assert!(err.to_string().contains("invalid_grant"));

    // OAuth helper build_authorize_url & exchange_code roundtrip.
    let auth_url = onedrive::oauth::build_authorize_url(
        &base,
        "common",
        "mock-client-id",
        "http://localhost:8080/api/mounts/onedrive/callback",
        "state-123",
    );
    assert!(auth_url.contains("offline_access"));
    assert!(auth_url.contains("Files.ReadWrite.All"));
    assert!(auth_url.contains("state=state-123"));

    let http = reqwest::Client::new();
    let tok = onedrive::oauth::exchange_code(
        &http,
        &base,
        "common",
        "mock-client-id",
        Some("mock-client-secret"),
        "valid-auth-code",
        "http://localhost:8080/api/mounts/onedrive/callback",
    )
    .await
    .unwrap();
    assert_eq!(tok.refresh_token, "rt-from-code");
    let dbg = format!("{tok:?}");
    assert!(!dbg.contains("rt-from-code"), "Debug must redact tokens");
}
