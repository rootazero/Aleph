# NSH 团队工作台恢复 / Restore the NSH Teams workspace

## 目标 / Intent

以 Capability 重构前的 `4cc118298` 为功能与布局基线，恢复 NSH 主 Panel 的团队页签。团队操作员需要在同一个工作台选择团队、管理任务、检查依赖、回看执行轨迹和监控 ACP 执行器。恢复基线中可见的控件与操作，保留当前版本已有的团队改名、聊天室内任务面板和任务观察语义。

Restore the main NSH Teams tab against `4cc118298`, the pre-Capability reference for layout and behavior. Operators should be able to select teams, manage tasks, inspect dependencies, audit execution, and monitor ACP workers in one workspace. Restore the baseline controls and operations while preserving team rename, the in-chat task surface, and current task observation semantics.

## 现状与取舍 / Findings and approaches

| 依据 / Source | 可复用的模式或缺口 / Pattern or gap | Aleph 落点 / Aleph application |
| --- | --- | --- |
| `4cc118298`, `interfaces/webchat/src/platform/wide/views/teams/` | 团队选择器与五个固定分区。当前 NSH 把计划和回放藏在选定团队后，把看板压缩成任务列表。 / A team selector and five stable destinations. Current NSH places Plan and Replay behind a selected team and renders the board as a task list. | 恢复分区层级和看板交互，继承现有 Panel 样式。 / Restore the navigation hierarchy and board interactions using the shared Panel design. |
| Noop `app/ui/sidebar.tsx` | 同一个行组件承担稳定的选择态、主题和菜单样式。 / A single row component defines selection, theme, and menu treatment. | 复用 Aleph `NavigationRow`，团队左栏使用与设置页一致的交互反馈。 / Reuse Aleph's `NavigationRow` so Teams shares navigation feedback with Settings. |
| NSH `examples/tasks` 与 App Stories / NSH `examples/tasks` and App Stories | 路由化列表与详情、按稳定 ID 复用列表项。不同形态共享界面声明，运行效果仍需逐端验证。 / Routed list and detail views use stable item IDs. Shared declarations still need runtime verification across targets. | 统一团队和任务的选中状态，保留现有 NSH 原语，在 Web 和原生宿主运行同一份 Panel。 / Use shared selection state and existing NSH primitives in the same Panel on Web and native hosts. |
| NSH ADR 001–009、Protocol v1 与可行性报告 / NSH ADRs 001–009, Protocol v1, and feasibility report | Server 拥有业务状态、授权与事件，宿主适配 I/O。若干历史操作已有 Rust 处理器，但缺少 V1 可达性。 / The server owns domain state, authorization, and events. The host adapts I/O. Several historical operations have Rust handlers but lack V1 reachability. | 复用 Core 授权和 Capability。仅补团队页所需的协议投影、精确事件和调用入口。 / Reuse Core authorization and Capability. Add only the projections, exact events, and entry points needed by Teams. |

调研使用 Graphify 刷新了 Aleph Panel、Core Teams、Noop UI 和 NSH 示例的结构图谱，再对照源码确认调用链和控件。上游 App Stories 用于确认 NSH 应用的形态覆盖。 / The research refreshed the structural graphs for Aleph Panel, Core Teams, Noop UI, and the NSH examples. The code confirms the call paths and controls. The upstream App Stories gallery documents the app targets. [App Stories](https://nsh.dev/apps/) · [NSH ADR](../../research/NSH_ADR-001~009.md) · [Protocol v1](../../research/NSH_PROTOCOL_V1.md) · [Feasibility report](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md)

**采用现有共享模块重组 / Compose the existing shared modules.** 这样能同时恢复旧布局与真实操作，并让主团队页和聊天内任务面板共用数据读取与任务控件。另一个可行方案是单独移植旧 Panel。该方案便于逐组件对照，但需要维护两套团队状态和交互，迁移旧 RPC 形态的成本也更高。这是根据现有调用者确定的设计选择。 / This restores the old layout and working controls while sharing reads and task controls between the main Teams tab and the in-chat panel. Porting the old Panel separately would simplify component-by-component comparison, but would maintain two state and interaction implementations and carry more RPC compatibility work. This choice follows from the existing callers.

## 布局与功能 / Layout and behavior

```text
团队                         │ 看板 · 当前团队
[ 搜索或选择团队        ▾ ]  │ [搜索任务] [状态统计] [新建任务]
  概览                       │ 待处理       进行中       等待审核 …
  看板                       │ 任务卡片      任务卡片     任务卡片
  计划                       │                      [任务详情抽屉]
  回放                       │
  ACP 执行器                 │
```

左栏随团队页签持续存在，使用共享的工作区标题、导航行、主题、边框和焦点反馈。宽屏为左栏与右侧正文，窄屏沿用现有 Panel 导航显示规则，在正文与导航间切换时保留已选分区和团队。选择团队后，团队相关视图共享同一 ID。概览与执行器可在尚未选择团队时打开。切换团队、连接或作用域时清理不再可见的任务和未完成的界面请求。所有可见状态及动作提供中文、英文和可发现的键盘操作。

The rail remains available inside the Teams tab and uses shared workspace headings, navigation rows, theme, borders, and focus treatment. Wide layouts show rail and content together. Narrow layouts follow existing Panel navigation behavior and retain the active destination and team when the rail closes. Team-specific destinations share one selected team ID. Overview and Workers are available before a team is selected. Team, connection, or scope changes invalidate tasks and pending presentation requests that are no longer visible. Visible states and actions support Chinese, English, and discoverable keyboard access.

| 页面 / Surface | 恢复与保留 / Restore and retain |
| --- | --- |
| 左栏 / Rail | 搜索和选择团队、五个导航项、选中态与无团队状态。 / Searchable team selector, five destinations, selection treatment, and no-team state. |
| 概览 / Overview | 活跃及解散统计、展开团队卡、leader、成员及任务摘要、从模板创建、解散和删除确认。保留改名及更新后的标题。 / Active and disbanded counts, expandable team cards, leader, members and task summary, creation from a template, and confirmation for disband and delete. Retain rename and title updates. |
| 看板 / Kanban | 按 Core 实际状态分列，按历史视图提供搜索、统计、任务卡、创建和详情。恢复支持的状态迁移及确认，提供拖动和可用键盘执行的等价操作。详情复用当前运行、评论、日志和事件。 / Columns reflect actual Core state. Restore search, counts, task creation, cards, detail, supported transitions, and confirmation. Provide drag and keyboard-operable transitions. Reuse current runs, comments, journal, and events in detail. |
| 计划 / Plan | 以任务依赖形成分层图，支持从节点打开任务详情，对已缺失依赖、历史异常数据和截断的任务集合提供可理解的显示。 / Render layered task dependencies with task detail on node selection and readable handling of missing dependencies, anomalous historical data, and truncated snapshots. |
| 回放 / Replay | 恢复任务列表与详情时间线、运行、评论、事件、产物和退出日志。由 Core 返回已授权的记录。 / Restore the task list and detail timeline, runs, comments, events, artifacts, and exit journals using authorized Core records. |
| ACP 执行器 / ACP Workers | 恢复会话卡的执行状态和字段，复用更新和会话操作，含取消当前轮与关闭会话的反馈。 / Restore worker session status and fields. Reuse session updates and the cancel-turn and shutdown actions with feedback. |

Aleph 当前锁定 NSH `0.8.0`。先用该版本的布局和 responder 原语验证落点、取消和滚动，参考现有 `CanvasEditor` 的手势处理。拖动与键盘操作共用同一任务迁移路径。宽屏拖放是历史功能验收项。若通用原语受限，在同一 Panel 内验证最小的宿主事件适配方案。验证报告记录具体通过的宿主和手势。 / Aleph pins NSH `0.8.0`. First verify drop targets, cancellation, and scrolling through that version’s layout and responder primitives, using `CanvasEditor` as an existing example. Drag and keyboard controls share the same task transition path. Wide-screen drag and drop is part of historical parity. If the primitives fall short, verify a minimal host event adapter within the shared Panel. Record the hosts and gestures actually covered.

## 状态与协议 / State and protocol

- 工作台负责当前导航、选中团队、任务选择、搜索与确认。沿用共享的 `PanelSdk`、身份边界和 scope-aware 状态清理。聊天页的团队视图继续由会话绑定团队。 / The workspace owns transient navigation, selections, search, and confirmation. Use the shared `PanelSdk`, identity boundary, and scope-aware cleanup. The conversation still supplies its own team context.
- 每个团队共用经授权的任务读取。看板保持 `teams.list_tasks` 的有界观察游标、截断提示和重新同步。当前窗口最多 256 条任务。计划和回放沿用已有的授权完整读取，以免把缺失的节点误画成已知依赖，或让截断快照之外的任务无法回放。看板遇到截断时提供显式加载完整列表的入口。完整列表按选择和事件失效，同一团队的多个视图共用结果。验证并发刷新合并和迟到回复。 / Share authorized task reads per team. Keep the bounded `teams.list_tasks` observation cursor, truncation indicator, and resync for the board. The current window holds up to 256 tasks. Plan and Replay use the existing authorized full read so they can distinguish missing dependencies and reach tasks beyond the snapshot. When the board is truncated, offer an explicit full-list action. Invalidate full results on selection and relevant events, and share them across views for the same team. Test refresh coalescing and late replies.
- `src/bin/aleph-server/commands/start/builder/handlers/agents.rs` 已挂载恢复需要的 Rust 处理器。`V1_METHODS` 缺少目录与生命周期操作 `teams.list_templates`、`teams.create`、`teams.disband`、`teams.delete`，任务流转 `teams.update_task`、`teams.task.retry`、`teams.task.skip`、`teams.workflow.approve_step`、`teams.workflow.reject_step`，以及回放读取 `teams.task.trace`、`teams.task.journal.list`。逐项验证 V1 可达性、角色与资源可见性、方法分类、接线和订阅。团队和任务继续由 Core 鉴权，既有已注册的方法继续使用。破坏性操作沿用确认，写入沿用 V1 幂等约定，冲突和拒绝回读 Core 状态。 / The production builder in `src/bin/aleph-server/commands/start/builder/handlers/agents.rs` already registers the Rust handlers. `V1_METHODS` is missing the directory and lifecycle methods `teams.list_templates`, `teams.create`, `teams.disband`, and `teams.delete`, the task transitions `teams.update_task`, `teams.task.retry`, `teams.task.skip`, `teams.workflow.approve_step`, and `teams.workflow.reject_step`, and the replay queries `teams.task.trace` and `teams.task.journal.list`. Verify V1 reachability, role and resource visibility, classification, registration, and subscriptions for each. Core continues to authorize team and task access. Use confirmation for destructive operations and V1 idempotency for writes, and re-read Core state after a conflict or rejection.
- `TeamDetails`、`TeamTaskCreate`、`TeamTaskActivity`、`TeamHistory`、`TeamWorkers` 和适用于工作区的现有投影优先复用。在主团队页和聊天调用者均迁移后，移除已被替代的页内导航、切换开关和重复投影。工作范围限于团队页、它实际依赖的共享组件和接线、以及相关参考文档。 / Reuse `TeamDetails`, `TeamTaskCreate`, `TeamTaskActivity`, `TeamHistory`, `TeamWorkers`, and applicable workspace projections. Once callers have migrated, remove superseded in-page navigation, toggles and duplicate projections. Scope is the Teams tab, its shared dependencies and wiring, and related reference documentation.

## 验收与提交 / Verification and delivery

1. 按 `4cc118298` 的页面、字段、操作和异常状态建立功能矩阵，以 `648f01541a` 为本轮改动前的可测基线。先运行既有 Panel、团队 Core、团队会话与宿主验证，缺口以可复现的用例覆盖。 / Build a matrix of pages, fields, actions, and error states against `4cc118298`, with `648f01541a` as the measurable pre-change baseline. Run existing Panel, Teams Core, team conversation, and host checks, and add targeted coverage for observed gaps.
2. 使用隔离的真实 Gateway、同一批团队和任务，在 Web 宽窄视口及可运行的原生宿主验证。检查鉴权、越权拒绝、真实写入回读、重复写入、任务流转、团队切换、重新连接、失效任务和事件刷新。覆盖中英文和键盘。夹具数据与操作结果进入验收证据。 / Exercise a real isolated Gateway and the same team and task fixture on wide and narrow Web viewports and a runnable native host. Check authorization, denial, write read-back, retries, transitions, team changes, reconnects, disappearing tasks, and event refresh. Check both locales and keyboard access. Include fixture details and results in the evidence.
3. 在同机同环境和同规模数据下，比较共享入口的首次可用时间、共同任务交互、请求次数与体积、代码行和构建产物。记录样本数、统计量、变化和测量限制。历史基线没有或当前版本缺失的交互只记录功能差异。100 倍和代码减半作为探索目标，结论由实测决定。 / Compare time to usable shared destinations, common interactions, request count and bytes, lines of code, and build artifacts under equivalent local conditions and data. Record sample sizes, statistics, deltas, and limits. For workflows without a comparable baseline, report the functional difference. Treat 100× performance and halved code as exploratory targets and report measured results.
4. 在分支 `restore/nsh-team-tab` 提交实现和验收证据，校订 `FEATURE_LOCATOR.md` §4.5、§6.6 以及相关的 `MULTI_AGENT_SYSTEM.md`、`DESKTOP_SHELL.md` 和路由条目，让文档指向实际 NSH 入口和可运行验证。 / Commit the implementation and verification on `restore/nsh-team-tab`. Align `FEATURE_LOCATOR.md` §§4.5 and 6.6 and relevant `MULTI_AGENT_SYSTEM.md`, `DESKTOP_SHELL.md`, and subsystem routing entries with actual NSH entry points and runnable checks.
