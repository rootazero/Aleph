# Zahir Replacement Write Lock Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Test whether shortening write holds reduces concurrent discovery tails without loss of correctness or writer progress. 验证缩短持锁能否同时改善发现长尾、保护正确性与写者进度。

**Architecture:** Rust Core remains authoritative. Keep reads, lock order and synchronous publication intact. Apply trace code to disposable exports. 保留核心授权、读端、锁序和同步发布，仅对导出副本插桩。

**Tech Stack:** Rust, Cargo locked builds, Python standard library, macOS `sample`, Graphify. 使用锁定依赖和系统采样器。

**Spec:** [批准的双语设计 / Approved design](../specs/2026-12-13-zahir-replacement-write-lock-design.md) · [完整命令与验收 / Commands and acceptance](../prompts/2026-12-12-zahir-replacement-write-lock.md)

## Global Constraints

- Original A `66ae72f3cfa6c699f7a8fafbc6730181abef08e8`, branch `codex/zahir-replacement-write-lock`, evidence `target/evidence/`. 原版、修复、候选分列，禁止合并或推送。No merge or push.
- `opt-level=3`, `codegen-units=64`, `--locked`, one writer and one reader, same 1,000 IDs and scopes. 一读一写，同域同键，固定构建参数。
- Default and mounted separately, 5 warmups, 30 samples, alternating AB/BA, test and diagnostic ≥5 pairs each, optimized plain ≥20 plus ≥5 new pairs. 默认、挂载分开，每轮使用新进程。No overlapping builds during timings.
- No cross-caller cache, hidden cleanup, weaker checks or synchronous guards across await. 禁止跨调用者缓存、隐藏清理、弱化校验和跨 await 持同步锁。

## Review Focus

1. Two new trees issue matching first nonces. 两棵新树首次发号相同，外来令牌不得生效。Task 1.
2. A same-name backend can leave a stale route usable. 同名后端替换必须拒绝旧路由。Task 2.
3. One peer panics while its partner is already waiting. 对端已阻塞时发生 panic 要及时唤醒。Task 3.
4. A zero-duration stage may be missing entirely. 零耗时不能替代命中证据。Task 3.
5. Decimal revision rollover can mask a wrong response length. 版本跨位时按实读版本核对字节。Task 4.

---

### Task 1 — Isolate registration tokens / 隔离注册令牌

**Files:** `src/capability/ownership.rs`, `src/capability/provider_registry.rs`.

**Interfaces:** `OwnershipTree::registration_generation(&self, token: &RegistrationToken) -> Option<OwnerGeneration>`, `rollback_if_matches(&self, token: &RegistrationToken) -> bool`. Preserve callers. 保留调用签名。

- [ ] Add `foreign_tree_token_cannot_retire_local_binding` using identical first registrations on two live registries and trees. 同名、同域、同 owner，验证相同 nonce 的外来令牌。

```rust
assert_eq!(tree.registration_generation(&foreign), None);
assert!(!tree.rollback_if_matches(&foreign));
assert_eq!(tree.registration_generation(&local), Some(generation));
```

- [ ] Run `cargo test --locked -p alephcore --lib foreign_tree_token` on A. Capture a failing generation lookup and separately exercise real batch withdrawal, revoke and rollback. 在原版分别记录各入口是否误用，核查生产可达性。
- [ ] Only on reproduction, add private `TreeIdentity(Arc<()>)` with `PartialEq` using `Arc::ptr_eq` and `Eq`, owned by `OwnershipInner` and cloned at all three `RegistrationToken` constructors. Require origin in token equality, `matching_binding` and rollback. 仅复现后加入进程内身份，保留已销毁树的令牌再次验证地址复用安全。Keep the wire unchanged.
- [ ] Run `cargo test --locked -p alephcore --lib -- capability::ownership capability::provider_registry foreign_tree_token` and require all selected tests green. 同树合法撤回仍成功。
- [ ] Commit only those files with `git commit -m 'fix(capability): scope registration tokens to the issuing tree' -- src/capability/{ownership,provider_registry}.rs` if confirmed. Record corrected baseline separately. 单列修复成本。

### Task 2 — Verify observable publication / 验证发布语义

**Files:** `src/search/handle.rs`, `src/capability/provider_registry.rs`, `src/capability/ownership.rs`, `src/capability/zahir_facade.rs` tests.

**Interfaces:** Use real `SearchHandle::publish`, `search_provider`, `ProviderRegistry::replace_owned_resources` and `OwnershipTree::replace_source_bindings_checked`. 使用现有真实入口，不改变接口。

- [ ] Add `same_name_republication_routes_only_new_calls` and `owned_batch_error_priority_and_notifications`. 复用原有租约、等待后端和订阅夹具，记录每次回调与通知。

```rust
assert_eq!((old_calls, new_calls), (1, 1));
assert!(stale_call.is_err());
assert_eq!((callbacks_after_conflict, notifications_after_conflict), (0, 0));
```

- [ ] In a disposable negative control skip route retirement or permit stale admission. Require `cargo test --locked -p alephcore --lib same_name_republication` to fail there. 仅在负对照中跳过退役，验证断言可识别错误。
- [ ] Cover the design's error and lifecycle table using existing tests plus missing cases. Check same-ID scope changes, claims, leases, admitted completion, late duplicate or conflict, distinct registries, withdrawal twice, closure, expiry, disposal, empty callback count, revision and both nonce limits. 补齐设计中逐项缺口，比较回滚前后目录、绑定与通知。
- [ ] Run `cargo test --locked -p alephcore --lib -- search::handle capability::provider_registry capability::ownership capability::zahir_facade` and require no failures. 记录真实 1→1 发布与千行空回调差异。
- [ ] Commit tests by path with `git commit -m 'test(capability): verify replacement publication and failure boundaries' -- src/search/handle.rs src/capability/{provider_registry,ownership,zahir_facade}.rs`. 仅提交有改动的测试文件。

### Task 3 — Attribute exclusive time / 解析独占区间

**Files:** `scripts/resource_discovery_trace.patch`, `scripts/resource_discovery_contention.rs`, `scripts/analyze_resource_contention.py`, `scripts/test_measure_resource_discovery.py`.

**Interfaces:** Preserve `diagnostics(path, mounted)` and `writer_overlap(intervals, acquired, before_release)`. Add `validate_spans(spans, start, end, required)` for unique named `(start_ns, end_ns, hits)` tuples, raising `ValueError` on invalid evidence. 旧日志允许复跑，新增判定必须具备完整事件。

- [ ] Add `test_impossible_writer_intervals` and `test_missing_publish_hit`. 对应原版误收的嵌套及缺失事件。

```python
for span in [(1, 1000, 1), (1, 1, 0)]:
    with self.assertRaises(ValueError):
        validate_spans({'publish': span}, 1, 3, {'publish'})
```

- [ ] Run `python3 -m unittest discover -s scripts -p test_measure_resource_discovery.py` and observe the new cases fail before implementation. 记录失败。
- [ ] Implement phase records keyed by process, fixture, sample, role and ordinal. Follow the spec's complete interval tree including all returns, drops, release boundaries and notification. Check nested and sibling ordering, use actual hits, compute intersections and residuals per sample. 线程本地采集，出锁输出，无法拆分的析构单列上界。
- [ ] Add `blocked_peer_wakes_on_panic` with a handshake proving the wait began, bounded receive and `assert!(peer.join().is_err())`. Require it to fail without cancellation on a throwaway copy. 验证对端已等待才触发 panic，禁用取消后测试应失败。
- [ ] Run `git apply --check scripts/resource_discovery_trace.patch`, the Python suite and `rustc --edition=2021 --test scripts/resource_discovery_contention.rs -o target/evidence/gate-tests && target/evidence/gate-tests`. On the patched export run `cargo test --locked -p alephcore --lib controlled_discovery -- --ignored --nocapture --test-threads=1`. Require both fixtures × three lock orders, complete adjacent batches, payload, schema, cursor, post-commit read and error exits. 核对六种交错及异常释放。
- [ ] Commit the four paths with `git commit -m 'test(zahir): measure and validate replacement lock intervals' -- scripts/resource_discovery_{trace.patch,contention.rs} scripts/{analyze_resource_contention,test_measure_resource_discovery}.py`. 提交可复跑工具。

### Task 4 — Verify comparable samples / 校验样本可比性

**Files:** `src/gateway/handlers/capabilities/resource_probe/discovery.rs`, `scripts/measure_resource_discovery.py`, `scripts/test_measure_resource_discovery.py`, `scripts/resource_discovery_trace.patch`.

**Interfaces:** `samples(path, mounted=False)`, `compare(pairs, diagnostic=False)` and new `validate_wire_sizes(observations)` consuming `(revision, bytes)` pairs per fixture. 每组按实读版本核对字节。

- [ ] Add `test_wrong_size_at_same_revision` and require rejection of a changed sample even when the size set is unchanged. 用相同版本的两种长度验证。

```python
with self.assertRaises(ValueError):
    validate_wire_sizes([(9, 428866), (9, 429866), (10, 429866)])
```

- [ ] Run the Python suite above and verify the new case fails. 在当前脚本复现。
- [ ] Emit observed and committed revisions after timing. Keep the plain loop free of trace hooks. Validate adjacent revisions and byte growth, reject missing or duplicate samples, separate pooled and per-process statistics. Report actual completions per window and costs from `wait4`. 保持计时边界，核实吞吐分母与进程资源。
- [ ] Run the suite, patch applicability and brief's two plain matrices. Require 30 observations per case and reject malformed replays. 更新补丁上下文并验证两组。
- [ ] Commit by path with `git commit -m 'test(zahir): check race observations by revision' -- src/gateway/handlers/capabilities/resource_probe/discovery.rs scripts/{measure_resource_discovery.py,test_measure_resource_discovery.py,resource_discovery_trace.patch}`. 记录公共对照版本。

### Task 5 — Select and reject or retain / 逐项判定

**Files:** `src/capability/provider_registry.rs` or `src/capability/ownership.rs` only where justified, evidence under `target/evidence/`. 仅修改实测支持的路径。

**Interfaces:** Existing replacement signatures and the preceding tools. Preserve raw A and a matched control for every comparison. 每个候选从同一对照出发。

- [ ] Use optimized diagnostic exports, allocation and deallocation counts and `sample` stacks outside comparison runs. Rank avoidable work by disjoint overlap and corroboration. 未找到可信热点时保留原实现并报告原因。
- [ ] Before each eligible candidate add a failing assertion for its mechanism, for example `assert!(candidate_key_builds < control_key_builds)` in a disposable count probe. Verify it fails on unchanged code. If preparing early, interpose a writer before commit. If moving drops, test held and last references and old authority at callback. 先用反例确认覆盖，逐项实验。
- [ ] Make one minimal edit inside the approved boundaries and run Tasks 1–4 checks. No stacked changes. 每次只验证一个变更。
- [ ] Run `python3 scripts/measure_resource_discovery.py "$OUT" --binaries "$A" "$B" --pairs 20` and repeat with `--mounted`, new outputs and `--pairs 5` for replication and test. Use `python3 scripts/analyze_resource_contention.py "$DIAG_OUT" --binaries "$TRACE_A" "$TRACE_B" --pairs 5` and a separate output with `--mounted` for optimized diagnostics. Set each output to a fresh path and binary variables to the matching prebuilt libtest executables. Require strict separation for both default read tails and shorter explained hold p95. Apply reverse gates from the design. 主测和复测分别判定，保留反向数据。
- [ ] Commit only a qualified change by path. Archive rejected diffs and verify no rejected code remains with `git diff` against the matched control. 未达标全部撤回，留证据。

### Task 6 — Validate and publish evidence locally / 本地验收与报告

**Files:** `docs/superpowers/runs/2026-12-13-zahir-replacement-write-lock.md` (use actual delivery date), `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/ARCHITECTURE.md` and `docs/reference/GATEWAY.md` where relevant. 只修改与结果相关的定位和说明。

**Interfaces:** [Brief commands](../prompts/2026-12-12-zahir-replacement-write-lock.md), `qa/gateway_authorization.py`, `qa/gateway_network_live.py`, `qa/channels/measure_channel_discovery.py`, `scripts/stage_feishu_provider.sh`. 沿用真实服务器夹具。

- [ ] Run every baseline check on the delivery tree. Compare full library names with `target/evidence/base/failed.txt` using `RUST_MIN_STACK=134217728` and `--test-threads=8`. Isolate each addition on both binaries. 逐个复核新增失败。
- [ ] Repeat live fixtures, trusted Feishu and signed callback. Alternate five server pairs with 0/1/16/128 configured instances, 20 warmups and 200 requests. 记录 RPC 往返及覆盖限制。
- [ ] Verify independent reviews against original code and logs. Automate regressions, rerun affected checks, audit the decision trail, refresh three graph scopes and verify evidence hashes. 独立复核并固化反例。
- [ ] Write bilingual result tables, commands, ratios, net lines, limitations and SHA references. Check links, `git diff --check` and `git status --short --branch`. 提交双语报告和必要参考校订。
- [ ] Commit only verified paths with `git commit -m 'docs(zahir): record replacement evidence and replay steps' -- "$REPORT" docs/reference/{FEATURE_LOCATOR,ARCHITECTURE,GATEWAY}.md` with `REPORT` set to the exact dated file and untouched reference paths omitted. Leave branch isolated. 保留独立分支。
