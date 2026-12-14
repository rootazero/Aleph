# Zahir staggered discovery Implementation Plan / 错峰发现实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在不改变输出和授权的条件下，验证 B、C、D 能否稳定降低两种挂载的读尾。Test all three approved alternatives against the same baseline and retain at most one.

**Architecture:** Rust Core 保留目录、树、授权与发布职责。Gateway 只装配响应。Core keeps catalog, ownership and publication authority. The handler consumes authorized results. Isolate every experimental diff from the test entry point and instrumentation.

**Tech Stack:** Rust/Cargo 1.99.1, Tokio, serde_json, Python 3, Git, SHA-256.

**Spec:** [批准的设计 / Approved design](../specs/2026-12-14-zahir-staggered-reads-design.md) · [原版报告 / Baseline](../runs/2026-12-14-zahir-staggered-reads.md)

## Global Constraints

- A = `4a9b4a10b51ac1e68391167c2d0d5efee90b3e96`. 核对 Cargo.lock 与两个 gitlink。Keep both gitlinks and lockfile fixed. No E, write reuse, authorization, lock order, protocol, dependency or background state changes.
- 工作树根为 `W`，相邻 `L=$W-lab`。使用 `source ../zahir-staggered-reads-lab/env.sh`，`export TMPDIR="$(<"$L/shorttmp")/"`。All new artifacts go under `P=$L/candidates` with a separate evidence root. Preserve both older manifests and inputs. Never apply instrumentation to W.
- 保持 issuer、nonce、租约、撤回、错误优先级、原子提交与失败回滚。Preserve issuer, generations, binding, expiry, order, cursor and notifications. Never relax a test to admit a candidate.
- 同一授权状态和行集，独立进程配对。Use the frozen `protocol.md`, `supplement.md`, `tables-2/pairs.tsv` and `pilot.accepted` calibration. No retuning from candidate output. Use the existing private local fixtures only.

## Review Focus

1. 重试可能覆盖或累加版本。Preserve per-attempt identity and reject ambiguous cuts (Task 1).
2. 空结果和混合来源可能改变对象形状、顺序或错误。Preserve bytes for empty, mixed and failed requests (Task 2).
3. `UI` 别名可能泄漏到线上。Keep `Ui` and all enum spellings stable (Task 3).
4. 冲突回滚后描述符必须完整。Check the full descriptor against the prior lease (Task 4).
5. 旧二进制、错配 PID 或偏向新批可能制造改善。Reject stale artifacts, cross-process joins and batch-driven wins (Tasks 1 and 5).

---

### Task 1: Freeze the measuring instruments / 固定测量工具

**Files:** `scripts/zahir_staggered/` 下的 `probe.py`, `replay.py`, `test_replay.py`, `plain.patch`, `diagnostic.patch`. Reuse `scripts/provider_replay.py` where the historic contract matches. Keep old log readers unchanged.

**Interfaces:** `verify(rows, mode, count, mount, t)` consumes the R7 stream, `union(a, b, intervals)` returns clipped nanoseconds. `probe.py --source <export> --diff <patch> --out <dir> --level plain|diagnostic` takes a frozen source root, a single diff and a destination. Output an independently buildable source tree and source manifest per instrumentation level.

- [ ] 先构造缺失与重复阶段、乱序、假重叠、代次漂移、错误行与身份、漏发、过滤样本、错误锚点和错误二进制。Port minimal negative examples from the lab. Assert `union(0, 10, [(1, 5), (3, 8)]) == 7`, reject an incomplete 105-frame primary stream and reject `85` as the last revision when the final cut is `43`.
- [ ] `python3 -B -m unittest discover -s scripts/zahir_staggered -v` 先红后绿。Prove malformed streams fail on the intended invariant. Reject missing fields in new streams and report absent legacy fields as unknown.
- [ ] 分离 A 的测试入口和诊断层。Export A and its gitlinks to fresh trees. Verify one match per anchor, compare all source digests, reverse each overlay and compare the recovered diff byte-for-byte. Keep `describe_mounted` through `to_vec` as the common boundary. For retries retain distinct map attempts or explicitly mark a missing boundary unknown. Preserve strict rejection of the anonymous Channel counterexample.
- [ ] 回放旧数据并独立提交工具。Run `bash "$L/verify-baseline.sh"` and the new tests. Require identical archived tables. Commit only reusable, path-independent measurement assets under `scripts/zahir_staggered/`.

### Task 2: B, assemble final rows / 直接装配响应行

**Files:** B-only `src/gateway/handlers/capabilities.rs`, independent comparison tests under `scripts/zahir_staggered/`.

**Interfaces:** `fn description_row(descriptor: Value, schema: Value) -> Value`, `special_descriptions` returns `Vec<Value>`, `fn encode_descriptions(id: Option<Value>, cursor: Cursor, descriptions: Vec<Value>) -> JsonRpcResponse`.

- [ ] 以 A 固定 id、cursor、身份和输入，保存同一响应的完整字节。Assert `serde_json::to_vec(&actual).unwrap() == expected` on empty, special, standalone, owned, mixed, member, restricted and publication-error paths. Reverse two rows, remove a schema or alter a cursor to prove rejection.
- [ ] 只在 B 的干净导出中转换五处行构造和 special 路径。Build final rows once. Keep status and schema, append owned rows only after successful consistent discovery, remove the final conversion pass. Leave other protocol callers intact.
- [ ] `cargo test --locked -p alephcore --lib gateway::handlers::capabilities` 加字节差分。Preserve errors, schema capture, ordering and all fields. Save `B.patch`, test results and exact source inventory. Restore A before C.

### Task 3: C, enum conversion / 枚举转换

**Files:** C-only `src/gateway/handlers/capabilities.rs`. Read `src/capability/descriptor.rs`, `src/capability/ownership.rs` and policy consumers without changing them.

**Interfaces:** `fn kind_name(kind: CapabilityKind) -> &'static str`, `fn lifetime_name(lifetime: LifetimeScope) -> &'static str`. Use only in `wire_descriptor`.

- [ ] 逐项验证 12 种 kind 与 5 种 lifetime。Test `assert_eq!(kind_name(CapabilityKind::UI), "Ui")` and compare every spelling to `format!("{value:?}")`. Prove a `UI` mutation fails.
- [ ] C 从 A 单独导出。Use exhaustive matches without wildcard arms. Retain owned JSON strings and the existing policy behavior. Stop on a conflicting spelling or duplicated public contract.
- [ ] 重跑 Task 2 的字节差分与定向命令。Require identical bytes and policy results. Save `C.patch`, test results and inventory separately.

### Task 4: D, descriptor consumer gate / 描述符消费者门禁

**Files:** `src/capability/{owned_resource,zahir_facade,projection_host}.rs`, `src/search/handle.rs`, `src/generation/registry.rs`, `src/gateway/channel_registry/resource_matrix.rs`, `src/gateway/handlers/capabilities.rs`.

**Interfaces:** `ResourceDescription.descriptor: CapabilityDescriptor`. The full equality assertion in `projected_config_conflict_keeps_the_previous_routes_and_catalogue` is binding.

- [ ] `rg -n 'describe_owned_resources\(|describe_owned_consistent\(|ResourceDescription' src`。Trace all consumers, including tests. Run `cargo test --locked -p alephcore --lib projected_config_conflict_keeps_the_previous_routes_and_catalogue` and check exactly one pass.
- [ ] 在临时测试副本仅将返回行的 `row.descriptor.metadata.surface` 改为 `Some("r7-mutation".into())`，保留租约原值。Mutate only that non-wire field after discovery. Require the existing equality assertion to fail. Restore and rerun. Do not change the assertion or implement test-only reconstruction.
- [ ] 只要存在完整描述符依赖就按设计停止 D。Record the consumer, counterexample and stop decision. No candidate diff or speed estimate for a stopped arm. Do not add a parallel query path.

### Task 5: Pair, decide and verify / 配对、决策与复核

**Files:** `scripts/zahir_staggered/{compare,test_compare}.py`, `docs/superpowers/runs/2026-12-14-zahir-staggered-reads.md`, `docs/reference/{ARCHITECTURE,FEATURE_LOCATOR}.md`. Only an independently qualified winner may change production.

**Interfaces:** `python3 -B scripts/zahir_staggered/compare.py <pair-directory> <pairs.tsv> <output-directory>` consumes paired per-process rows and frozen floors. Emit per-run and pooled tables, effect intervals, counts, exclusion ledger and a decision per arm.

- [ ] 先测边界。Reject an arm winning only 3/5, 15/20 or 3/5 repeats on any one tail, a confidence upper bound of 1, an unmatched PID, an output mismatch or a missing cell. A ratio within 1% counts as a tie. Test `max(0.10, 2 * floor)` without rounding. Require stable results under matched batch weights.
- [ ] 全部普通和独立诊断构建在正式计时前完成。Build A and surviving arms together with opt 3, 64 codegen units, no incremental, two internal Tokio workers and identical dependency artifacts. Save arguments, binary hashes, per-layer diffs, ordering and process identity. Verify each changed arm differs from A only as intended.
- [ ] 每个挂载以 `R6_MOUNT=default|extra`, `R7_MODE=stagger`, `R7_COUNT=100`, `R7_T=115761041|116369375`（分别对应两个挂载，单位 ns / respective mounts in ns）调用 `<binary> r7`。Use 5 warmups, 100 measured rounds, 1,000 providers, one full writer, three readers, seed 20261214. Reverse AB order on alternating pairs. Record planned and actual times, writer, CPU, RSS, pressure, compiler activity, old/new, errors, missed and late requests. Retry contaminated whole blocks at most twice. No favorable sample selection.
- [ ] 筛选、正式、复测分别取 5、20、5 对。Require all four tails to win at least 4, 16 and 4 pairs respectively. Use 10,000 paired bootstrap replicates, median ratio 95% upper bound below 1 and the frozen improvement floors. Test sync, idle, writer p95, CPU, RSS and adjacent scopes for median regression above 5%. Stop failed arms after saving all data. Rank passing arms by weakest gain, simplicity and scope.
- [ ] 保留 A 或唯一通过者。Verify exact production diff, rerun both Core lib configurations, regression checkers, targeted and ignored probes, Python suites, wiring, fmt, Clippy, patch checks and live QA from the task prompt. Compare failures against the pinned baseline. Update both references and report in Chinese and English. Refresh affected Graphify scopes.
- [ ] 独立只读终审，逐项复核。Commit by explicit paths only. In fresh processes reproduce tables, verify SHA-256 manifests, report line counts by category and review main drift. Retain worktree, branch and evidence locally. Do not merge or push.
