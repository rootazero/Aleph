# A2A Outbound Provider Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Serve inbound A2A and read configured outbound peers with zero outbound processes or peer requests until a foreground outbound operation is admitted.

**Architecture:** Core owns peer registration, authorization, and inbound tasks. A release-paired `aleph-a2a-provider` companion owns outbound HTTP over typed private pipes. The existing Agent Capability projection becomes the production invocation path to the companion.

**Tech Stack:** Rust, Tokio, Serde, `aleph-protocol`, existing reqwest outbound transport and provider installation discipline.

**Spec:** `docs/superpowers/specs/2026-12-01-acp-a2a-capability-lifecycle-design.md`

## 全局约束 / Global constraints

- Conserve v1.0, v0.3, and Aleph legacy wire support. Keep public Tool, Teams, and Gateway arguments and results. Preserve security policy, address pinning, request deadlines, and remote task permission scoping.
- Use installed companion release equality and wire protocol version `1`. Pass per-call credentials over private IPC only. Reap retired processes before starting replacements. Limit concurrent requests to `32`, outbound command queue to `64` frames, and each encoded frame to `8 MiB`. Bound companion readiness to `5 s`, task-ID acquisition after cancellation to `1 s`, and provider stop to `5 s` including the companion cancellation grace period. Give cancellation its own bounded control path so saturation with submissions cannot hide it.
- Foreground delegation and explicit peer add or refresh can start the companion. Inventory and opt-in background health never do. No automatic replay after possible submission. Terminal `Unknown` preserves uncertainty after disconnect, deadline, or unconfirmed cancellation.
- Work on the isolated branch. Use English source comments and bilingual reference text. Verify actual platform coverage and identify any package, runtime, or signing checks that need another host.

## 文件责任 / File layout

- Shared protocol crates own DTOs, frame headers, and connect-time address checks. `aleph-a2a-outbound` owns HTTP and SSE. `aleph-a2a-provider` owns the pipe worker and its transport clients.
- `src/a2a/provider` owns the Core-facing installation and process lifecycle. `src/a2a/service/card_registry.rs` owns peer registrations and card revisions. Existing Capability, Tool, and Gateway entry points delegate through those owners.
- Existing release and installer scripts stage the same companion executable for CLI/server and NSH Local. `tests/a2a_provider_e2e.rs` exercises the process boundary.

## 审阅重点 / Review focus

- Configured peers stay discoverable while the provider is dormant, including on cold Gateway startup. Task 3 `gateway_boot_does_not_touch_configured_a2a_peers` observes subprocess and network activity.
- Peer removal or replacement between activation and enqueue rejects the old invocation, and late frames cannot attach to a new provider generation. Tasks 2 and 3 `old_generation_frame_cannot_complete_new_request` and `replaced_peer_is_rejected_at_enqueue`.
- A saturated data queue still permits cancellation. Task 2 `saturated_requests_leave_cancellation_capacity` uses a blocked fixture.
- A crashed provider may have delivered a submitted message. Task 2 `provider_death_marks_submitted_call_unknown_and_never_replays` records exactly one possible send and allows new foreground calls to restart.
- An authenticated inbound run outlives a client stream disconnect, yet Gateway shutdown joins it before Core dependency teardown. Task 4 `shutdown_joins_inbound_a2a_runs` exercises the real bridge ownership.

### Task 1 — Extract client transport and shared wire contracts

**Files:** `Cargo.toml`, `Cargo.lock`, `shared/protocol/src/{lib.rs,a2a_provider.rs}`, new `crates/aleph-a2a-outbound/{Cargo.toml,src/lib.rs}`, new `crates/aleph-a2a-wire/{Cargo.toml,src/lib.rs}`, new `crates/aleph-ssrf-connect/{Cargo.toml,src/lib.rs}` and its transplanted security modules, `src/a2a/{adapter/wire.rs,adapter/client,domain,port/agent_resolver.rs}`, `src/security/ssrf/{mod.rs,fetch.rs}`.

**Produces:** dependency-light `aleph-a2a-wire` containing peer-facing protocol DTOs and codecs shared with inbound, `aleph-ssrf-connect::validate_url_with_pinned` using the existing `SsrfPolicy` and DNS rules, and `aleph_protocol::a2a_provider::{HostFrame, ProviderFrame, Generation, RequestId, OutboundRequest, OutboundEvent}`. Wire operations are `FetchCard`, `HealthCheck`, and `Delegate`. Transport-only `aleph_a2a_outbound::{A2AClient, ClientPool, SseStream}` accepts explicit endpoint, peer identity, selected protocol profile, scoped credentials, and current transport policy. It never depends on `alephcore` or `CardRegistry`.

- [ ] Port and run the existing wire compatibility, SSRF, definitive streaming rejection, and streaming termination tests before changing implementation ownership. Use `cargo test -p alephcore --lib a2a::` and `cargo test -p alephcore --lib security::ssrf` to record the source baseline and preserve the existing fixtures.
- [ ] Move HTTP and SSE execution, keep one shared protocol vocabulary and one address validation path, and make `src/security/ssrf/fetch.rs` use the extracted validator. Preserve the outbound `DeliveryStatus` variants and typed errors across the wire. Credentials must remain redacted in diagnostic formatting and peer data types must have no control-plane authority.
- [ ] Add a register-free transport fixture that exercises each of the three wire profiles through the extracted client. Assert equivalent path selection, responses, scoped credentials, and pinning. Run `cargo test -p aleph-a2a-wire -p aleph-ssrf-connect -p aleph-a2a-outbound`. Keep any transitional Core client dependency local to this step until Task 3 removes it.

### Task 2 — Own the companion lifecycle and cancellation

**Files:** new `crates/aleph-a2a-provider/{Cargo.toml,src/main.rs}` and worker/fixture modules, `shared/protocol/src/a2a_provider.rs`, new `src/a2a/provider/{mod.rs,runtime.rs,install.rs}`, `src/a2a/mod.rs`, `src/gateway/pty/provider_install.rs`, and `tests/a2a_provider_e2e.rs`.

**Consumes:** Task 1 wire types and standalone transport. **Produces:** `A2AProviderRuntime::new(...)`, `async fn ensure_ready(&self) -> Result<Generation, ProviderError>`, `fn try_submit(&self, expected: Generation, request: OutboundRequest) -> Result<PendingRequest, ProviderError>`, `async fn stop(&self) -> Result<(), ProviderError>`, and `async fn close(&self) -> Result<(), ProviderError>`. `PendingRequest` binds events, cancellation, and completion to one `Generation` and `RequestId`. The `gateway.a2a.outbound` status comes from the current lifecycle owner.

- [ ] Add companion fixture tests `concurrent_first_use_spawns_once_and_stop_reaps`, `saturated_requests_leave_cancellation_capacity`, `old_generation_frame_cannot_complete_new_request`, and `provider_death_marks_submitted_call_unknown_and_never_replays`. Assert one handshake under concurrent activation, exact generation match, stop and process exit even for a hung child, fresh generation on restart, and accurate delivery status for queued and submitted calls.
- [ ] Implement the worker and `A2AProviderRuntime`. Reuse the installed-binary resolution and process ownership used by terminal/computer-use where their contracts match. Reuse `aleph_protocol::framing::{encode_header, decode_header, HEADER_BYTES}` with the A2A frame bound. Use process groups on Unix and Job ownership on Windows. Reject version mismatch, unknown frames, duplicate IDs, and overbound messages without exposing frame contents. An abandoned reader cancels its request. Drop of the parent pipe triggers bounded worker shutdown. A failed start or process death clears the generation so a later foreground request can retry.
- [ ] Add the fixture cancellation table. Before outbound send the result is `NotSent`. Once a send may have occurred, acquire the remote task ID within `1 s` and attempt cancellation when available. Cover confirmed remote terminal result, withheld task ID, cancellation failure, and timed-out or severed replies returning `Unknown`. Exercise poll and stream paths using the real remote transport. Preserve natural completion if it wins the cancellation race.
- [ ] Run `cargo test -p aleph-a2a-provider` and `cargo test -p alephcore --test a2a_provider_e2e`. Commit the independently usable companion/runtime slice.

### Task 3 — Wire production outbound calls and remove eager work

**Files:** `src/a2a/{capability.rs,sub_agent.rs,service/card_registry.rs,service/card_refresh.rs,service/mod.rs}`, `src/builtin_tools/a2a_tools.rs`, `src/executor/builtin_registry/{builder/constructor/agent_acp_tools.rs,registry/tool_registry_impl.rs}`, `src/tools/scoped/mod.rs` if needed for token propagation, `src/bin/aleph-server/commands/start/{mod.rs,builder/startup_resources.rs}`, `src/gateway/{handlers/capabilities.rs,handlers/mod.rs,method_census.rs,server/mod.rs}`, `Cargo.toml`, and A2A production fixture tests.

**Consumes:** Task 2 runtime and `CardRegistry` revision and registration tokens. **Produces:** `invoke_remote_agent_with_cancel(..., cancel: CancellationToken)`, production `a2a.outbound.status` and operator-authorized `a2a.outbound.stop` RPCs, and a generation-scoped health loop. Compatibility callers retain the existing `invoke_remote_agent(...)` signature with an abandon guard behind it.

- [ ] Add `gateway_boot_does_not_touch_configured_a2a_peers` and `replaced_peer_is_rejected_at_enqueue`. Start Gateway with a configured peer and count probe and worker activity. Assert zero at boot, same for inventory, one provider under simultaneous admitted uses, and zero send on replaced peer before enqueue. Assert that a late card fetch cannot overwrite a replacement. Assert unauthenticated or non-operator management misses the stop handler and explicit stop prevents health from restarting the worker.
- [ ] Keep configured placeholders and current Capability descriptors present while stopped. Route explicit add/refresh and first-use interface discovery through `FetchCard`. Apply cards only to the initiating registration. Reuse `CardRegistry::start_dispatch` as the locked check plus `try_submit`, with no async wait in the registry lock. Capture the active provider generation and carry it across submission and receipt. Make `a2a_delegate` use the real scoped run token when available, then forward it over IPC. Keep streamed notifications and RawMemory writes in Core. Treat cancellation acknowledgement and final task outcome separately until a terminal reply is confirmed.
- [ ] Register status and stop through the existing authenticated Gateway RPC registration. Classify `a2a.outbound.stop` as `Class::Admin` in the method census and use the existing operator permission check. Tie health checks to the active generation and positive intervals. Health must use only `try_submit` against the existing generation and exit on retirement. Remove startup card refresh, idle health workers, Core's direct outbound client branch, and the Core direct dependency on `aleph-a2a-outbound`. Update in-workspace Rust callers to the standalone client path.
- [ ] Run `cargo test -p alephcore --lib a2a::`, `cargo test -p alephcore --test a2a_provider_e2e`, and the Gateway startup fixture. Use `cargo tree -p alephcore --prefix none` to check that `aleph-a2a-outbound` is absent from the Core dependency tree once standalone test-only uses are excluded. Commit the production wiring and cleanup slice.

### Task 4 — Drain inbound runs and ship the paired executable

**Files:** `src/a2a/adapter/server/{bridge.rs,request_processor.rs}`, `src/bin/aleph-server/commands/start/{mod.rs,builder/startup_resources.rs}`, `scripts/{install.sh,nsh_package.sh,tests/test_nsh_package.py}`, `.github/workflows/aleph-app-release.yml`, `justfile`, `docs/reference/{FEATURE_LOCATOR.md,A2A.md,RELEASE.md,DESKTOP_SHELL.md}`.

**Consumes:** Task 2 terminal close, Task 3 server mount, and the existing inbound `AgentLoopBridge`. **Produces:** `AgentLoopBridge::close_and_await(&self)` and the versioned `aleph-providers/a2a/<version>/aleph-a2a-provider[.exe]` layout on server installations and NSH Local bundles.

- [ ] Add `shutdown_joins_inbound_a2a_runs` using a real bridge run, plus a fixture that performs authenticated submission, polling, stream reattachment, and credential-scoped cancellation. A stream disconnect leaves the task alive. StartupResources durably closes new admission, cancels/joins owned bridge runs, then releases their dependencies. Reuse `TaskTracker` where it fits and preserve task authority in the existing TaskStore.
- [ ] Add the companion to the CLI/server build and download paths, the NSH bundle and signing inputs, release assets and integrity checks, and local build commands. Mirror the trusted existing placement of terminal/computer-use artifacts and include `.exe` on Windows. Extend package tests to check that companion bytes reach the actual installed layout at the right version.
- [ ] Check `cargo test -p alephcore --lib a2a::`, the provider and Gateway fixtures, package tests, the supported local release build/package command, and cross-platform workflow paths. Update bilingual A2A, release, and desktop references, plus Feature Locator §§3.19 and 4.15 where appropriate. Include direct Rust import migration and platform verification results. Run final independent review and commit the verified slice.
