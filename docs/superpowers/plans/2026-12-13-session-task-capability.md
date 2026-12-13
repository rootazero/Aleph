# Session Task Capability Implementation Plan / 会话任务清单实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Panel Chat 与 TUI 在输入区上方跟踪同一份已提交清单，默认最多四项，保留当前项。 / Show the same committed checklist above both composers, keeping the active row among up to four collapsed items.

**Architecture:** Rust Core 按项目串行提交 Markdown 和绑定，按会话发布完整快照。Gateway 负责访问检查，共享 Rust 模型处理恢复和选行，两端只适配渲染与输入。 / Core serializes project changes and publishes full session snapshots. Gateway checks visibility. One Rust model reconciles versions and selects rows for both views.

**Tech Stack:** Rust, Tokio, Serde, NSH TSX, Ratatui, Python, Chromium, PTY.

**Spec:** [已批准方案及新增编号要求 / Approved approach with numbering update](../specs/2026-12-13-session-task-capability-design.md)

## Global Constraints

- 基线 `f43154b5c93a1e53175a041e216a4f9f40abd7a1`，仅在 `.worktrees/` 下的隔离分支工作。 / Keep all work on isolated branches under `.worktrees/`. Integrate into `codex/task-capability-chat` only.
- 保留 `scratchpad` 工具及参数、Markdown 与备份、既有审批、提醒、压缩、停机验证、频道进度和旧协议。 / Retain existing tool, storage, approval, prompt, compaction, stop check, channel and legacy behavior. Leave team tasks, scheduling and child activity alone.
- 仅已授权并绑定会话的运行可写。`chat.history` 与 `chat.plan.changed` 共用权限边界。 / Only an admitted, session-bound run may write. No client edits, project-based grants, per-row registrations or checklist data in `capability.event`.
- 从 `#1` 开始，执行中新增项接续历史最大号。`◐` 置顶、`○` 居中、`✓` 沉底，组内编号升序。 / Number from one, append above the previous maximum and sort by status then number. Pin the active row even while scrolling. Never substitute a display number for the tool's zero-based source index.
- 每步先记录失败，再做最小修复和回归。证据存入 `target/investigation/session-plan/`，日志仅用合成数据。 / Capture failures before fixes. Use synthetic data. Reject zero-test passes. Keep raw evidence outside Git.
- 主代理负责基线、Core 和集成。任务 4 与 5 在任务 3 后可并行，任务 6 与 7 在两者通过后分工作树并行。 / Lead owns baseline, Core and integration. Isolate independent delivery and review. Check each diff and rerun gates after merging. Record review findings as regression tests.

## Review Focus

1. 项目别名落到同一文件时写入不能互相覆盖。 / Two names resolving to one file must serialize. T2.
2. 写盘后绑定失败并重启时，读取真实可恢复状态。 / A restart between file and binding writes must recover the actual pair. T2.
3. 排队期间撤销权限，发送时禁止泄露内容。 / Revocation while a frame is queued must prevent delivery. T4.
4. A → B → A 后旧历史迟到，不能清除新状态。 / Reject a late history reply after switching away and back. T5.
5. 展开后清单缩短或窗口变小，输入框仍可用。 / Clamp scroll and preserve input on shrink or resize. T6–7.

---

### Task 1: 复现与对照 / Reproduction and control

**Files:** Create `qa/session_plan/{run,measure,test_measure}.py` and `qa/session_plan/selection_probe.rs`. Reuse `qa/nsh_s3_chat/fixture_provider.py`, `qa/thread_continuity/run.sh`, `qa/btw_tui/drive_btw_frames.py`.

**Interfaces:** `run.py --case {control,live,views} --root PATH --out PATH`, `measure.py --base PATH --candidate PATH --out PATH`. `control` runs on either revision. Add `live` in T4 and `views` in T8.

- [ ] **1.** 写合成脚本和计时自测 / Test `test_control` with `assert final_done == 1`, `assert stale_overwrites == 0`, `assert retained_after_failed_clear` and `assert p95(range(1,101)) == 95`. Use a scripted provider, an actual temporary plan, a failing atomic replacement and reverse-ordered trace/tool fixtures. Keep distinct results for unsupported injection and observed failures.
- [ ] **2.** 从主任务工作树运行 `git worktree add -b codex/task-plan-control ../task-plan-control f43154b5c9`，在对照目录执行 `cargo build --release --locked -p alephcore --bin aleph-server -p aleph-tui --bin aleph-tui`。 / Build the baseline there. Return to the task root. Run `python3 qa/session_plan/run.py --case control --root ../task-plan-control --out target/investigation/session-plan/before`. Record exact reproduction or counterevidence for both suspected failures. Do not manufacture a failing production result.
- [ ] **3.** 固定脚本输入 / Freeze cases `0,1,4,5,100,1000`, final active, all done and objective only. Write JSONL fields `revision,case,phase,trial,elapsed_ns,wire_bytes,error` using a monotonic clock. Measure write request to receipt, submit to visible row, collapsed row selection and reconnect to restored row separately. For selection, compile the probe as a release test inside the TUI widget test module on disposable copies under the task target directory. Call baseline `row_window` and candidate `PlanRows::visible(false)` on identical prebuilt snapshots with `std::hint::black_box`. Measure `PlanRows::new` separately and include it in the end-to-end figure. Keep changed output semantics explicit and report end-to-end rendering separately.
- [ ] **4.** `python3 -m unittest discover -s qa/session_plan` 验证采样、失败统计、百分位及控制用例解析。 / Require passing fixture and statistics tests in `qa/session_plan/test_measure.py`. Retain baseline failure logs.
- [ ] **5.** `git add qa/session_plan && git commit -m 'test(tasks): capture session plan controls and comparable timings'`

### Task 2: 提交边界 / Commit boundary

**Files:** Modify `src/builtin_tools/{scratchpad,scratchpad_registry}.rs`, `src/memory/scratchpad/manager.rs`, `src/context/compact/plan_carry.rs`, `src/verification/scratchpad_goal_verifier.rs`, `src/gateway/handlers/{tools_invoke,chat}.rs`. Create `src/builtin_tools/scratchpad/commit.rs`. Reuse `src/sync_primitives.rs`, `src/tools/turn_context.rs`.

**Interfaces:** `async fn commit(&self, args: ScratchpadArgs) -> Result<ScratchpadOutput>` on `ScratchpadTool`, `fn try_bind(session: &str, project: Option<&str>) -> std::io::Result<()>` in registry. T3 consumes the final `Option<PlanSnapshot>` from `plan_snapshot_dto` before releasing locks.

- [ ] **1.** 加入真实临时目录回归 / Add `failed_clear_keeps_binding` with `assert!(clear.is_err()); assert_eq!(active(key), before)`, `unbound_write_denied` with `assert_eq!(after, before)` over file, binding and revision. Exercise every mutating action, shared handle fallback, explicit project, and unbound `tools.invoke`.
- [ ] **2.** `cargo test --locked -p alephcore --lib scratchpad` 记录旧行为和失败断言。 / Capture failures. Force read errors with invalid UTF-8 and registry replacement errors with a directory at the destination.
- [ ] **3.** 在工具入口验证运行身份 / Require admitted `current_turn_context()` before mutation. Derive the canonical session from that context. Preserve approval policy and prevent direct invocation from borrowing the shared handle. Keep existing read-only consumers.
- [ ] **4.** 复用 `KeyedAsyncLocks::slot` / Lock the session then distinct resolved old/new plan paths in sorted order. Recheck binding after acquisition. Coordinate purge and epoch cleanup with these locks. Never hold sync guards across `.await` or wait for approval inside a write lock. Apply changes to the latest Markdown, preserving explicit status, duplicate-name inheritance and one active item. Only `NotFound` means missing.
- [ ] **5.** `numbers_survive_append_and_restart` 用 `A, B, A`，完成第一项，启动第二项后补入 `D`。 / Assert `assert_eq!(numbers, [1,2,3,4])` and `assert_eq!(statuses, [Done,InProgress,Pending,Pending])` after reload and identical replay. Test deletion of `#4` followed by addition of `#5`, sorting then `complete_item(1)` still targeting `#2`, and clear resetting the sequence. Run step 2 to capture failure.
- [ ] **6.** 在 `manager.rs` 保留复选框、零基下标和存储顺序 / Add `number: Option<std::num::NonZeroU32>` to domain `PlanItem`. Under `## Plan`, persist `<!-- aleph-plan-v1 {"last":4,"numbers":[1,2,3,4]} -->` on its own line with the same atomic write. Decode before editing. Validate length, positive unique numbers and maximum. Fail visibly on invalid marked data or overflow. Fall back to one-based source positions for unmarked files. Keep comments out of task text, prompt and progress. In `plan_carry.rs` allow `None` for reconstructed legacy items and preserve known numbers when available. Update verifier and history test literals. Replace `manager.snapshot().await.unwrap_or_default()` in `set_plan` with propagated read errors. Reuse `resolve_plan_items` with one occurrence queue per trimmed label for number matching and preserve legacy status inheritance independently. Explain full-list append and zero-based targeting in the `scratchpad` tool schema. Never allocate on a read or a retry of the same list.
- [ ] **7.** 先写文件再持久化绑定 / Use existing atomic file write. Persist the candidate binding before swapping the in-memory map. On binding failure restore the prior file or remove a newly created file. If rollback fails return a partial error, reread disk and reconcile affected sessions. Handle cancellation between writes. Remove unused `persist` and its dead-code exemption. Derive receipt and progress from the committed snapshot, removing redundant reads in `progress_parts` and `plan_snapshot`.
- [ ] **8.** `same_file_concurrent_edits` 断言 `assert_eq!(done_count, 2)`，`restart_between_writes` 断言 `assert_eq!(reloaded, durable_pair)`，包含恢复失败、并发清理及取消。 / Cover path aliases, interleaved sessions, cancellation, failed rollback, restart and purge. Run `cargo test --locked -p alephcore --lib scratchpad` and `bash qa/thread_continuity/run.sh checklist`. Require green checks.
- [ ] **9.** `git add src/builtin_tools src/memory/scratchpad src/context/compact/plan_carry.rs src/verification/scratchpad_goal_verifier.rs src/gateway/handlers/{tools_invoke,chat}.rs && git commit -m 'fix(tasks): commit authorized scratchpad changes before rebinding'`

### Task 3: 快照与发现 / Snapshots and discovery

**Files:** Modify `shared/protocol/src/{plan,events}.rs`, `interfaces/tui/src/tui/{render,widgets/tasks_panel}.rs` (测试构造 / test literals), `src/builtin_tools/scratchpad.rs`, `src/builtin_tools/scratchpad/commit.rs`, `src/capability/{owned_resource,projection_host}.rs`, `src/gateway/{mod,handlers/capabilities,handlers/chat,event_emitter/types,execution_engine/event_drain}.rs`. Create `src/gateway/session_plan.rs`.

**Interfaces:** `PlanStamp { instance_id: String, revision: u64 }` with decimal string wire revision, `PlanChanged { session_key: String, plan_stamp: PlanStamp, plan: Option<PlanSnapshot> }`, `async fn read_committed(session: &str) -> Result<PlanChanged, AlephError>`, `fn registration() -> OwnedResource`. Optional `plan_stamp` on history and both `RunSummary` types.

- [ ] **1.** `plan_stamp_wire` 验证 `assert_eq!(wire["revision"], "18446744073709551615")`，`plan_clear_requires_field` 验证 `assert!(decode(missing_plan).is_err())` 和 `assert_eq!(decode(explicit_null).unwrap().plan, None)`。 / Reject invalid revisions, missing event fields and empty identities. Accept old history without a stamp.
- [ ] **2.** `cargo test --locked -p aleph-protocol --lib plan::` 先确认缺类型或断言失败。 / Confirm the new contract is absent.
- [ ] **3.** 复用 `PlanSnapshot` / Add optional `number: Option<std::num::NonZeroU32>` to wire `PlanItem` and copy it through `plan_snapshot_dto`. Test `numbered_plan_wire` with `assert_eq!(wire["items"][0]["number"], 1)` plus old payloads with no number. Keep the array in **source order**. Implement required nullable event payloads and `pub const PLAN_CHANGED_TOPIC: &str = "chat.plan.changed"`. Generate one instance ID per Core lifetime. Advance a checked per-session revision only for visible changes, including rebinding and actual partial recovery. Release deleted session state without reusing a stamp. Capture all affected bound sessions at commit, including explicit sharing.
- [ ] **4.** `read_committed` 在同一边界读取版本和内容 / Read under the commit boundary after history authorization. Surface errors without a false clear. Carry the matching terminal stamp with its exact summary plan. Omit it if unavailable. Preserve existing absent vs empty semantics, including runs without plan mutations.
- [ ] **5.** 在 `mount_gateway_resources` 挂载 `aleph/chat` 下的 `plan` / Register one member-visible static `Resource` using `ResourceSource::Static` and canonical schema fingerprint. Expose schema version `1`, read method `chat.history`, write tool `scratchpad` restricted to authorized runs and topic `chat.plan.changed`. Keep filtering, unmount and discovery cursor behavior. No new callable route.
- [ ] **6.** `plan_discovery` 断言 `assert_eq!(matching.len(), 1)`，`plan_history_matches_commit` 断言 `assert_eq!(history.plan_stamp, change.plan_stamp)`。 / Check silent reads, note-only writes, approvals, no-ops, rebind, shared clear, failed and overlapping writes. Rerun step 2, `cargo test --locked -p alephcore --lib plan` and `python3 scripts/capability_wiring_audit.py`. Require passing results.
- [ ] **7.** `git add shared/protocol src interfaces/tui/src/tui/{render,widgets/tasks_panel}.rs && git commit -m 'feat(tasks): expose the session plan contract and committed stamps'`

### Task 4: 授权投递 / Authorized delivery

**Files:** Modify `src/gateway/{session_plan,event_visibility,event_scope,events/frame,server/connection/mod,server/connection/event_admission}.rs`, `src/builtin_tools/scratchpad/commit.rs`, `qa/session_plan/run.py`. Reuse `src/gateway/event_bus.rs`, `shared/client/src/connection.rs`.

**Interfaces:** `fn publish_committed(bus: &GatewayEventBus, change: PlanChanged) -> Result<(), AlephError>` using `GatewayEventFrame::PlanChanged` as a topic frame. T6–7 consume `event.params.data` after normal topic unwrapping.

- [ ] **1.** `plan_revoked_while_queued` 验证 `assert!(admitted.is_none())`，`plan_v1_matches_classic` 验证 `assert_eq!(classic_data, v1_data)`。 / 覆盖 `live_events` 协商成功与拒绝、断线重订阅、排队期间权限变化。 / Test v1 `live_events` acceptance and refusal, reconnection, malformed keys, absent store, missing ownership, mismatched rooms and revoked users with the existing admission fixture.
- [ ] **2.** `cargo test --locked -p alephcore --lib plan_` 确认主题尚未通过准入或类型缺失。 / Confirm missing routing.
- [ ] **3.** 通过现有 Gateway 总线有序发布 / Publish captured changes in commit order through the mounted bus. Apply canonical session visibility, scope, filters, live membership and `V1_EVENT_TOPICS`. Check each recipient as for history. Handle oversized frames with a retryable sync error, never truncate. Mark delivery failures for resync without undoing durable writes.
- [ ] **4.** 实现 `live` / Drive `capabilities.describe` results through the scripted authorized run, read and subscribe. Test classic and v1 concurrently plus a denied connection, an authorized control frame, shared sessions, revoke, disconnect, restart, dropped terminal, oversized data and no payload on `capability.event`. Assert `assert delivered == [expected, expected]` and `assert denied_plan_frames == []` across a positive delivery barrier.
- [ ] **5.** 重跑步骤 2 / Rerun step 2 plus `cargo test --locked -p alephcore --lib event_visibility`, `cargo test --locked -p alephcore --lib frame_census` and `python3 qa/session_plan/run.py --case live --root . --out target/investigation/session-plan/live` against rebuilt binaries. Require both transports and zero unauthorized frames.
- [ ] **6.** `git add src qa/session_plan && git commit -m 'feat(gateway): deliver committed plans to authorized sessions'`

### Task 5: 共享状态机与选行 / Shared reconciliation and selection

**Files:** Create `shared/ui_logic/src/session_plan.rs`. Modify `shared/ui_logic/src/lib.rs`. Build without the `panel` feature too.

**Interfaces:** `PlanView::reset(&mut self, session: String, generation: u64)`, `PlanView::apply(&mut self, generation: u64, input: PlanInput) -> PlanEffect`, `PlanRows::new(plan: &PlanSnapshot) -> PlanRows`, `PlanRows::visible(&self, expanded: bool) -> &[usize]` returning source indices. `PlanView::rows(&self) -> &PlanRows`. Inputs cover subscription acknowledgement, history, change, legacy receipt, terminal, loss and failure. Effects `Ignore`, `Render`, `Resync`, `Retry`. `PlanView::snapshot(&self) -> Option<&PlanSnapshot>`.

- [ ] **1.** `late_history_after_aba` 验证 `assert_eq!(view.apply(old, reply), PlanEffect::Ignore)`，`last_active` 验证 `assert_eq!(rows.visible(false), &[5,0,1,2])`，其中第六项进行中，其余等待。 / `append_while_running` starts at `[1,2,3,4,5,6]` in display numbers. Complete `#1`, start `#2`, append `#7` and assert `assert_eq!(display_numbers, [2,3,4,5,6,7,1])`. With all done show `#1` through `#4`. Test no rows, 1–5 rows, legacy unnumbered rows and replacement in a different source order.
- [ ] **2.** `cargo test --locked -p shared-ui-logic --lib session_plan` 确认失败。 / Require a failing test with the module declared.
- [ ] **3.** 合并订阅和历史 / Keep the latest pre-history full update for the active session and connection. Switch only after acknowledgement plus stamped history. Compare numeric revisions only within one instance. Rebaseline on restart. 删除会话时使旧请求失效，传输失败时保留原清单并给出可重试提示。 / Coalesce resync requests, ignore stale reply generations and clear caches on deletion. Keep prior content and expose retry on transport errors. Legacy receipts use per-run completion order until versioned mode takes over.
- [ ] **4.** 按状态与编号选行 / Validate all numbers as unique and positive when present in a stamped change. Reject partial numbering in that format. Recompute source indices only when a snapshot changes. Order by `(in_progress = 0, pending = 1, completed = 2)` then ascending task number. For unnumbered legacy snapshots use one-based source order. Keep all indices for expansion, return the first `min(4, len)` when collapsed. Count across all rows. Reuse `PlanSnapshot` helpers. Keep expansion local.
- [ ] **5.** `reconcile` 断言 `assert_eq!(resync_requests, 1)`，覆盖跳号、重复、迟到历史、旧终态、缺失版本、不同实例、失败重试及旧客户端。 / Include subscription failure and explicit clear. Rerun step 2 with and without `--features panel`. Require nonzero passing counts.
- [ ] **6.** `git add shared/ui_logic && git commit -m 'feat(ui): share session plan reconciliation and four-row selection'`

### Task 6: Panel Chat 接线 / Panel Chat integration

**Files:** Modify `shared/ui_logic/src/transcript/{chat_panel,chat_panel_tests}.rs`, `interfaces/panel/{src/lib.rs,modules/Chat.tsx,modules/chat/Activity.tsx,App.test.tsx,web/host.js}`, `desktop/nsh-shell/src/panel_host.rs`.

**Interfaces:** `ChatState::accept_plan_event(&mut self, generation: u64, event: Value) -> Value` feeds T5. Expose `acceptPlanEvent` via the existing Panel bridge. Patch contains plan, ordered source indices, visible count, total, completed count and sync status.

- [ ] **1.** 扩展 `Chat renders the restored, live and settled session plan` / With six named items and the last active, check `await app.waitFor("more 2")` using the localized English fixture, `await app.press("label:Show 2 more tasks")`, `await app.waitFor("Task 1")`, then shrink to one and send a message. Assert the first two rows are absent before expansion and all six are reachable after it. Test narrow layout, keyboard activation, retry and child activity independently.
- [ ] **2.** `nsh test interfaces/panel/App.test.tsx --filter 'Chat renders the restored' -j 1` 确认旧标题视图失败。 / Confirm old behavior.
- [ ] **3.** 先挂监听后读历史 / Normalize negotiated Web and native subscription readiness. Bind handlers to session and generation. Feed loss, reconnect, terminal and legacy paths into T5. Coalesce history correction without replacing transcript or draft. Dispose handlers on switch and remove duplicate sequence logic in `ChatState`.
- [ ] **4.** 替换 `Activity.tsx` 旧计数折叠逻辑 / Render above composer with `├`/`└`, `✓` muted, `◐` highlighted, `○` pending, full counts and accessible status labels. Show `#N` beside each glyph. Pin the active row outside the scroll container and avoid duplicating it in the list. Show objective-only plans. Use the English control text `more 2` for two hidden items and Chinese `more 2 条`. Localize collapse as well. Bound scroll height. Preserve expansion on updates, reset on switch and release area on clear.
- [ ] **5.** 重跑步骤 2，加跑 `cargo test --locked -p shared-ui-logic --features panel --lib transcript::chat_panel::`, `cargo test --locked -p aleph-panel-ui --lib`, `cargo test --locked -p aleph-nsh-shell --lib panel_host` 和 `just panel-tsx-test`。 / Require passing new cases and compare any existing failures against control.
- [ ] **6.** `git add shared/ui_logic/src/transcript interfaces/panel desktop/nsh-shell/src/panel_host.rs && git commit -m 'feat(panel): show live session tasks above chat input'`

### Task 7: TUI 接线 / Terminal integration

**Files:** Modify `interfaces/tui/src/tui/{mod,app/mod,app/events,app/trace,app/tests,commands,slash,keys,render,widgets/tasks_panel}.rs`.

**Interfaces:** `AppState` owns T5 `PlanView` and local expansion, offset and hit rectangle. `fn tasks_panel_height(plan: Option<&PlanSnapshot>, visible: bool, expanded: bool, budget: u16) -> u16`. `LocalCommand::Todo` retains `/todo`. Add `/todo expand` and `/todo collapse`.

- [ ] **1.** `tasks_panel_shrink` 验证 `assert!(composer.height > 0); assert_eq!(offset, 0)`，`tasks_panel_click` 验证 `assert!(expanded)`。 / 验证窄屏中文、组合字符、清单状态与显隐。 / Check hit boundaries, hidden panel, narrow CJK and combining characters, all statuses and counts with Ratatui TestBackend.
- [ ] **2.** `cargo test --locked -p aleph-tui --lib tasks_panel` 记录原八条上限和缺少交互。 / Confirm failures.
- [ ] **3.** 扩展 `tui_event_subscribe_params` / Route startup, reconnect, topic queue, history and loss to T5. Replace direct assignments from trace, normal receipt and terminal. Preserve legacy input order and `/todo` visibility. Reset view state on session change.
- [ ] **4.** 复用任务区渲染 / Replace `MAX_TASK_ROWS` and local slicing with T5 indices, task numbers and T6 glyphs. Reserve composer first. Render the active row separately above the scrolling remainder. Clamp scroll on resize and shrink. Route click and wheel only within the panel when mouse capture is on. Support keyboard scrolling via `/todo next` and `/todo prev`. Preserve normal transcript selection.
- [ ] **5.** 重跑步骤 2 与 `cargo test --locked -p aleph-tui --lib`，验证事件订阅、输入、布局和旧回显。 / Require passing new cases and compare unrelated failures against baseline.
- [ ] **6.** `git add interfaces/tui && git commit -m 'feat(tui): expand and scroll live tasks above the composer'`

### Task 8: 验收、清理与文档 / Verification, cleanup and documentation

**Files:** Extend `qa/session_plan/{run,measure}.py`, `.github/workflows/aleph-core-ci.yml`, `docs/reference/{FEATURE_LOCATOR,SUBSYSTEM_ROUTING,GATEWAY,TRANSCRIPT_RENDERING}.md`. Create `docs/superpowers/runs/2026-12-13-session-task-capability.md`.

**Interfaces:** Consume T1 CLI, T4 fixture and both real clients. Report per-revision raw evidence paths, build flags, environment, error denominators and measured deltas.

- [ ] **1.** 实现 `views` / Script real Chromium at 390 and 1280 px, native Panel and TUI PTY at 40×12 and 120×36. Assert `visible == min(n,4)` where space allows, `hidden == n-visible`, all expanded rows reachable, click/keyboard, readable glyphs, retry, switch, clear and retained draft. Record frames. While `#2` is active and `#1` complete, add `#7` from the next user requirement. Verify both clients show `more 3 条` in Chinese, pin `#2` while scrolling, end with `#7, #1`, then preserve numbering and ordering across reconnect. Run against control to prove assertions catch old behavior.
- [ ] **2.** 在合并后的候选版本重建并执行 T1、T4、`python3 qa/session_plan/run.py --case views --root . --out target/investigation/session-plan/views`。 / Rebuild and rerun control, live and views. Exercise `bash qa/plan_handoff/run.sh` separately with `handoff`, `deny`, `floor`. Verify approval, prompt, compaction, stop check and channel progress fixtures still pass.
- [ ] **3.** `python3 qa/session_plan/measure.py --base ../task-plan-control --candidate . --out target/investigation/session-plan/paired`。 / Same release flags, warm up each side, alternate AB/BA for ten pairs, 30 observations per supported case per side per pair. Report p50/p95, bytes, errors and paired wins. Separate new behaviors and non-equivalent work. Investigate regressions, rerun after fixes. Report actual ratios against 100× and 50% goals.
- [ ] **4.** 清理并设置门禁 / Check `git diff --numstat f43154b5c9` by responsibility, separating production, inline tests, fixtures and docs. Remove superseded readers and branches. Extend CI paths and jobs for T2, T3, T4 and T5 Cargo checks, `cargo test --locked -p shared-ui-logic --features panel --lib transcript::chat_panel::` and `cargo test --locked -p aleph-tui --lib tasks_panel`. Fail on a zero matched test count as well as nonzero exit. Run changed checks locally and `git diff --check f43154b5c9`.
- [ ] **5.** 校对 §3.13、§5.13、索引、路由及线上协议 / Replace stale `interfaces/webchat` and `TodoPanel` anchors with current entry points. Document authorization, wire samples, legacy behavior, evidence, code counts and limitations in both languages. Verify links and actual commands. Refresh the scoped graph and record full refresh status.
- [ ] **6.** `git add qa/session_plan .github/workflows/aleph-core-ci.yml docs/reference docs/superpowers/runs/2026-12-13-session-task-capability.md && git commit -m 'test(tasks): gate session checklist behavior and document measurements'`
- [ ] **7.** 独立审阅 `f43154b5c9..HEAD` / Obtain a fresh whole-branch review. Reproduce findings, fix at the lowest durable layer, rerun affected checks and commit corrections. Confirm `git status --short --branch` is clean on the isolated branch. Report outstanding limits without merging into main.
