# MCP Capability Provider 设计 / Design

日期 / Date · 2026-12-02

工作分支 / Branch · `refactor/mcp-capability-provider`

实施范围更新 / Implementation scope update · 子 Agent 使用现有授权作用域内的已注册 MCP 服务。生产入口拒绝内联命令，因为父运行缺少绑定到该子运行及精确命令定义的执行授权。/ Child agents can use registered MCP servers within the existing authorized scope. The production entry refuses inline commands because the parent run lacks an execution grant bound to the child run and the exact command definition. [Task 5](../plans/2026-12-02-mcp-capability-provider.md)

## 目标 / Intent

Gateway 在冷启动时可以读配置、展示 MCP 状态和提供入站 `/mcp`。出站 MCP 连接由经校验的独立 `aleph-mcp-provider` 按需建立。停止使旧绑定失效，撤下其公开目录，并等待 Provider 及其托管子进程退出。启用或换版后，合资格的消费者可以使用新一代连接。

On cold boot, the Gateway can read configuration, display MCP status and serve inbound `/mcp`. A verified `aleph-mcp-provider` process opens outbound connections on demand. Stopping invalidates old bindings, withdraws their published catalog, and waits for the provider and its managed descendants to exit. Eligible consumers can use fresh connections after enablement or replacement.

Core 持有配置、可见性、审批、密钥、调用策略与 Capability 归属。Provider 持有会话、传输、远端发现、连接健康与运行资源。现有会话事件库继续承担持久恢复。此次交付的恢复边界止于连接及目录恢复。已派发且缺失确定回执的外部执行报告结果未知。

Core owns configuration, visibility, approvals, credentials, invocation policy and Capability ownership. The provider owns sessions, transports, discovery, connection health and runtime resources. The existing session event store remains responsible for durable recovery. This change recovers connections and catalogs. An external execution without a conclusive reply after dispatch yields an unknown outcome.

## 方案与取舍 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
|---|---|
| **已选 / Selected** · 单一按需 Provider，按 server、作用域和连接代际区分绑定。One lazy provider with independently scoped connection generations. | 共用进程监督、IPC 和回调，减少空闲进程。Provider 故障会断开本代所有连接，因此域内每个请求都需要超时、取消和独立的进度控制。Shares supervision, IPC and callbacks with a smaller idle process count. Process failure interrupts the generation, so requests need independent progress, deadlines and cancellation. |
| 每个 Server 一个 Provider 进程。One provider process per server. | 可缩小单进程故障影响，但增加进程数、凭据和 Sampling 路由以及跨进程目录汇合。Narrows process failures at the cost of more processes, callback routing and catalog coordination. |

### 参考映射 / Reference mapping

| 参考 / Reference | 源码机制 / Mechanism | Aleph 落点 / Mapping |
|---|---|---|
| Pi p2 · `apps/p2/plugins/mcp/server.ts`, `leases.ts` | Host 持连接，调用受 session、generation、incarnation 约束。Host-owned connections and scoped worker leases. | `OwnershipTree`、按作用域的连接地址、Core 调用前复核。Ownership, scoped bindings and pre-dispatch revalidation. |
| Chord · `packages/chord/src/node/workers/process.ts`, `src/remote/replica.ts` | 区分 IPC 断链和进程退出，重新持有时替换快照。Distinct link/exit events and replacement snapshots. | 断链先停止接纳，重取快照修复通知缺口，确认进程退出后释放换代闸。Close admission, repair notification gaps from a snapshot and await process exit before turnover. |
| Cordis TS · `packages/core/src/fiber.ts` / Cordis Rust · `crates/cordis-core/src/fiber/era.rs` | 清理跟随 owner，未完成交接也具备回收路径。Owner-scoped cleanup and cancellation-safe handoff. | 沿用显式 Rust 构造和所有权树，所有停用路径汇入同一回收事务。Reuse explicit construction and ownership, with one retirement path. |
| Pi Durable · `packages/durable/src/harness/tool.ts` | 按持久化的执行阶段和重放策略处理执行中断。Checkpoint and replay policy govern interrupted execution. | IPC 明确区分未派发与结果未知。沿用现有 SessionEventStore 的持久边界。Separate pre-dispatch failure from unknown outcome and keep the existing persistence boundary. |
| DeepSeek Harness Cordis · `packages/mcp/mcp-client/src/connection.ts`, `generation.ts` | 每代连接拥有独立取消域，过时代际退出后清理贡献。A cancellation domain and cleanup per connection generation. | provider、连接和 scope 共同限定回包、目录与回调的归属。Bind replies, catalogs and callbacks to provider, connection and scope. |
| Aleph · Browser、Skills、Zahir | 可信安装解析、Provider 状态机、目录发布与 lease 校验已经用于生产。Verified install, lifecycle and Capability leases already have production consumers. | 复用 `provider_install`、`ProviderHandle`、`OwnershipTree`、`ZahirFacade` 和 `ProjectionHost`。Reuse the existing installation, lifecycle, ownership and projection contracts. |

## 已确认的生产缺口 / Confirmed production gaps

| 缺口 / Gap | 验收行为 / Required outcome |
|---|---|
| TTL 刷新可能在 `try_send` 丢失后改变缓存基线。TTL refresh can change the cache baseline after a dropped actor signal. `src/mcp/manager/actor.rs`, `src/mcp/external/connection.rs` | 与缓存同一 revision 提交可恢复目录。下一次读取或订阅收敛到最新完整视图。Commit a recoverable catalog revision and converge on the latest complete view. |
| Resource 或 Prompt 通知可能同时刷新 Tool 缓存，但只发布原通知类别。A Resource or Prompt notification can refresh Tool state without publishing the Tool change. `src/mcp/client.rs`, `src/mcp/tool_bridge.rs` | 按实际类别差异发布同一 revision 的完整切面。Publish all actual changes from the same catalog revision. |
| 目录变化仅从插件生命周期触发入站 SSE。Inbound SSE currently sees catalog changes from plugin lifecycle alone. `src/extension/lifecycle.rs`, `src/gateway/mcp_face/mod.rs` | 已授权的规范目录变化统一触发入站通知，包括出站连接更新和撤销。Drive authorized inbound change notifications from canonical catalog publication, including outbound changes and retirement. |
| 旧 `[[mcp.external_servers]]` 仍可解析，却未到达启动迁移消费者。Legacy `[[mcp.external_servers]]` parses without reaching startup migration. `src/config/types/tools.rs`, `src/gateway/handlers/mcp_config.rs` | 按现有配置优先级兼容两代配置；现有持久 Server 记录优先。重复启动幂等且保持 Vault 引用。Migrate both formats using established config precedence and prefer persisted server records. Preserve Vault references and make repeated boots idempotent. |
| 入站 `mcp_server.expose` 已承诺热更，当前实际只在启动读取。Inbound expose promises hot application and currently loads only at startup. `src/gateway/mcp_face/config.rs`, `src/config/reload_impact.rs` | 更新原有白名单并通知订阅，撤权在后续派发前生效。路由是否挂载沿用 `enabled` 的启动语义。Apply the existing allowlist live, notify subscribers and enforce removals before later dispatch. Keep route mounting under the startup `enabled` setting. |
| CLI 的 MCP 专用审批命令调用始终返回 `-32601` 的占位 RPC。The CLI’s MCP approval verbs target RPC stubs that always return `-32601`. `interfaces/cli/src/commands/mcp_cmd.rs`, `src/gateway/handlers/mcp.rs` | 清理不可用命令及对应占位方法。实际 MCP 审批继续走统一审批服务与已接线的 Panel。Remove the inert commands and RPC stubs. Real MCP approvals use the canonical approval service and its connected Panel. |

## 发现、启动与管理 / Discovery, activation and management

1. Core 启动时加载既有 MCP 配置、迁移记录和 owner 意图，注册稳定的 MCP Provider 身份。列表、详情、CLI doctor 和入站 `/mcp` 的握手及本地目录读取保持被动。初始出站目录为空，配置状态可以区分 Cold、禁用、连接中、连接失败、需登录和 Ready。
2. 配置中 `auto_start = true` 表示加入按需发现。既有 `mcp_config` 的 Server `enabled` 字段沿用此含义，`auto_start = false` 的 Server 仍可通过原有显式启动动作连接。显式启动 Provider 会打开接纳并有界准备管理员可见的按需发现目录。首个具备 MCP 访问权限的运行在模型工具快照及 prompt instructions 构建前请求目录。优先使用已有运行作用域和工具可见性；访客与无权运行不触发。准备时间有界，某个慢连接只影响自己的状态，准备超时的运行可以继续，后续运行获得已发布的目录。仅在内联 MCP 子代理、拥有已绑定 MCP Memory 的读取，或现有显式管理动作需要时，按对应范围等待发现。后台恢复插件挂载仅登记意图，显式插件启用、Hub 安装验证或已启用连接的管理更新则可以请求启动。
3. 复用 `mcp_config.*` 管理入口和已有配置补丁授权，提供 Provider 状态、显式启动和停止，并把 `enabled` 与 `provider_revision` 接到既有 live apply。采用独立 Provider 策略字段，保留已有部署的出站 Server 配置和 `[mcp_server]` 入站配置语义。显式停止使当前进程会话进入停用态，直至显式启动或重新启用。持久关闭用 Provider 策略。单个 Server 的连接状态与模块级状态分别显示，停止后配置可继续查看及编辑。通过核心管理入口及真实设置消费者验证。现有客户端的 RPC Envelope 和字段保持兼容。

1. At startup Core loads existing config, migration state and owner intent, and registers a stable provider identity. Inventory, details, CLI doctor, and inbound handshake and local listing stay passive. The initial outbound catalog is empty. Status distinguishes cold, disabled, connecting, failed, needs login and ready.
2. `auto_start = true` enrolls a definition in demand-based discovery. The existing per-server `enabled` field retains that meaning. The existing explicit Server start also works for definitions with `auto_start = false`. Explicit Provider start opens admission and prepares the administrator-visible automatic catalog within a deadline. The first authorized MCP-capable run prepares the visible catalog before freezing model tools and building prompt instructions. A bounded wait lets the run proceed when discovery takes longer. Slow connections affect their own status and subsequent runs see the published catalog. Inline subagents, an existing MCP Memory binding and explicit administration can request discovery for their applicable scope. Restored plugin mounts register intent. Explicit enablement, Hub install verification and enabled connection edits may request activation.
3. Use the existing administration authorization for provider status/start/stop and live application of the `enabled` and `provider_revision` policy. A dedicated provider policy preserves existing server definitions and inbound `[mcp_server]` semantics. Explicit stop suppresses activation until a start or re-enable. A policy disable persists across reboot. Retain compatible RPC envelopes and fields and verify management through its actual consumer.

## 执行、绑定与投影 / Execution, binding and projection

- 共享 IPC crate 声明有上限、可协商版本的 typed frames，至少覆盖 Hello、连接创建和移除、单连接健康及目录、Tool call、Resource list/template/read、Prompt list/get、状态快照/通知、取消和停止。消息含请求 ID。连接身份含 Core 分配的 owner、作用域、Provider generation 和连接 generation。并发接受请求和反向回调，按连接约束排序，避免慢握手或反向回调阻塞其他连接。
- 保留 `McpManagerHandle` 的管理与观测语义，转换为 Core 门面。以类型化的绑定和操作取代 `Arc<McpClient>` 逃逸。现有 Tool Bridge 发布到唯一 `ToolHandlerRegistry` 并由 Zahir 持有归属。用相同 owner 校验覆盖外接 Resource 和 Prompt 的发现、解析和执行，接到现有 Resource/Prompt 工具消费者。保留 `server:tool`、不透明资源和提示 ID、最长前缀、分页、模板与协议版本协商。外部 Server 的 Tool 使用既有 Tool kind，资源、模板和提示内容用 Resource 表达，以带类型的访问操作区分。MCP Provider 身份用既有 Provider 契约表达。
- 普通插件、项目插件和每个子代理内联定义保留各自 scope。健康、连接和目录通知带确定代际，过时代际的通知或响应直接丢弃。订阅先于初始快照，lag 或断链由有界快照收敛。所有消费者从同一合法增量或快照导出视图，关闭时同时撤回 Tool、Resource、Prompt 和 instructions。Hub、插件生命周期、CLI doctor、模型工具、Memory 扩展、子代理内联注册都经过这个边界。
- `/mcp` 的 transport、认证、expose 规则、租户可见性、审批和本地能力执行留在 Core。它继续只声明目前实现并授权的服务端方法。已显式暴露的外接 Tool 同样通过 Core 授权和当前 lease。已通过会话授权的 `tools/list` 和明确调用可以按白名单为可见的外接 Server 请求有界发现，纯本地目录读取及未授权请求保持被动。Tool 目录增删与 expose 变化从规范发布路径触发通知，以实际授权视图差异限定接收者。

- Declare bounded, versioned typed frames in a shared IPC crate. Correlate requests and responses, and identify each binding by its Core-issued owner, scope and provider/connection generations. Support connection lifecycle, health, typed discovery/invocation, snapshots, notifications, cancellation and stop. Reverse calls and slow connections can make progress independently.
- Keep manager-level management and observation behind a Core facade. Replace escaping concrete clients with typed bindings. Publish into the canonical Tool registry and enforce the same ownership checks for Resource and Prompt discovery and execution. Preserve identifiers, longest-prefix lookup, pagination, templates and protocol negotiation. External tools use the existing Tool kind. Resources, templates and prompts are Resources with distinct typed access operations. Reuse the existing provider contract.
- Preserve scopes for host, project plugin and inline subagent definitions. Discard obsolete observations. Subscribe before the first snapshot and resync after lag or disconnect. Withdraw tools, resources, prompts and instructions together. Route Hub, plugins, doctor, model tool use, memory extensions and subagents through the same boundary.
- Core serves inbound `/mcp` with its existing protocol support, authentication, exposure rules, visibility and approval. Calls to explicitly exposed outbound tools still require valid Core authorization and a current lease. Once the session is authorized, listing and calling can request bounded discovery for a visible outbound server selected by the allowlist. Local-only listing and unauthorized requests remain passive. Catalog and exposure changes drive list notifications from canonical publication. Notify a subscriber when its authorized view changes.

## 凭据、Sampling 与派发 / Credentials, sampling and dispatch

Core 按已授权的配置与连接代际解析 Vault 和 OAuth。Provider 仅接收该连接所需的具体凭据，生命周期结束后丢弃。刷新通过类型化反向请求绑定当前连接，现有 OAuth 浏览器流程、Vault 以及轮换仍由 Core 管理。Provider 使用受控继承环境，保留受支持的本机 stdio 配置解析、命令执行与现有泄露保护。HTTP、SSE 与预检复用现有连接/DNS 校验策略及错误分类。用户可见和结构化日志沿用脱敏，凭据字段禁止一般 debug 输出。

Sampling 在有明确 Core 回调的连接上于握手前声明。沿用现有的 Core Sampling Bridge 和宿主模型账户。Core 根据自身授予该连接的 Sampling 权限校验 provider/connection generation、连接、作用域和超时。共享连接或空闲时的合法回调也使用这个宿主账户，沿用宿主支出门禁、单次 4096 tokens 上限和既有的输入处理。Provider 请求不能指定模型账户或代用会话权限。未获授权的绑定拒绝回调。Core 的批准与 lease 校验须发生在派发前，停用、scope 撤销和换代都关闭新派发。结构化错误区分尚未派发、已知 MCP 结果和派发后结果未知。重连可恢复目录，模糊的 Tool 调用结果交还调用方。现有只读、并发和审批注解继续分别表达对应语义。

Core resolves Vault and OAuth for the authorized definition and connection generation. The provider receives only connection-specific material and discards it on retirement. Refresh is a typed reverse request anchored to that binding. Keep OAuth user interaction, storage and rotation in Core. Use controlled environment inheritance while preserving supported stdio resolution and secret filtering. Reuse connection safety, DNS enforcement and error classification for HTTP, SSE and preflight. Redact diagnostics and keep secrets out of general debug output.

Announce Sampling during handshake only for a connection with an authorized Core callback. Keep the existing host-scoped Sampling Bridge and model account. Core checks the binding’s Sampling authorization, generations, connection identity, scope and deadline. Valid shared or idle callbacks use the host account, host spend gate, 4096-token per-call ceiling and existing input handling. The provider cannot select an account or borrow a session’s authority. Reject callbacks for unauthorized bindings. Check authorization and lease validity before dispatch. Stop, revoke and replacement close admission. Structured errors distinguish pre-dispatch failure, a definitive MCP result and post-dispatch uncertainty. Reconnect restores discovery, with ambiguous tool results returned to the caller. Preserve the separate meanings of read-only, concurrency and approval annotations.

## 停止、故障与替换 / Stop, failure and replacement

启动复用可信安装解析、版本协商和并发启动合并。停止、退出、崩溃和替换走同一撤销链。关闭接纳与旧代 lease，撤回目录，通知会话关闭及取消反向请求，随后关闭 IPC 并等待进程树退出。超时升级到托管进程组或 Job 清理并确认退出。确认失败公开为故障，拒绝宣称已停机及重叠启动。重启时以新代清空连接和目录。先验证候选安装、兼容性与生命周期就绪；候选预检失败则保留在用版本。预检通过后先撤退旧代，再允许候选代承接连接。正常生命周期和崩溃都覆盖 stdio 后代及 HTTP/SSE 后台任务，连接断线时取消过期工作。进程独立负责运行资源回收，操作系统权限仍沿用受支持的安全策略。候选预检成功后持久化目标 revision，应用回执单独报告换代和就绪结果。若旧代退出后新代启动失败，保留目标 revision 并标记故障，管理员可显式恢复旧 revision。Provider 崩溃并确认进程树回收后，下一次合资格请求才可启动新代。活着的 Provider 内单连接仍可按既有健康与重连策略恢复。

Use verified install resolution, protocol negotiation and single-flight activation. Stop, shutdown, crash and replacement share retirement. Close admission and invalidate leases, withdraw the catalog, cancel sessions and callbacks, close IPC and await the managed tree. On timeout, terminate the managed group or Job and confirm exit. Unconfirmed cleanup surfaces as failure and blocks overlapping activation. A new generation starts with fresh connections and a fresh catalog. Validate a replacement executable and its compatibility before retiring the incumbent. After successful preflight the incumbent exits before the replacement can open external connections. Cover managed stdio descendants and HTTP/SSE tasks on both orderly and abnormal exit. Existing OS permission policy governs execution. Persist the desired revision after candidate preflight succeeds and report application and readiness separately. If the candidate fails to start after the incumbent exits, retain the desired revision and report failure. An administrator can select the previous revision explicitly. After confirmed crash cleanup, the next eligible demand can start a new generation. The existing health and reconnect policy still applies to individual connections inside a live provider.

## 评审后补全的默认行为 / Defaults chosen after review

沿用宿主级 Sampling、显式 Server 启动和经授权的入站发现。应用回执分别报告目标 revision 和实际就绪状态，换代故障由管理员显式选择恢复版本，崩溃确认回收后由后续需求启动。删除始终返回方法不存在的 CLI MCP 审批命令，保留实际审批入口。

The design keeps host-scoped Sampling and explicit server start, and permits authorized inbound discovery. Application receipts distinguish the desired revision from actual readiness. The administrator can select a recovery revision after a failed replacement. Confirmed crash cleanup leaves restart to later demand. Remove the CLI approval commands backed by method-not-found stubs and keep the working approval surface.

## 实施顺序与交付验证 / Implementation sequence and verification

1. 首先迁接协议值、安装校验、管理门面和现有运行入口。然后迁移传输与连接协调到独立 crate，把 Tool Bridge 及所有直接客户端消费者接到类型化绑定。建立真实启动、停止和换版入口后清理原地运行、孤立命令和过期兼容层。以 Gateway 正常构建的依赖图和实际链接验证 Provider 实现、SSE 专用依赖和 stdio 连接线程的迁移；独立消费的依赖继续按其入口验证。
2. 按现有发行范式接入开发 staging、签名或完整性验证、桌面包及发布工作流。检查 Linux、macOS 和 Windows 的构建、可信安装和正确进程结束。无法执行的系统级测试独立记录，避免把静态检查报告为实机通过。
3. 用生产入口、可丢弃 MCP Server 和受控 HTTP/SSE 固件验证冷启动零 Provider PID、并发授权首次发现、被动读取、作用域隔离、全部消费路径、通知修复、审批、OAuth、Sampling、崩溃、在途调用、连接和子进程回收、禁用后拒绝派发、热换代及配置迁移。沿用现有 `qa/mcp_face`、`qa/plugins` 和已适用的 Memory QA，按缺口补充回归。为冷态、活跃、停用三个阶段记录同机 Gateway 和进程树 PSS，报告实际差值。校对 `FEATURE_LOCATOR.md` 及相关参考文档后在隔离分支提交。

1. Connect shared values, verified installation, the Core facade and existing consumers first. Then move transports and connection coordination into a standalone crate. Wire the Tool Bridge and all concrete client consumers to typed bindings. Remove in-process runtime paths and orphaned verbs once production cutover works. Verify the Gateway build and link exclude the moved provider implementation and its exclusive transport dependencies.
2. Follow existing development staging, integrity verification and release packaging practices. Check Linux, macOS and Windows build, verified installation and process shutdown. Record unavailable platform runs separately from actual runtime evidence.
3. Drive production entry points using disposable stdio and controlled HTTP/SSE fixtures. Verify zero cold provider PIDs, concurrent authorized discovery, passive reads, scope isolation, real consumers, resync, approval, OAuth, Sampling, crash, inflight outcomes, tree cleanup, disable, replacement and config migration. Reuse existing inbound, plugin and Memory QA and add focused regression coverage where needed. Record same-host Gateway and process-tree PSS during cold, active and stopped phases. Reconcile `FEATURE_LOCATOR.md` and reference docs, then commit on the isolated branch.

实现者可决定具体 crate 模块、帧枚举名字、状态结构与测试夹具，约束由上述生产入口和可观测结果确定。 / The builder owns module placement, frame names, state data structures and fixture details within the behaviors and verification described above.
