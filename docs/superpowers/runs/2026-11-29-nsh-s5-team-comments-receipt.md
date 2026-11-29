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
