//! Mount cover & brand-icon search, SSRF-safe remote caching, local upload, and static serving.
//! Adapted from the thub cover pipeline:
//! - Curated cloud-drive brand catalog (zero external latency)
//! - Parallel bounded-timeout search across iTunes App Store artwork, SVGL, and website favicons/OG
//! - Strict SSRF validation (HTTPS only, DNS resolution check against private/loopback/CGNAT IPs,
//!   pinned socket addresses, max 3 redirect hops, 5 MiB size limit)
//! - Image magic-byte & safe-SVG verification before atomic content-addressed persistence
use crate::auth::Principal;
use crate::error::{ApiError, ApiResult, ErrorBody};
use crate::AppState;
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::Response,
    Extension, Json,
};
use drivehub_core::acl::ADMIN_MOUNTS;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path as StdPath, PathBuf};
use std::time::Duration;
use tokio::net::lookup_host;
use url::Url;
use utoipa::{IntoParams, ToSchema};

pub const MAX_COVER_BYTES: usize = 5 * 1024 * 1024;
const SOURCE_TIMEOUT: Duration = Duration::from_secs(4);
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECT_HOPS: usize = 3;
const WEBSITE_HTML_MAX_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CoverSearchItem {
    /// icon | poster | website
    pub kind: String,
    /// itunes | svgl | website | favicon
    pub source: String,
    pub title: String,
    pub image_url: String,
    pub thumb_url: String,
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand_color: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct CoverSearchQuery {
    /// Search keyword (e.g. "OneDrive", "115网盘", "阿里云盘", "dropbox.com")
    pub q: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CoverSearchResp {
    pub items: Vec<CoverSearchItem>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CoverCacheReq {
    /// Remote https:// image URL returned by search or pasted by admin.
    pub url: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct StoredCoverResp {
    /// Local served path `/api/mounts/covers/file/<filename>`
    pub cover_url: String,
    pub filename: String,
    pub format: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Copy)]
struct CuratedDrive {
    title: &'static str,
    aliases: &'static [&'static str],
    itunes_term: &'static str,
    domain: &'static str,
    brand_color: &'static str,
}

const CURATED_DRIVES: &[CuratedDrive] = &[
    CuratedDrive {
        title: "Microsoft OneDrive",
        aliases: &["onedrive", "one drive", "微软网盘", "微软云盘"],
        itunes_term: "Microsoft OneDrive",
        domain: "onedrive.live.com",
        brand_color: "#0078D4",
    },
    CuratedDrive {
        title: "115 网盘",
        aliases: &["115", "p115", "115网盘", "115生活"],
        itunes_term: "115生活",
        domain: "115.com",
        brand_color: "#0086FF",
    },
    CuratedDrive {
        title: "PikPak",
        aliases: &["pikpak", "皮克帕克"],
        itunes_term: "PikPak",
        domain: "mypikpak.com",
        brand_color: "#3B66F5",
    },
    CuratedDrive {
        title: "阿里云盘",
        aliases: &["aliyun", "alipan", "aliyundrive", "阿里云盘", "阿里网盘"],
        itunes_term: "阿里云盘",
        domain: "alipan.com",
        brand_color: "#637DFF",
    },
    CuratedDrive {
        title: "百度网盘",
        aliases: &["baidu", "baidupan", "百度网盘", "百度云"],
        itunes_term: "百度网盘",
        domain: "pan.baidu.com",
        brand_color: "#06A7FF",
    },
    CuratedDrive {
        title: "夸克网盘",
        aliases: &["quark", "夸克", "夸克网盘"],
        itunes_term: "夸克",
        domain: "pan.quark.cn",
        brand_color: "#2F6BFF",
    },
    CuratedDrive {
        title: "迅雷云盘",
        aliases: &["xunlei", "迅雷", "迅雷云盘"],
        itunes_term: "迅雷",
        domain: "pan.xunlei.com",
        brand_color: "#0091FF",
    },
    CuratedDrive {
        title: "天翼云盘",
        aliases: &["189", "cloud189", "天翼", "天翼云盘"],
        itunes_term: "天翼云盘",
        domain: "cloud.189.cn",
        brand_color: "#0078F0",
    },
    CuratedDrive {
        title: "中国移动云盘",
        aliases: &["139", "caiyun", "移动云盘", "和彩云"],
        itunes_term: "中国移动云盘",
        domain: "yun.139.com",
        brand_color: "#0085D0",
    },
    CuratedDrive {
        title: "Google Drive",
        aliases: &["gdrive", "google drive", "谷歌云盘", "谷歌网盘"],
        itunes_term: "Google Drive",
        domain: "drive.google.com",
        brand_color: "#4285F4",
    },
    CuratedDrive {
        title: "Dropbox",
        aliases: &["dropbox"],
        itunes_term: "Dropbox",
        domain: "dropbox.com",
        brand_color: "#0061FF",
    },
    CuratedDrive {
        title: "iCloud Drive",
        aliases: &["icloud", "icloud drive"],
        itunes_term: "iCloud",
        domain: "icloud.com",
        brand_color: "#3693F3",
    },
    CuratedDrive {
        title: "MEGA",
        aliases: &["mega", "mega.nz"],
        itunes_term: "MEGA",
        domain: "mega.io",
        brand_color: "#D9272E",
    },
    CuratedDrive {
        title: "Nextcloud",
        aliases: &["nextcloud"],
        itunes_term: "Nextcloud",
        domain: "nextcloud.com",
        brand_color: "#0082C9",
    },
    CuratedDrive {
        title: "Synology Drive",
        aliases: &["synology", "群晖", "dsm"],
        itunes_term: "Synology Drive",
        domain: "synology.com",
        brand_color: "#B60005",
    },
    CuratedDrive {
        title: "Cloudflare R2",
        aliases: &["r2", "cloudflare", "cloudflare r2"],
        itunes_term: "Cloudflare",
        domain: "cloudflare.com",
        brand_color: "#F38020",
    },
    CuratedDrive {
        title: "Amazon S3",
        aliases: &["s3", "aws", "aws s3", "amazon s3"],
        itunes_term: "AWS Console",
        domain: "aws.amazon.com",
        brand_color: "#FF9900",
    },
    CuratedDrive {
        title: "MinIO",
        aliases: &["minio"],
        itunes_term: "MinIO",
        domain: "min.io",
        brand_color: "#C72E49",
    },
];

// ---------------------------------------------------------------------------
// SSRF protection
// ---------------------------------------------------------------------------

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if a == 0 || a == 10 || a == 127 || a >= 224 {
        return false;
    }
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    if a == 169 && b == 254 {
        return false;
    }
    if a == 172 && (16..=31).contains(&b) {
        return false;
    }
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false;
    }
    if a == 192 && b == 168 {
        return false;
    }
    if a == 198 && ((b == 18 || b == 19) || (b == 51 && c == 100)) {
        return false;
    }
    if a == 203 && b == 0 && c == 113 {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return false;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let segs = ip.segments();
    if (segs[0] & 0xfe00) == 0xfc00 || (segs[0] & 0xffc0) == 0xfe80 {
        return false;
    }
    if segs[0] == 0x2001 && segs[1] == 0x0db8 {
        return false;
    }
    if segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 {
        return false;
    }
    true
}

pub fn validate_outbound_https_url(raw: &str) -> ApiResult<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(ApiError::bad("远程图片 URL 长度无效"));
    }
    let parsed = Url::parse(trimmed).map_err(|_| ApiError::bad("远程图片 URL 格式无效"))?;
    if parsed.scheme() != "https" {
        return Err(ApiError::bad("仅支持 https:// 图片链接"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ApiError::bad("远程图片 URL 不允许携带凭据"));
    }
    if let Some(port) = parsed.port() {
        if port != 443 {
            return Err(ApiError::bad("仅允许标准 443 端口的 HTTPS 链接"));
        }
    }
    let host = parsed
        .host_str()
        .map(str::to_lowercase)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| ApiError::bad("远程图片 URL 缺少主机名"))?;
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".lan")
    {
        return Err(ApiError::bad("禁止访问内网或本机地址"));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err(ApiError::bad("禁止访问私网/回环 IP 地址"));
        }
    }
    Ok(parsed)
}

async fn resolve_public_addrs(host: &str) -> ApiResult<Vec<SocketAddr>> {
    let addrs: Vec<SocketAddr> = lookup_host((host, 443))
        .await
        .map_err(|_| ApiError::bad("无法解析远程主机域名"))?
        .collect();
    if addrs.is_empty() {
        return Err(ApiError::bad("远程主机无可用解析地址"));
    }
    if addrs.iter().any(|a| !is_public_ip(a.ip())) {
        return Err(ApiError::bad("目标域名解析到非公网地址，已拒绝"));
    }
    Ok(addrs)
}

async fn safe_https_get(
    raw: &str,
    timeout: Duration,
    max_bytes: usize,
) -> ApiResult<(Vec<u8>, String)> {
    let mut current = validate_outbound_https_url(raw)?;
    for _ in 0..=MAX_REDIRECT_HOPS {
        let host = current
            .host_str()
            .ok_or_else(|| ApiError::bad("URL 缺少主机名"))?
            .to_string();
        let addrs = resolve_public_addrs(&host).await?;
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(Policy::none())
            .user_agent("DriveHub/0.1 (+https://github.com/lthero-big/drivehub)")
            .resolve_to_addrs(&host, &addrs)
            .build()
            .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e.to_string()))?;

        let resp = client
            .get(current.clone())
            .send()
            .await
            .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("拉取远程图片失败：{e}")))?;

        if resp.status().is_redirection() {
            let Some(loc) = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(ApiError(
                    StatusCode::BAD_GATEWAY,
                    "远程重定向缺少 Location".into(),
                ));
            };
            let next = current
                .join(loc)
                .map_err(|_| ApiError::bad("远程重定向目标 URL 无效"))?;
            current = validate_outbound_https_url(next.as_str())?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(ApiError(
                StatusCode::BAD_GATEWAY,
                format!("远程服务返回 HTTP {}", resp.status().as_u16()),
            ));
        }
        if let Some(len) = resp.content_length() {
            if len as usize > max_bytes {
                return Err(ApiError::bad(format!(
                    "远程图片体积超过上限（最大 {} MiB）",
                    max_bytes / (1024 * 1024)
                )));
            }
        }
        let ct = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("读取远程响应失败：{e}")))?;
        if bytes.len() > max_bytes {
            return Err(ApiError::bad(format!(
                "远程图片体积超过上限（最大 {} MiB）",
                max_bytes / (1024 * 1024)
            )));
        }
        return Ok((bytes.to_vec(), ct));
    }
    Err(ApiError(
        StatusCode::BAD_GATEWAY,
        "远程重定向次数过多".into(),
    ))
}

// ---------------------------------------------------------------------------
// Image verification & safe persistence
// ---------------------------------------------------------------------------

pub fn verify_image_bytes(
    bytes: &[u8],
    content_type: Option<&str>,
) -> ApiResult<(&'static str, &'static str)> {
    if bytes.is_empty() {
        return Err(ApiError::bad("图片内容为空"));
    }
    if bytes.len() > MAX_COVER_BYTES {
        return Err(ApiError::bad("图片体积超过 5 MiB 上限"));
    }
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Ok(("png", "image/png"));
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Ok(("jpg", "image/jpeg"));
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok(("webp", "image/webp"));
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Ok(("gif", "image/gif"));
    }
    if bytes.len() >= 4
        && bytes[0] == 0x00
        && bytes[1] == 0x00
        && bytes[2] == 0x01
        && bytes[3] == 0x00
    {
        return Ok(("ico", "image/x-icon"));
    }
    let looks_svg = content_type
        .map(|s| s.to_lowercase().contains("svg"))
        .unwrap_or(false)
        || std::str::from_utf8(&bytes[..bytes.len().min(512)])
            .map(|s| s.trim_start().contains("<svg"))
            .unwrap_or(false);
    if looks_svg {
        let text =
            std::str::from_utf8(bytes).map_err(|_| ApiError::bad("SVG 必须是有效的 UTF-8 文本"))?;
        validate_svg_safety(text)?;
        return Ok(("svg", "image/svg+xml"));
    }
    Err(ApiError::bad(
        "不支持的图片格式（支持 PNG / JPEG / WebP / GIF / SVG / ICO）",
    ))
}

pub fn validate_svg_safety(raw: &str) -> ApiResult<()> {
    let lower = raw.to_lowercase();
    if !lower.contains("<svg") {
        return Err(ApiError::bad("无效的 SVG 文件"));
    }
    for forbidden in [
        "<script",
        "javascript:",
        "vbscript:",
        "<foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "data:text/html",
    ] {
        if lower.contains(forbidden) {
            return Err(ApiError::bad("SVG 包含不安全内容，已拒绝"));
        }
    }
    // Reject inline event handlers such as onload=, onclick=, onerror=
    let bytes = lower.as_bytes();
    for i in 0..bytes.len().saturating_sub(4) {
        let prev_sep = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r' | b'/');
        if prev_sep
            && bytes[i] == b'o'
            && bytes[i + 1] == b'n'
            && bytes[i + 2].is_ascii_alphabetic()
        {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                return Err(ApiError::bad("SVG 包含脚本事件属性，已拒绝"));
            }
        }
    }
    Ok(())
}

pub fn is_valid_cover_filename(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    if !matches!(ext, "png" | "jpg" | "webp" | "gif" | "svg" | "ico") {
        return false;
    }
    (16..=64).contains(&stem.len()) && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn covers_dir(st: &AppState) -> PathBuf {
    st.data_dir
        .as_ref()
        .map(|d| d.join("covers"))
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("drivehub-covers-{}", std::process::id()))
        })
}

async fn persist_cover_bytes(
    dir: &StdPath,
    bytes: &[u8],
    content_type: Option<&str>,
) -> ApiResult<StoredCoverResp> {
    let (ext, _) = verify_image_bytes(bytes, content_type)?;
    tokio::fs::create_dir_all(dir).await.map_err(|e| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("创建封面目录失败：{e}"),
        )
    })?;
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest: String = hasher
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect();
    let filename = format!("{digest}.{ext}");
    let dst = dir.join(&filename);
    if !dst.exists() {
        let tmp = dir.join(format!("{filename}.tmp.{:08x}", rand::random::<u32>()));
        tokio::fs::write(&tmp, bytes).await.map_err(|e| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入封面缓存失败：{e}"),
            )
        })?;
        if let Err(e) = tokio::fs::rename(&tmp, &dst).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("保存封面缓存失败：{e}"),
            ));
        }
    }
    Ok(StoredCoverResp {
        cover_url: format!("/api/mounts/covers/file/{filename}"),
        filename,
        format: ext.to_string(),
        bytes: bytes.len(),
    })
}

// ---------------------------------------------------------------------------
// Online cover search sources (iTunes App Store + SVGL + Website favicon/OG)
// ---------------------------------------------------------------------------

fn compact(s: &str) -> String {
    s.trim().to_lowercase()
}

fn match_curated(q: &str) -> Option<&'static CuratedDrive> {
    let n = compact(q);
    if n.is_empty() {
        return None;
    }
    CURATED_DRIVES.iter().find(|b| {
        b.aliases
            .iter()
            .any(|a| n == *a || n.contains(*a) || a.contains(&n))
            || compact(b.title).contains(&n)
    })
}

fn looks_like_domain(q: &str) -> Option<String> {
    let trimmed = q
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_lowercase();
    if trimmed.contains('.')
        && !trimmed.contains(' ')
        && trimmed.len() <= 128
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        Some(trimmed)
    } else {
        None
    }
}

fn upgrade_itunes_artwork(raw: &str) -> String {
    for old in ["60x60bb", "100x100bb", "100x100-75"] {
        if raw.contains(old) {
            return raw.replace(old, "512x512bb");
        }
    }
    raw.to_string()
}

async fn search_itunes(
    term: &str,
    country: Option<&str>,
    brand_color: Option<&str>,
) -> Vec<CoverSearchItem> {
    let mut url = match Url::parse("https://itunes.apple.com/search") {
        Ok(u) => u,
        Err(_) => return Vec::new(),
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("term", term);
        pairs.append_pair("entity", "software");
        pairs.append_pair("limit", "6");
        if let Some(cc) = country {
            pairs.append_pair("country", cc);
        }
    }
    let Ok((bytes, _)) = safe_https_get(url.as_str(), SOURCE_TIMEOUT, WEBSITE_HTML_MAX_BYTES).await
    else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    let Some(arr) = v.get("results").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|it| {
            let name = it.get("trackName")?.as_str()?.trim();
            let raw_art = it
                .get("artworkUrl512")
                .or_else(|| it.get("artworkUrl100"))
                .or_else(|| it.get("artworkUrl60"))?
                .as_str()?;
            if !raw_art.starts_with("https://") {
                return None;
            }
            let hi = upgrade_itunes_artwork(raw_art);
            Some(CoverSearchItem {
                kind: "icon".into(),
                source: "itunes".into(),
                title: name.to_string(),
                image_url: hi.clone(),
                thumb_url: raw_art.to_string(),
                format: "png".into(),
                width: Some(512),
                height: Some(512),
                brand_color: brand_color.map(str::to_string),
            })
        })
        .collect()
}

async fn search_svgl(term: &str, brand_color: Option<&str>) -> Vec<CoverSearchItem> {
    let mut url = match Url::parse("https://api.svgl.app") {
        Ok(u) => u,
        Err(_) => return Vec::new(),
    };
    url.query_pairs_mut().append_pair("search", term);
    let Ok((bytes, _)) = safe_https_get(url.as_str(), SOURCE_TIMEOUT, WEBSITE_HTML_MAX_BYTES).await
    else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .take(6)
        .filter_map(|it| {
            let title = it.get("title")?.as_str()?.trim();
            let route = it.get("route")?;
            let svg_url = route
                .as_str()
                .or_else(|| route.get("light").and_then(|x| x.as_str()))
                .or_else(|| route.get("dark").and_then(|x| x.as_str()))?;
            if !svg_url.starts_with("https://") {
                return None;
            }
            Some(CoverSearchItem {
                kind: "icon".into(),
                source: "svgl".into(),
                title: title.to_string(),
                image_url: svg_url.to_string(),
                thumb_url: svg_url.to_string(),
                format: "svg".into(),
                width: None,
                height: None,
                brand_color: brand_color.map(str::to_string),
            })
        })
        .collect()
}

fn extract_meta_image(
    html: &str,
    base: &Url,
    title: &str,
    brand_color: Option<&str>,
) -> Vec<CoverSearchItem> {
    let mut out = Vec::new();
    let lower = html.to_lowercase();
    for (needle, kind) in [
        ("rel=\"apple-touch-icon\"", "icon"),
        ("rel='apple-touch-icon'", "icon"),
        ("property=\"og:image\"", "poster"),
        ("property='og:image'", "poster"),
        ("rel=\"icon\"", "icon"),
        ("rel='icon'", "icon"),
    ] {
        let mut start = 0usize;
        while let Some(pos) = lower[start..].find(needle) {
            let abs = start + pos;
            start = abs + needle.len();
            let tag_start = lower[..abs].rfind('<').unwrap_or(abs);
            let tag_end = lower[abs..]
                .find('>')
                .map(|o| abs + o + 1)
                .unwrap_or(html.len());
            let tag = &html[tag_start..tag_end];
            let attr_key = if kind == "poster" { "content" } else { "href" };
            if let Some(val) = extract_attr(tag, attr_key) {
                if let Ok(resolved) = base.join(&val) {
                    if resolved.scheme() == "https" {
                        let u = resolved.to_string();
                        let fmt = infer_format(&u);
                        out.push(CoverSearchItem {
                            kind: kind.into(),
                            source: "website".into(),
                            title: format!("{title} ({kind})"),
                            image_url: u.clone(),
                            thumb_url: u,
                            format: fmt.into(),
                            width: None,
                            height: None,
                            brand_color: brand_color.map(str::to_string),
                        });
                    }
                }
            }
            if out.len() >= 4 {
                break;
            }
        }
    }
    out
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let needle = format!("{name}=");
    let idx = lower.find(&needle)? + needle.len();
    let rest = tag[idx..].trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        let v = inner[..end].trim();
        (!v.is_empty()).then(|| v.to_string())
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        let v = rest[..end].trim();
        (!v.is_empty()).then(|| v.to_string())
    }
}

fn infer_format(url: &str) -> &'static str {
    let clean = url.split('?').next().unwrap_or(url).to_lowercase();
    if clean.ends_with(".svg") {
        "svg"
    } else if clean.ends_with(".webp") {
        "webp"
    } else if clean.ends_with(".jpg") || clean.ends_with(".jpeg") {
        "jpg"
    } else if clean.ends_with(".ico") {
        "ico"
    } else {
        "png"
    }
}

async fn search_website(
    domain: &str,
    title: &str,
    brand_color: Option<&str>,
) -> Vec<CoverSearchItem> {
    let mut items = Vec::new();
    let url_str = format!("https://{domain}/");
    if let Ok(base) = Url::parse(&url_str) {
        if let Ok((bytes, ct)) =
            safe_https_get(&url_str, SOURCE_TIMEOUT, WEBSITE_HTML_MAX_BYTES).await
        {
            if ct.to_lowercase().contains("html") || ct.is_empty() {
                if let Ok(html) = std::str::from_utf8(&bytes) {
                    items.extend(extract_meta_image(html, &base, title, brand_color));
                }
            }
        }
    }
    // Always offer a reliable high-res Google favicon candidate as fallback for domains.
    let fav = format!("https://www.google.com/s2/favicons?domain={domain}&sz=256");
    items.push(CoverSearchItem {
        kind: "icon".into(),
        source: "favicon".into(),
        title: format!("{title} Favicon"),
        image_url: fav.clone(),
        thumb_url: fav,
        format: "png".into(),
        width: Some(256),
        height: Some(256),
        brand_color: brand_color.map(str::to_string),
    });
    items
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

/// Searches online official icons/covers for a mount point (admin only).
#[utoipa::path(
    get,
    path = "/api/mounts/covers/search",
    params(CoverSearchQuery),
    responses((status = 200, body = CoverSearchResp), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody))
)]
pub async fn search_mount_covers(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<CoverSearchQuery>,
) -> ApiResult<Json<CoverSearchResp>> {
    st.require_cap(&p, ADMIN_MOUNTS)?;
    let query = q.q.trim();
    if query.is_empty() || query.len() > 120 {
        return Err(ApiError::bad("搜索关键词长度需在 1–120 字符之间"));
    }

    let curated = match_curated(query);
    let itunes_term = curated.map(|b| b.itunes_term).unwrap_or(query);
    let brand_color = curated.map(|b| b.brand_color);
    let domain = looks_like_domain(query).or_else(|| curated.map(|b| b.domain.to_string()));
    let title = curated.map(|b| b.title).unwrap_or(query);
    let has_cjk = query
        .chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
        || itunes_term
            .chars()
            .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));

    let (itunes_cn, itunes_us, svgl, web) = tokio::join!(
        async {
            if has_cjk {
                search_itunes(itunes_term, Some("cn"), brand_color).await
            } else {
                Vec::new()
            }
        },
        search_itunes(itunes_term, None, brand_color),
        search_svgl(query, brand_color),
        async {
            if let Some(d) = domain.as_deref() {
                search_website(d, title, brand_color).await
            } else {
                Vec::new()
            }
        }
    );

    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for item in svgl
        .into_iter()
        .chain(itunes_cn)
        .chain(itunes_us)
        .chain(web)
    {
        if seen.insert(item.image_url.clone()) {
            items.push(item);
        }
        if items.len() >= 18 {
            break;
        }
    }

    Ok(Json(CoverSearchResp { items }))
}

/// Fetches a remote HTTPS cover image safely, verifies it, and caches it locally (admin only).
#[utoipa::path(
    post,
    path = "/api/mounts/covers/cache",
    request_body = CoverCacheReq,
    responses((status = 200, body = StoredCoverResp), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody))
)]
pub async fn cache_mount_cover(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<CoverCacheReq>,
) -> ApiResult<Json<StoredCoverResp>> {
    st.require_cap(&p, ADMIN_MOUNTS)?;
    let (bytes, ct) = safe_https_get(&req.url, FETCH_TIMEOUT, MAX_COVER_BYTES).await?;
    let dir = covers_dir(&st);
    let stored = persist_cover_bytes(&dir, &bytes, Some(&ct)).await?;
    Ok(Json(stored))
}

/// Uploads a local image file as a mount cover (raw image body, max 5 MiB, admin only).
#[utoipa::path(
    post,
    path = "/api/mounts/covers/upload",
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses((status = 200, body = StoredCoverResp), (status = 400, body = ErrorBody), (status = 403, body = ErrorBody))
)]
pub async fn upload_mount_cover(
    State(st): State<AppState>,
    Extension(p): Extension<Principal>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> ApiResult<Json<StoredCoverResp>> {
    st.require_cap(&p, ADMIN_MOUNTS)?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let dir = covers_dir(&st);
    let stored = persist_cover_bytes(&dir, &body, ct).await?;
    Ok(Json(stored))
}

/// Serves a locally cached mount cover image with strict filename validation & immutable caching.
#[utoipa::path(
    get,
    path = "/api/mounts/covers/file/{filename}",
    params(("filename" = String, Path, description = "Cached cover filename")),
    responses((status = 200, description = "Cover image bytes"), (status = 404, body = ErrorBody))
)]
pub async fn serve_mount_cover(
    State(st): State<AppState>,
    Path(filename): Path<String>,
) -> ApiResult<Response> {
    if !is_valid_cover_filename(&filename) {
        return Err(ApiError::not_found("cover not found"));
    }
    let path = covers_dir(&st).join(&filename);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| ApiError::not_found("cover not found"))?;
    let ct = match filename.rsplit('.').next().unwrap_or("") {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    };
    let mut b = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, ct)
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::CACHE_CONTROL, "public, max-age=31536000, immutable")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if ct == "image/svg+xml" {
        b = b.header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'",
        );
    }
    Ok(b.body(axum::body::Body::from(bytes)).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_blocks_private_and_local_urls() {
        for bad in [
            "http://example.com/a.png",
            "https://127.0.0.1/a.png",
            "https://10.0.0.1/a.png",
            "https://169.254.169.254/latest/meta-data",
            "https://192.168.1.1/a.png",
            "https://localhost/a.png",
            "https://service.internal/a.png",
            "https://user:pass@example.com/a.png",
            "https://example.com:8443/a.png",
        ] {
            assert!(
                validate_outbound_https_url(bad).is_err(),
                "expected SSRF rejection for {bad}"
            );
        }
        assert!(
            validate_outbound_https_url("https://is1-ssl.mzstatic.com/image/thumb/a.png").is_ok()
        );
    }

    #[test]
    fn image_and_svg_verification_works() {
        let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        assert_eq!(verify_image_bytes(png, None).unwrap().0, "png");
        let svg_ok = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10"/></svg>"#;
        assert_eq!(
            verify_image_bytes(svg_ok, Some("image/svg+xml")).unwrap().0,
            "svg"
        );
        let svg_xss = br#"<svg onload="alert(1)"><script>alert(1)</script></svg>"#;
        assert!(verify_image_bytes(svg_xss, Some("image/svg+xml")).is_err());
        assert!(verify_image_bytes(b"not an image", None).is_err());
    }

    #[test]
    fn filename_validation_prevents_traversal() {
        assert!(is_valid_cover_filename(
            "0123456789abcdef0123456789abcdef.png"
        ));
        assert!(!is_valid_cover_filename("../secret.png"));
        assert!(!is_valid_cover_filename("0123456789abcdef.html"));
        assert!(!is_valid_cover_filename("short.png"));
    }
}
