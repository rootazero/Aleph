# NSH 概览恢复实施计划 / NSH Overview restoration implementation plan

> **For agentic workers:** Use superpowers:subagent-driven-development for isolated work or superpowers:executing-plans for work in the integration checkout. Steps use checkboxes.

执行结果、实际覆盖范围和对照测量见验收记录。 / See the verification record for the completed work, actual coverage, and comparative measurements. [验收记录 / Verification record](../runs/2026-12-06-nsh-overview-restoration-verification.md)

**Goal / 目标** Restore the seven historical Overview pages, their actions, and the compact menu in the shared NSH Panel. / 在共享 NSH Panel 恢复历史七页、操作和窄屏菜单。

**Architecture / 架构** Share a section registry and standard Panel chrome. Use Core for facts and authorization, the native Local service for owned-process lifecycle, and the existing SDK for transport binding. / 共用分区表及 Panel 框架。Core 提供数据和授权，原生 Local 服务管理所拥有的进程，现有 SDK 处理连接。

**Tech Stack / 技术栈** NSH TSX, Rust Core, Desktop IPC, Web v1, Chromium.

**Spec / 设计** [NSH Overview restoration design](../specs/2026-12-06-nsh-overview-restoration-design.md).

## Global constraints / 全局约束

- Recover behavior from `4cc118298`, starting with current revision `648f01541a`. Keep all worktrees under `.worktrees/` and commit to the restoration branch. / 从现役 `648f01541a` 恢复 `4cc118298` 的行为。工作树均在 `.worktrees/`，提交到恢复分支。
- Keep existing Capability admission, exact route aliases, extensions and task controls. / 保留现有 Capability 准入、精确书签、Extensions 及任务控件。

## Review focus / 审查重点

- Compact index versus explicit overview leaf, including Back and Forward. / 窄屏菜单与概览叶子页，含浏览器前进和后退。
- Member visibility and denied activity metrics. / 普通成员的可见范围及活动指标拒绝。
- Stale activity and dashboard rows across disconnect or identity replacement. / 断开或切换身份时的过期活动和首页数据。
- Verified owned process, repeated restart, reused listener, and status after disconnect. / 自有进程、重复重启、复用监听进程及断线后的状态。
- Active page requests only and failure distinguished from zero. / 只请求活动页面数据，区分请求失败与零。

## 1. Layout and route / 布局和路由

Files / 文件 `interfaces/panel/{modules/Overview.tsx,shell/Shell.tsx,shell/sdk.ts,web/host.js,web/host.test.mjs,App.test.tsx}`, `src/gateway/server/connection/web_v1{.rs,/tests.rs}`.

- [ ] Assert the Dashboard index route, Overview leaf, and retained aliases before implementing the route changes. / 先验证菜单、首页及现有别名。
- [ ] Add `dashboard` to the route section union and exact fragment as `#/dashboard`. Use the same ordered nav entries for both layout modes. Use `PanelWorkspace`, `PaneFrame`, and `NavigationRow` for chrome. / 增加 `dashboard` 片段和路由，复用分区定义及共享框架。
- [ ] Mount the selected page only. Make subpage back links use the compact menu. Preserve current alias entry and capability fallback. / 仅挂载所选页面，并保留别名和 Capability 回退。
- [ ] Run targeted NSH route tests and the Web host suite. / 运行 NSH 路由测试及 Web host 套件。

## 2. Home data and sections / 首页数据与子页

Files / 文件 `interfaces/panel/modules/{Overview,DashboardMetrics,MemoryExport,AgentTrace,Subagents,ScheduledJobs,SessionWakeups,Heartbeat,GatewayLogs,Runtimes,UsageMetrics}.tsx`, focused Panel tests.

- [ ] Reuse dashboard metrics and export. Add active tasks, latency, resources, service status, and bounded recent activity. Handle initial, missing, disconnect, and error states. / 复用指标与导出，恢复任务、延迟、资源、服务、活动及状态。
- [ ] Use `sdk.invoke("activity.stats")` for the instance metric. Render zero only from the successful response. Use scoped streams for task activity and admitted `presence.joined` and `presence.left` for connection events. / 读取实例级任务指标，使用授权事件。
- [ ] Compare and restore section-specific behavior against the historical inventory. Keep current settings and scoped mutations. / 对照历史清单补子页缺项，保留现役设置和写入授权。
- [ ] Verify that navigation unmounts inactive pages and fences late requests. / 验证页面卸载和迟到响应。

## 3. Core authorization / Core 授权

Files / 文件 `src/gateway/{method_admin.rs,method_census.rs,server/connection/mod.rs}`, applicable connection and admission tests.

- [ ] Mount existing `activity.stats` in V1 with exact administrator admission. Cover administrator acceptance and member refusal. / V1 挂载现有指标并做管理员准入及普通成员拒绝测试。
- [ ] Wire minimized `presence.joined` and `presence.left` in V1 for operators. Verify the payload omits connection identifiers and verify member refusal. / V1 接入最小的管理员连接事件，验证不会发送连接标识且普通成员收不到。
- [ ] Run the targeted Core checks and real transport reads. / 运行 Core 定向检查与真实传输读取。

## 4. Owned Gateway restart / 自有 Gateway 重启

Files / 文件 `desktop/nsh-shell/src/{app,local_service,panel_host}.rs`, `interfaces/panel/shell/Shell.tsx`, overview interaction tests.

- [ ] Reuse `restart_owned` on native macOS and Linux for the currently owned bundled process. Expose availability and failure through the native host. / 原生 macOS 和 Linux 复用自有进程重启，由宿主报告可用性和失败。
- [ ] Confirm in the UI, preserve status across Overview teardown, and show recovery actions on failure. / 确认重启并在 Overview 卸载期间保留状态，失败时提供恢复操作。
- [ ] Verify rejection of a reused process, repeat handling, and successful restart when the process is owned. / 验证拒绝复用进程、重复操作和自有进程重启。

## 5. Release receipts and references / 验收证据与文档

- [ ] Run `just panel-tsx-test`, the affected Cargo checks, and production packaging. / 跑 Panel、类型、Web host、Rust 检查及生产构建。
- [ ] Drive Desktop IPC and Gateway Web v1 with real processes. Check wide and compact routes and capabilities. / 用真实进程验证双传输及宽窄路由和授权。
- [ ] Alternate current and restored builds. Record elapsed times, calls, displayed rows, code and artifact sizes. / 交替测量耗时、调用、显示结果、代码及产物大小。
- [ ] Update `docs/reference/FEATURE_LOCATOR.md` and `docs/reference/DESKTOP_SHELL.md`. Review the branch and commit verified changes. / 更新定位和桌面文档，复查并提交已验证变更。
