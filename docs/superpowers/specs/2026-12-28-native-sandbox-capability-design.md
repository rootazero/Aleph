# 原生沙箱的 Capability 契约与执行链重构

2026-12-28 · 原生方案已批准 · 基线 `5761f947c0` · 分支 `refactor/sandbox-20261228`

社区沙箱接入另见[公开 API 设计增补](2026-12-28-community-sandbox-api-design.md)，增补方案单独待确认。内置实现与默认选择始终限于系统原生沙箱。

## 目标与边界

用户希望主动对照三个项目改进 Aleph，保持 macOS、Linux、Windows 的系统原生隔离，并让 Sandbox 符合 Aleph 的 Capability 技术标准。没有已报告的具体故障。性能提升 100 倍与代码减半是挑战目标，交付时逐项报告实测差距。下文的取舍由设计者提出。

优先验证一个用户可观察的结果。运维者能通过现有 Capability 目录看见唯一且准确的 Sandbox，查询不启动进程。在已授权的工具调用中，Agent 能区分策略不受支持、后端不可用与命令自身失败。选择配置、实际运行版本、原生预检、执行终态各有明确含义。保持已有授权、审批、审计、网络、工作区及进程回收语义。

依据为 [Capability Plane](../../reference/ARCHITECTURE.md#capability-plane)、[子系统路由](../../reference/SUBSYSTEM_ROUTING.md)、[架构红线](../../reference/REDLINES.md)、[启停设置](../../reference/CAPABILITY_SETTINGS.md) 和 [沙箱契约](../../reference/SANDBOX.md)。以当前检出和协议 5 为准。此前 [原生能力设计](2026-12-08-native-sandbox-capability-design.md) 记录的是当时的协议。

## 对照与路线选择

本机未挂载指定的 TBU4。参考公开仓库的固定快照，用 Graphify 静态图谱定位并核对源码。未实测参考项目性能。

| 来源 | 观察到的做法 | 对 Aleph 的取舍 |
|---|---|---|
| [sandbox-runtime](https://github.com/anthropics/sandbox-runtime/blob/47408b1994099a3c42dbb849e95d225dbfabaf2b/src/sandbox/sandbox-manager.ts) | 初始化、命令包装、清理和按命令查询违规记录 | 复用现有执行 ID、配置代际和有界终态，为本次调用提供错误分类。避免全局命令文本索引 |
| [Codex](https://github.com/openai/codex/blob/966b4b198f0ab6743ef3b98460abec5cd198d910/codex-rs/sandboxing/src/manager.rs) | 执行尝试由工具层编排，策略转换生成平台请求 | 分离 Core 准备阶段和 Provider 原生执行。审批决策、取消和恢复仍归现有权威 |
| [claude-quickstarts](https://github.com/anthropics/claude-quickstarts/blob/9089c6a3c9cee90dcc882aacad5a7b79589d890d/managed-agents/self-hosted-sandboxes/docker/on-work.sh) | 会话工作区和任务进程的生命周期分开管理 | 保留会话工作区，验证任务结束、重复请求、宿主关闭时的进程归属。无需容器运行时 |
| Aleph | Rust Core 已有 Zahir、工作区审批、设置和独立 Provider。Sandbox 的资源注册与发现仍有专用分支 | 沿用通用资源绑定和现有驱动，删除迁移后失去用途的分支 |

| 方案 | 取舍 |
|---|---|
| 仅优化进程启动 | 便于测时，对目录接线与重复规则帮助有限 |
| **按 Capability 契约统一资源和执行链，推荐** | 能逐项验证对外兼容性，同时改进发现、预检、错误反馈和性能。需覆盖目录与执行的并发变化 |
| 重写各平台驱动 | 迁移成本高，现有证据不足以支持全面替换 |

不引入新沙箱框架、独立控制面、任意执行 RPC 或新的 UI。保持平台间真实的能力差异。禁止静默放宽隔离、自动提升权限或在失败后改用宿主执行。现有受控禁用行为由原契约决定。

## 一、让 Sandbox 遵循来源持有的 Resource 契约

`aleph/resources/sandbox` 是运维可发现的运行时 Resource。`sandbox:native` 是现有设置 ID，映射 `sandbox.enabled`。执行能力由 Bash、Code Exec、受控 Shell、固定 Git 操作和受管进程等既有入口消费。保留这些身份和职责。调用、订阅与替换按各自现有契约验收，禁止把 Resource 当成无作用域的通用工具。

1. **声明与注册。** 在 `src/sandbox/provider/mod.rs` 由同一个 `SandboxProvider` 提供描述符、状态 schema、真实 `ProviderHandle` 和被动状态读取。沿用 Resource kind、Runtime owner 和 lifetime、ProviderLifecycle facet、版本 1、原有指纹算法与 Bridge 传输。在 `src/capability/owned_resource.rs` 为已有注册和实时状态提供最小构造路径，避免默认构造器生成独立的 Ready 句柄。注册时核验契约与真实来源一致。为 `ResourceSource` 增加实时来源变体，保留实际 owner 的运行时存活期，使用同一 owner 产生的 `ProviderRegistration.provider`（ID 为 `sandbox`）。在绑定处校验 `same_instance`。不向契约复制可变化的代际，租约解析时从真实句柄读取。基线用 `serde_json::to_vec(status_schema())` 对应的指纹，通用构造器使用规范化 JSON。先固定现有序列化结果并比较两者。若有差异，兼容构造路径保留既有描述符的指纹，不能悄悄更换外部身份。
2. **绑定与撤回。** 使用 `replace_owned_resources` 和 `OwnershipTree` 的精确注册令牌一并提交声明和所有权，保留真实来源的存活期。注册失败不得留下半项或影响已挂载实例。关闭目录、撤回和同 ID 重新挂载后旧令牌与旧租约失效。保持 `resolve_provider_entry` 对真实句柄的 `acquire_call` 判断。冷态可被描述，不能凭目录项取得可执行租约。实际命令沿原准入路径触发启动。就绪后解析出的租约同时绑定所属资源代际和 Provider 代际，任何一方更换都需重新解析。运行时资源归属与 Provider 子进程代际分开。启停或热切换仍由现有 Core owner 管理，禁用后运维者仍能查询状态，禁止以每次状态变化重注册资源。
3. **发现和订阅。** `ZahirFacade` 使用通用目录过滤、描述、解析与租约校验。`ProjectionHost` 在作用域、受众和绑定校验后获取实时状态，目录锁内不调用 Provider。跨等待或取样期间绑定已失效时丢弃该项或按既有一致性策略重读。Gateway 复用 `describe_owned_consistent` 的投影，保持 Sandbox 在 Browser 后、现有通用资源前的相对顺序。Sandbox 使用 `ResourceAudience::Operator`，在 `ResourceOrder` 的 `Network` 之前增加 `Sandbox`，Browser 仍由原入口单独输出。保留原有运维可见性、成员不可见性、命名空间与 ID 过滤。目录变更沿用资源绑定通知。正常安装或替换批次只推进一次 Provider 目录版本并通知一次，单次状态读取或单条命令完成不触发目录更新。RPC 顶层游标仍来自 Special，Zahir 快照游标仍来自 Tool，两者都不承担跨来源状态同步。诊断与目录从同一真实来源读状态，禁止用启动时的 JSON 快照代替动态值。
4. **替换与停用。** `capabilities.settings.*`、CLI、Desktop IPC 和 Gateway 共用现有 Core 设置权威。保持版本校验、失败保留原代、停止接纳、取消及等待回收的顺序。区分配置已选、待重启、可服务和回收未确认。原生状态跟随活动代际，旧回执不得覆盖新代。状态查询、工具发现及预检不得触发冷启动。冷态重复列举、读取 schema、诊断与预检后，启动次数必须为零，活动版本仍为空。首次获准执行后才启动，后续同代请求复用。没有协商原生观测扩展时保留字段缺省。
5. **删旧。** 验收通过后删除 `ZahirFacade` 的 Sandbox 专用存储、手工双注册、按 ID 特判和 Gateway 单独拼装描述的代码。保留真实的启动注入与诊断消费。避免为其他资源做无关迁移。通过既有描述、作用域和租约测试证明没有改变其他 Resource 的行为。

## 二、统一准备过程和原生预检

`src/sandbox/workspace/mod.rs::prepare_command` 已被多个模式复用。按现有执行顺序划清工作区与命令检查、审批和授权记录、执行环境与时限准备、最终派发四项职责。优先使用已有 `PreparedCommand`、`DispatchPaths`、`Admission` 和 IPC `ExecutionPlan`。保持固定 Git 的延迟确认、审批落账、取消检查、代理存活、DNS、截止时间起算点、Provider 代际绑定和派发前路径复核。各阶段的错误或取消都要释放所持资源。移除经测试证实重复的计算与无消费者代码，保留独立时点的复核。

| 平台 | 现有原生路径与模式 | 本轮工作 |
|---|---|---|
| macOS | Seatbelt 通过系统 `/usr/bin/sandbox-exec` 执行。前台、受控 Shell、固定 Git、受管进程 | 用实际进程验证工作区读写、策略拒绝、取消和回收。保留可信程序检查。预检通过不能声称已应用策略 |
| Linux | bubblewrap 配置内核命名空间，配合 seccomp、Landlock 和适用的 cgroup v2。前台、受控 Shell、固定 Git、固定 JSONL 输入 | 将 Core 与 Provider 重复的 Git、JSONL 配置条件和共同的宿主检查收敛到 `aleph-sandbox-provider-ipc/src/linux_preflight.rs`。两端独立调用。Core 继续检查所选安装件与工作区，Provider 继续检查本地初始化程序和执行时资源。保持检查短路与已有可选特性的语义 |
| Windows | AppContainer、受限令牌和 Job Object 按配置生效。前台、受控 Shell | 核对设置、原生预检和终态一致性。未取得实际令牌证据时维持 `unknown`，启动器加入 Job Object 仅代表该事实。验证可用模式、拒绝、子进程退出与回收 |

Linux 共享逻辑分开处理纯配置和即时宿主条件。两种模式都要求 `no_new_privs`、平台默认规则、空 `deny_read_globs` 和可信 `bwrap`。固定 Git 还要求 Landlock 和可信 Git。固定 JSONL 还要求启用 cgroup、CPU 和进程上限为正、可委派与可信解释器。安装件、受保护读路径及初始化程序的额外检查留在现有调用方。

平台模式集合以 `crates/aleph-sandbox-provider-ipc/src/lib.rs::execution_modes` 为准。保持现有可用性和协议版本。禁止跨请求缓存授权、可变的宿主条件或路径校验结果。

## 三、工具错误和可观测性

保留 `SandboxError` 的类型直至 `src/builtin_tools/code_exec.rs` 的共用结果映射。直接匹配 Core 本地及 Provider 返回后映射的 `SandboxError` 枚举变体，禁止解析 `reason` 或 stderr 来产生标识。遇到 `BackendUnavailable` 和 `UnsupportedPolicy`，在既有 `CodeExecOutput.advisory` 中分别给出稳定标识 `sandbox.backend_unavailable`、`sandbox.unsupported_policy` 及简短说明。保持原有退出码、stderr、成功标志、超时的部分输出和截断计数。Bash、Code Exec、后台轮询与已有终态通知复用同一结果源，按通道既有字段传递，不重复拼接。分类提示排在重复命令提醒之前，复用 `merge_advisory`，每份输出同一分类只出现一次。已失去原始类型的历史任务不补猜类别。普通命令退出、用户拒绝、超时和仅凭 stderr 得到的提示不得误标成上述两类。不得暴露额外命令、工作区路径、凭据或原生日志。工具只陈述事实，模型和用户决定如何恢复。

## 四、基线、性能与验收

macOS 本机在新工作树运行 `cargo test --locked --offline -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider`，常规 194 项通过。另对现有 `shell_channel_measure_spawn_receipts` 跑三轮 Release，每轮 35 对，对照同一已启动 Provider 上的 `/usr/bin/true`。105 次允许执行的请求至完成回执 P50/P95 为 10.336/11.626 ms，105 次未放行请求为 0.418/0.649 ms。允许执行的准备及握手 P50 为 0.449 ms。计时从发送请求前开始，未覆盖 Agent、冷启动或其他平台，图谱构建同时在运行。复测前在相同机器、负载条件及构建参数下重跑干净基线。三处 Rust 源目录共 47,578 物理行，含注释与内联测试。

- 在 `qa/sandbox/` 复用现有计时用例，脚本化汇总多轮数据、样本数、中位数及最近秩 P95。分别测冷启动、热短命令、授权后至回执、被动目录查询和大输出，记录平台、版本、负载及样本。按测量结果选择优化点。禁止取消隔离、缩减检查、牺牲回收确认或减少测试来换取数字。生产代码、测试和文档单列，报告未达成项。
- 每个行为改变先写能捕捉差异的测试。实际缺陷先复现并记录根因。覆盖空目录、重复注册与撤回、跨代替换、禁用与重新启用、状态读取无副作用、成员与运维者、过滤和排序、现有动态状态更新、事件游标、已关闭目录与失效租约。用 `scripts/capability_wiring_audit.py`、`zahir_projection_probe`、`capability::zahir_facade`、Gateway capabilities、设置和 Sandbox 相关套件复验。复用 `src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs` 的挂载样本，按[并发实验](../runs/2026-12-12-zahir-discovery-lock-contention.md)的口径对照完整性、顺序及读写等待；旧实验中的独立 Sandbox 加锁点是历史对照，迁移后单独记录新的实际读取顺序。
- 验证被拒绝时未启动子进程、成功与非零退出、审批期间取消、超时部分输出、并发任务、前后台结果一致、重复关闭和输出结束后的回收。运行已有 Provider 进程测试与 `qa/sandbox/` 真实运行脚本。在 Desktop IPC 与 Gateway 两条路径检查相同资源、启停与真实执行。各平台实际运行结果单列，缺少宿主时明确记录待验证范围。
- 同步校对 `docs/reference/FEATURE_LOCATOR.md`、`SANDBOX.md`、`ARCHITECTURE.md`、`CAPABILITY_SETTINGS.md`、`SUBSYSTEM_ROUTING.md` 的入口、状态、版本和验证命令。检查活跃链接及关键代码标识符，保留明确标作历史的记录。测试临时输出在 `target/qa/`，验收资料归档到 `.superpowers/verification/`。

## 实施自由度

具体函数划分、实时来源的内部表示、性能测点和已证实有收益的局部优化由实施者决定。按资源接线、执行与预检、工具反馈、实测和文档分批验证。若出现需要新增公开协议、扩大执行权限或替换平台驱动的需求，另行确定设计。
