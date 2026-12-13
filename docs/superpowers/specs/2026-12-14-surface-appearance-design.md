# Desktop 与 TUI 的独立外观设置 / Independent Desktop and TUI appearance

2026-12-14 · Aleph `73d303f437` · 已批准 / Approved

## 目标与边界 / Intent and scope

用户可以让 Desktop 和独立 `aleph-tui` 使用不同的字体、字号与主题。未指定字体或字号时，每项独立跟随系统或终端宿主。设置一端、重置一项或切换主题都保留其余选择。独立 TUI 与 Panel 中的内嵌终端是两个渲染目标。现有内嵌终端设置保持原义。

Desktop and standalone `aleph-tui` each own a font family, size, and theme. Each unset font field inherits from the system or terminal host. A theme change preserves typography. The embedded terminal retains its own settings.

用户已选定按宿主能力应用 TUI 字体、同机同一用户可跨端设置、远程和 Web 仅改当前客户端、本机共享偏好。下文的语法、取值范围、迁移方式和首批适配器是设计建议。范围排除跨设备同步、安装字体、改写终端全局配置、增加专用终端窗口和重写聊天传输。

The user chose host-dependent TUI support, same-user local cross-client editing, current-client edits only for remote and Web sessions, and shared local preferences. Syntax, limits, migration, and the initial adapters are proposed here. Account sync, font installation, global terminal changes, a dedicated terminal window, and chat transport changes are outside scope.

## 方案选择 / Approaches

| 方案 / Approach | 选择依据 / Trade-off |
|---|---|
| 本机共享偏好，已选 / Shared local preferences, selected | 同一用户的两个原生客户端能在对端关闭时更新设置。共享 Rust 层负责协调更新与通知。 / Either native client can edit settings while the other is closed. Shared Rust code coordinates writes and notifications. |
| 本机 Core 通过 IPC 管理 / Core over local IPC | 集中校验与事件分发，但跨端编辑依赖运行中的 Core，TUI 还需额外的 IPC 写入路径。 / Central validation and events require a running Core and a separate IPC write path for the TUI. |
| 完全分开存储 / Isolated client stores | 沿用现状成本最低，但无法从一端设置另一端。 / Minimal change, but it cannot support cross-client edits. |

## 用户操作 / Interaction

Panel 在「设置 → 外观」保留深浅模式、两套色板、透明度、五档缩放和实时预览，增加界面字体、精确字号和各自的系统默认选项。字号在跟随系统、已有比例和固定点数中单选。代码块、图标和内嵌终端的显式字体不被覆盖。外观重置包含新增字体字段，保留像素伙伴、快捷键、工作区和 TUI 设置。设置页不显示独立 TUI 字体控件。

Panel **Settings → Appearance** retains color mode, light and dark palettes, translucency, five scale presets, and preview. Add a UI family and point size with independent system defaults. Size selects exactly one of system, scale, or points. Respect explicit code, icon, and terminal faces. Reset includes the new fields and preserves the pixel companion, shortcuts, workspace, and TUI. TUI typography is command-only.

```text
/config
/config font desktop family "Noto Sans CJK SC"
/config font desktop size 13
/config font desktop size system
/config font tui family "JetBrains Mono"
/config font tui size 14
/config font tui reset
/config theme desktop system
/config theme desktop dark
/config theme desktop dark andromeda
/config theme tui jade
/config theme tui reset
```

- `/config` 列出当前可用分类、目标、保存值和生效状态。`/config font tui` 等不带修改项的命令只查询。分类从 `font` 和 `theme` 起步。规范拼写为 `font`，兼容输入 `fond` 和目标 `panel`。保留 TUI `/theme` 的选择、列表与重载。 / Bare commands report available categories, targets, saved values, and application status. Accept `fond` for `font` and `panel` for `desktop`. Keep the TUI `/theme` picker, listing, and reload.
- `family system` 恢复继承。`size` 接受 `system` 或 6–72 整数点，Desktop 另接收原有缩放档名。`font … reset` 只重置字体与字号。`theme desktop light|dark [palette]` 同时校验模式和可选色板，`system` 保留两套色板。主题重置仅恢复该端的主题默认值。TUI 沿用 `amber` 和社区 JSON。 / Family and size can inherit independently. Accept 6–72 whole points and existing Desktop scale names. Reset only the named category. Validate a mode and its optional palette together. System mode retains both palettes. Keep Amber and community JSON for TUI.
- 只有用户直接提交的完整单行命令触发操作。按完整首词匹配，在发送、追问、排队、抢占和问卷回答之前处理。语法错误、未知目标和禁止的跨端操作留在本地，不触发模型、取消运行或消费附件。多行粘贴、代码块、模型输出、远程事件和历史回放不执行设置。 / Match a complete command word on direct single-line submission before chat, follow-up, queue, interrupt, or questionnaire routing. Invalid commands stay local. Preserve pending files and prompts. Never execute pasted blocks, model output, remote events, or history replay.

## 所有权与连接 / Ownership and connections

`shared/ui_logic/src/prefs` 中的 Rust 类型统一解析为查询或按目标区分的变更。Desktop 沿用 `Appearance`、`FontScale` 和 `theme_tokens`，字号为互斥枚举。TUI 复用主题名和文件校验，绘制所需的 Ratatui 类型留在 TUI。与文件系统、宿主和连接有关的操作放在本机 Rust 适配层。Panel 设置页、主题按钮、命令和 TUI `/theme` 汇入相同的按字段变更逻辑。解析器只接受已知动作、有限长度的单个字体名和合法字号，拒绝控制字符及宿主参数注入。禁止把字体名拼成 shell 命令、CSS 规则或终端控制序列。

Parse queries and target-specific changes in shared Rust preferences. Retain Desktop `Appearance`, `FontScale`, and `theme_tokens`. Represent size choices as a sum type. Share TUI theme validation while keeping Ratatui rendering types in the TUI. Native adapters own files, host calls, and connection checks. Route all editors through the same field operations. Bound family names, reject control characters, and encode each host argument as data.

| 入口 / Client | 可操作范围 / Allowed scope |
|---|---|
| 本机 Desktop IPC / Local Desktop IPC | Desktop 与 TUI，宿主从实际 `Target::Local` 判定。 / Both targets, based on the native connection. |
| 同机 TUI / Local TUI | 两端。聊天仍走现有 Gateway。跨端需验证本机同用户实例身份，结合现有本地 IPC 与连接实例信息，不能只相信环回地址。 / Both targets when the local same-user instance matches the connection. Keep Gateway chat. A loopback URL alone gives no authority. |
| Web、远程、身份无法确认 / Web, remote, or uncertain | 只读写本端。Web 的 `desktop` 指当前浏览器 Panel。远程 Desktop 的 `desktop` 指本地窗口，TUI 的 `tui` 指当前终端。 / Current target only. Web edits the browser Panel. Remote Desktop edits its local UI. TUI edits its own local preferences. |

用户确认，同一台机器上使用相同 Aleph 用户目录的同类原生窗口共享设置。远程 Desktop 的本端修改会同步给本机其他 Desktop 窗口。TUI 同理。连接目标决定能否跨端操作，不参与本机偏好的存储键。Web 仍以浏览器的存储范围为界。

The user confirmed that native windows of the same kind sharing one local Aleph home share changes even when connected to different servers. Connection targets limit cross-client operations. They do not partition local settings. Browser storage keeps its existing scope.

每次操作在原生边界复核范围。目标切换或断线时丢弃旧连接的待处理跨端请求。浏览器不得读取本机偏好文件、枚举对端主题或发送远程配置补丁。外观属于用户界面偏好。当前没有对 Agent 或其他系统开放的管理操作。复用现有宿主能力声明和调用白名单。将来若需外部发现和管理，须走 Capability 契约。Gateway 网络能力关闭时本机 Desktop 仍可启动并设置外观。

Check scope at the native boundary. Invalidate queued cross-client edits on disconnect or target changes. Keep browser storage local. Expose no remote config patch, agent command, or peer listing. Use the existing host capability declarations and allowlist. External management would require a Capability contract. Desktop must start and edit preferences with Gateway networking disabled.

## 持久化与并发 / Persistence and concurrency

1. `aleph_protocol::paths::aleph_home()` 下按目标保存版本化的外观偏好。Desktop 将参与外观重置的字段放在同一记录，含字体、字号、模式、深浅色板、透明度、圆角和密度。一次重置只提交一次。像素伙伴与其他无关设置仍由 `aleph.panel.prefs.v1` 持有。Web 保留原有完整浏览器存储。TUI 导入旧 `tui-theme`，保留 `ALEPH_TUI_THEME` 启动优先级、社区文件和失败诊断。 / Use one versioned local record per target. Keep all fields affected by Desktop appearance reset in one commit, including translucency, roundness, and density. Keep the pixel companion and unrelated settings in NSH. Preserve full Web storage. Import the legacy TUI choice and honor the startup override and community files.
2. 迁移按字段补缺。对端首次写入先于原端启动时，缺失项仍从旧值导入。显式恢复系统值与未迁移字段必须可区分。只有成功提交后才切换读取来源。移除原生已迁移字段的重复写入，保留旧格式读取与浏览器导入。 / Seed absent fields only. Distinguish reset from missing so a cross-client edit before first launch survives import. Switch authority after successful commit. Retire duplicate native writes and keep legacy readers.
3. 每端用稳定的独立锁保护读取最新版本、合并字段与原子替换。无变化不写盘。不同字段同时更新都保留，同字段以最后成功提交为准。版本随提交递增。目录监听合并重复通知，重读最新版本，忽略过期回调。恢复焦点和重连时补读。释放窗口或会话时取消监听。 / Lock a stable sidecar per target. Merge into the latest record and replace atomically. Skip no-ops. Preserve concurrent disjoint edits and let the last committed value win for a field. Coalesce directory events, reconcile on focus and reconnect, and discard stale revisions. Release subscriptions on disposal.
4. 损坏文件或未知新版本不得被默认值静默覆盖。保留最近有效值并报告恢复方式。写失败须区分未保存和仅本次生效。跨端写成功只表示已保存，只有接收端的宿主可以确认应用结果。 / Preserve the last valid state on corruption or unknown versions. Report persistence failures separately from session-only changes. Only a receiving host can confirm rendering.

## 字体应用 / Font application

Desktop 从 `interfaces/panel/shell/prefs.ts` 的 `applyPrefs` 进入现有 NSH 主题与宿主调用。复用 `desktop/nsh-shell/src/panel_surface` 三平台字号缩放与 `interfaces/panel/web/host.js`。按实际锁定的 NSH 0.8 API 核查界面字体继承、输入框和测量缓存。系统默认撤销覆盖。固定字号按宿主逻辑点换算，Web 用 CSS `pt`。不把固定点数写成假定系统为 16px 的比例。缺字体时保留选择，回退到系统字体并区分无法确认和确认缺失。按宿主实际应用的倍率更新 `fontFactor`，让聊天、设置页和社区页签的 `fontScale` 同步。保持社区协议现有数字类型，不向插件公布本机字体清单。验证中文、等宽文本、图标、换行和缩放后布局。

Extend `applyPrefs`, the native scale handlers, and Web host. Verify inheritance, text inputs, and measurement caches against pinned NSH 0.8. Clear overrides for system defaults. Use host logical points and CSS `pt` for explicit sizes. Preserve unavailable choices and distinguish fallback from an unverified result. Project the applied `fontFactor` into layout and the existing numeric community `fontScale` without publishing local font lists. Check CJK, monospace text, icons, wrapping, and layout.

TUI 默认不发字体指令。宿主按字体和字号分别报告可热切换、需重开或不可控制。只有能验证作用域和恢复条件的适配器才允许热切换。首个启动参数适配目标为本机 Linux foot。提供显式重开操作，使用单窗口参数和现有会话恢复路径，禁止自动关掉旧窗口或在参数中传凭据。仅在能保留未指定字段时应用单项。SSH、复用器、未知终端或无法保留另一字段时，保存并说明限制。按相同标准评估 macOS 和 Windows，逐平台列出验证结果。不得把仅通过配置解析的终端标为已渲染。

The TUI sends no font overrides by default. Report live, reopen-required, or unavailable per field. Require scoped, reversible host support for live changes. Start with single-window launch arguments for Linux foot. An explicit reopen action preserves the session and the old window. Never pass credentials in arguments. Preserve unspecified fields or report the limitation. Save preferences with an explanation on unsupported hosts, SSH, or multiplexers. Apply the same checks on macOS and Windows. Config parsing alone proves no rendering claim.

## 审阅后的设计取舍 / Proposed decisions after review

以下三项由设计者提出，供批准时核对。

- Desktop 固定字号以正文为基准。标题、标签和元信息保持比例，显式固定大小的图标保持原尺寸。验收时比较同屏正文和小字的实际排版。 / Use body text as the Desktop point-size reference. Preserve heading and caption ratios and fixed icon sizes. Verify body and caption layout together.
- 先验证锁定的 NSH 0.8。优先复用现有主题、样式和宿主接口。当前范围允许修改 Aleph 自有适配层。若平台无法实现某个值，明确返回不支持并保留原有效果，记录未达标项和最小复现。升级 NSH 或修改其第三方源码需另行评估。Windows 本地 IPC 继续遵循现有 Named Pipe 验收门槛。 / Test pinned NSH 0.8 first. Extend Aleph adapters within scope. Report unsupported values and retain the prior rendering with a reproducer for any gap. Assess NSH upgrades or upstream patches separately. Keep the existing Windows Named Pipe acceptance gate.
- `ALEPH_TUI_THEME` 只影响启动选择。启动后的显式主题命令或更新的主题提交覆盖启动值。字号变更、重读同一版本和焦点恢复不修改主题。再次启动时重新评估环境变量。 / Evaluate `ALEPH_TUI_THEME` at startup. Later explicit theme commands and newer theme selections take effect. Font-only writes, duplicate notifications, and focus refreshes preserve the active theme. Reevaluate the environment on restart.

## 验收与清理 / Acceptance and cleanup

- 基线 `73d303f437` 与最终提交同机、同构建模式、同数据交错测量。每项至少五对独立运行，记录样本量、预热、p50、p95、峰值内存和原始日志。分别测原有主题切换、外观恢复、字号应用、重复无效写入和空闲监听。新增命令与跨端通知只报绝对耗时。对比同范围生产行数，单列测试、文档、生成物和移动代码。100 倍提速与减半均为待验证目标。 / Interleave at least five paired runs of existing paths under matched conditions. Retain logs, counts, warmup, latency distributions, and peak memory. Report new paths separately. Compare production lines over matching scope. Treat 100× speed and half the code as targets pending evidence.
- 自动化验证解析错误、非法组合、迁移顺序、重复提交、并发冲突、写失败、损坏恢复、订阅释放、远程拒绝、命令不进入聊天、旧主题和覆盖优先级。用真实浏览器、原生窗口和终端验证设置、生效、重开和重置。 / Automate parsing, migration order, conflict, persistence, lifecycle, scope, chat isolation, and legacy theme behavior. Verify rendering and restarts in actual clients.
- 同一 Core 先禁用网络启动 Desktop IPC，启用 `gateway:network` 后并行运行 Web 与 Desktop，禁用后继续验证 IPC。覆盖同用户 TUI 与远程连接。无可运行宿主的平台列为未验证。 / Start Desktop over IPC with networking off. Enable Gateway, run Web and Desktop concurrently, then disable networking and recheck IPC. Include local and remote TUI sessions. Mark unavailable platforms unverified.
- 更新 `docs/reference/FEATURE_LOCATOR.md`、`DESKTOP_SHELL.md` 和 `TUI_THEMES.md`，校对命令、迁移、宿主限制与测试入口。修正原文将玻璃列为第四种模式的旧说明。删除重复解析、写入和失效监听。具体锁库、监听后端与控件布局由实施者在现有依赖内优先选择。 / Update reference routing, actual modes, commands, migration, host limits, and tests. Remove duplicate parsing, writes, and stale listeners. The builder chooses locking, watching, and layout using existing facilities where possible.
