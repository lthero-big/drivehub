# Changelog

本项目所有组件（server / web / Android App / Docker 镜像）共用一个版本号，见 `VERSION` 与 [docs/deploy.md](docs/deploy.md)。
格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本遵循 [SemVer](https://semver.org/lang/zh-CN/)。

## [Unreleased]

### 品牌图标更换（RHEA-903）
- **网页**：浏览器标签、登录页与侧栏换成新的硬盘标志（墨黑底、米白图形、橙红点），颜色固定，不随主题或皮肤变化；新增 180×180 的 `apple-touch-icon.png`。
- **Android**：桌面图标改为自适应图标，支持 Android 13 主题图标；登录页与服务器设置页的 `BrandMark` 同步更换。

### 管理后台入口扁平化（RHEA-889）
- **取消「后台设置」层级**：侧栏「管理后台」移除「后台设置」入口，在原位置拆分为独立的「注册与登录」（`#/admin/access`）与「服务状态」（`#/admin/service`），与「系统更新」（`#/admin/update`）和「AI 中心」（`#/admin/ai`）并列，消除重复入口并移除 `SettingsPage` 外壳及 `UpdatePage` 的 `embedded` 参数。
- **旧地址兼容跳转与路由权限守卫**：`#/admin/settings`、`#/admin/settings/access` → `#/admin/access`，`#/admin/settings/service` → `#/admin/service`，`#/admin/settings/ai` → `#/admin/ai/models`，`#/admin/settings/update` → `#/admin/update`，使用 `location.replace` 避免浏览器后退键陷入循环；各管理路由均按与侧栏一致的权限条件拦截无权访问，避免渲染内容或触发管理接口请求。
- **命令面板与提示链接同步**：⌘K 命令面板移除「全局设置」，改为与侧栏一致的「系统更新」「AI 中心」「注册与登录」「服务状态」；展厅编辑面板与文档中的 AI/OAuth 配置路径同步更新。

### Office 文档在线预览（RHEA-830）
- **Excel / ODS 浏览器端表格预览（`.xlsx` / `.xls` / `.ods`）**：引入 SheetJS CE `0.20.3`（Apache-2.0，官方发布源并锁定校验和）在按需加载的专用 Web Worker 中解析表格，支持工作表切换、合并单元格、日期与数字显示格式、已保存的公式结果（不执行公式或宏）、`.xlsx` 冻结行列解析与通用「冻结首行」开关、大表双向虚拟滚动与键盘导航；单元格按纯文本渲染，超链接仅放行 `http` / `https` / `mailto`，单文件上限 `20 MiB`、单表上限 `200,000` 单元格（`.csv` 保持现有文本预览）。
- **PPT / DOC / ODT / ODP 服务端转 PDF 预览（`.pptx` / `.ppt` / `.doc` / `.odt` / `.odp`）**：新增 `GET /api/fs/preview/pdf`（支持 `Range` 与 `prepare=true` 探测，完整复用文件 `READ | DOWNLOAD` 权限、挂载可见性、目录密码门禁、用户根目录隔离、挂载限速与审计日志）；支持扩展名与魔数/内部结构校验、加密文档识别、`.pptx` / `.odt` / `.odp` 外部非超链接资源与宏剥离、优先使用 Linux 网络命名空间（`unshare`）隔离的独立临时配置与无密钥环境变量沙箱、进程组超时强杀、Single-Flight 并发去重、并发/队列限制及 `<data_dir>/preview_cache/` 原子写入与容量淘汰；未安装 LibreOffice 时服务正常启动并返回稳定错误码 `preview_converter_unavailable`。
- **部署与文档**：`deploy/base.Dockerfile` 增加最小无头组件 `libreoffice-writer-nogui` 与 `libreoffice-impress-nogui`；补充 `docs/deploy.md` 安装与降级说明、`README.md` 预览环境变量与 `THIRD_PARTY.md`。

### 视频封面服务与 115 防拦截保护（RHEA-832）
- **服务端视频封面接口（`GET /api/fs/cover`）**：新增权限受控（与预览一致，不写逐项 `preview` 审计）、带 `ETag` / `304` 与 `private` 缓存头的 WebP 视频封面接口（默认最长边 `480px`）。按「磁盘缓存（`<data_dir>/video_covers`，含容量上限与 LRU 淘汰）→ 网盘自带缩略图（PikPak / OneDrive / 115 列表有效字段，严格校验可信域名与公网 IP 防 SSRF）→ 安全 `ffmpeg` 截帧」顺序获取。
- **安全 `ffmpeg` 截帧与隔离限流**：以参数数组调用 `ffmpeg`（不经 shell），严格限制协议白名单、读取字节上限（默认 `16 MiB`）、执行超时（默认 `15s`，超时终止整个进程组）并跳过片头黑屏帧；远端视频通过临时本机回环 HTTP Range 桥接按需读取（支持 `moov` 位于文件末尾的 MP4、MKV、HEVC），命令行零网盘凭据/令牌；支持 single-flight 并发合并、损坏/不支持文件短时负缓存与按挂载独立并发/间隔控制（115 默认并发 `1`、间隔 `1500ms`）；未安装 `ffmpeg` 时其余功能正常并展示默认图标。
- **115 防拦截与冷却状态机**：所有 115 API 先检查 HTTP 状态码与 `Content-Type` 再解析 JSON，将 `405` HTML / `429` 等拦截响应识别为独立限流错误（HTTP `429`、`Retry-After`、错误码 `p115_rate_limited`、提示「115 访问过于频繁，请稍后再试」），绝不误报 Cookie 失效；触发后挂载进入指数退避冷却（暂停后台与封面请求、禁止并发重试、恢复后自动解除），已缓存目录展示缓存内容并标注「可能不是最新」，挂载管理页如实显示「访问受限」与预计重试时间，其他挂载不受影响。
- **Web 端按需加载与受限态体验**：`MediaCover` 移除浏览器端 `<video preload="auto">` 原文件截图，改用视口触发（`IntersectionObserver`）、可取消队列与全局并发受控的封面加载（列表、网格、相册与目录头图统一复用）；视频悬停预览增加延迟并在移开后立即停止读取，115 挂载默认不因悬停读取原视频。

### Web 文件拖动与选择体验升级（RHEA-829）
- **消除拖动抖动与紧凑跟手卡片**：内部文件拖动改为基于 Pointer Events 的单坐标系 `requestAnimationFrame` 平移（移除速度估算与倾斜旋转），替换为含图标、文件名、多选角标与目标提示的紧凑跟手卡片，并做视口边缘防裁切；所有目标高亮采用零位移轮廓样式。
- **后台排队移动与乐观隐藏**：拖放移动与「移动到…」统一接入全局后台移动队列，松手后文件立即从列表隐藏并展示「正在移动 X/Y」进度，用户可立即选择并移动下一批；同挂载并发限制为 1 防限流，单项失败立即恢复显示并汇总失败原因与一键重试，跨挂载 `task_id` 轮询后台任务最终结果；队列全部完成后仅静默刷新一次，不清空新选择、不跳页、不跳动滚动位置；未完成时离开页面提供 `beforeunload` 提示。
- **选择模式整卡热区**：桌面端列表与网格视图已有选中项时，单击任意文件行/卡片的封面、名称、大小、时间或空白区均可零延迟切换选中状态（菜单按钮等独立控件除外），双击打开文件或文件夹且不改变双击前的选择状态；点击空白处或按 Esc 退出选择，Shift/Ctrl/Cmd/框选与触屏交互不变。
- **边缘自动滚动、路径栏放置、停留进入与停留翻页**：列表与网格视图拖动至可视区上下 80px 边缘（上边缘自动扣除吸顶标签栏与工具栏）时按时间步长平滑滚动，指针静止持续滚动；支持拖放到路径栏任一上级目录（禁止「全部」虚拟根目录、自身/子目录、原目录及只读目标，无写权限时明确提示）；文件夹停留 700ms 连续进入多层（进入后松手空白处移动到当前目录）、分页按钮停留 600ms 连续翻页；Esc 取消不移动任何文件并恢复起始目录与页码。

### Google / GitHub 登录加固与后台配置（RHEA-827）
- **后台配置**：在「后台设置 → 注册与登录」配置、启用和检测 Google / GitHub 登录，保存后立即生效；Secret 加密保存且不回显。未在后台保存时继续使用 `DRIVEHUB_OAUTH_*`（迁移 `0017_oauth_providers.sql`）。
- **登录规则变更**：只有手动绑定过的账号能登录。不再按邮箱自动绑定，也不再自动注册，与是否开放注册无关。
- **安全**：授权使用 PKCE，并绑定发起的浏览器；回跳地址不再携带登录令牌，改为 90 秒内有效的一次性兑换码。绑定只能由发起者本人的登录会话完成，API Token 不能绑定或解绑。
- **解绑保护**：没有密码时，不能解绑最后一种可用的登录方式；已停用的提供方不计入。修复同一提供方绑定过两个账号时，解绑可能导致无法登录的问题。
- **升级须知**：0.2.0 及更早的 Android App 的第三方登录将失效，需升级 App 后使用；**密码登录不受影响**。已有绑定继续有效，但旧版曾按邮箱自动绑定，建议用户到「账户 → 安全」核对。

### Android：Google / GitHub 登录与绑定（RHEA-828）
- **系统浏览器登录**：不再使用内嵌 WebView，改为在系统浏览器中授权后回到 App；支持两步验证和恢复码，App 被系统回收后仍可继续。旧版 App 需升级后才能使用第三方登录。
- **绑定与解绑**：在「我的 → 第三方登录」查看状态、绑定和解绑。
- **安全修复**：更换服务器时，旧服务器的登录令牌不再发送给新服务器；连接到不同的服务器后需要重新登录。
- 修复第三方登录后「我的」页可能显示上一个账号名的问题。

## [0.2.0] - 2026-12-29

### 多网盘挂载加固与原生驱动（RHEA-776 / RHEA-777，PR #31 / #32）
- **应用层凭据加密**：支持 `DRIVEHUB_MASTER_KEY`（未配置时自动在 `<data_dir>/.master.key` 以 `0600` 权限持久化主密钥），对 `mounts.options` 敏感凭据与 AI API Key 使用 AES-256-GCM（`enc:v1:`）落库加密；透明兼容历史明文记录并在下次保存时自动升级为密文，所有错误与日志输出严格脱敏。
- **连接测试、健康巡检、空间容量与限速索引**：新增保存前/后连接测试（`POST /api/mounts/test`）、后台健康巡检（`GET /api/mounts/health`、`POST /api/mounts/{name}/check`）、`StorageDriver::space()` 空间容量查询，以及 `auto_index` / `index_rate_limit` 防限流开关与单挂载手动重建索引（`POST /api/search/reindex?mount=<name>`，迁移 `0014_mount_infra.sql`）。
- **三大主力原生网盘补齐**：
  - **115**：新增管理员扫码登录状态机（`POST /api/mounts/p115/qr/start`、`GET /api/mounts/p115/qr/poll`）、空间容量查询、登录失效诊断与 OSS 分片上传重试/回调错误识别。
  - **OneDrive**：新增个人版与 M365/SharePoint 原生驱动，完整支持 OAuth2 授权闭环、运行时 `refresh_token` 自动加密轮换、大小文件分片上传、分页列举、复制轮询、`space()` 及 401/429 处理。
  - **PikPak**：新增 `space()` 空间容量查询、结构化风控人机验证透传（`captcha_required` / `verification_url`）与 OSS 分片重试优化。

### AI 模型调度与额度统计中心（RHEA-778，PR #34）
- **独立 AI 中心（`#/admin/ai`）**：内置 9 家服务商模板与矢量品牌图标（Gemini、OpenAI、Anthropic、DeepSeek、通义千问、硅基流动、OpenRouter、Ollama、OpenAI-compatible），支持 `POST /api/admin/ai/models` 实时拉取上游模型（5 分钟缓存 + 10 秒超时回退内置推荐列表）。
- **通用 Embedding 与用量/预算监控**：扩展多服务商通用 Embedding 引擎与陈旧向量检测（`stale_embedding_count`）；新增 SQLite 调用/Token/费用审计日志（迁移 `0016_ai_usage_and_budget.sql`）、日/月预算熔断保护与批量任务单条失败重试明细。

### Web UI 液态玻璃重塑与浏览体验升级（RHEA-779 / RHEA-799，PR #36 / #37 / #38 / #39）
- **液态玻璃 Chrome 与 `unslop` 全站收口**：在暖纸白/深色夜炭双主题下落地苹果液态玻璃悬浮 Chrome 体系（顶栏、底部多选控制岛、弹窗 Modal、命令面板、PDF 阅读工具栏，支持 `prefers-reduced-transparency` 平滑退化）；清零全站 `.auth-bg` 光斑、`transition-all`、`animate-pulse`、过冲弹跳与零碎半像素字号；重构 `Settings` 分组直达导航与 `Dashboard` 统计卡层次，全站后台组件原语统一。
- **PDF 预览、文件图标与网盘封面**：新增 PDF.js 在线阅读器与 PDF 封面缩略图、管理后台侧栏层级缩进、全站统一文件格式图标（APK / ZIP / 音视频 / 文档 / 代码）、网盘品牌视觉封面与在线封面选择器，并修复账号页 2FA 二维码布局。

### 安全、稳定性与文档（RHEA-792，PR #30 / #33 / #35）
- **全栈 TOTP 一次性恢复码**：Server（迁移 `0015_totp_recovery_codes.sql`，加固 2FA 重绑绕过防护、限流解耦与 OAuth 票据串行校验）、Web 与 Android 全栈支持 TOTP 一次性恢复码管理与登录验证。
- **上传缓冲加固与文档更新**：加固大文件上传 spool 临时目录回退机制并为小载荷启用内存缓冲；重写 `README.md`（含暖纸浅色实机截图与部署指南）并补齐 `docs/native-drivers.md` / `NOTICE` / `THIRD_PARTY.md`。

## [0.1.9] - 2026-12-06

### Android
- 补齐目录内文件搜索与搜索结果交互体验（RHEA-302，PR #28）：
  - 在任意网盘与子目录页顶栏增加放大镜搜索入口，展开后自动聚焦输入框并支持返回键/「取消」平滑收起。
  - 新增「当前目录 / 全部网盘」范围切换胶囊，切换后实时按所选范围重查；搜索结果页保留可编辑搜索框，支持直接修改关键词、按文件类型筛选与下拉刷新，并在结果行副标题显示父目录路径。
  - 搜索框在有输入时提供显式「搜索」按钮，不再强依赖输入法键盘搜索键；同时增加请求竞态保护避免旧结果覆盖新查询。

### Server & Docs
- `GET /api/search` 新增可选 `prefix` 参数，支持按网盘或目录前缀精确限定搜索范围（含同名前缀兄弟目录边界校验与 Tantivy 内置挂载预过滤），同步更新 `api/openapi.json`。
- `docs/deploy.md` 补充 Nginx 反向代理大文件/分片上传配置说明（`client_max_body_size 0;`、`proxy_request_buffering off;` 与超时设置）。

## [0.1.8] - 2026-12-06

### Web
- 相纸叠卡与 3D 环廊底部搜索/相似结果轨升级（RHEA-302，PR #26）：
  - 单张缩略图由 `68×50px` 加大至 `108×78px`（移动端 `88×64px`，底栏放宽至 `1060px`），状态与操作条移至缩略轨下方，为悬停放大留出开放上方空间。
  - 复刻 `brand-godly-woven-stamps` 过冲弹性动效（`440ms cubic-bezier(.22, 1.24, .36, 1)` 放大与让位 + `340ms cubic-bezier(.2, 1.35, .38, 1)` 点击盖印回弹）：悬停任意缩略图时向上浮起并放大至 `1.56×`（`168×122px`）且显露标题、后台静默预取 `thumb_lg_url`，同时相邻卡片平滑外移让位与轻微外倾，顶部零裁切且不阻挡背景拖拽。

## [0.1.7] - 2026-12-06

### Web
- 创意相册搜索、相似结果交互、时间选择器与零闪屏全面打磨（RHEA-302，PR #24）：
  - **Spotlight 居中模糊搜索面板**：重构 `GallerySearchBar.tsx` 为视口居中 + 背景模糊（`backdrop-filter: blur(14px)`）的命令面板，改用 `type="text"` 彻底消除原生取消 `×`、多余关闭 `×` 与默认焦点框，有输入时仅保留 1 个清空图标，右侧改用可点击的 `Esc` 键帽。
  - **全站取消右侧相似抽屉，升级持久结果轨**：
    - 拼接墙（`SpatialWall.tsx`）：搜索与找相似结果直接嵌入中间裂隙导览柱（平滑扩宽至 `248px`，提供 `导览 | 搜索/相似` 切换与 `完整墙 / 仅看命中` 开关），点击任意结果飞行居中并展开照片，结果列表持续保留且高亮当前项，可连续自由跳转。
    - 相纸叠卡 & 3D 环廊（`GalleryResultFilmstrip.tsx`）：底部以轻量磨砂胶片缩略轨常驻展示搜索/相似结果，一键瞬移跳转与返回完整展厅。
    - 放宽「找相似」上限：默认返回 `24` 张（含原图 25 张）并支持内联「加载更多」至 `60` 张；新搜索自动清除残留月份筛选避免静默交集截断。
  - **全新时间选择器（`MonthTimelineBar.tsx`）**：相纸叠卡与拼接墙底部 Dock 统一升级为隐藏原生滚动条的渐隐时间轨（滑动弹簧高亮底块 + `<`/`>` 溢出箭头），右侧固定「全部时间 ▾」触发按年份分组的月份矩阵弹窗（含每期帧数与热度条）。
  - **全模式零闪屏渐进大图升级（`ProgressivePhotoImg.tsx`）**：底层常驻浏览器内存已解码的 `thumb_sm_url`，上层 `thumb_lg_url` 在 `decode()` 完成后无痕覆盖；叠加拼接墙 hover 预取、相纸叠卡修复 `key={item.rel}` 与下两张预取、3D 环廊聚焦预取及全屏灯箱上下张预取。
  - **管理员身份标识**：在展厅顶栏 `编辑模式` 旁增加由服务端 `can_edit` 严格门控的轻量「管理员」标识徽标。

### CI & Tooling
- 修复版本脚本与 CI 触发（PR #23）：`scripts/bump-version.sh` 与 `scripts/check-version.sh` 补齐对 `api/openapi.json` `info.version` 的自动同步与校验；`.github/workflows/ci.yml` 收敛 `push` 触发至 `main` 并增加 `concurrency` 去重，避免重复 CI 构建邮件。

## [0.1.6] - 2026-12-04

### Server
- 创意相册全栈性能加速（RHEA-350 / RHEA-302，PR #20）：
  - 引入纯静态编译 `webp` 编码器，将缩略图从纯 Rust 无损 WebP 升级为真·有损 WebP（`sm` 480px 质量 `78`、`lg` 1440px 质量 `82`，保留 RGBA 透明通道与 EXIF 方向校正，体积缩小 10×–15×），缓存哈希升级 `v2:lossy-webp:` 前缀自然隔离并按路径清理旧 v1 缓存。
  - 在 Axum 路由层挂载 `tower-http` `CompressionLayer`（`gzip` / `br`），自动压缩 JSON/文本响应并跳过图片/视频/二进制下载与 `Range` 流，不破坏断点续传与 `Content-Length`。
  - 公开展厅缩略图 URL 与封面 URL 追加 8 位内容指纹 `&v=<tag>`，对 `public` 展厅带指纹缩略图返回 `Cache-Control: public, max-age=31536000, immutable`（保留 `ETag`/`304`，`private` / `password` 展厅严守 `private` 缓存与 `Vary` 隔离）。
  - 优化 `list_gallery_photos` 为 `buffer_unordered(8)` 并发递归扫描，并增加 30s 轻量内存清单缓存（在展厅变更、预热完成与 VFS 写操作钩子中精准失效）。

### Web
- 3D 弯曲版画廊默认「全部日期」无缝滑窗虚拟漫游（RHEA-349 / RHEA-302，PR #19）：取消按子目录/月份强拆几十个分厅，进入 3D 环廊默认展示全展厅全部日期连续环廊；超 18 张时启用虚拟滑窗流式换画与有界 WebGL 纹理 LRU 回收（零显存泄漏），同步适配 2D 降级模式与详情层全量上下翻页；底栏实时显示当前年月与帧进度，并提供轻量「全部日期 / 仅看某月」选择器。
- 拼接墙 60fps 性能优化、按图幅自适应大展开与相机 EXIF 外框水印（RHEA-351 / RHEA-302，PR #21）：
  - 拼接墙（`SpatialWall.tsx` / `foliaWall.css`）移除静息卡片常驻 `will-change`（仅弹簧/展开动态挂载，平时双半世界仅 2 个 GPU 合成层）、新增纯平移帧快路径与 24 槽位 DOM 卡片复用池、移除静息角标 `backdrop-filter` 与拖拽中 hover 重绘、视口中心优先 `fetchpriority="high"` + 主色平滑淡入。
  - 展开态打破固定 `6×6` 方框限制，按照片真实宽高比与安全区动态大展开：`9:16` 竖图高挑展开并紧贴照片比例（彻底消除两侧无效留白，有说明/编辑态自动切「左紧贴照片 + 右精巧叙事栏」），`3:2` 横图大幅加宽加高，同时保留同块 11 张邻卡的临界阻尼弹簧让位。
  - 新增参考 `picseal` / `semi-utils` 的相机 EXIF 外框水印组件（`PhotoWatermarkFrame.tsx` / `cameraBrands.tsx`），内置 Nikon/Z、Leica、Fujifilm、Sony α、Canon、Hasselblad、Ricoh GR、Apple、DJI、Lumix、OM、Contax 纯矢量品牌徽标，支持 `classic` / `gallery` / `none` 三套风格切换与持久化；全屏灯箱新增纯前端 Canvas 一键 **「导出相框图」**。

## [0.1.5] - 2026-12-04

### Web
- 复刻 `design-daily` 归档页无限漫游「拼接墙」并设为默认展厅视图（RHEA-346 / RHEA-302，PR #17）：
  - 新增纯 TypeScript 数学引擎 `web/src/gallery/foliaMath.ts` 与样式 `web/src/gallery/foliaWall.css`，完整移植 4 套 Bravais `12×8` 模板 × 4 镜像对称（16 种朝向、12 卡精确覆盖 96 格、零重叠零空洞）、192 套 `6×6`/`6×4` 块内原地展开精确覆盖表与临界阻尼弹簧（`stiffness: 300, damping: 34`）。
  - 支持 **360° 无限漫游**（默认「按时间」未窄筛且 `>= 6` 张照片启用无限螺旋平铺；按月/AI 搜索命中 `< 24` 张自动切换无重复居中 `finite` 模式），还原左键/中键惯性拖拽、二维滚轮平移、键盘导航及全局防误选文本锁。
  - 完整还原 **`132px` 中间裂隙导览柱**（双半世界分离、收起与边缘原地召回不重置 Y 轴）与 **`0° / -10°` 倾斜视角**（`sessionStorage` 记忆、屏幕轴向 1:1 拖拽还原、四角防露白及右下角快捷胶囊）。
  - 新增 **按时间 / 按月份（月度封面卡，点击直达当月拼接墙）/ 按章节** 三态排布、时间最新/最早排序，以及底部悬浮毛玻璃 Dock **按月过滤胶囊**（按 `taken_at ?? modified_unix` 自动归类 `YYYY-MM`，支持 FLIP 弹簧过渡、`?month=YYYY-MM` URL 同步，与顶栏 AI 自然语言文搜图叠加协同）。
  - 块内 `6×6` 原地弹簧展开精准居中避开顶/底栏，完整保留手写/`AI 解读`说明、可点击搜索的 `#AI标签`、找相似、切入 Photo Deck 叠卡、全屏灯箱、原图下载与管理员原地 `PhotoEditPanel` 编辑；全站文案与新建展厅默认项统一为「拼接墙」（保持视图键 `wall` 100% 兼容）；适配暖纸白/暗房黑双主题及 `<=760px` 移动端双列错落流与底部抽屉。

## [0.1.4] - 2026-12-03

### Server
- 创意相册 AI 图像说明与原生多模态向量引擎（RHEA-334 / RHEA-302，PR #14）：新增 SQLite 迁移 `0013_gallery_ai_embeddings.sql`（`photo_embeddings` 存 L2 归一化 `768` 维 `f32` 向量，联动 VFS 重命名/移动/删除钩子自动清理或迁移）；新增管理员 AI 配置与连通性检测接口（`/api/admin/ai/settings`、`/api/admin/ai/test`），默认对接 `gemini-2.5-flash` 视觉解读与 `gemini-embedding-2` 多模态向量，支持 `DRIVEHUB_GEMINI_API_KEY` / `GEMINI_API_KEY` 环境变量兜底及可选 OpenAI-compatible 视觉备用，密钥严格掩码且绝不回显明文。
- AI 批量任务与匿名隔离语义检索（RHEA-334）：新增单张/后台批量 AI 图像说明（严守绝不覆盖手写说明）与批量多模态向量化任务（含进度查询与 429 自动重试）；新增严格隔离在当前展厅内的匿名文搜图 `/api/g/{slug}/search`（`hybrid` / `semantic` / `keyword` 混合检索、查询缓存、限流、长度校验与未建索引平滑降级）及以图找相似 `/api/g/{slug}/similar`（零外部 API 调用秒级余弦相似 + 无向量色彩兜底）；同步更新 OpenAPI 契约与离线集成测试。

### Web
- 匿名展厅自然语言文搜图与三视图「找相似」（RHEA-335 / RHEA-302，PR #15）：公开相册 `/g/{slug}` 顶栏新增自然语言语义+关键词混合搜索栏（支持 `/` 与 `Cmd/Ctrl+K` 快捷键、结果直接筛选三视图或一键「用相纸叠卡翻看结果」）；**空间漫游墙 / Photo Deck 相纸叠卡 / 3D 弯曲版画廊** 三视图全面打通「找相似」入口与侧滑/底部「相似记忆」抽屉（展示匹配度百分比或色彩兜底、点击聚焦定位、一键切入相似相纸叠卡）。
- AI 图像说明展示、原地多风格生成与后台批量管理（RHEA-335）：访客态低调展示 `AI 解读` 徽标与可点击搜索的 `#标签`；管理员登录态在展厅内支持单张多风格 AI 图像解读与一键转为手写说明；后台 `#/admin/settings` 新增「AI 模型」配置与连通性实测面板，`#/galleries` 新增 AI 说明/向量索引覆盖度徽标与批量解读/建索引进度条；补充真机 Chrome E2E 回归脚本 `web/scripts/smoke_gallery_ai.mjs`。

## [0.1.3] - 2026-12-01

### Server
- 公开创意相册后端底座（RHEA-325 / RHEA-302）：新增 SQLite 迁移 `0012_galleries.sql`（`galleries` 展厅表与 `photo_meta` 照片元数据/双轨说明表，预留 AI 图像说明字段），并联动 VFS 重命名/移动/删除钩子保留照片说明与封面路径。
- 服务端 WebP 多级缩略图与 EXIF 引擎（RHEA-325）：按需生成并缓存 `480px (sm)` 与 `1440px (lg)` WebP 缩略图，支持 EXIF 方向自动校正、代表主色提取、信号量 + single-flight 并发防击穿及后台异步预热（`POST/GET /api/galleries/{id}/warmup`）。
- 严格白名单隔离的匿名公开展厅接口 `/api/g/*`（RHEA-325）：免登录访问公开相册清单、缩略图与可选原图下载；默认剥离精确 GPS 坐标、默认禁用匿名原图下载、支持 Argon2id 密码门控与防爆破限流、拦截路径穿越、并按可见性收紧 `Cache-Control` / `Vary` 响应头；同步更新 OpenAPI 契约与管理员 `/api/galleries/*` CRUD 及原地编辑接口。

### Web
- 匿名公开创意相册展厅与双视图（RHEA-326 / RHEA-302）：新增绕开登录与网盘侧栏的纯净公开路由 `/g/`（总览）与 `/g/{slug}`（单展厅），支持密码门控、暖纸白/暗房黑画廊主题与手机端适配；内置 **空间漫游墙（`wall`）**（按章节分地块 + 街道分隔 + 左/中键拖拽 + 块内原地让位展开）与 **Photo Deck 相纸叠卡（`deck`）**（微倾白边相纸 + rAF 弹簧甩飞/回弹 + 双位里程表 + 动态氛围底色 + 全屏灯箱）。
- 网盘发布管理与所见即所得原地编辑（RHEA-326）：侧栏新增 `#/galleries` 公开相册管理页（支持一键复制链接、缩略图预热进度与隐私开关），文件浏览器文件夹菜单支持「发布为公开相册」；管理员登录态访问 `/g/{slug}` 可原地编辑照片标题、地点、手写故事、封面与显隐状态。
- 第三展示视图：3D 弯曲版画廊（`corridor`，RHEA-327 / RHEA-302）：基于原生 WebGL1（零重型 3D 库依赖）实现奶白暖杏/暗房环形画廊，支持第一人称入场推镜、滚轮/拖拽/触控/键盘惯性漫步、点击自动拉近聚焦、二次点击飞入详情叙事层与原地编辑、超 18 张自动分厅换环，以及 WebGL 上下文严格释放与 2D 弯曲画廊自动降级。

### CI & Release
- Docker 镜像发布改为 GHCR（`ghcr.io/lthero-big/drivehub`）与 Docker Hub（`lthero1/drivehub`）双仓库推送，并移除 300 MB 离线 tar.gz Artifact 上传（PR #9）。

## [0.1.2] - 2026-11-26

### Web
- 左上角图标更新提示与一键更新弹窗（RHEA-276）：侧栏展开与折叠态的品牌图标均支持弹出轻量更新面板，展示当前/最新版本、更新状态、检查更新与一键升级全流程（含确认、进度条、重启重连与刷新提示）；非管理员仅查看版本信息或页面过期刷新提示。
- Dropit Paper 四层设计系统与多皮肤框架（RHEA-277）：统一暖纸配色阶梯与语义 Design Tokens，新增多皮肤切换框架与统一设置页原语组件。
- 挂载点、角色权限与侧栏视觉重构（RHEA-278）：重构挂载管理、角色/权限/ACL 页面交互与视觉层次，优化侧栏布局与信息密度。

### Android
- 模块化拆分与缩略图管线（RHEA-279）：将 `Screens.kt` 拆分到 `ui/screens/` 与 `ui/components/`；接入 Coil 图片/视频缩略图加载（15 MB 以内，可在设置中关闭），支持图片双指缩放与媒体控制条重做，补充 `UiModelTest` 与 Roborazzi 截图测试。
- 方案 C 暖纸极简视觉与交互重构（RHEA-280）：改用与 Web Paper 皮肤同源的 Dropit 暖纸配色，收敛为「跟随系统 / 浅色暖纸 / 深色暖炭」三档主题（旧的暗夜流光、深海极光自动回退为跟随系统）；改为实底 4 Tab 底栏，首页采用 Apple Files 式「浏览」（Large Title、搜索框、「位置」「最近」分组列表）并记住上次打开的网盘；目录页支持分组列表与 3 列纯净画廊；预览页采用纯黑背景，操作抽屉/分享/登录/传输/「我的」统一为分组卡片与 0.5dp 发丝线，传输进度条改为 4dp 品牌红细条；移除 `androidx.palette` 依赖。

### Server & CI
- SQLite 并发稳定性优化（RHEA-282）：`connect()` 改为通过 `SqliteConnectOptions` 显式配置 `busy_timeout = 10s`，并对文件型数据库开启 `journal_mode = WAL` 与 `synchronous = NORMAL`（兼容内存测试库与 `VACUUM INTO` 热备份），并补充单元测试验证。
- 修复 `main` 既有 `cargo fmt` CI 格式检查问题（RHEA-282）。
- 修复 `.github/workflows/release.yml` 中 `android` job 因 `android-actions/setup-android@v3` 请求已废弃的 `tools` 包导致的构建失败，升级为 `android-actions/setup-android@v4`（RHEA-282）。

## [0.1.1] - 2026-11-20

### Android
- 按 PikPak App 风格重做界面：深色主题与绿色强调色、底部四栏导航、彩色圆角文件图标、类型筛选与列表/网格切换、搜索胶囊、传输与「我的」卡片化（DEPTAI-498）。取件码入口改到「我的」和分享页，功能保留。

## [0.1.0] - 2026-11-19

首个内部版本（DEPTAI-464 Epic）。

### Added
- Monorepo：Rust workspace（api / core / storage / search / webdav）、React + Vite Web、base + runtime 分层 Docker 镜像与 compose。
- 版本协商：`GET /api/version`、`x-drivehub-client` / `x-drivehub-api` 头、426 `client_too_old` / `server_too_old`（DEPTAI-466）。
- 存储挂载（fs / S3 / WebDAV / rclone / OpenList 桥）、虚拟目录树、上传下载（Range、直链）、跨存储后台任务（DEPTAI-468/469/470）。
- 关键词搜索（tantivy + jieba）。
- 账户与认证：初始管理员、注册开关、邮箱验证/找回密码（SMTP 或 log 通道）、TOTP、会话管理、API Token、应用专用密码、Google / GitHub OAuth（DEPTAI-471）。
- 权限：子树 ACL 规则、目录访问 gate、有效权限查看器、审计日志；角色统一与至少一名管理员保护（DEPTAI-472/464）。
- WebDAV（DEPTAI-473）、分享与收件夹（drop room）。
- Web UI 重设计：文件标签、命令面板、媒体播放器、访问统计等（DEPTAI-485）。
- 统一发布（DEPTAI-478）：根目录 `VERSION` 单一版本来源，`scripts/bump-version.sh` / `scripts/check-version.sh`，CI 版本一致性检查，`v*` tag 触发的发布流水线（server 二进制、web dist、docker 镜像、SHA256SUMS），`scripts/package-release.sh` 本地打包，部署文档 `docs/deploy.md`。
- Android App 一期（DEPTAI-477）：`android/`（Kotlin + Compose M3），版本协商 / 登录（密码、2FA、OAuth）/ 浏览搜索预览 / WorkManager 断点续传上传下载 / 分享与取件码 / 离线目录缓存，release.yml 产出 APK，bump/check-version 覆盖 android；见 `docs/android.md`。
- 原生网盘驱动（DEPTAI-481，移植 OpenList）：`pikpak`（登录/刷新/captcha、列目录、Range 下载、mkdir/rename/move/copy/delete、GCID+OSS 上传）与 `p115` 预览版（Cookie、列目录、m115 下载+Range、mkdir/rename/move/copy/delete、秒传/OSS 上传）；PikPak/115 上传支持 OSS 分片与流式落盘（不整体进内存），PikPak 刷新后的 refresh_token 回写挂载配置，Web 挂载页可选，见 `docs/native-drivers.md`；挂载列表同时隐藏 `cookie` 类选项。
- 挂载点支持启用/停用（DEPTAI-464）：停用后保留配置，但不出现在侧栏、「全部文件」根目录、搜索和 WebDAV 中，直接访问返回 403；管理页卡片和编辑表单都可以开关。新建默认启用。
- Android 应用内更新（DEPTAI-484）：检查 `GET /api/client/android/latest`、下载 APK、SHA-256 校验后走系统 PackageInstaller；普通新版本提示与 `ClientTooOld` 强制升级页均可安装。安装未知来源权限和系统确认都不会被跳过。覆盖安装必须与已安装应用使用同一签名证书。
- `scripts/make-release.sh --android` 与 `scripts/emit-release-manifest.sh` 把 APK 纳入发布清单；CI 在提供 `DRIVEHUB_RELEASE_KEY` 时签名，未提供时只写未签名清单。

### Changed
- **许可证由 MIT 改为 AGPL-3.0-only**（DEPTAI-481）：LICENSE 全文替换，Cargo workspace / 各 crate、web/package.json、Android、Docker 镜像 label 同步；新增 `NOTICE` 与 `THIRD_PARTY.md`，保留 OpenList（AGPL-3.0）版权与来源说明，为移植其 115 / PikPak 驱动做准备。
- 挂载编辑里原「在根目录隐藏」改为「在侧栏和根目录显示」（DEPTAI-464）。
- 115 挂载改为 UID / CID / SEID / KID 分栏输入，保存时拼成 Cookie（DEPTAI-464）。
- 添加/编辑挂载的「传输方式」改用全站统一的分段选择器（自动 / 直链 / 中转）（DEPTAI-464）。

### Fixed
- `/api/client/android/latest` 与 `/download` 不再被版本门控 426 拦住，过旧客户端仍能发现并下载升级包（鉴权边界不变）。
- 本地托管 APK 按版本 / `versionCode` 选择，并能解析 CI 文件名 `drivehub-<ver>-android-<signing>.apk`。
- 添加、保存或删除挂载后，左侧「全部文件」侧栏会立即刷新（DEPTAI-464）。
- 打开 PikPak 挂载编辑时，密码框焦点不再跳到「名称」（DEPTAI-464）。
- 原生 115 / PikPak 驱动真实账号验证中发现的问题（DEPTAI-481）：
  - 115 gettoken 的 STS 字段是 `AccessKeyId`（先前只读 `AccessKeyID`，OSS 签名变成 `OSS :...` 导致 400）；
  - 115 下载直链与 CDN 使用桌面 Chrome UA（`115Browser` UA 会让 CDN 返回 403 no cookie value）；API 仍用 115Browser UA，避免 initupload 提示「请升级到最新版本」；
  - 115 / PikPak 同目录复制先进入临时目录再改名移回（115 会静默空操作，PikPak 返回 `file_move_or_copy_to_cur`）；115 复制后轮询直到对象可见；
  - PikPak OSS 虚拟主机去掉 endpoint 上多余的节点标签（`upload-a10b.mypikpak.com` → `{bucket}.mypikpak.com`，否则 NXDOMAIN）；瞬时 TLS/代理错误自动重试。
- `p115_live_if_configured` 补上上传、Range 下载与跨盘复制（不再依赖 `DRIVEHUB_TEST_115_FILE`）。
