# Zahir 提供商的独立生命周期 / Independent provider lifetimes in Zahir

基线 `0960cf194f`。用户已选 B。以下具体接口与范围为待审批设计。\
Baseline `0960cf194f`. The user chose B. The interface and scope proposals below await approval.

## 目标与选择 / Goals and approaches

给定两个搜索实例 `alpha` 和 `beta`，只改 `beta` 时，`alpha` 的实例、注册令牌、描述符版本及可用租约保持不变。提交后旧 `beta` 租约不能再发起调用。已准入的请求可在原实例上完成。一个来源的一批变更共同生效。\
When only `beta` changes, `alpha` keeps its instance, registration token, descriptor revision, and valid leases. Old `beta` leases cannot start calls after commit. Admitted calls may finish on their original instance. Each source publishes its changes as one batch.

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| A 整批换代 / Replace all | 路由交换简单，未变实例也丢失租约。 / Simple route swap. Unchanged providers lose leases. |
| **B 差量提交 / Commit a delta** | **已选。** 需判断有效输入，能保留未改项与批次一致性。 / **Selected.** Comparing effective inputs preserves unaffected entries and batch consistency. |
| C 逐项提交 / Publish independently | 允许独立进度，读者可能看到部分更新。 / Independent progress exposes partial updates. |

[模块化研究](../../research/aleph_modularization_plan.md)和 [Capability 研究](../../research/Everything-externally-composable-is-a-Capability.md)给出边界。借鉴 Cordis `fiber.ts` 的销毁清理、Pi Durable `harness/registry.ts` 的发布前校验、DeepSeek Harness `web/src/index.ts` 的逐项解析。按 [架构红线](../../reference/REDLINES.md)复用 Rust Core 的所有权和授权路径。\
The linked research and redlines set the boundaries. Adapt Cordis fiber cleanup, Pi Durable snapshot validation, and DeepSeek Harness provider resolution to existing Rust Core ownership and admission.

## 身份与发现 / Identity and discovery

仅把可独立发现、调用、管理或替换的单元注册为现有 `Resource`。沿用 [OwnedResource](../../../src/capability/owned_resource.rs)、管理者受众和 [capabilities.describe](../../../src/gateway/handlers/capabilities.rs) 的范围过滤。下表的新增命名空间是建议的对外契约。\
Use existing `Resource` entries for independently discoverable, callable, manageable, or replaceable units. Preserve operator visibility and scope filters. The new namespaces below are proposed public contracts.

| 来源 / Source | 命名空间与身份 / Namespace and identity | 语义 / Meaning |
| --- | --- | --- |
| Search | `aleph/search/providers` + 配置名 / configured name | 保留原 ID 与具名路由。 / Preserve IDs and named routing. |
| Search 类型 / types | `aleph/search/types` + `provider_type` | [工厂](../../../src/search/factory.rs)支持的配置类型。无配置也可发现。 / Configurable factory types, visible without instances. |
| Search 兜底 / fallback | `aleph/search/fallbacks` + `web-fetch-fallback` | 仅安装时挂载，只供自动兜底。 / Mount only when installed. Automatic fallback only. |
| Fetch 配置 / configurations | `aleph/fetch/backends` + 配置名 / configured name | 只限[配置与连接测试](../../../src/gateway/handlers/fetch_config.rs)。共享 Firecrawl 凭据变化时撤销旧验证状态。 / Configuration and connection tests only. Invalidate prior verification on shared Firecrawl credential changes. |
| Channel | `aleph/gateway` + `channels`，`aleph/gateway/channels` + [现有摘要 / existing digest](../../../src/gateway/channel_registry/capability.rs) | 服务与实例保留原 ID。 / Preserve service and instance IDs. |
| Channel 平台 / platforms | `aleph/gateway/channel-types` + `channel_type` | 普通工厂和特殊构造路径共用类型视图。 / One type view covers factories and special constructors. |
| LLM | `aleph/llm/providers` + 运行时名称 / runtime name | [MultiProviderRegistry](../../../src/thinker/mod.rs) 的实时条目。 / Live entries. |
| Generation | `aleph/generation/providers` + 主配置名 / primary name | 按[实际选择](../../../src/bin/aleph-server/commands/start/builder/agent_init/generation_init.rs)注册，模态为属性，别名复用原绑定。 / Publish actual selections. Modalities are attributes. Aliases share the binding. |
| Embedding | `aleph/embedding/providers` + provider ID | 已保存的可管理项。 / Saved management entries. |
| Embedding 运行实例 / active instance | `aleph/embedding/runtime` + provider ID | 只为已准入的实际运行实例签发执行租约。 / Issue execution leases only for the admitted live instance. |

新类型声明只公布可配置性与支持状态。管理项公开必要名称、类型和状态。凭据、地址、配置内容、内部令牌及比较值永不进入发现、日志或事件。沿用既有身份编码规则，拒绝会造成 ID 冲突的输入。不同命名空间中的同名项不得互相覆盖。发现不授予执行权限。\
Type entries expose configuration support only. Management entries expose necessary names, types, and status. Exclude credentials, endpoints, configuration bodies, tokens, and comparison values from discovery, logs, and events. Reject identity collisions. Keep equal names in separate namespaces distinct. Discovery grants no execution rights.

## 发布和撤销 / Publication and withdrawal

1. **准备 / Prepare.** 来源在已有运行时快照中关联有效输入、实例和精确令牌。比较来源解析后的强类型输入。凭据使用可信版本或进程内带密钥的等值摘要。密钥轮换、端点、有效网络策略、工厂行为、契约、可见性或属主变化均影响绑定。无法证明相等时重建受影响项。公开描述符、序列化配置和凭据引用都不足以判断等价。纯路由偏好独立比较。\
   The source associates effective inputs, instances, and exact tokens with its runtime snapshot. Compare typed resolved inputs. Use a trusted credential version or a process-local keyed digest. Rotate affected bindings for credential, endpoint, effective network policy, implementation, contract, visibility, or owner changes. Rebuild on uncertain equivalence. Compare routing preferences separately.
2. **预检 / Validate.** 在注册表写锁外读取凭据、准备候选并区分保留、新增、替换和撤回。串行化同一来源的写入，复核配置快照和所有保留或撤回的令牌。过期写入丢弃后按最新来源重算。重复 ID、冲突、读取失败、构建失败或版本耗尽均禁止发布半批。启动时保留各来源已有的显式跳过规则。显式禁用、删除和已确认的凭据撤销必须阻止新调用。\
   Prepare the candidate outside registry write locks. Partition retained, new, changed, and removed entries. Serialize source writes. Recheck the source snapshot and expected tokens. Recompute stale candidates from current state. Reject duplicate IDs, conflicts, read or construction errors, and version overflow before any partial publish. Preserve explicit boot skips. Enforce disables, removals, and confirmed credential revocations on new calls.
3. **提交 / Commit.** 沿用 [ProviderRegistry](../../../src/capability/provider_registry.rs) 的 `replace_owned_resources` 与 [OwnershipTree](../../../src/capability/ownership.rs) 的 `replace_source_bindings_checked`。只提交变更集合。保留项不重签，失效令牌不复用。提交回调仅交换已准备的完整路由与绑定，锁内不做 I/O 或等待。每个变更批次只推进一次目录版本，解锁后通知一次。纯路由调整只交换路由，无变化时不交换也不通知。\
   Pass only the delta to the existing checked batch commit. Preserve retained tokens and never recycle retired tokens. Swap the complete prepared routes and bindings in the commit callback. Perform no I/O or await under the write lock. Advance the catalog once per changed batch and notify once after unlocking. Route-only updates swap routes alone. No-op updates do neither.
4. **执行 / Execute.** 通过 [ZahirFacade](../../../src/capability/zahir_facade.rs) 校验当前绑定、范围、授权和代次。实际调用固定在准入时捕获的实例上。禁止校验旧实例后重新按名称查找继任者。宿主关闭或版本耗尽时仍可撤销权限。同名重建签发新绑定。\
   Validate the current binding, scope, policy, and generation at admission. Pin the admitted instance through execution. Never look up a successor by name after validating its predecessor. Allow withdrawal on close or revision exhaustion. Recreating a name issues a new binding.

事务边界为一个来源的一次内存发布。配置持久化、Vault、外部服务与其他来源保持各自提交边界。失败时保留上一份内部一致的运行时快照，向现有调用方报告未生效。已撤销的权限不能由旧快照恢复。\
Atomicity covers one in-memory source publication. Persistence, the vault, external services, and other sources retain their own commit boundaries. On failure, keep the previous coherent runtime snapshot and report that the change did not take effect. Old snapshots cannot restore revoked rights.

### 撤权与失败的先后顺序 / Revocation and failure ordering

在管理入口提交删除或停用前，预检同批变更。若删除 `alpha` 和更新 `beta` 同批申请，且 `beta` 预检失败，整批拒绝，两者保持原样。提交成功的停用、删除或独立凭据撤销，最迟在管理请求确认生效前阻止新调用。外部撤权在 Core 获知时执行。已经持久化的撤权不能依赖异步事件送达。\
Validate the whole batch before committing a removal or disable. If a proposed deletion of `alpha` accompanies an invalid update of `beta`, reject both and preserve the prior state. Fence new calls before acknowledging an effective disable, deletion, or credential revocation. Apply external revocations when Core observes them. A committed revocation cannot depend on asynchronous event delivery.

若独立撤权已经生效，随后重载失败，按既有撤回机制单独撤销失效绑定，目录隐藏该项。仅为实际撤回推进版本并通知，版本耗尽时沿用现有上限语义。其余项不发布候选变更。报告重载失败并从权威状态重试。\
If a separate revocation has committed and reload fails, withdraw that binding and hide it from discovery. Advance the revision and notify for actual withdrawals only, respecting existing exhaustion behavior. Publish no remaining candidate edits. Report the reload failure and reconcile from authoritative state.

## 接入现有调用路径 / Integrate existing call paths

- **Search.** [SearchHandle](../../../src/search/handle.rs) 在解析 Vault 后比较后端。复用未变的实例及限流状态。路由快照退役与提供商令牌失效分开处理。保留具名选择、扇出和结果归因。[WebFetch 兜底](../../../src/search/registry.rs) 复用逐项策略准入，保留现有可见性限制和超时。拒绝或过期不能触发绕行。\
  Compare backends after resolving the vault. Retain unchanged instances and throttling state. Separate route retirement from token invalidation. Preserve named routing, fan-out, attribution, fallback visibility, and timeouts. Apply provider admission to the fallback. A denial or stale lease cannot trigger another route.
- **Fetch.** [内置抓取](../../../src/builtin_tools/web_fetch/mod.rs)继续在 Core 内校验目标地址并固定 DNS 解析结果。Fetch 管理项与 Search 的自动兜底分开。发现或选择管理项不得将用户网址转交第三方。\
  The built-in fetcher retains target checks and DNS pinning in Core. Keep Fetch management separate from automatic search fallback. Discovery or selection cannot forward user URLs to a third party.
- **Channel.** 从[协议类型](../../../shared/protocol/src/channels.rs)、[实际插件](../../../src/gateway/interfaces/mod.rs)和[启动分支](../../../src/bin/aleph-server/commands/start/builder/subsystems.rs)生成类型声明。覆盖飞书、Webhook 和 iMessage 的传输限制。首次挂载随服务和实例一起提交。后续按[实例代次](../../../src/capability/projection_host.rs)更新。保留冷声明和失败状态。启动、停止和发送继续由 [ChannelRegistry](../../../src/gateway/channel_registry.rs) 校验关联、路由和效果准入。以捕获的实例代次验证操作。\
  Derive platform support from protocol types, actual plugins, and special boot paths. Cover Feishu, Webhook, and iMessage transport restrictions. Mount types with the service and initial instances. Preserve cold declarations and failed states. Keep association, routing, and effect admission in `ChannelRegistry`. Validate operations against the captured instance generation.
- **LLM.** [默认、具名及故障转移路径](../../../src/orchestrator/deps_builder/provider_chain.rs)使用同一配置身份的准入与撤权检查。允许不同用途持有独立传输实例，禁止缓存引用绕过撤权。每次故障转移重新准入目标。[OAuth 续期](../../../src/providers/default_handle.rs)改变有效凭据时更新对应绑定，保持既有挂载与模型选择。测试旧引用、流式请求和后续重试。\
  Apply the same admission and revocation checks to default, named, and failover calls for a configured identity. Distinct transports may coexist. Cached references cannot bypass revocation. Admit each failover target separately. Refresh the affected binding on OAuth credential changes. Retain existing mount and model choices. Test stale references, streams, and retries.
- **其他来源 / Other sources.** 从真实运行时的安装、替换、移除和关闭处发布。Generation 的[主名称与别名](../../../src/generation/registry.rs)沿用现有优先级。事件丢失后从权威快照恢复。[Embedding](../../../src/gateway/handlers/embedding_providers.rs) 保留 `ready`、`restart_required`、`unavailable` 区别。保存新选择不能伪造热切换。对仍运行的旧实例保留真实身份。\
  Publish from actual runtime installation, replacement, removal, and shutdown. Preserve generation provider alias precedence. Reconcile from authoritative snapshots after missed events. Preserve embedding status distinctions and the old live identity across restart-required changes. A saved selector alone cannot activate a provider.

  同 ID 的端点、模型或凭据修改仅保存时，更新管理项并标记 `restart_required`。若原凭据仍获授权，旧运行实例继续服务，原执行租约保留至真正切换。明确停用、删除、凭据撤销或策略禁止优先，立即阻止旧实例的新调用。重启后只为新运行实例签发执行租约。\
  A saved change to an endpoint, model, or key under the same ID updates management state to `restart_required`. Keep serving the authorized live instance and preserve its leases until activation. Explicit disable, deletion, credential revocation, or policy denial immediately blocks new calls to that instance. After restart, issue execution leases only for the new instance.

不增加新的 `CapabilityKind`、全局目录、通用执行 RPC 或成员权限。保留 [MCP 资源](../../../src/mcp/manager/provider_resources.rs)的现有逐项绑定。内部镜像、重试、结果维度和同一实现的别名没有独立管理入口，不单独注册。实现者决定私有类型、锁内数据布局、模块拆分和比较算法。迁移调用方后删除重复声明、旧全量换代和兜底直调路径。\
Keep existing capability kinds, catalogs, RPCs, member permissions, and MCP resource bindings. Internal mirrors, retries, result dimensions, and aliases have no separate management lifecycle. The builder chooses private types, layout, module boundaries, and comparison algorithms. Remove duplicate declarations, whole-set churn, and direct fallback calls after migration.

## 验收与证据 / Acceptance and evidence

| 场景 / Case | 可观测结果 / Observable result |
| --- | --- |
| 新增、删除、仅修改 `beta` / Add, remove, or edit `beta` | `alpha` 版本与租约保持，旧 `beta` 无法调用新实例。更新[现有反向断言](../../../qa/web_search/drive_catalogue.py)。 / Preserve `alpha`. Reject stale `beta` calls. Update the linked inverse assertion. |
| 同配置重放、改默认项、轮换密钥、收紧网络策略 / Replay, defaults, rotation, tighter policy | 仅受影响绑定换代，无秘密泄露。 / Rotate only affected bindings. Expose no secrets. |
| 迟到写入、冲突、关闭、溢出、并发读取 / Stale writes, conflicts, close, overflow, concurrent reads | 不出现混合目录、越权调用、幽灵项或丢失撤销。 / No mixed catalog, unauthorized call, ghost entry, or lost revocation. |
| 冷启动、特殊平台、同名重建、兜底拒绝 / Cold start, special platforms, recreation, fallback denial | 发现无外部副作用。旧代操作无法触及继任者。 / Discovery causes no external effects. Stale operations cannot reach successors. |
| 模型热更新、别名、重启生效 / Model updates, aliases, restart | 发现与实际选中实例一致。停用和删除不遗留虚假可执行项。 / Discovery matches actual selection. Disabled or deleted entries cannot falsely claim execution. |

对基线和候选运行同一套真实来源测试与本地模拟上游。用同一 Core 验证离线 Desktop IPC、并发 Gateway 和关闭网络后继续 IPC。覆盖管理者和成员。运行原生 Rust 回归、连线审计及文档链接检查。校对 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md)、[Gateway](../../reference/GATEWAY.md) 和 [架构说明](../../reference/ARCHITECTURE.md)。\
Run identical source-level scenarios and local upstream fixtures on baseline and candidate. Exercise offline Desktop IPC, concurrent Gateway use, and IPC after network shutdown on one Core. Cover operators and members. Run native Rust regressions, wiring audits, and documentation link checks. Reconcile the linked references.

分别测量无变化、单项替换、整批替换和并发发现。固定工作负载与构建配置，记录样本量、中位数、p95、换代数和错误数。按相同路径统计生产代码净行数，分列测试和文档。报告 100 倍性能和减半代码两项目标的实际达成情况。\
Measure no-op, single replacement, full replacement, and concurrent discovery separately. Fix workloads and build profiles. Record sample size, median, p95, binding rotations, and errors. Count production lines over identical paths and report tests and docs separately. Assess the 100-fold speed and 50% code reduction goals from measured results.
