# Zahir 第六轮实测 / Provider updates and publication

**保留现有原子发布。** 本轮只交付回放、测试、实服夹具和文档。同步起跑时，全量写的大部分时间花在构造对象，读取通常在写者申请目录锁之前完成。保留校验仍随规模增长。建议下一轮先测错峰到达时的映射和响应准备，单独跟进内部租约隔离。

**Keep atomic publication.** Deliver tooling, tests, live fixtures and documentation. Under simultaneous starts, construction dominates full writes and reads typically finish before catalog acquisition. Retained validation grows with size. Next measure mapping and response preparation with staggered arrivals. Track internal lease isolation separately.

[设计 / Design](../specs/2026-12-14-zahir-provider-incremental-design.md) · [计划 / Plan](../plans/2026-12-14-zahir-provider-incremental.md) · [架构 / Architecture](../../reference/ARCHITECTURE.md) · [功能定位 / Locator](../../reference/FEATURE_LOCATOR.md)

## 决策与反证 / Sixteen answers

1. 无变化直接构造 0。相同输入、仅翻转 verified、仅改变 Gateway 开关都不换实例。 / Identical, normalized verified and unrelated Gateway changes build zero.
2. 单项直接构造 1，持久补丁合计 2，含预检临时对象。 / A single edit builds one directly or two with patch preflight.
3. 全变直接构造 N，补丁在 N=1000 构造 2000，共一次目录提交。 / Full edits build N directly or 2000 per thousand-item patch with one commit.
4. 无变化、仅路由、单变、全变的目录版本增量为 0、0、1、1。 / Catalog increments are 0, 0, 1, 1 respectively.
5. 源变更通知也是 0、0、1、1，双写全变合计 2。 / Source events follow the same counts, two for two full writers.
6. 未变条目保留实例、注入的健康状态、令牌、租约与行版本。 / Unchanged rows retain identity, tested health, tokens, leases and versions.
7. 无变和单变仍有输入准备与保留校验，竞争时写者常等待目录。全变主要是工厂。 / Preparation and retention remain. Small updates often wait on readers. Factories dominate full edits.
8. 每次直接无变化扫描 N 个输入并验证 N+9 个绑定。三点观测支持线性工作，不能证明所有成本都线性。 / N inputs and N+9 checks imply linear work, without proving every cost linear.
9. 全变慢读主要花在映射和响应准备。 / Mapping and response preparation dominate slow full-edit reads.
10. 成功发布符合完整批次顺序。持久化后失败可能逐项撤权。 / Successful publications matched legal cuts. Failed persisted refresh can revoke separately.
11. 历史探针的构造差异方向成立。缺少旧版等口径对照，不能在 Search 或 Gateway 确认历史倍率。 / Fewer builds hold. Historical speed ratios remain unverified on either path.
12. 两挂载的扣等待结果均未达到减半门槛。 / Neither mount meets the halving criterion for redesign.
13. 保留原版与可复验工具。未构建、采用或撤回任何生产候选。预检复用和新协调结构在设计阶段止步。 / No production candidates were built, adopted or reverted. Preparation reuse and new coordination were deferred.
14. 生产代码增删均为零，无新运行时分支、线程或缓存。 / No production lines or runtime mechanisms added or removed.
15. 错峰读先分解逐行树访问、构造响应与调度，写侧另测能否复用预检。 / Separate tree lookups, response building and scheduling with offset arrivals. Study preflight independently for writes.
16. 若代表性到达分布下，真实服务区间证明等待来自发布且扣除后双挂载双尾均减半，重开发布设计。若预检输入在持久化前后可低成本证明一致，重开构造复用。任何部分批次、错误复用或授权复活先作为正确性问题处理。 / Reopen coordination if representative server intervals attribute waits to publication and both adjusted tails halve on both mounts. Reopen reuse with inexpensive input equivalence across persistence. Treat partial batches, incorrect reuse or revived authority as correctness faults first.

## 复现 / Reproduction

本地分支 codex/zahir-provider-incremental，工作树位于主仓库的 .worktrees/zahir-provider-incremental。起始提交与提示一致。plugins 和 skills 分别检出 b35ad47fe8eec3196b2dee70e51eadeacf3a620c 与 eaf2d59234501b91021bd826a0f8a941b7a94da3。独立克隆没有写入共享子模块配置。macOS 27.2.1，M3 Max，14 核，36 GiB，Rust/Cargo 1.99.1。离线 locked，增量编译关闭，测试无调试信息、256 编译单元，优化级别 3、64 编译单元。原版与诊断均在导出副本上复用锁定测试依赖和相同入口，使用两个 Tokio 工作线程。无插桩指无内部计数和阶段时钟，仍有外围时间和完整性检查。

Use the isolated branch and gitlinks above. Independent clones leave shared configuration intact. Offline locked builds disable incremental compilation. Test builds use no debuginfo and 256 codegen units. Optimized probes use level 3 and 64 units with locked dependencies and two Tokio workers. Plain omits internal instrumentation but retains outer clocks and integrity checks.

从本工作树运行。先保留实验室目录。E 是独立于 target 的 3.3 GiB 原始证据，D 是新增交付核验。新进程先核对全部文件，再按规则选组和回放。封存脚本不会自动证明其他机器可重建二进制。重采依赖原机工具链、保留的二进制和对应的工作树。

Run from the isolated checkout. E holds 3.3 GiB outside target. D holds delivery checks. The fresh verifier hashes all files before qualification and replay. Reacquisition depends on this host, its archived binaries and the pinned checkout.

```bash
L="$(cd ../zahir-provider-incremental-lab && pwd)"
E="$L/evidence"
D="$L/delivery"
python3 -B "$E/tools/verify_session.py" "$E"
python3 -B -m unittest discover -s "$E/tools" -p 'test_*.py'
python3 -B -m unittest discover -s scripts -p test_provider_updates.py
python3 -B -m unittest discover -s qa/channels -p 'test_*p*.py'
python3 -B scripts/provider_replay.py "$E/series16-extra-diag-4.log"
out=$(mktemp -d)
python3 -B scripts/measure_provider_updates.py "$E" series16 "$out/tables"
diff -ru "$E/tables-series16" "$out/tables"
python3 -B qa/channels/measure_provider_updates.py --server "$L/build/debug/aleph-server" --rounds 35
(cd "$D" && shasum -a 256 -c SHA256SUMS)
(cd "$E" && bash tools/reacquire.sh --check)
```

去掉 --check 可新建一组。原始清单 SHA-256 为 34b706127b876d8b48740474fd926f0c0a48ae3478c5e1d619db91a091f2f19a，共 5219 项。E/commands.json 索引 1648 份退出码，其中 71 份非零，包含预期反例、环境失败和排除。第 5 组外层中断没有数值退出码，见 series5-interruption.txt。原始环境、构建参数、哈希和诊断差异见 E/host、env.sh、*-opt.json、hash-series16.log、hash-trigger-series16.log、test-*.patch。没有生产候选 diff。重采封装第一次漏链 life-debug，补齐后第 15 组完成，负载仍被排除。第 16 组使用 pinned-window.sh，重采封装改用同一脚本后只复验了 --check。

Omit --check to reacquire in a new directory. The original inventory above covers 5219 files. E/commands.json links 1648 recorded exits including 71 nonzero controls, operational failures and exclusions. The interrupted series5 driver lacks a numeric status. See the named records for builds, hashes and independent diagnostic patches. There is no production candidate diff. The first wrapper lacked life-debug. After repair series15 completed but failed load qualification. Series16 used pinned-window.sh. The repointed wrapper passed its setup check only.

## 测量环境 / Setup

2026-12-14，c837250fc59e9aa6b8cc907c7b03948e36725434。主线后续 77 个提交未纳入，见 final-revs.log 与 final-drift.log。所有计时只用第 16 组。前 15 组中第 5 组外层中断，其他 14 组采到编译器或 Cargo。第 15 组第一次封装启动在计时前因漏挂 life-debug 返回 1，见 wrapper-failure。补齐后跑完，实服期间采到 Homebrew Cargo。第 16 组为临时 HOME 指定同版本已安装 Cargo，避免启动代理，通过每两秒一次的负载采样和独立进程回放。主组换入 417 页、换出 0，唤醒对照 3、0。采样可能漏掉短进程。没有停止其他任务。

The pinned main excluded 77 later commits. Only series16 qualifies. Of the preceding 15, series5 lost its outer driver and 14 sampled compilers or Cargo. The first wrapper launch failed before timing because life-debug was missing. The repaired wrapper collected series15 with Homebrew Cargo during real-server work. Series16 pinned the installed Cargo in the fixture home. No compiler was sampled in the two-second monitor. Swap in/out pages were 417/0 and 3/0 for the main and triggered runs. Short tasks can escape polling. No other jobs were interrupted.

## 工作量 / Work done

事件表和代码定位见下节。counts16.log、patch-series16.log、phase-series16.log、race-series16.log 及生命期日志独立复核。直接应用 N=1/100/1000，noop 与路由只变均构造 0，单变 1，全变 N。千行单变的 999 个实例保留，包括注入的健康状态、原令牌和行版本。noop 复用整个注册表，不做逐个复用调用。路由更新逐个复用 1000 个。单变和全变都只有一次目录提交、一次 revision 增量、一次树代次推进、一次源变更通知，重签 1 或 N 个绑定。无变化和路由更新这些计数全为零。通知只统计这一源，不含配置事件。千行真实 ConfigPatcher 路径的临时加正式构造合计为 0、0、2、2000。直接计数来自同源码独立诊断副本。实服通过行版本与摘要验证，不推测服务内部构造次数。

See the mechanism section for source locations. Direct apply at 1/100/1000 builds 0 for noop and route only, 1 for single, N for all. Single retains 999 of 1000 including injected degraded health, tokens and versions. Noop retains the entire registry. Route changes explicitly reuse all instances. Both editing cases commit once, advance one catalog revision and one tree generation and emit one source event, issuing 1 or N bindings. Noop and route only do none of these. Config events are outside this count. Instrumented ConfigPatcher constructs 0, 0, 2 and 2000 including temporary objects at N=1000. The running server validates payloads and versions independently. Its rows cannot count builds.

## 同步起跑 / Simultaneous starts

表中单位为毫秒，依次 p50/p95/p99。每挂载条件 5 对独立同版进程，每格 5 次预热、30 次正式，一写三读每轮读取相互关联。单个 30 样本的最近秩 p99 就是最大值。原版每个进程 CPU 15.29–15.70 秒，RSS 91,570,176–119,373,824 字节。测量含测试夹具，主读截止 describe_mounted 返回，不含随后编码。每轮、范围、胜平负、重排及全部模式见 tables-series16。A/A 是同一程序，不能用于声称提速。

Milliseconds, p50/p95/p99. Five independent same-binary pairs per mount. Each cell has 5 warmups and 30 iterations. Three requests per iteration are correlated. Nearest-rank p99 of 30 is the maximum. CPU spans 15.29–15.70 seconds and peak RSS 91,570,176–119,373,824 bytes per plain process. Reads end at describe_mounted return before encoding. See tables-series16 for rounds, ranges, pair outcomes and reranking across modes. A/A cannot establish speedup.

| 挂载 / Mount | N | 操作 / Mode | 原版写 / Plain write | 原版读 / Plain read |
|---|---:|---|---|---|
| default | 1 | noop | .0079/.0178/.0289 | .0063/.0195/.0276 |
| default | 100 | noop | .2776/.3208/.3510 | .3969/.4528/.5000 |
| default | 1000 | noop | 2.291/2.535/2.782 | 3.494/3.874/4.203 |
| default | 1000 | single | 2.373/2.706/2.937 | 3.524/3.899/4.217 |
| default | 1000 | all | 120.515/136.930/148.404 | 3.532/3.923/4.149 |
| extra | 1000 | noop | 2.315/2.630/2.771 | 3.546/3.975/4.207 |
| extra | 1000 | single | 2.480/2.851/3.075 | 3.638/4.078/4.262 |
| extra | 1000 | all | 121.155/135.283/141.673 | 3.597/4.017/4.531 |

千行全变的五对 A/A，B 比 A 快、平、慢计数，默认的 p95、p99 均为 3/0/2，额外挂载分别 2/0/3、3/0/2。范围均重叠，额外挂载 A 的 p99 跨 4.070–14.020 毫秒。附加编码后的原版全变读取 p95/p99 分别 4.502/4.764 与 4.597/5.113。

B faster/tied/slower than A for all edits at 1000 was 3/0/2 at both tails by default, 2/0/3 and 3/0/2 with extra mounts. All ranges overlapped. Extra A p99 spanned 4.070–14.020 ms. Including encoding, plain p95/p99 was 4.502/4.764 and 4.597/5.113.

## 因果边界 / Attribution limits

千行全变目录默认与额外挂载各 450 个诊断读取，均为旧批。每请求重算后再排序。刻意在持锁时唤醒，两种挂载全变均命中 450/450。同步场景的 O 为零，不能排除真实流量在其他时点的等待。下表单位为毫秒。树锁获取内含无竞争开销和计时，树列只作敏感性检验。

All 450 diagnostic reads per mount saw the old batch at 1000 full edits. Rerank after subtracting each request's own intervals. Signalling under lock hit 450/450 per mount in the full-edit control. Zero overlap for simultaneous starts cannot exclude contention for different arrivals. Tree acquisition includes uncontended and measurement cost. The last column is sensitivity only. Values are milliseconds.

| 挂载 / Mount | D p95/p99 | D−W | D−O | D−W−tree |
|---|---|---|---|---|
| default | 4.397708/4.712584 | 4.397250/4.712293 | 4.397708/4.712584 | 2.758464/2.987823 |
| extra | 4.408208/4.596083 | 4.407332/4.595918 | 4.408208/4.596083 | 2.804076/2.920117 |

同一批超过或等于 p95 阈值的慢请求，默认映射 59.33%，响应准备 37.51%，排序 3.05%，额外挂载分别 58.57%、36.34%、3.06%。p99 分别 58.97%、38.00%、2.95% 和 57.88%、37.41%、3.07%。树访问嵌套于映射。写者等待目录锁占诊断累计写时间，noop 为 70.14% 和 71.07%，单变 48.38% 和 48.43%。全变工厂占 95.64% 和 95.59%，目录持锁 1.61% 和 1.63%，清理均为 0.81%。未对诊断和无插桩计算加速比。

Mapping, response preparation and sorting shares within the same requests at or above p95 were 59.33/37.51/3.05% and 58.57/36.34/3.06%. At p99 the shares were 58.97/38.00/2.95% and 57.88/37.41/3.07%. Tree visits are nested in mapping. Writer catalog wait consumed 70.14% and 71.07% of summed noop write times, 48.38% and 48.43% for single. Full edit factory shares were 95.64% and 95.59%, catalog holds 1.61% and 1.63%, cleanup 0.81% each. No speed ratio crosses builds.

单独无读竞争的诊断输入在 1/100/1000 个无密钥实例时，noop 中位数 3.625/52.583/490.292 微秒，解析另计 0.459/21.458/217.208。千行克隆 34.375、扫描 16.459、比较 25.375 微秒。合成密钥使扫描中位数变为 231.208 微秒，应用 662.500。每次直接 noop 检查 N 行输入与 N+9 个保留项。有线性工作。不能仅凭相等配置跳过凭据更新、撤销或过期验证。

Without competing readers the diagnostic noop medians without keys were 3.625/52.583/490.292 microseconds at 1/100/1000. Separate parsing was 0.459/21.458/217.208. At 1000, cloning, scanning and comparing took 34.375, 16.459 and 25.375 microseconds. Synthetic keys increased scanning to 231.208 and apply to 662.500. Every direct noop checks N inputs and N+9 retained rows. Equal configuration alone cannot rule out credential rotation, revocation or expiry.

## 实服与失败 / Live process and failures

同一测试配置的 aleph-server 在单进程执行 140 次补丁，每种去掉 5 次预热。下表为本地客户端耗时，单位毫秒。每种 90 个请求均与客户端写窗口重叠，变化时均取得旧批。版本不变时无法判断新旧。未测实服内部等待。实服使用测试配置构建，不能与优化探针直接比较。

One real test-profile aleph-server handled 140 patches, removing 5 warmups per mode. Times are local client milliseconds. Each set of 90 reads overlapped the client write interval. Changed modes returned old batches. No old/new classification when versions agree. No live server wait attribution or speed comparison to optimized probes.

| 负载 / Mode | 补丁 / Patch | 读取 / Read |
|---|---|---|
| noop | 8.172/8.747/8.905 | 53.226/62.650/65.880 |
| route | 65.406/80.035/80.203 | 51.027/60.802/61.570 |
| single | 66.928/79.937/85.623 | 51.905/60.997/68.994 |
| all | 307.599/350.561/363.140 | 53.714/67.718/71.236 |

成功写按提交顺序验证，210 个混合交错样本和实服 70 对补丁未见非法快照。失败撤销不保证跨项原子性，内部首代同名租约对照 35/35 互认。复核及范围见 review-actions.md。两种 Core 各 22014 通过、43 忽略，macOS 各 70。原版旧网络、Webhook、飞书夹具的失败和后续运行保存在 commands.json。严禁把适配后的实服通过写成旧脚本全部通过。

The 210 mixed interleavings and 70 live patch pairs produced no invalid snapshots under observed commit order. Failed refresh withdrawals are not atomic across items. The internal same-name first-generation foreign lease control accepted 35/35. See review-actions.md. Both Core runs passed 22014 with 43 ignored, both macOS checks passed 70. commands.json preserves failures of older network, Webhook and Feishu fixtures and follow-ups. Adapted QA passing does not imply all originals passed.

## 机制与诊断 / Mechanism and diagnostics

[SearchHandle](../../../src/search/handle.rs) 69–98、161–258、298–518 先在绑定锁内解析密钥、复制并归一化输入，再比较。完全相等时跳过默认工厂表，仍走保留校验。其余按名称比较，变化项走 [build_for_reload](../../../src/search/factory.rs) 146，按 Arc 身份拆分令牌。比较忽略 verified，密钥按名称与 HMAC 比较。路由项可能重建注册表而复用所有实例。额外 9 行是类型资源。保留检查同时防止撤销、过期或陈旧令牌被误用。无变化补丁在 [patcher](../../../src/config/patcher.rs) 906–933 可以提前返回。非空差异还经过 1232 附近的预检与 [live_apply](../../../src/config/live_apply.rs) 448 处的重新准备，两次之间配置或授权可能变化。

The binding mutex covers hydration, normalization and comparison. Exact equality skips the default factory table but retains validation. Other changes compare by name and partition tokens by Arc identity. Comparison ignores verified and uses keyed digests by name. Routing may rebuild a registry while retaining all objects. Nine additional rows represent types. Retention catches withdrawal, expiry and stale bindings. An empty patch can return early. A nonempty patch prepares before and after persistence. Inputs and authority can change between these points.

[目录](../../../src/capability/provider_registry.rs) 246–382 预备新项、校验保留和旧项，持写锁进入[树](../../../src/capability/ownership.rs) 707–825。树查作用域、过期、代次和令牌余量。回调内更新目录、退役旧发布并交换路由，之后发源变更事件。[Facade](../../../src/capability/zahir_facade.rs) 2022–2057 对扫描结果排序。[Gateway](../../../src/gateway/handlers/capabilities.rs) 38–118 在扫描前还可能查询其他挂载。每次获取单独计入 W，O 取这些获取区间与独占持锁期的交集。cursor 不能代替目录版本，调用方回执顺序不能代替提交次序。

The registry checks retained and previous entries under the write lock and enters tree preflight for scope, expiry and counter capacity. The callback updates the catalog, retires prior publication and swaps routes before the event. Facade sorts scanned results. Earlier Gateway mount lookups can acquire separate guards. W includes all directory acquisitions and O counts intersections with exclusive writer holds. Neither cursor nor response order establishes commit order.

| 直接应用 / Direct apply | 工厂调用、成功、失败 / Calls, builds, failures | 复用 / Reused | 安装、撤回 / Installs, removals | 树代次、新令牌 / Generation delta, tokens | 提交、版本增量、通知 / Commits, revision delta, events |
|---|---|---|---|---|---|
| noop, equiv, other | 0,0,0 | 1000 整体 / intact | 0,0 | 0,0 | 0,0,0 |
| route | 0,0,0 | 1000 | 0,0 | 0,0 | 0,0,0 |
| single | 1,1,0 | 999 | 1,1 | 1,1 | 1,1,1 |
| all | 1000,1000,0 | 0 | 1000,1000 | 1,1000 | 1,1,1 |
| 启动 / Startup | 1000,1000,0 | 0 | 1009,0 | 1,1009 | 1,1,1 |

单变按首、中、尾轮换。另测 SearxNG 切 Tavily、合成密钥轮换、重试各构造 1。私网策略切换使当时 1000 个 SearxNG 全换。删除一个或停用全部只撤回 1 或 1000 行，均推进目录一次、树代次零次。添加一行与恢复全部各安装 1 或 1000 行。无效直接配置调度 1、失败 1，无提交。混合无效补丁调度 2、临时成功 1、失败 1，磁盘和目录未部分发布。持久化后删一项且另一项无效则独立撤回两次，保留旧快照不代表授权有效。直接实验检查弱引用和退化状态，旧实例的同步 Drop 不是所有延迟回收的证明。

Rotate first, middle and last. A type switch to Tavily, synthetic key rotation and retry each built one. Private-policy changes replaced all 1000 SearxNG instances. Removing one or disabling all withdrew 1 or 1000 rows with one catalog increment and no tree generation change. Addition and restoration installed 1 and 1000 respectively. Invalid direct apply failed its only dispatch without a commit. Invalid mixed preflight dispatched twice with one temporary success and one failure without partial persistence or publication. After persistence, deletion plus invalid change caused two withdrawals while the snapshot survived. Weak identities and health checks complement synchronous drops. Deferred cleanup remains unmeasured.

默认挂载千行诊断中位数，微秒。工厂包含在差异准备中，树锁、检查与回调嵌套在持锁期内。各列分位数不可相加。
Default diagnostic medians at 1000 in microseconds. Factory is nested in preparation. Tree work and callback nest in the catalog hold. Quantiles do not add.

| 阶段 / Stage | noop | single | all |
|---|---:|---:|---:|
| 复制 / Copy | 76.54 | 80.58 | 79.62 |
| 解析密钥 / Resolve | 187.46 | 186.62 | 178.67 |
| 捕获 / Capture | 91.67 | 94.33 | 94.88 |
| 比较 / Compare | 26.04 | 14.54 | 0.88 |
| 工厂表 / Factory table | — | 2.42 | 2.33 |
| 差异与构造 / Diff and build | — | 400.79 | 115012.00 |
| 工厂 / Factory | 0 | 209.75 | 114240.44 |
| 分组 / Partition | — | 186.79 | 135.12 |
| 注册准备 / Registrations | — | 61.79 | 752.21 |
| 集合准备 / Set preparation | 50.08 | 23.12 | 190.08 |
| 写者等目录 / Writer wait | 1897.25 | 1389.46 | 0.21 |
| 目录持锁 / Catalog hold | 299.50 | 256.00 | 1874.25 |
| 目录预检 / Preflight | 153.96 | 127.83 | 351.54 |
| 等树锁 / Tree wait | 0.21 | 0.21 | 0.33 |
| 树持锁 / Tree hold | 139.62 | 123.38 | 1469.75 |
| 更新区间 / Apply interval | 0.12 | 2.67 | 817.71 |
| 回调区间 / Callback interval | 0.12 | 1.71 | 146.54 |
| 通知区间 / Notification interval | 0.08 | 4.54 | 5.88 |
| 清理 / Cleanup | — | 37.33 | 943.42 |

无变化分支仍有空区间的时钟成本。扫描计数由循环和保留项支持，集合准备还包括去重等工作，没有单独测出每次 HashMap 遍历。全量写的独立预检和应用中位数 110.575 和 112.879 毫秒。旧 [DELTA](../../../src/gateway/handlers/capabilities/resource_probe/provider_delta.rs) 141–183 的 builds 由指针差推断，revisions 是变行数，concurrent 单读线程连续 3 次 view 累加，写另计。本轮旧入口千行 noop、single、all 写中位数 0.559、1.126、120.734 毫秒。其读口径、旧引用持有和并发模型不同。不能复述历史 310.16×、193.86× 为实服收益。第五轮丢失的原始样本没有参与本轮。

Empty intervals still cost clocks. Loop counts and retained entries show scaling. Set preparation includes deduplication. Individual hash traversals were not isolated. Separate full preflight and apply medians were 110.575 and 112.879 ms. DELTA infers builds from pointer changes and counts changed rows. Its concurrent reader sums three sequential views separately from the writer. The current DELTA thousand-row noop, single and full write medians were 0.559, 1.126 and 120.734 ms. Different readers, lifetimes and concurrency prevent translating historical 310.16× and 193.86× into live gains. Lost round-five samples were excluded.

## 并发与验收 / Concurrency and acceptance

默认千行全变，一写一读的原版读 p50/p95/p99 为 1.426/1.798/2.249 毫秒，双写三读为 3.529/3.876/4.103。两挂载各自的无插桩 one、single、all、multi 读到旧批分别为 300/300、900/900、900/900、900/900。成功新批由写后读确认，竞争读没有自然覆盖新批，不能据此证明任意调度。合格矩阵无错误、超时或回滚。同步读预算 5 秒仅在返回后检查。额外 210 次三后端交错按目录提交顺序核对同键、异键、原值覆盖、全量、删除、关闭。全配置后写覆盖，实服独立补丁同键与异键各 35 对，异键都保留。关闭 ProjectionHost 仍可更新共享目录，关闭目录后禁止重发。35 次目录关闭竞争只观察到关闭先赢。未测同树多句柄或外部租约可达性。

At 1000 full edits plain default read p50/p95/p99 was 1.426/1.798/2.249 ms for one writer and reader, 3.529/3.876/4.103 for two writers and three readers. Old reads per mount were 300/300 for one and 900/900 each for single, all and multi. Post-write reads validated final batches. Simultaneous readers did not sample new batches, limiting inference. The eligible matrix recorded zero errors, timeouts or rollbacks. The five-second budget checks returned requests. Another 210 three-backend schedules checked same and different keys, unchanged configuration overwrite, full replacement, removal and host close in commit order. Whole writes overwrite. The 35 live pairs per patch class preserved disjoint edits. Host closure leaves shared resources usable. Registry closure rejects publication and won all 35 observed races. Multiple handles per tree and external reachability remain untested.

实服 Channel 单连接各 200 次，单位微秒，p50/p95。过滤、全量、列表的基线来自 channel-series16.log。签名 Webhook 及飞书使用本地夹具，未访问外部 Search。
Live Channel single-connection results use 200 requests per cell in microseconds, p50/p95. See channel-series16.log. Local fixtures exercised signed Webhook and Feishu without external Search traffic.

| 实例 / Instances | 过滤 / Filtered | 全量 / Full | 列表 / List |
|---:|---:|---:|---:|
| 0 | 535.8/619.8 | 2472.8/2814.2 | 187.6/241.1 |
| 1 | 579.8/776.9 | 2536.8/2854.4 | 206.0/233.8 |
| 16 | 1137.0/1290.6 | 3008.3/3513.5 | 570.5/672.0 |
| 128 | 5127.7/5590.9 | 7116.3/7726.2 | 3043.8/3417.3 |

## 故障、审阅和变更量 / Failures, review and line accounting

- 生产树、Cargo 清单与锁文件相对起点零差异。两次完整回归使用相同生产代码，8 线程栈 134217728 与默认线程默认栈各通过 22014、忽略 43。对应 macOS 校验各通过 70。定向 308 通过、10 忽略，10 项再显式执行通过，含 Memory 跨树、飞书 5 项和 4 个探针。projection 示例、controlled_discovery、补丁检查、fmt、Capability/RPC 审计均通过。Clippy 返回 0，103 个警告。Capability 438 声明有 2 个已知断连，RPC 449 个处理方法，无新增断连。
  Production and Cargo inputs match the baseline. Both stack profiles passed 22014 with 43 ignored and 70 macOS checks each. Targeted tests passed 308 plus the 10 explicitly rerun controls. Projection, controlled discovery, patches, fmt and wiring audits passed. Clippy exited zero with 103 warnings. Two known gaps among 438 declarations, 449 handled RPCs, no new gaps.
- 首轮长 HOME 超过 Unix socket 长度。临时目录触发沙箱见证和规范路径断言。短 HOME 下的默认 .aleph 命中真实配置保护。换到独立短 HOME 与非默认 ALEPH_HOME 后两套通过。bash_exec 在临时目录的一次 EOF 单跑 10/10 通过，原因未定。已知 250ms 的 test_install_failed_event_carries_stderr_field 两套均通过，超时未改。旧网络脚本仍预期重启。改用当前 live 与 bind，均通过。Webhook 和飞书原夹具预期空实例列表并误计分类请求，适配已发布契约后通过。可信安装验收改在私有 .app 路径完成。完整名称、原始错误、返回码与复核见 E/commands.json 及其 raw 字段。
  Early failures involved socket length, temporary path semantics, sandbox witnesses and the real-configuration guard. Short private HOME with separate state passed both suites. An isolated bash_exec EOF did not recur in ten retries. Cause unknown. The known 250 ms event test passed unchanged. The obsolete network script expected restart. Current live and bind passed. Webhook and Feishu now check published instances and separate classification from delivery. Trusted installation used a private app. Command records retain names, errors, exits and follow-ups.
- 仓库工具重算 720 个进程格、96 个合并格，五张 TSV 逐字节一致。反例覆盖载荷、时间、身份、早期等待、缺轮、重复构造、混合版本和无效 cursor。补充清单 D 中 replay-red 首次未发现测试，修正生成后 replay-red2 缺模块，interval-red 暴露无效获取和输出保护缺口。qa-red、cursor-red 为预期失败。cursor-verified 因命令引号退出 1，原日志经 cursor-read 重新回放通过。仓库原 Python 测试 23 项，新回放 17、新 QA 5，封存自测 29，部分覆盖重合。D 的真实进程复验仅判正确性，包括授权轮换、降权、停用、重绑、网络和通道。
  All five TSVs matched byte for byte. Mutations cover payload, clocks, identity, early waits, missing samples, phantom builds, mixed batches and invalid cursors. The initial replay test was undiscovered. Regeneration exposed the missing module. Further red tests exposed interval and output safety gaps. The malformed cursor verification command failed, then the identical log passed via argv. The original 23 Python tests, 17 portable replay tests, 5 live tests and 29 archived tests passed with overlapping coverage. Follow-up process runs verify behavior only.
- 事务审阅首次超时，复审的外来租约推断被反例推翻。统计审阅指出未实现配对和重排，正式采集前已补齐。逐项处置见 E/review-actions.md。设计审阅八问见 D/builder.md 和设计中的实施约定。独立整分支审阅及处置保留在 D。按先测量、单独检验因果、减少机制的原则，保留可复查的反例，停止无证据支持的生产优化。Graphify 按相关源码刷新 119 文件、4927 节点、15126 边，6 个文件没有符号。见 D/final-graph.log。没有全仓语义图结论。
  Transaction review timed out once. The foreign-lease claim in the retry was falsified. Statistical review prompted pairing and reranking before formal collection. See E/review-actions.md, D/builder.md, the design decisions and the separate final review in D. Measurement, causal controls and simplicity favor retaining the protocol. Scoped Graphify covered 119 files, 4927 nodes and 15126 edges. Six files yielded no symbols. No repository-wide semantic claim.

整分支只读审阅在 57c519f966 上指出四类会放过错误输入的问题和两项 QA 边界。0169a40db6 增加普通日志空埋点、跨读者共同提交顺序、挂载和阶段完整性、列表侧唯一性检查，并隔离长跑输入区间、拒绝非整数版本。D/final-review.md 是修复前意见。D/review-mutations.log 中五种真实日志变异全部被拒绝。复验以测试和独立回放为准，没有第二次审阅。
The read-only branch review at 57c519f966 identified four false-acceptance cases and two QA boundaries. Commit 0169a40db6 checks empty plain traces, feasible shared publication order, mount and stage completeness and list uniqueness. It separates long-run inputs and rejects noninteger revisions. D/final-review.md predates fixes. Five archive mutations were rejected. Tests and separate replay verified the fixes without a second review.

按 git diff --numstat 从起点计量。测试含两份 test 文件和 Webhook 夹具。工具含两份回放、两个实服测量入口。封存补丁和日志不计入分支。最终 HEAD 与复验清单摘要在交付记录中，避免提交自引用。
Line counts from the pinned start classify both test files and the Webhook fixture as tests, replay and live measurement as tools. Exclude archived inputs. The handoff records final HEAD and manifest digests outside the commit.

| 范围 / Scope | 新增 / Added | 删除 / Removed | 净变 / Net |
|---|---:|---:|---:|
| 生产 / Production | 0 | 0 | 0 |
| 测试 / Tests | 461 | 4 | +457 |
| 工具 / Tools | 825 | 2 | +823 |
| 文档 / Docs | 360 | 0 | +360 |
