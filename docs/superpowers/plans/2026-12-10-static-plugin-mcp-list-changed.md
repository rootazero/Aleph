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

- [x] 记录 `git rev-parse HEAD`、`rustc --version` 和服务端构建命令，在隔离数据目录与回环端口执行 `bash qa/mcp_face/run.sh list_changed`。保留退出码、两条 SSE 断言和 `tools/list` 的前后值。若基线已经通过，先定位改变行为的提交和实际发布来源，再决定是否需要代码变更。 / Record the revision, compiler, and build command. Run the existing isolated loopback fixture and preserve the exit code, both SSE assertions, and list values. If it passes on `main`, identify the commit and source that changed the behavior before editing.
- [x] 复用 `qa/mcp_face/drive.py` 的 `stage_list_changed()`。在两次可见转换的现有断言之外，确认每次只有一条通知，并以一次幂等状态操作检验无额外通知。使用现有 canonical/配置用例覆盖未暴露项和重复信号。 / Extend the existing case to check one notification per visible transition and silence after an idempotent operation. Reuse the canonical and exposure tests for hidden entries and repeated signals. [现有 canonical 场景 / Existing canonical case](../../../src/gateway/mcp_face/mod.rs) · [现有暴露配置场景 / Existing exposure case](../../../src/gateway/mcp_face/http.rs)

## 2. 从插件来源发布 revision / Publish the revision at the plugin source

- [x] 在 `src/extension/mod.rs` 和 `src/extension/projection.rs`，将 `ExtensionManager` 与 `Views` 共享的 `plugin_tool_revision` 从 `Arc<AtomicU64>` 收敛为同一个 `tokio::sync::watch::Sender<u64>` 的克隆，初值为 `0`。`pub fn plugin_tool_revision(&self) -> u64` 读取该 sender 的当前值，新增 `pub(crate) fn subscribe_plugin_tool_revision(&self) -> tokio::sync::watch::Receiver<u64>`。 / Use clones of one `watch::Sender<u64>` initialized to `0` in `ExtensionManager` and `Views`. Keep the existing public read method and add the stated crate-local subscription method.
- [x] 在 `Views::refresh_active_plugin_tools(&self)` 替换 `PluginRuntimeView` 并释放写锁后，用 `send_modify` 按原有 revision 节奏递增一次。保持无订阅者时的值更新和原有回绕语义。既有生命周期 revision 次数断言继续通过。 / In `Views::refresh_active_plugin_tools(&self)`, increment once with `send_modify` after replacing `PluginRuntimeView` and releasing its write lock. Preserve updates without receivers, wrapping behavior, and existing lifecycle revision counts.

## 3. 让 MCP 观察来源 / Observe the source from MCP

- [x] 在 `src/gateway/mcp_face/mod.rs` 的 `McpFace::tools_list_changes`，通过已有的 ExtensionManager 访问点取得可选 receiver，在读取初始授权目录前建立订阅。把 `Receiver::changed()` 纳入现有 `tokio::select!`。管理器缺席时该分支保持 pending，channel 关闭时移除该分支。 / Resolve an optional receiver from the existing ExtensionManager access point before the initial authorized read. Await `Receiver::changed()` in the existing `tokio::select!`. Leave the branch pending when absent, and remove it on closure.
- [ ] 每个唤醒沿用 `list_published_tools` 的被动读取与目录比较。沿用会话取消、协议 allowlist、租约和调用准入。测试通过 `canonical_publications_only_notify_when_the_authorized_tools_change` 与 `live_expose_only_notifies_on_a_changed_sse_view_and_blocks_old_calls`，并在现有 fixture 中覆盖同步到达与关闭路径。 / Reuse the passive authorized read, comparison, session cancellation, allowlist, and dispatch gates. Run the two named regressions and use the existing fixture for simultaneous signals and closure coverage.

## 4. 验证、计量与文档 / Verify, measure, and update references

- [x] 以同一构建方式运行 `bash qa/mcp_face/run.sh list_changed`、`handshake` 和 `tools`。候选的实时场景须零失败。用基线的超时次数与候选的通知成功数、重复通知数对照，记录相同负载下启停到通知的实测时间。把超时作为超时报告，吞吐与时延只报告实际可比样本。 / Run `list_changed`, `handshake`, and `tools` with the same build setup. Require zero candidate failures. Compare observed timeouts, delivered and duplicate notifications, and measured receipt latency at the same load. Keep timeouts as timeouts and report timings only from comparable samples.
- [x] 执行 `cargo check --locked -p alephcore --lib --tests --examples`，定向运行 MCP 与生命周期回归，并运行 `cargo test --locked -p alephcore --test mcp_scope_isolation --test plugin_visibility`。Windows 全 Core 单测若再次遇到已记录的 `0xc0000409`，记录实际运行与只完成类型检查的项目。以独立 Gateway QA 验收协议行为。 / Run the Cargo type check, targeted MCP and lifecycle regressions, and the two standalone integration suites. If the Windows compiler reproduces `0xc0000409`, distinguish executed checks from type-check-only coverage. Use the independent Gateway fixture for protocol acceptance.
- [x] 按实测更新 `docs/reference/FEATURE_LOCATOR.md` 与 `docs/reference/GATEWAY.md` 的 MCP 入口及通知来源，校验变更的链接并刷新 Graphify。保存前后证据，提交本阶段变更。 / Update the MCP entry and notification source in both reference files based on observed behavior, validate changed links, and refresh Graphify. Preserve the before/after evidence and commit the implementation. [功能定位 / Feature Locator](../../reference/FEATURE_LOCATOR.md) · [Gateway](../../reference/GATEWAY.md)

## 实测记录 / Verification record

### Gateway 前后对照 / Gateway comparison

基线为本地 `main` 的 `e84d9925985fe7da2047e68db6b5ce750144aaae`。Windows 上两份服务端均用 `rustc 1.99.1 (58cf8f9c3 2026-10-13)` 和 `cargo build --locked -p alephcore --bin aleph-server` 构建。原脚本先在 `main` 复现 7/9，退出码 2，两个 `tools/list` 状态正确，两次通知各等待 10 秒后超时。表格使用增强后的同一套脚本，各轮使用独立 home 和回环端口。断言计数单独计算驱动程序中的断言，服务端安装检查在每轮均通过。 / The local `main` baseline was `e84d9925985fe7da2047e68db6b5ce750144aaae`. Both Windows Gateways used the same compiler and locked build command. The original fixture reproduced 7/9 on `main` with exit code 2, both correct list states, and two 10-second notification timeouts. The comparison below uses the enhanced driver for both binaries, with a fresh home and loopback port per trial. Assertion counts cover the driver. The separate face installation check passed in every trial.

| `list_changed` | 通过 / Passed | 通知 / Notices | 超时 / Timeouts | 额外通知 / Extra | 纯插件停用 / Disable (ms) | 纯插件启用 / Enable (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `main` 1 | 22/24 | 2 | 2 | 0 | 超时 / timeout | 超时 / timeout |
| `main` 2 | 22/24 | 2 | 2 | 0 | 超时 / timeout | 超时 / timeout |
| `main` 3 | 22/24 | 2 | 2 | 0 | 超时 / timeout | 超时 / timeout |
| 候选 / Candidate 1 | 24/24 | 4 | 0 | 0 | 52.876 | 16.861 |
| 候选 / Candidate 2 | 24/24 | 4 | 0 | 0 | 37.424 | 24.648 |
| 候选 / Candidate 3 | 24/24 | 4 | 0 | 0 | 47.462 | 20.575 |

时延从客户端启动生命周期 WebSocket RPC 计到收到 SSE `data:` 行，包含回环连接和调度。驱动在 RPC 返回后最多等待 10 秒，随后观察 300 ms 的额外帧窗口。两份构建均在插件与 allowlist 共同移除同一 Tool 时只收到一条通知，随后的独立 allowlist 变化也收到一条。初始快照、重复启用和未暴露 Tool 的停用均保持静默，`DELETE` 结束 SSE 流。 / Latency runs from the client starting the lifecycle WebSocket RPC through receipt of the SSE `data:` line, including loopback connection and scheduling. The driver waits up to 10 seconds after the RPC returns and observes a further 300 ms for extra frames. Both builds delivered one notice for the combined plugin and allowlist removal and one for the subsequent allowlist change. Initial snapshots, idempotent enables, and unexposed disablement stayed quiet. `DELETE` ended the SSE stream.

| Gateway 用例 / Gateway case | `main` | 候选 / Candidate |
| --- | ---: | ---: |
| `handshake` | 24/24 | 24/24 |
| `tools` | 9/9 | 9/9 |
| `deny` | — | 7/7 |
| `auth` | — | 7/7 |
| `qa/plugins/run.sh scope` | — | 44/44 |

在两个检出中分别用 `CARGO_TARGET_DIR` 指定不同的目标目录，执行上面的构建命令。先在基线检出用原脚本执行 `list_changed`，然后切到实现检出，用以下命令对两个已构建的目标目录运行同版脚本。`main_target` 和 `candidate_target` 为 Cargo 可用的绝对路径。 / Build in separate checkouts with distinct `CARGO_TARGET_DIR` values. Run the original `list_changed` in the baseline checkout first, then run the same enhanced driver for both built targets from the implementation checkout. Use absolute paths understood by Cargo in `main_target` and `candidate_target`.

```bash
run_case() {
  local target=$1 stage=$2 port status=0
  port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
  CARGO_TARGET_DIR="$target" SKIP_BUILD=1 KEEP=1 GATEWAY_PORT="$port" \
    bash qa/mcp_face/run.sh "$stage" || status=$?
  printf '%s %s exit=%s\n' "$target" "$stage" "$status"
}

for target in "$main_target" "$candidate_target"; do
  for trial in 1 2 3; do
    run_case "$target" list_changed
  done
  run_case "$target" handshake
  run_case "$target" tools
done
run_case "$candidate_target" deny
run_case "$candidate_target" auth
```

Windows 上的 `scope` 使用 `cargo build --locked -p aleph-mcp-provider --bin aleph-mcp-provider` 构建 companion，随后在隔离的 Cargo 目标目录内执行 `bash scripts/stage_development_provider.sh debug mcp`，再以 `SKIP_BUILD=1 KEEP=1 bash qa/plugins/run.sh scope` 复跑。临时安装目录的 DACL 显式允许当前用户 SID、SYSTEM 和 Administrators。带额外主体写权限的目录被安装验证器拒绝。通过结果覆盖启动冷态、显式发现和启停后的目录变化。 / On Windows, build the companion with the stated Cargo command, stage it under an isolated Cargo target with the existing staging script, and run the scope fixture with `SKIP_BUILD=1 KEEP=1`. The temporary install DACL granted the current user SID, SYSTEM, and Administrators access. The verifier refused directories with write grants to other principals. The successful run covered cold startup, explicit discovery, and catalog changes after plugin toggles.

本机保留原始日志、退出码、二进制 SHA-256 和 `live-summary.json`，目录为 `.superpowers/static-plugin-mcp-list-changed/`。 / Local evidence includes raw logs, exit codes, binary SHA-256 hashes, and `live-summary.json` in `.superpowers/static-plugin-mcp-list-changed/`. [实时夹具 / Live fixture](../../../qa/mcp_face/run.sh)

### Rust 验证 / Rust verification

| 命令 / Command | 退出码 / Exit | 结果 / Result |
| --- | ---: | --- |
| `cargo check --locked -p alephcore --lib --tests --examples` | 0 | 12m 06s，完成库、测试和示例的类型检查。 / Library, tests, and examples type-checked in 12m 06s. |
| `cargo test --locked -p alephcore --test mcp_scope_isolation --test plugin_visibility` | 0 | `mcp_scope_isolation` 3/3，`plugin_visibility` 1/1，均实际执行。 / Executed both suites with 3/3 and 1/1 passing respectively. |

定向 Core 单测命令如下。 / The targeted Core unit-test command follows.

```bash
cargo test --locked -p alephcore --lib -- \
  canonical_publications_only_notify_when_the_authorized_tools_change \
  live_expose_only_notifies_on_a_changed_sse_view_and_blocks_old_calls \
  plugin_transitions_rebuild_runtime_view_once \
  real_call_tool_denies_stale_capability_facts_without_effect_and_allows_healthy_source \
  stage_f_ stage_g_
```

此命令由 Cargo 返回 `101`，`rustc 1.99.1` 在编译 `alephcore` 的测试程序时以 `0xc0000409 (STATUS_STACK_BUFFER_OVERRUN)` 退出。定向 Core 单测的代码已通过上表的类型检查，测试程序未运行。真实 Gateway 用例与独立 Rust 集成套件的执行结果见上表。 / Cargo returned `101` after `rustc 1.99.1` exited with `0xc0000409 (STATUS_STACK_BUFFER_OVERRUN)` while compiling the `alephcore` test harness. The targeted Core unit tests type-checked and did not run. The tables above report the executed Gateway cases and standalone Rust integration suites.

### 代码图谱 / Code graph

本机 Graphify 更新确认了 `Views::refresh_active_plugin_tools`、`ExtensionManager::subscribe_plugin_tool_revision`、`McpFace::tools_list_changes` 和 `McpFace::list_published_tools` 的位置。Windows 上使用可正常导入 `_ssl` 的 Python 和现有 Rust 模块索引脚本运行 `update`，日志保存在 `graph-main-indexed.log`、`graph-candidate-indexed.log` 和 `graph-final-indexed.log`。图谱产物位于 `graphify-out/`。 / The local Graphify refresh located the plugin publisher, its subscription method, the SSE stream entry point, and the authorized catalog reader. On Windows, `update` used a Python with a working `_ssl` import and the existing Rust module indexing script. Logs are in `graph-main-indexed.log`, `graph-candidate-indexed.log`, and `graph-final-indexed.log`, with artifacts in `graphify-out/`.
