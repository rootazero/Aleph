# Zahir 大目录发现实测 / Large-catalog discovery

[第二轮实测](2026-12-12-zahir-wire-and-replacement.md) 继续调查 Wire 编码和替换时的读锁等待。 / [Round two](2026-12-12-zahir-wire-and-replacement.md) measures wire encoding and read lock contention during replacement.

保留 [Gateway 响应组装改动](../../../src/gateway/handlers/capabilities.rs)。1,000 条 Search 全命中时，优化构建的响应构造 p50 由 2.668 降至 0.976 ms，p95 由 2.987 降至 1.037 ms。客户端另测 128 个 Channel 的过滤发现，test profile 往返 p50 由 6.565 降至 4.838 ms。空结果没有可靠收益。生产代码净增 7 行。未达到 100 倍或代码减半。

Keep the Gateway response assembly change. For 1,000 dense Search rows the optimized probe dropped from 2.668 to 0.976 ms p50 and from 2.987 to 1.037 ms p95. Separately, test-profile round trips for 128 filtered Channels dropped from 6.565 to 4.838 ms p50. Empty results showed no reliable gain. Production grew by seven lines. Neither aspirational target was reached.

分支 `codex/zahir-discovery-perf`。A 是同一基线加测试，B 仅改变编码。Rust Core 继续负责状态和授权。模式、路由与 Harness 保持原样。[研究记录](../../research/Everything-externally-composable-is-a-Capability.md) v3 曾把 Harness 称为 Zahir，本文遵循[现行架构](../../reference/ARCHITECTURE.md)，Zahir 指作用域能力访问接口。Graphify 限于 Capability 和 Gateway capabilities 处理器，两次刷新结果从 2,522 节点、7,719 条边变为 2,534 节点、7,745 条边。

A adds probes to main. B changes only encoding. Rust Core owns state and authorization. Modes, routing and Harness remain unchanged. Historical v3 terminology called the Harness Zahir. Here Zahir denotes scoped capability access per current Reference. Scoped Graphify refreshes covered Capability and the Gateway capabilities handlers only, yielding 2,522 / 2,534 nodes and 7,719 / 7,745 edges.

## 口径与判据 / Measurement and decision rule

2026-12-12，干净的本地 main `6bb9b9108bfc86fed6ef9382add7015df440a7b3`，macOS arm64，Mac15,10，14 核，36 GiB，rustc 1.99.1。原始 `resource_timings` 单轮复现 1,000 行 p50/p95 为 14.445/14.649 ms。上轮的 14.346 → 14.278 ms 范围重叠，只作历史背景。探针止于构造 RPC 响应，包含转成 JSON 值的成本。

Clean local main on the host above. The original 1,000-row probe reproduced 14.445/14.649 ms p50/p95 in one run. The [previous ranges](2026-12-12-zahir-registration.md) overlapped. Both measurements end at response construction, including JSON values.

每种构建先完成编译，随后按 AB、BA、AB、BA、AB 依次运行独立进程。每场景每轮预热 5 次，保留 30 次。合并 150 次取中位数和最近秩 p95，方括号是各轮中位数的最小值和最大值。倍率为 A 的 p50 除以 B 的 p50。按运行前约定，五对同向、各轮 p50 区间分离、p95 未变差且没有稳定写入回退，才报告该场景提速。两种构建分别判断。没有固定 CPU 频率或清空系统缓存。

Build first, then run separate processes in AB, BA, AB, BA, AB order per profile. Each case warms up five times per round. Pool 5 × 30 samples for median and nearest-rank p95. Brackets span the five round medians. Ratios divide A by B. The predeclared gate requires all five pairs to agree, disjoint median ranges, no worse p95 and no consistent write regression. Assess each profile separately. CPU frequency and OS caches were uncontrolled.

- [resource_timings](../../../src/gateway/handlers/capabilities/resource_probe.rs) 每次安装、同 ID 替换、发现、撤回，逐次核对事件和撤回后的空结果。2 行为 Gateway，其他规模为 Search。 / Each iteration installs, replaces the same IDs, describes and withdraws. It checks notifications and empty results outside the timer. Size 2 uses Gateway and all others use Search.
- [discovery_matrix](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) 在同一目录换作用域。两个线程在屏障后同时读，或一读一替换。写线程提前准备声明。并发读只能看到完整的旧批或新批，写完另读 10 行确认最新版本。屏障不保证抢锁顺序。 / Vary scope over one catalog. Release two readers or a reader and a writer from a barrier with the replacement batch prebuilt. Reads must see one entire adjacent revision. Read ten rows again after the write to verify freshness. Lock acquisition order varies.
- 单独计时 `serde_json::to_vec(&response)`，含 JSON-RPC 外层。Channel 夹具计客户端调用至解析返回，字节数由客户端紧凑重编码 result 得到，排除 RPC 外层和传输帧。 / Time final byte serialization separately, including the RPC envelope. Channel round trips end after the client parses the reply. Their size is the compact re-encoded result without framing or envelope.

## 为什么改这里 / Why this change

[响应组装函数](../../../src/gateway/handlers/capabilities.rs) 先对描述列表执行 `serde_json::to_value`，再把得到的树传入外层 `json!`。后者对插值表达式再次做值转换。实际类型 [CapabilityDescription](../../../shared/protocol/src/capability.rs) 只拥有 descriptor 和 schema 两个 JSON 值。B 穷尽解构这两个字段，把它们移入行对象，再将数组与游标移入结果。新增字段会触发编译错误，序列化属性变化由完整响应字节测试检测。现有两字段和 u64 游标可以直接构造值，删除了该处已无对应失败操作的 INVALID_PARAMS 分支。特殊项、工具、普通 Provider 和可选状态字段的筛选路径不变。

A called `to_value` on the list and interpolated the resulting tree into `json!`, converting it again. B exhaustively destructures the two owned JSON fields and moves them into each row. It moves the array and the u64 cursor into the envelope. This drops the fallible conversion and its error branch. A new field fails compilation. Byte comparisons guard serde attributes and order. Filtering and optional status projections stay in place.

在 1,000 行 Search 形状的独立组装实验中，旧两次转换分配 62,005 次，逐行用键值迭代器构造为 4,004 次，直接插入为 3,004 次。随后在真实函数中发现，外层仍用键值迭代器会把空结果从 9 次、777 B 增至 10 次、889 B。内外层共用直接插入后回到原值。该实验只决定实现选择，以下延迟表使用完整路径。

An isolated 1,000-row assembly comparison counted 62,005 allocation requests for the two conversions, 4,004 with per-row iterators and 3,004 with direct inserts. The first candidate still used an iterator for the envelope. On the full empty path this raised 9 requests and 777 B to 10 and 889 B. Sharing the direct insertion helper restored the original cost. Only the complete path supplies the latency tables.

[目录](../../../src/capability/provider_registry.rs) 仍逐条筛选。[授权与租约](../../../src/capability/zahir_facade.rs) 仍在每次调用中检查。Channel 仍在释放目录锁后按 ID 和代次关联状态。没有新缓存、索引、失效协议或跨调用者状态。普通读的分配集中在结果构造。并发替换另有首次读锁竞争，提前过滤或缓存授权均不能由本实验推出。减少持锁时间需要另测写入原子性与读取顺序。

The registry still scans entries and checks caller scope and ownership on each call. Channel joins by ID and generation run after releasing the directory lock. No new cache, index, invalidation protocol or shared authorization state. Result construction accounts for most allocation requests on dense reads. First-read lock contention during replacement is a separate issue. Shortening that critical section would require testing publication atomicity and read ordering.

## 无插桩对照 / Uninstrumented comparisons

| 场景 / Case | 检查条目 / Inspected | 返回行 / Rows | 响应字节 / Response B |
|---|---:|---:|---:|
| dense, reader, reader2 | 1000 | 1000 | 428866 |
| sparse | 1000 | 10 | 4156 |
| empty | 1000 | 0 | 67 |
| during_write | 1000 | 1000 | 428866 / 429866 |
| channels | 129 | 128 | 81218 |

并发替换时，版本从一位变两位，每行多一字节。两版所有组的行数和对应字节数一致。dense、sparse 和 empty 使用相同目录。两个 reader 是同一轮两条线程。describe 只计构造，serialize 只计最终字节。数值前缀是安装、替换、发现、撤回循环中的目录大小。

Two-digit revisions add one byte per row under replacement. Row counts and sizes match across arms. Dense, sparse and empty scopes share a directory. Reader and reader2 are the two threads in a pair. Describe builds the response, serialize emits its bytes. Numeric prefixes refer to lifecycle loop sizes.

两种构建的非空发现均满足五对同向、各轮区间分离、p95 下降。空查询仍遍历目录。单读最终序列化没有稳定改善。写操作未改，不能据单轮组间差异推断写入路径已被优化。未新增失效处理，撤销直接由原有所有权和代次约束生效。

Every nonempty discovery case has five wins, disjoint ranges and lower p95 in both builds. Empty scopes still scan the catalog. Single-reader byte serialization shows no reliable gain. Write code is unchanged, so the observed write differences do not establish a write optimization. Revocation continues to use existing ownership and generation checks with no additional invalidation step.

### Test · opt-level 0

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 2/describe | 37.29 [36.60–38.19] | 40.46 | 14.58 [14.33–15.08] | 16.62 | 2.56 | 5/5 |
| 1/describe | 20.21 [20.08–21.17] | 21.79 | 9.38 [9.19–9.77] | 10.21 | 2.16 | 5/5 |
| 100/describe | 1398.29 [1386.00–1453.81] | 1529.83 | 444.12 [440.67–458.23] | 463.71 | 3.15 | 5/5 |
| 1000/describe | 13999.73 [13842.85–14296.81] | 15040.71 | 4433.17 [4390.33–4477.25] | 4577.21 | 3.16 | 5/5 |
| dense/describe | 13962.37 [13848.96–14348.40] | 14671.58 | 4506.71 [4395.62–4612.35] | 5100.38 | 3.10 | 5/5 |
| sparse/describe | 195.48 [192.06–202.08] | 213.12 | 100.17 [98.77–100.48] | 106.21 | 1.95 | 5/5 |
| empty/describe | 51.79 [50.17–54.71] | 57.88 | 54.50 [53.81–54.65] | 60.62 | 0.95 | 1/5 |
| channels/describe | 2697.52 [2690.27–2756.46] | 2848.25 | 1108.06 [1100.96–1112.96] | 1186.50 | 2.43 | 5/5 |
| reader/describe | 18302.06 [18021.83–18528.58] | 20379.04 | 7274.40 [7238.92–7383.00] | 7623.29 | 2.52 | 5/5 |
| reader2/describe | 18314.12 [18017.06–18524.31] | 20332.46 | 7251.04 [7232.10–7385.15] | 7611.71 | 2.53 | 5/5 |
| during_write/describe | 24533.67 [24355.94–24667.48] | 26497.04 | 14808.06 [14686.54–15047.23] | 15530.33 | 1.66 | 5/5 |
| dense/serialize | 8983.12 [8908.88–9203.79] | 9306.29 | 9029.29 [8922.19–9188.33] | 9388.62 | 0.99 | 4/5 |
| sparse/serialize | 88.81 [88.00–92.44] | 102.25 | 89.73 [87.71–90.19] | 95.92 | 0.99 | 2/5 |
| empty/serialize | 2.08 [2.04–2.12] | 2.50 | 2.04 [2.02–2.08] | 2.38 | 1.02 | 3/5 |
| channels/serialize | 1658.08 [1651.77–1672.71] | 1704.46 | 1658.58 [1653.63–1672.75] | 1720.29 | 1.00 | 1/5 |
| reader/serialize | 9562.79 [9375.62–9663.27] | 9885.04 | 9233.58 [9137.77–9411.83] | 9525.58 | 1.04 | 5/5 |
| reader2/serialize | 9524.27 [9335.35–9642.00] | 9923.17 | 9231.31 [9130.56–9428.69] | 9632.17 | 1.03 | 5/5 |
| during_write/serialize | 9031.10 [8992.65–9069.12] | 9324.42 | 9024.44 [8955.71–9073.83] | 9241.96 | 1.00 | 3/5 |
| 2/install | 8.58 [8.46–8.65] | 9.83 | 8.62 [8.50–8.90] | 9.83 | 1.00 | 2/5 |
| 2/replace | 18.75 [18.40–18.96] | 21.96 | 18.71 [18.50–19.15] | 20.38 | 1.00 | 3/5 |
| 2/withdraw | 10.17 [10.00–10.31] | 10.92 | 10.08 [9.96–10.33] | 11.12 | 1.01 | 4/5 |
| 1/install | 5.42 [5.38–5.67] | 5.79 | 5.50 [5.42–5.67] | 6.04 | 0.98 | 0/5 |
| 1/replace | 10.83 [10.71–11.27] | 12.25 | 10.85 [10.75–11.21] | 11.50 | 1.00 | 1/5 |
| 1/withdraw | 6.42 [6.38–6.71] | 6.83 | 6.42 [6.33–6.67] | 6.83 | 1.00 | 3/5 |
| 100/install | 340.96 [336.10–353.79] | 382.83 | 339.44 [337.69–342.69] | 351.71 | 1.00 | 2/5 |
| 100/replace | 896.27 [888.31–923.46] | 965.92 | 904.08 [882.35–913.90] | 932.04 | 0.99 | 3/5 |
| 100/withdraw | 413.06 [406.12–418.46] | 448.08 | 411.10 [406.06–413.90] | 427.79 | 1.00 | 3/5 |
| 1000/install | 3907.06 [3881.90–3969.31] | 4660.62 | 3871.90 [3850.81–3929.94] | 4104.88 | 1.01 | 5/5 |
| 1000/replace | 10034.48 [9887.79–10275.71] | 11920.75 | 9942.19 [9817.10–10098.52] | 10500.62 | 1.01 | 4/5 |
| 1000/withdraw | 4919.35 [4842.65–5043.81] | 5886.71 | 4744.08 [4684.88–4835.13] | 5035.54 | 1.04 | 5/5 |
| during_write/replace | 10272.29 [10198.35–10368.31] | 11422.42 | 10210.27 [10068.44–10337.38] | 10829.29 | 1.01 | 4/5 |

### Optimized · opt-level 3

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 2/describe | 7.21 [7.08–7.67] | 9.42 | 2.92 [2.90–2.98] | 5.25 | 2.47 | 5/5 |
| 1/describe | 3.50 [3.44–3.56] | 3.67 | 1.58 [1.54–1.79] | 2.00 | 2.21 | 5/5 |
| 100/describe | 281.23 [273.48–286.21] | 301.83 | 108.62 [107.65–109.12] | 121.25 | 2.59 | 5/5 |
| 1000/describe | 2718.58 [2697.02–2797.90] | 2900.04 | 1034.10 [1026.31–1052.02] | 1092.88 | 2.63 | 5/5 |
| dense/describe | 2667.73 [2639.69–2876.98] | 2986.79 | 975.79 [965.42–989.81] | 1037.12 | 2.73 | 5/5 |
| sparse/describe | 32.79 [32.40–33.35] | 38.12 | 16.79 [16.44–16.96] | 19.33 | 1.95 | 5/5 |
| empty/describe | 7.25 [7.17–7.31] | 7.46 | 7.27 [7.17–7.48] | 7.83 | 1.00 | 2/5 |
| channels/describe | 489.23 [486.04–494.65] | 512.54 | 190.79 [189.69–195.54] | 206.88 | 2.56 | 5/5 |
| reader/describe | 5430.27 [5217.23–5666.44] | 6174.25 | 2165.35 [2041.17–2263.98] | 2505.17 | 2.51 | 5/5 |
| reader2/describe | 5424.83 [5222.94–5695.88] | 6171.75 | 2150.27 [2046.50–2265.71] | 2512.46 | 2.52 | 5/5 |
| during_write/describe | 3239.90 [3172.85–3352.96] | 5339.33 | 1233.48 [1218.33–1265.02] | 1393.33 | 2.63 | 5/5 |
| dense/serialize | 304.08 [295.83–317.98] | 338.62 | 300.52 [298.96–304.77] | 320.58 | 1.01 | 3/5 |
| sparse/serialize | 3.54 [3.52–3.58] | 3.71 | 3.50 [3.48–3.54] | 4.12 | 1.01 | 4/5 |
| empty/serialize | 0.08 [0.08–0.08] | 0.12 | 0.08 [0.08–0.12] | 0.12 | 0.99 | 0/5 |
| channels/serialize | 57.10 [56.42–57.94] | 62.33 | 57.19 [56.83–58.08] | 64.58 | 1.00 | 3/5 |
| reader/serialize | 378.75 [366.94–410.27] | 493.00 | 319.60 [317.40–329.98] | 358.33 | 1.19 | 5/5 |
| reader2/serialize | 380.77 [370.31–411.52] | 492.12 | 320.50 [317.38–321.46] | 357.50 | 1.19 | 5/5 |
| during_write/serialize | 316.35 [309.65–330.48] | 357.88 | 318.79 [316.54–324.31] | 355.29 | 0.99 | 1/5 |
| 2/install | 1.67 [1.62–1.71] | 2.17 | 1.67 [1.62–1.67] | 2.12 | 1.00 | 2/5 |
| 2/replace | 3.46 [3.38–3.54] | 4.50 | 3.46 [3.38–3.48] | 4.38 | 1.00 | 2/5 |
| 2/withdraw | 1.67 [1.67–1.71] | 2.17 | 1.67 [1.62–1.71] | 2.00 | 1.00 | 2/5 |
| 1/install | 0.92 [0.92–0.96] | 1.08 | 0.96 [0.92–1.06] | 1.25 | 0.96 | 1/5 |
| 1/replace | 1.83 [1.83–1.85] | 2.00 | 1.88 [1.83–2.04] | 2.42 | 0.98 | 2/5 |
| 1/withdraw | 0.92 [0.88–0.92] | 0.96 | 0.88 [0.88–0.92] | 1.12 | 1.05 | 1/5 |
| 100/install | 71.73 [70.29–72.65] | 79.92 | 72.10 [71.75–74.08] | 82.21 | 0.99 | 2/5 |
| 100/replace | 162.65 [161.25–164.21] | 176.67 | 165.50 [164.27–169.83] | 183.17 | 0.98 | 0/5 |
| 100/withdraw | 74.52 [73.62–75.21] | 82.71 | 76.17 [75.56–77.67] | 85.79 | 0.98 | 0/5 |
| 1000/install | 920.56 [889.58–957.17] | 1070.62 | 835.65 [818.62–867.06] | 993.67 | 1.10 | 5/5 |
| 1000/replace | 1864.54 [1828.38–2018.58] | 2266.33 | 1830.81 [1816.15–1845.94] | 2095.42 | 1.02 | 5/5 |
| 1000/withdraw | 951.92 [906.31–1096.42] | 1242.75 | 873.15 [859.42–886.85] | 1003.83 | 1.09 | 5/5 |
| during_write/replace | 2406.48 [2371.79–2554.13] | 2755.83 | 2218.94 [2198.92–2384.44] | 2776.46 | 1.08 | 5/5 |

### 写入异常复测 / Follow-up on writes

首轮优化构建 100 条替换与撤回分别慢 1.76% 和 2.21%，五对均慢。保留上表，另用相同二进制和脚本加 `--pairs 10` 独立复跑，输出在 `target/evidence/opt-repeat/`。各组 300 个样本。两项写入的区间均重叠，p95 未上升，未复现稳定回退。两项的合并中位数仍略高，不能排除小幅代价。1,000 条全命中在额外十对中全部更快。

In the first optimized series, replacement and withdrawal of 100 entries were slower in all five pairs. The independent ten-pair rerun below uses the same binaries, 300 samples per arm. Both write ranges overlap with lower p95s. The initial consistent regression did not reproduce. Slightly higher pooled medians leave a small cost possible. Dense 1,000-row reads won all ten additional pairs.

| 场景 / case | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---|---:|---:|---:|---:|---:|---:|
| 100/replace | 164.21 [161.21–173.10] | 182.83 | 164.77 [161.08–168.21] | 180.58 | 0.997 | 3/10 |
| 100/withdraw | 74.92 [73.35–78.21] | 86.42 | 75.54 [74.31–76.83] | 84.96 | 0.992 | 4/10 |
| dense/describe | 2722.38 [2646.44–2955.15] | 3035.25 | 993.85 [978.73–1058.58] | 1129.17 | 2.739 | 10/10 |

### 进程成本 / Process cost

macOS `/usr/bin/time -l` 对未插桩 test profile 的 discovery_matrix 再交替五对。包含进程启动、预热、读写、序列化和断言。CPU 时间下降，峰值常驻内存范围重叠，不宣称峰值下降。/ Five additional pairs of the uninstrumented test-profile matrix include startup, warmups, reads, writes, serialization and assertions. CPU time decreased. Maximum RSS ranges overlap, so no peak-memory gain is claimed.

| 指标 / Metric | A p50 [min–max] | B p50 [min–max] |
|---|---:|---:|
| 用户 + 系统 / CPU s | 4.66 [4.47–4.78] | 3.10 [2.92–3.11] |
| 墙钟 / elapsed s | 3.64 [3.49–3.76] | 2.48 [2.33–2.52] |
| 峰值常驻 / max RSS MiB | 92.06 [87.44–101.33] | 85.89 [81.25–92.48] |

## 真实 Gateway / Real Gateway

[本机 WebSocket 夹具](../../../qa/channels/measure_channel_discovery.py) 启动 test profile 服务器，0、1、16、128 个配置实例，每个接口预热 20 次、取 200 次。脚本只输出分位数，下表对每组五轮的 p50、p95 分别取中位数，范围是各轮 p50。10 轮共收到 2,200 / 2,200 次签名回调。过滤命名空间为 `aleph/gateway/channels`。行数及结果大小中位数在所有轮次一致。

The loopback WebSocket fixture starts test-profile servers with 0, 1, 16 or 128 configured instances. Each method has 20 warmups and 200 samples. The fixture returns quantiles only. Take the median of five per-arm p50s and p95s separately, with ranges over p50s. All 2,200 signed deliveries arrived across the ten runs. Row counts and median result sizes matched throughout.

128 个实例时，过滤与完整发现分别为 1.357×、1.372×。1 和 16 个实例的过滤往返以及所有 channels.list 对照区间重叠。真实往返还含传输、排队和解析，不能把内部倍率直接用于客户端。

Filtered and full discovery at 128 instances clear the gate at 1.357× and 1.372×. Filtered reads at one and 16 instances and every channels.list control have overlapping ranges. Transport, queuing and parsing contribute to round trips.

| 实例 / N | 接口 / method | 行 / rows | B / bytes | A µs p50 [min–max] | A p95 | B µs p50 [min–max] | B p95 | A/B | B 较快 / wins |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | channels_list | 0 | 248 | 221.9 [219.5–230.2] | 252.4 | 220.4 [191.7–223.0] | 253.6 | 1.007 | 4/5 |
| 0 | describe_filtered | 0 | 30 | 556.2 [554.8–567.6] | 598.5 | 556.5 [512.9–593.6] | 601.2 | 0.999 | 3/5 |
| 0 | describe_full | 10 | 16481 | 2028.3 [2007.2–2040.6] | 2146.0 | 1562.3 [1549.7–1766.1] | 1836.7 | 1.298 | 5/5 |
| 1 | channels_list | 1 | 592 | 245.4 [237.4–247.4] | 287.5 | 245.6 [239.0–263.3] | 285.0 | 0.999 | 1/5 |
| 1 | describe_filtered | 1 | 662 | 642.3 [619.9–656.7] | 764.2 | 608.6 [605.7–707.6] | 642.0 | 1.055 | 4/5 |
| 1 | describe_full | 11 | 17114 | 2099.8 [2075.8–2136.3] | 2282.0 | 1603.4 [1589.9–2082.4] | 1753.2 | 1.31 | 4/5 |
| 16 | channels_list | 16 | 5775 | 560.5 [555.8–633.2] | 605.8 | 557.4 [511.1–588.6] | 590.6 | 1.006 | 2/5 |
| 16 | describe_filtered | 16 | 10163 | 1333.8 [1331.3–1393.0] | 1424.8 | 1124.2 [1107.7–1380.4] | 1194.7 | 1.186 | 4/5 |
| 16 | describe_full | 26 | 26615 | 2778.8 [2763.1–3207.5] | 2942.4 | 2108.4 [2085.2–2247.8] | 2253.0 | 1.318 | 5/5 |
| 128 | channels_list | 128 | 44557 | 2807.0 [2798.8–2925.2] | 2943.3 | 2814.6 [2801.6–2834.9] | 2957.6 | 0.997 | 2/5 |
| 128 | describe_filtered | 128 | 81199 | 6564.5 [6537.0–7445.7] | 7385.4 | 4837.5 [4803.6–5762.6] | 5532.7 | 1.357 | 5/5 |
| 128 | describe_full | 138 | 97651 | 8206.2 [7974.5–8433.1] | 8710.6 | 5983.3 [5863.0–6292.4] | 6302.0 | 1.372 | 5/5 |

## 分段证据 / Attribution

每版独立诊断一次，预热 5 次后测 30 次。计时按每次响应汇总。scan 已扣除目录读锁、过滤、所有权和复制，ownership 已扣除 tree_lock。entry_lock 是浏览器 Provider 查询时首次取同一把目录锁，位于 scan 之外。取锁计时包括调用开销，不能全算作阻塞。channel 包含判断是否需要关联的检查。total 包括其他处理和插桩开销。分位数不可相加，延迟结论以无插桩表为准。线程本地计数器统计分配和重新分配请求及其大小，排除其他线程、回收和最终序列化。

One instrumented run per arm, five warmups and 30 samples. Aggregate per response. Subtract the scan lock, filter, ownership and copy from scan, then the tree lock from ownership. The browser lookup acquires the same registry lock earlier, outside scan. Acquisition time includes uncontended overhead. The channel stage includes deciding whether a join is needed. Total includes unlisted work and instrumentation. Quantiles do not add. Use uninstrumented runs for latency. Thread-local requests and requested bytes include reallocations, excluding other threads, deallocation and final serialization.

全量返回时，JSON 组装原来占 62,006 / 99,021 次分配。改后整个调用少 59,002 次（59.59%），少请求 6,369,600 B（57.13%）。wire 仍分配 25,000 次。并发替换的首次读锁 p50 为 10.925 / 11.401 ms，同轮随后取扫描锁为 0.250 / 0.250 µs。只观察后者会漏掉主要的锁等待。零命中时不做所有权检查，仍检查 1,000 条。逐条计时会放大扫描成本。

JSON assembly originally requested 62,006 of 99,021 allocations on dense reads. The call saves 59,002 requests and 6,369,600 B. Wire construction still requests 25,000. Under replacement the first lock costs 10.925 / 11.401 ms at p50, while the later scan lock costs 0.250 / 0.250 µs. Timing only the latter misses contention. Empty reads still inspect 1,000 entries without checking ownership. Per-entry timers inflate scan time.

| 场景 / case | 分段 / stage | 次数 / hits | A µs p50 / p95 | B µs p50 / p95 | 分配 / requests A → B | 请求字节 / bytes A → B |
|---|---|---:|---:|---:|---:|---:|
| dense | scan | 1 | 485.017 / 600.107 | 454.168 / 489.308 | 9 → 9 | 1030176 → 1030176 |
| dense | read_lock | 1 | 0.042 / 0.084 | 0.042 / 0.083 | 0 → 0 | 0 → 0 |
| dense | ownership | 1000 | 828.712 / 909.987 | 788.835 / 874.918 | 2000 → 2000 | 30900 → 30900 |
| dense | copy | 1000 | 170.441 / 192.917 | 161.612 / 175.387 | 2000 → 2000 | 30900 → 30900 |
| dense | filter | 1000 | 67.168 / 75.756 | 52.279 / 74.974 | 0 → 0 | 0 → 0 |
| dense | tree_lock | 1000 | 34.019 / 35.545 | 33.047 / 34.578 | 0 → 0 | 0 → 0 |
| dense | sort | 1 | 290.000 / 316.125 | 297.125 / 316.084 | 0 → 0 | 0 → 0 |
| dense | channel | 1 | 2.916 / 3.625 | 2.771 / 3.291 | 0 → 0 | 0 → 0 |
| dense | wire | 1000 | 3264.431 / 3402.258 | 3225.938 / 3332.192 | 25000 → 25000 | 2276500 → 2276500 |
| dense | schema | 1000 | 390.149 / 415.001 | 384.214 / 397.454 | 8000 → 8000 | 698000 → 698000 |
| dense | json | 1 | 12017.875 / 12422.083 | 356.103 / 370.792 | 62006 → 3004 | 7018253 → 648653 |
| dense | total | 1 | 17853.688 / 18618.958 | 6075.667 / 6328.000 | 99021 → 40019 | 11148853 → 4779253 |
| dense | entry_lock | 1 | 0.125 / 0.250 | 0.084 / 0.333 | 0 → 0 | 0 → 0 |
| sparse | scan | 1 | 146.816 / 160.628 | 151.643 / 211.716 | 3 → 3 | 14112 → 14112 |
| sparse | ownership | 10 | 7.958 / 9.167 | 8.415 / 11.960 | 20 → 20 | 210 → 210 |
| sparse | filter | 1000 | 40.575 / 43.573 | 42.883 / 61.940 | 0 → 0 | 0 → 0 |
| sparse | json | 1 | 120.771 / 132.250 | 4.750 / 6.250 | 626 → 34 | 70433 → 7133 |
| sparse | total | 1 | 365.812 / 385.916 | 258.562 / 347.000 | 1005 → 413 | 114979 → 51679 |
| empty | scan | 1 | 146.584 / 161.824 | 149.176 / 197.938 | 0 → 0 | 0 → 0 |
| empty | filter | 1000 | 40.939 / 45.178 | 42.920 / 77.145 | 0 → 0 | 0 → 0 |
| empty | json | 1 | 0.667 / 0.792 | 0.959 / 2.333 | 4 → 4 | 653 → 653 |
| empty | total | 1 | 190.812 / 211.000 | 198.958 / 281.875 | 9 → 9 | 777 → 777 |
| channels | channel | 1 | 431.813 / 453.583 | 441.396 / 470.833 | 387 → 387 | 53512 → 53512 |
| channels | wire | 128 | 531.190 / 545.035 | 539.894 / 555.128 | 4352 → 4352 | 398720 → 398720 |
| channels | schema | 128 | 75.847 / 84.409 | 75.060 / 79.417 | 1536 → 1536 | 112512 → 112512 |
| channels | json | 1 | 2012.562 / 2059.250 | 46.792 / 48.125 | 11014 → 388 | 1137293 → 83597 |
| channels | total | 1 | 3315.479 / 3397.000 | 1369.771 / 1416.042 | 17813 → 7187 | 1859377 → 805681 |
| during_write | read_lock | 1 | 0.250 / 0.375 | 0.250 / 0.500 | 0 → 0 | 0 → 0 |
| during_write | tree_lock | 1000 | 34.248 / 37.666 | 33.455 / 36.437 | 0 → 0 | 0 → 0 |
| during_write | total | 1 | 29094.896 / 31562.500 | 17868.125 / 20338.750 | 99021 → 40019 | 11148853 → 4779253 |
| during_write | entry_lock | 1 | 10925.334 / 12481.125 | 11400.999 / 13482.208 | 0 → 0 | 0 → 0 |

## 行为证据 / Behavioral evidence

| 约束 / Contract | 实际核验 / Check |
|---|---|
| RPC 与顺序 / Encoding and order | [字节对照](../../../src/gateway/handlers/capabilities/resource_probe.rs) 覆盖空列表、空 ID、最大游标、嵌套 schema、null 和乱序输入。混合目录逐行检查 Gateway、Search、Channel、指纹与动态状态。撤掉 Channel 实例后重新读取。 / Compare serialized responses to the typed serializer, including missing ID, empty rows, max cursor, nested schema, null and input order. Check mixed rows, fingerprints, status and instance removal. |
| 隔离 / Isolation | 同一目录先后使用可信调用、operator、member 和不同的 namespace、facet、principal，最后重读原作用域。/ Alternate trusted, operator, member and mismatched scopes, then read the original scope again. |
| 生命周期 / Lifecycle | 原令牌在替换后迟到撤回，旧租约失效，新租约仍有效。检查关停、重装与重复撤回。[ProviderRegistry](../../../src/capability/provider_registry.rs) 覆盖版本耗尽，[ProjectionHost](../../../src/capability/projection_host.rs) 覆盖过时代次和关闭，[SearchHandle](../../../src/search/handle.rs) 覆盖撤回时的租约失效与进行中的搜索。 / Replace and replay stale withdrawals, reject old leases and retain new leases. Exercise reinstall, exhaustion, stale generations and shutdown. |
| 原子性 / Atomicity | 初始冲突后不变更版本，不保留早先条目，原占用者仍可解析。每种规模的安装、替换和撤回均只收到一次通知，撤回后查询为空。并发检查完整批次和写后可见性。 / Verify conflict rollback, incumbent resolution, one notification per operation at every size, empty results after withdrawal, whole batches and freshness. |

独立审阅发现首次取锁、截断日志和陈旧批次三个盲点。诊断现在记录 entry_lock。驱动会拒绝未完成、插桩、错误场景和缺号样本。并发读取必须是前后相邻的版本之一，写完后再次读取最新版本。 / Independent review caught three blind spots. Record the first lock acquisition, reject incomplete, instrumented, unknown or missing samples, and bound concurrent revisions to the before/after pair with a fresh read after writing.

原版 273 项通过，7 项默认跳过。A、B 各 275 项通过，8 项默认跳过，原有 280 个名称和状态逐项一致。新增两项常规测试和一个手动探针。两个探针均手动运行，另单跑原本跳过的 Memory 跨树用例。单次通过不足以删除其原有忽略标记。

The original focused suite passed 273 and skipped seven. A and B each passed 275 and skipped eight. All 280 original names retained their status. The additions were two regular tests and one opt-in probe. Both probes and the ignored Memory cross-tree case passed separately. That single result does not establish that the deferred Memory design issue is resolved.

[Tool 对照](../../../examples/zahir_projection_probe.rs) 两版均通过 8 项，[接线审计](../../../scripts/capability_wiring_audit.py) 输出一致。基线飞书夹具第一次将伴随程序放错位置，4 项因文件缺失失败。按下述受信布局修正后两版均通过全部 5 项。两版[授权](../../../qa/gateway_authorization.py)和[网络切换](../../../qa/gateway_network_live.py)均成功。重放和过期票据均返回 401，端口冲突及开关循环均正常退出。没有运行全仓测试或其他操作系统。

Both arms passed all eight Tool controls with identical wiring audits. Four initial baseline Feishu failures came from a missing file in the fixture layout. Both arms passed all five after staging the trusted bundle below. Authorization and live network fixtures succeeded on both servers. Replayed and expired tickets returned 401. Conflict and toggle tests exited cleanly. The full workspace suite and other operating systems were outside this run.

在 macOS 用 `cargo build --locked --profile test -p aleph-feishu-provider` 和 `bash scripts/stage_feishu_provider.sh debug` 准备。把服务器和 `target/debug/aleph-providers` 分别复制到私有临时目录的 `Aleph.app/Contents/MacOS/aleph-server` 及 `Aleph.app/Contents/Resources/aleph-providers`。通过 `codesign --verify` 后将 `ALEPH_FEISHU_7A_SERVER` 设为该服务器绝对路径。 / Stage the debug provider and server into a private temporary bundle using those paths. Verify the signature, export the absolute server path, then run the opt-in cases.

```bash
cargo test --locked -p alephcore --lib -- gateway::channel_registry::tests::feishu_ gateway::channel_registry::binding::tests::feishu_ --ignored --test-threads=1
```

## 复跑与原始数据 / Reproduction and evidence

起点见[任务和检查命令](../prompts/2026-12-12-zahir-discovery-performance.md)。A 为 `fb135ee4e9`，B 为 `49df7cd358`。在两个独立的临时工作树中分别构建，固定工具链和 Cargo.lock。以下命令从每个工作树根目录执行，设置同一个绝对路径 OUT 与对应小写 ARM。输出目录须为新目录。

Use two disposable worktrees at A (`fb135ee4e9`) and B (`49df7cd358`), one toolchain and the locked dependencies. Set OUT to the same absolute path and ARM to a or b. Build both arms before running the driver. Use fresh measurement directories.

```bash
export CARGO_TARGET_DIR="$PWD/target" CARGO_PROFILE_TEST_DEBUG=0 RUST_MIN_STACK=33554432
mkdir -p "$OUT"
for profile in test release; do
  cargo test --locked --profile "$profile" -p alephcore --lib --no-run --message-format=json >"$OUT/$profile-$ARM.jsonl" || exit 1
  python3 - "$OUT/$profile-$ARM" <<'PY'
import json, shutil, sys
name = sys.argv[1]
with open(name + '.jsonl') as stream:
    binary, = (r['executable'] for r in map(json.loads, stream)
               if r.get('executable') and r['target']['name'] == 'alephcore' and r['profile']['test'])
shutil.copy2(binary, name)
PY
done
cargo build --locked --profile test -p alephcore --bin aleph-server -p aleph-webhook-provider --bin aleph-webhook-provider
cp target/debug/aleph-server "$OUT/server-$ARM"
```

```bash
for profile in test release; do
  python3 scripts/measure_resource_discovery.py "$OUT/$profile" --binaries "$OUT/$profile-a" "$OUT/$profile-b" >"$OUT/$profile.csv"
done
companion="$PWD/target/debug/aleph-webhook-provider"
for arm in a b; do
  python3 qa/gateway_authorization.py --server "$OUT/server-$arm" --evidence "$OUT/auth-$arm"
  python3 qa/gateway_network_live.py --server "$OUT/server-$arm" --companion "$companion" --evidence "$OUT/live-$arm"
done
i=0
for arm in a b b a a b b a a b; do
  i=$((i+1))
  python3 qa/channels/measure_channel_discovery.py --server "$OUT/server-$arm" --namespace aleph/gateway/channels --companion "$companion" >"$OUT/$i-$arm.jsonl" || exit 1
done
```

需要分段时，在一次性工作树中单独应用[诊断补丁](../../../scripts/resource_discovery_trace.patch)。用完反向应用。STAGE 列为场景、样本号、阶段、次数、ns、分配次数、请求字节。仅在诊断进程中替换全局分配器。

Apply the [diagnostic patch](../../../scripts/resource_discovery_trace.patch) only in a disposable checkout. STAGE columns are case, sample, stage, hits, ns, allocation requests and requested bytes. Reverse the patch after profiling. Keep this allocator out of the timing binaries.

```bash
git apply scripts/resource_discovery_trace.patch
cargo test --locked -p alephcore --lib -- discovery_matrix --ignored --nocapture --test-threads=1 >"$OUT/stages-$ARM.log"
git apply -R scripts/resource_discovery_trace.patch
```

本机工作树的 `target/evidence/` 下有 `original.log`、`debug/`、`opt/`、`rpc/`、`stages-{a,b}.log`、`cost-{a,b}.txt`、`base/` 和 `next/`。用 `python3 scripts/measure_resource_discovery.py target/evidence/debug` 重算，优化组改用 `opt`。构建产物及原始数据未入 Git，清理 target 会删除。本轮优化组从 Cargo release 依赖和编译参数构建独立入口，opt-level 3、64 个代码生成单元，两个探针各用单线程 Tokio，移除了无关测试。诊断组同样只运行矩阵。上方通用复跑命令使用完整 lib 测试二进制，链接布局有差异。优化组不代表发行服务器。

Local raw files above are under the worktree’s ignored target directory. Cleaning it removes them. Omit --binaries to replay. This run used release dependencies and compiler arguments with opt-level 3 and 64 codegen units for a dedicated executable running the two probe bodies on separate current-thread Tokio runtimes. Diagnostic builds similarly run only the matrix. The portable commands above retain all lib tests, so link layout differs. No release server timing was taken.
