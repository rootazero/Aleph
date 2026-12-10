# Aleph Panel 无边框顶部实施计划 / Frameless Title Band Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标:** 把 NSH Panel 顶部改成单行悬浮顶栏：内容从窗口最顶端开始，系统窗口按钮和 Panel 的按钮悬浮其上，覆盖 macOS、Windows、Linux 和所有页签。/ One floating title band on every desktop and tab.

**Architecture / 架构:** 宿主隐藏系统标题栏但保留系统按钮，把按钮占位 `{top,left,right}` 推给 Panel，并按 Panel 的深浅色切换自身外观。Panel 控件包里的唯一顶栏模块画悬浮按钮、给结构容器加顶部间距、在滚动页画边缘薄纱。Windows、Linux 的缺口在 Aleph 已维护的 vendor 平台 crate 里补。/ The host reports caption-button geometry and follows the Panel's scheme; one kit module in the Panel draws the band, the inset and the scroll edge; vendored platform crates fill the Windows and Linux gaps.

**Tech Stack:** Rust（`desktop/nsh-shell`、`vendor/nsh-platform-{windows,linux}`，`nsh-core 0.8.0`）· NSH TSX（`interfaces/panel`，`nsh test`）· Python QA（`qa/nsh_panel_*.py`）

**Spec / 设计稿:** `docs/superpowers/specs/2026-12-10-nsh-panel-frameless-titlebar-design.md`（`1e54dad6c0`，含决定 D1–D3）

## Global Constraints / 全局约束

- 分支 `claude/nsh-panel-frameless`，worktree `.worktrees/nsh-panel-frameless`，不碰 `main`。/ Work only in the worktree.
- 顶栏高度 `TITLE_BAND_HEIGHT = 40`（pt），按钮距窗口按钮区 `BAND_EDGE_GAP = 8`（pt），边缘薄纱淡入距离 `EDGE_FADE_DISTANCE = 12`（pt）。/ Exact values.
- 宽屏布局（`touchLayout()` 为假）顶栏始终存在；`top > 0` 只决定能否拖动（D3）。手机/触屏布局不变。
- 按钮滑动用 `springTo(..., "glide")`（`interfaces/panel/ui/motion.ts`）；`reduceMotion()` 为真时直接落到终态。不得手写 stiffness/damping（`style_guard` 的 `spring-literal`）。
- 窗口按钮配色跟随 Panel（D2），通道为 `aleph.windowScheme`，载荷 `{ scheme: "light" | "dark" }`。
- 几何载荷 `{ top, left, right }`：有限、非负、不大于 `MAX_CHROME_POINTS = 4096`，否则拒绝。
- `aleph.windowTop` 整条链路删除，任何源文件不得再出现该字符串。
- 代码注释英文；文档中英双语；回复中文。页面只用 `interfaces/panel/ui/` 控件包，例外写 `// style-guard-exempt <rule>: <why>`。
- 不改 Rust Core、Gateway 协议、Capability 边界。

## Review Focus / 重点审查

1. **macOS 进出全屏**：红绿灯隐藏后 `left` 变 0，左簇按钮应沿 glide 弹簧滑到 `0 + 8`，退出全屏滑回；顶部间距不变。全屏时指针移到屏幕顶端系统会重新显示红绿灯，`left` 随之在 0 与红绿灯宽度间切换（`title_bar()` 文档），左簇应跟着滑开而不是被盖住。→ Task 4 `bandLayout` 测试 + Task 7 全屏截图。
2. **运行中切换 Panel 深浅色 / Panel 卸载**：宿主按钮立刻跟随；Panel 卸载（切到旧界面或断开）时宿主回到 `Appearance::System`。→ Task 1 `scheme_of` 测试与卸载清理步骤，Task 7 配色组合截图。
3. **窗口很窄**：左簇右缘不得越过右簇左缘；不够放时右簇优先，左簇按钮保留可点。→ Task 4 `bandLayout` 窄宽度测试。
4. **弹出层打开时点顶栏空白处**：macOS/Linux 上弹出层应收起，窗口不被意外拖动（只有拖过系统拖动阈值才移动）。Windows 上空白点击交给父窗口，Panel 的弹出层收不到外部点击——作为已知差异写进运行记录，不在本阶段修。→ Task 7 手动核对。
5. **键盘与读屏**：顶栏按钮按视觉顺序可 Tab 到达，读屏标签与旧按钮一致（「显示侧栏 / 隐藏侧栏」「展开工作区 / 收起工作区」「通知」及计数描述）。→ Task 5 测试。

---

## File Structure / 文件结构

| 文件 | 职责 | 动作 |
|---|---|---|
| `desktop/nsh-shell/src/panel_surface.rs` | 几何与配色的校验、host call 处理、native prop/event 名 | 改：删 `WindowTop`/`window_top`/`bind_window_top`，加 `WindowChrome`、`bind_window_chrome`、`bind_window_scheme` |
| `desktop/nsh-shell/src/panel_surface/{macos,linux,windows}.rs` | 各平台 native 组件接线 | 改：换绑定、`set_prop` 接 `chrome` 属性 |
| `desktop/nsh-shell/src/app.rs` | 窗口属性、渲染 Panel | 改：删色带与 `top` 信号、QA 也隐藏标题栏、把 `title_bar()` 作为 `chrome` 属性传入 |
| `vendor/nsh-platform-windows/src/{chrome,window,render}.rs` | 嵌入子窗口命中测试、父窗口按钮在子窗口里绘制 | 改 |
| `vendor/nsh-platform-linux/src/window.rs` | 隐藏标题栏时的按钮布局 | 改：删强制右置 |
| `interfaces/panel/ui/titleBandModel.ts`（不与 `TitleBand.tsx` 同名：大小写不敏感的卷上会混淆 / not `titleBand.ts`: it would collide with `TitleBand.tsx` on case-insensitive volumes） | 纯几何、`windowChrome` 信号、宿主监听、配色上报、工作区按钮登记 | 建 |
| `interfaces/panel/ui/TitleBand.tsx` | `PanelTitleBand`、`PanelBleed`、滚动边缘薄纱 | 建 |
| `interfaces/panel/ui/{Surface,Layout}.tsx`、`ui/index.ts` | `PaneFrame column` 顶部间距、`PanelScroll reachTop` | 改 |
| `interfaces/panel/shell/{Shell,ChatSidebar,WorkspacePane,PanelRightWorkspace}.tsx`、`modules/Chat.tsx`、`modules/chat/TeamConversation.tsx`、`modules/MemoryNebula.tsx` | 接线与删除旧顶栏 | 改 |
| `interfaces/panel/nsh.json` | host 能力白名单 | 改：删 `aleph.windowTop`，加 `aleph.windowChrome`、`aleph.windowScheme` |
| `interfaces/panel/tests/style_guard.rs` | 结构守卫 | 改：新规则 |
| `qa/nsh_panel_titleband.py` | 页签结构矩阵与顶栏遮挡检测（QA webview 路径） | 建 |
| `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`、`docs/superpowers/runs/2026-12-10-nsh-panel-frameless.md` | 文档与实测记录 | 改/建 |

---

### Task 0: 基线测量 / Baseline measurements

**Files:** Create `docs/superpowers/runs/2026-12-10-nsh-panel-frameless.md`

后面每张前后对照表的「之前」列都来自这里，必须在改代码前做。/ Every "before" column comes from here.

- [ ] **Step 1:** 在 worktree 按[运行记录「原生内容起点」的启动步骤](../runs/2026-12-10-nsh-panel-frameless.md)（`tsx-panel` 构建、`ALEPH_SHELL_PANEL=tsx`；`just nsh-dev` 不挂载原生 Panel）启动原生 Panel（QA 模式走 webview 并保留系统标题栏，见 `desktop/nsh-shell/src/app.rs:79,685`，不能代表原生顶部），用 `screencapture -l <windowid>` 逐页签截图，记录：每个页签（`aleph:chat`、`overview`、`terminal`、`agents`、`sessions`、`projects`、`teams`、`memory-nebula`、设置）首屏内容起点 y 值（宿主色带 34pt + 聊天工具行实测高度）。
- [ ] **Step 2:** 记录代码量基线：`git diff --stat` 不适用，改为对 File Structure 表中每个现有文件执行 `wc -l`，写进运行记录。
- [ ] **Step 3:** 记录性能基线：macOS 原生下聊天长对话滚动 5 秒的帧时间（沿用 `docs/superpowers/runs/2026-12-08-nsh-panel-altitude.md:285` 的做法：`nsh run --target macos --release --fps` 跑一个驱动真实 `ui/` 控件包的基准小应用），Solid / Frosted / Clear 三档各一次；Panel 首帧时间。
- [ ] **Step 4:** 记录测试基线：`nsh test interfaces/panel`、`cargo test -p aleph-panel-ui --test style_guard`、`cargo test -p aleph-nsh-shell` 的通过数。
- [ ] **Step 5:** 尝试 `cargo check -p nsh-platform-windows --target x86_64-pc-windows-gnu` 与 `cargo check -p nsh-platform-linux --target x86_64-unknown-linux-gnu`，原样记录结果（能否在本机交叉检查决定 Task 2/3 的验证方式）。
- [ ] **Step 6:** 提交 `docs(panel): baseline for frameless title band`。

---

### Task 1: 宿主报告几何与跟随配色 / Host reports geometry and follows the scheme

**Files:**
- Modify: `desktop/nsh-shell/src/panel_surface.rs:160-230`、`desktop/nsh-shell/src/panel_surface/{macos,linux,windows}.rs`（`make_surface` 中 `bind_window_top` 处、`set_prop`）、`desktop/nsh-shell/src/app.rs:79,267,688`、`interfaces/panel/nsh.json:16`
- Test: `desktop/nsh-shell/src/panel_surface.rs` 内 `#[cfg(test)] mod tests`

**Interfaces:**
- Produces（Panel 侧依赖）：
  - host call `aleph.windowChrome`，参数 `null`，返回 `{ top: number, left: number, right: number }`；宿主没有几何时返回 `{0,0,0}`。
  - host event `aleph.windowChrome.changed`，载荷同上，几何变化时发送（`HostChannel::send`，同 `panel_host.rs:360`）。
  - host call `aleph.windowScheme`，参数 `{ scheme: "light" | "dark" }`，返回 `null`；非法参数 `reject("Invalid Panel window scheme")`。
- Rust：
  - `pub(crate) struct WindowChrome { top: f32, left: f32, right: f32 }`（`Serialize`, `Clone`, `Copy`, `PartialEq`, `Default`）
  - `pub(crate) fn window_chrome(edges: Edges<Points>) -> Option<WindowChrome>`：任一值非有限、负数或 `> MAX_CHROME_POINTS (4096.0)` 返回 `None`。
  - `pub(crate) fn scheme_of(data: &Value) -> Option<Appearance>`：只接受 `{"scheme":"light"}` / `{"scheme":"dark"}`。
  - `const CHROME_PROP: &str = "chrome"`、`const WINDOW_SCHEME: &str = "windowScheme"`（native event 名）。
  - `fn bind_window_chrome(channel: &HostChannel, current: Rc<Cell<WindowChrome>>)`、`fn bind_window_scheme(channel: &HostChannel, emit: impl Fn(Value) + Send + Sync + 'static)`。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn window_chrome_accepts_reported_edges() {
    let edges = Edges { top: Points(28.0), left: Points(78.0), right: Points(0.0), bottom: Points(0.0) };
    assert_eq!(window_chrome(edges), Some(WindowChrome { top: 28.0, left: 78.0, right: 0.0 }));
}
#[test]
fn window_chrome_rejects_bad_edges() {
    for bad in [f32::NAN, f32::INFINITY, -1.0, 4096.5] {
        let edges = Edges { top: Points(bad), left: Points(0.0), right: Points(0.0), bottom: Points(0.0) };
        assert_eq!(window_chrome(edges), None, "{bad}");
    }
}
#[test]
fn scheme_of_reads_light_and_dark_only() {
    assert_eq!(scheme_of(&json!({"scheme": "light"})), Some(Appearance::Light));
    assert_eq!(scheme_of(&json!({"scheme": "dark"})), Some(Appearance::Dark));
    for bad in [json!(null), json!({"scheme": "system"}), json!({"scheme": 1}), json!({"ground": 0})] {
        assert_eq!(scheme_of(&bad), None);
    }
}
```

- [ ] **Step 2:** `cargo test -p aleph-nsh-shell --features tsx-panel panel_surface::tests` → FAIL（`window_chrome` 未定义）。
- [ ] **Step 3: 实现。**
  - 宿主侧：`app.rs` 删掉 `window_top` 子元素（`app.rs:267`）和 `top: Signal<Option<WindowTop>>` 参数链；`panel_surface::render(gateway)` 的 native 元素加 `.prop(CHROME_PROP, move || json!(window_chrome(nsh_core::title_bar()).unwrap_or_default()))`（`nsh-core-0.8.0/src/element/desktop.rs:75`，在宿主组件里读取即宿主窗口，读取即订阅，进出全屏也会重发）；`on_native_event` 里 `WINDOW_SCHEME` 调 `nsh_core::set_color_scheme(appearance)`，并注册 `cleanup(|| set_color_scheme(Appearance::System))`，Panel 卸载后宿主回到系统外观。
  - native 侧（三个平台）：`set_prop` 里 `CHROME_PROP` 解析后写入 `Rc<Cell<WindowChrome>>` 并 `channel.send("aleph.windowChrome.changed", ...)`（值未变不发）；`make_surface` 用 `bind_window_chrome` / `bind_window_scheme` 取代 `bind_window_top`。
  - `app.rs:79` 与 `app.rs:685` 的 QA 排除保持不变：QA 模式在 webview 里跑 Panel（`injected_script` 注入 `qa/nsh_panel_driver.js`），不挂原生 Panel，保留系统标题栏是对的。QA 路径下 Panel 拿不到宿主几何，按 Web 语义处理（`{0,0,0}`，顶栏 40pt、不可拖动）。
  - `nsh.json:16`：删 `"aleph.windowTop"`，加 `"aleph.windowChrome"`、`"aleph.windowScheme"`。
  - 删除 `WindowTop`、`window_top`、`bind_window_top`、`WINDOW_TOP`。
- [ ] **Step 4:** 同 Step 2 命令 → PASS；`cargo test -p aleph-nsh-shell --features tsx-panel` 全绿；`rg -n "windowTop|window_top|WindowTop" desktop interfaces/panel --glob '!*.md'` 无结果（`App.test.tsx` 的旧测试在 Task 5 删除，此时允许仅剩它）。
- [ ] **Step 5:** 提交 `feat(desktop): report title bar geometry and follow the Panel scheme`。

---

### Task 2: Windows 嵌入子窗口的拖动与系统按钮 / Windows drag and caption buttons through the embedded Panel

**Files:**
- Modify: `vendor/nsh-platform-windows/src/window.rs:1436-1442`（`WM_NCHITTEST` 分支）、`vendor/nsh-platform-windows/src/chrome.rs:783-875,1420-1446,1809`、`vendor/nsh-platform-windows/src/render.rs:2114,2148`
- Test: `vendor/nsh-platform-windows/src/chrome.rs` 现有 `mod tests`

**Interfaces:**
- Consumes：`crate::window::surface_of(hwnd) -> Option<Rc<Surface>>`（`window.rs:2576`）、`crate::input::window_part(surface, x, y) -> Option<WindowPart>`（`input.rs:887`）、`crate::window::shell(hwnd)`、`caption_at`、`buttons_area`、`title_bar_area`。
- Produces（本 crate 内）：
  - `fn embedded_passes(over_parent_buttons: bool, part: Option<WindowPart>) -> bool`：在父窗口按钮上，或嵌入视图是 `Drag` / `Control(_)` 时为真。
  - `fn rect_in_child(area: WindowRect, child_origin: (f32, f32)) -> WindowRect`：父窗口 DIP 矩形平移到子窗口坐标。
  - `pub(crate) fn embedded_hit_test(surface: &Surface, hwnd: HWND, lparam: LPARAM) -> Option<LRESULT>`：嵌入子窗口的 `WM_NCHITTEST`，`embedded_passes` 为真时返回 `HTTRANSPARENT`，否则 `None`（走默认 `HTCLIENT`）。
  - `fn embedded_view_code(top: HWND, screen: POINT) -> Option<u32>`：父窗口命中测试在自身视图答 `HTCLIENT` 时，问该点下的嵌入 nsh 子窗口（`ChildWindowFromPointEx(.., CWP_SKIPINVISIBLE)` + `surface_of`）的 `window_part`，`Drag` → `HTCAPTION`，`Control(c)` → `shell::control_code(c, attrs)`。
  - `pub(crate) fn draw_parent_buttons(surface: &Surface, hwnd: HWND, dc: &ID2D1DeviceContext, scale: f32)`：嵌入子窗口绘制时，若顶层窗口（`GetAncestor(hwnd, GA_ROOT)`）隐藏了标题栏，把顶层的按钮画在子窗口的重叠区域，悬停/按下状态读顶层的 `shell.hover` / `shell.pressed`，深浅色读本子窗口 surface 的 `crate::system::dark(surface)`（因此按钮跟随 Panel，D2 在 Windows 上无需宿主参与）。

机制说明（只此一处需要说明）：Panel 子窗口与宿主同线程（`AppView` 文档：宿主的消息循环驱动它），`HTTRANSPARENT` 会让系统把命中测试交给其下的同线程窗口，即顶层窗口，于是顶层现有的 `nc_hit_test` / `nc_mouse` 负责拖动、双击最大化、右键系统菜单和 Win11 贴靠布局。顶层自己画的按钮被子窗口遮住，所以由子窗口代画；顶层 `invalidate_buttons` 时同时让该区域下的嵌入子窗口失效重绘。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn embedded_passes_buttons_and_window_parts() {
    assert!(embedded_passes(true, None));
    assert!(embedded_passes(false, Some(WindowPart::Drag)));
    assert!(embedded_passes(false, Some(WindowPart::Control(nsh_core::desktop::WindowControl::Close))));
    assert!(!embedded_passes(false, None));
}
#[test]
fn parent_buttons_map_into_child_coordinates() {
    let area = WindowRect { left: 1042.0, top: 0.0, right: 1180.0, bottom: 32.0 };
    assert_eq!(rect_in_child(area, (230.0, 0.0)),
        WindowRect { left: 812.0, top: 0.0, right: 950.0, bottom: 32.0 });
}
```

（`WindowPart` 定义在 `vendor/nsh-platform-windows/src/input.rs:873`，`Control` 携带 `nsh_core::desktop::WindowControl`。）

- [ ] **Step 2:** 本机无法运行 Windows 测试：`cargo check -p nsh-platform-windows --target x86_64-pc-windows-gnu --tests`，期望在实现前因函数未定义失败。若 Task 0 Step 5 已证明本机不能交叉检查，跳过并在运行记录写明「仅 Windows CI / 实机可验证」。
- [ ] **Step 3: 实现** 上述五个函数；`window.rs` 的 `WM_NCHITTEST` 分支增加 `WM_NCHITTEST if !data.top_level && data.window.is_none() => crate::chrome::embedded_hit_test(...)`；`nc_hit_test` 在 `view_code` 返回 `HTCLIENT` 时再查 `embedded_view_code`；`render.rs` 两处 `chrome::draw` 后对嵌入子窗口调 `draw_parent_buttons`；`invalidate_buttons` 追加对嵌入子窗口的失效。`content_under_pointer`（`chrome.rs:1339`）的注释「an embedded view has no frame of its own」改为反映新行为。
- [ ] **Step 4:** 同 Step 2 命令 → 编译通过（或按记录跳过）。
- [ ] **Step 5:** 提交 `fix(nsh-windows): let an embedded view drag its window and keep the caption buttons`。

---

### Task 3: Linux 按钮跟随桌面布局 / Linux follows the desktop's button layout

**Files:** Modify `vendor/nsh-platform-linux/src/window.rs:1125-1130`；Test: 同文件 `mod tests`

**Interfaces:** Consumes `system_layout()`、`decoration_layout(..)`；Produces 无新接口——`title_bar()` 的 `left` / `right` 已由 `chrome.rs` `update_area` 按实际按钮位置报告。

- [ ] **Step 1: 写失败测试** `hidden_header_follows_system_layout`：构造隐藏标题栏的 `Header::Hidden`，断言选用的布局字符串等于 `system_layout()` 的结果，而不是 `":minimize,maximize,close"`。若布局选择在 `update_header` 内联，先把它提成 `fn header_layout(want: Header, system: String) -> String` 再测：`header_layout(Header::Hidden, "close,minimize:".into()) == "close,minimize:"`。
- [ ] **Step 2:** `cargo check -p nsh-platform-linux --target x86_64-unknown-linux-gnu --tests`（或按 Task 0 记录跳过）。
- [ ] **Step 3: 实现** 删除 `// Aleph keeps the controls on the right in its custom title bar.` 与强制字符串，隐藏标题栏也用 `system_layout()`。核对 `chrome.rs:441-500` 的 `press` / `begin_move`：嵌入视图的 `event_window` 取 `widget.root()`，即宿主 `gtk::Window`，所以嵌入 Panel 的 `windowDrag` 已能拖动外层窗口——只需在运行记录写明这一推理，不改代码。按钮深浅色由 `controls_scheme(main_dark(宿主 surface))` 决定，Task 1 的 `aleph.windowScheme` 让宿主跟随 Panel，无需改这里。
- [ ] **Step 4:** 同 Step 2 → 通过（或按记录跳过）。
- [ ] **Step 5:** 提交 `fix(nsh-linux): follow gtk-decoration-layout with a hidden title bar`。

---

### Task 4: 控件包顶栏模块 / The kit's title band

**Files:**
- Create: `interfaces/panel/ui/titleBandModel.ts`、`interfaces/panel/ui/TitleBand.tsx`、`interfaces/panel/ui/titleBandModel.test.ts`
- Modify: `interfaces/panel/ui/Surface.tsx:60-95`（`PaneFrame`）、`interfaces/panel/ui/Layout.tsx:201-226`（`PanelScroll`）、`interfaces/panel/ui/index.ts`

**Interfaces:**
- Consumes：Task 1 的 host call/event；`touchLayout()`、`springTo`、`reduceMotion`、`PanelAction`。
- Produces（`ui/index.ts` 导出）：
  - `type WindowChrome = { top: number; left: number; right: number }`
  - `const TITLE_BAND_HEIGHT = 40`、`const BAND_EDGE_GAP = 8`、`const EDGE_FADE_DISTANCE = 12`（仅 `ui/` 内使用，见 Task 6 守卫）
  - `function parseWindowChrome(value: unknown): WindowChrome | null`
  - `function bandLayout(chrome: WindowChrome, width: number, clusters: { left: number; right: number }): { left: number; right: number; draggable: boolean }`：`left = chrome.left + 8`；`right = chrome.right + 8`（距窗口右缘）；窄窗口时左簇右缘不得越过右簇左缘，越界则把左簇推到 `max(chrome.left + 8, …)` 并保持右簇不动；`draggable = chrome.top > 0`。
  - `const windowChrome: () => WindowChrome`；`function watchWindowChrome(): void`（Shell 根调用一次：`host.available()` 且非 Web 时先 `host.call("aleph.windowChrome")`，再 `host.on("aleph.windowChrome.changed")`，写法照 `shell/localRestart.tsx:30`；非法载荷丢弃）。
  - `function reportWindowScheme(scheme: () => "light" | "dark"): void`：effect 内 `host.call("aleph.windowScheme", { scheme })`，失败静默。
  - `function bandInset(): number`：`touchLayout() ? 0 : TITLE_BAND_HEIGHT`。
  - `type BandWorkspace = { open: () => boolean; unread: () => number; toggle: () => void; buttonRef?: (node: ViewRef) => void; openLabel?: string; closeLabel?: string }`；`function claimBandWorkspace(spec: BandWorkspace): void`（组件作用域内调用，`cleanup` 时释放；后挂载者生效）；`const bandWorkspace: () => BandWorkspace | null`。
  - `PanelTitleBand(props: { left: JSX.Element; right: JSX.Element })`：全宽绝对定位层，高 `TITLE_BAND_HEIGHT`，`windowDrag={bandLayout(...).draggable}`，左右两簇用 `glide` 弹簧滑动。
  - `PanelBleed(props: { children: JSX.Element })`：把子元素上拉 `bandInset()`（画布类全幅用）。
  - `PanelScroll` 新增可选 `reachTop?: boolean`：为真时上拉 `bandInset()`，`contentInset.top` 与 `scrollbarInset.top` 设为 `bandInset()`，并在顶部叠边缘薄纱；薄纱不透明度 = `min(offsetY / EDGE_FADE_DISTANCE, 1)`，Solid 只用面板色渐变不模糊，Frosted / Clear 用渐变遮罩 `maskImage` + `backdropFilter`（数值留给实现者按截图调）。
  - `PaneFrame` 的 `column` 列在非触屏布局下加 `paddingTop: bandInset()`：所有页面默认从顶栏下方开始，任何页面都不会被遮挡（默认安全）；只有 `PanelScroll reachTop` 和 `PanelBleed` 才能进入顶栏下方。

- [ ] **Step 1: 写失败测试**（`ui/titleBandModel.test.ts`）

```ts
test("bandLayout follows the reported caption buttons", () => {
  const clusters = { left: 28, right: 64 };
  expect(bandLayout({ top: 28, left: 78, right: 0 }, 1180, clusters)).toEqual({ left: 86, right: 8, draggable: true });   // macOS
  expect(bandLayout({ top: 28, left: 0, right: 0 }, 1180, clusters)).toEqual({ left: 8, right: 8, draggable: true });     // macOS full screen
  expect(bandLayout({ top: 32, left: 0, right: 138 }, 1180, clusters)).toEqual({ left: 8, right: 146, draggable: true }); // Windows
  expect(bandLayout({ top: 46, left: 96, right: 0 }, 1180, clusters)).toEqual({ left: 104, right: 8, draggable: true });  // Linux, buttons left
  expect(bandLayout({ top: 46, left: 40, right: 96 }, 1180, clusters)).toEqual({ left: 48, right: 104, draggable: true }); // Linux, both sides
  expect(bandLayout({ top: 0, left: 0, right: 0 }, 1180, clusters)).toEqual({ left: 8, right: 8, draggable: false });     // Web, Linux full screen
});
test("bandLayout keeps the clusters apart in a narrow window", () => {
  const out = bandLayout({ top: 32, left: 0, right: 138 }, 240, { left: 28, right: 64 });
  expect(out.left + 28).toBeLessThanOrEqual(240 - out.right - 64);
});
test("parseWindowChrome rejects bad payloads", () => {
  expect(parseWindowChrome({ top: 28, left: 78, right: 0 })).toEqual({ top: 28, left: 78, right: 0 });
  for (const bad of [null, {}, { top: -1, left: 0, right: 0 }, { top: Number.NaN, left: 0, right: 0 }, { top: 5000, left: 0, right: 0 }, { ground: 1 }])
    expect(parseWindowChrome(bad)).toBeNull();
});
```

  窄窗口用例若 240 宽放不下两簇（240 − 138 − 8 − 64 = 30 < 8 + 28），断言改为左簇贴在 `chrome.left + 8` 且右簇不动，实现者按实际实现取其一，但两种情况都必须被一个测试覆盖。

- [ ] **Step 2:** `nsh test interfaces/panel` → FAIL（模块不存在）。
- [ ] **Step 3: 实现** 上述导出；`PanelTitleBand` 的按钮由调用方传入（Task 5），自身只负责定位、拖动、glide 滑动和 `reduceMotion` 落定。
- [ ] **Step 4:** `nsh test interfaces/panel` 与 `nsh check interfaces/panel` → PASS。
- [ ] **Step 5:** 提交 `feat(panel): title band kit module`。

---

### Task 5: Shell 与页签接线，删除旧顶栏 / Wire the band, delete the old top row

**Files:**
- Modify: `interfaces/panel/shell/Shell.tsx:960-1060`、`interfaces/panel/shell/ChatSidebar.tsx:32-50`、`interfaces/panel/shell/WorkspacePane.tsx:23-46`、`interfaces/panel/shell/PanelRightWorkspace.tsx`、`interfaces/panel/modules/Chat.tsx:141-148,1781-1792,1935-1980,2022-2026`、`interfaces/panel/modules/chat/TeamConversation.tsx:292` 附近的 `WorkspaceToggle`、`interfaces/panel/modules/MemoryNebula.tsx`、`interfaces/panel/App.test.tsx:5662`、`interfaces/panel/ui/WorkbenchIcon`（所在文件，加 `sidebar`、`workspace` 两个图标）
- Test: `interfaces/panel/App.test.tsx`

**Interfaces:** Consumes Task 4 全部导出。Produces：`desktop` 控件接口（`Chat.tsx:141`）删除 `openAlerts` 之外不再需要的项由实现者按引用清理；`chatSidebarOpen` 改名为 `sidebarOpen`，作用于所有页签。

决定（计划阶段作出）：
- 左栏折叠按钮对**所有页签**生效（现状只在聊天页签可折叠，`Shell.tsx` `showWorkbenchSidebar`）。截图中折叠按钮常驻顶栏，只在聊天生效会让同一位置的按钮时有时无。
- 工作区按钮：`Chat`、`TeamConversation`、`PanelRightWorkspace` 不再渲染 `WorkspaceToggle`，改为 `claimBandWorkspace({...})`；Shell 在顶栏右簇用 `WorkspaceToggle`（改为图标按钮，保留 `testID="panel-workspace-toggle"`、标签与未读计数描述）渲染 `bandWorkspace()`，为 `null` 时不显示。
- 浏览器 ◎、画布 ▤：`Chat.tsx:1960-1970` 的顶行入口删除，保留 `Chat.tsx:2022-2026` 的 `PanelAction` 入口；若后者在桌面端被条件隐藏，去掉该条件，保证每个入口只出现一次。
- 品牌行（Logo、Aleph、主题、设置）留在侧栏，位于顶栏下方（由 `PaneFrame column` 的顶部间距自然实现）；通知铃从品牌行移到顶栏右簇最右。
- 聊天消息列表用 `PanelScroll reachTop`（或其现有滚动容器换成它）；Memory Nebula 画布包 `PanelBleed`；终端保持默认（顶栏下方开始）。

- [ ] **Step 1: 写失败测试**（`App.test.tsx`，沿用该文件现有的 Shell 渲染与 host mock 写法）
  - `title band holds the sidebar toggle, workspace toggle and alerts`：桌面宽屏渲染聊天页签，断言顶栏内按顺序存在标签 `Hide sidebar`、`Open workspace`、`Alerts`，且聊天区域内不再有 `Hide sidebar` / `Open workspace` / 文字按钮 `Alerts`。
  - `sidebar toggle collapses the sidebar on every tab`：切到 `aleph:agents`，按 `Hide sidebar`，断言 `desktop-chat-sidebar` 消失、按钮标签变为 `Show sidebar`。
  - `band reacts to window chrome events`：mock `aleph.windowChrome` 返回 `{top:28,left:78,right:0}`，再发 `aleph.windowChrome.changed {top:28,left:0,right:0}`，断言左簇定位值从 86 变为 8。
  - `panel reports its scheme to the host`：切换深浅色，断言 host 收到 `aleph.windowScheme` `{scheme:"dark"}` / `{scheme:"light"}`。
  - `band buttons keep their accessible names`：`Alerts` 按钮的描述含待批准数与提醒数（同 `ChatSidebar.tsx:38-40` 现有文案）。
  - 删除 `App.test.tsx:5662` 的 `aleph.windowTop` 测试。
- [ ] **Step 2:** `nsh test interfaces/panel` → 新测试 FAIL。
- [ ] **Step 3: 实现** 上述决定；Shell 根调用 `watchWindowChrome()` 与 `reportWindowScheme(...)`（当前生效的深浅色取自 `prefs.ts` 已计算的值）；删除 `Shell.tsx:997-1003` 的 `aleph.windowTop` effect 及不再使用的 `groundTop` 导入（`groundTop` 若无其他引用，一并从 `ui/Surface.tsx` 与 `ui/index.ts` 删除）。
- [ ] **Step 4:** `just panel-tsx-test` → 全绿。
- [ ] **Step 5:** 提交 `feat(panel): one floating title band across tabs`，提交说明列出删除项（旧聊天顶行 ◫ / 展开工作区 / ◎ / ▤ / 通知、品牌行通知铃、`aleph.windowTop` effect 与测试）。

---

### Task 6: 结构守卫 / Guard rules

**Files:** Modify `interfaces/panel/tests/style_guard.rs:20-56,158`

- [ ] **Step 1: 写失败测试**：在 `rules_catch_known_escapes` 中加三条样例并断言各自被对应规则命中：
  - `window-top-channel`：`host.call("aleph.windowTop", x)`
  - `band-geometry`：`paddingTop: TITLE_BAND_HEIGHT`、`windowChrome()`（在 `ui/` 以外）
  - `raw-window-drag`：`<View windowDrag>`（在 `ui/` 以外，拖动区只能来自顶栏）
- [ ] **Step 2:** `cargo test -p aleph-panel-ui --test style_guard` → FAIL。
- [ ] **Step 3: 实现** 三条规则；`band-geometry` 与 `raw-window-drag` 只对 `ui/` 以外的页面源文件生效（沿用 `page_sources` 的范围）；`window-top-channel` 额外扫描 `desktop/nsh-shell/src` 与 `interfaces/panel/nsh.json`。
- [ ] **Step 4:** 同 Step 2 → PASS，且 `pages_use_the_control_kit` 对当前源码无违规。
- [ ] **Step 5:** 提交 `test(panel): guard the title band against hand-written insets`。

---

### Task 7: macOS 实机验收、测量与文档 / macOS acceptance, measurements, docs

**Files:**
- Create: `qa/nsh_panel_titleband.py`
- Modify: `docs/superpowers/runs/2026-12-10-nsh-panel-frameless.md`、`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/DESKTOP_SHELL.md`，以及 `rg -l "windowTop|window_top" docs/reference` 列出的其他文件

- [ ] **Step 1: 写 QA 脚本** `qa/nsh_panel_titleband.py`，复用 `qa/nsh_panel_launcher.py` 启动与 `qa/nsh_panel_driver.js` 驱动（webview 路径，几何为 `{0,0,0}`）：对每个页签 × 静止/滚动到中段 × 浅/深 × 侧栏展开/折叠截图；对每张静止截图，用驱动读取顶栏矩形（`y < 40`）内除顶栏按钮外的可交互元素，数量必须为 0，否则脚本以非零退出并列出页签与元素。
- [ ] **Step 1b: 原生截图**（与 Task 0 Step 1 同法：按[运行记录「原生内容起点」的启动步骤](../runs/2026-12-10-nsh-panel-frameless.md)（`tsx-panel` 构建、`ALEPH_SHELL_PANEL=tsx`；`just nsh-dev` 不挂载原生 Panel）启动，再用 `screencapture -l`）：每个页签静止/滚动、全屏、系统浅色 + Panel 深色、系统深色 + Panel 浅色，存入运行记录目录。
- [ ] **Step 2:** 运行脚本 → 全部通过；人工核对：红绿灯位置与参考截图 `截屏2026-11-27 上午9.51.17.png` 的按钮位置误差 ≤ 2pt；空白处拖动窗口；双击空白处执行系统缩放（若嵌入视图的双击未触发，按设计稿第 8 节由宿主提供调用并补测试）；Review Focus 第 4 条在 macOS 上的行为。
- [ ] **Step 3:** 测量并填表（与 Task 0 同方法）：每页签首屏可用高度、各区域增删行数（`git diff --stat main...HEAD` 按目录汇总）、三档透明度下滚动帧时间（含/不含边缘薄纱）、首帧时间。
- [ ] **Step 4:** 全量验证：`just panel-tsx-test`、`cargo test -p aleph-panel-ui --test style_guard`、`cargo test -p aleph-nsh-shell --features tsx-panel`、Task 0 Step 5 的两条交叉检查；`rg -n -F "aleph.windowTop" --glob '!docs/superpowers/**'` 无结果（退出码 1）；`git diff --check`。
- [ ] **Step 5:** 更新文档（中英双语）：FEATURE_LOCATOR 加「顶栏 / Title band」条目指向 `interfaces/panel/ui/TitleBand.tsx`、`ui/titleBandModel.ts`、`desktop/nsh-shell/src/panel_surface.rs`；DESKTOP_SHELL 改写标题栏一节（`aleph.windowChrome`、`aleph.windowScheme`、vendor 补丁及其只能交叉检查的事实）。
- [ ] **Step 6:** 提交 `docs(panel): measure and document the frameless title band`。
