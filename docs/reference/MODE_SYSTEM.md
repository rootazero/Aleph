# 会话模式 / Session modes · Auto, Chat, Work, Code, Design, Research, Trade

> 2026-07-21 落地（v1）；同日 v2 深化轮（Workflow 调研 4 路 + 审计 3 路 + 对抗验证，
> 19 项确认发现全部修复/落地）。Spec 与 v1 调研母本见
> [docs/superpowers/specs/2026-07-21-chat-work-code-mode-system.md](../superpowers/specs/2026-07-21-chat-work-code-mode-system.md)。

## 1. 是什么 (What)

当前有六个固定模式 Chat、Work、Code、Design、Research、Trade，另有 Auto。五个固定模式的统计只适用于加入 Trade 之前。用 `/mode` 查看设置。切换模式不会把已有文档变成其他类型，右栏按资源、连接和授权提供可用视图。见[工作台定位](FEATURE_LOCATOR.md#对话右栏工作台)。

`ModeChoice` 区分 Auto 和固定选择。未配置时默认 Auto，已保存的 Work 保持不变。Auto 在符合条件的新用户轮次选出一个 `SessionMode`。Chat 是基础对话模式。选择影响工具呈现和提示语，执行权限由 `ExecTier`、`tool_permissions` 和沙箱裁决。

`ModeChoice` defaults to Auto when unset and preserves a saved Work selection. Auto selects one executable `SessionMode` per eligible new human turn. Chat handles general conversation. Mode shapes tool presentation and the prompt. `ExecTier`, `tool_permissions`, and the sandbox govern execution authority.

| | chat 聊天 | work 办公 | code 编码 | design 设计 | research 研究 | trade 模拟交易 |
|---|---|---|---|---|---|---|
| 定位 / Workflow | 对话与记忆 / Conversation and memory | 文档、表格、汇报与排期 / Documents, spreadsheets, reports and schedules | 软件开发 / Software development | 视觉需求、预览、迭代与交付 / Visual brief, preview, iteration, and delivery | 比较来源、查证与按需实测 / Compare, verify and measure on request | 行情分析、模拟现货建议与订单预填 |
| 工具呈现 / Tool presentation | 开发和操作类工具按需发现 / Discover development and operational tools on demand | 标准目录 / Standard catalog | `apply_patch`、`ctx_search`、`codemode` 与 `code_worker_*` 常驻 / Keeps the editing, search, composition and worker tools in the initial catalog | 预览、Canvas、文件编辑和发布工具常驻 / Keeps preview, canvas, editing, and publishing in the initial catalog | 检索、文件读取和 `research_contribute` / Search, file reading and study contributions | 沿用已授权工具，不增加交易执行权限 |

Research 可用 `artifact_publish` 原样发布当前公开报告。存储明确失败后可重试，已成功或结果未知时阻止重复发布。私有报告需单独导出。`tool_search` 可晋升延迟工具。右栏继续展示当前会话的产物和 Canvas。 / Research allows `artifact_publish` for the exact current public report. Only a confirmed store failure permits a retry. Export private reports separately. `tool_search` can promote deferred tools. The workspace continues to show the conversation’s artifacts and canvas. [设计工作流 / Design workflow](DESIGN_WORKFLOW.md)

**匹配语义（v2）**：族条目在 `_` 词边界匹配（`matches_family`——`desktop` 命中 `desktop`/`desktop_som`，
永不命中 `desktops`；`goal` 不误伤 `goals_list`）；**MCP 限定名（`{server}__{tool}`）整体豁免**内建表
（operator 的 server id 不得与族词撞车；MCP 延迟有自己的旋钮 `[tools] defer_mcp_tools`）；
`media_understand`（多模态理解）在 chat（用户贴图）与 code（截图调试）均**刻意保留**——所以 media 用精确名不用族。

永不延迟的生命线：`tool_search` / `get_tool_schema` / `ask_user` / `session_set_mode` / `self_config`
（`NEVER_DEFER`——延迟发现机制本身会把模型困死在分区里）。`session_set_mode` 同时**常驻默认核**
（R8 一步开关不藏在 get_tool_schema 往返后面）。`tool_search` 在 deferred 层非空且披露启用时
由 `src/gateway/execution_engine/run_loop/inner.rs` 推进本请求的 core 集——它注册于 schema 快照**之后**（collapsed-but-unsnapshotted
类第三成员，见 `default_core_tools` 不变量注释），折叠它会让模型被指向一次必然 miss 的快照查询。

[工具搜索](../../src/tools/tool_search.rs)使用本轮工具注册表快照，包含尚未向模型披露的延迟工具，检索前不按允许、拒绝或健康状态过滤。第一次收到可分词的查询才构建 BM25 索引。同一工具实例可重复使用索引。搜索在返回命中前检查取消并提升命中项的可见性。取消不会撤销其他调用的提升。后续派发仍执行权限、审批和沙箱检查。

Tool search indexes the per-turn registry snapshot, including deferred tools. It builds the BM25 index on the first tokenizable query. Search does not prefilter by allow lists, deny lists or health. Further queries on that instance reuse it. Search checks cancellation before promoting hits for disclosure. Cancellation does not undo another call’s promotions. Dispatch still enforces permissions, approvals and sandbox checks.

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

服务在 [ProjectionHost](../../src/capability/projection_host.rs) 上挂载 [ModeHost](../../src/capability/mode.rs)。受信任的宿主代码通过 `ProjectionHost::modes()` 安装、替换或卸载六个既有 ID 对应的配置和 `mode.route`。替换配置可以更改路由用途与本轮执行提示，工具策略仍绑定已有 ID。模式配置向路由器只公开用途和 ID。安装接口留在进程内。卸载后目录和新路由候选移除该项，需要已卸载的模式时明确失败，包括需要回退到 Chat 时。Core 在路由返回前复验路由器和所选模式的租约。卸载后重装同一 ID，旧请求的迟到结果仍然失效。

The server mounts profiles and the router on the existing Zahir host. Trusted in-process callers use `ProjectionHost::modes()` to install, replace or remove a profile or `mode.route`. A replacement can change the public purpose and private execution instructions for an existing ID. The ID retains its tool policy. The router sees the IDs and public purposes of the profiles. Core revalidates the router and selected profile leases before returning. Removed profiles disappear from fresh catalogs. Even fallback fails explicitly if the required profile is absent.

**双通道 / Both transports**

[支持本地 IPC 的平台](../../shared/client/src/local_ipc.rs)通过 Desktop IPC 连接 Core。Web 与远程连接使用独立的 `aleph/gateway/network` 能力。两端共用 Core 的方法表与路由决策，关闭网络后桌面仍可使用模式功能。[并行回归](../../qa/auto_mode_dual.py) 在同一个 Core 上切换网络能力，重叠发送两端的请求。

On supported platforms the desktop connects to Core over Desktop IPC. Web and remote clients use the independent network capability. Both transports share Core methods and routing. The parallel test toggles network access and overlaps requests on one Core. Desktop mode selection remains available with networking off.

Windows 当前未启用本地 IPC。在该平台上，回放脚本的 `--web` 选项使用配对的 Web v1 客户端。双客户端回放验证并发隔离，不覆盖本地 IPC 或网络开关。 / Local IPC is currently unavailable on Windows. Use `--web` for paired Web v1 replay. The dual Web test covers concurrent sessions and excludes local IPC and network toggling.

**每轮决策 / Per-turn decision**

- [Core](../../src/gateway/execution_engine/turn_mode.rs) 在工具分区前为符合条件的新用户输入最多请求一次路由。上下文限当轮文本、附件类别和允许注入的近期对话及上次模式。固定模式、团队、恢复、工具回合和独立后台任务跳过推理。独立后台任务无声明时使用 Chat。 / Core requests routing at most once before building tools for a new human turn. The model receives bounded text, attachment categories and permitted recent context. Fixed choices, teams, resumes, tool iterations and background tasks bypass inference. Independent background tasks default to Chat.
- 记忆关闭或历史不可见时，路由请求省略上一轮问答和模式。允许注入历史时，Core 读取同一会话最近 12 条未撤回的用户消息、助手消息或运行开始事件。只选能与 `RunEnvelopeSnapshot.human_turn_id` 对应的最近一组人工问答，排除自动续跑、来源未知的旧记录、合成提示、工具记录和思考内容。 / With memory off or history unavailable the router receives no prior exchange or mode. When history is allowed, Core reads up to 12 live user, assistant or run-start events in the session. It uses only the latest exchange tied to `RunEnvelopeSnapshot.human_turn_id`, excluding machine continuations, legacy records without provenance, synthetic prompts, tool records and reasoning.
- [模型绑定 / Model binding](../../src/orchestrator/harness_bridge/llm.rs) 优先选择同一提供商实例当前可选的辅助模型，否则沿用执行模型。绑定时校验提供商实例和目录，首次执行沿用已验证的实例，保留原有的执行故障转移。路由最多等待五秒，受本轮剩余时间限制。超时、无效输出或路由失败在剩余预算内回退到 Chat，取消则停止。 / Prefer a selectable auxiliary model on the same provider instance, otherwise use the execution model. Validate provider and catalog identity at binding, then keep that primary instance for the first execution attempt. Execution retains its existing failover policy. Routing has a five-second ceiling within the turn deadline. Timeout, invalid output or failure selects Chat if time remains. Cancellation stops execution.
- `metadata.session_mode` 保存选择，`RunEnvelopeSnapshot.session_mode` 保存实际执行模式。`SessionSnapshot.default_mode` 表示全局选择，`SessionSnapshot.mode_route` 携带运行 ID、模式和来源或回退原因。 / `metadata.session_mode` stores the preference. `RunEnvelopeSnapshot.session_mode` records the execution mode. `SessionSnapshot.default_mode` identifies the global choice and `SessionSnapshot.mode_route` reports the run ID, result and source or fallback reason.

**模式声明 / Profiles**

[`SessionMode::profile`](../../src/config/types/policies/session_mode.rs) 集中定义 ID、路由用途、主轮与子代理提示、常驻和延迟工具。`ModeChoice` 表示偏好。`ToolPresentation` 为用户轮次应用分区，为任务保留配置。空列表和 `*` 沿用原配置，减法清空列表时也保留原配置，避免意外关闭渐进披露。

Each built-in profile declares its ID, routing purpose, main and child prompts, and tool groups. The choice stores a preference. Presentation applies the selected groups to human turns and keeps configured tools for tasks. An empty list, a wildcard or a subtraction that would empty the list preserves the operator’s configuration.

**会话设置 / Session controls**

模式与推理深度等设置复用[会话设置机制](SESSION_KNOBS.md)。[NSH Chat](../../interfaces/panel/modules/Chat.tsx) 在首发时传入草稿选择，对已有会话调用 `sessions.patch`，打开历史时从会话快照恢复选择。

The Panel sends draft choices with the first message, patches settings for existing sessions and restores choices from session snapshots. Mode and reasoning depth follow this shared path.

1. 载体入口：`chat.send`/`agent.run` 顶层 `mode` 参数（`ChatSendParams.agent` 展平 `AgentRunParams.mode` / flattened `AgentRunParams.mode`，
   `src/gateway/handlers/chat.rs` + `src/gateway/handlers/agent.rs`，双入口 `server_init.rs` 同步）；
2. 校验+stamp：`build_run_request`（`src/gateway/handlers/agent.rs`，未知 id fail-loud）→
   `RunRequest.metadata[MODE_SESSION_KEY]`；
3. [每轮解析](../../src/gateway/execution_engine/turn_mode.rs) — `resolve_turn_mode` 通过 [session_preference](../../src/gateway/execution_engine/engine.rs) 解析用户选择。请求和会话均未提供有效值时才读取全局模式。 / Core resolves the request first, then the session. It reads global mode only when neither supplies a valid value. `slash_command.rs::execute_direct_tool` 在权限检查通过后记录固定模式或 Auto 下的 Chat。缺失模式时停止。 / Direct tools record the fixed mode or Chat for Auto after permission checks. A missing mode stops dispatch.
4. 会话持久：`identity_meta.custom["session_mode"]`；`sessions.patch` 配对校验
   （`src/gateway/handlers/session/db_handlers/modify.rs`，null=清除跟随全局）+ 列表投影 `aleph_protocol::SessionListRow.mode`（2026-09-02 起；alephcore 自己的 `SessionInfo` 已删）
   （`db_handlers/{query,types}.rs`）。

**任务与恢复 / Tasks and recovery**

[执行引擎](../../src/gateway/execution_engine/turn_mode.rs) 为每个新任务依次检查具体声明、显式委派的父轮模式、Chat。任务不读个人偏好，也不调用路由模型。声明只允许已安装的 `chat`、`work`、`code`、`design`、`research`、`trade`。所需模式不可用时运行报错。新派发读取最新声明，已开始的运行及其恢复沿用原模式 ID。没有模式的旧快照按 Chat 处理。[会话快照](../../src/gateway/session_snapshot.rs)隐藏这类兼容回填，真实的 Auto 超时和无效输出仍显示回退原因。恢复时按当前上下文重建工具列表。任务、子代理和无人值守的轮次保留配置工具，不因保存了 Code 就开启交互式编程工具。

For new tasks Core uses a concrete declaration, then an explicitly delegated parent mode, then Chat. Tasks skip personal preferences and inference. Declarations require an installed concrete ID. An unavailable required profile fails visibly. New dispatch reads edits. A resumed run keeps its recorded ID, defaulting to Chat for a legacy snapshot with no mode. The session snapshot suppresses that compatibility default and still reports actual Auto timeouts and invalid output. Resume rebuilds the tool view. Task, subagent and unattended contexts keep the configured tools even when the recorded mode is Code.

| 入口 / Entry | 使用方式 / Behavior |
| --- | --- |
| [Cron](../../src/gateway/handlers/cron/real.rs) | 设置 `execution_mode`。更新时省略表示保留，`null` 表示清除。每次触发读取任务。 / Set the job field. Omit to preserve, send null to clear. Each fire reads the job. |
| [团队任务 / Team tasks](../../src/tasks/coordination/store/crud.rs) | 设置 `metadata.execution_mode`。队列不继承创建者模式。[直接委派](../../src/builtin_tools/team/delegate.rs) 可继承父轮。ACP 成员拒绝显式模式。 / Queued work ignores the creator’s mode. Direct delegation can inherit. ACP rejects explicit modes before sending. |
| [工作流 / Workflow](../../src/workflow/compile.rs) | Agent 步骤的 `execution_mode` 写入团队任务。Clarify 和 Collect 步骤拒绝声明。 / Agent steps compile to task metadata. Clarify and Collect reject declarations. |
| [循环 / Loop](../../src/looping/runtime.rs) | 显式交接时持久化父轮模式，普通续跑和批次重启后可回读。 / Explicit handoffs persist the parent mode for regular and batch continuations across restart. |

[工具投影](../../src/gateway/execution_engine/run_loop/inner.rs) 保留成员的授权范围、浏览器公共延迟规则与 MCP 设置。子代理继承受限的父轮工具视图及对应模式提示。只有交互式 Code 轮次能建立 `codemode` 和 `code_worker_*` 的调用上下文。任务声明和子代理继承不开放这些专用工具。 / Tool projection preserves member grants, shared browser deferral and MCP settings. Children inherit the restricted parent view and matching guidance. Only an interactive Code turn binds `codemode` and `code_worker_*`. Task declarations and child inheritance cannot activate these tools.

[收尾时的补充输入](../../src/gateway/execution_engine/steering.rs)沿用已解析模式和来源。直接工具完成后也会保留已选模式。 / Late steering uses the resolved mode and source. A completed direct tool also retains its concrete mode.

**动态提示 / Dynamic prompt**

[提示构建](../../src/orchestrator/harness_bridge/prompt_build.rs) 把 `TurnEnvelope.session_mode` 和可选的 `mode_instruction` 传入 `ResolvedContext`。[OperatingEnvelopeLayer](../../src/thinker/layers/operating_envelope.rs) 在动态区输出实际模式及专用指令，保持静态安全前缀不变。子代理独立构建上下文，不会自动收到父轮的专用指令。

Prompt assembly passes the execution mode and optional profile instruction to the dynamic operating envelope. The stable security prefix stays unchanged. Child contexts do not inherit the parent’s turn-specific instruction.

**会话工具 / Session tool** — [session_set_mode](../../src/builtin_tools/sessions/set_mode_tool.rs) 仅在用户要求切换时调用，新选择从下一轮生效。 / Call only at the user’s request. The new selection takes effect on the next turn.

**全局默认 / Global default** — `[policies] mode` 接受 `auto`（默认 / default）、`chat`、`work`、`code`、`design`、`research` 或 `trade`。`config.get_tool_permissions` 提供 `mode` 与 `modes`，`config.update_tool_permissions` 更新默认值。 / `config.get_tool_permissions` projects the default and catalog. `config.update_tool_permissions` updates the default.

**Panel 与 TUI / Panel and TUI**

- NSH Panel 提供模式选择器。Panel 和 TUI 从 Core 的 `commands.list` 发现 `/auto`、`/chat`、`/work`、`/code`、`/design`、`/research` 和 `/trade`，并提供 `/mode` 查询、`/mode <id>` 切换和 `/mode default` 清除覆盖。`/mode` 的模式 ID 按 Core 目录精确匹配，带多余参数的直接别名显示用法。 / The NSH Panel composer offers a mode picker. Panel and TUI discover the available direct aliases through Core’s `commands.list`. Both provide mode help, selection, and reset through `/mode`. Mode IDs supplied to `/mode` match the Core catalog exactly. Direct aliases with extra arguments show usage. [Panel](../../interfaces/panel/modules/Chat.tsx) · [TUI](../../interfaces/tui/src/tui/commands.rs)
- 草稿在首个请求中携带显式模式。已持久化会话经 `sessions.patch` 写入 `metadata.session_mode` 并确认读回，活跃轮次返回 `SESSION_BUSY`。`stream.session_updated` 提示客户端刷新。首轮结束后若存储值不同，客户端显示 Core 读回值并提示重新选择。模型可通过 `session_set_mode` 为下一轮写入覆盖。 / A draft supplies its explicit mode on its first request. Saved sessions patch and confirm the override, with `SESSION_BUSY` during an active turn. The update event prompts clients to refresh. A first-turn mismatch shows the Core value and prompts the user to select again. The model tool can set an override for the next turn.
- [团队会话](../../src/teams/run_mode.rs) 禁止通过会话更新、用户请求或模型工具覆盖模式。[会话快照](../../src/gateway/session_snapshot.rs) 的 `fixed_mode` 显示匹配运行的实际模式，无匹配记录时显示 Chat。任务来源不进入 Auto 路由提示。 / Team sessions reject mode overrides through patches, user requests and model tools. The locked value follows the matching run or shows Chat without a match. Task sources stay out of Auto route feedback.

**项目与交付物 / Projects and deliverables**

- 项目会话以历史快照或已验证的房间归属连接工作区。Panel 的 Conversation files 复用 `ProjectWorkspace`，经 `projects.workspace.list` 和 `projects.workspace.read` 显示绑定目录与文件。Gateway 按既有授权和优先级解析显式的单轮 `project_root`。/ The conversation uses its project association to show the bound directory and read files through the existing Project APIs. Gateway resolves an explicit single-turn project root through the existing authorization and precedence rules.
- 模型以 `artifact_publish` 发布交付物，包含可选的离线流程图。用户从 Conversation files 显式打开可信渲染的 HTML，或者保存文件。 / The model publishes deliverables through `artifact_publish`, including optional offline flowcharts. Users can explicitly open trusted rendered HTML or save a file from Conversation files. [Feature Locator](FEATURE_LOCATOR.md) §6.8 · [Design workflow](DESIGN_WORKFLOW.md)

**Code 编排 / Code composition.** Code 模式提供 `codemode` 工具。用 `await describe()` 列出当前作用域的 Capability ID，`await describe(id)` 查看 schema，`await call(id, input)` 读取结构化结果，用 `emit(value)` 返回选中的数据。独立调用可用 `Promise.all`，Core 根据已有并发规则调度。`code_exec` 继续执行普通代码。 / In Code mode, `codemode` exposes scoped discovery and calls from JavaScript. Use `Promise.all` for independent calls and `emit` to return selected JSON. The Core dispatcher applies the normal permissions, concurrency rules, and execution journal to each child. `code_exec` continues to run ordinary code.

QuickJS 每次使用独立 VM。脚本、单个宿主回复和总输出各限 64 KiB，最多 32 条宿主请求、4 个在途子调用，全局 2 个 VM 槽位。每个 VM 堆 32 MiB、栈 512 KiB，时限取上游期限与 30 秒的较早值。 / Each call uses a fresh QuickJS VM. Script, individual host reply, and aggregate output are each limited to 64 KiB. The runtime admits up to 32 host requests and four in-flight calls per script, with two VM slots per Core. Each VM has a 32 MiB heap, a 512 KiB stack, and the earlier of the parent deadline and 30 seconds.

**Worker 候选 / Worker candidates.** `code_worker_start` 最多启动四个 Worker，使用指定的原生模型或已配置的 ACP harness。批次共享一个 Git 基线，每个 Worker 使用独立 worktree。ACP 子进程沿用已配置 harness 的执行权限，worktree 提供 Git checkout 隔离。用同一个 `operation_id` 通过 `code_worker_status` 查询状态。 / A batch starts up to four workers with a selected native model or configured ACP harness. Each worker gets a separate Git checkout at the same base commit. The ACP subprocess uses the configured harness's execution permissions. Query the batch with the same `operation_id`.

通过 Panel 的会话产物或 `artifacts.read_text` 查看候选 Diff。明确选定产物后，`code_worker_apply` 接受产物 ID、绝对目标路径和一个应用操作 ID。目标须属于当前会话受信任的仓库，且工作区干净、HEAD 匹配候选基线。成功变更进入 Git 暂存区。回复丢失时，用相同参数和 ID 查询或恢复，回执无法核实则返回 `uncertain`。 / Review the candidate Diff in Panel or through `artifacts.read_text`. Apply one selected artifact with its ID, the trusted checkout's absolute path, and a distinct application ID. A clean checkout at the candidate base is required. Success leaves staged changes for review. Retry with the same identity and inputs after a lost response. An unprovable result is reported as `uncertain`.

源码 / Source anchors. `src/capability/codemode/{dispatch,runtime}.rs`、`src/capability/code_workers/{batch,candidate,apply,operations,receipts}.rs`。实测和验证范围见 [Code Mode 验证记录 / Code Mode verification](../research/2026-12-05-code-mode-verification.md)。

相关实测 / Verification results · [执行模式与任务回放 / Mode and task replay](../superpowers/runs/2026-12-12-mode-profiles.md) · [Work Mode verification](../superpowers/runs/2026-12-05-work-mode-verification.md)

## 4. 模式职责 / Mode boundaries

模型选择、执行审批、推理深度和会话压缩使用各自的配置。工具呈现按请求重建，项目目录和交付物继续使用 Project 与 Artifact 的授权流程。 / Model selection, approvals, reasoning depth, and compaction use their own settings. Tool presentation is rebuilt per request. Project directories and deliverables use Project and Artifact authorization.

当前内置六种可执行模式。Auto 是选择策略，模型只从已安装的模式中选择。空输入或路由失败时，Core 回退到可用的 Chat。受信任宿主可替换已有 ID 的实现。

### 工作空间与模式

Auto 只为当前轮次选模式。切换偏好不会创建资源、改变已有引用或授予权限。Chat 可继续已有工作。Work 区分引用版本和正文副本，Code 按原调用回看差异，Design 批注绑定稿件修订，Research 引用所选证据，Trade 限模拟行情。具体操作见[切换与恢复](INTELLIGENT_UI_WORKSPACE.md#切换与恢复)。

[组合目录](INTELLIGENT_UI_WORKSPACE.md#目录与发送边界)按已协商能力显示。Core 复核会话实例、来源、修订与权限。带回草稿后由用户决定是否发送。[模拟应用](INTELLIGENT_UI_APPLICATIONS.md#查看已发布的版本)在本机和远程都只读。历史入口按轮次和调用查完整成功回执，须能定位原实例和原版本。回执冲突、失效或撤权时不能改开最新版。

### 模拟交易

从对话打开模拟记录时，`simulation` 对应 `trade` 视图。目录中有多条记录时只打开指定的 `recordId`。若原键消失或会话实例更换，提示无法打开。返回“记录”目录后不再显示上一条记录的版本差异。手选的记录读取成功后，同一授权代次内再次展开工作区会重读这条记录。当前版本随记录刷新。重连或权限代次变化后须重新选择记录，委托确认不会恢复。查看结果不会提交模拟订单。

使用 `/trade` 或 `/mode trade` 固定 Trade，也可由 Auto 为当轮选择。Trade 只提供模拟行情分析、现货交易建议和订单预填。切换模式不会打开图表、创建模拟记录、启动播放或下单。主轮与受委派的 Agent 都不能确认、提交、撤销订单或推进行情。办公文档、周报和排期仍由 Work 处理。

播放需要至少一个有效查看者。撤销 Web 设备时，旧查看资格同步失效。遇到明确未执行的授权繁忙错误，可重新操作。若提交后断线，先选择“核对原回执”。只有确认仍希望执行原操作时，再选择“确认重试原操作”。重试使用原请求号、会话实例和参数。重新打开只会查询回执。查询失败时，原请求仍待核实。若同号重试明确返回版本冲突，面板会结束该请求并刷新记录。请按最新记录重新核对并确认，面板不会自动下单。

停用 Trade 后，选择器、直接命令和 Auto 候选不再提供该模式。历史快照仍能显示已保存的 `trade`。显式选择或恢复需要该模式的运行时，Core 会报告模式不可用。只有未记录模式的旧快照才按兼容规则恢复为 Chat。

<a id="research"></a>

### 研究 / Research

通过 `/research`、`/mode research` 或 Auto 进入。每次新研究在原会话保存独立记录。右栏按本轮运行打开，历史记录需手动选择。首次改动草稿会请求暂停。若同一次运行刚结算了工具调用，右栏会用更新的修订号重试暂停。在途操作全部结算后才能保存。手动继续时保留原有偏好，并按私有研究处理当前会话历史。旧版本结论和报告保留待复核状态。进程中断后，[恢复协调器](../../src/gateway/resume_coordinator.rs) 修复对话记录，研究保持暂停。用户在右栏继续后才会重新执行。 / Start with a direct alias, a fixed mode or Auto. Each new study belongs to its conversation. The pane follows the current run or an explicit history selection. The first draft change requests a pause. If a tool settles first, the pane retries the pause against a newer revision of the same run. Save once in-flight work settles. Manual resume preserves preferences and treats current conversation history as private. Affected findings and prior reports remain available for review. After a crash, transcript recovery leaves the study paused until the owner resumes it in the pane.

明确追问时，模型可先检查上一份研究，再用 `research_contribute` 的 `reference` 引用其 ID 和修订号。[Core](../../src/research/state.rs) 核对会话、属主、工作目录和状态。新记录沿用问题、来源范围、普通证据及排除项，重新查证结论并申请所需授权。暂停的研究须由用户继续。 / For an explicit follow-up the model may inspect and reference the latest completed or partial study by ID and revision. Core checks session, owner and workspace. The new study inherits questions, source scope, non-experiment evidence and exclusions. It needs fresh findings and approvals. Paused studies require manual resume.

[研究能力](../../src/capability/research.rs) 和 [所有者操作](../../src/gateway/handlers/research.rs) 提供 `research.list`、`research.get`、`research.update`。提交需要修订号和命令 ID。发生冲突或收到 `research.changed` 时，[右栏](../../interfaces/panel/modules/chat/ResearchPane.tsx) 按会话、研究、运行和修订号回读。 / Owner requests use the same Core over Desktop IPC and paired Web. Writes carry a revision and command ID. Clients refresh from Core on conflicts and after change notifications.

[证据与报告](../../src/research/report.rs) 区分直接证据、推断、争议和资料不足。摘要只能作线索。引用对应实际读取的正文、附件或实验回执。私有研究须确认供应商和具体外发词，完整网址单独确认。没有标明目标类型的旧授权不可沿用。选择仅本地会阻止搜索和抓取，模型仍使用当前提供商。导出时复查原会话所有权和引用可用性。 / Search snippets are leads. Reports cite observed texts, attachments or experiment receipts and distinguish direct claims, inference, disagreement and gaps. Private queries require confirmation of the provider and exact terms. Confirm full fetch URLs separately. Legacy grants without a destination type cannot be reused. Local-only blocks search and fetch. It does not change model hosting. Export rechecks ownership and citations.

[预算](../../src/research/experiment.rs) 每项研究最多 20 次查询、40 次抓取、3 个在途操作。从首次预留起计时 30 分钟，暂停不重置。用户要求实测后，先在右栏检查并批准方案，再继续。默认一对基线与候选，最多五对。Core 仍检查工具权限、命令和工作目录。缺少沙箱或样本失败时不判胜负。 / Each study allows up to 20 queries, 40 fetches and three in-flight calls. The 30-minute clock starts at first reservation and survives pause. For requested measurements, approve the exact plan, then resume. The default is one pair and the maximum is five. Commands, directory and execution authority remain enforced. Missing or failed measurements cannot establish a winner.

实验计划可列出最多 32 个在工作目录内已经读取的普通文件，合计不超过 8 MiB。Core 在每个样本前后校验文件内容和选定的环境变量。Shell 命令还可能读取未声明的输入。即使校验通过，报告也只列出观测均值，将输入隔离标为未验证，不自动判定胜负。已排除或未引用的实验不会写入新报告的附录。 / Declare up to 32 previously read regular files in the workspace, 8 MiB total. Core checks their contents and selected environment variables before and after each sample. Shell commands can read undeclared inputs. Even when these checks pass, the report gives observed means, marks input isolation as unverified and declares no winner. New appendices omit excluded or uncited experiments.

## 5. 排查 / Troubleshooting

- 工具缺失时，先检查权限，再查呈现策略。交互式模式可通过 `tool_search` 发现延迟工具。任务使用调用方配置。MCP 限定名含 `__` 时跳过模式分区，另查 `[tools] defer_mcp_tools`。 / Check permissions, then presentation. Interactive turns can discover deferred tools with `tool_search`. Tasks preserve caller configuration. Qualified MCP names bypass profile partitioning and follow `[tools] defer_mcp_tools`.
- 选择在下一轮生效。个人新轮次依次检查请求、会话和全局配置。如果模式意外切回，检查 Panel 是否在首条消息后重复发送旧选择。 / Changes take effect on the next turn. Check request, session and global preferences in order. If a choice reverts, check whether the Panel resent a stale draft selection after the first message.
- 团队回读异常时，核对当前运行 ID、任务声明和运行快照。同一运行恢复沿用快照。新运行才读取更新后的任务。 / For team readback, compare the current run ID, task declaration and run snapshot. Recovery retains the snapshot. A new run reads the edited declaration.
