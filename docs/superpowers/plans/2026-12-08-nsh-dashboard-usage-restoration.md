# Dashboard Usage Implementation Plan / Dashboard 用量实施计划

> **For agentic workers:** Use superpowers:executing-plans for the dependent implementation steps. Reserve independent agents for evidence gathering and review. Steps use `- [ ]` for tracking. / 由主会话执行相互依赖的步骤，独立代理负责可并行的取证和审阅。

**Goal** 恢复 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的 Dashboard 用量页和导航。 / Restore the Dashboard Usage page and navigation from the historical baseline.

**Architecture** `Overview` owns Dashboard navigation. `UsageMetrics` renders the three sections and reads the existing Core methods through `PanelSdk`. / `Overview` 管理导航，`UsageMetrics` 通过 `PanelSdk` 使用现有 Core 读方法并呈现三区。

**Tech Stack** Shared NSH TSX, Rust Gateway, Desktop IPC and WebSocket. / 共享 NSH TSX、Rust Gateway、桌面 IPC 和 WebSocket。

**Spec** [Approved design / 已批准设计](../specs/2026-12-08-nsh-dashboard-usage-restoration-design.md)

## Global constraints / 全局约束

- Use `codex/nsh-dashboard-usage-parity` under `.worktrees/nsh-dashboard-usage-parity`. / 在指定隔离分支中完成。
- Keep existing Core data and authorization and the `/dashboard/usage` route. Reuse Panel navigation, select, headers, colors and controls. / 沿用 Core 数据和授权、现有路由和 Panel 通用元素。
- Keep English code comments and bilingual documents. Report measured results with their environment and sample size. / 代码注释用英文，文档双语，实测结果注明环境和样本。

## Review focus / 审阅重点

| Input / 输入 | Expected result / 预期结果 |
| --- | --- |
| Out-of-order team responses / 团队请求乱序 | Only the selected team's response can update the view. / 只显示已选团队的结果。 |
| Reconnect or unmount during a read / 读取时重连或离开 | Old reads and subscriptions lose their view. / 旧连接的读取和订阅失效。 |
| Denied lane metrics and working scoped reads / 通道权限不足 | Lanes show the error while run and team data render. / 通道显示错误，其余分区正常。 |
| Zero capacity, zero tokens, missing reserve / 零容量、零 Token、无预留 | Format finite readings and omit an absent reserve. Show zero composition and an empty state. / 数值有限，缺失预留不渲染，显示零占比和空态。 |
| Narrow screen, long Agent ID / 窄屏与长 ID | Preserve navigable layout and all seven Agent fields. / 保留可用导航和七个 Agent 字段。 |

## Task 1 · Baseline / 基线

- [x] Use `qa/nsh_panel_*`, `qa/nsh_prefs/`, and `nsh test` to establish fixture capabilities. Build the unmodified Panel with `just panel-tsx-bundle` and `just panel-tsx-web`. Keep any generated evidence outside tracked code. / 使用现有工具建设基线，产物放到未纳入版本控制的位置。
- [x] Record original section order, controls, each method's request count, and repeated open-to-data times with one fixed fixture. Repeat the same fixture and timer after implementation. Measure source lines from Git. / 记录原有顺序、控件、调用次数、同一数据的重复响应时间和源码行数。
- [x] Check the old snapshot's build entry and existing desktop binaries. Record which evidence can be reproduced from the historical checkout. / 确认历史界面的可复现证据。

## Task 2 · Restore Usage / 恢复用量

- [x] Extend the existing Usage tests in `interfaces/panel/App.test.tsx`. Verify lane → run → team order, lane fixtures at 70% and 90%, optional reserve, waiting/idle/queue values, team selection and Agent fields, permission and zero states. Exercise out-of-order team reads and late responses after leaving. / 在已有用量测试中补充真实入口回归，覆盖呈现和生命周期。
- [x] Update `interfaces/panel/modules/UsageMetrics.tsx`. Keep `UsageMetrics(props: { sdk: PanelSdk; chinese?: () => boolean })` and restore the historical fields with `PanelHeader`, `SettingsSelect` and Panel theme. Keep manual refresh and the session action. / 在现有组件签名及 RPC 契约内恢复历史字段和交互。
- [x] Update `interfaces/panel/modules/Overview.tsx` and the shared Sidebar connection badge. / 共用真实连接状态，校验宽屏选中态与窄屏返回。
- [x] Run Panel tests, type checks and package builds. Repeat the baseline, exercise native and Web, and verify compact navigation, long Agent IDs, team selection and queue links. / 运行测试、构建和同源复测，验证长 ID、选队和会话跳转。
- [x] Review changes for stale helpers, request races and duplicate UI. Commit product code and regression tests. / 审阅并提交界面及回归测试。

## Task 3 · Reference and evidence / 参考和证据

- [x] Update `docs/reference/FEATURE_LOCATOR.md` and the affected NSH Panel reference passage with the route, components, RPC authorization and reproducible checks. / 校订索引和相关参考段落。
- [x] Capture before/after evidence in a bilingual table. Include measured method counts, open-to-data time, source lines, route and renderer coverage, and blocked verifications. Check relative doc links and `git diff --check`. / 记录同条件前后实测及未能复现的验证。
- [x] Verify `git diff --check` and record the verification report on the isolated branch. / 在隔离分支完成差异检查和验收记录。
