# Zahir 发现与同 ID 替换的读锁竞争 / Read contention during same-ID replacement

## 中文启动提示词

使用 poteto-mode。先用自己的话重述目标和待验证的问题，再从当前本地 main 开始实施。记录实际 SHA 和工作区状态，在项目内创建独立工作树 `.worktrees/zahir-discovery-locks` 和分支 `codex/zahir-discovery-locks`。若已占用，使用新后缀。保留现有工作树和证据，所有修改和构建留在新工作树。阅读下方资料，先用 Graphify 刷新相关范围。只在独立审阅或真正并行的任务上使用子代理，主代理负责复验。

**目标是降低真实并发发现的长尾，同时保护写入和语义。** 解释一次 `capabilities.describe` 与 1,000 个同 ID Resource 批量替换并发时，哪些读取会阻塞、各自等待多久、哪些改动能降低总等待。用实测决定是否值得合并读取，允许结论为保留现状。100 倍提速和代码减半是愿景，按实测报告净变化。

### 已知证据与待验证假设

[第二轮报告](../runs/2026-12-12-zahir-wire-and-replacement.md) 的优化探针中，首次读锁 p95 从 2.291 降至 1.866 ms，扫描读锁 p95 从 42 ns 升至 1.683 ms。逐样本合计的 p95 从 2.291 到 2.183 ms。无插桩并发读 p95 在首组变差，复测和扩展组改善。128 个 Channel 的真实往返区间重叠。历史数据产生于合并提交 `945bb22f62` 之前，主线随后集成了 Auto 模式。请在当前代码重新建立基线。

在上轮默认目录中，非成员路径先通过 `describe_browser_provider` 调用 `ProviderRegistry::entry`，稍后经 `describe_owned_resources` 调用 `map_entries`。浏览器来源缺席时仍可能先取锁。Voice、Sandbox、调用者身份和挂载状态都会影响路径。按实际调用点、次数和顺序记录事件，勿把所有 `entry` 等同于浏览器查询。检验竞争是否转移到了其他调用点，以及线程调度是否改变慢样本比例。

### 执行顺序

1. 运行下方检查和原始探针。先记录假设、成功标准和停止条件，再实施候选。分开无插桩计时、单独诊断构建和真实服务器。原诊断补丁仅用于一次性副本，先检查适用性。保留原自然竞争矩阵及日志格式。
2. 用仅测试可见的同步点、线程和有界等待固定下列三种交错。通过事件断言实际顺序，超时解除等待并让测试失败。禁止靠 sleep、日志打印顺序或一次屏障推断获锁顺序。单独记录强制暂停和调度耗时，受控实验用于归因，端到端结论来自自然竞争复测。
3. 先写行为测试，再比较 A 当前实现、B 浏览器来源缺席时提前返回。分别覆盖浏览器缺席、已挂载且可见、已挂载但作用域不匹配。若 B 只消掉首次等待，检查扫描和写者代价。只有证据仍指向重复取锁时，再试 C 在一次短读锁中取得必要目录数据，锁外读取动态状态。若候选移除某个同步点，使用等价请求边界并记录不可达的交错。重大快照或锁架构变化先展示证据并确认。
4. 逐样本记录各次读锁的请求、取得和释放、写者等待与持锁、目录扫描、响应构造、最终序列化和注册版本。只在同一样本内合计互不重叠的等待，再取分位数。报告分配次数、请求字节、CPU、峰值内存、读写吞吐及检查条目、响应行数和字节数。对照零写入、双读和同 ID 替换，保留全量、少量、零命中及 Channel 对照。
5. 相同机器、构建、输入和并发度下先编译再交替运行独立进程。每轮每项预热 5 次、采样 30 次，test 与优化构建分别至少 5 对 AB/BA。优化构建的关键并发组至少 20 对，每端至少 600 样本。报告 p50、p95、p99、逐轮范围、胜出对数、旧值除以新值和超过 2 ms 的样本数。真实 Gateway 沿用既有夹具和口径，单列 RPC 往返。保留所有反向结果。
6. 以优化构建自然竞争的读取 p95 为主指标。各对同向、各轮 p95 范围分离且独立复测一致，读 p99、写等待、替换总耗时及无竞争路径无稳定回退，才声称长尾改善。明确报告样本量对尾部分位数的限制。若波动覆盖收益或仅移动等待，撤掉无收益的生产改动，保留可复跑实验与结论。
7. 复跑相关测试、接线审计和真实授权、网络、Channel、飞书夹具，按失败名称对照本轮基线。保留 Rust Core 的授权与状态权威、现有 Capability 契约、模式、路由和 Harness。核验角色、可见域、namespace、facet、排序、schema 指纹、动态状态、原 cursor、撤回、旧 claim 和租约、跨域替换、版本耗尽、关闭与冲突回滚。并发只允许相邻完整旧批或新批，写后须读到新批，禁止跨调用者复用授权结果或跨 await 持有同步锁。
8. 提交最小有依据的改动、自动回归、可复跑脚本和双语实测报告。校订 FEATURE_LOCATOR 与相关 reference，刷新相关图谱。汇报原始证据位置、限制、净代码变化、提交和工作区状态。未经要求不合并、不推送。

### 受控交错 / Controlled interleavings

| 场景 / Case | 必须确认的事件顺序 / Required event order |
|---|---|
| 写者先到 / Writer first | 写者持有目录写锁 → 读者尝试首次取锁 → 写者完成替换并释放。 / Writer holds the registry lock → reader attempts its first acquisition → writer commits and releases. |
| 读者先到 / Reader first | 读者持有扫描读锁 → 写者尝试替换 → 读者释放 → 写者提交。 / Reader holds the scan lock → writer attempts replacement → reader releases → writer commits. |
| 两次读取之间 / Between reads | 读者释放首次读锁 → 写者取得写锁 → 读者尝试扫描 → 写者提交并释放。 / Reader releases the first guard → writer acquires → reader attempts the scan → writer commits and releases. |

## English launch prompt

Use poteto-mode. Restate the objective and open question before starting. Record the current local main SHA and status. Create a fresh branch `codex/zahir-discovery-locks` in `.worktrees/zahir-discovery-locks` under this repository, adding a suffix if occupied. Preserve other worktrees and evidence. Keep all changes and builds isolated. Refresh the relevant Graphify scope first. Use subagents for independent review or genuinely parallel work and verify their results.

Determine whether fewer registry reads can reliably lower concurrent discovery tail latency during replacement of 1,000 identical Resource IDs without harming writers or changing semantics. Treat the [previous measurements](../runs/2026-12-12-zahir-wire-and-replacement.md) as historical. They predate integration of Auto mode in `945bb22f62`. A shorter first wait coincided with a longer scan wait and inconsistent uninstrumented p95. Rebuild the baseline. Identify every acquisition by call site and sequence. Voice, browser, Sandbox, mount state and caller identity can change that sequence.

1. Run the checks below. Set the hypothesis, decision rule and stop conditions before changing production code. Separate diagnostic builds, uninstrumented timings and server runs. Check the diagnostic patch in a disposable copy. Preserve the existing natural race probe and log format.
2. Force the three interleavings in the table using test-only synchronization and bounded waits. Assert event order, release peers and fail on timeout. Sleeps, log order and a single barrier cannot prove acquisition order. Measure artificial pauses separately. Use controlled schedules for attribution and natural races for performance claims.
3. Write behavioral tests first. Compare A current code and B checking for a browser source before the registry lookup. Exercise absent, present and visible, and present but out-of-scope browsers. Check both reads and writer costs. If evidence still implicates repeated locking, try C copying only necessary catalog data during a short shared read, with dynamic status outside the guard. Record unreachable interleavings and compare equivalent request boundaries. Present evidence and get approval before major snapshot or locking changes.
4. Record read and write request, acquisition and release times, scans, response construction, final serialization and revisions. Sum disjoint waits per sample before computing percentiles. Report allocations, requested bytes, CPU, peak memory, throughput, inspected entries, rows and bytes. Include single reads, two readers, replacements, dense, sparse, empty and Channel cases.
5. Prebuild matched arms and alternate AB/BA processes. Use five warmups and 30 samples per case per round. Run at least five pairs per profile and at least 20 optimized pairs for the key race, 600 samples per arm. Report p50/p95/p99, ranges, wins, A/B ratios and counts above 2 ms. Measure real Gateway round trips separately. Retain contrary results.
6. The primary metric is optimized natural-race read p95. Require consistent pair direction, disjoint round p95 ranges, independent replication and no stable regression in read p99, writer wait, replacement or uncontended paths. Explain sample-size limits. If noise covers the gain or waits merely move, remove unhelpful production changes and retain the experiment. Treat 100× and half the code as aspirations.
7. Preserve Core authority, Capability contracts, modes, routing and Harness. Test roles, visibility, namespace, facets, ordering, fingerprints, status, cursors, withdrawal, stale claims and leases, scope changes, exhaustion, closure and rollback. Concurrent readers see a complete adjacent revision and fresh results after publication. Keep authorization per caller and synchronous locks out of awaits. Repeat focused tests, wiring audit and real authorization, network, Channel and Feishu fixtures. Compare failure names against the new baseline.
8. Commit minimal supported changes, regression tests, reproducible scripts and a bilingual report. Review the feature locator and reference docs, refresh the graph and report raw evidence, limitations, net lines, commits and status. Leave merging and pushing for explicit instructions.

## 入口 / Entry points

- [子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [架构 / Architecture](../../reference/ARCHITECTURE.md)
- [首轮基准与真实夹具 / Baseline and fixtures](../runs/2026-12-12-zahir-discovery-performance.md) · [第二轮读写证据 / Lock evidence](../runs/2026-12-12-zahir-wire-and-replacement.md)
- [describe_mounted](../../../src/gateway/handlers/capabilities.rs) → [ZahirFacade](../../../src/capability/zahir_facade.rs) · [ProjectionHost](../../../src/capability/projection_host.rs) → [ProviderRegistry](../../../src/capability/provider_registry.rs) · [OwnershipTree](../../../src/capability/ownership.rs)
- [原始探针 / Lifecycle probe](../../../src/gateway/handlers/capabilities/resource_probe.rs) · [并发矩阵 / Concurrency matrix](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) · [交替测量 / Paired driver](../../../scripts/measure_resource_discovery.py) · [独立插桩 / Diagnostic patch](../../../scripts/resource_discovery_trace.patch)

## 起跑检查 / Baseline checks

从新工作树根目录运行。真实服务器、伴随程序和飞书可信安装的准备步骤见实测报告。 / Run in the new worktree. See the reports for the server, companion and disposable trusted Feishu installation.

```bash
export CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432
git apply --check scripts/resource_discovery_trace.patch
cargo test --locked -p alephcore --lib -- resource_timings discovery_matrix --ignored --nocapture --test-threads=1
cargo test --locked -p alephcore --lib -- capability::zahir_facade capability::ownership capability::provider_registry capability::projection_host gateway::handlers::capabilities gateway::channel_registry search::handle capability::mode:: --test-threads=1
cargo test --locked -p alephcore --example zahir_projection_probe
python3 scripts/capability_wiring_audit.py
```
