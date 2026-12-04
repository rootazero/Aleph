# Conversation Presentation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Connect the existing session plan, child agents and tool activity to Aleph's Panel Chat and TUI, and make both surfaces easier to read during a live run. / 接通现有活动状态，改善两端的阅读与检查体验。

**Architecture** — Core remains the authority for admission and state. Use the shared Rust transcript projection, the existing typed Gateway shapes and the existing host controllers. NSH and ratatui own their respective focus, layout and paint. / Core 持有状态和授权，共享 Rust 负责呈现数据，宿主管理焦点、布局与绘制。

**Tech Stack** — Rust, serde, NSH 0.8.0, TSX, ratatui, Cargo and the existing Gateway fixture.

**Spec** — `docs/superpowers/specs/2026-12-04-conversation-presentation-design.md`, approved in the session.

**Delivery / 交付** — Tasks 1–4 shipped in `3fb54e96d0`, `fb54bf6313`, `7c8ea12555` and `c32ab2d45b`. Review and live replay led to follow-up fixes in `5c89d699bd` and `c047c87a79`. The checklist below records the original plan. The run receipt records the measurements and remaining Gateway and host limits. / 前四项分别提交，独立审阅与真实回放促成两项后续修复。下方保留原始计划，实测与限制记录在验收文档。 [Verification / 验收记录](../runs/2026-12-04-conversation-presentation-verification.md)

## Global Constraints / 全局约束

- Work on `refactor/conversation-surfaces` in the isolated worktree. Keep Core as the authority for `PlanSnapshot`, `SubagentNode` and `FileChange`.
- Preserve existing shortcuts, tool access, cancellation and authorization. Use existing Web v1 and Desktop IPC routes and the current TUI transport.
- Keep session plans and team coordination tasks separate. Group tools within proven run boundaries. Render file changes with a single gutter and one code column.
- Use observed inputs, paired workloads and measured outcomes. Check Windows memory before builds and start at one Cargo job. Commit bounded delivery units and document the available native QA coverage.

## Review Focus / 审阅重点

- A scratchpad completion arrives before admission, repeats at the same sequence or arrives after a newer completion. The current accepted plan remains the newest valid plan. Task 2.
- A session changes after requesting history or a child snapshot. A delayed result cannot populate the next conversation. Task 2.
- A child settles while its running snapshot is in flight, then another progress notification arrives. Its terminal state, count and time remain stable. Task 2.
- A tool group grows or loses an item to a file diff during scrollback or full-screen inspection. The original child remains addressable and anchored. Task 3.
- An active generation grows, an older page is prepended or an inbound update arrives while the reader is above the fold. Only genuine arrivals change the jump count. Task 4.

---

### Task 1 — Restore the terminal baseline / 恢复终端基线

**Files** — `interfaces/tui/src/tui/app/events.rs` and `interfaces/tui/src/tui/app/tests.rs`. The existing `/sessions` read is in `interfaces/tui/src/tui/commands.rs`.

**Interfaces** — Consume `StreamEvent::SessionUpdated { session_key, origin_channel, origin_run_id }`. Keep `AppState::handle_gateway_event(&mut self, event: StreamEvent) -> Action` as the entry point. The event carries an invalidation only. The TUI session picker reads `sessions.list` on open, and run completion/history have separate handlers.

- [ ] Add `session_updated_does_not_render_or_change_run` beside the application event tests. Open a run, deliver one current-session update and one foreign-session update, and assert the result is `Action::None`, with the same current run, active session and transcript. Confirm the picker path reads an authoritative list on each open.
- [ ] Run `cargo test --locked -j 1 -p aleph-tui --lib session_updated_does_not_render_or_change_run`. At baseline the exhaustive match rejects `SessionUpdated`.
- [ ] Add the explicit `SessionUpdated` arm. Document the fresh picker read and separate terminal/history path. Preserve the event's meaning without inferring a rename or deletion from the wakeup.
- [ ] Run `cargo test --locked -j 1 -p aleph-tui --lib`. If a test fails, compare with a baseline containing only the explicit compile repair. Record passed, failed and ignored counts.
- [ ] Commit with `fix(tui): handle session invalidation frames`.

### Task 2 — Reconnect plans and child agents / 接通清单与子代理

**Files** — `shared/ui_logic/src/transcript/chat_panel.rs` owns Panel run admission and its patch; `shared/ui_logic/src/transcript/mod.rs` can export a focused child-tree projection if both clients need it. `interfaces/panel/src/lib.rs` exposes WASM, `interfaces/panel/modules/Chat.tsx` owns the host lifecycle, and a focused `interfaces/panel/modules/chat/Activity.tsx` owns layout. TUI adoption lives in `interfaces/tui/src/tui/app/mod.rs`, `interfaces/tui/src/tui/app/events.rs`, `interfaces/tui/src/tui/commands.rs` and their current test modules.

**Interfaces** — Consume `PlanSnapshot`, `snapshot_from_tool_output`, `RunSummary.plan`, `SubagentNode`, `SubagentTreeEvent`, `chat.history` and `subagent.tree`. Keep `ChatModel::accept(&mut self, event: Value) -> Value` and the existing history patch path for the accepted plan. Keep TUI `AppState::apply_subagent_tree_event(&mut self, ev: SubagentTreeEvent)` as the incremental entry point. Make the child snapshot merge testable through one shared Rust projection called by both entry points and expose the bounded visible node list through the existing WASM adapter.

- [ ] Add `scratchpad_plan_follows_admitted_run_and_completion_order` to the shared model tests. Assert that early accepted sequence 2 updates the plan once, sequence 1 and a duplicate 2 leave it unchanged, a failed tool leaves it unchanged, and a different session leaves it unchanged. Assert that a summary reconciles the matching run and preserves its plan after settlement.
- [ ] Add `late_history_cannot_replace_a_live_plan` in the existing history model or Panel tests. An omitted history plan preserves prior state, an explicit `null` clears without an intervening live update, and a stale `null` or older snapshot preserves a newly applied live plan. Switching conversations clears the previous plan immediately.
- [ ] Add `settled_child_survives_inflight_snapshot_and_late_progress` to the shared child projection tests. Begin a scoped request, deliver `Settled` for an unknown node, return a running snapshot for that node, and assert the resulting lifecycle and terminal metrics survive a later `Progress` and duplicate `Spawned`. Assert an older request and foreign root leave the current tree unchanged.
- [ ] Run the targeted `cargo test --locked -j 1 -p shared-ui-logic --features panel --lib` filters against the new assertions. Verify the missing behaviors.
- [ ] Extend Panel's accepted frame and patch path for the scratchpad trace and admitted summary. Use `scratchpad_completion_seq` for deduplication in addition to ordinary frame ordering. Apply the three-state history response only to the current generation with the appropriate plan revision.
- [ ] Wire Panel's `subagent.tree {root_session}` request, subscribed tree events and reconnect through one scoped merge. Replay events from the request window against the accepted snapshot and preserve already terminal nodes. Apply the merge at the existing TUI snapshot and event sites as well. Bound retained work and recover from overflow through the existing snapshot path. Keep team coordination on its current scoped RPC.
- [ ] Mount Panel activity above the composer. Display the plan status counts and child state, with details behind an expansion. Route child navigation by its `child_session` through the same conversation switch and authorized history path; retain any existing TUI children action and plan row behavior.
- [ ] Run both Rust library suites and `nsh test interfaces/panel`. Replay an accepted scratchpad mutation and a child lifecycle through the real Gateway fixture. Verify authorization on Web v1 and Desktop IPC and the correct docked state in TUI.
- [ ] Commit the state and UI connection with `feat(chat): connect scoped plans and child activity`.

### Task 3 — Keep tool groups and diffs addressable / 保持工具组与差异可检查

**Files** — `shared/ui_logic/src/transcript/group.rs`, `shared/ui_logic/src/transcript/chat_panel.rs`, `shared/ui_logic/src/transcript/diff_view.rs`, `interfaces/panel/modules/chat/TranscriptList.tsx`, `interfaces/panel/modules/chat/Diff.tsx`, `interfaces/tui/src/tui/widgets/chat_area.rs` and `interfaces/tui/src/tui/widgets/tool_row.rs`. Use an existing Panel tool-row component for child details.

**Interfaces** — Reuse shared read-only grouping eligibility from `group.rs` and stable tool call keys. Continue using `pub fn diff_rows(change: &FileChange, expanded: bool) -> DiffView`. Add `pub fn line_number(&self) -> Option<u32>` on `DiffRow`, with deletion using `old_no` and addition/context using `new_no`. Expose the derived number through the existing Panel diff serialization. Keep individual tool state and output lookup keyed by the existing call key.

- [ ] Add `group_respects_run_and_edit_boundaries` to shared transcript tests. Assert two eligible adjacent tools in one run share a group, an assistant row and a structured file edit split groups, and adjacent tools across a run boundary stay separate. Keep failed, unknown and running child states distinguishable.
- [ ] Add a Panel interaction test for group expansion surviving growth and history prepend, and for opening the same child after an edit becomes independently visible. Verify reader close restores the child anchor or its visible group header if the child has become hidden. Exercise the TUI's existing group access with the same tool sequence.
- [ ] Extend `line_numbers_advance_per_side_and_dels_precede_adds`. For a paired deletion and addition with different starting offsets, assert each `DiffRow::line_number()` equals its respective side and the context row equals its new-side offset. Exercise narrow geometry for wrapped content, repeated lines and code with wide Unicode characters. Retain withholding and truncation tests already in the shared module.
- [ ] Implement only the missing grouping projection and host expansion in Panel. Reuse eligibility and child rows. Keep stable ordering and restore the visible-row anchor when a group changes. Remove renderer branches replaced by the new shared output.
- [ ] Implement one line-number gutter, existing color semantics and visible +/- markers in Panel and TUI. Preserve line order, emphasis, long-line behavior, and the withheld and truncated notices.
- [ ] Run `cargo test --locked -j 1 -p shared-ui-logic --features panel --lib`, `cargo test --locked -j 1 -p aleph-tui --lib` and `nsh test interfaces/panel`. Use the real structured-edit fixture on live and restored paths, inspect small-width output in both clients and record the evidence.
- [ ] Commit with `feat(transcript): group readable calls and unify diff gutters`.

### Task 4 — Preserve the reading position / 保持阅读位置

**Files** — `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/TranscriptList.tsx`, the existing chat follow controller and its tests. TUI verification anchors are `interfaces/tui/src/tui/keys.rs`, `interfaces/tui/src/tui/app/tests.rs` and `interfaces/tui/src/tui/widgets/sticky_render_tests.rs`.

**Interfaces** — Use the existing Panel follow controller and tail-layout guard. Connect Ctrl+End and the button to the same scroll-to-latest action. TUI already routes Ctrl+End to `Action::ScrollToBottom`. Base Panel arrival counts on admitted, newly appended transcript keys in the same conversation generation.

- [ ] Add `manual_read_counts_live_rows_only`. After scrolling up, update one streaming row, prepend older history and append a genuine new row. Assert the visible anchor is stable, the count is 1, and the button and Ctrl+End clear it and resume following. Verify switch/reset and local accepted send clear old accrual, and a shortcut in an overlapping reader retains that reader's binding.
- [ ] Wire the existing follow controller with this arrival distinction. Preserve stable List identity, existing deferred tail measurement and stale-generation cancellation. Reuse the current label/action placement and accessible control.
- [ ] Run the Panel tests and TUI live navigation tests. Extend the existing `qa/nsh_s3_chat` continuity fixture where necessary and verify prepend, newer rows, reconnect, session switch and keyboard/button behavior in rendered output.
- [ ] Commit with `feat(chat): make return to latest session-aware`.

### Task 5 — Measure, simplify and document / 测量、简化与记录

**Files** — Use the existing `qa/nsh_s3_chat` rich, motion and continuity fixtures and TUI render tests. Record results under `docs/superpowers/runs/`. Update `docs/reference/FEATURE_LOCATOR.md` §5.13 and §6.1, `docs/reference/TRANSCRIPT_RENDERING.md` and applicable TUI or desktop references.

**Interfaces** — Compare original code at `9b17697909` plus the minimal compile repair where needed, against the feature branch. Replay identical admitted event traces. Record the exact build, hardware, viewport, number of samples, counts, elapsed distribution and final rendered equivalence.

- [ ] Capture baseline/final end-to-end data for a short and long transcript, a streaming burst, and scrollback with continuing background output. Record warm-up and per-sample measurement. Separate model, host commit and terminal draw measurements where the fixture permits. Keep before/after screenshots or text receipts for file changes and identify any unavailable platform evidence.
- [ ] Compare counts and latency first. If the data identifies a repeatable redundant projection, host patch, or draw, remove that work in its owner and repeat the equivalent-output checks. Verify flush before terminal state, stable sequence ordering and reading position before retaining any batching change.
- [ ] Use `git diff --numstat 9b17697909...HEAD` to report additions and removals by product code, tests and docs. Verify replaced handlers and projection branches are absent. Report measured ratios against the 100× and half-code targets and retain the real numerator and denominator.
- [ ] Run `node --test interfaces/panel/web/host.test.mjs`, the affected Rust and NSH suites, and the applicable rich and continuity fixture commands. Check staged whitespace and rustfmt for touched Rust packages. Record baseline failures separately with command output.
- [ ] Correct current NSH entry points and limitations in the permanent references, record the evidence and get an independent whole-branch review. Resolve findings with the appropriate task tests. Commit the references and report, then confirm the isolated worktree status.
