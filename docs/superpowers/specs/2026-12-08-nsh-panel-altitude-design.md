# Aleph Panel 第三轮：海拔主题与统一控件 / Round Three: Altitude Themes and One Control Kit

状态 / Status: 设计稿，待用户批准 / Draft, awaiting approval · 分支 / Branch `claude/nsh-panel-altitude` (`.worktrees/nsh-panel-altitude`) · 基线 / Base `2dc11e414f`

## 目标 / Intent

前两轮把 NSH Panel 的功能恢复齐全，但每个页签各写各的样式，整体拼凑、字号偏大、主题系统只接了一半。这一轮给 Panel 一套统一的设计语言：十个「海拔」主题铺底，半透明光学层承载内容，一套全局控件覆盖所有页签和左右栏，阻尼弹簧负责所有运动，512K 上下文小瓶成为这套语言里的一件完整器物。目标是一件可以自豪地向外展示的作品，所有改进都有前后实测数据。

Rounds one and two restored the NSH Panel's features, but every tab styles itself, type runs large and the theme system is half wired. Round three gives the Panel one design language: ten "altitude" themes as the ground, translucent optical panes for content, one control kit used by every tab and side column, damped springs for all motion, and the 512K context vial as a finished object in that language. The bar is a workbench worth showing publicly, with every improvement backed by before/after measurements.

## 目标、非目标、反目标 / Goals, non-goals, anti-goals

**目标 / Goals**

- 十个海拔主题（用户选定方案 A），由 Rust Core 一处产出主题令牌；浅色、深色各选一个，「跟随系统」在两者间切换。/ Ten altitude themes (user picked A); Rust produces every token; one light and one dark pick, with System switching between them.
- 一个「透明度」设置取代旧的「玻璃」模式和三种材质。/ One translucency setting replaces the Glass mode and the three materials.
- 全局字号阶梯下调一级，界面紧凑、信息密度更高。/ The type scale drops one step globally for a denser, finer workbench.
- 一套控件：按钮、输入、文本区、选择、勾选、开关、分段、滑块、字段（标签/说明/错误）、卡片、分区、浮层、对话框、页签、状态、空状态、工具栏。所有页签和左右栏只用这套控件。/ One kit covering every control family; tabs and side columns use nothing else.
- 一张弹簧参数表和一套编舞规则，所有动效可中断、速度连续，减少动态效果时直接落到终态。/ One spring table and choreography rules; interruptible, velocity-continuous, reduced-motion rests immediately.
- 小瓶接入海拔色、容量刻度和全部数据状态（未知、零、正常、≥80%、超容）。/ The vial takes altitude colors, capacity ticks and every data state.
- 用户列出的交互与认知原则在具体位置落地（见第 7 节），不做口号。/ The user's interaction principles land at named places (section 7).
- 结构性守卫让风格漂移无法合并：一条测试扫描 TSX，拒绝控件包以外的原始字号类、手写圆角边框和裸 `Button` 样式。/ A structural test rejects raw type classes, ad-hoc bordered boxes and raw styled `Button`s outside the kit.

**非目标 / Non-goals**

- 窗口本身透明（透出桌面）。海拔渐变画在应用内部，不需要 `AppOptions::transparent`，避免宿主窗口跨平台风险。/ No transparent native window; the gradient is drawn inside the app.
- 触觉反馈。NSH 文档写明桌面平台没有对应能力（`docs/dev/macos.md` "No desktop equivalent"）。/ No haptics: NSH has no desktop equivalent.
- 惯性滚动、橡皮筋、滚动吸附的物理实现。NSH 原生滚动视图已提供，本轮只在需要的位置使用（如透明度滑块吸附点）。/ Inertia, rubber band and snap physics come from NSH's native scroll views; we only use them.
- 改变任何页签的功能、数据契约或 Capability 边界。/ No feature, contract or Capability changes.

**反目标（即使能用也算失败）/ Anti-goals**

- 渐变透过面板导致正文对比度低于 4.5:1。/ Body text under 4.5:1 anywhere on any theme at any allowed translucency.
- 动效挡住操作：任何点击都不等动画结束才响应。/ Motion that delays input.
- 滚动或弹簧期间掉帧（帧间隔明显超过显示刷新周期）。/ Dropped frames during scroll or springs.
- 新控件包与旧常量并存。迁移完成后旧的 `PANEL_CONTROL` 等常量必须删除。/ Kit and legacy constants coexisting after migration.
- 每页仍有一套自己的「小设计系统」。/ Per-page mini design systems.

## 约束 / Constraints

- Rust Core 是偏好与主题令牌的唯一权威（`shared/ui_logic/src/prefs/appearance.rs` 的 `theme_tokens`）；TSX 只接线（`interfaces/panel/shell/prefs.ts`）。/ Rust owns prefs and tokens; TSX only wires.
- Panel 保持全 NSH；退役 Leptos 源码只作参考。/ NSH only; retired Leptos is reference.
- 主题文件格式是 shadcn `cssVars`，应用可以加自己的令牌名，`token()` 在 TS 里响应式读取（NSH `docs/dev/components.md`）。/ Theme files are shadcn `cssVars`; app tokens are allowed and readable via reactive `token()`.
- `backdropFilter` 在 macOS、Windows、Web 上绘制，Linux 和 GPUI 不绘制（NSH `docs/dev/styles.md`）。现有代码注释记录 NSH 0.8 的 macOS Liquid Glass（`glassEffect`）可能让整个工作台塌陷，所以 macOS 只用 `backdropFilter`。/ Backdrop blur is not drawn on Linux; macOS uses `backdropFilter`, not `glassEffect`, per the recorded collapse.
- 旧偏好存储键 `aleph.panel.prefs.v1` 中的数据必须无损迁移，不能让任何已有用户看到坏掉的界面。/ Stored v1 prefs migrate without loss.
- 偏好按设备保存，不按 Gateway。/ Prefs stay per device.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| **A. 十种可选海拔主题**（用户选定 / selected） | 每组渐变是一个主题，铺在窗口背景上，半透明面板浮在上面；强调色取自渐变。代价是十个主题都要过对比度检查，本设计把这件事交给测试完成。/ Each gradient is a theme behind translucent panes; accent comes from the gradient. Contrast must hold for all ten; a test owns that. |
| B. 一套主题按层级取色 / One theme, colours by elevation | 最克制，但用户不能换主题，十组配色只用到一组。/ Most restrained; no user choice. |
| C. 随时间变化 / Time-of-day | 最惊艳，但工作台需要可预期的外观。/ Striking, but unpredictable for a workbench. |

## 设计 / Design

### 1. 主题模型 / Theme model (Rust)

`Appearance` 改为：/ `Appearance` becomes:

```rust
pub struct Appearance {
    pub scheme: Scheme,          // System | Light | Dark
    pub light: LightAltitude,    // Sunrise | CloudLine | Cruising
    pub dark: DarkAltitude,      // Stratosphere | KarmanLine | LowOrbit | Pleiades | OrionNebula | Andromeda | EdgeOfLight
    pub translucency: Translucency, // Solid | Frosted | Clear
    pub font_scale: FontScale, pub roundness: Roundness, pub density: Density,
    pub pixel_companion: PixelCompanion,
}
```

十组色值取自用户提供的参考图（「有人说这绝对是你能见到的最棒的配色方案之一」001–010，每张标注 FROM / VIA / VIA / TO，180°）。180° 按 CSS 含义从上到下：第 1 个色点在顶部。这张表是代码里常量表的唯一来源。/ Values come from the user's ten reference images; 180° means stop 1 at the top. This table is the source of the Rust constants.

| # | 海拔 / Altitude | 高度 / Height | FROM | VIA | VIA | TO | 分组 / Scheme |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 01 | Sunrise | 0 m | `#FEE2CE` | `#FDD2C7` | `#FCA3A4` | `#E78DA5` | light |
| 02 | Cloud Line | 2 km | `#B7E3FB` | `#ABE0FD` | `#B7CAFA` | `#E4C3EA` | light |
| 03 | Cruising | 11 km | `#64C5FC` | `#59BEFD` | `#4B9EF4` | `#3A86EB` | light |
| 04 | Stratosphere | 50 km | `#6F96F0` | `#628DEC` | `#626ACE` | `#4854B7` | dark |
| 05 | Kármán Line | 100 km | `#21569E` | `#174A8D` | `#123E82` | `#0D306F` | dark |
| 06 | Low Orbit | 400 km | `#1C458E` | `#113B7D` | `#102C6A` | `#0E235E` | dark |
| 07 | Pleiades | 444 ly | `#443784` | `#322B71` | `#252266` | `#1C1B5A` | dark |
| 08 | Orion Nebula | 1,344 ly | `#5C3976` | `#4E2F6A` | `#2A1E56` | `#1D164D` | dark |
| 09 | Andromeda | 2.5 Mly | `#283167` | `#19234F` | `#0A1845` | `#061242` | dark |
| 10 | Edge of Light | 13.8 Bly | `#0D1D46` | `#051333` | `#02102F` | `#000B29` | dark |

各色点直接放文字时的最低对比度（WCAG 相对亮度，2026-12-08 实测）/ Worst-stop contrast with bare text (measured):

| 海拔 | 黑字 / black | 白字 / white |
| --- | --- | --- |
| Sunrise | 8.8 | 1.2 |
| Cloud Line | 12.8 | 1.4 |
| Cruising | 5.8 | 1.9 |
| Stratosphere | 3.2 | 2.9 |
| Kármán Line | 1.7 | 7.3 |
| Low Orbit | 1.4 | 9.2 |
| Pleiades | 1.4 | 9.9 |
| Orion Nebula | 1.3 | 9.1 |
| Andromeda | 1.2 | 12.2 |
| Edge of Light | 1.1 | 16.4 |

- 两个枚举在类型上分开浅色和深色海拔，「把深色海拔配给浅色模式」在类型层面无法表达。/ Separate light/dark enums make a dark altitude in the light slot unrepresentable.
- 分组依据实测亮度（相对亮度，WCAG 公式），不是我之前说的「前 5 后 5」：Sunrise、Cloud Line、Cruising 上黑字最低对比 8.8 / 12.8 / 5.8，归浅色；Kármán Line 起白字最低对比 7.3–16.4，归深色；Stratosphere 黑字 3.2、白字 2.9，两边都不达标，靠面板着色，归深色（底部 `#4854B7` 正对输入区，深色面板更稳）。/ Grouping is measured: three light, seven dark; Stratosphere passes neither scheme directly and joins dark because its deep end sits behind the composer.
- 默认：浅色 Cloud Line、深色 Andromeda（沿用第二轮参照）、`scheme = System`、`translucency = Frosted`。/ Defaults keep round two's references.
- 每个海拔是一张常量表：四个渐变色点、强调色（从中段色点取，经对比度校正）、面板底色。`theme_tokens` 把浅色海拔写进 `light`，深色海拔写进 `dark`，所以「跟随系统」由 NSH 的 `setColorScheme("system")` 原生切换，不需要 JS 再调用一次。/ Each altitude is one constant table. Light goes in `light`, dark in `dark`, so System switching is native NSH behaviour.
- 新增应用令牌 / New app tokens: `ground-1..4`（渐变）、`pane`、`pane-raised`、`float`（三层面板底色，含 alpha）、`edge`（高光细线）、`shade`（阴影色）。shadcn 标准令牌（`background`、`card`、`primary`、`ring` 等）继续由同一张表产出，第三方和 NSH 组件不受影响。/ Standard shadcn tokens still come from the same table.
- 透明度决定 `pane` 的 alpha。`Solid` 不透明；`Frosted`、`Clear` 依次更透。不能绘制背景模糊的平台（Linux）由 TS 传入能力位，Rust 把 alpha 下限抬到保证对比度的值：优雅降级，不是另一套主题。/ Translucency sets pane alpha; without backdrop blur Rust raises the floor.
- 删除：`ThemeMode::Glass`、`Material`、`Accent` 及 `apply_material`、`glassChrome`、`MATERIALS`。/ Delete Glass, Material, Accent and their wiring.
- 迁移（在同一个 v1 键上宽松反序列化）：`light`→Cloud Line，`dark`→Andromeda，`glass`→深色 Pleiades + Clear，材质 `luxe`/`liquid`/`aurora`→Frosted/Clear/Clear，旧 accent 丢弃（强调色现在属于主题）。/ Lenient v1 migration maps every old value.

### 2. 光学层 / Optical surfaces

三层，深度只靠这三层表达：/ Three elevations, and only three:

| 层 / Layer | 用途 / Use | 外观 / Look |
| --- | --- | --- |
| Ground | 窗口底与左栏 / window and sidebar | `ground-1..4` 180° 线性渐变，铺满应用根视图。每个色点是海拔原色叠一层面板色「垫层」，垫层取让正文与次要文字 ≥ 4.5 : 1、强调色 ≥ 3 : 1 的最低不透明度（`veil_alpha`），所以左栏文字直接放在 Ground 上即可读。/ Each stop is the altitude colour under the lightest veil that keeps text legible, so the sidebar stands on the Ground unfilled. |
| Pane | 主区 / main column | 左栏贴住窗口左、上、下三边，不加面板（2026-12-08 用户选择「侧栏贴底，主区浮起」）。主区是唯一浮起的面板：`pane` 半透明 + `backdropFilter: blur(24px) saturate(1.5)`、顶部 1px `edge` 高光、`shadow-md`，上右下离窗口 6px，左缘与左栏相接。/ The sidebar is flush with the window; the main pane alone floats 6 px off the ground. |
| Float | 浮层、对话框、菜单、命令面板 / popovers, dialogs | `float`（更不透明）+ 模糊 + `shade` 双层阴影 + `edge` |

- 卡片和行在 Pane 内只用平面半透明填充，不再叠模糊：模糊只出现在结构面和浮层上，控制 GPU 成本。/ No blur below Pane level, to bound GPU cost.
- 选中项、聚焦的输入区、上下文明细、思考卡得到固定高光（2026-11-27 光学设计中的定义），由控件包提供，不由页面自己写。/ Highlights from the optical design live in the kit.
- 背景渐变的根视图在 `interfaces/panel/shell/Shell.tsx`，颜色通过 `token()` 响应式读取。/ The gradient lives on the Shell root, read reactively.

### 3. 字体与密度 / Type and density

- 在 `interfaces/panel/nsh.json` 的 `"tailwind"."fontSize"` 一处重定义字阶，所有现有 `text-*` 类立刻变小：/ Redefine the scale once in `nsh.json`:

| 类 / Class | 现在 / Now | 新 / New (px / 行高 line) | 用途 / Role |
| --- | --- | --- | --- |
| `text-2xs`（新增） | — | 10 / 13，等宽、+0.06em 字距 | 元数据标签（参考图里的小号等宽字）/ meta labels |
| `text-xs` | 12 / 16 | 11 / 14 | 说明、时间戳 / captions |
| `text-sm` | 14 / 20 | 12 / 16 | 控件、列表 / controls, rows |
| `text-base` | 16 / 24 | 13 / 18 | 正文、聊天 / body, chat |
| `text-lg` | 18 / 28 | 15 / 20 | 分区标题 / section titles |
| `text-xl` / `text-2xl` | 20 / 24 | 17 / 22 · 20 / 26，字距 −0.01em | 页标题 / page titles |

- 控件高度：桌面 28px（原 32px），触屏仍 44px（菲茨定律底线）。小图标按钮视觉 24px，命中区通过外扩保持 ≥28px（触摸容差）。/ Controls 28px desktop, 44px touch; small icons keep a larger hit area.
- 数字统一 `tabular-nums`：令牌数、费用、时长、百分比。/ Tabular numerals for all metrics.
- `FontScale` 偏好继续通过 `aleph.fontScale` 作用在新字阶之上（动态字号）。/ FontScale still multiplies the new scale.
- 这一步先在实施第 1 步做一个最小实验：确认 `nsh.json` 的 `fontSize` 覆盖与 `aleph.fontScale` 叠加的结果。/ Verified by a first focused experiment.

### 4. 控件包 / The control kit

- 位置：`interfaces/panel/shell/panelLook.tsx` 演进为 `interfaces/panel/ui/`，按控件族分文件（`Button`、`Field`、`Input`、`Choice`（Select/Checkbox/Switch/Segmented）、`Slider`、`Surface`（Pane/Card/Section/Float/Dialog）、`Tabs`、`Status`、`motion.ts`）。复用并改造现有的 `PanelAction`、`PanelInput`、`SettingsSelect`、`SettingsControls`、`SettingsRows`、`PanelTabs`、`PanelOverlaySurface`，不另起炉灶。/ Evolve existing components into `interfaces/panel/ui/`; no parallel system.
- 按钮四种意图：`primary`（每个视图最多一个）、`secondary`、`quiet`、`danger`；两种尺寸。对话框底部顺序固定：取消在左、确认在右（macOS 惯例），`Enter` 触发确认、`Esc` 触发取消。/ Four intents, two sizes, fixed dialog footer order and keys.
- `Field` 统一标签、说明文字、控件、错误的排布和基线对齐；说明文字一律 `text-xs text-muted-foreground`。/ `Field` owns label/help/error layout and baseline alignment.
- 异步控件（保存、切换、连接）共用一个有限状态机：`idle → pending → saved | failed(reason)`，状态显示在控件旁（评估鸿沟），失败可重试且请求幂等。/ One FSM for async controls, status shown in place, idempotent retry.
- 迁移顺序：控件包 → Shell 与左右栏 → 设置 → 各页签。每迁完一批就删掉对应的旧常量（`PANEL_CONTROL`、`PANEL_CARD`、`ACTION_CLASSES` 等），最后 `panelLook.tsx` 不再存在。/ Migrate callers, then delete legacy constants batch by batch.

### 5. 弹簧编舞 / Spring choreography

一张表，全局只用这三组参数（NSH `createAnimatedValue().spring`，目标改变时保留速度）：/ One table, three springs:

| 名称 / Name | 刚度 / Stiffness | 阻尼 / Damping | 用途 / Use |
| --- | --- | --- | --- |
| `snap` | 520 | 40 | 按下回弹（缩放 0.97）、页签指示条、开关 / press, tab indicator, switch |
| `glide` | 380 | 34 | 浮层从触发点展开、侧栏收展、列表插入 / popovers from trigger, columns, list insert |
| `settle` | 180 | 24 | 小瓶液面、主题切换时的色彩过渡 / vial, theme crossfade |

- 对象恒常与空间连续：页签指示条在页签间滑动；浮层从触发按钮的位置长出、收回到原位；删除的行收起高度而不是瞬间消失。/ Object constancy and spatial continuity.
- 所有动画可中断，输入永不等动画（感知延迟）。列表最多错开 3 项、每项 24ms。/ Interruptible; never block input; bounded stagger.
- 减少动态效果：只保留不改变位置的透明度过渡，或直接落到终态。/ Reduced motion rests or fades only.
- 参数集中在 `interfaces/panel/ui/motion.ts`；守卫测试拒绝控件包外出现 `stiffness`/`damping` 字面量。/ Spring literals outside the kit fail the guard.

### 6. 512K 小瓶 / The 512K vial

- 液体用当前海拔的 `ground-2 → ground-4` 渐变，玻璃描边用 `edge`；不再借 `primary`。/ Liquid uses altitude colours.
- 在 25/50/75% 画细刻度；≥80% 液面转为警示色并在无障碍描述里说明；超过 100%（超容）显示溢出珠并标注 `>100%`；未知时虚线空瓶；零时空瓶实线。/ Ticks, warning, overflow, unknown and zero states.
- 明细浮层数字用等宽数字，格式如 `214K / 512K`。`512,000` 是验收样例，另测未知、零、超容和模型切换。/ Tabular detail; 512,000 is the fixture.
- 液面晃动用 `settle` 弹簧，现有每次变化最多 2 秒的上限保留；不可见或减少动态效果时停止逐帧绘制。/ Keep the 2 s cap; stop frames when hidden.

### 7. 原则落点 / Where each principle lands

| 原则 / Principle | 落点 / Where |
| --- | --- |
| 触摸容差、菲茨定律 / Touch tolerance, Fitts | 小图标命中区外扩；破坏性操作远离主操作 |
| 导引定律 / Steering law | 左下页签菜单和子菜单的悬停通道：指针向子菜单斜移时不关闭（三角区） |
| 滞回、悬停意图 / Hysteresis, hover intent | 提示 400ms 进入、150ms 宽限；侧栏宽度拖拽在吸附点附近有回滞 |
| 输入缓冲 / Input buffering | 发送中输入框继续接受输入并排队（已有排队，统一状态呈现） |
| 指针捕获、指针取消 / Pointer capture, cancel | 滑块、分栏拖拽捕获指针；`pointerCancel` 回到拖拽前的值 |
| 手势消歧 / Gesture disambiguation | 分栏拖动与双击复位、列表行点击与右键菜单，以位移阈值区分（只用于已有手势，不新增拖动重排） |
| 滚动吸附、惯性、橡皮筋 / Snap, inertia, rubber band | 原生滚动；透明度滑块三个吸附点 |
| 滚动锚定、位置恢复 / Scroll anchoring, restoration | 聊天流式输出时锚定阅读位置；每个页签记住滚动位置 |
| 状态持久化、恢复、任务恢复延迟 / Persistence, restoration | 页签、左右栏宽度和展开状态按设备保存；重启后回到原位 |
| 焦点管理 / Focus | 浮层打开时焦点进入，关闭时回到触发点（已有，进入控件包） |
| 乐观更新、幂等、竞态、最终一致 / Optimistic, idempotent, races | 开关类设置立即生效，失败回滚并提示；过期响应丢弃用客户端请求序号，重试用现有幂等键（`interfaces/panel/modules/chatIdempotency` 和 `ExecutionApprovals.tsx` 的 `request`/`generation` 计数已是这种做法），控件包的状态机把它统一起来，不改 Gateway 契约 |
| 渐进式渲染、帧间隔稳定 / Progressive rendering, frame pacing | 长列表虚拟化（NSH 列表）；模糊只在结构层 |
| 渐进式披露、信息气味、分面导航 / Disclosure, scent, facets | 设置的高级项折叠；列表筛选用分面标签；入口文字说明目的地 |
| 模式错误、过早承诺 / Mode errors, premature commitment | 不引入隐藏模式；破坏性操作两步确认；草稿不在切换时丢失 |
| 变化盲视、注意力捕获 / Change blindness, capture | 状态变化在原位以颜色+文字短暂提示；只有需要用户决定的事件用强调色 |
| 图底关系、视觉重量、节奏 / Figure-ground, weight, rhythm | 三层光学层；4px 间距网格；每视图一个主按钮 |
| 光学对齐与居中、字形超调、基线对齐 / Optical alignment | 图标在按钮内做光学偏移（播放三角形右移）；`Field` 基线对齐 |
| 混合主动、可调自主、信任校准 / Mixed initiative, autonomy, trust | 只用现有数据：执行审批卡（`interfaces/panel/modules/chat/ExecutionApprovals.tsx`）逐字显示命令、发起 Agent、理由和倒计时；四种决定（仅此一次 / 本会话 / 总是 / 拒绝）就是自主级别的调节器，按授权范围由轻到重排列，「总是允许」说明其长期后果；运行状态显示「Agent 正在做什么」。风险等级需要 Core 新字段，不在本轮 |
| 情境性能力受限、动态字号 / Situational impairment | 减少动态效果、对比度不随透明度降低、FontScale |

### 8. 守卫 / Guards

每个问题都优先用结构解决，其次是测试：/ Structure first, then tests:

- 类型：浅深海拔分开的枚举；控件意图是联合类型，不接受任意 class 字符串覆盖颜色。/ Types make invalid themes and intents unrepresentable.
- Rust 测试：十个海拔 × 三档透明度 × 平台能力，计算正文、次要文字、强调色按钮文字在最坏渐变色点上的合成对比度，正文 ≥4.5、次要 ≥3。/ A contrast test over every combination.
- Rust 测试：每个旧 v1 偏好值迁移后的结果。/ Migration tests.
- TS 守卫测试：控件包外禁止 `text-(xs|sm|base|lg|xl|2xl)` 以外的新字号写法、手写 `rounded… border` 盒子、`stiffness`/`damping` 字面量、`glassChrome`。迁移期用允许名单，名单只减不增，归零后删除名单。/ A shrinking allowlist guards drift.

### 9. 实施顺序 / Delivery order

1. 最小实验：字阶覆盖与 FontScale 叠加；`backdropFilter` 在 Pane 上的帧时间。/ Experiments.
2. Rust 主题模型、令牌、迁移、对比度测试；TS 接线与 Ground/Pane/Float。/ Theme model and surfaces.
3. 控件包与守卫；Shell、左右栏、设置迁移，外观设置页重做（海拔色卡、透明度滑块）。/ Kit, guard, shell and settings.
4. 弹簧表与编舞；小瓶。/ Motion and vial.
5. 逐个页签迁移并删除旧常量（Chat、Sessions、Agents、Memory、Teams、Dashboard、Tasks 及其余）。/ Tab-by-tab migration.
6. 度量、`docs/reference/FEATURE_LOCATOR.md` 与相关参考文档更新。/ Measurements and docs.

每一步单独提交，各自通过 `cargo test -p shared_ui_logic`、Panel TS 测试和 NSH 构建。/ Each step is its own verified commit.

### 10. 度量 / Measurements

验收平台是 macOS 桌面（当前开发机 Mac mini M4）；Web 和 Linux 只验证降级路径能用。帧预算：聊天滚动和弹簧期间帧间隔 p99 不超过刷新周期的 1.5 倍。第 1 步实验如果超预算，按顺序降级直到达标：模糊半径 24→12px → 只给 Float 层模糊，Pane 用不透明度更高的平面填充 → 默认透明度改为 Solid。触屏 44px 沿用现有 `touchLayout()` 判断，不新增触屏适配。/ macOS desktop is the acceptance platform. Budget: p99 frame interval ≤ 1.5× the refresh period. Over budget, degrade in order: blur 24→12px, blur on Float only, default Solid. Touch sizing keeps the existing `touchLayout()` switch.

前后对比都在同一台机器、同一构建配置下测：/ Same machine, same build profile:

- 生产 TSX 行数、控件包外样式字面量数（字号类、手写盒子、弹簧字面量）。/ Source lines and style literals outside the kit.
- Web JS 体积。/ Web JS size.
- 滚动聊天和弹簧动画期间的帧间隔（中位数与 p99）。/ Frame interval median and p99.
- 上下文明细打开时间（第二轮中位数 64ms 为基线）。/ Context opening time vs 64 ms.
- 十个主题的最低对比度表。/ Minimum contrast per theme.
- 测试数量。/ Test counts.

## 设计者做出的决定 / Calls made by the designer

这些是我的判断，不是用户确认过的选择，用户可以推翻：/ My calls, open to the user's override:

- 浅色 3 个、深色 7 个，Stratosphere 归深色（按实测对比度）。/ 3 light, 7 dark.
- 浅色、深色各选一个海拔，保留「跟随系统」。/ A light and a dark pick, System kept.
- 放弃 5 种强调色偏好，强调色归主题所有。/ The five accents go; accent belongs to the theme.
- 窗口不透明，渐变画在应用内。/ Opaque window, gradient inside.
- 本轮只改 UI：自主级别、信任校准落在现有审批数据上；风险等级、拖动重排等需要新数据或新功能的项目不做。/ UI-only round.
- macOS 桌面为验收平台，帧预算和降级顺序如第 10 节。/ macOS acceptance, budget and fallback as section 10.
- 字阶整体下调一级，正文 13px。/ One step smaller, 13px body.

## 留给实施者 / Left to the builder

- 每个海拔的强调色与面板底色具体取值，以对比度测试通过为准。/ Exact accent and pane values, as long as the contrast test passes.
- 三档透明度的具体 alpha 和 Linux 下限。/ Exact alphas and the Linux floor.
- 控件包内部的文件划分细节。/ File layout inside the kit.

## 代码依据 / Source anchors

- `shared/ui_logic/src/prefs/appearance.rs`（`Appearance`、`theme_tokens`、`apply_material`）
- `interfaces/panel/shell/prefs.ts`（`applyPrefs`、`glassChrome`、`THEME_MODES`、`MATERIALS`）
- `interfaces/panel/shell/panelLook.tsx`（现有共享样式与 `PanelOverlaySurface` 弹簧）
- `interfaces/panel/shell/{SettingsAppearance,ThemePicker,ChatSidebar,Sidebar,Shell}.tsx`
- `interfaces/panel/modules/chat/{ContextVial.tsx,vialSurface.ts,vialLevel.ts}`
- `interfaces/panel/nsh.json`
- 前序设计 / Prior designs: `docs/superpowers/specs/2026-11-27-panel-optical-thought-design.md`、`2026-12-06-nsh-panel-round-two-design.md`、`2026-06-11-glass-material-themes-design.md`
