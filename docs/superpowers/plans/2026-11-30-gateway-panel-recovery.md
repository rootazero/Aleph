# Leptos Panel 连接恢复实施计划 / Leptos Panel Connection Recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL — Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal.** 丢帧或断线后，生产 Panel 恢复订阅、运行状态和当前会话。 / Restore subscriptions, run state, and the selected conversation after live event loss or a disconnect.

**架构 / Architecture.** 复用 Dashboard 的连接与订阅生命周期、Core 的运行集合序号、Panel 的运行路由和历史加载。 / Reuse the Dashboard connection and subscription lifecycle, Core running-set sequence, and the Panel run routing and history loader.

**技术栈 / Tech stack.** Rust, Leptos/WASM, `aleph-protocol`, `/v1/ws`, `chat.history`, browser runtime QA.

**设计 / Spec.** [设计第 3 批 / Design slice 3](../specs/2026-11-30-gateway-capability-lifecycle-recovery-design.md#3-panel-丢帧恢复--panel-recovery-after-live-event-loss)

## 约束 / Global constraints

- 沿用 Core 授权与现有 `/v1/ws` 丢帧诊断及关闭行为。保持已有历史分页、队列、订阅排除规则和 TSX 开发入口。 / Preserve Core authorization, the `/v1/ws` diagnostic and close, history pagination, queued turns, subscription exclusions, and the opt-in TSX entry.
- `running_seq` 是兼容旧 RPC 响应和 adapter 的可选字段；丢帧恢复以当前权威快照为准。 / `running_seq` is optional for older responses and adapters. Recovery uses current authoritative state.

## 审阅重点 / Review focus

| 场景 / Case | 覆盖 / Coverage |
|---|---|
| 新事件与旧 RPC 响应交错，反向亦同 / Event and RPC reordered in either direction | Task 2, shared accepted set |
| 旧服务响应无序号且请求期间收到事件 / Unversioned snapshot with an intervening event | Tasks 1–2, decode and retry |
| 诊断丢失、重复或由过期连接送达 / Missing, repeated, or stale diagnostic | Task 3, authorized receive path |
| 切换会话或分页后响应迟到 / Late response after selection or pagination changed | Task 4, real history guards |
| 运行断线期间结束，选中会话仍须刷新 / Run finishes while disconnected | Task 4, browser transcript and Core comparison |

## Task 1 — Version the run snapshot / 运行快照附版本

**Files.** `shared/protocol/src/metrics.rs`, `src/gateway/execution_adapter.rs`, `src/gateway/execution_engine/{adapter,engine}.rs`, `src/gateway/handlers/{agent,gateway_metrics}.rs`, `interfaces/webchat/src/api/system.rs`. Adjust existing `RunConcurrencyMetrics` constructors and fixtures found with `rg -n -F 'RunConcurrencyMetrics {'`.

**Interfaces.** Add `RunConcurrencyMetrics.running_seq: Option<u64>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`. Add `ExecutionAdapter::running_sessions_snapshot(&self) -> (Option<u64>, Vec<String>)` defaulting to `(None, self.running_sessions())`. Implement production by forwarding the existing `SessionRunRegistry::running_snapshot(&self) -> (u64, Vec<String>)` through `ExecutionEngine` and `AgentRunManager` to the RPC.

- [ ] Add `run_concurrency_reports_the_authorized_versioned_running_set` and extend `run_concurrency_decodes_the_protocol_type`. For known sequence `7` and allowed and forbidden session keys assert `running_seq == Some(7)` and only allowed keys survive; old JSON missing `running_seq` decodes to `None` and the unversioned adapter preserves keys. / 检查同一集合的版本、可见性和旧格式。
- [ ] Run `cargo test -p alephcore --lib run_concurrency_reports_the_authorized_versioned_running_set` and `cargo test -p aleph-panel --lib run_concurrency_decodes_the_protocol_type`. Expect missing version support on baseline.
- [ ] 通过生产 adapter 对同一 registry cut 读版本和 keys，经现有 `visible_running_keys` 投影 keys；保留 limiter 与 busy queue 的采样语义。 / Forward the single-lock registry cut and reuse the existing key visibility projection. Preserve limiter and busy-queue metrics.
- [ ] Rerun both regressions, `cargo test -p aleph-protocol --lib metrics`, and `cargo test -p alephcore --lib gateway::handlers::gateway_metrics::`. Expect authorized scope and old wire fixtures to pass.
- [ ] Commit `feat(gateway): expose running-set revision in concurrency snapshots`.

## Task 2 — Reconcile snapshot and live run events / 合并运行快照与实时集合

**Files.** `interfaces/webchat/src/state/{sessions,reattach}.rs`, `interfaces/webchat/src/app.rs`, `interfaces/webchat/src/components/chat_sidebar.rs`, `interfaces/webchat/src/context.rs` (authorized epoch is established before events are applied).

**Interfaces.** `SessionMap::begin_running_epoch(&self, epoch: u64)` resets the sequence once per epoch while preserving displayed keys. `SessionMap::merge_running_snapshot(&self, seq: Option<u64>, keys: HashSet<String>, sequence_before_request: Option<u64>) -> Option<HashSet<String>>` returns the accepted set, or `None` when an unversioned request crossed a new accepted event. Extend the existing `probe_with_backoff_with_sleep` to return its generic successful result. Retain `pending_reattach` and the existing retry budget.

- [ ] 新增 `reattach_uses_the_newest_running_set_for_indicators_and_routes`。交错 `seq 9` 事件和 `seq 8` 快照、`seq 9` 快照和 `seq 8` 事件及同序号两者，断言运行指示与 `settle_runs_absent_from`、`rejoin_target` 使用同一组 keys。前一 epoch 的高序号不屏蔽新 epoch 的首个低序号。 / Pin newest-wins and equal-keeps-applied behavior across the indicators and route decisions and check the first event after a restart.
- [ ] 新增 `unversioned_reattach_retries_when_running_event_crosses_request`，断言中途新事件导致重试，预算耗尽时 `pending_reattach` 保持为真并保留本地追踪。 / Check one successful retry and exhausted retries using the existing test sleep injection.
- [ ] Run `cargo test -p aleph-panel --lib reattach_`. Expect the old split between displayed and routed keys to fail the race regressions.
- [ ] 把 `run.running_set_changed` 的现有处理移到应用根，让每个生产布局走同一处理。确保授权 epoch 的边界先于事件应用，快照与事件两条入口复用同一个 epoch baseline。用合并后的集合完成负向清理和跟随，删除 reattach 旧的无条件 reset/seed。 / Move the existing running-set handler from the sidebar to the app root, fence it by the authorized epoch, and share its accepted set with the recovery route decisions.
- [ ] Rerun `cargo test -p aleph-panel --lib reattach_` and `cargo test -p aleph-panel --lib state::sessions::`. Exercise event-first and snapshot-first on the shared production handler path.
- [ ] Commit `fix(panel): reconcile running snapshots with live events`.

## Task 3 — Reconnect and restore subscriptions / 重连并恢复订阅

**Files.** `interfaces/webchat/src/context.rs` (socket ingress, ledger and epoch acknowledgment), `interfaces/webchat/src/app.rs` (root recovery trigger). Reuse the diagnostic emitted by `src/gateway/server/connection/forward.rs` via `/v1/ws`.

**Interfaces.** Add `DashboardState::recovery_subscriptions_ready(&self, epoch: u64) -> bool` as a reactive read of the current epoch's acknowledgment. Continue using `replay_set`, `replay_subscriptions`, `subscribe_events`, the existing authorized attempt receipt, and the existing reconnect flow.

- [ ] Add `event_overflow_on_current_socket_enters_one_reconnect` and `recovery_waits_for_current_epoch_required_subscription_acks`. Real topic-envelope fixtures cover valid `events_overflow`, duplicates, stale receipt, another warning reason, and an EOF with no diagnostic. Assert required topics, active entries and carve-outs are replayed, and failed or stale acknowledgments cannot open the gate. / 验证诊断和无诊断断线汇入同一条重连路径，只有当前 epoch 必需确认才允许恢复。
- [ ] Run `cargo test -p aleph-panel --lib event_overflow_on_current_socket_enters_one_reconnect` and `cargo test -p aleph-panel --lib recovery_waits_for_current_epoch_required_subscription_acks`. Expect the baseline to lack the overflow transition and acknowledgment barrier.
- [ ] 在真实收到 frame 的 socket loop 判定当前 receipt 和准确的诊断，再通过现有非主动断线分支关闭与重连。授权成功后启动现有 ledger 重订阅，对恢复所需项跟踪 ACK 并沿用相应重试预算。过期 epoch 的 reverse completion 不写入当前 gate。应用根在新 epoch 立即标记 `pending_reattach`，并在这道 gate 打开后调用 `reattach_after_connect` 一次，维持连接和恢复各自的状态。 / Use the current receipt and exact diagnostic to enter the existing unintended-close flow. ACK the required replay entries and retain component lifetimes. Mark recovery pending on the new epoch and only start root reattach once that epoch's gate opens.
- [ ] Rerun the two regressions plus `cargo test -p aleph-panel --lib context::tests::`. Check that token rotation and user-initiated close still take their usual paths.
- [ ] Commit `fix(panel): gate reconnect recovery on subscription acknowledgments`.

## Task 4 — Recover the selected transcript / 恢复当前会话

**Files.** `interfaces/webchat/src/components/chat_sidebar.rs` (history guards and load/follow results), `interfaces/webchat/src/state/reattach.rs` (current history and completion), `interfaces/webchat/src/app.rs` as needed for wiring. Reuse the WebSocket observer and deterministic provider in `qa/nsh_panel_driver.js` and `qa/nsh_panel_provider.py`, following the live transcript and epoch checks in `qa/phase9_runtime.md`. Run the browser case against the built Gateway served Panel.

**Interfaces.** Return `HistoryLoadOutcome<T> { Applied(T), Superseded, Failed }` from the existing guarded hydration path, with `(Option<String>, Vec<PendingRun>)` as the `Applied` payload of `hydrate_session_history`. `hydrate_and_follow` propagates that outcome to `reattach_after_connect`, which owns `pending_reattach` for the current epoch. Existing history callers that only display results retain their current behavior.

- [ ] Add `reattach_recovers_selected_history_even_after_turn_finishes` and `stale_history_reply_cannot_complete_recovery`. Assert the selected finished turn reloads through `chat.history`, an ongoing queued turn restores its phase, and no selection makes the run snapshot sufficient. Failed history keeps pending. Reconnect, switch, and pagination supersession prevent stale transcript, stale follow and stale completion. / 加入跨 epoch、切换会话、窗口变更、请求失败和排队恢复的回归。
- [ ] Run `cargo test -p aleph-panel --lib reattach_` and `cargo test -p aleph-panel --lib components::chat_sidebar::`. Expect the old active-run-only rejoin to miss the finished transcript case.
- [ ] 复用 `await_current_history` 的 epoch、会话键与历史请求窗口条件，保留当前 limit、trace enrichment、run/queue 与绑定去重。清理已消失的本地追踪后，对当前会话运行现有 history/follow。当前 epoch 已应用历史，或无选中会话且运行集合已应用时，才清 pending；用户新选会话交回正常选择路径。 / Preserve the existing history load and follow semantics, invoke them for the selected key after settling stale runs, and clear pending only on successful current work.
- [ ] Rerun `cargo test -p aleph-panel --lib`, `cargo check -p aleph-panel --target wasm32-unknown-unknown`, and `just wasm`. With a real Gateway and the built Leptos Panel in a browser, exercise the `/v1/ws` loss and no-warning close cases using the existing local QA harness. Compare the recovered visible transcript and run state to `chat.history` and `gateway.metrics.run_concurrency` for both a running and a just-finished turn. Record the observed server diagnostic, per-epoch ACK ordering, snapshots, and rendered outcome. / 用真实浏览器和 Core 比对两个恢复入口的显示结果。
- [ ] Commit `fix(panel): restore selected transcript after gateway reconnect` and request a fresh whole-branch review against the approved spec.

## Task 5 — Reference alignment / 参考文档同步

**Files.** `docs/reference/FEATURE_LOCATOR.md` (§5.26, §6.9, and the Capability current-state entry), `docs/reference/GATEWAY.md` (discovery, probes, lifecycle, and `/v1/ws` recovery), `docs/reference/DESKTOP_SHELL.md` (listener readiness and shared Panel, where affected). Keep verification evidence in the commits and link an existing or new bilingual run receipt if the recorded results need one.

- [ ] 对照已经验证的生产入口更新中英文段落。写明 Teams 实装判据、Tool 与 Special 各自 revision 语义、ready 与真实监听的关系、浏览器和桌面共享的当前会话恢复。 / Document the production method mount rule, source-specific revisions, bound readiness, and shared recovery behavior. Preserve the documented scope of mounted Capability backends.
- [ ] Run `python qa/browser_live/check_docs.py`, `git diff --check`, and a worktree status check. Record all executed verification and any target-specific limits. Check the original worktree separately, then commit `docs(gateway): align capability, listener, and panel recovery references`.
