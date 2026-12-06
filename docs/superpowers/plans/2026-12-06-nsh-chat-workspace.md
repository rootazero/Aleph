# NSH Panel 工作区与界面恢复实施计划 / NSH Panel workspace and interface restoration implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** 让操作者在 NSH Chat 中一边继续对话，一边处理会话文件、画布、浏览器、Design 预览、任务和审批，并恢复经历史比对确认的其他页签与设置行为。 / Keep Chat available alongside its workspace and restore verified historical tab and settings workflows.

**Architecture** 扩展现有 `Shell` 和 `panelLook`。Chat 提供会话相关视图，Rust Core 提供状态、权限和 Capability 契约。按共享外壳、工作区功能、历史设置核对三组交付，各组有自己的回归检查与提交。 / Extend `Shell` and `panelLook`. Chat supplies scoped views. Rust Core supplies state, permissions, and Capability contracts. Deliver shared chrome, workspace functionality, and settings parity in independently verifiable commits.

**Tech Stack** NSH 0.8.0 TSX, Rust Core and `shared-ui-logic`, Gateway Protocol v1, headless NSH, packaged Web and available native desktop hosts.

**Spec** [Approved restoration design](../specs/2026-12-06-nsh-chat-workspace-design.md)

## 全局约束 / Global constraints

- Product work stays in `.worktrees/nsh-chat-workspace`, on `restore/nsh-chat-workspace`. Historical UI baseline `4cc118298a232ae0f442c85806f3aec70f9b0106`, measurement baseline `97035deee`.
- 从现有组件、契约与测试接起。Core 裁定状态和授权。现有浏览器、Design Native Local 门槛、动态页签投影继续使用原来的协议入口。 / Start from existing components, contracts, and tests. Core decides state and authorization. Use current protocol entry points for native browser and Design gates and dynamic tab projection.
- 中文和英文 UI 文案成对。旧偏好有效字段无损读回。保留书签、恢复会话路径及平台现有的后退操作。 / Supply Chinese and English strings. Preserve valid older preferences, bookmarks, conversation resume, and supported host back navigation.
- 使用最小范围的确定性测试复现错误。只有证明当前契约缺失时才补 Core 操作。 / Reproduce failures with focused deterministic tests. Extend Core only after confirming a missing contract.

## 审阅重点 / Review focus

| 条件 / Condition | 验收 / Acceptance |
| --- | --- |
| 抽屉切换到并排，再切回 / Compact to wide and back | 主列仍是同一会话。画布视口、撤销与草稿保留。验证宽度夹紧与焦点返回。 / Preserve conversation, canvas viewport, undo and draft. Verify bounds and focus. Task 1–2. |
| 会话切换过程中 RPC 迟到 / RPC settles after a scope change | 不把旧文件或裁剪结果放进新会话。关闭旧 Viewer 一次。 / Old files and crops stay in their original scope. Release the prior viewer once. Tasks 1–2. |
| Provider 翻代或握手能力消失 / Provider generation or negotiated capability changes | 隐藏时不发送输入。恢复时对照新一代标签页，拒绝旧画面。 / Pause input when hidden. Reconcile current tab generation on return and discard stale frames. Task 2. |
| 旧偏好或极窄内容区 / Legacy prefs or very narrow content region | 有效旧宽度仅导入一次。无效宽度按默认处理。窄屏保留可返回的操作路径。 / Import a valid legacy size once. Use defaults for invalid data. Keep compact navigation reversible. Task 1. |
| 设置写入等待期间切换主体 / Principal changes while saving settings | 原请求或迟到回执无法覆盖当前可见主体的读值。 / Pending writes and late receipts cannot replace the current principal's values. Task 4. |

## Task 1. 共享分栏及 Chat 文件入口 / Shared pane and Chat files

**Files** `interfaces/panel/shell/panelLook.tsx` for shared chrome, `interfaces/panel/shell/WorkspacePane.tsx` for geometry and navigation, `interfaces/panel/shell/Shell.tsx` and `interfaces/panel/modules/Chat.tsx` for wiring, `interfaces/panel/shell/prefs.ts`, `interfaces/panel/src/lib.rs`, `shared/ui_logic/src/prefs/mod.rs` for persistence, `interfaces/panel/App.test.tsx` for integration.

**Interfaces** `WorkspacePane(props: { open: boolean; preferredWidth: number | null; onCommitWidth: (width: number | null) => void; title: string; close: () => void; main: JSX.Element; children: JSX.Element }): JSX.Element` owns presentation and exposes a measured content region. `PanelModel.setWorkspaceWidth(stored: String, width: Option<u32>) -> String` applies a serialized prefs edit like the existing diff-view action. TSX reads `Prefs.workspaceWidth: number | null`. Chat action selection remains in Chat.

- [ ] Extend the existing Chat files integration test to assert the open workspace and wide transcript/composer coexist, a selected file can be previewed, focus returns on close, and a delayed response after session switch never renders. Run `nsh test interfaces/panel/App.test.tsx --filter 'conversation file previews render Markdown'` and confirm the old replacement behavior fails the coexistence assertion.
- [ ] Implement the workspace frame using NSH measured bounds, existing pane/header tokens, and a resizable control with pointer and key operations. Start from the historical 280 px wide limit and reserve at least 320 px for Chat. Switch to compact when these widths and the separator cannot fit. Use one render owner across modes and close behavior that restores the preceding focus target. Add large, narrow, and legacy-pref cases with assertions for widths, reset, focus, and the availability of old field values after storage round-trip.
- [ ] Wire `Shell`'s existing prefs update pipeline to `PanelModel.setWorkspaceWidth`; project it to `Chat`. Device-local width persists only on resize commit and reset. Import the same-origin `aleph.panel.workspace_w` once through the existing browser migration, which consults legacy storage only when the versioned prefs record is absent.
- [ ] Wire `ConversationFiles` under the shared workspace so workspace visibility no longer controls transcript, context summary, approval and composer visibility. Keep the existing bookmark/session handoff and use existing `PanelTabs` affordances. Remove the old file mode branch after verifying callers.
- [ ] Run `cargo test -p shared-ui-logic prefs`, `nsh check interfaces/panel`, the focused NSH test and wide/compact browser probes. Commit with `feat(panel): open conversation files in the shared workspace`.

## Task 2. 画布、浏览器与 Design / Canvas, Browser, and Design

**Files** `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/CanvasLibrary.tsx`, `interfaces/panel/modules/chat/CanvasEditor.tsx` if state/lifecycle changes are required, `interfaces/panel/modules/chat/BrowserWorkspace.tsx`, `interfaces/panel/modules/chat/DesignPreview.tsx`, `interfaces/panel/App.test.tsx`, existing Canvas and Desktop browser QA.

**Interfaces** Consume `WorkspacePane` and `PanelTabs`. Chat uses an explicit `ChatWorkspaceView` union with stable keys `files`, `canvas`, `browser`, `design`, `activity`, `tray`, and `approvals`. `canvasRoute` remains the existing typed link from `Shell` to Chat. Canvas stays mounted within its authorized scope after first activation. Browser and Design use conditional mounts and their existing cleanup.

- [ ] Extend Canvas deep-link and editing tests to assert the same selected document and editor state after a tab change, collapse, and width transition. Mount one CanvasLibrary on demand, preserving its owner across view changes. Reconcile a different incoming link explicitly. Dispose editor state upon authorization or principal change. Preserve Canvas attachment submission and revision conflict messages.
- [ ] Extend browser and Design tests to assert the pane affordances require the existing negotiated flags, hiding ends polling or closes the Viewer, and late replies after mount replacement stay out of the new view. Preserve browser tab identities and generation, and Design frozen-frame capture into only the original draft. Remove the old whole-chat Browser and Canvas branches and duplicate toggles replaced by tabs.
- [ ] Run the focused `App.test.tsx` Canvas, Browser, and Design cases, `qa/nsh_s2_shell/canvas_loopback.py`, and `qa/nsh_desktop_browser.py` on supported environments. Verify repeated opens yield one owner and one active resource stream. Commit with `feat(panel): restore scoped workspace views`.

## Task 3. 任务、代理、审批及托盘 / Tasks, agents, approvals, and tray

**Files** `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/Activity.tsx`, `interfaces/panel/modules/TeamTaskActivity.tsx`, `interfaces/panel/modules/chat/ExecutionApprovals.tsx`, `interfaces/panel/modules/chat/ConversationFiles.tsx`, `interfaces/panel/App.test.tsx`. Use existing Core handlers and shared protocol. Add a scoped tray module only if no existing handler provides an equivalent contract.

**Interfaces** `Activity`, `ExecutionApprovalList`, and artifact list use current session-scoped state. A tray item enters the composer through its existing typed draft attachment list. Tray operations preserve source scope and use Core-negotiated availability for any new shared data contract.

- [ ] Add assertions to the existing Chat activity and approval tests for workbench projection, enabled decisions, and clearing on scope change. Compose existing plan, child, team task, deliverables, tool detail, and approval presentations, preserving entry links and unread/approval cues. Avoid duplicate subscriptions when central cues and the visible pane share state.
- [ ] Compare the three sources known from `interfaces/webchat/src/components/right_pane/tray/mod.rs` at `4cc118298` to current pick/attachment/artifact APIs. Record approved actor, exact source type, byte limits, lifetime and ownership. Reuse existing bytes or refs and pick/send handlers. If a source cannot be represented, keep the extension local to the proved gap, with authorization checked again on reuse and principal isolation tested on pin, list, retrieve, and remove. Verify denied/oversized sources never populate a draft.
- [ ] Run focused tests for current approval, task and tool-state rollup, and each pin source. Run actual Web or Native Core QA for attachment restore and session-scope transitions. Commit with `feat(panel): restore workspace activity and file tray` when those flows pass.

## Task 4. 历史设置与其他页签 / Historical settings and other tabs

**Files** `interfaces/panel/shell/settingsSections.ts`, `interfaces/panel/shell/Shell.tsx`, current settings owners under `interfaces/panel/shell/` and `interfaces/panel/modules/`, `interfaces/panel/App.test.tsx`. Record the route and field crosswalk in `docs/reference/DESKTOP_SHELL.md` or the domain reference to which it belongs.

**Interfaces** `SETTINGS_GROUPS` remains the shared navigation source. Existing Gateway config and Capability settings APIs remain the mutation points. Use the shared pane and navigation controls from Task 1 for any active pane in each tab.

- [ ] Enumerate the historical settings and tab router/source from `git ls-tree -r --name-only 4cc118298 interfaces/webchat`. On each row, record old source/field, current route and Capability or Core contract, platform availability, read/write/readback evidence, and unresolved gap. Cover all groups listed in the specification, including historical hotkeys, session history, and provider modalities.
- [ ] Extend existing settings tests for each observed behavior gap before changing the owner. Verify readback with saved values, preservation of neighboring fields, unavailable-state UI, reconnect, and navigation parity. For a scoped write, assert an old subject's receipt cannot update the new subject. Restore shared styling for left and right pane roles where the route inventory confirms inconsistent treatment.
- [ ] Run headless tests for affected owners and use existing Web settings bookmark and real-Gateway QA for groups with changed controls. Verify all current public and historical supported route entries. Commit bounded groups once their recorded rows pass.

## Task 5. 最终验收与参考文档 / Verification and reference documentation

**Files** `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_SHELL.md`, `docs/reference/{BROWSER_PROVIDER,CANVAS,DESIGN_WORKFLOW}.md` wherever behavior changed. Save raw local logs and baseline assets in ignored `graphify-out/baseline/` and implementation artifacts in the isolated worktree.

- [ ] Run `just panel-tsx-test`, `just panel-tsx-web`, and targeted Rust and real-host suites. Exercise cold load, scoped reconnect, wide/compact widths, keyboard/pointer resize, draft retention and unsupported Native features. Test Managed Design launch where its available macOS environment can be used. Record environment-specific scope and failures.
- [ ] Compare replay metrics using exact same Core and fixture revisions, host sizes, browser, warm-up, and runs. For workflows supported by both, report p50/p95 latency and relevant request count. Count tracked production `.ts/.tsx/.mjs` excluding tests and generated files with unchanged rules. Report raw and packaged sizes with units and measurement scope. Report new flows by scenario coverage and absolute metric. Preserve a disaggregated account of reruns and environmental exclusions.
- [ ] Update feature locator and affected reference entries against the final code. Review each historical gap row against evidence, confirm tracked changes stay in the isolated branch, run `git diff --check` and obtain an independent integration review. Commit evidence and docs.
