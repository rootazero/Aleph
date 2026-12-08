# NSH Panel 海拔主题与统一控件实施计划 / Altitude Themes and Control Kit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标:** 用十个海拔主题、三层光学面、一套控件包、三组弹簧和完整的 512K 小瓶重做 NSH Panel 的视觉语言，所有改进有前后实测数据。/ Rebuild the NSH Panel's visual language on ten altitude themes, three optical layers, one control kit, three springs and a finished 512K vial, with before/after measurements.

**Architecture / 架构:** Rust (`shared/ui_logic/src/prefs/appearance.rs`) 产出全部主题令牌与偏好迁移；TSX 只接线。控件包 `interfaces/panel/ui/` 由现有 `interfaces/panel/shell/panelLook.tsx` 与 `Settings*` 组件演进而来，所有页签只用它；一个 Rust 集成测试扫描 TSX，拒绝控件包外的样式漂移。/ Rust owns tokens and migration; TSX wires. The kit grows out of existing components; a Rust test scanning TSX blocks style drift outside it.

**Tech Stack:** Rust (`shared-ui-logic`, `aleph-panel-ui`), NSH 0.8 TSX (QuickJS, `nsh/base`, `nsh/test`), `nsh.json` Tailwind config, macOS NSH host.

**Spec / 设计:** [docs/superpowers/specs/2026-12-08-nsh-panel-altitude-design.md](../specs/2026-12-08-nsh-panel-altitude-design.md)

## Global Constraints / 全局约束

- Branch `claude/nsh-panel-altitude`, worktree `.worktrees/nsh-panel-altitude`; never touch `main`.
- Rust is the only authority for prefs and tokens; TSX never hard-codes a theme colour (`interfaces/panel/shell/prefs.ts` only wires).
- Storage key stays `aleph.panel.prefs.v1`, `PREFS_VERSION` stays `1`; every legacy value migrates without a repair notice.
- Default appearance: `scheme: system`, `light: cloudLine`, `dark: andromeda`, `translucency: frosted`.
- Shadcn tokens `background`, `sidebar`, `sidebar-border` stay opaque `#rrggbb` (`windowTopColors` in `interfaces/panel/shell/panelLook.tsx:182` parses them for the macOS title bar). Translucent app tokens use `#rrggbbaa` (NSH `color.rs` accepts it).
- macOS uses `backdropFilter` only, never `glassEffect` (recorded NSH 0.8 collapse).
- Springs: `snap` 520/40, `glide` 380/34, `settle` 180/24. Stagger ≤ 3 items × 24 ms. Reduced motion: rest immediately or opacity only.
- Type scale (px / line): `2xs` 10/13, `xs` 11/14, `sm` 12/16, `base` 13/18, `lg` 15/20, `xl` 17/22, `2xl` 20/26. Desktop control height 28 px (`min-h-7`), touch 44 px (`min-h-11`) via existing `touchLayout()`.
- Contrast: body text ≥ 4.5:1, secondary text ≥ 3:1, accent against pane ≥ 3:1, on every altitude × translucency × backdrop.
- Frame budget (macOS acceptance): p99 frame interval ≤ 1.5 × refresh period during chat scroll and springs. Fallback ladder: blur 24→12 px → blur on Float only → default `solid`.
- No feature, data-contract, Gateway or Capability changes. No new dependencies.
- Code comments English; docs bilingual; commit after every task with `cargo test -p shared-ui-logic`, `just panel-tsx-test` green.

## Review Focus / 审阅重点

1. **A stored v1 prefs file from round two** (`mode: "glass"`, `material: "aurora"`, `accent: "rose"`) must open into dark Pleiades + Clear with no "prefs repaired" notice — test in Task 2 (`v1_prefs_migrate_every_legacy_value`) and Task 3 (`App.test.tsx` "legacy glass prefs open as Pleiades").
2. **Linux / GPUI (no backdrop blur)** with `clear` translucency must still meet contrast — Task 2 test iterates `Backdrop::Unblurred`; Task 3 passes the bit from `platform.os`.
3. **System appearance flips while the Panel is open** must swap altitude without a JS round-trip or a flash of the other scheme's ground — Task 3 test "system scheme follows colorScheme without setTheme".
4. **Context over the window** (`used > window`, e.g. 530,000 / 512,000) must show the overflow bead and `>100%`, not a silently full vial — Task 7 tests `vialLevel` overflow and `vialStatus`.
5. **A double-press on Save** or a stale response arriving after a newer one must not double-submit or overwrite newer state — Task 5 `asyncAction.test.ts`.

---

## File Structure / 文件结构

| Path | Responsibility |
| --- | --- |
| `shared/ui_logic/src/prefs/appearance.rs` | `Appearance`, `Scheme`, `LightAltitude`, `DarkAltitude`, `Translucency`, `Backdrop`, the altitude table, `theme_tokens`, legacy migration |
| `shared/ui_logic/src/prefs/mod.rs` | `set_appearance` axes, `reset_appearance` |
| `interfaces/panel/src/lib.rs` | `PanelModel.prefs(stored, blurred)`, `PanelModel.altitudes()`, `legacy_browser_prefs` |
| `interfaces/panel/nsh.json` | `"tailwind"."fontSize"` scale |
| `interfaces/panel/shell/prefs.ts` | Types and `applyPrefs`; no colours |
| `interfaces/panel/ui/` (new) | The kit: `index.ts` (single import point), `Button.tsx`, `Field.tsx`, `Choice.tsx`, `Surface.tsx`, `Tabs.tsx`, `Status.tsx`, `Text.tsx`, `motion.ts`, `asyncAction.ts` |
| `interfaces/panel/tests/style_guard.rs` (new) | Scans TSX outside `ui/`; compares counts to `style_allowlist.txt` |
| `interfaces/panel/tests/style_allowlist.txt` (new) | `<rule> <path> <count>` lines; shrinks to empty, then is deleted |
| `interfaces/panel/modules/chat/{ContextVial.tsx,vialLevel.ts}` | The vial |
| `qa/panel_altitude/metrics.sh` (new) | Prints the static before/after numbers |
| `docs/superpowers/runs/2026-12-08-nsh-panel-altitude.md` (new) | Experiments, baselines, final tables |

`interfaces/panel/shell/panelLook.tsx`, `SettingsControls.tsx`, `SettingsSelect.tsx` and `ThemePicker.tsx` are deleted by the end (Task 8f).

---

### Task 1: 基线与最小实验 / Baseline and experiments

**Files:**
- Create: `qa/panel_altitude/metrics.sh`, `docs/superpowers/runs/2026-12-08-nsh-panel-altitude.md`

**Interfaces:**
- Produces: `bash qa/panel_altitude/metrics.sh` printing `key value` lines: `tsx_lines`, `text_class_literals`, `bordered_boxes`, `spring_literals`, `legacy_constant_refs`, `web_js_bytes`, `nsh_tests`, `node_tests`.

- [ ] **Step 1: Write `metrics.sh`.** Counts over `interfaces/panel/**/*.{ts,tsx}` excluding `*.test.*`, `out-*`, `.nsh`, `target`: lines; regex `\btext-(2xs|xs|sm|base|lg|xl|2xl)\b`; a class string containing both `rounded` and `\bborder\b`; `stiffness|damping`; `\b(PANEL_CONTROL|PANEL_CARD|PANEL_FIELD|PANEL_POPOVER|PANEL_CHOICE|PANEL_DIALOG_BODY|PANEL_DIALOG_FRAME|PANEL_HEADING|ACTION_CLASSES|glassChrome)\b`. `web_js_bytes` = sum of `*.js` under `interfaces/panel/out-web/Aleph Panel` after `just panel-tsx-web`.
- [ ] **Step 2: Run it on the base commit `2dc11e414f`** and record. Expected roughly: `tsx_lines` 38,529, `text_class_literals` 482, `bordered_boxes` 122, `spring_literals` 1, `legacy_constant_refs` ≈ 290.
- [ ] **Step 3: Font-scale experiment.** Add the Global Constraints scale to `interfaces/panel/nsh.json` as `"tailwind": { "fontSize": { "2xs": [10, 1.3], "xs": [11, 1.2727], "sm": [12, 1.3333], "base": [13, 1.3846], "lg": [15, 1.3333], "xl": [17, 1.2941], "2xl": [20, 1.3] } }` (NSH format `[size, lineHeightRatio]`, `crates/nsh-core/src/tailwind/theme.rs:564`). Run `nsh check interfaces/panel` (expect pass), then launch the macOS host (`just shell-dev`) and screenshot Settings at text size Default and Large. Pass: Default `text-sm` renders 12 px; Large scales it (the host multiplies via `aleph.fontScale`). Keep the edit; it ships in Task 4.
- [ ] **Step 4: Blur frame experiment.** On the macOS host, give the three structural panes `backgroundColor: "#19234FC7"` and `backdropFilter: "blur(24px) saturate(1.5)"` over a gradient root. Record frame intervals with `xcrun xctrace record --template "Animation Hitches" --attach <pid> --time-limit 15s` while the existing driver `qa/nsh_panel_driver.js` scrolls a 200-message chat; repeat with no blur. If `xctrace` is unavailable, fall back to `nsh test interfaces/panel/App.tsx --trace` with `await app.scroll(...)` per-frame cost (`docs/dev/commands.md:32`) and say so in the run doc. Pick the first ladder level whose p99 ≤ 1.5 × refresh period. Revert the throwaway style.
- [ ] **Step 5: Record context-opening baseline** with the round-two method (click → usage and request breakdown visible, three samples) using `qa/nsh_panel_parity.py`.
- [ ] **Step 6: Commit** `qa/panel_altitude/metrics.sh`, the run doc and the `nsh.json` scale: `chore(panel): baseline metrics and altitude experiments`.

### Task 2: Rust 海拔主题模型 / Rust altitude theme model

**Files:**
- Modify: `shared/ui_logic/src/prefs/appearance.rs` (rewrite the types and `theme_tokens`; delete `ThemeMode`, `Accent`, `AccentPalette`, `Material`, `apply_material`), `shared/ui_logic/src/prefs/mod.rs:16,200-220` and its tests, `interfaces/panel/src/lib.rs:24,997-1090` and its tests near `:1543`

**Interfaces:**
- Produces (Rust, `shared_ui_logic::prefs::appearance`):
  - `enum Scheme { System, Light, Dark }` (serde lowercase)
  - `enum LightAltitude { Sunrise, CloudLine, Cruising }`, `enum DarkAltitude { Stratosphere, KarmanLine, LowOrbit, Pleiades, OrionNebula, Andromeda, EdgeOfLight }` (serde camelCase; `ALL` consts)
  - `enum Translucency { Solid, Frosted, Clear }`, `enum Backdrop { Blurred, Unblurred }`
  - `struct AltitudeColors { name: &'static str, height: &'static str, stops: [&'static str; 4], pane: &'static str, foreground: &'static str, muted_foreground: &'static str, primary: &'static str, on_primary: &'static str }` and `fn colors(self) -> &'static AltitudeColors` on both altitude enums
  - `struct Appearance { scheme, light, dark, translucency, font_scale, roundness, density, pixel_companion }` with `#[serde(from = "StoredAppearance")]`
  - `fn theme_tokens(appearance: &Appearance, backdrop: Backdrop) -> Value`
- Produces (TS via `aleph/panel`): `PanelModel.prefs(stored: string | null, blurred: boolean)`, `PanelModel.altitudes(): { id, name, height, scheme: "light" | "dark", stops: string[] }[]`. `appearanceSwatches` is deleted.

- [ ] **Step 1: Write failing tests** in `appearance.rs`:
  - `altitude_stops_match_the_reference_table`: `LightAltitude::CloudLine.colors().stops == ["#B7E3FB","#ABE0FD","#B7CAFA","#E4C3EA"]`, `DarkAltitude::EdgeOfLight.colors().stops[3] == "#000B29"`, `DarkAltitude::Stratosphere.colors().stops[0] == "#6F96F0"`; `LightAltitude::ALL.len() == 3`, `DarkAltitude::ALL.len() == 7`.
  - `surfaces_reach_contrast_for_every_altitude_translucency_and_backdrop`: for each altitude × `Translucency` × `Backdrop`, read `pane`, `pane-raised`, `float` from `theme_tokens`, alpha-composite each over each of the four stops; assert `foreground` ≥ 4.5, `muted-foreground` ≥ 3.0, `primary` vs composite ≥ 3.0; and `primary-foreground` vs `primary` ≥ 4.5. Failure message names altitude, translucency, backdrop, stop and ratio. Reuse the existing WCAG helper, extended to parse `#rrggbb[aa]`.
  - `light_altitude_fills_light_and_dark_altitude_fills_dark`: `theme_tokens(&Appearance{ light: Sunrise, dark: EdgeOfLight, .. })["cssVars"]["light"]["ground-1"] == "#FEE2CE"` and `["dark"]["ground-4"] == "#000B29"`.
  - `standard_tokens_stay_opaque_hex`: `background`, `sidebar`, `sidebar-border` match `^#[0-9A-Fa-f]{6}$` in both schemes for every altitude.
  - `unblurred_backdrop_raises_the_pane_floor`: pane alpha for (`Clear`, `Unblurred`) ≥ 0xE6 and > (`Clear`, `Blurred`).
  - `solid_panes_are_opaque`: pane alpha byte `FF` for `Solid`.
- [ ] **Step 2: Write failing migration tests** in `prefs/mod.rs`, `v1_prefs_migrate_every_legacy_value`, table-driven over `restore(Some(..))` with `repair == None`:

  | stored `appearance` | expected |
  | --- | --- |
  | `{"mode":"light"}` | scheme Light, light CloudLine |
  | `{"mode":"dark"}` | scheme Dark, dark Andromeda |
  | `{"mode":"glass"}` / `{"mode":"translucent"}` | scheme Dark, dark Pleiades, Clear |
  | `{"material":"luxe"}` | Frosted |
  | `{"material":"liquid"}` / `{"material":"aurora"}` | Clear |
  | `{"accent":"rose","fontScale":"large"}` | default altitudes, font Large (accent dropped) |
  | `{"scheme":"dark","dark":"pleiades","translucency":"solid"}` | as stored (new shape wins over legacy keys) |

  Update `set_appearance_accepts_known_axes_only` to axes `scheme`, `light`, `dark`, `translucency`, `fontScale`, `roundness`, `density`, `pixelCompanion`; `("light","andromeda")` and `("accent","ocean")` return false. Update `appearance_serializes_with_camel_case_axes` to `{"scheme":"system","light":"cloudLine","dark":"andromeda","translucency":"frosted","fontScale":"default","roundness":"default","density":"compact","pixelCompanion":"on"}`.
- [ ] **Step 3: Run** `cargo test -p shared-ui-logic prefs` — expect compile failures/FAIL.
- [ ] **Step 4: Implement.** `StoredAppearance` is a private all-`Option` struct with both new and legacy fields (`mode`, `material`, `accent`); `From<StoredAppearance> for Appearance` applies the table above, new fields winning. Altitude table: `stops` verbatim from the spec; starting values light `pane #FFFFFF`, `foreground #16181D`; dark `pane` = the altitude's `TO` stop darkened toward `#05070F`, `foreground #F2F5FA`; `primary` from stop 2 adjusted until the test passes. Pane alphas start at Solid `FF`, Frosted `C7`, Clear `9E`, `Unblurred` floor `E6`; `pane-raised` = pane +`14` alpha, `float` = pane alpha `F2`; `edge` white at 14 % (dark) / 60 % (light); `shade` `#00000040` dark / `#1B1F3B1F` light. New tokens per scheme: `ground-1..4`, `pane`, `pane-raised`, `float`, `edge`, `shade`, plus every shadcn token the current function writes (so `token("primary")` etc. keep working) and the transcript semantic colours unchanged. Keep `Roundness`, `FontScale`, `Density`, `PixelCompanion` as they are.
- [ ] **Step 5: Bind in `interfaces/panel/src/lib.rs`.** `prefs(stored: Option<String>, blurred: bool)` passes `Backdrop`; replace `appearance_swatches` with `altitudes()`; `legacy_browser_prefs` builds a JSON object of the legacy keys and deserialises it through `StoredAppearance`'s path (one migration, not two). Update the lib tests near `:1543,:1560`.
- [ ] **Step 6: Run** `cargo test -p shared-ui-logic && cargo test -p aleph-panel-ui` — PASS. Record the per-altitude minimum ratios the contrast test computes (print with `--nocapture` in a `#[ignore]`d `contrast_report` test) into the run doc.
- [ ] **Step 7: Commit** `feat(prefs): altitude themes, translucency and v1 migration`.

### Task 3: TS 接线与光学层 / TS wiring and optical layers

**Files:**
- Modify: `interfaces/panel/shell/prefs.ts`, `interfaces/panel/shell/Shell.tsx:640-670,1000-1010` and its root view, `interfaces/panel/shell/PanelChrome.tsx` (`PaneFrame`, `PANEL_NAVIGATION`, `PANEL_CONTENT`), `interfaces/panel/shell/ChatSidebar.tsx`, `interfaces/panel/shell/Sidebar.tsx`, `interfaces/panel/shell/ThemePicker.tsx`, `interfaces/panel/modules/communityDocument.ts:29`, `interfaces/panel/App.test.tsx` (prefs tests near `:2772,:5410-5511`)

**Interfaces:**
- Consumes: Task 2 `PanelModel.prefs(stored, blurred)`, `PanelModel.altitudes()`.
- Produces (TS, `shell/prefs.ts`): `type Scheme = "system" | "light" | "dark"`, `type Translucency = "solid" | "frosted" | "clear"`, `type Appearance` matching Task 2, `SCHEMES` and `TRANSLUCENCIES` choice lists, `backdropBlurred(): boolean` (`platform.os` is `macos`, `windows`, `ios`, `android` or `web`). Deleted: `ThemeMode`, `THEME_MODES`, `MATERIALS`, `Accent`, `glassChrome`.
- Produces (TS, `shell/PanelChrome.tsx`): `PaneFrame` paints the Pane layer (`bg-(--pane)`, `backdropFilter` from Task 1's chosen ladder level, 1 px top `edge`); Shell root paints `backgroundImage: linear-gradient(180deg, ground-1, ground-2, ground-3, ground-4)` built from reactive `token()` and an 8 px gap between columns.

- [ ] **Step 1: Write failing `App.test.tsx` tests:**
  - "legacy glass prefs open as Pleiades": storage `{"version":1,"appearance":{"mode":"glass","material":"aurora","accent":"rose"}}` → stored `appearance.scheme == "dark"`, `dark == "pleiades"`, `translucency == "clear"`, no repair status text.
  - "system scheme follows colorScheme without setTheme": open with `scheme: "system"`, flip the test host's colour scheme, assert `token("ground-1")` changes from the light altitude's stop 1 to the dark altitude's and `setTheme` call count is unchanged.
  - "theme quick toggle cycles system, light, dark": the trigger formerly `◐` in `ThemePicker` now offers exactly three schemes.
- [ ] **Step 2: Run** `nsh test interfaces/panel` — FAIL.
- [ ] **Step 3: Implement.** `applyPrefs` calls `setTheme(prefs.theme)` then `setColorScheme(prefs.appearance.scheme)`; `readPrefs` passes `backdropBlurred()`. `ThemePicker` lists `SCHEMES` (it moves into the kit in Task 5). Remove every `glassChrome` call; Float surfaces read `bg-(--float)` and `shadow` built from `shade`. `communityDocument.ts` sets `dataset.theme` from `scheme`. Update or delete obsolete prefs tests (accent, material) in `App.test.tsx` — each deletion is replaced by its altitude/translucency equivalent.
- [ ] **Step 4: Run** `just panel-tsx-test` — PASS. Launch the macOS host and screenshot Chat in CloudLine-Frosted and Andromeda-Clear into the run doc.
- [ ] **Step 5: Commit** `feat(panel): wire altitude grounds and optical panes`.

### Task 4: 字阶与密度 / Type scale and density

**Files:**
- Modify: `interfaces/panel/nsh.json` (from Task 1), `interfaces/panel/shell/panelLook.tsx:8,17` (`PANEL_HEADING` → `text-2xl font-semibold tracking-tight`, `controlSize` → `min-h-7`), `interfaces/panel/shell/prefs.ts` `DENSITY_CLASSES`

**Interfaces:**
- Produces: the Tailwind scale; `text-2xs` available; metrics rendered with `tabular-nums` (added in the kit's `PanelMeta`, Task 5).

- [x] **Step 1: Write failing test** in `App.test.tsx` "desktop controls are 28 px tall": render Settings, measure a `PanelAction` frame height == 28 on desktop and 44 under `touchLayout()`.
- [x] **Step 2: Implement** the heading and control height; review `DENSITY_CLASSES` so `compact` row padding fits a 28 px control (`py-1`), `cozy` `py-1.5`, `spacious` `py-2`.
- [x] **Step 3: Run** `just panel-tsx-test` — PASS. Screenshot Settings and Chat at Default and Largest text size.
- [x] **Step 4: Commit** `feat(panel): one-step-smaller type scale and 28px controls`.

### Task 5: 控件包与守卫 / Control kit and style guard

**Files:**
- Create: `interfaces/panel/ui/{index.ts,Button.tsx,Field.tsx,Choice.tsx,Surface.tsx,Tabs.tsx,Status.tsx,Text.tsx,motion.ts,asyncAction.ts,asyncAction.test.ts,motion.test.ts}`, `interfaces/panel/tests/style_guard.rs`, `interfaces/panel/tests/style_allowlist.txt`
- Modify: `interfaces/panel/shell/panelLook.tsx` (becomes a re-export shim `export * from "../ui"` for unmigrated callers; deleted in Task 8f), `interfaces/panel/shell/SettingsControls.tsx`, `SettingsSelect.tsx`, `SettingsRows.tsx` (bodies move into the kit; files re-export until Task 8f)

**Interfaces (all exported from `interfaces/panel/ui/index.ts`; names reuse existing ones to keep call-site churn low):**
- `PanelAction(props: ActionProps & { tone?: "primary" | "neutral" | "quiet" | "danger"; size?: "regular" | "small"; label?: string })` — `neutral` is the spec's *secondary*. When `label` is given it renders the text in the tone's colour (absorbs `SettingsButton`). Press feedback: scale 0.97 on `snap`. Small size keeps a ≥ 28 px hit area (`hitSlop`).
- `PanelInput(props: FieldProps)`; `PanelSelect(props)` (today's `SettingsSelect` props); `PanelCheck(props: { label: string; checked: boolean; disabled?: boolean; change(next: boolean): void })`; `PanelSwitch` (same props); `PanelSegmented<V extends string>(props: { label: string; choices: readonly { value: V; label: string; chinese: string; swatch?: readonly string[] }[]; selected: V; chinese: boolean; change(v: V): void })` (absorbs `SettingsChoices`); `PanelSlider(props: { label: string; value: number; min: number; max: number; step: number; change(v: number): void })`.
- `PanelField(props: { label: string; help?: string; error?: string; children: JSX.Element })` — label `text-sm font-medium`, help `text-xs text-muted-foreground`, error `text-xs text-destructive`, baseline-aligned row on desktop, stacked under `touchLayout()`.
- `PanelCard`, `PanelSection(props: { title?: string; children })` (absorbs `SettingsGroup`/`SettingsSection`), `PanelFloat` (today's `PanelOverlaySurface`, now growing from scale 0.96 + opacity on `glide`), `PanelDialog(props: { title: string; confirm: { label: string; tone?: "primary" | "danger"; run(): void | Promise<void> }; cancel(): void; children })` — footer Cancel left, Confirm right, Enter confirms, Esc cancels, focus enters on open and returns on close.
- Optical highlights (2026-11-27 optical design, owned by the kit, never by pages): `NavigationRow` selected = `bg-(--pane-raised)` + 1 px `edge` + 2 px `primary` leading bar; `PanelInput` and the chat composer focused = 1 px `ring` + `edge`; `PanelFloat` hosts the context detail and the thought card.
- `PanelDisclosure(props: { title: string; persistKey: string; children })` — collapsed by default, open state kept per device in session state (progressive disclosure for advanced settings).
- `PanelTabs` (existing signature) with a sliding indicator on `snap`; `PanelStatus`, `PanelEmpty(props: { text: string; action?: JSX.Element })`, `PanelHeader`, `PanelListDetail`, `PanelWorkspace`, `NavigationRow`, `PaneFrame`, `touchLayout` (moved, unchanged signatures).
- `PanelHeading(props: { level: 1 | 2; children: string })`, `PanelMeta(props: { children: string; numeric?: boolean })` — `text-2xs font-mono uppercase tracking-wider`, `tabular-nums` when `numeric`.
- `motion.ts`: `SPRINGS = { snap: { stiffness: 520, damping: 40 }, glide: { stiffness: 380, damping: 34 }, settle: { stiffness: 180, damping: 24 } } as const`; `springTo(value: AnimatedValue, target: number, name: keyof typeof SPRINGS): void` (reduced motion → `value.set(target)`); `staggerDelay(index: number): number` (`min(index, 3) * 24`).
- `asyncAction.ts`: `type AsyncState = { phase: "idle" } | { phase: "pending" } | { phase: "saved" } | { phase: "failed"; reason: string }`; `createAsyncAction<T>(run: () => Promise<T>): { state: () => AsyncState; start(): Promise<T | undefined> }`.

- [x] **Step 1: Write failing kit tests** (`nsh/test`):
  - `asyncAction.test.ts`: "start while pending returns the same promise and runs once"; "a failure exposes its reason and a retry runs again"; "saved returns to idle after 1500 ms"; "an older run resolving after a newer start does not change state" (supersede via a request counter).
  - `motion.test.ts`: `staggerDelay(0) == 0`, `staggerDelay(2) == 48`, `staggerDelay(9) == 72`; under reduced motion `springTo` leaves the value at the target synchronously.
  - `App.test.tsx`: "dialog footer: Enter confirms, Esc cancels, focus returns to trigger".
- [x] **Step 2: Write the failing guard** `interfaces/panel/tests/style_guard.rs` (`cargo test -p aleph-panel-ui --test style_guard`): walk `interfaces/panel/{shell,modules}` and `App.tsx` (skip `*.test.*`, `ui/`); rules `arbitrary-text` (`text-\[`, `text-\(length:`, `fontSize:`), `bordered-box` (one class literal containing `rounded` and `\bborder\b`), `spring-literal` (`stiffness|damping`), `legacy-constant` (the Task 1 list plus `SettingsButton|SettingsChoices|SettingsGroup|SettingsSelect`), `raw-button-style` (`<Button class=` from `nsh/base` with `border`/`bg-`). Per `(rule, path)` the actual count must **equal** the allowlist line; a missing line means 0. Mismatch output: `"<rule> <path>: allowlist <n>, found <m> — migrate to interfaces/panel/ui or lower the allowlist"`.
- [x] **Step 3: Generate** `style_allowlist.txt` from the current counts (a `#[ignore]` `print_allowlist` test in the same file), run the guard — PASS.
- [x] **Step 4: Implement the kit** by moving the bodies from `panelLook.tsx`, `SettingsControls.tsx`, `SettingsSelect.tsx`, `SettingsRows.tsx`; `PanelOverlaySurface`'s literal spring becomes `springTo(position, 0, "glide")`.
- [x] **Step 5: Run** `just panel-tsx-test && cargo test -p aleph-panel-ui` — PASS.
- [x] **Step 6: Commit** `feat(panel): control kit and style guard`.

### Task 6: Shell、左右栏与设置迁移 / Shell, side columns and Settings

**Files:**
- Modify: `interfaces/panel/shell/{Shell,ChatSidebar,Sidebar,SettingsSidebar,MoreDrawer,PanelRightWorkspace,WorkspacePane,Settings,SettingsOverview,SettingsAppearance,ShortcutEditor,LayoutEditor,ListFilter}.tsx`; `ThemePicker.tsx` content moves into `ChatSidebar.tsx`/`Sidebar.tsx` as a `PanelSegmented` popover; `style_allowlist.txt`

**Interfaces:**
- Consumes: Task 5 kit; Task 2 `PanelModel.altitudes()`.

- [x] **Step 1: Write failing `App.test.tsx` tests** for the new Appearance page: "appearance shows three light and seven dark altitude cards"; "choosing Orion Nebula stores dark=orionNebula and repaints ground"; "translucency slider snaps to solid, frosted, clear"; "reset appearance keeps pixel companion".
- [x] **Step 2: Implement** `SettingsAppearance.tsx`: Scheme `PanelSegmented`; two card rows (light, dark) each card a 4-stop gradient swatch + name + `PanelMeta` height (e.g. `2.5 MLY`), selected card ringed in `primary`; Translucency `PanelSlider` `min 0 max 2 step 1`; text size, corners, density, pixel companion as `PanelSegmented`; Reset as `PanelAction tone="quiet"`. Migrate the listed shell files to the kit; delete `ThemePicker.tsx`.
- [x] **Step 3: Lower the allowlist** for every migrated file to its new count (target 0) and run the guard — PASS.
- [x] **Step 4: Run** `just panel-tsx-test` — PASS; screenshots of Settings → Appearance in Sunrise and Edge of Light.
- [x] **Step 5: Commit** `feat(panel): migrate shell, side columns and settings to the kit`.

### Task 7: 编舞与小瓶 / Choreography and the vial

**Files:**
- Modify: `interfaces/panel/modules/chat/{ContextVial.tsx,vialLevel.ts,vialLevel.test.ts,vialSurface.ts}`, `interfaces/panel/modules/Chat.tsx:1494,1997`, `interfaces/panel/ui/{Tabs,Surface}.tsx`

**Interfaces:**
- Produces: `vialLevel(measure): number | null` now returns `used / window` **unclamped above 1** (still ≥ 0); `vialPercent` unclamped; `vialStatus` appends `— over window` / `— 超出窗口` above 100 %; `vialState(level: number | null): "unknown" | "empty" | "normal" | "warning" | "overflow"` (warning ≥ 0.8, overflow > 1).
- `ContextVial(props: { level: () => number | null })` unchanged signature.

- [x] **Step 1: Write failing tests** in `vialLevel.test.ts` with `WINDOW_FIXTURE = 512_000`: `vialLevel({used: 530_000, window}) > 1`; `vialState(null) == "unknown"`, `vialState(0) == "empty"`, `vialState(0.79) == "normal"`, `vialState(0.8) == "warning"`, `vialState(1.04) == "overflow"`; `vialStatus({used: 214_000, window}) == "214,000 / 512,000 tokens (42%)"`; overflow status contains `(104%) — over window`.
- [x] **Step 2: Implement** the paint: liquid gradient `ground-2 → ground-4`, outline `edge`, 1 px ticks at 25/50/75 %, `warning` liquid `token("destructive")` at 70 % mix, `overflow` draws a bead above the neck and the trigger text `>100%`, `unknown` dashed outline, `empty` solid outline. Slosh uses `settle` constants from `ui/motion.ts` (keep the 2 s cap). The detail popover formats `214K / 512K` with `PanelMeta numeric`.
- [x] **Step 3: Choreography:** `PanelTabs` indicator slides on `snap`; `PanelFloat` grows from its trigger on `glide`; list removals in Sessions and Chat sidebar collapse height on `glide` with `staggerDelay`. No input waits for an animation (handlers run before springs start).
- [x] **Step 4: Run** `just panel-tsx-test` — PASS. Record frame intervals for tab switches and popover opens (Task 1 method).
- [x] **Step 5: Commit** `feat(panel): spring choreography and the 512K vial states`.

Vial extras in Step 2: `accessibilityDescription` names the state ("warning: 84% of the context window" / "超出窗口"); the slosh loop stops when the canvas is not visible (`reduceMotion()` or the Chat module unmounted) — tested by asserting no `requestAnimationFrame` after unmount in `vialSurface` tests.

### Task 7.5: 交互状态 / Interaction state principles

**Files:**
- Modify: `interfaces/panel/shell/WorkspacePane.tsx:83-86`, `interfaces/panel/shell/Shell.tsx` (module switching), `interfaces/panel/ui/Choice.tsx`, `interfaces/panel/ui/Surface.tsx`, `interfaces/panel/App.test.tsx`

**Interfaces:**
- `snapWidth(size: number, rest: number): number` in `WorkspacePane.tsx` — within 12 px of the default width it returns the default (hysteresis around the snap point); the native `ResizablePanel` already owns pointer capture and cancel.
- `PanelSwitch` / `PanelCheck` gain `commit?(next: boolean): Promise<void>` — the new value shows at once (optimistic), a rejection rolls back and shows the reason via `PanelStatus` in place; built on `createAsyncAction`.
- `PanelDialog` with `confirm.tone: "danger"` is the only path for destructive actions (two-step confirm, Cancel focused by default).
- Shell keeps `scrollOffsets: Map<moduleId, number>` for the session; a module's root scroll view restores its offset on remount (the active module is unmounted on switch). Chat keeps its existing follow/anchor logic (`interfaces/panel/modules/chat/transcriptFollow.ts`).

- [x] **Step 1: Write failing tests:** `snapWidth(rest + 10, rest) == rest`, `snapWidth(rest + 13, rest) == rest + 13`; "switch rolls back and explains a failed commit"; "switching to Sessions and back restores the Settings scroll offset"; "danger dialog focuses Cancel".
- [x] **Step 2: Implement** the four items above.
- [x] **Step 3: Run** `just panel-tsx-test` — PASS.
- [x] **Step 4: Commit** `feat(panel): snap hysteresis, optimistic switches and scroll restoration`.

### Task 8: 逐页签迁移 / Tab-by-tab migration (8a–8f, independent)

Each sub-task: migrate the files to the kit, delete their ad-hoc boxes and raw text sizes, route destructive actions through `PanelDialog` danger, fold advanced-only fields into `PanelDisclosure`, render metrics with `PanelMeta numeric`, lower their allowlist lines to 0, run `just panel-tsx-test` and the guard, screenshot the tab in one light and one dark altitude, commit `refactor(panel): <tab> on the control kit`. Each consumes only Task 5's kit; sub-tasks touch disjoint files except `style_allowlist.txt` (merge by taking the lower count per line).

| Sub-task | Files |
| --- | --- |
| 8a Chat | `modules/Chat.tsx`, `modules/chat/*.tsx` (except the vial), `shell/SessionArchive*.tsx` |
| 8b Sessions & Agents | `modules/{Sessions,Agents,AgentFiles,AgentLinks,AgentManage,AgentSettings,AgentSkills,AgentTrace,Subagents,SessionWakeups,SessionWakeupEditor}.tsx` |
| 8c Memory | `modules/{MemoryVault,MemoryNebula,MemoryProvenance,MemoryWriteLedger,MemoryExport,CuratedMemory,NebulaCanvas}.tsx`, `shell/MemoryDiagnostics.tsx` |
| 8d Teams & Projects | `modules/{Teams,TeamBoard,TeamDetails,TeamDirectory,TeamHistory,TeamNavigation,TeamTaskActivity,TeamTaskCreate,TeamWorkers,Projects,ProjectBoard,ProjectChannels,ProjectMembers,ProjectMemory,ProjectWorkspace,ProjectWorkspaceSettings}.tsx` |
| 8e Dashboard & Tasks | `modules/{Overview,DashboardActivity,DashboardMetrics,DashboardScheduledActivity,UsageMetrics,GatewayLogs,Runtimes,Heartbeat,HeartbeatEditor,ScheduledJobs,ScheduledJobEditor,ScheduledTaskWorkspace}.tsx` |
| 8f The rest + removal | `modules/{Extensions,Capabilities,CommunityModule,Voice,Terminal,BrowserViewer}.tsx`, `shell/Gateway*.tsx`, remaining `shell/*.tsx`; then delete `shell/panelLook.tsx`, `SettingsControls.tsx`, `SettingsSelect.tsx`, `SettingsRows.tsx`, `style_allowlist.txt` and the allowlist branch of `style_guard.rs` (the guard now requires 0 everywhere) |

- [ ] **8f final check:** `rg -n "panelLook|SettingsControls|SettingsSelect|SettingsRows|glassChrome|PANEL_CARD|PANEL_CONTROL" interfaces/panel` prints nothing; `cargo test -p aleph-panel-ui --test style_guard` PASS.

### Task 9: 度量与文档 / Measurements and docs

**Files:**
- Modify: `docs/superpowers/runs/2026-12-08-nsh-panel-altitude.md`, `docs/reference/FEATURE_LOCATOR.md` (§6 Panel, §6.12.1 and the round-two table near `:5300`), the spec's status line

- [ ] **Step 1: Re-run** `qa/panel_altitude/metrics.sh`, the frame-interval method and the context-opening method from Task 1 on the final commit.
- [ ] **Step 2: Write the before/after tables** (static metrics, Web JS bytes, frame median/p99 for scroll, tab switch, popover; context opening; minimum contrast per altitude; test counts) into the run doc and link them from `FEATURE_LOCATOR.md`; update every `FEATURE_LOCATOR.md` path that moved (`panelLook.tsx` → `interfaces/panel/ui/`, `ThemePicker.tsx` removed) and replace Glass/Material/Accent descriptions with altitude/translucency.
- [ ] **Step 3: Verify links:** every repository-relative link in the changed docs resolves (`rg -o "\]\(\.\./[^)]+\)"` + `test -e`).
- [ ] **Step 4: Commit** `docs(panel): altitude round measurements and locator refresh`.

## 原则落点核对 / Principles not given their own code

These are owned by NSH natives or existing code; the plan adds nothing for them, deliberately: hover intent (native `tooltip` delay), inertia/rubber band/scroll snap (native scroll views), pointer capture/cancel (native `Slider` and `ResizablePanel`; the Panel has no custom drag handlers today), steering law (deviation from spec §7: the lower-left menu in `shell/ChatSidebar.tsx` has no submenu, so there is no diagonal path to protect; revisit if a submenu is added), haptics (no desktop equivalent), input buffering and idempotent chat retries (existing queue and `modules/chatIdempotency.ts`).
