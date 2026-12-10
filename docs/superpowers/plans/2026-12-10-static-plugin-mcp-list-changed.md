# 静态插件的 MCP `list_changed` 实施计划 / Static plugin MCP `list_changed` implementation plan

> 在新会话中从 `main` 新开实现分支，按复选框执行。单会话执行使用 `superpowers:executing-plans`。 / In the new session, branch from `main` and follow the checkboxes. Use `superpowers:executing-plans` for native execution.

**目标 / Goal**　静态插件的可见 Tool 集合发生变化时，已授权的 MCP SSE 客户端收到 `notifications/tools/list_changed`，随后的 `tools/list` 返回更新后的目录。 / Notify authorized MCP SSE clients when a static plugin changes their visible Tool catalog. The next `tools/list` returns that catalog.

**设计 / Design**　插件来源在替换可见性视图后发布已有的 Tool revision。MCP 用该信号重新读取授权目录，并沿用现有的目录比较。Core 的 Tool 注册、项目遮蔽和授权仍由各自的生产来源持有。 / The plugin source publishes its existing Tool revision after replacing the visibility view. MCP uses the signal to read and compare the authorized catalog through its existing path. Core sources own Tool registration, project shadowing, and authorization. [Capability 架构 / Capability architecture](../../reference/ARCHITECTURE.md#capability-plane) · [插件 Tool 分批设计 / Staged plugin Tool design](../specs/2026-12-09-plugin-capability-convergence-design.md)

**技术 / Stack**　Rust、Tokio `watch`、MCP SSE、现有 Python QA 驱动。 / Rust, Tokio `watch`, MCP SSE, and the existing Python QA driver.

## 已知基线 / Known baseline

`4352331923` 与首批 Zahir 收敛候选均复现 `qa/mcp_face/run.sh list_changed` 的 7 项通过、2 项失败。静态插件 `qa-mcp-probe` 停用后消失、启用后恢复，但 `qa_mcp_probe` 的两次目录变化均未唤醒 SSE。`McpFace::surface` 读取插件可见性，`McpFace::tools_list_changes` 当前监听 Tool 注册表发布和暴露配置。新会话应先在合并后的 `main` 复跑该场景。 / Both `4352331923` and the Zahir narrowing candidate reproduced seven passing and two failing assertions in the live fixture. The Tool disappeared and returned on disable and enable. Both SSE notifications timed out. `McpFace::surface` reads plugin visibility. The SSE stream wakes on registry and exposure changes. Reproduce on merged `main` first. [首批验证记录 / First-slice evidence](2026-12-10-zahir-interface-narrowing.md) · [MCP Face](../../../src/gateway/mcp_face/mod.rs) · [实时场景 / Live fixture](../../../qa/mcp_face/drive.py)

## 验收边界 / Review focus

| 场景 / Case | 可观察结果 / Observable result |
| --- | --- |
| 本次可见 Tool 被停用、启用 / Disable and enable a visible Tool | 各产生一条通知，下一次列表分别缺失、包含该 Tool。 / One notification per transition, followed by absence and presence in the list. |
| 重复状态、未暴露 Tool 或作用域外贡献 / Repeated state, unexposed Tool, or out-of-scope contribution | 授权目录相同，流保持静默。 / An unchanged authorized catalog stays quiet. |
| 注册表事件与插件 revision 紧邻到达 / Registry and plugin revision signals arrive together | 同一授权目录只发送一次，后续不同目录仍能通知。 / The same authorized catalog produces one notification and a later distinct catalog can notify. |
| 订阅建立时发生发布 / Publication during stream setup | 初始快照包含变更，或流在快照后通知。 / The initial snapshot includes the change or the stream notifies after the snapshot. |
| 插件管理器缺席或发布者关闭 / Manager absent or publisher closes | 流可继续接收已有来源，取消后退出。 / The stream continues serving the existing sources and stops on cancellation. |

## 1. 固定红灯和基线 / Capture the failing test and baseline

- [ ] 记录 `git rev-parse HEAD`、`rustc --version` 和服务端构建命令，在隔离数据目录与回环端口执行 `bash qa/mcp_face/run.sh list_changed`。保留退出码、两条 SSE 断言和 `tools/list` 的前后值。若基线已经通过，先定位改变行为的提交和实际发布来源，再决定是否需要代码变更。 / Record the revision, compiler, and build command. Run the existing isolated loopback fixture and preserve the exit code, both SSE assertions, and list values. If it passes on `main`, identify the commit and source that changed the behavior before editing.
- [ ] 复用 `qa/mcp_face/drive.py` 的 `stage_list_changed()`。在两次可见转换的现有断言之外，确认每次只有一条通知，并以一次幂等状态操作检验无额外通知。使用现有 canonical/配置用例覆盖未暴露项和重复信号。 / Extend the existing case to check one notification per visible transition and silence after an idempotent operation. Reuse the canonical and exposure tests for hidden entries and repeated signals. [现有 canonical 场景 / Existing canonical case](../../../src/gateway/mcp_face/mod.rs) · [现有暴露配置场景 / Existing exposure case](../../../src/gateway/mcp_face/http.rs)

## 2. 从插件来源发布 revision / Publish the revision at the plugin source

- [ ] 在 `src/extension/mod.rs` 和 `src/extension/projection.rs`，将 `ExtensionManager` 与 `Views` 共享的 `plugin_tool_revision` 从 `Arc<AtomicU64>` 收敛为同一个 `tokio::sync::watch::Sender<u64>` 的克隆，初值为 `0`。`pub fn plugin_tool_revision(&self) -> u64` 读取该 sender 的当前值，新增 `pub(crate) fn subscribe_plugin_tool_revision(&self) -> tokio::sync::watch::Receiver<u64>`。 / Use clones of one `watch::Sender<u64>` initialized to `0` in `ExtensionManager` and `Views`. Keep the existing public read method and add the stated crate-local subscription method.
- [ ] 在 `Views::refresh_active_plugin_tools(&self)` 替换 `PluginRuntimeView` 并释放写锁后，用 `send_modify` 按原有 revision 节奏递增一次。保持无订阅者时的值更新和原有回绕语义。既有生命周期 revision 次数断言继续通过。 / In `Views::refresh_active_plugin_tools(&self)`, increment once with `send_modify` after replacing `PluginRuntimeView` and releasing its write lock. Preserve updates without receivers, wrapping behavior, and existing lifecycle revision counts.

## 3. 让 MCP 观察来源 / Observe the source from MCP

- [ ] 在 `src/gateway/mcp_face/mod.rs` 的 `McpFace::tools_list_changes`，通过已有的 ExtensionManager 访问点取得可选 receiver，在读取初始授权目录前建立订阅。把 `Receiver::changed()` 纳入现有 `tokio::select!`。管理器缺席时该分支保持 pending，channel 关闭时移除该分支。 / Resolve an optional receiver from the existing ExtensionManager access point before the initial authorized read. Await `Receiver::changed()` in the existing `tokio::select!`. Leave the branch pending when absent, and remove it on closure.
- [ ] 每个唤醒沿用 `list_published_tools` 的被动读取与目录比较。沿用会话取消、协议 allowlist、租约和调用准入。测试通过 `canonical_publications_only_notify_when_the_authorized_tools_change` 与 `live_expose_only_notifies_on_a_changed_sse_view_and_blocks_old_calls`，并在现有 fixture 中覆盖同步到达与关闭路径。 / Reuse the passive authorized read, comparison, session cancellation, allowlist, and dispatch gates. Run the two named regressions and use the existing fixture for simultaneous signals and closure coverage.

## 4. 验证、计量与文档 / Verify, measure, and update references

- [ ] 以同一构建方式运行 `bash qa/mcp_face/run.sh list_changed`、`handshake` 和 `tools`。候选的实时场景须零失败。用基线的超时次数与候选的通知成功数、重复通知数对照，记录相同负载下启停到通知的实测时间。把超时作为超时报告，吞吐与时延只报告实际可比样本。 / Run `list_changed`, `handshake`, and `tools` with the same build setup. Require zero candidate failures. Compare observed timeouts, delivered and duplicate notifications, and measured receipt latency at the same load. Keep timeouts as timeouts and report timings only from comparable samples.
- [ ] 执行 `cargo check --locked -p alephcore --lib --tests --examples`，定向运行 MCP 与生命周期回归，并运行 `cargo test --locked -p alephcore --test mcp_scope_isolation --test plugin_visibility`。Windows 全 Core 单测若再次遇到已记录的 `0xc0000409`，记录实际运行与只完成类型检查的项目。以独立 Gateway QA 验收协议行为。 / Run the Cargo type check, targeted MCP and lifecycle regressions, and the two standalone integration suites. If the Windows compiler reproduces `0xc0000409`, distinguish executed checks from type-check-only coverage. Use the independent Gateway fixture for protocol acceptance.
- [ ] 按实测更新 `docs/reference/FEATURE_LOCATOR.md` 与 `docs/reference/GATEWAY.md` 的 MCP 入口及通知来源，校验变更的链接并刷新 Graphify。保存前后证据，提交本阶段变更。 / Update the MCP entry and notification source in both reference files based on observed behavior, validate changed links, and refresh Graphify. Preserve the before/after evidence and commit the implementation. [功能定位 / Feature Locator](../../reference/FEATURE_LOCATOR.md) · [Gateway](../../reference/GATEWAY.md)
