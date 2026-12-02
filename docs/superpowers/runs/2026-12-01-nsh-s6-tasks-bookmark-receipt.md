# S6 任务页书签 / Tasks bookmark

2026-12-01 · NSH 0.7.2 · Chromium

`/dashboard/tasks` 在预览书签开启时进入 `/v1/panel/#/dashboard/tasks`。默认挂载 Cron，切换 Heartbeat 或返回 Cron 都保留当前地址，刷新回到 Cron。两个标签复用已有候选页面与 Core RPC。原 `/dashboard/cron` 仍可直达。带查询参数和未启用预览的入口继续使用现有路由策略。

With preview bookmarks enabled, `/dashboard/tasks` opens `/v1/panel/#/dashboard/tasks`. Cron opens first. Switching tabs preserves the address, and reloading selects Cron again. Both tabs reuse the existing candidate views and Core RPCs. `/dashboard/cron` remains directly reachable. Query-bearing URLs and opt-out requests follow the existing route policy.

隔离 Core 从 `0aac7fe61` 加本切片构建，SHA-256 `20ee2b6f5d72eaa34ca072eab0da35f5464550630e07fc0b25a3baf4800a380d`。Web 包索引 SHA-256 `6272485768032e549dc8105bbf96b413be7bf1821546cfbd51eff7cc42378232`。Core 启用两个服务并使用隔离配置和测试 provider。四个浏览器均从旧地址导航，使用同源配对，在切换时观察到 `cron.list` 和 `heartbeat.list` 的真实成功结果，并复验刷新。48 个 Web host 测试通过。

The isolated Core was built from `0aac7fe61` with this slice. The SHA-256 values above identify the release executable and the Web index. Both services ran with isolated configuration and a fixture provider. All four browsers started at the legacy path, paired on the same origin, observed successful `cron.list` and `heartbeat.list` replies while switching tabs, and verified reload. The Web host suite passed 48 tests.

| TLS | Viewport | Browser report SHA-256 | Core exit |
| --- | ---: | --- | --- |
| Native | 390 px | `2598a09a2f4318895c39b3812f7f7b1da17bee0736ba938f29876a6e69d4b6cc` | 0 |
| Native | 1100 px | `57abb21447c0ae40e8cbf80940ed49d9310a3aa1339267268170512f8fd6198d` | 55 s 后夹具回收 / fixture reaped after 55 s |
| Trusted proxy | 390 px | `930eb483d9259de7da4f257d29e80851ddb64e8b7ad25366ee2f6eddc3feba92` | 0 |
| Trusted proxy | 1100 px | `2585cfe42339135c58217115262ba75364b6119e178ddb28ff23216ee955d291` | 0 |

首轮 55 秒截止时间先于 Cron 的 60 秒默认唤醒。保留同一二进制、宽屏页面与原生 TLS，延长等待后，SIGINT 立即停止监听，Heartbeat 约 6.6 秒后退出，Cron 在信号后 56.6 秒完成其当前等待并退出，Core 最终退出 `0`。独立对照把 Cron 间隔设为 1 秒，Cron 约 0.63 秒后退出，Core 同样退出 `0`。这两轮使用相同的页面操作与信号。整包测试继续独立记录退出过程。

The first fixture's 55-second deadline preceded Cron's default 60-second wake. With the same binary, wide page and native TLS, the extended SIGINT run closed the listener immediately, drained Heartbeat after about 6.6 seconds, drained Cron after 56.6 seconds, and exited `0`. A control with a one-second Cron interval drained Cron in about 0.63 seconds and also exited `0`. Both runs used the same browser procedure and signal. Whole-package runs record their shutdown separately.

| 退出证据 / Shutdown evidence | SHA-256 |
| --- | --- |
| Default interval log | `25bb2519385de6de0a73fdac4d4521149324248f87afa1a0ae7a0c4b4086b5b3` |
| One-second interval log | `7865008db71676671effb20a061fff7d3afd03a81c6ba403bbde4e1433bfebd9` |
| Listener and process timeline | `177eb00e594524ed8967d2783b6fea6f20b31a93b71d0ee5e5cb63bbe4d09ea9` |
