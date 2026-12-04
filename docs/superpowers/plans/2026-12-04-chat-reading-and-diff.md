# Chat Reading and Diff Implementation Plan / 会话阅读与差异实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans or superpowers:subagent-driven-development to implement task by task. Steps use checkbox (`- [ ]`) syntax. / 按任务执行，核对每个复选步骤。

**Goal / 目标** — Improve reading, activity, clarification and file diff presentation in native and Web Panel Chat and TUI. / 改进原生及 Web Panel Chat 和 TUI 的会话阅读、活动、问答与文件差异。

**Architecture / 架构** — Extend the existing Rust transcript and local preference APIs. NSH owns measured layout and reactive rows, Ratatui owns the terminal viewport and key routing, and Core owns authorized facts. / 扩展现有 Rust 转录与本地偏好入口，NSH 处理布局测量与响应式行，Ratatui 处理终端视口与按键，Core 继续提供授权事实。

**Tech stack / 技术栈** — Rust, Serde, NSH 0.8 TSX native/WASM, Ratatui, Cargo, Just.

**Spec / 设计** — [Approved design / 已批准的设计](../specs/2026-12-04-chat-reading-and-diff-design.md). Product baseline / 产品基线 `7baabe3d9`.

## Global constraints / 全局约束

- Use `refactor/chat-presentation` in `.worktrees/chat-presentation`. Follow subsystem routing and redlines. Reuse admitted `chat.history`, run and subagent events, plan snapshots and clarification messages. / 在该 worktree 接线，遵循路由与红线，复用现有授权入口。
- Use separate device-local diff preferences and theme choices. Values `auto`, `unified`, `split`. Panel starts at 800/480 logical pixels at default font scale; TUI starts at 100/64 available cells. / 各端独立保存，按指定阈值与实际 gutter 回退。
- Keep live and replay behavior equivalent for the same authorized data. Verify via actual client entry points. Count moved code in the same feature scope and measure against the baseline. / 同一获准事实在实时与历史路径呈现等价，通过正常入口验证，代码移动计入范围。

## Review focus / 审阅重点

| 输入 / Input | Expected behavior / 预期 | Task / 任务 |
| --- | --- | --- |
| v1 preferences with one unrecognized diff value | Repair that field to `auto`, preserve font, theme and keybindings. / 仅恢复该字段。 | 1 |
| Next hunk starts immediately after an unequal delete/add block | Pair inside a hunk and preserve the correct numbers, truncation and redaction. / 配对不跨 hunk，保留行号与截断、脱敏。 | 2 |
| Different hunk text with equal lengths, then a terminal resize | Render new text and recompute geometry at the new width. / 新文本及时刷新，重算宽度。 | 2 |
| Older history prepends into an open run group, then an edit arrives late | Stable call selection and expansion survive any changed group anchor. / 调用选择与展开跟随成员身份。 | 3 |
| Resize while a masked answer or preview has focus | Active question, focus and draft survive. Confirmation still routes to the matching question. / 保留问题、焦点与草稿，确认送回对应问题。 | 4 |

## 1. Wire device-local preferences / 接通本地偏好

**Files / 文件** — `shared/ui_logic/src/prefs/mod.rs`, `shared/ui_logic/src/transcript/diff_view.rs`, `shared/ui_logic/src/transcript/mod.rs`, `interfaces/panel/src/lib.rs`, `interfaces/panel/shell/{prefs.ts,Settings.tsx,Shell.tsx}`, `interfaces/tui/src/tui/{slash.rs,commands.rs,app/mod.rs}`. Reuse the IO shape in `interfaces/tui/src/tui/app/detail_setting.rs` through `app/diff_setting.rs`. / 复用现有偏好载入、写入和反馈路径。

**Interfaces / 接口** — `DiffViewMode::{Auto, Unified, Split}`, `DiffViewMode::parse(value: &str) -> Option<DiffViewMode>`, `DiffViewMode::as_str(self) -> &'static str`. Rust `PanelPrefs.diff_view_mode` serializes as `diffViewMode`. `PanelModel::set_diff_view_mode(stored: String, mode: String) -> Option<String>` shares the current Panel local storage flow. Panel Chat receives the current preference via the shell. TUI `LocalCommand::Diff { mode: String }` updates `AppState.diff_view_mode`. / 单一枚举，沿两端已有入口消费即时设置。

- [ ] Extend existing prefs and slash tests with `diff_mode_restores_without_resetting_appearance`, all three write/read round trips, no mode, invalid mode, and a TUI injected root with a missing file. Assert `auto` for missing/invalid and unchanged companion fields. / 在现有测试中锁定迁移和命令行为。
- [ ] Run `cargo test --locked -p shared-ui-logic prefs` and `cargo test --locked -p aleph-tui diff_mode` and confirm the new assertions expose missing behavior. / 核对缺失行为。
- [ ] Implement the enums, prefs fields, selectors and `/diff auto|unified|split` route. Follow current save-failure handling. Preserve TUI mode across session selection and route the live value into the TUI renderer input. / 实现并接到当前状态入口。
- [ ] Run the targeted Rust commands and `just panel-tsx-test`, verify native and Web use the same Panel preference contract, then commit this unit. / 验证后提交。

## 2. Render bounded split diffs / 共享分栏 diff

**Files / 文件** — `shared/ui_logic/src/transcript/diff_view.rs`, `shared/ui_logic/src/transcript/mod.rs`, `interfaces/panel/src/lib.rs`, `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/{Diff,TranscriptList}.tsx`, `interfaces/tui/src/tui/{render.rs,widgets/tool_row.rs,widgets/chat_area.rs}`. / 由已存在的 diff 投影送进两端活跃工具行。

**Interfaces / 接口** — Preserve `diff_rows(change: &FileChange, expanded: bool) -> DiffView`. Add `split_diff_rows(change: &FileChange, expanded: bool) -> SplitDiffView` using the existing bounded hunk projection. `SplitDiffView` carries `Unavailable(Unavailable)` or rows with `before: Option<DiffRow>` and `after: Option<DiffRow>`, plus original hidden row and hunk counts. Extend `ChatModel::diff_view(&self, key: String, expanded: bool, split: bool) -> JsonValue` to send only the selected layout. When present each cell carries `oldNo`, `newNo`, `tag`, `spans`. / 保留原有单栏入口，适配层只传所选布局与明确的不可用状态。

- [ ] Add cases to the existing shared diff and TUI render suites. `split_pairs_only_within_hunks` asserts both gutters for unequal blocks across consecutive hunks. `split_preserves_visibility_and_unavailable` asserts `Redacted`, `TooLarge`, empty edits and hidden counts. `same_length_diff_text_repaints` asserts an equal-size content change plus resize paints the new data. Assert layout at Panel 479/480 and 799/800 logical pixels, TUI 63/64 and 99/100 available cells and an insufficient gutter case. Panel thresholds scale with font. / 用输入和断言锁定差异内容、预算和布局。
- [ ] Run `cargo test --locked -p shared-ui-logic diff_view` and `cargo test --locked -p aleph-tui diff` and verify the new cases fail for the intended feature. / 验证缺失。
- [ ] Implement hunk-local pairing and keep current inline spans, output budgets and unavailable labels. Feed measured `onLayout` width into Panel and actual inside width into TUI. Wrap each column using host measurement, preserving selection and line marks. Include exact diff content changes, selected mode and width in cache invalidation, reusing scoped revision notifications when available. / 补投影、测宽、换行和缓存失效。
- [ ] Run targeted tests and exercise an existing structured edit from both scoped live events and history in each client. Verify unified, split, resize, narrow fallback and re-expansion. Commit this unit after checks. / 验证两端实时与历史结果后提交。

## 3. Replace full regrouping on Panel updates / 局部更新会话折叠

**Files / 文件** — `shared/ui_logic/src/transcript/{group,chat_panel}.rs`, `interfaces/panel/src/lib.rs`, `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/TranscriptList.tsx`, `interfaces/panel/modules/chat/toolGroups.ts`, `interfaces/tui/src/tui/widgets/chat_area.rs`. / 共享分类与断点，Panel 去掉重复全表分组，TUI 复用运行边界。

**Interfaces / 接口** — Reuse `ToolRow::is_read_only` and `group_tool_rows(rows: &[ToolRow]) -> Vec<StepTool>`. `ChatState` snapshot adds `visibleOrder: string[]` and `groups: { key: string, members: string[] }[]`. `Patch` adds `visibleSplices: { remove: string[], insert: string[], before?: string }[]`, `groupUpsert`, and `groupRemove`. A missing `before` appends. Plain row upserts may have empty group changes. NSH expands based on member keys, and scroll or reveal resolves a call key to its visible item. / 快照完整、补丁局部，保留调用身份和原详情路径。

- [ ] Extend `chat_panel` projection tests with `panel_groups_match_rebuild_after_live_and_prepend`. Compare incremental output with a full rebuild after an append, text boundary, unknown run, structured edit attachment, prefix prepend, replay and session reset. Pin expansion recovery by member after anchor changes. Assert one streamed text update produces no group patch for unrelated rows. / 用同一数据比较增量与重建，覆盖展开和会话边界。
- [ ] Run `cargo test --locked -p shared-ui-logic chat_panel` and `just panel-tsx-test` to check the new projection expectations. / 检查新断言。
- [ ] Wire snapshot and patch application through the existing `ChatModel` and virtual List. Limit structural recomputation to the affected adjacent runs, reuse current authoritative order and rebuild only at existing snapshot/recovery boundaries. Preserve removed/replaced rows, older-page anchoring, hidden-child reveal and per-tool detail. Delete the TS grouping implementation once consumers and tests are replaced. / 接线并清理旧分组，保留恢复、锚点及工具详情。
- [ ] Run Rust and NSH suites. Pair fixture measurements at 100, 1,000 and 10,000 rows for initial load, tail stream, prepend and resize. Verify projection equivalence and report the visited-row denominator. Commit after checks. / 采样并校验输出等价，随后提交。

## 4. Polish activity, theme and clarification / 打磨活动、主题与问答

**Files / 文件** — `shared/ui_logic/src/{prefs/appearance.rs,transcript/theme_tokens.rs}`, `interfaces/panel/modules/chat/{Activity,Questionnaire,Diff,TranscriptList}.tsx`, `interfaces/panel/modules/Chat.tsx`, `interfaces/tui/src/tui/{interaction.rs,render.rs,widgets/dialog.rs}`. / 保留模型和 RPC 入口，处理交互与语义。

**Interfaces / 接口** — Use `SemanticColor` and current NSH `Theme` tokens to map transcript roles. Pass measured content width into the existing `Questionnaire` and activity layouts. In TUI derive the selected option's preview from `QuestionCard`'s current `AskUserQuestion.options` and focused index and pass it into the dialog renderer. Keep the stored `DialogState` and ID-based submission routes. / 复用主题和问答状态。TUI 从 `QuestionCard` 的当前选项和焦点取已有 preview 字段，交给绘制层。

- [ ] Pin resize during a masked/previewed question in host fixtures, narrow area clipping in the existing TUI dialog tests, and normal/active/final states for plan and subagents. Confirm stable focus, unchanged draft, no exposed secret and correct response by question ID. / 覆盖状态、遮盖、尺寸变化与回传。
- [ ] Run `cargo test --locked -p aleph-tui dialog` and `just panel-tsx-test` for the interaction assertions. / 核对差异。
- [ ] Reuse existing light/dark and terminal palettes, apply semantic roles to actual transcript widgets, and adapt plan/agent status and question preview arrangement by viewport. Preserve current interpretation of progress, cancelled and failed states, plus keyboard navigation, submit and cancel. / 接通两端呈现，保留动作与状态定义。
- [ ] Run the host suites and inspect native and Web Panel at multiple widths and font settings, plus a truecolor and limited-color terminal. Commit after checks. / 验证真实宿主后提交。

## 5. Verify, document and deliver / 联调、文档与提交

**Files / 文件** — `docs/reference/FEATURE_LOCATOR.md` §6.1, §6.9, §6.12 and §6.13 as applicable, `docs/reference/TRANSCRIPT_RENDERING.md`, `docs/reference/TUI_THEMES.md`, `docs/superpowers/runs/2026-12-04-chat-reading-and-diff-verification.md`. / 按真实入口与测量结果修订。

- [ ] Run `cargo test --locked -p shared-ui-logic -p aleph-tui`, `just panel-tsx-test`, `node --test --test-reporter=tap interfaces/panel/web/host.test.mjs`, `just panel-tsx-web`, `just panel-tsx-bundle`, and `cargo test --locked -p aleph-nsh-shell --features tsx-panel`. Verify with isolated local Core data in packaged Web Panel, native macOS Panel and terminal. Retry normal Web CSP loading and record host limitations separately from verified assertions. / 完整回归并走实际宿主。
- [ ] Pair warmed before/after measurements at the three workload sizes with identical recorded inputs and viewport. Use temporary build outputs and a detached baseline checkout pinned to `7baabe3d9` where production build artifacts are needed. Report medians, p95, sample counts, row visits, renders, validated output and physical lines in the same feature scope. Include exact commands, commits and the coverage limits of helper-level timings. / 用同一输入和口径跑配对测量，记录基线与候选版本、运行命令和微基准边界。
- [ ] Update reference docs in Chinese and English and signpost the prior verification. Run `git diff --check` and confirm locator targets. / 校对双语文档。
- [ ] Obtain independent whole-branch review, resolve actionable findings, rerun affected checks and commit the verification and docs on `refactor/chat-presentation`. Inspect final status and report delivered and unverified items. / 审阅、修复、复测并提交。
