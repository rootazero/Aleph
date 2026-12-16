# 会话清单第三轮实测 / Session checklist round three

## 决策 / Decision

当前没有证据支持保留生产优化。保留固定编号，继续同步转存和写入两张全文索引。千项的主要可见增量在索引写入。给定相同的块、标题、分词器、事务和即时检索要求，没有找到可以直接删除的对应工作。通用索引重构不在授权范围。下表的两侧均运行 B，不表示提速。没有生产候选、B/C 倍数或恢复至历史 A 的证据。

No production optimization has qualified. Keep numbering, synchronous spill and both full-text indexes. Index writes dominate the observed incremental work. With the same chunks, titles, tokenizers, transaction and immediate retrieval, the investigation found no demonstrated redundant equivalent of those writes. A general index redesign is outside scope. Both arms below ran B. There is no production trial, speedup ratio or evidence of recovery to historical A.

- [设计 / Design](../specs/2026-12-14-session-plan-spill-performance-design.md)
- [计划和命令 / Plan and commands](../plans/2026-12-14-session-plan-spill-performance.md)

硬件为 Apple M3 Max、36 GiB、macOS 27.2.1 arm64。Rust/Cargo 1.99.1，Python 3.14.2，websockets 16.0。服务链接 SQLite 3.53.2，Python 使用 3.50.4，系统命令行使用 3.54.0。普通服务和计数服务 1,296 个可达编译单元配置一致，二进制均包含同一 SQLite 源码标识。原始数据位于候选树的 `.superpowers/round3/run.ZUf6XYVt/`，不提交。普通服务 SHA-256 为 `f65b0a4cf2b70a488c13b433ba91aa62aa9fc4700f586b0f6cfaa2fa51f20dfa`。

Apple M3 Max, 36 GiB, macOS 27.2.1 arm64. Rust and Cargo 1.99.1, Python 3.14.2, websockets 16.0. The servers link SQLite 3.53.2, Python uses 3.50.4 and the command-line tool 3.54.0. Plain and counting servers share the SQLite source ID and configuration of 1,296 reachable compilation units. The path above holds private raw evidence outside Git and the digest identifies the plain server.

## 证据与版本 / Evidence and versions

基线 B 固定为启动时的本地 main `6b6dfe0374db4d478fdb7dace06a5ae22e41a3b5`。与上次同步点完全一致。相对第二轮交付 `c02a98b31f`，有 305 个文件变化，+29,525/−1,596，涉及锁文件、会话元数据、投影和分发。历史处理器、全文索引、清单 QA 和出队授权文件没有直接差异。核对了 `src/capability/projection_host.rs:1236` 中的清单注册和 `src/gateway/server/connection/event_admission.rs:254` 的计划与已读回执权限。发现可见性不能代替会话访问权。历史组装仍读取已提交版本，见 `src/gateway/handlers/chat.rs:1140,1306`。

B is the exact local main at startup, identical to the previous sync point. Relative to round two, 305 files changed (+29,525/−1,596), including dependency resolution, session metadata, projections and delivery. No direct changes to the history handler, full-text index, checklist QA or dequeue admission file. The source locations above retain registration, separate session authorization for plans and read receipts, and reads of committed state.

历史清单校验 7,010/7,010，整合清单 72/72。隔离副本复算 53 批共 20,000 个阶段，错误 0。旧 B/B 主项与辅助项分别 4,800、4,000，旧 B/C1 分别 7,200、4,000。单次扫描已撤回，旧数据不参与本轮统计。全仓 Graphify 0.9.121 更新 10 分 23 秒后终止，状态 143。范围图有 2,522 个节点、7,038 条边，覆盖 41/42 个文件，另读 `qa/session_plan/probe.patch`。图只用于定位。

Historical checks passed for 7,010 delivery and 72 integration entries. Isolated copies reproduced 53 batches with zero errors in 20,000 phase observations. Prior controls contributed 4,800 primary and 4,000 guard observations, prior trials 7,200 and 4,000. The single scan was reverted. No old samples enter this run. The full Graphify 0.9.121 update stopped after 10m23s, status 143. The focused graph covered 41/42 files with 2,522 nodes and 7,038 edges. The patch was inspected separately. Source review established behavior.

### 外部实现 / External implementations

| 项目与入口 / Project and source | 身份与写入 / Identity and persistence | 分发与恢复 / Delivery and recovery | 渲染与输入 / Display and input |
|---|---|---|---|
| rpiv-mono `7c669d0837` · `packages/rpiv-todo/todo.ts:91` | 会话 nextId，变更追加一次 / Session nextId, one append on change | 重放分支记录 / Replay branch entries | 浮层 / Overlay |
| pi-tasks `c820715be1` · `src/task-store.ts:161` | 存储计数器，加锁重读并替换文件 / Stored counter, locked read and replace | 重新读 JSON / Reload JSON | 排序截取 / Sort and slice |
| pi-cc-extensions `9c06da2226` · `extensions/renderer/tool/ccstyle-tool.ts:599` | 使用传入身份，渲染器无写 / Supplied identity, renderer performs no writes | 解析工具输出 / Parse tool output | 限行 / Cap visible rows |
| cordis `62a4329abd` · `packages/core/src/events.ts:191` | 事件名，无清单写 / Event names, no checklist write | 多种派发方式，无清单恢复 / Dispatch modes without recovery | 未涉及 / Outside this layer |
| pi durable `8d91521bf5` · `packages/durable/src/storage/store/commit.ts:158` | commit_seq，存储事务 / Transactional commit sequence | 持久任务表 / Durable records | 未涉及 / Outside this layer |
| deepseek-harness `da0d984253` · `packages/todo/tool-todo/src/index.ts:166,238` | 拒绝重复，全量追加一次 / Reject duplicates, one list append | 宿主事件，取最新投影 / Host events, latest projection | 全量映射 / Map full list |

这些入口均未证实与 Aleph 等价的回执转存、双分词全文索引、带来源及跨 epoch 的授权检索。输入回显耗时未知，未做跨产品计时。限制显示行数可以减少界面工作，无法同时免去清单原文检索所需的工作。

None of these paths demonstrated equivalent receipt spill, dual-tokenizer indexing and source-aware permissioned retrieval across epochs. Input echo latency is unknown. No cross-product timings were collected. Capping displayed rows does not eliminate work needed to search the original receipt.

## 从原始样本到判定 / From observations to decisions

每批四组新服务，每组五对。每侧先预热一次，再按每对 30 次执行。同一进程处理 150 次正式动作，不能把同组的会话当作独立进程。每对 p95 取排序第 29 项，p99 取最大值。另列全部 600 次的分位数。按启动和执行顺序交叉分成四层，每层五对，随机种子 20261213，整对有放回抽样 10,000 次，报告排序第 250 和 9,750 项。保留启动顺序、执行顺序和留一组中位数。

Each batch has four fresh process pairs with five comparisons per group. Each side warms up once, then performs 30 trials per comparison. The 150 observations on one service share a process. Within a comparison p95 is rank 29 and p99 is the maximum. The pooled distribution has 600 trials per side. Cross launch order and execution order into four strata of five pairs each. Resample entire pairs with replacement 10,000 times with seed 20261213. Use ranks 250 and 9,750. Record launch, execution and leave-one-group-out medians.

无探针进程按 macOS SDK `rusage_info_v4` 读取 CPU、当前常驻内存、峰值物理占用和磁盘读写。每组进程结束另取 `wait4` 最大常驻内存。磁盘按字节绝对差，零不能当成无磁盘操作的证据。Rust 计数版只统计独立服务进程等工作量窗口的分配请求数和请求字节数。它包括该进程的并发工作，未计入原生 SQLite 内部绕过 Rust 分配器的内存。

Plain servers expose CPU, current resident size, peak footprint and disk transfers via macOS rusage_info_v4. Each exiting process supplies a separate peak RSS via wait4. Disk comparisons use absolute byte differences. Zero does not prove no disk access. Counted servers report Rust allocation requests and requested bytes over equal work windows. They include concurrent process work and exclude native SQLite allocations bypassing the Rust allocator.

测量自检中发现排名元组写入 JSON 后变为列表，旧比较拒绝了真实变化后中段检索的首批 80 条记录。保留失败批并统一表示。修复后，普通版三个场景 320 条、计数版 80 条均通过。独立脚本从原始记录复算 46 个区间。另用一个服务连续验证 151 次真实变化后的中段检索，均首查命中正确来源，包含预热一次。以上仅验证驱动。活动历史每侧至少五份独立日志，原生与 Web 按输入、帧区间、阶段和样本数配对，延后重开单列。

The first 80-row changed-middle search smoke failed a comparison when JSON turned rank tuples into lists. We retained it, normalized the representation and verified 320 plain observations and 80 counted ones. A separate calculation reconstructed 46 intervals. Another 151 consecutive changed-middle searches on one server, including one warmup, all returned the current source on the first attempt. These runs validate the driver only. Activity requires five independent logs per side. Panel checks match inputs, frame bounds, phases and sample counts. Delayed relaunches stay separate.

## 同版增量 / Within-build effects

以 B 上探针捕获的真实千项首写为输入。仅删指定字段，复原后逐字节核对。每种库状态各 20 组，四种顺序各五组，进程独立。九种状态 × 20 组 × 四格 × 两种日志模式，另有 12 个对照 × 两条路径 × 20 对。共 2,400/2,400 成功，独立复核 360 组、54 个区间。120 个冒烟请求、旧构建的 1,840 个请求和失败预实验单列。

Replay starts with an actual thousand-item receipt captured on B. Removing only the designated fields is reversible byte for byte. Each state has 20 independent quartets per logging mode, five per order. Nine states × 20 × 4 × 2 plus 12 controls × 2 paths × 20 pairs gave 2,400 successful requests. A separate calculation verified 360 quartets and 54 intervals. The 120 smoke requests, earlier 1,840-request build and failed pilots stay separate.

| 输入 / Input | JSON B | 正文 B / Body B | 行 / Lines | 块 / Chunks | Porter | Trigram |
|---|---:|---:|---:|---:|---:|---:|
| D00 | 61004 | 89767 | 3008 | 151 | 15688 | 93284 |
| D10 | 73897 | 120550 | 4008 | 201 | 21038 | 125401 |
| D01 | 61087 | 89851 | 3010 | 151 | 15700 | 93364 |
| D11 | 73980 | 120634 | 4010 | 201 | 21050 | 125482 |

四格均超过 4,000 token 门限并同步转存。分词计数来自相同列，另进程用词表核对。区间为组内差值的中位数及按顺序分层重采样的双侧 95% 区间，单位 ms。未校正多重比较。相同的确定性计数只报告精确差值。

All four inputs crossed the 4,000-token threshold and spilled synchronously. Token counts use the same columns, checked against vocabulary tables in separate processes. Values below are medians of within-quartet differences with order-stratified two-sided 95% bootstrap intervals in ms. Comparisons are exploratory without multiplicity correction. Constant counts are exact observed differences.

| 已建空库、未预开连接 / Existing empty DB, cold handle | 中位数 / Median | 95% |
|---|---:|---:|
| 编号 / Number D10−D00 | 2.195 | [2.010, 2.392] |
| 编号 / Number D11−D01 | 2.208 | [2.131, 2.464] |
| 版本 / Stamp D01−D00 | 0.088 | [−0.091, 0.199] |
| 版本 / Stamp D11−D10 | 0.122 | [−0.027, 0.219] |
| 联合 / Joint D11−D00 | 2.400 | [2.205, 2.555] |
| 交互 / Interaction D11−D10−D01+D00 | 0.127 | [−0.099, 0.409] |

窗口从回执转 Value 到预算处理返回，包含同步转存和索引，排除历史合成与词表校验。上表关闭阶段日志，仍有计数器。D11−D01 的九个状态中位数为 2.079–2.484 ms。每次窗口增加 6,099 次 Rust 分配或重分配请求、89,041 B，均为进程窗口差值。空库版本效应区间跨零，不能证明等效。新库初始化时 D01−D00 为 0.224 [0.028, 0.316]。

The window runs from conversion of the receipt to Value through budget processing including synchronous spill and indexing. It excludes history replay and vocabulary validation. Stage logs are off, counters remain. Across nine states D11−D01 medians range from 2.079 to 2.484 ms. Process counters in that window increase by 6,099 Rust allocation or reallocation requests and 89,041 requested bytes. Empty-DB stamp intervals include zero, which cannot establish equivalence. With database initialization D01−D00 was 0.224 [0.028, 0.316].

开启阶段日志时，空库 D00 和 D11 窗口分别增加 1.495 和 1.951 ms。带日志的 D11−D01 外层为 2.719 ms，索引 1.863，包含 porter 0.263、trigram 0.824、提交 0.389。文件写入 0.031，回执转值 0.037，逐行渲染 0.095。独立回放历史编码 0.016，事件编码 0.020，解码 0.049。以上包含嵌套，不能相加或扣除探针 CPU。无法由此分解历史跨版本约 6.044 ms 的差距。

Logging added 1.495 and 1.951 ms to the D00 and D11 empty-DB windows. With logs, D11−D01 took 2.719 ms in the outer span. Indexing added 1.863 including porter 0.263, trigram 0.824 and commit 0.389. File persistence added 0.031, receipt conversion 0.037 and rendering 0.095. Separate replay added 0.016 for history encoding, 0.020 for event encoding and 0.049 for wire decoding. Nested values cannot be summed or corrected by subtracting process CPU. The historical cross-version gap of approximately 6.044 ms remains only partly explained.

| 状态 / State | D11 ms | 编号 / Number ms | 联合 / Joint ms | 索引¹ / Index¹ ms | WAL Δ B | CPU² Δ ms | RSS² Δ KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| empty | 13.416 | 2.208 [2.131, 2.464] | 2.400 [2.205, 2.555] | 1.863 [1.730, 1.989] | 148320 | 3.292 | 328.0 |
| empty_hot | 12.647 | 2.198 [2.082, 2.279] | 2.381 [2.202, 2.450] | 1.700 [1.574, 1.792] | 148320 | 3.098 | 384.0 |
| existing | 13.688 | 2.394 [2.229, 2.726] | 2.500 [2.225, 2.688] | 1.838 [1.732, 1.996] | 144200 | 3.542 | 632.0 |
| existing_hot | 12.969 | 2.356 [2.240, 2.520] | 2.347 [2.182, 2.487] | 1.810 [1.600, 1.942] | 144200 | 2.658 | 576.0 |
| initialize | 13.687 | 2.079 [1.859, 2.163] | 2.141 [1.860, 2.393] | 1.606 [1.463, 1.646] | 148320 | 3.042 | 256.0 |
| long_hot | 15.038 | 2.296 [1.935, 2.427] | 2.171 [1.985, 2.381] | 1.692 [1.486, 1.910] | 156560 | 2.748 | 272.0 |
| other_session | 13.692 | 2.338 [2.204, 2.517] | 2.572 [2.453, 2.698] | 1.803 [1.612, 2.030] | 144200 | 3.459 | 584.0 |
| retry | 18.011 | 2.484 [2.221, 2.709] | 2.520 [2.228, 2.776] | 1.996 [1.736, 2.154] | 148320 | 3.051 | 344.0 |
| retry_hot | 17.331 | 2.393 [2.198, 2.637] | 2.316 [2.105, 2.724] | 1.846 [1.721, 2.084] | 148320 | 3.279 | 408.0 |

¹ 启用日志。² 独立进程全生命周期，含分词回放和验证。WAL 是存储关闭前日志长度差，不等于物理写入。其余差值除联合项外均为 D11−D01。 / ¹ Logged. ² Whole process including tokenizer replay and checks. WAL length before closing the store differs from physical writes. All deltas except joint are D11−D01.

| 配对对照 / Contrast | 自动 / Auto ms | 强制 / Forced ms | 强制索引 / Forced index ms |
| --- | ---: | ---: | ---: |
| above | 1.682 [1.648, 1.728] | 0.197 [0.165, 0.228] | 0.005 [-0.028, 0.040] |
| below | 0.001 [-0.004, 0.004] | 0.037 [0.009, 0.053] | 0.010 [-0.012, 0.045] |
| body | 1.085 [1.034, 1.148] | 1.007 [0.953, 1.068] | 0.671 [0.641, 0.752] |
| chunk19 | -0.028 [-0.077, 0.017] | -0.034 [-0.136, 0.018] | -0.046 [-0.098, 0.034] |
| chunk20 | -0.001 [-0.091, 0.086] | -0.005 [-0.051, 0.077] | 0.006 [-0.016, 0.036] |
| digits9 | 0.081 [0.018, 0.152] | 0.062 [-0.021, 0.093] | 0.055 [-0.012, 0.109] |
| digits99 | 0.104 [-0.049, 0.140] | 0.006 [-0.026, 0.062] | 0.006 [-0.041, 0.070] |
| digits999 | -0.012 [-0.182, 0.059] | 0.024 [-0.077, 0.049] | 0.037 [-0.070, 0.078] |
| json_fields | 0.433 [0.352, 0.498] | 0.449 [0.351, 0.487] | 0.422 [0.401, 0.475] |
| lines | 0.147 [0.096, 0.239] | 0.218 [0.134, 0.299] | 0.190 [0.133, 0.268] |
| path | 0.015 [-0.082, 0.085] | -0.040 [-0.189, 0.074] | -0.002 [-0.083, 0.048] |
| render_fields | 0.447 [0.392, 0.531] | 0.388 [0.321, 0.441] | 0.425 [0.359, 0.465] |

配对对照启用日志。自动路径跨越预算门限时会改变转存行为，强制路径只用于诊断。字段填充会影响词项，行数也会影响块数和标题，不能把其差异只归因于单个变量。 / These contrasts include logs. Crossing the automatic threshold changes spill behavior. Forcing persistence is diagnostic only. Field padding also affects terms, and line count affects chunk count and titles, so differences cannot be assigned to one variable alone.

### 各阶段明细 / Stage detail

在已建空库中，对同一份含版本的回执增加编号，20 组配对。启用日志，计时含子区间。独占时间只扣除直属子区间的并集。两列分配是阶段内进程计数差，包含日志，不能等同请求净内存。历史、事件、解码和单独分词在预算窗口之外。独立分词回放与写入 SQL 的耗时不能累加。

Twenty empty-database pairs add numbering to a stamped receipt with logging enabled. Inclusive durations contain their children. Exclusive durations remove the union of direct child intervals. Allocation deltas are process counters with logging, distinct from retained memory. History, event, decode and tokenizer replays are outside the budget window. Standalone tokenization overlaps conceptually with SQL work.

| 阶段 / Stage | 调用 / Calls D01→D11 | D11 µs | 独占 / Exclusive µs | Δ µs [95%] | Δ 次 / Allocs | Δ B |
|---|---:|---:|---:|---:|---:|---:|
| `through` | 1→1 | 15454.2 | 47.5 | 2718.7 [2591.4, 2909.1] | 6699 | 114541 |
| `receipt_value` | 1→1 | 193.1 | 193.1 | 36.7 [26.5, 42.6] | 1000 | 6000 |
| `budget` | 1→1 | 12185.6 | 2326.2 | 2616.8 [2477.6, 2866.4] | 4699 | 102541 |
| `clean` | 1→1 | 2958.2 | 57.4 | 41.1 [5.0, 102.2] | 1000 | 6000 |
| `flatten` | 1→1 | 212.9 | 212.9 | 48.0 [37.9, 53.0] | 0 | 0 |
| `ingress_tokens` | 1→1 | 168.8 | 168.8 | 25.6 [19.6, 32.8] | 0 | 0 |
| `hygiene` | 1→1 | 2516.6 | 2516.6 | -0.9 [-62.0, 37.5] | 1000 | 6000 |
| `gate_tokens` | 1→1 | 153.9 | 153.9 | 26.7 [22.6, 31.6] | 0 | 0 |
| `offload` | 1→1 | 9148.1 | 434.5 | 1834.8 [1692.8, 2093.2] | 699 | 57655 |
| `parse_json` | 1→1 | 239.8 | 239.8 | 36.8 [30.9, 45.7] | 1000 | 6000 |
| `render` | 1→1 | 305.1 | 305.1 | 95.4 [88.5, 107.0] | 3000 | 38890 |
| `persist` | 1→1 | 324.5 | 324.5 | 30.8 [10.6, 61.7] | 0 | 0 |
| `index` | 1→1 | 8250.7 | 14.7 | 1863.2 [1729.8, 1989.5] | 700 | 57818 |
| `index_open` | 1→1 | 588.0 | 588.0 | -18.2 [-51.4, 33.9] | 0 | 0 |
| `index_text` | 1→1 | 7656.2 | 29.1 | 1915.5 [1707.3, 1964.3] | 700 | 57818 |
| `limits` | 1→1 | 50.3 | 50.3 | 12.0 [11.0, 13.3] | 0 | 0 |
| `chunk_lines` | 1→1 | 100.4 | 100.4 | 20.6 [18.5, 24.8] | 50 | 30733 |
| `index_wait` | 1→1 | 0.4 | 0.4 | 0.0 [-0.0, 0.1] | 0 | 0 |
| `index_hold` | 1→1 | 7467.6 | 1636.0 | 1877.3 [1671.1, 1924.5] | 650 | 27085 |
| `source_size` | 1→1 | 41.7 | 41.7 | -0.2 [-2.5, 2.3] | 0 | 0 |
| `session_size` | 1→1 | 7.4 | 7.4 | -0.0 [-0.2, 0.2] | 0 | 0 |
| `quota` | 1→1 | 0.1 | 0.1 | 0.0 [0.0, 0.0] | 0 | 0 |
| `begin_tx` | 1→1 | 1.3 | 1.3 | -0.1 [-0.2, 0.0] | 0 | 0 |
| `delete_source` | 1→1 | 34.9 | 34.9 | 0.4 [-0.4, 1.5] | 0 | 0 |
| `prepare` | 1→1 | 5.5 | 5.5 | -0.0 [-0.2, 0.2] | 0 | 0 |
| `chunk_title` | 151→201 | 25.0 | 25.0 | 8.4 [7.0, 9.3] | 50 | 1585 |
| `porter` | 151→201 | 995.1 | 995.1 | 263.3 [237.0, 290.4] | 0 | 0 |
| `trigram` | 151→201 | 2865.3 | 2865.3 | 824.2 [777.5, 850.3] | 0 | 0 |
| `commit_tx` | 1→1 | 1788.9 | 1788.9 | 389.0 [312.6, 419.8] | 0 | 0 |
| `hint` | 1→1 | 32.6 | 32.6 | 5.6 [3.2, 6.3] | -1 | -163 |
| `tokenize_porter` | 1→1 | 338.4 | 338.4 | 89.3 [83.5, 93.4] | 0 | 0 |
| `tokenize_tri` | 1→1 | 706.9 | 706.9 | 176.3 [169.4, 183.6] | 0 | 0 |
| `plan_value` | 1→1 | 114.6 | 114.6 | 27.8 [24.1, 34.6] | 1000 | 6000 |
| `stamp_value` | 1→1 | 0.7 | 0.7 | 0.1 [-0.0, 0.2] | 0 | 0 |
| `history_build` | 1→1 | 168.8 | 168.8 | 11.4 [7.8, 14.9] | 1000 | 6000 |
| `history_wire` | 1→1 | 85.7 | 85.7 | 16.4 [14.4, 18.0] | 1 | 131072 |
| `event_dto` | 1→1 | 12.9 | 12.9 | -0.2¹ | 0 | 0 |
| `event_typed` | 1→1 | 153.7 | 153.7 | 33.2¹ | 1000 | 6000 |
| `event_wire` | 1→1 | 64.8 | 64.8 | 19.7 [18.6, 22.6] | 0 | 0 |
| `decode_wire` | 1→1 | 254.1 | 254.1 | 48.5 [34.0, 49.8] | 1000 | 6000 |
| `decode_snapshot` | 1→1 | 151.3 | 151.3 | 26.9 [24.9, 32.2] | 1000 | 6000 |

¹ 类型化事件只对带版本的两格成立，仅列配对中位数。 / Typed events exist only in the stamped cells. Only paired medians are shown.

## 正式校准限制 / Limits on formal calibration

旧驱动 `d1d41edd12` 的完整组有 44/50 批完成，115,200 个有效阶段。六批在等长前缀检查失败，共记录 1,440 条，缺 12,960 条。独立抓取 450 份时恰有三份 962 B，两条整秒 RFC 3339 时间戳各省去四字节。旧失败批未保存原始前缀，不能逐条追溯。新版只在准备命令发出前避开整秒，保留 970 B 的硬校验。功能诊断 449/450 份长度正确，另一次超时影响两个阶段。新版正式六批中 7,200 份均为 970 B，14,400 个阶段全部通过。两次实验分别封存，不混算。

The original full control completed 44/50 batches and 115,200 phases. Six failed prefix checks left 1,440 partial rows and 12,960 missing. Three of 450 independently captured prefixes measured 962 bytes because two whole-second timestamps each lost four bytes. Original failed rows lack the raw prefixes for individual attribution. The new driver schedules the setup command away from whole seconds and still enforces 970 bytes. A diagnostic captured 449/450 correctly sized prefixes and one timeout affecting two phases. All 7,200 prefixes in six new formal batches matched across 14,400 phases. No pooling across driver versions.

新版 `b0ef2a015a` 的普通完整组 `t8b/bb-full` 完成 49/50 批，独立复算 127,200 个阶段、620 个区间。真实变化后中段检索的第 0 批第 14 对，第二侧记录到 trial 18，此后超时，未捕获具体阶段。该批有 1,778/2,400 条，缺 622 条。日志行错误数为零不代表整批成功。该场景没有配齐两批，不能生成合格的完整保护门槛。记录保留且不补抽。

The new plain full control completed 49/50 batches. Independent checks reproduced 127,200 phases and 620 intervals. Changed-middle search timed out after trial 18 on the candidate-labelled B arm of pair 14 in batch 0. The exact stage is unknown. Of 2,400 planned rows 1,778 were recorded and 622 are absent. No logged row error does not establish success. The missing batch prevents a complete guard decision. No replacement draws.

独立复算日志见 `t8-partial1.log`。下表的完整组只纳入两批齐备的 24 个场景，即 48 批、124,800 个阶段、608 个区间。另一个成功批次见 `t8b/bb-full/1000-search_changed-middle/1/summary.json`，共 2,400 个阶段、12 个区间，因缺少配对批次未进入表格。

The independent log is `t8-partial1.log`. The full-run table covers 24 scenarios with both batches complete, totaling 48 batches, 124,800 phases and 608 intervals. The separate summary above records the 49th completed batch with 2,400 phases and 12 intervals. Its companion failed, so it is excluded from the table.

## 漏事件恢复 / Recovery after event loss

两次独立实服检查各跑五组同轮双写。4→1,000 项的事件和历史均为第 2 版，终态仍带第 1 版的四项。4→5、4→清空、1,000→清空的终态版本正确。1,000→相同内容仅收到一条事件，终态省略清单。用另一会话的后续提交确认观察边界。清空终态使用旧协议的空快照，事件与历史是 null。

Two live checks each ran five two-write sequences. For 4→1,000 the event and history reached revision 2 while the terminal retained four items at revision 1. For 4→5 and both explicit clears the terminal revision was current. Repeating 1,000 produced just one event and omitted the terminal fields. A later commit on another session delimited the observation. Explicit clear uses an empty legacy terminal snapshot and null in events and history.

运行 `python3 -B qa/session_plan/spill_gap.py --server "$S" --tui "$T" --out "$V/gap"`。真实 TUI 三轮对照均在正常投递时显示千项，仅丢掉第 2 版事件后，终态到达三秒时仍为四项，重新启动后恢复千项。脚本在 B 返回失败。转存回执没有可解析的快照，`src/gateway/execution_engine/event_drain.rs:168-187` 保留早先锁定的版本。`shared/ui_logic/src/session_plan.rs:270-272` 忽略已见过的版本。不能从该实验推断真实漏帧概率，未更改协议或生产逻辑。

Run the command above with the release server, terminal binary and fresh output directory. All three real TUI comparisons showed 1,000 items on normal delivery. With only revision 2 suppressed, four items remained three seconds after completion and restarting restored 1,000. The script fails on B. A spilled receipt lacks a parseable snapshot, leaving the earlier latched version in the drain. The shared client ignores an already seen version. This experiment does not estimate field loss probability. No protocol or production change was made.

前两轮原型证据见 `t8-miss1/{False,True}/` 和 `t8-miss2/{False,True}/`，第三轮用仓库脚本，见 `t8-gap1/{normal,missed}/`。各目录的 `summary.json`、`after.txt`、`restored.txt` 分别记录判断、终态后画面和重启后画面。

The first two directories contain prototype runs, and the third contains the repository script run. Each arm preserves the verdict, the screen after completion and the screen after restart in the three named files.

## 分配计数与未完成的校准 / Allocation counters and incomplete calibration

独立计数构建的 50 批中，47 批完成，共 122,400 个阶段、94 个区间。另三批保留 4,621 条记录，缺 2,579 条。等长前缀首次写入的两个批次分别记录 589、1,907 条后找不到独立种子对话。单项 legacy 首批记录 2,125 条后超时，退出清理也发生超时。它们与普通构建中真实变化后的中段检索超时分开计数。普通构建的失败批在最后一个完整请求之后又见一次清单调用，服务日志累计 281 次清单和 140 次检索调用。没有证据确定停在哪个等待点，不能将其归因于全文索引。后续驱动保留失败阶段、异常和收到的帧数，无法追补旧现场。

The counting build finished 47 of 50 batches, with 122,400 phases and 94 intervals. Three failed batches retained 4,621 rows and lacked 2,579. Both matched first-write batches lacked a seed transcript after 589 and 1,907 rows. The first single-item legacy batch timed out after 2,125 rows and also timed out on teardown. The ordinary build had a separate changed-middle timeout. Provider logs show one additional checklist call after the last complete request, totaling 281 checklist and 140 search calls. The precise wait remains unknown. The revised driver captures stage, exception and frame counts for future failures.

两批都完整的 23 种场景共 120,000 个阶段及 92 个区间，详见 `t8b/bb-alloc-review.json` 和 `post-control8.log`。下表按每对每侧 30 次操作的进程分配计数取 20 对的中位数，含并发工作。字节为累积分配量，不能换算成单次请求净占用。两侧均为 B。完整普通组与计数组均未通过，未补抽。

The 23 scenarios with two complete batches account for 120,000 phases and 92 intervals. Each cell reports the median across 20 process windows of 30 operations per side, including concurrent work. Bytes measure cumulative allocation. Both arms run B. Neither full control qualified. No replacement draws were made.

| 千项路径 / Path | 批 / Batch | 次数 / Calls B₁ | B₂ | 字节 / Bytes B₁ | B₂ | ε 次数 / Calls | ε 字节 / Bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| legacy | 0 | 47,439,738.0 | 47,446,892.5 | 7,553,318,491.5 | 7,554,690,238.5 | 0.0442% | 0.0564% |
| legacy | 1 | 47,444,364.0 | 47,447,261.5 | 7,554,373,997.5 | 7,554,085,533.0 | 0.0442% | 0.0564% |
| first_read | 0 | 46,283,217.0 | 46,282,958.5 | 7,359,857,422.5 | 7,361,877,555.5 | 0.0392% | 0.0452% |
| first_read | 1 | 46,285,053.0 | 46,285,790.0 | 7,359,624,450.5 | 7,360,611,714.5 | 0.0392% | 0.0452% |

## 历史版本单独复查 / Separate historical comparison

执行 `python3 -B qa/session_plan/historical.py "$A" "$B" "$OUT"`，A、B 为两份独立 release 树。每批固定 A/B/B/A 四进程，每进程交错零项和千项，两轮预热之后各十次。每格每侧 20 份有效记录。测量从工具开始到结束及新连接首次读取到关闭并核验共同字段。全程没有预读。两侧使用同一份标题和状态，A 没有编号与版本，额外的 B 编号校验在计时外。仅作历史诊断，毫秒中位数，倍数为 A/B 耗时比，低于 1 表示 B 较慢。首次出现明显的进程差异后另做同量独立复测，报告两次，不合并样本。

Use two isolated release trees for the command above. Each run alternates zero and 1,000 items in four fresh A/B/B/A processes with two warm-up cycles and ten measured cycles per process. Each cell has 20 observations per side. Endpoints are tool start to end and first fresh connection through close and common-field validation, without a pre-read. The older A lacks numbering and stamps. Additional B assertions fall outside the timer. Values are median milliseconds. A/B below one means slower B. A second independent run follows large process variation. Samples are not pooled.

| 批 / Run | 项 / Items | 操作 / Operation | 四进程 / A B B A | A | B | B−A | A/B |
|---|---:|---|---|---:|---:|---:|---:|
| 1 | 0 | 写 / Write | 25.3620 25.1066 29.2845 26.0472 | 26.0219 | 25.7485 | −0.2734 | 1.0106 |
| 1 | 0 | 首读 / Restore | 1.3573 1.5697 5.9073 1.6079 | 1.5483 | 1.7724 | 0.2241 | 0.8736 |
| 1 | 1000 | 写 / Write | 38.2048 41.1866 51.7587 42.6881 | 40.2329 | 46.5735 | 6.3407 | 0.8639 |
| 1 | 1000 | 首读 / Restore | 3.2406 3.5292 10.2840 3.3837 | 3.3144 | 3.9906 | 0.6762 | 0.8306 |
| 2 | 0 | 写 / Write | 25.4086 25.9477 24.1489 24.7461 | 25.1763 | 25.2050 | 0.0287 | 0.9989 |
| 2 | 0 | 首读 / Restore | 1.5279 2.0059 1.8288 1.3783 | 1.4608 | 1.8288 | 0.3680 | 0.7988 |
| 2 | 1000 | 写 / Write | 40.8365 44.1171 46.1094 40.9190 | 40.8365 | 45.6790 | 4.8424 | 0.8940 |
| 2 | 1000 | 首读 / Restore | 3.4544 3.8016 3.5592 3.1415 | 3.2075 | 3.6188 | 0.4113 | 0.8864 |

两批各 96 条，含 16 条预热，见 `history-final1/` 和 `history-final2/`。第一批第三个进程连零项恢复也升至 5.9073 ms。两批都未观察到千项恢复到历史 A 的中位耗时。相邻版本存在其他变化，每侧每批仅两个独立进程。既不能用这组数据分配阶段成本，也不能据此判定正式 p95 门禁。

Each directory contains 96 observations including 16 warm-ups. Even zero-item recovery reached 5.9073 ms in the third process of run one. Neither run matched A on the thousand-item medians. The revisions differ elsewhere and each side has only two processes per run. These results cannot attribute stage costs or qualify a p95 gate.

## 实服验收与独立审阅 / Service acceptance and independent review

验收以启动基线 B 和仅增加测试、QA、文档的 d73c8be220 为两侧。下文用 C 表示后者的功能构建。两侧执行同一个脚本，原始清单分别在 `acceptance.TjC7vT1v` 和 `acceptance.B1By4zS5`。后续独立复测不覆盖首次执行。测量期间主线前进到 ace7f12d0d，直接命令新增工作目录证据。没有重定基线，也没有将这些结果外推到新主线。

C here denotes the functional build at d73c8be220, containing tests, QA and documentation changes only. Both trees used the same acceptance script. The directories above preserve original outcomes separately from follow-up checks. The advancing main branch added workspace evidence to direct commands. No observations from that branch enter this comparison.

| 套件 / Suite | B | C |
|---|---:|---:|
| Core 通过 / 失败 / 忽略 · passed / failed / ignored | 22,043 / 24 / 45 | 22,050 / 23 / 45 |
| 会话活动首次读取失败 / Activity first-read failures | 3/5 | 1/5 |
| 客户端通过 / 总计 · Client passed / total | 78/79 | 78/79 |
| 短私有目录同一客户端程序 / Same client binary with private short root | 79/79 | 79/79 |

C 的 23 个 Core 失败在 B 全部出现。仅 B 失败的同路径笔记替换用例在双方独立复测均通过。结果存储的 `persist_branch_prepends_inline_errors` 在 B 同一程序下，临时目录长度 32、60 时通过，77、80、100 时失败。此处只列实测长度，未确定切换点。客户端失败项为 `local_connection_requires_the_discovered_peer_pid`，挂载卷上级目录可被组写入。保留路径信任检查。

All 23 C failures also occurred on B. The B-only same-path note replacement passed in both isolated checks. With a single B test binary, the result-store test passed at temporary path lengths 32 and 60 and failed at 77, 80 and 100. These measurements do not locate the exact cutoff. The client failure involved a group-writable ancestor on the mounted volume. The trust check remains in force.

前轮活动夹具 B、C0、C1 分别失败 3/5、4/5、5/5，整合阶段两个 debug 版本各通过一次。本轮失败仍在 `qa/chat_session_activity.py:221`，清单为空。已完成的直接命令有时在助手回复关联到运行之前可见。不能据五次运行的差异推断 QA 分支改善了这一时序。

Earlier activity failures were 3/5, 4/5 and 5/5. Two integration debug builds each passed once. Current failures at the same assertion have a null plan. A completed direct command can be visible while the reply still lacks its run identifier. The five-run counts do not establish a change in incidence.

独立审阅要求从原始记录核对用例、构建和运行身份。修补后两侧各执行 16 场真实检索，32 个运行标识互异。将 B 日志复制给 C 或复用运行标识会被拒绝。性能实验驱动在首查异常时保留已采集的帧、阶段和失败计数。独立检索命令不保证在前缀准备失败时保存这些信息。固定路径统计拒绝非预期缺项，CI 按名称要求分类反例。计量审阅指出词表审计污染进程 CPU，已另设无审计时间窗。分发审阅首次在 1,800 秒超时，另派独立审阅，不将超时记作通过。

Review led to checks against raw cases, binary identities and unique runs. Sixteen real searches on each side yielded 32 distinct runs. Copying B evidence to C or reusing a run is rejected. On first-query failures the performance driver preserves captured frames, stage and error counts. The standalone search command does not guarantee these records when prefix setup fails. The fixed file set fails closed on unexpected omissions, and CI requires named classification counterexamples. A separate measurement window excludes vocabulary audit CPU. The initial delivery review timed out at 1,800 seconds and was replaced by an independent review.

两侧各用原二进制、同一份 24 项清单、短私有目录和单线程重跑，均为 19 通过、5 失败。四项依赖缺失的子模块，另一项静态检查命中 `src/gateway/handlers/search_config/test.rs:265` 保存验证状态的调用。不能据这一检查认定运行时配置已失效。首轮未初始化依赖的结果保留。

Both original test binaries passed 19 of the same 24 tests in serial follow-ups under short private roots. Four failures required the missing submodules. The other static check flagged persistence of verification status at the location above. That observation alone does not establish stale runtime configuration. The original results remain in the denominator.

补入锁定的 plugins `b35ad47fe8` 和 skills `eaf2d59234` 后，独立活动树 `depsD1.log` 的 60 项测试全部通过，逐名包含这四项。运行期间主线的 `9fdc9c0fec` 已调整静态检查，使其跟踪搜索验证成功后的发布调用。独立提取两版的原检查函数、常量、源码扫描工具和全部处理器，B 复现 `test.rs saves [search]`，`ace7f12d0d` 通过（`static10c.sh`、`static3-*/result.log`）。先前两次提取缺少模块或编译环境，保留编译错误。未在新主线复跑全库。

After restoring the pinned submodules, the separate activity tree passed 60 tests including all four by name. While the experiment ran, main changed its static check to follow publication after a successful search verification. Isolated copies of the original check, constants, scanner and handlers reproduced the failure on B and passed on ace7f12d0d. Two preliminary extraction attempts missed module or compiler context and their errors are retained. This does not replace a full run on updated main.

两侧原始 release QA 各 106 通过，协议 469 通过，TUI 643 通过、2 忽略，共享 UI 495 通过、1 忽略，原生 Shell 107 通过。 / Both sides passed 106 release QA tests, 469 protocol tests, 643 TUI tests with two ignored, 495 shared UI tests with one ignored, and 107 shell tests.

删除、恢复、双通道、真实首查、handoff、deny、floor 和 web-tui 两侧通过。B 首次 views 截取 desktop-close.png 失败，保留该失败，独立诊断 `b-views-diag1` 通过并保存 11 张截图。C 首次 views 通过。C 的 nsh-panel 首次在编译前缺少 bundle.js，生成资源后在 `c-nsh-panel-fixed.log` 通过 114 项。

Deletion, recovery, dual transport, live search, handoff, deny, floor and web-tui passed on both sides. B failed to capture desktop-close.png in the first views run. The separate diagnostic retained 11 screenshots and passed. C passed views initially. C lacked bundle.js on the first nsh-panel build. After generating the asset, 114 tests passed separately.

Panel 两侧全量各通过 729 项。C 在随后检查与四个单测命令中检测到系统 nsh 0.10.0 与依赖 0.8.0 不兼容，首次四项命中均为零。未改系统配置。下载并按发布摘要验证 0.8.0（9a8afff），在私有路径单独执行剩余步骤。检查通过，Node 54/54，以下四项两侧均各自命中并通过一次。证据见 B 的 panel-1 至 panel-4 日志、C 原始失败日志和独立的 `panel-followup/`、`p8.log`。两侧客户端具名语音测试均通过。

Both full Panel runs passed 729 tests. C then detected system nsh 0.10.0 against dependencies requiring 0.8.0. All four initial filtered commands had zero hits. The system installation was left alone. A privately installed, checksum-verified 0.8.0 release passed the check, all 54 Node tests and each filter once. The original failures are separate from these follow-ups. Both clients passed the named voice test.

- Gateway memory uses one activation contract and shows capability group blocking
- desktop Chat preserves session options and leaves memory policy to Core
- desktop composer action buttons open selectable menus above the toolbar
- web composer action buttons open selectable menus above the toolbar
- `local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket`

## 会话活动的独立修复 / Separate activity correction

经另行批准，活动修复只在独立分支 `codex/session-plan-spill-activity.1JVyBfPy` 进行。直接命令在 `src/gateway/execution_engine/fast_path.rs:191–224` 一批提交工具回执、助手回复、结束和运行元数据。投影逐条可见，首屏可能已经拿到结束结果和回复，却还没有运行标识。审阅指出单纯隐藏结果会让 Panel 错过已读时机。最终实现在 `src/gateway/handlers/chat.rs` 对照当前会话的持久事件，只在四事件时间相同、序号连续、最近启动与结束和标记一致、回执与回复的轮次相同且页面行的会话、序号、角色、正文均吻合时，为缺标识的响应行补值。冲突不覆盖，缺行暂不返回该结果。未写第二份状态，也未改变已读授权。缺尾部标记的旧日志沿用原判断。

A separately authorized branch addresses the gap between the durable direct-command batch and incremental projection. Hiding the outcome alone could leave Panel without a later acknowledgement opportunity. The response now fills an absent run identifier only for an exact session, source sequence, role and text match. It requires a contiguous four-event batch at the same timestamp, the matching latest start, finish and stamp, and matching receipt and reply turns. Conflicts are never overwritten. If the row is missing the outcome is withheld. No state is written and acknowledgement permissions are unchanged. Legacy logs without the final stamp retain the previous behavior.

独立 debug 程序 `41b51f02fe5c6e923c87a01d82d4694fc7ab34b9f435c0ec461f053652c79378` 按 `act-live2/intent` 执行 5 次，5 次均验证完成序号 10、正确的回复、已读提交和重启。第 1、5 次 HTTP 夹具在读取请求行时各有一次连接重置。保留两份堆栈。5 次结果不证明所有调度顺序，不与 release 失败率合并。最终独立静态审阅未发现阻塞问题。

All five predeclared debug runs verified sequence 10, the matching reply, acknowledgement and restart. The HTTP fixture logged one peer reset while reading the request line in each of runs 1 and 5. Both traces are retained. This does not cover every schedule and these observations are separate from the release denominator. Final independent static review found no blocker.

## 合入条件与复查 / Merge criteria and follow-up

清单分支没有修改生产逻辑。独立活动分支的提交为 `cb3d4e9e49683c2bffb461034117bb1702ce2d74`。对照实测源码补丁完全一致，聊天处理器测试 53/53 通过，包括 `activity_waits_for_the_exact_stamped_reply_on_the_page`。活动修复尚未在合并后的主线上运行。

This checklist branch changes no production logic. The separate activity commit matches the tested patch byte for byte. All 53 chat handler tests passed, including the exact reply regression above. The correction has not been exercised on an integrated main branch.

交付树另跑 `c-gap1`。正常投递时 TUI 已是 1,000 项，但终态仍为第 1 版。只丢第 2 版事件时，三秒后仍为 4 项。两种情况重启均恢复。两次都未满足终态一致性。若改动终态来源，须先明确提交与该运行的关联，避免把另一运行的较新快照误报为本次提交。保留当前协议和失败用例。

On the delivery tree the TUI showed 1,000 items with normal delivery, yet the terminal still reported revision 1. Dropping only revision 2 left four items after three seconds. Both restarted correctly. Both failed terminal consistency. A future terminal fix needs to bind a commit to its run to avoid reporting a later snapshot from another run. The protocol is unchanged and both failures remain recorded.

独立审阅中，一次分发审阅超时（1,800 秒），由新的审阅补足。证据见 `t7-delivery-timeout.txt`、`t7-delivery-review.md` 和 `read-only-reviews/`。审阅后版本增加失败现场、跨构建身份、历史路径与重复日志检查。隔离副本使用交付程序运行 114 项，113 通过、1 项因缺解析器跳过。含解析器的独立环境 7/7 通过。首次历史脚本副本没有导入 QA 依赖，补齐路径后校验 96 条，仅用于兼容性检查。

One delivery review timed out after 1,800 seconds and was replaced. Follow-up changes check failure context, build identity, missing historical paths and duplicated logs. The isolated QA copy passed 113 of 114 tests against the delivery binary, with one missing-parser skip. All seven line-count tests passed in the parser environment. The first historical driver copy lacked a QA import path. With that path set, 96 observations validated compatibility only.

以 `final-recompute8.log` 复查新版四组 B/B，两个单场景各 4,800 条及 24 个区间，两个完整组仅复算成功批次的 620 和 94 个区间。未采用修订的驱动覆盖既有身份。任何后续正式实验都须在届时冻结的版本重新校准。未验证 Linux、Windows、真实广域网或部署环境。

The independent replay of all four updated controls recovered 4,800 observations and 24 intervals per isolated scenario, plus 620 and 94 intervals from complete batches of the two guard runs. Revised drivers did not overwrite earlier identities. Future trials need fresh matching controls. Linux, Windows, real WAN links and deployment remain unverified.

## 行数与复现 / Line counts and reproduction

固定 76 条路径，含空行和注释，按文件与 Rust 测试语法区间分类。历史 A 至 `94c496cbee` 的原报告 43,929 → 45,292，现有分类器 43,847 → 45,210，净增均为 1,363。当前差异为生产 +2,440/−1,075，另有两行未改文本从生产转为测试。原分类工具不可用，82 行的绝对差未解释。相同分类器从本轮 B 到交付清单分支均为 45,602，生产代码净变化为零。单独的活动修复不计入。

The fixed set covers 76 paths including blank lines and comments. File and Rust test syntax determine categories. The earlier published and reproducible counts above both increase by 1,363. Two unchanged lines moved from production into tests. The original classifier is unavailable and the absolute difference of 82 remains unexplained. The same classifier counts 45,602 production lines on both B and this branch. The separate activity fix is excluded.

| 本轮全差异 / Full diff | 新增 / Added | 删除 / Removed | 净值 / Net |
|---|---:|---:|---:|
| 生产 / Production | 0 | 0 | 0 |
| Rust 测试 / Rust tests | 271 | 0 | 271 |
| QA 含 Python 测试 / QA including Python tests | 4238 | 230 | 4008 |
| QA 探针补丁 / Probe patch | 738 | 130 | 608 |
| 文档 / Documentation | 992 | 0 | 992 |

`python3 -B qa/session_plan/linecount.py --base 6b6dfe0374 --head HEAD --paths qa/session_plan/historical-paths.txt --out "$NEW"`。需要 tree-sitter 和 tree-sitter-rust。使用新的输出目录。QA 两行合计净增 4,616。未达到百倍提速或生产代码减半。已校对 FEATURE_LOCATOR 的会话清单入口、GATEWAY 的 session-checklist 和 TRANSCRIPT_RENDERING，现有契约保持不变。

Run the command above with tree-sitter and tree-sitter-rust in a fresh output directory. The two QA categories add 4,616 net lines. Neither the 100× goal nor halving production code was achieved. The existing checklist locator, Gateway contract and transcript references were checked. Their contracts are unchanged.

## B/B 两侧汇总 / Null controls by arm

每行是两批中的一批，0 和 1 从零计数。A、B 列均指本轮基线的独立进程。分位数按每侧 600 次汇总，单位 ms。差值与区间用 20 对各自的 p95 计算，负数表示第二侧较快。胜对数分母为 20。完整组仅列两批齐备的场景，不能用于放行。

One row per zero-based batch. Both arms run this round’s baseline in separate processes. Quantiles pool 600 observations per arm in ms. Deltas and intervals use 20 paired p95 comparisons. Negative values favor the second arm. Wins are out of 20. Only scenarios with two complete batches appear for the full run, which remains disqualified.

| 组 / Set | 场景 / Case | 阶段 / Phase | 批 / Batch | p50/95/99 左 / Left | p50/95/99 右 / Right | Δ ms | Δ % [95%] | 胜 / Wins | ε % |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| primary | 1000-first-legacy | write_receipt | 0 | 56.486/76.582/88.168 | 56.785/76.267/86.568 | -1.462 | -1.888 [-3.140, 0.550] | 13 | 3.140 |
| primary | 1000-first-legacy | reconnect_history | 0 | 3.023/4.513/4.848 | 3.029/4.389/4.822 | -0.051 | -1.095 [-4.365, 4.227] | 12 | 10.428 |
| primary | 1000-first-legacy | write_receipt | 1 | 57.471/80.054/137.236 | 56.745/78.489/95.838 | 0.281 | 0.402 [-2.176, 2.086] | 9 | 3.140 |
| primary | 1000-first-legacy | reconnect_history | 1 | 3.119/4.490/5.369 | 3.088/4.397/5.151 | 0.069 | 1.537 [-10.428, 10.107] | 10 | 10.428 |
| first | 1000-first-first_read | write_receipt | 0 | 57.865/78.009/93.183 | 57.523/78.197/115.192 | 0.087 | 0.222 [-2.373, 2.126] | 10 | 2.558 |
| first | 1000-first-first_read | reconnect_history | 0 | 3.521/4.129/4.578 | 3.510/4.188/4.702 | 0.124 | 3.238 [-0.100, 5.020] | 6 | 6.523 |
| first | 1000-first-first_read | write_receipt | 1 | 57.978/78.081/95.661 | 58.157/77.662/88.965 | -0.499 | -0.579 [-2.558, 1.302] | 11 | 2.558 |
| first | 1000-first-first_read | reconnect_history | 1 | 3.565/4.149/4.555 | 3.553/4.120/4.625 | -0.013 | -0.318 [-4.322, 6.523] | 11 | 6.523 |
| full | 0-first-legacy | write_receipt | 0 | 25.631/59.332/174.010 | 25.307/34.087/71.430 | -3.700 | -9.117 [-22.191, -1.478] | 16 | 22.191 |
| full | 0-first-legacy | reconnect_history | 0 | 1.414/1.823/3.854 | 1.386/1.866/2.582 | 0.044 | 2.685 [-8.516, 8.160] | 9 | 29.535 |
| full | 0-first-legacy | write_receipt | 1 | 25.557/41.113/476.084 | 25.415/33.855/69.244 | 0.126 | 0.490 [-4.626, 10.705] | 10 | 22.191 |
| full | 0-first-legacy | reconnect_history | 1 | 1.484/2.455/17.824 | 1.470/2.209/3.707 | 0.087 | 4.713 [-10.002, 29.535] | 9 | 29.535 |
| full | 1-first-legacy | write_receipt | 0 | 25.637/63.897/174.382 | 25.579/42.899/69.520 | -1.137 | -3.934 [-12.854, 1.132] | 13 | 28.038 |
| full | 1-first-legacy | reconnect_history | 0 | 1.468/3.176/32.447 | 1.497/2.842/7.198 | -0.300 | -13.765 [-30.052, -4.107] | 15 | 30.052 |
| full | 1-first-legacy | write_receipt | 1 | 25.868/64.972/125.823 | 25.937/65.382/153.548 | 1.409 | 5.275 [-5.364, 28.038] | 7 | 28.038 |
| full | 1-first-legacy | reconnect_history | 1 | 1.581/3.944/43.233 | 1.541/3.581/23.987 | 0.108 | 5.195 [-25.513, 23.816] | 9 | 30.052 |
| full | 100-first-legacy | write_receipt | 0 | 26.823/62.006/90.794 | 26.837/48.733/124.899 | -0.457 | -0.950 [-20.143, 14.208] | 11 | 20.143 |
| full | 100-first-legacy | reconnect_history | 0 | 1.907/7.703/39.264 | 1.948/8.354/27.278 | 0.061 | 2.249 [-32.194, 17.594] | 9 | 32.194 |
| full | 100-first-legacy | write_receipt | 1 | 26.628/39.809/85.558 | 26.474/35.063/63.684 | -0.741 | -2.566 [-11.525, 3.823] | 12 | 20.143 |
| full | 100-first-legacy | reconnect_history | 1 | 1.887/5.909/28.555 | 1.874/3.839/17.621 | 0.020 | 0.675 [-6.215, 31.514] | 10 | 32.194 |
| full | 1000-changed-first_read | write_receipt | 0 | 61.235/90.783/227.940 | 60.566/101.838/254.366 | 3.550 | 4.527 [-6.598, 25.133] | 9 | 25.133 |
| full | 1000-changed-first_read | reconnect_history | 0 | 4.520/5.296/6.651 | 4.539/5.368/7.356 | 0.144 | 2.752 [-1.274, 6.448] | 7 | 6.796 |
| full | 1000-changed-first_read | write_receipt | 1 | 61.504/112.246/171.622 | 60.701/130.677/230.489 | -1.783 | -2.490 [-13.915, 1.126] | 12 | 25.133 |
| full | 1000-changed-first_read | reconnect_history | 1 | 4.588/10.251/15.317 | 4.610/12.405/23.617 | 0.099 | 2.029 [-4.285, 6.796] | 9 | 6.796 |
| full | 1000-first-first_read | write_receipt | 0 | 57.401/120.092/256.258 | 57.478/129.979/367.836 | -0.172 | -0.235 [-2.006, 2.467] | 10 | 2.829 |
| full | 1000-first-first_read | reconnect_history | 0 | 3.186/4.328/14.428 | 3.187/3.844/4.985 | -0.078 | -2.018 [-19.614, 6.903] | 12 | 19.614 |
| full | 1000-first-first_read | write_receipt | 1 | 56.273/79.040/95.213 | 56.558/79.537/247.211 | -0.985 | -1.337 [-2.829, 1.298] | 13 | 2.829 |
| full | 1000-first-first_read | reconnect_history | 1 | 3.228/4.091/5.047 | 3.215/4.090/4.948 | 0.048 | 1.283 [-1.517, 9.137] | 8 | 19.614 |
| full | 1000-first-legacy | write_receipt | 0 | 58.037/76.740/89.447 | 57.889/77.788/90.034 | -0.659 | -0.893 [-2.413, -0.288] | 14 | 2.413 |
| full | 1000-first-legacy | reconnect_history | 0 | 3.250/4.380/5.319 | 3.242/4.133/5.240 | -0.295 | -7.393 [-13.940, 7.359] | 13 | 13.940 |
| full | 1000-first-legacy | write_receipt | 1 | 55.919/77.444/113.706 | 56.544/75.775/89.183 | 0.490 | 0.643 [-1.479, 1.620] | 9 | 2.413 |
| full | 1000-first-legacy | reconnect_history | 1 | 2.997/4.418/4.854 | 3.006/4.310/4.921 | -0.197 | -4.532 [-9.881, 10.381] | 12 | 13.940 |
| full | 1000-identical-first_read | write_receipt | 0 | 51.924/147.509/193.247 | 53.867/101.375/196.245 | 2.539 | 2.737 [-22.075, 21.246] | 9 | 22.075 |
| full | 1000-identical-first_read | reconnect_history | 0 | 4.618/8.030/11.756 | 4.800/9.626/17.619 | 0.192 | 3.820 [-2.582, 22.863] | 9 | 22.863 |
| full | 1000-identical-first_read | write_receipt | 1 | 49.956/95.542/194.596 | 50.784/90.014/176.343 | -0.651 | -1.278 [-13.499, 14.093] | 10 | 22.075 |
| full | 1000-identical-first_read | reconnect_history | 1 | 4.530/7.009/10.735 | 4.603/7.321/10.658 | 0.115 | 2.380 [-5.575, 22.661] | 9 | 22.863 |
| full | 1000-matched_changed-first_read | write_receipt | 0 | 63.535/127.841/402.157 | 63.882/131.206/221.787 | -4.133 | -3.062 [-16.749, 17.596] | 12 | 17.596 |
| full | 1000-matched_changed-first_read | reconnect_history | 0 | 3.787/5.283/31.247 | 3.735/6.515/31.129 | 0.118 | 2.642 [-15.824, 22.993] | 10 | 22.993 |
| full | 1000-matched_changed-first_read | write_receipt | 1 | 60.587/95.321/148.693 | 60.082/94.975/129.240 | -1.755 | -2.506 [-13.609, 0.736] | 13 | 17.596 |
| full | 1000-matched_changed-first_read | reconnect_history | 1 | 3.747/4.680/5.752 | 3.768/4.723/10.364 | 0.008 | 0.164 [-2.363, 5.979] | 10 | 22.993 |
| full | 1000-matched_first-first_read | write_receipt | 0 | 56.495/103.760/154.092 | 57.340/101.249/140.490 | -3.526 | -5.596 [-8.102, 1.888] | 12 | 15.511 |
| full | 1000-matched_first-first_read | reconnect_history | 0 | 3.510/9.477/20.947 | 3.545/8.173/17.759 | -0.053 | -1.030 [-27.062, 27.042] | 10 | 28.747 |
| full | 1000-matched_first-first_read | write_receipt | 1 | 56.860/110.523/170.290 | 56.403/97.916/146.065 | -4.165 | -4.523 [-15.511, 0.132] | 13 | 15.511 |
| full | 1000-matched_first-first_read | reconnect_history | 1 | 3.465/7.138/23.825 | 3.469/7.056/15.248 | -0.872 | -14.205 [-28.747, -0.194] | 15 | 28.747 |
| full | 1000-matched_identical-first_read | write_receipt | 0 | 52.443/122.591/183.706 | 50.220/94.198/239.251 | 0.386 | 0.654 [-36.502, 18.565] | 10 | 36.502 |
| full | 1000-matched_identical-first_read | reconnect_history | 0 | 3.926/8.210/23.037 | 3.864/6.312/10.179 | -0.463 | -10.381 [-32.124, 6.742] | 12 | 54.446 |
| full | 1000-matched_identical-first_read | write_receipt | 1 | 60.512/146.692/248.334 | 65.602/157.007/290.600 | 5.129 | 5.452 [-15.185, 21.850] | 8 | 36.502 |
| full | 1000-matched_identical-first_read | reconnect_history | 1 | 4.973/11.128/31.866 | 5.278/12.971/22.279 | 3.069 | 36.451 [8.233, 54.446] | 6 | 54.446 |
| full | 1000-search_changed-first | first_query | 0 | 334.248/346.690/372.791 | 333.911/346.156/356.124 | -0.529 | -0.155 [-0.522, 0.172] | 12 | 1.591 |
| full | 1000-search_changed-first | submit_to_hit | 0 | 821.424/902.613/990.402 | 812.844/891.734/953.655 | -14.254 | -1.640 [-5.150, -0.744] | 13 | 7.883 |
| full | 1000-search_changed-first | first_query | 1 | 334.940/352.234/369.519 | 335.775/353.959/433.998 | 3.301 | 0.975 [0.096, 1.591] | 5 | 1.591 |
| full | 1000-search_changed-first | submit_to_hit | 1 | 815.669/880.936/948.443 | 826.239/941.002/1270.056 | 37.036 | 4.231 [2.030, 7.883] | 3 | 7.883 |
| full | 1000-search_changed-last | first_query | 0 | 334.050/346.422/358.472 | 333.998/348.879/413.300 | 5.583 | 1.704 [0.562, 3.313] | 6 | 3.313 |
| full | 1000-search_changed-last | submit_to_hit | 0 | 817.344/888.938/960.422 | 826.576/953.292/1140.457 | 73.491 | 8.465 [4.079, 9.637] | 3 | 9.637 |
| full | 1000-search_changed-last | first_query | 1 | 334.838/346.994/387.134 | 334.208/350.521/380.761 | 1.056 | 0.309 [-1.439, 1.383] | 8 | 3.313 |
| full | 1000-search_changed-last | submit_to_hit | 1 | 824.473/915.916/1020.340 | 822.762/931.411/1045.663 | -2.775 | -0.310 [-1.508, 2.115] | 12 | 9.637 |
| full | 1000-search_first-first | first_query | 0 | 323.929/332.073/357.106 | 323.842/332.738/344.643 | 0.076 | 0.023 [-0.539, 0.810] | 9 | 0.810 |
| full | 1000-search_first-first | submit_to_hit | 0 | 773.053/834.352/1069.777 | 776.237/826.484/890.730 | 0.405 | 0.047 [-3.427, 1.011] | 10 | 3.427 |
| full | 1000-search_first-first | first_query | 1 | 323.574/330.954/370.300 | 323.926/330.249/336.061 | -0.040 | -0.012 [-0.363, 0.180] | 10 | 0.810 |
| full | 1000-search_first-first | submit_to_hit | 1 | 775.196/860.561/968.099 | 774.926/847.145/951.473 | -1.043 | -0.134 [-1.374, 1.515] | 10 | 3.427 |
| full | 1000-search_first-last | first_query | 0 | 323.266/330.487/338.778 | 323.450/329.973/334.579 | 0.375 | 0.115 [-0.081, 0.287] | 8 | 0.287 |
| full | 1000-search_first-last | submit_to_hit | 0 | 767.562/804.700/896.084 | 770.162/866.164/1148.171 | 13.862 | 1.750 [-0.081, 5.080] | 7 | 5.080 |
| full | 1000-search_first-last | first_query | 1 | 322.976/329.154/332.719 | 323.137/329.604/335.640 | -0.023 | -0.007 [-0.148, 0.208] | 10 | 0.287 |
| full | 1000-search_first-last | submit_to_hit | 1 | 765.823/809.184/1151.345 | 765.081/804.475/953.191 | -6.146 | -0.764 [-3.886, 0.266] | 11 | 5.080 |
| full | 1000-search_first-middle | first_query | 0 | 323.684/329.354/335.734 | 323.515/330.447/340.548 | 0.162 | 0.049 [-0.051, 0.233] | 9 | 0.456 |
| full | 1000-search_first-middle | submit_to_hit | 0 | 770.207/820.867/974.936 | 771.998/828.455/971.376 | 5.665 | 0.724 [-0.197, 2.262] | 6 | 2.262 |
| full | 1000-search_first-middle | first_query | 1 | 323.482/328.995/334.051 | 323.502/330.766/336.734 | 0.345 | 0.106 [-0.173, 0.456] | 9 | 0.456 |
| full | 1000-search_first-middle | submit_to_hit | 1 | 770.408/809.006/830.204 | 773.991/821.775/948.981 | 8.955 | 1.091 [0.007, 2.042] | 6 | 2.262 |
| full | 1000-search_identical-first | first_query | 0 | 345.644/402.511/439.601 | 348.170/411.756/455.905 | 10.455 | 2.829 [0.899, 7.840] | 6 | 7.840 |
| full | 1000-search_identical-first | submit_to_hit | 0 | 852.024/1080.987/1220.390 | 867.375/1083.256/1201.009 | 29.392 | 3.288 [-2.872, 7.133] | 7 | 7.133 |
| full | 1000-search_identical-first | first_query | 1 | 337.386/377.043/427.828 | 337.259/367.426/407.050 | -6.891 | -1.950 [-5.315, 0.556] | 13 | 7.840 |
| full | 1000-search_identical-first | submit_to_hit | 1 | 815.098/975.716/1144.729 | 814.366/939.004/1052.802 | -15.911 | -1.743 [-6.515, 0.469] | 12 | 7.133 |
| full | 1000-search_identical-last | first_query | 0 | 338.242/383.095/455.865 | 339.691/375.542/420.390 | 1.506 | 0.378 [-2.366, 1.540] | 9 | 8.677 |
| full | 1000-search_identical-last | submit_to_hit | 0 | 828.266/1012.461/1152.062 | 834.295/997.533/1110.526 | 3.683 | 0.445 [-5.131, 1.465] | 9 | 9.040 |
| full | 1000-search_identical-last | first_query | 1 | 338.472/393.698/426.414 | 335.646/372.877/399.599 | -9.604 | -2.774 [-8.677, -0.184] | 14 | 8.677 |
| full | 1000-search_identical-last | submit_to_hit | 1 | 832.486/1051.142/1260.138 | 824.797/963.155/1077.126 | -40.575 | -4.133 [-9.040, 0.784] | 13 | 9.040 |
| full | 1000-search_identical-middle | first_query | 0 | 334.021/350.676/389.419 | 334.284/356.275/426.491 | 0.593 | 0.169 [-0.567, 1.492] | 9 | 1.492 |
| full | 1000-search_identical-middle | submit_to_hit | 0 | 797.163/880.630/1015.498 | 804.958/913.344/1074.736 | 40.751 | 4.818 [0.947, 9.669] | 3 | 9.669 |
| full | 1000-search_identical-middle | first_query | 1 | 334.027/347.125/363.246 | 334.020/347.953/364.055 | 0.766 | 0.230 [-0.127, 0.896] | 8 | 1.492 |
| full | 1000-search_identical-middle | submit_to_hit | 1 | 792.132/864.459/937.806 | 798.438/871.231/1080.606 | 10.381 | 1.248 [-1.316, 3.652] | 9 | 9.669 |
| full | 1000-terminal-ui | launch_to_row | 0 | 45.801/63.423/92.850 | 46.065/80.598/103.145 | 0.249 | 0.528 [-1.202, 27.447] | 9 | 27.447 |
| full | 1000-terminal-ui | input_echo | 0 | 14.681/19.982/26.050 | 14.913/25.793/43.057 | 0.591 | 3.783 [1.749, 8.079] | 5 | 8.079 |
| full | 1000-terminal-ui | submit_to_row | 0 | 401.057/457.029/531.537 | 403.016/483.723/716.159 | 1.170 | 0.284 [-2.436, 4.535] | 10 | 13.424 |
| full | 1000-terminal-ui | reconnect_to_row | 0 | 65.184/82.894/106.699 | 65.424/98.348/134.028 | 1.690 | 2.533 [-0.396, 9.718] | 6 | 10.749 |
| full | 1000-terminal-ui | launch_to_row | 1 | 46.267/66.141/88.899 | 46.222/67.038/93.236 | -0.261 | -0.165 [-8.655, 18.436] | 10 | 27.447 |
| full | 1000-terminal-ui | input_echo | 1 | 14.763/20.507/26.706 | 14.793/19.652/31.494 | -0.278 | -1.587 [-5.365, 3.837] | 11 | 8.079 |
| full | 1000-terminal-ui | submit_to_row | 1 | 404.348/453.518/504.431 | 406.602/491.937/711.109 | 23.558 | 5.249 [2.135, 13.424] | 5 | 13.424 |
| full | 1000-terminal-ui | reconnect_to_row | 1 | 65.266/82.221/103.967 | 64.993/84.934/130.789 | -1.345 | -1.866 [-10.749, 9.507] | 11 | 10.749 |
| full | 4-first-legacy | write_receipt | 0 | 28.967/69.807/164.638 | 29.190/76.377/211.483 | -3.094 | -3.967 [-21.775, 21.301] | 10 | 42.747 |
| full | 4-first-legacy | reconnect_history | 0 | 3.212/15.071/39.588 | 3.194/15.673/49.681 | 3.255 | 18.556 [-7.553, 60.755] | 8 | 60.755 |
| full | 4-first-legacy | write_receipt | 1 | 27.608/47.851/88.393 | 27.508/63.892/142.999 | 4.150 | 7.068 [-7.765, 42.747] | 8 | 42.747 |
| full | 4-first-legacy | reconnect_history | 1 | 2.719/9.084/24.547 | 2.561/9.823/35.373 | -0.133 | -1.779 [-29.845, 53.386] | 11 | 60.755 |
| full | 5-first-legacy | write_receipt | 0 | 26.317/57.221/102.030 | 26.022/44.700/291.912 | -7.864 | -19.062 [-38.389, 0.092] | 13 | 38.389 |
| full | 5-first-legacy | reconnect_history | 0 | 1.637/4.348/17.369 | 1.626/3.910/10.084 | -0.054 | -1.947 [-30.117, 57.110] | 11 | 57.110 |
| full | 5-first-legacy | write_receipt | 1 | 27.886/78.399/135.407 | 28.291/76.477/158.298 | -5.175 | -6.571 [-31.798, 26.615] | 12 | 38.389 |
| full | 5-first-legacy | reconnect_history | 1 | 2.996/10.768/50.131 | 3.125/13.696/51.514 | -1.107 | -16.129 [-54.777, 24.082] | 11 | 57.110 |
| full | 6-terminal-ui | launch_to_row | 0 | 45.394/48.427/62.282 | 45.343/48.636/74.116 | 0.222 | 0.474 [-0.495, 5.694] | 9 | 5.694 |
| full | 6-terminal-ui | input_echo | 0 | 14.451/16.081/17.628 | 14.270/16.120/18.203 | -0.004 | -0.025 [-2.318, 2.118] | 10 | 5.473 |
| full | 6-terminal-ui | submit_to_row | 0 | 408.034/426.261/514.543 | 408.724/469.700/570.363 | 4.384 | 1.051 [-0.669, 9.033] | 7 | 9.033 |
| full | 6-terminal-ui | reconnect_to_row | 0 | 44.268/48.854/106.961 | 44.275/61.430/139.040 | 0.116 | 0.237 [-0.677, 22.760] | 8 | 23.114 |
| full | 6-terminal-ui | launch_to_row | 1 | 46.070/49.066/66.680 | 45.807/47.744/55.225 | -0.100 | -0.210 [-3.894, 0.415] | 11 | 5.694 |
| full | 6-terminal-ui | input_echo | 1 | 14.871/16.520/19.329 | 14.681/16.186/17.482 | -0.509 | -3.088 [-5.473, -1.055] | 14 | 5.473 |
| full | 6-terminal-ui | submit_to_row | 1 | 407.753/430.781/578.048 | 406.886/425.569/521.231 | 2.017 | 0.481 [0.183, 0.906] | 5 | 9.033 |
| full | 6-terminal-ui | reconnect_to_row | 1 | 44.906/51.163/127.641 | 44.661/47.784/82.595 | -0.920 | -1.934 [-23.114, 1.013] | 11 | 23.114 |
| full | all_done-first-legacy | write_receipt | 0 | 60.306/89.230/233.917 | 61.378/118.086/208.320 | -0.271 | -0.426 [-1.861, 5.410] | 11 | 6.497 |
| full | all_done-first-legacy | reconnect_history | 0 | 3.256/4.068/5.325 | 3.298/4.121/5.532 | -0.127 | -3.242 [-14.990, 8.002] | 12 | 14.990 |
| full | all_done-first-legacy | write_receipt | 1 | 59.879/87.527/101.199 | 60.387/94.600/207.695 | 1.943 | 2.774 [1.654, 6.497] | 4 | 6.497 |
| full | all_done-first-legacy | reconnect_history | 1 | 3.240/4.060/5.208 | 3.249/4.088/5.191 | -0.022 | -0.613 [-5.778, 7.548] | 10 | 14.990 |
| full | objective_only-first-legacy | write_receipt | 0 | 25.796/42.616/96.548 | 25.728/50.011/87.966 | -0.260 | -0.960 [-1.401, 1.916] | 11 | 1.916 |
| full | objective_only-first-legacy | reconnect_history | 0 | 1.431/1.900/3.442 | 1.405/1.793/3.880 | -0.123 | -6.375 [-12.587, -1.120] | 15 | 12.587 |
| full | objective_only-first-legacy | write_receipt | 1 | 25.382/27.358/39.289 | 25.428/27.094/31.035 | -0.032 | -0.119 [-1.188, 0.906] | 12 | 1.916 |
| full | objective_only-first-legacy | reconnect_history | 1 | 1.418/1.882/2.559 | 1.407/1.804/2.553 | -0.048 | -2.656 [-10.771, -0.713] | 15 | 12.587 |
