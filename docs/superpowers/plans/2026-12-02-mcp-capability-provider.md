# MCP Capability Provider Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal** · Gateway 可冷启动并继续服务入站 MCP，独立出站 Provider 按需加载，管理员可停止、关闭或换版。Keep inbound MCP in Gateway and put outbound connections behind a lazy, stoppable, replaceable provider.

**架构 / Architecture** · Core 管理授权、配置、绑定代际和 Capability 目录。Provider 复用现有 MCP 客户端与 transport，用私有双向 IPC 暴露单连接操作。Core owns authorization, configuration, binding generations and canonical publication. The process hosts the existing MCP client and transports and serves typed connection operations.

**技术栈 / Tech stack** · Rust workspace, Tokio, serde, Zahir, OwnershipTree, hosted NSH Panel, verified provider installation.

**设计 / Spec** · [2026-12-02 MCP Capability Provider](../specs/2026-12-02-mcp-capability-provider-design.md), approved at `eca4d71b1`.

**实施中的范围调整 / Implementation scope update** · Task 5 经生产入口核查，当前父运行没有可绑定到子运行及精确命令定义的执行授权。子代理继续使用可见的已注册服务；入口在解析注册表前拒绝内联命令。/ The Task 5 entry-point audit found no parent execution grant bound to the child run and exact command definition. Subagents use visible registered services, and the entry point rejects inline commands before registry lookup.

## 全局约束 / Global constraints

- Work in `refactor/mcp-capability-provider`, based on `f65603548`. Keep the existing inbound MCP protocol, authentication, expose allowlist and per-server RPC envelopes.
- Reuse the verified provider layout and platform lifecycle, existing TLS/DNS policy, Vault and OAuth, canonical Tool registry, Capability Resource projection, existing approvals and SessionEventStore.
- `auto_start = false` allows explicit per-server start. Startup restoration and passive reads start zero provider processes. Stop suppresses demand activation. Persistent disable survives restart. Confirmed crash cleanup permits later demand activation.
- Close admission and withdraw the matching generation before joining owned tasks and the managed process tree. Check the caller and exact binding before dispatch. Return post-dispatch loss as outcome unknown without replaying the call.
- Keep Sampling with the Core host model account, no model tools and a 4096-token ceiling. Preserve existing redaction, native paths, transport behavior, user-entered server configuration and plugin/subagent scope.
- Use separate child worktrees for concurrent writes. The parent integrates and verifies Cargo.lock, startup and other shared entry points. Group each independently testable change into a commit. Mark an unavailable platform run as unverified with the reason.

## 文件职责 / File ownership

| Files | Responsibility |
|---|---|
| `crates/aleph-mcp-provider-ipc/src/{lib,wire,types,protocol,jsonrpc,prompts,resources}.rs`, `src/mcp/mod.rs` | Single definition of wire and portable MCP values with stable Core reexports. |
| `crates/aleph-mcp-provider/src/{lib,main,host}.rs` and moved `src/mcp/{client,external,transport,modern,sampling,preflight}.rs` modules | Child dispatch and outbound engine, with portable error mapping and callback injection. |
| `crates/aleph-ssrf-connect/src/fetch.rs`, `src/security/ssrf/mod.rs`, `src/gateway/pty/provider_install.rs`, `src/gateway/browser_provider/lifecycle.rs`, `src/gateway/mcp_provider/` | Shared fetch policies and managed private process supervision. |
| `src/mcp/manager/{actor,handle,types,config}.rs`, `src/mcp/manager/binding.rs`, `src/mcp/{tool_bridge,sampling_bridge}.rs` | Core config, leases, auth, callbacks, snapshot convergence and typed consumer facade. |
| `src/capability/{provider_registry,zahir_facade,projection_host}.rs`, `src/tools/handlers/{mcp,registration}.rs`, `src/builtin_tools/{mcp_resource,mcp_prompt}.rs` | Canonical Resource and Tool visibility, resolution, revocation and invocation. |
| `src/orchestrator/harness_bridge/{runner_impl,prompt_build}.rs`, `src/extension/{lifecycle,registrar/mcp_registrar}.rs`, `src/agents/subagent_spawner/mod.rs`, `src/memory/extensions/mcp_adapter.rs`, `src/hub/` | Run preparation, scoped inline connections, existing management and Memory consumers. |
| `src/bin/aleph-server/commands/start/`, `src/gateway/{mcp_face,handlers/mcp_config.rs}`, `src/config/{structs,reload_impact,live_apply}.rs`, `interfaces/panel/modules/Extensions.tsx`, `interfaces/webchat/src/api/mcp.rs`, `interfaces/cli/src/commands/mcp_cmd.rs` | Production mount, live policy/expose, management UI and approval stub cleanup. |
| `Cargo.toml`, `Cargo.lock`, `justfile`, `scripts/{nsh_package,stage_development_provider,build_release_binaries,install}.sh`, `scripts/install.ps1`, `scripts/tests/test_nsh_package.py`, `.github/workflows/aleph-app-release.yml`, `qa/`, `docs/reference/` | Workspace cutover, trusted packaging, real-process QA and reference paths. |

## 审查重点 / Review focus

- 连续配置覆盖与取消中的启动 / A stopped or superseded start cannot publish a connection later. Tasks 3–4.
- 远端目录变更与下游丢事件 / An update that changes multiple facets converges through one authoritative replacement snapshot after lag. Task 4.
- 冷启动合法入站请求、无权请求及撤权 / An inbound list resolves only pre-authorized external servers, and later calls honor exposure removal. Task 6.
- 对端回复、连接初始化回调和共享空闲回调 / A scoped admitted callback can progress while the initiating operation waits, and stale callbacks do not call Vault or a model. Tasks 2–4.
- 派发边界与孤儿子进程 / A reply loss after dispatch stays outcome unknown, and stop or crash reaps the managed stdio tree before restart. Tasks 2–3 and 8.

## Task 1 · Shared contract and compatibility exports

**Files:** `Cargo.toml`, `Cargo.lock`, `crates/aleph-mcp-provider-ipc/`, `src/mcp/{mod,types,prompts,resources,protocol,jsonrpc}.rs`.

**Produces:** `aleph_mcp_provider_ipc::{PROTOCOL_VERSION, PROVIDER_ID, MAX_FRAME_BYTES, read_frame, write_frame, CoreFrame, ProviderFrame, ConnectionKey, ConnectionSpec, Request, Response, WireFailure, CatalogSnapshot}`. `ConnectionKey` carries Core-issued provider generation, connection generation, opaque scope and owner tokens, and server ID. `CatalogSnapshot` includes key, revision, complete tools/resources/templates/prompts/instructions and connection status. `WireFailure` carries `NotDispatched`, `Definitive` or `OutcomeUnknown` and a redacted diagnosis. Keep the existing MCP values accessible through `alephcore::mcp`.

- [ ] Add wire tests for oversized prefix before allocation, truncated payload, unsupported protocol, mismatched correlation ID, native path round trip, complete catalog round trip and credential diagnostics without secret values.
- [ ] Run `cargo test -p aleph-mcp-provider-ipc` and confirm it identifies the missing contract before or during the initial crate wiring.
- [ ] Move portable values once, using Core reexports. Reuse the bounded length framing pattern from `aleph-skills-provider-ipc`. Pin protocol v1, 16 MiB max frame, typed `Hello`, `Connect`, `Disconnect`, `Snapshot`, `List`, `CallTool`, `ReadResource`, `GetPrompt`, `Preflight`, `Cancel` and `Shutdown`. Use typed reverse Sampling and OAuth/MRTR response variants. Carry native `PathBuf` through a native-path wire adapter. Keep manager persistence and public MCP JSON-RPC separate from internal frames.
- [ ] Run `cargo test -p aleph-mcp-provider-ipc` and `cargo check --locked -p alephcore --bin aleph-server`. Commit the shared contract and compatible value imports after both pass.

## Task 2 · Standalone outbound engine

**Consumes:** Task 1 wire types. **Produces:** `aleph-mcp-provider` stdio executable and `aleph_mcp_provider::serve(reader, writer)`. No dependency on `alephcore`.

- [ ] Write tests with a disposable stdio server, a controlled Streamable HTTP fixture and legacy SSE. Assert initial capabilities, paged tools/resources/templates/prompts plus instructions, one catalog revision per full commit, Sampling callback during pending work, cancel/stop joining the affected work and slow handshake A allowing connection B to finish.
- [ ] Run `cargo test -p aleph-mcp-provider` against the missing or incomplete runtime and confirm the production behavior is missing.
- [ ] Move the outbound modules behind the provider entry point, using existing transport, protocol negotiation, pagination, MRTR, health and reconnect logic. Extract shared safe fetch behind an explicit HTTP-client feature on `aleph-ssrf-connect`, preserving redirect validation and DNS pinning for both consumers. Keep Core-dependent OAuth/Vault on reverse calls and callback injection. Keep a temporary compatibility build of the old consuming path only until Task 5 cutover. Use package-local typed errors at the engine boundary and retain the existing MCP error classes.
- [ ] Serve all frames concurrently with bounded admission and single writer. Forward a watch-style notification with the current catalog revision after committing the complete catalog. Subscribe before connect and use full snapshot on resync. Supervise one connection generation per key. Classify rejections before outbound dispatch and conservatively classify loss after writing a request. Clean up stdio descendants and HTTP and SSE workers on cancellation and shutdown.
- [ ] Run `cargo test --locked -p aleph-mcp-provider`, and inspect `cargo tree --locked -p aleph-mcp-provider` for zero `alephcore`. Commit the engine and its fixture tests.

## Task 3 · Verified process lifecycle

**Consumes:** Task 1 wire contract. **Produces:** `src/gateway/mcp_provider::McpProviderRuntime`, with `ensure_ready(&self) -> Result<ProviderSession, ProviderError>`, `stop(&self) -> Result<(), ProviderError>`, `shutdown(&self) -> Result<(), ProviderError>` and `reconcile(&self, desired: McpProviderPolicy) -> ProviderReceipt`. `ProviderSession::request(&self, request: Request, deadline: tokio::time::Instant) -> Result<Response, WireFailure>` belongs to one generation.

- [ ] Use a fixture executable to assert cold status does not spawn, two concurrent starts share one PID, malformed/late handshake closes the process, process exit interrupts pending requests, and a stopped session cannot send. Exercise replacement verification failure leaving the incumbent available and failed new startup recording the target revision.
- [ ] Run `cargo test -p alephcore --lib gateway::mcp_provider` and show the fixture case fails before wiring.
- [ ] Reuse verified install resolution and the platform process-group/Job primitives with the canonical `mcp` install kind. Register a passive `mcp.runtime` provider descriptor with the shared lifecycle handle. Pin request and callback identities to one session. Give retirement one operation for stop, shutdown, crash and replace. Close admission and publish generation invalidation first. Bound graceful stop, then terminate and confirm the managed tree. Use non-overlapping starts with failure surfaced for unconfirmed cleanup. Stop and disable do not clear persisted connection definitions.
- [ ] Run the same tests with a built provider and assert its actual PID and disposable stdio descendants exit in deterministic Linux QA. Commit the runtime, verified install resolver and necessary shared lifecycle changes.

## Task 4 · Core manager, ownership and canonical catalog

**Consumes:** Tasks 1 and 3. **Produces:** `McpManagerHandle::prepare_scope(&self, access: &PluginAccess, deadline: tokio::time::Instant) -> Result<()>`, `McpManagerHandle::get_binding(&self, server_id: impl Into<String>) -> Result<Option<McpBinding>>`, and `McpBinding::{list_tools,list_resources,list_resource_templates,list_prompts,read_resource,get_prompt,call_tool}` with the existing `McpClient` result shapes. Observer and CRUD methods keep their current shape. `McpBinding` is immutable metadata plus an exact generation handle.

- [ ] Add regression cases for concurrent first discovery, one slow server, explicit non-auto start, disable followed by stale callback, revoked scoped conflict on the same logical server name, a catalog update changing more than one facet, and lag recovery after ingress and subscriber saturation.
- [ ] Exercise the gaps with `cargo test -p alephcore --lib mcp::manager` and `cargo test -p alephcore --lib mcp::tool_bridge`.
- [ ] Load definitions at startup without creating runtime connections. Resolve secrets per authorized connect, retain exact binding records, and accept reverse requests only for their registered operation and scope. Maintain Core-owned snapshot and generation state without holding actor/mailbox dispatch open across IPC awaits. `prepare_scope` uses only visible auto-start definitions and an overall deadline. An explicit stop prevents a delayed start result from being committed. Preserve existing server config and migration persistence behavior.
- [ ] Build descriptors and handlers from one committed snapshot. Keep `ToolHandlerRegistry` canonical for Tool. Extend the Zahir Resource backend with external resource/template/prompt descriptors keyed by existing opaque public identifiers and visibility, and register exact owner lifetimes in `OwnershipTree`. Remove matching bindings and catalog on retirement. Subscribe before initial snapshot and keep a resync route for gaps. Check live lease and caller on typed invocation. Add a pass/fail path that calls an old handler after revoke and observes zero external dispatches.
- [ ] Rerun manager/bridge tests plus `cargo test -p alephcore --lib capability::`. Commit the Core publication and lifecycle plumbing.

## Task 5 · Cut over existing consumers and remove the runtime from Core

**Consumes:** `McpBinding`, `prepare_scope`, canonical catalog. **Produces:** production tool, prompt, resource, memory, plugin and Hub consumers using that boundary exclusively.

- [ ] Add focused cases for the first eligible runner tool snapshot and instructions, the denied runner, inline subagent scope and teardown, plugin boot restoration without start, explicit enable, Hub install verification, and lazy Memory read. Drive these through the production run or a normal consumer entry point.
- [ ] Before switching, demonstrate that the corresponding first-run/denied tests detect the missing lazy boundary.
- [ ] Obtain `PluginAccess` from the actual run before model metadata projection in `runner_impl.rs`. Request the catalog with the existing deadline policy. Read active instructions and tool descriptors from the committed catalog. Replace concrete clients in Tool handlers, Resource and Prompt builtins and Memory Adapter. Replace the direct inline `McpServerConnection::connect` with Core-issued scoped binding registration and existing inline disposal. Reuse managed lifecycle paths for plugins and preserve explicit Hub and administrator verification.
- [ ] Point production startup and shutdown at the Core manager + Provider runtime. Remove old engine files and imports from Core, including the previous public concrete client escape. Keep portable exports that callers actually use. Remove the direct `reqwest-eventsource` dependency in Core and inspect `reqwest_legacy` separately for independent callers. Browser Chrome MCP uses its own provider transport.
- [ ] Run `cargo check --locked -p alephcore --bin aleph-server`, focused Consumer tests and `rg` census for moved modules and concrete clients. Commit the consumer and production cutover.

## Task 6 · Live settings, inbound MCP and real management

**Consumes:** Tasks 3–5 runtime, bindings and catalog notifications. **Produces:** canonical `mcp_config.provider_status`, `.provider_start`, `.provider_stop` and `[mcp_provider] { enabled, provider_revision }`; live `mcp_server.expose`; status and controls in NSH Extensions.

- [ ] Test `auto_start = false` remains manually startable, persisted definitions beat both legacy formats on repeated boot, disabled and unauthorized `tools/list` cannot start the provider, explicitly exposed outbound tools discover after authorization, and a live removal updates the filtered SSE view and blocks the old call. Assert real approval uses the canonical service after stub removal.
- [ ] Run `cargo test -p alephcore --lib gateway::mcp_face` and `cargo test -p alephcore --lib gateway::handlers::mcp_config` against the missing live/discovery paths.
- [ ] Apply provider policy through existing config live-apply and verification seams. Preflight revision before persisting target, report desired and actual readiness separately, and keep `mcp_server.enabled` as restart-only. Migrate legacy `mcp.external_servers` and `unified_tools.mcp` using effective config merge precedence and persisted row precedence. Remove dormant MCP approval CLI verbs, placeholder RPC registration and tests that only pinned placeholder presence.
- [ ] Use the canonical `qualified_tool_name`/server namespace helper and current caller visibility to plan inbound discovery for exposed names after authorization. Recheck live exposure before dispatch. Subscribe to canonical publication and the expose swap, and signal list changes only when a subscriber's authorized view changes. Remove the old plugin-only notification path after proving equivalent delivery.
- [ ] Render status, Enable/Disable and Start/Stop in the real NSH Extensions route with existing RPC and config auth. Keep the compatibility Panel’s existing server controls working. Verify through the mounted UI, because backend registration alone cannot prove delivery.
- [ ] Rerun focused tests and actual `qa/mcp_face` and `qa/plugins` cases. Run `just panel-tsx-test` and verify the mounted route with the normal Panel host. Commit management and inbound wiring.

## Task 7 · Trusted development and release packaging

**Consumes:** Task 1 provider ID and Task 2 executable. **Produces:** `aleph-providers/mcp/<revision>/` compatible with the verified installer and standalone artifact `aleph-mcp-provider-<triple><suffix>`.

- [ ] Add fixture assertions in `scripts/tests/test_nsh_package.py` for the MCP binary, manifest, sidecar integrity and missing input, and run before extending packager behavior.
- [ ] Add MCP to debug/release staging in `justfile` and `scripts/stage_development_provider.sh`. Extend `scripts/build_release_binaries.sh`, `scripts/nsh_package.sh` and `.github/workflows/aleph-app-release.yml` for macOS signing/bundled source, `.exe` on Windows, Linux and standalone release assets. Use protocol version from the IPC crate and preserve revision, architecture and checksum verification. Extend release metadata and its consumers in `scripts/install.sh` and `scripts/install.ps1`. Verify a release bundle with the MCP asset stages the exact signed-manifest digest and a missing MCP asset cannot be installed as successful.
- [ ] Run `python3 -m unittest discover -s scripts/tests -p test_nsh_package.py`, `bash -n` on touched shell scripts, and the normal locally available staging/package commands. Commit packaging adapters and tests.

## Task 8 · End-to-end verification, footprint and references

**Consumes:** integrated Tasks 1–7. **Produces:** a verification run under `docs/superpowers/runs/` and aligned reference docs.

- [ ] Add a disposable production journey at `qa/mcp_provider/run.sh` with the existing plugin mock server and controlled HTTP/SSE fixtures. Exercise passive boot, concurrent eligible first demand, real Tool/Resource/Prompt/Memory consumers, OAuth/Sampling, crash with an inflight operation, update and SSE resync, config update, stop, disable plus restart, and successful replacement. Observe actual PIDs, child process exit, tool dispatch count and retired-lease behavior.
- [ ] Run workspace formatting checks scoped to touched Rust files, locked IPC/provider tests, MCP Core tests, `qa/mcp_provider`, applicable `qa/mcp_face`, `qa/plugins` and Memory scenarios. Record each real platform result and the specific blocker for each unavailable run. Check the normal Gateway dependency tree, symbol/link evidence and built package contents.
- [ ] Measure cold, active and stopped release PSS for Gateway and its managed process tree against the base on the same machine. Isolate store/home paths and match fixtures. Record byte counts or measured deltas and record whether the Provider and its owned descendants are absent during cold and stopped measurements.
- [ ] Reconcile `docs/reference/FEATURE_LOCATOR.md`, `SUBSYSTEM_ROUTING.md`, `RELEASE.md` and a narrow MCP Provider reference. Record tested limitations and remaining findings accurately. Verify the final diff, clean worktree state and commit history on the isolated branch.
