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

原生 TLS 宽屏用例写完浏览器报告后，隔离 Core 的 SIGTERM 清理超时。独立 SIGINT 对照到达 `Shutting down gateway...`，随后也需要夹具回收。页面证据覆盖实际导航和 RPC。目标包整包验收仍需单独验证 Core 的退出。

In the native TLS wide case, the isolated Core exceeded the SIGTERM deadline after the browser wrote its report. A separate SIGINT control reached `Shutting down gateway...` and also needed fixture reaping. The browser reports cover navigation and the actual RPCs. Final package acceptance still includes its own Core shutdown checks.
