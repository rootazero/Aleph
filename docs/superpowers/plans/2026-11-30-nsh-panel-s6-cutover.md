# NSH Panel S6 实施计划 / NSH Panel S6 Implementation Plan

> 执行时使用 `superpowers:executing-plans` 和 `superpowers:verification-before-completion`。按任务验收和记录提交。 / Execute task by task with `superpowers:executing-plans` and `superpowers:verification-before-completion`.

**目标 / Goal** — 完成 S5 未结项与发布验收后，将 Aleph 桌面与正式浏览器入口切到共享 NSH Panel，并按消费者证据逐步退役旧入口。 / Close the S5 and release gates, switch the desktop and production browser entry points to the shared NSH Panel, and retire legacy entry points as consumer evidence permits.

**架构 / Architecture** — NSH 0.7.2 原生 AppView 与 Gateway 托管的 NSH Web 由 `interfaces/panel` 构建。Rust Core 继续决定身份、授权和业务效果。先在正式 URL 和发行包形态下验证候选，再分别提交桌面、Web 默认值与退役改动。过渡期需要维护两套可复验的包和入口映射。 / Build native AppView and Gateway-hosted Web from `interfaces/panel`. Keep identity, policy and effects in Rust Core. Verify release-shaped candidates and production URLs before separate desktop, Web and retirement changes. Budget for two verifiable package sets and route mappings during transition.

**技术栈 / Tech stack** — 锁定 Rust/Cargo、NSH 0.7.2、SQLite、Web v1 TLS、Playwright、GTK/WebKitGTK、Windows MSVC。 / Locked Rust/Cargo, NSH 0.7.2, SQLite, Web v1 TLS, Playwright, GTK/WebKitGTK and Windows MSVC.

**依据 / Specs** — [可行性总纲 / Feasibility assessment](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) · [迁移设计 / Migration design](../specs/2026-11-28-nsh-panel-full-migration-design.md) · [S5 计划 / S5 plan](2026-11-29-nsh-panel-s5-continuation.md) · [生产入口台账 / Entry ledger](2026-11-28-nsh-panel-production-entry-ledger.md) · [发布契约 / Release](../../reference/RELEASE.md)

**退役范围 / Retirement scope** — 桌面切换后，主 Panel 通过原生 `AppView` 呈现。浏览器使用官方 NSH Web 目标，继续加载 `nsh.wasm`。从整包移除旧 Leptos 资产需要逐一核验 `aleph-server` 提供的正式 Web、Terminal、Viewer 和 DOM 扩展路径。桌面包的 WebView 依赖由仍使用它的窗口和预览单独决定。 / After the desktop cutover, the main Panel will render in native `AppView`. Browsers will continue to load `nsh.wasm` from the official NSH Web target. Removing the legacy Leptos assets from a package requires checking each production Web, Terminal, Viewer and DOM extension path served by `aleph-server`. Desktop WebView dependencies follow the windows and previews that still use them.

## 约束 / Global constraints

- 交接基线 `13dd805eb5f9ca9af18d515752557de49ae6ef31` 已在本地 `main`。从当前 `main` HEAD 起步，验证该提交仍可达。 / Start at the current local `main` HEAD and check that the handoff baseline is reachable.
- 桌面延续原 Aleph Tauri TokenWall。本机 loopback 无需 Token，LAN/Remote 输入 Token 或配对票据，客户端不依赖 Keychain。Core Token 与配对记录继续存储在 SQLite。Web 保留同源 `/v1/session`、`/v1/ws`、现有 Cookie、来源与可信反代规则。 / Preserve the Aleph Tauri TokenWall contract, credential-free loopback and token or ticket on LAN/Remote. Keep Core token and pairing records in SQLite and retain the same-origin Web session and trusted proxy rules.
- S6 本地默认值提交以 S5、已授权桌面和 Windows 守卫、三平台开发签名升级与回退、正式 URL 兼容为前置条件。开发验收使用隔离的 NSH 签名密钥与信任配置。发行签名、推送与发布在独立的发版流程验收。 / Gate the local default changes on S5, authorized desktop and Windows guard checks, signed development upgrade and rollback on three platforms, and production URL compatibility. Use an isolated updater key and trust configuration for development. Release signing, pushing and publishing are separate release operations.

## 容易漏验的行为 / Review focus

| 场景 / Case | 归属和验收 / Owner and check |
|---|---|
| Windows SSH 构建已有证据，可见 Remote 窗口待验证 / SSH build verified and visible Remote desktop pending | Task 2，标准账户桌面现场检查 / Standard-user interactive evidence |
| Windows 第二个账户仍能碰到同一 pipe / Another account reaches the same pipe | Task 2，独立账户真实拒绝与句柄清理 / Independent-account denial and handle cleanup |
| 已配对用户打开旧 Bookmark 或受反代转发 / Paired user opens a legacy bookmark behind a proxy | Tasks 3–4，刷新、历史和 scoped RPC，以及错误来源拒绝 / Reload, history, scoped RPC and origin rejection |
| 升级或回退后身份、数据库或更新信任不一致 / Identity, data or update trust drifts after upgrade or rollback | Task 5，整包签名、版本、SQLite 和重新启动实证 / Whole-package signatures, version, SQLite and relaunch |
| 旧 WASM 加载链仍被 Terminal、Viewer 或 DOM 扩展使用 / A consumer still loads legacy WASM | Task 7，逐入口运行和网络资源验收 / Per-entry runtime and resource evidence |

## 文件与职责 / File map

| 路径 / Path | 职责 / Responsibility |
|---|---|
| `docs/superpowers/plans/2026-11-29-nsh-panel-s5-continuation.md`, `docs/superpowers/plans/2026-11-28-nsh-panel-production-entry-ledger.md` | 逐项记录入口、Core 权限、替代路径、平台证据和门槛 / Track entries, policy, replacements, platform evidence and gates |
| `qa/nsh_desktop_ipc_windows.py`, `qa/nsh_s3_chat/`, `qa/nsh_s2_shell/` | Windows IPC、原生交互及双 TLS 浏览器验收 / Windows IPC, native interaction and dual-TLS browser verification |
| `desktop/nsh-shell/Cargo.toml`, `desktop/nsh-shell/src/`, `scripts/nsh_package.sh`, `justfile`, `.github/workflows/aleph-app-release.yml` | 桌面运行入口及生产包构建，按实际调用链改动 / Desktop selection and release packaging along the actual call chain |
| `src/gateway/server/connection/web_v1.rs`, `src/gateway/server/`, `interfaces/panel/web/host.js` | 同源 Web 接入、正式 URL 与旧链接兼容 / Same-origin Web, production URLs and bookmark compatibility |
| `interfaces/webchat/`, `docs/reference/DESKTOP_SHELL.md`, `docs/reference/RELEASE.md`, `AGENTS.md` 与 `CLAUDE.md` | 消费者退役和架构、发布文档同步 / Consumer retirement and synchronized architecture/release documentation |

### Task 1 — 转移编译与测试环境 / Move build and QA to PVE

- [x] 验证 `git status --short --branch`、`git worktree list` 和 `git merge-base --is-ancestor 13dd805eb main`。在 SSH 两端使用 `BatchMode=yes`、`StrictHostKeyChecking=yes` 并验证实际工作主机、目标架构和可用空间。 / Verified the local checkout and SSH host identities, architectures and capacity. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md)
- [x] 在两台测试机各建有磁盘空间的独立工作目录，复制当前提交及锁定的 submodule，并复验 commit、Git tree 和传输包哈希。选择含两笔本地提交的 `89c6435e4`，经 SSH 传输 Git 对象。 / Both hosts verified the staged commit, pinned submodules, Git trees and transfer digest. The selected revision included two local commits and was transferred over SSH. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md)
- [x] 在 Windows-test 的 `PowerShell -NoProfile -NonInteractive` 脚本中确认 x64 MSVC Rust、`link.exe`、NSH 0.7.2、Protobuf 与 clang。NSH 173 项与 Web host 46 项测试全过。 / Verified the x64 MSVC toolchain and passed 173 NSH and 46 Web host tests. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md)
- [x] 归档 Windows x64 Core、TSX Shell 和 Panel 资产的 SHA-256，记录编译后取哈希脚本退出 1 和复验退出 0。 / Recorded the Windows artifact hashes, the post-build hashing failure and the successful verification. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-x64-构建cli-与生产守卫--windows-x64-build-cli-and-production-guard)
- [x] Debian 部署后复核 `x86_64-unknown-linux-gnu`、WASM、GTK4/WebKitGTK、Xvfb、D-Bus、AT-SPI、Openbox、IBus/Pinyin。以当时本地 `main` 的 `52d1a3b91` 重建隔离检出。Cargo target 与临时目录均使用 ext4。 / Verified the deployed Debian build and GUI tools, restaged the selected revision, and checked the disk-backed Cargo and temporary paths. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md)
- [x] Debian 的固定检出通过 NSH 173 项与 Web host 46 项测试。Web bundle 初跑缺少 `llvm-ar` 命令，复跑使用已安装的 LLVM 19 路径。 / The pinned Debian checkout passed both Panel test suites. The Web bundle retry uses Debian's installed LLVM 19 archiver. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#debian-13-部署后复验--debian-13-post-deployment-preflight)
- [x] 在同一 Debian 固定检出完成 `panel-tsx-web` 与 `panel-tsx-bundle`，核对 125 个文件的 SHA-256 和 Wasm 文件头。 / Built the Web and desktop Panel assets on the same pinned Debian checkout and verified the asset manifest and Wasm header. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md)
- [x] 从同一 Debian 提交以锁定 release profile 构建 x86_64 Core 与 TSX 宿主，并复验 ELF 类型、CLI 版本、二进制 SHA-256 及临时 swap 清理。 / Built the x86_64 Core and TSX host with the locked release profile and verified the ELF types, CLI version, binary hashes and temporary swap cleanup. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#debian-x86_64-原生编译--debian-x86_64-native-build)
- [x] 在 Debian 13.8 检查 Ubuntu 24.04 x64 release Core、Terminal provider 的 ELF 依赖并运行 Core CLI。 / Verified Ubuntu-built ELF dependencies and the Core CLI on Debian. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md)
- [x] 在 Debian 13.8 解包 Ubuntu 24.04 x64 当前默认整包，验证可交互聊天输入框及测试退出清理。 / Verified the Ubuntu archive’s active composer and listener cleanup on Debian. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#ubuntu-整包在-debian-的桌面验收--ubuntu-archive-on-the-debian-desktop)
- [ ] 以 Ubuntu 24.04 为正式 Linux 构建基线，在 Debian 安装并运行同一个正式候选包，记录发行版差异及资产哈希。 / Build the formal candidate on Ubuntu 24.04, then install and exercise the same package on Debian and record distribution differences and asset hashes.

### Task 2 — 收齐原生平台证据 / Close native platform gates

- [x] Debian-test 从重建的 Ubuntu 原生入口归档复验保存目标、TLS TokenWall 配对、重启自动重连、实际 Chat 和关闭隐藏。 / The rebuilt Ubuntu native archive on Debian verified saved-target launch, TLS TokenWall pairing, relaunch reconnection, live Chat and close-to-hide. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#ubuntu-归档的-remote--remote-from-the-ubuntu-archive)

- [x] Windows x64 用桌面 Cargo 配置重建 ZIP，在获授权的 Limited 控制台复验现有 Local 窗口、Chat 写入 SQLite、隐藏与清理。 / Rebuilt the Windows x64 ZIP with the shell Cargo config and verified the existing Local window, persisted Chat, hide behavior and cleanup in the authorized Limited console. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#桌面-cargo-配置复验--shell-cargo-config-retest)

- [x] 用桌面 Cargo 配置重建 macOS 隔离原生归档，复验 ad hoc 校验、Local IPC 和菜单退出清理。 / Rebuilt the isolated macOS native archive with the shell Cargo config and verified its ad hoc seal, Local IPC and menu shutdown. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-package-terminal-receipt.md#桌面-cargo-配置复验--shell-cargo-config-retest)

- [x] Ubuntu 24.04 x86_64 使用桌面 Cargo 配置重建隔离原生入口归档，Debian 13.8 实装复验单窗、Chat 输入、隐藏后 Core 健康及清理。 / Rebuilt the isolated native-entry archive with the shell Cargo config and verified the single GTK window, Chat input, hide behavior and Core cleanup on Debian 13.8. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#ubuntu-归档复验--ubuntu-archive-retest)

- [x] `zou` 的活动 Windows 控制台 Session 1 可运行非提升任务，Medium 完整性与管理员组 deny-only 已实测。/ The authorized `zou` console session ran an unelevated probe with medium integrity and a deny-only Administrators group. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-已授权桌面令牌--authorized-windows-desktop-token)

- [x] Windows 在 PVE 跑 `python qa/nsh_desktop_ipc_windows.py baseline <server.exe> <host.exe>`，生产守卫下两端拒绝且无 pipe/profile/lock 残留。 / The PVE baseline verified that both production endpoints refuse Local IPC without creating a pipe, profile or lock. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-x64-构建cli-与生产守卫--windows-x64-build-cli-and-production-guard)
- [x] 从 SSH 驱动 Windows-test 上现有 `zou` 的非提权 console Session 1。原生窗口通过 `--connect` 连接隔离 loopback Gateway，无须输入 Token，关闭窗口后隐藏，独立 Gateway 继续响应。 / SSH drove the existing unelevated Windows console session and verified a visible token-free loopback connection, window close-to-hide and continued health of the independent Gateway. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-现有桌面会话和-loopback--windows-console-session-and-loopback)
- [x] 使用已授权的 Windows-test `zou` 活动桌面，以 Limited 令牌验证可见原生 Remote 的 TokenWall、Chat、保存目标、重启回连与关闭。 / The authorized Windows-test `zou` Limited console verified the visible native Remote TokenWall, Chat, saved target, reconnect and window close. [回执 / Receipt](../runs/2026-12-01-nsh-s6-windows-remote-receipt.md)
- [x] 在同一原生 Remote 路径复验 Microsoft Pinyin 实际按键、预编辑与提交，Core SQLite 恰保存一条 `你`。 / Actual Microsoft Pinyin keystrokes, preedit and commit on the same native Remote path persisted exactly one `你` message in Core SQLite. [回执 / Receipt](../runs/2026-12-01-nsh-s6-windows-remote-receipt.md#microsoft-pinyin-与-core-回读--microsoft-pinyin-and-core-readback)
- [x] Windows-test 专用诊断构建验证同账户往返、8 路并发和第 9 路 `ERROR_PIPE_BUSY`，两轮正常退出、EOF、管道删除与重绑。 / The diagnostic build verified same-account round trips, eight concurrent clients plus `ERROR_PIPE_BUSY`, and two graceful shutdowns with EOF, pipe removal and rebind. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-同账户-named-pipe--windows-same-account-named-pipe)
- [x] 在 Windows-test 用候选 ZIP 的 Core 和同提交的 release CLI 复验两端拒绝原生 Windows Local Named Pipe，未创建管道、配置或锁。解除守卫仍需跨账户诊断。 / The candidate ZIP Core and same-commit release CLI both refused native Windows Local named pipes on Windows-test without creating a pipe, profile or lock. The distinct-account diagnostic gates enabling this transport. [回执 / Receipt](../runs/2026-12-01-nsh-s6-windows-remote-receipt.md#windows-local-ipc-守卫--windows-local-ipc-guard)
- [x] Debian GTK 通过 Local Chat、任务板、Teams/Agent/Project workspace 写入、附件字节归档、Remote TLS 配对与重连、保存目标及 loopback 免凭据。 / Debian GTK passed Local Chat, task board, workspace writes, attachment archiving, Remote TLS pairing and reconnect, saved target and credential-free loopback. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#debian-gtk-本地与远程交互--debian-gtk-local-and-remote-interaction)
- [x] macOS LAN TLS 原生窗口通过 TokenWall 票据与共享 Token、Chat 与重启重连，loopback 无凭据，Core SQLite 哈希有效。使用进程限定的验收 CA。 / The macOS native window passed LAN TLS TokenWall with a ticket and a shared token, Chat, reconnect after restart, credential-free loopback, and valid Core SQLite hashes using a process-scoped QA CA. [回执 / Receipt](../runs/2026-12-01-nsh-s6-macos-remote-receipt.md)
- [x] macOS 使用只带隔离 CA 的原生壳，在可见窗口编辑并保存 Remote 目标，通过无参数重启、关闭隐藏和菜单重开。 / With only the isolated CA patch, the visible macOS shell passed Remote target edit and persistence, no-argument restart, close-to-hide and menu reopen. [回执 / Receipt](../runs/2026-12-01-nsh-s6-macos-remote-receipt.md#保存目标隐藏与重开--saved-target-hide-and-reopen)

- [x] macOS Local 通过系统选取框发送 PNG/JPEG，核对 Core 字节与预览像素并返回输入框。 / Verified native selection, archival bytes, visible PNG/JPEG pixels and return to the composer. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md#macos-图片预览--macos-image-preview)
- [x] Debian GTK 从会话文件打开已归档文本、PNG 和 JPEG，核验正文和窗口像素，返回列表并关闭至输入框。 / Debian GTK verified archived text and rendered PNG/JPEG pixels, file list return and composer restoration. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#debian-gtk-会话文件预览--debian-gtk-conversation-file-preview)
- [x] Debian GTK 复验真实 IBus Pinyin，候选提交后保持草稿，Enter 后 Core 恰保存一条 `中国`。 / Real IBus Pinyin committed a draft and Enter persisted exactly one `中国` message. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#debian-gtk-ibus-拼音--debian-gtk-ibus-pinyin)

- [x] 在 macOS arm64 构建 Core、TSX 桌面和 Web 包，核验 Local Chat 与 Web 历史、实时回复和重启后复配。 / Built arm64 Core, desktop and Web assets and verified native Local Chat and browser recovery. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md)

- [x] macOS Local 经系统 Open 面板发送附件，Core 归档字节一致。在同一窗口读回归档正文，再返回文件列表和输入框。 / Native Local Chat selected and sent a file, verified its Core bytes and displayed the archived text before returning to the list and composer. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md#macos-会话文件预览--macos-conversation-file-preview)

- [x] macOS 原生 Chat 的 Write/Edit 与 Chromium 富转录通过真实夹具复验，重启并配对后恢复同一会话且无重复发送。 / Verified native Write/Edit and rich browser history, including reopening the original session after pairing post-restart without a duplicate send. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md)
- [x] 独立复验 macOS Local 从设置回到原会话、历史向前分页保留锚点，以及浏览器在 Core 重启复配后恢复。 / Independently verified native Settings return, stable scrollback anchoring, and browser restoration after a Core restart and pairing. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md#macos-local-会话连续性--macos-local-session-continuity)

- [x] Ubuntu 原生入口归档使用仓库既有的 NSH GTK 补丁，Debian-test 自然启动一扇正常尺寸窗口，原生 Chat 输入、关闭隐藏及清理实测通过。 / An isolated Ubuntu native-entry archive built with the existing NSH GTK backport passed unadjusted window startup, native Chat input, close-to-hide and cleanup on Debian-test. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#linux-打包入口与内嵌窗口--packaged-linux-entry-and-embedded-window)

- [x] Debian-test 用同一 Ubuntu 原生入口归档验证真实 IBus 拼音选词、提交前无消息、提交后回复和唯一 SQLite 消息，关闭后完成进程与监听器清理。 / The same isolated Ubuntu native-entry archive passed real Pinyin input on Debian, including an unsent draft, a visible reply, one persisted message and shutdown. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#整包拼音输入--packaged-pinyin-input)

### Task 3 — 结清 S5 台账 / Close S5 parity

- [x] Terminal 所有者调用点守卫按现有会话与退出日志的两处比较更新。独立守卫复现修复前失败和修复后通过，重新编译后通过 57 项 Core 测试，另用 macOS 整包 provider 通过两项原生测试。 / The Terminal ownership census covers the live session and exit journal checks. The isolated guard reproduced the previous failure and passed after the update. A fresh build passed 57 Core tests and two separate checks with the macOS release provider. [回执 / Receipt](../runs/2026-11-29-nsh-s5-retained-terminal-receipt.md#terminal-所有者调用点--terminal-ownership-call-sites)

- [x] 验证 Gateway 方法角色台账和 Terminal 显式注册。锁定构建通过 47 项专项，另复验真实 provider 共享及所有者撤销。 / Verified Gateway RPC role rulings and Terminal registrations in 47 targeted tests, plus two real-provider tests for sharing and owner revocation. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#gateway-方法角色台账复验--gateway-rpc-role-census-reverification)

- [x] Core 将 `cron.job.changed` 限于管理员。事件分类、连接准入和 v1 路由 65 项通过，真实 Chromium WebSocket 单跑通过。旧 Cron 管理员跨窗口刷新通过，成员收到零条通知。 / The Core restricts `cron.job.changed` to operators. The focused suite passed 65 tests and the separately run Chromium WebSocket check passed. The legacy Cron browser verified cross-window refresh and zero member notifications. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#core-变更事件范围复验--core-change-event-scope-retest)

- [x] NSH 候选 Cron 在 390/1100 px 双 TLS 实测跨窗口刷新、保留草稿、退出编辑后读回和成员隔离。 / The staged NSH Cron passed cross-window refresh, draft retention, refresh after closing the editor and member isolation in all four width and TLS combinations. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#候选-cron-跨窗口更新--candidate-cron-cross-window-refresh)

- [x] Terminal 和 Gateway 扩大回归实际通过 70 项，另单跑默认忽略的真实 Chromium WebSocket 准入检查通过。 / A fresh Core build passed 70 Terminal and Gateway tests and the separately invoked live Chromium WebSocket admission test. [回执 / Receipt](../runs/2026-11-29-nsh-s5-retained-terminal-receipt.md#terminal-主题守卫复验--terminal-topic-guard-verification)

- [x] 候选运行时从干净目录下载并安装 Obscura v0.2.7，验证就绪、可执行文件摘要及 member 隔离。 / The candidate downloaded and installed Obscura v0.2.7 from a clean runtime directory, verified its executable hash and showed Ready only to the operator. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#候选实际安装-obscura--candidate-installs-obscura)

- [x] 显式候选 Runtimes 在两种 TLS、390/1100 px 均通过现有 Git 探测、实时更新和 member 隔离。 / The staged runtime card resolved an existing Git installation and updated live for the operator only in all four Chromium cases. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#候选运行时安装--candidate-runtime-installation)
- [x] 无会话库时，运行时安装进度仍按实时连接角色发送。 / Verified that operator-only runtime progress also enforces the connection role in storeless wiring. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#无会话库的运行时进度--runtime-progress-without-a-session-store)
- [x] 旧 Runtimes 的安装按钮触发实际 Core 探测和进度，重载后显示 Ready。 / Verified legacy runtime install, progress delivery and the stale card until reload. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#旧运行时安装与进度--legacy-runtime-install-and-progress)
- [x] 候选 Usage 在两种 TLS 和两种视口显示 Core 团队用量和 agent 明细，并遵守成员可见性。 / Verified candidate team usage and member visibility across both TLS transports and widths. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md)
- [x] 验证旧 Usage 的团队汇总、agent 明细及另一主体的空列表。 / Verified populated legacy team usage and the directory visible to a separately paired member. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md)

- [x] 验证旧 `/settings/plugins` 的实际用户流程，包括本地市场注册、索引变更、插件安装和卸载。验收同时确认 member 的 Core 拒绝及旧界面的错误空状态。 / Verified the legacy Settings workflow for local marketplace registration, index refresh, plugin installation and removal. Observed Core refusing member requests and the legacy page showing an incorrect empty state. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#生产插件设置--production-plugin-settings)

- [x] 验证旧 `/extensions` 在 390 px 和 1100 px 原生 TLS 的披露确认、本地插件安装、停用、启用与移除，核对 Core 结果及列表读回。 / Verified review acknowledgement, local plugin installation, disable, enable, removal and Core readback in the legacy catalog at both widths over native TLS. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#扩展目录用户管理--extension-catalog-management)

- [x] 在 390 px 可信代理 TLS 复验真实会话文件、Markdown 与图片预览、下载字节及成员和来源拒绝。 / Verified conversation file rendering, byte-identical downloads, and member and origin denials at 390 px over trusted proxy TLS. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md#390-px-会话文件--conversation-files-at-390-px)

- [x] 在两种 TLS 入口实测浏览器候选的 390 px 项目目录预览、归档会话、过滤、搜索和工具输出预览。 / Verified candidate project preview, archived sessions, filters, search and tool output at 390 px over both TLS paths. [S6 回执 / S6 receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md#390-px-项目工作区与会话历史--project-workspace-and-session-history-at-390-px)

- [x] 用独立 operator 与 member 验证旧 Dashboard 的 Heartbeat 读取范围和 Trace 回放拒绝。 / Verified the legacy Heartbeat read audience and Trace replay denial with separate operator and member sessions. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-dashboard-audience-receipt.md)

- [x] 验证 1100 px 原生 TLS 的旧扩展目录对独立 member 拒绝读取，记录页面权限提示和空列表。 / Verified member catalog denial, its visible role requirement, and the empty state at 1100 px over native TLS. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#扩展目录用户管理--extension-catalog-management)

- [x] 通过旧扩展目录真实安装、停用、重新启用和移除 DOM 插件，并逐阶段验证规范 URL 的字节与匿名拒绝。 / Verified canonical asset bytes and anonymous denial across actual DOM plugin install, disable, enable and removal. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#用户管理与-dom-资产--user-managed-dom-asset-publication)

- [x] 独立 operator 通过插件 RPC 验证 DOM 插件就地升级，确认旧 revision 资产撤回、新 revision 字节及移除。 / Verified in-place plugin upgrade through operator RPC, including old asset withdrawal, new revision bytes and removal. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#用户管理与-dom-资产--user-managed-dom-asset-publication)

- [x] 旧手机 Alerts 在 390 px 原生 TLS 核验 operator 待审轮询、同文档离开后停止和已配对 member 的 Core 拒绝。 / The legacy phone Alerts page verified operator polling, polling cleanup on same-document navigation and Core denial for a paired member. [回执 / Receipt](../runs/2026-11-29-nsh-s5-phone-alerts-receipt.md#s6-旧手机-telecom-轮询--s6-legacy-phone-telecom-polling)
- [x] 候选包和书签开启时，390 px 双 TLS 复验保留 `/more/alerts`。实际系统告警订阅和 Core 回包产生空态，未读角标和关闭仍由旧端承载。 / With the candidate package and bookmarks enabled, both TLS paths verified the retained `/more/alerts` at 390 px. Actual subscriptions and Core responses produced the empty state. The legacy consumer retains the unread badge and dismissal. [回执 / Receipt](../runs/2026-11-29-nsh-s5-phone-alerts-receipt.md#系统告警保留路径--retained-system-alert-entry)
- [x] 旧 `/dashboard/trace` 用实际 Chat run 验证 operator 实时渲染和持久回放、member 收不到该 run 且回放被拒绝。 / Verified the old Trace page against a real Chat run, including live rendering, persisted replay and member isolation. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-dashboard-audience-receipt.md)
- [x] 旧 Tasks 的 Heartbeat 页用真实定时器生成运行记录，验证 member 读到界面历史而更新被拒，operator 删除后读回空列表。 / Verified a timer-generated run in the legacy Heartbeat page, member read and write boundaries, and operator cleanup. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-dashboard-audience-receipt.md)
- [x] 旧 Chat Canvas 核验宽屏入口、operator 创建与改名、刷新读回，以及独立 member 的列表隔离。 / Verified the wide legacy Chat Canvas entry, operator create and rename, reload readback, and separate member list isolation. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-canvas-receipt.md)
- [x] 真实管理页禁用和移除后，已打开的模块化消费者各卸载一次并停止轮询。 / Verified one unmount and stopped polling after each real management action. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#已挂载扩展撤销--withdrawal-of-a-mounted-extension)
- [x] 手机 Alerts 接入 Core Telecom 审批。390 px 双 TLS 实测 operator 空列表、member 拒绝及卸载后停止轮询。同一 Web 包通过隔离 Core 的实际审批台账验证完整正文复核、原生 TLS 批准和受信反代 TLS 拒绝。 / Compact Alerts uses Core Telecom approvals. Both TLS paths at 390 px passed empty operator reads, member denial and polling teardown. The same Web bundle verified full-body review, native TLS approval and trusted-proxy TLS rejection against the isolated Core approval ledger. [回执 / Receipt](../runs/2026-12-01-nsh-s6-candidate-telecom-receipt.md)
- [x] 候选 Dashboard Heartbeat 展示 Core 任务状态和真实运行历史。390 px 和 1100 px 双 TLS 实测独立 operator 与 member 的任务列表、详情和定时运行记录。 / Candidate Dashboard Heartbeat displays Core task status and actual run history. Both widths and TLS paths verified the list, detail and timer-generated record with separate operator and member identities. [回执 / Receipt](../runs/2026-12-01-nsh-s6-candidate-heartbeat-receipt.md)
- [x] 候选 Heartbeat 管理在同一四格矩阵验证 operator 创建、修改、停启、手动运行持久历史和删除，以及 member 的 Core 拒绝。 / The candidate Heartbeat management verified operator creation, editing, toggling, persisted manual runs and deletion, plus member refusal by Core in the same four TLS and width cases. [回执 / Receipt](../runs/2026-12-01-nsh-s6-candidate-heartbeat-receipt.md#管理操作--management-operations)
- [x] 候选 Trace 在 390 px 与 1100 px 的双 TLS 环境完成真实 Chat 实时事件、持久回放及独立 member 拒绝。 / The candidate Trace verified live events from real Chat, persisted replay and independent member denial over both TLS paths at 390 px and 1100 px. [回执 / Receipt](../runs/2026-12-01-nsh-s6-candidate-trace-receipt.md)
- [ ] 对照台账逐条核对剩余功能与旧入口。优先独立处理系统和 Telecom Alerts/未读、Dashboard Trace/Heartbeat 及受众、Chat Canvas/Workspace 和原生保存、第三方扩展安装/更新/卸载。每条先定位实际旧渲染点和 Core 策略，再验证真实页面、拒绝与效果。对无生产事实源或尚未支持的表面记录实证及保留路径或获批处置。 / Verify actual legacy behavior, Core audience and outcomes for open rows. Document and approve dispositions for surfaces without a live source or replacement.
- [x] Debian 13.8 从 Ubuntu 整包启动 Core 和 provider，复验保留 Terminal 的真实 Wasm、输入、重连与退出。 / Verified the retained Terminal consumer against the extracted Ubuntu release. [回执 / Receipt](../runs/2026-11-29-nsh-s5-retained-terminal-receipt.md#ubuntu-整包中的-terminal--terminal-from-the-ubuntu-archive)
- [x] 在 Debian-test x86_64 对保留 `/terminal` 运行完整 Chromium 用例，使用实测 Core、按发行契约布置的 Terminal provider 与原嵌入 Wasm。 / Ran the full retained `/terminal` Chromium fixture on Debian x86_64 with the verified Core, release-layout provider and embedded Wasm. [回执 / Receipt](../runs/2026-11-29-nsh-s5-retained-terminal-receipt.md#s6-debian-x86_64-保留入口--s6-debian-x86_64-retained-entry)
- [x] macOS 同源整包 Viewer 在 390/1100 px 通过无 grant 及无效片段直达、刷新和共享资源核对。 / The packaged macOS Viewer passed bare-link and malformed-link checks at both widths, including reload and asset identity. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#macos-整包-viewer-入口--packaged-macos-viewer-entry)
- [x] macOS 同源整包在原生 TLS 的 HTTP/1.1 对照通过真实 Viewer grant、首帧与关闭绑定标签；记录同包 HTTP/2 兑换返回 403。 / The packaged macOS Viewer passed the native TLS HTTP/1.1 control with a real grant, first frame and bound target close. The same package returned 403 on HTTP/2 consume. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#有效-grant-与关闭绑定标签--valid-grant-and-bound-target-close)
- [x] 修复 Viewer 原生 TLS HTTP/2 的 authority 解析。重建 Core 后验证 HTTP/2 与 HTTP/1.1 的首帧和绑定标签关闭，并在 HTTP/2 单独验证显式撤销。 / The rebuilt Core passed first-frame and bound-target closure checks over both HTTP versions, plus a separate HTTP/2 grant revocation. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#viewer-的-http2-来源校验--viewer-origin-validation-over-http2)
- [x] 同一修复 Core 在可信 TLS 反代完成 Viewer 首帧、关闭绑定标签和画面移除。 / The same rebuilt Core passed Viewer frame and target-close checks through the trusted TLS proxy. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md#viewer-可信-tls-反代--viewer-through-a-trusted-tls-proxy)
- [ ] Terminal、Standalone Viewer、DOM 已发布扩展分别记录当前入口、资源、准入、撤销/退出及生命周期。复用已提交回执，按当前候选包补变更影响的场景。 / Reuse existing evidence and retest affected lifecycle and access paths against the selected candidate.

### Task 4 — 在隔离候选证明正式 Web 入口 / Prove production URLs in staging

- [x] 验证候选 `/chat/history` 在双 TLS 与 390/1100 px 直达和刷新。390 px 选择会话后可返回或前进，地址不带会话键。1100 px 核验 Chat 编辑区和同屏归属会话列表，选择、刷新和重新加载均读回 Core。 / Verified staged `/chat/history` navigation and reload at both widths and over both TLS paths. At 390 px, browser history restores the selected conversation without putting its key in the URL. At 1100 px, the Chat composer and scoped list appeared together, and selection, refresh and reload read back Core state. [书签 / Bookmark](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#chat-history-书签--chat-history-bookmark) · [宽屏列表 / Wide list](../runs/2026-12-01-nsh-s6-wide-chat-receipt.md)
- [x] 旧 /chat/history 在 390 px 验证会话筛选、选择、返回和刷新，在 1100 px 验证 Chat 编辑区。 / Verified legacy phone history filtering, selection, Back and reload, and the Chat editor at 1100 px. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#旧-chat-历史直达--legacy-chat-history-bookmark)

- [x] 实测旧 Cron 两个管理员窗口间的实时更新，以及成员列表请求被拒后仍收到任务 ID 的边界缺口。 / Observed live refresh across two legacy operator windows and found that the change event could reach a member whose list read was denied. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#旧-cron-跨窗口更新--legacy-cron-cross-window-refresh)

- [x] 实测旧 `/dashboard/overview` 的 390 px 与 1100 px。手机显示一个真实加入事件，页面提前取消通配订阅，离开浏览器事件未到达。宽屏未读活动计数。 / Verified the legacy leaf at both widths, including a rendered join, the early wildcard unsubscribe and the missing departure on phone. The wide leaf made no activity read. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#旧-dashboard-overview--legacy-dashboard-overview)

- [x] 候选 Cron 在两种 TLS、390/1100 px 实测任务历史、新建、改名和告警编辑，报告记录业务页面的实际视口。 / Verified candidate Cron history, creation, rename and alert editing at measured 390/1100 px over both TLS paths. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#候选-cron-双视口--candidate-cron-at-both-widths)

- [x] 旧 `/dashboard/cron` 在宽屏核验 operator 历史和改名持久化、member 拒绝，在 390 px 核验 Dashboard 菜单。 / Verified the legacy Cron history and rename for the operator, member denial at wide width, and the Dashboard menu at 390 px. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#旧-cron-入口--legacy-cron-entry)

- [x] 验证开启候选书签时旧 Usage 与 Runtimes 仍提供团队选择和实际刷新。 / Verified the legacy Usage team selector and Runtimes rescan with preview bookmarks enabled on native TLS at 1100 px. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md)

- [x] 逐项核对生产 Router、旧书签生成位置和候选片段，记录各路由的验收范围。 / Audited the production router, legacy link producers and candidate fragment handling. [源码台账 / Source inventory](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md)
- [x] 在 `/v1/panel/` 候选路径完成 390 px、1100 px 与双 TLS 四组浏览器测试，复验同源 Wasm MIME 和字节哈希。 / Verified the staged candidate at both widths over both TLS paths, including same-origin Wasm MIME and bytes. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md)
- [x] 在 390 px 双 TLS 验证 Gateway Logs 书签的真实筛选、重载、未配对零读取及成员身份的 Core 拒绝。 / Verified filters, reload, no reads before pairing and Core denial for a member in both TLS paths. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-build-web-receipt.md)
- [x] 定时任务旧书签在双 TLS 与两种宽度通过 Core 历史、导航、跨窗口刷新和成员隔离。 / The staged Scheduled Jobs bookmark passed run history, navigation, cross-window refresh and member isolation in all four cases. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#定时任务书签--scheduled-jobs-bookmark)
- [x] 运行时旧书签在双 TLS 与两种宽度复验 Core 探测、重载、返回及前进。 / The staged Runtimes bookmark passed install and history traversal in all four cases. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#运行时书签--runtime-bookmark)
- [x] 用量旧书签在双 TLS 和两种宽度复验团队用量、重载、返回及前进。 / The opt-in Usage bookmark restored the team usage view after reload and history traversal in all four cases. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#用量书签--usage-bookmark)
- [x] 在仅显式开启的隔离 Gateway 验证 `/dashboard/logs` 和 `/dashboard/memory` 的旧书签直达。两个路径均在 390 px、1100 px 和两种 TLS 下复验真实数据与回执。 / Verified both legacy bookmarks under explicit staging opt-in, at both widths and over both TLS paths. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md)
- [x] 在 390 px 与 1100 px 双 TLS 复验旧配对 URL、共享 Token 书签、地址栏清理及旧储存凭据回连，同一隔离 Gateway 的候选入口也通过同源 `/v1/session`、Cookie 与 `/v1/ws` 主体验证。 / Both widths and TLS paths verified legacy credential links, URL scrubbing, reconnect with stored credentials and the same-origin v1 exchange and paired subject. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#旧凭据与同源配对--legacy-credentials-and-same-origin-pairing)
- [x] 在 390 px 与 1100 px 双 TLS 下，使用 Leptos 已配对设备显式换取 Web v1 Cookie，并验证 Core 撤销同时阻止旧设备凭据与原 Cookie 重连。 / Across both widths and TLS paths, exchange a previously paired Leptos device credential for a Web v1 cookie and verify that Core revocation blocks both credentials on reconnect. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#旧设备凭据与撤销--legacy-device-exchange-and-revocation)
- [x] 在显式预览的旧 `/settings/behavior` 书签复验双 TLS、390 px 和 1100 px 的直达与浏览器历史，确认 Core 修改、重载读回与配置持久化。 / Verified the staged Behavior bookmark and browser history at both widths over both TLS paths, with Core update, reload readback and persisted config. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#回复行为书签--reply-behavior-bookmark)
- [x] 隔离候选在双 TLS、390 px 和 1100 px 核验已配对设备自动接续一次、现有 Cookie 主体不变，以及撤销后重配对。 / Verified automatic handoff once, preservation of a live cookie subject, and re-pairing after revocation in the staged matrix. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#旧设备身份自动接续--automatic-legacy-device-handoff)
- [x] 模型与嵌入供应商旧书签在隔离候选通过直达、历史、刷新与实际配置写入，覆盖双 TLS 和 390 px、1100 px。 / Verified both legacy provider bookmarks against the staged candidate, including browser history and persisted Core settings, at both widths and TLS paths. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#供应商设置书签--provider-settings-bookmarks)
- [x] 执行、会话、技能与记忆四条旧设置路径通过 16 组导航及 Core 结果验证。 / Four additional Settings paths passed all 16 navigation and Core effect checks. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#四条设置书签--four-settings-bookmarks)
- [x] 外观书签在双 TLS、390 px 与 1100 px 验证旧浏览器五项偏好首次导入、新选择优先与历史恢复。 / Verified the staged Appearance bookmark and five browser preference imports at both widths over native and proxy TLS. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md#外观书签和浏览器偏好--appearance-bookmark-and-browser-preferences)
- [x] 候选 Trace 精确书签 `/dashboard/trace` 在四组双 TLS 与视口中通过直达、历史、重载和真实回放，成员权限沿用 Core。 / The exact staged Trace bookmark passed direct entry, browser history, reload and actual replay in all four TLS and width cases, with Core enforcing member permissions. [回执 / Receipt](../runs/2026-12-01-nsh-s6-trace-bookmark-receipt.md)
- [ ] 按源码台账逐一接入 NSH 正式入口。保留查询、子路径与返回历史的业务语义，含 `/more`、`/more/alerts`、Dashboard 子路由及 `/dashboard/memory` 重定向、Settings、会话、项目、配对深链和独立消费者 URL。对现存布局恢复、旧有效身份及撤销身份写针对性回归。 / Build a testable legacy URL map from the real router and ledger. Preserve query, redirects, history, layout restore and identity behavior.
- [x] 实测候选入口拒绝错误来源、不受信转发、缺少协议与重复协议头，并用正确来源与真实 TLS 终止代理复验准入。 / Verified origin and forwarding denials and successful admission through the correct origin and a real TLS-terminating proxy. [回执 / Receipt](../runs/2026-11-30-nsh-s6-preview-bookmarks-receipt.md)
- [ ] 使用隔离 Gateway、原生 TLS 与可信终止 TLS 反代各跑同一构建。在 390 px 和宽屏从正式 URL 验收直达、刷新、前进后退、实际 RPC 与授权结果、资源 MIME 和 `nsh.wasm` 加载。核对错误来源和未受信转发的拒绝。 / Run the same candidate over both TLS paths at phone and wide widths. Verify actual rendered content, scoped effects, assets and origin/trust checks.

### Task 5 — 同版本签名包与整包回退 / Verify signed packages and whole-package rollback

- [x] 核对 macOS、Ubuntu x64 和 Windows x64 生成的 NSH Cargo 工作区均选用根清单对应的 AppView 回移修订。 / Verified that the generated NSH Cargo workspaces use the same AppView backports as the repository manifest on all three targets. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#打包-cargo-依赖解析--packager-cargo-dependency-resolution)

- [x] Debian-test 从同一隔离归档手动恢复 1 × 1 窗口，验证原生 Chat 输入、关闭隐藏、Core 继续服务及夹具清理。 / Verified native Chat typing, close-to-hide and Core cleanup after manually recovering the 1 × 1 window in the same isolated archive. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md)
- [x] Ubuntu 24.04 原生入口初版归档在 Debian-test 复现空白与 1 × 1 像素窗口。后续同源归档用正式打包配置启动后，出现 1180 × 775 的可用窗口，AT-SPI 确认原生 Chat 已连接。切换源码的整包仍需重复此检查。 / The first Ubuntu native-entry archive reproduced a blank and a 1 × 1 window on Debian. The subsequent same-source archive built with the release packaging configuration opened a usable 1180 × 775 window and exposed connected native Chat through AT-SPI. Repeat this check for the cutover revision. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#linux-打包入口与内嵌窗口--packaged-linux-entry-and-embedded-window)

- [x] 使用发行脚本制作隔离 macOS 原生入口归档，实际验证内层 AppView、无需 Token 的随包 IPC 和菜单退出清理。该归档通过 ad hoc 校验。 / The isolated macOS native-entry archive passed its ad hoc seal, native AppView, Local IPC and menu shutdown checks. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-package-terminal-receipt.md#隔离原生入口归档--isolated-native-entry-archive)

- [x] 旧 macOS Core 签发的成员票据可在包内候选兑换，重启后仍解析为原成员。 / The packaged candidate redeemed the old member ticket and recovered the same paired member after restart. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#旧配对票据跨版本接续--pairing-ticket-continuity)
- [x] Debian 13 对 Linux 新旧整包内的 Core 验证会话续写、停机快照恢复与升级前已配对成员的四次重连。 / Verified conversation continuity, snapshot restoration and the previously paired member across four reconnections on Debian. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#debian-上的-linux-整包数据与身份--packaged-linux-core-data-and-identity-on-debian)
- [x] 在 Windows-test 复验新旧包内 Core 的会话续写、原地降级、再升级与停机快照恢复。 / Verified five Windows boots with the packaged Cores and SQLite snapshot restoration. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#windows-归档内的-core-迁移--migration-between-packaged-windows-cores)
- [x] macOS 用新旧归档内的 Core 核验升级前已配对的 member，四个换版和恢复阶段均读回原 ID 和角色，六次进程正常退出。 / The packaged macOS Cores recovered the original member identity in all four stages after pairing on the previous release, with six clean exits. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#macos-升级前已配对设备--macos-device-paired-before-upgrade)

- [x] Windows-test 用新旧归档内的 Core 核验升级前已配对的 member。相同设备凭据通过四次换版与恢复，全部六次进程正常退出。 / On Windows-test a member paired on the old packaged Core and retained the same identity across all four subsequent boot stages. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#windows-升级前已配对设备--windows-device-paired-before-upgrade)

- [x] 用 macOS 新旧归档内的 Core 复验五次启动、原地降级的历史可见性和停机快照恢复。 / Verified five boots across both packaged macOS Cores, including limited downgrade visibility and snapshot recovery. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#macos-归档内的-core-迁移--migration-between-packaged-macos-cores)

- [x] 修复发行工作流对 macOS 解包目录的识别，并比对同源归档内 Core 和 provider 的 SHA-256。 / Verified the release payload checker against the macOS app bundle, flat CLI layout and a mismatched selector. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-package-terminal-receipt.md)

- [x] 核验发行步骤从单个平台选择唯一归档，验收解包使用与上传相同的文件。零个和多个候选均拒绝。 / Verified that package smoke tests and asset upload use the same unique platform archive. Missing and ambiguous matches fail. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#平台归档选择--platform-archive-selection)
- [x] 验证候选签名任务与发布权限的分离，以及缺失密钥和错误密钥的失败路径。 / Verified the candidate workflow conditions, release permissions and failures for absent and mismatched keys. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#候选签名工作流--candidate-signing-workflow)

- [x] 本机 macOS 应用包通过 ad hoc 严格验签，解包后的 Core 完成 Terminal 选版、启动和回收。 / The local macOS package passed strict ad hoc verification, and its extracted Core selected, activated and reaped Terminal. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-package-terminal-receipt.md)
- [x] 从同一 macOS 本机归档启动真实 Local 窗口，核验包内 Core 与 Leptos，再通过原生菜单停止且释放端口。三平台共用源码 `a866918b6` 的 macOS 归档也已通过同组验收，SHA-256 `b90668965979d2afe0d257b861858004dd3b53209528057ea82149b97afe8d5b`。 / Verified Local launch, bundled Core and Leptos, native shutdown and listener cleanup for both macOS archives, including the shared build revision. [回执 / Receipt](../runs/2026-11-30-nsh-s6-macos-package-terminal-receipt.md)
- [x] 重新下载并核对 `v26.9.1` 三个整包的 SHA-256 与 Tauri 更新签名，记录标签提交与 macOS 系统校验输出。/ Independently verified the three rollback assets against the release hashes and Tauri updater signatures, and recorded the tagged commit and macOS OS assessment. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md)
- [x] 在 Windows-test 解包同源 ZIP、编译隔离安装器，复验实装的宿主、Core、Terminal provider、CLI 与卸载。 / Verified the same-source Windows ZIP, installer, installed payload, CLI and uninstall. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-同源-zip-及安装器--windows-archive-and-installer)
- [x] 同一 Windows ZIP 在隔离资料目录复跑，WebView2 发送一条 Chat，Core 的 `sessions.db` 持久化单条匹配记录。 / The same Windows archive sent a Chat message in WebView2, and the isolated Core's `sessions.db` retained one matching row. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-同源归档的可见窗口--visible-windows-window-from-the-same-source-archive)
- [x] 从 Windows 同源 ZIP 复验实际 WebView2 退出连接遮罩、无 TokenWall、关闭隐藏及 Core 清理。 / The same-source Windows ZIP reached connected WebView2 Chat without a TokenWall, hid on close and passed Core cleanup. [回执 / Receipt](../runs/2026-11-30-nsh-s6-pve-source-receipt.md#windows-同源归档的可见窗口--visible-windows-window-from-the-same-source-archive)
- [x] 在 Windows-test 复验同一已下载的旧版安装器。SHA-256 相符，系统 Authenticode 返回 `NotSigned`。 / Windows-test matched the rollback installer digest and reported its Authenticode status. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md)
- [x] 从旧版 macOS 归档独立运行 arm64 Core，核对版本、隔离 loopback 健康检查、Leptos 根页及正常关闭。 / Verified version, isolated loopback health, the Leptos root and clean shutdown from the old macOS archive’s standalone Core. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md)
- [x] 在 Debian 13.8 x86_64 隔离桌面启动同一份已验签旧 AppImage，观察真实窗口、包内 Core 健康和关闭后的端口。 / Launched the verified rollback AppImage on Debian and observed the window, bundled Core and listener cleanup. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md)
- [x] 从已验签 NSIS 安装器提取 Windows x64 Core，在 Windows-test 核验版本、loopback 健康、旧入口和 Ctrl-C 退出。 / Verified the extracted Windows rollback Core version, loopback health, legacy entry and Ctrl-C shutdown. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#windows-x64-core-回退件--windows-x64-rollback-core-payload)
- [x] macOS 隔离 Core 验证旧会话升级与续写、旧二进制直接回退时仅见旧轮次、恢复升级前快照后读回原会话。 / Verified standalone macOS Core upgrade and continuation, the in-place downgrade visibility limit, and recovery of the original conversation from the pre-upgrade snapshot. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#macos-core-与-sqlite-快照--macos-core-and-sqlite-snapshot)
- [x] 用同一提交的 macOS arm64、Ubuntu x86_64、Windows x64 更新归档制作隔离开发签名清单。NSH 0.7.2 验证三份完整文件，拒绝缺签名、改动的清单或归档，并跳过同版本更新。 / Signed the three same-source update archives with an isolated development key. NSH 0.7.2 verified the complete files, rejected missing signatures and altered manifests or archives, and skipped an equal-version update. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#三平台开发签名--three-platform-development-signing)
- [x] macOS、Debian-test 与 Windows-test 以 NSH 0.7.2 验证实际签名归档，并在隔离安装目录执行预备、安装替换和整目录恢复。 / On macOS, Debian-test and Windows-test, NSH 0.7.2 verified the signed archives, staged and applied the replacements, and the fixture restored each complete installation directory. [回执 / Receipt](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#开发签名整包安装演练--development-signed-installation-rehearsal)
- [ ] 候选默认入口变更后，使用正式脚本重建三平台完整包及所需安装器、更新清单，核对实际主入口、Core 和 SHA-256。 / Rebuild all three archives, installers and the update manifest from the candidate default changes. Verify the entry points, Core and SHA-256 digests.
- [ ] 对每个平台从已验签的上一版整包安装到隔离测试配置，再通过实际支持的更新路径升级，验证启动、版本、既有设备身份/目标和 SQLite 业务数据，演练恢复同一套旧包和资料。记录验签输出、迁移/回退兼容及重启结果。签名或回退证据缺失时保留门槛。 / Rehearse signed upgrade and rollback on each platform with representative existing state. Verify restored app, Core, trust and data.

### Task 6 — 分别提交桌面和 Web 默认值 / Switch desktop and Web defaults

- [ ] 所有前置门槛满足后，先提交正式桌面入口及对应打包接线，实装验证三平台 Local/Remote、批准的 Windows 约束和进程生命周期。 / Commit and verify desktop selection and packaging with the accepted Windows restrictions.
- [ ] 独立提交 Gateway 正式浏览器入口切换，执行 Task 4 正式 URL 矩阵，并在切换后的实际整包复演 Task 5。每个提交附包和验证回执，保留可回退入口和整包。 / Commit the browser default separately and rerun the production URL and rollback matrices against the packaged result.

### Task 7 — 依证据退役旧入口 / Retire legacy entry points by evidence

- [x] 从原生 TLS 隔离 Gateway 核验 `/terminal` 和 `/viewer/browser` 当前加载同一 Leptos 嵌入 Wasm，区分 Viewer 页面和传输路由。 / Verified both retained pages load the same embedded Leptos Wasm and identified the separately mounted Viewer transport. [资产台账 / Asset ledger](2026-11-28-nsh-panel-production-entry-ledger.md#保留-web-消费者的资源依赖--retained-web-consumers-and-their-assets)
- [ ] 从运行入口和资产加载逐项确定可移除的 Leptos 主 Panel 路由、构建与嵌入资产。保留仍有实证消费者的受控兼容能力。按可独立还原的改动提交，每步重跑剩余 URL、Terminal、Viewer、DOM、同源授权与发行检查。 / Retire routes, builds and embedded assets in reversible slices while proving each remaining consumer and release path.
- [ ] 同步架构、发布、台账、最终回执及 `AGENTS.md` / `CLAUDE.md` 中受影响的入口描述。 / Synchronize the architecture, release docs, ledger, final receipt and affected project entry descriptions.

## S6 切换判定 / S6 cutover decision

正式桌面和 Gateway Web 默认入口仍使用 Leptos。Windows Local 沿用已验收的 WebView2，生产守卫继续拒绝原生 Named Pipe 通道。PVE 构建、候选界面与回退资产的已验收部分以上文各切片回执为准。 / The production desktop and Gateway Web entries still use Leptos. Windows Local uses the verified WebView2 path, and the production guard continues to deny the native named-pipe transport. The linked receipts identify the verified PVE builds, candidate UI and rollback assets.

| 门槛 / Gate | 待验收证据 / Evidence still required |
| --- | --- |
| 原生 Remote 与 Windows IPC / Native Remote and Windows IPC | 第 2 项通过。macOS 和 Windows-test 的 `zou` 非提权桌面均完成 LAN TLS、原生配对、Chat、保存目标、重连和关闭验证。Windows Local 守卫也通过复验。按第 6 项在候选整包重测。 / Task 2 passed. macOS and the unelevated Windows-test `zou` desktop both verified LAN TLS, native pairing, Chat, saved targets, reconnect and close. The Windows Local guard also passed its follow-up run. Task 6 repeats these checks on the cutover packages. [macOS](../runs/2026-12-01-nsh-s6-macos-remote-receipt.md) · [Windows](../runs/2026-12-01-nsh-s6-windows-remote-receipt.md) |
| S5 与正式 URL / S5 parity and production URLs | 隔离候选已验证十五条旧书签、浏览器外观偏好导入和旧设备身份接续。完整正式 URL、切换后的既有身份、未读与已填充告警、Canvas 和原生保存仍按各台账项验收。模块化 DOM 消费者的管理撤回已通过双页实测。 / The staged candidate covered fifteen legacy bookmarks, browser appearance import and automatic legacy device handoff. The full production URL matrix, continuity after switching the default, populated alerts and unread state, Canvas and native saving still have open ledger rows. The modular consumer passed the two-tab management withdrawal test. |
| Gateway 扩大回归 / Broader Gateway regression | 最近一次 Gateway 子集 5137 通过、4 失败、8 忽略，包含通过的 Terminal 所有者台账和转录来源守卫。Capability 事件、BTW 及两个斜杠命令守卫仍失败。 / The latest Gateway subset returned 5,137 passed, 4 failed and 8 ignored, including the passing Terminal ownership census and transcript source guard. Capability events, BTW and two slash-command guards still fail. [回执 / Receipt](../runs/2026-11-30-nsh-s6-legacy-url-inventory.md#转录来源守卫--transcript-source-guard) |
| 同源签名整包 / Signed packages from one source revision | 三端同源归档均通过隔离开发签名与完整性核验。候选默认入口的签名升级及整包恢复仍待实装验收。 / All three same-source archives passed development signature and integrity verification. The candidate defaults still require an installed signed upgrade and whole-package restoration. [归档及回退 / Archives and rollback](../runs/2026-11-30-nsh-s6-rollback-assets-receipt.md#三平台开发签名--three-platform-development-signing) |

## PVE 只读预检 / PVE read-only preflight

2026-11-30 从开发机使用已知 SSH 主机密钥完成连接。 / Both hosts accepted SSH with existing known host keys on 2026-11-30.

| SSH 主机 / Alias | 实测 / Observed | 执行条件 / Execution condition |
|---|---|---|
| `Windows-test` | Windows 11 Pro build 28000 x64，4 逻辑 CPU、约 12 GiB RAM、C: 空闲约 135 GiB。x64 MSVC 组件已发现，Python 和 NSH 命令可见。/ x64 MSVC, Python and NSH detected. | 当前 SSH PATH 未找到 Rust、clang、Node。确认版本及开发环境，交互用户可用性和测试账户权限单独核验。 / Verify tools and authorized interactive/test accounts independently. |
| `Debian-test` | Debian 13 x86_64，4 vCPU、约 11 GiB RAM、home 所在盘空闲约 62 GiB；`/tmp` 为 5.9 GiB tmpfs。 / Debian 13 x86_64 with a 5.9 GiB tmpfs at `/tmp`. | D-Bus runner 可用。预检未找到 Rust、NSH、Xvfb、GTK/WebKitGTK 开发包和 AT-SPI Python 模块。 / D-Bus runner detected; provision the missing toolchain and GUI dependencies. |

两台 PVE 的架构比此前 Lima Ubuntu ARM64 和 Parallels Windows ARM64 更贴近正式 x86_64 发行矩阵。Linux 的发行版、库版本、虚拟显示会话与 IBus 环境需记录。Windows 的 SSH 与已登录桌面需分别验收。构建性能将在首次同提交构建时测量。 / The PVE guests align more closely with the x86_64 release targets. Record distro, library and display/IME differences on Linux, and check Windows SSH and the interactive desktop separately. Measure build performance on the first same-revision build.
