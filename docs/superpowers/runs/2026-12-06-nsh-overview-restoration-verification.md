# NSH 概览恢复验收 / NSH Overview restoration verification

历史设计参考为 `4cc118298a232ae0f442c85806f3aec70f9b0106`，性能与源码对照基线为 `648f01541a1f7e944dc6d5b432c9665325ebbdb9`。实现位于 `restore/nsh-overview-tab`。两种布局共用概览分区表、Capability 准入和当前页面生命周期。Core 负责实例任务计数、授权和事件投递。原生 Local 宿主负责随包进程的所有权检查与重启。

The historical design reference was `4cc118298a232ae0f442c85806f3aec70f9b0106`. The performance and source baseline was `648f01541a1f7e944dc6d5b432c9665325ebbdb9`. The implementation is on `restore/nsh-overview-tab`. Both layouts share the section registry, capability admission, and active page lifecycle. Core owns the instance task count, authorization, and event delivery. The native Local host checks bundled process ownership and performs restarts.

## 参考映射 / Reference mapping

| 参考 / Reference | Aleph 的取舍 / How Aleph applies it |
| --- | --- |
| 历史 Tauri Panel，`4cc118298` | 恢复导航顺序、分区功能和首页快捷操作。现有 `PaneFrame`、`NavigationRow`、`PanelTabs` 承载宽窄布局。 / Restores navigation order, section workflows, and home shortcuts in the existing shared Panel components. |
| Noop `74a2b35`，`app/App.tsx` | 参考宽屏侧栏与单页详情之间的切换。Aleph 复用同一份分区定义和显式书签，并从 Core 的 Capability 快照获得入口。 / Adopts the wide rail and single-page detail pattern with one section registry, explicit bookmarks, and Core capability admission. |
| Native Shell `575f6d804`，`examples/tasks`、`examples/bench` | 参考列表和详情按路由挂载，仅执行当前分区的读取。在同机真实 Gateway 上交替测量生产包。 / Uses route-driven list and detail mounting, limits reads to the active section, and alternates production packages against a live Gateway for measurement. |

## 页面与行为 / Pages and behavior

| 页面 / Page | 恢复及复用范围 / Restored and reused behavior |
| --- | --- |
| 概览 / Overview | 宽屏侧栏与窄屏菜单、连接状态、任务和主机指标、资源用量、最近活动、重连、清空活动、查看日志和记忆导出。原生随包 Local 提供经确认的自有进程重启。 / Wide rail and compact menu, connection status, task and host metrics, resource usage, recent activity, reconnect, clear activity, logs, memory export, and confirmed restart for an owned native bundled Local process. |
| Agent Trace | 复用实时追踪、历史读取、回放与事件详情，侧栏显示追踪告警数。 / Reuses live and historical trace, playback and event details, with a trace alert count in navigation. |
| Subagents | 按会话分组、排序过滤和实时更新。展开节点可查看运行用时、Token、结果及 Core 授权的子会话转录。 / Session grouping, filters, sorting and live updates, with expandable elapsed time, token counts, result preview and Core-authorized child transcript. |
| 计划任务 / Scheduled Tasks | 在 Cron、Session Wakeups 和 Heartbeat 间切换。Cron 支持编辑、触发、记录和最近运行状态时间线。 / Switches between Cron, Session Wakeups, and Heartbeat. Cron supports editing, triggers, run history, and a recent run timeline. |
| 服务日志 / Server Logs | 复用日志级别、尾部行数、自动读取、手动刷新和错误状态。 / Reuses log level and tail length, automatic load, manual refresh, and error states. |
| 运行时 / Runtimes | 复用运行时清单、刷新、依赖安装及进度。 / Reuses runtime inventory, rescanning, dependency installation, and progress. |
| 用量 / Usage | Lane 占用、并发槽位、团队选择和 Token 分类图。 / Lane occupancy, run slots, team selection, and charts for the reported token categories. |

扩展保留独立的书签入口。概览的 Host 资源、Cron 状态时间线和 Token 占比图使用共享 NSH 控件。子 Agent 转录按需读取最近 50 条记录，展示其中含文本的消息。

Extensions keeps its existing bookmark. Overview resource usage, the Cron timeline, and the token charts use shared NSH controls. The subagent panel reads the latest 50 records on demand and displays the messages with text.

## 自动化检查 / Automated checks

| 检查 / Check | 结果 / Result |
| --- | --- |
| NSH Panel | 恢复版 393/393。基线 385/386，Memory 切换用例独立复跑通过。 / Restored build 393/393. The baseline passed 385/386, and the Memory switching failure passed an isolated rerun. |
| Web host | 52/52。 / 52/52. |
| NSH 类型与产物 / NSH types and packaging | Panel 类型检查、原生 bundle 与 Web 生产包构建通过。 / Panel type checking and native and Web production packaging passed. |
| Rust / Rust | Core 的 `aleph-server` 已构建。Linux 的 `tsx-panel` 特性检查、含 `embedded-core` 的原生宿主构建通过，重启和 Local 服务定向测试 21/21。 / The Core server built successfully. Linux `tsx-panel` checked, the native host built with `embedded-core`, and focused restart and Local service tests passed 21/21. |
| 真实 Desktop IPC / Live Desktop IPC | 基线管理员读取 `activity.stats` 返回 `-32601`。恢复版成功读取 `active_total: 0`，加入、离开事件仅含时间戳。 / The baseline returned `-32601` for the operator's `activity.stats`. The restored build returned `active_total: 0`, and join and leave events contained only timestamps. |
| 真实 Web v1 / Live Web v1 | Chromium 在 1100 和 390 px 各通过 17 步，覆盖书签、历史、重载、同主体重连、中英文切换、七个分区、运行时重扫、Cron 启用、触发与编辑（含失败通知）、用量刷新和子 Agent 筛选。管理员收到精简活动事件，成员读取任务数收到 `-32000` 且观察期内收到 0 条客户端活动事件。 / Chromium passed 17 steps at each width, covering bookmarks, history, reload, same-subject reconnect, English and Chinese, all seven sections, runtime rescan, Cron toggling, triggering and editing (including failure alerts), usage refresh, and subagent filtering. The operator received minimized events. The member got `-32000` for the task count and received zero presence events in the observation window. |
| Linux 原生窗口 / Native Linux window | AT-SPI 验证取消保留 PID `316852`、重启后 PID 为 `317346`、启动失败时面板继续展示错误、恢复后 PID 为 `317556`。复用监听进程 `317965` 继续健康且没有重启入口。 / AT-SPI verified cancellation kept PID `316852`, a restart produced PID `317346`, the Panel displayed the launch failure, and the retry recovered with PID `317556`. The reused listener at PID `317965` stayed healthy and offered no restart control. |

原生交互验收在 Linux 执行。macOS/Windows 原生交互、集成级真实供应商运行与整仓 Core 测试套件未覆盖。

Native interactive acceptance ran on Linux. macOS and Windows interaction, integration with live providers, and the full Core test suite were outside this verification run.

## 性能与体积 / Performance and size

Chromium 在同一台 Linux 主机上交替加载两版生产资源。两个隔离实例使用同一 Gateway 二进制及配置。两种宽度、两版各 12 个样本，共 48 次，记录 0 个浏览器页面错误。两个夹具使用相同的认证、普通 RPC 和重型 RPC 上限，以容纳重复采样。首页从打开已配对页面开始，结束于健康状态、平台和记忆计数可见。日志从导航操作开始，结束于日志控件可见且读取完成。窄窗恢复版包含从首页回到菜单的一次点击。p95 使用最近秩。主机同时执行其他验收，结果反映本机端到端耗时。

Chromium alternated production assets on one Linux host. Both isolated instances used the same Gateway binary and configuration. Each build and width contributed 12 samples, for 48 measured runs and zero browser page errors. The fixtures used equal and increased authentication, default RPC, and heavy RPC limits for repeated sampling. Home timing starts with opening an already paired page and ends when health, platform, and memory counts are visible. Logs timing starts from navigation and ends when the controls are visible and the read has settled. The restored compact flow includes the click from Home back to the menu. The p95 uses nearest rank. Other verification ran on the host during sampling, so the results reflect local end-to-end timings.

| 指标 / Metric | 基线 / Baseline | 恢复版 / Restored | 变化 / Change |
| --- | ---: | ---: | ---: |
| 1100 px 首页中位 / p95，ms | 1543.7 / 1689.7 | 1575.2 / 1844.8 | +2.0% / +9.2% |
| 390 px 首页中位 / p95，ms | 1435.4 / 1749.8 | 1553.1 / 1648.2 | +8.2% / −5.8% |
| 1100 px 日志中位 / p95，ms | 210.0 / 380.9 | 176.3 / 259.8 | −16.0% / −31.8% |
| 390 px 日志中位 / p95，ms | 211.0 / 308.7 | 274.5 / 540.5 | +30.1% / +75.1% |
| 首页 RPC，1100 / 390 px / Home RPCs | 6 / 7 | 7 / 8 | +1 `activity.stats` |
| 日志 RPC / Log RPCs | 1 | 1 | 0 |
| 同 11 个页面模块，行 / Same 11 modules, lines | 1,856 | 2,086 | +12.4% |
| 页面模块加两个新增组件，行 / Modules plus two new components, lines | 1,856 | 2,250 | +21.2% |
| 相关源码，字节 / Corresponding source, bytes | 81,821 | 102,578 | +25.4% |
| Web JavaScript，原始 / Brotli，字节 / raw / Brotli, bytes | 1,403,503 / 268,065 | 1,418,728 / 271,248 | +1.1% / +1.2% |
| Web Wasm，原始 / Brotli，字节 / raw / Brotli, bytes | 10,706,028 / 2,927,366 | 10,706,028 / 2,927,366 | 0 |
| Web 包全部文件，字节 / All Web package files, bytes | 22,361,293 | 22,384,593 | +0.10% |

首页只测两版都能从同一 Core 读取的三个字段。恢复版额外发出 `activity.stats`，其真实授权及返回值由独立传输验证覆盖。源码计数包含空行和注释，两项新增分别是活动面板和 Shell 重启状态。表中的源码范围为页面相关 TSX，Core 与原生宿主的接线在提交中另行可查。100 倍提速与源码减半目标均未达到。

Home timing covers three fields both builds can read from the same Core. The restored build also sends `activity.stats`. Separate transport coverage verifies that method's authorization and value with the updated Core. Source counts include blank lines and comments. The new files implement the activity view and Shell restart state. The source row covers page-related TSX, and the commits show the Core and native host changes. The measured results fell short of the 100× and half-code targets.

## 证据与参考 / Evidence and references

工作树的 `.superpowers/sdd/nsh-overview-tab/` 保留 `benchmark-verified.json`、两版生产包、源码清单、测试日志、重跑脚本和传输证据。Desktop IPC 在 `live-ipc.json`，原生重启和失败恢复在 `native-failure-recovery/`，两种宽度的 Chromium 验收在 `verified-overview-full-web-1100/` 和 `verified-overview-full-web-390/`。Graphify 在实施前完成现役概览相关跟踪文件和历史页面的刷新，分别为 4,213 节点和 9,957 边、336 节点和 571 边。当次 Aleph 全仓刷新未产出新图。参考项目为 Noop `74a2b35`、Native Shell `575f6d804` 的任务和基准示例，以及 Native Shell App Stories。

The checkout's `.superpowers/sdd/nsh-overview-tab/` retains `benchmark-verified.json`, both production packages, source inventories, test logs, rerun scripts, and transport evidence. Desktop IPC is in `live-ipc.json`, native restart and recovery are in `native-failure-recovery/`, and the Chromium results are in `verified-overview-full-web-1100/` and `verified-overview-full-web-390/`. Before implementation, Graphify refreshed the current tracked Overview scope and the historical pages, with 4,213 nodes and 9,957 edges and 336 nodes and 571 edges respectively. The attempt to refresh all of Aleph did not publish a new graph. References included Noop `74a2b35`, the Native Shell `575f6d804` tasks and benchmark examples, and Native Shell App Stories.

[设计 / Design](../specs/2026-12-06-nsh-overview-restoration-design.md) · [功能定位 / Feature locator](../../reference/FEATURE_LOCATOR.md) · [桌面宿主 / Desktop shell](../../reference/DESKTOP_SHELL.md)
