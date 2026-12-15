# Zahir 第七轮错峰读取与候选复验 / Staggered discovery and candidate trials

2026-12-14 – 2026-12-15 · `codex/zahir-staggered-reads` · [设计 / Design](../specs/2026-12-14-zahir-staggered-reads-design.md) · [计划 / Plan](../plans/2026-12-14-zahir-staggered-reads.md)

**保留原版。** 同步组 6,000 次全读到旧批。错峰组 6,000 次中 2,282 次读到新批。目录竞争集中在少数慢读，按计划时刻计算时，发起延迟会改变结论。直接拼响应行和替换枚举格式化都未通过双挂载、双尾初筛。完整描述符有消费者依赖。保留现有发布结构，未取得可重复的生产加速。

**Keep the baseline.** All 6,000 simultaneous reads saw the old batch. Staggered reads saw the new batch 2,282 times in 6,000 requests. Catalog contention concentrated in the tail. Including launch delay changes the comparison. Neither direct row assembly nor enum formatting passed screening across both mounts and both tails. A consumer requires full descriptors. The publication structure stays unchanged. No repeatable production speedup was established.

## 边界与测量 / Scope and timing

起点 `4a9b4a10b51ac1e68391167c2d0d5efee90b3e96` 相对 `566ad115594f20f0b5d8272f2b3cb4396ef6da4e` 只新增[任务说明](../prompts/2026-12-14-zahir-staggered-reads.md) 72 行。plugins `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` 和 skills `eaf2d59234501b91021bd826a0f8a941b7a94da3` 均匹配。macOS 27.2.1，M3 Max 14 核，36 GiB，Rust/Cargo 1.99.1。锁文件、校验值和完整参数见证据目录 `host`、`original-hash.log`、`fixed-hash.log`、`*-rustc.json`。所有配置合成，Search 无外部调用。

The only change from the code baseline is the 72-line brief. Both gitlinks matched. The host, hashes and compile arguments above identify the builds. Synthetic local configurations only. No external Search calls.

内部主测用同一锁文件的优化测试入口，无生产内部插桩，opt 3、64 个代码生成单元、禁增量、两个 Tokio worker。OS 线程在各自计划时刻调用 `block_on`。D 从 `describe_mounted` 前到 `to_vec` 返回，排除后续校验和响应析构。第六轮 mapped 截止点另存。实服为独立未优化 QA 二进制，客户端 D 从实际发起到解析完成，服务端 D 仅用本进程接收到发送边界。不同进程时钟不相减。表中时间均为 ms，原始表以 ns 存储。

The optimized plain harness uses the locked dependencies, opt 3, 64 codegen units, incremental off and two Tokio workers. Separate OS threads call `block_on`. D starts before `describe_mounted` and ends after `to_vec`, before validation and response destruction. Keep the earlier mapped endpoint separately. Live QA uses unoptimized builds. Client D ends after parse. Server D uses local receive and send boundaries. Never subtract timestamps across processes. Times below are ms and raw times are ns.

各格先预热 5 轮。每种挂载先独立校准 30 次写入，T 分别为 115.761、116.369。每种计划各 5 对独立进程，交替反序，每进程 100 轮，每轮一个千项全变写者和三个读者。错峰按 `(3*i+j+20261214)%10` 取下表十个偏移。读写者共享 epoch，预留的 0.1T 同时平移读写双方。轮内不等上一读取完成，轮间等全部结束。模拟的是独立突发，未模拟长期持续队列。最近秩 p99 在 30 个样本时就是最大值。

After five warmups, each mount used 30 separate writes to calibrate T. Five pairs per schedule reversed order on alternate pairs. Each process measured 100 full changes with three readers. The seed and offsets above fix the schedule before each burst. The epoch lead applies to both sides. Reads within a burst do not wait for one another. Bursts drain between rounds. This synthetic distribution says nothing about steady production queues. Nearest-rank p99 is the maximum for 30 samples.

## 读尾与写入 / Read and write tails

| 挂载 / Mount | 计划 / Schedule | 读数 / Reads | 旧 / 新 Old / new | 读 p50 / 95 / 99 | 计划起点 p95 / 99 Due | 写 p50 / 95 / 99 |
|---|---|---:|---:|---|---|---|
| 默认 Default | 无写 Idle | 300 | 300 / 0 | 4.172 / 4.734 / 4.920 | 4.766 / 4.940 | — |
| 默认 Default | 同步 Sync | 3000 | 3000 / 0 | 4.112 / 4.562 / 4.863 | 4.609 / 4.972 | 119.687 / 142.103 / 156.561 |
| 默认 Default | 错峰 Stagger | 3000 | 2101 / 899 | 2.262 / 3.166 / 4.599 | 7.821 / 8.966 | 124.026 / 147.912 / 163.899 |
| 额外 Extra | 无写 Idle | 300 | 300 / 0 | 3.976 / 4.498 / 4.798 | 4.527 / 4.818 | — |
| 额外 Extra | 同步 Sync | 3000 | 3000 / 0 | 4.107 / 4.565 / 4.810 | 4.611 / 4.905 | 117.908 / 134.293 / 146.736 |
| 额外 Extra | 错峰 Stagger | 3000 | 1617 / 1383 | 2.267 / 3.212 / 4.713 | 7.956 / 9.748 | 117.359 / 130.986 / 145.786 |

表中错峰沿用实际新旧比例。各半重算后，p95 仍低于同步全旧，p99 默认高 0.184，额外挂载舍入后相同。两组的读写重叠也不同。默认写 p95、p99 分别高 4.1%、4.7%，额外为低 2.5%、0.6%。候选的 5% 回退门槛适用于同计划的配对结果。

The table uses the observed mixture. With equal weights, staggered p95 stays below all-old sync, while p99 is 0.184 higher on default and equal after rounding on extra. Read/write overlap also differs. Writer p95 and p99 are 4.1% and 4.7% higher on default, 2.5% and 0.6% lower on extra. The 5% regression gate applies to matched pairs under one schedule.

无写对照每挂载一个进程，三读同步，旧表示未变化。同步与错峰正式读均无漏发、错误、超时或错误批次。按发起晚于计划 1 ms 记积压，同步各 9 次，错峰分别 2,447 和 2,461 次。错峰发起偏差 p95 为 5.031 和 5.033，写者偏差中位数为 3.153 和 3.169。发起后单读 CPU p95 从 3.963 和 3.977 变到 2.881 和 2.874。计入计划偏差，错峰双尾反而更长。发起偏差包含计时器与唤醒，线程 CPU 和墙钟的差还含抢占与等待。没有独立的内核运行队列时间。

Idle has one simultaneous-reader process per mount. Old means unchanged. No missing, failed, timed-out or invalid primary reads. Launch lag exceeded 1 ms for 9 synchronous reads per mount and 2,447 and 2,461 staggered reads. Staggered p95 lag was 5.031 and 5.033. Writer median lag was 3.153 and 3.169. Read thread CPU p95 fell from 3.963 and 3.977 to 2.881 and 2.874. Both tails rise when measured from scheduled time. Timer delays and wakeups affect lag. Wall time minus thread CPU also includes preemption and waiting. Kernel queue time is unresolved.

| 偏移 / Offset %T | 默认旧 / 新 Default | 额外旧 / 新 Extra | 实服夹具 C 旧 / 新 Live C |
|---:|---:|---:|---:|
| -10 | 300 / 0 | 300 / 0 | 30 / 0 |
| 5 | 300 / 0 | 300 / 0 | 30 / 0 |
| 40 | 300 / 0 | 300 / 0 | 30 / 0 |
| 85 | 300 / 0 | 284 / 16 | 22 / 8 |
| 96 | 231 / 69 | 165 / 135 | 1 / 29 |
| 99 | 204 / 96 | 116 / 184 | 0 / 30 |
| 100 | 204 / 96 | 92 / 208 | 0 / 30 |
| 102 | 175 / 125 | 49 / 251 | 0 / 30 |
| 110 | 86 / 214 | 11 / 289 | 0 / 30 |
| 150 | 1 / 299 | 0 / 300 | 0 / 30 |

偏移只表示计划。默认错峰旧批和新批 p95/p99 分别为 2.920/3.660 和 4.060/5.389，额外为 2.801/3.278 和 3.935/5.182。固定各半后是 3.395/5.047 和 3.274/4.810。同步全旧无法重加权。默认错峰无其他读在途时 2,516 次，p99 3.642。同时与另外两读重合时 84 次，p99 7.382。该分组偏向耗时较长的请求，只作描述。A/A 错峰 p99 跨进程默认 3.663 至 5.165，额外 3.827 至 5.711。默认和额外 p99 配对比值中位数分别为 0.984 和 1.057，五对进程重采样区间 0.912 至 1.121 和 0.801 至 1.492。不能把到达分布的差用作代码收益。

Offsets describe intent only. Old and new tail quantiles differ. Equal weighting yields 3.395/5.047 and 3.274/4.810. Sync has no new reads to reweight. Default staggered p99 was 3.642 for 2,516 reads without a concurrent reader and 7.382 for 84 reads overlapping both peers. Long reads are more likely to overlap. Five-pair A/A bootstrap intervals span 1 on both mounts. The differences across arrival schedules cannot establish a code improvement. See `costs.tsv`, `pairs.tsv`, `runs.tsv` and `windows.tsv`.

## 竞争与归因 / Contention and attribution

独立插桩各五进程，每个计划与挂载共 1,500 读。每请求按录得区间裁剪去重，W 是申请至获得锁的区间并集，含无竞争成本。O 是整次读取与写者持锁区间的交集并集。对 D、D−W、D−O 分别重排。另取实际取锁区间和写锁交集验证竞争。`try_read` 或 `try_lock` 失败单独只能证明瞬时不可用。

Five independent diagnostic processes give 1,500 reads per schedule and mount. W unions clipped acquisition intervals including uncontended overhead. O unions read intersections with writer holds. Rank each adjusted sample set separately. Intersect actual acquisition intervals with holds for evidence of contention. A failed try-lock alone only establishes instantaneous unavailability.

| 挂载与计划 / Cell | D p50 / 95 / 99 | D−W p50 / 95 / 99 | D−O p50 / 95 / 99 | 目录竞争读 / Contended reads |
|---|---|---|---|---:|
| 默认同步 Default sync | 5.579 / 6.095 / 6.487 | 3.696 / 4.092 / 4.342 | 5.579 / 6.095 / 6.487 | 0 |
| 额外同步 Extra sync | 5.658 / 6.274 / 6.930 | 3.767 / 4.185 / 4.674 | 5.658 / 6.274 / 6.930 | 0 |
| 默认错峰 Default stagger | 2.588 / 4.013 / 6.666 | 2.557 / 3.267 / 4.071 | 2.573 / 3.631 / 5.452 | 66 |
| 额外错峰 Extra stagger | 2.692 / 4.233 / 6.680 | 2.663 / 3.429 / 3.989 | 2.670 / 3.763 / 5.642 | 51 |

错峰 D−W 的进程内 p95/p99 比值中位数分别为 0.806/0.644 和 0.801/0.614。仅扣目录为 0.937/0.901 和 0.922/0.844，仅扣树为 0.870/0.799 和 0.839/0.775。D−O 为 0.934/0.896 和 0.878/0.846。两种挂载均不满足预注册 H2。插桩组改变了计时和批次比例，见上表与原版表的绝对时间，不作跨构建速度比较。

Within-process median staggered p95/p99 ratios after subtracting W are 0.806/0.644 and 0.801/0.614. Catalog only gives 0.937/0.901 and 0.922/0.844. Tree only gives 0.870/0.799 and 0.839/0.775. Removing O yields 0.934/0.896 and 0.878/0.846. H2 fails the preregistered halving criterion. Instrumentation changes durations and batch mix. The two tables show absolute observations. No cross-build speed claim follows.

| 实际到达阶段 / Observed stage | 默认旧 / 新 Default | 额外旧 / 新 Extra |
|---|---:|---:|
| 写前 Before | 150 / 0 | 150 / 0 |
| 工厂 Factory | 722 / 0 | 801 / 0 |
| 工厂结束至申请目录 Before request | 31 / 0 | 34 / 1 |
| 目录已锁至树锁 Catalog | 0 / 16 | 0 / 11 |
| 持树锁 Tree | 0 / 50 | 0 / 39 |
| 树结束至目录释放 Publish | 0 / 0 | 0 / 1 |
| 释放后至存储 Notify | 0 / 2 | 0 / 4 |
| 清理 Cleanup | 0 / 21 | 0 / 27 |
| 写后 After | 0 / 508 | 0 / 432 |

错峰组的输入处理、目录申请等待、释放瞬间、清理结束至返回均无自然命中。同步组在输入处理阶段分别命中 1,446 和 1,434 次。屏障另测构造中和申请前，每挂载每阶段 90 次全旧。已持目录、已持树、提交前、解锁后、清理中各 90 次全新。请求发起于屏障内，前三个锁内场景的首次取锁在释放后完成。人工暂停时间不计入自然组。这些观测支持所测交错的完整性，无法证明任意调度。

Staggered reads missed input processing, catalog acquisition, unlock and post-cleanup return windows. Simultaneous reads hit input processing 1,446 and 1,434 times. Separate forced runs saw 90 old batches per mount each during construction and before the lock request. They saw 90 new batches per mount each inside the catalog, inside the tree, before commit, after unlock and during cleanup. In the three locked windows the first acquisition completed after release. No artificial pause enters natural timing. This covers those interleavings only.

默认每读 2 次目录访问和 1,000 次树访问，额外为 4 和 1,004。每行在可见性和范围过滤后验证绑定代次与过期，再复制描述符、契约与来源，锁外排序。不同绑定不能共用一次授权。同步每挂载 1,500 次读取均遇到树忙，但没有目录写锁重叠。错峰树忙分别 137 和 145 次，目录和树取锁 p99 为 1.603/1.683 和 1.544/1.753。错峰最慢 16 读各有 14 读出现目录竞争。同步无写三读也有高尾，支持读者间竞争参与其中，未能量化每一段纯阻塞。

Each read made 2 catalog and 1,000 tree accesses by default, or 4 and 1,004 with extra mounts. Visibility, scope, binding generation and expiry precede copying. Sorting follows lock release. Distinct bindings still need distinct checks. Every synchronous diagnostic read encountered a busy tree without catalog write overlap. Staggered tree denials affected 137 and 145 reads. Catalog/tree acquisition p99 reached 1.603/1.683 and 1.544/1.753. Fourteen of the slowest 16 in each staggered group encountered catalog contention. Reader contention is plausible even without a writer. Pure blocked time remains unresolved.

| 错峰原始队列 / Original staggered cohort | 映射含子项 Map | 行外剩余 Map residual | 响应准备 Prepare | 字段转换 Wire | 状态 Status | Schema | 编码 Encode | 取锁 W |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 默认全部 Default all | 26.8% | 10.1% | 46.1% | 21.8% | 14.7% | 5.4% | 18.1% | 5.1% |
| 默认 p95 / 76 | 38.7% | 6.1% | 29.8% | 14.5% | 9.0% | 3.5% | 11.3% | 35.1% |
| 默认 p99 / 16 | 45.5% | 5.2% | 24.7% | 12.1% | 7.4% | 3.0% | 10.6% | 43.1% |
| 额外全部 Extra all | 26.2% | 9.9% | 45.6% | 21.5% | 14.7% | 5.2% | 17.7% | 4.8% |
| 额外 p95 / 76 | 38.1% | 6.1% | 31.1% | 14.9% | 9.8% | 3.4% | 11.4% | 32.6% |
| 额外 p99 / 16 | 42.0% | 5.9% | 27.9% | 12.7% | 9.5% | 2.9% | 9.2% | 40.4% |

占比为同组阶段之和除以 D 之和。映射剩余扣除逐行取树锁、查询和复制。Wire、状态和 schema 都嵌在准备内，W 跨多个阶段，列不可相加。即便把查询和复制都保留在映射工作内，只扣行取锁，映射与准备之和在 p95 组仅 49.27% 和 49.84%，p99 组 42.75% 和 45.79%。故 H3 不能解释整个慢尾。线程 D−CPU 在错峰 p99 为 2.112 和 1.925。分项、未解释间隙和独占值见 `diagnostic-cohorts.tsv`。

Shares divide summed stage time by summed D in the same cohort. Map residual excludes row acquisition, lookup and copy. Wire, status and schema sit within preparation. W spans stages. Columns overlap. Even counting lookup and copy, map plus preparation after removing row acquisition falls below half in both original slow cohorts. H3 does not explain the entire tail. Staggered p99 of wall time minus thread CPU was 2.112 and 1.925. See `diagnostic-cohorts.tsv` for residuals and exclusive costs.

错峰中，默认和额外的树查询分别占 D 的 9.49% 和 9.26%，复制 3.71% 和 3.66%，排序 4.61% 和 4.46%，记录边界间隙均约 0.03%。间隙小只说明时间账连续。映射剩余仍含迭代、判断、对象生成和计时开销。普通组计划至线程醒来 p95 为 5.021 和 5.022，醒来至处理器进入 p95 为 0.013 和 0.014。线程用 `sleep` 等待绝对计划时刻，无法从中单独分出定时器合并或操作系统排队。同步组 A/A 的同版本比较不能说明候选收益。错峰 A/A 的 p95、p99 胜平负默认各 3/0/2，额外 3/0/2 与 2/0/3。

On staggered reads, lookup accounts for 9.49% and 9.26% of D, copying 3.71% and 3.66%, sorting 4.61% and 4.46%. Both boundary gaps round to 0.03%. Iteration, predicates, object construction and probe cost remain in the residual. Plain p95 from due time to waking is 5.021 and 5.022. Wake to handler is 0.013 and 0.014. Sleep timers and OS scheduling remain intertwined. Staggered A/A wins, ties and losses at p95 and p99 are 3/0/2 for both default tails and 3/0/2 and 2/0/3 for extra.

## 更新机制和规模 / Updates and scaling

在无真实凭据的 SearXNG 夹具里，直接应用经 `SearchHandle::prepare` 比较输入，持久化补丁先 `preflight_patch`，保存后 `apply_persisted` 再读输入。`build_for_reload` 的实际工厂调用和成功数相同。每次有效变更只有一批投入使用。下表为每次成功操作的计数，N 取 1、100、1,000。仅改变 `verified`、无关网关配置或 `max_results` 均未重建实例。默认路由另走实服补丁。

For the credential-free SearXNG fixture, direct application compares inputs in `SearchHandle::prepare`. A persisted change preflights, saves, then reads inputs again in `apply_persisted`. Actual factory calls equal successes. One batch enters service per effective change. Counts below are per successful operation for each size. Toggling `verified`, unrelated gateway settings or `max_results` caused no rebuild. Live tests also changed the route default.

| 变化 / Change | 直接构造 Direct | 持久化构造 Persisted | 预检临时实例 Temporary | 替换实例 Replaced | 提交 / 版本 / 通知 Commits / revisions / events | generation / binding 增量 |
|---|---:|---:|---:|---:|---|---|
| 相同或仅路由 Same or route | 0 | 0 | 0 | 0 | 0 / 0 / 0 | 0 / 0 |
| 单项 Single | 1 | 2 | 1 | 1 | 1 / 1 / 1 | 1 / 1 |
| 全量 All | N | 2N | N | N | 1 / 1 / 1 | 1 / N |

千项直接 noop 仍采集 1,000 个输入并查凭据，完全相同的持久化补丁提前结束。单项直接比较 1,000 次，复用 999 项。持久化单项比较 2,000 次，复用记录 1,998 次，包含预检。两次遍历都没有凭据摘要计算。未变行的 Arc 身份、注入的健康状态、租约及版本保持，替换行旧租约失效。相同配置提前返回的复用计数器为零，不能读作丢弃。全量直接和持久化分别记录 1,000 和 2,000 次析构，后者含临时实例。直接单变在首、中、尾轮换。切类型、私网策略、模拟凭据、新增、删除、失败重试、禁用与恢复为单独机制对照，不给这些条件外推性能。

At 1,000 rows direct noop still captures inputs and checks the credential store. An identical patch exits early. Single changes compare 1,000 inputs and reuse 999 instances directly. Persisted counts of 2,000 and 1,998 include preflight. No credential digests were needed. Unchanged rows retained Arc identity, degraded health, leases and versions in the direct checks. Replaced leases expired. An early return skips the reuse counter. Full changes recorded 1,000 and 2,000 drops including temporary instances. First, middle and last positions rotate. Type, private policy, synthetic credential, membership, failure, retry, disable and restore cases establish mechanisms only.

| N | 直接普通写 p50 同 / 单 / 全 Plain write | 直接诊断写 p50 同 / 单 / 全 Direct diagnostic | 持久化诊断写 p50 同 / 单 / 全 Persisted diagnostic | 全量直接工厂 / 持锁 / 清理 Factory / hold / cleanup | 全量诊断读映射 / 准备 / 编码 Map / prepare / encode |
|---:|---|---|---|---|---|
| 1 | 0.014 / 0.107 / 0.098 | 0.010 / 0.122 / 0.117 | 0.125 / 12.886 / 13.012 | 0.097 / 0.006 / 0.001 | 0.001 / 0.003 / 0.001 |
| 100 | 0.280 / 0.347 / 11.233 | 0.348 / 0.412 / 12.152 | 0.281 / 13.366 / 36.025 | 11.593 / 0.219 / 0.090 | 0.258 / 0.233 / 0.050 |
| 1,000 | 2.179 / 2.428 / 113.233 | 3.231 / 3.546 / 131.265 | 1.856 / 21.740 / 253.241 | 126.134 / 1.951 / 0.956 | 3.115 / 1.689 / 0.626 |

默认挂载辅助矩阵，每格 30 轮。直接有同步读，持久化矩阵单独运行。千项全变持久化工厂 p50 为 225.565，写 p95/p99 为 275.110/284.584。独立阶段探针解析、预检、应用分别为 0.278、114.565、117.681。独立中位数不能相加。数据证明重复构造，不能把两种负载的差额全归给预检。见 `matrix.tsv` 和 `pre-review-replay.log`。

Default auxiliary matrix, 30 measured rounds per cell. Direct runs include simultaneous readers. The persisted matrix runs separately. Full persisted factory p50 is 225.565 and write p95/p99 is 275.110/284.584. Separate parse, preflight and apply medians are 0.278, 114.565 and 117.681. Medians do not add. Repeated construction is real. The workload difference prevents attributing the entire gap to preflight.

## 真实 Gateway / Live Gateway

原始环境和只改 PATH 的环境各三整组都观察到 Cargo，按冻结规则分别停止并保留原始文件。单独复现捕获了服务器自行探测 `cargo --version`，不能断言六次都是编译。实服夹具 C 在临时 HOME 链接固定工具链，未改服务器二进制、计时、排除条件或采样数。见 `host-b.md`、`host-c.md`、`formal.log`、`live-b.log`。只报告 C 的单进程结果。此处 C 表示环境，与设计方案 C 无关。

The original and PATH-only environments each stopped after three whole blocks flagged for Cargo. A separate reproduction caught the server probing `cargo --version`. The six exclusions stand. Live fixture C pins the toolchain in temporary HOME with identical binaries, timing, exclusions and sample counts. Only this fixture supplies the plain live timing below. This label is independent of design arm C.

| 计划 / Schedule | 旧 / 新 Old / new | 客户端 p50 / 95 / 99 Client | 写 p50 / 95 / 99 Write | 解析 p50 / 95 / 99 Parse | 积压 / 在途交叠 Late / overlap |
|---|---:|---|---|---|---|
| 同步 Sync | 300 / 0 | 52.778 / 59.474 / 65.776 | 303.802 / 348.748 / 360.343 | 2.001 / 2.528 / 4.133 | 56 / 300 |
| 错峰 Stagger | 113 / 187 | 32.048 / 55.152 / 63.880 | 295.284 / 327.914 / 344.556 | 1.934 / 3.148 / 4.516 | 148 / 120 |

实服 T 为 304.952。错峰固定各半 p95/p99 为 54.085/63.880。独立插桩实服错峰旧 118、新 182，服务端 D 为 31.297/35.745/36.678。中位数依次为参数 0.008、早期查询 0.650、映射 2.517、准备 4.278、装配 0.248、二次 `to_value` 区间 5.945、编码 12.574、清理 4.294、发送边界 0.129。发送后的纯网络时间和客户端唤醒无法独立识别。服务端 W 使用同线程不相交的早期目录、最终目录和树累计时间。可跨写锁逐段核对的只有最长早期取锁和最终取锁。一写三读这两个边界未见交集，不能排除其他区间。同步和错峰各有一次目录瞬时忙。

Live T is 304.952. Equal old/new weighting gives 54.085/63.880. Separate diagnostic staggered reads split 118 old and 182 new. Server D is 31.297/35.745/36.678. The medians above span parameters to send. Socket transit and client wakeup are inseparable. Server W uses disjoint early, final and tree acquisition totals. Only the longest early attempt and final attempt have boundaries for direct intersection. Neither overlapped a writer in the primary live series. Each schedule had one instantaneous directory denial.

两写两读错峰有两次早期取锁同时满足拒绝和写锁重合。100 行进程 71276 请求 4000113 重合 0.568375，千行进程 71660 请求 3000630 重合 6.889417。见 `server-locks.tsv`。这证明服务端确有竞争，无法把整段归作线程休眠。另测同键、异键、连续更新，按服务端提交顺序核对提交前 / 中间 / 最终批次，各得 19/36/5、19/35/6、20/36/4。单进程 73456 千行六类更新各 30 轮，480 次同步读全旧，写后复读与提交一致。各请求检查有序 ID、行数、摘要、版本向量和独立 cursor。普通客户端仅验证存在合法顺序。见 `orders.tsv`、`session.tsv`、`cells.tsv`、`cell-batches.tsv`。

Two staggered two-writer/two-reader cases combined a denied early attempt and overlap with a writer hold. The request IDs, process IDs and durations above establish contention, not time asleep. Same-key, disjoint and successive writes yielded 19/36/5, 19/35/6 and 20/36/4 observations before, between and after actual commits. One process also ran six update classes with 480 simultaneous old reads and successful post-write checks. Validate ordered IDs, row count, digest, version vector and independent cursor. Plain clients can only establish a possible order.

`dispatch.rs` 在中间件后把已有 `Value` 的响应再转为 `Value`，补 traceparent 后编码。`grab.py` 从合成配置的真实服务器取得千行 result，`fixed.rs` 截取前 N 行，重建不带 traceparent 的成功响应。优化离线夹具和未优化实服在构建参数、计时边界、负载与信封上均有差异，无法由两者数值换算收益或断言实服分配次数。五进程各 100 次的进程中位数再取中位数。1 / 100 / 1,000 行分别有 51 / 4,209 / 42,009 次分配调用，千行请求分配量 4,859,300 字节。千行 `to_value`、编码、释放各 0.806、0.434、0.463。单独克隆 schema 为 0.168、8,001 次调用。时间与计数分进程。分配量不等于峰值内存。未测直接移动后的效果。见 `fixed.tsv`。

After middleware the server converts an existing result tree into another JSON value, adds traceparent and encodes. `grab.py` collects a thousand-row result from a live server with synthetic configuration. `fixed.rs` takes the first N rows and rebuilds the response. Build profiles, boundaries, load and envelope differ from the unoptimized server. Live allocation counts and achievable savings remain unknown. Five optimized timing processes and five separate allocation runs used 100 samples each on fixed payloads without traceparent. Median allocation calls grow from 51 to 4,209 to 42,009. The thousand-row conversion requested 4,859,300 bytes. Value construction, encoding and drop took 0.806, 0.434 and 0.463. Isolated schema clones used 8,001 calls and 0.168. Requested bytes differ from peak memory. No move-based candidate was measured.

### 六读实服补测 / Six live readers

主测后独立冻结 `six.md`，在 8 条授权连接上用诊断实服分别运行 1、100、1,000 行，每格预热 5 次、正式 30 次。正式共 2,160 次竞争读取，按实际提交顺序核对，均为完整可见批次。同步 1,080 次全旧。错峰一写旧 / 新分别为 66/114、74/106、90/90。两写旧 / 中间 / 最终分别为 63/117/0、60/120/0、79/101/0。最终批次由写后复读验证。两个写者按 0 和 0.4T 发起，最晚计划读取为 1.5T，竞争读未覆盖第二次提交之后。

An exploratory diagnostic series used eight authorized connections, 5 warmups and 30 measured bursts per cell at 1, 100 and 1,000 rows. All 2,160 racing reads matched complete batches in server commit order. All 1,080 simultaneous reads saw old rows. Staggered old/new counts with one writer were 66/114, 74/106 and 90/90. Old/intermediate/final counts with two writers were 63/117/0, 60/120/0 and 79/101/0. Only post-write checks covered the final two-writer state. Writers were scheduled at 0 and 0.4T, with the last read planned at 1.5T.

千行错峰一写和两写的客户端 p95/p99 为 60.297/70.587 和 46.003/75.608，各 180 次读中有 84 和 91 次晚于计划超过 1 ms。三种规模分别有 1、4、6 次早期取锁与写锁重叠且遇到瞬时拒绝。千行六次各重叠 6.062 至 7.121 ms。见 `tables-six/` 下的 `server-locks.tsv`、`cells.tsv`、`cell-batches.tsv`。这些数据与一写三读分开。

At 1,000 rows, staggered client p95/p99 reached 60.297/70.587 and 46.003/75.608 for one and two writers. Launch lag exceeded 1 ms on 84 and 91 of 180 reads. Across the three sizes, 1, 4 and 6 early acquisitions overlapped a writer hold and recorded a busy observation. The six largest-size overlaps lasted 6.062 to 7.121 ms. See `tables-six/`. These results are separate from the three-reader workload.

### Channel

`ProjectionHost::describe_owned_consistent` 只在 Operator、默认可见域、无 facet、kind 为空或 Resource 且全量或实例命名空间时确认发布。Search 过滤跳过。确认后获取目录快照，状态合并前后检查目标代次，变化时在同一个五秒期限内重试。Closed、Superseded、Timeout 不能当空成功。`channels.list` 是独立接口。下列各 30 次为单连接稳定实例，确认边界 p99 最大 0.006。没有把稳定态外推到持续发布。并发变化由当前 ChannelRegistry 测试覆盖，未得到持续发布下实服重试延迟分布。

Publication confirmation applies to operator, default visibility, no facet, absent or Resource kind, and full or instance scope. Search filtering skips it. After confirmation the host maps the catalog and rechecks target generation around the status merge. Retries share a five-second deadline. Closed, Superseded and Timeout retain error semantics. `channels.list` is separate. Each stable cell below has 30 measured calls on one connection. Confirmation p99 peaked at 0.006. Registry tests exercise churn, but steady publication under live load has no retry distribution here.

| 实例 / Instances | 过滤 p95 / 99 Filtered | 全量 p95 / 99 Full | `channels.list` p95 / 99 |
|---:|---|---|---|
| 0 | 4.275 / 4.314 | 3.034 / 3.056 | 0.250 / 0.262 |
| 1 | 0.795 / 0.939 | 3.032 / 3.111 | 0.320 / 0.431 |
| 16 | 4.193 / 8.721 | 3.881 / 7.624 | 3.810 / 3.950 |
| 128 | 6.047 / 47.771 | 12.428 / 13.188 | 3.341 / 13.484 |

## Channel 反例与事后核对 / Channel counterexample and post hoc check

**`churn.md` 的单提交条件失败。** `measure-churn.rc` 为 0 仅表示成功采集。`replay-churn.log`、`strict-churn.log` 均退出 1，错误为 `ValueError: publication count`。千行 Search 固定，每轮新增再删除一个停用的 Webhook，预热 5 轮后正式 30 轮。60 个正式窗口中 51 个有一次匿名目录提交，9 个有两次，分别为 6 次新增窗口和 3 次删除窗口。提交缺少请求 ID 和变更行身份，无法确定额外提交来源。保留失败和原始验证器，排除这组正式性能结果。

**The single-commit gate failed.** Collection succeeded. Both strict replays exited 1 with `ValueError: publication count`. With 1,000 unchanged Search rows, each cycle created then deleted a disabled Webhook. After 5 warmups, 51 of 60 windows had one anonymous catalog commit and 9 had two, six during creation and three during deletion. Missing request and row identities prevent attribution. Keep the original failure and validator. Exclude this series from formal timing.

独立事后核对 `exploratory-churn.log` 和 `tables-churn/`。每个查询范围在变更期间、完成后各 60 次，行集、实例字段和 Search 摘要符合相应约束。Search 共 120 次均未进入确认。变更期间 Channel 和全量分别 7、8 次重复确认，完成后均只确认一次。变更期间 `wait_published` 累计墙钟 p95/p99 分别为 12.322/22.711 和 12.020/22.338，完成后 p99 为 0.007 和 0.002。60 项 p99 是最大值。请求 300057 的 `rev` 由加法记录器累加为 85，按同一进程的提交切点推得最后映射版本为 43，合计值与 42 + 43 相容。早一次映射的区间已被覆盖，无法独立验证。不得把 85 当单次版本或把重复确认等同重复映射。后续应给每次发布记资源域和提交标识，并逐次记录重试。

Post hoc replay checked inventories, instance fields and Search digests. There were 60 calls per scope during mutations and another 60 after completion. All 120 Search reads skipped confirmation. Channel and full queries repeated confirmation 7 and 8 times during changes. Each confirmed once after completion. Cumulative `wait_published` wall p95/p99 during changes was 12.322/22.711 and 12.020/22.338. Post-change p99 was 0.007 and 0.002. At 60 samples p99 is the maximum. Request 300057 accumulated 85 in an additive revision counter. Commit order implies 43 at the final mapping, consistent with 42 + 43. The earlier interval was overwritten. Repeated confirmation need not imply another map. Record publication domain, commit identity and individual retry intervals in future diagnostics.

## 正确性和验收 / Correctness and verification

`mixed.log` 的 35 次跨 Facade 首代同名租约内部对照均被接受。当前内部匹配未保证跨实例隔离。尚未证明外部调用者能携带该对象跨实例，也未发现本实验造成的权限变化。`life.log` 的 35 次持久化后刷新失败对照同时删除一项并使另一项缺失有效 URL，观察到两次撤回提交，其他项存续，重试恢复。涉及两个受影响条目，不能把两次提交直接定性为对同一项重复撤回。建议分别定义租约签发域和失败时撤回边界，增加相应契约测试。两类结果均未纳入收益计算。

In 35 internal controls, first-generation same-name leases were accepted across Facades. External transport of that object and product impact remain unproven. In 35 failed refresh controls one row was removed and another lost its valid URL. Two withdrawal commits followed, surviving rows remained and retry recovered. Two affected rows do not establish duplicate withdrawal of a single row. Define issuer scope and withdrawal granularity independently before changing either contract. Both controls are outside performance comparisons.

| 检查 / Check | 原版结果 / Baseline result |
|---|---|
| Core lib | 同一测试二进制 `bbdc784f9e1b4b5ba6da6bc7992961a43b26d5dea8d9300c8541026f67fe5bee`，隔离临时目录后两种配置各 22,102 通过、45 忽略，macOS 各 70。Same binary, both stack/thread settings and both regression gates passed after isolating temporary paths. |
| 定向 / Focus | `focus.log` 346 通过，12 忽略。另跑 11 个忽略项及 Memory 跨树项全部通过。Capability 扩展范围 454 通过、1 忽略。范围有重叠。All 12 ignored cases passed separately. Overlapping totals. |
| 探针 / Probes | `provider_delta_matrix`, `resource_timings`, `discovery_matrix`, `mounted_contention`, `pass3_discovery`, `pass3_provider_delta`, `controlled_discovery` 全通过。`zahir_projection_probe` 8 通过。All passed. |
| Python | 仓内相关测量测试 17 + 5 + 27 + 3，通过。封存工具 29，通过。16 组共 80 表逐字节相同。52 selected repository tests, 29 archived tests and 80 byte matches. |
| 工程 / Engineering | `cargo fmt --all -- --check`、Core lib/tests Clippy、Capability 与 RPC 接线审计通过。Clippy 有既有警告。两份仓内 trace 补丁和五份历史补丁各自对原版检查通过。Separate checks passed, with existing Clippy warnings. |
| Gateway | 千项旧夹具 140 次更新、420 次竞争读，旧发布探针，Channel 四规模，Webhook 签名与替换，飞书可信夹具 5 项和本地真实往返，授权轮换、降权、停用、重绑，网络冲突、启停与绑定均有通过记录。Live processes with local fixtures passed these checks, subject to the failures below. |

使用独立临时目录从 Cargo 重跑，`baseline8.log` 和 `baseline-default.log` 分别用时 158.79 秒和 129.77 秒。均为 22,102 通过、45 忽略，macOS 检查各 70，通过 `baseline-hash.log` 确认同一二进制。

Both Cargo reruns with isolated temporary paths passed 22,102 tests with 45 ignored and 70 regression checks each. The eight-thread and default runs took 158.79 and 129.77 seconds. Hashes match the pinned executable.

### 失败与排除 / Failures and exclusions

- 首次 Core 8 线程与默认分别失败 1、2 项，退出 101。检查脚本都因子进程嵌入结果而报 `missing or ambiguous library result`，退出 1。`gateway::execution_engine::run_loop::tests::the_turn_start_hooks_are_told_the_turns_permission_mode` 在 `src/gateway/execution_engine/run_loop/tests.rs:3515` 传播 `src/skill/mod.rs:897` 的真实目录保护断言。临时目录在用户主目录下时两次隔离复现。保留独立 HOME，仅移 TMPDIR 至私有 `/private/tmp` 子目录，隔离 10 次及完整双配置通过。第三次旧目录重复任务中止，退出码未知。`builtin_tools::bash_exec::tests::every_process_action_face_reaches_the_journal_resolver` 在 `src/builtin_tools/bash_exec.rs:2623` 报 `EOF while parsing a value`，两种临时路径分别 10 次均未复现，原因未知。历史 stderr 事件测试本次通过。
- Initial Core runs exited 101 with one and two failures. Both checkers exited 1 on nested test summaries. The hook test reproduced twice under a home descendant. Moving only temporary files outside the real home passed ten isolated repeats and both full suites. No exit code for the interrupted third old-path repeat. The journal EOF did not recur in ten repeats per path. Its cause remains unknown. The historical stderr timeout did not recur.
- `cap-ignored.log` 退出 101，五项飞书忽略测试未带可信宿主环境，`Option::unwrap()` 失败。`cap-trust-repro.log` 和 `cap-ignored-repeat.log` 在同一二进制指定 `ALEPH_FEISHU_7A_SERVER` 后通过。`net-live.log` 退出 1，`qa/gateway_network_live.py:224` 等待 `stopping` 时已见 `disabled`。原样复测两次通过，时序原因未完全确认。额外执行的 `qa/gateway_network_access.py:159` 独立入口两次退出 1，断言预期 `restart_required`，实际收到 `applied`，旧断言仍红。未放宽任何检查。
- Five Feishu cases lacked the trusted host variable. Both trusted repeats passed on the same binary. Network drain had already reached disabled at the stopping check. Two retries passed unchanged. The additional standalone legacy network script still fails twice on the live-apply receipt. No assertion was relaxed.
- 实服客户端首轮冒烟出现 keepalive 超时。改为每连接持续收取、按 ID 分发，记录非请求帧数。只证明后续通过。混合标准错误的冒烟日志解析失败后，正式采集分流。首次强制单轮因相同输入被拒，增加工况前置检查。路由仅有后置 nonce 记录，校验改用连续性。初始行版本可落后于全局目录，按实际提交和前后版本向量核验。`live-b` 驱动保留异常栈，外层退出码缺失，三个被排除进程各有独立状态。诊断和反例运行不进入正式数据。
- A client smoke run hit a keepalive timeout. Subsequent runs used per-connection receivers and request IDs. Smoke output with mixed streams failed parsing, so timing records use separate stderr. Repeated forced inputs failed validation, prompting a pre-run guard. Route-only nonce records use continuity. Initial row revisions may lag the catalog. Check real commits and version vectors. The live B wrapper has a traceback and no outer exit code. All three excluded processes have individual status. Smoke runs and mutations do not enter timing.

## 独立审阅处置 / Review dispositions

- 事务及计量初审 `a6150d35`、`f8a4ab2e`。核实目录锁覆盖逐行授权和复制，排序在外。旧截止点、客户端在途、目录版本与特殊 cursor 分开。多写按服务端提交重建。First review separated cursor, revision, client overlap and measured acquisition. Multiwriter cuts follow server order.
- 计量复审 `eb1dc82c`。1、5、6、7 分别报告计划、实际命中、轮内开环和插桩偏差。0.1T 同时平移双方，未按偏差删除样本。2、3 用五进程逐读配对和独立交集。4 核对阶段顺序、嵌套与上下界。8、9 单独报告线程 CPU 和拒绝次数。10、11 以输入撞车和七处时序变异测试强制交错。12 留给批准后的 A/B 入口，A/A 没有候选。The timing review led to independent clock and phase checks, paired sensitivity, separate contention and denial counts, and forced-cut mutants. Candidate pairing remains gated.
- 事务复审 `7b1635c3`。1、2、6、11 添加缺段、顺序、重叠、锚点和身份反例，未记录逐段时保留服务端证据限制。3、4 普通实服只验证可行切点，独立诊断按提交核对，cursor 在固定特殊项夹具保持不变。5 区分优化探针与未优化实服。7、8 复查同步写区及瞬时忙，逐条绑定请求内的提交与独立写记录。9、10 分开报告稳定确认和重试覆盖。The transaction review added identity, stage and anchor checks. Missing per-attempt data, thread-local capture across synchronous sections and publication timing limit inference.
- 设计审阅 `2081830a`、`b3498c07`。已在设计中限定源码与补丁来源、锚点、身份、逐字节输出、`Ui` 拼写、原始门槛、四项联合判定和 E 的独立审批。复审中引用的 D−W p99 约 0.988 与表不符，五进程中位数实际 0.644 和 0.614。`blocks.tsv` 的 busy=1 行 overlap 均为 0。内部竞争另用 `diagnostic-cohorts.tsv`。The design now binds source and build identity, protocol bytes, spelling, all four thresholds and separate E approval. Recalculation corrected the suggested p99 ratios and distinguished busy observations from overlaps.

- 审批前复核 `19d6e72b`。明确批次权重、可核对的取锁范围和计时起点，区分固定载荷与实服。固定编码 p50 采用五个进程中位数的中位数 433,958 ns，436,000 ns 为单进程值。5% 仅用于同计划的候选对照。Approval review clarified batch weights, interval visibility, timing, payloads and gate scope. Fixed encoding uses the median across five process medians.

## 证据及复跑 / Evidence and replay

相对仓库根目录的持久目录为 `.worktrees/zahir-staggered-reads-lab/`。原始证据在 `evidence/`，与工作树和 Cargo 构建目录分离。`*.accepted` 仅表示采集进程和干扰检查通过，另查回放退出码，尤其是 Channel 反例。组内 JSON 记录命令、环境选项、退出码与系统观测，`.log` 为原始样本，`.err` 为资源数据。其他操作用同名 `.cmd`、`.time`、`.rc`、`.log`。`tables-2/` 共 21 表。`resources.tsv` 的 97 个运行记录报告 RSS 22,921,216 至 314,621,952 字节，一分钟负载峰值 9.501，压力级别最高 1，未见采样点换出增长。包装进程 RSS 不能解读成每个服务端的独占内存。Graphify 刷新 Capability、Search、Gateway、Config，节点 / 边分别为 2638/8100、727/1771、24787/69970、2038/4177。`gitlinks-recheck.log` 逐个对照实际独立克隆的 HEAD。`deltas.log` 和 `instrument-*.patch` 可复核四个隔离副本相对冻结版本的 `src/` 差异，均可独立应用和反向恢复。

The lab path is relative to the primary checkout. It is separate from both source and build trees. Accepted pointers, per-command metadata, raw logs, resource observations and 21 tables are local. Wrapper RSS does not isolate server memory. The graph refresh covers four subsystems. Each diagnostic source diff applies separately and reverses to the frozen tree. The earlier lab stays read-only. Its two manifests passed 5,219 and 254 checks. The local replay uses its Python helpers and the original binaries.

| 冻结文件 / Frozen input | SHA-256 |
|---|---|
| `protocol.md` | `35c52c32526b8cba4827aa443c807a55687f95cc0307871cce825a39c44d11ce` |
| `supplement.md` | `e7f60edd9456a69d15012ec7574b709e278b6c1637f07ff53b5fe2e5c5852b00` |
| `host-b.md` | `62c312b770840eb4ea57f8a48083936fc80b6945e5909aceb7350dbad1df01be` |
| `host-c.md` | `00bb5f5df495ffa4ba6c530e922305320b18f5785b09cae2e76666a97bca0617` |
| `six.md` | `06def8f421fb7599593d89eec739c06977430f0f5dd88beb282521150364a3bf` |
| `churn.md` | `73877ab69e2b6ecfaef5a23a9932ec0915b7d609cb9ccbc8ff8b87a0fe531f39` |

```bash
cd .worktrees/zahir-staggered-reads-lab
shasum -a 256 -c BASELINE.sha256
bash ./verify-baseline.sh
```

`review-replay.log` 记录新进程通过 31 项本地测试及全部表格比对。首版事后校验的单元测试误拒了允许的版本和 10 + 12，改为正例并保留不可能的 9 + 12 反例。复跑需要本机保留的实验目录、原版二进制和第六轮只读工具。分别重建 21 张主表、3 张六读表和 2 张探索表，验证严格 Channel 回放仍拒绝原始反例。`BASELINE.sha256` 封存原始证据和本地工具，二进制另由 `original-hash.log` 和 `fixed-hash.log` 校验。

A fresh replay passed 31 local tests and all table comparisons. A test initially rejected a possible sum of revisions 10 + 12. It now accepts that case and rejects 9 + 12 when 10 is the earliest possible revision. Replay requires the retained local lab, pinned binaries and read-only round-six tools. It reproduces 21 primary, three six-reader and two exploratory tables and checks that strict Channel replay still rejects the counterexample. The manifest covers evidence and lab tools. Binary hashes are verified separately.

资料核对范围见 `reference-index.txt`。脚本逐文件读取、提取结构并核对摘要，另核读关键实现、表格和审阅意见。未逐行人工复阅全部历史文件。四个 Graphify 范围更新为本地结构图，未进行全仓语义重建。

The reference index records file-level ingestion, structure and digests. Key source, tables and reviews received targeted inspection. This was not a line-by-line manual reading of every historical file. Graphify rebuilt local structural graphs for four scopes. No repository-wide semantic extraction ran.

## 决策和推翻条件 / Decision and falsification

H1 仅在同步组成立。H2、H3 没有达到预注册的主导判据。H4 在稳定有效输入下成立。保留 A。下一轮优先验证 E 在优化实服上复用已有 JSON 结果的净收益。它涉及公共分发出口，需要单独设计与批准。预检复用、锁顺序和原子发布结构不在本轮生产变更内。没有跨平台或线上持续负载的结论。

H1 holds only for simultaneous starts. H2 and H3 miss the dominance criteria. H4 holds for stable valid inputs. Keep A. Next, test whether reusing the existing JSON result in E improves optimized live latency. The shared dispatch path needs separate design and approval. Preflight reuse, lock order and publication stayed unchanged. No cross-platform or sustained production claim.

若真实到达记录、优化实服取锁区间和独立移窗实验共同满足 H2，可重开发布协调。若候选在固定批次比例后仍同时通过四个指标和相邻路径门禁，再改变 A 的选择。若额外计时使慢读分组发生明显漂移，重新测量更低扰动的读路径。若出现任何混合批次、少发通知或授权回归，立即停止相应候选。

Reopen publication coordination if representative arrivals, optimized live intervals and independent window shifts jointly satisfy H2. Change the baseline decision only after all four primary gates and neighboring paths pass with stable batch composition. Reassess attribution if instrumentation shifts the slow cohort. Reject mixed batches, lost events or authorization regressions.

## 审批后的对照 / Approved comparisons

候选证据根目录为实验目录下的 `candidates/evidence/`。A、B、C 各导出 11,143 个源文件，叠加探针后各 11,145 个。每个版本的普通版与诊断版均核对生产差异、可逆叠加层、编译参数与二进制散列。A 无差异，B 仅改 Gateway 行装配（+22/−32），C 仅改同文件的枚举转换（+31/−3）。B、C 都从 A 单独生成，撤回后仅在证据目录保留。没有增加依赖、服务状态或生产代码。

The candidate evidence root is `candidates/evidence/` in the lab. Each of A, B and C had 11,143 source files and 11,145 after overlays. Each plain and diagnostic build passed source, overlay reversal, argument and hash checks. B assembled final rows (+22/−32). C replaced Debug formatting (+31/−3). Each independent diff changed only the Gateway handler. Both were withdrawn and kept as evidence. Production code, dependencies and runtime state are unchanged.

### 配对判定 / Paired decisions

主测沿用原版校准 T 与种子。每种挂载 A/A、A/B、A/C 各 5 对进程，奇偶轮交换顺序。每进程预热 5 轮，再测 100 轮、300 次读。每对取候选分位数除以对照分位数。±1% 内平。表中给出胜/平/负、中位比和 10,000 次按进程对重采样的 95% 区间。五对区间分辨率低。各半列对每进程的新旧批各赋 50% 权重，全部请求保留。主测四项均须至少胜 4 对。B、C 均未达到，按约定停止，未进行 20 对正式或 5 对复测。

Each mount used five alternating process pairs per comparison, five warmups and 100 measured rounds of three reads per process. The numerator is the candidate quantile. Ties include ±1%. Intervals resample whole pairs 10,000 times and have limited resolution with five pairs. Equal weighting keeps every observation and gives each batch half the mass within a process. Both candidates failed the four-of-five screen on at least one primary tail. Neither advanced to 20 formal pairs or five repeat pairs.

| 方案 / Arm | 挂载 / Mount | 尾 / Tail | 胜平负 W/T/L | 中位比与区间 / Ratio [95% CI] | 各半 W/T/L | 各半比 / Balanced |
|---|---|---|---|---|---|---|
| B | default | p95 | 3/0/2 | 0.9832 [0.8358, 1.0429] | 4/0/1 | 0.9382 |
| B | default | p99 | 5/0/0 | 0.8632 [0.7703, 0.9578] | 3/0/2 | 0.9394 |
| B | extra | p95 | 3/0/2 | 0.9818 [0.8143, 1.1358] | 2/1/2 | 1.0099 |
| B | extra | p99 | 3/0/2 | 0.8899 [0.8452, 1.1610] | 4/0/1 | 0.9297 |
| C | default | p95 | 3/0/2 | 0.9490 [0.8517, 1.0950] | 4/0/1 | 0.8747 |
| C | default | p99 | 4/0/1 | 0.8734 [0.6614, 1.1391] | 4/0/1 | 0.8688 |
| C | extra | p95 | 2/1/2 | 0.9965 [0.8852, 1.0641] | 2/0/3 | 1.0398 |
| C | extra | p99 | 2/0/3 | 1.0375 [0.9249, 1.4439] | 1/1/3 | 1.1294 |

本批 A/A 的噪声下限取 5% 和配对相对差绝对值中位数的较大值。默认 7.272% / 5.246%，额外 5% / 5%。与冻结下限取高再乘二，正式门槛约 14.54% / 10.49% 和 19.68% / 33.03%。初筛结论不依赖这些四舍五入值。

A/A noise uses the larger of 5% and median absolute relative deviation. The new floors were 7.272% / 5.246% and 5% / 5%. The formal bounds take twice the higher of frozen and current floors. Screening uses win counts independently of rounding.

### 合并明细 / Pooled observations

每行 1,500 次读，时间均为 ms，按 p50 / p95 / p99 排列。两次 A 来自各自的交替进程。超过计划 1 ms 计入积压。合并分位数只描述请求分布。配对结论见上表。

Each row covers 1,500 reads. Times are p50 / p95 / p99 in ms. Each A belongs to the indicated comparison. Late means launch lag over 1 ms. The pooled distribution is descriptive. Decisions use process pairs above.

| 对照 / Trial | 挂载 / Mount | 版本 / Side | 旧 / 新 Old / new | 积压 / Late | 实际发起 / Actual | 计划起点 / Planned | 写入 / Write |
|---|---|---|---|---|---|---|---|
| B | default | A | 1028 / 472 | 1242 | 2.273 / 3.535 / 4.854 | 8.642 / 12.627 / 13.916 | 125.510 / 140.765 / 156.691 |
| B | default | B | 1089 / 411 | 1238 | 2.304 / 3.306 / 4.329 | 8.207 / 12.670 / 13.431 | 126.667 / 141.952 / 152.404 |
| B | extra | A | 1055 / 445 | 1216 | 2.333 / 3.377 / 4.601 | 8.212 / 12.719 / 13.435 | 126.929 / 141.632 / 150.456 |
| B | extra | B | 1052 / 448 | 1249 | 2.353 / 3.283 / 4.494 | 8.787 / 12.689 / 13.655 | 126.447 / 139.487 / 152.539 |
| C | default | A | 1116 / 384 | 1233 | 2.263 / 3.198 / 4.707 | 9.395 / 12.626 / 14.142 | 128.015 / 146.846 / 155.219 |
| C | default | C | 1099 / 401 | 1238 | 2.229 / 2.999 / 4.019 | 9.166 / 12.548 / 13.310 | 128.093 / 145.011 / 154.762 |
| C | extra | A | 1095 / 405 | 1237 | 2.290 / 3.120 / 4.213 | 9.603 / 12.689 / 13.859 | 128.086 / 144.296 / 154.900 |
| C | extra | C | 1076 / 424 | 1228 | 2.270 / 3.049 / 4.562 | 8.504 / 12.619 / 13.870 | 127.414 / 139.793 / 150.524 |

B 的默认 p99 自然构成胜 5 对，固定构成后胜 3 对。默认读 CPU p95 的配对比中位数为 1.0528。额外同步 p99 在单独对照进程由 4.779 到 5.917。C 的额外错峰 p99 中位比为 1.0375，固定构成后为 1.1294。单进程对照只用于检查，不推断稳定退化。独立诊断下，默认响应准备至装配结束的中位数 A/B/C 分别 1.334/1.292/1.295，编码 0.484/0.532/0.485。B 把部分工作移入逐行构造，使用共同外边界。C 仍要构造持有字符串。不能用局部差额推算整条请求收益。

B won all five default p99 pairs under the natural mix and three under equal weighting. Its median default p95 CPU ratio was 1.0528. One extra-mount sync control went from 4.779 to 5.917 at p99. C had an extra-mount p99 ratio of 1.0375 naturally and 1.1294 balanced. Single control processes cannot establish stable regressions. In separate diagnostic processes, default preparation through assembly medians were 1.334/1.292/1.295 for A/B/C and encoding medians were 0.484/0.532/0.485. The common assembly boundary captures work moved into B's loop. C still owns each string. Local differences do not establish end-to-end savings.

### 正确性、复跑和审阅 / Correctness, replay and review

B、C 的 8 个序列化夹具各 1,711 字节，与独立 A 完全一致。空集、special、status、owned、混合行和错误信封含合成数据。错误信封只核对协议字节与未变的错误分支，未强制候选实服出现每种发布错误。实际挂载测试另对比 4 种查询 × 2 种角色 × 2 种可见范围。B 通过 24 项，C 通过 25 项及 17 项策略测试。两组各 6 个默认忽略的计量入口在最终 A 单跑。枚举覆盖 12 种 kind 和 5 种 lifetime。`Ui` 改成 `UI` 后断言失败。行序、缺 schema 和改 cursor 均能被字节比较区分。

Eight serialization fixtures produced 1,711 bytes per arm, identical to A. The error envelope checks serialization and the unchanged branch. Candidate live servers were not forced through every publication failure. Mounted tests compare four queries across two roles and two visibility settings. B passed 24 tests. C passed 25 plus 17 policy tests. Six ignored measurements run separately on A. All 12 kinds and five lifetimes matched Debug. Changing Ui to UI failed. Reordering, deleting schema or changing cursor altered the bytes.

D 的 `consumer-mutation.patch` 只在测试中把发现行的 `metadata.surface` 从 None 改成 Some。固定 A 的 `projected_config_conflict_keeps_the_previous_routes_and_catalogue` 通过。变异触发 `src/search/handle.rs:1264` 的等值断言，退出 101，左右仅该字段不同。恢复后再次通过。按消费者门禁停止，未创建 D 生产差异。E 仅有原版诊断，未获独立实施批准。

D changed only a non-wire surface field in the test return value. The pinned consumer passed. The mutant failed the existing descriptor equality assertion at the stated location with exit 101. The restored test passed. This stops D before a production diff. E has baseline diagnostics only and awaits separate approval.

B 首次定向测试退出 101，旧测试依赖父模块导入的类型，新增差分测试还移动了循环使用的 role。仅在测试层显式导入、适配行并克隆 role。初次 C 和 D 原版命令共用 Cargo 目录，均退出 0 但缺编译来源，C 还缺专属拼写测试。两份记录作废。以独立 C 目标目录和固定 A 复核，新增检查能拒绝原始 C 日志。构建时发生换出，后续仅串行调度本任务编译。正式计时前重新验证六个产物。无测量进程与构建并行。

The first B test build exited 101 on inherited imports and a moved role. Test adapters preserve the protocol oracle. The first C and original D commands shared a target and exited successfully without rebuilding. C lacked its spelling witness. Discard both. A dedicated C target and pinned A replaced them. The new gate rejects the cached C log. Swap during compilation led to serialized local builds. All six artifacts were rechecked before timing.

审阅 `2229aa27` 的五项处置。保留自然样本并同时比较等权结果，拒绝按版本删样。新增阶段合取、对照与排除记录，缺少相邻范围证据不能判合格。D 因消费者反例停止。RSS 为进程峰值，配对取峰值比的中位数，池化分位数仅描述分布。保留原有较宽的编译器和链接器监测，本轮无命中。78 个独立进程覆盖 20,880 条正式读，含 16,301 条积压，5,464 条新批，零漏发、失败或超时，RSS 峰值 66,535,424 至 90,112,000 字节。详见 `extras/{process-health,windows,cohorts}.tsv` 及 `replay-1/` 各表。所有四组首轮有效。合成到达偏差明显，不能解释为线上分布。

Review 2229aa27 led to paired natural and equal-weight reporting without sample selection, combined stage checks, controls and an exclusion ledger. Missing adjacent evidence cannot qualify an arm. The D witness stops that arm. RSS ratios compare process peaks. Pooled quantiles are descriptive. The original broader build monitor saw no compiler or linker. Across 78 processes, 20,880 measured reads included 16,301 late starts and 5,464 new batches. No missed, failed or timed-out reads. Process peaks ranged from 66,535,424 to 90,112,000 bytes. All four blocks passed on the first attempt. The synthetic schedule has substantial launch lag.

实验目录内复跑下列命令，保留每次独立输出。初次测量命令、运行顺序与退出状态在 `run.json` 和同名进程 JSON 中。二进制和生成参数分别由 `hash-*.log` 和 `*-rustc.json` 标识。测试适配层不进入普通或诊断测量。历史源、已归档可执行文件和本机依赖保留在原路径。重采时需另建输出目录，保持归档只读。

Run from the lab on this host. Each replay gets a new directory. Run manifests and per-process JSON preserve order, command and exit. Binary digests and compiler records are separate. Test adapters never enter timed binaries. Keep the archives read-only and collect any new data in fresh directories.

```bash
source ./candidates/env.sh
cd "$P"
export PYTHONPATH="$Z:$L"
run=$(mktemp -d "$P/recheck.XXXXXXXX")
python3 -B "$Z/test_gate.py" "$E"
python3 -B identity.py built A B C
python3 -B "$Z/decision.py" "$E" "$L/evidence/tables-2/pairs.tsv" "$run/replay"
diff -ru "$E/replay-1" "$run/replay"
python3 -B additional.py "$run/extras"
diff -ru "$E/extras" "$run/extras"
python3 -B check_report.py "$run/replay" check
```

## 最终复核 / Final verification

保留 A 后，使用独立临时目录复跑 Core lib。8 线程、128 MiB 栈用时 159.50 秒，默认线程和栈用时 127.47 秒，均为 22,102 通过、0 失败、45 忽略。macOS 两次各 70 项通过。`final-hashes.log`、`hash-after-final8.log` 和原版 SHA-256 完全一致。定向范围仍为 346 通过、12 忽略，12 项单跑均通过。Capability 扩展范围 454 通过、1 忽略。六个忽略的计量入口、单独受控交错及投影示例 8 项均通过。原版与最终版都没有复现历史安装事件超时。

The retained A passed both Core lib configurations with 22,102 passes, no failures and 45 ignored in 159.50 and 127.47 seconds. Both macOS checks passed 70. Both executables match the pinned baseline. Focused runs passed 346, plus all 12 ignored cases separately. The overlapping capability suite passed 454 with one ignored. All six measurement probes, controlled discovery and eight projection example tests passed. The prior install event timeout did not recur.

复核入口为实验目录的 `candidates/verify.sh`，使用同机已封存的依赖、二进制和数据。先运行 `python3 -B seal7.py check` 和 `python3 -B candidates/seal.py check` 校验两份清单，再运行 `bash candidates/verify.sh`。回放生成新目录，逐字节比较基线 26 张表及候选表，另核对报告关键行。原始 Channel 计数断言必须按预期失败，事后表另行验证。分支上的 `scripts/zahir_staggered/` 保存原版探针生成、逐读校验与配对统计。真实进程驱动、诊断补测及编译导出在同机实验目录，单独拉取分支无法恢复全部本地实测资料。

From the lab directory verify both manifests with the two Python commands above, then run the shell verifier. Fresh output must match 26 baseline tables and the candidate results. Check key report rows too. The original Channel count assertion must fail as recorded. Its exploratory tables have a separate replay. The branch includes probe generation, read validation and pair analysis. Reproducing the complete experiments also requires the local lab, its process drivers, diagnostic scripts, compiler exports and archived inputs.

最终 Gateway 千后端更新、发布、Channel 四种规模、Webhook 替换、飞书本地往返、授权、网络启停与绑定均退出 0。额外旧入口 `qa/gateway_network_access.py:159` 仍退出 1，预期 `restart_required`，实际 `applied`，和原版两次相同。未改该断言。Clippy 退出 0，lib test 保留 113 条警告。fmt、两项接线审计、七份独立补丁检查、52 项既有 Python 测试、29 项历史自测及 80 张历史表比对均通过。

All eight final live suites passed. The extra legacy script exited 1 on the same restart expectation as both baseline runs. Clippy exited 0 with 113 test-target warnings. Formatting, both wiring audits, seven patch checks, 52 existing Python tests, 29 archived tests and 80 historical table comparisons passed.

### 逐次记录 Channel 重试 / Channel retry history

在已封存的诊断服务器副本上独立叠加 `candidates/evidence/cycle.patch`。仅记录计数、时刻、目录版本和合成实例存在性。保留原先的单提交假设失败。新增反例先复现首次映射版本丢失，补记每次映射关联的确认序号后通过。`cycle-freeze.sha256` 固定采集与原始回放。首版回放退出 1，`unmatched event`。最后一次回复后另有三次提交。修订版 `cycle2.py` 对三次都验证写区、版本连续和实例持续不存在，单列 93→96。原始日志未改。回放前在 `candidates` 目录加载 `env.sh` 后执行 `cd "$P" && PYTHONPATH="$L" python3 -B cycle2.py replay`。

An independent diagnostic copy added numbered map attempts and presence of the synthetic instance. The old single-commit assumption remains falsified. A test reproduced lost first-map history before the change. The initial replay failed on three further commits after the last response. A separate post hoc checker validates their intervals, contiguous revisions 93 through 96 and absence of the instance. It reuses the unmodified capture. See the command above.

服务进程 36822 的 70 次操作含 10 次预热，期间 82 次提交。正式 30 次新增中 20 次只见一次提交，10 次先出现实例再见一次仍存在的提交。30 次删除中 28 次只有一次提交，2 次先保持存在再消失。每次操作恰有一次存在性切换。其他提交的来源未知。变更期间 Channel 与全量各 60 读，分别 13、14 次二次确认。全量请求 300133 两次映射版本为 88、90，实例由无到有，返回后者。其余二次确认都只映射一次。写后两组各 60 次均只确认一次。Search 共 120 次均一次映射、无确认。补测只解释机制，不并入主测。

PID 36822 recorded 82 commits across 70 operations including ten warmups. In measured windows 10 of 30 creations and two of 30 deletions had an additional commit with the instance present on both sides. Every operation changed presence once. The extra commits cannot be assigned to a writer. During changes 13 of 60 Channel and 14 of 60 full reads confirmed twice. Only full request 300133 mapped twice, at revisions 88 and 90. It returned the latter with the instance present. All 120 post-write Channel and full reads confirmed once. Each of 120 Search reads mapped once without confirmation. This supplement contributes no primary timing samples.

### 独立终审与修正 / Independent final review and fixes

终审 `c7cd4a54` 覆盖原版至 `d472371d31` 的六个提交。未发现会推翻保留 A 的问题。以下问题均先用变异复现，再修正。审阅者未重跑构建、计时或评价 E 的收益。修正后由主会话运行全部回放与反例，无第二轮独立审阅。

The reviewer examined the six commits through d472371d31 without rebuilding, timing or estimating E. No finding changed the retention decision. The author reproduced and corrected the following issues, then reran the suites and replays. There was no second independent review.

- 交换五对默认 B 的资源日志，旧版校验通过。历史 78 个进程的资源日志没有独立 PID。`retrospective.py` 补作事后散列关联，无法排除封存前错配。历史 RSS 仅作描述，不能用于正式保留判定。新采集用 `series-next.py`、`launch.sh` 和 `streams.bind`，执行目标程序前单独记录 PID，每次退出立即绑定三种输出。两个真实子进程验证通过，交换反例被拒。使用全新采集目录，原始 `series.py` 留作历史记录。
- The old replay accepted swapped resource logs. The 78 historical jobs have retrospective hashes only. Pre-seal misassociation cannot be ruled out. Their RSS is descriptive and cannot qualify an arm. Fresh collection records the exec PID separately and binds the three streams on exit. Two real launches passed. The swap now fails. Use fresh output paths.
- 重复 `mapped` 键、将请求 300133 首次确认序号改成 0、把返回长度改为 1 均曾被接受。现拒绝重复键，`cycle3.py` 强制需要确认的映射序号从正数开始。逐读比对同批长度，并在整个进程内扣除版本十进制位数后核对一致性。完整信封只对八份确定性夹具逐字节比对，历史逐读日志没有完整信封摘要。直接运行 `verify.sh` 使用新版回放。
- Duplicate mapped keys, zero initial confirmation on request 300133 and a one-byte response now fail. The replay compares per-batch lengths and checks the revision-normalized length within the process. Only the eight fixed fixtures have full envelope byte comparisons. No historical per-read envelope digest exists. The verifier uses cycle3.
- 另发现普通构建曾接受提前发起的写者和负 CPU 时间。归档含预热共 7,350 轮、7,140 次写入，无此异常。`red-review-mutants.log`、`green-mutants.log`、`red-writer-review.log`、`audit-spans.log` 和 `after-review.log` 记录反例、实际范围与回放。仓内本轮 32 项、实验目录基线 31 项、逐次确认 3 项通过，候选 16 行报告数据和两个取舍均匹配。
- Plain runs now reject early writers and negative CPU time. No such records occurred across 7,350 rounds including warmup and 7,140 writes. All 32 branch tests, 31 lab baseline tests and three retry checks passed. Sixteen candidate rows and both decisions matched.

### 终审后同一二进制复跑 / Pinned reruns after review

`closing8` 通过。`closing-default` 通过 22,102 项，但标准错误 `kill: 55532` 插在 `browser::engine::registry::tests::shutdown_all_stops_every_handle_and_removes_their_sidecars` 行首，检查脚本退出 1，报 `library test records disagree with summary`。该测试隔离通过。`separate.sh` 分流后首轮 `reclose-default` 退出 101，检查脚本退出 1。上述 bash_exec 日志 EOF 再现，另有 `memory::extensions::insert_helper::lifecycle::raw_capture_registered_session_complete_respects_off_on_off` 在 `src/memory/extensions/capture_lifecycle_tests.rs:288` 报 `snapshot store open: Aleph error: snapshot store init: disk I/O error`。后者发生在注册表构造时，`src/executor/builtin_registry/builder/constructor/mod.rs:525–531` 从数据目录打开 `loop_graph_snapshots.db`。该错误此前基线未见，根因未定。两项各隔离 10 次通过。`retry-default` 未改测试和参数，22,102 通过、45 忽略，检查 70 项通过。上述运行均使用原版相同散列。未用这些结果作性能推断。

The pinned eight-thread suite passed. The first default run passed but interleaved stderr corrupted one output line and the checker exited 1. The affected browser case passed alone. With separate streams the next run exited 101 with the earlier journal EOF and a new snapshot initialization I/O error in registry setup. Both passed ten isolated runs each. The unchanged default retry passed 22,102 with 45 ignored and all 70 checks. These failures remain unexplained. All runs used the baseline executable.

## 交付规模 / Delivered scope

以起点到交付提交的 `git diff --no-renames --numstat` 为准。`candidates/counts.py` 按文件分类，两个探针补丁和 `test_gate.py` 计入测量工具。仅统计分支，不计实验室副本、被否决的生产差异与原始数据。`candidates/evidence/delivery.log` 保存逐文件复算。新增和净增相同。

The counts cover the branch diff from the frozen start. Instrumentation includes both overlays and the executable evidence gate. Local exports, rejected diffs and raw captures are outside the branch. The delivery log lists the files. Additions equal net growth.

| 类别 / Category | 文件 / Files | 新增 / Added | 删除 / Removed | 净增 / Net |
|---|---:|---:|---:|---:|
| 生产 / Production | 0 | 0 | 0 | 0 |
| 测试 / Tests | 8 | 591 | 0 | 591 |
| 测量 / Measurement | 9 | 2544 | 0 | 2544 |
| 文档 / Documents | 5 | 569 | 0 | 569 |
