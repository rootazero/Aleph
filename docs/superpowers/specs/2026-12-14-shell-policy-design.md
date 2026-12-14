# Shell 交互、入口权限与本机授权 / Shell interaction, ingress policy and native consent

2026-12-14 · 设计待确认 / Proposed design · Aleph `c1253ed882`

## 目标 / Intent

用户在本机桌面或配对 Web Panel 发起任务后，Agent 能在同一个作业中等结果、读增量、回答普通问题。需要系统权限或 GitHub 登录时，Agent 发起对应动作，执行机器上的操作员直接与系统或浏览器交互。Core 核验结果后让模型继续。用户不必复制命令，也不向模型交付秘密。

An agent can wait, follow output and answer ordinary prompts in the same job from the local desktop or paired Web Panel. The agent initiates privileged work or GitHub login. The operator uses the execution host's native UI or browser. Core verifies the outcome before the model continues. The user need not relay commands or secrets.

**用户已选 / User decisions**

- 保留受控输入。AI 需要普通文本交互时必须显式申请独立终端。只有受信执行方声明当前程序和阶段可写，Core 才允许申请写入。每次都复验。 / Keep typed input. The agent explicitly requests a separate interactive terminal. Core accepts a write request only for a program and state declared writable by a trusted adapter. Revalidate every write.
- Full 下普通启动不额外问。新增终端的每次非空写入和支持结束输入的作业首次 EOF 均要求一次批准。空轮询和重复关闭不问。 / Full adds no prompt for ordinary launches. Require one-use consent for each nonempty terminal write and the first supported end of input (EOF). Polling and repeated close require none.
- Shell 的 Ask 档对每次启动和每次非空写入逐次询问，显式允许不能免问，拒绝优先。读和等待不因 Ask 重复询问。 / In Ask, require a fresh confirmation per Shell launch and nonempty write, even with explicit allow. Denials prevail. Reads and waits incur no extra Ask prompt.

**范围 / Scope.** 保留普通 `bash`、Shell `code_exec`、Shell 与 PowerShell `automation`、固定 JSONL 和 Git 输入、人工终端与旧作业协议。只改变 Shell 相关动作的档位优先级。禁止把桌面当作已配对设备、开放通用提权、让模型替用户确认身份、自动改动用户现有终端或按输出文本决定授权。 / Preserve existing Shell entry points, fixed JSONL and Git input, human terminals and job wire formats. Tier precedence changes only for Shell effects. Never treat desktop as a paired device, expose generic elevation, impersonate the operator, manipulate a user's terminal automatically or derive authority from output text.

## 现有事实与五种方案 / Evidence and approaches

| 依据 / Evidence | 设计影响 / Consequence |
| --- | --- |
| `interfaces/panel/modules/Chat.tsx` sends `gui:chat`. `src/gateway/server/connection/dispatch.rs` separates Desktop owner and paired device. | 路由名不证明权限。Use the server-side connection when selecting policy. |
| `src/gateway/execution_engine/shell_authority.rs` rejects channel metadata on the paired route. `src/config/types/policies/exec_tier.rs` tests explicit Bash allow over Ask. | 独立传递入口身份。改变 Shell 的 Ask 测试，保留非 Shell 兼容测试。Carry origin separately. Replace the Shell expectation while preserving other tools. |
| `src/capability/tool_adapters.rs` and `src/gateway/pty/manager.rs` share the terminal source with RPC, including session eviction. | 人工会话保持独立。AI jobs must neither attach to nor evict a human terminal. |
| `src/gateway/desktop_capability/provider.rs` initializes `shell_host` to `None`. `bundled_with_shell_auth` has no production caller at baseline. | 现有契约不代表执行器上线。Register trusted executors and verify each platform separately. |
| Codex `3ce49efb21` `codex-rs/core/src/unified_exec/process_manager.rs` separates poll, TTY writes, interrupts and output closure. | 复用本仓作业、等待与游标。Keep Aleph job IDs, time budgets and cursor reads. |
| cc-safety-net `deaf9af305` `tests/gate/failure-injection.test.ts` and ClawShell `bf285bdf63` `src/app.rs`, `src/translate.rs` | 测试路径解析、输入上限和跨块保护。Exercise path uncertainty, bounded input and consistent disclosure across chunks. |

以下为架构比较，性能和代码规模须经实施测量。 / These are architectural trade-offs. Performance and code size require measurements.

| 方案 / Option | 取舍 / Trade-off |
| --- | --- |
| **1. Core 统一裁决，沙箱承载交互 / Core policy and sandbox PTY** | **选用。** 复用作业、策略与输出，需扩展平台驱动。Reuses lifecycle and publication. Requires platform driver work. |
| 2. Terminal Provider 承载交互 / Terminal-hosted interaction | 可复用屏幕，但要协调两处撤销、隔离和退出。Reuses the screen at the cost of cross-provider coordination. |
| 3. 新执行服务 / Separate execution service | 接口独立，需迁移存量作业和协议。Owns a clean interface but requires job and protocol migration. |
| 4. 桌面消息 Channel / Desktop message channel | 可复用路由，桌面将依赖消息通道的注册和退役。Ties desktop availability to message routing lifecycle. |
| 5. 共用 `gui:chat` / Shared routing policy | 接线少，无法按真实连接分别设限。Minimal wiring cannot distinguish local and remote sessions. |

## 入口与裁决 / Origin and decisions

**设计选择 / Proposed defaults.** Desktop IPC 作为独立的逻辑权限通道，配置键 `desktop_ipc`，配对 Web 使用 `gateway_panel`。使用独立的可选入口配置表，值复用 `ToolPermissionsConfig`，不占用消息 Channel ID。缺少条目保留原有 Global 和 Agent 结果。无效配置拒绝应用。Panel 分别显示两项的来源和有效权限。桌面模式不要求打开网络监听。消息 Channel 继续使用原注册表和路由回执。

Give Desktop IPC and paired Web distinct optional policy entries `desktop_ipc` and `gateway_panel` using `ToolPermissionsConfig` outside the message channel ID namespace. If absent, retain the Global and Agent result. Reject invalid updates. Show origin and effective policy in the shared Panel. Desktop operation needs no network listener. Messaging retains its own registry and router receipt.

1. `DispatchPeer` 从活跃连接取得本机所有者或配对主体。沿 `server_init`、`busy_queue`、`turn_permissions` 和 `ScopedToolService` 传递 Core 私有的有类型来源。属性包括连接生命周期、账户、会话、Agent 实例和适用的设备或桌面证据。客户端参数、回环地址和序列化 metadata 均无权建立来源。排队、草稿、斜杠、子任务及恢复不能扩大原授权。缺少可复验证据时不发布或执行新增交互和本机动作。 / Capture a typed, process-local origin from the live peer. Carry connection lifetime, account, session, agent instance and device or local evidence through the listed layers. Client fields, loopback and serialized metadata cannot confer authority. Queueing, drafts, slash calls, children and resume cannot broaden access. Withhold new interactive and native actions without revalidatable evidence.
2. 复用 `ToolPermissionsConfig::merge` 和现有角色上限，按 Global、Agent、实际入口合并。保留确切名和 glob 的现有兼容语义。将入口权限与消息路由分开，不伪造入站回执。跨入口切换、改绑、断线或重启不继承可写句柄。已启动作业仅按原有可见性和当前授权提供经清理的结果。 / Preserve merge, exact and glob semantics and role ceilings. Apply Global, Agent and the actual ingress. Keep message routing independent. Writes cannot transfer across ingress, binding changes, disconnect or restart. Enforce original visibility and current policy when returning sanitized results.
3. Core 在现有 gate 中从已校验参数识别启动、观察、输入、结束输入、中断、取消和原生动作。工具调用、快捷入口及新交互共用同一裁决。所有入口保留自己的前置条件。模型端 `terminal` 工具的启动和输入也要经过同一裁决并使用 AI 专属沙箱作业。人工 `pty.*` RPC 保留原契约。无法安全映射的模型端操作明确拒绝并提供可用动作。 / Derive effects from validated arguments in the existing gates. Apply one decision across tools and shortcuts, retaining each entry's prerequisites. Model-side terminal launches and writes use the same policy and sandboxed AI jobs. Keep human RPC behavior. Reject unsupported mappings with available actions.

| 档位 / Tier | 在现有硬限制内的行为 / Behavior within existing hard limits |
| --- | --- |
| Plan | 只允许已获准的只读观察。拒绝启动、写入、改动和本机动作。Read-only observations with authority. Deny launches, input, mutation and native actions. |
| Ask | 一次批准仅对应一次启动或非空写入。会话授权、预授权、显式允许均不能替代。Each launch or nonempty write requires one-use consent, regardless of pregrants, remembered consent or allow rules. |
| Auto | 沿用命令策略。新增自由文本终端启动及每次写入按无法证明只读处理，逐次询问。Keep command policy. Prompt for a new free-text terminal and each write because its effects are not provably read-only. |
| Full | 普通及交互启动不增加档位询问。每次非空终端写入及首次受支持的 EOF 仍须单次批准。No extra tier prompt for ordinary or interactive launch. Each nonempty terminal write and first supported EOF still require one-use approval. |

**验收用例 / Acceptance case.** 除下表所列要求外，假设其他策略允许，操作员逐次批准。同一合规交互作业启动、两次非空写入、一次空轮询、首次 EOF、重复关闭应分别产生以下 Core 审批次数。原生同意另计。无半关闭能力时两次 EOF 均在审批前返回不支持。已有受控输入的逐帧保护保留。 / Assume otherwise permissive policy and successful one-use approvals. Count Core prompts per action on one eligible job. Native consent is separate. Without half-close support, reject both EOF calls as unsupported before prompting. Preserve per-frame protection for existing typed input.

| 档位 / Tier | 启动 / Launch | 写 1 / Write 1 | 写 2 / Write 2 | 空轮询 / Poll | 首次 EOF / First EOF | 再关闭 / Repeat close |
| --- | --- | --- | --- | --- | --- | --- |
| Ask | 1 | 1 | 1 | 0 | 1 | 0 |
| Auto | 1 | 1 | 1 | 0 | 1 | 0 |
| Full | 0 | 1 | 1 | 0 | 1 | 0 |

硬拒绝、工具拒绝、角色限制和无人值守限制在弹窗前生效。首次 EOF、中断或取消按变更处理，Ask 要问。用户直接停止和系统回收无需模型批准。只合并同次调用内目标与内容相同的审批，系统授权独立。批准绑定动作、输入摘要、工作区、作业与策略代次，等待不持锁。实际提交及发布前复验原限制与当前限制。撤销先到则零写入，已提交则如实报告且不重放。

Check hard limits, tool denial, role and unattended restrictions before prompting. First EOF, interrupt and cancellation are mutations under Ask. Direct user stop and system cleanup remain available. Coalesce identical requirements within one call only. Keep OS consent separate. Bind approvals to effect, content digest, workspace, job and policy generation. Release locks while waiting and recheck original and live restrictions at commit and publication. Revocation before commit prevents writes. Never replay an uncertain effect.

## 交互作业 / Interactive jobs

- 复用 `bash_exec.rs`、`process_registry.rs`、`shell_effect.rs`、`shell_dialogue.rs` 和 Sandbox Provider。`interactive: true` 只接受与已发布适配器精确匹配的 `command`，排斥固定 `stdin_profile`、原生请求和管理动作。无法匹配时在启动前明确拒绝，不能静默改成普通执行。无该字段时保留原行为。继续使用 `yield_ms`、执行时限、配额、`process_id` 与 `read` 游标。 / Accept `interactive: true` only for an exact match to a published command adapter. Reject unsupported requests before launch without silent fallback. Exclude typed profiles, native requests and management actions. Retain deadlines, quotas, cursors and default behavior.
- 受信执行方固定程序身份、参数形状、状态转换、字段限制与允许的效果。直接启动核验过的程序。Core 根据受信适配器的私有状态签发绑定作业、接收进程、代次与当前问题的 `input_id`。通过受保护的提交路径在写入前复验，接收方变化或进入未知、受保护或解释器状态立即使旧标识失效，暂停输入。普通输出、提示词、回显开关和模型声明均不能授予写权限。恢复时要求可信新状态和新标识。 / Pin executable identity, argument shape, transitions, field limits and effects. Launch the verified program directly. Issue an `input_id` bound to job, consumer, generation and question from private adapter state. Revalidate in the guarded commit path. Invalidate the ID and pause on consumer change or unknown, protected or interpreter states. Output, prompt text, echo settings and model assertions cannot grant writes. Resume only on a fresh trusted state with a new ID.
- 示例使用已登记测试程序，实际调用使用启动回执中的作业 ID 和每次新签发的输入标识。 / This example assumes a registered fixture. Use the returned job ID and a freshly issued input ID in real calls.

```jsonl
{"command":"example-cli","interactive":true,"yield_ms":500}
{"process_action":"read","process_id":7}
{"process_action":"write_stdin","process_id":7,"input":"blue\n","input_id":"<issued-by-core>"}
{"process_action":"interrupt","process_id":7}
```

- Core 仅为当前可写作业签发一次性 `input_id`，成功后轮换，重复请求不再写。空文本只观察，不消耗写入标识。固定协议保留字段与校验，包括合法空值。新自由文本每次最多 4096 个 UTF-8 字节，单行，允许可选末尾 LF。拒绝其他控制字符，禁止原始按键、二进制、秘密和授权应答。中断独立建模。流式管道保留 `close_stdin`。PTY 不假装支持半关闭，不支持时返回明确结果。 / Issue and rotate one-use input IDs per writable job. Empty text observes only. Preserve existing typed value semantics. Limit new text to 4096 UTF-8 bytes on one line with optional trailing LF. Reject other control characters, raw keys, binary, secrets and authorization responses. Represent interrupt separately. Preserve pipe EOF and report unsupported PTY half-close honestly.
- 独立 PTY 由受限进程的沙箱驱动创建。仅在平台支持同等隔离、实时撤销和进程树清理时发布。复用平台终端原语，禁止挂接已有人工会话。每个作业一个写者，按累计输入检查未提交行，不能只看最新片段。任意终端文本无法证明程序下一步行为，必须依靠沙箱限制文件、网络和权限。原生授权进程、已有秘密的环境和需要受保护输入的程序不接入可写终端。 / The sandbox driver owns a separate PTY with parity for isolation, revocation and process-tree cleanup. Reuse platform primitives without attaching to human sessions. Serialize writes and check accumulated incomplete lines. Sandbox filesystem, network and privilege limits remain essential because terminal text cannot prove program behavior. Keep native consent processes, secret-bearing environments and protected input outside this PTY.
- 部分写入或结果未知时关闭写端，回报未知，禁止自动重发。退出后排空有界尾部再结算，超时不可伪报成功。PTY 合并流标明来源，不编造 stderr。沿用 `partial_output`、`scrub_and_gate_output` 和原始字节游标。ANSI、跨块、截断或解码上下文不足则扣留，审批、错误和回放不得泄露原文。 / Seal writes after partial or uncertain delivery. Drain bounded output before finalizing exit and mark merged PTY output. Keep byte cursors and the existing scrubber. Withhold unsafe fragments. Protect approvals, errors and replay as well as output.

## 本机操作与 Windows / Native work and Windows

沿用[原生授权](2026-12-12-shell-native-auth-design.md)及[本机操作员](2026-12-13-shell-local-operator-design.md)的绑定、签名发行、单次授权与读回要求。新增桌面来源与显式交互采用本文规则。平台 API 留在桌面宿主和 Provider，Core 经现有 `ShellAuthCapability` 发现与撤销目标。接通生产工厂、受信启动器和操作员登记。仅向唯一绑定的执行机器及活跃操作员发布操作。模型收到可用动作时应主动调用，缺少绑定时展示已有本机登记入口和原因，不生成替代命令。

Keep signed release, operator binding, one-use consent and readback from the linked designs. This design extends desktop origin and explicit interaction. Host and Provider own OS calls. Wire the production factory, trusted launcher and enrollment to `ShellAuthCapability`. Advertise only to a uniquely bound active operator on the execution host. Guide the model to initiate available actions. Surface enrollment and reasons when unavailable without handing off commands.

| 操作 / Action | 提交及验收 / Commit and verification |
| --- | --- |
| 安装 / Install | 核对来源、包、版本、依赖、签名及已披露脚本。macOS 系统授权与签名助手，Linux polkit，Windows UAC。操作员在系统界面确认。重新查询安装清单，验证目标版本。Bind the verified package transaction, request platform consent and reread inventory. |
| 受保护的密钥用途 / Protected key use | 保留指定用途与现有凭据服务。仅系统密钥代理与用户交互，核验操作结果。Keep purpose-bound use and verify results through the trusted system key service. |
| GitHub CLI | 预检受信 `gh`、目标主机、账号和授权范围。需要时宿主主动打开官方浏览器流程。设备码只进入本机可信界面。独立核对账号与权限后恢复。Verify `gh`, host, account and scopes. Open the official flow locally, keep codes private and verify identity and grants before resuming. |

请求、待用户、已提交、核验、成功、拒绝、取消、超时和结果未知复用现有状态。拒绝、授权失效或宿主失联不能触发自动重试。仅已核验可报告成功。Windows 默认复用 `src/utils/shell.rs` 和 Terminal Provider 的 PowerShell 7 优先顺序，保留现有可用回退并明示实际解释器。显式要求 PowerShell 7 时缺失则报错。测试 Unicode、原生命令退出码和长脚本，脚本传输不占用交互输入。

Use existing request, consent, commit, verification and terminal states. Never auto-retry a refusal, lost authority or disconnected host. Only verified completion is success. Keep PowerShell 7 first on Windows, report the actual fallback and fail explicit version requests when missing. Cover Unicode, native exit codes and long scripts without consuming interactive input.

## 顺序、清理与验收 / Delivery, cleanup and acceptance

1. 先录制基线并为五种方案建立同一组隔离试验。优先对照入口身份、撤销、作业回收、人工终端隔离和代码重复，再比较可行方案的性能。 / Capture a baseline and compare five isolated prototypes with identical origin, revocation, cleanup, human isolation and duplication checks. Benchmark viable candidates.
2. 先接线入口和权限，再接作业与平台驱动，随后接三平台本机授权。同步清理重复的权限判断、旧的配对专用分支和过期测试，保留真实兼容路径。 / Wire origin and policy, jobs and drivers, then native hosts. Remove displaced permission branches, pairing-only assumptions and stale tests while retaining compatibility paths.
3. 为四档、三层显式规则、角色、断线、撤销、排队及重试建 Rust 参数化回归测试。并行运行 Desktop IPC 独立启动和 Gateway 配对 Web，两者使用同一 `gui:chat`，验证不同策略、审批次数、实际写入次数及拒绝时零效果。覆盖快捷路径与工具适配器。用未登记程序、伪造提示、审批期间切换到受保护阶段和重用输入标识验证零写入。 / Test tier, role, layer, disconnect, revocation, queue and retry combinations. Run desktop-only and paired Web in parallel with identical labels and different policies. Observe prompts, writes and zero effects on denial across entry points. Assert zero writes for unregistered programs, simulated prompts, protected transitions during approval and reused input IDs.
4. 跨平台夹具和真实 CLI 覆盖多轮、空轮询、分块、慢读、取消、超时、输出排空和资源回收。用合成敏感标记扫描所有发布面。原生安装、密钥用途和 GitHub 登录按平台分别记录真实同意、拒绝、失联与读回。模拟证据单列，缺少实测的组合不发布。 / Exercise multistep, polling, chunking, backpressure, cancellation, timeout, drain and cleanup with a fixture and an unmodified CLI. Scan every output surface with synthetic markers. Report live native consent, refusal, disconnect and readback separately from simulations. Withhold unverified combinations.
5. 复用 `qa/sandbox/shell_interaction.py`，固定硬件、构建配置和工作负载，交替比较基线和候选，每组预热 5 次，测量至少 30 次。记录首批输出、写入到回答、完成、取消到回收的 p50/p95、失败数、内存和净代码行数。交互新增项无基线时标为不适用。100 倍性能和代码减半按实测报告，不预设达成。 / Alternate matched builds and workloads with five warmups and at least 30 trials. Report p50/p95 first output, reply, completion and cleanup, failures, memory and net source lines. Mark missing baselines explicitly. Evaluate the 100× and half-size aspirations from data.
6. 校对 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md) §3.7、§3.8、§5.2、§5.12 与 [Sandbox](../../reference/SANDBOX.md)、[Tool System](../../reference/TOOL_SYSTEM.md)、[Terminal](../../reference/TERMINAL_RUNTIME.md)、[Desktop Bridge](../../reference/DESKTOP_BRIDGE.md)、[Security](../../reference/SECURITY.md)。记录当前可用组合和复跑命令。 / Refresh the listed references with supported combinations and reproduction commands.

实施者可选择内部类型、模块拆分、原生库和测试夹具。新增配置名、Auto 的逐次询问、输入上限和回退策略为设计建议。 / Builders choose internal types, module layout, native libraries and fixtures. Configuration names, Auto prompts, the input bound and fallback policy are proposed defaults.
