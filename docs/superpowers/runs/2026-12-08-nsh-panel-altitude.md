# NSH Panel altitude round — measurements / NSH Panel 海拔轮次测量

Plan: [docs/superpowers/plans/2026-12-08-nsh-panel-altitude.md](../plans/2026-12-08-nsh-panel-altitude.md) · Spec: [docs/superpowers/specs/2026-12-08-nsh-panel-altitude-design.md](../specs/2026-12-08-nsh-panel-altitude-design.md)

Machine: Mac mini M4, macOS 27.2, NSH 0.8 (`~/.local/bin/nsh`), 60 Hz display. Base commit `cc59ab52a6`.

机器：Mac mini M4，macOS 27.2，NSH 0.8，60 Hz 显示器。基线提交 `cc59ab52a6`。

## Static baseline / 静态基线

`bash qa/panel_altitude/metrics.sh --web` on the base commit. Production TS/TSX excludes tests, `out-*`, `.nsh`, `target` and `node_modules`.

在基线提交上运行 `bash qa/panel_altitude/metrics.sh --web`。生产 TS/TSX 不含测试、构建产物和生成目录。

| Metric / 指标 | Base / 基线 |
|---|---:|
| `tsx_lines` production TS/TSX lines / 生产代码行数 | 38,529 |
| `text_class_literals` hand-picked text sizes / 手写字号类 | 488 |
| `bordered_boxes` hand-drawn rounded bordered boxes / 手绘圆角边框盒 | 126 |
| `spring_literals` inline spring parameters / 内联弹簧参数 | 2 |
| `legacy_constant_refs` old style-constant references / 旧样式常量引用 | 282 |
| `nsh_tests` NSH test cases / NSH 测试用例 | 537 |
| `node_tests` Node test cases / Node 测试用例 | 71 |
| `web_js_bytes` Web package JS / Web 包 JS 总字节 | 1,716,089 |
| `app.js` raw · gzip | 1,197,625 · 320,461 |

Round two's locator reports Web JS as "674.0 KB" with a method it does not record. This round compares only its own base and candidate measured with the same script.

第二轮在功能定位文档中记录的 Web JS 为「674.0 KB」，但没有说明测法。本轮只比较用同一脚本测得的本轮基线和候选。

## Type scale experiment / 字阶实验

`interfaces/panel/nsh.json` overrides the Tailwind scale as `[size, lineHeightRatio]`. A throwaway `nsh test` probe measured line boxes:

`interfaces/panel/nsh.json` 以 `[字号, 行高比]` 覆盖 Tailwind 字阶。一次性 `nsh test` 探针测得的行盒高度如下：

| Class / 类 | Before (NSH default) / 之前 | After / 之后 | Measured line box / 实测行盒 |
|---|---:|---:|---:|
| `text-2xs` | 10 px | 10 px | 13 px |
| `text-xs` | 12 px | 11 px | 14 px |
| `text-sm` | 14 px | 12 px | 16 px |
| `text-base` | 16 px | 13 px | 18 px |
| `text-2xl` | 24 px | 20 px | 26 px |

The host text-size preference (`aleph.fontScale`, `desktop/nsh-shell/src/panel_surface/macos.rs:147`) scales the view after the theme resolves sizes, so it composes with the new scale.

宿主的文字大小偏好在主题解析字号之后缩放视图，因此可以叠加在新字阶上。

## Backdrop blur frame cost / 背景模糊帧开销

A throwaway macOS app (release `nsh run --target macos --fps`) drew three panes of `#19234FC7` over the Sunrise-to-Edge gradient and scrolled a 200-row list 6 pt every `requestAnimationFrame` for 900 frames. The same app ran with `backdropFilter: "blur(24px) saturate(1.5)"` and without it.

一次性 macOS 应用在 release 模式下绘制三块 `#19234FC7` 面板，叠在渐变背景上，中栏 200 行列表每帧滚动 6 pt，共 900 帧。同一应用分别在开启和关闭 `blur(24px) saturate(1.5)` 时运行。

| Backdrop / 背景 | Median interval / 中位帧间隔 | p95 | p99 | Max / 最大 | Avg CPU / 平均 CPU | Frames over budget / 超预算帧 |
|---|---:|---:|---:|---:|---:|---:|
| `blur(24px) saturate(1.5)` | 16.65 ms | 17.25 ms | 17.49 ms | 26.53 ms | 6.8 % | 0 % |
| None / 无 | 16.65 ms | 17.26 ms | 17.49 ms | 27.15 ms | 7.2 % | 0 % |

A 15 s `xctrace` *Animation Hitches* recording of the blurred run reported zero hitches. Screenshots with high-contrast text behind the sidebar confirm the filter is drawn: without blur the text shows through at about 22 %; with blur it disappears into a lighter tint. The ladder's first level (24 px) passes the plan's limit (p99 ≤ 1.5 × 16.67 ms = 25 ms), so the Frosted level uses it.

对模糊版本做 15 秒 `xctrace` 卡顿录制，未发现卡顿。在侧栏背后放置高对比文字后截图，确认滤镜确实被绘制：无模糊时文字以约 22% 透出，开启模糊后只剩更亮的色晕。阶梯第一档 24 px 满足计划阈值，因此 Frosted 档采用 24 px。

## Context opening choreography / 上下文展开编排

`qa/panel_altitude/context_opening.sh` appends a bench to `interfaces/panel/App.test.tsx` for one run, presses Context, waits for the request breakdown, closes it, and repeats: 5 warmups, then 30 samples. It runs in the headless `nsh test` runner, the only target that loads the Panel's Rust module (`--target macos` fails with `could not load module 'aleph/panel'`).

该脚本临时向 `App.test.tsx` 追加基准，按下「上下文」、等待请求分项出现、关闭，循环 5 次预热和 30 次采样。它在无界面 `nsh test` 运行器中执行，这是唯一能加载 Panel Rust 模块的目标。

The runner uses a manual clock: a step advances through due timers and animation frames until the app is idle (`docs/dev/architecture.md` in NSH). The number is therefore the time until the opening motion settles, not the time until content appears. The breakdown is visible when `press` returns: the following `waitFor` adds 0.1 ms. The settle time comes from `PanelOverlaySurface`'s spring (`stiffness 420, damping 35`, `interfaces/panel/shell/panelLook.tsx:157`). Removing the trigger's tooltip did not change it.

运行器使用手动时钟，每一步推进到所有到期计时器和动画帧完成、应用空闲为止。所以这个数字是展开动效停稳的时间，不是内容出现的时间。`press` 返回时分项已经可见，随后的 `waitFor` 只多 0.1 ms。停稳时间来自 `PanelOverlaySurface` 的弹簧。去掉触发器的提示后数值不变。

| Run / 轮次 | Samples / 样本 | Median / 中位数 | p95 | Min / 最小 | Max / 最大 |
|---|---:|---:|---:|---:|---:|
| 1 | 30 | 584.04 ms | 613.35 ms | 583.99 ms | 621.83 ms |
| 2 | 30 | 584.07 ms | 600.13 ms | 583.97 ms | 671.31 ms |
| 3 | 30 | 584.08 ms | 671.56 ms | 583.98 ms | 675.41 ms |

Real time per open-and-close cycle: runs of 35 and 5 cycles took 22.0 / 22.2 s and 3.4 / 3.4 s, so one cycle costs (22.1 − 3.4) / 30 ≈ 0.62 s, matching the virtual time. Round two's 64 ms was measured on a native host with a Gateway and is not comparable.

每轮「打开 + 关闭」的真实耗时约 0.62 s，与虚拟时间一致。第二轮的 64 ms 在原生宿主和 Gateway 上测得，口径不同，不可比较。

## Altitude contrast / 海拔对比度

`cargo test -p shared-ui-logic contrast_report -- --ignored --nocapture` prints, per altitude, the lowest WCAG ratio of each text role over the pane, raised pane and float surfaces, composited over every one of the four gradient stops, for all three translucencies with and without backdrop blur (36 composites per role). The test `surfaces_reach_contrast_for_every_altitude_translucency_and_backdrop` fails the build below 4.5 : 1 for body text, 3 : 1 for secondary text and the accent, and 4.5 : 1 for text on the accent.

`cargo test -p shared-ui-logic contrast_report -- --ignored --nocapture` 按海拔输出各文字角色的最低 WCAG 对比度：覆盖面板、抬升面板与浮层三种表面，分别合成在四个渐变色点上，三档透明度、有无背景模糊全部计入（每个角色 36 种合成）。守卫测试在正文低于 4.5 : 1、次要文字与强调色低于 3 : 1、强调色上文字低于 4.5 : 1 时失败。

| Altitude / 海拔 | Body / 正文 | Secondary / 次要 | Accent / 强调 |
|---|---:|---:|---:|
| Sunrise | 12.97 | 4.61 | 3.52 |
| Cloud Line | 14.86 | 4.60 | 4.02 |
| Cruising | 11.34 | 4.61 | 3.32 |
| Stratosphere | 7.10 | 4.60 | 4.01 |
| Kármán Line | 11.40 | 4.65 | 4.03 |
| Low Orbit | 12.69 | 4.59 | 4.02 |
| Pleiades | 13.09 | 4.62 | 4.04 |
| Orion Nebula | 13.01 | 4.62 | 4.02 |
| Andromeda | 14.40 | 4.63 | 4.01 |
| Edge of Light | 15.89 | 4.61 | 4.43 |

Secondary text clears 4.5 : 1 on every altitude even though the guard only requires 3 : 1, so captions stay readable at the new 11 px size. / 次要文字在所有海拔上都超过 4.5 : 1（守卫只要求 3 : 1），新 11 px 说明文字仍清晰可读。

> **Superseded / 已更新.** Since Task 3 the guard requires 4.5 : 1 for secondary text (`muted-foreground`) too, and it also checks text on the ground surface, where the sidebar lies flush. The table above is the Task 2 report; the code is the authority (`shared/ui_logic/src/prefs/appearance.rs`). / 第 3 步之后，守卫对次要文字（`muted-foreground`）同样要求 4.5 : 1，并且也检查侧栏贴底所在的海拔底表面。上表是第 2 步时的报告，以代码 `shared/ui_logic/src/prefs/appearance.rs` 为准。

## Task 3: grounds and optical panes / 第 3 步：海拔底与光学面板

The Shell root paints the altitude gradient; the left column and the main column are `PaneFrame column` panes (translucent `--pane`, 24 px backdrop blur unless Solid or Linux, 1 px `--edge` top highlight) with 8 px gaps that show the ground. `interfaces/panel/theme.json` declares the Panel's own tokens so classes and `token()` type-check and the first frame already shows Cloud Line / Andromeda; `tests::theme_file_matches_the_default_appearance` (`interfaces/panel/src/lib.rs`) fails when the file drifts from `theme_tokens`. The host title bar now takes one colour, the top of the ground (`aleph.windowTop { ground }`).

Shell 根视图铺海拔渐变；左栏和主栏是 `PaneFrame column` 光学面板（半透明 `--pane`，除 Solid 与 Linux 外 24 px 背景模糊，顶部 1 px `--edge` 高光），8 px 间隙露出海拔底。`interfaces/panel/theme.json` 声明 Panel 自有令牌，使类名与 `token()` 通过类型检查，首帧即为 Cloud Line / Andromeda；文件与 `theme_tokens` 不一致时 `tests::theme_file_matches_the_default_appearance` 失败。宿主标题栏只接收海拔底的顶部颜色。

Screenshots: real macOS window via `nsh run --target macos` plus `nsh test --attach` switching only the app's colour scheme (no Gateway, so the main pane shows the disconnected state). / 截图：`nsh run --target macos` 的真实窗口，`nsh test --attach` 仅切换该应用的深浅（无 Gateway，主栏显示未连接状态）。

| Cloud Line · Frosted | Andromeda · Frosted |
|---|---|
| ![Cloud Line frosted](2026-12-08-nsh-panel-altitude/task3-cloudline-frosted.jpg) | ![Andromeda frosted](2026-12-08-nsh-panel-altitude/task3-andromeda-frosted.jpg) |

Verification / 验证：`nsh check` clean; targeted `nsh test` for the 9 rewritten and 3 new appearance tests pass (the full run before the rewrite: 602 / 611, all 9 failures the retired `mode`/`accent`/`material` axes); `cargo test --lib prefs` (shared_ui_logic) 27 passed; `panel_surface` 2 passed; `node --test web/host.test.mjs` 53 passed; `cargo check --features tsx-panel` (desktop/nsh-shell) clean.

## Task 3b: flush sidebar, floating main pane / 第 3b 步：侧栏贴底，主区浮起

The 8 px gaps around and between the panes took 3.8 % of a 1280 × 800 window. The user chose a flush sidebar standing on the ground and a single floating main pane. Bare altitude stops fail text contrast on seven altitudes (worst: Stratosphere, body text 2.63 : 1 on `#6F96F0`), so `theme_tokens` now emits each `ground-N` as the altitude stop under a veil of the pane colour. `veil_alpha` (`shared/ui_logic/src/prefs/appearance.rs`) picks the lowest alpha that keeps body and secondary text at 4.5 : 1 and the accent at 3 : 1 over all four stops, plus 0x0C headroom, never above the pane's alpha. The contrast guard now checks the ground itself as a surface and requires 4.5 : 1 for secondary text everywhere, which the earlier table already showed.

窗口四周与栏间 8 px 间隙在 1280 × 800 窗口中占 3.8 % 面积。用户选择左栏贴底、主区单独浮起。裸海拔色点上有七个主题的文字对比度不达标（最差 Stratosphere，正文在 `#6F96F0` 上 2.63 : 1），因此 `theme_tokens` 把每个 `ground-N` 输出为海拔色点叠一层面板色垫层的结果。`veil_alpha` 取让正文与次要文字 ≥ 4.5 : 1、强调色 ≥ 3 : 1 的最低不透明度，加 0x0C 余量，且不超过面板本身。对比度守卫把 Ground 本身也作为表面检查，次要文字门槛统一收紧为 4.5 : 1。

The sidebar draws no fill and no backdrop blur (only the smooth gradient is behind it), so a desktop frame now blurs one layer instead of two. The title bar keeps reading `ground-1`, which already includes the veil, so it matches the sidebar's top.

左栏不画底色也不做背景模糊（背后只有平滑渐变），桌面每帧的模糊层从两层减为一层。标题栏仍读 `ground-1`，其中已含垫层，与左栏顶部颜色一致。

`cargo test -p shared-ui-logic contrast_report -- --ignored --nocapture` (lowest ratio over every translucency, backdrop, surface and stop) / 各透明度、模糊、表面与色点中的最低值：

| Altitude / 海拔 | Body / 正文 | Secondary / 次要 | Accent / 强调 | Veil (Frosted) / 垫层 |
|---|---:|---:|---:|---:|
| Sunrise | 13.01 | 4.63 | 3.53 | 64 % |
| Cloud Line | 14.88 | 4.60 | 4.03 | 62 % |
| Cruising | 11.34 | 4.61 | 3.32 | 65 % |
| Stratosphere | 7.13 | 4.62 | 4.03 | 66 % |
| Kármán Line | 11.57 | 4.72 | 4.09 | 56 % |
| Low Orbit | 12.94 | 4.68 | 4.10 | 55 % |
| Pleiades | 13.22 | 4.66 | 4.08 | 52 % |
| Orion Nebula | 13.18 | 4.68 | 4.08 | 54 % |
| Andromeda | 14.38 | 4.62 | 4.00 | 46 % |
| Edge of Light | 15.60 | 4.53 | 4.35 | 17 % |

Holding secondary text to 3 : 1 instead would allow veils of 5–59 % (Cloud Line 10 %), a brighter gradient but 11 px captions as low as 3.0 : 1; rejected for readability. / 若次要文字只要求 3 : 1，垫层可降到 5–59 %（Cloud Line 10 %），渐变更鲜艳，但 11 px 说明文字最低只有 3.0 : 1，因可读性不足未采用。

| Layout at 1024 × 768 / 布局 | Task 3 | Task 3b |
|---|---:|---:|
| Sidebar inset (left, top, bottom) / 左栏外边距 | 8 px | 0 |
| Main pane inset (top, right, bottom) / 主区外边距 | 8 px | 6 px |
| Gap between sidebar and main / 栏间距 | 8 px | 0 |
| Blurred layers per frame / 每帧模糊层 | 2 | 1 |

Test: `App.test.tsx` "the sidebar lies flush on the ground and the main pane floats 6 px off it" measures these frames.

| Cloud Line | Andromeda |
|---|---|
| ![Cloud Line flush](2026-12-08-nsh-panel-altitude/task3b-cloudline.jpg) | ![Andromeda flush](2026-12-08-nsh-panel-altitude/task3b-andromeda.jpg) |

Verification / 验证：full `nsh test .` 612 / 613, the one failure `tests::set_appearance_rejects_unknown_axis` asserted the raw Orion Nebula stop and now compares the whole theme with `theme_tokens`, passing on rerun; `cargo test --lib` shared_ui_logic 397 passed, interfaces/panel 22 passed; `cargo clippy --lib --tests` clean for `appearance.rs`; `just panel-tsx-bundle` built.

## Task 4: type scale and 28 px controls / 第 4 步：字阶与 28 px 控件

The one-step-smaller scale (`interfaces/panel/nsh.json` `tailwind.fontSize`, from Task 1) now meets the controls. `PanelAction` and `panelInputClass` use `min-h-7` on the desktop and keep `min-h-11` under `touchLayout()`; the four hand-written `min-h-8` rows (select items, composer choices, the Discord channel row) follow. `PANEL_HEADING` gains `tracking-tight`, and the Settings overview and pairing headings, which wrote `text-2xl font-bold` by hand, now use it. `DENSITY_CLASSES` already matched the plan (`py-1` / `py-1.5` / `py-2`): a 16 px line plus `py-1.5` is exactly 28 px at the default density, so it is unchanged.

更小一级的字阶（Task 1 写入 `nsh.json`）现在与控件高度对齐：桌面 `PanelAction` 与输入框为 `min-h-7`，触控布局保留 `min-h-11`；四处手写 `min-h-8` 一并改为 28 px。`PANEL_HEADING` 加 `tracking-tight`，设置概览与配对页原先手写的 `text-2xl font-bold` 改用它。密度表已符合计划，默认密度下 16 px 行高加 `py-1.5` 正好 28 px，未改。

| Measure / 度量 | Before / 前 | After / 后 |
|---|---:|---:|
| Desktop `PanelAction` height / 桌面按钮高度 | 32 px | 28 px |
| Touch `PanelAction` height / 触控按钮高度 | 44 px | 44 px |
| Page heading / 页面标题 | 20 px bold, two styles / 两种写法 | 20 px semibold tight, one constant / 一个常量 |
| `min-h-8` outside tests / 测试外 `min-h-8` | 5 | 0 |

### Bug found by the dark screenshot / 深色截图发现的缺陷

Every `<Text>` that names no colour (Settings overview actions, help links, most `PanelAction` labels) drew black, because NSH text colour inherits and nothing above it set one: near-invisible on every dark altitude. Instead of adding `text-foreground` to each text, the Shell root now sets it once, so a text without a colour reads as body text in either scheme and this cannot recur on any page under the Shell. Test: "text without its own colour follows the theme foreground in both schemes" (the help link's resolved colour equals the heading's in dark and light).

所有未指定颜色的 `<Text>`（设置概览的操作、帮助链接、大部分按钮文字）在深色主题下画成黑色，几乎不可见：NSH 文字颜色继承父级，而上层没有设置。修复方式不是逐个补 `text-foreground`，而是在 Shell 根视图设置一次，Shell 下任何页面都不会再出现这类问题。测试比对帮助链接与标题在深浅两种外观下的实际颜色。

`nsh run` 的开发宿主不实现 `aleph.fontScale`（外观页显示「此平台不支持调整字号」），所以「特大」字号只能在打包的 Aleph 应用中截图验收。/ The development host does not implement `aleph.fontScale`, so the Largest size is verified in the packaged app only.

Tests: `App.test.tsx` "panel actions are 28 px tall on the desktop and 44 px under touch layout" (the clear-conversation dialog, macOS 1024 px and web 390 px).

| Settings, Andromeda / 设置（仙女座） | Appearance, Cloud Line / 外观（云线） |
|---|---|
| ![Settings dark](2026-12-08-nsh-panel-altitude/t4-settings-dark.jpg) | ![Appearance light](2026-12-08-nsh-panel-altitude/t4-appearance-light.jpg) |

Verification / 验证：full `nsh test .` 615 / 615 (8 m 54 s), including both new tests.

## Task 5: control kit and style guard / 第 5 步：控件包与样式守卫

The kit lives in `interfaces/panel/ui/` (`index.ts` exports it): `motion.ts` (named springs `snap` 520/40, `glide` 380/34, `settle` 180/24, `springTo`, `staggerDelay`, `springTransition`), `asyncAction.ts` (idle → pending → saved / failed, one run at a time, stale replies dropped), `Button.tsx` (`PanelAction` tones), `Field.tsx` (`PanelInput`, `PanelSelect`, `PanelField`), `Choice.tsx` (`PanelCheck`, `PanelSwitch`, `PanelSegmented`, `PanelSlider`), `Text.tsx` (`PanelHeading`, `PanelMeta`, `PanelEmpty`, `PanelDisclosure`), `Layout.tsx` (`PanelSection`, `PanelRow`, `PanelTabs`, `PanelFloat`, `PanelDialog` …) and `Surface.tsx` (moved from `shell/PanelChrome.tsx`; `PANEL_CARD` and `PANEL_POPOVER` on the altitude tokens, the selected navigation row raised with a 2 px leading bar). `shell/panelLook.tsx`, `shell/SettingsControls.tsx` and `shell/SettingsSelect.tsx` are thin aliases until the page migrations delete them; `shell/SettingsRows.tsx` (five Settings callers) moves with Task 6.

控件包位于 `interfaces/panel/ui/`，由 `index.ts` 统一导出：命名弹簧与交错延迟、单次运行的异步动作状态机、按钮、输入、选择、文字角色、布局与确认对话框，以及从 `shell/PanelChrome.tsx` 迁来的表面层。旧文件 `panelLook.tsx`、`SettingsControls.tsx`、`SettingsSelect.tsx` 暂时只做别名，随页面迁移删除；`SettingsRows.tsx` 随第 6 步（设置页）迁移。

`PanelDialog` puts the keyboard focus on its confirm action as it opens, so Return presses it the platform's way and Tab reaches Cancel; Escape cancels. A first attempt captured `Enter` on the dialog body instead: the focused Cancel button took the key natively (and `captureKeys` names keys in lower case, `"enter"`), so Return cancelled. Focusing the default button removes the interception and keeps a focused multi-line comment's Return as a newline by construction. Focus returning to the trigger is the NSH `Dialog`'s own behaviour; `nsh/test` has no query for the focused view, so it is not asserted here.

`PanelDialog` 打开时把焦点放在确认按钮上：回车按平台方式按下它，Tab 可到达取消，Esc 取消。最初的做法是在对话框正文拦截 Enter，但聚焦的「取消」按钮会先原生接走按键，导致回车变成取消；改为聚焦默认按钮后无需拦截，多行评论框里的回车也自然保持换行。焦点归还触发按钮由 NSH `Dialog` 负责，`nsh/test` 没有查询焦点的接口，此处不做断言。

The style guard (`interfaces/panel/tests/style_guard.rs`) counts hand-written styles in `App.tsx`, `shell/` and `modules/` and requires each `(rule, file)` count to equal `tests/style_allowlist.txt`: new hand styling fails, and a migration that forgets to lower the list fails too. Teams' task confirmation is the first page moved (`legacy-constant modules/Teams.tsx` 7 → 0).

样式守卫统计页面中的手写样式，并要求每个「规则 + 文件」的计数与允许清单完全相等：新增手写样式会失败，迁移后忘记下调清单也会失败。团队页任务确认是第一个迁移的页面。

| Guard rule / 守卫规则 | Files / 文件 | Matches at kit commit / 本次提交计数 |
|---|---:|---:|
| `legacy-constant` | 80 | 603 |
| `bordered-box` | 57 | 119 |
| `raw-button-style` | 16 | 24 |
| `arbitrary-text` | 1 | 1 |
| `spring-literal` | 0 | 0 |

`qa/panel_altitude/metrics.sh` counts the whole Panel, kit included, so `spring_literals` 12 and `bordered_boxes` 128 now include the kit's own definitions; the page-level guard is the measure for migration. / `metrics.sh` 统计整个 Panel（含控件包），因此 `spring_literals` 与 `bordered_boxes` 包含控件包自身的定义；迁移进度以页面级守卫为准。

| Metric / 指标 | Baseline / 基线 | Task 5 |
|---|---:|---:|
| `legacy_constant_refs` | 282 | 279 |
| `bordered_boxes` (kit included / 含控件包) | 126 | 128 |
| `spring_literals` (kit included / 含控件包) | 2 | 12 |
| `nsh_tests` | 537 | 549 |

Tests: `ui/motion.test.ts` (3), `ui/asyncAction.test.ts` (4), `App.test.tsx` "dialog footer: Escape cancels, Enter confirms once, and Enter in a comment types a newline".

Verification / 验证：`just panel-tsx-test` — `nsh test` 624 passed, 0 failed (the one skip is the `#[ignore]` `print_allowlist` helper), `nsh check` clean, `node --test` 53 / 53; `cargo test -p aleph-panel-ui` all pass.

## Task 6: shell, side columns and Settings on the kit / 第 6 步：外壳、左右栏与设置迁到控件包

Settings → Appearance is rebuilt around the altitude themes: a live preview (a small window on the current ground with a pane, a field and both action tones), the scheme as a segmented choice, and the three light and seven dark altitudes as swatch cards showing each gradient's four stops, its name and its height (`ui/Choice.tsx` `PanelCardChoice`). The plan asked for a 0–2 slider for translucency; it is a segmented choice instead, because three named values read better as words than as positions on a track. The plan also asked to delete `shell/ThemePicker.tsx`; it stays, rewritten as the sidebars' quick scheme switch on the kit (`PanelAction` icon + `PanelPopover` + `PanelSegmented`), since both sidebars use it.

外观页围绕海拔主题重建：实时预览（在当前海拔底上放一个小窗，含面板、输入框和两种按钮色调）、深浅用分段选择、三个浅色与七个深色海拔用色卡展示四个色点、名称和海拔。计划中透明度原为 0–2 滑杆，改为分段选择：三个有名字的取值用文字比用滑杆位置更易读。计划还要求删除 `ThemePicker.tsx`；两个侧栏都用到它，因此保留并改写为基于控件包的快捷深浅切换。

Kit additions / 控件包新增：
- `PanelAction` `icon`: a square 28 px (44 px touch) target for one glyph. / 图标按钮：28 px 正方形（触控 44 px）。
- `PanelPopover`: grows out of its trigger on the `glide` spring and returns focus to the trigger after Escape. It has no exit fade: a menu that fades out after a choice covers the result it just produced. / 弹出层从触发点按 `glide` 弹簧展开，Esc 后焦点回到触发点；不做退出淡出，避免淡出中的菜单遮住刚产生的结果。
- `PanelSlider` `commit`: previews on every step, stores where the drag ends (typing speed). / 拖动时实时预览，松手时保存。
- `PanelSwitch` `hint` and `bare` (the row shows the title; the switch keeps it as its label). / 开关支持无障碍提示与无文字形态。
- `PanelKey`: a keycap for shortcuts, its bottom edge one hair heavier so it reads as raised. / 快捷键键帽，底边加厚一像素以呈现凸起感。
- `PANEL_PANE_SURFACE` exported for the preview's pane. / 导出浮起面板表面供预览使用。

Migrated / 已迁移：`ChatSidebar`、`Sidebar`、`ThemePicker`、`Settings`（back action, page title, typing speed）、`SettingsOverview`（a readiness checklist: status dot, state, "Set up ›"）、`SettingsAppearance`、`ShortcutEditor`、`LayoutEditor`（↑ ↓ icon actions, Show/Hide）、`ListFilter`（every list filter now uses the kit field; Sessions' own filled variant removed）、`SettingsRows`（its section, row, badge, empty state, retry and capability switch now come from the kit, which restyles its 25 Settings callers at once）、`PanelRightWorkspace`、`MoreDrawer`。

| Guard rule / 守卫规则 | Task 5 files / matches | Task 6 files / matches |
|---|---:|---:|
| `legacy-constant` | 80 / 603 | 71 / 561 |
| `bordered-box` | 57 / 119 | 51 / 108 |
| `raw-button-style` | 16 / 24 | 16 / 24 |
| `arbitrary-text` | 1 / 1 | 1 / 1 |

| Metric / 指标 | Baseline / 基线 | Task 5 | Task 6 |
|---|---:|---:|---:|
| `legacy_constant_refs` | 282 | 279 | 262 |
| `bordered_boxes` (kit included / 含控件包) | 126 | 128 | 119 |
| `tsx_lines` | — | 38968 | 39066 |
| `nsh_tests` | 537 | 549 | 550 |

New test: "appearance offers three light and seven dark altitude cards, and a chosen card repaints the ground" (asserts the `aleph.windowTop` host call changes when Orion Nebula is chosen and `appearance.dark` is stored). The theme quick-toggle test now presses the scheme ids (`Panel theme system|light|dark`).

Verification / 验证：`just panel-tsx-test` — `nsh test` 625 passed, 0 failed, 1 skipped (`print_allowlist`); `cargo test -p aleph-panel-ui --test style_guard` passes with the lowered allowlist.

### Screenshot review / 截图复查

Real macOS window (`nsh run --target macos`, driven by a temporary `nsh test --attach` script, no Gateway), Appearance in Sunrise and Edge of Light, and the Settings overview. The review found three faults, fixed in the follow-up commit: the seventh dark card wrapped onto a row of its own (cards 112 → 96 px wide, swatch 48 → 40 px tall, so all seven fit one row at the default width); the preview window left an empty band under its actions (176 → 144 px); the sidebar's connection state was a size larger than the row beneath it (now 12 px text and a 6 px dot, as in the chat sidebar).

用真实 macOS 窗口截图复查外观页（日出与光之边缘）和设置概览，发现并修复三处问题：第七张深色卡片单独折行（卡片宽度 112 → 96 px，色带高 48 → 40 px，默认宽度下七张一行）；预览窗按钮下方留白（176 → 144 px）；侧栏连接状态比下方行大一号（改为 12 px 文字、6 px 圆点，与聊天侧栏一致）。

## Task 7: choreography and the 512K vial / 第 7 步：编舞与 512K 小瓶

**Vial / 小瓶.** `vialLevel` no longer caps at 1, so a conversation past its window shows as overflow instead of a full glass that hides it. `vialState` names five bands, and each band draws differently, not only in another colour: `unknown` dashed outline, `empty` solid outline, `normal` primary liquid, `warning` (≥ 80 %) liquid mixed 70 % towards `destructive`, `overflow` (> 100 %) full glass, destructive outline, a drop at the neck and a `>100%` mark on the trigger. Quarter ticks on the wall give a scale. The liquid now rises and falls on the `settle` spring (180/24) while the surface sloshes; a change mid-motion retargets from the shown level and keeps its velocity, and the two-second cap still holds. The accessible description names the band (`— near limit` / `— 接近上限`, `— over window` / `— 超出窗口`), and the detail shows `214K / 512K` as `PanelMeta numeric`.

`vialLevel` 不再截断到 1，超出窗口显示为溢出。五个区间各有不同画法而不只是换色。液面在 `settle` 弹簧上升降并晃动，中途改变时从当前液面和速度继续，两秒上限保留。无障碍描述说出所处区间，详情以等宽数字显示 `214K / 512K`。

Deviations from the plan, as my call / 与计划不同之处（我的判断）: the liquid stays `primary-foreground → primary` and the outline `muted-foreground`, not `ground-2 → ground-4` and `edge`. The ground stops are the pane's own background under the veil, and `edge` is white at 14 % in dark altitudes, so both would make the liquid and glass nearly vanish against the pane (figure–ground).
液体仍用 `primary`、轮廓用 `muted-foreground`：海拔底色就是面板背景，`edge` 在深色主题只有 14% 白，用它们会让小瓶与面板融为一体。

**Choreography / 编舞.** The `PanelTabs` indicator (snap) and `PanelFloat` (glide) were already in place. New: `PanelPopover` grows from the corner nearest its trigger (`growOrigin`: placement + align → `origin-*`); a confirmed session delete removes the row at once and `springNextLayout("glide")` (NSH `LayoutAnimation.configureNext` with physical spring phases) slides the neighbours up and fades the row, while the Gateway reload only reconciles. No handler waits for a motion. Removal stagger was dropped: one commit takes one delete phase, and a single row needs none.
新增：弹出层从触发器一侧长出；会话删除确认后立即移除该行，邻行在 glide 弹簧上补位，被删行淡出，之后的刷新只做对账。没有任何输入等待动画。

**Fixes found on the way / 顺带修复.**
- `PanelTabs` passed `!placed` as `springTo`'s `reduced` argument, overriding the system setting: the indicator sprang under reduced motion. Redesigned rather than patched: `springTo(value, target, name, { jump?, reduced? })` always honours reduced motion, `jump` is the separate "land at once" request, and `reduced` is a test seam only. Test: *a jump lands at once, and a placement that travels still honours reduced motion*.
  `PanelTabs` 把首次放置标志当作 `reduced` 传入，覆盖了系统的减弱动态设置。改为重新设计 `springTo` 的参数，减弱动态始终生效。
- The style guard's `spring-literal` rule matched the words `stiffness`/`damping`, flagging code that reads the named `SPRINGS`. It now matches hand-tuned numbers only (`stiffness: 300`); allowlist unchanged (0 entries).
  样式守卫只拦截手写数值的弹簧参数，读取具名弹簧不再误报。

**Frame intervals / 帧间隔.** Release macOS bench (`nsh run --target macos --release --fps`, Mac mini M4, 60 Hz) drove the real `ui/` kit from `requestAnimationFrame`: every 36 frames it switched a `PanelTabs` tab, toggled a `PanelPopover`, or removed a row from a 41-row list under `springNextLayout`, recording the 30 frame gaps after each action, 40 rounds. The baseline ran the same actions with every motion forced to jump.
在 release 模式下用真实控件包驱动：每 36 帧切换页签、开关弹出层或删除一行，记录每次动作后 30 帧的间隔，共 40 轮；基线为所有动效直接跳到终点。

| Action / 动作 | Motion / 动效 | Frames / 帧 | Median / 中位 | p95 | p99 | Max / 最大 |
|---|---|---:|---:|---:|---:|---:|
| Tab switch / 切换页签 | springs / 弹簧 | 1170 | 16.66 ms | 16.73 ms | 16.75 ms | 17.84 ms |
| Tab switch / 切换页签 | jump / 跳变 | 1170 | 16.67 ms | 16.70 ms | 16.72 ms | 16.98 ms |
| Popover open/close / 弹出层 | springs / 弹簧 | 1200 | 16.66 ms | 16.74 ms | 17.28 ms | 20.12 ms |
| Popover open/close / 弹出层 | jump / 跳变 | 1200 | 16.67 ms | 16.71 ms | 16.74 ms | 16.89 ms |
| Row removal / 删除一行 | springs / 弹簧 | 1200 | 16.66 ms | 16.82 ms | 16.86 ms | 16.92 ms |
| Row removal / 删除一行 | jump / 跳变 | 1200 | 16.67 ms | 16.71 ms | 16.74 ms | 17.31 ms |

All p99 values are within the plan's budget (≤ 25 ms, 1.5 × the refresh period); springs cost at most 0.54 ms at p99 (popover).
所有 p99 均在 25 ms 预算内，弹簧最多增加 0.54 ms（弹出层）。

## Task 7.5: interaction state / 第 7.5 步：交互状态

| Principle / 原则 | Before / 之前 | After / 之后 | Test / 测试 |
|---|---|---|---|
| Hysteresis, Fitts / 滞回、菲茨 | Workspace width kept any dragged pixel; returning to the default meant pixel hunting | `snapWidth(size, rest)`: a drag ending within 12 px of 400 px lands on the default and stores `null` (follows future defaults) | `workspace width snaps to its default within 12 px and lets go beyond` |
| Optimistic update, eventual consistency / 乐观更新、最终一致 | A capability switch stayed on the old value until the Gateway answered | `PanelSwitch` / `PanelCheck` show the pressed value while the returned promise is in flight, then fall back to the owner's `checked`; a generation counter keeps a late answer from undoing a newer press | `a capability switch shows its new value at once and rolls back when the write is refused` |
| Mode error / 模式错误 | `PanelDialog` focused Confirm, so Enter performed a danger action | A `danger` confirm never holds the default focus; Cancel does | `a danger dialog focuses Cancel, so Enter keeps the current state` |
| Scroll restoration / 滚动位置恢复 | Settings sidebar and pages reopened at the top after a module switch | `PanelScroll restoreKey` keeps each page's offset for the life of the Panel (`settings-sidebar`, `settings:<section>`) | `a settings page keeps its scroll offset across a module switch` |

Found on the way / 顺带发现: the Plugins page still drew its enable switch with a raw `nsh/base` `Switch`, so the optimistic update could not reach it. It now uses `PanelSwitch` (new `caption` prop for the visible `Enabled` beside a named item); the style guard ratchet lowered `bordered-box shell/GatewayPlugins.tsx` from 3 to 2.
插件页的启用开关仍是原生 `Switch`，乐观更新无法生效；已迁到 `PanelSwitch`，样式守卫的允许数随之从 3 降到 2。

The test of the optimistic switch waits for the rollback instead of asserting it beside the refusal: the refusal is reported first, and the switch returns once the owner has re-read (eventual consistency, not a race to hide).
乐观开关的测试等待回滚而不是与拒绝消息同时断言：先报告拒绝，所有者重新读取后开关才回到原值。

Full suite: 635 tests, 632 passed, 1 skipped, 2 failed, both from the run's timing, not the code: the style guard ran before the allowlist ratchet was saved (passes alone), and `Voice can show captions for the owned turn and clears them when hidden` hit its 30 s limit under suite load (5.5 s alone, 3/3 passes, and also passes with this step's changes stashed).
全量 635 项：632 通过、1 跳过、2 失败，均与代码无关：样式守卫在允许数下调保存前运行；Voice 字幕测试在全量负载下超时，单独运行 3/3 通过，回退本步改动后同样通过。

## Task 8: every page on the kit / 第 8 步：全部页面迁到控件包

Pages moved in parallel worktrees, each merged back into `claude/nsh-panel-altitude`: chat (`8a`), Sessions, Agents and Memory (`8bc`), Teams and Projects (`8de`), Gateway settings (`8f1`–`8f4`), and the remaining pages with the last shims (`9a`). The last five bordered boxes were then moved by hand: Memory Nebula's galaxy overlays use `panelCard("floating")`, the session row uses the new `rowSurface(selected)` (also behind `NavigationRow`), and the avatar ring keeps a reasoned exemption.

页面在独立 worktree 中并行迁移后合回本分支：聊天、会话/Agent/记忆、团队/项目、Gateway 设置四组，以及其余页面和最后的兼容层。最后五处边框盒手工迁移：记忆星云浮层改用 `panelCard("floating")`，会话行改用新的 `rowSurface(selected)`（`NavigationRow` 也用它），头像描边保留带理由的豁免。

The style guard (`interfaces/panel/tests/style_guard.rs`) now has no allowlist file. Any match fails with `path:line: rule: source line` unless the line above carries `// style-guard-exempt <rule>: <why>` with a reason of at least 12 characters. Two exemptions remain: the appearance preview's miniature window frame (`interfaces/panel/shell/SettingsAppearance.tsx:119`) and the overlapping-avatar ring (`interfaces/panel/modules/Sessions.tsx:356`). A probe page containing `rounded border p-2` failed the guard as expected.

样式守卫不再有允许清单文件：任何命中都以 `路径:行: 规则: 源码` 失败，除非上一行写明带理由的豁免。现仅两处豁免：外观预览的微缩窗口边框、重叠头像描边。用含 `rounded border p-2` 的探针页验证守卫确实失败。

Removed files / 删除的文件: `shell/panelLook.tsx`, `shell/SettingsControls.tsx`, `shell/SettingsSelect.tsx`, `shell/PanelChrome.tsx`; `shell/SettingsRows.tsx` became `shell/CapabilityPresentation.tsx`. `shell/ThemePicker.tsx` stays, against the plan: it is the sidebar's quick light/dark switch (`shell/Sidebar.tsx`, `shell/ChatSidebar.tsx`).
`ThemePicker.tsx` 与计划不同而保留：它是侧栏的浅/深快速切换。

## Task 9: final measurements / 第 9 步：最终测量

Candidate commit `9ac448c600`, same machine and scripts as the baseline. The base is an ancestor with no `main` merges in between.

候选提交 `9ac448c600`，机器和脚本与基线相同；两者之间没有合入 `main`。

| Metric / 指标 | Base / 基线 | Final / 最终 | Change / 变化 |
|---|---:|---:|---|
| Page violations of the style guard / 页面样式违规 | allowlist of 82 entries | 0, no allowlist / 0，无清单 | guard fails on any new one / 新增即失败 |
| `bordered_boxes` | 126 | 16 | −110; remaining are the kit's own surfaces and 2 exemptions / 余下为控件包自身与 2 处豁免 |
| `legacy_constant_refs` | 282 | 28 | −254; remaining are the kit's internal definitions / 余下为控件包内部定义 |
| `spring_literals` | 2 (inline) | 20 | all in the kit's named `SPRINGS` (snap 520/40, glide 380/34, settle 180/24); 0 in pages / 全在具名弹簧中，页面为 0 |
| Bare `<Text>` with inherited size / 未指定字号的 `<Text>` | 698 | 80 | −618 |
| `text_class_literals` | 488 | 735 | +247, see below / 见下 |
| `tsx_lines` | 38,529 | 38,963 | +434 (+1.1 %) |
| `nsh_tests` | 537 | 559 | +22 |
| `node_tests` | 71 | 71 | 0 |
| `web_js_bytes` | 1,716,089 | 1,674,866 | −41,223 (−2.4 %) |
| `app.js` raw · gzip | 1,197,625 · 320,461 | 1,156,456 · 317,401 | −41,169 · −3,060 |

`text_class_literals` rose because the 618 bare `<Text>` elements that inherited NSH's 14 px default now name their size; together the two counts went from 1,186 to 815 size decisions, all on the compact scale. Class counts / 字号类分布: base `sm` 304, `xs` 131, `lg` 36, `xl` 8, `base` 5, `2xl` 4; final `sm` 481, `xs` 194, `lg` 31, `base` 13, `xl` 7, `2xs` 6, `2xl` 3.

`text_class_literals` 上升，是因为 618 个原本继承 NSH 默认 14 px 的 `<Text>` 现在都显式指定字号；两项合计的字号决定从 1,186 降到 815，全部落在紧凑字阶上。

Code movement `cc59ab52a6..9ac448c600` (production TS/TSX) / 代码变化:

| Area / 区域 | Added / 新增 | Removed / 删除 | Net / 净变化 |
|---|---:|---:|---:|
| Control kit `interfaces/panel/ui/` / 控件包 | 1,030 | 0 | +1,030 |
| Pages and shell / 页面与外壳 | 3,529 | 4,125 | −596 |
| Rust (`shared/ui_logic`, panel `src`/`tests`, `desktop`) | 1,137 | 511 | +626 |
| TS tests / TS 测试 | 418 | 51 | +367 |

The Rust growth is the altitude palette, veil solver and contrast tests in `shared/ui_logic/src/prefs/appearance.rs`, the preference model (`prefs/mod.rs`, `interfaces/panel/src/lib.rs`) and the style guard; the kit replaced five deleted shell files and 596 net page lines.
Rust 增量为海拔色板、垫层求解与对比度测试以及样式守卫；控件包取代了五个被删的外壳文件和 596 行页面代码。

**Web package / Web 包.** `scripts/nsh_web_package.sh` could not run offline: the generated workspace resolved `nsh-dev 0.8.1`, which requires `nsh-core ^0.8.1`, while the installed NSH is 0.8.0. Pinning `cargo update --offline -p nsh-dev --precise 0.8.0` in `interfaces/panel/.nsh/rust` and packaging with `CARGO_NET_OFFLINE=true` produced the numbers above; gzip uses the default level, as the baseline's level was not recorded.
脚本离线时会解析到需要 `nsh-core ^0.8.1` 的 `nsh-dev 0.8.1`，而本机 NSH 为 0.8.0；离线锁定 0.8.0 后打包得到上表数字。

**Context opening / 上下文展开** (`qa/panel_altitude/context_opening.sh`, 30 samples × 3):

| Run / 轮次 | Median / 中位 | p95 | Min / 最小 | Max / 最大 |
|---|---:|---:|---:|---:|
| Base / 基线 (3 runs / 3 轮) | 584.07 ms | — | 583.97 ms | 675.41 ms |
| 1 | 600.77 ms | 601.00 ms | 600.66 ms | 611.14 ms |
| 2 | 600.76 ms | 620.85 ms | 600.70 ms | 679.78 ms |
| 3 | 600.78 ms | 600.91 ms | 600.72 ms | 600.93 ms |

The +16.7 ms is one 60 Hz frame of settle time on the kit's `glide` spring, which replaced the old overlay spring (420/35). As at baseline, the breakdown is visible when the press returns; only the motion's settle moved, and the p95 spread narrowed.
增加的 16.7 ms 是控件包 `glide` 弹簧多出的一帧停稳时间。与基线相同，按下返回时分项已可见，只有停稳时间变化，p95 离散度更小。

**Frame intervals / 帧间隔** on the final kit (bench of Task 7, re-run with the merged `ui/`):

| Action / 动作 | Motion / 动效 | Frames / 帧 | Median / 中位 | p95 | p99 | Max / 最大 |
|---|---|---:|---:|---:|---:|---:|
| Tab switch / 切换页签 | springs / 弹簧 | 1170 | 16.67 ms | 16.72 ms | 16.74 ms | 16.79 ms |
| Tab switch / 切换页签 | jump / 跳变 | 1170 | 16.67 ms | 16.72 ms | 16.74 ms | 16.82 ms |
| Popover / 弹出层 | springs / 弹簧 | 1200 | 16.67 ms | 16.74 ms | 17.16 ms | 17.37 ms |
| Popover / 弹出层 | jump / 跳变 | 1200 | 16.66 ms | 16.73 ms | 17.18 ms | 17.66 ms |
| Row removal / 删除一行 | springs / 弹簧 | 1200 | 16.67 ms | 16.79 ms | 16.87 ms | 16.95 ms |
| Row removal / 删除一行 | jump / 跳变 | 1200 | 16.67 ms | 16.72 ms | 16.76 ms | 20.09 ms |

Springs and jumps are now indistinguishable at p99 (largest difference 0.11 ms), within the 25 ms budget with 8 ms to spare.
弹簧与跳变在 p99 上已无法区分（最大差 0.11 ms），距 25 ms 预算尚余 8 ms。

**Contrast / 对比度.** `cargo test -p shared-ui-logic contrast_report -- --ignored` reproduces the Task 3b table unchanged: every altitude keeps body ≥ 7.13:1, secondary ≥ 4.53:1 and accent ≥ 3.32:1.
对比度报告与第 3b 步一致：所有海拔正文 ≥ 7.13:1、次要 ≥ 4.53:1、强调 ≥ 3.32:1。

**Tests / 测试.** `just panel-tsx-test`: `nsh test` 635 passed, 0 failed; `nsh check` clean; `node --test` 53/53.
全量 635 项全部通过，类型检查无误，Node 测试 53/53。

The tables' `nsh_tests` (559) and `node_tests` (71) are static counts from `qa/panel_altitude/metrics.sh`: lines in test sources that start a `test(` / `it(` call. The runner's 635 is larger because loops and helpers declare more cases than lines; `just panel-tsx-test` runs `node --test` on `web/host.test.mjs` alone (53), while the static count covers every `*.test.mjs`. Compare each measure only with itself. / 表中 `nsh_tests`（559）和 `node_tests`（71）是 `qa/panel_altitude/metrics.sh` 的静态计数，统计测试源码中以 `test(` / `it(` 开头的行。运行器报告的 635 更多，因为循环和辅助函数会声明多个用例；`just panel-tsx-test` 的 `node --test` 只运行 `web/host.test.mjs`（53 项），而静态计数覆盖所有 `*.test.mjs`。两种口径只能各自前后比较。

**Screenshots / 截图.** Real macOS window, Settings → Appearance in Sunrise and Edge of Light:

![Appearance, Sunrise](2026-12-08-nsh-panel-altitude/t9-appearance-sunrise.jpg)
![Appearance, Edge of Light](2026-12-08-nsh-panel-altitude/t9-appearance-edge.jpg)
