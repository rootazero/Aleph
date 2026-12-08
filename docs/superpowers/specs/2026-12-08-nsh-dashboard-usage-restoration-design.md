# Dashboard 用量恢复设计 / Dashboard Usage restoration design

以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的 Dashboard 用量页为基准，补齐可达入口、界面和可用交互。现役 Panel 在桌面和 Web 共用 NSH 源码，Rust Core 继续提供数据和授权。工作在 `codex/nsh-dashboard-usage-parity` 上进行。

Restore the reachable controls, layout, and behavior of Dashboard Usage from `4cc118298a232ae0f442c85806f3aec70f9b0106`. Desktop and Web share the production NSH implementation. Rust Core supplies data and enforces access. The work lives on `codex/nsh-dashboard-usage-parity`.

## 对照 / Gap analysis

| 来源 / Source | 证据与应用 / Evidence and application |
| --- | --- |
| 历史 Aleph / Historical Aleph | 从该提交的 `interfaces/webchat/src/components/dashboard_sidebar.rs`、`interfaces/webchat/src/platform/phone/dashboard/menu.rs` 和 `interfaces/webchat/src/platform/wide/views/usage.rs` 确定导航顺序、三区布局、各指标及空态。 / The three files establish navigation order, the three sections, the metrics, and empty states. |
| 当前 Aleph / Current Aleph | `Overview` 已共用七个导航入口，`UsageMetrics` 已接好四个读方法，但缺少历史视觉层级和控件。 / `Overview` shares the seven entries and `UsageMetrics` already connects four read methods. The visual hierarchy and controls are incomplete. [Dashboard](../../../interfaces/panel/modules/Overview.tsx) · [Usage](../../../interfaces/panel/modules/UsageMetrics.tsx) |
| Noop | `app/ui/sidebar.tsx` 共用选中行样式。`src/usage-report.ts` 单独生成用量报告。借鉴导航复用和呈现边界。 / `app/ui/sidebar.tsx` shares selected-row styles. `src/usage-report.ts` produces a usage report separately. Reuse navigation and keep reporting behind the data boundary. [Noop](https://nsh.dev/apps/noop/) |
| NSH 示例与应用 / NSH examples and apps | Gallery 的 `examples/gallery/demos/Charts.tsx` 为可视读数提供辅助功能文本。用量页也为占比条保留名称和值。Sonde 将服务状态放到可阅读的操作视图中。 / The Gallery exposes chart values through accessibility text. Apply the same pattern to meters. Sonde presents service activity as readable operations. [Native Shell apps](https://nsh.dev/apps/) |
| Aleph NSH 契约 / Aleph NSH contract | ADR-001 选择共享 TSX 界面。NSH 协议区分本地 IPC 和 Web 传输。用量页通过共享 SDK 跟随宿主连接。 / ADR-001 establishes shared TSX. The protocol distinguishes local IPC and Web transport. Usage follows the host connection through the shared SDK. [ADR](../../research/NSH_ADR-001~009.md) · [Protocol](../../research/NSH_PROTOCOL_V1.md) · [Feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md) |

## 方案 / Approaches

采用现有 Dashboard 页面和读方法恢复界面。团队列表及汇总、通道和运行槽位归现有 Core 处理器。复用已有侧栏行、页面标题、卡片、按钮、选择控件和主题。先用相同数据测入口和刷新，再处理能定位的性能瓶颈。 / Restore the page through the current Dashboard and read methods. Existing Core handlers own the team directory, team totals, lanes, and run slots. Reuse the sidebar row, page heading, cards, buttons, selection control, and theme. Measure opening and refresh with the same data, then address any confirmed bottleneck.

合并读方法也能少发往返请求，但需要为管理员通道指标和按身份过滤的运行、团队数据设计组合响应及部分失败语义。现有响应已覆盖历史字段。 / A combined read could reduce round trips. It would need an authorization and partial-failure contract covering administrator lane metrics and caller-scoped run and team data. Existing responses already cover the historical fields.

## 恢复范围 / Restoration scope

| 区域 / Area | 行为和完成条件 / Behavior and acceptance |
| --- | --- |
| 左栏和路由 / Sidebar and routes | 宽屏保留 Dashboard 标题和七项导航顺序，Usage 选中及连接状态可辨认。窄屏经菜单进入并返回。保留 `/dashboard/usage` 和当前 Web 深链。 / Wide layouts retain the Dashboard heading and all seven entries in order, with Usage selection and connection status visible. Compact layouts enter and return through the menu. Keep `/dashboard/usage` and its current Web deep link. |
| 页面结构 / Page structure | 标题、说明、通道占用、运行槽位、团队 Token 用量依历史顺序呈现。现有手动刷新保持可用。 / Restore the title, description, lane saturation, run-slot concurrency, and team token usage in historical order. Keep the current refresh action. |
| 通道占用 / Lane saturation | 每条通道展示共享容量、占用颜色和可选的桌面预留；涵盖加载、权限、无数据和失败。 / Each lane displays shared capacity, threshold colors, and its desktop reserve when reported. Cover loading, permission denial, empty results, and failure. |
| 运行槽位 / Run-slot concurrency | 展示全局占用、等待量、每 Agent 占用和容量、空闲状态、队列总量与各会话深度。使用现有会话跳转并保留隐藏会话页反馈。 / Show global occupancy, waiting runs, per-agent usage and capacity, idle state, total backlog, and per-session depth. Preserve session navigation and feedback when Sessions is hidden. |
| 团队用量 / Team usage | 恢复单选下拉框、默认第一个可见团队、汇总语义提示、调用数、输入、输出、成员数、缓存命中率。恢复五条带数值和百分比的构成条，以及含 Agent、调用、输入、输出、缓存读写、推理的明细。小屏提供可读布局。 / Restore the single-select menu, first visible team default, aggregation hint, call count, input, output, members, and cache hit rate. Restore five composition meters with counts and percentages, and a breakdown of agent, calls, input, output, cache reads, cache writes, and reasoning. Keep rows readable on compact displays. |
| 数据与生命周期 / Data and lifecycle | 沿用 `gateway.metrics.lanes`、`gateway.metrics.run_concurrency`、`teams.list`、`teams.usage`。对照历史的 70% 和 90% 阈值及现行缓存命中字段。校验零容量、空团队、快速换队、晚响应、离开与重进、连接变更、轮询与实时事件合并。 / Use the existing four reads. Check the historical 70% and 90% thresholds and the current cache hit field. Verify zero capacity, empty teams, rapid team selection, delayed responses, leaving and reopening, connection changes, and overlapping poll and live events. |

历史页的范围是并发、队列和团队 Token 用量。提供方或价格报表、日期筛选和趋势图需要单独的产品范围。 / The historical page covers concurrency, queues, and team tokens. Provider or cost reports, date filters, and trends would be separate features.

## 验证 / Verification

1. 修改前用当前 NSH 的桌面和浏览器入口记录基线。检查历史快照能否独立构建并在相同数据下截图，并记录历史运行证据的可用性。 / Before editing, capture a baseline through the current desktop and browser entry points. Check whether the historical snapshot can run independently for screenshots with the same data. Record the availability of historical runtime evidence.
2. 用可控制的输入捕获渲染和交互回归，覆盖权限、空值、双语、高占用、团队切换及迟到响应。运行项目既有的 NSH 测试和原生、Web 构建。 / Exercise rendering and interaction with controlled inputs. Cover access, empty values, both languages, high occupancy, team selection, and delayed responses. Run the existing NSH tests and native and Web builds.
3. 走隔离 Core 的桌面 IPC 和 Web 路径。验证导航、真实数据归属、选中状态、刷新、会话跳转，以及宽窄屏布局。 / Exercise desktop IPC and Web against an isolated Core. Check navigation, data ownership, selection, refresh, session navigation, and both viewport sizes.
4. 使用相同环境、数据和动作重复测量打开到可见数据的时间、刷新 RPC 数量与代码行数。分别标明端到端测量和测试样本。用结果说明是否值得继续优化。 / Repeat measurements of time to first visible data, refresh RPC count, and source lines with the same environment, data, and actions. Identify end-to-end measurements and test fixtures. Use the results to decide whether further optimization is warranted.
5. 校订 `FEATURE_LOCATOR.md` 及受影响的参考章节，记录验证结果并在隔离分支提交。 / Update `FEATURE_LOCATOR.md` and affected reference sections, record verification, and commit on the isolated branch.
