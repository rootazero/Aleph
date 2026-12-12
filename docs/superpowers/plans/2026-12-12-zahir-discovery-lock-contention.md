# Zahir discovery contention implementation plan / Zahir 发现锁竞争实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Measure whether removing a registry lookup reduces discovery p95 during 1,000 same-ID replacements. / 验证减少一次注册表读取能否降低同 ID 批量替换期间的发现 p95。

**Architecture:** Keep the RPC path and isolate diagnostics in disposable copies. Compare separate binaries before retaining any production change. / 沿用真实 RPC 路径。在一次性副本中诊断，比较独立二进制后决定是否保留生产改动。

**Tech Stack:** Rust, Tokio, Cargo, Python 3 standard library, macOS test servers. / Rust、Tokio、Cargo、Python 3 标准库与 macOS 测试服务器。

**Spec:** [Approved design / 已批准设计](../specs/2026-12-12-zahir-discovery-lock-contention-design.md) · [Task and baseline commands / 任务与基线命令](../prompts/2026-12-12-zahir-discovery-lock-contention.md)

## Global Constraints

- Base `0960cf194ff23aea4e22b85c6cd7711fa5f35f82`. Use only `.worktrees/zahir-discovery-locks` and `codex/zahir-discovery-locks`. Keep raw data under `target/evidence/`. / 所有构建和修改留在指定工作树。保留原始数据，不合并、不推送。 No merge or push.
- Rust Core owns state and authorization. Preserve Capability, Harness, modes, routes, cursor, lifetime, order and wire schema. Never share authorization between callers or hold sync guards over awaits. / 保留契约、模式、路由、游标、生命周期、排序和响应结构。逐调用者授权，同步锁不得跨越异步等待。
- Use the native session for dependent edits and acceptance. Use independent reviewers for concurrency and measurement. / 主会话负责有依赖的改动与验收，独立审阅并发和测量。 Keep English code comments and bilingual docs. / 代码注释用英文，文档双语。
- Use locked builds, identical flags, inputs and concurrency. Separate uninstrumented, diagnostic and client runs. / 固定依赖、构建参数、输入与并发度，分开无插桩、诊断和客户端数据。

## Review Focus

1. A dropped Voice owner must remove only Voice. / Voice 弱引用过期只移除 Voice。
2. A member following an operator must see only authorized rows. / 同一目录先后服务操作员和成员，权限不能串用。
3. A failed peer must release a blocked holder. / 对端失败须唤醒持锁者并让测试失败。
4. A new revision on old payloads must fail the batch check. / 新版本号配旧内容必须被拒绝。
5. A partial, mixed or duplicated run must fail on replay. / 重算时拒绝残缺、混入插桩或重复的日志。

---

### Task 1: Pin the caller and mount matrix / 固定身份与挂载对照

**Files:** Modify `src/gateway/handlers/capabilities/resource_probe/discovery.rs`. Create its child `src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs`. Test both in the lib binary.

**Interfaces:** Consume `describe_mounted(None, scope, &host)` and `catalog() -> Vec<OwnedResource>`. Produce `async fn mounted_contention()` as a separate ignored test. Keep `discovery_matrix` and `resource_timings` selected by their existing filters. / 新探针单独选取，保留原矩阵和日志格式。

- [ ] Write `browser_scope_and_caller_isolation` and `expired_voice_preserves_other_sources` before the fixture. / 先写缺席、可见、错域、成员、关闭和弱引用失效断言。

```rust
assert_eq!((absent, visible, wrong_scope, member, closed), (0, 1, 0, 0, 0));
assert_eq!((voice_before, voice_after), (1, 0));
assert_eq!(remaining_ids, expected_ids);
```

- [ ] Run `cargo test --locked -p alephcore --lib -- resource_probe::discovery::mounted`. Confirm the missing fixture, then build it with the source combination in `src/bin/aleph-server/commands/start/mod.rs`. / 核实缺失夹具后，再按启动代码挂载 Voice、Browser、Sandbox。 Retain the strong Voice owner until the expiry check. / 在过期检查前保留强引用。
- [ ] Run the same 1,000 owned rows and replacement batches through the mounted host. Count provider rows separately. Check live status, namespace, facet, cursor, fingerprints and sorted owned IDs outside timing. / 挂载组单列来源行，计时外检查动态状态、范围、游标、指纹与顺序。
- [ ] Repeat the test command and run the prebuilt lib binary with `mounted_contention --ignored --nocapture --test-threads=1`. Require both behavior tests and one probe to pass. / 核对每组预热 5 次、采样 30 次。 Commit only the two probe files. / 仅提交探针文件。

### Task 2: Prove lock order / 证明锁顺序

**Files:** Extend `scripts/resource_discovery_trace.patch` and keep the test controller in `scripts/resource_discovery_contention.rs`. Apply the patch only to disposable exports. Load the controller from `src/trace.rs` in the patched lib tests. Keep the existing ownership, host, facade, handler and probe stages. / 插桩只在副本中启用，沿用现有分配统计。

**Interfaces:** Consume Task 1. Emit `LOCK` records keyed by case, sample, thread, site and sequence with monotonic nanoseconds and registry revision. Keep `STAGE` and `WRITER`. / 按场景、样本、线程、调用点与序号记录事件，保留阶段和写者统计。

- [ ] Add `controlled_discovery`, `peer_failure_cancels_wait` and `mixed_payload_is_rejected`. Check these assertions against missing events and one corrupted row. / 用缺失事件和一条损坏行验证测试能报错。

```rust
assert!(held < blocked && blocked < before_unlock && before_unlock <= acquired);
assert_eq!(observed, expected_batch);
assert_eq!(after_write, new_batch);
assert!(cancelled.is_err());
```

- [ ] Check `git apply --check scripts/resource_discovery_trace.patch` in an exported tree. Apply there, then run `cargo test --locked -p alephcore --lib -- controlled_discovery peer_failure_cancels_wait mixed_payload_is_rejected --test-threads=1`. Verify the intended failure before adding hooks. / 副本内先检查补丁和失败原因。
- [ ] Record requests, acquisitions and both unlock boundaries around `with_entry`, `map_entries` and `replace_owned_resources`. Distinguish Voice, Browser, Sandbox and scan. Capture starts, commit, inspected entries, revisions and scheduling separately from forced pauses. / 单独记录启动偏差、提交、检查数、版本、调度和人工暂停。 Buffer events outside measured allocations. / 预留事件空间，避免污染分配统计。
- [ ] Prove writer first, scan first and writer between reads using the same lock's `WouldBlock`, bounded waits and cancellation on error. With one read, verify writer admission before scan and mark the missing schedule unreachable. / 以同锁非阻塞尝试证明三种交错，单次读取改测扫描前边界。 Compare all 1,000 IDs, payloads and fingerprints against adjacent batches and the complete post-write response. / 复查写后全部新行。
- [ ] Repeat the tests on both fixtures. Verify the cancellation test fails promptly internally and no thread remains blocked. Check patch applicability on clean A here and on B in Task 4. / 重跑交错、取消和补丁适用性检查。 Commit the diagnostic files. / 仅提交诊断工具。

### Task 3: Compare matched processes / 比较交替进程

**Files:** Modify `scripts/measure_resource_discovery.py`. Create `scripts/test_measure_resource_discovery.py` and `scripts/analyze_resource_contention.py`. / 扩充已有驱动，单列事件分析和自动测试。

**Interfaces:** Preserve `samples(path)`, `--binaries BASE CANDIDATE`, `--pairs N` and replay from a directory. Add `--mounted` for Task 1. Use `python3 scripts/analyze_resource_contention.py DIRECTORY` for Task 2. / 原始样本、挂载组和诊断分别重算。

- [ ] Add `test_nearest_rank`, `test_invalid_run` and `test_waits_join_by_sample`. / 覆盖缺号、重复、无结束标识、失败、混入插桩、错误行数与字节、不连续事件及错位相加。

```python
self.assertEqual(quantile(list(range(1, 31)), 95), 29)
self.assertEqual(quantile(list(range(1, 31)), 99), 30)
self.assertRaises(ValueError, samples, malformed_log)
self.assertEqual(sorted(total_waits), [10, 10])  # (1, 9), (9, 1)
```

- [ ] Run `python3 -m unittest discover -s scripts -p test_measure_resource_discovery.py`. Verify red, then implement `quantile(values, percent)` and strict replay checks. / 先验证失败，再实现中位数与最近秩尾分位。 Sum only disjoint registry waits per sample. / 树锁单列。
- [ ] Report pooled and per-round p50, p95, p99, ranges, paired wins, A divided by B, counts above 2 ms, old/new mix, start skew, CPU, peak RSS, throughput over explicit intervals, allocations, requested bytes, rows and wire bytes. / 按明确计时区间报告吞吐，响应构造与最终编码分开。 Keep all reversals and exact raw logs. / 保留反向结果。
- [ ] Repeat unit tests. Pass the same prebuilt A binary twice to `--binaries` for a five-pair A/A run. Require identical summaries on replay of the same logs. / 用同一个 A 二进制跑五对，原始日志重算须与首次汇总一致。 Commit scripts and tests. / 提交脚本和测试。

### Task 4: Test B and decide whether C is warranted / 实测 B 并判断是否进入 C

**Files:** Candidate only in `src/capability/zahir_facade.rs`. Save candidate diffs under `target/evidence/`. / 仅保留有收益的生产改动。

**Interfaces:** Use the binaries and replay commands above. / 使用前述二进制和重算入口。

- [ ] On A verify `assert_eq!(absent_browser_reads, 0)` fails with one lookup in the diagnostic fixture. Capture A before editing. / 先证明缺席查询确实发生。 Build test and release binaries via `cargo test --locked -p alephcore --profile "$profile" --lib --no-run --message-format=json`. Preserve executables by arm and record flags and hashes. / 分组保留二进制、构建参数和哈希。
- [ ] Move `let source = self.browser.as_ref()?;` after the closure guard and before the lookup in `describe_browser_provider`. Repeat Tasks 1 and 2. Confirm the absent lookup disappears and mounted reads remain. / 验证缺席分支少一次锁，挂载分支不变。 Keep candidate-specific assertions out of the final regression suite if B is dropped. / 若撤回 B，同步移除专属断言。
- [ ] Prebuild both arms before timing. Build servers with `cargo build --locked --profile test -p alephcore --bin aleph-server -p aleph-webhook-provider --bin aleph-webhook-provider`. Verify each arm against its own source diff. Run `python3 scripts/measure_resource_discovery.py "$dir" --binaries "$a" "$b" --pairs "$n"` with and without `--mounted`. Alternate AB and BA, 5 warmups and 30 samples. Use 5 test pairs, 20 optimized pairs and 5 fresh optimized replication pairs for each fixture. Run at least 5 separate diagnostic pairs. / 两组各做 600 个优化样本每端，再独立复测。保留原矩阵所有对照。
- [ ] Require every optimized natural `during_write/describe` p95 pair to improve, disjoint ranges and successful replication. Reject stable regressions in p99, writer wait, total replacement, mounted or uncontended paths. / 逐对同向、范围分离、复测一致且保护项无稳定回退才保留。 Report mounted results separately. / 单列挂载结果。
- [ ] Test C only for recurring later waits in slow mounted reads plus controlled writer insertion. Copy required catalog data under a short guard and read dynamic state outside. Compare C with A and B under the same checks. Seek separate approval before major lock or snapshot changes. / 后续等待和插入交错均有证据才试 C。重大锁或快照改造另行确认。 Before reverting an unproven diff, preserve each server with its companion, lib tests, hashes and exact source diff for Task 5. Commit only a qualifying candidate after server checks. / 撤回前保留服务器及伴随程序、测试二进制、哈希和精确差异，服务复验后只提交达标候选。

### Task 5: Verify servers and publish evidence / 验证服务器并提交证据

**Files:** Create `docs/superpowers/runs/2026-12-12-zahir-discovery-lock-contention.md`. Correct `docs/reference/FEATURE_LOCATOR.md` and `docs/reference/ARCHITECTURE.md`. / 交付双语实测报告和校订后的入口。

**Interfaces:** Follow the [baseline server commands and trusted bundle layout](../runs/2026-12-12-zahir-discovery-performance.md) with private paths inside this worktree. / 使用已有真实服务器夹具和可信飞书布局。

- [ ] Compare the preserved A and candidate test servers. Run `qa/gateway_authorization.py` and `qa/gateway_network_live.py` with private evidence directories. Verify signed Feishu packaging and run both ignored Feishu groups with `ALEPH_FEISHU_7A_SERVER`. / 按失败名称核对授权、网络和飞书结果。
- [ ] Run `qa/channels/measure_channel_discovery.py` for 5 alternating pairs with 0, 1, 16, 128 instances, 20 warmups and 200 samples. Verify signed callback counts. / 核对过滤与全量发现、列表和签名回调。 Keep parsed RPC latency separate from the replacement experiment. / 不外推到千行替换。
- [ ] Repeat all baseline commands from the task on the retained tree. Compare failure names and verify withdrawal, stale claims and leases, changed scope, exhaustion, expiry, close and rollback. / 补跑生命周期与隔离测试，对照失败名称。 Recheck scripts, patch, graph scopes and independent review findings. / 复核脚本、补丁、图谱与独立审阅结果。
- [ ] Publish commands, raw paths, measurements, limits, rejected changes and net line counts. Check links and `git diff --check`. Commit by explicit paths and verify `git status -sb` plus `git diff --stat 0960cf194f...HEAD`. / 按路径提交，核实工作区、基线差异和交付边界。
