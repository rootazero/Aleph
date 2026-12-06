# NSH Panel 第二轮复核 / Second-round NSH Panel review

历史工作流参考 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的 `interfaces/webchat/src/app.rs`、`interfaces/webchat/src/platform/wide/views/` 和 `interfaces/webchat/src/appearance.rs`。运行、打包及性能基线为 `673504549d`。桌面 NSH 和 Gateway Web 运行同一套 Panel TSX。Capability 决定模块是否挂载，Core 决定数据可见性和写入结果。[设计 / Design](../superpowers/specs/2026-12-06-nsh-panel-round-two-design.md)

Historical workflows are traced to `4cc118298a232ae0f442c85806f3aec70f9b0106`. The execution, packaging, and performance baseline is `673504549d`. Native NSH and Gateway Web run the same Panel TSX. Capabilities determine which modules mount, and Core governs data visibility and writes.

## 参考项目对照 / Reference comparison

| 参考 / Reference | 现行映射 / Mapping in Aleph |
| --- | --- |
| NSH Gallery `look/surface.tsx` 的表面层次及 `look/tabs.tsx` 的原生指示器 / Gallery surface hierarchy and native tab indicator | 用 `PanelHeader`、`PanelOverlaySurface`、`PanelTabs` 表达内容标题、浮层和子页。共享 `NavigationRow` 对齐项目目录及工作区文件列表。 / Shared headers, overlays, and tabs express pane roles. Shared navigation rows align project and workspace file lists. |
| NSH Tasks 的列表到详情导航，Deskfolk 的任务分栏 / Tasks list-to-detail navigation and Deskfolk's split layout | 使用稳定桌面导航窗格，紧凑屏幕使用 NSH 模块独立详情。Teams 通过 Core 观察同作用域的任务和状态。 / A stable desktop rail and separate module details on compact screens. Teams observes tasks and state in the active Core scope. [NSH App Stories](https://nsh.dev/apps/) |
| Cloud Line、Sunrise 的浅色参考与 Andromeda、Edge of Light 的深色参考 / Light references from Cloud Line and Sunrise, dark references from Andromeda and Edge of Light | 暖白、墨蓝和克制的边线沿用现有投影。强调色从同一套令牌进入焦点、选中和聊天水瓶。 / The existing projection supplies warm whites, ink blues, and subtle dividers. The same accent tokens style focus, selection, and the chat vial. [Rust appearance](../../shared/ui_logic/src/prefs/appearance.rs) |

## 工作流对照 / Workflow comparison

| 区域 / Area | 历史行为 / Historical behavior | 当前入口与复核范围 / Current entry and review scope |
| --- | --- | --- |
| 外观、导航和设置 / Appearance, navigation and Settings | 主题、字体、强调色、语言及布局偏好。桌面左侧导航，窄窗独立详情。 / Theme, font, accent, language, and layout preferences, with a desktop rail and separate detail on compact screens. | 复用 Rust 外观令牌、NSH 标题、导航行、子页签及浮层。桌面左栏常驻通知。Web 同一 Gateway 离线后仍可进入个人外观与快捷键。大字号、玻璃模式、重绑定和持久化有双宿主回执。历史 Settings 别名、活动会话与归档的独立入口、安全字段的逐项呈现仍有差异。 / Shared Rust tokens and NSH headers, navigation rows, tabs, and overlays. The desktop rail exposes Alerts. Local Appearance and Shortcuts remain accessible on Web during a disconnect from the same Gateway. Both hosts have receipts for large type, Glass, rebinding, and persistence. Some historical Settings aliases, the separate active-session and archive entries, and individual Security field labels still differ. [Settings](../../interfaces/panel/shell/Settings.tsx) · [Panel look](../../interfaces/panel/shell/panelLook.tsx) |
| 聊天、思考和用量 / Chat, thought and usage | 会话、分栏、输入、用量和已完成思考可查。 / Conversations, panes, composition, usage, and completed thoughts. | Chat 复用共享输入样式，Context 明细使用阻尼弹簧。水瓶颜色跟随主题，读取 Core 实测分项和模型窗口。未知窗口、零占用和超额占用由 NSH 测试覆盖。ThoughtReader 保留原文、翻译、双语及取消请求。 / Chat uses shared field styling and a damped spring for context details. The vial follows the theme and reads measured usage and model capacity from Core. NSH tests cover unknown, zero, and over-capacity inputs. ThoughtReader supports original text, translation, bilingual display, and cancellation. [Chat](../../interfaces/panel/modules/Chat.tsx) · [Vial](../../interfaces/panel/modules/chat/ContextVial.tsx) |
| Overview 与 Jobs | 健康、统计、定时任务及最近运行。 / Health, statistics, schedules, and recent runs. | Overview 从与 Jobs 相同的 Core 方法读取，最多八项任务，各取最近 20 次，按从旧到新显示。历史全局活动计数没有等价的作用域契约，旧 Restart 实际使用 shutdown。 / Overview uses the same Core methods as Jobs for up to eight jobs, with up to 20 runs per job in chronological order. The historical activity counter has no equivalent scoped contract, and the old Restart action called shutdown. [Overview](../../interfaces/panel/modules/Overview.tsx) · [Scheduled Jobs](../../interfaces/panel/modules/ScheduledJobs.tsx) |
| Agent | 目录和 `/agents/{id}/{tab}` 详情。 / Directory and detail links. | Web 支持直达、刷新、前进、后退。在可见名单中找不到的 Agent 返回目录。文件浏览和编辑沿用 Agents 工作区。 / Web supports direct links, reload, and browser history. An agent outside the visible roster falls back to the directory. File browsing and editing use the existing workspace. [Agents](../../interfaces/panel/modules/Agents.tsx) · [Web host](../../interfaces/panel/web/host.js) |
| Teams | 看板筛选、任务状态操作、确认和解散。 / Board filters, task transitions, confirmation, and disbanding. | 宽屏按状态分列，窄屏保留列表。两者按标题、负责人和状态过滤。详情按钮调用现有 Core 操作并等待作用域回读，解散有确认。当前 Core 禁止运行中直接暂停。详情支持键盘迁移，跨列拖放仍有差异。 / Wide screens group tasks into status columns and compact screens retain the list. Both filter by title, owner, and status. Detail actions invoke existing Core operations and wait for scoped readback. Disbanding requires confirmation. Core forbids direct pause from an in-progress task. Keyboard actions support transitions from task details. The cross-column drag gesture remains open. [Teams](../../interfaces/panel/modules/Teams.tsx) · [Team details](../../interfaces/panel/modules/TeamDetails.tsx) |
| Memory 与 Vault | 星图、纠正记录、作用域选择、选取、导出和删除。 / Graph, corrections, scope selection, export, and deletion. | 原始记录和笔记使用独立选集，均可在同一 Agent 范围内跨页选择。Markdown 最多 50 条完整记录。删除按已挂载的权限和返回的记录地址逐条回读，保留失败项。事实继续使用现有 JSON 导出。 / Raw records and notes have separate selections that persist across pages within the agent scope. A Markdown export includes up to 50 complete records. Deletion uses the mounted permissions and each returned record address. Failed items remain selected. Facts retain the existing JSON export. [Memory Nebula](../../interfaces/panel/modules/MemoryNebula.tsx) · [Vault](../../interfaces/panel/modules/MemoryVault.tsx) |
| Projects 与工作区 / Projects and workspaces | 目录、文件、详情、成员及内嵌项目对话。 / Directory, files, detail, members, and inline project chat. | 共用标题、列表行和控件。项目变更通过授权事件触发回读，保留打开的页和草稿。项目房间由 Core 分配，在 Chat 打开并提供返回同一项目的操作。原内嵌布局仍有差异。 / Shared headers, rows, and controls. Authorized project events trigger readback while retaining the open section and draft. A Core-assigned project room opens in Chat and offers a return to the same project. The former embedded layout still differs. [Projects](../../interfaces/panel/modules/Projects.tsx) · [Project workspace](../../interfaces/panel/modules/ProjectWorkspace.tsx) |
| 其余模块与独立宿主 / Other modules and standalone hosts | 浏览器 Viewer、终端、扩展、画布、执行和审批。 / Browser Viewer, terminal, extensions, canvas, execution, and approvals. | 现役 NSH 入口及权限由各自模块和路由维护。Panel 回归套件覆盖其通用入口，本轮没有逐项重放所有历史操作，也没有覆盖 Linux 或 Windows 原生 UI。 / Existing NSH entries and permissions are managed by their modules and routes. The Panel regression suite exercises shared entries. This round did not replay every historical action or exercise the native UI on Linux or Windows. [桌面宿主 / Desktop shell](DESKTOP_SHELL.md) · [功能定位 / Feature locator](FEATURE_LOCATOR.md) |

## 实机验收 / Live verification

- `just panel-tsx-test` 通过 376 项 NSH 测试、52 项 Web 宿主测试及 `nsh check`。原生包和 Gateway Web 包均打包成功。 / `just panel-tsx-test` passed 376 NSH tests, 52 Web host tests, and `nsh check`. Both packages built successfully.
- macOS NSH Shell 和配对 Chrome 使用隔离 Gateway，验证外观、玻璃模式、字号、恢复和快捷键。还验证从桌面 Settings 打开 Alerts、离线 Chrome 外观和实际输入。 / Native macOS and paired Chrome with an isolated Gateway verified appearance, Glass mode, font scale, restore, and shortcuts. The replay also opened Alerts from desktop Settings, exercised offline Appearance in Chrome, and typed in the native composer. [Preferences QA](../../qa/nsh_prefs/README.md)
- Chromium 在 1,100 px 验证看板状态列，在 390 px 验证紧凑列表，两种布局使用同一作用域。macOS 原生看板从侧栏打开 Teams，验证其他团队的任务不可见、开始任务后移入进行中列，且 Core 数据库记录为 `in_progress`。 / Chromium verified wide columns at 1,100 px and a compact list at 390 px with the same scope. The native macOS replay opened Teams from the sidebar, checked that the foreign team task was hidden, and verified that Start moved the task into the in-progress column and persisted `in_progress` in Core. [Task observation QA](../../qa/nsh_s2_shell/README.md)
- Chrome 390 px 验证 Agent 书签、团队任务可见性、搜索及状态迁移、解散回读、Vault Markdown 下载和删除回读、项目名称事件回读、Overview Cron 趋势，以及聊天历史恢复后显示 `112 / 512,000`。 / Chrome at 390 px covered agent bookmarks, task visibility, search and transitions, disband readback, Vault Markdown download and deletion readback, project rename event readback, Overview Cron history, and `112 / 512,000` usage after restoring chat history. [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- Settings 全页导航在原生 macOS 和 Chrome 两种视口（1,100 px 与 390 px）各验证 25 页。原生使用侧栏操作，Chrome 使用书签路由。 / The Settings inventory reached all 25 pages on native macOS and in both Chrome viewports (1,100 px and 390 px). The native run used the sidebar. Chrome used bookmark routes. [Settings route replay](../../qa/nsh_prefs/settings_routes.py)
- Chrome 流式聊天回放观察到 188 个中间滚动位置。用户向上停留时，同一条消息在追加内容前后的纵坐标均为 37.75 px，点击返回最新消息也通过。 / The Chrome streaming replay observed 188 intermediate scroll offsets. While scrolled back, the same message stayed at 37.75 px before and after new content arrived. Jumping to the latest message also passed. [Streaming replay](../../qa/nsh_s3_chat/README.md)
- Core 定向测试通过，覆盖 Web v1 对团队状态写入的参数约束，以及外部 Agent 分区的原始记忆拒绝删除。 / Focused Core tests verified the Web v1 parameter constraints for team transitions and denial of raw memory deletion across agent partitions.

## 体积和源码 / Package and source size

源码按版本控制中的 Panel TS、TSX、JS、MJS 和 Rust 文件以及共享 Rust 外观投影统计物理行数，排除 `.test.`、`.d.ts` 和 `/tests/`，Rust 源文件中的内联测试计入。打包体积为目录内文件字节之和。 / Source counts cover tracked Panel TS, TSX, JS, MJS, and Rust plus the shared Rust appearance projection. The count excludes `.test.`, `.d.ts`, and `/tests/`, and includes inline Rust tests. Package sizes sum the lengths of files in each output directory.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| NSH 测试通过 / NSH tests passed | 369 | 376 |
| Web 宿主测试通过 / Web host tests passed | 52 | 52 |
| Panel 源码物理行数 / Panel source lines | 33,335 | 33,891 |
| 桌面 Bundle 字节 / Native bundle bytes | 13,592,961 | 13,851,006 |
| Gateway Web 包字节 / Web package bytes | 22,249,665 | 22,247,446 |

## 性能对照 / Performance comparison

对照使用同一 Chrome `158.0.8127.108`、Gateway 二进制和夹具。表中采用首轮完整基线与提交 `b38e78f066` 的 Web 包，单位为毫秒，依次为 p50 / p95。每组计划 30 个样本。两者在 1,000 条会话的新浏览器上下文启动时各有一次等待 `Gateway: healthy` 超时，该行各统计 29 个成功样本。 [Chrome 基准 / Chrome benchmark](../../qa/nsh_prefs/README.md)

The comparison uses the same Chrome `158.0.8127.108`, Gateway binary, and fixtures. The table uses the first complete baseline and the Web package from `b38e78f066`. Times are p50 / p95 in milliseconds, with 30 planned samples per group. At 1,000 sessions, fresh browser context startup timed out once per package while waiting for `Gateway: healthy`, leaving 29 successful samples on each side.

| 会话 / Sessions | 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| ---: | --- | ---: | ---: |
| 100 | 页签切到 Chat / Switch tab to Chat | 309.14 / 817.60 | 310.54 / 330.92 |
| 100 | 筛选输入到结果 / Filter input to results | 6.27 / 10.01 | 7.33 / 13.13 |
| 100 | 新浏览器上下文到 Overview / Fresh browser context to Overview | 412.43 / 446.19 | 441.67 / 486.63 |
| 1,000 | 页签切到 Chat / Switch tab to Chat | 319.73 / 840.21 | 326.95 / 844.78 |
| 1,000 | 筛选输入到结果 / Filter input to results | 6.41 / 18.76 | 7.51 / 15.82 |
| 1,000 | 新浏览器上下文到 Overview / Fresh browser context to Overview | 408.96 / 424.93 | 459.89 / 528.52 |

重复基线的波动见下表。100 条会话的新上下文启动有一次超时。1,000 条会话首次复跑在配对阶段超时，第二次复跑每项完成 30 个样本。两种负载的候选启动延迟均高于首轮基线，低于复跑基线。macOS 同负载延迟和跨平台帧率仍未测量。

The table shows the variation between baseline runs. The repeated 100-session baseline had one fresh-context startup timeout. The first 1,000-session repeat timed out during pairing. The second produced 30 samples per operation. At both session counts, candidate startup latency fell between the first and repeated baseline measurements. Comparable macOS latency and cross-platform frame rates remain unmeasured.

| 重复基线会话数 / Repeat baseline sessions | 切到 Chat / Switch to Chat | 筛选 / Filter | 新上下文到 Overview / Fresh context to Overview |
| ---: | ---: | ---: | ---: |
| 100 | 331.21 / 7,832.03 | 7.67 / 14.34 | 455.52 / 534.41 |
| 1,000 | 854.99 / 2,896.72 | 19.88 / 35.34 | 727.88 / 937.88 |

宽屏看板加入后，最终 Web 包沿用同一 Chrome、固定 Gateway 和夹具，每项均取得 30 个成功样本。两种负载的新上下文启动中位数均高于前两组基线。切到 Chat 的尾部延迟介于两组基线之间。 / The final Web package with the wide board used the same Chrome, fixed Gateway, and fixtures and returned 30 successful samples per operation. Fresh-context startup median was higher than both baseline runs at each session count. The p95 for switching to Chat fell between the two baseline runs.

| 最终包会话数 / Final package sessions | 切到 Chat / Switch to Chat | 筛选 / Filter | 新上下文到 Overview / Fresh context to Overview |
| ---: | ---: | ---: | ---: |
| 100 | 345.45 / 5,383.56 | 15.03 / 31.22 | 559.65 / 735.76 |
| 1,000 | 857.82 / 1,862.78 | 16.61 / 35.62 | 747.02 / 871.50 |

全量测试结束后，按基线 100、候选 100、基线 1,000、候选 1,000 的顺序串行复跑，继续复用相同 Chrome、Gateway 和各负载的夹具。两种负载的候选启动中位数均低于这次基线，100 条会话的三项 p95 均高于同轮基线。1,000 条会话的新上下文启动等待 `Gateway: healthy` 时，基线一次超时、候选两次超时，该行分别统计 29 和 28 个成功样本，其余每组 30 个。两轮最终包测量的启动中位数变化方向不同。 / After the full test suite finished, the same Chrome, Gateway, and fixtures ran serially in this order: baseline 100, candidate 100, baseline 1,000, candidate 1,000. Both candidate startup medians fell below this baseline. At 100 sessions, all three candidate p95 values exceeded their paired baseline. Waiting for `Gateway: healthy` during fresh-context startup at 1,000 sessions timed out once in baseline and twice in the candidate, leaving 29 and 28 successful samples respectively. All other groups had 30. The startup median moved in opposite directions across the final package comparisons.

| 会话 / Sessions | 指标 / Metric | 串行基线 / Serial baseline | 串行候选 / Serial candidate |
| ---: | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 351.98 / 1,890.36 | 342.84 / 3,968.35 |
| 100 | 筛选 / Filter | 18.30 / 54.62 | 16.36 / 92.88 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 805.97 / 1,051.20 | 759.95 / 1,316.18 |
| 1,000 | 切到 Chat / Switch to Chat | 835.83 / 6,873.49 | 831.61 / 1,315.09 |
| 1,000 | 筛选 / Filter | 11.99 / 26.53 | 8.92 / 20.46 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 517.41 / 795.18 | 487.81 / 683.86 |
