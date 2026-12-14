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

### Panel 浏览器设置 / Panel browser settings

桌面 Settings → Browser 走 Desktop IPC，Web 走 Gateway Web v1，两端共用同一个 NSH 页面。打开页面时读取 `browser_config.get`，有可用修改时向 `browser_config.update` 提交 `{patch: {…}}`。Core 合并并校验本次修改的字段，原子保存，并返回实际的运行时应用状态。已有 RPC 客户端可继续发送完整配置。页面通过 `runtimes.list` 显示所选模式的运行时状态，安装入口在 Settings → Runtimes，能力启停继续使用 Capability 投影。 / Desktop Settings → Browser uses Desktop IPC and Web uses Gateway Web v1. Both use the same NSH screen. It reads `browser_config.get` on entry and submits changed fields as `{patch: {…}}` to `browser_config.update`. Core merges and validates the supplied fields, persists the result atomically, and reports the runtime application outcome. Existing RPC clients can still send a full configuration. The screen reads `runtimes.list` for the selected mode, links to Settings → Runtimes for installation, and uses Capability projection for activation. [Panel settings](../../interfaces/panel/shell/GatewayBrowser.tsx) · [Config handler](../../src/gateway/handlers/browser_config.rs)

单选和开关即时保存，文本和超时在确认或失焦时保存。写入结果未知时先回读，确认差异后用原字段值和幂等键重试。RPC 也接受直接提供的修改字段，空数组清空域名列表，必需字段拒绝显式 `null`。能力开关通过 `capabilities.settings.list/set` 管理 `policies.browser.enabled`，沿用 Core 的操作员授权，并随写入发送修订号和幂等键。 / Radios and switches save immediately. Text and timeout fields save on submit or blur. When a write outcome is unknown, read back the value before retrying a mismatch with the same field value and idempotency key. The RPC also accepts direct sparse edits. Empty arrays clear domain lists, and required fields reject explicit `null`. The activation switch uses `capabilities.settings.list/set` for `policies.browser.enabled` under Core operator authorization and sends a revision and idempotency key with each write. [Capability Settings](CAPABILITY_SETTINGS.md) · [Gateway QA](../../qa/nsh_s2_shell/README.md)

macOS 上 Chrome DevTools MCP 需要显式提供已启动浏览器的 `--browser-url` 或 `--ws-endpoint`，并关闭 `--autoConnect`，以便 Provider 始终能确认自己管理的进程范围。 / On macOS, Chrome DevTools MCP requires `--browser-url` or `--ws-endpoint` for a browser already running, with `--autoConnect` off, so the provider can verify which processes it owns. [Chrome MCP attachment](../../crates/aleph-browser-provider/src/browser/chrome_mcp.rs)

请求绑定已授权的 profile 和代际。控制通道有序，独立 bulk 通道运送可跳帧的画面和经大小与摘要校验的文件。若请求可能已派发而回复丢失，工具返回 `OutcomeUnknown`，由调用方决定如何查证效果。 / Requests bind the authorized profile and generation. An ordered control channel carries replies and lifecycle events. A separate bulk channel carries frames and size- and digest-verified artifacts. A lost reply after possible dispatch yields `OutcomeUnknown` so the caller can verify the effect. [Wire protocol](../../crates/aleph-browser-provider-ipc/) · [Core client](../../src/browser/provider_call.rs)

## 批量填写 / Batch form filling

Chromium 和 Obscura 在首个字段写入前通过原生 CDP 检查整批快照引用。若发现已脱离文档的节点，整批停止。预检不调用页面 getter，也不分配 Runtime 对象句柄。随后按原顺序逐字段复验和填写。页面在填写中途变化时，已完成的写入不会回滚。入口为 `crates/aleph-browser-provider/src/browser/cdp_backend/actions.rs` 中的 `preflight_fill_refs`。

Chromium and Obscura check all snapshot references through native CDP before the first write. A detached node stops the batch. This check invokes no page getters and allocates no Runtime handles. Each field is checked again in order. Later page changes can still interrupt the batch after earlier writes.

## 验证入口 / Verification entry points

[共享源码检查](../../crates/aleph-browser-provider/src/browser/source_guards.rs)从 Provider 根严格读取指定子树。`provider_code()` 在测试进程内保留去掉注释和字面量内容的生产代码。DOM 检查需要字面量，单独读取。改动后分别运行 Core 和 Provider，两个测试产物使用各自的编译根。 / Shared guards read the requested Provider subtree strictly. The process-local `provider_code()` view strips comments and literal payloads. DOM checks read separately to retain literals. Run both libraries after edits because their manifest roots differ.

[三平台 CI](../../.github/workflows/aleph-core-ci.yml) 串行运行 `cargo test --locked -p aleph-browser-provider --lib -- --test-threads=1`。录像需要 ffmpeg 与 ffprobe。macOS 受管 Playwright CLI 在解析可执行文件前返回 `provider-containment`，使用 CDP 驱动。测试用进程输出验证重连、截图和回收，Linux 还运行真实子进程夹具。 / Three-platform CI runs the serial library suite above. Recording needs ffmpeg and ffprobe. On macOS, managed Playwright CLI refuses before binary resolution. Use CDP. Tests supply process output for reconnection, screenshots and cleanup. Linux also exercises subprocess fixtures.

[隔离 MCP 检查](../../qa/browser_provider/isolated_mcp.py) 接收 Chrome 和 Provider 库测试二进制路径，启动临时 profile，校验参数冲突后生效的调试端口，再向四项可选测试传递回环地址。另见[真实授权与复跑命令](../superpowers/runs/2026-12-12-browser-provider-verification.md)。 / Pass Chrome and the Provider libtest executable to the isolated MCP check. It verifies the effective port and disposable profile under conflicting switches and supplies a loopback endpoint to the four opt-in tests. See the linked run for live authorization and reproduction.

浏览器设置可分别通过真实原生 Desktop IPC 和 Gateway Web v1 验证。两端检查无效输入、持久化和重新读取，Web 同时检查成员权限。 / Verify Browser settings through native Desktop IPC and Gateway Web v1. Both exercise invalid input, persistence, and readback. Web also checks member authorization. [Desktop QA](../../qa/nsh_s2_shell/browser_settings_desktop.py) · [Web QA](../../qa/nsh_s2_shell/tls_query_handoff.py)

真浏览器验收使用 [`qa/browser_managed`](../../qa/browser_managed/)、[`qa/browser_dual`](../../qa/browser_dual/) 和 [`qa/browser_live`](../../qa/browser_live/)。Linux PSS 脚本从 `/proc/<pid>/smaps_rollup` 采样真实 `browser_open` 和 `browser_snapshot` 前后以及停止后的 Gateway 与浏览器进程树。 / The real-browser suites cover the managed, dual-engine, and live viewer paths. The Linux PSS harness samples Gateway and the browser process tree before and after real `browser_open` and `browser_snapshot` calls and after stop. [Linux harness](../../qa/browser_provider/measure_linux.py) · [NSH package harness](../../qa/browser_provider/verify_nsh_linux.py) · [QA selectors](../../qa/README.md) · [Linux release verification](../superpowers/runs/2026-12-01-browser-provider-verification.md) · [Memory and desktop follow-up](../superpowers/runs/2026-12-01-browser-provider-followup.md)
