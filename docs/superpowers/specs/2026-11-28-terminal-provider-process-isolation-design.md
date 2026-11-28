# 终端 Capability Provider 进程隔离设计 / Terminal Capability Provider Process Isolation

- **日期 / Date** 2026-11-28
- **工作分支 / Branch** `feat/capability-provider-lifecycle`
- **方向 / Direction** A · 终端先行 / Terminal first

## 目标 / Intent

Aleph Core 启动时可以发现终端能力而无需启动终端进程。首次获准打开终端时启动本机 Provider。管理员可在 Core 在线时停用或替换 Provider，Core 继续提供 Gateway 服务。终端 Tool、Gateway `pty.*` 和 Panel 依旧走同一调用与输出链路。进程隔离由生产制品的依赖关系和真实子进程验收共同证明。

Aleph Core discovers the terminal capability at boot without starting a terminal process. The first authorized request to open a terminal starts a local provider. Operators can disable or replace it while Core continues serving Gateway traffic. The terminal Tool, Gateway `pty.*`, and Panel retain their shared invocation and output paths. Production artifact dependencies and real process tests together establish isolation.

本切片交付一种需要按需启动并可独立退出的 Provider。后续飞书代表主动入站的生命周期，星云图代表可取消的计算任务。Sandbox、浏览器和 computer-use 后续从各自已有的 Bridge、worker、授权和发布入口核实迁移边界。首批跨边界的操作只有终端。会话仍为临时会话，替换会关闭现存终端。创建、输入和关闭均沿用用户或模型的显式请求，生命周期管理负责资源与错误反馈。

This slice delivers a provider that starts on demand and can exit independently. Feishu is a follow-up for active ingress, and the memory constellation graph is a follow-up for cancellable computation. Sandbox, browser, and computer use each need a separate review of their existing Bridge, worker, authorization, and release entry points. The boundary carries terminal operations in this slice. Sessions remain ephemeral and replacement closes existing terminals. Explicit user or model requests continue to drive creation, input, and close. Lifecycle management owns resources and error reporting.

## 参考映射 / Reference mapping

| 证据 / Evidence | 迁移取舍 / Adaptation |
| --- | --- |
| Pi Chord discovers metadata before it builds facets and reuses unchanged facets during rollout. | 复用 Aleph 描述符做冷态发现，候选实例通过握手才可切换。 Reuse Aleph descriptors for cold discovery and require a candidate handshake before cutover. `pi/packages/chord/src/node/plugins/discover.ts:1`, `pi/packages/chord/src/node/plugins/runtime.ts:102` |
| Pi p2 acquires workers on demand and bounds crash recovery. Pi Durable stores session data independently of the runtime projection. | 一次启动由共享的进行中状态承载。进程 epoch 只用于运行时隔离。原进程日志和会话事实仍由 Core 持有。 Share one in-flight start. Use process epochs for runtime fencing. Keep the process journal and session facts under Core ownership. `pi/apps/p2/src/hosts/session-workers.ts:108`, `pi/apps/p2/src/runtime/session-store.ts:1` |
| Cordis removes service registration with its owning effect and awaits registered cleanup. DeepSeek Harness composes local subprocess services through configuration. | Provider 持有 IPC、读取器和 OS 资源的清理责任。Core 用类型化契约控制授权和实例切换。 Bind cleanup of IPC, readers, and OS resources to the provider. Core uses a typed contract for authorization and instance cutover. `cordis/packages/core/src/fiber.ts:292`, `cordis/packages/core/src/reflect.ts:213`, `deepseek-harness/packages/subprocess/subprocess-local/src/index.ts:97` |
| Aleph already shares one terminal source between the Tool and `pty.*`. Its original native runtime is in Core. Aleph also has in-process `ProviderHandle` primitives and a Desktop Bridge supervisor. | 沿现有终端装配接入异步进程边界，优先复用 Provider 生命周期和 Bridge 中与桌面协议无关的机制。 Wire the process boundary through production terminal composition and reuse existing lifecycle and transport mechanisms where their ownership and contracts fit. [Terminal Runtime](../../reference/TERMINAL_RUNTIME.md) · [Capability inventory](../../reference/FEATURE_LOCATOR.md) |

选择 A 是因为同一生产入口可覆盖按需启动、双入口调用、实时订阅、停用和替换。方案 B 先迁飞书，可覆盖主动入站，首批需同时定义消息确认和切换交接。方案 C 先迁星云图，可通过不可变输入与可取消计算降低首批迁移面，持久连接和在途副作用留到下一切片。

Terminal first exercises lazy start, both production callers, live subscriptions, disable, and replacement. Feishu first would exercise active ingress and would also require delivery acknowledgment and cutover semantics in the first slice. Graph first would narrow the migration to immutable inputs and cancellable compute, leaving persistent connections and in-flight effects for the next slice.

## 所有权与边界 / Ownership and boundary

| Core | Terminal Provider |
| --- | --- |
| 唯一业务入口 `TerminalCapabilitySource`，绑定既有 Zahir 和 Gateway 注册。 The sole business entry point binds the existing Zahir and Gateway registrations. | 独立 Rust package 和可执行制品，支持同一发布目标矩阵。 A separate Rust package and executable for the same release targets. |
| 现有 `OwnershipTree`、终端 session 元数据及访问检查。负责 Tool/Gateway 的 actor 检查、授权、工作区与参数验证、会话配额、审计和进程日志。 Existing ownership, terminal session metadata, caller authorization, workspace and parameter validation, capacity policy, audit, and process journal. | 原生 PTY、子进程及其包含机制、读写任务、唯一 VT 状态、屏幕和历史行。 Native PTYs, subprocesses and their containment, I/O tasks, and the single VT state for screen and history. |
| 现有 Gateway 订阅授权及事件投递，校验 session ID 和当前 generation 后发布 `pty.screen`、退出与重同步信号。 Existing Gateway subscription authorization and event delivery. Verify session and generation before forwarding screen, exit, and resync signals. | 按 session ID 持有 OS 句柄和 VT 执行状态，由 Core 发放和终止此地址空间的请求。 Hold OS handles and VT execution state by Core-assigned session ID. |

从 `TerminalCapabilitySource` 的装配迁移，先梳理 `PtyManager` 的策略与执行分界。Core 保留已有会话 owner 记录并用同一代际关联调用、响应、事件和审计。Provider 内的句柄表只用于寻址。沿用 `jail` 的工作区校验和当前 shell、尺寸、滚动历史、进程日志及容量规则。原生 `PtySession` 和 VT 执行从 Core 移到 Provider，原生启动时的 home 处理随之迁移。切换完成后删除原进程内调用分支以及 `alephcore` 的 `portable-pty` 和仅终端使用的执行依赖。逐项通过依赖树和 production call sites 核实删除范围。

Start from `TerminalCapabilitySource` composition and separate policy from native execution in the existing `PtyManager`. Core retains session ownership and ties calls, responses, events, and audit to the same generation. The provider's handle table serves addressing. Preserve workspace jail checks, shell behavior, dimensions, scrollback, process journal, and capacity rules. Move native `PtySession` and VT execution together, including spawn-time home handling. After cutover remove the in-process execution branch, the `alephcore` dependency on `portable-pty`, and other execution dependencies used solely by terminal. Confirm removal through the Cargo graph and production call sites.

### 进程与协议 / Process and protocol

- 由 Core 启动受信任的本机可执行文件，传入专用匿名管道。沿用能独立复用的 Bridge framing 或进程管理组件。终端协议放在双方共享的类型定义中，沿用公共 `Pty*` 的尺寸、快照和历史类型。线上消息具有固定版本、方向、请求 ID、generation 和适用时的 session ID。握手确认版本、实例身份和预期功能，凭证与 actor 权限留在 Core。日志与协议流分离。

  Core launches a trusted local executable and passes private anonymous pipes. Reuse Bridge framing or process management components with compatible ownership. Share Rust protocol definitions and reuse public `Pty*` dimensions, snapshots, and history types. Messages carry a protocol version, direction, request ID, generation, and session ID where applicable. The handshake checks compatibility, instance identity, and required functionality. Credentials and actor authority stay in Core. Keep logs off the protocol stream.
- Provider 从清空后的启动环境开始，由 Core 仅提供运行平台与普通 shell 所需的基础变量，例如 `PATH`、账户主目录、临时目录、语言区域和平台 shell 选择。Core 进程环境里的模型、Gateway 及其他服务凭证不会自动进入 Provider 或其 shell。既有请求的显式 `env` 仍按当前授权和校验传给目标 shell，正常 shell 启动文件仍由 shell 执行。为依赖额外父环境变量的调用者记录迁移方式，并用合成凭证验证隔离。

  Start the provider with a cleared environment and pass only the baseline platform and shell variables, such as `PATH`, the account home, temporary directories, locale, and platform shell selection. Model, Gateway, and other service credentials from Core's process environment are never implicitly inherited by the provider or its shells. Existing explicit request `env` values still reach the target shell subject to current authorization and validation. Shells still load their normal startup files. Document migration for callers relying on additional inherited variables and test the boundary with synthetic credentials.
- 公共 Tool、`pty.*` 方法、输入输出、owner 语义和 Gateway topic 继续兼容现有调用者。内部协议区分创建、输入、resize、snapshot/history、close、退出和停止。包长在分配前校验，队列和每个实例的在途请求数有上限。单 session 的变更有序，不同 session 可并发。拥塞时屏幕可以合并或触发既有重同步语义，退出、控制与响应需保留送达路径。

  Preserve public Tool and `pty.*` methods, fields, ownership semantics, and Gateway topics. The internal protocol distinguishes create, input, resize, snapshot/history, close, exit, and stop. Check frame lengths before allocation and bound queues and pending requests per instance. Order mutations per session and allow different sessions to progress concurrently. Screen congestion may coalesce updates or require the existing resync. Control, exit, and response traffic retain a delivery path.
- 传输关闭后，已发送且结果无法确认的变更返回明确的失败。禁止自动重放 `spawn`、输入和其他已发送变更。尚未提交的请求可取消。Core 只有在仍持有当前 Ready generation 时才发布结果。既有输出订阅通过重同步恢复可见状态，旧会话不会被新进程接管。

  When transport closes, report submitted mutations with indeterminate results explicitly. Never replay spawn, input, or other submitted mutations automatically. Requests can be cancelled before submission. Core publishes results only while it still holds the current Ready generation. Subscribers resync through the existing output path, and a new process does not inherit old sessions.

## 生命周期 / Lifecycle

1. **发现与启用 / Discover and enable.** `Config::policies.terminal.enabled` 仍是唯一启用意图。`disabled`、`enabled but cold`、`starting`、`ready`、`stopping` 和 `failed` 描述配置与运行结果。优先复用 `ProviderHandle` 以及真实 lease/readiness 判断，用异步所有者承载启动和停止工作。描述符可从静态元数据读取。工具与 Gateway 的授权/可见性继续走现有入口。启用会让后续请求获准进入冷启动，list、打开 Panel 页面、订阅及对未知 session 的操作保持无进程活动。

   `Config::policies.terminal.enabled` remains the sole enabled intent. Disabled, enabled but cold, starting, ready, stopping, and failed describe effective state. Reuse `ProviderHandle` and existing lease/readiness checks with an async owner for startup and teardown. Descriptors come from static metadata. Tool and Gateway authorization and visibility stay at their existing entry points. Enable admits later lazy startup. List, Panel route entry, subscription, and operations on unknown sessions keep the provider cold.
2. **首次启动 / First start.** 获准且已验证的 `spawn` 申请一次共享启动，等握手后提交 Ready generation，再创建终端。并发请求等待同一次启动。等待者取消不会遗失启动进程所有权。失败清理退出并向等待者返回可观察结果。崩溃后无自动后台重启循环。清理已确认完成后，下一次获准的显式 `spawn` 或管理侧显式 reload 可发起一次新握手。没有活会话时允许进程保持运行至停用、替换或 Core 退出。

   A validated and authorized `spawn` requests one shared start, waits for the handshake and Ready generation, then creates the terminal. Concurrent callers join that start. Cancellation of a waiter leaves process ownership intact. Failed starts are cleaned up and return an observable result to waiters. A crash triggers no background restart loop. Once cleanup is verified, a later authorized explicit spawn or management reload can request another handshake. An empty provider may remain warm until disable, replacement, or Core shutdown.
3. **停止 / Stop.** 先撤销代际及新调用许可，再关闭或取消在途工作，关闭终端与 IPC 并等待读取器和进程退出。超时进入有界 OS 强制收尾。`config.patch`、显式 `config.reload`、已有回滚和 daemon shutdown 统一到同一所有者。现有 live-apply 等待预算到期可以返回 non-live，后台所有者继续持有清理责任。只有实际回收确认后才报告停用成功。失败保留可重试的清理状态，不能被 re-enable 覆盖。

   Revoke the generation and admission first, then settle or cancel pending work, close terminals and IPC, and await readers and process exit. Escalate to bounded OS cleanup on timeout. Existing config patch, explicit reload, rollback, and daemon shutdown converge on the same owner. The existing live-apply wait budget may return non-live while background cleanup remains owned. Report successful disable after verified reclamation. Retain cleanup failures for retry across re-enable.
4. **替换 / Replace.** 缺省版本来自本次安装。管理员通过现有配置及显式 `config.reload` 选择同平台、由 Aleph 发布流程生成并安装到可信目录的版本 ID。首版支持并排安装此类官方 Provider 版本。部署侧沿用该分发路径的验签或已获管理员信任的安装来源，并记录制品摘要。Core 验证安装元数据、制品摘要、可信目录实际落点和权限，之后再校验运行协议。版本 ID 不允许任意路径。启用且正在运行时先预检候选，期间现用实例继续工作。预检失败回收候选，现用实例、会话和 generation 保留，报告 non-live。预检成功后冻结 admission、撤销旧 generation 并回收旧进程，再发布候选为 Ready。旧进程清理未确认则回收候选并保留 Stop 失败证据。冷态更新只验证安装元数据，首次 spawn 时握手。

   Default to the installed version. Operators use existing configuration and explicit `config.reload` to select a matching-platform revision built by the Aleph release workflow and installed in the trusted directory. The first release supports side-by-side installation of these official provider revisions. Deployment uses signature verification or the administrator-trusted install source for its existing distribution path and records the artifact digest. Core validates installed metadata, digest, resolved location, and install permissions before the runtime handshake. A revision ID cannot supply an arbitrary path. While running, preflight the candidate while the incumbent keeps serving. On failure, reap the candidate, retain incumbent sessions and generation, and report non-live. On success, freeze admission, revoke the old generation, and reap the incumbent before publishing the candidate as Ready. If incumbent cleanup is unconfirmed, reap the candidate and retain stop failure evidence. A cold update validates installation metadata, with an active handshake on first spawn.

停用、启动与切换由同一序列化运行时协调，长时间握手和 OS 等待异步完成。停用能在候选预检时立即撤销新调用许可并收尾两个实例。运行时持有 desired 与 active revision，配置更新失败时暴露二者差异。冷启动按配置的版本尝试一次，缺包或握手失败可由管理员显式恢复，避免静默降级。

One serialized lifecycle owner coordinates start, stop, and replacement while handshake and OS waits run asynchronously. Disable closes admission immediately during candidate preflight and cleans up both instances. The runtime tracks desired and active revisions and exposes divergence when application fails. Cold start attempts the configured revision once. Operators can explicitly recover from missing artifacts and handshake failures.

已连接的 Panel 必须即时获知会话失效，即使终端无输出。当停用、成功替换或 Provider 异常退出使会话不可达时，Core 从已撤销代际的会话记录发布归属受限的 `pty.exit` 生命周期通知，并保留现有前端合同。订阅端使用该通知收起对应标签页，无需等待重连。同一会话只发布一次有效失效通知。原生 Provider 的迟到 `pty.exit` 和屏幕帧仍按旧代际丢弃。进程日志单独记录可证实的退出事实或结果不明状态。

A connected Panel must learn when a session becomes invalid, even when the terminal is quiet. When disable, successful replacement, or provider failure makes a session unavailable, Core uses the revoked generation's session records to emit an ownership-filtered lifecycle notification through the existing `pty.exit` contract. The existing subscription closes the affected tab without waiting for a reconnect. Emit one effective invalidation per session. Late provider exits and screen frames still fail the old-generation check. The process journal independently records verified exits or an indeterminate outcome.

### OS 退出保证 / OS exit guarantee

验证停用、Core 异常退出，以及 Provider 执行进程被强杀时，受管终端和普通前后台作业都被回收。Windows 使用可验证的 Job Object，确保终端进程创建与作业包含之间没有逃逸窗口。Unix 按平台选择独立于 Provider 执行进程的清理所有者，在用户命令执行前登记可安全识别的 PTY session，覆盖 shell 的普通前后台进程组。Core 所持管道关闭和 Provider 异常退出均触发清理。必要的清理进程随首次激活启动，保持对前后台终端作业的可验证所有权。Unix 任意主动脱离受管 session 的程序属于系统沙箱范围，终端沿用原有权限模型。无法确认退出时保留失败状态。已有 `ManagedProcess` 单 PID 语义不足以证明终端退出，复用须覆盖上述所有权要求。

Verify reclamation of managed terminals and ordinary foreground and background jobs on disable, unexpected Core exit, and a forcibly killed provider execution process. On Windows use a verifiable Job Object with no gap between terminal process creation and containment. On Unix choose a cleanup owner that survives loss of the provider execution process. Register an identity-safe PTY session before user commands run and cover ordinary foreground and background process groups. Closing the Core-owned pipe and unexpected provider exit both trigger cleanup. Start any required cleanup process with first activation and give it verifiable ownership of terminal jobs. Unix programs that deliberately leave the managed session are a sandbox concern. The terminal keeps its existing privilege model. Retain a failure state if exit cannot be confirmed. Reuse of `ManagedProcess` requires these ownership guarantees, since its current single-PID semantics cannot establish terminal teardown.

## 交付次序 / Delivery sequence

1. 接通现有终端 Tool、Gateway、Zahir、配置和所有权到同一生命周期。列出其契约和全部调用/事件入口，分清静态发现与 Ready。 Wire current Tool, Gateway, Zahir, config, and ownership to one lifecycle. Inventory the contracts, call and event entry points, and separate discovery from readiness.
2. 共享内部协议，迁移原生执行，接入有界异步启动、请求、发布、停用和替换。同步接入现有 server 与 NSH Local 制品的生产打包。Remote 由所连接的 Gateway 运行其本机 Provider。 Share the internal protocol, move native execution, and wire bounded async start, requests, publication, disable, and replacement. Package the companion through production server and NSH Local paths. Remote uses the provider at the connected Gateway.
3. 删除旧原生实现和重复接线，验证当前 Tool、`pty.*`、Panel 和管理入口的行为。更新 `FEATURE_LOCATOR.md`、`TERMINAL_RUNTIME.md` 和确有变更的打包参考文档，记录可复验的进程和发布制品证据。 Remove superseded native execution and duplicate wiring. Verify current Tool, `pty.*`, Panel, and management entry points. Update `FEATURE_LOCATOR.md`, `TERMINAL_RUNTIME.md`, and affected packaging references with reproducible process and artifact evidence.

## 验收 / Acceptance

- 真正启动构建后的 Core。分别验证禁用和启用冷态的发现、list 和订阅，均无 Provider 进程。用生产依赖树和制品检查证明 Core 不链接原生 PTY 路径。记录 idle、首次调用、停用后的 Core/Provider PID 与内存观测。

  Boot the built Core. Verify discovery, list, and subscriptions while disabled and enabled but cold, with no provider process. Inspect the production dependency graph and artifacts for the native PTY boundary. Record Core and provider process IDs and memory at idle, first use, and after disable.
- 两入口并发首用只启动一个执行实例，按平台记录该实例和所需的清理进程。经真实 Gateway/Panel 验证输入、resize、attach、历史、订阅重同步和 close，核对 owner 隔离、进程日志与终端输出。用合成凭证验证 Core 私有环境不会隐式继承，同时验证平台默认 shell 和请求中的显式 `env`。

  Concurrent first use from both entry points starts one execution instance. Record its process and any processes required for cleanup per platform. Exercise input, resize, attach, history, subscription resync, and close through the real Gateway and Panel. Verify owner isolation, process journal, and terminal output. Use synthetic credentials to verify that Core's private environment is excluded, and exercise the default shell and explicit request `env`.
- 故障注入覆盖握手不兼容、强杀 Provider、已发送请求的结果不明、带前后台终端进程的 disable、启动/替换与 disable 竞争、已排队的旧代际事件。验证替换预检失败后旧会话可用，成功替换后 PID 和代际变化，Core 始终在线。用两位不同 owner 的订阅验证安静终端失效后仅对应 Panel 主动收起标签页。

  Inject incompatible handshake, a forcibly killed provider, an indeterminate submitted request, disable with foreground and background jobs, disable racing start or replacement, and queued stale-generation events. Verify a failed preflight preserves old sessions, successful replacement changes process and generation, and Core stays online. Subscribe as two different owners and verify that invalidation closes the quiet terminal tab only for its owner.
- 验证 Windows 与 Unix 平台的包含、Provider 强杀和 Core 异常退出路径，以及 CLI/server 与 NSH Local 实际打包、安装和解析 Provider。用两个已安装的不同版本验证在线替换和恢复，覆盖错误摘要或不兼容版本。分开记录本机实跑、CI 实跑与仅编译的平台，按现有发布门禁升级结论。

  Verify containment, forced provider death, and unexpected Core exit on Windows and Unix, and provider packaging, installation, and resolution in CLI/server and NSH Local builds. Exercise live replacement and recovery with two installed revisions and cover digest and compatibility rejection. Distinguish local execution, CI execution, and compile-only platforms under existing release gates.

在实现计划中确定代码落点、IPC 编码、队列与超时具体参数、可信安装目录映射及所需平台 API。优先复用已有类型和进程管理代码，结合真实 Gateway 和进程时序验证上限。Provider 通用异步抽象只提取当前终端与既有组件实际能共享的部分。

The implementation plan will specify file placement, IPC encoding, queue sizes and deadlines, trusted install directory mapping, and platform APIs. Reuse existing types and process-management code where their contracts fit, and validate bounds with real Gateway traffic and process timing. Extract only asynchronous provider machinery demonstrably shared with existing components.
