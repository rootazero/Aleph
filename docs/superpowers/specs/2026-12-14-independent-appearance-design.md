# Desktop 与 TUI 独立外观 / Independent Desktop and TUI appearance

2026-12-14 · `dc13659a00` · 设计待确认 / Proposed design

## 意图与范围 / Intent and scope

用户选定方案 B。Desktop（共享 NSH Panel）与独立 TUI 分别设置字体、字号和主题。两端首次使用和重置字体时都交还系统或宿主决定字族与字号。切换主题保留字体，切换字体保留主题。Panel 设置页与 `/config` 共用操作，TUI 字体只接受 `/config`。命令执行后，用户能看清保存结果、当前是否生效和失败原因。

The user selected approach B. Desktop and TUI have independent family, size and theme preferences. Fresh and reset typography inherits the system or terminal defaults. Font and theme edits preserve one another. Panel settings and `/config` share operations. Only `/config` edits TUI typography. Feedback distinguishes persistence, application and failure.

保留 Panel 的系统、浅色、深色模式、明暗预设、五档缩放和 TUI 的内置与社区主题。TUI 默认仍为 Amber。普通 PTY 的 `policies.terminal` 继续控制内嵌终端。范围外包括新增终端模拟器、安装字体、改写第三方全局配置、云同步和通用服务器配置编辑器。

Keep Panel system, light and dark modes, palette choices, five scale presets, and built-in and community TUI themes. Amber remains the TUI theme default. Ordinary embedded terminals retain `policies.terminal`. Exclude a new terminal emulator, font installation, global third-party changes, cloud sync and generic server configuration editing.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| A 保存并指引 / Save and guide | 覆盖面广，用户还要手动设置宿主。Broad reach, manual host setup. |
| B 按宿主应用，已选 / Apply by host, selected | 支持时直接应用，其他环境保存并给指引。每个适配器需独立验证。Apply where supported, save and guide elsewhere. Verify each adapter separately. |
| C 自管窗口 / Own the window | 可控制绘制，引入另一套窗口、输入及生命周期管理。Direct rendering control adds a window, input handling and lifecycle management. |

Pi 把主题校验和持久化分开，awesome-pi-themes 用数据分发配色，pi-cc-extensions 提供字形降级。复用 Aleph 现有主题加载器与语义颜色。NSH [应用示例](https://nsh.dev/apps/)显示宿主能绘制不同类型的内容。实现以 [Shell 锁定的 NSH 0.8.0](../../../desktop/nsh-shell/Cargo.toml) 为准，本机上游为 0.9.0。

Pi separates validation and persistence. The theme pack distributes palettes as data and pi-cc-extensions offers glyph fallbacks. Reuse Aleph’s loader and semantic colors. Check the NSH examples against the Shell’s pinned 0.8.0 API. The upstream checkout uses 0.9.0.

## 现有行为与文档差异 / Current behavior and documentation gaps

[主题选择器](../../../interfaces/panel/shell/ThemePicker.tsx)只有三种深浅模式，透明度是 [外观页](../../../interfaces/panel/shell/SettingsAppearance.tsx)的独立选项。`DESKTOP_SHELL.md` 把玻璃效果列为第四档，实施时按代码校正。`TUI_THEMES.md` 描述了 Panel 本地 `/theme`，但当前 `Chat.tsx` 的 `send` 只在通用分发前处理 `/tier` 和模式命令。先为这条路径补回归测试，再接入外观操作。

The picker has three schemes. Translucency is independent despite the fourth glass mode in the Shell reference. The TUI reference describes a local Panel `/theme`, while the current Panel send path handles tier and mode locally before general routing. Capture that gap with a regression test before wiring appearance commands.

## 用户操作 / User operations

以下细节是设计建议。裸 `/config` 打开本地分层选择器，先选 `font` 或 `theme`，再选 `desktop` 或 `tui`。缺值时展示当前值、来源、宿主状态和可选项。支持按键选择、输入带空格的字体名、取消、恢复默认和直接命令。命令名、类别和目标忽略 ASCII 大小写，保留字体和社区主题原文。`font` 为正式拼写，接受 `fond` 作为兼容输入，帮助只展示 `font`。

Proposed details follow. Bare `/config` opens a local picker grouped by category then target. Incomplete commands show the value, source, host status and choices. Support keyboard navigation, spaced font names, cancellation, reset and direct entry. Fold ASCII case for command keywords and preserve names. Accept `fond` on input and advertise `font`.

```text
/config font desktop family "Microsoft YaHei UI"
/config font desktop size 16
/config font desktop size system
/config font tui family "JetBrains Mono"
/config font tui size 14
/config font tui reset
/config theme desktop system
/config theme desktop light cloudLine
/config theme tui jade
/config theme tui reset
```

- `family system` 和 `size system` 仅清除对应字段。`font … reset` 清除该端两项，`theme … reset` 只恢复该端的主题默认值。Panel 选择具体明暗预设同时启用对应模式，单独切模式保留两个预设。`/theme` 保留本端快捷入口和 TUI 的 `list`、`reload`。保留 `ALEPH_TUI_THEME` 启动优先级，显示覆盖来源。
- `family system` and `size system` clear one field. Font reset clears both typography fields on that target. Theme reset restores its theme defaults. Selecting a Panel palette activates its mode. Switching modes keeps both palettes. `/theme` targets the current surface and keeps TUI list and reload. Show the existing `ALEPH_TUI_THEME` startup override.
- Panel 在现有设置 → 外观的文字大小旁加入系统字体、字族输入和字号输入，复用实时预览与现有控件。保留原有五档为快捷选择。只呈现 Panel 字体。字体名为单个非空名称，至多 128 个 Unicode 标量，拒绝控制字符和列表分隔符。按数据传递，禁止拼接成样式、脚本、Shell 命令或任意终端控制序列。
- Add system, family and size controls to Settings → Appearance beside the current size presets. Reuse the existing preview and controls. Show only Panel typography there. Accept one nonempty family of up to 128 Unicode scalars without controls or list separators. Pass it as data and keep it out of generated code, commands and raw escape sequences.
- 建议字号为 8–48 的整数逻辑像素。Panel 数字以 16 为基准换算成一次缩放，16 代表 100%，并非固定所有控件为 16 像素。系统值清除覆盖。五档使用原始精确倍率，避免迁移舍入。TUI 请求字符单元高度，适配器返回实际值或说明不支持。帮助和预览标出单位及倍率。
- Accept integral sizes of 8–48 logical pixels. Panel uses a nominal 16 baseline and applies one proportional scale, preserving hierarchy. System clears the override. Retain exact legacy scale ratios. TUI requests cell height and reports the host result or lack of support. Show units and scale in help and preview.

## 归属与同步 / Ownership and synchronization

1. 复用 [Rust 偏好模型](../../../shared/ui_logic/src/prefs/mod.rs)、[PanelModel](../../../interfaces/panel/src/lib.rs) 与 [TUI 解析器](../../../interfaces/tui/src/tui/slash.rs)。共享 Rust 类型区分目标、操作、系统值与显式值。Desktop 和 TUI 主题分别校验。解析器生成封闭的类型化操作，禁止把任意字段路径传给 `config.patch`。Core 保有状态与授权，客户端只适配输入、存储和绘制。动态可发现的操作复用 Capability 契约，普通外观命令不开放给模型执行。

   Reuse the linked Rust preferences, PanelModel and TUI parser. Represent targets, operations, inherited and explicit values with shared Rust types. Validate theme domains separately. Parse into closed operations. Keep arbitrary config paths out of the interface. Core owns state and authorization. Adapters handle I/O. Use the Capability contract for dynamically discoverable operations and keep local appearance commands out of model tool execution.
2. 原生 Desktop 与 TUI 共享本机同一 `ALEPH_HOME` 下的外观偏好。共享 Rust 模块负责全部校验、迁移和状态变更。Desktop 的宿主调用只转交类型化操作，TUI 在本机调用同一模块。仅允许当前系统用户的本地操作，远端连接不能代写。复用 [路径解析](../../../shared/protocol/src/paths.rs)。两端 `/config` 都能指定这两个本地目标。Desktop IPC 仅接入本机 Core。远程连接不改变目标机器。Web 经 Gateway 运行，`desktop` 指当前浏览器 Panel，沿用客户端本地存储。Web 的 `tui` 目标显示不可用并说明需在本机客户端执行。不同浏览器、不同主目录及远端用户之间不自动同步。

   Native Desktop and TUI share appearance under the same local `ALEPH_HOME`. One Rust module owns validation, migration and mutations. Desktop host calls forward typed operations and TUI invokes the same module locally. Only the current OS user can initiate a local change. Both native command surfaces address either local target. Desktop IPC goes to local Core. Connecting remotely never redirects appearance mutations. Gateway Web uses the browser’s own Panel preferences for `desktop` and explains why `tui` requires a native client. Keep browsers, homes and remote users isolated.
3. 原生只迁移字族、字号和主题。首次读取按字段导入已有 `aleph.panel.prefs.v1`、`tui-theme`，已有新值优先。尚未启动 Panel 时，TUI 写入一项不会抹去以后导入的其他字段。显式重置能阻止旧值复活。快捷键、密度、布局和 PTY 配置保留原位置。导入成功后移除重复写入与失效分支，保留必要的旧值读取。损坏字段单独降级，无法解析的文件保留并报错。

   Migrate native family, size and theme field by field from the existing Panel preferences and TUI theme file. New values win. An early TUI edit must leave other fields importable. Explicit resets survive migration. Preserve keyboard, density, layout and PTY settings in place. Retire duplicate writes and stale branches. Isolate malformed fields and preserve unreadable files with a visible error.
4. 每次变更只提交指定字段。原生跨进程写入加锁、重新读取并原子替换，保留其他目标和未知字段。同一字段最后成功提交生效。当前窗口立即应用，其他运行中的本地客户端收到变更后重新读取，恢复焦点或重新连接时补读。忽略过期异步结果。保存失败可保留会话预览，明确提示仅本次有效。外观读取和命令不依赖模型在线。

   Patch only selected fields. Serialize native writers across processes, reread and replace atomically while preserving other targets and unknown fields. Last successful commit wins per field. Apply locally immediately, notify other live local clients and reconcile on focus or reconnect. Discard stale completions. A failed save may keep a clearly labeled session preview. Appearance works without a model connection.

5. 跨端发起操作时，只回报目标与保存结果，例如“已保存 TUI 字体。实际效果请看各终端。”每个运行中的目标窗口独立回报本窗口的应用结果。未启动的窗口在下次启动读取。保存失败时，跨端操作不更改目标窗口，只有本端操作允许会话预览。无需枚举实例或等待所有窗口回复。验收时同时打开支持与不支持的宿主，验证一个成功不会掩盖另一个的降级。

   Cross-target commands report the target and persistence outcome only. Each live destination reports its own application result. Closed clients read the change on startup. A failed cross-target save leaves destinations unchanged. Only same-target edits can preview unsaved values. Avoid instance discovery and waiting for acknowledgments. Test concurrent supported and unsupported hosts with distinct outcomes.

## 渲染与命令边界 / Rendering and command boundaries

- [Panel 偏好应用](../../../interfaces/panel/shell/prefs.ts)复用 NSH `font-sans`、主题和 `aleph.fontScale`。保留代码、终端和图标的专用字体。系统大小传空值，Web 清除根字号覆盖。字号只应用一次，重新计算换行、差异布局与命中区域。宿主无法核实字体时显示“已请求，实际字体由系统决定”。
- Reuse NSH `font-sans`, theme projection and `aleph.fontScale`. Keep specialized code, terminal and icon fonts. Clear sizing overrides on system reset. Scale once and reflow text, diffs and hit targets. Report an unverified family as requested, with final selection left to the host.
- [TUI 主题](../../../interfaces/tui/src/tui/theme.rs)复用现有校验、加载、热切换和颜色降级。原生跨端调用共用纯 Rust 主题校验，Ratatui 颜色转换留在 TUI。无效主题保留活动配色。缺字或缺字体允许系统回退，禁止静默改写用户偏好。
- Reuse TUI validation, loading, live switching and color fallback. Share pure Rust validation across native callers and keep Ratatui conversion in TUI. Invalid themes leave the active palette intact. Glyph fallback preserves requested preferences.
- 首个拟支持自动应用的独立宿主是可验证的 [Windows 经典控制台](https://learn.microsoft.com/en-us/windows/console/setcurrentconsolefontex)。需确认当前控制台真实可见且直接绘制，记录原值，设置后回读，退出或重置时恢复本次改动。遇到外部修改时保留较新的宿主选择。仅有 [窗口句柄](https://learn.microsoft.com/en-us/windows/console/getconsolewindow) 不能证明支持。Windows Terminal、SSH、复用器、普通内嵌 Shell 或无法确认的宿主均保存偏好并提示当前由宿主控制。提供对应设置指引。未验证成功不得宣称已应用。首版至少一个真实宿主通过应用、回读和恢复测试，只有模拟测试不能验收。
- First target a verified visible classic Windows console. Capture the baseline, apply and read back, then restore owned changes on reset or exit. Respect subsequent external changes. A window handle alone is insufficient evidence. For Windows Terminal, SSH, multiplexers, ordinary embedded shells and unknown hosts, save and explain the host setting. Require a successful apply, readback and restore on at least one real host before acceptance.
- 在 [Panel 发送分支](../../../interfaces/panel/modules/Chat.tsx)和 TUI 普通、排队、强制插入、待回答路径中先识别完整命令词。参数错误也留在本地。保留附件、原问题和运行状态，取消不写入，不将命令当成回答、消息、取消或模型输入。`/configuration` 等其他词保持原路径。关闭选择器后恢复输入焦点。
- Recognize exact local commands before sending, queueing, force insertion and question handling. Keep invalid arguments local. Preserve attachments, active questions and runs. Cancel without writes and restore focus. Other command words retain normal routing.

## 验收与实施顺序 / Acceptance and delivery order

| 顺序 / Order | 可复验结果 / Reproducible evidence |
| --- | --- |
| 1 基线与连线 / Baseline and wiring | 固定语料复现命令误投、旧偏好恢复和切换场景，记录已有行为。Replay commands and preference fixtures before edits. Record existing routing and restoration. |
| 2 类型与迁移 / Types and migration | 双目标互不覆盖、并发写、损坏、重置、只读、环境覆盖、跨进程与重启测试。Test independence, concurrency, corruption, reset, read-only storage, overrides, live propagation and restart. |
| 3 命令与渲染 / Commands and rendering | 同时运行原生 Desktop IPC 与 Gateway Web。核对中英文、窄宽屏、预览、代码字体、主题切换、焦点与实际字号。采集命令未进入聊天的断言及宿主回读。Run both transports concurrently. Check languages, sizes, preview, code, theme, focus and rendered scale. Assert no chat dispatch and capture host readback. |
| 4 清理与测量 / Cleanup and measurements | 移除重复配置路径。固定机器、构建模式、数据集和重复次数，分别测量偏好读取、主题切换、渲染与保存，报告中位数、p95、样本数和代码净变化。Remove duplicate paths. Compare the same workloads and build profile. Report median, p95, sample counts and source deltas. |
| 5 交付 / Delivery | 同步校对 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md)、[TUI_THEMES](../../reference/TUI_THEMES.md) 与 [DESKTOP_SHELL](../../reference/DESKTOP_SHELL.md)，提交可复跑证据与变更。Update the linked references and commit reproducible evidence and changes. |

100 倍性能和代码减半是比较目标。按同一范围报告结果，新增功能单列，禁止用单元测试总耗时替代基准。当前 `shared-ui-logic` 的 `prefs::` 含报告测试 30 项通过，仅作为行为基线。文件命名、锁和通知原语、测试夹具与控件组合由实施者依据已有实现选择。

Treat 100× performance and halving the code as comparison goals. Use matching scopes and report new features separately. The 30 passing preference tests including the report establish behavior only. The builder chooses filenames, lock and notification primitives, fixtures and control composition according to existing conventions.
