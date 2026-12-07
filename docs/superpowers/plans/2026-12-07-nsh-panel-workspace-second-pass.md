# NSH Panel Workspace Implementation Plan / NSH Panel 工作区实施计划

> **For agentic workers:** Use `superpowers:executing-plans` locally. Delegate independent audits and review under the operator’s task assignment rules. Steps use checkbox syntax. / 本地按 `superpowers:executing-plans` 执行，仅委派独立审查和验证。

**Goal / 目标** Restore historical workspace interactions and validate all current Chat integrations. / 恢复旧版右栏交互并验证现行 Chat 连线。

**Architecture / 架构** Share the frame and toggle across NSH callers. Chat owns conversation-scoped selection and visibility. Team and Terminal retain their existing data models. Rust Core owns authorization and business data. / 共用框架和按钮，Chat 持有会话级选中和可见性，团队和 Terminal 沿用现有数据模型，Core 管理授权和业务数据。

**Stack / 技术** NSH TSX, Rust Panel SDK, real Gateway Desktop IPC, paired Web, headless NSH. / NSH TSX、Rust Panel SDK、Desktop IPC、配对 Web、无头 NSH。

**Spec / 设计** [Second pass / 第二轮](../specs/2026-12-07-nsh-panel-workspace-second-pass-design.md)

## Global constraints / 全局约束

- Source historical behaviors from `4cc118298`; measure against `47ebd4f1b2`. Work in `restore/nsh-panel-workspace`. / 历史行为按 `4cc118298`，测量按 `47ebd4f1b2`，在隔离分支实施。
- Preserve Desktop IPC, Capability scopes, scoped events, and readable host errors. / 保留 Desktop IPC、Capability 作用域、事件可见性和宿主错误反馈。

## Review focus / 审阅重点

- Closing on a compact viewport returns focus after the main pane becomes visible. / 窄窗返回后主窗焦点可用。 (1)
- A session change between a request and its response cannot select or populate the old view. / 请求期间切换会话时旧结果不可回填。 (1–2)
- Revoked tabs, browser disconnect, and stale Design capture fall back or discard safely. / 授权撤销、浏览器断开和旧 Design 截图须安全处理。 (2)
- Replayed or unrelated events cannot reopen Canvas or count new artifacts. / 历史与其他会话事件不可打开白板或计数。 (2)
- Compact settings navigation and save errors preserve the form. / 紧凑设置导航、保存失败时保留表单。 (3)

## 1. Shared workspace affordance / 共享开合控件

Files / 文件 `interfaces/panel/shell/WorkspacePane.tsx`, `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/TeamConversation.tsx`, `interfaces/panel/shell/PanelRightWorkspace.tsx`, `interfaces/panel/App.test.tsx`.

- [ ] Add `Chat toggles the workspace and restores its selected view` to `App.test.tsx`. Assert `label:Open workspace` starts collapsed, opens the eligible view, closes, and reopens the last viewed Canvas or Files. Exercise the compact Back path and preserve existing per-feature labels. / 测试首次打开、折叠、恢复及窄窗返回。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Chat toggles the workspace'` and capture the missing entry point. / 记录基线失败。
- [ ] Define `WorkspaceToggle(props: { open: boolean; chinese: boolean; onPress: () => void; buttonRef?: (node: ViewRef) => void })` in the shared pane module. Keep visibility and selected view independent in Chat, clear them at scope reset, reuse `WorkspacePane` for compact, width and Escape handling, and use the same control in Team and Terminal. / 在共享模块统一按钮，Chat 独立维护开合及选择，跨作用域清除，团队与终端复用控件。
- [ ] Re-run the regression and workspace-specific tests. Confirm existing direct entry points stay usable. / 复跑回归和原有工作区测试。

## 2. Workspace integrations and events / 工作区连线与事件

Files / 文件 `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/{ConversationFiles,WorkspaceTray,BrowserWorkspace,DesignPreview,CanvasLibrary}.tsx`, `interfaces/panel/App.test.tsx`, `qa/nsh_s2_shell/{run.py,web-panel.cjs}` and the native Chat QA. Change the SDK or Core only when a verified gap requires it. / 仅经验证确有契约缺口时修改 SDK 或 Core。

- [ ] Extend the existing per-feature cases with close/reopen, availability changes, and session/connection switching. Assert the Canvas editor returns for the same scope, a browser tab cannot survive a connection switch, and stale Design captures cannot append drafts. / 加强各模块关闭重开与作用域切换测试。
- [ ] Trace predecessor `events.rs::auto_reveal_canvas` behavior and the current authorized event producers. Wire the artifact indicator and same-run Canvas dismissal only from verified live event inputs. Regression tests cover duplicates, history replay, scope mismatch and a newer run. / 追踪可授权事件并验证未读制品、重复事件、同运行收起与新运行。
- [ ] Verify attachment sending, byte-identical tray retrieval, browser rendering/input, live Design capture, and Canvas editing over the actual available Desktop IPC and Web test profiles. / 使用真实可用的桌面 IPC 与 Web 验证功能链路。
- [ ] Run focused regressions, `just panel-tsx-test`, and authorized native drivers. / 运行回归、完整 Panel 检查及授权真机驱动。

## 3. Tab, settings, and performance receipt / 页签、设置及性能回执

Files / 文件 `interfaces/panel/shell/{Shell,Settings,panelLook}.tsx`, `interfaces/panel/shell/settingsSections.ts`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`, `docs/superpowers/runs/2026-12-07-nsh-panel-workspace-second-pass.md`.

- [ ] Build a tab-by-tab and settings-page crosswalk from the historical Router, current registry, and previous receipt. Add targeted checks for confirmed interaction or data gaps and correct them through existing shared components and Core operations. / 对照逐 Tab 和逐设置页，仅补齐有证据的功能或连线缺口。
- [ ] Use the same fixture and package configuration for the current baseline and candidate. Run `ALEPH_WORKSPACE_BENCHMARK=1` with the existing `--web-only --chat-attachments --conversation-files` driver, record dataset, p50/p95, RPC counts and consistent production line and package byte counts. / 同条件复跑性能及体积，记录样本与口径。
- [ ] Update the active locator and desktop reference, link test evidence, check the diff for obsolete callers, request independent final review, and commit the verified series to the worktree branch. / 更新功能定位、原生桌面参考与测试回执，独立审阅并在分支提交。
