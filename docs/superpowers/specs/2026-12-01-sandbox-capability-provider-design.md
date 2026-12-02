# Sandbox Capability provider design / Sandbox 能力提供者设计

## Goal / 目标

Aleph 启动时只装配 Sandbox 的 Core 契约、配置和授权入口。原生隔离实现由独立的本地 `aleph-sandbox-provider` 可执行文件承载，首次需要执行时才启动。管理员可以停用它或换用已安装的兼容修订。停用后，Core 继续服务其他能力，并能说明 Sandbox 的实际状态。

Aleph starts with the Sandbox contract, configuration and authorization in Core. A separate local `aleph-sandbox-provider` executable contains the native isolation implementation and starts on the first execution demand. Operators can disable it or select a compatible installed revision. Core keeps serving other capabilities and reports the observed Sandbox state.

验收覆盖普通执行、受控 Shell、Linux 固定 JSONL、浏览器伴随进程、Node 命令表和 `sandbox-debug`。文件工具的路径保护、PTY 的专用隔离服务继续由现有各自的入口执行。会话账本与审批保持现有权威，执行响应丢失后不会自动重放。

Acceptance covers foreground execution, controlled shell, Linux fixed JSONL, the browser companion, the Node command table, and `sandbox-debug`. File-tool path protection and the dedicated PTY boundary keep their own entry points. Sessions and approvals keep their current authorities. Losing an execution response never triggers automatic replay.

## Approaches / 方案

| Approach / 方案 | Trade-off / 取舍 |
| --- | --- |
| **Selected / 已选** · Core 编排与审批，独立 provider 原生执行 / Core orchestration and approvals, native execution in a provider | 原生执行代码离开主制品，Core 可沿用审批与审计。IPC 需要承载流、控制与回收证据。 / Moves native execution out of the main artifact and retains Core approvals and audit. IPC must carry streams, controls and cleanup evidence. |
| `WorkspaceSandbox` 编排一同迁出 / Move `WorkspaceSandbox` orchestration as well | Core 保留授权权威，provider 回调 Core 审批并同步必要的会话上下文。拆得更彻底，会扩大授权时序、取消和恢复协议。 / Further shrinks Core and adds approval callbacks and session context transfer, widening authorization, cancellation and recovery protocols. |

2026-12-01 选择第一种。先在现有生产调用中收敛执行边界，再切换传输和发行；两个步骤属于同一轮交付。

The operator selected the first approach on 2026-12-01. Converge the execution boundary in current production paths, then switch transport and distribution in the same delivery.

## Reference comparison / 参考项目对比

| Reference / 参考 | Mechanism / 机制 | Aleph design decision / Aleph 设计选择 |
| --- | --- | --- |
| Pi p2 · `apps/p2/src/runtime/worker.ts:761` | 宿主根据会话选择执行环境，创建与关闭成对。 / The host picks execution by conversation and pairs open with close. | 执行触发 provider 需求，prompt 和状态读取保持纯读。 / Execution drives provider demand. Prompt and status reads stay passive. |
| Chord · `packages/chord/src/host/object.ts:1327` | 替换期间封闭新调用，保留旧代并有界排空。 / Replacement blocks new calls and gives the old attempt a bounded drain. | `ProviderHandle` 隔离代次，已接单工作按其原代处理。 / `ProviderHandle` fences generations and admitted work keeps its original generation. |
| Cordis and cordis-rs · `packages/core/src/fiber.ts:581`, `crates/cordis-core/src/fiber/era.rs:282` | 依赖先撤销，等所有者完成清理再收敛后继。 / Releases dependencies before teardown and converges the successor after the retirement barrier. | 复用 Aleph 所有权与已确认回收边界。 / Use Aleph ownership and a confirmed cleanup barrier. |
| Pi Durable · `packages/durable/src/harness/harness.ts:249` | 持久会话与注入执行环境分开。 / Durable sessions and injected execution environments are separate. | 保留现有账本。断链报告结果未知，避免重放执行。 / Keep the current ledger. Report uncertain outcomes after disconnect and avoid execution replay. |
| DeepSeek Harness Cordis · `packages/bundle/base/cordis.patch.yml:250`, `vendor/cordis/src/fiber.ts:703` | 通过平台适配器实现隔离，按依赖代次重建。 / Platform adapters implement isolation and dependency epochs drive rebuilds. | Core 保留审批，应用原生限制的执行体随选定制品更换。 / Core retains approvals and the selected artifact supplies native enforcement. |

## Existing seams / 现有接缝

| Evidence / 证据 | Design consequence / 设计落点 |
| --- | --- |
| [Server composition](../../../src/bin/aleph-server/commands/start/mod.rs#L542), [Sandbox factory](../../../src/sandbox/factory.rs#L30) | 替换 boot 时创建的平台驱动。复用 Core 现有 hooks、审批和 workspace 组装。 / Replace native driver construction at boot. Reuse Core hooks, approvals and workspace composition. |
| [Core execution](../../../src/sandbox/workspace/mod.rs#L329), [managed spawn](../../../src/sandbox/workspace/mod.rs#L963), [driver contract](../../../src/sandbox/driver.rs#L42) | 保留共同准入与原生执行的顺序。同步平台检查与原生执行能力探测分离，执行面使用拥有型句柄。 / Preserve the ordering between shared admission and native execution. Separate synchronous policy checks from native capability probes and use owned execution handles. |
| [Linux fixed JSONL](../../../src/gateway/execution_engine/shell_effect.rs#L95), [browser launcher](../../../src/builtin_tools/browser_tools/companion/process.rs#L248) | 用明确的操作替换对 `WorkspaceSandbox` 的具体类型借用及浏览器对托管执行的借用。 / Replace concrete `WorkspaceSandbox` borrowing and browser managed-execution borrowing with explicit operations. |
| [Provider lifecycle](../../../src/capability/provider.rs#L54), [Terminal host](../../../src/gateway/pty/provider.rs#L227), [installed artifact resolver](../../../src/gateway/pty/provider_install.rs#L82) | 复用 generation、制品来源校验、子进程监督和变更通知模式，Sandbox 只有一个生命周期拥有者。 / Reuse generation, verified artifact selection, supervision and notifications. Sandbox has one lifecycle owner. |
| [Prompt projection](../../../src/orchestrator/harness_bridge/prompt_build.rs#L965), [shutdown composition](../../../src/bin/aleph-server/commands/start/builder/startup_resources.rs#L303) | Prompt 保持副作用为零。关停登记进统一的启动资源所有权结构。 / Prompt projection stays side-effect-free. Shutdown is registered with the startup resource owner. |

## Architecture and behavior / 架构与行为

### Core execution boundary / Core 执行边界

- Core 继续从实时会话和工作区推导身份、路径、权限、hook、限流和审批，保留出站网络策略及现有工作区与风险复核的顺序。只有通过这些检查的调用能提交执行计划。对于当前在 spawn 前复核的约束，保留相应时序和失败语义。 / Core continues deriving identity, paths, permissions, hooks, limits and approvals from the live session and workspace. It preserves the egress policy and existing sequencing of workspace and risk rechecks. Only admitted requests can submit execution plans. Constraints currently rechecked before spawning retain their timing and failure behavior.
- 私有、版本化的进程协议只接受受信 Core 提供的类型化执行计划。计划表达已批准的工作区、有效能力、命令与限制，不接受由工具或客户传入的原生 profile。provider 用计划和绑定在当前 generation 的平台配置生成原生 profile，并施加 OS 隔离。需要特权或无法落实的约束保留现有拒绝语义。 / The private, versioned process protocol accepts typed execution plans from its trusted Core parent. Plans carry the approved workspace, effective capabilities, command and limits. Raw native profiles are unavailable to tools and clients. The provider builds native profiles from plans and generation-bound platform config and applies OS isolation. Restrictions that require unavailable privilege or enforcement retain their refusal semantics.
- 先在现有调用中收敛契约，再迁移各平台的 sandbox 专用 profile、spawn 与回收实现。Core 可以保留文件工具使用的路径规则、策略数据与诊断投影。生产 `alephcore` 不依赖或链接原生 sandbox provider crate。共享规则只保留一个事实源。 / Converge contracts on current callers before moving OS-specific sandbox profiles, spawning and reaping. Core can retain path rules shared with file tools, policy data and diagnostics projection. Production `alephcore` neither depends on nor links the native provider crate. Shared rules have one source.

### Activation and replacement / 启动与替换

- Gateway、工具和 Runtime 使用同一个 Sandbox owner 与同一个 `ProviderHandle`。将声明注册到生产 `ProjectionHost` 使用的 `ProviderRegistry`，通过现有 Zahir 可见性规则发现身份与状态。可发现的稳定身份与 provider 实例 generation 分离。读状态和 prompt、无关命令、拒绝的调用均不触发启动。Sandbox 的启动入口是 Core 异步执行准入，现有同步 `activate` 不能启动 Sandbox。有效的执行请求进入 owner 后，首批并发需求共用一次启动。启动由 owner 持有，首个请求的取消不能制造半启动代。已启用但未启动时报告 `Cold`。 / Gateway, tools and Runtime use a single Sandbox owner and `ProviderHandle`. Register the declaration in the production `ProjectionHost`'s `ProviderRegistry` and apply existing Zahir visibility rules to identity and status. Discoverable identity is stable across generations. Status, prompt, unrelated commands and rejected calls do not trigger activation. Core's asynchronous execution admission is the entry point for Sandbox startup. The existing synchronous `activate` cannot start Sandbox. Concurrent admitted execution demands share one startup. The owner retains that startup across cancellation of its first caller. Enabled and unstarted is `Cold`.
- Core 使用相邻的已校验安装制品，先核对身份、协议、generation 和受支持的执行操作，再发布 `Ready` 并签发执行句柄。启动失败收回尝试中的进程并报告 `Failed`。普通执行、流操作和关闭只对所属 generation 有效。缺失、陈旧、拒绝和断链都转成明确的 Sandbox 错误，公开入口无宿主执行退路。 / Core selects a verified adjacent artifact and checks identity, protocol, generation and supported operations before publishing `Ready` and granting execution handles. Startup failures are reaped and reported as `Failed`. Execution, streaming controls and cleanup are bound to their generation. Absence, staleness, refusal and broken transport surface as Sandbox errors. Public entry points have no host execution fallback.
- `SandboxConfig.enabled` 和可选 `sandbox.provider_revision` 分别作为持久开关和已安装修订选择。通过现有经过授权的配置读写及 reload 路径管理，仅将这两个精确键接为 live apply。其余启动配置保持现有分类。状态从同一个 owner 投影到现有 Capability 与诊断读取面。管理员停用时先关闭准入，再通过现有取消机制请求取消并有界等待，确认回收后报告 `Disabled`。重新启用恢复 `Cold`，首次执行再启动。网关有序关停走同一回收契约，并封闭重启。 / Use `SandboxConfig.enabled` and optional `sandbox.provider_revision` for the persistent enable switch and installed-revision selection. Apply these two exact keys live via the existing authorized config and reload paths. Other boot configuration keeps its current classification. Project the same owner's state through existing Capability and diagnostics reads. Disable closes admission, requests cancellation via existing controls, and waits within a bound. It reports `Disabled` after confirmed cleanup. Re-enable returns to `Cold`, and the next execution starts the provider. Gateway shutdown uses the same cleanup contract and closes admission for subsequent starts.
- 更换修订先验证候选制品，再通过同一 owner 串行替换。已运行工作由旧代按流程结束或取消，旧代完成回收后才开放新代执行准入。当前 Core 进程内，缺少回收证据时保留失败状态和证据，并阻止后继申请复用尚未确认释放的资源。Core 意外退出由 provider 的父连接关闭处理和 OS 进程约束收尾。本轮验收覆盖这个收尾路径。跨 Core 进程寿命的独立恢复日志留作后续工作。失败的发布版本沿用现有制品选择与回退方式。 / Prevalidate a candidate artifact before serializing replacement through the same owner. Existing work finishes or is cancelled under its old generation. New admission opens only after old cleanup is confirmed. Within the lifetime of the current Core process, missing cleanup evidence stays observable as a failure and blocks admission that could reuse unconfirmed resources. On unexpected Core exit, parent-connection closure and OS containment drive cleanup. Acceptance exercises that path. A separate recovery journal across Core process lifetimes is future work. Release rollback uses the current artifact-selection mechanism.
- Node 与 `sandbox-debug` 从当前 CLI 已解析的 `Config` 读 Sandbox 选择，遵守 `--config` 与 Aleph 默认配置路径。独立 CLI 持有本地 owner 并负责退出清理。Gateway 负责运行时热更新，独立 CLI 在本次调用开始时读取配置快照。 / Node and `sandbox-debug` read Sandbox selection from the CLI's effective `Config`, honoring `--config` and Aleph's default path. Standalone CLI processes own and close their local owner. Gateway applies live changes, and each standalone invocation uses its startup configuration snapshot.

### Streaming and subprocess lifetime / 流与子进程寿命

普通执行沿用超时、退出状态、输出上限和拒绝诊断。受控 Shell 沿用 `process_registry` 的作业身份、游标、取消与回收契约。Linux 固定 JSONL 的 offer 保留当前的 fail-closed 判据，通过只读预检确认配置、cgroup 委派、固定工具和可信制品。预检无需启动 provider 或创建 cgroup，实际启动再次验证。保留输入写入与关闭、独立 stdout/stderr 和已登记作业的终态证据。浏览器伴随进程保留 stdio、就绪、停止、会话归属和退出等待语义，拥有的句柄不延长旧 provider 的准入窗口。

Foreground execution retains timeouts, exit status, output limits and denial reporting. Controlled shell retains `process_registry` job identity, cursors, cancellation and cleanup. The Linux fixed JSONL offer keeps its current fail-closed checks via a read-only preflight of configuration, cgroup delegation, the fixed tool and the trusted artifact. Preflight requires neither provider startup nor cgroup creation. The provider checks again at launch. It retains input writes and close, separate stdout and stderr, and registered terminal outcomes. The browser companion retains stdio, readiness, stop, session ownership and exit waiting. Owned handles do not prolong admission on a retired provider.

协议采用有界帧和有界队列。控制面可以在输出积压时取消或关闭。provider 失去父进程控制连接时停止接新请求并回收已拥有的进程，Core 失去连接时停止签发租约、请求回收并将未确认的效果报告为失败。控制连接由父子进程专用，子进程输出不得直写协议通道。

The protocol uses bounded frames and queues. Cancellation and closure remain available under output backpressure. A provider that loses its parent connection closes admission and cleans up its owned processes. Core stops issuing leases and reports effects whose cleanup remains unconfirmed as failures. The control connection is private to the parent and provider. Child output is carried as data.

系统停机先关新执行准入，保留旧代处理取消和等待的控制路由。由统一停机路径协调现有 bash 作业及浏览器 companion 的清理，然后等待 provider 停止并回收，最后关闭 Capability 投影。provider 控制连接保留至其作用域完成回收。 / System shutdown closes new execution admission while keeping old-generation cancel and wait controls available. Coordinate existing bash-job and browser-companion cleanup in the shared shutdown path, join the provider, and then close Capability projection. Keep the provider control connection alive through cleanup of its owned scope.

Linux 固定 JSONL 的工作区由 Core 打开并保持同一个目录文件描述符。通过私有 Unix 传输传递该描述符，由 provider 消费已批准的工作区对象。Linux 与 Windows 的内部 `sandbox-init` 子命令随原生实现迁入 provider，调用方继续使用该代已校验的可执行文件。 / Core opens and retains the directory descriptor pinned for Linux fixed JSONL. A private Unix transport passes the descriptor to the provider so it uses the approved workspace object. The internal Linux and Windows `sandbox-init` subcommands move with the native implementation into the provider, and launches continue using that generation's verified executable.

## Planning decisions / 计划阶段的细节

设计草案采用现有 `bundled` 选择与已安装修订目录、精确键热更新、异步执行触发启动，以及 Linux 目录描述符转交。实现计划应选定有界协议的帧格式、队列大小、请求标识、超时预算和按平台的可重复验证方式，并为这些值沿用已有 Sandbox 或 provider 契约。

The design proposes the current `bundled` selector and installed-revision layout, live apply for exact keys, activation through asynchronous execution, and descriptor transfer on Linux. The plan owns framing, queue sizes, request identity, timeout budgets and repeatable platform verification. Reuse present Sandbox and provider contracts for these values where they apply.

## Delivery order / 交付顺序

1. **连现有入口 / Connect callers.** 核对并迁移 `build_sandbox` 的 boot、Node、调试入口，以及 Gateway 固定 JSONL、浏览器托管执行、prompt 和正常 Sandbox 工具调用。用现有平台实现做行为对照。 / Migrate boot, Node and debug factory consumers as well as fixed JSONL, browser managed execution, prompt and normal Sandbox tools. Use the current drivers as the behavioral baseline.
2. **迁移原生执行 / Move native execution.** 接入私有 IPC、provider 可执行文件、装配与关停。复用现有制品校验、原生子进程约束和发行格式。清理改完后无消费者的启动直连、具体类型访问和重复兼容 wrapper。 / Wire private IPC, the executable, composition and shutdown. Reuse artifact verification, native child-process containment and distribution conventions. Remove superseded boot construction, concrete-type access and duplicate wrappers once their callers are migrated.
3. **发版路径与参考文档 / Distribution and reference docs.** 更新本地构建、NSH 包装、独立安装与校验清单及三平台 CI。校对 `FEATURE_LOCATOR.md`、`SANDBOX.md`、`PROCESS_MANAGEMENT.md`、`RELEASE.md` 和实际被改到的 Capability、配置参考段落。 / Update local builds, NSH packaging, standalone install and checksum manifests, and three-platform CI. Reconcile the relevant Capability and config references and `FEATURE_LOCATOR.md`, `SANDBOX.md`, `PROCESS_MANAGEMENT.md`, and `RELEASE.md` with the shipped paths.

## Acceptance evidence / 验收证据

| Check / 验证项 | Observable result / 可观察结果 |
| --- | --- |
| 冷启动 / Cold start | 已启用但无 provider 进程，prompt 和能力状态读取后仍保持 `Cold`。依赖树与主制品链接证据确认原生 Sandbox 已迁出。记录启动耗时和 Core 工作集作为测量结果。 / No provider process, and prompt and Capability reads leave it `Cold`. Dependency and linking evidence confirms that the native Sandbox moved out. Record startup time and Core working set as measurements. |
| 并发与故障 / Concurrency and failures | 并发首次调用只有一个子进程。验证禁用与启动、取消、provider 意外退出、Core 意外退出后的进程回收、旧代操作、兼容与不兼容替换、重复停用及退出残留。 / Concurrent first use creates one process. Exercise disable racing with start, cancellation, unexpected provider exit, process cleanup after unexpected Core exit, stale generation operations, compatible and incompatible replacement, repeated disable and cleanup residuals. |
| 生产行为 / Production behavior | 从注册的工具与 Gateway 入口验证普通执行、审批拒绝、超时、输出上限、现有隔离策略和能力状态可见性。验证 Linux JSONL 与浏览器托管进程的真实子进程链路。 / Exercise ordinary execution, approval refusal, timeouts, output bounds, current isolation policy and status from registered tools and Gateway. Verify native child-process paths for Linux JSONL and the browser companion. |
| 发行与回退 / Distribution and rollback | 在可用的原生运行环境验证本地/打包制品选择、首次执行和停用。按平台记录静态、CI 和真机证据，避免把任一层结果外推到其他层。 / Verify local and packaged artifact selection, first execution and disable in available native environments. Record static, CI and native evidence per platform. |
