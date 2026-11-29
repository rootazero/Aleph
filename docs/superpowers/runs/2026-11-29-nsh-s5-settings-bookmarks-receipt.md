# S5 Settings 候选书签验收 / Settings candidate bookmark verification

生产渲染入口为 `SettingsRouter` 和 `desktop_settings_body`。候选 Web Panel 将 `#/settings` 及八个已有共享组件的子路由交给同一 Settings Shell。`appearance` 使用设备本地偏好，`behavior`、`providers`、`embedding-providers`、`execution`、`sessions`、`skills`、`memory` 复用已接线的共享组件和现有 Core 授权。未知子路由遵循现有未知书签回退。/ Production uses `SettingsRouter` and `desktop_settings_body`. The candidate sends the Settings landing page and eight supported child routes through the shared Settings shell and existing authorization. Unknown routes follow the candidate’s existing fallback.

在 macOS ARM64 的 Chrome 158.0.8127.88 上，使用隔离 Gateway、打包 Web Panel 及 390×844 视口，分别通过直连 TLS 与受信 TLS 终止反代运行 `qa/nsh_s2_shell/run.py --web-only --gateway-behavior`。两轮从 Appearance 书签打开专用子页，前进、后退并刷新 Behavior 书签，验证 `behavior_config.get`、`behavior_config.update` 和写后读回，最后核对隔离 TOML 内为 `instant`。关闭书签页后恢复共享 Shell，并继续运行布局恢复与 Cookie 丢失检查。/ Both packaged-browser runs exercised Appearance and Behavior over the two TLS paths. The browser navigated history, restored Behavior on reload, and verified the actual Core update and persisted mode. The rest of the fixture checked layout restore and cookie loss.

`just panel-tsx-test` 通过 162 项、类型检查和 45 项 Web host 测试。后者覆盖全部八个子路由、Settings 首页、未知子路由回退及无效导航请求拒绝。七个 Core 组件复用既有验收，实际书签写入由 Behavior 轮验证。/ The suite passed 162 tests, type checking and 45 Web host tests. Host checks cover all eight child routes, the landing route and invalid routes. The live write was verified through Behavior.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `aleph-server` | `49a34407d885dec62365da69d751e2969be6d8f103ff66791c80bab832ffc1f2` |
| Web `index.html` | `d3849dc7f00e9dd3dbbce0f34c8748164c53ae2d7d935641423b0a8c163dc2bc` |
| `/tmp/aleph-s5-settings-direct/web-report.json` | `46a0026868e09dbd3936821c028e20ead6ca3a7e1db9285889d96b9abf2bb71d` |
| `/tmp/aleph-s5-settings-proxy/web-report.json` | `6c1dce75421c050d18d90b27215221fb3c921a5ee421f11ebd564c754e10d1c5` |

## 其余六个子页 / Six remaining child routes

从本地 `3de3b3c6c` 重建 Core 和 Web 包，在 macOS 27.2.1 ARM64、Chrome 158.0.8127.88、390×844 下运行四轮。直连 TLS 和受信反代各运行五个子页的组合夹具，然后单独运行 `--memory-settings`，使记忆开关从禁用状态开始。每个书签只挂载对应设置区域，后退回到完整设置页，前进恢复子页。模型供应商书签还在刷新后执行了真实操作。/ Four runs used Core and Web artifacts rebuilt from local `3de3b3c6c`. Each TLS path ran the five-route fixture and then a separate Memory fixture with memory initially disabled. Back restored the Settings landing page, forward restored the selected section, and the model provider action ran after reload.

- `providers` 和 `embedding-providers` 保存了各自的选项，通过 Core 回读和 TOML 核对，响应省略凭据。/ Provider and embedding selections matched Core readback and TOML, with credentials omitted from the responses.
- `execution` 只将超时改为 `95` 秒，Core 回读确认其余字段一致，磁盘配置与回执一致。`skills` 通过 Core 保存禁用和 `standalone` 作用域，核对 `skills.toml`。/ Execution changed only the timeout to `95` seconds. Skills persisted disabled status and `standalone` scope.
- `sessions` 验证了 21 条授权会话的分页、UTC 日期过滤、归档搜索及正文和工具输出预览。`memory` 通过 Core 启用记忆，显示需要重启，并核对 TOML。/ Session history verified 21 authorized rows, filters, search and archive previews. Memory verified the toggle, restart notice and persisted TOML.

`just panel-tsx-test` 通过 169 项 Panel 测试、类型检查及 46 项 Web host 测试，`just panel-tsx-web` 打包成功。/ The suite passed 169 Panel tests, type checking and 46 Web host tests. Web packaging also passed.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `aleph-server` | `6cc8da9bbde662db57a2c3a21da6e262efddb03003f86596228a8d2cbc5ca43f` |
| Web `index.html` | `1219837ed0d14535f8fbeca33c5b9433e10fc382eed8706207f6528636ccbca2` |
| `/tmp/aleph-s5-settings-bookmark-main-direct/web-report.json` | `2f37d9f9c0fe13d21b6c7b48bbd3c1e1b67f67589f8f391a4ae86e12e8a4c0bd` |
| `/tmp/aleph-s5-settings-bookmark-main-proxy/web-report.json` | `d04ea7eb93049e964ae2c73d45ddb5f6b3e16417e794fbb4a8f56b77114f3658` |
| `/tmp/aleph-s5-settings-bookmark-memory-direct/web-report.json` | `4974f6879c29bfd4741d61dcf2bdeaab32978f7dd8ae36eedc4657232106b64d` |
| `/tmp/aleph-s5-settings-bookmark-memory-proxy/web-report.json` | `cc50d4ca15d16f01ce46fd8cfb6b53d1854ce91afa1e0520e0ce681f94a36455` |

生产 Settings 入口与尚待迁移的子页继续由 Leptos 提供。/ Production Settings and its remaining child pages continue through Leptos.
