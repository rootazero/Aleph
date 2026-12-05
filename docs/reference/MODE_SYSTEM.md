# 会话模式 / Session modes · Chat, Work, Code, Design

> 2026-07-21 落地（v1）；同日 v2 深化轮（Workflow 调研 4 路 + 审计 3 路 + 对抗验证，
> 19 项确认发现全部修复/落地）。Spec 与 v1 调研母本见
> [docs/superpowers/specs/2026-07-21-chat-work-code-mode-system.md](../superpowers/specs/2026-07-21-chat-work-code-mode-system.md)。

## 1. 是什么 (What)

`SessionMode` 提供 Chat、Work、Code、Design，默认 Work。模式影响下一轮的工具呈现和提示语，执行权限由 `ExecTier`、`tool_permissions` 和沙箱裁决。

`SessionMode` offers Chat, Work, Code, and Design, with Work as the default. Mode shapes the next turn’s tool presentation and prompt. `ExecTier`, `tool_permissions`, and the sandbox govern execution authority.

| | chat 聊天 | work 工作（默认） | code 编码 | design 设计 |
|---|---|---|---|---|
| 定位 / Workflow | 对话与记忆 / Conversation and memory | 多步骤工作与交付 / Multi-step work and deliverables | 软件开发 / Software development | 视觉需求、预览、迭代与交付 / Visual brief, preview, iteration, and delivery |
| 工具呈现 / Tool presentation | 开发和操作类工具按需发现 / Discover development and operational tools on demand | 标准目录 / Standard catalog | `apply_patch`、`ctx_search`、`codemode` 与 `code_worker_*` 常驻 / Keeps the editing, search, composition and worker tools in the initial catalog | 预览、Canvas、文件编辑和发布工具常驻 / Keeps preview, canvas, editing, and publishing in the initial catalog |

`artifact_publish` 在所有模式保留。`tool_search` 可晋升延迟工具。右栏继续展示当前会话的产物和 Canvas。 / Every mode retains `artifact_publish`. `tool_search` can promote deferred tools. The workspace continues to show the conversation’s artifacts and canvas. [设计工作流 / Design workflow](DESIGN_WORKFLOW.md)

**匹配语义（v2）**：族条目在 `_` 词边界匹配（`matches_family`——`desktop` 命中 `desktop`/`desktop_som`，
永不命中 `desktops`；`goal` 不误伤 `goals_list`）；**MCP 限定名（`{server}__{tool}`）整体豁免**内建表
（operator 的 server id 不得与族词撞车；MCP 延迟有自己的旋钮 `[tools] defer_mcp_tools`）；
`media_understand`（多模态理解）在 chat（用户贴图）与 code（截图调试）均**刻意保留**——所以 media 用精确名不用族。

永不延迟的生命线：`tool_search` / `get_tool_schema` / `ask_user` / `session_set_mode` / `self_config`
（`NEVER_DEFER`——延迟发现机制本身会把模型困死在分区里）。`session_set_mode` 同时**常驻默认核**
（R8 一步开关不藏在 get_tool_schema 往返后面）。`tool_search` 在 deferred 层非空且披露启用时
由 `src/gateway/execution_engine/run_loop/inner.rs` 推进本请求的 core 集——它注册于 schema 快照**之后**（collapsed-but-unsnapshotted
类第三成员，见 `default_core_tools` 不变量注释），折叠它会让模型被指向一次必然 miss 的快照查询。

## 2. 红线定位 (Redline Position)

- **R10 渐进披露例外的标准形状**：不看消息内容的静态分区（用户选择 + 工具名/族前缀），
  加载/晋升决策 100% 由模型经 `tool_search`/`get_tool_schema` 发起；落在工具呈现层
  （`DeferredTools` + `ProgressiveDisclosureRewriter` 两套**既有机制的输入端**），
  `src/harness/` **零行**（budget.rs 棘轮验证通过）。
- **禁止**：任何按消息内容推断/切换模式的代码（R7/R10-#2）。模式只来自：用户 pill、
  `[policies] mode` 全局默认、Panel/TUI `/mode` 命令、或模型的 `session_set_mode` 工具调用（用户要求时）。
- **调研收敛**（Codex/Claude/Kimi/Cursor/Zed/Copilot/Continue/Roo 等 20+ 产品）：
  模式的首要杠杆是工具可用面；能力模式与自治度是两根不可混淆的正交旋钮；composer
  是模式切换器。

## 3. 代码锚点 (Anchors)

**单一源**：`src/config/types/policies/session_mode.rs` —— `SessionMode` + `MODE_SESSION_KEY`
(`"session_mode"`) + `from_id/id` + `builtin_modes()`（只发 id，copy 归 Panel，R4/R6）+
`prompt_line()` + `subagent_prompt_line()`（子代理短版，无 session_set_mode 契约句；copy 与分区表
同文件，R9）+ 分区表（`CHAT_CORE_SUBTRACT`/`CODE_CORE_ADD`/`*_DEFER_FAMILIES`/`*_DEFER_EXACT`/
`NEVER_DEFER` + `matches_family` 词边界匹配 + `__` MCP 豁免）。`effective_core_tools` 的 Chat 减法
带**空核守卫**：configured 非空/非通配时减空回退 configured 原样——空集是下游"披露关闭"哨兵，
减空会让 chat 反而比 work 更肥（escape hatch 必须 operator 显式）。

**孪生管道**（与 exec_tier / think_level 逐点同构）。⚠️ **别在这里维护一个数目**：这一族
2026-08-11 起有**五根**——`exec_tier` / `session_mode` / `think_level` / `memory_mode`
（`turn_memory.rs`）/ `model_pin`（`turn_model.rs`，写者只有 `select_model` 工具）。加第六根的
清单与它们各自漏过的那一步见 [SESSION_KNOBS.md](SESSION_KNOBS.md) 与 [FEATURE_LOCATOR §5.23](FEATURE_LOCATOR.md)：
`think_level` 走完 1–4 步却**一个客户端面都没有**，于是它被强制了很久而没人看得见。

1. 载体入口：`chat.send`/`agent.run` 顶层 `mode` 参数（`SendParams.mode` → `AgentRunParams.mode`，
   `src/gateway/handlers/chat.rs` + `src/gateway/handlers/agent.rs`，双入口 `server_init.rs` 同步）；
2. 校验+stamp：`build_run_request`（`src/gateway/handlers/agent.rs`，未知 id fail-loud）→
   `RunRequest.metadata[MODE_SESSION_KEY]`；
3. 每轮解析：`src/gateway/execution_engine/turn_mode.rs::{resolve_turn_mode,resolve_session_mode}`
   （request > session > global，stamp-on-carry best-effort，malformed fail-soft；无 channel clamp——
   模式非安全边界）。**slash 快路径同源**：`slash_command.rs::slash_gate_reason` 在 tier 解析旁同跑
   mode/think 解析（取值弃用、只为 stamp-on-carry 副作用——快路径就是这一 turn，骑在 slash 消息上的
   模式选择不得静默丢失）；
4. 会话持久：`identity_meta.custom["session_mode"]`；`sessions.patch` 配对校验
   （`src/gateway/handlers/session/db_handlers/modify.rs`，null=清除跟随全局）+ 列表投影 `aleph_protocol::SessionListRow.mode`（2026-09-02 起；alephcore 自己的 `SessionInfo` 已删）
   （`db_handlers/{query,types}.rs`）。

**分区落点**（`src/gateway/execution_engine/run_loop/inner.rs`）：`mode_core_tools = session_mode.effective_core_tools(...)`
喂进两处 `build_request_tool_service` 与 SchemaLookupTool 注册门；mode 延迟名并入
`DeferredTools` 构造集（与 `defer_mcp_tools` 同一 Arc，`ToolSearchTool` 晋升路径不变）；
ToolSearchTool 注册处把 `tool_search` 推进 `mode_core_tools`（披露启用时——快照豁免类第三成员）。
**子代理继承**：子代理经 `parent_view_for_children` 继承父 turn 的分区面，非 Work 模式时
`SubagentTool::with_session_mode` 沿 strategy 同缝把 `subagent_prompt_line()` 焊进子 prompt
（`SpawnRequest.session_mode` → `PromptBuilder::with_session_mode` 后置焊接；Work=恒等分区跳过，
子 prompt 字节等价）。

**prompt line**：`FlowRequest.envelope`（[`TurnEnvelope`](FEATURE_LOCATOR.md#23-context-模式-context-mode--codex-风格)，
与 `exec_tier` / `cwd` 同一结构体）→ `HarnessRunner::run` 参数 → `resolve_prompt_context` →
`ResolvedContext.session_mode` → **`OperatingEnvelopeLayer` @1758（Dynamic）**
（`Usage mode:` 行，紧邻 `Approval mode:` 行）。

> ⚠️ 2026-07-26 起这两行**不在** `SecurityLayer` @600。那层不覆写 `stability()`＝默认 **Stable**，
> 即**可缓存前缀**；而模式/档位是**每轮可翻的旋钮**（composer pill / `session_set_mode` /
> `self_config`）。第 40 轮翻一次 pill 就改写 Stable 区一个字节 → 整段会话的 provider 前缀缓存
> 作废（历史从 0.1× 读变 1.25× 写）。不能直接把 @600 翻 Dynamic（`stable_layers_come_before_dynamic`
> 禁止两区交错），故两行搬进 `## Operating Envelope`（`src/thinker/layers/operating_envelope.rs`）。
> prompt 总字节不变，只换缓存分区。加新的"每轮可变"提示行时**默认放这里**，别放 `SecurityLayer`。

**R8 工具**：`src/builtin_tools/sessions/set_mode_tool.rs`（`session_set_mode`，
镜像 `session_rename` 的 8 个注册点：definitions/groups/struct_def/constructor/
optional_tools/tool_registry_impl dispatch/sessions mod/别名无）。v2：描述携带
whenToUse 目录（chat=快问答 / work=通用多步 / code=repo 工程）+ "下轮生效、切后收尾当轮" 契约
+ "用户要求才调用、任务明显超出当前模式时可**建议**"（Roo whenToUse + Cline 提案语义收敛）；
并已入 `default_core_tools`（schema 常驻）。

**全局默认 / Global default** — `[policies] mode` 接受 `chat`、`work`、`code` 或 `design`。`config.get_tool_permissions` 提供 `mode` 与 `modes`，`config.update_tool_permissions` 更新默认值。 / `config.get_tool_permissions` projects the default and catalog. `config.update_tool_permissions` updates the default.

**Panel 与 TUI / Panel and TUI**

- NSH Panel 提供模式选择器。Panel 和 TUI 从 Core 的 `commands.list` 发现 `/chat`、`/work`、`/code` 和 `/design`，并提供 `/mode` 查询、`/mode <id>` 切换和 `/mode default` 清除覆盖。`/mode` 的模式 ID 按 Core 目录精确匹配，带多余参数的直接别名显示用法。 / The NSH Panel composer offers a mode picker. Panel and TUI discover the four direct aliases through Core’s `commands.list`. Both provide mode help, selection, and reset through `/mode`. Mode IDs supplied to `/mode` match the Core catalog exactly. Direct aliases with extra arguments show usage. [Panel](../../interfaces/panel/modules/Chat.tsx) · [TUI](../../interfaces/tui/src/tui/commands.rs)
- 草稿在首个请求中携带显式模式。已持久化会话经 `sessions.patch` 写入 `metadata.session_mode` 并确认读回，活跃轮次返回 `SESSION_BUSY`。`stream.session_updated` 提示客户端刷新。首轮结束后若存储值不同，客户端显示 Core 读回值并提示重新选择。模型可通过 `session_set_mode` 为下一轮写入覆盖。 / A draft supplies its explicit mode on its first request. Saved sessions patch and confirm the override, with `SESSION_BUSY` during an active turn. The update event prompts clients to refresh. A first-turn mismatch shows the Core value and prompts the user to select again. The model tool can set an override for the next turn.
- 团队运行固定使用 `teams::run_mode::TEAM_RUN_MODE`（Work）。Core 在会话 patch、入口请求和模型工具中拒绝覆盖，团队成员的工具清单由成员声明提供。/ Team runs use Work. Core rejects mode overrides at the patch, turn ingress, and model-tool boundaries. Member tool declarations define each member’s tool set.

**项目与交付物 / Projects and deliverables**

- 项目会话以历史快照或已验证的房间归属连接工作区。Panel 的 Conversation files 复用 `ProjectWorkspace`，经 `projects.workspace.list` 和 `projects.workspace.read` 显示绑定目录与文件。Gateway 按既有授权和优先级解析显式的单轮 `project_root`。/ The conversation uses its project association to show the bound directory and read files through the existing Project APIs. Gateway resolves an explicit single-turn project root through the existing authorization and precedence rules.
- 模型以 `artifact_publish` 发布交付物，包含可选的离线流程图。用户从 Conversation files 显式打开可信渲染的 HTML，或者保存文件。 / The model publishes deliverables through `artifact_publish`, including optional offline flowcharts. Users can explicitly open trusted rendered HTML or save a file from Conversation files. [Feature Locator](FEATURE_LOCATOR.md) §6.8 · [Design workflow](DESIGN_WORKFLOW.md)

**Code 编排 / Code composition.** Code 模式提供 `codemode` 工具。用 `await describe()` 列出当前作用域的 Capability ID，`await describe(id)` 查看 schema，`await call(id, input)` 读取结构化结果，用 `emit(value)` 返回选中的数据。独立调用可用 `Promise.all`，Core 根据已有并发规则调度。`code_exec` 继续执行普通代码。 / In Code mode, `codemode` exposes scoped discovery and calls from JavaScript. Use `Promise.all` for independent calls and `emit` to return selected JSON. The Core dispatcher applies the normal permissions, concurrency rules, and execution journal to each child. `code_exec` continues to run ordinary code.

QuickJS 每次使用独立 VM。脚本、单个宿主回复和总输出各限 64 KiB，最多 32 条宿主请求、4 个在途子调用，全局 2 个 VM 槽位。每个 VM 堆 32 MiB、栈 512 KiB，时限取上游期限与 30 秒的较早值。 / Each call uses a fresh QuickJS VM. Script, individual host reply, and aggregate output are each limited to 64 KiB. The runtime admits up to 32 host requests and four in-flight calls per script, with two VM slots per Core. Each VM has a 32 MiB heap, a 512 KiB stack, and the earlier of the parent deadline and 30 seconds.

**Worker 候选 / Worker candidates.** `code_worker_start` 最多启动四个 Worker，使用指定的原生模型或已配置的 ACP harness。批次共享一个 Git 基线，每个 Worker 使用独立 worktree。ACP 子进程沿用已配置 harness 的执行权限，worktree 提供 Git checkout 隔离。用同一个 `operation_id` 通过 `code_worker_status` 查询状态。 / A batch starts up to four workers with a selected native model or configured ACP harness. Each worker gets a separate Git checkout at the same base commit. The ACP subprocess uses the configured harness's execution permissions. Query the batch with the same `operation_id`.

通过 Panel 的会话产物或 `artifacts.read_text` 查看候选 Diff。明确选定产物后，`code_worker_apply` 接受产物 ID、绝对目标路径和一个应用操作 ID。目标须属于当前会话受信任的仓库，且工作区干净、HEAD 匹配候选基线。成功变更进入 Git 暂存区。回复丢失时，用相同参数和 ID 查询或恢复，回执无法核实则返回 `uncertain`。 / Review the candidate Diff in Panel or through `artifacts.read_text`. Apply one selected artifact with its ID, the trusted checkout's absolute path, and a distinct application ID. A clean checkout at the candidate base is required. Success leaves staged changes for review. Retry with the same identity and inputs after a lost response. An unprovable result is reported as `uncertain`.

源码 / Source anchors. `src/capability/codemode/{dispatch,runtime}.rs`、`src/capability/code_workers/{batch,candidate,apply,operations,receipts}.rs`。实测和验证范围见 [Code Mode 验证记录 / Code Mode verification](../research/2026-12-05-code-mode-verification.md)。

相关实测 / Verification results · [Work Mode verification](../superpowers/runs/2026-12-05-work-mode-verification.md)

## 4. 模式职责 / Mode boundaries

模型选择、执行审批、推理深度和会话压缩使用各自的配置。工具呈现按请求重建，项目目录和交付物继续使用 Project 与 Artifact 的授权流程。 / Model selection, approvals, reasoning depth, and compaction use their own settings. Tool presentation is rebuilt per request. Project directories and deliverables use Project and Artifact authorization.

**v2 调研沉淀的 backlog（未做，机制已验证过 Aleph 约束）**：一次性 per-message mode
（request 载运不 stamp 的变体，Aider one-shot 形状——现协议 request 恒 stamp）；per-workspace
sticky mode（Claude Code per-folder 记忆形状）；work/code 会话一键旁支 chat 会话（Codex Quick
chat / /side）；transcript 密度档（Normal/Verbose/Summary 纯客户端渲染档，mode 给默认值）；
work 模式右栏 artifacts 台账（files-touched ledger，从工具事件推导、内容盲）；自定义模式
（config 声明的分区表行 {slug,resident±,defer_families,prompt_line}——三内建仍是唯一现实消费者）。

## 5. 排查话术 (Troubleshooting)

- 「为什么这个工具不在列表里」→ 先看会话模式：chat/code 的整族延迟是**软分区**，
  模型 `tool_search` 一次即晋升；exec tier 的 Deny 才是硬隐藏。
- 「模式切了没生效」→ 分区在**下一轮**重建（工具面 per-request 构建）；查
  `resolve_turn_mode` 的三级来源与 `identity_meta.custom["session_mode"]` 实值。
- 「模型切了模式又跳回去」→ v2 已修的 P1 类：Panel 只在首条消息载运 mode；若复发，
  查是否有新 send 路径重新携带了 pill 缓存值（request 优先级会覆盖并重 stamp store）。
- 「MCP 工具被模式收起了」→ 不应发生：`defers_tool` 对含 `__` 的限定名整体豁免；
  真要收 MCP 走 `[tools] defer_mcp_tools`。
- 新增工具族时：想让 chat/code 模式收起它，改 `session_mode.rs` 的族表/精确表**一处**即可
  （族=词边界匹配，想留族内个别成员就学 media：族改精确名枚举）；绝不在别处再建第二张表。
