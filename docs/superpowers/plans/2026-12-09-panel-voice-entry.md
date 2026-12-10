# 语音入口实施计划 / Voice Entry Implementation Plan

> **For agentic workers:** Follow superpowers:executing-plans for the implementation checklist below.

**目标 / Goal** 退役独立语音页，同时保留聊天内语音与现有设置。Retire the standalone Voice tab and retain in-chat voice and existing settings.

**架构 / Architecture** Core 在 `panel.capabilities.snapshot` 的连接级结果中返回 `voice_available`。Panel 在成功解析后将其映射为 `PanelView.voiceAvailable`。Core returns connection-specific `voice_available` in the existing snapshot. Panel exposes validated availability as `PanelView.voiceAvailable`.

**技术栈 / Tech stack** Rust Core, Rust Panel model and layout, NSH TSX.

**设计 / Spec** [语音入口 / Voice entry](../specs/2026-12-09-panel-voice-entry-design.md)

## 约束 / Global Constraints

- 使用独立 worktree。Use the isolated worktree.
- 保留原有 Core 可用条件、聊天内控件及设置入口。Keep the existing Core eligibility checks, in-chat controls, and settings entry.

## 验收场景 / Review Focus

- 支持实时语音的连接得到可用状态，未协商事件的连接得到不可用状态。Test both live event negotiation outcomes.
- 缺少可用字段或快照错误时，聊天语音入口默认隐藏。Default the button to hidden for missing availability or an invalid snapshot.
- 已保存的内置语音页从布局中清除，其他插件的布局槽位仍按既有逻辑恢复。Remove the built-in Voice key from stored layouts and preserve normal restoration for other slots.
- 能力变更可关闭正在打开的聊天语音面板。Cover capability withdrawal with an open composer popover.

## 任务 / Task

- [x] 修改现有 Gateway、Rust Panel 和 TSX 测试，覆盖快照字段、布局迁移和聊天语音入口。Update the existing tests in `src/gateway/server/connection/local_ipc/tests.rs`, `interfaces/panel/src/lib.rs`, `interfaces/panel/App.test.tsx`, and `interfaces/panel/modules/Voice.test.tsx`.
- [x] 在 `src/gateway/handlers/mod.rs` 发布布尔字段，并移除 `src/gateway/handlers/panel_capabilities.rs` 的语音标签页声明。Publish the boolean and remove the tab declaration.
- [x] 在 `interfaces/panel/src/lib.rs` 和 `shared/ui_logic/src/panel/layout.rs` 退役旧键并映射可用状态。在 `interfaces/panel/shell/{Shell.tsx,Sidebar.tsx,view.ts}` 移除导航并接入聊天。Retire the key, map availability, remove navigation, and wire the composers.
- [x] 运行 Panel 全量测试（644 项通过）、类型检查、Core IPC 用例与差异检查。Passed all 644 Panel tests, the Panel checker, the Core IPC regression, and the diff check.
