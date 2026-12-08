# NSH 团队工作台实施计划 / NSH Teams workspace implementation plan

> **For agentic workers:** Use superpowers:subagent-driven-development or superpowers:executing-plans to work through the tasks. Track the steps with the checkboxes.

**目标 / Goal**　补齐 Team 页签左栏与五个目的页的剩余历史交互。 / Close the remaining interaction gaps in the Teams navigation and five destinations.

**架构 / Architecture**　`Teams` 持有导航和团队选择。`TeamHistory` 持有计划与回放数据，按 ID 保留任务位置。模板、任务和 ACP 会话继续走共享控件与现有 `PanelSdk` 方法。 / `Teams` owns navigation and team selection. `TeamHistory` owns plan and replay data and keeps task selection by ID. Template, task, and ACP session operations use the existing controls and `PanelSdk` methods.

**技术 / Tech stack**　NSH TSX、Desktop IPC、Web Protocol V1、Rust Core。 / NSH TSX, Desktop IPC, Web Protocol V1, and Rust Core.

**规格 / Spec**　[Teams workspace parity gaps](../specs/2026-12-08-nsh-teams-residual-design.md)

## 约束 / Global constraints

- 基线用 `2dc11e414f`，历史界面用 `4cc118298`，产品修改仅进入 `restore/nsh-teams-residual`。 / Use `2dc11e414f` as the runnable baseline and `4cc118298` as the interaction reference. Land product edits only on `restore/nsh-teams-residual`.
- 保留连接作用域、当前任务写入、幂等键及失败回读。 / Preserve connection scope, existing task writes, idempotency keys, and readback after failures.
- 使用共享 Panel 控件。补齐中英文反馈。 / Use the shared Panel controls and provide feedback in English and Chinese.

## 审阅重点 / Review focus

- 目录尚未抵达时切换页面，目录返回后应选首个可见团队。 / Enter a work page while the directory is pending and select the first visible team when it returns. 任务 / Task 1.
- 已选团队在事件后消失，Panel 清除选中内容并保留概览反馈。 / When the selected team disappears after an event, clear its content and show the Overview feedback. 任务 / Task 1.
- 刷新中离开任务，迟到的 trace 不得覆盖新选择。 / Leaving a task during refresh prevents the old trace from replacing the new selection. 任务 / Task 2.
- 刷新失去权限或任务被删除，清除无效投影。 / Clear invalid content when refresh detects lost permission or removal. 任务 / Task 2.
- 空白标题及空白目标遵循必填规则和模板默认值。 / Blank input follows the required-field rules and the template's default goal behavior. 任务 / Task 3.

## 任务 1　导航与目录 / Task 1　Navigation and directory

- [ ] 在 `interfaces/panel/App.test.tsx` 把首次进入计划的现有用例改为直接进入 Plan。验证 `teams.list_tasks` 收到 `{ team_id: "team-1" }`。加覆盖延迟目录和空目录。 / Enter Plan directly in the existing test and assert the authorized task request. Cover a delayed directory and an empty directory.
- [ ] 运行 `nsh test interfaces/panel --filter Teams`。记录基线是否缺少上述操作。 / Run the Teams filter and record the missing behavior on the baseline.
- [ ] 在 `Teams.tsx` 的 `showPage(next: TeamPage)` 和已授权目录结果中连接默认选择。观察恢复和手动选择优先。将目录刷新状态传给 `TeamDirectory.tsx`，在 `TeamNavigation.tsx` 显示当前团队。 / Connect first selection in `showPage(next: TeamPage)` and when the authorized directory arrives. Prefer restored observation and explicit selection. Pass directory refresh state to `TeamDirectory.tsx` and show the current team in `TeamNavigation.tsx`.
- [ ] 重跑定向测试并提交导航与目录。 / Rerun the focused tests and commit navigation and directory.

## 任务 2　计划和回放 / Task 2　Plan and Replay

- [ ] 扩充 `App.test.tsx` 的 390 px 回放用例，挂起列表刷新并断言详情与返回按钮持续显示。覆盖迟到 trace、任务移除与权限错误。 / Hold the list refresh in the 390 px Replay test and assert that the detail and Back action remain visible. Cover late traces, task removal, and permission errors.
- [ ] 运行 `nsh test interfaces/panel --filter 'Teams replay'`。记录旧版刷新时返回列表的断言结果。 / Run the focused Replay tests and record the old detail behavior.
- [ ] 在 `TeamHistory.tsx` 的 `refresh()` 保留选择和任务列表直到新结果到达。沿现有代次失效规则重绑，失败时清除旧数据。恢复审计区说明、选任务提示与刷新状态。 / In `refresh()`, keep the selection and list until the new result arrives. Rebind under the existing generation checks and clear old data on failure. Restore the audit heading, selection prompt, and refresh feedback.
- [ ] 重跑定向测试并提交计划及回放。 / Rerun the focused tests and commit Plan and Replay.

## 任务 3　操作反馈 / Task 3　Action feedback

- [ ] 扩充 `App.test.tsx` 现有模板、看板和执行器用例。验证空白名称或标题无写入，空目标省略 `goal`，执行器空状态有委派说明。 / Extend the existing template, Kanban, and worker tests. Verify zero writes for blank required input, omit `goal` when blank, and check delegation guidance in the empty worker list.
- [ ] 在 `TeamDirectory.tsx`、`TeamTaskCreate.tsx`、`TeamBoard.tsx`、`Teams.tsx` 和 `TeamWorkers.tsx` 修改现有控件的说明、必填和操作状态。优先复用现有信号。 / Update help, required fields, and progress in the existing controls in those modules. Reuse existing signals.
- [ ] 运行 `just panel-tsx-test` 并提交操作反馈。 / Run the full Panel checks and commit the action feedback.

## 任务 4　验收与参考文档 / Task 4　Verification and references

- [ ] 使用 `qa/nsh_s2_shell/run.py` 的 `--teams-workspace`、`--team-task-activity` 和 `--teams-board-profile`。在 1100 px 和 390 px 验证真实 Gateway，交替对比两版。验证可用的 Linux 原生宿主，记录未运行的平台。 / Run the real Gateway fixtures at 1100 and 390 px, alternate both versions for the profile, and verify the available Linux desktop host. Record platforms that were not exercised.
- [ ] 使用 `git ls-files` 固定 Team 生产源码范围。报告行数、Web 包体积、样本、延迟区间和 RPC 数。刷新 Team 代码图谱。 / Fix the production source set with `git ls-files`. Report lines, Web package size, sample counts, latency spread, and RPC counts. Refresh the Teams code graph.
- [ ] 更新 `docs/reference/FEATURE_LOCATOR.md`、`docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/GATEWAY.md` 对应段落。提交实测报告，检查链接和 `git diff --check`，确认工作树干净。 / Update the relevant reference sections. Commit the verification report, check links and whitespace, and verify a clean worktree.
