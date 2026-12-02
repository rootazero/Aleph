# ACP Cold Recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Discover configured ACP adapters and saved sessions at boot, then attach to the original remote session only on an admitted operation.

**Architecture:** The existing `AcpAdapterManager` owns registration, saved association, live session, and retirement. An `acp/<harness-id>` Agent Capability exposes delegation through Zahir. Tools and Teams retain their existing contracts and share the manager's admission and session owner.

**Tech Stack:** Rust, Tokio, Serde, existing ACP fixture executable and Zahir special-handler registry.

**Spec:** `docs/superpowers/specs/2026-12-01-acp-a2a-capability-lifecycle-design.md`

## 全局约束 / Global constraints

- Keep the persisted ACP record format and the existing persistence writer. Startup indexes records only. Session-dependent calls must use `session/load` with the original ID.
- Preserve native and oneshot adapter modes, named sessions, default cwd, explicit replacement, and existing trust gates. Discovery, cancel, and stop of a dormant session leave process count at zero.
- Observe the worktree boundary, use English comments and bilingual reference documentation, and preserve Core as the authority.

## 文件责任 / File layout

- `src/acp/manager/harness_admin.rs` owns inventory and configured adapter admission. `src/acp/manager/lifecycle.rs` owns session activation and retirement. `src/acp/protocol.rs` and current inventory consumers share the session state vocabulary.
- `src/acp/capability.rs` projects adapter inventory through the existing Zahir special registry. Server startup mounts the projection and owns its subscription. Existing Tools and Teams keep the shared ACP Manager.
- `tests/acp_lifecycle_e2e.rs` proves process and wire behavior with the existing subprocess fixture.

## 审阅重点 / Review focus

- A saved session is visible before the first connection, including during its first-start reservation. Task 1, `cold_restore_only_loads_on_first_use`.
- Update or stop racing first use leaves the retired owner unable to attach again. Task 1, extend the existing update and shutdown subprocess regressions with a saved session.
- A failed `session/load` preserves the exact ID and never falls through to `session/new`. Task 1, extend the existing failed-load fixture.
- Disabled and replaced adapter registrations cannot dispatch through retained descriptors. Task 2, `stale_or_disabled_acp_capability_never_spawns`.
- Existing direct Teams and Tool calls share the same session and preserve notifications. Task 2, `capability_and_tool_share_named_acp_owner` and the existing Teams test slice.

### Task 1 — Index sessions at startup and attach on demand

**Files:** `src/acp/manager/harness_admin.rs`, `src/acp/manager/lifecycle.rs`, `src/acp/manager/tests.rs`, `src/acp/protocol.rs`, `src/bin/aleph-server/commands/start/mod.rs`, `src/gateway/handlers/acp_config.rs`, `interfaces/webchat/src/api/acp.rs`, `tests/acp_lifecycle_e2e.rs`.

**Produces:** `pub fn index_saved_sessions(&self, persisted: Vec<PersistedAcpSession>) -> usize` on `AcpAdapterManager`, `AcpSessionState::Dormant`, and `async fn owner_for_session_operation(&self, harness_id: &str, cwd: &str, session_name: Option<&str>) -> Result<Arc<SessionEntry>>` for operations requiring an existing session. Existing manager entry points retain signatures.

- [ ] Extend the existing subprocess fixture with `cold_restore_only_loads_on_first_use`. Index one saved association, assert no fixture frames and a dormant row with the original ID, then issue concurrent operations for the same key. Assert one initialize, one `session/load` for the original ID, and zero `session/new`. Run `cargo test -p alephcore --test acp_lifecycle_e2e cold_restore_only_loads_on_first_use` and capture why it fails before the change.
- [ ] Replace the eager `restore_sessions` implementation with `index_saved_sessions`. Insert only into vacant slots that are neither retiring nor live, publish one inventory update when changed, and retain valid persisted associations even when a harness is temporarily unavailable. The startup success log reports indexed associations. Remove the eager restore path after migrating the test caller.
- [ ] Project a saved-only slot with no `load_failure` as `Dormant`, a saved-only slot with `load_failure` as `Error`, and live slots using the existing state. Check `acp.sessions`, Tool session-control results, and the webchat consumers for exact state matching. Preserve previous wire literals and add lowercase `dormant` to the typed view where applicable.
- [ ] Implement `owner_for_session_operation`. Capture a live owner or a saved association and its epoch under the existing state lock. For a saved association, use normal native admission and call `acquire_owner` with `establish_id = false`, `replace = false`, and the captured epoch. A non-existent association returns the existing session-not-found result. Use it for mode, model, and config operations. Keep list, cancel, and stop on their present non-activation paths. Rename the optional private `restore_epoch` parameter to reflect its general saved-association use.
- [ ] Extend `stop_preserves_saved_id_and_failed_load_does_not_create_a_replacement` with dormant inventory, explicit first-use failure, and retry after failure. Extend the existing update and shutdown race tests with a saved-session path. Assert that only the current owner may attach and that the child is reaped after stop.
- [ ] Run `cargo test -p alephcore --test acp_lifecycle_e2e`, `cargo test -p alephcore --lib acp::manager`, and `cargo check -p aleph-panel` if its consumer changed. Commit the cold-recovery slice.

### Task 2 — Project ACP adapters as Agent Capabilities

**Files:** create `src/acp/capability.rs`. Modify `src/acp/{mod.rs,manager/harness_admin.rs}`, `src/bin/aleph-server/commands/start/{mod.rs,builder/startup_resources.rs}`, `src/builtin_tools/acp_tools.rs`, `src/executor/builtin_registry/builder/constructor/agent_acp_tools.rs`, and `docs/reference/FEATURE_LOCATOR.md` §3.19. Use `src/a2a/capability.rs` as the existing special-Agent model.

**Consumes:** Manager registry snapshots and the `prompt_named` call. **Produces:** `pub async fn mount_agent_projection(host: &ProjectionHost, manager: Arc<AcpAdapterManager>) -> Result<JoinHandle<()>>` and private `fn capability_id(harness_id: &str) -> CapabilityId`. The special handler accepts the existing `AcpDelegateArgs` schema and emits the existing `AcpDelegateOutput` shape.

- [ ] Add `stale_or_disabled_acp_capability_never_spawns` and `capability_and_tool_share_named_acp_owner`. Assert that inventory appears without creating a child, update/disable invalidates the old lease, an old lease leads to zero subprocess launches, and canonical Tool and Capability calls to the same named session have one owner and retain streamed output.
- [ ] Project enabled configured adapters and their mode into `CapabilityKind::Agent` using the existing `SpecialRegistrationHandle` and `OwnershipTree`. Take the inventory revision and configure-generation identity from the manager's registration state under one lock. Subscribe before the initial snapshot. On reconciliation, retire handles for missing or changed IDs and install replacements with current ownership. Recheck the captured registration through the manager at admission so pre-reconciliation calls cannot use the new configuration with an old lease.
- [ ] Move the typed delegation body behind the ACP Agent handler and use it for the production `acp_delegate` tool. Preserve the tool input schema, available-harness errors, result and chunk notifications. Resolve the cwd and apply the manager's configured trust and mode. Teams and session management keep the existing manager, so they see the same session owner and persistence. Keep standalone Tool construction working through the same shared delegate body when its caller does not have a mounted Zahir facade.
- [ ] Mount and retain the subscription worker during server assembly. Close and join it when the manager shuts down. Confirm config create, update, disable, and delete all flow through existing registration mutation APIs and publish the same inventory revision.
- [ ] Run `cargo test -p alephcore --lib acp::` and `cargo test -p alephcore --test acp_lifecycle_e2e`. Run the Teams ACP manager tests located by `cargo test -p alephcore --lib -- --list` and verify the startup control and registry flows. Update the bilingual ACP reference in `FEATURE_LOCATOR.md` with the cold boot proof, actual remaining process ownership, and state literals. Commit the Capability wiring slice.
