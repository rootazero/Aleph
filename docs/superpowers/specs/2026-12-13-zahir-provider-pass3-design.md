# Zahir 第三轮设计 / Zahir pass 3 design

2026-12-13 · 待审 / Proposed · `refactor/zahir-provider-pass3` · A = `9ff4ada520ed1d061d9ea7f287ae98c65710f50e`

[任务与验收矩阵 / Brief and acceptance matrix](../prompts/2026-12-13-zahir-provider-pass3.md) · [第二轮结果 / Previous results](../runs/2026-12-12-zahir-provider-granularity.md) · [架构红线 / Redlines](../../reference/REDLINES.md)

## 目的与边界 / Intent and limits

Agent、Runtime 和外部客户端需要在热更新期间发现准确目录、替换单个提供商、拒绝已退役入口，同时让已准入的请求和流完成。依次解释发现回退、稳定 Search 整批轮换与 Zahir 同 ID 替换、减少七类来源的重复生命周期代码。分别检验各关键负载 100× 和相同变更路径生产 Rust 减半。保留反向结果，任何功能、授权、输出或可恢复性损失都使候选失效。

Agents, runtimes and clients need correct discovery during reload, isolated replacement, denial of retired entry points and completion of admitted calls and streams. Investigate discovery first, then Search rotation and same-ID Zahir replacement, then lifecycle duplication across seven sources. Score 100× per workload and a 50% production Rust reduction on matched paths independently. Report regressions. Reject any loss of functionality, access controls, output or recoverability.

**Everything externally composable is a Capability.** 动态发现、调用、替换、订阅或管理的对象遵循现有 Capability 契约。Rust Core 独占状态与授权。宿主仅适配协议和 I/O，复杂 UI 归共享 Panel。模型决定推理和恢复，Harness 暴露工具和错误。无新增注册中心、外部 RPC、持久化格式、模型依赖或 UI。内部重试、镜像、TLS 配置和连接池不获得独立身份。发现独立需求或重大架构变动时另行确认。

Use existing Capability contracts for externally managed operations. Rust Core owns state and authorization. Hosts adapt protocols and I/O. Complex UI belongs to the shared Panel. Models choose reasoning and recovery while the Harness exposes tools and errors. No new registry, public RPC, persistence format, model dependency or UI. Internal retries, mirrors, TLS settings and pools have no independent identity. Seek separate agreement for new product scope or significant architectural changes.

## 依据 / Evidence

| 证据 / Evidence | 核查结果及限制 / Observation and limit |
|---|---|
| Cordis `62a4329`, `packages/core/src/fiber.ts:794–825` | 退役后排空已接收任务。保留调用凭证，避免关闭无限等待。 / Drain admitted work. Keep call guards and bound shutdown waits. |
| Pi Durable `8d91521bf`, `packages/durable/src/harness/registry.ts:74–92` | 校验后发布。Aleph 保留精确令牌，按名称卸载可能删除同名后继。 / Validate then publish. Exact tokens protect recreated names from stale removal. |
| DeepSeek Harness `da0d984253`, `packages/web/web/src/index.ts:135–190` | Search、Fetch 共用注册逻辑。Aleph 需一次提交，先删再装会外露空批。 / Reuse registration logic while preserving one commit. Delete then add exposes an empty interval. |
| 第二轮原始日志 / Historical logs `0960cf194f` → `54b2b5a3f3` | 稀疏发现 p95 0.2266 → 0.6020 ms，候选单对范围 0.2035–7.3553 ms。Channel 合并 p95 上升但胜 3/5。100 项全换并行胜 0/5，串行胜 3/5。 / Sparse p95 varies widely. Channel pooled p95 rose despite 3/5 pair wins. Full rotation won 0/5 under load and 3/5 serially. No causal attribution. |
| 本轮诊断 / Current diagnostic, [client builder](../../../src/search/providers/base.rs) | 从 A 提取实际构造表达式，链接 A 的 reqwest 0.13.5，未优化，CPU 4、5，5 个私有进程各预热 5 次、测 30 次。1 / 100 个客户端构造 p50 为 3.907 / 413.698 ms，释放为 0.323 / 36.188 ms。独立 GDB 运行 3,535 次构造各触发一次 `SSL_CTX_new` 和 `SSL_CTX_set_default_verify_paths`。 / Exact builder expression linked against A, debug profile without symbols, 150 samples per size. Separate GDB counts confirm one context and default path setup per client. Other builds shared the host. No upstream, full Search timing, component percentage or A/B claim. |
| [探针 / Probes](../../../src/gateway/handlers/capabilities/resource_probe/discovery.rs) · [驱动 / Driver](../../../scripts/measure_resource_discovery.py) | 原 empty 在千项目录中零命中。指针比较只证明已发布实例变化。合成错误重放被 A 接受而 B 拒绝。旧补丁五个目标不匹配。 / The old empty case is a miss in 1,000 entries. Pointer comparison counts published changes. A synthetic invalid replay passed only on A. Five patch targets no longer match. |

## 方案选择 / Approaches

| 决策 / Decision | 选定方向 / Selected | 备选与成本 / Alternatives and costs |
|---|---|---|
| Channel，用户选择 A / User selected A | 成功返回前确认对应的实例目录已发布。写入承担等待成本。 / Confirm publication before write success. Writers pay the wait. | B 在读取时等待，会拉长发现尾部。C 仅异步同步，允许成功后仍短暂缺项。 / B waits on reads and risks discovery tails. C allows a gap after success. |
| 连续写入期间的发现，用户选择 / Overlapping writes, user selected | 第二次替换使已发布代次失效时，受影响的读取有界等待完整批。超时或发布失败返回错误。 / When another replacement invalidates a published generation, affected reads wait for a complete batch within a deadline. Timeout or publication failure returns an error. | 立即略去失效行可降低延迟，但调用者会误判实例已删除。 / Omitting invalid rows immediately reduces latency but looks like deletion. |
| Search，用户选择 / User selected | 仅评估单次构建中相同策略的 TLS 配置复用，各后端连接池独立。 / Evaluate same-policy TLS configuration reuse within one build, with separate pools. | 共用 HTTP 客户端改变连接隔离。逐项初始化保留现状，作为对照及不满足条件时的安全路径。 / Sharing clients changes isolation. Independent initialization is the control and safe fallback. |
| 发现，我的建议 / Discovery, proposed | 先连通实测，再逐项试提前排除无关来源、减少重复工作和锁内复制。 / Instrument first, then isolate irrelevant-source checks, redundant work and copies under lock. | 分命名空间索引增加写入与失效责任。全目录不可变快照增加单改复制与内存成本。若局部实验不足，提交证据后再决定是否扩大。 / Namespace indexes add write and invalidation work. Immutable catalogs add update copies and memory. Return with evidence before expanding scope. |

## 1. 发现与一致性 / Discovery and consistency

[Gateway](../../../src/gateway/handlers/capabilities.rs) 解析可选 `namespace`，空白沿用既有语义。先读 Special 及其 cursor，再依现有调用者和来源规则投影。`capabilities.describe` 的[线协议](../../../shared/protocol/src/capability.rs)拒绝未知字段。`facet`、历史 cursor 和分页只在实际支持的接口回归，保留不支持时的错误。禁止用 Special cursor 表示资源目录版本。每次操作重新校验成员、可见域、所有权、精确注册令牌、过期与撤权。不共享调用者授权，不触发上游、模型或冷启动。

The Gateway parses the optional namespace with existing blank handling. Preserve Special entries and their cursor, caller identity and source-specific filtering. The wire method rejects unknown fields. Exercise facets, old cursors and paging on supporting surfaces and retain rejection elsewhere. Never treat the Special cursor as a resource revision. Recheck audience, visibility, ownership, exact registration, expiry and revocation on every operation. No shared authorization, network access, model calls or cold activation during discovery.

[ProviderRegistry](../../../src/capability/provider_registry.rs) 的扫描在读锁内运行，[ZahirFacade](../../../src/capability/zahir_facade.rs) 对命中项检查令牌，锁外排序。[ProjectionHost](../../../src/capability/projection_host.rs) 按实例摘要与代次关联动态状态。保持契约次序、名称、命名空间排序，指纹、版本、schema、状态、错误和脱敏一致。操作员可见原始 `channel_id`，名字仍取摘要，成员受限行恒为零。对照已挂载可见、不匹配和缺席三种 Browser 来源。若去掉首次读锁只转移等待，撤回。若重复锁确为主因，再试在同一目录读锁内按既有目录→所有权锁序批量核验精确令牌，禁止用仅按 ID 的 `generations_for` 替代。取动态状态、排序及编码均不持同步锁。不得让一个来源出现混合批次。

The registry scans under a read guard. The facade validates matching tokens and sorts outside it. The host joins live Channel state by digest and generation. Preserve order by contract, name and namespace, fingerprints, revisions, schemas, state, errors and redaction. Operators retain raw `channel_id` in status, resource names remain digests and members see zero restricted rows. Compare visible, out-of-scope and absent Browser sources. Discard changes that merely relocate waiting. Only measured repeated acquisition justifies batching exact token checks under registry then ownership locks. ID-only generation lookup is insufficient. Read dynamic status, sort and encode outside synchronous guards. Preserve one complete source publication per read.

## 2. 发布与轮换 / Publication and rotation

[OwnedDelta](../../../src/capability/owned_resource.rs) 的 retained、retiring、installing 表示一个来源的一批。准备候选和可提前校验的数据，在提交点再次核对冲突、所有权、令牌、过期、撤销和版本上限。[OwnershipTree](../../../src/capability/ownership.rs) 与目录在原锁序内同步提交，解锁后通知。重放不换代、不通知。仅路由变化切换路由、退役旧入口，保留后端及健康。保留项不改身份或版本。候选失败保旧，已持久化的失效凭据必须撤权，版本耗尽仍准许安全撤回。文件、Vault、外部服务和各来源内存发布各自独立，禁止声称跨来源事务。旧引用拒绝新调用，已准入调用持有凭证至结束。

Prepare one source delta and validate candidates before commit. Recheck conflicts, ownership, tokens, expiry, revocation and revision capacity at commit. Commit the tree and registry in the existing lock order, then notify outside locks. Replay preserves revisions and emits nothing. Route changes retire old dispatch paths while retaining backends and health. Preserve retained identities. Candidate failures keep the prior batch. Persisted credential invalidation must withdraw authority even on failure or revision exhaustion. Files, Vault, services and individual source publications have distinct commit boundaries. Reject new calls on stale references and keep admitted work guarded to completion.

[SearchHandle](../../../src/search/handle.rs) 以生效配置、实际凭据和私网策略判定变化。候选仅为需构建的后端准备无凭据 TLS 配置，严格限定在一次 prepare 中，按传输策略分组。每个后端独立建立 HTTP 客户端和连接池。不得复用凭据、授权结果、会话票据、客户端身份或连接。核对信任根、证书与主机名校验、SNI、ALPN、代理、重定向、超时、DNS 固定和平台差异。若共享连接器还共享可变会话、安全策略不等价或依赖无法证明隔离，保留逐项构建并记录否定结果。验证同批不同凭据、跨批信任根更新、本地 TLS 握手和失败重试。先测单项及全换，再按可并行比例、核数与内存预算决定是否有必要比较有界并行，拒绝无界线程和进程级缓存。

Search compares effective inputs including secrets and private-network policy. Limit credential-free TLS preparation to changed backends within one prepare call and identical transport policies. Each backend builds an independent HTTP client and pool. Never reuse credentials, authorization, session tickets, client identities or connections across backends. Verify roots, certificate and hostname checks, SNI, ALPN, proxies, redirects, timeouts, DNS pinning and platform differences. Keep independent construction and document the loss if connectors share mutable sessions or equivalence is unproven. Test different credentials, trust changes across batches, local TLS handshakes and retry after failure. Consider bounded concurrency only after measuring eligible work, CPU and memory limits. No global cache or unbounded threads.

## 3. Channel 写入确认 / Channel write acknowledgement

[ChannelRegistry](../../../src/gateway/channel_registry/instances.rs) 继续拥有实例和声明。挂载后，所有对外报告成功的实例创建、删除、启停、替换、配置补丁、回滚和重载路径均须满足以下条件。未挂载的启动阶段仍可登记来源，在对外就绪前挂载并发布初始完整批。已关闭的挂载不能退回启动状态来绕过检查。动态连接状态仍由真实实例按读取时采样，写入确认保证成员关系和代次，不保证网络持续在线。

The registry remains authoritative for declarations and instances. After mount, require the following for successful externally visible create, delete, start, stop, replacement, patch, rollback and reload operations. Pre-mount boot can register sources and must publish the full initial batch before serving. A closed mount cannot fall back to boot semantics. Acknowledgement covers membership and generation. Live connectivity is still sampled on read.

1. **标记 / Capture.** 在来源提交时记录本次挂载身份和单调版本，保留精确实例代次。现有 `watch` 的 `wrapping_add` 只可作唤醒信号。版本耗尽在破坏性操作前失败，允许安全撤权。无需变化的请求仍须确认先前同一变更已发布。 / Capture mount identity, monotonic source revision and exact instance generation at commit. The wrapping watch counter is only a wake-up. Fail before destructive changes on exhaustion while allowing withdrawal. A no-op must still observe any outstanding publication for the same change.
2. **发布 / Publish.** 复用 `MountedChannels::publish_instances` 及 `OwnedDelta`。从同一来源视图获取标识与版本，拒绝任何过期候选或旧工作者覆盖新批。状态采样、外部 I/O 和等待均在发布锁外。只在目录提交成功后记录已应用版本，不能用刚收到的通知或 Tool cursor 确认。 / Reuse the mounted publisher and delta. Capture membership and version together. Stale candidates and old workers cannot overwrite newer batches. Sample state, perform I/O and wait outside publication guards. Advance the applied version only after catalog commit. Neither a notification nor the Tool cursor suffices.
3. **确认 / Confirm.** 释放配置、来源、适配器及同步锁后等待。先订阅再读结果，比较同一挂载中已应用版本是否覆盖目标。并发新提交可以覆盖目标，后续发现只能看到该批或更晚的完整批。删除后保留声明时遵循原有声明显示规则。禁止按同名旧状态补空行。 / Release configuration, source, adapter and synchronous locks before waiting. Subscribe before checking the result. A later complete commit on the same mount may cover the target. Reads after success see that batch or a later complete batch. Preserve remaining declarations on removal. Never fill gaps with stale same-name rows.
4. **失败 / Fail.** 未完成发布时禁止返回成功。传播现有错误并区分未提交、已保存但未发布、已关闭。使用既有操作预算或有界等待，关闭、任务退出和超时唤醒或终止等待。请求取消只放弃等待，已提交动作由宿主继续协调。丢通知、可重试失败和重载从权威来源重读，永久失败可见且不忙等。配置已保存时不伪造回滚。旧挂载确认对重挂无效。 / Never acknowledge an unconfirmed write. Use existing errors and distinguish precommit, saved but unpublished, and closed states. Bound waits with the operation budget or a finite deadline. Close, worker exit and timeout terminate waiters. Cancellation abandons the wait while the host owns committed reconciliation. Resample the authority after missed notifications, transient failure or reload. Surface permanent failure without spinning. Do not claim rollback of persisted data. Old acknowledgements cannot satisfy a remount.

### 连续替换时的读取 / Reads across consecutive replacements

第一次写入已确认，第二次写入已撤销旧代而尚未发布新代时，发现不得返回旧代或成功的残缺列表。只对获准读取实例且作用域覆盖 `aleph/gateway/channels` 的请求检查同一挂载的来源版本与已应用版本，包括不指定命名空间、从零新增和删除最后一行。成员和无关作用域不能因受限来源等待或获悉其错误。授权、过期和独立撤权造成的合法过滤不构成投影滞后，不能因等待恢复可见性而阻塞。

If a second write retires the old generation after the first success and before the next publication, discovery must return neither the stale generation nor a successful partial list. Compare same-mount source and applied revisions only for authorized queries covering `aleph/gateway/channels`, including unscoped queries, first insertion and final deletion. Members and unrelated scopes must neither wait for nor learn about restricted failures. Policy, expiry and independent revocation legitimately filter results and never require waiting for visibility.

我的建议是读取前核对版本，在读取目录和动态状态后再次核对挂载、版本和代次。发生交错就丢弃本次响应，在同一剩余预算内等发布并重新读取，重新校验权限和令牌。等待时释放所有锁，发现不驱动发布。持续变化不得重置超时。失败、关闭或超时沿用 [Gateway](../../../src/gateway/handlers/capabilities.rs) 的 `SERVICE_UNAVAILABLE`，不返回部分成功、敏感标识或内部错误。保持现有线协议。低层过滤测试仍须证明旧实例不泄漏，挂载后的 RPC 测试另行断言等待和错误。

I propose checking the revision before reading and rechecking mount, revision and generation after the catalog and live state join. On interference discard the response, await publication within the same remaining budget, and read again with fresh authorization and token checks. Release all guards before waiting. Discovery never triggers publication. Churn cannot extend the deadline. Reuse Gateway `SERVICE_UNAVAILABLE` on failure, closure or timeout without partial success, sensitive IDs or internal details. Preserve the wire schema. Keep the low-level stale-entry rejection test and separately verify waiting and failure at the mounted RPC boundary.

以连续写入和暂停发布为例，分别证明第二次发布成功时只出现完整新代，超时、失败或重挂时明确报错，解除故障后可重读。还要验证仅有权限过滤时立即返回，以及成员、无关作用域在暂停期间仍能完成。 / Pause the second publication and verify that success exposes the complete new generation, timeout, failure and remount return errors, and recovery permits a fresh read. Verify immediate policy filtering and completion for members and unrelated scopes while paused.

保留 `lagging_channel_projection_omits_missing_and_recreated_instances` 的滞后安全断言，另测挂载后的成功返回。以屏障暂停发布，断言写入尚未成功、旧入口拒绝、解除后立即发现新代，覆盖同名重建、失败、并发更新、合并通知和关停。对直接、可取消电信及 Legacy 调用，用本地计数验证退役后零次新派发，同时保留提交前取消和提交后回执语义。

Keep the lagging projection safety test and add a mounted success test. Pause publication with bounded synchronization, prove success is pending and old access denied, then release and immediately discover the new generation. Cover recreation, failure, concurrent updates, coalescing and shutdown. Count direct, cancellable telecom and Legacy dispatches locally. Require zero new dispatches after retirement while retaining pre-submit cancellation and post-submit receipt semantics.

## 4. 生命周期复用 / Lifecycle reuse

下表从来源身份追到调用和撤销。[ResourceSet](../../../src/capability/resource_set.rs) 已由 LLM 和 Generation 等调用。抽取前须证明至少两个真实调用点需要相同行为。共享令牌分类、发布、撤销和关闭中确实相同的部分，保留来源自己的判等、路由及错误语义。变更后通知一次，关闭时撤回精确绑定。MCP 保留连接目录自身的版本和通知。

The table follows source identity to admission and withdrawal. LLM and Generation already call ResourceSet. Require two real callers with equivalent behavior before extracting common token classification, publication, withdrawal or close logic. Keep source-specific equality, routing and failure policies local. Notify once for a change and withdraw exact bindings at shutdown. Preserve MCP connection catalog revisions and notifications.

| 来源 / Source | 身份、保留和准入 / Identity, retention and admission | 反例与验收 / Counterexample and check |
|---|---|---|
| [Search](../../../src/search/handle.rs) | 具名后端、类型、自动兜底独立，路由有自己的退休标记。 / Separate named, type and fallback admission with distinct route retirement. | 拒绝不绕路。测试旧探测在等值重建后回写、凭据断开与持久化失败。 / No bypass on denial. Test stale probe completion after equivalent recreation, interrupted credential changes and failed saves. |
| [Channel](../../../src/gateway/channel_registry.rs) | 服务、平台、实例分开，摘要与代次绑定。 / Service, platform and instance are distinct. Bind digest and generation. | 见第 3 节，补零实例发现和过期。 / Section 3 plus zero-instance discovery and expiry. |
| [Fetch](../../../src/gateway/handlers/fetch_config/source.rs) | 保存的后端有租约，草稿与直接抓取单独处理。 / Saved backends have leases. Draft probes and direct fetch remain separate. | 区分原始配置事件和资源事件。只修复可复现的多余通知，保留 DNS 固定。 / Separate config and resource events. Fix proven redundant emissions and preserve DNS pinning. |
| [LLM](../../../src/thinker/llm_binding.rs) | 名称、生效输入及版本绑定传输和同用途引用。 / Name, effective inputs and revision bind transports and peers. | 默认、显式链、故障转移、续期、缓存、普通与流式调用。 / Default, explicit chains, failover, renewal, cached references, requests and streams. |
| [Generation](../../../src/generation/registry.rs) | 主配置构建实例，别名共用主身份。 / Build the primary and share its identity with aliases. | 别名删除、主项撤权、失败保存与关闭。 / Alias deletion, primary revocation, failed save and shutdown. |
| [Embedding](../../../src/memory/embedding_manager.rs) | 保存和运行两套租约，必要时联动撤回。 / Distinct saved and runtime leases with coordinated withdrawal. | 未启用、保存、重启与旧运行引用。 / Inactive, saved, restarted and stale live references. |
| [MCP](../../../src/mcp/manager/provider_resources.rs) | 连接版本下已有逐项资源、模板和提示词。 / Resources, templates and prompts already have per-item bindings. | 用本地模拟验证连接就绪时单项撤销。模板 URI 的产品语义单独核实，不擅自扩展。 / Mock individual withdrawal on a ready connection. Verify URI template semantics separately without extending scope. |

这些边界是待验证假说。先写失败用例，优先用设计或类型排除错误，再选择现有 lint 或 CI 回归测试。仅当自动化无法覆盖时记录规则或人工检查。迁移后列出并删除旧入口、重复状态、死代码和无收益实验实现。

Treat unconfirmed cases as hypotheses. Reproduce first. Prefer eliminating the error by design or types, then existing lint or CI regressions. Reserve rules and manual checks for gaps automation cannot cover. List and remove superseded entry points, duplicate state, dead code and unsuccessful implementations.

## 5. 验收与停止条件 / Acceptance and stopping conditions

- **隔离 / Isolation.** A 和各候选按 SHA 独立构建，先完成编译再测。相同参数、夹具、权限、CPU、预热。每进程私有 HOME、ALEPH_HOME、配置、Vault 和端口，保留 Cargo 与 Rustup。无真实密钥和收费上游。分开记录无插桩、诊断、真实服务。 / Build each SHA separately before timing. Match settings, fixtures, roles, CPUs and warmup. Give each process private homes, config, Vault and ports while retaining toolchains. No real secrets or paid upstreams. Report plain, instrumented and live runs separately.
- **归因 / Attribution.** 区分相同完整配置与同条目、命中、字节的合成目录。真空目录、未命中、稀疏、密集、Channel 分别测无写、双读和同 ID 替换。按[三种交错](../prompts/2026-12-12-zahir-discovery-lock-contention.md)证明写先、读先、两次读之间的实际锁顺序，分列人工暂停和调度。逐样本记锁等待与持有、扫描数、快照、投影、排序、编码、分配次数与字节、CPU、RSS、吞吐、版本、通知、错误、返回和实际往返。仅相加同样本的不重叠时间。 / Separate full configurations from matched synthetic entry, hit and byte counts. Exercise true empty, miss, sparse, dense and Channel with no writer, two readers and same-ID writes. Prove writer-first, reader-first and between-read order with bounded events. Separate artificial pauses and scheduling. Record waits, holds, scans, copies, projection, sort, encode, allocations, bytes, CPU, RSS, throughput, versions, events, errors, output and round trips. Add only disjoint intervals within each sample.
- **替换 / Replacement.** Search 1、100、1,000 项重放、默认切换、单改、全换、并发读写。区分输入解析、Vault、实际构造、校验、发布、通知和最后释放。独立统计发布指针变化。两侧严格检查完整性、换代和通知。 / At all three sizes exercise replay, default switch, one edit, full rotation and concurrent access. Split parsing, Vault, actual construction, validation, publication, notification and final disposal. Count pointer turnover separately. Check completeness, changes and events on both arms.
- **判定 / Decision.** 每场景预热 5 次后测 30 次，至少五对串行 AB/BA 交替，受控并发另列。优化构建读锁长尾争取 20 对、每侧 600 样本，不足不下强结论。列最近秩 p50/p95/p99、各对范围和胜数、倍率与负结果。每项优化须五对同向、各组 p50 范围分离、合并 p95 不退化、受保护路径无稳定回退、独立复测确认。未达条件撤回性能候选。正确性修复单列成本。 / Warm up five times and retain 30 samples per cell. Run at least five serial alternating pairs and separate controlled concurrency. Aim for 20 optimized pairs and 600 samples per arm for read-lock tails. Report shortfalls, nearest-rank quantiles, pair ranges, wins, ratios and losses. Require consistent wins, disjoint median ranges, no pooled p95 loss or stable protected-path regression and independent confirmation. Withdraw unsupported performance candidates. Price correctness fixes separately.
- **实机与交付 / Live and delivery.** 每侧至少五轮同 Core 离线启动、Desktop IPC 开启 `gateway:network`、操作员与成员 WebSocket 并发、关闭后 IPC 仍工作。每侧 200 组，操作员一致，成员受限行与上游均为零。检查 `config.patch` 策略回执、双通道目录及单独 Channel RPC。原生优先，受阻时按版本拆分并记录未执行项。校对功能定位与 reference、脚本、链接、图谱及五项审计，按失败名和相同路径分类核对新增、删除与净变化。 / Run at least five offline–online–offline cycles per arm on one Core. Enable networking by Desktop IPC, compare paired operator and member WebSockets concurrently, and keep IPC usable after shutdown. Require 200 comparisons per arm, operator equality, zero restricted member rows and zero upstream traffic. Verify policy receipts, both catalogs and separate Channel RPC. Prefer native runs and report revision-specific limits. Update locator, references, scripts, links and graphs. Compare five audits by finding and line deltas by category on matched paths.

具体同步原语、诊断点、文件拆分和测试分组交给实施者。保留第二轮证据，按路径提交。合并和推送需另行授权。 / The builder chooses synchronization primitives, probes, file boundaries and test groupings. Preserve prior evidence and commit by path. Merge and push require separate authorization.
