# Chat session activity implementation plan / Chat 会话任务状态实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Run Code and Work independently in one window and synchronize viewed outcomes for one account. / 同窗并行执行 Code 和 Work，同一账号跨端同步已查看的结果。

**Architecture:** Rust Core joins run registration, pending requests, and durable events. The shared Panel renders authorized rows and reports visible outcomes. / Rust Core 汇合登记、待处理请求与持久事件。共享 Panel 显示授权行并报告实际可见的结果。

**Tech Stack:** Rust, Tokio, SQLite, NSH TSX, Desktop IPC, Gateway WebSocket, Python QA.

**Spec:** [Approved design / 已批准设计](../specs/2026-12-12-chat-session-activity-design.md)

## Global constraints / 全局约束

- Work in `.worktrees/chat-session-activity` on `feature/chat-session-activity`. Base `0960cf194ff23aea4e22b85c6cd7711fa5f35f82`. Keep `main` untouched. / 仅操作隔离分支。相对路径以该工作树为根。
- Preserve Core authorization, session capabilities, one executing run per session, configured global and agent limits, and compatibility for old clients. / 保留现有授权、能力边界、单会话互斥、并发限额和旧协议字段。
- Use shared Panel UI, English comments and bilingual docs. Run Desktop IPC without network access and in parallel with paired Web. / 宿主仅做适配，桌面启动无需网络。同步覆盖双通道。
- Commit only task paths. Split independent investigations and independent review across fresh agents. One writer per checkout. / 按用户指定的分派边界，主会话负责集成、复验与提交。

## Review focus / 审阅重点

1. A delayed receipt for A cannot erase result B. / A 的迟到确认不能清掉 B。T1
2. Splits, compensation, and rewind cannot create duplicate completions. / 分拆、补偿与回退不能重复报喜。T1
3. Cancellation while awaiting capacity cannot fabricate success. / 等名额时取消不能误报成功。T2
4. A second administrator cannot acknowledge another account's results. / 其他管理员也不能代读。T3
5. A lost send response or offscreen result in one chat cannot block or clear another. / 发送回执丢失或内容在屏幕外时不得跨会话阻塞或消标。T4、T5

---

## T1. Durable outcomes and receipts / 持久结果与已读

**Files** · `shared/protocol/src/{sessions,lib}.rs`, `src/session/store.rs`, new `src/session/store/activity.rs`, `src/context/compact/session_split.rs`, `src/gateway/resume_coordinator.rs`.

**Interfaces** · `OutcomeRef { generation: String, run_id: String, seq: String }` uses opaque serialized identities. `SessionOutcome { result: OutcomeRef, kind: OutcomeKind }`, `OutcomeKind::{Completed,Failed}`. Add `SessionEventStore::unread_outcomes(&self, user: &str, markers: &HashMap<String, MarkerSlice>) -> Result<HashMap<String, SessionOutcome>, SessionError>` and `acknowledge_outcome(&self, user: &str, key: &str, result: &OutcomeRef) -> Result<bool, SessionError>`. True means a committed change. / 不可用的存储显式返回错误，禁止把未知当成功。

- [ ] Add SQLite regressions in `src/session/store/activity.rs`. / 用真实库验证双用户、重启、升级、删除重建、独立放弃和无效日志。

```rust
// activity_receipt_matches_live_finish
assert!(!store.acknowledge_outcome("alice", &key, &old).await.unwrap());
assert_eq!(unread("alice").await, Some(new.clone()));
assert!(store.acknowledge_outcome("alice", &key, &new.result).await.unwrap());
assert!(!store.acknowledge_outcome("alice", &key, &new.result).await.unwrap());
assert_eq!(unread("bob").await, Some(new));
// activity_split_and_rewind
assert_eq!(unread_parent_after_split, None);
assert_eq!(unread_child, Some(child_finish));
assert_eq!(unread_during_compensation, None);
assert_eq!(unread_after_rewind, None);
```

- [ ] Run `cargo test --locked -j 1 -p alephcore --lib activity_`. Record the missing API or failed assertion. / 保存红灯回执。
- [ ] Extend `migrate_add_session_events` with an indexed per-account receipt and per-session baseline. Seed existing finishes once. Derive outcomes from the same effective `load_run_markers` batch used by `sessions.list`. Limit the map to authorized keys, reject mismatched generations after retirement and skip undecodable rows. Never reread transcripts per row. Guard writes with `begin_event_write` and recheck generation, run, and sequence. / 使用真实 `RunFinished.outcome`。迁移前结果静默，撤回更新边界，键重用换代，失败事务不得发送通知。
- [ ] Follow `SessionForked` and run ID through the split. Suppress intermediate parent finishes even during the split window. Test compensation and standalone `Abandoned`. / 分拆中断后先恢复关系，普通孤立结束保留未知。
- [ ] Repeat the test command. Require every named test to pass, including a reopened database. / 确认用例数量非零。
- [ ] Commit `feat(session): track account receipts for live turn outcomes`.

## T2. Execution and actionable waits / 执行与等待

**Files** · `src/gateway/execution_engine/{session_run_registry,gate,adapter}.rs`, `src/gateway/{execution_adapter,events/frame,event_visibility}.rs`, `src/gateway/handlers/{agent,gateway_metrics,clarification,exec_approvals}.rs`, `shared/protocol/src/{metrics,sessions}.rs`.

**Interfaces** · `RunPhase::{Queued,Running}`, `RunRegistration { run_id: String, phase: RunPhase }`, `SessionRunRegistry::mark_running(&self, key: &SessionKey, run_id: &str) -> bool`. Add an optional `registrations` map keyed by visible session key to both versioned running snapshots. / 旧 `running`、`running_sessions`、序号和计数继续可用。

- [ ] Test `activity_permit_and_stale_release` and `activity_filtered_snapshot` in the registry and Gateway metrics suites. / 测试满额、取消、旧释放和无权访问的会话。

```rust
assert_eq!(waiting.phase, RunPhase::Queued);
assert_eq!(after_prestart_cancel, previous_unread);
assert_eq!(after_started_cancel, None);
assert_eq!(admitted.phase, RunPhase::Running);
assert!(!registry.mark_running(&key, "obsolete"));
assert_eq!(rpc_visible, pushed_visible);
assert!(!rpc_visible.contains_key(&hidden));
```

- [ ] Run `cargo test --locked -j 1 -p alephcore --lib activity_`. Expect missing phase or registration assertions to fail. / 保留失败原因。
- [ ] Change `RunClaim` under its existing lock. Publish one snapshot per effective change. Mark running only after a permit and successful admission. Keep release guarded by run ID. / 同会话等候追加不能覆盖运行中状态。许可前取消恢复上一轮未读。
- [ ] Extract the existing per-caller pending filters for T3. Use current question and approval managers. Do not expose payloads. Project both running fields through the same authorized key set. / 复用现有经理与过滤逻辑，不复制审批正文。
- [ ] Rerun T2 tests and `cargo test --locked -j 1 -p alephcore --lib running_set`. Require authorized push and snapshot parity. / 验证快照与事件权限等价。
- [ ] Commit `feat(gateway): distinguish registered waits from executing turns`.

## T3. Authorized projection and acknowledgement / 授权投影和确认

**Files** · `src/gateway/handlers/session/{mod,db_handlers/mod,db_handlers/query}.rs`, new `src/gateway/handlers/session/db_handlers/activity.rs`, `src/gateway/handlers/chat.rs`, `src/bin/aleph-server/commands/start/builder/handlers/session.rs`, `src/gateway/{method_census,method_visibility,server/connection/mod,events/frame,event_visibility}.rs`, `shared/{protocol/src/sessions,client/src/connection}.rs`.

**Interfaces** · Add `activity` to `SessionListRow`, optional for compatibility. `SessionActivity` is tagged by `kind` with `waiting`, `running`, `queued`, `failed`, `completed`. Terminal variants carry `result: OutcomeRef`. An absent value means no badge. `chat.history` exposes the matching result identity for rendering. `sessions.acknowledge` accepts `{session_key, result}` and returns `{changed}`. / `sessions.list` 批量投影。确认接口不接受用户字段。

- [ ] Add `activity_receipt_identity_and_visibility` in the new handler module and `activity_projected_event` in event visibility. / 断言本机和同账号 Web 一致，另一管理员独立，成员看不到隐藏数据。

```rust
assert_eq!(local_view, paired_owner_view);
assert!(!other_admin_received_receipt);
assert_eq!(other_admin_unread_after_owner_ack, Some(original_result));
assert!(unverified_ack.is_err());
assert!(hidden_ack.is_err());
assert_eq!(serde_json::to_value(waiting).unwrap()["kind"], "waiting");
```

- [ ] Run the T1 test command. Expect missing route or failed projection. / 验证错误来自缺失行为。
- [ ] Reuse `current_session_control_user()` and validate session visibility before storage. Join T1 and T2 in Rust. Priority is waiting, running, queued, then latest unread outcome. Preserve `last_run` diagnostics. / 任何未知、取消或权限失效都不能凭空打勾。
- [ ] Register `sessions.acknowledge` on the session RPC path. Add a `stream.session_receipt_changed` invalidation gated by verified user and session visibility after commit. Strip routing identity before delivery. Wire Desktop IPC and Web. / 复用现有能力与事件路径，旧确认和重复确认不广播。处理重连补读。
- [ ] Repeat T1 tests. Run `cargo check --locked -j 1 -p alephcore --bin aleph-server`, `cargo test --locked -j 1 -p alephcore --lib method_census` and `cargo test --locked -j 1 -p alephcore --lib frame_census`. Require no new parity gaps. / 授权检查不加豁免。
- [ ] Commit `feat(gateway): project chat activity and synchronize viewed outcomes`.

## T4. Independent sends / 隔离发送

**Files** · `interfaces/panel/{shell/Shell.tsx,shell/sdk.ts,modules/Chat.tsx,App.test.tsx}`.

**Interfaces** · `type ComposerId = { generation: number; target: { session: string } | { draft: string } }`. Use `beginChatSend(id: ComposerId): ((unknown: boolean) => void) | null`, `chatSendUnknown(id: ComposerId): boolean`, and `dismissChatSendUnknown(id: ComposerId): void`. Use a canonical value key, including the target variant. Capture the request generation before dispatch. Include voice and legacy SDK sends in the migration and cover them in `interfaces/panel/shell/sdk.test.ts`. / 未建会话用独立草稿身份，首个有效回执绑定会话键。

- [ ] Add an NSH test named `Chat activity isolates sends`. Hold or lose A's send response, select B and send, then release A. / 同时验证停止目标、附件、迟到模式与新草稿。

```ts
expect(sentKeys).toEqual(["s-1", "s-2"]);
expect(unknownWarningInB).toBe(false);
expect(stoppedRuns).toEqual(["run-b"]);
expect(app.value("label:Message")).toBe("Beta draft");
```

- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Chat activity isolates sends'`. Expect B blocked or misrouted. / 保存实际红灯。
- [ ] Replace the global pending and unknown flags. Separate switching from duplicate submission protection. Preserve the existing per-session composer map, attachment leases, and unknown-send warning. / 接收回执时核对归属，禁止重发不确定请求。身份变化清空旧状态。
- [ ] Repeat the test and existing `Chat restores multiple session keyed` and `a send whose answer was lost` filters. Require each to pass. / 确认原行为继续有效。
- [ ] Commit `fix(panel): isolate pending sends and late replies by conversation`.

## T5. Sidebar badges and viewing / 左栏标记与查看

**Files** · `interfaces/panel/{App.test.tsx,shell/Shell.tsx,shell/ChatSidebar.tsx,modules/Chat.tsx,modules/Sessions.tsx,modules/chat/TranscriptList.tsx,web/host.js,web/host.test.mjs}`, new `interfaces/panel/modules/chat/SessionActivity.tsx`.

**Interfaces** · `SessionActivityBadge(props: { activity: () => SessionActivity | null; chinese: () => boolean }): JSX.Element`. `onOutcomeVisible(key: string, result: OutcomeRef): void` reports a measured, foreground result to Chat. / Shell 维护连接代次与索引，Chat 校验选中行与结果身份。

- [ ] Add `Chat activity badges` and `Chat activity visible receipt`. Exercise all five symbols, current-row suppression, background return, failed history, hidden windows, obscured views, scrollback, stale loads, and account change. / 验证看见真实结果后只确认一次。

```ts
expect(app.shows("id:session-activity-s-1")).toBe(false);
expect(rpcCalls(app, "sessions.acknowledge")).toBe(0);
expect(unreadAfterOffscreenRender).toBe(true);
await app.keyboard.press("ctrl+end");
await app.waitUntil(() => rpcCalls(app, "sessions.acknowledge") === 1);
```

- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Chat activity'`. Confirm missing badges or receipts. / 验证测试能暴露缺口。
- [ ] Replace count-only storage with an authorized index. Derive the existing count from it. Refresh on relevant changes, coalesce in-flight invalidations and reject stale snapshots. Keep the old server count fallback. / 每批一次更新，禁止每行查询和从运行集合消失推断结果。
- [ ] Render one fixed-size, localized badge. Use `reduceMotion()` and stop hidden animations. Combine active window state with transcript measurement and session generation before acknowledging. Retry an unconfirmed receipt on recovery. / 只读当前可见结果，不影响审批与提问。保留现有团队未读、恢复说明与排序。
- [ ] Run `nsh test interfaces/panel`, `nsh check interfaces/panel` and `node --test interfaces/panel/web/host.test.mjs` (the `just panel-tsx-test` recipe). Inspect desktop and narrow Web in the actual host. Check keyboard, error recovery, reduced motion and hidden tab behavior. / 记录渲染和交互证据。
- [ ] Commit `feat(panel): show session activity and acknowledge visible results`.

## T6. Acceptance and comparison / 验收与对照

**Files** · `qa/auto_mode_dual.py`, new `qa/chat_session_activity.py`, `docs/reference/{FEATURE_LOCATOR,GATEWAY}.md`, new `docs/superpowers/runs/2026-12-12-chat-session-activity.md`. Keep regressions in `.github/workflows/aleph-core-ci.yml` existing Core and Panel test suites. / 复用现有 CI 入口。

- [ ] Build a reusable QA driver with `uv run --no-project --with websockets==15.0.1 python qa/chat_session_activity.py SERVER OUTPUT`. Set `SERVER` to the absolute binary path and `OUTPUT` to a distinct path under `.superpowers/activity/` per run. Add a two-party provider barrier before release and check the actual two histories. / 同连接和跨连接分开跑，验证同用户与不同用户。

```python
assert entered_before_release == {"code", "work"}
assert code_key != work_key and "work-only" not in code_history
assert "code-only" not in work_history
assert web_after_ack == desktop_after_restart == []
```

- [ ] Run the driver against the isolated base and record unsupported behavior separately. / 缺失功能不用于计算提速。
- [ ] Build with `cargo build --locked -j 1 -p alephcore --bin aleph-server`. Run the driver and `uv run --no-project --with websockets==15.0.1 python qa/auto_mode_dual.py SERVER OUTPUT` on a disposable Aleph home. Test network off, paired IPC and Web, network withdrawal, reconnect and restart. / 保留原始日志和提交号。
- [ ] Alternate base and candidate on identical fixtures of 10, 100 and 1,000 sessions. Use five paired rounds, 100 updates and 20 switches per round. Record cold load separately. Compare median, p95, spread, completed operations, RPC count, SQL count and peak RSS. / 有丢失更新或结果不等价时否决提速结论。按相同生产范围统计行数，测试和生成物另列。
- [ ] Correct `FEATURE_LOCATOR` §4.10, §5.16, §6.9, the stale routing entries and Gateway docs. Record measured results, missing coverage and whether 100× or half the lines was reached. Check links and `git diff --check`. / 文档跟随实际实现和验证结果。
- [ ] Commit `test(chat): verify concurrent activity and cross-device receipts`. Independently review the full branch and rerun any affected gates. / 独立复核，保留本地分支，不推送、不合并。
