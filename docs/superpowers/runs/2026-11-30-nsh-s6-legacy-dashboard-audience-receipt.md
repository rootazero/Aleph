# S6 旧 Dashboard 的 Trace 与 Heartbeat 受众 / Legacy Dashboard Trace and Heartbeat audience

2026-11-30 · macOS arm64 · Chrome · 1100 px · 原生 TLS / native TLS

使用隔离 Gateway、两个独立浏览器上下文、Core SHA-256 `34dd0f37eebdba2dd142abae98c5cac83a28cef6e91122e199c9ae7151c1ca1d` 及内嵌 Leptos Wasm SHA-256 `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3`。Core 的构建基线与补丁见预览回执。 / The isolated Gateway used two browser contexts and the Core and embedded Leptos Wasm identified by the digests above. The preview receipt records the Core source and patch. [Core 回执 / Core receipt](2026-11-30-nsh-s6-preview-bookmarks-receipt.md)

- **Heartbeat.** Operator 创建禁用的测试任务。已配对 member 在旧 `/dashboard/tasks` 的心跳页真实看到并选择该任务，触发 `heartbeat.list` 和按任务 ID 的 `heartbeat.runs`。同一 member 的独立 RPC `heartbeat.get` 读回相同任务及 `enabled: false`。运行列表为空。Operator 移除测试任务并读回空列表。 / An operator created a disabled Heartbeat. A paired member saw and selected it in the legacy Tasks page. The page called `heartbeat.list` and `heartbeat.runs`. The same member read the disabled task through `heartbeat.get`. The run list was empty. Operator cleanup removed the task and returned an empty list.
- **Trace.** 已配对 member 在旧 `/dashboard/trace` 发起回放，`trace.get` 返回 `-32000`，实际页面展示需要 operator 的提示。Operator 的同一 RPC 到达 `-32099 trace.get requires state database (boot phase 2)`，确认权限分支有别，也限定了此次 providerless 环境的结果。当前页面使用 `trace.get` 回放和 `run.agent_trace` 实时订阅，`TraceApi::list` 已移除。 / The paired member invoked replay on the legacy Trace page. Core returned `-32000` and the page showed the operator requirement. The operator call reached the state-database prerequisite, `-32099`, in this providerless fixture. The current page uses `trace.get` and the `run.agent_trace` subscription. `TraceApi::list` has been removed. [Renderer](../../../interfaces/webchat/src/platform/wide/views/agent_trace.rs#L64) · [Trace API](../../../interfaces/webchat/src/api/trace.rs#L11)

浏览器验收和 Core 均退出 `0`。本轮只覆盖 providerless 准入，后续有数据的 Trace 结果见下节。非空 Heartbeat 运行历史仍需实测。 / Browser QA and Core exited `0`. This run covers providerless admission. The populated Trace run follows below. Populated Heartbeat history still requires runtime evidence.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 验收和退出日志 / Acceptance and shutdown log | `c5f0ac98b64e2bc2a01d1670d34e028fe84aa3040b033e6cc7ca5255150ee625` |
| Core RPC 结果 / Core RPC results | `8aed144f6201abec3bbe084f59f5d5e4e354092a568d869b3365b260daf27f45` |

## Trace 实时与持久回放 / Live and persisted Trace

同平台、宽度和 TLS，改用配置了回环 fixture 模型的隔离 Gateway。Operator 发起一条真实 Chat，Core 接受 run `68be661d-8bb8-4093-92c6-9f8fab481f07`，会话 `agent:main:main:s1`。其浏览器收到该 run 的 `stream.agent_trace`，并在旧 `/dashboard/trace` 实时显示模型回复。旧 Web 接收器把 `stream.` 映射成视图订阅的 `run.`。独立已配对 member 未收到该 run 的实时事件。

The isolated Gateway ran a loopback fixture model on the same platform, viewport and TLS path. An operator sent a real Chat turn, and Core accepted the run and session above. The browser received `stream.agent_trace` for that run and displayed the model reply live on the legacy `/dashboard/trace` page. The legacy Web receiver maps `stream.` to `run.` for the view. A separately paired member received no live event for that run. [事件接收 / Event dispatch](../../../interfaces/webchat/src/context.rs#L31)

Operator 在页面按同一 run ID 回放，实际 `trace.get` 返回 6 条持久记录，回放进度条和模型回复可见。其 `trace.by_runs` 也读到 6 条。Member 用相同 run ID 发起回放得到 `-32000`，跨会话 `trace.by_runs` 得到 `-32009 session not found`。Chrome 与 Core 正常退出。候选 Trace、已产生记录的 Heartbeat 和正式入口仍待验收。

The operator replayed the same run through the page. `trace.get` returned six persisted records, and the scrubber and model reply were visible. The owner also read six records through `trace.by_runs`. The member's replay returned `-32000`, and its cross-session `trace.by_runs` returned `-32009 session not found`. Chrome and Core exited successfully. Candidate Trace, a populated Heartbeat run and the production entry remain open.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core binary | `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955` |
| Browser report | `c96d4a43d092dd3a1c95333bec3dcf8b799760ac922ae07f44fd19f9102094a0` |
| Run log | `da383c38ac6c48846409c487def4fbbbe02c0cd157107e1387ac7c0df5bbb46a` |
| Fixture Python | `d08eec4b376bb2b17482fd0c26409ff1b88b7358813be9ee1efad539eb72b620` |
| Fixture Playwright | `1e0f052dbeba921c3a10885bb2bd37c4ec0b33dc6762ab258f92ae1e8fc12913` |
