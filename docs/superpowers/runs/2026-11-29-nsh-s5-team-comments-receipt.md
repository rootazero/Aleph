# NSH Teams 任务评论验收 / NSH Teams task comment receipt

## 入口与权限 / Entry and authority

旧 Leptos [任务抽屉](../../../interfaces/webchat/src/platform/wide/views/teams/components/task_drawer.rs) 以 `panel` 署名提交任务评论。NSH [任务活动](../../../interfaces/panel/modules/TeamTaskActivity.tsx) 复用该署名和 `teams.add_task_comment`，先按选中任务读取活动，再展示评论编辑框。/ NSH uses the legacy drawer’s `panel` attribution and existing RPC within the selected task’s activity view.

Web v1 与 Desktop IPC 共用的 [方法清单](../../../src/gateway/server/connection/mod.rs) 新增这一条写操作。现有 [Core 处理器](../../../src/gateway/handlers/teams/tasks.rs) 继续通过 `gate_task` 核对任务归属并存储评论。组件从 Core 回执更新列表，回复丢失后刷新并以相同幂等键重试。/ The shared v1 method list mounts the existing write. Core retains task authorization and storage. The retry regression checks a lost reply, refresh, and reuse of the submission key.

## 验证 / Verification

- `cargo build --locked --bin aleph-server` 成功，调试构建 SHA-256 `56cccbbc5a58d8a70b0075484007fff322e263d4deceeb3c9a0403d669b8df90`。/ The debug Gateway built successfully.
- `just panel-tsx-test` 通过 164 项 NSH 测试、类型检查和 45 项 Web Host 测试。`just panel-tsx-web` 成功，页面入口 SHA-256 `f8ac7002420e438ebe680cab6b9e8537e1834f884625d94908205a4233468144`。/ All 164 NSH tests, type checking, 45 Web host tests and packaging passed.
- 390 × 844 Chromium 直连 TLS 与受信反代均通过 `qa/nsh_s2_shell/run.py --web-only --team-task-activity`。两次均对指定任务提交一条评论，核对 RPC 参数和 Core 生成的 ID，刷新后读回一次，并按同一 ID 与任务 ID 核对 SQLite 作者和正文。Gateway 正常退出。/ Both TLS runs posted one comment for the selected task, verified the RPC and Core-issued ID, refreshed to read it back once, and matched its author and body in SQLite. Both Gateways exited cleanly.
  - 直连 / Direct `/tmp/aleph-s5-task-comment-direct2/web-report.json` · SHA-256 `e3b1427287aa8f38711ab6b763f553fed7d50294cdfc1cfd4d6321fbd9891eda`.
  - 反代 / Trusted proxy `/tmp/aleph-s5-task-comment-proxy2/web-report.json` · SHA-256 `f02daf00e51ad1eff49efee9ab3734fb85aa077d1406b37539834249aaac1f23`.

## 手动创建任务 / Manual task creation

NSH [创建表单](../../../interfaces/panel/modules/TeamTaskCreate.tsx) 复用旧 [Leptos 创建表单](../../../interfaces/webchat/src/platform/wide/views/teams/components/create_form.rs) 的标题、说明和优先级。Web v1 与 Desktop IPC 挂载现有 `teams.create_task`，由 Core 核对团队可见性并创建未指派的任务。收到有效回执后刷新任务板。回执未确认时，表单保留原参数和幂等键供重试。/ The NSH form uses the existing title, description and priority fields. The existing Core handler checks team visibility and creates an unassigned task through the shared v1 method list. The form refreshes the board after a valid reply and retries an unconfirmed submission with the same payload and key.

- 171 项 NSH 测试、修正测试类型后的类型检查、46 项 Web Host 测试及打包通过。/ All 171 NSH tests, the separate type check after a test-only correction, all 46 Web host tests and packaging passed.
- 新构建 Core SHA-256 `237bbddf2996e9ea2e628a40a425a47c49c878aae68836348fe14050a62e0b95`，Web 入口 SHA-256 `dd6260f4689224b317e0a8d2943cf7cd363fedf891f0df4d408bdb1301b19e84`。/ The runs used these exact Core and Web artifacts.
- 390 × 844 Chromium 的直连 TLS 与受信反代都验证了创建 RPC、列表按 Core 任务 ID 读回、以及 SQLite 中唯一记录的团队、说明、优先级、`pending` 状态和空负责人。/ Both TLS paths verified the creation RPC, readback by Core task ID and one SQLite row with the expected team, description, priority, pending status and no owner.
  - 直连 / Direct `/tmp/aleph-s5-team-create-direct/web-report.json` · SHA-256 `ed078af8427b1b60b63f862e50d61494749312d1ccedadb7668d72d0d67a9406`.
  - 反代 / Trusted proxy `/tmp/aleph-s5-team-create-proxy/web-report.json` · SHA-256 `9f16a57f4e03ddc88ebb01ce0efa8d3d63abdd7c42ef0f8ecf3fc9ae6e406731`.

原生包输入、负责人指派、团队管理和其余任务写操作继续在 S5 验收。/ Native package input, assignment, team management and the remaining task writes stay on the S5 checklist.

## 暂停与恢复任务 / Pause and resume tasks

[Teams 任务详情](../../../interfaces/panel/modules/Teams.tsx) 挂载现有 `teams.task.pause` 和 `teams.task.resume`。按钮按 [Core 工作流规则](../../../src/gateway/handlers/teams/workflow.rs) 出现。每次操作发送选中任务 ID 与幂等键，处理后重新从任务板读取状态。/ The task drawer uses the existing pause and resume handlers and follows their admitted states. Each action sends the selected task ID and an idempotency key, then reloads the board.

- 172 项 NSH 测试、类型检查、46 项 Web Host 测试、Web 打包和 Core 构建通过。/ The NSH suite, type check, Web host suite and both builds passed.
- Core SHA-256 `ebf277048c520fb0048fdf876590e9fc01034d6fb17e42e4e8d1b706933221e8`，Web 入口 SHA-256 `08bdfe72e7bfbdb9a5e2beb37ca189a46518fcb1cf99105db729013b4c1f3d11`。/ Both runs used these exact artifacts.
- Chromium 390 × 844 直连与受信反代分别验证了同一未指派任务 `pending → paused → pending`，每步核对 Core RPC、任务板读取、按钮状态和 SQLite。/ Both TLS paths verified the transition on the same unassigned task through the RPC, board readback, controls and database.
  - 直连 / Direct `/tmp/aleph-s5-team-lifecycle-direct/web-report.json` · SHA-256 `1cb4b31c6a0cbf518c9d4ab120e60958c8fe397278c85aa3d41a72c26f6dbbe0`.
  - 反代 / Trusted proxy `/tmp/aleph-s5-team-lifecycle-proxy/web-report.json` · SHA-256 `abadb0600f60228dc7d2641c6a1aa32a8e18417ace945fbb217ab2009ae38139`.

原生输入、已指派任务的调度以及审核状态恢复仍待实际验收。/ Native input, dispatch of assigned tasks and restoration to review remain open.

## 退出日志 / Exit journals

NSH 任务活动通过 `teams.task.journal.get` 读取选中任务，Core 沿用 `gate_task` 核对访问。页面显示摘要、决策、置信度、后续行动和纯文本产物引用。旧 Gateway 返回方法不存在时，运行记录、评论和事件仍可用。/ Task activity reads the selected task through the existing Core gate. An older Gateway can omit journals while still serving runs, comments and events.

- `just panel-tsx-test` 通过 172 项 NSH 测试、类型检查和 46 项 Web Host 测试。`just panel-tsx-web` 通过。/ The full Panel suite, type check and Web package passed. The regression verifies that a denied journal read clears prior details.
- 390 × 844 Chromium 在两条 TLS 路径均验证了首次按任务 ID 读取、刷新同一条 SQLite 预置日志、返回列表后清除，以及新任务的空日志。/ Both TLS paths matched the rendered fields to the Core response and confirmed cleanup. The SQLite fixture seeded the records.
- Core SHA-256 `9ca66ddca35d888ad3738a7eb70b3c25b57950fd118c584a4ae2600f9b8a4972`，Web 入口 / entry SHA-256 `3d9fed0ecc058de2fbe9e030d89fecede1b422c41d948ffb857f7e1f555b62cc`。
- 直连 / Direct `/tmp/aleph-s5-journal-direct/web-report.json` · SHA-256 `be4aa32f2cf97605c7a25629903fa3da4fc5b777fb5fb18510bc647427fe60d9`。
- 反代 / Trusted proxy `/tmp/aleph-s5-journal-proxy/web-report.json` · SHA-256 `b4a9f9d87bab9b27bfccbf8be144f18f0babad91a4ead0d3175efbea331ebacb`。

## 团队重命名 / Rename a team

Teams 详情沿用旧 Panel 的 `teams.rename` 和 Core 范围检查，保存后通过 `teams.get` 读回同一团队 ID，再显示 Core 返回的名称。回执丢失时，重试沿用同一名称和幂等键。/ Team details use the existing `teams.rename` and Core scope checks. `teams.get` reads back the same team ID and supplies the displayed name. A retry after a lost response reuses the submitted name and idempotency key.

- 173 项 NSH 测试、类型检查、46 项 Web Host 测试和 Web 打包通过。/ All 173 NSH tests, type checking, 46 Web Host tests, and Web packaging passed.
- 390 × 844 Chromium 两条 TLS 路径各收到一次 `teams.rename` 成功回执，随后详情和列表显示 `S4 Release readiness`。SQLite 显示 `s4-owned` 改名，`s4-foreign` 保持 `S4 Private`。/ Each TLS path observed one successful rename at 390 × 844, read the new name from Core and displayed it in the directory. SQLite confirmed both team names.
- Core SHA-256 `b3a90505f99209b960aa9bf83ca30c7a67cdc618b475220f95f35dd55674dc62`，Web 入口 / entry SHA-256 `4acd7614332c88901f0da76540614d17bb4c373362941a510020e4ff6d31a8a0`。
- 直连 / Direct `/tmp/aleph-s5-team-rename-direct-final/web-report.json` · SHA-256 `aa6691c98729a08a160fcfed15c2bef15de1406753b40272d69a0075ba4dbfcd`。
- 反代 / Trusted proxy `/tmp/aleph-s5-team-rename-proxy-final/web-report.json` · SHA-256 `104fe41adc73eeb0cb204595c1c76f4a13f2bd1434be3858ad2224f034a8bcf1`。
- 本次验收覆盖 Chromium；该操作的原生宿主验收仍待补齐。/ This run covers Chromium. Native host verification of this action remains open.

## 任务详情 / Task details

NSH 选中任务后发送 `teams.task.get`。Core 用现有 `gate_task` 认证范围，返回任务归属、负责人、优先级、描述、结果、依赖数和时间。页面核对任务与团队 ID 后渲染。旧 Gateway 返回 `-32601` 时，任务活动仍可用。/ NSH reads details after selection. The existing Core gate authorizes the task, and NSH matches the task and team IDs before rendering. Older Gateways can omit the new read while preserving task activity.

- 173 项 NSH 测试、类型检查、46 项 Web Host 测试、Core 构建和 Web 打包通过。/ All 173 NSH tests, type checking, 46 Web Host tests, the Core build, and Web packaging passed.
- 390 × 844 两条 TLS 路径均确认顶部任务板无详情请求，打开后读回准确字段，换到另一任务时清除旧结果。同一身份直接请求其他团队任务返回 `-32009` 且无结果。/ Both 390 × 844 paths verified lazy reads, the rendered fields, and cleanup on selection change. The same identity received `-32009` with no result for a task in another team.
- Core SHA-256 `9520af9710df1a65e6abafa7c494f48980322a7f476f1d709755bfdad28ed9fd`，Web 入口 / entry SHA-256 `6eac2f343e7ba48714424297e6b7c346868461af66c298f1e71b350159d704dc`。
- 直连 / Direct `/tmp/aleph-s5-task-detail-direct/web-report.json` · SHA-256 `838558f542934e8c42020b7977b7791051063aaa6b6c53f95a48527ddf421864`。
- 反代 / Trusted proxy `/tmp/aleph-s5-task-detail-proxy/web-report.json` · SHA-256 `b5e798a5738b86e21cf17900dabaae5270686bdd633be53b68411cc4fd0bf30b`。
- GTK 原生验收中，五条并发请求超过宿主的四个普通 RPC 槽。任务活动改为先并发读取详情和日志，通过当前选择检查后再并发读取运行、评论和事件。两批均完成才显示活动。/ GTK exposed five concurrent reads exceeding the native host’s four ordinary RPC slots. Task activity now reads the details and journal first, then checks the selection before fetching the runs, comments, and events. It renders activity after both batches complete.
- 专用 Lima `qa-min`（Ubuntu 24.04.5 ARM64，GTK 4.14.5）以 `qa/nsh_s3_chat/run_linux.py --team-details` 验证真实 Desktop IPC。AT-SPI 读到任务描述与结果，第二个任务载入时旧字段消失。重命名后的目录及 SQLite 均显示 `S5 Native Release`，另一条团队记录仍为 `S4 Private`。/ The dedicated Lima fixture exercised real Desktop IPC. AT-SPI observed the description and result, then their removal after the second task loaded. The directory and SQLite agreed on the renamed team, and the foreign team kept its original name.
- Core SHA-256 `dd0ad476668cb0ed46da4b27ea03f40d644af128816caba4585aeb3eedae5592`，GTK 调试宿主 / debug host SHA-256 `4224da77120930deedfbe63649f895ebc010382b4442b794ba1bd05932be476b`，验收日志 / QA log `/tmp/aleph-s5-native-teams-gtk-final.log` · SHA-256 `efd68bba455cd1e80f69000dbda44fa15d686470d84e331930d1a25424284aa2`。
- 分批读取改动通过 173 项 NSH 测试、类型检查、46 项 Web Host 测试及 Web 打包。390 × 844 直连与可信反代复验均通过。Web 入口 / entry SHA-256 `e8699f619707f095517cd16dc8cbeb1855e9488dc6a532829fb840fa4814f11a`。/ The batched reads passed the NSH and Web Host suites, type checking, packaging and both browser paths.
  - 直连 / Direct `/tmp/aleph-s5-native-queue-direct/web-report.json` · SHA-256 `d0baa01bc5e4272ad65f7ecdaaa6a05aca475f26f1be99514762d901556ca08f`。
  - 反代 / Trusted proxy `/tmp/aleph-s5-native-queue-proxy/web-report.json` · SHA-256 `837ede0c09f33a4828f240338c8a842c5412092f0c5785ab917050c03ba5e60c`。
- macOS 当前锁屏，无法完成可见窗口验收。Windows 原生 Teams 验收也待完成。/ macOS was locked during the visible-window check. Windows native Teams verification also remains open.

完整时间线重放和原生包仍待验收。/ Full timeline replay and native package verification remain open.
