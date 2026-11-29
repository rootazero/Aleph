# NSH 项目看板实机验收 / NSH Project Board Live Verification

2026-11-29 · S5 · 候选 Web Panel / Opt-in Web Panel

在 390 × 844 的 Chromium 中，经直连 TLS 和受信 TLS 终止反代各跑一次 `--web-only --project-board`。两次都从项目聊天发起对话，由测试模型依次调用 Core 的 `goal` 和 `loop` 工具。看板通过 `goal.list` 和 `loop.list` 各读取并显示一条该项目的记录，两条记录的 `session_id` 相同。团队列表包含该项目的团队及任务，排除了无项目归属的团队与另一项目的团队。

On both TLS paths, the fixture used project Chat to execute the real Core `goal` and `loop` tools. The board rendered one goal and one loop from the same session and under `project:p-s5-visible`. The team and task belonged to the same room. The unscoped and foreign teams were absent.

通过「All projects」切换至同一用户可访问的空项目。两条读取请求使用 `project:p-s5-board-empty`，Core 返回空数组，旧的目标和循环都从界面移除。此轮变更集中在验收脚本，验证了项目看板的显示及切换行为。/ Switching to the empty room changed both request scopes, returned empty lists and removed the previous goal and loop from view. The change is in the QA fixture and covers board rendering and project switching.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `target/debug/aleph-server` | `9add6ae506549dc83b9ae2e0864b5c55196bb1a969a426bdb33364bca51aa756` |
| Web `index.html` | `13eaa7d6d9aed32c7920a775cef31e16cb8976f03df7291267bd92d9e7d90e56` |
| `/tmp/aleph-s5-project-board-direct-final/web-report.json` | `17405450dc0b15a35310c3b6e2fc7215468c40266302d282e07cd370b38572a5` |
| `/tmp/aleph-s5-project-board-proxy-final/web-report.json` | `8492bfdc32ffc05a4fe5d6f9d9fbbc55bd5d391dded5a4a3b20a8a00fa43cde6` |

## GTK 原生工作区 / Native GTK workspace

专用 Lima `qa-min` 的 Ubuntu 24.04 ARM64 用既有 TokenWall release 产物运行 `qa/nsh_s3_chat/run_linux.py --project-workspace`。真实 GTK 窗口仅展示获准项目。打开空目录后返回父目录，再打开 `docs/sample.txt`，AT-SPI 看到 `S5 scoped workspace preview`。返回项目概览时预览消失，窗口关闭也通过。/ The real GTK window hid the foreign project, showed the empty folder and the expected file text, cleared the preview upon returning to the project overview, and passed window-manager close. This run covers native directory browsing and preview.

- 日志 / Log `/tmp/aleph-s5-gtk-workspace-final.log` · SHA-256 `4fdf6ba73ef3f46cff68ba9b1b7947f3b61ce85f18988654c0d212e6e5bd8f87`
- Core SHA-256 `77cc5b184e7adcfd4bab2ad443dbf59b59aed340e11d693fe947aadab9a68d20`
- GTK 宿主 / Shell SHA-256 `5c00bceb66ec25881ce63858accbd8919293bce8bf2004f9f2d59e9847d5c47e`

同一 GTK 夹具随后绑定另一个临时目录，提交的 `/.` 路径经 Core 规范化后写入 SQLite。取消解绑保留原绑定，确认解绑后界面显示 `No workspace bound`，同一 SQLite 行变为 `NULL`。/ The follow-up bound a second fixture directory through the native UI. Core stored the canonical form of the submitted `/.` path. Cancel preserved it, and confirming unbind cleared both the UI and the SQLite row. 日志 / Log `/tmp/aleph-s5-gtk-workspace-bind.log` · SHA-256 `23a443a7064eff4b228ace64806b1f785121bf54ff981eb9e9804dba7ebb132a`
