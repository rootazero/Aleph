# Aleph NSH Panel Round Two Implementation Plan / Aleph NSH Panel 第二轮实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> 执行者按任务推进。独立交付物、专门验证和独立审阅使用子代理，主代理负责共享契约、集成与提交。

**Goal**　让桌面与 Gateway Web 共用一套可键盘操作的 NSH 工作台，恢复历史用户工作流并实测两种宿主。 / Deliver one keyboard-operable NSH workbench for desktop and Gateway Web, restore historical workflows, and verify both hosts.

**Architecture**　Rust Core 持有状态、授权和能力生命周期。共享 `Shell` 与 `panelLook` 提供布局和外观，模块沿用 `PanelSdk`。 / Rust Core owns state, authorization, and Capability lifecycles. The shared `Shell` and `panelLook` provide layout and appearance. Modules use `PanelSdk`.

**Tech Stack**　NSH TSX、Signals、QuickJS、Rust、Gateway Web、`nsh/test`、Node test runner。

**Spec**　[已确认设计 / Approved design](../specs/2026-12-06-nsh-panel-round-two-design.md)

## 全局约束 / Global constraints

- 工作目录为 `.worktrees/panel-nsh-round-two`，基线为 `673504549d`。历史源码只通过 Git 读取，基点为 `4cc118298a232ae0f442c85806f3aec70f9b0106`。 / Work in `.worktrees/panel-nsh-round-two` from `673504549d`. Read the historical source at `4cc118298a232ae0f442c85806f3aec70f9b0106` through Git.
- 沿用现有 NSH 和 Core 契约。会影响授权或 Capability 生命周期的具体改动须单独确认。 / Use the current NSH and Core contracts. Confirm any specific change to authorization or Capability lifecycles separately.
- 视觉验收覆盖 1440、1024、768、390 宽度，深浅色、玻璃材质、中英双语和减少动态效果。 / Check 1440, 1024, 768, and 390 widths, light and dark colors, glass material, both locales, and reduced motion.
- 用 `just panel-tsx-test` 作为每个实现批次的门槛。任务内的测试名用于新增回归或扩展已有同类测试。验证后按任务提交。 / Run `just panel-tsx-test` for each implementation batch. The named checks can extend existing tests covering the same behavior. Commit each verified task.

## 回归审阅重点 / Review focus

| 丢失数据或交互的条件 / Failure case | 对应测试 / Owning check |
| --- | --- |
| 旧版偏好缺少材质字段，重启后仍保留模式、字号与语言。 / A previous record without material retains mode, font scale, and locale across restart. | 2 · `persists legacy appearance across reload` |
| 项目会话流式输出期间切页，项目入口仍可返回，旧页面回包不覆盖新房间。 / Navigating during a project stream retains the return path. Old replies cannot overwrite the next room. | 3 · `keeps project return during a streamed room switch` |
| 禁用 Agents 后从历史记录打开直达链接，页面应回退并保持其他模块可访问。 / Restoring an agent bookmark with Agents disabled falls back and leaves other modules usable. | 4 · `restores an agent bookmark only with an active module` |
| 切换团队或断线时，仍在途的任务操作不能覆盖当前团队。 / A pending task action cannot overwrite a new board after a team switch or disconnect. | 5 · `ignores a task reply after leaving the team` |
| 翻页后切换 Agent 或记录类型，导出只包含当前范围。51 条不会写出部分文件。 / After paging and switching agent or record type, export contains the active scope only. At 51 records it writes no partial file. | 6 · `exports only the selected Vault scope` |

## 1. 建立工作流清单和可重复基线 / Inventory workflows and establish the baseline

**Files**　历史 `interfaces/webchat/src/app.rs` 的 `MainContent`、`DashboardRouter`、`SettingsRouter` 及其桌面和手机子组件。现行 `interfaces/panel/shell/Shell.tsx`、`interfaces/panel/shell/sdk.ts`、`interfaces/panel/modules/`、`docs/reference/FEATURE_LOCATOR.md`。证据写到 worktree 的 `graphify-out/round-two/`。

| 历史入口 / Historical entry | 当前入口核对 / Current entry to check | 通过条件 / Observable outcome |
| --- | --- | --- |
| `ChatView`、`PhoneChat` | `Chat.tsx`、会话导航 / session navigation | 创建、历史回读、发送、流式输出、取消、搜索、模型和会话切换。 / Create, restore, send, stream, cancel, search, and switch model and session. |
| `DashboardRouter`、`PhoneDashboard` | `Overview.tsx` 及 Dashboard sections | 健康、任务、日志、追踪和用量展示真实数据。 / Health, tasks, logs, trace, and usage show real data. |
| `CronView`、`TasksView` | `ScheduledJobs.tsx`、任务子页 / task sections | 创建、编辑、暂停、恢复、历史、趋势和唤醒回读。 / Create, edit, pause, resume, and read history, trends, and wakeups. |
| `RuntimesView` | `Runtimes.tsx` | 检测、刷新及安装反馈跟随 Core 状态。 / Discovery, refresh, and install feedback follow Core state. |
| `AgentsRouter`、`PhoneAgents` | `Agents.tsx` | 详情和子页可直达，文件与配置操作回读。 / Open detail and subpage bookmarks and read back file and configuration changes. |
| `TeamsView`、`PhoneTeams` | `Teams.tsx`、`TeamDetails.tsx` | 筛选、创建、拖动、操作、审批和事件回读。 / Filter, create, drag, act, approve, and read back events. |
| `MemoryHub`、`PhoneMemory`、`MemoryVaultRedirect` | `MemoryNebula.tsx`、`MemoryVault.tsx`、`MemoryDiagnostics.tsx` | 浏览、搜索、范围、多选、导出、删除、图谱和纠错。 / Browse, search, scope, select, export, delete, inspect graph and corrections. |
| `ProjectsView` 与项目房间 / project rooms | `Projects.tsx`、`ProjectWorkspace.tsx`、`Chat.tsx` | 项目选择、房间往返、成员、设置、渠道、记忆和看板。 / Select projects, enter and return from rooms, and use members, settings, channels, memory, and board. |
| `TerminalView`、手机入口 / phone entry | `Terminal.tsx` | 可用运行时可打开终端并调整尺寸，关闭时结束相应订阅。 / Open and resize terminal on a supported runtime. Closing ends its subscription. |
| `ExtensionsView`、`PhoneExtensions` | `Extensions.tsx` 与 Settings 对应入口 / corresponding Settings entries | 发现、启用、禁用及错误反馈来自当前 Capability。 / Discovery, activation, deactivation, and errors follow the current Capability. |
| `PhoneMore`、通知入口 / notification entry | 模块菜单与 `PhoneAlerts.tsx` / module menu and `PhoneAlerts.tsx` | 返回、跳转、未读和清空效果可观察。 / Back, navigation, unread, and clearing have visible results. |
| `SettingsRouter`、手机独立页及包装页 / phone native and wrapped screens | `Settings.tsx`、`SettingsAppearance.tsx`、相关子页 / related screens | 逐项映射历史 section，改动由对应入口回读。 / Map each historical section and read back changes through its current entry. |

- [ ] 从历史组件细化上表，每个用户操作记录历史位置、现行入口、请求参数、授权所有者、可观察结果、测试或驱动命令及状态。Settings 从 `app.rs` 枚举全部桌面和手机分支。将合并入口按结果映射。 / Expand the table to one row per user action with historical source, current entry, request shape, authorization owner, visible result, replay command, and status. Include every desktop and phone Settings branch in `app.rs`. Map merged entry points by outcome.
- [x] 归档 `just panel-tsx-test`，基线通过 369 项 NSH 测试、52 项 Web 宿主测试及 `nsh check`。用 `just panel-tsx-bundle panel-tsx-web` 和 `nsh 0.8.0 (9a8afff)` 打包。`out-bundle` 共 13,592,961 字节，`out-web/Aleph Panel` 共 22,249,665 字节。字节数为目录内文件长度之和。 / Archive the passing baseline and package both targets. Sum the file lengths inside each output directory for the byte totals.
- [ ] 从基线源码构建隔离 Gateway 和 NSH Shell，按 QA 配方跑 100 与 1,000 条会话。每个宿主分别保存冷启动、切页、过滤和打开上下文的原始样本及重复运行波动。记录应用、Core、宿主、夹具版本和宽度。 / Build the isolated Gateway and NSH shell from baseline source. Save raw samples and run-to-run variability at 100 and 1,000 sessions per host for cold start, navigation, filter, and context open. Record app, Core, host, fixture versions, and widths. [Appearance benchmark](../../../qa/nsh_prefs/README.md) · [Shell QA](../../../qa/nsh_s2_shell/README.md) · [Chat QA](../../../qa/nsh_s3_chat/README.md)

## 2. 统一外壳、主题和窗格 / Unify shell, appearance, and panes

**Files**　`interfaces/panel/shell/panelLook.tsx`、`interfaces/panel/shell/Shell.tsx`、`interfaces/panel/shell/SettingsAppearance.tsx`、`interfaces/panel/shell/prefs.ts`、`shared/ui_logic/src/prefs/appearance.rs`、`interfaces/panel/App.test.tsx`。

**Interfaces**　`applyPrefs(prefs: Prefs): Promise<{ fontScale: "applied" | "unsupported" }>` 将 `theme_tokens(&Appearance)` 输出应用到 NSH。`PanelWorkspace`、`PanelTabs`、`PanelOverlaySurface` 保留现有调用接口。 / `applyPrefs` applies the Rust token projection to NSH. Existing shared component interfaces remain valid.

- [ ] 在 `App.test.tsx` 扩展偏好与窄窗测试。`persists legacy appearance across reload` 断言旧记录的字号、主题、语言回读。窄窗先选择详情，按返回后检查列表选中与键盘焦点。切页期间确认稳定模块入口。 / Extend appearance and narrow-window tests with legacy readback, list selection and focus restoration, and stable module navigation.
- [ ] 用 `just panel-tsx-test` 复现缺少共享行为的断言。 / Reproduce the missing behavior with the suite.
- [ ] 由 `panelLook.tsx` 管理所有工作区标题、分隔线、焦点、窗格与浮层样式。先复用令牌，再为未覆盖角色补同一 Rust 投影。`Shell` 挂载稳定导航，模块拥有详情与卸载清理。用现有宽度响应和减少动态效果机制。 / Give `panelLook.tsx` shared workspace, divider, focus, pane, and overlay styling. Reuse tokens before extending the Rust projection. Keep navigation in `Shell` and detail and cleanup with each module. Use the existing responsive and reduced-motion paths.
- [ ] 复跑测试，打开两种宿主，实测模式、材质、字号、圆角、密度、语言、键盘和回读。清理失去调用点的局部规则，提交 `refactor(panel): unify workbench layout and appearance`。 / Re-run tests and exercise both hosts. Remove superseded styles and commit.

## 3. 整合聊天、用量和项目房间 / Integrate Chat, context usage, and project rooms

**Files**　`interfaces/panel/modules/Chat.tsx`、`interfaces/panel/modules/chat/ContextVial.tsx`、`interfaces/panel/modules/chat/vialLevel.ts`、`interfaces/panel/modules/chat/vialSurface.ts`、`interfaces/panel/modules/Projects.tsx`、`interfaces/panel/modules/ProjectWorkspace.tsx`、`interfaces/panel/App.test.tsx`。

**Interfaces**　`ContextVial` 接收实际占用 `[0, 1] | null` 的 `level: () => number | null`，增加 `colors: () => { liquidTop: string; liquidBottom: string; glass: string }` 以传入有效主题。`context.breakdown` 继续提供实际用量。 / `ContextVial` receives the measured level and a live palette from the current theme. Usage continues to come from `context.breakdown`.

- [ ] 扩展 `vialLevel.test.ts` 与 `App.test.tsx`。验证 512,000 容量下零用量、128,000 用量、未知、超容量和历史回读。扩展 `keeps project return during a streamed room switch`，检查旧回包与返回选中项目。 / Cover zero, 128,000 of 512,000, unknown, over capacity, and historical readback. Assert that stale room replies are ignored and back returns to the selected project.
- [ ] 运行测试复现缺口。保留用量投影、16 点波面和减少动态效果的静止路径。从现行主题取玻璃与液面色，沿用阻尼弹簧和清理逻辑。将聊天输入区、上下文详情与项目工作区接入任务 2 的共有样式。 / Run the suite to reproduce the gaps. Retain measured usage, the 16-point surface, and the still reduced-motion path. Apply theme colors and the existing spring and cleanup. Migrate the composer, context detail, and project workspace to the shared styles.
- [ ] 复跑测试，用同一 Chat 夹具验证动效、上下文明细、思考阅读器切语言和取消、项目房间往返。记录两种宿主开启和关闭动效的帧与闲置更新。提交 `feat(panel): integrate themed chat and project rooms`。 / Verify motion, breakdown, thought-reader locale and cancellation, and room round-trip in both hosts. Record frame timing and idle updates. Commit the batch.

## 4. 恢复 Agent 详情链接和 Overview 趋势 / Restore agent detail links and Overview trends

**Files**　`interfaces/panel/modules/Agents.tsx`、`interfaces/panel/shell/sdk.ts`、`interfaces/panel/shell/Shell.tsx`、`interfaces/panel/web/host.js`、`interfaces/panel/web/host.test.mjs`、`interfaces/panel/modules/Overview.tsx`、`interfaces/panel/modules/ScheduledJobs.tsx`、`interfaces/panel/App.test.tsx`。

**Interfaces**　`PanelRoute` 的 Agents 分支接收 `{ module: "aleph:agents"; agent: string; tab: AgentTab }`。`AgentTab` 复用 `Agents.tsx` 的用户可导航子页。Overview 与 Jobs 共用 `cron.list` 与 `cron.runs({ job_id, limit: 20 })` 的真实历史。 / Carry the validated agent ID and visible tab in `PanelRoute`. Overview and Jobs use the existing cron history operations.

- [ ] 扩展宿主路由和应用测试。`restores an agent bookmark only with an active module` 覆盖编码 ID、未知 ID 或子页、刷新、返回及 Capability 禁用。趋势测试给定有序成功、失败和空历史，检查图形按记录展示且空态无伪造值。 / Cover encoded IDs, missing IDs and tabs, refresh, back, disabled Capability, and chart output from ordered success, failure, and empty history.
- [ ] 运行测试复现缺口。通过 `Shell.tsx` 的 `readWebRoute` 和宿主的现有导航桥传递已验证的 Agents 路由。让 `Agents` 通过其现有 `open` 请求详情。Overview 复用任务历史形状，在模块卸载或切换授权范围后丢弃旧回包。 / Reproduce the gaps. Use the existing route bridge, `Agents.open`, and the existing cron history shape. Discard prior Overview replies after unmount or a change in authorization scope.
- [ ] 复跑测试，实测配对 Gateway 的直达链接、刷新与趋势回读。提交 `feat(panel): restore agent bookmarks and job trends`。 / Verify bookmarks, refresh, and trend readback against a paired Gateway, then commit.

## 5. 恢复 Teams 看板与合法操作 / Restore Teams board and legal actions

**Files**　`interfaces/panel/modules/Teams.tsx`、`interfaces/panel/modules/TeamDetails.tsx`、`interfaces/panel/modules/TeamTaskActivity.tsx`、`interfaces/panel/App.test.tsx`。权限与状态对照 `src/gateway/handlers/teams/tasks.rs`、`src/bin/aleph-server/commands/start/builder/handlers/agents.rs` 和历史 `interfaces/webchat/src/platform/wide/views/teams/components/lifecycle.rs`。

- [ ] 根据历史状态矩阵补指定状态、搜索和操作断言，覆盖 Start、Complete、Fail、Cancel、Pause、Resume、Skip、Retry、Approve、Reject。`ignores a task reply after leaving the team` 检查切团队与断线。另测拖拽确认、键盘等价操作和权限拒绝后状态回读。 / Pin the historical state matrix, search, actions, stale replies, drag confirmation, keyboard equivalents, and readback after denied operations.
- [ ] 运行测试复现缺口。由一个用户操作矩阵提供卡片和详情按钮，拖放复用相同的合法目标。Pause、Resume 和审批复用当前专用入口。在现行 Core 所有权范围内核对 `teams.update_task` 允许的转换和回包。UI 状态以确认的响应或事件回读为准。 / Reproduce the gaps. Share the action matrix across cards, inspector, and drop targets. Use dedicated pause, resume, and approval operations. Verify supported `teams.update_task` transitions and responses under the current Core authority. Render confirmed responses or event readback.
- [ ] 用测试及隔离 Core 执行筛选、状态转换、确认、拒绝、重载和重新连接。删除重复按钮分支，提交 `feat(panel): restore team board workflows`。 / Exercise filtering, transitions, confirmation, rejection, reload, and reconnect. Remove superseded branches and commit.

## 6. 恢复 Vault 跨页操作 / Restore cross-page Vault actions

**Files**　`interfaces/panel/modules/MemoryVault.tsx`、`interfaces/panel/modules/MemoryExport.tsx`、`interfaces/panel/modules/MemoryNebula.tsx`、`interfaces/panel/App.test.tsx`。历史 `interfaces/webchat/src/platform/wide/views/memory/{batch_bar,data}.rs` 提供选择、导出和确认契约。

- [ ] 在 `exports only the selected Vault scope` 中选择两页的条目，分别切换 Agent 和 `notes`、`raw`，检查恢复范围、Markdown 内容、50 条成功与 51 条不写文件。另测取消保存和删除失败后选择及记录状态。 / Test two pages of selections, per-agent and per-collection isolation, Markdown, 50 and 51 entries, canceled save, and selection and readback after failed deletion.
- [ ] 运行测试复现缺口。选择按 Agent 与 `Collection = "notes" | "raw"` 持有稳定 ID。复用现有分页与宿主保存入口，按历史格式输出所选范围。超出 50 条时保留选择并提示。删除后以 Core 响应校对选择和分页，纠错继续使用 `MemoryDiagnostics`。 / Reproduce the gaps. Scope stable IDs by agent and collection. Reuse pagination and the host save path. Keep selection and show a message above 50. Reconcile deletion with Core readback and reuse `MemoryDiagnostics`.
- [ ] 复跑测试，从桌面和 Gateway Web 验证导出的实际文件与删除回读。提交 `feat(panel): restore scoped vault batch actions`。 / Verify actual exported files and deletion readback on desktop and Web, then commit.

## 7. 完成其余页签和双宿主验收 / Finish remaining tabs and verify both hosts

**Files**　任务 1 清单定位的模块与对应已有测试。`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/DESKTOP_SHELL.md` 和当前 `SUBSYSTEM_ROUTING.md` 所指受影响文档。

- [ ] 按清单补齐 Jobs、Runtimes、Extensions、Terminal、Alerts、Settings 及 Dashboard 子页的缺口。每个可见缺口先扩展对应测试，再通过 NSH、Capability 或授权 RPC 接线，清理被替代实现。验证权限、失败与成功回读，按模块提交。 / Restore each remaining visible gap with a focused regression, current NSH and authorized operation, cleanup, and a verified module commit.
- [ ] 复跑 `just panel-tsx-test`。构建同一版本的原生 NSH Shell 和 Gateway Web。在真实宿主逐项执行任务 1 清单，归档界面、Core 回读和失败场景。 / Run the full suite and build both hosts from the same revision. Execute the inventory on both hosts and archive screenshots, readback, and failure scenarios.
- [ ] 沿用基线的机器、Core、宿主和夹具，记录候选样本。对比中位数、分位数、包字节数和源码行数。源码统计用 `git ls-files`，范围为 `interfaces/panel` 与 `shared/ui_logic/src/prefs/appearance.rs` 下的 `.ts`、`.tsx`、`.js`、`.mjs`、`.rs`，排除 `.test.`、`.d.ts` 和 `/tests/`，保留内联 Rust 测试。修复超出基线波动且可复现的关键路径退步。 / Compare raw measurements with the pinned baseline. Count tracked production source lines with the stated filters and include inline Rust tests. Resolve reproducible critical-path regressions outside baseline variability.
- [ ] 校对 locator 和受影响的双语参考文档，标出当前入口、操作契约及复跑命令。让独立审阅者检查整个分支，主代理处理问题并复跑验证。提交文档并报告提交、归档位置和尚未验证的任何项。 / Update the bilingual locator and affected references. Obtain an independent branch review, resolve findings, and re-run checks. Commit the documentation and report commits, evidence, and any unverified checks.
