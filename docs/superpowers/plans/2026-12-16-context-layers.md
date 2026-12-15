# Rebuildable Session Context Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Preserve permitted original history, project a replaceable live context and continue the same run after compression. 保全原文、可替换视图、同一运行内续跑。

**Architecture:** Rust Core owns the event log, source objects, grants and conditional fold commits. Fabric provides interchangeable processing. Dreaming consumes independently authorized evidence. Core 管理历史与提交，Fabric 提供算法，做梦独立取材。

**Tech Stack:** Rust, Tokio, SQLite, WASM Context Fabric, NSH Panel, Desktop IPC, Gateway Web v1, Python QA.

**Spec:** [Approved design / 已批准设计](../specs/2026-12-16-context-layers-design.md) · `1ddf7e33b4` · baseline `02cd0daac0`.

## Global Constraints

- Work only in `.worktrees/context-layers` on `feat/context-layers`. No main edits, destructive migration or push. 仅在隔离分支实施，保留旧数据。
- Raw retains authorized originals under deletion, redaction and branch rules. No new grants or hidden reasoning. 原文留存不扩大记忆授权。
- Architecture B, overflow A. Off means zero L1 calls. Use whole interactions, no implicit summary, no fixed 68% trigger. 关闭后只用原文滑窗。
- Preserve `session_compact`, `session_decompress`, `ctx_search`, `/compact`, `/compress`, `session.compact`. Keep authorization in Core. Preserve unknown outcomes without automatic retries. 保留旧入口和未知结果语义。
- Test offline IPC first, then concurrent paired Web and IPC, then IPC after Gateway shutdown. 双通道共享同一 Core。
- Keep existing model settings and retry ceilings. DeepSeek Flash only if selected. English code comments, bilingual docs. 单作业限内存，禁止并行 Cargo。

## Review Focus

1. A branch edit reuses an old span. Never revive erased content even with a cached summary. 编辑后禁止复活旧内容。T2, T4.
2. An oversized Unicode tool result is followed by a correction. Preserve the correction and page exact UTF-8. 超大输出不得挤掉修正。T1, T3.
3. The plugin loses its grant while summarizing. Reject its late answer. 撤权即时生效。T4, T5.
4. A tool batch contains compression between two effects and crashes after the fold. Resume without reissuing effects. 批次中途崩溃可恢复。T7.
5. A reconnect repeats progress after completion or switches sessions. No stale spinner or disclosed content. 重连不串会话。T9, T10.

---

## File map and execution conventions / 文件职责与执行约定

T1–2 own source storage and authorized replay, T3–5 projection, policy and atomic commits, T6–7 tool and inference integration, T8 memory provenance, T9–10 progress and acceptance. These share one session revision and one test protocol. 每项文件清单限定默认提交范围，新模块在相邻 `mod.rs` 注册。文中的新类型随首次定义它的模块创建，沿用已有同义类型。

Run from the worktree root. Use a private temporary home per fixture, redirect both `HOME` and `ALEPH_HOME` inside test processes and isolate shared skill state. Preserve toolchain paths. Use the same build profile and dependency revisions for both measurements. Check `git submodule status` and materialize pinned `plugins` and `skills` locally if required by builds, without changing gitlinks. 先检查子模块和内存。以下函数只在执行期定义，所有 Rust 测试名都须命中至少一例，零命中不算通过。

```bash
limited_cargo() {
  systemd-run --user --scope -q -p MemoryHigh=8G -p MemoryMax=11G -p MemorySwapMax=1G \
    flock "$(git rev-parse --absolute-git-dir)/context-build.lock" env CARGO_BUILD_JOBS=1 cargo "$@"
}
core_test() { limited_cargo test -p alephcore --lib "$1" -- --test-threads=1; }
```

If the host lacks a user scope use equivalent cgroup limits. Capture evidence in ignored `graphify-out/verification/`. For each commit check `git diff --cached --check` after staging just the task files. Commit commands use the stated subject with `git commit -m` and explicit paths. 每个红灯应是指定断言失败或新增接口缺失，环境失败单独处理。测试中的小写场景变量由该项测试夹具生成，断言是验收条件。

### Task 1: Preserve actual tool sources / 保存工具原文并建立基线

**Files:** Modify `src/tools/result_store.rs`, `src/tools/result_processing.rs`, `src/tools/scoped/dispatch.rs`, `src/harness/agent/act.rs`, `src/session/events.rs`. Test in `src/tools/result_store.rs`. Create `qa/context_layers_dual.py` using `qa/auto_mode_dual.py` and `qa/auto_mode_gateway.py` fixtures.

**Interfaces:** Consume `ToolResultStore::for_session` and `read_call_blob`. Produce `RawRef { call_id: String, tool: String, digest: String, bytes: u64 }`, `ToolResultStore::archive_raw(&self, call_id: &str, tool: &str, body: &str) -> std::io::Result<RawRef>` and `read_raw(&self, source: &RawRef) -> std::io::Result<String>` in `result_store.rs`. QA CLI `python qa/context_layers_dual.py SERVER OUTPUT --baseline`.

- [ ] Create the T1 CLI by reusing `desktop_core`, `fixture_env`, the paired client and scripted provider from the existing QA fixtures. Freeze synthetic inputs and hash their serialized bytes. In T10 reject comparisons if hashes, model settings or build profiles differ. 固定同一组输入，基线仅记录旧行为。
- [ ] Before production edits, build with `limited_cargo build -p alephcore --bin aleph-server`. Run the baseline CLI against `target/debug/aleph-server` and `graphify-out/verification/before`. Capture provider payloads for fixed short, long, Unicode tool and steering cases, monotonic timings, request bytes, token source, cache counters and peak RSS. Save commands, pinned model, fixture hash and results. 基线不可用时先排查环境。
- [ ] Add `raw_archive_roundtrip` with `assert_eq!(read_back, original); assert!(foreign_read.is_err()); assert!(tampered_read.is_err()); assert_eq!(effect_calls, 1);` Include same call ID in different sessions, invalid path components, interrupted write, index eviction and redaction.
- [ ] Run `core_test raw_archive_roundtrip` expecting missing archive API. 验证缺口。
- [ ] Capture permitted serialized results before admission, reuse durable session blobs with atomic writes and digest validation. Preserve original authorized call arguments and attachment references, bind `RawRef` to the durable result via an optional backwards-compatible field or associated source event. Audit non-scoped result paths at `act.rs` settlement. Keep journal receipts on write error and report an explicit gap. Never expose filesystem paths as authority. 裁剪之前保存，缺失显式报告。
- [ ] Run `core_test raw_archive_roundtrip` and `core_test result_store` expecting pass.
- [ ] Commit `context: preserve scoped tool sources before admission`.

### Task 2: Authoritative replay / 构建授权原文视图

**Files:** Create `src/session/raw_view.rs` with tests. Modify `src/session/mod.rs`, `src/session/store.rs`, `src/session/service.rs`, `src/session/in_process.rs`, `src/session/actor.rs`, `src/session/projection.rs`.

**Interfaces:** Consume T1 `RawRef` and `read_raw`, existing `SessionId`, `SessionEventRecord`, `SessionError`, `with_fold_recovery`. Produce `RawRevision { head: u64, generation: u64, branch: String }`, `RawSnapshot { revision: RawRevision, events: Vec<SessionEventRecord>, gaps: Vec<(u64,u64)> }` and `SessionService::raw_snapshot(&self, id: &SessionId) -> Result<RawSnapshot, SessionError>` asynchronously behind existing caller authorization. Keep references lazy until body access. 原文按需读取。

- [ ] Add `raw_view_legacy_and_edit` asserting `assert_eq!(seqs, vec![1,2,5]); assert!(!text.contains(erased)); assert_eq!(missing.gaps, vec![(2,2)]);` Use a verified old fold over 1–2, edited or deleted 3–4 and live 5. Include ownerless events, reused sequence, absent blob, rollback, actor restart and foreign caller denial.
- [ ] Run `core_test raw_view_legacy_and_edit` expecting missing snapshot.
- [ ] Reconstruct only live originals and verified compression retirements in one consistent branch read. Reuse existing recovery witnesses and event decoding. Exclude summaries and telemetry, preserve replay metadata and call IDs. Invalidate affected derived rows, indexes and bodies on genuine deletion under existing retention rules. Do not widen `get_events` or run replay. 不全量解除退休。
- [ ] Run `core_test raw_view_legacy_and_edit` and `core_test fold_recovery` expecting pass.
- [ ] Commit `session: expose verified canonical history without reviving edits`.

### Task 3: Selective projection and raw window / 选择性折叠与原文滑窗

**Files:** Create `src/context/compact/view.rs` with tests. Modify `src/context/compact/mod.rs`, `src/context/compact/folds.rs`, `src/context/compact/event_snap.rs`, `src/harness/agent/prompt.rs`.

**Interfaces:** Consume T2 snapshot and existing `FoldRecord`. Produce `ViewFold` wrapping original span, ID, producer version, source digest, child IDs and summary. Define `ViewBudget` with available input after overhead, pinned sequence set and provider cost function. `project(raw: &RawSnapshot, folds: &[ViewFold], budget: &ViewBudget) -> Result<ProjectedView, ViewError>` returns ordered prompt rows, omitted spans, usage and eligible ranges. Empty folds select raw. `ViewError::RequiredOverCapacity` carries required and available tokens. 空折叠即原文。

- [ ] Add `view_projection_boundaries` with `assert_eq!(visible_ids, [1,2,5,6]); assert_eq!(omitted, [(3,4)]); assert!(crossing.is_err()); assert_eq!(expanded, original);` Pin goal 1 and correction 2, oversized closed pair 3–4 and latest pair 5–6. Test nested folds, cycles, mixed owners, duplicate IDs, unpaired results, active attachments, current approvals, exact fit and mandatory overflow. Verify UTF-8 pages concatenate byte-for-byte.
- [ ] Run `core_test view_projection_boundaries` expecting missing projector.
- [ ] Project validated complete intervals once in source order. Group assistant calls and matching results before selecting the newest contiguous groups with required pins. Replace overflowed recoverable groups with authorized paging references, budget their cost, and surface mandatory overflow. Keep summaries at historical privilege. Reuse boundary guards for prefix operations while permitting earlier completed groups inside an open run. 保护当前运行，不拆工具组。
- [ ] Run `core_test view_projection_boundaries` and `core_test event_snap` expecting pass.
- [ ] Commit `context: project verified folds and whole raw exchanges`.

### Task 4: Effective policy / 统一能力开关与插件降级

**Files:** Modify `src/context/fabric.rs`, `src/context/fabric/runtime.rs`, `src/context/fabric/tool_admission.rs`, `src/extension/capability.rs`, `src/extension/context_adapter.rs`, `src/builtin_tools/context_plugin.rs`, `src/tools/scoped/dispatch.rs`. Test `src/context/fabric/runtime_task3_tests.rs`.

**Interfaces:** Consume `AuthenticatedCaller` and existing descriptor grants. Produce `ContextMode::{Off,BuiltinAllowed,PluginOnly}`, `PolicySnapshot` carrying mode, owner, grant revision and session policy revision, `ContextFabric::policy_for(&self, caller: &AuthenticatedCaller) -> Result<PolicySnapshot, ContextFabricError>` asynchronously. Persist per-session selection through existing Core session settings/events with default `BuiltinAllowed`. Expose via existing confirmed `context_plugin` actions and Capability discovery. 用户可关闭全层或仅内置实现。

- [ ] Add `view_policy_matrix` checking `assert_eq!(off_calls, (0,0)); assert_eq!(replacement_calls, (1,0)); assert_eq!(no_provider_view, raw); assert!(!late_result_applied);` Count external and native calls across admission, preflight and compact. Include failed native summary, no grant, timeout, cancellation, revoke, uninstall, remount with same name, session switch and restart.
- [ ] Run `core_test view_policy_matrix` expecting missing policy.
- [ ] Resolve authorized Replace then optional native, retain Compose and Interceptor order. Off bypasses even cached folds and native result reduction, preserving independent safety controls. Distinguish raw fallback from deterministic truncation. Key caches by branch, owner version, policy and source digest. Never invoke fallback on cancellation. 复用现有权限，不向插件发送未授权内容。
- [ ] Run `core_test view_policy_matrix` and `core_test context::fabric` expecting pass.
- [ ] Commit `context: enforce one switch and authorized replacement policy`.

### Task 5: Conditional fold transaction / 原子提交并去重

**Files:** Create `src/context/compact/commit.rs` with tests. Modify `src/context/compact/mod.rs`, `src/context/compact/manual.rs`, `src/context/compact/fold_ledger.rs`, `src/session/{events,store,service,in_process,actor}.rs`.

**Interfaces:** Consume T2–4. Define `FoldProposal` carrying session, request ID, raw revision, policy snapshot, source digests, `Vec<ViewFold>` and before/after token estimates. `SessionService::commit_folds(&self, proposal: FoldProposal) -> Result<FoldReceipt, SessionError>` async returns request ID, committed revision, spans and savings. Reuse `emit_batch_with_effect` via `BatchEffect` for a conditional write. 同一请求只提交一次。

- [ ] Add `view_commit_atomic` asserting `assert_eq!(retry, first); assert_eq!(new_retirements, 0); assert_eq!(after_conflict, before); assert_eq!(revoked_commits, 0);` Force interleavings for two writers, correction append, revoke, cancellation, one invalid span, zero savings and restart after commit before acknowledgment.
- [ ] Run `core_test view_commit_atomic` expecting missing transaction.
- [ ] Compute outside locks, serialize commit with policy changes and recheck revisions and digests at the write boundary. Look up identical authorized request before stale checks, reject ID reuse with different input. Append versioned fold records and receipt together without retiring rows. Keep legacy readers and avoid double accounting. Rebuild active fold set after restart. 失败保持原视图，旧记录只读兼容。
- [ ] Run `core_test view_commit_atomic` and `core_test context::compact::manual` expecting pass after updating old retirement expectations only for new writes.
- [ ] Commit `session: commit versioned fold sets atomically`.

### Task 6: Agent operations / 接入状态、压缩、展开、检索和检查

**Files:** Modify `src/builtin_tools/{mod,context_plugin,decompress,ctx_search}.rs`, `src/builtin_tools/sessions/compact_tool.rs`, `src/executor/builtin_registry/{definitions,groups,registry/tool_registry_impl,builder/optional_tools,builder/constructor/mod}.rs`, `src/gateway/handlers/session/db_handlers/modify.rs`, `src/gateway/execution_engine/slash_command.rs`. Test in `src/builtin_tools/sessions/compact_tool.rs`.

**Interfaces:** Consume T3–5. Add read-only `context_status` with optional fold ID for inspection, `SessionCompactArgs` optional `ranges` and `revision` plus existing instructions. `context_status` returns usage, estimate flag, eligible ranges, exclusions, revision and authorized metadata. Extend existing search and decompression inputs with optional source and depth. Preserve prior defaults. 保留旧参数和返回字段。

- [ ] Add `view_tool_contract` checking `assert_eq!(old_args.ranges, None); assert_eq!(revision_after_expand, revision_before); assert_eq!(rpc_savings, tool_savings); assert!(foreign_search.is_err());` Use separate identical fixtures for slash aliases, RPC and tool. Cover one-level and direct source reads, indexed history and large output search, off state and missing witnesses.
- [ ] Run `core_test view_tool_contract` expecting absent range input.
- [ ] Register through existing capability machinery with host-injected identity. Share manual proposal creation and receipt conversion. Validate summaries as historical data. Filter before paging or ranking. Report skipped and disabled explicitly and never toggle on manual requests. 将实际工具描述同步到发现入口。
- [ ] Run `core_test view_tool_contract` and `core_test builtin_registry` expecting pass.
- [ ] Commit `tools: expose range-aware context operations through existing clients`.

### Task 7: Same-run continuation / 运行中控制操作与真实请求

**Files:** Modify `src/harness/agent/{act,think,prompt,control}.rs`, `src/harness/agent.rs`, `src/context/compact/{manual,directive,rescue,compactor}.rs`, `src/memory/session_compactor/prepare_history.rs`. Create `src/harness/tests/context_view.rs`, register in `src/harness/tests/mod.rs`.

**Interfaces:** Consume T2–6. Define `act.rs` helper `control_groups(names: &[&str]) -> Vec<std::ops::Range<usize>>` returning ordered groups with each canonical compression operation isolated. Feed T3 projection to the provider request builder on every attempt. Existing `ExecutionJournal` remains authoritative. 只用真实事件驱动执行。

- [ ] Add `view_continue_same_run` with `assert_eq!(groups, [0..1,1..2,2..3]); assert_eq!(executed, ["first","last"]); assert_eq!(finish_count, 1); assert_eq!(run_before, run_after); assert!(next_payload.contains(correction));` Use effect, compression, effect, steer during summary, cancellation and crash after commit. Include unknown outcome, already-completed answer, child run, overflow, no useful ranges, disabled and broken plugin paths. Assert next provider request contains each selected row once with zero L1 calls when off.
- [ ] Run `core_test view_continue_same_run` expecting missing grouping or incorrect payload.
- [ ] Settle earlier ordinary groups before compression, exclude self and later calls, protect open exchange, persist final control receipt, continue remaining calls then infer. Reuse existing growth nudges, steer delivery and budget pressure. Rebuild stale input, retry overflow only on improvement within existing bounds. Preserve completed replies. 核对最终请求，避免重复执行。
- [ ] Run `core_test view_continue_same_run`, `core_test reactive_compaction` and `core_test harness::tests::budget` expecting pass. Trace callers before removing duplicate fallback, split or retirement paths. Retain independently used session compactor behavior. Repeat tests after deletion.
- [ ] Commit `harness: continue after ordered context controls without replay`.

### Task 8: Memory provenance / 原文与做梦来源

**Files:** Modify `src/memory/store/raw_memory.rs`, `src/memory/store/markdown/raw_memory.rs`, `src/memory/compression/service.rs`, `src/memory/dreaming/mod.rs`, `src/memory/notes/ingest/apply.rs`, `src/session/in_process.rs`. Test `src/memory/compression/service.rs` and `src/memory/dreaming/mod.rs`.

**Interfaces:** Consume T2 source identities. Add optional `RawSourceKey { session: String, branch: String, seq: u64 }` to authorized queue metadata. Preserve prior serialization, time, namespace, processing and correction rules. 旧记录缺字段仍可读。

- [ ] Add `view_memory_sources` in both suites with `assert_eq!(evidence_count, 1); assert_eq!(note_source, original_key); assert_eq!(private_tool_bytes_seen, 0); assert_eq!(raw_after_processing, raw_before);` Replay the same source through realtime and dream processing, repeated folds and memory-off sessions. Include real authorized attachments and newly archived unauthorized bodies.
- [ ] Run `core_test view_memory_sources` expecting absent provenance.
- [ ] Bind existing authorized producers to stable source keys, deduplicate at ingestion and retain fact attribution. Exclude derived progress, fold records and tool telemetry. Keep existing hybrid retrieval and memory mode independent from L1. 清理队列不得删除原文。
- [ ] Run `core_test view_memory_sources` and `core_test compress_to_notes_excludes_tool_invocation_telemetry` expecting pass.
- [ ] Commit `memory: preserve authorized source identity through dreaming`.

### Task 9: Observable progress / 共享进度与重连

**Files:** Modify `src/harness/callback.rs`, `src/harness/agent/think.rs`, `src/gateway/execution_engine/helpers.rs`, `src/gateway/session_projector.rs`, `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/ContextVial.tsx`. Create `interfaces/panel/modules/chat/contextProgress.ts` and `interfaces/panel/modules/chat/contextProgress.test.ts`.

**Interfaces:** Consume T5 receipt and existing occupancy measurements. Define `ContextProgress` with session, run, request, revision, phase, before, after, estimate and sanitized reason. `reduceContextProgress(previous: ContextProgress | null, next: ContextProgress, session: string): ContextProgress | null` is presentation-only. 服务端状态为准。

- [ ] Add `view_progress_reconnect` with `assert.equal(afterDuplicate.phase, 'committed'); assert.equal(foreign, null); assert.equal(activeIndicators, 1);` Cover delayed running events, skip, fail, cancel, restart, queued and corrected occupancy. Add Core `view_progress_redaction` with `assert!(!wire.contains(secret));`.
- [ ] Run `nsh test interfaces/panel --filter contextProgress` and `core_test view_progress_redaction` expecting missing progress.
- [ ] Use existing tool/run envelopes and subscriptions for both transports, publish final progress from committed state and restore on reconnect. Render one bilingual accessible operation with usage, omission, failure and continuation status. Exclude bodies and credentials. 双端共享事件，界面不自行判断续跑。
- [ ] Repeat both commands expecting pass. Run `nsh test interfaces/panel --filter vialLevel` and check desktop and narrow rendering in T10.
- [ ] Commit `panel: display scoped context progress across transports`.

### Task 10: End-to-end comparison and references / 双通道验收、对比和文档

**Files:** Extend `qa/context_layers_dual.py`, create `qa/test_context_layers_dual.py`, `docs/superpowers/runs/2026-12-16-context-layers.md`. Update `docs/reference/{FEATURE_LOCATOR,CONTEXT_PLUGINS,AGENT_LOOP_CONTEXT_BUDGET,MEMORY_SYSTEM}.md`.

**Interfaces:** Consume T1 CLI and T6–9 wire behavior. Final CLI omits `--baseline`. JSON evidence keyed by fixture, transport, run and request. 仅保存合成夹具与脱敏证据。

- [ ] Add `test_context_layers_dual` asserting `assert ipc_run == web_observed_run; assert side_effects == 1; assert post_shutdown_ipc; assert off_summary_calls == 0; assert recovered_bytes == original_bytes`. Reject stale terminal progress, duplicate tool calls, cross-session leakage and altered raw payloads using intentionally corrupted traces.
- [ ] Run `python -m unittest discover -s qa -p 'test_context_layers_dual.py'` expecting missing trace checks. Verify old baseline lacks new progress and fallback behavior.
- [ ] Implement the trace checks and scripted provider. Exercise offline IPC startup, network Capability enable, authorized Web pairing, concurrent IPC and Web turns, same-run status and compression, reconnect, network shutdown, restart and IPC continuation. Inspect actual Panel at 1360 and 390 px including cancellation, keyboard access and failure recovery. 不能用端口就绪代替 IPC 验证。
- [ ] Repeat unit checks, `limited_cargo test -p alephcore --lib -- --test-threads=1`, `limited_cargo build -p alephcore --bin aleph-server`, `python qa/context_layers_dual.py target/debug/aleph-server graphify-out/verification/after` and `nsh test interfaces/panel`. Require matched tests, passing trace assertions and no unexplained regression. Compare identical before/after fixtures, report cold and warm sample counts, p50/p95, bytes, tokens, observed cache hits, compaction duration and peak RSS. Unavailable metrics remain unknown. 记录实际结果、失败与未测项。
- [ ] Map every changed behavior to the tested production symbol and update the four linked references bilingually. Check all changed links and `git diff --check`, inspect `git status -sb`, and commit `qa: verify rebuildable context across IPC and Gateway and refresh references`. Review full branch against `02cd0daac0` and retain the isolated branch. 不合并、不推送。
