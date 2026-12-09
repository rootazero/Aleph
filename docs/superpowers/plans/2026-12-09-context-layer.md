# Aleph Context Implementation Plan / Aleph Context 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. / 依用户已给定的分派方式，仅在独立审阅、真正并行、专用执行环境或上下文隔离有收益时使用子代理。

**Goal / 目标** — Reduce repeated work in Think and verify the full Context path on equivalent workloads. / 缩减 Think 的重复工作，经等价工作负载验证完整 Context 路径。

**Architecture / 架构** — Session remains the durable source. Context owns pressure and compaction decisions, taking the unchanged prompt estimate across preparation boundaries and recalibrating it at consumption. Harness orchestrates those calls and providers keep encoding the request. / Session 提供持久数据。Context 管理压力与折叠决策，在输入等价时复用估算，在消费时应用当前校准。Harness 编排，Provider 编码。

**Tech Stack / 技术栈** — Rust, Tokio, SQLite, tracing, Python 3, existing Gateway and provider fixtures.

**Spec / 设计** — [Aleph Context 热路径与恢复设计](../specs/2026-12-09-context-layer-design.md)

## Global Constraints / 全局约束

- Baseline `b0021e2e2e`. Changes and commits on `refactor/context-layer` under `.worktrees/context-layer`. / 固定基线和隔离工作树。
- Keep Rust Core authority, use existing Context Capabilities and grants, and preserve the audit log. / Rust Core 为权威，复用 Context Capability 与授权，保留审计事件。
- Same hardware, build configuration, inputs, and mock responses. At least five post-warmup paired observations per scenario with failures retained. / 同硬件、构建、输入和 mock 响应，每个场景预热后至少五对，保存失败。
- Treat 100× performance and 50% fewer production lines as measured targets. Show each denominator and fidelity check. / 实测 100 倍与生产行数减半的目标，记录分母与行为校验。
- Significant changes to persistence schema, authorization model, or public protocol require separate approval. / 持久 schema、授权模型或公开协议的重大变更单独确认。

## Review Focus / 审阅重点

- A calibration update between read-only preflight and stateful budget evaluation must affect calibrated pressure while preserving the raw category split. / 校准跨阶段变化时保留原始分项、用当前校准计算压力。Task 2.
- A provider reasoning policy change invalidates a reused measurement even when the prompt vector is unchanged. / 推理投影策略变化使等长消息的旧估算失效。Task 2.
- An accepted replay rewrite can change content while retaining the message count. An eligibility check or estimated savings cannot stand in for a confirmed mutation. / 等长改写、通过资格检查及估算收益各有不同含义。Task 2.
- A cancellation or failed preflight can occur after earlier asynchronous work. The next count must describe the actual prompt, and cancellation must prevent a model send. / 异步预处理失败后按实际消息计量，取消阻止模型发送。Task 2.
- Recent output in a different session or epoch remains outside the caller's search, including direct-source recovery. / 不同会话或 epoch 的结果仍须满足显式来源检索授权。Task 3.

## Task 1 — Freeze the baseline and measurement / 固定基线与测量脚手架

**Files / 文件** — `qa/context_slim/{run.sh,drive.py,mock_wire.py}`, `qa/lib/{build.sh,scratch_home.sh}`, `src/session/store.rs`, `src/harness/agent/{prompt.rs,think.rs}`, `src/context/budget/mod.rs`. Save run artifacts in `.superpowers/context-layer/`.

**Interfaces / 接口** — Consume `GET` health and existing Gateway driver, `requests.jsonl`, and the actual `aleph-server` binary. Produce a machine-readable sample per request with revision, scenario, pair order, timings, phase sample source, event count and bytes if observed, complete estimation count if observed, memory sample method, request bytes, usage, and normalized request digest. / 逐请求产生样本并记录采样来源；缺项标记不可观察。

- [ ] Record baseline Git revision, Cargo flags, machine profile, and a path manifest for production line counts. Count `src/context/` and tracked integration files separately, excluding tests via the same rule in both revisions.
- [ ] Run `cargo test --locked -p alephcore --lib 'context::'` and `python3 scripts/config_context_diagnostics_wire_audit.py` in the isolated worktree. Carry forward the recorded baseline of 552 passing Context tests and the passing wire audit if the code revision matches.
- [ ] Preserve the baseline `aleph-server` artifact. Record its SHA-256 and collect existing `replay`, `carve`, `ingress`, `breakdown`, `optout`, `gate`, and `firstparty` results using `SKIP_BUILD=1`, fresh `QA_ROOT`, and an isolated scratch HOME. Verify that each captured request file matches its phase and expected provider shape.
- [ ] Extend the existing local QA fixture with paired binary selection and fixed short/long, tool-heavy, CJK/code, image, and folded/restarted cases. Seed through the existing session driver or repository fixture builders. Assert that the first user task, retained messages, tool IDs/order, and prompt-side reasoning reach the recording provider. Normalize ephemeral request metadata only.
- [ ] Attribute the phases defined in the design using existing tracing, isolated profiling or identical temporary instrumentation applied to both revisions. Measure cold and warm separately. Before collecting candidate samples, freeze workload data, allowed normalization fields, failure reporting, and RSS/usage collection. Verify a deliberately changed tool reply changes the digest and a missing usage field stays missing.
- [ ] Commit any reusable QA changes separately from production code. Keep binaries and raw samples in the worktree evidence directory.

## Task 2 — Reuse pressure measurements with proven input equivalence / 对等价输入复用压力计量

**Files / 文件** — `src/context/budget/mod.rs:481`, `src/context/budget/preflight.rs:330`, `src/context/fabric/runtime.rs:255`, `src/context/compact/directive.rs:28`, `src/harness/agent/think.rs:677`, existing module and Harness tests. Audit `src/context/compact/fit.rs:183` and remaining callers before removing any wrapper.

**Interfaces / 接口** — Add an internal `ContextBudget::measure_prompt(&self, messages: &[UnifiedMessage], system_prompt: &str, tool_schema_tokens: usize) -> PromptMeasurement`. Measurement keeps uncalibrated data, `MessageTokenSplit`, and the provider reasoning/estimate configuration it was computed with. Existing `before_turn` and `peek_pressure` delegate to shared measurement and pressure construction for standalone callers. The Think preparation path owns the measurement and its validity across whole-prompt mutations. / Think 准备段拥有估算与有效性，独立调用方共享估算和压力构造。Keep `ContextFabric::preflight` and its Capability dispatch, using its outcome to carry a proven unchanged state or conservative invalidation. / 沿既有 Fabric 调度回传可证明的未修改状态或保守失效。

- [ ] Add focused regression cases at existing test locations. `unchanged_think_reuses_one_full_measurement` asserts one full scan through a calm, applicable three-consumer path. `reused_measurement_applies_current_calibration` compares against a fresh post-calibration pressure and raw split. `reasoning_policy_change_remeasures` uses a reasoning-bearing history and asserts a fresh estimate after policy change. `equal_length_preflight_rewrite_invalidates_measurement` changes content without changing vector length and checks fresh pressure. `preflight_cancel_stops_model_send_and_error_recounts` checks cancellation and conservative fail-soft behavior. Use per-fixture observation for scan counts to avoid sharing state across concurrent tests.
- [ ] Run the focused tests on the baseline implementation and confirm missing reuse or invalidation coverage at the intended point. Keep baseline functional tests green.
- [ ] Extract uncalibrated measurement and pressure construction. Preserve the order of calibration and category reporting. Keep `last_pressure`, diagnostics publication and breaker changes inside the established stateful decision path. Avoid holding the budget lock across a Capability await.
- [ ] Wire existing preflight commit outcomes to the turn measurement. Prove whether the original messages survived without an additional full clone or comparison just for cache validation. Keep reserved protected tail and host-resolved caller checks. Use conservative invalidation for uncertain mutations, including partially completed failures, and a fresh estimate after applied compaction or an appended step hint unless the exact delta is proven under the current replay policy. Inspect the calm `external_cut == 0` path for redundant cloning/estimation and preserve lifecycle notification behavior and existing outcome metrics if simplifying it.
- [ ] Keep existing compact/split, rescue and no-budget behavior. Run `cargo test --locked -p alephcore --lib 'context::'`, `cargo test --locked -p alephcore --lib 'harness::tests::budget'`, `cargo test --locked -p alephcore --lib 'harness::tests::reactive_compaction'`, `cargo test --locked -p alephcore --lib 'harness::agent::prompt'`, and `cargo test --locked -p alephcore --lib 'providers::http_provider::replay_tests'`. Replay affected provider captures with the binary from this commit. Require matching request content and publication behavior for equivalent inputs. Verify the existing Harness line-budget test passes without relaxing the bound.
- [ ] Remove proven-redundant computation paths and commit the Context and caller changes together.

## Task 3 — Verify and repair tool output, recovery, and accounting / 验证并修复输出、恢复与计量连线

**Files / 文件** — `src/tool_output/{ingress.rs,compressor.rs}`, `src/tools/result_store.rs:554`, `src/context/retrieval/content_index.rs:194`, `src/builtin_tools/ctx_search.rs:291`, `src/providers/metering.rs`, `src/diagnostics/checks/fold_economics.rs`, existing QA driver and tests.

- [ ] Run existing ingress, gate, breakdown, and opt-out modes. Extend cases for same-session direct-source recovery, foreign session denial, permitted epoch lineage, a scoped large result, and a forced persistence/index failure. Assert the exact provider payload, authorized recovery content, validity of any advertised recovery route, and normal behavior for a small result. Check final JSON against the same budget used at ingress.
- [ ] Trace actual usage and emitted diagnostic values to their current consumers. Validate `context.breakdown`, cache usage present and missing, and the on-demand fold ledger against the observed request and known fixture totals. Validate archive and restart through existing APIs for folds and tool results. Separate JSON bytes, estimated input tokens, and usage tokens in the evidence.
- [ ] For each confirmed defect, pin it in the smallest existing fixture that reproduces the observable failure, verify the failure, and fix at the authoritative boundary with an existing Capability contract. Re-run the affected unit and Gateway cases. Commit fixes by independently verifiable behavior. An audit with passing behavior has no corrective product diff.

## Task 4 — Follow the measured bottleneck / 追踪实测瓶颈

**Files / 文件** — Compare samples from Task 1 and Task 2. For a history-dominant result start with `src/session/{service.rs,in_process.rs,actor.rs,store.rs,projection.rs}` and `src/harness/agent/{prompt.rs,think.rs}`.

- [ ] Run at least five post-warmup interleaved pairs for each long-session condition and identify the largest observed phase. If reads or replay are largest consistently across those pairs, use a measured equivalence fixture to select an in-process Session read-view approach from the existing event frontier. State exact change locations, types, and invariants in a task-specific amendment before writing that stage. Otherwise audit the measured dominant stage and prioritize a reproducible, in-scope defect or optimization within the existing architecture.
- [ ] For a history view, use normal Session interfaces and the authoritative event sequence. Compare the candidate's projection with strict reload across successive and legacy folds, restart, concurrent append, partial failure, out-of-order results, a reused call ID in a different turn, child calls, delayed execution receipts, steering, the initiating task, and provider reasoning. Verify the cold path and fallback produce the same output. A confirmation gate applies if evidence requires a major schema, authorization, or protocol change.
- [ ] Commit a validated optimization or document why the measured evidence supports retaining the current path.

## Task 5 — Measure the delivery and refresh the reference / 量测交付并校对参考文档

**Files / 文件** — `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/AGENT_LOOP_CONTEXT_BUDGET.md`, `docs/reference/CONTEXT_PLUGINS.md` if affected, and bilingual `docs/superpowers/runs/2026-12-09-context-layer-verification.md`.

- [ ] Rebuild both revisions using identical flags. Run the full selected regression and QA matrix. Check the captured request and result hashes, all phase artifacts, test process exits, and failures. Report medians and observed ranges for time, full pressure scans, event volume, memory, wire bytes, input tokens, and available usage/cache values. Report production lines by the frozen rules. Keep raw benchmark output paths alongside the table.
- [ ] Correct the §2 estimator, threshold, budget refinement and routing anchors in `FEATURE_LOCATOR.md`, and the real `run_turn_staged` path and pressure flow in `AGENT_LOOP_CONTEXT_BUDGET.md`. Check nearby Capability and diagnostic references against the final tree and update those affected. Run the wire audit, `git diff --check`, targeted Rust formatting checks, and local documentation link checks.
- [ ] Request independent review on the delivered diff for correctness and on the report for attribution. The lead checks findings on the current checkout and verifies any fixes through normal entry points.
- [ ] Commit documentation and the verification report. Record the branch tip, the worktree status, the measured distance to both goals, and unresolved evidence limits.
