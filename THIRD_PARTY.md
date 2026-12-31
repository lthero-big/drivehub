# 第三方来源说明 / Third-party notices

DriveHub 整体以 AGPL-3.0-only 发布（见 `LICENSE`、`NOTICE`）。

## 移植的源码

| 组件 | 来源 | 许可证 | DriveHub 中的位置 |
|---|---|---|---|
| OpenList `drivers/pikpak` | https://github.com/OpenListTeam/OpenList （参考提交 `7c26f10`） | AGPL-3.0 | `server/crates/storage/src/drivers/pikpak.rs` |
| OpenList `drivers/115`（依赖 SheltonZhu/115driver 协议，含扫码登录） | 同上；115driver: https://github.com/SheltonZhu/115driver （MIT） | AGPL-3.0 / MIT | `server/crates/storage/src/drivers/p115.rs` |
| OpenList `drivers/onedrive`（参考 Microsoft Graph Drive API v1.0 协议约定） | https://github.com/OpenListTeam/OpenList （参考提交 `7c26f10`） | AGPL-3.0 | `server/crates/storage/src/drivers/onedrive.rs` |

OpenList 版权归 OpenList 贡献者（OpenListTeam）及其前身 AList 贡献者（alist-org）所有。
移植文件的文件头注明上游文件路径；协议常量（client_id、签名算法、接口路径等）与上游一致，
逻辑以 Rust 重写。

## 依赖库

Rust crate（见 `Cargo.lock`）、npm 包（见 `web/package-lock.json`）、Android 依赖（见 `android/app/build.gradle.kts`）
各自按其许可证分发（MIT / Apache-2.0 / BSD 等，均与 AGPL-3.0 兼容）。
可用 `cargo about` / `npx license-checker` 生成完整清单。

### 非默认 npm 源前端依赖

| 组件 | 来源 | 版本 | 许可证 | 用途 |
|---|---|---|---|---|
| SheetJS Community Edition (`xlsx`) | https://cdn.sheetjs.com/xlsx-0.20.3/xlsx-0.20.3.tgz | `0.20.3` | Apache-2.0 | Web Worker 内离线解析 `.xlsx` / `.xls` / `.ods` 表格（避开 npm 停更的 `0.18.5` 已知漏洞） |

## 随程序发布的字体

以下中文字体来源于 Google Fonts，经 gzip 压缩后随 `drivehub` 服务端内嵌分发，用于「一键成片」花字渲染；完整 SIL OFL 1.1 许可证文本见 `server/crates/api/assets/fonts/*-OFL.txt`：

| 字体 | 上游来源 | 许可证 | DriveHub 中的位置 |
|---|---|---|---|
| ZCOOL KuaiLe（站酷快乐体） | https://github.com/google/fonts/tree/main/ofl/zcoolkuaile | SIL OFL 1.1 | `server/crates/api/assets/fonts/ZCOOLKuaiLe-Regular.ttf.gz` |
| ZCOOL QingKe HuangYou（站酷庆科黄油体） | https://github.com/google/fonts/tree/main/ofl/zcoolqingkehuangyou | SIL OFL 1.1 | `server/crates/api/assets/fonts/ZCOOLQingKeHuangYou-Regular.ttf.gz` |
| Ma Shan Zheng（马善政毛笔楷书） | https://github.com/google/fonts/tree/main/ofl/mashanzheng | SIL OFL 1.1 | `server/crates/api/assets/fonts/MaShanZheng-Regular.ttf.gz` |
| Long Cang（龙藏体） | https://github.com/google/fonts/tree/main/ofl/longcang | SIL OFL 1.1 | `server/crates/api/assets/fonts/LongCang-Regular.ttf.gz` |

文艺宋体样式及缺字回退优先读取系统安装的 Noto CJK 字体（`fonts-noto-cjk`，SIL OFL 1.1）。
