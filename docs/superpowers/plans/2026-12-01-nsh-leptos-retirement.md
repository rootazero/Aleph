# 完整退役 Leptos Panel 的实施计划 / Full Leptos Panel retirement plan

> **下次会话 / Next session:** 从本地 `main` 使用 [启动 prompt](../prompts/2026-12-01-nsh-leptos-retirement-prompt.md)，加载 `superpowers:executing-plans` 与 `superpowers:verification-before-completion`，按下列勾选项逐步执行。 / Restart from local `main` with the handoff prompt and run the gates in order.

**目标 / Goal.** 所有 Aleph 自有 Panel 路径由共享 NSH 呈现接管。删除 Leptos Panel 的活动源码、依赖、构建及嵌入资源，保留可核验、可恢复的退役代码归档。正式 NSH Web 目标仍交付 `nsh.wasm`。 / Serve all first-party Panel surfaces through NSH, remove the active Leptos Panel sources, dependencies, build and embedded assets, and preserve a verified archival copy. The NSH Web engine still ships its own Wasm.

**起点 / Starting point.** S6 `3cf03069e` 已通过桌面、Web 默认切换及三平台开发签名回退。旧资产仍承载 Windows Local、明文回环、Terminal、Viewer、社区 DOM、Canvas 编辑及入口台账中的其他能力。切换默认值不能替代功能迁移。先接通实际消费者，再完成归档和删除。 / S6 changed both defaults and verified signed rollback. The legacy asset still serves the consumers below. Prove each replacement before archiving and deleting its previous implementation. [S6 验收 / S6 acceptance](../runs/2026-12-01-nsh-s6-final-package-receipt.md) · [总纲 / Assessment](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md)

**设计取舍 / Design choices.** `interfaces/panel` 继续是共享的 NSH 业务 UI，`shared/ui_logic` 承担需要跨宿主复用的 Rust 呈现规则。复杂模块逐项复用 Core 已有 RPC、权威状态和生命周期。Windows 可继续使用 WebView2 承载 NSH Web；变更为原生 Local 取决于安全传输是否已独立验收。社区 DOM 在 NSH 内通过受控宿主适配，沿用 Core 发现和撤回，需额外验证沙箱、焦点及释放。整个迁移完成后仍支持使用上一版签名整包与停机数据快照回退。 / Keep a single first-party NSH source and Core authority. A WebView2 host may render NSH for Windows Local. A guarded DOM host preserves supported community modules and adds lifecycle and focus checks. Rollback uses the preceding full package and a stopped data snapshot.

## 1. 固定基线并清点消费者 / Pin the baseline and inventory consumers

- [ ] 记录 `git rev-parse HEAD`、`git status --porcelain`、S6 祖先和 `git ls-tree HEAD plugins skills`。从该提交开实施分支，使用隔离构建和临时 profile。保留并验签上一版三平台整包，同时重跑受影响的 Gateway 子集作为对照。S6 最近一次较宽子集为 5137 通过、4 失败、8 忽略，记录 Capability 事件、BTW 和两个斜杠命令守卫；逐项对照当前 `main`，以实测区分基线失败与本轮回归。 / Pin source and gitlinks, branch from the current `main`, and verify the rollback archives. Rebaseline the affected Gateway tests against the recorded S6 failures.
- [ ] 以[入口台账](2026-11-28-nsh-panel-production-entry-ledger.md)为底稿，将路由、资源、桌面窗口、模块发现、旧链接、IPC/WS 客户端逐项映射到实际入口代码、现有 Core 受众、替代 NSH 页面和验收用例。对 Windows Local、明文回环、旧设备与票据、移动端及默认宽屏留运行报告。每行需有当前挂载点及真实效果，空状态也记录事实源。 / Map every route, renderer, asset, desktop entry and wire consumer to its current mount, Core audience, replacement and live test. Capture old behavior before moving each consumer.
- [ ] 用 `rg` 和工作区依赖图清查 `interfaces/webchat` 及三个 Terminal tab crate，`build.rs`、`Cargo.toml`、`Cargo.lock`、`justfile`、两个 CI/release workflow、`scripts/check_panel_dist.mjs`、`scripts/precompress_dist.mjs`、`scripts/check_webview_baseline.mjs` 和 Gateway `ControlPlane` 资源与回退。区分旧呈现、可复用能力、仍有依赖的 SDK 和时点文档。用 `cargo metadata --locked --format-version 1` 与 `git ls-files` 记录基线。 / Inventory legacy-only inputs, mixed files with reusable logic, public contracts and historical references. Archive classification follows actual usage.

## 2. 关闭桌面与 Gateway 入口缺口 / Close desktop and Gateway entry gaps

- [ ] 依据 `desktop/nsh-shell/src/{app.rs,panel_surface.rs,local_service.rs}`、`src/gateway/server/{mod.rs,connection/web_v1.rs}`，在隔离构建使 Windows Local 和普通明文 loopback 的 Aleph 界面进入 NSH。优先复用既有宿主、配对与权限；Windows WebView2 可承载 NSH。若需增加本地浏览器准入，单独验证实际监听对端、Host/Origin、代理头和本机信任边界，保留 literal loopback 免 token。带用户凭据的请求不得因地址外观而取得放宽。 / Make Windows Local and ordinary plaintext loopback render NSH through an explicitly verified local contract. Preserve the native-pipe guard unless its separate security and lifecycle gate passes.
- [ ] 迁移 `/?panel=legacy`、两项 S6 回退配置、查询票据/设备接续、路径/查询/fragment、刷新与历史。配置显式 `false` 的旧安装需有清晰兼容行为与迁移文本；被替代入口用精确 NSH 路由承接。仅在 URL 矩阵锁定后移除旧 fallback。 / Resolve legacy-entry aliases and old config intentionally. Keep native HTTPS and trusted proxy behavior, session scope, unsafe query redaction, and reload/history semantics.
- [ ] 实装测试 Windows Local NSH、macOS/Linux Local、三端 Remote、窗口隐藏重开、保存目标、断线重连和进程拥有者生命周期。使用旧归档作对照，对原生输入法、配对、Chat 原始 SQLite 值和 Save As 校验实际效果。 / Verify the actual installed entry and process ownership on all three desktop platforms. Include IME, real Chat, pairing and byte-exact saving.

## 3. 逐个接管 Leptos 页面 / Replace each remaining Leptos consumer

| 切片 / Slice | 活动落点与验收 / Code and acceptance |
| --- | --- |
| Terminal | 复用 `interfaces/panel` 与既有 `pty.*`/事件、真实 Terminal provider 和清理机制。`/terminal` 的 NSH 实测覆盖所有者与成员拒绝、交互、IME、滚动历史、备用屏幕、调整尺寸、重连/再附着、撤权及退出。以 `qa/terminal/panel_live.py` 和原台账为对照。 / Use the real provider and authorization, and compare the new NSH view against the existing PTY fixture. |
| Viewer | 迁移 `/viewer/browser` 的渲染与焦点，复用 `src/gateway/server/browser_viewer_route.rs`、grant 和既有二进制/流式传输。覆盖真实帧、目标关闭、撤权、跨主体拒绝、重载及代理 TLS。 / Move the view and focus behavior to NSH while preserving the scoped viewer transport. |
| 社区 DOM 与设置扩展 / Community DOM and extension settings | 复用当前 Core 发现快照、能力许可、安装与升级。为仍受支持的 DOM ABI 提供有边界的 NSH 宿主适配，保持来源隔离、入口、焦点和资源回收。实测 `/panel/...`、`/extensions` 和 `/settings/plugins` 的直接导航、资产、停用/卸载后仅一次卸载并停止轮询、更新恢复及 member 权限。 / Preserve supported extension behavior through a bounded NSH host adapter and test mount, update and unmount on real assets. |
| Chat、Canvas、语音与手机 More / Chat, Canvas, voice and phone More | 用现有 `CanvasLibrary`、`ConversationFiles`、Chat 与 Voice 为起点，补齐图形编辑、资产、会话搜索/团队筛选和管理、旧 Chat 呈现、语音与系统提醒未读/已读/关闭。以旧页的真实行为和受众为准。无生产来源的提醒行记录源级结论并保留真实空态，勿引入虚假生产事件。 / Match the still-used actions and platform behavior, including revision conflicts, body and unread state, cancel/retry semantics and protected downloads. |
| Dashboard、设置、项目与其他原路径 / Dashboard, settings, projects and other URLs | 从台账核对 `/dashboard/overview`、表外子页、Agents/Teams/Projects 及业务设置。打开原路径和书签，验证每个视图的 Core 请求、实际读写、拒绝和作用域，再复验刷新、历史、无凭据串 URL、无多余轮询。 / Close every remaining route from the inventory with real Core effects and scope checks. |

- [ ] 每个切片先锁定旧入口和授权，再提交共享 NSH 替代。复用无 UI 的 Core 和共享代码，避免转抄业务规则。真实宽屏和手机双 TLS、桌面涉及的平台、权限拒绝及 teardown 均有证据后，才将该行标记为迁出。 / Land reversible slices with role-sensitive effects and teardown evidence. Keep the inventory current as new consumers are found.
- [ ] 在准备删除前，用真实 Chromium 对全台账重跑无旧资产矩阵。除显式校验旧资产已停止提供的探测外，运行期间零 `aleph_panel_bg.wasm` 与旧 loader 请求。保留同源 `/v1/session`、`/v1/ws`、仍在用的旧 `/ws` wire 客户端及 NSH Wasm 的实际验证。 / Check the entire inventory with real Chromium and zero Leptos asset loads while preserving live wire clients.

## 4. 先生成、验收、提交退役资产 / Create and verify the archive before deleting source

- [ ] 沿用仓库 `archive/removed-terminal-agent-moa/` 与 `archive/removed-model-routing-moa/` 的布局，新建 `archive/removed-leptos-panel/`。交付追踪的确定性 `tar.gz`、`MANIFEST.json`、`SHA256SUMS` 和双语 `README.md`。用 `git ls-tree` / `git ls-files` 确定输入范围，读取 Git 对象中的原始内容，以仓库相对路径、稳定顺序和规范化元数据写入。对不同切片提前删除的项，在各切片删除前快照并核验，最终清单保留其删除前 commit。对于混合文件记录被删代码对应的 preimage 及替代落点。 / Use the repo archive convention. Record tracked content at each pre-removal commit with reproducible metadata and original paths.
- [ ] 清单逐文件包含来源 commit/tree、路径、Git 模式、大小、SHA-256 和删除切片。包含整个退役源码目录、删除的构建/测试/配置与文档中的相关源码，记录移出的可复用入口。Leptos 已发布二进制或追踪的 dist 单独列为完整回退资产及其 SHA；归档历史源码时排除 `target/`、运行日志、开发私钥、个人配置、令牌和数据库。精确的文件范围按清单落地。 / The manifest covers deleted code, directories and build hooks. Keep rollback release artifacts in their existing verified channel. Use only selected Git objects as archive inputs.
- [ ] 在干净环境重复生成一次并比较 SHA-256。运行 `shasum -a 256 -c SHA256SUMS` 或 `sha256sum -c SHA256SUMS`，将归档解到临时目录，与清单和 Git 来源逐文件比对。验证失效、重复或逃逸路径被拒，核对 `git diff --name-status` 的删除/移出与清单一一对应。先提交归档，再提交最终源码删除。 / Reproduce, verify and round-trip extract the archive. Compare every removed source path to the manifest before committing the deletion.

## 5. 删除活动 Leptos 链路 / Remove the active Leptos chain

- [ ] 移除 `interfaces/webchat` 及确认仅由它使用的 workspace crate、Trunk 配置、Leptos 依赖、lockfile 条目、嵌入器与旧 HTTP 资源回退。调整 `build.rs`、`justfile`、CI/release、NSH 包构建和 QA。移动需保留的 Core/共享逻辑和仍有用例的探针至现行路径。 `/terminal`、`/viewer/browser` 和已迁移原路由保留其 NSH 行为。 / Remove legacy-only sources, crates, scripts and routes from active builds. Keep reusable code, supported URLs and independent transport paths.
- [ ] 用干净的构建路径运行 `cargo metadata --locked --format-version 1`、受影响的 Core 测试、`just panel-tsx-test`、`just panel-tsx-web` 和 `git diff --check`。清查活动依赖树、编译输入与安装包内容，确认 Leptos、Trunk 及 `aleph_panel_bg.wasm` 已离开本产品链，`nsh.wasm` 仍可加载。验证旧资源请求明确失败，不被通配路由伪装为 `200 index.html`。 / Verify dependency and package removal with clean builds and actual HTTP results. Historical records and the archive remain accessible for recovery.
- [ ] 同步 `AGENTS.md` 与 `CLAUDE.md`，更新 `docs/reference/{DESKTOP_SHELL,ARCHITECTURE,PRODUCT_TOPOLOGY,RELEASE}.md`、生产台账和拆包验收，记录旧回退路径与最终配置语义。 / Update current architecture, entry and release references together.

## 6. 最终实装、回退并合入 / Verify installed releases, rollback and merge

- [ ] 用同一个最终源码 commit 和固定 gitlink 产出 macOS arm64、Ubuntu 24.04 amd64、Windows x64 MSVC 整包。对三端复验真正的桌面启用、Local/Remote、原始输入法、Chat、保存、关闭与进程清理。Debian-test/Windows-test 的具体执行经验见启动 prompt。 / Build one exact revision for all three platforms and test the installed packages with the authorized PVE sessions and local macOS.
- [ ] 从最终整包的内嵌 NSH Web 产物重跑 Chromium 390/1100 px × 直连/可信代理 TLS、明文回环及伪造转发头反例。复验 Terminal、Viewer、DOM、Canvas、移动端和旧设备接续。记录命令、真实渲染、Core 效果、退出码和报告 SHA-256。 / Rerun all browser and consumer gates on the shipped assets, including access denials and the private loopback case.
- [ ] 在三平台使用同一份隔离开发签名清单执行真实更新及整包目录恢复，复验既有配对、SQLite 对话和停机快照。记录导入前后版本与 SHA-256。Windows 对真实 ZIP 做完整验证，生成 Setup 时单独实装。 / Stage and restore complete signed directories. Verify working state through actual Core boots before and after rollback.
- [ ] 提交双语最终回执，列出运行证据、遗留范围和归档校验，复核每个验收项。将验证完的实施分支合到本地 `main`，核对祖先、工作树、整包对应的源码与 gitlink；停在本地，等待后续明确发布授权。 / Check the final evidence and archived content, then merge the verified implementation locally and record the exact resulting commit.
