# Gateway 公共响应与读尾延迟 / Gateway responses and read latency

2026-12-15 · [设计 / Design](../specs/2026-12-15-zahir-gateway-response-design.md) · [实施计划 / Plan](../plans/2026-12-15-zahir-gateway-response.md) · [回放 / Replay](../../../scripts/zahir_gateway_response/replay.py)

**保留 A。** 优化实服确实为千行成功结果再次申请了 42,009 次内存。两种约定挂载都未通过实服等价性检查。按计划 T2 停止，E 未编写、未编译、未计时。没有 E 的差异文件、二进制或撤回动作。四个收益均未知，不能填零。本文的“最终版”指 A 加测试、工具和文档。

**Keep A.** The optimized service made 42,009 allocation requests rebuilding a thousand-row success. Neither specified mount qualified. T2 stopped the experiment before writing, compiling or measuring E. No E diff, binary or rollback exists. All four effects remain unknown. The final tree adds tests, tools and documentation to A.

原版二进制 SHA-256 为 `d2954f2b26b1892586558b2b64472a247cbb1991fa28e0e17e59fd630be7b056`，诊断版为 `a3cd820a86baffd93908958660996ef8b265bb314c9ab7e0078fda1c8cff5ee2`。macOS 27.2.1，大小写不敏感 APFS，M3 Max 14 核，36 GiB。Rust 1.99.1，锁定 release，优化 3，64 个代码生成单元，无增量，8 个构建任务。实服 Tokio 8 线程，栈设置 256 MiB。见 L/env/{host,tree} 和 L/baseline/build.err。 / The first digest identifies stock A, the second the diagnostic build. The case-insensitive APFS host used 14 cores and 36 GiB. Both builds used locked release dependencies, optimization level 3, 64 codegen units, no incremental compilation and eight jobs. Server runs set eight Tokio workers and 256 MiB stacks.

## 判据与反例 / Admission and counterexample

[历史默认夹具](../../../scripts/zahir_staggered/plain.patch)只在进程未装配时创建默认宿主。[额外夹具](../../../src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs)使用空工具注册表、已启动的 Memory、Browser、Voice 和 Sandbox，关闭诊断。两者都没有生产 Channel 实例发布者。额外夹具检查了浏览器行在缺失、可见、错误命名空间、Member 和关闭时的 0/1/0/0/0 变化。

The [default fixture](../../../scripts/zahir_staggered/plain.patch) lazily mounts the default host once per process. The [extra fixture](../../../src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs) adds an empty tool registry, running Memory, Browser, Voice and Sandbox with diagnostics off. Neither mounts the production Channel publisher. Browser visibility in the extra fixture goes 0/1/0/0/0 across absent, visible, wrong namespace, Member and closed states.

1. [启动](../../../src/bin/aleph-server/commands/start/mod.rs#L3557)连接设置与 Channel 发布。[同一宿主](../../../src/capability/projection_host.rs#L1045)的发布路径即使实例为空也在[发布类型](../../../src/capability/projection_host.rs#L584)后[插入服务行](../../../src/capability/projection_host.rs#L586)。生产还装配工具、LLM、Gateway 和其他来源。关掉诊断无法撤销这些绑定。
   Startup connects settings and publication. The same host inserts the service row even for zero instances. Production also mounts tools, LLM, Gateway and other sources. Disabling diagnostics cannot undo these bindings.
2. [配置补丁](../../../src/config/patcher.rs#L840)仅在非 dry_run 的通道定向写入时捕获发布凭据。[Boot 返回 None](../../../src/gateway/channel_registry/publication.rs#L45)，[确认路径](../../../src/gateway/channel_registry/publication.rs#L346)在没有目标时不等待。删掉挂载会失去这些通道写入的发布确认。过滤响应或另接宿主也不能证明原始授权、来源和确认仍一致。Search 过滤跳过 Channel 等待，不代表宿主相同。
   Only non-dry-run channel-targeted patches capture these publication receipts. Boot yields no target, which skips the acknowledgment wait. Removing the binding loses confirmation. Filtering rows or substituting another host cannot establish identical sources, authority and receipts. Search bypasses that wait even on a different host.
3. 实服 P 的 PID 81714 和 81732 分别关闭和打开诊断。两份 Operator 完整响应各有 1,040 行，零实例仍有 aleph/gateway/channels（从零起第 1019 行）和 19 个类型。cursor 为 9，Search 初始版本为 10。[检查器](../../../scripts/zahir_gateway_response/mounts.py)只实现可复核的否决证据，删掉这一行不会自动得到准入。
   Production P with diagnostics off and on returned 1,040 Operator rows in each process. Both contained the service at zero-based index 1019 plus 19 types with zero instances. Cursor 9 differs from initial Search version 10. The checker records a sufficient reason to stop. Removing that witness would not establish equivalence.

两份 proof.json 使用同一对生产进程。夹具标签指向源码断言。回放先用 L/history/reading.tsv 核对 X/delivery/source 中的六份冻结文件，再检查夹具构造入口和直接挂载调用。该检查只适用于所核实的源码版本，不能自动排除其他版本的间接装配。按 T2 未生成 fixture.patch、default.patch 或 extra.patch。 / Both proofs reuse the same production controls. Fixture names identify source assertions. Replay checks six frozen source files against the original inventory, then checks constructor and direct registration markers. This is revision-specific and cannot rule out indirect assembly in other versions. T2 stopped before any of the three assembly patches.

## 研究结果 / Findings

### 1–3. 重建、成本和所有权 / Reconstruction, cost and ownership

[分发出口](../../../src/gateway/server/connection/dispatch.rs#L965)在中间件返回后对响应借用执行 `serde_json::to_value(&response)`。serde_json 1.0.154 的 Value 序列化递归访问数组、对象和字符串，响应原树仍在。实际启用 alloc、default、float_roundtrip、raw_value、std。未启用 preserve_order 和 arbitrary_precision。对象按 BTreeMap 键序编码。

After middleware the dispatcher borrows the response and serializes it to a second Value. Arrays, objects and strings are visited recursively while the original survives. The active serde_json features above yield BTreeMap key order. The [isolated patch](../../../scripts/zahir_gateway_response/diagnostic.patch) matches all three instrumented source files byte for byte.

下表来自 X/tables/processes/shapeLD.tsv，单位为字节及微秒。每格预热 5 次再取 30 次中位数。调用计入 alloc、alloc_zeroed、realloc，字节是请求量，非存活量。CPU 按执行线程计，外层墙钟从重建前到释放两棵树后，不含打印、发送和客户端解析。各列分别取中位数。

The diagnostic service used five warmups and 30 observations per row. Bytes count requested allocation sizes including reallocations. CPU uses the executing thread. Outer elapsed time ends after both drops, before logging, sending or parsing. Columns have separate medians.

| 载荷 / Payload | 帧 B / Frame | 重建次数 / Calls | 申请 B / Requested | 重建 CPU µs | 编码 CPU µs | 新树释放 CPU µs / Copy drop | 原响应释放 CPU µs / Original drop | 外层 µs / Outer |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 空 / Empty | 140 | 8 | 1,300 | 1.50 | 1.67 | 0.42 | 0.33 | 5.58 |
| 1 | 702 | 51 | 6,158 | 3.15 | 2.81 | 1.17 | 1.08 | 9.83 |
| 100 | 56,439 | 4,209 | 487,100 | 100.98 | 46.15 | 45.44 | 47.35 | 245.17 |
| 1,000 | 563,139 | 42,009 | 4,859,300 | 907.02 | 443.06 | 457.96 | 493.15 | 2,325.33 |
| 完整目录 / Full | 594,391 | 44,557 | 5,175,204 | 980.40 | 503.10 | 505.48 | 540.79 | 2,542.29 |
| 未知方法 / Unknown method | 165 | 9 | 1,320 | 2.25 | 1.81 | 0.50 | 0.29 | 6.46 |
| health | 177 | 10 | 1,336 | 1.79 | 2.08 | 0.50 | 0.42 | 6.33 |

各阶段 CPU 取自 X/tables/processes/shapeLD.tsv 的 cpu_ns，外层及 X/tables/exit.json 的各段与余量均为墙钟。千行另有插入 traceparent 1 次、11 B 和编码 14 次、2,097,024 B。复制树和原响应分别释放 42,011 与 42,005 次。X/tables/exit.json 用每次外层减同次各段再取中位数，千行未解释 0.542 µs。取 5 进程、各 5+100 固定千行的进程中位数之中位数，有头重建与外层为 0.802 和 2.126 ms，无头为 0.797 和 2.118 ms。夹具准备在计时外。转移所有权理论上能省去重复遍历与一份树的释放，编码和最终释放仍需要。没有 E 数据证明无隐藏克隆、成本转移或延后析构。

Per-phase CPU uses shapeLD.tsv cpu_ns. Outer times, exit.json phases and residuals use elapsed time. At 1,000 rows header insertion requested another 11 B once and encoding requested 2,097,024 B in 14 calls. Drops freed 42,011 and 42,005 allocations. The median per-request outer residual was 0.542 µs. With five processes and 5+100 fixed samples each, median process medians for reconstruction and outer time were 0.802/2.126 ms with a header and 0.797/2.118 ms without. Setup stayed outside timing. A move might remove traversal and one drop. Encoding and final cleanup remain. Hidden copies or displaced work under E are untested.

### 4–5. 字节、入口及例外 / Bytes, ingress and exceptions

[协议](../../../src/gateway/protocol.rs#L123)保留 id，缺失与显式 null 在响应均为 null。result 和 error 只在 None 时省略。固定头、有限数字的 71 组 A 样本覆盖十种 ID 状态，每种包括四类成功、带 data 错误、双字段、无字段，另有千行。独立校验器按 UTF-8 比较原始串和长度。11 种变异覆盖顺序、字段、null、ID 类型、幂等 ID、trace 位置、缺行、批次、data、优先级、陈旧令牌伪成功。预算另测差一。变异只验证检查器能检出差异。A/E 字节等价未知。

The protocol emits null IDs for missing and explicit null and only omits absent result or error. The 71 fixed A cases use ten ID states, four successes and three error or nonstandard combinations per ID, plus a large list. An independent UTF-8 oracle checks byte order and length. Eleven mutations target order, fields, nulls, ID type, replay correlation, trace position, dropped rows, batches, error data, precedence and a forged stale success. Voice limits have separate off-by-one tests. These test the oracle. A/E equivalence is unknown.

- [经典 WS](../../../src/gateway/server/connection/mod.rs#L1544)、[Web v1](../../../src/gateway/server/connection/web_v1.rs#L1161) 和 [IPC](../../../src/gateway/server/connection/local_ipc.rs#L514) 按各自的准入规则进入 [RpcExecutor](../../../src/gateway/server/connection/rpc.rs#L298)。普通 Proceed 经过分发，编码后仍可能解析、检查部分回执并发往连接。内部 to_vec、握手、事件、解析拒绝和 Member 提前拒绝不走相同出口。
  Classic WS, Web v1 and IPC have distinct admission rules. Ordinary Proceed reaches dispatch. Further parsing, partial-receipt checks and transport can follow encoding. Internal serialization, handshakes, events, parse rejection and early Member denial have different paths.
- [幂等](../../../src/gateway/server/connection/rpc.rs#L338)等待最多 30 秒，命中后仍复核当前授权。[目录](../../../src/gateway/server/connection/rpc/directory.rs#L4)会重新分发和投影。PID 43901 上 Web v1 创建 roster 首次 id 2 返回 156 B 带头，id 3 回放同结果 84 B 无头，id 4 同键异参 115 B 无头且 -32602。非法目录键也为 -32602。超时、取消和重试没有独立 E 对照。
  Idempotency waits up to 30 s and revalidates authority. Directory replay can redispatch and project. On PID 43901 the roster success was 156 B with trace, its hit 84 B without trace and its changed-input conflict 115 B without trace, code -32602. Invalid directory keys also gave -32602. No E comparison exists for timeout, cancellation or retry.
- [trace](../../../src/gateway/trace_context.rs#L58)有效时续用 trace ID 并换 span，无效时新建根。describe 把 params 中额外 traceparent 当作未知字段，-32602 仍有同级头。没有删头比较。经典 WS 语音拒绝 -32008。[voice](../../../src/gateway/handlers/voice_turn.rs#L98)在按字节计费前预留头，固定样本预留 72 B。Web v1 真实响应 1,048,575 和 1,048,576 B 成功，再多一字节返回 189 B 的 -32602。IPC 帧上限另为 8 MiB。
  A valid trace retains the trace ID and changes the span. Invalid input creates a root. Strict describe rejects the extra parameter yet still emits a sibling trace. Classic voice denial gave -32008. Voice reserves the sibling before byte accounting, 72 B in the fixture. Web v1 accepted the limit and one byte below. One byte above returned a 189 B error. IPC has an independent 8 MiB frame ceiling.
- [回退](../../../src/gateway/server/connection/dispatch.rs#L965)依次是 Value::Null 和空串。具体响应由字符串键、有效 JSON 值与协议标量组成，编码目标为内存字符串。常规输入没有任意可失败的 Serialize 实现或可失败 I/O，未触发这两项兜底。内存耗尽或栈溢出不能当作可恢复序列化错误。
  Fallbacks remain Value::Null and an empty string. The concrete types use string keys, valid JSON values and protocol scalars with an in-memory output. Neither fallback fired. Resource exhaustion is not a recoverable serialization error.

同一连接还有直接序列化路径。下表行号相对 src/gateway/server/connection。wire.patch 把测试内嵌在 dispatch.rs 和 handlers/voice_turn.rs，以访问私有实现。未新增计划中暂定的 response_tests.rs。 / Direct serialization also occurs on the same connections. Paths below are relative to src/gateway/server/connection. Wire tests live inside dispatch and the voice handler to reach private functions, without a separate response_tests.rs.

| 路径 / Path | 场景 / Case |
|---|---|
| dispatch.rs:956,965,972 | 中间件、转 Value、最终编码 / Middleware, conversion, encoding |
| acknowledged_effects.rs:143,171 | 直接成功回包 / Direct success |
| rpc.rs:201,332–396 | 拥塞、命中及等待 / Congestion, cached and joined outcomes |
| off_loop.rs:96,111 | 饱和或内部错误 / Saturation or internal failure |
| mod.rs:2113 | 解析失败 / Parse error |
| web_v1.rs:1392 | 超限替代帧 / Oversize fallback |

### 6–10. 读尾与归因 / Tails and attribution

默认 p95、默认 p99、额外 p95、额外 p99 的 A/E 比较均缺失。没有初筛、正式或复测进程对，无胜平负、效应区间、同步对照或 5% 回退判定。设计中的 400 轮、5/20/5 对、各项 4/16/4 胜、10,000 次配对重采样及改善下限均未启用。下表只描述 P，计时到收到完整帧并解析。单位 ms。

All four A/E endpoints are unavailable. There are no candidate pairs, wins, intervals, synchronous comparisons or 5% guardrail decisions. The designed 400 rounds, 5/20/5 pairs, 4/16/4 wins per endpoint, 10,000 paired resamples and minimum improvement rule were never activated. Only P is described below. Client time ends after the full frame is parsed. Units are ms.

| P 情形 / Condition | 读取 / Reads | p50 | p95 | p99 |
|---|---:|---:|---:|---:|
| 实际发起 / Actual | 2,400 | 6.887 | 9.943 | 12.638 |
| 计划发起 / Planned | 2,400 | 7.882 | 11.278 | 15.488 |
| 旧批 / Old | 1,428 | 6.892 | 9.768 | 11.836 |
| 新批 / New | 972 | 6.865 | 10.025 | 13.576 |
| 各半加权 / Reweighted 50/50 | 同组 / Same | 6.887 | 9.970 | 12.772 |
| 无写单读 / Idle, one reader | 1,000 | 6.822 | 8.005 | 9.268 |

写入组分位数合并八个进程，仅供描述。以观测版本减初始版本和轮次，差为 0 或 1 分别计入旧批和新批。谁能读到新版取决于到达和提交时序，无法用两组差值推断版本造成的延迟。逐进程数据见 X/tables/processes/{runs,weighted}.tsv。 / The write-load quantiles pool eight processes. Observed version minus starting version and round index yields 0 for old or 1 for new. Membership depends on timing. These descriptive groups cannot identify the effect of a version on latency. See runs.tsv and weighted.tsv for process-level results.

P 仅使用独立的早期探索登记。初始工具链代理组及首次空闲组因 cargo 活动耗尽重试，均不拼入。服务启动本身可以触发 cargo --version。改用已安装工具链、离线和新私有目录后，5+30 写入 T 为 251.471 ms，读者循环使用 T 的 −10/5/40/85/96/99/100/102/110/150%，间隔 max(3T,80 ms)。四对交替顺序，进程各 5+100 轮、一写三读。1,523 次晚于计划超过 1 ms，偏差 p95/p99 为 1.704/4.526 ms。进程 p95 范围 9.363–10.258，p99 为 10.442–13.675。合并写入 p50/p95/p99 为 256.254/291.913/335.127，进程 RSS 峰值抽样 181,856–190,384 KiB。

P used a separate exploratory registration. Initial proxy and idle groups exhausted retries due to cargo activity including startup version probes. After switching to the local offline toolchain in fresh homes, median T from 5+30 writes was 251.471 ms. The ten percentages above were scheduled with stride max(3T,80 ms). Four alternating pairs ran 5+100 rounds per process, one writer and three readers. There were 1,523 launches over 1 ms late. Lag p95/p99 reached 1.704/4.526 ms. Process p95 ranged from 9.363 to 10.258 and p99 from 10.442 to 13.675. Pooled writes took 256.254/291.913/335.127 ms at p50/p95/p99. Sampled peak RSS ranged from 181,856 to 190,384 KiB.

第五对第一臂 aaL-4-0-A 已收齐 423 帧，但第 10 轮三个向量均为 21，超出相邻批次假定的 22/23。前一写在途约 810 ms。客户端界限仍容许 [21,23]，ACK 不能定位服务端提交点。整组保留并停测，无旧读违规的充分证据。四对的描述性噪声 5.64%/7.51%，五对无写 4.25%/5.29%，均不可用于准入。不能把同进程读当作独立实验。

The first process of pair five collected 423 frames. All three round-10 vectors were 21 outside the assumed adjacent 22/23 after a roughly 810 ms in-flight write. Client bounds still allowed [21,23]. ACKs cannot locate the commit. The group remains intact. This does not establish a stale read. Descriptive noise was 5.64%/7.51% for four pairs and 4.25%/5.29% for five idle pairs. Neither qualifies. Requests within a process are correlated.

每个挂载、每个尾部的改善下限为 max(10%, 2×首次合格 A/A 噪声, 2×复测合格 A/A 噪声)。本轮没有任何合格噪声组。把四对探索性 p95 噪声加倍得到的 11.28% 不适合作未来门槛。 / Each mount and tail requires at least the maximum of 10% and twice each qualified initial and repeat A/A noise estimate. Neither calibration exists. Doubling the partial exploratory p95 noise to 11.28% does not establish a future threshold.

以下对照取相同本机工具链的 shapeLD 与 shapeLO。千行诊断和普通对照客户端中位数分别为 6.867 与 6.369 ms，单行分别为 0.669 与 0.450 ms。记录日志、分配器和调度可能共同影响差异。未估计纯插桩代价。入口、排队、唤醒、过滤、映射、合并、发送、真实等锁、CPU 暂停均缺少同请求完整服务端区间。只有出口阶段有直接计时。没有相减两端时钟、阶段分位数或按占比推断节省。无法判断构造改善是否进入读尾、写入或相邻小 RPC 是否退化。

The two conditions use local-toolchain shapeLD and shapeLO. Diagnostic and ordinary client medians were 6.867 and 6.369 ms at 1,000 rows and 0.669 and 0.450 ms at one row. Logging, allocation tracking and scheduling can all contribute. Pure instrumentation overhead is unidentified. Only exit stages have direct timing. Entry, queueing, wakeup, filtering, mapping, merge, send, actual waits and descheduling lack complete correlated spans. No cross-clock or quantile subtraction was used. Tail benefits and guardrail regressions remain unknown.

### 11–12. 发布、授权和租约 / Publication, authority and leases

X/tables/mechanism.json 来自独立历史诊断副本，每格 35 轮。两种内部挂载、千项直接应用的无变化、仅路由、单项和全量各构造 0、0、1、1,000 次。持久化在 1、100、1,000 项分别符合 0、0、2、2N，预检和持久化后应用各一次。后端有效变化提交和通知各一次。无变化和路由的后端提交及通知均为零。未变项的身份、健康、版本和租约由探针断言。诊断测试使用独立测试入口，不能拿编译参数不同的耗时比较生产版。

Isolated diagnostics ran 35 rounds per cell. At 1,000 items both internal mounts built 0, 0, 1 and 1,000 instances for unchanged, route, single and full direct changes. Persisted changes built 0, 0, 2 and 2N at N of 1, 100 and 1,000 across preflight and apply. Effective backend changes committed and notified once each. Unchanged and route-only updates had no backend commit or notification. The probe checks unchanged identity, health, version and leases. These test builds cannot establish production speed.

同名首代 BackendLease 在两个 Facade 间内部互认 35/35。持久化后刷新失败的 35 次诊断中，先前快照和三个租约有效性存在差别，前两项失效，第三项仍有效，随后恢复。这两点的外部影响未定。保留原事务、签发树、OwnerRef、作用域、两类 nonce、版本耗尽、完整预检及回滚规则。没有变更授权或发布结构。

First-generation same-name leases were accepted internally across facades in 35/35 trials. In 35 post-persistence refresh failures the prior snapshot and lease validity diverged. The first two leases became invalid, the third remained valid and recovery followed. External impact remains unknown. The issuance tree, ownership, scopes, both nonces, exhaustion, preflight, rollback and publication logic are unchanged.

[实服矩阵](../../../scripts/zahir_gateway_response/live.py)每格 35 轮。0、1、100、1,000 后端各测零实例，另测千后端配 1、16、128 实例。逐次核对有序结果、版本、摘要、cursor、命名空间与完整目录的对应子集和 channels.list。跨进程完整目录的工具顺序可不同，只要求每进程稳定。PID 28590 进行 700 次补丁、1,576 次发现及各 35 次 health、缺失方法、voice.turn.cancel、list。包括同值、等价、无关、路由、首中尾、全变、删增、启停、策略、合成凭据和失败恢复。单写一读、单写三读、双写三读均有原始帧。仅本地配置，不调用外部 Search。

Each stock cell ran 35 rounds. Zero instances covered 0, 1, 100 and 1,000 backends. The thousand-backend service also covered 1, 16 and 128 instances. The checks correlate order, versions, frame hashes, cursor, namespace subsets and list. Whole-catalog tool order can differ between processes. PID 28590 served 700 patches, 1,576 describes and 35 each of health, missing method, voice cancellation and list. Cases cover equal, equivalent, unrelated, route, first/middle/last, full, remove/add, enable, policy, synthetic keys and recovery. Raw frames include one writer with one or three readers and two writers with three readers. No external Search queries were issued.

两个同键补丁的 old_value 可能都是 101，预览先于写锁。用持久化终值判定两个不同写值的先后，异键按提交后版本排序，检查所有读向量是否属于完整前态、中间态或后态。回放保存抽取的持久化值和原始帧，不能由回包顺序推断提交时钟。PID 43901 在同一进程复核 46 次发现、20 次补丁、目录、幂等、voice 和授权。引导重放和过期票据各为 401，重绑保留合法 cookie，轮换撤销旧 cookie 和共享令牌。降权及停用生效。独立回环 PID 45679 拒绝显式无效设备。没有观测到这些正向组出现部分发布或旧授权复活。

Both same-key previews can report old value 101 because preview precedes locking. Durable final values identify the last of two distinct same-key writes. Per-row revisions order distinct-key changes. Every observed vector must match an entire before, intermediate or after state. Extracted durable values and frames support replay. Receipt order cannot timestamp commits. PID 43901 combined 46 describes and 20 patches with directory, idempotency, voice and authorization. Bootstrap reuse and expired tickets gave 401. Rebind preserved a valid cookie. Rotation revoked the old cookie and shared token. Demotion and deactivation took effect. A separate loopback PID 45679 rejected an explicit invalid device. No partial publication or restored stale authority was observed in these positive groups.

### 13–16. 取舍和可证伪性 / Decision and falsifiers

- 13. 两个挂载均未准入。保留 A。第七轮 B 的默认 p99 五胜、中位比 0.8632，固定构成仅三胜，其他三项各三胜。前轮同步 6,000 读全旧，错峰 2,282 新，实服同步 300 全旧，错峰 113 旧和 187 新。它们解释为何不能以单项或同步结果放行。 / Neither mount qualified. Keep A. Round seven B won default p99 five times at median ratio 0.8632, but only three times with fixed composition. Each other endpoint won three times. Synchronous reads were all old for 6,000 internal and 300 live observations. Staggering yielded 2,282 new internally and 113 old plus 187 new live. A single endpoint or synchronous start cannot qualify E.
- 14. 生产复杂度增量为零。维护代价在测试和离线工具。现有授权、事务和协议约束下，没有值得保留的生产差异。 / Production complexity is unchanged. Tests and replay tools add maintenance cost. There is no production delta to retain.
- 15. 反证需要同一权威、相同写后确认、绑定和完整可见域的两套真实服务，或用户另行批准两种新的生产条件。随后独立 A/A 先证明跨轮积压下的判定和双尾稳定，再验证字节与四项联合指标。 / Reconsider on two real services matching authority, receipts, bindings and visibility, or separately approved production conditions. Fresh A/A must handle backlog and establish tail stability before byte and joint comparisons.
- 16. 下轮优先定义能在生产中独立开关且不改变确认语义的挂载差异，再研究所有权。持久化重复构造、调度、原子发布依次保留为后续问题。没有服务端直接等锁、独立改变竞争窗口和逐请求去重扣除后三者共同支持，不推荐更换发布结构。 / First define independently controllable production mounts preserving acknowledgments, then revisit ownership. Keep persisted preflight, scheduling and atomic publication separate. Replacing publication needs direct waits, a controlled contention intervention and per-request deduplicated sensitivity across both mounts and tails.

[设计原则](../specs/2026-12-15-zahir-gateway-response-design.md)落实在三处。先反驳等价性再写候选，保留失败帧而不补齐第五对，把检查器和诊断从生产逻辑隔离。主会话独占写入。 / The design principles led to testing equivalence first, retaining the failed fifth pair without substitution and isolating diagnostic code. Only the parent session wrote changes.


records.validate_run 仅验证计划中带时间表的合成变异记录。实服功能帧由 matrix_replay 校验，进程启动记录由 X/ledger.py 核对。当前未采集候选时间表所需的逐请求 CPU、RSS 等字段，不能用功能数据补齐。 / records.validate_run only tests synthetic scheduled records. Functional captures use matrix_replay and command records use the ledger. Candidate telemetry such as per-request CPU and RSS cannot be reconstructed from functional frames.

## Core 和环境对照 / Core and environmental controls

起点 `9121bfd641619fd6eeb683d20d4e26bacf0f5145` 与当时本地 main、origin/main 和参考提交一致。两个 gitlink 与实际检出均一致，plugins 为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`，skills 为 `eaf2d59234501b91021bd826a0f8a941b7a94da3`。最终 Core 在 `29c3267cded3e77ec191a15d7466421c7dfa62ab` 启动验证，后续改动没有改变其构建输入。 / Main, its local origin tracking ref and the supplied baseline agreed at startup. Both submodules matched the gitlinks above. Final Core validation started at the indicated revision. Later changes left Rust sources and dependency configuration intact.

每次完整运行分流 stdout、stderr，对 stdout 单独运行 macOS 检查器。主配置为 128 MiB 栈、8 线程，随后清除两个 Rust 环境变量跑默认配置。补充运行使用同一份测试程序。下表最后一列为进程和检查器退出码。 / Each full run separated streams and ran the macOS checker on stdout. The first configuration used 128 MiB and eight threads, then both stack and thread variables were removed. Controls reused the test executables. The last column shows process and checker exits.

| X/regression | 通过 / pass | 失败 / fail | 忽略 / ignored | exits |
|---|---:|---:|---:|---|
| A/eight | 22,173 | 6 | 45 | 101 / 1 |
| A/default | SIGABRT | incomplete | unknown | 101 / 1 |
| A/serial | 22,172 | 7 | 45 | 101 / 1 |
| A/a8-full | 22,175 | 4 | 45 | 101 / 1 |
| final/eight | 22,177 | 2 | 45 | 101 / 1 |
| final/default | SIGABRT | incomplete | unknown | 101 / 1 |
| final/f1-full | 22,179 | 0 | 45 | 0 / 0 |

A 的两种配置均为 SHA-256 `b86093f0b732931af236d83f26dc9d5cce995169d82b8c7b59c857f2d7e6dcca`，最终两种配置均为 `15a351875866b3bc20d0177b46601a6db10d670098a936519030079bcb0c749d`。最终默认栈再次溢出，隔离复现且 8 MiB 通过。最终短路径、区分大小写、128 MiB 串行补充组通过 macOS 70 项，不能覆盖默认配置的失败。未调整断言、超时或忽略列表。 / Both A runs shared the first SHA-256. Both final runs shared the second. Default stack overflow recurred in isolation and passed at 8 MiB. The short-path, case-sensitive serial final control at 128 MiB passed all 70 macOS checks. Default remains red. No assertions, timeouts or ignore lists changed.

- A 在隔离源码归档中首次失败于 Seatbelt、四项依赖 Git 的工作树测试及大小写。原条件六项均重现。切换到私有用户目录、带 Git 的副本和区分大小写的 APFS 后分别通过。默认配置先记录 Seatbelt 失败，随后 `sessions_send_inside_the_harness_spawn_carries_the_requests_origin` 溢栈。隔离默认栈信号 6，8 MiB 通过。 / A failed the Seatbelt case, four Git worktree tests and case-sensitive path spelling. All six reproduced and passed their respective private-home, Git-checkout and case-sensitive controls. Default logged Seatbelt before the session send stack overflow. Isolation reproduced signal 6 and passed at 8 MiB.
- A 串行补充组的七项失败均触发 [配置保存保护](../../../src/config/save.rs#L43)。隔离的 ALEPH_HOME 恰好等于 HOME/.aleph。两种临时目录下均复现，分离后 14/14 通过。 / Seven supplemental serial failures hit the config save guard when private ALEPH_HOME equalled HOME/.aleph. Both temporary directory variants reproduced them. All 14 controls passed after separation.
- A 修正环境的八线程补充组出现 [bash_exec EOF](../../../src/builtin_tools/bash_exec.rs#L2623)、[201 行项目绑定失败](../../../src/gateway/handlers/projects_channel.rs#L1812) 及两项 [PoisonError](../../../src/projects/store.rs#L1718)。绑定失败时持有同一测试锁。四项原二进制隔离通过，首次失败的根因未知。 / Corrected eight-thread A reproduced the journal EOF, a bind failure among 201 sessions and two poisoned acquisitions of the same test lock. All four passed independently. The initial triggers remain unresolved.
- 最终八线程组的 [Unix socket 路径过长](../../../src/sandbox/proxy/netns_bridge.rs#L347) 和 `.claude/skills` 与 `.Claude/skills` 不一致，分别在短 HOME 和区分大小写的 APFS 对照中通过。 / Final eight-thread Unix socket length and case spelling failures passed short-home and case-sensitive controls.

专项结果按筛选词统计，集合有交集，不相加。A 和最终版分别通过 Capability 454、ProviderRegistry 12、Ownership 41、ProjectionHost 55、SearchHandle 12、Gateway capabilities 23、ChannelRegistry 158、Memory 23、协议 85、租约 138、幂等 21、trace 6、voice 6。旧筛选词 authorization:: 和 project_cwd 为空，改按真实模块执行连接授权 20、会话目录 6、RPC 24、中间件 24、项目 58、分发 1。另跑 provider_delta_matrix、resource_timings、discovery_matrix、mounted_contention、pass3_discovery、pass3_provider_delta 和 6 项飞书用例。历史 Memory I/O 与安装失败事件超时在本次隔离中未复现，根因仍未确定。 / Targeted sets overlap. A and final both passed the listed counts. Two empty filters were replaced by actual module paths for auth, directory, RPC, middleware, projects and dispatch. Ignored probe suites and six Feishu cases ran explicitly. Historical Memory I/O and runtime installation timeout did not recur in isolation and remain unexplained.

首次 controlled_discovery 与 controlled_pass3_discovery 返回 0 但各执行零项，误用了字节测试程序。保留原记录，强制重编后按测试名、程序哈希和执行数核验。 / Initial controlled runs returned success with zero tests, reusing the wire binary. Original logs remain. Forced rebuilds require explicit case names, binary hashes and executed counts.

第三阶段重编报 E0308。历史补丁把 fixture 改为六元组，漏改 provider_delta_matrix 的五元组解构。新增测试对四个调用实测为 6、6、6、5 并失败。仅在 [诊断补丁](../../../scripts/resource_discovery_trace_pass3.patch#L667) 补上最后一个未使用的返回值，四处均为 6。原错误保留在 X/patches/pass3/forced，兼容性差异和复测在 X/patches/pass3fix。 / Rebuilding pass three exposed E0308. The historical patch changed the fixture to a six-tuple and missed provider_delta_matrix. The new test failed with arities 6, 6, 6, 5. The patch now ignores the unused sixth value there. Original errors, the one-line compatibility difference and retest are preserved separately. 两个受控用例最终各执行一项并通过。 / Each controlled run ultimately executed and passed one case.

Clippy `--locked -p alephcore --lib --tests` 退出 0。lib 和 lib test 分别有 115、116 条警告，后者含 70 条重复。编译与功能回归重叠期间发生换出，相关耗时不用于性能估计。未验证 Linux、Windows 或线上分布。 / Clippy exited zero with 115 library warnings and 116 library-test warnings including 70 duplicates. Compilation overlapped functional checks with observed swap activity. Their times carry no performance weight. Linux, Windows and production traffic distributions remain unverified.

## 专项、工具与原始失败 / Targeted checks and failure provenance

- 两份第七轮清单和候选表重算通过。当前检出的十组补丁在独立副本执行检查并验证实际字节变化。第七轮先 plain 后 diagnostic。初次在嵌套目录运行 Git 曾返回成功但跳过文件，后设 Git 搜索上界并重做。诊断补丁复原三份 A 诊断源码。 / Both previous seals and the candidate-table replay passed. Ten patch checks used isolated copies and confirmed changed bytes. Round seven applied plain before diagnostic. Nested Git initially skipped files despite success. Rechecking with a repository search ceiling exposed actual changes. The A diagnostic patch reproduced all three source files.
- Python 各套件按第七轮、本轮、项目目录、A 实验、Provider、发现、回归检查器和两项 Channel 顺序为 32、30、21、29、17、27、5、5、3。历史批次较早跑了本轮 17 项。两个同名 Provider 模块在混合路径下发生导入冲突，分开运行通过。连线检查两项、格式和 Projection 示例 8 项通过。 / The respective Python suite counts were 32, 30, 21, 29, 17, 27, 5, 5 and 3. An earlier snapshot contained 17 round-eight tests. Separate module paths resolved a Provider test import collision. Both wiring audits, formatting and eight projection example tests passed.
- 真实服务 QA 的 Webhook、飞书、授权、实时网络开关与端口冲突、绑定和项目目录通过。[旧网络入口](../../../qa/gateway_network_access.py#L159)要求 `restart_required`，实际 `applied`，状态为 stopping。保留独立失败。 / Real Webhook, Feishu, authorization, live network toggles and port conflict, network binding and project directory tests passed. The legacy endpoint expected restart_required and received applied with state stopping. That check remains red.
- 自动审批 CC Safety Net 因 `analysis.dynamic-shell-source` 拒绝暂存脚本，未重试该操作。改用隔离 Python 夹具逐项核验签名、协议、哈希和权限。最初权限扫描误含 Seatbelt 测试文件，首批解释器缺 websockets，两项项目测试使用了可信目录以外的 Sandbox。分离私有根目录、修正解释器和签名夹具后重跑。 / CC Safety Net rejected a dynamic shell source in staging. Separate Python staging verified signatures, protocols, hashes and permissions. The first scan included test files, one interpreter lacked websockets, and two project runs resolved an untrusted Sandbox path. Private roots, the correct interpreter and signed fixtures enabled reruns.
- 综合测试 1、2、7 为脚本问题，3 缺模型注册表导致 Search 为空，4、5 验证经典连接被拒，6、8 为鉴权端断言问题。第 9 次保留了逐字节的请求响应。首次空配置缺少 backends，修正为空映射后另存 empty35。并发同键两个差异可能报告同一旧值，故同时核对最终值与版本。 / Joint attempts 1, 2 and 7 had script errors, 3 lacked model registration, 4 and 5 reached classic denials, and 6 and 8 had incorrect auth assertions. Attempt 9 preserved wire examples. The missing empty backends map was corrected in empty35. Concurrent diffs can report the same previous value, requiring durable state and version checks.
- 仅复制脚本时缺少 webhook_provider_lifecycle，首次环境启动也曾缺 D。工具开发中的变异失败和启动错误保存在 X/checks、X 根目录及 L/baseline。未删除失败组。 / Script-only relocation lacked the QA helper and an early launcher missed D. Mutation failures, harness errors and rejected groups remain in checks, the execution root and baseline.

Graphify 在 X/graph 中刷新了 59 份逐一对照的输入，产出 3,462 个节点、9,895 条边和 138 个社区。核对了 dispatch 到 dispatch_for_peer、dispatch_snapshot 到 process_request_with_context、mount_channels 到 publish_instances。图漏掉的 serve_with_context 调用依据 [调用处](../../../src/gateway/server/connection/dispatch.rs#L956) 和 [实现](../../../src/gateway/middleware/chain.rs#L76) 确认。 / Scoped Graphify used 59 byte-checked inputs, yielding 3,462 nodes, 9,895 edges and 138 communities. Source confirmed the dispatch and publication edges above and supplied the missing middleware call. No repository-wide graph claim.

## 封存与复跑 / Evidence and replay

L 为独立的 `.worktrees/zahir-gateway-response-lab`，X 为 L/execution-01。L/A-INVESTIGATION.sha256 的 632 项清单哈希为 `9519a70074321ed42c6ff2a34f8a4b4fc8bf268c3007b55a1e98d78f8e87845f`。X/INPUTS.sha256 锁定 X/RUN.sha256 和联合日志，自身哈希为 `798e9352ceb64f3bf546501c7647e8974f9867825d86d85d1aa910bef4f6c2b2`。完整清单为 X/FINAL.sha256，外部记录其哈希，避免自引用。原始数据及工具在 L/baseline、L/tools 和 X。L/history/reading.tsv 记录文件扫描，人工核实集中在影响结论的路径。X/ledger 收录有 launch.json 的命令、退出码及失败摘要，其他批次见各自脚本、标准流和状态文件。X/review 保存独立意见和处置。无需旧工作树。使用 Python 3.14.2 和 websockets 16.0 复核。

L is the portable lab and X is its execution-01 child. The investigation and replay-input seals above pin the original evidence. FINAL.sha256 covers execution evidence, tools, failure groups, tables and review, excluding build caches, worktree copies, private homes, the APFS image and itself. Its digest is supplied separately. The reading inventory records automated coverage, with manual verification focused on material paths. The ledger indexes launch records. Other jobs retain scripts, streams and status files. Use Python 3.14.2 and websockets 16.0 from a checkout containing the scripts and qa directories. The replay runs offline.

```bash
set -eu
L="${LAB:?set LAB to the absolute lab path}"
X="$L/execution-01"
NEW=$(mktemp -d)
python3 -B "$X/seal-final.py" check
sh scripts/zahir_gateway_response/check.sh --root "$X" --out "$NEW/tables"
diff -qr "$X/tables" "$NEW/tables"
python3 -B "$X/ledger.py" "$NEW/ledger"
diff -qr "$X/ledger" "$NEW/ledger"
```

新实验命令及平台限制见实施计划和 X/delivery。离线回放核对历史结果，重新测量需新目录、独立服务及重新校准。命令记录保留原路径作为来源。 / The plan and delivery folder cover new experiments and platform limits. Replay checks recorded outcomes. New measurements require fresh paths, servers and calibration. Recorded command lines preserve original locations for provenance.

## 变更统计 / Change accounting

按 X/count.py 的 Git numstat 统计。test_*.py 归测试，三个隔离补丁整份计入工具，含其内嵌测试，无重复计数。 / Git numstat counts each path once. Test modules count as tests. All three diagnostic patches, including their embedded tests, count as tools.

| 类型 / Type | 文件 / Files | 新增 / Added | 删除 / Removed | 净增 / Net |
|---|---:|---:|---:|---:|
| 生产 / Production | 0 | 0 | 0 | 0 |
| 测试 / Tests | 10 | 384 | 0 | 384 |
| 测量及补丁 / Tools and patches | 13 | 1,258 | 0 | 1,258 |
| 文档 / Docs | 5 | 749 | 0 | 749 |
