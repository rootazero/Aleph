# Gateway 成功响应与固定构成支持量 / Gateway responses and pilot support

2026-12-15 · [任务 / Brief](../prompts/2026-12-15-zahir-gateway-value-reuse.md) · [已批设计 / Approved design](../specs/2026-12-15-zahir-gateway-value-reuse-r9-design.md) · [第一阶段 / Phase one](../plans/2026-12-15-zahir-gateway-value-reuse-r9-phase1.md) · [回放 / Replay](../../../scripts/zahir_gateway_value_reuse/replay.py)

**保留原版 A。** P0 第二个试点进程的 1,200 次读取中，只有 203 次看到关联写的本批。将前一批和本批各赋一半权重，有效样本量降到 674.64，低于预先批准的 800。前后半段分别为 384 和 286.07，均低于 400。三处失败都来自同一进程。原始读数和版本归属完整，不允许以重跑、换权或补样本挽救这个条件。

**Keep A.** The second P0 pilot saw the associated commit only 203 times. Reweighting the two strata equally left insufficient effective support over the full window and both halves. All reads remain in the evidence. The failure ends eligibility before either A/A cohort. No ownership transfer (E), candidate build, screening, candidate comparison or rollback took place. E's effect on each tail, bytes, hidden copies and resource use remains unknown.

## 三项准入 / Three admission questions

1. **生产条件成立。** 全新进程用正式配置建立 0 或 128 个禁用但仍绑定、已发布的本地 Webhook 实例。反序重建、移除、同名换路径、重复创建失败后重试、并发更新、降权、停用和立即读回见下文。两者都有 Channel 服务及 19 个类型。The controlled difference is the resident instance set. Neither condition measures traffic to a live platform.
2. **新试点可判，旧记录证据不足。** 每条新读都能从同进程原始数据证明批次。受控交错覆盖 k 从 −4 到 +3。历史版本 21 保持未知。A unique batch assignment is distinct from a unique interleaving of unrelated reads. An impossible history is a violation. Ambiguity blocks inference.
3. **未准入校准。** P1 通过支持量检查，P0 未通过。两个条件、两尾、自然及两种固定构成的首轮和复测噪声、漂移、胜平负、配对区间和最终门槛均无实测值。Both noise cohorts were skipped. The two pilot processes per condition cannot stand in for five fresh pairs. The proposed floor was the maximum of 10% and twice each independently qualified noise estimate. No final E criterion was approved.

## 可复查起点 / Reproducible baseline

- 本地 main 起点 / Local baseline `15aa5d6f7e860067140fcd7d584723334064ccff`, branch `codex/zahir-gateway-value-reuse`. The only change after `e25975f62f22d07538549fd34591574212451034` was the brief. 第七轮终点、第八轮始末、同步前和提示前的祖先与双向差异见 B/start.log，旧基线之后的 MCP、模式与工具改动见 B/drift。All five are ancestors. New measurements use the current checkout.
- 主检出和任务检出 / Both checkouts matched the gitlinks for plugins `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` and skills `eaf2d59234501b91021bd826a0f8a941b7a94da3`. 设计与计划先后确认，测量注册在 `d787b0f7e86fdee74c9626b830c90a3c2159eef5`。The approved protocol and its tools are bound to that measurement commit.
- B 是持久证据根 `.worktrees/zahir-gateway-value-reuse-lab`，R 为 B/phase1-02。B/phase1-01 只含开发试验与提前生成的注册材料，未借样。B is the lab under the main checkout, R the independently registered cohort. Development evidence is separate.
- macOS 27.2.1 (26B131), arm64, 14 logical CPUs, 36 GiB, APFS 默认不区分大小写。Rust/Cargo 1.99.1, Python 3.14.2, seed 20261215. B/plain/commands.log and R/register preserve toolchain, flags, lock and source digests. `cargo build --release --locked -p alephcore --bin aleph-server -j 8`, Cargo.lock SHA-256 `70c305844d35940e8b1e367c58b77794a7ed5debff3d92c158514f1b7047b255`. serde_json 1.0.154 enabled alloc, std, default, float_roundtrip and raw_value, with preserve_order absent. 已按实际特性核对键序。
- Signed local server SHA-256 `00ade1efa79dcc7b199ffb348462854e54e7ab25d3163ac1a2898bd23826acf8`. 独立诊断 / Instrumented `c55a9db4304e2107252eafa1d61c5147bbf33adf10aa631e6baa224b919acfc4`. 私有 HOME、独立 ALEPH_HOME、临时目录、端口和签名夹具。Tokio workers 8, RUST_MIN_STACK 268435456, nice 0. Local synthetic inputs only. 每进程的 launch、manifest、config、resources、事件、原始帧与上下界均在各自目录。No external Search requests.

## 控制变量与发布 / Production controls and publication

[Rust Core 注册表 / Registry](../../../src/capability/provider_registry.rs#L422)在读锁内枚举常驻条目，[作用域过滤 / Scope filtering](../../../src/capability/zahir_facade.rs#L2031)保留同一 Operator 下的 Search 结果。P1 只扩大常驻集合。P0 也挂载 Channel 并保留同一发布者。1 和 16 个实例是辅助对照。历史 default/extra 属于内部夹具。Neither internal mounts nor toggling diagnostics qualifies as a production factor.

| 观测 / Observation | P0 | P1 |
|---|---:|---:|
| 绑定实例 / Bound instances | 0 | 128 |
| 全目录行 / Full rows | 1,040 | 1,168 |
| 初次完整帧 B / Initial full bytes | 594,391 | 675,689 |
| Search rows / initial frame B | 1,000 / 563,139 | 1,000 / 563,139 |
| 控制进程初始版本 → 预写 / Control process only | 10 → 12 | 10 → 12 |
| cursor | 9 | 9 |

B/audit4、B/scope 和 R/controls 保存完整顺序、渠道过滤与 list、ID、角色、状态和摘要。初始 Search 结果摘要 `c2aeda36e3b25b71fbd5c79e34406713511e91c09418c033bf735670fba582eb`。跨进程全目录前四个工具的相对顺序可变，来源为 [HashMap 遍历](../../../src/capability/special.rs#L1008)。保留原序和每项值，Search 逐行严格比较。The four tool entries can move across boots. Their values are checked by identity, with raw order retained. Trace IDs remain in the frames. The Search digest covers the result object. B/closing/control-audit1.json independently compares all 12 successful calibration, pilot, delayed, sync and read-only processes. Each has 37 sequential control requests across four sockets. The prewritten Search digest is identical across all 12, and the ordered Channel digest is constant within each condition. 全部自然试点各收 1,624 条 config.changed 通知，符合 406 次写入乘四连接的总量。通知数量仅供复核。

R/controls 用 12 个进程分离常规与路径重映射、原版与诊断。零实例后仍能创建和撤销。禁用实例启动被拒，降权后 list/create 返回 −32000。独立诊断记录 48 次成功确认，其中 5 次观察值高于目标，另有 8 次拒绝和 18 次 Search 绕行。以相同挂载和已应用序号 ≥ 目标为准，见 [publication.rs](../../../src/gateway/channel_registry/publication.rs#L136)。跨进程不补证。Search 绕行不计 Channel 等待。The diagnostic cohort shows coverage by a later applied sequence, failure and retry. The stock cohort independently checks visible state after success. A pre-design auxiliary one-instance run advanced farther during creation. Its intermediate states remain unknown. No arithmetic assumption about Channel increments enters the Search proof.

## 版本账本与反例 / Ledger and counterexamples

[采集](../../../scripts/zahir_gateway_value_reuse/service.py)用四条已授权经典 WS，一写三读。每个时刻预排，发送返回和完整解析分别记录。同连接的 config.patch 与 capabilities.describe 沿 [内联分发](../../../src/gateway/server/connection/mod.rs#L1537) 串行处理。[账本](../../../scripts/zahir_gateway_value_reuse/ledger.py)核对预写 99、100/101 交替、每次 1,000 个有效差异、应用回执、前后配置、按序行与版本。由 [注册表提交](../../../src/capability/provider_registry.rs#L337) 的每批一次推进、单写连接顺序、无额外推进及两端锚点共同证明映射。跳号未解释时停判。cursor、回执顺序或值重复均不足以证明归属。

[The history check](../../../scripts/zahir_gateway_value_reuse/history.py) orders non-overlapping operations conservatively using two clock ticks of uncertainty. Socket order and commit dependencies constrain each read between its observed commit and the next. A global topological witness must exist. The general small-history route enumerates orders and whole snapshots, rejecting cycles and mixed batches. Multiple ownership solutions or exhausted search return unknown. Production replay accepts only this verified single-writer profile. R/tables/batches.tsv maps write IDs to inferred revisions. B/attribution9.py joins each raw result digest to a unique batch and checks every descriptor revision. 试点账本从预写后实测版本 12 起算，末端为 417。预写前版本未知，模板中的 10 只检验行内容。写回执不直接携带版本。只有上述证据齐备时，实服每读候选才收敛到一批，时间链单独不能证明归属。 Concurrent patch controls do not extend that proof to arbitrary servers.

- 新试点 4,800 次正式读与 60 次预热均唯一。临时观测请求不插入计时段。k 等于观察提交序号减关联写的实际提交序号。自然读只出现 −1 和 0。Two fresh controlled runs each observed counts 2, 2, 2, 2, 1, 1, 1, 1 for k = −4 through +3. These reads remain separate. The exhaustive oracle and mutations exercise legal backlog, later commits, stale and future reads, missing rows, repeated values, acknowledgement reorder and globally inconsistent histories.
- 旧 aaL-4-0-A 的 423 帧中，第十轮三个读 10043–10045 都返回 21，旧模型只准 22/23。客户端必要界限 [21,23]，缺少本轮完整发送与锚点证明。第九轮关联前写迟发 809.631 ms，在途 235.855 ms，两个时长不同。The old trace remains indeterminate. The old interval is necessary only. No cross-process inference assigns it k = −2. 历史原版、候选、封存表和启动账本的只读复算见 B/replay-t7。第七轮 B 单看默认 p99 五胜，中位比 0.8632，固定构成只剩三胜。That counterexample motivates requiring joint support.

## 独立试点 / Independent pilots

预热 5 写再取 30 写中位数 T。P0 为 260.246812 ms，P1 为 258.152396 ms。间隔 max(3T, 80 ms)。Offsets in percent of T were −10, 5, 40, 85, 96, 99, 100, 102, 110, 150. Each process ran 5 warm-up and 400 measured rounds. No environment exclusions. 每行均为独立进程，最近秩，单位 ms，实际口径从 WS 发起到完整解析，计划口径从计划发起到相同终点。

| 进程 / PID | 前一批 / 本批 | 实际 p50 / p95 / p99 | 计划 p50 / p95 / p99 | 迟发 >1 ms / 1,200 | 迟发 p95 | CPU s / RSS KiB |
|---|---:|---|---|---:|---:|---:|
| P0 22996 | 751 / 449 | 8.014 / 11.149 / 19.477 | 9.078 / 13.906 / 22.903 | 839 | 1.651 | 53.52 / 206928 |
| P1 30348 | 757 / 443 | 8.199 / 11.932 / 26.441 | 9.290 / 24.931 / 37.165 | 858 | 11.605 | 54.27 / 226848 |
| P1 35720 | 679 / 521 | 8.045 / 11.595 / 26.547 | 9.209 / 25.507 / 37.936 | 879 | 10.608 | 54.04 / 230192 |
| P0 40126 | 997 / 203 | 8.090 / 12.534 / 28.374 | 10.070 / 26.824 / 41.956 | 1001 | 9.386 | 52.82 / 192848 |

| PID | 旧批 p95/p99 | 本批 p95/p99 | 各半 / 50:50 | 全层 / All k | 各半有效样本量 全 / 前 / 后 |
|---|---|---|---|---|---|
| 22996 | 11.303/20.204 | 10.952/18.446 | 11.105/18.795 | 11.271/19.696 | 1124.00 / 583.99 / 530.64 |
| 30348 | 12.432/26.569 | 11.274/25.896 | 11.799/26.341 | 11.932/26.441 | 1117.84 / 548.37 / 568.26 |
| 35720 | 11.346/25.800 | 13.735/26.747 | 11.630/26.675 | 11.595/26.547 | 1179.20 / 595.49 / 581.27 |
| 40126 | 12.548/28.461 | 11.472/27.210 | 12.534/28.374 | 12.534/28.374 | **674.64 / 384.00 / 286.07** |

All-k weights for previous/current were 437/600 and 163/600 for P0, 359/600 and 241/600 for P1. Use the first threshold crossing of the weighted empirical CDF. Pooled descriptive actual p95/p99 were 11.650/26.464 and 11.773/26.530 ms respectively. 合并只作描述。B/independent9.py 从逐读表独立重算全部 480 个分位值，逐项一致。完整、前后半、前百轮及两种计时见 R/tables。R/audit-independent 复核支持量和语音原帧。

**为什么停。** 40126 前半为 480/120，后半为 517/83。完整窗口每层至少 60 条、半段每层至少 30 条的要求均达到，但各半权重使少数层的每条记录承担更多权重。有效样本量 1/Σ(w²/n) 在完整窗口为 4×997×203/1200。全层权重的有效样本量为 1116.54，不能替代另一项独立要求。首个 100 轮只作描述。The approved rules require both halves ≥400 and the full window ≥800 for every required composition. The freeze exit code was 2 (support). No exclusion, missing read, retry or fallback to another workload.

**为何不能归因。** P0 在 110% T 位置看到本批的次数由 105/120 降到 48/120，写 p50 由 266.036 增至 299.916 ms，一分钟负载峰值由 10.56 增至 37.28。全部试点 3,577/4,800 次迟发超过 1 ms。无换出增长。These co-movements make a fixed arrival plan sensitive to the observed service window. They cannot identify the cause. Client overlap is not measured lock wait. No server queue, lock, scheduling, mapping or encoding share of end-to-end p99 can be inferred. No subtraction of stage quantiles. See R/derived1/pilot.json for offsets, window summaries, load, swap and pressure, and R/tables/tails.tsv for planned/natural/95 and /99.

40126 的三种构成恰好选中同两个尾部分位值，共用同一组读取，无法相互独立验证。35720 的旧批双尾反而更快。有效样本量衡量权重集中程度，未校正轮内三读的相关性。Two T estimates ran P0 then P1. The [pilot order](../plans/2026-12-15-zahir-gateway-value-reuse-r9-phase1.md#L154) reversed within the stage, P0 then P1 followed by P1 then P0. Formal A/A never started. At 110% T, current-batch counts were 105, 111, 117 and 48 out of 120. The last P0 also had the highest write median and peak load. This sequence cannot separate time effects, environment and condition. P1's two passing observations do not demonstrate repeatability beyond these runs.

## 响应机制与相邻路径 / Response work and adjacent paths

[dispatch.rs](../../../src/gateway/server/connection/dispatch.rs#L965) 在中间件返回后调用 `serde_json::to_value(&response)`，构造完整结果树，插入同级 traceparent，再编码。保留失败时 null 与空串回退。下列为优化诊断服，每条件 70 次，分段线程 CPU 中位数与独立外层墙钟，单位 µs。每次千行重建 42,009 次分配或重分配、申请 4,859,300 B。Allocation requests are distinct from retained memory. Timers are nested. The outer span includes destruction and excludes transmission and client parsing.

| 条件 | 重建 / Rebuild | 编码 / Encode | 新树析构 / Tree drop | 原响应析构 / Response drop | 外层 / Wall |
|---|---:|---:|---:|---:|---:|
| P0 | 863.188 | 467.334 | 461.125 | 471.438 | 2271.438 |
| P1 | 867.375 | 465.938 | 466.417 | 485.104 | 2294.771 |

R/controls/validated/diagnostic.tsv 另含重映射 70 次，共 210 次。R/derived1/diag.json 给出 CPU、外层墙钟与确认计数的复算。未把插桩、中间件前拒绝、内部 to_vec 或固定输入当作直接收益。No candidate existed to test hidden cloning, deferred destruction, regressions or byte equivalence.

### 载荷与对照 / Payloads and controls

R/aux-report.json 按重建、编码、新树析构、原响应析构列出线程 CPU 中位数，最后一列为外层墙钟，单位 µs。固定载荷后缀 0/1 表示无或有 traceparent。Each fixed fixture discards five warm-ups and keeps 100 samples. Each live diagnostic cell keeps 30 after five warm-ups. The live prefix gives the configured Search count. The full response includes other namespaces. See the JSON for header cost, each inner wall time and unexplained residuals. The unknown method is an error response.

| 输入 / Input | 帧 B | 重建次数 / 请求 B | Rebuild | Encode | Tree | Response | Wall |
|---|---:|---:|---:|---:|---:|---:|---:|
| fixed/0/0 | 68 | 8 / 1300 | 0.292 | 0.208 | 0.208 | 0.166 | 1.666 |
| fixed/0/1 | 140 | 8 / 1300 | 0.292 | 0.292 | 0.209 | 0.166 | 1.792 |
| fixed/1/0 | 630 | 51 / 6158 | 1.125 | 0.791 | 0.584 | 0.542 | 3.875 |
| fixed/1/1 | 702 | 51 / 6158 | 1.125 | 0.833 | 0.625 | 0.541 | 3.916 |
| fixed/100/0 | 56367 | 4209 / 487100 | 80.750 | 41.083 | 42.520 | 43.750 | 208.917 |
| fixed/100/1 | 56439 | 4209 / 487100 | 78.563 | 40.791 | 41.875 | 43.395 | 206.063 |
| fixed/1000/0 | 563067 | 42009 / 4859300 | 799.562 | 419.166 | 450.771 | 463.291 | 2134.209 |
| fixed/1000/1 | 563139 | 42009 / 4859300 | 779.520 | 402.959 | 440.375 | 440.875 | 2065.563 |
| live/1/filtered | 702 | 51 / 6158 | 3.000 | 3.146 | 1.250 | 0.958 | 10.167 |
| live/100/filtered | 56439 | 4209 / 487100 | 95.855 | 50.958 | 45.833 | 46.978 | 244.063 |
| live/1000/empty | 140 | 8 / 1300 | 1.208 | 1.500 | 0.417 | 0.333 | 5.417 |
| live/1000/filtered | 563139 | 42009 / 4859300 | 883.833 | 474.584 | 473.334 | 482.458 | 2340.229 |
| live/1000/full | 594391 | 44557 / 5175204 | 962.480 | 523.146 | 497.479 | 512.875 | 2530.104 |
| live/1000/health | 177 | 10 / 1336 | 1.938 | 2.042 | 0.583 | 0.375 | 6.813 |
| live/1000/unknown | 165 | 9 / 1320 | 1.896 | 2.000 | 0.541 | 0.291 | 6.458 |

原版辅助实服每格 5+30 轮，Search 0、1、100、1,000 和 Channel 0、1、16、128 的七个组合见 R/aux/matrix.json。千项零实例进程记录 700 次补丁和 1,576 次 describe，包含同键、异键并发、全变、首中尾单变、路由、增删、启停、策略、合成凭据和故障恢复。Independent replay checks each frame against the corresponding request, result and transition. These checks exercise functionality. They do not supply independent replication of the latency tails.

| 原版对照 / Control | PID | 实际 p50 / p95 / p99 ms | 计划 p95 / p99 ms | CPU s | 峰值 RSS KiB |
|---|---:|---|---|---:|---:|
| 同步 / Sync P0 | 90755 | 16.767 / 22.911 / 27.516 | 25.016 / 31.915 | 54.38 | 235296 |
| 同步 / Sync P1 | 94952 | 17.219 / 23.663 / 27.968 | 26.263 / 34.587 | 54.99 | 252816 |
| 无写 / Read only P1 | 7753 | 8.485 / 11.219 / 20.468 | 18.380 / 24.600 | 5.83 | 172176 |
| 无写 / Read only P0 | 12559 | 8.436 / 11.107 / 20.099 | 18.600 / 24.911 | 5.78 | 153536 |

每个进程预热 5 轮后读取 1,200 次。同步全部为前一批，无写均为锚点。单进程结果无法校准噪声。首次无写 P1 的 PID 99056 于末次清点请求 30022 缺响应，保留原始失败及整组，未用于任何统计。空闲写连接原先无人消费通知，40 条通知的测试复现了这一缺陷，无法据此单独证明 ping 超时的原因。The original read-only attempt ended with a 1011 keepalive timeout. Commit `b111e358b07a0bf64c5334a8c21c3856ea7c0162` drains notifications on the idle client only. It adds no RPC and changes no timeout. The corrected exploratory controls in R/secondary10 received 42 and 43 notifications on that socket. Original sync runs are retained in R/secondary. This separate check does not replace a missing primary sample or change the pilot decision.

### 协议与事务 / Protocol and transactions

- [经典 WS](../../../src/gateway/server/connection/mod.rs#L1551)、[Web v1](../../../src/gateway/server/connection/web_v1.rs#L1186)、[IPC](../../../src/gateway/server/connection/local_ipc.rs#L543) 在各自准入与适配后可达标准出口。登录包装、提前拒绝、[目录重派发](../../../src/gateway/server/connection/rpc/directory.rs)、[幂等直出](../../../src/gateway/server/connection/rpc.rs#L333) 和内部编码分开。Classic WS, Web v1 and IPC have distinct admission and framing. In PID 47012 classic WS issued 46 describes and 20 patches, plus list, health, missing method, voice cancellation and an invalid session directory key. Web v1 used the bound device cookie for voice synthesis and roster creation. Local IPC handled network settings, tickets and token rotation. Role demotion, deactivation, invalid devices, bootstrap replay and expired tickets were checked. Rebinding preserved the cookie. Rotation revoked it and the shared token. Literal loopback was a separate process.
- R/qa/wire.json 保存 Web v1 团队创建首次、命中和冲突的 156/84/115 B。首次含 traceparent，后两次直出，命中结果相同，冲突 −32602。独立字节对照 R/wire.json 含 71 例、11 类变异拒绝、两条直出和预算边界。Actual traces and key order are part of the evidence. The fixed oracle exercises A. No A/E byte comparison was possible. Strict describe with extra parameters was not relaxed.
- PID 47012 的完整 Voice 响应 1,048,575 和 1,048,576 B 成功，超一字节返回 189 B、−32602、too_large。预算预留 72 B。另组连续请求触发 rpc_default 限流（R/voice35 第 13 轮 small，−32002），首个分批生成脚本有语法错误。独立进程 60784 分批间隔 62 s，不改服务限制，35 轮 140 帧逐一核对。The paced check retains 5 warm-ups and 30 repetitions per case under concurrent builds. Its timing is descriptive only. The 30-sample nearest-rank p99 is the maximum. Neither a classic WS refusal nor an early error substitutes for Web v1 success.
- R/mechanism 在隔离副本核对直接应用与持久化。千项 noop/路由、单项、全变的实际构造数分别为 0/1/1,000 和 0/2/2,000。有效变化只提交与通知一次，未变项保留。35 次跨 Facade 首代同名租约内部互认，生命周期探针 valid 为 [false, false, true]。The historical internal lease and refresh-after-persistence withdrawal observations remain baseline caveats. Their external impact is unknown. These probes retain existing lock, ownership, publication and rollback semantics. No preflight reuse or concurrency change was attempted.

## 原版回归与反例 / Stock regression history

B/FAILURES.md 索引首跑、原始失败与补测。所有原始日志按组保留。B/regression-A 与 R/regression/core-F 的 stdout、stderr、cmd、binary、rc 和对应检查器输出可分开核对。Core 测试二进制 SHA-256 为 `b87416329e889aec895cf1ec68e295f7fac847350d85749d3e82e70109a89b39`。Default overrides were unset. Counts before abort are completed ok lines only. Both aborted logs show four ignored lines before termination. The four completed runs have identical lists of 45 ignored tests. B/core-index9.py reapplies the macOS checker to all six logs and reproduces the failure reasons in B/closing/core-reparse1.json. Checker status is independent of the Cargo status.

| 配置 / Run | 通过 / Passed | 失败 / Failed | 忽略 / Ignored | 退出 / Exit | macOS checker |
|---|---:|---:|---:|---:|---:|
| 起点 A, 128 MiB × 8 | 22,195 | 4 | 45 | 101 | 1 |
| 起点 A, default | 3,645 ok lines | SIGABRT | unknown | 101 | 1 |
| 补充 A, 128 MiB × 1 | 22,197 | 2 | 45 | 101 | 1 |
| 最终 A, 128 MiB × 8 | 22,196 | 3 | 45 | 101 | 1 |
| 最终 A, default | 3,644 ok lines | SIGABRT | unknown | 101 | 1 |

- 两次大栈八线程均有 Seatbelt 见证目录处于已授权树内、安装事件缺失及 .claude/.Claude 大小写差异。首次另有 bash_exec EOF。两次默认栈均先出现 Seatbelt 失败，再由 sessions_send_inside_the_harness_spawn_carries_the_requests_origin 栈溢出中止。隔离默认栈 SIGABRT，8 MiB 通过。Serial A on a case-sensitive volume still failed host_bridge_forwards_bytes_uds_to_tcp (SUN_LEN) and test_install_failed_event_carries_stderr_field (no terminal event). A shorter HOME corrected the socket case. The event failure persisted in isolation. B/first-failures, B/retest-A and B/supplement-01 retain raw controls. No inference of repair for intermittent EOF, bind, poisoned locks or database I/O.
- B/qa/A 与 B/qa/F 的签名 Webhook、飞书本地往返、发布与发现、授权、实时启停、端口冲突和绑定通过。历史 qa/gateway_network_access.py:159 期望 restart_required，实得 applied 且运行状态 stopping。Both legacy checks failed. Live reconfiguration follows the current contract. No legacy expectation was changed.
- 项目目录资源与切换通过。B/qa/B/dual 通过，B/qa/G/dual 在 qa/project_cwd/dual.py:290 未立即读到助手回复。相同断言另跑五次，H 的 Web 和 K 的 IPC 失败。R/dual-window 的 4、6 两次在完成事件后首次读到 7 条，约 32.6、31.9 ms 后才有第 8 条。The delayed observations are separate diagnostics. They establish a visibility window for those observations only. Root cause and equivalence to the original failures remain open.
- 保留工具自身失败。B/combined9 缺本地 Voice Provider，B/combined10 在独立签名夹具通过。rmap1/dtest 受夹具目录污染，diag2/diagmap 混流截断，v1–v3 暴露日志拼接、连接重封装和降权前后判定错误，均未作准入样本。v4 和正式 controls 分流重验。历史补丁应用前后检查、漏筛、重编与首次回放错误见 B/approval/baseline.md、B/supplement-01、B/controlruns、B/replay-1 和 B/replay-2。Development failures, including a receipt-order fixture, are in B/phase1-01/development. The first end-to-end offline recheck hit a 100-second tool limit. B/closing retains that partial output. No service request timeout or assertion was relaxed.
- 最终补测 / Supplemental final run R/regression/supplement/eight-short (case-sensitive, short private HOME, 128 MiB × 8), 22,194 passed, 5 failed, 45 ignored, checker 1. bash_exec.rs:2623 EOF、runtimes.rs:296 缺终止事件、projects_channel.rs:1812 bind succeeds、projects/store.rs:1728 和 1762 PoisonError。共享 ROSTER_TEST_GUARD 是排查线索。Exact-name isolation and a serial five-test group on the same binary failed only the runtime assertion. The bind and lock failure mechanism is unresolved. See B/isolate-F and R/regression/short-repeat.log.
- 其他验收 / R/regression contains the 94 Python checks, both wiring audits, fmt, MCP Provider (102 passed and one ignored), eight example checks, four explicitly selected probes and subsystem suites. Empty filters were replaced by verified names in targeted.log. Core and MCP Clippy exited 0 with warnings. B/controlruns includes discovery, pass3 and wire test builds from separately checked patches. The 22 new self-tests include the idle client regression. No new ignore or increased service timeout.

## 结论边界与下一步 / Limits and next experiment

保留 A 的理由是试点支持量未过，四项收益、写入与相邻方法回退、隐藏克隆、字节等价和维护成本回报均未知。没有候选 diff 或撤回动作。诊断证明原版重复工作，未证明其占单读尾部的比例。No formal comparison, interval, win count or two-cohort noise threshold exists. No evidence warrants changing publication, authorization, persistence or lock structure. CPU seconds above are sampled process deltas and RSS is a sampled maximum. R/units.tsv also isolates CPU between the two inventories. Divide by all 405 scheduled rounds, including warm-up, retaining background work. 自然组按上表顺序每轮 131.728、133.481、132.914、129.951 ms CPU。同步 P0/P1 为 133.802/135.259，无写为 13.802/13.926。这个口径包含后台活动，无法分配到单个请求。

下一轮优先用新预注册的原版到达试验验证本批占比的跨进程稳定性，交替条件顺序并按独立进程记录负载。保留相同 50/50 反例检查、未参与选参的验证组和全部自然读。若新试点能在两个条件各窗口满足支持量，且新 A/A 的两个尾部都稳定，再单独审议 E。A new design could vary the fraction of late offsets using independent A data, with held-out validation and no retrospective repair of this cohort. An unaccounted publication, a contradictory read or a scope mismatch would invalidate the affected batch proof. Persisted preflight reuse remains a separate transaction question. Causal lock claims still require representative waits, a controlled change in overlap and per-request sensitivity on both tails.

## 证据复算 / Reproduction

在保留完整依赖的检出根执行，B 指向独立证据目录，输出放在其外部。需要 Python 3.14、websockets 16.0 和完整 qa。Use the recorded interpreter or a matching environment. The scripts read evidence without starting a server. B/portable-control9.py additionally verifies both archived executables by digest and compares 17 inventory and diagnostic tables. Campaign replay does not require the original worktree path. The extended source check expects the matching scripts and source files. Historical absolute commands are a record of execution only. 首次独立检出跨卷硬链接失败。改用 git clone --no-local 后，从独立检出完成全部复算，B/portable2.outer 与 B/closing/portable2 保存结果。

~~~sh
B="$PWD/.worktrees/zahir-gateway-value-reuse-lab" # adjust for a separate evidence root
out=$(mktemp -d)
python3 -B "$B/seal9.py" check
python3 -B scripts/zahir_gateway_value_reuse/replay.py --root "$B/phase1-02" --out "$out/tables"
diff -qr "$B/phase1-02/tables" "$out/tables"
python3 -B "$B/core-index9.py" > "$out/core.json"
cmp "$B/closing/core-reparse1.json" "$out/core.json"
python3 -B "$B/attribution9.py" > "$out/attribution.tsv"
cmp "$B/closing/attribution.tsv" "$out/attribution.tsv"
PY=$(command -v python3) bash "$B/recheck9.sh" "$out/full" all
~~~

- R/tables 保存逐进程、逐窗口、逐层和两时钟表。B/independent9.py 独立复算 480 个分位值、支持缺口和 Voice 帧。R/current 为相关范围 Graphify 更新，76 个输入按 SHA 核对，15 个关键符号逐一匹配定义行。The archived R/graph captures the registered source before the idle-client fix. R/aux-report.json checks the updated source separately. B/replay-end9 contains the seventh and eighth round rechecks. B/APPROVAL.sha256 and B/SUPPLEMENT-01.sha256 remain immutable. B/FINAL.sha256 covers evidence, source identities, failed attempts, review notes and replays, excluding disposable build caches and working clones.

## 独立终审 / Independent review

B/closing/review 保存只读意见和逐项处置。统计终审复核三处支持量失败，补充有效样本量的局限、同值分位、运行顺序和逐文件证据指引。The statistics review confirmed the stop independently. Its two presentation concerns are addressed in the pilot and diagnostic sections. No inference depends on the order or environmental correlation. 协议终审的五项意见逐项见 B/closing/review/protocol-disposition.md。补充原始读帧归属对照，限定初始版本的证据来源，核对两次栈溢出的原始线程和信号，订正遍历行号及起跑顺序说明。Both reviews supported retaining A.

## 交付范围 / Change inventory

相对启动 main，按 git diff --numstat 统计。Evidence outside Git is excluded.

| 分类 / Class | 文件 / Files | 新增 / Added | 删除 / Deleted | 净变化 / Net |
|---|---:|---:|---:|---:|
| 生产 / Production | 0 | 0 | 0 | 0 |
| 测试 / Tests | 7 | 588 | 0 | +588 |
| 测量与诊断 / Tools | 8 | 2164 | 0 | +2164 |
| 文档 / Docs | 5 | 491 | 0 | +491 |
