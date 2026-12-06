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
| 外观、导航和设置 / Appearance, navigation and Settings | 主题、字体、强调色、语言及布局偏好。桌面左侧导航，窄窗独立详情。 / Theme, font, accent, language, and layout preferences, with a desktop rail and separate detail on compact screens. | 复用 Rust 外观令牌、NSH 标题、导航行、子页签及浮层。桌面左栏常驻通知。Web 同一 Gateway 离线后仍可进入个人外观与快捷键。大字号、玻璃模式、重绑定和持久化有双宿主回执。活动会话和归档分布在 Sessions 与 Settings。Security 使用结构化的 Shell、PII、Secrets 和 Sandbox 限额控件。 / Shared Rust tokens and NSH headers, navigation rows, tabs, and overlays. The desktop rail exposes Alerts. Local Appearance and Shortcuts remain accessible on Web during a disconnect from the same Gateway. Both hosts have receipts for large type, Glass, rebinding, and persistence. Live conversations appear in Sessions and archives in Settings. Security uses structured controls for Shell, PII, Secrets, and Sandbox rate limits. [Settings](../../interfaces/panel/shell/Settings.tsx) · [Panel look](../../interfaces/panel/shell/panelLook.tsx) |
| 聊天、思考和用量 / Chat, thought and usage | 会话、分栏、输入、用量和已完成思考可查。 / Conversations, panes, composition, usage, and completed thoughts. | Chat 复用共享输入样式，Context 明细使用阻尼弹簧。水瓶颜色跟随主题，读取 Core 实测分项和模型窗口。未知窗口、零占用和超额占用由 NSH 测试覆盖。ThoughtReader 保留原文、翻译、双语及取消请求。 / Chat uses shared field styling and a damped spring for context details. The vial follows the theme and reads measured usage and model capacity from Core. NSH tests cover unknown, zero, and over-capacity inputs. ThoughtReader supports original text, translation, bilingual display, and cancellation. [Chat](../../interfaces/panel/modules/Chat.tsx) · [Vial](../../interfaces/panel/modules/chat/ContextVial.tsx) |
| Overview 与 Jobs | 健康、统计、定时任务及最近运行。 / Health, statistics, schedules, and recent runs. | Overview 从与 Jobs 相同的 Core 方法读取，最多八项任务，各取最近 20 次，按从旧到新显示。最近活动显示已交付的项目、Cron 和会话唤醒事件。历史全局活动计数没有等价的作用域契约，旧 Restart 实际使用 shutdown。旧 Overview 清空按钮调用 `chat.clear`，当前 Core 要求具体可见会话并会清理事件历史，暂未接入该按钮。 / Overview uses the same Core methods as Jobs for up to eight jobs, with up to 20 runs per job in chronological order. Recent activity shows project, Cron, and session-wakeup events already delivered by Core. The historical activity counter has no equivalent scoped contract, and the old Restart action called shutdown. The former Overview clear action used `chat.clear`. Core now requires a specific visible session and clears its event history. The Overview button remains absent. [Overview](../../interfaces/panel/modules/Overview.tsx) · [Scheduled Jobs](../../interfaces/panel/modules/ScheduledJobs.tsx) |
| Agent | 目录和 `/agents/{id}/{tab}` 详情。 / Directory and detail links. | Web 支持预览书签入口、直达、刷新、前进、后退。在可见名单中找不到的 Agent 返回目录。文件浏览和编辑沿用 Agents 工作区。 / Web supports preview bookmark entry, direct links, reload, and browser history. An agent outside the visible roster falls back to the directory. File browsing and editing use the existing workspace. [Agents](../../interfaces/panel/modules/Agents.tsx) · [Web host](../../interfaces/panel/web/host.js) |
| Teams | 看板筛选、任务状态操作、确认和解散。 / Board filters, task transitions, confirmation, and disbanding. | 宽屏按状态分列，可拖动任务到 Core 允许的状态列。完成、失败、取消、跳过和驳回需要确认。宽屏详情和窄屏列表可用键盘操作。标题、负责人及状态筛选沿用同一作用域。任务操作和解散都经 Core 回读，运行中的任务遵循当前 Core 的暂停规则。 / Wide screens group tasks into status columns and support dragging to a column that Core permits. Completing, failing, cancelling, skipping, and rejecting a task require drop confirmation. Task details and the compact list support keyboard operation. Title, owner, and status filters use the same scope. Core confirms task changes and disbanding and enforces the rules for pausing work in progress. [Teams](../../interfaces/panel/modules/Teams.tsx) · [Team details](../../interfaces/panel/modules/TeamDetails.tsx) |
| Memory 与 Vault | 星图、纠正记录、作用域选择、选取、导出和删除。 / Graph, corrections, scope selection, export, and deletion. | 原始记录和笔记使用独立选集，均可在同一 Agent 范围内跨页选择。Markdown 最多 50 条完整记录。删除按已挂载的权限和返回的记录地址逐条回读，保留失败项。事实继续使用现有 JSON 导出。 / Raw records and notes have separate selections that persist across pages within the agent scope. A Markdown export includes up to 50 complete records. Deletion uses the mounted permissions and each returned record address. Failed items remain selected. Facts retain the existing JSON export. [Memory Nebula](../../interfaces/panel/modules/MemoryNebula.tsx) · [Vault](../../interfaces/panel/modules/MemoryVault.tsx) |
| Projects 与工作区 / Projects and workspaces | 目录、文件、详情、成员及内嵌项目对话。 / Directory, files, detail, members, and inline project chat. | 共用标题、列表行和控件。项目变更通过授权事件触发回读，保留打开的页和草稿。项目房间由 Core 分配，在 Chat 打开并提供返回同一项目的操作。原内嵌布局仍有差异。 / Shared headers, rows, and controls. Authorized project events trigger readback while retaining the open section and draft. A Core-assigned project room opens in Chat and offers a return to the same project. The former embedded layout still differs. [Projects](../../interfaces/panel/modules/Projects.tsx) · [Project workspace](../../interfaces/panel/modules/ProjectWorkspace.tsx) |
| 其余模块与独立宿主 / Other modules and standalone hosts | 浏览器 Viewer、终端、扩展、画布、执行和审批。 / Browser Viewer, terminal, extensions, canvas, execution, and approvals. | 现役 NSH 入口及权限由各自模块和路由维护。Panel 回归套件覆盖其通用入口，本轮没有逐项重放所有历史操作，也没有覆盖 Linux 或 Windows 原生 UI。 / Existing NSH entries and permissions are managed by their modules and routes. The Panel regression suite exercises shared entries. This round did not replay every historical action or exercise the native UI on Linux or Windows. [桌面宿主 / Desktop shell](DESKTOP_SHELL.md) · [功能定位 / Feature locator](FEATURE_LOCATOR.md) |

## 实机验收 / Live verification

- 隔离 macOS NSH 与 Chrome 均验证中文总览、项目导航、文件夹和预览，返回后保留目录。Chrome 390 px 另外验证了成员、频道、项目记忆、看板及继续使用同一个 Core 房间。 / An isolated macOS NSH shell and Chrome verified the Chinese Overview and project navigation, folder browsing, file previews, and return to the same folder. Chrome at 390 px also covered members, channels, project memory, the board, and reopening the same Core room.
- 在配对 Chrome 的项目页改名，另一个已配对的 Overview 页面显示「项目已更新」摘要，项目页通过 Core 事件回读新名称。最近活动只显示当前 Overview 打开期间收到的项目、Cron 和会话唤醒事件，最多八条。 / Renaming a project in paired Chrome updated the project through Core readback and showed a Project updated entry on a second paired Overview page. Recent activity displays up to eight project, Cron, and session-wakeup events received while Overview is open. [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- macOS 原生 Terminal 在中文界面启动真实 PTY，执行命令得到输出，并打开历史。Chrome 在 390 px 验证输出、备用屏幕、输入法组合文本、重连后恢复，以及成员隔离和设备撤销。 / The Chinese macOS Terminal opened a real PTY, ran a command, displayed its output, and opened history. Chrome at 390 px verified output, the alternate screen, IME composition, reattachment, member isolation, and device revocation. [Terminal](../../interfaces/panel/modules/Terminal.tsx) · [Chrome replay](../../qa/terminal/nsh_terminal.py)
- `just panel-tsx-test` 通过 381 项 NSH 测试、52 项 Web 宿主测试及 `nsh check`。原生包和 Gateway Web 包均打包成功。 / `just panel-tsx-test` passed 381 NSH tests, 52 Web host tests, and `nsh check`. Both packages built successfully.
- macOS NSH Shell 和配对 Chrome 使用隔离 Gateway，验证外观、玻璃模式、字号、恢复和快捷键。还验证从桌面 Settings 打开 Alerts、离线 Chrome 外观和实际输入。 / Native macOS and paired Chrome with an isolated Gateway verified appearance, Glass mode, font scale, restore, and shortcuts. The replay also opened Alerts from desktop Settings, exercised offline Appearance in Chrome, and typed in the native composer. [Preferences QA](../../qa/nsh_prefs/README.md)
- Chromium 在 1,100 px 验证状态列，在 390 px 验证同作用域的列表，在 1,600 px 验证跨列拖动。macOS 原生也验证了同一手势，其他团队的任务保持不可见。两个宿主都验证了取消完成时无写入、确认后 Core 的状态为 `completed`。 / Chromium verified status columns at 1,100 px, a compact list at 390 px with the same scope, and cross-column dragging at 1,600 px. The native macOS replay exercised the same gesture and kept the foreign task hidden. Both hosts verified that cancelling completion produced no mutation and that Core recorded `completed` after confirmation. [Task observation in Chrome](../../qa/nsh_s2_shell/README.md) · [Native board replay](../../qa/nsh_prefs/README.md#native-teams-board-replay--teams-看板原生回放)
- Chrome 390 px 验证 Agent 书签、团队任务可见性、搜索及状态迁移、解散回读、Vault Markdown 下载和删除回读、项目名称事件回读、Overview Cron 趋势，以及聊天历史恢复后显示 `112 / 512,000`。 / Chrome at 390 px covered agent bookmarks, task visibility, search and transitions, disband readback, Vault Markdown download and deletion readback, project rename event readback, Overview Cron history, and `112 / 512,000` usage after restoring chat history. [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- Chrome 在 390 px 用真实 Core 保存并回读 Security 中的 Shell 规则与 Sandbox Read 限额，并验证隔离 Gateway 的 TOML。另一次回放确认旧 `/agents/main/files` 入口可打开文件，也覆盖编码后的 ID、未知页签和无效 ID。Overview 和归档会话可查看 Trace、用量、日期过滤及分页。 / At 390 px, Chrome saved and read back a Shell rule and the Sandbox Read limit through Core and verified the isolated Gateway TOML. Separate replays opened a file via the legacy `/agents/main/files` bookmark, checked encoded IDs, unknown tabs, and malformed IDs, and checked Trace, usage, date filters, and archive pagination. [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- 原生 macOS 通过侧栏遍历 25 个 Settings 页面。Chrome 通过书签路由在 1,440、1,100、1,024、768 和 390 px 各遍历同一清单。 / The native macOS replay reached all 25 Settings pages through the sidebar. Chrome reached the same pages through bookmarks at 1,440, 1,100, 1,024, 768, and 390 px. [Settings route replay](../../qa/nsh_prefs/settings_routes.py)
- Chrome 流式聊天回放观察到 188 个中间滚动位置。用户向上停留时，同一条消息在追加内容前后的纵坐标均为 37.75 px，点击返回最新消息也通过。 / The Chrome streaming replay observed 188 intermediate scroll offsets. While scrolled back, the same message stayed at 37.75 px before and after new content arrived. Jumping to the latest message also passed. [Streaming replay](../../qa/nsh_s3_chat/README.md)
- Chrome 在 1,100 px 使用真实 Core 创建画布，验证撤销、重做、实时同步与重载后保留五个图形。390 px 的 Alerts 回放通过键盘批准执行，待办徽标从 1 降为 0。 / At 1,100 px, Chrome used a real Core to create a canvas and verified undo, redo, live synchronization, and five shapes after reload. At 390 px, the Alerts replay approved an execution by keyboard and the pending badge changed from 1 to 0. [Canvas replay](../../qa/nsh_s2_shell/canvas_loopback.py) · [Gateway Web QA](../../qa/nsh_s2_shell/README.md)
- Core 定向测试通过，覆盖 Web v1 对团队状态写入的参数约束，以及外部 Agent 分区的原始记忆拒绝删除。 / Focused Core tests verified the Web v1 parameter constraints for team transitions and denial of raw memory deletion across agent partitions.

## 体积和源码 / Package and source size

源码按版本控制中的 Panel TS、TSX、JS、MJS 和 Rust 文件以及共享 Rust 外观投影统计物理行数，排除 `.test.`、`.d.ts` 和 `/tests/`，Rust 源文件中的内联测试计入。打包体积为目录内文件字节之和。 / Source counts cover tracked Panel TS, TSX, JS, MJS, and Rust plus the shared Rust appearance projection. The count excludes `.test.`, `.d.ts`, and `/tests/`, and includes inline Rust tests. Package sizes sum the lengths of files in each output directory.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| NSH 测试通过 / NSH tests passed | 369 | 381 |
| Web 宿主测试通过 / Web host tests passed | 52 | 52 |
| Panel 源码物理行数 / Panel source lines | 33,335 | 34,180 |
| 桌面 Bundle 字节 / Native bundle bytes | 13,592,961 | 14,125,731 |
| Gateway Web 包字节 / Web package bytes | 22,249,665 | 22,306,002 |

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

宽屏看板加入后，`63118ece4e` 的 Web 包沿用同一 Chrome、固定 Gateway 和夹具，每项均取得 30 个成功样本。两种负载的新上下文启动中位数均高于前两组基线。切到 Chat 的尾部延迟介于两组基线之间。 / The Web package at `63118ece4e` with the wide board used the same Chrome, fixed Gateway, and fixtures and returned 30 successful samples per operation. Fresh-context startup median was higher than both baseline runs at each session count. The p95 for switching to Chat fell between the two baseline runs.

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

提交 `2e465134d` 的包用相同 Core、Chrome 和夹具串行比较。每组每项 30 个成功样本，无超时。 / The package at `2e465134d` was compared serially with the same Core, Chrome, and fixtures. Every operation in each group completed 30 measured samples with no timeouts.

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| ---: | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 326.62 / 3,851.90 | 330.81 / 1,824.26 |
| 100 | 输入到过滤结果 / Input to results | 10.22 / 24.54 | 9.46 / 17.27 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 504.08 / 638.57 | 474.34 / 666.67 |
| 1,000 | 切到 Chat / Switch to Chat | 330.90 / 846.91 | 827.98 / 2,338.29 |
| 1,000 | 输入到过滤结果 / Input to results | 8.19 / 15.57 | 11.79 / 36.32 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 477.42 / 611.93 | 540.56 / 665.56 |

1,000 条会话交换执行顺序后，候选切到 Chat 的中位数仍高于基线，尾部延迟方向反转。过滤输入的中位数与 p95 均高于基线。新上下文启动等待 `Gateway: healthy` 时，基线超时 1 次、候选超时 2 次，该行分别统计 29 和 28 个成功样本，其余每组 30 个。 / Reversing the order for 1,000 conversations reproduced the higher median time to switch to Chat, with the opposite result at p95. The filtering median and p95 were both higher. While waiting for `Gateway: healthy` on startup, baseline had one timeout and candidate had two. That row uses 29 and 28 successful samples respectively. Each other group has 30.

| 1,000 条会话 / 1,000 conversations | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| --- | ---: | ---: |
| 切到 Chat / Switch to Chat | 331.93 / 3,339.09 | 831.87 / 2,342.34 |
| 输入到过滤结果 / Input to results | 6.83 / 15.11 | 11.79 / 28.12 |
| 新上下文到 Overview / Fresh context to Overview | 459.02 / 737.91 | 515.60 / 633.49 |

诊断回放在点击事件和会话搜索及三条会话行出现在 DOM 之间加浏览器计时。此轮基线和候选中位数分别为 274.20 ms 和 272.15 ms，取得 29 和 30 个浏览器内样本。同轮驱动端中位数为 331.04 ms 和 333.32 ms（仅统计两种计时均存在的样本）。带诊断的回放未重现 500 ms 的差距，无法据这几组样本确定原因。 / A diagnostic replay timed the interval from the click event to the presence of the conversation search field and three rows in the DOM. Browser medians were 274.20 ms at baseline and 272.15 ms on the candidate, from 29 and 30 samples. Driver medians in the same replay were 331.04 ms and 333.32 ms for samples with both timings. The instrumented replay did not reproduce the 500 ms gap, and these runs did not establish its cause.

提交 `4123e79bae` 的包完成同条件串行回放。1,000 条会话的切换中位数接近基线，候选 p95 更高。切到 Chat 和启动超时从各组成功样本中排除，样本数见表。 / The package at `4123e79bae` completed a serial replay under the same conditions. At 1,000 sessions, the switch median was close to baseline and candidate p95 was higher. Switch and startup timeouts were excluded from the latency calculation. The table gives the successful sample counts.

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms), n | 候选 p50 / p95 (ms), n |
| --- | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 313.51 / 2,833.87, 29 | 324.73 / 817.89, 30 |
| 100 | 输入到过滤结果 / Input to results | 6.16 / 8.89, 30 | 7.50 / 11.46, 30 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 421.28 / 465.99, 29 | 408.79 / 452.91, 29 |
| 1,000 | 切到 Chat / Switch to Chat | 327.30 / 2,841.74, 29 | 324.57 / 3,852.57, 28 |
| 1,000 | 输入到过滤结果 / Input to results | 6.17 / 9.66, 30 | 6.37 / 11.37, 30 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 414.62 / 442.78, 29 | 416.82 / 463.48, 28 |

### 最终 Web 包 / Final Web package

修复原生宿主队列问题后的 `45f5ac302` 包与基线在同一 Chrome 和固定 Core 上串行测试。每项均获得 30 个成功样本。1,000 条会话的切换中位数下降 5.50 ms，p95 增加 10.11 ms。两种规模的输入过滤均较慢。 / The package at `45f5ac302`, which includes the native queue fix, ran serially against baseline with the same Chrome and pinned Core. Each operation returned 30 successful samples. At 1,000 conversations, the switch median fell by 5.50 ms and p95 rose by 10.11 ms. Filtering was slower at both sizes.

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| --- | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 308.35 / 336.64 | 307.59 / 334.50 |
| 100 | 输入到过滤结果 / Input to results | 7.44 / 14.38 | 7.76 / 16.52 |
| 100 | 新上下文到 Overview / Fresh context to Overview | 425.05 / 483.97 | 417.73 / 442.52 |
| 1,000 | 切到 Chat / Switch to Chat | 326.06 / 828.08 | 320.56 / 838.19 |
| 1,000 | 输入到过滤结果 / Input to results | 5.58 / 13.61 | 6.85 / 16.51 |
| 1,000 | 新上下文到 Overview / Fresh context to Overview | 413.16 / 590.99 | 414.77 / 452.59 |

### macOS 原生切换与筛选 / Native macOS switching and filtering

首轮候选在 100 和 1,000 条会话的预热中均出现 `the ordinary RPC queue is full`，会话列表未加载。总览首次打开会同时读取健康、系统、记忆和 Cron，切回 Chat 时这些请求可能占满原生宿主的四个普通 RPC 槽位。修复后，系统和记忆指标顺序读取，状态仍有效时才加载 Cron。健康检查独立运行。 / Both candidate workloads hit `the ordinary RPC queue is full` during warmup, preventing the conversation list from loading. Overview started health, system, memory, and Cron reads together. These could occupy all four ordinary native RPC slots when switching back to Chat. The fix reads system and memory metrics in sequence, then loads Cron if the Overview view is still active. The health check runs independently. [Metrics](../../interfaces/panel/modules/DashboardMetrics.tsx) · [Native RPC host](../../desktop/nsh-shell/src/panel_host.rs)

基线和修复后的候选使用同一 Core（`49e1770f02d3`）和相同会话夹具，在 1,100 × 760 的 macOS 窗口串行测试。每组五次预热，表中每项均为 30 个成功样本。计时从无障碍驱动发起操作到目标会话行可见，包含自动化开销。两种规模均未再出现队列拒绝。 / Baseline and the fixed candidate ran serially with the same Core (`49e1770f02d3`) and conversation fixtures in a 1,100 × 760 macOS window. Each run had five warmups and each reported operation had 30 successful samples. The timer includes accessibility automation from action initiation until the expected rows were visible. Neither workload hit the queue rejection after the fix. [Replay driver](../../qa/nsh_prefs/native_panel_benchmark.py)

| 会话 / Sessions | 操作 / Operation | 基线 p50 / p95 (ms) | 候选 p50 / p95 (ms) |
| --- | --- | ---: | ---: |
| 100 | 切到 Chat / Switch to Chat | 376.21 / 429.27 | 409.49 / 439.97 |
| 100 | 输入到过滤结果 / Input to results | 939.78 / 952.30 | 939.22 / 951.89 |
| 1,000 | 切到 Chat / Switch to Chat | 420.30 / 441.32 | 423.60 / 447.92 |
| 1,000 | 输入到过滤结果 / Input to results | 939.94 / 970.24 | 940.04 / 965.34 |
