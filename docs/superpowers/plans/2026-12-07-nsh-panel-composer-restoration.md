# NSH Chat Composer Implementation Plan / NSH Chat 输入框实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. / 执行者按任务逐项验证。并行与独立审阅遵循用户的分派条件。

**Goal** — Restore the first Chat slice of the pre-Capability Panel. / 恢复 Capability 重构前 Chat 输入框的第一批功能与样式。

**Architecture** — Polish the existing shared NSH composer and connect the live voice module to its originating conversation. Reuse Core-owned catalogs, authorization, and session mutations through `PanelSdk`. / 打磨现有共享 NSH 输入框，将语音模块接回发起会话。通过 `PanelSdk` 复用由 Core 掌管的目录、授权和会话操作。

**Tech stack** — NSH TSX, existing Rust Panel model and Gateway, `nsh test`, Node test runner. / NSH TSX、现有 Rust Panel 模型与 Gateway、`nsh test` 和 Node 测试工具。

**Spec** — [Chat-first restoration design / Chat 优先恢复设计](../specs/2026-12-07-nsh-panel-composer-restoration-design.md)

## Global constraints / 全局约束

- 从 `4cc118298a232ae0f442c85806f3aec70f9b0106` 核对交互。实施在 `codex/nsh-chat-composer-parity`。 / Inspect history at the pinned commit and implement on the isolated branch.
- 生产使用共享 NSH、现有 `PanelSdk` 和 Core Capability。使用项目现有英文代码注释、中英双语文档和本地化选项文案。 / Use shared NSH, the existing Panel SDK, and Core Capability in production. Use English code comments, bilingual docs, and localized UI copy.
- 以后续独立批次恢复排队、强制插入和选择当前会话工作目录。本计划先保留现有项目跳转。 / Restore queue, forced insertion, and the current conversation's working-directory selection in the next batch. Preserve existing project navigation here.

## Review focus / 审阅重点

| 输入或状态 / Input or state | 用例 / Test owner |
| --- | --- |
| 未知 Core ID 与继承的会话值 / Unknown Core ID and inherited value | Task 1, retained ID and default choice |
| 输入法组合态与缩窄窗口 / IME composition and narrowing | Task 1, no premature send and usable action row |
| 新会话、已有会话及项目房间 / New, existing and project-room voice scope | Task 2, owned receipt and outgoing parameters |
| 关闭弹层或切换会话后迟到的音频结果 / Audio completion after dismiss or switch | Task 2, exact cancellation and no late send |
| 切换会话期间导出或清空回读 / Export or clear resolves after navigation | Task 3, clear ownership and retained draft |

## Task 1 — Shared composer and selectors / 输入框与选择器

**Files / 文件** — `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/{ComposerPopover,ChatSessionOptions,ReasoningPicker,ModelPicker,ComposerProjects}.tsx`, `interfaces/panel/modules/chat/modeCommands.ts`, `interfaces/panel/modules/chat/ChatCommands.tsx`, `interfaces/panel/shell/{panelLook,WorkbenchIcon}.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Keep the existing picker props and `select(value: string | null): Promise<boolean>` callback. Add one shared option row in the composer popover module only where several pickers consume it, with `title`, optional `description`, `selected`, `disabled`, `accessibilityLabel`, and `onPress`. Keep `Popover` controlled via `open` and `change`. / 保留现有选择器参数、保存回调和受控弹层，以共享行显示名称、说明和状态。

- [ ] 在现有 `desktop composer action buttons open selectable menus above the toolbar` 中检查代表性中文与英文说明、选中行、默认项和未知 ID 的可读回退。复用 `app.layout()` 的触发器位置断言。增加对应旧 bug 的窄屏溢出和中文 IME 未确认不发送检查。 / Extend the existing test to cover localized descriptions, selected and inherited rows, unknown ID fallback, anchor geometry, compact layout, and IME submission behavior.
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter 'desktop composer'`。确认新增断言能识别缺失的说明或控件状态。 / Run the focused suite and verify that the new assertions detect the missing presentation.
- [ ] 恢复双行布局、共享外观材质、14 px 历史正文层级、工具图标和菜单说明。给旧菜单的 320 px 宽度作为窗体容纳时的参考值，较窄视口限制可见宽度。选中状态来自当前值，继承项来自 Core，未知 ID 显示原始值。模式说明区分工具范围与执行审批。保留项目/模型搜索及斜杠菜单的动态目录。 / Restore the two-row hierarchy, shared surfaces, historical 14 px body text, icons, and option descriptions. Use the historical 320 px menu width where the viewport fits. Select from current state and retain dynamic catalogs, search, and slash entry points.
- [ ] 重跑定向用例及 `nsh check interfaces/panel`，提交共享呈现与输入框差异。 / Rerun the focused suite and type check, then commit the UI slice.

## Task 2 — Composer-scoped voice / 绑定会话的输入框语音

**Files / 文件** — `interfaces/panel/modules/{Chat,Voice}.tsx`, `interfaces/panel/modules/{voiceTurn,voiceHostAudio}.ts`, `interfaces/panel/modules/{Voice.test.tsx,voiceTurn.test.ts}`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Extend `Voice` and `createVoiceTurn` through an optional composer scope. Capture the session/project identity at start and report a Core-owned `ChatRunReceipt` to Chat only if that scope is current. Keep `sendOwnedChat` and `invokeVoice` for ownership and exact cancellation. / 通过可选的输入框会话参数扩展现有语音模块与控制器。录制开始时固定身份，归属仍有效时才向 Chat 返回 Core 回执。

- [ ] 扩展 `desktop composer opens existing voice controls without taking the chat draft`，验证图标可通过键盘打开、无授权不采集、已有草稿保留。增加已有会话和项目房间传参、新会话回执采纳、换会话和 Escape 的取消以及迟到结果不发送断言。 / Cover keyboard activation, no ungranted capture, retained drafts, existing and new conversations, project scope, cancellation, and late capture completion. Keep standalone voice coverage.
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter 'desktop composer'` 和 `nsh test interfaces/panel/modules/voiceTurn.test.ts`，确认当前分支未满足新增的会话绑定断言。 / Run the focused checks and verify the new scope assertion fails before wiring.
- [ ] 复用 `Voice`、`createVoiceTurn`、现有捕获适配器和 `PanelSdk.sendOwnedChat`。在原生可发出完整按下、释放和取消的目标实现 450 ms 长按听写。确认现有事件能否区分短按和键盘激活。对其余目标使用明确的录音/送出流程。取消仅针对本轮拥有的捕获、模型请求与运行。 / Reuse the existing voice stack, implement the 450 ms gesture where press, release, and cancellation are verified, and expose explicit capture controls elsewhere. Cancel only owned effects.
- [ ] 运行上述用例及 `nsh test interfaces/panel/modules/Voice.test.tsx`。用原生测试验证真手势，用 Web 测试验证同入口和回退。提交语音连线。 / Rerun the two suites and the standalone Voice tests. Validate the native gesture and the Web path. Commit the voice wiring.

## Task 3 — Adjacent actions and acceptance / 相邻动作与验收

**Files / 文件** — `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/ConversationFiles.tsx`, `interfaces/panel/App.test.tsx`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`; reusable files only where actions already have two consumers. / 仅在已有多个调用方时归并文件或动作。

- [ ] 在现有 Chat 路径检查附件、使用量、Markdown 导出、运行停止和 `chat.clear`。验证窗口切换后迟到的回读不会清空新会话，权限失败返回可见状态，草稿和附件仍属于原会话。 / Verify those actions through existing entry points, including delayed completion after navigation, denial feedback, and session-owned drafts.
- [ ] 在 Chat 输入框复用已授权的动作。把 Markdown 的现有导出逻辑保持为一个实现，`chat.clear` 使用当前会话键并等 Core 回读。清理因替换而失去调用方的样式或分支。 / Reuse the authorized actions, one export implementation, and Core readback for clear. Remove superseded code.
- [ ] 跑 `just panel-tsx-test`，再用 `nsh test --target macos` 和 `--target web` 执行适配的重点回归。捕获固定视口、主题、宽窄布局及菜单截图。用相同夹具测基线与候选的菜单开启和输入更新，报告样本数、中位数、尾部值、RPC 次数和改动源码量。 / Run the Panel suite, exercise focused native and Web paths, capture comparable screenshots, and measure both revisions using the same fixture. Record sample count, median and tail, request count, and source deltas.
- [ ] 校对 `FEATURE_LOCATOR.md` §6.12.1 与相关参考，填入实际功能、验证和剩余阶段，获得独立分支审阅后提交。 / Update the locator and reference docs with evidence and remaining scope. Get an independent branch review and commit.
