# S6 旧 Dashboard 的 Trace 与 Heartbeat 受众 / Legacy Dashboard Trace and Heartbeat audience

2026-11-30 · macOS arm64 · Chrome · 1100 px · 原生 TLS / native TLS

使用隔离 Gateway、两个独立浏览器上下文、Core SHA-256 `34dd0f37eebdba2dd142abae98c5cac83a28cef6e91122e199c9ae7151c1ca1d` 及内嵌 Leptos Wasm SHA-256 `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3`。Core 的构建基线与补丁见预览回执。 / The isolated Gateway used two browser contexts and the Core and embedded Leptos Wasm identified by the digests above. The preview receipt records the Core source and patch. [Core 回执 / Core receipt](2026-11-30-nsh-s6-preview-bookmarks-receipt.md)

- **Heartbeat.** Operator 创建禁用的测试任务。已配对 member 在旧 `/dashboard/tasks` 的心跳页真实看到并选择该任务，触发 `heartbeat.list` 和按任务 ID 的 `heartbeat.runs`。同一 member 的独立 RPC `heartbeat.get` 读回相同任务及 `enabled: false`。运行列表为空。Operator 移除测试任务并读回空列表。 / An operator created a disabled Heartbeat. A paired member saw and selected it in the legacy Tasks page. The page called `heartbeat.list` and `heartbeat.runs`. The same member read the disabled task through `heartbeat.get`. The run list was empty. Operator cleanup removed the task and returned an empty list.
- **Trace.** 已配对 member 在旧 `/dashboard/trace` 发起回放，`trace.get` 返回 `-32000`，实际页面展示需要 operator 的提示。Operator 的同一 RPC 到达 `-32099 trace.get requires state database (boot phase 2)`，确认权限分支有别，也限定了此次 providerless 环境的结果。当前页面使用 `trace.get` 回放和 `run.agent_trace` 实时订阅，`TraceApi::list` 已移除。 / The paired member invoked replay on the legacy Trace page. Core returned `-32000` and the page showed the operator requirement. The operator call reached the state-database prerequisite, `-32099`, in this providerless fixture. The current page uses `trace.get` and the `run.agent_trace` subscription. `TraceApi::list` has been removed. [Renderer](../../../interfaces/webchat/src/platform/wide/views/agent_trace.rs#L64) · [Trace API](../../../interfaces/webchat/src/api/trace.rs#L11)

浏览器验收和 Core 均退出 `0`。实际 Trace 数据回放、实时事件归属和非空 Heartbeat 运行历史仍需实测。 / Browser QA and Core exited `0`. Populated Trace replay, live event ownership and populated Heartbeat history still require runtime evidence.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 验收和退出日志 / Acceptance and shutdown log | `c5f0ac98b64e2bc2a01d1670d34e028fe84aa3040b033e6cc7ca5255150ee625` |
| Core RPC 结果 / Core RPC results | `8aed144f6201abec3bbe084f59f5d5e4e354092a568d869b3365b260daf27f45` |
