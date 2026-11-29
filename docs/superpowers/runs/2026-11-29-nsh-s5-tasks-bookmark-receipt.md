# NSH Tasks 书签验收 / NSH Tasks Bookmark Verification

2026-11-29 · S5 · 候选 Web Panel / Opt-in Web Panel

旧 Leptos `TasksView` 默认打开 `CronView`。候选 Panel 的 `#/dashboard/tasks` 现进入共享 Scheduled Jobs 区段，区段按钮继续生成原有的 `#/dashboard/cron`。此切片覆盖旧 Tasks 的默认定时任务入口。Heartbeat 子页仍需确认 Core 数据的受众，Trace 仍回退到 Overview。/ The candidate bookmark opens Scheduled Jobs, matching the original `TasksView` default. Section navigation continues to produce `#/dashboard/cron`. The Heartbeat tab still requires a Core audience decision, and Trace still falls back to Overview.

`just panel-tsx-test` 通过 167 个 NSH 测试、类型检查和 45 个 Web Host 测试，`just panel-tsx-web` 打包通过。390 × 844 Chromium 分别通过直连 TLS 和受信 TLS 终止反代打开书签并刷新，验证两次 `cron.list` 均显示禁用任务，选中任务后 `cron.runs` 返回真实的测试运行记录。/ Both TLS paths verified the bookmark, reload, disabled job and run history against the live Core fixture.

随后复跑启用、手动入队和确认删除场景，核对 Core 回复与 SQLite。/ Follow-up runs exercised enabling, manually queueing and confirming deletion, with Core replies and SQLite checks. Reports are in `/tmp/aleph-s5-tasks-regression-run-final` and `/tmp/aleph-s5-tasks-regression-delete-final`.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `target/debug/aleph-server` | `9add6ae506549dc83b9ae2e0864b5c55196bb1a969a426bdb33364bca51aa756` |
| Web `index.html` | `c4ca4f52cd3e2d2709ce78f1ab3bd2195d2f529b99eee91ce18e6aa9a6c7fd95` |
| `/tmp/aleph-s5-tasks-direct/web-report.json` | `71ac653d430b36ac7c3848052c2b471f9cefda14bf0f3b1b30e1eca211c21e66` |
| `/tmp/aleph-s5-tasks-proxy/web-report.json` | `df9b7fb3408bbd35a1247df6b33b2365a6bd4dbb5183f8ea1473e488d861a452` |
