# 原生网盘驱动（115 / OneDrive / PikPak）

参考 [OpenList](https://github.com/OpenListTeam/OpenList)（AGPL-3.0，参考提交 `7c26f10`）与
[SheltonZhu/115driver](https://github.com/SheltonZhu/115driver)（MIT）协议实现，代码位于
`server/crates/storage/src/drivers/`，版权与来源见 `NOTICE` / `THIRD_PARTY.md`。

挂载时 `kind` 分别为 `p115`（别名 `115`）、`onedrive`、`pikpak`；Web 管理页「挂载点」可直接配置。
所有敏感凭据（115 Cookie、OneDrive `client_secret` / `refresh_token`、PikPak 密码 / `refresh_token` /
`captcha_token`）均经应用层 **AES-256-GCM** 加密落库，API 与日志零明文回显。

---

## 115 网盘（`kind = "p115"`）

### 方式一：后台扫码登录（推荐）

在 Web 后台「挂载点 → 添加存储 → 115（原生）」中默认展示扫码登录面板：

1. 选择客户端类型（`web` / `android` / `ios` / `tv` / `alipaymini` / `wechatmini` / `qandroid`），服务端调用 `POST /api/mounts/p115/qr/start` 生成二维码。
2. 使用 115 App 扫码并确认；前端轮询 `GET /api/mounts/p115/qr/poll?uid=...&time=...&sign=...` 实时展示 `waiting → scanned → confirmed`（或 `expired` / `cancelled`）。
3. 确认后由服务端拉取 Cookie 并以一次性安全令牌 `qr_token` 暂存于服务端内存（不向浏览器返回原始 Cookie，也不写入日志）；测试连接或保存挂载点时自动换取并加密落库。
4. 若健康检查检测到 Cookie 失效（HTTP `401` 或 115 错误码 `99`），挂载卡片会提供「重新扫码」快捷入口。

### 方式二：手动填写 Cookie（高级）

| 选项 | 说明 |
|---|---|
| `cookie`（或拆分为 `uid` / `cid` / `seid` / `kid`） | `UID=…; CID=…; SEID=…; KID=…`（浏览器登录 115 后获取） |
| `root_id` | 可选，默认 `0`（网盘根目录） |
| `user_agent` | 可选，用于 API（登录/列目录/上传），默认 115Browser UA。下载直链与 CDN 固定使用桌面 Chrome UA（避免 CDN 返回 403 no cookie value） |
| `page_size` | 可选，默认 1000（上限 1150） |
| `upload_part_size` | 可选，OSS 分片大小（字节，默认 16 MiB） |

已实现：扫码登录与 Cookie 校验（`check/sso`）、空间容量查询（`/files/index_info`）、Cookie 过期识别（`401` / `99`）、**访问拦截识别与冷却保护**（先校验 HTTP 状态码与 `Content-Type`，将 `405` HTML / `429` / WAF 拦截页识别为独立限流错误 `p115_rate_limited`，绝不误报 Cookie 失效）、分页列目录、stat、下载（`proapi` downurl，m115 RSA+XOR 信封）与 Range、`mkdir -p`、重命名 / 移动、复制、删除。`link()` 返回 `None`（115 直链绑定 UA/Cookie，Auto 模式自动走服务端代理）。

### 115 防拦截冷却与视频封面策略

- **自动冷却与指数退避**：任一 115 接口返回 `405`/HTML 等拦截响应后，该挂载立即进入冷却（默认初始 `60s`、逐次倍增上限 `1800s`，成功后自动恢复）；冷却期间后台巡检、索引与视频封面请求不再访问 115，其他挂载不受影响。
- **缓存兜底与受限提示**：浏览已缓存目录时，冷却期间直接展示缓存条目并提示「可能不是最新」；无缓存目录返回 HTTP `429`（附 `Retry-After` 与错误码 `p115_rate_limited`）及「115 访问过于频繁，请稍后再试」与重试入口，并串行化低频试探（默认间隔 `15s`，禁止并发重试）；上传、下载、移动等主动操作在冷却期间返回明确提示。
- **挂载健康状态**：受限期间挂载卡片状态如实显示「访问受限」与预计重试时间，不会误报 Cookie 失效或要求重新扫码。
- **视频封面（`GET /api/fs/cover`）**：优先命中服务端磁盘缓存（`<data_dir>/video_covers`），其次抓取网盘自带缩略图（PikPak `thumbnail_link`、OneDrive Graph `/thumbnails`、115 列表响应中确有可用缩略图字段时；严格校验各网盘可信域名与公网 IP 防 SSRF），最后通过无 shell 参数数组的 `ffmpeg` 经本机回环 Range 桥接按需截帧（不把网盘凭据或直链暴露给命令行，限制读取量与超时并支持 `moov` 位于末尾的 MP4）。115 挂载默认封面并发 `1`、间隔 `1500ms`，前端悬停默认不读取 115 原视频。

上传（`RapidUploadOrByOSS`）：`app/uploadinfo` 取 `user_id`/`userkey` → 全文件 SHA1 → `uplb.115.com/4.0/initupload.php`（ec115 信封）；status `7` 时按 `sign_check` 区间补算 SHA1 重试；status `2` 秒传成功；status `1` 走 STS 签名 OSS 单次 PUT 或分片上传（瞬时 5xx/网络错误指数退避重试，显式识别 HTTP `203 CallbackFailed` 与回调 JSON `state: false` 错误）。

限制：不提供离线磁力下载任务管理。

---

## OneDrive（`kind = "onedrive"`）

支持 **OneDrive 个人版（Personal）** 与 **Microsoft 365 / SharePoint（Business / Education）**，基于 Microsoft Graph API v1.0。

### Azure App 配置与回调步骤

1. 打开 [Microsoft Entra / Azure 应用注册](https://portal.azure.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade)，点击 **新注册（New registration）**：
   - **受支持的账户类型**：推荐选择「任何组织目录中的账户和个人 Microsoft 账户」（对应 `tenant = common`）。
   - **重定向 URI（Web）**：填写 `<PUBLIC_URL>/api/mounts/onedrive/callback`（Web 后台 OneDrive 弹窗会直接显示并提供一键复制）。
2. 在应用的 **API 权限** 中确认委托权限包含：`offline_access`、`Files.ReadWrite.All`。
3. 在 **证书和密码** 中创建客户端密码（Client Secret），复制其 **值（Value）** 与应用 **应用程序（客户端）ID**。
4. 凭据配置方式（二选一，支持混合覆盖）：
   - **全局环境变量（推荐）**：
     - `DRIVEHUB_ONEDRIVE_CLIENT_ID`
     - `DRIVEHUB_ONEDRIVE_CLIENT_SECRET`
     - `DRIVEHUB_ONEDRIVE_TENANT`（可选，默认 `common`）
   - **单挂载覆盖**：在 Web 后台 OneDrive 挂载弹窗的「高级选项」中单独填入 `client_id` / `client_secret` / `tenant`（经 AES-256-GCM 加密存储）。
5. 点击「连接 Microsoft 账号授权」完成浏览器 OAuth2 授权回跳，服务端以 CSRF `state` 校验后自动换取 `refresh_token` 并暂存于一次性令牌，保存挂载点时加密落库。后续 Graph 刷新返回的轮换 `refresh_token` 会经 `StorageDriver::set_option_sink` 自动加密回写数据库。

### 配置选项

| 选项 | 说明 |
|---|---|
| `refresh_token` | OAuth2 刷新令牌（扫码/一键授权自动填入，也可在高级选项手动填写） |
| `root_path` | 可选，挂载网盘中的子目录路径（如 `/Photos`），留空挂载根目录 |
| `drive_id` | 可选，指定 SharePoint / M365 特定 Drive ID，留空默认 `/me/drive` |
| `client_id` / `client_secret` / `tenant` | 可选，覆盖全局环境变量中的 Azure App 配置（`tenant` 默认 `common`） |
| `upload_part_size` | 可选，Graph Upload Session 分片大小（默认 10 MiB，生产环境自动对齐 320 KiB 整数倍） |

已实现：OAuth2 授权回跳与 `refresh_token` 自动轮换回写、`401` 自动刷新重试与 `429` `Retry-After` 限流退避、分页列目录（自动跟随 `@odata.nextLink`）、`list_recursive`、`stat`、直链（`@microsoft.graph.downloadUrl`，Auto/Direct 模式直接 302 重定向）、Range 下载、小文件简单 PUT（`<= 4 MiB`）与大文件 Graph Upload Session 分片上传（单片指数退避重试）、`mkdir`、`rename`、`move`、`copy`（自动轮询 `202 Accepted` 异步 `Location` 监控地址）、`delete`、`space()`（读取 `/me/drive` `quota` 总容量/已用/剩余）。

---

## PikPak（`kind = "pikpak"`）

| 选项 | 说明 |
|---|---|
| `username` / `password` | 账号（邮箱或手机号）与密码 |
| `platform` | `web`（默认）/ `android` / `pc`，决定 `client_id` 与 captcha 签名算法 |
| `refresh_token` | 可选；有则先刷新，失效（4126）时回退到密码登录 |
| `captcha_token` | 触发人机验证时，完成验证后填入 |
| `device_id` | 可选，默认 `md5(username+password)`（与 OpenList 一致，便于复用设备） |
| `root_id` | 可选，挂载的根目录 ID，默认网盘根 |
| `skip_verification` | `true` 时忽略 captcha 返回的人机验证链接（同 OpenList，可能触发风控） |
| `upload_part_size` | 可选，OSS 分片大小（字节，默认 16 MiB）；不超过它走单次 PUT，超过走分片（≤10000 片） |

已实现：登录 / token 自动刷新（16、4121、4122）与 `refresh_token` 轮换加密回写、空间容量查询（`/drive/v1/about`）、风控人机验证错误透传（`captcha_required` + `verification_url`，Web 后台测试与健康提示直接给出验证入口与 `captcha_token` 快捷填写）、分页列目录、stat、直链（`web_content_link`）与 Range 下载、`mkdir -p`、重命名 / 移动（`batchMove` + `PATCH`）、复制（`batchCopy`）、删除（`batchTrash`，进回收站）、上传（GCID 秒传判定 + 阿里云 OSS STS 签名；小文件单次 PUT，大文件分片上传，对临时网络/TLS/408/429/5xx 错误执行指数退避单片重试并重签 `Date` 头，4xx 权限错误快速失败）。

限制：
- 不提供离线磁力下载任务管理；
- 分片上传不支持跨进程断点续传（失败超过重试次数后需整文件重传）；
- 触发 PikPak 账号风控时需按提示打开验证链接完成验证并更新 `captcha_token`。

---

## 测试

- **无外部真账号依赖的全量 Mock 测试**：
  ```bash
  cargo test -p drivehub-storage
  cargo test -p drivehub-api --test native_drivers_api
  ```
  覆盖 `tests/onedrive_mock.rs`、`tests/p115_mock.rs`、`tests/pikpak_mock.rs` 及 API 端到端扫码/OAuth/加密测试。
- **可选真实账号集成测试**：设置 `DRIVEHUB_TEST_PIKPAK_USER` / `DRIVEHUB_TEST_PIKPAK_PASS` 或 `DRIVEHUB_TEST_115_COOKIE` 时自动执行 `cargo test -p drivehub-storage` 中的 live 用例。
