# Terminal Capability Idle Unloading Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. Use the spec and this plan together.

**Goal:** 让空闲 Terminal companion 自动退出，保留授权请求的按需冷启动，并提供只读运行态。 / Unload idle Terminal companions, preserve authorized demand startup, and expose read-only runtime status.

**Architecture:** `TerminalCapabilitySource` remains the shared entry point. The manager retains session ownership and shares generation-scoped work reservations with the provider runtime. The runtime uses existing reconcile admission, cleanup evidence and one deadline for the active Ready generation.

**Tech Stack:** Rust, Tokio, Serde/Schemars, Aleph Gateway JSON-RPC, Python WebSocket QA.

**Spec:** [Terminal Capability idle unloading](../specs/2026-12-01-terminal-capability-idle-unloading-design.md)

## Global Constraints / 全局约束

- Work in `refactor/terminal-capability` on the isolated worktree. Preserve agent/Gateway parity, actor visibility, existing PTY wire and cleanup semantics. Keep PTY and VT in the companion. / 在隔离分支工作，保留现有授权、协议和清理语义。
- `policies.terminal.idle_timeout_seconds` defaults to `60`, accepts `0–86400`, and `0` disables unloading. Idle cleanup wait is `10` seconds and cancellable. Startup retains its separate `5`-second bound. / 默认 60 秒，0 禁用，等待清理与等待启动各用独立预算。
- Retain the current companion while a revision intent is unsettled. A confirmed stop can return to Cold. Unconfirmed cleanup must fence restart. Preserve the distinct error behavior of disable, replacement and fault reclamation. / 未协调的版本保留现有进程，清理未确认时拒绝重启。
- Apply each test to the production entry it protects. No new dependencies or protocol messages. / 按生产入口验证，不增加依赖或协议消息。

## Review Focus / 审阅重点

- A cancelled startup caller can leave Ready with no session. The Ready transition needs to arm the timer.
- A withheld Spawn, Close, Resize or abandoned request can still own work when a visible session disappears.
- An expired deadline, policy patch, new Spawn and candidate reconciliation can collide. Only the current generation can enter idle stop.
- Failed candidate preflight can leave a valid incumbent next to a rejected desired revision. Keep the incumbent serviceable.
- A full read, section read, list and forbidden third-party query must leave a cold provider and its authorization intact.

## Files / 文件分工

| Path | Responsibility |
| --- | --- |
| `src/config/types/policies/terminal.rs`, `src/config/patcher.rs`, `src/config/live_apply.rs` | Config shape, validation and persisted live application, including undo. |
| `src/gateway/handlers/config.rs`, `src/gateway/handlers/config/terminal_tests.rs`, `src/bin/aleph-server/commands/start/builder/handlers/settings.rs` | Cold read-only status, existing reload projection and production mounts. |
| `src/capability/tool_adapters.rs`, `src/gateway/pty/manager.rs` | Forward live policy and carry work reservations through existing session and operation ownership. |
| `src/gateway/pty/provider.rs`, `src/gateway/pty/provider/reconcile.rs`, `src/gateway/pty/provider/idle.rs` | Generation accounting, one generation-scoped deadline, serialized expiry, shutdown-receipt wait and policy updates. |
| `src/gateway/pty/provider/tests.rs`, `src/gateway/pty/manager/tests.rs` | Controlled clocks and provider/manager settlement tests. |
| `qa/terminal/provider_lifecycle.py`, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/TERMINAL_RUNTIME.md`, `docs/reference/SUBSYSTEM_ROUTING.md` | Real Gateway and process evidence, current Terminal architecture and subsystem routing. |

### Task 1 · Connect configuration and query / 配置和查询连线

**Consumes:** `TerminalCapabilitySource::native_lifecycle_snapshot(&self) -> Option<TerminalProviderSnapshot>`. **Produces:** `TerminalConfig::idle_timeout_seconds: u32`, `TerminalCapabilitySource::update_idle_timeout(&self, seconds: u32)`, `PtyManager::update_idle_timeout(&self, seconds: u32)`, `TerminalProviderRuntime::update_idle_timeout(&self, seconds: u32)` and a shared optional projection.

- [ ] Add focused config tests. Missing field yields `60`. `0` and `86_400` deserialize, `86_401` fails in direct deserialization and patch validation. In the existing config handler fixture, `config.get` yields `terminal_provider.state == "Cold"`, and the terminal section retains its shape. Verify an unbound source yields `null` for the full response and no companion is started.
- [ ] Run `cargo --config profile.test.package.alephcore.debug=0 test --locked --jobs 2 -p alephcore --lib gateway::handlers::config::terminal_tests`. Verify the new assertions fail on missing behavior while the original path still compiles.
- [ ] Add the `u32` serde default and schema range to `TerminalConfig`, with matching deserialization validation. Extract `terminal_provider_status(source: Option<&TerminalCapabilitySource>) -> Option<serde_json::Value>` in `src/gateway/handlers/config.rs` and consume it from both handlers. Pass the production source to `handle_get_full_config` through the existing settings registration. Keep section response handling separate inside the handler.
- [ ] Wire live policy updates under the configuration write ordering for accepted patch, rollback and reload. Read boot policy in `TerminalProviderRuntime::new`. Extend the existing intent paths only to carry the policy value. Keep a timeout-only edit separate from revision intent and verify that pending-retry checks still apply to the original revision/enable paths.
- [ ] Rerun config handler tests and `cargo check --locked --jobs 2 -p alephcore --bin aleph-server`. Record the result before moving to the runtime task. Commit Task 1 together with Task 2 if the former only stores a policy whose effect lands in Task 2.

### Task 2 · Implement generation-scoped idleness / 进程代际空闲回收

**Consumes:** live timeout from Task 1, `reconcile_gate`, `Active::finished`, session records, provider ticket and queue settlement. **Produces:** `TerminalProviderRuntime::ensure_spawn_ready(&self) -> Result<GenerationWork, TerminalProviderError>`, `TerminalProviderRuntime::reserve_work(&self, generation: u64) -> Result<GenerationWork, TerminalProviderError>`, and `GenerationWork::generation(&self) -> u64`.

- [ ] Add deterministic provider and manager regressions named with the `terminal_idle` prefix. Assert a cancelled startup still unloads, a held reservation and unconsumed/abandoned provider work fence stop, and releasing the last reservation eventually unloads. Pin the exact early-exit, Close settlement and timeout-only/reset boundaries. Cover a live background session, zero timeout, a concurrent Spawn, rejected candidate with Ready incumbent, stale deadline after successful replacement, and an unconfirmed idle stop that blocks the next Spawn. Reuse existing controlled provider fixtures and process evidence.
- [ ] Run `cargo --config profile.test.package.alephcore.debug=0 test --locked --jobs 2 -p alephcore --lib terminal_idle` and record the pre-change failures.
- [ ] Use `GenerationWork` as an RAII reservation for the current generation. Acquire it under the runtime state lock when choosing Ready/Starting for Spawn. Split persistent session and operation ownership through clones of an admitted reservation where they share a lifetime. Hold a reservation in each live `Sessions.active` record until that record is removed, and in accepted operations through reply checks or worker settlement. Carry request work through the same queue and `InFlight` ownership as the existing capacity permit so dropping a caller cannot discard admitted IPC work. Reuse the same settlement in `spawn`, `close`, `resize`, `resize_after_disconnect`, `submit_cleanup` and `invoke`. Account for queued work before registering its channel; do not take a manager sessions lock from runtime state or a reservation destructor.
- [ ] Bind idle observation to the active Ready generation and its lifetime in `provider/idle.rs`. Store timing information at source transitions so coalesced notifications cannot miss an activity/reset interval. Subscribe or reevaluate on Ready publication, last work drop, changed idle policy and revision settlement. Reuse the existing stop token and cleanup worker. At expiry obtain the reconcile gate, verify the same live identity and Ready generation under state, then recheck timeout, work, enabled state, candidate and `revision_pending`. Mark the stop as idle and fence admission in that critical section. Keep one deadline per Ready generation and stop monitoring on revocation. Explicitly rearm on revision settlement or a relevant state change, without polling.
- [ ] In `ensure_spawn_ready`, only idle Stopping may await the retiring `finished` receipt. Keep the existing caller cancellation select in `PtyManager::spawn`. Use the bounded `10`-second receipt wait and existing `Unavailable` on timeout. Before selecting a new Ready/Starting state, require confirmed cleanup and re-enter the existing enabled, intent and generation rules. Retain the provider's native failure and terminal residual handling.
- [ ] Rerun all `terminal_idle` tests, the `gateway::pty` Core test filter, the Terminal config tests, and the provider/IPC suites. Review changed call sites for lock order, cancellation, stale generation and queue ownership. Commit after targeted formatting and `git diff --check` pass.

### Task 3 · Prove production wiring / 真机连线验收

**Consumes:** `config.get` status, `config.patch` timeout, existing `pty.*` RPC and process helpers in `qa/terminal/provider_lifecycle.py`.

- [ ] Extend the existing Windows-compatible lifecycle QA to exercise an isolated temporary Gateway and installed companion. Start disabled or Cold as the fixture requires, enable with a short timeout via `config.patch`, and use read-only queries to assert zero cold companion PIDs. Verify an unauthorized config read fails. Spawn using the normal owner route, disconnect without closing, wait across an idle interval and verify the original companion and session survive. Reconnect and close the last session, then await both process identity disappearance and Cold. Call full status and `pty.list` again with no companion. Spawn a second time and require a distinct generation and live process identity. Verify final shutdown via the existing fixture cleanup.
- [ ] Build `cargo build --locked --jobs 2 -p alephcore --bin aleph-server` and `cargo build --locked --jobs 2 -p aleph-terminal-provider --bin aleph-terminal-provider`. If memory limits require it, reuse the Windows low-debug profile override for Core. Run `uv run --with 'websockets>=15,<17' python qa/terminal/provider_lifecycle.py --server target/debug/aleph-server.exe --companion target/debug/aleph-terminal-provider.exe --revision <build-revision>` with the isolated fixture. Save compact output and exact generation/PID evidence from the run. Exercise the native companion on the current OS and state which OS the evidence covers.
- [ ] Correct `FEATURE_LOCATOR.md`, `TERMINAL_RUNTIME.md`, and the relevant `SUBSYSTEM_ROUTING.md` row against the mounted Gateway and companion paths. Cross-check configuration defaults, read-only status, failure behavior, and evidence. Consolidate obsolete implementation pointers and remove duplicated status projection. Keep the references bilingual.
- [ ] Have a fresh reviewer audit generation admission, config ordering and native evidence. Apply concrete fixes and rerun affected tests. Commit QA and reference changes, verify the worktree is clean, and report commit IDs, coverage and platform limits.
