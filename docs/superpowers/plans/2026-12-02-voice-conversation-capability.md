# 语音对话 Capability Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将现有语音入口接到可按需启动、停用、替换和回收的独立 provider。 Route existing voice entry points through an independently managed, lazy speech provider.

**Architecture:** `ZahirFacade` publishes the resource. Core owns admission, Chat, media I/O policy and the provider generation. A separately packaged speech worker executes ASR, TTS and voice discovery through bounded private stdio IPC. 接线先用现有实现验证统一准入，再将执行移入 worker，在同一切换提交中清除生产旁路。

**Tech Stack:** Rust, Tokio, serde, the existing provider manifest and process guard, shared TSX Panel, Leptos compatibility client.

**Spec:** [2026-12-02-voice-conversation-capability-design.md](../specs/2026-12-02-voice-conversation-capability-design.md), approved at `6e00b8b8f`.

## 全局约束 / Global constraints

- Work in `refactor/voice-capability`. Preserve the current JSON-RPC and live event contracts, including scoped stream `ack`/`finish`, the admitted desktop offline fallback and exact `chat.abort { run_id, run_only: true }`.
- `[voice].enabled` defaults to `true`. `[voice.local].enabled` continues to select BYO. One disable boundary covers speech generation, attachment transcription, provider discovery by voice query, channel ASR/TTS and Panel voice. Text Chat and the separately configured telephone channel retain their existing paths.
- Boot, capability inspection and text Chat keep the worker cold. Start it only for an authorized worker operation. The default idle budget is 120 seconds. Keep `ProviderHandle` and `OwnershipTree` as the lifecycle and lease authorities.
- Reuse existing trust roots, manifest validation, same-user media policy, connection limits and platform job ownership. A stop completion requires cleanup and reap evidence. Key and ordinary config changes affect newly admitted work. Keep audio live and keep secrets out of logs and public state.
- UI displays service state derived by Core and uses the existing authenticated event transports. Provider execution is isolated in the shipped release dependency graph. Record the verification scope for macOS, Windows and Linux individually.

## 回归重点 / Review focus

| Input or race | Expected behavior | Task |
|---|---|---|
| Disabled voice with previously saved tool selection or cached Panel metadata | Actual invocation is rejected and there is no worker PID | 1, 4 |
| Concurrent first calls, disable during startup, and restart racing a pending stop | One active generation. The retiring generation cannot publish or complete work after revocation | 2 |
| Stalled frame write or a disconnected client during streaming or capture | Control remains reachable. Bounded drain ends in cleanup or a reported fault | 2, 3, 4 |
| Active stream during key rotation, same deployment behind an HTTP proxy | Old operation finishes with its snapshot, next operation uses new settings, and the configured proxy is honored | 3 |
| Audio URL, data URI or local path passed to a named multimodal speech provider | Core preserves existing input authority, bounds media, and sends speech work to the worker | 3 |

### Task 1. Connect existing entry points to one admission and status source / 接通统一准入和状态

**Files:** `src/config/types/voice_local.rs`, `src/config/live_apply.rs`, `src/gateway/voice/provider/mod.rs` (new), `src/gateway/handlers/{mod,panel_capabilities,voice,voice_turn}.rs`, `src/gateway/{method_admin,method_visibility}.rs`, `src/bin/aleph-server/commands/start/{mod.rs,builder/handlers/settings.rs,builder/subsystems.rs}`, `src/executor/builtin_registry/builder/optional_tools.rs`, `src/tools/probes/generation.rs`, `src/gateway/inbound_router/{mod,executor}.rs`.

**Interfaces:** Introduce `VoiceProviderSupervisor::status(&self) -> VoiceProviderStatus`, `VoiceProviderSupervisor::admit(&self) -> Result<VoiceWork, VoiceProviderError>` and `VoiceWork::cancellation(&self) -> &CancellationToken`. `VoiceWork` pins the admitted voice lifetime, including work that uses only the device bridge or formatter. Keep the existing handler signatures at the transport boundary. The trait and publication use the existing `ZahirFacade` special resource path.

- [ ] Add `voice_disabled_rejects_existing_surfaces` and `describe_voice_cold_without_initializing_backend` using production registry entry points and a counted fake executor. Assert auth still runs, cached operations are refused after disable, discovery does not execute a callback, and normal text Chat and attachment handling remain available.
- [ ] Run `cargo test -p alephcore voice_disabled_rejects_existing_surfaces --lib` and the cold discovery test. Observe the missing behavior.
- [ ] Add the defaulted enable field and an authenticated, redacted `voice.status`. Mount `voice:conversation` against the existing provider handle and ownership path. Use the same supervisor fact for Panel projection, generation tool probes, and definitive admission after authorization at each caller. Keep the existing backend behavior under that admission while wiring.
- [ ] Register the voice live-apply target. Stop admitting new calls when it disables, cancel admitted work, and wait for the later process lifecycle implementation through the same supervisor interface. Keep unauthenticated and guest access governed by the existing method tables. Test rejection from the real router and from a stale registration.
- [ ] Run the focused tests, `cargo check -p alephcore --bin aleph-server`, and `git diff --check`. Commit the connected status and admission change.

### Task 2. Own the process and its lifecycle / 托管进程和代际边界

**Files:** `crates/aleph-voice-provider-ipc/{Cargo.toml,src/lib.rs}` (new), `crates/aleph-voice-provider/{Cargo.toml,src/main.rs}` (new), `Cargo.toml`, `Cargo.lock`, `src/gateway/pty/provider_install.rs`, `src/gateway/voice/provider/{mod,process}.rs`, `src/bin/aleph-server/commands/start/builder/startup_resources.rs`.

**Interfaces:** The IPC crate exports `PROTOCOL_VERSION: u16`, `Command`, `Reply`, and bounded framed codec functions. Each operation has a generation and request ID. Control covers nonce-checked `Hello`, `Cancel` and `Shutdown`, plus admitted operation results. Add async `VoiceProviderSupervisor::restart(&self) -> Result<(), VoiceProviderError>` and `VoiceProviderSupervisor::shutdown(&self) -> Result<(), VoiceProviderError>`. Private async `ensure_worker(&self, work: &VoiceWork) -> Result<Arc<VoiceWorker>, VoiceProviderError>` is the single-flight entry.

- [ ] Add process fixture tests `one_worker_for_concurrent_demand`, `disable_reaps_starting_worker`, `revoked_generation_rejects_late_reply`, `idle_reaps_worker_after_last_lease`, and `stalled_ipc_ends_with_bounded_receipt`. Assert actual PID exit and stale result rejection. Test version/nonce mismatch and an oversized or truncated frame in the protocol crate.
- [ ] Run `cargo test -p aleph-voice-provider-ipc` and `cargo test -p alephcore gateway::voice::provider --lib`. Expect failure until the fixture and implementation are connected.
- [ ] Reuse the existing provider resolver and manifest format. Resolve and verify at boot or candidate reconcile while leaving the process cold. Spawn from the verified artifact with cleaned environment and existing process platform guard. Implement bounded IPC lanes, ready lease validation, crash detection, idle unload and observable, generation-owned stop. Gate `voice.restart` through the existing admin and off-loop dispatch paths. Hold activation authority across concurrent start/replace and hold the outgoing generation until its cleanup receipt. Shut down voice before the projection host.
- [ ] Run the process tests and the server binary check. Verify child pid/timestamp from the parent tool and a fixture exit signal. Commit the lifecycle and protocol implementation.

### Task 3. Switch ASR, TTS and voices to the worker / 将后端执行切换到独立进程

**Files:** `crates/aleph-voice-provider/src/{main,backend}.rs`, `crates/aleph-voice-provider-ipc/src/lib.rs`, `src/gateway/voice/{provider/,streaming/,inbound/,outbound.rs,local_provider.rs}`, `src/gateway/handlers/{voice,voice_turn}.rs`, `src/bin/aleph-server/commands/start/builder/agent_init/generation_init.rs`, `src/generation/{providers/,registry.rs}`, `src/gateway/inbound_router/mod.rs`, `src/gateway/interfaces/discord/mod.rs`, `src/bin/aleph-server/commands/start/builder/subsystems.rs`.

**Interfaces:** Add operation values `Transcribe`, `Synthesize`, `ListVoices`, `StreamOpen`, `StreamAudio`, `StreamFinish`. A redacted `BackendConfig` is derived from the live config/vault snapshot at admission and bound to the operation. Async `VoiceProviderSupervisor::execute(&self, work: &VoiceWork, operation: Operation) -> Result<OperationResult, VoiceProviderError>` handles batch operations. Have the stream proxy implement existing `StreamingTranscriber::open(&self, cfg: StreamConfig) -> anyhow::Result<StreamHandles>`. Keep `GenerationProvider` as the compatibility interface, with a voice adapter for named `Speech` and `Transcription` operations and delegation for other generation types.

- [ ] Adapt the provider fixtures to prove the backend calls originate in the helper. Add `voice_config_rotation_keeps_admitted_stream`, `voice_backend_uses_configured_proxy`, `speech_proxy_keeps_core_media_authority`, and `worker_stream_finish_preserves_final_receipt`. Cover cloud and BYO batch formats, Deepgram/WhisperLive streaming dialects, output/error shapes, voice discovery, bounded PCM and oversized input denial.
- [ ] Run the tests against the connected old implementation. Capture the missing worker observations.
- [ ] Move speech backend execution and vendor streaming adapters into the helper crate. Reuse the current vendor behavior while moving its inputs to the shared wire contract. Transfer caller-controlled media through Core with existing path and URL policy. Keep configured backend URL and proxy policy explicit. Bind streams and replies to the active lease and preserve operation snapshots through finish. Connect legacy and v1 RPCs, channel routing, attachment transcription and generation selection. Remove duplicate channel boot config/registry snapshots, redundant Discord STT injection and the displaced production backend paths in the switch commit.
- [ ] Run `cargo test -p aleph-voice-provider`, the core provider and voice tests, and a `cargo tree -p alephcore --edges normal` check that the implementation crate is absent and the IPC crate is present. Verify Image, Video and Audio retain their dispatch paths. Commit the worker execution switch.

### Task 4. Deliver service state and cleanup to both clients / 客户端状态与清理到达

**Files:** `src/gateway/handlers/{mod,panel_capabilities,voice_turn}.rs`, `src/gateway/handlers/voice_turn/capture.rs`, `src/gateway/server/connection/{dispatch,local_ipc,web_v1}.rs` and existing test modules, `shared/protocol/src/panel_voice.rs`, `interfaces/panel/shell/Shell.tsx`, `interfaces/panel/modules/Voice.tsx` and `interfaces/panel/modules/Voice.test.tsx`, `interfaces/webchat/src/platform/wide/views/{voice,chat}/`, `qa/nsh_voice/`.

**Interfaces:** Reuse `panel.capabilities.snapshot` and its live invalidation contract for voice availability. A retiring generation's media cleanup is delivered to its existing connection and turn owner. Use `VoiceWork::cancellation` inside native media and stream scopes. All existing Chat send/abort and voice turn method names stay compatible.

- [ ] Add a real ingress test `voice_disable_releases_owned_media_during_active_turn`, a TSX stale-playback test and a Leptos reconnect/status test. Assert old generation releases the owned device/stream and ends exactly one pending operation. Assert unrelated Chat and new connections are unaffected.
- [ ] Run both client fixtures and relevant Rust ingress tests to identify current projection and cleanup gaps.
- [ ] Drive availability refresh from the canonical source. Route disable/restart through active-generation cancellation and owned native media cleanup. Preserve Leptos streaming and WAV fallback, TSX whole-turn and exact Chat abort, and current Chat playback/voice settings. Exercise desktop IPC and paired Web independently.
- [ ] Run `node --test qa/nsh_voice/*.test.cjs`, `python3 -B -m unittest discover -s qa/nsh_voice -p 'test_*.py' -v`, and the native ingress tests. Validate the supported Panel clients with the existing `qa/nsh_voice` production harness. Commit the lifecycle delivery and client changes.

### Task 5. Package and record observed behavior / 打包与证据

**Files:** `justfile`, `scripts/build_release_binaries.sh`, `scripts/nsh_package.sh`, `.github/workflows/aleph-app-release.yml`, the existing server release artifact staging files, `docs/reference/{FEATURE_LOCATOR,SUBSYSTEM_ROUTING,DESKTOP_SHELL,RELEASE}.md` and active voice config references.

**Interfaces:** The release artifact uses the existing provider directory, version digest manifest and platform suffix. Installed Core resolves voice through the same artifact trust root used by other bundled providers.

- [ ] Add voice to the existing release invariant checks. Test missing and tampered artifacts with the real resolver. Run `cargo metadata --locked`, release script syntax checks and workflow validation.
- [ ] Build a package with the existing targets. Inspect the actual artifact and start its installed Core against the controlled speech fixture. Observe no worker after boot/status/text, one worker for concurrent speech, and process exit after idle/disable/shutdown. Record local and external test results separately, with the command and observed resource measurement for each.
- [ ] Update current reference pages from observed wiring. Preserve historical milestones as such. Verify all changed source and documentation, confirm the working branch and commit the package, references and evidence.
