# MCP Capability 验证记录 / Verification record

- 基线 / Baseline `f65603548`
- 实现分支 / Implementation branch `refactor/mcp-capability-provider`
- [设计与生产缺口对照 / Design and production gap analysis](../specs/2026-12-02-mcp-capability-provider-design.md)

## 已核实的结果 / Verified results

| 验证面 / Surface | 证据 / Evidence |
| --- | --- |
| Core 依赖边界 / Core dependency boundary | `cargo tree --locked --offline -p alephcore --prefix none` 的 MCP Provider 依赖只有 `aleph-mcp-provider-ipc`。原 Core 出站实现已移除，Browser Provider 保留自己的 Chrome MCP dialect 和 stdio。/ The MCP provider dependency in Core's Cargo graph is `aleph-mcp-provider-ipc`. The Browser Provider retains its own Chrome MCP dialect and stdio implementation. |
| 出站契约和运行时 / Outbound contract and runtime | Linux 锁定依赖测试通过。Provider 103 个单测、5 个真实子进程测试，IPC 55、共享 SSRF 117。/ The locked Linux run passed 103 provider unit tests, 5 real-process tests, 55 IPC tests, and 117 shared SSRF tests. |
| 停止与故障回收 / Stop and crash cleanup | 34 个独立监督器测试通过，覆盖真实 stdio、脱离 Provider 进程组的后代、整组 `SIGKILL`、清理回执和未确认状态保留。/ The focused supervisor harness passed 34 tests, including real stdio, a detached descendant, a provider-group `SIGKILL`, and the cleanup receipts and pending evidence. |
| Core、CLI 与浏览器回归 / Core, CLI and Browser regressions | Core 的生产 Gateway 和两项 MCP 集成目标完成编译检查，CLI 全目标编译检查通过。独立夹具直接加载 Core 的目录、Resource 和 OwnershipTree 源文件，39 项测试通过，其中 3 项 MCP 回归覆盖目录修订围栏、同名替换和仅 Resource 更新。Browser Provider 959 通过，4 跳过。/ The production Gateway, two MCP integration targets and all CLI targets passed compilation checks. A focused harness loaded the Core catalog, Resource and OwnershipTree source files directly and passed 39 tests, including three MCP regressions for revision fencing, same-name replacement and resource-only updates. The Browser Provider suite passed 959 tests with 4 ignored. |
| Panel / Panel | `just panel-tsx-test` 完成 196 个 TSX 测试、类型检查和 48 个 Web Host 测试。Linux NSH 壳另行通过测试目标编译和真实 WebSocket 并行查询回归。/ The Panel recipe passed 196 TSX tests, the Panel check and 48 Web Host tests. The Linux NSH shell test targets compiled and the focused live WebSocket query regression passed. |
| 分发 / Distribution | 打包验证共 18 项，8 项执行通过、10 项按本地平台跳过。直接验证了 Linux shell 的 manifest 和历史精确 tag 回退。/ The package run collected 18 cases, with 8 passed and 10 skipped on this host. Linux shell coverage includes manifest handling and the exact historical tag fallback. |
| 平台 / Platforms | Provider 和独立监督器使用 macOS 与 Windows GNU 目标交叉编译通过。上述进程回收的实机证据来自 Linux。/ The provider and focused supervisor cross-compiled for macOS and Windows GNU. The process cleanup evidence above comes from execution on Linux. |

全量 Core 集成测试的检查在基线沿袭的测试问题处报错。`tests/resume_coordinator_integration.rs` 使用了旧的 `GoalStore::put` 并缺少 `source_run_id`，`tests/memory_reflect_integration.rs` 引用了已移除入口下的 `recall_signals::SignalRow`。The workspace-wide integration check hit pre-existing test drift in those two targets. The focused results above report their actual scope.

## 实际 Gateway 与 PSS / Live Gateway and PSS

基线和候选使用同一台 Linux 机器、同一 release 编译配置和同样的启用出站 stdio 定义。基线另测无定义启动。每轮都隔离 HOME、配置、存储和进程，通过监听 socket 确认实际 Gateway PID，以 `/proc/<pid>/smaps_rollup` 采样。进程树包含 Gateway、Provider、guardian 和 stdio 后代。两端都执行同样的 Tool、Resource 和 Prompt 调用。基线以删除定义完成停止，候选使用 Provider Stop。

The baseline and candidate use the same Linux host, release profile and enabled outbound stdio fixture. The baseline also has a no-definition boot arm. Each run isolates account state, verifies the Gateway PID through the bound socket, and samples `/proc/<pid>/smaps_rollup` for the live process tree. Both active arms exercise the same Tool, Resource, and Prompt calls. Baseline retirement deletes its definition and candidate retirement uses Provider Stop.

基线 release 已构建，隔离预跑覆盖 Plan、获准首轮、Tool、Resource、Prompt 和停止场景。早期候选搭配 debug Provider 的功能预检随后通过了 Sampling、目录变化与 SSE、在线 expose、操作员显式拒绝、强杀后回收及无重放、持久禁用和插件、Memory、项目隔离。该轮为绕过已经识别的首次定义写入问题而额外重启了一次，并跳过了版本切换。在线版本切换暴露的计数错误由监督器回归测试先复现，再验证修复。后续同配置 PSS 与完整旅程使用新的 release 候选。

The baseline release passed an isolated fixture run covering Plan, eligible turns, Tool, Resource, Prompt, and retirement. An early candidate with the debug Provider also passed Sampling, catalog changes and SSE, live exposure, explicit operator denial, forced-kill cleanup without replay, persistent disablement, and the plugin, Memory, and project-scope paths. That run restarted once to work around the previously identified first-definition write defect and omitted revision replacement. A focused supervisor regression reproduced the live replacement counter bug and verified its correction. The matched PSS comparison and complete journey use the subsequent release candidate.

## 实施边界 / Implementation boundary

子 Agent 的注册 MCP 引用仍受既有作用域约束。内联 stdio 命令经真实入口拒绝，因为现有父运行授权没有绑定该命令、参数、环境和子 Agent 的可验证执行许可。macOS 在已接纳 stdio 后若缺少关闭回执，会保留清理未确认状态并拒绝重启。原生 macOS、Windows 和 PowerShell 安装需要实际平台结果。

Registered child-agent MCP references retain their existing scope. The production entry refuses inline stdio because the current parent-run authority lacks a verifiable execution grant for that exact command, arguments, environment and child. On macOS, a missing shutdown receipt after admitting stdio leaves cleanup unconfirmed and blocks restart. Native macOS, Windows and PowerShell installation require native execution evidence.
