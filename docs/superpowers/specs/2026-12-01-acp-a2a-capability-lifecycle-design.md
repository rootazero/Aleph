# ACP 冷恢复与 A2A 出站提供者 / ACP cold recovery and the A2A outbound provider

2026-12-01 · `refactor/acp-a2a-capability`

## 意图 / Intent

Agent、Runtime 和操作员可以在提供者未运行时发现能力。获准的调用按需唤醒提供者。停止释放子进程、连接和后台任务，替换使旧实例失去接单权限。Core 继续持有授权、会话身份、能力代际和 A2A 入站任务。首轮覆盖现有 ACP 出站和 A2A 出入站路径。新建 ACP 入站服务属于后续独立范围。

Agents, runtimes, and operators can discover capabilities while their providers are stopped. An admitted call may wake its provider. Stop releases subprocesses, connections, and background tasks. Replacement retires the old instance from admission. Core retains authorization, session identity, capability generations, and inbound A2A tasks. This slice covers the existing outbound ACP and inbound and outbound A2A paths. A new inbound ACP server is a separate project.

## 方案与选择 / Approaches and selection

| 方案 / Approach | 收益与成本 / Benefit and cost |
|---|---|
| 进程内按需激活 / In-process activation | 消除启动期连接工作，改动较小。A2A 出站实现仍编入 Core。 Removes eager connection work with a smaller change. The outbound implementation remains linked into Core. |
| **A2A 出站独立进程，已选 / Outbound A2A in a companion process, selected** | ACP 先恢复身份，A2A 出站实现和 HTTP 运行资源移入独立进程，入站仍由 Gateway 和 Core 承接。交付增加 IPC、进程监督和包分发。 ACP restores identity first. The companion owns outbound A2A implementation and HTTP resources. Gateway and Core retain inbound service. This adds IPC, supervision, and packaging work. |
| A2A 入站与出站协议均拆出 / Move both A2A protocol directions | 隔离更广，入站任务认领、流式回复和取消也要穿越 IPC。 Broadens isolation and moves inbound task claims, streaming replies, and cancellation across IPC. |

Pi p2 的终端宿主区分发现、首次启动和释放，Chord 将取消与持有关系绑定。Pi Durable 区分已落盘的身份和运行对象。Cordis 与 Cordis Rust 将替换、退役和清理收在同一个所有者下。DeepSeek Harness ACP 将新建、接回与连接释放分别处理。Aleph 对应采用现有 Capability 描述、所有权代际、ACP Manager、A2A CardRegistry 和终端提供者实现中可复用的生命周期及进程设施。

Pi p2 separates terminal discovery, first use, and release. Chord associates cancellation with the held resource. Pi Durable separates durable identity from live state. Cordis and Cordis Rust coordinate replacement, retirement, and cleanup under one owner. DeepSeek Harness ACP treats creation, resumption, and connection disposal as separate operations. Aleph maps these ideas to its capability descriptors, ownership generations, ACP manager, A2A card registry, and reusable terminal provider lifecycle and process facilities.

## Core 与提供者的契约 / Core and provider contract

| 责任 / Responsibility | 所有者 / Owner |
|---|---|
| ACP 适配器配置与会话关联，A2A peer 配置与卡片快照，能力发现、订阅、可见性、授权和代际检查 / ACP adapter settings and saved session associations, A2A peer settings and card snapshots, capability discovery, subscriptions, visibility, authorization, and generation checks | Core，复用 `AcpAdapterManager`、`CardRegistry`、`OwnershipTree` 与 Zahir / Core reuses those sources and Zahir. |
| ACP 本机命令、子进程与协议会话 / ACP local command, child process, and protocol session | 现有 ACP Manager 管理外部适配器及其会话 / The existing ACP manager owns external adapters and their sessions. |
| A2A 出站卡片请求、接口选择后的 HTTP 传输、客户端池、流式读取、轮询和远端取消 / Outbound card fetches, HTTP transport after interface selection, client pool, streaming reads, polling, and remote cancellation | A2A 提供者进程，接受 Core 已准入的类型化请求 / The A2A companion handles typed, admitted requests. |
| 入站 Agent Card、现有协议端点、身份验证、任务归属、流式订阅及 Agent 执行 / Inbound Agent Card, existing protocol endpoints, authentication, task ownership, streaming subscriptions, and agent execution | Gateway 处理协议 I/O，Core 通过现有 `TaskStore` 和 `AgentLoopBridge` 持有业务状态 / Gateway performs protocol I/O. Core owns state through the existing `TaskStore` and `AgentLoopBridge`. |

Core 以私有父子管道启动受信任的本地可执行文件。IPC 共享 Rust 消息类型，版本握手完成后实例才进入 Ready。请求、响应、取消和流式事件绑定同一代际以及请求 ID。以现有安装位置、进程退出保证和 IPC 实现作为复用起点。评估其公开接口后提取真正共用的部分。提供者通过私有 IPC 获取完成该调用所需的 peer 信息和凭据。现有目标地址限制、连接时校验、凭据转发限制、超时和流量上限随传输层迁移。

Core launches a trusted local executable over private parent-child pipes. A shared Rust wire contract governs IPC. A version handshake precedes readiness. Requests, replies, cancellation, and stream events share a generation and request ID. Existing install paths, process-exit guarantees, and IPC implementations guide reuse. Extract common pieces where their contracts fit. The worker receives the peer details and credentials needed for admitted operations over private IPC. Existing destination restrictions, connect-time checks, credential forwarding restrictions, timeouts, and traffic bounds move with the transport.

## ACP 冷恢复 / ACP cold recovery

1. 启动只索引已落盘的团队、适配器和会话关联，复用现有持久化格式和写入队列。列表为等待接回提供可区分的状态，RPC 和 Tool 的消费者同步处理它。Startup indexes saved team, adapter, and session associations through the existing persistence format and write queue. The list exposes a distinct state for a session awaiting attachment, and RPC and tool consumers handle it.
2. 通过现有 Manager 的会话键和准入校验接通 Tools 与 Teams。能独立发现和委派的 ACP 适配器接入 `Agent` Capability，现有会话控制工具继续调用同一 Manager。首次需要远端会话的操作在共享启动后以原 ID 执行 `session/load`。Tools and Teams use the manager's existing keys and admission checks. Discoverable and delegatable ACP adapters get Agent Capabilities. Existing session control tools call the same manager. The first session-dependent operation joins a shared start and issues `session/load` with the original ID.
3. 列表、取消和停止读取现有所有权状态。对冷会话执行这些操作不会创建子进程。接回失败保留原关联并返回操作错误，显式切换或新建仍由相应操作决定。关闭或配置变化与并发首次使用通过现有会话代际串行化。List, cancel, and stop use current ownership state without starting a cold subprocess. A failed attach retains the association and returns an operation error. Explicit switch or creation retains its existing semantics. Existing session generations serialize close and configuration changes against first use.

## A2A 激活、取消与替换 / A2A activation, cancellation, and replacement

1. Open the Gateway with configured peer descriptions from local configuration. `a2a_agents` list and Capability description/subscription can read them immediately. Explicit peer add or refresh and an admitted delegation may start the companion. The first outbound use refreshes the configured placeholder when protocol discovery is needed. Core applies results only to the same peer registration revision.

   Gateway 启动时从本地配置提供 peer 描述。`a2a_agents` 列表和 Capability 描述或订阅可立即读取。显式添加、刷新 peer，以及获准的委派均可启动出站进程。首次使用需要发现协议时才刷新占位卡片。Core 只向同一 peer 注册修订写回结果。
2. Reuse the existing A2A Agent Capability and final admission path. Check admission before activation and revalidate the peer binding and provider generation immediately before sending the call. One lifecycle owner coordinates concurrent starts, stop, and replacement. Represent progress through the existing provider lifecycle and Capability observations. A failed activation returns a bounded error and allows a later explicit request to retry.

   复用当前 A2A Agent Capability 与最终准入路径。激活前校验准入，发送前复验 peer 绑定和提供者代际。同一所有者协调并发启动、停止和替换，沿用提供者生命周期与 Capability 观测接口。冷启动失败在有界时间内返回错误，后续显式请求可重试。
3. Connect caller cancellation to the IPC request. If the companion can prove that the outbound request was never sent, finish with `NotSent`. If it may have been sent, keep reading for a short, bounded interval to obtain the remote task ID. When an ID is available, attempt protocol cancellation within the deadline. Report the remote terminal status when confirmed. If delivery or cancellation cannot be confirmed, return the existing `Unknown` delivery status with an error. The peer may still be running the task. The same rule applies to process death for submitted calls. Discard late results from retired generations or superseded peer registrations.

   将调用者取消关联到 IPC 请求。提供者能证明尚未发送远端请求时，以 `NotSent` 结束。请求可能已发送时，在短且有界的等待期内继续读取，以取得远端任务 ID。取得 ID 后在截止时间内尝试协议取消。收到确切回复时返回远端终态。无法确认送达或取消时，按现有错误形状返回 `Unknown`，远端任务可能仍在运行。子进程退出时也按该规则处理已提交的调用。丢弃已退役实例或已替换 peer 注册的晚到结果。

   Outbound request and remote task IDs live for one provider instance. On companion death or Gateway restart, affected calls end and later foreground requests can start a fresh instance. This release recovers service for new requests. An uncertain submission stays `Unknown`. ACP saved-session recovery and inbound A2A tasks follow their existing contracts.

   出站请求及远端任务 ID 的映射随实例存活。提供者退出或 Gateway 重启时受影响的调用结束，后续前台请求可启动新实例。本轮的恢复边界是新请求，结果不确定的提交保持 `Unknown`。ACP 已保存会话的恢复和 A2A 入站任务各自沿用现有契约。
4. Provide an operator-only stop through the existing management surface. Stop closes admission to the retiring instance, requests cancellation, waits within a bound, then reaps it. A later admitted foreground request can start a new instance. Background health monitoring starts only when the provider is active and the configured interval is positive. It stops with that instance and never wakes a stopped provider. Gateway shutdown drains owned A2A bridge runs before tearing down their Core dependencies, and reaps the outbound process and joins its watchers.

   通过现有管理面提供仅操作员可用的停止。停止先关闭旧实例的准入，发出取消并有界等待，然后回收进程。之后获准的前台请求可以启动新实例。周期健康探测仅在实例运行、配置间隔为正时运行，随实例停止，且不会唤醒已停实例。Gateway 停机时先收尾 A2A 入站 Bridge 所拥有的 run，再关闭其 Core 依赖，同时回收出站进程并等待观测任务退出。
5. Ship the companion at the same Aleph release version as Core, through the CLI/server and NSH Local package paths. A runtime replacement retires the old instance and starts a fresh generation of the installed companion on demand. Calls during the transition may receive a temporary unavailable result. Release upgrades and rollbacks use the existing paired package workflow. The handshake rejects an incompatible installation and a later admitted request may retry once the installation is repaired.

   提供者与 Core 按同一 Aleph 发版版本交付，覆盖 CLI/server 和 NSH Local 安装路径。运行时替换回收旧实例，按需从已安装的提供者启动新代际。切换中请求可能收到暂不可用。发版升级和回滚走现有整包工作流。握手会拒绝不兼容的安装，修复安装后获准的调用可以重试。

## Rust 调用兼容 / Rust caller compatibility

仓库内的生产出站调用均来自 Gateway 装配、内置工具和 A2A 模块。保留这些入口的参数与结果约定。当前公开的 `alephcore::a2a` 下的直接 HTTP 客户端随实现迁移到提供者所用的独立出站 crate，供需要直接调用的 Rust 使用者显式依赖。迁移说明记录受影响的导入路径。Core 只依赖出站协议和 IPC 契约，独立调用和伴随进程共享同一份 HTTP 实现。

The repository's production outbound callers are Gateway assembly, builtin tools, and A2A modules. Preserve their argument and result contracts. The direct HTTP client currently exposed below `alephcore::a2a` moves to the standalone outbound crate used by the companion. Rust callers that need it can depend on that crate directly. The migration notes list affected import paths. Core depends on outbound protocol and IPC contracts. The standalone and companion callers share one HTTP implementation.

## 施工顺序与验收 / Delivery and acceptance

1. Wire normal ACP entry points to cold restoration and A2A entry points to caller cancellation and shared lifecycle ownership. Validate behavior via the real startup, Tools, Teams, Capability, and Gateway paths. 接通生产入口的 ACP 冷恢复和 A2A 取消、所有权。经真实启动、Tools、Teams、Capability 与 Gateway 路径验证。
2. Move A2A outbound execution to the companion. Move test or standalone callers to the appropriate boundary, remove the replaced production direct-client path and startup refresh workers, and preserve v1.0, v0.3, and Aleph legacy wire behavior. 迁移出站执行划分，安置测试或独立调用方，清理被替代的生产直连和启动探测，维持 v1.0、v0.3、Aleph 旧版兼容行为。
3. Verify with subprocess and local protocol fixtures. Observe zero ACP adapter launches, zero A2A companion launches, and zero peer requests at a startup with saved ACP sessions and configured A2A peers. Exercise concurrent first use, exact session identity, stop versus first use, cancellation before and after the remote task ID arrives, unconfirmed cancellation, abnormal child exit with an uncertain submission, stale replies, and inbound task ownership, polling, and streaming. 用子进程与本地协议夹具验证。启动时配置好 ACP 会话与 A2A peers，观察 ACP 适配器启动、A2A 提供者启动和 peer 请求都为零。覆盖并发首次使用、原会话接回、停止与首次启动竞态、取得任务 ID 前后的取消、无法确认取消、提交结果不确定时的进程异常退出、晚到回复，以及入站任务归属、轮询和流式响应。
4. Check the Core dependency boundary and the CLI/server and NSH Local install and package paths for macOS, Linux, and Windows. Update `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/A2A.md`, and the ACP and release references touched by the final behavior. Commit on the isolated branch. 核对 Core 依赖边界及 macOS、Linux、Windows 三平台的 CLI/server 与 NSH Local 安装打包入口。校对 `FEATURE_LOCATOR.md`、`A2A.md` 以及实际受影响的 ACP 和发行参考文档，在隔离分支提交。

The implementation plan will choose exact crate and file placement, message and queue bounds, protocol version strategy, management command names, and test fixture layout after inspecting the reusable provider code. Platform verification records the checks actually run. 计划阶段在确认可复用提供者代码后，确定 crate 和文件落点、队列和消息边界、协议版本策略、管理命令名及验证夹具布局。平台验证记录实际执行的检查。
