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

## 键盘验收 / Keyboard verification

- 390 × 844 候选 Web 上，焦点移到 More 和 Alerts 按钮后用 Enter 打开。Escape 关闭对应画面并清除 URL 片段。两条 TLS 路径均继续验证历史导航、待审批数量 `1 → 0`、Core 回执和精确文件内容。/ On both 390 × 844 TLS paths, Enter opened the focused More and Alerts controls, and Escape closed the overlay and cleared the URL fragment. Browser history, the pending count, the Core reply, and exact file contents also passed.
- Core SHA-256 `9520af9710df1a65e6abafa7c494f48980322a7f476f1d709755bfdad28ed9fd`，Web 入口 / entry SHA-256 `e8699f619707f095517cd16dc8cbeb1855e9488dc6a532829fb840fa4814f11a`。
- 直连 / Direct `/tmp/aleph-s5-compact-keyboard-direct/web-report.json` · SHA-256 `6aa9cd26443c8fcada2cdd40c80197c99071f7647968b3b1a3c3db634e42d254`。
- 反代 / Trusted proxy `/tmp/aleph-s5-compact-keyboard-proxy/web-report.json` · SHA-256 `ecc3a4145d9b474c1641f7b80a09ce5c9010a72445c466866518bd7caf08bdb5`。

## 现有生产入口复验 / Retained production routes

真实 Core 通过 `--webchat-dir` 挂载无 spike 的 Leptos 构建。Chromium 158 使用 390 × 664 手机 viewport，从 `/more` 打开 `/more/alerts`，刷新并验证前进后退。两条路径的文档响应均为 200，页面已完成可交互渲染，Gateway 正常退出。/ The real Core served the non-spike Leptos build. Chromium opened Alerts from More, reloaded the leaf, and exercised browser history. Both document requests returned 200 and the Gateway exited cleanly.

- 报告 / Report `/tmp/aleph-s5-legacy-phone-tls-proof/report.json` · SHA-256 `882c617bbd85c6211bb1f35e94c22cc902556953286ab1237b0635dc9244e98b`.
- Leptos WASM SHA-256 `3f7863865ecc64c183e1aa90fcf550446ff391c5e5119545b98925c9dda3a8bb` · Core SHA-256 `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2`.

切换后的 URL 兼容、系统告警、Telecom 审批、未读和原生键盘仍是独立验收项。/ Post-cutover URL compatibility, system alerts, Telecom approvals, unread state and native keyboard evidence remain separate acceptance items.

## S6 源码复核 / S6 source review

旧版系统告警订阅 `alerts.**`，手机入口与列表共用未读和会话内关闭状态。旧 Telecom 列表只在挂载的视图内轮询，待审批读取和处理沿用 Core 管理准入。候选 Web v1 目前的审批验收覆盖执行审批。系统告警和 Telecom 分别等待事件与 RPC 接线，以及真实状态与权限验收。 / The legacy system-alert subscription uses `alerts.**`, and the phone badge and list share local unread and dismissal state. Telecom polling is limited to the mounted view. Pending and resolve calls use Core admin admission. The tested candidate flow covers execution approvals. System alerts and Telecom still need their own transport and runtime evidence. [生产入口台账 / Production entry ledger](../plans/2026-11-28-nsh-panel-production-entry-ledger.md)

## S6 旧手机 Telecom 轮询 / S6 legacy phone Telecom polling

390 px Chromium 在原生 TLS 打开旧 `/more/alerts`，由配置有回环测试模型的独立 Gateway 服务。已配对 operator 收到两次 `telecom.approval.pending` 成功返回的空列表。点击页头 More 回到 `/more`，同一浏览器文档保留，后续 9 秒无新增 Telecom 请求。独立 member 上下文成功配对，但实际待审批读取返回 `-32000`。浏览器与 Core 均退出 0。仍需验收候选入口的 Telecom 接线、实际有内容的审批与处理，以及系统告警未读。

At 390 px over native TLS, Chromium opened the legacy `/more/alerts` page on a separate Gateway configured with a loopback fixture model. A paired operator received two successful `telecom.approval.pending` responses with empty lists. Clicking the header's More button navigated to `/more` within the same document, and no further Telecom requests were sent during the next nine seconds. A separate paired member received `-32000` from the pending API. Chromium and Core exited 0. The candidate transport, a populated approval and its resolution, and unread system alerts still require acceptance.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core binary | `5c54a2c0add37ec06809ecee91c66a730c240cd2846696976f80446ec3975955` |
| Browser report | `be06dd7e660d335e2170cf4bbc66bf8d740483df634e157e70883aab63d30cd5` |
| Run log | `5d745bd5fe449cce84aecd5dbdb6314134301ede523aa5b1280038c0be2a48bb` |

## S6 旧手机系统告警输入 / S6 legacy phone system alert inputs

同一 Core 上启用 Memory，用独立 390 px Chromium 经原生 TLS 打开正式旧 `/more/alerts`。浏览器成功订阅 `alerts.**`，`health` 返回 `healthy`，`memory.stats` 返回计数和作用域。告警视图显示 `Nothing to report.`，观测期间系统告警事件与可关闭项均为零。浏览器与 Core 退出 0。

With Memory enabled on the same Core, a separate 390 px Chromium run opened the shipped legacy `/more/alerts` over native TLS. The browser successfully subscribed to `alerts.**`. `health` returned `healthy`, and `memory.stats` returned counts and scope. The page rendered `Nothing to report.` with zero system alert events and no dismissible rows during the observation. Chromium and Core exited 0.

旧客户端使用 `databaseSizeMb` 计算容量告警，本次 Core 回包没有该字段。实测范围为当前生产输入契约和空态。仍需证明有内容的系统告警、未读及关闭，同时保留旧路径。 / The legacy client reads `databaseSizeMb` to calculate storage warnings. The observed Core response omits that field. This run covers current production inputs and the empty state. A populated system alert, unread count and dismissal still require proof, with the legacy path retained.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Browser report | `5d76bbd4b0b152be5a78a3602b4e0f42674435a3d76e7824c52598f8440457ef` |
| Run log | `18aed3832d4c06f27d61fcb3344b13fbeef2d5641ed0367f279d03ea03e63397` |
| Gateway fixture | `b4c4131b7d5f3e8545ebda9b0447ffeb794635bb111dd49525cd019c309b0b64` |
| Browser fixture | `7c5a18caf00c7b72bd298f29e7a26478c976ba99a1302b75715950c308791547` |

### 系统告警保留路径 / Retained system alert entry

启用候选 Web 包和书签的 Gateway 上，390 px Chromium 在两条 TLS 路径均通过原 `/more/alerts` 得到 200。实际 Core 回包显示 `health=healthy`，`memory.stats` 仍缺少旧端使用的 `databaseSizeMb`，订阅成功且观察到零条系统告警。两个浏览器和 Core 进程均退出 0。

At 390 px, Chromium received 200 from the original `/more/alerts` over both TLS paths with the candidate Web package and bookmark redirects enabled. Core returned `health=healthy` and the Memory stats fields already observed in the native TLS run. The alert subscription succeeded and delivered zero system alerts during observation. Both browser and Core runs exited 0.

当前 Core 注册的 `health` 直接返回 `healthy`。源码中 `alerts.system` 的直接发布点是测试，旧未读角标和关闭状态仍由 Leptos 消费。切换正式 Web 根入口时保留 `/more/alerts` 和对应资源。系统告警接续的验收范围为现有生产输入和空态。

The mounted Core health handler returns `healthy`. The direct `alerts.system` publish site in the tree is a test, while Leptos still consumes unread and dismissal state. Keep `/more/alerts` and its assets when switching the Web root. System alert continuity is verified for current production inputs and the resulting empty state. [Core health](../../../src/gateway/handlers/health.rs#L6) · [Alert sink](../../../interfaces/webchat/src/context.rs#L2974) · [Unread state](../../../interfaces/webchat/src/state/notifications.rs#L210)

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Release Core | `03b3c99b093bcaee4a422db0394d1ae6ed199aebbe3855cdac6cf5acf2e68adf` |
| Candidate Web index | `d7d6a4a97f4d8f34c7f30fade49970c42d9c03f99ca8f8efd02ec39cfeb59a8d` |
| Native TLS browser report | `6b22fc6912e45d27c6a603974d69952209aad25f54e99ef773f6421822138f8c` |
| Trusted proxy TLS browser report | `e7d92ff2f857d6be84187cd01dda485511b45ce65b854672c5980f29c7779fa2` |
