# Shell #29 请求端 Panel 验证 / Request-side Panel verification

2026-12-13 · 基线 / Base `91e22d2a7b71d6b3c5fcac8ca82524fe8c48fe45` · 实现 / Implementation `6555ca3268` · `codex/shell-authority-live-panel`

## 请求详情与恢复 / Request details and recovery

现有审批卡显示受控操作、主机、来源、范围和发起入口。Core 提供 `requester`、`target`、`impact` 时，卡片附上请求人、目标和影响。旧 Gateway 的记录仍可显示。请求详情缺失、为空或类型不符时省略对应行。解析只保留公开字段，状态和操作仍按既有枚举读取。 [Panel 审批卡](../../../interfaces/panel/modules/chat/ExecutionApprovals.tsx)

The existing card displays the controlled operation, host, source, scope and origin. It adds the requester, target and impact when Core supplies `requester`, `target` and `impact`. Older Gateway records still render. Absent, blank or invalid details are omitted. Parsing keeps the public fields and validates the state and operation against the existing enums. [Panel approval card](../../../interfaces/panel/modules/chat/ExecutionApprovals.tsx)

等待时，卡片说明需要绑定操作员和执行主机上的可信桌面，并引导从配对 Panel 重试交接。系统确认阶段显示正在等待该操作员。Panel 通过既有 `exec.native.control` 提交重试或取消，并从 `exec.approvals.pending` 读回状态。Core 负责判定当前操作员、权限和授权结果。 [Shell 续办要求](../plans/2026-12-13-shell-authorization-handoff.md)

While the request waits, the card identifies the bound operator and trusted desktop on the execution host as the prerequisites and directs the requester to retry the handoff from the paired Panel. During consent it reports that the bound operator must respond. Panel sends retry or cancel through the existing `exec.native.control` and reads back state through `exec.approvals.pending`. Core determines the current operator, permissions and authorization outcome. [Shell handoff requirements](../plans/2026-12-13-shell-authorization-handoff.md)

## 验证 / Verification

在 macOS 使用 NSH 0.8.0 (`9a8afff`)。冷构建限制为一个 Cargo 作业，Panel 测试文件串行执行。 [Panel 回归](../../../interfaces/panel/modules/chat/ExecutionApprovals.test.tsx)

Validation used NSH 0.8.0 (`9a8afff`) on macOS. The cold build used one Cargo job and Panel test files ran serially. [Panel regression](../../../interfaces/panel/modules/chat/ExecutionApprovals.test.tsx)

| 检查 / Check | 结果 / Result |
| --- | --- |
| `nsh test interfaces/panel` | 730 项全部通过，用时 30 分 53 秒。 / All 730 tests passed in 30 min 53 s. |
| 字段投影先红后绿 / Public field projection | 基线 2 通过、1 失败，旧解析把额外字段和错误类型留在卡片对象中。候选 3 通过。 / Baseline 2 passed and 1 failed because the parser retained extra fields and invalid types. Candidate 3 passed. |
| `CARGO_BUILD_JOBS=1 nsh check interfaces/panel` | 通过，退出 0。NSH 报告现有 Rust 导出缺少注释。 / Passed with exit 0. NSH reported existing Rust exports without doc comments. |
| `node --test interfaces/panel/web/host.test.mjs interfaces/panel/modules/nebulaViewport.test.mjs` | 68 通过、0 失败。 / 68 passed, 0 failed. |
| 独立 NSH Web 包与真实 Chrome / Isolated NSH Web package and Chrome | 基线因缺少请求人而失败。候选使用 Chrome 158.0.8127.109，1024 × 844 和 390 × 844 均通过。124 字符的连续目标分别换行至 2 行和 3 行，均在卡片内。 / The baseline failed on the absent requester. The candidate passed at both viewports on Chrome 158.0.8127.109. The unbroken 124-character target wrapped to two and three lines respectively inside the card. |

Chrome 夹具检查按钮可访问名称、Tab 焦点、Enter 操作和状态的 `aria-live="polite"`。同一流程故障注入重试拒绝和读回失败，经刷新恢复到等待，再经重试进入等待操作员确认，最后取消。合成私密标记未在卡片、浏览器控制台或页面错误中出现。浏览器只连接本机回环的静态夹具服务器，所有响应均来自独立测试夹具。

The Chrome fixture checked accessible button names, Tab focus, Enter activation and the status region's `aria-live="polite"`. It injected retry rejection and readback failure, recovered to the waiting state via refresh, then retried into consent and canceled. The synthetic private marker was absent from the card, browser console and page errors. Chrome connected to the local loopback static server and all responses came from the isolated fixture.

本工作树的日志、JUnit、浏览器验证脚本和夹具位于 Git 忽略的 `target/shell-authority-live-panel/`。其中 `red-unit.txt` 和 `green-unit.txt` 记录字段投影对照，`web-fixture-red.txt` 和 `web-fixture.txt` 记录浏览器基线及候选的几何测量和交互结果。

Logs, JUnit output, the browser harness and fixtures live under the ignored `target/shell-authority-live-panel/` directory in this checkout. `red-unit.txt` and `green-unit.txt` record the projection regression. `web-fixture-red.txt` and `web-fixture.txt` record the browser baseline and the candidate's geometry and interaction results.

## 未验项 / Outstanding verification

本轮验证覆盖请求端展示与恢复。实际 Gateway 对新字段的生产投影、绑定操作员的正式签署桌面交接、系统同意和执行结果仍待集成实测。无障碍结论来自键盘和浏览器语义检查，实机读屏器尚未复验。 [正式环境终验](../plans/2026-12-13-shell-authorization-handoff.md)

This run covers the request-side display and recovery. Production Gateway projection of the new fields, handoff to a bound operator on an officially signed desktop, OS consent and operation results remain to be verified in integration. Accessibility evidence comes from keyboard and browser semantics. Physical screen-reader verification remains open. [Signed environment acceptance](../plans/2026-12-13-shell-authorization-handoff.md)
