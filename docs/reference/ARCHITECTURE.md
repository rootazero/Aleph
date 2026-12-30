# Aleph Architecture

> Complete system architecture overview

> **Terminology:** See [GLOSSARY.md](./GLOSSARY.md) for canonical Anthropic-aligned definitions of Harness, Sandbox, Session, Tools, Orchestrator, and AcpAdapter.

---

## System Diagram

```
┌─────────────────────────────────────────────────────────────────────────────┐
│                           INTERFACE LAYER (I/O)                               │
├─────────────────────────────────────────────────────────────────────────────┤
│  ┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐  ┌──────────┐      │
│  │ macOS    │  │ Desktop  │  │   CLI    │  │ Telegram │  │ Discord  │      │
│  │  App     │  │ Host(s)  │  │          │  │Interface │  │Interface │      │
│  └────┬─────┘  └────┬─────┘  └────┬─────┘  └────┬─────┘  └────┬─────┘      │
│       │             │             │             │             │             │
│       └─────────────┴─────────────┴─────────────┴─────────────┘             │
│                                   │                                          │
│                          WebSocket (JSON-RPC 2.0)                           │
│                          ws://127.0.0.1:18790/ws                             │
└───────────────────────────────────┬─────────────────────────────────────────┘
                                    │
┌───────────────────────────────────┴─────────────────────────────────────────┐
│                              GATEWAY LAYER                                   │
│                         (Control Plane + Routing)                           │
├─────────────────────────────────────────────────────────────────────────────┤
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐        │
│  │   Router    │  │  Session    │  │   Event     │  │  Security   │        │
│  │  (JSON-RPC) │  │  Manager    │  │    Bus      │  │  (Auth)     │        │
│  └─────────────┘  └─────────────┘  └─────────────┘  └─────────────┘        │
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐        │
│  │ Interface   │  │   Config    │  │  Webhooks   │  │    Cron     │        │
│  │  Registry   │  │ Hot Reload  │  │             │  │  Scheduler  │        │
│  └─────────────┘  └─────────────┘  └─────────────┘  └─────────────┘        │
└───────────────────────────────────┬─────────────────────────────────────────┘
                                    │
┌───────────────────────────────────┴─────────────────────────────────────────┐
│                              AGENT LAYER                                     │
│                    (Orchestrator → Harness → Think → Act)                   │
├─────────────────────────────────────────────────────────────────────────────┤
│  ┌─────────────────────────────────────────────────────────────────────┐   │
│  │                        Orchestrator                                  │   │
│  │  Resolves AgentDef + FlowSpec, builds HarnessDeps, dispatches       │   │
│  └───────────────────────────────┬──────────────────────────────────────┘   │
│                                  │ HarnessRunner::run                       │
│  ┌───────────────────────────────▼──────────────────────────────────────┐   │
│  │                         AgentHarness                                 │   │
│  │  ┌─────────┐  ┌─────────┐  ┌─────────┐  ┌─────────┐  ┌─────────┐   │   │
│  │  │ Context │→ │  Think  │→ │   Act   │→ │Stop-Hook│→ │ Compact │   │   │
│  │  │ (Budget)│  │(Thinker)│  │ (Tools) │  │  Check  │  │ (Budget)│   │   │
│  │  └─────────┘  └─────────┘  └─────────┘  └─────────┘  └─────────┘   │   │
│  └─────────────────────────────────────────────────────────────────────┘   │
│  ┌──────────────┐  ┌──────────────┐  ┌──────────────┐                      │
│  │  ToolService │  │    Guards    │  │   Overflow   │                      │
│  │  (Tool Exec) │  │  (Safety)    │  │  Detector    │                      │
│  └──────────────┘  └──────────────┘  └──────────────┘                      │
└───────────────────────────────────┬─────────────────────────────────────────┘
                                    │
┌───────────────────────────────────┴─────────────────────────────────────────┐
│                            EXECUTION LAYER                                   │
├─────────────────────────────────────────────────────────────────────────────┤
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐        │
│  │   Thinker   │  │  Executor   │  │    Tool     │  │    Exec     │        │
│  │ (LLM Call)  │  │ (Tool Run)  │  │   Server    │  │  (Shell)    │        │
│  └─────────────┘  └─────────────┘  └─────────────┘  └─────────────┘        │
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐        │
│  │  Providers  │  │  Builtin    │  │    MCP      │  │  Extension  │        │
│  │ (AI APIs)   │  │   Tools     │  │   Client    │  │  (Plugins)  │        │
│  └─────────────┘  └─────────────┘  └─────────────┘  └─────────────┘        │
└───────────────────────────────────┬─────────────────────────────────────────┘
                                    │
┌───────────────────────────────────┴─────────────────────────────────────────┐
│                            STORAGE LAYER                                     │
├─────────────────────────────────────────────────────────────────────────────┤
│  ┌──────────────────────┐  ┌────────────────┐  ┌─────────────────┐          │
│  │  Memory (SQLite+vec0)│  │ Resilience     │  │  Config Store   │          │
│  │  ┌──────┐ ┌───────┐  │  │   (SQLite)     │  │  ┌─────┐┌────┐ │          │
│  │  │Facts │ │ Graph │  │  │  ┌──────────┐  │  │  │TOML ││Keys│ │          │
│  │  │+Vec  │ │ Nodes │  │  │  │  State   │  │  │  │File ││    │ │          │
│  │  │+FTS  │ │ Edges │  │  │  │ Database │  │  │  └─────┘└────┘ │          │
│  │  └──────┘ └───────┘  │  │  └──────────┘  │  └─────────────────┘          │
│  └──────────────────────┘  └────────────────┘                               │
└─────────────────────────────────────────────────────────────────────────────┘
```

---

## Capability Plane

> Cross-subsystem entry points are indexed in [Feature Locator](FEATURE_LOCATOR.md#current-state--当前现状). / 跨子系统入口见[功能定位](FEATURE_LOCATOR.md#current-state--当前现状)。

**Everything externally composable is a Capability.** An independently discoverable, invokable, subscribable, or manageable operation has a source-owned contract. / 可独立发现、调用、订阅或管理的操作，都有由生产来源持有的能力契约。

| 概念 / Concept | 当前职责与入口 / Current role and entry point |
| --- | --- |
| Capability | 架构原则与语义契约。`CapabilityDescriptor` 描述身份、作用域和行为，生产来源决定准入、发布和撤销。 / Architectural principle and semantic contract. `CapabilityDescriptor` describes identity, scope, and behavior. The production source owns admission, publication, and withdrawal. [Descriptor](../../src/capability/descriptor.rs) |
| Harness | Agent 执行循环。`AgentHarness::run` 驱动 Think 和 Act，模型选定动作，Harness 交由执行入口处理并返回结果。 / The Agent execution loop. `AgentHarness::run` drives Think and Act. The model selects an action and the Harness submits it to execution and returns the outcome. [Agent Harness](../../src/harness/agent.rs) |
| Zahir | Core 能力访问接口。`Zahir` trait 与 `ZahirFacade` 提供作用域描述、解析、租约校验和订阅。`ProjectionHost` 接入来源并提供派生的实时视图。 / The Core capability access interface. The `Zahir` trait and `ZahirFacade` provide scoped description, resolution, lease validation, and subscriptions. `ProjectionHost` connects sources and delivers derived live views. [Facade](../../src/capability/facade.rs) · [Host](../../src/capability/projection_host.rs) |
| Plugin | 扩展包和装配机制。Manifest 记录贡献，`ExtensionManager` 管理已安装实例的发现、准入、装载与撤销，各贡献由相应的运行时来源发布。 / A package and assembly mechanism. The manifest declares contributions, `ExtensionManager` manages instance discovery, admission, loading, and withdrawal, and the appropriate runtime sources publish the contributions. [Plugin system](PLUGIN_SYSTEM.md) |

`ToolHandlerRegistry` owns Tool publication, `ChannelRegistry` owns live Channel registrations, `ProviderHandle` owns provider phase and generation, and `OwnershipTree` owns lifetime and revocation. MCP and Gateway adapters derive their public catalogs from these sources and apply their own protocol access rules. `Zahir::subscribe` anchors its change set to a fresh snapshot. Live Tool watches use `ProjectionHost::attach`. [MCP adapter](../../src/gateway/mcp_face/mod.rs) · [Core startup](../../src/bin/aleph-server/commands/start/mod.rs)

`ToolHandlerRegistry` 持有 Tool 发布，`ChannelRegistry` 持有运行中的 Channel 注册，`ProviderHandle` 持有 Provider 状态与代次，`OwnershipTree` 持有生命周期与撤销。MCP 和 Gateway 适配器从这些来源派生各自的公共目录，并应用协议访问规则。`Zahir::subscribe` 以新读到的快照为变更集起点，Tool 实时监听使用 `ProjectionHost::attach`。 [MCP 适配器](../../src/gateway/mcp_face/mod.rs) · [Core 启动](../../src/bin/aleph-server/commands/start/mod.rs)

**Zahir 受管资源 / Zahir owned resources**

[ProviderRegistry::replace_owned_resources](../../src/capability/provider_registry.rs) 在写锁内预检声明和版本，向 [OwnershipTree](../../src/capability/ownership.rs) 提交保留令牌、本目录精确匹配的撤回令牌和新绑定。树锁内复核代次和来源有效期，保留项不换代。仅保留项的事务可以更新路由，不增加目录版本或发布目录通知。注册令牌绑定到签发它的树。即使两棵树的 ID、可见域和绑定编号相同，外来令牌也无法准入、撤回或回滚本地绑定。同 ID 替换会生成新绑定。所有权键包含可见域，跨域替换会撤回旧域的绑定。正常发布在写锁内执行回调，变更共享一次 Provider 版本推进，解锁后通知一次。目录版本耗尽时，含新声明的批次整体拒绝。无新声明的撤回仍可撤销精确匹配的树绑定，保留目录项与版本，跳过发布回调，仅在实际撤权后通知。[ZahirFacade](../../src/capability/zahir_facade.rs) 从同一份目录按受众、作用域和有效绑定读取声明。当前声明仅供管理者与可信进程内调用，普通 Provider 和 Skill 不会自动公开。Channel 实例在释放读锁后按 ID 和代次匹配实时状态，缺失或过期时省略。[encode_descriptions](../../src/gateway/handlers/capabilities.rs) 将本次调用获准的 [CapabilityDescription](../../shared/protocol/src/capability.rs) 字段直接移入响应，最终字节序列化由传输层处理。RPC 顶层游标仍来自 Special，Zahir 快照游标仍来自 Tool。两者均不代表跨来源的一致版本。

ProviderRegistry preflights the batch and revision under its write lock. It submits retained tokens, exact local withdrawal tokens and new bindings to OwnershipTree. OwnershipTree checks generations and source expiry under its lock. Retained entries keep their revisions. A retain-only transaction can publish routes without a catalog change or notification. Each registration token identifies its issuing tree. Matching IDs, scopes and binding numbers across trees cannot grant admission, retire or roll back a local binding. Replacing an ID creates a fresh binding. Visibility is part of the ownership key, so a scope change retires the binding in the previous scope. Normal publication runs the callback under the write guard. A change advances one provider revision and triggers one notification after unlock. At revision exhaustion, a batch containing new rows fails in full. A withdrawal without new rows can still revoke matching tree bindings. It preserves catalog entries and the revision, skips the publication callback and notifies only on actual revocation. ZahirFacade reads one catalog by audience, scope and live binding. These declarations admit operators and trusted in-process callers. Ordinary providers and Skills stay private to this discovery path. After releasing the read lock, the host matches live Channel status by ID and generation and omits stale or missing instances. The encoder moves the admitted descriptor and schema values for this call into the response. The transport serializes it to bytes. RPC and Zahir snapshot cursors still track Special and Tool respectively. Neither represents a cross-source revision.

[发现请求](../../src/gateway/handlers/capabilities.rs)可以多次读取 Provider 目录。Voice 需要存活的来源，非成员路径会查询 Browser 项，Graph 不读该目录。[既有争用实验](../superpowers/runs/2026-12-12-zahir-discovery-lock-contention.md)记录的是当时的读取路径。当前受管资源一次扫描保持批次完整，单项读取、社区刷新和状态复核之间允许发生替换。

**Sandbox Capability 契约**

- 启动时 [ProjectionHost](../../src/capability/projection_host.rs) 把同一 `Arc<SandboxProvider>` 交给 `ZahirFacade::mount_sandbox`。[OwnedResource::sandbox](../../src/capability/owned_resource.rs) 复用 owner 的实际句柄、注册和 schema 指纹。`aleph/resources/sandbox` 是运维可见的 `Resource`，owner 和 lifetime 为 Runtime，`revision` 和 schema 版本均为 1，提供 `ProviderLifecycle`，不可直接调用。原生 `ProviderId` 为 `sandbox`，传输为 `Bridge`。`sandbox:native` 是[启停设置](CAPABILITY_SETTINGS.md)的稳定 ID。`capabilities.describe` 和诊断可以读取冷态及禁用状态，执行仍需通过 owner 的异步准入。
- [ZahirFacade](../../src/capability/zahir_facade.rs) 在目录读锁外向原生 owner 采样，再按注册令牌、来源实例、树代次与有效期复核，失效则舍弃。只有原生和社区沙箱描述需要复制令牌。社区刷新单独串行，读跨进程登记状态时不占 Provider 目录锁，按来源代次增量发布。描述在最后一次异步等待后检查访问域。查询、授权和执行各有检查点，目录游标不能代替执行租约。
- `aleph/resources/sandbox.<id>` 标识社区来源。只有当前授权且实际存活的匹配进程才能支撑可用状态和有效租约。进程退役、来源替换或撤权后须重新验证。[状态字段和公开协议](SANDBOX.md#社区沙箱协议)与原生私有 IPC 分开演进。桌面 IPC 与 Gateway 共享 Core 的权限和执行决策，桌面 Bridge 职责不变。

[第五轮原子发布实验](../superpowers/runs/2026-12-13-zahir-atomic-publication.md)使用增量更新合入前的实现。当前目录按全局 ID 去重，树按 ID 和可见域检查冲突。树按安装顺序返回令牌，目录按相同顺序配对。目录写锁和树锁同时保护目录更新与发布回调。

[Round five](../superpowers/runs/2026-12-13-zahir-atomic-publication.md) measured the implementation before incremental updates. The registry deduplicates global IDs. The tree checks ID and visibility conflicts and returns tokens in installation order. The registry pairs entries in that order. Both locks cover the catalog update and publication callback.

[第六轮](../superpowers/runs/2026-12-13-zahir-provider-incremental.md)区分配置补丁预检和持久化后应用。Search 在两处都可能构造变化项，只有后者发布。直接应用即使复用整份注册表，仍校验保留绑定。仅修改 max_results 时可更换路由且不推进后端目录版本。成功批次一次推进，失败刷新可能按项撤销。

[Round six](../superpowers/runs/2026-12-13-zahir-provider-incremental.md) separates patch preflight from persisted apply. Both can build changed providers. Only apply publishes. Even a fully reused registry validates retained bindings on direct apply. Changing max_results can replace routes without advancing the backend catalog. Successful edits advance it once per batch. Failed refresh can withdraw items separately.

[第七轮](../superpowers/runs/2026-12-14-zahir-staggered-reads.md)区分三种时间。客户端在途包含排队和传输。Search 过滤查询跳过 Channel 实例发布确认，仍可能在最终映射之前或映射时等待目录。允许查看实例的全量查询会复核发布代次，代次变化可触发重读。special cursor 与资源行版本独立，校验批次须核对完整行集和版本向量。

[Round seven](../superpowers/runs/2026-12-14-zahir-staggered-reads.md) separates client time, publication confirmation and catalog acquisition. Client time includes queues and transport. Search-scoped reads skip Channel instance confirmation but can wait on the catalog before or during mapping. Eligible full reads recheck publication generations and may retry. The special cursor is independent of resource revisions. Check all rows and their version vector to identify a batch.

[第十轮原版实验](../superpowers/runs/2026-12-16-zahir-arrival-distribution.md)沿用同一生产路径。测量工具排空后才用同进程锚点、完整快照与可行历史归属读取。预排时点不能证明提交时间，辅助同步与无写对照不能替代独立验证。首个选参进程因系统换出增加被排除，未改变生产协议。

[第九轮实服测量](../superpowers/runs/2026-12-15-zahir-gateway-value-reuse-r9.md)保留上述响应契约。生产 Channel 服务和类型在零实例时仍然挂载。核验配置写入时，按发布者与目标序列检查 [Channel 确认](../../src/gateway/channel_registry/publication.rs)，独立检查 [Search 提交](../../src/search/handle.rs) 和有序读回。目录 cursor 不能标识 Search 批次。

[Round 9](../superpowers/runs/2026-12-15-zahir-gateway-value-reuse-r9.md) keeps the response contract. Channel service and types remain mounted with zero instances. Match publication acknowledgements to the publisher and target sequence. Check Search commits and ordered reads independently. The directory cursor does not identify a Search batch.

[Gateway 响应出口](../superpowers/runs/2026-12-15-zahir-gateway-response.md)位于中间件返回之后。常规路径将响应重新序列化为 JSON 值，插入同级的 traceparent，再编码发送。提前拒绝和普通幂等命中可直接编码。即使没有 Channel 实例，生产宿主也注册 Channel 服务并连接发布确认。比较发现成本时须核对完整挂载、可见域和写入确认，单看 Search 行无法证明等价。

The [Gateway response path](../superpowers/runs/2026-12-15-zahir-gateway-response.md) rebuilds a JSON value after middleware, adds a sibling traceparent and encodes it. Early rejections and ordinary idempotency hits can encode directly. Even with zero Channel instances, production registers the Channel service and connects publication receipts. Match the full bindings, visibility and write acknowledgments before comparing discovery costs. Identical Search rows alone cannot establish equivalence.

Start with the independent consumer, then identify the production source that owns publication and revocation. Reuse its descriptor and lease when adding an adapter. An eligible WASM plugin publishes its Tool declaration to `ToolHandlerRegistry`. Agent and MCP derive their visible catalogs from that publication. A permitted call can start an eligible cold provider through existing execution gates. A replaced publication invalidates captures for its previous generation. / 开发时先找出独立消费者，再定位负责发布和撤销的生产来源，增加适配器时复用来源的描述符和租约。符合条件的 WASM 插件把 Tool 声明发布到 `ToolHandlerRegistry`，Agent 和 MCP 从这份发布各自派生可见目录。获准调用可通过现有执行准入启动符合条件的冷态 Provider，发布被替换后旧代次的执行凭据失效。 [Plugin Tool convergence / 插件 Tool 收敛](../superpowers/runs/2026-12-09-plugin-capability-convergence.md)

Source owners handle startup and shutdown at their typed entry points. For example, the admitted Tool call reaches the WASM owner, and `mcp_config.provider_start` reaches the outbound MCP supervisor. Durable Tool attempt settlement and recovery use the execution journal and session event store. [Tool dispatch](../../src/tools/scoped/dispatch.rs) · [MCP lifecycle](MCP_CAPABILITY.md) · [Execution journal](../../src/tools/execution_journal.rs)

启动和停止由生产来源在各自的类型化入口处理。例如，获准调用抵达 WASM Tool owner，`mcp_config.provider_start` 抵达出站 MCP supervisor。Tool 尝试的持久化结算及恢复使用执行日志和会话事件存储。 [Tool 派发](../../src/tools/scoped/dispatch.rs) · [MCP 生命周期](MCP_CAPABILITY.md) · [执行日志](../../src/tools/execution_journal.rs)

以插件发布 Tool 为例，两条消费路径共享同一发布来源和调用准入。 / For a plugin Tool, both consumer paths share the publication source and call admission.

```mermaid
flowchart LR
    P[Plugin manifest and runtime owner] -->|publishes Tool| R[ToolHandlerRegistry]
    R -->|descriptor and revision| Z[Zahir and ProjectionHost]
    R -->|catalog inputs| M[Inbound MCP face]
    H[Agent Harness] -->|ToolService| A[Scoped Tool admission]
    M -->|tools/call| A
    A -->|resolve and validate lease| Z
    A -->|admitted invocation| T[Source handler]
```

A callable Tool is represented by one `ToolCapabilityDescriptor` and one live handler in `ToolHandlerRegistry` once active. Agent metadata, ToolCatalog, MCP, and recovery consume that contract. / 可调用 Tool 激活后由 `ToolHandlerRegistry` 中的一份 `ToolCapabilityDescriptor` 和一个生效的 handler 表示。Agent 元数据、ToolCatalog、MCP 和恢复逻辑均消费该契约。

```text
Tool registration
  -> ToolCapabilityDescriptor + live handler (one atomic generation)
  -> entries_snapshot() / revision change feed
  -> model metadata | ToolCatalog | MCP bridge | Loop execution index
  -> EffectScope-compatible registration disposer
  -> recovery ReplayPolicy lookup (fail-closed until call-time revision exists)
```

`CapabilityKind` identifies the primary category. `CapabilityDescriptor::facets` declares composable behavior through `Callable`, `EventSource`, `Subscription`, `ProviderLifecycle`, and `ExternalEffect`. `Scope::facet` filters descriptions and hosted Tool views. The Tool adapter declares `Callable` and adds `ExternalEffect` for tools with the corresponding effect classification. Channel providers declare their facets on the registered Channel descriptor. [Tool adapter](../../src/capability/backend.rs) · [Channel Capability](#feishu-channel-capability--飞书-channel-capability)

`CapabilityKind` 标识主类别。`CapabilityDescriptor::facets` 使用 `Callable`、`EventSource`、`Subscription`、`ProviderLifecycle` 与 `ExternalEffect` 声明可组合行为。`Scope::facet` 筛选能力描述和托管的 Tool 视图。Tool 适配器声明 `Callable`，有对应效果分类时增加 `ExternalEffect`。Channel Provider 在注册的 Channel 描述符上声明自身 facet。 [Tool 适配器](../../src/capability/backend.rs) · [Channel 能力](#feishu-channel-capability--飞书-channel-capability)


### Gateway capability descriptions / Gateway 能力描述

`capabilities.describe` projects the mounted Special registry and the typed sources for providers and Channels. The Gateway handler applies the caller scope. `tools.catalog` reads the tool catalog through its own handler. Memory lifecycle transitions and operation admission stay with `MemoryRuntime`. Its graph recompute status reaches operators through the typed Resource description. [Capability handler](../../src/gateway/handlers/capabilities.rs) · [Tool catalog handler](../../src/gateway/handlers/tools_visibility.rs) · [Memory lifecycle](MEMORY_SYSTEM.md#runtime-lifecycle-boundary--运行时生命周期边界)

`capabilities.describe` 投影已挂载的 Special 注册表，以及 Provider 和 Channel 的类型化来源，由 Gateway handler 按调用者权限域筛选。`tools.catalog` 通过自己的 handler 读取工具目录。Memory 的生命周期转换和操作准入由 `MemoryRuntime` 持有。管理者可通过类型化 Resource 描述读取图重算状态。 [能力描述入口](../../src/gateway/handlers/capabilities.rs) · [工具目录入口](../../src/gateway/handlers/tools_visibility.rs) · [Memory 生命周期](MEMORY_SYSTEM.md#runtime-lifecycle-boundary--运行时生命周期边界)

### B4 plugin authority chain / 插件权限链

B4 (`d53821d7f`) binds canonical plugin execution to a captured
`CanonicalEntryLease` and the exact `DispatchVerdict` from existing scoped gates.
`PluginActivationAuthority` derives only from that task-local sealed verdict plus
registry-owned `ReadySnapshot` publication. `PluginCanonicalHandler` and
`ExtensionManager::call_plugin_tool_with_authority` revalidate provider/owner
generations, mount identity, binding, descriptor/caller/input, and publication
before/after waits and immediately before guest admission; stale, replaced, or
ownerless compatibility paths fail closed.

This does not unify direct mounted-only RPC with raw `tools.invoke` compatibility
semantics or grant Cold tool-only WASM an activation proxy at discovery time.
B5 (2026-10-23) adds the explicit enable-driven activation path without changing
the callable authority; B6 adds the real boot activation pass and Tool/Plugin lifecycle acceptance; see the B6 addendum below. See
[Tool System — B4](TOOL_SYSTEM.md#b4-canonical-plugin-dispatch--规范插件派发) for the dispatch boundary.

B4（`d53821d7f`）把 canonical plugin 执行绑定到捕获的 `CanonicalEntryLease`
与既有 scoped gates 形成的精确 `DispatchVerdict`。`PluginActivationAuthority`
只从该 task-local sealed verdict 与 registry-owned `ReadySnapshot` publication
派生。`PluginCanonicalHandler` 与 `ExtensionManager::call_plugin_tool_with_authority`
在等待前后及 guest admission 紧前复检 provider/owner generation、mount identity、
binding、descriptor/caller/input 与 publication；陈旧、被替换或无 owner 的兼容路径
fail-closed。

这不统一 direct mounted-only RPC 与 raw `tools.invoke` 的兼容语义，也不赋予 Cold
tool-only WASM 在 discovery 期的 activation proxy。B5（2026-10-23）补上显式 enable
驱动的激活路径，且不改变 callable 权威；B6 现在补上真实 boot activation pass 与
Tool/Plugin lifecycle 验收；派发边界详见上方 Tool System 链接。

### B5 plugin activation lifecycle / 插件激活生命周期

B5 (2026-10-23) wires exactly one thing: the explicit activation of eligible tool-only WASM through the existing plugin-control path. Discovery declares `Cold` and nothing else — no VM, no published tool surface, no registry revision change. The single production entry is `ExtensionManager::set_plugin_enabled(id, true)` → `reconcile_plugin_control_locked` (under `load_guard`) → capture the exact `RuntimeOwner` incarnation → release the guard → `RuntimeOwner::activate_owner` → re-acquire the guard → re-verify current owner (`Arc::ptr_eq`), provider `Ready`, registry row `Loaded`, identity and receipt present, scope still held. Only then does the outcome become `Mounted`; anything else is `Failed` at the Reconcile phase.

The process-global manager Arc installs a `Weak` activation context in `init_extension_manager` only; the retained activation task never strongly holds the manager, and an unattached context fails closed. `ToolHandlerRegistry` remains the sole callable authority, with the existing exact receipt / revision / generation fencing on Ready publication, revoke, and replacement. Disable revokes publication, drains and joins in-flight guest calls, then unloads and disposes the scope; stale owner, provider generation, mount identity, and lease all fail closed. Zahir observers subscribe before the snapshot, treat the snapshot as their anchor, receive live broadcast only, and resync through `Invalidated` on lag — there is no durable registry replay, and `SessionEventStore` remains the only session durability source.

Historical B5 validation: `cargo fmt --all --check` passed; `cargo check -p alephcore -p aleph-slot-api --all-targets` passed; targeted lib tests passed — extension lifecycle 57, tool registry 53, Zahir facade 23, session 352; `cargo test -p alephcore --lib` passed with 21488 passed, 0 failed, 20 ignored; `cargo clippy --workspace --all-targets` passed with warnings (a large `Result` `Err` variant at `src/extension/plugin_ops.rs:877` plus two pre-existing registry test lints). Historical B5 deferred scope: boot auto-activation, MCP lazy semantics, EffectClaim producer, automatic Safe Replay, universal durable scheduler, remaining capability kinds, durable external-effect exactly-once, and `src/harness/`.

B5（2026-10-23）只接一件事：eligible tool-only WASM 的**显式**激活，走既有 plugin control 路径。discovery 只声明 `Cold`：不启动 VM、不发布 tool surface、registry revision 不变。唯一生产入口是 `ExtensionManager::set_plugin_enabled(id, true)` → `reconcile_plugin_control_locked`（在 `load_guard` 内）→ 捕获 exact `RuntimeOwner` incarnation → 释放 guard → `RuntimeOwner::activate_owner` → 重新取回 guard → 复检 current owner（`Arc::ptr_eq`）、provider `Ready`、registry row `Loaded`、identity 与 receipt 齐备、scope 仍持有；全部成立才是 `Mounted`，否则 `Failed`（Reconcile 阶段）。

进程级 manager Arc 只在 `init_extension_manager` 装 `Weak` 激活上下文；retained activation task 不强持 manager；未 attach 一律 fail-closed。`ToolHandlerRegistry` 仍是唯一 callable authority，Ready publication / revoke / replacement 沿用既有 exact receipt / revision / generation fencing。disable ⇒ revoke publication ⇒ drain/join 在途 guest 调用 ⇒ unload/dispose scope；陈旧 owner、provider generation、mount identity、lease 一律 fail-closed。Zahir observer 先 subscribe 再取 snapshot，snapshot 是锚点，broadcast 只是 live notification，lag 时以 `Invalidated` 触发 resync；**没有** durable registry replay，durable recovery 只认 `SessionEventStore`（session durability）。

B5 历史基线验证：`cargo fmt --all --check` 通过；`cargo check -p alephcore -p aleph-slot-api --all-targets` 通过；定向 lib 测试通过——extension lifecycle 57、tool registry 53、Zahir facade 23、session 352；`cargo test -p alephcore --lib` 通过：21488 passed / 0 failed / 20 ignored；`cargo clippy --workspace --all-targets` 通过但带 warnings（`src/extension/plugin_ops.rs:877` 的 large `Result` `Err` 变体，另有两处既有 registry 测试 lint）。deferred：boot 期 auto-activation、MCP lazy semantics、`EffectClaim` producer、automatic Safe Replay、universal durable scheduler、其余 Capability kinds、durable external-effect exactly-once、`src/harness/`。

### B6 Tool/Plugin boot activation / B6 Tool/Plugin 启动激活

B6 connects enabled, eligible tool-only WASM to the real `ExtensionManager::ensure_loaded` path. Discovery remains Cold under `load_guard`; exact owners activate outside that guard; a shared proof checks current owner incarnation, provider `Ready`, row `Loaded`, mount identity, receipt, and effect scope before publishing `cache_state.loaded=true`. `boot_guard` serializes the whole pass, and public `load_all`/`reload` remain discovery-only primitives that are mutually exclusive with boot. Per-plugin failures close admission, leave the provider `Failed`, record the owner/row failure, and allow other owners to settle. Read-side catalog/describe/resolve/`plugins.list`/observer/doctor paths do not activate. Stage H makes the distinction explicit: `ensure_discovered()` is declaration-only discovery, while `ensure_loaded()` and explicit enable/reload/control remain activation boundaries. Startup catalog and agent-run paths remain activation boundaries only where they invoke the existing load/activation path; scoped `describe`, `resolve`, and hosted Tool views read published provider state.

D-A selects the `ensure_loaded` two-phase entry; D-B is the user-confirmed per-plugin fail-closed policy; D-C lists the remaining legal Cold paths; D-D keeps public load/reload discovery-only. Real WASM tests cover single and concurrent boot ensure effects, while existing B5 lifecycle tests cover publication, revoke, drain/join/dispose, replacement, stale handles, and observer behavior. B6 remains limited to the Tool/Plugin slice; the B6 historical scope left channel, terminal, memory, MCP, replay, scheduler, EffectClaim, external exactly-once, and other Capability kinds deferred. B7 and B8.2 record the pre-migration Feishu lifecycle. The current Feishu runtime is documented in [Gateway](GATEWAY.md#feishu-provider--飞书-provider).

B6（Tool/Plugin 启动激活）把 enabled 且 eligible 的 tool-only WASM 接入真实
`ExtensionManager::ensure_loaded`：discovery 在 `load_guard` 内保持 Cold，exact owner
在 guard 外激活，共享 proof 统一检查 current owner incarnation、provider `Ready`、row
`Loaded`、mount identity、receipt 与 effect scope，全部成立后才发布
`cache_state.loaded=true`。`boot_guard` 串行化整个 pass；public `load_all`/`reload` 仍是
与 boot 互斥的 discovery-only 原语。单插件失败会 close admission、使 provider 进入
`Failed`、记录 owner/row failure，并继续 settle 其他 owner。catalog/describe/resolve/
`plugins.list`/observer/doctor 等读侧不触发 activation。Stage H 进一步明确：
`ensure_discovered()` 只做 declaration-only discovery，而 `ensure_loaded()` 与显式
enable/reload/control 仍是 activation boundary。startup catalog 与 agent-run 路径只有在
调用既有 load/activation 路径时才是 activation boundary；`describe` / `resolve` /
`ProjectionHost::attach` 等读侧入口读取 Provider 发布状态。

D-A 选择 `ensure_loaded` 两段式入口；D-B 是用户确认的 per-plugin fail-closed；D-C
列出仍可见 Cold 的合法路径；D-D 保持 public load/reload discovery-only。真实 WASM 测试
覆盖单次与并发 boot ensure 的效果，既有 B5 lifecycle 测试覆盖 publication、revoke、
drain/join/dispose、replacement、stale handle 与 observer。B6 只覆盖 Tool/Plugin slice；
B6 的历史范围把 channel、terminal、memory、MCP、replay、scheduler、EffectClaim、external exactly-once
与其他 Capability kinds 留在 deferred。下方 B7 与 B8.2 记录迁移前的生命周期边界。飞书当前运行路径见 [Gateway](GATEWAY.md#feishu-provider--飞书-provider)。

### Stage H declaration-only plugin reads / Stage H 插件只读声明发现

Stage H keeps the B5/B6 owner and publication authorities while splitting the existing `ExtensionManager` discovery walk into a declaration-only read path. `ensure_discovered()` scans, parses and admits installed extensions, publishes declaration rows, and declares eligible tool-only WASM as `RuntimeOwner(Cold)`; it does not unmount existing owners, clear the owner table, mount deferred providers, read guest bytes, create provider resources, or publish callables. `plugins.list`, plugin-management read actions and Hub installed reconciliation use this path. `ensure_loaded()` and explicit enable/reload/control calls remain the activation boundaries and continue through the existing owner and canonical `ToolHandlerRegistry` path.

The `discovered` bit is a derived cache of completed declaration work. Reload invalidates it; it is not durable enabled state, provider state, a generation map or a second owner authority. Stage H is limited to ExtensionManager-managed tool-only WASM. Channel, PTY, memory, MCP and other provider kinds remain deferred, and this slice makes no claim about RSS, thread, engine/JIT, executable-page or OS-mapping reclamation.

Stage H 在保留 B5/B6 owner 与 publication authority 的前提下，把既有 `ExtensionManager` discovery walk 分成 declaration-only read path。`ensure_discovered()` 扫描、解析并 admission 已安装 extension，发布 declaration row，并将 eligible tool-only WASM 声明为 `RuntimeOwner(Cold)`；它不卸载现有 owner、不清空 owner table、不 mount deferred provider、不读取 guest bytes、不创建 provider resource，也不发布 callable。`plugins.list`、plugin management 的读 action 与 Hub installed reconciliation 使用这条路径；`ensure_loaded()` 与显式 enable/reload/control 仍是 activation boundary，继续走既有 owner 与 canonical `ToolHandlerRegistry` 路径。

`discovered` 只是已完成 declaration work 的派生缓存；reload 会使它失效。它不是 durable enabled state、provider state、generation map 或第二份 owner authority。本 Stage H 只覆盖 ExtensionManager 管理的 tool-only WASM；channel、PTY、memory、MCP 与其他 provider kind 仍 deferred，也不声明 RSS、thread、engine/JIT、executable page 或 OS mapping reclamation。

`Current closure (2026-11-03):` the Stage H declaration read still performs no guest read, provider authentication, or resource creation, but it now publishes metadata-only Cold declarations in the existing canonical Tool registry. An exact permitted canonical Tool call may activate the retained owner through the existing single-flight path; only after Ready publication and identity/generation checks does it re-enter the Ready handler. Read-side catalog, scoped `describe` and `resolve`, hosted Tool views, observer, and doctor calls never activate, while transport compatibility remains mounted-only. The dated B5/B6 paragraphs above remain historical evidence where they say that no callable metadata entry is published.

`当前闭合（2026-11-03）：` Stage H 的声明读取仍不读取 guest、不认证 provider、不创建 resource，但现在会在既有 canonical Tool registry 中发布只含 metadata 的 Cold declaration。只有通过权限与 scope 的 exact canonical Tool call 才可能经既有 single-flight 路径激活 retained owner；Ready publication 与 identity/generation 校验完成后，调用才重新进入 Ready handler。catalog、作用域 `describe` 与 `resolve`、实时 Tool 视图、observer、doctor 等读侧永不激活，transport compatibility 仍保持 mounted-only。上方 B5/B6 日期段落属于历史证据，其中“没有发布 callable metadata entry”的表述不代表当前状态。

### Bounded Tool ProjectionHost mount evidence / 有界 Tool ProjectionHost 挂载证据（2026-11-03）

The November 3 production startup verification covered the bounded Tool mount. The current `src/bin/aleph-server/commands/start/mod.rs` creates one canonical `ToolHandlerRegistry` and one shared `Arc<OwnershipTree>`, passes them to `ProjectionHost::mount_with_runtime_sources` alongside the configured sources, installs the host, and awaits `wait_until_ready` before later consumers. `src/capability/projection_host.rs` constructs the facade and subscribes to registry, ownership, and special-capability streams before the initial snapshot, queues that snapshot for the default consumer, and starts the source/applier workers. `src/bin/aleph-server/commands/start/builder/startup_resources.rs` stops Memory before `ProjectionHost::close_and_await`. The host owns cancellation-safe teardown and joins both workers.

The evidence distinguishes static wiring from observable effects. The startup ordering guards passed; real tests observed initial delivery through the default applier followed by fail-closed reads after close, ownership invalidation with unchanged registry revision, Memory Resource discovery with zero fake Tool entries, and lease rejection for custom-principal or foreign-tree authority. Cleanup tests observed Memory/host draining on early errors, preservation of the original startup error, cancellation-safe teardown, both worker joins, and idempotent concurrent close. All 12 named tests selected exactly one test and passed under the required memory gates; the full matrix and command evidence are in [`docs/superpowers/runs/2026-11-03-capability-tool-mount-evidence-run.md`](../superpowers/runs/2026-11-03-capability-tool-mount-evidence-run.md).

This closes only the provider-neutral Tool host and the source-backed Memory Resource composition used by this startup path. `ProjectionHost`/`ZahirFacade` remain derived read/projection/notification surfaces; callable Tool authority remains `ToolHandlerRegistry`, and ownership/provider/generation authorities remain separate. This does not establish universal all-writer Memory stop, native unload, RSS reduction, process isolation, external exactly-once, EffectClaim producer integration, Safe Replay, a universal scheduler, Feishu/channel/Terminal/MCP lazy integration, or mounts for the remaining capability kinds.

11 月 3 日的生产启动验证覆盖有界 Tool 挂载。当前 `src/bin/aleph-server/commands/start/mod.rs` 创建一个 canonical `ToolHandlerRegistry` 和一个共享 `Arc<OwnershipTree>`，与配置的源一同传入 `ProjectionHost::mount_with_runtime_sources`，安装宿主并等待 `wait_until_ready`，随后进入后续消费者。`src/capability/projection_host.rs` 构造 facade，在初始快照前订阅 registry、ownership 和 special-capability stream，把快照放入默认消费者的队列，并启动 source/applier worker。`src/bin/aleph-server/commands/start/builder/startup_resources.rs` 先停止 Memory，再执行 `ProjectionHost::close_and_await`。宿主负责取消安全的关闭流程并等待两个 worker 退出。

证据明确区分静态接线与可观察效果：启动顺序守卫通过；真实测试观察到 default applier 的 initial delivery、close 后 fail-closed read、registry revision 不变的 ownership invalidation、零 fake Tool entry 的 Memory Resource discovery，以及对 custom-principal/foreign-tree authority 的 lease 拒绝。清理测试观察到 early error 下的 Memory/host 排空、原始 startup error 保留、取消安全 teardown、两个 worker join 与并发 close 幂等。12 个 named test 均实际选中一个测试并通过，且每次 Cargo 前均通过要求的 memory gate；完整矩阵与命令证据见上述 run record。

本段只闭合 provider-neutral Tool host 与该启动路径使用的 source-backed Memory Resource 组合。`ProjectionHost`/`ZahirFacade` 仍是派生 read/projection/notification surface；callable Tool authority 仍是 `ToolHandlerRegistry`，ownership/provider/generation authority 仍各自独立。本段不建立 universal all-writer Memory stop、native unload、RSS reduction、process isolation、external exactly-once、EffectClaim producer、Safe Replay、universal scheduler、Feishu/channel/Terminal/MCP lazy integration，也不表示其余 capability kind 已挂载。

### Scoped Tool projection / Tool 作用域投影

`ToolBackendAdapter` evaluates kind, exact namespace, and facet on canonical Tool registry entries. It shares facet derivation with descriptor construction. `ZahirFacade::describe` reads one Tool publication and returns full descriptors with canonical schema fingerprints for entries that survive source visibility, scope, special capability precedence, and owner visibility. `ProjectionHost` selects Tool identities from its captured publication, reads their visible owner generations together, and uses those identities to read entries from that same publication. Subscribers can receive ownership invalidation and a fresh snapshot while the Tool registry cursor stays at the same publication. The snapshot is a read surface. Call admission continues through the canonical handlers and live ownership checks.

`ToolBackendAdapter` 在 canonical Tool registry 条目上判断 kind、namespace 精确匹配和 facet，并与完整 descriptor 共用 facet 推导。`ZahirFacade::describe` 读取一份 Tool publication，经来源可见性、作用域、special capability 优先级和 owner 可见性过滤后，为保留下来的工具返回完整 descriptor 与 canonical schema fingerprint。`ProjectionHost` 从捕获的 publication 选出 Tool identity，一次读取可见的 owner generation，再用这些 identity 从同一份 publication 取条目。Tool registry cursor 仍指向同一份 publication 时，订阅者也可收到 ownership invalidation 和新快照。快照是读面，调用准入继续经由 canonical handler 与实时所有权校验。

A live facet-filtered subscription tracks the Tool names represented by its snapshot and queued changes. A registry replacement can add a Tool to the scope, remove it, or replace it within the scope. The host sends `Registered`, `Unregistered`, or `Replaced` at that publication's revision. On overflow, `Invalidated` and a fresh snapshot replace the pending changes and reset membership together.

实时 facet 订阅记录快照和已入队变更所表示的 Tool 名称。注册表替换可使 Tool 进入、退出或留在作用域内，宿主以该次发布的 revision 发送 `Registered`、`Unregistered` 或 `Replaced`。队列溢出时，`Invalidated` 和新快照替换待发送变更，并同步重置成员集合。

### 出站 MCP 目录读取 / Outbound MCP catalog reads

已挂载的 Zahir 从 Core 的 `BindingCatalog` 读取出站 MCP Resource、Template、Prompt。连接目录决定连接活性与 PluginAccess。成功提交的目录保存有序描述符、完整 ID 索引和精确注册令牌。`OwnershipTree` 逐次提供实时 generation。Zahir 在列举和解析时应用请求可见性，验证时按发放连接键定位并比较完整 lease。读取路径只访问已有目录和连接。 [MCP Capability](MCP_CAPABILITY.md)

The mounted Zahir reads outbound MCP Resources, templates, and prompts from the Core `BindingCatalog`. The connection definitions own liveness and PluginAccess. Each committed catalog holds ordered descriptors, a full-ID index and exact registration tokens. `OwnershipTree` supplies the live generation on each read. Zahir applies request visibility when listing and resolving, and validates the full lease against its issuing connection key. Reads use the existing catalogs and connections. [MCP Capability](MCP_CAPABILITY.md)

### Current Generic Gateway source-owned capability read/lease slice / 当前 Generic Gateway 源所有 capability read/lease 切片（2026-10-30）

The bounded Generic Gateway implementation now has a source-owned asynchronous read/lease surface over existing `ChannelRegistry` Bound entries. `describe_bound_capabilities`, `list_bound_capabilities`, and `project_bound_capabilities` share one source publication cut. `resolve_bound_capability` captures source evidence, validates provider generation and ownership without holding source locks, then revalidates the source cut before returning `BoundChannelCapture`. This is a derived read model over `ChannelRegistry`, `ProviderHandle`, and `OwnershipTree`; it is not a second registry, descriptor catalog, runtime table, `CapabilityBackend`, or universal `ZahirFacade` mount.

当前有界 Generic Gateway 实现已在既有 `ChannelRegistry` Bound entry 之上提供 source-owned 异步 read/lease surface。`describe_bound_capabilities`、`list_bound_capabilities`、`project_bound_capabilities` 共享一个 source publication cut。`resolve_bound_capability` 捕获 source evidence，在不持有 source lock 的情况下校验 provider generation 与 ownership，再复验 source cut 后返回 `BoundChannelCapture`。这是对 `ChannelRegistry`、`ProviderHandle` 与 `OwnershipTree` 的 derived read model，不是第二 registry、descriptor catalog、runtime table、`CapabilityBackend` 或 universal `ZahirFacade` mount。

Task 1 keeps `source_revision` and descriptor revision independent and serializes all source publication paths with checked exhaustion before the no-await commit section. Task 3 rejects a capture that claims a future source revision. The lower-level `validate_bound_capture` rule preserves a current entry capture across unrelated later publications, while `resolve_bound_capability` deliberately requires its captured source cut to remain unchanged and fails closed if that cut changes. Retirement commit sections validate source/entry identity, retirement marker, active work, and publication revisions; provider generation and ownership binding are validated separately by capability resolution and execution admission. The read surface is proven no-start/no-auth/no-network for cold and disabled declarations: it does not start or authenticate providers/channels, refresh tokens, open listeners, spawn tasks/drivers, or mount webhooks. Provider call admission and ownership binding remain separate use-time fences.

Task 1 保持 `source_revision` 与 descriptor revision 独立，并让所有 source publication path 经过 checked exhaustion 与 no-await commit section。Task 3 拒绝声称 future source revision 的 capture。较低层的 `validate_bound_capture` 保留当前 entry capture 跨越无关后续 publication 的有效性；而 `resolve_bound_capability` 有意要求自身捕获的 source cut 保持不变，发生变化时 fail-closed。Retirement commit section 校验 source/entry identity、retirement marker、active work 与 publication revision；provider generation 与 ownership binding 则由 capability resolve 和 execution admission 分别校验。Cold 与 Disabled declaration 的 read surface 已证明 no-start/no-auth/no-network：不启动或认证 provider/channel、不刷新 token、不打开 listener、不 spawn task/driver、不 mount webhook。Provider call admission 与 ownership binding 仍是独立的 use-time fence。

This section records the October read/lease baseline. The Generic Webhook production mount is described below. / 本节记录十月的 read/lease 基线。Generic Webhook 的生产挂载见下节。

### Capability Group composition / 能力组编排

`Config` is the durable authority for group membership and native settings. Its default `capability_groups` map is empty. The first supported member IDs are `terminal` and `memory`, and each can belong to one group. `ConfigPatcher` and explicit reload serialize validation, persistence or adoption, and source admission changes with the config writer. `GroupRuntime` submits independent source operations and retains their receipts after the request ends. Its revision includes the service incarnation, so an edit based on a view from a prior process must re-read the group.

`Config` 持久保存成员归属与原生设置，`capability_groups` 默认为空。首批成员 ID 为 `terminal` 与 `memory`，每个成员可归属一个组。`ConfigPatcher` 和显式重载在配置写入边界内校验、持久化或采纳配置，并提交成员准入变更。`GroupRuntime` 独立提交各源操作，请求结束后仍持有回执。revision 包含服务实例标识，基于上次进程视图编辑前需重新读取组。

| Operation / 操作 | Behavior / 行为 |
|---|---|
| Discover / 发现 | Invoke `capability_group` with the `list` action. Disabled groups remain visible to operators. / 调用 `capability_group` 的 `list` 动作，操作员可见已停用的组。 |
| Enable / 启用 | Native flags still govern eligibility. Terminal waits for authorized Spawn. Memory starts the derived bundle when effectively enabled. / 原生开关继续约束准入。Terminal 等待授权 Spawn，Memory 在有效启用后启动派生运行时。 |
| Stop and retry / 停止与重试 | Stop closes admission before the new config is exposed. Use `get` for individual receipts and `retry` for a failed or unsettled effect. A successful sibling keeps its state. / 停止先关闭准入，再发布新配置。用 `get` 查看单项回执，失败或未完成可用 `retry`，成功成员保持现有状态。 |
| Move or detach / 迁移或移除 | Stop under the old assignment and wait for cleanup. `move` checks both group revisions. Detaching also requires the native flag to be off in the resulting config. / 先在旧归属下停止并等清理。`move` 核验双方 revision。移除要求结果配置中的原生开关为关闭。 |
| Observe / 观测 | Attach the operator event subscription to `capability.group.changed` before `list` or `get`. Re-read current state after notification or lag. / 先订阅操作员事件 `capability.group.changed`，再 `list` 或 `get`。收到通知或 lag 后重读状态。 |

Terminal’s companion can exit on stop. Memory retires the derived bundle in Core, with raw chat history, session search and Markdown archive on their existing paths. The group revision coordinates management edits and member generations fence native calls. [Design and source ownership](../superpowers/specs/2026-12-02-capability-group-design.md)

Terminal 的 companion 可在停止时退出。Memory 在 Core 中回收派生运行时，原始聊天记录、会话检索和 Markdown 归档沿用各自路径。组 revision 协调管理写入，成员代际约束原生调用。 [设计与事实源](../superpowers/specs/2026-12-02-capability-group-design.md)

### Team coordination / 团队协作

`ScopedTeamStore` holds team identity, roster, and access. The team broadcaster runs roster members in Team Chat, and `TeamDispatcher` schedules eligible team tasks. The coordination store under `src/tasks/coordination/` holds the DAG and committed task state for Teams, Workflow, and session wakeups. Teams uses registered Tools for model-facing operations and scoped Gateway methods for client operations. Both adapters use the same Core transition for pause and resume. / `ScopedTeamStore` 管理团队身份、成员和访问。团队广播器在群聊中激活成员，`TeamDispatcher` 调度符合条件的团队任务。`src/tasks/coordination/` 内的协调任务库持有 Teams、Workflow 和会话唤醒使用的 DAG 与已提交任务状态。模型经注册 Tool 调用操作，客户端经受作用域约束的 Gateway 方法访问。暂停与恢复共用同一 Core 状态转换。 [Collaboration and capability ownership](MULTI_AGENT_SYSTEM.md#collaboration-and-capability-ownership--协作与能力归属)

The coordination store allocates a durable attempt ID when claiming a scheduled task. The same ID binds the member execution, run row, settlement, and lock cleanup. Manual retry requeues the task, resets its budget, and retires the old claim in one transaction. Workflow reads complete settlement snapshots by run ID. / 协调任务库领取时分配持久尝试 ID，用它关联成员执行、运行行、结算和锁清理。手动重试在同一事务重排任务、重置预算和废止旧领取。Workflow 按运行 ID 读取完整结算快照。 [Write path](../../src/tasks/coordination/store/crud.rs) · [Run snapshots](../../src/tasks/coordination/store/workflow_settlement.rs) · [Feature Locator](FEATURE_LOCATOR.md#44-协调任务--coordinated-tasks)

### Provider Resources / 提供商资源

Operator discovery uses `capabilities.describe`. A source supplies its effective identity, keeps unchanged bindings and publishes replacements through [one ownership transaction](../../src/capability/provider_registry.rs). Admission checks the current binding. An admitted call may finish after replacement. Discovery grants no execution rights.

操作员通过 `capabilities.describe` 发现资源。来源根据生效输入判定身份，保留未变化的绑定，通过[同一次所有权事务](../../src/capability/ownership.rs)发布替换项。准入时检查当前绑定，已准入的调用可在替换后完成。发现不授予执行权。

| Namespace / 命名空间 | Meaning / 含义 |
| --- | --- |
| `aleph/search/types` · `aleph/search/providers` · `aleph/search/fallbacks` | Configurable types, named instances and automatic fallback. Changing only the default preserves instances. / 可配置类型、具名实例和自动兜底。只切换默认项时保留实例。 |
| `aleph/fetch/backends` | Saved connections for configuration and tests. Direct page retrieval keeps its existing network policy. / 保存的连接供管理和测试使用。直接抓取页面沿用原有网络策略。 |
| `aleph/llm/providers` | Live model registry entries by runtime name. / 按运行名注册的模型客户端。 |
| `aleph/generation/providers` | Primary provider names with supported modalities. / 生成提供商的主配置名与支持的模态。 |
| `aleph/embedding/providers` · `aleph/embedding/runtime` | Saved entries and admitted runtime instances by provider ID. A saved selection may still require restart. / 按提供商 ID 区分已保存配置和已准入运行实例，保存选择后可能仍需重启。 |

### Channel Resource and ownership / Channel Resource 与所有权

`ProjectionHost::mount_channels` registers the service, platform types and initial instances in one transaction. Subsequent generation changes replace only affected instances. The mount retains the `ChannelRegistry` already used by Gateway dispatch and Capability settings. The shared `OwnershipTree` and Provider registry resolve the service and retire its Core leases on host close. Instance lifecycle, authorization and generation admission stay inside `ChannelRegistry`. [Gateway contract](GATEWAY.md#channel-capability--频道-capability)

`ProjectionHost::mount_channels` 在一次事务内注册通道服务、平台类型与初始实例。后续代次变更只替换受影响的实例。挂载持有 Gateway 派发和 Capability 设置已使用的同一个 `ChannelRegistry`。共享的 `OwnershipTree` 和 Provider 注册表负责解析服务，宿主关闭时收回 Core 租约。实例生命周期、授权和代次准入由 `ChannelRegistry` 管理。

[来源确认](../../src/gateway/channel_registry/publication.rs)用挂载标识和单调序号对应一次或多次合并发布。写入在来源锁内记录目标，释放锁后等待。发布器只确认当前挂载上的完整批次。关闭和重挂使旧等待者失败。文件和 Vault 可能已先行持久化。

[Publication acknowledgements](../../src/gateway/channel_registry/publication.rs) pair a mount ID with a monotonic sequence. A writer records its target under the source lock and waits after releasing it. A complete batch can acknowledge several writes on the current mount. Closing or remounting fails old waiters. Files and the Vault may already have committed.

### Search provider Resources / 搜索供应商 Resource

`SearchHandle` publishes configured provider Resources under `aleph/search/providers` with the runtime registry used by the agent `search` tool. A typed Core caller resolves a provider lease and invokes `SearchHandle::search_provider`. Replacing a binding closes new admission through its old route and allows work already admitted to finish. Search Settings retains its draft-probe and saved-credential paths. [Search locator](FEATURE_LOCATOR.md#search-provider-capability--搜索供应商-capability)

`SearchHandle` 在 `aleph/search/providers` 下发布已配置供应商的 Resource，同时发布 Agent `search` 工具共用的运行注册表。Core 的类型化调用者解析供应商租约，再调用 `SearchHandle::search_provider`。换代后旧路由拒绝新的准入，已准入调用可以结束。搜索设置沿用草稿探测和已保存凭据的处理路径。

### Generic Webhook production Capability / Generic Webhook 生产 Capability

The Core owns the public HTTP listener, route and sender authorization. A trusted `aleph-webhook-provider` process per running instance owns payload decoding and signed callback HTTP behind private, bounded, versioned stdio. Replacement preflights the new executable, fences the incumbent, confirms retirement and admits the candidate under a fresh generation. A failed activation can restore the retained trusted revision under a fresh generation and the same effective authorized config. [Gateway](GATEWAY.md#channel-webhook-ingestion--通道-webhook-入站)

Core 持有公网 HTTP listener、路由和发送者授权。每个运行实例通过私有、有界、带版本的 stdio 与受信的 `aleph-webhook-provider` 进程通信，由子进程解析载荷并发送签名回调。替换时先预检新制品，关闭旧 generation 的准入并确认回收，再按新 generation 启用候选版本。若候选版本启动失败，可在同一份已授权生效配置下，以新 generation 恢复保留的受信版本。

### Feishu Channel Capability / 飞书 Channel Capability

飞书是由 Gateway `ChannelRegistry` 管理的实例。`channels.status` 提供实例状态，启用后通过校验过的制品启动独立 Provider。Core 持有配置、授权、路由、代次与准入事实。Provider 持有 WebSocket、Webhook 监听、平台 API 和 CardKit 状态，双方经私有管道使用共享 IPC 契约。 [运行和管理入口](GATEWAY.md#feishu-provider--飞书-provider)

Gateway `ChannelRegistry` owns Feishu as an instance. `channels.status` reports its availability; activation launches the verified companion. Core owns configuration, authorization, routing, generations and admission. The companion owns the WebSocket, Webhook listener, platform API and CardKit state. Private pipes carry the shared IPC contract. [Runtime and operator paths](GATEWAY.md#feishu-provider--飞书-provider)

### B8.2 historical Feishu lifecycle re-gate / B8.2 历史 Feishu 生命周期复闸（2026-10-25）

The October 25 checkpoint closed the in-process Feishu provider lifecycle slice around Gateway authority. At that checkpoint `ChannelRegistry` owned channel instances, desired intent, lifecycle serialization, replacement preflight, and webhook mounts.

`FeishuChannel` owns an in-process `ProviderHandle` for state/generation admission, while `api_handle` is a derived, instance/generation-fenced cache (`src/gateway/interfaces/feishu/mod.rs`; `src/gateway/interfaces/feishu/api_handle.rs`). Start commits Ready and derived publication together. Stop revokes first, cleans up refresh/WS/webhook tasks, drains admitted API work, and retains serve/join residuals. `FeishuApi::drain` proves admitted-call and inbound enqueue quiescence; Axum accepted-handler ownership is not independently held, so `HandlersUnjoined` remains a real residual (`src/gateway/interfaces/feishu/feishu_inbound/webhook_server.rs`).

Source-backed path: boot builder → `ChannelRegistry::register_for_boot` → `start_all` → `start_channel_inner` → `FeishuChannel::start` → runtime → `api_handle::publish` → `ProviderHandle::with_ready_commit`; outbound calls pass `admit_call` → `ProviderHandle::acquire_call` → `FeishuApi::admit`; inbound webhook/WS forwarding uses the same admission boundary. Stop/replacement follows registry serialization → revoke/withdraw → cleanup → API drain → mount removal after successful stop.

At that checkpoint B8.2-A descriptor/kind, B8.2-B lease/generation/replacement, B8.2-C callable/effect, and B8.2-D observer/recovery remained open for Feishu → Zahir. See `docs/research/aleph_modularization_phase2b_b8_2_closeout.md` for the historical failure matrix, authority mapping, and focused evidence.

### B7 Historical Feishu provider vertical slice / B7 历史 Feishu provider 垂直切片

> B7 and B8.2 are historical checkpoints. The [Gateway reference](GATEWAY.md#feishu-provider--飞书-provider) documents the current Feishu runtime. / B7 与 B8.2 是历史检查点。飞书当前运行路径见 [Gateway 参考](GATEWAY.md#feishu-provider--飞书-provider)。

B7 (2026-10-24, uncommitted) reuses the frozen provider lifecycle contract for exactly one Gateway provider: the Feishu channel (`src/gateway/interfaces/feishu/**`, plus `src/gateway/inbound_router/executor.rs`). It is a provider slice, not a unified Gateway.

`src/gateway/channel_registry.rs::ChannelRegistry` stays the only Gateway lifecycle authority. The channel owns an internal `ProviderHandle` (provider id `gateway.feishu:<channel id>`, `ProviderTransport::InProcess`) that acts as an admission fence over `ProviderState` and generation — not a second registry, not a second enabled decision, not a replacement for the registry. `src/gateway/interfaces/feishu/api_handle.rs` is a derived cache: a `Weak` client plus config plus the provider instance and generation it was published under; it is not an authority.

Lifecycle: `Cold → Starting → Ready → Stopping → Stopped/Failed`, with a generation increment on every new `Starting`. `Ready` and the cache publication commit together under `with_ready_commit`; a failed start revokes, cleans up, leaves the provider `Failed` and returns the error; stop revokes, signals webhook shutdown, awaits the `axum::serve(...).with_graceful_shutdown(...)` future, then aborts and awaits the token-refresh / ws tasks, drains in-flight outbound HTTP, and reports `Stopped`. Serve/join failures remain a structured shutdown residual. Every outbound channel action and every outbound HTTP call is admitted against the current generation (the API read guard spans the whole call, including the token await, so the drain really waits); inbound webhook and WS forwarding are admitted too (an unadmitted webhook request gets `503`). The read side never starts or authenticates anything: `api_handle::get` only validates the provider instance and generation, and `try_create_feishu_emitter` no longer rebuilds a config plus a second `TokenManager` per inbound message. An outgoing generation cannot withdraw its replacement, and the ws channel identity is still `config.app_id`.

The in-process D-B validation covered authority and runtime-effect revocation for the Feishu provider. B7 deferred Zahir integration, native hot-unload, EffectClaim producers, automatic Safe Replay, a universal durable scheduler, durable external-effect exactly-once, MCP lazy activation, and the remaining Gateway channels, terminal, and memory providers. Known residuals: stop now signals the webhook server and awaits Axum's graceful-shutdown serve future, so Axum waits for the response tails visible to that future; FeishuChannel still does not directly own each accepted handler task, so this is not an independent per-handler ownership/join proof. A serve or join error is retained as `WebhookShutdownResidual` and blocks an unproven restart/disposal. `FeishuApi::admit_inbound()` forms the enqueue quiescence point via the existing calls read guard: after a revoke, newly arriving inbound is fail-closed, while already-admitted sends can still be waited on by `drain()`. Also, `qa/channels` needs a bare-environment Python `websockets` package that is not installed by default. Validation in the B7 implementation round: cargo fmt/test/check/clippy/build passed (only pre-existing clippy warnings) and `qa/channels/run.sh all` returned rc=0 (phase 1 reachability 18/18, phase 2 Lark failure paths 6/6, phase 3 approval 9/9). Full historical decisions and validation are in `docs/reference/FEATURE_LOCATOR.md` §3.5g-historical; current B8.2 status is in `docs/research/aleph_modularization_phase2b_b8_2_closeout.md`.

B7（2026-10-24，未提交）把已冻结的 provider lifecycle contract 复用到**一条** Gateway provider：Feishu channel（`src/gateway/interfaces/feishu/**`，外加 `src/gateway/inbound_router/executor.rs`）。它是 provider slice，**不是** Gateway 已统一。

`src/gateway/channel_registry.rs::ChannelRegistry` 仍是唯一的 Gateway lifecycle authority。channel 内部持有一个 `ProviderHandle`（provider id `gateway.feishu:<channel id>`，`ProviderTransport::InProcess`），在 `ProviderState` 与 generation 上做 admission fence——它不是第二个 registry、不是第二份 enabled 判定、也不能替代 registry。`src/gateway/interfaces/feishu/api_handle.rs` 是 derived cache：`Weak` client + config + 发布时的 provider 实例与 generation；它不是权威。

生命周期：`Cold → Starting → Ready → Stopping → Stopped/Failed`，每次新的 `Starting` 递增 generation。`Ready` 与 cache publication 在 `with_ready_commit` 里同一次提交落定；start 失败 ⇒ revoke → cleanup → provider `Failed` 并返回错误；stop ⇒ revoke → abort + await webhook / token-refresh / ws 任务 → 排空在途 outbound HTTP → `Stopped`。channel 的每个 outbound 动作与 `FeishuApi` 的每个出站 HTTP 调用都按当前 generation 准入（API 的 read guard 覆盖整段调用，含 token await，所以 drain 真的等得住）；入站 webhook 与 WS 转发同样准入（未准入的 webhook 请求返回 `503`）。读侧不启动也不认证：`api_handle::get` 只校验 provider 实例与 generation，`try_create_feishu_emitter` 不再为每条入站消息重建 config + 第二个 `TokenManager`。旧 generation 撤不掉继任者；ws channel identity 仍是 `config.app_id`。

进程内 D-B 验证覆盖飞书 Provider 的权威和运行时效果撤销。B7 当时推迟了接入 Zahir、原生热卸载、EffectClaim producer、自动 Safe Replay、通用持久调度、外部效果 exactly-once、MCP 按需启动及其他 Gateway Channel、Terminal 和 Memory Provider。已知残余：stop 只 abort + await 顶层 webhook accept task；没有显式跟踪/等待每个已接受的 webhook handler，因此**不能**宣称完整的 graceful handler drain。`FeishuApi::admit_inbound()` 以现有 calls read guard 形成入队静止点：revoke 之后新入站的 inbound 是 fail-closed 的，而已准入的 send 仍可被 `drain()` 等待。另外，`qa/channels` 依赖默认未安装的裸环境 Python `websockets` 包。B7 实施轮验证：cargo fmt/test/check/clippy/build 通过（clippy 仅既有 warnings），`qa/channels/run.sh all` rc=0（phase 1 reachability 18/18、phase 2 Lark failure paths 6/6、phase 3 approval 9/9）。完整历史 decisions、残余与验证见 `docs/reference/FEATURE_LOCATOR.md` §3.5g-historical；当前 B8.2 状态见 `docs/research/aleph_modularization_phase2b_b8_2_closeout.md`。

### Provider lifecycle / Provider 生命周期

`src/capability/provider.rs` supplies the shared lifecycle contract for an in-process provider and a future Bridge provider. `ProviderLifecycle` is a side-effect-free state machine: `Discovered`, `Cold`, `Disabled`, `Starting`, `Ready`, `Stopping`, `Stopped`, and `Failed`. Every new `Starting` transition increments the provider generation. `ProviderHandle` only publishes committed state and live notifications; it does not start threads, open IPC, load native libraries, or replace `ExtensionManager`.

`ToolHandlerRegistry` owns the shared provider handle for its callable surface. While the provider is not `Ready`, callable snapshots and resolution are empty while the registered state is retained. `BackendLease` records both the ownership generation and provider generation, so a stop or restart makes an old lease fail closed as `StaleProvider`. `ExtensionManager` and `plugin_state.rs` remain the discovery, effect, and durable enabled-state authorities. In the current bounded production slice, `ExtensionManager` / `RuntimeOwner` drive the provider transitions for ExtensionManager-managed tool-only WASM; `ProjectionHost` / `ZahirFacade` remain derived read/projection/notification surfaces and do not own that lifecycle. A future Bridge supervisor may drive the same contract around a sidecar; native Rust dynamic-library unloading is deliberately outside this foundation. This does not imply a general Gateway or all-capability-kind wiring; see the current Stage H and B8.2 sections above.

`src/capability/provider.rs` 为进程内 Provider 与未来 Bridge Provider 提供共享生命周期契约。`ProviderLifecycle` 是无副作用状态机，覆盖 `Discovered`、`Cold`、`Disabled`、`Starting`、`Ready`、`Stopping`、`Stopped`、`Failed`；每次新的 `Starting` 都递增 Provider generation。`ProviderHandle` 只发布已提交状态和 live notification，不启动线程、不建立 IPC、不加载原生动态库，也不替代 `ExtensionManager`。

`ToolHandlerRegistry` 为自己的 callable surface 持有共享 Provider handle。Provider 未处于 `Ready` 时，callable snapshot 和 resolve 为空，但已注册状态保留；`BackendLease` 同时记录 ownership generation 与 provider generation，因此停止或重启会让旧 lease 以 `StaleProvider` fail-closed。发现、效果执行和持久化 enabled 状态仍由 `ExtensionManager` 与 `plugin_state.rs` 负责。在当前有界生产切片中，`ExtensionManager` / `RuntimeOwner` 驱动 ExtensionManager-managed tool-only WASM 的 provider transition；`ProjectionHost` / `ZahirFacade` 仍是派生的 read/projection/notification surface，不拥有该 lifecycle。未来 Bridge supervisor 可以围绕同一契约驱动 sidecar；原生 Rust 动态库卸载不属于本基础切片。这不表示 Gateway 或所有 capability kind 已统一接线；当前 Stage H 与 B8.2 状态见上文。

Terminal now has a separate bounded source-owned lifecycle in `src/gateway/pty/manager.rs`: the existing `PtyManager` owns sessions, retained owners, bus and one joinable flush driver; one embedded pure `ProviderHandle` fences state/generation/admission. The existing shared `Config::policies.terminal.enabled` controls boot and live apply. Disabled boot does not initialize the manager. Stop revokes admission before checked session cleanup and driver join; failure and cancellation retain source evidence. The central async live-apply executor receives the existing Gateway bus explicitly, allowing cold enable without restart. Disable reports live only after source cleanup and retained driver join; Stopping→enable finishes that stop before starting a new checked generation. Its local five-second async wait budget downgrades timeout/failure to non-live and retains source evidence; missing enable context is also non-live. Identical patches remain no-ops; explicit `config.reload` recovers incomplete application. The latest shared Config is read-locked through application, with no write guard across join. Operations and screen/exit publication and forwarding reject stale generations while preserving `created_by` ownership. This lifecycle does not mount a universal Terminal backend. Production binds the same [Terminal Capability source](TERMINAL_RUNTIME.md) for the fixed PTY RPCs and the Terminal tool without giving `ZahirFacade` control of the runtime. A successful kill and driver join do not prove native unload, child/reader-thread/RSS reclamation, or process isolation. See [Terminal lifecycle run](../superpowers/runs/2026-10-31-terminal-lifecycle-run.md) and [explicit live-config run](../superpowers/runs/2026-10-31-terminal-live-config-run.md).

Terminal 当前在 `src/gateway/pty/manager.rs` 具有独立的受限 source-owned lifecycle：现有 `PtyManager` 拥有 session、retained owner、bus 与一个可 join 的 flush driver，一个内嵌纯 `ProviderHandle` 负责 state/generation/admission fence。既有 shared `Config::policies.terminal.enabled` 决定 boot 与 live apply；disabled boot 不初始化 manager。Stop 在 checked session cleanup 与 driver join 前撤销 admission，失败与取消保留 source evidence。共享异步 live-apply 显式接收既有 Gateway bus，cold enable 无需重启。Disable 仅在 source cleanup 与 retained driver join 完成后报告 live；Stopping→enable 先完成原 stop，再启动 checked 新 generation。五秒局部异步等待预算对 timeout/失败降级 non-live 并保留 source evidence，enable 缺少显式 context 也不报 live。相同 patch 保持 no-op，未完成应用由 explicit `config.reload` 恢复。最新 shared Config 的 read guard 保持至应用完成，write guard 不跨 join。操作及 screen/exit publication/forwarding 拒绝旧 generation，`created_by` ownership 保持不变。该生命周期不挂载通用 Terminal backend。生产为固定 PTY RPC 和 Terminal 工具接入同一 [Terminal Capability source](TERMINAL_RUNTIME.md)，运行权威仍不归 `ZahirFacade`。kill 成功与 driver join 不证明 native unload、child/reader-thread/RSS reclamation 或 process isolation。详见上述 run record。

Recovery deliberately does not infer replay safety from a tool name, source, or idempotence flag. `ReplayPolicyLookup` reads the current descriptor. Phase 2A now persists an optional call-time `ToolCallIdentity` on `ToolCallRequested` and carries it through `DanglingCall`; old rows decode to `None`, and unknown nested policy values fail closed. Recovery classifies a call as replay-eligible only when stored and current identities are both `Safe` with equal schema version and a matching nonempty `replay_contract_fingerprint`; `revision` is only a process-local equality/TOCTOU guard, not a cross-restart eligibility criterion. Phase 2A still does not execute eligible tools: it emits the existing unknown-outcome verification event. Safe execution remains a separate Phase 2B decision requiring an executor and external-effect/idempotency contract.

Phase 2B has shipped an inert-restricted replay *preparation* slice (commits `3490103d4` and `7d3bf4a5a` on `feature/capability-phase2-durable`; spec `docs/superpowers/specs/2026-10-04-capability-phase2b-safe-replay-design.md`, plan `docs/superpowers/plans/2026-10-04-capability-phase2b-safe-replay.md`). The shipped surface is: a `replay_contract_fingerprint` carried cross-restart on `ToolCallIdentity`; a private, non-`Copy` `ReplayPermit` produced by a `ReplayPreparer` whose registry-derived handler/descriptor/closed-state are captured from one immutable `ToolHandlerRegistry::snapshot_state()`; the original `call_id`, `tool_name`, `turn_id`, `effective_input`, and stored `ToolCallIdentity` are not registry-derived inputs; a durable expected-head/serialized claim and unanswered-call outcome precondition (`SessionEventStore::claim_replay_call` / `commit_replay_outcome`); and a `ResumeCoordinator::replay_dangling_calls` ordering — prepare/refuse → fresh head/generation fences → claim → invoke → commit → fresh reduction → VerifyOnly. The seam in `src/session/replay.rs` imports no `ToolHandlerRegistry`, `ScopedToolService`, MCP client, or platform API; no second registry, scheduler, ledger, or wire-protocol event is added; the the no-effect invocation seam path that leaked active cursor rows after a successful claim is removed (`7d3bf4a5a`).

In the Phase 2B preparation slice, serial and parallel paths in `src/harness/agent/act.rs` emitted `ToolCallRequested` before guardrail and sanitization. The post-guardrail input was absent from durable history. `ResumeCoordinator::replay_dangling_calls` supplied `effective_input: None`, so preparation refused the attempt and recovery continued through VerifyOnly. VerifyOnly used the existing outcome-verification repair. Delegated `repair_and_close_abandoned` (team, cron, and heartbeat) also used VerifyOnly. The current production contract and execution journal are described below.

The two real `ToolCallRequested` producers in `src/harness/agent/act.rs` receive only a read-only lookup through `HarnessDeps`. The startup path passes the existing MCP `ToolHandlerRegistry` explicitly; fixtures and builtin paths without a registry remain `None` and therefore fail closed. This is wiring, not recovery policy: the harness does not decide replay or execute recovery.

### Durable tool execution and recovery / 工具执行持久化与恢复

The SQLite session event stream records the request and its `ToolExecutionTracked` marker in one transaction. The execution owner commits `ToolExecutionAdmitted` at Barrier durability after resolving the actual Capability and effective input. It checks cancellation and current authority again before invoking the handler, then commits `ToolExecutionSettled` before allowing output to leave that boundary. Private input records `Withheld`. Output hooks and policy can change delivery after settlement. `ToolResult` and `ToolError` commit separately at Barrier durability. Parallel calls settle independently and model history pairs deliveries in the originating assistant message's tool-call order. [Tool system](TOOL_SYSTEM.md#durable-execution-boundary--持久执行边界)

SQLite 会话事件流在同一事务提交请求和 `ToolExecutionTracked`。执行方确定实际 Capability 和有效输入后，按 Barrier 耐久度提交 `ToolExecutionAdmitted`，再次检查取消和当前授权，再调用 handler，最后在释放结果前提交 `ToolExecutionSettled`。私密参数记录为 `Withheld`。输出 hook 和授权策略可在结算后改变交付。`ToolResult` 和 `ToolError` 另行按 Barrier 提交。并行调用独立结算，模型历史按原 assistant 消息中的工具调用顺序配对交付。 [工具系统](TOOL_SYSTEM.md#durable-execution-boundary--持久执行边界)

The restart coordinator reads the active events, event head, and retirement generation in one SQLite transaction. An exact unsettled root admission for `memory_runtime_status` can reserve one replay attempt per original request sequence. Gateway reconstructs current scope and permission from the ordinary resume path, and the captured Tool entry and Zahir lease fence both entry and delivery. One transaction appends the answer and closes the claim. Repair defers a live claim, and interruption after reservation spends the attempt. Other history uses the existing execution classification and repair path. The EffectClaim reducer and event contract remain separate from this recovery flow.

重启协调器在一次 SQLite 事务中读取活跃事件、日志头与退休代次。`memory_runtime_status` 的精确、未结算根准入可按原请求序号预留一次重放。Gateway 通过现有恢复路径重建当前权限域和授权，捕获的 Tool 条目和 Zahir lease 约束 handler 入口与交付。同一事务提交响应并关闭 claim。修复遇到活跃 claim 会延后，预留后中断会消耗该次尝试。其余记录沿用现有执行分类与修复路径。EffectClaim reducer 与事件契约独立于该恢复流程。

Project bindings persist the canonical workspace path and its verification together. Both `RunStarted` writers, the durable busy queue, and V2 Tool attestations carry workspace evidence. An authorized rebind can verify a directory with a literal `U+FFFD`. An ambiguous legacy or unsupported run record leads to interrupted settlement and abandonment with a visible reason before any replay reservation or model continuation. V1 attestations remain readable, with ambiguous old paths excluded from replay. Standing goals and scheduled Loops retain workspace evidence in their existing state and pass it to each authorized continuation. [Workspace design](../superpowers/specs/2026-12-08-zahir-staged-refactor-design.md)

项目绑定一并保存规范化工作区路径与其验证状态。两处 `RunStarted` 写入者、持久队列和 V2 Tool 凭据携带工作区证据。经授权重新绑定可验证包含字面 `U+FFFD` 的目录。遇到有歧义的旧回合记录或未知证据格式，恢复在预留重放或续跑模型之前结算中断并结束回合，向用户显示原因。系统继续读取 V1 凭据，并拒绝重放其中路径有歧义的请求。Standing goal 和定时 Loop 在既有状态记录中保留工作区证据，并传给每次授权后的续跑。 [工作区设计](../superpowers/specs/2026-12-08-zahir-staged-refactor-design.md)

The pilot's crash and race acceptance criteria, its reference mapping, and measured query behavior are recorded in the design and evidence report. / 试点的崩溃与竞态验收标准、参考架构映射和查询实测见设计与证据记录。 [Production replay design / 生产重放设计](../superpowers/specs/2026-12-04-zahir-production-replay-design.md) · [Evidence / 证据](../superpowers/runs/2026-12-04-zahir-production-replay.md)

### ACP session lifecycle ownership / ACP 会话生命周期所有权

ACP is a **client** slice: Aleph starts the peer harness child process and keeps a local association between a local key and the remote ACP session ID. The owner of that association is the native `AcpAdapterManager` in `src/acp/manager/`; the Gateway, the model tools and Teams are only callers. There is no daemon, no shared queue and no cross-process lease: the scope is one process lifetime.

`src/acp/manager/mod.rs` keeps one slot per `SessionKey` (harness + cwd + optional session name). Starting and retiring the same key serialize inside the manager; different keys progress concurrently. A live owner is published only against a still-valid harness registration, so a harness that was updated or unregistered in the meantime cannot publish a stale child.

`src/acp/session.rs::CancelHandle` is independent of the prompt lock: cancellation is delivered to the running turn instead of queueing behind it, and the dispatch result distinguishes a sent notification (`CancelDispatch::Sent`) from having no session to cancel (`CancelDispatch::NoSession`).

A persisted remote ID is restored through `session/load` only. A blank context is created solely by an explicit replacement. A failed load keeps the remote ID and the reason, and exposes the reason as the optional `load_error` field of `SessionSnapshot`; a later reuse retries the same `session/load` path.

Explicit close, explicit replacement, and a successful harness update / disable / unregistration clear that harness's associations — including records that only exist on disk without a running process — while a rejected configuration change keeps them. A server stop does the opposite: recoverable IDs are retained and the persistence writer is drained through the shared startup resources (`src/bin/aleph-server/commands/start/builder/startup_resources.rs`, `AcpPersistence::close_and_await` in `src/acp/manager/persistence.rs`) before exit.

`acp.sessions.changed` is a **refetch signal** emitted from committed in-memory state changes, not a data channel; clients re-read `acp.sessions.list`, and the persisted `acp_sessions.json` file remains the source for load after a restart.

ACP 在 Aleph 中是**客户端**切片：Aleph 启动对端 harness 子进程，并保存「本地键 ↔ 远端 ACP session ID」的关联。该关联的权威是 `src/acp/manager/` 下的原生 `AcpAdapterManager`，Gateway、模型工具与 Teams 只是调用方；没有 daemon、没有共享队列、没有跨进程租约，范围限于单进程生命周期。`src/acp/manager/mod.rs` 按 `SessionKey`（harness + cwd + 可选 session name）保存一个 slot：同键的启动与回收串行，异键并行；live owner 只在 harness 注册仍然有效时发布，所以已更新或已注销的 harness 无法发布过期子进程。`src/acp/session.rs::CancelHandle` 不依赖 prompt 锁，取消直接送达正在运行的 turn 而非排在锁后，结果区分 `CancelDispatch::Sent`（已发出）与 `CancelDispatch::NoSession`（无会话可取消）。已落盘的远端 ID 只经 `session/load` 恢复，只有显式替换才创建空白上下文；加载失败保留远端 ID 与原因，并通过 `SessionSnapshot` 的可选 `load_error` 字段暴露，后续复用重试同一 `session/load` 路径。显式关闭、显式替换以及成功的 harness 更新/禁用/注销会清除该 harness 的关联（含仅落盘、无进程的记录），被拒绝的配置变更则保留。服务停止相反：保留可恢复 ID，并经共享启动资源（`src/bin/aleph-server/commands/start/builder/startup_resources.rs`、`src/acp/manager/persistence.rs` 的 `AcpPersistence::close_and_await`）排空写入者后退出。`acp.sessions.changed` 只是由已提交的内存状态变更发出的**重读信号**，不是数据通道；客户端据此重新 `acp.sessions.list`，落盘的 `acp_sessions.json` 仍是重启后加载的来源。详见 [FEATURE_LOCATOR §3.19](FEATURE_LOCATOR.md)。

---


```
                    ┌─────────────┐
                    │   gateway   │ ← Entry point (chat ingress, protocol adapters)
                    └──────┬──────┘
                           │ FlowRequest
          ┌────────────────┼────────────────┐
          │                │                │
          ▼                ▼                ▼
    ┌───────────┐    ┌───────────┐    ┌───────────┐
    │interfaces │    │  routing  │    │orchestrator│
    └───────────┘    └───────────┘    └─────┬─────┘
                                            │ HarnessRunner::run
                           ┌────────────────┼────────────────┐
                           │                │                │
                            ▼                ▼                ▼
                      ┌───────────┐    ┌───────────┐    ┌───────────┐
                      │  harness  │    │  memory   │    │   exec    │
                      └─────┬─────┘    └───────────┘    └───────────┘
                            │
           ┌────────────────┼────────────────┐
           │                │                │
           ▼                ▼                ▼
     ┌───────────┐    ┌───────────┐    ┌───────────┐
     │  thinker  │    │tool_service│   │  engine   │
     └─────┬─────┘    └───────────┘    └─────┬─────┘
           │                                  │
           ▼                                  ▼
     ┌───────────┐                      ┌───────────┐
     │ providers │                      │   tools   │
     └───────────┘                      └─────┬─────┘
                                              │
                            ┌─────────────────┼─────────────────┐
                            │                 │                 │
                            ▼                 ▼                 ▼
                      ┌───────────┐     ┌───────────┐     ┌───────────┐
                      │  builtin  │     │    mcp    │     │ extension │
                      │   tools   │     │  client   │     │ (plugins) │
                      └───────────┘     └───────────┘     └───────────┘
```

---

## Data Flow

### Request Processing

```
Client Request (JSON-RPC)
    │
    ▼
┌─────────────────────────────────────────────────────┐
│ Gateway: InboundRouter                              │
│   • Parse JSON-RPC message                          │
│   • Route to appropriate handler                    │
│   • Authentication check (if enabled)              │
│   • Construct FlowRequest { agent_id, input, ... }  │
└─────────────────────────────────────────────────────┘
    │
    ▼
┌─────────────────────────────────────────────────────┐
│ Orchestrator                                        │
│   • Resolve AgentDef + FlowSpec                     │
│   • Build HarnessDeps (SessionService, ToolService, │
│     Sandbox, AiProvider)                            │
│   • Dispatch to HarnessRunner::run                  │
└─────────────────────────────────────────────────────┘
    │
    ▼
┌─────────────────────────────────────────────────────┐
│ AgentHarness: Think → Act loop                      │
│   1. Context: Apply budget, preflight prep          │
│   2. Think: Call Thinker (LLM) for decision         │
│   3. Act: Execute tools via ToolService             │
│   4. Stop-hook: Evaluate completion / guards        │
│   5. Compact: If overflow, compact history          │
└─────────────────────────────────────────────────────┘
    │
    ▼
┌─────────────────────────────────────────────────────┐
│ FlowOutcome → Gateway renders response              │
│   • Stream events via TraceSink / EventBus          │
│   • Final response as JSON-RPC result               │
└─────────────────────────────────────────────────────┘
```

### Tool Execution Flow

```
Thinker Decision (tool_use)
    │ validate non-empty, response-unique call_id
    │ persist AssistantMessage before side effects
    ▼
┌─────────────────────────────────────────────────────┐
│ Dispatcher                                          │
│   • Analyze tool request                            │
│   • Check permissions (ToolFilter)                  │
│   • Risk evaluation                                 │
│   • Confirmation flow (if needed)                   │
└─────────────────────────────────────────────────────┘
    │
    ▼
┌─────────────────────────────────────────────────────┐
│ Executor                                            │
│   • Lookup tool (Builtin / MCP / Extension)         │
│   • Deserialize arguments                           │
│   • Execute with timeout                            │
│   • Capture output                                  │
└─────────────────────────────────────────────────────┘
    │
    ├─── Builtin Tool (AlephTool trait)
    │       • Direct Rust execution
    │
    ├─── MCP Tool (Model Context Protocol)
    │       • JSON-RPC to external process
    │
    └─── Extension Tool (WASM / Node.js)
            • Plugin runtime execution
```

`call_id` is the correlation key across the provider response, session log,
approval identity, in-flight cancellation, tool result, trace, and UI projection.
The harness rejects empty or duplicate IDs before persisting the assistant event;
it never repairs IDs heuristically. The process-wide in-flight registry is installed
before its Gateway RPC handlers, independently of the optional result store. MCP
restart failures emit `ServerCrashed`, allowing the existing bridge to remove stale
handlers before a later turn snapshots the tool surface.

`ScopedToolService` 检查工具调用权限，`WorkspaceSandbox` 管理工作区、策略与审批。受信根优先，缺省时使用会话键的摘要建立目录。原生 Provider 在第一次获准执行时启动，负责平台隔离和回收。显式授权社区来源的目录只接受其支持的前台请求，拒绝时保留原选择。Core 负责[社区命令计时](SANDBOX.md#社区命令计时)，只有受信审批通道等待人工答复的区间可暂停计时。参见[执行顺序](SANDBOX.md#execution-pipeline--执行顺序)。

---

## Core Modules Summary

| Module | Path | Purpose |
|--------|------|---------|
| **gateway** | `src/gateway/` | WebSocket server, JSON-RPC routing, interfaces |
| **orchestrator** | `src/orchestrator/` | Resolve FlowSpec, build HarnessDeps, dispatch |
| **harness** | `src/harness/` | Think→Act loop, stop-hooks, context budget, compaction |
| **agents** | `src/agents/` | Agent runtime, subagent spawning, team coordination |
| **thinker** | `src/thinker/` | LLM interaction, prompt building, streaming |
| **tool_metadata** | `src/tool_metadata/` | Tool metadata and slash-command registry |
| **providers** | `src/providers/` | AI provider implementations |
| **tools** | `src/tools/` | AlephTool trait, tool server |
| **builtin_tools** | `src/builtin_tools/` | Built-in tool implementations |
| **memory** | `src/memory/` | Facts DB, hybrid retrieval (SQLite + sqlite-vec + markdown notes + wikilink graph) |
| **extension** | `src/extension/` | Plugin system (WASM, Node.js) |
| **exec** | `src/exec/` | Shell 执行与审批，平台隔离由 `crates/aleph-sandbox-provider/` 实现 |
| **sandbox** | `src/sandbox/` | `Sandbox`、`WorkspaceSandbox`、原生 owner 和社区登记、选择与进程管理，见 [SANDBOX.md](./SANDBOX.md) |
| **mcp** | `src/mcp/` | MCP client implementation |
| **routing** | `src/routing/` | Session key resolution |
| **config** | `src/config/` | Configuration management |
| **runtimes** | `src/runtimes/` | Capability ledger — probe, bootstrap, persist external tool status |
| **session** | `src/session/` | Append-only session event log + in-process actor (see below) |
| **a2a** | `src/a2a/` | A2A protocol adapter |
| **acp** | `src/acp/` | ACP protocol implementation |
| **approval** | `src/approval/` | Approval system |
| **browser** | `src/browser/` | Browser automation |
| **capability** | `src/capability/` | Capability system |
| **cluster** | `src/cluster/` | Single-center node federation — reverse RPC, node registry, `node_invoke`/`node_file`, approval routing ([CLUSTER.md](./CLUSTER.md)) |
| **context compaction** | `src/context/compact/` | Context compression |
| **discovery** | `src/discovery/` | Service discovery |
| **event** | `src/event/` | Event system |
| **generation** | `src/generation/` | Media generation |
| **group_chat** | `src/group_chat/` | Group chat management |
| **hub** | `src/hub/` | Aleph Hub — extension catalog + install pipeline ([ALEPH_HUB.md](./ALEPH_HUB.md)) |
| **logging** | `src/logging/` | Logging infrastructure |
| **loop_graph** | `src/loop_graph/` | Loop-governance topology (who watches/audits/anchors whom) — scaffolding only, adjudication stays in LLM turns ([GRAPH_LAYER.md](./GRAPH_LAYER.md)) |
| **markdown** | `src/markdown/` | Markdown processing |
| **media** | `src/media/` | Media processing |
| **metrics** | `src/metrics/` | Metrics collection |
| **pii** | `src/pii/` | PII detection and handling |
| **prompt builder** | `src/thinker/prompt_builder/` | Prompt assembly |
| **resilience** | `src/resilience/` | State management (SQLite) |
| **search** | `src/search/` | Search providers |
| **secrets** | `src/secrets/` | Secret management |
| **security** | `src/security/` | Security utilities |
| **skill** | `src/skill/` | Skill system |
| **tasks** | `src/tasks/` | Task management |
| **teams** | `src/teams/` | Team coordination |
| **tool_output** | `src/tool_output/` | Tool output handling |
| **utils** | `src/utils/` | Utilities |
| **vision** | `src/vision/` | Vision processing |
| **wizard** | `src/wizard/` | Wizard flows |

---

## Agent execution

### Session Service

Agent execution's authoritative session state lives in
[`SessionService`](./SESSION_SERVICE.md) (`src/session/`). The
`InProcessActorSessionService` spawns one tokio task per session and
persists each event synchronously to the `session_events` table.
`AgentHarness` reads and writes history exclusively through
`SessionService`. Gateway `session.*` RPC methods continue to use the
legacy `SessionManager`. **There is no dual-write shim.** Mirroring was removed
when `session_events` became the SSOT.
`MessageProjector` (`src/gateway/session_projector.rs`) materialises
`messages` from `session_events` asynchronously, and since 2026-09-13 it is
the table's **only production writer**, pinned to the tree by
`session_projector::tests::the_projector_is_the_only_production_writer_of_the_messages_table`.
The two direct writers that used to bypass the log —
`AgentInstance::add_message` and the boot orphan notice — are gone (T17, T16);
rows they left carry a NULL `source_seq`, which `map_message_row`
(`src/gateway/session_manager/ops/crud.rs`) reads back as "not event-sourced,
leave it alone". See SESSION_SERVICE.md.

---

## Design Patterns

Aleph employs several key design patterns to ensure code quality, type safety, and maintainability:

### Context Pattern

Groups related function parameters into dedicated structs, reducing parameter count and improving API ergonomics.

**Example: `HarnessDeps` / `FlowRequest`**
```rust
// Before: 7 parameters passed directly
legacy_agent_loop.run(request, context, tools, identity, callback, abort_signal, initial_history).await

// After: structured deps + FlowRequest
let deps = HarnessDeps { session, tool_service, sandbox, provider, trace_sink };
let flow = FlowRequest::new(agent_id, input, identity)
    .with_abort_signal(abort_rx);
HarnessRunner::run(flow, deps).await
```

**Benefits:**
- Extensibility: Add parameters without breaking changes
- Readability: Clear parameter grouping
- Type Safety: Compile-time validation
- Ergonomics: Builder pattern for optional parameters

### Newtype Pattern

Wraps primitive types in distinct structs for type safety and semantic clarity.

**Example: ID Types**
```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExperimentId(String);

impl ExperimentId {
    pub fn new(id: impl Into<String>) -> Self { Self(id.into()) }
    pub fn as_str(&self) -> &str { &self.0 }
}

impl Deref for ExperimentId {
    type Target = str;
    fn deref(&self) -> &Self::Target { &self.0 }
}
```

**Newtype Catalog:**
- **IDs**: `ProviderId`, `ProcessId`, `UserId`, `TaskId`, `SubscriptionId`
- **Collections**: `Ruleset` (permission rules)
- **Values**: `Answer` (question responses)

**Benefits:**
- Type Safety: Prevents mixing different ID types
- Self-Documentation: Clear semantic meaning
- Encapsulation: Controlled access to inner value
- Extension Points: Add methods without modifying primitives

### FromStr Trait Pattern

Provides consistent parsing interface across the codebase.

**Example:**
```rust
impl FromStr for TaskStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            _ => Err(format!("Invalid TaskStatus: {}", s)),
        }
    }
}

// Usage
let status: TaskStatus = "pending".parse()?;
```

**Examples:** `HookKind` and `RuntimeKind` implement this at their text boundaries.

### Complete Documentation

For detailed information on design patterns, implementation guidelines, and migration guides, see:
- **[DESIGN_PATTERNS.md](DESIGN_PATTERNS.md)** - Complete design patterns reference

---

## Providers

### Protocol Adapter Architecture

Aleph uses a layered protocol adapter system supporting multiple AI provider protocols:

**Layer 1: Built-in Protocols** (Compiled Rust)
- `OpenAiProtocol` - OpenAI-compatible APIs
- `AnthropicProtocol` - Claude/Anthropic APIs
- `GeminiProtocol` - Google Gemini APIs
- `OllamaProvider` - Local Ollama (native implementation)

**Layer 2: Configurable Protocols** (YAML-based, hot-reload)
- Minimal configuration mode - Extend existing protocols with differences
- Full template mode - Completely custom protocol implementations
- Loaded from `~/.aleph/protocols/` directory
- Changes detected within 600ms (500ms debounce + processing)

**Layer 3: Extension Protocols** (Future)
- WASM/Node.js plugin protocols
- Independent process protocols (MCP/gRPC)

#### Protocol Resolution Flow

```
User config.protocol
    ↓
ProtocolRegistry.get(name)
    ↓
├─> Dynamic protocols (YAML-loaded) ───> ConfigurableProtocol
│   ├─> Minimal mode: base + differences
│   └─> Custom mode: template rendering
├─> Built-in protocols ───> OpenAi/Anthropic/Gemini
└─> Not found ───> Error with available list
```

#### Hot Reload Mechanism

1. `notify-debouncer-full` watches `~/.aleph/protocols/`
2. File change detected (Create/Modify/Delete)
3. YAML parsed into `ProtocolDefinition`
4. `ConfigurableProtocol` created
5. Registry updated atomically
6. New requests use updated protocol

See `src/providers/protocols/definition.rs` for the YAML schema.

---

## Feature Flags

所有生产功能始终编译，无需 feature flags。仅保留测试用 features：

```toml
[features]
default = []
loom = ["dep:loom"]       # 并发测试
test-helpers = []          # 集成测试工具
```

通道在运行时通过 `aleph.toml` 配置启用/禁用。

---

## Platform Architecture

### Desktop host / 桌面宿主

The NSH 0.11.0 host (`desktop/nsh-shell`) and the Gateway Web entry share `interfaces/panel`. Local mode manages the packaged Core on loopback. Windows Local opens the same Panel through WebView2. Remote connects to the selected Gateway. / 桌面和 Gateway Web 共用 NSH Panel。Windows Local 经 WebView2 打开同一呈现。Core 持有业务事实和授权。

`shared/protocol/src/panel_shell.rs` defines the typed `ShellRequest` and `PanelReply` envelopes. `desktop/nsh-shell/src/panel_host.rs` supplies the native host interface. `desktop/nsh-shell/src/panel_bridge.rs` and `interfaces/panel/web/host.js` connect the Windows Local WebView2 surface. The host owns window, tray, OS integration and the bundled-server lifecycle. [Desktop shell](DESKTOP_SHELL.md) · [Release](RELEASE.md)

### Desktop Bridge

The desktop bridge provides native OS capabilities to the core through IPC:

```
desktop/
├── shared/                   # DesktopCapability trait + IPC protocol
├── macos/                    # macOS native implementation (AppKit, Vision)
├── linux/                    # Linux native implementation
└── windows/                  # Windows native implementation
```

#### 原生无障碍引用 / Native accessibility references

The Core tools `desktop_ax_snapshot` and `desktop` use the existing `AccessibilityCapability`. Core binds the public element token to the session, PID, and snapshot generation. The platform driver owns the native object and validates its scope and affordances before applying a mutation. A dispatched action remains tracked through platform settlement. / Core 通过现有无障碍能力链接观察和动作，负责令牌与会话、PID、快照代次的绑定。各平台保留原生对象，执行前检查对象作用域与可用动作，派发后跟踪请求直到结束。

The agent controls the read–act–read loop using AX JSON. The platform supports native operations and returns their evidence to Core. / Agent 依据 AX JSON 完成读取、动作和回读决策，平台执行原生动作并返回证据。 [Tool behavior / 工具行为](FEATURE_LOCATOR.md#原生-ax-观察与动作--native-ax-observation-and-action)

## Swift Helper Process (macOS)

aleph-server spawns `AlephBridge` (Swift) as a long-lived child process for
native macOS API access. The process-level split of responsibilities:

- **Swift owns**: AVFoundation (camera, audio), Vision (OCR),
  Accessibility (AX tree), SFSpeechRecognizer (speech-to-text)
- **Rust owns**: IOKit (`IOPMAssertion` for the sleep inhibitor), TCC
  framework status checks via `objc2-av-foundation` / `objc2-speech` in
  `permission.rs`, all business logic, vault, and sessions

This satisfies architectural redline R1 (Brain–Limb separation): the Rust
core speaks the bridge protocol; the helper provides platform
implementations over JSON-RPC 2.0 stdio. See
[DESKTOP_BRIDGE.md](DESKTOP_BRIDGE.md) for the full protocol specification,
method reference, error envelope, and debugging procedures.

### Web Chat Interface

```
interfaces/panel/            # Shared NSH desktop and Web Panel
```

### Terminal Interface (TUI)

```
interfaces/tui/              # Full-screen terminal chat (ratatui + crossterm)
```

A thin, remote client: it speaks JSON-RPC to the Gateway over a WebSocket via
`aleph-client` + `aleph-protocol` and **must not depend on alephcore** (enforced
in its `Cargo.toml`). Like the CLI it holds no agent/tools/memory in-process —
it is a pure I/O interface (redline R4): user input → JSON-RPC request, and
`StreamEvent`s → rendered output. See
[FEATURE_LOCATOR.md](FEATURE_LOCATOR.md) §5.13 for the file-level map.

### Browser Live Viewer (Panel browser workspace)
<!-- browser-live-docs:begin -->
Browser execution stays in the Gateway/Core (`src/browser/`, `crates/aleph-cdp`); the Panel Browser tab and the TUI launcher never speak CDP. The Gateway issues one-shot viewer grants and carries the viewer WebSocket (`src/gateway/server/browser_live_runtime.rs`, `src/gateway/handlers/browser_viewer.rs`); Panel renders and collects local input only (R2/R4), and `interfaces/tui/src/viewer_launcher.rs` is a disabled-by-default local launch seam. Layers, call chain and status table: [BROWSER_LIVE_VIEWER.md](BROWSER_LIVE_VIEWER.md).

浏览器执行留在 Gateway/Core；Panel / TUI 不碰 CDP。

- **共同边界 / Shared boundary**：Gateway 持有资源和授权，Provider 执行 CDP。Panel/TUI 仅做 I/O。必须显式配置有效的 `[gateway] browser_viewer_origin`。资源初始为 `Pending`，用户经 `browser.viewer.resource.decide` 执行 revision CAS 才能标记 `Safe`。 / The provider owns CDP. Gateway owns the grants. Panel/TUI are I/O only. The default is deny-only. Routes validate the exact binding, owner, generation, and document epoch. [Browser Provider](BROWSER_PROVIDER.md)
<!-- browser-live-docs:end -->

---

## Identity Context Flow

The guest invitation flow below is historical; see [SECURITY.md](SECURITY.md) for what was removed.

### Overview

IdentityContext is an immutable identity snapshot that flows through the entire execution chain, enabling identity-based permission enforcement at the tool execution level.

### Flow Diagram

```
┌─────────────────────────────────────────────────────────────────┐
│                    Identity Context Flow                         │
├─────────────────────────────────────────────────────────────────┤
│                                                                  │
│  1. Session Creation                                             │
│  ┌──────────────────────────────────────────────────────────┐  │
│  │  SessionManager                                           │  │
│  │  ┌────────────────────────────────────────────────────┐  │  │
│  │  │ Owner Session:                                      │  │  │
│  │  │   metadata = SessionIdentityMeta {                  │  │  │
│  │  │     role: Owner,                                    │  │  │
│  │  │     identity_id: \"owner\",                           │  │  │
│  │  │     scope: None                                     │  │  │
│  │  │   }                                                 │  │  │
│  │  │                                                     │  │  │
│  │  │ Guest Session:                                      │  │  │
│  │  │   metadata = SessionIdentityMeta {                  │  │  │
│  │  │     role: Guest,                                    │  │  │
│  │  │     identity_id: \"guest-123\",                       │  │  │
│  │  │     scope: Some(GuestScope {                        │  │  │
│  │  │       allowed_tools: [\"translate\"],                │  │  │
│  │  │       expires_at: Some(1735689600)                  │  │  │
│  │  │     })                                              │  │  │
│  │  │   }                                                 │  │  │
│  │  └────────────────────────────────────────────────────┘  │  │
│  └──────────────────────────────────────────────────────────┘  │
│                           │                                      │
│                           ▼                                      │
│  2. Request Processing                                           │
│  ┌──────────────────────────────────────────────────────────┐  │
│  │  ExecutionEngine                                          │  │
│  │  ┌────────────────────────────────────────────────────┐  │  │
│  │  │ let identity = session_manager                      │  │  │
│  │  │     .get_identity_context(&session_key, \"gateway\")  │  │  │
│  │  │     .await?;                                        │  │  │
│  │  │                                                     │  │  │
│  │  │ // IdentityContext {                               │  │  │
│  │  │ //   request_id: \"req-456\",                        │  │  │
│  │  │ //   session_key: \"session-123\",                   │  │  │
│  │  │ //   role: Guest,                                  │  │  │
│  │  │ //   identity_id: \"guest-123\",                     │  │  │
│  │  │ //   scope: Some(GuestScope { ... }),              │  │  │
│  │  │ //   created_at: 1735689000,                       │  │  │
│  │  │ //   source_channel: \"gateway\"                     │  │  │
│  │  │ // }                                               │  │  │
│  │  └────────────────────────────────────────────────────┘  │  │
│  └──────────────────────────────────────────────────────────┘  │
│                           │                                      │
│                           ▼                                      │
│  3. Harness Execution                                            │
│  ┌──────────────────────────────────────────────────────────┐  │
│  │  HarnessRunner::run(                                      │  │
│  │      FlowRequest {                                        │  │
│  │          agent_id,                                        │  │
│  │          input,                                           │  │
│  │          identity,  // ← IdentityContext passed here     │  │
│  │          abort_signal,                                    │  │
│  │      },                                                   │  │
│  │      HarnessDeps { session, tool_service, sandbox, ... } │  │
│  │  )                                                        │  │
│  └──────────────────────────────────────────────────────────┘  │
│                           │                                      │
│                           ▼                                      │
│  4. Tool Execution                                               │
│  ┌──────────────────────────────────────────────────────────┐  │
│  │  Executor::execute(&action, &identity)                    │  │
│  │  ┌────────────────────────────────────────────────────┐  │  │
│  │  │ // Normalize tool name                             │  │  │
│  │  │ let normalized = normalize_tool_name(tool_name);   │  │  │
│  │  │                                                     │  │  │
│  │  │ // Check permission                                │  │  │
│  │  │ let result = PolicyEngine::check_tool_permission(  │  │  │
│  │  │     &identity,                                     │  │  │
│  │  │     &normalized                                    │  │  │
│  │  │ );                                                 │  │  │
│  │  │                                                     │  │  │
│  │  │ match result {                                     │  │  │
│  │  │     Allowed => execute_tool(...),                  │  │  │
│  │  │     Denied { reason } => ToolError { error: reason }│  │  │
│  │  │ }                                                  │  │  │
│  │  └────────────────────────────────────────────────────┘  │  │
│  └──────────────────────────────────────────────────────────┘  │
│                           │                                      │
│                           ▼                                      │
│  5. Permission Check                                             │
│  ┌──────────────────────────────────────────────────────────┐  │
│  │  PolicyEngine::check_tool_permission                      │  │
│  │  ┌────────────────────────────────────────────────────┐  │  │
│  │  │ match identity.role {                              │  │  │
│  │  │     Role::Owner => Allowed,                        │  │  │
│  │  │                                                     │  │  │
│  │  │     Role::Guest => {                               │  │  │
│  │  │         // Check scope                             │  │  │
│  │  │         if scope.is_none() {                       │  │  │
│  │  │             return Denied { \"no scope\" };          │  │  │
│  │  │         }                                          │  │  │
│  │  │                                                     │  │  │
│  │  │         // Check expiration                        │  │  │
│  │  │         if is_expired() {                          │  │  │
│  │  │             return Denied { \"expired\" };           │  │  │
│  │  │         }                                          │  │  │
│  │  │                                                     │  │  │
│  │  │         // Check tool permission                   │  │  │
│  │  │         if allowed_tools.contains(tool_name) {     │  │  │
│  │  │             Allowed                                │  │  │
│  │  │         } else {                                   │  │  │
│  │  │             Denied { \"not in scope\" }              │  │  │
│  │  │         }                                          │  │  │
│  │  │     }                                              │  │  │
│  │  │                                                     │  │  │
│  │  │     Role::Anonymous => Denied { \"auth required\" }  │  │  │
│  │  │ }                                                  │  │  │
│  │  └────────────────────────────────────────────────────┘  │  │
│  └──────────────────────────────────────────────────────────┘  │
│                                                                  │
└─────────────────────────────────────────────────────────────────┘
```

### Example: Owner Request

```rust
// 1. Owner creates session (default)
let session_key = "owner-session-1";
let metadata = SessionIdentityMeta::owner("gateway");

// 2. Request arrives
let identity = session_manager.get_identity_context(session_key, "gateway").await?;
// identity.role = Role::Owner

// 3. Execute tool
let action = Action::ToolCall {
    tool_name: "shell_exec".to_string(),
    arguments: json!({"command": "ls"}),
};

let result = executor.execute(&action, &identity).await;
// Result: ToolSuccess (Owner bypasses all checks)
```

### Example: Guest Request

```rust
// 1. Guest activates invitation
let invitation = manager.create_invitation(CreateInvitationRequest {
    guest_name: "Alice".to_string(),
    scope: GuestScope {
        allowed_tools: vec!["translate".to_string()],
        expires_at: Some(now + 3600),
        display_name: Some("Alice".to_string()),
    },
})?;

let guest_token = manager.activate_invitation(&invitation.token)?;

// 2. Guest creates session
// SessionManager stores metadata with guest scope

// 3. Request arrives
let identity = session_manager.get_identity_context(session_key, "gateway").await?;
// identity.role = Role::Guest
// identity.scope = Some(GuestScope { allowed_tools: ["translate"], ... })

// 4. Execute allowed tool
let action1 = Action::ToolCall {
    tool_name: "translate".to_string(),
    arguments: json!({"text": "Hello"}),
};

let result1 = executor.execute(&action1, &identity).await;
// Result: ToolSuccess (tool in allowed_tools)

// 5. Execute denied tool
let action2 = Action::ToolCall {
    tool_name: "shell_exec".to_string(),
    arguments: json!({"command": "ls"}),
};

let result2 = executor.execute(&action2, &identity).await;
// Result: ToolError { error: "Tool 'shell_exec' not in guest 'guest-123' scope" }
```

### Key Components

| Component | Location | Responsibility |
|-----------|----------|----------------|
| **IdentityContext** | `shared/protocol/src/auth.rs` | Immutable identity snapshot |
| **SessionIdentityMeta** | `src/gateway/session_manager/` | Persistent identity metadata |
| **Legacy PolicyEngine** | Removed | Stateless permission checker |
| **InvitationManager** | Removed | Guest invitation lifecycle |
| **SessionManager** | `src/gateway/session_manager/` | Identity construction |
| **Orchestrator** | `src/orchestrator/` | Identity injection into FlowRequest |
| **AgentHarness** | `src/harness/` | Identity propagation through Think→Act loop |
| **Legacy Engine** | Removed | Permission enforcement in the former flow |

### Security Properties

1. **Immutability**: IdentityContext cannot be modified after creation
2. **Frozen Permissions**: Guest scope is frozen at session creation time
3. **Stateless Checks**: PolicyEngine has no mutable state
4. **Certificate of Authority**: Identity is constructed once and passed down
5. **Fail-Safe**: Missing or invalid metadata defaults to Owner (backward compatible)

---

## Prompt System

The prompt system lives entirely in `src/thinker/`. The sole public entry point is `thinker::PromptBuilder`, which wraps a `PromptPipeline`. The old `agent_loop::PromptBuilder` was removed during the Harness migration (Phase 6/7).

### PromptBuilder

```rust
// Standard usage — identity is a single file-based source of truth:
// agent-dir SOUL.md (persona), AGENTS.md (project context), etc. ride in via
// `with_identity_files`; `SoulLayer` / `ProfileLayer` render them.
let builder = PromptBuilder::new(config).with_identity_files(identity_files);

// Production main-loop entry point — two-part split (cacheable stable prefix +
// per-request dynamic suffix) on `AssemblyPath::Cached`. This is what the
// harness bridge calls.
let parts = builder.build_system_prompt_cached_with_mode(&tools, mode);

// Sub-agent inline prompt — one flat string, no cache split, on
// `AssemblyPath::Basic`. This is what `subagent_spawner` calls.
let prompt = builder.build_system_prompt(&tools);
```

> The old identity-specific prompt builders and fork-snapshot APIs had no live consumers and were removed. The prompt builder takes identity files via `with_identity_files`; `SoulManifest` is the parser behind the identity preview RPC.

### Layers

**The registration block in `PromptPipeline::default_layers()` is the only
authoritative list** — layer set, priorities, and assembly order all live there,
and each layer self-declares its `priority()`, `stability()`, `paths()` and
`supports_mode()`. This document deliberately does **not** reproduce that list.

`stability()` has **no default body** (2026-08-04) — a new layer that says nothing
about whether its bytes change per turn does not compile. It used to default to
`Stable`, which meant omission silently placed the layer in the provider-cached
prefix; `ToolRuntimeStateLayer` rode that default until a person reading the code
noticed a 30-second health probe was re-keying whole sessions. The question is
asked at the one moment its author knows the answer. See FEATURE_LOCATOR §2.19 ⑥.

A hand-maintained priority table used to live here, and by 2026-07-26 it named
eight layers that no longer existed (`HydratedToolsLayer`, `HeartbeatLayer`,
`ResponseFormatLayer`, `SkillModeLayer`, `InboundContextLayer`,
`MemoryAugmentationLayer`, and more), three assembly paths that had been
deleted, and a `TokenBudget` mechanism that had been replaced. The same table
was removed from `prompt_pipeline.rs` years earlier for the same reason. A
duplicated list of a thing that changes is a list that will be wrong.

To see the current set, with sizes, run:

```bash
aleph-server prompt-size --path cached --paradigm background
```

It prints every contributing layer (bytes / chars / tokens / zone / priority)
plus, by name, every layer that stayed silent and why that is possible.

**Invariants** (each locked by a test, not by prose):

| Invariant | Guard |
|---|---|
| Priorities are unique and ascending | `default_layers_have_unique_priorities`, `test_default_layers_sorted` |
| Every Stable layer precedes every Dynamic one (this boundary *is* the prompt-cache breakpoint) | `stable_layers_come_before_dynamic` |
| Stable + Dynamic concatenate back to the full assembly | `stable_plus_dynamic_reconstructs_full` |
| Every layer can actually speak in production, or is declared conditionally-silent with a reason | `prompt_contract::reachable_layers` |
| The fixed scaffold does not grow | `prompt_contract::scaffold_bytes_ratchet` |
| No sentence is emitted by two layers | `prompt_contract::no_sentence_is_stated_twice` |

### Assembly Paths

Exactly one variant per entry point — a path no caller requests is a trap,
because a layer listing only that path renders nowhere and the omission is
invisible. Three such phantoms (`Context`, `Hydration`, `Soul`) have been
removed for precisely that reason.

| Path | Entry point |
|------|-------------|
| `Basic` | `build_system_prompt` — sub-agent inline prompt, one flat string |
| `Cached` | `build_system_prompt_cached_with_mode` — main loop, stable/dynamic split |

### Prompt Modes

`[execution] prompt_mode` picks the verbosity tier; each layer opts out via
`supports_mode()`.

| Mode | Behavior |
|------|----------|
| `Full` (default) | Every layer participates |
| `Compact` | Sheds the heavy guidance layers (see `compact_mode_excludes_heavy_layers`) |
| `Minimal` | Persona / curated memory / language only (see `minimal_mode_only_core_layers`) |

### Stable-Prefix Reuse

The prompt is partitioned by each layer's `LayerStability` into a cacheable
**Stable** prefix (persona, security, skills …) and a per-request **Dynamic**
suffix (session / memory / runtime context).
`build_system_prompt_cached_with_mode()` returns
`[SystemPromptPart { cache: true, .. }, SystemPromptPart { cache: false, .. }]`,
so the provider (e.g. Anthropic) caches the prefix; the breakpoint sits exactly
at the Stable→Dynamic boundary.

A fresh `PromptBuilder` (and pipeline) is constructed per build, so there is no
in-pipeline mutable cache to invalidate. Layer renders are deterministic
functions of their inputs, so rebuilding stays byte-stable when nothing changed
— which is what keeps the provider-side prefix cache warm. The earlier name-keyed layer cache and session-level prefix LRU were removed: neither keyed on the inputs to the render.

**Corollary that governs what may be added:** anything whose bytes change per
run must NOT enter the system prompt, or it re-keys the whole conversation
prefix. Per-run content travels as a transient trailing message instead
(`HarnessDeps::recall_context`). This is why `RuntimeContextLayer` coarsens its
timestamp to the hour and why per-query memory recall left the prompt entirely.

### AgentRoleLayer

Replaces the old `prompt_sections::resolve()` function. When
`LayerInput.agent_def` is set, this layer injects:
- Role header from `AgentDef.role`
- Protocol blocks declared in `AgentDef.prompt_sections` (e.g.
  `explore_constraints`, `coder_guidelines`, `researcher_protocol`,
  `verify_protocol`, `plan_protocol`)

### What belongs in the system prompt

Two filters, both enforced by tests rather than by review discipline
(see [HARNESS_PHILOSOPHY.md §8](HARNESS_PHILOSOPHY.md)):

1. **Runtime fact, not instruction.** Time, cwd, active goal, security posture,
   identity files — things the model cannot know. Not "how to think".
2. **No single tool owns it.** If one tool owns the sentence, it belongs in that
   tool's `DESCRIPTION`, which ships with its schema and only reaches requests
   that can actually call it. The system prompt carries only what no tool can
   state: cross-tool routing, runtime facts, safety boundaries.

### TokenBudget

`TokenBudget` caps the assembled prompt in characters (`max_total_chars`,
window-scaled via `window_char_budget`). Enforcement runs in `fit_dynamic_suffix_with_content`:
the **stable prefix is a protected floor** and is never trimmed, so the cache
breakpoint stays valid; only the per-request dynamic suffix is head/tail
truncated, with a model-visible notice appended. A no-op for prompts under
budget.

This is an overflow backstop, not a leanness measure — the fixed scaffold is
two orders of magnitude below the cap, so only
`prompt_contract::SCAFFOLD_CEILING_BYTES` can detect prompt bloat. See
FEATURE_LOCATOR §1.2 for the distinction.

---



## Gateway source-owned lifecycle boundary / Gateway source-owned 生命周期边界

For the verified Stage B Generic Webhook/loopback composition, Gateway association remains in the existing `ChannelRegistry` map and entry. Entry-local runtime state records only retirement markers, admitted work, task/forwarder handles, and cleanup residuals. Provider instance/state/generation stays in `ProviderHandle`; owner/lifetime/generation and irreversible binding state stays in `OwnershipTree`. As of 2026-10-30, the bounded source-owned read/lease surface in `src/gateway/channel_registry/capability.rs` derives `describe_bound_capabilities`, `list_bound_capabilities`, `project_bound_capabilities`, and `resolve_bound_capability` from those same authorities. It is an asynchronous source read model, not a production mount or a claim that all externally composable capabilities have already migrated.

对已验证的 Stage B Generic Webhook/loopback 组合，Gateway association 仍由既有 `ChannelRegistry` map 与 entry 持有。entry-local runtime state 只记录 retirement marker、admitted work、task/forwarder handle 与 cleanup residual。provider instance/state/generation 仍由 `ProviderHandle` 持有；owner/lifetime/generation 与不可逆 binding state 仍由 `OwnershipTree` 持有。2026-10-30 起，`src/gateway/channel_registry/capability.rs` 中的有界 source-owned read/lease surface 从这些相同 authority 派生 `describe_bound_capabilities`、`list_bound_capabilities`、`project_bound_capabilities` 与 `resolve_bound_capability`。它是异步 source read model，不是 production mount，也不表示所有 externally composable capability 已迁移。

Retirement uses a short source-gate fence and final publication commit; real channel, transport, stop, close, forwarder, and join I/O stays outside the gate. Revision exhaustion fails closed before destructive retirement or final publication. R1 remains NO-GO/deferred pending the broader resource and compatibility evidence.

retirement 使用短 source-gate fence 与最终 publication commit；真实 channel、transport、stop、close、forwarder 和 join I/O 均在 gate 外执行。revision exhaustion 在 destructive retirement 或最终 publication 前 fail-closed。R1 仍为 NO-GO/deferred，等待更广泛的 resource 与 compatibility 证据。

- [Agent System](AGENT_SYSTEM.md) - Agent loop internals
- [Gateway](GATEWAY.md) - WebSocket protocol and RPC methods
- [Cluster](CLUSTER.md) - Single-center node federation (center/node, reverse RPC, `node_invoke`/`node_file`)
- [Tool System](TOOL_SYSTEM.md) - Tool development guide
- [Memory System](MEMORY_SYSTEM.md) - RAG and retrieval
- [Extension System](EXTENSION_SYSTEM.md) - Plugin architecture
- [Security](SECURITY.md) - Exec approval and permissions
- [Sandbox](SANDBOX.md) - `Sandbox` trait, `WorkspaceSandbox`, capability pipeline
- [Skill Sandboxing] (historical reference unavailable in the current tree) - OS-native sandboxing for evolved skills
- [Skill Model Taxonomy](SKILL_MODEL_TAXONOMY.md) - Four-layer skill type map (Phase 1 of unification 2026-05-20)
- [Markdown Skill Authoring](MARKDOWN_SKILL_AUTHORING.md) - SKILL.md frontmatter + sandbox modes + host-mode contract
