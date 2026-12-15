# Capability lease identity implementation plan / 同 ID 换装实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 旧绑定永远不能触达同 ID 的继任实现，新请求按现行规则选择并调用。A retired binding must never reach a successor. Fresh requests resolve under current rules.

**Architecture:** 来源控制发布与退役，Zahir 复验身份，Harness 保持调度职责。Each source owns publication and retirement. Zahir validates identity. Scheduling leaves execution unbound.

**Tech Stack:** Rust 1.99, Tokio, Python 3, Desktop IPC, Gateway WebSocket.

**Spec:** [已批准的设计 / Approved design](../specs/2026-12-14-capability-lease-identity-design.md), `c29670a548`.

## Global Constraints

- 基线 / Base `226947e2de34125cbf28a218137e26725cd75d9d`. 只用 Aleph `.worktrees/` 下的新分支。Use isolated branches. Never edit main or the pi checkout. Keep fixtures, homes and logs under the task trees.
- 保留现有入口、作用域、撤权、重启回执、公开 API 和协议。Preserve source controls, scopes, revocation, restart receipts, public APIs and wire contracts. No new registry, decision logic or cross-I/O write lock.
- 先复现后修正，已有行为只补覆盖。Reproduce defects before fixes. For a passing characterization test, demonstrate failure with a temporary negative control. Keep the original assertions. Remove superseded paths with their callers.
- 以下每项独立提交。Commit only named files after a green check. Use `git add -- <paths>` and `git commit -m '<subject>' -- <paths>`. Store raw evidence under `.superpowers/lease/`. Keep credentials and fixture data out of Git.

## Review Focus

1. 分组后同来源同并发声明换装，首次绑定可选 B。A compatible swap before first capture can select B. T2.
2. 审批完成前换装，旧许可不能转交 B。An approval for A cannot follow B. T2.
3. 同 ID、同状态、同修订重装后旧令牌仍失效。Reusing metadata cannot resurrect a registration. T3.
4. 已构造但未轮询的旧模型调用不能追随新默认项。An unpolled request bound to A cannot follow the default. T4.
5. 撤回后迟到的应答、旧连接及旧清理不能影响 B。Late responses, connections and cleanup cannot affect B. T5.

---

## 文件与分工 / File ownership

主会话维护 `docs/superpowers/runs/2026-12-14-capability-lease-identity.md`，负责 T1、T4、T6、T7 和整合。两个隔离分支分别负责 T2 与 T3，T5 用独立审阅视角查漏。The parent owns the report, T1, T4, T6, T7 and integration. Run T2 and T3 in separate worktrees alongside T4. Review diffs and rerun their tests before integration. Use an independent coverage review for T5. Serialize heavy Core builds when memory is limited.

以下命令在各自工作树根目录运行。`RUN` 指向该树的 `.superpowers/lease`，`TEST` 为本次构建的 Core 单测可执行文件，`SERVER` 为对应的 `aleph-server` 绝对路径。Use per-tree absolute paths. Set `CARGO_HOME` and `RUSTUP_HOME` before isolating `HOME`, `ALEPH_HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME` and `XDG_CACHE_HOME`. Use a short relative `TMPDIR` under the tree for IPC.

### T1. 来源清单和基线 / Inventory and baseline

**Files:** Read `src/capability/{descriptor,facade,zahir_facade,provider_registry,ownership}.rs`, `src/harness/tests/budget.rs`, `docs/reference/{SUBSYSTEM_ROUTING,REDLINES,FEATURE_LOCATOR}.md`. Create the run report.

**Interfaces:** `Zahir::resolve(&self, reference: Reference) -> Result<BackendLease, ResolveError>` and `Zahir::validate_lease(&self, lease: &BackendLease) -> Result<(), ResolveError>`. Output a source table and a frozen production file manifest.

- [ ] 从 `CapabilityKind`、`BackendSourceEvidence` 和生产注册点双向核查。Map each kind and source to its actual caller, publication, admission, retirement, test and coverage gap. Distinguish execution, discovery, subscriptions, startup-only and unused kinds. Check `assert declared_kinds == covered_kinds` against the parsed enum. Cover multiple callers per backend.
- [ ] 在改代码前冻结 T2 至 T5 涉及的生产模块文件清单。Freeze paths from the inventory, count complete files at base and head, and track moved code. Record test-only files and generated files separately. Run `git ls-files 'src/harness/*.rs'` excluding `src/harness/tests/` and cross-check 15 files and 5,784 lines at base.
- [ ] Run `python3 scripts/capability_wiring_audit.py`, `python3 scripts/doc_wiring_audit.py`, `python3 qa/test_zahir_provider_dual.py` and `CARGO_MANIFEST_DIR="$PWD" rustc --edition=2024 --test src/harness/tests/budget.rs -o "$RUN/budget" && "$RUN/budget"`. Record exits and existing findings. Expect three budget checks and three probe tests to pass.
- [ ] Run `cargo test --locked -j 1 -p alephcore --lib --no-run --message-format=json > "$RUN/core.jsonl"`. Select the sole test executable named `alephcore` from Cargo artifacts. Record `"$TEST" --list` and nonzero baseline case counts. Commit `docs: record lease coverage and baseline`.

### T2. 调度、审批与插件 / Scheduling, approval and plugins

**Files:** Test `src/tools/scoped/tests.rs`, inspect `src/tools/scoped/{mod,dispatch}.rs`, `src/tools/registry.rs`, `src/extension/lifecycle.rs` and `src/orchestrator/harness_bridge/replay_adapter.rs`.

**Interfaces:** `replace_r1a_tool(registry: &ToolHandlerRegistry, plugin_id: &str, shared: bool, calls: StdArc<AtomicUsize>)` and `dispatch_scheduled(svc: &ScopedToolService, claim: crate::tools::concurrency::ConcurrencyClaim, input: Value) -> (Result<ToolOutput, ToolError>, Option<Value>)`.

- [ ] Add `scheduled_same_claim_swap_captures_successor_once` beside `a_claim_widened_after_scheduling_is_refused_before_the_handler`. Group first, replace with `"REAL", true`, then dispatch. Assert `result.is_ok()`, `effective == Some(json!({}))` and `(old_calls, new_calls) == (0, 1)`. Change only `shared` to false in a control and verify failure.
- [ ] Add `reinstall_during_approval_cannot_transfer_authority` using the existing gate in `replacement_between_gate_and_dispatch_rejects_stale_capture`. Unregister and reinstall the same definition. Assert `invoked.is_empty()` after denial and `invoked.len() == 1` after a fresh call. Verify the new handler identity. Check cold activation, cached guest and replay receipts for the same publication boundary.
- [ ] Run `"$TEST" scheduled_same_claim_swap reinstall_during_approval replacement_between_gate a_claim_widened post_effect_stale same_name_replacement full_ready_tuple cold_plugin_batch --test-threads=1` after rebuilding. Confirm each filter matched. If a real failure occurs, preserve the canonical capture across waits and revalidate at dispatch. Rebuild and rerun. Commit `test: pin tool identity at first execution capture` and any demonstrated fix separately.

### T3. 资源和所有权 / Resource and owner identity

**Files:** Test `src/capability/{resource_set,provider_registry}.rs`. Trace `src/capability/{ownership,zahir_facade}.rs`, `src/generation/registry.rs`, `src/memory/embedding_manager.rs`, `src/gateway/handlers/{embedding_providers,fetch_config,fetch_config/source}.rs`.

**Interfaces:** `ResourceLease::begin(&self) -> crate::error::Result<RunningCapabilityCall>`, `ResourceSet::revoke(&self, name: &str)`, `ResourceSet::publish(&self, entries: Vec<ResourceSpec>, commit: impl FnOnce(&HashMap<String, ResourceLease>)) -> Result<(), String>`.

- [ ] Add `retired_binding_stays_dead_after_a_b_a` next to `replay_retains_admission_and_recreation_fences_old_references`. Keep original A, B and reinstalled A leases. Reuse the first UUID and state after removal. Assert `old_a.begin().is_err()`, `b.begin().is_err()`, `fresh_a.begin().is_ok()` and `sibling.begin().is_ok()`. Use the fresh lease as the stale control to show the test detects substitution.
- [ ] Verify that a failed batch preserves the last working lease, stale cleanup leaves the successor and alias retirement reaches both names. Run rebuilt `"$TEST" retired_binding_stays_dead replay_retains_admission owned_batch_stale mixed_replacement scope_conflict aliases_follow_primary generation_alias embedding_revoked_while_pending saved_fetch_replay disabled_fetch_cannot_probe --test-threads=1`. Require executed assertions for the changed sources.
- [ ] 若出现失败，定位首个错配的发布点。Fix proven failures at publication using the existing registration token and owner generation. Rebuild and repeat. Commit `test: cover resource identity across reinstall and rollback`.

### T4. 默认模型与 MCP 采样 / Default model and MCP sampling

**Files:** `src/mcp/sampling_bridge.rs`, `src/bin/aleph-server/commands/start/builder/agent_init/mod.rs`. Reuse `src/providers/default_handle.rs`, `src/thinker/{mod,llm_binding}.rs`, `crates/aleph-mcp-provider-ipc/src/protocol.rs`. Keep `src/mcp/mod.rs` exports compatible.

**Interfaces:** Preserve `register_sampling_llm(provider: Arc<dyn AiProvider>)` and `pub async fn serve_sampling(request: SamplingRequest) -> Result<SamplingResponse>`. If rotation fails, add `pub fn register_sampling_resolver(resolver: Arc<dyn DefaultProviderHandle>)` in the public bridge module. `DefaultProviderHandle::current(&self) -> Arc<dyn AiProvider>` returns one bound provider.

- [ ] 在独立测试进程验证真实回调。Add `sampling_follows_fresh_default_without_rebinding_old_calls` using a process-local registry with counted text replies. Run the public callback with a single user message. Retain an A provider future before rotation. Replace the default under the same name. Assert `pending.await.is_err()`, `matches!(reply.content, SamplingContent::Text { ref text } if text == "B")` and `(a_calls, b_calls) == (1, 1)` after one successful call per binding. Run `std::process::Command::new(std::env::current_exe()?)` with the exact Rust test name and a child-only environment marker for each global-slot scenario. Use `register_sampling_llm(registry.default_provider())` for the baseline wiring and the actual resolver registration for the repaired wiring. Keep assertions identical. Check an independent default change and missing registration in separate children. Never reset process globals across parallel tests.
- [ ] Rebuild and run `"$TEST" sampling_follows_fresh_default --test-threads=1`. Capture baseline failure on the fresh request or record a passing counterexample and leave production unchanged. Check that the old request never executed B.
- [ ] 若复现，槽保存解析器，原接口通过 `StaticDefault::new` 适配。On reproduction install the live registry at bootstrap. Capture `current()` once per admitted sampling request before model I/O. Keep the existing token limit, prompt boundary, missing-provider denial and static registration behavior. Remove the stale bridge capture. Never retry a rejected lease.
- [ ] Run rebuilt `"$TEST" sampling_bridge llm_cached_binding_after_rotation --test-threads=1` and `cargo check --locked -j 1 -p alephcore --bin aleph-server`. Use an existing `StaticDefault` caller as a compatibility control or run a child test with `register_sampling_llm` that verifies one static reply. Confirm the startup caller passes the registry and original callback signatures compile. Commit the demonstrated fix and test as `mcp: resolve the current provider for each new sampling request`.

### T5. 退役后的消息与调用 / Late messages and calls

**Files:** Test `src/capability/ui_surface_tests.rs`. Inspect `src/capability/{ui_surface,special_tests,mode/tests,events_scoped_tests,zahir_facade_skill_tests,zahir_facade_memory_tests}.rs`, `src/skill/provider/mod.rs`, `src/mcp/manager/test_support.rs`, `src/search/handle.rs`, `src/gateway/channel_registry/resource_matrix.rs` and all remaining T1 entries.

**Interfaces:** `UiSurface::ack(&self, caller_connection: &str, ack: UiRenderAck) -> Result<(), UiError>`. Use production mount generation issuance and the T1 source table.

- [ ] Add `retired_ack_cannot_complete_reinstalled_surface`. Trace the real attachment issuer before creating fixtures. Keep ID and connection equal. Send A’s late acknowledgment to B. Assert `b.ack("connection", ack(&old_message, true)).is_err()`, `!pending_b.is_finished()` and `b.ack("connection", ack(&new_message, true)).is_ok()`. Verify the actual result of B. Do not manufacture a generation change that production cannot provide.
- [ ] Run rebuilt `"$TEST" retired_ack mounted_facade_admits router_replacement revoked_target skill_catalog_publication memory_runtime_restart ready_connection_fences projected_provider_retires retired_telecom_cannot_follow owned_batch_preflight --test-threads=1`. Check stale input has zero effects on B. Use B's acknowledgment as a negative control. Keep admitted Search completion and rejected Tool delivery distinct.
- [ ] 对照 T1 清单逐项补漏。For every remaining caller, record a matching executed case or add a colocated regression. For callable sources check `successor_effects == 0` on old dispatch and `successor_effects == 1` after an allowed fresh dispatch. Verify withdrawal and scope for discovery, subscription and restart paths. Mark unavailable cases explicitly. Review a fresh reader's coverage findings against the test bodies. Commit `test: fence late messages across capability retirement`.

### T6. 双通道与性能 / Live transports and measurements

**Files:** `qa/zahir_provider_dual.py`, `qa/test_zahir_provider_dual.py`, `qa/auto_mode_dual.py`, T1 report. Add `scripts/measure_lease_identity.py` only when existing measurement scripts cannot exercise the changed path. Store identical benchmark fixture patches and raw logs in `$RUN`.

**Interfaces:** `qa/zahir_provider_dual.py <binary> <evidence>` and `qa/auto_mode_dual.py <server> <output>`. A paired driver takes `--binaries BASE HEAD --pairs 5 --output DIR` and records revision, path, run, phase, elapsed nanoseconds, outcome and observed backend counts.

- [ ] Run `cargo build --locked -j 1 -p alephcore --bin aleph-server` on the base and candidate trees. Check hashes and bind each test to its own binary. Run `python3 qa/zahir_provider_dual.py "$SERVER" "$RUN/dual"` and `python3 qa/auto_mode_dual.py "$SERVER" "$RUN/auto"`. Use new evidence directories per trial. Require exit 0, a single Core PID per scenario, IPC before network, concurrent paired reads, scoped member denial, network shutdown and continued IPC.
- [ ] 核对换装重叠和首次读。Verify overlap and first reads after acknowledgment against expected state, independent of transport agreement. Extend the provider driver if it lacks a same-ID overlap. For `test_same_stale_reply_on_both_transports_fails`, require the probe to reject identical wrong answers. Correlate server counters. Keep internal leases off the wire.
- [ ] Profile a separate run of each changed path. Freeze identical local backends and an equivalent successful workload on both revisions. Use a stable default for MCP timing if rotation fails at base. Verify a controlled wrong-backend record and a missing execution both invalidate the comparison. Run the paired driver with five alternating pairs, five warmups and thirty measured samples per side per round. Record load, toolchain, build flags, responses, error counts and limiter. Report p50, p95, median and range. Time successful calls separately from denials, throughput and replacement to first success.
- [ ] 若剖析发现可消除的重复工作，逐个尝试并重测。Test one measured optimization at a time. Revert unhelpful experiments by path. Report `head_p50 / base_p50 <= 0.01` and `head_production_lines * 2 <= base_production_lines` independently. Count additions, removals and moved files. Treat failures, missing work, noise and unknown limiters as inconclusive. Commit `qa: verify lease replacement and record paired measurements`.

### T7. 门禁、文档与交付 / Gates, docs and delivery

**Files:** `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/MCP_CAPABILITY.md`, affected pages from `docs/reference/SUBSYSTEM_ROUTING.md`, T1 report and the existing `.github/workflows/{aleph-core-ci,repo-contracts}.yml` only for missing coverage.

**Interfaces:** T1 manifest, T2–T5 executed case names and T6 measurements. Publish the bilingual report and updated entry points.

- [ ] 对照代码标明旧研究结论的适用时间。Explain the scheduling boundary, source-owned admission, the limited cold activation path and current MCP callback wiring. Distinguish historical `OnceCell` notes from live `CapabilitySlot` behavior. Verify every new link and symbol. Preserve unrelated history.
- [ ] Run the rebuilt `"$TEST" --test-threads=1` with private homes, all T1 gates, changed Rust file formatting checks and `git diff --check 226947e2de HEAD`. Compare audits by finding rather than total. Check existing CI actually selects new tests. Wire uncovered regressions into the existing suite without relaxing thresholds. Document non-runs, failures and any narrower fallback separately.
- [ ] 独立终审后提交。Resolve review findings with a regression and rerun affected checks. Commit `docs: reconcile capability lifecycle references and results`. Run `git status --short --branch` and `git diff --check 226947e2de HEAD`. Require a clean task branch. Report local commits, before and after results, gaps and evidence paths. Leave main and remotes untouched.
