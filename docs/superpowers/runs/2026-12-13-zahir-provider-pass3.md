# Zahir 第三轮实测 / Zahir pass 3 measurements

> 以下复现命令使用历史检出自带的脚本、补丁和探针名。合入 main 后，第三轮使用 [独立驱动](../../../scripts/measure_resource_discovery_pass3.py) 与 [独立补丁](../../../scripts/resource_discovery_trace_pass3.patch)。对当前版本做诊断时，将下文的 `discovery::discovery_matrix`、`discovery::controlled_discovery_matrix` 和 `provider_delta::provider_delta_matrix` 分别换成 `discovery::pass3::pass3_discovery`、`discovery::pass3::controlled_pass3_discovery` 和 `provider_delta::pass3_provider_delta`。
> The reproduction commands use scripts, patches and probe names from the historical checkouts. For current builds use the separate pass 3 driver and patch with the three updated probe paths above.


[设计 / Design](../specs/2026-12-13-zahir-provider-pass3-design.md) · [计划 / Plan](../plans/2026-12-13-zahir-provider-pass3.md) · [上轮结果 / Previous run](2026-12-12-zahir-provider-granularity.md)

本轮交付修复了 Channel 写入成功后可能读不到有效实例、退役入口仍能发送、旧 Search 探测误标同名后端和 MCP 就绪连接继续访问已撤回子项的问题。**未达到 100 倍提速和生产代码减半。** 千项轮换含释放的中位数首轮降低 2.13%，复测升高 0.88%，终审修正后再测升高 1.16%。密集双读的第二个编码线程在复测五对全部变慢。生产 Rust 从 24,828 行增至 26,226 行，增加 5.63%。保留正确性修复，撤回未通过验收的性能方案。

This round fixes visibility after acknowledged Channel writes, retired dispatch, stale Search verification after recreation and revoked items on live MCP connections. **Neither the 100× speed target nor halving production code was achieved.** Median thousand-entry rotation including release fell 2.13% initially and rose 0.88% on repeat and 1.16% in the final check. The second dense reader encoded more slowly in all five repeat pairs. Production Rust grew 5.63% across the changed paths. Keep correctness fixes and reject the performance trials.

基线 A 为开工时本地 main `9ff4ada520ed1d061d9ea7f287ae98c65710f50e`，含 `45f1641730`。以下试验分开标识。原始回执路径相对本工作树的 `.superpowers/pass3/`。每项计时使用本地合成数据，时间单位为毫秒。除另行标注的 MCP 目录探针和真实传输外，每组预热 5 次后保留 30 次，分位数取升序第 ceil(n×q) 项。同一组内的预热不计入样本。

A is the local main at start, including pass 2. The paths below refer to untracked evidence inside this checkout. The trials use synthetic fixtures. Times are in milliseconds. Except for the separately specified MCP catalogue and live transport runs, each group discards five warmups and retains thirty observations. Quantiles use nearest rank. Keep the diagnostic runs, independent optimizations and integrated product comparisons separate.

## 发现与替换 / Discovery and replacement

调用者经 [RPC](../../../src/gateway/handlers/capabilities.rs) 获得作用域，经 [宿主](../../../src/capability/projection_host.rs) 读动态状态，经 [Facade](../../../src/capability/zahir_facade.rs) 和 [Registry](../../../src/capability/provider_registry.rs) 过滤可见资源、复核授权和排序。目录探针在内存里调用发现并独立编码。真实协议往返还包括调度、封包和传输。 / The RPC resolves the caller scope. The host joins dynamic state with the facade and registry view. Scope filtering, live authorization and ordering precede serialization. In-process discovery and encoding exclude transport, framing and RPC scheduling.

### 单轮基线 / Single baseline run

`matrixA4` 是基线产品搭配 T2 夹具，未插桩。下表各 30 次。 / Baseline production with the T2 fixture, uninstrumented, 30 samples per row.

| 场景 / Case | 发现 / Describe p50 | 编码 / Encode p50 |
|---|---:|---:|
| 真空目录 / Empty registry | 0.00342 | 0.00264 |
| 千项无命中 / 1,000 misses | 0.05897 | 0.00327 |
| 稀疏 / Sparse | 0.11434 | 0.11506 |
| 密集 / Dense | 5.02967 | 10.99108 |
| 频道 / Channels | 1.52841 | 2.07946 |

前两行都只返回 67 字节。扫描空结果仍有成本。密集返回时编码耗时超过目录读取。分开计时的中位数不可直接相加。插桩运行 `logs/traceA4-verify/` 中，密集样本所有权树取锁中位数 0.052445，发现总耗时中位数 7.95487。这些样本不足以把历史回退归因于锁，也没有支持替换逐项授权的证据。

Both empty responses contain 67 bytes. A miss still pays for traversal. Dense encoding exceeds discovery here. Do not add separate medians. The traced dense run measured a median 0.052445 for ownership lock acquisition and 7.95487 for discovery. This cannot identify the cause of the historical regression or justify changing per-entry authorization.

### 撤回的 Browser 改动 / Rejected browser change

`browser-trial.patch` 在 Browser 来源缺席时跳过一次查表。每次少四次分配、60 字节。受控实验用有界事件和失败的 try_read 或 try_write 证明阻塞位置。写者先行时，入口等待中位数 6.767 → 0，扫描等待 0.00052 → 7.005。人为暂停只用于验证交错。 / Skipping an absent Browser lookup saved four allocations and 60 bytes. Bounded events and failed lock attempts establish order. With the writer first, entry wait moved to the scan. The forced pause measures an interleaving, not organic latency.

`browser-opt/` 使用 opt-level 1 及关闭调试断言的定向程序。20 对交替、每侧每项 600 个样本。 / Optimized focused binaries at level 1 with debug assertions off, 20 alternating pairs, 600 samples per side and case. These are not full release builds.

| 发现 / Describe | A p50 | 试验 / Trial p50 | A p95 | 试验 / Trial p95 | 胜 / Wins |
|---|---:|---:|---:|---:|---:|
| 真空 / Empty registry | 0.001110 | 0.000974 | 0.004164 | 0.002260 | 18/20 |
| 密集 / Dense | 3.953066 | 3.956840 | 4.237077 | 4.348744 | 8/20 |
| 频道 / Channels | 1.248690 | 1.270767 | 1.384094 | 1.694618 | 6/20 |

独立调试复测 `logs/browser-debug-clean.csv` 依次胜 5、2、3 对，共五对。另一次调试组与构建重叠，单列排除。试验代码已撤回。 / Independent debug repeat wins in the same order were 5, 2 and 3 out of five. A separate debug run overlapped compilation and was excluded. The trial failed the retention rule and was removed.

### 全量轮换 / Full rotation

`logs/trace4c-search/all.csv` 的 Search 100、1,000 项全换更新中位数为 443.818、4,467.061。按样本计算构造耗时占比，中位数分别为 98.58%、98.54%。`logs/trace4c-run/trace.csv` 的密集同 ID 替换写锁持有中位数为 12.201，所有权提交 9.230，写锁等待 2.841。替换在锁外已有准备阶段。提交时仍需验证令牌、版本、过期和冲突。未把这些检查提前。

Search factory time accounted for a median 98.58% and 98.54% of each full update at 100 and 1,000 entries. Dense same-ID replacement took a median 12.201 holding the lock, including ownership commit (median 9.230), with median write wait 2.841. Existing preparation precedes the lock. Commit still checks validity, version, expiry and conflicts.

同一程序的 100 项两进程重叠对照 `logs/trace4c-search/overlap.csv` 中，两进程中位数分别为 478.010、480.538，串行 449.060、462.550。另有编译负载。该对照说明重叠影响两侧，无法判定上轮方向反转的原因。 / Two overlapping processes of the same build measured medians of 478.010 and 480.538 against 449.060 and 462.550 sequentially. Other compilers were active. The experiment cannot explain the historical reversal.

### TLS 隔离 / TLS isolation

[本地夹具 / Local probe](../../../scripts/zahir_transport/run.py) 使用实际依赖 reqwest 0.13.5、native-tls 0.2.18 和 OpenSSL 3.6.3。独立连接器在撤掉临时根证书后 3/3 拒绝，克隆连接器使用独立 TCP 连接且没有会话恢复，仍 3/3 接受。故意共用连接池也 3/3 接受。下一批均拒绝。独立池不足以隔离可变信任库。保留逐后端连接器。Linux 本地测试覆盖主机名、重定向、代理、SNI、ALPN、超时和重试，见 `t5policy2/`。未在 Apple 或 Windows 上运行。

After removing the local root, independent connectors rejected 3/3. Cloned connectors accepted 3/3 on fresh TCP connections without session reuse. The pooled negative control also accepted 3/3. Fresh batches rejected the old root. The result rules out sharing mutable TLS trust state. Each backend still owns a connector. Loopback policy checks covered hostnames, redirects, proxy, SNI, ALPN, timeout and retries on Linux. Apple and Windows remain untested.

### 双线程候选 / Two-worker trial

在 CPU 4、5 上只给至少 100 个 Tavily 后端全部轮换的情况启用两名 Rayon 工作线程。每个后端保留单独的连接器。串行和双线程定向程序只差 `rayon-trial.patch`。五对 AB/BA 无构建重叠。每侧每项 150 个样本，独立解析核对了 219 个汇总指标的 65,700 个值，另核对 4,500 个响应摘要。下表单位为毫秒，含同一样本内更新和旧实例释放之和。

The trial enabled two workers only for full rotations of at least 100 Tavily backends, with independent connectors. The focused binaries differ only by the trial patch. Five alternating pairs ran on CPUs 4 and 5 without compilation. An independent parser checked 65,700 values across 219 metrics and 4,500 wire digests. The table uses milliseconds. Update plus release adds the two intervals within each sample before computing quantiles.

| 负载 / Case | 串行 / Serial p50 | 双线程 / Two p50 | 串行 / Serial p95 | 双线程 / Two p95 | 胜 / Wins |
|---|---:|---:|---:|---:|---:|
| 100 更新 / Update | 323.478 | 166.646 | 346.101 | 177.600 | 5/5 |
| 100 含释放 / With release | 357.619 | 201.128 | 381.680 | 212.050 | 5/5 |
| 1,000 更新 / Update | 3,227.439 | 1,641.246 | 3,274.593 | 1,713.824 | 5/5 |
| 1,000 含释放 / With release | 3,562.232 | 1,980.642 | 3,615.327 | 2,049.625 | 5/5 |
| 1,000 单改时连续读三次 / Three sequential reads during one edit | 5.373 | 5.809 | 9.142 | 9.874 | 0/5 |

最后一行由一个读线程连续读取三次并累加，同时只轮换 alpha。五对中位数范围分离，读取 p95 同向变差。这里未执行全换并行分支，差异无法归因于并行构造。按预先约定的保护条件撤回。每进程 CPU 秒中位数 152.544 → 153.818，峰值 RSS 最大值 1,441,508 → 1,438,016 KiB。构造成本能并行分摊，但整体收益没有通过验收。试验保存在本地，生产版本继续串行。 / The last row sums three reads on one thread while only alpha rotates. It had disjoint median ranges and a worse pooled p95. This case did not enter the parallel builder and cannot establish causation. This violates the protected-read criterion. Median process CPU seconds rose from 152.544 to 153.818. Maximum RSS was 1,441,508 and 1,438,016 KiB respectively. Keep the experiment in local evidence and retain serial production behavior.

## 回归与取舍 / Regression evidence

| 场景 / Case | 修正前 / Before | 交付行为与自动验证 / Contract and regression |
|---|---|---|
| Channel 成功后首读 / First read | 单线程让写入先于异步投影，首读返回零行。 / A single-thread schedule returned zero rows before projection. | [写入确认](../../../src/gateway/channel_registry/publication.rs) 在释放配置锁后等到相同或更新版本。后续写入打断读取时重新取批并复核权限。 / Wait outside config locks for this or a newer revision. Recheck the batch and authorization across a second write. |
| 关停和取消 / Shutdown and cancellation | 取消调用者可能遗留操作标记。独立驱动又会让关停后排队的启动继续。 / Caller cancellation could strand a marker. An owned driver could also start after closure. | [生命周期测试](../../../src/gateway/channel_registry.rs) 通过锁排队验证关闭后拒绝重新激活，仍可停止。操作结束后才释放预约。 / Queue activation behind close, allow stops and release the reservation after adapter completion. |
| Channel 撤回 / Retirement | 暂停适配器访问后，四种旧入口仍能提交。 / Four old paths submitted after retirement. | [直接、可取消、已批准和同名重建路径](../../../src/gateway/channel_registry/resource_matrix.rs) 在提交处校验原条目，已准入调用可完成。 / Recheck the original entry at submission. Previously admitted calls may finish. |
| Search 迟到探测 / Late probe | 同名重建后新后端被旧探测标为已验证。 / A late result verified a recreated backend. | [验证写回](../../../src/gateway/handlers/search_config/test.rs) 检查有效配置、实例标记和凭据版本，覆盖删除后重建与值恢复。 / Check the effective connection, instance marker and credential version, including removal and restoration. |
| MCP 长连接 / Ready connection | 两次访问已撤回子项仍到达模拟服务。 / Two revoked calls reached the mock. | [资源与提示词](../../../src/mcp/manager/test_support.rs) 按实际派发对象独立准入。精确资源优先，模板保留服务器同名前缀。重复变量回归覆盖编码、前缀长度和相邻展开。 / Admit the dispatched item. Prefer exact resources. Preserve literal server prefixes in templates. Test repeated values, encoding, prefix lengths and adjacent expansion. |

对 Channel，写成功的保证以已挂载的来源为限。等待发布、读时复验和角色约束不改变配置文件、Vault 或外部服务各自的提交边界。调用者取消后，已准入的适配器工作仍可能完成。受控回归能复现问题，真实基线五轮未观测到首读滞后，不能推算生产发生率。MCP 测试覆盖指定例子，未证明所有 URI 模板展开均可逆。

Channel success guarantees apply to a mounted source. File, vault and external commits remain separate. Admitted adapter work may finish after caller cancellation. The controlled test reproduced the visibility gap. Five live baseline cycles observed no stale first read, so they cannot establish a production frequency. The MCP examples do not establish general reversibility of URI template expansion.

## 来源与生命周期 / Source lifecycle

以下路径相对仓库。Zahir 的受管发布以来源为单位提交，成功变更推进目录并通知。保留项沿用原令牌。资源变化、配置变化、来源确认和 MCP 目录公告分别计数。 / Paths are repository-relative. Each source publishes its own changes. A changed owned batch advances the catalog and notifies subscribers. Retention preserves tokens. Count resource notifications separately from config events, source acknowledgements and MCP announcements.

| 来源与可组合子项 / Source and children | 构建、身份与保留 / Construction and retention | 准入、撤销和关闭 / Admission, revocation and close |
|---|---|---|
| [Search](../../../src/search/handle.rs) | `aleph/search/{providers,types,fallbacks}`。按有效凭据、连接和私网策略复用后端。路由单独更新。 / Reuse backends by effective credentials, connection and private-network policy. Routing changes separately. | [BoundSearchProvider](../../../src/search/capability.rs) 分别验具名、类型、兜底租约。拒绝后结束。持久撤权或销毁按精确令牌撤回。 / Check named, type and fallback leases separately. Stop on denial. Withdraw exact tokens after persisted revocation and on drop. |
| [Channel](../../../src/gateway/channel_registry/instances.rs) | 服务、平台和实例由同一 [ProjectionHost](../../../src/capability/projection_host.rs) 挂载。注册或声明代次决定实例身份。 / One host mounts service, platform types and instances. Registration or declaration generation identifies an instance. | [发布确认 / Publication](../../../src/gateway/channel_registry/publication.rs) 单独跟踪挂载和来源序号。派发复验当前入口，退役关闭新准入，已准入调用可完成。关闭唤醒等待者并撤回注册。 / Ack by mount and sequence. Check the selected entry at dispatch. Retirement fences new calls. Admitted work may finish. Close wakes waiters and withdraws bindings. |
| [Fetch](../../../src/gateway/handlers/fetch_config/source.rs) | `aleph/fetch/backends`。按已保存连接构造管理资源。 / Build management resources from saved connections. | 管理操作复核租约。删除或关闭撤回，配置事件另发。直接抓取继续固定 DNS。 / Management checks leases. Withdrawal follows deletion or close. Config events stay separate. Direct fetch keeps DNS pinning. |
| [LLM](../../../src/thinker/llm_binding.rs) | `aleph/llm/providers`。提供商修订绑定真实传输。 / Bind the provider revision to its transport. | 缓存链、故障切换逐次准入。流持有调用凭证。修订替换或关闭撤回旧租约。 / Recheck cached chains and failover. Streams retain the call guard. Replacement or close retires old leases. |
| [Generation](../../../src/generation/registry.rs) | `aleph/generation/providers`。主项决定修订，别名共享同一后端。 / The primary owns a revision shared by aliases. | 首次轮询检查准入。端点和音色操作沿用主项授权。删除主项或关闭同时影响别名。 / Check admission on first poll. Endpoints and voices use primary authority. Aliases follow primary deletion and close. |
| [Embedding](../../../src/memory/embedding_manager.rs) | 已保存项 `aleph/embedding/providers` 与运行项 `aleph/embedding/runtime` 分开构造。 / Separate saved and running identities. | 使用对应租约。保存、重启与关闭分别验证，撤回时联动依赖项。 / Check the appropriate lease. Distinguish save, restart and close. Retire dependent entries with their source. |
| [MCP](../../../src/mcp/manager/provider_catalog.rs) | 工具沿用 Tool Registry。Resource、Template 和 Prompt 按连接及目录修订构造完整 ID 和独立令牌。 / Tools use Tool Registry. Resources, templates and prompts have full IDs and individual tokens per connection and catalog revision. | [逐项准入 / Admission](../../../src/mcp/manager/provider_binding.rs) 复验连接快照和所选项，优先具体资源。公告阻止读取旧批，提交替换整批，退役撤回该连接的令牌并通知。 / Check the connection snapshot and selected item. Prefer concrete resources. Announcement fences old reads. Commit replaces the batch. Retirement withdraws connection tokens and notifies watchers. |

[OwnedDelta::withdraw](../../../src/capability/owned_resource.rs) 替换 Search 单项撤销和析构、[ResourceSet](../../../src/capability/resource_set.rs) 单项撤销和析构、宿主撤回这五处重复构造。Channel 采用标准迭代器分组，保留自身代次比较。MCP 继续按连接持有所有权。重试、别名和连接池均未新增独立管理入口。 / Five identical withdrawal constructors in Search revoke and drop, ResourceSet revoke and drop, and host cleanup now share one constructor. Channel partitions with the standard iterator and retains its own generation test. MCP keeps connection ownership. Retries, aliases and pools gain no separate management surface.

## 终审修正 / Final review correction

终审发现 [MCP 模板匹配](../../../src/mcp/manager/provider_binding.rs)把路径值和带键名的查询文本直接比较，合法的 `docs://host/a?x=a` 被拒绝。交付修正 `5c7c886d090ecbc1bec2825eca5bc1780ae25fc3` 区分标量、列表与键值映射，先确定元素边界再解码。错误键名、顺序变化、编码逗号与列表分隔符混淆、已撤销模板均有回归断言。[公开工具测试](../../../src/mcp/manager/test_support.rs)核对实际请求及拒绝后的零派发。

The final review reproduced a legal repeated variable rejected across path and exploded query expressions. The correction distinguishes named values from map keys and preserves list order and escaped delimiters. Public tool tests check the dispatched URI and that mismatched or revoked reads send no request.

| 同一组测试 / Identical tests | 通过 / Passed | 失败 / Failed | 忽略 / Ignored |
|---|---:|---:|---:|
| 036b531d2b + 回归用例 / regressions · candidateRed9b | 183 | 2 | 5 |
| 修正后 / Fixed · candidate9 | 185 | 0 | 5 |

首份 candidateRed9 夹具撤权时漏加服务器前缀，不计入对照。改用生产 item_id 后，旧实现分别在匹配器和真实工具调用到达模拟服务前失败。定向复审提出的保留字符与点号展开反例均先复现再通过。额外交叉检查八种运算符的 5,632 个合成组合，零不符。回执见 `candidateRed9b/relevant/`、`candidate9/relevant/`、`candidate9/delivery9/` 和 `logs/cross9`。此修正只影响 MCP 模板与测试，下述 B 的性能、真实双通道和拆分测试均保留原版本归属，下节另列交付版本的实测。

The first fixture omitted the server prefix during revocation and was excluded. With the production item ID, both the matcher and public read reproduced the regression before the fix. Follow-up cases covered reserved input and dotted labels. All 5,632 synthetic combinations across eight operators matched expectations. Performance pairs, live transports and split suites below refer to B before this MCP-only correction. See the separate delivery check below for the final code.

## 交付版本复测 / Delivery revision check

C 为终审修正 `5c7c886d09`。复用开工 A 的测量程序 `serial5d`，与 `candidate9` 串行交替五对，CPU 4、5，双方都执行相同断言。`trial9/` 包含十份原始日志，70,200 个观测值中含 4,500 个响应摘要。独立复算与 219 项汇总一致。采样期间未观测到 Cargo 或 rustc，但主机有其他负载。完整分布见[矩阵](2026-12-13-zahir-provider-pass3-matrix.csv)中的 `trial9`。表中胜数按每对的中位数计算。

C includes the final MCP fix. Five serial AB/BA pairs used the same assertions on CPUs 4 and 5. Independent recalculation matched all 219 metrics from 70,200 observations including 4,500 wire digests. No compiler appeared during polling, though the host had other activity. Wins count pairs with a lower C median.

| 场景 / Case (ms) | A p50 | C p50 | A p95 | C p95 | C 胜 / Wins |
|---|---:|---:|---:|---:|---:|
| sparse/describe | 0.1357 | 0.1536 | 0.2223 | 0.2065 | 1/5 |
| dense/describe | 6.2675 | 6.2347 | 9.1746 | 9.3767 | 2/5 |
| channels/describe | 2.1650 | 2.1076 | 3.7522 | 3.0866 | 2/5 |
| reader2/serialize | 14.3388 | 15.8711 | 27.1599 | 21.1621 | 2/5 |
| during_write/replace | 13.8945 | 13.0543 | 23.9319 | 22.3129 | 3/5 |
| providers/100/all/update_and_release | 473.5716 | 452.8384 | 510.5848 | 503.5336 | 4/5 |
| providers/1000/noop/update_and_release | 13.9715 | 13.5214 | 17.7880 | 17.7652 | 5/5 |
| providers/1000/route/update_and_release | 17.1002 | 15.9358 | 21.1164 | 20.5192 | 5/5 |
| providers/1000/single/update_and_release | 23.0342 | 21.8637 | 26.4476 | 26.4754 | 4/5 |
| providers/1000/all/update_and_release | 4553.8696 | 4606.5119 | 4852.8751 | 4962.3946 | 1/5 |
| providers/1000/concurrent/three_reads | 8.9444 | 9.3229 | 16.4663 | 16.5234 | 3/5 |

106 个耗时指标均未达到 100 倍。千项全换含释放中位数增加 1.16%，只有一对更快。第二个读者的序列化中位数上升，p95 下降。按预设标准，本组没有稳定回退。只有百项重放的释放、千项重放的更新和更新加释放三项通过单轮收益门槛，与前两组的通过项没有交集。千项重放的两个指标重叠，不能累加。进程 CPU 时间中位数 197.46 → 196.13 秒，峰值 RSS 1,438,876 → 1,465,028 KiB。

None of the 106 timing metrics reached 100×. Full rotation of 1,000 entries including release rose 1.16% at the median. The second reader had a higher median serialization time and lower p95. No regression met the stability criterion in this run. Only the release phase of 100-entry replay and two overlapping measures of 1,000-entry replay passed the single-run gain criteria. None qualified in either earlier run. Median process CPU time fell from 197.46 to 196.13 seconds and peak RSS increased from 1,438,876 to 1,465,028 KiB.

### 最终双通道与原生测试 / Final transports and native tests

A 和 C 各先跑五轮，再追加十轮 AB/BA 交替冷启动，每轮在同一个 Core 上依次验证离线 IPC、并发 IPC 和 WebSocket、关闭网络后继续 IPC。每侧共 600 组操作员结果一致，成员受限条目和上游连接均为零。每端各 15 次创建和 15 次删除后首读全对，未重试。两侧 Search 目录的 Desktop 和 Gateway 检查均通过。C 的原生协议 460 项、服务生命周期 2 项、投影 8 项全部通过。定向程序再次通过 185 项，模板组合再次通过 5,632 项。拆分测试仍归属 B。C 的定向程序包含 B 三组中所有同名 `mcp::` 测试。

Each revision ran five cold starts and ten more in alternating order. All 600 operator comparisons per revision agreed, with no restricted member rows or upstream connections. Each transport returned the correct first response after all 15 creations and 15 deletions. Both Search catalogue checks passed on each side. C passed 460 native protocol, two server lifecycle and eight projection tests, plus a rerun of 185 focused tests and 5,632 synthetic cases. The extended suites remain specific to B. All their MCP test names are included in the C focused binary.

| [首读 / First read](2026-12-13-zahir-provider-pass3-first.csv) p50 (ms) | A × 5 | C × 5 | A × 10 | C × 10 |
|---|---:|---:|---:|---:|
| 创建 / Create IPC | 7.6446 | 5.7037 | 8.3794 | 4.3621 |
| 创建 / Create Gateway | 8.9630 | 3.2476 | 7.9753 | 3.4798 |
| 删除 / Delete IPC | 4.1634 | 6.4738 | 4.6984 | 5.6563 |
| 删除 / Delete Gateway | 3.1342 | 40.6797 | 2.8046 | 3.3833 |

删除后的 Gateway 首读至少 40 ms 的次数，首组 A 为 1/5、C 为 3/5，复测 A 为 0/10、C 为 2/10。40 ms 是观察后选取的描述界限。复测未重现中位数跳升，但仍有慢请求。客户端计时无法归因。独立 Channel RPC 每侧每档 200 次，0、1、16、128 项的响应字节分别为 30、663、10,179、81,327，双方相同。p95 毫秒依次为 A 1.9061、2.4958、5.0763、13.9454，C 3.1553、3.2388、4.9743、14.0112。

Gateway reads after deletion took at least 40 ms in 1/5 vs 3/5 first runs and 0/10 vs 2/10 repeats. This descriptive cutoff was selected after observing the data. The median spike did not recur, but slow responses remain unexplained. Separate Channel RPC runs used 200 requests per size and revision. Response sizes matched at all four sizes.

### MCP 目录 / MCP catalogue

[既有探针](../../../qa/mcp_provider/zahir_catalog_probe.rs)在每组每侧预热 16 批、保留 101 批。发布每批一次，其他操作在条目少于 100 时每批 16 次，其余每批一次。下表取每个进程批均耗时的中位数，再取五个进程的中位数。[逐对数据](2026-12-13-zahir-provider-pass3-catalog.csv)中 p95 同样取五个进程各自 p95 的中位数，单位纳秒。各进程断言目录大小、命中、未命中、有效及过期租约。该探针不计 URI 派发和上游耗时。

The probe discards 16 batches and retains 101. Publication runs once per batch. Other operations run 16 times per batch below 100 entries and once otherwise. The CSV gives the median of five process-level quantiles in nanoseconds per operation. The probe asserts result counts, hits, misses and live and stale leases. It excludes URI dispatch and upstream latency.

| 千项 / 1,000 entries, p50 (ms) | A 先 / A starts | C | A 复测 / C starts | C |
|---|---:|---:|---:|---:|
| 1 个服务发布 / Publish, 1 server | 12.7606 | 15.9099 | 15.7223 | 15.4951 |
| 1 个服务发现 / Describe, 1 server | 2.6016 | 2.6337 | 2.5822 | 2.5976 |
| 4 个服务发布 / Publish, 4 servers | 16.1349 | 15.6852 | 15.0543 | 15.3752 |
| 4 个服务发现 / Describe, 4 servers | 2.7129 | 2.6439 | 2.7279 | 2.6335 |

首组汇总脚本误判小目录发布批次，修正后复用同一份成功日志。反向汇总最初假定 A 先运行，修正后从头跑完独立五对。交替顺序的两组发布中位数变化方向相反。单服务发布 p95 首组五对均变慢，复测三对变慢。保留两组分布，不作稳定收益判断。

The first aggregation initially misclassified publication batch size. Reprocessing used the same successful log. The reverse-order aggregator initially assumed A ran first. Its replacement ran five fresh pairs. Publication medians changed direction on repeat. Single-server publication p95 rose in all five initial pairs and three repeat pairs. No stable gain is inferred.

## 终审前产品对照 / Integrated comparison

B 为 `2c1e2e7ef0eb76724918d9816f0dd167e2473da0`。A 的定向程序 `serial5d` 从 `a4e4eee07f` 提取，产品代码与开工 A 一致，补入本轮对称测试夹具。B 的定向程序为 `candidate8`。两侧均按 Cargo 的相同依赖和编译参数构建，仅屏蔽无关测试入口。Linux x86-64，i9-13900H，rustc 1.99.1，调试配置关闭增量编译和调试符号。每侧五个独立进程，交替执行 AB 和 BA，CPU 4、5。每侧每项 150 个计时样本。每轮记录进程 CPU 时间、峰值常驻内存、系统负载和编译进程。

The baseline test vehicle adds the same measurement fixtures to the original product. The integrated candidate uses the source revision above. Both use matched Cargo inputs and focused test selection. These debug binaries run on CPUs 4 and 5 with incremental compilation and debug symbols off. Each case contributes 150 observations per arm in five independent alternating pairs. Process times and maximum resident sizes include setup and teardown. See `trialFinal/manifest.json` and `logs/sources-final.json` for build identity.

| 场景 / Metric | A p50 | B p50 | A p95 | B p95 | p50 A/B | B 胜 / Wins |
|---|---:|---:|---:|---:|---:|---:|
| true_empty/describe | 0.00529 | 0.00441 | 0.00788 | 0.01547 | 1.2007 | 4/5 |
| empty/describe | 0.06646 | 0.06498 | 0.10872 | 0.09447 | 1.0229 | 3/5 |
| sparse/describe | 0.14431 | 0.14269 | 0.23667 | 0.26345 | 1.0113 | 2/5 |
| dense/describe | 6.42336 | 6.25048 | 9.24402 | 9.57670 | 1.0277 | 3/5 |
| dense/serialize | 13.59598 | 14.40279 | 17.77973 | 18.33781 | 0.944 | 1/5 |
| channels/describe | 2.39106 | 2.30372 | 3.58845 | 3.09527 | 1.0379 | 3/5 |
| during_write/describe | 8.36014 | 8.32288 | 18.73193 | 20.23805 | 1.0045 | 2/5 |
| during_write/replace | 11.75966 | 11.58889 | 23.96401 | 22.47218 | 1.0147 | 2/5 |
| providers/1/all/update_and_release | 4.96671 | 5.29219 | 6.92683 | 7.50561 | 0.9385 | 0/5 |
| providers/2/route/update_and_release | 0.06841 | 0.07821 | 0.11095 | 0.12669 | 0.8747 | 2/5 |
| providers/100/all/update_and_release | 469.48630 | 477.17873 | 498.23691 | 511.64972 | 0.9839 | 1/5 |
| providers/1000/noop/update_and_release | 13.85550 | 13.48119 | 23.76028 | 17.78699 | 1.0278 | 4/5 |
| providers/1000/route/update_and_release | 16.60929 | 16.19855 | 21.34112 | 20.66829 | 1.0254 | 4/5 |
| providers/1000/single/update_and_release | 23.74095 | 22.67519 | 29.02275 | 27.09017 | 1.047 | 2/5 |
| providers/1000/all/update_and_release | 4699.05173 | 4598.80188 | 4944.77468 | 4847.40031 | 1.0218 | 5/5 |
| providers/1000/concurrent/three_reads | 8.78493 | 9.19679 | 16.10405 | 17.68916 | 0.9552 | 2/5 |

- A · CPU 中位数 / median CPU 199.322 s · 峰值 / maximum RSS 1,453,944 KiB
- B · CPU 中位数 / median CPU 197.505 s · 峰值 / maximum RSS 1,467,740 KiB
- 双侧分离且尾延迟上升 / Disjoint slower medians and worse p95 · 0
- 双侧分离且尾延迟不升 / Disjoint faster medians with no p95 loss · 2 · providers/1000/all/update, providers/1000/all/update_and_release

[分位数和各对中位数 / Quantiles and pair medians](2026-12-13-zahir-provider-pass3-matrix.csv) · [诊断分项 / Diagnostics](2026-12-13-zahir-provider-pass3-diagnostics.csv)

矩阵的单位列适用于延迟、字节和计数。a_sections_s 与 b_sections_s 表示按实测区间估算的每秒处理段数，排除夹具准备和样本间空隙。诊断文件中的 candidate 仅指已撤回的 Browser 试验。/ The unit column covers times, sizes and counts. Columns ending in sections_s give measured sections per second excluding setup and inter-sample gaps. The diagnostic candidate label refers only to the rejected Browser experiment.

### 独立复测 / Independent repeat

两轮各包含 106 个耗时指标。按 p50 的 A/B 计算，最大比值首轮为 1.3322（真正空目录编码），复测为 1.3571（100 项单改时连续三读）。两轮均有 0/106 达到 100 倍。核对五组实验共 80 份日志的测试结果，文件摘要和按样本编号重排的发现计时摘要均无重复。

Each run contains 106 timing metrics. The largest median A/B ratios were 1.3322 for empty-directory encoding and 1.3571 for three reads during a single edit at size 100. Zero of 106 metrics reached 100× in either run. All 80 logs across five experiments had successful test summaries, distinct file digests and distinct digests for discovery timings ordered by sample ID.

相同二进制，重新启动十个进程，重复五对。两轮各核对 65,700 个指标值和 4,500 个响应摘要。按两秒间隔采样，计时期间没有采到编译进程。复测中每进程 CPU 秒中位数为 199.554 → 202.184，峰值 RSS 最大值为 1,445,796 → 1,448,884 KiB。 / Ten new processes repeated five pairs on the same binaries. An independent parser checked 65,700 values and 4,500 digests in each run. Two-second load samples recorded no compilers during measurement. The repeat used median process CPU seconds of 199.554 and 202.184, with maximum RSS of 1,445,796 and 1,448,884 KiB.

| 复测 / Repeat | A p50 | B p50 | A p95 | B p95 | B 胜 / Wins |
|---|---:|---:|---:|---:|---:|
| sparse/describe | 0.1398 | 0.1505 | 0.2158 | 0.2225 | 2/5 |
| dense/describe | 6.3026 | 6.5363 | 9.2442 | 10.9221 | 2/5 |
| dense/serialize | 12.8894 | 14.3684 | 17.4557 | 18.3804 | 1/5 |
| reader2/serialize | 12.7964 | 16.6212 | 21.8587 | 32.4392 | 0/5 |
| channels/describe | 2.1784 | 2.1706 | 3.1450 | 3.1438 | 3/5 |
| during_write/replace | 12.7065 | 13.0317 | 24.5105 | 23.6282 | 2/5 |
| providers/100/all/update_and_release | 482.7215 | 475.3272 | 518.9649 | 525.6468 | 2/5 |
| providers/1000/all/update_and_release | 4648.4650 | 4689.4138 | 5014.8526 | 5004.8995 | 2/5 |

接受提速需每对中位数都下降、候选范围与 A 完全分开、合并 p95 不升、受保护路径无稳定倒退且独立复测成立。首轮仅千项更新和含释放更新两个指标满足本轮数值条件，复测均未满足。第二个密集读线程编码在复测五对全部变慢，中位数区间 11.719–15.437 → 15.738–17.236，首轮区间重叠。两侧都返回 1,000 条、428,866 字节，非竞争读取的响应散列一致。[探针](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs)在发现返回后单独计时 `serde_json::to_vec`。双读用屏障同步起跑，线程标签无法表明谁先完成。不能根据此结果断言某把锁、调度或授权复核引起编码延迟。保留有回归证据的正确性修复，不宣称速度收益。

A speed claim requires all paired medians lower, disjoint ranges, non-increasing pooled p95, protected paths intact and a successful repeat. Only two thousand-entry update metrics cleared the numerical checks initially. Neither repeated. The second dense reader’s encoding regressed in every repeat pair. The median ranges overlapped in the first run. Each side returned 1,000 rows and 428,866 bytes with matching digests. Encoding starts after discovery. A barrier aligns starts without establishing completion order. The data do not isolate a lock, scheduling effect or authorization check as the cause. Retain the demonstrated correctness fixes without claiming a performance gain.

## 终审前真实传输 / Pre-review live transports

每侧五次独立 Core 冷启动。Desktop IPC 在网络关闭时可用。由 IPC 启用网络，再配对 Gateway WebSocket。每轮 40 组并发读取，随后关闭网络并复核 IPC。另跑两条 Search 目录脚本。/ Five independent offline starts per side. IPC enabled the network and paired the WebSocket. Forty comparisons per cycle preceded network shutdown and another IPC read. Both Search catalogue scripts ran separately.

| 成功返回后首读 / First read | A p50 | B p50 |
|---|---:|---:|
| channel-create ipc | 6.6294 | 5.0436 |
| channel-create gateway | 6.2769 | 2.5044 |
| channel-delete ipc | 4.1355 | 5.5810 |
| channel-delete gateway | 2.3891 | 3.1160 |

每侧 200 组操作员结果一致，成员受限条目和上游连接均为零。创建与删除后的首读各端各五次，均成功。下表为独立 Channel RPC，每种规模每侧 200 次。/ All 200 operator comparisons matched per arm. No restricted member rows or upstream connections. Five immediate reads per event and transport all passed. Separate Channel RPC runs used 200 requests per size and arm.

| 实例 / Instances | A p50 | A p95 | A bytes | B p50 | B p95 | B bytes |
|---|---:|---:|---:|---:|---:|---:|
| 0 | 1.3962 | 2.3850 | 30 | 1.2764 | 2.4531 | 30 |
| 1 | 1.3790 | 2.7382 | 663 | 1.5374 | 3.3488 | 663 |
| 16 | 2.7690 | 4.7722 | 10179 | 3.1180 | 4.9943 | 10179 |
| 128 | 9.8382 | 14.8899 | 81327 | 9.2930 | 13.7162 | 81327 |

## 验收范围 / What was tested

| 运行 / Run | 版本 / Revision | 通过 / Passed | 失败 / Failed | 忽略 / Ignored |
|---|---|---:|---:|---:|
| 原生协议 / Protocol | A | 460 | 0 | 0 |
| 原生协议 / Protocol | B | 460 | 0 | 0 |
| 服务生命周期筛选 / Server lifecycle filter | A | 2 | 0 | 0 |
| 服务生命周期筛选 / Server lifecycle filter | B | 2 | 0 | 0 |
| 投影示例 / Projection example | A | 8 | 0 | 0 |
| 投影示例 / Projection example | B | 8 | 0 | 0 |
| 前次复审修正前 / Pre-fix regressions · candidateRed8 | cf9a6fc0b1 + 回归 / regressions | 183 | 2 | 5 |
| 终审前定向 / Focused · candidate8 | B | 185 | 0 | 5 |
| 扩展分组 / splitGateway | B | 413 | 0 | 10 |
| 扩展分组 / splitState | B | 601 | 0 | 4 |
| 扩展分组 / splitModel | B | 762 | 0 | 1 |

每行是独立运行。存在重叠，不相加。A 和 B 均原生构建服务和 Desktop IPC 客户端。19 GiB 主机保留 2 GiB 可用内存。完整 Core 库测试构建时 A、B 分别在 2,069,136 和 2,096,644 KiB 可用时被保护程序终止（−15），均未生成可跑的完整库测试程序。扩大筛选的单一程序也在 2,096,668 KiB 中止。拆分使用真实 Cargo 参数与依赖，仅在临时源码副本禁用不相关测试属性。对照产品差异的 33 个源码路径核对其余代码和断言。只对 B 做扩展拆分。托管 CI 未运行。

Runs overlap and must not be summed. Both native servers and Desktop IPC clients built. The 19 GiB host stopped both full Core test builds and the wider single filtered build below the 2 GiB reserve. Neither arm completed the entire library suite. Split builds reuse Cargo arguments and dependencies, disabling unrelated test attributes in disposable copies. The comparison checked all 33 changed source paths for other edits. Extended splits cover B only. Hosted CI did not run.

candidateRed8 的两例红测分别为 `saved_probe_survives_unrelated_config_patch` 和 `template_operators_cannot_claim_other_paths`。前者要求无关设置变动不能使同一对象的探测失效，后者检查重复模板变量的合法边界。加入了长串、编码、同名服务器和公开工具调用的回归。更多证据见 `candidateRed8/relevant/receipt.json`、`candidate8/relevant/receipt.json` 和各拆分目录的 `extended/summary.json`。各目录的 `ignored-list` 记录逐项忽略名。标记忽略的三项基准另在配对实验执行。MCP 目录计时在交付复测中单列。真实账户和依赖已安装配套程序的用例仍未覆盖。

The two red cases checked unrelated config edits during a Search probe and legal variable boundaries during MCP resource admission. Regression coverage includes long strings, encoding, server prefixes and public invocation. The receipts above record results by name. Three ignored benchmarks ran separately in paired trials. The final check reports the standalone MCP catalogue benchmark separately. Real-account and installed companion scenarios remain outside coverage.

## 审计与索引 / Audits and index

| 审计 / Audit | A | B | 新增 / Added |
|---|---|---|---:|
| Capability、RPC、工具 / Tools | 通过 / Pass | 通过 / Pass | 0 |
| 文档 / Documentation | 667 失败 / failures, 24 提示 / advisories | 667 失败 / failures, 24 提示 / advisories | 0 |
| 事件 / Events | SubAgentTreeUpdate 缺生产者 / missing producer | 同左 / same | 0 |

在干净检出中使用同一版 `just`，按名称与重复次数对照。原有失败仍在。另在两侧保留 `graphify-out/` 时同为 669 项文档失败，增加的两条都来自未改动的 `NSH_PANEL_ROUND_TWO.md` 对本地证据目录的引用。[文档审计](../../../scripts/doc_wiring_audit.py)只检查已存在的顶层目录下的此类路径。初跑缺少 `just` 的结果不用于对照。没有更改审计基线。

Both clean checkouts used the same just executable. The comparison retains duplicates and matches each finding by name. With the local graph directory present on both sides, two extra references to an absent evidence directory in an unchanged NSH document raise both failure counts to 669. The path checker considers these references only if the top-level directory exists. An initial run missing just was excluded. Existing failures remain visible. Audit baselines are unchanged.

[功能定位](../../reference/FEATURE_LOCATOR.md)改指一致性读取，补入派发与迟到探测。[架构](../../reference/ARCHITECTURE.md)、[网关](../../reference/GATEWAY.md)和[设置](../../reference/CAPABILITY_SETTINGS.md)补充成功确认、取消和持久化边界。[MCP](../../reference/MCP_CAPABILITY.md)补充连接与条目分别准入。核对[红线](../../reference/REDLINES.md)与[路由](../../reference/SUBSYSTEM_ROUTING.md)后，仍由 ChannelRegistry 管实例、Core 管授权，沿用原路由。

The locator now points to consistent reads, dispatch and delayed probes. Architecture, Gateway and settings distinguish publication from persistence and describe cancellation. MCP documents per-item admission on a live connection. The existing redlines and routing still apply. ChannelRegistry owns instances and Core owns authorization.

## 删除与成本 / Removed paths and cost

[计数脚本](../../../scripts/source_line_census.py)对两侧变更路径的并集使用同一套语法树分类。对照 Git 的新增和删除行，另列未改文本的分类迁移。所有数字为源码物理行，含空行和注释。对宏展开和路径覆盖的模块识别有限。 / The census uses the same syntax tree classifier on the union of changed paths. Counts include blank lines and comments. Check additions and removals against Git. Unchanged lines moving between categories are separate. Macro expansion and path overrides limit classification.

| 分类 / Category | A | B | 新增 / Added | 删除 / Removed | 转入 / Reclassified | 净变化 / Net |
|---|---:|---:|---:|---:|---:|---:|
| 生产 Rust / Production | 24,828 | 26,226 | 1,762 | 361 | -3 | 1,398 |
| 内联测试 / Inline tests | 690 | 1,156 | 463 | 0 | 3 | 466 |
| 测试模块 / Test modules | 21,891 | 23,415 | 1,543 | 19 | 0 | 1,524 |
| 探针 / Probes | 499 | 786 | 377 | 90 | 0 | 287 |
| 脚本 / Scripts | 764 | 2,816 | 2,220 | 168 | 0 | 2,052 |
| 文档 / Docs | 10,519 | 13,210 | 2,693 | 2 | 0 | 2,691 |
| 其他 / Other | 24 | 26 | 2 | 0 | 0 | 2 |

[实例快照](../../../src/gateway/channel_registry/instances.rs)的三行从生产移入测试。最大两项生产净增是发布确认 397 行、MCP 准入与模板处理 445 行。T11 复用撤回和分组净删 11 行，未抵消新增。旧的 `finish_legacy_operation` 和 `release_legacy_operation` 由持有预约的 [drive_legacy](../../../src/gateway/channel_registry.rs) 接替。`next_generation` 合入来源受检序号。[Search 探测](../../../src/gateway/handlers/search_config/test.rs)不再通过 `saved_backend` 另取一次配置。旧 Browser 短路、连接器共享和并行试验均未进入生产。

Three snapshot lines moved from production to tests. The largest production increases were publication acknowledgement (+397) and MCP admission and URI handling (+445). Shared withdrawal and partitioning removed eleven net lines in T11. The owned Legacy driver replaces separate finish and release functions. Checked source sequencing replaces next_generation. Search captures its saved configuration and witness together. The Browser shortcut, connector sharing and parallel construction remain outside production.

按以下命令复核交付版本，使用锁定的 Tree-sitter 依赖。 / Recheck the delivery revision with the pinned Tree-sitter dependencies.

```bash
uv run --offline scripts/source_line_census.py 9ff4ada520 HEAD
git diff --numstat -M 9ff4ada520 HEAD
git diff --name-status -M 9ff4ada520 HEAD
git log --reverse --oneline 9ff4ada520..HEAD
```

## 复跑与限制 / Reproduction and limitations

默认复跑交付版 C，设置 `CANDIDATE_SHA=2c1e2e7ef0` 可重现终审前的 B。 / The candidate slot defaults to C. Set `CANDIDATE_SHA=2c1e2e7ef0` for B.

在本工作树根目录执行。以下命令在新目录构建原生完整测试程序，需要足够内存。另见[计划](../plans/2026-12-13-zahir-provider-pass3.md)中的串行降级、私有环境和真实目录步骤。A 测量检出仅比开工版增加本轮夹具和文档。先完成两侧构建。用系统实际允许的两个独立 CPU 替换 4、5。 / Run at this worktree root on a host with enough memory for native library tests. The baseline fixture revision leaves the baseline product intact. Complete both builds before measuring. Choose two available physical cores. The plan also describes the focused fallback and separate live catalogue checks.

```bash
set -euo pipefail
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export CARGO_NET_OFFLINE=true CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0
export PYTHONDONTWRITEBYTECODE=1
mkdir -p .superpowers
run=$(mktemp -d "$PWD/.superpowers/pass3-rerun-XXXXXXXX")
for side in A B; do
  sha=a4e4eee07f
  if [[ $side == B ]]; then sha=${CANDIDATE_SHA:-5c7c886d09}; fi
  mkdir -p "$run/$side" "$run/home-$side" "$run/tmp-$side"
  git archive "$sha" | tar -xm -C "$run/$side"
  (
    cd "$run/$side"
    export HOME="$run/home-$side" ALEPH_HOME="$run/home-$side/.aleph" TMPDIR="$run/tmp-$side"
    export CARGO_TARGET_DIR="$run/target-$side" XDG_CONFIG_HOME="$HOME/config" XDG_DATA_HOME="$HOME/data" XDG_CACHE_HOME="$HOME/cache"
    cargo test --locked -j 1 -p alephcore --lib --no-run --message-format=json > "$run/$side.jsonl"
    python3 - "$run/$side.jsonl" <<'PY' > "$run/$side.path"
import json, sys
paths = [r['executable'] for line in open(sys.argv[1]) if (r := json.loads(line)).get('executable')
         and r['target']['name'] == 'alephcore' and r['profile']['test']]
assert len(paths) == 1
print(paths[0])
PY
  )
done
taskset -c 4,5 python3 "$run/B/scripts/measure_resource_discovery.py" "$run/paired" --pairs 5 --providers \
  --binaries "$(<"$run/A.path")" "$(<"$run/B.path")" > "$run/summary.csv"
python3 "$run/B/scripts/measure_resource_discovery.py" "$run/paired" --pairs 5 --providers | cmp - "$run/summary.csv"
```

诊断单独建副本。仅在 B 的临时副本应用该版本自带的 `scripts/resource_discovery_trace.patch`，重新构建后分别运行下列忽略用例。受控交错、传输对照和全量轮换均不用真实凭据。/ Apply the bundled patch only in a disposable B copy. Rebuild before running the explicitly ignored diagnostic probes below. Use a fresh output directory for each run. The transport tests need Linux, the pinned native TLS dependencies and local OpenSSL tooling.

```bash
: "${TRACE_BIN:?set the absolute path to the rebuilt diagnostic binary}"
: "${run:?set a private output directory}"
for probe in discovery_matrix controlled_discovery_matrix provider_delta_matrix; do
  home=$(mktemp -d "$run/diag-XXXXXXXX")
  module=discovery
  if [[ $probe == provider_delta_matrix ]]; then module=provider_delta; fi
  test_name="gateway::handlers::capabilities::resource_probe::${module}::$probe"
  HOME="$home" ALEPH_HOME="$home/.aleph" TMPDIR="$home" XDG_CONFIG_HOME="$home/config" XDG_DATA_HOME="$home/data" XDG_CACHE_HOME="$home/cache" \
    "$TRACE_BIN" --exact "$test_name" --ignored --nocapture --test-threads=1 > "$run/$probe.log" 2>&1
  grep -q '1 passed; 0 failed' "$run/$probe.log"
  python3 "$run/B/scripts/summarize_resource_trace.py" "$run/$probe.log" > "$run/$probe.csv"
done
python3 "$run/B/scripts/measure_search_overlap.py" "$run/overlap" --binaries "$TRACE_BIN" "$TRACE_BIN" --pairs 5
python3 scripts/zahir_transport/run.py isolation "$run/B.jsonl" "$run/isolation"
python3 scripts/zahir_transport/run.py pool "$run/B.jsonl" "$run/pool" --cpuset 4,5
```

[驱动](../../../scripts/measure_resource_discovery_pass3.py)按样本核对重放、路由、换代、事件、错误和响应摘要。单后端会自动成为默认项，因此用两项作为真实切换的最小对照。真正空目录没有可同名替换的条目，分别测单读和双读。另测千项无命中同时替换。桌面 IPC 对套接字路径有长度限制，运行双通道脚本时使用工作树内短 TMPDIR。两侧都使用 `1683eb0e6e` 的 [双通道脚本](../../../qa/zahir_provider_dual.py)，不传旧语义开关。 / The driver checks mutations, notifications, errors and output digests. A single provider is promoted automatically, so a real default switch requires two. A truly empty registry has no replacements. A separate thousand-entry namespace miss exercises replacement. Keep the IPC temporary path short inside this checkout. Use the same live driver revision on both sides without the pre-pass-2 switch.

## 参考与后续集成 / References and integration

开工时对只读归档刷新图谱，再用源码核对下表。参考项目只用于比较边界。 / The reference graphs were refreshed on isolated read-only snapshots. Source checks informed the choices below.

| 参考 / Reference | 入口 / Path | 取舍 / Decision |
|---|---|---|
| Cordis `62a4329` | `packages/core/src/fiber.ts` | 分开拒绝新准入和排空旧调用，避免无限等待。 / Fence new admission separately from draining existing calls. |
| Pi Durable `8d91521bf` | `packages/durable/src/harness/registry.ts` | 候选校验后整体发布。撤回仍用精确令牌，保护同名后继。 / Validate before publication. Exact tokens protect a same-name successor. |
| DeepSeek Harness `da0d984253` | `packages/web/web/src/index.ts` | 复用安装与撤回结构，保持一次变更一次发布。 / Reuse install and withdrawal operations within one publication. |

本轮 Aleph 开工图谱有 178,021 个节点、420,709 条边。交付时刷新到 178,491 个节点、421,752 条边。交付时从本机缓存补入 SQL 解析器，开工时的 46 条 SQL 文件跳过警告已消失。PermGuide.swift 第 86 行附近提取不完整，459 个代码文件未提取出符号，关键路径已核对源码。 / Graphify updated the isolated graph from 178,021 nodes and 420,709 edges to 178,491 nodes and 421,752 edges. The cached parser removed the initial SQL skip warning for 46 files. Extraction was partial around PermGuide.swift line 86 and 459 code files yielded no symbols. Critical paths were checked in source.

本地分支为 `refactor/zahir-provider-pass3`，工作树为 `.worktrees/zahir-provider-pass3`。验收时另有提交进入 main。按 `f11e6a2c03` 对开工基线比较，两侧改动涉及 13 个相同路径，零上下文差异中有 5 个路径的原行范围或插入点重叠。它们是 `ARCHITECTURE.md`、`measure_resource_discovery.py`、`test_measure_resource_discovery.py`、`resource_discovery_trace.patch` 和 `resource_probe/discovery.rs`。原始区间见 `paths-main.json`。这是路径与区间对照，未尝试合并。没有验证与该 main 组合后的行为。未推送或部署。

Local main advanced independently. Relative to the frozen start, the two histories touched thirteen common paths at the snapshot above. Five contain overlapping base ranges or insertion points. No merge was attempted. Combined behavior with that main is untested. Nothing was pushed or deployed.
