# NSH Panel 恢复验收 / NSH Panel restoration verification

## 版本与回放 / Revisions and replay

| 项目 / Item | 记录 / Record |
| --- | --- |
| 历史行为 / Historical behavior | `4cc118298a232ae0f442c85806f3aec70f9b0106`，Capability 改造前的 Webchat / Webchat before the Capability refactor |
| 对照版本 / Measurement baseline | `169fc17c1b989ccb9c9b8658a009836acc289eea`，现役 NSH Panel / Active NSH Panel |
| 历史路由条件 / Historical routing | `interfaces/webchat/src/app.rs:329,424,647–788`。手机布局使用自己的导航和设置适配，平板收起侧栏。宽屏界面使用 `components/mode_sidebar.rs`。 / Phone uses dedicated navigation and settings adapters, tablet collapses its sidebar, and wide uses the mode sidebar. |
| 当前入口 / Current entry point | `interfaces/panel/App.tsx` → `shell/Shell.tsx`。Core 在 `src/gateway/handlers/panel_capabilities.rs` 投影 Tab，`shared/ui_logic/src/panel/projection.rs` 约束目录，`src/gateway/capability_ui.rs` 校验附着。 / Core projects tabs, validates the directory, and enforces attachment. |
| 基线验证 / Baseline checks | `nsh test interfaces/panel` 275/275，`nsh check interfaces/panel` 通过 / passed，`node --test interfaces/panel/web/host.test.mjs` 51/51。原始回执 / raw receipts `graphify-out/baseline-{nsh-test,nsh-check,web-node}.log`。 |
| 构建入口 / Build entry points | `just panel-tsx-bundle`，`just panel-tsx-web`。包摘要、版本与主机样本随成对测量登记。 / Package hashes, versions, and host samples are recorded with the paired measurement. |

## 功能矩阵 / Feature matrix

历史路径相对 `interfaces/webchat/src/`，`W` 表示 `platform/wide/views/`，`P` 表示 `platform/phone/`。现役路径相对 `interfaces/panel/`，`M` 表示 `modules/`，`S` 表示 `shell/`。每行的回放代号见表后。`接 / Wired` 表示找到了入口和归属，`修 / Repair` 表示行为有差异，`缺 / Gap` 表示需要验证可达替代或补连线，这些是基线的静态盘点结果。 / Historical and current paths use the indicated prefixes. Replay codes are defined below. Wired, Repair, and Gap describe the baseline source audit. Replay results are recorded separately.

| 历史动作 / Historical action | 历史入口 / Historical anchor | 现役入口 / Active path | 条件 / Conditions | 回放 / Replay | 基线 / Baseline |
| --- | --- | --- | --- | --- | --- |
| 切换模块 / Switch modules | `components/mode_sidebar.rs`, `components/nav_menu.rs` | `S/Shell.tsx`, `S/Sidebar.tsx`, `S/ChatSidebar.tsx` | 宽屏 / Wide | A | 修 / Repair |
| 紧凑底部 Tab / Compact tabs | `P/shell.rs` | `S/Shell.tsx`, `S/MoreDrawer.tsx` | 紧凑 / Compact | A | 修 / Repair |
| 折叠左栏 / Collapse navigation | `app.rs:329–350` | `S/Shell.tsx`, `S/prefs.ts` | 平板或侧栏控制 / Tablet or sidebar control | A | 接 / Wired |
| More 中切换与返回 / More navigation and return | `P/more.rs` | `S/MoreDrawer.tsx` | 紧凑 / Compact | A | 修 / Repair |
| Alerts 入口和内容 / Alerts entry and content | `P/alerts.rs` | `S/PhoneAlerts.tsx`, `S/Shell.tsx` | 紧凑 / Compact | A | 接 / Wired |
| 对话列表和当前项 / Conversation list and selection | `components/chat_sidebar.rs`, `P/chat/history.rs` | `M/Sessions.tsx`, `M/Chat.tsx` | Caller-visible sessions | B | 接 / Wired |
| Agent 范围即时筛选 / Agent-scoped instant filter | `components/chat_sidebar.rs:1395,1711` | `M/Sessions.tsx` | 已加载 / Loaded | B | 修 / Repair |
| 新对话 / New conversation | `components/chat_sidebar.rs`, `W/chat/view.rs` | `M/Sessions.tsx`, `M/Chat.tsx` | Agent 可用 / Agent available | B | 接 / Wired |
| 会话改名 / Rename conversation | `components/chat_sidebar.rs` | `M/Sessions.tsx` | 可写会话 / Writable session | B | 接 / Wired |
| 删除会话 / Delete conversation | `components/chat_sidebar.rs` | `M/Sessions.tsx` | 可写会话 / Writable session | B | 接 / Wired |
| 读取会话历史 / Read conversation history | `W/chat/transcript.rs`, `P/chat/thread.rs` | `M/Chat.tsx`, `M/chat/TranscriptList.tsx` | 已选会话 / Selected session | B | 接 / Wired |
| 发送消息 / Send message | `W/chat/composer/mod.rs`, `P/chat/composer.rs` | `M/Chat.tsx` | 已连接 / Connected | C | 接 / Wired |
| 停止输出 / Stop reply | `W/chat/view.rs`, `W/chat/state/run_phase.rs` | `M/Chat.tsx`, `S/commands.ts` | 活动请求 / Active run | C | 接 / Wired |
| 附件选择及预览 / Select and preview attachments | `W/chat/composer/attachments.rs` | `M/Chat.tsx`, `M/chat/draftAttachments.ts`, `M/chat/ConversationFiles.tsx` | 宿主输入 / Host input | C | 接 / Wired |
| 斜杠命令补全 / Complete slash commands | `W/chat/composer/palette.rs` | `M/chat/ChatCommands.tsx`, `M/Chat.tsx` | Capability 可见 / Visible capability | C | 接 / Wired |
| 提及补全 / Mention completion | `W/chat/mention_palette.rs` | `M/Chat.tsx` | 输入中 / Composer active | C | 缺 / Gap |
| 切换 Agent / Select agent | `W/chat/agent_identity.rs` | `M/chat/ChatAgentPicker.tsx` | Caller-visible agents | C | 接 / Wired |
| 模型选择 / Select model | `W/chat/view.rs` | `M/chat/ModelPicker.tsx` | 已配置模型 / Configured models | C | 接 / Wired |
| 推理设置 / Reasoning controls | `W/chat/reasoning.rs`, `W/chat/dial_picker.rs` | `M/chat/ReasoningPicker.tsx`, `M/chat/ThoughtReader.tsx` | 模型支持 / Model supports it | C | 接 / Wired |
| 模式和执行等级 / Mode and execution tier | `W/chat/mode_picker.rs`, `W/chat/exec_tier_picker.rs` | `M/chat/ChatSessionOptions.tsx` | 权限和配置 / Role and config | C | 接 / Wired |
| 项目上下文 / Project context | `W/chat/project_menu.rs` | `M/chat/ComposerProjects.tsx` | Caller-visible projects | C | 接 / Wired |
| 上下文与压缩 / Context and compaction | `W/chat/context_gauge.rs` | `M/chat/ContextSheet.tsx` | 活动对话 / Open conversation | C | 接 / Wired |
| 工具批准 / Tool approval | `W/chat/tool_approvals.rs` | `M/chat/ExecutionApprovals.tsx` | 待处理审批 / Pending approval | C | 接 / Wired |
| 活动、计划和任务状态 / Activity, plan, and tasks | `W/chat/timeline.rs`, `W/chat/plan.rs`, `W/chat/todo_panel.rs` | `M/chat/Activity.tsx`, `M/Chat.tsx` | 运行生成的内容 / Run-produced state | C | 修 / Repair |
| 团队对话与任务 / Team chat and task actions | `W/chat/team_compose.rs`, `W/chat/team_task_logic.rs` | `M/chat/TeamConversation.tsx`, `M/Sessions.tsx` | 团队成员权限 / Team access | D | 接 / Wired |
| 语音输入与回放 / Voice input and playback | `W/chat/composer/voice.rs`, `W/chat/voice_playback.rs` | `M/Chat.tsx`, `M/Voice.tsx` | 语音配置和麦克风 / Voice config and microphone | G | 修 / Repair |
| 使用统计 / Usage metrics | `W/usage.rs`, `P/dashboard/menu.rs` | `M/UsageMetrics.tsx`, `M/Overview.tsx` | 可见用量 / Visible usage | E | 接 / Wired |
| 日志过滤与跟随 / Filter and follow logs | `W/logs.rs` | `M/GatewayLogs.tsx`, `M/Overview.tsx` | 管理权限 / Operator | E | 接 / Wired |
| 运行时与健康 / Runtime and health | `W/home.rs`, `W/runtimes.rs` | `M/Runtimes.tsx`, `M/Overview.tsx`, `M/DashboardMetrics.tsx` | 已连接 / Connected | E | 接 / Wired |
| 任务与追踪 / Tasks and tracing | `W/tasks.rs`, `W/agent_trace.rs` | `M/AgentTrace.tsx`, `M/Overview.tsx` | 可见运行 / Visible runs | E | 修 / Repair |
| 定时任务列表与编辑 / List and edit scheduled jobs | `W/dashboard_cron.rs`, `W/cron/job_list.rs`, `W/cron/job_editor.rs` | `M/ScheduledJobs.tsx`, `M/ScheduledJobEditor.tsx` | 有调度权限 / Scheduler access | E | 接 / Wired |
| 定时任务运行记录 / Scheduled job run history | `W/cron/run_history.rs` | `M/ScheduledJobs.tsx` | 有调度权限 / Scheduler access | E | 接 / Wired |
| Memory 列表与筛选 / Memory list and filter | `W/memory_hub/mod.rs`, `W/memory_hub/sidebar.rs`, `P/memory/list.rs` | `M/MemoryVault.tsx`, `M/CuratedMemory.tsx` | 可见分区 / Visible partitions | F | 接 / Wired |
| Memory 详情与来源 / Memory detail and provenance | `P/memory/detail.rs`, `W/memory_hub/mod.rs` | `M/MemoryVault.tsx`, `M/MemoryProvenance.tsx` | 选中记忆 / Selected memory | F | 接 / Wired |
| Memory 图谱与节点 / Memory graph and node inspection | `P/memory/graph.rs`, `W/memory_hub/mod.rs` | `M/MemoryNebula.tsx`, `M/NebulaCanvas.tsx` | 有图数据 / Graph data available | F | 接 / Wired |
| Agent 列表、添加与管理 / Agent list, creation, and management | `W/agents/mod.rs`, `W/agents/overview.rs`, `P/agents/list.rs` | `M/Agents.tsx`, `M/AgentManage.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired |
| Agent 文件 / Agent files | `W/agents/files.rs` | `M/AgentFiles.tsx` | 可写 Agent / Writable agent | D | 接 / Wired |
| Agent 技能 / Agent skills | `W/agents/skills.rs` | `M/AgentSkills.tsx` | 可见 Agent / Visible agent | D | 接 / Wired |
| Agent 渠道 / Agent channels | `W/agents/channels.rs` | `M/AgentLinks.tsx` | 可配置 Agent / Configurable agent | D | 接 / Wired |
| Agent 团队 / Agent teams | `W/agents/teams.rs` | `M/AgentLinks.tsx`, `M/Sessions.tsx` | 团队可见 / Visible teams | D | 接 / Wired |
| 团队创建与生命周期 / Create and manage teams | `W/teams/components/create_form.rs`, `W/teams/components/lifecycle.rs` | `M/Teams.tsx`, `M/TeamDetails.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired |
| 团队任务看板与详情 / Team board and task details | `W/teams/kanban.rs`, `W/teams/components/task_drawer.rs` | `M/Teams.tsx`, `M/TeamTaskActivity.tsx` | 团队可见 / Visible team | D | 修 / Repair |
| 团队计划图和运行回放 / Team plan graph and replay | `W/teams/plan_dag.rs`, `W/teams/replay.rs` | `M/TeamTaskActivity.tsx`, `M/chat/TeamConversation.tsx` | 有计划和事件 / Plan and events exist | D | 缺 / Gap |
| 团队工人 / Team workers | `W/teams/workers.rs` | `M/TeamWorkers.tsx` | 团队可见 / Visible team | D | 接 / Wired |
| 项目选择与创建 / Select or create project | `components/sidebar/projects.rs`, `components/project_page.rs` | `M/Projects.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired |
| 项目看板 / Project board | `components/project_page/kanban.rs` | `M/ProjectBoard.tsx` | 项目可见 / Visible project | D | 接 / Wired |
| 项目渠道 / Project channels | `components/project_page/channel_bindings.rs` | `M/ProjectChannels.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired |
| 项目记忆 / Project memory | `components/project_page/memory.rs` | `M/ProjectMemory.tsx` | 项目可见 / Visible project | D | 接 / Wired |
| 项目工作区和设置 / Project workspace and settings | `components/project_page/workspace.rs`, `components/project_page/settings.rs` | `M/ProjectWorkspace.tsx`, `M/ProjectWorkspaceSettings.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired |
| 浏览与安装扩展 / Browse and install extensions | `W/extensions/browse.rs`, `P/extensions/bar.rs` | `M/Extensions.tsx` | Catalog and install permission | D | 接 / Wired |
| 管理已装扩展 / Manage installed extensions | `W/extensions/installed.rs` | `M/Extensions.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired |
| 启动、切换和关闭终端 / Open, switch, and close terminals | `W/terminal/mod.rs`, `W/terminal/tabs.rs` | `M/Terminal.tsx` | Core 授权且有运行时 / Core authorization and runtime | G | 接 / Wired |
| 终端交互与尺寸 / Terminal input and resize | `W/terminal/keymap.rs`, `W/terminal/render.rs` | `M/Terminal.tsx` | 活动终端 / Active terminal | G | 接 / Wired |
| 浏览器会话与查看 / Browser session and viewer | `W/browser/session.rs`, `W/browser/viewer.rs` | `M/chat/BrowserWorkspace.tsx`, `M/BrowserViewer.tsx` | Broker and feature availability | G | 接 / Wired |
| 独立浏览器与启动 / Standalone browser and launch | `W/browser/standalone.rs`, `W/browser/launch.rs` | `M/chat/BrowserWorkspace.tsx`, `M/BrowserViewer.tsx` | Host capable | G | 修 / Repair |
| Canvas 库和编辑 / Canvas library and editing | `W/canvas/library.rs`, `W/canvas/editor.rs` | `M/chat/CanvasLibrary.tsx`, `M/chat/CanvasEditor.tsx` | 有权访问 Canvas / Canvas access | G | 接 / Wired |
| Canvas 草图与资产 / Canvas sketch and assets | `W/canvas/sketch.rs`, `W/canvas/asset_ingest.rs` | `M/chat/CanvasEditor.tsx` | 可写 Canvas / Writable canvas | G | 修 / Repair |
| Canvas 版组、演示与导出 / Canvas decks, presentation, and export | `W/canvas/decks.rs`, `W/canvas/present.rs`, `W/canvas/export.rs` | `M/chat/CanvasEditor.tsx`, `M/chat/DesignPreview.tsx` | 有画布或版组 / Canvas or deck exists | G | 修 / Repair |
| Voice 音频会话与字幕 / Voice session and captions | `W/voice/mod.rs`, `W/voice/caption_state.rs` | `M/Voice.tsx` | 麦克风和配置 / Microphone and config | G | 接 / Wired |
| Subagent 树、阶段和详情 / Subagent tree, phases, and detail | `W/subagent_tree/mod.rs`, `W/subagent_tree/state.rs` | `M/Subagents.tsx`, `M/Chat.tsx` | 有会话授权和子任务 / Session access and child runs | G | 接 / Wired |
| 设置分组即时筛选 / Instant Settings group filter | `components/mode_sidebar.rs:329–382` | `S/SettingsSidebar.tsx` | 设置可见 / Settings visible | H | 修 / Repair |
| 外观主题、材质、色调 / Appearance theme, material, and colors | `W/settings/appearance.rs`, `P/settings/appearance.rs` | `S/Settings.tsx`, `S/prefs.ts`，设置分支 / settings branch `S/SettingsAppearance.tsx` | Device preferences | H | 修 / Repair |
| 字体、字号和布局 / Font, size, and layout | `W/settings/appearance.rs`, `P/settings/appearance.rs` | `S/Settings.tsx`, `S/prefs.ts`，设置分支 / settings branch `S/SettingsAppearance.tsx` | Device preferences | H | 修 / Repair |
| 语言和打字速度 / Locale and typing speed | `W/settings/general.rs`, `W/settings/behavior.rs` | `S/Settings.tsx`, `S/prefs.ts` | Gateway locale and device speed | H | 修 / Repair |
| 连接配置 / Connection settings | `W/settings/network/connection.rs`, `P/settings/connection.rs` | `S/Settings.tsx` | 存在可编辑连接 / Editable connection | H | 接 / Wired |
| 生成与嵌入供应商 / Generation and embedding providers | `W/settings/generation_providers/mod.rs`, `W/settings/embedding_providers/mod.rs` | `S/Settings.tsx` and provider pages / 供应商页面 | 管理权限 / Operator | H | 接 / Wired |
| 重排供应商 / Reranking providers | `W/settings/reranking_providers/mod.rs` | `S/Settings.tsx` and provider pages / 供应商页面 | 管理权限 / Operator | H | 接 / Wired |
| MCP、技能与插件 / MCP, skills, and plugins | `W/settings/mcp.rs`, `W/settings/skills.rs`, `W/settings/plugins.rs` | `S/Settings.tsx` and extension pages / 扩展设置 | 管理权限 / Operator | H | 接 / Wired |
| 频道配置 / Configure messaging channels | `W/settings/channels/overview.rs`, `W/settings/channels/platform_page.rs` | `S/Settings.tsx` and channel pages / 渠道页面 | 管理权限 / Operator | H | 接 / Wired |
| 策略、授权和执行 / Policies, grants, and execution | `W/settings/policies.rs`, `W/settings/grants.rs`, `W/settings/execution.rs` | `S/Settings.tsx` and execution pages / 执行页面 | 管理权限 / Operator | H | 接 / Wired |
| 工作区与浏览器设置 / Workspace and browser settings | `W/settings/workspaces.rs`, `W/settings/browser.rs` | `S/Settings.tsx` and workspace pages / 工作区页面 | 管理权限 / Operator | H | 修 / Repair |
| 桌面自动启动 / Desktop autostart | `W/settings/desktop_autostart.rs` | `S/LaunchAtLogin.tsx`, `S/Settings.tsx` | 受支持桌面宿主 / Supported Desktop host | H | 接 / Wired |
| 存档全文检索 / Search archive contents | `W/settings/sessions/search.rs` | `S/SessionArchive.tsx`, `S/SessionArchiveSearch.tsx` | 显式提交与 Core 权限 / Submit explicitly with Core access | H | 接 / Wired |
| 录制自定义快捷键 / Record custom shortcuts | 当前 NSH 行为 / Existing NSH behavior | `S/Settings.tsx`, `S/commands.ts`，设置分支 / settings branch `S/ShortcutEditor.tsx` | Device preferences | H | 修 / Repair |
| Community UI 附着、权限和撤出 / Community UI attachment, permission, and removal | 当前 Capability 契约 / Current Capability contract | `M/CommunityModule.tsx`, `S/sdk.ts` | 声明权限与 Core 校验 / Declared permissions and Core enforcement | I | 接 / Wired |

| 回放 / Replay | 复用驱动 / Existing driver |
| --- | --- |
| A | `qa/nsh_panel_parity.py`, `qa/nsh_s2_shell/web-panel.cjs`, `interfaces/panel/App.test.tsx` |
| B | `qa/nsh_s2_shell/session_management.py`, `qa/nsh_s2_shell/session_management.cjs`, `qa/nsh_s2_shell/session_restart.py` |
| C | `qa/nsh_s3_chat/run.py`, `qa/nsh_s3_chat/web-chat.cjs`, `interfaces/panel/App.test.tsx` |
| D | `qa/nsh_s2_shell/team_conversation.py`, `qa/nsh_s2_shell/team_conversation.cjs`, `interfaces/panel/App.test.tsx` |
| E | `qa/nsh_s2_shell/session_wakeups_web.cjs`, `interfaces/panel/App.test.tsx` |
| F | `interfaces/panel/App.test.tsx` |
| G | `qa/nsh_s2_shell/canvas_loopback.py`, `qa/nsh_s2_shell/canvas_loopback.cjs`, `interfaces/panel/modules/Voice.test.tsx`, `interfaces/panel/App.test.tsx` |
| H | `qa/nsh_prefs/settings_routes.py`, `qa/nsh_prefs/web-settings.cjs`，已验收设置分支的 Windows 和 Web 恢复驱动 / Windows and Web restoration drivers from the settings branch |
| I | `qa/nsh_s2_shell/community_module.py`, `qa/nsh_s2_shell/community_module.cjs`, `src/gateway/handlers/panel_capabilities.rs` |

## 成对数据约定 / Paired input contract

用隔离的 Gateway profile。桌面和 Web 共用数据集 `100` 与 `1000`，每组 `main` 和 `panel-benchmark` 等分。会话由固定索引派生，索引越大 `updated_at` 越晚。每组每个 Agent 保留一对 `Panel shared title`、一个无主题会话、`Calibration English` 和 `校准中文`，其余标题为 `Panel fixture <agent> <index>`。只读 `sessions.list` 确认调用者可见计数，再从 UI 验证过滤目标、相同标题的稳定键、缺失主题的键查找，以及返回的结果数量。 / Use an isolated Gateway profile with 100 or 1000 sessions split evenly between `main` and `panel-benchmark`. IDs and strictly increasing `updated_at` values derive from the index. Give each agent duplicate, missing, English, and Chinese topics, and assign the remaining topics as above. Observe visible counts via `sessions.list` and verify matching counts and stable keys through the UI. The existing `qa/nsh_s2_shell/session_restart.py` replay shows Gateway profile setup and persisted sessions.

设置使用 `Appearance` 和 `外观` 检查匹配组和子项。导航使用 Chat → Overview → Settings，结束条件为当前目标中稳定、可交互的元素。记录请求规模、Core 返回量、首个 Tab 渲染量和筛选结果量。 / Use `Appearance` and `外观` for Settings group/page matching. Use Chat → Overview → Settings for navigation, stopping each measurement when a stable target is interactive. Record fixture size, Core response count, initial rendered row count, and filtered row count.

## 实测记录 / Measurement results

### 基线夹具校准 / Baseline fixture calibration

Windows 上用 Chrome 配对 `169fc17c1b` 的 Web 包，在 `1100 × 760` 的视窗记录首屏实际挂载行。Core SHA-256 `4ba9758c679ffc779a1eda5850540ba8f773841ee45ab4a125fcd688684412ef` 与设置验收一致。 / Chrome on Windows paired with the `169fc17c1b` Web package. Initial counts are mounted rows at `1100 × 760`. The Core digest matches Settings acceptance.

| 夹具 / Fixture | SHA-256 | Core 返回 / Returned | 首屏 / Initial | 中文 / Chinese | English | 同名 / Duplicates | 键 / Key |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | `75319527877b316870603990accbc577fdf48388fd6d106edf008b3a96f96c0f` | 100 | 25 | 2 | 2 | 4 | 2 |
| 1000 | `2d69e1959baadf671730b0f24808db293753dd4fcd70c7954532b8e886adfb7f` | 1000 | 25 | 2 | 2 | 4 | 2 |

`graphify-out/filter-calibration.log` 保存原始计数。名额按 Agent 等分，基线 Chat 搜索会返回两个 Agent 的匹配项。 / The log records the raw counts. Each agent has an equal share of the fixture, and baseline Chat search returns matches from both agents.

### 即时过滤回放 / Inline filter replay

`just panel-tsx-test` 通过 287 项 NSH 测试、类型检查和 51 项 Web Host 测试。真实 Chrome 回放使用上表的 100 条会话，验证拼音预编辑期间保留可见结果、确认后匹配中文，以及提交内容与预编辑内容相同的情形。Escape 恢复列表并保留输入焦点，过滤期间没有发起 `sessions.list`。归档全文搜索仅在按下 Search transcripts 后发送 `memory.sessions.search_summary`。 / The suite passed 287 NSH tests, type checking and 51 Web Host tests. Chrome replay with the 100-session fixture verified stable results during preedit, Chinese matching on commit, and committing text identical to the preedit value. Escape restored the list and retained focus. Filtering sent no `sessions.list` request. Archive search sent `memory.sessions.search_summary` only after pressing Search transcripts.

### 快捷键迁移 / Shortcut migration

`Mod+K` 聚焦当前视图的过滤框，继续读取 `shell.palette` 下已保存的自定义键或禁用状态。定向测试验证当前可见栏位、录键时暂停动作、紧凑布局无过滤框时保留输入焦点、`Mod+Shift+K` 查找会话，以及网络设置通过现有宿主桥接重连。`just panel-tsx-test` 通过 289 项 NSH 测试、类型检查和 51 项 Web Host 测试，`cargo test --locked -p shared-ui-logic` 通过 382 项。打包 Chrome 回放验证录制、改绑、实际聚焦并输入，以及重置。 / `Mod+K` focuses a filter in the active view and reads saved custom or cleared bindings under `shell.palette`. Focused tests cover pane visibility, shortcut recording, text focus in compact layouts without a filter, `Mod+Shift+K` for conversation search, and reconnect through the existing host bridge. The Panel suite passed 289 NSH tests, type checking, and 51 Web Host tests. The shared Rust suite passed 382 tests. Packaged Chrome verified shortcut recording, rebinding, focus and typing, and reset.

### 共享导航框架 / Shared navigation frame

Windows 原生回放覆盖英文与中文锚定菜单、关闭后保留设置页，以及亮色、暗色和 Glass 外观。Chrome 在 `390 × 780` 验证中文「更多」菜单保留设置 URL 与选中项、Escape 返回触发器、Enter 重开，并在宽屏和窄屏复用同一个主内容栏。打包回放暴露了窄屏菜单清除设置路由的问题，修复后两种宿主分别保存 9 张与 15 张 PNG 到 `graphify-out/task-5-desktop-replay` 和 `graphify-out/task-5-web-route`。两端回放都记录 Core 对 `policies.terminal` 的配置重载诊断，语言写入与读回通过。 / Native Windows replay covered the English and Chinese anchored menu, Settings route preservation, and light, dark, and Glass appearances. Chrome at `390 × 780` verified the localized More menu, selected Settings item, Escape focus return, reopening with Enter, and the same main landmark across widths. Packaged replay exposed and then verified the fix for the compact menu clearing the Settings route. The two output directories hold 9 and 15 PNGs respectively. Both replays verified the language write and readback and recorded the Core reload diagnostic for `policies.terminal`.

### 成对测量 / Paired measurements

基线和恢复后的交互延迟、包大小、有效样本与错误率将在两版构建和回放后登记。 / Record paired interaction latency, package size, valid samples, and error rate after building and replaying both revisions.
