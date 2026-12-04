# 原生浏览工作区实施计划 / Native browser workspace implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans. Steps use checkbox syntax for tracking.

**目标 / Goal** — 在 NSH Chat 操作 Obscura 页面，在有明确渲染失败证据时，由 Chromium 接手故障标签页。 / Operate Obscura pages in NSH Chat and take over the affected tab with Chromium after a confirmed rendering failure.

**架构 / Architecture** — 复用 Desktop IPC、Browser Provider Capability 和 Provider 的 CDP 生命周期。Gateway 由已验证的 Desktop 调用者和工作区派生所有权。Provider 保管逻辑标签页及目标代际，Panel 呈现当前帧。 / Reuse Desktop IPC, Browser Provider Capability and CDP lifecycle. Gateway derives ownership from the verified Desktop caller and workspace. Provider owns logical tabs and target generations. Panel presents current frames.

**技术栈 / Tech stack** — Rust, Tokio, Serde, CDP, NSH TSX, Gateway Desktop IPC.

**设计 / Spec** — [原生浏览工作区与逐标签页内核回退](../specs/2026-12-04-native-browser-per-tab-fallback-design.md)

## 共同约束 / Global constraints

- Obscura 默认。Chromium 按工作区懒启动和复用。仅提交故障页的绑定替换。 / Default to Obscura, start Chromium lazily per workspace and replace one binding.
- Gateway 只接受经授权的 Desktop 调用者，Provider 沿用同一 SSRF、重定向和存储策略。两个引擎各保管自身状态。 / Authorize at Gateway and retain Provider navigation policy and separate storage.
- 自动恢复仅用于用户提交的顶层 HTTP(S) 地址，并要求正向的渲染失败证据。每代最多一次。输入、提交、下载和脚本均留在原动作。 / Auto-recover only positively confirmed rendering failures on user-submitted top-level HTTP(S) entries, at most once per generation. Inputs and other effects stay with their original action.
- macOS 真 NSH Shell 与 Desktop IPC 优先，Linux 随后，Windows 原生验收依赖 Native Local。 / Verify macOS native first, Linux next, Windows when Native Local is available.
- 仅在隔离 worktree 提交。以同硬件、同页面、同采样口径报告实测。 / Commit in the isolated worktree and report matched measurements.

## 审阅重点 / Review focus

| 情形 / Input | 预期 / Expected | 验证 / Test |
| --- | --- | --- |
| CDP 在分发后超时或断连 / CDP loses reply | `OutcomeUnknown`，零自动重试 / No automatic retry | A |
| 用户点击后得到首帧错误 / Failure after input | 保留最后可信画面，显式恢复 / Retain last trustworthy frame and require explicit recovery | D |
| 首帧准备期间关闭标签页 / Close during first frame | 候选目标被释放，旧 ID 不复活 / Dispose candidate without reviving the tab | D |
| 同账号切换工作区、旧代输入 / Workspace change or stale input | 服务端拒绝旧工作区、旧绑定访问 / Reject old workspace or binding at the server | B–D |
| 运行时停用或替换后帧晚到 / Late frame after replacement | Panel 清除失效帧和操作目标 / Clear stale image and input target | C–D |

### A. 保留 CDP 结果证据 / Preserve CDP result evidence

**位置 / Files** — `crates/aleph-slot-api/src/browser/error.rs`, `crates/aleph-browser-provider/src/browser/cdp_backend/mod.rs`, `crates/aleph-browser-provider/src/dispatch.rs`.

**接口 / Interfaces** — `map_cdp_err(Engine, &str, CdpError) -> BrowserError` preserves source category; `DispatchError::from(BrowserError)` emits the existing wire `DispatchDisposition`.

- [x] 固定超时、断连、传输、解码为 `OutcomeUnknown`，协议拒绝为 `Completed`，既有 CLI 前置拒绝为 `NotDispatched`。 / Pin all four lost-reply cases, explicit protocol refusal and existing CLI refusal in a dispatch-boundary regression.
- [x] 保留超时的 `EngineBusy` 类，增加共享 CDP 未知结果错误，保持用户诊断与 wire failure class。 / Keep the timeout class and preserve the other lost-reply cases with a canonical typed error.
- [x] `cargo test --locked -p aleph-browser-provider --lib dispatch` and `cargo test --locked -p aleph-browser-provider --lib cdp_backend` pass. Commit this correction separately.

### B. 连通 Provider 页与 Desktop 授权 / Wire Provider pages and Desktop authorization

**位置 / Files** — `crates/aleph-browser-provider-ipc/src/request.rs`, `crates/aleph-browser-provider/src/dispatch.rs`, `crates/aleph-browser-provider/src/browser/{manager.rs,cdp_backend/mod.rs}`, `src/gateway/server/connection/local_ipc.rs`, `src/gateway/browser_provider/mod.rs`, `shared/protocol/src/`.

**接口 / Interfaces** — One Desktop-only `browser.workspace` RPC with a tagged operation for `open`, `state`, `navigate`, `frame`, `input`, `close` and `recover`. The browser workspace request on the Provider wire carries a server-derived owner and typed operation. Mutations after `open` carry a `TabBinding { tab_id, generation }`. The frame reply carries the same binding and bounded JPEG. Reuse `ViewerInput` vocabulary at the Provider boundary and `BrowserProviderRuntime::execute` admission semantics.

- [ ] 固定调用者身份和工作区派生、第二个标签页独立关闭，以及 Provider 请求到达能力边界的证据。 / Exercise verified Desktop ingress, workspace isolation and independent tab closure through the mounted operation.
- [ ] 按拥有者、工作区和引擎派生私有 CDP profile，沿用 `BrowserManager::engine_handle_for`, `CdpBackend` 的导航政策和现有空闲回收。Provider 在一个记录内保管逻辑 ID 和当前目标。 / Use private engine-specific CDP profiles and existing lifecycle and navigation policy. Keep a single authoritative tab record.
- [ ] 在现有回复预算内提供首帧；重复帧调用保持有界，同一绑定只接受当前帧和输入。 / Send bounded frames using the existing response budget and validate input and frames against the current binding.
- [ ] 运行 Provider、Desktop IPC 和协议测试，分别断言有权、无权、过期绑定及资源回收。提交桌面链路。 / Run focused Provider, Desktop IPC and protocol assertions and commit.

### C. 接入 NSH Chat / Mount in NSH Chat

**位置 / Files** — `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/BrowserViewer.tsx`, `interfaces/panel/src/viewer.rs`, `desktop/nsh-shell/src/panel_host.rs`.

- [ ] 打开、选中、刷新、导航、关闭均走现有 `aleph.rpc`。复用 NSH `Image` 帧呈现和输入词汇。 / Route tab operations through the existing host RPC and reuse frame presentation and input vocabulary.
- [ ] 工作区切换、关闭和断线后，迟到回复无法写回旧画面，响应内核和当前绑定决定画面及操作目标。 / Drop late replies on workspace change, close or disconnect. Use the authoritative binding to present and interact.
- [ ] NSH 测试与类型检查通过。在 macOS 以真实桌面窗口打开受策略允许的 fixture 并观察输入效果。提交 UI 连线。 / Pass NSH tests and type checking and observe interaction on a policy-permitted fixture in the real macOS shell. Commit.

### D. 逐标签页交接 / Take over one tab

**位置 / Files** — Provider workspace and existing CDP frame and lifecycle primitives from B, shared wire operation, Chat workspace state from C.

- [ ] 回归断言同一逻辑标签页的 `generation + 1`、Chromium 首帧、第二页仍为 Obscura、旧帧和输入拒绝。 / Assert the successor generation, a Chromium frame and an unchanged second Obscura tab, plus stale rejection.
- [ ] 由明确的目标渲染操作结果与可重建入口共同决定是否自动接手。标记每代尝试，使用相同策略打开目标，取得有效首帧后按代提交。失败或已关闭时释放候选。 / Require positive render evidence and a reconstructable entry. Consume one attempt, prepare and validate, commit against the source generation and release failed candidates.
- [ ] 验证策略拒绝、缺少 Chromium、首帧错误、关闭竞态、停用和结果未知。显式恢复只提交用户新发起的导航。 / Exercise denial, missing Chromium, invalid frame, close race, disable and unknown outcome. Explicit recovery is a new user action.
- [ ] 运行真实双内核与两页交接场景，记录 frame 证据并提交。 / Run the real two-engine and two-tab takeover and commit.

### E. 验证、清理和参考文档 / Verify, clean up and update references

- [ ] 复核基线七处失败。Chromium argv 断言以平台分支为事实源。macOS managed Playwright 先验证不支持是否设计行为，再在有 containment 的路径覆盖成功行为。 / Reconcile the seven baseline failures with the production platform policy and pin the supported and denied platform paths.
- [ ] 用现有双引擎 QA 的隔离配置及固定版 Obscura。在同一边界报告首帧、暖导航、接手、帧延迟、进程与内存、生产行数及样本数、p50、p95。只有能在基线跑通的路径可比较。 / Use existing scratch QA and the pinned Obscura. Report matched metrics, quantiles and counts where a baseline entry point exists.
- [ ] 以生产调用点验证被替代代码可删，更新 `docs/reference/{FEATURE_LOCATOR,BROWSER_PROVIDER,BROWSER_LIVE_VIEWER,DESKTOP_SHELL}.md` 和 QA 文档，记录验证范围和遗留限制。 / Remove superseded code once callers migrate and reconcile the reference and QA docs with the verified path.
- [ ] 完成独立审阅、验证隔离分支状态、提交文档和证据。 / Complete independent review, verify the isolated branch and commit documentation and evidence.
