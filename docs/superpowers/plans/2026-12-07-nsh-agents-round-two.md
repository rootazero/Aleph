# NSH Agents Round Two Implementation Plan / NSH 智能体标签页第二轮恢复实施计划

> Approved implementation plan for the shared sidebar. See the [round-one design](../specs/2026-12-06-nsh-agents-restoration-design.md) for the existing workspace and authorization contracts. / 本文记录已确认的共用侧栏实施方案。既有工作区和授权契约见[第一轮设计](../specs/2026-12-06-nsh-agents-restoration-design.md)。

**Goal** — Restore the Agents directory left rail and the five detail pages' content and elements to the `4cc118298` baseline, on top of the Capability-era implementation that already landed in round one. / 在第一轮已落地的 Capability 实现之上，把智能体目录左栏与五个详情页的内容和元素恢复到 `4cc118298` 基点。

**Architecture** — The mounted `Agents` module keeps owning presentation state. The directory moves into the Shell's existing desktop left-rail slot, following the `MemoryNebula` publish pattern, so the bottom-left module switcher in `ChatSidebar` stays available. Detail pages stay inline in the module and consume existing authorized RPCs through `PanelSdk`. No Rust Core change is required. / 挂载的 `Agents` 模块继续持有显示状态。目录按 `MemoryNebula` 的发布模式移入 Shell 现有桌面左栏插槽，`ChatSidebar` 左下角模块切换入口保持可用。详情页仍在模块内联，通过 `PanelSdk` 消费既有授权 RPC。不需要改 Rust Core。

**Tech Stack** — NSH TSX, shared Panel SDK and Panel chrome (`PanelChrome.tsx`, `panelLook.tsx`), NSH test runner. / NSH TSX、共享 Panel SDK 与 Panel 控件（`PanelChrome.tsx`、`panelLook.tsx`）、NSH 测试运行器。

**Spec** — [NSH Agents restoration design / 设计稿](../specs/2026-12-06-nsh-agents-restoration-design.md) · [Round one plan / 第一轮计划](2026-12-06-nsh-agents-restoration.md)

## Implementation record / 实施记录

Extended the existing directory, settings, and capability tests in place. Added coverage for Chinese across all five pages and for a create-only file write with a failed confirmation. The initial Shell case reproduced the directory appearing beside the shared rail before the fix. The notes below retain the original test and commit breakdown. Results and measurements are in the reference report. / 在现有目录、设置和 Capability 用例中扩展断言，新增中文五页及文件仅创建写入后确认失败的用例。Shell 用例先复现目录出现在共用左栏之外，再验证修复。下方保留原拟测试和提交拆分，实际验收与实测见参考报告。 [Agents 第二轮 / Agents round two](../../reference/NSH_PANEL_ROUND_TWO.md#agents-第二轮--agents-round-two)

The production changes landed in `0b13f26e05`, and the native and Web replay harness updates landed in `2ee78dc053`. The completed Panel run passed all 376 tests, including the existing authorization and stale-response regressions. / 生产变更提交于 `0b13f26e05`，原生和 Web 回放工具变更提交于 `2ee78dc053`。Panel 全量 376 项全部通过，包括既有授权和陈旧响应回归。

The Files page keeps other Core-supported workspace files after the five fixed rows and leaves `MEMORY.md` to the Memory module. The compact create action retains the shared labeled control. Skills presents catalog and filter empty states using the shared controls. / 文件页在五个固定项之后继续显示 Core 支持的其他工作区文件，`MEMORY.md` 归记忆模块。紧凑目录的创建操作使用有文字的共用控件。技能页使用共用控件呈现目录与筛选空态。

## Global constraints / 全局约束

- Deliver in `.worktrees/nsh-agents-round-two` on `restore/nsh-agents-round-two`, based on `6ce5b31111`. Compare product behavior with `4cc118298`. / 在 `.worktrees/nsh-agents-round-two` 的 `restore/nsh-agents-round-two` 分支交付，实施基线为 `6ce5b31111`，产品行为对照 `4cc118298`。
- Keep existing Capability permissions, authorization gates, and shared Panel components. Rust Core owns state, persistence, and authorization. / 保留现有 Capability 权限、授权门与共享 Panel 控件。Rust Core 管理状态、持久化和授权。
- Do not add RPC methods, registries, or globals. The RPC audit found zero baseline gaps; a new method would be scope creep. / 不新增 RPC 方法、registry 或全局状态。RPC 审计确认基线零缺口，新增方法属于范围外扩张。
- User-facing workspaces retain the current locale convention: a `chinese: () => boolean` prop plus a local `label(zh, en)` helper. Do not introduce a new i18n framework. / 沿用现有界面语言约定：`chinese: () => boolean` 属性加本地 `label(zh, en)` 辅助函数。不引入新的 i18n 框架。
- New code comments are in English. Documentation is bilingual. / 代码注释用英文，文档中英双语。
- Run tests for specific regressions and confirm behavior through the normal Shell entry. Only independent reviews and investigations run concurrently with a writer. / 为具体回归加验证，通过正常 Shell 入口测试。仅独立复核与调查可与写入并行。

## Scan summary / 扫描结论

The following counts use the primary status of each audit row. The four detail-page counts cover the baseline pages and omit the separately audited channel settings selector. / 下表按每行主状态统计。四个详情页的统计覆盖基线功能，频道设置的独立选择器另行核对。

| 范围 / Scope | 核对项 / Audited | 保留 / Kept | 降级 / Degraded | 缺失 / Missing |
|---|---|---|---|---|
| 目录、左栏、手机布局 / Directory, sidebar, phone layout | 38 | 14 | 23 | 1 |
| 概览设置 / Overview settings | 52 | 19 | 25 | 8 |
| 文件、技能、通道、团队 / Files, Skills, Channels, Teams | 65 | 19 | 39 | 7 |

| 对照 / Reference | 模式 / Pattern | Aleph 映射 / Aleph mapping |
|---|---|---|
| `4cc118298` `components/mode_sidebar.rs` 与 `platform/wide/views/agents/` | 目录与详情并列，底部统一切换模块，五个详情页共用导航。 / The directory and detail sit side by side, with one module switcher and shared subpage navigation. | 继续使用 `Shell`、`ChatSidebar`、`PaneFrame`、`NavigationRow` 和 `PanelTabs`。 / Use the existing Shell and shared Panel controls. |
| noop `app/ui/sidebar.tsx`、`controls.tsx` | 选择状态、动作按钮和徽章由应用的公共控件层提供。 / Shared application controls own selection styling, actions, and badges. | 以 `NavigationRow`、`PanelAction` 和现有设置行统一智能体控件。 / Use Aleph navigation rows, actions, and settings rows. |
| NSH Tasks `examples/tasks/App.tsx`、Gallery `demos/SplitViewDemo.tsx`、NSH App Stories | 窄屏列表进入详情，宽屏保留两栏。 / Compact layouts drill down from a list, while wide layouts retain both panes. | Shell 管理左栏，Agents 保留单一选择状态。 / Shell hosts the sidebar and Agents keeps one selection state. |
| NSH Gallery 控件及 ADR、协议文档 / NSH Gallery, ADRs, and protocol | 原生选择框、复选框与文本输入负责交互，宿主与 Core 通过协议分界。 / Native selectors, checkboxes, and inputs handle interaction, with the protocol separating host and Core. | 模型与默认项复用 `SettingsSelect`，技能搜索复用 `ListFilter`，保留 `PanelSdk` 的现有调用。 / Reuse `SettingsSelect`, `ListFilter`, and current `PanelSdk` calls. |

The code-only Panel graph was refreshed in the round-two worktree before implementation. Graphify indexed 205 code files and produced 2,649 nodes and 8,008 edges. A query resolved `Agents`, the four detail components, `SettingsSelect`, `NavigationRow`, and `PanelTabs`. / 实施前在本轮 worktree 刷新 Panel 代码图。Graphify 索引 205 个代码文件，生成 2,649 个节点和 8,008 条边，并核对智能体工作区及共享控件入口。

**RPC verdict / RPC 结论** — Every baseline Agents call (`agents.list/get/create/update/delete/set_default`, `agents.files.list/get/set`, `agents.bindings`, `agents.teams`, `skills.status`, `providers.catalog`, `users.list`) still exists in Rust Core with a production registration and a shared v1 mount. Two backward-compatible extensions exist (`include_missing_identity_files`, `create_only`). `skills.status` now observes a dormant provider without implicitly starting it; `skills.refresh` is the explicit start and the current `AgentSkills.tsx:51` already calls it. **No Core work is required for this round.** / 基线全部智能体调用在 Rust Core 中仍然存在，且有生产注册与共享 v1 挂载。存在两个向后兼容扩展。`skills.status` 现在观察休眠提供者而不再隐式启动，`skills.refresh` 是显式启动且当前 `AgentSkills.tsx:51` 已调用。**本轮不需要 Core 工作。**

**Baseline test contract / 基线测试契约** — `nsh test interfaces/panel/App.test.tsx --filter Agent` is **51 passed / 0 failed** at `6ce5b31111` (6m44s). This is the Capability-era acceptance contract and must stay green. / `6ce5b31111` 上 `nsh test interfaces/panel/App.test.tsx --filter Agent` 为 **51 通过 / 0 失败**（6 分 44 秒）。这是 Capability 时代的验收契约，必须保持通过。

## Scope decisions / 范围决策

- **D1 — Left rail / 左栏.** Baseline wide layout puts the Agents directory in the left column with the module switcher at the bottom (`interfaces/webchat/src/components/mode_sidebar.rs:143`, `:152`, `:170`). Current Agents renders the directory inside the module body as a `w-72` `PaneFrame`. Restore by publishing the directory into the Shell's desktop left rail with the same slot mechanism Memory uses (`Shell.tsx:880` `setMemorySidebar`, `:881` `activeMemorySidebar`, `:919-928` children priority). `ChatSidebar` keeps its own bottom-left `Popover` module switcher (`shell/ChatSidebar.tsx:92-112`), so replacing `SidebarModules` does not remove module switching. / 基线宽屏把目录放在左栏、模块切换入口在底部。当前目录在模块体内渲染为 `w-72` `PaneFrame`。按 Memory 的插槽机制把目录发布到 Shell 桌面左栏。`ChatSidebar` 自带左下角 `Popover` 模块切换器，替换 `SidebarModules` 不会移除模块切换。
- **D2 — Compact layout / 紧凑布局.** Baseline phone used two independent full-screen pages with no outer rail. Current compact layout always renders the 64px `Sidebar` rail (`shell/Sidebar.tsx:129`). Removing that rail is a Shell-level change that affects every module, so this round keeps the rail and restores only the Agents list/detail page flow inside the module. / 基线手机为两个独立全屏页且无外层轨。当前紧凑布局始终渲染 64px `Sidebar` 轨。移除该轨属于影响所有模块的 Shell 级改动，本轮保留外层轨，只在模块内恢复列表/详情页流程。
- **D3 — Localization / 本地化.** `Agents.tsx` already receives `chinese` and uses `label(zh, en)`. `AgentSettings.tsx`, `AgentFiles.tsx`, `AgentSkills.tsx` and `AgentLinks.tsx` have **zero** localized strings. Thread `chinese` into all four and localize every user-facing string. This is the single largest cross-cutting item and covers roughly 30 gap rows. / `Agents.tsx` 已接收 `chinese` 并使用 `label(zh, en)`。四个详情页**完全没有**本地化字符串。把 `chinese` 接入四页并本地化所有面向用户的字符串。这是最大的横切项，覆盖约 30 行缺口。
- **D4 — Out of scope / 范围外.** (a) `AgentBindingSelector` rows C12–C23: the baseline Channels page is read-only and never mounted that selector, so its absence is not a regression. (b) Trace page and Subagents tree gaps (artifact `3c7e7b06-…`): those live in `Overview.tsx`, `Subagents.tsx` and `PanelRightWorkspace.tsx`, not in the Agents tab. Record them; do not implement them here. / (a) `AgentBindingSelector`（C12–C23）：基线 Channels 页只读且从未挂载该选择器，缺失不是回归。(b) Trace 页与子代理树缺口位于 `Overview.tsx`、`Subagents.tsx`、`PanelRightWorkspace.tsx`，不在智能体标签页内。记录但不实施。

## Review focus / 复核重点

- Publishing the directory into the left rail must not break the existing directory tests that assert the in-module `PaneFrame role="navigation"`; the published and in-module renders must stay behaviorally identical. / 把目录发布到左栏不得破坏断言模块内 `PaneFrame role="navigation"` 的既有目录测试；发布版与模块内版行为必须一致。
- Resizing a selected narrow workspace must retain the selected agent and page. / 切换窗口宽度保留所选智能体和页签。
- A filtered directory after binding access is revoked must drop channel-derived badges and filters. / 绑定授权撤销后清理通道徽标与关联筛选。
- Switching the agent or connection mid-read must drop old file, skill, and relationship results. / 切换智能体或连接期间丢弃旧文件、技能和关系结果。
- The Files page must never overwrite a file with empty content after a failed read. / Files 页在读取失败后不得以空内容覆盖文件。

### Task 1 — Publish the Agents directory into the Shell left rail / 把目录发布到 Shell 左栏

**Files / 文件** — `interfaces/panel/shell/Shell.tsx`, `interfaces/panel/modules/Agents.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Extend the existing Shell sidebar rendering path. Each published render belongs to the mounted module and carries its module key. The Shell displays it only for the active key, and cleanup clears only the matching publication. Agents publishes its directory in wide desktop workbench layouts and uses the same directory renderer inside the module elsewhere. `ChatSidebar` keeps the module switcher. / 扩展现有 Shell 侧栏渲染路径。目录发布携带模块键并归挂载实例所有，Shell 仅渲染活动模块的目录，清理只撤下对应实例的内容。Agents 在宽屏桌面工作台发布目录，其余布局在模块内复用同一个目录渲染函数。模块切换沿用 `ChatSidebar`。

- [ ] Extend `Agent directory keeps selection across resize and updates default controls` to cover the published rail: assert the directory is published when the desktop workbench is active, and that the in-module directory is absent in that case. / 扩展该用例覆盖已发布左栏：断言桌面工作台激活时目录被发布，且此时模块内目录不存在。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Agent directory' --jobs 2`. Expect failure at the published-rail assertion. / 验证待恢复交互。
- [ ] Implement the Shell slot and the `Agents` publish/hide pair. Keep the module switcher reachable through `ChatSidebar`'s existing `Popover`. / 实现 Shell 插槽与 `Agents` 的发布/隐藏对。模块切换器仍通过 `ChatSidebar` 既有 `Popover` 可达。
- [ ] Restore directory row presentation per artifact `ee3f91c4` rows 5–22: primary full-width create button (wide) and plus-icon list cell (compact); four templates in order `assistant`, `expert`, `maker`, `companion`; category control as a wide dropdown and compact horizontal chips; row with leading emoji, `min-w-0 flex-1 truncate` name falling back to ID, channel name badges with full-name title, and a yellow default star; compact trailing arrow; localized loading, empty, and error states with an in-place retry. / 按 `ee3f91c4` 第 5–22 行恢复目录行呈现。
- [ ] Add the compact detail header `Set default` action for a non-default agent (row 23) reusing the existing `mutate({ action: "default", id })` and pending state. / 为非默认智能体补紧凑详情头部的 `Set default` 动作（第 23 行）。
- [ ] Run `nsh check interfaces/panel` and `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2`. Expect exit 0 and 51 or more passing. / 期望退出码 0 且至少 51 个通过。
- [ ] Commit `feat(panel): publish the agents directory into the shell rail`. / 提交左栏发布。

### Task 2 — Thread localization into the four detail pages / 把本地化接入四个详情页

**Files / 文件** — `interfaces/panel/modules/{Agents,AgentSettings,AgentFiles,AgentSkills,AgentLinks}.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Add `chinese: () => boolean` to each detail component's props and define `const label = (zh: string, en: string) => props.chinese() ? zh : en;` locally, matching `Agents.tsx:25`, `:29`. `Agents.tsx` passes `chinese={props.chinese}` to all four. No new i18n module, table, or context. / 给每个详情组件加 `chinese: () => boolean` 属性并本地定义 `label`，与 `Agents.tsx:25`、`:29` 一致。`Agents.tsx` 向四页传 `chinese={props.chinese}`。不新增 i18n 模块、表或 context。

- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2` first to record the green baseline. / 先记录绿色基线。
- [ ] Thread `chinese` into `AgentSettings`, `AgentFiles`, `AgentSkills`, `AgentLinks` and localize every user-facing string, including labels, placeholders, loading text, save/saving button text, success and failure messages, empty states, and status badges. Cover artifact `4ed519d0` rows 2, 4, 8, 10, 13, 14, 24, 25, 31, 33, 36, 37, 40, 41, 44, 46, 48, 49 and artifact `d7ff96c3` rows F2, F4, F19, S2, S3, S11, S13, S14, S18, C3, C4, C6, C9, T2, T4, T9, T10, T12. / 接入 `chinese` 并本地化所有面向用户的字符串。
- [ ] Add `Agent detail pages localize every status and action in Chinese` to `App.test.tsx`, asserting the Chinese rendering of at least one string per page. / 新增该用例，每页至少断言一个中文串。
- [ ] Run `nsh check interfaces/panel` and `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2`. Expect exit 0. / 期望退出码 0。
- [ ] Commit `feat(panel): localize the agents detail pages`. / 提交详情页本地化。

### Task 3 — Restore the Overview / Settings elements / 恢复概览页元素

**Files / 文件** — `interfaces/panel/modules/AgentSettings.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Keep the existing `agents.get` / `agents.update` / `providers.catalog` / `users.list` reads and writes and the existing write-then-read-back confirmation. Only presentation and the derived warning/explanation states change. / 保留既有读写与写后回读确认，只改呈现与派生的警告/说明状态。

- [ ] Add `Agent settings renders the baseline identity, model, and access cards` to `App.test.tsx`, asserting the three bordered cards, the `Agent ID` label, the `🤖` and `Agent name` placeholders, the two-line description placeholder, and the `Model Configuration` heading. / 新增该用例。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Agent settings' --jobs 2`. Expect failure at the first missing element. / 验证现状缺失。
- [ ] Restore the three independent bordered cards with the `Identity` and `Model Configuration` headings, the wide two-column responsive form with ID and description spanning both columns, and the narrow single-column fallback (rows 1–4, 14). / 恢复三张独立边框卡片、两个分组标题与响应式布局。
- [ ] Restore the Agent ID read-only monospace field with select-all affordance using `Input`'s `readonly` + `selectTextOnFocus` (row 6), and the two-line description textarea using `Input multiline submitBehavior="newline" autoCorrect={false} autoCapitalize="none"` with a class-fixed minimum height (rows 12, 13; NSH has no `rows` attribute and no native resize handle). / 恢复只读等宽 ID 字段与两行描述输入框。
- [ ] Restore the compact model selector and the catalog warnings: a legacy bare-string model displays as `Inherit system default` while the untouched value is preserved, a selection outside the catalog shows the provider-removed warning, and `Inherit system default` stays selectable when the catalog fails to load (rows 16, 20–22). / 恢复紧凑模型选择器与目录警告。
- [ ] Review access-list wording against `allowed_users_applied_live`. Show the known principal ID, preserve a removable or re-checkable unknown principal from the confirmed definition, distinguish roster failure from a successful empty roster, and explain empty and non-empty access lists. / 按 `allowed_users_applied_live` 校准权限提示。显示已知用户 ID，保留已确认的未知授权项且允许取消或重新勾选，区分读取失败与空目录，说明空名单与非空名单权限语义。
- [ ] Restore the save area at the form bottom with a top divider and right-aligned button, the `Saving` button text, the restart-required hint that includes `changes.name`, and the green success versus danger failure styling that preserves server error detail (rows 44, 46, 48, 50). / 恢复底部保存区与结果样式。
- [ ] Run `nsh check interfaces/panel` and `nsh test interfaces/panel/App.test.tsx --filter 'Agent settings' --jobs 2`. Expect exit 0. / 期望退出码 0。
- [ ] Commit `feat(panel): restore the agents overview elements`. / 提交概览页元素。

### Task 4 — Restore the Files page / 恢复文件页

**Files / 文件** — `interfaces/panel/modules/AgentFiles.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Keep `agents.files.list` with `include_missing_identity_files: true`, `agents.files.get`, and `agents.files.set` with `create_only: true` for creation. Restore the two-column layout so the list and editor are visible at the same time. / 保留既有 RPC，恢复双栏布局使列表与编辑器同时可见。

- [ ] Add `Agent files show the fixed identity list beside the editor` to `App.test.tsx`, asserting the five fixed rows in order `SOUL.md`, `IDENTITY.md`, `AGENTS.md`, `TOOLS.md`, `HEARTBEAT.md`, the `Identity Files` heading, the `Select a file to edit` placeholder when nothing is selected, a missing file's grey row with its own `create` button, and the always-visible `Save Changes` button. / 新增该用例。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Agent detail pages' --jobs 2`. Expect failure at the two-column assertion. / 验证现状缺失。
- [ ] Restore the 256px list beside the adaptive editor as two independent bordered rounded panels, the `Identity Files` heading, the fixed five-row order that excludes `MEMORY.md`, grey rows with a per-row `create` button for missing files, the selected-row background with an accent filename, and the `Select a file to edit` placeholder (rows F1–F4, F8, F9). / 恢复 256px 列表与自适应编辑区、固定五行、缺失行创建按钮、选中态与占位文案。
- [ ] Restore the editor: monospace filename header, a multiline monospace textarea that initializes the draft on open with spell checking off and no manual resize, a continuously visible `Save Changes` button that switches to `Saving…` and disables while saving, and green success versus red failure message bars with a dedicated admin-denial explanation (rows F11–F14, F17, F18). Keep the existing safety behavior that clears content, shows the error, and disables save after a failed read (row F16). / 恢复编辑器各元素，并保留读取失败后清空、报错、禁用保存的既有安全行为。
- [ ] After creating a missing file, refresh the metadata, select the new file, and open an empty editor (row F10). Clear the previous save message and read error when another file is selected (row F20). / 创建缺失文件后刷新元数据、选中新文件并打开空编辑器；切换文件时清除旧消息与旧错误。
- [ ] Run `nsh check interfaces/panel` and `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2`. Expect exit 0. / 期望退出码 0。
- [ ] Commit `feat(panel): restore the agents files workspace`. / 提交文件页。

### Task 5 — Restore the Skills, Channels, and Teams pages / 恢复技能、通道与团队页

**Files / 文件** — `interfaces/panel/modules/{AgentSkills,AgentLinks}.tsx`, `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — `AgentSkills` keeps `skills.status`, `skills.refresh`, and the `agents.update` `skills_blacklist` patch. `AgentLinks` keeps `agents.bindings` and `agents.teams` read-only. Do not add a binding editor: the baseline Channels page is read-only (row C1) and `channels.set_agent` was never called from it. / `AgentSkills` 保留既有 RPC 与黑名单 patch。`AgentLinks` 保留只读的 `agents.bindings` 与 `agents.teams`。不新增绑定编辑器：基线 Channels 页只读且从未调用 `channels.set_agent`。

- [ ] Add `Agent skills, channels, and teams render the baseline containers and badges` to `App.test.tsx`, asserting the skills search placeholder and per-row checkbox, the `Channel Binding` card with a green `BOUND` badge and the settings guidance when unbound, and the teams cards with an `Active` badge, a `Leader` field, and a member count. / 新增该用例。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Agent detail pages' --jobs 2`. Expect failure at the first missing container or badge. / 验证现状缺失。
- [ ] In `AgentSkills`, restore the centered localized loading state that hides the form until loaded, the search input with its localized placeholder, case-insensitive substring filtering over both `name` and `id`, the rounded bordered list with row dividers, per-row `Checkbox` instead of the current control, clearing the previous save feedback on toggle, the bottom-right `Save Skills` button that becomes `Saving…` and disables, and green versus red message blocks (rows S2–S5, S8, S10, S11, S13, S14). Keep the empty-catalog and no-match behavior with no dedicated empty text (row S15). / 恢复技能页各元素，并保留空目录与无匹配的既有行为。
- [ ] In `AgentLinks` Channels, restore the rounded bordered `Channel Binding` card, the grey `Not Bound` badge plus the "Go to Settings → Channels to bind this agent" guidance when unbound, the green `BOUND` badge when bound, and all channel IDs in a wrapping horizontal layout (rows C4–C8). / 恢复通道页卡片、徽章、引导文案与换行布局。
- [ ] In `AgentLinks` Teams, restore the rounded bordered empty-state card with the "ask any agent to create a team that includes this agent as a member" guidance, per-team bordered cards with spacing, the name truncated beside the status badge, a green `Active` badge for `status === "active"` and a grey `Disbanded` badge otherwise, and a separate smaller row for `Leader: <leader_id>` and `<member_count> members` (rows T3–T11). / 恢复团队页空态、卡片、徽章与字段行。
- [ ] Run `nsh check interfaces/panel` and `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2`. Expect exit 0. / 期望退出码 0。
- [ ] Commit `feat(panel): restore the agents skills, channels, and teams pages`. / 提交技能、通道与团队页。

### Task 6 — Verify, document, and record the out-of-scope gaps / 验证、文档与范围外缺口记录

**Files / 文件** — `interfaces/panel/App.test.tsx`, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/NSH_PANEL_ROUND_TWO.md`.

**Interfaces / 接口** — Verification runs through the normal Shell entry. Documentation records verified names, routes, methods, and limitations, plus the round-two result and the recorded out-of-scope list. / 验证通过正常 Shell 入口。文档记录已核实的名称、路由、方法与限制，以及本轮结果和范围外清单。

- [ ] Run `nsh check interfaces/panel` and `nsh test interfaces/panel/App.test.tsx --filter Agent --jobs 2`, then the full `nsh test interfaces/panel/App.test.tsx --jobs 2`. Expect exit 0 with no fewer than the 51 baseline Agent tests passing. / 依次运行定向与全量测试，期望退出码 0 且智能体用例不少于基线 51 个。
- [ ] Build and launch the macOS review app from this branch and walk the wide and compact Agents directory and all five detail pages through the native accessibility tree. Confirm the published left rail, the module switcher, and every restored element. / 从本分支构建并启动 macOS 审核 App，通过原生无障碍树走查宽屏与紧凑的目录及五个详情页。
- [ ] Replay the same seeded actions on `6ce5b31111` and the candidate in the same runtime and viewport. Record roster and detail reads, mutation confirmation reads, selection and page-entry latency, and changed production lines. Report speed or size changes with the measured values. / 在相同运行时与窗口尺寸下，用同一数据重放 `6ce5b31111` 和候选版本。记录目录与详情读取、写后确认请求、选择与页签进入耗时以及生产代码行数，改善幅度以实测值为准。
- [ ] Update the Agents entries in `docs/reference/FEATURE_LOCATOR.md` against verified names, routes, methods, and limitations. / 按已核实的名称、路由、方法与限制更新 `FEATURE_LOCATOR.md` 的智能体条目。
- [ ] Add a round-two section to `docs/reference/NSH_PANEL_ROUND_TWO.md` recording the scan counts, the RPC verdict, the left-rail decision, the localization threading, and the verification result. / 在 `NSH_PANEL_ROUND_TWO.md` 增加第二轮小节。
- [ ] Record the out-of-scope gaps so they are not lost: the Trace page items (artifact `3c7e7b06` rows 4, 5, 10, 15, 19, 24, 28, 29, 31, 33) and the Subagents tree items (rows 58, 59, 61, 66, 72–78, 80, 87, 88, 90, 92, 93, 105–107), plus the `AgentBindingSelector` reference component (artifact `d7ff96c3` rows C12–C23). / 记录范围外缺口，避免遗失。
- [ ] Request an independent, read-only completed-branch review. Resolve verified regressions with the smallest permanent correction and rerun affected checks. / 请求独立的只读完成分支复核，用最小永久修正解决已核实回归并重跑受影响检查。
- [ ] Commit `docs(panel): record the agents round two restoration`. / 提交文档。

## Out of scope / 范围外

Recorded, not implemented in this round. / 已记录，本轮不实施。

- **Trace page / 追踪页** — `Overview.tsx` and `AgentTrace.tsx`. Missing: the subtree panel's "open full view" button, the `/dashboard/subagents` deep link revealing the right tree slot, 4× and 8× replay speeds, and the 600ms-per-step 1× cadence. Degraded: Live-mode clearing behavior, live trace retention, replay error text, playing while stepping, and the InProgress/Success/Failed/Pending status colors. / 缺失：子树面板「打开完整视图」按钮、深链揭示右侧树槽、4× 与 8× 回放速度、1× 每步 600ms 节奏。降级：Live 清空行为、实时轨迹保留、回放错误文本、播放中单步、状态颜色。
- **Subagents tree / 子代理树** — `Subagents.tsx` and `PanelRightWorkspace.tsx`. Missing: the depth, agent, tool, elapsed, and active rollups, the depth sparkline, the per-node activity heat bar, the `llm_thinking` activity hint, the descendant count, and the emoji/avatar fallback with FNV-1a colors. Degraded: event-incremental merge against the cold snapshot, cross-session global sorting, tree indentation and connector lines, lifecycle glyph colors, the detail drawer, and shared workspace selection. / 缺失：深度、智能体、工具、耗时与活跃汇总、深度 sparkline、活动热度条、`llm_thinking` 提示、后代数量、emoji/头像回退与 FNV-1a 配色。降级：事件增量合并、跨 session 全局排序、缩进与连接线、生命周期字形颜色、详情抽屉、共享工作区选择。
- **`AgentBindingSelector`** — Baseline Channels is read-only and never mounted it. `channels.set_agent` exists in Core with production registration and a v1 mount, so adding binding editing later is a Panel-only change. / 基线 Channels 只读且从未挂载该组件。`channels.set_agent` 在 Core 中已有生产注册与 v1 挂载，后续增加绑定编辑只需改 Panel。
- **Outer compact rail / 紧凑外层轨** — Removing the always-on 64px `Sidebar` in compact layout affects every module and needs a separate Shell-level decision. / 移除紧凑布局常驻的 64px `Sidebar` 影响所有模块，需要单独的 Shell 级决策。
- **Unexercised Core capabilities / 未消费的 Core 能力** — Skill availability and provider state, model lifecycle/capability/cost metadata, team member previews and last messages, file `modified_at`/`is_bootstrap`, and `agents.tools_schema`. All are already returned by Core; consuming them is a product decision, not a baseline regression. / 技能可用性与提供者状态、模型生命周期/能力/成本元数据、团队成员预览与最近消息、文件 `modified_at`/`is_bootstrap`、`agents.tools_schema`。Core 均已返回，是否消费属于产品决策，不是基线回归。
