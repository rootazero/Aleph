# Dashboard Server Logs 与 Runtimes 二次恢复 / Second restoration of Dashboard Server Logs and Runtimes

2026-12-08 · 历史基线 / Historical baseline `4cc118298` · 现役基线 / Current baseline `9790458dbc`

## 目标 / Goal

恢复 Dashboard 中两个诊断页面的历史控件、布局与操作反馈。宽屏工作台和窄屏菜单使用同一组导航项，桌面与 Web 共用 NSH 页面。Capability 决定入口可用性，Core 决定权限、日志内容和运行时状态。 / Restore the historic controls, layout, and feedback on both Dashboard diagnostics pages. The wide workbench and compact menu share navigation entries, and desktop and Web share the NSH pages. Capability discovery controls entry availability. Core owns authorization, logs, and runtime status.

## 差距与方案 / Gaps and approaches

| 范围 / Area | 历史基线 / Historical baseline | 现役与拟恢复内容 / Current and proposed |
| --- | --- | --- |
| Dashboard 导航 / Navigation | 宽屏与窄屏都有 Server Logs 和 Runtimes。宽屏底部显示连接阶段及当前 Core，日志使用文档图标，运行时使用显示器图标。 / Both widths list Server Logs and Runtimes. The wide sidebar identifies the connection phase and Core. Logs use a document icon and Runtimes a monitor. | `Overview` 已共用导航行与窄屏返回。用共享图标系统恢复两项语义图标，使用宿主提供的连接状态和端点恢复底部信息。桌面 IPC 才明确显示本地。 / `Overview` already shares rows and compact back navigation. Restore both icons through the shared icon set and derive footer information from host-supplied state and endpoint. Label desktop IPC explicitly as local. |
| Server Logs | 标题、用途说明、刷新、两个下拉、来源路径、独立等宽日志区及长行换行。 / Title, purpose, refresh, two selects, source path, and an independent monospace log viewport with wrapping. | 当前已连接 `daemon.logs`。用现有 `SettingsSelect` 恢复六级筛选与 50、100、200、500 行选择，默认 All 和 100。保留逐行着色、日志原文、顺序、空态、拒绝及错误提示。保持旧响应隔离，使用共享 Shell 的配对与连接状态。 / `daemon.logs` is wired. Restore six levels and the 50, 100, 200, and 500 line choices through `SettingsSelect`, defaulting to All and 100. Preserve severity, exact text, order, empty states, and error feedback. Keep stale responses isolated and use the shell's pairing and connection states. |
| Runtimes | 页面说明、重扫、按状态图标、名称旁版本、等宽路径、说明、依赖、按需安装、手动安装提示、安装进度条和失败详情。安装受理后回读清单。 / Page description, rescan, status icons, inline version, monospace path, hints, dependencies, conditional installation, manual-install guidance, progress, and error details. Acceptance triggers an inventory read. | 当前已连接 `runtimes.list`、`runtimes.refresh`、`runtimes.install` 和 `runtimes.install.progress`。恢复卡片层级，用含文本状态的无刻度进度条显示安装中，受理和安装终态回读清单。保留等待期间的提交保护。对连接中断使用库存回读恢复，对不确定的提交结果保留明确反馈。 / The inventory, rescan, install, and progress calls are wired. Restore card hierarchy and labeled indeterminate progress. Read inventory after acceptance and terminal events, guard submissions while pending, reconcile after interruption, and surface uncertain outcomes. |

**采用现有契约 / Reuse the current contracts.** 先核对 `Overview`、`NavigationRow`、`PaneFrame`、`PanelHeader`、`SettingsSelect` 和 NSH `Progress`，再在两页补齐样式和异步行为。日志页拥有当前筛选和有界快照。运行时页拥有 Core 清单和当前连接内的按名称操作反馈。测试覆盖安装事件先于 RPC 回执的次序，保证后到回执不会覆盖终态。复用现有版本检查并清理被替换的日志控件。 / Connect existing shell and platform primitives before adding page behavior. The logs page holds the current filter and bounded snapshot. The runtimes page holds Core inventory and per-name feedback for the current connection. Test terminal events arriving before RPC acknowledgement, so late acknowledgements cannot replace terminal feedback. Reuse existing revision guards and remove the replaced log controls.

**可选的跨层方案 / Alternative cross-layer approach.** 新建诊断聚合接口或专用日志组件可以集中建模与优化大快照。现有接口已经覆盖历史工作流，当前证据支持局部恢复。如果前后测试定位到 Core 扫描或控件提交瓶颈，再根据数据评估独立的跨层优化。 / A diagnostic endpoint or dedicated viewer could centralize modeling or optimize large snapshots. The existing contracts cover the historic workflow. Evaluate a distinct cross-layer optimization if measurements locate a bottleneck in Core scanning or UI commits.

Noop 的 `PageHeader`、`SidebarRow` 说明共用页头与可访问导航可以独立复用。NSH Hopper 的 `HopLog` 用稳定键渲染有界记录。NSH ADR 将授权归于 Core，Protocol v1 的现役事件为实时推送，断线恢复依赖业务快照。NSH 可行性报告支持桌面与 Web 共用 TSX。 / Noop's `PageHeader` and `SidebarRow` show reusable headers and accessible navigation. NSH Hopper's `HopLog` renders a bounded set with stable keys. The NSH ADR keeps authorization in Core, and the implemented v1 event feed is live, so recovery depends on snapshots. The feasibility report supports shared TSX for desktop and Web.

## 验证与交付 / Verification and delivery

- 在当前检出上回放历史下拉、键盘导航、日志文件及长行、不同级别、Core 拒绝、运行时重扫、重复提交、安装成功与失败、晚到事件和切换 Gateway。用现有 NSH 测试补齐缺项，运行全量 Panel 测试及 `nsh check interfaces/panel`。 / Replay the historic controls, key navigation, source file and long lines, severity, Core refusal, rescan, duplicate submission, terminal outcomes, late events, and Gateway changes. Extend existing NSH tests for missing cases, then run the full suite and `nsh check interfaces/panel`.
- 用同一套日志快照和库存夹具比对恢复前后的可见结果、请求数和耗时。运行时探测与安装造成的真实状态变更在隔离 Core 验证。记录平台、样本数量和分布，注明未测场景。 / Compare observable results, request counts, and latency before and after with identical fixtures. Verify real runtime probes and install state changes on an isolated Core. Record platform, sample count, distribution, and any unmeasured scenarios.
- 校订 `docs/reference/FEATURE_LOCATOR.md` 和对应的 NSH 参考条目。完成验证后在隔离分支提交。 / Update `docs/reference/FEATURE_LOCATOR.md` and the relevant NSH references. Commit on the isolated branch after verification.
