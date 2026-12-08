# Native Sandbox Capability design / 原生沙箱 Capability 设计

Baseline / 基线：Aleph `b0021e2e2e`，`refactor/native-sandbox-capability`。

## Intent and scope / 意图与范围

调用者需要知道当前 sandbox provider 能接收什么、已知哪些请求会被拒绝，以及一次原生执行给出了什么证据。用户选择先修契约，再分平台加固。用现有 `aleph/resources/sandbox`、Core owner、私有 provider IPC 和执行回执连起来，保留已有命令模式、配置和授权流程。阶段一修复发现、配置和执行状态之间的断层。阶段二复用三个原生后端，把独立验证确认的问题逐项修复。每项改动都要有可重跑的证据。

Consumers need to know which requests the current provider can accept, which known prerequisites will cause refusals, and what a native execution actually demonstrated. The chosen sequence is contract first, then platform hardening. Connect the existing resource, Core owner, private IPC and execution receipts. Preserve command modes, configuration and authorization. Fix confirmed platform issues in independently verifiable changes.

远程 worker、替换整个执行层、原生 installer/UI 功能及 Windows 新增 managed 能力不在此设计的交付面内。Windows managed 的现有前置门槛仍由其原生驱动执行。可用平台、配置和代码都无法证明的隔离属性一律保持未知。

Remote workers, wholesale execution-layer replacement, new installer or UI features, and enabling Windows managed execution are outside this design. The Windows native driver retains its managed-execution gate. Isolation properties without host or execution evidence are unknown.

## Approaches / 方案比较

| 方案 / Approach | 收益与代价 / Trade-off |
| --- | --- |
| **契约优先，已选 / Contract first, selected** | 生命周期与能力证据共用同一代际和授权路径，可先证明故障因果，再改平台实现。需验证新旧进程配对及扩展回执。 / Reuses lifecycle and authorization for generation-bound evidence and isolates platform changes. Requires compatibility and extended-receipt tests. |
| Windows 优先 / Windows first | 可先修隔离档位和回收证据，Linux 和 macOS 仍共享原有含糊状态。 / Addresses Windows execution evidence first and leaves discovery ambiguity on both other platforms for a later change. |
| 三端统一替换 / Replace all three together | 可以重画边界，但同时迁移授权、原生执行和进程清理，扩大回归面。 / Redraws the boundaries and couples authorization, native execution and cleanup migration. |

| 参考 / Reference | 可迁移的设计与本地差距 / Design to adopt and local gap |
| --- | --- |
| sandbox-runtime `0bbebed` | `src/sandbox/sandbox-manager.ts` 的依赖 errors/warnings 与实际包装分工。Aleph 用已有 typed 执行错误，并把已知阻塞放入查得到的代际状态。 / Separate blockers and warnings from actual wrapping. Use Aleph's existing typed errors and expose known blockers with generation evidence. |
| Codex `808f3345e9` | `codex-rs/sandboxing/src/manager.rs` 分开意图、后端选择和 native plan，Windows readiness 读取设置产物和已知条件。Aleph 复用原生 driver、安装信任和 owner，补齐证据语义。 / Separate intent, backend selection and native plan. Reuse Aleph driver, artifact trust and owner to fill the evidence gap. |
| claude-quickstarts `4a4224b` | `managed-agents/self-hosted-sandboxes/README.md` 分开宿主与会话隔离边界；`computer-use-best-practices` 的 Seatbelt 示例有明确平台边界。QA 对真实约束逐一作断言。 / Distinguish host and session isolation. Assert specific native constraints in QA. |

## Ownership and state / 权威与状态

- Core 的 `WorkspaceSandbox` 继续完成 workspace、策略、审批和执行授权。Sandbox owner 的同一把锁提供 `state`、`generation`、active revision 与预检结果的原子快照。Gateway、配置 patch 返回与投影诊断继续用现有状态类型。 / Core keeps workspace, policy and approval decisions. Publish lifecycle and evidence from the same owner snapshot. Gateway, configuration and projection reuse the existing status type.
- `Ready` 表示协议握手及配置已确认、该代可以接收请求。独立的可选 `native` 状态随当前 serving generation 发布，包含代际、稳定平台标识、按模式排列的预检结论。未启动、禁用、准入关闭、残余未知及未协商观测扩展的代际不发布 `native` 快照。候选探测代际 0 永不发布。 / `Ready` describes transport admission. Optional `native` reports per-mode preflight evidence for the serving generation. Omit it in cold, disabled, closed, residual and unnegotiated cases. Probe generation zero is never published.
- 每个已声明模式只有 `preconditions_checked`、`blocked` 或 `unknown` 三种预检结论。后端明确知道的缺项用稳定的理由码呈现。未执行检查与检查成功有区别。模式表中的缺席表示该二进制没有该模式。任何状态都不能替代实际 `Execute` 中针对本次计划的验证。 / Use `preconditions_checked`, `blocked` and `unknown` to distinguish completed checks, known blockers and missing evidence. An absent mode is undeclared by the binary. Actual per-plan validation remains mandatory.
- 每个模式可选的 `last_terminal` 仅记录当前代经 transport 验证的最近一份终态，以 Core 接收终态顺序更新。取子进程创建、已回收和类型化执行错误类别。按模式最多一条，始终从现有 `Finished` 路径提取。命令、环境变量、路径、PID、原始错误文本与执行输出留在已有调用边界。只有当前可准入代际的终态可以写入；停止、切换、失败时对外立即撤掉旧证据。 / Keep at most one sanitized provider terminal summary per mode, in Core receipt order. Read from the existing validated `Finished` path. Publish only spawn, reap and typed outcome class. An absent receipt means unobserved. Retirement and failure withdraw the snapshot immediately.
- `spawned` / `reaped` 说明现有执行链观察到的子进程生命周期。实际隔离档位只有原生创建/安装分支能作证，阶段二的 Linux 和 Windows 实际档位沿该次执行回执传递。仅记录 driver 声明或启动请求时设置档位会产生错误证明。 / Spawn and reap describe process lifecycle. Phase two may add actual enforcement evidence from the native launch or installation branch, bound to the same execution. A driver name or requested level alone is insufficient evidence.
- 保留 `capabilities.describe` 的 scope 和角色过滤。查询只取快照，不做文件系统检查、不创建 provider、不执行原生命令。不增加 RPC、sidecar 或独立缓存。 / Preserve `capabilities.describe` scope and role filtering. Reads are passive snapshots with no filesystem checks, provider startup or native command. Reuse the resource and owner.

## IPC and rollout / 私有 IPC 与升级

保留安装清单与 `PROTOCOL_VERSION = 1`。`install.sh` 和 `install.ps1` 会把已安装默认 revision 的 protocol 与传入版本精确比较。直接提升协议号会阻断现有安装上的常规升级。通过现有 sidecar 启动环境请求一个版本化、只增字段的观测扩展。Core 显式给子进程设置私有的扩展版本环境变量。新版 provider 只有收到明确请求时才在 `Hello` 回报该扩展，随后在 `Configured` 给出同一代际的预检回执。未开启时序列化仍是旧版形状，空字段必须省略。新版 Core 对旧版 `Hello` 走现有握手。扩展一旦声明，缺失或畸形报告拒绝握手。未知版本、未协商的报告、错代、错平台、缺项及重复模式拒绝。保留私有 IPC 的严格字段解码；扩展字段的合法性由连接状态校验。 / Keep manifest protocol 1. Both installers validate the incumbent against the incoming protocol, so a bump would interrupt existing upgrades. Request a versioned observation extension through the existing child-launch environment. A compatible provider opts in on `Hello` and then sends the generation-bound `Configured` report. Preserve the exact legacy message shape without negotiation. Once negotiated, reject missing, malformed or inconsistent receipts. Connection state validates the use of extension fields.

新旧 provider 使用同样的 launch 命令和安装目录约定。新 Core 显式请求扩展且接收旧 provider 的无扩展回执。旧 Core 启动新 provider 时没有请求，收到旧形状。跨代配对用 `b0021e2e2e` 实际构建的 Core/provider 和候选工件，分别验证旧+旧、新+旧、旧+新、新+新。测试安装目录使用现有受信 staging，每个真实 server 保留独立根。再在独立 QA 安装目录验证来自两版的 provider revision 同处一根并以原机制切换。跟随当前安装的摘要和权限校验规则。可选原生执行档位只在已协商的连接中进入 `Completion`。扩展变量不改变授权、配置、程序参数或目标进程环境。 / Exercise all four baseline/candidate Core and provider combinations using real artifacts and trusted staging. Verify same-root revision swaps separately. Preserve checksums, installation permissions and protocol matching. Enforcement evidence is valid only on negotiated connections. The launch preference carries no authorization and does not reach the executed command.

候选代际 0 保留握手、配置、停止并回收的探测契约。身份、协议、回执或清理验证失败时，保留 incumbent。若存在可服务的 incumbent，且候选报告其每个已声明模式都因当前固定配置而必然拒绝，也保留 incumbent，并在现有 apply 返回中提供原因。缺少观测、宿主可变条件或单个模式阻塞不足以拒绝切换。冷启动可以接受合法报告并呈现阻塞，由实际执行返回现有 typed 错误。探测不创建执行子进程。取消、输出 EOF、回收语义与 backpressure 保持原边界。 / Keep probe generation zero handshake-only and require stop and reap. Preserve a serving incumbent on handshake or cleanup failure, or when all candidate modes are known blocked by the fixed configuration. Unknown or mutable conditions and single-mode blockers remain diagnostic. A cold provider can report blockers while actual execution returns the usual typed refusal. Preserve cancellation, EOF, cleanup and backpressure rules.

## Implementation sequence / 实施顺序

| 单元 / Unit | 先复用的入口与验证 / Entry point and verification |
| --- | --- |
| 1. 连线 / Wire | `src/sandbox/provider/{mod,transport}.rs`、`crates/aleph-sandbox-provider*/`、`describe_sandbox`。在 provider `Configure` 后运行确定性、无子进程的前置检查；统一可复用判断，保留每次执行的强制校验。覆盖四种新旧配对、坏回执、代际切换、迟到终态、禁用与角色过滤。 / Reuse Configure, transport, owner and discovery. Run deterministic preflight without launching a child and keep admission checks. Prove compatibility, staleness, cleanup and authorization. |
| 2. Linux | `platform.rs`、`linux_preflight.rs` 和 bwrap driver。比较普通路径与 Fixed JSONL 的同源二进制选择，复用真正共有的可信文件检查。保留普通发行版安装位置，验证 Fixed JSONL 特有的更严格约束。真实验证默认 foreground、策略阻塞及拒绝时无进程、已启用 Fixed JSONL 的条件与收尾。实际 Landlock 档位必须来自装载结果。 / Share trust checks only where their contracts agree. Verify ordinary packaging, foreground execution, typed refusal without a child and the fixed-lane requirements. Report actual Landlock level only when delivered from its install step. |
| 3. macOS | Seatbelt driver 与现有包级 `qa/sandbox/release_lifecycle.py`。复用固定系统解释器与策略生成，用临时工作区检查允许读写、策略拒绝和子进程终止/回收，运行生产模式相同的命令管线。配置诊断复用 `SeatbeltDriver::check_sandbox_exec` 与现行策略编译。已确认的缺口是现有发现回执没有 Seatbelt 前置条件与本代终态，尚无复现的 Seatbelt 策略执行错误。 / Reuse the Seatbelt driver and installed QA. Verify policy outcomes and process completion on macOS using the production command path and disposable fixtures. |
| 4. Windows | 复用 `windows_init`、JobObject、`require_*` 和既有 packaged QA。把已存在兼容分支的实际隔离档位及明确失败写入同次回执。验证必需隔离失败不降级、普通命令回收及 Job 终止。默认行为或可接受最低隔离档位若需调整，在实际原生证据出来后单独确认。 / Reuse Windows init, Job Object, required-isolation flags and installed QA. Surface the observed tier from the actual branch. Verify configured strict refusal and normal process cleanup. A change to the default acceptance floor requires a separate decision supported by native evidence. |
| 5. 收尾 / Reconcile | 清理被共用判断或新回执替代的 Core/provider 通路，保留旧消息形状；核对 `FEATURE_LOCATOR.md` §3.7/3.8/3.15、`SANDBOX.md` 与安装说明。每个产品单元和最后双语验证记录在工作树内提交。 / Remove superseded logic, keep the legacy message shape, reconcile reference documentation and commit the verified units and bilingual results in the isolated worktree. |

阶段二在每个后端优先实现已复现且可加回归的修复。若某个原生档位无法可靠传输，返回 `unknown`；以该状态说明证据缺口。对外可见的配置最低约束按现有语义执行，不靠回执事后弥补。引入后端新权限、增加安装或宿主提权需分别评估。 / Fix reproducible platform defects first. An unobservable tier remains unknown. Existing required isolation must be enforced before target execution. New permissions, installation requirements or elevation require independent evaluation.

## Acceptance and measurements / 验收与测量

- 当前真实基线：Linux provider/IPC 测试 152 项通过；Linux 实际启动 `/usr/bin/true` 并回收，退出 0；不支持的 `deny_read_globs` 得到 `unsupported_policy`，`spawned=false`、`reaped=false`，两次 `Configured` 形状相同。macOS `x86_64-apple-darwin` 与 Windows `x86_64-pc-windows-gnu` 目标编译通过。本轮交叉编译仅覆盖目标平台的编译检查。 / Baseline records 152 Linux tests, successful spawn and reap, a typed no-spawn rejection with an identical configuration receipt, and successful Darwin/Windows cross-target checks. Native isolation acceptance is separate.
- 最低回归组合：用可信目录下的真实安装件完成 passive Gateway、首跑与重用、支持扩展和旧版切换、不兼容候选保留旧代、取消与回收、旧代回执隔离、非授权连接与成员的可见性、Linux 策略拒绝。macOS、Windows 使用现有发行矩阵的原生 QA 入口，分别记录原生约束和退出回执。原生主机或 CI 不可用时可以提交已通过独立验证的单元；受影响平台的原生验收保持待验证，阶段二不能宣称三端完成。对三端明确区分通过、失败、跳过。 / Check passive Gateway discovery, cold start and reuse, compatible and incompatible replacements, cancellation and cleanup, stale receipts, role/scope and Linux refusal. Use existing release-matrix QA on native macOS and Windows. If runners are inaccessible, verified units may be committed while affected native acceptance stays open. Record pass, fail and skipped separately.
- 测量先写明口径：同机同版本固定命令与配置、同编译 profile、同凭据/临时数据、基线与候选交替，各至少 5 组。分开测 Gateway 启动、冷态 `describe`、首次已授权启动、热态相同命令与确定性拒绝，报告中位数、离散度、配对倍率、失败率与 RPC/进程数。启动性能可复用 `qa/sandbox/gateway_startup.py`，执行链复用现有 IPC/包级 QA。 / Predefine workloads and use the same machine, profiles, policy and fixtures. Alternate baseline and candidate at least five times for each workload. Report median, spread, paired ratios, failures and RPC/process counts.
- 代码量按 `src/sandbox/`、`crates/aleph-sandbox-provider{,-ipc}/src/` 和触及的现有生产连线统计；测试、QA、文档单列。函数迁移不能抵消新增。100 倍目标按首次已授权真实 foreground 命令的端到端墙钟时间计算，冷态 `describe`、已热身命令和拒绝路径单列。减半目标按受影响范围的 Git 跟踪生产源码物理行数计算，以候选行数除以基线行数，新增生产连线纳入两版同一取集规则。两个目标分别报告实测。 / Evaluate the 100× target on end-to-end wall time for the first authorized native foreground command. Report other paths separately. Evaluate the 50% target using physical lines in tracked production source with the same scope for both trees, including touched production wiring.

已知文档漂移包括 `SANDBOX.md` 的 `NetworkPolicy::LoopbackPorts`、`SandboxCapabilities` 中 `max_memory_mb` 和 `timeout_secs` 漏项，以及 `FEATURE_LOCATOR.md` 的旧 PTY 入口。历史 `src/sandbox/platforms/common.rs` 锚点须明确标为历史，当前路径在 `crates/aleph-sandbox-provider/src/sandbox/platforms/common.rs`。核对 [路由 / routing](../../reference/SUBSYSTEM_ROUTING.md)、[红线 / redlines](../../reference/REDLINES.md)、[沙箱契约 / sandbox](../../reference/SANDBOX.md) 与 [功能索引 / feature locator](../../reference/FEATURE_LOCATOR.md)。

Known drift includes missing type members in the Sandbox reference and a retired PTY source path in the feature locator. Label historical shared drain paths and link the active source. Reconcile the current checkout and release behavior before documenting claims.
