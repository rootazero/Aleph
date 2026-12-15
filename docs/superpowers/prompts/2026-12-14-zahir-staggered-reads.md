# Zahir 第七轮 · 错峰读取与尾延迟 / Round 7 · Staggered reads and tail latency

## 新会话指令 / Start here

从启动时最新的本地 `main` 开始，执行本文件全部要求。先回答一个问题。在真实 Search 更新期间，读者到达时间改变后，哪些工作决定 Gateway 发现请求的 p95 和 p99，哪些可以安全省掉？先测量，再决定是否值得改生产代码。证据不足时保留现状。

Start at the current local main and follow this entire brief. Identify what determines Gateway discovery p95 and p99 as reads arrive at different times during Search updates. Measure before deciding whether to change production code. Keep the implementation if the evidence is insufficient.

### 边界 / Scope

- 代码基准为 `566ad115594f20f0b5d8272f2b3cb4396ef6da4e`，包含第六轮 `03295bf3348facefe97d2fa7d63e533cefbc5630`、Provider 第三阶段和远端 `e92e93a458`。记录实际起点完整 SHA、与基准的分歧及其对实验的影响。启动后主线再变动也保持实验起点固定，交付时另列漂移。
- 新建 `.worktrees/zahir-staggered-reads` 和 `codex/zahir-staggered-reads`，重名时统一加唯一后缀。只在本轮本地分支提交。保留它和工作树供审阅，不合并、不推送。不得修改其他任务的分支、工作树、未提交文件、构建或进程。只读历史证据。
- 核对 plugins、skills 的 gitlink 和实际检出。记录 OS、CPU、内存、Rust、Cargo、锁文件、构建参数、线程、负载。隔离短路径私有 HOME、ALEPH_HOME、端口和构建目录。macOS 可信夹具用用户私有目录，核对签名和清单。原始数据放到工作树及 target 之外的独立持久目录。只用本地合成配置，不访问外部 Search，不记录真实凭据。
- 使用 poteto-mode、全部适用的 principle 技能和 Superpowers。先按仓库路由阅读约束，按实证、brainstorming、独立设计审阅、用户确认、writing-plans、TDD、独立终审与交付验证推进。记录原则如何影响选择。授权独立只读审阅，事务、授权和生命周期与性能、统计和因果分别审阅，主会话逐条验证。不得并发写同一工作树。审批前可做只读分析、原版构建、基线、临时隔离诊断和反例。生产候选先获批准，涉及结构、事务、锁序或授权须明确确认。中文回复，英文代码注释，中英双语文档，若选 DeepSeek 只用 Flash。

Freeze the actual start SHA and review drift against the code baseline above. Use a unique isolated branch, checkout, short private home, fixtures and build directory. Verify both submodules and capture build and host details. Keep evidence outside disposable paths. Preserve all other work and the historical archive. Use local synthetic inputs. Apply the named skills and verify independent read-only reviews of correctness and performance separately. Baseline investigation and disposable diagnostics may proceed before approval. Obtain design approval before production experiments. Submit local commits only and leave the checkout intact.

### 为什么重新测 / Why repeat the measurements

第六轮以 `c837250fc5` 为起点，只有 series16 通过当时整组判据。千行全变同步起跑时，两种挂载各 900 次竞争读全读到旧批，写后读才验证新批。旧基线的慢请求中，映射与响应准备合计约 95%–97%，包含嵌套树访问。目录等待扣除不足 1 微秒，全量写的工厂阶段约占 95.6%。这些数据不能回答错峰读或当前主线的问题。不得沿用历史倍数或把诊断占比解释为可实现收益。

复核合入的 `describe_owned_consistent`、Channel 发布目标、确认、状态合并、期限、重复检查和共享计划可见性。验证何种 scope 和 audience 才包含实例。分别测 Search 过滤、Channel 过滤、全目录及 list。不能把 Channel 等待算成 Search 目录锁等待。跨 Facade 首代同名 BackendLease 内部互认、持久化后刷新失败可能重复撤回，均须在当前版本单列复查，保留跨树和跨实例对照，外部影响未知，不顺带改契约。

The only qualified historical series sampled an old batch on every racing full-edit read. Mapping includes nested tree access. Repeat on current code and distinguish Search filtering, Channel instance publication fences, full discovery and list. Verify lease isolation and failed refresh separately. Historical shares and internal observations establish neither speedups nor external impact.

## 实验协议 / Experiment protocol

1. 在看候选结果前固化并校验假设、反证、主次指标、工作负载、随机种子、到达计划、测量边界、噪声和排除规则、保留门槛及停止条件。主问题用 1,000 个互异后端、全量有效变化、一写三读下单次 Search 发现的 p95/p99。默认与额外挂载分报。用实际负载或独立预实验定义错峰分布并冻结，不能声称合成分布代表线上。校准、正式样本和诊断隔离。
2. 保留同步起跑和无写基线。用独立于请求完成的预排时刻发读，覆盖写前、构造中、发布附近及写后。记录预定、实际发起、服务端进入、观察批次、完成时刻和调度偏差。超时、漏发、积压、错误均入账。不得按观察结果选样。无插桩仅用外部时钟，不能推断内部阶段。诊断副本可在构造、提交前后和持锁期设置受控交错，校验新旧完整批次、等锁和写后可见性。受控样本单列，不与自然到达混算。报告每个窗口的实际覆盖、重叠和未覆盖项，零命中不可当作零成本。
3. 规模 1、100、1,000，ID 和可见域固定。覆盖相同输入、语义等价、无关设置、仅路由 `search.max_results`、单项首中尾、全项轮换 SearXNG `min_request_interval_ms`、不同字段和类型。同步与错峰分别覆盖一写一读、一写多读、多写多读。多写区分同键和异键、整体覆盖与独立补丁，按实际提交顺序回放。另测新增、删除、启停、合成凭据和私网策略变化、重发、失败、回滚、陈旧租约、健康继承、关闭、恢复和启动。
4. 沿 ConfigPatcher、SearchHandle 的 preflight_patch、apply_config、apply_persisted、rebuild、prepare、publish、Inputs 的 capture 和 agrees、build_for_reload 到目录、所有权树与投影。区分解析、密钥查询和摘要、预检临时构造、真实工厂调用、成功和失败、复用、投入使用及析构。分开计 Arc 变化、变版行、目录提交与 revision 推进、树与绑定 nonce、路由发布和通知。分别复核直接应用与持久化路径的 0/1/N 和 0/2/2N 历史计数。单独研究预检复用的失效条件，读写候选不捆绑。
5. 每读记录进程、运行、连接、读者、序号、关联写、时间、版本向量、整批标识、完整有序 ID、行数、摘要、cursor、异常和超时。客户端在途、服务端在途、真实等锁分报。使用同进程单调时钟或有误差界的关联，禁止相减未同步的时钟。区分排队唤醒、早期查找、最终 map_entries、树访问、过滤与授权、逐行映射及分配、状态合并与重试、排序、schema、响应构造、JSON 编码、传输与清理。记录 CPU、RSS、内存压力及插桩开销。嵌套阶段列包含时间与独占时间，保留未解释余量。
6. 对同一请求的耗时 D，分别计算实测等待区间并集 W 和读窗口与写持锁区间的交集并集 O。分别重排 D−W、D−O 后再取分位数。按锁分层，重叠去重，不能相加扣两次。它们是敏感性分析。用独立对照验证因果，例如固定行集、改变竞争窗口，或在相同授权及结果下隔离编码。对同组慢读报告阶段占比及新旧批构成，分开报告固定构成与自然混合。禁用分位数相减、累计占比或一写三读总时长推导单读收益。
7. 分别构建原版和每个独立候选的优化无内部插桩版、独立诊断版，统一参数和依赖。主测只比同口径无插桩。构建全部结束再计时，记录其他构建与负载。遇干扰等待、保留整组并按预定规则整组重跑。每格预热 ≥5、正式 ≥30。原版 A/A 独立进程 ≥5 对，初筛 ≥5 对，生产候选主测 ≥20 对，再另起进程复测 ≥5 对。交替和反序，保留每轮与合并读写 p50/p95/p99、范围、配对胜平负、效应量与不确定性。按进程对处理相关性。30 样本最近秩 p99 就是最大值，单独增加尾部样本并检验稳定性。不能证明稳定改善就报告不确定。

Freeze hypotheses, exclusions, thresholds and a reproducible arrival schedule before comparisons. Separate no-writer, simultaneous, open-loop offset and forced diagnostic schedules. Report planned and actual arrivals, missed work and batch coverage. Measure the matrix above with matched plain and diagnostic builds. Count work at each actual boundary and replay every read in commit order. Distinguish timing domains, nested work and batch composition. Recompute quantiles after each individual deduction and test causal claims with separate controls. Follow the sampling minima above and report paired process-level uncertainty. Never infer a speedup from diagnostic shares.

## 正确性和取舍 / Correctness and decisions

- Rust Core 独占状态和授权，保持 Capability 发现、调用和替换、共享 Panel 与宿主边界。保留签发树、OwnerRef、LifetimeScope、VisibilityScope、两类 nonce、陈旧令牌检查、完整预检、失败回滚、版本耗尽、错误优先级、通知和生命周期。不得部分发布、让旧授权复活、错误复用、遗漏更新或成功后读回已过期状态。不能把 cursor 当目录 revision，不能用前后快照代替过程证据。
- 诊断只在测试或隔离副本中。先让反例失败再修复，保留正向样本及变异结果。覆盖缺失、重复、串进程或读者、乱序时间、计划和实际错配、虚构竞争、阶段缺失或重复扣除、错误 ID/批次/版本/行数/摘要/cursor、空响应、假 noop、临时构造后丢弃、中间重复提交、部分发布、旧令牌放行和失败残留。兼容已有合法日志或明确分版入口。旧日志没有的字段标为未知。
- 对照保留原实现、减少树或映射重复工作、简化响应准备、调度或等待等方向，比较同一负载和正确性成本。先试最简单、能删除重复工作的独立候选。仅有新证据才研究原子发布或锁结构，禁止预设缓存、RCU、ArcSwap、分片、后台线程或延迟回收值得引入。只保留通过预定门槛且无正确性、写侧、资源或相邻路径不可接受回退的候选。其余撤回并留 diff。允许只交付工具、测试与结论。100 倍和减半只是远景。

Preserve Core authority, capability contracts, exact visibility, issuer and lease identity, rollback, exhaustion, error order and complete committed snapshots. Use versioned test-only diagnostics with positive fixtures and red-to-green mutations for every failure class above. Evaluate isolated simplifications against keeping the current code. Reject unsupported complexity, regressions or changes to semantics. A tooling-only result is valid.

## 验收与交付 / Verification and delivery

- 当前原版及最终版本各跑 `RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=8`，再清除 RUST_MIN_STACK 与 RUST_TEST_THREADS，默认栈和线程完整复测。两份日志分别运行 `python3 scripts/check_core_regressions.py core <log> --platform macOS`。若换平台用实际平台并列未验证项。单列忽略项、夹具和失败。包括历史不稳定的 `gateway::handlers::runtimes::tests::test_install_failed_event_carries_stderr_field`，保留原始错误、退出码、隔离复现和同二进制重试，不放宽超时，不以旧数量验收。
- 跑 Capability、ProviderRegistry、OwnershipTree、ProjectionHost、SearchHandle、Gateway capabilities、ChannelRegistry、Memory 跨树、projection 示例、provider_delta_matrix、resource_timings、discovery_matrix、mounted_contention、controlled_discovery 与第三阶段相关探针。逐份检查诊断补丁适用条件，执行 `git apply --check`、Python 自测、Capability/RPC 接线审计、`cargo fmt --all -- --check` 和相关 Clippy。
- 实际构建并启动 aleph-server。在同一进程中用授权连接跑千后端 noop、仅路由、单变、全变、并发补丁和发现，复核完整顺序、摘要、版本和 cursor。Channel 0/1/16/128 同连接跑过滤、全量 describe 及 list。验 Webhook 签名与替换、飞书可信往返、授权轮换、降权、停用、重绑与当前网络启停及绑定。客户端窗口只证明在途。若无法取得服务端证据，明确限制。
- 在 docs/superpowers 的 specs、plans、runs 使用实际日期与唯一后缀写双语设计、计划、报告，更新相关架构及定位文档，刷新相关 Graphify 并核对源码。保留原始行、命令、退出码、环境、二进制哈希、候选 diff、完整表、失败与排除组、撤回、审阅处置、复跑命令和 SHA-256 清单。新进程验证全部清单并重算回放表。分别统计生产、测试、工具和文档的增删及净变化。
- 报告与最终回复直接回答每种更新的真实构造、复用、版本推进和通知次数，状态与令牌是否保留，成本如何随规模变化，各窗口的新旧批次及原子性依据，读尾来自何处，真实服务与探针是否一致，是否需改发布机制，候选取舍、复杂度、未验证范围、下一步和可推翻结论的新证据。附路径、分支、起止 SHA、测试、原始证据与清单。最终保留本地分支等待审阅。

Run both full Core configurations, regression checks, targeted suites, probes, audits, formatting, lint and actual Gateway fixtures above. Preserve initial failures and compare retries with baseline. Deliver bilingual design, plan, report and updated references. Verify hashes and replay in a fresh process. Report actual work, version and notification counts, atomicity evidence, tail attribution by arrival window, rejected alternatives, code churn by category, limits, falsifiers and next steps. Include commit IDs and durable evidence locations.

## 必读资料 / Required reading

在开工检出中完整阅读下列资料，以及第六轮提示所列的设计、计划和引用。核对第三阶段报告的配套表与当前入口。遇到路径迁移，按 Git 历史和符号追踪。历史分支、日期、工作树和数字仅供追溯，以本轮指令及实际检出为准。

Read these sources, the linked round-six references including earlier designs and plans, and the pass-three tables. Trace moved paths by symbol and history. Prior task directions and counts are historical.

- **仓库与路由 / Repository**　[AGENTS.md](../../../AGENTS.md) · [SUBSYSTEM_ROUTING.md](../../../docs/reference/SUBSYSTEM_ROUTING.md) · [REDLINES.md](../../../docs/reference/REDLINES.md) · [ARCHITECTURE.md](../../../docs/reference/ARCHITECTURE.md) · [FEATURE_LOCATOR.md](../../../docs/reference/FEATURE_LOCATOR.md)
- **第六轮 / Round 6**　[2026-12-13-zahir-provider-incremental.md](../../../docs/superpowers/prompts/2026-12-13-zahir-provider-incremental.md) · [2026-12-14-zahir-provider-incremental-design.md](../../../docs/superpowers/specs/2026-12-14-zahir-provider-incremental-design.md) · [2026-12-14-zahir-provider-incremental.md](../../../docs/superpowers/plans/2026-12-14-zahir-provider-incremental.md) · [2026-12-13-zahir-provider-incremental.md](../../../docs/superpowers/runs/2026-12-13-zahir-provider-incremental.md)
- **并行集成 / Integrated work**　[2026-12-13-zahir-provider-pass3.md](../../../docs/superpowers/prompts/2026-12-13-zahir-provider-pass3.md) · [2026-12-13-zahir-provider-pass3-design.md](../../../docs/superpowers/specs/2026-12-13-zahir-provider-pass3-design.md) · [2026-12-13-zahir-provider-pass3.md](../../../docs/superpowers/plans/2026-12-13-zahir-provider-pass3.md) · [2026-12-13-zahir-provider-pass3.md](../../../docs/superpowers/runs/2026-12-13-zahir-provider-pass3.md)
- **历轮实测 / Earlier reports**　[2026-12-12-zahir-discovery-performance.md](../../../docs/superpowers/runs/2026-12-12-zahir-discovery-performance.md) · [2026-12-12-zahir-wire-and-replacement.md](../../../docs/superpowers/runs/2026-12-12-zahir-wire-and-replacement.md) · [2026-12-12-zahir-discovery-lock-contention.md](../../../docs/superpowers/runs/2026-12-12-zahir-discovery-lock-contention.md) · [2026-12-13-zahir-replacement-write-lock.md](../../../docs/superpowers/runs/2026-12-13-zahir-replacement-write-lock.md) · [2026-12-12-zahir-provider-granularity.md](../../../docs/superpowers/runs/2026-12-12-zahir-provider-granularity.md) · [2026-12-13-zahir-atomic-publication.md](../../../docs/superpowers/runs/2026-12-13-zahir-atomic-publication.md)
- **契约与目录 / Contracts**　[provider_registry.rs](../../../src/capability/provider_registry.rs) · [ownership.rs](../../../src/capability/ownership.rs) · [owned_resource.rs](../../../src/capability/owned_resource.rs) · [provider.rs](../../../src/capability/provider.rs) · [zahir_facade.rs](../../../src/capability/zahir_facade.rs) · [projection_host.rs](../../../src/capability/projection_host.rs)
- **配置与 Search / Configuration and Search**　[handle.rs](../../../src/search/handle.rs) · [registry.rs](../../../src/search/registry.rs) · [factory.rs](../../../src/search/factory.rs) · [capability.rs](../../../src/search/capability.rs) · [patcher.rs](../../../src/config/patcher.rs) · [live_apply.rs](../../../src/config/live_apply.rs)
- **发现与发布 / Discovery and publication**　[capabilities.rs](../../../src/gateway/handlers/capabilities.rs) · [channel_registry.rs](../../../src/gateway/channel_registry.rs) · [publication.rs](../../../src/gateway/channel_registry/publication.rs) · [capability.rs](../../../src/gateway/channel_registry/capability.rs)
- **探针 / Probes**　[provider_delta.rs](../../../src/gateway/handlers/capabilities/resource_probe/provider_delta.rs) · [discovery.rs](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) · [mounted.rs](../../../src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs) · [pass3.rs](../../../src/gateway/handlers/capabilities/resource_probe/discovery/pass3.rs)
- **回放和计量 / Replay and measurement**　[provider_replay.py](../../../scripts/provider_replay.py) · [measure_provider_updates.py](../../../scripts/measure_provider_updates.py) · [test_provider_updates.py](../../../scripts/test_provider_updates.py) · [measure_resource_discovery.py](../../../scripts/measure_resource_discovery.py) · [measure_resource_discovery_pass3.py](../../../scripts/measure_resource_discovery_pass3.py) · [analyze_resource_contention.py](../../../scripts/analyze_resource_contention.py) · [test_measure_resource_discovery.py](../../../scripts/test_measure_resource_discovery.py) · [test_measure_resource_discovery_pass3.py](../../../scripts/test_measure_resource_discovery_pass3.py)
- **诊断与审计 / Diagnostics and audits**　[resource_discovery_trace.patch](../../../scripts/resource_discovery_trace.patch) · [resource_discovery_trace_pass3.patch](../../../scripts/resource_discovery_trace_pass3.patch) · [resource_discovery_contention.rs](../../../scripts/resource_discovery_contention.rs) · [capability_wiring_audit.py](../../../scripts/capability_wiring_audit.py) · [rpc_wiring_audit.py](../../../scripts/rpc_wiring_audit.py) · [check_core_regressions.py](../../../scripts/check_core_regressions.py)
- **实服 / Live QA**　[measure_provider_updates.py](../../../qa/channels/measure_provider_updates.py) · [test_provider_updates.py](../../../qa/channels/test_provider_updates.py) · [measure_search_publication.py](../../../qa/channels/measure_search_publication.py) · [test_measure_search_publication.py](../../../qa/channels/test_measure_search_publication.py) · [measure_channel_discovery.py](../../../qa/channels/measure_channel_discovery.py) · [webhook_provider_lifecycle.py](../../../qa/channels/webhook_provider_lifecycle.py) · [feishu_provider_lifecycle.py](../../../qa/channels/feishu_provider_lifecycle.py) · [gateway_authorization.py](../../../qa/gateway_authorization.py) · [gateway_network_live.py](../../../qa/gateway_network_live.py) · [gateway_network_bind.py](../../../qa/gateway_network_bind.py)
