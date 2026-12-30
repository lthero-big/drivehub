//! 115 driver against an in-process mock of webapi / proapi / passportapi (test RSA key).
use axum::{
    extract::{Form, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use base64::Engine;
use drivehub_storage::drivers::p115::{self, ec115, qr, UA_DEFAULT};
use drivehub_storage::{build_driver, drivers::p115::m115, ByteRange, DriveSpace, StorageError};
use futures::StreamExt;
use num_bigint::BigUint;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const TEST_N: &str = "c475839b10ef98ed18ce804b2ffc2bb34abe17532e9bd1b3e0186d02d895a4a8ecd23d5e3d65c1d117a35fbaefb17bf4e61c095422fbf71bcfc570537a0e227b3896a689423d4c1d52e689e99f5af70fc110c5c687ddf754e7858248375419f08ed8328151eeaa24fe8dfa8c8d77a55bcd1c84523422fbe2a92fd80286de0507";
const TEST_D: &str = "562a5476868f0fbbadcda46755bc7c4e3ed1f0d902f044a168004e8f98fec9216dfd27fd55607409891c96b81eb8f16d101febd783208fd91adfb5cc67141bfaba40e42961d1e99c423b1673b8dcf1cc9852fda493a1b3c28ee6d583d4bb8b6e5e142122b93fc48f4a8fc6efbb76cce74f813db9bff5fb58bc1d7d3b6a43d4c1";
const COOKIE: &str = "UID=1_A1_1; CID=c; SEID=s; KID=k";

#[derive(Clone)]
struct Obj {
    id: String,
    parent: String,
    name: String,
    dir: bool,
    data: Vec<u8>,
}
#[derive(Default)]
struct Mock {
    objs: Vec<Obj>,
    next: u64,
    base: String,
    server_sk: Vec<u8>,
    pending: HashMap<String, (String, String)>, // oss object -> (dir id, name)
    parts: HashMap<String, std::collections::BTreeMap<u32, Vec<u8>>>,
    rapid_hits: u32,
    sign_checks: u32,
    oss_puts: u32,
    completes: u32,
    expire_files_mode: Option<u16>, // Some(401) -> HTTP 401; Some(99) -> JSON errno 99
    fail_oss_callback_mode: Option<u16>, // Some(203) -> HTTP 203; Some(200) -> JSON state:false
    fail_part_once: bool,
    part_retries_seen: u32,
    qr_statuses: std::collections::VecDeque<(i64, i64, i64)>, // (state, code, data.status)
    block_html_mode: Option<u16>, // Some(405) -> 405 HTML; Some(429) -> 429; Some(200) -> 200 HTML WAF
    block_json_rate_limit: bool,  // 200 text/html + JSON errno 911 rate-limit error
    block_initupload_html: bool,  // 200 text/html + HTML WAF on initupload.php
    cdn_403_html_once: bool,      // 403 nginx HTML once on /dl/{id} to exercise downurl cache retry
    cdn_403_retries_seen: u32,
    thumb_by_id: HashMap<String, String>,
}
type S = Arc<Mutex<Mock>>;

/// Real 115 API endpoints return HTTP 200 with `Content-Type: text/html; charset=UTF-8` and JSON body.
fn p115_json(v: Value) -> Response {
    (
        StatusCode::OK,
        [("content-type", "text/html; charset=UTF-8")],
        v.to_string(),
    )
        .into_response()
}

fn private_op(input: &[u8]) -> Vec<u8> {
    let n = BigUint::parse_bytes(TEST_N.as_bytes(), 16).unwrap();
    let d = BigUint::parse_bytes(TEST_D.as_bytes(), 16).unwrap();
    let r = BigUint::from_bytes_be(input).modpow(&d, &n).to_bytes_be();
    let mut out = vec![0u8; 128 - r.len()];
    out.extend(r);
    out
}

/// Server side of m115: decrypt request -> (client key, json).
fn server_decode(data: &str) -> ([u8; 16], Vec<u8>) {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let mut plain = Vec::new();
    for c in raw.chunks(128) {
        let m = private_op(c);
        let i = m
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, b)| **b == 0)
            .unwrap()
            .0;
        plain.extend_from_slice(&m[i + 1..]);
    }
    let key: [u8; 16] = plain[..16].try_into().unwrap();
    let mut body = plain[16..].to_vec();
    m115::xor_transform(&mut body, &m115::XOR_CLIENT_KEY);
    body.reverse();
    m115::xor_transform(&mut body, &m115::derive_key(&key, 4));
    (key, body)
}

fn server_encode(plain: &[u8], key: &[u8; 16]) -> String {
    let k2 = [7u8; 16];
    let mut body = plain.to_vec();
    m115::xor_transform(&mut body, &m115::derive_key(key, 4));
    body.reverse();
    m115::xor_transform(&mut body, &m115::derive_key(&k2, 12));
    let mut buf = k2.to_vec();
    buf.extend(body);
    let mut out = Vec::new();
    for c in buf.chunks(128 - 11) {
        let mut m = vec![0u8, 1];
        m.extend(std::iter::repeat_n(0xffu8, 128 - c.len() - 3));
        m.push(0);
        m.extend_from_slice(c);
        out.extend(private_op(&m));
    }
    base64::engine::general_purpose::STANDARD.encode(out)
}

fn ok_cookie(h: &HeaderMap) -> bool {
    h.get("cookie").map(|v| v == COOKIE).unwrap_or(false)
}

async fn sso(h: HeaderMap) -> Response {
    p115_json(if ok_cookie(&h) {
        json!({"state": 0, "data": {"user_id": 1}})
    } else {
        json!({"state": 1, "code": 99})
    })
}

async fn files(
    State(s): State<S>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    assert!(ok_cookie(&h));
    let m = s.lock().unwrap();
    if let Some(code) = m.block_html_mode {
        let st = StatusCode::from_u16(code).unwrap_or(StatusCode::METHOD_NOT_ALLOWED);
        if code == 429 {
            return (
                st,
                [
                    ("content-type", "application/json; charset=utf-8"),
                    ("retry-after", "30"),
                ],
                r#"{"state":true,"cid":"0","count":0,"offset":0,"data":[]}"#,
            )
                .into_response();
        }
        return (
            st,
            [
                ("content-type", "text/html; charset=utf-8"),
                ("retry-after", "45"),
            ],
            "<!DOCTYPE html><html><head><title>405 Not Allowed</title></head><body>405</body></html>",
        )
            .into_response();
    }
    if m.block_json_rate_limit {
        return (
            StatusCode::OK,
            [
                ("content-type", "text/html; charset=UTF-8"),
                ("retry-after", "25"),
            ],
            json!({"state": false, "errno": 911, "error": "访问过于频繁，请稍后再试"}).to_string(),
        )
            .into_response();
    }
    if let Some(mode) = m.expire_files_mode {
        if mode == 401 {
            return (
                StatusCode::UNAUTHORIZED,
                [("content-type", "text/html; charset=UTF-8")],
                json!({"state": false}).to_string(),
            )
                .into_response();
        }
        return p115_json(json!({"state": false, "errno": 99, "error": "请重新登录"}));
    }
    let cid = q["cid"].clone();
    let off: usize = q["offset"].parse().unwrap();
    let lim: usize = q["limit"].parse().unwrap();
    let all: Vec<Value> = m.objs.iter().filter(|o| o.parent == cid).map(|o| {
        if o.dir { json!({"cid": o.id, "pid": o.parent, "n": o.name, "t": "1763520000"}) }
        else {
            let mut obj = json!({"fid": o.id, "cid": o.parent, "n": o.name, "s": o.data.len(), "pc": format!("pc{}", o.id), "te": "1763520000"});
            if let Some(u) = m.thumb_by_id.get(&o.id) {
                obj["u"] = json!(u);
            }
            obj
        }
    }).collect();
    let known = cid == "0" || m.objs.iter().any(|o| o.id == cid && o.dir);
    let page: Vec<Value> = all.iter().skip(off).take(lim).cloned().collect();
    p115_json(
        json!({"state": true, "cid": if known { cid.as_str() } else { "0" }, "count": all.len(), "offset": off, "data": page}),
    )
}

async fn index_info(State(s): State<S>, h: HeaderMap) -> Response {
    assert!(ok_cookie(&h));
    let m = s.lock().unwrap();
    if m.expire_files_mode == Some(99) {
        return p115_json(json!({"state": false, "errno": 99, "error": "请重新登录"}));
    }
    p115_json(json!({
        "state": true,
        "data": {
            "space_info": {
                "all_total": { "size": 5_000_000_000_000u64, "size_format": "4.55 TB" },
                "all_use": { "size": 1_250_000_000_000u64, "size_format": "1.14 TB" },
                "all_remain": { "size": 3_750_000_000_000u64, "size_format": "3.41 TB" }
            }
        }
    }))
}

async fn qr_token() -> Response {
    p115_json(json!({
        "state": 1,
        "code": 0,
        "message": "",
        "data": {
            "uid": "qr-uid-001",
            "time": 1763520000,
            "sign": "qr-sign-abc",
            "qrcode": "https://115.com/scan/dg-qr-uid-001"
        }
    }))
}

async fn qr_status(State(s): State<S>) -> Response {
    let mut m = s.lock().unwrap();
    let (state, code, status) = m.qr_statuses.pop_front().unwrap_or((1, 0, 0));
    if state == 0 {
        p115_json(json!({"state": 0, "code": code, "message": "二维码已过期"}))
    } else {
        p115_json(json!({"state": 1, "code": 0, "data": {"status": status}}))
    }
}

async fn qr_login_app(Path(app): Path<String>, Form(f): Form<HashMap<String, String>>) -> Response {
    assert_eq!(f.get("account").map(String::as_str), Some("qr-uid-001"));
    assert_eq!(f.get("app").map(String::as_str), Some(app.as_str()));
    p115_json(json!({
        "state": 1,
        "code": 0,
        "data": {
            "user_id": 8888,
            "user_name": "Test115User",
            "cookie": {
                "UID": "8888_A1_1",
                "CID": "cid_qr",
                "SEID": "seid_qr",
                "KID": "kid_qr"
            }
        }
    }))
}

fn subtree(m: &Mock, id: &str) -> Vec<Obj> {
    let mut v = vec![];
    for o in m.objs.iter().filter(|o| o.parent == id) {
        v.push(o.clone());
        v.extend(subtree(m, &o.id));
    }
    v
}

async fn op(
    State(s): State<S>,
    Path(op): Path<String>,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    let mut m = s.lock().unwrap();
    match op.as_str() {
        "add" => {
            m.next += 1;
            let id = format!("{}", 100 + m.next);
            m.objs.push(Obj {
                id: id.clone(),
                parent: f["pid"].clone(),
                name: f["cname"].clone(),
                dir: true,
                data: vec![],
            });
            p115_json(json!({"state": true, "cid": id, "cname": f["cname"]}))
        }
        "move" => {
            let id = f["fid[0]"].clone();
            m.objs
                .iter_mut()
                .filter(|o| o.id == id)
                .for_each(|o| o.parent = f["pid"].clone());
            p115_json(json!({"state": true}))
        }
        "batch_rename" => {
            let id = f["fid"].clone();
            m.objs
                .iter_mut()
                .filter(|o| o.id == id)
                .for_each(|o| o.name = f[&format!("files_new_name[{id}]")].clone());
            p115_json(json!({"state": true}))
        }
        "copy" => {
            let src = m.objs.iter().find(|o| o.id == f["fid[0]"]).unwrap().clone();
            let mut todo = vec![src.clone()];
            todo.extend(subtree(&m, &src.id));
            let mut map: HashMap<String, String> = HashMap::new();
            for o in todo {
                m.next += 1;
                let nid = format!("{}", 100 + m.next);
                let parent = if o.id == src.id {
                    f["pid"].clone()
                } else {
                    map[&o.parent].clone()
                };
                map.insert(o.id.clone(), nid.clone());
                m.objs.push(Obj {
                    id: nid,
                    parent,
                    ..o
                });
            }
            p115_json(json!({"state": true}))
        }
        _ => p115_json(json!({"state": false, "errno": 1, "error": "bad op"})),
    }
}

async fn rb_delete(State(s): State<S>, Form(f): Form<HashMap<String, String>>) -> Response {
    let mut m = s.lock().unwrap();
    let id = f["fid[0]"].clone();
    let doomed: Vec<String> = std::iter::once(id.clone())
        .chain(subtree(&m, &id).into_iter().map(|o| o.id))
        .collect();
    m.objs.retain(|o| !doomed.contains(&o.id));
    p115_json(json!({"state": true}))
}

async fn downurl(
    State(s): State<S>,
    h: HeaderMap,
    Form(f): Form<HashMap<String, String>>,
) -> Response {
    assert_eq!(h["user-agent"], UA_DEFAULT);
    {
        let m = s.lock().unwrap();
        if let Some(code) = m.block_html_mode {
            let st = StatusCode::from_u16(code).unwrap_or(StatusCode::METHOD_NOT_ALLOWED);
            return (
                st,
                [("content-type", "text/html; charset=utf-8")],
                "<html><body>405 Not Allowed</body></html>",
            )
                .into_response();
        }
    }
    let (key, body) = server_decode(&f["data"]);
    let req: Value = serde_json::from_slice(&body).unwrap();
    let pc = req["pickcode"].as_str().unwrap().to_string();
    let m = s.lock().unwrap();
    let o = m.objs.iter().find(|o| format!("pc{}", o.id) == pc).unwrap();
    let info = json!({ o.id.clone(): {"file_name": o.name, "file_size": o.data.len().to_string(), "pick_code": pc,
        "url": {"url": format!("{}/dl/{}", m.base, o.id), "client": 1, "oss_id": "x"}}});
    p115_json(
        json!({"state": true, "msg": "", "data": server_encode(info.to_string().as_bytes(), &key)}),
    )
}

async fn dl(State(s): State<S>, h: HeaderMap, Path(id): Path<String>) -> Response {
    assert!(ok_cookie(&h));
    let (name, d) = {
        let mut m = s.lock().unwrap();
        if m.cdn_403_html_once {
            m.cdn_403_html_once = false;
            m.cdn_403_retries_seen += 1;
            return (
                StatusCode::FORBIDDEN,
                [("content-type", "text/html; charset=utf-8")],
                "<html><head><title>403 Forbidden</title></head><body>expired link</body></html>",
            )
                .into_response();
        }
        let o = m.objs.iter().find(|o| o.id == id).unwrap();
        (o.name.clone(), o.data.clone())
    };
    let ct = if name.ends_with(".html") || name.ends_with(".htm") {
        "text/html; charset=UTF-8"
    } else {
        "application/octet-stream"
    };
    if let Some(r) = h.get("range").and_then(|v| v.to_str().ok()) {
        let (a, b) = r.trim_start_matches("bytes=").split_once('-').unwrap();
        let a: usize = a.parse().unwrap();
        let b: usize = if b.is_empty() {
            d.len() - 1
        } else {
            b.parse().unwrap()
        };
        return (
            StatusCode::PARTIAL_CONTENT,
            [("content-type", ct)],
            d[a..=b].to_vec(),
        )
            .into_response();
    }
    (StatusCode::OK, [("content-type", ct)], d).into_response()
}

fn sha1u(b: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    Sha1::digest(b).iter().map(|x| format!("{x:02X}")).collect()
}

fn form_decode(s: &str) -> HashMap<String, String> {
    let dec = |v: &str| {
        let b = v.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'+' => out.push(b' '),
                b'%' => {
                    out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).unwrap());
                    i += 2;
                }
                c => out.push(c),
            }
            i += 1;
        }
        String::from_utf8(out).unwrap()
    };
    s.split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (dec(k), dec(v)))
        .collect()
}

fn add_file(m: &mut Mock, dir: &str, name: &str, data: Vec<u8>) {
    m.next += 1;
    let id = format!("u{}", m.next);
    m.objs.push(Obj {
        id,
        parent: dir.into(),
        name: name.into(),
        dir: false,
        data,
    });
}

async fn uploadinfo(h: HeaderMap) -> Response {
    assert!(ok_cookie(&h));
    p115_json(json!({"state": true, "user_id": 42, "userkey": "UKEY", "size_limit": 123}))
}

async fn initupload(
    State(s): State<S>,
    Query(q): Query<HashMap<String, String>>,
    body: axum::body::Bytes,
) -> Response {
    let mut m = s.lock().unwrap();
    if m.block_initupload_html {
        return (
            StatusCode::OK,
            [("content-type", "text/html; charset=UTF-8")],
            "<!DOCTYPE html><html><head><title>安全验证</title></head><body>访问过于频繁</body></html>",
        )
            .into_response();
    }
    let (cpub, _ts) = ec115::Cipher::decode_token(&q["k_ec"]).expect("k_ec");
    let ec = ec115::Cipher::server(&m.server_sk, &cpub).unwrap();
    let f = form_decode(&String::from_utf8(ec.decrypt_request(&body).expect("ec body")).unwrap());
    let (fid, target, size) = (
        f["fileid"].clone(),
        f["target"].clone(),
        f["filesize"].clone(),
    );
    assert_eq!(f["userid"], "42");
    assert_eq!(f["sig"], p115::upload_sig("42", "UKEY", &fid, &target));
    let (sk, sv) = (
        f.get("sign_key").cloned().unwrap_or_default(),
        f.get("sign_val").cloned().unwrap_or_default(),
    );
    assert_eq!(
        f["token"],
        p115::upload_token("42", &fid, &f["t"], &size, &sk, &sv)
    );
    let dir = target.strip_prefix("U_1_").unwrap().to_string();
    let reply = if let Some(src) = m
        .objs
        .iter()
        .find(|o| !o.dir && sha1u(&o.data) == fid)
        .cloned()
    {
        if sk.is_empty() {
            // demand a range proof before accepting the rapid upload
            json!({"statuscode": 0, "status": 7, "sign_key": "SK1", "sign_check": "1-3"})
        } else {
            assert_eq!(sk, "SK1");
            assert_eq!(sv, sha1u(&src.data[1..=3]));
            m.sign_checks += 1;
            m.rapid_hits += 1;
            add_file(&mut m, &dir, &f["filename"], src.data.clone());
            json!({"statuscode": 0, "status": 2, "pickcode": "pcx"})
        }
    } else {
        m.next += 1;
        let obj = format!("obj/{}", m.next);
        m.pending.insert(obj.clone(), (dir, f["filename"].clone()));
        json!({"statuscode": 0, "status": 1, "bucket": "fhnfile", "object": obj,
            "callback": {"callback": "{\"callbackUrl\":\"https://uplb.115.com/3.0/rsacallback.php\"}", "callback_var": "{\"x:scene_id\":\"0\"}"}})
    };
    (
        StatusCode::OK,
        [("content-type", "text/html; charset=UTF-8")],
        ec.encrypt_reply(reply.to_string().as_bytes()),
    )
        .into_response()
}

async fn gettoken() -> Response {
    p115_json(
        json!({"StatusCode": "200", "AccessKeyId": "AK", "AccessKeySecret": "SKEY", "SecurityToken": "STS"}),
    )
}

/// Verifies the OSS V1 signature (canonical x-oss-* headers + sub-resource).
fn oss_verify(method: &str, h: &HeaderMap, bucket: &str, key: &str, q: &HashMap<String, String>) {
    use hmac::{Hmac, Mac};
    let mut xs: Vec<(String, String)> = h
        .iter()
        .filter(|(k, _)| k.as_str().starts_with("x-oss-"))
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap().to_string()))
        .collect();
    xs.sort();
    let canon: String = xs.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let sub = if q.contains_key("uploads") {
        "?uploads".to_string()
    } else if let Some(u) = q.get("uploadId") {
        match q.get("partNumber") {
            Some(p) => format!("?partNumber={p}&uploadId={u}"),
            None => format!("?uploadId={u}"),
        }
    } else {
        String::new()
    };
    let to_sign = format!(
        "{method}\n\n{}\n{}\n{canon}/{bucket}/{key}{sub}",
        h["content-type"].to_str().unwrap(),
        h["date"].to_str().unwrap()
    );
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(b"SKEY").unwrap();
    mac.update(to_sign.as_bytes());
    let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    assert_eq!(
        h["authorization"].to_str().unwrap(),
        format!("OSS AK:{sig}")
    );
    assert_eq!(h["x-oss-security-token"], "STS");
}

fn finish(m: &mut Mock, key: &str, h: &HeaderMap, data: Vec<u8>) {
    let cb = base64::engine::general_purpose::STANDARD
        .decode(h["x-oss-callback"].as_bytes())
        .unwrap();
    assert!(String::from_utf8(cb).unwrap().contains("rsacallback"));
    assert!(h.contains_key("x-oss-callback-var"));
    let (dir, name) = m.pending.remove(key).expect("pending object");
    add_file(m, &dir, &name, data);
}

async fn oss_put(
    State(s): State<S>,
    Path((bucket, key)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let mut m = s.lock().unwrap();
    oss_verify("PUT", &h, &bucket, &key, &q);
    if let (Some(no), Some(uid)) = (q.get("partNumber"), q.get("uploadId")) {
        if m.fail_part_once {
            m.fail_part_once = false;
            m.part_retries_seen += 1;
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                [("etag", String::new())],
                "transient 500".to_string(),
            );
        }
        let no: u32 = no.parse().unwrap();
        m.parts.get_mut(uid).unwrap().insert(no, body.to_vec());
        return (
            StatusCode::OK,
            [("etag", format!("\"p{no}\""))],
            String::new(),
        );
    }
    if let Some(mode) = m.fail_oss_callback_mode {
        m.pending.remove(&key);
        if mode == 203 {
            return (
                StatusCode::NON_AUTHORITATIVE_INFORMATION,
                [("etag", "\"x\"".to_string())],
                "<Error><Code>CallbackFailed</Code></Error>".to_string(),
            );
        }
        return (
            StatusCode::OK,
            [("etag", "\"x\"".to_string())],
            json!({"state": false, "message": "callback rejected"}).to_string(),
        );
    }
    m.oss_puts += 1;
    finish(&mut m, &key, &h, body.to_vec());
    (
        StatusCode::OK,
        [("etag", "\"x\"".to_string())],
        String::new(),
    )
}

async fn oss_post(
    State(s): State<S>,
    Path((bucket, key)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    h: HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let mut m = s.lock().unwrap();
    oss_verify("POST", &h, &bucket, &key, &q);
    if q.contains_key("uploads") {
        let uid = format!("up{}", m.parts.len() + 1);
        m.parts.insert(uid.clone(), Default::default());
        return (
            StatusCode::OK,
            format!("<InitiateMultipartUploadResult><UploadId>{uid}</UploadId></InitiateMultipartUploadResult>"),
        );
    }
    let parts = m.parts.remove(&q["uploadId"]).unwrap();
    let xml = String::from_utf8(body.to_vec()).unwrap();
    for no in parts.keys() {
        assert!(xml.contains(&format!(
            "<PartNumber>{no}</PartNumber><ETag>\"p{no}\"</ETag>"
        )));
    }
    if let Some(mode) = m.fail_oss_callback_mode {
        m.pending.remove(&key);
        if mode == 203 {
            return (
                StatusCode::NON_AUTHORITATIVE_INFORMATION,
                "<Error><Code>CallbackFailed</Code></Error>".to_string(),
            );
        }
        return (
            StatusCode::OK,
            json!({"state": false, "message": "multipart callback rejected"}).to_string(),
        );
    }
    m.completes += 1;
    finish(&mut m, &key, &h, parts.into_values().flatten().collect());
    (StatusCode::OK, String::new())
}

async fn start() -> (S, String) {
    let s: S = Arc::new(Mutex::new(Mock::default()));
    s.lock().unwrap().server_sk = SERVER_SK.lock().unwrap().0.clone();
    s.lock().unwrap().objs.push(Obj {
        id: "f1".into(),
        parent: "0".into(),
        name: "hello.txt".into(),
        dir: false,
        data: b"0123456789".to_vec(),
    });
    let app = Router::new()
        .route("/app/1.0/web/1.0/check/sso", get(sso))
        .route("/api/1.0/web/1.0/token/", get(qr_token))
        .route("/get/status/", get(qr_status))
        .route("/app/1.0/{app}/1.0/login/qrcode", post(qr_login_app))
        .route("/files", get(files))
        .route("/files/index_info", get(index_info))
        .route("/files/{op}", post(op))
        .route("/rb/delete", post(rb_delete))
        .route("/app/chrome/downurl", post(downurl))
        .route("/dl/{id}", get(dl))
        .route("/app/uploadinfo", post(uploadinfo))
        .route("/4.0/initupload.php", post(initupload))
        .route("/3.0/gettoken.php", get(gettoken))
        .route(
            "/oss/{bucket}/{*key}",
            axum::routing::put(oss_put).post(oss_post),
        )
        .with_state(s.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    s.lock().unwrap().base = base.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (s, base)
}

/// Test stand-in for 115's static ECDH key: (secret scalar, uncompressed X||Y hex).
static SERVER_SK: std::sync::LazyLock<Mutex<(Vec<u8>, String)>> = std::sync::LazyLock::new(|| {
    use p224::elliptic_curve::sec1::ToEncodedPoint;
    let sk = p224::SecretKey::random(&mut rand_core::OsRng);
    let pk = sk.public_key().to_encoded_point(false);
    let hex: String = pk.as_bytes()[1..]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Mutex::new((sk.to_bytes().to_vec(), hex))
});

fn opts(base: &str, cookie: &str) -> HashMap<String, String> {
    let ec = SERVER_SK.lock().unwrap().1.clone();
    let oss = format!("{base}/oss");
    [
        ("uplb_endpoint", base),
        ("oss_endpoint", oss.as_str()),
        ("ec_remote_pubkey", ec.as_str()),
        ("upload_part_size", "6"),
        ("retry_base_ms", "1"),
        ("cookie", cookie),
        ("webapi_endpoint", base),
        ("proapi_endpoint", base),
        ("passport_endpoint", base),
        ("m115_n", TEST_N),
        ("page_size", "2"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

async fn collect(s: drivehub_storage::ByteStream) -> Vec<u8> {
    s.map(|c| c.unwrap().to_vec())
        .collect::<Vec<_>>()
        .await
        .concat()
}

#[test]
fn ec115_token_and_envelope_roundtrip() {
    let (sk, hex) = SERVER_SK.lock().unwrap().clone();
    let remote: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let c = ec115::Cipher::new(&remote).unwrap();
    let tok = c.encode_token(1_763_520_000_123, 0x5a, 0xa5);
    let (pk, ts) = ec115::Cipher::decode_token(&tok).unwrap();
    assert_eq!(pk, c.pubkey);
    assert_eq!(ts, 1_763_520_000_123u64 as u32);
    let srv = ec115::Cipher::server(&sk, &pk).unwrap();
    let body = c.encrypt(b"appid=0&filename=a+b.txt");
    assert_eq!(
        srv.decrypt_request(&body).unwrap(),
        b"appid=0&filename=a+b.txt"
    );
    let reply = br#"{"status":2,"statuscode":0}"#;
    assert_eq!(c.decrypt(&srv.encrypt_reply(reply)).unwrap(), reply);
    // the real 115 key is a valid P-224 point
    assert!(ec115::Cipher::new(&ec115::REMOTE_PUB).is_ok());
    // signature/token formats (upper-case sha1 / lower-case md5)
    assert_eq!(p115::upload_sig("1", "k", "F", "U_1_0").len(), 40);
    assert_eq!(p115::upload_token("1", "F", "1", "3", "", "").len(), 32);
}

#[tokio::test]
async fn p115_upload_rapid_hit_and_miss() {
    let (s, base) = start().await;
    let drv = build_driver("115", &opts(&base, COOKIE)).unwrap();
    // miss, small -> single OSS PUT with callback
    drv.write("up/a.txt", bytes::Bytes::from_static(b"abc"))
        .await
        .unwrap();
    assert_eq!(
        collect(drv.read("up/a.txt", None).await.unwrap()).await,
        b"abc"
    );
    // hit: same content as the seeded hello.txt -> sign_check retry then rapid (秒传), no OSS
    drv.write("up/copy.txt", bytes::Bytes::from_static(b"0123456789"))
        .await
        .unwrap();
    // miss, large, streamed -> spooled + OSS multipart (part size 6)
    let chunks: Vec<std::io::Result<bytes::Bytes>> = (0..4)
        .map(|i| Ok(bytes::Bytes::from(vec![b'k' + i as u8; 5])))
        .collect();
    let n = drv
        .write_stream("up/big.bin", futures::stream::iter(chunks).boxed(), &|_| {})
        .await
        .unwrap();
    assert_eq!(n, 20);
    let got = collect(drv.read("up/big.bin", None).await.unwrap()).await;
    assert_eq!(&got[..], b"kkkkklllllmmmmmnnnnn");
    // overwrite replaces the old file
    drv.write("up/a.txt", bytes::Bytes::from_static(b"xyz!"))
        .await
        .unwrap();
    assert_eq!(drv.stat("up/a.txt").await.unwrap().size, 4);
    assert_eq!(drv.list("up").await.unwrap().len(), 3);
    let m = s.lock().unwrap();
    assert_eq!((m.rapid_hits, m.sign_checks), (1, 1));
    assert_eq!((m.oss_puts, m.completes), (2, 1));
    assert!(m.pending.is_empty() && m.parts.is_empty());
}

#[test]
fn m115_roundtrip_with_test_key() {
    let rsa = m115::Rsa::new(TEST_N);
    let key = [3u8; 16];
    let payload = br#"{"pickcode":"abc123"}"#;
    let (k, body) = server_decode(&m115::encode(&rsa, payload, &key));
    assert_eq!(k, key);
    assert_eq!(body, payload);
    let long = vec![b'x'; 300]; // multi-block
    assert_eq!(
        m115::decode(&rsa, &server_encode(&long, &key), &key).unwrap(),
        long
    );
}

#[tokio::test]
async fn p115_conformance_against_mock() {
    let (_s, base) = start().await;
    let drv = build_driver("p115", &opts(&base, COOKIE)).unwrap();
    assert_eq!(drv.kind(), "p115");
    drv.mkdir("t/sub").await.unwrap();
    drv.mkdir("t/sub").await.unwrap(); // idempotent
    drv.copy("hello.txt", "t/x.txt").await.unwrap();
    assert_eq!(drv.stat("t/x.txt").await.unwrap().size, 10);
    assert_eq!(
        collect(
            drv.read(
                "t/x.txt",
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
                "t/x.txt",
                Some(ByteRange {
                    start: 7,
                    end: None
                })
            )
            .await
            .unwrap()
        )
        .await,
        b"789"
    );
    assert_eq!(
        collect(drv.read("hello.txt", None).await.unwrap()).await,
        b"0123456789"
    );
    drv.copy("t/x.txt", "t/y.txt").await.unwrap();
    drv.copy("t/x.txt", "t/sub/w.txt").await.unwrap();
    drv.rename("t/y.txt", "t/z.txt").await.unwrap();
    drv.r#move("t/z.txt", "t/sub/z2.txt").await.unwrap();
    assert!(drv.stat("t/z.txt").await.is_err());
    let names: Vec<String> = drv
        .list("t/sub")
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names.len(), 2, "{names:?}"); // pagination with page_size=2 + exact count
    assert_eq!(drv.list_recursive("t").await.unwrap().len(), 4);
    assert_eq!(drv.list("").await.unwrap().len(), 2);
    drv.write("t/n.txt", bytes::Bytes::from_static(b"x"))
        .await
        .unwrap();
    assert_eq!(drv.stat("t/n.txt").await.unwrap().size, 1);
    drv.delete("t").await.unwrap();
    assert!(drv.stat("t").await.is_err());
    assert_eq!(drv.list("").await.unwrap().len(), 1);
}

#[tokio::test]
async fn p115_bad_cookie_and_missing_cookie() {
    let (_s, base) = start().await;
    let drv = build_driver("115", &opts(&base, "UID=bad")).unwrap();
    let err = drv.list("").await.unwrap_err();
    assert!(matches!(err, StorageError::Config(_)));
    assert!(
        err.to_string().contains("99"),
        "expected cookie expiry code 99 diagnostic, got: {err}"
    );
    assert!(build_driver("p115", &HashMap::new()).is_err());
}

#[tokio::test]
async fn p115_qr_state_machine_space_expiry_and_callback_errors() {
    let (s, base) = start().await;
    let http = reqwest::Client::new();

    // 1. QR start + full state machine: waiting -> scanned -> confirmed -> exchange, plus expired & cancelled.
    let sess = qr::start(&http, &base, "tv").await.unwrap();
    assert_eq!(sess.uid, "qr-uid-001");
    assert_eq!(sess.app, "tv");
    assert!(sess.qr_content.contains("qr-uid-001"));
    assert!(qr::normalize_app(Some("unknown_app")).is_err());

    {
        let mut m = s.lock().unwrap();
        m.qr_statuses.push_back((1, 0, 0)); // waiting
        m.qr_statuses.push_back((1, 0, 1)); // scanned
        m.qr_statuses.push_back((1, 0, 2)); // confirmed
        m.qr_statuses.push_back((0, 40199002, 0)); // expired via code
        m.qr_statuses.push_back((1, 0, -2)); // cancelled
    }
    assert_eq!(
        qr::poll(&http, &base, &sess.uid, sess.time, &sess.sign)
            .await
            .unwrap(),
        qr::QrStatus::Waiting
    );
    assert_eq!(
        qr::poll(&http, &base, &sess.uid, sess.time, &sess.sign)
            .await
            .unwrap(),
        qr::QrStatus::Scanned
    );
    assert_eq!(
        qr::poll(&http, &base, &sess.uid, sess.time, &sess.sign)
            .await
            .unwrap(),
        qr::QrStatus::Confirmed
    );
    assert_eq!(
        qr::poll(&http, &base, &sess.uid, sess.time, &sess.sign)
            .await
            .unwrap(),
        qr::QrStatus::Expired
    );
    assert_eq!(
        qr::poll(&http, &base, &sess.uid, sess.time, &sess.sign)
            .await
            .unwrap(),
        qr::QrStatus::Cancelled
    );

    let creds = qr::exchange(&http, &base, &sess.uid, "tv").await.unwrap();
    assert_eq!(
        creds.cookie,
        "UID=8888_A1_1; CID=cid_qr; SEID=seid_qr; KID=kid_qr"
    );
    assert_eq!(creds.user_name.as_deref(), Some("Test115User"));
    assert!(
        !format!("{creds:?}").contains("seid_qr"),
        "Debug must redact cookie"
    );

    // 2. space() returns real quota from /files/index_info.
    let drv = build_driver("p115", &opts(&base, COOKIE)).unwrap();
    let sp = drv.space().await.unwrap().expect("115 space info");
    assert_eq!(
        sp,
        DriveSpace {
            total: Some(5_000_000_000_000),
            used: Some(1_250_000_000_000),
            free: Some(3_750_000_000_000),
        }
    );

    // 3. Multipart upload transient 500 part retry recovers cleanly.
    s.lock().unwrap().fail_part_once = true;
    drv.write("retry/multi.bin", bytes::Bytes::from(vec![b'z'; 15]))
        .await
        .unwrap();
    assert_eq!(s.lock().unwrap().part_retries_seen, 1);

    // 4. OSS callback failure (HTTP 203 CallbackFailed & JSON state:false) surfaces clear diagnostic.
    s.lock().unwrap().fail_oss_callback_mode = Some(203);
    let err203 = drv
        .write("cb/fail203.txt", bytes::Bytes::from_static(b"abc"))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err203.contains("oss callback failed") && err203.contains("203"),
        "{err203}"
    );
    s.lock().unwrap().fail_oss_callback_mode = Some(200);
    let err_json = drv
        .write("cb/fail_multi.bin", bytes::Bytes::from(vec![b'q'; 14]))
        .await
        .unwrap_err()
        .to_string();
    assert!(err_json.contains("oss callback failed"), "{err_json}");
    s.lock().unwrap().fail_oss_callback_mode = None;

    // 5. Runtime Cookie expiry detection (HTTP 401 and JSON errno 99).
    s.lock().unwrap().expire_files_mode = Some(401);
    let err401 = drv.list("").await.unwrap_err();
    assert!(matches!(err401, StorageError::Config(_)));
    assert!(err401.to_string().contains("401"));

    s.lock().unwrap().expire_files_mode = Some(99);
    let err99 = drv.space().await.unwrap_err();
    assert!(matches!(err99, StorageError::Config(_)));
    assert!(err99.to_string().contains("99"));
}

#[tokio::test]
async fn p115_405_html_and_waf_are_rate_limited_never_cookie_expired_or_leaked() {
    let (s, base) = start().await;
    {
        let mut m = s.lock().unwrap();
        m.thumb_by_id
            .insert("f1".into(), format!("{base}/thumb/f1.jpg"));
    }
    let drv = build_driver("p115", &opts(&base, COOKIE)).unwrap();
    // Initial list succeeds and populates optional listing thumbnail.
    let list = drv.list("").await.unwrap();
    assert_eq!(list.len(), 1);
    let th = drv
        .thumbnail("hello.txt")
        .await
        .unwrap()
        .expect("thumbnail from listing u field");
    assert_eq!(th.url, format!("{base}/thumb/f1.jpg"));

    // 1. 405 HTML block on /files -> RateLimited (not Config, no URL/cookie leak).
    s.lock().unwrap().block_html_mode = Some(405);
    let err405 = drv.list("").await.unwrap_err();
    match &err405 {
        StorageError::RateLimited {
            code,
            message,
            retry_after_secs,
        } => {
            assert_eq!(code, p115::RATE_LIMITED_CODE);
            assert_eq!(message, p115::RATE_LIMITED_MSG);
            assert_eq!(*retry_after_secs, 45);
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    let msg = err405.to_string();
    assert!(!msg.contains("http://"), "must not leak URL: {msg}");
    assert!(!msg.contains("SEID"), "must not leak cookie: {msg}");
    assert!(
        !msg.contains("error decoding"),
        "must not leak English reqwest decode error: {msg}"
    );

    // 2. 200 HTML WAF page on /files -> also RateLimited.
    s.lock().unwrap().block_html_mode = Some(200);
    let err200 = drv.list("").await.unwrap_err();
    assert!(
        matches!(err200, StorageError::RateLimited { .. }),
        "expected RateLimited on 200 HTML, got {err200:?}"
    );

    // 3. 429 on /files -> RateLimited even when body looks like JSON.
    s.lock().unwrap().block_html_mode = Some(429);
    let err429 = drv.list("").await.unwrap_err();
    match &err429 {
        StorageError::RateLimited {
            code,
            retry_after_secs,
            ..
        } => {
            assert_eq!(code, p115::RATE_LIMITED_CODE);
            assert_eq!(*retry_after_secs, 30);
        }
        other => panic!("expected RateLimited on 429, got {other:?}"),
    }

    // 4. 405 HTML on downurl -> RateLimited.
    s.lock().unwrap().block_html_mode = Some(405);
    let err_dl = drv.read("hello.txt", None).await.err().unwrap();
    assert!(
        matches!(err_dl, StorageError::RateLimited { .. }),
        "expected RateLimited on downurl 405 HTML, got {err_dl:?}"
    );

    // 5. 200 text/html + JSON errno 911 -> RateLimited (retry-after preserved).
    {
        let mut m = s.lock().unwrap();
        m.block_html_mode = None;
        m.block_json_rate_limit = true;
    }
    let err911 = drv.list("").await.unwrap_err();
    match &err911 {
        StorageError::RateLimited {
            retry_after_secs, ..
        } => assert_eq!(*retry_after_secs, 25),
        other => panic!("expected RateLimited on JSON errno 911, got {other:?}"),
    }
    s.lock().unwrap().block_json_rate_limit = false;

    // 6. 200 HTML WAF page on initupload.php -> RateLimited.
    s.lock().unwrap().block_initupload_html = true;
    let err_up = drv
        .write("blocked.bin", bytes::Bytes::from_static(b"blocked"))
        .await
        .unwrap_err();
    assert!(
        matches!(err_up, StorageError::RateLimited { .. }),
        "expected RateLimited on initupload 200 HTML WAF, got {err_up:?}"
    );
    s.lock().unwrap().block_initupload_html = false;

    // 7. Recovery once 115 stops blocking (cookie was NOT invalidated!).
    let recovered = drv.list("").await.unwrap();
    assert_eq!(recovered.len(), 1);
}

#[tokio::test]
async fn p115_text_html_json_keyword_filenames_and_html_download_succeed() {
    let (s, base) = start().await;
    let html_body =
        b"<!DOCTYPE html><html><head><title>\xe5\xae\x89\xe5\x85\xa8\xe9\xaa\x8c\xe8\xaf\x81</title></head><body><h1>\xe8\xae\xbf\xe9\x97\xae\xe8\xbf\x87\xe4\xba\x8e\xe9\xa2\x91\xe7\xb9\x81</h1></body></html>"
            .to_vec();
    {
        let mut m = s.lock().unwrap();
        // Place keyword filenames first so they land inside the first 512 chars of the JSON body.
        m.objs.insert(
            0,
            Obj {
                id: "kw1".into(),
                parent: "0".into(),
                name: "安全验证指南.pdf".into(),
                dir: false,
                data: b"safe-doc".to_vec(),
            },
        );
        m.objs.insert(
            1,
            Obj {
                id: "kw2".into(),
                parent: "0".into(),
                name: "访问过于频繁排查.txt".into(),
                dir: false,
                data: b"freq-doc".to_vec(),
            },
        );
        m.objs.push(Obj {
            id: "html1".into(),
            parent: "0".into(),
            name: "index.html".into(),
            dir: false,
            data: html_body.clone(),
        });
    }

    let drv = build_driver("p115", &opts(&base, COOKIE)).unwrap();

    // 1. login_check + list with text/html JSON and keyword filenames in first 512 chars.
    let entries = drv.list("").await.unwrap();
    let names: Vec<String> = entries.into_iter().map(|e| e.name).collect();
    assert!(names.contains(&"安全验证指南.pdf".to_string()), "{names:?}");
    assert!(
        names.contains(&"访问过于频繁排查.txt".to_string()),
        "{names:?}"
    );
    assert!(names.contains(&"index.html".to_string()), "{names:?}");

    // 2. Downloading an .html file served with text/html; charset=UTF-8 returns exact bytes.
    let full = collect(drv.read("index.html", None).await.unwrap()).await;
    assert_eq!(full, html_body);

    // 3. Range download on an .html file also succeeds without triggering RateLimited.
    let part = collect(
        drv.read(
            "index.html",
            Some(ByteRange {
                start: 0,
                end: Some(15),
            }),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(part, &html_body[..15]);

    // 4. Expired CDN link returning nginx 403 HTML evicts cached downurl and retries cleanly.
    s.lock().unwrap().cdn_403_html_once = true;
    let retried = collect(drv.read("index.html", None).await.unwrap()).await;
    assert_eq!(retried, html_body);
    assert_eq!(s.lock().unwrap().cdn_403_retries_seen, 1);

    // 5. Space & upload (uploadinfo + initupload with text/html ec115 + gettoken) also succeed.
    assert!(drv.space().await.unwrap().is_some());
    drv.write("安全验证/page.html", bytes::Bytes::from(html_body.clone()))
        .await
        .unwrap();
    let uploaded = collect(drv.read("安全验证/page.html", None).await.unwrap()).await;
    assert_eq!(uploaded, html_body);
}

/// Live 115 test; runs only with DRIVEHUB_TEST_115_COOKIE.
/// Works under a scratch folder `drivehub-live-test/` and cross-copies to a local fs mount.
#[tokio::test]
async fn p115_live_if_configured() {
    let Ok(cookie) = std::env::var("DRIVEHUB_TEST_115_COOKIE") else {
        return;
    };
    let drv = build_driver("p115", &HashMap::from([("cookie".to_string(), cookie)])).unwrap();
    drv.list("").await.expect("115 list root");
    let root = "drivehub-live-test";
    drv.delete(root).await.expect("115 cleanup leftover");
    drv.mkdir(root).await.expect("115 mkdir");
    let data: Vec<u8> = (0..2_000_000u32).map(|i| (i % 251) as u8).collect();
    drv.write(&format!("{root}/a.bin"), bytes::Bytes::from(data.clone()))
        .await
        .expect("115 upload write");
    assert_eq!(
        drv.stat(&format!("{root}/a.bin"))
            .await
            .expect("115 stat upload")
            .size,
        data.len() as u64
    );
    let part = collect(
        drv.read(
            &format!("{root}/a.bin"),
            Some(ByteRange {
                start: 1000,
                end: Some(1100),
            }),
        )
        .await
        .expect("115 range read"),
    )
    .await;
    assert_eq!(part, &data[1000..1100], "115 range bytes");
    drv.copy(&format!("{root}/a.bin"), &format!("{root}/b.bin"))
        .await
        .expect("115 server-side copy");
    drv.rename(&format!("{root}/b.bin"), &format!("{root}/c.bin"))
        .await
        .expect("115 rename");
    let tmp = tempfile::tempdir().unwrap();
    let fs = build_driver(
        "fs",
        &HashMap::from([("root".to_string(), tmp.path().to_string_lossy().to_string())]),
    )
    .unwrap();
    let s = drv
        .read(&format!("{root}/c.bin"), None)
        .await
        .expect("115 read for fs copy");
    assert_eq!(
        fs.write_stream("c.bin", s, &|_| {}).await.unwrap(),
        data.len() as u64,
        "115 -> fs size"
    );
    let s = fs.read("c.bin", None).await.unwrap();
    drv.write_stream(&format!("{root}/d.bin"), s, &|_| {})
        .await
        .expect("fs -> 115 upload stream");
    assert_eq!(
        drv.stat(&format!("{root}/d.bin"))
            .await
            .expect("115 stat stream upload")
            .size,
        data.len() as u64
    );
    drv.delete(root).await.expect("115 final cleanup");
}
