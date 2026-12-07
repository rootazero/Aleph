# NSH Agents 实测记录 / NSH Agents measurement record

## 原生交互 / Native interaction

基线为 `673504549d2d49912beb8cf693c05491c3e692bc`，候选为 `119e7ad2bc052e41eed694cf8a441fcb3dbfa4d4`。同一台 macOS 27.2.1 arm64 主机使用 NSH 0.8.0 (`9a8afff`)，经私有 Desktop IPC 连接真实 Gateway。两档宽度分开启动，基线和候选各有独立构建，并使用同一个 AX 辅助程序。每项操作预热 10 次，测量 30 次。从调用 Accessibility 按压命令开始计时，首次观察到目标状态时结束。请求计数前后各等待 150 ms，这两段等待不计入延迟。复跑入口见 [Agents 工作区回放](../../../qa/nsh_s2_shell/README.md#agent-workspace-files--agent-工作区文件)。

The baseline was `673504549d2d49912beb8cf693c05491c3e692bc` and the measured candidate was `119e7ad2bc052e41eed694cf8a441fcb3dbfa4d4`. Both used NSH 0.8.0 (`9a8afff`) on the same macOS 27.2.1 arm64 host, with a real Gateway on private Desktop IPC. Each viewport used a separate launch. Both independently built revisions used the same AX helper. Each action had 10 warmups and 30 measurements. Latency runs from invoking the Accessibility press command until the target state appears. The 150 ms settling windows around the RPC counters are outside the latency window.

| 宽度 / Width | 操作 / Action | 基线 / Baseline P50 / P95 (ms) | 候选 / Candidate P50 / P95 (ms) | 每次 Core RPC / Core RPCs per action |
| --- | --- | ---: | ---: | ---: |
| 1200 pt | 筛选 / Filter | 101.1 / 114.9 | 111.2 / 127.6 | 0 → 0 |
| 1200 pt | 切换智能体 / Select agent | 102.9 / 121.0 | 137.0 / 161.3 | 1 → 1 |
| 1200 pt | 打开文件页 / Open Files | 118.8 / 131.1 | 132.4 / 151.6 | 1 → 1 |
| 390 pt | 筛选 / Filter | 103.5 / 123.7 | 103.6 / 115.6 | 0 → 0 |
| 390 pt | 切换智能体 / Select agent | 103.5 / 121.4 | 134.7 / 147.2 | 1 → 1 |
| 390 pt | 打开文件页 / Open Files | 114.9 / 139.0 | 130.7 / 150.7 | 1 → 1 |

筛选中位数在 390 pt 基本持平，其他五项增加约 10–34 ms。增幅最大的操作是切换智能体，1200 pt 和 390 pt 分别增加 33.1% 和 30.1%。每项操作观察到的 Core 请求次数均持平。

Median filter latency was effectively flat at 390 pt, with increases of about 10–34 ms in the other five measurements. Selecting an agent had the largest increase at both widths, 33.1% at 1200 pt and 30.1% at 390 pt. Observed Core request counts stayed the same for every action.

390 pt 的补充诊断使用较早的 `b8e260f543` 构建和单独的 AX 辅助程序。相较基线，筛选、切换和打开文件页的 AX 目标查找中位数分别变化 −1.1、−0.8、+2.5 ms。切换和开页在查找之后分别增加约 24.1 和 15.5 ms，包含输入派发、渲染和 AX 结果观察。

A separate 390 pt diagnostic used the earlier `b8e260f543` build and an instrumented AX helper. Compared with baseline, lookup medians changed by −1.1, −0.8, and +2.5 ms for filtering, selection, and Files. The median after lookup increased by about 24.1 ms for selection and 15.5 ms for Files, including input dispatch, rendering, and AX observation.

基线原始数据位于工作树 `graphify-out/nsh-agents-qa/unlocked-baseline/` 的 `benchmark-1200/` 与 `benchmark-390-retry/`。候选原始数据位于 `graphify-out/nsh-agents-qa/final-grouped/` 的 `benchmark-1200/` 与 `benchmark-390-window-diagnostic/`。各目录的 `run.json` 记录构建和辅助工具的 SHA-256，`benchmark.json` 保存逐次观测。AX 窗口消失导致的中断以及未完成的分段试跑均排除。

Raw data resides in the four run directories above under the worktree's `graphify-out/nsh-agents-qa/`. Each `run.json` records the build and helper digests, and each `benchmark.json` contains the individual observations. The comparison excludes attempts interrupted when the AX window disappeared and the incomplete split-run trial.

## 源码口径 / Source size scope

历史统计来自 `4cc118298` 的宽屏目录和详情 Rust 源文件。现行统计仅计六个智能体 TSX 模块。共享改动另计本次修改的十个生产文件，涵盖 Chat、Sessions、调度、Trace、Shell、SDK 和标签页样式。测试、构建产物与文档独立于源码统计。

The historical count covers the wide directory and detail Rust sources at `4cc118298`. The current Agents count covers six TSX modules. The shared count covers the ten production files this work touched across Chat, Sessions, scheduling, Trace, Shell, SDK, and tab styling. The source counts exclude tests, build outputs, and docs.

| 统计范围 / Scope | 基线 / Baseline lines / bytes | `119e7ad2bc` lines / bytes |
| --- | ---: | ---: |
| 智能体 TSX / Agents TSX | 839 / 38,242 | 1,059 / 54,230 |
| 本次涉及的共享生产文件 / Shared production files changed in this work | 4,610 / 211,050 | 4,916 / 228,597 |
| 历史宽屏 Rust / Historical wide Rust | 1,602 / 77,190 | — |

| 共享 Panel 产物 / Shared Panel output | `673504549d` bytes | `119e7ad2bc` bytes |
| --- | ---: | ---: |
| `bundle.js` | 1,622,862 | 1,654,082 |
| `bundle.nshc` | 8,680,450 | 8,826,862 |

## 平台与提交范围 / Platform and revision scope

最终产品提交 `119e7ad2bc` 通过私有 Desktop IPC 冒烟和 1200 pt、390 pt 两档原生回放。回放验证侧栏与详情的实际位置、双向宽窄切换、五个页面、生命周期、设置与文件回读、会话筛选、Cron，以及真实 `file_write`、`file_edit` 的实时 Trace 和按任务 ID 回放。原生记录位于工作树 `graphify-out/nsh-agents-qa/final-grouped/native-{1200,390}/` 与 `ipc-smoke.log`。

Product revision `119e7ad2bc` passed private Desktop IPC smoke and native replay at 1200 and 390 pt. Replay verified pane geometry, resizing in both directions, the five pages, lifecycle management, settings and file read-back, session filtering, Cron, and live and task-ID replay of Trace for real `file_write` and `file_edit` calls. Native evidence lives in the worktree paths above.

同一产品提交的 Chromium/TLS 回放通过 22 个场景，覆盖普通成员的授权读与拒绝、默认模型和访问名单清空后的 Core 回读、文件编辑与创建、技能和团队、生命周期及 Cron 作用域。报告位于 `graphify-out/nsh-agents-qa/final-grouped/web/web-report.json`。

Chromium/TLS passed 22 scenarios on the same product revision, covering member read grants and denials, Core read-back after clearing model and access fields, file editing and creation, skills and teams, lifecycle management, and Cron scope. The Web report is in the worktree path above.

独立复核覆盖写入后权限撤销、重新授权后的草稿状态，以及 Chat 附件额度在重新挂载和切换会话时的结算。15 项应用用例与 6 项附件单元用例通过。

Independent re-review covered authorization revoked after a write, draft state after access is restored, and Chat attachment limits across remounts and session changes. All 15 app cases and 6 attachment unit cases passed.

最终产品构建通过 `nsh check`，完整 Panel 测试 438/438，Web 宿主测试 52/52。日志位于 `graphify-out/nsh-agents-qa/final-grouped/`。

The final product build passed `nsh check`, all 438 Panel tests, and all 52 Web host tests. Logs are in the worktree directory above.

## 边界行为 / Remaining edge cases

- 系统文件选择器若在发起它的 Chat 页面已销毁后才返回，结果可能被丢弃。已经入草稿的文字和附件按连接代次与会话保留。 / A file picker result can be discarded if it returns after its originating Chat has unmounted. Text and attachments already in the draft persist by connection generation and session.
- 目录写入失败若与绑定读取重叠，按通道筛选可能暂时缺少结果。刷新目录可恢复。 / A failed directory write can interrupt an overlapping binding read and temporarily leave channel filtering incomplete. Refreshing the directory recovers it.
- 智能体及详情页选择由已挂载的 NSH 工作区维护。旧 Tauri 的 `/agents/{id}/{tab}` 书签属于历史路由。 / The mounted NSH workspace owns Agent and detail-page selection. The old Tauri `/agents/{id}/{tab}` bookmarks belong to the historical route.
