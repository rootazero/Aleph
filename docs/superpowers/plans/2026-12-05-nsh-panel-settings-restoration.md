# NSH Panel Settings Restoration Implementation Plan / NSH Panel 设置恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restore General, Appearance, Behavior and Shortcuts with working controls in the shared NSH Panel. / 在共享 NSH Panel 恢复四页及其控件。

**Architecture:** Shell shares the settings registry, layout, effective language and device preferences between both regions. Core owns authorized RPC settings, shared Rust validates device preferences, and NSH handles rendering, keyboards and storage. / Shell 为左右区域共享设置导航、语言和偏好，Core 管理授权设置，Rust 验证设备偏好，NSH 负责渲染、键盘和存储。

**Tech Stack:** NSH 0.8.0, TSX, Rust `shared-ui-logic` and `aleph-panel-ui`, Core JSON-RPC, existing NSH QA. / 使用现役 NSH、Rust、Core RPC 与验证入口。

**Spec:** `docs/superpowers/specs/2026-12-05-nsh-panel-settings-restoration-design.md` (`abfa500761`).

**Execution / 实施记录.** Tasks 1–4 landed in `b02958064e`, `daa1682dea`, `f5598e041a`, and `f05a1b3ce9`. Review and product replay fixes landed in `7e64402c68`, `64d15c52ac`, and `d69be4b821`. Task 5 records the commands, paired samples, and actual coverage. / 前四项、评审和实跑修复均已提交。第五项的命令、配对样本与实际覆盖范围见验收记录。[验收 / Verification](../runs/2026-12-05-nsh-panel-settings-restoration-verification.md)

## Global Constraints / 全局约束

- Historical reference `4cc118298`, before-change baseline `169fc17c1b`, working branch `restore-nsh-panel-settings` in `.worktrees/restore-nsh-panel-settings`. / 使用指定历史树与实现前基线，写入隔离分支。
- Current shared Panel on Desktop and Web, preserving the Capability admission path and existing settings authorizations. / 桌面和 Web 共用现役 Panel，沿用 Capability 与设置授权。
- Core Behavior owns output mode. Device preferences own 50–400 graphemes/s in increments of 10, with missing values defaulting to 100. / 输出模式属 Core，打字速度属设备偏好，步长 10，默认 100。
- The six historical appearance axes reset together. Other preferences survive. / 外观六轴一次性重置并保留其他偏好。
- Record only Panel command chords. / 录入范围为 Panel 命令。
- Bilingual user copy and docs, English code comments. / 用户文案与文档中英双语，代码注释用英文。

## Review Focus / 审查重点

1. Earlier RPC completion after reconnect must leave the current language intact. Task 2 exercises the race. / 连接切换后旧响应不能覆盖当前语言。
2. A version 1 device preference with an invalid added speed must keep its other valid fields. Task 1 exercises independent field recovery. / 无效速度值不能重置其他偏好。
3. A held or repeated key and an inadmissible chord must leave the current command binding in place. Task 4 exercises capture, cancellation and conflict. / 长按、重复或冲突不能改掉现有绑定。
4. Text already loaded from history or a failed run must show immediately, while a successful live backlog honors the speed. Task 1 exercises both paths. / 历史、失败即时显示，流式收尾仍按设定速率。
5. Atomic appearance reset must apply to both regions inside the running app and preserve unrelated keys after restart. Tasks 3 and 5 exercise both checkpoints. / 重置实时覆盖两栏，重启后其他偏好仍在。

## File map / 文件分工

| Files / 文件 | Responsibility / 职责 |
| --- | --- |
| `shared/ui_logic/src/prefs/mod.rs`, `interfaces/panel/src/lib.rs`, `interfaces/panel/shell/{prefs.ts,Shell.tsx}` | Restore, validate and project device preferences. / 恢复、校验并投影设备偏好。 |
| `interfaces/panel/shell/{GatewayGeneral.tsx,GatewayBehavior.tsx,Settings.tsx,SettingsSidebar.tsx,settingsSections.ts}` | Settings data, routes and page composition. / 设置数据、路由与页面组合。 |
| `interfaces/panel/shell/SettingsControls.tsx` | Shared setting groups, rows and choices for recurring layout. / 共享设置分组、行和选项。 |
| `interfaces/panel/shell/commands.ts`, `interfaces/panel/modules/{Chat.tsx,chat/TranscriptList.tsx,chat/MessageBody.tsx,chat/liveTextReveal.ts}` | Captured chord handling and the Chat display path. / 组合键录入与聊天显示。 |
| `interfaces/panel/App.test.tsx`, `interfaces/panel/modules/chat/liveTextReveal.test.ts`, `qa/nsh_prefs/` | Targeted regressions and product replay. / 回归与产品实跑。 |

### Task 1: Device typing speed and live reveal / 设备打字速度与实际流式显现

**Files:** `shared/ui_logic/src/prefs/mod.rs`, `interfaces/panel/src/lib.rs`, `interfaces/panel/shell/{prefs.ts,Shell.tsx,Settings.tsx,GatewayBehavior.tsx}`, `interfaces/panel/modules/{Chat.tsx,chat/TranscriptList.tsx,chat/MessageBody.tsx,chat/liveTextReveal.ts}`, existing Rust preference tests, `interfaces/panel/App.test.tsx`, `interfaces/panel/modules/chat/liveTextReveal.test.ts`.

**Interfaces:** Rust `set_typing_speed(prefs: &mut PanelPrefs, speed: u16) -> bool`, `PanelModel::set_typing_speed(stored: String, speed: u16) -> Option<String>`, TS `Prefs["typingSpeed"]` as `number`, and `createLiveTextReveal(readSpeed: () => number)`. Existing Core behavior DTO and Chat phase selection supply the output mode and reveal phase respectively. / 沿用 Core DTO 与聊天显现阶段。

- [ ] Add `typing_speed_defaults_and_repairs_only_its_field` to Rust tests. Assert version 1 with a custom appearance and no speed restores speed 100. Assert invalid type, 49, 55 and 401 restore to 100 while preserving the appearance. Assert valid 50, 100 and 400 round-trip. / 验证缺失与坏字段独立修复并可往返。
- [ ] Adapt the fixed catch-up test in `liveTextReveal.test.ts` to exercise chosen speed. Assert `50`, `100`, and `400` reveal `5`, `10`, and `40` graphemes over `100ms` with a stable backlog. Assert a speed change applies on the next interval, a successful run drains at the selected speed, split graphemes remain intact, and immediate paths show the complete text. / 使用确定时间和长积压校验速率与即时路径。
- [ ] Run `cargo test --locked -p shared-ui-logic prefs` and `nsh test interfaces/panel` against the new assertions. Expect absent API or behavior differences before implementing them. / 先核对用例能捕获缺失行为。
- [ ] Add `PanelPrefs::typing_speed: u16` with serialized `typingSpeed`, default 100 and independent input validation. Expose the setter and project the value alongside appearance preferences through the existing `PanelModel` wiring. / Rust 统一校验并通过现有视图投影。
- [ ] Thread `typingSpeed` from the Shell preference to Chat, TranscriptList and MessageBody via the existing mounted module props. In `liveTextReveal.ts`, use the accessor to reveal `elapsedMs * readSpeed() / 1000`, retaining the current grapheme boundaries and terminal-state transitions. / 当前模块入口传递速度并保留字素与终态处理。
- [ ] Add the NSH Slider to `GatewayBehavior.tsx` with range 50–400, step 10 and a bilingual value label. Connect it to the shared preference setter and existing queued store writes. Exercise 50 and 400 through UI and assert the Core update payload remains `{ output_mode }`. / 滑块实际连接偏好，Core 请求只含现役输出模式字段。
- [ ] Run `cargo test --locked -p shared-ui-logic prefs`, `cargo test --locked -p aleph-panel-ui`, and `just panel-tsx-test`. Commit the tested behavior change. / 运行相关验证并单独提交。

### Task 2: Effective language and General / 生效语言与通用

**Files:** `interfaces/panel/shell/{Shell.tsx,GatewayGeneral.tsx,Settings.tsx}`, `interfaces/panel/App.test.tsx`.

**Interfaces:** `createGatewayGeneral(chinese: () => boolean, onLanguage: (language: Language) => void)` in `GatewayGeneral.tsx`. Shell calls `connect(next: PanelSdk | null)` when its settings SDK generation changes. Returned operations expose config, status, refresh, update, and reload to the view. / Shell 根据现有 SDK generation 更新连接，共用配置、状态和操作。

- [ ] Extend the existing General RPC coverage in `App.test.tsx`. Assert a configured Chinese locale is used before the first visit to General, `null` uses the host locale, and reconnect clears the prior connection's language. Resolve the first connection's delayed `general_config.get` after the second connection has read another language and assert the second language remains. / 覆盖首次读取、系统语言和陈旧回包。
- [ ] Add a partial reload fixture for `config.reload` and assert the visible failed subsystem and a subsequent General read. Assert denied reads surface a retryable settings status and use host locale for Shell. / 部分成功读回，拒绝时显示可重试状态。
- [ ] Run `nsh test interfaces/panel` with the new entry and race assertions before moving the read. Expect configured locale to appear only after General in the baseline. / 验证当前按页面挂载读取的差异。
- [ ] Create the General state once in Shell using the same `shell:settings` SDK and current generation. Read on connection, invalidate in-flight responses when generation changes, and reuse this state for the existing update, readback and reload operations. Keep OS launch-at-login in `LaunchAtLogin`. / 复用 Core 鉴权与宿主开机启动契约。
- [ ] Run `just panel-tsx-test` and commit the General change. / 验证并提交。

### Task 3: Shared settings layout and appearance / 共享设置布局与外观

**Files:** `interfaces/panel/shell/{SettingsControls.tsx,Settings.tsx,SettingsSidebar.tsx,settingsSections.ts,GatewayGeneral.tsx,GatewayBehavior.tsx,Shell.tsx,prefs.ts}`, `shared/ui_logic/src/prefs/mod.rs`, `interfaces/panel/src/lib.rs`, `interfaces/panel/App.test.tsx`.

**Interfaces:** `SettingsGroup(props)`, `SettingsRow(props)` and `SettingsChoices(props)` in `SettingsControls.tsx` follow NSH child composition, with labels and a choice action keyed by a string identifier. Add `prefs::reset_appearance(prefs: &mut PanelPrefs)`, `PanelModel::reset_appearance(stored: String) -> String`, and `Settings` prop `resetAppearance: () => void`. / 共享组件走现有主题与 NSH 子节点组合。

- [ ] Extend the appearance restart regression. Change each historical axis plus Pixel Companion, a shortcut and diff layout. Reset, assert one updated preference snapshot with six defaults, assert other values remain, restart and recheck. Add a view assertion for the material and accent swatches and live sample controls. / 覆盖重置原子性、预览和重启保留。
- [ ] Run the targeted Rust and NSH tests before the reset control is introduced. Expect the reset action to be missing. / 先验证缺失路径。
- [ ] Use `Appearance::default()` for the six historical axes in one snapshot. Keep the current Pixel Companion value, diff layout and command bindings. Apply the snapshot through the existing Shell projection and persisted write. / 重用默认值与现有写入队列。
- [ ] Add shared settings group, row and choice layout where the four pages repeat structure. Retain the route registry used by wide and inline sidebars, preserve selection, focus and search, and apply current theme classes. / 两种布局沿用同一注册表与主题。
- [ ] Add material and accent swatches from the option definitions and a live sample using NSH buttons, tag and input. Wire the bilingual reset action to the atomic snapshot. Retain all current appearance options. / 恢复历史样例、色板与重置功能。
- [ ] Run `cargo test --locked -p aleph-panel-ui` and `just panel-tsx-test`. Verify a large and a narrow screenshot during Task 5 and commit the shared settings and appearance change. / 核对宽窄布局并提交。

### Task 4: Panel shortcut recording / Panel 快捷键录入

**Files:** `interfaces/panel/shell/{Settings.tsx,commands.ts}`, `interfaces/panel/App.test.tsx`.

**Interfaces:** Add `recordedChord(event: KeyEvent, apple: boolean): string | null` in `commands.ts`. Feed the raw chord to the same canonical parser and binding actions used by the text editor. / 事件录入与文本输入共用规范化与绑定路径。

- [ ] Extend the rebound and conflicting-shortcut tests with an active recording target. Record `mod+j` for a supported command, assert it doesn't dispatch during recording, save and assert it dispatches afterward. Assert Escape, a repeat, a modifier-only event and a conflicted save preserve the prior binding. Assert text entry and restore-default still work. / 覆盖捕获期间、冲突、取消及保存后实际触发。
- [ ] Run `nsh test interfaces/panel` before adding the recording path. Expect the capture action to be absent. / 先检查用例能定位录入缺口。
- [ ] Add an explicit recording action to `ShortcutEditor`, with focus and `captureKeys` lifecycle scoped to the active editor. Use platform key events to build the chord with the existing spelling for primary modifier and letters, digits and special keys. Ignore repeats and modifier-only events and restore focus on exit. / 使用 NSH 平台键盘事件并限制焦点范围。
- [ ] Keep use of the existing parsing, conflict and reserved key checks. Reject an invalid draft without replacing the active keybinding. Surface binding failure in the editor with the existing feedback. / 拒绝无效草稿并保留原命令。
- [ ] Run `just panel-tsx-test` and commit shortcut recording. / 验证并提交。

### Task 5: Product replay, measurements, and reference docs / 产品实跑、测量与参考文档

**Files:** `qa/nsh_prefs/{README.md,windows-settings.py,web-settings-restoration.cjs}` for the real replay, `docs/reference/{FEATURE_LOCATOR.md,DESKTOP_SHELL.md}`.

**Interfaces:** Existing `just panel-tsx-test`, `just panel-tsx-web`, `just shell-tsx-dev`, the pinned NSH runtime and the isolated Core used by `qa/nsh_prefs/run.py`. / 复用现有 NSH 与隔离 Core 的验证入口。

- [ ] Before comparing builds, record baseline test results on `169fc17c1b`, CLI version, OS, viewport, authorization role and whether builds and assets are cached. Use the worktree baseline and final build on the same test host. / 在同宿主记录配对条件、基线和缓存状态。
- [ ] Run the active Desktop and Web UIs against an isolated Core. Run the four Settings routes in both languages, wide and narrow, light and dark. Record screenshots of each page and check General readback, every appearance axis and reset, speed endpoints and instant path, chord capture and invocation, and restart persistence. Run an unprivileged settings check and a Capability discovery or activation smoke test. / 桌面与 Web 走真实入口并覆盖授权、重启和 Capability。
- [ ] Measure navigation to first interactive control with a monotonic clock and the same trigger and enabled-state probe on each build. Record the first sample and at least five warmed iterations. Report median and min–max. For the speed slider, compare an equal deterministic streamed reply across 50, 100, 400 and immediate display in the running Panel. / 测量同行为、同数据的导航与流式显现。
- [ ] Report production LOC from a baseline-to-final `git diff --numstat` over the same production paths, counting net and changed lines separately. Count test and doc edits separately. Record the actual speed ratio and LOC ratio and any unavailable measurement in the verification report. / 如实记录实测比例和未完成测量。
- [ ] Run `just panel-tsx-test`, targeted Rust tests and the affected NSH shell check. For recurring failures, prefer a representation fix, then static checks, then reproducible automated verification. / 选择可持续的最小回归防线。
- [ ] Update `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_SHELL.md`, and affected QA instructions with current entrypoints, ownership, historical comparison, commands, results and comparable timings. Commit verified changes on `restore-nsh-panel-settings` and check status of that worktree and `main`. / 更新双语参考与运行证据，在隔离分支交付。
