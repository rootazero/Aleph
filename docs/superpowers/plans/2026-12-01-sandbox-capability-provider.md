# Sandbox Capability Implementation Plan / Sandbox 能力实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Aleph 在首次通过准入的执行时启动独立 Sandbox provider，并可查询、停用、回收和更换已安装修订。 / Aleph starts a separate Sandbox provider on first admitted execution and can observe, disable, reap and replace it.

**Architecture** — Core holds approvals, workspace and session policy, hooks, limits, proxy and Capability projection. A private generation-bound link sends typed execution plans to a digest-verified local provider that owns native profiles, child processes and cleanup. First connect all current call paths to the execution seam, then replace the native adapter with the process adapter.

**Tech Stack** — Rust 1.99, Tokio, serde, Aleph provider and protocol crates, Windows Job Objects, Linux cgroups and Unix descriptor passing, macOS Seatbelt.

**Spec** — [Sandbox Capability provider design](../specs/2026-12-01-sandbox-capability-provider-design.md)

## Global Constraints / 全局约束

- Work only in the isolated Sandbox worktree. Stage explicit files for each commit. Read the spec and the Sandbox routing row in `docs/reference/SUBSYSTEM_ROUTING.md` before editing.
- Core owns authorization and session truth. Preserve existing facilities, operation results, cancellation and audit order. Tool and RPC inputs cannot supply raw native profiles or bypass sandbox execution. The shipped Core has no dependency on the executable provider crate.
- Gateway has one Sandbox owner. Capability IDs are stable, leases and controls are generation-bound, inquiry stays passive, and only asynchronous admitted execution can start a provider. Standalone Node and `sandbox-debug` use the invoking CLI's effective config and close their own owner.
- Only `sandbox.enabled` and `sandbox.provider_revision` become exact live config keys. Use adjacent `bundled` or install-verified revisions. Preserve the current Core lifetime cleanup barrier and exercise parent disconnect. The spec puts a persistent recovery journal outside this delivery.
- Exercise the real production entry points. Separate native, CI, and static evidence by OS. Keep comments in English and reference docs bilingual.

## Review Focus / 评审重点

- Approval changes or expires while a request waits for first startup. Task 1 preserves Core post-approval rechecks and Task 2 verifies the same deadline applies through provider startup.
- Binary stdio saturates the data path while an operator stops a job. Task 2 exercises control handling with a blocked consumer and checks preservation of stream EOF and exit ordering.
- The Linux workspace directory is renamed or replaced between approval and launch. Task 2 checks that the received descriptor belongs to the originally approved inode and launch refuses the replaced path.
- A timed-out stop leaves an uncertain scope, and a concurrent config write tries to re-enable execution. Task 3 asserts that the old generation remains observable and new admission remains closed.
- The installed checksum is valid but the executable reports an incompatible protocol. Tasks 3 and 4 exercise replacement and release selection so an incompatible candidate cannot retire the active generation.

---

## File map / 文件分工

| Boundary / 边界 | Files and responsibility / 路径与职责 |
| --- | --- |
| Core admission | `src/sandbox/{mod,command,driver,factory,managed}.rs`, `src/sandbox/workspace/{mod,proxy}.rs`, `src/sandbox/shell_workspace.rs` retain the policy and caller contracts. |
| Production call sites | `src/gateway/execution_engine/shell_effect.rs`, `src/builtin_tools/browser_tools/companion/process.rs`, `src/bin/aleph-server/commands/{node,sandbox_debug}.rs`, `src/bin/aleph-server/main.rs` use owned operations and effective config. |
| Wire and native execution | `crates/aleph-sandbox-provider-ipc/` owns typed values and framing. `crates/aleph-sandbox-provider/` owns provider entry, native platform drivers and scope reaping. `src/sandbox/provider/{mod,transport}.rs` owns parent-side demand and transport. `src/gateway/pty/provider_install.rs` supplies the verified artifact resolver already shared by process providers. |
| Composition and live management | `src/bin/aleph-server/commands/start/{mod.rs,builder/startup_resources.rs}`, `src/capability/projection_host.rs`, `src/sandbox/config.rs`, `src/config/{reload_impact,live_apply,patcher}.rs`, `src/gateway/handlers/config.rs` mount and govern the single owner. |
| Distribution, evidence and docs | `Cargo.toml`, `Cargo.lock`, `justfile`, `scripts/{nsh_package.sh,install.sh,install.ps1,stage_sandbox_provider.sh}`, `.github/workflows/{aleph-app-release,aleph-core-ci}.yml`, `scripts/tests/test_nsh_package.py`, `qa/sandbox/`, `docs/reference/{FEATURE_LOCATOR,SANDBOX,PROCESS_MANAGEMENT,RELEASE}.md` and exact references identified by the schema and documentation search. |

### Task 1 — Connect all current callers / 收敛现有调用

**Files:** Core admission and production call sites above. Use `src/sandbox/workspace/mod.rs` existing fake-driver tests and Gateway and browser tests.

**Consumes:** `Sandbox::execute`, `Sandbox::execute_controlled`, existing `ManagedSpawn`, `ShellLifecycle`, `OwnedWorkspaceRoot`, and the current in-process `OsSandboxDriverTrait`.

**Produces:** Linux `Sandbox::can_run_fixed_jsonl(&self, config: &Config) -> bool`, `Sandbox::fixed_jsonl_policy(&self) -> Option<Arc<ShellPolicy>>`, and `Sandbox::execute_fixed_jsonl(&self, command: SandboxCommand, workspace: &ShellWorkspace, control: &ShellLifecycle, deadline: tokio::time::Instant) -> Result<SandboxOutput, SandboxError>`. `ShellPolicy` and `ShellWorkspace` are opaque types at the public trait boundary, with creation and policy use kept inside Core. The Gateway keeps its owned workspace and control for input effects and captures the same compiled policy by `Arc`. Managed execution uses `Sandbox::managed_preflight(&self) -> Result<(), SandboxError>` and `Sandbox::spawn_managed(&self, command: SandboxCommand) -> Result<ManagedSpawn, SandboxError>`. `Sandbox::execute`, `execute_controlled` and `summary` stay the public entry points for their current consumers.

- [x] Pin a regression with `sandbox_denied_before_driver_dispatch` and `sandbox_managed_admission_preserves_session_and_stdio`. Assert that a denied or cancelled approval yields zero dispatches, allowed capability and validated workspace reach the same fake driver, and a managed wait returns the same exit evidence after `take_stdio`.
- [x] Run `cargo test -p alephcore --lib sandbox::workspace` and confirm the new checks fail at the missing seam.
- [x] Move the fixed-offer, bind and launch and managed preflight/spawn calls onto `Sandbox`. Preserve Core's policy sequencing and proxy lifetime. Remove concrete `as_workspace` and borrowed `managed` once `rg` shows their production consumers migrated. Wire effective `Config` through Node and `sandbox-debug` and test their disabled case with a temporary `--config` file. Keep the existing driver in the production composition for this commit.
- [x] Run the workspace, Gateway shell execution, and browser companion test modules plus `cargo check -p alephcore --bin aleph-server`. Confirm disabled CLI execution returns the existing disabled error and prompt summaries remain passive.
- [x] Commit `refactor(sandbox): connect production callers to owned execution operations`.

### Task 2 — Move native isolation behind the demand transport / 迁移原生隔离

**Files:** Wire and native execution paths above plus `src/sandbox/{driver,factory,managed,command,mod}.rs`, `src/sandbox/workspace/{mod,proxy}.rs`, `src/bin/aleph-server/{cli.rs,main.rs,commands/start/mod.rs}` and `Cargo.toml`. Move sandbox-specific files now under `src/sandbox/{platforms,sandbox_init.rs,windows_init}`. Keep pure policy and path rules that have Core consumers in the existing fact source or move their shared value definitions to the IPC crate; native drivers and Core cannot import each other.

**Consumes:** Task 1's owned operations, `ProviderHandle::{acquire_call,transition,subscribe_changes}`, shared `aleph_protocol::framing`, existing release artifact resolver and native runner/containment mechanisms.

**Produces:** In `aleph-sandbox-provider-ipc`, `PROTOCOL_VERSION: u16 = 1`, `ExecutionId { generation: u64, sequence: u64 }`, `ExecutionPlan`, `ExecutionMode`, `SandboxRequest` and `SandboxEvent`. `ExecutionMode` distinguishes foreground, controlled shell, fixed JSONL and managed. `ExecutionPlan` carries effective capabilities, approved root identity, program/args/explicit env, time and output limits, plus credited stdin where needed. It contains no profile or approval material. In Core, `SandboxProvider::new(config: SandboxConfig) -> Arc<Self>`, `handle(&self) -> &ProviderHandle`, and `close(&self) -> Result<(), SandboxError>` (async). `build_sandbox` accepts an owned execution backend. The process adapter implements the same execution boundary as the existing driver.

- [x] Add protocol tests `rejects_oversize_and_wrong_generation`, `lossless_streams_under_backpressure`, and `fixed_workspace_fd_matches_approved_inode`. Assert `8_388_608` frame payload accepted, `8_388_609` refused before allocation, invalid/generation-mismatched control cannot affect a current job, independent stdout/stderr preserve bytes/EOF, cancellation lands with a full data queue, and exactly one approved descriptor is consumed for fixed launch. Test truncated ancillary data, zero or multiple FDs, replaced workspace path and parent disconnect. Check refused requests never allocate a PID.
- [x] Run `cargo test -p aleph-sandbox-provider-ipc` and confirm the tests fail at the unimplemented transport.
- [x] Implement private length-prefixed UTF-8 JSON using the shared 4-byte big-endian header. Encode byte fields in standard base64 and cap stream data at `64 KiB` decoded per frame. Use generation-bound monotonic sequence starting at `1`, independent `16`-frame data and `16`-frame control queues per connection, and receiver credit so reading control never waits for a slow data consumer. Bound metadata with the frame ceiling and encode arbitrary stdin/output incrementally, preserving the caller's configured total output ceiling. On Unix use a dedicated inherited `SOCK_SEQPACKET` socketpair endpoint for associated descriptor transfer on Linux, pairing the ancillary record with `ExecutionId` before fixed launch. Keep protocol/descriptor endpoints closed to executed children. Treat a partial frame as connection failure. Bridge controlled stdin through the existing lifecycle and report ready, delivered prefix, EOF and terminal state at their present effect boundaries. Keep per-job output accounting, denial hints, terminal evidence and redaction semantics.
- [x] Move the native driver, platform profiles, native managed processes and both internal init subcommands to the provider. Provide the approved config in the handshake and check provider identity, version, generation and execution modes. Preserve Core's final admission and proxy guard; emit `Ready` or child output only after spawn. Use the existing Terminal timings for hello (`3 s`), config ACK (`5 s`), stop receipt (`3 s`) and provider child wait (`2 s`), and the existing remaining Sandbox command deadline through startup and execution. Parent disconnect seals admission and invokes bounded scope cleanup. Keep same-generation cleanup controls after the admission gate closes.
- [x] Switch Gateway, Node and `sandbox-debug` factories to the process adapter. Publish `Cold` before demand and run synchronous preflight without starting a child. Coalesce initial admitted calls into an owner-owned launch and fence all handles by generation. Check `cargo tree -p alephcore --edges normal` for no `aleph-sandbox-provider` executable crate; only the IPC package can appear.
- [ ] Pass `cargo test -p aleph-sandbox-provider-ipc`, `cargo test -p aleph-sandbox-provider`, relevant `alephcore` Sandbox tests and `cargo check -p alephcore --bin aleph-server`. Verify approval expiry during cold start, first-waiter cancellation, concurrent demand, no retry after disconnect, native scope cleanup and ordinary stream semantics with actual process tests.
- [x] Commit `feat(sandbox): isolate native execution in a demand-started provider`.

### Task 3 — Mount lifecycle and exact live config / 挂载生命周期和精确热更新

**Files:** Composition and live-management paths above, Core owner/transport and `src/capability/provider_registry.rs` if its existing passive registration entry needs a focused change. Follow production config registration call sites found with `rg -n 'reload_with_sources|with_terminal_source' src`.

**Consumes:** `SandboxProvider::new`, `handle`, `close`, verified artifact resolver and existing live-config receipt path. Reuse the same Gateway owner for execution and status.

**Produces:** `SandboxConfig::provider_revision: Option<String>` with omitted value selecting `bundled`; `SandboxProvider::apply_selection(&self, enabled: bool, revision: Option<&str>) -> Result<(), SandboxError>` (async); and `SandboxProvider::seal_admission(&self)` as the early shutdown gate. Reuse the existing Zahir declaration/visibility route with stable ID `sandbox` and register no synchronous activator.

- [x] Add tests `sandbox_live_keys_are_exact`, `sandbox_stop_timeout_blocks_reenable`, `sandbox_incompatible_candidate_keeps_active_generation`, and `sandbox_capability_reads_are_passive`. Assert policy/config siblings retain their existing restart classification, selector changes alone leave the compiled Linux policy valid, cold reads start zero children, enabled and disabled receipt truth matches the owner, and an incompatible candidate leaves the active revision and generation usable. Exercise disable racing first startup and a second stop, re-enable or replacement submitted while cleanup is unresolved.
- [ ] Run targeted `alephcore` library tests for config reload/patch and Sandbox owner. Confirm new assertions fail before patch/reload and projection wiring.
- [x] Wire config patch and explicit/watcher reload through the same serialized owner transition. Keep the Gateway's Core policy path installed while the provider is disabled, and check the owner's admission state before approval or native dispatch. Derive the Linux `ShellPolicy` fingerprint from the existing boot-only sandbox and security inputs after excluding the two live selector keys. Offer and launch also consult live admission and generation. Prevalidate candidate artifact and protocol before sealing the serving generation. A bounded, handshake-only candidate probe may check compatibility during explicit active replacement, with no execution permitted and no transition to Ready until the serving generation retires. Cold config changes and reads stay passive. Persist selection via existing authorized config paths. Keep failed apply receipts truthful and use the existing config product semantics for retry. Disable seals admission, asks active operations to cancel, and waits for confirmed cleanup before projecting `Disabled`. Return `Cold` on re-enable.
- [x] Register the one production declaration in ProjectionHost and thread its owner to both startup cleanup and the main shutdown sequence. Seal first, retain old job controls while the bash and browser paths clean up, then await provider and close projection. Report actual state and outcome in the existing capability and diagnostic reads.
- [ ] Pass the targeted config, Capability projection, Sandbox owner, shell, and browser tests and `cargo check -p alephcore --bin aleph-server`. Verify handshake-only replacement leaves at most one serving generation and same-Core residuals survive repeated disable attempts.
- [x] Commit `feat(sandbox): wire capability lifecycle and live configuration`.

### Task 4 — Package and verify real entry points / 打包并验证真实入口

**Files:** Distribution paths above, `qa/browser_managed/run.sh` and `qa/README.md` for the current browser entry where needed, and a `qa/sandbox/` fixture that records PIDs, state receipts and per-platform evidence. Keep QA artifacts out of Git unless they are the evidence summary.

**Consumes:** The production owner and the package name `aleph-sandbox-provider`; a platform-suffixed executable and the existing digest/protocol manifest convention.

- [x] Extend `scripts/tests/test_nsh_package.py` with assertions that a complete artifact is staged and hashed and omission fails before packaging. Add a fixture selector check that a malformed revision and mismatched digest fail, plus a native check that an installed executable with the wrong protocol cannot replace the active generation.
- [x] Run `python -m unittest discover -s scripts/tests -p test_nsh_package.py` and confirm the new Sandbox package assertions fail before staging.
- [x] Wire local `just` builds, NSH package inputs, Unix/Windows installers, release checksum manifests and three-platform CI. Follow the graph provider's stage, manifest and installed validation patterns and add Sandbox to the same artifact completeness checks. Preserve release rollback through the existing selection semantics.
- [ ] Build actual local and packaged artifacts on the available host. Exercise production Gateway capability reads, ordinary tool execution and denial, managed browser, controlled Shell, Node and `sandbox-debug`. Use `qa/browser_managed/run.sh open` and `reap` where the host browser environment supports them. On Linux use a delegated cgroup v2 host with the fixed bwrap and JSONL executables and exercise offer → open → input → EOF → output → terminal record. On macOS exercise Seatbelt policy, cancellation and cleanup, and on Windows exercise AppContainer/Job-supported routes and actual process lifetime. Test stale handle, backpressure, Core crash, provider crash, compatible and incompatible replacement, release rollback and cold process absence. Record exact binaries, elapsed startup and Core working set using equal conditions for baseline and candidate. Record CI/native availability and individual results by OS.
- [x] Pass packaging tests and available native suites, verify installed checksums and confirm no provider child before admitted execution or after confirmed stop. Commit `build(sandbox): ship the provider and verify native lifecycle` with the reproducible QA fixture and run evidence. The Windows ZIP and Inno payloads both passed the native CLI and digest assertions. The remaining platform rows are tracked in the [run record](../runs/2026-12-02-sandbox-provider-validation.md).

### Task 5 — Reconcile references and review delivery / 对齐参考文档并审查交付

**Files:** `docs/reference/{FEATURE_LOCATOR,SANDBOX,PROCESS_MANAGEMENT,RELEASE}.md`, affected Capability and configuration sections, `qa/README.md`, and this plan's completed checklist.

**Consumes:** The shipped call paths, config keys, package paths and actual QA receipts in Tasks 1–4.

- [x] Trace every Sandbox entry inventoried in the spec. Run `rg -n 'create_platform_driver_from_config|as_workspace\(|\.managed\(|SandboxInit(Windows)?|aleph-sandbox-provider' src crates docs/reference scripts`, inspect remaining hits, and remove unused old compatibility or startup paths. Retain shared file-tool and PTY contracts that still have callers.
- [x] Update `FEATURE_LOCATOR.md` in the Sandbox, provider, Gateway tool and config routes and update the relevant reference pages. Describe cold/ready/stopped behavior, ownership, live selectors, available package builds, error outcomes, and where to reproduce each native verification. Cite evidence for every platform status.
- [ ] Run `git diff --check <base>..HEAD`, focused rustfmt checks on changed Rust, relevant Cargo tests, packaging tests, and check touched reference links and headings. Obtain an independent branch review of Core authority, terminal evidence, installed artifact trust and shipping paths. Fix review findings and repeat affected checks.
- [x] Commit `docs(sandbox): reconcile capability, runtime and release references`. Verify branch history and clean isolated worktree. Report final commits, native results by platform and any checks that could not be run.
