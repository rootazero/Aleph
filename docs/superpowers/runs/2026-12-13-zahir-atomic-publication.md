# Zahir 第五轮原子发布 / Atomic publication, round five

2026-12-13 · [任务 / Brief](../prompts/2026-12-13-zahir-atomic-publication.md) · [批准的设计 / Approved design](../specs/2026-12-13-zahir-atomic-publication-design.md) · [计划 / Plan](../plans/2026-12-13-zahir-atomic-publication.md) · [第四轮 / Round four](2026-12-13-zahir-replacement-write-lock.md)

## 决定 / Decision

保留 `f43154b5c93a` 的生产实现。目标是在 1,000 行同 ID、同可见域替换时稳定降低并发 `capabilities.describe` 的 p95 和 p99。B 省去树内第二次去重，C 省去删除阶段的反查。两项都消除了预期的工作，两项都未通过读尾和持锁判据。生产新增、删除各 0 行，没有可发布的加速或减码收益。保留回放检查、诊断边界、跨域回滚测试与实服探针。

Keep the production implementation at `f43154b5c93a`. The target was a consistent drop in both tails during replacement of 1,000 same-ID, same-scope rows. B removed secondary deduplication in the tree. C removed reverse lookups during deletion. Both mechanisms worked. Neither met the read and hold criteria. Zero production lines changed. There is no shipping speedup or code reduction toward the 100× and half-size goals. Retain replay checks, corrected diagnostic boundaries, a rollback test and a live probe.

**适用范围 / Scope**　实验以启动时的本地 `main` 为准。交付检查时 `main` 已前进到 `c5d9751621`，包含保留绑定、过期重验、Search 与探针变更。两分支共同修改四个文件。仅对导出文本运行 `git merge-file -p`，在 `ARCHITECTURE.md`、`scripts/measure_resource_discovery.py`、`src/capability/provider_registry.rs` 分别出现 1、3、1 个冲突块，`FEATURE_LOCATOR.md` 为 0。没有合并或变基。新路径需重新建立基线。

During the experiment local main advanced to `c5d9751621`, changing retained bindings, expiry checks, Search and probe behavior. A three-way text check on exported copies of the four shared paths found 1, 3, 1 and 0 conflicts respectively in the order above. No integration or rebase was performed. Results apply to the start revision only.

### 为什么省了工作仍然落选 / Why fewer operations did not qualify

- B 默认诊断树预检 p95 从 493 降至 344 µs。写锁 p95 五对均缩短，但 B 最慢轮 1.685 ms 仍高于 A 最快轮 1.681750 ms。主测写总耗时 p95 有 15/20 对缩短。读 p95 只赢 9/20，p99 赢 10/20。复测 p99 从 1.346 升到 3.010 ms。向量减少 337,416 分配字节，分配次数不变。
- C 删除 p95 从 48.583 降至 2.750 µs。为标记覆盖，临时表多分配、释放各 16,384 字节。主测读 p95 赢 13/20，p99 赢 6/20。写总耗时合并 p95 上升，12/20 对缩短。没有证据将整个波动归因于标记位。
- 默认主测四端第 570 位均为旧批。第 594 位在 B 的两端是新批，在 C 的两端是旧批。自第 570 位起 31 次中旧批数 B 为 24→16，C 为 26→20。自第 594 位起 7 次中分别为 0→0、2→1。写者先行可以造成长等待。读者先拿到扫描锁时，随后缩短写锁不能追回该次扫描时间。旧新比例本身由竞争决定，保留所有样本和原权重。

B cut default diagnostic tree preflight p95 from 493 to 344 µs and saved 337,416 allocated bytes per call at the median, with unchanged allocation counts. Hold p95 won all five pairs but the ranges intersect. Main write p95 won 15/20. Read wins were 9/20 and 10/20. Repeat p99 rose from 1.346 to 3.010 ms. C reduced deletion from 48.583 to 2.750 µs and added 16,384 bytes of allocation and release. Read wins were 13/20 and 6/20. Pooled write p95 increased despite 12/20 paired wins. The changes do not identify the cause of all variation.

All four default main p95 observations were old reads. Rank 594 was new on both sides of B and old on both sides of C. The top 31 contained 24→16 and 26→20 old reads. The top seven contained 0→0 and 2→1. A writer can delay a later scan. A shorter subsequent write cannot recover time already spent scanning. Version mix is itself an outcome of scheduling. All observations retain their original weights.

## 可复验矩阵 / Reproducible matrix

启动时本地 `main` 为 `f43154b5c93a1e53175a041e216a4f9f40abd7a1`。Skills `eaf2d59234501b91021bd826a0f8a941b7a94da3`，Plugins `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`。Mac15,10，14 CPU、36 GiB、macOS 27.2.1 26B131，Rust/Cargo 1.99.1，aarch64。独立 HOME 与 ALEPH_HOME。原版 A/A 及预先写明的判据见设计。原版普通默认 p95/p99 1.177/2.795 ms，287 旧、13 新。诊断为 2.818/3.499 ms，245 旧、55 新。分开解释各入口。

The design records A/A and the preregistered rules. Default plain A/A had 287 old and 13 new reads with p95/p99 of 1.177/2.795 ms. Diagnostics had 245 old and 55 new at 2.818/3.499 ms. Compare only within one entry point. The host, compiler and pinned inputs above apply to both arms. Each run used isolated homes.

共同版本 `249a5ed707` 仅比生产 A 多测试、文档与工具。分别导出 A、B、C，校验两个子模块，沿用 Cargo `--locked -vv` 的依赖和参数单独编译。普通 test 与 release 使用完整 libtest，test 无调试信息、256 个代码生成单元，release 优化级别 3、64 单元。优化诊断使用独立 `cfg(test)` 单线程运行时入口、同版依赖和优化参数，读写仍由真实线程竞争。每秒抽查编译进程，16 组正式日志均未观测到并行编译。该抽查不能排除短时负荷、抢占或温度变化。默认与挂载分别交替 AX/XA，test、diag、main、repeat 分别 5、5、20、5 对。主测每端 600 次，其他每端 150 次。共 280 个独立进程，每个场景预热 5 次，测 30 次。独立复测重新启动进程。

Export each variant from `249a5ed707`, which adds only tests, docs and tools to A. Verify both gitlinks. Reuse locked Cargo verbose compiler arguments and dependencies in isolated outputs. Plain test uses full libtest with debug info off and 256 codegen units. Release uses opt-level 3 and 64 units. Diagnostics use the same optimization with a separate current-thread test entry and real competing threads. One-second monitoring saw no compiler during the 16 series. Short activity, preemption and thermal variation remain possible. Each catalog alternated AX/XA for 5 test, 5 diagnostic, 20 plain release and 5 fresh release pairs. The 280 processes each ran five warmups and 30 samples per case, yielding 600 per arm in main and 150 elsewhere.

### 合并分布与逐轮范围 / Pooled distributions and round ranges

每行从 A 到相应候选，默认目录或挂载 Voice、Graph、Browser、Sandbox。单位 ms，读止于响应构造。中位数用中间两值均值，p95/p99 用最近秩。每轮第 29、30 位，p99 是最大值。范围后是候选胜/平数及合并 A/X 倍数。主测和复测的默认双尾、诊断持锁 p95 均须逐对胜且轮值范围严格分离。所有判断使用舍入前数值。

Each row compares A with one candidate. Mounted adds Voice, Graph, Browser and Sandbox. Describe stops before encoding. Median uses the middle pair. Nearest ranks per round are 29 and 30, so p99 is the maximum. Ranges precede candidate wins/ties and pooled A/X. Require every default main and repeat tail and diagnostic hold p95 pair to win with disjoint ranges. Decisions use unrounded values.

| 组 / Run | 读 p50/95/99 ms · Read A → X | p95 范围、胜/平、倍数 · Range, W/T, A/X | p99 同左 / Same | 旧/新 / Old/new | >2 ms |
| --- | --- | --- | --- | --- | --- |
| B main default | 0.957/1.003/2.331 → 0.955/1.031/2.403 | 0.966–2.331 / 0.957–3.014 · 9/0 · 0.973 | 0.966–2.529 / 0.959–3.264 · 10/0 · 0.970 | 593/7 → 585/15 | 7 → 15 |
| B main mounted | 2.490/2.933/3.789 → 2.404/3.021/3.538 | 2.514–4.794 / 2.393–3.619 · 12/0 · 0.971 | 2.543–5.591 / 2.469–3.711 · 12/0 · 1.071 | 0/600 → 2/598 | 600 → 600 |
| B repeat default | 0.978/1.161/1.346 → 0.991/1.109/3.010 | 0.972–1.346 / 0.965–3.010 · 3/0 · 1.047 | 0.973–1.352 / 0.972–3.149 · 2/0 · 0.447 | 150/0 → 147/3 | 0 → 3 |
| B repeat mounted | 2.409/3.067/3.414 → 2.330/3.147/3.683 | 2.632–3.414 / 2.414–3.683 · 2/0 · 0.975 | 2.754–3.452 / 2.545–4.009 · 2/0 · 0.927 | 0/150 → 0/150 | 150 → 150 |
| B test default | 10.666/11.746/12.786 → 10.382/11.278/12.053 | 11.047–12.768 / 10.592–11.784 · 4/0 · 1.041 | 11.269–13.287 / 10.751–13.184 · 4/0 · 1.061 | 1/149 → 1/149 | 150 → 150 |
| B test mounted | 11.437/12.874/13.247 → 10.633/12.071/12.456 | 11.512–13.247 / 10.860–12.456 · 5/0 · 1.067 | 11.999–13.699 / 10.881–12.538 · 5/0 · 1.064 | 0/150 → 1/149 | 150 → 150 |
| B diag default | 0.949/1.058/2.536 → 0.959/0.998/2.587 | 0.965–2.290 / 0.972–2.332 · 3/0 · 1.060 | 0.967–3.087 / 1.008–2.607 · 3/0 · 0.980 | 144/6 → 146/4 | 6 → 4 |
| B diag mounted | 2.526/3.498/3.742 → 2.522/3.142/3.989 | 2.598–3.742 / 2.793–3.618 · 2/0 · 1.113 | 2.792–4.013 / 2.925–4.026 · 2/0 · 0.938 | 0/150 → 1/149 | 150 → 149 |
| C main default | 0.956/1.037/2.323 → 0.945/1.059/2.677 | 0.952–2.651 / 0.940–3.508 · 13/0 · 0.979 | 0.954–5.381 / 0.942–3.526 · 6/0 · 0.868 | 595/5 → 589/11 | 7 → 12 |
| C main mounted | 2.525/2.914/3.405 → 2.569/2.943/3.643 | 2.486–3.502 / 2.422–3.821 · 8/0 · 0.990 | 2.493–4.177 / 2.577–4.189 · 10/0 · 0.935 | 2/598 → 0/600 | 599 → 600 |
| C repeat default | 0.950/1.020/1.101 → 0.941/0.988/1.157 | 0.957–1.101 / 0.950–1.157 · 3/0 · 1.033 | 0.971–1.204 / 0.974–2.575 · 2/0 · 0.952 | 150/0 → 149/1 | 0 → 1 |
| C repeat mounted | 2.359/2.534/2.647 → 2.349/2.602/3.334 | 2.491–2.626 / 2.418–3.293 · 3/0 · 0.974 | 2.495–2.695 / 2.449–3.336 · 3/0 · 0.794 | 0/150 → 0/150 | 150 → 150 |
| C test default | 11.480/13.001/13.743 → 11.136/12.312/13.246 | 11.864–13.743 / 11.182–12.833 · 3/0 · 1.056 | 11.871–13.967 / 11.869–13.451 · 2/0 · 1.038 | 2/148 → 2/148 | 150 → 150 |
| C test mounted | 11.796/13.672/14.102 → 11.038/12.341/13.254 | 11.638–14.036 / 11.733–13.254 · 3/0 · 1.108 | 11.648–14.841 / 12.054–13.446 · 3/0 · 1.064 | 0/150 → 0/150 | 150 → 150 |
| C diag default | 0.950/1.020/2.840 → 0.955/2.434/2.941 | 0.973–2.273 / 0.966–2.935 · 2/0 · 0.419 | 0.982–2.908 / 0.972–3.100 · 3/0 · 0.966 | 145/5 → 139/11 | 5 → 11 |
| C diag mounted | 2.421/3.191/4.099 → 2.431/2.964/3.632 | 2.563–3.977 / 2.532–3.073 · 2/0 · 1.077 | 2.576–4.906 / 2.554–3.804 · 2/0 · 1.129 | 1/149 → 0/150 | 149 → 150 |

### 样本构成与写者 / Version mix and writer progress

单位 ms，∅ 表示无样本。每个角色的速率是完成数除以每次竞争从较早开始到较晚完成的窗口总和。每个窗口一读一写，双方速率相同。输入构建、旧令牌存储析构与编码在外，写调用包含同步回收、通知与返回。无未完成写入。有限批次无法证明长期公平性。

Values are ms. Empty strata are marked ∅. Divide completed operations per role by summed race windows from first start to last completion. One reader and one writer finish per window. Writing includes synchronous cleanup and notification. Input construction, old caller token storage and JSON encoding are separate. Every write completed. Finite batches cannot establish long-term fairness.

| 组 / Run | 旧读 / Old p50/95/99 | 新读 / New p50/95/99 | 旧/新 >2 ms | 写 / Replace p50/95/99 | 写 p95 胜/平 · W/T | 读、写各次/s · Each role/s |
| --- | --- | --- | --- | --- | --- | --- |
| B main default | 0.957/0.999/1.139 → 0.954/1.010/1.136 | 2.412/2.529/2.529 → 2.384/3.264/3.264 | 0/7 → 0/15 | 1.639/1.956/2.179 → 1.536/1.881/2.141 | 15/0 | 589 → 623 |
| B main mounted | ∅ → 3.000/3.112/3.112 | 2.490/2.933/3.789 → 2.404/3.021/3.564 | 0/600 → 2/598 | 1.516/1.867/2.590 → 1.418/1.841/2.336 | 11/0 | 394 → 405 |
| B repeat default | 0.978/1.161/1.346 → 0.990/1.080/1.158 | ∅ → 3.010/3.149/3.149 | 0/0 → 0/3 | 1.742/2.481/2.992 → 1.645/2.209/2.386 | 3/0 | 531 → 567 |
| B repeat mounted | ∅ → ∅ | 2.409/3.067/3.414 → 2.330/3.147/3.683 | 0/150 → 0/150 | 1.455/2.051/2.369 → 1.351/2.089/2.416 | 2/0 | 401 → 410 |
| B diag default | 0.948/1.016/1.058 → 0.958/0.985/1.009 | 2.466/3.087/3.087 → 2.460/2.607/2.607 | 0/6 → 0/4 | 1.788/2.330/2.790 → 1.616/1.804/1.959 | 5/0 | 534 → 602 |
| B diag mounted | ∅ → 1.017/1.017/1.017 | 2.526/3.498/3.742 → 2.526/3.142/3.989 | 0/150 → 0/149 | 1.525/2.312/2.640 → 1.509/1.921/2.895 | 2/0 | 376 → 383 |
| C main default | 0.955/1.023/1.224 → 0.945/1.028/1.238 | 2.651/2.780/2.780 → 2.725/3.526/3.526 | 2/5 → 1/11 | 1.643/2.005/2.456 → 1.657/2.217/2.575 | 12/0 | 581 → 572 |
| C main mounted | 2.152/3.078/3.078 → ∅ | 2.525/2.914/3.409 → 2.569/2.943/3.643 | 1/598 → 0/600 | 1.554/1.887/2.156 → 1.596/1.895/2.365 | 8/0 | 389 → 386 |
| C repeat default | 0.950/1.020/1.101 → 0.941/0.982/1.139 | ∅ → 2.575/2.575/2.575 | 0/0 → 0/1 | 1.767/2.365/2.912 → 1.707/1.972/2.535 | 3/0 | 544 → 569 |
| C repeat mounted | ∅ → ∅ | 2.359/2.534/2.647 → 2.349/2.602/3.334 | 0/150 → 0/150 | 1.403/1.575/1.671 → 1.388/1.617/2.306 | 3/0 | 420 → 419 |
| C diag default | 0.949/0.994/1.036 → 0.953/1.030/1.084 | 2.410/2.908/2.908 → 2.526/3.100/3.100 | 0/5 → 0/11 | 1.648/2.101/2.398 → 1.666/2.332/2.518 | 4/0 | 572 → 554 |
| C diag mounted | 1.077/1.077/1.077 → ∅ | 2.422/3.191/4.099 → 2.431/2.964/3.632 | 0/149 → 0/150 | 1.460/2.151/2.900 → 1.464/1.944/2.473 | 3/0 | 394 → 400 |

### 对照 / Controls

默认全量和两路读为 1,000 行、428,866 字节，挂载 1,004 行、436,056 字节。竞争读在版本跨十进制位时增加 1,000 字节。稀疏 10 行 4,156 字节，零命中 0 行 67 字节，Channel 128 行 81,218 字节。CPU、墙钟和峰值 RSS 按整个探针进程统计，含其他场景，不能归到单次读。破折号表示该入口没有此场景。微小值可能舍入为 0。

Dense and paired reads return 1,000 rows and 428,866 bytes by default, 1,004 and 436,056 mounted. A revision digit rollover adds 1,000 bytes in the race. Sparse, empty and Channel return 10/4,156, 0/67 and 128/81,218 rows/bytes. CPU, wall and peak RSS cover the whole probe process. Dashes denote absent cases. Small durations may round to zero.

| 主测 / Main p95 | B default | B mounted | C default | C mounted |
| --- | --- | --- | --- | --- |
| 1 install/replace/withdraw µs | 1.04 → 1.12 / 1.54 → 1.50 / 0.92 → 0.88 | — | 1.08 → 1.08 / 1.54 → 1.50 / 0.92 → 0.88 | — |
| 2 install/replace/withdraw µs | 1.83 → 1.79 / 2.79 → 2.75 / 1.67 → 1.62 | — | 1.88 → 2.00 / 2.88 → 2.83 / 1.67 → 1.67 | — |
| 100 install/replace/withdraw µs | 69.42 → 65.25 / 122.33 → 115.00 / 69.00 → 68.83 | — | 71.96 → 71.33 / 124.75 → 121.33 / 70.83 → 69.88 | — |
| 1000 install/replace/withdraw µs | 848.46 → 744.04 / 1512.71 → 1379.54 / 873.96 → 826.42 | — | 913.50 → 898.96 / 1583.50 → 1591.88 / 917.25 → 933.54 | — |
| dense describe/encode ms | 0.851 → 0.866 / 0.300 → 0.306 | 0.927 → 0.952 / 0.317 → 0.325 | 0.865 → 0.888 / 0.304 → 0.317 | 0.934 → 0.940 / 0.314 → 0.329 |
| sparse describe/encode ms | 0.015 → 0.015 / 0.004 → 0.004 | 0.030 → 0.030 / 0.004 → 0.004 | 0.015 → 0.017 / 0.004 → 0.004 | 0.031 → 0.031 / 0.004 → 0.004 |
| empty describe/encode ms | 0.007 → 0.007 / 0.000 → 0.000 | 0.022 → 0.022 / 0.000 → 0.000 | 0.007 → 0.007 / 0.000 → 0.000 | 0.022 → 0.022 / 0.000 → 0.000 |
| reader describe/encode ms | 2.115 → 2.061 / 0.348 → 0.355 | 2.223 → 2.260 / 0.364 → 0.376 | 2.060 → 2.371 / 0.342 → 0.424 | 2.264 → 2.385 / 0.369 → 0.405 |
| reader2 describe/encode ms | 2.124 → 2.066 / 0.347 → 0.350 | 2.210 → 2.265 / 0.365 → 0.375 | 2.058 → 2.372 / 0.345 → 0.427 | 2.271 → 2.388 / 0.367 → 0.410 |
| channels describe/encode ms | 0.177 → 0.178 / 0.056 → 0.055 | — / — | 0.181 → 0.177 / 0.058 → 0.058 | — / — |
| during_write describe/encode ms | 1.003 → 1.031 / 0.308 → 0.315 | 2.933 → 3.021 / 0.320 → 0.329 | 1.037 → 1.059 / 0.317 → 0.329 | 2.914 → 2.943 / 0.323 → 0.340 |
| CPU ms | 603.011 → 600.914 | 432.402 → 437.045 | 619.877 → 643.990 | 441.387 → 455.078 |
| Wall ms | 481.762 → 472.405 | 353.488 → 358.861 | 478.986 → 545.860 | 345.564 → 364.276 |
| RSS MiB | 69.22 → 65.95 | 69.78 → 70.08 | 70.53 → 67.88 | 71.14 → 69.41 |

主测普通入口没有轮值范围严格分离的反向退化。B 复测单行安装和发现的 p95、p99 出现反向分离。C 复测的全量及并发编码等指标也有反向分离。两端编码路径没有改动。保留这些反例，无法将它们归因于候选。原始各轮、全部指标分位数及范围见下方复跑入口。

No main plain metric met the symmetric disjoint regression test. B repeat showed disjoint higher one-row installation and discovery p95/p99. C repeat showed higher disjoint encoding metrics including dense and concurrent cases. Encoding code was unchanged. Attribution remains uncertain. Replay below preserves round observations and full metric tables.

## 串行边界与反例 / Serialization and counterexamples

1. [SearchHandle::publish](../../../src/search/handle.rs) 先生成声明与按 ID 索引的 Provider，再取得发布门。Facade 在进入目录前检查资源来源。纯输入能决定批内重复和描述符形状。把检查提前仍须维护原有错误优先级。
2. [ProviderRegistry](../../../src/capability/provider_registry.rs) 预留临时表后取目录写锁。1,000 个旧令牌逐一比对完整本地绑定，1,000 个新声明按全局 ID 检查旧项与批内重复，再预检目录版本。当前目录、匹配令牌、版本都需要在提交时有效。
3. [OwnershipTree](../../../src/capability/ownership.rs) 在目录锁内取得树锁，过滤陈旧绑定，按 ID 与可见域判冲突，守卫检查和代次、绑定编号容量检查均先于写入。非空批次推进一次代次，每条新绑定分配新编号并重置 claims。先移除未覆盖的旧域，再写入新绑定。完整预检避免半批结果。树锁先释放。
4. 目录按返回令牌的 ID 从 `pending.remove_entry` 取回声明，设置版本、读取 `provider_id()`、克隆令牌、插入并同步销毁旧值。哈希表各自独立排序，不能逐位配对。正常回调在目录写锁内执行。真实 Search 包装新后端、退役旧发布并切换路由。目录解锁后才通知。版本耗尽时仅允许撤权，保留目录，跳过回调，实际撤权才通知。
5. 本轮保留现有锁序和线性化边界。新快照需要额外验证写写冲突、撤回重验、双份存活、最后引用与发送端关闭。两候选未提前准备可变状态，没有重试、后台清理或移出计时区间的回收。没有实测支持对快照方案给出加速倍数。

Search prepares declarations and provider handles before taking its publication gate. Input checks must preserve error precedence. The registry reserves storage, acquires its write lock and matches exact tokens, IDs and the current revision. The nested tree lock protects live conflicts, scopes, generation and nonce capacity. After preflight, retire uncovered bindings and issue new identities with empty claims. Release the tree lock first. The registry pairs returned tokens by ID, reads provider identity, updates entries and drops old values synchronously. Search wraps the new backends and retires the old route under the registry lock. Notify after unlock. At revision exhaustion only actual withdrawal notifies, with the catalog retained and callback skipped. Snapshot changes would require explicit competing-writer, revalidation, live-memory and last-reference experiments. Neither candidate moves mutable work ahead of the transaction, retries or queues cleanup. No snapshot speed is inferred.

### 两项独立实验 / Independent experiments

- B 只从私有 Resource 映射的键导出树键。全局 ID 唯一蕴含这一批内 `(ID, visibility)` 唯一，仍须查实时树。通用入口继续去重，连续数组和通用表共享一次提交。差异 +69/−25 行。C 只在命中待撤回项时标记覆盖，仍传完整令牌集合给树，差异 +9/−8 行。两份均仅存在于独立导出和本地证据中。
- 35 次千行计数每次一致。树内二次插入和删除反查分别为 A 1000/1000，B 0/1000，C 1000/0。强制 A 满足候选计数时各自失败。跳过冲突检查与丢弃覆盖项的变异分别触发意外发布与错误可见域。未变异对照通过。

B uses keys from the private Resource map. Unique global IDs imply unique batch keys even with visibility, while live conflicts still require checking. Generic input keeps deduplication and shares commit with the vector path. B adds 69 lines and removes 25. C marks covered withdrawals on lookup, passing all tokens to the tree. It adds nine and removes eight. Neither patch ships. Across 35 runs, secondary inserts/reverse lookups were A 1000/1000, B 0/1000, C 1000/0. A failed both candidate expectations. Mutations bypassing conflict checks or discarding replacements failed on unexpected publication or wrong visibility. Unmodified controls passed.

### 读等待能解释多少 / How much waiting explains

独立诊断以 D 表示每次描述耗时，W 为该读者各次锁等待之和，O 为这些不相交的等待与写者确定持锁区间的交集总长。逐次核对各阶段交集加余量等于 O，且 0 ≤ O ≤ W ≤ D。分别对 D−O 和 D−W 重排。它们仅描述观测样本，改变调度会改变实读版本。每端 150 次，从 p95、p99 秩起分别有 8、2 个样本。下表均为 ms。

For each diagnostic read let D be describe time, W total disjoint wait and O the intersection with the writer’s definite hold. Stage intersections plus residual equal O and 0 ≤ O ≤ W ≤ D. Rerank D−O and D−W individually. These describe observed intervals. A changed schedule can change which revision wins. Tails including the p95 and p99 ranks contain eight and two of 150 samples. Units are ms.

| 诊断 / Diagnostic | 持锁 p50/95/99 · Hold | 持锁 p95 范围、胜/平、倍数 | D−O p95/99 | D−W p95/99 | p95 尾部旧/无交集 · Old/zero | p99 同左 / Same |
| --- | --- | --- | --- | --- | --- | --- |
| B default | 1.573/2.063/2.576 → 1.403/1.607/1.712 | 1.682–2.576 / 1.454–1.685 · 5/0 · 1.283 | 1.026/1.145 → 0.986/1.009 | 1.026/1.144 → 0.986/1.009 | 2/2 → 4/4 | 0/0 → 0/0 |
| B mounted | 1.520/2.308/2.633 → 1.506/1.915/2.889 | 1.623–2.633 / 1.699–2.171 · 2/0 · 1.205 | 1.248/1.503 → 1.215/1.613 | 1.237/1.496 → 1.205/1.599 | 0/0 → 0/0 | 0/0 → 0/0 |
| C default | 1.432/1.878/2.173 → 1.468/2.100/2.249 | 1.574–2.131 / 1.554–2.249 · 4/0 · 0.894 | 0.999/1.118 → 1.057/1.138 | 0.999/1.110 → 1.057/1.124 | 3/3 → 0/0 | 0/0 → 0/0 |
| C mounted | 1.457/2.147/2.885 → 1.460/1.938/2.466 | 1.579–2.718 / 1.538–2.018 · 3/0 · 1.108 | 1.120/1.265 → 1.072/1.376 | 1.111/1.254 → 1.064/1.366 | 0/0 → 0/0 | 0/0 → 0/0 |

默认 B 两端等待交集 p95 都为零。C 的默认诊断新批由 5 次增至 11 次，跨过 150 次样本的 p95 边界。挂载读取增加了 Voice 和 Sandbox 等锁访问，诊断四端从 p95 起全部有交集。不能从插桩的等待份额推断普通入口获得同样收益。

Default B overlap p95 was zero in both arms. Default diagnostic C moved from five to eleven new reads, crossing the p95 boundary. Mounting adds lookups including Voice and Sandbox. Every mounted diagnostic observation at or above p95 overlapped. Diagnostic proportions do not transfer directly to plain runs.

| 诊断 p95 µs / Diagnostic | B default | B mounted | C default | C mounted |
| --- | --- | --- | --- | --- |
| writer/stage_prepare | 2.000 → 1.000 | 1.792 → 1.542 | 0.875 → 1.916 | 1.333 → 1.250 |
| writer/write_wait | 256.584 → 237.375 | 0.167 → 0.125 | 244.833 → 245.042 | 0.125 → 0.084 |
| writer/stage_matching | 173.334 → 113.709 | 221.209 → 197.583 | 116.417 → 176.250 | 182.583 → 151.000 |
| writer/stage_descriptors | 246.041 → 245.125 | 261.541 → 293.042 | 228.458 → 243.791 | 271.000 → 262.542 |
| writer/stage_revision | 0.042 → 0.042 | 0.042 → 0.042 | 0.042 → 0.042 | 0.042 → 0.042 |
| writer/stage_tree_wait | 0.167 → 0.125 | 0.208 → 0.084 | 0.084 → 0.167 | 0.125 → 0.083 |
| writer/stage_tree_check | 493.000 → 344.250 | 517.125 → 396.000 | 471.917 → 504.250 | 518.417 → 492.334 |
| writer/stage_tree_commit | 181.583 → 139.250 | 186.750 → 156.375 | 143.583 → 186.167 | 145.208 → 139.083 |
| writer/stage_tree_release | 0.083 → 0.042 | 0.083 → 0.083 | 0.042 → 0.042 | 0.083 → 0.042 |
| writer/stage_remove | 47.625 → 44.625 | 41.083 → 43.459 | 48.583 → 2.750 | 48.333 → 2.833 |
| writer/stage_overwrite | 944.958 → 748.792 | 1104.459 → 972.791 | 877.458 → 962.209 | 957.500 → 869.625 |
| writer/stage_publish | 0.083 → 0.042 | 0.042 → 0.083 | 0.042 → 0.042 | 0.042 → 0.042 |
| writer/hold_other | 0.626 → 0.540 | 0.582 → 0.835 | 0.541 → 0.542 | 0.666 → 0.584 |
| writer/release | 0.250 → 0.042 | 4.875 → 4.917 | 0.125 → 1.417 | 4.750 → 4.375 |
| writer/stage_notify | 0.375 → 0.291 | 0.458 → 0.667 | 0.333 → 0.375 | 0.542 → 0.500 |
| writer/cleanup_return | 0.500 → 0.292 | 0.375 → 0.417 | 0.333 → 0.417 | 0.375 → 0.292 |
| during_write/start_skew | -3.125 → -3.917 | 0.333 → 0.583 | -3.375 → -1.250 | -2.042 → -2.750 |
| during_write/wait | 0.125 → 0.084 | 2288.500 → 1891.998 | 0.084 → 1500.292 | 2098.042 → 1922.876 |
| during_write/overlap | 0.000 → 0.000 | 2279.875 → 1882.125 | 0.000 → 1485.000 | 2089.833 → 1910.917 |
| during_write/overlap_release | 0.000 → 0.000 | 4.875 → 4.917 | 0.000 → 1.417 | 4.750 → 4.375 |
| during_write/residual | 0.125 → 0.084 | 15.583 → 12.459 | 0.084 → 8.084 | 13.125 → 13.584 |

`release` 包围写锁释放，`overlap_release` 是读等待与该不确定区间的交集。`residual` 是 W−O，包含释放附近的交接、调度和其他等待。`hold_other` 是父段未被互斥子段覆盖的时间。`start_skew` 为读开始减写开始。墙钟含抢占，各分位不得相加。诊断已将 `tree_check` 结束移到首次写入代次之前。`duplicate`、`tree_error`、`empty`、`exhausted`、`withdraw`、`repeat` 在独立退出路径断言中分别核对，未混入自然竞争。

Release brackets the actual unlock. Its overlap is uncertain. Residual W−O includes handoff, scheduling and other waits. Hold other is time outside disjoint stages. Skew is reader start minus writer start. Wall time includes preemption. Quantiles are not additive. Tree preflight now ends before generation mutation. The separate exit probe checks duplicates, tree errors, empty publication, exhaustion, withdrawal and repeated withdrawal.

| 默认诊断 / Default · p50 | B alloc #/B | B free #/B | C alloc #/B | C free #/B |
| --- | --- | --- | --- | --- |
| prepare | 2/1626128 → 2/1626128 | 0/0 → 0/0 | 2/1626128 → 2/1642512 | 0/0 → 0/0 |
| matching | 2000/30900 → 2000/30900 | 2000/30900 → 2000/30900 | 2000/30900 → 2000/30900 | 2000/30900 → 2000/30900 |
| descriptors | 2000/30900 → 2000/30900 | 1/728000 → 1/728000 | 2000/30900 → 2000/30900 | 1/728000 → 1/728000 |
| tree_check | 4002/1212792 → 4002/875376 | 2000/30900 → 2000/30900 | 4002/1212792 → 4002/1212792 | 2000/30900 → 2000/30900 |
| tree_commit | 2001/374900 → 2001/374900 | 2002/1181892 → 2002/844476 | 2001/374900 → 2001/374900 | 2002/1181892 → 2002/1181892 |
| remove | 0/0 → 0/0 | 1/34824 → 1/34824 | 0/0 → 0/0 | 1/34824 → 1/51208 |
| overwrite | 4000/126800 → 4000/126800 | 14000/1725500 → 14000/1725500 | 4000/126800 → 4000/126800 | 14000/1725500 → 14000/1725500 |
| call | 14005/3402420 → 14005/3065004 | 20005/5323320 → 20005/4985904 | 14005/3402420 → 14005/3418804 | 20005/5323320 → 20005/5339704 |

### 覆盖阶段 / Overwrite detail

先用独立 test 栈采样确认树路径在目录栈中出现 79/170、107/225、80/178 次。另在生命周期副本逐项记线程分配和释放，不逐行读时钟。每种规模 5+30，逐次核对五段之和等于覆盖父段。`resource_timings` 用 2 行 Gateway，其余用 Search 形状静态来源。千行使用补零名称，故字节与并发夹具略有差别。分配统计按请求大小计算，释放可以来自早先安装的对象。

Separate test profiles first located tree work in 79/170, 107/225 and 80/178 registry samples. A disposable lifecycle probe then counted thread allocations and frees per operation without per-row clocks. All five components balanced to the parent on every measured run at each size, five warmups plus 30 samples. Two rows use Gateway. The other sizes use static Search-shaped resources with padded names, so byte counts differ slightly from contention. Counts use requested sizes and include releases of previously installed data.

| 行 / Rows | 覆盖分配 / Overwrite alloc #/B | 覆盖释放 / Free #/B | 整次分配 / Call alloc #/B | 整次释放 / Free #/B |
|---|---|---|---|---|
| 1 | 4/127 | 14/1726 | 19/6082 | 25/8003 |
| 2 | 8/222 | 28/3370 | 33/6596 | 45/10420 |
| 100 | 400/12700 | 1400/172600 | 1405/236200 | 2005/428300 |
| 1000 | 4000/127000 | 14000/1726000 | 14005/3403120 | 20005/5324120 |

| 千行操作 / 1,000 calls each | 分配 / Alloc #/B | 释放 / Free #/B | 采样栈命中 / Stack hits ×3 |
|---|---|---|---|
| `pending.remove_entry` | 0/0 | 0/0 | 79, 92, 102 |
| `provider_id()` | 2000/96000 | 0/0 | 52, 47, 55 |
| 绑定克隆 / Token clone | 2000/31000 | 0/0 | 42, 52, 46 |
| 目录插入 / Map insertion | 0/0 | 2000/31000 | 237, 202, 217 |
| 旧值析构 / Old entry drop | 0/0 | 12000/1695000 | 262, 290, 279 |

三次 `sample` 各 3 秒、1 ms 间隔，独立优化副本保留符号，用 `nm -n` 结合相对地址恢复。目录栈分别 1730、1749、1745 次，内含树 615、640、629 次。旧令牌全局键、目录键、树输入键、返回令牌 ID 各 2,000 次分配、31,000 字节。计数函数禁止内联，会扰动布局。采样只支持定位，不能换算每行耗时。第四轮延后析构已经缺乏稳定收益，本轮也没有证据支持把同步销毁藏到写调用之后。

Three 3-second samples at 1 ms used a separate optimized build retaining symbols. Map relative addresses with `nm -n`. Registry stacks numbered 1730, 1749 and 1745, including 615, 640 and 629 tree frames. Global lookup keys, pending IDs, tree input IDs and token IDs each allocated 2,000 times and 31,000 bytes. Non-inlined counters perturb layout. Stack frequency locates work only. Round four already found unstable gains from deferral. Synchronous destruction stays inside the call.

## 事务与计量复核 / Transaction and measurement checks

独立计量审阅抽查原始记录，主会话复算全部配对。首次事务审阅超时，另一次只读审阅核对了实际差异、被撤回的两份补丁、冲突变异和六种交错。整分支审阅覆盖 `f43154b5c93a..8343838016`，计划的五项重点均通过。后续补充基线适用范围与本段说明，未改代码或重算判据。

An independent reviewer spot-checked measurements. The main session replayed all pairs. After a timeout, a fresh transaction review checked the actual changes, both rejected patches, a conflict mutant and six schedules. Whole-branch review through `8343838016` passed all five plan checks. Later documentation clarifies scope and review coverage without changing code or criteria.

三个版本的强制交错各通过六种顺序。默认经过 Browser、scan，挂载经过 Voice、Browser、Sandbox、scan。写先、扫描先、两次访问间写入分别要求本次扫描取得新、旧、新。三种顺序均检查写后新批。使用真实锁、握手、限时等待和 panic 唤醒。受控夹具逐行检查 1,000 行的顺序、ID、版本、批次载荷和 schema 指纹，并核对原 cursor。自然竞争夹具使用静态来源，检查行数、相邻版本与顺序。两者的发布回调均为空。另由 Search 真后端测试覆盖同名重发、换名、在途完成、旧路由失效、新调用命中和配置冲突回滚。两种验证不能相互替代。

All three arms passed six controlled schedules each. Default visited Browser and scan. Mounted visited Voice, Browser, Sandbox and scan. Writer first, scan first and publication between lookups yielded new, old and new scans respectively. Every post-commit scan saw new data. Real locks and bounded handshakes include wakeup on panic. The controlled probe checks 1,000 ordered IDs, revisions, batch tags, schema fingerprints and the original cursor. Natural races use static sources and check row count, adjacent revisions and ordering. Both use an empty callback. Separate Search tests exercise real routing on same-name and renamed publication, admitted calls finishing, stale route rejection, new backend hits and conflict rollback.

新增 [scope_conflict_rolls_back_the_entire_replacement](../../../src/capability/provider_registry.rs) 将输入最后一条移入已占用的域，断言两个原绑定、原目录版本不变，回调与通知均为零。输入顺序无法规定树哈希表的迭代顺序。既有混合测试核对同 ID 换域、陈旧令牌与重复撤回。定向集覆盖签发树与目录、调用者、可见域、模式、路由、claim、关闭、过期、版本与计数耗尽。没有修改授权策略。

The added test moves the final input into an occupied scope. Both original bindings and catalog revision survive without callbacks or notifications. Input order does not determine tree map traversal. The mixed test covers scope changes, stale tokens and repeated withdrawal. Focused checks also cover issuer, registry, caller, visibility, mode, routing, claims, closure, expiration, revision and nonce exhaustion. No authority policy changed.

**单列既有问题 / Separate baseline finding**　原版隔离测试中，两个独立 Facade 首次发布同名 Search，交叉验证内部 `BackendLease` 均为 `Ok(())`。重发后两次旧租约校验均为 `Err(StaleOwner)`，本地撤回也拒绝。`RegistrationToken` 的签发树隔离仍通过。这里仅证明进程内对象校验可接受另一实例的首代租约，未证明外部请求能传递此类对象。原始记录 `A-internal.log.stderr`。变更租约签发边界须另行设计和批准。

Two independent baseline facades publishing the same Search name initially accepted each other's internal `BackendLease` in an isolated test. Both stale checks returned `Err(StaleOwner)` after renewal. Local withdrawal rejected the lease. Registration token issuer isolation passed separately. This exercises in-process validation only. External reachability is unknown. See `A-internal.log.stderr`. A lease authority change requires a separate design and approval.

### 回放与反例 / Replay and counterexamples

回放现在拒绝缺失整组 `RACE`、错配版本、跨位长度错误、双读线程重复、扫描计数错误、外层短于内部 describe 或 encode、并发窗口未包住双方。旧格式仅可显式 `--legacy`，不能与采集一起使用。损坏 `dense,5` 为 999 行时报告该行。多项缺失曾随哈希种子 3 先报 `WRITE,7`，改为确定顺序，种子 1–12 全部通过。全部 16 份正式 CSV 从原日志复算逐字段相同。另回放八组 A/A。没有拿旧摘要替代原日志。证据脚本 `series.sh` 在已有结果目录时拒绝覆盖。

Replay now rejects missing RACE groups, mismatched revisions, digit rollover errors, duplicate reader threads, wrong scan counts, out-of-bounds describe and encode spans and insufficient windows. Historical input requires explicit `--legacy`, incompatible with capture. A 999-row `dense,5` failure points to that sample. Seed 3 exposed unstable missing-sample order. Seeds 1 through 12 passed after deterministic ordering. Replaying the raw logs matched every field of all 16 formal CSVs. Eight A/A series also replayed. The evidence runner refuses to overwrite existing results.

独立计量审阅建议检查慢读聚集。逐一复算 280 份日志，B 主测超过 2 ms 的读由 7 增至 15，轮内 p95 超过 2 ms 的轮数由 1 增至 4。C 由 7 增至 12，轮数却由 3 降至 2。复测分别为 0→3 和 0→1 次。四组方向一致，A/A 是早先独立运行，不能排除调度变化。审阅中关于秩不变则分位值不变的判断可用 `B-main-default/1-b.log` 反驳。该轮第 28–30 位为 1.016333、2.309791、2.325250 ms。仅作算术反例，末两项各减 170 µs，秩不变，p95 变为 2.139791 ms。正式判胜未修改任何数据。C 的合并写 p95 和 CPU 上升，轮值范围重叠，不满足稳定退化判据。

Independent measurement review prompted a check for clustered slow observations. Across 280 logs, B main had 7→15 reads over 2 ms and 1→4 rounds with p95 over 2 ms. C main had 7→12 reads but 3→2 rounds. Repeat counts rose 0→3 and 0→1. Earlier A/A was separate, so scheduling remains a possible cause. Unchanged rank does not imply unchanged latency. In B main default round 1, candidate ranks 28–30 were 1.016333, 2.309791 and 2.325250 ms. Subtracting 170 µs from just the last two for an arithmetic check leaves their ranks unchanged but gives p95 of 2.139791 ms. No decision used modified data. C's pooled write p95 and CPU rose with overlapping ranges. Neither qualifies as a stable regression.

## 真实服务器 / Live servers

原版与最终分支的服务器 SHA-256 均为 `427b2684eb528605b96115998506eeb07724f821c448fd94db7bed6a8f9f87a5`，Webhook 均为 `d953b53c1665f31cc452c4c7f8acae4e2da0186eace15bba6b600b9a1c7cf809`。下表 F 表示最终保留版本。两组同二进制，衡量兼容性与噪声。每种配置五对进程，单连接串行，每项 20 次预热加 200 次采样。禁用实例仅用于发现和列表。签名发送另起独立场景，每进程收到 220 个回调。范围均重叠。16 实例过滤 p95 在反转首次启动顺序后由较快变为较慢，第四轮两次均偏慢的现象没有稳定复现，原因仍未知。前三批各 60 项触发了旧监控，留在 `concurrent-{1,2,3}/`。核对父进程及参数后仅排除服务器自身的 `cargo --version`，完整重采下表。

A and final F have identical server and Webhook hashes above. This measures compatibility and variability. Each configuration used five alternating pairs, serial requests on one connection, 20 warmups and 200 samples per method. Discovery and listing used disabled instances. Separate signed sends delivered 220 callbacks per process. All p95 ranges overlap. Reversing the starting arm reversed the direction at 16 filtered instances. Round four's two slower results did not recur consistently. Attribution remains open. The original load monitor flagged three complete series of 60 processes. They remain archived. After checking process ancestry and arguments we excluded only the server's own Cargo version check and repeated the entire series.

| 实例 / Instances | 方法 / Method | 行 / B · Rows / bytes | A p50/95/99 µs | F p50/95/99 µs | p95 A / F 范围、胜平、A/F · Ranges, W/T, ratio |
|---|---|---|---|---|---|
| 0 | describe_filtered | 0/30 | 545.8/584.5/622.6 | 551.1/596.4/661.8 | 553.7–594.7 / 574.2–603.3 · 0/0 · 0.980 |
| 0 | describe_full | 10/16481 | 1542.4/1704.9/1903.0 | 1540.1/1692.0/1896.0 | 1636.9–1807.3 / 1641.1–1733.4 · 3/0 · 1.008 |
| 0 | channels_list | 0/248 | 200.8/251.5/300.4 | 203.8/251.4/302.2 | 213.4–281.2 / 244.4–254.9 · 3/0 · 1.000 |
| 1 | describe_filtered | 1/662 | 590.2/623.9/650.2 | 591.4/638.1/677.2 | 613.8–629.1 / 614.5–643.6 · 0/0 · 0.978 |
| 1 | describe_full | 11/17114 | 1575.9/1745.6/2072.8 | 1574.9/1748.8/2227.5 | 1693.2–1838.5 / 1684.2–1942.1 · 3/0 · 0.998 |
| 1 | channels_list | 1/592 | 234.6/268.0/292.6 | 238.7/280.8/330.5 | 255.2–273.4 / 256.4–316.0 · 1/0 · 0.955 |
| 16 | describe_filtered | 16/10163 | 1086.9/1181.8/1328.4 | 1080.6/1140.3/1191.7 | 1139.9–1252.0 / 1121.2–1158.2 · 4/0 · 1.036 |
| 16 | describe_full | 26/26615 | 2091.5/2278.7/2578.8 | 2082.7/2280.4/2713.2 | 2211.9–2352.2 / 2223.8–2385.2 · 4/0 · 0.999 |
| 16 | channels_list | 16/5775 | 550.3/585.2/615.8 | 548.4/590.4/624.9 | 577.2–599.0 / 575.2–605.5 · 2/0 · 0.991 |
| 128 | describe_filtered | 128/81199 | 4692.7/5120.4/5962.2 | 4695.8/5139.6/5912.7 | 4880.6–5263.5 / 4878.7–5479.8 · 2/0 · 0.996 |
| 128 | describe_full | 138/97651 | 5813.1/6342.8/6624.3 | 5779.1/6174.3/7215.6 | 5951.8–6457.3 / 5984.5–6595.3 · 3/0 · 1.027 |
| 128 | channels_list | 128/44557 | 2794.0/3047.0/3204.2 | 2820.0/3124.9/3372.4 | 2857.5–3144.8 / 2833.3–3272.6 · 2/0 · 0.975 |
| reverse16 | describe_filtered | 16/10163 | 1086.0/1147.1/1213.0 | 1090.3/1198.2/1461.7 | 1123.0–1205.9 / 1121.2–1284.6 · 2/0 · 0.957 |
| reverse16 | describe_full | 26/26615 | 2086.0/2430.9/5044.0 | 2069.6/2270.7/2494.0 | 2181.7–2951.9 / 2194.0–2314.8 · 4/0 · 1.071 |
| reverse16 | channels_list | 16/5775 | 546.8/589.9/650.2 | 548.8/585.2/614.2 | 555.0–648.6 / 566.8–595.0 · 2/0 · 1.008 |
| send | webhook_send | 220 callbacks | 834.1/1120.3/1479.0 | 839.6/1036.9/1241.1 | 836.3–1253.6 / 929.8–1143.0 · 3/0 · 1.080 |

### 同一进程千行发布 / Live thousand-row publication

[探针 / Probe](../../../qa/channels/measure_search_publication.py) 在同一隔离服务器（PID 46592）使用四条已认证连接。通过已有 `config.patch` 切换 Search 的 `max_results` 并要求实时生效，同时发现同名的 1,000 个本地配置后端。没有请求外部搜索。35 次版本变化为 9→11，随后 11→12 直到 44→45。首跳说明不能假设全局版本相邻。每轮前后各一次哨兵读取，另有 403 次竞争读。所有 473 次均校验完整有序 ID、单一版本、schema 指纹、状态字段、去版本摘要和 cursor，紧凑结果 565,029 或 566,029 B。每轮写后读均为新批。

Four authenticated connections shared one isolated server. Existing live Search configuration updates changed max_results while three readers queried 1,000 named providers. No external search ran. Versions advanced 9→11 then by one to 45. Each of 35 rounds had before and after reads plus 403 racing requests overall. All 473 reads verified ordered IDs, a single revision, schema fingerprints, status, constant revision-free digest and cursor. Compact results were 565,029 or 566,029 bytes. Every post-update read observed the new batch.

| 客户端往返 / Client RTT | n | p50 ms | p95 ms | p99 ms |
|---|---:|---:|---:|---:|
| 竞争读 / Racing | 403 | 33.550 | 67.293 | 73.105 |
| 旧 / Old | 364 | 33.283 | 67.683 | 73.105 |
| 新 / New | 39 | 36.519 | 59.253 | 80.382 |
| 覆盖发布 / Spanning publication | 31 | 32.290 | 55.555 | 59.933 |
| 配置更新 / Config patch | 35 | 208.926 | 327.855 | 361.108 |

同一单调时钟下，发布时刻下界取更新发起与所有旧读发起的最大值，上界取更新返回与所有新读返回的最小值。每轮下界均小于上界。覆盖整个可能区间的 31 次请求分布在 26 轮，全为旧读。其余请求不判定。覆盖组是竞争读的子集。仅证明客户端请求在发布时尚未结束，无法推断服务端读锁等待或候选的 RPC 收益。配置更新包含重建、校验和持久化等工作。

Using one monotonic clock, bound publication below by the latest of patch start and old read starts, and above by the earliest of patch completion and new read completions. Every interval had positive width. Across 26 rounds, 31 old reads spanned the whole possible interval. This subset proves an outstanding client request at publication. Other overlaps remain unclassified. Server lock waits and candidate RPC gains cannot be inferred. Config patch also includes rebuilding, validation and persistence.

## 回归与复跑 / Verification and replay

| 验证 / Test | 原版 / Base | 最终 / Final |
|---|---|---|
| 8 threads, 128 MiB stack | 21,853 / 0 / 42 | 21,854 / 0 / 42 |
| 默认栈与并发 / Defaults | 21,853 / 0 / 42 | 21,853 / 1 / 42 → 21,854 / 0 / 42 |
| Core 检查 / Required regressions | 70 × 2 | 70 × 2 on passing runs |
| 定向 / Focus | 299 | 300 each, A/B/C |
| Memory 隔离 / Isolation · Projection · Feishu | 1 / 8 / 5 | 1 / 8 / 5 |

全库按通过、失败、忽略列出。默认并发首轮 `builtin_tools::bash_exec::tests::every_process_action_face_reaches_the_journal_resolver` 在 `src/builtin_tools/bash_exec.rs:2569` 解析 poll 返回时出现 `EOF while parsing a value`，全库与检查分别返回 101 和 1。保留首次失败。该用例隔离 10/10 通过。同二进制同条件再跑全库后，逐名对比两种配置，新增仅跨域回滚测试。未查明首次失败原因。授权轮换、降权、重绑、网络冲突与关闭、签名 Webhook 及飞书可信路径通过。飞书两份签名均验证，退出后清理私有临时副本。接线审计两个既有项、无新增。三个图谱范围均已刷新。

Library counts show passed, failed and ignored. The first final default run failed on an empty poll result at the location above. Both exits (101 and 1) are retained. The case passed ten isolated runs. Comparing complete names after a same-binary default rerun and the eight-thread run leaves only the added rollback test. The first failure remains unexplained. Authorization changes, rebind, listener conflict, shutdown, signed callbacks and trusted Feishu loading passed. Both signatures verified and private staging was removed. Wiring audit found two existing items and no additions. All three graph scopes were refreshed.

### 复跑 / Reproduction

**集成附记**。下文的实验和行数以 `83a656085d` 为准。原工作树 `target/evidence/` 在恢复集成时已缺失，原始日志和清单无法复验。末尾四条回放命令需要原始归档。主仓库本地 `.worktrees/_evidence/zahir-round5-83a656085d/recovered/` 仅含部分恢复的工具、审阅和重新生成的候选差异。后续 `main` 引入 `OwnedDelta`，诊断补丁新增 `tree_prepare`，树锁覆盖发布回调。实服探针改为轮换每项 SearXNG 的请求间隔，旧夹具更改全局 `max_results` 只会更新路由默认值。两种负载分开报告。

**Integration note.** The measurements and line counts refer to `83a656085d`. The original evidence directory was missing when integration resumed. Its raw logs and manifest could not be rechecked. The final four replay commands require the original archive. The local recovery path above contains partial tools, reviews and regenerated candidate diffs. With `OwnedDelta` the diagnostic patch adds `tree_prepare` and tracks the tree lock through the callback. The live probe now rotates each SearXNG request interval. The former global `max_results` edit changes routing defaults only. Report these loads separately.

从[任务入口](../prompts/2026-12-13-zahir-atomic-publication.md)完成两个子模块、隔离目录、工具链参数与全库构建。实服构建和签名步骤见[第一轮](2026-12-12-zahir-discovery-performance.md)。以下从工作树根运行。客户端需要 Python 3.11 以上及 QA 依赖。配对采集使用全新输出目录，详见[第四轮](2026-12-13-zahir-replacement-write-lock.md)。回放省略 `--binaries`，挂载加 `--mounted`。

Start with both gitlinks, private homes, locked flags and full builds from the linked brief. Follow round one for live builds and signing. Run from the worktree with Python 3.11+ and QA dependencies. For new captures use fresh directories and the round four build instructions. Replay omits `--binaries`. Add `--mounted` for mounted data.

```bash
python3 -m unittest discover -s scripts -p test_measure_resource_discovery.py
python3 -m unittest discover -s qa/channels -p test_measure_search_publication.py
git apply --check scripts/resource_discovery_trace.patch
cargo build --locked --profile test -p alephcore --bin aleph-server -p aleph-webhook-provider --bin aleph-webhook-provider
python3 qa/channels/measure_search_publication.py --server target/debug/aleph-server --rounds 35
python3 qa/channels/measure_channel_discovery.py --server target/debug/aleph-server --namespace aleph/gateway/channels --companion target/debug/aleph-webhook-provider
```

当时的原始证据位于本分支工作树 `target/evidence/`，不随源码提交。原目录含 `commands.log`、`status.tsv`、`decisions.tsv`、各次原始日志、监控、编译参数、剖析和审阅。B/C 的生产差异分别为 `B.patch` 和 `C.patch`，仅应用到各自的 `249a5ed707` 导出副本，诊断另加对应的 `*-trace.patch`。A 使用提交的诊断补丁。切勿把候选应用到最终工作树。诊断和计数副本不参与普通计时。

The original ignored evidence directory contained command and exit logs, decisions, process data, compiler arguments, profiles and reviews. Apply each archived patch independently to a fresh export of the common commit with both submodules. Diagnostics additionally use the matching trace patch, or the committed trace patch for A. Keep the final tree clean. Instrumented and counting builds do not enter plain timing.

```bash
E=target/evidence
python3 scripts/measure_resource_discovery.py "$E/B-main-default" --pairs 20
python3 scripts/analyze_resource_contention.py "$E/C-diag-mounted" --mounted --pairs 5
python3 "$E/verify-final.py"
(cd "$E" && shasum -a 256 -c measurements.sha256)
```

**同步附记**。相对第一父提交 `c5d9751621`，本地合并 `4007e82af2` 保留 `OwnedDelta` 生产实现，Rust 仅新增跨域回滚测试。原始目标工作树及 `codex/zahir-atomic-publication` 已清理，本地恢复材料不属于原始证据。诊断现用 `ResourceSource::Status` 标记批次，并按实际目录检查数验证；Channel 探针扫描 148 项，响应含 128 个实例。同步远端 `91e22d2a7b` 未产生文本冲突，其 `5c0d82abf6` 已更新原版 7 项失败所涉及的测试。后续复验应以最终同步提交为准。

**Synchronization note.** Compared with its first parent `c5d9751621`, local merge `4007e82af2` preserves the `OwnedDelta` production implementation. The only Rust addition is a rollback test. The task worktree and branch were removed. Local recovery material is not original evidence. Diagnostics now use `ResourceSource::Status` and validate catalog inspection counts; the Channel probe scans 148 entries and returns 128 instances. Remote `91e22d2a7b` merged without text conflicts. Its `5c0d82abf6` updates the tests behind all seven baseline failures. Treat the final synchronized revision as the verification target.

### 变更行数 / Line accounting

相对 `f43154b5c93a`，按 `git diff --numstat` 统计。诊断补丁归工具，Rust 测试和两份 Python 测试归测试。撤回差异和本地原始证据不计入提交。 / Against the local base, count the trace patch as tooling and Rust and Python tests as tests. Rejected diffs and raw local evidence are excluded.

| 类别 / Category | 新增 / Added | 删除 / Removed | 净 / Net |
|---|---:|---:|---:|
| 生产 / Production | 0 | 0 | 0 |
| 测试 / Tests | 99 | 10 | +89 |
| 工具 / Tooling | 181 | 15 | +166 |
| 文档 / Docs | 494 | 2 | +492 |
