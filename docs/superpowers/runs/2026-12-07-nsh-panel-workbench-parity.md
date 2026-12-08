# NSH Panel 历史交互核对 / Historical NSH Panel workflow audit

历史行为以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 为准，实施前的 NSH 对照基点是 `6ce5b311118ac0b0eefbb834de93a005228a990e`。当前 NSH 模块由 Core 的 Capability 和项目房间授权挂载。 / Historical behavior comes from `4cc118298a232ae0f442c85806f3aec70f9b0106`. The pre-change NSH baseline is `6ce5b311118ac0b0eefbb834de93a005228a990e`. Core Capability and project-room authorization govern the mounted NSH modules.

Chat 的旧版「清除」指清除输入草稿并保留附件。本轮验收时的 NSH 只有「清空对话记录」，两个操作的补齐见第二轮记录。 / In historical Chat, Clear erased the draft text and retained attachments. At the time of this audit, NSH offered Clear conversation history. The second pass covers both actions. [Chat 第二轮验收 / Second-pass Chat verification](2026-12-08-nsh-chat-restoration-pass2-verification.md)

| 区域 / Area | 历史交互 / Historical workflow | 当前入口与核对 / Current path and checks |
| --- | --- | --- |
| Chat 输入框 / Composer | 两行输入栏、向上档位菜单、轻点语音与长按听写、导出和清空。 / Two-row composer, upward policy menus, tap for voice or hold for dictation, export and clear. | 共享宽屏 NSH 输入栏。macOS 与 Chromium 已回放档位菜单及发送，语音长按与连续录制使用 NSH 测试夹具。 / Native and Chromium replayed the anchored menu and send. The NSH fixture exercised hold-to-dictate and consecutive recordings. [Chat 首批验收 / Composer receipt](2026-12-07-nsh-chat-composer-verification.md) |
| Chat 跟进 / Follow-ups | 忙时 Enter 排队，Esc 合并当前草稿与待发条目并中断原运行。 / Enter queues while busy. Escape combines the draft with waiting items and interrupts the active run. | Panel 从 Core 读取带所有权标记的队列。强制插入精确匹配同会话运行，合并当前发送者的草稿，允许仅含附件的条目。测试覆盖陈旧目标、自然后继提交与新运行接管。 / The Core queue exposes owner markers. Force insert targets the exact run in the same conversation, combines the current sender’s drafts, and accepts attachment-only items. Tests cover stale targets, successor admission and the subsequent Stop action. [Chat](../../../interfaces/panel/modules/Chat.tsx) · [Queue](../../../src/gateway/busy_queue/spawn.rs) |
| 工作目录 / Working directory | 在 Chat 中从默认、近期目录、现有目录和新目录选择。 / Choose the default, a recent directory, an existing folder or a new folder from Chat. | Core 返回可浏览根目录和已登记项目。创建会同时执行权限与根目录检查，Chat 以同一参数提交文本和语音。NSH 用例覆盖首轮会话键转移、会话切换、成功创建和拒绝时保留草稿。 / Core returns permitted browse roots and registered projects. Creation checks authorization and the allowed root. Text and voice use the same per-turn directory. NSH cases cover the first session key, conversation switches and draft retention on denial. [Directory browser](../../../interfaces/panel/modules/chat/ComposerDirectoryBrowser.tsx) · [Core creation handler](../../../src/gateway/handlers/projects.rs) |
| 概览、智能体 / Overview and Agents | 宽屏左栏放概览分区和智能体目录，右侧显示当前分区或详情。 / Overview sections and the agent directory occupy the left rail, with the section or details to the right. | 共享工作台挂载作用域导航，复用已有分区和智能体读取。测试核对单一导航、几何范围、桌面菜单和各一次名单及详情读取。 / The workbench hosts the scoped navigation and reuses existing reads. Tests check placement, a single navigation and one call per directory/detail read. [Overview](../../../interfaces/panel/modules/Overview.tsx) · [Agents](../../../interfaces/panel/modules/Agents.tsx) |
| 团队、项目 / Teams and Projects | 左栏保留分区和项目名单，切换右侧详情后仍可换项目。 / Pages and the project roster stay to the left while details change. | Teams 和 Projects 复用同一个工作台栏位。团队窄屏还原页菜单，项目切换详情期间复用一次名单读取。团队 Chat 右工作区提供任务与交付物。 / Both modules reuse the workbench slot. Teams has a compact page menu. Project detail switches share one roster read. Team Chat exposes Tasks and Deliverables. [Teams](../../../interfaces/panel/modules/Teams.tsx) · [Projects](../../../interfaces/panel/modules/Projects.tsx) · [Team deliverables](../../../interfaces/panel/modules/chat/TeamDeliverables.tsx) |
| 记忆 / Memory | 左栏可切分区和搜索，内容区支持图谱与右侧详情。 / The rail selects partitions and search. The content area includes the graph and details on the right. | Memory 继续用其现有左栏发布视图。宽屏保留详情，窄屏使用独立可滚动详情。 / Memory publishes its existing navigation into the rail, with wide detail and a separate scrollable compact detail. [Memory](../../../interfaces/panel/modules/MemoryNebula.tsx) · [前轮场景 / Prior checks](../../reference/NSH_PANEL_ROUND_TWO.md) |
| 扩展中心 / Aleph Hub | 返回聊天、推荐和 13 类目录。 / Return to Chat, Featured and 13 catalog facets. | 宽屏工作台左栏显示目录，其他布局使用可横向滚动的分类。推荐按 Core 信任等级选取，分类通过 `extensions.catalog` 查询。安装及 MCP Provider 的读写、幂等键与回读测试沿用现有路径。 / Workbench navigation and a horizontal compact catalog expose the facets. Featured uses Core trust tiers and categories use `extensions.catalog`. Existing install and MCP Provider tests exercise reads, writes and idempotency across remounts. [Extensions](../../../interfaces/panel/modules/Extensions.tsx) |
| 设置 / Settings | 左栏按分区选页，宽屏显示表单，手机从菜单进入。 / Section navigation opens a form at wide widths and leads from a compact menu. | 当前设置已保留入口。macOS 回放 25 个宽屏页面，Chromium 各走 25 个宽屏和窄屏页面。 / The existing Settings flow completed 25 macOS wide routes and 25 each in Chromium wide and compact. [Settings route replay](2026-12-05-nsh-panel-settings-restoration-verification.md) |
| 会话、语音与 Capability / Sessions, Voice and Capabilities | 历史 Chat 有会话目录与沉浸语音。 / Historical Chat offered a conversation directory and immersive voice. | Sessions 与 Voice 均可从当前模块菜单进入，Capability 页显示 Core 声明的模块。用例覆盖历史切换后的草稿恢复、语音能力失效时停止本轮以及已记忆模块的不可用状态。 / The current module menu opens Sessions and Voice. Capabilities shows Core-declared modules. Tests cover draft recovery after opening history, stopping the owned voice turn on removal, and unavailable saved modules. [Shell](../../../interfaces/panel/shell/Shell.tsx) · [Voice tests](../../../interfaces/panel/modules/Voice.test.tsx) |
| 终端与右工作区 / Terminal and right workspace | 终端、子任务树、制品、托盘、浏览器。 / Terminal, subagent tree, artifacts, tray and browser. | 沿用当前 PTY 与 Capability 窗格，团队交付物在终端侧栏与团队 Chat 复用一次呈现。 / The existing PTY and Capability panes serve these surfaces. Terminal and Team Chat share one deliverables view. [Terminal](../../../interfaces/panel/modules/Terminal.tsx) · [Workspace](../../../interfaces/panel/shell/PanelRightWorkspace.tsx) |

## 参考实现 / Reference comparison

| 参考 / Reference | 观察与应用 / Observation and application |
| --- | --- |
| Noop | `app/ui/tokens.ts` 将字号、行高和桌面及触屏控件尺寸集中定义，`app/ui/theme.ts` 处理材质降级。Aleph 在 `panelLook` 与 Rust 外观令牌中保留各端的共享角色。 / Noop centralizes typography and control dimensions, with material fallbacks in its theme. Aleph preserves the shared presentation roles through `panelLook` and Rust appearance tokens. [Noop App Story](https://nsh.dev/apps/noop) |
| NSH Gallery | 输入示例把 IME 组合态和已提交文本分开验证，弹层示例使用原生定位和减少动态效果设置。Aleph 输入栏复用 NSH 多行输入和 `Popover`，并验证逐项说明出现在锚点上方。 / Gallery tests separate IME composition from committed text, and popup examples use native anchoring and reduced motion. Aleph uses the NSH multiline field and popover, with checks for anchored policy descriptions. [Gallery](https://nsh.dev/gallery/) |
| NSH App Stories | Deskfolk 把机器人职责、会话和多步骤任务放在桌面交互中。Disktree 使用桌面分层表面呈现概览、具体选择和操作。Aleph 把模块目录、当前详情及任务交付物通过共享工作台呈现。 / Deskfolk combines bot roles, conversations and multi-step work on the desktop. Disktree gives its overview, selection and actions distinct surfaces. Aleph uses the shared workbench for module directories, active detail views and team deliverables. [Deskfolk](https://nsh.dev/apps/deskfolk) · [Disktree](https://nsh.dev/apps/disktree) |
| Aleph NSH ADR 和协议 / Aleph NSH ADR and protocol | 左栏发布目前已挂载模块的视图。会话授权、运行 ID、入队与目录写入留在 Core。 / Only the mounted module publishes its sidebar. Conversation authorization, run IDs, queue admission and directory writes remain in Core. [ADR](../../research/NSH_ADR-001~009.md) · [协议 / Protocol](../../research/NSH_PROTOCOL_V1.md) · [可行性 / Feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) |

替换的位置包括 Chat 的重复选项行和宽屏附件入口、桌面模块内容区里的重复目录，以及终端和团队会话各自呈现的交付物。对应实现收口到 `ComposerChoice`、共享工作台左栏和 `TeamDeliverables`。 / The migration consolidates repeated Chat option rows and attachment entry points, desktop roster rendering and team deliverable presentation into `ComposerChoice`, the workbench rail and `TeamDeliverables`.

## 实测比较 / Measured comparison

输入菜单数据来自同一 Mac 的 NSH 无头测试。基线与最终候选交错运行，每个版本三轮，每轮预热 5 次后记录 30 个样本。Core 测试构建在同一机器上运行。设置数据对比首批 Chat 改动打包版本与整合后版本，在同一 Mac 通过原生 Shell 和实际 Gateway Web 回放。两组沿用相同的设置表单。 / Composer measurements cover three alternating NSH headless runs per revision on the same Mac, with five warmups and 30 recorded observations per run. A Core test build ran on the same host. Settings measurements compare the first Chat batch's packaged build with the integrated build through live native-shell and Gateway Web route replays. Both use the same Settings forms.

| 指标 / Metric | 实施前 / Before | 候选 / Candidate |
| --- | ---: | ---: |
| 输入菜单中位数 / p95 · Composer menu median / p95 | 25.65 / 49.92 ms | 25.75 / 47.57 ms |
| 输入更新中位数 / p95 · Typing median / p95 | 0.38 / 0.86 ms | 0.39 / 0.51 ms |
| 35 次打开模式菜单的权限查询 / Permission reads for 35 mode-menu opens | 35 | 35 |
| NSH 用例通过 / NSH tests passed | 514 | 539 |
| Web 宿主用例通过 / Web host tests passed | 52 | 52 |
| macOS 热启动设置中位数 / p95 · Warm Settings on macOS median / p95 | 202.0 / 270.0 ms | 166.3 / 315.8 ms |
| Chromium 热启动设置中位数 / p95 · Warm Settings in Chromium median / p95 | 14.8 / 17.3 ms | 15.1 / 17.3 ms |
| 项目目录切换两个详情的名单读取 / Project roster reads for two detail switches | — | 1 |

`git diff --numstat` 按 NSH 实施基点统计。Rust 行数含同文件内联测试。 / `git diff --numstat` uses the pre-change NSH revision. Rust counts include inline tests.

| 代码范围 / Source scope | 新增 / Added | 删除 / Removed | 净变化 / Net |
| --- | ---: | ---: | ---: |
| Panel 运行代码 / Panel runtime | 1,182 | 371 | +811 |
| Panel 测试 / Panel tests | 758 | 127 | +631 |
| Rust Core 与共享 reducer / Rust Core and shared reducer | 1,056 | 107 | +949 |

每个版本在每个平台回放设置热启动 20 次。输入菜单和固定文本更新的中位数基本持平。macOS 设置的中位数下降，p95 上升。现有测量和源码增删均未达到 100× 性能或减半代码的目标。 / Each revision replayed 20 warm Settings entries per platform. The composer menu and fixed text update had similar median times. Warm macOS Settings had a lower median and a higher p95. The measurements and source counts fall short of the 100× performance and half-code goals.

## 验证范围 / Verification coverage

- `just panel-tsx-test` 通过 539 项 NSH 用例、Panel 类型检查和 52 项 Web 宿主用例。macOS NSH Shell 与 Web 包均重新构建。 / The full Panel command passed 539 NSH cases, TypeScript checking and 52 Web host cases. The native macOS shell and Web package both rebuilt.
- Core 的队列、会话闸门、Chat、项目和文件系统五个库测试分组共通过 170 项。共享 Chat reducer 另通过 20 项。 / The five Core library suites for the queue, session gate, Chat, projects and filesystem passed 170 cases. The shared Chat reducer passed another 20.
- 新构建的原生壳通过 Desktop IPC 打开向上菜单并发送。原生无障碍回放确认概览、智能体和项目各有一份模块导航，并通过左下菜单返回 Chat。配对 Chromium 通过 Gateway Web v1 打开相同菜单、读取档位说明并发送。设置路线在 macOS 和 Chromium 各回放 20 个热循环与 5 个冷启动，25 个宽屏页面均通过，Chromium 另通过 25 个窄屏页面。 / The rebuilt native shell opened the upward menu and sent over Desktop IPC. Native accessibility replay found one scoped navigation for each of Overview, Agents and Projects, then returned to Chat through the bottom switcher. Paired Chromium opened the same menu, read its policy description and sent through Gateway Web v1. The Settings replay passed 20 warm cycles, 5 cold launches and 25 wide routes on each platform, plus 25 compact routes in Chromium.
- 配对 Gateway 使用脚本化提供器和临时目录，通过八个场景检查排队、陈旧运行 ID、精确中断、合并后继、自然出队、仅附件跟进及目录创建。另确认同一项目房间的成员无法中断另一发送者的运行，强制插入后仍会处理对方的草稿。旧式回环连接的发送回执和历史均关闭排队，拒绝显式入队时未创建会话。 / A paired Gateway with a scripted provider and temporary directories passed eight scenarios covering the queue, stale run IDs, exact interruption, merged successors, natural draining, attachment-only follow-ups and folder creation. It also confirmed cross-author interruption is rejected in a shared project room, the other member's draft survives force insert, and legacy loopback queue denial creates no session.
- 此轮语音通过 NSH 夹具验证 450 ms 长按、释放、连续录音及会话作用域。实机麦克风录制和宿主级中文输入法组合态仍待实机验证。历史 `/settings` 默认显示配置概览，常规通过 `/settings/general` 打开，当前保留这两个入口。 / NSH fixtures exercise the 450 ms hold, release, repeat recordings and session ownership. Physical microphone recording and host-level Chinese IME composition remain unverified. The historical `/settings` opens the configuration overview and `/settings/general` opens General. Both routes are available in the current Panel.
- 工作区 Graphify 刷新覆盖 Panel，获得 2,683 个节点和 7,440 条边。 / The refreshed worktree Graphify extraction covers Panel with 2,683 nodes and 7,440 edges.

[历史设计与参考项目 / Historical design and reference projects](../specs/2026-12-07-nsh-panel-composer-restoration-design.md) · [桌面接口 / Desktop shell](../../reference/DESKTOP_SHELL.md) · [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md#6121-nsh-工作台视觉与历史交互--nsh-workbench-styling-and-historical-interactions)
