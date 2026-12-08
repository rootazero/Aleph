# NSH Teams 残余恢复验收 / NSH Teams residual parity verification

历史行为以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的 Tauri / Leptos Panel 为参考，测量基线为本轮起点 `2dc11e414f`，候选产物来自 `d9e6b5ddcb`。在独立分支 `restore/nsh-teams-residual` 验证。逐菜单历史对照、参考项目与取舍见设计记录。 / The Tauri / Leptos Panel at `4cc118298a232ae0f442c85806f3aec70f9b0106` is the interaction reference. Measurements compare the branch starting point `2dc11e414f` with the product revision `d9e6b5ddcb`. Verification ran in the isolated `restore/nsh-teams-residual` branch. The design records the historical comparison per destination, reference projects, and trade-offs. [设计 / Design](../specs/2026-12-08-nsh-teams-residual-design.md)

## 逐菜单验收 / Behavior by destination

| 区域 / Area | 本轮交互 / Current behavior |
| --- | --- |
| 左栏 / Sidebar | 显示当前团队。直接进入看板、计划或回放时会选择目录中第一个可读团队，手动选择和有效的恢复目标优先。目录迟到时保留用户进入的页面。 / Show the current team. Opening Kanban, Plan, or Replay directly selects the first readable team. An explicit selection or a valid restored observation takes precedence. A delayed directory preserves the requested page. |
| 概览 / Overview | 区分首次加载、刷新、空目录和失败。模板显示建议成员与默认目标，空白名称不能提交，空目标交给 Core。 / Distinguish initial loading, refresh, empty results, and failure. Templates show the suggested roster and default goal. Blank names block submission and Core supplies an omitted goal. |
| 看板与详情 / Kanban and detail | 新建表单上的标题必填，说明字段引导填写验收标准。状态动作在读回确认期间标明所属任务。 / The create form requires a title and prompts for acceptance criteria. Status updates identify the affected task while awaiting readback. |
| 计划 / Plan | 刷新期间保持选中任务，随后按 ID 关联新数据。读取拒绝时清空详情。 / Keep the selected task during refresh, then rebind it by ID. A denied read clears the detail. |
| 回放 / Replay | 恢复审计轨迹说明与选任务提示。刷新期间保持详情和窄屏返回操作，移除任务或撤销访问时清空数据，过期 trace 受代次检查约束。 / Restore audit-trail guidance and the task-selection prompt. Refresh keeps the detail and compact Back action visible. Removal or withdrawal clears the data, and generation checks fence stale traces. |
| ACP 执行器 / ACP Workers | 恢复页面说明与空态 `acp_delegate` 提示，取消和关闭仍沿用 Core 管理动作。 / Restore the page description and the `acp_delegate` empty-state guidance. Cancel and shutdown keep using the Core administrator methods. |

Plan 与 Replay 从选中任务信号派生 ID。空目标、任务写入幂等键、目录和 trace 授权继续走既有 Core 请求。 / Plan and Replay derive the current ID from the selected task signal. The omitted goal, task write idempotency key, and directory and trace authorization continue through the existing Core requests. [Teams](../../../interfaces/panel/modules/Teams.tsx) · [Plan / Replay](../../../interfaces/panel/modules/TeamHistory.tsx) · [Gateway](../../reference/GATEWAY.md#teams-workspace--团队工作台)

对 10 个 Team 生产模块与 5 个 Gateway 文件做同范围 Graphify 更新，273 → 274 个节点、668 → 672 条边。 / The focused Graphify update covers the same ten Team production modules and five Gateway files on both revisions, with 273 → 274 nodes and 668 → 672 edges.

## 实际测量 / Live measurements

两版 Web 使用同一台 Linux、同一个当前 Core 可执行文件、NSH 0.8.0 (`9a8afff`) 和 Chrome 158.0.8127.18。基线包在改动生产代码前独立构建。使用真实 TLS Gateway、同样的夹具数据和各自新建的会话。性能夹具只有一个可见任务。每个宽度七组，逐组交换先后顺序。看板从打开 Team 模块计时到示例任务可见，计划到节点可见，回放到选中任务的 trace 就绪。每个会话刷新 30 次，先取该会话的中位数再聚合。倍率取各对 `基线耗时 / 当前耗时` 的中位数。 / Both Web packages use the same Linux machine, current Core executable, NSH 0.8.0 (`9a8afff`), and Chrome 158.0.8127.18. The baseline was built independently before editing the production sources. Each run uses a fresh session against the real TLS Gateway with identical fixture data that contains one visible task. Each width has seven pairs, alternating order. Board timing runs from opening Teams until the fixture task is visible, Plan until the node is visible, and Replay until the selected trace is ready. Each session contributes the median of 30 refreshes. Speedup is the median of the paired baseline/current ratios. [夹具 / Fixture](../../../qa/nsh_s2_shell/README.md#teams-workspace--团队工作台)

两版共完成 28 个浏览器会话及 840 次刷新。下表耗时为会话中位数，括号内为该版本七个会话的最小值和最大值，单位毫秒。 / Both versions completed 28 browser sessions and 840 refreshes in total. The table reports the median and the minimum and maximum across seven sessions per version, in milliseconds.

| 宽度 / Width | 操作 / Action | 基线 / Baseline (ms) | 当前 / Candidate (ms) | 配对倍率 / Paired ratio |
| ---: | --- | ---: | ---: | ---: |
| 1100 px | 打开看板 / Open Kanban | 355.89 (327.43–370.09) | 350.13 (341.29–381.69) | 0.962× |
| 1100 px | 看板刷新 / Refresh Kanban | 50.11 (49.81–51.39) | 49.86 (48.92–50.17) | 1.002× |
| 1100 px | 打开计划 / Open Plan | 90.99 (66.40–101.43) | 97.80 (70.16–131.71) | 0.996× |
| 1100 px | 打开回放 / Open Replay | 126.81 (124.10–147.26) | 129.08 (117.07–154.13) | 1.008× |
| 390 px | 打开看板 / Open Kanban | 1235.83 (1194.23–1272.99) | 1218.35 (1181.99–1270.09) | 0.998× |
| 390 px | 看板刷新 / Refresh Kanban | 49.65 (49.47–50.29) | 49.90 (49.56–50.29) | 0.996× |
| 390 px | 打开计划 / Open Plan | 141.82 (120.27–159.79) | 144.41 (127.23–182.39) | 0.995× |
| 390 px | 打开回放 / Open Replay | 185.21 (179.89–203.71) | 175.95 (165.80–221.17) | 1.075× |

两版打开看板均有 2 次 Team RPC，单次刷新和打开计划各 1 次，打开回放 2 次。首份看板任务回包为 569–580 B，无变更刷新为 323–334 B，区间汇总两版与两个宽度。390 px 回放配对倍率为 1.075×，两版耗时区间重叠。配对倍率整体在 0.962–1.075×，本轮未达到 100× 提速目标。 / Both versions made two Team RPCs to open Kanban, one to refresh it, one to open Plan and two to open Replay. Across versions and widths, the first Kanban task reply was 569–580 B and unchanged refresh replies were 323–334 B. Compact Replay showed a paired ratio of 1.075× with overlapping latency ranges. Paired ratios ranged from 0.962 to 1.075×, short of the 100× target.

| 范围 / Scope | 基线 / Baseline | 当前 / Candidate | 变化 / Delta |
| --- | ---: | ---: | ---: |
| 10 个 Team 生产文件 / 10 Team production files | 2,054 行 / lines | 2,106 行 / lines | +52 (+2.53%) |
| Web 包全部 109 个文件 / All 109 Web package files | 23,040,615 B | 23,042,339 B | +1,724 B (+0.0075%) |
| 主 JavaScript Brotli 产物 / Primary JavaScript Brotli asset | 247,066 B | 247,792 B | +726 B |
| 主 WebAssembly Brotli 产物 / Primary WebAssembly Brotli asset | 2,671,046 B | 2,668,692 B | −2,354 B |

行数按下列固定文件集计算，包含空行与注释。本轮行数增加 2.53%，未达到减半目标。文件集为 `Teams.tsx`、`TeamNavigation.tsx`、`TeamDirectory.tsx`、`TeamDetails.tsx`、`TeamBoard.tsx`、`TeamTaskCreate.tsx`、`TeamTaskActivity.tsx`、`TeamHistory.tsx`、`TeamWorkers.tsx`、`teamTasks.ts`。 / The fixed file set includes blank lines and comments. Its line count grew by 2.53%, short of the target to halve it.

## 验证与复核 / Acceptance and checks

- 两个宽度的 `--teams-workspace` 和 `--team-task-activity` 共四次真实 TLS Chromium 验收通过。各次工作台回放记录 47 个 `teams.*` RPC 回包和 3 次空载荷的目录失效。首份目录交付前可进入 Plan，交付后仅请求 `s4-owned`。越权 trace 和 journal 均返回 `-32009`。另验证写入幂等、任务活动、确认删除和跨连接目录刷新。 / All four live TLS Chromium runs of `--teams-workspace` and `--team-task-activity` passed across both widths. Each workspace replay recorded 47 `teams.*` RPC replies and three directory invalidations with empty payloads. Plan opens before the first directory reply is delivered and reads only `s4-owned` after delivery. Foreign trace and journal reads both returned `-32009`. The runs also exercised write idempotency, activity, confirmed deletion, and cross-connection directory refresh.
- Linux 原生 NSH 使用显式 Wayland 后端、AT-SPI 与真实 Unix Desktop IPC，在宽屏访问五页，在 Core 中回读暂停和恢复状态，并以已启用的 ACP 服务验证空会话列表及委派指引。已运行的 ACP 会话取消和关闭由定向 Panel 测试覆盖。此轮原生验证覆盖 Linux，macOS 和 Windows 的原生宿主未实测。 / Native Linux NSH ran with the explicit Wayland backend, AT-SPI, and real Unix Desktop IPC. It visited the five destinations in the wide layout, read back pause and resume from Core, and verified the empty session list and delegation guidance with ACP enabled. Focused Panel tests cover cancel and shutdown for existing ACP sessions. Native verification in this pass covered Linux. macOS and Windows native hosts were untested.
- 基线负例确认了两处差异，直接进入计划时缺少 `Layer 1`，刷新回放时丢失 `Back to replay tasks`。当前版本直接进入计划时显示节点，回放刷新期间保留任务详情与返回操作。 / The baseline reproduced two regressions. First-entry Plan lacked `Layer 1`. Refreshing Replay removed `Back to replay tasks`. The current revision shows the node on first entry to Plan and keeps the selected detail and Back action during Replay refresh.
- `just check-gateway-wiring` 通过。最终文档审计与基线的 685 项既有失败和 24 项提示逐项相同。 / `just check-gateway-wiring` passed. The final documentation audit reported the same 685 existing failures and 24 advisories as the baseline.

- 定向 Teams 22/22、`nsh check interfaces/panel` 和 Node Web 宿主 53/53 通过。两次并行全量分别通过 611/613 和 612/613。三项超时分别涉及 Memory Diagnostics、Dashboard Trace 和 Agent Settings，均在同一候选源码下按用例名隔离复跑通过。 / The focused Teams suite passed 22/22, `nsh check interfaces/panel` passed, and the Node Web host suite passed 53/53. The two full runs with parallel workers passed 611/613 and 612/613. Three cases timed out across Memory Diagnostics, Dashboard Trace, and Agent Settings. Each passed an isolated retry on the same candidate source.

- 串行全量 `nsh test interfaces/panel -j 1` 最终通过 613/613，其中 21 项 Rust Panel 测试与 592 项 TSX 测试。 / The final serial run, `nsh test interfaces/panel -j 1`, passed 613/613, including 21 Rust Panel tests and 592 TSX tests.
- 设计、计划、验收报告及更新的参考文档共核对 40 处本地链接，`git diff --check` 通过。 / The design, plan, report, and updated references passed checks for 40 local link references. `git diff --check` passed.

原始日志、浏览器截图、产物哈希及逐样本数据位于隔离工作树的 `.superpowers/teams-residual/evidence/`。 / The isolated worktree's `.superpowers/teams-residual/evidence/` directory holds raw logs, browser screenshots, artifact hashes, and per-sample data.
