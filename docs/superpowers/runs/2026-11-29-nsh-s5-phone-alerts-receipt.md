# NSH S5 Phone Alerts 执行审批回执 / Phone Alerts execution approval receipt

**2026-11-29 · 候选入口 / Candidate entry** `/v1/panel/#/more/alerts`

旧 Leptos `/more/alerts` 由 `PhoneAlerts` 渲染。NSH 在紧凑布局的 More 菜单提供 Alerts，通过共享 `ExecutionApprovals` 呈现 `exec.approvals.pending` 返回的审批，并复用 `exec.approval.resolve`。Chat 仍按当前会话过滤。Alerts 打开时读取调用者可见的审批，Core 继续持有会话授权和可用决策。/ The compact NSH route reuses the Chat approval component. Alerts reads the caller’s authorized pending list when opened. Chat still filters to its selected conversation, and Core owns session admission and allowed decisions.

- `just panel-tsx-test` 通过 163 项 NSH 测试、类型检查与 45 项 Web 宿主测试。`just panel-tsx-web` 完成打包。/ 163 NSH tests, the type check, 45 Web host tests and Web packaging passed.
- `qa/nsh_s2_shell/run.py --web-only --phone-alerts` 使用 Chromium 的 390 × 844 viewport。直连 TLS 与受信反代均从 More 打开 Alerts，验证浏览器后退及前进，点击 `Allow once`，核对对应的 Core 审批回执、列表清空与隔离工作区内唯一文件的精确内容。/ Both runs navigated through More, restored the overlay through browser history, matched the approval ID and decision to the successful Core reply, and verified the approval disappeared and produced the expected file bytes exactly once.
- 直连 / Direct `web-report.json` `/tmp/aleph-s5-phone-alerts-direct/web-report.json` · SHA-256 `2af3893e2047df6651e44e27c9bbc59c0d916127c5fed4b30090f315e8926dfb`.
- 受信反代 / Trusted proxy `web-report.json` `/tmp/aleph-s5-phone-alerts-proxy/web-report.json` · SHA-256 `a02360f619ee5fb6f5436818dbed7acf31efd422785da6c8760cbb93006e6aa8`.
- Core SHA-256 `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` · Web index SHA-256 `4130fc438c086e810a1d5a72ce2de0c14c28564e6db6e4d39856928bc95ae4c8`.

生产 URL、系统告警、Telecom 审批、未读和原生键盘仍是独立验收项。/ Production URLs, system alerts, Telecom approvals, unread state and native keyboard evidence remain separate acceptance items.
