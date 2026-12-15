# 会话任务与 Workflow 调度设计 / Session tasks and Workflow scheduling

2026-12-15 · `02cd0daac0` · 已批准 / Approved · [实施计划 / Implementation plan](../plans/2026-12-15-workflow-orchestration.md)

## 用户能控制什么 / User control

多步工作需要进度和依赖。模型可以直接建 Tasks，也能并行调用普通 Subagents。只有用户明确要求工作流时，Core 才允许 Workflow 创建集群。每次集群运行归发起它的主会话。Panel 团队群聊中的每名注册 Agent 保留自己的记忆。

The model can track multi-step work with Tasks and call ordinary Subagents in parallel. Core admits a Workflow cluster only on an explicit user request. The initiating conversation owns the run. Each registered agent in Panel Team Chat keeps its own memory.

已确认的选择是普通并行请求直接走 Subagents，共享 Tasks 存储并分开调度，步骤审核交给主会话代理或用户。用户已撤回新增 Research 的要求。下文的命令语法、授权绑定、迁移、归档和实验细节已随本设计获批。

Confirmed choices cover ordinary parallel requests, shared Tasks with separate schedulers, and step review by the parent agent or user. The user withdrew the Research request. Command syntax, admission binding, migration, archival, and experiments below were approved with this design.

| 用户输入 / User input | 行为 / Behavior |
|---|---|
| 帮我分三步处理 / Handle this in three steps | 模型可直接创建、更新会话任务。The model can manage session tasks immediately. |
| 派三个子代理并行检查 / Send three subagents in parallel | 普通 Subagents，可配合 Tasks。Use ordinary Subagents with optional Tasks. |
| 用工作流并行检查这三个模块 / Use a workflow to inspect these modules | 本轮可发起一次 Workflow，无需先建 Team。Allow one run this turn without a team. |
| `/workflow` | 显示用法、模板和本会话运行，空命令无执行副作用。Show usage, templates, and session runs. |
| `/workflow run <name> [input]` | 按已保存模板启动，沿用参数校验。Start a saved template with validated inputs. |
| `/workflow <request>` | 对非保留操作名，把余下文字交给模型规划本次运行。Use free text outside reserved verbs to plan one run. |
| 解释 Workflow，别运行 / Explain Workflow without running it | 无启动授权。Do not authorize a run. |

本设计不新增会话模式、报告产品、跨会话资料库或独立团队界面。保留普通委派、现有团队功能、旧运行的控制和查询、模板导入导出及审批。独立的 Persona 圆桌与 Panel 团队保持原有区分。

Scope excludes new session modes, reports, shared research libraries, and a new team UI. Preserve ordinary delegation, team features, historical controls and queries, template interchange, and proposal review. Keep Persona Roundtable separate from Team Chat.

## 现状与依据 / Current behavior and evidence

- [工具参数](../../../src/builtin_tools/workflow_tool/workflow_sub/dto.rs)中的 `Run` 要求 `team_id`。[运行入口](../../../src/builtin_tools/workflow_tool.rs)检查名册，再调用 [materialize](../../../src/workflow/compile.rs)。`Run` requires a team and checks its roster before materialization.
- [团队调度器](../../../src/teams/dispatcher/schedule/mod.rs)按 Pending 扫描，执行前检查权限。[任务存储](../../../src/tasks/coordination/mod.rs)已有依赖、领取凭据、尝试和结算。The team scheduler scans pending work. The store already owns dependencies, claims, attempts, and settlement.
- [子代理执行](../../../src/agents/subagent_spawner/mod.rs)建立子会话，父会话收到 `SubagentReturned` 摘要。[委派记忆](../../../src/a2a/sub_agent.rs)记录提示和摘要。[群聊](../../../src/teams/broadcast/mod.rs)按成员和团队建立会话。Children have session keys. The parent delegation record contains a prompt and summary. Team Chat keys each conversation by member and team.
- [Loop 调用方](../../../src/looping/workflow.rs)也能按模板和阶段列表发起有序运行。[协调存储](../../../src/tasks/coordination/store/crud.rs)现有批量创建校验要求团队和线性依赖，普通 `materialize` 逐项写入。Loop can also start ordered runs. Existing atomic creation requires a team and linear edges. General graphs currently materialize one task at a time.
- [定位文档 §4.3](../../reference/FEATURE_LOCATOR.md) 省略了无损互转条件。[导出器](../../../src/workflow/interop/export.rs)保留内嵌清单。移除清单后，部分汇合与跨层依赖可能变化。Lossless re-import relies on the embedded manifest. Body-only export can change dependency edges.

五份参考快照均已对照 Git 提交核验。`pi` 的七个 Windows 脚本仅换行符不同。图谱由 `graphify extract --code-only --no-cluster` 生成，用于定位，行为依据来自源码。下表不是运行时测量。

Verified all five snapshots against Git objects. Seven Windows scripts in `pi` differ only in line endings. Code graphs locate symbols. The table records source inspection, without runtime measurements.

| 参考快照 / Snapshot | 可采用的机制与限制 / Mechanism and limit |
|---|---|
| `pi` `8d91521bf5` | `packages/coding-agent/src/core/extensions/loader.ts:300,314` 分别注册命令与工具。Separate command and model entry points. |
| `pi-dynamic-workflows` `31b2aca0f1` | `src/workflow-tool.ts:57,76` 通过提示限制启动，`src/workflow.ts:101–184` 并行汇合。Use parallel joins. A prompt alone cannot enforce user provenance. |
| `pi-tasks` `c820715be1` | `src/index.ts:394,1225` 分开创建与执行，主动停止也标为完成。Separate creation from execution. Keep cancellation distinct from success in Aleph. |
| `rpiv-mono` `7c669d0837` | `packages/rpiv-todo/state/state-reducer.ts:211`、`state/replay.ts:62` 校验依赖，按分支恢复。Validate dependencies and restore session state. |
| `pi-subagents` `aaddb33d18` | `src/runs/shared/child-session.ts:639` 与 `src/shared/child-transcript.ts:102` 分离会话、记录和展示。Separate child execution history from inline output. Preserve full permitted content under the root owner. |

## 选择与对照 / Decision and alternatives

用户选定 A。Tasks 是基础设施，负责持久化和状态转换。Workflow 是独立调度能力。团队调度器继续管理团队工作。B 可减少重复的调度循环，但会让团队执行路径参与集群变化。其余三种仅作隔离实验，避免在产品中保留五套实现。

The user chose A. Tasks owns durable state and transitions. Workflow schedules clusters. The team scheduler owns team work. B could share more of the loop at the cost of changing team execution. Keep comparison variants isolated from production.

| 版本 / Variant | 实验差异 / Difference | 要检验的风险 / Risk to test |
|---|---|---|
| A | 同一存储，按归属分开调度 / Shared store, separate schedulers | 竞争领取与混入团队 / Cross-claim races |
| B | 同一循环，两类执行器 / Common loop, separate executors | 一个执行器拖慢另一方 / Interference |
| C | 独立运行表与任务同步 / Separate run state mirrored to Tasks | 中断后分歧 / Divergence after interruption |
| D | 内存编排，结果记入 Tasks / In-memory graph with task results | 重启后重复执行 / Duplicate dispatch after restart |
| E | 临时团队承载集群 / Temporary team adapter | 成员依赖、记忆误归属 / Roster and memory coupling |

## 启动权与生命周期 / Admission and lifetime

1. Rust Core 从真实用户输入取得主会话、用户、作用域、轮次和消息标识。命令由 Core 解析。自然语言使用已有模型决策路径，只判断当前用户原文是否明确要求启动工作流。否定、引用、举例、提问、普通并行和不确定结果均不给授权。识别模型可能误判，保留判定原因和回归语料。Core uses authenticated user input and its session, principal, scope, turn, and message identity. Parse commands in Core. Use the existing model decision path on the current user text alone for explicit requests. Denials, quotations, examples, questions, generic parallelism, and uncertainty grant nothing. Test classification errors and expose the reason.
2. 仅在需要启动时判定。自动唤醒、模型参数、工具回包、历史消息、子代理和团队成员不能签发授权。用 Core 私有类型绑定一次启动与具体请求。模型不能提交授权字段。Check on demand. Wakeups, tool results, past messages, model arguments, children, and team members cannot grant admission. A private Core type binds one launch to its request.
3. 编译前校验模板、输入、角色、依赖环、能力、权限和预算。自然语言临时计划也使用 `WorkflowDef`，按本次运行保存快照，避免污染用户模板。依赖方向和汇合规则沿用编译器。只有已获准的 Subagent 角色可作为新运行的执行者。Validate templates, inputs, roles, cycles, capabilities, authority, and budget first. Compile inline plans with the same `WorkflowDef`, snapshot them per run, and keep the template catalog unchanged. Reject unresolved roles before queuing.
4. 启动记录和任务图在一个事务中落库。同一用户消息重放相同请求返回原运行，替换计划则拒绝。新请求使用新消息标识。已接收的运行可以跨轮次继续，重启按原身份重新检查权限。Commit launch identity and graph together. Replay returns the same run for the same request. Reject changed plans under the same identity. Recheck authority on recovery.
5. 查询、暂停、取消仅限已授权的运行作用域。继续或重试要求用户指向原运行，沿用原计划。修改计划需要新启动。操作保留 `run_id`，多次运行时不能靠模板名猜测目标。Scope reads and controls to the original owner. Require user direction to resume or rerun failed steps. A changed plan requires a fresh launch. Require an unambiguous run identifier.

## 授权校验与重试 / Admission checks and retries

- 首次提交也验证。用户点名模板或参数时，Core 对照用户指定的名称、解析时的模板版本和输入，拒绝替换。自由描述由模型对照原请求检查目标与计划是否一致。无法确认时返回澄清请求。只把通过检查的规范计划摘要绑定到启动凭据。命令的未知操作、参数错误和缺参不降级为自由文本。Validate the first submission. Pin explicit template names, revisions, and inputs. For free text, compare the proposed objective and plan against the original request through the model. Ask for clarification on uncertainty. Bind the accepted plan digest. Never reinterpret invalid command syntax as execution permission.
- [Loop 控制入口](../../../src/looping/control.rs)的 `Registered` 和 `Stages` 新建请求走同一授权、编译和提交路径。`Attach` 只能观察有权访问的现有运行。保留已落库的旧运行，缺少原始用户授权的未投递旧计划暂停等待确认。Loop creation through `Registered` or `Stages` shares admission, compilation, and commit. `Attach` observes an authorized run. Preserve existing runs and pause undispatched legacy plans without evidence of user intent.
- `review` 由主会话代理或发起用户处理。禁止执行子代理自审。要求 `require_grounding` 的步骤必须提交可验证证据。明确要求用户回答或人工审批时，代理不得代答。The parent agent or initiating user handles review. A child cannot approve its own work. Enforce grounding requirements and reserve human gates for the user.
- 确定失败可按原 `max_retries` 和预算自动重试。耗尽后手动重跑需用户明确要求。执行结果未知时，普通恢复不能再投递。先按子运行标识核实，仍未知时允许取消或由用户明确接受重复风险后创建新尝试。拒绝旧尝试的迟到回执。Retry confirmed failures within the original budget. Manual reruns require user direction. An unknown outcome blocks ordinary resume. Reconcile by child ID. If unresolved, allow cancellation or a new attempt after explicit acceptance of duplicate risk. Reject stale results.

## Tasks 分配与恢复 / Task ownership and recovery

在现有协调任务上表达三种互斥归属。会话任务绑定主会话，由模型维护进度。Workflow 步骤绑定主会话、运行和步骤。团队任务绑定团队，保留成员授权。归属用受校验的类型和受约束列保存，不能经通用元数据更新修改。任务所有者、执行角色和记忆所有者分别表示。

Represent three exclusive task owners with typed, constrained storage. Session tasks track model-managed progress. Workflow steps bind root session, run, and step. Team tasks retain their team and membership checks. Generic metadata edits cannot change ownership. Keep task owner, execution role, and memory owner distinct.

- 扩展[存储迁移](../../../src/tasks/coordination/store/schema.rs)，保留历史标识与团队索引。先在内存校验完整图，生成稳定步骤 ID，再通过同一事务写入运行、任务与所有依赖。复用有序运行的请求摘要与重复提交保护，保留有序入口原有的线性限制。Extend the existing migration and preserve IDs and team indexes. Validate the graph before writing. Commit run, tasks, and edges atomically with stable step IDs. Reuse request digests and replay checks. Retain linear validation for ordered inputs.
- 读取、列表、等待、控制、依赖边、领取、恢复和事件投递都检查归属。普通 Tasks 无需启动调度器。两类调度器在查询和原子领取时都限定范围。流程内依赖不能跨运行。Scope reads, lists, waits, controls, edges, claims, recovery, and notifications. Ordinary task creation schedules nothing. Filter both selection and atomic claims. Reject cross-run dependency edges.
- 沿用 `CoordTaskStore` 的领取和结算凭据。只有当前尝试能提交结果。取消或失败不能解锁要求成功的下游。保留 `Agent`、`Clarify`、`Collect`、预算、超时、人工审批与汇合语义。Use existing claim and settlement checks. Reject stale results. Keep success dependencies blocked after failure or cancellation. Preserve clarification, collection, approvals, budgets, timeouts, and joins.
- Workflow 通过[现有子代理能力](../../reference/SUBAGENTS_CAPABILITY.md)运行，沿用代际检查、根会话并发上限、取消与可见性。持久化步骤与子运行关联后再投递。中断后先按稳定标识对账。结果未知且无法证明未执行时暂停并报告，禁止盲目重放。Dispatch through the Subagents Capability. Preserve generation checks, root concurrency, cancellation, and visibility. Persist the step-to-child association before dispatch. Reconcile by stable ID. Pause uncertain work when prior execution cannot be excluded.
- 升级时保留已有团队与旧团队 Workflow 的 ID、控制入口和历史执行路径，限定于已有运行。新启动不再要求团队。旧的显式团队参数不能静默改用临时子代理。迁移有可靠会话来源的普通任务。无法判断的记录保留原数据，禁止自动领取，提供受原权限约束的诊断。Preserve old team runs and controls under their original IDs. Limit legacy execution to those runs. Reject incompatible new requests with explicit team arguments and explain the replacement. Migrate attributable session tasks. Preserve ambiguous records without dispatch and surface a scoped diagnostic.

## 对话和记忆 / Conversation and memory

子代理仍有独立执行标识。Workflow 启动时固定主会话的记忆写入目标，沿用[项目和个人范围](../../../src/memory/project_scope.rs)。所有后代继承该目标。Panel 团队路径继续使用注册成员自身的身份和记忆，普通 Subagents 保留现有行为。仅共享角色名不共享记忆。

Preserve child execution IDs. Resolve the root conversation's memory destination using its personal or project scope at launch. Propagate it to every Workflow descendant. Team Chat keeps each registered member's identity and memory. Ordinary Subagents retain existing behavior. Matching role names never determine memory ownership.

- 在会话事件持久化边界捕获实际委派消息、可见模型回复、工具调用和结果、错误及取消前已产生的内容。按子会话顺序保存，保留父子、运行、步骤和尝试标识。排除重复的父历史、内部推理和不可保存的系统信息。保留既有脱敏、记忆关闭、删除和访问策略。Capture delegation messages, visible assistant replies, tool calls, results, and errors including partial work before cancellation. Preserve order per child and parent, run, step, and attempt links. Exclude inherited history, private reasoning, and restricted system data. Honor redaction, disabled memory, deletion, and access policy.
- 使用稳定事件标识和持久化写入进度，重复投递只写一次。长内容分段可重组，避免展示摘要截断归档。主聊天默认展示摘要和可追溯的子会话标识。复用现有记录，避免再写重复的委派摘要。Use stable event identities and durable write progress. Reassemble long records independently of inline limits. Show a summary and child reference in the parent. Avoid duplicate delegation summaries.
- 区分执行完成与记忆已写入。存储故障只重试归档，显示待写入或失败。关闭记忆时明确标记未保存，不做旁路持久化。删除后禁止迟到事件恢复内容。Track execution and archival independently. Retry failed writes without repeating work. Surface pending, failed, or policy-disabled storage. Never repopulate deleted memory from delayed events.

## 顺序与验收 / Sequence and acceptance

1. 固定基线，建立真实入口复现和五种可运行的调度对照。先查授权、领取竞争、记忆隔离与重启，再比较开销。Capture the baseline and run five isolated scheduler variants. Check authorization, claim races, isolation, and restarts before comparing cost.
2. 先接通任务归属和存储约束，再连入 Workflow 编译器与子代理运行时。接入记忆和控制，最后校对命令、客户端及文档。Wire storage ownership first, then compilation, Subagents, memory, controls, clients, and documentation.
3. 在同一 Core 上以关闭网络的 Desktop IPC 启动，启用 Gateway 后同时经 IPC 和配对 WebSocket 运行，再关闭网络验证 IPC。两端重放、跨会话查询、并发取消、进程中断、延迟结算都检查真实数据库及事件。Start with Desktop IPC and networking off. Enable Gateway, exercise IPC and paired WebSocket concurrently, disable networking, and verify IPC again. Inspect database records and events after replay, cross-session queries, cancellation, interruption, and delayed completion.
4. 在相同角色名、并发主会话、嵌套子代理、独特消息标记、长工具输出、失败、记忆关闭与删除场景检查归属。逐事件核对主库完整性和团队库隔离。检查无团队时可启动集群，团队群聊仍只调用已登记成员。Use unique event markers across same-named roles, concurrent roots, nested children, long outputs, failures, disabled memory, and deletion. Compare full root records and member isolation. Test clusters without teams and registered-only Team Chat.
5. 相同构建、输入图、并发上限、模型夹具和存储条件下交错运行。记录样本、失败、端到端耗时、尾延迟、吞吐和生产代码行数。分别报告旧版能执行的等价负载和新增行为。只在正确性过关后比较性能，百倍提速与减半为待检验目标。Interleave matched builds, graphs, concurrency limits, model fixtures, and storage. Report samples, failures, latency, tail latency, throughput, and production lines. Separate comparable legacy work from new coverage. Treat 100× speed and half the code as hypotheses.
6. 改动稳定后删除已迁移的新启动旧路径与重复实现，保留历史运行所需兼容代码。更新[功能定位](../../reference/FEATURE_LOCATOR.md)、[多代理系统](../../reference/MULTI_AGENT_SYSTEM.md)、[子代理能力](../../reference/SUBAGENTS_CAPABILITY.md)与相关路由。Remove superseded launch paths and duplicates while preserving historical controls. Update the linked references and routing.

实现者可选择具体索引、批量大小、内部类型名和调度唤醒方式。若实测否定 A 的正确性，记录反例并重新评审职责划分。允许实现细节随证据调整，禁止以性能换取越权启动、对话遗漏或记忆串写。

Builders choose indexes, batch sizes, internal names, and wakeup mechanics. Revisit the selected architecture if evidence disproves its correctness. Performance never excuses unintended starts, lost conversation events, or mixed ownership.
