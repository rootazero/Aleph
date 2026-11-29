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

生产 Settings 入口与尚待迁移的子页继续由 Leptos 提供。/ Production Settings and its remaining child pages continue through Leptos.
