# Gateway 千行读取的原版校准 / Calibrating the stock Gateway for 1,000-row reads

2026-12-15 · Round 9 · **第一阶段提案，待批准 / Phase one proposal, awaiting approval**

[任务和完整验收矩阵 / Task and acceptance matrix](../prompts/2026-12-15-zahir-gateway-value-reuse.md) · [上轮证据 / Previous investigation](../runs/2026-12-15-zahir-gateway-response.md) · [架构红线 / Architecture constraints](../../reference/REDLINES.md)

本次只请求批准两种条件、历史判定和校准门槛。随后提交测量计划供确认，才会编写正式判定器、试点和校准。下面的数字来自 A 的可行性检查。两轮 A/A、E、最终实服保留判据均未执行或批准。任何正确性失败或证据不足都保留 A。最终若要转移所有权，另交最小设计、两路复审、单独审批和第二份计划。

Approval covers conditions, history validation and calibration limits only. The measurement plan requires confirmation before implementation, pilot or calibration. These are feasibility observations on A. Neither A/A cohort nor E has run. Inadequate evidence or correctness failure keeps A. Ownership transfer and final retention criteria require a fresh design review, approval and a confirmed second plan.

## 目的、成本和范围 / Question, cost and scope

四个问题是两种服务状态下，调用者实际发起至完整解析一条 Search 发现响应的 p95 和 p99 能否同时稳定下降。锁等待、写时长或分配量都不能代替单读。第七轮 B 在单格自然 p99 赢 5/5、中位比 0.8632，固定构成仅 3/5，其他三格失败。第八轮四对有写、五对无写均不提供本轮阈值。

All four client tails must improve together. Round seven B won 5/5 on one natural p99 (median ratio 0.8632), only 3/5 at fixed composition and failed the other three cells. No historical noise, allocation count, lock time or write duration supplies a latency threshold.

启动基线 / Pinned sources

- main `15aa5d6f7e860067140fcd7d584723334064ccff`, plugins `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`, skills `eaf2d59234501b91021bd826a0f8a941b7a94da3`. 两份检出和嵌套仓库起始干净。The two checkouts and nested repos started clean. 54b7491d5c、9121bfd641、91c10e23af、9b4680d629、e25975f62f 均为祖先，左右差为 0/174、0/48、0/36、0/14、0/1。All are ancestors. The last step only adds the task. Since round eight, MCP leases, tool capture and mode changes require current builds.
- macOS 27.2.1, M3 Max, 14 CPU, 36 GiB, APFS, Rust/Cargo 1.99.1, Python 3.14.2. Cargo.lock SHA-256 `70c305844d35940e8b1e367c58b77794a7ed5debff3d92c158514f1b7047b255`. release --locked -j 8, opt-level 3, incremental false, 64 codegen units. serde_json 1.0.154 (alloc, default, float_roundtrip, raw_value, std). 归一化检出路径后特性树一致，未开启 preserve_order。Identical feature trees after substituting checkout roots. Map order must remain byte-identical.
- A SHA-256 `00ade1efa79dcc7b199ffb348462854e54e7ab25d3163ac1a2898bd23826acf8`. 诊断 / Diagnostic `c55a9db4304e2107252eafa1d61c5147bbf33adf10aa631e6baa224b919acfc4`. 私有实验目录 B 位于主检出 .worktrees/zahir-gateway-value-reuse-lab。B is the persistent private lab next to the worktree. See B/start.log, drift, plain/, instrumented/, conditions.md and history2.out. 两轮封存六份清单及回放已核对，历史 21 保留原判。Historical seals and tables checked, with the original failure preserved.

[公共出口 / Common exit](../../../src/gateway/server/connection/dispatch.rs#L965) 在 serve_with_context 后执行 to_value(&response)，递归重建已有 Value，加入同级 traceparent 再编码。Classic WS, Web v1 and IPC can reach this path with different admission rules. [早退和幂等 / Early returns and replay](../../../src/gateway/server/connection/rpc.rs#L286), directory redispatch, direct serialization and internal to_vec require separate route evidence. [经典握手 / Classic connect](../../../src/gateway/server/connection/mod.rs#L1558) 再次编码授权结果，公共出口 243 B，实帧 209/345 B。Only compare equal boundaries. 两项降权拒绝未经过该出口。Demoted list and create are denied earlier. Strict describe rejects an extra parameter traceparent. Never relax the schema to manufacture success.

## 实服方案 / Approaches

| 选择 / Choice | 实际改变 / Intervention | 判别力与限制 / Interpretation |
|---|---|---|
| **P0 / P1，建议 / proposed** | 0 / 128 个禁用但已绑定的本地 Webhook 实例 / disabled, bound, published local Webhooks | 全目录 1,040 / 1,168 行。覆盖零实例后首次发布及较大常驻目录。Tests first publication from empty and a larger resident catalog. |
| 备选 / Alternative | 1 / 16，路径相同 / same fixture path scheme | 1,041 / 1,056 行。两边都有实例，变化较小，无法验证空集接收首项。Both nonempty, smaller contrast. |
| 保留 A / Keep A | 不进入候选 / stop before E | 任一构造、历史或统计门槛失败时自动采用。Mandatory on any failed gate. |

只改变正式配置中实例数量及由它决定的 ID、路径和相应行。每次新进程和私有 HOME、ALEPH_HOME、TMPDIR、存储、回环端口、签名夹具，8 个 Tokio worker，RUST_MIN_STACK=268435456，默认优先级。无外部 Search、平台或真实凭据。启动身份、端口、本地路径、随机身份、trace、版本、挂载与游标保留原值，逐域验证。相同角色、四条独立授权经典 WS、同一生产装配和确认链。主测时 Channel 静止。仅代表本地禁用实例的目录负载，无法外推至活跃消息、线上分布或旧 default/extra。

Only count and derived IDs, paths and rows change. Fresh private processes, directories, ports and signed fixtures, eight Tokio workers, 256 MiB stack setting, default priority. Preserve dynamic values and validate each domain. Four independent authorized classic WS sockets, identical role and publisher, steady channels during timing. This tests resident inventory only. It gives no estimate for live message traffic or old host fixtures.

[启动 / Startup](../../../src/bin/aleph-server/commands/start/builder/subsystems.rs#L494) 对 Webhook 有独立处理。[注册 / Binding](../../../src/gateway/channel_registry/instances.rs#L288) 将 Bound.entry_revision 映射到 Published，区别于 Declared 和 list 的配置补行。[权限 / Access](../../../src/gateway/channel_registry/capability.rs#L88) 使用 operator 契约，Runtime 所有者和生命周期由 [资源装配 / Owned resource](../../../src/capability/owned_resource.rs#L114) 给定。Owner and scope come from source. Wire rows independently show Runtime lifetime. Require a bijection between configured names, bound generations, published snapshots, instance IDs, channel-filtered and full ordered rows, and list. Keep service, 19 types and confirmation even at zero. Config-only entries fail. 每个主测进程也须前后检查配置、状态、列表和完整有序投影。诊断只能证明机制，不能补齐原版的提交证据。Check stock inventories before and after timing. Diagnostics cannot repair missing evidence in a stock run.

B/feasible1 顺序 0,128,128,0,1,16,16,1。B/diag3 反向 128,0,0,128,16,1,1,16。每进程 35 轮四种盘点，退出码均 0。B/rmap2 和 B/map3 另做相反顺序的路径重映射。All 20 PIDs distinct. Source of truth is frames.gz, launch.json, identity.json, initial.toml, end.toml, steady.json, stop.json, exit.json, split server.log/service.out and audit4/{rows,responses}.tsv for inventory arms. B/v4.outer records replay.

- Search 1,000 行，563,139 B，cursor 9，初版 10，预写 99 后 12，noop 仍 12，改 100 后 13。Ordered result digest (live.encode, SHA-256) `c2aeda36e3b25b71fbd5c79e34406713511e91c09418c033bf735670fba582eb`. First four aleph/tools rows may permute across processes from [HashMap values](../../../src/capability/special.rs#L1001). 保留原序和逐行摘要，跨进程仅此四项按 ID 一一比对完整行，进程内顺序固定。All other common rows retain exact relative order. No sorting of frames or dropping fields. Reject unexplained drift, changed visibility, missing rows or mixed generations.
- 每次创建、重复拒绝、删除、重试、并发创建与撤回后立即核对集合。重映射同 ID 新路径，读回 14→16，禁用启动失败。成员降权后 list/create 均 −32000，两种发现均空，再停用。Zero received a later publication. Verify exact set, rejection and recovery, new path, member denial and deactivation. A single 1-instance stock run saw 15→17. Intermediate generations are unknown. Never infer a fixed step for live Channel churn.
- [确认链 / Publication](../../../src/gateway/channel_registry/publication.rs#L136) requires the same mount and applied ≥ target. 10 个诊断进程，80 笔成功写、8 笔覆盖更早目标，含 PID 53561 的 141→143。Target and published coverage precede observed success and response. 12 个操作失败有拒绝，30 笔 Search patch 均绕开 Channel 等待。Failures include duplicate and disabled start. Controlled mount replacement, timeout, stale candidate, revocation and retry remain separate tests. RPC overlap proves only client overlap.
- 首次合流日志 B/diag2、diagmap 有 JSON 交错，整组弃作证据，保留 v1.outer。分流后 v2 发现 connect 二次编码，v3 混淆降权前成功和降权后拒绝，v4 对同批原始记录分边界验证。No calibration data were recovered or reused. 首轮 Core 并行、默认栈和旧网络 QA 均有基线失败，见 B/regression-A、first-failures、qa/A/legacy。No all-green baseline is claimed.

诊断描述值 / Descriptive diagnostics only (B/v4/diagnostic.tsv). 35 × 2 per row, 每帧重建 42,009 次分配或重分配、4,859,300 B 申请量。All 350 diagnostic Search inventory frames including remap runs agree. Requested bytes differ from RSS. Build overlap precludes performance inference. The 16 steady-to-stop inventory intervals had zero swapout counter growth. Stock steady RSS snapshots ranged from 105,072 to 136,976 KiB and cumulative CPU from 0.52 to 0.71 s. These are neither peak nor per-request measurements. Columns are independent medians in µs. Never sum or extrapolate them to client tails.

| 实例 / Count | 重建 CPU / Rebuild | 编码 CPU / Encode | 树析构 CPU / Tree | 响应析构 CPU / Response | 外层墙钟 / Outer wall |
|---:|---:|---:|---:|---:|---:|
| 0 | 878.792 | 493.334 | 479.979 | 508.833 | 2356.021 |
| 128 | 890.417 | 488.229 | 476.563 | 506.687 | 2364.875 |
| 1 | 913.104 | 506.229 | 491.812 | 511.604 | 2439.291 |
| 16 | 877.917 | 487.729 | 472.229 | 489.209 | 2354.812 |

### 读路径、角色和等价性 / Read path, scope and equality

[请求域 / Scope](../../../src/gateway/handlers/capabilities.rs#L23) 仅设置 namespace，其他字段取默认值。四条连接逐条要求 authorized=true、role=operator、同一可见域、无额外 facet。每进程在测量窗口外逐连接分别请求全量、Search、Channel 和 list，验证有序结果及角色。计时窗口每轮由连接 0 发起一写，连接 1、2、3 各发单次 Search 过滤读，调用者身份不轮换。B/scope 在 0,128,128,0 四个新原版进程的 16 条连接上交叉复验。全量 594,391 / 675,689 B，Channel 140 / 81,437 B，list 358 / 44,667 B，Search 均 563,139 B。Each socket saw the same four inventories within its process. Keep Member tests outside timed roles.

[遍历 / Registry scan](../../../src/capability/provider_registry.rs#L422) 在同一个读锁下枚举 entries.values()，由 [受众和作用域 / Audience and scope](../../../src/capability/zahir_facade.rs#L2031) 逐条筛选，[命名空间 / Namespace](../../../src/capability/backend.rs#L68) 不匹配时排除。P1 增加 128 个受检查实例，主读结果不变。此差异可能很小，未证明影响尾延迟。全目录仅做路径对照，不能替换指定主读。Additional resident entries reach the scan even though the output is constant. No effect size is assumed. The two states test reproducibility under different resident catalogs, not a contrast in payload size.

冻结请求、ID、响应和测试 trace 时逐字节校验原始完整信封，含键序、转义、类型、null 和同级 trace。实服另存未经修改的帧和哈希，逐条验证随机 trace 格式、父子关系与来源，按独立对照用该帧实际 trace 构造预期完整字节。不能删除 trace、排序或用结果摘要代替完整字节校验。Use fixed-context bytes for exact equivalence. For live frames keep every byte and independently validate generated trace fields. A result digest alone proves only inventory equality.

[Search 发布 / Live apply](../../../src/search/handle.rs#L394) 经 replace_owned_resources 在 provider_registry.rs:338–377 checked_add 后给新增行统一写 descriptor.revision，并在释放锁前提交绑定。上述 map_entries 读同一张表，随后 [输出行版本 / Wire revision](../../../src/gateway/handlers/capabilities.rs#L184) 使用 descriptor.revision.0。special.rs 的游标属于另一捕获域。No inference uses that cursor as the resource clock. Require proof that each live change really replaces all 1,000 rows. Audit end-state configuration, receipts, persisted input, controlled transitions and the anchor span. Any unobservable premise blocks timing eligibility.

## 从请求还原完整历史 / Reconstruct the whole history

**提案 r9-v1 / Proposed, independent from old replay.** 第八轮遇非相邻即停。本轮只允许经下述证明的非相邻读，无法唯一归属仍停。B/counterexample.json 记录 aaL-4-0-A 的 423 帧回放所定位的三读 10043/10044/10045。第 10 轮观测 21，旧预期 22/23。第 9 写晚发 809.631 ms，实际起至完成 235.855 ms。历史记录没有独立发完证据，不能从必要界限 [21,23] 单独恢复身份。**证据不足**，仅当第 10 写确证为 23 且中间逐代归属唯一时才可称 k=−2。Keep the original replay unchanged. The historical ninth write was late, with a shorter measured in-flight interval. The bounds alone prove neither violation nor validity. The old sample remains indeterminate.

1. 身份隔离。同一启动 UUID、二进制哈希、PID、角色世代、连接、请求 ID 和单调时钟域内，预先生成计划表和每连接发送队列。记录请求与原始响应、完整版本向量、字节数、SHA-256、计划、开始调用 send、send 返回、接收、解析完成、积压深度、退出和资源。唯一接收者按 ID 关联，禁止等上轮完成。Reject duplicate keys/IDs, missing frames, mismatched clocks, early writers, role or process changes. 同一客户端进程 monotonic_ns，记录分辨率，用向外扩一刻度的边界，只对分离区间建严格先后。Equal or overlapping intervals add no real-time edge. No client/server clock subtraction or RTT-based clock correction.
2. 确认后预写 99 的完整读作为批次 0，含全 1,000 行，另在所有请求完成后做末次核验，计时内不加请求。预热阶段也完整建账。用单写连接发送次序、[同步分发 / Inline dispatch](../../../src/gateway/server/connection/mod.rs#L1536)、[例外 / Exceptions](../../../src/gateway/server/connection/off_loop.rs)、同次服务回执和前后读证明先后。Verify the exact frame bytes, unique paths, intended values, live Search receipt and one effective full delta per alternating write. Prove each path from persisted configuration through live apply to [atomic revision assignment](../../../src/capability/provider_registry.rs#L338). 每个有效全变必推进至少一次且仅一个批次，末版减锚版恰等成功有效写数时，结合单调无回绕和不重启证明窗口无额外版本。Only under these proven premises may the consecutive versions be assigned by induction. If any premise (including external writers, reload, retry, gaps or a rolled-back receipt) is unresolved, require same-run independent disambiguation or stop. Neither ACK order, diff.old_value, cursor, alternating content nor round number is an identity. No-op and failed operations need before/after evidence of no advance. Separate real persisted-but-failed refresh or withdrawal from a failed transaction. No guessing through gaps.
3. 多写、跳号和混合增量用通用模型。对每笔操作枚举符合发送、实际提交、发布、授权、可见和确认边的候选批次。成功且确证可见的写在后发读之前，读解析完成后才开始的写在该读之后。每个读仅能落在某个已发布完整快照和下一次可见更新之间。Require a matching ordered ID sequence and exact descriptor/status/schema/ownership digest, including unchanged old revisions and every changed row. 不能从不暴露的配置值反推提交。Place reads in one global acyclic history including per-socket FIFO where proven, real-time read-after-read edges, write-after-read, revocation and whole-batch visibility. Multiple topological orders may differ only in irrelevant ties. Preserve witnesses for assignments and exclusions. 主测单写可按序归纳、约束传播，异写用有界精确搜索。超出计算预算归证据不足。Never enumerate arbitrary integers as if they were commits.
4. 已有可靠证据相互矛盾或所有完备历史无解即明确违规，保留最小冲突边或行，立即停止。缺失证据、未知写、未封闭边界或不同可行历史给出不同必要归属即证据不足。其余须有合法见证且所有可行历史对必要提交顺序、授权、归属和 k 一致才判唯一可证。Contradiction, ambiguity and unique attribution are distinct results. A legal multi-round backlog has an explicit witness. Data loss always invalidates the group. No retry for correctness, missing support or unknown versions.
5. k = observed effective commit ordinal − associated write's actual effective commit ordinal. 计划关联固定，逐个 k 报频数、积压请求和跨越批数，k=−1 前批，0 本批，低于 −1 更早，高于 0 后继。No re-pairing. Test-first after plan confirmation. 对照独立小历史全排列，覆盖合法多轮、后继、同值异代、乱序 ACK、确认后旧读、未来、混批、漏行、多写碰撞、失败恢复、重复事件、全局无解、跳号和重启。Then controlled delays and natural A. Exercise every task §3/§4 mutation including byte order, trace, voice, nonce and log integrity. No diagnostic PID may fill a blank in another run.

## 独立试点、共同支持和校准 / Independent pilot, support and A/A

所有阈值是待批风险预算，未用候选结果选参。No candidate has been measured. Freeze source hashes, Python 3.14.2, seed, process manifests, raw layout, clock checks and all gates before formal sampling. 正式测量前结束所有构建。四条连接固定同一授权，一写三读，Search namespace，千项全变 100/101 交替。每条件新 A 预热 5 次、测 30 写取实际耗时中位 T。Use integer ns, average the two center values for even medians, round scheduled offsets to nearest ns ties to even. Interval max(3T,80 ms). Offset vector in percent [−10,5,40,85,96,99,100,102,110,150], index (round + [0,3,7][reader]) mod 10, zero-based. 预留提前读空间，预热与正式轮连续排程，按计划轮切片。Never move arrivals using completion or candidate times. Record every late launch (>1 ms separately), error, timeout, miss, overlap and backlog. Primary latency runs from send invocation through full parse. Report planned-to-parse too. 同步偏移全零，无写保持读时间表。Separate synchronous, read-only, controlled and adjacent RPC controls.

试点每条件另取 2 个全新 A，每进程 5 轮预热、400 轮正式，含 1,200 次正式读。资格核验和首尾锚点均在到达计划外，若需在窗口内添加观察请求则暂停重审，先成对量化开销。Pilot runs cannot enter calibration. Each formal process also has 5 warm-up and 400 measured rounds. Reject a lost or timed-out call, missing post-drain anchor, bad log, protocol error or incomplete validation. 保留自然分布全部读。

| 构成 / Distribution | 冻结算法 / Frozen rule |
|---|---|
| 自然 / Natural | 每读等权，包含任意跨轮。All reads, no trimming. |
| 相邻各半 / Adjacent | k=−1 和 0 各 0.5，仅为固定敏感性。Both mandatory. |
| 全层 / All strata | 每条件按两次独立试点合并频数冻结，每个实际 k 自成一层，权重 count/2400。Both pilot processes must support the union. No collapsing, imputation or zero weight. A new k after freeze stops retention. |

每条件内所有进程、各构成使用同一冻结权重。分别报告每个 k。自然及以上两种固定口径在完整、前 200 和后 200 内，每个所需层每进程每半至少 30 条，完整至少 60，按正式窗口核验。前 100 仅描述，有缺层则标未知。两半均过 30 可防止单条主导一层，并不保证 p99 精确。Require effective sample size 1/Σ(w²/n) ≥ 400 per half and ≥ 800 full for each fixed mix, ensuring at least two thirds of nominal information by this weight diagnostic. This does not imply independent requests. 缺稀疏层即停，试点未出现但后续出现的新层也停。Estimate quantiles as the smallest time with weighted empirical CDF ≥ q. Use exact rational mass. Natural single-process quantiles use nearest rank. Never average quantiles. 分层 p99 样本稀疏时不单独声称稳定。

每阶段按对交替 P0→P1 和 P1→P0，物理先后奇数对 A₁→A₂，偶数反向，标签固定。所有阶段使用全新进程和启动身份，禁跨组复用。每条件先 5 对 A/A。Each endpoint = condition × p95 or p99 × composition. For A/A define r=A₂/A₁ within a process pair on each slice. 每一格同时要求以下规则。

- 400、前 200、后 200 各自 median(|r−1|) ≤ 0.05，至少 4/5 对 |r−1| ≤ 0.10。固定分母 A₁，对偏离 1 的两个方向使用同一绝对差门槛，不要求方向胜出。Budget half of the 10% minimum effect for typical noise, tolerate at most one pair outside the whole effect. Freeze full-window noise by endpoint.
- 各格前 200 与 400 的配对中位比差、前后半中位比差均 ≤ 0.05。另查每个标签各五进程的 median(|Q后半/Q前半−1|) ≤ 0.10，防止两臂一起漂移。No direction test on identical binaries. Report first 100 descriptively, all per-process tails, pair ratios, range and pooled quantiles. These small-sample screens do not certify equivalence.
- 到达偏差、积压和构成全量展示。计划口径与实际口径、两种固定构成与自然构成若推翻收益方向则不保留。Record per-stage CPU load, priority, RSS, pressure and swap counters. 发现 cargo/rustc 实际编译竞争、换出页增长、系统严重内存压力或进程配置不匹配，保留整对，先审数据完整性，再整对重跑至多两次。Tool version probes alone do not count as compilation. At exhaustion stop. Missing pressure or identity evidence stops qualification. Never drop slow calls. 预先验证无计时窗口内外部观察开销漂移。

### 评审后的补充门槛 / Review decisions for approval

- 到达可比性按每对完整正式读核对。迟发量为实际发起减计划发起，超过 1 ms 的比例按全部 1,200 读计算。每条件至少 4/5 对（20 对时 16/20）两臂迟发率差 ≤5 个百分点且迟发 p95 差的绝对值 ≤1 ms，两项必须同对满足。否则停判，不能以自然积压重跑。1 ms 沿用任务观测单位，5 个百分点约束两臂相差不超过一段 p95 尾部的样本量，均为待批容差。绝对迟发率仍报告，不能据对称迟发宣称按时到达。Apply the same full-window disparity veto to calibration, screening, formal, noise recheck and replication. Report both clocks. Any E/A endpoint with full-window planned median ratio ≥1 despite actual improvement blocks retention. No sign requirement for A/A.
- 每进程 1,200 读的最近秩 p99 是第 1,188 小，仅余 12 个更高秩。两尾使用相同 5% 预算，若波动过大则停止。两批合格噪声均 ≤5% 时，任务公式的有效改善门槛恒为 10%。另报逐对留一噪声范围和相同配对索引的重采样区间。No equivalence claim from a wide interval covering 1. Five pairs provide a screen only. Report leave-one-out range and bootstrap uncertainty for the noise median. Neither substitutes for the specified gates.
- 只准一个候选 E 一次初筛，初筛不宣称收益。每个条件内比较 E/A，不能用 P1/P0 或单个条件代替四项改善。Only one screen may be requested. Strict per-k support remains mandatory. A 150% T offset precedes the next scheduled write at ≥300% T. Unknown backlog incidence must be measured, never assumed.
- 协议和统计两路独立审阅各提出五项问题。对协议审阅的阻断意见，补做 16 条连接的交叉实证并确认读侧遍历路径。保留原任务的主指标，拒绝改测全目录。Both reviews and itemized resolutions are archived in B/approval/{protocol,statistics}.md and their respective *-disposition.md files. Reviewer reservations about tail precision, sparse strata and external validity remain limits on inference.

只有所有格均通过才会另请 E 审批。**未来约束，未授权 / Future constraints, not authorized.** 保留任务 §5 全部要求，初筛 5 对、正式 20 对、独立复测噪声 5 对、复测 5 对。第二噪声组用相同 A/A 规则，任一失败即停。Wins require r<0.99, ties [0.99,1.01], minimum 4/5, 16/20, 4/5 respectively for E/A. Formal and replication must each meet 1−median(r) ≥ max(0.10,2×first noise,2×second noise), paired bootstrap upper 95% bound <1, median r<1 for both halves, 200 and 400 and |median r₂₀₀−median r₄₀₀|≤0.05. 每阶段重置 Python Random(20261215)，P0 后 P1 各抽 10,000 次独立进程对索引，条件内共享，最近秩 2.5%/97.5%。过程对是推断单位。Median regression ≤5% for write p95, unit service CPU, peak RSS, sync reads and each adjacent and small method tail. Byte/authorization/lifecycle failures veto immediately. No B/C/D, lock, cache, dependency, transaction or policy changes.

## 执行原则 / Decisions informed by the principles

| 原则 / Principles | 具体取舍 / Consequence |
|---|---|
| Outcome oriented execution, Experience first, Explain the number | 用单读四尾、原始分母和双时钟。Use four user-facing tails and both arrival clocks. |
| Attack the premise, Exhaust the design space, Redesign from first principles | 用 0/128、1/16 和 A 反证。Compare distinct service states and stopping. |
| Foundational thinking, Model the domain, Type system discipline | 区分版本、提交、确认、授权代和不可判。Keep identities and verdicts distinct. |
| Boundary discipline, Separate before serializing shared state, Subtract before you add | 保持 Rust Core、锁序、事务和授权。Preserve ownership, lock order and transactions. |
| Prove it works, Test behavior not implementation, Fix root causes | 实服、日志分流和跨轮反例。Validate real responses and split log streams. |
| Build the lever, Encode lessons in structure, Make operations idempotent | 独立历史枚举、不可覆盖的运行目录和负例。Use independent oracles and immutable runs. |
| Sequence verifiable units, Never block on the human, Laziness protocol | 先完成授权调查，分阶段停止。Finish authorized evidence before each gate. |
| Guard the context window, Minimize reader load, Migrate callers then delete legacy APIs | 摘要链接原始证据，新入口保留旧回放。Reference raw evidence and preserve old replay. |

实现者可选择内部文件布局和求解器，需经独立穷举结果验证。Builder discretion covers file layout and solver implementation only. Gates, workload and observable semantics require explicit review before change.
