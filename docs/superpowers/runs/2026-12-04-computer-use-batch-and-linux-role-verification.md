# Computer Use 批处理与 Linux 角色查询验证 / Batch and Linux role-query verification

基线为 Aleph `39e863d5e`。本轮沿用 Agent 的 `desktop` Tool Capability，由 Core 持有会话、策略、审批、提供器代次与回执，原生操作通过现有 companion/Bridge。桌面与 Gateway Web 的审批来自共享 NSH TSX。 / The baseline is Aleph `39e863d5e`. The existing Tool Capability handles agent batches, Core owns authorization and settlement, the companion executes native operations, and shared NSH TSX presents approvals. [Core dispatch](../../../src/builtin_tools/desktop/mod.rs) · [Provider wiring](../../reference/FEATURE_LOCATOR.md#76-核心侧连线与-daemon-消费者-core-wiring--daemon-consumers) · [Approval UI](../../../interfaces/panel/modules/chat/ExecutionApprovals.tsx)

## 参考实现与取舍 / Reference implementations and choices

使用七个现有 `graphify-out` 图定位入口，并在对应检出核对源码。下表是源码对比，各参考项目的耗时没有纳入基准。 / Existing graphs located the entry points in Aleph and the six references. Source at the pinned revisions establishes the comparison.

| 参考 / Reference | 可复用思路 / Observed pattern | Aleph 对应 / Aleph mapping |
| --- | --- | --- |
| agent-desktop | 预检批参数，逐步给出执行结果，标记未开始步骤。 / Validate batch input and report per-step outcomes. | 批处理报告完整结果，逐步复用 Core 校验。 / Return a full result list and reuse Core checks per step. [Source](https://github.com/vercel-labs/agent-desktop/blob/e3d65c25fd9a5271b6cbc0c98b7761a4815377c0/src/batch/execution.rs#L83) |
| Cua | 有界步骤支持断言与批末观察。 / Bounded steps support assertions and an end observation. | 现有单步观察仍与各步骤结果绑定，保留已观察到的证据。 / Keep observations attached to their steps. [Source](https://github.com/trycua/cua/blob/c919f5f4a20274e55e6d0b8762d371dee80c198e/libs/cua-driver/rust/crates/cua-driver-core/src/batch_tools.rs#L31) |
| Orca | macOS 区分后台操作与需要前台的操作。 / Distinguish background and foreground routes on macOS. | 沿用本机 provider 的派发与目标检查，Linux 角色查询只优化读取。 / Linux role queries optimize reads within the existing provider model. [Guide](https://github.com/stablyai/orca/blob/31eff247fa0717f8f86cafa87a225897c509b366/skill-guides/orca-computer-use.md#L111) |
| Claude Quickstarts | 以分块输入后的截图反馈界面。 / Observe the screen after chunked typing. | 引用动作保留已有 PID 限定观察与属主校验截图。 / Preserve PID-scoped observation and owner-checked screenshots. [Source](https://github.com/anthropics/claude-quickstarts/blob/4a4224bdf0e9cfb3332167b69c90457403813625/computer-use-demo/computer_use_demo/tools/computer.py#L151) |
| LCU | 区分停止发出新动作与结算已交付动作。 / Separate stopping future work from settling in-flight actions. | 未知交付停止后续步骤，沿用 Core 的原生 PID 结算围栏。 / Stop the suffix after uncertain delivery and preserve the PID fence. [Source](https://github.com/amontlabs/lcu/blob/e48a9ddef54a808e25244d24ebe5e0de24a7b312/docs/COMPUTER-USE-INTEGRATION-PLAN.md#L29) |
| Open Codex Computer Use | 动作后刷新窗口状态，错误后停止执行列表。 / Refresh window state after action and stop the action list on error. | 复用引用动作的观察和效果分级，批结果保留停止位置。 / Reuse reference-action observations and grades, and report where the batch stopped. [Source](https://github.com/iFurySt/open-codex-computer-use/blob/a1eeda993d3b8fcf28ef1b7f56e6cc0363ce94b8/apps/OpenComputerUseWindows/main.go#L1344) |

## 真实 Linux 对照 / Matched Linux observations

在隔离 `dbus-run-session` 内启动 headless Sway（Pixman）和 GTK3 测试应用。应用的 16×8 网格交替放置 64 个按钮和 64 个标签，标题包含行列。直接调用 `LinuxAccessibility::query_by_role`，指定应用 PID、`AXButton` 和 `max_nodes=1500`。两个版本使用相同 release 配置（LTO 关闭、16 个 codegen units），6 个新建会话交替运行 AB/BA。每版本每会话先预热一次，再测 7 次。 / The fixture exercised the real GTK3 accessibility bus in six fresh private Sway sessions, alternating variant order. Each version supplied 42 measured queries after warmup. Timing included the native role-query entry, app lookup, cache fetch, walk and result materialization.

| 指标 / Measure | 基线 / Before | 本轮 / After |
| --- | ---: | ---: |
| 延迟中位数 / Median latency | 100.004 ms | 58.452 ms |
| 单次范围 / Sample range | 90.187–125.132 ms | 52.764–98.368 ms |
| 会话中位数范围 / Session median range | 97.021–107.121 ms | 56.098–60.663 ms |
| 有序标题、PID、平面结果断言 / Ordered titles, PID and flat results | 42/42 | 42/42 |
| 节点、命中数、截断 / Nodes, matches, truncation | 130, 64, false | 130, 64, false |

中位延迟降低 **41.6%**，同一查询为 **1.71×**。独立单调用 `dbus-monitor --profile` 计数（包含连接准备）为 349 → 203。`GetExtents` 为 146 → 64，`GetText` 为 64 → 0，`GetName` 与 `Get` 均保持 64 次。缓存树的遍历预算保持相同，未命中节点不再发起属性查询。 / The separate traffic sample shows fewer native property requests for nonmatching nodes. The timing covers Linux AT-SPI and excludes model, Gateway, screenshots, and mutations.

在同一私有应用再以 1、17、65 三档节点上限比较角色查询与全树查询。两条路径分别报告 1、17、65 个节点且均截断，返回的按钮数为 0、7、31，匹配顺序一致。不存在的角色在三档均返回空列表，同时保留计数和截断。 / Three budgeted runs matched the full-tree path's count, truncation and document order, including an absent-role query.

## 代码体量与清理 / Code size and cleanup

按基线 Git 跟踪的 Rust 文件统计物理行，包含注释、空行和测试。 / Counts use tracked Rust files and include comments, blank lines and tests.

| 范围 / Area | 文件 / Files | 基线 / Before | 本轮 / After |
| --- | ---: | ---: | ---: |
| Core `src/builtin_tools/desktop` | 25 | 19,469 | 19,471 |
| `src/gateway/desktop_capability` | 10 | 3,889 | 3,889 |
| `src/capability/computer_use.rs` | 1 | 284 | 284 |
| Computer Use companion | 3 | 759 | 759 |
| `desktop/shared/src/computer_use_ipc.rs` | 1 | 414 | 414 |
| Linux AT-SPI `desktop/linux/src/ax` | 6 | 3,782 | 3,792 |
| 合计 / Total | 46 | 28,597 | 28,609 |

清理位置为 Linux AX 查询的递归克隆 `flatten` 路径，以及 Core 批处理对 JSON 行的二次扫描。批处理计数直接使用各步骤的现有效果分级。 / Linux removes recursive subtree cloning from role projection. Core computes batch delivery in the execution loop from the existing step grades. [Linux role walk](../../../desktop/linux/src/ax/walk.rs) · [Core batch](../../../src/builtin_tools/desktop/mod.rs)

## 回归验证 / Regression verification

- `cargo test --locked -p alephcore --lib builtin_tools::desktop:: -- --test-threads=2` 通过 290 个测试，包括读取不计入交付、批处理停止后保留余项、原生动作结果未知时仅提交一次，以及引用动作回执的 PID 限定观察。 / The Core suite passed 290 tests, including mutation counting, stopped suffixes, a single native submission on uncertain delivery, and PID-scoped observation in the reference-action receipt.
- `cargo test --locked -p aleph-computer-use-provider -p aleph-desktop-linux --lib --bins` 在基线与修改后均通过。Linux crate 各运行 106 个测试，provider 二进制成功构建，测试框架发现 0 个用例。 / Both revisions passed 106 Linux tests and built the provider test binary, which contains zero tests.
- `python3 qa/browser_live/check_docs.py --self-test` 和 `python3 qa/browser_live/check_docs.py` 均通过。 / Both documentation checks passed.
