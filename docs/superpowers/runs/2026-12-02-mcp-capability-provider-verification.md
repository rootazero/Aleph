# MCP Capability 验证记录 / Verification record

- 基线 / Baseline `f65603548`
- 已验收的实现快照 / Verified implementation snapshot `c41ab65aa4f4af6b1271e4f9af50995c0c76b832`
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

基线和候选在同一台 Linux 机器上构建，Gateway release 使用相同的 `opt-level=s` 与 `codegen-units=64`。Provider 单独构建。每轮隔离 HOME、配置与存储，通过监听 socket 确认 Gateway PID，以 `/proc/<pid>/smaps_rollup` 采样。每个阶段取间隔 500 ms 的五次采样中位数，进程树统计包括 Gateway 和所有后代。冷启动对照使用同样启用的出站 stdio 定义，基线另测无定义启动。两端使用相同的 Tool、Resource 和 Prompt 调用。基线删除定义以结束连接，候选使用 Provider Stop。

Both Gateway artifacts were built on the same Linux host with release `opt-level=s` and `codegen-units=64`. The Provider was built separately. Each run isolates account state, verifies the Gateway PID through its listening socket and samples `/proc/<pid>/smaps_rollup`. Each phase reports the median of five samples taken 500 ms apart. Tree figures include the Gateway and all its descendants. The matched cold boots use the same enabled stdio definition, and the baseline also has an unconfigured boot arm. Both active arms exercise the same Tool, Resource and Prompt calls. Baseline retirement deletes its definition and candidate retirement uses Provider Stop.

| 实机旅程 / Live journey | 结果 / Result |
| --- | --- |
| 冷启动、迁移与首次发现 / Cold boot, migration and first discovery | 首次启动直接迁移旧定义。读取状态、入站初始化、订阅和 Plan 运行期间无 Provider 或 stdio 进程。两个并发获准运行的首个模型快照均有工具，stdio 只初始化一次。/ The first boot migrated the legacy definition. Status queries, inbound initialization, SSE subscription and Plan runs stayed cold. Both concurrent eligible runs saw the tool in their first model snapshot and stdio initialized once. |
| 调用、目录、Sampling 和入站 / Invocation, catalog, Sampling and inbound | Tool、Resource、Prompt 和模板发现走真实 stdio。仅 Resource 的变化刷新三类目录，并通知授权 SSE。Sampling 调用 Core 模型一次，上限 4096 tokens。在线白名单变更和操作员拒绝均阻止派发。/ Real stdio carried the Tool, Resource, Prompt and template discovery operations. A Resource-only notification refreshed all three facets and reached authorized SSE subscribers. Sampling called the Core model once with a 4096-token limit. Live exposure updates and operator denial blocked dispatch. |
| 停止、强杀和换版 / Stop, forced termination and replacement | Stop 回收 Provider、guardian 和 stdio。派发后强杀时报告结果未知，夹具记录一次派发，旧进程全部退出。随后的换版先回收旧代，再按需启动新代并成功调用。两个版本使用同一 release 二进制及不同的验证 manifest revision。禁用写盘后重启仍拒绝启动与派发。/ Stop reaped the provider, guardian and stdio process. A forced kill after dispatch produced an unknown outcome with a single dispatch in the fixture trace, and the old tree exited. Switching to a different verified manifest revision retired the incumbent before the next invocation. Both revisions used the same release binary. Persisted disablement survived restart. |
| 插件与 Memory / Plugins and Memory | 插件三次按需初始化并完整回收。项目与全局视图的首轮工具快照分离，禁用的项目实例未暴露工具。Memory 正常检索路径实际调用一次已绑定插件。/ The plugin initialized on demand three times and reaped its processes. Project and global first-turn tool views were isolated, with no tool from the disabled project instance. The production Memory retrieval hook invoked the bound plugin once. |
| Streamable HTTP 与 OAuth / Streamable HTTP and OAuth | 私有网络中的 Core 刷新一次凭据并写回，工具结果经 SSE 帧返回。存储签发方不匹配时刷新请求为零，工具未发布，停止完成。/ In a private network, Core refreshed and persisted the credential once and the tool reply arrived in an SSE frame. An issuer mismatch produced zero refresh requests, no tool publication and a completed stop. |

首轮组合脚本把已存在的输出目录传给要求新建目录的 OAuth 夹具。上表的 OAuth 结果来自使用相同 release 产物、独立新目录的运行。/ The first combined wrapper passed an existing directory to the OAuth fixture, which requires a fresh directory. The OAuth row reports the separate successful run of the same release artifacts in a fresh directory.

| Release 产物 / Release artifact | SHA-256 |
| --- | --- |
| 基线 Gateway / Baseline Gateway | `24fc6de32175d22bec6eb16731e69dbfbc1c16cd60a96644848c150f916b6116` |
| 候选 Gateway / Candidate Gateway | `97e82b1e5b57bc768f0a01da2e347189819f73049a3211ea6208871db7b92e42` |
| MCP Provider | `95dd3c23080fd571f484ae0d8d68970c08bf97cddec5cb4541b76f1f1577ef29` |

### 进程内存 / Process memory

以下为三轮独立启动的逐轮配对差值，单位 KiB。差值为候选减基线，中位数取三个配对值。候选用于两组冷态对照的都是同一个启用 stdio 定义的冷启动场景。/ These are paired candidate-minus-baseline deltas in KiB from three independent boots. The median is computed across the three paired deltas. Both cold comparisons use the configured candidate cold boot.

| 阶段 / Phase | Gateway 三轮差值 / Gateway deltas | Gateway 中位差值 / Median | 整树三轮差值 / Tree deltas | 整树中位差值 / Median |
| --- | ---: | ---: | ---: | ---: |
| 同配置冷启动 / Matched configured boot | +679, −1,080, +72 | +72 | −11,515, −13,287, −12,139 | −12,139 |
| 对照无定义基线 / Compared with unconfigured baseline | +2,273, +1,678, +1,403 | +1,678 | +2,273, +1,678, +1,403 | +1,678 |
| 使用中 / Active | −225, +3,093, +17,924 | +3,093 | +6,267, +9,580, +24,433 | +9,580 |
| 停止后 / Stopped | +352, +3,634, +18,644 | +3,634 | +352, +3,634, +18,644 | +3,634 |

每轮启动和停止后，候选均无 Provider、guardian 或 stdio 进程。和会预启动 stdio 的同配置基线相比，候选冷启动的整树 PSS 中位数降低 11.85 MiB，Gateway 自身的中位差值为 +0.07 MiB。活跃整树的中位差值为 +9.36 MiB，停止后为 +3.55 MiB，且活跃和停止阶段的轮间差异较大。/ The candidate had zero provider, guardian or stdio processes after cold boot and after stop in all three runs. Compared with the configured baseline that started stdio eagerly, the cold tree median delta was −11.85 MiB and the Gateway median delta was +0.07 MiB. The median tree deltas were +9.36 MiB active and +3.55 MiB stopped, with wider variation in those two phases.

## 实施边界 / Implementation boundary

子 Agent 的注册 MCP 引用仍受既有作用域约束。内联 stdio 命令经真实入口拒绝，因为现有父运行授权没有绑定该命令、参数、环境和子 Agent 的可验证执行许可。macOS 在已接纳 stdio 后若缺少关闭回执，会保留清理未确认状态并拒绝重启。原生 macOS、Windows 和 PowerShell 安装需要实际平台结果。

Registered child-agent MCP references retain their existing scope. The production entry refuses inline stdio because the current parent-run authority lacks a verifiable execution grant for that exact command, arguments, environment and child. On macOS, a missing shutdown receipt after admitting stdio leaves cleanup unconfirmed and blocks restart. Native macOS, Windows and PowerShell installation require native execution evidence.
