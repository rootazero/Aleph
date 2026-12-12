# Mode profiles implementation plan / 模式声明实施计划

> 实现已提交至 `880f195464`。下方保留原始计划，实际执行、平台差异与测试范围见[验收回执](../runs/2026-12-12-mode-profiles.md)。 / Implemented in `880f195464`. The original plan follows. See the [verification report](../runs/2026-12-12-mode-profiles.md) for actual runs, platform differences and test scope.

**Goal:** Auto selects a workflow for user turns. Tasks preserve their tools and use a declared, inherited, or base mode. / 用户轮次由 Auto 选择流程。任务保留工具，依次采用声明、继承或基础模式。

**Architecture:** Rust Core resolves a typed profile once per turn through the existing `ModeHost`. Zahir checks scope and leases. The shared Harness executes the turn. / Rust Core 通过已有 `ModeHost` 按轮确定声明，Zahir 复验作用域和租约，薄 Harness 执行。

**Tech Stack:** Rust, Tokio, serde, SQLite, NSH Panel, TUI, Python QA.

**Spec:** [Approved design / 已批准设计](../specs/2026-12-12-mode-profiles-design.md) · `6014c3f95f`

## Global Constraints / 全局约束

- Work under `.worktrees/auto-mode` on `feature/auto-mode`. Compare against `ef5a27fed3`. Keep build outputs and logs isolated. / 在隔离分支上工作，按同一基线比较，构建产物与日志分开保存。
- Keep `auto` as the default choice and `chat`, `code`, `design`, `work` as the only execution IDs. Preserve explicit user choices and old run snapshots. / 保留个人显式选择和旧快照。任务不得声明 `auto`。
- Model inference only on new human Auto turns, at most once, within five seconds and the remaining turn budget. Keep memory visibility, provider generation checks, cancellation, and Core authorization intact. Use only Flash variants of DeepSeek. / 只给新用户 Auto 轮次做一次以内的语义路由，受五秒和本轮剩余时间限制。保持可见性、取消和授权条件。
- Record failing and passing commands per change. Run `cargo test --locked -p alephcore --lib <filter>` for each Rust filter below. Commit only named task files after checks. / 逐项保存失败与通过结果。下文 Rust 筛选使用此命令。各步只提交本任务文件。

## Review Focus / 审阅重点

1. Old automatic team Work stamps must not override new task policy. Personal Work must survive. / 区分旧团队标记和个人选择。T2, T6.
2. A queued task created during Code must not acquire a parent by accident. / 仅创建任务不构成委托。T4, T5.
3. A replacement during routing must not mix two profile versions. / 并发替换不混用声明。T1.
4. A rejected update must not erase the prior declaration. A clear must survive restart. / 无效更新保持原值，清空后重启仍有效。T3, T4.
5. A new scheduler run sees edits while a resumed run retains its decision. / 调度新运行与同轮恢复分开测试。T2, T5.

## T0. Establish a reproducible baseline / 记录可复现基线

**Files:** `qa/auto_mode_gateway.py`, `qa/auto_mode_dual.py`, `qa/nsh_s2_shell/desktop_ipc.py`, `qa/nsh_desktop_ipc_windows.py`, `qa/gateway_network_access.py`, new `qa/mode_profiles_bench.py`.

**Interfaces:** Keep `desktop_rpc(endpoint, *, name, observe_event)` and the same framed RPC calls. Produce `python qa/mode_profiles_bench.py <server> <output>` with per-run JSON and aggregate counts. / 保持同一帧协议，输出逐轮 JSON 和汇总。

- [ ] Capture `cargo build --locked -p alephcore --bin aleph-server` before product edits. Store a separate hashed baseline binary. Record host, feature flags, revision, tool versions, and fixture versions. / 保存基线二进制、哈希和环境。
- [ ] Run `python qa/auto_mode_gateway.py <server> <output> --interrupts` and `python qa/auto_mode_dual.py <server> <output>` without `--baseline`. That switch expects an older Work default. On Windows reproduce the Unix socket failure and use the existing named pipe opener and verified endpoint. Keep framing, readiness, timeouts, and event callbacks. / 两版均按 Auto 回放，Windows 复用命名管道，禁止跳过断言。
- [ ] Add `test_replay_counts` with `assert automatic_calls == eligible_turns` for the well-formed fixture and `assert manual_calls == 0`. Capture prompt, schema byte counts, reason, elapsed routing time, first nonempty text time, and error state without logging user secrets. / 以固定输入确认脚本实际经过路由，并记录回退和耗时。
- [ ] Capture the baseline side of one warmup and five paired repetitions, each in a separate fresh home with the same scripted provider. Finish the comparison in T7. Exclude warmup and forced timeout trials from distributions. Retain failures. / 先测基线，预热一次，正式五组，T7 配对比较。
- [ ] Save raw evidence under ignored `graphify-out/scan/verification/` outside the product sources. Commit `test(mode): make baseline replay reproducible` after the fixture checks pass. / 原始证据与可复现脚本分开保存。

## T1. Centralize executable profiles / 统一模式声明

**Files:** `src/config/types/policies/session_mode.rs`, `src/capability/mode.rs`, `src/capability/mode/tests.rs`, `src/thinker/layers/operating_envelope.rs`, `src/thinker/prompt_builder/mod.rs`.

**Interfaces:** `SessionMode::profile(self) -> &'static ModeProfile`. Store typed tool policy, primary and child guidance, delivery criteria, and public purpose. `ResolvedMode` holds the selected mode and the installed instruction from the same snapshot. / 内置声明定义用途、工具、主从指引与交付要求，解析结果持有同次快照的附加指令。

- [ ] Add `work_profile_is_office_only` with `assert!(work.prompt_line().contains("spreadsheets"))` and `assert!(!work.prompt_line().contains("channels, scheduling, media"))`. Assert each mode has a distinct purpose, both prompt paths, and a round-tripping ID. Run `session_mode` and capture the mismatch.
- [ ] Move current tool additions, subtractions, shared browser rules, deferrals, and both prompt paths under each built-in declaration. Keep the empty and `*` escape hatches and MCP exemptions. Remove the duplicate purpose match from `ModeHost`. / 收拢已有分区，保留通用延后规则与显式关闭开关。
- [ ] Test `replacement_does_not_mix_profiles` by pausing inference, replacing the candidate and checking `Err(RouteError::Revoked)`. Assert a private instruction never appears in the routing prompt. Run `capability::mode` before and after wiring the shared fixed and Auto resolver. Preserve the external installation API. / 复验同代租约，路由只读公开用途。
- [ ] Re-run both filters and `operating_envelope`. Commit `refactor(mode): derive routing and execution from built-in profiles`.

## T2. Separate task purpose from presentation / 分离任务用途和工具呈现

**Files:** `src/gateway/execution_engine/{mod.rs,turn_mode.rs,turn_mode/tests.rs,run_loop/inner.rs,execute.rs,slash_command.rs}`, `src/teams/{run_mode.rs,broadcast/mod.rs,dispatcher/runner.rs}`, `src/tools/turn_context.rs`, `src/agents/subagent_spawner/{mod.rs,tests.rs}`, `src/session/events.rs`, `src/gateway/resume_coordinator.rs`.

**Interfaces:** `TaskMode { declared: Option<SessionMode>, inherited: Option<SessionMode> }`, `TaskMode::resolve(self) -> SessionMode`. `Decision` carries `ToolPresentation::Profile` or `ToolPresentation::PreserveConfigured`. Use typed Core inputs for task provenance. / 先按来源分流，再独立决定工具呈现，拒绝外部伪造的继承关系。

- [ ] Update `mode_route_only_for_new_human_turns`. Assert `background.mode == SessionMode::Chat`, `team.mode == SessionMode::Chat`, `inherited.mode == SessionMode::Design`, and one model call across the original sequence. Add `resume_does_not_read_new_declaration` with a Code snapshot and new Design declaration. Run `turn_mode` to show Work leakage. / 先复现后台和团队兜底，再锁定恢复优先级。
- [ ] Add `required_profile_unavailable` for explicit, inherited, restored, and fallback modes. Assert a visible error and zero execution calls when the required mode is removed. Add a direct-tool check for unchanged permission denial and zero routing calls. Run `turn_mode` and `slash_command` before and after. / 卸载必需模式时显式失败，直达工具不得绕过权限。
- [ ] Resolve resume from the run envelope first. For trusted tasks choose declaration, then explicit parent, then Chat. Keep human request, session, and global precedence. Reject missing required profiles. Retain queue and busy-input behavior. Remove `TEAM_RUN_MODE` stamping and migrate its consumers with T6 in the same integration change. / 不向个人偏好写入任务结果，不保留常量兼容层。
- [ ] Assert `team_keeps_member_tools` sees granted `task_create` and excludes an unauthorized tool. Apply configured presentation on task paths before `project_request_tools`, keeping shared browser and MCP deferrals. Delete Work-specific child suppression. Supply the parent mode in the authorized turn context. / 任务、团队、子代理沿用原工具边界。
- [ ] Run `turn_mode`, `teams::run_mode`, `subagent_spawner`, `session_mode`, `resume_coordinator`, and T6 checks. Land T2 and T6 together as `refactor(mode): separate task decisions from tool visibility`.

## T3. Carry cron declarations through storage and firing / 接通定时任务

**Files:** `src/tasks/cron/{config.rs,store.rs,service/ops.rs,service/concurrency.rs,executor.rs}`, `src/gateway/handlers/cron/real.rs`, `src/builtin_tools/cron_manage.rs`.

**Interfaces:** `CronJob`, `CronJobView`, and `JobSnapshot` expose `execution_mode: Option<SessionMode>`. `CronJobUpdates` distinguishes absent, clear, and set through `Option<Option<SessionMode>>` with explicit null-aware boundary decoding. / JSON 字段名为 `execution_mode`。新增或读取缺省为未声明，更新省略保留，`null` 清除。

- [ ] Add `cron_execution_mode_round_trip` asserting old rows load with `None`, setting Work survives SQLite reopen, omission keeps Work, invalid `auto` and unavailable modes preserve the old row, and `null` persists `None`. Run `tasks::cron` before the change.
- [ ] Wire the RPC and tool through the shared validator. Serialize the optional value in the existing job JSON. Copy it into each new fire snapshot and hand it to T2. Keep delivery, approval, and fire-time authority independent. / 每次触发读取当次声明，不改变投递与授权。
- [ ] Confirm `cron_reloads_mode_on_new_fire` records Work then Design across two runs with zero routing calls. Run `tasks::cron`, `handlers::cron`, and `cron_manage`. Commit `feat(cron): carry declared modes through job dispatch`.

## T4. Compile and dispatch team declarations / 接通团队和工作流

**Files:** `src/tasks/coordination/{mod.rs,store/crud.rs}`, `src/builtin_tools/task_manage/{create.rs,update.rs}`, `src/gateway/handlers/teams/tasks.rs`, `src/workflow/{def.rs,compile.rs}`, `src/teams/dispatcher/{schedule/mod.rs,runner.rs}`, `src/builtin_tools/team/delegate.rs`.

**Interfaces:** `WorkflowStepDef.execution_mode: Option<SessionMode>`. Store concrete IDs at `CoordTask.metadata.execution_mode`. Pass T2's `TaskMode` into `execute_member_task` alongside existing model and effort settings. / 步骤编译和手动创建使用同一声明。调度派发与显式委托分别确定来源。

- [ ] Add `agent_step_lowers_execution_mode` with `assert_eq!(task.metadata["execution_mode"], "code")`. Reject `auto`, unknown modes, and declarations on clarify or collect steps. Check legacy workflow loading. Run `workflow::` to capture failure.
- [ ] Validate task metadata through the shared write boundary for tools and RPCs before mutation. Keep the author pin and existing merge-patch semantics. Test omission, `null`, rejected updates, and persistence in `tasks::coordination`. / 保留元数据作者和原有部分更新语义。
- [ ] Compile Agent declarations to coordination metadata. On new dispatch read the latest stored declaration. Direct delegation binds the parent when available. Test `queued_does_not_inherit_creator` for Chat, `direct_delegate_inherits_code` for Code, and `explicit_acp_mode_rejected` for zero external sends. Preserve normal ACP dispatch without a declaration. / 独立排队不继承创建轮，拒绝外部目标不支持的显式声明。
- [ ] Run `workflow::`, `tasks::coordination`, `teams::dispatcher`, `task_manage`, and `team::delegate`. Commit `feat(teams): resolve task and workflow mode declarations`.

## T5. Preserve explicit loop inheritance / 保留循环继承

**Files:** `src/looping/{types.rs,control.rs,store.rs,runtime.rs}`, `src/gateway/execution_engine/{execute.rs,run_loop/inner.rs}`.

**Interfaces:** `LoopState.inherited_mode: Option<SessionMode>` with legacy absence. Thread this value through `continuation_request` and the existing native batch launch. / 仅在确认父子关系时保存父轮具体模式，复用已有循环状态。

- [ ] Add `reopened_batch_inherits_parent` with `assert_eq!(restored.inherited_mode, Some(SessionMode::Design))`. Check a legacy row resolves to Chat with a personal Work preference. Run `looping::` before implementation.
- [ ] Capture the resolved mode at explicit loop handoff. Restore it for batch and regular continuations after restart. Route both through T2, removing the native batch fallback to Work. Keep grants, workspace checks, cancellation, and budgets intact. / 测试重启后普通续跑和批处理，保留工作区与预算校验。
- [ ] Check `retry_same_run_keeps_id` and `redispatch_new_run_reads_edit` with Code then Design. Run `looping::`, `continuation_request`, and `native_loop_batch`. Commit `fix(loop): retain resolved parent mode across continuations`.

## T6. Align readback and locks with T2 / 同步修正客户端回读

**Files:** `src/gateway/{session_snapshot.rs,handlers/chat.rs,handlers/agent.rs,handlers/session/db_handlers/modify.rs}`, `src/builtin_tools/sessions/set_mode_tool.rs`, `interfaces/panel/{modules/Chat.tsx,App.test.tsx,modules/chat/sessionModes.test.ts}`, `interfaces/tui/src/tui/{commands.rs,app/tests.rs}`.

**Interfaces:** Keep `SessionSnapshot.fixed_mode`, `mode`, `default_mode`, and `mode_route` wire formats. / 现有协议分别承载锁定状态、个人选择、缺省值和按轮路由。

- [ ] Test `team_snapshot_tracks_matching_run` with old Work history, an active Design run, no matching record, and stale cross-run results. Expect the matching concrete ID or Chat before the first run. Test explicit personal Work separately. Run `session_snapshot` before editing.
- [ ] Derive the locked mode from matching run evidence. Block user changes at every existing team entry. Remove hard-coded Work from diagnostics. Keep the Auto selector pinned to the preference and task outcomes out of personal metadata. / 团队锁定不变，不用过期结果覆盖当前轮。
- [ ] Run `session_snapshot`, `set_mode_tool`, `cargo test --locked -p aleph-tui --lib mode`, `nsh test interfaces/panel/modules/chat/sessionModes.test.ts`, and mode-related `App.test.tsx` cases. Inspect the rendered lock, reset, and fallback if UI code changes. Commit with T2.

## T7. Verify, review, and publish evidence / 验收与校对

**Files:** `qa/auto_mode_cases.jsonl`, T0 fixtures, `docs/reference/{MODE_SYSTEM.md,FEATURE_LOCATOR.md,SUBSYSTEM_ROUTING.md,WORKFLOW_TEMPLATES.md}`, new `docs/superpowers/runs/2026-12-12-mode-profiles.md`.

- [ ] Add matched requests for explaining a report metric, writing the report, coding a generator, and prototyping the page. Include ambiguous, follow-up, topic-switch, and non-office requests. Check expected outcomes `[chat, work, code, design]` separately from scripted transport results. / 分类准确率与协议验证分开报告。
- [ ] Repeat T0 with the candidate. Compare sample counts, fallback rates, schema bytes, median and nearest-rank p95, and production lines on equal scopes. Record build hashes, commands, failures, and model usage. Report unmeasured real-model cases explicitly. / 单列百倍提速和代码减半是否达到，不能以省略调用代替同路径加速。
- [ ] Use the union of edited files plus matching repository production scopes. Exclude generated files, tests, and fixtures. Count Rust test-only items with the same parser on both sides. Report baseline divided by candidate for latency and candidate divided by baseline for size. A missing denominator is unmeasured. / 固定统计口径。性能目标为同路径耗时比至少 100，代码目标为规模比不超过 0.5。单列减少的调用。
- [ ] Run `cargo check --locked -p alephcore --tests`, targeted tests above, `python scripts/capability_wiring_audit.py`, and `git diff --check ef5a27fed3`. Compare any failures with the untouched baseline. Check removals of Work defaults and documentation anchors. / 以相同环境复核失败项，逐条确认旧入口已清理。
- [ ] Update bilingual references and the run receipt. Have an independent reviewer inspect the whole diff and address findings with regression tests. Commit `docs(mode): record task routing guarantees and measurements`. Verify `git status --short` is empty. / 独立审阅后提交，在隔离分支交付。

## Delivery order / 交付顺序

T0 → T1 → T2 with T6 → T3 and T4 → T5 → T7. T3 and T4 may run in parallel on separate worktrees under `.worktrees/` after T2 lands. The lead integrates shared interfaces, runs the combined checks, and owns the final result. / T2 和 T6 原子迁移。定时任务与团队任务在独立工作树并行。主线程负责集成和最终验收。
