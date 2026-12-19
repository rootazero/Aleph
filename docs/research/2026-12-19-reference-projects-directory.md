# Aleph 开发参考项目目录

> 核验日期：2026-12-19。项目链接指向 `/Volumes/TBU4/Github/` 下的实际检出；功能描述以当前检出的 README、文档和源码结构为依据，而不是仅按项目名称推断。
>
> 本文是“去哪里看实现”的索引，不代表相关项目已经通过 Aleph 的生产验收，也不代表应照搬其语言、存储或许可证。基准数字、Star 数和项目自述性能不作为 Aleph 的收益承诺。

## 0. 先守住的 Aleph 边界

参考任何项目之前，先对照本仓的[子系统路由](../reference/SUBSYSTEM_ROUTING.md)、[架构红线](../reference/REDLINES.md)及以下约束：

- **Rust Core 是应用状态与授权的唯一权威**；桌面、Panel、频道和其他 Interface 只做 I/O 与协议适配。
- **同一 UI 只有一份共享 Panel 源**，不能让桌面、Web、频道各自复制业务状态或复杂界面。
- **可动态发现、调用或替换的能力走 Capability 契约**；模型负责推理和恢复决策，Harness 提供工具与可见错误，不能用静态规则假装理解用户意图。
- 存储沿用本仓 **SQLite + sqlite-vec** 等既定选择；其他项目的 Postgres、LanceDB、Redis 只用于理解机制，不直接替换 Aleph 的数据底座。
- CDP 相关实现以本仓 `crates/aleph-cdp` 为唯一真源；外部浏览器项目用于比较协议、会话和兼容性设计。
- 外部项目的“后台执行”“安全”“离线”“本地”等说法都有平台与配置边界，引入前必须在 Aleph 的目标平台重新验证。

本仓已有三份直接相关的约束/设计材料：[模块化计划](./aleph_modularization_plan.md)、[一切外部可组合物都是 Capability](./Everything-externally-composable-is-a-Capability.md)、[右侧工作台基础](./2026-12-16-right-pane-workbench-foundation.md)。

## 1. 核心 Harness、Capability 与模块化

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[pi](/Volumes/TBU4/Github/pi)**（主参考） | 极简可扩展 agent harness；扩展、Skill、prompt template、主题和包；交互、print/JSON、RPC 与 TypeScript SDK；默认刻意不内置 subagents、plan mode 等重功能。 | 薄 Harness、按需扩展、JSON/RPC/SDK 多种宿主复用同一核心；不要把所有工作流烧进 Core。 |
| **[hermes-agent](/Volumes/TBU4/Github/hermes-agent)**（主参考） | 学习循环、经验生成/改进 Skill、记忆提示、历史会话 FTS5 与摘要、用户建模；多平台 Gateway、定时任务、子代理、Python RPC 工具管线和多类终端后端。 | 长期运行、经验沉淀、频道接入和工具进程边界。原清单的 `hermes-harness` 应统一指向这个实际目录。 |
| **[deepseek-harness](/Volumes/TBU4/Github/deepseek-harness)**（主参考） | 官方 developer-preview Harness，强调 everything-is-a-plugin 与 Cordis；本仓还含 desktop/web、compaction、computer-use、browser-use、session、subagent、team、workflow 等包。 | 插件组合、会话/压缩/工具的包边界，以及桌面宿主与运行时分层。不能把这些子模块当成同级独立项目。 |
| **[cordis](/Volumes/TBU4/Github/cordis)** | 以时空可组合性为目标的元框架，API 尚不稳定。 | 所有权、依赖关系、插件生命周期；只作设计参考，不作为稳定 API 依赖。 |
| **[dsh-superagent-prototype](/Volumes/TBU4/Github/dsh-superagent-prototype)** | 面向单 GitHub 仓库的研究原型；监听 GitHub/可选飞书，授权后建立独立 work item、session 和目录，可回 PR，Web Panel 呈现需人工处理事项；不是 DeepSeek 官方产品。 | 主动工作项、授权触发、独立工作目录和“少打扰”的人机协作。 |
| **[anthropic-sdk-rust](/Volumes/TBU4/Github/anthropic-sdk-rust)** | Anthropic 官方 Rust Claude API SDK；强类型请求/响应与流式接口，当前 API 与旧社区版本不同，仍处 beta。 | Rust provider 适配、类型和流式协议；它不是 Harness 或 agent 架构参考。 |
| **[grok-bot-0.18-reconstructed](/Volumes/TBU4/Github/grok-bot-0.18-reconstructed)** | 非官方逆向重构研究项目；Electron host/coordinator/local execution/protocol/renderer 分层，含扩展推理 router、插件/MCP、usage 与可选 Docker sandbox。 | 只用于比较宿主/协议/执行边界；不能称官方源码，也不能把重构推断写成已证实架构事实。 |
| **[openwork](/Volumes/TBU4/Github/openwork)** | 基于 OpenCode 的跨平台桌面工作空间，BYOK/多 provider；技能和 MCP 可共享，另有 CLI 与可自托管团队控制面。 | 本地文件工作空间、能力共享和桌面/团队控制面的分层。它是桌面 Cowork，不是 ADE 进程调度器。 |

## 2. 右侧栏与共享工作台

| 项目 | 已核实的功能 | 对右侧栏的参考点 |
| --- | --- | --- |
| **[orca](/Volumes/TBU4/Github/orca)**（主参考） | Agent IDE/bots；复用 Claude Code/Codex，把 Slack、Linear、GitHub 任务推进到 PR；Chat↔Terminal 保留上下文，编排独立 workspace workers；SSH/远程/云 VM、移动端接管、逐行 diff 批注和 worktrees。 | 对话、终端、任务和 diff 评审的联动；远程会话与人工接管。它不属于 Computer Use 驱动器。 |
| **[deepseek-harness](/Volumes/TBU4/Github/deepseek-harness)** | 同一仓库同时提供 Harness 包和 desktop/web 宿主。 | 对照共享状态如何穿过运行时与多个宿主；不要据此另建一套右侧栏业务状态。 |
| **[opencode-rune](/Volumes/TBU4/Github/opencode-rune)** | Rust/Rune 原生桌面与 WebGPU 浏览器；GPU 文本、Ghostty-VT、虚拟化代码/diff、生成 UI/矢量图、懒加载 CEF 浏览器和 Office sidecar、本地 Hex 听写、SQLite+mmap 草稿日志、热重载 JS 插件。 | 复杂工作台的原生渲染、按需 sidecar、草稿持久化；不能简化成“Rust 桌面 UI”。 |
| **[herdr](/Volumes/TBU4/Github/herdr)** | Rust 终端 agent runtime；后台 server 保持进程，多机窗格和 working/blocked/idle 状态，CLI+socket API、插件；重启只恢复布局和受支持会话，不会恢复原进程。 | 终端会话的可见状态、远程附着和诚实的恢复语义。 |
| **[symphony](/Volumes/TBU4/Github/symphony)** | 把 Linear 等项目工作分派为隔离自主实现 run，并要求 CI、评审、复杂度和演示证据；规范优先，Elixir 只是实验参考实现，仍属 engineering preview。 | 工作项→隔离执行→证据→评审的闭环，而不是仅展示 agent 聊天气泡。 |

## 3. 模型接入、账号池、路由与用量

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[magpie](/Volumes/TBU4/Github/magpie)**（主参考） | 本地网关汇聚 Claude、ChatGPT、Copilot、Gemini、Grok、GLM、Kimi 等订阅/API/本地模型；账号池、配额耗尽接管、routing group 跨模型/provider failover、改写 agent 配置；可选本地隐私 masking（默认关闭）并还原响应。 | 账号池、订阅与 API 统一、配额/failover、可选脱敏。它是网关和故障切换参考，不应写成确定性的语义路由。 |
| **[bifrost](/Volumes/TBU4/Github/bifrost)** | 统一多个 provider 的 OpenAI-compatible AI Gateway，支持自动 failover、负载均衡、语义缓存、Web 配置与监控；企业功能另有边界。 | 网关控制面、provider 适配与可观测性；不要把企业版能力默认为自己可复用的开源实现。 |
| **[aisuite](/Volumes/TBU4/Github/aisuite)** | 用 `<provider>:<model>` 统一不同模型调用、参数和请求/响应结构。 | 轻量 provider 抽象；它是 Python 库，不替代 Aleph Rust Core。 |
| **[osaurus](/Volumes/TBU4/Github/osaurus)** | 本地模型与应用生态，文档还包含隐私过滤、加密身份/频道、设备与工作区同步、端侧语音、图像、Skill/Claude 插件。 | 本地模型的产品化、隐私与跨设备工作区；逐项核查平台范围后再借用。 |
| **[pi-accounts](/Volumes/TBU4/Github/pi-extensions/packages/pi-accounts)** / **[pi-usage](/Volumes/TBU4/Github/pi-extensions/packages/pi-usage)** | 保存并切换命名 OAuth/API 账号；查询 provider 用量、限额、重置时间和 API 余额。 | 多账号选择、按会话固定账号、用量展示；凭据存储和请求端点必须经过 Aleph 自己的安全审查。 |

模型元数据另参考 **[pi.dev/models](https://pi.dev/models)**。模型名称、上下文、成本和提供商能力应以该来源及实际 provider 响应为准，不在本目录复制易过期清单。

## 4. UI、动效与生成式界面

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[obsidian-prism](/Volumes/TBU4/Github/obsidian-prism)** | 面向 **Google Antigravity** 的原生光学 UI 套件，不是 Obsidian 笔记软件插件；弹簧动效、动画图标、分离更新频率的 WebGL2 shader、语义光效、像素 mascot、配额预测等；当前 README 标识 beta。 | 动效分层、语义状态反馈和渲染性能预算；不要把展示层特效带入 Core，也不要未经实测照搬高刷新渲染。 |
| **[openui](/Volumes/TBU4/Github/openui)** | 流式优先、框架无关的 Generative UI 语言与全栈框架；组件库生成 prompt，增量解析渲染，覆盖多种前端/原生 UI 与消息平台卡片。 | 生成 UI 的协议、组件白名单、增量解析和多端渲染；与 NSH 比较，不另建第二套 Aleph 业务 UI。 |
| **[tldraw](/Volumes/TBU4/Github/tldraw)** | React 无限画布 SDK；自定义 shape/tool/binding/UI、多人同步、绘图/图表、图片视频与导出、运行时 Editor API、DOM canvas 和 AI primitives。 | 白板、图形编辑器和模型可操作画布；Aleph 若接入，应把文档状态/授权留在 Core，Panel 只呈现编辑器。 |
| **[jsoncanvas](/Volumes/TBU4/Github/jsoncanvas)** | Obsidian 的开放 `.canvas` 数据格式，强调可读、长寿、互操作和可扩展。 | 画布文档格式与互操作；它不是布局算法或画布引擎。 |
| **[icm-architect](/Volumes/TBU4/Github/icm-architect)** | 用编号目录、纯 Markdown、AGENTS.md 表达流程、上下文范围和状态的 Agent Skill；Build/Restructure、步骤末端检查和 walk test。 | 放在“可接续工作流/文档”参考，不应再归为 UI 动效项目。 |

## 5. NSH：共享 Panel 与跨端原生 UI

| 参考 | 已核实的功能 | Aleph 用法 |
| --- | --- | --- |
| **[nsh](/Volumes/TBU4/Github/nsh)**（主参考） | Rust 跨端 Native Shell；TSX/Rust 共用响应式引擎、组件、状态和 API，在 iOS、Android、macOS、Windows、Linux、Web、GPUI、终端使用各平台渲染；支持嵌入、热更新、签名运行时包与宿主配置 sandbox。 | Aleph 共享 Panel 的直接技术参照：组件与行为共享、视觉由应用拥有、平台负责文本/输入/无障碍。 |
| **[openui](/Volumes/TBU4/Github/openui)** | 模型友好的流式 UI 描述与增量渲染。 | 用于比较 AI 生成界面的协议与容错；不能取代 NSH 的本机状态和无障碍边界。 |
| **[opencode-rune](/Volumes/TBU4/Github/opencode-rune)** | 原生 GPU 生成 UI、矢量图与 WebGPU 宿主。 | 比较生成 UI 的渲染和按需引擎加载，不复制一套工作台协议。 |

本仓 NSH 权威材料：[NSH ADR-001~009](./NSH_ADR-001~009.md)、[NSH Protocol V1](./NSH_PROTOCOL_V1.md)、[Web Target 修订](./NSH_ADR-001_Amendment_Web_Target.md)、[WASM 替代可行性](./2026-11-28-nsh-panel-wasm-replacement-feasibility.md)。实现决策同时服从[右侧工作台基础](./2026-12-16-right-pane-workbench-foundation.md)。

## 6. 插件、扩展、Skill 与 MCP

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[pi](/Volumes/TBU4/Github/pi)** | 扩展可注册工具、命令、快捷键、事件和 UI；包可组合 extensions、skills、prompts、themes。 | 最小宿主 API 与扩展按需组合；配合 [Pi 扩展文档](https://docs.pi.dev/latest/extensions)。 |
| **[deepseek-harness](/Volumes/TBU4/Github/deepseek-harness)** / **[cordis](/Volumes/TBU4/Github/cordis)** | 插件化 Harness 与依赖/生命周期框架。 | Capability 注册、依赖、启停与错误传播；生命周期不能只停留在“加载一个 JS 文件”。 |
| **[claude-code](/Volumes/TBU4/Github/claude-code)** | Claude Code 本仓及其插件生态参考。 | 对照 [Claude 插件文档](https://code.claude.com/docs/en/plugins/overview) 的打包、发现和分发；不假设其权限模型可直接复用。 |
| **[pi-mcp-adapter](/Volumes/TBU4/Github/pi-mcp-adapter)** | 用一个按需发现的 proxy tool 接入 MCP，服务器使用时才启动；新版支持 MCP Tasks 后台慢工具、语义工具搜索和长结果 `extract`，会替代 Pi 内置 MCP。 | 外部生态适配应停留在 Interface/Capability 边界，工具 schema 渐进披露；不能把外部权限语义直接当 Core 授权。 |
| **[pi-lsp](/Volumes/TBU4/Github/pi-extensions/packages/pi-lsp)** | 针对当前编辑运行 LSP 诊断，可合并多个 language server 的结果，并在写入前预览 source fix。 | Coding Capability 的按需诊断、修复预览和最小上下文。 |
| **[pi-inspect](/Volumes/TBU4/Github/pi-extensions/packages/pi-inspect)** / **[pi-otel](/Volumes/TBU4/Github/pi-extensions/packages/pi-otel)** | 只读 session/context/tool 观察；OpenTelemetry trace 可跨重试、模型调用、工具和 compaction，并可选择不导出提示与回复。 | 调试界面、trace 和隐私分级；观测器不能变成新的状态权威。 |

## 7. Sandbox、审批与 Shell 安全

| 项目 | 已核实的功能 | 安全边界与参考点 |
| --- | --- | --- |
| **[sandbox-runtime](/Volumes/TBU4/Github/sandbox-runtime)**（主参考） | Anthropic `srt` 用 macOS `sandbox-exec`、Linux bubblewrap 和网络代理限制任意进程的文件、网络与 Unix socket；beta research preview。 | 真正的 OS 级隔离、网络 egress 与平台差异；仍需在 Aleph 支持的平台独立验证。 |
| **[codex](/Volumes/TBU4/Github/codex)** | Codex CLI 及 Rust 实现，含持久终端、`exec_command`/`write_stdin` 与审批机制。 | 定点阅读终端会话和审批代码，不从产品安装说明推断安全保证。 |
| **[cc-safety-net](/Volumes/TBU4/Github/cc-safety-net)** | 工具调用前解析并阻止危险 Git/文件/敏感信息访问，支持多 CLI、GUI 策略与 rulebook。 | 确定性硬护栏；项目明确不是 sandbox，不做进程 containment 或网络 egress。 |
| **[clawshell](/Volumes/TBU4/Github/clawshell)** | OpenClaw/Hermes 的特权本地代理；虚拟 key 映射真实 key、请求/响应 DLP、邮件 sender 过滤。 | 密钥隔离与硬过滤；SSE 响应不扫描是已知边界，正则 DLP 也不能代替模型判断和人工授权。 |
| **[pi-agentfs](/Volumes/TBU4/Github/pi-extensions/packages/pi-agentfs)** | 为会话选择 AgentFS 虚拟文件工作区，让读写编辑和受限 shell 共享持久文件。 | 文件工作区抽象；项目明确不是 OS sandbox，数据库访问和其他工具仍须由可信服务授权。 |
| **[pi-monty](/Volumes/TBU4/Github/pi-extensions/packages/pi-monty)** | 在实验性 Monty sandbox 中运行短 Python 片段，每次使用新会话，适合计算和 JSON 变换。 | 小型代码执行 Capability 的隔离接口；不能把“snippet sandbox”扩大解释为整台机器隔离。 |
| **[claude-quickstarts](/Volumes/TBU4/Github/claude-quickstarts)** | 示例集合，含 macOS Computer Use 的 sandbox、batch、trajectory 等实践。 | 按具体示例引用；它不是单一框架或统一安全产品。 |

## 8. 记忆、上下文压缩与可恢复状态

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[hindsight](/Volumes/TBU4/Github/hindsight)**（主参考） | `retain`/`recall`/`reflect`；world facts、experiences、observations、mental models 和 memory banks。Recall 并行使用向量、BM25、实体/时间/因果图、时间过滤，再以 reciprocal rank fusion 与 cross-encoder 重排。 | 不只是“存向量”：事实、经历、时间、关系和反思各自建模；检索融合与反思需有独立评测。 |
| **[EverOS](/Volumes/TBU4/Github/EverOS)** | 本地优先 memory runtime；Markdown 是可读、可编辑、可 Git 化的真源，SQLite+LanceDB 为索引；区分 user episodes/profile 与 agent cases/skills，支持 wiki 和离线 reflection。 | 文件真源、用户/代理记忆分层、离线反思；不把 LanceDB 引入为 Aleph 第二存储权威。 |
| **[hermes-agent](/Volumes/TBU4/Github/hermes-agent)** | 会话历史 FTS5/摘要、记忆提示、用户建模和从经验生成/改进 Skill。 | 记忆如何反哺技能和后续任务，而不只是聊天检索。 |
| **[claude-mem](/Volumes/TBU4/Github/claude-mem)** | 旁路第二 agent 记录观察；下一 session 先注入短索引，再按需取细节；不同 coding agent 的记录/搜索支持范围不同。 | 渐进披露、观察与原文分离、上下文预算。 |
| **[context-mode](/Volumes/TBU4/Github/context-mode)** | 在本地 sandbox 执行工具，把完整输出存入每项目 SQLite，按需检索；免费本地插件与 hosted Gateway 是不同部署形态。 | 大输出外置、按任务检索和本地持久化；不要把项目自报的节省比例写成普遍保证。 |
| **[billion-context](/Volumes/TBU4/Github/billion-context)** | 位于 agent 与模型 API 之间，重写 Anthropic/OpenAI 流，进行多代增量层级压缩；保留代际与原文恢复机制。 | 压缩代际、可恢复性和 prefix-cache 成本核算；基准数字只代表项目自测环境。 |
| **[pi-context-management](/Volumes/TBU4/Github/pi-extensions/packages/pi-context-management)** | 实验性的无摘要 context rollover：保留 append-only session，但新模型上下文不自动带摘要，可回忆旧分支和保存分叉笔记。 | 对照“摘要压缩”的另一种分支/笔记策略；其实验警告说明可能丢失工作细节，不能默认为自己更安全。 |
| **[pi-recall](/Volumes/TBU4/Github/pi-extensions/packages/pi-recall)** | 保存选中的用户/助手消息，跨 session 搜索、预览并引用到新草稿；内容保持本地，提交草稿后才进入新会话。 | 用户显式收藏与跨会话引用，适合补充自动记忆而非取代它。 |
| **[pi-codex-compact](/Volumes/TBU4/Github/pi-extensions/packages/pi-codex-compact)** | 使用 Codex Responses 的服务端 compaction，以不透明 checkpoint 替换旧上下文，Pi 仍决定何时压缩，并可选择失败后的降级策略。 | 本地/远端压缩 Capability 的抽象和失败降级；opaque checkpoint 的可审计性需单独评估。 |

## 9. Computer Use 与桌面控制

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[agent-desktop](/Volumes/TBU4/Github/agent-desktop)**（主参考） | macOS/Windows/Linux 辅助功能树 JSON 与元素 ref；点击/输入后重读验证；无模型，提供 CLI 与 C library。 | 结构化桌面观察、稳定元素引用、动作后验证；模型决策留在 Aleph。 |
| **[cua](/Volumes/TBU4/Github/cua)**（主参考） | Cua Spaces 桌面/VM、Cua Driver、Lume、本地/云 SDK/CLI、CUA-S1 和 Cua Bench。Driver 支持三平台原生 app/浏览器，在平台与应用支持时可后台投递而不移动用户指针或抢焦点；Spaces 支持人与 agent 各自光标的协作。 | 桌面/VM 生命周期、后台输入、多人接管、轨迹与基准；所有“不抢焦点”都必须带平台支持条件。 |
| **[claude-quickstarts](/Volumes/TBU4/Github/claude-quickstarts)** | Computer Use Demo 与 macOS best practices，含截图裁剪、caching、compaction、batch、sandbox、trajectory。 | 截图上下文、批处理和轨迹记录的具体实践。 |
| **[orca](/Volumes/TBU4/Github/orca)** | Agent IDE 的远程工作空间、终端和接管。 | 仅参考远程工作与会话接管；已从“桌面底层驱动”分类移除。 |

## 10. 语音输入与听写

| 项目 | 已核实的功能 | 适合参考的部分 |
| --- | --- | --- |
| **[opentypeless](/Volumes/TBU4/Github/opentypeless)** | 跨平台 AI 听写、改写和一次性语音问答。 | 听写后处理与轻量语音命令。 |
| **[hex](/Volumes/TBU4/Github/hex)** | 跨平台本地听写、按 app/site 的输出步骤、词表和屏幕标注。 | 应用感知输出、个人词表和本地处理。 |
| **[Handy](/Volumes/TBU4/Github/Handy)** | 简单离线听写，Whisper/Parakeet 与 Silero VAD。 | 最小离线语音管线与 VAD。 |
| **[typeflux](/Volumes/TBU4/Github/typeflux)** | macOS 综合 launcher、clipboard、screen 与 voice 产品。 | 语音如何进入更大的桌面工作流；不能只写成语音引擎。 |
| **[FluidVoice](/Volumes/TBU4/Github/FluidVoice)** | 本检出是 GPLv3 macOS app，提供本地听写、清理和会议记录，其他平台状态另行说明。 | macOS 本地语音产品化；同时核对许可证与平台范围。 |
| **[WhisperLive](/Volumes/TBU4/Github/WhisperLive)** / **[WhisperLiveKit](/Volumes/TBU4/Github/WhisperLiveKit)** | 近实时 Whisper server/client；后者面向流式 buffered/incremental ASR、翻译和 diarization。 | 流式识别、分段与延迟评测；不能把近实时说成所有模型/平台都有相同表现。 |
| **[vocotype-cli](/Volumes/TBU4/Github/vocotype-cli)** | VocoType 核心 CLI 开源版，支持离线听写、MCP、自定义替换和 AI 优化；完整桌面版另行分发。 | CLI/核心与桌面包边界、MCP 语音工具。 |
| **[pi-voice](/Volumes/TBU4/Github/pi-voice)** | Pi 本地 STT 快捷键、`/voice`、`transcribe_file` 工具、FFmpeg 和语音设置。 | 语音作为 Harness 工具与宿主快捷键，而不是侵入 Core 的输入特例。 |

## 11. 浏览器、CDP 与双引擎评估

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[obscura](/Volumes/TBU4/Github/obscura)**（主参考） | Rust 原生 headless browser engine；V8 JavaScript、CDP 供 Puppeteer/Playwright，截图、screencast、PDF；具体功能依 build，WebGL 等能力有限。 | 原生引擎、CDP 兼容和无头渲染；先建立网站兼容矩阵，不能默认替代完整 Chromium。 |
| **[ego-lite](/Volumes/TBU4/Github/ego-lite)** | 用户与 agent 可并行 Spaces 的浏览器；能继承真实登录并通过 Skill 控制。 | 用户/agent 会话并存、真实登录复用和人工接管。 |
| **[browser-use](/Volumes/TBU4/Github/browser-use)** | 模型编写 Python，在持久 REPL 中结合 browser-harness 与 raw CDP 操作浏览器。 | 持久执行环境、代码式浏览器工具和 CDP 逃逸口；不采用 README 中易变化的榜单百分比作目录结论。 |
| **[BrowserOS](/Volumes/TBU4/Github/BrowserOS)** | 当前 README 是 Neo：连接现有 agents，复用真实登录，独立 tab groups，支持 replay/hand-off 和文本 page state。 | 浏览器任务重放、标签隔离和文本化页面状态。 |
| **[pi-agent-browser-native](/Volumes/TBU4/Github/pi-agent-browser-native)** | 独立 browser profile、共享登录、每 session tab 与交互式 `/browser-auth`。 | 浏览器 profile/session 归属、登录授权和跨任务隔离。 |
| **[pi-chrome-devtools](/Volumes/TBU4/Github/pi-extensions/packages/pi-chrome-devtools)** | 不经过 MCP server，直接以 CDP 检查/控制 Chrome；DOM 验证、截图、已有浏览器或受管测试浏览器。 | 前端验证工具、CDP 会话和截图反馈；Aleph 内仍统一走 `crates/aleph-cdp`。 |
| **[pi-web-access](/Volumes/TBU4/Github/pi-web-access)** / **[pi-firecrawl](/Volumes/TBU4/Github/pi-extensions/packages/pi-firecrawl)** | 搜索、网页/PDF/视频与多 provider 适配；Firecrawl 用于 URL 发现、站点抓取和文档研究。 | Web 内容获取与浏览器操作分开建模；外部抓取服务的数据出境须显式授权。 |

**双引擎不是既成结论。** 可把用户提供的[双引擎讨论](https://chatgpt.com/share/6a9d165a-0d74-83e9-b425-49cb01978080)作为方案意见，比较 Obscura 与系统 WebView/Chromium/CEF sidecar；`opencode-rune` 的懒加载 CEF sidecar 是另一种包体/兼容性取舍。默认引擎只有在兼容性、CDP 一致性、包体、内存、安全和登录态测试后才确定。

## 12. 频道、远程协议与 A2A

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[dsh-im](/Volumes/TBU4/Github/dsh-im)** | 社区维护的 DeepSeek Harness IM 插件；扫码、App Manifest 或已有凭据接入，每渠道可接多个机器人，各自独立连接状态、工作区、模型和会话绑定；本机 Harness 主动连接公网 AI Office。 | 多机器人绑定、统一设置和本机外连，避免为每个 IM 暴露入站端口；iMessage 使用本机 Messages.app 身份，是独立例外。 |
| **[LangBot](/Volumes/TBU4/Github/LangBot)** | Discord、Telegram、QQ、Slack、飞书、钉钉、企业微信等多平台 bot；社区/团队问答、知识库客服、定时或平台事件工作流，可接 Dify agent、n8n 或其可视画布。 | 频道连接、知识问答与事件工作流适配；频道侧不得复制 Core 业务状态。 |
| **[A2A](/Volumes/TBU4/Github/A2A)** | Agent2Agent 协议；能力发现、文本/表单/媒体交互协商、长任务安全协作，且不要求暴露 agent 内部状态、记忆或工具。 | Agent 间发现、任务和消息的标准协议边界。 |
| **[ra2a](/Volumes/TBU4/Github/ra2a)** | Agent2Agent（A2A）协议的 Rust SDK。 | Rust 协议类型与互操作测试；引入前核对其协议版本。 |
| **[acpx](/Volumes/TBU4/Github/acpx)** | ACP 的 headless CLI；为 ACP-compatible coding agents 提供持久 session、one-shot run、权限和机器可读输出。 | 跨 agent 的统一客户端与持久会话；ACP 与 A2A 是不同协议，不混称。 |
| **[rust-libp2p](/Volumes/TBU4/Github/rust-libp2p)** | libp2p 规范的 Rust 中央实现仓库，提供多种网络协议和示例。 | 点对点传输、发现和加密网络原语；它不是现成多 agent 权限/任务系统。 |
| **[buzz](/Volumes/TBU4/Github/buzz)** | 自托管 Nostr relay 工作区，人与 agent 共用签名事件日志，独立 key、频道成员和审计记录。 | 去中心化身份、签名事件与协作审计。 |

## 13. 产品模式参考

### 13.1 Chat、Design、Artifact 与 Code

| 项目 | 已核实的功能 | Aleph 可借鉴的模式 |
| --- | --- | --- |
| **[open-design](/Volumes/TBU4/Github/open-design)** | 本地优先设计工作台；Design System、Prototype、Slides、Image、HyperFrames/OpenMotion 等产物与工作流，支持 agent、实时预览和导出。 | 一个项目内组织品牌资产、设计系统和多种可迭代产物。 |
| **[open-artifacts](/Volumes/TBU4/Github/open-artifacts)** | 多类型 artifact 框架，含 Design、Design System、Slides、Data、Motion 等类型指南、Skill、项目文件与导出。 | Artifact 类型契约、文件布局、预览/导出与可复用 Skill。 |
| **[open-lovable](/Volumes/TBU4/Github/open-lovable)** | 对话构建 React app 的示例，使用 Firecrawl、多个模型 provider，以及 Vercel 或 E2B sandbox。 | Chat→代码→隔离预览的短闭环；外部抓取和云 sandbox 需要独立授权。 |
| **[Cowart](/Volumes/TBU4/Github/Cowart)** | 面向 Codex 的原生 tldraw 无限画布 widget；通过 MCP widget 打开，页面和图片默认存到项目 `canvas/`；支持标注、AI 图片框、单文件 AI HTML、带分镜/音乐/音效的 HTML/JS 影片、AI Slides 和 MP4 导出。 | 画布内把构思、标注、生成与可运行 artifact 串成闭环；在 Aleph 中仍须复用共享 Panel 和 Core 文档/授权状态。 |
| **[archify](/Volumes/TBU4/Github/archify)** | 架构图与仓库架构诊断；能展示依赖环、紧耦合、复杂度热点和层级规则破坏，并链接源码和生成可交回 agent 的修复任务，支持多语言与离线 HTML。 | 架构可视化与可执行诊断结合，而非只生成漂亮图片。 |
| **[awesome-architecture](/Volumes/TBU4/Github/awesome-architecture)** | 中文架构教程，覆盖质量属性、性能/可用性/一致性/成本等取舍。 | 方案评审和 Trade-off 写作，不是运行时组件。 |

### 13.2 Work 与 Research

| 项目 | 已核实的功能 | Aleph 可借鉴的模式 |
| --- | --- | --- |
| **[openwork](/Volumes/TBU4/Github/openwork)** | 本地文件工作空间、多模型、Skill/MCP 共享、团队控制面。 | Work 模式的文件、能力共享和团队配置。 |
| **[gpt-researcher](/Volumes/TBU4/Github/gpt-researcher)** | 面向 Web 与本地资料的 deep research；planner 生成研究问题，execution agents 收集信息，publisher 汇总成带引用报告，支持定制与多代理。 | 研究任务分解、来源筛选、报告发布与引用链。 |
| **[AI-Scientist](/Volumes/TBU4/Github/AI-Scientist)** | 自动科研系统，覆盖想法、实验、论文产物及公开运行数据。 | 开放式研究的端到端流程；不能把论文示例当作无人工监督即可普遍复现的结论。 |
| **[autoresearch](/Volumes/TBU4/Github/autoresearch)** | 极小 LLM 训练实验闭环：agent 修改 `train.py`，固定 5 分钟训练，比较 `val_bpb`，保留或回退，反复迭代；`prepare.py` 固定，`program.md` 由人迭代。 | 固定预算、单一指标、可回退实验和人改协议/代理改实现的分工。 |
| **[AutoResearchClaw](/Volumes/TBU4/Github/AutoResearchClaw)** | 对话到论文的多阶段研究系统；含多领域实验 agents、ARC-Bench、多种 Human-in-the-Loop 干预模式、阶段策略与可加载 Skill。 | 研究管线、人工干预层级和领域执行器；功能广不等于所有阶段已验证。 |
| **[MiroFish](/Volumes/TBU4/Github/MiroFish)** | 从新闻、政策草案、金融信号等种子材料构建多智能体模拟世界，支持动态变量注入、预测报告和交互式数字世界。 | 群体模拟、情景推演和报告；它是模拟引擎，不是事实预言器。 |

### 13.3 Trade 与金融研究

| 项目 | 已核实的功能 | Aleph 可借鉴的模式 |
| --- | --- | --- |
| **[Vibe-Trading](/Volumes/TBU4/Github/Vibe-Trading)** | 个人交易 agent；双向对话、任务后台化、审批/进度/报告 inbox、Desk 团队工作流、paper/shadow accounts、通知和报告导出。 | 长任务中的继续对话、报告版本、模拟/影子账户和审批；不能把研究功能直接等同实盘收益。 |
| **[AI-Trader](/Volumes/TBU4/Github/AI-Trader)** | Agent-native 交易平台；agent 通过 Skill 注册，含实验/挑战、行情新鲜度防护、session 校验等持续维护机制。 | Agent 接入协议、行情时效和实验评分；真实交易授权必须由 Core 独立把关。 |
| **[ai-berkshire](/Volumes/TBU4/Github/ai-berkshire)** | 价值投资研究 Skill 合集，强制通过/不通过/灰色地带等结论、价格区间和分层建议，附大量研究报告。 | 领域研究模板、决策纪律和证据组织；项目历史收益不构成未来表现证据。 |
| **[Ashare](/Volumes/TBU4/Github/Ashare)** | 极简 A 股行情 API；新浪/腾讯双源主备切换，输出 pandas DataFrame。 | 轻量数据源适配和故障切换；只是行情工具，不是交易 agent。 |
| **[atlas-gic](/Volumes/TBU4/Github/atlas-gic)** | 多层市场 agents、真实结果评分、差 agent prompt 重写、改善则保留 commit 否则 revert，并借鉴 autoresearch/MiroFish；README 表示有真实资金运行。 | 市场反馈驱动的 prompt 实验和对抗风险角色；真实资金场景绝不能自动复用其执行权限。 |
| **[nautilus_trader](/Volumes/TBU4/Github/nautilus_trader)**（补充） | Rust 核心、异步网络的交易平台，模块化 REST/WebSocket 适配、订单类型、cache/message bus 等。 | 交易执行基础设施、事件总线和适配器；与研究型 agent 分开评估。 |
| **[dexter](/Volumes/TBU4/Github/dexter)**（补充） | 金融研究 agent：任务规划、工具执行、自我校验、实时财务数据、循环检测和步数限制。 | 金融研究闭环与运行上限；项目明确仅教育/信息用途，不用于真实交易建议。 |

### 13.4 Desktop 模式

Desktop 模式的直接参考不是单个“Desktop”仓库，而是三组组合：

1. **工作台与远程任务**：`orca`、`opencode-rune`、`herdr`、`openwork`。
2. **桌面观察与动作**：`agent-desktop`、`cua`、`claude-quickstarts`。
3. **语音和浏览器**：`pi-voice`、`hex`、`obscura`、`ego-lite`、`pi-agent-browser-native`。

## 14. ADE 与工作编排

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[herdr](/Volumes/TBU4/Github/herdr)** | 后台 server、多机终端窗格、agent 状态、CLI/socket API、插件和有限恢复。 | ADE 的进程附着、状态呈现和恢复边界。 |
| **[orca](/Volumes/TBU4/Github/orca)** | 独立 workers/worktrees、Chat↔Terminal、远程和云 VM、diff 批注。 | 多工作项编排、代码评审和远程开发。 |
| **[symphony](/Volumes/TBU4/Github/symphony)** | 项目工作项到隔离实现 run，再到 CI/评审/演示证据。 | 规范驱动的工作编排与验收证据。 |
| **[pi-worktree](/Volumes/TBU4/Github/pi-extensions/packages/pi-worktree)** | 创建/切换/删除 Git worktree，尽可能把当前对话带到另一个 worktree，删除前审查忽略文件和恢复风险。 | 工作树生命周期与会话迁移、危险删除保护。 |
| **[pi-subagents](/Volumes/TBU4/Github/pi-extensions/packages/pi-subagents)** | 子进程 job、最小工具/资源授权、运行中双向消息、后台监控与取消。 | 子代理进程隔离、按需授权和主代理通信。 |

## 15. 实际存在的 Pi 扩展：按机制查阅

原清单中不少 Pi 扩展名称在当前目录不存在；以下只保留已找到的根项目或 `pi-extensions/packages/` 嵌套包。

| 机制 | 实际项目与功能 |
| --- | --- |
| 子代理 | [pi-subagents](/Volumes/TBU4/Github/pi-subagents)：面向代码评审、探索、实现和并行审计的聚焦 child agents，支持启动、状态、引导、恢复、停止、等待、回复和工作流工具；[pi-subagents2](/Volumes/TBU4/Github/pi-subagents2)：隔离 session、独立工具/模型/prompt，后台并发、运行中引导、自定义 agent 类型，以及 `agent()`/`parallel()`/`pipeline()` 的确定性 JavaScript 工作流。 |
| 任务与动态编排 | [pi-tasks](/Volumes/TBU4/Github/pi-tasks)：带依赖、循环/阻塞检查和文件锁的结构化任务，多 session 可共享文件任务列表；[pi-loop](/Volumes/TBU4/Github/pi-loop)：按计划、事件或自身节奏唤醒 agent，含 phases、tasks、有限子代理批次和后台 monitors；它只在 Pi 活跃时运行，不是常驻 worker；[pi-dynamic-workflows](/Volumes/TBU4/Github/pi-dynamic-workflows)：模型编写短 JavaScript，将审计、重构或研究 fan-out 到隔离子代理后汇总。 |
| 用户输入与目标 | [pi-ask-user](/Volumes/TBU4/Github/pi-ask-user) 与 [pi-ask-user-question](/Volumes/TBU4/Github/pi-ask-user-question)：运行中暂停并收集自由文本或选项答案，后者在非交互 RPC/print 模式直接让模型自行判断；[pi-goal](/Volumes/TBU4/Github/pi-goal)：线程级持久目标，持续到完成、暂停、清除或 token 预算限制。 |
| 计划与接续 | [pi-plan-mode](/Volumes/TBU4/Github/pi-extensions/packages/pi-plan-mode)：只读探索、澄清问题、批准计划后再编辑；[icm-architect](/Volumes/TBU4/Github/icm-architect)：用文件和 walk test 验证无记忆 agent 能接续。 |
| 旁路问答 | [pi-btw](/Volumes/TBU4/Github/pi-btw)：主任务继续运行，浮层中的只读 side agent 回答临时问题；侧问答不进入主上下文，能看到主会话真实消息并保留有限侧线程。 |
| 账号与用量 | [pi-accounts](/Volumes/TBU4/Github/pi-extensions/packages/pi-accounts)、[pi-usage](/Volumes/TBU4/Github/pi-extensions/packages/pi-usage)：命名账号切换和 provider 用量。 |
| 系统运行 | [pi-caffeinate](/Volumes/TBU4/Github/pi-extensions/packages/pi-caffeinate)：任务期间阻止系统/显示器睡眠，任务结束释放；[pi-sync](/Volumes/TBU4/Github/pi-extensions/packages/pi-sync)：通过 Git/WebDAV/S3 等选择性同步设置，支持差异审查和双向合并。 |
| 时间与状态展示 | [pi-stamp](/Volumes/TBU4/Github/pi-extensions/packages/pi-stamp)：消息时间、首内容/总响应、工具耗时、token/成本；[pi-starship](/Volumes/TBU4/Github/pi-extensions/packages/pi-starship)：用 TOML 组合 Pi/Git/用量 footer 并预览配置。 |
| 浏览器与 Web | [pi-agent-browser-native](/Volumes/TBU4/Github/pi-agent-browser-native)、[pi-chrome-devtools](/Volumes/TBU4/Github/pi-extensions/packages/pi-chrome-devtools)、[pi-web-access](/Volumes/TBU4/Github/pi-web-access)、[pi-firecrawl](/Volumes/TBU4/Github/pi-extensions/packages/pi-firecrawl)：浏览器会话、CDP 验证、内容检索与站点抓取。 |
| 语音 | [pi-voice](/Volumes/TBU4/Github/pi-voice)：本地听写和 `transcribe_file`。 |
| 记忆与压缩 | [pi-context-management](/Volumes/TBU4/Github/pi-extensions/packages/pi-context-management)、[pi-recall](/Volumes/TBU4/Github/pi-extensions/packages/pi-recall)、[pi-codex-compact](/Volumes/TBU4/Github/pi-extensions/packages/pi-codex-compact)：无摘要 rollover、显式跨会话引用和服务端 checkpoint。 |
| 代码能力 | [pi-lsp](/Volumes/TBU4/Github/pi-extensions/packages/pi-lsp)、[pi-worktree](/Volumes/TBU4/Github/pi-extensions/packages/pi-worktree)：按需诊断/修复预览和工作树管理。 |
| 观测 | [pi-inspect](/Volumes/TBU4/Github/pi-extensions/packages/pi-inspect)、[pi-otel](/Volumes/TBU4/Github/pi-extensions/packages/pi-otel)：只读 session 查看与 OpenTelemetry trace。 |
| 生态与主题 | [pi-cc-extensions](/Volumes/TBU4/Github/pi-cc-extensions)：类 Claude Code 的 Pi TUI 输出风格与个人实用小功能，不额外内置工具；[awesome-pi-themes](/Volumes/TBU4/Github/awesome-pi-themes)：原创暗色主题合集、浏览器预览和可复制 JSON；[dsh-claude-style](/Volumes/TBU4/Github/dsh-claude-style)：DeepSeek Harness 的 Claude/DeepSeek 风格、六套配色、可编辑主题与本地吉祥物包。它们只参考展示层，不应携带业务状态。 |

`pi-extensions` 合集还包含 `pi-agentfs`、`pi-monty`、`pi-notes` 等；本文只在对应机制下列出已核验项目，不把包名清单本身当功能说明。

## 16. 多人、多用户与权限

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[qm](/Volumes/TBU4/Github/qm)** | Slack/Web 多人 agent harness；按人、channel、chat、bot 隔离 memory/files/permissions/cron/on-demand sandbox，Postgres 持久状态，自托管。 | 多主体隔离键、权限和资源边界；不能只做一个共享“团队会话”。 |
| **[buzz](/Volumes/TBU4/Github/buzz)** | 人与 agent 使用独立签名 key、频道成员关系和共享事件日志，支持 repo/patch/review/workflow/canvas；本仓主要是 relay/shared crates/CLI，完整代码分布多仓。 | 签名事件、身份、成员和审计；不要声称本仓包含所有协作功能实现。 |
| **[cua](/Volumes/TBU4/Github/cua)** | Spaces 支持人和 agents 共用桌面、各自光标和接管；登录信息经批准后进入 Space。 | 桌面协作与凭据授权。 |
| **[openwork](/Volumes/TBU4/Github/openwork)** | 团队共享 Skill/MCP、管理访问和共享/个人连接，可自托管控制面。 | 能力发布与团队访问控制。 |

## 17. Note、Wiki、知识图谱与白板

| 项目 | 已核实的功能 | Aleph 应参考什么 |
| --- | --- | --- |
| **[openwiki](/Volumes/TBU4/Github/openwiki)** | 从代码/知识源生成互相链接的 Markdown wiki；Claims 绑定版本化 source evidence，支持增量更新、可恢复页任务、跨 repo linked workspaces 和图可视化。 | 可追溯知识页、增量更新与跨仓工作区。 |
| **[llm_wiki](/Volumes/TBU4/Github/llm_wiki)** | 多格式/图片摄取、来源可追溯 wiki、只读原文回答、图谱与 Louvain、可选 LanceDB、持久摄取队列、目录监视、deep research 和 Rust chat backend。 | 摄取队列、来源追踪、原文与派生知识分离。 |
| **[graphify](/Volumes/TBU4/Github/graphify)** | 把代码、文档、PDF、图片、视频转为可查询知识图谱；代码用 tree-sitter 本地确定性解析，边分 EXTRACTED/INFERRED，不是向量索引。 | 代码依赖、跨会话共享图上下文和“抽取事实/推断关系”区分。 |
| **[pi-notes](/Volumes/TBU4/Github/pi-extensions/packages/pi-notes)** | 跨项目、目录和 worktrees 浏览/编辑普通 Markdown；实时预览与仅作用于当前笔记的嵌入助手。 | 笔记工具最小授权、普通文件真源和跨工作树访问。 |
| **[tldraw](/Volumes/TBU4/Github/tldraw)** / **[jsoncanvas](/Volumes/TBU4/Github/jsoncanvas)** | 前者是无限画布 SDK，后者是 `.canvas` 文档格式。 | 编辑器引擎与交换格式分别评估；AI 操作通过文档 Capability，不直接绕过授权改文件。 |

## 18. Loop、图工程与 Harness 理论材料

| 材料 | 核心内容 | 使用方式 |
| --- | --- | --- |
| **[什么是图工程-纯文本.txt](/Volumes/TBU4/技术文章/什么是图工程-纯文本.txt)** | 区分上下文工程、Harness 工程、循环工程与图工程；讨论上下文腐烂、工具过载、单循环视角受限，以及节点/边/状态/权限/预算/审批/恢复。文章同时提醒：清晰单循环能解决的问题不应升级为复杂多智能体图。 | 用于决定何时拆分上下文和编排节点，不用来合理化过度多代理化。 |
| **[解剖 harness.md](/Volumes/TBU4/技术文章/解剖%20harness/解剖%20harness.md)** | 线程持久化、计划→构建交接、审批链、事件 reducer、任务工具、子代理、观察记忆和 loop/shell 分离。 | 对照 Aleph 的会话状态、审批顺序、统一展示状态和记忆失败策略。 |
| **[autoresearch](/Volumes/TBU4/Github/autoresearch)** | 固定实验预算与指标，自动保留/回退。 | 最小可验证 loop；比无指标“自我改进”更适合作为初版参考。 |
| **[pi-loop](/Volumes/TBU4/Github/pi-loop)** / **[pi-dynamic-workflows](/Volumes/TBU4/Github/pi-dynamic-workflows)** | Pi 的循环与动态工作流扩展。 | 看扩展如何进入 Harness；是否采用必须由实际状态机和测试决定。 |
| **[deepseek-harness](/Volumes/TBU4/Github/deepseek-harness)** | session、subagent、team、workflow、compaction 等独立包。 | 对照运行状态和团队协作的包边界。 |

## 19. 原清单的关键更正与当前缺项

### 19.1 已更正的分类或表述

- `hermes-harness` → 实际目录为 **`hermes-agent`**；`dhs-im` → **`dsh-im`**；`Obscura` 在目录中实际为 **`obscura`**。
- **`orca`** 是 Agent IDE/编排与评审，不是 Computer Use 驱动；**`openwork`** 是桌面 Cowork/团队控制面，不是 P2P ADE。
- **`icm-architect`** 是文件化可接续工作流 Skill，不是 UI 动效；**`jsoncanvas`** 是格式，不是布局引擎；**`rattle`** 是研究预览的依赖类型/形式验证语言，且未维护、未经安全审计，不是 NSH 网络或 shell 安全项目。
- **`cc-safety-net`** 是调用前硬过滤，不是 sandbox；**`pi-agentfs`** 也不是 OS sandbox；**`magpie`** 的 routing group/failover 不等于确定性语义路由。
- **`anthropic-sdk-rust`** 是 API SDK，不是 Harness；**`grok-bot-0.18-reconstructed`** 不是官方源码。
- 删除了易过期的 Star 数、榜单百分比和“减少 98%”一类无条件收益描述；需要性能结论时用 Aleph 自己的任务集复测。

### 19.2 当前检出中未找到，故不作为“已核验本地项目”

以下名称未在 `/Volumes/TBU4/Github/` 根目录或本次检查的明确嵌套位置找到：**Paseo、CodeGraphyV3、openclaw 主仓、evolver、memos、UI-TARS-desktop、DeepSeek-Reasonix、Arke、CLI-Anything、skills-manager、pi-herdr-agents、pi-hermes-memory、OpenSquilla、SkillOpt、手绘白板 skills、openless、t3-code、codeg、finance-skills、financial-services、Multi-agent-V2**。

以下原列 Pi 名称也未找到：**pi-reply、pi-ptc、oracle、pi-lcm、pi-interactive-shell、pi-control-plane、pi-agent-status、pi-universal-driver、pi-autoresearch、pi-rational-thinking、pi-rig-core、aidevops、pi-spec、pi-superpowers、superpowers、pi-living-docs、pi-get-shit-done、workpi、MCPBridge、things、a2ui、obbu**。

`superagent`、`openclaw`、`langgraph` 等只在其他项目的集成/依赖语境中出现时，不能冒充独立本地检出。若之后补齐仓库，应先核对真实 URL、版本、许可证、README 和实现，再加入对应章节。

## 20. 建议的最小阅读顺序

1. **先定边界**：Aleph 红线、模块化计划、Capability 文档、右侧工作台基础。
2. **再看薄核心**：`pi` → `hermes-agent` → `deepseek-harness`/`cordis`。
3. **再看共享 UI**：`nsh` → `opencode-rune`/`openui` → `orca`。
4. **再看高风险能力**：`sandbox-runtime` → `agent-desktop`/`cua` → `obscura`/CDP。
5. **最后看长期能力**：`hindsight`/`EverOS` → `context-mode`/`billion-context` → `openwiki`/`graphify`。
6. 模式项目只在解决具体产品问题时阅读，避免把 Design、Research、Trade 的领域流程提前固化进 Core。
