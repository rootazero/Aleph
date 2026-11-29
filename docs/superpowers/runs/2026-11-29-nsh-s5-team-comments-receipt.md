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

原生包输入、团队管理和其余任务写操作继续在 S5 验收。/ Native package input, team management and the remaining task writes stay on the S5 checklist.
