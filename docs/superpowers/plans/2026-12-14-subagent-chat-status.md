# Parallel subagents in chat Implementation Plan / 聊天并行子代理实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Track each execution by stable number in Panel Chat and TUI while the parent answers child questions. / 两端按固定编号跟踪每次执行，主代理处理子代理提问。

**Architecture:** Core owns admission, receipts, model selection and authorization. Workflow schedules Tasks through Subagents only on user request. Both clients consume the same Rust projection. / Core 负责准入、回执、选模和权限。用户明确要求后，Workflow 通过 Subagents 执行就绪的 Tasks。两端共享 Rust 投影。

**Tech Stack:** Rust, Tokio, SQLite, serde, NSH TSX, Ratatui, Desktop IPC, Gateway, Python.

**Spec:** [Approved design / 已批准设计](../specs/2026-12-14-subagent-chat-status-design.md) · `8a25fcca83` · baseline / 基线 `91e22d2a7b71`.

## Global Constraints / 全局约束

- Work in `.worktrees/subagent-chat-status` on `codex/subagent-chat-status`. Isolate concurrent writers under `.worktrees/`. / 仅在隔离分支提交，主树保持原状。独立写任务各用一棵工作树。
- AI starts Tasks for multi-step needs. Parallelism alone never starts Workflow. Only explicit user prompts or `/workflow` may initiate it. / AI 自主启用多步 Tasks，只有用户明确提示或命令才能启动 Workflow。
- Keep Core authoritative. Preserve `aleph/chat/plan`, session and project access, cancellation, provider generations, approval boundaries, existing team broadcasts and legacy clients. / 保留会话计划、权限、取消、代际、审批、团队广播和旧客户端契约。禁止启动第二套调度器。
- Number per root from 1. Never recycle numbers. Count successes only, waiting as running, hidden rows as `N more`. `Ctrl+Shift+S` toggles agents, `Ctrl+O` reveals details. / 根会话从 1 编号，不回收。完成只算成功，等待算运行，隐藏数按代理行计算。快捷键互不干扰。
- Run Desktop IPC and Gateway checks in parallel. Use bilingual docs and English code comments. / 双通道并行验证，文档双语，代码注释英文。
- Benchmark 1, 16, 256 and 1024 agents, collapsed and expanded, at least 30 measured samples per supported case after warm-up. / 四种规模、两种状态各预热后至少测 30 次。100 倍和减半只按实证报告。

## Review Focus / 重点复核

1. Concurrent retries with identical task text must keep distinct identities across a crash. / 同文任务并发重试和崩溃后身份正确。T2–3.
2. An unrelated open question must survive two new requests and a late reply after cancellation. / 旧提问、两个新请求与取消后迟答互不覆盖。T6–7.
3. Quoted instructions or a recovery wake must never launch another workflow. / 引用与恢复唤醒不能新建工作流。T8.
4. A stale snapshot after a session switch must never select a different child. / 切换会话后迟到快照不能选错人。T10–12.
5. Long CJK labels, IME composition and a terminal losing Shift must preserve input and access. / 中文长文本、输入法组字和终端丢失 Shift 时仍可操作。T11–12.

---

## Ownership and execution / 归属与执行

| Owner / 归属 | Files and responsibilities / 文件与职责 |
|---|---|
| T1–4 Core | `shared/protocol/src/subagent_tree.rs` owns wire values. `src/session/store.rs` owns transactions. `src/gateway/subagents/mod.rs` binds existing dispatch, data and events. / 协议、事务、能力入口各自负责一层。 |
| T5–7 Roles and decisions / 角色与问答 | `src/agents/subagent_tool/` parses actions and retains work. `src/config/types/execution.rs` persists role choices. `src/clarification/session.rs` serializes human input. / 解析操作、保留执行、保存配置、串行提问。 |
| T8–9 Workflow | `src/workflow/compile.rs` lowers steps. `src/teams/dispatcher/runner.rs` dispatches members. `shared/ui_logic/src/session_plan.rs` reads task groups. / 建图、派发、分组读取互相分离。 |
| T10–12 Clients / 客户端 | `shared/ui_logic/src/subagent_tree.rs` projects rows. `interfaces/panel/modules/Chat.tsx` and `interfaces/tui/src/tui/mod.rs` own interaction. / 共享投影，两端负责交互。 |
| T13–14 Verification / 验收 | `qa/subagent_chat/` drives both transports and compares traces. `docs/reference/` indexes validated behavior. / 双通道回放和参考入口。 |

Use the user's subagent workflow. The lead owns shared interfaces, integration and acceptance. After T1, isolate T5 and T8 investigations while T2–4 proceed. Land code that touches the same file in order. Split T11 and T12 after T10. Review each distinct delivery in a fresh context before merging it locally. / 采用用户指定的子代理分工。主代理负责公共接口、合并和验收。T1 后并行调查角色及启动入口，同文件顺序落地。T10 后两端独立开发，各交付先独立审阅再合入任务分支。

Commands below run from the task tree. Each red run must reach the named assertion or missing interface. A compile failure elsewhere or zero matched tests is inconclusive. Use each task's exact file list for `git add -- <paths>` and `git commit -m '<message>' -- <paths>` after `git diff --cached --check`. / 以下命令从任务树执行。先确认指定断言或缺失接口导致失败。无关编译错误与零匹配都不能证明回归。每步只按列出的实际改动路径暂存和提交。

### Task 1: Typed chat records and fixtures / 类型化运行记录

**Files:** Modify `shared/protocol/src/subagent_tree.rs`. Create `shared/protocol/src/subagent_tree/chat.rs` with inline tests and `qa/subagent_chat/traces.json`.

**Interfaces:** Consume `SubagentNode` and `NodeLifecycle`. Export `ChatRun`, `ChatPhase`, `ChatNotice`, `ChatChange`, `ChatSnapshot`, `ChatDelta`, `RunCounts` and `ChatPhase::is_running(self) -> bool`. / 旧树保持兼容，新类型显式表达身份和状态。

- [ ] Write `chat_wire_roundtrip` and `chat_legacy_node` / 断言跨端往返和旧树兼容。`assert_eq!(roundtrip(&snapshot), snapshot); assert!(serde_json::from_value::<SubagentNode>(legacy).is_ok()); assert!(serde_json::from_str::<std::num::NonZeroU32>("0").is_err());`
- [ ] Run `cargo test --locked -p aleph-protocol --lib subagent_tree` → missing chat types / 新类型缺失。
- [ ] Define `ChatRun { id: String, number: NonZeroU32, parent: Option<String>, role: String, source: String, workflow: Option<WorkflowOrigin>, phase: ChatPhase, task: String, model: Option<String>, child_session: Option<String>, metrics: ChatMetrics }`. `ChatRun::id(&self) -> &str` borrows `id`. `ChatMetrics` carries the existing node timing, tool, activity, preview and token fields. Convert `SubagentNode` at the legacy boundary, mapping `node_id` and `parent_id` once. Chat stores only `phase`. Exclude unsupported phases from legacy events. `WorkflowOrigin { run_id: String, task_id: String, attempt: String }`. / 保留真实工作流来源，兼容旧节点。
- [ ] Encode `Running`, `WaitingParent`, `WaitingUser`, `Complete`, `Failed`, `Cancelled`, `TimedOut`, `Interrupted`, `Unknown`. `ChatNotice` carries event, request and run identities, kind, safe summary and detail. `RunCounts { complete: u32, total: u32, running: u32 }` uses successful outcomes and live waits. `ChatSnapshot` holds root, instance, revision, counts, rows, next cursor and notices. `ChatDelta` carries the same scope and one typed `ChatChange` for admission, progress, settlement or notice. Encode revisions as decimal strings as in `PlanStamp`. / 版本使用十进制字符串，覆盖超出 JS 安全整数的输入。
- [ ] Repeat the command → existing and new tests pass. Include standalone, mixed, queued, duplicate, terminal, old-client and reordered traces. / 新旧协议测试全部通过。
- [ ] Commit `define chat subagent records and replay fixtures`.

### Task 2: Durable allocation / 原子编号和历史迁移

**Files:** Modify `src/session/store.rs`, `src/session/actor.rs`, `src/session/mod.rs`. Create `src/session/store/subagent_chat.rs` with SQLite tests. Reuse `src/agents/subagent_tool/recovery.rs` and `src/agents/background_persistence.rs` for historical identity reads.

**Interfaces:** Consume T1. Add `Admission` with owner, dispatch key, retained run ID, optional origin, role and task. Add async `SessionEventStore::admit_children(&self, root: &SessionId, rows: &[Admission]) -> Result<Vec<ChatRun>, SessionError>` and `child_snapshot(&self, root: &SessionId, after: u32, limit: u32) -> Result<ChatSnapshot, SessionError>`. / 事务内归并身份，按编号分页。

- [ ] Write `subagent_chat_allocation`, `subagent_chat_legacy`, `subagent_chat_reopen`, `subagent_chat_rewind_vs_compact` and `subagent_chat_migration` / 同文任务、并发重放、旧关系、仅存 sidecar、压缩及回退。`assert_eq!(after_compact, visible_before); assert!(after_rewind.iter().all(|r| r.id() != withdrawn)); assert_eq!(next_number, old_max + 1);``assert_eq!(first, replay); assert_eq!(numbers, (1..=300).collect::<Vec<_>>()); assert_eq!(after_restart.number.get(), 301); assert_ne!(same_text_attempts[0].id(), same_text_attempts[1].id()); assert!(conflicting_replay.is_err());`
- [ ] Run `cargo test --locked -p alephcore --lib subagent_chat_` → missing store operations / 存储接口缺失。
- [ ] Extend `migrate_add_session_events` and `SqliteEventStore` using the existing transaction helpers. Bind unique `(root, dispatch_key)` to the request digest and `(root, number)` to one execution. Lock allocation, deduplicate and reserve accepted rows in input order before publish. Use checked increment and rollback on failure. / 同键异参拒绝，溢出或写入失败整批回滚。存储不支持时明确报错。
- [ ] Import provable relations and sidecars once before allocation. Use launch sequence where available, then known time and stable ID for labelled historical rows. Exclude unowned rows. Keep counters across expiry, compaction and rewind. Pass the original turn anchor through `src/session/actor.rs` on explicit rewind, excluding withdrawn records and notices from the current branch without treating every retired event as a rewind. / 区分压缩和回退，独立后台执行保持原管理归属。 / 无法证实的终态保留未知。删除会话按既有清理边界删除数据。
- [ ] Repeat command → all new cases pass, including failed commit with zero admitted rows. / 注入提交失败后无准入记录。
- [ ] Commit `persist session-scoped subagent identities before dispatch`.

### Task 3: Dispatch and settlement / 派发与结算

**Files:** Modify `src/gateway/subagents/mod.rs`, `src/agents/subagent_tool/{mod,loop_tool,spawn,recovery,tests}.rs`, `src/agents/subagent_spawner/mod.rs`, `src/agents/background_tracker.rs`, `src/session/store/subagent_chat.rs`. Create `src/gateway/subagents/activity.rs`.

**Interfaces:** Consume T2. Expose `SubagentsCapability::admit_chat(&self, root: &SessionId, rows: &[Admission]) -> Result<Vec<ChatRun>, SessionError>` and `settle_chat(&self, root: &SessionId, id: &str, outcome: ChatPhase) -> Result<(), SessionError>` as async operations. / 所有执行路径使用同一身份。

- [ ] Write `subagent_chat_dispatch`, `subagent_chat_settle_once` and `subagent_chat_restart` / 覆盖同步单发、批量、后台、监督、崩溃和停用。`assert_eq!(launch_count, 1); assert_eq!(numbers_by_input, [1,2,3]); assert_eq!(terminal_count, 1); assert_eq!(orphan.phase, ChatPhase::Interrupted); assert!(legacy_foreground_rows.is_empty());`
- [ ] Run `cargo test --locked -p alephcore --lib -- subagent_chat_ presence_only_registration` → missing lifecycle sinks / 缺少统一生命周期。
- [ ] Attach the session store to the existing capability. After policy validation bind the native dispatch key once before launch. Keep the `sub-bg-<request_id>` recovery convention. Retain distinct foreground child sessions. Feed the same key to supervised and batch paths. / 保留 `presence_only` 和原取消范围，前台不伪装成后台结果。
- [ ] Commit each terminal transition once before notifying. Record launch failures, timeout, partial batch abort, panic and cancellation. Recover only proven live generations. Keep transient progress out of per-frame durable writes. / 迟到事件不能覆盖终态，观察历史不启动 companion。
- [ ] Repeat command → all paths pass. Check disabled dispatch yields zero new launches. / 停用后无新执行。
- [ ] Commit `connect foreground background and supervised child lifecycles`.

### Task 4: Authorized reads and delivery / 双通道快照与增量

**Files:** Modify `src/gateway/handlers/subagent.rs`, `src/gateway/subagents/mod.rs`, `src/agents/subagent_tree_events.rs`, `src/gateway/subagent_tree_relay.rs`, `src/gateway/event_visibility.rs`, `src/gateway/server/connection/mod.rs`, `src/bin/aleph-server/commands/start/mod.rs`, `shared/protocol/src/subagent_tree/chat.rs`, `src/gateway/isolation_acceptance.rs`.

**Interfaces:** `subagent.tree {root_session, view:"chat", after, limit}` → `ChatSnapshot`. `run.subagent_chat` → `ChatDelta`. Keep `run.subagent_tree` and requests without `view` unchanged. / 沿用旧 RPC，聊天增量独立订阅，旧仪表盘保持原语义。

- [ ] Write `subagent_chat_visibility` and `subagent_chat_cold_read` / 验证无根、异主、项目权限变更、旧端和分页。`assert!(unscoped_chat.is_err()); assert_eq!(foreign_frames, 0); assert_eq!(provider_starts, 0); assert_eq!(second.rows[0].number.get(), 257);`
- [ ] Run `cargo test --locked -p alephcore --lib -- subagent_chat_ subagent_tree isolation_acceptance` → missing chat view / 新视图缺失。
- [ ] Extend `handle_tree` with the scoped branch, reuse session visibility and authorize project membership. Limit pages to 256 rows, keep full counts, omit unauthorized detail. Filter publications by root before delivery on both transports. / 每页最多 256 行，摘要覆盖全部可见代理。旧客户端不接收未知旧枚举变体。
- [ ] Emit committed changes in revision order. Use the existing capability instance to mark a restart. Snapshot and delta must use the same version source. / 缺口可重读，敏感正文沿用历史脱敏。
- [ ] Repeat command → success with filtered and unfiltered connections. / 订阅与无过滤连接均通过。
- [ ] Commit `serve scoped chat snapshots and ordered child changes`.

### Task 5: Role model binding / 角色模型绑定

**Files:** Modify `src/agents/{registry,runtime}.rs`, `src/config/types/execution.rs`, `src/config/{live_apply,reload_impact}.rs`, `src/gateway/handlers/execution_config.rs`, `src/agents/subagent_tool/{loop_tool,spawn,tests}.rs`, `src/gateway/execution_engine/run_loop/inner.rs`, `src/bin/aleph-server/commands/start/builder/handlers/settings.rs`. Create `src/agents/role_models.rs` and register it in `src/agents/mod.rs`.

**Interfaces:** `RoleKey { scope: String, source: String, id: String }`. `resolve_role_model(item: Option<&str>, batch: Option<&str>, bound: Option<&str>) -> Option<String>` feeds existing `resolve_spawn_route`. Extend authorized `execution_config.get` and `execution_config.update` with scoped `subagent_roles` read rows and `subagent_role_model` patch. Retain the existing admin-only methods. Keep non-admin chat available without exposing settings. / 读写沿用管理员权限，普通成员仍可聊天。读取角色、模型及来源，按角色更新，`null` 清除。Core 由当前会话解析作用域。

- [ ] Write `subagent_role_model_dispatch`, `subagent_role_model_shadow` and `subagent_role_model_save_failure`. `assert_eq!(observed_models, ["item","batch","role","parent"]); assert!(member_patch.is_err()); assert_eq!(other_project_binding, None); assert!(!ids.contains("main")); assert_eq!(after_failed_save, before); assert_eq!(invalid_provider_calls, 0);`
- [ ] Run `cargo test --locked -p alephcore --lib -- subagent_role_model execution_config resolve_spawn_route` → missing bindings / 尚无绑定。
- [ ] Discover `spawnable_agent_ids` and resolve origins on the server. Validate named provider and model before save and dispatch. Apply to new launches only. Preserve per-step workflow pins, project isolation, custom roles and retired hint behavior. / 复用配置保存和失败恢复。拒绝错源、失效绑定和越权修改。
- [ ] Repeat command → fake provider receives the selected routed model for single, batch and supervised runs. / 捕获实际请求，检查父模型继承及角色覆盖。
- [ ] Commit `resolve scoped subagent model defaults at dispatch`.

### Task 6: Parent and child decisions / 子代理请求与主代理答复

**Files:** Create `src/gateway/subagents/decisions.rs`. Modify `src/gateway/subagents/{mod,activity}.rs`, `src/session/store/subagent_chat.rs`, `src/agents/subagent_tool/{types,parse,loop_tool,tests}.rs`, `src/agents/subagent_spawner/mod.rs`, `src/gateway/subagent_announce.rs`, `src/tools/scoped/mod.rs`.

**Interfaces:** Add `subagent` actions `request_decision` (bound child only), `pending_decisions` and `reply_decision` (authorized parent only). `DecisionKey { root: String, run_id: String, request_id: String }`. `submit(&self, key: DecisionKey, question: String, deadline: tokio::time::Instant)` and `reply(&self, key: &DecisionKey, answer: String)` are async methods on the capability-owned decision channel returning `Result<String, DecisionError>` and `Result<(), DecisionError>` respectively. / 子端等待答案，父端收到接收回执后才显示已发送。

- [ ] Write `subagent_decision_delivery` and `subagent_decision_after_turn`. `assert_eq!(received, ["answer B","answer A"]); assert_eq!(reply_notices, 2); assert!(late_reply.is_err()); assert!(wrong_parent.is_err()); assert_eq!(ordinary_child_spawn_calls, 0);`
- [ ] Run `cargo test --locked -p alephcore --lib subagent_decision` → missing actions / 动作缺失。
- [ ] Bind child identity in Core, expose only the question operation to the child. Keep recursion denied. Store masked notices and deduplicate by event identity. Route an active parent to its inbox and wake an idle authorized root for background and workflow children. / 不把通知伪装成用户消息，保留审批隔离。
- [ ] Close pending requests on timeout, cancellation, deactivation, rewind or scope loss. Replay receipts without double delivery. Never infer a successful reply from a queued send. / 已结束的请求拒绝晚到回复。
- [ ] Repeat command → all cases pass, including duplicate reply and restart. / 重复、重启和终态竞态均通过。
- [ ] Commit `route scoped child questions and acknowledged replies`.

### Task 7: Resume work and serialize clarification / 原批次恢复及串行澄清

**Files:** Create `src/agents/subagent_tool/continuation.rs`. Modify `src/agents/subagent_tool/{mod,types,parse,loop_tool,tests}.rs`, `src/gateway/subagents/decisions.rs`, `src/clarification/{ask,session}.rs`, `src/thinker/layers/agent_catalog.rs`.

**Interfaces:** Consume T6. `SubagentAction::Resume { continuation_id: String }`. `resume(&self, continuation_id: &str) -> ToolResult` is async on `SubagentTool`. `decision_pending` carries a parent-bound continuation ID plus unresolved request IDs. / 工具返回待答时保留执行，模型答复后继续等待。

- [ ] Write `subagent_decision_resume_batch`, `subagent_decision_preserves_question` and `subagent_decision_cancel`. `assert_eq!(spawn_count, 3); assert_eq!(slots, ["A","B","C"]); assert_eq!(deadline_after, deadline_before); assert_eq!(visible_questions, ["existing","A","B"]); assert_eq!(detached_children, 0); assert!(answer_after_cancel.is_err()); assert_eq!(approval_grants, 0);`
- [ ] Run `cargo test --locked -p alephcore --lib -- subagent_decision clarification::` → wait cannot yield / 等待不能让出控制权。
- [ ] Move synchronous child futures, join set, original deadline, completed slots and cancellation guard into the parent-owned continuation. Observe a pending decision before sleeping and on wake in single, batch, `wait` and `wait_any`. Keep existing no-question output and bounded draining. / 复用原超时、停止和部分结果语义，禁止重派。
- [ ] Serialize escalation through the root clarification owner without superseding unrelated requests. Keep model judgment, separate execution approvals and existing unattended restrictions. / 主代理判断是否询问用户，澄清不能代替执行授权。
- [ ] Repeat command with bounded test timeouts → all pass including cancellation before resume and original turn exit. / 原回合结束和取消不遗留工作。
- [ ] Commit `resume child waits across decisions without losing work`.

### Task 8: Explicit workflow initiation / 用户发起工作流

**Files:** Create `src/workflow/launch.rs`. Modify `src/workflow/{mod,compile}.rs`, `src/builtin_tools/{workflow_tool,loop_manage}.rs`, `src/looping/{control,workflow}.rs`, `src/tools/turn_context.rs`, `src/gateway/inbound_router/command_handler.rs`, `src/thinker/layers/operational_guidelines.rs`, `src/tasks/coordination/store/crud.rs`.

**Interfaces:** `LaunchSource` holds a user message reference and passage, a Core-recognized slash invocation or an accepted receipt. `authorize_launch(turn: &TurnContext, source: LaunchSource, digest: [u8; 32]) -> Result<LaunchReceipt, LaunchError>` is async and uses the owning store. `LaunchReceipt` binds principal, origin session, request, run ID and digest. / 来源由 Core 从原会话读取，模型识别显式自然语言请求。

- [ ] Write `workflow_launch_origin`, `workflow_launch_replay`, `workflow_launch_followup`. `assert_eq!(new_graphs, [0,0,1,1]); assert_eq!(replayed.run_id, original.run_id); assert!(changed_input.is_err()); assert!(foreign_quote.is_err()); assert_eq!(automatic_wake.new_runs, 0); assert_eq!(quoted_only.new_runs, 0);` Use ordinary steps, ordinary parallel work, explicit prompt and slash in that order. / 四类输入顺序固定。
- [ ] Run `cargo test --locked -p alephcore --lib -- workflow_launch_ looping::workflow workflow::compile` → new-run source evidence missing / 新建来源缺失。
- [ ] Require the receipt at both materialization paths. Reuse ordered task digests. Bind missing-argument replies to the original request, require continuation after restart, invalidate on cancellation, target change or lost authority. Leave attach, inspect and cancel operational. / 两种新建入口统一准入，禁止工具文本、子代理或自动唤醒提供启动依据。
- [ ] Wire the existing command catalog and model instructions. A multi-step request can directly use `scratchpad` and optional subagents. Do not classify intent with a keyword list. / 不按任务数自动升级。明确指令无需重复确认。语义误判由 T13 单独实测。
- [ ] Repeat command → include registered and inline stages, missing args, attachment and overlapping retries. / 两个新建路径及恢复均通过。
- [ ] Commit `bind workflow launches to an explicit user request`.

### Task 9: Workflow composition / 工作流组合基础能力

**Files:** Modify `src/workflow/compile.rs`, `src/teams/dispatcher/{runner,schedule/settle}.rs`, `src/tasks/coordination/store/crud.rs`, `src/gateway/subagents/activity.rs`, `src/gateway/handlers/subagent.rs`, `src/agents/subagent_tool/tests.rs`, `shared/protocol/src/subagent_tree/chat.rs`, `shared/ui_logic/src/session_plan.rs`.

**Interfaces:** Consume T3, T4, T6 and T8. Add `LinkedTask { workflow_run: String, task_id: String, title: String, status: LinkedStatus }` to chat snapshots and typed changes. Map `CoordTaskStatus` in Core to `LinkedStatus` using an exhaustive match. `WorkflowTasks { run_id: String, items: Vec<LinkedTask> }` groups rows by source. `linked_groups(tasks: &[LinkedTask]) -> Vec<WorkflowTasks>` returns read-only groups with original identities. / 关联任务按原身份只读显示，保留会话计划。

- [ ] Write `workflow_child_ready_only`, `workflow_child_disabled`, `workflow_child_acp` and `linked_groups_preserve_plan`. `assert_eq!((tasks, attempts), (1, 2)); assert_eq!(helper_runs, 0); assert_eq!(disabled_dispatches, 0); assert_eq!(manual_plan, before); assert!(acp.child_session.is_none());`
- [ ] Run `cargo test --locked -p alephcore --lib workflow_child_` and `cargo test --locked -p shared-ui-logic --lib linked_groups` → missing composition / 组合契约缺失。
- [ ] Bind a stable attempt key to the existing claim and origin. Route ready agent steps through the Subagents capability before local or ACP dispatch. Settle once from the actual adapter. Preserve review gates, original member permissions and pins, busy retry accounting and unrelated broadcasts. / 未就绪、人工和纯汇总步骤不申请执行号。停用明确失败，原任务仍按调度契约管理。
- [ ] Map coordination changes to read-only groups after access checks. Native member questions use the authorized originating session. ACP final-only members expose supported outcomes only. / 禁止复制计划、重复派发和伪造进展。
- [ ] Repeat both commands → retry adds one attempt, no second task. / 重试新增执行，原工作项不变。
- [ ] Commit `schedule ready workflow work through subagent admission`.

### Task 10: Shared projection / 共享呈现

**Files:** Modify `shared/ui_logic/src/subagent_tree.rs`, `shared/ui_logic/src/transcript/{chat_panel,chat_panel_tests}.rs`, `shared/ui_logic/src/transcript/reducer/mod.rs`, `interfaces/panel/src/lib.rs`. Create `shared/ui_logic/src/subagent_tree/chat.rs`.

**Interfaces:** Extend `SubagentActivity` with `merge_chat(&mut self, root: &str, request: u32, page: ChatSnapshot) -> Merge`, `accept_chat(&mut self, root: &str, delta: ChatDelta) -> Merge`, `chat_view(&self, expanded: bool, start: usize, len: usize) -> ChatView`. `Merge` distinguishes `Ignored`, `Applied`, `Refresh`. `ChatView` contains counts, visible rows, hidden count, linked groups, notices and cursor. / 共享投影唯一负责顺序、计数和范围。

- [ ] Write `chat_activity_trace`, `chat_activity_stale`, `chat_activity_page_race` and `chat_activity_rewind`. `assert_eq!((done,total,running,hidden), (1,3,2,3)); assert_eq!(visible_ids, [1,2,3]); assert_eq!(late, Merge::Ignored); assert_eq!(selected_after_foreign_snapshot, selected_before); assert_eq!(gap, Merge::Refresh); assert_eq!(collapsed_rows.len(), 0);`
- [ ] Run `cargo test --locked -p shared-ui-logic --lib -- chat_activity subagent_tree` → missing projection / 投影缺失。
- [ ] Use a stable ordered sequence with ID lookup, incremental counts and one bounded gap recovery path. Merge by root, instance and revision. Invalidate withdrawn rows and related notices on rewind, retain history on compaction. Avoid cloning all rows per tick or sorting per draw. / 分页中若版本变化则重读，禁止用半页重新计算全量计数。
- [ ] Expose `childView(expanded, start, len)` through the existing Panel model. Mount typed notices once at their transcript positions. Legacy fallback preserves original child links without inventing durable numbers. / 兼容旧 Core，切换会话清空旧代次和选择。
- [ ] Repeat command and `cargo test --locked -p aleph-panel-ui --lib` → all pass. / 回放指纹一致。
- [ ] Commit `share ordered subagent activity and notices across clients`.

### Task 11: Panel Chat / 桌面与网页聊天

**Files:** Modify `interfaces/panel/modules/{Chat,Subagents,AgentSettings}.tsx`, `interfaces/panel/modules/chat/{Activity,ChatCommands,TranscriptList}.tsx`, `interfaces/panel/App.test.tsx`. Create `interfaces/panel/modules/chat/SubagentRoles.tsx`.

**Interfaces:** Consume T4–5, T9–10. `SubagentRoles(props: { sdk: PanelSdk; sessionKey: () => string | null })` reads role origins and sets or clears scoped models. / 设置组件复用现有模型选择器。

- [ ] Write `Chat subagent mixed`, `Chat subagent keyboard`, `Chat subagent navigation`, `Chat subagent roles`. `expect(app.shows("1/3 · 2 running · 3 more")).toBe(true); expect(selectedId).toBe("child-2"); expect(tasksExpanded).toBe(false); expect(draftAfterIme).toBe(draft);`
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Chat subagent' -j 1` → old running-only label / 旧摘要不符。
- [ ] Replace local running filters and separate default-open activity copy with T10. Subscribe before reading, remember expansion on reconnect, reset on session change. Keep accessible click, independent Tasks disclosure, keyboard help, localized labels, focus and bounded scrolling. Show inline workflow origin, role, task, phase, available telemetry and optional child history. / 无代理隐藏，展开显示全量可滚动列表，隐藏或结束即停止点阵动画。
- [ ] Route `Ctrl+Shift+S` outside composition, terminal and modal focus. Add `Ctrl+O` for focused notices, clickable details and real role controls. Preserve tool details and dashboard tree semantics. / 通知只使用已确认事件，不显示虚假用量。
- [ ] Repeat command then `just panel-tsx-test` → all new and existing checks pass. / 验收原清单、历史拒绝和对话切换。
- [ ] Commit `present stable child activity and role settings in Panel Chat`.

### Task 12: TUI / 终端交互

**Files:** Modify `interfaces/tui/src/tui/{mod,keys,commands,render,slash}.rs`, `interfaces/tui/src/tui/app/{mod,events,tests}.rs`, `interfaces/tui/src/tui/widgets/{agents_panel,agents_overlay,chat_area,hint_line,tool_row}.rs`.

**Interfaces:** Consume the same `ChatView` and role operations. Add `Action::ToggleSubagents`, select by stable ID, and expose `/agents models`, `/agents model <role> <provider/model>` and `/agents model <role> --clear`. / 保留 `/agents` 浏览入口和 Gateway `/workflow` 命令发现。

- [ ] Write `agents_chat_keys`, `agents_chat_stable_selection`, `agents_chat_short_frame`, `agents_chat_role_commands`. `assert_eq!(shift_ctrl_s, Action::ToggleSubagents); assert_ne!(ctrl_s, Action::ToggleSubagents); assert_eq!(selected_after, selected_before); assert!(screen.contains("3 more")); assert!(cjk_row.contains("#42")); assert!(cjk_row.contains("running")); assert!(fallback_opens_overlay);`
- [ ] Run `cargo test --locked -p aleph-tui --lib -- agents_chat agents_panel short_terminal tasks_panel` → missing action / 新动作缺失。
- [ ] Remove `MAX_AGENT_ROWS` and running-first `agent_display_order`. Use T10 for dock, overlay and Enter. Preserve focused identity over state changes. Keep input and transcript visible on eight-row screens. Support scrolling, click, missing Shift fallback, both key cases and no auto-repeat toggles. / 按编号绘制，终态停止动画，中文按显示宽度截断。
- [ ] Render the same notices and optional metrics, preserving global tool disclosure. Wire model commands, reconnect subscriptions and stale-session guards. / 角色设置失败时保留原值并回显原因。
- [ ] Repeat command then `cargo test --locked -p aleph-tui --lib` → all tests pass. / 包含按键、鼠标和选择一致性。
- [ ] Commit `use the shared subagent disclosure and stable selection in TUI`.

### Task 13: Live acceptance / 真实接线验收

**Files:** Create `qa/subagent_chat/{run.py,test_live.py,panel.cjs,check.sh}`. Reuse `qa/session_plan/{live.py,views.py,terminal_latency.py}`. Modify `.github/workflows/aleph-core-ci.yml` and the affected `docs/reference/{FEATURE_LOCATOR,SUBAGENTS_CAPABILITY,MULTI_AGENT_SYSTEM,GATEWAY,SUBSYSTEM_ROUTING}.md`.

**Interfaces:** `python3 qa/subagent_chat/run.py --root . --out target/subagent-chat-live --case both` starts isolated Desktop IPC and Gateway runs concurrently. `--case intent` separately exercises a configured model. / 两端独立临时数据，真实客户端共用受控样本。自然语言意图另测。

- [ ] Write `test_mixed_transports`, `test_recovery`, `test_scope_loss`, `test_human_wait`, `test_role_provider`, `test_workflow_origin` and `test_missing_receipt`. `assert ipc.rows == web.rows == tui.rows; assert len(set(receipts)) == len(receipts); assert denied.frames == []; assert negative.new_runs == 0`.
- [ ] Run `python3 -m unittest discover -s qa/subagent_chat` with a missing receipt and reordered fixture → flag false success / 错序和丢回执必须被发现。
- [ ] Implement the driver against actual Core, provider and UI builds. Drive native Panel, browser and PTY. Record trace, screen evidence, dispatch and reply receipts, reconnect, cancellation, folded idle redraws and permissions. Run normal, negated, quoted, ambiguous, explicit and slash requests. / 模型未配置时标明未验证，不用模拟输出替代真实意图评估。
- [ ] Repeat `python3 -m unittest discover -s qa/subagent_chat` → missing or reordered evidence is rejected. Run `python3 qa/subagent_chat/run.py --root . --out target/subagent-chat-live --case both` and `python3 qa/subagent_chat/run.py --root . --out target/subagent-chat-intent --case intent`, then `bash qa/session_plan/check.sh`, `bash qa/subagent_chat/check.sh` and `just panel-tsx-test`. Require nonzero test counts, no dropped evidence and exact trace agreement. / CI 复用 Core 日志，校验用例名，区分离线检查与真实环境。
- [ ] Update both languages with actual entry points, role precedence, workflow launch, recovery and verification commands. Correct `FEATURE_LOCATOR.md` §4.11 and the obsolete synchronous snapshot note near baseline line 6900. / 清除失效引用，区分新聊天视图与旧后台树。
- [ ] Commit `exercise chat subagents over both transports and refresh references`.

### Task 14: Performance and scope / 性能与代码规模

**Files:** Create `qa/subagent_chat/{measure.py,test_measure.py,projection_probe.rs}` and `docs/superpowers/runs/2026-12-14-subagent-chat-status.md`. Reuse `qa/session_plan/measure.py` for paired scheduling.

**Interfaces:** `python3 qa/subagent_chat/measure.py --base 91e22d2a7b71 --candidate HEAD --trials 30 --out target/subagent-chat-bench` builds release probes from pinned revisions in isolated worktrees. / 固定提交、编译配置、数据集、窗口和机器。

- [ ] Write `test_incomplete_sample`, `test_wrong_result`, `test_order_balance` and `test_no_baseline`. `assert summary["measured"] == 30; assert bad["verdict"] == "invalid"; assert unsupported["speedup"] is None`.
- [ ] Run `python3 -m unittest discover -s qa/subagent_chat -p 'test_measure.py'` → missing comparator / 缺少对照计算。
- [ ] At 1, 16, 256 and 1024 rows measure collapsed and expanded views separately, excluding warm-up and using at least 30 valid runs per revision. Separate projection from input-to-render latency. Warm both revisions, alternate order, verify work and output before accepting each sample. Report median, p95, range, allocations, redraws and errors for each case. Give new-only functionality separate results. / 缺基线或结果不等价时不给倍率，定位瓶颈后再优化并复测。
- [ ] Run the measurement command and `git diff --numstat 91e22d2a7b71 HEAD`. Split equivalent production scope, new behavior, tests and docs. Save revisions, raw data location, failures and rerun commands in the report. / 以明确的同口径分母计算净变化，禁止用删除功能换取达标。
- [ ] Repeat measurement unit tests, `git diff --check 91e22d2a7b71 HEAD` and the T13 gates on the final code. Independent review checks the complete branch, then rerun affected cases after corrections. / 全分支审阅后复测，报告已测与未测项。
- [ ] Commit `record reproducible subagent performance and size comparisons`. Keep the isolated branch unmerged and unpushed pending separate authorization. / 仅在任务分支提交。
