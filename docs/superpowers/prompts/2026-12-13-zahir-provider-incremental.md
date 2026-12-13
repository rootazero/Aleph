# Zahir 第六轮 · Provider 增量更新与读尾 / Round 6 · Incremental Provider updates and read tails

使用 poteto-mode 和适用的 principle 技能，采用 brainstorming、实证验证、TDD、独立审阅和完成前验证。开始前用自己的话重述目标、用户问题和可以推翻假设的观测。这是实验任务，允许保留原实现。所有性能、代码量和正确性结论都必须有当前检出的真实数据。不要预设需要再次改变原子发布。

从**最新本地 `main`** 新建独立工作树 `.worktrees/zahir-provider-incremental`，分支 `codex/zahir-provider-incremental`，名称冲突加后缀。不要动其他任务工作树或分支，不要推送。先记录实际 `main`、两个子模块和工具链，读取本提示词全部资料、子系统路由、红线和相关实现。按仓库约定运行 Graphify，保持双语 reference 与任务报告新鲜。

## 目标与已知证据 / Objective and evidence

分别配置 1、100、1,000 个 ID 互异的 Provider，更新前后保持同一组 ID 和可见域。分别测量无变化、单项变化、全量变化和并发更新。确认每次实际调用的**新实例工厂构造次数**、**目录版本推进次数**、**通知次数**，以及每项更新的写入时间、读 p50/p95/p99 和原子性。用证据回答：当前增量机制是否保留无变化实例并只重建变化项；是否产生与变更相符的版本推进；剩余读尾是否来自发布串行区、构造/撤回/清理、读取映射/排序/序列化或调度。若热点不在发布串行区，按新证据调整或停止候选，不沿第五轮继续微减锁内局部操作。

第五轮淘汰 B、C：主测默认读 p95 配对胜 B 9/20、C 13/20；p99 为 10/20、6/20，均无逐轮全胜及范围分离。第五轮[报告](../runs/2026-12-13-zahir-atomic-publication.md)含基线、串行边界、样本构成、反例和复跑。原 `target/evidence/` 已缺失，恢复材料与原始清单不能混称。报告中的计数和结论以 `83a656085d` 为准，合并后的接口与复验以当前 `main` 为准。

当前 `provider_delta_matrix` 的 `builds` 是前后 Arc 指针变化数，`revisions` 是变版行数，`concurrent` 为一写三读合计；这些不是工厂构造数、目录提交数或每次读尾。必须扩展可复核的测量。`SearchHandle::prepare` 的 `Inputs::capture/agrees` 已按有效输入、凭据和私有网络策略决定实例复用，但无变化仍会校验保留令牌。无变化的 FactoryRegistry 构造是否属于“新实例构造”必须单列，不能与 Provider 重建混计。

## 先建立测量再改实现 / Measurement first

1. 在隔离工作树、默认与额外挂载两种目录下分别记录原 `main` 的普通无插桩和优化诊断构建。先编译，确认没有竞争构建再计时。所有版本、线程、栈、HOME、gitlinks 和命令一致。先固定指标、验收、停止条件，再看候选数据。
2. 计数只读 test-only seam，生产接口和授权语义不变。每个变更输入绑定唯一标记，同时记录工厂入口/返回、复用实例、实际目录 revision 前后、通知、完整 ID 集合、返回批次、可见域、租约和原子响应。每次读独立记录耗时，不得只汇总。诊断副本与生产分开，拒绝缺行、重复、跨进程、无效时间戳、版本/载荷不一致、空载荷假成功和按 Arc 代替构造的计数。为这些不变量写负例和变异测试。
3. 基线矩阵：规模 1/100/1,000 × noop/single/all/concurrent。每项预热 5、采样至少 30，A/A 与候选配对独立进程至少 5 对；若改变生产代码，优化无插桩主测至少 20 对并另起进程复测 5 对。noop、single、all 必须各自测量；并发负载至少一写多独立读者，另加多写者以观察重试和是否丢失变更。保留真实排序、过滤和授权；报告每次读而非聚合时间。
4. 记录新实例构造、实例复用、目录版本、树代次/令牌、通知、写入总耗时、读 p50/p95/p99、CPU/RSS、错误和回滚。目录版本只有在真实目录事务变化时才推进。不得把树 nonce 当目录 revision；不得假定每批推进恰好一次，必须实测。读允许完整旧批或新批，写后读必须新批。显示前后表格、每轮胜平、范围和样本限制。相同参数分别报告各组旧批和新批比例、组内分位与合并分位。慢读诊断须逐样本扣除实测等待或重叠后再排序。30 个样本的最近秩 p99 是最大值，需另报样本量、跨进程范围与复测结果。并发多写按实际提交顺序核对允许的完整快照，区分全量覆盖与独立补丁，不能假定回执顺序等于提交顺序。
5. 先实测普通 Search 1,000 后端更新，沿 `SearchHandle::apply_config/apply_persisted/preflight_patch/rebuild/prepare/publish` 验证路由、私有网络策略、凭据轮换、撤回、过期、构造失败、空批、陈旧租约、重发和关闭。至少区分：仅路由变化（例如全局 `max_results`）和逐项后端变更；凭据/私有策略变化不能误复用。测试跨实例/跨树令牌隔离。若需要实例唯一性计数，只能在不泄露密钥的测试构造点采集。
6. 运行现有 `provider_delta_matrix`、`resource_timings discovery_matrix`、普通与挂载受控交错、Channel 0/1/16/128 单连接与签名回调。至少运行一次真实 Gateway 的同进程千项 Search 更新，使用当前 `qa/channels/measure_search_publication.py`，验证全部 ID、摘要、游标和版本窗口；该窗口只证明客户端在途，不等于服务端等锁。覆盖编译后固定二进制；不使用外网 Search。
7. 如果增量机制已达到正确性和收益要求，保留原实现并提交测量工具/测试/报告，不为改动而改动。如果要改数据表示、发布协议、锁顺序或授权边界，先完成设计、独立审阅和用户批准，再实验。任何收益不得以牺牲授权、生命周期、原子性或读一致性换取。

## 回归、审阅与交付 / Verification and delivery

- 完整运行 `cargo test --locked -p alephcore --lib -- --test-threads=8`，使用 128 MiB 栈和私有 HOME，再按默认栈与并发复验；运行 `scripts/check_core_regressions.py core <log> --platform macOS`，复核该检查器当前覆盖的检查项，另跑 Memory 跨树、projection 示例、真实授权/网络/签名回调/飞书可信夹具。完整保存失败名，逐项对照，不把非零退出写成通过。修复或重试必须保留原始日志。
- 运行 `cargo fmt --all -- --check`、相关 Clippy、Python 工具自测、诊断补丁 `git apply --check`、Capability/RPC 接线审计。检查最终代码与文档所有引用。不得只依赖独立审阅，主会话复核生产 diff、原始数据和测试反例。独立审阅至少分别检查事务/授权和计量/因果。
- 用中英双语写 `docs/superpowers/runs/2026-12-13-zahir-provider-incremental.md`，写实际提交 SHA、机器、输入、环境、负载、命令、原始日志和哈希路径、未验证范围、候选取舍与净代码行。校订 `docs/reference/FEATURE_LOCATOR.md`、相关架构参考并刷新 Graphify。100× 和代码减半是愿景，不得声称没有实测的收益。
- 最终只提交到本轮独立分支，不推送，不合并 main，不删除其他分支或工作树。交付前由新进程运行关键探针和负例，检查工作树与子模块状态。

## 必读资料 / Required references

- [仓库约定](../../../AGENTS.md) · [子系统路由](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线](../../reference/REDLINES.md) · [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md) · [ARCHITECTURE](../../reference/ARCHITECTURE.md)
- [第五轮任务](2026-12-13-zahir-atomic-publication.md) · [设计](../specs/2026-12-13-zahir-atomic-publication-design.md) · [计划](../plans/2026-12-13-zahir-atomic-publication.md) · [第五轮报告](../runs/2026-12-13-zahir-atomic-publication.md)
- [Provider 增量第二轮设计](../specs/2026-12-12-zahir-provider-granularity-design.md) · [计划](../plans/2026-12-12-zahir-provider-granularity.md) · [实测报告](../runs/2026-12-12-zahir-provider-granularity.md)。旧 310.16×/193.86× 是探针写入时延，不是读尾，且有竞争构建，不能沿用为收益。
- [第三轮提示词](2026-12-13-zahir-provider-pass3.md) · [第一轮实测](../runs/2026-12-12-zahir-discovery-performance.md) · [Wire 与替换](../runs/2026-12-12-zahir-wire-and-replacement.md) · [锁交错](../runs/2026-12-12-zahir-discovery-lock-contention.md) · [第四轮实测](../runs/2026-12-13-zahir-replacement-write-lock.md)
- [ProviderRegistry](../../../src/capability/provider_registry.rs) · [OwnershipTree](../../../src/capability/ownership.rs) · [OwnedDelta](../../../src/capability/owned_resource.rs) · [ZahirFacade](../../../src/capability/zahir_facade.rs) · [ProjectionHost](../../../src/capability/projection_host.rs) · [Describe](../../../src/gateway/handlers/capabilities.rs)
- [Provider 增量探针](../../../src/gateway/handlers/capabilities/resource_probe/provider_delta.rs) · [SearchHandle](../../../src/search/handle.rs) · [SearchRegistry](../../../src/search/registry.rs) · [Search 工厂](../../../src/search/factory.rs) · [ChannelRegistry](../../../src/gateway/channel_registry.rs)
- [测量与回放](../../../scripts/measure_resource_discovery.py) · [诊断分析](../../../scripts/analyze_resource_contention.py) · [反例测试](../../../scripts/test_measure_resource_discovery.py) · [诊断补丁](../../../scripts/resource_discovery_trace.patch) · [受控锁交错](../../../scripts/resource_discovery_contention.rs)
- [实服 Search 发布探针](../../../qa/channels/measure_search_publication.py) · [实服探针测试](../../../qa/channels/test_measure_search_publication.py) · [Channel 测量](../../../qa/channels/measure_channel_discovery.py) · [Webhook 生命周期](../../../qa/channels/webhook_provider_lifecycle.py) · [Core 回归检查](../../../scripts/check_core_regressions.py)

## English summary

Start from current local `main` in the isolated worktree and branch above. Read every reference and preserve unrelated work. Measure noop, one-item, whole-set and concurrent updates at sizes 1, 100 and 1,000. Count actual factory calls, successful builds and catalog commits separately. Also record Arc turnover, changed rows and tree nonces. Record every read's latency, update duration, notifications, reuse, authorization, lease and lifecycle behavior. Test route-only and per-backend changes separately, including private-network and credential changes. Preserve whole old or new batches, failure rollback and caller/scope isolation.

Round five rejects further local lock-cost reduction without new evidence. Do not redesign publication before measuring. Keep the implementation if the existing incremental behavior already satisfies the contract. Add only test-only counters with negative controls, build diagnostic and uninstrumented arms identically, wait for competing builds to finish without disturbing other tasks, and report per-read p50/p95/p99 rather than aggregate concurrent time. Rebuild the full Core and real-server evidence from the final `main`. Deliver bilingual measurements, independent reviews, clean references and a local task branch only. Do not push or touch unrelated worktrees.
