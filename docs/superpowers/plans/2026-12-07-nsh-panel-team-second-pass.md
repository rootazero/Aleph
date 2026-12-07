# NSH Teams 第二轮恢复实施计划 / NSH Teams second-pass implementation plan

[验收与测量 / Verification and measurements](../runs/2026-12-07-nsh-panel-team-second-pass.md)

**Goal:** Restore the missing Team fields, status cues, and interactions identified against `4cc118298`. / 恢复 `4cc118298` 中仍缺失的团队字段、状态提示和交互。

**Architecture:** Use the existing shared Panel primitives and the already mounted Gateway APIs. Keep authorization, lifecycle and application state in Rust Core. / 复用共享 Panel 控件和已挂载的 Gateway API，Rust Core 继续掌握授权、生命周期和应用状态。

**Tech Stack:** NSH TSX, Protocol v1, Rust Core, native Desktop IPC, and Chromium QA. / NSH TSX、Protocol v1、Rust Core、原生 Desktop IPC 和 Chromium 验证。

**Spec:** [Team second-pass design / 第二轮恢复设计](../specs/2026-12-07-nsh-panel-team-second-pass-design.md).

## Global constraints / 全局约束

- Work in `restore/nsh-panel-team-second-pass` under `.worktrees/`. / 在 `.worktrees/` 下的独立分支工作。
- Preserve mounted capabilities and use the same Team workspace from the main Panel and conversation sidebar. / 保留已挂载的 Capability，以及主 Panel 和会话侧栏的共享工作台。
- Use `47ebd4f1b2` as a runnable baseline. Measure like-for-like behavior and retain raw evidence. / 使用 `47ebd4f1b2` 作为运行基线，对照相同行为并保留原始记录。

## Review focus / 重点验证

- A disbanded team remains distinguishable from an active team. A known zero member count renders as zero. / 区分活跃与已解散团队，已知成员数为零时显示零。
- An unassigned task and zero confidence render explicitly. / 无负责人和零置信度明确可见。
- A delayed replay reply after switching tasks or scope cannot populate the new selection. / 切换任务或连接后，旧回复不能填入新选择。
- A dependency list beyond the canvas limit exposes every prerequisite via a focusable control. / 超出画布上限仍可通过可聚焦控件检查全部依赖。
- Worker connection failure and denial are reported and do not leave actionable stale rows. / 执行器读取失败或权限撤回时有提示，旧行不能继续操作。

### Task 1 / 左栏和概览

**Files:** `interfaces/panel/modules/TeamNavigation.tsx`, `TeamDirectory.tsx`, `teamTasks.ts`, `interfaces/panel/App.test.tsx`.

**Interfaces:** `TeamSummary.member_count?: number`, `taskStatusColor(status: string): string`, and existing `TeamDirectory` / `Teams` callbacks. Consume `teams.list` and the mounted `readTasks(teamId)`.

- [x] Assert that active and disbanded rows can be distinguished, `0 members` is visible, and overview task rows include title, owner and status across pages. / 检查团队状态、零成员和分页后的逐项任务。
- [x] Reuse `NavigationRow` and the shared task status definition. Replace aggregate-only overview content with ordered rows and bounded paging. / 复用导航行和任务状态定义，在汇总下恢复分页任务清单。
- [x] Run `nsh test interfaces/panel --filter 'Teams overview'`. / 运行概览定向验证。

### Task 2 / 任务活动、回放和计划

**Files:** `interfaces/panel/modules/TeamTaskActivity.tsx`, `TeamHistory.tsx`, `teamTasks.ts`, `interfaces/panel/App.test.tsx`.

**Interfaces:** `teamTaskTimestamp(value: unknown): number | undefined`, `formatTeamTaskTime(value: unknown, chinese: boolean): string | undefined`. Selected replay receives `journal` from the existing `teams.task.trace` reply. The team journal index supplies row markers.

- [x] Extend fixtures to assert actor, run status, journal timestamp and `0%`, artifact title/type, activity duration, and preserved timestamps. Assert that late trace replies cannot replace current content. / 覆盖角色、运行状态、日志时间与零置信度、产物、耗时及过期回复。
- [x] Parse Unix seconds and ISO timestamps consistently and reuse the parsed order. Render replay data from the selected trace. Restore plan status cues, compute graph and lookup once per task snapshot, and list prerequisites through a selectable plan node when the canvas omits arrows. / 统一时间读取，使用选中任务的 trace，恢复计划状态提示和大图依赖查看。
- [x] Run `nsh test interfaces/panel --filter Teams`. Confirm task-plan and replay permission and reconnect tests. / 运行 Teams 回归并确认授权和重连回归。

### Task 3 / ACP 执行器与验收

**Files:** `interfaces/panel/modules/TeamWorkers.tsx`, `interfaces/panel/App.test.tsx`, `qa/nsh_s2_shell/web-panel.cjs` or its existing Teams driver, `qa/nsh_s2_shell/README.md`, `docs/reference/{FEATURE_LOCATOR,SUBSYSTEM_ROUTING}.md`, and the run receipt under `docs/superpowers/runs/`.

- [x] Use `PanelAction` and the shared card treatment for ACP sessions. Preserve refresh, cancel, shutdown, errors and existing idempotency. Run the Workers behavior test. / 执行器采用共享控件，验证刷新、取消、关闭、错误和幂等。
- [x] Build both Panel packages and use existing fixtures for a real Gateway, 1100 px and 390 px, and the native host over Desktop IPC. Preserve measured sample distributions and check fixture outcomes before comparing. / 构建两类包，用真实 Gateway 验证双视口和原生 IPC，对比前确认两版达到相同结果。
- [x] Run type checks and the full Panel suite. Update the reference and QA docs using verified paths and commands. Review independently, check the diff, and commit on the isolated branch. / 运行类型检查和全套 Panel 测试，校对文档，独立审阅并提交隔离分支。
