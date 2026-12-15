# 工作流编排实施计划

> 执行者使用 `superpowers:subagent-driven-development` 或 `superpowers:executing-plans` 逐项实施，用复选框 `- [ ]` 跟踪进度。

**目标** 让模型自主跟踪多步任务，让用户决定何时启动集群，并把集群对话完整写回主会话。

**架构** Rust Core 统一授权，协调库按归属隔离领取。Workflow 通过现有 Subagents 能力派发，团队继续调用注册成员。

**技术栈** Rust、Tokio、SQLite、Aleph Capability、TSX、Python、Desktop IPC 和 WebSocket。

**设计依据** [已批准设计](../specs/2026-12-15-workflow-orchestration-design.md) · `0c407420cc` · 产品基线 `02cd0daac0`。

## 全局约束

- 仅在 `.worktrees/` 下隔离的任务分支提交。主执行者负责集成、验收与复查。不改动或合入 `main`，不推送，不操作独立的 Research 工作树。
- 先串接存储、编译器、Capability、会话事件和记忆接口。复用授权、预算、脱敏与删除策略。无新模式或独立团队 UI。使用 DeepSeek 时只选 Flash 系列。
- 先验证正确性。A 若违反硬约束，保留反例并复审。基准检验 100× 及生产代码减半，禁止用缺失功能换成绩。如实报告实测比例。
- 每步限路径提交。用 `git diff --cached --check` 核对暂存差异，再执行 `git commit -m "…" -- <task paths>`。日志、数据库和生成的图谱不入库。

## 重点反例

1. 同一角色、两个会话、伪造元数据时，跨界读写和领取都失败。
2. 命令缺参或第一份计划替换输入时零落库。
3. 投递后进程中断，取消与迟到成功竞争，不能重复执行或解锁下游。
4. 长工具结果在多字节边界断开，写入后崩溃，删除后再重放。
5. 原模板变更、旧记录缺来源、重启降权时不能偷偷换计划或成员。

## 文件与分工

| 负责范围 | 路径与职责 |
| --- | --- |
| 主执行者 | `qa/` 真实入口与基线，`src/tasks/coordination/` 存储，`src/workflow/` 集成、调度和恢复。 |
| 独立交付 | 基线与五版分开并行。任务 2 与 3 同步开展，任务 5 与 7 在归属和投递接口固定后分树并行。各自只写负责的文件。 |
| 交接 | 主执行者先确定共享类型和模块导出，再合入独立提交。核对失败用例、变更和通过记录，独立审阅授权、记忆与整条分支。 |

以下均用仓库相对路径。新 Rust 文件由同目录模块声明。Rust 单测与实现同文件，另列测试文件时除外。未特别说明时，`Result<T>` 指 `crate::error::Result<T>`。证据保存在 `.superpowers/workflow/`。本机 Python 命令用 `uv run --offline --no-project --with websockets python`。测试使用私有的 `HOME` 和 `ALEPH_HOME`、固定工具链和独立构建目录。每个定向测试名都要实际命中，零匹配视为验证失败。

### 任务 1 · 复现与五版对照

**文件** 新建 `qa/workflow_dual.py`、`qa/workflow_variants.py`、`qa/test_workflow_variants.py`。复用 `qa/auto_mode_dual.py`、`qa/team_coordination/workflow_probe.rs`。

**接口** `python qa/workflow_dual.py SERVER OUTPUT [--baseline]` 和 `python qa/workflow_variants.py OUTPUT` 逐次写入 JSONL，记录随机种子、版本、图、尝试、事件、归属、耗时（纳秒）和结果。

- [ ] 编写 `test_restart_after_send`，断言 `self.assertEqual(sent_ids.count(child_id), 1)`，再编写 `test_no_team`，断言 `self.assertEqual(member_writes, [])`。同一故障序列驱动五版。
- [ ] 在基线隔离树运行 `cargo build -p alephcore --release --bin aleph-server`，使用生成的二进制执行新驱动。保留缺团队或命令失败的记录，并确认旧模板能执行。在适配器实现前运行 `python -m unittest discover -s qa -p test_workflow_variants.py`，确认因缺少适配器而失败。
- [ ] 用 SQLite 实作五版对照。A 分开领取，B 共享循环、分开执行，C 将运行台账同步到任务表，D 只在内存保留图、持久化结果，E 借助临时团队。逐版实测事务、受限并发、慢团队、写入中断和重启，不写死结果。调度实验和 Rust 产品测量分栏。
- [ ] 重跑单测与五版命令。验证能发现注入的重复和泄漏，记录各版失败。只对正确性通过的版本计时。核实 A 无越权、重复和串写。
- [ ] 提交复现工作流边界并比较五种调度方案的变更。

### 任务 2 · 任务归属与原子领取

**文件** 新建 `src/tasks/coordination/scope.rs`。修改 `src/tasks/coordination/mod.rs`、`src/tasks/coordination/store/{mod,schema,row_decode,crud,deps,settlement,runs,tests}.rs`、`src/builtin_tools/task_manage/{create,list,update,wait}.rs`、`src/teams/dispatcher/schedule/{mod,select}.rs`、`src/teams/dispatcher/{clarify,handoff}.rs`、`src/builtin_tools/team/task_submit.rs`、`src/gateway/handlers/teams/tests.rs`、`tests/teams_kanban_e2e.rs`、`qa/team_coordination/store_probe/src/experiment.rs`、`src/looping/task_events.rs`、`src/gateway/{event_visibility,event_emitter/team_fanout}.rs`。

**接口** `TaskScope::{Session { root: String }, Workflow { root: String, run: String, step: String }, Team { team: String }, Unattributed}`。`CoordTask` 的归属不可更改。用异步接口 `CoordTaskStore::claim_scoped(&self, scope: &TaskScope, selected: &CoordTask, claim: ScheduledClaim) -> Result<Option<ClaimedTask>>` 取代无归属校验的领取入口，沿用原凭据。

- [ ] 编写 `scope_race`、`scope_migration_twice`、`scope_visibility`。升级后重新打开数据库，断言 `assert_eq!(unattributed_claims, 0)`，原标识不变。工作流步骤应满足 `assert_eq!((team_claims, workflow_claims, session_claims), (0, 1, 0))`，外部会话应满足 `assert!(foreign_rows.is_empty() && foreign_events.is_empty())`。覆盖元数据篡改、跨运行依赖、等待和恢复。
- [ ] 运行 `cargo test -p alephcore --lib scope_`，记录越界选择或缺失类型。
- [ ] 迁移并约束列组合，保留团队及历史运行标识与索引。仅可信来源可回填会话。未知行保留、按原权限诊断、禁止调度。查询和事务领取都核对持久化归属。区分归属、执行角色和记忆身份。投影前按归属限制操作与事件。会话任务只跟踪进度。
- [ ] 重跑定向测试及 `cargo test -p alephcore --lib coordination`、`cargo test -p alephcore --lib task_manage`。确认两次迁移后旧标识不变，无跨界影响或重复领取。
- [ ] 提交隔离协调任务归属和领取的变更。

### 任务 3 · 用户意图与首次计划

**文件** 新建 `src/workflow/admission.rs`。修改 `src/gateway/handlers/{agent,chat}.rs`、`src/gateway/execution_engine/{mod,execute,slash_command}.rs`、`src/tools/turn_context.rs`、`src/builtin_tools/workflow_tool.rs`、`src/builtin_tools/workflow_tool/workflow_sub/dto.rs`。

**接口** `parse_command(text: &str) -> Result<Option<WorkflowCommand>>` 区分帮助、模板启动和自由请求。`UserTurn` 只由 Core 创建，包含主体、根会话、作用域、轮次、消息标识和原文。`async fn admit(turn: &UserTurn, proposal: &LaunchPlan, provider: Option<&dyn AiProvider>) -> Result<AdmittedLaunch>`。`LaunchPlan` 持有工作流定义、版本、输入和有序标记。`AdmittedLaunch` 字段私有，不允许反序列化或由工具构造。

- [ ] 编写 `admission_denials` 和 `admission_first_plan`。否定、引用、示例、提问、普通并行、保留操作格式错误、输入替换、历史消息、子代理、团队、唤醒与工具输入均应满足 `assert_eq!(launch_count, 0)`。帮助和非启动轮次应满足 `assert_eq!(planner_calls, 0)`。逐项记录中英文正反例。
- [ ] 运行 `cargo test -p alephcore --lib admission_`，记录准入缺失或未授权执行的失败输出。
- [ ] 从已认证的当前用户消息取得持久标识。缺失时 Core 在受理时分配并返回，重试绑定原主体、根会话与原文。不得用 JSON-RPC 请求号、模型输入或可变元数据授权。解析 `/workflow`、`/workflow run <name> [input]` 与 `/workflow <request>`。保留既有操作名，拒绝错误语法。帮助列出用法、模板与本会话运行。固定模板输入和版本。按需用模型核对意图和计划，不明确时请求澄清。一次请求绑定一个规范摘要，记录原因时不泄露原文。旧团队参数返回迁移说明。
- [ ] 重跑并断言 `assert_eq!(explicit_launches, 1)`，被拒请求均未启动。检查模型无回复和格式错误，区分脚本与真实模型证据。
- [ ] 提交启动意图与首次计划校验的变更。

### 任务 4 · 一次提交全图

**文件** 新建 `src/tasks/coordination/store/launch.rs`。修改 `src/workflow/{compile,def,mod}.rs`、`src/tasks/coordination/{mod,store/mod,store/schema,store/crud}.rs`、`shared/protocol/src/loop_wakeups.rs`、`src/builtin_tools/loop_manage.rs`、`src/looping/{control,types,workflow,task_events}.rs`、`src/builtin_tools/workflow_tool.rs`、`src/executor/builtin_registry/builder/constructor/coord_team_tools.rs`。另测 `tests/loop_wakeups_gateway.rs`。

**接口** `compile_launch(launch: AdmittedLaunch) -> Result<CompiledLaunch>` 携带不可变授权、已验证快照、任务和依赖边。异步调用 `CoordTaskStore::commit_launch(&self, graph: &CompiledLaunch) -> Result<MaterializedWorkflow>`，沿用任务 2、3 的约束，保留原返回的运行和任务标识。

- [ ] 编写 `launch_rollback`、`launch_concurrent_replay` 和 `launch_loop_equivalence`。解析后替换模板，已有运行应满足 `assert_eq!(stored_revision, admitted_revision)`。最后一条依赖失败时断言 `assert_eq!((runs, tasks, edges), (0, 0, 0))`。并发同一请求时断言 `assert_eq!(left.run_id, right.run_id)`。拒绝同消息替换图。另测模板变更和跨会话挂接。
- [ ] 运行 `cargo test -p alephcore --lib launch_`，记录缺失事务或部分落库的失败证据。
- [ ] 复用拓扑、变量、策略、步骤参数与线性验证。提交前检查角色、权限、能力、依赖环和预算。原子写入快照、稳定步骤标识和所有边。临时计划不写模板。重放按作用域、主体、主会话和原消息核验计划摘要。工具、注册模板和阶段列表共用一个入口。将 `LoopTrigger::Workflow.team_id`、`Cadence::Workflow.team_id`、`WorkflowWatch.team_id` 改为 `Option<String>`，省略空字段，历史字符串解码为 `Some`。新启动拒绝显式团队。挂接只观察有权访问的会话或旧团队运行。旧未投递计划缺授权就暂停。
- [ ] 重跑并执行 `cargo test -p alephcore --lib workflow` 和 `cargo test -p alephcore --test loop_wakeups_gateway`。验证无孤行、旧查询行为不变、无团队也能建图。
- [ ] 提交在一个事务中创建完整任务图的变更。

### 任务 5 · 派发与崩溃恢复

**文件** 新建 `src/workflow/scheduler.rs`、`src/tasks/coordination/store/dispatch.rs`。修改 `src/gateway/execution_engine/run_loop/inner.rs`、`src/gateway/subagents/mod.rs`、`src/agents/subagent_tool/{spawn,recovery}.rs`、`src/bin/aleph-server/commands/start/builder/agent_init/{mod,coord_stores}.rs`、`src/tasks/coordination/store/mod.rs`。

**接口** 异步 `WorkflowScheduler::tick(&self) -> Result<usize>` 使用任务 2、4 的结果。`DispatchRef` 存根会话、运行、步骤、尝试、父会话和规范 UUID。异步 `WorkflowScheduler::reconcile(&self, dispatch: &DispatchRef) -> Result<DispatchState>` 区分确认未发、执行中、已结算和未知。先记录关联再投递。

- [ ] 编写 `scheduler_crash_windows`、`scheduler_revoked_generation`、`scheduler_nested_limit`。重启时撤权，断言 `assert_eq!(post_revocation_sends, 0)`。在投递前后中断进程，断言 `assert_eq!(sends_after_unknown, 0)` 和 `assert!(peak <= root_limit)`。换装后未授权调用数为零。验证两个调度器并发抢同一行。
- [ ] 运行 `cargo test -p alephcore --lib scheduler_`，记录调度器缺失或重复投递的失败。
- [ ] 用提交后通知和启动扫描驱动独立调度，检查权限、依赖、模式、预算和超时。从 `launch_native_loop_batch_item` 经 Subagents 准入到 `launch_supervised` 共用原生授权。对外调用前记录尝试，按标识核对子会话事件和跟踪记录，不能依赖摘要。投递未知时暂停并报告。保留根会话并发限制、代际检查、取消、可见性和结算凭据。普通委派和注册团队不改路径。
- [ ] 重跑并执行 `cargo test -p aleph-subagents-provider -p aleph-subagents-provider-ipc` 和 `cargo test -p alephcore --lib subagent`。核对派发台账，每次确认的尝试只发一次，撤权后不执行，集群不查成员名册。
- [ ] 提交子代理派发与运行恢复的变更。

### 任务 6 · 审核、控制与旧运行

**文件** 新建 `src/workflow/control.rs`。修改 `src/workflow/{scheduler,clarify,collect,budget}.rs`、`src/builtin_tools/{workflow_tool,team/workflow_step,team/task_review,team/task_control}.rs`、`src/tasks/coordination/store/{runs,workflow_settlement}.rs`、`src/looping/workflow.rs`。

**接口** `async fn control(actor: &WorkflowActor, run_id: &str, action: WorkflowAction, store: &dyn CoordTaskStore) -> Result<MaterializedWorkflow>`。角色和重试许可来自已验证调用方。使用任务 5 的 `DispatchState` 和现有的 `TaskControl`、`TaskReviewDecision`、`WorkflowRunBudget`。

- [ ] 编写 `control_review_matrix`、`control_cancel_late_success`、`control_unknown_retry` 和 `control_legacy_run`。设置 `max_retries = 1`，预算内断言 `assert_eq!(confirmed_attempts, 2)`，未接受重复风险时断言 `assert_eq!(unknown_attempts, 1)`，取消后断言 `assert_eq!(success_edge_starts, 0)`。覆盖旧标识、同名多运行、无证据审核、自审和明确人工门槛。
- [ ] 运行 `cargo test -p alephcore --lib control_`，记录调用者校验缺失或重试错误。
- [ ] 按原授权范围读写，主会话代理或用户审核，明确人工只等人。核验 `require_grounding` 的证据。继续和手动重试需用户指令，结果未知时还需明确接受重复风险。保留原运行和尝试约束。拒绝旧回执。复用代理、澄清、收集、超时、预算、部分汇合与审批语义。保留按旧标识控制和恢复的权限校验。只有显式容错可放宽成功依赖，换计划要重新授权。
- [ ] 重跑并执行 `cargo test -p alephcore --lib teams` 和 `cargo test -p alephcore --lib looping`。核实审核矩阵、重试、汇合与通知。对比旧运行升级前后结果。
- [ ] 提交约束审核、恢复与重试的变更。

### 任务 7 · 后代会话与记忆

**文件** 新建 `src/workflow/archive.rs`、`src/tasks/coordination/store/archive.rs`。修改 `src/agents/{runtime,subagent_spawner/mod,subagent_tool/spawn}.rs`、`src/session/in_process.rs`、`src/a2a/sub_agent.rs`、`src/memory/store/markdown/raw_memory.rs`、`src/gateway/handlers/memory/mod.rs`、`src/tasks/coordination/store/{schema,mod}.rs`、`src/workflow/admission.rs`。另测 `src/memory/store/markdown/raw_memory_tests.rs`、`src/agents/subagent_spawner/tests.rs`、`src/teams/broadcast/mod.rs`。

**接口** `ArchiveTarget` 在准入时固定主会话、分区写入标识、策略和删除代次。通过任务 5 的 `DispatchRef` 继承。异步 `WorkflowArchive::flush(&self, child: &SessionId) -> Result<ArchiveState>` 独立返回待写入、已保存、失败、已关闭或已删除。只重试存储。

- [ ] 编写 `archive_marker_matrix`、`archive_chunk_crash` 和 `archive_delete_race`。在 UTF-8 字符内部切分，删除后重放并重开数据库。覆盖两个同名角色的根会话、孙代理、注册成员、普通委派、失败和取消。断言 `assert_eq!(joined_bytes, expected_utf8)` 和 `assert_eq!((duplicate_ids, leaked_markers, resurrected_rows), (0, 0, 0))`。验证关闭记忆后无旁路副本。
- [ ] 运行 `cargo test -p alephcore --lib archive_`，复现子事件缺失或未归档，核对旧摘要覆盖范围。
- [ ] 在子会话首条事件前登记继承目标。订阅持久化通知，经 `SessionService::get_events` 顺序回放。只保留脱敏后的实际委派、可见回复、调用、结果、错误及中断前的输出。排除继承历史、内部推理和受限消息。按目标、谱系、子会话、序号与分片编号去重。经 `RawMemoryStore` 幂等写入后推进进度，删除与写入重试串行。主聊天保留摘要和子会话引用，集群跳过重复摘要入库。保留团队与普通委派路径。
- [ ] 重跑并执行 `cargo test -p alephcore --lib raw_memory`。按子会话和序号核对事件，含写完后、记录进度前崩溃的情况。确认无额外执行。核实个人和项目分区隔离，记忆写入失败可见。
- [ ] 提交后代会话归档的变更。

### 任务 8 · 客户端与真实双通道

**文件** 修改 `qa/workflow_dual.py`、`interfaces/panel/modules/chat/ChatCommands.tsx`、`interfaces/tui/src/tui/slash.rs`、`src/gateway/execution_engine/slash_command.rs`、`src/thinker/layers/agent_role.rs`。新建 `interfaces/panel/modules/chat/workflowCommand.test.ts`。复用 `shared/protocol/src/loop_wakeups.rs`、`qa/team_coordination/drive.mjs`。

**接口** 转发原文和稳定消息标识，返回任务 3 至 7 授权可见的运行号、步骤、尝试、子会话引用、执行和归档状态。客户端只展示和转发。

- [ ] 增加 `workflow_command_roundtrip` 和 `test_dual_workflow`。同一已认证请求应满足 `assert ipc_run == web_replay_run`、`assert not foreign_events` 和 `assert ipc_after_disable`。区分普通任务、普通并行和显式工作流命令，同时核对团队成员身份。
- [ ] 在旧版执行任务 1 的真实入口脚本。记录新场景失败、通道前置条件通过的证据，排除连接或夹具故障。
- [ ] 连接命令发现、状态和错误，删除新启动路径对团队的依赖，检查普通任务工具说明。客户端不签发授权。保留旧团队历史、模板管理、导入导出和审批。检查 Panel 与团队群聊的渲染、取消、长输出、错误、重连和窄屏。验证旧运行和真实注册成员。
- [ ] 运行 `nsh test interfaces/panel`、`nsh check interfaces/panel`、`node --test interfaces/panel/web/host.test.mjs` 和 `cargo test -p aleph-protocol -p aleph-tui -p aleph-panel-ui`。按任务 1 重建服务并执行驱动。关闭网络从 IPC 启动，启用 Gateway，配对 WebSocket，并发访问同一 Core，关闭网络再验 IPC。逐项比对重放、中断、撤权、并发取消和过期回执后的事件和数据库。不能以端口就绪代替 IPC。
- [ ] 提交接入客户端命令并验证双通道的变更。

### 任务 9 · 清理、实测与文档

**文件** 清理 `src/workflow/compile.rs`、`src/builtin_tools/workflow_tool.rs`、`src/looping/workflow.rs`。新建 `qa/workflow_compare.py`、`qa/test_workflow_compare.py`、`docs/superpowers/runs/2026-12-15-workflow-orchestration.md`。复用任务 4 的入口测试，增加绕过检查。校对 `docs/reference/{FEATURE_LOCATOR,WORKFLOW_TEMPLATES,WORKFLOW_INTEROP,MULTI_AGENT_SYSTEM,SUBAGENTS_CAPABILITY,SUBSYSTEM_ROUTING}.md`。

**接口** `python qa/workflow_compare.py BASELINE CANDIDATE OUTPUT` 使用任务 1 和 8 的结果。报告匹配对数、错误、中位数、p95、吞吐和生产代码行数。保存原始样本与构建标识。

- [ ] 加入 `test_unmatched_samples`，断言 `assert not comparable(mismatched_pair)`。通过每个公开启动入口运行 `test_no_launch_bypass`，断言 `assert_eq!(unguarded_new_runs, 0)`。先列出逐行写入与旧团队预检的调用者。
- [ ] 运行 `python -m unittest discover -s qa -p 'test_workflow*.py'` 和 `cargo test -p alephcore --lib no_launch_bypass`。记录比较保护缺失或仍可绕过的路径。比较基线文档检查输出。
- [ ] 删除无调用者的旧分支和重复适配，保留旧执行与控制。在相同构建参数、夹具、图、存储、并发和预热条件下交错运行。每种受支持的负载至少测量 30 对匹配样本。分列不支持的场景和失败。按变更路径并集统计两版生产行数，包含新增与删除，排除测试、文档与生成文件。分列命令、调度实验与产品，记录实际入口和依赖内嵌清单的互转限制。
- [ ] 重跑并执行 `cargo test -p alephcore --lib`、`python scripts/doc_wiring_audit.py`、`git diff --check 02cd0daac0` 和最终双通道验证。要求无新增失败、差异均经审阅、证据可追溯。用固定基线复现疑似既有问题。把审阅发现转为回归测试、类型约束或自动检查后再测。记录仍未验证的平台和限制。
- [ ] 提交旧路径清理和验证记录。记录分支、提交标识、完整命令和证据校验值。保留本地分支供验收。
