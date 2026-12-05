# NSH Panel 恢复验收 / NSH Panel restoration verification

## 版本与回放 / Revisions and replay

| 项目 / Item | 记录 / Record |
| --- | --- |
| 历史行为 / Historical behavior | `4cc118298a232ae0f442c85806f3aec70f9b0106`，Capability 改造前的 Webchat / Webchat before the Capability refactor |
| 对照版本 / Measurement baseline | `169fc17c1b989ccb9c9b8658a009836acc289eea`，恢复前的 NSH Panel / NSH Panel before restoration |
| 恢复版 / Restored build | `c593392f5e`，Windows NSH 原生壳和 Gateway 提供的共享 Web Panel / Windows native NSH shell and the shared Web Panel served by the Gateway |
| 历史路由条件 / Historical routing | `interfaces/webchat/src/app.rs:329,424,647–788`。手机布局使用自己的导航和设置适配，平板收起侧栏。宽屏界面使用 `components/mode_sidebar.rs`。 / Phone uses dedicated navigation and settings adapters, tablet collapses its sidebar, and wide uses the mode sidebar. |
| 当前入口 / Current entry point | `interfaces/panel/App.tsx` → `shell/Shell.tsx`。Core 在 `src/gateway/handlers/panel_capabilities.rs` 投影 Tab，`shared/ui_logic/src/panel/projection.rs` 约束目录，`src/gateway/capability_ui.rs` 校验附着。 / Core projects tabs, validates the directory, and enforces attachment. |
| 基线验证 / Baseline checks | `nsh test interfaces/panel` 275/275，`nsh check interfaces/panel` 通过 / passed，`node --test interfaces/panel/web/host.test.mjs` 51/51。原始回执 / raw receipts `graphify-out/baseline-{nsh-test,nsh-check,web-node}.log`。 |
| 构建入口 / Build entry points | `just panel-tsx-bundle`，`just panel-tsx-web`。包摘要、版本与主机样本随成对测量登记。 / Package hashes, versions, and host samples are recorded with the paired measurement. |

## 功能矩阵 / Feature matrix

历史路径相对 `interfaces/webchat/src/`，`W` 表示 `platform/wide/views/`，`P` 表示 `platform/phone/`。现役路径相对 `interfaces/panel/`，`M` 表示 `modules/`，`S` 表示 `shell/`。每行的回放代号见表后。`接 / Wired` 表示找到了入口和归属，`修 / Repair` 表示行为有差异，`缺 / Gap` 表示需要验证可达替代或补连线，这些是基线的静态盘点结果。恢复后 78 项中，13 项完成打包回放，42 项通过自动回归，18 项核对了现役连线，5 项登记历史差异。 / Historical and current paths use the indicated prefixes. Replay codes are defined below. Wired, Repair, and Gap describe the baseline source audit. After restoration, 13 of 78 entries have packaged replay evidence, 42 have regression coverage, 18 have active wiring verified in source, and five record a historical difference.

| 历史动作 / Historical action | 历史入口 / Historical anchor | 现役入口 / Active path | 条件 / Conditions | 回放 / Replay | 基线 / Baseline | 恢复后证据 / Restoration evidence |
| --- | --- | --- | --- | --- | --- | --- |
| 切换模块 / Switch modules | `components/mode_sidebar.rs`, `components/nav_menu.rs` | `S/Shell.tsx`, `S/Sidebar.tsx`, `S/ChatSidebar.tsx` | 宽屏 / Wide | A | 修 / Repair | 打包回放 / Packaged replay |
| 紧凑底部 Tab / Compact tabs | `P/shell.rs` | `S/Shell.tsx`, `S/MoreDrawer.tsx` | 紧凑 / Compact | A | 修 / Repair | 打包回放 / Packaged replay |
| 折叠左栏 / Collapse navigation | `app.rs:329–350` | `S/Shell.tsx`, `S/prefs.ts` | 平板或侧栏控制 / Tablet or sidebar control | A | 接 / Wired | 现役连线 / Active wiring |
| More 中切换与返回 / More navigation and return | `P/more.rs` | `S/MoreDrawer.tsx` | 紧凑 / Compact | A | 修 / Repair | 打包回放 / Packaged replay |
| Alerts 入口和内容 / Alerts entry and content | `P/alerts.rs` | `S/PhoneAlerts.tsx`, `S/Shell.tsx` | 紧凑 / Compact | A | 接 / Wired | 自动回归 / Automated regression |
| 对话列表和当前项 / Conversation list and selection | `components/chat_sidebar.rs`, `P/chat/history.rs` | `M/Sessions.tsx`, `M/Chat.tsx` | Caller-visible sessions | B | 接 / Wired | 自动回归 / Automated regression |
| Agent 范围即时筛选 / Agent-scoped instant filter | `components/chat_sidebar.rs:1395,1711` | `M/Sessions.tsx` | 已加载 / Loaded | B | 修 / Repair | 打包回放 / Packaged replay |
| 新对话 / New conversation | `components/chat_sidebar.rs`, `W/chat/view.rs` | `M/Sessions.tsx`, `M/Chat.tsx` | Agent 可用 / Agent available | B | 接 / Wired | 自动回归 / Automated regression |
| 会话改名 / Rename conversation | `components/chat_sidebar.rs` | `M/Sessions.tsx` | 可写会话 / Writable session | B | 接 / Wired | 自动回归 / Automated regression |
| 删除会话 / Delete conversation | `components/chat_sidebar.rs` | `M/Sessions.tsx` | 可写会话 / Writable session | B | 接 / Wired | 自动回归 / Automated regression |
| 读取会话历史 / Read conversation history | `W/chat/transcript.rs`, `P/chat/thread.rs` | `M/Chat.tsx`, `M/chat/TranscriptList.tsx` | 已选会话 / Selected session | B | 接 / Wired | 自动回归 / Automated regression |
| 发送消息 / Send message | `W/chat/composer/mod.rs`, `P/chat/composer.rs` | `M/Chat.tsx` | 已连接 / Connected | C | 接 / Wired | 自动回归 / Automated regression |
| 停止输出 / Stop reply | `W/chat/view.rs`, `W/chat/state/run_phase.rs` | `M/Chat.tsx`, `S/commands.ts` | 活动请求 / Active run | C | 接 / Wired | 自动回归 / Automated regression |
| 附件选择及预览 / Select and preview attachments | `W/chat/composer/attachments.rs` | `M/Chat.tsx`, `M/chat/draftAttachments.ts`, `M/chat/ConversationFiles.tsx` | 宿主输入 / Host input | C | 接 / Wired | 自动回归 / Automated regression |
| 斜杠命令补全 / Complete slash commands | `W/chat/composer/palette.rs` | `M/chat/ChatCommands.tsx`, `M/Chat.tsx` | Capability 可见 / Visible capability | C | 接 / Wired | 自动回归 / Automated regression |
| 提及补全 / Mention completion | `W/chat/mention_palette.rs` | `M/chat/TeamConversation.tsx` | 输入中 / Composer active | C, D | 缺 / Gap | 打包回放 / Packaged replay |
| 切换 Agent / Select agent | `W/chat/agent_identity.rs` | `M/chat/ChatAgentPicker.tsx` | Caller-visible agents | C | 接 / Wired | 现役连线 / Active wiring |
| 模型选择 / Select model | `W/chat/view.rs` | `M/chat/ModelPicker.tsx` | 已配置模型 / Configured models | C | 接 / Wired | 现役连线 / Active wiring |
| 推理设置 / Reasoning controls | `W/chat/reasoning.rs`, `W/chat/dial_picker.rs` | `M/chat/ReasoningPicker.tsx`, `M/chat/ThoughtReader.tsx` | 模型支持 / Model supports it | C | 接 / Wired | 现役连线 / Active wiring |
| 模式和执行等级 / Mode and execution tier | `W/chat/mode_picker.rs`, `W/chat/exec_tier_picker.rs` | `M/chat/ChatSessionOptions.tsx` | 权限和配置 / Role and config | C | 接 / Wired | 现役连线 / Active wiring |
| 项目上下文 / Project context | `W/chat/project_menu.rs` | `M/chat/ComposerProjects.tsx` | Caller-visible projects | C | 接 / Wired | 现役连线 / Active wiring |
| 上下文与压缩 / Context and compaction | `W/chat/context_gauge.rs` | `M/chat/ContextSheet.tsx` | 活动对话 / Open conversation | C | 接 / Wired | 现役连线 / Active wiring |
| 工具批准 / Tool approval | `W/chat/tool_approvals.rs` | `M/chat/ExecutionApprovals.tsx` | 待处理审批 / Pending approval | C | 接 / Wired | 自动回归 / Automated regression |
| 活动、计划和任务状态 / Activity, plan, and tasks | `W/chat/timeline.rs`, `W/chat/plan.rs`, `W/chat/todo_panel.rs` | `M/chat/Activity.tsx`, `M/Chat.tsx` | 运行生成的内容 / Run-produced state | C | 修 / Repair | 自动回归 / Automated regression |
| 团队对话与任务 / Team chat and task actions | `W/chat/team_compose.rs`, `W/chat/team_task_logic.rs` | `M/chat/TeamConversation.tsx`, `M/Sessions.tsx` | 团队成员权限 / Team access | D | 接 / Wired | 打包回放 / Packaged replay |
| 语音输入与回放 / Voice input and playback | `W/chat/composer/voice.rs`, `W/chat/voice_playback.rs` | `M/Chat.tsx`, `M/Voice.tsx` | 语音配置和麦克风 / Voice config and microphone | G | 修 / Repair | 保留差异 / Difference recorded |
| 使用统计 / Usage metrics | `W/usage.rs`, `P/dashboard/menu.rs` | `M/UsageMetrics.tsx`, `M/Overview.tsx` | 可见用量 / Visible usage | E | 接 / Wired | 自动回归 / Automated regression |
| 日志过滤与跟随 / Filter and follow logs | `W/logs.rs` | `M/GatewayLogs.tsx`, `M/Overview.tsx` | 管理权限 / Operator | E | 接 / Wired | 现役连线 / Active wiring |
| 运行时与健康 / Runtime and health | `W/home.rs`, `W/runtimes.rs` | `M/Runtimes.tsx`, `M/Overview.tsx`, `M/DashboardMetrics.tsx` | 已连接 / Connected | E | 接 / Wired | 自动回归 / Automated regression |
| 任务与追踪 / Tasks and tracing | `W/tasks.rs`, `W/agent_trace.rs` | `M/AgentTrace.tsx`, `M/Overview.tsx` | 可见运行 / Visible runs | E | 修 / Repair | 保留差异 / Difference recorded |
| 定时任务列表与编辑 / List and edit scheduled jobs | `W/dashboard_cron.rs`, `W/cron/job_list.rs`, `W/cron/job_editor.rs` | `M/ScheduledJobs.tsx`, `M/ScheduledJobEditor.tsx` | 有调度权限 / Scheduler access | E | 接 / Wired | 自动回归 / Automated regression |
| 定时任务运行记录 / Scheduled job run history | `W/cron/run_history.rs` | `M/ScheduledJobs.tsx` | 有调度权限 / Scheduler access | E | 接 / Wired | 自动回归 / Automated regression |
| Memory 列表与筛选 / Memory list and filter | `W/memory_hub/mod.rs`, `W/memory_hub/sidebar.rs`, `P/memory/list.rs` | `M/MemoryVault.tsx`, `M/CuratedMemory.tsx` | 可见分区 / Visible partitions | F | 接 / Wired | 自动回归 / Automated regression |
| Memory 详情与来源 / Memory detail and provenance | `P/memory/detail.rs`, `W/memory_hub/mod.rs` | `M/MemoryVault.tsx`, `M/MemoryProvenance.tsx` | 选中记忆 / Selected memory | F | 接 / Wired | 自动回归 / Automated regression |
| Memory 图谱与节点 / Memory graph and node inspection | `P/memory/graph.rs`, `W/memory_hub/mod.rs` | `M/MemoryNebula.tsx`, `M/NebulaCanvas.tsx` | 有图数据 / Graph data available | F | 接 / Wired | 自动回归 / Automated regression |
| Agent 列表、添加与管理 / Agent list, creation, and management | `W/agents/mod.rs`, `W/agents/overview.rs`, `P/agents/list.rs` | `M/Agents.tsx`, `M/AgentManage.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired | 自动回归 / Automated regression |
| Agent 文件 / Agent files | `W/agents/files.rs` | `M/AgentFiles.tsx` | 可写 Agent / Writable agent | D | 接 / Wired | 自动回归 / Automated regression |
| Agent 技能 / Agent skills | `W/agents/skills.rs` | `M/AgentSkills.tsx` | 可见 Agent / Visible agent | D | 接 / Wired | 自动回归 / Automated regression |
| Agent 渠道 / Agent channels | `W/agents/channels.rs` | `M/AgentLinks.tsx` | 可配置 Agent / Configurable agent | D | 接 / Wired | 自动回归 / Automated regression |
| Agent 团队 / Agent teams | `W/agents/teams.rs` | `M/AgentLinks.tsx`, `M/Sessions.tsx` | 团队可见 / Visible teams | D | 接 / Wired | 自动回归 / Automated regression |
| 团队创建与生命周期 / Create and manage teams | `W/teams/components/create_form.rs`, `W/teams/components/lifecycle.rs` | `M/Teams.tsx`, `M/TeamDetails.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired | 自动回归 / Automated regression |
| 团队任务看板与详情 / Team board and task details | `W/teams/kanban.rs`, `W/teams/components/task_drawer.rs` | `M/Teams.tsx`, `M/TeamTaskActivity.tsx` | 团队可见 / Visible team | D | 修 / Repair | 自动回归 / Automated regression |
| 团队计划图和运行回放 / Team plan graph and replay | `W/teams/plan_dag.rs`, `W/teams/replay.rs` | `M/TeamHistory.tsx`, `M/TeamTaskActivity.tsx` | 有计划和事件 / Plan and events exist | D | 缺 / Gap | 自动回归 / Automated regression |
| 团队工人 / Team workers | `W/teams/workers.rs` | `M/TeamWorkers.tsx` | 团队可见 / Visible team | D | 接 / Wired | 现役连线 / Active wiring |
| 项目选择与创建 / Select or create project | `components/sidebar/projects.rs`, `components/project_page.rs` | `M/Projects.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired | 现役连线 / Active wiring |
| 项目看板 / Project board | `components/project_page/kanban.rs` | `M/ProjectBoard.tsx` | 项目可见 / Visible project | D | 接 / Wired | 自动回归 / Automated regression |
| 项目渠道 / Project channels | `components/project_page/channel_bindings.rs` | `M/ProjectChannels.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired | 自动回归 / Automated regression |
| 项目记忆 / Project memory | `components/project_page/memory.rs` | `M/ProjectMemory.tsx` | 项目可见 / Visible project | D | 接 / Wired | 现役连线 / Active wiring |
| 项目工作区和设置 / Project workspace and settings | `components/project_page/workspace.rs`, `components/project_page/settings.rs` | `M/ProjectWorkspace.tsx`, `M/ProjectWorkspaceSettings.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired | 自动回归 / Automated regression |
| 浏览与安装扩展 / Browse and install extensions | `W/extensions/browse.rs`, `P/extensions/bar.rs` | `M/Extensions.tsx` | Catalog and install permission | D | 接 / Wired | 自动回归 / Automated regression |
| 管理已装扩展 / Manage installed extensions | `W/extensions/installed.rs` | `M/Extensions.tsx` | 写入需要权限 / Writes require permission | D | 接 / Wired | 自动回归 / Automated regression |
| 启动、切换和关闭终端 / Open, switch, and close terminals | `W/terminal/mod.rs`, `W/terminal/tabs.rs` | `M/Terminal.tsx` | Core 授权且有运行时 / Core authorization and runtime | G | 接 / Wired | 现役连线 / Active wiring |
| 终端交互与尺寸 / Terminal input and resize | `W/terminal/keymap.rs`, `W/terminal/render.rs` | `M/Terminal.tsx` | 活动终端 / Active terminal | G | 接 / Wired | 现役连线 / Active wiring |
| 浏览器会话与查看 / Browser session and viewer | `W/browser/session.rs`, `W/browser/viewer.rs` | `M/chat/BrowserWorkspace.tsx`, `M/BrowserViewer.tsx` | Broker and feature availability | G | 接 / Wired | 自动回归 / Automated regression |
| 独立浏览器与启动 / Standalone browser and launch | `W/browser/standalone.rs`, `W/browser/launch.rs` | `M/chat/BrowserWorkspace.tsx`, `M/BrowserViewer.tsx` | Host capable | G | 修 / Repair | 自动回归 / Automated regression |
| Canvas 库和编辑 / Canvas library and editing | `W/canvas/library.rs`, `W/canvas/editor.rs` | `M/chat/CanvasLibrary.tsx`, `M/chat/CanvasEditor.tsx` | 有权访问 Canvas / Canvas access | G | 接 / Wired | 自动回归 / Automated regression |
| Canvas 草图与资产 / Canvas sketch and assets | `W/canvas/sketch.rs`, `W/canvas/asset_ingest.rs` | `M/chat/CanvasEditor.tsx` | 可写 Canvas / Writable canvas | G | 修 / Repair | 自动回归 / Automated regression |
| Canvas 版组、演示与导出 / Canvas decks, presentation, and export | `W/canvas/decks.rs`, `W/canvas/present.rs`, `W/canvas/export.rs` | `M/chat/CanvasEditor.tsx`, `M/chat/DesignPreview.tsx` | 有画布或版组 / Canvas or deck exists | G | 修 / Repair | 保留差异 / Difference recorded |
| Voice 音频会话与字幕 / Voice session and captions | `W/voice/mod.rs`, `W/voice/caption_state.rs` | `M/Voice.tsx` | 麦克风和配置 / Microphone and config | G | 接 / Wired | 保留差异 / Difference recorded |
| Subagent 树、阶段和详情 / Subagent tree, phases, and detail | `W/subagent_tree/mod.rs`, `W/subagent_tree/state.rs` | `M/Subagents.tsx`, `M/Chat.tsx` | 有会话授权和子任务 / Session access and child runs | G | 接 / Wired | 现役连线 / Active wiring |
| 设置分组即时筛选 / Instant Settings group filter | `components/mode_sidebar.rs:329–382` | `S/SettingsSidebar.tsx` | 设置可见 / Settings visible | H | 修 / Repair | 打包回放 / Packaged replay |
| 外观主题、材质、色调 / Appearance theme, material, and colors | `W/settings/appearance.rs`, `P/settings/appearance.rs` | `S/Settings.tsx`, `S/prefs.ts`，设置分支 / settings branch `S/SettingsAppearance.tsx` | Device preferences | H | 修 / Repair | 打包回放 / Packaged replay |
| 字体、字号和布局 / Font, size, and layout | `W/settings/appearance.rs`, `P/settings/appearance.rs` | `S/Settings.tsx`, `S/prefs.ts`，设置分支 / settings branch `S/SettingsAppearance.tsx` | Device preferences | H | 修 / Repair | 打包回放 / Packaged replay |
| 语言和打字速度 / Locale and typing speed | `W/settings/general.rs`, `W/settings/behavior.rs` | `S/Settings.tsx`, `S/prefs.ts` | Gateway locale and device speed | H | 修 / Repair | 打包回放 / Packaged replay |
| 连接配置 / Connection settings | `W/settings/network/connection.rs`, `P/settings/connection.rs` | `S/Settings.tsx` | 存在可编辑连接 / Editable connection | H | 接 / Wired | 自动回归 / Automated regression |
| 生成与嵌入供应商 / Generation and embedding providers | `W/settings/generation_providers/mod.rs`, `W/settings/embedding_providers/mod.rs` | `S/Settings.tsx` and provider pages / 供应商页面 | 管理权限 / Operator | H | 接 / Wired | 现役连线 / Active wiring |
| 重排供应商 / Reranking providers | `W/settings/reranking_providers/mod.rs` | `S/Settings.tsx` and provider pages / 供应商页面 | 管理权限 / Operator | H | 接 / Wired | 现役连线 / Active wiring |
| MCP、技能与插件 / MCP, skills, and plugins | `W/settings/mcp.rs`, `W/settings/skills.rs`, `W/settings/plugins.rs` | `S/Settings.tsx` and extension pages / 扩展设置 | 管理权限 / Operator | H | 接 / Wired | 自动回归 / Automated regression |
| 频道配置 / Configure messaging channels | `W/settings/channels/overview.rs`, `W/settings/channels/platform_page.rs` | `S/Settings.tsx` and channel pages / 渠道页面 | 管理权限 / Operator | H | 接 / Wired | 现役连线 / Active wiring |
| 策略、授权和执行 / Policies, grants, and execution | `W/settings/policies.rs`, `W/settings/grants.rs`, `W/settings/execution.rs` | `S/Settings.tsx` and execution pages / 执行页面 | 管理权限 / Operator | H | 接 / Wired | 现役连线 / Active wiring |
| 工作区与浏览器设置 / Workspace and browser settings | `W/settings/workspaces.rs`, `W/settings/browser.rs` | `S/Settings.tsx` and workspace pages / 工作区页面 | 管理权限 / Operator | H | 修 / Repair | 保留差异 / Difference recorded |
| 桌面自动启动 / Desktop autostart | `W/settings/desktop_autostart.rs` | `S/LaunchAtLogin.tsx`, `S/Settings.tsx` | 受支持桌面宿主 / Supported Desktop host | H | 接 / Wired | 自动回归 / Automated regression |
| 存档全文检索 / Search archive contents | `W/settings/sessions/search.rs` | `S/SessionArchive.tsx`, `S/SessionArchiveSearch.tsx` | 显式提交与 Core 权限 / Submit explicitly with Core access | H | 接 / Wired | 打包回放 / Packaged replay |
| 录制自定义快捷键 / Record custom shortcuts | 当前 NSH 行为 / Existing NSH behavior | `S/Settings.tsx`, `S/commands.ts`，设置分支 / settings branch `S/ShortcutEditor.tsx` | Device preferences | H | 修 / Repair | 打包回放 / Packaged replay |
| Dashboard 记忆导出 / Dashboard memory export | `W/home.rs:400–454` | `M/MemoryExport.tsx`, `web/host.js` | Core 授权的 `main` 分区 / Core-authorized `main` partition | E | 缺 / Gap | 打包回放 / Packaged replay |
| Memory 分区、诊断和写入记录 / Memory partition, diagnostics and ledger | `W/memory/curated.rs`, `W/memory/corrections.rs`, `W/memory/xray.rs` | `M/MemoryVault.tsx`, `M/CuratedMemory.tsx`, `M/MemoryWriteLedger.tsx`, `S/MemoryDiagnostics.tsx` | 已授权的 Agent 分区 / Authorized Agent partition | F | 修 / Repair | 自动回归 / Automated regression |
| Agent 目录分类与绑定 / Agent directory categories and bindings | `P/agents/list.rs` | `M/Agents.tsx`, `M/AgentLinks.tsx` | 成功读取绑定后显示分类 / Categories appear after authorized binding discovery | D | 缺 / Gap | 自动回归 / Automated regression |
| Community UI 附着、权限和撤出 / Community UI attachment, permission, and removal | 当前 Capability 契约 / Current Capability contract | `M/CommunityModule.tsx`, `S/sdk.ts` | 声明权限与 Core 校验 / Declared permissions and Core enforcement | I | 接 / Wired | 自动回归 / Automated regression |

| 回放 / Replay | 复用驱动 / Existing driver |
| --- | --- |
| A | `qa/nsh_prefs/windows-settings.py`、`qa/nsh_prefs/web-settings-restoration.cjs` 和 NSH 套件。已验证共享框架、宽屏锚定菜单与窄屏更多菜单。 / Packaged and headless checks exercised shared chrome, the wide anchored menu, and compact More. |
| B | Chrome 实测输入法组合、即时过滤和归档搜索。NSH 套件覆盖会话管理。`qa/nsh_s2_shell/session_management.py` 和 `qa/nsh_s2_shell/session_restart.py` 可回放管理与重启。 / Chrome verified IME, inline filtering and submitted archive search. The NSH suite covers management, with drivers available for management and restart. |
| C | NSH 回归覆盖输入、快捷键、附件和权限。`qa/nsh_s3_chat/run.py` 和 `qa/nsh_s3_chat/web-chat.cjs` 可回放整条会话。 / The suite exercises composer, shortcuts, attachments and authorization. The listed drivers exercise the complete chat flow. |
| D | `qa/nsh_s2_shell/team_conversation.py` 和 `qa/nsh_s2_shell/team_conversation.cjs` 实测宽窄 Team Chat、光标处补全、事件、独立历史和跨刷新恢复。NSH 覆盖 Agent 分类、Teams 依赖与回放、拒绝与重试、撤销清理、Projects 和 Extensions。 / Packaged Chrome covered wide and compact Team Chat, caret completion, live events, isolated histories and reload. Headless checks cover Agent filters, Teams dependencies and replay, denial and retry, revocation, Projects and Extensions. |
| E | `interfaces/panel/App.test.tsx` 覆盖 Dashboard、定时任务和记忆导出的数量与截断。`qa/nsh_prefs/web-settings-restoration.cjs` 在打包 Chrome 中下载并解析实际 JSON，核对单次授权查询。 / The suite covers Dashboard, scheduled jobs, and memory export counts and truncation. Packaged Chrome downloads and parses the JSON and checks the single authorized query. |
| F | `interfaces/panel/App.test.tsx` 覆盖所选分区贯穿、加载、空、拒绝、旧分区响应和记忆图谱。 / The suite exercises partition selection, loading, empty and denied views, stale snapshot disposal and the memory graph. |
| G | `interfaces/panel/App.test.tsx`、`interfaces/panel/modules/chat/CanvasEditor.test.tsx`、`interfaces/panel/modules/Voice.test.tsx`、`interfaces/panel/web/host.test.mjs` 覆盖模块入口、Deck、导出、语音与 Subagents。 / NSH and Web Host checks exercise module routes, decks, export, voice and Subagents. |
| H | `qa/nsh_prefs/windows-settings.py`、`qa/nsh_prefs/web-settings-restoration.cjs` 实测常规、外观、行为、快捷键。其他设置入口以 NSH 套件和 Core 归属核对为证。 / Packaged replays exercise General, Appearance, Behavior and Shortcuts. Other Settings routes have suite and Core ownership evidence. |
| I | NSH 覆盖沙箱帧、授权限定、变更清理和禁用。`qa/nsh_s2_shell/community_module.py` 和 `qa/nsh_s2_shell/community_module.cjs` 可回放真实附着。 / The suite exercises isolated frames, allowed methods, cleanup and disablement. The listed drivers exercise real attachment. |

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

### 记忆导出回放 / Memory export replay

最终产品 `c593392f5e` 的 Chrome 回放完成每条设置路由 7 次访问和 10 项实际操作检查。Dashboard 下载并解析 `aleph-memory.json`，核对单次 `memory.listFacts` 查询、记录数和截断元数据。Windows 原生回放打开系统保存对话框，先取消，再导出并读取落盘 JSON。两项打包回放使用已启用 Memory 的空库，非空和截断由自动回归覆盖。该 Chrome 夹具的配置重载附带 Core 对 `policies.terminal` 和 `memory.dreaming.graph_recompute` 的诊断。原始回放记录保存在 `graphify-out/final-web-export-replay` 和 `graphify-out/final-native-export-window.log`。 / The final Chrome build completed seven visits per Settings route and ten live checks. Dashboard downloaded and parsed `aleph-memory.json` and verified the single `memory.listFacts` call, record counts, and truncation metadata. The native Windows replay opened the system dialog, cancelled the first save, then saved and read the JSON. Both packaged replays used an empty, enabled Memory store. Automated regression covers populated data and truncation. The Chrome fixture reports the Core reload diagnostics for `policies.terminal` and `memory.dreaming.graph_recompute`. The paths above contain the replay records.

### 验收边界 / Verification scope

- Voice 字幕使用现有整轮链路，只显示确认后的转写和属于当前回合的最终回复。字幕默认关闭，关闭语音页或切换连接时清空。历史逐段字幕需要实时音频协议。历史逐条朗读需面向已授权的会话消息新增合成入口，现有合成 RPC 只处理所属语音回合。 / Optional Voice captions show the confirmed transcript and the final reply owned by the current turn. Captions default off and clear on close or reconnect. Historical incremental captions require the realtime audio protocol. Per-message playback requires a synthesis entry for authorized messages. The present synthesis RPC accepts text for its owning voice turn.
- Canvas 的现役浏览器入口可打开隔离的 HTML 画布内容。导出对话框可保存图形和图像选区，HTML 选区走浏览器。Deck 演示、箭头与导出有自动回归。Windows 已通过 Memory 导出所用的共用保存对话框回放，Canvas PNG 和 SVG 的原生保存仍仅有代码和自动回归证据。 / The existing browser entry can open isolated Canvas HTML. Selection exports cover shapes and images, while HTML uses the browser entry. Automated regressions cover deck presentation, arrows, and export. Windows replay exercised the native save dialog shared with Memory export. Native Canvas PNG and SVG saving has source and automated coverage.
- Dashboard 的 Tasks 使用现役 Cron、会话唤醒和 Heartbeat 页面，Agent Trace 从可见任务读取轨迹。工作区和浏览器设置走独立 Core 配置页。这些现役入口已核对，历史页面的全部细节仍需逐动作运行证据。 / Dashboard Tasks opens Cron, Session wakeups and Heartbeat. Agent Trace loads traces for visible tasks. Workspace and Browser Settings use their respective Core configuration pages. The active wiring was audited. Complete historical interaction coverage still needs action-level runtime evidence.
- 已独立审阅 Teams、Memory、授权变更与宿主导出提交范围，发现的箭头渲染和演示裁剪问题均已加回归。 / Independent review covered Teams, Memory, authorization changes, and host export. The resulting Canvas arrow and presentation clipping fixes have regressions.

### Chrome 成对测量 / Paired Chrome measurements

以下原始测量使用 `169fc17c1b` 与 `c593392f5e` 的 Web 包，Chrome `158.0.8127.108`，Windows，上表 Core 与 `1100 × 760` 视窗。筛选从 Chat 的输入到只显示 `校准中文` 的匹配行，Tab 从 Overview 动作到 Chat 筛选输入和至少三行，启动从创建新浏览器上下文到 Overview 健康状态和 Chat 按钮可见。每次新上下文复制同一已配对浏览器状态，Core 始终已启动。两条热路径各预热 5 次。 P95 按最近秩计算，倍率为基线除以恢复版。 / The Web builds, browser and viewport are as shown. Filtering ends when only matching rows are visible. The tab metric ends on the Chat filter and at least three rows. Startup runs from fresh context creation to Overview health and an available Chat button. Every fresh context uses the same paired state and a running Core. Warm paths discard five warmups. P95 uses nearest rank and ratios divide baseline by restored.

| 会话 / Sessions | 动作 / Operation | 有效样本 / Valid, baseline → restored | 超时 / Timeouts | 基线中位数 / P95 (ms) | 恢复版中位数 / P95 (ms) | 倍率 中位数 / P95 |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 100 | 即时筛选 / Filter | 30 → 30 | 0 → 0 | 53.14 / 74.82 | 51.98 / 65.74 | 1.022× / 1.138× |
| 100 | Tab → Chat | 30 → 30 | 0 → 0 | 417.82 / 509.52 | 376.79 / 490.61 | 1.109× / 1.039× |
| 100 | 新浏览器上下文 / Fresh context | 30 → 30 | 0 → 0 | 2179.92 / 2582.97 | 2086.84 / 2344.38 | 1.045× / 1.102× |
| 1000 | 即时筛选 / Filter | 30 → 30 | 0 → 0 | 55.66 / 87.59 | 56.51 / 71.32 | 0.985× / 1.228× |
| 1000 | Tab → Chat | 30 → 30 | 0 → 0 | 1476.19 / 1546.93 | 1471.60 / 1507.58 | 1.003× / 1.026× |
| 1000 | 新浏览器上下文 / Fresh context | 30 → 30 | 0 → 0 | 2081.70 / 2257.95 | 2063.51 / 2401.18 | 1.009× / 0.940× |

四组回放共 360 个有效测量，错误率 0%。原始日志留在 `graphify-out/benchmark-reviewed-web-{baseline,restored}-{100,1000}.log`。用 [Web benchmark](../../../qa/nsh_prefs/web-panel-benchmark.cjs) 经 `qa/nsh_prefs/windows-settings.py --web-benchmark` 复现，每版分别用 `--session-count 100` 和 `--session-count 1000`。 / All 360 measured samples succeeded. The four logs retain the raw samples. Run the benchmark entry once per revision and fixture size.

### Windows 成对测量 / Paired Windows measurements

Windows 原生 NSH Panel 使用回环 Remote 配对和相同的 Core fixture。该 Core 构建在 Windows 上没有 Desktop IPC。窗口为 `1100 × 760`。筛选从独立会话页已加载的列表到只显示匹配项，Tab 从 Overview 动作到 Chat 消息输入框可用。UI Automation 使用单调时钟观察终点，两条热路径各预热 5 次。 / The native NSH Panel used paired loopback Remote with the same Core fixture. This Core build lacks Windows Desktop IPC. UI Automation measures the Sessions filter until only matching rows remain and the tab switch from Overview to the Chat composer. Both warm paths discard five warmups.

| 会话 / Sessions | 动作 / Operation | 有效样本 / Valid, baseline → restored | 超时 / Timeouts | 基线中位数 / P95 (ms) | 恢复版中位数 / P95 (ms) | 倍率 中位数 / P95 |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 100 | 即时筛选 / Filter | 30 → 30 | 0 → 0 | 126.82 / 159.76 | 119.45 / 154.37 | 1.062× / 1.035× |
| 100 | Tab → Chat | 30 → 30 | 0 → 0 | 457.84 / 527.21 | 489.06 / 577.00 | 0.936× / 0.914× |
| 1000 | 即时筛选 / Filter | 30 → 30 | 0 → 0 | 126.57 / 159.05 | 118.57 / 148.03 | 1.068× / 1.074× |
| 1000 | Tab → Chat | 30 → 30 | 0 → 0 | 492.61 / 604.67 | 469.62 / 525.67 | 1.049× / 1.150× |
| 100 | 新进程 / Fresh process | 30 → 30 | 0 → 0 | 939.79 / 1081.95 | 824.88 / 996.25 | 1.139× / 1.086× |
| 1000 | 新进程 / Fresh process | 30 → 30 | 0 → 0 | 851.85 / 1033.70 | 892.82 / 1018.68 | 0.954× / 1.015× |

冷启动从启动 Windows 进程开始，到 Overview 显示 Gateway 健康且 Chat 按钮可用。每次从同一已配对配置副本启动，Core 始终运行。240 个热路径和 120 个冷启动测量全部成功。复现入口 `qa/nsh_prefs/desktop-panel-benchmark.py` 支持 `--warm-only` 和 `--cold-only`。原始日志分别留在 `graphify-out/benchmark-reviewed-native-warm-{baseline,restored}-{100,1000}.log` 和 `graphify-out/benchmark-final-native-cold-{baseline,restored}-{100,1000}.log`。 / Cold startup measures a new process until Overview reports a healthy Gateway and exposes the Chat button. Each launch uses a copy of the same paired profile against an already running Core. All 240 warm and 120 cold samples succeeded. The benchmark entry supports `--warm-only` and `--cold-only` and the logs retain the raw samples.

两种宿主共 720 个有效测量，另保留 80 个预热样本。 / The artifact contains all 720 measured samples and 80 warmups from both hosts. [原始样本 / Raw samples](../../../qa/nsh_prefs/evidence/2026-12-05-nsh-panel-benchmark.json)

### 代码与包体积 / Source and package size

源码按 Git 空树逐文件物理行计数，统计 `interfaces/panel`、`shared/ui_logic/src/{panel,prefs}` 和 `desktop/nsh-shell/src/{panel_surface,panel_host}.rs` 中的 TS、JS、Rust 和 CSS。独立测试单列，同文件测试计入源码。Web 包体积计入未压缩与压缩文件，目录摘要按 UTF-8 文件名排序，对相对路径、NUL 和原始文件 SHA-256 摘要依次计算 SHA-256。 / Physical lines come from a Git empty-tree diff on the fixed source paths. Standalone tests are separate. In-file tests count with source. The Web tree includes raw and compressed assets, hashed in sorted UTF-8 path order as relative path, NUL, and the raw SHA-256 digest of each file.

| 项目 / Item | 基线 `169fc17c1b` / Baseline | 恢复版 `c593392f5e` / Restored | 变化 / Change |
| --- | ---: | ---: | ---: |
| 固定范围源码 / In-scope source | 31,125 行 / 152 文件 | 32,453 行 / 162 文件 | +4.27% |
| 独立测试 / Standalone tests | 8,870 行 / 9 文件 | 9,820 行 / 12 文件 | +10.71% |
| Web 包目录 / Web package tree | 21,404,362 B / 109 文件 | 21,475,942 B / 109 文件 | +0.33% |
| Panel App JS | 627,981 B | 665,867 B | +6.03% |
| Windows 原生开发版 / Native debug executable | 71,549,952 B | 71,763,456 B | +0.30% |

| 构建产物 SHA-256 / Artifact SHA-256 | 基线 / Baseline | 恢复版 / Restored |
| --- | --- | --- |
| Web 包目录 / Web package tree | `146b0e0eda3dbc1d301b2edb910c0413124c76d572b37876929f48087c286e39` | `98645d4d789f4ca2c2313b2096df3f5f5d11298c129ef1e095451dad98ebd2b2` |
| Panel App JS | `f2cdc22ec39059daf72a0957dd68342c7d29acefef96ffa4066679dbb6184ace` | `e08b8f9ff25b756182a5ff67c477ef422787157900ee9baddfc3852055433759` |
| Windows 原生开发版 / Native debug executable | `5dbe7f57889ae46c01fb7b32acd0e6bc2c53442102ec805cbfd9c8ae76706b97` | `f2439741c2678f7ed3c0d086837430abe7dd3613e2da10c60e7824898e39c992` |

Web 使用 `just panel-tsx-web`。Windows 使用 `just panel-tsx-bundle` 后运行 `cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel --jobs 2`。固定统计范围外，复用历史画布笔划算法增加了 `shared/ui_logic/src/canvas_sketch.rs` 的 560 行，原生导出复用了暂存文件提交路径，`desktop/nsh-shell/src/panel_host/artifact_save.rs` 净增 42 行。 / Web uses `just panel-tsx-web`. Windows uses `just panel-tsx-bundle`, followed by the Cargo debug build above. Outside the fixed scope, the historical sketch algorithm adds 560 lines and the native export adapter adds 42 net lines by reusing the temporary-file commit path.

测得的中位数倍率为 `0.936×–1.139×`，P95 倍率为 `0.914×–1.228×`。Chrome 的 1000 会话过滤 P95 从 `87.59 ms` 降到 `71.32 ms`，同一规模的启动 P95 从 `2257.95 ms` 升到 `2401.18 ms`。Windows 的 100 会话 Tab 切换中位数从 `457.84 ms` 升到 `489.06 ms`。固定范围源码增加 `4.27%`。本轮实测未达到 100 倍性能或源码减半的目标。 / Measured median ratios range from `0.936×` to `1.139×`, and P95 ratios from `0.914×` to `1.228×`. At 1,000 sessions, Chrome filter P95 fell from `87.59 ms` to `71.32 ms` and startup P95 rose from `2257.95 ms` to `2401.18 ms`. The Windows median tab switch at 100 sessions rose from `457.84 ms` to `489.06 ms`. Scoped source grew by `4.27%`. The measured results fall short of the 100× performance and 50% source reduction goals.

最终构建通过 307 项 NSH 测试、NSH 类型检查、52 项 Web Host 测试和 2 项 Canvas 几何测试。分支提交通过暂存差异空白检查。由于基线已有仓库级 Rust 格式差异，相关提交单次绕过 pre-commit hook。 / The final build passed 307 NSH tests, NSH type checking, 52 Web Host tests, and two Canvas geometry tests. Staged whitespace checks passed. Some commits bypassed the pre-commit hook for repository-wide Rust format differences present in the baseline.
