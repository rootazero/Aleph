# NSH 概览恢复设计 / NSH Overview restoration design

## 目标 / Goal

恢复 `4cc118298` 的 Aleph 概览工作台。操作员可以在同一处查看连接、Agent 活动、计划任务、日志、运行时和用量。以该提交的宽屏侧栏、窄屏菜单、首页及各子页作为功能基线，同时沿用当前 Core 的 Capability 契约与授权。

Restore the Aleph Overview workbench from `4cc118298`. Operators can inspect their connection, agent activity, scheduled tasks, logs, runtimes, and usage in one place. Use the wide rail, compact menu, home page, and section controls at that revision as the behavioral baseline. Use the current Core Capability contract and authorization.

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 恢复到共享 NSH Panel（建议） / Restore within the shared NSH Panel (proposed) | 共享布局和导航组件，复用现有页面与 Core 接口，针对缺失功能补齐投影或接线。 / Share layout and navigation components, reuse existing pages and Core APIs, and fill gaps with existing projections and focused wiring. |
| 嵌入历史页面 / Embed historical pages | 可快速看到历史布局，但需要维护旧运行时和授权路径。 / Shows the old layout quickly, at the cost of maintaining the old runtime and authorization path. |
| 全部重做 / Rewrite all pages | 可以重新组织页面，但重复现已实现的编辑器、状态和连接管理。 / Allows a different page structure, at the cost of duplicating existing editors, state, and connection management. |

## 页面与控件 / Pages and controls

宽屏左栏依次呈现概览、Agent Trace、Subagents、计划任务、服务日志、运行时和用量，底部显示连接状态和目标。右栏使用共享页头、卡片、表单、确认和状态组件。窄屏使用相同的导航定义，右侧子页提供返回概览菜单的入口。支持中英文、共享密度、主题、键盘焦点以及浏览器返回与前进。

The wide rail shows Overview, Agent Trace, Subagents, Scheduled Tasks, Server Logs, Runtimes, and Usage in that order. The footer shows connection status and target. The content pane uses shared headings, cards, forms, confirmations, and status controls. The compact view uses the same navigation definition with a way back to the menu. Both support Chinese and English, shared density and themes, keyboard focus, and browser history.

保留 `/dashboard` 与 `/dashboard/overview` 的区别。宽屏的 `/dashboard` 打开首页，窄屏打开导航菜单。`/dashboard/overview` 始终打开首页。Gateway 书签重定向与 Web host 片段路由传递原始入口。直接访问、刷新、返回与前进覆盖两种尺寸。

Keep `/dashboard` distinct from `/dashboard/overview`. The former opens home on wide displays and the navigation menu on compact displays. `/dashboard/overview` always opens home. Preserve the entry point in the Gateway bookmark redirect and the Web host fragment router. Verify direct navigation, reload, back, and forward at both widths.

| 页面 / Page | 待验证的恢复范围 / Restoration coverage to verify |
| --- | --- |
| 概览 / Overview | 恢复活跃任务、CPU、Memory Vault、延迟、Core 服务和系统信息、CPU/内存/磁盘用量、近期活动，以及连接、清除活动、重启和记忆导出操作。活动来自当前连接获准收到的事件。清除只作用于当前概览活动列表。查看全部通向已有日志页面。 / Restore active tasks, CPU, Memory Vault, latency, Core service and system information, CPU, memory and disk utilization, recent activity, and connection, clear, restart, and memory export controls. Activity comes from events authorized for the current connection. Clear affects the Overview activity list. View all opens the existing logs page. |
| Agent Trace | 核对导航告警提示、实时追踪、历史查询、回放速度及暂停、事件详情与显示状态。 / Check the navigation alert indicator, live trace, historical lookup, playback speed and pause, event detail, and display states. |
| Subagents | 核对按会话组织的树、状态、排序、刷新及已授权的树更新。 / Check the per-session tree, status, sorting, refresh, and authorized tree updates. |
| 计划任务 / Scheduled Tasks | 保留 Cron、Heartbeat 和现役 Session Wakeups。核对增删改、启停、立即执行或唤醒、运行记录、失败提示和表单边界。 / Keep Cron, Heartbeat, and current Session Wakeups. Check editing, enabling and disabling, immediate runs or wakes, run history, failure feedback, and form boundaries. |
| 服务日志 / Server Logs | 核对级别、尾部行数、连接后自动读取、手动刷新，以及加载、空、权限拒绝和错误状态。 / Check severity, tail length, automatic loading on connect, manual refresh, and loading, empty, access-denied, and error states. |
| 运行时 / Runtimes | 核对状态、依赖、版本、刷新、安装、手动安装提示和进度。 / Check status, dependencies, versions, refresh, installation, manual install guidance, and progress. |
| 用量 / Usage | 核对 Lane 饱和度、Run Slot 并发、团队选择和 Token 分类。 / Check lane saturation, run-slot concurrency, team selection, and token breakdowns. |

保留现有 `/dashboard/cron`、`/dashboard/tasks`、`/dashboard/memory`、其他精确书签与 Extensions 入口。Cron 书签仍落在 Cron。历史上 Extensions 和 Memory Vault 是独立入口。保留概览当前可以到达的 Extensions、Heartbeat 和 Session Wakeups。范围限于概览及其现有连线。

Preserve `/dashboard/cron`, `/dashboard/tasks`, `/dashboard/memory`, the other exact bookmarks, and the Extensions entry. The Cron bookmark still opens Cron. Extensions and Memory Vault had their own historical entries. Keep the current paths from Overview to Extensions, Heartbeat, and Session Wakeups. Scope covers Overview and its existing connections.

## 数据与授权 / Data and authorization

使用当前 `PanelRoute`、Shell Capability 投影及连接会话。维护一份有序的概览分区定义，复用于桌面和窄屏菜单。路由变化只挂载活动子页。首页相互独立的读取可并发。断线、换身份和离开页面时取消订阅并隔离过期响应。活动流限定容量，复用现有的事件授权和视图数据。Core 为任务计数、运行时、用量及持久数据提供权威事实。只有现有接口无法提供必要事实时，才增加最小的 Core 投影并接入对应授权路径。

Use the current `PanelRoute`, Shell Capability projection, and connection session. One ordered section definition drives both navigation layouts. Mount the selected section as the route changes. Independent home reads can run concurrently. Remove subscriptions and discard stale responses across disconnection, identity change, and page exit. Bound the activity list and reuse existing event authorization and view data. Core owns task counts, runtime state, usage, and durable data. Add a minimal, authorized Core projection if current interfaces lack a required fact.

活跃任务卡沿用历史口径，展示整台 Gateway 的活跃 Agent run 与协调任务总数。Desktop IPC 及 Web v1 共用 Core 已注册的 `activity.stats`，由 Core 将此实例级指标限于管理员。其他角色看到无权读取的状态。请求失败显示不可用，Core 返回零时显示零。用管理员和普通成员连接验证同一事实的授权差异。

The active-task card preserves the historical count of active agent runs and coordination tasks across one Gateway. Mount the registered `activity.stats` in Desktop IPC and Web v1, and enforce administrator access in Core. Other roles see the access-denied state. Show unavailable when the request fails, and zero when Core reports zero. Verify the same instance through an administrator and a member connection.

活动流接入已获准投递的运行、任务和审批事件。恢复客户端加入与离开记录时，复用 Core 现有 `presence.joined` 和 `presence.left` 生产者。V1 只向管理员发布白名单字段，界面只显示事件类别和时间。验收覆盖另一连接加入和离开、普通成员收不到该事件，以及清空后继续接收新事件。

Feed the activity list with admitted run, task, and approval events. For client joins and leaves, reuse Core producers `presence.joined` and `presence.left`. V1 sends only approved fields to administrators. The UI displays the event type and time. Verify another connection joining and leaving, a member receiving neither event, and the feed receiving new events after it is cleared.

在 macOS 和 Linux 原生 Local 中，宿主拥有随包进程时可重启 Gateway。操作员确认后，由宿主重新检查所有权并通过 `LocalService::restart_owned` 执行。共享 Shell 在子页卸载期间继续显示重启和重新连接状态。失败时，Shell 在断线页面提供原因及可用的恢复操作。Web、Remote、复用进程和 Windows Remote 使用现有连接恢复路径。用独立的本机夹具验证重启，验证复用进程拒绝操作并继续运行。

On native macOS and Linux Local, the host can restart a bundled process it owns. After operator confirmation it rechecks ownership and calls `LocalService::restart_owned`. The shared Shell displays restart and reconnect status while the page is unmounted. The disconnected page shows failures and available recovery actions. Web, Remote, reused processes, and Windows Remote use their existing connection recovery path. Verify restart with an isolated local fixture and verify refusal leaves a reused process running.

## 实施顺序 / Implementation order

1. 在保留现有书签的前提下恢复侧栏、窄屏菜单、连接状态和页面容器。先将七个入口连到现有页面，再移除首页重复跳转和子页重复返回控件。
2. 复用现有 `DashboardMetrics` 与 `MemoryExport`，连接四张总览卡、资源卡及活动列表。用定向测试验证连接切换时的清理及过期响应处理。
3. 对照历史行为检查六个子页的控件。组合共享组件，补齐实际缺口。复用 Core 的任务、日志、追踪、运行时和用量接口。
4. 验证需要额外接线的操作员读路径和本机重启，完成双传输验收、性能对照及文档。

1. Restore the rail, compact menu, connection status, and page frame while preserving existing bookmarks. Connect the seven entries to current pages, then remove redundant main-page navigation and section back controls.
2. Reuse `DashboardMetrics` and `MemoryExport`. Wire the four summary cards, resource cards, and activity list. Use focused tests to verify cleanup and stale responses across connections.
3. Compare the six section pages with historical controls. Compose shared controls and fill verified gaps. Reuse Core task, log, trace, runtime, and usage APIs.
4. Verify additional operator reads and local restart. Finish both transport scenarios, performance comparisons, and documentation.

## 验证 / Verification

1. 从 `648f01541a` 捕获现役对照，从 `4cc118298` 提取布局、控件和状态清单。用同一数据集和窗口尺寸对照当前与恢复版。
2. 验证路由、宽窄屏、两种语言、加载与错误状态。覆盖无授权、断连重连、迟到响应、写入失败、重复操作及书签历史。
3. 运行 NSH Panel 全套、类型检查、Web host 测试和受影响的 Rust 定向检查。用真实 Desktop IPC 与 Gateway Web v1 检查可运行的路径，并单独记录不可用的平台环境。
4. 使用多轮交替运行测量首个正确内容、导航耗时、调用量和生产代码量。记录样本、错误和产物大小。`100×`、代码减半作为测量目标，结果由可重跑的数据决定。
5. 更新 `docs/reference/FEATURE_LOCATOR.md` 与相关 reference 文档。在 `restore/nsh-overview-tab` 提交。

1. Capture the current baseline at `648f01541a` and extract the historical layout, controls, and states at `4cc118298`. Compare current and restored builds with the same dataset and window sizes.
2. Verify routes, wide and compact windows, both languages, loading, and error states. Cover denied permissions, reconnects, late responses, write errors, repeated actions, and bookmark history.
3. Run NSH Panel tests, type checking, Web host tests, and affected Rust checks. Use real Desktop IPC and Gateway Web v1 for available paths. Record unavailable platform environments separately.
4. Alternate builds across repeated runs. Measure time to correct content, section navigation, call counts, production code, errors, and artifact sizes. Rerunnable measurements determine progress toward the 100× and half-code goals.
5. Update `docs/reference/FEATURE_LOCATOR.md` and related reference documents. Commit on `restore/nsh-overview-tab`.

## 源码入口 / Source entry points

- 历史导航和路由 / Historical navigation and routes: `4cc118298:interfaces/webchat/src/components/dashboard_sidebar.rs`, `4cc118298:interfaces/webchat/src/platform/phone/dashboard/menu.rs`, `4cc118298:interfaces/webchat/src/app.rs`.
- 历史首页和子页 / Historical home and sections: `4cc118298:interfaces/webchat/src/platform/wide/views/{home,agent_trace,tasks,dashboard_cron,logs,runtimes,usage}.rs` and `4cc118298:interfaces/webchat/src/platform/wide/views/subagent_tree/mod.rs`.
- 现役共享页面及路由 / Current shared page and routes: [Overview](../../../interfaces/panel/modules/Overview.tsx), [Panel chrome](../../../interfaces/panel/shell/PanelChrome.tsx), [Shell](../../../interfaces/panel/shell/Shell.tsx), [Web host](../../../interfaces/panel/web/host.js), [Gateway V1](../../../src/gateway/server/connection/mod.rs), [Local lifecycle](../../../desktop/nsh-shell/src/local_service.rs).
- 参考应用 / Reference apps: `noop/app/App.tsx` and `nsh/examples/tasks`. [NSH App Stories](https://nsh.dev/apps/).
