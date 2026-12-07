# NSH Panel 统一界面实施计划 / Unified NSH Panel Implementation Plan

> **实施工作流 / Execution workflow**  Use `superpowers:subagent-driven-development` for separable implementation and independent review. Keep integration and cross-module changes in the main session. Track each check with `- [ ]`.

**目标 / Goal**  让聊天、设置、项目和其余页签继承同一套 NSH 控件，沿历史路径恢复已确认的功能。 / Share an NSH control system across the workbench and restore verified historical workflows.

**架构 / Architecture**  Rust 投影保存的主题，NSH 负责布局与交互，Core 通过现有 Capability 返回数据与授权。每个工作流使用现有模块生命周期。 / Rust projects saved preferences, NSH owns layout and interaction, and Core supplies authorization and data through existing capabilities. Reuse current module lifetimes.

**技术 / Stack**  NSH 0.8.0, TypeScript/TSX, Rust, Node.js, macOS, Chromium.

**设计 / Spec**  [统一界面与历史工作流 / Unified workbench and historical workflows](../specs/2026-12-07-nsh-panel-unified-workflows-design.md)

## 全局约束 / Global constraints

- `4cc118298a232ae0f442c85806f3aec70f9b0106` 定位历史，`afe3b2f12b` 对比现役。 / Use the pre-Capability commit for history and the branch point for measurements.
- 在 `panel/nsh-design-round-two` 工作树提交。Rust Core 继续裁决授权及写入。 / Commit on the isolated branch and keep authorization and writes in Core.
- 主题、系统字号、语言、密度、圆角、材质沿用保存值。Web 和桌面使用同一 TSX。 / Preserve stored theme, system scale, language, density, radius and material on the shared TSX.
- Overview 保留当前活动摘要。 / Keep the current Overview activity summary.

## 重点回归 / Review focus

- 触控密度和最大字号。焦点清楚，操作名完整，目标可触达。 / Keep focus, full labels and usable hit areas with touch density and largest text.
- 缩放并切换详情。把手支持键盘，焦点和返回目标留在当前操作。 / Keep keyboard resizing and the focus and return target during pane changes.
- 关闭后立即重开用量明细，或于液面动画中开启减少动态效果。旧请求和动画不能覆盖现况。 / Reopening the breakdown or enabling reduced motion mid-wave must yield the current request and settled surface.
- 项目快速切换、成员撤销及重连。旧房间结果无法打开新房间或提交新会话。 / Rapid project switches, revocation and reconnect must not let an old room result open or submit to a new room.
- 团队、记忆与 Agent 路径的可见性。恢复导航时仍按当前作用域取数。 / Restored Team, Memory and Agent paths still read the active scope.

## Task 1. 固定基线与历史入口 / Pin baseline and entries

文件 / Files `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/NSH_PANEL_ROUND_TWO.md`, `qa/nsh_prefs/README.md`, `qa/nsh_s2_shell/README.md`.

- [ ] 记录 `just panel-tsx-test` 的退出状态与测试数。生成 workspace 若将 `nsh-dev` 解析为 `0.8.1`，用 `cargo update --offline --manifest-path interfaces/panel/.nsh/rust/Cargo.toml -p nsh-dev@0.8.1 --precise 0.8.0` 只更新生成锁并重跑。 / Record test counts and retry with a compatible generated lock if NSH resolves an incompatible dev crate.
- [ ] 以旧 `app.rs`、`appearance.rs` 和组件入口核对 Teams、Memory、Agents、Projects 和 Chat。记录可复用方法、缺口和现行回放。 / Map historical routes to current capabilities and replays, with unknowns marked for replay.
- [ ] 打包并保留可用于同机重放的工作树起点，记录环境和夹具。 / Preserve baseline packages, environment and fixtures for paired replays.

## Task 2. 统一交互原语与窗格 / Share controls and panes

文件 / Files `interfaces/panel/shell/panelLook.tsx`, `interfaces/panel/shell/PanelChrome.tsx`, `interfaces/panel/shell/SettingsControls.tsx`, `interfaces/panel/shell/SettingsSelect.tsx`, `interfaces/panel/shell/WorkspacePane.tsx`, `interfaces/panel/shell/ChatSidebar.tsx`, `interfaces/panel/shell/Sidebar.tsx`, `shared/ui_logic/src/prefs/appearance.rs`, `interfaces/panel/App.test.tsx`.

- [ ] 在 `panelLook.tsx` 统一 `PanelAction`（`Button` 属性与 `tone?: "primary" | "neutral" | "quiet" | "danger"`）、`PanelInput`（`Input` 属性）和通用选项样式。复用 `PANEL_FIELD`、`PANEL_CONTROL` 与主题令牌。兼容设置控件的调用入口，迁移后的同义样式删除。 / Share the named primitives and choice styles, reusing the current tokens and settings entry points.
- [ ] `PanelHeader`、`PanelTabs` 和 `NavigationRow` 保留可访问名称，近邻的图标和选中状态从同一角色派生。把手使用 NSH `handleThumbClass`，沿用现有键盘调整。 / Connect navigation roles, labelled controls and the native resize grip.
- [ ] 在小屏/最大字号、菜单展开、输入禁用和确认取消的回放验证焦点、语义、输入数据。保留现有 NSH 和 Web 测试。 / Exercise compact and large type, keyboard focus, disabled fields, menu state and confirm/cancel behavior.

## Task 3. 光学聊天与弹簧 / Optical chat and springs

文件 / Files `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/{ContextVial,ContextSheet,ThoughtReader}.tsx`, `interfaces/panel/modules/chat/vialSurface.test.ts`, `interfaces/panel/shell/panelLook.tsx`.

- [ ] 使用任务 2 的 `PanelAction`、`PanelInput` 和窗格角色完善聊天。沿用主题和 NSH 弹簧。补齐上下文明细的中英文标签及连续打开关闭时的状态。 / Apply shared controls and existing motion. Verify the breakdown language and rapid reopen state.
- [ ] 复用 `createVialSurface()` 与 `vialLevel`。验证 512,000、未知、零、超额、快速增减及减少动态效果。2 秒上限及卸载释放由回放或现有测试验证。 / Verify the real capacity cases, rapid level changes, reduced motion, two-second frame limit and disposal.
- [ ] 运行 `nsh test interfaces/panel --filter Context`、聊天动效回放与双宿主截图。 / Run focused context tests, the motion replay and screenshots on both hosts.

## Task 4. 恢复项目内嵌房间 / Restore the inline project room

文件 / Files `interfaces/panel/modules/{Projects,ProjectWorkspace,Chat}.tsx`, `interfaces/panel/shell/{Shell.tsx,sdk.ts}`, `interfaces/panel/App.test.tsx`.

- [ ] 用现有 `projects.room_session`、`chat.history` 和 `chat.send` 夹具写回归。断言选中项目子页时保留项目标题及同一 room key，从另一项目结束的请求不会替换当前房间。 / Exercise canonical room claims and stale responses while preserving the active project.
- [ ] 把现有聊天控制器作为项目内嵌子页使用。由 `Shell` 通过现有挂载规则提供有效的聊天 SDK，按选中项目和房间销毁。项目目录、工作区、成员、频道和返回路径沿用现役入口。 / Share the live Chat controller with a valid Shell-owned Chat SDK, scoped to the active project room.
- [ ] 运行 `nsh test interfaces/panel --filter project`，用同一项目的两个成员与一个域外账号回放认领、历史、发送、切回及授权撤销。 / Replay the room with authorized members and an out-of-scope account.

## Task 5. 推进其余入口 / Migrate other workbench entries

文件 / Files `interfaces/panel/modules/{Agents,Teams,TeamDetails,MemoryNebula,MemoryVault,ScheduledJobEditor,Overview}.tsx` 与审计定位的控件调用。 / Apply to control call sites confirmed by the entry audit.

- [ ] 按入口将字段、选择控件、说明、列表、确认对话和左右窗格迁移到任务 2。 / Migrate fields, choices, descriptions, rows, confirmation dialogs and panes to the shared roles.
- [ ] 逐项回放 Team 计划、工作器、任务与结果，Memory 图谱、来源与纠正，Agent 文件与技能。仅补上已证实的断点。 / Replay those historical paths and fix evidenced gaps using existing scoped methods.
- [ ] 验证窄屏返回、Web 书签、键盘、焦点、Core 回读和取消不写入。清理被替换的局部样式。 / Check compact return, bookmarks, keyboard, focus, Core readback and cancelled writes, then remove replaced styles.

## Task 6. 实机对比及参考索引 / Replay, measure and update references

文件 / Files `docs/reference/{FEATURE_LOCATOR,NSH_PANEL_ROUND_TWO,DESKTOP_SHELL}.md` 与变更涉及的参考页。 / Update affected reference pages.

- [ ] 运行 `just panel-tsx-test panel-tsx-bundle panel-tsx-web` 和变更所涉 Core 定向测试。用双宿主回放源测量外观、键盘、语言、焦点、空间过渡和活跃状态。 / Run shared tests and packages, focused Core tests and both hosts' visual and interaction replays.
- [ ] 用相同 Core、Chromium 与 100/1,000 会话夹具比较 p50、p95、超时数、包体积、源码行数与可复测的帧指标。 / Use pinned inputs and compare timing, failures, package bytes, source lines and repeatable frame measurements.
- [ ] 校对功能索引、参考链接和验收数字。独立复核分支差异，按纵切提交，记录最终提交与未验证的平台。 / Check the feature locator, links and measured numbers, review the branch independently and record the commits and outstanding platform evidence.
