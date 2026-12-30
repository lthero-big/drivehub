# Android App（DEPTAI-477 一期）

Kotlin + Jetpack Compose（Material 3）客户端，代码在 `android/`，版本号与服务端同源（根 `VERSION`）。

## 功能（一期）
- 服务器地址配置；启动时**版本协商**：`GET /api/version` → App 低于 `min_app_version` 提示「请升级 App」，App 的 API 大版本高于服务端提示「服务器过旧」，
  非 DriveHub 地址 / 无法连接也有明确提示；之后所有请求都带 `x-drivehub-client: app/<ver>` + `x-drivehub-api: 1`，服务端 426 同样会被转成升级提示。
- 登录：密码、TOTP 两步验证（`totp_required` → 验证码）、Google / GitHub 登录（系统浏览器授权后回到 App，见下文）。Access token 过期自动 refresh。
- 浏览、搜索、预览（图片 / 视频与音频 ExoPlayer 边下边播 / PDF `PdfRenderer` / 文本）、新建文件夹、重命名、删除。
- 上传 / 下载走 WorkManager：上传用 `/api/fs/uploads` 会话（会话 id 持久化，进程被杀后从服务端 `offset` 续传），下载用 HTTP `Range` 续传 `.part`；前台通知、网络约束、指数退避重试；下载目录 = `Android/data/com.drivehub.app/files/Download`。
- 分享创建（预览 / 下载 / 收集上传、有效期、随机 PIN）与管理（列表、复制取件码、撤销、删除）；取件码领取（含 PIN 与文件夹浏览、下载）。
- 离线缓存：目录列表按 服务器+路径 缓存，断网时显示缓存（带「离线」提示）；预览文件缓存在 cacheDir；已下载文件保留在下载目录。
- 不做（二期）：相册自动备份。

## API 客户端
未使用 OpenAPI 代码生成器：`android/app/.../data/ApiClient.kt` 是基于 `api/openapi.json` 手写的 OkHttp + kotlinx-serialization 客户端（只覆盖 App 用到的接口），
模型见 `Models.kt`。服务端 `version`/`min_app_version` 能力在 DEPTAI-466 已存在，本任务未改服务端。

## 第三方登录（Google / GitHub）

- **登录**：登录页只显示服务器已启用的提供方。点击后在系统浏览器（优先 Custom Tabs）中授权，再回到 App；已启用两步验证的账号继续输入验证码或恢复码。
- **绑定与解绑**：「我的 → 第三方登录」。必须先用密码登录并绑定，之后才能用第三方账号登录。
- **版本要求**：0.2.0 及更早的 App 使用内嵌 WebView，与新服务端不兼容，**需升级 App 后才能使用第三方登录**；新版 App 的第三方登录也需要新版服务端。密码登录都不受影响。

实现要点：
- `OAuthCallbackActivity` 接收 `drivehub://oauth/callback`，在内存中转交后立即关闭；它不进入「最近任务」，启动主界面时不带链接，因此不会重放旧回跳。
- 进行中的流程（`core/OAuth.kt` 的 `OAuthFlows`）保存在 App 私有存储，进程被回收后仍可继续，10 分钟过期。兑换前先删除，每个流程最多兑换一次；state 不匹配或服务器已更换时不兑换。
- 两步验证票据同样保存 5 分钟，切换到验证器 App 不会丢失登录进度。
- 登录令牌只对当前服务器可见（`Prefs.tokensFor`）；连接到不同的服务器时清除旧令牌。

### 接口

规则：只有已绑定的账号能登录，不按邮箱绑定，也不创建用户。授权必须在系统浏览器中打开（流程由浏览器 Cookie 绑定），不能用内嵌 WebView，也不能由 App 自己请求 start。

**登录**
1. 每次随机生成 `code_verifier`（43–128 个 URL 安全字符）和 `app_state`（16–256 个字符，仅限 `A-Z a-z 0-9 - . _ ~`）。
2. 浏览器打开 `GET /api/auth/oauth/{provider}/start?platform=android&code_challenge=<S256>&app_state=<state>`。`code_challenge` = 无填充 base64url(SHA-256(`code_verifier`))。回跳地址固定，出现其他参数（如 `redirect_uri`）返回 400。
3. 回跳 `drivehub://oauth/callback?code=<兑换码>&state=<app_state>`；失败时为 `?error=<错误码>&state=<app_state>`。先核对 `state`。
4. `POST /api/auth/oauth/exchange`，请求体 `{"code": "…", "code_verifier": "…"}`。兑换码 90 秒内有效，只能尝试一次；verifier 错误也会作废。

| `result` | 处理 |
|---|---|
| `session` | `session` 中是登录令牌 |
| `totp_required` | 用 `totp_ticket` 调用 `POST /api/auth/login/totp`（验证码或恢复码） |
| `linked` | 绑定完成 |

**绑定**：`POST /api/auth/oauth/{provider}/link-ticket`（Bearer）返回 `ticket`（60 秒、单次）和 `start_url`；在 `start_url` 后追加上面第 2 步的三个参数，用浏览器打开。兑换时**必须带同一用户的 Bearer 令牌**，此时才写入绑定。长期令牌不会出现在 URL 中。

**查询与解绑**：`GET /api/auth/identities`、`DELETE /api/auth/identities/{provider}`。绑定与解绑只接受登录会话，不接受 API Token。

**错误**：响应体为 `{"error": "…", "code": "OAUTH_…"}`，按 `code` 显示文案，全部错误码与中文文案见 `web/src/lib/oauthErrors.ts`。常见：`OAUTH_NOT_LINKED`、`OAUTH_CANCELLED`、`OAUTH_STATE_INVALID`、`OAUTH_CODE_INVALID`、`OAUTH_TICKET_INVALID`、`OAUTH_IDENTITY_IN_USE`、`OAUTH_PROVIDER_ALREADY_LINKED`、`OAUTH_LAST_LOGIN_METHOD`、`OAUTH_ACCOUNT_DISABLED`。
state 无法识别（过期、重放）时服务端不知道来源是 App，会回到网页显示错误，App 需允许用户直接重试。

## 构建
```bash
# 需要 JDK 17+、Android SDK（platforms;android-35, build-tools;35.0.0），android/local.properties 写 sdk.dir=…
cd android
./gradlew testDebugUnitTest assembleDebug assembleRelease
# APK: app/build/outputs/apk/{debug,release}/
```
- 版本：`scripts/bump-version.sh X.Y.Z` 同步 `versionName` 与 `versionCode = X*10000+Y*100+Z`，`scripts/check-version.sh` 校验（含 android）。
- 签名：CI 配置 secrets `ANDROID_KEYSTORE_B64`（base64 的 .jks）、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS`、`ANDROID_KEY_PASSWORD` 后用发布密钥签名；
  未配置时 release APK 用 debug 密钥签名（文件名含 `debug-key`），可安装测试，**不能用于商店 / 覆盖升级正式签名的包**。
- 发布流水线 `.github/workflows/release.yml` 的 `android` job 跑单测并产出 `drivehub-<ver>-android-<signing>.apk` + SHA256SUMS，汇总进 release 构件。

## 应用内更新（DEPTAI-484）

App 启动协商版本后会请求 `GET /api/client/android/latest`：

- 若发现比当前 `versionName` / `versionCode` 更新的包，主界面与「我的」页提供「下载并安装」。
- 若服务器返回本 App 过旧（`ClientTooOld` / HTTP 426 于其它接口），屏蔽页同样提供该入口（这两个接口**不受**版本门控，旧客户端仍能发现和下载安装包）。

下载后按清单或本地托管信息做 **SHA-256**（及声明的大小）校验，失败则删除文件并提示。安装走系统 `PackageInstaller`：

1. 若尚未授予「安装未知应用」权限，先跳到系统设置页，由用户自行打开；应用不会代为开启。
2. 权限就绪后提交安装会话，**系统仍会再弹出一次安装确认**，应用不会跳过或静默安装。

覆盖安装要求新 APK 与已安装应用使用**同一份签名证书**。证书不一致时系统会拒绝覆盖（冲突 / 签名失败），这是预期行为，不是漏洞绕过点。因此：

- CI 未配置 `ANDROID_KEYSTORE_*` 时，release APK 用 debug 密钥签名（文件名含 `debug-key`），只适合全新安装测试，**不能覆盖正式签名包，也不能上架**。
- 正式发布与应用内覆盖升级必须使用同一把发布密钥。本仓库不存放密钥；也不要把 debug 签名的包当成正式包。

管理员可以把 APK 放到服务端数据目录 `<data>/clients/android/`（优先于更新清单），或在 `scripts/make-release.sh --android path.apk[=versionCode]` / `scripts/emit-release-manifest.sh` 里把 APK 写进已签名的 `release-manifest.json`。本地托管会从文件名解析版本（含 CI 名 `drivehub-<ver>-android-<signing>.apk`），`versionCode` 按 `X*10000+Y*100+Z` 推导，并按版本而不是修改时间选择最新包。

## 界面

- 视觉方案（RHEA-280 方案 C）：与 Web 默认 Paper 皮肤同源的 Dropit 暖纸家族，结构参考 Apple Files（Large Title + Grouped Inset 分组卡片 + 0.5dp 左缩进发丝线），体验参考 PikPak（打开即进入上次的网盘）。
- 主题：`ui/theme/Palette.kt`（`DhColors` 语义色，`ThemeMode`：跟随系统 / 浅色暖纸 `paper` / 深色暖炭 `charcoal`；旧版保存的 `midnight` / `aurora` 自动回退为跟随系统）、`Tokens.kt`（圆角 12dp 卡片、`Hair` 0.5dp 发丝线、动效）。页面只从 `Dh.c` 取颜色；品牌红 `accent` 是唯一强调色，文件类型 / 存储类型小图标使用低饱和单色。
- 不使用：径向光斑或彩色氛围背景、渐变卡片与装饰角标、半透明悬浮底栏和大圆 FAB、彩色光点空态、渐变头像。图片 / 视频预览为纯黑背景。
- 导航：实底 4 Tab 底栏（文件 / 传输 / 分享 / 我的，顶部 0.5dp 细线，内容在底栏上方不会穿透）；再次点「文件」回到「浏览」。上传 / 新建文件夹入口在目录页右上角的 `+`。
- 「浏览」页：「位置」列出全部挂载网盘，「最近」列出最近打开的子文件夹（`Prefs.recentDirs`，退出登录时清空）。冷启动时若上次打开的网盘（`Prefs.lastMount`）仍存在，直接进入该网盘，左上角 `‹ 浏览` 返回；规则在 `ui/NavMemory.kt`。目录页的列表 / 画廊（3 列）选择会被记住。
- 组件放在 `ui/components/`（底栏 `TabBar`、搜索框与筛选胶囊、分组行 `groupItem` / `GroupRow`、缩略图、抽屉、空态、主按钮），页面放在 `ui/screens/`。
- 缩略图：服务端没有缩略图接口，App 用 Coil 拉取 `/api/fs/download?preview=true`，并带上鉴权头。只加载 15 MB 以内的图片和视频，内存与 256 MB 磁盘 LRU 缓存，按 320px 采样解码。每次拉取会被审计记为 `preview`，可在「我的 → 外观」关闭。

## 测试
- `UiModelTest`：三档主题与旧主题键回退、Dropit Paper 色值、上次网盘 / 最近文件夹规则、文件类型筛选、缩略图策略与缓存键、挂载品牌映射。
- 界面截图（可选）：`./gradlew testDebugUnitTest -Pscreenshots` 用 Robolectric + Roborazzi 在 JVM 上渲染浅色暖纸与深色暖炭下的主要页面，输出到 `app/build/screenshots/`（缩略图为代替照片的合成色块）。不加 `-Pscreenshots` 时会跳过。
- `ApiClientTest`（MockWebServer：版本协商、426 映射、登录 / 2FA、refresh、Range 续传、续传上传、取件码 PIN、Android 更新发现 / SHA-256 与大小校验失败会删文件）与 `VersionTest` / `AppUpdateTest`（semver、协商规则、是否有新版本）。
- `OAuthTest` / `OAuthViewModelTest`：回跳解析、PKCE、流程保存与过期、重复回跳、进程回收、更换服务器、两步验证、绑定与解绑。
- `LiveOAuthTest`：用 mock 提供方对真实服务端跑两家的登录、两步验证、绑定和解绑（不经过 Android 浏览器和深链）。服务端须使用全新数据目录并只创建 `admin` 用户，用 `DRIVEHUB_OAUTH_<GOOGLE|GITHUB>_CLIENT_ID` / `_CLIENT_SECRET`（任意值）和 `_AUTH_URL`、`_TOKEN_URL`、`_USERINFO_URL`、GitHub 的 `_EMAILS_URL` 指向 `http://127.0.0.1:<端口>` 的 `/auth`、`/token`、`/user`、`/emails`；测试端设置 `DRIVEHUB_TEST_OAUTH_PORT=<端口>` 及 `DRIVEHUB_TEST_BASE / _PW`。未设置时自动跳过。
- `LiveServerTest`：设置 `DRIVEHUB_TEST_BASE / _USER / _PW`（挂载 `/phone`）后对真实服务端跑核心流程与「不兼容版本」；未设置时自动跳过。
- `scripts/smoke-android-api.sh`：对任意服务端实例用 App 的请求头跑 API 冒烟（版本协商含 426、旧客户端仍能访问 `/api/client/android/latest|download`、登录 + 2FA、列目录、搜索、分块上传与续传、下载 Range、分享、取件码）。

## 许可证

Android App 与 DriveHub 其它部分一样以 AGPL-3.0-only 发布（见仓库根目录 `LICENSE` / `NOTICE`）。
