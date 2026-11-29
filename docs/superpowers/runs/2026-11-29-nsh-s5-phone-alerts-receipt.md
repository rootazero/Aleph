# NSH S5 Phone Alerts 执行审批回执 / Phone Alerts execution approval receipt

**2026-11-29 · 候选入口 / Candidate entry** `/v1/panel/#/more/alerts`

旧 Leptos `/more/alerts` 由 `PhoneAlerts` 渲染。NSH 在紧凑布局的 More 菜单提供 Alerts，通过共享 `ExecutionApprovals` 呈现 `exec.approvals.pending` 返回的审批，并复用 `exec.approval.resolve`。连接成功且有可用模块时，紧凑布局读取一次待审批列表。More 的数量和 Alerts 列表共享同一份状态，收到审批事件后刷新。Chat 仍按当前会话过滤，Core 继续持有会话授权和可用决策。/ The compact NSH route reuses the Chat approval component. On a connected compact layout with available modules, More and Alerts share one pending list, refreshed on approval events. Chat still filters to its selected conversation, and Core owns session admission and allowed decisions.

- `just panel-tsx-test` 通过 163 项 NSH 测试、类型检查与 45 项 Web 宿主测试。`just panel-tsx-web` 完成打包。/ 163 NSH tests, the type check, 45 Web host tests and Web packaging passed.
- `qa/nsh_s2_shell/run.py --web-only --phone-alerts` 使用 Chromium 的 390 × 844 viewport。直连 TLS 与受信反代均从 More 打开 Alerts，验证浏览器后退及前进，点击 `Allow once`，核对对应的 Core 审批回执、列表清空与隔离工作区内唯一文件的精确内容。/ Both runs navigated through More, restored the overlay through browser history, matched the approval ID and decision to the successful Core reply, and verified the approval disappeared and produced the expected file bytes exactly once.
- 直连 / Direct `web-report.json` `/tmp/aleph-s5-phone-alerts-direct/web-report.json` · SHA-256 `2af3893e2047df6651e44e27c9bbc59c0d916127c5fed4b30090f315e8926dfb`.
- 受信反代 / Trusted proxy `web-report.json` `/tmp/aleph-s5-phone-alerts-proxy/web-report.json` · SHA-256 `a02360f619ee5fb6f5436818dbed7acf31efd422785da6c8760cbb93006e6aa8`.
- Core SHA-256 `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` · Web index SHA-256 `4130fc438c086e810a1d5a72ce2de0c14c28564e6db6e4d39856928bc95ae4c8`.

## 待审批数量复验 / Pending count verification

- `just panel-tsx-test` 通过 163 项 NSH 测试、类型检查与 45 项 Web 宿主测试，`just panel-tsx-web` 完成打包。Panel 测试覆盖打开 Alerts 无额外读取、Core 返回的全局审批、处理审批后更新和其他审批事件触发刷新。/ Panel tests cover opening Alerts without another read, Core-returned fleet approvals, updating after a decision, and refreshing on approval events. Type checking, 45 Web host tests and packaging also passed.
- 390 × 844 直连 TLS 和受信反代都验证 More 入口与菜单先显示 1 项待审批。真实审批成功后列表与数量清空，报告为 `pendingBadge: [1, 0]`。/ Both 390 × 844 TLS paths showed one pending approval before opening Alerts and cleared the count after the real decision.
- 直连 / Direct `/tmp/aleph-s5-phone-count-direct2/web-report.json` · SHA-256 `2122b346b19bafb49892365c1d3071ffd08e4f8a8f0243347eb2c5be568f3cf2`.
- 受信反代 / Trusted proxy `/tmp/aleph-s5-phone-count-proxy2/web-report.json` · SHA-256 `d0fc239a361b50b01577677684c070393b68a9bad6216ece3bb1dd8339b89293`.
- Web index SHA-256 `91afb1dca580eb08ce001a2537bbc59fd6b04736489a43c2764b2af795f3c083`.

生产 URL、系统告警、Telecom 审批、未读和原生键盘仍是独立验收项。/ Production URLs, system alerts, Telecom approvals, unread state and native keyboard evidence remain separate acceptance items.
