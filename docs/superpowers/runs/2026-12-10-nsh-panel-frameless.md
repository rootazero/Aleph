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
mkdir -p <tmp>/.aleph <tmp-data>
# Without this file the shell falls back to http://127.0.0.1:18790/, a real local gateway.
echo http://127.0.0.1:18931 > <tmp>/.aleph/.desktop-shell-target
# Terminal 1: isolated gateway
HOME=<tmp> ALEPH_HOME=<tmp-data> target/debug/aleph-server --bind 127.0.0.1 --port 18931 --desktop-ipc <tmp>/a.sock
# Terminal 2: mint a one-time pairing ticket (default TTL 300 s)
HOME=<tmp> ALEPH_HOME=<tmp-data> target/debug/aleph-server pair > <tmp>/pair.log 2>&1
# Native shell; paste <pairing-ticket> from <tmp>/pair.log into "Authorize this device", press Return
HOME=<tmp> ALEPH_HOME=<tmp-data> ALEPH_SHELL_PANEL=tsx ALEPH_SHELL_PANEL_IPC=<tmp>/a.sock target/debug/aleph-nsh-shell
```

条件：窗口 1180×800 pt，浅色默认主题，空数据。y 从窗口顶端起算，单位 pt。面板顶 = 34 pt 宿主色带 + 6 pt（`shell/Shell.tsx` 的 `mainInset()`，`m-1.5`）= 40。
Conditions: 1180×800 pt window, light default theme, empty data. y is in points from the window top.

两列各用一个定义 / One definition per column:

- **顶部栏底部 / Top bar bottom**：宿主色带，以及内容之上的页头、工具行、页签行或按钮行中最低者的下边缘；没有顶部栏时取面板顶 40。Bottom edge of the lowest of the host strip and any header, toolbar, tab or button row above the content; the panel top when there is none.
- **首个内容顶部 / First content top**：顶部栏之下第一个带可见边框或底色的内容块（卡片、输入框、画布、终端面）的上边缘。纯文字行与垂直居中的空状态不算。Top edge of the first block below the top bar that has a visible border or fill (card, input, canvas, terminal surface). Text-only lines and vertically centred empty states do not count.

量法：`screencapture -x -o -l <windowid>` 的 2x 原图，取固定 x 列上边框的像素行，pt = px / 2。唯一例外是聊天工具行底部：其按钮没有可见底色，取 macOS 辅助功能树的控件框（y=41, h=28）。
Method: border pixel rows in the 2x captures, pt = px / 2. The one exception is the chat toolbar bottom, taken from the accessibility frame (y=41, h=28) because its buttons have no visible background.

| 页签 / Tab | 顶部栏底部 / Top bar bottom | 首个内容顶部 / First content top |
|---|---:|---:|
| `aleph:chat` | 69（工具行 / toolbar，AX） | 未测量 / not measured ¹ |
| `overview` | 74（`PanelHeader`） | 90（首张卡片 / first card） |
| `terminal` | 74（`PanelHeader`） | 118（终端面 / terminal surface）² |
| `agents` | 206（页签下的按钮行 / button row under the tabs） | 254（首张卡片 / first card）³ |
| `sessions`（仪表盘内 / in dashboard） | 74（`PanelHeader`） | 90（搜索框 / search field） |
| `projects` | 74（`PanelHeader`） | 未测量：主面板为空 / not measured: main pane is empty |
| `teams` | 150（「刷新团队」按钮行 / button row） | 未测量 ⁴ / not measured |
| `memory-nebula` | 85（首个按钮行 / button row） | 97（星图画布 / graph canvas） |
| 设置 / Settings | 40（无顶部栏，面板顶 / no top bar, panel top） | 103（首张卡片 / first card）⁵ |

1. 对话区：未测量（空会话没有可读取的对话区元素）：只有垂直居中的空状态，对话区容器没有可见边缘，也没有记录其辅助功能框。Not measured: an empty session shows only a centred empty state, and the transcript container has no visible edge or recorded frame.
2. 终端面之上另有纯文字状态行「没有终端会话」。A text-only status line sits above the surface.
3. 按钮行与首张卡片之间有两行纯文字（`main`、工作区文件数）。Two text-only lines sit between the button row and the card.
4. 按钮行之下只有纯文字「暂无团队」，没有记录其辅助功能框。Only a text-only empty state follows, with no recorded frame.
5. 首个纯文字标题「设置概览」的辅助功能框从 y=65 起。The text title above the card starts at y=65 (accessibility frame).

九个页签都已截图，仓库只提交其中三张。原图在 `/tmp/claude-1000/s/973549378317/scratchpad/native/`（可能被清理）：`chat.png`、`overview.png`、`terminal.png`、`agents.png`、`sessions.png`、`projects.png`、`teams.png`、`memory.png`、`settings.png`。
All nine tabs were captured; only three are committed. The originals are in that directory, which may be purged.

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

参数 / Parameters:

- 源码 / Sources（本地保留，git 忽略 / kept locally, git-ignored）：`.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/bench/`（`app/` 基准应用，`themedump/` 生成 `themes.ts`）。
- 布局：左侧 `PaneFrame role="navigation"` 列，宽 `w-64`，只显示当前档名；右侧 `PaneFrame role="main"`，含 `PanelHeader` 与 `Scroll`。Left `w-64` column showing the mode name; main pane with header and scroller.
- 卡片内容 / Card content：一行标签（`assistant` 或 `user` · 序号）加一段会换行的中英长段落。A tag row plus a long wrapping zh/en paragraph.
- 时序 / Timing：启动后静置 3 s；每次切换透明度并回到顶部后静置 1.5 s，再计 5 s。3 s settle after launch, 1.5 s per level before each 5 s run.
- 百分位 / Percentiles：帧间隔升序排列，取下标 `min(n-1, floor(p*n))`（不插值）；中位 p=0.5，最大 p=1。Sorted intervals, nearest index without interpolation.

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

## 任务 3：Linux 窗口按钮 / Task 3: Linux window controls

- 拖动：`press` 和 `begin_move` 通过 `event_window` 从嵌入视图的 `root()` 取得外层 `gtk::Window`。指针越过 GTK 阈值后，`begin_move` 请求该窗口的 GDK toplevel 开始移动。/ Dragging works through `event_window`, which resolves the embedded view's `root()` to the outer `gtk::Window` for both `press` and `begin_move`. Once the pointer crosses GTK's drag threshold, `begin_move` starts moving that window's GDK toplevel. `vendor/nsh-platform-linux/src/input.rs:559`, `vendor/nsh-platform-linux/src/input.rs:763`, `vendor/nsh-platform-linux/src/chrome.rs:445`, `vendor/nsh-platform-linux/src/chrome.rs:502`
- 配色：Panel 宿主调用 `set_color_scheme` 后，`schemes_applied` 为两组按钮重新应用 `controls_scheme(main_dark(surface))`。/ When the Panel host calls `set_color_scheme`, `schemes_applied` reapplies `controls_scheme(main_dark(surface))` to both groups of buttons. `desktop/nsh-shell/src/panel_surface/linux.rs:60`, `desktop/nsh-shell/src/panel_surface.rs:277`, `vendor/nsh-platform-linux/src/window.rs:984`, `vendor/nsh-platform-linux/src/window.rs:1031`
- Linux 测试机结果待补充。/ Linux test-host result pending.
