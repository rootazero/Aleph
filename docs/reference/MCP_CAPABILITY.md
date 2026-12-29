# MCP Capability / MCP 能力

## 方向与来源 / Directions and sources

| 方向 / Direction | 来源、准入与协议 / Sources, admission and protocol |
| --- | --- |
| 入站 / Inbound `/mcp` | Gateway 的 MCP face 派生 `tools/list`，经同一 scoped 执行准入处理 `tools/call`。显式暴露且可见的 WASM Cold 声明允许被列出，获准调用时可装载。 / The Gateway MCP face derives `tools/list` and uses scoped execution admission for `tools/call`. An explicitly exposed, visible Cold WASM declaration can be listed and loaded on an admitted call. [MCP face](../../src/gateway/mcp_face/mod.rs) · [Loopback QA](../../qa/mcp_face/README.md) |
| 出站 / Outbound | Core manager 接收出站 Server 的代次目录，桥接 Tool 并发布可读资源。Provider 进程负责连接 I/O，Core 持有身份、授权和撤销。 / The Core manager accepts generation-bound server catalogs, bridges Tools, and publishes readable resources. The provider process owns connection I/O. Core owns identity, authorization and revocation. [Catalog publication](../../src/mcp/manager/provider_catalog.rs) · [Tool bridge](../../src/mcp/tool_bridge.rs) |

省略 `mcp_server.expose` 时使用固定的默认工具目录，其中不含 `code_worker_status`。已写入配置文件的列表按原内容生效，旧版本写入的默认列表也走此读取路径。调用 `code_worker_status` 仍须有获准的 Code turn。出站定义写盘失败时，Core 保留当前连接代次、Ready 目录及其租约。

Omitting `mcp_server.expose` uses the pinned default tool catalog, which excludes `code_worker_status`. A list already in the config file takes effect as written, including a default list saved by an earlier release. Invoking `code_worker_status` still requires an admitted Code turn. If persisting an outbound definition fails, Core retains the current connection generation, Ready catalog, and its leases.

- [默认暴露 / Default exposure](../../src/gateway/mcp_face/config.rs) · [出站定义替换 / Outbound definition replacement](../../src/mcp/manager/provider_management.rs)

## 运行边界 / Runtime boundary

Gateway 持有服务定义、项目与插件可见性、授权、Vault 凭据、Sampling 模型调用和 Capability Registry。出站连接由独立 `aleph-mcp-provider` 进程执行。Gateway 与 Provider 通过有上限的版本化私有 IPC 交换请求与目录。受信任的安装选择器、清单、摘要和进程握手共同约束加载。

Gateway owns server definitions, project and plugin visibility, authorization, Vault credentials, Sampling model calls, and the Capability Registry. The separate `aleph-mcp-provider` process runs outbound connections. Gateway and Provider exchange requests and catalogs over bounded, versioned private IPC. The runtime verifies the installation selector, manifest, digest, and process handshake before activation.

- [Core runtime](../../src/gateway/mcp_provider/mod.rs) · [Outbound engine](../../crates/aleph-mcp-provider/src/lib.rs) · [IPC contract](../../crates/aleph-mcp-provider-ipc/src/lib.rs)

## 采样的模型选择 / Model selection for sampling

[启动代码](../../src/bin/aleph-server/commands/start/mod.rs)先向 MCP 管理器安装 `serve_sampling`。[管理器](../../src/mcp/manager/provider_manager.rs)建连时检查回调是否存在，并通过 `sampling_enabled` 将结果交给 [Provider](../../crates/aleph-mcp-provider/src/binding.rs)。对端看到采样声明时，模型仍可能尚未就绪。

[模型初始化](../../src/bin/aleph-server/commands/start/builder/agent_init/mod.rs)通过 `register_sampling_resolver` 在 `CapabilitySlot` 中安装默认模型解析器。[采样桥](../../src/mcp/sampling_bridge.rs)为每个有效请求调用一次 `current()`。替换同名模型或切换默认项后，新请求使用当前实例。旧绑定在执行准入前失效时返回错误，已经准入的调用在原实例上完成。没有模型时拒绝请求。手动调用 `register_sampling_llm` 的宿主仍使用首次安装的固定实例。

At connection setup the MCP manager sets `sampling_enabled` from callback availability. An advertised callback can still reject a request when no model is available. Server initialization installs a default provider resolver in a `CapabilitySlot`. Each valid sampling request reads the default once. A new request follows a same-name replacement or default switch. A retired binding fails before admission, and an admitted call finishes on its original instance. Hosts using `register_sampling_llm` retain the first static provider.

## 启动和配置 / Activation and configuration

Gateway 启动时读取定义并登记被动资源 `mcp.runtime`。清单查询保持冷态。允许访问的首轮会在构造工具视图前按需尝试发现自动启动的服务。Plan 回合和访客回合跳过这一步。管理面可显式启动或停止 Provider。停止确认涵盖旧进程树的回收。`[mcp_provider].enabled = false` 可持久禁用，`provider_revision` 可选择已安装版本。省略此配置段时沿用旧 `[mcp].enabled`。每个服务的 `auto_start = false` 保留显式连接方式。

Gateway reads definitions and registers the passive `mcp.runtime` Resource at startup. Inventory queries leave it cold. Eligible turns attempt discovery of visible auto-start servers before building the tool view. Plan and guest turns skip this discovery step. Operators can start or stop the Provider explicitly. A stop receipt accounts for reaping the retired process tree. `[mcp_provider].enabled = false` persists disablement, and `provider_revision` selects an installed revision. Omitting the section preserves the legacy `[mcp].enabled` setting. A server with `auto_start = false` remains available for explicit start.

管理 RPC 为 `mcp_config.provider_status`、`mcp_config.provider_start` 和 `mcp_config.provider_stop`。共享 Panel 的 Extensions 页显示运行状态、启用开关、目标与实际版本以及错误。补丁、回退和重载验证候选安装后发出运行时变更。版本切换先收回旧代，再复核新进程握手。大小为 16 MiB 的 IPC 帧上限包含整份目录。

Admin RPCs are `mcp_config.provider_status`, `mcp_config.provider_start`, and `mcp_config.provider_stop`. The shared Panel Extensions view shows state, enablement, desired and actual revisions, and errors. Patch, rollback, and reload verify the candidate installation before submitting runtime changes. A revision switch retires the old generation before checking the candidate process handshake. The 16 MiB IPC frame limit applies to complete catalog snapshots.

首次合格请求共享同一轮启动。Core 只接受当前 generation 的目录发布。启动中退休的 generation 无法再发布 Ready，已进入 stdio 的进程树需要完成清理才能确认退休。生产验收从 Gateway 清单、回合与管理入口观察这些行为。

Concurrent eligible demand shares one startup. Core accepts catalog publication for the current generation. A generation retired during startup cannot publish Ready. Retirement acknowledgment accounts for cleanup of an admitted stdio process tree. Production verification observes these behaviors through Gateway inventory, turn, and management entry points.

- [Manager](../../src/mcp/manager/provider_manager.rs) · [Supervisor](../../src/gateway/mcp_provider/supervisor.rs) · [Provider validation](../../qa/mcp_provider/run.sh) · [Configuration patcher](../../src/config/patcher.rs) · [Extensions](../../interfaces/panel/modules/Extensions.tsx) · [Release layout](RELEASE.md)

Linux 为每个 stdio 进程树运行独立 guardian。Provider 进程组被强制终止时，guardian 继续回收后代。guardian 在启动子进程前落盘登记，确认全部后代退出后清除记录，并通过专用管道回执。Gateway 重启后仍能看到同一次开机中尚未确认回收的记录。有未完成记录时，Provider 保持故障状态。Windows 用 Job Object 约束进程树。macOS 接纳过 stdio 的 Provider 需要明确的清理回执才能确认停止。

On Linux, each stdio process tree has a separate guardian that can reap its descendants after a forced kill of the Provider process group. The guardian records admission on disk before spawning and clears the record after confirming descendant exit. It also sends the live receipt over a dedicated pipe. An outstanding record survives a Gateway restart within the same boot and prevents a new generation from starting. Windows contains the process tree in a Job Object. On macOS, a Provider that admitted stdio must acknowledge cleanup for Gateway to confirm a stop.

- [Linux guardian](../../crates/aleph-mcp-provider/src/transport/process/linux.rs) · [Gateway cleanup receipts](../../src/gateway/provider_process/guardian_linux.rs) · [Production QA](../../qa/mcp_provider/README.md)

## 出站工具验证

- [原有回归](../../qa/mcp_provider/run.sh)由 [drive.py](../../qa/mcp_provider/drive.py) 验证按需启动、目录与调用、停用回收和项目隔离。
- [PR 只读基线](../../qa/mcp_provider/baseline.py)在目录预热后比较[折叠与延迟发现](TOOL_SYSTEM.md#折叠与延迟发现)。搜索后停用 Provider，模型仍可见旧定义，实际派发返回 `tool not found`，服务未收到读取。见[构建、运行与重放](../../qa/mcp_provider/README.md#pr-检查只读基线)及[一期实测](../superpowers/runs/2026-12-22-agent-tool-phase-01.md)。

### 单个 PR 委托的只读边界

[QA 清单](CAPABILITY_SETTINGS.md#单个-pr-委托的隔离开关)单独登记本地 stdio 来源和假接收端。[登记逻辑](../../src/tasks/pr_delegation/registration.rs)绑定实例、版本、程序摘要与配置。同名替换不能继承原授权，已退役的实例不能复用。确认、读取和发送时，[Core](../../src/tasks/pr_delegation/identity.rs)复核本人、个人会话、智能体交接版本、来源账户、收件人及允许的位置。来源或目的地换代后须重新委托。原委托的详情可能隐藏，本人仍可查看状态及撤销未结束的委托。

[自动读取](../../src/tasks/pr_delegation/observe.rs)核对 Provider 修订、连接和目录。以[验收夹具](../../qa/mcp_provider/delegation.py)为例，工具策略授权 `checks__pr_checks`，目录条目为 `checks:pr_checks`，远端实际调用 `pr_checks`。参数限定为 `repository` 和 `pr`，契约不符或仍需交互确认时拒绝自动读取。

后台读取还要检查[扩展工具钩子](../../src/tools/scoped/dispatch.rs)。如果有调用前、调用后、调用失败、结果持久化或拒绝授权的钩子，Core 暂停委托，不在后台代跑这些钩子。钩子发布期间取不到读锁时也可能暂停，可在发布结束后重新预览并确认。启动时若未能取得钩子注册表，需要先恢复扩展服务并重启 Gateway。

返回值须为单个文本块里的 JSON。Core 校验账户、仓库、PR、提交及运行标识。`rate_limited` 携带 `retry_at`，无效结果不能触发提醒。命中后由[独立接收进程](../../src/tasks/pr_delegation/delivery.rs)接收固定字段，`accepted` 或 `rejected` 回执须匹配管道、委托、尝试、实例和位置。夹具不连接真实 GitHub，不订阅外部通知，也不向业务渠道投递。

[跨进程验收与重放](../../qa/mcp_provider/README.md#单个-pr-委托的跨进程验收)分别核对自动读取、用户主动直读、接收记录和模型请求。暂停或回退仍可按原权限主动查询。

## Panel settings / Panel 设置

共享 NSH Panel 的「设置 → MCP」按稳定服务 ID 展示持久定义、调用用量和 Capability 可用性。定义读写使用 `mcp_config.list`、`get`、`create`、`update` 和 `delete`，由 Core 执行管理员权限检查。`mcp:<id>` 的可用性使用 `capabilities.settings.list` 和 `capabilities.settings.set`。服务定义中的 `enabled` 字段沿用自动发现的含义。读取列表、详情和可用性保持冷态。

The shared NSH Panel lists persisted definitions, usage, and Capability availability by stable server ID under Settings → MCP. Definition reads and writes use the administrator-only `mcp_config.list`, `get`, `create`, `update`, and `delete` methods. The `mcp:<id>` availability controls use `capabilities.settings.list` and `capabilities.settings.set`. The definition field `enabled` retains its automatic-discovery meaning. Inventory, detail, and availability reads keep the provider cold.

编辑在 Core 中替换持久定义并保留旧用量。删除确认后的实际移除清理该服务的用量。Core 遮蔽读取结果中的凭据值，空白凭据字段保留原值。Core 在写入凭据前验证配置，配置写入失败时按本次凭据写入的身份回滚。新连接在本次写入或回滚完成后读取凭据。如果无法确认回滚，RPC 返回 `mcp_config_outcome_unknown`，Panel 提示刷新核对。

Core replaces the persisted definition on edit and preserves usage. Confirmed removal clears the server’s usage. Core redacts credential values from reads and treats a blank credential field as retaining its existing value. It validates the definition before storing credentials and uses the identity of the credential write to roll it back if the definition write fails. New connections read credentials after the write or rollback settles. If recovery cannot be confirmed, the RPC returns `mcp_config_outcome_unknown` and the Panel asks the operator to refresh.

- [Panel](../../interfaces/panel/shell/GatewayMcp.tsx) · [Definition RPCs](../../src/gateway/handlers/mcp_config.rs) · [Capability settings](CAPABILITY_SETTINGS.md) · [回放及性能实测 / Replay and measurements](../superpowers/runs/2026-12-05-nsh-panel-mcp-settings-verification.md)

## 目录、调用和退役 / Catalog, dispatch, and retirement

出站连接提交完整的目录版本，覆盖 Tools、Resources、Resource templates、Prompts 与 instructions。工具进入既有 Tool Registry，后三类可读取对象作为 Resource 进入 Capability 视图。项目、插件、Provider 代际和连接代际限制绑定的生命周期。目录更新、连接关闭和代际退役会撤销对应的旧绑定。Core 托管 OAuth 刷新和 Sampling 的授权与模型调用。断线后无法确认已派发调用的结果时，Core 将其标记为 outcome unknown，以防自动重放副作用。

Each outbound connection publishes complete catalog revisions for Tools, Resources, Resource templates, Prompts, and instructions. Tools use the existing Tool Registry. Resources, templates, and prompts appear as Resources in the Capability view. Project, plugin, Provider, and connection identity bound the lifetime of each binding. Catalog updates, disconnects, and generation retirement revoke the corresponding old bindings. Core owns OAuth refresh and the authorization and model call for Sampling. Loss of a dispatched operation's confirmed result surfaces as outcome unknown to prevent automatic replay of external effects.

[工具桥](../../src/mcp/tool_bridge.rs)从同一份就绪目录读取工具声明，并将该目录保存在[处理器](../../src/tools/handlers/mcp.rs)中。派发前，`McpBinding::request` 核对快照身份。完整目录更新后，即使只改了资源，旧处理器也会失效。工具桥重建处理器之前，调用可能暂时被拒绝。复用连接、工具名和输入模式都不能恢复旧处理器的权限。首次捕获前，普通 MCP 工具可以在原来源上绑定替代实现，但[投影](../../src/tools/adapters/mcp_adapter.rs)要求输入模式及其版本完全相同，调度与权限检查仍然生效。

The [tool bridge](../../src/mcp/tool_bridge.rs) reads declarations and builds [handlers](../../src/tools/handlers/mcp.rs) from one ready catalog. `McpBinding::request` checks snapshot identity before dispatch. A full catalog update, even one changing only resources, invalidates old handlers. Calls may be rejected until the bridge rebuilds them. Reusing a connection, tool name and schema cannot restore the old handler. Before first capture, an ordinary MCP [projection](../../src/tools/adapters/mcp_adapter.rs) may bind a replacement from the same source only with equal input schemas and schema versions. Scheduling and access checks still apply.

[Core](../../src/mcp/manager/provider_manager.rs) 在同一连接上按顺序提交目录请求和调用。一次目录请求发出后，必须确认本地目录与回执的版本一致，才能继续派发。本地队列拒绝快照请求时，原有派发状态保持不变。快照请求已入队但结果无法确认时，该连接暂停派发，直到下次成功同步。普通调用[入队](../../src/gateway/mcp_provider/client.rs)后立刻释放读锁，远程执行期间允许刷新目录。[Provider](../../crates/aleph-mcp-provider/src/runtime.rs) 在排队前保存已交给 Core 的版本，[执行前](../../crates/aleph-mcp-provider/src/binding.rs)对照当前目录。先匹配完整工具名，再尝试去掉一层服务器前缀。跨进程保护需要 Core 与 Provider 同时更新，不改变协议字段。

[Core](../../src/mcp/manager/provider_manager.rs) orders snapshot requests and calls on the same connection. Dispatch resumes after the local catalog matches the returned revision. Local queue rejection preserves the previous dispatch state. An enqueued snapshot with an uncertain outcome blocks dispatch until the next successful refresh. For ordinary calls, the read lock ends at [submission](../../src/gateway/mcp_provider/client.rs), so remote work can overlap further updates. The [Provider](../../crates/aleph-mcp-provider/src/runtime.rs) captures the revision issued to Core before scheduling and [checks it](../../crates/aleph-mcp-provider/src/binding.rs) against its live catalog before execution. Full tool names take precedence over names with one server prefix removed. Both processes need the update for this guarantee. Wire formats are unchanged.

目录在提交时构建 Resource、Template 和 Prompt 描述符，按完整 Capability ID 与 `OwnershipTree` 返回的注册令牌配对。`describe` 按已发布的顺序列出当前可见条目。`resolve` 在可见且活跃的连接内按完整 ID 查询。`validate_lease` 以发放 lease 的 `ConnectionKey` 找到对应连接，复验实时所有权并比较完整 lease。目录收到更新公告后，旧版本立即退出读取视图，直到新版本成功提交。连接退役时精确撤回对应令牌。

At catalog commit, Resource, template, and prompt descriptors are paired by full capability ID with registration tokens returned by `OwnershipTree`. `describe` lists currently visible entries in publication order. `resolve` looks up the full ID across visible live connections. `validate_lease` locates the issuing `ConnectionKey`, checks live ownership, and compares the full lease. An update announcement withdraws the old revision from reads until the new revision commits. Connection retirement revokes its exact tokens.

出站资源读取和提示词调用在派发前分别检查目录快照和条目准入。连接仍就绪时，撤销条目也会阻止新调用。具体资源按 Provider 实际接收的 URI 查找，匹配到具体资源后不能改走模板绕过撤销。模板本身可以包含服务器同名前缀。重复变量按展开值匹配，例如 `docs://host{/x*}{?x*}` 允许 `docs://host/a/b?x=a&x=b`，调换查询项顺序会被拒绝。已准入的请求持有条目凭证直到结束。

Outbound resource reads and prompt calls check both the catalog snapshot and item admission before dispatch. A revoked item blocks new calls even on a ready connection. Concrete resources use the URI delivered to the provider. A matching concrete resource takes precedence over templates even after revocation. A template may itself start with the server prefix. Repeated variables must agree across expansions. For example, `docs://host{/x*}{?x*}` accepts `docs://host/a/b?x=a&x=b` and rejects the reversed query order. Admitted requests retain their item grant until completion.

- [Dispatch and admission](../../src/mcp/manager/provider_binding.rs) · [Resource publication](../../src/mcp/manager/provider_resources.rs) · [Manager read path](../../src/mcp/manager/handle.rs) · [Verification](../superpowers/runs/2026-12-04-zahir-mcp-catalog-read-verification.md)

入站 `[mcp_server]` 和 `/mcp` 由 Gateway 持有，按既有身份、授权、可见性和明确的 expose 范围投影工具。出站 MCP 连接支持 stdio、Streamable HTTP 和 legacy SSE。插件内存扩展通过精确的服务所有权调用。子代理可以引用已登记且可见的 MCP 服务。内联命令需要与子运行及命令定义绑定的执行授权。当前子代理入口没有这种授权，遇到内联声明会提示改用已登记的引用。

Gateway hosts inbound `[mcp_server]` and `/mcp`, projecting tools through existing identity, authorization, visibility, and expose policy. Outbound MCP connections support stdio, Streamable HTTP, and legacy SSE. Plugin memory extensions call through their exact owned server binding. Subagents can reference visible, registered MCP servers. Inline commands require an execution grant bound to the child run and the command definition. The current spawn entry has no such grant and directs inline definitions to the registered-reference path.

插件声明的出站 Server 可以先冷挂载。读取来源目录或订阅 `/mcp` 的 SSE 保持冷态。授权客户端的 `tools/list` 可发现显式暴露并在其作用域内可见的 Server。停用插件撤回其 Tool。重新启用会冷挂载，后续发现才重新发布。SSE 比较同一授权会话的可见描述符，在变化时发送 `notifications/tools/list_changed`，客户端用 `tools/list` 取得新目录。

A plugin's outbound server can mount cold. Reading the source catalog or opening an inbound `/mcp` SSE subscription leaves it cold. An authorized client's `tools/list` can discover an explicitly exposed server visible in its scope. Disabling the plugin withdraws its tools. Re-enable mounts it cold, and subsequent discovery republishes them. SSE compares the visible descriptors for the same authorized session and emits `notifications/tools/list_changed` when they change. The client refreshes its catalog with `tools/list`.

- [Binding catalog](../../src/mcp/manager/provider_catalog.rs) · [Zahir façade](../../src/capability/zahir_facade.rs) · [Inbound MCP face](../../src/gateway/mcp_face/mod.rs) · [Design and gap analysis](../superpowers/specs/2026-12-02-mcp-capability-provider-design.md) · [Provider verification](../superpowers/runs/2026-12-02-mcp-capability-provider-verification.md) · [Cross-interface verification](../superpowers/runs/2026-12-10-plugin-tool-cross-interface.md)
