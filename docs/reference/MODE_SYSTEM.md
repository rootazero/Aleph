# MODE_SYSTEM.md — 会话使用模式 Chat / Work / Code (Session Mode System)

> 2026-07-21 落地（v1）；同日 v2 深化轮（Workflow 调研 4 路 + 审计 3 路 + 对抗验证，
> 19 项确认发现全部修复/落地）。Spec 与 v1 调研母本见
> [docs/superpowers/specs/2026-07-21-chat-work-code-mode-system.md](../superpowers/specs/2026-07-21-chat-work-code-mode-system.md)。

## 1. 是什么 (What)

一根**用户显式选择**的会话级旋钮 `SessionMode { Chat, Work, Code }`（默认 `Work`），
与 `ExecTier`（自治/审批）、`ThinkLevel`（推理深度）**完全正交**的第三孪生（这一族现共五根，见下）。
模式**不授予、不拒绝任何权限**——安全永远归 exec tier × `tool_permissions` × sandbox；
模式改变的是工具**呈现面的资源分配**与 prompt 语域，让 agent 在不同工作形态下更高效：

| | chat 聊天 | work 工作（默认） | code 编码 |
|---|---|---|---|
| 定位 | 轻量对话 / 问答 / 记忆 | 多步骤知识工作、交付物 | 软件开发 |
| schema 常驻核 | 默认核 − dev 工具（bash/code_exec/file_write/file_edit/file_ops 折叠为占位，`get_tool_schema` 按需取回；code_check 走整族延迟不进减表） | `[tools] core` 原样（**字节等价旧行为**） | 默认核 + `apply_patch`/`ctx_search` |
| 整族延迟（deferred，`tool_search` 可发现+晋升） | desktop/browser/team/task/node/arena/生成族/cron/automation/heartbeat/goal/loop/workflow/google_meet/hub/clawhub/skill_install·manage/a2a/acp/gateway_route/apply_patch/code_check/strategy/vault_store/session_collaborate·turn 族 + 精确名 media/media_send | 无 | desktop/google_meet/生成族 + 精确名 media/media_send |
| prompt | `Usage mode: chat …` 一行 | `Usage mode: work …` 一行（deliverable-first 语域） | `Usage mode: code …` 一行（技术细节欢迎语域） |
| Panel 右栏 / Side pane | 各模式共用会话文件和项目工作区 / All modes share Conversation files and the project workspace |||

> **`artifact_publish` 三档常驻**（不在任何 defer 表里，`session_mode.rs` 的两处测试钉住）：把成品交到用户手里在 chat 里同样是合法结局（"帮我写成一份报告"），而它的 schema 只有一个小对象。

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
  `[policies] mode` 全局默认、或模型的 `session_set_mode` 工具调用（用户要求时）。
- **调研收敛**（Codex/Claude/Kimi/Cursor/Zed/Copilot/Continue/Roo 等 20+ 产品）：
  模式的首要杠杆是工具可用面；能力模式与自治度是两根不可混淆的正交旋钮；composer
  是模式切换器；右栏是模式的信号面。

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

**全局默认**：`PoliciesConfig.mode`（`[policies] mode = "chat|work|code"`），
`config.get_tool_permissions` 响应携带 `mode` + `modes`（与 tier 同一 fetch 同一解码器），
`config.update_tool_permissions` 接受 `mode` 部分更新。

**Panel 与 TUI / Panel and TUI**

- Panel 的 `interfaces/panel/modules/Chat.tsx` 提供模式选择器。两个界面接受独立的 `/chat`、`/work`、`/code`，以及 `/mode` 查询、`/mode <id>` 切换和 `/mode default` 清除覆盖。/ The Panel composer offers a mode picker. Both composers accept standalone mode commands, show mode with `/mode`, select with `/mode <id>`, and clear the override with `/mode default`.
- 客户端从 `config.get_tool_permissions` 读取模式目录。草稿在首个请求中携带显式模式。已持久化会话经 `sessions.patch` 写入 `metadata.session_mode`。`stream.session_updated` 提示客户端重新读取当前会话。首轮完成后若存储值不同，客户端显示 Core 读回值并提示重新选择。/ Clients read the catalog from Core. A draft supplies its explicit mode on the first request. Existing sessions write through `sessions.patch`. The update event prompts clients to refresh the active session. If the stored value differs after the first turn completes, the client shows the Core value and prompts the user to select again.
- 团队运行固定使用 `teams::run_mode::TEAM_RUN_MODE`（Work）。Core 在会话 patch、入口请求和模型工具中拒绝覆盖，团队成员的工具清单由成员声明提供。/ Team runs use Work. Core rejects mode overrides at the patch, turn ingress, and model-tool boundaries. Member tool declarations define each member’s tool set.

**项目与交付物 / Projects and deliverables**

- 项目会话以历史快照或已验证的房间归属连接工作区。Panel 的 Conversation files 复用 `ProjectWorkspace`，经 `projects.workspace.list` 和 `projects.workspace.read` 显示绑定目录与文件。Gateway 按既有授权和优先级解析显式的单轮 `project_root`。/ The conversation uses its project association to show the bound directory and read files through the existing Project APIs. Gateway resolves an explicit single-turn project root through the existing authorization and precedence rules.
- 模型以 `artifact_publish` 发布交付物。用户从 Conversation files 显式打开可信渲染的 HTML，或者保存文件。详见 [Feature Locator](FEATURE_LOCATOR.md) §6.8。/ The model publishes deliverables with `artifact_publish`. Users can explicitly open trusted rendered HTML or save a file from Conversation files.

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
