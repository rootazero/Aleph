# Zahir Atomic Publication Implementation Plan / 原子发布实施计划

> **For agentic workers** — Use superpowers:executing-plans for the single-writer implementation with independent reviews. Steps use checkbox syntax. / 单写者执行，独立审阅。

**Goal / 目标** — Determine whether removing duplicate checks reduces both discovery tails under 1,000-row replacement. / 验证消除重复检查能否同时缩短千行发布的两项读尾延迟。

**Architecture / 架构** — Keep Rust Core authoritative. Compare two private changes separately against A. Keep instrumentation in disposable exports. / 保留 Core 权威，两候选分别对比 A，只在导出副本插桩。

**Tech stack / 工具** — Locked Cargo, Python 3, macOS sample, Graphify.

**Spec / 已批准设计** — [93ec95e025](../specs/2026-12-13-zahir-atomic-publication-design.md) and [full matrix / 全部判据](../prompts/2026-12-13-zahir-atomic-publication.md).

## Global Constraints / 约束

- Work only on `codex/zahir-atomic-publication`, A production source `f43154b5c93a`. Keep both pinned submodules and the documented flags. No merge or push. / 仅本分支，锁定依赖与资源，不合并推送。
- No change to lock order, snapshots, authority, publication or external contracts. Never queue cleanup. / 保持锁序、快照、授权、发布协议和对外契约，清理计入调用。
- Preserve logs, exits, SHA-256, rejected patches and negative controls in `target/evidence/`. Use isolated homes. / 保存原始证据与撤回差异，隔离测试目录。

## Review Focus / 审阅重点

1. Total RACE loss must fail fresh capture. / 整组缺失必须拒绝。
2. Staggered calls can exceed either individual duration. / 错峰调用窗口必须覆盖两端。
3. A later conflicting scope must leave earlier rows intact. / 批末冲突必须整批回滚。
4. An old token cannot withdraw a renewed same-ID binding. / 同名重发后旧令牌失效。
5. A client may see a complete old batch after publication. / 发布后才返回的旧读须为完整旧批。

---

### Task 1 · Reject impossible records / 拒绝错误日志

Files / 文件 — `scripts/test_measure_resource_discovery.py`, `scripts/measure_resource_discovery.py`, `scripts/analyze_resource_contention.py`.

- [ ] Extend `test_modern_matrix_requires_real_cleanup` with the 30→18 ns window, 10→1 ns describe and no RACE mutants. Assert `ValueError` and require `DISCOVERY,dense,5,999` in the bad row message. / 加入三项时间反例及错误定位断言。
- [ ] Run `python3 -m unittest discover -s scripts -p test_measure_resource_discovery.py` and record failures. / 先记录失败。
- [ ] Add keyword `legacy=False` to `parse_matrix(path, text, mounted, diagnostic, *, legacy=False)`, `samples` and `diagnostics`. Permit explicit `--legacy` only on replay. Validate `max(end)-min(start) <= window` and each nested span against its enclosing measurement, including encode. / 旧格式显式开启，逐样本检查内外计时边界。
- [ ] Rerun the suite and replay all eight A series using `PYTHONPATH=scripts python3 target/evidence/check-aa.py release diag test debug-diag`. Require unchanged valid distributions. Commit only the three files. / 验证合法分布不变，独立提交。

### Task 2 · Establish controls / 确定对照

Files / 文件 — `scripts/resource_discovery_trace.patch`, `scripts/resource_discovery_contention.rs`, `src/capability/provider_registry.rs`, `src/search/handle.rs`, `qa/channels/measure_channel_discovery.py`, `target/evidence/`.

- [ ] Add or reuse tests for mixed replacement and scope conflict. Assert unchanged revision, no callback or notification, unchanged first binding on failure, surviving new binding after stale withdrawal. Run the missing-conflict and lost-overwrite mutants separately and require each to fail its assertion. / 混合替换、批末冲突和陈旧撤回，分别验证两个变异失败。
- [ ] Use an isolated Search test to compare two fresh facades' leases, local withdrawal and renewal. Retain the issuer test and report any baseline issue independently. / 区分内部租约与绑定令牌，单列既有问题。
- [ ] Move the diagnostic commit boundary before generation mutation. In counting exports record secondary insertions and directory reverse lookups. Check `git apply --check scripts/resource_discovery_trace.patch`, controller tests and `controlled_discovery` for both directories. Demand 1,000 operations each on A and show the zero-operation checks fail. / 校准首次写入，计数负对照及六种强制交错。
- [ ] Preserve a repeatable live Search fixture using `config.patch` and `capabilities.describe`. Require identical normalized payloads and ordered IDs, one revision per read, fresh post-read and bounding intervals per design. / 保留实服脚本和版本证据。
- [ ] Commit reusable tests and diagnostics. Pin common A before candidate export. / 提交共用工具和测试，冻结 A。

### Task 3 · Independent candidates / 独立候选

Files / 文件 — `src/capability/ownership.rs`, `src/capability/provider_registry.rs`, matching export patches under `target/evidence/`.

- [ ] B only. Derive unique Resource keys from `&HashMap<CapabilityId, OwnedResource>` via a crate-private view. Keep `replace_source_bindings_checked` general input checked. Collect validated Resource entries in a vector, share counter checks and commit. Require secondary insertions zero and reverse lookups 1,000. / B 从私有映射产生树键，连续存放，复用提交逻辑。
- [ ] C only from A. Carry `(&RegistrationToken, bool)` in retiring values, mark matches on lookup, pass every token and remove only unmarked IDs. Require reverse lookups zero and secondary insertions 1,000. / C 在目录首次查找标记，向树传全量令牌。
- [ ] For each export run the brief's focused commands, controller and Search tests. Confirm failure precedence, counters, claims, callbacks and last release. Archive source diff, corresponding trace patch and build command. Never combine B and C. / 每个副本独立验收与存档，不叠加候选。

### Task 4 · Measure and decide / 测量与裁决

Files / 文件 — `scripts/measure_resource_discovery.py`, `scripts/analyze_resource_contention.py`, `qa/channels/measure_channel_discovery.py`, `target/evidence/`.

- [ ] Finish all builds. Run both drivers with `--binaries A X`, with and without `--mounted`, alternating AX/XA. Per directory use five test and five optimized diagnostic pairs, then 20 optimized plain and five fresh pairs. Keep 5+30 per case. / 两目录完整配对，监测编译干扰。
- [ ] Rerank D−O and D−W. Report all controls, allocation/free bytes and counts, CPU, RSS, waits, residual and release uncertainty, role rates, revisions and thresholds from the spec. Require every default rank 29 and 30 to win with disjoint ranges in both series and stable hold p95. Reject any semantic fault, cost shift, symmetric regression or unstable gain. / 按设计逐轮裁决，原始权重不变。
- [ ] Run authenticated server tests and trusted Feishu staging per brief. Alternate five pairs per 0/1/16/128, reverse another five at 16, 20+200 per case. Verify signatures and cleanup. Report Search round trips separately. / 实服兼容性与 Search 重叠分列。
- [ ] Run both full library configurations, Core checks, wiring audit and Python suite on final source. Compare complete failure names. Retain only qualified changes. / 对比完整失败名，撤回不合格候选。

### Task 5 · Evidence and review / 证据与审阅

Files / 文件 — `docs/superpowers/runs/YYYY-MM-DD-zahir-atomic-publication.md`, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/ARCHITECTURE.md`, relevant test and tool files above.

- [ ] Request independent transaction and measurement reviews against the actual diff and raw logs. Verify findings and add failing controls for confirmed errors. / 独立审阅后复核反例。
- [ ] Write the dated bilingual report and correct reference links. Refresh Graphify for `src/capability`, `src/gateway/handlers`, `src/search`. Recheck evidence hashes, `git diff --check` and per-category `git diff --numstat f43154b5c93a`. Commit by path and verify a clean local branch. / 按交付日期记录数据、差异与限制，只提交本地分支。
