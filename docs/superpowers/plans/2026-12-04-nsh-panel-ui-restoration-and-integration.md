# Aleph NSH Panel 实施计划 / Panel implementation plan

> 使用 Superpowers executing-plans 逐项实施并记录验收证据。 / Execute each item with Superpowers executing-plans and record verification evidence.

依据 / Basis: [已批准的工程规格 / Approved engineering spec](../specs/2026-12-04-nsh-panel-ui-restoration-and-integration-design.md)。实现位于 `fix/nsh-panel-visual-parity`。Core 负责状态、授权和 Capability。桌面 AppView 和 Web 共用 NSH TSX。 / Implement in `fix/nsh-panel-visual-parity`. Core owns state, admission and capabilities. Desktop AppView and Web share NSH TSX.

## A. 台账与基线 / Ledger and baseline

- [ ] 从旧 `app.rs`、生产书签回执和 Open Design 提取入口与行为，对照 `interfaces/panel/shell/Shell.tsx`、`sdk.ts`、`Settings.tsx` 及对应 Core handler。 / Compare legacy entries, production bookmark receipts and prototype behaviors with current Shell, SDK, Settings and Core handlers.
- [x] 用初始 worktree bundle 编译 `aleph-nsh-shell`，在隔离 Local IPC 上启动，保存常规入口的截图和 Accessibility 树。 / Build the initial native bundle and run over isolated Local IPC. Capture normal-entry screenshots and accessibility.

### 当前台账 / Current ledger

| 编号 / ID | 已定位的入口与接线 / Located entry and integration | 状态 / Status |
|---|---|---|
| UI-01–02 | macOS 常规启动进入 Chat，单侧栏，欢迎页和原有建议。1180×800 亮色截图检查了侧栏、聊天区和原生拖动条接缝。macOS 注入六个隔离的真实团队，验证成员头像、最后一条消息、点击进入群聊。测试验证预览只能补充已授权团队。 / Normal macOS launch opens Chat with one sidebar, the welcome view and the original starters. A 1180×800 light-mode capture verifies the native drag-strip seam. Six isolated teams verify member avatars, latest messages and entry into team chat. Tests check enrichment only of authorized teams. | 旧布局将侧栏开关置于 macOS 窗口按钮旁，当前位于 Chat 工具行。其他平台仍待实机验收。 / The legacy sidebar toggle sits beside the macOS window buttons. The current toggle sits in the Chat toolbar. Other desktop platforms await on-device verification. |
| UI-03–06 | macOS 文件与 SQLite 后端均走通子代理定位、长列表键盘选中、输入焦点、跨窗口重命名和删除、审批前后真实文件效果及断连提示。Web 验证历史、导出、附件、模型与上下文回读、终止与思考记录。 / Native file and SQLite stores passed subagent handoff, keyboard selection, composer focus, cross-window rename and deletion, permission-gated file effects and disconnect feedback. Web verified history, export, attachments, model and context readback, halt and settled thoughts. | 桌面回归验证草稿、命令作用域、会话选项和首轮参数。macOS 和 Web 读取同一会话并保持历史分页锚点，Gateway 重启后恢复会话。Web 合成 IME 验证组合期间按回车不发送。macOS 经系统选择器发送文本附件，打开预览并逐字节比对 Core 归档。中文和日文输入法真机组合、其余转录状态待验收。 / Desktop regression tests cover drafts, command scope, session options and first-turn parameters. macOS and Web reopen the same session, retain pagination anchors, and recover after Gateway restart. Synthetic Web IME composition holds Enter without sending. The macOS system picker sends a text attachment, opens its preview, and verifies exact Core archive bytes. Hardware Chinese and Japanese IME composition and remaining transcript states are open. |
| UI-07–08 | 1100 和 390 宽度经真实 Core 完成群聊成员提及、发送、隔离和刷新。项目绑定会话、看板、成员、工作区文件、频道及记忆通过管理场景。另验证项目创建、改名、归档和工作区绑定与解绑。 / At 1100 and 390, real Core verified mentions, team send, isolation and reload. Bound project chat, board, membership, workspace file preview, channels and memory passed management scenarios, including create, rename, archive, workspace bind and unbind. | 团队成员、任务活动和项目频道绑定读写通过，完整成员失权仍待验收。 / Team members and task activity, as well as channel binding writes and readback, passed. Full member revocation remains open. |
| UI-09 | macOS 由 Chat 打开原生 Browser，验证 Obscura、Chromium 降级、导航及返回。Web 通过 Canvas 并发修订恢复和会话附件读取与保存。 / Native macOS opened Browser from Chat, covering Obscura, Chromium fallback, navigation and return. Web passed Canvas revision recovery and conversation attachment access and saving. | 跨平台及多标签隔离仍待随候选复验。 / Remaining desktop platforms and per-tab isolation await candidate verification. |
| UI-10–12 | Core 实测代理、代理文件、供应商、嵌入、行为、执行、记忆和技能设置，以及 Memory Nebula 正常与停用态、Vault 和原始记忆、用量、任务、定时任务和日志。Agent Skills 仅在显式刷新后启动休眠能力。71 条旧书签在宽屏、手机、直连 TLS 和反向代理通过。 / Real Core covered agents and their files, provider, embedding, behavior, execution, memory and skill settings, normal and disabled Memory Nebula, the Vault, raw memory, usage, tasks, scheduling and logs. Agent Skills starts a dormant provider on explicit refresh. All 71 legacy bookmarks passed wide and phone runs over direct TLS and reverse proxy. | 核验了定时任务启用、排队执行、取消确认、删除和编辑回读。各子页完整身份矩阵仍待验收。 / Scheduled job enable, queue, cancel confirmation, deletion and edit readback passed. Remaining roles across management pages are open. |
| UI-13–14 | Terminal 生命周期通过。Chromium 真机浏览器用合成音频和隔离服务验证 Voice 录放、权限拒绝和未配置状态。插件和手机社区模块通过生命周期脚本。 / Terminal lifecycle passed. Installed Chrome with synthetic audio and isolated providers verified recording, playback, denied capture and missing configuration. Plugin and phone community lifecycle checks passed. | 原生设备切换、Hub 完整路径和各身份仍待验收。 / Native device switching, the full Hub flow and remaining identities are open. |
| UI-15 | 共享套件 236 个 Panel 和 50 个 Web Host 测试通过。macOS Shell 99 个测试通过，Windows GNU 交叉检查和 Linux 锁定依赖解析通过。macOS Local IPC 验证不可用、连接、重启后保留入口顺序与选择。第一份 arm64 预览带内置 Gateway、12 个 provider 和 AlephBridge，签名检验及启动通过。 / Shared suites passed 236 Panel and 50 Web Host tests. macOS passed 99 shell tests, Windows GNU cross-check passed, and Linux locked dependencies resolved. macOS Local IPC covered unavailable, connected and retained navigation after relaunch. The first arm64 preview bundled the Gateway, 12 providers and AlephBridge, and passed signature and launch checks. | 含发送键布局与 Agent Skills 的候选正在重打包。macOS LAN TLS 测试证书需要系统信任。Linux/Windows 真机和三端实际升级仍待验收。 / Repackaging includes the fixed Send layout and Agent Skills. The macOS LAN TLS fixture requires system certificate trust. Linux/Windows device runs and platform upgrades remain open. |

## B. 聊天与会话工作台 / Chat and session workbench

- [ ] `shell/Shell.tsx`、`shell/ChatSidebar.tsx`、`modules/Chat.tsx`。从普通启动确认默认 Chat、单侧栏和可回到所有已投影页。对照同尺寸、同主题的新旧截图。 / Prove default Chat, the single sidebar and reachability of projected modules on normal launch. Compare screenshots at matching size and theme.
- [ ] `modules/Chat.tsx`、`modules/Sessions.tsx`、`modules/Subagents.tsx`。验证普通选会话、搜索、定位/返回焦点、专注态、跨窗口重命名和删除。复用当前会话投影与 scope；针对断开的路径补回归。 / Verify selection, search, locate, focus on return, focus mode, and cross-window rename and delete through current scoped data. Add regression coverage for disconnected paths.
- [ ] `modules/Chat.tsx` 和 `modules/chat/`。沿真实 composer 执行建议填充、模型、发送、停止、历史回读、附件、审批、错误与恢复。运行 `just panel-tsx-test` 和原生 QA，核对 Web 同源构建。 / Drive suggestions, model, send, stop, readback, attachments, approvals and recovery from the real composer. Run shared, native and Web checks.

## C. 团队、项目与内容 / Teams, projects and content

- [ ] 从聊天侧栏和管理入口分别打开真实团队与项目。核实 `Teams.tsx`、`Projects.tsx`、`ProjectWorkspace.tsx` 以及用户可见会话、权限和来源。 / Open real teams and projects from Chat and management. Verify sessions, privileges and provenance through the linked modules.
- [ ] 用 `BrowserWorkspace.tsx`、`CanvasEditor.tsx`、`ConversationFiles.tsx` 与已有宿主接缝检查浏览、恢复、编辑、保存，切换目标时回收资源。 / Exercise browsing, recovery, editing, save and teardown through existing host integrations.

## D. 管理与工具 / Administration and tools

- [ ] 沿台账逐一复验 `Settings.tsx`、内置模块的可达性、权限、执行和回读。对接线缺口复用现有 SDK 和 domain handler。 / Verify settings and built-in modules from entry through permission, action and readback. Repair wiring using existing SDK and domain handlers.
- [ ] 用启用、停用、未配置和权限不足的能力状态复验 Memory、Terminal、Voice、Hub 及第三方贡献，检查旧书签和撤销。 / Verify Memory, Terminal, Voice, Hub and published modules across availability and permission states. Check supported legacy links and revocation.

## E. 候选验收 / Candidate acceptance

- [ ] 运行 `just panel-tsx-test`、`just panel-tsx-bundle`、`just panel-tsx-web` 和原生 Shell tests。用同版本产品收集 macOS、Linux、Windows Local/Remote 与 Web 宽屏/手机证据。 / Run shared, bundle, Web and shell checks. Capture Local and Remote on the three desktop platforms and wide and phone Web evidence from the same version.
- [ ] 核对安装升级、已配对主体、原生窗口、深链、回归以及设计台账。记录各证据的产物、平台、入口和结果。 / Verify install, upgrade, paired identities, native chrome, deep links and the design ledger. Record artifact, platform, entry and outcome.
