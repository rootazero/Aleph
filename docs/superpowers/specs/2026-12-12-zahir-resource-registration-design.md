# Zahir 资源注册与发现 / Zahir Resource registration and discovery

2026-12-12 · `codex/zahir-registration` · 基线 / Baseline `1da04e12d6`

## 目标与范围 / Intent and scope

Gateway 网络与授权、Channel 服务与实例、Search Provider 在 Rust Core 声明一次。安装成功后，获准的调用方可以发现该声明。撤销后，后续发现看不到旧项。用相同 ID 替换实现后，旧租约不能访问新实现。一次安装涉及的资源共同成功或共同失败。发现不授予执行权限。

Declare Gateway network and authorization, the Channel service and instances, and Search providers once in Rust Core. Authorized discovery reflects installation and withdrawal. A lease for a replaced implementation cannot reach its successor under the same ID. A group installs as a unit. Discovery grants no execution rights.

只改上述受所有权约束的 Runtime Resource。模式和路由由其他任务实现。本轮不改模式、选择器、薄 Harness、Tool、Hook、Skill、Special、通用 Provider 的对外行为，不新增远程安装 API、插件格式、持久化目录或全局事件游标。注册、替换和卸载指现有 Core 生命周期操作。

Only the listed owned Runtime Resources change. Another project owns modes and routing. Preserve the behavior of modes, selectors, the thin Harness, Tools, Hooks, Skills, Specials and ordinary providers. Use existing Core lifecycle operations. Keep remote installation, plugin packaging, persistent catalogs and a global event cursor out of scope.

## 方案 / Approaches

| 方案 / Option | 取舍 / Trade-off |
| --- | --- |
| 仅统一批量写入 / Batch writes only | 改动小，RPC 仍须重复列出资源和 schema。 / Small change, but RPC still lists resources and schemas separately. |
| **注册与发现一起收敛，用户已选 / Registration with discovery, selected by the user** | 复用现有绑定事务，将显式发布规则和 schema 绑定到注册项。需要同时验证权限、状态和输出兼容。 / Reuse binding transactions and attach explicit exposure and schema to registration. Verify audience, status and wire compatibility together. |
| 扩展到所有能力类型 / Migrate all kinds | 覆盖更广，需同时协调工具执行、技能作用域和插件生命周期。超出本轮边界。 / Wider coverage requires coordinating tool execution, scoped skills and plugin lifecycle beyond this change. |

Cordis `62a4329` 的 `packages/core/src/reflect.ts` 按绑定身份撤销。Pi `8d91521bf` 的 `packages/durable/src/harness/registry.ts` 发布快照但按名称卸载。DeepSeek Harness `da0d984253` 的 `packages/core/tools/src/index.ts` 按作用域发现并拒绝同层冲突。本设计保留 Aleph 的精确令牌、冲突预检和代次校验。以上参考依据是源码和测试静态核对。

Cordis checks binding identity on removal. Pi Durable publishes snapshots and uninstalls by name. DeepSeek Harness scopes lookup and rejects same-layer conflicts. Keep Aleph’s exact tokens, conflict preflight and generation checks. The comparisons above come from source and test inspection.

## 注册契约 / Registration contract

以下为设计建议。沿用 [ProviderRegistry](../../../src/capability/provider_registry.rs) 和 [OwnershipTree](../../../src/capability/ownership.rs)。前者持有声明与 Provider，后者持有绑定、撤销和代次。ZahirFacade 负责按范围读取、解析和校验租约。ProjectionHost 管理已挂载来源。每个来源继续持有其业务状态。

The following choices are proposed. ProviderRegistry owns declarations and provider handles. OwnershipTree owns bindings, revocation and generations. ZahirFacade scopes reads, resolves references and checks leases. ProjectionHost manages mounted sources. Each source retains its operational state.

- 在 Core 内部用强类型表示一项受管资源声明。输入包含能力 ID、静态 schema 引用、明确的受众和状态来源。由同一构造路径派生 Resource 描述符、schema 指纹和就绪的进程内 Provider。使用既有规范 JSON 算法，静态 schema 的指纹按契约复用。所有者与可见范围只从描述符取值。保持普通 `ProviderRegistration` 的公共接口。 / Use an internal typed declaration with ID, static schema reference, explicit audience and status source. Derive the Resource descriptor, fingerprint and ready in-process provider together. Reuse canonical JSON and cache fingerprints per static contract. Derive owner and visibility from the descriptor. Preserve the public ordinary provider API.
- 发布元数据随精确绑定保存在已有条目内。普通 Provider 和 Skill 默认不进入该 RPC 的资源列表。支持仅管理者可见的静态描述和带实时状态的 Channel 实例。新增同类声明不需在 RPC 再登记 ID。拒绝按命名空间自动公开资源。 / Keep publication metadata with the exact binding in the existing entry. Ordinary providers and Skills stay out of this RPC resource list by default. Support operator-only static descriptions and Channel instances with live status. A new declaration of either form needs no RPC ID list. Namespace membership alone never exposes a resource.
- 保留原有 ID、Provider ID、schema 版本、指纹、可见范围及权限。实现者可决定内部类型名、文件拆分和集合布局。避免独立 schema 映射、复制 handler、另建注册表或扩充 `src/harness/`。 / Retain IDs, provider IDs, schema versions, fingerprints, visibility and permissions. The builder chooses internal names, file boundaries and collections. Avoid a separate schema map, copied handlers, another registry or changes to `src/harness/`.

## 安装、替换与撤销 / Install, replace and withdraw

1. 先接通 [ProjectionHost](../../../src/capability/projection_host.rs) 和 [SearchHandle](../../../src/search/handle.rs) 已使用的 `replace_owned_resources`。Gateway 两项同批挂载和撤销。Channel 先订阅、再抓取实例快照，服务与首批实例同批挂载。后续按实例代次发布差异，保留未变化实例的绑定。Gateway 和 Channel 由宿主关闭时整组撤回。Search 通过配置移除对应的 Provider，保留配置重建、已准入调用完成和路由快照交换的现有语义。 / Wire the existing batch operation first. Mount and withdraw both Gateway entries together. Subscribe before taking the Channel snapshot. Mount service and first instances together, then publish only generation changes. Withdraw the Gateway and Channel groups on host close. Remove Search providers through configuration. Keep Search rebuild, admitted calls and route snapshot swaps intact.
2. 在变更前检查关闭状态、重复 ID、所有权冲突、已撤销或已处置的作用域以及代次和版本余量。失败时保留原绑定、路由、目录和版本，无成功通知。保留具体错误和冲突 ID。禁止使用旧令牌撤销新绑定。重复撤回无副作用。令牌按 ID 匹配，不能依赖哈希表顺序。 / Preflight closure, duplicate IDs, ownership conflicts, revoked or disposed scopes, generation and revision capacity. Preserve bindings, routes, catalog and revision on failure and emit no success notification. Preserve error causes and conflicting IDs. Stale tokens cannot retire successors. Repeated withdrawal is inert. Match tokens by ID, independent of hash iteration order.
3. 在现有写锁内提交绑定和声明，一批变化只推进一次 Provider 版本，批内新项共享该版本。复用 `replace_source_bindings` 的预检。提交回调仅做已准备好的内存发布。成功后通知一次，无变化不通知。版本耗尽时拒绝新发布，关闭仍须使旧授权失效，不发布复用版本的新目录。 / Commit bindings and declarations under the existing writer gate. Advance one provider revision per changed batch, shared by new entries. Reuse ownership preflight. Limit commit callbacks to prepared in-memory publication. Notify once after success and stay silent on no-op. Reject new publications at revision exhaustion. Closure must still deny stale authority without publishing a new catalog at a reused revision.
4. 删除 Gateway 和 Channel 的分步安装与补偿撤销，移除失去消费者的单项包装、重复的声明构造及 RPC 清单。保留工具和 Hook 现有的 `VersionedRegistry`。 / Remove staged mounts, compensating withdrawals, unused single-item wrappers, repeated declaration construction and RPC lists. Keep the current Tool and Hook versioned registries.

## 发现、并发与权限 / Discovery, concurrency and access

[capabilities.describe](../../../src/gateway/handlers/capabilities.rs) 传入已认证的调用者上下文和 Scope。Core 对声明执行既有角色、namespace、facet、visibility、当前所有权和关闭检查。沿用 [现有调用者判定](../../../src/gateway/caller_identity.rs)，成员看不到这组资源，管理者和可信进程内调用保留访问，访客仍由连接层拒绝。静态资源随声明提供 schema。Channel 通过原 ChannelRegistry 取得实时状态，按实例 ID 和代次匹配，无法匹配则省略。不得在同步锁内等待异步操作或调用外部服务。保留现有 Special、Voice、Browser、Memory、Sandbox 和 Computer Use 路径。

Pass authenticated caller context and scope into Core. Retain existing role, namespace, facet, visibility, current binding and closure checks. Members cannot see these resources. Retain operator and trusted in-process access and the existing connection gate for guests. Static resources supply their declared schemas. Join live ChannelRegistry status by instance ID and generation, omitting stale or missing matches. Never await or call an external service under a synchronous lock. Keep existing Special, Voice, Browser, Memory, Sandbox and Computer Use paths.

每次发现从同一份 Provider 目录读取这一组声明，禁止逐 ID 分次查找导致混合版本。按现有次序输出网络、授权、按名称排序的 Search、按能力 ID 排序的 Channel 实例和服务。保留响应字段和 `provider_status` 白名单。RPC 顶层游标继续来自 Special，Zahir 快照游标继续来自 Tool。资源描述符携带各自的 Provider 版本，动态状态不享有跨来源的原子快照保证。

Read the owned declarations from one provider catalog view per discovery. Avoid mixing revisions through independent ID lookups. Preserve ordering of network, authorization, Search by name, Channel instances by capability ID, then service. Preserve wire fields and allowed status fields. RPC and Zahir snapshot cursors remain Special and Tool cursors respectively. Resource descriptors carry their provider revisions. Live status has no cross-source atomicity guarantee.

## 可运行验收 / Executable acceptance

实现时先把下列行为写成自动测试，记录重构前的失败和改动后的结果。用现有 CI 入口执行相关检查。 / Implement these checks first and record before and after results through existing CI entry points.

| 操作 / Exercise | 必须观测到的结果 / Required observations |
| --- | --- |
| 安装、卸载、再安装 / Install, remove, reinstall | 新测试声明无需修改 RPC 即可被有权者发现，schema 与指纹一致。卸载后新查询和解析均不可用。 / A test declaration appears to authorized callers with matching schema and fingerprint without an RPC edit. Fresh discovery and resolution lose it after withdrawal. |
| 同 ID 替换 / Replace the same ID | 旧租约校验失败，旧 Search 调用入口无法进入新实现，旧撤销令牌无效。新租约可用。已准入调用按原语义完成。 / Old lease validation fails. A stale Search route cannot invoke the successor. Old withdrawal tokens are inert. Fresh leases work and admitted calls retain existing semantics. |
| 部分冲突、耗尽、重复关闭 / Conflict, exhaustion, repeated close | 给 Gateway 第二项或 Channel 首批实例注入冲突。前项无残留，无额外版本和通知。版本边界无回绕，关闭不恢复权限。 / Conflict on the second Gateway resource or an initial Channel instance leaves no partial binding, revision or notification. No wrap or restored authority on close. |
| 并发与权限 / Concurrency and access | 用同步屏障交错读取与替换，目录只见旧批或新批。验证成员、范围不匹配、陈旧 Channel 状态、慢订阅和敏感字段。 / Interleave reads and replacement with barriers. Observe only complete old or new batches. Cover members, scope mismatch, stale Channel status, lag and sensitive fields. |

运行 `python3 scripts/capability_wiring_audit.py`、相关 Core、Search、Channel、Gateway 测试、`cargo test --locked -p alephcore --example zahir_projection_probe` 和真实 Gateway RPC 验证。校对 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md) 和 [ARCHITECTURE](../../reference/ARCHITECTURE.md)。`FEATURE_LOCATOR` 仍把已在 `6aed350c4e` 删除的 `effect_claim` 写为生产模块。模块化研究文档第 6.5 节提出的 Tool 和 Hook 共享发布已落地，实际接口为 `transact`。

Run the wiring audit, relevant Core, Search, Channel and Gateway tests, the projection probe tests and a live Gateway RPC check. Update the feature locator and architecture reference. The locator still lists `effect_claim`, removed in `6aed350c4e`. The shared Tool and Hook publication proposed in section 6.5 of the modularization study already exists through `transact`.

## 测量 / Measurement

基线在 macOS arm64 的未优化 test profile 上使用 `RUST_MIN_STACK=33554432` 跑过 222 个相关测试，包含默认跳过的 Memory 用例。投影示例的 8 个测试通过。现有探针运行五轮，每轮 30 组，每组预热 15 次、采样 75 次。小 schema 单 Tool 发布 p50 的中位数为 11,959 ns，范围 11,917 至 12,375 ns。该数据只用于 Tool 回归对照。

On macOS arm64, the unoptimized test profile with a 32 MiB test stack passed 222 selected tests including the ignored Memory test. Eight example tests passed. Five Tool probe runs covered 30 cases each, with 15 warmups and 75 samples per case. Single small-schema Tool publication had a median run p50 of 11,959 ns, ranging from 11,917 to 12,375 ns. This is a Tool regression baseline only.

优先复用 [Channel 发现基准](../../../qa/channels/measure_channel_discovery.py)、[Gateway 网络](../../../qa/gateway_network_access.py) 和 [Gateway 授权](../../../qa/gateway_authorization.py) 的真实进程夹具。 / Reuse the Channel discovery benchmark and the live Gateway network and authorization fixtures.

为 Resource 单独测量批量安装、替换、撤销以及 `capabilities.describe`。用同一夹具在基线与候选版本交替运行至少五轮。覆盖真实 Gateway 两项和 1、100、1,000 项动态资源。验证数量、指纹、旧租约、版本、通知和失败数，分别报告 p50、p95、范围与构建参数。分开统计生产代码、测试和文档净行数。100 倍提速和减半代码量是待验证的目标，不能用减少返回内容或放松权限达成。

Measure Resource installation, replacement, withdrawal and discovery separately. Alternate baseline and candidate at least five times on the same fixtures, covering the Gateway pair and 1, 100 and 1,000 dynamic entries. Verify counts, fingerprints, stale leases, revisions, notifications and failures. Report p50, p95, ranges and build settings. Separate production, test and documentation line deltas. Evaluate the 100× speed and 50% code reduction goals without dropping output or weakening access control.
