# NSH Chat 输入框首批验收 / First NSH Chat composer verification

对照节点 / Historical reference `4cc118298a232ae0f442c85806f3aec70f9b0106`

测量基线 / Measurement baseline `6ce5b311118ac0b0eefbb834de93a005228a990e`

## 历史交互与现行实现 / Historical interaction and implementation

| 区域 / Area | 已恢复 / Restored |
| --- | --- |
| 输入框 / Composer | 桌面原生和宽屏 Web 使用双行布局、统一字级和图标。窄窗保留草稿与可触及的发送按钮。 / Native desktop and wide Web use two rows, shared typography and icons. Compact widths retain the draft and keep Send in reach. |
| 选择器 / Selectors | 向上锚定，显示逐项说明、继承值和选择标记。对新出现的选项 ID 保留可读原值。 / Anchored menus open upward, with descriptions, inherited values and selected markers. New option IDs retain their original readable identifier. |
| 语音 / Voice | 输入栏绑定当前会话。长按在 macOS 使用 450 ms 识别，提交等到松开。显式录制和连续对话共用现有采集、转写、发送、朗读及取消链路。 / Composer voice attaches to the active chat. macOS detects the hold at 450 ms and waits for release before submitting. Explicit dictation and continuous conversation share capture, transcription, sending, playback, and cancellation. |
| 会话操作 / Conversation actions | 使用现有 Core 操作导出 Markdown 或确认清空，保留草稿与附件。 / Reuse Core operations for Markdown export and confirmed clearing, preserving the draft and attachments. |

[功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md#6121-nsh-工作台视觉与历史交互--nsh-workbench-styling-and-historical-interactions) · [设计 / Design](../specs/2026-12-07-nsh-panel-composer-restoration-design.md)

## 测量 / Measurement

同一台 Mac 的 NSH 0.8.0 无头运行器，桌面 1024 × 768 夹具。每个版本 3 轮，每轮去掉前 5 次预热后记录 30 个样本。测量从测试驱动发起动作到选项出现或输入值更新的耗时，包含测试驱动调度。 / The same Mac ran NSH 0.8.0 headless with a 1024 × 768 desktop fixture. Each revision ran three times with five warmups and 30 recorded observations per run. Timings cover the test driver's action through the visible choice or updated input, including driver overhead.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| 模式菜单可用 / Mode menu ready, median / p95 | 26.25 / 49.24 ms | 22.93 / 42.40 ms |
| 同一条输入完成 / Fixed text entered, median / p95 | 1.18 / 2.01 ms | 1.26 / 1.59 ms |
| `config.get_tool_permissions` 请求 / Requests per 35 menu opens | 35 | 35 |
| Panel 生产源码增删 / Production source churn | 基线 / baseline | +439 / −143 |

这些数据覆盖该夹具中的交互。 / These measurements cover the fixture interaction.

## 平台验收 / Platform verification

| 目标 / Target | 实际执行 / Executed checks |
| --- | --- |
| macOS AppKit 与隔离 Core / macOS AppKit and isolated Core | 原生窗口截图与文字识别确认菜单贴住触发器上方，输入框经 Desktop IPC 实际发送消息。 / Native screenshot and text recognition confirmed upward anchoring. The composer sent a message over Desktop IPC. |
| Chromium Gateway Web | 浏览器通过 Web v1 配对，断言模式说明位于触发器上方并截图，确认 `chat.send` 帧和转录中的消息。 / The browser paired over Web v1, asserted the choice's description was above the trigger, captured it, and verified the `chat.send` frame and transcript row. |
| `just panel-tsx-test` | 现行候选通过 527 项 NSH 测试、TypeScript 检查和 52 项 Web 宿主测试。测量基点同套件通过 514 项 NSH 和 52 项 Web 宿主测试。 / The candidate passed 527 NSH tests, TypeScript checking, and 52 Web host tests. The baseline passed 514 NSH tests and 52 Web host tests. |
| NSH 无头 / NSH headless | 14 项匹配 `composer` 的 App 测试和 20 项语音控制器测试通过。覆盖宽窄窗口、输入法组合态、未知模式、语音会话绑定、长按与释放及取消。音频使用夹具。 / All 14 App tests matching `composer` and 20 voice controller tests passed. Coverage includes responsive layout, IME composition, unknown modes, voice session binding, hold and release, and cancellation. Audio was simulated. |

## 剩余交付 / Remaining work

历史排队、强制插入和当前会话工作目录属于第二批 Chat 交付。设置、各页签及其左右栏随后按同一历史节点逐项核对。 / Historical queueing, forced insertion, and the current conversation's working directory belong to the second Chat batch. Settings, tabs, and their side panes follow against the same revision.
