# Channel Capability 统一契约 / Unified Channel Capability

日期 / Date: 2026-12-08

基线 / Baseline: Aleph `2dc11e414f`

状态 / Status: 待批准 / Awaiting approval

## 目标 / Intent

Aleph 对外提供一个可发现、可操作的 Channel 能力。调用方选用具体实例和会话地址，Core 继续控制凭据、权限、实例生命周期、投递和回执。同一契约覆盖已配置实例，即使某个平台未启动、未安装 companion 或属于早期接入路径。

Aleph exposes one discoverable and operable Channel capability. Callers select an instance and conversation address. Core owns credentials, policy, instance lifecycle, delivery, and receipts. The contract covers configured instances regardless of startup state, companion availability, or adapter registration path.

## 扫描与映射 / Evidence and mapping

| 参考 / Reference | 已核实的机制 / Verified mechanism | Aleph 落点 / Aleph mapping |
|---|---|---|
| dsh-im `96421284` | `plugin-src/host/index.mjs` 发布一个 `dshIm` 服务，`delivery-service.mjs` 以 bot 和目标路由，适配器 disposer 核对原注册项，平台启动失败各自收敛。 / One service routes by bot and target, checks adapter registration identity on disposal, and contains platform startup failures. | 一个公开 Channel ID，操作仍传 `channel_id`。继续使用现有适配器、代次和路由；平台私有操作由现有平台接口表达。 / Publish one Channel ID. Operations keep `channel_id`, existing drivers, generations, and routing. Existing platform interfaces describe platform-specific operations. |
| Pi Durable `8d91521bf` | `packages/durable/src/harness/tool.ts:207,243` 先提交最终参数和 replay 策略。恢复时原记录和当前工具都标记为安全才重跑。`test/harness-tools-recovery.test.ts:109,136,200` 覆盖中断和策略切换。 / Persist execution intent first and require both stored and current policies to permit a replay. | 沿用 Core 现有的投递回执和安全重试裁决，回执不明继续是可辨别结果。已有入站回执只在原代次范围内回复。 / Keep existing delivery receipts and replay decisions. An indeterminate outcome stays distinguishable, and inbound replies retain their original generation fence. |
| DeepSeek Harness `841f76d3c5` | `packages/lsp/tool-lsp/src/index.ts:46,109` 通过 `inject` 取工具服务，向它贡献工具。`packages/mcp/mcp-client/src/index.ts:166,205` 将连接回收绑定到效果。 / Plugins declare dependencies, contribute operations to a service, and bind cleanup to scope. | 启动阶段显式装配一个 Channel 契约，动作复用注册时注入的 Core 实例。 / Compose one Channel contract at startup and reuse the same injected Core instance for operations. |
| Cordis `6b5d9a2` | `packages/core/src/registry.ts:43,120` 解析声明式依赖；`packages/core/src/fiber.ts:330,466` 维护作用域的 effect 和刷新。 / Dependency resolution and scoped effects are implemented at the runtime boundary. | 将服务发现的生存期绑定 Gateway，对每个 Bound 实例保留 `OwnershipTree` 和 `ProviderHandle`，并继续在 source gate 外停止实际 I/O。 / Bind service discovery to the Gateway lifetime, retain per-instance ownership and provider generation, and stop I/O outside the source gate. |
| Aleph `2dc11e414f` | `ChannelRegistry` 已驱动所有通道，Feishu 与 Generic Webhook 生产注册为 Bound。`bound_capability_cut` 只枚举 Bound；RPC 与后台投影各自构造快照。 / One registry drives all channels. Generic discovery enumerates Bound entries only and rebuilds the view through two paths. | 统一服务发现，直接复用实际通道入口。通过 `channels.list` / `channels.status` 读取实例。 / Discover the service once and read instances through the existing Channel endpoints. |

`aleph_modularization_plan.md` 的单一权威和协议投影原则适用。其 2026-10-22 快照把 Gateway 接线和生产生命周期迁移标为 deferred，当时的状态已被当前 Feishu 与 Generic Webhook 的 Bound 接线部分超越。`Everything-externally-composable-is-a-Capability.md` §2、§3、§7.2、§8、§9 支持把插件装配、服务身份、实例所有权、副作用分开建模。当前 `FEATURE_LOCATOR.md` 与 `ARCHITECTURE.md` 仍描述按实例发现和 `channel_cursor`，交付时按实际迁移结果更新。

The modularization plan's single-authority and protocol projection principles apply. Its October 22 baseline deferred Gateway integration and production lifecycle transitions. The current Feishu and Generic Webhook bindings now cover part of that scope. The Capability research separates plugin composition, service identity, instance ownership, and side effects. The locator and architecture reference still document per-instance discovery and its cursor and will be reconciled with the implementation.

`ARCHITECTURE.md` 的 Feishu 段落还把 ProjectionHost 描述为仅覆盖 Tool/Memory，但启动后挂载同一个 host 的 Channel source，RPC 也会返回 Feishu 的 Bound 项。`FEATURE_LOCATOR.md` 的冷配置说明与实际 Feishu 启动路径有一处差异，见下方基线。

The Feishu section in `ARCHITECTURE.md` still describes the ProjectionHost as scoped to Tool/Memory, although boot attaches its Channel source and the RPC exposes Feishu Bound rows. The cold configuration guidance in `FEATURE_LOCATOR.md` also differs from Feishu boot behavior, as measured below.

## 方案与取舍 / Approaches

| 方案 / Approach | 收益与代价 / Trade-offs |
|---|---|
| **一个 Channel 契约 / One Channel contract** | 选用。统一发现和操作语义，复用 Core 运行态。发现协议需要一次迁移，实例接口维持兼容。 / Selected. Unifies discovery and operation semantics over Core. Discovery migrates once while instance APIs remain compatible. |
| 双发现 / Dual discovery | 仍可获取旧描述符，但要同时维护两套身份、快照和变更游标。适用于已确认存在、且无法一同升级的旧目录消费者。当前仓库中只有该投影的验证引用。 / Preserves old descriptors at the cost of dual identities, snapshots, and cursors. It would fit a known lagging catalog consumer. In-repo references were found in verification. |
| 平台级 Capability / Platform-level capabilities | 可以让外部编排并行替换平台级插件，但仍把同族动作拆成多个外部描述符。当前管理和投递按实例路由。 / Enables platform-level external plugin replacement but still produces multiple public descriptors for the same operation family. Current management and delivery address instances. |

## 契约 / Contract

- 公共 ID 采用 `namespace = "aleph/gateway"`、`name = "channels"`，契约版本从 1 起。它代表 Core 已装配的 Channel 服务。配置零实例、单个实例错误或全部实例停用时，描述符仍可读取。每个实例的可用状态由实例查询返回。 / Use `aleph/gateway` and `channels`, starting at contract version 1. The descriptor represents the mounted service and remains discoverable for zero instances, individual failures, or all instances disabled. Instance queries report availability.
- 复用现有 Capability 描述、运行时绑定、范围过滤和 Gateway 已验证调用身份。发布的 `Resource` 在 Core 通用 Facade 能解析到已挂载的所有者，生命周期关闭后旧租约失效。公开契约列出真实可派发的 `channels.list`、`channels.status`、`channel.start`、`channel.stop`、`channel.send`，并指向既有设置及配对入口。使用现有 RPC 作为调用面，共享方法定义或以契约测试核对真实方法登记。Capability 的可见性不授予实例操作权限。入站、会话内工具和 Gateway RPC 继续由各自现有的授权点判断。 / Reuse Capability descriptors, runtime binding, scope filtering, and the authenticated Gateway identity. The Core facade resolves the Resource to its mounted owner, and teardown invalidates old leases. Advertise the mounted list, status, start, stop, and send RPCs and reference existing settings and pairing entry points. Existing RPCs form the invocation surface. Share method definitions or verify the real registry in a contract test. Capability visibility grants no instance permissions. Existing ingress, scoped tool, and Gateway checks authorize their callers.
- Agent 通过现有 `channel_directory` 查询可选的会话目录，通过 `channel_message` 执行投递和受支持的写操作。两者使用同一个 Registry，并保留独立工具的权限、幂等分类、平台支持与部分结果警告。按实例查询兼容性，服务清单不保证每个适配器都支持所有操作。 / Agents use the existing `channel_directory` tool for optional conversation discovery and `channel_message` for sends and supported writes. Both use the same registry and retain separate permissions, idempotency classifications, adapter support and partial-result warnings. Query instance support before selecting a platform-specific action.
- 维持配置 ID、`channel_id`、`to`、设置 ID、项目绑定键、配对和凭据存储格式。现有 Panel、CLI、内部 Agent 消息和旧客户端走原入口，管理的资源是 Channel 实例。目录发现退出逐实例命名空间 `aleph/gateway/channels` 和专用 `channel_cursor`。迁移方按 `aleph/gateway` 查找 `channels`，再查询实例。 / Preserve configuration IDs, `channel_id`, `to`, settings IDs, project binding keys, pairing, and credential storage. Existing interfaces keep their methods. Retire the per-instance discovery namespace and its `channel_cursor`; discovery clients find `channels` under `aleph/gateway`, then query instances.
- `ChannelRegistry` 对运行态、权限、消费入口和代次维持单一所有权。先给现有 RPC、设置、入站以及出站接入同一 Core 边界，再删除仅用于实例发布的字段、依赖和投影。仅依赖 Capability 类型的内部所有权键可继续复用通用基础设施，但不得出现在公开能力列表。 / `ChannelRegistry` retains runtime, authorization, ingress and generation authority. Wire through existing RPC, settings, inbound and outbound paths first, then remove state and projections used only for instance publishing. Internal keys may reuse generic ownership infrastructure and remain private.
- 现有冷声明 QA 在基线上捕捉到停用 Feishu 的一次凭据解析。`register_feishu` 的停用分支只发布 `DisabledFeishu`，对传入配置没有读取。把凭据解析收进实际启用路径，用原 QA 自动回归，并检查 Generic Webhook 的对应停用路径。 / Existing cold-declaration QA caught one credential resolution for disabled Feishu on the baseline. The disabled branch of `register_feishu` publishes `DisabledFeishu` without reading its input config. Gate secret hydration on activation, keep the existing QA as a regression test, and examine the equivalent Generic Webhook path.
- 冷查询没有启动副作用。凭据、原始配置和实例标识不随公开描述符输出。入站授权、准入、投递去重、队列、路由、回执以及旧代次失效沿用现有引擎。关闭、停用、撤权、替换及平台失败按现有落点作用于指定实例；服务卸载后发现关闭。 / Cold discovery has no activation effect and exposes no credentials, raw configuration, or instance identifiers. Existing engines retain ingress authorization, admission, deduplication, routing, delivery queues, receipts and stale generation rejection. Instance loss remains local. Service teardown closes discovery.

本轮扩展来自统一发现原先缺席的非 Bound 通道，以及发现结果可以直达真实通道操作。新社交平台、公开历史或入站订阅、跨重启重播政策、通用调用协议和客户端迁移以实际需求另行评估。

The enhancement covers discovery for channels outside the Bound registration path and links clients to real operations. Additional platforms, public history or ingress subscriptions, new replay policy, generic invocation protocol, and client-specific migration would require a demonstrated consumer.

## 接线顺序与清理点 / Wiring sequence and cleanup

1. 记录相同配置下的改动前发现结果、延迟、字节数、冷启动和功能基线。锁定现有 wire、错误、授权及 lifecycle 测试。 / Record pre-change discovery shape, latency, bytes, cold startup, and behavior. Pin existing wire errors, authorization, and lifecycle coverage.
2. 从 `commands/start/mod.rs` 装配 Channel 服务，保留现有 Gateway 方法登记和实例实现。建立可版本化、可验证的操作清单，复用现有 Core 数据和发送回执。 / Mount the service at Gateway startup, retain existing dispatch and instance implementations, and publish a versioned catalog from real operations.
3. 迁移 `capabilities.describe`，回收 `ProjectionHost` 的逐实例监听、`projected_channels`、`BoundCapabilityCut` 和纯发现辅助函数。逐处核对 `binding.rs` 里的 schema 指纹、owner、visibility、entry revision 和代次消费者。保留生产准入读取的字段，只有同等测试证明可用更窄的内部类型替代时才压缩。 / Migrate discovery and remove its per-instance watcher, cached projection, cuts, and discovery-only helpers. Audit every schema/owner/visibility/revision/generation consumer in binding. Narrow internal data only where behavior tests preserve production fencing.
4. 修订目录协议用例，补上零实例、跨适配器、真实 member、停用和切换等缺口。更新 `FEATURE_LOCATOR.md`、`ARCHITECTURE.md`、`GATEWAY.md` 与受影响的设置参考。 / Update discovery assertions, cover empty and mixed configurations, real member authorization, disable, and cutover, then reconcile the bilingual references.

## 实测基线 / Measured baseline

macOS arm64，`cargo build --locked --bin aleph-server`，dev、无调试信息。每档以真实 loopback WebSocket 启动一个 Core，配置 0、1、16 或 128 个停用的 Generic Webhook 实例。每个 RPC 预热 20 次后采样 200 次。字节数为结果对象紧凑 UTF-8 编码长度；延迟包含 Gateway 往返和 Python JSON 解析。

macOS arm64 with a locked dev build and debug info disabled. Each fixture launches a real Core and connects over a loopback WebSocket with 0, 1, 16, or 128 disabled Generic Webhook instances. Each RPC gets 20 warm-ups and 200 samples. Size is the compact UTF-8 result object. RTT includes Gateway transport and Python JSON parsing.

| 配置实例 / Configured instances | 旧发现行数 / Old discovery rows | 旧发现字节 / Old discovery bytes | 发现 RTT p50 / p95 (ms) | 实例列表 / Instance list RTT p50 / p95 (ms) |
|---:|---:|---:|---:|---:|
| 0 | 0 | 49 | 0.580 / 0.693 | 0.233 / 0.282 |
| 1 | 1 | 814 | 0.667 / 0.828 | 0.274 / 0.354 |
| 16 | 16 | 12,318 | 1.581 / 1.821 | 0.610 / 0.737 |
| 128 | 128 | 98,392 | 8.128 / 8.805 | 2.868 / 3.162 |

行为基线：`cold_declarations.py` 在停用 Feishu 发起一次凭据解析时失败。`webhook_provider_lifecycle.py --stage provider` 使用同一基线 server 与同提交构建的 companion，在 QA 私有安装中通过。直接从工作树运行启用 Webhook 的探测会遭遇 `/Volumes/TBU` 安装信任拒绝，因此真实 companion 验证使用 QA 的隔离安装机制。

Behavioral baseline: `cold_declarations.py` failed after one credential resolution for disabled Feishu. `webhook_provider_lifecycle.py --stage provider` passed with the same baseline server and its matching companion in a private QA install. Starting an enabled Webhook directly from the worktree hit the `/Volumes/TBU` installation trust check, so the companion test uses the QA staging mechanism.

## 验收 / Verification

| 检查 / Check | 可运行证据 / Evidence |
|---|---|
| 发现与可用操作 / Discovery and available operations | 用真实 Gateway RPC 检查零实例和多实例只有一个服务项，名称空间过滤及其他 Capability 发现兼容，operator 可查、member 不得获取通道详情或发消息。逐项核对操作登记，覆盖挂载关闭、旧租约失效与并发实例变更。 / Real Gateway RPC verifies one record for empty and populated configurations, filtering, other capabilities, operator access, member denial, and mounted routes. Core tests cover teardown, stale leases, and concurrent instance changes. |
| 原行为 / Existing behavior | 复用 `qa/channels/run.sh` 的 `reach`、`errors`、`approval`，以及 `cold_declarations.py`、`feishu_provider_lifecycle.py` 和 `webhook_provider_lifecycle.py` 的适用场景。以受控传输验证另一实例的错误与停用、替换、旧回执、投递不明和安全重试。 / Reuse Channel reachability, errors, approval, cold declaration, and provider lifecycle QA as applicable. Exercise failure isolation, disable, cutover, stale receipts, indeterminate delivery, and safe retry with controlled transports. |
| 性能与体积 / Performance and size | 同机器、优化级别、配置和样本数。测空、单个、多实例下 `capabilities.describe` 的 p50/p95、序列化字节和公开行数，外加原列表及至少一个活动通道链路作为对照。报告实际样本数、代码增删与统计路径。分别报告整体与受影响路径，100 倍和删减一半按真实样本判断。 / Match machine, build profile, configuration, and sample counts. Report discovery p50/p95, bytes, and row count for empty, single, and populated fixtures. Measure the existing list and an active Channel path as controls. Record sample counts and code scope and evaluate the 100× and 50% aspirations against data. |
| 回归永久修复 / Durable regression prevention | 优先在单一 source、类型和准入边界消灭失配。已发现的可观测缺陷转为可执行断言，对照同一最终代码检出。 / Prefer single-source, type, and admission invariants. Turn observable defects into executable checks on the final checkout. |
