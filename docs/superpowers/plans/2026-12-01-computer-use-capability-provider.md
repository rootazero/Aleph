# Computer Use Capability Provider Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Computer Use discoverable while cold, start it after scoped authorization, and reclaim or replace its native runtime without losing submission or cleanup evidence. / 让 Computer Use 可冷态发现、在作用域授权后启动，并可回收或替换原生运行时，保留提交与清理证据。

**Architecture:** The canonical Tool registry holds stable declarations and a native-provider binding. Scoped dispatch pins a ready generation per admitted invocation, and paired RPC uses the same live lookup. Core owns session and policy decisions. A verified companion owns the native adapters and their process tree. / canonical Tool registry 持有冷态声明及原生提供者绑定。scoped 派发固定调用代际，配对 RPC 走同一实时查询。Core 持有会话与策略，已校验 companion 持有原生适配器和进程树。

**Tech Stack:** Rust, Tokio, Serde, shared length-prefix framing, target-specific desktop crates, Swift bridge, NSH release tooling.

**Spec:** [Computer Use Capability Provider Design](../specs/2026-12-01-computer-use-capability-provider-design.md)

## Global Constraints / 全局约束

- Preserve `desktop`, `desktop_ax_query_focused`, `desktop_ax_query_tree`, `desktop_ax_query_by_role`, `desktop_ax_snapshot`, `desktop_som`, `desktop_gui_locate`, `desktop_check_permissions` and paired RPC contracts. Cold listing, schema reads, and subscriptions are passive. / 保持八个工具及配对 RPC 契约，被动发现不得激活。
- Use canonical admission first, preserve `system.clipboard_read` and `system.clipboard_write` independently, and keep approval, effective arguments, target and session identity, and every final submission claim in Core. / 统一准入优先，保留 `system` 剪贴板独立授权，Core 持有最终参数、目标、会话和提交权。
- Verify each registered companion revision before launch. Keep the macOS `ai.aleph.bridge` TCC-facing native identity. Verify macOS, Linux X11 and the supported Wayland subset, and logged-in Windows independently. / 校验已登记版本，保留 macOS 原生桥签名身份，逐平台记录验收。
- Mutations require one submission claim. Stop, idle and shutdown share retirement, including original-rail input release. Treat unverifiable retirement as residual and fence unsettled targets across generations. / 仅一次提交认领，停机、空闲回收和退出共用退役流程，清理不确定时保留残留，目标隔离跨代。
- Start at `6f70411b9` in the dedicated worktree. The lead owns integration and dispatch changes. Independent agents may own the wire contract or packaging in separate worktrees once their input contracts are fixed, and a fresh reviewer checks integrated behavior. / 在独立 worktree 上工作，主线程负责接线与集成，已固定接口的独立任务使用独立 worktree，集成后独立复核。

## Review Focus / 重点审查

1. A capability registration changes after paired handler construction. The next request sees only the live binding. / 配对 handler 启动后注册表变更，只能看到实时绑定。 Task 1.
2. An invocation holds a native reference when idle retirement or replacement wins. The next generation rejects the reference without dispatching a write. / 空闲或换版发生时，旧引用被拒且不提交写入。 Tasks 2 and 3.
3. A candidate launches successfully while stop supersedes its desired intent. The candidate exits without becoming active. / 候选启动后遭停机更新意图，应退出且不得变为活动代。 Task 2.
4. A companion or bridge exits after authorization while the target still acts. Core preserves the uncertain receipt and target fence. / 授权后桥进程退出但目标仍执行，Core 保留不确定回执和目标隔离。 Task 3.
5. A settings patch saves successfully while runtime reconciliation fails or an existing package lacks a verified companion. The runtime reports the unapplied intent and preserves usable incumbent state where possible. / 配置已保存但运行时应用失败或缺少可校验 companion，报告未应用意图并尽量保留可用旧代。 Tasks 2 and 4.

---

### Task 1. Connect the live production admission path / 接通实时准入

**Files:** Create `src/capability/computer_use.rs`. Modify `src/capability/mod.rs`, `src/tools/registry.rs`, `src/tools/scoped/dispatch.rs`, `src/tools/scoped/production_policy_tests.rs`, `src/gateway/desktop_capability/dispatch.rs`, `src/executor/builtin_registry/builder/constructor/mod.rs`, `src/bin/aleph-server/commands/start/builder/agent_init/mod.rs`, `src/bin/aleph-server/commands/start/mod.rs`, `tests/paired_shell_gateway.rs`.

**Interfaces:** Define the object-safe async trait `ComputerUseAdmission` with `async fn acquire(self: Arc<Self>, cancel: CancellationToken, deadline: tokio::time::Instant) -> Result<ComputerUseCall, ComputerUseError>`. `ComputerUseCall::generation(&self) -> u64` exposes the pinned generation and the guard holds that generation's runtime until drop. Define `ComputerUseRuntime::revision(&self) -> &str` for the verified active revision and `ComputerUseRuntime::retire(&self, deadline: tokio::time::Instant) -> Result<(), ComputerUseResidual>` as an async trait method. A fake implements both traits in tests, and production gets the concrete implementation in Task 2. The registry binding is attached at declaration publication and carried by the live canonical entry. `invoke_admitted_target` acquires it only after canonical lease, policy and approval checks, then revalidates the captured canonical declaration before invoking the handler. Scope the call guard around handler execution in a Tokio task-local that the Core proxy can read. When existing owned work crosses a Tokio spawn boundary, pass the guard explicitly and install it in the child task. Keep the guard until that work settles.

- [ ] Add `computer_use_live_canonical_admission` to production policy tests and a paired late-publication case. Assert passive list and denied calls leave the fake driver's start count at `0`. Both authorized entry points share one binding and see late publication or withdrawal after handler registration.
- [ ] Run `cargo test --locked -p alephcore --lib computer_use_live_canonical_admission` and `cargo test --locked -p alephcore --test paired_shell_gateway`. Require the new assertions to fail against the current startup-captured route.
- [ ] Add a canonical native-provider binding to the Tool admission seam. Retain the existing `ToolSource::Builtin` descriptor and provenance. Remove paired `McpRegistryTool` startup captures and resolve eligible desktop names from the bound live canonical registry. Wire a controllable driver into the production construction seam for tests. Keep the existing transport available until Task 3 connects the real proxy.
- [ ] Rerun both commands and check that admission fails closed for an expired canonical lease and a withdrawn provider binding. Commit the wiring and tests together.

### Task 2. Own startup, replacement, and retirement / 建立代际生命周期

**Files:** Create `src/gateway/desktop_capability/provider.rs`, `src/gateway/desktop_capability/provider/tests.rs`. Modify `src/gateway/desktop_capability/mod.rs`. Use `src/gateway/pty/provider.rs`, `src/gateway/pty/provider/reconcile.rs`, `src/gateway/pty/provider_install.rs`, and `src/gateway/pty/provider_install_windows.rs` as existing lifecycle, cleanup and verification sources. Add shutdown ownership to `src/bin/aleph-server/commands/start/builder/startup_resources.rs`.

**Interfaces:** `ComputerUseProvider::new(driver: Arc<dyn ComputerUseDriver>, intent: ComputerUseIntent) -> Self`, `snapshot(&self) -> ComputerUseStatus`, `async fn reconcile(self: &Arc<Self>, intent: ComputerUseIntent) -> Result<(), ComputerUseError>`, and `async fn shutdown(self: &Arc<Self>) -> Result<(), ComputerUseError>`. `ComputerUseIntent { enabled: bool, revision: Option<String> }` defaults to `{ true, None }`. Implement Task 1's `ComputerUseAdmission` on `ComputerUseProvider`. `ComputerUseDriver::start(&self, revision: Option<&str>, stop: CancellationToken) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError>` is asynchronous. The driver's implementation of `ComputerUseRuntime::retire` returns success only after verified cleanup. `ComputerUseStatus` exposes intent, active revision and generation, readiness, and residual. Keep target fences separately from runtime reaping status.

- [ ] Add `computer_use_lifecycle` tests with barriers and a virtual clock. Assert concurrent first use starts once, cold stop starts zero, candidate failure keeps the incumbent, superseded starts reap their child, unverifiable cleanup blocks the candidate, and passive status reads do not extend idle. Cover acquiring as an idle timer expires and stale generation rejection after replacement.
- [ ] Run `cargo test --locked -p alephcore --lib computer_use_lifecycle`. Require the cases to exercise the real state transitions through the fake driver.
- [ ] Implement the serialized desired-state and generation transitions, one shared cold start, and a bounded drain. Use the Terminal process ownership pattern, keep an owned cleanup task through caller cancellation, and apply deadlines at the stop boundary. Start idle retirement after 5 minutes without calls or paired sessions that own provider state. Probe replacements while keeping the incumbent eligible, and recheck desired intent before withdrawal and publication. Route Gateway cleanup into `shutdown`.
- [ ] Rerun the lifecycle and Task 1 commands and commit. Assert that the driver signals reaping completion before stop returns.

### Task 3. Move native execution to the companion / 迁移原生执行

**Files:** Create `desktop/shared/src/computer_use_ipc.rs`, `crates/aleph-computer-use-provider/Cargo.toml`, `crates/aleph-computer-use-provider/src/main.rs`, and `src/gateway/desktop_capability/provider/{transport,platform}.rs`. Modify root `Cargo.toml`, `desktop/shared/src/lib.rs`, `src/executor/builtin_registry/builder/constructor/mod.rs`, `src/builtin_tools/desktop/{native,native_ref,held_inputs}.rs`, `desktop/macos/src/lib.rs`, and the paired dispatch from Task 1. Reuse desktop platform traits and `shared/protocol/src/framing.rs`.

**Interfaces:** `COMPUTER_USE_PROVIDER_PROTOCOL: u16 = 1`, `ProviderRequest { call_id: u64, generation: u64, operation: ProviderOperation }`, `ProviderFrame` with typed hello, request, preflight, commit, response and shutdown messages. Keep the `ProviderOperation` variants local to the methods actually reached through the eight tools. `ComputerUsePlatform::new() -> Self` reads the pinned `ComputerUseCall` at each operation. Extend `ComputerUseRuntime` with `async fn invoke(&self, request: ProviderRequest, submission: Option<SubmissionGuard>) -> Result<ProviderResponse, ComputerUseError>`. `SubmissionGuard` delivers a one-shot async Boolean verdict from Core. Reuse the existing `AxSubmissionGuard` closure pattern. The private inherited channel carries negotiated revision, generation and protocol, with bounded messages and correlation by call ID. Return screenshots in bounded chunks when they exceed `DEFAULT_MAX_PAYLOAD_BYTES` and enforce the whole-response cap before accumulation.

- [ ] Add `computer_use_transport` and `computer_use_submission` tests. Assert invalid handshake and malformed frame terminate startup, oversize frames fail before allocation, calls cannot observe another call's response, a revoked preflight submits zero writes, an accepted claim submits once, and loss after claim is uncertain with no replay. Assert failed input release is reported and an unsettled AX target stays fenced across a successful companion retirement.
- [ ] Run `cargo test --locked -p alephcore --lib computer_use_transport` and `cargo test --locked -p alephcore --lib computer_use_submission`. Exercise both sides with the inherited transport, including EOF after a commit permit.
- [ ] Implement framed transport and companion dispatch. On each platform construct the native desktop platform inside the companion after verified startup. Wire the macOS Swift preflight and write-time lease checks through one invocation and use the package-owned signing identity. Native bridge instances used by independent consumers keep separate lifecycle ownership. Synchronize the final Core claim with retirement and policy revocation. Keep original held-input and target cleanup attributable to the generation and reject old native references without writing.
- [ ] Swap the production built-in constructor to `ComputerUsePlatform` for the eight tools, and remove their eager native execution path. Audit direct reachability for attachment OCR, voice, power, PIM, automation and `system` clipboard. Run the Task 1–3 suites and `cargo test --locked -p aleph-computer-use-provider`; verify `system` clipboard remains available under its own authorization with Computer Use disabled. Commit after inspecting the diff for duplicate provider paths.

### Task 4. Ship the companion and reconcile live configuration / 打包与接通热配置

**Files:** `src/config/types/policies/{mod,computer_use}.rs`, `src/config/{patcher,live_apply,reload_impact}.rs`, `src/gateway/pty/provider_install.rs`, `src/gateway/desktop_capability/provider/transport.rs`, `src/bin/aleph-server/commands/start/mod.rs`, `scripts/{nsh_package,install}.sh`, `.github/workflows/aleph-app-release.yml`.

**Interfaces:** `policies.computer_use.enabled` and `policies.computer_use.provider_revision` expose the Task 2 intent through existing settings and `config.patch`. Publish `ComputerUseStatus` in the existing Capability/config runtime views from the provider snapshot. An installed revision follows the existing revision directory, manifest and SHA-256 verification contract under the `computer-use` provider kind. Only the trusted installed bundle resolver supplies an executable to the driver.

- [ ] Add `computer_use_provider_install` and `computer_use_live_apply` cases for no config, disable, replacement, digest/protocol mismatch, and unavailable persisted intent with the incumbent still serving. Assert config patch and reload report what was actually applied, and denied or disabled requests leave process count at zero.
- [ ] Run `cargo test --locked -p alephcore --lib computer_use_provider_install` and `cargo test --locked -p alephcore --lib computer_use_live_apply`.
- [ ] Register the verified bundle type in the existing resolver, then wire live patch and reload through `reconcile`. Package Core, companion and native dependencies in each supported NSH and standalone release, and use the existing `ai.aleph.bridge` signing step for the TCC-facing macOS executable. Include verified build outputs and require the companion in release artifact checks.
- [ ] Rerun both config/install suites and run `bash -n scripts/nsh_package.sh scripts/install.sh`. Exercise installation and manifest discovery from staged packages and commit with the runtime status and package evidence.

### Task 5. Verify the branch and update the references / 验收与更新参考文档

**Files:** `qa/nsh_desktop_ipc_smoke.py`, `qa/nsh_desktop_ipc_windows.py`, `qa/README.md`, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_BRIDGE.md`, and a dated evidence receipt under `docs/superpowers/runs/`.

**Interfaces:** Drive the existing scoped tool and public paired RPC. Take provider lifecycle from the Task 4 status and record OS process-tree observations alongside the app response. Use the same fixture and startup configuration for the baseline and branch.

- [ ] Run focused Core and companion suites, `cargo check --locked -p alephcore --bin aleph-server`, `cargo fmt --all -- --check`, and `git diff --check`. Record failed or unavailable commands with exact errors.
- [ ] Run installed-package desktop QA. Assert cold and denied process count `0`, concurrent active count `1`, retirement process count `0`, typed refusals under revoked permissions, consistent stop/replacement behavior and visible residuals. On macOS verify Screen Recording and Accessibility attribution and a registered revision change. Cover existing X11 and Wayland behaviors and logged-in Windows. Record native availability by OS and separately record cross-build, package and native evidence.
- [ ] Collect baseline and branch Core cold RSS plus same-fixture native call latency. Update the feature locator and desktop reference from production reachability and observed results, including independent native processes and target fences.
- [ ] Give a fresh independent reviewer the integrated branch and evidence. Resolve findings, rerun their affected checks, verify the staging set, and commit the verified documentation and evidence. / 集成后独立审查，修正后复验并提交证据与文档。
