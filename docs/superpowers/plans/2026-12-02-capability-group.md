# Capability Group Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** · Ship operator-managed Terminal and Memory groups on Aleph’s existing Capability and configuration surfaces. / 在现有 Capability 和配置入口发布 Terminal 与 Memory 的组治理。

**Architecture** · `Config` persists membership and desired enablement. One Group reconciler submits source-owned admission and lifecycle changes from the configuration commit boundary. The standard Tool registry and Gateway EventBus publish authorized control and observation. / 配置持久化归属与意图，组协调器在配置提交边界调用各成员的生命周期，Tool 和 EventBus 发布管理与状态。

**Tech Stack** · Rust, Serde, Tokio, schemars, existing Gateway events and source receipts.

**Spec** · [Capability Group design](../specs/2026-12-02-capability-group-design.md)

## Global Constraints / 共同约束

- Work only on `refactor/group-capability` in the isolated worktree. / 隔离分支执行。
- Effective admission is `native_enabled && group_enabled` for grouped providers. Empty `capability_groups` preserves established behavior. / 空组配置保留既有行为。
- The existing Terminal and Memory owners retain lifecycle, cleanup, authorization and lease authority. / 成员保有运行时、清理和授权权威。
- A disabling revision becomes visible after the affected sources fence admission. Reopening, moving or deleting an unsettled assignment returns a retryable conflict. / 先关准入再发布版本，未收尾成员拒绝重新开启或迁移。
- Use native APIs and the existing policy gate. Add no dependencies. / 复用源接口和权限门，零新增依赖。

## Review Focus / 审阅重点

| Condition / 条件 | Verification / 验证 |
|---|---|
| Old file and duplicated membership | Empty default and a configuration validation failure in Task 1 |
| A reader races stop and another operator attempts reopen | Fence and conflict tests in Tasks 2–3 |
| Failed cleanup then process restart | Old assignment remains persisted in Task 3 |
| Caller disconnects after configuration save | Source receipt settles independently in Task 3 |
| Subscriber starts during a commit or lags | Subscribe-first snapshot and resync test in Task 4 |

## Task 1 · Type the persisted intent / 配置类型

- [ ] Add configuration tests that deserialize an omitted `capability_groups` section and reject two assignments for `terminal`; assert `effective_terminal().enabled` and `effective_memory_enabled()` are false under a disabled group even when their native flags are true.
- [ ] Run `cargo test -p alephcore --lib capability_groups` and confirm the new test contract initially fails.
- [ ] Add `src/config/capability_groups.rs` with `GroupId`, `GroupMember::{Terminal, Memory}`, `GroupDefinition { enabled: bool, members: BTreeSet<GroupMember> }`, and `validate_groups(&BTreeMap<GroupId, GroupDefinition>) -> crate::error::Result<()>`. Add `Config::capability_groups`, `Config::effective_terminal(&self) -> TerminalConfig`, and `Config::effective_memory_enabled(&self) -> bool`. Hook validation into shared config validation and persistence.
- [ ] Run the focused test and commit the tested configuration change with the first integration that consumes it.

## Task 2 · Reuse source-owned admission and receipts / 成员准入和回执

- [ ] Add `group_stop_submission_fences_memory_before_wait`: start Memory, submit stop, assert status is `Draining` and new operations fail before awaiting the receipt, then await `Off`.
- [ ] Run `cargo test -p alephcore --lib group_stop_submission_fences_memory_before_wait` before and after the change.
- [ ] Edit `src/memory/runtime/mod.rs` to provide `MemoryRuntime::submit_stop(&Arc<Self>) -> MemoryStopReceipt`, whose `wait(self) -> Result<MemoryStatus, AlephError>` joins the existing driver without issuing a new stop. Keep `stop` as submission plus wait with the original error semantics. Use the existing Terminal submission and cleanup evidence; add a read-only settlement accessor inside its source if needed.
- [ ] Use effective config at the real boot and per-call gates in `src/bin/aleph-server/commands/start/mod.rs`, `src/capability/tool_adapters.rs`, and the Memory turn/status consumers. Verify disabled Memory does not start and configured Terminal remains cold until Spawn.

## Task 3 · Reconcile config commits and source receipts / 配置和生命周期连线

- [ ] Cover `group_reopen_conflicts_during_stop`, `group_failed_retirement_preserves_persisted_assignment`, `group_cancelled_waiter_preserves_stop`, and transfer into an enabled destination. Assert unchanged siblings keep their generations, affected generations turn over on the next activation, and persisted state survives a fresh config load.
- [ ] Add `src/capability/group.rs` with `GroupRuntime`, a config-bound `validate_transition(before: &Config, after: &Config) -> Result<()>`, and submitted member receipts observed through `GroupRuntime::view(&Config, &GroupId) -> Option<GroupView>`. Capture each edit’s incarnation and monotonic revision and assign ownership of accepted operations before an await.
- [ ] Update `src/config/patcher.rs`, `src/config/live_apply.rs`, and `src/gateway/handlers/config.rs` so patch, reload, rollback, and operator commands compare effective member settings, validate retirement and false-to-true transitions, and fence before unlocking config. Submit independent member work under source ownership and settle it after unlock. Share this path with `self_config` through the patcher. Close mutation at startup-resource cleanup and reuse both existing final source shutdown calls.
- [ ] Run `cargo test -p alephcore --lib group_` and relevant `config::patcher` and Gateway reload tests. Commit tested lifecycle integration.

## Task 4 · Publish the operator surface / 管理和订阅

- [ ] Add tests for stale revision, ordinary operator authorization, partial outcome and retry, event snapshot races and lag. Assert discovery and status reads leave providers idle.
- [ ] Register typed `capability_group` in the owning builtin tool registry and add it to `src/gateway/method_authz.rs`. Inputs are `list`, `get`, `put`, `start`, `stop`, `retry`, `move`, and `delete`. Group mutations check revision while holding the canonical config writer. `move` checks both IDs and revisions before saving both membership edits.
- [ ] Add typed notices in `src/gateway/event_bus.rs` and route them through the operator-only subscription entry. Read initial state after subscription is established; notices trigger an authorized reread. Publish native Terminal and Memory changes from their current observation streams.
- [ ] Run the focused Gateway and Tool tests through their normal routes. Commit the tested surface.

## Task 5 · Verify the production slice and update references / 生产验收和文档

- [ ] Run the Terminal companion integration test through the server’s existing provider path and the Memory lifecycle tests. Assert child exit, old generation rejection, raw memory storage continuity and fresh derived handles.
- [ ] Run `cargo fmt --all --check`, `cargo check -p alephcore --bin aleph-server`, targeted tests from Tasks 1–4, and `git diff --check`.
- [ ] Review the full diff independently and correct findings. Update `docs/reference/FEATURE_LOCATOR.md` and Capability, Terminal or Memory reference sections affected by the actual behavior. Document exact commands, effective enablement, source cleanup boundaries and conditional verification evidence.
- [ ] Commit the references and verify branch and worktree status. / 提交文档并核对分支与工作区。
