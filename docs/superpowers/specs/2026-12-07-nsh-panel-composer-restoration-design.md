# NSH Panel 历史界面恢复 / NSH Panel historical UI restoration

基准 / Baseline: `4cc118298a232ae0f442c85806f3aec70f9b0106`

实施分支 / Implementation branch: `codex/nsh-chat-composer-parity`

## 目标 / Intent

恢复 Capability 重构前的输入、语音、工具选择和工作台导航体验。第一阶段交付 Chat 输入框，随后按页签恢复设置、布局、功能控件及其实际行为。复杂业务 UI 继续由共享 NSH Panel 呈现，Rust Core 继续负责业务状态与授权，宿主适配输入、文件和音频。历史 Leptos 源码、样式和资源作为对照。 / Restore the composer, voice, selectors, and workspace navigation from before the Capability refactor. Deliver the Chat composer first, then restore each tab's settings, layout, controls, and behavior. The shared NSH Panel renders business UI, Rust Core owns state and authorization, and hosts adapt input, files, and audio. Historical Leptos source, styles, and assets serve as references.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| **先交付 Chat，用户已选 / Deliver Chat first, selected** | 在一条完整的生产路径中验证输入、弹层、会话范围和音频，再推广已验证的共享控件。首次可运行交付集中在 Chat。 / Validate input, popovers, session scope and audio in one production flow, then extend the proven controls. Chat is the first runnable delivery. |
| 先盘点全部页签 / Audit all tabs first | 更早了解各页签的共性和差异，首次可运行交付更晚。 / Surface shared and tab-specific needs earlier, with a later first runnable delivery. |

## 差距与实现依据 / Evidence and gaps

| 来源 / Source | 证据和落点 / Evidence and application |
| --- | --- |
| 历史 Aleph / Historical Aleph | 桌面输入在上，附件、麦克风和选项在下，菜单贴住触发器向上展开。模式菜单有继承项、选中项、逐项说明和权限提示。麦克风以 450 ms 区分点按与听写。 / Text input sits above the toolbar, with anchored menus opening upward. Mode options show inheritance, selection, descriptions and a policy note. The microphone distinguishes a tap from dictation at 450 ms. 源码路径见下方 / See the source paths below. |
| 现行 Aleph / Current Aleph | `Chat.tsx` 已组合草稿、附近的模型与会话选择器、附件和 `Voice`。`ComposerPopover` 已向上定位，模式、执行权限、记忆选项主要展示名称。`DialPreset` 只发布 ID，由 Panel 本地化说明。 / Chat already wires drafts, attachments, voice, and selectors. The existing popover opens upward, and policy choices primarily show names. Core publishes only IDs and Panel localizes the descriptions. [Chat](../../../interfaces/panel/modules/Chat.tsx) · [ComposerPopover](../../../interfaces/panel/modules/chat/ComposerPopover.tsx) · [DialPreset](../../../src/config/types/policies/mod.rs) |
| NOOP / Noop | `app/ui/tokens.ts` 集中字体阶梯、行高、触屏和桌面尺寸，以及平台材质降级。Aleph 可沿用 `panelLook` 与 Rust 外观令牌实现同类一致性。 / Noop centralizes typography, responsive control metrics and material fallbacks. Aleph can apply the same principle using its shared look and Rust appearance tokens. [NSH Showcase](https://nsh.dev/apps/noop) · [Shared role styles](../../../interfaces/panel/shell/panelLook.tsx) |
| NSH examples | `examples/gallery/tests/input-compose.test.tsx` 验证拼音未确认时输入框随内容增长且已提交值不变。复用现有 NSH 多行输入，补生产路径回归。 / The example verifies that uncommitted Pinyin can grow the field without changing its committed value. Reuse the NSH multiline input and verify the Aleph production path. [NSH examples](https://github.com/longbridge/nsh/tree/main/examples) |
| NSH 协议与研究 / NSH protocol and research | 使用共享 TSX、平台渲染和现有事件契约。原生与 Web 各跑关键场景。 / Use shared TSX, platform rendering and the existing event contract. Exercise key behavior in native and Web targets. [ADR](../../research/NSH_ADR-001~009.md) · [Protocol](../../research/NSH_PROTOCOL_V1.md) · [Feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) |

历史路径均以指定 Git 节点为准 / Paths at the pinned revision:

- `interfaces/webchat/src/platform/wide/views/chat/composer/mod.rs` · `interfaces/webchat/src/platform/wide/views/chat/composer/voice.rs`
- `interfaces/webchat/src/platform/wide/views/chat/mode_picker.rs` · `interfaces/webchat/src/platform/wide/views/chat/exec_tier_picker.rs` · `interfaces/webchat/src/platform/wide/views/chat/dial_picker.rs` · `interfaces/webchat/src/platform/wide/views/chat/project_menu.rs`
- `interfaces/webchat/src/platform/wide/views/voice/mod.rs` · `interfaces/webchat/src/platform/phone/chat/composer.rs` · `interfaces/webchat/styles/tailwind.css` · `interfaces/webchat/locales/{zh,en}.json`

## 第一阶段 / Phase 1

```text
┌─────────────────────────────────────────────────────────────┐
│ 发送消息…                                                    │
│ [附件] [麦克风] [项目 ▾] [模型 ▾] [模式 ▾] […]   [发送 / 停止] │
└─────────────────────────────────────────────────────────────┘
                     ↑ 条目 / Choice
                       简短说明 / Description
```

- **输入与样式 / Input and styling.** 按历史双行构图恢复低噪声输入表面、附件和麦克风图标、文字层级及发送动作。使用共享圆角、色彩、字体、间距和可见焦点。保留输入法确认、换行、斜杠命令、送出失败后的草稿、按会话保留附件及各已有 Chat 入口。紧凑布局适配触屏和窄窗。 / Restore the two-row hierarchy, quiet field, attachment and microphone icons, and send actions. Use shared radius, color, typography, spacing, and visible focus. Preserve IME commit, multiline editing, slash commands, recovery of drafts after failure, session-scoped attachments, and each existing Chat entry point. Adapt the compact layout for touch and narrow windows.
- **选择器 / Selectors.** 优先用一个共享菜单呈现角色显示标题、说明、已选和默认继承状态，复用现有 `Popover` 锚点、加载和失败重试。保留项目和模型搜索特性。选项 ID、继承值、授权和保存回读来自现有 SDK 调用。只给已知 ID 配文案。对未知 ID 保留可识别的来源值。保持固定会话、活动任务和权限限制。 / Reuse one option presentation for title, explanation, selection, and inherited default, plus the existing popover anchoring, loading and retries. Keep picker-specific search. IDs, inheritance, authorization, and persistence come from existing SDK calls. Localize known IDs, preserve the source identifier for unknown options, and respect pinned-session, active-run, and authorization constraints.
- **语音 / Voice.** 点按和键盘激活进入现有语音对话，图标和说明清楚区分语音能力与状态。历史长按听写以 450 ms 为验收基线。先核实现有 NSH 宿主的按下、释放、取消及音频所有权，再复用现有绑定的 capture、transcribe 和发送链路。长按仅在可可靠提供完整事件的宿主启用，其余宿主在同一入口提供明确的录制和提交操作。切换会话、关闭、权限拒绝或断线时结束当前录制并丢弃迟到结果。历史语音对话和听写都读取当前 Chat 会话。输入栏打开的语音应归属当前会话与项目房间，首条语音按 Chat 的空会话流程接收 Core 分配的会话键。单独语音页签继续持有自己的会话。 / Press or use the keyboard to enter the existing voice conversation. The microphone icon and help expose availability and recording state. Use the historical 450 ms threshold for press-to-dictate. Verify host press, release, cancellation and audio ownership first, then reuse the bound capture, transcription, and send path. Enable the hold gesture where the host supports the entire event sequence and offer explicit record and submit controls from the same entry on other hosts. End capture on scope change, dismissal, denial, or disconnection and discard late results. Both historical voice modes read the current Chat session. Composer voice belongs to the current conversation and project room. For the first turn in a new conversation, adopt the Core-assigned key through Chat's usual empty-session flow. The standalone Voice tab owns its conversation.
- **同区域历史动作 / Historical adjacent actions.** 第一批连线覆盖附件、上下文容量、Markdown 导出、发送、停止和已授权的 `chat.clear`。现行项目菜单先保留跳转项目工作台的行为。旧项目菜单接的是当前会话工作目录，需在下一批按 Core 的项目授权和会话范围恢复。 / The first batch covers attachments, context usage, Markdown export, send, stop, and authorized `chat.clear`. Keep the existing navigation to the project workspace in this batch. The historical picker selected the current conversation's working directory. Restore that interaction against Core project authorization and session scope in the next batch.
- **下一批 Chat 契约 / Next Chat contract batch.** Core 使用会话队列保存显式提交的跟进消息。自然结束后按入队顺序送出。强制插入将当前发送者在该会话里的待发草稿按顺序与当前草稿合并为一次运行，并精确取消有权中断且仍为目标的运行。拒绝时保留草稿，其他发送者的队列条目留在原队列。Panel 读取 `chat.history` 和流事件，并依据 Core 宣告的支持状态启用控件。专项验证覆盖停止、共享房间与团队会话。 / Core holds explicitly submitted follow-ups in its conversation queue and delivers them in arrival order after the active run ends. Force insert combines this sender’s waiting drafts for that conversation with the current draft into one run, then cancels the exact authorized target if it is still active. Rejection preserves drafts and other senders retain their queue positions. Panel reads `chat.history` and stream events and enables controls when Core advertises support. Targeted verification covers stop, shared rooms, and team conversations.

## 后续阶段 / Remaining phases

- 以同一历史节点逐页建立对照，先对齐 Shell 和共享窗格，再检查 Settings 及 Chat、Agents、Teams、Projects、Memory、计划任务等页签在路由、设置、左右栏和工具状态上的缺口。把差异映射到现有模块和 Capability，优先接现有入口。 / Compare every tab against the same revision. Align the Shell and pane roles, then audit Settings, Chat, Agents, Teams, Projects, Memory, scheduling, and other tabs for route, preference, pane, and tool-state differences. Map the differences to current modules and capabilities, preferring existing entry points.
- 只把已有多个使用者的重复样式或交互收口为共享控件，逐批清理被替换的实现。逐批校对中英双语功能索引、参考文档和历史对应关系，提交经过验证的变更。 / Promote repeated presentation and interaction to shared controls when multiple consumers exist. Remove superseded code per batch. Update the bilingual feature locator, references, and historical mappings alongside verified commits.

## 验证和比较 / Verification and comparison

| 覆盖 / Coverage | 证据 / Evidence |
| --- | --- |
| 输入、菜单和语音 / Input, selectors and voice | `just panel-tsx-test` 加必要的回归用例。验证键盘、中文 IME、菜单定位/关闭/焦点、选择持久化、权限或可用性变化、草稿保留、录制取消和迟到响应。 / Run the Panel suite plus targeted regressions. Cover keyboard and Chinese IME input, anchored menus and focus, persisted selection, authorization and availability changes, draft retention, cancellation, and late audio responses. |
| 原生与 Web / Native and Web | 在本机 macOS NSH 和 Gateway Web 捕获同尺寸、同主题的验证截图，比较宽窄屏下的层级、溢出和可读性。仅将已运行的目标列为通过。 / Capture comparable macOS NSH and Gateway Web runs at the same viewport and theme. Compare hierarchy, overflow, and readability across wide and compact widths. Record only executed targets as passed. |
| 性能和代码量 / Performance and code size | 同提交基点、硬件、NSH 版本、目标与固定输入下比较打开菜单和输入更新的重复测量，记样本数及中位数和尾部值。比较实际改动模块的源码增删及相同流程的 RPC 次数。以测量判定收益。 / Compare repeated menu-opening and input-update timings against the baseline using the same hardware, NSH version, target, and fixed input. Record sample count, median, and tail latency. Compare source additions/deletions in touched modules and RPC counts on identical flows. Base performance claims on the measurements. |

路由与验证入口 / Routing and validation entry points: [Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [Architecture redlines](../../reference/REDLINES.md) · [Feature locator](../../reference/FEATURE_LOCATOR.md).
