# 下一会话提示词 / Next-session prompt

## 可直接粘贴 / Ready to paste

```text
当前工作区是 D:/Workspace/Aleph。从本地 main 开始，先确认工作树和 HEAD，再用你自己的话复述我的目标。使用 poteto-mode 和本仓库 AGENTS.md。读下面的实施计划、首批验证记录和引用源码，使用 Graphify 定位发布与消费入口，再建立实现分支并开始工作。

本轮目标是消除静态插件生命周期与 MCP 实时目录之间的缺口。已授权的 SSE 客户端应在其可见 Tool 目录变化时收到一次 notifications/tools/list_changed，下一次 tools/list 应显示正确状态。核心原则是 Everything externally composable is a Capability，状态和授权由生产来源负责。用现有插件可见性 revision 作为来源信号，MCP 沿现有授权目录重新比较。维持作用域、allowlist、会话取消、冷启动和执行凭据语义。

实施计划：docs/superpowers/plans/2026-12-10-static-plugin-mcp-list-changed.md
首批验证记录：docs/superpowers/plans/2026-12-10-zahir-interface-narrowing.md

先在 main 用真实 Gateway 复现 qa/mcp_face/run.sh list_changed。先前两版都通过 7 项、失败 2 项。插件停用和启用已正确改变 tools/list，两次 SSE 通知超时。若 main 已通过这项测试，先追查行为变化，再确认还需要哪些代码。候选要覆盖可见启停、重复状态、不可见条目、多个唤醒来源以及订阅和取消边界，并跑真实握手、tools 和相关 Rust 验证。

保留可复跑的前后数据，表格列出真实通过数、通知数、超时数和测得的时延。已有 Core 单测编译器崩溃时，记录具体命令和退出码，区分运行通过和类型检查。发现错误先找成本最低的永久修复，优先用现有回归入口证明。更新 FEATURE_LOCATOR.md、相关 reference 文档和图谱。完成时给出验证结果、剩余问题和提交 ID。
```

## English equivalent

```text
Start from local main in D:/Workspace/Aleph. Check the working tree and HEAD, then restate my goal in your own words. Apply poteto-mode and the repository's AGENTS.md. Read the implementation plan, the first-slice verification record, and the referenced source. Use Graphify to locate the publisher and consumers, then create an implementation branch and proceed.

Close the gap between static plugin lifecycle and the live MCP catalog. An authorized SSE client should receive one notifications/tools/list_changed when its visible Tool catalog changes, and the next tools/list should reflect the transition. Everything externally composable is a Capability, with application state and authorization owned by the production source. Use the existing plugin visibility revision as the source signal and have MCP compare its authorized catalog through the existing path. Preserve scope, exposure, session cancellation, lazy activation, and execution evidence.

Implementation plan: docs/superpowers/plans/2026-12-10-static-plugin-mcp-list-changed.md
First-slice verification record: docs/superpowers/plans/2026-12-10-zahir-interface-narrowing.md

First run qa/mcp_face/run.sh list_changed against a real Gateway from main. The previous two builds passed seven assertions and failed two. Disable and enable both changed tools/list and both SSE notifications timed out. If main already passes the case, trace what changed before deciding what code is still needed. Cover visible transitions, repeated state, hidden entries, multiple wake-up sources, subscription setup, and cancellation. Run the real handshake and tools cases and the relevant Rust checks.

Preserve reproducible before/after data. Tabulate observed passes, notifications, timeouts, and measured latency. If the recorded Core test compiler crash reproduces, report the command and exit code and distinguish executed tests from type checking. For each defect, find the smallest permanent repair and prove it through existing regression coverage where possible. Refresh FEATURE_LOCATOR.md, the affected reference documentation, and the code graph. Report validation, remaining issues, and the implementation commit ID.
```

[实施计划 / Implementation plan](../plans/2026-12-10-static-plugin-mcp-list-changed.md) · [首批验证记录 / First-slice verification](../plans/2026-12-10-zahir-interface-narrowing.md)
