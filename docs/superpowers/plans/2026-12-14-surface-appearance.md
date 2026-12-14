# Desktop 与 TUI 独立外观 / Surface Appearance Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让本机用户通过 `/config` 独立设置 Desktop 与 TUI 的字体、字号和主题，让 Panel 外观页与命令一致。 / Give each client independent typography and theme controls with accurate application status.

**Architecture:** 共享 Rust 解析和校验，原生客户端按目标原子写入，Web 使用浏览器存储。UI 宿主决定能否应用，聊天连接只限定可操作目标。 / Shared Rust validates changes. Native hosts coordinate local records. Web retains browser storage. Rendering stays with the host.

**Tech Stack:** Rust, serde, NSH 0.8.0, TSX, Ratatui, Crossterm, Python, Node.

**Spec:** [已批准设计 / Approved design](../specs/2026-12-14-surface-appearance-design.md) · `0e23956096` · 基线 / baseline `73d303f437`.

## Global Constraints

- 操作限定于 Aleph `.worktrees/`，每个写入者独立分支。主执行者集成、复核、验收。 / Isolate writers. The lead integrates and verifies each commit.
- 本机相同 Aleph 目录按端共享。Web、远程和不能确认连接身份的客户端只改本端。不得更改 Gateway 开关来启动 Desktop。 / Scope by user and target. Keep IPC independent of networking.
- `system`、原五档和 6–72 整数点互斥。默认无字体覆盖。保留内嵌终端、代码字体、社区协议与 `ALEPH_TUI_THEME` 启动语义。 / Preserve inheritance, explicit faces, numeric community scale, and startup precedence.
- 所有验证用隔离 HOME 和 ALEPH_HOME。先复现、后验证。保留原始回执到 `.superpowers/appearance/`。 / Use private test homes and retain evidence. No new Core RPC or global terminal edits.

## Review Focus

1. 另一端先写，原端随后升级，显式重置不得被旧配置覆盖。 / Reset before first import survives migration (T2).
2. 排队中附带文件的错误命令不得抢占或丢附件。 / Invalid commands preserve files and runs (T4, T5).
3. 等候文件锁时切换连接，旧请求不得跨端提交。 / Recheck connection after lock acquisition (T3).
4. 主题环境变量覆盖期间收到字号通知，当前主题不跳变。 / A font change preserves the startup theme (T5).
5. 终端只能同时指定字体和字号时，单项编辑不能暗改另一项。 / Preserve the unspecified field (T6).

---

### T1 · 共享命令与外观模型 / Typed edits

**Files** `shared/ui_logic/src/prefs/{mod.rs,appearance.rs,config.rs}` (new `config.rs`), `interfaces/panel/src/lib.rs`.

**Interfaces** `parse_config(input: &str) -> Option<Result<ConfigCommand, ConfigError>>`, `ConfigCommand::{List,Query,Edit,ReopenTui}`, `Edit::{Family,Size,ResetFont,DesktopTheme,TuiTheme,ResetTheme}`, `Typography { family: Option<String>, size: TextSize }`, `Surface::{Desktop,Tui}`, `TextSize::{System,Scale(FontScale),Points(u8)}`, `apply_desktop(prefs: &mut PanelPrefs, edit: &Edit) -> Result<bool, ConfigError>`. Keep `set_appearance` and `reset_appearance` as callers. Expose `PanelModel::parse_config(input: String) -> JsonValue` with tagged JSON and null for ordinary chat.

- [ ] 在 `config.rs` 添加 `config_contract` 表测，覆盖空查询、别名、引用、多行、控制字符、未知项、边界和分类重置。 / Add parser and reduction tests including atomic mode and palette validation.

```rust
assert!(parse_config("/configuration").is_none());
assert!(parse_config("/config font tui size 73").unwrap().is_err());
assert_eq!(parse_config("/config fond panel size 6"), parse_config("/config font desktop size 6"));
assert!(parse_config("/config font tui size 72").unwrap().is_ok());
assert!(parse_config("/config theme desktop dark sunrise").unwrap().is_err());
```

- [ ] `cargo test -p shared-ui-logic --no-default-features config_contract` 首次缺解析器。 / Confirm red.
- [ ] `config.rs` 统一校验字体名和点数，拒绝宿主分隔符，保持多词名称。`appearance.rs` 恢复旧 `fontScale`，默认值序列化不变。`mod.rs` 保留像素伙伴和无关偏好。 / Share validation across commands, storage, and settings. Retain legacy round trips.
- [ ] `cargo test --locked -p shared-ui-logic --no-default-features prefs && cargo test --locked -p aleph-panel-ui prefs` 全绿。 / Check both consumers.
- [ ] `git commit -m 'prefs: share typed appearance commands and typography' -- shared/ui_logic/src/prefs interfaces/panel/src/lib.rs` (stage named files first throughout).

### T2 · 本机存储和主题校验 / Native store and theme validation

**Files** `shared/ui_logic/Cargo.toml`, `Cargo.lock`, `shared/ui_logic/src/prefs/{mod.rs,store.rs,tui_theme.rs}`, `interfaces/tui/src/tui/{theme.rs,theme/tests.rs}`, `interfaces/tui/themes/` (retain public JSON). New native modules `store.rs` and `tui_theme.rs`.

**Interfaces** `AppearanceStore::new(root: PathBuf) -> Self`, `read(&self, target: Surface) -> io::Result<Snapshot>`, `update(&self, target: Surface, change: Change, allowed: impl FnOnce() -> bool) -> io::Result<Snapshot>`, `watch(&self, wake: impl Fn(Surface) + Send + 'static) -> io::Result<Subscription>`. `Change::{Import,Edit,ResetAppearance}`. `Snapshot` carries `revision`, `theme_revision`, and partial typed fields including `size: Option<TextSize>` and `dark: Option<DarkAltitude>`. Explicit system differs from absence. Share `validate_theme(root: &Path, name: &str) -> Result<(), String>` with the existing loader.

- [ ] 在 `store.rs` 加 `store_contract`，真实临时目录、两个独立实例和写入失败。 / Exercise concurrent edits, single reset, malformed and future data, no-op writes, watch replacement, and dropping a subscription.

```rust
assert_eq!(after_import.size, Some(TextSize::System));
assert_eq!(after_import.dark, Some(DarkAltitude::Andromeda));
assert_eq!(repeated.revision, previous.revision);
assert_eq!(std::fs::read(&corrupt_path).unwrap(), original_bytes);
```

- [ ] `cargo test -p shared-ui-logic --no-default-features store_contract` 确认缺存储实现。 / Verify missing implementation.
- [ ] 在原生目标复用锁定依赖 `tempfile`, `notify` 与文件锁。按端使用 `appearance/{desktop,tui}.json` 和独立锁文件。加锁后重读、复核授权、合并缺失字段、同目录原子替换。只在主题选择变化时推进 `theme_revision`。 / Watch the parent directory, coalesce events, reconcile by revision, and terminate on drop. Keep file work off UI threads.
- [ ] 将现有主题文档校验、大小限制、内置数据和名称约束移到共享 Rust。Ratatui 颜色转换留在 TUI。 / Reuse one validator for both clients without exposing native file APIs to Web.
- [ ] `cargo test --locked -p shared-ui-logic --no-default-features prefs && cargo test --locked -p aleph-tui theme` 全绿，核查旧 JSON。 / Require legacy fixtures to pass.
- [ ] `git commit -m 'prefs: merge per-client records and share theme validation' -- shared/ui_logic Cargo.lock interfaces/tui/src/tui/theme.rs interfaces/tui/src/tui/theme`.

### T3 · 原生入口与作用域 / Native access

**Files** `desktop/nsh-shell/{Cargo.toml,src/panel_host.rs,src/panel_surface.rs,src/panel_surface/appearance.rs}`, `interfaces/panel/nsh.json`, `shared/client/src/{lib.rs,connection.rs,local_ipc.rs}`, `interfaces/tui/src/tui/{mod.rs,appearance.rs}`. Add the two appearance adapters.

**Interfaces** `aleph.appearance` accepts read, import, and typed mutation requests and returns a scoped snapshot. `aleph.appearance.changed` invalidates by target and revision. `allows(target: Surface) -> bool` reads trusted live state. No caller-supplied local flag.

- [ ] `appearance_scope` 用断开、远程、同机、伪环回、等待锁时更换连接、重连和销毁场景。 / Check reads, writes, and notifications.

```rust
assert!(!remote.allows(Surface::Tui));
assert!(remote.allows(Surface::Desktop));
assert_eq!(after_switch.revision, before.revision);
```

- [ ] `cargo test -p aleph-nsh-shell --features tsx-panel appearance_scope` 先确认缺能力。 / Observe red.
- [ ] 从 `panel_host::Target`、连接代次和本机 IPC 判定 Desktop 权限。复用 `desktop/host/src/local_server/desktop.rs` 的已核验 PID、同用户 IPC 与当前 Gateway 对应关系，在 TUI 跨端时核实，不能证明就只允许本端。连接重建和退出释放订阅。 / Reuse existing discovery and `AlephClient::connect_local_for_pid`. Never infer locality from a URL alone. Keep Windows Local gated.
- [ ] `cargo test --locked -p aleph-nsh-shell --features tsx-panel appearance_scope && cargo test --locked -p aleph-tui appearance_scope` 两边均执行非零测试并通过。 / Confirm each suite ran.
- [ ] `git commit -m 'desktop: scope local appearance edits to live native connections' -- desktop/nsh-shell interfaces/panel/nsh.json shared/client interfaces/tui/src/tui`.

### T4 · Panel 设置、命令与渲染 / Panel integration

**Files** `interfaces/panel/{src/lib.rs,shell/prefs.ts,shell/Shell.tsx,shell/SettingsAppearance.tsx,shell/sdk.ts,modules/Chat.tsx,App.test.tsx,web/host.js,web/host.test.mjs}`, `desktop/nsh-shell/src/panel_surface/{linux,macos,windows}.rs`.

**Interfaces** `runAppearanceCommand(input: string): Promise<string | null>` returns a local notice or null for ordinary input. Carry family, size, `fontFactor` and per-field status through `applyPrefs`. Keep `aleph.fontScale` compatibility and use NSH theme family tokens. Web persists only through its existing NSH Storage.

- [ ] `App.test.tsx` 新增 `appearance_config`，Web 宿主补 `font` 测试。覆盖问卷、附件、抢占、错误命令、跨端拒绝和旧回调。 / Include active queue, questionnaire, invalid input, family reset, storage failure, CJK, and stale callbacks.

```ts
assert.equal(chatSends.length, 0)
assert.equal(pendingFiles.length, 1)
assert.equal(interrupts.length, 0)
assert.equal(saved.appearance.pixelCompanion, "off")
```

- [ ] `nsh test interfaces/panel --filter appearance_config -j1` 验证旧流程失败。 / Verify prior routing.
- [ ] 在用户直接提交入口先解析原始单行输入，复用当前命令通知。将外观页、主题按钮、命令接入同一修改入口。原生首次成功导入后只写无关 NSH 偏好。 / Separate native and browser ownership. Guard late callbacks by revision and connection.
- [ ] 设置页增加字体与点数，正文为基准，保留层级。验证 NSH 0.8 字体继承、测量缓存、输入框和现有缩放范围。Web 使用 CSS `pt` 与系统重置。同步真实倍率至布局和社区页签。 / Report unsupported values explicitly and preserve prior rendering.
- [ ] `nsh check interfaces/panel && nsh test interfaces/panel --filter appearance_config -j1 && node --test interfaces/panel/web/host.test.mjs` 全绿。 / Verify settings, commands, and Web.
- [ ] `git commit -m 'panel: connect appearance controls and local commands to host typography' -- interfaces/panel desktop/nsh-shell/src/panel_surface`.

### T5 · TUI 命令和主题 / TUI routing and live theme

**Files** `interfaces/tui/src/tui/{slash.rs,keys.rs,commands.rs,mod.rs,appearance.rs,theme.rs,theme/tests.rs,theme_picker_tests.rs}`.

**Interfaces** `LocalCommand::Config(String)` delegates to T1. `apply_snapshot(&mut self, snapshot: Snapshot) -> Result<(), String>` tracks applied revisions. Use T2 for picker, `/theme`, and `/config` edits.

- [ ] `appearance_config` 覆盖直接提交、列表、非法目标、环境覆盖、同版本重发、重载社区文件。 / Include preserved pending prompts, no chat actions, and command completion.

```rust
assert!(matches!(parse_input("/config bogus"), ParsedInput::Local(LocalCommand::Config(_))));
assert_eq!(after_size.current_theme_name(), "jade");
assert_eq!(after_theme.current_theme_name(), "iris");
```

- [ ] `cargo test -p aleph-tui appearance_config` 确认命令未接通。 / Confirm red.
- [ ] 在 `keys.rs` 直接提交路径先处理，阻止重放和多行触发。`theme.rs` 导入旧 `tui-theme`，删除旧写入路径。启动按环境、记录、Amber 顺序。只在新主题或显式选择时切换。 / Coalesce refreshes, preserve warnings, distinguish saved and applied states.
- [ ] `cargo test --locked -p aleph-tui` 全绿。 / Run complete TUI suite.
- [ ] `git commit -m 'tui: keep config commands local and reconcile live themes' -- interfaces/tui/src/tui`.

### T6 · 终端字体 / Scoped terminal fonts

**Files** `interfaces/tui/src/tui/{appearance.rs,terminal_font.rs,commands.rs}`, `interfaces/tui/src/{lib.rs,main.rs}`. Add `terminal_font.rs`.

**Interfaces** `plan_font(host: &Host, edit: &Typography) -> FontPlan` with per-field `Inherited`, `Live`, `Reopen`, `Unsupported`. `Host` records local terminal kind, SSH or multiplexer use, current family and size when known, and whether the session can be reopened. `FontPlan` reports a status per field and optional launch arguments. Explicit `/config font tui reopen` is available only in an eligible local TUI. Build `std::process::Command` directly.

- [ ] `terminal_font` 先测 SSH、复用器、未知宿主、缺少另一项、不能恢复会话和显式重开。 / Include hostile family input, session continuity, and missing local fonts.

```rust
assert_eq!(plan_font(&ssh, &both).family, Unsupported);
assert_eq!(plan_font(&foot, &both).size, Reopen);
assert!(!size_only_without_known_face.can_reopen());
```

- [ ] `cargo test -p aleph-tui terminal_font` 确认失败。 / Verify red.
- [ ] 先实证 foot 单窗口字体与字号参数，再实现明确重开。仅在保留未改字段、当前会话和连接的条件下启动。禁止传凭据、自动关闭原窗口或全局修改。 / No live override without scoped restoration. Distinguish successful launch from actual rendering.
- [ ] `cargo test --locked -p aleph-tui terminal_font` 全绿，真实 foot 窗口核查中文、字号、重开和恢复。 / Record actual window evidence separately from parser tests.
- [ ] `git commit -m 'tui: apply font choices within terminal host limits' -- interfaces/tui/src`.

### T7 · 实测、回归和文档 / Evidence and reference

**Files** `qa/nsh_prefs/surface_appearance.py`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,TUI_THEMES}.md`, `docs/superpowers/runs/2026-12-14-surface-appearance.md`. Reuse `qa/auto_mode_dual.py` and `qa/nsh_prefs/` fixtures.

**Interfaces** `python qa/nsh_prefs/surface_appearance.py --base BASE --candidate HEAD --out OUT` compares isolated builds and emits raw measurements, test receipts, and per-platform gaps.

- [ ] 先对 `73d303f437` 验证原有功能可测且缺 `/config`。 / Confirm the baseline fails the new behavior. Assert `chat_sends == 0`, `desktop_after == desktop_before` on denied edits, and `ipc_after_network_off` on the candidate.
- [ ] 同一 Core 关闭网络启动 IPC，开启 `gateway:network`，并行 Desktop 与配对 Web，再关闭网络复验 IPC。覆盖远程拒绝、同机双向编辑、窄宽屏、重启、迁移、主题与字体实际渲染。 / Exercise real clients. Keep platform gaps explicit.
- [ ] `nsh test interfaces/panel -j2`, `cargo test --locked -p aleph-tui -p shared-ui-logic -p aleph-panel-ui`, `node --test interfaces/panel/web/host.test.mjs`。检查失败、跳过与重跑。 / Retain failures and reruns.
- [ ] 基线与候选同机同构建参数，预热后至少五对交错运行，每对各测 100 次恢复、主题切换、字号应用和无变化提交，单列 30 秒空闲 CPU 与峰值 RSS。新命令与通知报告绝对值。 / Compare matched p50, p95, and production lines. State whether 100× and 50% targets were met.
- [ ] 更新三份参考与双语报告，记录证据位置、平台差异和删除的路径。运行 `python3 scripts/doc_wiring_audit.py` 对比基线，`git diff --check 73d303f437` 无新增问题。 / Check links and command names against code.
- [ ] `git commit -m 'qa: verify surface appearance and align bilingual references' -- qa/nsh_prefs/surface_appearance.py docs/reference docs/superpowers/runs/2026-12-14-surface-appearance.md`.
