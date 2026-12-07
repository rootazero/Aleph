# NSH 共享设置恢复验收 / NSH shared Settings restoration verification

## 比较范围 / Comparison scope

历史功能以 `4cc118298a` 的 Leptos 源码为准。性能基线使用本分支起点 `169fc17c1b` 的现役 NSH Panel。桌面和 Web 走同一个 TSX 入口。 / The historical feature comparison uses Leptos source at `4cc118298a`. The performance baseline is the active NSH Panel at the branch point `169fc17c1b`. Desktop and Web use the same TSX entry point.

| 页面 / Page | 历史功能 `4cc118298a` / Historical feature | NSH 起点 `169fc17c1b` / Starting NSH behavior | 本次恢复 / Restored behavior |
| --- | --- | --- | --- |
| 常规 / General | 系统、英语、简体中文，手动重载及状态。 / System, English, Chinese, and manual reload status. | 打开常规页时才应用 Gateway 语言。 / Gateway language applied when opening General. | 连接建立即读取语言，保存后读回，展示重载结果。桌面登录启动由宿主管理。 / Read language at connection startup, confirm writes, and show the reload result. The desktop host owns launch at login. |
| 外观 / Appearance | 六项外观设置，色板、样例和重置。 / Six appearance axes, swatches, a sample, and reset. | 主题、材质和参数选项，含像素伙伴与差异视图。 / Theme, materials, appearance options, Pixel Companion and diff layout. | 复用 Rust 主题色板和实时样例，一次保存重置六项。像素伙伴与差异视图各自保存。 / Use the Rust palettes and an interactive sample. Reset six axes in one write. Pixel Companion and diff layout remain independent preferences. |
| 行为 / Behavior | 回复方式与 50–400 的速度滑块。 / Reply delivery and a 50–400 typing speed slider. | Gateway 回复方式，文本显现速率固定。 / Gateway reply delivery and a fixed reveal rate. | Core 继续管理回复方式。设备或浏览器保存 50–400 字符/秒，拖动实时预览速度，松开保存。 / Core owns reply delivery. Device or browser preferences store 50–400 graphemes/s, preview changes during dragging, and save on release. |
| 快捷键 / Shortcuts | 历史设置没有独立快捷键页。 / The historical settings had no separate shortcuts page. | Panel 快捷键支持输入绑定和重置。 / Panel shortcuts support typed bindings and reset. | 支持录键与文本编辑，保存前检查冲突和保留键，录入期间暂停 Panel 命令。 / Record or type a chord, check conflicts and reserved chords before saving, and suspend Panel commands during recording. |

历史源文件位于 `interfaces/webchat/src/platform/wide/views/settings/{general,appearance,behavior}.rs` 及 `interfaces/webchat/src/components/settings_sidebar.rs`。当前入口、状态归属与跳转索引见 [Feature Locator](../../reference/FEATURE_LOCATOR.md#nsh-共享设置--shared-nsh-settings)。 / The linked feature locator identifies the current routes and ownership. Historical sources are available in the Git tree at the paths above.

## 参考项目 / Reference projects

| 参考 / Reference | 对应实现 / Application in Aleph |
| --- | --- |
| Noop `app/ui/settings.tsx`、`app/ui/theme.ts` | 复用分组、选项行和选项按钮，主题值由共享偏好模型投影到整个 Panel。 / Reuse groups, rows, and choices, and project theme values from shared preferences across the Panel. |
| NSH `examples/keyboard-capture/App.tsx`、`examples/nsh-gallery-ui/theme.ts` | 使用原生键盘事件和焦点管理，样例与实际 Panel 共享主题值。 / Use native keyboard events and focus management, with the same theme tokens in the sample and the live Panel. |
| NSH ADR 与 Panel 协议 / NSH ADRs and Panel protocol | 共享 TSX 负责界面，Rust 偏好负责设备状态，授权和 Gateway 配置通过现有 Core RPC。 / Shared TSX renders the controls, Rust preferences own device state, and existing Core RPC handles authorization and Gateway configuration. [ADR / ADRs](../../research/NSH_ADR-001~009.md) · [协议 / Protocol](../../research/NSH_PROTOCOL_V1.md) |

## 复现方式 / Reproduction

1. 从 `169fc17c1b` 和本分支的验收提交各构建一次原生 Panel 和 Web 包。保留各自的可执行文件和 `interfaces/panel/out-web/Aleph Panel` 路径。 / Build the native Panel and Web package from the baseline and the verification commit. Retain each executable and each `interfaces/panel/out-web/Aleph Panel` directory.

   ```bash
   just panel-tsx-bundle
   cargo build --locked -p aleph-nsh-shell --no-default-features --features tsx-panel --jobs 2
   just panel-tsx-web
   ```

   Web 打包需要能为 `wasm32-unknown-unknown` 编译 C 的 Clang。可用 `CC_wasm32_unknown_unknown` 指定编译器。本轮 Windows 主机使用 Zig 0.15.2 的 `zig cc`，仅将 C 编译器的目标参数映射到 `wasm32-freestanding`。 / Web packaging needs a Clang-compatible C compiler for `wasm32-unknown-unknown`. Set `CC_wasm32_unknown_unknown` to select it. On this Windows host, Zig 0.15.2 supplied `zig cc`, with its C compiler target argument mapped to `wasm32-freestanding`.

2. 安装 Playwright 和 Python UI Automation 依赖，使用同一台 Windows 机器、同一 Core 二进制和全新的输出目录。给基线命令追加 `--baseline`，给 `--shell` 或 `--web` 传对应构建。 / Use the same Windows host, the same Core binary, and fresh output directories. Add `--baseline` to baseline invocations and supply the matching build as `--shell` or `--web`.

   ```bash
   npm install --prefix graphify-out/qa-tools --no-audit --no-fund playwright@1.58.2
   uv run --no-project --python 3.14 --with pywinauto==0.6.9 --with pillow python qa/nsh_prefs/windows-settings.py --server "$SERVER" --shell "$SHELL_EXE" --out "$DESKTOP_OUT"
   ALEPH_BROWSER_LIVE_CHROME_PATH="$CHROME_EXE" python qa/nsh_prefs/windows-settings.py --server "$SERVER" --web "$WEB_PACKAGE" --node-modules graphify-out/qa-tools/node_modules --out "$WEB_OUT"
   ```

脚本使用独立用户配置和 loopback Core，透过实际设备配对打开 Windows Remote 或 Chrome。Web 使用本次 Core 的 TLS 公钥固定。输出 `product-report.json`、逐次导航样本和截图。 / The runner uses isolated preferences, a loopback Core and real device pairing. The Web probe pins the fixture Core’s TLS public key. The output contains `product-report.json`, per-visit samples, and screenshots.

导航时间从触发切换开始，到同一可访问控件首次可见为止。每页先测一次首访，再测六次从设置概览返回该页。首访基于已连接且已打开设置的进程。桌面测量包含 UI Automation 输入和查询开销，Web 测量包含 Playwright 和浏览器帧开销。 / Navigation timing starts at the route change and ends when the same accessible control becomes visible. Each page has one first observed visit and six warm visits from Settings Overview. The first visit starts in an already connected session with Settings open. Desktop timings include UI Automation input and query overhead. Web timings include Playwright and browser frame overhead.

## Windows 原生导航 / Native Windows navigation

Windows 11 Pro build 28000，Core i9-13900H，NSH `0.8.0 (9a8afff)`，窗口 `2386 × 1615` 物理像素。两版均使用同一个 `aleph-server 26.9.1`、独立配置和实际设备配对。表中的单位为毫秒，热访用六次中位数及范围。 / Both builds used the same `aleph-server 26.9.1`, isolated profiles, and real device pairing at a physical window size of `2386 × 1615`. Values are in milliseconds. Warm visits show the median and range of six samples.

| 页面 / Page | 基线首访 / Baseline first | 恢复后首访 / Restored first | 基线热访 / Baseline warm | 恢复后热访 / Restored warm |
| --- | ---: | ---: | ---: | ---: |
| 常规 / General | 467.1 | 537.5 | 511.3 (472.1–572.2) | 546.9 (497.0–593.7) |
| 外观 / Appearance | 569.6 | 918.3 | 667.2 (631.8–700.0) | 643.9 (626.2–719.7) |
| 行为 / Behavior | 510.4 | 477.0 | 510.2 (441.3–532.3) | 531.1 (501.6–556.4) |
| 快捷键 / Shortcuts | 882.0 | 1268.1 | 868.0 (795.1–1094.1) | 921.3 (872.8–1151.5) |

原生热访中位数变化分别为常规 +7.0%、外观 −3.5%、行为 +4.1%、快捷键 +6.1%。 / Native warm medians changed by +7.0% for General, −3.5% for Appearance, +4.1% for Behavior, and +6.1% for Shortcuts.

原生回放通过英语和简体中文切换、配置重载的部分失败提示、深色模式、色板、外观重置、Core 回复方式读回，以及快捷键自动聚焦、录入、调用和恢复。隔离配置中 `policies.terminal` 返回重载失败，Panel 展示了子系统名称。另一次运行重启 Windows Remote 进程，复用了配对连接并执行已保存的快捷键。 / The native replay passed English and Chinese switching, partial reload feedback, dark mode, accent selection, appearance reset, Core reply-mode readback, and shortcut autofocus, recording, dispatch, and reset. The fixture reported a reload failure in `policies.terminal` and the Panel displayed that subsystem name. A follow-up run restarted Windows Remote, reused the paired connection, and invoked the saved shortcut.

基线和恢复版的 `product-report.json` 与 `desktop-timings.json` 分别位于忽略目录 `graphify-out/product-desktop-baseline-r8/` 和 `graphify-out/product-desktop-feature-r17/`，原生重启回执位于 `graphify-out/product-desktop-feature-r18/`。 / The ignored local output directories contain the report, per-visit timings, screenshots, and restart receipt.

## Chrome Web 导航与行为 / Chrome Web navigation and behavior

Chrome `158.0.8127.108` 使用同一台 Windows 主机和配对 Core。导航视窗为 `1100 × 760` CSS 像素，窄屏功能回放为 `390 × 780`。原生与 Web 的样本分别比较。 / Chrome used the same Windows host and paired Core. Navigation was measured at `1100 × 760` CSS pixels, with compact checks at `390 × 780`. Compare samples within each surface.

| 页面 / Page | 基线首访 / Baseline first | 恢复后首访 / Restored first | 基线热访 / Baseline warm | 恢复后热访 / Restored warm |
| --- | ---: | ---: | ---: | ---: |
| 常规 / General | 129.6 | 49.4 | 41.4 (22.7–76.4) | 42.5 (33.5–65.6) |
| 外观 / Appearance | 34.6 | 70.1 | 33.4 (21.6–50.4) | 58.4 (36.1–70.8) |
| 行为 / Behavior | 34.4 | 72.6 | 25.1 (21.9–32.3) | 30.6 (26.7–39.2) |
| 快捷键 / Shortcuts | 36.3 | 72.5 | 39.7 (19.2–58.2) | 61.2 (52.0–92.8) |

Web 热访中位数增加 2.7% 至 74.9%，绝对增量约 1 至 25 毫秒。两端导航数据均未达到 100× 提速目标。 / Web warm medians rose by 2.7% to 74.9%, about 1 to 25 ms in absolute terms. Neither surface met the 100× navigation speed target.

Chrome 回放了四页的窄屏中文导航、语言读回、重载提示、六项外观及重置、快捷键录入与调用、滑块拖动实时反馈及页面重载后的持久化。配对的普通成员能修改设备速度，全局回复方式显示管理员权限限制。配对 Panel 通过现有 RPC 收到版本 4 的 Capability 快照，含六项声明。 / Chrome exercised all four compact Chinese routes, language readback, reload feedback, the six appearance axes and reset, shortcut recording and dispatch, and slider feedback during dragging and persistence after reload. The paired member changed device speed and saw the administrator restriction on global reply delivery. The paired Panel received a revision 4 Capability snapshot with six declarations through the existing RPC.

同一条 48 行的回复从提交到末行可见，单次耗时分别为 50 档 24.27 秒、100 档 12.79 秒、400 档 4.59 秒以及 Core 完整回复 3.00 秒。三档渐进模式各收到六个响应分块，完整回复收到一个。实际浏览器回放发现提交后的历史读回会替换正在显现的行，修复后成功回复先按设定速度收尾，再读回已提交历史。 / In a single run per mode, the same 48-line reply took 24.27 s at 50 graphemes/s, 12.79 s at 100, 4.59 s at 400, and 3.00 s with Core complete delivery, measured from submission to the last visible line. The progressive modes received six response chunks each and complete delivery received one. The browser replay exposed that history readback replaced the live row during the reveal. The fix lets a successful reveal finish at the selected speed before reloading committed history.

原始样本、逐帧行号与 RPC 回执在 `graphify-out/product-web-baseline-r2/` 和 `graphify-out/product-web-feature-r9/` 的 `web-report.json`。权限和 Capability 回执位于追加运行 `graphify-out/product-web-feature-r10/`。两个宿主共用的 Core 是 `aleph-server 26.9.1`，SHA-256 为 `4ba9758c679ffc779a1eda5850540ba8f773841ee45ab4a125fcd688684412ef`。 / The Web reports contain raw visits, visible row numbers by frame, and RPC receipts. The follow-up run includes the authorization and Capability receipts. Both surfaces used the same Core binary with the listed SHA-256.

本轮端到端覆盖原生 Windows Remote 宽窗和 Chrome 宽窄视窗。Windows 原生窄窗、Windows Local、macOS、Linux 和操作系统登录启动留待其他端到端运行确认。 / This run covered a wide Windows Remote window and wide and compact Chrome viewports. Native compact Windows, Windows Local, macOS, Linux, and operating-system launch at login require separate end-to-end runs.

## 自动化验证 / Automated checks

产品源码提交为 `d69be4b821`。`just panel-tsx-test` 在该源码通过 284 项 NSH 测试、NSH 类型检查及 51 项 Node 宿主测试。基线通过 275 项 NSH 测试。额外的 Rust 检查通过 20 项 Panel 和 458 项共享逻辑测试。 / Product source at `d69be4b821` passed 284 NSH tests, the NSH type check, and 51 Node host tests via `just panel-tsx-test`. The baseline passed 275 NSH tests. The additional Rust checks passed 20 Panel and 458 shared logic tests.

## 代码量 / Lines of code

按 `git diff --numstat 169fc17c1b -- interfaces/panel shared/ui_logic/src/prefs` 选出本次修改的文件，用同一路径在两个版本逐行计数。Rust 同文件测试计入所在源文件。 / Select touched paths with `git diff --numstat 169fc17c1b -- interfaces/panel shared/ui_logic/src/prefs` and count physical lines at the same paths in both revisions. In-file Rust tests count with their containing source files.

| 范围 / Scope | 文件 / Files | 基线 / Baseline | 恢复后 / Restored | 新增 / Added | 删除 / Removed | 净变化 / Net change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 非独立测试的源码 / Source files other than standalone tests | 16 | 5,494 | 5,875 | 689 | 308 | +381 (+6.93%) |
| 独立测试 / Standalone tests | 3 | 5,577 | 5,802 | 246 | 21 | +225 (+4.03%) |

样例、录键、速度预览、连接状态和共用组件均纳入统计。源码行数增加 6.93%，未达到减半目标。 / The counts include the sample, shortcut recording, speed preview, connection state and shared controls. Source lines increased 6.93%, so the 50% reduction target was missed.

## macOS 与 Chromium 路由复查 / macOS and Chromium route replay

2026-12-07 在 Chat 外壳恢复分支上，用独立 Gateway 配置回放现有共享设置。macOS 宽窗验证 25 条路由、20 次热切换和 5 次冷启动。Chromium 验证宽窗与窄窗各 25 条路由、20 次热切换和 5 次冷进入。脚本还覆盖设置返回 Chat、20 次语言保存和不同宽度下的外观控件。 / On 2026-12-07 the Chat shell restoration branch replayed shared Settings against an isolated Gateway. The native macOS window covered 25 routes, 20 warm cycles, and five cold launches. Chromium covered 25 routes at each of the wide and compact sizes, 20 warm cycles, and five cold entries. The probe also exercised returning to Chat, 20 language saves, and appearance controls across viewport sizes.

| 采样 / Sample | macOS 中位数 / p95，毫秒 / ms | Chromium 中位数 / p95，毫秒 / ms |
| --- | ---: | ---: |
| 热访设置概览 / Warm Settings overview | 202.0 / 270.0 | 14.8 / 17.3 |
| 热访常规 / Warm General | 134.4 / 221.9 | 9.8 / 12.6 |
| 热访外观 / Warm Appearance | 188.6 / 272.7 | 15.6 / 18.9 |
| 热访返回 Chat / Warm return to Chat | 254.2 / 369.8 | 17.8 / 23.5 |
| 宽窗路由 / Wide routes | 176.1 / 278.4 | 13.5 / 27.8 |
| 窄窗路由 / Compact routes | — | 9.0 / 31.0 |
| 冷启动至设置 / Cold entry to Settings | 1531.8 / 1676.2 | 201.8 / 275.4 |

各列为本轮单版本的观测值，p95 取最近秩。macOS 计入原生辅助功能探针的输入与查询时间，Chromium 使用 Playwright。使用 [settings_routes.py](../../../qa/nsh_prefs/settings_routes.py) 的 `--desktop-only` 或 `--web-only` 复现。截图、二进制摘要和逐次回执保存在隔离工作区 `graphify-out/composer-qa/settings-desktop-current/` 与 `graphify-out/composer-qa/settings-web-current/`。 / Each column reports observations from one build, with nearest-rank p95. macOS includes native accessibility input and polling time. Chromium uses Playwright. Replay with `--desktop-only` or `--web-only`. The isolated worktree retains screenshots, binary hashes, and individual observations in the two directories listed above.
