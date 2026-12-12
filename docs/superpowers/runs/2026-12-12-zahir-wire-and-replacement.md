# Zahir Wire 编码与同 ID 替换 / Wire encoding and same-ID replacement

优化构建的 20 对扩展复测中，每端每项 600 次。1,000 行全量发现 p50 从 0.993 降至 0.775 ms，单独替换从 1.837 降至 1.228 ms。两项均为 20 对同向、各轮中位数区间分离且 p95 下降。Wire 分配每行从 25 次降到 19 次。保留改动。并发读取长尾与真实 RPC 往返没有跨轮稳定收益。

In the optimized 20-pair follow-up, 600 samples per case per arm put median full discovery at 0.993 → 0.775 ms and isolated replacement at 1.837 → 1.228 ms for 1,000 rows. Both won all 20 pairs with disjoint median ranges and lower p95. Wire allocations fell from 25 to 19 per row. Keep the change. Concurrent read tails and real RPC round trips lack consistent gains across runs.

## 变更和边界 / Changes and boundaries

[首轮](2026-12-12-zahir-discovery-performance.md) 已移除两次递归 JSON 转换。这一轮的基线是首轮交付 `20d325acb6`。A 的回归测试和独立诊断补丁分别在 `e4139f8a8c` 和 `b310b50683`，B 为 `8e6926c5c9`。以下比值只比较本轮两端。

[Round one](2026-12-12-zahir-discovery-performance.md) removed two recursive JSON conversions. This round starts from that delivery. A adds behavior tests and a separate diagnostic patch. B changes the implementation. All ratios compare these two arms directly.

- [wire_descriptor](../../../src/gateway/handlers/capabilities.rs) 接收本次调用已获准的描述符，移入命名空间和嵌套字段，按 32 字节指纹预留 64 个小写十六进制字符。保留字段顺序、类型、枚举表示和两类游标。 / Move the admitted namespace and nested values into the response. Reserve 64 lowercase hex characters for the 32-byte fingerprint. Preserve field order, numeric types, enum strings and both cursor sources.
- [ProviderRegistry](../../../src/capability/provider_registry.rs) 在写锁外为两个临时表预留空间，在锁内核验旧令牌和冲突、提交绑定、发布变更。复用待发布的 ID，直接覆盖仍存在的键。 / Reserve two temporary maps before acquiring the write lock. Check old tokens and conflicts, commit bindings and publish under the lock. Reuse incoming IDs and overwrite retained keys.
- [OwnershipTree](../../../src/capability/ownership.rs) 以 ID 和可见域为键，按绑定 nonce 核验撤回资格。相同键也建立新绑定并清空旧 claim。换域时删除原键。冲突或计数耗尽时预检仍先于变更。 / Ownership keys include visibility. Check the binding nonce before accepting a withdrawal. Even an identical key gets a fresh binding without old claims. A scope change removes the previous key. Conflicts and counter exhaustion are checked before mutation.

无共享响应缓存、授权复用或额外失效通道。没有把同步锁延伸到异步操作。四种模式、路由和 Harness 未改。生产代码相对 A 为 +119/−77 行，净增 42 行。

No shared response cache, authorization reuse or new invalidation path. Synchronous locks do not span awaits. Modes, routing and Harness are unchanged. Production code grew by 42 lines (+119/−77).

## 方法 / Method

沿用[首轮判据](2026-12-12-zahir-discovery-performance.md)。同机 Mac15,10，macOS arm64，14 核，36 GiB，rustc 1.99.1。先编译再计时。独立进程交替 AB、BA，默认五对，每轮预热 5 次，保留 30 次。合并样本取中位数和最近秩 p95，方括号为各轮中位数范围，倍率为 A p50 / B p50。仅当各对同向、范围分离、p95 不增加且写入没有稳定回退，才认定对应构建和场景提速。复测单列。

Same host and [decision rule](2026-12-12-zahir-discovery-performance.md). Build before timing. Alternate independent AB and BA processes for five pairs unless stated otherwise. Warm up five times per case and keep 30 samples per round. Report pooled median, nearest-rank p95, round median ranges in brackets and A/B median ratios. Require agreement across pairs, disjoint ranges, no higher p95 and no consistent write regression for a speed claim. Repeats stay separate.

Test 使用 Cargo 库测试，关闭调试信息。优化探针复用 Cargo 的 release 依赖与 rustc 参数，用同一份源码的临时副本直接运行两项探针，opt-level 3、64 个代码生成单元、单线程 Tokio 调度器。未运行完整 release 测试套件。服务器为 test profile。CPU 频率与调度未固定。

Test uses Cargo library tests without debug symbols. Optimized probes reuse Cargo release dependencies and compiler arguments. Temporary source copies run the two probes directly at opt-level 3 with 64 codegen units and current-thread Tokio. This does not exercise the entire release suite. Servers use the test profile. CPU frequency and scheduling were uncontrolled.

## 慢读发生在哪里 / Where reads wait

在同一目录同步释放读写线程，屏障不决定获锁顺序。诊断时以 100 µs 为描述性分界，按每个样本的两次实际等待分类。没有样本两次同时达到阈值。先在样本内相加，再对 150 个和取分位数。

The barrier releases both threads without choosing a winner. Use 100 µs as a descriptive threshold for each measured acquisition. No sample crosses it twice. Compute percentiles of 150 per-sample sums of both waits.

| 构建 / build | 版本 / arm | 首次 / first ≥100 µs | 扫描 / scan ≥100 µs | 两者均低 / neither | 总等待 µs / combined p50 / p95 |
|---|---|---:|---:|---:|---:|
| Test | A | 149 | 1 | 0 | 10842.92 / 11839.00 |
| Test | B | 147 | 0 | 3 | 6555.79 / 7528.83 |
| Optimized | A | 24 | 3 | 123 | 0.08 / 2291.04 |
| Optimized | B | 11 | 13 | 126 | 0.08 / 2182.92 |

优化构建首次取锁的中位数两端均为 42 ns。首次等待的 p95 从 2.291 ms 降至 1.866 ms，扫描取锁的 p95 从 42 ns 升至 1.683 ms。写锁持有中位数从 2.071 ms 降至 1.786 ms，五对中四对同向，范围重叠。写者获取锁的 p95 从 0.434 ms 增至 0.634 ms。仅看首次读锁会漏掉后续竞争。

In the optimized diagnostic both median first reads took 42 ns. First-lock p95 fell from 2.291 to 1.866 ms while scan-lock p95 rose from 42 ns to 1.683 ms. Writer hold medians fell from 2.071 to 1.786 ms with four of five pairs agreeing and overlapping ranges. Writer acquisition p95 rose from 0.434 to 0.634 ms. The first read alone misses contention at the later scan.

无插桩时，首次五对的并发读取 p95 为 1.380 → 2.414 ms，复测五对为 3.803 → 2.802 ms。首组写入日志早于读取日志的样本为 6 → 17，其中 B 的第二轮贡献 15 个。这一组内读取 p50 为 3.482 → 2.404 ms，其余样本为 1.238 → 0.947 ms。读取日志在序列化后打印，日志顺序不能证明获锁顺序。组别比例变化足以改变 p95 落在哪一组。保留首组和复测，不据此认定长尾稳定改善。

Uninstrumented concurrent read p95 moved from 1.380 to 2.414 ms on the first five pairs and from 3.803 to 2.802 ms on the repeat. In the first run the write log preceded the read log in 6 → 17 samples, including 15 in B’s second round. Median read times in this group were 3.482 → 2.404 ms. Other samples took 1.238 → 0.947 ms. Read logging follows serialization, so log order cannot establish acquisition order. A change in group frequency can shift the 95th percentile between groups. Both runs are retained. The tail remains unsettled.

| 优化构建 / optimized | 读取超过 2 ms / reads >2 ms A → B | p95 ms A → B | p99 ms A → B |
|---|---:|---:|---:|
| 首组 / first, n=150 | 6 → 17 | 1.380 → 2.414 | 4.012 → 3.314 |
| 复测 / repeat, n=150 | 17 → 14 | 3.803 → 2.802 | 4.546 → 3.648 |
| 扩展 / extended, n=600 | 43 → 29 | 3.376 → 1.330 | 4.357 → 3.318 |

两次读锁都可能出现毫秒级等待。若继续优化，应先固定读写到达顺序，分别测写者先到、读者先到及写者在两次读取之间到达，再决定是否合并读取。现有数据不足以支持更改授权快照边界。

Either acquisition can block for milliseconds. A follow-up should control arrival order and measure writer first, reader first and a writer arriving between the two reads before considering a combined read. Current evidence does not justify changing authorization snapshot boundaries.

## 无插桩结果 / Uninstrumented results

Test 首组的 1 行和 2 行初装 p50 分别多 0.334 和 0.604 µs，五对均较慢。复测差距缩到 0.209 和 0.125 µs，两组范围都重叠。优化构建扩展组初装 1 行 0.917 → 0.916 µs、2 行 1.666 → 1.542 µs。小批写入没有一致的改善。稀疏和空结果在扩展组 p95 略升。最终序列化单独计时。

Test initially added 0.334 and 0.604 µs to median installation of one and two rows across all five pairs. Repeat differences shrank to 0.209 and 0.125 µs with overlapping ranges. The optimized extension measured 0.917 → 0.916 µs for one row and 1.666 → 1.542 µs for two. Small writes show no consistent gain. Sparse and empty p95 increased slightly in the extension. Byte serialization is timed separately.

| 场景 / Case | 检查条目 / Inspected | 返回行 / Rows | 响应字节 / Response B |
|---|---:|---:|---:|
| dense, reader, reader2 | 1000 | 1000 | 428866 |
| sparse | 1000 | 10 | 4156 |
| empty | 1000 | 0 | 67 |
| during_write | 1000 | 1000 | 428866 / 429866 |
| channels | 129 | 128 | 81218 |

并发替换时，版本从一位变两位，每行多一字节。两版所有组的行数和对应字节数一致。dense、sparse 和 empty 使用相同目录。两个 reader 是同一轮两条线程。describe 只计构造，serialize 只计最终字节。数值前缀是安装、替换、发现、撤回循环中的目录大小。

Two-digit revisions add one byte per row under replacement. Row counts and sizes match across arms. Dense, sparse and empty scopes share a directory. Reader and reader2 are the two threads in a pair. Describe builds the response, serialize emits its bytes. Numeric prefixes refer to lifecycle loop sizes.

### Test · opt-level 0

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 2/describe | 14.75 [14.46–15.04] | 18.17 | 13.88 [13.46–14.42] | 15.79 | 1.06 | 5/5 |
| 1/describe | 9.42 [9.29–9.67] | 11.88 | 8.90 [8.75–9.15] | 11.33 | 1.06 | 5/5 |
| 100/describe | 465.56 [452.94–475.33] | 494.00 | 404.31 [400.48–420.19] | 434.88 | 1.15 | 5/5 |
| 1000/describe | 4603.31 [4461.90–4704.23] | 4894.08 | 4086.33 [4009.19–4220.67] | 4421.04 | 1.13 | 5/5 |
| dense/describe | 4502.48 [4453.02–4573.42] | 4721.21 | 4031.96 [3971.10–4252.56] | 4509.75 | 1.12 | 5/5 |
| sparse/describe | 95.88 [95.25–96.69] | 106.08 | 93.08 [91.71–95.31] | 102.58 | 1.03 | 4/5 |
| empty/describe | 51.12 [50.40–51.52] | 55.83 | 52.02 [50.56–52.67] | 59.33 | 0.98 | 0/5 |
| channels/describe | 1129.31 [1118.44–1164.94] | 1231.21 | 1075.04 [1058.54–1117.52] | 1193.33 | 1.05 | 5/5 |
| reader/describe | 7308.54 [7228.48–7421.75] | 7820.00 | 6675.92 [6523.92–7003.27] | 7240.08 | 1.09 | 5/5 |
| reader2/describe | 7280.19 [7206.27–7403.83] | 7886.00 | 6668.46 [6543.25–7008.00] | 7262.25 | 1.09 | 5/5 |
| during_write/describe | 14891.46 [14815.02–14948.52] | 15948.50 | 10652.90 [10443.40–11234.04] | 12033.96 | 1.40 | 5/5 |
| dense/serialize | 8993.71 [8928.88–9083.29] | 9228.42 | 9013.08 [8927.94–9296.02] | 9523.29 | 1.00 | 2/5 |
| sparse/serialize | 88.00 [87.79–88.04] | 96.79 | 89.10 [88.27–93.67] | 103.17 | 0.99 | 0/5 |
| empty/serialize | 2.04 [2.04–2.08] | 2.21 | 2.08 [2.04–2.10] | 2.62 | 0.98 | 1/5 |
| channels/serialize | 1686.02 [1674.79–1724.25] | 1767.54 | 1694.88 [1664.33–1756.44] | 1813.50 | 0.99 | 2/5 |
| reader/serialize | 9207.65 [9152.06–9356.25] | 9595.25 | 9310.19 [9137.75–9633.46] | 9810.12 | 0.99 | 2/5 |
| reader2/serialize | 9214.48 [9148.40–9305.77] | 9650.12 | 9297.81 [9137.60–9696.19] | 9770.67 | 0.99 | 2/5 |
| during_write/serialize | 9069.52 [9010.23–9092.21] | 9567.33 | 9154.23 [8983.42–9503.06] | 9669.38 | 0.99 | 1/5 |
| 2/install | 8.52 [8.42–8.58] | 10.75 | 9.12 [8.92–9.31] | 11.58 | 0.93 | 0/5 |
| 2/replace | 18.54 [18.33–18.69] | 22.83 | 14.62 [14.12–15.15] | 18.17 | 1.27 | 5/5 |
| 2/withdraw | 10.00 [9.88–10.12] | 12.54 | 9.42 [9.15–9.73] | 11.88 | 1.06 | 5/5 |
| 1/install | 5.42 [5.33–5.50] | 6.96 | 5.75 [5.67–5.81] | 7.29 | 0.94 | 0/5 |
| 1/replace | 10.71 [10.62–10.81] | 13.58 | 8.46 [8.33–8.65] | 10.83 | 1.27 | 5/5 |
| 1/withdraw | 6.29 [6.21–6.33] | 7.96 | 5.75 [5.67–5.96] | 7.42 | 1.09 | 5/5 |
| 100/install | 345.90 [338.65–354.10] | 370.71 | 318.50 [311.67–333.12] | 355.04 | 1.09 | 5/5 |
| 100/replace | 904.67 [877.67–929.90] | 959.79 | 597.62 [588.75–624.02] | 643.04 | 1.51 | 5/5 |
| 100/withdraw | 415.96 [406.12–429.67] | 448.33 | 333.02 [329.75–347.77] | 357.46 | 1.25 | 5/5 |
| 1000/install | 3983.71 [3830.12–4098.04] | 4616.21 | 3289.29 [3198.67–3403.10] | 3829.29 | 1.21 | 5/5 |
| 1000/replace | 10277.44 [9855.38–10624.48] | 11510.17 | 6245.06 [6039.50–6513.69] | 7270.83 | 1.65 | 5/5 |
| 1000/withdraw | 4877.60 [4658.06–5011.67] | 5385.83 | 3502.98 [3407.94–3679.48] | 4423.75 | 1.39 | 5/5 |
| during_write/replace | 10181.15 [10126.69–10223.58] | 10956.50 | 6425.52 [6299.87–6776.58] | 7528.58 | 1.58 | 5/5 |

### Optimized · opt-level 3

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 2/describe | 3.00 [2.85–3.08] | 5.08 | 2.38 [2.27–2.50] | 4.00 | 1.26 | 5/5 |
| 1/describe | 1.58 [1.54–1.62] | 1.71 | 1.33 [1.25–1.38] | 1.62 | 1.19 | 5/5 |
| 100/describe | 109.54 [106.31–113.12] | 121.67 | 85.25 [84.25–89.88] | 97.75 | 1.28 | 5/5 |
| 1000/describe | 1032.58 [1021.10–1088.62] | 1153.75 | 814.00 [798.81–823.60] | 856.33 | 1.27 | 5/5 |
| dense/describe | 985.73 [971.52–996.85] | 1028.29 | 772.83 [762.10–779.19] | 816.12 | 1.28 | 5/5 |
| sparse/describe | 17.02 [16.62–17.65] | 19.71 | 14.46 [14.29–14.79] | 15.17 | 1.18 | 5/5 |
| empty/describe | 7.29 [7.21–7.38] | 7.46 | 6.79 [6.62–6.83] | 7.67 | 1.07 | 5/5 |
| channels/describe | 194.58 [189.35–204.08] | 213.96 | 164.98 [158.71–169.08] | 174.79 | 1.18 | 5/5 |
| reader/describe | 2201.77 [2078.21–2263.48] | 2437.75 | 1852.98 [1662.44–1904.52] | 2021.46 | 1.19 | 5/5 |
| reader2/describe | 2195.17 [2069.52–2258.52] | 2464.29 | 1863.12 [1683.87–1913.96] | 2041.38 | 1.18 | 5/5 |
| during_write/describe | 1238.83 [1221.79–1258.46] | 1379.62 | 951.96 [929.29–1669.98] | 2414.33 | 1.30 | 4/5 |
| dense/serialize | 304.90 [301.40–311.81] | 333.04 | 307.77 [302.31–309.58] | 324.83 | 0.99 | 2/5 |
| sparse/serialize | 3.50 [3.42–3.58] | 3.88 | 3.54 [3.48–3.58] | 3.62 | 0.99 | 1/5 |
| empty/serialize | 0.08 [0.08–0.08] | 0.12 | 0.08 [0.08–0.08] | 0.12 | 1.01 | 4/5 |
| channels/serialize | 57.29 [56.46–58.85] | 65.50 | 58.21 [57.08–59.85] | 62.42 | 0.98 | 1/5 |
| reader/serialize | 324.92 [316.73–334.71] | 359.46 | 325.42 [318.10–336.40] | 355.83 | 1.00 | 2/5 |
| reader2/serialize | 323.46 [317.69–330.10] | 355.79 | 324.58 [319.65–335.54] | 359.71 | 1.00 | 2/5 |
| during_write/serialize | 316.67 [314.46–325.15] | 346.29 | 322.58 [317.54–338.27] | 348.96 | 0.98 | 1/5 |
| 2/install | 1.67 [1.62–1.67] | 2.08 | 1.58 [1.54–1.58] | 2.00 | 1.05 | 5/5 |
| 2/replace | 3.42 [3.33–3.48] | 3.88 | 2.56 [2.50–2.58] | 3.21 | 1.33 | 5/5 |
| 2/withdraw | 1.67 [1.58–1.67] | 2.00 | 1.54 [1.54–1.58] | 1.92 | 1.08 | 5/5 |
| 1/install | 0.96 [0.92–0.96] | 1.12 | 0.92 [0.88–0.96] | 1.21 | 1.05 | 3/5 |
| 1/replace | 1.88 [1.79–1.88] | 2.04 | 1.46 [1.42–1.50] | 1.79 | 1.29 | 5/5 |
| 1/withdraw | 0.92 [0.88–0.92] | 0.96 | 0.83 [0.83–0.88] | 1.08 | 1.10 | 4/5 |
| 100/install | 73.10 [70.94–75.44] | 81.79 | 62.67 [61.46–65.56] | 74.79 | 1.17 | 5/5 |
| 100/replace | 168.60 [163.19–172.67] | 182.54 | 112.67 [110.06–118.42] | 124.21 | 1.50 | 5/5 |
| 100/withdraw | 76.44 [74.98–77.54] | 85.50 | 64.56 [63.75–68.19] | 75.92 | 1.18 | 5/5 |
| 1000/install | 818.94 [797.04–949.83] | 1091.33 | 649.81 [633.04–679.04] | 745.17 | 1.26 | 5/5 |
| 1000/replace | 1835.50 [1807.15–2115.25] | 2304.04 | 1197.92 [1173.65–1229.65] | 1323.54 | 1.53 | 5/5 |
| 1000/withdraw | 877.00 [852.67–1041.08] | 1219.88 | 689.42 [680.33–702.92] | 775.38 | 1.27 | 5/5 |
| during_write/replace | 2167.98 [2140.81–2308.98] | 2611.12 | 1542.10 [1521.79–1650.27] | 1798.54 | 1.41 | 5/5 |

### Optimized · independent repeat / 独立复测

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 1000/describe | 1056.67 [1045.56–1116.58] | 1435.46 | 830.08 [821.17–849.25] | 1015.54 | 1.27 | 5/5 |
| dense/describe | 1073.71 [992.88–1105.98] | 1373.50 | 773.31 [762.90–846.52] | 1087.29 | 1.39 | 5/5 |
| sparse/describe | 16.98 [16.60–17.23] | 18.75 | 14.62 [14.44–15.29] | 18.33 | 1.16 | 5/5 |
| empty/describe | 7.33 [7.25–7.40] | 9.29 | 6.77 [6.62–6.96] | 8.33 | 1.08 | 5/5 |
| channels/describe | 191.27 [188.27–201.92] | 221.54 | 160.92 [158.42–165.15] | 180.75 | 1.19 | 5/5 |
| reader/describe | 2391.90 [2025.27–2493.98] | 3000.96 | 1966.00 [1908.73–2307.38] | 2597.21 | 1.22 | 4/5 |
| reader2/describe | 2387.88 [2028.71–2494.56] | 2989.75 | 1980.00 [1903.94–2318.19] | 2618.96 | 1.21 | 4/5 |
| during_write/describe | 1256.23 [1243.90–1471.46] | 3803.38 | 1002.73 [968.60–1101.77] | 2802.29 | 1.25 | 5/5 |
| 2/install | 1.67 [1.54–1.92] | 2.21 | 1.58 [1.50–1.62] | 2.00 | 1.05 | 4/5 |
| 1/install | 0.96 [0.90–0.96] | 1.21 | 0.92 [0.88–0.92] | 1.04 | 1.05 | 4/5 |
| 100/install | 73.29 [71.17–75.31] | 86.50 | 61.83 [61.25–62.35] | 71.75 | 1.19 | 5/5 |
| 1000/install | 900.25 [866.54–958.50] | 1299.62 | 711.31 [678.92–748.10] | 1037.38 | 1.27 | 5/5 |
| 1000/replace | 1958.58 [1871.67–2091.94] | 3536.50 | 1260.02 [1217.04–1378.58] | 2134.04 | 1.55 | 5/5 |
| 1000/withdraw | 963.67 [889.96–1063.52] | 1894.25 | 739.81 [696.75–849.27] | 1350.08 | 1.30 | 5/5 |
| during_write/replace | 2265.50 [2201.58–2534.10] | 3081.38 | 1948.87 [1741.81–2248.46] | 2545.50 | 1.16 | 4/5 |

### Optimized · 20 pairs / 20 对

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 1000/describe | 1033.92 [1013.19–1100.98] | 1176.46 | 820.67 [797.04–863.90] | 915.75 | 1.26 | 20/20 |
| dense/describe | 992.58 [973.92–1056.54] | 1132.29 | 775.42 [755.88–833.75] | 865.46 | 1.28 | 20/20 |
| sparse/describe | 16.88 [15.56–17.42] | 17.71 | 14.46 [13.67–15.46] | 17.88 | 1.17 | 20/20 |
| empty/describe | 7.29 [7.08–7.62] | 7.79 | 6.71 [6.21–7.17] | 8.50 | 1.09 | 20/20 |
| channels/describe | 191.71 [187.90–207.73] | 219.38 | 161.21 [155.96–166.81] | 178.75 | 1.19 | 20/20 |
| reader/describe | 2160.65 [2027.48–2641.27] | 2710.92 | 1864.73 [1614.06–2116.00] | 2086.92 | 1.16 | 20/20 |
| reader2/describe | 2161.04 [2032.92–2686.73] | 2716.54 | 1871.21 [1607.83–2131.23] | 2090.54 | 1.15 | 20/20 |
| during_write/describe | 1239.48 [1217.62–1675.88] | 3375.92 | 964.81 [940.52–1059.98] | 1330.12 | 1.28 | 20/20 |
| 2/install | 1.67 [1.58–1.92] | 2.12 | 1.54 [1.46–1.62] | 1.96 | 1.08 | 18/20 |
| 1/install | 0.92 [0.88–1.04] | 1.21 | 0.92 [0.88–1.17] | 1.21 | 1.00 | 13/20 |
| 100/install | 71.46 [70.38–74.98] | 80.88 | 62.27 [60.92–65.50] | 71.04 | 1.15 | 20/20 |
| 1000/install | 822.50 [772.90–991.81] | 1078.58 | 690.37 [637.48–786.50] | 866.46 | 1.19 | 20/20 |
| 1000/replace | 1836.54 [1778.06–2150.60] | 2396.17 | 1227.75 [1181.77–1380.79] | 1621.25 | 1.50 | 20/20 |
| 1000/withdraw | 874.92 [839.29–1053.17] | 1341.04 | 710.58 [672.38–805.88] | 938.17 | 1.23 | 20/20 |
| during_write/replace | 2206.19 [2129.31–2771.04] | 3100.62 | 1590.25 [1511.46–1914.27] | 2194.92 | 1.39 | 20/20 |

### Test · small writes / 小规模写入复测

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 1000/describe | 4489.31 [4434.23–4537.06] | 4705.12 | 4051.31 [3993.54–4258.73] | 4624.38 | 1.11 | 5/5 |
| dense/describe | 4605.90 [4422.33–4708.79] | 5229.83 | 4080.79 [4041.02–4204.92] | 4369.83 | 1.13 | 5/5 |
| sparse/describe | 97.48 [91.19–98.58] | 105.33 | 92.67 [90.31–97.62] | 105.83 | 1.05 | 4/5 |
| empty/describe | 52.92 [51.71–54.62] | 58.04 | 51.88 [50.42–52.35] | 56.33 | 1.02 | 4/5 |
| channels/describe | 1122.73 [1111.31–1138.17] | 1208.67 | 1065.73 [1052.44–1084.40] | 1139.25 | 1.05 | 5/5 |
| reader/describe | 7277.27 [7138.81–7848.94] | 8125.12 | 6691.94 [6587.31–7046.02] | 7493.12 | 1.09 | 5/5 |
| reader2/describe | 7289.02 [7115.02–7865.00] | 8121.08 | 6692.19 [6599.81–7013.04] | 7565.38 | 1.09 | 5/5 |
| during_write/describe | 14841.44 [14653.00–15475.31] | 16899.38 | 10531.15 [10266.69–11916.12] | 12826.75 | 1.41 | 5/5 |
| 2/install | 8.27 [7.96–8.71] | 10.17 | 8.40 [8.17–8.90] | 11.38 | 0.99 | 2/5 |
| 1/install | 5.42 [5.12–5.54] | 6.79 | 5.62 [5.17–5.67] | 6.75 | 0.96 | 1/5 |
| 100/install | 343.40 [340.67–347.56] | 367.67 | 319.79 [312.62–336.35] | 354.58 | 1.07 | 5/5 |
| 1000/install | 3863.08 [3820.69–3940.35] | 4198.58 | 3247.33 [3183.98–3428.79] | 4193.88 | 1.19 | 5/5 |
| 1000/replace | 9961.94 [9809.06–10289.87] | 10580.46 | 6184.25 [6050.02–6628.90] | 8728.79 | 1.61 | 5/5 |
| 1000/withdraw | 4714.85 [4640.31–4889.04] | 5255.62 | 3466.04 [3419.29–3807.50] | 4532.83 | 1.36 | 5/5 |
| during_write/replace | 10221.19 [10059.17–10744.87] | 12121.96 | 6384.50 [6196.85–7177.69] | 8445.42 | 1.60 | 5/5 |

### 进程成本 / Process cost

五对独立 Test 进程单跑矩阵，使用 macOS /usr/bin/time -l。CPU 中位数下降，峰值常驻范围重叠。 / Five pairs of Test processes ran only the matrix under macOS /usr/bin/time -l. Median CPU time fell. Peak resident ranges overlap.

| 指标 / Metric | A p50 [min–max] | B p50 [min–max] |
|---|---:|---:|
| 用户 + 系统 / CPU s | 3.05 [3.01–3.09] | 2.82 [2.79–2.85] |
| 墙钟 / elapsed s | 2.43 [2.39–2.70] | 2.23 [2.21–2.43] |
| 峰值常驻 / max RSS MiB | 86.64 [82.20–94.95] | 83.59 [82.42–90.16] |

## 分段和分配 / Stage costs and allocation requests

[诊断补丁](../../../scripts/resource_discovery_trace.patch) 只进独立二进制。线程本地计数器记录分配和重分配请求，字节是请求量，不代表常驻内存。每个场景取五对，每轮 30 个样本，计时本身影响线程竞争。所有端到端判断使用无插桩数据。

The [diagnostic patch](../../../scripts/resource_discovery_trace.patch) runs in separate binaries. Thread-local counters record allocations and reallocations. Requested bytes differ from resident memory. Each case uses five pairs of 30 measured samples per arm. Instrumentation changes the race. Only uninstrumented runs support end-to-end conclusions.

- 先由浏览器 Provider 查询经过 `entry_lock`，再由目录扫描经过 `read_lock`。两次读取同一把锁。`total` 已包含这两项。 / The browser provider lookup acquires the registry read lock first. The scan acquires it again. Both waits are inside total.
- `held` 包含 `preflight`、`ownership_commit` 和 `publish`。`ownership_commit`又包含 `tree_preflight` 和 `tree_commit`。父子行不可相加。 / The writer holds the lock across preflight, ownership commit and publication. The two tree stages nest inside ownership commit. Do not add parent and child timings.
- B 把两张表的 1,609,744 字节申请移到锁前。按一次成功替换的 `prepare` 与 `held` 计数，24,032 → 14,005 次，4,716,228 → 3,378,036 字节。此处不含上游声明准备、解锁后清理和通知。 / B reserves two tables before acquiring the lock. Across preparation and lock hold, a successful replacement requests 4,716,228 → 3,378,036 bytes in 24,032 → 14,005 allocations. This excludes input construction, post-unlock cleanup and notification.

### 局部选型 / Local experiment

1,000 个合成描述符的局部实验使用相同形状和字节断言。以下为单轮、预热 5 次后 30 次的 p50，单位 µs，仅用于筛选实现。 / A synthetic batch of 1,000 descriptors with byte checks guided selection. These are single-run medians in µs after five warmups and 30 samples. The complete probes below test the selection.

| 写法 / variant | Test 旧 → 新 / old → new | Optimized 旧 → 新 / old → new |
|---|---:|---:|
| 数组迭代与 hex::encode / array iteration | 3405 → 3499 | 542 → 470 |
| 数组与 hex::encode_to_slice / slice output | 3317 → 3312 | 534 → 363 |
| 数组与定长指纹 / fixed fingerprint | 3208 → 2976 | 522 → 360 |
| 直接插入与定长指纹 / direct insertion | 3252 → 2670 | 543 → 323 |

### Test · 分段 / stages

| 阶段 / stage | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | 分配次数 / requests A → B | 请求字节 / bytes A → B |
|---|---:|---:|---:|---:|---:|---:|---:|
| dense/scan | 559.667 [550.645–579.253] | 655.013 | 583.710 [572.296–630.192] | 657.957 | 0.959 | 9 → 9 | 1030176 → 1030176 |
| dense/read_lock | 0.083 [0.083–0.083] | 0.167 | 0.042 [0.042–0.042] | 0.125 | 1.976 | 0 → 0 | 0 → 0 |
| dense/ownership | 830.234 [813.504–858.715] | 1068.706 | 828.124 [816.272–895.467] | 952.156 | 1.003 | 2000 → 2000 | 30900 → 30900 |
| dense/copy | 162.413 [158.940–168.957] | 199.969 | 159.758 [158.032–175.134] | 189.040 | 1.017 | 2000 → 2000 | 30900 → 30900 |
| dense/filter | 58.922 [52.950–67.656] | 92.870 | 48.684 [43.589–70.367] | 76.447 | 1.21 | 0 → 0 | 0 → 0 |
| dense/tree_lock | 33.337 [33.100–33.671] | 35.559 | 34.020 [33.389–34.689] | 35.885 | 0.98 | 0 → 0 | 0 → 0 |
| dense/sort | 297.459 [292.688–303.875] | 320.917 | 300.812 [292.125–306.896] | 320.750 | 0.989 | 0 → 0 | 0 → 0 |
| dense/channel | 2.917 [2.792–3.000] | 3.584 | 2.792 [2.750–3.167] | 3.667 | 1.045 | 0 → 0 | 0 → 0 |
| dense/wire | 3277.298 [3250.349–3307.700] | 3415.535 | 2734.336 [2710.528–2773.084] | 2854.726 | 1.199 | 25000 → 19000 | 2276500 → 2109900 |
| dense/schema | 388.238 [386.089–389.077] | 406.294 | 389.372 [382.167–400.416] | 408.653 | 0.997 | 8000 → 8000 | 698000 → 698000 |
| dense/json | 358.312 [356.104–361.354] | 385.917 | 293.562 [289.146–298.250] | 319.334 | 1.221 | 3004 → 3004 | 648653 → 648653 |
| dense/total | 6353.917 [6311.771–6458.083] | 7026.334 | 5732.458 [5675.708–6009.354] | 6160.750 | 1.108 | 40019 → 34019 | 4779253 → 4612653 |
| dense/entry_lock | 0.125 [0.104–0.125] | 0.417 | 0.084 [0.083–0.145] | 0.250 | 1.488 | 0 → 0 | 0 → 0 |
| sparse/wire | 33.708 [32.937–34.478] | 38.709 | 27.500 [27.334–29.124] | 31.917 | 1.226 | 250 → 190 | 22270 → 21000 |
| sparse/total | 279.896 [273.188–285.959] | 303.708 | 282.312 [278.166–296.417] | 303.375 | 0.991 | 413 → 353 | 51679 → 50409 |
| empty/total | 218.062 [211.480–220.708] | 233.416 | 225.937 [223.500–235.917] | 244.542 | 0.965 | 9 → 9 | 777 → 777 |
| prepare | 0.083 [0.083–0.084] | 0.125 | 1.625 [1.458–2.146] | 3.625 | 0.051 | 0 → 2 | 0 → 1609744 |
| write_lock | 0.208 [0.167–0.208] | 0.334 | 0.166 [0.125–0.208] | 0.333 | 1.253 | 0 → 0 | 0 → 0 |
| preflight | 2295.812 [2265.146–2350.771] | 2456.458 | 1363.479 [1340.917–1480.937] | 1583.167 | 1.684 | 6011 → 4000 | 1737264 → 61800 |
| ownership_commit | 6127.896 [6033.604–6245.083] | 6497.666 | 3195.541 [3170.334–3345.416] | 3517.375 | 1.918 | 10021 → 6003 | 2790364 → 1579692 |
| publish | 2421.833 [2333.687–2529.416] | 2757.542 | 1987.250 [1964.479–2234.834] | 2591.083 | 1.219 | 8000 → 4000 | 188600 → 126800 |
| held | 10842.812 [10666.166–11112.771] | 11834.333 | 6551.500 [6476.979–7036.376] | 7528.416 | 1.655 | 24032 → 14003 | 4716228 → 1768292 |
| tree_preflight | 4768.230 [4695.520–4860.126] | 4996.375 | 2479.688 [2457.874–2588.521] | 2714.416 | 1.923 | 8020 → 4002 | 2423464 → 1212792 |
| tree_commit | 1356.479 [1336.792–1378.688] | 1438.459 | 718.854 [710.312–739.479] | 781.583 | 1.887 | 2001 → 2001 | 366900 → 366900 |
| during_write/read_lock | 0.208 [0.167–0.250] | 0.417 | 0.125 [0.125–0.209] | 0.292 | 1.664 | 0 → 0 | 0 → 0 |
| during_write/total | 17294.375 [17053.333–17732.605] | 18497.333 | 12290.459 [12207.209–13082.833] | 13956.667 | 1.407 | 40019 → 34019 | 4779253 → 4612653 |
| during_write/entry_lock | 10842.729 [10669.541–11116.125] | 11838.583 | 6555.687 [6473.500–7036.625] | 7528.708 | 1.654 | 0 → 0 | 0 → 0 |
| channels/channel | 437.416 [431.750–444.625] | 461.250 | 440.562 [431.646–456.584] | 467.917 | 0.993 | 387 → 387 | 53512 → 53512 |
| channels/wire | 540.730 [532.684–544.870] | 564.498 | 468.352 [458.005–478.041] | 491.704 | 1.155 | 4352 → 3456 | 398720 → 366080 |
| channels/total | 1395.625 [1388.646–1416.083] | 1453.792 | 1319.479 [1301.500–1345.396] | 1383.083 | 1.058 | 7187 → 6291 | 805681 → 773041 |

### Optimized · 分段 / stages

| 阶段 / stage | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | 分配次数 / requests A → B | 请求字节 / bytes A → B |
|---|---:|---:|---:|---:|---:|---:|---:|
| dense/scan | 129.554 [127.913–134.295] | 177.578 | 136.407 [129.696–143.050] | 196.768 | 0.95 | 9 → 9 | 1030176 → 1030176 |
| dense/read_lock | 0.041 [0.000–0.041] | 0.042 | 0.000 [0.000–0.021] | 0.042 | — | 0 → 0 | 0 → 0 |
| dense/ownership | 150.261 [146.315–155.363] | 211.927 | 163.326 [149.994–170.335] | 266.624 | 0.92 | 2000 → 2000 | 30900 → 30900 |
| dense/copy | 36.346 [35.520–37.586] | 47.111 | 36.691 [35.317–38.143] | 50.858 | 0.991 | 2000 → 2000 | 30900 → 30900 |
| dense/filter | 18.980 [18.127–19.987] | 40.404 | 22.291 [18.877–24.196] | 51.489 | 0.851 | 0 → 0 | 0 → 0 |
| dense/tree_lock | 19.308 [18.919–19.438] | 20.874 | 19.403 [18.977–19.631] | 21.725 | 0.995 | 0 → 0 | 0 → 0 |
| dense/sort | 100.000 [96.500–102.042] | 124.416 | 105.208 [97.896–116.312] | 134.667 | 0.95 | 0 → 0 | 0 → 0 |
| dense/channel | 0.584 [0.583–0.584] | 0.792 | 0.625 [0.605–0.625] | 0.875 | 0.934 | 0 → 0 | 0 → 0 |
| dense/wire | 580.741 [565.420–593.068] | 652.220 | 386.856 [379.154–398.921] | 451.053 | 1.501 | 25000 → 19000 | 2276500 → 2109900 |
| dense/schema | 96.547 [95.384–97.644] | 103.775 | 92.246 [90.243–93.766] | 105.280 | 1.047 | 8000 → 8000 | 698000 → 698000 |
| dense/json | 43.292 [42.291–44.125] | 53.917 | 35.166 [33.792–38.395] | 49.542 | 1.231 | 3004 → 3004 | 648653 → 648653 |
| dense/total | 1269.583 [1239.771–1287.354] | 1531.000 | 1091.626 [1047.375–1132.876] | 1404.208 | 1.163 | 40019 → 34019 | 4779253 → 4612653 |
| dense/entry_lock | 0.041 [0.000–0.041] | 0.083 | 0.042 [0.041–0.042] | 0.084 | 0.976 | 0 → 0 | 0 → 0 |
| sparse/wire | 5.792 [5.627–5.916] | 7.375 | 3.834 [3.751–3.958] | 4.043 | 1.51 | 250 → 190 | 22270 → 21000 |
| sparse/total | 60.625 [60.312–63.292] | 75.375 | 59.709 [58.583–61.209] | 66.209 | 1.015 | 413 → 353 | 51679 → 50409 |
| empty/total | 48.917 [48.750–50.875] | 57.209 | 50.166 [49.375–51.812] | 71.583 | 0.975 | 9 → 9 | 777 → 777 |
| during_write/read_lock | 0.041 [0.041–0.041] | 0.042 | 0.042 [0.041–0.042] | 1683.083 | 0.976 | 0 → 0 | 0 → 0 |
| during_write/total | 1503.062 [1486.833–1527.875] | 3823.875 | 1294.417 [1237.376–1474.354] | 3678.875 | 1.161 | 40019 → 34019 | 4779253 → 4612653 |
| during_write/entry_lock | 0.042 [0.041–0.042] | 2291.000 | 0.042 [0.041–0.042] | 1866.167 | 1.0 | 0 → 0 | 0 → 0 |
| prepare | 0.041 [0.000–0.041] | 0.042 | 0.980 [0.750–1.250] | 3.416 | 0.042 | 0 → 2 | 0 → 1609744 |
| write_lock | 386.750 [375.562–394.688] | 433.709 | 405.938 [390.750–423.396] | 633.958 | 0.953 | 0 → 0 | 0 → 0 |
| preflight | 407.666 [389.146–427.896] | 509.333 | 335.188 [287.646–378.271] | 471.166 | 1.216 | 6011 → 4000 | 1737264 → 61800 |
| ownership_commit | 908.771 [881.188–921.104] | 1084.375 | 570.562 [530.708–698.792] | 755.709 | 1.593 | 10021 → 6003 | 2790364 → 1579692 |
| publish | 735.021 [682.354–831.812] | 1201.792 | 798.521 [628.458–964.000] | 1205.709 | 0.92 | 8000 → 4000 | 188600 → 126800 |
| held | 2070.833 [1955.125–2214.000] | 2673.208 | 1785.583 [1448.542–2008.979] | 2322.417 | 1.16 | 24032 → 14003 | 4716228 → 1768292 |
| tree_preflight | 680.604 [656.479–693.667] | 778.458 | 429.584 [399.916–508.084] | 546.125 | 1.584 | 8020 → 4002 | 2423464 → 1212792 |
| tree_commit | 226.625 [222.542–232.396] | 291.500 | 135.333 [130.688–188.208] | 243.125 | 1.675 | 2001 → 2001 | 366900 → 366900 |
| channels/channel | 39.938 [39.312–40.646] | 45.584 | 38.854 [37.833–40.605] | 47.500 | 1.028 | 387 → 387 | 53512 → 53512 |
| channels/wire | 95.169 [93.480–97.105] | 107.211 | 67.751 [65.939–70.315] | 76.624 | 1.405 | 4352 → 3456 | 398720 → 366080 |
| channels/total | 228.792 [225.125–232.479] | 249.542 | 199.105 [193.333–203.438] | 226.417 | 1.149 | 7187 → 6291 | 805681 → 773041 |

## 行为和真实服务 / Behavior and real services

| 检查 / Check | A | B |
|---|---:|---:|
| 相关库测试 / focused library tests | 278 | 279 |
| 默认忽略，另跑 / ignored, run separately | 8/8 | 8/8 |
| Tool 投影示例 / projection example | 8/8 | 8/8 |
| 能力接线 / wiring audit | OK | OK |
| Gateway 授权、实时切换、Channel / authorization, live switch, channels | 3/3 | 3/3 |

两端失败数均为 0。A 的真实服务、飞书、Memory 和示例沿用[首轮 B](2026-12-12-zahir-discovery-performance.md)，生产代码相同。本轮另对两端各启动五轮真实服务。八项默认忽略测试包括独立可信安装的飞书 5 项、Memory 跨树和作用域 1 项及显式探针 2 项。B 新增对全部 256 个字节值的十六进制校验。构建仍有仓库警告。只运行相关测试，未做跨平台验证。

No failures in these checks. A reuses the [first-round B](2026-12-12-zahir-discovery-performance.md) server fixtures, Feishu, Memory and example results on identical production code. Both arms also ran five fresh real-server rounds. The eight ignored tests cover five Feishu cases in a disposable trusted installation, one Memory tree and scope case and two explicit probes. B adds a hex check covering every byte value. Build warnings remain. Coverage is focused and limited to macOS.

- [协议与并发](../../../src/gateway/handlers/capabilities/resource_probe.rs) 逐字节比对 Unicode、最大整数、指纹与嵌套字段，检查租约失效、迟到撤回、冲突不发布和事件数。[混合目录](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) 核验可见性、顺序、动态状态、游标与并发读取的相邻版本。 / Byte comparisons cover Unicode, maximum integers, fingerprints and nested fields. The probes check leases, late withdrawals, rollback, event counts, scope, ordering, live status, cursors and adjacent revisions.
- [注册表](../../../src/capability/provider_registry.rs) 覆盖换域、同批增删、版本耗尽。[所有权树](../../../src/capability/ownership.rs) 覆盖代次推进后按注册 nonce 替换和旧 claim 失效。 / Registry tests cover changes of scope, mixed batches and revision exhaustion. Tree tests exercise nonce checks after generation changes and invalidation of old claims.
- [Gateway 授权](../../../qa/gateway_authorization.py) 验证重放和过期票据均返回 401，令牌轮换撤回旧凭据。[网络夹具](../../../qa/gateway_network_live.py) 验证端口冲突和运行中切换。 / Replayed and expired tickets returned 401. Rotation revoked old credentials. Network fixtures checked port conflicts and live switching.

### 真实往返 / RPC round trips

[Channel 客户端](../../../qa/channels/measure_channel_discovery.py) 每轮每项预热 20 次、采样 200 次，计到客户端解析完成。表中 p50 和 p95 各取五轮分位数的中位数。字节数为客户端紧凑重编码的 result，不含 RPC 外层或帧。 / The client warms up 20 times and measures 200 calls per case through parsing. Report medians of five round percentiles. Size is the compact re-encoded result excluding the envelope and framing.

| 实例 / N | 接口 / method | 行 / rows | B / bytes | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | channels_list | 0 | 248 | 222.5 [190.0–227.6] | 267.9 | 215.0 [188.0–231.3] | 276.0 | 1.035 | 2/5 |
| 0 | describe_filtered | 0 | 30 | 557.3 [554.6–584.2] | 621.1 | 546.9 [518.6–566.4] | 592.7 | 1.019 | 4/5 |
| 0 | describe_full | 10 | 16481 | 1575.6 [1549.5–1682.4] | 1750.2 | 1563.7 [1528.9–1600.6] | 1791.5 | 1.008 | 3/5 |
| 1 | channels_list | 1 | 592 | 240.0 [237.6–254.4] | 301.9 | 243.7 [218.2–259.9] | 295.8 | 0.985 | 3/5 |
| 1 | describe_filtered | 1 | 662 | 598.4 [595.6–610.6] | 657.7 | 601.4 [572.2–614.6] | 668.1 | 0.995 | 2/5 |
| 1 | describe_full | 11 | 17114 | 1651.1 [1604.7–1698.3] | 1872.4 | 1605.0 [1587.5–1664.6] | 1776.5 | 1.029 | 4/5 |
| 16 | channels_list | 16 | 5775 | 560.3 [530.5–578.4] | 617.4 | 555.1 [539.0–587.9] | 607.0 | 1.009 | 1/5 |
| 16 | describe_filtered | 16 | 10163 | 1119.6 [1100.4–1166.3] | 1223.2 | 1119.1 [1091.2–1172.5] | 1222.8 | 1.0 | 3/5 |
| 16 | describe_full | 26 | 26615 | 2148.4 [2070.6–2174.4] | 2403.8 | 2169.2 [2117.9–2184.6] | 2380.2 | 0.99 | 1/5 |
| 128 | channels_list | 128 | 44557 | 2905.1 [2800.1–3090.4] | 3094.5 | 2891.2 [2822.5–2915.9] | 3085.6 | 1.005 | 4/5 |
| 128 | describe_filtered | 128 | 81199 | 4957.3 [4908.8–5058.4] | 5480.9 | 4919.3 [4842.1–5097.6] | 5285.1 | 1.008 | 3/5 |
| 128 | describe_full | 138 | 97651 | 6101.8 [5849.5–6204.3] | 6546.1 | 6044.5 [5874.7–6113.8] | 6476.4 | 1.009 | 4/5 |

128 个 Channel 的过滤查询五对仅三对更快，完整查询为四对。两者 p50 范围均重叠。10 轮签名回调收到 2,200 / 2,200。 / At 128 Channels the filtered query won three pairs and the full query won four. Both median ranges overlap. All 2,200 signed callbacks arrived across ten rounds.

## 复跑 / Reproduction

按[首轮复跑命令](2026-12-12-zahir-discovery-performance.md#复跑与原始数据--reproduction-and-evidence) 在两个临时工作树中构建 A `b310b50683` 和 B `8e6926c5c9`，两端分别使用所在提交的补丁。通用命令保留完整库测试二进制，链接布局和本轮优化探针有差异。另见[检查命令](../prompts/2026-12-12-zahir-discovery-performance.md)。

Use the [round-one commands](2026-12-12-zahir-discovery-performance.md#复跑与原始数据--reproduction-and-evidence) in disposable checkouts of A and B above, with each commit’s own patch. The portable commands keep the full library test harness, so link layout differs from the optimized probe. See also the [verification commands](../prompts/2026-12-12-zahir-discovery-performance.md).

```bash
python3 scripts/measure_resource_discovery.py "$OUT/extended" --pairs 20 --binaries "$OUT/release-a" "$OUT/release-b" >"$OUT/extended.csv"
```

在本工作树中可直接重算无插桩结果，或核验每个样本的锁记录。 / Replay uninstrumented results or check per-sample lock records in this worktree.

```bash
for run in debug opt repeat debug-repeat extended; do
  pairs=5
  if [ "$run" = extended ]; then pairs=20; fi
  python3 scripts/measure_resource_discovery.py "target/evidence/round2-$run" --pairs "$pairs" | cmp - "target/evidence/round2-$run.csv" || exit 1
done
python3 - <<'PY'
from pathlib import Path
from statistics import median
for prefix in ['trace2', 'opt-trace2']:
    for arm in ['a', 'final']:
        series = {key: [] for key in ['entry_lock', 'read_lock', 'held']}
        for i in range(1, 6):
            rows = {}
            for line in Path(f'target/evidence/{prefix}-{i}-{arm}.log').read_text().splitlines():
                r = line.split(',')
                if r[:2] == ['STAGE', 'during_write'] and r[3] in ('entry_lock', 'read_lock'):
                    assert int(r[4]) == 1
                    key, sample, ns = r[3], int(r[2]), int(r[5])
                elif r[0] == 'WRITER' and r[2] == 'held':
                    key, sample, ns = r[2], int(r[1]), int(r[3])
                else:
                    continue
                assert (key, sample) not in rows
                rows[key, sample] = ns
            assert len(rows) == 90
            for key in series:
                series[key].extend(rows[key, j] for j in range(5, 35))
        for key, values in series.items():
            print(prefix, arm, key, median(values), sorted(values)[142])
PY
```

原始数据在本机工作树 `target/evidence/`。另有 `cost2-{a,b}.txt`、`rpc2/`、`next/`、`final/`、`test2-{a,b}.log` 和 `wire*-{test,release}.log`。清理 target 会删除原始记录。WRITER 列依次为样本、阶段、纳秒、申请次数、申请字节。 / Raw logs are local to the ignored worktree target directory. Cleaning it removes the evidence. WRITER fields are sample, stage, ns, allocation count and requested bytes.
