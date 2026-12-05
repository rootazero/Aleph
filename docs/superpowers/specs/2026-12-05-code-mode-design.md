# Aleph Code Mode 重构设计 / Aleph Code Mode redesign

- 日期 / Date: 2026-12-05
- 基线 / Baseline: `605a0d10d`
- 分支 / Branch: `refactor/code-mode-session`

## 1. 目标 / Goals

用户可在 Panel 聊天中选择 Chat、Work、Code，也可在 Panel 和 TUI 用同一套 `/mode` 命令切换。Design 由并行任务实现，由 Core 注册后沿用同一路径。Code 下，模型可在一次调用中编排已授权的 Capability，并让不同模型在独立 worktree 中并行尝试同一任务，审阅候选 Diff 后应用所选结果。

Users can select Chat, Work, and Code in the Panel chat composer and switch modes with the same `/mode` command in Panel and TUI. Design comes from the parallel project and uses the same path once Core registers it. In Code, the model can compose authorized capabilities in one call, start workers on independent worktrees, inspect candidate diffs, and apply the selected result.

保留已有会话、模式配置、原生工具和工具授权。模式只影响工具呈现与使用指引。脚本和 Worker 的调度、任务拆分、结果取舍由模型或用户决定。`src/harness` 继续只负责已有轮次调度。外部可发现、可调用的操作通过 Capability 暴露。

Preserve existing sessions, mode settings, native tools, and their authorization. Mode governs presentation and guidance. The model or user chooses scripts, worker assignments, and candidates. Keep turn scheduling in the existing harness and expose composable operations as Capabilities.

## 2. 参考与方案 / References and approaches

| 方面 / Area | 源码证据 / Source evidence | Aleph 决策 / Aleph decision |
| --- | --- | --- |
| 模式 / Mode | [Aleph mode policy](../../../src/config/types/policies/session_mode.rs) already defines Chat, Work, and Code. The Panel chooser reads the Core catalog. TUI has a fixed mode list in help. | 从 Core 枚举生成同一目录，复用已有 session metadata、请求字段与写入入口。 / Derive one catalog from Core modes and reuse the existing session metadata, request field, and write path. |
| 编排 / Composition | Pi [Codemode docs](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/codemode.md) and `src/extensions/codemode/execute.ts` in that package show sandboxed scripts, scoped tool dispatch, and compact output. | 首选隔离 JavaScript，借鉴受限宿主接口。复用 Aleph 的目录、过滤、授权和真实工具调用。 / Prefer isolated JavaScript with a narrow host interface and reuse Aleph discovery, filtering, authorization, and dispatch. |
| 多 Worker / Workers | The reference Orca checkout has `src/cli/handlers/worktree-create-agent-launch.ts`, `src/cli/agent-launch-request.ts`, and `src/main/runtime/integrations/git/runtime-git-sync-commands.ts` for launch, operation identity, and explicit commit application. Aleph has worktree lifecycle and ACP adapters. | 用现有启动器和隔离 checkout 产出持久候选 Diff，再由独立的合入能力应用已选结果。 / Use existing launchers and isolated checkouts to produce durable candidate diffs, then apply the selected candidate through a separate capability. |

**已选 A，隔离脚本编排。** 脚本可以根据上一步的结果分支、组合和筛选，适合将多轮工具编排压缩到一次模型调用。成本包括运行时隔离、资源上限、子调用审计与取消测试。2026-12-05 用户确认 A。

**Selected A, isolated script composition.** Scripts can branch on intermediate results and combine or filter them, which can collapse several model and tool exchanges. The work includes runtime isolation, resource bounds, nested-call audit, and cancellation tests. The user selected A on 2026-12-05.

**备选 B，有界声明式批处理。** 固定的结构化依赖图容易校验，适合已知读操作。遇到结果驱动的分支，模型仍需额外往返。这条路线的运行时较小，表达能力较弱。

**Alternative B, bounded declarative batching.** A fixed structured dependency graph is easy to validate and fits known read operations. Result-driven branching still incurs additional model requests. This has a smaller runtime and lower expressiveness.

## 3. 会话模式与入口 / Session mode and entry points

- Core 从 `SessionMode` 生成 `config.get_tool_permissions` 中已有的 `mode` 和 `modes`，保持协议兼容。客户端只处理可见标签、回退显示和输入提示。沿用 `session_mode` 和已有 `mode` 请求字段。优先级仍为请求值、已保存会话值、Core 全局默认。 / Core derives the existing `mode` and `modes` catalog fields from `SessionMode` and preserves wire compatibility. Clients own labels, fallback display, and input hints. Keep `session_mode`, the existing request field, and request → session → global precedence.
- 两端把精确命中的 `/mode` 作为本地命令入口，展示当前模式和 Core 提供的选项。`/mode <id>` 选择模式，`/mode default` 清除会话覆盖。已有记录走 `sessions.patch`，成功后按已有会话加载路径确认。无记录时保存当前会话草稿选择，首个实际请求提交给 Core，由 Core 校验。其余命令继续走各自现有路径。 / Both clients handle the exact `/mode` command, display the current value and Core's options, select via `/mode <id>`, and clear the override via `/mode default`. An existing record uses `sessions.patch` and the existing reload path to confirm success. A new conversation carries the draft choice on the first real request for Core to validate. Other commands follow the existing paths.
- 选择器和斜杠命令共用各端已有的模式更新逻辑。失败时保留原值、输入和可重试错误。晚到响应按会话键丢弃。运行中模式以当前 turn 快照为准，客户端继续使用既有会话设置的可用状态。初始测试覆盖未知模式、显式默认、回到旧会话、重新连接和跨端读回。 / Share the existing mode update logic between picker and slash on each client. Preserve the original choice, user input, and actionable error on failure. Reject stale responses by session key. The active turn uses its snapshot and the clients reuse their current session-setting admission state. Cover unknown modes, explicit default, old sessions, reconnect, and read-back across clients.

## 4. 编排执行 / Composition runtime

- `codemode` 通过现有 Capability 注册和发现。脚本只拿到当前 turn 的工具清单投影和显式绑定，按公开 Capability ID 查找或调用。运行前复用当前权限信息生成目录，每次实际调用重新经过现有会话级执行门禁。`code_exec` 继续承担已有语言与 Shell 执行。 / Register and discover `codemode` through the existing Capability path. The script sees the current turn's scoped tool catalog and explicit bindings, with lookup and dispatch by canonical Capability ID. Reuse current authorization data for discovery and check every actual call through the session-scoped execution path. `code_exec` continues to handle existing language and shell execution.
- 优先验证能嵌入 Rust 的 QuickJS 方案。脚本运行时只提供受控工具绑定和有界结果输出。验证独立 runtime 实例、内存和执行时间上限、输出字节数与调用次数上限、超时中断，以及支持的平台。运行时选型与默认上限由实施者根据针对性实验确定并写进计划。保留模型可见的失败原因。 / Evaluate a Rust-embeddable QuickJS option first. Provide scoped tool bindings and bounded output. Prove isolated instances, limits on memory, execution time, output bytes, and call count, interruptibility, and supported targets. The builder selects the runtime and default bounds from focused experiments and records them in the plan. Surface actionable failures to the model.
- 父调用与子调用使用同一个 turn 范围，子调用有独立身份，纳入已有审计与重放账本。取消、超时或脚本结束时停止接纳子调用，并让仍在运行的调用沿原取消机制退出。禁止脚本递归调用 `codemode`。子调用失败按实际状态返回，已完成的副作用仍有记录。脚本运行没有隐式重试，恢复时沿用 Core 的既有执行语义。 / Parent and child calls share a turn scope, and each child has its own identity in the existing audit and replay journal. Cancellation, timeout, or script completion closes admission to new calls and cancels outstanding calls through their normal mechanism. Block recursive `codemode` calls. Return the real status of failed children and retain records of completed side effects. Script runs have no implicit retries and follow Core's existing recovery semantics.
- 脚本先跑确定性的读与检查用例，再验证确有写权限的调用也遵循原有审批、任务隔离和工作目录约束。脚本可以显式请求并发，每次调用仍由现有执行器决定是否可以并行；修改同一个工作区时保持可解释的顺序。 / Start with deterministic read and check workloads, then verify authorized mutations honor existing approvals, task isolation, and working-directory rules. Scripts can request concurrency, subject to normal execution constraints. Preserve an auditable order for writes to the same workspace.

## 5. Worker 候选与合入 / Worker candidates and application

1. 复用现有 subagent 与 ACP 启动路径。在扇出前由 Core 解析一次可信仓库的基线 OID，每个 Worker 从该 OID 创建独立 checkout，并绑定显式模型或已配置的 harness。分支在两次启动之间移动时，本批 Worker 仍使用同一个 OID。外部 CLI 通过 Core 已配置的 ACP 路径启动并沿用其权限约束。重试使用原始操作身份，调用结果未知时优先读回状态。 / Reuse subagent and ACP launch paths. Core resolves the trusted repository's base OID once before fan-out, and each worker starts from that OID in its own checkout with an explicit model or configured harness. Moving the branch between launches leaves the batch on the same OID. Launch external CLIs through Core's configured ACP path with its existing authorization. Retries retain their operation identity and read back status when the launch outcome is unknown. [Worktree lifecycle](../../../src/sandbox/worktree.rs)
2. Worker 完成后，在清理 checkout 前通过现有 Artifact Store 保存不可变候选。候选包含仓库及基线身份、Worker 与 run 身份、完成状态、可审阅的 Git Diff 和现有验证输出的引用。采集包括已提交、已跟踪和新增的非忽略文件。完整 Diff 保存成功后才将候选标为可应用。空 Diff、取消、失败、超出单件大小限制、写入失败和后续会话淘汰各有可区分的状态。超限和淘汰沿用已有存储上限，用户或模型可根据实际错误重跑较小任务。 / Before checkout cleanup, save an immutable candidate through the existing Artifact Store. Store repository and base identity, worker and run identity, completion status, a reviewable Git diff, and references to available verification evidence. Capture committed, tracked, and newly added non-ignored files. A candidate becomes applicable only after its complete diff is published. Report empty diffs, cancellation, failures, the per-artifact size limit, publication errors, and later session eviction distinctly. Keep existing storage bounds and let the model or user retry a smaller task when appropriate. [Artifact limits and publication](../../../src/artifacts/store.rs)
3. 合入消费显式的候选 ID 和目标 checkout，按 Core 权限校验作用域和写入。目标仓库须与候选一致，目标 HEAD 须等于候选基线，工作区须干净。Diff 应用检查与写入在同一目标的 Aleph 互斥边界，写入前再次校验 Git 状态。重复请求能读回已应用结果。漂移、冲突和取消后保留候选供模型恢复。合入范围是目标 checkout，发布继续走现有流程。 / Application consumes an explicit candidate ID and target checkout under Core's scope and write checks. Require the candidate repository, a target HEAD equal to the candidate base, and a clean worktree. Check applicability and write under a per-target Aleph exclusion boundary, rechecking Git state before writing. A retry can read back a completed application. Preserve the candidate after drift, conflict, or cancellation. Application targets the checkout, and publication follows the existing workflow.

## 6. 实施顺序与验收 / Delivery and acceptance

| 顺序 / Order | 可验证结果 / Checkable result |
| --- | --- |
| 1. 入口和模式 / Entry points and modes | 面板菜单与两端 `/mode` 对同一会话读回相同模式。首轮、已有会话、默认与失败均走真实 RPC。删除客户端写死的模式选项。 / Picker and both slash clients read back the same mode. Exercise first-turn, existing-session, default, and failed updates through real RPC. Remove duplicated hard-coded mode choices. |
| 2. 编排 / Composition | 用真实 Capability 测串行依赖、受控并发、授权拒绝、脚本限额、取消和审计。Chat、Work 及 `code_exec` 的现有路径有回归验证。 / Test dependencies, bounded concurrency, authorization denial, script limits, cancellation, and audit with real capabilities. Verify the existing Chat, Work, and `code_exec` paths. |
| 3. 多 Worker / Multiple workers | 临时 Git 仓库内启动两个候选，在两次启动之间移动分支，检查共享基线和独立修改。审阅两份 Diff 并应用一个。覆盖冲突、脏 checkout、HEAD 漂移、产物超限或淘汰以及重复请求，检查工作区与产物状态。 / Start two candidates in a temporary Git repo and move the branch between launches. Verify the shared base and isolated changes, inspect both diffs, and apply one. Test conflict, dirty checkout, HEAD drift, artifact limits or eviction, and retry with workspace and artifact state checks. |
| 4. 性能和文档 / Performance and docs | 至少五轮交替运行等价的原生工具与脚本编排任务，先校验产物，再对比模型请求数、实际请求体积、耗时和固定范围源码行数。区分本地执行与供应商往返，报告中位数及范围，并说明瓶颈。校对 Feature Locator §5.16 与 Mode System。 / Run at least five alternating trials of equivalent native and composed tasks. Verify outputs before comparing model requests, actual request bytes, elapsed time, and source lines within a fixed file set. Separate local execution from provider round trips and report medians, ranges, and limiting factors. Update Feature Locator §5.16 and Mode System. |

现有基线为 TUI 斜杠解析 20 项通过，命令测试 62 项通过、1 项忽略。Core 测试构建被 `SIGKILL` 终止，Panel 基线按用户要求停止。高内存构建维持停止状态，当前用源码与轻量检查推进设计。性能提升 100 倍、相关代码减半是目标，结果以可复跑的数据为准。

The existing baseline records 20 passing TUI slash tests and 62 passing command tests with one ignored. The Core test build ended with `SIGKILL`, and the Panel baseline was stopped at the user's request. High-memory builds remain stopped during source review and lightweight design checks. The 100× speed and 50% related code reduction goals depend on reproducible measurements.
