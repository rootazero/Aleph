# Aleph Panel 无边框顶部 / Frameless Title Band

状态 / Status: 设计稿，待用户批准 / Draft, awaiting approval · 分支 / Branch `claude/nsh-panel-frameless` (`.worktrees/nsh-panel-frameless`) · 基线 / Base `4352331923` · 设计参考 / Design reference: `4cc118298` 的 Tauri Panel 与用户截图 `截屏2026-11-27 上午9.51.17.png`

本文件是两阶段工作中的第一阶段。第二阶段（逐页签对照 `4cc118298` 查漏补缺）另写设计。/ This is phase one of two; phase two (tab-by-tab restoration against `4cc118298`) gets its own design.

## 1. 目标 / Intent

现在的 NSH Panel 顶部有两行：宿主画的一条 34pt 空白色带（只放红绿灯），下面是 Panel 自己的工具行（`◫`、「展开工作区」、通知）。旧 Tauri Panel 和用户截图只有一行：内容从窗口最顶端开始，窗口按钮和 Panel 的按钮悬浮在内容之上，空白处可以拖动窗口。这一阶段把顶部恢复成这种一体化设计，覆盖 macOS、Windows、Linux 和所有页签，并给滚动内容加上类似 macOS 26/27 的滚动边缘效果。

Today the NSH Panel's top is two rows: a blank 34 pt strip the host paints for the traffic lights, then the Panel's own toolbar row. The Tauri Panel and the user's screenshot have one row: content starts at the window's top edge, window controls and Panel buttons float over it, and empty space drags the window. Phase one restores that, on all three desktops and every tab, with a macOS 26/27-style scroll edge.

## 2. 目标、非目标、反目标 / Goals, non-goals, anti-goals

**目标 / Goals**

- macOS 与截图一致：红绿灯在左上；左栏折叠按钮紧挨红绿灯右侧；右栏（工作区）折叠按钮和通知铃在右上角，右对齐。/ macOS matches the screenshot.
- Windows / Linux 无边框：系统的最小化、最大化、关闭按钮在右上；右栏折叠按钮和通知铃紧贴在它们左侧。/ Windows/Linux: frameless, system caption buttons at the right, Panel buttons snug to their left.
- 跟随桌面美化：Linux 桌面把按钮布局改成 macOS 风格（`gtk-decoration-layout` 放左侧）时，系统按钮移到左边、外观随主题变化，Panel 的按钮自动让位。Windows 的按钮位置固定在右。/ Follow desktop theming via the system's own buttons and the widths it reports.
- 窗口按钮的深浅色跟随 Panel 当前配色，而不是操作系统配色（决定 D2）。/ Window buttons follow the Panel's light/dark scheme, not the OS's (D2).
- 所有页签适配：页面静止时内容不被按钮遮挡；滚动时内容从悬浮按钮下方经过，呈现半隐的模糊渐隐效果。/ Every tab adapts: nothing hidden at rest, content passes under the band with a soft blur fade when scrolled.
- 顶部空白处拖动窗口；双击执行系统标题栏的双击行为（macOS 缩放 / Windows 最大化）。/ Empty band drags the window; double-click does what the system title bar does.
- 删除被替代的旧机制，代码净减少。/ Delete what this replaces; net code shrinks.

**非目标 / Non-goals**

- 自绘窗口按钮（方案 B，见第 4 节）。/ Custom-drawn window controls.
- 手机 / 触屏布局（`touchLayout()`）的顶部。它们没有窗口按钮，保持不变。/ Phone and touch layouts stay as they are.
- 逐页签恢复旧功能、设置项和布局，属于第二阶段。/ Tab-by-tab restoration is phase two.
- 改变 Rust Core、Gateway 协议或 Capability 边界。本阶段只动桌面宿主、Panel UI 和 Aleph 已维护的 vendor 平台 crate（`vendor/nsh-platform-windows`、`vendor/nsh-platform-linux`，决定 D1）。/ No Core, protocol or Capability changes; only the host, the Panel and the vendored platform crates Aleph already patches (D1).

**反目标（即使能跑也算失败）/ Anti-goals**

- 又出现两行顶部，或者顶部出现与内容不同色的色带。/ A second top row or a differently coloured strip.
- 页面静止时有文字、输入框或按钮被悬浮按钮压住。/ Anything covered at rest.
- 点按钮触发窗口拖动，或拖动空白处没有反应。/ Buttons that drag, or empty band that doesn't.
- Windows 11 最大化按钮的贴靠布局（snap layouts）失效。/ Losing Windows 11 snap layouts.
- 某个页面自己手写顶部间距：新增页面忘了写就会被遮挡，这种错误必须由结构保证不会发生。/ Pages hand-writing their own top inset.

## 3. 约束 / Constraints

- Rust Core 仍是状态与授权的唯一权威；本阶段只涉及 I/O 宿主和共享 Panel。/ Core keeps authority.
- 复杂 UI 放共享 Panel：顶部按钮由 Panel 画，宿主只报告窗口几何。/ The Panel draws; the host reports geometry.
- 所有页面用 `interfaces/panel/ui/` 控件包；`interfaces/panel/tests/style_guard.rs` 没有允许清单，例外必须写 `// style-guard-exempt <rule>: <why>`。/ The control kit and style guard apply.
- macOS 依赖 `nsh-core = 0.8.0` 现有能力；Windows、Linux 需要修改 vendor crate（见 5.1），它们已通过根 `Cargo.toml` 的 `[patch.crates-io]` 由 Aleph 维护。/ macOS uses NSH 0.8.0 as is; Windows and Linux need vendor patches (5.1). Existing capabilities: `TitleBarStyle::Hidden` 保留系统按钮并报告其左右宽度（`WindowRef::title_bar() -> Edges<Points>`）；嵌入的 Panel 视图标 `windowDrag` 即可拖动外层窗口（`nsh-platform-macos/src/input.rs:2317`、Windows `HTCAPTION`、Linux `chrome.rs:451`）；`backdropFilter`、渐变 `maskImage`、`glassEffect`。/ Built on existing NSH 0.8.0 APIs.
- 嵌入的 Panel 自己调用 `titleBar()` 恒为 0（NSH 只给拥有窗口的那一层填 `env.title_bar`，`nsh-platform-macos/src/chrome.rs:253`），所以几何必须由宿主传入。/ The embedded Panel cannot read the title bar itself.
- 开发机只有 macOS。Windows 和 Linux 只能做交叉编译检查和单元测试，无法实机截图。/ macOS-only machine.

### 3.1 已确认的决定 / Decisions (用户于 2026-12-10 确认 / confirmed by the user)

构建前审查（builder check）核实了三处现有 NSH 做不到的地方，用户逐项选定：/ A builder check found three gaps; the user decided each:

| # | 问题 / Gap | 证据 / Evidence | 决定 / Decision |
|---|---|---|---|
| D1 | Windows 上 Panel 是子窗口，只有顶层窗口做标题栏命中测试，`windowDrag` 拖不动窗口；去掉色带后 Panel 会盖住系统按钮，Win11 贴靠失效。Linux 隐藏标题栏时被强制右置按钮 | `vendor/nsh-platform-windows/src/window.rs:1440`、`vendor/nsh-platform-windows/src/chrome.rs:1348`、`vendor/nsh-platform-linux/src/window.rs:1126`（提交 `d3f393f0ca`，未写原因） | 允许修改 vendor crate / Patch the vendored crates |
| D2 | 按钮压在 Panel 内容上，Panel 深浅色可能与系统不同 | Windows 按钮跟随应用外观（`vendor/nsh-platform-windows/src/chrome.rs:12-13`），Linux 用 `main_dark(surface)`；Panel 的 `setColorScheme`（`interfaces/panel/shell/prefs.ts:158`）作用在嵌入表面上 | 按钮跟随 Panel 配色 / Buttons follow the Panel's scheme |
| D3 | 宿主报告的标题栏高度可能为 0（Linux 全屏、Web），而侧栏、工作区、通知按钮别无去处 | `vendor/nsh-platform-linux/src/window.rs:1226` | 顶栏始终存在，高度由 Panel 固定 / The band always exists at a Panel-fixed height |

## 4. 方案 / Approaches

| 方案 | 做法 | 取舍 | 结论 |
|---|---|---|---|
| **A. 系统按钮 + 宿主报告几何 + Panel 画悬浮层** | 宿主隐藏系统标题栏但保留系统按钮，把按钮区域推给 Panel；Panel 在控件包里画悬浮顶栏和滚动边缘 | 系统按钮的外观、位置、主题、Windows 贴靠都由系统负责，桌面美化自动跟随；Windows/Linux 只能编译和单测验证 | **用户选定（m00120）** |
| B. Panel 自绘窗口按钮 | 用 NSH `windowControl` 画最小化/最大化/关闭 | 外观完全可控，但失去主题跟随；macOS 仍需真实红绿灯；代码更多 | 否决：违背「跟随桌面美化」 |
| C. 宿主画顶部按钮 | 宿主用 Rust 画折叠按钮和通知铃 | 侧栏状态和通知数要跨层同步给宿主，违反「复杂 UI 放共享 Panel」 | 否决：违反仓库约定 |

## 5. 设计 / Design

### 5.1 宿主：报告窗口几何 / Host reports window geometry (`desktop/nsh-shell`)

- 保留 `TitleBarStyle::Hidden`。删除宿主画的顶部色带 `window_top()`（`desktop/nsh-shell/src/panel_surface.rs:171`），Panel 视图从窗口最顶端开始。/ Remove the host strip.
- 新增一对宿主接口，沿用现有 `aleph.localRestartStatus` + `aleph.localRestart.changed` 的「先读后订阅」模式，避免 Panel 挂载晚于首次推送的竞态：/ A read-then-subscribe pair, following the existing local-restart pattern:
  - `aleph.windowChrome`（Panel 调用，返回当前值）/ call returning the current value;
  - `aleph.windowChrome.changed`（宿主推送，任何变化时：进出全屏、Linux 按钮布局变化、窗口切换显示器）/ host event on every change.
  - 载荷 `{ top, left, right }`，单位 pt，即宿主 `WindowRef::title_bar()` 的读数。宿主侧校验有限非负，超界拒绝。`top` 只表示「宿主有可拖动的标题栏区域」，不决定顶栏高度（D3）；`left` / `right` 决定按钮让出的宽度。/ Payload in points, validated finite and non-negative. `top` only says the host has a draggable title area; it does not size the band (D3).
- 配色（D2）：宿主窗口的按钮跟随 Panel 配色。计划阶段先做一个最小实验：Panel 调 `setColorScheme("dark")` 时，系统是浅色，看 macOS 红绿灯、Windows 按钮（读 `crate::shell::dark`）、Linux `controls_scheme` 是否跟着变。会跟着变就什么都不加；不会，就把 `aleph.windowTop` 收窄为只传深浅色的 `aleph.windowScheme { scheme: "light" | "dark" }`，宿主调用 `nsh_core::set_color_scheme`（`nsh-core-0.8.0/src/element/ambient.rs:1450`）。底色不再传。/ Buttons follow the Panel scheme. An experiment first checks whether the Panel's `setColorScheme` already reaches the host window; if not, a scheme-only `aleph.windowScheme` replaces `aleph.windowTop` and the host calls `set_color_scheme`.
- Windows vendor 补丁（D1）：嵌入的 Panel 子窗口在两类区域对 `WM_NCHITTEST` 返回 `HTTRANSPARENT`——标了 `windowDrag` 的视图，以及父窗口系统按钮所在的矩形。系统随后把命中测试交给同线程的父窗口，父窗口按现有逻辑回答 `HTCAPTION` / `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`，于是拖动、双击最大化、右键系统菜单、Win11 贴靠布局全部由系统处理。父窗口的按钮绘制必须位于子窗口之上（或子窗口在按钮矩形处不绘制），计划阶段确认具体做法。/ The embedded child answers `HTTRANSPARENT` over drag views and the parent's caption-button rectangles, so the parent's existing hit test handles drag, double-click, system menu and snap layouts; how the buttons stay visible above the child is settled in planning.
- Linux vendor 补丁（D1）：删除 `vendor/nsh-platform-linux/src/window.rs:1126` 的强制右置，隐藏标题栏时也使用 `system_layout()`（即 `gtk-decoration-layout`）。按钮在哪一侧由 `title_bar()` 的 `left` / `right` 报告给 Panel。计划阶段确认嵌入视图的 `windowDrag` 在 Linux 上能否拖动外层窗口，不能则同样打补丁。/ Linux drops the forced right layout and follows `gtk-decoration-layout`; planning confirms embedded `windowDrag` works on Linux or patches it too.
- 删除 `aleph.windowTop` 整条链路：`WindowTop`、`bind_window_top`、三个平台 `panel_surface/{macos,linux,windows}.rs` 的绑定、`nsh.json` 能力条目、`Shell.tsx:997-1003` 的推送、`App.test.tsx:5662` 的测试。宿主不再需要知道 Panel 的底色；如果 D2 的实验要求，只保留一条只传深浅色的 `aleph.windowScheme`。/ Delete the whole `aleph.windowTop` chain; at most a scheme-only `aleph.windowScheme` remains if D2's experiment needs it.
- QA 启动也使用隐藏标题栏（`desktop/nsh-shell/src/app.rs:79` 去掉 `launch.qa.is_none()` 条件），让截图验收覆盖本次改动。如果发现当初排除 QA 有具体原因，在计划阶段记录并改用 QA 专用开关。/ QA launches use the hidden title bar too.
- 顶栏高度：我的取值是 40pt（红绿灯垂直居中于 20pt），按参考截图实测校准。/ Band height 40 pt, calibrated against the screenshot (my call).

### 5.2 Panel：统一的悬浮顶栏 / One floating title band (`interfaces/panel/ui/`)

控件包新增顶栏模块，是唯一读取窗口几何的地方：/ A new kit module, the only reader of window geometry:

- `windowChrome` 信号：桌面宿主可用时来自 5.1 的接口；Web、无宿主时为 `{ top: 0, left: 0, right: 0 }`。/ Zeros off the desktop host.
- 顶栏始终存在（D3）：凡是宽屏布局（桌面宿主、宽屏 Web，即 `touchLayout()` 为假），顶栏高度都由 Panel 固定为 40pt，三个按钮始终在顶栏里。`top > 0` 时空白处可拖动窗口；`top = 0`（Web、Linux 全屏）时不可拖动，但按钮位置和顶部间距不变。只有一套布局路径。手机 / 触屏布局不变。/ On every wide layout the band is a fixed 40 pt with its buttons; `top > 0` only enables dragging. One layout path; touch layouts unchanged.
- 顶栏 `PanelTitleBand`：覆盖整个窗口宽度的绝对定位层，位于侧栏和主区域之上。空白处 `windowDrag`。/ Full-width overlay, empty area drags.
  - 左簇从 `left + 8` 开始：左栏折叠按钮。/ Left cluster at `left + 8`.
  - 右簇在 `width − right − 8` 结束，从左到右：工作区折叠按钮（仅当当前页签有右侧工作区时出现），通知铃（带计数角标）。/ Right cluster ends at `width − right − 8`.
  - `left` / `right` 变化（全屏时红绿灯隐藏、Linux 布局变化）时按钮用 `glide` 弹簧滑到新位置；减少动态效果时直接跳到终态。/ Slides on the glide spring.
  - 按钮用控件包的 `PanelAction` 安静图标样式，图标加入 `WorkbenchIcon`（左栏、右栏两个侧栏图标），替换现在的文字 `◫` 和「展开工作区」文字按钮。/ Icon buttons from the kit.
- 侧栏顶部：品牌行（Logo、Aleph、主题选择、设置）下移到顶栏之下，与截图第二行一致；通知铃从品牌行移到右上角。/ The brand row moves below the band; the bell moves to the top right.
- 左栏折叠后折叠按钮原地不动，主区域向左扩展到它下方（与旧 Tauri `aleph-sidebar-toggle` 一致）。/ The toggle stays put when the sidebar collapses.

### 5.3 所有页签继承顶部间距和滚动边缘 / Every tab inherits the inset and the scroll edge

- 页面不自己写顶部间距。控件包的结构容器（`PaneFrame` 的 `column` 列、`PanelScroll`、`PanelWorkspace`）根据所在列是否贴着窗口顶部，自动获得顶栏高度的间距。/ Pages never write the top inset; the kit's structural containers apply it.
- 滚动页（经 `PanelScroll`）：滚动视图本身延伸到列顶部，内容用顶栏高度的顶部内边距起始。静止时内容完全在顶栏下方；向上滚动时内容从顶栏下经过。/ Scroll views reach the column top and inset their content.
- 滚动边缘：顶栏区域叠一层渐隐模糊，即渐变遮罩控制的背景模糊加面板色渐变薄纱。滚动位置为 0 时不显示，滚动后在约 12pt 内淡入。它跟随第三轮的「透明度」设置：Solid 只用不透明渐变、不模糊；Frosted 和 Clear 用模糊，强度递减。macOS 26 以上，内容在按钮下方时按钮加 `glassEffect` 胶囊底；其他平台退化为 `backdropFilter` 模糊。/ A masked blur plus a pane-tinted veil, fading in within ~12 pt of scrolling, following the translucency setting; on macOS 26+ the buttons get a glass capsule when content is under them.
- 非滚动页按类型处理：/ Non-scrolling pages by kind:
  - 终端：内容从顶栏下方开始，不被覆盖（终端行被遮挡就无法使用）。/ Terminal starts below the band.
  - 画布类（Memory Nebula 等）：画布延伸到窗口顶部，顶栏以薄纱覆盖其上。顶栏空白处拖动窗口，不平移画布，与 macOS 惯例一致。/ Canvases run full-bleed under the veil.
  - 聊天：消息列表按滚动页处理，空状态（「我们从哪里开始？」）居中不受影响。/ Chat's transcript is a scroll page.
- `◫`、「展开工作区」、「通知」位于顶栏。点击「展开工作区」后，从右侧工作区的「画布」页签进入画布库。根据用户 2026-12-11 的要求，移除聊天内容区的独立「打开画布库」按钮。浏览器、托盘和重新同步提示等入口与状态留在聊天内容区。/ The title band holds the sidebar toggle, workspace toggle, and alerts. Open the workspace and select the Canvas tab to reach the Canvas library. The separate Open Canvas library button was removed at the user’s request on 2026-12-11. Browser, tray, and status indicators such as conversation resync stay in the chat content area.

### 5.4 错误防线 / Making the mistakes impossible

| 可能的错误 | 永久修复方式 |
|---|---|
| 新页面忘记顶部间距，内容被按钮压住 | **重构设计**：间距由控件包结构容器提供，页面无从手写 |
| 页面手写顶栏高度数值或直接读几何 | **Lint**：`style_guard.rs` 新规则，只有 `ui/` 顶栏模块可以引用窗口几何和顶栏高度 |
| 删除不彻底，残留 `aleph.windowTop` | **Lint**：守卫拒绝该名称再次出现 |
| 按钮位置算错（左右宽度、全屏、Linux 左置按钮） | **自我验证**：顶栏几何是纯函数，单元测试覆盖 macOS 普通/全屏、Windows 右置、Linux 左置、Linux 两侧都有、Linux 全屏全零、Web 全零 |
| Windows 子窗口吞掉拖动或按钮点击 | **自我验证**：vendor 单元测试覆盖嵌入视图在拖动区、按钮矩形、普通控件上的命中测试结果；`cargo check --target x86_64-pc-windows-gnu` |
| 按钮配色与 Panel 不一致 | **自我验证**：macOS 截图矩阵含「系统浅色 + Panel 深色」和反向组合 |
| 宿主推送非法几何 | **自我验证**：Rust 单元测试覆盖 NaN、负数、超大值被拒绝 |
| 某页签在真机上被遮挡 | **自我验证**：macOS QA 截图脚本逐页签截静止态和滚动态，自动检测顶栏区域是否有可交互控件 |

## 6. 验收与数据 / Verification and data

所有结论用实测数据，以前后对照表呈现：/ Every claim is measured and tabled before/after:

- 顶部占用：现在（34pt 色带 + 聊天工具行）对比之后（单行悬浮），每个页签首屏可用高度。/ Vertical space reclaimed per tab.
- 代码量：宿主、Panel、测试分别的增删行数，删除项列明位置。/ Lines added and removed per area.
- 性能：macOS 原生下，滚动时带边缘模糊与不带的帧时间，Solid / Frosted / Clear 三档；Panel 首帧时间不回退。/ Scroll frame time with and without the edge, per translucency level.
- 位置精度：按钮位置与参考截图对照，误差不超过 2pt。/ Button positions within 2 pt of the screenshot.
- 截图矩阵（macOS 实机）：所有页签 × 静止/滚动 × 浅/深 × 侧栏展开/折叠，外加全屏，以及系统配色与 Panel 配色相反的两种组合。/ Screenshot matrix on macOS, including OS/Panel scheme mismatches.
- 测试：`nsh test` 全绿、`style_guard` 全绿、宿主 `cargo test` 全绿。/ All suites green.
- Windows / Linux：尝试 `cargo check --target x86_64-pc-windows-gnu` 和 `x86_64-unknown-linux-gnu`（已安装这两个目标）。如果原生依赖缺失导致无法交叉编译，如实报告，并以几何纯函数测试和 `vendor/nsh-platform-*` 已有的标题栏测试作为依据。/ Cross checks attempted and reported as they are.

## 7. 文档 / Docs

完成后同步 `docs/reference/FEATURE_LOCATOR.md`、`docs/reference/DESKTOP_SHELL.md`，以及 `docs/reference/` 中涉及 Panel 顶部、`aleph.windowTop` 的其他条目。/ Update the feature locator, desktop shell reference and any stale mentions.

## 8. 留给实现者 / Left to the builder

- 文件拆分和组件命名，前提是顶栏只存在于 `interfaces/panel/ui/` 一处。/ File layout, with the band living only in the kit.
- 模糊半径、薄纱透明度、淡入距离的具体数值，按截图和三档透明度调校。/ Exact blur and veil values.
- 双击顶栏的实现路径：嵌入视图若不能直接触发系统行为，由宿主提供对应调用。/ How double-click reaches the system behaviour.
