# S6 旧 Dashboard 的 Trace 与 Heartbeat 受众 / Legacy Dashboard Trace and Heartbeat audience

2026-11-30 · macOS arm64 · Chrome · 1100 px · 原生 TLS / native TLS

使用隔离 Gateway、两个独立浏览器上下文、Core SHA-256 `34dd0f37eebdba2dd142abae98c5cac83a28cef6e91122e199c9ae7151c1ca1d` 及内嵌 Leptos Wasm SHA-256 `10d0d6317cb93404c800113bcd96fc06db9c0dea25f0d705930236e1f7b286e3`。Core 的构建基线与补丁见预览回执。 / The isolated Gateway used two browser contexts and the Core and embedded Leptos Wasm identified by the digests above. The preview receipt records the Core source and patch. [Core 回执 / Core receipt](2026-11-30-nsh-s6-preview-bookmarks-receipt.md)

- **Heartbeat.** Operator 创建禁用的测试任务。已配对 member 在旧 `/dashboard/tasks` 的心跳页真实看到并选择该任务，触发 `heartbeat.list` 和按任务 ID 的 `heartbeat.runs`。同一 member 的独立 RPC `heartbeat.get` 读回相同任务及 `enabled: false`。运行列表为空。Operator 移除测试任务并读回空列表。 / An operator created a disabled Heartbeat. A paired member saw and selected it in the legacy Tasks page. The page called `heartbeat.list` and `heartbeat.runs`. The same member read the disabled task through `heartbeat.get`. The run list was empty. Operator cleanup removed the task and returned an empty list.
- **Trace.** 已配对 member 在旧 `/dashboard/trace` 发起回放，`trace.get` 返回 `-32000`，实际页面展示需要 operator 的提示。Operator 的同一 RPC 到达 `-32099 trace.get requires state database (boot phase 2)`，确认权限分支有别，也限定了此次 providerless 环境的结果。当前页面使用 `trace.get` 回放和 `run.agent_trace` 实时订阅，`TraceApi::list` 已移除。 / The paired member invoked replay on the legacy Trace page. Core returned `-32000` and the page showed the operator requirement. The operator call reached the state-database prerequisite, `-32099`, in this providerless fixture. The current page uses `trace.get` and the `run.agent_trace` subscription. `TraceApi::list` has been removed. [Renderer](../../../interfaces/webchat/src/platform/wide/views/agent_trace.rs#L64) · [Trace API](../../../interfaces/webchat/src/api/trace.rs#L11)

浏览器验收和 Core 均退出 `0`。本轮只覆盖 providerless 准入，后续有数据的 Trace 与 Heartbeat 结果见下节。 / Browser QA and Core exited `0`. This run covers providerless admission. The populated Trace and Heartbeat runs follow below.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| 验收和退出日志 / Acceptance and shutdown log | `c5f0ac98b64e2bc2a01d1670d34e028fe84aa3040b033e6cc7ca5255150ee625` |
| Core RPC 结果 / Core RPC results | `8aed144f6201abec3bbe084f59f5d5e4e354092a568d869b3365b260daf27f45` |

## Trace 实时与持久回放 / Live and persisted Trace

同平台、宽度和 TLS，改用配置了回环 fixture 模型的隔离 Gateway。Operator 发起一条真实 Chat，Core 接受 run `68be661d-8bb8-4093-92c6-9f8fab481f07`，会话 `agent:main:main:s1`。其浏览器收到该 run 的 `stream.agent_trace`，并在旧 `/dashboard/trace` 实时显示模型回复。旧 Web 接收器把 `stream.` 映射成视图订阅的 `run.`。独立已配对 member 未收到该 run 的实时事件。

The isolated Gateway ran a loopback fixture model on the same platform, viewport and TLS path. An operator sent a real Chat turn, and Core accepted the run and session above. The browser received `stream.agent_trace` for that run and displayed the model reply live on the legacy `/dashboard/trace` page. The legacy Web receiver maps `stream.` to `run.` for the view. A separately paired member received no live event for that run. [事件接收 / Event dispatch](../../../interfaces/webchat/src/context.rs#L31)

Operator 在页面按同一 run ID 回放，实际 `trace.get` 返回 6 条持久记录，回放进度条和模型回复可见。其 `trace.by_runs` 也读到 6 条。Member 用相同 run ID 发起回放得到 `-32000`，跨会话 `trace.by_runs` 得到 `-32009 session not found`。Chrome 与 Core 正常退出。候选 Trace 与正式入口仍待验收。

The operator replayed the same run through the page. `trace.get` returned six persisted records, and the scrubber and model reply were visible. The owner also read six records through `trace.by_runs`. The member's replay returned `-32000`, and its cross-session `trace.by_runs` returned `-32009 session not found`. Chrome and Core exited successfully. Candidate Trace and the production entry remain open.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core binary | `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955` |
| Browser report | `c96d4a43d092dd3a1c95333bec3dcf8b799760ac922ae07f44fd19f9102094a0` |
| Run log | `da383c38ac6c48846409c487def4fbbbe02c0cd157107e1387ac7c0df5bbb46a` |
| Fixture Python | `d08eec4b376bb2b17482fd0c26409ff1b88b7358813be9ee1efad539eb72b620` |
| Fixture Playwright | `1e0f052dbeba921c3a10885bb2bd37c4ec0b33dc6762ab258f92ae1e8fc12913` |

## Heartbeat 运行历史与写入准入 / Heartbeat run history and write admission

使用上节 Core 及同一浏览器矩阵单元。独立 operator 创建启用的测试任务 `241b6e9c-3fa9-4b30-bb35-c494c2d1dffa`。实际定时器执行一个特意不存在的探测工具，写入 `trigger_source: Interval`、`l1_status: Error` 和错误详情。新配对 member 在旧 Tasks 的 Heartbeat 页选中任务，实际 `heartbeat.runs` 返回这条记录，浏览器渲染 `Error` 单元格。其 `heartbeat.get` 也读到同一任务，`heartbeat.update` 返回 `-32000`。Operator 删除任务并读回空任务列表，浏览器与 Core 均退出 `0`。此轮验证错误路径，成功投递与候选入口仍待验收。

This run used the Core and browser matrix cell above. A separate operator created the enabled fixture task above. The real timer attempted a deliberately absent probe and persisted an interval-triggered error. A newly paired member selected the task in the legacy Tasks page. Its `heartbeat.runs` response contained that record and the browser rendered an `Error` cell. The member read the same task through `heartbeat.get`, and `heartbeat.update` returned `-32000`. The operator deleted the task and read back an empty task list. Chrome and Core both exited `0`. This run verifies the error path. Successful delivery and the candidate remain open.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Browser report | `5814541f9bf176e4a81ce24e4c3bf6e04c25efa501913ffea77bd7f4979056ee` |
| Run log | `534c96a9c00d620f888f32190142b0ae32e45aa830280c6eaac8499f51011bc3` |
| Fixture Python | `2f3e74bf3fe067e1206e3eb18c3000eb63342948184d967b6ea727ae5a024ba0` |
| Fixture Playwright | `358a18916601baed84600cab38073231d4e600f52c6e59ef10e99857de069399` |
