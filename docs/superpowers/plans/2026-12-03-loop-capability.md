# Aleph Session Wakeups Implementation Plan / Aleph 会话唤醒实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Apply the user's selective delegation protocol to independent deliverables and fresh review. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Make `/loop` a discoverable Core Capability for waking the original session by time, event, or model pacing and coordinating ordered work. / 让 `/loop` 通过 Core Capability 按时间、事件或模型节奏唤醒原会话并协调有序工作。

**Architecture** — Keep Gateway cron and session wakeups as two execution targets with one management surface. Wire the canonical Capability host into existing entry points. Use SQLite for loop state and wake intent, the existing session journal for evidence of admitted runs, and existing task, agent, and process stores for their own outcomes. / 分别保留 Gateway 作业和会话唤醒的执行权威，共用管理入口和 Capability 接线。Loop 及其唤醒意图写入 SQLite，已准入运行以现有会话日志为证，任务、Agent、进程结算仍归现有域。

**Tech Stack** — Rust, Tokio, existing SQLite conventions, Zahir, shared protocol, NSH TSX Panel. / 沿用 Rust、Tokio、项目内 SQLite、Zahir、共享协议及 NSH TSX Panel。

**Spec** — [Approved design / 已确认设计](../specs/2026-12-03-loop-capability-design.md)

## Global Constraints / 全局约束

- Use only the `refactor/loop-capability` worktree for edits and local commits. Keep R1–R10 and the harness file ratchet. All dynamic discovery, invocation, subscription and management cross a Capability contract. / 仅在隔离工作树修改并本地提交，遵守 R1–R10 和 Harness 棘轮。动态发现、调用、订阅与管理统一走 Capability。
- One active or paused loop per session. Preserve units, safety floors, caps, `/loop` controls, `aleph cron`, `cron_manage`, `cron.*`, `loop.list` and installed cron-backed loop graphs. Adaptive default is 10 minutes. / 单会话最多一个活动或暂停的 loop，保留既有单位、安全下限、预算及命令和协议。模型节奏默认 10 分钟。
- Bound a batch at 32 independent items and eight concurrent admitted children, subject to existing shared admission. Allow one automatic dispatch attempt per item. / 批次最多 32 个独立项，最多并发准入八个子项，受已有共享限制约束。每项最多自动派发一次。
- Creator authority is revalidated against the original session, project and channel. Existing operators retain visibility and stop rights. Ownerless legacy sessions require an in-conversation principal from trusted ingress that can be revalidated. / 复查创建主体与原会话、项目及通道绑定。管理员保有查看和停止权。无 owner 的旧会话要求会话内可信、可复核主体。
- Use a controlled clock, barriers, test providers and isolated data dirs to make crash and race checks repeatable. Use production Gateway RPCs, real managed Unix processes, and the shared Panel for acceptance. Report execution surfaces actually exercised. / 用可控时钟、屏障、测试 provider 和隔离数据目录固定竞态及崩溃边界。验收覆盖真实 Gateway RPC、Unix 受管进程与共享 Panel，记录实际验证端。

## Review Focus / 审查重点

- A legacy ownerless session can arm through trusted in-session ingress. Panel never substitutes its operator as that principal. / 旧会话可凭会话内可信主体启动，Panel 的操作者不能替代该主体。Task 2.
- A process exits between monitor attach and reading the initial state. Its exit is delivered exactly once via snapshot or notification. / 进程在附加时快速退出，快照与通知合计只交付一次。Task 7.
- A matching terminal task transition races subscription commit or broadcast lag. Its exact registered identity wakes once, including after restart. / 匹配任务终态与订阅提交或消息落后竞争时，按登记对象去重，重启后仍只唤醒一次。Task 4.
- A same-session manual run has no loop origin while a marked wake is interrupted. Resume repairs the former and accounts for the latter only once. / 普通手动轮与中断的带标记唤醒共用会话，恢复只对后者进行一次 loop 结算。Task 3.
- An authorization or instance change arrives while a replacement waits for child cancellation. Stale exit callbacks never wake the replacement. / 替换等待派生工作清理时发生授权或实例变化，旧回调无法唤醒新实例。Tasks 5–7, 9.

## File Map / 文件职责

| Area / 范围 | Placement and ownership / 文件落点与职责 |
|---|---|
| Entry and descriptor / 入口与描述 | `src/gateway/execution_engine/slash_command.rs` parses commands, `src/builtin_tools/{cron_manage,loop_manage}.rs` adapts canonical calls, `src/gateway/handlers/{cron/real,kanban,loop_wakeups,mod}.rs` adapts RPCs. `src/capability/{special,zahir_facade,projection_host}.rs` supplies existing registration and lease gates. `src/bin/aleph-server/commands/start/{capability_init,mod}.rs` mounts production providers. |
| Loop store and runtime / Loop 存储和运行 | `src/looping/{types,mod,store,schedule,coordinator}.rs` owns typed state, transactions, clock and caller-independent coordination. `src/gateway/execution_engine/{gate,execute,loop_wakeup}.rs` owns run admission and settlement. `src/gateway/{continuation_lifecycle,resume_coordinator,fire_gate}.rs` owns retirement, recovery and authorization. `src/session/events.rs` carries run origin. |
| Producers / 生产者 | `src/looping/{task_source,workflow,batch,monitor}.rs` connects producer-owned facts. `src/agents/swarm/tasks/{mod,store/mod,store/crud}.rs` and `src/workflow/{def,compile}.rs` own task reads, workflow materialization and cancellation. `src/gateway/subagents/mod.rs` owns native batch child runtime admission. `src/builtin_tools/{bash_exec,process_registry}.rs` and `src/sandbox/live_tail.rs` own process execution and observations. |
| Shared UI / 共享界面 | `shared/protocol/src/{lib,loop_wakeups}.rs` exports session wakeup wire types. `interfaces/panel/modules/{ScheduledJobs,SessionWakeups,SessionWakeupEditor,ProjectBoard}.tsx` renders and operates on projected state. `interfaces/panel/App.test.tsx` covers its navigation, SDK requests and notifications. |
| Evidence / 验证证据 | Extend `tests/cron_probe/gateway.rs`, add `tests/loop_wakeups_gateway.rs` for the live endpoints and a focused `qa/nsh_s2_shell/verify_loop_wakeups.py` for the release journey using the existing QA harness. Update feature locator and the affected reference contracts together. |

---

## A. Entry and Timers / 入口及定时

### Task 1 — Complete cron routing / 接通 Cron 入口

**Files** — Modify `src/gateway/execution_engine/slash_command.rs`, `src/tool_metadata/registry/registration.rs`, `src/builtin_tools/cron_manage.rs`, and `tests/cron_probe/gateway.rs`.

**Interfaces** — `parse_cron_manage_args(args: &str) -> Result<CronManageArgs, String>` feeds the existing registry invocation path. Domain operations remain owned by `CronService` behind the existing registered handler and scoped Gateway adapter. The parser treats positional action, flags and inline JSON as alternative wire forms for the same `CronManageArgs`.

- [ ] Add regressions `cron_manage_positional_and_flag_forms_bind_typed_action` and `cron_manage_create_is_visible_to_rpc_in_same_scope`. Assert `/cron manage list` equals `--action list` and typed JSON. Create with explicit name, instruction and typed schedule, verify `cron.list`, run/history, scoped denial and the actual cron session key. Bare `/cron` keeps its current resolution.
- [ ] Run `cargo test -p alephcore --lib cron_manage` and `cargo test -p alephcore --features test-helpers --test cron_probe gateway`. Verify the positional-action test fails because the current parser omits `action`.
- [ ] Apply the typed adapter after longest-match resolution, preserve `--` and quoted flag values as appropriate to the existing parser, and publish syntax that provides the required create fields. Keep shared validation in `CronManageArgs` and `CronService`. Audit CLI, RPC, Panel history and cron-backed loop graph callers against the same service.
- [ ] Rerun both test commands and `just check-rpc-wiring`. Commit `fix: route cron slash arguments to the canonical capability`.

### Task 2 — Mount scoped loop operations and storage / 装配权限化 Loop 接口与存储

**Files** — Modify `src/looping/{mod,types}.rs`, `src/builtin_tools/loop_manage.rs`, `src/gateway/handlers/{mod,kanban}.rs`, `src/gateway/execution_engine/slash_command.rs`, `src/capability/projection_host.rs`, `src/bin/aleph-server/commands/start/{mod,capability_init}.rs`, and `shared/protocol/src/lib.rs`. Create `src/looping/store.rs`, `src/gateway/handlers/loop_wakeups.rs`, and `shared/protocol/src/loop_wakeups.rs`.

**Interfaces** — `LoopStore::open(path: &Path) -> Result<LoopStore>` and `LoopRegistry::with_store(store: LoopStore) -> Result<LoopRegistry>` preserve existing callers' registry methods. `LoopKey { session_id: String, instance_id: u64 }` identifies an instance. `LoopOperation`, `LoopView`, and `LoopOperationResult::{Row, Rows}` are shared request/projection types. Use one async `execute_loop_operation(registry: &LoopRegistry, context: &CapabilityCallContext, operation: LoopOperation) -> Result<LoopOperationResult>` for `start/status/list/update/pause/resume/stop/stop_all` and scoped projection. Retain `loop.list` response shape and expose `loop.wakeup.manage` as its typed action companion through the existing RPC registry. Every external call uses the mounted Task provider and Zahir's existing `invoke_special` lease path.

- [ ] Add `loop_task_provider_is_mounted_and_controls_use_one_authority`, `operator_can_stop_and_cannot_activate_another_owners_loop`, and `ownerless_activation_requires_trusted_in_session_identity`. Assert real `describe`/`resolve` sees the provider, stale lease fails, slash/tool/RPC read the same scoped revision, a forged origin is rejected, and persisted rows reload into a new registry. Verify schema preserves existing Project Board fields.
- [ ] Run `cargo test -p alephcore --lib loop_manage` and `cargo test -p alephcore --lib loop_wakeup`. Confirm new coverage fails against the in-memory-only path and absent provider.
- [ ] Persist loop state, original principal/bindings, instance and revision in `LoopStore`. Use transaction compare-and-set for control and update. Share auth with the existing run gate, keeping ownerless in-session support when trusted author is revalidatable. Route the extant adapters through the live descriptor, call, lease and store. Keep the current timer owner until Task 3 lands. Durable state is projected for display at this step, with restart arming introduced in Task 3.
- [ ] Rerun both commands and `just check-capability-wiring`. Commit `feat: mount durable session loop controls as a capability`.

### Task 3 — Cut over timer delivery and recovery / 迁移定时派发与恢复

**Files** — Create `src/looping/{schedule,coordinator}.rs` and `src/gateway/execution_engine/loop_wakeup.rs`. Modify `src/looping/{mod,types,store}.rs`, `src/session/events.rs`, `src/gateway/execution_engine/{mod,execute,gate,slash_command}.rs`, `src/gateway/{resume_coordinator,continuation_lifecycle}.rs`, `src/gateway/inbound_router/command_handler.rs`, `src/thinker/layers/timer_loop.rs`, `src/orchestrator/harness_bridge/context_blocks.rs` and production start/shutdown wiring.

**Interfaces** — `LoopTrigger::{Fixed, Calendar, Adaptive, Event}` and `WakeReason::{Schedule, Event}` carry typed values. A loop stores its clock and event selectors together so a mixed trigger can coalesce. Wire `/loop <interval> <prompt>` and `/loop <prompt>` at this step, and route bare `/loop` to status and help. `WakeIntent { key: LoopKey, wake_id: Uuid, reasons: Vec<WakeReason> }` is persisted with a bounded coalesced reason set. `LoopWakeSink::signal(&self, key: &LoopKey, reason: WakeReason) -> Result<()>` and `LoopWakeSink::settle(&self, origin: &LoopWakeOrigin, settlement: RunSettlement) -> Result<()>` are async Core entry points. `LoopWakeOrigin { key: LoopKey, wake_id: Uuid, run_id: String }` is stored with the first synthetic input. `ExecutionEngine::dispatch_loop_wake(&self, intent: WakeIntent) -> Result<WakeDispatch>` uses the existing `admit_run` and submits a normal turn tied to that origin. `WakeDispatch::{Busy, Rejected, Admitted}` distinguishes pre-admission refusal from durable dispatch. Add `LoopOperation::SetNextWake { wake_id: Uuid, delay_ms: u64 }` for model pacing. The authorized wake turn may submit it or stop. Validate the existing safety floor and bounds, and rebase only the adaptive clock.

- [ ] Add `fixed_calendar_and_adaptive_use_eligible_future_slots`, `one_pending_wake_survives_manual_turn`, `stopped_or_rebound_instance_cannot_cross_admission`, and `manual_resume_and_interrupted_loop_share_a_session`. Assert fixed registration anchors, calendar zone transition, adaptive 600-second default, existing iteration and deadline floors, clock and event coalescing into one pending ID, original session, one generation-fenced admitted run, and explicit resume at the next trigger. Inject crashes before evidence, after the origin and at terminal evidence. Assert no second execution after the boundary, one iteration consumed, durable token reconciliation, and pause on unaccounted token-bounded attempts. Cover ordinary `/goal` and cron re-entry paths.
- [ ] Run `cargo test -p alephcore --lib looping` and `cargo test -p alephcore --lib gateway::resume_coordinator`. Witness failures on busy coalescing and restart before switching production ownership.
- [ ] Use `tasks/shared/schedule.rs` for time math. Record intent, then acquire the existing run slot, recheck origin/authority/revision/bounds, and stamp execution origin before a model can run. Wire release/settlement notifications and mount the only loop clock worker after restore dependencies become ready. Store known outcome and usage idempotently. Repair recovery per marked run with `ResumeCoordinator`, keep manual runs on their original path, and cancel only the exact admitted loop run on Stop. In the same cutover remove old timer decision and naked-loop rescue callers, prune bypasses and prompt branches now unused, and preserve active guidance for typed adaptive pacing.
- [ ] Rerun both commands plus `cargo test -p alephcore --lib gateway::execution_engine`, `just check-wiring` and `git diff --check`. Commit `feat: drive loop turns from persisted gateway wakeups`.

## B. Events and Coordinated Work / 事件和协同执行

### Task 4 — Mount task event subscriptions / 接入任务事件订阅

**Files** — Create `src/looping/task_source.rs`. Modify `src/looping/{types,store,coordinator}.rs`, `src/gateway/execution_engine/slash_command.rs`, production Capability initialization and `tests/loop_wakeups_gateway.rs` and `Cargo.toml`.

**Interfaces** — `LoopEventSelector::CoordTask { task_id: String, outcomes: Vec<TaskOutcome> }` is accepted by `/loop event <source> <id> <prompt>` and `LoopOperation`. `subscribe_task(loop_key: &LoopKey, selector: &LoopEventSelector) -> Result<SourceObservation>` registers a scoped Zahir EventSource/Subscription lease and feeds `LoopWakeSink::signal`. `SourceObservation { source_id: String, revision: i64, terminal: Option<TaskOutcome> }` carries the authoritative baseline or reconciliation result.

- [ ] Add `task_subscription_baseline_races_and_lag_deliver_once` and `task_subscription_source_revocation_blocks_later_wakes`. Assert an already-terminal initial snapshot returns status without a turn, post-snapshot terminal change produces one original-session turn even before registration commit, lag and restart read registered IDs back, and scope or lease changes reject new signals.
- [ ] Run `cargo test -p alephcore --features test-helpers --test loop_wakeups_gateway task_subscription`. Declare the integration target with `required-features = ["test-helpers"]` in `Cargo.toml`. Verify the integration test detects the missing producer path.
- [ ] Subscribe then snapshot from the existing TaskStore observation/revision API. Persist source identity and baseline, feed typed `AlephEvent` notifications into targeted reads, recheck on lag and restart, and deduplicate by authoritative source/version. Reuse existing task management and GoalWait's read-back pattern. Register leases under the originating session and close them on retirement, source withdrawal or replacement.
- [ ] Rerun the integration command and `cargo test -p alephcore --lib goal_wait`. Commit `feat: wake session loops from scoped coordination events`.

### Task 5 — Materialize and supervise ordered workflow runs / 物化并监督有序工作流

**Files** — Create `src/looping/workflow.rs`. Modify `src/workflow/{def,compile}.rs`, `src/agents/swarm/tasks/{mod,store/mod,store/crud}.rs`, `src/looping/{types,store,coordinator,task_source}.rs`, and `tests/loop_wakeups_gateway.rs`.

**Interfaces** — `WorkflowDef::validate_ordered(&self) -> Result<()>` validates a resolved one-chain definition. `materialize_ordered(def: &WorkflowDef, inputs: &RunInputs, target: &OrderedWorkflowTarget<'_>, store: &dyn CoordTaskStore) -> Result<MaterializedWorkflow>` reuses existing row construction. `OrderedWorkflowTarget<'a>` carries stable run ID, definition revision, team ID and origin session. `CoordTaskStore::create_workflow_tasks(&self, run_id: &str, tasks: Vec<NewCoordTask>) -> Result<Vec<CoordTask>>` commits an idempotent canonical run in one transaction, with stable step IDs and transactionally resolved predecessor IDs. `LoopOperation::{StartWorkflow, AttachWorkflow}` records ownership mode and observes canonical run tasks through Task 4. Launch accepts a registered definition or a list of stage definitions for one objective. Compile the explicit list into the same typed chain before validation.

- [ ] Add `ordered_workflow_replays_one_atomic_materialization`, `ordered_workflow_gates_failure_and_human_review`, and `stop_cancels_started_workflow_and_detaches_attached_workflow`. Assert two stages ordered, cancellation or failure prevents successor dispatch, clarification/review wakes once then blocks successors, and existing parallel/failure-tolerant registrations are rejected only at this entry. Inject insertion failure and a retry with the same run ID. Verify a later stale terminal result reaches the task journal only.
- [ ] Run `cargo test -p alephcore --lib workflow::compile` and `cargo test -p alephcore --features test-helpers --test loop_wakeups_gateway workflow`. Observe the failed rollback or absent ordered contract before implementing.
- [ ] Share the lowering logic with existing `materialize`, preserve general workflow callers, reserve the loop-child link before materialization, and commit a full ordered run atomically. Use TeamDispatcher for progression and TaskStore's canonical cancellation transition for owned work. Persist cleanup intent and continue it on recovery. Show cleanup in progress and hold replacement until all owned children settle or their interruption is recorded. Feed human gates and terminal completion through typed loop signals.
- [ ] Rerun both commands plus `cargo test -p alephcore --lib team::task_control`. Commit `feat: supervise ordered workflows through session wakeups`.

### Task 6 — Supervise bounded native subagent batches / 监督有界子 Agent 批次

**Files** — Create `src/looping/batch.rs`. Modify `src/gateway/subagents/mod.rs`, `src/agents/subagent_tool/spawn.rs`, `src/looping/{types,store,coordinator}.rs` and `tests/loop_wakeups_gateway.rs`.

**Interfaces** — `LoopOperation::StartBatch` takes `Vec<BatchItem>`. Each `BatchItem` uses the existing typed spawn request, with stable item/dispatch IDs. `SubagentsCapability::launch_supervised(&self, owner: &LoopBatchOwner, request: BatchItem) -> Result<BatchAdmission>` is async, reusing the native gate, owned cancellation and completion. Store the batch summary and references to child outcomes. Send `LoopEventSelector::BatchSettlement` to the same coordinator.

- [ ] Add `batch_limits_share_native_admission`, `batch_restart_does_not_repeat_ambiguous_dispatch`, and `stale_batch_callbacks_cannot_wake_replacement`. Assert 33 items fail before dispatch, 32 accepted items observe at most 8 in flight and obey a lower shared limit, user-supplied model/environment survive, and launched child results arrive through one aggregate wake. Race replace, Stop, and run completion. Restart after the child's dispatch boundary and verify no duplicate launch.
- [ ] Run `cargo test -p alephcore --features test-helpers --test loop_wakeups_gateway batch` and `cargo test -p alephcore --lib subagent_tool`; verify integration fail case before adding the provider.
- [ ] Bind child supervision to the loop instance with native cancellation and durable dispatch correlations. Use one automatic attempt and permit resubmission solely on explicit pre-launch failure. Record unsuccessful/uncertain settlement and drain owned children on retire/revoke. Keep ordinary subagent launches on their existing parent-run path.
- [ ] Rerun both commands. Commit `feat: add bounded native subagent batches to session loops`.

### Task 7 — Monitor existing background processes / 监视现有后台进程

**Files** — Create `src/looping/monitor.rs`. Modify `src/builtin_tools/{bash_exec,process_registry}.rs`, `src/sandbox/live_tail.rs`, `src/looping/{types,store,coordinator}.rs` and `tests/loop_wakeups_gateway.rs`.

**Interfaces** — `LoopOperation::{AttachProcess, StartMonitoredProcess}` records observe-only or owned mode. `ProcessRegistry::observe_owned(&self, process_id: &str, scope: &ProcessOwnerScope) -> Result<ProcessObservation>` returns an authorized state snapshot and bounded updates with the newest nonempty `LiveTail` sample time. `ProcessObservation` carries success, failure, cancellation or the live observation handle. Events go through `LoopEventSelector::Process` and `LoopWakeSink::signal`.

- [ ] Add `monitor_short_lived_process_settles_once`, `monitor_wakes_once_per_silent_period_and_after_fresh_output`, and `monitor_started_child_cancels_owned_process_after_stop`. Use real Unix processes for success, failure, and output-then-silence; a fake clock for inactivity. Assert independent attach survives Stop, owned process is cancelled, wrong owner fails, short-lived exit is delivered once from authorized evidence, and an unverifiable process after restart is interrupted.
- [ ] Run `cargo test -p alephcore --features test-helpers --test loop_wakeups_gateway monitor` and `cargo test -p alephcore --lib process_registry`; observe missing authorized monitor support before implementation.
- [ ] Reuse managed `bash` start, ownership, output and exit journal. Subscribe before reading state and track the last nonempty write using monotonic time. Rearm inactivity after new output. Persist launch-correlated cleanup for owned commands, retain runtime handles only in memory, and detach observe-only attachments on Stop. Fence every callback by instance and subscription lease.
- [ ] Rerun both commands. Commit `feat: wake session loops on managed process observations`.

## C. Panel and Acceptance / 界面与验收

### Task 8 — Manage wakeups in Scheduled Jobs / 在 Scheduled Jobs 管理会话唤醒

**Files** — Create `interfaces/panel/modules/{SessionWakeups,SessionWakeupEditor}.tsx`. Modify `interfaces/panel/modules/{ScheduledJobs,ProjectBoard}.tsx`, `interfaces/panel/App.test.tsx`, shared protocol `shared/protocol/src/loop_wakeups.rs`, Gateway loop adapter and its event registration.

**Interfaces** — `loop.list` returns the scoped typed projection while retaining existing Project Board fields. `loop.wakeup.manage` accepts `LoopOperation`. `loop.wakeup.changed` is sent after a successful store commit and contains only scoped invalidation data. Shared Panel uses the existing SDK calls/subscription API and opens the selected session through its existing navigation path.

- [ ] Add Panel tests `session wakeups create edit pause resume stop and open` and `session wakeups resnapshot on commit and reconnect`. Assert the editor sends the chosen owned session and typed trigger, disabling unsupported actions from the server's allowed actions. Cover empty, denied and pending cleanup states. Keep existing cron edit, run, history and delete tests.
- [ ] Run `just panel-tsx-test`. Verify it fails on missing session wakeup controls before wiring.
- [ ] Render Gateway Jobs and Session Wakeups sections inside existing Scheduled Jobs. Offer fixed, calendar with time zone, adaptive, and allowed typed event triggers. Show trigger and waiting source or deadline, status, previous wake, and permitted actions. Subscribe then read, reread on connection changes and invalidate only from scoped notifications. Route to the target session through existing navigation. Keep Core as owner of eligibility and validation, and render the existing cron editor in Gateway Jobs.
- [ ] Rerun `just panel-tsx-test` and `just panel-tsx-web`. Commit `feat: manage session wakeups in scheduled jobs`.

### Task 9 — Prove production journeys and reconcile references / 验收生产旅程及参考文档

**Files** — `tests/loop_wakeups_gateway.rs`, `qa/nsh_s2_shell/verify_loop_wakeups.py`, `docs/reference/{FEATURE_LOCATOR,TOOL_SYSTEM,DESKTOP_SHELL,PROCESS_MANAGEMENT}.md` and `docs/README.md` where their current descriptions require correction.

**Interfaces** — QA drives release `aleph-server` via production slash/RPC, uses a controlled provider and real managed process, and drives the shared Panel against the same Gateway. Assert based on observed session journal and producer outcomes. No new product surface is required by QA.

- [ ] Exercise isolated real Gateway journeys. Assert upstream effects and one admitted original-session turn for timer, task, workflow, batch and process monitor, under manual-turn contention and after restart. Verify capability discovery, scopes, replacement/cancel race, Panel management and preexisting cron history. Record actual binary, platforms and outcomes in a repo evidence run note only if warranted by existing project practice.
- [ ] Inspect all retired routes and tests for dead timer aliases, old branch guards and stale prompt paths. Check `just check-wiring`, `just panel-tsx-test`, `cargo test -p alephcore --features test-helpers --test cron_probe --test loop_wakeups_gateway`, `cargo test -p alephcore --lib` and `git diff --check`. Run the real QA path with the existing platform harness and disclose any unavailable surface or surviving baseline failure.
- [ ] Rewrite current reference entries bilingually for ownership, lifetime, status, operational recovery and file locations, preserving historical records. Keep an independent final branch review scoped to the approved spec and production evidence. Fix blocking findings, verify clean branch and that the main checkout remains untouched. Commit `docs: document and verify Aleph session wakeups`.
