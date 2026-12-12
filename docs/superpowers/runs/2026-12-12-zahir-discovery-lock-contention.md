# Zahir 第三轮：同 ID 批量替换期间的发现延迟 / Discovery latency during same-ID replacement

**保留 A。** B 在浏览器缺席时省一次读锁，但默认 p95 在 20 对中仅胜 9 对，复测胜 2/5。C 合并目录读取后，挂载场景少了许多超过 2 ms 的请求，但默认 p95 从 1.036 升至 2.473 ms，复测也从 1.039 升至 2.306 ms。C 在挂载对照中让写者更常等待。两个候选均未达到预先规定的保留条件，最终生产代码零改动。

**Keep A.** Skipping an absent browser saved a lock but won only 9/20 default p95 pairs and 2/5 on replication. One combined read reduced the mounted count above 2 ms, but default p95 rose in both A/C runs and mounted writers waited more often. Neither candidate met the predeclared retention criteria. No production diff remains.

## 优化构建，自然竞争 / Optimized natural contention

每格按 p50、p95、p99 排列，单位 ms。胜数按三个分位分别统计。每个主组 20 对，复测组 5 对。读为 `describe`，写为 `replace`。A/B、A/C 与 B/C 是三次独立的交替实验，各自使用同一批预编译程序，不能把不同时段的基线相除。

Cells show p50, p95 and p99 in ms, with wins per quantile. Main groups use 20 pairs and repeats five. Read is `describe` and write is `replace`. AB, AC and BC are independent paired experiments with the same prebuilt binaries. Compare only within a row.

| 对照 / Arms | 组 / Group | 指标 / Metric | 前 / First p50·95·99 (ms) | 后 / Second p50·95·99 | p95 逐轮范围 / Ranges | p95 比值 / Ratio | 胜 / Wins 50·95·99 | >2 ms |
|---|---|---|---:|---:|---:|---:|---:|---:|
| AB | default | describe | 0.946·0.996·1.273 | 0.940·0.997·1.145 | 0.970–4.833 → 0.951–2.300 | 0.99845 | 13·9·11 | 6/6 |
| AB | default | replace | 1.574·1.786·2.194 | 1.559·1.771·2.144 | 1.606–2.587 → 1.626–2.405 | 1.00835 | 11·10·11 | 9/13 |
| AB | default | serialize | 0.295·0.314·0.324 | 0.295·0.315·0.331 | 0.303–0.369 → 0.304–0.345 | 0.99682 | 10·11·10 | 0/0 |
| AB | mounted | describe | 2.300·2.570·3.147 | 2.291·2.527·2.800 | 2.357–4.158 → 2.360–3.124 | 1.01695 | 11·13·10 | 598/599 |
| AB | mounted | replace | 1.339·1.542·2.174 | 1.334·1.538·1.698 | 1.384–3.213 → 1.387–1.853 | 1.00295 | 11·11·8 | 9/0 |
| AB | mounted | serialize | 0.296·0.324·0.342 | 0.296·0.321·0.334 | 0.304–0.350 → 0.304–0.346 | 1.00752 | 11·11·13 | 0/0 |
| AB | repeat | describe | 0.946·0.980·0.996 | 0.945·1.037·2.725 | 0.967–0.996 → 0.975–2.725 | 0.94429 | 2·2·3 | 1/5 |
| AB | repeat | replace | 1.560·1.685·1.735 | 1.556·1.850·2.558 | 1.675–1.720 → 1.644–2.558 | 0.91122 | 3·3·3 | 0/2 |
| AB | repeat | serialize | 0.292·0.310·0.312 | 0.294·0.320·0.545 | 0.302–0.311 → 0.301–0.545 | 0.97068 | 2·3·1 | 0/0 |
| AB | repeat-mounted | describe | 2.297·2.549·3.155 | 2.305·2.547·3.071 | 2.435–3.155 → 2.391–3.071 | 1.00069 | 2·4·2 | 150/150 |
| AB | repeat-mounted | replace | 1.334·1.576·2.082 | 1.345·1.559·2.400 | 1.434–2.082 → 1.422–2.400 | 1.01112 | 4·1·2 | 2/3 |
| AB | repeat-mounted | serialize | 0.298·0.325·0.349 | 0.296·0.321·0.338 | 0.312–0.344 → 0.311–0.338 | 1.01193 | 3·3·2 | 0/0 |
| AC | default | describe | 0.964·1.036·2.360 | 0.967·2.473·2.740 | 0.984–2.572 → 1.007–3.155 | 0.41906 | 10·3·3 | 11/77 |
| AC | default | replace | 1.640·1.888·2.468 | 1.629·1.865·2.073 | 1.750–3.019 → 1.718–2.130 | 1.01229 | 11·11·10 | 15/10 |
| AC | default | serialize | 0.302·0.324·0.337 | 0.327·0.350·0.363 | 0.313–0.337 → 0.337–0.377 | 0.92403 | 0·0·2 | 0/0 |
| AC | mounted | describe | 2.558·3.957·4.448 | 1.074·3.811·4.387 | 2.557–5.671 → 1.137–5.619 | 1.03833 | 16·18·17 | 598/208 |
| AC | mounted | replace | 1.557·2.618·3.073 | 1.763·2.697·3.057 | 1.538–3.996 → 1.712–3.840 | 0.97075 | 4·7·9 | 146/177 |
| AC | mounted | serialize | 0.316·0.388·0.432 | 0.347·0.406·0.448 | 0.322–1.149 → 0.357–0.456 | 0.9565 | 1·3·5 | 1/0 |
| AC | repeat | describe | 0.959·1.039·2.268 | 0.968·2.306·2.575 | 0.990–1.117 → 2.258–2.442 | 0.45077 | 1·0·0 | 3/14 |
| AC | repeat | replace | 1.678·1.923·2.181 | 1.704·2.117·2.673 | 1.768–2.181 → 1.823–2.673 | 0.90826 | 1·2·2 | 4/13 |
| AC | repeat | serialize | 0.302·0.322·0.337 | 0.329·0.360·0.387 | 0.315–0.327 → 0.351–0.387 | 0.89642 | 0·0·0 | 0/0 |
| AC | repeat-mounted | describe | 2.412·2.691·2.873 | 1.020·2.473·2.575 | 2.591–2.774 → 1.082–2.530 | 1.08797 | 5·5·5 | 150/19 |
| AC | repeat-mounted | replace | 1.439·1.683·1.822 | 1.683·1.902·2.001 | 1.599–1.765 → 1.786–1.955 | 0.88496 | 0·0·1 | 1/2 |
| AC | repeat-mounted | serialize | 0.304·0.328·0.346 | 0.337·0.364·0.393 | 0.321–0.343 → 0.359–0.393 | 0.89914 | 0·0·0 | 0/0 |
| BC | default | describe | 0.961·1.213·3.086 | 0.970·2.368·2.727 | 0.994–3.812 → 1.005–2.877 | 0.51222 | 6·4·5 | 17/66 |
| BC | default | replace | 1.686·2.157·2.738 | 1.679·1.987·2.319 | 1.758–2.825 → 1.758–3.356 | 1.08554 | 10·12·10 | 42/28 |
| BC | default | serialize | 0.304·0.331·0.363 | 0.331·0.356·0.383 | 0.312–0.372 → 0.335–0.412 | 0.92981 | 0·3·3 | 0/0 |
| BC | mounted | describe | 2.339·2.629·2.808 | 1.015·2.643·3.311 | 2.460–3.714 → 1.054–3.660 | 0.99456 | 20·13·13 | 600/91 |
| BC | mounted | replace | 1.382·1.619·1.764 | 1.674·2.193·2.660 | 1.495–2.414 → 1.718–6.593 | 0.73843 | 0·0·0 | 3/55 |
| BC | mounted | serialize | 0.296·0.327·0.339 | 0.334·0.368·0.400 | 0.306–0.342 → 0.345–1.793 | 0.88797 | 0·0·0 | 0/1 |
| BC | repeat | describe | 0.974·2.538·3.606 | 0.983·3.123·3.464 | 0.988–3.498 → 2.272–3.464 | 0.81272 | 2·1·1 | 9/30 |
| BC | repeat | replace | 1.773·2.613·5.240 | 1.694·2.314·2.474 | 1.745–5.240 → 1.856–2.430 | 1.12916 | 4·2·2 | 41/27 |
| BC | repeat | serialize | 0.307·0.351·0.378 | 0.330·0.371·0.416 | 0.316–0.367 → 0.350–0.416 | 0.94679 | 0·0·1 | 1/0 |
| BC | repeat-mounted | describe | 2.410·2.724·3.334 | 1.030·2.475·2.651 | 2.640–3.334 → 1.082–2.566 | 1.1007 | 5·5·5 | 150/26 |
| BC | repeat-mounted | replace | 1.436·1.706·1.870 | 1.698·1.878·2.036 | 1.660–1.779 → 1.805–2.036 | 0.90854 | 0·0·1 | 1/2 |
| BC | repeat-mounted | serialize | 0.301·0.336·0.348 | 0.339·0.363·0.382 | 0.328–0.348 → 0.351–0.366 | 0.92478 | 0·0·0 | 0/0 |

挂载 A/C 的读 p95 首组胜 18/20，复测胜 5/5。首组 C 最慢轮 5.619 ms 仍高于 A 最快轮 2.557 ms。B/C 直接对照的挂载读 p50 在首组和复测均逐对变快且范围分离，写 p50 逐对变慢且范围分离。写 p95 在 25 对中 C 一次也没赢。首组读 p95 与 p99 合并后均反向，复测则都改善。这是用写入成本换取更早完成的读取，未证明尾延迟稳定改善。

Mounted A/C read p95 won 18/20 then 5/5, but C's worst main round still exceeded A's best. In the direct mounted B/C comparison read medians improved with disjoint ranges in both runs while write medians regressed under the same rule. C won zero of 25 write p95 pairs. Pooled read p95 and p99 were worse in the main B/C run and better on replication. The data show a read/write trade-off without a reliable tail improvement.

无竞争小目录也有反向证据。单行发现 p50 在 A/B 从 1,250 降至 1,167 ns。A/C 的 1、2 行分别从 1,291 到 1,750 ns、2,292 到 2,833 ns，复测仍分离。默认组替换期间的最终编码 p95 从 323,834 到 350,458 ns，复测从 322,375 到 359,625 ns。首组 A 上界 337,250 ns，C 下界 337,375 ns，边界只差 125 ns。编码代码未变，不能把变化归因于某条编码指令。

In the uncontended one-row probe B cut the median from 1,250 to 1,167 ns. C regressed on both one and two rows, with separation again on replication. Final encoding p95 during default replacement also rose in both A/C runs, with only 125 ns between main round ranges. Encoding logic did not change. The observations cannot isolate an instruction-level cause.

## 判定方法 / How to read the measurements

起点为本地干净的 `main`（`0960cf194ff23aea4e22b85c6cd7711fa5f35f82`）。[第一轮](2026-12-12-zahir-discovery-performance.md)拆开了目录准备与编码，[第二轮](2026-12-12-zahir-wire-and-replacement.md)发现首次等待下降、扫描等待上升。本轮按[事先约定](../specs/2026-12-12-zahir-discovery-lock-contention-design.md)重新建基线。主要判据是默认目录中千行同 ID 替换期间，优化构建自然竞争的发现 p95。候选须每对都更快，最慢一轮 p95 仍低于对照最快一轮，且独立复测通过。对 p99、写锁等待、替换总耗时与无竞争路径按相同原则检查反向变化。挂载目录单列。

The checkout started at clean local main above. The first run separated discovery from encoding. The second suggested that waiting shifted to the scan. The predeclared primary outcome was optimized p95 through response construction during a concurrent replacement of 1,000 identical IDs in the default fixture. Require every pair to improve, disjoint round ranges and fresh replication. Check the reverse for p99, writer wait, total replacement and uncontended paths. Judge the mounted fixture separately.

| 组 / Group | 配对 / Pairs | 每端每项 / Samples per arm per case | 边界 / Boundary |
|---|---:|---:|---|
| default, mounted | 20 | 600 | 优化、无插桩 / Optimized, uninstrumented |
| repeat, repeat-mounted | 5 | 150 | 新进程复测 / Fresh optimized replication |
| test, test-mounted | 5 | 150 | Cargo libtest，无插桩 / Uninstrumented test profile |
| diag, diag-mounted | 5 | 150 | 独立优化诊断 / Separately instrumented |
| rpc | 5 | 1,000 | 客户端到解析完成 / Client through parsing |

每轮独立进程交替 AB、BA，AC 和 BC 同理。每项先预热 5 次，保留 30 次，RPC 为 20 和 200。p50 为中位数，p95、p99 为合并原始样本的最近秩。单轮 30 次时分别为第 29 和 30 项，600 次时为第 570 和 594 项。一次停顿就能改变单轮 p99。表中“胜”为后者严格更快的对数，比值为前者除以后者，阈值为严格超过 2 ms。完整 CSV 保留每个分位的两侧范围、比值、胜数和反向结果。

Alternate prebuilt processes in both orders. Warm up 5 times and record 30 per round, or 20 and 200 for RPC. Pool raw samples for the median and nearest-rank tails. Ranks 29 and 30 of 30 make a single stall decisive for round p99. Pooled ranks are 570 and 594 of 600. Wins count pairs where the second arm was strictly faster. Ratios divide the first by the second. Counts use a strict 2 ms threshold. The CSVs retain both round ranges, ratios and wins for every quantile, including reversals.

[自然矩阵](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs)中两线程过屏障后各自计时。读者进入当前线程 Tokio runtime 后调用 `describe_mounted`，构造完成即停止，最终序列化单列。写侧记录替换调用。屏障不保证先后。原始 test 首轮并发读 p50/p95/p99 为 6.707/7.252/7.817 ms，替换为 6.640/8.778/9.011 ms，仅作起点。五对 A/A 在编译期间验证重算，p95 为 3.277/2.866 ms，后者胜 4 对，范围重叠。它不参与候选判定。

In the natural race each side times its operation after a barrier. The reader enters a current-thread Tokio runtime, measures through construction and records final serialization separately. The writer times replacement. Arrival order is unconstrained. The original test-profile round above anchors the checkout. Five A/A pairs under compiler load checked replay only. Their overlapping ranges illustrate why paired wins alone cannot determine retention.

### 读锁和版本 / Lock order and revisions

[RPC](../../../src/gateway/handlers/capabilities.rs)先取 Special 和原 cursor。Voice 弱引用可升级时查询。非成员另取 Graph、Browser 和 Sandbox，Graph 不查 ProviderRegistry。Browser 缺席时 A 仍查询，Sandbox 缺席时跳过。成员跳过后三个来源。随后[宿主](../../../src/capability/projection_host.rs)经 [Facade](../../../src/capability/zahir_facade.rs) 扫描[注册表](../../../src/capability/provider_registry.rs)。扫描期间按调用者检查可见性和所有权，锁外排序、取得动态状态并核对 Channel 代次。目录版本与 Special cursor 各有来源。

The RPC reads Special and its cursor first. Voice lookup requires a live weak reference. Non-members also request Graph, Browser and Sandbox. Graph does not take this registry lock. A looks up an absent Browser, but skips an absent Sandbox. The host then scans through the facade, checks visibility and ownership for this caller, and releases the guard before sorting and awaiting Channel state with generation checks. The registry revision and the Special cursor have distinct origins.

| 方案 / Arm | 默认 / Default | 挂载 / Mounted | 试验差异 / Experimental change |
|---|---|---|---|
| A | Browser → scan | Voice → Browser → Sandbox → scan | 原实现 / Original |
| B | scan | Voice → Browser → Sandbox → scan | 关闭检查后先查来源 / Check source after closure guard |
| C | scan | scan | 在一次读锁内取得目录所需行，锁外取动态状态 / Capture requested catalog rows under one guard and fetch live state outside |

### 受控顺序 / Controlled order

[独立补丁](../../../scripts/resource_discovery_trace.patch)和[测试控制器](../../../scripts/resource_discovery_contention.rs)只进入诊断副本。持锁方等对方在同一把锁上看到 `WouldBlock`，超时或同伴异常会取消等待。检查请求、获锁、提交和释放前后的单调时钟事件。解锁后对方可能在释放方记完时间之前就取得锁。控制器检查完整 1,000 个 ID、顺序、修订号、带版本的载荷、schema 指纹和原 cursor，写后再读全批。A/B、A/C 各五对，默认与挂载各三种顺序，共 120 次通过。

Only disposable diagnostic copies load the patch and controller. The holder waits until the peer observes `WouldBlock` on that lock. Timeout or peer failure cancels the gate. Monotonic events bracket release, so the peer may acquire before the holder records the end of release. Check every ID, order, revision, tagged payload, schema fingerprint and original cursor, then read the whole batch again after publication. Five pairs each for A/B and A/C covered both fixtures and three schedules, 120 passes.

| 受控顺序 / Forced order | 观察到的受管批次 / Owned batch | 写后 / After publication |
|---|---|---|
| 写者持锁 → 首读受阻 → 写者提交释放 / Writer holds → first read blocks → commit and release | 新 / New | 新 / New |
| 扫描持锁 → 写者受阻 → 读者释放 → 提交 / Scan holds → write blocks → reader releases → commit | 旧 / Old | 新 / New |
| 最后单项查询释放 → 写者持锁 → 扫描受阻 → 提交释放 / Last lookup releases → writer holds → scan blocks → commit and release | 新 / New | 新 / New |

第三行适用于默认 A 与挂载 A/B。默认 B 与两种 C 都只有扫描，第三行替换为请求进入后、扫描前放行写者。以下为挂载目录 5 次中位数，单位 µs。两组控制实验均与编译重叠，仅用于顺序验证。暂停包含同步开销，调度间隔给出释放完成后到对方获锁的非负下界，启动差为读者减写者。原始前后边界在 `forced{,-c}/*.out`。

The third row applies to default A and mounted A/B. Default B and both C fixtures admit the writer between request entry and the only scan. Mounted medians below use five observations in µs. These forced trials ran alongside compilation and establish order only. Pauses include synchronization. The scheduling gap is the nonnegative lower bound from release completion to peer acquisition. Start skew subtracts writer start from reader start. Raw release brackets are in the forced logs.

| 组 / Pair | 实现 / Arm | 顺序 / Order | 持锁方暂停 / Holder pause | 对方暂停 / Peer pause | 调度下界 / Gap | 启动差 / Skew |
|---|---|---|---:|---:|---:|---:|
| AB | A | Between | 102.92 | 11.62 | 2.88 | 13.08 |
| AB | B | Between | 105.83 | 9.92 | 5.75 | 14.04 |
| AB | A | ReaderFirst | 10.79 | 115.33 | 2.75 | 14.12 |
| AB | B | ReaderFirst | 11.0 | 108.75 | 5.92 | 17.04 |
| AB | A | WriterFirst | 24.71 | 2.46 | 6.88 | 14.75 |
| AB | B | WriterFirst | 31.25 | 2.92 | 2.5 | 10.33 |
| AC | A | Between | 300.62 | 28.67 | 8.88 | 43.33 |
| AC | C | Before scan | 81.38 | 17.79 | 6.17 | 25.17 |
| AC | A | ReaderFirst | 26.0 | 296.33 | 30.29 | 25.5 |
| AC | C | ReaderFirst | 29.42 | 102.54 | 95.38 | 25.67 |
| AC | A | WriterFirst | 64.67 | 5.58 | 10.79 | 27.54 |
| AC | C | WriterFirst | 56.54 | 3.92 | 25.08 | 25.62 |

### 自然样本中的等待 / Natural wait attribution

单位 µs，每端 150 次，按 p50·p95·p99。旧批列为扫描读到紧邻旧版本的次数，余下均读到新批。首次与实际来源列重叠。每次先加总同线程互不重叠的请求至获锁时长，再计算分位。持锁计至释放前，树锁另计。缺席的锁以横杠表示。

Times are µs, p50·p95·p99 over 150 samples per arm. Old counts scans of the immediately previous revision. The rest observed the new batch. First overlaps its source column. Sum disjoint request-to-acquisition intervals within each sample before taking quantiles. Hold ends immediately before release. Tree locks are separate. A dash means no acquisition.

| 配对 / Pair | 目录 / Fixture | 实现 / Arm | 读次数 / Reads | 旧批 / Old | 首次 / First | Voice | Browser | Sandbox | Scan | 总等待 / Sum | 写等待 / Writer wait | 写持锁 / Held |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| AB | diag | A | 2 | 131 | 0.042·1351.71·1815.88 | — | 0.042·1351.71·1815.88 | — | 0.042·0.084·1384.58 | 0.124·1384.62·1815.96 | 394.25·447.83·520.62 | 1397.17·1794.42·1938.17 |
| AB | diag | B | 1 | 148 | 0.042·0.083·1326.21 | — | — | — | 0.042·0.083·1326.21 | 0.042·0.083·1326.21 | 398.50·447.46·485.21 | 1358.13·1597.42·1745.46 |
| AB | diag-mounted | A | 4 | 0 | 0.042·1288.33·1343.75 | 0.042·1288.33·1343.75 | 1310.85·1473.25·2043.75 | 0.042·0.083·0.084 | 0.042·0.042·0.083 | 1314.46·1473.42·2043.88 | 0.083·0.167·0.375 | 1328.79·1490.17·2057.96 |
| AB | diag-mounted | B | 4 | 2 | 0.042·1459.08·1792.88 | 0.042·1459.08·1792.88 | 1303.10·1549.62·1811.88 | 0.042·0.083·0.084 | 0.042·0.042·0.084 | 1316.73·1624.71·1896.88 | 0.083·0.250·1990.08 | 1336.63·1731.67·2426.79 |
| AC | diag | A | 2 | 126 | 0.042·1653.38·1785.83 | — | 0.042·1653.38·1785.83 | — | 0.042·0.084·1679.46 | 0.124·1695.83·1818.75 | 403.44·459.92·830.67 | 1513.79·2051.83·2839.54 |
| AC | diag | C | 1 | 127 | 0.042·1507.58·2451.46 | — | — | — | 0.042·1507.58·2451.46 | 0.042·1507.58·2451.46 | 403.44·447.83·568.29 | 1488.69·2085.58·2808.92 |
| AC | diag-mounted | A | 4 | 0 | 0.042·1447.88·1556.83 | 0.042·1447.88·1556.83 | 1405.35·1607.92·1703.25 | 0.042·0.083·0.084 | 0.042·0.083·0.084 | 1415.29·1608.09·1703.42 | 0.083·0.125·0.541 | 1430.90·1621.83·1720.50 |
| AC | diag-mounted | C | 1 | 127 | 0.042·1495.58·1630.29 | — | — | — | 0.042·1495.58·1630.29 | 0.042·1495.58·1630.29 | 406.21·459.67·582.79 | 1481.44·1807.12·2021.83 |
| BC | diag | B | 1 | 138 | 0.042·1843.54·2516.12 | — | — | — | 0.042·1843.54·2516.12 | 0.042·1843.54·2516.12 | 429.56·591.12·752.54 | 1903.31·2438.08·2847.17 |
| BC | diag | C | 1 | 75 | 698.27·2626.67·3416.17 | — | — | — | 698.27·2626.67·3416.17 | 698.27·2626.67·3416.17 | 188.92·514.62·589.42 | 1965.75·2764.50·3400.42 |
| BC | diag-mounted | B | 4 | 2 | 0.042·1750.79·2243.04 | 0.042·1750.79·2243.04 | 1407.56·1966.33·2699.17 | 0.042·0.084·0.084 | 0.042·0.042·0.084 | 1455.96·2129.21·2744.83 | 0.083·0.167·0.834 | 1482.21·2211.58·2830.12 |
| BC | diag-mounted | C | 1 | 103 | 0.062·2202.08·2599.25 | — | — | — | 0.062·2202.08·2599.25 | 0.062·2202.08·2599.25 | 397.52·445.62·505.08 | 1538.96·2307.12·2596.58 |

以 100 µs 为慢等待分组阈值，A/B 默认 A 有 14 次 Browser、5 次扫描，B 有 2 次扫描。挂载 A 有 9 次 Voice、141 次 Browser。挂载 B 有 15 次 Voice、133 次 Browser。A、B 在每轮两个最慢请求中分别有 10/10、9/10 次在 Voice 与 Browser 之间换版，覆盖五轮，满足尝试 C 的条件。没有一个请求同时出现两次超过 100 µs 的等待。

Using 100 µs to group slow waits, default A had 14 at Browser and five at scan, B two at scan. Mounted A had nine at Voice and 141 at Browser, B 15 and 133. Among each round's two slowest mounted reads, 10/10 A and 9/10 B crossed revisions between Voice and Browser across all five rounds. This triggered C. No request in these A/B samples waited over 100 µs twice.

具体样本见 `pairs/diag-mounted/1-a.log` 第 5 号。Voice 读版本 10，等待 42 ns。写者于 215,453,208 ns 获锁，216,832,791 ns 提交。Browser 在 215,479,958 ns 请求，216,843,916 ns 获锁，等了 1,363,958 ns。Browser、Sandbox 与扫描均读到 11，扫描只等 42 ns。这是一组来源之间的版本切换，1,000 行受管资源仍属同一批。

In sample 5 of that log Voice saw revision 10 after 42 ns. The writer acquired at 215,453,208 ns and committed at 216,832,791 ns. Browser requested at 215,479,958 ns and acquired at 216,843,916 ns, waiting 1,363,958 ns. Browser, Sandbox and the scan saw revision 11. Scan waited just 42 ns. Sources spanned a publication while all owned rows belonged to one batch.

A/C 挂载组中，A 的 138 次 Browser 慢等待和 12 次 Voice 慢等待到 C 变成 23 次扫描慢等待。C 读到旧批 127 次。写等待 p95 从 0.125 升至 459.67 µs。A/B 和 A/C 各组累计读等待与写者确定持锁区间的交集占 99.12%–99.41%（按原值舍入）。交集表明两者同时发生，包含线程可能被抢占的时间。以 A/C 默认 C 为例，读者先启动 139 次，构造 p50 为 1.229 ms，余下 11 次为 2.681 ms。诊断改变竞争分布，不能用这 11 次解释无插桩组某一次停顿。

In mounted A/C, A's 138 slow Browser and 12 slow Voice waits became 23 slow scans. C saw the old batch 127 times. Writer wait p95 rose from 0.125 to 459.67 µs. Across A/B and A/C groups, 99.12%–99.41% of total read wait overlapped a known writer hold. This includes any time a thread was descheduled. In default A/C, C readers starting first had construction p50 of 1.229 ms (139 samples), versus 2.681 ms for the remaining 11. Instrumentation shifts ordering and cannot identify a particular uninstrumented stall.

### 分段与分配 / Stages and allocations

每格前者/后者。分配列为线程本地的申请次数和字节中位数，包含重新分配的请求大小，不代表存活内存。total 为响应构造，encode 为最终序列化。scan 已扣除读锁、过滤、所有权检查和复制的计时。tree_lock 为所有权树锁等待。held 包含预检、所有权提交和发布，这些阶段不能与总时长相加。各组 CSV 另列复制、排序、schema、JSON 和完整写入分段。

Cells show first/second. Allocation columns count median thread-local calls and requested bytes including reallocations, independent of live memory. Total covers response construction and encode covers final serialization. Scan excludes lock acquisition, filtering, ownership checks and copying. Tree_lock tracks the ownership mutex. Held includes preflight, ownership commit and publication. Do not add nested spans to their parents. CSVs include copy, sort, schema, JSON and every write stage.

| 组 / Pair | 目录 / Fixture | 阶段 / Stage | 调用 / Calls | 申请 / Bytes | p50 µs | p95 µs | p99 µs |
|---|---|---|---:|---:|---:|---:|---:|
| AB | diag | total | 34019/34015 | 4629005/4628945 | 1222.00/1201.35 | 2578.75/1302.75 | 3209.75/2518.38 |
| AB | diag | encode | 13/13 | 1048448/1048448 | 326.06/326.46 | 351.79/350.83 | 364.00/366.79 |
| AB | diag | scan | 9/9 | 1046528/1046528 | 134.05/133.71 | 151.80/154.17 | 179.74/164.08 |
| AB | diag | tree_lock | 0/0 | 0/0 | 19.51/19.55 | 21.13/21.50 | 21.79/27.12 |
| AB | diag | held | 14003/14003 | 1768292/1768292 | 1396.94/1357.96 | 1794.12/1597.12 | 1937.83/1745.21 |
| AB | diag | ownership_commit | 6003/6003 | 1579692/1579692 | 513.15/495.71 | 593.21/555.83 | 684.92/606.83 |
| AB | diag | publish | 4000/4000 | 126800/126800 | 604.04/600.35 | 864.04/747.12 | 933.00/845.96 |
| AB | diag-mounted | total | 35287/35287 | 4779339/4779339 | 2541.54/2551.44 | 2710.04/2983.00 | 3579.12/3536.25 |
| AB | diag-mounted | encode | 13/13 | 1048448/1048448 | 324.27/324.44 | 343.08/354.96 | 361.83/383.21 |
| AB | diag-mounted | scan | 9/9 | 1046528/1046528 | 130.56/131.58 | 139.89/147.24 | 150.35/310.01 |
| AB | diag-mounted | tree_lock | 0/0 | 0/0 | 19.17/19.44 | 20.79/21.14 | 22.18/22.05 |
| AB | diag-mounted | held | 14003/14003 | 1768292/1768292 | 1328.69/1336.52 | 1490.04/1731.54 | 2057.79/2426.67 |
| AB | diag-mounted | ownership_commit | 6003/6003 | 1579692/1579692 | 485.06/488.25 | 548.33/561.67 | 685.83/798.62 |
| AB | diag-mounted | publish | 4000/4000 | 126800/126800 | 566.83/571.08 | 644.92/800.46 | 966.08/1066.75 |
| AC | diag | total | 34019/34015 | 4629005/4628945 | 1243.77/1231.15 | 2911.04/2729.17 | 4473.08/4003.21 |
| AC | diag | encode | 13/13 | 1048448/1048448 | 335.21/334.69 | 367.38/378.92 | 395.54/399.54 |
| AC | diag | scan | 9/9 | 1046528/1046528 | 135.23/137.60 | 154.49/166.97 | 285.82/181.41 |
| AC | diag | tree_lock | 0/0 | 0/0 | 19.59/19.66 | 21.65/21.43 | 28.89/21.86 |
| AC | diag | held | 14003/14003 | 1768292/1768292 | 1513.67/1488.52 | 2051.54/2085.38 | 2839.21/2808.33 |
| AC | diag | ownership_commit | 6003/6003 | 1579692/1579692 | 536.73/529.21 | 646.25/652.75 | 854.83/854.21 |
| AC | diag | publish | 4000/4000 | 126800/126800 | 664.85/657.35 | 1001.88/1094.79 | 1449.21/1426.96 |
| AC | diag-mounted | total | 35287/35287 | 4779339/4779339 | 2673.27/1289.62 | 2881.42/2746.17 | 2997.71/2995.62 |
| AC | diag-mounted | encode | 13/13 | 1048448/1048448 | 331.40/342.75 | 363.54/365.25 | 371.58/381.33 |
| AC | diag-mounted | scan | 9/30 | 1046528/1046754 | 132.89/138.52 | 143.54/156.31 | 146.97/187.65 |
| AC | diag-mounted | tree_lock | 0/0 | 0/0 | 19.67/19.48 | 21.62/21.29 | 23.71/22.46 |
| AC | diag-mounted | held | 14003/14003 | 1768292/1768292 | 1430.75/1481.23 | 1621.58/1806.96 | 1720.38/2021.33 |
| AC | diag-mounted | ownership_commit | 6003/6003 | 1579692/1579692 | 510.46/525.33 | 578.29/589.42 | 599.08/758.04 |
| AC | diag-mounted | publish | 4000/4000 | 126800/126800 | 610.98/658.48 | 700.25/871.25 | 774.42/1063.08 |

## 对照组 / Controls

### 无写入与双读 / No writer and two readers

以下是优化构建，每端 600 次。单行至千行的独立生命周期探针另列，复测每端 150 次。 / The optimized controls use 600 samples per arm. The separate lifecycle probe spans one to 1,000 rows and uses 150 samples per arm for replication.

| 对照 / Arms | 组 / Group | 指标 / Metric | 前 / First p50·95·99 (ms) | 后 / Second p50·95·99 | p95 逐轮范围 / Ranges | p95 比值 / Ratio | 胜 / Wins 50·95·99 | >2 ms |
|---|---|---|---:|---:|---:|---:|---:|---:|
| AB | default | dense/describe | 0.764·0.815·0.893 | 0.764·0.813·0.868 | 0.773–1.089 → 0.787–0.990 | 1.0022 | 11·9·9 | 0/0 |
| AB | default | sparse/describe | 0.014·0.016·0.019 | 0.014·0.017·0.019 | 0.014–0.019 → 0.014–0.021 | 0.94169 | 8·8·9 | 0/0 |
| AB | default | empty/describe | 0.007·0.009·0.009 | 0.007·0.009·0.009 | 0.007–0.009 → 0.007–0.009 | 1.00482 | 10·11·10 | 0/0 |
| AB | default | reader/describe | 1.845·1.998·2.162 | 1.803·1.961·2.188 | 1.832–2.539 → 1.666–2.420 | 1.01881 | 15·16·14 | 29/22 |
| AB | default | reader2/describe | 1.846·1.999·2.168 | 1.808·1.965·2.240 | 1.829–2.540 → 1.636–2.390 | 1.017 | 15·15·14 | 28/21 |
| AB | default | channels/describe | 0.162·0.178·0.186 | 0.164·0.179·0.187 | 0.168–0.188 → 0.173–0.190 | 0.99511 | 9·6·6 | 0/0 |
| AB | mounted | dense/describe | 0.826·0.884·1.014 | 0.822·0.880·0.916 | 0.837–1.091 → 0.840–0.932 | 1.00493 | 11·11·10 | 1/0 |
| AB | mounted | sparse/describe | 0.028·0.032·0.035 | 0.028·0.034·0.037 | 0.029–0.036 → 0.028–0.038 | 0.92477 | 8·6·3 | 0/0 |
| AB | mounted | empty/describe | 0.020·0.024·0.027 | 0.020·0.024·0.027 | 0.020–0.084 → 0.020–0.027 | 0.99135 | 9·9·7 | 0/0 |
| AB | mounted | reader/describe | 1.918·2.094·2.256 | 1.883·2.061·2.268 | 1.933–2.285 → 1.803–2.376 | 1.01585 | 15·10·11 | 109/72 |
| AB | mounted | reader2/describe | 1.921·2.099·2.276 | 1.889·2.066·2.294 | 1.940–2.276 → 1.787–2.409 | 1.01602 | 14·11·10 | 109/77 |
| AC | default | dense/describe | 0.780·0.851·0.936 | 0.776·0.827·0.867 | 0.792–1.103 → 0.800–0.867 | 1.02887 | 7·10·12 | 0/0 |
| AC | default | sparse/describe | 0.015·0.018·0.019 | 0.015·0.019·0.020 | 0.015–0.019 → 0.015–0.020 | 0.9626 | 2·7·6 | 0/0 |
| AC | default | empty/describe | 0.007·0.009·0.009 | 0.008·0.010·0.010 | 0.007–0.010 → 0.008–0.010 | 0.91456 | 0·8·8 | 0/0 |
| AC | default | reader/describe | 1.856·2.044·2.244 | 1.847·2.112·2.321 | 1.880–2.900 → 1.737–2.778 | 0.96797 | 10·9·8 | 58/84 |
| AC | default | reader2/describe | 1.864·2.052·2.224 | 1.851·2.129·2.421 | 1.884–2.513 → 1.706–2.788 | 0.96391 | 10·10·8 | 63/90 |
| AC | default | channels/describe | 0.165·0.183·0.190 | 0.165·0.182·0.188 | 0.170–0.190 → 0.171–0.203 | 1.00918 | 10·11·12 | 0/0 |
| AC | mounted | dense/describe | 0.859·1.111·1.304 | 0.870·1.126·1.334 | 0.861–1.349 → 0.883–1.391 | 0.98723 | 8·8·8 | 0/0 |
| AC | mounted | sparse/describe | 0.028·0.035·0.045 | 0.029·0.035·0.040 | 0.029–0.051 → 0.029–0.046 | 1.0 | 4·11·11 | 0/0 |
| AC | mounted | empty/describe | 0.021·0.026·0.036 | 0.021·0.027·0.028 | 0.020–0.046 → 0.021–0.029 | 0.97038 | 1·10·6 | 0/0 |
| AC | mounted | reader/describe | 2.080·2.663·2.908 | 1.999·2.628·2.876 | 2.047–3.037 → 1.990–2.938 | 1.01351 | 12·12·14 | 399/300 |
| AC | mounted | reader2/describe | 2.080·2.650·2.817 | 2.003·2.623·2.848 | 2.040–2.839 → 1.983–2.896 | 1.01012 | 12·12·12 | 411/304 |
| BC | default | dense/describe | 0.775·0.870·0.974 | 0.782·0.925·1.131 | 0.794–1.053 → 0.808–1.174 | 0.94049 | 11·10·8 | 1/0 |
| BC | default | sparse/describe | 0.014·0.018·0.019 | 0.015·0.019·0.022 | 0.014–0.019 → 0.015–0.046 | 0.96497 | 0·7·8 | 0/0 |
| BC | default | empty/describe | 0.007·0.009·0.009 | 0.008·0.010·0.010 | 0.007–0.009 → 0.007–0.016 | 0.91843 | 0·8·7 | 0/0 |
| BC | default | reader/describe | 1.840·2.169·2.590 | 1.864·2.202·2.596 | 1.873–2.776 → 1.762–2.727 | 0.98479 | 8·6·11 | 73/118 |
| BC | default | reader2/describe | 1.843·2.175·2.595 | 1.861·2.219·2.538 | 1.887–2.797 → 1.783–2.734 | 0.98019 | 8·7·12 | 72/120 |
| BC | default | channels/describe | 0.165·0.184·0.198 | 0.166·0.185·0.195 | 0.175–0.235 → 0.176–0.205 | 0.99257 | 7·8·10 | 0/0 |
| BC | mounted | dense/describe | 0.816·0.886·0.955 | 0.825·0.908·1.040 | 0.831–1.095 → 0.857–1.280 | 0.97576 | 4·7·9 | 0/0 |
| BC | mounted | sparse/describe | 0.028·0.032·0.036 | 0.029·0.033·0.037 | 0.028–0.045 → 0.029–0.037 | 0.95116 | 1·6·7 | 0/0 |
| BC | mounted | empty/describe | 0.020·0.025·0.027 | 0.021·0.026·0.028 | 0.020–0.027 → 0.021–0.028 | 0.95642 | 0·5·6 | 0/0 |
| BC | mounted | reader/describe | 1.879·2.070·2.134 | 1.903·2.207·2.591 | 1.960–2.134 → 1.773–2.814 | 0.93759 | 7·8·8 | 96/164 |
| BC | mounted | reader2/describe | 1.883·2.070·2.131 | 1.903·2.217·2.536 | 1.954–2.129 → 1.780–2.791 | 0.93381 | 6·9·7 | 89/168 |

| 对照 / Arms | 组 / Group | 指标 / Metric | 前 / First p50·95·99 (ms) | 后 / Second p50·95·99 | p95 逐轮范围 / Ranges | p95 比值 / Ratio | 胜 / Wins 50·95·99 | >2 ms |
|---|---|---|---:|---:|---:|---:|---:|---:|
| AB | default | 1/describe | 0.001·0.001·0.002 | 0.001·0.001·0.002 | 0.001–0.002 → 0.001–0.002 | 1.0 | 20·16·14 | 0/0 |
| AB | default | 2/describe | 0.002·0.004·0.005 | 0.002·0.004·0.007 | 0.003–0.005 → 0.004–0.007 | 0.94118 | 14·6·6 | 0/0 |
| AB | default | 100/describe | 0.083·0.092·0.098 | 0.083·0.093·0.098 | 0.083–0.102 → 0.087–0.098 | 0.98567 | 9·7·7 | 0/0 |
| AB | default | 1000/describe | 0.795·0.845·0.880 | 0.792·0.835·0.868 | 0.812–0.939 → 0.807–1.008 | 1.01213 | 14·10·13 | 0/0 |
| AB | repeat | 1/describe | 0.001·0.001·0.001 | 0.001·0.001·0.002 | 0.001–0.001 → 0.001–0.002 | 1.0672 | 5·4·4 | 0/0 |
| AB | repeat | 2/describe | 0.002·0.004·0.005 | 0.002·0.004·0.007 | 0.003–0.004 → 0.004–0.006 | 0.91429 | 5·1·0 | 0/0 |
| AB | repeat | 100/describe | 0.083·0.094·0.097 | 0.083·0.092·0.099 | 0.090–0.097 → 0.088–0.094 | 1.02208 | 2·4·4 | 0/0 |
| AB | repeat | 1000/describe | 0.794·0.831·0.849 | 0.791·0.829·0.861 | 0.813–0.834 → 0.816–0.861 | 1.00221 | 2·4·3 | 0/0 |
| AC | default | 1/describe | 0.001·0.002·0.002 | 0.002·0.002·0.002 | 0.001–0.002 → 0.002–0.002 | 0.704 | 0·0·2 | 0/0 |
| AC | default | 2/describe | 0.002·0.004·0.005 | 0.003·0.005·0.006 | 0.004–0.006 → 0.004–0.009 | 0.90097 | 0·7·6 | 0/0 |
| AC | default | 100/describe | 0.084·0.097·0.104 | 0.083·0.097·0.103 | 0.090–0.103 → 0.087–0.103 | 1.00734 | 12·11·12 | 0/0 |
| AC | default | 1000/describe | 0.812·0.885·0.965 | 0.806·0.864·0.891 | 0.843–2.151 → 0.823–0.898 | 1.02397 | 14·11·12 | 2/0 |
| AC | repeat | 1/describe | 0.001·0.001·0.002 | 0.002·0.002·0.002 | 0.001–0.002 → 0.002–0.002 | 0.7552 | 0·0·0 | 0/0 |
| AC | repeat | 2/describe | 0.002·0.004·0.012 | 0.003·0.005·0.007 | 0.003–0.005 → 0.004–0.007 | 0.88123 | 0·1·3 | 0/0 |
| AC | repeat | 100/describe | 0.083·0.095·0.101 | 0.083·0.097·0.102 | 0.092–0.099 → 0.092–0.101 | 0.97937 | 2·2·2 | 0/0 |
| AC | repeat | 1000/describe | 0.816·0.885·1.035 | 0.829·0.895·1.252 | 0.835–1.002 → 0.851–1.252 | 0.98888 | 2·3·3 | 0/1 |

### 普通测试构建 / Uninstrumented test profile

每端 150 次，单位 ms。 / 150 samples per arm in ms.

| 对照 / Arms | 组 / Group | 指标 / Metric | 前 / First p50·95·99 (ms) | 后 / Second p50·95·99 | p95 逐轮范围 / Ranges | p95 比值 / Ratio | 胜 / Wins 50·95·99 | >2 ms |
|---|---|---|---:|---:|---:|---:|---:|---:|
| AB | test | describe | 10.605·11.073·11.943 | 10.543·11.265·12.307 | 10.783–11.943 → 10.612–12.273 | 0.98299 | 4·2·3 | 150/150 |
| AB | test | replace | 6.388·7.341·7.744 | 6.385·7.456·7.936 | 6.608–7.744 → 6.869–7.579 | 0.98462 | 1·2·1 | 150/150 |
| AB | test | serialize | 9.074·9.267·9.372 | 8.995·9.171·9.265 | 9.164–9.358 → 9.007–9.219 | 1.01037 | 4·4·3 | 150/150 |
| AB | test-mounted | describe | 10.777·11.414·12.049 | 10.814·11.646·13.038 | 10.961–12.049 → 11.187–13.030 | 0.98006 | 1·0·0 | 150/150 |
| AB | test-mounted | replace | 6.343·6.760·7.287 | 6.417·7.050·8.243 | 6.472–7.252 → 6.584–8.243 | 0.95897 | 0·0·0 | 150/150 |
| AB | test-mounted | serialize | 9.235·9.524·9.670 | 9.216·9.495·9.807 | 9.325–9.627 → 9.348–9.569 | 1.00301 | 3·1·1 | 150/150 |
| AC | test | describe | 10.999·12.934·14.713 | 11.118·12.641·13.233 | 10.783–14.713 → 11.322–13.233 | 1.02323 | 3·2·2 | 150/150 |
| AC | test | replace | 6.662·7.819·9.706 | 6.787·7.940·8.115 | 6.569–9.706 → 6.991–8.062 | 0.98484 | 3·2·2 | 150/150 |
| AC | test | serialize | 9.290·9.619·9.850 | 9.295·9.567·9.793 | 9.091–9.850 → 9.343–9.780 | 1.00546 | 3·3·3 | 150/150 |
| AC | test-mounted | describe | 11.162·11.750·13.575 | 11.090·11.682·12.017 | 11.415–13.575 → 11.351–11.902 | 1.00585 | 2·3·4 | 150/150 |
| AC | test-mounted | replace | 6.613·7.030·8.759 | 6.604·7.038·7.294 | 6.809–8.759 → 6.804–7.212 | 0.99888 | 1·2·3 | 150/150 |
| AC | test-mounted | serialize | 9.439·9.650·9.766 | 9.350·9.559·9.690 | 9.548–9.691 → 9.458–9.616 | 1.00952 | 5·5·5 | 150/150 |
| BC | test | describe | 11.398·13.421·13.715 | 10.984·13.195·13.746 | 12.510–13.626 → 11.135–13.746 | 1.0171 | 4·4·4 | 150/150 |
| BC | test | replace | 7.043·8.825·9.357 | 6.688·8.521·8.897 | 8.153–9.199 → 6.897–8.897 | 1.03563 | 4·5·5 | 150/150 |
| BC | test | serialize | 9.315·9.727·10.349 | 9.213·9.500·9.572 | 9.453–10.262 → 9.297–9.570 | 1.02392 | 5·5·5 | 150/150 |
| BC | test-mounted | describe | 11.271·13.443·13.800 | 11.562·13.644·14.408 | 11.666–13.800 → 12.295–14.408 | 0.98526 | 2·2·2 | 150/150 |
| BC | test-mounted | replace | 6.729·8.502·9.509 | 6.913·8.654·9.388 | 6.988–8.931 → 8.300–9.388 | 0.98242 | 1·2·2 | 150/150 |
| BC | test-mounted | serialize | 9.415·9.614·9.909 | 9.454·9.828·9.918 | 9.547–9.682 → 9.687–9.918 | 0.97831 | 0·0·3 | 150/150 |

### 输出和进程开销 / Output and process cost

各组扫描默认 1,000 项或挂载 1,004 项，单项查找每次一个键。写者检查 1,000 个旧令牌与 1,000 个新声明。Channel 单独扫描 128 个实例及目录中其他条目。挂载组的四行是 Voice、Graph、Browser、Sandbox。默认目录替换时版本号跨十进制位数，1,000 行各多一个字节。每个配对核对了行数与字节集合。

The catalog contained 1,000 entries by default or 1,004 mounted. Each individual lookup checked one key. Replacement consumed 1,000 old tokens and 1,000 new declarations. Channel ran separately. The four mounted rows were Voice, Graph, Browser and Sandbox. A decimal revision boundary adds one byte per owned row in the default race. Each pair passed row and wire-size set checks.

| 场景 / Case | 默认行数 / Rows | 默认字节 / Bytes | 挂载行数 / Rows | 挂载字节 / Bytes |
|---|---:|---:|---:|---:|
| dense, reader, reader2 | 1,000 | 428,866 | 1,004 | 436,056 |
| sparse | 10 | 4,156 | 10 | 4,156 |
| empty | 0 | 67 | 0 | 67 |
| during_write | 1,000 | 428,866 / 429,866 | 1,004 | 437,056 |
| channels | 128 | 81,218 | — | — |

下表按前者/后者列出。CPU 为子进程用户与系统时间之和，墙钟含进程启动和整个矩阵，峰值常驻内存取自 `wait4`，各列取进程中位数。读写速率分别为完成数除以各自计时区间之和，读端截至构造完成。二者区间可重叠，不能相加或视作持续负载下的服务器容量。默认组另跑初装、替换、撤回和 Channel，进程开销只在同行比较。

Values are first/second. CPU sums child user and system time. Wall time includes process startup and all cases. Peak RSS comes from `wait4`. Process metrics are medians. Rates divide completed reads and writes by their respective summed timed intervals, through construction for reads. The intervals overlap. The rates cannot be added or extrapolated to sustained server capacity. Compare within rows because the default group includes additional lifecycle and Channel probes.

| 对照 / Arms | 组 / Group | CPU ms | 墙钟 / Wall ms | RSS MiB | 读 / Reads/s | 写 / Writes/s |
|---|---|---:|---:|---:|---:|---:|
| AB | default | 556.22/550.72 | 421.16/418.01 | 38.37/38.52 | 1026.1/1042.5 | 621.8/627.9 |
| AB | mounted | 385.62/384.97 | 295.99/296.12 | 39.23/39.25 | 424.7/430.9 | 719.9/735.3 |
| AB | repeat | 554.57/542.35 | 420.36/413.99 | 38.39/38.50 | 1045.7/988.7 | 636.5/621.3 |
| AB | repeat-mounted | 382.68/383.67 | 294.11/293.52 | 39.23/39.22 | 426.5/427.0 | 725.3/726.0 |
| AB | test | 3610.71/3603.10 | 3011.36/3029.66 | 87.67/87.45 | 96.3/98.2 | 154.5/153.1 |
| AB | test-mounted | 2670.03/2683.99 | 2078.44/2106.17 | 91.91/94.03 | 92.1/91.4 | 156.2/153.7 |
| AC | default | 567.39/571.05 | 430.74/438.09 | 38.48/38.46 | 1003.3/864.0 | 597.1/609.9 |
| AC | mounted | 429.28/417.15 | 329.43/279.68 | 44.00/42.09 | 355.2/558.3 | 574.4/528.4 |
| AC | repeat | 571.25/584.81 | 433.27/450.17 | 38.38/38.91 | 1008.0/900.2 | 587.8/577.5 |
| AC | repeat-mounted | 399.64/403.23 | 306.42/262.58 | 39.23/40.73 | 408.8/835.4 | 682.7/595.8 |
| AC | test | 3718.71/3733.94 | 3113.19/3159.39 | 85.94/86.55 | 89.6/88.8 | 146.9/145.3 |
| AC | test-mounted | 2740.85/2734.52 | 2132.97/2125.31 | 92.47/92.94 | 89.3/89.7 | 149.4/150.9 |
| BC | default | 573.15/581.72 | 435.08/445.54 | 38.89/38.98 | 969.3/880.1 | 573.7/587.3 |
| BC | mounted | 384.70/397.46 | 295.61/260.69 | 39.20/40.79 | 419.0/788.2 | 703.7/574.5 |
| BC | repeat | 615.30/592.83 | 480.68/452.41 | 45.17/38.73 | 886.1/739.7 | 514.9/561.4 |
| BC | repeat-mounted | 402.03/406.41 | 307.67/265.83 | 39.67/40.77 | 407.3/787.1 | 680.7/594.4 |

## 真实服务器 / Live servers

使用同一版 test profile 服务器及匹配的 webhook 伴随进程。五对交替，每轮对 0、1、16、128 个 Channel 分别测试过滤发现、全量发现与列表。每项 20 次预热、200 次记录，计时到客户端解析结束。20 次服务器测量每次均收到 220 个签名回调，共 4,400 个。128 实例时三种操作分别返回 128 行 / 81,199 字节、138 行 / 97,651 字节和 128 行 / 44,557 字节，字节取结果 JSON 中位数。A/B 和 A/C 在这三个操作的 p95 范围都重叠。该夹具不执行千行替换。

Each test-profile server used its matching webhook companion. Five alternating pairs per comparison covered filtered discovery, full discovery and listing at 0, 1, 16 and 128 Channels. Measure through client parsing with 20 warmups and 200 samples. All 20 runs received 220 signed callbacks each, 4,400 in total. At 128 instances the three operations returned 128, 138 and 128 rows with the median result sizes above. Their p95 ranges overlapped in both A/B and A/C. The server workload excludes the 1,000-row replacement.

| 对照 / Arms | 组 / Group | 指标 / Metric | 前 / First p50·95·99 (ms) | 后 / Second p50·95·99 | p95 逐轮范围 / Ranges | p95 比值 / Ratio | 胜 / Wins 50·95·99 | >2 ms |
|---|---|---|---:|---:|---:|---:|---:|---:|
| AB | rpc | 0/describe_filtered | 0.513·0.578·0.609 | 0.514·0.573·0.646 | 0.534–0.605 → 0.544–0.624 | 1.00887 | 2·2·2 | 0/0 |
| AB | rpc | 0/describe_full | 1.519·1.674·1.870 | 1.513·1.737·3.761 | 1.604–1.717 → 1.604–1.967 | 0.96361 | 3·4·4 | 7/14 |
| AB | rpc | 0/channels_list | 0.188·0.249·0.293 | 0.184·0.217·0.255 | 0.211–0.283 → 0.213–0.223 | 1.14755 | 3·2·3 | 2/0 |
| AB | rpc | 1/describe_filtered | 0.561·0.643·0.742 | 0.553·0.597·0.645 | 0.581–0.742 → 0.588–0.613 | 1.07686 | 2·3·2 | 4/0 |
| AB | rpc | 1/describe_full | 1.536·1.692·2.021 | 1.536·1.646·1.815 | 1.620–1.802 → 1.630–1.657 | 1.02767 | 1·3·3 | 11/6 |
| AB | rpc | 1/channels_list | 0.212·0.263·0.286 | 0.207·0.239·0.265 | 0.237–0.282 → 0.229–0.248 | 1.10197 | 2·3·3 | 0/0 |
| AB | rpc | 16/describe_filtered | 1.041·1.127·1.170 | 1.037·1.094·1.137 | 1.068–1.156 → 1.076–1.113 | 1.02943 | 3·4·3 | 0/0 |
| AB | rpc | 16/describe_full | 2.053·2.187·2.359 | 2.035·2.194·2.350 | 2.177–2.200 → 2.157–2.230 | 0.99666 | 3·2·3 | 886/845 |
| AB | rpc | 16/channels_list | 0.513·0.567·0.589 | 0.507·0.554·0.579 | 0.542–0.584 → 0.536–0.568 | 1.02408 | 4·3·3 | 0/0 |
| AB | rpc | 128/describe_filtered | 4.710·5.010·7.668 | 4.687·4.922·5.123 | 4.920–5.065 → 4.871–4.962 | 1.01779 | 5·4·4 | 1000/1000 |
| AB | rpc | 128/describe_full | 5.904·6.755·7.364 | 5.850·6.120·6.343 | 6.229–7.332 → 6.033–6.246 | 1.10372 | 4·4·5 | 1000/1000 |
| AB | rpc | 128/channels_list | 2.786·3.020·3.492 | 2.755·2.900·3.053 | 2.878–3.492 → 2.856–2.946 | 1.04125 | 5·5·4 | 1000/1000 |
| AB | rpc | webhook | 0.724·0.978·1.312 | 0.715·0.875·1.096 | 0.755–1.189 → 0.736–0.937 | 1.11677 | 5·3·3 | 4/4 |
| AC | rpc | 0/describe_filtered | 0.516·0.564·0.595 | 0.550·0.710·0.885 | 0.553–0.574 → 0.585–0.800 | 0.79451 | 0·0·0 | 0/3 |
| AC | rpc | 0/describe_full | 1.518·1.705·2.036 | 1.569·1.958·2.197 | 1.632–1.797 → 1.639–2.160 | 0.87077 | 0·1·3 | 12/41 |
| AC | rpc | 0/channels_list | 0.187·0.215·0.252 | 0.192·0.247·0.295 | 0.203–0.217 → 0.213–0.274 | 0.86809 | 2·1·1 | 0/0 |
| AC | rpc | 1/describe_filtered | 0.570·0.749·0.929 | 0.587·0.750·0.973 | 0.592–0.885 → 0.612–0.973 | 0.99795 | 1·2·2 | 3/0 |
| AC | rpc | 1/describe_full | 1.588·1.924·2.221 | 1.608·1.961·2.343 | 1.665–2.091 → 1.707–2.102 | 0.98079 | 1·2·3 | 30/39 |
| AC | rpc | 1/channels_list | 0.210·0.246·0.289 | 0.214·0.268·0.303 | 0.238–0.262 → 0.239–0.279 | 0.91961 | 2·1·2 | 0/0 |
| AC | rpc | 16/describe_filtered | 1.058·1.313·1.542 | 1.080·1.374·1.543 | 1.112–1.542 → 1.123–1.543 | 0.95558 | 1·1·1 | 0/0 |
| AC | rpc | 16/describe_full | 2.087·2.407·2.651 | 2.169·2.802·5.722 | 2.205–2.591 → 2.201–3.066 | 0.85918 | 2·2·2 | 954/978 |
| AC | rpc | 16/channels_list | 0.513·0.569·0.630 | 0.520·0.632·0.748 | 0.546–0.597 → 0.544–0.727 | 0.90051 | 1·2·1 | 0/0 |
| AC | rpc | 128/describe_filtered | 4.890·5.618·6.739 | 4.852·5.583·6.106 | 5.048–5.851 → 5.006–5.977 | 1.00636 | 4·3·4 | 1000/1000 |
| AC | rpc | 128/describe_full | 6.057·6.673·7.159 | 6.100·6.869·7.441 | 6.305–7.113 → 6.283–7.299 | 0.97157 | 2·2·2 | 1000/1000 |
| AC | rpc | 128/channels_list | 2.841·3.306·3.592 | 2.823·3.167·3.450 | 2.923–3.592 → 2.925–3.365 | 1.04391 | 3·2·1 | 1000/1000 |
| AC | rpc | webhook | 0.776·1.628·2.787 | 0.724·0.965·1.220 | 0.908–2.487 → 0.832–1.129 | 1.68742 | 3·5·5 | 27/5 |

[授权夹具](../../../qa/gateway_authorization.py)验证轮换撤销、重绑、设备降级和停用，三组重放与过期均返回 401。[网络夹具](../../../qa/gateway_network_live.py)覆盖端口冲突、禁网期间 IPC 和定时任务、排空及重绑。A 首轮 `lsof` 超过 10 秒，原样重跑通过，未确定超时原因。三组各有两个 WebSocket 收到 1001，排空 HTTP 返回 200。关闭耗时 A/B/C 为 26.85/24.79/26.65 ms，各一次，仅作正确性检查。

Authorization covered revocation on rotation, rebind, device demotion and deactivation. All returned 401 on replay and expiry. Network checks exercised conflict, IPC and cron with ingress off, drain and rebind. A's initial lsof timed out after 10 s. An unchanged rerun passed. The cause is unknown. Each arm closed two WebSockets with 1001 and drained HTTP with 200. The single close observations above are functional checks only.

飞书初次从工作树运行时签名校验通过，但五项都被制品可信路径检查拒绝。`/Volumes/TBU` 为组可写的 0775。按[检查逻辑](../../../src/gateway/pty/provider_install.rs)将同一已构建的 app 临时复制到 `/private/tmp/aleph-zahir-qa.XXXXXXXX` 私有目录，分别验证服务器和提供方签名，退出删除临时副本。三组均 5/5，覆盖冷启动回收、停用后重启、过时发布、失败回退和策略降级。没有更改卷权限或放宽校验。

The first Feishu bundle passed signature verification but all five tests failed artifact trust checks. The worktree has a group-writable 0775 volume ancestor. Run the identical built app from a private temporary directory, verify both signatures, then remove the temporary copy. All three arms passed 5/5, covering cold-child reaping, disable/re-enable, stale publication, fallback and policy downgrade. Volume permissions and trust checks were unchanged.

## 正确性检查 / Correctness checks

A、B、C 的定向回归各 295 项通过、9 项忽略。另跑受限 Memory 解析，每组均通过。原始基线 293 项通过、8 项忽略。新增两项行为测试与一个显式运行的挂载矩阵。各组均验证角色和来源生命周期，受控副本另核对成员、作用域不匹配与 Voice 过期时的取锁点。

Focused runs passed 295 tests with nine ignored for each arm, plus the explicit restricted Memory case. The original passed 293 with eight ignored. The difference is two behavioral tests and an opt-in mounted matrix. The forced copies also checked acquisition sites for a member, mismatched scope and expired Voice.

保留树复跑原始探针 2/2、挂载探针 1/1、投影示例 8/8。 / The retained tree passed both original probes, the mounted matrix and all eight projection examples.

核对 `focused/{a2,b,c}.log` 与 `focused/memory-*.log`。授权与作用域包括操作员后切换成员、namespace、facet 和弱引用。目录与租约包括旧 claim 失效、跨域撤回、代次替换、版本耗尽、冲突回滚、关闭与 Channel 状态。响应检查覆盖排序、schema 指纹、原 Special cursor、受管批次完整性与写后读取。宿主本地关闭会撤回其受管资源，共享工具注册表有自己的关闭边界。浏览器关闭用例显式关闭该注册表。

The focused logs cover switching from operator to member, namespace, facet, weak owners, stale claims and leases, cross-scope withdrawal, generation changes, revision exhaustion, rollback, shutdown and Channel state. Response checks cover order, schema fingerprint, the original Special cursor, whole batches and post-write reads. Local host shutdown retires owned resources. The Browser closure case explicitly closes the separately shared tool registry.

接线审计与起点逐字节相同。438 个声明中，已有两项未查到生产调用者，分别为 `mount_with_runtime_and_events` 和 `apply_terminal_config`。前后刷新 Graphify 的 `src/capability` 和 `src/gateway/handlers`。前者 2,582 节点、7,893 边，后者从 5,290 节点、14,802 边变成 5,307 节点、14,848 边。

The wiring audit was byte-identical to baseline. Two of 438 declared items already lacked production consumers, named above. Graphify refreshed the capability and handler scopes before and after. Only the handler graph changed, from 5,290 nodes and 14,802 edges to 5,307 and 14,848.

日志检查的六项 Python 测试与三项独立 Rust 测试通过。复制一份完整日志到另一轮曾被接受。新回归用例先重现，再按组对排序后的原始测量行计算 SHA-256，忽略进程开销和测试框架文本，拒绝重复。420 份矩阵进程日志重算得到的 24 份 CSV 均与首次汇总逐字节相同。本地 `measurements.sha256` 另列 517 个文件，包含原始矩阵、受控事件、RPC 样本和分析入口。

Six Python and three standalone Rust tests passed. A regression reproduced replay accepting a copied log under a different round. Per-comparison SHA-256 checks reject duplicate sorted measurement rows even when process costs or test harness output differ. All 24 CSVs replayed byte-for-byte from 420 matrix process logs. The local manifest covers 517 files, including the matrix, forced events, RPC samples and analysis commands.

相对起点，生产源码净变化 0 行。测试、脚本和诊断补丁合计新增 1,028 行、删除 74 行，净增 954 行，不计文档。没有达到百倍提速或代码减半。

The production diff is empty. Tests, scripts and the diagnostic patch added 1,028 lines and removed 74, net +954 excluding documentation. Neither the 100× speed target nor a 50% reduction was achieved.

### 全库失败对照 / Full library failures

最初使用 32 MiB 线程栈，基线在 `cron_manage_create_is_visible_to_rpc_with_its_creators_scope` 栈溢出。可比两组均用 128 MiB 和 8 个测试线程，直接运行原始和保留版本的 libtest。按末尾失败名称排序比较，见 `full-{a,final}/failed.txt` 与 `full-final/{extra,gone}.txt`。

The initial baseline overflowed a 32 MiB stack in the cron test above. Both comparable libtest runs used 128 MiB stacks and eight test threads. Compare sorted failure names in the files above.

| 组 / Arm | 通过 / Pass | 失败 / Fail | 忽略 / Ignored | 秒 / s |
|---|---:|---:|---:|---:|
| 原始 / Original | 21,719 | 71 | 41 | 826.93 |
| 保留 / Retained | 21,720 | 72 | 42 | 794.54 |

原有 71 项均再次失败。唯一多出的名称为 [same_scope_failure_keeps_last_good_inventory](../../../src/providers/model_catalog/discovery.rs)。全库在第 1151 行得到 `Err(Superseded("task-1b-stale"))`。[发现版本号](../../../src/providers/model_catalog/discovery_authority.rs)由进程共享。将该用例与三项更改版本号的测试一起运行，在没有任何本轮变更的原始程序也复现同一断言。每端十轮交替，表中为失败轮数。

All 71 previous failures recurred. Only the linked model catalog test was additional. Line 1151 received the error above. Discovery revision is process-wide. Running this test alongside three revision-mutating tests also reproduced that assertion in the unchanged original binary. Counts below are failed rounds out of ten per arm, alternating order.

| 本地日志 / Local evidence | 用例 / Filters | 线程 / Threads | 原始 / Original | 保留 / Retained |
|---|---|---:|---:|---:|
| `model-retry` | 仅该项 / Exact test | 1 | 0 | 0 |
| `model-multi` | `providers::model_catalog::` (127) | 8 | 0 | 0 |
| `model-mix` | 该项及 `providers::model_catalog::discovery_authority::tests::` / Four tests | 8 | 8 | 9 |
| `model-serial` | 同四项 / Same four | 1 | 0 | 0 |

并发四项中，第 1151 行原始失败 7 次、保留版本失败 8 次。另各有一次首轮 poll 断言失败。测试在断言处 panic，无法进入外层对版本变化的重试。这个复现证明原始程序也存在并发失败，未定位全库那次具体是哪次变更触发。本轮没有修改模型目录或隐藏失败。

The four-test parallel run failed at line 1151 seven times before and eight times after, plus one initial poll assertion in each binary. A panic bypasses the outer revision-change retry. This reproduces the failure on the baseline without isolating which mutation triggered the full-run failure. The model catalog and its test remain unchanged.

## 复跑 / Reproduction

证据根目录 `E=target/evidence` 在本工作树内，原始日志未提交。机器为 Apple Silicon Mac15,10，14 核、36 GiB，macOS，rustc 1.99.1，Python 3.14.2。按 [poteto-mode](../plans/2026-12-12-zahir-discovery-lock-contention.md) 的 explain-the-number 与 build-the-lever 原则，先固定判断门槛，保留可重算的原始事件。比较时不在后台编译或运行全库回归。保留 uptime、swap、二进制 SHA-256 和每轮顺序，未绑核，未清理系统缓存。

Raw logs stay under `target/evidence` in this worktree. The host was an Arm Mac15,10 with 14 cores and 36 GiB. The poteto-mode principles explain-the-number and build-the-lever informed the plan and replay tools. Formal timing excluded local builds and full regression runs. Logs include load, swap, executable hashes and arm order. No CPU pinning or cache flush.

`test` 用完整 Cargo 测试程序。优化版沿用上轮的轻量入口，复用锁定的 release 依赖和 Cargo 输出的 rustc 参数，开启 `--cfg test -C opt-level=3 -C codegen-units=64`，将指定测试接到当前线程 Tokio 入口。取得依赖和命令后主动停止未使用的全量 release 测试链接流程。未测发行版 LTO。优化与诊断构建分别核对 2,928 和 2,929 个 Rust 源文件、Cargo.lock 和参数。只允许候选差异及 C 的单锁诊断适配。

Test runs use full Cargo libtest. The optimized probe reuses locked release dependencies and the prior lightweight current-thread Tokio entry point with the flags above. The unused full release test build was stopped after capturing dependencies and the compiler command. These timings do not represent distribution LTO. Compare all Rust inputs, lockfiles and arguments within each build class. Only the candidate diffs and C's single-scan diagnostic adaptation differed.

| 本地路径，相对 E / Local path under E | 用途 / Contents |
|---|---|
| `base/`, `final/`, `focused/`, `full-{a,final}/` | 原始、最终、三组定向和全库日志 / Original, retained, three-arm focused and full test logs |
| `B.patch`, `C.patch`, `{opt,diag}-{b,c}.diff` | 被测生产差异与诊断副本差异 / Measured source and diagnostic diffs |
| `build.py`, `optdeps/log`, `source-comparison.log`, `checkbuild.py` | 编译器入口、源文件与参数校验 / Compiler entry, source and argument checks |
| `test-a2`, `test-b`, `test-c` | 完整测试程序，各目录下的 `probe` / Full libtest binaries named `probe` |
| `final-a`, `opt-b`, `opt-c`, `trace-a2`, `diag-b`, `diag-c` | 前三份无插桩，后三份含诊断。各目录有 `probe`、`args`、`src/` / First three uninstrumented, last three diagnostic, with arguments and source |
| `aa/`, `pairs{,-c,-bc}/`, `extra-bc/run.sh` | A/A、A/B、A/C、B/C，每轮 `<group>/<round>-{a,b}.log`，a、b 指前后两端 / a and b denote first and second arms in each comparison |
| `forced{,-c}/`, `stats.py`, `order.py` | 受控事件、自然样本按交错分组 / Forced events and natural sample classifications |
| `base/server/`, `server-{b,c}/`, `rpc{,-c}/`, `rpc.py` | 服务器、伴随进程、客户端原始 µs 和 JSONL / Servers, companions and raw client samples |
| `live-{a,b,c}/`, `net-a/`, `trusted-{a,b,c}/` | 真实授权、网络、飞书 / Live authorization, networking and Feishu |

下列命令直接重算已有日志。把目录换为新目录并加 `--binaries FIRST SECOND` 即可重新执行。全套命令、哈希及每轮分位范围在各组 `run.sh`、`log` 与 `*.csv`。复跑 RPC 时用既有 [Channel 客户端](../../../qa/channels/measure_channel_discovery.py)，本地 `rpc.py` 仅为汇总附上原始数组。服务构建、签名和进程参数见[首轮步骤](2026-12-12-zahir-discovery-performance.md)及各目录执行脚本。

Replay existing logs with these commands. Supply a fresh directory and `--binaries FIRST SECOND` to collect new rounds. The run scripts, logs and CSVs preserve commands, hashes and per-quantile ranges. The RPC wrapper adds sample arrays to the existing Channel client summaries. Server preparation and signed fixture commands follow the first report.

```bash
E=target/evidence
(cd "$E" && shasum -a 256 -c measurements.sha256)
python3 -m unittest discover -s scripts -p test_measure_resource_discovery.py
rustc --edition 2021 --test scripts/resource_discovery_contention.rs -o "$E/gates"
"$E/gates"
python3 scripts/measure_resource_discovery.py "$E/pairs/default" --pairs 20
python3 scripts/measure_resource_discovery.py "$E/pairs-c/mounted" --pairs 20 --mounted
python3 scripts/analyze_resource_contention.py "$E/pairs/diag-mounted" --mounted --pairs 5
bash "$E/replay.sh" pairs pairs-c pairs-bc
```

新检出可按[任务检查](../prompts/2026-12-12-zahir-discovery-lock-contention.md)构建普通测试程序，在独立副本上应用补丁。以下是便携的 Cargo 入口，完整 release 测试程序的链接与本次轻量入口不同。两端都使用同一入口。

For a clean checkout use the prompt checks and apply the patch only to a disposable export. This portable Cargo alternative links the full test executable, unlike the measured lightweight entry point. Use the same entry point on both arms.

```bash
export CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432
cargo test --locked -p alephcore --lib --no-run --message-format=json
cargo test --locked --release -p alephcore --lib --no-run --message-format=json
mkdir -p target
copy=$(mktemp -d "$PWD/target/zahir-trace.XXXXXX")
git archive HEAD | tar -xf - -C "$copy"
(
  cd "$copy" || exit 1
  export GIT_CEILING_DIRECTORIES="$(dirname "$copy")" CARGO_TARGET_DIR="$copy/target"
  git apply --check scripts/resource_discovery_trace.patch && git apply scripts/resource_discovery_trace.patch || exit 1
  cargo test --locked -p alephcore --lib -- controlled_discovery --nocapture --test-threads=1
)
```
