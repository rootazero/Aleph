# Workflow orchestration Implementation Plan / 工作流编排实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让模型自主跟踪多步任务，让用户决定何时启动集群，并把集群对话完整写回主会话。Track work autonomously, require user intent for clusters and archive their conversations under the initiating session.

**Architecture:** Rust Core 统一授权，协调库按归属隔离领取。Workflow 通过现有 Subagents 能力派发，团队继续调用注册成员。Core owns admission. One coordination store serves separate schedulers. Workflow uses Subagents and teams keep registered members.

**Tech Stack:** Rust, Tokio, SQLite, Aleph Capability, TSX, Python, Desktop IPC, WebSocket.

**Spec:** [已批准设计 / Approved design](../specs/2026-12-15-workflow-orchestration-design.md) · `0c407420cc` · product baseline `02cd0daac0`.

## Global Constraints / 全局约束

- 仅在 `.worktrees/` 下隔离的任务分支提交。主执行者负责集成、验收与复查。Use isolated task branches. No main changes, integration into main or push. Leave the separate Research worktree alone.
- 先串接存储、编译器、Capability、会话事件和记忆接口。复用授权、预算、脱敏与删除策略。无新模式或独立团队 UI。Reuse those interfaces and policies. Add no mode or separate team UI. If using DeepSeek, use Flash only.
- 先验证正确性。A 若违反硬约束，保留反例并复审。基准检验 100× 及生产代码减半，禁止用缺失功能换成绩。Reject incorrect variants before timing. Report measured ratios even when they miss either target.
- 每步限路径提交，先核对暂存差异。Use `git diff --cached --check` and `git commit -m "…" -- <task paths>` on the task branch. Keep logs, databases and generated graphs out of commits.

## Review Focus / 重点反例

1. 同一角色、两个会话、伪造元数据时，跨界读写和领取都失败。Same role, forged metadata, distinct roots stay isolated (2).
2. 命令缺参或第一份计划替换输入时零落库。Malformed commands and first-plan substitution create no rows (3–4).
3. 投递后进程中断，取消与迟到成功竞争，不能重复执行或解锁下游。Crash, cancel and delayed success never double-dispatch or release a success edge (5–6).
4. 长工具结果在多字节边界断开，写入后崩溃，删除后再重放。Reassemble UTF-8 exactly, deduplicate replays and honor deletion (7).
5. 原模板变更、旧记录缺来源、重启降权时不能偷偷换计划或成员。Template drift, missing provenance and revoked permissions cannot change the plan or actor (2, 4–6, 8).

## File map and ownership / 文件与分工

| 负责范围 / Area | 路径与职责 / Paths and responsibility |
| --- | --- |
| 主执行者 / Lead | `qa/` 真实入口与基线，`src/tasks/coordination/` 存储，`src/workflow/` 集成、调度和恢复。Own fixtures, storage, integration, scheduling and recovery. |
| 独立交付 / Workers | 基线与五版分开并行。任务 2 与 3 同步开展，任务 5 与 7 在归属和投递接口固定后分树并行。Separate workers for variants, admission and archive. Each writes only its own files. |
| 交接 / Handoff | 主执行者先确定共享类型和模块导出，再合入独立提交。核对失败用例、变更和通过记录，独立审阅授权、记忆与整条分支。Lead owns shared declarations, integration and reruns. Use fresh reviewers for admission, archive and the final diff. |

以下均用仓库相对路径。新 Rust 文件由同目录模块声明。Rust 单测与实现同文件，另列测试文件时除外。Paths are repository relative. Register new modules in their parents. Tests are colocated unless listed. `Result<T>` denotes `crate::error::Result<T>` unless specified. Store evidence under `.superpowers/workflow/`. 本机 Python 命令用 `uv run --offline --no-project --with websockets python`。Use a private test HOME and ALEPH_HOME with pinned toolchains and an isolated target directory. Require each filtered test name to run. Zero matching tests fail verification.

### Task 1 · 复现与五版对照 / Reproduction and five variants

**Files** 新建 / Create `qa/workflow_dual.py`, `qa/workflow_variants.py`, `qa/test_workflow_variants.py`. 复用 / Reuse `qa/auto_mode_dual.py` and `qa/team_coordination/workflow_probe.rs`.

**Interfaces** `python qa/workflow_dual.py SERVER OUTPUT [--baseline]`, `python qa/workflow_variants.py OUTPUT`. Produce per-case JSONL with seed, variant, graph, attempt, event, owner, elapsed_ns and outcome. 逐次保存事件和耗时。

- [ ] 写入 / Add `test_restart_after_send` with `self.assertEqual(sent_ids.count(child_id), 1)` and `test_no_team` with `self.assertEqual(member_writes, [])`. Feed the same fault trace to five independent state transitions. 同一故障序列驱动五版。
- [ ] 在基线隔离树运行 / Run `cargo build -p alephcore --release --bin aleph-server` and the new driver against that binary. Record actual missing-team or command failure and a working legacy template. Run `python -m unittest discover -s qa -p test_workflow_variants.py` before adapters exist, expect missing adapters. 先保留真实失败记录。
- [ ] 实作可运行对照 / Implement SQLite A separate claimers, B shared loop with two executors, C run ledger mirrored to tasks, D volatile graph with persisted results, E temporary roster adapter. Drive a real transaction, bounded workers, a slow team lane, interrupted writes and process restart per variant. 禁止写死结果。模型实验与 Rust 产品测量分栏。Separate these scheduling experiments from production timings.
- [ ] 重跑单测与五版命令 / Repeat the tests and variant command. Require the harness to detect injected duplication and leakage. Record each variant’s actual failures, then compare only passing variants. 核实 A 无越权、重复和串写。
- [ ] 提交 / Commit `test: reproduce workflow boundaries and compare five schedulers`.

### Task 2 · 任务归属与原子领取 / Ownership and claims

**Files** 新建 / Create `src/tasks/coordination/scope.rs`. 修改 / Modify `src/tasks/coordination/mod.rs`, `src/tasks/coordination/store/{mod,schema,row_decode,crud,deps,settlement,runs,tests}.rs`, `src/builtin_tools/task_manage/{create,list,update,wait}.rs`, `src/teams/dispatcher/schedule/{mod,select}.rs`, `src/teams/dispatcher/{clarify,handoff}.rs`, `src/builtin_tools/team/task_submit.rs`, `src/gateway/handlers/teams/tests.rs`, `tests/teams_kanban_e2e.rs`, `qa/team_coordination/store_probe/src/experiment.rs`, `src/looping/task_events.rs`, `src/gateway/{event_visibility,event_emitter/team_fanout}.rs`.

**Interfaces** `TaskScope::{Session { root: String }, Workflow { root: String, run: String, step: String }, Team { team: String }, Unattributed}`. Scope is immutable on `CoordTask`. Add Replace the unscoped claim entry with `CoordTaskStore::claim_scoped(&self, scope: &TaskScope, selected: &CoordTask, claim: ScheduledClaim) -> Result<Option<ClaimedTask>>` (async). 领取仍返回原凭据。

- [ ] 写 / Add `scope_race`, `scope_migration_twice`, `scope_visibility`. Reopen an upgraded store and assert `assert_eq!(unattributed_claims, 0)` and unchanged original IDs. Assert `assert_eq!((team_claims, workflow_claims, session_claims), (0, 1, 0))` for a workflow step and `assert!(foreign_rows.is_empty() && foreign_events.is_empty())`. 覆盖元数据篡改、跨运行依赖、等待和恢复。
- [ ] 运行 / Run `cargo test -p alephcore --lib scope_`. Capture the prior unscoped selection or absent typed guard. 记录越界选择或缺失类型。
- [ ] 迁移并约束列组合，保留团队及历史运行 ID 与索引。仅可信来源可回填会话。未知行保留、按原权限诊断、禁止调度。Apply checked columns and indexes. Restrict queries and the transactional claim against the persisted scope. Keep owner, execution role and memory identity distinct. Scope task operations and events before projection. Model-created session tasks track progress without dispatch.
- [ ] 重跑定向测试及 / Repeat and run `cargo test -p alephcore --lib coordination` and `cargo test -p alephcore --lib task_manage`. Require unchanged legacy IDs, zero cross-scope effects and no duplicate claim. 迁移两次仍一致。
- [ ] 提交 / Commit `refactor: scope coordination tasks and fence scheduler claims`.

### Task 3 · 用户意图与首次计划 / User intent and first submission

**Files** 新建 / Create `src/workflow/admission.rs`. 修改 / Modify `src/gateway/handlers/{agent,chat}.rs`, `src/gateway/execution_engine/{mod,execute,slash_command}.rs`, `src/tools/turn_context.rs`, `src/builtin_tools/workflow_tool.rs` and `src/builtin_tools/workflow_tool/workflow_sub/dto.rs`.

**Interfaces** `parse_command(text: &str) -> Result<Option<WorkflowCommand>>` with Help, Run and Request. Keep `UserTurn` Core-only (principal, root, scope, turn, message ID, original text). `async fn admit(turn: &UserTurn, proposal: &LaunchPlan, provider: Option<&dyn AiProvider>) -> Result<AdmittedLaunch>`. `LaunchPlan` owns WorkflowDef, revision, RunInputs and ordered flag. `AdmittedLaunch` has private fields and no deserializer. 禁止工具构造授权。

- [ ] 写 / Add `admission_denials` and `admission_first_plan` with `assert_eq!(launch_count, 0)` for negation, quotes, examples, questions, ordinary parallelism, malformed reserved verbs, changed input, history, children, team, wakeups and tool payloads. `assert_eq!(planner_calls, 0)` for help and non-launch turns. 双语正反例逐项记录。
- [ ] 运行 / Run `cargo test -p alephcore --lib admission_`. Expect missing admission or unauthorized execution. 保留失败输出。
- [ ] 仅从已认证的当前用户消息构造上下文。Use the durable ingress message identity. Where absent, Core assigns an ID at acceptance and returns it for authenticated retries. Bind retries to the same principal, root and text. Never treat a JSON-RPC request ID, model input or mutable metadata as proof.解析 `/workflow`、`/workflow run <name> [input]` 与 `/workflow <request>`。Reserve existing operation names, reject malformed verbs, show usage/templates/session runs for help. Pin named inputs and revision. Use the planner provider on demand for explicit intent and plan fit. Uncertainty requests clarification. Bind a canonical digest to one request. Record reasons without exposing private text. 旧显式团队启动参数返回迁移说明。
- [ ] 重跑并断言 / Repeat and require `assert_eq!(explicit_launches, 1)` and zero denied runs. Exercise missing and malformed model replies. Record scripted and live classifier results separately if available. 区分夹具和真实模型证据。
- [ ] 提交 / Commit `feat: bind workflow admission to the authenticated user request`.

### Task 4 · 一次提交全图 / Atomic graph launch

**Files** 新建 / Create `src/tasks/coordination/store/launch.rs`. 修改 / Modify `src/workflow/{compile,def,mod}.rs`, `src/tasks/coordination/{mod,store/mod,store/schema,store/crud}.rs`, `shared/protocol/src/loop_wakeups.rs`, `src/builtin_tools/loop_manage.rs`, `src/looping/{control,types,workflow,task_events}.rs`, `src/builtin_tools/workflow_tool.rs`, `src/executor/builtin_registry/builder/constructor/coord_team_tools.rs`. Test also `tests/loop_wakeups_gateway.rs`.

**Interfaces** `compile_launch(launch: AdmittedLaunch) -> Result<CompiledLaunch>` carries the immutable admission, validated snapshot, task rows and edges. `CoordTaskStore::commit_launch(&self, graph: &CompiledLaunch) -> Result<MaterializedWorkflow>` (async). Consume 2–3. 保留原返回的运行和任务 ID。

- [ ] 写 / Add `launch_rollback`, `launch_concurrent_replay` and `launch_loop_equivalence`. Replace the named template after resolution and verify `assert_eq!(stored_revision, admitted_revision)` for an existing run. On last-edge failure `assert_eq!((runs, tasks, edges), (0, 0, 0))`. On parallel identical submissions `assert_eq!(left.run_id, right.run_id)`. Alter the same message’s graph and require rejection. 另测模板变更和跨会话 Attach。
- [ ] 运行 / Run `cargo test -p alephcore --lib launch_`. Expect missing transaction or partial rows. 捕获失败证据。
- [ ] 复用拓扑、变量、策略、步骤参数与线性验证。Validate roles, permissions, capability availability, cycles and budget before commit. Store a run snapshot and stable step IDs atomically with all edges. Do not save inline templates. Key replay by authenticated scope, principal, root and original message, checking the plan digest. Route tool, Registered and Stages through one service. Change `LoopTrigger::Workflow.team_id`, `Cadence::Workflow.team_id` and `WorkflowWatch.team_id` to `Option<String>` with absent fields omitted. Decode historical strings as `Some`. Reject explicit teams for new launches. Attach only observes authorized session or legacy team runs. 旧未投递计划缺授权就暂停。
- [ ] 重跑并执行 / Repeat plus `cargo test -p alephcore --lib workflow` and `cargo test -p alephcore --test loop_wakeups_gateway`. Require no orphan rows and unchanged legacy lookup. 确认无团队也能建图。
- [ ] 提交 / Commit `feat: admit and commit workflow graphs atomically across entry points`.

### Task 5 · 派发与崩溃恢复 / Dispatch and crash recovery

**Files** 新建 / Create `src/workflow/scheduler.rs`, `src/tasks/coordination/store/dispatch.rs`. 修改 / Modify `src/gateway/execution_engine/run_loop/inner.rs`, `src/gateway/subagents/mod.rs`, `src/agents/subagent_tool/{spawn,recovery}.rs`, `src/bin/aleph-server/commands/start/builder/agent_init/{mod,coord_stores}.rs` and `src/tasks/coordination/store/mod.rs`.

**Interfaces** `WorkflowScheduler::tick(&self) -> Result<usize>` (async) consumes 2 and 4. `DispatchRef` holds root, run, step, attempt, parent session and canonical UUID dispatch ID. `WorkflowScheduler::reconcile(&self, dispatch: &DispatchRef) -> Result<DispatchState>` (async) distinguishes proven unsent, active, settled and unknown. 先记录关联再投递。

- [ ] 写 / Add `scheduler_crash_windows`, `scheduler_revoked_generation`, `scheduler_nested_limit`. Revoke the principal during restart and require `assert_eq!(post_revocation_sends, 0)`. Kill before and after dispatch. Require `assert_eq!(sends_after_unknown, 0)`, `assert!(peak <= root_limit)` and zero invocations on replacement without authorization. 验证两个调度器并发抢同一行。
- [ ] 运行 / Run `cargo test -p alephcore --lib scheduler_`. Expect a missing scheduler or duplicate send. 保存失败记录。
- [ ] 用提交后通知和启动扫描驱动独立调度，检查权限、依赖、模式、预算和超时。Share the native authorization path from `launch_native_loop_batch_item` through Subagents admission and `launch_supervised`. Persist the attempt before external effects. Reconcile using child events and tracker by ID, never by summary. On uncertain delivery pause and expose the reason. Preserve root permits, generation checks, cancellation, visibility and claim-checked settlement. 普通委派和注册团队不改路径。
- [ ] 重跑并执行 / Repeat and run `cargo test -p aleph-subagents-provider -p aleph-subagents-provider-ipc` and `cargo test -p alephcore --lib subagent`. Require exactly one send per confirmed attempt, no revoked execution and no member lookup for clusters. 核对派发账本。
- [ ] 提交 / Commit `feat: dispatch workflow steps through supervised subagents and reconcile attempts`.

### Task 6 · 审核、控制与旧运行 / Review, controls and legacy runs

**Files** 新建 / Create `src/workflow/control.rs`. 修改 / Modify `src/workflow/{scheduler,clarify,collect,budget}.rs`, `src/builtin_tools/{workflow_tool,team/workflow_step,team/task_review,team/task_control}.rs`, `src/tasks/coordination/store/{runs,workflow_settlement}.rs` and `src/looping/workflow.rs`.

**Interfaces** `async fn control(actor: &WorkflowActor, run_id: &str, action: WorkflowAction, store: &dyn CoordTaskStore) -> Result<MaterializedWorkflow>`. Derive actor from trusted context. Use `DispatchState` from 5, existing `TaskControl`, `TaskReviewDecision` and `WorkflowRunBudget`. 角色和重试许可来自已验证调用方。

- [ ] 写 / Add `control_review_matrix`, `control_cancel_late_success`, `control_unknown_retry` and `control_legacy_run`. For `max_retries = 1` require `assert_eq!(confirmed_attempts, 2)` within budget, `assert_eq!(unknown_attempts, 1)` without risk acceptance, `assert_eq!(success_edge_starts, 0)` after cancellation. 覆盖旧 ID、同名多运行、无证据审核、自审和明确人工门槛。
- [ ] 运行 / Run `cargo test -p alephcore --lib control_`. Expect missing actor checks or incorrect retry. 记录失败。
- [ ] 按原授权范围读写，主会话代理或用户审核，明确人工只等人。Verify evidence for `require_grounding`. Require user direction for resume and manual retry, explicit duplicate-risk acceptance for unresolved dispatch. Reject old receipts. Reuse Agent, Clarify, Collect, timeout, budget, partial join and approval semantics. Preserve old team controls and authorized recovery by ID. Only explicit failure tolerance can relax success dependencies. 换计划需重新授权。
- [ ] 重跑并执行 / Repeat plus `cargo test -p alephcore --lib teams` and `cargo test -p alephcore --lib looping`. Require the actor matrix, retries, joins and notifications to match the design. 对比旧运行升级前后结果。
- [ ] 提交 / Commit `feat: enforce workflow review and retry authority across lifecycle controls`.

### Task 7 · 后代会话与记忆 / Descendant transcripts and memory

**Files** 新建 / Create `src/workflow/archive.rs`, `src/tasks/coordination/store/archive.rs`. 修改 / Modify `src/agents/{runtime,subagent_spawner/mod,subagent_tool/spawn}.rs`, `src/session/in_process.rs`, `src/a2a/sub_agent.rs`, `src/memory/store/markdown/raw_memory.rs`, `src/gateway/handlers/memory/mod.rs`, `src/tasks/coordination/store/{schema,mod}.rs` and `src/workflow/admission.rs`. Test also `src/memory/store/markdown/raw_memory_tests.rs`, `src/agents/subagent_spawner/tests.rs` and `src/teams/broadcast/mod.rs`.

**Interfaces** `ArchiveTarget` pins root session, scoped write ID, policy and deletion generation at admission. Inherit it with `DispatchRef` from 5. `WorkflowArchive::flush(&self, child: &SessionId) -> Result<ArchiveState>` (async) returns Pending, Saved, Failed, Disabled or Deleted independently of execution. 只重试存储。

- [ ] 写 / Add `archive_marker_matrix`, `archive_chunk_crash` and `archive_delete_race`. Split inside a UTF-8 character, replay after deletion, then reopen the store. Use two roots with identical role names, a grandchild, registered members, ordinary delegation, failure and cancellation. Require `assert_eq!(joined_bytes, expected_utf8)` and `assert_eq!((duplicate_ids, leaked_markers, resurrected_rows), (0, 0, 0))`. 验证关闭记忆后无旁路副本。
- [ ] 运行 / Run `cargo test -p alephcore --lib archive_`. Demonstrate missing child events or absent archive. 核对旧摘要覆盖范围。
- [ ] 在子会话首条事件前登记继承目标。Use persisted session append notifications and ordered `SessionService::get_events` replay. Allow only actual delegation, visible replies, calls, results, errors and partial output after redaction. Exclude inherited history, reasoning and restricted messages. Key chunks by target, lineage, child, sequence and part. Advance durable progress only after idempotent writes via `RawMemoryStore`. Serialize deletion with writes and retry. 主聊天保留摘要和子会话引用，集群跳过重复摘要入库。Keep registered member and ordinary paths intact.
- [ ] 重跑并执行 / Repeat plus `cargo test -p alephcore --lib raw_memory`. Compare every eligible event by child and sequence, including a crash after write before checkpoint. Require zero extra executions and isolated project/personal partitions. 检查记忆失败状态可见。
- [ ] 提交 / Commit `feat: archive workflow descendants under the initiating memory scope`.

### Task 8 · 客户端与真实双通道 / Clients and dual transport

**Files** 修改 / Modify `qa/workflow_dual.py`, `interfaces/panel/modules/chat/ChatCommands.tsx`, `interfaces/tui/src/tui/slash.rs`, `src/gateway/execution_engine/slash_command.rs` and `src/thinker/layers/agent_role.rs`. 新建 / Create `interfaces/panel/modules/chat/workflowCommand.test.ts`. 复用 / Reuse `shared/protocol/src/loop_wakeups.rs` and `qa/team_coordination/drive.mjs`.

**Interfaces** Forward original text and stable message identity. Return the authorized run ID, step, attempt, child reference, execution and archive state from 3–7. 客户端只展示和转发。

- [ ] 增加 / Add `workflow_command_roundtrip` and `test_dual_workflow`. Require `assert ipc_run == web_replay_run` for the same authenticated request, `assert not foreign_events`, and `assert ipc_after_disable`. Distinguish generic Tasks, ordinary parallelism and explicit workflow commands. 同时核对团队成员身份。
- [ ] 在旧版执行任务 1 的真实入口脚本 / Run the Task 1 driver on baseline. Require a captured failing new scenario and passing transport preconditions. 排除连接或夹具故障。
- [ ] 连接命令发现、状态和错误，删除新启动路径对团队的依赖，检查普通任务工具说明。Forward commands without minting authority. Keep existing team history, template CRUD, import/export and approval. Inspect rendered Panel and Team Chat, cancellation, long output, errors, reconnection and narrow layouts. 验证旧运行和真实注册成员。
- [ ] 运行 / Run `nsh test interfaces/panel`, `nsh check interfaces/panel`, `node --test interfaces/panel/web/host.test.mjs`, `cargo test -p aleph-protocol -p aleph-tui -p aleph-panel-ui`, rebuild the server as in 1 and run the driver. Start with network off via IPC, enable Gateway, pair WebSocket, race both against one Core, disable network and repeat IPC. Inspect actual events and databases after replay, interruption, revocation, concurrent cancellation and stale receipts. 双端逐项比对，不以端口就绪替代 IPC。
- [ ] 提交 / Commit `feat: expose workflow commands and verify concurrent IPC and Gateway behavior`.

### Task 9 · 清理、实测与文档 / Cleanup, measurement and references

**Files** 清理 / Prune `src/workflow/compile.rs`, `src/builtin_tools/workflow_tool.rs` and `src/looping/workflow.rs`. 新建 / Create `qa/workflow_compare.py`, `qa/test_workflow_compare.py` and `docs/superpowers/runs/2026-12-15-workflow-orchestration.md`. 复用任务 4 的入口测试，增加绕过检查。Extend the entry tests in Task 4. 校对 / Reconcile `docs/reference/{FEATURE_LOCATOR,WORKFLOW_TEMPLATES,WORKFLOW_INTEROP,MULTI_AGENT_SYSTEM,SUBAGENTS_CAPABILITY,SUBSYSTEM_ROUTING}.md`.

**Interfaces** `python qa/workflow_compare.py BASELINE CANDIDATE OUTPUT` consumes 1 and 8. Report matched run pairs, errors, median, p95, throughput and production lines. 保存原始样本与构建标识。

- [ ] 加入 / Add `test_unmatched_samples` with `assert not comparable(mismatched_pair)` and `test_no_launch_bypass` with `assert_eq!(unguarded_new_runs, 0)` through each public launch path. 先列出逐行写入与旧团队预检调用者。
- [ ] 运行 / Run `python -m unittest discover -s qa -p 'test_workflow*.py'` and `cargo test -p alephcore --lib no_launch_bypass`. Capture the missing comparison guard or surviving bypass. 比较基线文档检查输出。
- [ ] 删除无调用者的旧分支和重复适配，保留旧执行与控制。Alternate matched release binaries over identical fixture, graph, storage, concurrency and warmup. Use at least 30 matched observations per supported workload after warmup. Report unsupported cases and failures separately. Count baseline and final production lines on the same path union, including new and removed files, excluding tests, docs and generated files. 以相同统计口径报告差异，分列命令、调度实验与产品。Document actual routes and manifest-dependent interop limits in both languages.
- [ ] 重跑并执行 / Repeat plus `cargo test -p alephcore --lib`, `python scripts/doc_wiring_audit.py`, `git diff --check 02cd0daac0` and the final dual run. Require no new failures, no unreviewed diff and traceable evidence. Reproduce suspected baseline failures on the pinned checkout. Independent review findings become regression tests, type constraints or automated checks before reruns. 记录仍未验证的平台和限制。
- [ ] 提交 / Commit `refactor: retire superseded workflow launch paths and publish verification`. Record branch, commit IDs, exact commands and evidence checksums. 保留本地分支供验收。
