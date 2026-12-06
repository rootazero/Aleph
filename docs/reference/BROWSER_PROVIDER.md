# Browser Provider / 浏览器 Provider

Gateway 在 Capability 投影中登记 `aleph/resources` 下的 `browser.runtime`。查询能力、状态和配置只读 Supervisor 元数据与已保存设置。首次执行浏览器工具或浏览器 PDF 时，Supervisor 校验已安装的 Provider，合并并发启动请求，并在代际与配置握手成功后接纳调用。 / Gateway registers `browser.runtime` in the `aleph/resources` namespace. Capability, status, and config queries use supervisor metadata and persisted settings. The first execution validates the installed provider, coalesces concurrent starts, and admits requests after the generation and configuration handshake. [Capability source](../../src/capability/browser_source.rs) · [Supervisor](../../src/gateway/browser_provider/mod.rs)

| 边界 / Boundary | 落点 / Owner |
| --- | --- |
| 工具授权、工作区路径、结果处理 / Tool admission, workspace paths, result presentation | Gateway 的 Browser 工具、文件暂存与实时查看授权 / Gateway browser tools, staging, and viewer grants. [Tools](../../src/builtin_tools/browser_tools/) · [Staging](../../src/browser/provider_call.rs) |
| 标签页、浏览器引擎、录像、浏览器 PDF / Tabs, engines, recording, browser PDF | 独立 `aleph-browser-provider`。CDP、Playwright CLI 和 Chrome MCP 在该进程中执行。 / The standalone provider runs CDP, Playwright CLI, and Chrome MCP. [Execution](../../crates/aleph-browser-provider/src/dispatch.rs) |
| 屏幕帧和 Agent／人的控制 / Frames and agent/human control | Provider 按目标维护一份 `TargetControl`。Gateway 按资源、授权、连接、代际和文档 epoch 过滤帧与输入，并在有序控制通道上处理撤销。 / The provider owns target control. Gateway checks resources, grants, connections, generations, and document epochs and processes revocations on the ordered control channel. [Viewer](../../src/gateway/server/browser_provider_viewer.rs) · [Previews](../../src/browser/live/provider_previews.rs) |
| 伴侣程序 / Managed companions | Gateway 审批并通过工作区 sandbox 启动伴侣，持有 Provider 租约。Provider 持有预览标签页。 / Gateway admits and launches the companion through the workspace sandbox and retains a provider lease. The provider owns the preview tab. [Companion](../../src/builtin_tools/browser_tools/companion/) |

## 桌面浏览工作区 / Desktop browser workspace

原生 Local NSH 的 Chat 在共享右工作区打开 Browser。切换到其他工作区页签后会停止取帧，重新打开时从 Core 读取实际标签页状态。 / Native Local NSH opens Browser in the shared Chat workspace. Switching views stops frame requests. Reopening reads the current tab state from Core. [BrowserWorkspace](../../interfaces/panel/modules/chat/BrowserWorkspace.tsx)

原生 Local NSH 的 Chat → Browser 经同账户 Desktop IPC 调用 `browser.workspace`。Gateway 在 Agent 初始化前注册该方法，使用同一个 Browser Provider Capability 的租约，Provider 持有操作员的逻辑标签页、绑定代及 CDP 目标。操作员的 Obscura 与 Chromium profile 是独立的内部 profile。 / Chat → Browser on native Local NSH calls `browser.workspace` over same-account Desktop IPC. Gateway installs it before Agent initialization and leases the existing Browser Provider capability. The provider owns the operator’s logical tabs, binding generations, and CDP targets in separate internal profiles for each engine. [Gateway route](../../src/gateway/server/browser_workspace.rs) · [Wire contract](../../shared/protocol/src/browser_workspace.rs) · [Provider workspace](../../crates/aleph-browser-provider/src/workspace.rs)

Obscura 首开，Chromium 按需启动。仅当已记录的用户地址和文档代仍匹配，且 Obscura 明确拒绝 `Page.captureScreenshot`（CDP `-32601`），Provider 才自动尝试一次交接。首个 Chromium 画面就绪后提交绑定代并回收原目标，兄弟标签页继续使用原引擎。明确恢复会重新打开入口地址，两个引擎分别保存登录状态。 / Obscura opens first and Chromium starts on demand. One automatic handoff is eligible when the submitted entry URL and document epoch still match and Obscura explicitly rejects `Page.captureScreenshot` with CDP `-32601`. Commit follows the first Chromium frame, then the provider retires the old target. Sibling tabs keep their bindings. Explicit recovery reopens the entry URL with separate engine sign-in state. [Design and triggers](../superpowers/specs/2026-12-04-native-browser-per-tab-fallback-design.md) · [Native QA](../../qa/nsh_desktop_browser.py)

## 设计元素点选 / Design element selection

受管 Design Companion 的点选从原生 NSH Chat 经同账户 Desktop IPC 进入 Core。Core 按会话、所有者、资源版本和 `Safe` 决定发放 `CaptureElement`，Provider 复用已有目标及 CDP 生命周期，冻结视口并从已展示画面裁剪。 / Native NSH Chat requests selection through same-account Desktop IPC. Core issues `CaptureElement` for the approved conversation resource. The provider reuses the existing target and CDP lifecycle, freezes the viewport, and crops the displayed frame. [设计工作流 / Design workflow](DESIGN_WORKFLOW.md)

## 配置与停用 / Configuration and shutdown

```toml
[policies.browser]
enabled = true
# provider_revision = "<installed revision>"
```

`general.browser` 继续配置 profile、driver、engine 和网络策略。省略 `provider_revision` 时使用已验证的安装默认版本。启用允许下一次执行启动 Provider，停用会关闭接纳并回收该代。`browser_config.update` 与 `config.reload` 分别报告保存和活跃代应用的结果。闲置判定同时检查 Gateway 持有者与 Provider 报告的资源占用。 / `general.browser` owns profiles, drivers, engines, and network policy. An omitted revision uses the verified installation's default selector. Enabling allows the next execution to start the provider. Disabling closes admission and reclaims the generation. `browser_config.update` and `config.reload` report persistence and application to the active generation. Idle reclamation checks both Gateway holders and provider-reported demand. [Config handler](../../src/gateway/handlers/browser_config.rs) · [Config patcher](../../src/config/patcher.rs) · [Packaging](RELEASE.md)

### NSH Settings → Browser

Browser 页面打开时自动读取 `browser_config.get` 和 `runtimes.list`。单选和开关即时提交，文本和超时在确认或失焦时提交。`browser_config.update` 仅合并提交的字段，由 Core 验证并回执。两个窗口改变不同字段时，各自的未改字段不会覆盖对方的提交。缺少写入回执时，先重新读取，再用原字段值和幂等键重试。 / The Browser page loads `browser_config.get` and `runtimes.list` on entry. Radio buttons and switches save immediately. Text and timeouts save on submit or blur. Core validates and merges the fields sent to `browser_config.update`, then returns a receipt. Edits to different fields from two windows can coexist. If a write receipt is missing, refresh before retrying with the same field value and idempotency key.

直接调用 `browser_config.update` 时，可省略不修改的字段，用空列表清空域名列表。旧完整载荷中要求具体值的字段继续拒绝显式 `null`，无效请求整笔拒绝。 / Direct callers of `browser_config.update` can omit unchanged fields and clear domain lists with an empty array. Fields that required a concrete value in the original full payload still reject explicit `null`. Core rejects the entire invalid request.

运行时提示按当前 driver 显示缺项和当前平台不支持的项，**Manage runtimes** 打开共享 Runtimes 页面。页面底部的能力开关独立调用 `capabilities.settings.list/set`，其配置键为 `policies.browser.enabled`。Web 和桌面沿用 Core 的操作员授权，能力提交携带当前修订版本和幂等键。 / The runtime notice lists missing and unsupported dependencies for the selected driver, and **Manage runtimes** opens the shared Runtimes page. The separate capability toggle uses `capabilities.settings.list/set` for `policies.browser.enabled`. Web and desktop use Core's operator authorization. Capability writes carry the current revision and an idempotency key. [Panel](../../interfaces/panel/shell/GatewayBrowser.tsx) · [Capability Settings](CAPABILITY_SETTINGS.md) · [Protocol V1](../../src/gateway/server/connection/mod.rs) · [QA](../../qa/nsh_s2_shell/README.md)

macOS 上 Chrome DevTools MCP 需要显式提供已启动浏览器的 `--browser-url` 或 `--ws-endpoint`，并关闭 `--autoConnect`，以便 Provider 始终能确认自己管理的进程范围。 / On macOS, Chrome DevTools MCP requires `--browser-url` or `--ws-endpoint` for a browser already running, with `--autoConnect` off, so the provider can verify which processes it owns. [Chrome MCP attachment](../../crates/aleph-browser-provider/src/browser/chrome_mcp.rs)

请求绑定已授权的 profile 和代际。控制通道有序，独立 bulk 通道运送可跳帧的画面和经大小与摘要校验的文件。若请求可能已派发而回复丢失，工具返回 `OutcomeUnknown`，由调用方决定如何查证效果。 / Requests bind the authorized profile and generation. An ordered control channel carries replies and lifecycle events. A separate bulk channel carries frames and size- and digest-verified artifacts. A lost reply after possible dispatch yields `OutcomeUnknown` so the caller can verify the effect. [Wire protocol](../../crates/aleph-browser-provider-ipc/) · [Core client](../../src/browser/provider_call.rs)

## 验证入口 / Verification entry points

真浏览器验收使用 [`qa/browser_managed`](../../qa/browser_managed/)、[`qa/browser_dual`](../../qa/browser_dual/) 和 [`qa/browser_live`](../../qa/browser_live/)。Linux PSS 脚本从 `/proc/<pid>/smaps_rollup` 采样真实 `browser_open` 和 `browser_snapshot` 前后以及停止后的 Gateway 与浏览器进程树。 / The real-browser suites cover the managed, dual-engine, and live viewer paths. The Linux PSS harness samples Gateway and the browser process tree before and after real `browser_open` and `browser_snapshot` calls and after stop. [Linux harness](../../qa/browser_provider/measure_linux.py) · [NSH package harness](../../qa/browser_provider/verify_nsh_linux.py) · [QA selectors](../../qa/README.md) · [Linux release verification](../superpowers/runs/2026-12-01-browser-provider-verification.md) · [Memory and desktop follow-up](../superpowers/runs/2026-12-01-browser-provider-followup.md)
