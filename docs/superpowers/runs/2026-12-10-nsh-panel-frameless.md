# NSH Panel 无边框顶栏：实测记录 / NSH Panel frameless title band: run record

计划 / Plan: [`2026-12-10-nsh-panel-frameless-titlebar.md`](../plans/2026-12-10-nsh-panel-frameless-titlebar.md)

## 任务 0：改代码前的基线 / Task 0: baseline before any code change

提交 / Commit: `b6c998ee06`（分支 `claude/nsh-panel-frameless`）。机器 / Machine: Mac mini M4, macOS 27.2.1 (26B131), 60 Hz, nsh 0.8.0 (9a8afff).

### 测试 / Tests

| 命令 / Command | 结果 / Result |
|---|---|
| `nsh test interfaces/panel` | 652 passed, 0 failed (14m 48s) |
| `cargo test -p aleph-panel-ui --test style_guard` | 3 passed, 0 failed |
| `cargo test -p aleph-nsh-shell` | 116 passed, 0 failed |

### 交叉检查 / Cross-checks

| 命令 / Command | 结果 / Result |
|---|---|
| `cargo check -p nsh-platform-windows --target x86_64-pc-windows-gnu` | 通过 / passed (34.65s) |
| `cargo check -p nsh-platform-linux --target x86_64-unknown-linux-gnu` | 失败 / failed (exit 101) |

Linux 的首批错误 / First Linux errors:

```text
error: failed to run custom build command for `gobject-sys v0.22.9`
error: failed to run custom build command for `glib-sys v0.22.11`
error: failed to run custom build command for `gio-sys v0.22.11`
  cargo:warning=pkg-config has not been configured to support cross-compilation.
```

结论：Windows 改动可在本机交叉检查；Linux 改动本机无法编译（GTK 系列 build script 需要面向 `x86_64-unknown-linux-gnu` 的 pkg-config 与 sysroot），只能在 Linux CI 或实机验证。
Windows changes can be checked on this Mac. Linux changes cannot; verify them on Linux CI or a Linux machine.

### 原生内容起点 / Native content start

**注意 / Note:** `just nsh-dev` 只用默认 feature，不含 `tsx-panel`，不会挂载原生 Panel（`desktop/nsh-shell/src/app.rs:78-81`）。本次按 `just shell-tsx-dev` 的方式构建，后续任务的 macOS 验收也应如此。
`just nsh-dev` does not mount the native Panel. Build and run it as follows (later macOS acceptance needs the same):

```bash
just build-debug && just panel-tsx-bundle
cargo build -p aleph-nsh-shell --features tsx-panel
HOME=<tmp> ALEPH_HOME=<tmp-data> target/debug/aleph-server --bind 127.0.0.1 --port 18931 --desktop-ipc <tmp>/a.sock
HOME=<tmp> ALEPH_HOME=<tmp-data> ALEPH_SHELL_PANEL=tsx ALEPH_SHELL_PANEL_IPC=<tmp>/a.sock target/debug/aleph-nsh-shell
```

隔离的 Gateway（临时 HOME，`aleph-server pair` 配对），窗口 1180×800 pt，浅色默认主题，空数据。y 从窗口顶端起算，单位 pt。面板顶 = 34 pt 宿主色带 + 6 pt（`shell/Shell.tsx` 的 `mainInset()`，`m-1.5`）= 40。截图用 `screencapture -x -o -l <windowid>`；控件框取自 macOS 辅助功能树，分隔线取自 2x 截图的像素行。
Isolated gateway, 1180×800 pt window, light default theme, empty data. y is in points from the window top. Frames come from the accessibility tree, divider rows from the 2x pixels.

| 页签 / Tab | 顶部一行 / Top row | 首屏内容起点 / Content starts at y | 依据 / Source |
|---|---|---:|---|
| `aleph:chat` | 工具行 41–69（28 pt 按钮） | 69（工具行底）；其下 `gap-2`，对话区推算为 77 | 控件框；77 为按布局类推算 |
| `overview` | `PanelHeader` 至 74 | 74 | 像素分隔线 |
| `sessions`（仪表盘内） | `PanelHeader` 至 74 | 74 | 像素分隔线 |
| `agents` | `PanelHeader` 至 74 | 74 | 像素分隔线 |
| `projects` | `PanelHeader` 至 74 | 74 | 像素分隔线 |
| `teams` | `PanelHeader` 至 74 | 74 | 像素分隔线 |
| `terminal` | `PanelHeader` 至 74 | 74 | 像素分隔线 |
| `memory-nebula` | 无页头 / no header | 57（首个按钮行） | 控件框 |
| 设置 / Settings | 无页头 / no header | 65（「设置概览」标题框） | 控件框 |

截图 / Screenshots: [chat](2026-12-10-nsh-panel-frameless/before-chat.png) · [overview](2026-12-10-nsh-panel-frameless/before-overview.png) · [memory](2026-12-10-nsh-panel-frameless/before-memory.png)

### 代码量 / Line counts (`wc -l`)

| 文件 / File | 行 / Lines |
|---|---:|
| `desktop/nsh-shell/src/panel_surface.rs` | 301 |
| `desktop/nsh-shell/src/panel_surface/macos.rs` | 211 |
| `desktop/nsh-shell/src/panel_surface/linux.rs` | 176 |
| `desktop/nsh-shell/src/panel_surface/windows.rs` | 187 |
| `desktop/nsh-shell/src/app.rs` | 755 |
| `vendor/nsh-platform-windows/src/chrome.rs` | 3713 |
| `vendor/nsh-platform-windows/src/window.rs` | 3270 |
| `vendor/nsh-platform-windows/src/render.rs` | 4132 |
| `vendor/nsh-platform-linux/src/window.rs` | 3122 |
| `interfaces/panel/ui/Surface.tsx` | 119 |
| `interfaces/panel/ui/Layout.tsx` | 371 |
| `interfaces/panel/ui/index.ts` | 14 |
| `interfaces/panel/shell/Shell.tsx` | 1331 |
| `interfaces/panel/shell/ChatSidebar.tsx` | 111 |
| `interfaces/panel/shell/WorkspacePane.tsx` | 128 |
| `interfaces/panel/shell/PanelRightWorkspace.tsx` | 304 |
| `interfaces/panel/modules/Chat.tsx` | 2283 |
| `interfaces/panel/modules/chat/TeamConversation.tsx` | 373 |
| `interfaces/panel/modules/MemoryNebula.tsx` | 847 |
| `interfaces/panel/nsh.json` | 41 |
| `interfaces/panel/tests/style_guard.rs` | 174 |
| `docs/reference/FEATURE_LOCATOR.md` | 7351 |
| `docs/reference/DESKTOP_SHELL.md` | 123 |

### 滚动帧间隔 / Scroll frame intervals

一次性基准应用（不入库）：`nsh run --target macos --release --fps -v`，使用本分支 `interfaces/panel/ui/` 的副本（`PaneFrame column`、`PanelHeader`、`panelCard`、`groundGradient`），主题由 Rust `theme_tokens` 按三档透明度生成（暗色默认海拔）。窗口默认 1180×800。400 条对话卡片，每个 `requestAnimationFrame` 调一次 `scrollTo` 下移 6 pt，持续 5 秒，记录帧间隔；三档轮流 3 轮。Solid 不设 `backdropFilter`，其余两档为 `blur(24px) saturate(1.5)`。
Throwaway bench app, not committed: it drives a copy of the real `ui/` kit and scrolls 400 transcript cards by 6 pt per `requestAnimationFrame` for 5 s, three rounds per translucency.

| 轮 / Round | 档 / Mode | 帧 / Frames | 中位 / Median ms | p95 | p99 | 最大 / Max |
|---|---|---:|---:|---:|---:|---:|
| 1 | Solid | 300 | 16.66 | 18.36 | 18.57 | 18.69 |
| 1 | Frosted | 300 | 16.67 | 16.76 | 16.85 | 16.96 |
| 1 | Clear | 300 | 16.67 | 16.73 | 16.81 | 16.88 |
| 2 | Solid | 300 | 16.67 | 16.76 | 17.15 | 18.39 |
| 2 | Frosted | 300 | 16.67 | 16.76 | 17.16 | 18.37 |
| 2 | Clear | 300 | 16.66 | 16.77 | 17.16 | 18.11 |
| 3 | Solid | 300 | 16.67 | 16.75 | 17.00 | 17.14 |
| 3 | Frosted | 300 | 16.67 | 16.74 | 16.85 | 17.74 |
| 3 | Clear | 300 | 16.67 | 16.76 | 16.98 | 16.99 |

限制 / Limits: 这是控件包基准，不是真实聊天页（没有 Markdown、流式输出或 Gateway）；背景模糊层下方只有渐变地面，滚动内容在模糊面板内部。帧间隔受 60 Hz 垂直同步量化，只能发现掉帧，不能比较余量。第 1 轮 Solid 是启动后的第一段，p95 偏高未在后两轮复现。
This measures the kit, not the live Chat page. Intervals are vsync-quantised at 60 Hz, so they show dropped frames, not headroom.

### Panel 首帧时间 / Panel first frame

从启动 `aleph-nsh-shell` 进程到辅助功能树里出现聊天工具行按钮「展开工作区」（含连接 Gateway 并挂载聊天页），每 10 ms 轮询一次，然后结束进程。**debug 构建**，Gateway 已在运行，设备已配对，文件缓存为热。
Time from spawning the shell until the chat toolbar button appears in the accessibility tree (includes connecting and mounting Chat). Debug build, gateway already up, warm cache.

| 次 / Run | 1 | 2 | 3 | 4 | 5 | 6 | 中位 / Median |
|---|---:|---:|---:|---:|---:|---:|---:|
| ms | 525 | 532 | 551 | 539 | 544 | 548 | 542 |

这是挂载时间，不是第一个像素的时间；release 构建未测（超出本任务时间预算）。前后对比须用同一方法和 debug 构建。
This is time to mounted UI, not to first pixel; a release build was not measured. Compare only with the same method and a debug build.
