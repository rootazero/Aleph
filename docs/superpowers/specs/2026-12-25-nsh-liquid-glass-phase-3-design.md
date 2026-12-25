# NSH Liquid Glass 第三阶段设计

2026-12-25 · 基线 `72a33c1647` · 已选路线 A，完整设计待确认。

## 产品目标

另一位 NSH 开发者复制组件与示例即可构建，能亲自滚动文字和彩色图案，看到它们穿过固定控件时变形、扩散、透色。按钮可以按、键盘可以操作、输入可持续，内容仍然易读。Aleph 的实际工作台和这个示例共用实现。macOS 原生效果是视觉基准，Windows、Linux、Android 分别以本机画面和操作记录验收。

延续[首轮](2026-12-25-nsh-liquid-glass-design.md)的六个独立工具、[二期](2026-12-25-nsh-liquid-glass-phase-2-design.md)的整栏玻璃和[同位语音与内凹发送箭头](2026-12-25-nsh-composer-action-design.md)。玻璃服务于导航、浮动操作与弹窗。正文、表格、代码块继续使用可读的内容表面。保留系统对话框和平台输入服务。此次不另建仓库、不发布、不扩展主题库、不新建完整 Android 产品宿主、不新增 iOS 产品接入，不改变 Rust Core 的业务和授权边界。

## 已选路线与取舍

| 路线 | 画面与交互 | 成本与边界 |
| --- | --- | --- |
| A · 统一组件，分平台呈现，用户已选 | 自有 NSH 组件负责形状、层次、状态和交互。苹果使用系统材质，Android 优先验证 NSH 内置实现。Windows 与 Linux 共用自研 WGSL 光学算法 | 保留苹果平台原生反馈。各端的可用能力、颜色和合成成本需要独立验证，尤其是弹出层和软件渲染 |
| B · 所有平台使用同一个自绘算法 | 光学参数控制最集中，控件仍可保留 NSH 输入行为 | 苹果也要重新实现系统高光、按压和辅助功能适配。四端都需付出采样和维护成本，现有实测基准无法直接复用 |
| C · 仅用现有内置材质 | 跟随系统和 NSH 已支持的能力，缺失时普通模糊或实色 | 维护成本最低。Windows、Linux 缺少所需控件级折射，仅作为能力不足时的回退 |

路线 A 的本期交付必须包含 Windows 和 Linux 的真实折射实现及两端实机取证、Android 独立示例的有效材质与旧版回退取证、macOS 的基准回归。桌面同时验证独立示例与产品。若有平台只能回退或缺少设备，保留其他平台成果并明确报告该项未完成。禁止把只做 macOS 或只接通调用当作第三阶段完成。

三条路线均无需增加前端运行时。苹果未来的 iOS 接入也遵循 A，现阶段保留 iOS 与 Web 的现状。NSH 0.11.0 所查平台包标注 Apache-2.0。参考 [Liquid Glass Design](https://liquidglassdesign.com/) 的层次和 [bilalgursen/liquid-glass](https://github.com/bilalgursen/liquid-glass) 的按压、性能对照思路，后者采用 MIT、React 和 WebGL2。独立实现，不复制第三方源码、品牌或资源。其他交互库仅用于对照操作体验。

## 用户可见的外观选择

**建议，待用户确认。** 设置页以「标准 / 液态玻璃」表达两种外观。NSH 的 `nsh/base.Button` 提供按压、禁用、焦点与读屏语义，颜色、尺寸和内容交给应用。标准档仍是 Aleph 的共享 Panel，不能承诺逐一换成 AppKit、WinUI 或 GTK 的默认控件。苹果系统控件本身也可能带玻璃。

```text
外观       [ 标准 ]  [ 液态玻璃 ✓ ]
玻璃效果   [ 磨砂 ✓ ]  [ 通透 ]
```

建议复用现有 `Appearance.translucency` 三个值，沿用设置页已有的保存时机，不新增 Rust 字段和存储键。打开时从 `solid` 显示标准并收起子选项，从 `frosted` 或 `clear` 显示液态玻璃并分别选中磨砂或通透。选标准将当前偏好设为 `solid`。设置页用一个随页面销毁的局部值记住本页最近一次玻璃子选项，初值取当前玻璃档，原为 `solid` 时取磨砂。切回玻璃使用该局部值，更新子选项时同步更新现有偏好。保存标准并重新打开后，再选玻璃从磨砂开始。旧偏好按原值读取，主题、字体、密度、圆角、草稿和焦点不重置。按现有 Rust 偏好规则处理缺失值与旧字段。独立示例直接展示三档。未接入的宿主保留原有设置，不能可靠呈现玻璃时不把回退显示为当前已生效的玻璃。

磨砂与通透延续结构底色差异。macOS 两档的文字控件都沿用常规玻璃，避免把 `clear` 偏好机械映射为低对比材质。减少动态效果保留静态材质，去掉放大、跟随和动效。禁用含父工具栏继承，禁用态不触发操作或互动材质。能读取系统减少透明度或高对比偏好时优先保障可读性，读不到的能力明确列为未验证。

## 组件与产品边界

- [组件包](../../../packages/nsh-liquid-glass/index.tsx) 保留 `GlassSurface`、`GlassGroup`、`GlassButton`、`glassStyle` 的调用方式，生产入口仅依赖 `nsh`、`nsh/base` 和包内代码。材质选择以用户偏好、已验证的平台能力、表面种类和交互状态为输入。将实际可画的材质与用户偏好分开，回退不改持久化值。组件不读 Aleph 状态、品牌、翻译或业务布局，示例可使用宿主及测试入口。
- `glassStyle` 继续只返回样式。NSH 的 `<Shader>` 是视图，不能用一段样式替代。优先在原有组件内部使用背景填充，保留原有 Button 或输入节点的引用、事件、辅助功能与焦点。材质切换不得重建编辑器或截获点击。圆角和实际尺寸共用布局数据，组内普通按钮共享一层。只有真实调用方需要且示例能验证时才扩充公开契约。
- [Panel 适配层](../../../interfaces/panel/ui/Glass.tsx) 保留 `desktopGlass()` 的桌面表面范围和 `chatGlass()` 的浮动聊天范围。`paneBackdrop()` 只表达普通模糊。Linux 在 [prefs.ts](../../../interfaces/panel/shell/prefs.ts) 上普通模糊为关，不能据此永久关闭有效的着色器，也不能把全局普通模糊谎报为可用。区分「当前布局允许浮动控件」和「当前实际材质」，实色和回退时保留已有行为。
- [导航与弹窗](../../../interfaces/panel/ui/Surface.tsx) 由容器绘制，列表行只有边缘、选中、焦点与悬浮色。选中 A、悬浮 B，同时保持 A 可辨认。`PanelSelect`、`PanelDatePicker` 和 `PanelPopover` 的 `popupStyle` 只承载样式。先找现有内容插槽或可放置背景的容器，不能丢弃原弹层的定位、边界翻转、裁剪、焦点或退出行为。独立合成层取不到背后画面时保留清晰底色，单列差距。若必须增加宿主能力，先提交失败证据和影响供确认。
- [聊天工作台](../../../interfaces/panel/modules/Chat.tsx) 在已有浮动布局中保留左右折叠反馈一致、右侧通知与折叠共用底板、输入框及六个独立操作，不恢复像素伙伴。Windows/Linux 对齐浮动桌面场景时单独验证此前只认 macOS 的 `sharedAction`，保持其他布局现状。语音和发送共用 36 点位置，覆盖空框、输入、纯空白、附件、清空、正在运行时停止、发送恢复和输入法组合。顶部提问按来源键定位，底部只有一枚向下箭头，保留未读数、快捷键与读屏。Rust Core 继续负责业务状态和授权。

## 按平台验证材质

先用同一条有文字的彩带横穿一块圆角表面，再增加面板、六个独立按钮与真实弹窗。保留同位置实色对照。用相同坐标比较裸背景、中心和边缘随滚动的像素变化，检查边缘相对裸背景的位移、中心透色及文字扩散、圆角外无泄漏、高光方向和停止后的稳定性。静态底图、仅透明叠色、只模糊前景和循环截图均不算通过。测试中必须能区分「材质请求已发出」「确有动态折射」「已回退」。

| 平台 | 首选路径 | 必须证实的边界 |
| --- | --- | --- |
| macOS | 按 NSH `visual.rs` 的顺序，显式 macOS 背景优先，其次 `NSGlassEffectView`，再到普通模糊。目标表面避免冲突的显式背景，保留旧版模糊回退 | 26 起常规、27 起互动。检查同一表面只绘一次，保留按钮焦点、禁用和减少动态效果 |
| Android | NSH `encode.rs`、`Glass.java`、`Effects.java` 已有材质编码和 Android 13 起的 `RuntimeShader`、`RenderEffect`。使用独立示例的移动挂载入口，桌面 `Window` 单独隔离 | 核对实际 SDK/NDK 与打包路径。API 33 以上硬件加速验证常规与互动，API 32 以下及不可用时验证可读回退。覆盖密度、横竖屏、系统栏、软键盘、触摸、返回、后台恢复。示例 APK 和 Aleph 产品接入分开报告 |
| Windows | [NSH 着色器](../../../vendor/nsh-platform-windows/src/shader.rs) 在绘制控件前从窗口目标读取区域，核对 `take_backdrop`、`backdrop_areas` 与实际重绘 | 缩放、局部重绘、重复采样、独立弹层和读回耗时。Mica、Acrylic 只能作为窗口材质参考 |
| Linux | GTK 普通 [backdropFilter 未绘制](../../../vendor/nsh-platform-linux/src/decor.rs)，走 [NSH 着色器](../../../vendor/nsh-platform-linux/src/shader.rs) 的局部背景路径 | 检查 `ui_changed` 后重绘下层、下载和上传、每个可见控件的调度。分别记录 X11、Wayland、软件渲染和无设备结果 |

Windows 和 Linux 的共享 WGSL 放在 `packages/nsh-liquid-glass` 内的 TypeScript 源码中，通过 `<Shader source={…}>` 提交。复用 NSH 的 `sample_backdrop(uv)`，由组件传入几何与状态。第一步不改 Rust 渲染器，不为 Linux 补做通用 `backdropFilter`，也不为本包增加 vendor 差异文件。算法用圆角边界距离控制边缘位移，以有界邻域采样形成磨砂和透色，叠加克制的边缘高光和色调。前景与文字在材质上方保持清晰。静止时不读取 `nsh.time`，背景与几何变化才更新。按压使用同一控件的状态，只在需要时更新参数。禁止每行常驻着色器、CPU 每帧传输整屏或自建常驻刷新循环。先测原分辨率，再由画质和实测成本决定是否降低材质分辨率，文字和触摸区域不缩放。

`Shader` 属性没有承诺失败回调。[Windows 绘制顺序](../../../vendor/nsh-platform-windows/src/render.rs) 先取背景再画自身底色和着色器，[Linux 绘制顺序](../../../vendor/nsh-platform-linux/src/view.rs) 也先画自身底色再画着色器，另取背景时跳过该视图。先在同一着色器视图设置安全底色，验证有效帧能覆盖它，避免把实色底放到被采样的父层。无设备、取不到背景、资源失效或后端不支持时须看得清、按得动。不能判定状态的组合保持保守回退，在示例诊断中标出实际观察与未知项。若 NSH 0.11.0 无法同时满足背景采样和可靠回退，记录最小可复现证据，终止该路径的产品启用，单独讨论底层改动。不得擅自修改渲染器、引入外部运行时、改变 NSH 版本或覆盖现有 Windows 六个、Linux 两个差异文件。

## 开工时已核实的条件

- 本机 macOS 27.2.1、Rust 1.101.0、最低 Rust 1.99、NSH 0.11.0。Web 锁定 wasm-bindgen 0.2.129，本机默认 0.2.122，验证使用树内匹配版本。复制组件后在 `nsh test --target macos` 中执行计数、重置、切换、滚动。相同的计数条内部区域在实色、玻璃和滚动后的玻璃下，平均 RGB 约为 (255,255,255)、(154,210,205)、(244,170,147)。这只验证 macOS 基线的背景响应。
- Windows-test 有桌面会话，Microsoft Basic Display Adapter 10.0.28000.1。Debian-test 为 GTK 4.18.6、X11、llvmpipe 软件渲染。两者均为 1280 × 800，96 DPI。实测记录窗口实际尺寸，无法容纳 815 点高度时使用同机匹配的较小窗口，标出差异，不改系统分辨率。软件渲染也可以验证功能，硬件加速和 Wayland 须另取证。
- 当前检出没有发现 Aleph Android 应用工程，本机常用位置尚未找到可用的 Android SDK、NDK 和已授权设备。实施时核查 NSH 的 Android 开发宿主和隔离工具链可用性，优先使用可启动的模拟器，未核实的设备不计入覆盖。macOS 26、低版本苹果系统和未来 iOS 与本机实测分列。

## 验收与交付

1. 独立示例复制到空目录后检查、测试、构建并启动。包含滚动彩带和长文、玻璃面板、独立与成组按钮、导航选中与悬浮、真弹窗、浮动输入和阅读导航。可切浅深色、三档材质和减少动态效果。诊断只在示例中呈现。检查触摸、键盘、字体放大、禁用继承、辅助功能、重开与恢复。性能不足仍保留清晰回退并标明差距。
2. 按 [选择器清单](../../../scripts/check_nsh_selectors.py) 分别验证选择器、动作菜单、内嵌补全和系统对话框。检查外点、退出后焦点、组合输入、单次提交、边缘翻转、滚动与关闭。验证色彩对比至少 4.5∶1，包含小字和占位符。缺陷先复现，把复现变成自动检查或可重复实窗用例，修复后重跑。
3. 以同机、同构建模式、同服务、同会话和独立数据比对 `72a33c1647` 与新宿主。沿用[二期西湖夹具和实测说明](../runs/2026-12-25-nsh-liquid-glass-phase-2.md)，宽窗 1200 × 815、窄窗 880 × 620。macOS 用当前二期默认参数，初始 11 块，弹窗开关及上滚再返回为 11 → 12 → 11，设置页 1 → 2 → 1，实色 0，滚动计时后仍在上方时为 12。其他平台独立取证，不套视图数。验证 20 次输入、唯一编辑器、草稿、标题操作、侧栏折叠、跳转和长列表。
4. 保存同尺寸实拍、短视频、辅助功能树、原始计时和环境。至少三轮交替测滚动和输入的中位数与第 95 百分位、长帧、掉帧、CPU、GPU、空闲功耗或替代指标、峰值内存、弹窗延迟及反复开关后资源恢复。单控件、多控件、大面积底板分开测。历史滚动 17.29 / 20.91 ms、输入 27.45 / 41.58 ms、峰值 235.50 MiB 仅作参考。稳定退化先定位。百倍提速和手写代码减半按真实结果报告，按生产、测试、文档、生成物和依赖分列行数。
5. 构建与证据保留在独立工作树。远端测试前登记唯一目录、进程、上传物和工具，隔离用户数据、缓存与日志，完成后仅清理本次创建的项目并核对。macOS 可信套接字若须离开工作树，先核对授权，仅允许独立 0700 目录存放套接字。没有图形设备或权限就报告具体缺口。Windows-test 基础显示驱动与 Debian-test X11 软件渲染的结果不能外推到硬件加速。
6. 沿用组件与选择器检查、Python 回归、Panel 测试、打包、样式守卫、宿主测试、Web 打包与服务构建，增加跨平台证据检查。Panel 先构建再编译宿主。脚本化重复步骤，扩展 `.github/workflows/aleph-core-ci.yml` 的触发范围。更新 `FEATURE_LOCATOR.md`、`DESKTOP_SHELL.md`、`DEVELOPMENT.md`、组件 README 和示例。实测报告分列已支持、回退、未验证、未达标，链接证据和脚本。独立复核分支后分阶段本地交付，不合并、不推送。

具体光学参数、内部函数划分、采样预算和工具脚本结构由实施者在上述边界内根据实测确定。未验证的能力不得进入默认启用列表。

## 依据

[Apple Liquid Glass](https://developer.apple.com/documentation/technologyoverviews/liquid-glass) · [Apple Materials](https://developer.apple.com/design/human-interface-guidelines/materials) · [NSGlassEffectView](https://developer.apple.com/documentation/appkit/nsglasseffectview) · [Android RuntimeShader](https://developer.android.com/reference/android/graphics/RuntimeShader) · [Windows Materials](https://learn.microsoft.com/windows/apps/design/signature-experiences/materials) · [GTK Snapshot](https://docs.gtk.org/gtk4/class.Snapshot.html) · [WGSL](https://www.w3.org/TR/WGSL/)
