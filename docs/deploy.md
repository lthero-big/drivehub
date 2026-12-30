# DriveHub 部署与发布

DriveHub 由 **server**（Rust 单二进制 `drivehub`，axum）、**web**（React + Vite，产物由服务端通过 `DRIVEHUB_WEB_DIR` 托管）、
**Android App**、**Docker 镜像**（base + runtime）组成，四者 **同一个版本号同版本发布**。

## 1. 版本号

- 唯一来源：仓库根目录 [`VERSION`](../VERSION)（semver `X.Y.Z[-pre]`）。
- `scripts/bump-version.sh X.Y.Z` 写入 `VERSION` 并同步：
  `Cargo.toml [workspace.package].version`（及 `Cargo.lock` 中 `drivehub-*`）、`web/package.json` / `package-lock.json`、
  `android/app/build.gradle(.kts)` 的 `versionName` 与 `versionCode = X*10000 + Y*100 + Z`（存在 `android/` 时）、
  `deploy/docker-compose.yml` 默认镜像 tag。
- `scripts/check-version.sh [vX.Y.Z]`：任一处不一致即失败；CI 每次 push 都跑，发布时还要求 tag 与 `VERSION` 相同。
  `server/crates/core/tests/version_file.rs` 也会在 `cargo test` 中校验 `VERSION == CARGO_PKG_VERSION`。
- Docker 镜像 tag = 版本号 + `latest`；base 镜像 tag = `deploy/base.Dockerfile` 内容哈希（只在依赖变化时重建）。

### 版本匹配（DEPTAI-466）

| 字段（`GET /api/version`） | 含义 |
|---|---|
| `server_version` | 服务端发布版本（= `VERSION`） |
| `api_version` | API 大版本，只有破坏性变更才加 1 |
| `min_app_version` / `min_web_version` | 服务端仍支持的最旧 App / Web 版本（`server/crates/core/src/version.rs`） |

客户端在 `/api/v1/*` 请求上带 `x-drivehub-client: app/X.Y.Z`（或 `web/X.Y.Z`）与 `x-drivehub-api: N`：
客户端低于最低版本 → `426 {"status":"client_too_old","min_version":…}`（提示升级 App / 刷新页面）；
客户端 API 大版本高于服务端 → `426 {"status":"server_too_old"}`（需要升级服务端）。
例外：`GET /api/client/android/latest` 与 `GET /api/client/android/download` 仍走鉴权中间件（匿名可访问，错误的 Bearer 仍为 401），但**不做版本门控**，以便过旧的 App 下载升级包。
Web 与服务端总是同包发布（web 产物随服务端一起替换），因此正常部署下 web 永远匹配；Android App 需与服务端同版本或在 `min_app_version` 之上（App 说明见 [docs/android.md](android.md)）。
发版时若引入了旧客户端无法使用的变更，同时上调 `MIN_APP_VERSION` / `MIN_WEB_VERSION`；破坏性 API 变更上调 `API_VERSION`。

## 2. 发布流程

```bash
scripts/bump-version.sh 0.2.0
# 编辑 CHANGELOG.md：把 [Unreleased] 改成 [0.2.0] - YYYY-MM-DD
git commit -am "release: v0.2.0"
git tag v0.2.0 && git push origin main --tags
```

`v*` tag 触发 `.github/workflows/release.yml`（GitLab 等价模板：`deploy/ci/gitlab-ci.yml`，复制为 `/.gitlab-ci.yml` 并挂 runner 后启用）：

| job | 产物 |
|---|---|
| `version` | 校验 tag == `VERSION` == 各处版本 |
| `test` | `cargo test --workspace --locked` |
| `web` | `web/dist` |
| `server`（linux amd64；arm64 用 `ubuntu-24.04-arm` runner，矩阵里已注释） | `drivehub-linux-amd64`、`web.tar.gz`、`drivehub-X.Y.Z-linux-amd64.tar.gz`、`SHA256SUMS`，并冒烟 `/api/version` |
| `docker` | 构建 base → runtime（`drivehub:X.Y.Z` + `drivehub:latest`），容器冒烟，`drivehub-X.Y.Z-docker-amd64.tar.gz` + sha256 |
| `android` | `drivehub-X.Y.Z-android-<signing>.apk` + sha256（未配置密钥时为 `debug-key`，不能用于商店 / 覆盖正式包） |
| `checksums` | 汇总所有构件与总 `SHA256SUMS`，并生成 `release-manifest.json`（含 APK）；仅当提供 `DRIVEHUB_RELEASE_KEY` 时附加 `.sig`，不会在仓库或 CI 里生成密钥 |

构件只上传为 workflow artifacts；推送镜像（ghcr）和创建 GitHub Release 的步骤已写好但注释掉，确定仓库后再打开。
本地打包同一套构件：`scripts/package-release.sh`（输出 `dist/vX.Y.Z/`）；本地镜像：`deploy/build.sh`。

## 3. Docker Compose 部署

```bash
mkdir drivehub && cd drivehub
curl -O <仓库>/deploy/docker-compose.yml          # 或从发布包里取
# 离线镜像：docker load < drivehub-X.Y.Z-docker-amd64.tar.gz
echo "DRIVEHUB_TAG=X.Y.Z" > .env                   # 可选：DRIVEHUB_IMAGE / DRIVEHUB_PORT
docker compose up -d
curl -fsS http://127.0.0.1:8470/api/version
```

- 数据：`./data`（SQLite 数据库、索引、任务等）；配置：`./config/drivehub.toml`（可选，环境变量优先）。
- 容器内以 uid 10001 运行，首次需 `sudo chown -R 10001 data config`。
- 环境变量（SMTP、OAuth、`DRIVEHUB_PUBLIC_URL` 等）见 README「环境变量」，在 compose 里加 `environment:` 即可。
- 可选 Postgres：`docker compose --profile pg up -d`。

### Google / GitHub 登录

第三方登录只对**已绑定的用户**开放：用户先用密码登录，再到「账户 → 安全」绑定。未绑定的账号不能登录，也不会自动注册；邮箱相同、开放注册已打开时也一样。

1. 设置 `DRIVEHUB_PUBLIC_URL` 为用户实际访问的地址（如 `https://drive.example.com`）并重启。未设置时，回调地址会随访问域名变化。反向代理需转发 `Host` 与 `X-Forwarded-Proto`。
2. 在开发者后台创建应用，登记回调地址（须完全一致，也可从「注册与登录」页复制）：

   | 提供方 | 创建位置 | 回调地址 |
   |---|---|---|
   | GitHub | [Settings → Developer settings → OAuth Apps](https://github.com/settings/developers) → New OAuth App，Homepage URL 填公开地址 | `<PUBLIC_URL>/api/auth/oauth/github/callback` |
   | Google | [Google Cloud Console → 凭据](https://console.cloud.google.com/apis/credentials) → 创建 OAuth 客户端 ID，类型选「Web 应用」；首次需先配置同意屏幕 | `<PUBLIC_URL>/api/auth/oauth/google/callback` |

   Google 要求回调地址使用 HTTPS（`localhost` 除外）。同意屏幕处于「测试」状态时，只有测试用户能授权。
3. 在「管理后台 → 注册与登录」填写 Client ID 与 Client Secret，启用并保存，立即生效；再点「检测凭据」。检测通过只说明凭据可用，回调地址请以一次实际登录为准。

**配置优先级**：后台保存过的提供方以数据库为准，否则使用 `DRIVEHUB_OAUTH_<GOOGLE|GITHUB>_CLIENT_ID` / `_CLIENT_SECRET`。「清除配置」后恢复使用环境变量；要停用环境变量提供的登录，关闭启用开关并保存即可。

Client Secret 用主密钥（`DRIVEHUB_MASTER_KEY` 或 `<data_dir>/.master.key`）加密保存。主密钥丢失后，对应登录方式会停用，重新填写 Secret 即可恢复。

**从 v0.2.0 及更早版本升级**：已有绑定继续有效；旧版会按邮箱自动绑定，建议提醒用户在「账户 → 安全」核对。旧版 Android App 的第三方登录将失效，密码登录不受影响。

## 4. 二进制部署

```bash
tar xzf drivehub-X.Y.Z-linux-amd64.tar.gz && cd drivehub-X.Y.Z-linux-amd64
sha256sum -c ../SHA256SUMS --ignore-missing
sudo install -m755 drivehub /opt/drivehub/drivehub && sudo cp -r web /opt/drivehub/web
DRIVEHUB_BIND=0.0.0.0:8470 DRIVEHUB_DATA_DIR=/var/lib/drivehub DRIVEHUB_WEB_DIR=/opt/drivehub/web /opt/drivehub/drivehub
```

运行时依赖：`rclone`（rclone 挂载桥）、`ffmpeg` / `ffprobe`（视频封面、音频内嵌封面提取与公开相册后台时长探测），与 base 镜像一致。

### 公开相册音视频播放与并发限流参数

公开相册的「包含视频」「包含音频」开关默认关闭；开启后访客可通过 `GET /api/g/{slug}/play/{rel}` 在线播放（支持 `Range`，默认禁止下载），服务端按全站 / 单相册 / 单访客三级限制同时播放连接数并在连接断开后立即释放，同时后台低频探测并缓存时长与分辨率（115 挂载不自动批量读取原视频）。完整环境变量与默认值见 [README 核心环境变量](../README.md#核心环境变量)：

- 播放并发：`DRIVEHUB_GALLERY_PLAY_MAX_GLOBAL`（默认 `16`）、`DRIVEHUB_GALLERY_PLAY_MAX_PER_GALLERY`（默认 `8`）、`DRIVEHUB_GALLERY_PLAY_MAX_PER_VISITOR`（默认 `2`）、`DRIVEHUB_GALLERY_PLAY_RETRY_AFTER_SECS`（默认 `5`）
- 播放去重：`DRIVEHUB_GALLERY_PLAY_DEDUP_SECS`（默认 `300` 秒，自最后一次播放/拖动活动与流结束时滑动续期，单次播放仅计 1 次审计/统计）
- 后台探测：`DRIVEHUB_FFPROBE_BIN`、`DRIVEHUB_GALLERY_PROBE_CONCURRENCY`（默认 `2`）、`DRIVEHUB_GALLERY_PROBE_TIMEOUT_SECS`（默认 `10`）、`DRIVEHUB_GALLERY_PROBE_MAX_READ_BYTES`（默认 `4 MiB`）、`DRIVEHUB_GALLERY_PROBE_BACKOFF_SECS`（默认 `60`）

### 可选依赖：Office 文档预览（LibreOffice）

`.pptx`、`.ppt`、`.doc`、`.odt`、`.odp` 在线预览由服务端调用无头 LibreOffice 转换为 PDF 并缓存（`.xlsx` / `.xls` / `.ods` / `.docx` 在浏览器内直接解析，无需 LibreOffice）。

- **Debian / Ubuntu 安装最小无头组件与中文字体**：
  ```bash
  sudo apt-get update
  sudo apt-get install -y --no-install-recommends \
    libreoffice-writer-nogui libreoffice-impress-nogui fonts-noto-cjk
  ```
- **验证安装**：
  ```bash
  soffice --version
  fc-list :lang=zh | head -n 5
  ```
  启动 DriveHub 后，日志将打印 `office PDF preview converter ready`（含检测到的版本与网络命名空间隔离模式）。
- **未安装时的行为**：
  DriveHub 正常启动，其余所有功能（含 `.docx`、`.xlsx`、`.xls`、PDF、图片、音视频、压缩包等预览）不受影响；请求 `GET /api/fs/preview/pdf` 时接口返回 `503` 及稳定错误码 `preview_converter_unavailable`，前端界面提示「服务器未启用此格式的预览」并保留下载按钮。
- **网络隔离说明**：
  在支持 Linux 非特权网络命名空间（`unshare -rn`）或具备 `CAP_SYS_ADMIN`（`unshare -n`）的环境中，DriveHub 会自动在无外部网络路由的隔离命名空间中运行 `soffice`；若受限容器环境禁止创建网络命名空间，则自动降级为独立临时 Profile 安全策略（禁用宏、禁用外部链接自动更新、黑洞代理）叠加 `.pptx` 外部非超链接资源剥离，并在启动日志中记录 `net_isolation=profile-only-fallback`。

systemd 示例：

```ini
[Unit]
Description=DriveHub
After=network-online.target
[Service]
User=drivehub
Environment=DRIVEHUB_BIND=0.0.0.0:8470 DRIVEHUB_DATA_DIR=/var/lib/drivehub DRIVEHUB_WEB_DIR=/opt/drivehub/web
ExecStart=/opt/drivehub/drivehub
Restart=on-failure
[Install]
WantedBy=multi-user.target
```

pm2 亦可：`pm2 start /opt/drivehub/drivehub --name drivehub`（环境变量同上）。

## 5. 升级与回滚

数据库迁移在启动时自动执行且 **只进不退**，所以回滚 = 旧程序 + 升级前的数据备份。

**升级**

1. 阅读 CHANGELOG（注意 `min_app_version` 是否上调——旧 App 会收到 426）。
2. 停服务并备份整个数据目录：
   `systemctl stop drivehub && cp -a /var/lib/drivehub /var/lib/drivehub.bak-$(date +%Y%m%d%H%M)`
   （compose：`docker compose stop && cp -a data data.bak-$(date +%Y%m%d%H%M)`）。
3. 替换二进制 + web 目录（保留旧文件为 `drivehub.prev` / `web.prev`），或 compose 中改 `DRIVEHUB_TAG` 后 `docker compose pull/up -d`。
4. 启动并检查 `GET /api/version` 的 `server_version`、`GET /api/v1/health` 返回 200、登录与列表正常。

**回滚**

1. 停服务。
2. 恢复旧二进制 / web（或把 `DRIVEHUB_TAG` 改回旧版本）。
3. 用升级前备份 **整体替换** 数据目录（新版本可能已执行迁移，旧程序不能直接读新库）：
   `rm -rf /var/lib/drivehub && mv /var/lib/drivehub.bak-<时间> /var/lib/drivehub`。
4. 启动并核对版本号。备份之后产生的数据会丢失，请在维护窗口内操作。

> DEPTAI-484（自动更新）合入后，服务端可自行下载、校验、备份数据库并在健康检查失败时自动回滚；以上手动流程仍是兜底方案。

## Nginx 反向代理注意事项

DriveHub 断点续传接口默认单片大小为 **8 MiB**（后端已禁用 Axum 默认 body 限制）。若前置 Nginx 反向代理，请务必关闭请求体大小限制并关闭请求缓冲，避免大于 1 MiB 的分片或文件被 Nginx 默认 `client_max_body_size 1m` 拦截返回 `413`：

```nginx
client_max_body_size 0;

location / {
    proxy_pass http://127.0.0.1:8470;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection 'upgrade';
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_request_buffering off;
    proxy_read_timeout 600s;
    proxy_send_timeout 600s;
}
```
