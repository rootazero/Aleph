# Dashboard 导航设计 / Dashboard navigation design

## 用户路径 / User flow

全局 Tab 的第一项显示为 Dashboard（仪表盘）。点击该项打开指标和活动首页。宽屏在工作台左栏显示 Agent Trace、Subagents、Scheduled Tasks、Server Logs、Runtimes、Usage，其他模块通过模块切换器打开。窄屏在首页显示 Dashboard 菜单入口，通过六项列表进入详情。已有 `/dashboard` 窄屏书签继续打开六项列表，`/dashboard/overview` 打开首页。

The first global tab is Dashboard. Selecting it opens the metrics and activity home. Wide windows place Agent Trace, Subagents, Scheduled Tasks, Server Logs, Runtimes and Usage in the workbench rail. Other modules remain available from the module switcher. Compact windows offer a Dashboard menu entry on Home and drill into details from its six rows. Existing `/dashboard` compact bookmarks open the menu and `/dashboard/overview` opens Home.

## 方案 / Approach

采用 `4cc118298` 的模块专属左栏模式，将共享 NSH Dashboard 的导航接入工作台 Shell，沿用现行 Capability 投影、布局键 `aleph:overview` 与书签。Aleph Hub 保留已有独立入口。

Use the module-specific rail pattern from `4cc118298` and publish the shared NSH Dashboard navigation into the workbench shell. Keep the current Capability projection, the `aleph:overview` layout key and existing bookmarks. Aleph Hub keeps its existing entry point.
