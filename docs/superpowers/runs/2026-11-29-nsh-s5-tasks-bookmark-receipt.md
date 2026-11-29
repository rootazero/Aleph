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

## 投递与告警详情 / Delivery and failure alert details

任务详情展示 Core 返回的上次投递状态、各次运行的投递状态、失败告警阈值、冷却时间及目标类型。两条 390 px TLS 路径均读回上次投递成功、运行投递成功及三次失败后向 Memory 告警的配置，冷却为 90 秒。测试数据从 SQLite 加载，经真实 Core 读取。失效通知的实际投递另行验收。/ Notification delivery is tracked separately from configuration editing.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Web `index.html` | `81218152fe2eb723ddb14cbd4d2c42d59b465be8518c3cb571eb047d6af0812d` |
| `/tmp/aleph-s5-cron-delivery-direct/web-report.json` | `10f07c0265a3719c263b2cf20633d9981002deb60f402cac4ea01cca47148e94` |
| `/tmp/aleph-s5-cron-delivery-proxy/web-report.json` | `468e47f7a25e0418c397a063436571ada6aaab5370b8c14368f25242ac2fd7b3` |

## 编辑失败告警 / Edit failure alerts

两条 390 px TLS 路径通过同一套任务编辑流程。创建停用的一次性任务时保存 Gateway 告警，阈值为三次连续失败，冷却为 90 秒。随后只改任务名称，确认请求省略 `failure_alert`，返回的任务保留原告警和计划。关闭告警时，确认请求发送 `failure_alert: null`，详情移除告警，SQLite 读回无告警并保留原计划、提示词和标签。编辑器还支持选择 Webhook 和 Memory，这次浏览器验收覆盖 Gateway 配置，实际通知投递单独验收。/ Both 390 px TLS paths saved a Gateway failure alert on a disabled one-shot job, preserved it on a name-only edit, and cleared it through an explicit null. The real Core replies, rendered details and final SQLite record agreed. The editor also offers Webhook and Memory. This browser run covered Gateway configuration, with actual alert delivery tracked separately.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| Core `aleph-server` | `9add6ae506549dc83b9ae2e0864b5c55196bb1a969a426bdb33364bca51aa756` |
| Web `index.html` | `9a5493cc2d1dbf0a243e89ca676f673f72129fbb68364c2057bdb228fc53a7f8` |
| `/tmp/aleph-s5-alert-edit-direct-final/web-report.json` | `3066e1e6fdfca1f692059408f6ad50ab8c2178dd75e3b1f9db7224230e41de99` |
| `/tmp/aleph-s5-alert-edit-proxy-final/web-report.json` | `d3a6ee69cbedeb6539e7db68b6e55e4467803e1cb2caf9cf6f0187a063523ec3` |

同一 Web 包的追加验收将停用任务的目标从 Gateway 依次改为 Memory、Webhook，再清除告警。两条路径均核对 `cron.update`、随后的 `cron.list`、详情页的目标类型及最终 SQLite 状态。/ A second run with the same Web package changed the disabled job from Gateway to Memory to Webhook before clearing the alert. Both paths verified the update, subsequent list read, rendered target and final SQLite state.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `/tmp/aleph-s5-alert-targets-direct/web-report.json` | `73dcf7d88a1a290706d4465616afd03a69c22299d059c91451954179f22890c3` |
| `/tmp/aleph-s5-alert-targets-proxy/web-report.json` | `2c3d62ce5ab167087b650df3a3d411af9c611a618e883adbee8e7b3f5a0097c2` |

## Memory 告警实际投递 / Live Memory alert delivery

隔离 Core 的真实定时器执行了一项归属已不存在成员的测试任务。执行时授权拒绝、任务停用，SQLite 记录一次永久失败及告警时间，实际 Memory 路径写入一份带同一任务标识的 Markdown 告警。此处覆盖永久失败到 Memory 的投递，连续失败阈值、冷却期和其他投递目标仍分开验收。/ The isolated Core timer ran a seeded job whose principal no longer existed. The Core refused execution, disabled the job and recorded one permanent failure and an alert timestamp in SQLite. The Memory destination persisted exactly one Markdown alert for that job. This covers permanent failure delivery to Memory. Threshold and cooldown behavior and other destinations are tracked separately.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `/tmp/aleph-s5-cron-memory-delivery-final/report.json` | `9f541c54df5295ae02cc1bb95f46c94d4a63539b12fdce70777d9d37f1acbbef` |
| Memory Markdown | `77c26341a8ec542499e6207a75bd32e2c0b028d1ba7a60b2bc3731221ed40786` |
