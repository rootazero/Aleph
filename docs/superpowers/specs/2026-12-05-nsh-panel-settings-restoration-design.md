# NSH Panel 设置恢复 / NSH Panel Settings restoration

## 目标 / Goal

以 `4cc118298` 的 Git 树为历史基线，在现役共享 NSH Panel 恢复通用、外观、行为和快捷键四页。恢复范围包括布局、色彩、字号、双语文案和真实控件行为。桌面与 Web 共用同一套组件、主题、偏好模型和页面注册表。快捷键页覆盖 Panel 命令，桌面全局唤起键仍经宿主配置管理。

Use the Git tree at `4cc118298` as the historical baseline for restoring General, Appearance, Behavior and Shortcuts in the active NSH Panel. Cover layout, color, typography, bilingual copy and working controls. Desktop and Web share the components, theme, preferences model and page registry. Shortcuts covers Panel commands. The desktop-wide summon binding stays under host configuration.

## 方案与范围 / Approach and scope

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 恢复现役 Panel 快捷键（已选） / Restore Panel shortcuts (selected) | 四页使用共享 NSH 设置组件。快捷键复用既有命令注册、Rust 冲突解析和本地写入，新增按键录入。现役桌面和 Web 使用同一套页面测试。 / The four pages use shared NSH settings components. Shortcut recording builds on current command registration, Rust conflict resolution and local preference writes. The active Desktop and Web paths exercise the same pages. |
| 同时提供系统级唤起键编辑 / Add system-wide summon editing | 还要增加平台宿主配置、权限、冲突与注册失败恢复。Windows 换绑和 Linux Portal 的行为须分开验证。历史设置页面的控件对照仍由四页承担。 / This also needs host configuration, permissions, conflict handling and registration recovery. Windows rebind behavior and the Linux Portal require separate validation. The four pages still cover the historical settings inventory. |

用户选择第一项。交付以 NSH 组件及当前 Capability 契约为边界。实施者可根据 NSH 实测选择共享行的组件粒度、预览所用的支持组件，以及自动化驱动方式。各页面控件、兼容数据、状态归属与验收行为按本文执行。

The owner selected the first option. Delivery follows the NSH component and current Capability contracts. The implementer may choose the granularity of shared row components, supported preview primitives and test drivers based on NSH experiments. The controls, compatibility data, state ownership and acceptance behavior follow this design.

## 历史与现役对照 / Historical and current comparison

| 项目 / Area | `4cc118298` | 现役 NSH / Current NSH | 验收目标 / Target |
| --- | --- | --- | --- |
| 设置布局 / Settings layout | 左侧分组导航，右侧标题与设置卡片。 / Grouped navigation and content cards. | 可搜索侧栏、窄窗口内联导航及独立设置页。 / Searchable sidebar, narrow inline navigation and direct pages. | 共享页面注册表与行、组、选项、反馈组件。保留选中态、搜索、返回和窄窗口路径。 / Shared registry, rows, groups, choices and feedback. Preserve selection, search, back and narrow navigation. |
| 通用 / General | 系统语言、简体中文、英文和手动重载，展示重载状态。 / System language, Simplified Chinese, English and reload with status. | 页面已有语言和重载 RPC、开机启动控件。语言只在进入通用页后才投影给 Shell。 / RPCs and launch at login exist. Shell receives the language on visiting General. | 进入 Panel 即解析语言，选择后即时生效，重连及重载后按读回更新。展示权限、网络、部分重载失败和重试。保留平台支持的开机启动读写。 / Resolve language on entry and update after changes, reconnect and reload. Show permission, connection and partial-reload feedback with retry. Preserve supported launch-at-login behavior. |
| 外观 / Appearance | 主题、材质、强调色、字号、圆角、密度，材质与色板预览，按钮、标签、文本框样例和重置。 / Six axes, material and color swatches, sample buttons, tag and input, and reset. | 六个轴已存在，另有玻璃主题、像素伙伴、聊天差异布局。 / Six axes plus glass theme, Pixel Companion and Chat diff layout. | 对照旧版的选项语义、卡片层级和主题变量。恢复可见色板、实时样例、六轴一次性还原，保留现役扩展选项。 / Match historical option semantics, card hierarchy and theme roles. Restore swatches, the live sample and atomic reset of the six axes. Preserve the additional current controls. |
| 行为 / Behavior | 即时或打字机输出模式，50–400 字符每秒的速度滑块，步长 10，默认 100。 / Instant or typewriter output, 50–400 characters per second in steps of 10, default 100. | Core 的输出模式已有控件，NSH 聊天使用固定显现速率。 / Core mode control and a fixed Chat reveal rate. | 恢复速度滑块和当前数值。实时启用每秒 50–400 个字素的显现速率并按设备保存。输出模式沿用现有 Core 契约。 / Restore the slider and numeric feedback. Apply the chosen reveal rate in graphemes per second and persist per device. Keep the Core mode contract. |
| 快捷键 / Shortcuts | 旧侧栏无独立页面，历史快捷键散布于应用命令和宿主。 / No standalone historical page. Shortcuts are distributed across commands and the host. | 当前有 Panel 命令列表、文本编辑、冲突、清除和恢复默认。 / Panel command list, text editing, conflict feedback, clear and restore default. | 当前命令录入增加平台感知的按键捕获。保留文本输入和原有解析、绑定及错误路径。 / Add platform-aware chord capture to the current commands. Preserve text input and the existing parsing, binding and error paths. |

历史取证对 `interfaces/webchat/src/platform/wide/views/settings/` 下的 `general.rs`、`appearance.rs` 和 `behavior.rs` 分别执行 `git show 4cc118298:<path>`。视觉变量查看该树的 `interfaces/webchat/src/appearance.rs`、`interfaces/webchat/styles/tailwind.css` 与 `interfaces/webchat/locales/{en,zh}.json`。快捷键核对 `interfaces/webchat/src/components/settings_sidebar.rs` 和 `interfaces/webchat/src/state/hotkey.rs`。

For historical evidence, run `git show 4cc118298:<path>` on `interfaces/webchat/src/platform/wide/views/settings/` files `general.rs`, `appearance.rs` and `behavior.rs`. Inspect `interfaces/webchat/src/appearance.rs`, `interfaces/webchat/styles/tailwind.css` and `interfaces/webchat/locales/{en,zh}.json` for visual roles and copy. For shortcuts, inspect `interfaces/webchat/src/components/settings_sidebar.rs` and `interfaces/webchat/src/state/hotkey.rs` in the same tree.

## 设计 / Design

### 布局和视觉 / Layout and visuals

沿用 `interfaces/panel/shell/settingsSections.ts` 导航入口和 `Shell.tsx` 的 NSH 左右区域。设置常用布局保持左栏当前状态、右栏滚动和焦点可达，窄布局继续提供搜索及回退入口。通用设置行显示标题、必要说明和可操作控件，卡片与左右区域从同一主题取色和字号。共享只覆盖确实重复的结构，页面专有的交互留在对应组件。沿用 `prefs.ts` 和现役主题变体，历史材质、色板、外观读感和圆角仅在现有 NSH 标记与组件支持范围内映射。实现阶段以运行截图核对，并记录各端实际支持情况。

Keep navigation in `interfaces/panel/shell/settingsSections.ts` and the NSH left and right regions in `Shell.tsx`. Preserve selection, content scrolling and focus access. Narrow layout retains search and a route back. Shared rows hold the label, relevant help, and control. Cards and both regions receive their colors and typography from the same theme. Share recurring structures and keep page-specific interactions with their page. Reuse `prefs.ts` and the live theme variants, mapping historical swatches, material, typography and radius to supported NSH primitives. Compare running screenshots and record host-specific support during implementation.

Noop 的共享 `app/ui/settings.tsx` 和 NSH 的 `examples/nsh-gallery-ui/theme.ts` 用于对照设置组件和主题组织。NSH 的 `examples/keyboard-capture/App.tsx` 用于核对原始键事件与焦点捕获。`https://nsh.dev/apps/` 用于核对生态应用的布局能力。Aleph 控件和文案以历史树与现役 Panel 为准。

Use Noop's `app/ui/settings.tsx` and NSH's `examples/nsh-gallery-ui/theme.ts` for comparison on shared settings and theming. Use NSH's `examples/keyboard-capture/App.tsx` for key events and focus capture, and the NSH app gallery for layout capabilities. Use the historical tree and the current Panel for Aleph's controls and copy.

### 通用 / General

在 Shell 挂载的现有设置访问上下文读取 `general_config.get`，由当前连接和授权状态控制查询。首次读回前使用宿主 locale，系统默认值同样解析到宿主 locale。以当前 Gateway 或授权会话标识丢弃过期读回，并清除断开的语言快照。通用页共享同一配置读与更新来源。使用现有 `general_config.update` 和 `config.reload`，沿用 idempotency key，区分全成功、部分失败及可重试失败，并在相应成功或部分完成后查询 Core。保留既有宿主开机启动接口及读回。所选语言应覆盖左右区域、面包屑和返回路径。

Read `general_config.get` from the settings access context already mounted by Shell, using the active connection and authorization to gate the request. Use the host locale before the first response and for System language. Ignore stale responses from earlier Gateway or authorized sessions and clear the disconnected snapshot. General uses the same read and update source. Keep `general_config.update`, `config.reload` and their idempotency keys. Distinguish success, partial failure and retryable failure, then read Core after a success or partial application. Keep the existing host launch-at-login interface and readback. The effective language covers both regions and all routes into and out of settings.

### 外观 / Appearance

通过 `shared/ui_logic/src/prefs/appearance.rs` 的类型与默认值更新主题，在共享 NSH 根节点生效，样例与左栏共用这些令牌。重置一次更新六个历史轴并持久化一个偏好快照，保留像素伙伴、差异布局、快捷键及其他偏好。玻璃模式仍属于主题轴，重置后回到主题默认值。已有偏好加载与旧浏览器偏好导入继续沿用。显示全部有效选项，宿主不支持某项作用时沿用现有能力提示。

Use the types and defaults in `shared/ui_logic/src/prefs/appearance.rs`, applying theme changes at the shared NSH root. The sample and sidebar use the same tokens. Reset the six historical axes in one persisted preferences snapshot. Preserve Pixel Companion, diff layout, bindings and other preferences. Glass stays a theme option and reset returns the theme to its default. Keep existing preference loading and legacy browser import. Show supported choices and use the existing capability feedback where a host cannot apply an effect.

### 行为 / Behavior

`behavior_config.get/update` 沿用现有鉴权、Core 持久化和输出模式读取路径。打字速度属于共享 Rust 设备偏好，旧偏好缺字段时默认 100，新值约束在 50–400、对齐 10 的步长。NSH Slider 在变更时立即更新正在显现的流式消息并保存。未读过旧版滑块偏好的设备采用 100。恢复历史消息、失败输出和立即显现路径沿用现有逻辑。实时与完成后的收尾以用户设定速率推进，避免积压加速吞没滑块差异。长回复的后续数据应持续接收，显示速率与 Gateway 拉取或模型调用解耦。

Keep authorization, Core persistence and output mode reads on `behavior_config.get/update`. Store the reveal speed in shared Rust device preferences, default missing fields to 100, and constrain values to 50–400 in increments of 10. NSH's Slider updates the active reveal and persists the preference. Devices with older settings load 100. Historical messages, failed output and immediate reveal keep their existing paths. Both live reveal and successful drain use the selected rate so the slider has a measurable effect when text arrives faster than it is displayed. Long replies continue receiving data independently of display speed, Gateway traffic and model calls.

### 快捷键 / Shortcuts

进入单个命令的显式录入状态后捕获键盘事件，忽略重复和单独修饰键，支持取消并恢复焦点。录入时组合键不触发 Panel 命令。录入或文本编辑均走当前 Rust 规范化与绑定写入路径。保留冲突、浏览器或宿主保留键和绑定失败反馈。允许的键只在保存后替换现有命令；取消或拒绝时原绑定仍有效。保留清除、恢复默认和命令面板提示。

Capture key events during an explicit recording state for one command. Ignore repeats and standalone modifiers, support cancellation and restore focus. Recorded chords suppress Panel command dispatch while recording is active. Send recordings and text edits through the existing Rust normalization and binding write path. Keep conflict, reserved key and binding failure feedback. A successful save replaces the binding. Cancellation or rejection leaves the current binding effective. Preserve clear, restore-default and command palette hints.

### 边界 / Architecture

沿用 `docs/reference/REDLINES.md`、`docs/research/NSH_ADR-001~009.md`、NSH Web Target amendment 和 `docs/research/NSH_PROTOCOL_V1.md` 的 Core 与宿主边界。Core 继续管理设置 RPC 的授权和应用状态。设备偏好由 Rust 共享模型验证，NSH 宿主提供 I/O 与存储。第三方 Capability 的发现、激活、布局挂载和授权沿用现有路径。保留现役桌面和 Web 的共享 Panel 入口。

Follow the Core and host boundaries in `docs/reference/REDLINES.md`, NSH ADR 001–009, the NSH Web Target amendment and `docs/research/NSH_PROTOCOL_V1.md`. Core retains settings RPC authorization and application state. The shared Rust model validates device preferences and NSH hosts provide I/O and storage. Existing paths continue to handle third-party Capability discovery, activation, mounting and authorization. Keep the active shared Panel entry points on Desktop and Web.

## 验证与交付 / Verification and delivery

| 轨道 / Track | 验收 / Acceptance |
| --- | --- |
| 兼容与错误 / Compatibility and errors | 用旧偏好、默认值、非法值、权限拒绝、连接切换和重试验证。Core 重载覆盖部分失败读回，快捷键覆盖冲突和保留键。 / Exercise old preferences, defaults, invalid values, denied access, connection changes and retry. Verify partial reload readback, shortcut conflicts and reserved keys. |
| 静态与自动化 / Static and automated | `just panel-tsx-test`、相关 `shared-ui-logic` 与 `aleph-panel-ui` Rust 测试及受影响的现役宿主检查。为能复发的故障选择成本最低的永久防线，依次考虑数据表示、Lint 或类型检查、自动化验证。 / Run `just panel-tsx-test`, relevant `shared-ui-logic` and `aleph-panel-ui` tests and affected host checks. Fix recurring failures with the lowest-cost durable guard in the data model, static checks or automated verification. |
| 真实运行 / Running product | 用隔离 Core 与现役 NSH Desktop、Web 复核两栏、窄布局、两种语言和两种明暗状态。操作各轴与重置、重载以及状态回显、快捷键录入及触发，重启后再次核对。实际流式消息比较 50、100、400 三档和即时路径。保存可复现命令、主要截图或可核对的测试结果。 / Exercise wide and narrow layouts, both languages, and light and dark appearances on active NSH Desktop and Web against an isolated Core. Exercise each axis, reset, reload and readback, and record and trigger bindings. Verify persistence after restart. Compare actual streamed messages at 50, 100, 400 and the immediate path. Record commands and screenshots or verifiable results. |
| 性能与体积 / Performance and size | 用同一宿主、构建、视窗和数据比较实现前后导航到首个可操作控件及测试时长。第一个读数与预热后的重复样本分列，报告样本数、中位数与范围。以相同路径和规则统计生产变更 LOC，区分测试与文档。100 倍速度提升和 LOC 减半按测量报告。 / Compare time to the first interactive control and test elapsed time before and after, using the same host, build, viewport and data. Report first and warmed samples separately with count, median and range. Count production LOC using the same path and rules, with tests and docs separate. Report measured progress toward 100× speed and halved LOC. |
| 文档与版本 / Docs and versioning | 更新 `docs/reference/FEATURE_LOCATOR.md`、适用的架构和验证参考。报告历史、实现前与实现后的对照及验证限制，提交到 `.worktrees/restore-nsh-panel-settings` 对应分支。 / Update `docs/reference/FEATURE_LOCATOR.md` and relevant architecture and verification references. Report historical, before and after comparisons and verification limits. Commit on the branch checked out in `.worktrees/restore-nsh-panel-settings`. |

现役基线为 `169fc17c1b`，CI 与本机 NSH CLI 使用 `0.8.0`。调查时 `node --test interfaces/panel/web/host.test.mjs` 通过 51 项，约 0.89 秒。该时间是 Node 测试耗时。完整 NSH 基线及真实交互时长将在同条件下配对测量。

The current baseline is `169fc17c1b`. CI and the local NSH CLI use `0.8.0`. During investigation, `node --test interfaces/panel/web/host.test.mjs` passed 51 tests in about 0.89 s. This is Node suite elapsed time. Full NSH baseline and product interaction timings will use paired conditions.
