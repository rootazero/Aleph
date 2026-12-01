# Voice Turn Completion Implementation Plan / 语音回合收尾实施计划

> **For agentic workers:** Use `superpowers:subagent-driven-development` for independent work and `superpowers:executing-plans` for coupled changes. Track the verification steps below. / 独立交付可分派，耦合变更由主会话集成。

**Goal / 目标** — In production immersive voice, complete recognition for one bounded capture, or submit one batch transcription of that capture. Release a lost device and arm barge-in on playback. / 生产语音每回合使用同段采集的可信终态或单次批式结果，接通设备失效和实际播放事件。

**Architecture / 架构** — Share sample-bound arithmetic in `shared-ui-logic`, extend the existing typed Panel protocol, and keep transport, finishing, authorization, and resource ownership in Gateway. Reuse the browser tap, `VoiceTurn`, TTS player, Chat receipt, and cancellation wiring. / 共享采样算术，Core 持有终态、权限与资源，浏览器复用现有设备和回合适配。

**Tech stack / 技术栈** — Rust, Tokio, Serde, Web Audio, Leptos/WASM, Chromium fixtures.

**Spec / 设计** — [Voice turn completion](../specs/2026-11-30-voice-turn-completion-design.md).

## Global constraints / 全局约束

- Work on `refactor/voice-conversation`. Keep Core platform-neutral and preserve the existing media Capability and provider selection. / 在隔离分支工作，保持平台 I/O 边界并复用已有 Capability。
- Immersive capture is capped at 30 seconds including pre-roll. Preserve the independent 20-second whole-turn contract and idle policy. / 沉浸式为含预卷的 30 秒，保留整轮 20 秒及独立空闲规则。
- Keep the 250 ms ACK grace and 750 ms Gateway finish budget. ACK proves admission. Eligibility initially requires explicit Deepgram Nova on official TLS `api.deepgram.com`. / 保持两个独立预算，按选定的 provider 和解析出的 endpoint 判定正向证明资格。
- Preserve one Chat submission, no retry on ambiguous send, user-scoped captions, and exact originating-epoch run cancellation. / 保留单次 Chat 及原连接取消约束。

## Review focus / 审阅重点

- A callback spans the exact 30-second sample boundary at 44.1 or 48 kHz. Both consumers take the same prefix and seal exactly once. / 跨上限的回调取同一前缀。
- A stopped or replaced mic or playback generation delivers a delayed event. Only current resources advance state. / 过期设备与播放器事件不能推进状态。
- A frame races with `finish`, including a full audio queue. An accepted frame precedes completion and a rejected frame forces fallback. / 并发 ACK 只覆盖已排在收尾前的音频。
- A same-user peer or reconnect tries an old stream ID, and owner disconnect races with provider metadata. / 同用户跨连接及取消竞态与未知流一致。
- A provider sends final-looking text and a socket EOF without completion proof, or sends a late completion after fallback. Chat receives one confirmed result. / 伪终态与迟到回执均不能改变提交。

## 1. Reconnect capture and media lifecycle / 接通采集与媒体生命周期

**Files** `shared/ui_logic/src/voice.rs`, `interfaces/webchat/src/platform/wide/views/voice/{audio,session,machine,mod}.rs`, `interfaces/webchat/locales/{en,zh}.json`.

**Interfaces** Share `bounded_capture_len(current_samples: usize, incoming_samples: usize, max_samples: usize) -> usize` in `shared_ui_logic::voice`, reusing the existing pre-roll duration. Keep `MicSession`, device tap callbacks and `CapturedUtterance` as adapters. `VoiceEvent::PlaybackStarted` comes from a started Web Audio source on a running context or the media element's `playing` event.

- [ ] Pin failing tests for 44,100 and 48,000 Hz with pre-roll, crossing the limit mid-callback, tail flush and boundary idempotence. Assert streamed PCM never includes samples the retained interval rejected. Pin short blip and consecutive distinct utterances to distinct stream ownership. / 锁定采样、短噪声和后续回合边界。
- [ ] Route both output consumers through the same accepted device PCM. Use the current turn stop and seal paths at the limit, and present a localized limit notice. / 共用前缀，接现有封口并显示限长。
- [ ] Observe the exact track handles for `ended`, check `readyState` during listener installation, deliver failure only to the active session, and remove handlers on close. Reuse shutdown and leave re-entry to the user. / 精确订阅和清理设备，沿用退场路径。
- [ ] Move the first-playback signal out of synthesis completion. Fence callbacks by generation, drain on element error, and keep captions on synthesis or playback failure. / 实际播放驱动状态。
- [ ] Run `cargo test -p shared-ui-logic --lib voice` and `cargo test -p aleph-panel --lib 'views::voice'`, including cap, noise and playback regressions. Commit independently. / 验证采集与媒体切片。

## 2. Gateway finish and provider proof / Gateway 收尾与提供方证明

**Files** `shared/protocol/src/panel_voice.rs`, `src/gateway/voice/streaming/{mod,relay,deepgram,whisperlive}.rs`, `src/gateway/handlers/voice.rs`, `src/bin/aleph-server/commands/start/builder/handlers/settings.rs`, and the Gateway connection cleanup plumbing reaching the same registry.

**Interfaces** `voice.stream.finish { stream_id }` returns admission promptly. Typed `VoiceStreamFinishParams`, `VoiceStreamFinishResult`, and `VoiceStreamCompletion` in `aleph_protocol::panel_voice` are the consumer contract. Completion is optional on `voice.transcribe.delta` and covers `Confirmed { text }`, `Unsupported`, `Empty` or `Failed`. Preserve the existing delta fields. Audio, finish and stop authorize by trusted user and connection. Use one mutation boundary for enqueue, close intake, stop and final commit.

- [ ] Pin handler and relay tests for owner/foreign/unknown lookup parity, same-user foreign connection, reconnect cleanup, full queue, duplicate finish, and stop before versus after commit. Assert only accepted PCM reaches the adapter ahead of a single finish. / 测试所有者、队列与线性化顺序。
- [ ] Route adapter inputs through the existing bounded PCM queue with a finish barrier under the registry gate. Stop and genuine disconnect signal cancellation, including work still opening or awaiting a provider result. Remove the split owner lookup and sender acquisition, and publish terminal through the existing scoped topic. / 合并授权与接纳，复用注册表及主题。
- [ ] Add an adapter fixture that sends committed results before and after `CloseStream`, then terminal `Metadata`. Assert complete text. Assert EOF, wrong endpoint, unsupported provider, empty result and stalled finish cannot produce confirmed text. / 验证正向证明和降级输入。
- [ ] Implement official Nova eligibility using the configured provider/model and parsed TLS endpoint. Read through the bounded close sequence, preserve ordered committed text, and finish without consuming provisional words. / 按实际配置判定并读取正式终态。
- [ ] Run `cargo test -p aleph-protocol`, `cargo test -p alephcore --lib gateway::voice::streaming`, `cargo test -p alephcore --lib gateway::handlers::voice` and a targeted connection cleanup test. Run `cargo check --bin aleph-server`. Commit Gateway slice. / 验证 Gateway 切片。

## 3. Wire confirmed recognition and release evidence / 接入确认结果与发布验证

**Files** `interfaces/webchat/src/platform/wide/views/voice/{session,turn}.rs`, `qa/nsh_voice/{web.cjs,README.md}`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`, and focused fixture support under `qa/nsh_voice/` as required.

**Interfaces** Reuse `VoiceTurn`, `TurnToken`, and the shared `VoiceStreamCompletion` from Task 2. Keep captions distinct from a terminal receipt. Resolve the existing recognition path once using the exact turn, stream and connection epoch, before invoking the existing Chat path.

- [ ] Pin fallback tests for partial ACK, missing/unsupported/empty outcome, timeout, an early same-turn terminal, and a late old-turn event. Assert one batch maximum and one Chat send, including a stream with provisional text but no proof. / 测试单次回退及终态乱序。
- [ ] Wire the finish call after the ACK gate, hold and consume the scoped terminal receipt, and fall back once to retained WAV. Remove the old preview-to-submit path and preserve exact cancellation and circuit-breaker accounting. / 接线并删除预览直接提交逻辑。
- [ ] Run targeted shared/Core/Panel tests, then build the two actual release-entry artifacts using `just wasm` and `cargo build --bin aleph-server`. Run Chromium fixture with permissions, mid-turn ended and re-entry, cap+fallback, no-playback captions, proven finish, grace-timeout fallback, close, barge and exact-cancellation cases. Run the existing opt-in TSX fixture when its artifact is available. / 验证实际发布入口。
- [ ] Use authorized real Nova credentials if available for late words, silence and finish-latency smoke checks. Record fixture, live provider and physical media evidence separately. / 分别记录夹具、官方端点与物理设备证据。
- [ ] Reconcile the reference map, desktop reference and fixture guide. Run `git diff --check`, review the isolated branch for stale paths, accepted effects and tests, and commit. / 校对文档、审查缺陷并提交。
