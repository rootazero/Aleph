# NSH Panel S5 Continuation Implementation Plan / S5 接续实施计划

> **For agentic workers:** Use `superpowers:executing-plans` and `superpowers:verification-before-completion`. Track the checkboxes on `main`. / 在 `main` 按任务实施并逐项验收。

**目标 / Goal** — 完成 S5 已登记的生产能力对齐，首批交付可从浏览器书签进入的 Gateway 日志页。S6 在平台、发行和消费者门槛全过后执行。 / Finish the remaining S5 parity work, starting with a bookmarkable Gateway Logs page. Begin S6 once the platform, distribution and consumer gates pass.

**架构 / Architecture** — `interfaces/panel` 持有共享呈现和导航，Web 宿主只读取浏览器地址，Gateway 继续持有 Scope、Capability、授权和业务数据。候选入口用来逐项取证，正式 URL 和回退在 S6 一起切换。 / The shared Panel owns presentation and navigation. The Web host reads browser location and Core owns scope, capabilities, authorization and data. Candidate routes supply evidence before the production URL and rollback change in S6.

**技术栈 / Tech stack** — NSH 0.7.2、TSX、Rust Core、Web v1、Unix IPC 和 Windows Named Pipe。浏览器运行 NSH 的 `nsh.wasm`。 / NSH 0.7.2, TSX, Rust Core, Web v1, Unix IPC and Windows Named Pipe. Browser NSH uses `nsh.wasm`.

**设计与台账 / Spec and ledger** — [完整迁移设计 / Approved design](../specs/2026-11-28-nsh-panel-full-migration-design.md) · [S0–S6 路线图 / Roadmap](2026-11-22-nsh-panel-migration-roadmap.md) · [生产入口台账 / Production entry ledger](2026-11-28-nsh-panel-production-entry-ledger.md) · [新会话提示词 / Resume prompt](2026-11-29-nsh-panel-resume-prompt.md)

## 已交付基线 / Delivered baseline

- `3d4d80fde` 是本次代码交接锚点。NSH 0.7.2 的锁定、窗口生命周期和三平台 AppView 回补已进入迁移分支。原生 Local 已接 macOS/Linux，原生 Remote 已在 Linux 验证 WSS、凭据持久化及切换。Windows 已做编译和 Session 0 验证。/ The code checkpoint pins NSH 0.7.2 and carries three AppView backports. Unix native Local and Linux native Remote have runtime evidence. Windows has build and Session 0 evidence. [0.7.2 receipt](../runs/2026-11-28-nsh-072-upgrade-receipt.md) · [Managed Local](../runs/2026-11-28-nsh-managed-local-receipt.md) · [Native Remote](../runs/2026-11-28-nsh-native-remote-receipt.md)
- Web v1 已验 Chromium 的 Gateway 直连 TLS 和受信代理 TLS 终止。S4 已验运行标记、任务状态和超出保留窗口后的重新取快照。Chat 文本继续由已授权的 `chat.history` 提供。/ Browser TLS and trusted proxy TLS termination are verified. S4 recovers run markers and task state, with fresh snapshots after retention loss. Chat transcript reads remain on authorized `chat.history`. [Web TLS receipt](../runs/2026-11-28-nsh-web-proxy-receipt.md) · [S4 receipt](../runs/2026-11-28-nsh-s4-observation-recovery-receipt.md)
- S5 已有 Chat、Dashboard、Agents、Projects、Teams、Memory 和部分 Settings 的共享实现。最后两项是会话文件列表和文本预览 `d2cd1bb6c`，以及切换活动 Embedding Provider `3d4d80fde`。两项都在 390 px Chromium 的直连和代理入口验证过。生产桌面和浏览器仍走现有 Leptos 入口。/ Shared modules and partial Settings are implemented. Latest browser evidence covers Conversation Files and selecting the active embedding provider at 390 px through both HTTPS paths. Production still serves Leptos. [Current desktop contract](../../reference/DESKTOP_SHELL.md) · [Browser QA](../../../qa/nsh_s2_shell/README.md)

## 约束与验证重点 / Constraints and review focus

- 路由只是导航意图。确认连接身份、Capability 和目标准入后才能读取，身份切换或撤销时清理旧模块与旧结果。管理员日志始终由现有 `daemon.logs` 的 Core 权限判断。/ Treat a route as navigation intent. Wait for a confirmed identity and capability; clear stale module state on revocation or identity change and keep the existing Core logs authorization.
- 同一业务面使用同一共享 TSX 渲染。改动 Core 时复用现有 Gateway dispatcher、作用域和数据源。部署、配置和执行结果以 Core 读回和真实效果为证。/ Reuse the shared presenter, dispatcher, scope and backing store. Verify writes by authoritative readback and the actual effect.
- 构建缓存和历史 `/tmp` QA 产物已清理。重建后记录当前提交、产物摘要、验证平台和复现命令。Rust workspace 锁中的 `wasm-bindgen` 当前是 `0.2.129`，打 Web 包需要匹配的 CLI。/ Rebuild cleaned artifacts and record provenance. Match the `wasm-bindgen` CLI to the lock.
- Linux 使用 Homebrew Lima 和 `LIMA_HOME=/Volumes/TBU/Lima` 下的 `qa-min`。Windows 只允许 `/Volumes/TBU/Parallels/Windows test.pvm`。原 `Windows 11.pvm` 是个人虚拟机，禁止启动、进入、测试、传输和修改。异账户测试只使用已获授权的测试账户。/ Use Lima `qa-min` and the dedicated `Windows test.pvm`. The personal VM is off limits. Cross-account testing requires an authorized account in the dedicated environment.

## 1. 先交付 Dashboard 日志深链接 / Deliver the first Dashboard deep link

**位置 / Files** — `interfaces/panel/nsh.json`, `interfaces/panel/web/host.js`, `interfaces/panel/web/host.test.mjs`, `interfaces/panel/shell/Shell.tsx`, `interfaces/panel/modules/Overview.tsx`, `interfaces/panel/App.test.tsx`, `qa/nsh_s2_shell/{run.py,web-panel.cjs,README.md}`.

- [x] 写 Web host 和共享 Shell 回归。候选书签定为 `/v1/panel/#/dashboard/logs`。校验空片段、未知片段、附带参数和编码变体保持原入口。浏览器路由在配对前不得触发 `daemon.logs`。连接后缺少 Overview Capability 时维持有效布局。旧身份的挂起请求在连接更换后不得影响当前页。/ Pin the exact candidate bookmark, safe fallback, post-pairing mount, absent capability and late response cases. Run `node --test interfaces/panel/web/host.test.mjs` and the new focused `nsh test` case first.
- [x] 由 Web host 暴露唯读初始路由 `aleph.initialRoute`，返回 `{ section: "logs" }` 或 `null`。Shell 通过现有 `ShellAccess.navigate` 传递一次受限用户意图，复用正常选择 Overview 的布局规则。`Overview` 消费已校验的 intent 并打开现有 `GatewayLogs`，离开后普通 Overview 导航仍进首页。原生调用走无路由的正常入口。首批只处理初次加载与刷新。片段只在浏览器处理，正式 `/dashboard/logs` 及浏览器历史同步留给后续 URL 任务。/ Read initial location in the Web adapter, consume its typed intent through shared navigation and reuse `GatewayLogs`. This first slice covers cold load and reload. The production path and browser history are later work.
- [x] `just panel-tsx-test`，再用 `just panel-tsx-web` 和 `cargo build --locked --release --bin aleph-server` 构建同一源码。扩展现有 `--gateway-logs` 夹具，在全新 390 px 页面从书签配对，验证已授权日志请求、刷新、未知片段及拒绝后无旧日志。对 Gateway 直连 TLS 和 `--reverse-proxy` 各跑一次。用隔离日志数据，核对实际 `daemon.logs` 结果和页面。/ Exercise the deep link against packaged Chromium over both TLS routes and verify the actual log result and authorization behavior. [Runner commands](../../../qa/nsh_s2_shell/README.md)
- [x] 更新生产台账及 QA 回执，单独提交。/ Update the ledger and receipt and commit this slice. [双路径 QA 回执 / Dual-transport QA receipt](../runs/2026-11-29-nsh-gateway-logs-bookmark-receipt.md)

## 2. 并行解除平台验收阻塞 / Resolve platform evidence gaps

**位置 / Files** — `desktop/nsh-shell/src/{cli.rs,app.rs,panel_surface/windows.rs}`, `shared/client/src/local_ipc.rs`, `src/gateway/server/connection/local_ipc.rs`, `qa/nsh_desktop_ipc_windows.py`, `qa/nsh_s3_chat/{run.py,run_linux.py,run_remote_linux.py}`.

- [x] Homebrew Lima 重建后从实际 GTK 窗口复验 Managed Local 和 TLS Remote。macOS 使用独立配置完成原生 Remote 配对、Chat 和重启回接，补上当前仅到配对界面的证据缺口。/ Reprove GTK Local and Remote on fresh builds. Complete macOS native Remote pairing, chat and reconnect.
  - [x] Lima `qa-min` 的真实 GTK Local 与 Remote 已完成 Chat、Remote/Local 切换和重启回接；Remote 使用原 Tauri token 流程，Core 仅保存哈希后的 device token。/ Real GTK Local and Remote passed in Lima with the original Tauri token flow and hashed Core tokens.
  - [x] macOS 原生 Remote 已用当前 Tauri TokenWall 完成 Ticket/Shared Token 配对、Chat、两种重启回接及 loopback 免 token；Core SQLite 仍只保存哈希 token。/ macOS native Remote passed ticket/shared TokenWall, Chat, both reconnects and credential-free loopback with hashed Core SQLite tokens.
- [x] 专用 Windows 11 ARM64 副本原生构建 release Core 和 NSH 宿主，并通过 `qa/nsh_desktop_ipc_windows.py baseline`。两端均拒绝生产 Desktop IPC，且没有建立生产管道、profile 或锁。/ Dedicated Windows ARM64 release builds passed the guarded baseline on both sides without a production pipe, profile or lock. [回执 / Receipt](../runs/2026-11-29-nsh-windows-arm64-guarded-baseline-receipt.md)
- [ ] 在同一专用 Windows 副本以标准账户验证可见原生 Remote 窗口、配对、Chat/IME、保存目标、重启回连和关闭生命周期。Session 0 结果仅用于守卫基线。/ Verify the visible native Remote window and full lifecycle with a standard account. Session 0 counts toward the guarded baseline.
- [ ] 复用已有诊断方案，在授权条件满足后跑真实 Windows Local 正向往返、异账户拒绝、并发及进程退出，核对不产生越权发布或残留句柄。未取得获授权的第二账户时记录阻塞，继续 S5 其他切片，保持 Windows Local 生产守卫。/ Reuse the Named Pipe diagnostic and require same-owner success, cross-account rejection, contention and cleanup. Keep the production guard while evidence is pending. [Prior Named Pipe proof and limits](../runs/2026-11-23-nsh-panel-s1b-windows-named-pipe-verification.md)

## 3. 按生产入口完成 S5 / Close S5 route by route

- [ ] **路由与手机 / Routes and phone** — 由首个深链接扩展到宽屏 Dashboard 子路由及历史导航、`/dashboard/memory` 重定向、项目和子代理深链接、Phone More、Alerts 和未读。证明直达、刷新、前进后退、390 px 和原生键盘/IME。/ Verify deep links, redirects, history, phone navigation and unread state.
  - [x] Dashboard overview/runtimes/cron/subagents/logs/usage 候选 hash 已在 390 px 直连 TLS 与受信反代验证冷启动、刷新和前进后退；空 hash 恢复已保存布局，未知非空 hash 回退 Overview。/ Exact Dashboard hashes passed both browser transports, including history, ordinary layout restore and safe unknown-route fallback. [回执 / Receipt](../runs/2026-11-29-nsh-tauri-tokenwall-dashboard-routes-receipt.md)
  - [x] `/dashboard/memory` 规范化到 `#/memory?view=table`，`#/memory` 与 `#/projects` 复用共享模块；直连 TLS 与受信反代均验证真实 Vault、图谱和项目房间。/ Legacy Memory redirects canonically, Memory/Projects deep links reuse shared modules, and both TLS paths passed real UI verification.
  - [x] Phone More 候选入口在 390 px 双 TLS 路径中打开两个共享模块、切换后收起、宽屏隐藏。/ Both 390 px TLS paths passed the candidate More entry, module selection, dismissal and wide-screen hiding.
  - [x] 候选 `#/more` 直达、刷新、前进和后退在 390 px 双 TLS 路径通过。/ The candidate More fragment passed cold entry, reload and browser history over both TLS paths at 390 px.
  - [x] 候选 `#/more/alerts` 的执行审批在 390 px 双 TLS 路径通过，核对了历史导航、真实 Core 回执、文件效果和待审批数量由 1 回到 0。/ The candidate Alerts execution approval passed both 390 px TLS paths with browser history, the Core reply, the expected file effect, and a pending count that returned from one to zero. [回执 / Receipt](../runs/2026-11-29-nsh-s5-phone-alerts-receipt.md)
  - [x] 现有 Leptos `/more` 与 `/more/alerts` 在真实 Core 与 390 px Chromium 上通过文档加载、刷新和历史导航复验。/ The retained Leptos routes passed document loads, reload and history on the real Core and 390 px Chromium. [回执 / Receipt](../runs/2026-11-29-nsh-s5-phone-alerts-receipt.md#现有生产入口复验--retained-production-routes)
  - [ ] 切换后 `/more` 与 `/more/alerts` URL 兼容、系统告警、Telecom 审批、未读及原生键盘/IME。/ Post-cutover URL compatibility, system alerts, Telecom approvals, unread state and native keyboard/IME remain.
- [ ] **交互与管理 / Interaction and management** — 台账列出的 Chat 文件下载和更丰富的预览、画布及工作区、审批入口、Teams 与任务写操作、Dashboard 剩余功能、Memory 来源和 Settings 子路由，按实际旧入口逐项提交。`heartbeat.*` 的全局数据、`teams.usage` 的共享 Agent 聚合和运行时安装输出需先解决或确认受众。/ Port the remaining interactive and administration workflows in bounded slices, and establish the audience for global heartbeat, shared-agent usage and runtime installation output before exposing it.
  - [x] 候选 `#/dashboard/tasks` 恢复旧 Tasks 默认的定时任务入口，双 TLS 验证直达、刷新和运行历史。Heartbeat 子页待确认 Core 受众，Trace 仍回退 Overview。/ The Tasks bookmark opens the original default Scheduled Jobs view and passed both TLS paths. Heartbeat audience and Trace remain open. [回执 / Receipt](../runs/2026-11-29-nsh-s5-tasks-bookmark-receipt.md)
  - [x] 任务详情的投递状态和失败告警阈值、冷却及目标类型通过双 TLS 读回验证。/ Both TLS paths verified delivery status and the failure alert summary from the Core. [回执 / Receipt](../runs/2026-11-29-nsh-s5-tasks-bookmark-receipt.md#投递与告警详情--delivery-and-failure-alert-details)
  - [x] 候选 Settings 首页及八个共享子页书签已接线。Appearance 和 Behavior 在 390 px 双 TLS 路径验证历史和刷新，并核对回复模式 Core 写入、读回及 TOML。/ Candidate Settings bookmarks are wired for the landing page and eight supported child routes. Both TLS paths verified history, reload and the live Behavior update. [回执 / Receipt](../runs/2026-11-29-nsh-s5-settings-bookmarks-receipt.md)
  - [x] Teams 任务评论在 390 px 双 TLS 路径通过 Core 提交、刷新读回与 SQLite 核对。/ Teams task comments passed submission, refresh and SQLite verification over both TLS paths. [回执 / Receipt](../runs/2026-11-29-nsh-s5-team-comments-receipt.md)
  - [x] 项目聊天创建了一条真实目标及一条循环，390 px 双 TLS 路径验证看板读回，并在切换项目后清空旧数据。/ Both 390 px TLS paths verified the project board with a real goal and loop created via project Chat and cleared on switching rooms. [回执 / Receipt](../runs/2026-11-29-nsh-s5-project-board-receipt.md)
  - [x] 笔记与原始记录详情在 390 px 双 TLS 路径按需读取精确分区的 `memory.trace`。个人与组织同路径笔记显示各自来源，原始记录显示引用与证据摘要，切换时清除旧内容。/ Both TLS paths verified on-demand note and raw-record provenance against exact partitions, including citing notes and cleanup on selection changes. [回执 / Receipt](../runs/2026-11-29-nsh-s5-note-sources-receipt.md)
- [x] Memory 写入决定按需显示 Core 返回的当前分区记录，390 px 双 TLS 路径核对接受、拒绝和外部分区隔离。/ Both 390 px TLS paths verified the on-demand write ledger and partition isolation. [回执 / Receipt](../runs/2026-11-29-nsh-s5-note-sources-receipt.md#memory-写入决定--memory-write-decisions)
- [x] Curated Memory 条目及 Core 预算在 390 px 双 TLS 路径验证，包含中文字符计数与分区隔离。/ Both 390 px TLS paths verified curated entries, the Core character budget and caller partition isolation. [回执 / Receipt](../runs/2026-11-29-nsh-s5-note-sources-receipt.md#curated-memory-条目和预算--curated-memory-entries-and-budget)
- [x] Curated Memory 编辑与确认删除通过 390 px 双 TLS 验收，核对了超预算拒绝、真实文件字节和外部分区隔离。/ Both 390 px TLS paths verified curated editing, confirmed removal, budget rejection and persisted bytes. [回执 / Receipt](../runs/2026-11-29-nsh-s5-note-sources-receipt.md#curated-memory-编辑和删除--curated-memory-editing-and-removal)
- [x] 会话文件的格式化 Markdown 和普通文本预览通过 390 px 双 TLS 验收，核对了按会话读取及归档字节。/ Conversation Markdown and literal text previews passed both 390 px TLS paths, including the scoped Core read and archived bytes. [回执 / Receipt](../runs/2026-11-29-nsh-s5-conversation-markdown-receipt.md)
- [ ] **独立消费者 / Standalone consumers** — 盘点 Terminal、Standalone Browser Viewer 和已发布 DOM 扩展；逐项验证旧入口、授权、输入与输出、卸载/撤销，注明需要保留的受控兼容表面。/ Prove each Terminal, Browser Viewer and DOM extension consumer, including access and teardown. [Terminal contract](../../reference/TERMINAL_RUNTIME.md) · [Browser Viewer contract](../../reference/BROWSER_LIVE_VIEWER.md)
  - Linux Chromium 验证当前 `/terminal` 的粘贴、输出、缩放、重附接和关闭，独立验证 Core 历史授权。浏览器 IME、未发送输入和 History 界面仍待验收。/ Linux evidence covers the retained terminal lifecycle and Core history authorization. Browser IME, buffered input and the History UI remain open. [回执 / Receipt](../runs/2026-11-29-nsh-s5-retained-terminal-receipt.md)
  - macOS Chromium 验证独立 `/viewer/browser` 的同源画面、只读边界、撤销和目标关闭。社区测试发布件通过 5 项 DOM ABI 检查和真实 Gateway 的隔离、挂载、撤回、替换及撤销检查。面向用户的第三方扩展管理与安装、卸载仍待验收。/ Standalone Viewer lifecycle, the artifact ABI and live Gateway publication checks passed. User-facing third-party management, installation and removal remain open. [回执 / Receipt](../runs/2026-11-29-nsh-s5-viewer-dom-receipt.md)
- [ ] 每个切片先列旧路由和渲染点、Core 方法及权限、目标组件和真实验收，再更新 [生产入口台账](2026-11-28-nsh-panel-production-entry-ledger.md)。已迁移的读写面补齐 native package 代表性验收，分别登记 Web、macOS、Linux 和 Windows。/ Track each old entry, policy, replacement, runtime effect and platform in the ledger.

## 4. S6 切换与退役 / Cut over and retire in S6

- [ ] S5 台账、Windows 两道门槛、三平台带签名发行验证、Web 直连和代理/手机、旧 URL 兼容、回退演练全部验收后，再调整默认入口。从真实安装包验证启动、升级、旧数据与回退。/ Switch defaults only after parity, both Windows gates, signed distribution, URL compatibility and rollback checks.
- [ ] 先保留可回退版本，再按消费者清单分开提交 Leptos/WASM 资源、构建和嵌入路径的移除。核对 NSH Web `nsh.wasm` 正常加载，DOM 兼容消费者获准且生命周期正确，任何仍被使用的宿主能力持续可达。/ Retire Leptos assets and build paths once consumer evidence supports removal. Verify NSH Web WASM and authorized DOM compatibility consumers.
