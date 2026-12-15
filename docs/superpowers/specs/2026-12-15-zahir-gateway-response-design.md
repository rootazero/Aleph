# Gateway 成功响应的所有权与读尾延迟 / Ownership and read latency at the Gateway response boundary

2026-12-15 · Zahir 8 · 待批准 / Pending approval · A = `9121bfd641619fd6eeb683d20d4e26bacf0f5145`

**目前保留 A。** 真实优化服务的诊断副本证实成功结果被重建。当前生产装配 P 不能证明历史两种挂载，两个挂载的 p95、p99 均没有合格对照。建议有条件批准以下调查。先在独立实验副本证明挂载与测量有效，若失败就停止保留判定，回到 A。E 从未实施。不得把第七轮的批准延续到 E，须分别批准候选与判据，随后确认计划才实施。

**Keep A for now.** An optimized diagnostic server confirms reconstruction. Production assembly P does not establish either required fixture. Neither tail has a qualifying comparison. First prove mount and measurement feasibility in isolated copies. If proof fails, stop the retention decision and keep A. E has never been implemented. Separate approval of E and the service criteria, followed by plan confirmation, must precede implementation.

## 判定对象 / Decision

问题限定为相同输入、权限、进程装配与预排到达下，移走一次结果树遍历、分配与相应释放，能否保持逐字节相同并稳定降低单读 p95、p99。若发现深克隆、延后释放掩盖成本、任何契约差异、缺少一个挂载或一个尾部指标失败，均不保留。只比较 A 与一个独立 E。

With inputs, authority, assembly and arrival schedule fixed, does eliminating one traversal, allocation pass and associated destruction preserve every byte and reliably lower both per-read tails? A hidden deep copy, deferred cost, contract difference, missing mount or one failed tail rules out retention. Compare A with one isolated E.

| 选择 / Choice | 能回答的问题与代价 / Evidence and cost |
|---|---|
| A，停止 / Stop | 无生产复杂度，保存反例，不估算 E。No production complexity. Preserve counterexamples. E stays unmeasured. |
| 先证明挂载，再研究 E，推荐 / Prove mounts first | 唯一可能满足原门槛的路线。实验启动装配需要单独同意和等价证明。Only route with a chance to meet the original gate. Experimental startup wiring needs explicit consent and proof. |
| 仅 P / P alone | 可核实局部机制，无法保留 E。Useful for mechanism studies only. Cannot qualify E. |

不改变授权、Capability、共享 Panel、发现映射、原子发布、Search 预检、锁序、事务、线程或缓存。不引入依赖，不叠加 B/C/D。直接序列化借用结构还会改变字段顺序和回退面，超出本轮。下一步优先解决挂载和预排积压。持久化预检复用需另审凭据漂移、策略、输入、持久状态和失败恢复。除非实服代表性等待、独立改变竞争窗口、两挂载双尾逐请求扣除三者共同支持，停止讨论发布结构替换。

Keep authority, Capability, shared Panel, discovery mapping, publication, Search preflight, lock order, transactions, threads and caches unchanged. No new dependencies or B/C/D. Directly serializing a borrowed struct changes ordering and fallback exposure and is out of scope. Resolve assembly and arrival backlog first. Preflight reuse requires separate review of credential drift, policy, inputs, persisted state and recovery. Revisit publication only with representative service waits, an independent contention intervention and per-request evidence across all four tails.

## 原版证据 / Evidence from A

本地 main、启动时的 origin/main 跟踪引用和参考相同，含 54b7491d5c3cc9d558f5d0ba8f468b3638bda0b1 与 4d04cbb7371014365bb193c9e1cf7e41f577a232。plugins 与 skills 分别为 b35ad47fe8eec3196b2dee70e51eadeacf3a620c 和 eaf2d59234501b91021bd826a0f8a941b7a94da3，两处检出与 gitlink 一致。历史两份清单共 1,798 和 1,492 项校验成功，当前脚本重算判定表无差异。[第七轮报告](../runs/2026-12-14-zahir-staggered-reads.md)的 B 默认 p99 自然构成 5/5、中位比 0.8632，固定构成只赢 3/5。同步 6,000 次均旧，错峰 2,282 次新。旧实服同步 300 次均旧，错峰旧 113、新 187。内部 to_vec 绕开出口，旧 QA 的构建参数不能代替本轮 release 证明。

Local main, the local origin/main ref and the reference matched at startup. The commits above are ancestors and both checked-out submodules match their gitlinks. Both prior manifests verified and the decision replay matched. Round seven B won 5/5 default p99 pairs at 0.8632 median ratio but only 3/5 after balancing. Synchronous reads saw only old batches, versus 2,282 new of 6,000 staggered. Prior service samples were 300 old synchronous, then 113 old and 187 new staggered. Internal to_vec bypassed the boundary and prior QA cannot establish this release baseline.

证据根目录 L 为主检出下 `.worktrees/zahir-gateway-response-lab`。macOS 27.2.1，大小写不敏感 APFS，M3 Max 14 CPU，36 GiB，Rust 1.99.1。release、opt-level 3、64 codegen units、关闭增量、-j 8、锁定依赖。8 个 Tokio 工作线程，RUST_MIN_STACK 为 268435456 字节，nice 0，实际优先级见 process.jsonl。A 和诊断二进制分别经 codesign --verify --strict 检查。用合成配置，回环授权 WS，仅修改本地设置和发现，未查询外部 Search。

L is the lab path above under the primary checkout. Case-insensitive APFS, release optimization, locked dependencies and eight Tokio workers. See env/host, env/tree, tools/build-A.sh, tools/diag.sh and per-process observations. Both executables passed strict signature checks. Synthetic local settings and authorized loopback WS discovery only. No external Search requests.

| 对象 / Artifact | SHA-256 |
|---|---|
| Cargo.lock | 70c305844d35940e8b1e367c58b77794a7ed5debff3d92c158514f1b7047b255 |
| A | d2954f2b26b1892586558b2b64472a247cbb1991fa28e0e17e59fd630be7b056 |
| 诊断 / Diagnostic | a3cd820a86baffd93908958660996ef8b265bb314c9ab7e0078fda1c8cff5ee2 |

### 重建实测 / Observed reconstruction

L/baseline/recount0/shapeLD.tsv。优化诊断实服每格 5+30，以下为中位数。按 PID、请求 ID 和实际字节数连接客户端与出口。计数器只在当前线程同步阶段开启，计 alloc、alloc_zeroed 和 realloc 新请求大小。字节为请求总量，不能解释为常驻内存或全请求分配。线程 CPU 含采样开销，诊断没有完整队列与发送计时。

Optimized diagnostic process, five warm-ups plus 30 per cell, medians. Join frames to the measured exit by PID, ID and byte length. Thread-local counters cover synchronous allocation, zeroed allocation and requested reallocation sizes. Bytes are cumulative requests within the stage. CPU includes probe cost. Queueing and send timing remain unknown.

| 响应 / Response | 重建调用 / Calls | 申请字节 / Bytes | 线程 CPU / µs |
|---|---:|---:|---:|
| Search 1 | 51 | 6,158 | 3.146 |
| Search 100 | 4,209 | 487,100 | 100.979 |
| Search 1,000 | 42,009 | 4,859,300 | 907.021 |
| 空过滤 / Empty | 8 | 1,300 | 1.500 |
| 完整目录 / Full | 44,557 | 5,175,204 | 980.396 |
| 未知方法 / Unknown method | 9 | 1,320 | 2.250 |
| health | 10 | 1,336 | 1.792 |

千行 563,139 字节，插入头、编码、临时树析构、原响应析构分别耗线程 CPU 0.313、443.063、457.959、493.146 µs，整个诊断区间墙钟中位 2.325 ms。固定载荷 5 进程各 5+100，含头与无头的全边界中位数再取中位为 2.126、2.118 ms。无插桩与诊断顺序采样的客户端 p50 为 6.402、6.867 ms，缺少配对，不能估算插桩净开销。30 个样本的 p99 就是最大值。

For 563,139 bytes, header insertion, encoding, temporary tree drop and original response drop used the thread CPU medians above. The instrumented region took 2.325 ms median wall time. Fixed payloads across five processes gave median-of-median outer costs of 2.126 ms with and 2.118 ms without the header. Sequential client p50 observations of 6.402 and 6.867 ms are unpaired. Probe overhead is unresolved. With 30 observations p99 is the maximum.

### 预排反例 / Arrival counterexample

首个冒烟脚本错误假定严格参数接受 traceparent，实际返回 -32602 并带同级 trace。初始三次校准和无写首对三次均检测到 Cargo，全部保留并排除，首次编排因 T.json 不存在失败。两次无写进程确认子进程为 cargo --version。启动预热见 src/bin/aleph-server/commands/start/mod.rs:304、runtime_warmup.rs:59 与 src/runtimes/probe.rs:243–299。新 HOME 中出现约 79 MiB 的 .rustup 内容，未确认所有早期进程的命令。新实验在独立 HOME/.cargo/bin 链接已装工具链，关闭自动安装，重新预登记。首次机制采集与此条件分开。

The first smoke assumed strict parameters accepted traceparent and failed on a traced -32602. All three early pilots and three idle pair attempts detected Cargo and were excluded. The first orchestration also failed on missing T.json. Two idle launches confirmed child cargo --version during runtime warmup. A fresh home contained about 79 MiB under .rustup. Earlier command lines remain unknown. A separate registration uses installed tools in each private home with auto-install disabled. Keep the first census separate.

P 的独立 5+30 次写入冻结 T = 251.470979 ms。每进程先把千个间隔从 10 改为 99，之后在 100、101 交替。每次确认核对 1,000 条实际差异。4 对 8 个进程各 5+100 轮，读到旧 1,428、新 972，启动偏差 p95 为 1.704 ms，超过 1 ms 共 1,523 次。下表单位 ms，按合并请求最近秩。固定构成对每批经验分布各给一半权重。进程表见 runs.tsv 和 weighted.tsv。4 对偏离中位数 5.64% 和 7.51% 只描述已完成部分。独立无写 5 对每进程 5+100，单连接每 50 ms 一读，配对噪声 4.25% 和 5.29%。均不得作为双挂载阈值。

P pilot and pair sizes appear above. Prime all 1,000 intervals from 10 to 99 then alternate 100 and 101. Validate all 1,000 diffs per receipt. Four complete pairs saw 1,428 old and 972 new reads. Launch lag exceeded 1 ms on 1,523 reads. Pooled nearest ranks below, with equal empirical mass per batch for balanced quantiles. Partial paired deviations of 5.64% and 7.51% are descriptive. Independent no-write control, five pairs of 5+100 at 50 ms spacing, gave 4.25% and 5.29%. Neither supplies a qualifying threshold.

| 合并 / Pooled ms | p50 | p95 | p99 |
|---|---:|---:|---:|
| 错峰实际 / Actual | 6.887 | 9.943 | 12.638 |
| 错峰计划 / Scheduled | 7.882 | 11.278 | 15.488 |
| 各半 / Equal mass | 6.887 | 9.970 | 12.772 |
| 旧 / Old | 6.892 | 9.768 | 11.836 |
| 新 / New | 6.865 | 10.025 | 13.576 |
| 写 / Write | 256.254 | 291.913 | 335.127 |
| 无写实际 / Idle actual | 6.822 | 8.005 | 9.268 |
| 无写计划 / Idle scheduled | 7.848 | 9.099 | 10.974 |

**第 5 对按登记停止。** aaL-4-0-A 第 9 轮写比计划晚约 810 ms。第 10 轮三读均在前一写确认前完成，完整版本 21，检测器只接受 22/23。观测间隙 1,391 ms，原因未知。保留 423 帧与 AssertionError (10, 1, -1)，没有补对或删除慢读。独立回放重现原失败。按已完成与已发起写入数，三读均在客户端可解释的 [21,23] 内。这只能排除以轮号证明陈旧读取的推断。没有服务器提交线性化点，无法确定具体提交时序。见 invalid.tsv 与 failed-clocks.tsv。

**Pair five stopped as registered.** Writer nine started about 810 ms late. All three reads in round ten finished before its receipt, with revision 21 instead of expected 22/23. Sampling had a 1,391 ms gap of unknown cause. Preserve 423 frames and reproduce the original assertion. No replacement or outlier removal. Client bounds from completed and started writes allow [21,23]. Round number alone cannot prove stale state. Server commit order remains unobserved.

## 入口与字节契约 / Ingress and bytes

以下连接路径相对 src/gateway/server/connection。经典 WS 的 mod.rs:1544–1551 在排队或直接执行后由 mod.rs:2122、2218–2224 发送。local_ipc.rs:514–543 允许 capabilities.describe、channels.status、channel.send 或 v1 准入方法。web_v1.rs:1161–1215 只转发获准方法，握手、适配拒绝和事件独立。rpc.rs:179–201 经 dispatch_for_peer、dispatch_snapshot、process_request_with_context 进入 dispatch.rs:892–973。前提是通过实时授权、路由、限流等相应关口。中间件内部产生的错误仍可能走目标出口，解析失败、Member 管理拒绝和部分超时提前返回。内部 describe_mounted + to_vec 未经过此处。IPC 和 v1 为源码追踪，以上实测仅经典 WS。

Paths above are relative to the connection module. Classic queued and inline WS, admitted local IPC and admitted web v1 calls share executor paths after ingress checks. Handshake, adapter rejects, events and direct internal probes bypass the boundary. Parse failures, Member admin denials and some timeouts return early. Errors produced inside middleware can still reach it. Only classic WS was sampled live.

rpc.rs:298–396 的首次执行可能重新解析响应以存储回执。缓存命中和等待结果在输出前重新检查实时权限，常规命中直接序列化，笔记回执更新请求 ID，目录重试重新调 inspect 后由 rpc/directory.rs:4–61 投影。不得给回放和提前错误补头。voice 在进入中间件前预留单字段对象编码长度减一，handlers/voice_turn.rs:98–99、569、654、737、745–761 用饱和扣减和有限写入核算。测试预算上限前后一字节，含额外 base64 和错误路径。

First execution can parse the encoded response again for receipts. Hits and waiters revalidate live access. Ordinary hits directly serialize, note receipts replace the ID, and directory retries dispatch inspect then project. Preserve their existing header behavior. Voice reserves encoded single-field length minus one before middleware. Check the exact byte limit and both adjacent values including extra base64 and error paths.

**E 的唯一生产位置** 为 dispatch.rs:965 附近。只消费 jsonrpc 等于字符串 2.0、result 为 Some、error 为 None 的响应。穷尽解构，禁止用省略模式吞掉将来的字段。把原字符串、原结果、原 id 移入新的顶层 Map，缺失 id 显式放 Null，保留 Some(Null)。按派生声明顺序插入 jsonrpc、result、id，再共用同级 traceparent 插入和最终 to_string。插入顺序不决定本构建的输出。成功信封逐字节断言字典序，早退错误保留直接序列化的声明顺序和无头语义。首次回执仍解析此次输出的同一字符串。禁止 json! 包装已有树、克隆、中间字符串往返。所有其他响应原样走 to_value(&response)，保留 Null 和空字符串回退，错误路径的原响应保持原析构边界。

**Only production site proposed** is near dispatch.rs:965. Consume only version string 2.0, Some result and no error. Match all fields explicitly so future additions fail compilation. Move existing strings, result and ID into a top-level Map in declaration order. Emit null for absent ID and preserve explicit null results. Share sibling trace insertion and encoding. Assert lexical success order and preserve declaration order and absent headers on early direct errors. Parse first receipts from the same emitted string. No json! wrapping of the tree, cloning or string round trip. Keep the original borrowed conversion and drop boundary for all other responses, including both fallbacks.

src/gateway/protocol.rs:123–134 仅在 None 时省略 result 和 error，id 总是存在。serde_json 1.0.154 的本次构建启用 alloc/default/float_roundtrip/raw_value/std，未启用 preserve_order 或 arbitrary_precision。默认 BTreeMap 输出 id、jsonrpc、result、traceparent。value/ser.rs 与 Value 的 Serialize 实现递归重建 map 与数组。raw_value 私有结构标识与普通 map 分开，另测同名嵌套键、浮点负零、极值和转义。特性变化必须重新证明。当前已构造 Value 只有字符串键、可表示数字和可序列化字段，String 写入没有外部 I/O。用隔离故障注入验证两种失败回退，不为不可达分支增加生产逻辑。

Only None omits result or error. ID is always emitted. The actual feature set above gives BTreeMap order. Serialization recursively rebuilds maps and arrays. Test raw_value token lookalikes, negative zero, numeric extremes and escapes. Reprove after feature changes. Existing Value keys are strings and numbers representable, and String output has no external I/O. Use isolated fault injection for both fallbacks.

## 双挂载先决条件 / Mount prerequisite

[前轮补丁](../../../scripts/zahir_staggered/plain.patch)第 62–89、384–389 行给两个 host 绑定同一类 SearchHandle。默认是空工具注册表、新 OwnershipTree、ProjectionHost::mount，内部 diagnostics 为 true。[额外挂载](../../../src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs)第 23–58 行使用空工具注册表、同树已启动 Memory、缺省 special、策略与事件流、diagnostics false、Browser、Voice 和 Sandbox。第 80–118 行 Browser 缺席、可见、错域、Member、关闭的计数为 0/1/0/0/0。额外来源要保持存活。

The two historical hosts attach a SearchHandle through their own facade. Default uses empty tools and a new ownership tree with diagnostics enabled. Extra starts Memory on the same tree, empty tools and default specials, policy and events, diagnostics off, with live Browser, Voice and Sandbox. Browser controls are 0/1/0/0/0 for absent, visible, wrong scope, Member and closed.

[实服启动](../../../src/bin/aleph-server/commands/start/mod.rs)第 515–534、3557–3559 行始终安装运行时来源，另有工具、special、Gateway、Skills 和 Channel 绑定。P 中 ALEPH_CAPABILITY_DIAGNOSTICS 关、开均得到 1,040 行。1,000 Search 实例外还有 19 Channel 类型、9 Search 类型、4 工具、3 Gateway、2 resources、Voice、chat 和 LLM 各 1。工具顺序曾不同。零 Channel 实例仍有类型行。cursor 为 9，Search 初始 revision 10，预写后 12。开关、相同过滤行或修改角色均不足以充当两个挂载。

The actual startup always installs runtime sources and additional bindings. P returned the same 1,040 IDs with diagnostics off and on, including four tools with variable order and 19 channel types even with zero instances. Cursor stayed at 9 while Search moved from revision 10 to 12 after priming. A diagnostic toggle, matching filtered rows or a role change cannot establish the two mounts.

**请求单独许可的可行性实验。** 只在仓外独立源码副本尝试替换启动时的来源装配，无新生产选项。使用真实优化 aleph-server、完整连接、同一 Rust Core 授权、同树唯一 Facade、原持久化 config.patch 和原发现处理器。不得挂第二棵树、重定向处理器、过滤输出、禁用授权、伪造就绪或改事务。先对 A 核对启动依赖、所有注册与关闭顺序、事件源与绑定身份。按同一配置通过原夹具生成预期清单，逐项核对来源、绑定、可见域、顺序、完整描述符、状态、版本、cursor 和全量及过滤行。动态值要有同源对应和生命周期证据，不删字段。A 与 E 的实验装配补丁必须相同，计时版本没有探针。若生产启动依赖额外注册导致无法等价，或需要更改核心边界，立即停止并记录。P 仍单独验证实际相邻路径。

**Separate permission requested for a feasibility experiment.** Try changing startup source composition only in isolated source copies. No production option. Keep a real optimized aleph-server, connection handling, Rust Core authority, one tree and facade, persisted config.patch and discovery unchanged. No second tree, handler redirect, output filtering, bypass, fake readiness or transaction change. On A, compare startup prerequisites, registration and shutdown order, event and binding identities against manifests from the original fixtures at the same configuration. Require source, binding, visibility, order, full descriptors, state, version, cursor and filtered and full row agreement. Justify dynamic values by provenance and lifetime without field deletion. Require identical assembly patches on both arms with no timing probes. Stop if startup needs incompatible registrations or core changes. Use P separately for production adjacency.

两个挂载是两个进程条件。每进程只选一个 host，凭进程内来源身份、树和 Facade 引用关系及签发事件核对唯一 Search 绑定。cursor 和 revision 分别核对，均不能证明绑定。按相同操作序列要求有序行、cursor、版本向量、状态和可见性零差异。仅预登记的进程局部随机身份允许逐项双射，检查签发、复用、撤回与失效，原字节另存。遇到其余动态字段无法精确对齐、顺序不同、任何缺失或额外来源即停止。不得以排序或集合比较消除差异。确认最后响应和清理后再停服。验证正常及失败关闭均仅撤回一次，按原装配顺序关闭，禁止把关闭混入读窗口。实验装配即使通过，也只能声称在该装配下成立，不能声称生产存在可切换的两种启动模式。

Use separate processes with one host each. Verify one Search binding by source identity, shared tree and facade references and issuance events. Neither cursor nor revision proves a binding. Require identical ordered rows, cursor, vectors, status and visibility under the same operations. Allow only preregistered bijections for process-local random identities with matching issuance, reuse, withdrawal and expiry. Keep raw bytes. Stop on any other unexplained difference, order change or missing or extra source. No sorting to conceal changes. Shut down after completion and cleanup. Verify single withdrawal and original lifecycle order for normal and failed shutdown outside timing. Results would apply only to those assemblies. Production has no demonstrated switch between them.

## 拟冻结的判据 / Proposed registration

候选结果可见前把配置、种子、命令、工具、源码、依赖、两挂载清单、二进制和 A/A 噪声逐项散列。先通过等价性与新的 A/A 才放行。候选实验开始前完成所有构建。正式使用相同参数无内部插桩的 release 配对，诊断独立。任何变化都使本次登记失效。实验室、临时目录、构建和签名夹具分离。仅本地授权连接和合成凭据，禁止外部 Search。

Hash the protocol, seeds, commands, tools, sources, dependencies, mount manifests, binaries and A/A noise before seeing candidate results. Require mount proof and fresh A/A first. Finish all builds before candidate runs. Use matched uninstrumented release processes and separate diagnostics. Changes invalidate the registration. Isolate raw data, short private homes, builds and signed fixtures. Only authorized local connections and synthetic data.

1. 每挂载独立 5+30 次 A 全变写，中位 T。每进程同一服务，4 条已授权经典 WS，一写三读。每轮 1,000 个互异后端全部有效变化，每读仅一次 Search namespace 发现。先预写 99，100/101 交替。计划写间隔 max(3T,80 ms)，读者按轮次与读者序号循环取 T 的 −10、5、40、85、96、99、100、102、110、150%。预先固定绝对时刻，无完成反馈。分别测同步、无写、自然、各半、旧、新。受控交错另列。

   Calibrate T per mount on 5+30 A writes. Four authorized classic WS connections to one process, one writer and three readers. Change all 1,000 distinct backends and make one Search-filtered discovery per read. Prime with 99 and alternate 100/101. Freeze the stride and cycle above with index (3 × round + reader) mod 10, reader 0–2. Precompute epochs independent of completion. Keep synchronous, no-write, natural, balanced, old and new distributions separate from forced interleavings.

2. 客户端单调时钟，发送前至完整解析为主，另从计划至相同终点。记录偏差、超过 1 ms、积压、丢失、错误、超时。服务端阶段用独立同进程时钟和请求关联，禁止跨时钟相减。原始自然分布纳入所有计划读。跨轮积压按真实确认顺序、完整版本向量和实际可见性校验。已确认写给出版本下界，已发起写给出上界，仅作必要条件。相对计划关联写，前一完整批次为旧，本次为新。其他合法批次单列，保留全部请求并停止该组保留判定。用请求 ID 和关联写连接实服返回的完整版本向量与写前、写后独立核验向量。优先用既有回执及事件验证。无插桩主测若不能证明唯一归属，不能借另一诊断进程代填。缺任一批次或无法唯一还原提交顺序也停止。不得把确认序号当提交点。

   Measure from just before send to full parse and from the planned instant to the same end on one client clock. Record lag, over-1-ms launches, backlog, omissions, errors and timeouts. Join server-local stages by identity only. Preserve every scheduled read in natural results. Verify committed vectors, actual receipt order and visibility across rounds. Completed and launched writes provide necessary lower and upper bounds only. Old and new mean immediately before and after the associated change. A third legitimate batch stays visible and blocks qualification, as do a missing class or ambiguous commit order. Join full served vectors by request and write ID against independently verified before/after vectors and existing receipts or events. A separate diagnostic process cannot fill a missing attribution. A receipt is not a commit timestamp.

3. 每格至少 5+30。建议每个主进程固定 5+400 轮，共 1,200 正式读取。按前 100、200、400 轮报告收敛与两个半段方向。四项在 200、400 轮和两半的配对中位比都须小于 1，且 200 与 400 轮中位比相差不超过 0.05，否则尾部不稳定。新旧各自经验分布各占 50%，取达到分位的最小值，逐进程计算。完整自然分布、固定构成分别应用同一胜数、幅度和区间要求。旧、新单列。同步与无写也固定 5+400 轮。合并样本仅供描述。

   Minimum 5+30 per cell. Propose 5+400 rounds per primary process, 1,200 measured reads. Report 100/200/400 prefixes. Require median paired ratios below one at 200 and 400 and in both halves for each metric, with absolute 200-to-400 ratio change at most 0.05. Use the first value reaching each quantile of the equally weighted within-process old/new empirical distributions. Apply the same win, magnitude and interval gates to natural and balanced results separately. Report old and new. Use 5+400 for synchronous and idle controls too. Pool only for description.

4. 每挂载独立 A/A 五对、初筛五对、正式二十对、复测五对全新进程。另以五对独立 A/A 测复测环境噪声。挂载顺序和臂序逐对反转。比值 r = E/A，低于 0.99 胜，高于 1.01 负，其余平。两挂载 p95、p99 各自初筛至少 4/5，任一不足立即停止。正式每项至少 16/20，复测至少 4/5。每项正式与复测均要求 1−median(r) 至少 max(10%, 2×首次 A/A 噪声, 2×复测 A/A 噪声)。噪声为 median(abs(A₂/A₁−1))，标签固定，物理顺序交替。按进程对整对有放回抽样 10,000 次，Python 3.14 Random(20261215) 每阶段重置，每阶段按默认、额外的固定次序分别抽取独立索引，同挂载内两尾与两种构成共享索引，取中位比最近秩 2.5% 和 97.5%，上界严格小于 1。小样本区间离散，只作联合筛选。

   Per mount use 5 A/A pairs, 5 screen pairs, 20 formal pairs and 5 fresh replication pairs, with 5 additional independent A/A pairs for replication noise. Alternate mount and arm order. For E/A, win below 0.99, lose above 1.01, otherwise tie. All four tails must win at least 4/5, 16/20 and 4/5 respectively. Stop on any screen failure. Both formal and replication median improvements must meet the maximum above using median absolute labelled A/A deviations. Resample whole process pairs 10,000 times with replacement. Reset the stated seed per stage and draw independent index sets in default then extra order. Share indices only across tails and compositions within one mount. Use nearest-rank percentile limits for the median ratio. Require upper limit below one. Five-pair intervals are discrete screening evidence.

5. 写 p95、服务端单位工作 CPU、进程峰值 RSS、同步读、相邻 RPC 与小请求各自中位回退不超过 5%。后两类按方法与 p95、p99 分列。任一协议、授权、遗漏、超时、完整性或失败读取立即停止。监控发现 cargo/rustc、换出增长或严重压力（本机等级 ≥4）保留整对并重跑，最多重试两次。无效数据、漏测或超过上限停止，禁止选择性清洗。失败候选保留 diff、哈希、原始组、原因，撤回生产差异，重验 A。

   Bound each median regression at 5% for write p95, server CPU per equal workload, peak process RSS, synchronous reads, adjacent methods and small RPCs. Report p95 and p99 by method. Stop on any protocol, authorization, omission, timeout, integrity or read failure. Preserve and rerun whole pairs on observed cargo/rustc, swapout growth or severe pressure (local level ≥4), maximum two retries. Invalid data, missing measures or exhausted attempts stop the decision. Archive failed diffs, hashes, raw groups and reason. Withdraw production changes and rerun A.

四项指默认和额外分别取 p95、p99。每项自然、固定构成均要通过，共八格，初筛、正式、复测独立，不合并挽救失败。各格以五个配对比偏离的第三个顺序统计量为噪声，公布原值、范围和逐对留一敏感性。第一次噪声在看 E 前冻结，复测噪声只允许通过 max 提高门槛，并同步复核正式组。区间仅为逐格区间。联合判定要求全部通过，不宣称同时覆盖率。诊断计数从处理器返回后开始。不同进程的 CPU 中位数和客户端尾部耗时不能相除来预测 E。

Four metrics mean p95 and p99 on each mount. Both natural and balanced versions must pass, eight cells total. Screen, formal and replication groups stand alone. Use the third ordered absolute deviation among five pairs per cell. Publish raw values, ranges and leave-one-pair-out sensitivity. Freeze initial noise before E. Replication noise can only raise the floor via the maximum and also applies to formal results. Intervals are marginal. Require all to pass without claiming simultaneous coverage. Counting begins after handler return. Ratios of unrelated CPU medians and client tails cannot forecast E.

主测错峰最多 40 对每挂载，合计 80 对，只有环境干扰允许整对重跑，含重试上限 240 对。按 P 的 T 估算，零重试约 13.6 小时，重试用尽约 40.7 小时，仅计预排时段。实际按各挂载独立 T 重新预算，构建、辅助矩阵和回归另计。第三批、不可判定、协议错误和漏测均零容忍，遇到环境干扰同时出现这些错误时优先停止。没有用本轮一次停止估计失败概率。

Allow 40 primary staggered pairs per mount, 80 total or at most 240 attempts with environmental retries. The P schedule suggests 13.6 to 40.7 hours of scheduled windows alone. Rebudget using each measured T and add builds, auxiliary cells and regressions separately. A third batch, ambiguity, protocol errors or missing measures override environmental retries and stop immediately. One aborted process cannot predict the failure rate.

## 正确性与归因 / Correctness and attribution

先让变异失败再验正例。固定同一请求、响应、trace，以 A 为完整字节预言机。包括缺失/null/空串/零/正负数/浮点/字符串/布尔/数组/对象 ID，空、null、嵌套和千行结果，结果与错误同有或同缺，非法请求、通知、提前拒绝、超时、取消、重试、命中和冲突。检查键序、长度、转义、字段存在性、类型、同级 trace 和错误 code/message/data。实服的随机 trace 单独验证格式、非零、父子和新根。无 ID 与 null 在已测经典 WS 都返回 id:null。严格参数携带有效或无效头分别验证传播和新根，即使返回错误。

Reject mutations first, then compare complete bytes with fixed A requests, responses and trace. Cover every ID and response shape above, malformed inputs, notifications, early rejection, timeout, cancellation, retries, hits and conflicts. Check key order, length, escaping, presence, types, sibling trace and full errors. Separately verify random trace validity, nonzero parent/child lineage and fresh roots. Classic WS responded with null IDs for absent and null inputs here. Strict parameter errors can still carry propagated or fresh traces.

Operator、Member、受限和未授权连接逐一覆盖轮换、降权、停用、重绑、旧令牌拒绝。保留签发树、OwnerRef、LifetimeScope、VisibilityScope、两类 nonce、预检、回滚、耗尽、错误优先级、通知和已提交整批写后可见性。保留 Channel 发布确认、重映射、重试，区分 cursor 和目录 revision。复核直接与持久化构造 0/1/N 和 0/2/2N、未变项身份、健康、租约。前轮 35 次跨 Facade 首代同名租约内部接受，以及两项受影响时观察到两次撤回，均须复核，外部影响未知。

Cover operator, member, restricted and unauthorized connections through rotation, downgrade, deactivation, rebind and stale denial. Preserve the issuing tree, owner and scopes, both nonces, preflight, rollback, exhaustion, error priority, notifications and complete read-after-write. Keep Channel confirmation, remapping and retry distinct from Search waits and cursor distinct from revision. Recheck construction counts, unchanged identity, health, leases and the prior cross-facade first-generation acceptance and two withdrawals for two affected entries. External impact remains unknown.

授权证据分两层。复用 qa/gateway_authorization.py:164–182 的撤销、停用与轮换实服入口，以及 src/gateway/server/handler.rs:1295、1442、1616–1655 的撤销和排队降权反例。补缺失的实服角色、重绑与旧令牌拒绝，记录合成身份、是否到达处理器及完整响应，排除含凭据的握手。用固定上下文单独核对字节，Core 断言生命周期和事务，均不能代替实服授权验证。

Reuse the live authorization QA for revocation, disable and rotation and the Core handler cases for revocation and queued demotion. Extend live coverage for missing roles, rebind and stale denial. Record synthetic identity, handler reachability and complete responses excluding credential handshakes. Fixed-context byte checks and Core lifecycle and transaction assertions complement live authorization.

辅助矩阵含空、1、100、1,000 行，配置相同、语义等价、无关、仅路由、首中尾单改、全改、增删启停、合成凭据、私网策略、失败恢复、同键异键并发补丁。一写一读、一写多读、多写多读按实际提交顺序回放。Channel 0/1/16/128 各验 Search、Channel、全量和 list。保留 Webhook 签名替换、飞书可信往返、授权、当前网络启停、端口冲突、绑定、项目目录和 voice 实服验证。

Cross empty/1/100/1,000 rows with identical, semantically equal, unrelated, route-only, rotating single, full, add/remove, enable/disable, synthetic credential, private policy, recovery and concurrent same/different key changes. Replay single and multiple readers and writers in real commit order. For 0/1/16/128 channels verify both filters, full describe and list. Include signed webhook replacement, trusted Feishu round trip, authorization, live networking, port conflict, binding, project directory and voice.

诊断记录 PID、构建、运行、连接、读者、请求、关联写与确认、时钟、版本向量、完整有序 ID、长度、摘要、cursor 和异常。拒绝重复键、错配、串运行、缺失、乱序、提前写、负 CPU、假竞争或重复扣除。对同权限同载荷独立重放含头与无头的 A/E，分别核对分配、编码、发送和两次析构至最终清理。逐请求给出进入、排队唤醒、查找授权过滤、映射、合并重试、出口、发送和清理的包含与独占时间和余量。区分 CPU、调度、客户端在途、服务端在途和真正等锁。删除阶段标缺席，未观测标未知。有直接区间才对同请求分锁并集 W 和写持锁交集并集 O 分别算 D−W、D−O 后排序，仅作敏感性分析。

Log all identities, request and receipt links, clocks, version vectors, ordered IDs, length, digest, cursor and errors. Reject duplicates, mismatches, cross-run contamination, missing data, impossible order, early writes, negative CPU, false contention and double subtraction. Replay matched authority and payload with and without headers through final cleanup. Measure allocation, encoding, send and destruction. Record inclusive, exclusive and unexplained time across entry, queue, wakeup, lookup, authorization, filtering, mapping, merge, retry, response, send and cleanup. Distinguish CPU, scheduling, client and server in-flight windows and actual waits. Mark removed stages absent and unobserved ones unknown. Only with direct intervals, union waits W and reader/holder overlap O by lock before reranking D−W and D−O as sensitivity checks.

## 原则如何影响选择 / Principles in use

| 原则 / Principles | 约束 / Consequence |
|---|---|
| Attack the premise, Foundational thinking, Explain the number | 复现实服分配，禁止从占比推算。Measure allocations live, infer no latency from fractions. |
| Boundary discipline, Model the domain, Type system discipline | 枚举字段和成功条件，保留拒绝与授权。Exhaustive fields and explicit success guard preserve denials and authority. |
| Build the lever, Encode lessons in structure, Fix root causes | 复算、保留跨轮反例、隔离启动探测。Replay, preserve cross-round backlog, isolate startup probes. |
| Exhaust the design space, Redesign from first principles, Subtract before you add | 只比较一次所有权移动与 A。Limit comparison to one ownership transfer against A. |
| Experience first, Outcome-oriented execution, Prove it works | 客户端解析完成为终点，四项联合。End at client parse and require all four tails. |
| Guard the context window, Minimize reader load, Laziness protocol | 原始帧独立保存，正文只报可复算的关键表。Store frames separately and publish reproducible summaries. |
| Make operations idempotent, Separate before serializing shared state, Migrate callers then delete legacy APIs | 只消费局部结果，不改共享状态、不删回放接口。Consume local results and retain state and replay APIs. |
| Never block on the human, Sequence verifiable units, Test behavior not implementation | 先完成 A、独立复算和反例，明确批准后再验 E。Complete A and counterexamples first, test E only after approval. |

## 复算与未决事项 / Replay and open decisions

从任意目录使用 Python 3.11+，L 指向证据副本，输出目录必须全新。原始 shapeL、shapeLD、shapeLO 的 .cmd 环境标签损坏，独立 shell 跟踪与各进程身份见 baseline/census-commands.md。相对路径清单包含证据和脚本，不含 Cargo 缓存、构建目录或私有 HOME。

Use Python 3.11+ from any directory, L pointing to the evidence copy and fresh output paths. Three census .cmd environment labels were malformed. The shell trace and process identities are reconciled in baseline/census-commands.md. Relative manifests exclude build caches and private homes.

~~~sh
python3 -B "$L/tools/seal-a.py" check
python3 -B "$L/tools/recount.py" "$OUT/replay"
python3 -B "$L/tools/recount-quiet.py" "$OUT/quiet"
diff -ru "$L/baseline/recount0" "$OUT/replay"
diff -ru "$L/baseline/no-write" "$OUT/quiet"
~~~

两位独立审阅者的原文、草稿与 12 条处置见 L/history/disposition.md 及同目录文件。本阶段没有候选、完整回归或终审。计划须保留前轮专项与真实服务清单，以及 A 和最终版两次 Core 配置、默认失败与隔离复现、macOS 70 项、补丁顺序、审计、格式、Clippy、Graphify 和独立终审。实现者可选择测试文件位置、日志布局和局部辅助函数名称。不得自行放宽挂载、尾部或授权条件。

See L/history/disposition.md and adjacent files for both independent reviews, the draft and all 12 decisions. No candidate, full regressions or final review yet. A later plan must carry the previous specialist and service checks, both Core configurations on A and final, original failures and isolated reproduction, macOS 70 checks, patch order, audits, formatting, Clippy, Graphify and independent final review. Test file placement, log layout and helper naming are discretionary. Mount, tail and authorization constraints are fixed.
