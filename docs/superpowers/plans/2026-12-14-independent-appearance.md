# Independent Desktop and TUI Appearance Implementation Plan / 桌面与 TUI 独立外观实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让用户分别设置两端的字体和主题，知道每次更改是否保存、在哪里生效。Edit typography and themes independently and distinguish saving from application.

**Architecture:** 共享 Rust 偏好模型解析本地操作并校验、迁移和合并字段。原生用户共享本机存储，Web 仅访问浏览器自己的 Panel 偏好。Shared Rust logic owns preference transitions. Hosts adapt storage and rendering. Desktop IPC and Gateway Web keep their existing transports.

**Tech Stack:** Rust 1.99, serde, NSH 0.8.0, TSX, Ratatui, Crossterm, Windows Console, repository QA drivers.

**Spec:** [已批准的设计 / Approved design](../specs/2026-12-14-independent-appearance-design.md) at `07ec5c6bfa`. Read both documents before implementation. 实施前同时阅读两份文档。

## Global Constraints

- 只在 `.worktrees/appearance-split` 的 `feature/appearance-split` 操作。Keep all implementation and evidence in the isolated worktree. Use per-task commits and explicit paths. Keep product comments English and documents bilingual.
- 原生同一 `ALEPH_HOME` 共享两端偏好，Web 仅管理本浏览器 Desktop。Retain local authorization. No arbitrary `config.patch`, chat dispatch, remote machine writes, external global font edits or changes to `policies.terminal`.
- 字体名 1–128 个 Unicode 标量，字号 8–48 整数，Panel 基准 16。Preserve `0.9`, `1`, `1.1`, `1.25`, `1.4` exactly. System clears overrides. Keep Amber, existing theme validation and `ALEPH_TUI_THEME` startup precedence.
- 执行顺序为 6 的基线准备与采样 → 1 → 2 → 3、4 并行 → 5 → 6 的集成与交付。先在 QA 驱动加入 `--mode baseline` 和独立的 `ALEPH_HOME`，按现有字段校准旧脚本，保留基线二进制与哈希，然后才能改产品代码。Run Task 6's fixture preparation and baseline first, then 1, 2, independent 3 and 4, 5 and the remainder of 6. Record baseline binaries and hashes before product edits.
- 按用户要求分工。After shared contracts land, isolate independent Panel and TUI deliverables, review their diffs and merge by path. Keep one writer per worktree. Run Desktop IPC and Gateway Web together for functional checks. Benchmark each independently.

## Review Focus

1. TUI 先写一项，再首次启动 Desktop，未改字段仍可导入。Early native writes must preserve pending imports and explicit resets (Task 2).
2. 命令带附件或处于待回答、排队和强制插入中，不能误发送。Local commands preserve drafts, runs and pending questions (Tasks 3–4).
3. 跨进程并发提交和乱序回调不能回滚新状态。Reread under lock and ignore stale results (Tasks 2–3).
4. 家族名含空格、中文、控制符，或字号越界。Preserve legitimate names and reject unsafe or ambiguous inputs (Task 1).
5. 伪控制台、宿主替换字体或用户另行修改设置。Never claim unverified application or undo a later external edit (Task 5).

---

### Task 1. 共享类型、解析与校验 / Shared operations

在共享 Rust 模块识别完整命令词并生成带类型的编辑操作。纯数据校验只保留一份，Ratatui 专用颜色转换留在 TUI。

**Files:** Extend `shared/ui_logic/src/prefs/{mod,appearance}.rs`. Add `shared/ui_logic/src/prefs/{command,tui_theme}.rs`. Extract pure palette parsing from `interfaces/tui/src/tui/theme.rs`, retaining built-in JSON under `interfaces/tui/themes/`. Test in those modules.

**Interfaces:** Consume `prefs::set_appearance` and the existing `ThemeDocument` validator. Export `parse_config(text: &str, local: Surface) -> Option<Result<ConfigAction, ConfigError>>`, `apply_edit(prefs: &mut AppearancePrefs, edit: Edit) -> Result<(), ConfigError>` and `parse_palette(name: &str, json: &str) -> Result<PaletteData, String>`. `Surface` is `Desktop | Tui`. `ConfigAction` is `Browse | Edit | ReloadTui` with typed payloads. `Edit` binds its target to valid font or theme values. Keep families and sizes validated at deserialization too.

- [ ] 写测试 / Add `appearance_command_boundaries` with `assert!(parse_config("/configuration", Surface::Tui).is_none())`, `assert!(parse_config("/config font tui size 49", Surface::Tui).unwrap().is_err())`. Cover 7, 8, 48, decimals, 128/129 scalars, empty names, control characters, comma, quotes, mixed case, `fond`, `system`, `reset`, `/theme list`, `/theme reload`, community JSON and partial picker input. Assert changing one field leaves all unrelated fields equal.
- [ ] 复现 / Run `cargo test -p shared-ui-logic --no-default-features --lib prefs::` before wiring. Expect a missing parser or wrong boundary result. Capture the old behavior on `dc13659a00` before edits using Task 6's fixtures.
- [ ] 实现 / Implement the three functions. Recognize exact command words before tokenizing arguments. Preserve case in names. Keep `FontScale` presets and add a bounded custom size, computing `px / 16.0` once. Use existing Panel scheme and altitude enums. Share palette validation, leaving terminal color conversion in Ratatui.
- [ ] 验证 / Rerun with `-- --include-ignored` and run `cargo test -p aleph-tui --lib theme`. Require all selected tests green, including the original 30 preference cases.
- [ ] 提交 / Commit `feat(prefs): type local appearance edits and share palette validation`.

### Task 2. 本机持久化与通知 / Native persistence

按字段区分尚未导入、已显式重置及自定义值。加锁后读取最新版本并原子替换，监听父目录，防止替换文件后漏掉后续变更。损坏的文件不得被默认值覆盖。

**Files:** Add `shared/ui_logic/src/prefs/native.rs` and `shared/ui_logic/tests/native_appearance.rs`. Update `shared/ui_logic/{Cargo.toml,src/prefs/mod.rs}`, `desktop/nsh-shell/Cargo.toml`, `interfaces/tui/Cargo.toml` and `Cargo.lock`. Gate native I/O behind `native-prefs` and exclude it from browser builds.

**Interfaces:** Consume Task 1 and `aleph_protocol::paths::aleph_home()`. Expose `AppearanceStore::open(home: PathBuf) -> Self`, `snapshot(&self, legacy: Option<&PanelPrefs>) -> Result<Snapshot, StoreError>`, `commit(&self, edit: Edit) -> Result<Snapshot, StoreError>` and `watch(&self, wake: impl Fn() + Send + 'static) -> Result<notify::RecommendedWatcher, StoreError>`. `Snapshot` carries a monotonic revision and both target projections. No RPC accepts a caller-supplied path.

- [ ] 写测试 / In `native_appearance.rs` add `early_tui_edit_then_panel_import`, `reset_survives_restart`, `concurrent_processes_keep_both_targets`, `invalid_file_is_preserved` and `watch_survives_atomic_replace`. Assert `assert_eq!(after.desktop.size, before.desktop.size)` after editing TUI, and `assert_eq!(after.tui.family, None)` after resetting and reimporting. Exercise unreadable storage, malformed fields and unknown keys.
- [ ] 复现 / Run `cargo test -p shared-ui-logic --no-default-features --features native-prefs --test native_appearance`. Expect missing feature first, then failing restoration assertions before merging fields.
- [ ] 实现 / Store `appearance-v1.json` under local home. Lock a stable sibling with `File::lock`, reread, validate and persist a same-directory temporary file atomically. Distinguish absent, reset and explicit fields during import from `aleph.panel.prefs.v1` and `tui-theme`. Watch the parent via existing `notify` 8.2, filter by path and reconcile revisions on focus. No polling in the render loop.
- [ ] 验证 / Repeat the test above with `--locked`. Verify `cargo test --locked -p shared-ui-logic --no-default-features --lib prefs::` still passes without the native feature.
- [ ] 提交 / Commit `feat(prefs): migrate and synchronize local appearance per field`.

### Task 3. Panel 设置和命令 / Panel controls and routing

设置、命令和主题快选共用一条更新路径。原生调用本机宿主，Web 使用现有浏览器存储队列，拒绝操作本机 TUI。检查字体回退、缩放一次生效、预览、焦点恢复和过期回调。

**Files:** Update `interfaces/panel/src/lib.rs`, `interfaces/panel/shell/{prefs.ts,Shell.tsx,SettingsAppearance.tsx,sdk.ts}`, `interfaces/panel/modules/Chat.tsx`, `desktop/nsh-shell/src/panel_host.rs`. Add `desktop/nsh-shell/src/panel_host/appearance.rs`. Extend `interfaces/panel/App.test.tsx`, `interfaces/panel/web/host.test.mjs` and the Shell module tests. Reuse `interfaces/panel/web/host.js` and `desktop/nsh-shell/src/panel_surface/` scaling bridges.

**Interfaces:** Consume Tasks 1–2. Expose `PanelModel::appearance_command(stored: String, text: String, native: bool) -> JsonValue` and `handleAppearanceCommand(text: string): Promise<boolean>` on the Panel SDK. Return `true` for all recognized local words, including errors. Bind typed native host requests `aleph.appearance.read` and `aleph.appearance.edit` plus `aleph.appearance.changed` invalidation in the local Shell. Use the existing browser storage queue for Web.

- [ ] 写测试 / Add `appearance commands stay local`, `late save cannot undo reset`, `web rejects tui without RPC` and `size applies once`. Assert `expect(sent.length).toBe(0)` for `/theme`, bad `/config`, force insert, queued drafts, questions and attachments. Test cancellation, focus restoration, slash completion, missing family, native import and `expect(root.style.fontSize).toBe("")` after system reset.
- [ ] 复现 / Run `just panel-tsx-test` and demonstrate the old generic send path or missing control. Record the old picker and Web root-size behavior.
- [ ] 实现 / Route before `sendMessage` and mode dispatch. Use the shared parser and picker for incomplete commands. Wire the existing preview, settings, scheme picker, `font-sans` and `aleph.fontScale` through one projection. Display saved, preview-only and unverified states. Keep code, icons and PTY fonts unchanged. Reject stale revisions. Stop writing duplicate native appearance fields into device storage after import.
- [ ] 验证 / Run `just panel-tsx-test`, `cargo test --locked -p aleph-panel-ui`, `just panel-tsx-bundle` and `cargo test --locked -p aleph-nsh-shell --features tsx-panel appearance`. Require passing tests, type checks and style guard. Verify tests were selected.
- [ ] 提交 / Commit `feat(panel): share native and web appearance settings with local commands`.

### Task 4. TUI 命令与选择器 / TUI commands and picker

扩展现有主题选择器，输入命令时优先于对话、排队和强制插入处理。跨端编辑仅报告保存结果，目标窗口各自回报是否生效。迁移到新存储后删除旧写入路径。

**Files:** Update `interfaces/tui/src/tui/{slash,commands,keys,theme,render,mod}.rs`, `app/mod.rs`, `widgets/theme_picker.rs` and `theme_picker_tests.rs` beneath `interfaces/tui/src/tui/`. Add `interfaces/tui/src/tui/appearance.rs`.

**Interfaces:** Consume Tasks 1–2. Map `parse_input` to a local typed action. Implement `execute_appearance(state: &mut AppState, action: ConfigAction)` and `refresh_appearance(state: &mut AppState, snapshot: Snapshot)` in `appearance.rs`. Use the existing picker focus and `execute_local_command` route.

- [ ] 写测试 / Add `config_is_local_in_every_input_route`, `cancel_keeps_question_and_draft`, `remote_target_reports_save_only` and `theme_reload_preserves_last_valid_palette`. Assert `assert_eq!(state.messages.len(), before)` for commands and `assert_eq!(current_theme_name(), previous)` after invalid reload. Cover `ALEPH_TUI_THEME`, reset, corrupt legacy data and unsaved previews.
- [ ] 复现 / Run `cargo test -p aleph-tui --lib config_is_local_in_every_input_route`. Expect local classification to fail before routing.
- [ ] 实现 / Share exact-word handling across normal, dialog, queue and force paths. Reuse picker focus for category, target, values and cancel. Apply local theme changes with existing validation. Preserve `/theme` syntax and remove the superseded `remember_theme_at` write after migrating callers. Watch changes and invalidate affected views only. Keep destination feedback local to each instance.
- [ ] 验证 / Run `cargo test --locked -p aleph-tui --lib`. Confirm the command cases, picker keyboard and rendering tests ran and passed.
- [ ] 提交 / Commit `feat(tui): route appearance commands locally and synchronize preferences`.

### Task 5. 真实控制台字号与恢复 / Console application and restoration

仅在可确认的经典控制台设置并回读字体，退出时只恢复自己改动的值。伪控制台、SSH 和复用器需要说明限制。验收至少包含一个真实宿主的更改、回读、重置和退出恢复记录。

**Files:** Add `interfaces/tui/src/tui/console_font.rs`, integrate with `interfaces/tui/src/tui/{mod,appearance}.rs` and target-specific `interfaces/tui/Cargo.toml`. Add `qa/nsh_prefs/console_font.py`. Reuse `windows-sys` 0.61.

**Interfaces:** `ConsoleFont::capture() -> Self`, `apply(&mut self, family: Option<&str>, size: Option<u8>) -> FontOutcome`, `restore(&mut self) -> FontOutcome`. Distinguish applied with readback, unsupported, substituted and failed. Only restore an owned value.

- [ ] 写测试 / Add `pseudoconsole_is_unsupported`, `substitution_is_not_success`, `external_edit_wins`, `reset_restores_baseline` and `drop_restores_owned_change`. Check `assert_eq!(host.current(), external)` after a simulated external edit and exit. Test a name too long for the native face buffer without truncation.
- [ ] 复现 / Run `cargo test -p aleph-tui --lib console_font`. In an isolated classic console capture the initial family and height and demonstrate no prior change after the command.
- [ ] 实现 / Require direct visible classic console ownership and exclude SSH, multiplexers, redirected output and pseudoconsoles. Read current font, set bounded values and read back. Reflow on size change. Restore on reset, normal exit and unwinding, leaving subsequent external edits alone. Give host-specific guidance elsewhere.
- [ ] 验证 / Rerun console tests and `cargo build --locked -p aleph-tui`. Run `python qa/nsh_prefs/console_font.py --tui target/debug/aleph-tui.exe --out .superpowers/appearance/console`. Require genuine changed readback, reset and exit restoration plus unsupported-host evidence. Mocks alone cannot pass.
- [ ] 提交 / Commit `feat(tui): apply and restore verified classic console typography`.

### Task 6. 双通道实测与交付 / Both transports and delivery

本项的前两步先于产品代码执行。Desktop IPC 和 Gateway Web 并行验证功能，再分开运行性能回放。每项预热 5 次、采集 30 次，报告中位数、p95、错误和同范围代码量变化。没有可比基线的新增操作单列。

**Files:** Extend `qa/nsh_prefs/{windows-settings.py,web-prefs.cjs}` and add `qa/nsh_prefs/appearance.py`. Update `docs/reference/{FEATURE_LOCATOR,TUI_THEMES,DESKTOP_SHELL}.md` and add `docs/superpowers/runs/2026-12-14-independent-appearance.md`.

**Interfaces:** Prepare baseline fixtures before Task 1. Reuse `qa/nsh_desktop_ipc_windows.py`, `qa/nsh_panel_gateway.py` and `qa/nsh_prefs/desktop-panel-benchmark.py`. The new driver accepts `--revision`, `--out`, `--samples` and `--mode baseline|verify|bench`. Resolve binaries from each revision’s isolated output and record SHA-256, build profile, versions and OS.

- [ ] 写测试 / Create `qa/nsh_prefs/appearance.py` with the three modes above, isolated profiles, a fresh output directory per invocation and the paired workload fixtures. Add `test_appearance_isolation_and_restart`. Assert `assert chat_send_delta == 0`, `assert restored == saved` and distinct per-window host outcomes. Cover Chinese and English, 390 and 1440 px Web, narrow and wide native, missing fonts, preview, reset, reconnect, shortcut focus, unrelated appearance settings and ordinary PTY rendering.
- [ ] 复现 / Before product edits run `python qa/nsh_prefs/appearance.py --mode baseline --revision dc13659a00 --samples 30 --out .superpowers/appearance/before`. Use a clean baseline snapshot under the worktree. Preserve unsupported cases as such. The old Web fixture’s `mode/material/accent` fields must be checked against current `scheme/light/dark` and independent translucency.
- [ ] 连线 / Build both revisions with matching `just panel-tsx-stage`, `just panel-tsx-bundle`, `cargo build --locked --bin aleph-server` and `cargo build --locked -p aleph-nsh-shell --features tsx-panel`. Run native IPC and Web Gateway together with isolated profiles in `--mode verify`. Confirm transports from logs. Verify actual font metrics, theme, restart and no unintended chat traffic.
- [ ] 验证 / Run the driver with `--mode bench --revision HEAD --samples 30 --out .superpowers/appearance/after`. Use five warmups then 30 samples per comparable workload, one surface at a time. Record preference read, theme switch, paint and durable save separately. Publish median, p95, errors, raw evidence paths, paired source counts and `git diff --numstat dc13659a00`. Mark new operations without a baseline. No extrapolated speedups.
- [ ] 清理与提交 / Verify the spec matrix and `git diff --check dc13659a00`, correct the Panel `/theme` and glass-mode documentation gaps, record unmet goals and review the branch. Commit `test(appearance): verify host outcomes and document independent settings`.
