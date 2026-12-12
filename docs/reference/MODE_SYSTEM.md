# 会话模式 / Session modes · Auto, Chat, Work, Code, Design

> 2026-07-21 落地（v1）；同日 v2 深化轮（Workflow 调研 4 路 + 审计 3 路 + 对抗验证，
> 19 项确认发现全部修复/落地）。Spec 与 v1 调研母本见
> [docs/superpowers/specs/2026-07-21-chat-work-code-mode-system.md](../superpowers/specs/2026-07-21-chat-work-code-mode-system.md)。

## 1. 是什么 (What)

`ModeChoice` 区分 Auto 和固定选择。未配置时默认 Auto，已保存的 Work 保持不变。Auto 每轮选出一个 `SessionMode`。Chat 是基础对话模式。选择影响工具呈现和提示语，执行权限由 `ExecTier`、`tool_permissions` 和沙箱裁决。

`ModeChoice` defaults to Auto when unset and preserves a saved Work selection. Auto selects one executable `SessionMode` per turn. Chat handles general conversation. Mode shapes tool presentation and the prompt. `ExecTier`, `tool_permissions`, and the sandbox govern execution authority.

| | chat 聊天 | work 办公 | code 编码 | design 设计 |
|---|---|---|---|---|
| 定位 / Workflow | 对话与记忆 / Conversation and memory | 文档、表格、汇报与排期 / Documents, spreadsheets, reports and schedules | 软件开发 / Software development | 视觉需求、预览、迭代与交付 / Visual brief, preview, iteration, and delivery |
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
- Auto 由模型判断任务目标。Rust 只决定调用资格、校验结果并应用静态分区。工具发现、权限和沙箱边界不变。 / The model interprets intent. Rust checks eligibility and results, then applies the static profile. Discovery, permission and sandbox boundaries remain in force.
- **调研收敛**（Codex/Claude/Kimi/Cursor/Zed/Copilot/Continue/Roo 等 20+ 产品）：
  模式的首要杠杆是工具可用面；能力模式与自治度是两根不可混淆的正交旋钮；composer
  是模式切换器。

## 3. 代码锚点 (Anchors)

**模式组件 / Components**

服务在 [ProjectionHost](../../src/capability/projection_host.rs) 上挂载 [ModeHost](../../src/capability/mode.rs)。受信任的宿主代码通过 `ProjectionHost::modes()` 安装、替换或卸载四个既有 ID 对应的配置和 `mode.route`。替换配置可以更改路由用途与本轮执行提示，工具策略仍绑定已有 ID。模式配置向路由器只公开用途和 ID。安装接口留在进程内。卸载后目录和新路由候选移除该项，需要已卸载的模式时明确失败，包括需要回退到 Chat 时。路由返回前复验路由器和所选模式的租约。

The server mounts profiles and the router on the existing Zahir host. Trusted in-process callers use `ProjectionHost::modes()` to install, replace or remove a profile or `mode.route`. A replacement can change the public purpose and private execution instructions for an existing ID. The ID retains its tool policy. The router sees the IDs and public purposes of the profiles. Core revalidates the router and selected profile leases before returning. Removed profiles disappear from fresh catalogs. Even fallback fails explicitly if the required profile is absent.

**双通道 / Both transports**

本机桌面经 Desktop IPC 启动并连接 Core。Web 与远程连接使用独立的 `aleph/gateway/network` 能力。两端共用 Core 的方法表与路由决策，关闭网络后桌面仍可使用模式功能。[并行回归](../../qa/auto_mode_dual.py) 在同一个 Core 上切换网络能力，重叠发送两端的请求。

The desktop starts and connects to Core over Desktop IPC. Web and remote clients use the independent network capability. Both transports share Core methods and routing. The parallel test toggles network access and overlaps requests on one Core. Desktop mode selection remains available with networking off.

**每轮决策 / Per-turn decision**

- [Core](../../src/gateway/execution_engine/turn_mode.rs) 在工具分区前为符合条件的新用户输入最多请求一次路由。上下文限当轮文本、附件类别和允许注入的近期对话及上次模式。固定模式、团队、恢复、工具回合和独立后台任务跳过推理。独立后台任务的 Auto 沿用 Work。 / Core requests routing at most once before building tools for a new human turn. The model receives bounded text, attachment categories and permitted recent context. Fixed choices, teams, resumes, tool iterations and background tasks bypass inference. Independent background Auto uses Work.
- 记忆关闭或历史不可见时，路由请求省略上一轮问答和模式。允许注入历史时，Core 读取同一会话最近 12 条未撤回的用户消息、助手消息或运行开始事件。只选能与 `RunEnvelopeSnapshot.human_turn_id` 对应的最近一组人工问答，排除自动续跑、来源未知的旧记录、合成提示、工具记录和思考内容。 / With memory off or history unavailable the router receives no prior exchange or mode. When history is allowed, Core reads up to 12 live user, assistant or run-start events in the session. It uses only the latest exchange tied to `RunEnvelopeSnapshot.human_turn_id`, excluding machine continuations, legacy records without provenance, synthetic prompts, tool records and reasoning.
- [模型绑定 / Model binding](../../src/orchestrator/harness_bridge/llm.rs) 优先选择同一提供商实例当前可选的辅助模型，否则沿用执行模型。绑定时校验提供商实例和目录，首次执行沿用已验证的实例，保留原有的执行故障转移。路由最多等待五秒，受本轮剩余时间限制。超时、无效输出或路由失败在剩余预算内回退到 Chat，取消则停止。 / Prefer a selectable auxiliary model on the same provider instance, otherwise use the execution model. Validate provider and catalog identity at binding, then keep that primary instance for the first execution attempt. Execution retains its existing failover policy. Routing has a five-second ceiling within the turn deadline. Timeout, invalid output or failure selects Chat if time remains. Cancellation stops execution.
- `metadata.session_mode` 保存选择，`RunEnvelopeSnapshot.session_mode` 保存实际执行模式。`SessionSnapshot.default_mode` 表示全局选择，`SessionSnapshot.mode_route` 携带运行 ID、模式和来源或回退原因。 / `metadata.session_mode` stores the preference. `RunEnvelopeSnapshot.session_mode` records the execution mode. `SessionSnapshot.default_mode` identifies the global choice and `SessionSnapshot.mode_route` reports the run ID, result and source or fallback reason.

**模式类型 / Mode types** · `src/config/types/policies/session_mode.rs` · `ModeChoice` + `SessionMode` + `MODE_SESSION_KEY`
(`"session_mode"`) + `from_id/id` + `builtin_modes()`（只发 id，copy 归 Panel，R4/R6）+
`prompt_line()` + `subagent_prompt_line()`（子代理短版，无 session_set_mode 契约句；copy 与分区表
同文件，R9）+ 分区表（`CHAT_CORE_SUBTRACT`/`CODE_CORE_ADD`/`*_DEFER_FAMILIES`/`*_DEFER_EXACT`/
`NEVER_DEFER` + `matches_family` 词边界匹配 + `__` MCP 豁免）。`effective_core_tools` 的 Chat 减法
带**空核守卫**：configured 非空/非通配时减空回退 configured 原样——空集是下游"披露关闭"哨兵，
减空会让 chat 反而比 work 更肥（escape hatch 必须 operator 显式）。

**会话设置 / Session controls**

模式与推理深度等设置复用[会话设置机制](SESSION_KNOBS.md)。[NSH Chat](../../interfaces/panel/modules/Chat.tsx) 在首发时传入草稿选择，对已有会话调用 `sessions.patch`，打开历史时从会话快照恢复选择。

The Panel sends draft choices with the first message, patches settings for existing sessions and restores choices from session snapshots. Mode and reasoning depth follow this shared path.

1. 载体入口：`chat.send`/`agent.run` 顶层 `mode` 参数（`ChatSendParams.agent` 展平 `AgentRunParams.mode` / flattened `AgentRunParams.mode`，
   `src/gateway/handlers/chat.rs` + `src/gateway/handlers/agent.rs`，双入口 `server_init.rs` 同步）；
2. 校验+stamp：`build_run_request`（`src/gateway/handlers/agent.rs`，未知 id fail-loud）→
   `RunRequest.metadata[MODE_SESSION_KEY]`；
3. 每轮解析：`src/gateway/execution_engine/turn_mode.rs::{resolve_turn_mode,resolve_session_mode}`
   （request > session > global，stamp-on-carry best-effort，malformed fail-soft；无 channel clamp——
   模式非安全边界）。`slash_command.rs::execute_direct_tool` 在权限检查通过后记录固定模式或 Auto 下的 Chat。缺失模式时停止。 / Direct tools record the fixed mode or Chat for Auto after permission checks. A missing mode stops dispatch.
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

**动态提示 / Dynamic prompt**

[提示构建](../../src/orchestrator/harness_bridge/prompt_build.rs) 把 `TurnEnvelope.session_mode` 和可选的 `mode_instruction` 传入 `ResolvedContext`。[OperatingEnvelopeLayer](../../src/thinker/layers/operating_envelope.rs) 在动态区输出实际模式及专用指令，保持静态安全前缀不变。子代理独立构建上下文，不会自动收到父轮的专用指令。

Prompt assembly passes the execution mode and optional profile instruction to the dynamic operating envelope. The stable security prefix stays unchanged. Child contexts do not inherit the parent’s turn-specific instruction.

**R8 工具**：`src/builtin_tools/sessions/set_mode_tool.rs`（`session_set_mode`，
镜像 `session_rename` 的 8 个注册点：definitions/groups/struct_def/constructor/
optional_tools/tool_registry_impl dispatch/sessions mod/别名无）。v2：描述携带
whenToUse 目录（auto=按轮选择 / chat=快问答 / work=办公 / code=开发 / design=设计）+ "下轮生效、切后收尾当轮" 契约
+ "用户要求才调用、任务明显超出当前模式时可**建议**"（Roo whenToUse + Cline 提案语义收敛）；
并已入 `default_core_tools`（schema 常驻）。

**全局默认 / Global default** — `[policies] mode` 接受 `auto`（默认 / default）、`chat`、`work`、`code` 或 `design`。`config.get_tool_permissions` 提供 `mode` 与 `modes`，`config.update_tool_permissions` 更新默认值。 / `config.get_tool_permissions` projects the default and catalog. `config.update_tool_permissions` updates the default.

**Panel 与 TUI / Panel and TUI**

- NSH Panel 提供模式选择器。Panel 和 TUI 从 Core 的 `commands.list` 发现 `/auto`、`/chat`、`/work`、`/code` 和 `/design`，并提供 `/mode` 查询、`/mode <id>` 切换和 `/mode default` 清除覆盖。`/mode` 的模式 ID 按 Core 目录精确匹配，带多余参数的直接别名显示用法。 / The NSH Panel composer offers a mode picker. Panel and TUI discover the available direct aliases through Core’s `commands.list`. Both provide mode help, selection, and reset through `/mode`. Mode IDs supplied to `/mode` match the Core catalog exactly. Direct aliases with extra arguments show usage. [Panel](../../interfaces/panel/modules/Chat.tsx) · [TUI](../../interfaces/tui/src/tui/commands.rs)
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
