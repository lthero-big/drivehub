<div align="center">

# DriveHub

**自托管多网盘统一管理 · 公开展厅 · 多模态 AI 图像检索**

[![Release](https://img.shields.io/github/v/release/lthero-big/drivehub?style=flat-square&color=c83e1c)](https://github.com/lthero-big/drivehub/releases)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0--only-blue?style=flat-square)](LICENSE)
[![Docker GHCR](https://img.shields.io/badge/docker-ghcr.io%2Flthero--big%2Fdrivehub-2496ED?style=flat-square&logo=docker&logoColor=white)](https://github.com/lthero-big/drivehub/pkgs/container/drivehub)
[![Docker Hub](https://img.shields.io/badge/dockerhub-lthero1%2Fdrivehub-0db7ed?style=flat-square&logo=docker&logoColor=white)](https://hub.docker.com/r/lthero1/drivehub)

Rust 单二进制后端 · React + TypeScript 暖纸设计系统 · Android 原生客户端

<br />

<img src="docs/images/gallery-wall-exif.webp" alt="DriveHub 公开展厅 — 无限漫游拼接墙与相机 EXIF 水印相框" width="100%" />

</div>

---

## 核心特性

### 1. 统一多网盘与 WebDAV
- **多存储聚合**：原生支持本地目录（`fs`）、S3 / Cloudflare R2、WebDAV，以及移植自 OpenList 的 **PikPak**、**115** 原生驱动；同时兼容 `rclone serve webdav` / OpenList `/dav` 桥接。
- **高效文件操作**：统一虚拟目录树（`/<挂载名>/<路径>`）、HTTP `Range` 断点下载与 S3 直链重定向、8 MiB 分片断点续传、跨网盘异步复制/移动任务（SQLite 持久化，重启续跑）、标签分类与多格式在线预览。
- **内置全文检索**：基于 `tantivy` + `jieba` 中文分词，支持 `ext: size: mount:` 筛选语法与目录前缀范围限定（`GET /api/search?prefix=`）。
- **标准 WebDAV 服务**：`/dav/` 挂载入口，与 Web/API、搜索共享同一套权限引擎，支持应用专用密码与个人 API Token。

### 2. 公开展厅（`/g/`）
- **零登录独立展厅**：将任意网盘目录一键发布为公开/密码/私密展厅（`/g/` 总览与 `/g/{slug}` 展厅），支持暖纸白 / 暗房黑双主题与移动端适配；可按需开启「包含视频」「包含音频」（默认关闭，访客仅在线播放，下载由「允许下载」控制）。
- **三大沉浸展示视图**：
  - **无限漫游拼接墙（默认）**：`12×8` Bravais 无缝拼贴 + 360° 惯性漫游 + 中间裂隙导览柱 + `0° / -10°` 倾斜视角 + 按时间/月份/章节切换 + 底部按月时间轴。
  - **Photo Deck 相纸叠卡**：微倾白边物理相纸叠卡、弹簧甩飞翻页、双位里程表与照片主色动态氛围底色。
  - **3D 弯曲版画廊**：原生 WebGL1（零重型 3D 依赖）环形展厅，支持第一人称漫游、点击拉近聚焦、全日期虚拟滑窗流式换画与 2D 自动降级。
- **相机 EXIF 外框水印 & 一键导出**：内置 Leica、Nikon Z、Fujifilm、Sony α、Canon、Hasselblad、Ricoh GR、Apple、DJI 等矢量品牌徽标，支持经典水印框 / 画廊装裱 / 无框切换，全屏灯箱支持纯前端 Canvas 一键导出相框图。
- **全栈性能优化**：服务端有损 WebP 多级缩略图（`480px` / `1440px`，自动 EXIF 方向校正）、`gzip`/`br` 响应压缩、内容指纹 `immutable` 强缓存与零闪屏渐进大图升级。

### 3. 多模态 AI 图像说明与语义向量检索
- **多风格 AI 图像解读**：默认对接 `gemini-2.5-flash`（同时支持任意 OpenAI-compatible 视觉接口），自动生成中文标题、策展文案与 `#AI标签`；严守双轨机制，绝不覆盖用户手写故事。
- **原生多模态向量检索**：基于 `gemini-embedding-2` 将照片直接编码为 L2 归一化 `768` 维向量并存入本地 SQLite（**无需额外搭建外部向量数据库**）。
- **文搜图 & 三视图找相似**：按 `/` 或 `Cmd/Ctrl+K` 唤起居中模糊 **Spotlight 搜索面板**，支持自然语言语义 + 关键词混合检索；拼接墙、相纸叠卡与 3D 环廊全面打通秒级「找相似」（无向量时自动降级色彩匹配），并配备弹性悬停结果轨与持久导览结果列表。

### 4. 企业级权限、分享与跨端运维
- **账户与安全**：Argon2id 密码哈希、JWT + Refresh 令牌轮换、TOTP 两步验证、Google / GitHub 登录（后台配置、手动绑定）、个人 API Token、登录限流、多设备会话管理与完整审计日志。
- **细粒度子树 ACL**：按匿名 / 已登录 / 用户组 / 用户逐层叠加 `read / download / upload / create / edit / delete / share` 权限，支持目录密码门控、用户根目录隔离与分享取件码。
- **暖纸多皮肤 & Android 客户端**：Web 端内置「暖纸 Paper / Bento 瓷片 / 瑞士网格 Swiss」三套皮肤；配套原生 Android App（Kotlin + Compose），支持暖纸极简视觉、目录内搜索、WorkManager 断点续传、离线目录缓存与应用内更新。
- **安全自动更新**：发布清单采用 **Ed25519 分离签名**校验，支持二进制热备回滚（`VACUUM INTO` 自动备份 + 健康检查失败自动回退）与 Docker 授权一键换新。

---

## 界面预览（暖纸浅色）

### 公开展厅 · 三大展示视图

<table>
  <tr>
    <td width="50%">
      <img src="docs/images/gallery-wall.webp" alt="无限漫游拼接墙" />
      <p align="center"><b>无限漫游拼接墙</b> — 12×8 拼贴、中柱导览、-10° 倾斜与按月时间轴</p>
    </td>
    <td width="50%">
      <img src="docs/images/gallery-deck.webp" alt="Photo Deck 相纸叠卡" />
      <p align="center"><b>Photo Deck 相纸叠卡</b> — 物理相纸翻页、EXIF 徽标与 AI 解读</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/images/gallery-corridor.webp" alt="3D 弯曲版画廊" />
      <p align="center"><b>3D 弯曲版画廊</b> — 原生 WebGL1 环形展厅与全日期滑窗漫游</p>
    </td>
    <td width="50%">
      <img src="docs/images/gallery-ai-spotlight.webp" alt="AI 多模态文搜图 Spotlight" />
      <p align="center"><b>Spotlight 多模态文搜图</b> — 语义 + 关键词混合检索与标签推荐</p>
    </td>
  </tr>
</table>

### 多网盘文件管理 & 公开展厅 AI 后台

<table>
  <tr>
    <td width="50%">
      <img src="docs/images/files-browser.webp" alt="多网盘文件管理主界面" />
      <p align="center"><b>多网盘文件管理</b> — 暖纸 Paper 皮肤、多挂载聚合与侧栏导航</p>
    </td>
    <td width="50%">
      <img src="docs/images/galleries-admin.webp" alt="公开展厅与 AI 索引管理" />
      <p align="center"><b>公开展厅与 AI 批量管理</b> — 缩略图预热、AI 解读与向量索引覆盖度</p>
    </td>
  </tr>
</table>

---

## 快速开始

### 方式一：Docker Compose 部署（推荐）

镜像已同步发布至 **GHCR**（`ghcr.io/lthero-big/drivehub`）与 **Docker Hub**（`lthero1/drivehub`）：

```bash
mkdir -p drivehub/data drivehub/config && cd drivehub
sudo chown -R 10001:10001 data config
```

创建 `docker-compose.yml`：

```yaml
services:
  drivehub:
    image: ghcr.io/lthero-big/drivehub:latest   # 或使用 Docker Hub: lthero1/drivehub:latest
    container_name: drivehub
    restart: unless-stopped
    ports:
      - "8470:8470"
    environment:
      DRIVEHUB_BIND: "0.0.0.0:8470"
      # 可选：对外访问域名（用于 OAuth 回调与分享链接）
      # DRIVEHUB_PUBLIC_URL: "https://drive.example.com"
      # 可选：Gemini API Key（也可在管理后台界面配置）
      # DRIVEHUB_GEMINI_API_KEY: "your-gemini-api-key"
    volumes:
      - ./data:/data
      - ./config:/config
      # 按需挂载宿主机本地目录作为网盘数据源：
      # - /path/to/your/photos:/mnt/photos
```

启动并验证：

```bash
docker compose up -d
curl -fsS http://127.0.0.1:8470/api/version
```

浏览器打开 `http://<你的服务器IP>:8470`，按首次启动引导创建唯一初始管理员账号，随后即可在「管理后台 → 挂载点」添加本地目录、S3、WebDAV、PikPak 或 115 存储。

> 如前置 Nginx 反向代理，建议配置 `client_max_body_size 0;` 与 `proxy_request_buffering off;` 以支持大文件分片上传，详见 [docs/deploy.md](docs/deploy.md)。

### 方式二：预编译单二进制运行

从 [GitHub Releases](https://github.com/lthero-big/drivehub/releases) 下载对应版本的 `drivehub-<version>-linux-amd64.tar.gz` 与 `SHA256SUMS`：

```bash
tar xzf drivehub-0.1.9-linux-amd64.tar.gz
cd drivehub-0.1.9-linux-amd64
DRIVEHUB_BIND=0.0.0.0:8470 \
DRIVEHUB_DATA_DIR=./data \
DRIVEHUB_WEB_DIR=./web \
./drivehub
```

### 方式三：本地源码开发

```bash
# 1. 构建前端
(cd web && npm ci && npm run build)

# 2. 运行测试与服务端
cargo test --workspace
DRIVEHUB_BIND=0.0.0.0:8470 DRIVEHUB_WEB_DIR=web/dist cargo run --bin drivehub
```

---

## 开启公开展厅与 AI 文搜图

1. **配置 AI 模型**：进入「管理后台 → AI 中心 → 模型与通道」，填入 Gemini API Key（或通过环境变量 `DRIVEHUB_GEMINI_API_KEY` 注入；如需中转可填写 `Gemini Base URL`，视觉说明也支持切换为任意 OpenAI-compatible 模型），点击 **测试连通性** 确认视觉与 768 维向量接口均正常。
2. **发布公开展厅**：在文件浏览中对任意目录选择 **发布为公开展厅**，或在左侧「公开展厅」新建展厅，选择默认视图（拼接墙 / 相纸叠卡 / 3D 环廊）、可见性（公开 / 密码 / 私密）与默认主题；如需混排展示音视频，可按需开启「包含视频」「包含音频」开关。
3. **预热与建索引**：在「公开展厅」卡片中依次点击 **预热缩略图** → **批量 AI 解读** → **建立文搜图索引**。完成后访问 `/g/<slug>` 即可体验免登录漫游、按 `/` 自然语言文搜图以及三视图秒级「找相似」。

> 所有 API 密钥仅保存在服务端 SQLite 或环境变量中，管理界面与日志严格掩码且绝不回显明文；公开匿名接口 `/api/g/*` 严格白名单隔离，默认剥离精确 GPS 坐标。

---

## 核心环境变量

更多 TOML 配置与进阶参数见 [docs/deploy.md](docs/deploy.md)。

| 变量 | 默认值 | 说明 |
|---|---|---|
| `DRIVEHUB_BIND` | `0.0.0.0:8470` | 监听地址与端口 |
| `DRIVEHUB_DATA_DIR` | `./data` | 数据目录（SQLite、全文索引、缩略图缓存、自动更新备份） |
| `DRIVEHUB_WEB_DIR` | `./web` | 前端静态产物目录 |
| `DRIVEHUB_PUBLIC_URL` | 请求 Host | 对外完整 URL（用于 OAuth 回调、邮件与分享链接） |
| `DRIVEHUB_JWT_SECRET` | 自动生成并持久化 | JWT 签名密钥（可选） |
| `DRIVEHUB_GEMINI_API_KEY` | – | 公开展厅 AI 视觉与多模态向量默认密钥（兼容 `GEMINI_API_KEY`，后台配置优先） |
| `DRIVEHUB_GEMINI_BASE_URL` | Google 官方端点 | 可选 Gemini API 代理/中转地址 |
| `DRIVEHUB_OPENAI_API_KEY` | – | 可选 OpenAI-compatible 视觉说明密钥（兼容 `OPENAI_API_KEY`） |
| `DRIVEHUB_SMTP_HOST` / `_PORT` / `_USERNAME` / `_PASSWORD` / `_FROM` | log 通道 | SMTP 邮件发信配置（未配置时写入服务端日志） |
| `DRIVEHUB_OAUTH_GOOGLE_CLIENT_ID` / `_CLIENT_SECRET` | – | Google 登录（后台「注册与登录」中保存的配置优先；回调 `<PUBLIC_URL>/api/auth/oauth/google/callback`） |
| `DRIVEHUB_OAUTH_GITHUB_CLIENT_ID` / `_CLIENT_SECRET` | – | GitHub 登录（后台「注册与登录」中保存的配置优先；回调 `<PUBLIC_URL>/api/auth/oauth/github/callback`） |
| `DRIVEHUB_UPDATE_CHECK` | `true` | 设为 `false` 可完全关闭在线更新检查（适用于内网离线环境） |
| `DRIVEHUB_UPDATE_CHANNEL` | `stable` | 自动更新通道（`stable` \| `beta`） |
| `DRIVEHUB_UPDATE_DOCKER_SOCKET` | – | 显式挂载并配置 `docker.sock` 路径后允许容器内一键热更新 |
| `DRIVEHUB_PREVIEW_LIBREOFFICE_BIN` | 自动探测 `soffice` | 显式指定 LibreOffice 可执行文件路径；设为 `disabled` 可主动关闭服务端文档转 PDF |
| `DRIVEHUB_PREVIEW_MAX_FILE_BYTES` | `52428800`（50 MiB） | 服务端 `.pptx` / `.ppt` / `.doc` / `.odt` / `.odp` 转 PDF 的单文件体积上限 |
| `DRIVEHUB_PREVIEW_TIMEOUT_SECS` | `60` | 单次 LibreOffice 转换超时秒数（超时强制结束整个进程组） |
| `DRIVEHUB_PREVIEW_CONCURRENCY` | `2` | 服务端同时运行的 LibreOffice 转换进程数上限 |
| `DRIVEHUB_PREVIEW_MAX_QUEUE` | `8` | 超出并发上限后允许排队等待的转换请求数（超出返回 `429 preview_busy`） |
| `DRIVEHUB_PREVIEW_CACHE_MAX_BYTES` | `536870912`（512 MiB） | `<data_dir>/preview_cache/` PDF 转换缓存总容量上限（超出按最近访问时间自动淘汰） |
| `DRIVEHUB_FFMPEG_BIN` | `ffmpeg` | 视频封面截帧与音频内嵌封面提取使用的 `ffmpeg` 可执行路径（未安装时其余功能正常，视频显示默认图标） |
| `DRIVEHUB_FFPROBE_BIN` | 与 `ffmpeg` 同目录或 `ffprobe` | 公开展厅后台探测视频/音频时长与分辨率使用的 `ffprobe` 路径（未安装时跳过时长探测，不影响列表与播放） |
| `DRIVEHUB_GALLERY_PLAY_MAX_GLOBAL` | `16` | 公开展厅访客在线播放全站最大并发流数（范围 `1–1024`，超限返回 `429` 与 `Retry-After`） |
| `DRIVEHUB_GALLERY_PLAY_MAX_PER_GALLERY` | `8` | 单个公开展厅最大同时播放流数（范围 `1–512`） |
| `DRIVEHUB_GALLERY_PLAY_MAX_PER_VISITOR` | `2` | 单个访客 IP 最大同时播放流数（范围 `1–64`，允许浏览器拖动进度时短时双连接） |
| `DRIVEHUB_GALLERY_PLAY_RETRY_AFTER_SECS` | `5` | 公开展厅播放触发并发上限时响应头 `Retry-After` 建议重试秒数（范围 `1–300`） |
| `DRIVEHUB_GALLERY_PLAY_DEDUP_SECS` | `300` | 同一访客同一媒体自最后一次播放/拖动活动起的滑动去重窗口（秒，`0` 关闭去重；窗口内续期不重复计次） |
| `DRIVEHUB_GALLERY_PROBE_CONCURRENCY` | `2` | 公开展厅后台媒体元信息（时长/宽高）探测并发上限（范围 `1–8`） |
| `DRIVEHUB_GALLERY_PROBE_TIMEOUT_SECS` | `10` | 公开展厅单个媒体后台探测超时秒数（范围 `2–60`） |
| `DRIVEHUB_GALLERY_PROBE_MAX_READ_BYTES` | `4194304`（4 MiB） | 远端网盘单次后台媒体探测最大读取字节上限（115 挂载不自动批量探测） |
| `DRIVEHUB_GALLERY_PROBE_BACKOFF_SECS` | `60` | 后台媒体探测遇到临时上游故障时的初始退避秒数（指数退避至 `1800` 秒，避免密集重试） |
| `DRIVEHUB_VIDEO_COVER_CONCURRENCY` | `4` | 服务端视频封面全局最大并发数（范围 `1–16`） |
| `DRIVEHUB_VIDEO_COVER_P115_CONCURRENCY` | `1` | 115 挂载视频封面独立并发上限（避免并发击穿触发风控） |
| `DRIVEHUB_VIDEO_COVER_P115_INTERVAL_MS` | `1500` | 115 挂载视频封面请求最小间隔（毫秒） |
| `DRIVEHUB_VIDEO_COVER_MOUNT_CONCURRENCY` | `2` | 其他远端网盘单挂载视频封面并发上限（本地 `fs` 默认 `4`） |
| `DRIVEHUB_VIDEO_COVER_MOUNT_INTERVAL_MS` | `200` | 其他远端网盘视频封面请求最小间隔（毫秒） |
| `DRIVEHUB_VIDEO_COVER_CACHE_MAX_BYTES` | `536870912`（512 MiB） | 视频封面磁盘缓存容量上限（`<data_dir>/video_covers`，超出按 LRU 淘汰） |
| `DRIVEHUB_VIDEO_COVER_NEG_TTL_SECS` | `300` | 损坏/不支持视频的短时失败缓存时长（秒；网盘限流与临时故障不长期负缓存） |
| `DRIVEHUB_VIDEO_COVER_TIMEOUT_SECS` | `15` | 单次 `ffmpeg` 截帧超时时长（秒，超时强制终止整个进程组） |
| `DRIVEHUB_VIDEO_COVER_MAX_READ_BYTES` | `16777216`（16 MiB） | 远端视频单次截帧最大读取字节上限 |
| `DRIVEHUB_P115_COOLDOWN_BASE_SECS` | `60` | 115 触发 `405`/HTML 拦截后的初始冷却时长（秒，连续触发指数退避） |
| `DRIVEHUB_P115_COOLDOWN_MAX_SECS` | `1800` | 115 限流冷却时长上限（秒） |
| `DRIVEHUB_P115_PROBE_INTERVAL_SECS` | `15` | 115 冷却期间用户主动打开无缓存目录或重试的最小低频试探间隔（秒） |

---

## 仓库结构与文档

| 路径 | 说明 |
|---|---|
| `server/crates/api` | Axum HTTP 服务（二进制 `drivehub`）、SQLite 迁移、公开展厅与 AI 引擎、OpenAPI（`utoipa`） |
| `server/crates/core` | 配置加载（TOML + `DRIVEHUB_*`）、版本协商、子树 ACL 引擎 |
| `server/crates/storage` | `StorageDriver` 抽象、OpenDAL（fs / S3 / WebDAV）及原生 PikPak / 115 驱动 |
| `server/crates/search` | `tantivy` + `jieba` 中文全文搜索与筛选语法 |
| `server/crates/webdav` | 基于 `dav-server` 的权限受控 WebDAV 服务端 |
| `web/` | React + TypeScript + Vite + Tailwind 前端与公开展厅三视图引擎 |
| `android/` | Kotlin + Jetpack Compose 原生 Android 客户端 |
| `deploy/` | 分层 `base` / `runtime` Dockerfile、`docker-compose.yml` 与 CI 模板 |
| `api/openapi.json` | 完整 OpenAPI 契约（由 CI 自动校验） |
| `VERSION` | Server / Web / Android / Docker 统一版本号来源（`scripts/bump-version.sh` 同步） |

**延伸文档**
- 部署、Google / GitHub 登录配置、升级回滚、Nginx 反代与统一发版流程：[docs/deploy.md](docs/deploy.md)
- PikPak / 115 原生网盘驱动说明：[docs/native-drivers.md](docs/native-drivers.md)
- Android 客户端功能与构建指南：[docs/android.md](docs/android.md)
- 版本更新日志：[CHANGELOG.md](CHANGELOG.md)

<details>
<summary>展开查看：核心 API 概览与版本协商 / 自动更新机制</summary>

### 版本协商
- `GET /api/version` 返回 `server_version / api_version / min_app_version / min_web_version / update_available`。
- 客户端请求 `/api/v1/*` 时携带 `x-drivehub-client: app/<ver>`（或 `web/<ver>`）与 `x-drivehub-api: 1`；客户端过旧或服务端过旧统一返回 `426`。
- `GET /api/client/android/latest` 与 `GET /api/client/android/download` 不受版本门控，确保旧版 App 可下载升级包。

### 主要接口分组
- **挂载与文件**：`/api/mounts`、`/api/fs/{list,stat,download,upload,uploads,mkdir,rename,copy,move,delete}`、`/api/tasks`、`/api/search`、`/api/tags/*`
- **认证与权限**：`/api/auth/{status,init,register,login,refresh,logout,sessions,totp/*,tokens,app-passwords,oauth/*}`、`/api/admin/{users,groups,roles,settings,oauth/providers,audit}`、`/api/acl/{rules,gates,effective}`、`/dav/`
- **分享与统计**：`/api/shares`、`/api/s/{code}`、`/api/stats/*`
- **公开展厅与 AI**：`/api/g/{slug}`、`/api/g/{slug}/{thumb,photo,play,search,similar}`、`/api/galleries/*`、`/api/admin/ai/{settings,test}`
- **自动更新**：`/api/admin/update/{status,check,apply,settings}`（基于 Ed25519 签名清单 `release-manifest.json` + `.sig`，升级前 `VACUUM INTO` 自动快照并在健康检查失败时自动回滚）

完整接口定义请参阅 [api/openapi.json](api/openapi.json)。

</details>

---

## 许可证

DriveHub 以 **GNU Affero General Public License v3.0**（`AGPL-3.0-only`）发布，全文见 [LICENSE](LICENSE)。  
因移植了 [OpenList](https://github.com/OpenListTeam/OpenList)（AGPL-3.0）的 115 / PikPak 等原生网盘驱动，本项目自 2026-11-19 起采用 AGPL-3.0 协议；通过网络向用户提供修改版服务时，须按 AGPL-3.0 第 13 条提供对应源码。  
第三方版权与来源声明见 [NOTICE](NOTICE) 与 [THIRD_PARTY.md](THIRD_PARTY.md)。
