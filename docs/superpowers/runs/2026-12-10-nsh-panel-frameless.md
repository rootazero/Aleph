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

## 任务 7：macOS 验收 / Task 7: macOS acceptance

同一台 Mac mini M4（macOS 27.2.1，26B131），在空数据、临时 `HOME` 与 `ALEPH_HOME`、独立 Gateway 端口及 socket 上运行。验证目录 `V` 指 `.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-validation/`。各次运行的 PID、退出状态及临时目录清理见 `V/native-*-lifecycle.log`、`V/native-lifecycle.log`、`V/firstframe-lifecycle.log` 和各 Gateway 的 `gateway-cleanup.json`。

The same M4 Mac mini ran each test with empty data, temporary home and data directories, and a dedicated Gateway port and socket. `V` refers to the local validation directory above. Lifecycle logs and Gateway cleanup receipts record PIDs, exit status and temporary-directory cleanup.

### Step 1　WebView 矩阵 / WebView matrix

`qa/nsh_panel_titleband.py` 的目标为九页 × 静止和滚动 × 浅色和深色 × 侧栏开和关，共 72 张。首次 `V/webview.log` 与复跑 `V/webview-rerun.log` 均退出 1，均采到 0/72。第五轮用分支 Panel 得到 72/72 个 DOM 样本，采集器报 `PASS`，截图内容区均为空白，视觉验收待完成。前两次 `title-band-error` 原始载荷如下。

The driver targets 72 screenshots across nine pages, two scroll states, two schemes and two sidebar states. The first two live WebView runs exited 1 with 0/72 screenshots. The fifth round collected 72/72 DOM samples with the branch Panel and the collector reported `PASS`. Every screenshot had a blank content area, leaving visual acceptance open. The original error payloads follow.

```json
{"message":"Error: Timed out waiting for mounted Chat panel"}
{"message":"Error: Timed out waiting for mounted Chat panel or pairing form"}
```

`V/{webview,webview-rerun}/webview-runtime.json` 保留事件及运行 ID，载荷没有 URL、DOM 就绪状态或顶层元素名。首次 `V/webview/gateway/gateway-cleanup.json` 报告资源变化，原始 HTML 只有每次响应注入的 CSP nonce 不同。`a424f983ed` 使共享 QA 比较规范化 HTML，在 `V/webview-rerun/gateway/gateway-cleanup.json` 中得到 `panel_assets_unchanged: true`。驱动执行到了等待界面，复跑期间既未识别 Chat 也未识别预期配对表单。可能的原因是 WebView 启动或路由未到达预期页面，现有载荷不足以定位。此任务到此停止 WebView 复跑。

The runtime JSON retains the events and run IDs. The payload has no URL, document readiness or top-level element names. The first cleanup receipt detected the per-response CSP nonce in the served HTML. The shared comparator added in `a424f983ed` reported stable assets in the retry. The driver reached the UI wait, but detected neither Chat nor the expected pairing form. Startup or routing may have stopped short of the expected page. The payload cannot resolve the cause, and the retry completed the WebView attempts for this task.

#### 二轮审核后的 WebView 诊断 / WebView diagnostic after the second review

重新编译嵌入新驱动的调试 Shell 后，仅运行一次 WebView 诊断。采集器运行限时 220 秒，外层进程硬限时 10 分钟。收到 `title-band-ready` 后，驱动仍在等待 Chat 或配对表单时超时，未发出 `title-band-mounted`。结果为 **BLOCKED，0/72，退出 `1`**。Shell 正常退出，Gateway 清理回执确认隔离目录已移除、Panel 资源一致。原始事件、采样报告与清理回执保存在 `.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix2-validation/diagnostic-webview/`。

The debug Shell was rebuilt with the updated driver for one WebView diagnostic. The collector limit was 220 seconds, with a ten-minute hard process limit. The driver emitted `title-band-ready` and still timed out waiting for Chat or the pairing form before `title-band-mounted`. The result was **BLOCKED, 0/72, exit `1`**. The Shell exited cleanly. The Gateway receipt confirms fixture removal and stable Panel assets. The validation directory above retains the raw events, capture report and cleanup receipt.

#### DOM 快照定位启动路由 / Startup route diagnosis from the DOM snapshot

嵌入超时快照的调试 Shell 只运行了一次诊断，采集限时 220 秒，外层硬限时 10 分钟。23 ms 收到 `title-band-ready`，15,031 ms 收到 `title-band-error`。快照显示 WebView 停在 `/v1/panel/`，hash 为空，`readyState=complete`，主区域和侧栏按钮均已挂载。77 个带 `aria-label` 的元素中包含「仪表盘」「概览」「已连接」，正文显示 Gateway 健康，Chat 输入区缺失，输入框总数为 0。采集器退出 `1`，结果为 **BLOCKED，0/72**。Shell 退出 `0`，Gateway 回执确认夹具已移除且资源一致。 [运行事件](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-validation/diagnostic-webview/webview-runtime.json) · [采样报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-validation/diagnostic-webview/title-band.json)

The debug Shell with the timeout snapshot made one diagnostic run, with a 220-second collector limit and a ten-minute hard limit. It emitted `title-band-ready` at 23 ms and `title-band-error` at 15,031 ms. The snapshot shows `/v1/panel/` with an empty hash, `readyState=complete`, and both the main pane and sidebar button mounted. The 77 ARIA-labeled elements included Dashboard, Overview and Connected. The body reported a healthy Gateway, the Chat composer was absent, and there were zero fields. The collector exited `1` with **BLOCKED, 0/72**. The Shell exited `0`, and the Gateway receipt confirms fixture removal and stable assets. [Runtime events](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-validation/diagnostic-webview/webview-runtime.json) · [Capture report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-validation/diagnostic-webview/title-band.json)

原驱动先等待 Chat 或配对表单，进入矩阵后才切到 `#/chat`。已连接的仪表盘无法通过这道等待。`1cedbc6cc8` 改为识别任意已挂载的 Panel 或配对表单，等 Shell 就绪后主动切到 `#/chat`，看到 Chat 输入区才发出 `title-band-mounted`。默认仪表盘的 Node 回归在修复前失败，修复后 Node 17/17、Python 60/60 均通过。该轮实机诊断使用的是修复前的驱动。 [定向回归日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-validation/dashboard-route-red.log) · [验证报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-report.md)

The driver waited for Chat or pairing before its matrix loop navigated to `#/chat`. The connected dashboard could never satisfy that wait. Commit `1cedbc6cc8` waits for a mounted Panel or the pairing form, explicitly navigates to `#/chat` once the Shell mounts, and emits `title-band-mounted` when the composer appears. The Node regression for the default dashboard failed before the fix. After the fix, Node passed 17/17 and Python passed 60/60. That diagnostic used the driver from before the fix. [Regression log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-validation/dashboard-route-red.log) · [Validation report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix3-report.md)

#### 修正中段判定后的单次 WebView 矩阵 / Single WebView matrix after correcting the middle-sample rule

在工作树自己的 Cargo 目标目录重建调试 Shell，沿用临时 HOME 与独立端口的隔离 Gateway。采集限时 220 秒，外层硬限时 10 分钟。驱动在 31 ms 发出 `title-band-ready`，392 ms 发出 `title-band-mounted`，15,411 ms 报等待浅色主题超时。快照确认 `#/chat`、主区域、侧栏按钮和输入区均已挂载。采集器 **FAIL，0/72，0 个 `N/A`，退出 `1`**，无截图。Shell 退出 `0`，Gateway 确认夹具已移除且资源一致。 [采集日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-validation/webview.log) · [运行事件](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-validation/webview/webview-runtime.json) · [采样报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-validation/webview/title-band.json)

The debug Shell was rebuilt in the worktree's Cargo target directory. The isolated Gateway used a temporary HOME and a dedicated port. The collector had a 220-second limit and a ten-minute outer hard limit. The driver emitted `title-band-ready` at 31 ms and `title-band-mounted` at 392 ms, then timed out waiting for the light theme at 15,411 ms. The snapshot confirms `#/chat` with the main pane, sidebar button and composer mounted. The collector exited `1` with **FAIL, 0/72, 0 `N/A`** and no screenshots. The Shell exited `0`. The Gateway confirmed fixture removal and stable assets. [Collector log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-validation/webview.log) · [Runtime events](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-validation/webview/webview-runtime.json) · [Capture report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-validation/webview/title-band.json)

```text
FAIL Error: Timed out waiting for theme light
FAIL Incomplete screenshot matrix: 0/72 samples
```

NSH Web 0.8.0 的 DOM `click` 处理不会触发控件的 `onPress`。`a1654869e9` 改为先聚焦控件再发送 Enter，覆盖侧栏与主题选择的交互。Node 回归修复前失败，修复后 Node 18/18、Python 61/61 通过。本轮只有上述一次实机运行，修复后的矩阵待验。复用的 Gateway 嵌入包仍包含基线已删除的「打开画布库」。 [验证报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-report.md)

The NSH Web 0.8.0 DOM `click` handler does not invoke a control's `onPress`. Commit `a1654869e9` focuses the control and sends Return for the sidebar and theme picker interactions. The Node regression failed before the fix. After the fix, Node passed 18/18 and Python passed 61/61. This round used one live run, so the corrected matrix path still awaits live validation. The reused Gateway's embedded Panel bundle still contained the Open Canvas library button that the baseline removed. [Validation report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix4-report.md)

#### 分支 Panel 的单次 WebView 矩阵 / One WebView matrix with the branch Panel

`16e45a6a0b` 持续检测配对表单，首次出现时发出 `title-band-pairing`，等已连接的仪表盘出现后再进入 Chat。两个新用例分别覆盖表单与 Shell 同时出现和晚于 Shell 出现。修复前这两个用例失败，修复后三个定向用例及全量 Node 20/20、Python 62/62 通过。`9cbf9501f4` 让隔离 Gateway 可通过 `--panel-web-dir` 提供分支产物。实际收到的 HTML 去除 HTTP 动态 CSP nonce 后与打包文件一致，`app.9b063ef61c.js` 及 `nsh.fa1773830c.wasm` 的 SHA-256 也分别一致。HTTP JS 含 `967ac525c5` 引入的 `Turn on Voice in Settings`，已移除 `Open Canvas library`。 [资源核对](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/asset-freshness.log)

Commit `16e45a6a0b` polls for the pairing form, emits `title-band-pairing` on first appearance, and waits for the connected Dashboard before navigating to Chat. Both new pairing scenarios failed before the fix. All three focused cases passed afterward, along with all 20 Node and 62 Python tests. Commit `9cbf9501f4` lets the isolated Gateway serve the branch package through `--panel-web-dir`. The served HTML matches the package after removing the injected CSP nonce. The JS and WASM hashes match for `app.9b063ef61c.js` and `nsh.fa1773830c.wasm`. The HTTP JS contains `Turn on Voice in Settings` from `967ac525c5`. The old `Open Canvas library` string is absent. [Asset verification](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/asset-freshness.log)

第一次启动在导入采集器时退出 `1`，Homebrew Python 报 `ModuleNotFoundError: No module named 'jsonschema'`，未启动 Gateway 或 WebView，未产生裁决。改用通过全量测试的 Python 绝对路径执行唯一一次实机矩阵。调试 Shell 在本工作树重建，隔离 Gateway 使用临时 HOME 和独立端口，采集器限时 220 秒，外层硬限时 10 分钟。实机走已连接仪表盘路径，未触发表单。采集器退出 `0`，记录 72/72 个样本、28 个 `N/A`、零失败消息。Shell 退出 `0`，Gateway 清理回执确认夹具已移除且资源一致。 [启动日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/aborted-launch.log) · [采集器日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/webview.log) · [样本报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/webview/title-band.json)

The initial launch exited `1` during import with `ModuleNotFoundError: No module named 'jsonschema'` under Homebrew Python. It produced no verdict and started neither Gateway nor WebView. The sole live matrix used the absolute path to the Python that passed the full QA suite. It used the debug Shell rebuilt in the worktree, an isolated Gateway with a temporary HOME and dedicated port, a 220-second collector limit, and a ten-minute outer limit. The live run started on the already connected Dashboard. The collector exited `0` with 72/72 samples, 28 `N/A` and no failure messages. The Shell exited `0`, and Gateway cleanup confirmed fixture removal and stable assets. [Launch log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/aborted-launch.log) · [Collector log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/webview.log) · [Sample report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/webview/title-band.json)

```text
PASS 44 applicable captures (28 N/A); all stationary samples have zero foreign title-band controls
```

Fix5 状态为 **DOM PASS / 像素未验证**。人工逐张检查了 72 张 PNG，未发现敏感信息。全部截图为空白，SHA-256 相同，内容区纯白，仅可见原生 Aleph 标题栏。该次采集器以 `screencapture` 的退出状态和 PNG 文件大小确认截图写入，因此上方的 `PASS` 只覆盖 DOM。自动证据凭据扫描被 CC Safety Net 阻止。原始日志、截图及采样产物保存在本地验证目录。 [截图复核](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/screenshot-review.log)

Fix5 status was **DOM PASS / pixel unverified**. Visual inspection covered all 72 PNGs and found no sensitive information. All captures were blank, with the same SHA-256, a white content area, and only the native Aleph title bar visible. The collector checked the capture command exit status and PNG size, so the `PASS` above covers DOM samples only. CC Safety Net blocked the automated credential scan. Raw logs, screenshots and samples are in the local validation directory. [Screenshot review](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix5-validation/screenshot-review.log)

#### 可见窗口捕获与像素校验 / Visible-window capture and pixel validation

两次单独的短时诊断均使用临时 HOME、独立 Gateway 端口和 5 分钟外层硬限时，每次在两次 Chat 采样后结束。诊断 1 显示 Shell 已在前台，两个 layer 0 的 Aleph 窗口同为 `1180×832`。旧采集器选中离屏的 `56985`，其解码 RGBA 与 fix5 代表图完全相同。激活及 AX Raise 后仍为空白。可见的 `56986` 在重叠区域已经显示 Chat。诊断 2 对比可见窗 `56996` 的 `screencapture -l` 和同边界 `-R`，两种方式均有 WebView 像素。 [诊断 1](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/diagnostic-1.log) · [诊断 2](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/diagnostic-2.log) · [像素对照](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/diagnostic-summary.log)

Two brief diagnostic launches used temporary HOME directories, separate Gateway ports, and a five-minute outer limit each. Each stopped after two Chat samples. In diagnostic 1, the Shell was already frontmost and had two `1180×832` layer-0 Aleph windows. The old collector selected off-screen window `56985`, whose decoded RGBA matched a representative fix5 capture exactly. Activation and AX Raise left it blank. Visible window `56986` had already painted Chat in the overlapping screen region. In diagnostic 2, both `screencapture -l` on visible window `56996` and `-R` on its bounds captured the WebView. [Diagnostic 1](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/diagnostic-1.log) · [Diagnostic 2](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/diagnostic-2.log) · [Pixel comparison](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/diagnostic-summary.log)

`b74cd99faf` 只从可见窗口中选取最大的 layer 0 Shell 窗口。`a6a80a3f68` 用 macOS 系统框架解码 PNG，拒绝标题带下方为单色的截图，并拒绝同页、同侧栏和同滚动位置下像素完全相同的明暗帧。窗口和像素用例先失败后通过。完整 QA 为 Python 67/67、Node 20/20。 [Python](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/python.log) · [Node](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/node.log)

Commit `b74cd99faf` selects the largest visible layer-0 Shell window. Commit `a6a80a3f68` uses macOS system frameworks to decode PNGs, rejects uniform content below the title band, and rejects identical light and dark frames for the same page, sidebar state, and scroll position. The window and pixel tests failed before the fixes and passed afterward. The full QA suites passed 67/67 Python and 20/20 Node tests. [Python](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/python.log) · [Node](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/node.log)

唯一一次正式矩阵采用默认 PATH 的 Python 绝对路径，外层硬限时 10 分钟，临时 HOME 和 Gateway 独立端口 `56065`，选中可见窗 `57007`。72/72 个样本中 43 个通过、28 个 N/A、1 个 incomplete，退出 `1`，没有重跑。72 张 `2360×1664` PNG 均通过像素守卫，36/36 组对应明暗帧的像素不同。必测的暗色 Agents 侧栏开启中段显示「正在加载智能体…」，滚动为 `0/0`。Shell 正常退出，Gateway 夹具已移除且资源一致。 [采集日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/webview.log) · [计数与像素核验](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/webview-summary.log)

The sole formal matrix used the default-PATH Python by absolute path, a ten-minute outer limit, a temporary HOME, and isolated Gateway port `56065`. It selected visible window `57007`. All 72 samples were captured, with 43 passing, 28 N/A, and one incomplete. The collector exited `1` and the run was final. All 72 `2360×1664` PNGs passed the pixel checks, and all 36 corresponding light and dark frames differed. The required dark Agents sample with the sidebar open was still loading agents and measured `0/0` scroll. The Shell exited normally, and the Gateway fixture and asset checks passed. [Collector log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/webview.log) · [Counts and pixel checks](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/webview-summary.log)

```text
INCOMPLETE 1 required middle captures had no scrollable content
```

人工检查了两种主题、两种侧栏状态和静止及有效中段截图。原生 Aleph 标题栏下方的 WebView 标题带可见左侧侧栏开关、右侧通知铃，以及 Chat 的会话栏开关。有效中段的滚动内容留在标题带下方。人工检查未见敏感信息，当前文本凭据扫描未命中。 [标题带对照](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/screenshot-title-bands.png) · [人工审图](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/screenshot-review.log)

Visual inspection covered both themes, both sidebar states, and rest and valid middle samples. Below the native Aleph title bar, the WebView title band showed the sidebar toggle on the left, the notification bell on the right, and the session-list toggle on Chat. Scrolled content stayed below the band in the valid middle samples. The visual review found no sensitive material, and the current credential scan found no matches in text artifacts. [Title-band comparison](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/screenshot-title-bands.png) · [Screenshot review](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix6-validation/screenshot-review.log)

#### 第七轮 WebView 验证 / Seventh WebView verification pass

本轮结论为 **DOM 通过，像素证据不完整**。当时的像素守卫过宽，11 张仍显示加载提示，实机矩阵先于 `0cd590a60b`。

**DOM PASS, pixel evidence partial: weak guard, 11 loading frames, `0cd590a60b` not exercised.**

`84b8f5251c` 等待目标页完成加载，并在滚动容器和 `scrollMax` 连续两帧一致后定位，定位后再确认两帧。静止和中段都使用该判据。10 秒超时产生带页签、主题、侧栏状态和采样位置的 `INCOMPLETE`。Agents 必测中段的零溢出规则仍适用。`5e0d4fc427` 使用标题带已启用的通知按钮识别任何起始页上的连接状态，测试覆盖已连接的 Sessions 启动和配对表单延迟出现。`5675868ee0` 添加了 TOML U+007F 转义及路径往返测试。第五轮报告首行改为 **DOM PASS / pixel UNVERIFIED**。全量 QA Python 69/69 和 Node 23/23 通过。 [第七轮报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-report.md)

Commit `84b8f5251c` waits for the target page to finish loading and for the scroll container and `scrollMax` to match across two frames before setting the scroll position. It confirms the layout for two more frames. This applies to rest and middle samples. A 10-second timeout reports `INCOMPLETE` with the tab, theme, sidebar state, and sample position. The required Agents middle sample still requires overflow. Commit `5e0d4fc427` detects connection using the enabled title-band Alerts control. Its tests cover a connected Sessions start and delayed pairing. Commit `5675868ee0` escapes U+007F in TOML and tests a path round trip. The fix5 report opens with **DOM PASS / pixel UNVERIFIED**. The full QA suites passed, with 69 Python and 23 Node tests. [Fix7 report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-report.md)

唯一一次矩阵在 `5675868ee0` 执行，使用嵌入驱动已逐字节核验的 Debug Shell 及隔离 Gateway，沿用经 HTTP 核对的 fix5 分支 Panel 包。临时 HOME，独立端口 56554，采集器限时 220 秒，外层 `gtimeout --kill-after=15s 585s`。采集器和 Shell 均退出 `0`，清理回执确认夹具移除与 Panel 资源一致。结果为 **44 通过，28 N/A，0 incomplete，0 fail**。当时的守卫从整窗顶部裁去 40 pt，72/72 张截图的裁区均有非单色像素，36/36 组同状态的整帧明暗像素不同。 [矩阵日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/webview.log) · [像素与资源核对](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/pixel-assets.log)

The single matrix ran at `5675868ee0` with the byte-verified driver embedded in the Debug Shell and the isolated Gateway serving the HTTP-verified fix5 branch package. It used a temporary HOME, dedicated port 56554, a 220-second collector limit, and `gtimeout --kill-after=15s 585s`. The collector and Shell both exited `0`, and cleanup confirmed the fixture was removed and the served Panel assets were unchanged during the run. Counts were **44 pass, 28 N/A, 0 incomplete, 0 fail**. The guard then cropped 40 pt from the whole window. All 72 crops had non-uniform pixels, and all 36 matched light and dark full frames differed. [Matrix log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/webview.log) · [Pixel and asset checks](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/pixel-assets.log)

```text
PASS 44 applicable captures (28 N/A); all stationary samples have zero foreign title-band controls
```

人工查看两种主题、侧栏开闭、静止和中段截图。原生 Aleph 标题栏下方 40 pt 标题带左侧为侧栏开关，右侧为通知铃及 Chat 会话栏开关。暗色侧栏开启的 Agents 中段显示已加载的默认智能体详情，`scrollTop=14`、`scrollMax=29`，内容留在标题带下方。联络表覆盖 72 张截图，未见敏感内容，文本凭据扫描未命中。审图还发现四张浅色 Chat 仍显示会话列表的加载提示，七张 Overview 仍显示指标读取提示。`0cd590a60b` 补全这些判据并支持 WebView 拼接的加载文本，带拼接文本的回归先失败后通过。此补丁仅经测试套件验证，实机矩阵保留一次。 [标题带对照](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/screenshot-title-bands.png) · [人工审图](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/screenshot-review.log) · [凭据扫描](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/credential-scan.log)

The visual review covered both themes and sidebar states at rest and mid-scroll. Below the native Aleph title bar, the 40 pt band kept the sidebar toggle at the left and the alert bell and Chat session-list toggle at the right. The dark, sidebar-open Agents middle frame showed the default agent detail at `scrollTop=14` and `scrollMax=29`, below the band. The 72-image contact sheets showed no sensitive material, and the text credential scan had zero matches. Four light Chat frames still showed the Sessions loading placeholder, and seven Overview frames still showed metrics being checked. Commit `0cd590a60b` covers both signals and recognizes loading messages in concatenated WebView text. The concatenated-text regression failed before the fix and passed afterward. The single live matrix preceded that commit. [Title-band comparison](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/screenshot-title-bands.png) · [Screenshot review](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/screenshot-review.log) · [Credential scan](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix7-validation/credential-scan.log)

#### 第八轮 WebView 验证 / Eighth WebView verification pass

`5ba855188f` 在 DOM 标题带下沿裁出正文。WebView 的底边与窗口底边对齐，驱动记录视口高度 `window.innerHeight`。采集器用截图像素高度除以窗口点数高度得到缩放率，再用整窗高度减去 WebView 视口的像素高度求出 WebView 顶边。DOM 标题带的 `y + height` 转成像素后加到该顶边。正文区域四边内缩 4 pt，半透明圆角像素从直方图和明暗比较中排除。实机 72 帧的几何一致，视口 800 pt、窗口 832 pt、缩放 2×、标题带下沿 y=144 px、正文裁区 `(8, 152, 2344, 1504)` 像素。 [采集统计](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview-summary.log)

Commit `5ba855188f` crops the screenshot below the DOM title band. The WebView reaches the bottom of the window, and the driver records its `window.innerHeight`. Dividing the capture height in pixels by the window height in points gives the scale. Subtracting the scaled viewport from the capture height locates the WebView top. The scaled DOM band bottom (`y + height`) is relative to that top. The crop insets each edge by 4 pt, and translucent corner pixels are excluded from both the histogram and theme comparison. All 72 live frames measured an 800 pt viewport and an 832 pt window, at 2× scale. The band ended at y=144 px and the content crop was `(8, 152, 2344, 1504)` pixels. [Capture summary](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview-summary.log)

守卫要求正文至少 0.10% 的不透明像素与主色相差 16/255，按 sRGB 三通道中的最大绝对差值判断。明暗比较使用正文裁区像素哈希。fix7 离线重测从截图测得 WebView 起点 y=64 px 并推算历史视口 800 pt。达标像素占比最小值、第一四分位数、中位数、第三四分位数、最大值为 **0.3519%、1.6354%、5.4781%、17.1791%、44.8965%**。72/72 张通过、36/36 对明暗裁图不同。fix5 空白对照的达标像素为 **0/3,525,364**，守卫拒绝。合成 2× PNG 回归先失败后通过，覆盖仅绘出原生栏和 WebView 标题带、正文单像素离群或低对比度、仅原生栏有主题差别，以及有正常正文像素的帧。历史命令记录核实 `/Users/zouguojun/.uv/.venv/bin/python3 -m unittest discover -s qa` 通过 128 项，`node --test qa/lib/ws.test.mjs qa/nsh_panel_driver.test.mjs qa/nsh_voice/*.test.cjs` 通过 42 项。一次宽范围 Python 运行的原生资源计量线程数断言波动为 2 对 1，随后同一命令通过。控制器在 `3b07b09b86` 用标准命令 `/Users/zouguojun/.uv/.venv/bin/python3 -m unittest discover -s qa -p 'test_nsh_panel_*.py'` 通过 70 项，用 `node --test qa/nsh_panel_driver.test.mjs` 通过 23 项。 [离线测量](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/offline-pixels.log) · [回归 RED](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/pixels-red.log) · [Python](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/python.log) · [Node](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/node.log)

The guard requires at least 0.10% of opaque interior pixels to differ from the dominant color by at least 16/255 in any sRGB channel. Theme fingerprints hash the cropped content pixels. The offline fix7 comparison measured the historical WebView boundary at y=64 px and inferred an 800 pt viewport. The qualifying pixel shares at minimum, first quartile, median, third quartile and maximum were **0.3519%, 1.6354%, 5.4781%, 17.1791%, 44.8965%**. All 72 crops passed and all 36 matched theme pairs differed. The fix5 blank had **0/3,525,364** qualifying pixels and failed the guard. Synthetic 2× PNG regressions failed before the change and passed afterward. They cover a painted native bar and band over blank content, a single outlier or low-contrast content, a native-bar-only theme difference, and painted page content. Command history confirms that `/Users/zouguojun/.uv/.venv/bin/python3 -m unittest discover -s qa` passed 128 tests and `node --test qa/lib/ws.test.mjs qa/nsh_panel_driver.test.mjs qa/nsh_voice/*.test.cjs` passed 42. One run of the broader Python suite hit a transient native meter thread-count assertion, 2 versus 1, and passed when the same command was rerun. At `3b07b09b86`, the controller ran the standard commands `/Users/zouguojun/.uv/.venv/bin/python3 -m unittest discover -s qa -p 'test_nsh_panel_*.py'` (70 passed) and `node --test qa/nsh_panel_driver.test.mjs` (23 passed). [Offline measurements](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/offline-pixels.log) · [Regression RED](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/pixels-red.log) · [Python](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/python.log) · [Node](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/node.log)

唯一一次矩阵使用在当前工作树 `target/task-7-fix2` 重建的 Debug Shell。其内嵌驱动与最终源文件逐字节相同，包含 `0cd590a60b`。隔离 Gateway 经 `--panel-web-dir` 在端口 57473 提供 fix5 分支 Panel 包。Panel 源码与打包基线一致，HTTP 资源验证通过。使用临时 HOME，采集器由默认 PATH 解析出的 Python 绝对路径启动，Homebrew 目录追加在 PATH 末尾。采集限时 220 秒，外层为 `gtimeout --kill-after=15s 585s`。采集器和 Shell 均退出 0，夹具清理成功。**44 通过、28 N/A、0 incomplete、0 fail**。72/72 张正文裁图通过守卫，36/36 组明暗正文不同，4 个 Agents 中段均为 `14/29`。采集器原文如下。 [预检](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview-preflight.log) · [矩阵日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview.log) · [退出码](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview.exit)

The single matrix used the Debug Shell rebuilt under this worktree’s `target/task-7-fix2`. The embedded driver matched the final source byte for byte and included `0cd590a60b`. An isolated Gateway on port 57473 served the fix5 branch package through `--panel-web-dir`. Panel sources matched the packaging baseline, and the HTTP asset check passed. The collector used a temporary HOME, the default-PATH Python by absolute path, and Homebrew directories appended to PATH. The collector limit was 220 seconds with an outer `gtimeout --kill-after=15s 585s`. The collector and Shell exited 0 and the fixture was removed. **44 pass, 28 N/A, 0 incomplete, 0 fail**. All 72 content crops passed, all 36 matching theme pairs differed, and all four Agents middle samples were `14/29`. [Preflight](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview-preflight.log) · [Matrix log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview.log) · [Exit code](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/webview.exit)

```text
PASS 44 applicable captures (28 N/A); all stationary samples have zero foreign title-band controls
```

人工审阅 72 张截图。原生 Aleph 标题栏下方的 WebView 标题带左侧始终为侧栏开关，右侧为通知铃，Chat 的会话列表开关紧邻通知铃。浅色背景明亮、暗色为藏蓝。Agents 和 Settings 正文在带下滚动。加载占位 0、全空白 0。Chat、Terminal、Sessions、Projects、Teams 各 8 张显示空数据态。Overview 8 张指标已加载，近期活动面板为空，定时任务能力关闭。Memory 8 张显示 `memory_unavailable`，因为 QA 夹具关闭了记忆能力。逐张名单和能力配置出处见第八轮报告。人工检查未见敏感内容，扫描 38 个文本产物，凭据命中 0。 [第八轮报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-report.md) · [审图名单](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/screenshot-review.log) · [标题带](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/screenshot-title-bands.png) · [凭据扫描](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/credential-scan.log)

The manual review covered all 72 captures. The WebView band below the native Aleph title bar held the sidebar toggle on the left and the notification bell on the right, with Chat’s session-list toggle beside it. The band was pale in light mode and navy in dark mode. Agents and Settings scrolled below the band. There were zero loading placeholders and zero wholly blank screenshots. Chat, Terminal, Sessions, Projects, and Teams each had eight empty-data frames. Overview had eight frames with loaded metrics, an empty recent-activity panel, and scheduling disabled. Memory had eight frames showing `memory_unavailable` because the isolated QA fixture disables memory. The fix8 report lists every affected filename and the fixture configuration. Manual review found no sensitive content, and the scan of 38 text artifacts found no credential matches. [Fix8 report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-report.md) · [Screenshot list](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/screenshot-review.log) · [Title bands](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/screenshot-title-bands.png) · [Credential scan](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix8-validation/credential-scan.log)

#### 第九轮 WebView 验证 / Ninth WebView verification pass

`66854a0b85` 为 Overview 增加 `Loading scheduled activity…`／`正在加载定时任务活动…` 和 `Loading run history…`／`正在加载运行历史…`。指标先完成时，驱动会继续等待活动及历史读取结束。唯一一次实机矩阵在该提交完成。矩阵之后，`b6e2696900` 补齐宽布局自动展开智能体后可能出现的 `Loading configured models…`／`正在加载已配置模型…` 和 `Loading users…`／`正在加载用户…`。两组修复的 Node 回归都先失败后通过。九个默认页面的源码复核将其他命中追溯至单独子路由、选中记录或手动打开的面板，明细见报告。Agents 后续补丁由 Node 回归验证，本轮矩阵只有一次。 [报告与排除清单](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-report.md)

Commit `66854a0b85` added `Loading scheduled activity…` / `正在加载定时任务活动…` and `Loading run history…` / `正在加载运行历史…` for Overview. The driver waits for activity and history after the metrics resolve. The single live matrix ran at that commit. After the matrix, `b6e2696900` added `Loading configured models…` / `正在加载已配置模型…` and `Loading users…` / `正在加载用户…` for the agent automatically opened at wide layout. Both Node regressions failed before their fixes and passed afterward. The nine-route audit traced the other labels to separate subroutes, selected records or panels opened by user action. Node regression evidence covers the follow-up Agents patch. [Report and excluded labels](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-report.md)

最终 QA 的 `/Users/zouguojun/.uv/.venv/bin/python3 -m unittest discover -s qa -p 'test_nsh_panel_*.py'` 通过 70 项，`node --test qa/nsh_panel_driver.test.mjs` 通过 25 项。矩阵提交对应的 Node 命令通过 24 项。各命令写在测试日志首行。 [Python](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/python-final.log) · [Node](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/node-final.log)

Final QA passed 70 tests with `/Users/zouguojun/.uv/.venv/bin/python3 -m unittest discover -s qa -p 'test_nsh_panel_*.py'` and 25 with `node --test qa/nsh_panel_driver.test.mjs`. The same Node command passed 24 tests at the matrix commit. Each test log begins with its command. [Python](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/python-final.log) · [Node](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/node-final.log)

在本工作树 `target/task-7-fix2` 用 `tsx-panel` 重建 Debug Shell，并逐字节核对内嵌驱动。Panel 源码与 `16e45a6a0b` 相同。隔离 Gateway 在 58078 端口用 `--panel-web-dir` 提供 fix5 Panel 包，HTTP 内容校验通过。采集器用临时 HOME、Python 绝对路径、末尾追加 Homebrew 的 PATH，内层限时 220 秒，外层 `gtimeout --kill-after=15s 585s`。采集器和 Shell 均退出 0，夹具已清理。**44 通过、28 N/A、0 incomplete、0 fail**，正文像素 72/72、明暗主题正文 36/36。 [预检](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/webview-preflight.log) · [采集](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/webview.log) · [统计](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/webview-summary.log)

The `tsx-panel` Debug Shell was rebuilt in this worktree's `target/task-7-fix2`, and its embedded driver matched the source byte for byte. Panel sources matched `16e45a6a0b`. The isolated Gateway on port 58078 served the fix5 package via `--panel-web-dir`, and the served assets matched the package. The collector used a temporary HOME, an absolute Python path, Homebrew appended to PATH, a 220-second collector limit and an outer `gtimeout --kill-after=15s 585s`. The collector and Shell both exited 0 and the fixture was removed. **44 pass, 28 N/A, 0 incomplete, 0 fail**, with 72/72 content-pixel checks and 36/36 matching theme pairs passing. [Preflight](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/webview-preflight.log) · [Collector](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/webview.log) · [Summary](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/webview-summary.log)

```text
PASS 44 applicable captures (28 N/A); all stationary samples have zero foreign title-band controls
```

九张联络表共审查 72 帧，加载占位和整页正文空白均为 0 张。Overview 八帧都显示指标与「此 Gateway 不支持计划任务。」，因此该夹具覆盖了计划任务不可用状态。Memory 星图显示 `memory_unavailable`。人工核查未发现敏感内容，文本凭据扫描覆盖 44 个文件，命中 0。 [审图清单](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/screenshot-review.log) · [Overview 联络表](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/screenshot-review-overview.jpg) · [凭据扫描](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/credential-scan.log)

The manual review covered all 72 frames on nine contact sheets and found zero loading placeholders and zero blank content panes. All eight Overview captures showed completed metrics and 「此 Gateway 不支持计划任务。」 (scheduled jobs are unavailable on this Gateway), covering the fixture's unavailable state. The Memory graph displayed `memory_unavailable`. The manual sensitive-content check found nothing, and the credential scan matched none of the 44 text files. [Manual review](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/screenshot-review.log) · [Overview contact sheet](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/screenshot-review-overview.jpg) · [Credential scan](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix9-validation/credential-scan.log)

#### 明暗主题裁区离线复核 / Offline theme crop recheck

`6bcdff5942` 要求明暗样本的正文裁区一致，再比较仅含正文像素的指纹。用 fix9 的 `title-band.json` 和 72 张 PNG 离线复算，正文像素检查通过 72/72，36/36 对裁区相同且像素不同。标准 Panel 测试通过 Python 71 项、Node 25 项。实机证据仍为 `66854a0b85` 的 fix9 矩阵。 [离线日志](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix10-validation/offline-recheck.log) · [报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix10-report.md)

Commit `6bcdff5942` requires matching light and dark content crops before comparing fingerprints of the content pixels. An offline recheck of fix9's `title-band.json` and 72 PNGs passed all 72 content-pixel checks. All 36 pairs had matching crops and different pixels. The standard Panel suites passed 71 Python and 25 Node tests. The fix9 matrix at `66854a0b85` remains the live evidence. [Offline log](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix10-validation/offline-recheck.log) · [Report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix10-report.md)

#### 加载提示判定 / Loading-label detection

`62b78b501c` 在主区逐个匹配可见 NSH 文本元素的完整加载文案。Node 回归确认相邻文案拼接或加载提示换行时继续等待，已加载的计划任务名 `Loading run history… audit` 和智能体名 `Loading users… demo` 可以采样。Python 71 项、Node 25 项通过。本次驱动变更仅由 Node 回归覆盖，实机证据仍为 `66854a0b85` 的 fix9 矩阵。 [验证报告](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix11-report.md)

Commit `62b78b501c` matches each complete loading label on individual visible NSH text elements in the main pane. The Node regressions confirm that sampling waits through concatenated neighboring labels and wrapped loading labels, then proceeds with the loaded job named `Loading run history… audit` and agent named `Loading users… demo`. The standard suites passed 71 Python and 25 Node tests. Only the Node regressions cover this driver change. The fix9 matrix at `66854a0b85` remains the live evidence. [Validation report](../../../.superpowers/sdd/2026-12-10-nsh-panel-frameless-titlebar/task-7-fix11-report.md)

#### 隔离矩阵的中段采样 / Middle samples in the isolated matrix

空数据矩阵保留九页的静止采样。任一页面有溢出时，中段必须满足 `0 < scrollTop < scrollMax`。Agents 的默认智能体详情预期在两种侧栏状态下均可滚动，零溢出时报 `INCOMPLETE` 并退出 `1`。下表页面仅在零溢出时记录 `N/A`。Settings 侧栏打开时显示设置概览，隐藏时在主滚动区增加内联目录，仍须采到有效中段。使用真实数据在 1180×800 pt 窗口手动停在中段，检查顶栏按键位置不变且内容没有盖住顶栏。

The empty-data matrix retains rest samples on all nine pages. Every page with overflow must reach `0 < scrollTop < scrollMax` for its middle sample. The default agent detail in Agents is expected to scroll in both sidebar states. Zero overflow there yields `INCOMPLETE` and exit `1`. The tabs below are `N/A` only with zero overflow. Settings shows the overview with the sidebar open and adds an inline directory to the main scroll area when it is hidden, which still requires a valid middle sample. Use real data and pause at mid-scroll in a 1180×800 pt window to verify that the title-band controls stay in place and content remains below the band.

| 零溢出可记为 `N/A` 的页签 / Tab eligible for `N/A` at zero overflow | 手动滚动场景 / Manual scroll scenario |
|---|---|
| Chat | 多页对话记录并触发一次历史加载 / Multi-page transcript with one history load |
| Overview | 有任务和近期运行的活动区 / Activity with jobs and recent runs |
| Terminal | 有长输出的终端会话并打开历史视图 / Terminal session with long output in the history view |
| Sessions | 多屏会话列表 / Conversation list spanning multiple screens |
| Projects | 有足够详情可滚动的项目 / Project with enough detail to scroll |
| Teams | 有足够成员或任务可滚动的团队详情 / Team detail with enough members or tasks to scroll |
| Memory Nebula | 笔记充足时打开可滚动的笔记列表或详情 / Scrollable note list or detail with populated memory |
| Settings | 隐藏侧栏后滚动内联目录，或打开超出一屏的设置分区 / Scroll the inline directory with the sidebar hidden or open a section taller than one viewport |

### 原生内容位置 / Native content positions

沿用 Task 0 的空数据、浅色、1180×800 pt、无阴影 2× 窗口截图口径。高度为窗口底部减起点 y，包含底边内距。表中 `栏` 取顶部工具行的底边，`内容` 取下一个有可见底色或边框的块。Settings 无独立顶部行，旧值取面板顶 40，新值取固定顶栏底 40。Chat 不把底部编辑器当作首个记录。

Same empty-data, light, 1180×800 pt, shadowless 2× window capture as Task 0. Available height is 800 minus the reported y, including the bottom inset. Header means the bottom of the last toolbar row. Content means the next block with a visible fill or border. Settings has no separate header row. Its reference moves from the old panel top at 40 to the fixed band bottom at 40. The bottom Chat composer does not serve as a transcript row.

| 页签 / Tab | 栏底 y，基线 → 本次 / Header y, baseline → current | 首内容 y，基线 → 本次 / First content y, baseline → current | 可用高度，栏底 / 首内容 / Available height from header / content | 本次证据 / Current evidence |
|---|---:|---:|---:|---|
| Chat | 69 → 79 | — | 721 / — | AX 按钮 y=51, h=28 / AX button · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-chat.png) |
| Overview | 74 → 80 | 90 → 96 | 720 / 704 | x=350 · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-overview.png) · [发送滚轮后 / After wheel input](2026-12-10-nsh-panel-frameless/after-overview-scroll.png) |
| Terminal | 74 → 80 | 118 → 124 | 720 / 676 | x=400 · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-terminal.png) |
| Agents | 206 → 212 | 254 → 260 | 588 / 540 | AX 按钮 y=184, h=28 / AX buttons, x=450 · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-agents.png) · [滚动 / Scroll](2026-12-10-nsh-panel-frameless/after-agents-scroll.png) |
| Sessions | 74 → 80 | 90 → 96 | 720 / 704 | x=450 · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-sessions.png) · [发送滚轮后 / After wheel input](2026-12-10-nsh-panel-frameless/after-sessions-scroll.png) |
| Projects | 74 → 80 | — | 720 / — | x=450 · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-projects.png) |
| Teams | 150 → 156 | — | 644 / — | AX「刷新团队」y=128, h=28 / AX Refresh teams · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-teams.png) |
| Memory Nebula | 85 → 91 | 97 → 103 | 709 / 697 | AX 按钮 y=63, h=28 / AX buttons, x=450 · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-memory-nebula.png) |
| Settings | 40 → 40 | 103 → 109 | 760 / 691 | x=450 · [静止 / Rest](2026-12-10-nsh-panel-frameless/after-settings.png) |

`V/native-scroll-regions.log` 的滚轮样本均保持顶部 40 pt 像素不变。Agents 的 AX 内容及像素位置变化证实滚动。Overview、Sessions 的变化局限于部分卡片及侧栏，不能证明滚到中段。其他六个页签的滚轮前后截图相同，Git 中保留一份。空数据下缺少可滚动历史、项目详情等内容的检查见验收表。`V/native-content-edge-pixels.log` 保存取样列。

The top 40 pt stayed pixel-identical in all nine wheel samples. Agents AX and pixel positions confirm scrolling. The Overview and Sessions diffs were limited to cards and the sidebar and do not establish mid-scroll position. The other six pairs were identical and share one committed capture each. The acceptance table gives manual steps for scrollable content absent in the empty fixture. Pixel columns are in `V/native-content-edge-pixels.log`.

### 代码量 / Line counts

`git diff --numstat 4352331923..ca93ea42c9` 等价于验收起点的 `git diff --stat main...HEAD`。表比较已验收的产品树，另列本任务 QA 和文档提交统计。图像为二进制。

The table covers the acceptance starting tree against its merge base with `main`. Task 7 QA and documentation statistics are separate. Screenshots are binary assets.

| 区域 / Area | 文件 / Files | 增 / Added | 删 / Deleted |
|---|---:|---:|---:|
| `desktop/nsh-shell` | 5 | 245 | 96 |
| `interfaces/panel` | 18 | 870 | 158 |
| `vendor/nsh-platform-linux` | 2 | 62 | 6 |
| `vendor/nsh-platform-windows` | 3 | 395 | 39 |
| `docs/superpowers` | 6 | 595 | 0 |

本任务 QA 变更见 `git diff --stat ca93ea42c9..bacc56b461 -- qa`，文档和截图见后续文档提交。 / The QA diff is `git diff --stat ca93ea42c9..bacc56b461 -- qa`. The documentation commit records the new text and captures.

### 滚动帧间隔与首帧 / Scroll intervals and first frame

`V/bench-candidate` 用当前 `ui/` 与 Task 0 的主题、窗口、400 张卡片、每帧 6 pt、每段 5 s 和百分位算法。每档按有、无 `PanelScrollEdge` 各采 3 轮。`nsh run --target macos --release --fps -v` 的原始数据见 `V/bench-candidate.log`。下表范围为三轮极值，单位 ms。

`V/bench-candidate` uses the current UI kit with the Task 0 themes, window size, 400 cards, 6 pt per frame, 5 s per run, and percentile method. Three rounds with and three without `PanelScrollEdge` per translucency. The raw verbose FPS run is in `V/bench-candidate.log`. The table shows three-round ranges in ms.

| 档 / Mode | 薄纱 / Edge | 帧数 / Frames | 中位 / Median | p95 | p99 | 最大 / Max |
|---|---|---:|---:|---:|---:|---:|
| Solid | 无 / Off | 300 | 16.67 | 16.79–18.16 | 16.95–18.36 | 17.08–18.38 |
| Frosted | 无 / Off | 300–301 | 16.66–16.67 | 16.77–16.80 | 16.86–17.07 | 17.04–17.80 |
| Clear | 无 / Off | 300–301 | 16.66–16.67 | 16.78–16.80 | 16.93–17.09 | 17.12–19.74 |
| Solid | 有 / On | 300 | 16.66–16.67 | 16.79–16.80 | 16.97–17.08 | 17.11–17.25 |
| Frosted | 有 / On | 300–301 | 16.66–16.67 | 16.76–16.79 | 16.98–17.03 | 17.10–17.96 |
| Clear | 有 / On | 300–301 | 16.66–16.67 | 16.77–16.79 | 16.90–17.00 | 17.07–17.13 |

基线各档中位为 16.66–16.67 ms，首轮 Solid p95 为 18.36 ms。带薄纱样本 p95 为 16.76–16.80 ms。当前样本没有达到 33.33 ms 的双帧间隔，60 Hz 下无法据此比较渲染余量。基准衡量控件包，未包含实际 Chat 分页、Markdown 或流式渲染。

Baseline medians were 16.66–16.67 ms, with first-round Solid p95 of 18.36 ms. Edge-on p95 ranged from 16.76 to 16.80 ms. No current interval reached 33.33 ms. Vsync quantisation at 60 Hz limits conclusions about rendering headroom. The benchmark measures the UI kit and excludes live Chat history paging, Markdown and streaming.

| 首帧口径 / First-frame proxy | 1 | 2 | 3 | 4 | 5 | 6 | 中位 / Median |
|---|---:|---:|---:|---:|---:|---:|---:|
| Task 0 (ms) | 525 | 532 | 551 | 539 | 544 | 548 | 542（原表四舍五入 / Baseline rounded） |
| Task 7 (ms) | 573 | 563 | 556 | 576 | 840 | 704 | 574.5 |

沿用 Task 0 的 `firstframe.swift` 编译产物，每 10 ms 查 AX「展开工作区」按钮。debug、已配对、网关运行中、热缓存。相对基线原始中位数 541.5 ms 增加 33 ms（6.1%），本次六个样本中有两次明显较慢。两版按钮位置不同，AX 标签与 Chat 挂载信号相同。这是挂载时间代理，未测首个像素或 release。原始时序见 `V/firstframe/firstframe-samples.log`。

The same Task 0 binary polls AX every 10 ms for the Open Workspace button in a warm, paired debug build with the Gateway already running. The median rose 33 ms (6.1%) from the unrounded baseline of 541.5 ms, with two slower runs among six. The button moved but retained the same AX label as the Chat mount marker. This measures the mount proxy. Initial pixels and release startup were outside the sample.

### 验收清单 / Acceptance checklist

表中 PASS 表示该行已实测，FAIL 表示已复现偏差，PENDING-MANUAL 是待实测，PVE 在对应平台运行。Step 1 的 BLOCKED 单独计数。

PASS denotes observed results, FAIL a reproduced deviation, PENDING-MANUAL an outstanding runtime check, and PVE a check on the relevant platform. The blocked Step 1 is tallied separately.

| 项目 / Check | 结果 / Result | 证据或步骤 / Evidence or steps |
|---|---|---|
| 红绿灯误差 ≤2 pt / Traffic light centres within 2 pt | PASS | 2× 参考图 `截屏2026-11-27 上午9.51.17.png` 的窗口原点 (6,16) px，当前无阴影图原点 (0,0)。色块外接框中心 x 为 16、39、62 pt，参考 y=16，当前 y=17。/ Native x centres match and y differs by 1 pt. `V/native-reference-traffic-lights.log` |
| 全屏进出位置 / Enter and exit full screen | PASS | 侧栏按钮 x 85→8→85 pt，y=6 不变。/ Sidebar x moved 85→8→85 pt at y=6. `V/native-fullscreen.log` · [全屏 / Full screen](2026-12-10-nsh-panel-frameless/after-fullscreen.png) |
| 全屏顶部红绿灯重现 / Full-screen traffic light reveal | PASS | 验收口径修正。指针到 (200,0) 后，AX 侧栏仍为 x=8、y=6。系统红灯 x=9–22.5 pt，y=39–52.5 pt，顶栏按钮 y=6–34，二者不相交。系统浮条暂时盖住侧栏页头，菜单栏暂时盖住顶栏。/ Expectation corrected. The host keeps its geometry through menu-bar reveal and the red light sits below the band controls. The AppKit overlay briefly covers the sidebar header and the menu bar covers the band. `nsh-platform-macos-0.8.0/src/window_state.rs:461–464` · `V/native-fullscreen.log` · [重现 / Reveal](2026-12-10-nsh-panel-frameless/after-fullscreen-reveal.png) |
| Glide 与减少动态效果 / Glide and Reduce Motion | PENDING-MANUAL | 普通窗口点绿色按钮进入全屏，再退出，以屏幕录制逐帧查看左簇滑到 x=8 再回 x=85。打开「系统设置 → 辅助功能 → 显示 → 减少动态效果」复做，确认簇直接落到终点且 y=6 不变，恢复原开关。/ Record both transitions with default motion, repeat with System Settings → Accessibility → Display → Reduce Motion, verify immediate settling at the same positions, and restore the preference. |
| 空白和按钮簇间拖动 / Drag from blank area and cluster gap | PASS | 普通窗口从 (520,20) 和 (76,21) 拖动，AX 原点 (226,37)→(167,55)→(225,37)。/ Both drags moved the window. `V/native-drag.log` |
| 顶栏双击 / Double-click the band | PASS | `AppleActionOnDoubleClick` 未设覆盖，双击 (550,20) 将窗口 1180×800→1512×860，第二次恢复 1180×800。/ The system default zoomed and restored the window. `V/native-double-click.log`, `V/native-minimum.log` |
| 点击顶栏空白不拖动 / Blank click does not drag | PASS | 点击 (550,20) 前后窗口原点与大小均为 (225,37)、1180×800。/ Identical AX window frames. `V/native-alerts-dismiss.log` |
| Panel 主题弹出层 / Panel theme popover | PASS | 点弹出层外的顶栏空白 (550,20)，主题选项消失，窗口位置不变。/ Theme choices disappeared and the window frame stayed fixed. `V/native-popover-dismiss.log` |
| 通知层外点关闭 / Alerts outside-press dismissal | FAIL | 点顶栏 (550,20) 及远离顶栏和弹层的遮罩点 (900,460) 都保留 `Close alerts`。两个点的 AX 命中均为 `AXWindow`。/ Neither the band nor the scrim control click closed the native `PhoneAlerts` overlay. `V/native-alerts-dismiss.log`, `V/native-alerts-dismiss-control.log`, `V/native-alerts-dismiss-layer.log` |
| 通知遮罩挡住三颗按钮 / Alerts scrim blocks all three band controls | PASS | AX 树仍列三按钮，三中心点命中 `AXWindow`，实点均未切换侧栏、工作区或通知。/ AX lists the buttons, while pointer attempts under the scrim produced no state changes. `V/native-alerts-dismiss-control.log`, `V/native-alerts-dismiss-layer.log` · [通知 / Alerts](2026-12-10-nsh-panel-frameless/after-alerts-open.png) |
| 320×240 pt 最小窗 / 320×240 pt minimum window | PASS | AX 三按钮 x=85/256/284，宽 28 pt，簇无重叠。实点显示侧栏替换标签、工作区展开、通知打开。/ Non-overlapping clusters and all three controls respond to pointer input. `V/native-minimum.log` · [最小窗 / Minimum](2026-12-10-nsh-panel-frameless/after-minimum.png) |
| 390 pt More → 铃 → 返回 / More → bell → Back to more | PASS | 在 Settings 打开 More，Tab 第 13 次到铃，Space 打开通知，`Back to more` 恢复 More，设置概览仍在。/ Keyboard opens routed alerts. Back to more restores the drawer over Settings. `V/native-390.log` · [More 恢复 / More restored](2026-12-10-nsh-panel-frameless/after-390-more.png) |
| 390 pt 关闭通知后焦点 / Focus after closing 390 pt routed alerts | FAIL | 从 More 以空格打开通知后点 `Close alerts`，More 随之关闭，AX 焦点为 `AXWindow`。`openBandAlerts` 和 `closeAlerts` 走 `showPhoneOverlay` 的既有路由关闭路径，新增顶栏铃可触达。/ The pre-existing routed close loses focus and closes More. The new band bell now reaches that path. `V/native-390.log` (`CloseFocus`) |
| 原生 Tab 顺序及标签 / Native Tab order and labels | PASS | Tab #7/#8/#9 分别到侧栏、工作区、通知，AX x=85/1116/1144。/ Visual and keyboard orders match. `V/native-keyboard-order.log` |
| Chat 侧栏焦点 / Chat sidebar focus | PASS | 验收口径修正。打开后给搜索框，键盘折叠后 AX 焦点进入消息输入框，符合 Task 5 `desktop Chat sidebar toggle hands focus` 的契约。/ Expectation corrected. Opening hands focus to search, and collapsing moves it to the composer as Task 5 specifies. `V/native-keyboard.log`, `V/native-focus-return.log`, `interfaces/panel/modules/Chat.tsx` (`setSidebarToggle`) |
| 宽窗工作区、通知焦点 / Wide workspace and alerts focus | PASS | 关闭工作区后焦点在工作区按钮，关闭通知后回到铃。/ Closing each restores focus to its trigger. `V/native-keyboard-first.log`, `V/native-focus-return.log` |
| 运行中反向主题 / Live cross-scheme captions | PASS | 系统浅色 + Panel 深色和系统深色 + Panel 浅色，两次选中主题后约 0.75 s 的采样已重着色。系统浅色已恢复。/ Both cross-scheme captures show recoloured native buttons by the first sample. The initial system appearance was restored. `V/native-scheme.log`, `V/native-caption-colours.log` · [浅系统 / Light OS](2026-12-10-nsh-panel-frameless/after-system-light-panel-dark.png) · [深系统 / Dark OS](2026-12-10-nsh-panel-frameless/after-system-dark-panel-light.png) |
| Panel 卸载恢复系统配色 / System appearance on Panel unmount | PENDING-MANUAL | 将系统设浅色、在同一宿主设 Panel 深色并截图。在同一窗口通过 **Connect to Server…** 打开宿主连接表单，截图确认红绿灯恢复系统浅色，然后点「取消」返回。普通断开连接只会退役连接。/ Capture dark Panel under a light OS. Open the host connection form in the same window via **Connect to Server…**, take a screenshot to verify the light system captions, then press Cancel. A plain disconnect only retires the connection. |
| 静止帧顶栏外来控件 / Foreign actionable controls in the resting band | PASS | 原生 AX 枚举九页 y 区间与 [0,40) 相交的可操作带标签控件。排除侧栏、工作区、通知后均为零。/ A read-only AX inventory found zero foreign labelled controls in all nine native tabs. `V/native-band-ax.log`, `V/native-*-tree.log` |
| Chat 页头、Nebula 工具行与画布、Terminal 面 / Chat header, Nebula toolbar and canvas, Terminal surface | PASS | 起点依次为 y=51（AX）、63 / 103、124 pt。/ All start below the 40 pt band. 原生内容位置表 / Native content-position table |
| Chat 首条记录及分页 / Chat first transcript row and history paging | PENDING-MANUAL | 以 1180×800 pt 打开含多页历史的 Chat，在首屏及向上滚触发一次历史加载时录制。首条可见记录和页头均应位于 y≥40 pt。/ Use a populated conversation, record the first visible row and an upward history-page fetch, and verify that both the first visible row and header remain at y≥40 pt. |
| 有内容九页的滚动复验 / Scroll through populated tabs | PENDING-MANUAL | 以 1180×800 pt 打开有足够内容的会话、项目、团队及终端等九页，静止截图后将主滚动条拖到中段再截图。确认顶栏按键不受影响，内容不遮住顶栏。/ For each of the nine tabs with scrollable fixtures, capture at rest and after dragging the main scrollbar to its middle. Confirm band controls stay usable and clear of content. |
| 宽 Web 空白顶栏透传 / Wide Web blank band click passes through | PASS | Chromium 159.0.8154.6，1180×800，`Hide sidebar` 已渲染。实点 (61,2)、(61,38) 均到下层 `DIV role=navigation`。/ Both real clicks reached the underlying navigation DIV. `V/pointer-probe-chromium.log` |
| 宽 Web Settings 未保存草稿 / Wide Web Settings draft | PENDING-MANUAL | 在 1320×844 的 `/v1/panel/#/settings/execution` 修改 Timeout in seconds 为与原值不同的合法值（如 901），不保存。Tab 到 Alerts，按 Space 打开并关闭通知，确认字段和值和 hash 保留。缩到 390×844 打开 More，再恢复 1320×844，从 Close more 用 Shift+Tab 到铃、Enter，复核草稿和 hash。/ Edit Timeout in seconds without saving, Tab to Alerts, press Space and close. Repeat with More open after resizing narrow and wide. From Close more use Shift+Tab then Enter on the bell. Verify the draft and hash each time. |
| Web Agents 深链与历史 / Web Agent deep link and history | PENDING-MANUAL | 1180×800 打开 `/v1/panel/#/agents/main/overview`，点 Alerts 后关闭，确认原 hash 和同一智能体。打开 `#/settings/appearance`，按浏览器后退、前进，确认回到智能体、再到外观页。/ Open the Agent deep link, open/close local Alerts, verify the Agent and hash, then open Appearance and use browser Back and Forward. |
| Web 通知打开时宽窄切换 / Web resize with alerts open | PENDING-MANUAL | 1180×800 打开 `/v1/panel/#/agents/main/overview` 并点 Alerts，缩到 390×800 再改回 1180×800。以 Back to more 或 Close alerts 关闭，检查 Alerts 不残留，当前 Agent 深链保留，浏览器历史无额外 Alerts 条目。/ Open local Alerts, resize narrow and wide, close or use Back to more, and verify the Agent URL and history. |
| Dashboard 交由路由通知 / Dashboard hands off to routed alerts | PENDING-MANUAL | 在 1180×800 的 `/v1/panel/#/dashboard/overview` 用铃打开本地通知，确认 hash 保持。在通知仍打开时用 Tab 或 Shift+Tab 到 Chat tools and pages，按 Enter 打开菜单，再 Tab 到 `More: Alerts`、Enter。应交接到 `#/more/alerts`。关闭后回到 `#/dashboard/overview`。/ At 1180×800, open local Alerts and keep it open. Use Tab or Shift+Tab to reach Chat tools and pages, press Enter, then activate More: Alerts by keyboard. Verify the routed hash and close back to Dashboard Overview. |
| 宽 Web 弹出层外点 / Wide Web popover dismissal | PENDING-MANUAL | 在 1180×800 的 `/v1/panel/#/chat` 打开品牌行 Panel 主题弹出层，点顶栏 (61,2) 的空白处，确认主题选项关闭且路由、侧栏状态保持。/ Open the brand-row theme popover, click blank band at (61,2), and verify dismissal with stable URL and sidebar state. |
| Windows 编译、库测试与窗口按钮 / Windows compile, library and caption behaviour | PVE | 用 MSVC 目标构建最终版 `tsx-panel`。准备 Pacifico fixture，运行 vendor 库测试，核对两项新增测试和新增警告数。Win11 实点最小化、最大化、还原、关闭及贴靠。将指针从窗口按钮移入 Panel 内容，确认悬停高亮消失。按下后移出并松开，再切走和返回焦点，确认状态清除。全帧和局部重绘各切换一次浅深。/ Build the final `tsx-panel` on MSVC, run the vendor tests with Pacifico, and check both added tests and warnings. Exercise caption controls and Snap Layouts. Move the pointer from a caption button into Panel content and verify its hover highlight clears. Release outside after a press, cycle focus, and change schemes on full and partial redraw. |
| Windows 拖动、系统菜单与宿主模式 / Windows drag, system menu and host modes | PVE | 隐藏系统标题栏时用真实输入确认嵌入层 `HTTRANSPARENT`、同线程父层 `HTCAPTION`。拖动、双击、右键系统菜单及边缘缩放，确认普通按钮、输入框和滚动仍可用。带系统标题栏宿主测试 Drag/Control，隐藏标题栏宿主测试未标记、禁用移动或最大化的视图，确认重叠的父按钮可用。顶栏空白点击交给父窗口，因此此次范围内保留弹出层外点行为差异。/ Verify hit forwarding, dragging, double-click, system menu, resize and ordinary input across decorated, undecorated and action-disabled hosts. On Windows the parent receives blank band clicks, so the Panel outside-press layer does not receive them. |
| Windows 混合 DPI、位置及重绘 / Windows mixed DPI, position and redraw | PVE | 在 100% 与 150% 或 175% 显示器间往返，含负屏幕坐标。父客户区横纵偏移子窗，保持尺寸仅移动，覆盖部分重叠和完全离开。确认每个按钮像素、边界 hover、命中与旧像素清除一致。单独走 `SWP_NOMOVE` 的缩放和 Z-order 更新，确认不整窗 invalidate。/ Cross displays and negative origins, move the child on both axes with size fixed, compare per-button boundaries and hit/hover, and verify resize or Z-order-only updates with `SWP_NOMOVE` avoid whole-window invalidation. |
| Windows 最小窗与 218 pt 注入 / Windows minimum and injected 218 pt overlap | PVE | 非 100% DPI 的 320×240 pt 最小窗实点侧栏、工作区、铃和系统按钮。另在本机测试宿主注入 `{top:32,left:0,right:138}`，宽 218 pt，实点三个按钮，检查右簇优先且侧栏可点。/ Click both button clusters and caption buttons at minimum size on scaled Windows. Inject this caption geometry in a test host for the 218 pt overlap fixture and verify the sidebar remains hittable. |
| Linux 重建、最小窗与 GTK 指针 / Linux rebuild, minimum and GTK pointer | PVE | 在 Debian-test 用最终提交构建并运行 `aleph-nsh-shell --features tsx-panel`，检查最小窗 320×240 pt。GTK 窗口按钮分别设左侧、右侧和双侧，实点顶栏三键及系统按钮，核对顶层拖动、双击及弹出层外点。/ Build and run the final commit on Debian-test, enforce 320×240 pt, and click the band and GTK buttons with decorations on either side or both sides. Check top-level drag, double-click and outside dismissal. |
| 本机 Linux 交叉编译 / Local Linux cross-check | PVE | 退出 101，`gobject-sys v0.22.9` 的 `pkg-config has not been configured to support cross-compilation` 与 Task 0 缺口相同。最近一次实际 Linux 验证为 `d0797b5d3c`，绿色专项 1/1，check_tests 和 shell_check 退出 0、check_tests 无警告，库测 267 过和 1 项既有环境失败。之后 Linux 相关变化只有共用 `app.rs` 的最小窗设置，Linux vendor 未变。/ The same local cross-toolchain gap as Task 0. Debian-test last exercised `d0797b5d3c`: focused test green, test/shell checks exit 0, 267 library tests passed with one existing environmental failure. The later Linux-relevant delta is the shared minimum-window setup in `app.rs`. `V/check-linux.log` |

全屏重现时宿主几何未更新。原 brief 要求重现过程中按钮随几何滑动，现以宿主确实发布几何变化时才移动为准。2× 原图红灯像素框可复算。/ The host sends geometry on full-screen transitions, and this supersedes the initial reveal expectation. Reproduce the red pixel box in the 2× original with:

```bash
python3 -c 'from PIL import Image; import sys; im=Image.open(sys.argv[1]).convert("RGB"); pts=[(x,y) for y in range(66,110) for x in range(12,54) if (lambda r,g,b:r-g>55 and r-b>45)(*im.getpixel((x,y)))]; print(tuple(v/2 for v in (min(x for x,y in pts),min(y for x,y in pts),max(x for x,y in pts),max(y for x,y in pts))))' "$V/native-fullscreen-reveal-original.png"
```

第二次独立 Chromium 路由探针在 1.5 s 时观察到 hash 为空且控件数为零，10 s 等待超时，退出 1。可能与 WebView 同为未到应用或配对界面，单独的指针探针确曾渲染顶栏。路由、配对与启动环节尚无法区分。/ The separate Chromium routing probe saw an empty hash and zero controls at 1.5 s, then timed out at 10 s. It may share a startup or routing issue with WebView. A separate Chromium pointer probe did render the band. The available evidence does not isolate the startup, pairing or route stage. `V/probe-chromium.log`, `V/chromium-gateway/gateway-cleanup.json`.

### 全量验证 / Verification

各项顺序运行。`just` 使用 `PATH=/opt/homebrew/bin:$PATH`。 / Suites ran sequentially, with `/opt/homebrew/bin` on `PATH` for `just`.

| 检查 / Check | 结果 / Result | 证据 / Evidence |
|---|---|---|
| `just build-debug` · `just panel-tsx-bundle` · `cargo build -p aleph-nsh-shell --features tsx-panel` | PASS | 三项退出 0 / All exited 0. `V/build-debug.log`, `V/panel-tsx-bundle.log`, `V/shell-build.log` |
| `just panel-tsx-test` | PASS | Panel 674/674，11m 05s。`nsh check`（`aleph-panel-ui`）通过。Web host 53/53，246.447 ms。/ All Panel and Web host tests passed, with the `nsh` check. `V/panel-tsx-test.log` |
| `cargo test -p aleph-panel-ui --test style_guard` | PASS | 4/4，退出 0 / exit 0. `V/style-guard.log` |
| `cargo test -p aleph-nsh-shell --features tsx-panel` | PASS | 123/123（113 单元 + 8 和 2 项集成），退出 0。/ 113 unit tests and integration groups of 8 and 2, exit 0. `V/nshell-tests.log` |
| `cargo check -p nsh-platform-windows --target x86_64-pc-windows-gnu` | PASS | 退出 0 / exit 0. `V/check-windows.log` |
| QA Python 和 Node / QA Python and Node | PASS | parity 原路径基线 45/45 和 12/12。QA 扩展后 48/48 和 13/13。/ Parity baseline 45 Python and 12 Node, final suite 48 Python and 13 Node, all green. `V/launcher-before.log`, `V/driver-before.log`, `V/launcher-titleband.log`, `V/driver-titleband.log` |
| 退役通道检索 / Retired-channel search | PASS | `rg -n -F "aleph.windowTop" --glob '!docs/superpowers/**'` 退出 1、零命中，参考文档中 `windowTop` 和 `window_top` 也无命中。/ Both searches returned no matches. `V/retired-channel.log`, `V/reference-retired-channel.log` |
| `git diff --check` | PASS | 未暂存和待提交差异均无空白错误。/ Unstaged and staged checks found no whitespace errors. `V/diff-check.log` |

### 留待最终审查 / Final review follow-ups

- 原生通知遮罩外部点击失败，390 pt 路由关闭焦点落到窗口，详见清单。最终审查决定从 More 关闭通知时回到哪个触发器，以及是否保留 More。/ Review native alerts outside-press delivery and the 390 pt routed-close focus target, including whether Close should return to More.
- Chat 侧栏关闭时按 Task 5 设计把焦点交给编辑器。键盘用户刚操作的折叠按钮会失去焦点，供最终审查与通常的 disclosure 控件约定比较。/ The existing Task 5 focus policy moves focus to the composer on collapse. Review whether to retain that policy or keep focus on the disclosure control.
- 紧凑 Web 的 Settings → More → `More: Alerts` 会卸载 Settings，自 `2c3ed172e7` 的既有路径可复现，留待最终审查。`style_guard` 命名导入检测遗漏 `import { /* c */ windowChrome as x }`。/ Final review retains the compact Web Settings unmount via More: Alerts and the inline-comment import-guard gap.
- 第二阶段候选为 Chat 虚拟 List 的内容 inset 和页头位置（`reachTop` 尚无接线），及用已导出、尚无调用的 `PanelBleed` 做全出血 Memory Nebula。/ Phase 2 candidates are the Chat virtual List inset and header move (`reachTop` is unwired) and full-bleed Memory Nebula using the exported `PanelBleed`.
