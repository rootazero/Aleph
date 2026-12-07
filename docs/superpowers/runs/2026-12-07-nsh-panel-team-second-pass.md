# NSH Team 页签第二轮恢复验收 / NSH Teams Second-Pass Verification

历史交互基线为 `4cc118298a232ae0f442c85806f3aec70f9b0106`，性能与代码量基线为本分支起点 `47ebd4f1b259a9f3a6bf18bea19baf4982ff0825`。`restore/nsh-panel-team-second-pass` 在独立 worktree 中验证。参考项目的界面模式、历史差异与取舍见设计记录。 / The interaction reference is `4cc118298a232ae0f442c85806f3aec70f9b0106`. Performance and source size use this branch's starting point, `47ebd4f1b259a9f3a6bf18bea19baf4982ff0825`. Verification ran in the isolated `restore/nsh-panel-team-second-pass` worktree. The design records reference patterns, historical gaps, and design decisions. [设计 / Design](../specs/2026-12-07-nsh-panel-team-second-pass-design.md)

## 功能与证据 / Behavior and evidence

| 区域 / Area | 恢复与验证 / Restoration and verification |
|---|---|
| 左栏、概览 / Sidebar and overview | 共享 `NavigationRow` 的状态提示，成员数和分页任务行。零成员、解散、任务标题、负责人及状态纳入定向回归。/ Shared `NavigationRow` status, member counts, and paged task rows. Focused tests cover zero members, disbanded teams, task titles, owners, and status. |
| 看板、详情 / Kanban and detail | 保留状态动作表、权限和生命周期回读。任务活动恢复运行开始、结束、耗时、评论与事件时间。/ The transition table, authorization, and lifecycle readback are retained. Task activity restores run start, end, and duration, along with comment and event times. |
| 计划 / Plan | 每个任务快照派生一次索引和分层，节点复用状态色并展示完整前置任务。257 个任务覆盖超过观察快照上限、缺失依赖与循环。/ Compute layers and the index once per task snapshot. Nodes reuse status colors and expose all prerequisites. The 257-task test covers the observation limit, missing dependencies, and cycles. |
| 回放 / Replay | 列表和详情均显示状态和负责人，选中详情读取同一 trace 的日志和时序活动。测试覆盖窄屏详情、参与者、产物标题与类型、Unix 时间 0、置信度 0%、迟到回包和连接撤权。/ List and detail show status and owner. The selected task reads its journal and timeline from the same trace. Tests cover compact detail, actors, artifact title and type, epoch zero, 0% confidence, late replies, and connection withdrawal. |
| ACP 执行器 / ACP Workers | 会话操作使用 `PanelAction` 和现有管理方法，定向回归覆盖取消和关闭。/ Session operations use `PanelAction` and the existing administrator methods. Focused tests cover cancellation and shutdown. |

移除计划图构建和依赖索引的重复求值，收敛看板与计划的状态颜色，合并任务详情与回放的日志呈现，移除回放详情对团队日志列表副本的依赖。Rust Core 继续提供授权数据，所有任务写入沿用现有方法与幂等键。 / Removed repeated graph and dependency-index construction, shared status colors between Kanban and Plan, reused the journal view in task detail and Replay, and made Replay detail use the trace journal. Rust Core still supplies authorized data. Task writes use the existing methods and idempotency keys. [Plan and Replay](../../../interfaces/panel/modules/TeamHistory.tsx) · [Task activity](../../../interfaces/panel/modules/TeamTaskActivity.tsx) · [Gateway](../../reference/GATEWAY.md#teams-workspace--团队工作台)

实现前刷新 Teams 与 Gateway 方法的作用域图谱，共 611 个节点和 1,489 条边。完成后同一范围更新为 615 个节点和 1,521 条边。全仓更新在完成 9,130 个文件的 AST 提取后持续聚合超过一小时，本次使用预存的全仓图谱与两次成功的作用域刷新。 / The focused Teams and Gateway graph was refreshed before implementation with 611 nodes and 1,489 edges. It was refreshed after the restoration with 615 nodes and 1,521 edges. Repository-wide refresh continued aggregating for more than an hour after extracting 9,130 files. This run used the existing repository-wide graph and the two successful focused refreshes.

## 测量 / Measurements

### 计划模型 / Plan model

Bun 1.4.3，macOS arm64。探针从两版 `TeamHistory.tsx` 载入实际 `planLayers`，按各版求值方式派生分层和依赖标签。每规模预热 15 次，逐样本交换先后顺序，各版计时 30 次，每个规模先断言两版输出相同。结果度量模型计算与标签派生，窗口渲染和 Gateway I/O 另由集成夹具验证。 / Bun 1.4.3 on arm64 macOS. The probe loads the actual `planLayers` from each `TeamHistory.tsx` revision and derives layers and dependency labels using that revision's evaluation pattern. Each size gets 15 warmups and 30 timed samples per revision, alternating order. The probe checks equivalent output at each size. The timings cover model and label computation. The integration fixtures exercise window rendering and Gateway I/O.

| 任务 / Tasks | 依赖 / Edges | 基线 p50 / Baseline p50 | 本轮 p50 / Current p50 | p50 倍率 / Ratio | 基线 → 本轮 p95 / Baseline → current p95 |
|---:|---:|---:|---:|---:|---:|
| 50 | 168 | 0.446 ms | 0.062 ms | 7.18× | 0.746 → 0.080 ms |
| 257 | 996 | 10.884 ms | 0.251 ms | 43.35× | 11.720 → 0.314 ms |
| 1,000 | 3,968 | 117.303 ms | 0.839 ms | 139.88× | 124.715 → 0.975 ms |

### 真实 Gateway 工作台 / Live Gateway workspace

基线 Web 包在改代码前构建。两版使用同一个 `aleph-server`、Chrome 158.0.8127.108 和 1100 px 视口，依次运行基线、本轮、本轮、基线、基线、本轮。每版三个全新会话，每会话一次打开、30 次显式刷新。每次校验首帧任务和后续 30 个 `unchanged` 响应。进入计划测到任务节点可见，进入回放测到选中任务完成 trace 读取并显示空活动。RPC 数统计各阶段新增的 `teams.*` 响应，p95 取最近秩。 / The baseline Web package was built before editing. Both packages used the same `aleph-server`, Chrome 158.0.8127.108, and a 1100 px viewport. The order was baseline, current, current, baseline, baseline, current. Each package opened the board in three fresh sessions and made 30 explicit refreshes per session. Each run verified the same snapshot task and 30 `unchanged` replies. Plan ends when the task node is visible. Replay ends when the selected trace finishes and shows its empty state. RPC counts include new `teams.*` replies per stage. p95 uses the nearest rank. [夹具 / Fixture](../../../qa/nsh_s2_shell/README.md#teams-workspace--团队工作台)

| 指标 / Metric | 基线 / Baseline | 本轮 / Current |
|---|---:|---:|
| 打开看板，按各版运行顺序 / Board opening in per-version run order | 6,373.82 / 1,374.44 / 357.87 ms | 1,357.67 / 357.62 / 358.64 ms |
| 90 次刷新 p50 / Refresh p50, 90 samples | 49.96 ms | 49.96 ms |
| 90 次刷新 p95 / Refresh p95, 90 samples | 53.27 ms | 52.17 ms |
| 快照帧区间 / Snapshot frame range | 577–581 B | 570–574 B |
| `unchanged` 帧区间 / Frame range | 331–336 B | 324–329 B |
| 计划可用 p50 / p95，3 次 / Plan ready p50 / p95, 3 samples | 58.21 / 58.95 ms | 59.14 / 59.15 ms |
| 计划 RPC / Plan RPCs | 1 `teams.list_tasks` | 1 `teams.list_tasks` |
| 回放可用 p50 / p95，3 次 / Replay ready p50 / p95, 3 samples | 99.03 / 99.43 ms | 99.06 / 99.08 ms |
| 回放 RPC / Replay RPCs | 2 `journal.list`, `trace` | 2 `journal.list`, `trace` |
| Team 生产模块，10 个文件 / Team production modules, 10 files | 1,909 lines | 1,996 lines (+87, +4.56%) |

看板刷新、计划与回放的中位数接近，打开看板的三个样本波动较大。139.88× 出现在 1,000 个任务的计划模型。功能恢复增加了 Team 生产模块行数，未达到减半目标。行数使用 `git ls-files 'interfaces/panel/modules/Team*.tsx' interfaces/panel/modules/teamTasks.ts` 固定文件集合。 / Median refresh, Plan, and Replay times are close, and the three board-opening samples vary widely. The 139.88× result comes from the 1,000-task Plan model. The restoration increased production module lines, so the 50% reduction target was unmet. The line count uses the fixed file set from `git ls-files 'interfaces/panel/modules/Team*.tsx' interfaces/panel/modules/teamTasks.ts`.

## 最终验证 / Final verification

- `nsh check interfaces/panel`、Web 包、原生 bundle 和 `aleph-nsh-shell` 构建通过。构建使用与 Web 运行时匹配的 `wasm-bindgen 0.2.129`。 / Type checking, the Web package, the native bundle, and `aleph-nsh-shell` built successfully. The Web build used `wasm-bindgen 0.2.129` to match the runtime.
- `nsh test interfaces/panel` 最终全量 519/519 通过。`--filter Teams` 18/18，`--filter 'Task activity'` 和 `--filter 'Team details'` 各 1/1。首轮验证中的记忆星云超时在单项重跑与最终全量中均未复现。 / The final full Panel suite passed 519/519. Teams passed 18/18. Task activity and team details each passed 1/1. A Memory Nebula timeout from the initial suite did not recur in its focused rerun or the final full suite.
- 真实 Gateway 的 `--teams-workspace` 1100 px、390 px，以及 `--team-task-activity` 1100 px 通过。宽、窄两轮记录各页截图、V1 RPC 和权限边界。`--observation` 在两版均验证了快照恢复、任务状态回读与宽屏拖动。 / The live Gateway passed `--teams-workspace` at 1100 px and 390 px, and `--team-task-activity` at 1100 px. The wide and narrow runs recorded page screenshots, V1 RPCs, and authorization boundaries. `--observation` verified snapshot recovery, task state readback, and wide drag and drop in both builds.
- macOS 原生 NSH `.app` 通过系统辅助功能打开 Overview、Kanban、Plan、Replay、ACP Workers。真实 Desktop IPC 读到任务 `paused → pending`，并验证成员数、运行耗时、选中任务的退出日志与置信度。Linux、Windows 原生宿主未运行。 / The native macOS NSH `.app` opened all five destinations through macOS accessibility. Real Desktop IPC returned `paused → pending`, and the probe verified member count, run duration, and the selected task's exit journal and confidence. Linux and Windows native hosts were not exercised.

原始证据保存在工作树内 `graphify-out/teams-qa/`，包括 `release-plan-model.json`、`release-profile-{baseline,recovered}-{1,2,3}/web-report.json`、`release-workspace-{1100,390}/`、`release-team-task-activity/`、`release-observation/`、`release-observation-baseline/` 和 `release-native-recheck/report.json`。已跟踪的复现入口见 QA 说明。 / Raw evidence is under `graphify-out/teams-qa/` in the worktree, including the model samples, paired Web reports, Gateway screenshots, and macOS report. The QA instructions link the tracked reproduction tools. [QA](../../../qa/nsh_s2_shell/README.md#teams-workspace--团队工作台)

| 构建产物 / Artifact | SHA-256 |
|---|---|
| 共用 Gateway / Shared Gateway | `b7beb1f14df00a564f04c3c9474788e9bd182fe7a0c00ac6b27d5118b03514f0` |
| 原生宿主 / Native shell | `93193f49e919df709090718257162b1c39316d2a70f0342cb85945981ab0aa32` |
| 原生 bundle / Native bundle | `d7a0c99d6e13ffdf6e7a4ea4a68a75d620c62e58e95b48057b439872642eaf21` |
