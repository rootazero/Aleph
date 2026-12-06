# NSH Panel Experience Restoration Implementation Plan / NSH Panel 体验恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标.** 在现役 NSH 桌面与 Web Panel 恢复历史可达功能和统一界面，移除 Raycast 式全局搜索。 / Restore historical user-facing behavior and a shared interface on the active NSH Desktop and Web Panel, and remove Raycast-style global search.

**Architecture / 架构.** 现有 Shell 消费 Rust 的 Panel 投影，页面通过现有 SDK 和 Gateway 获取数据。页面管理筛选、焦点和草稿。共享组件提供左右栏、Tab、弹出菜单和表单表现，原有路由和授权继续使用。 / The existing Shell consumes the Rust projection, and views use the existing SDK and Gateway. Views own filters, focus, and drafts. Shared components supply pane, tab, popover, and form presentation over existing routing and authorization.

**Tech Stack / 技术栈.** NSH TSX, Rust (`aleph-panel-ui`, `shared-ui-logic`, `alephcore`), Windows NSH Desktop, Gateway Web, Playwright, Python native UI replay.

**Spec / 设计.** [已确认的恢复设计 / Approved restoration design](../specs/2026-12-05-nsh-panel-ui-restoration-design.md).

## Global Constraints / 全局约束

- 历史行为以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 为准。现状测量使用 `169fc17c1b989ccb9c9b8658a009836acc289eea`。所有产品变更和提交都在 `.worktrees/restore-nsh-panel-ui` 的 `restore-nsh-panel-ui` 分支。 / Use `4cc118298a232ae0f442c85806f3aec70f9b0106` for historical behavior and `169fc17c1b989ccb9c9b8658a009836acc289eea` for measurements. Keep all product changes and commits on `restore-nsh-panel-ui` in `.worktrees/restore-nsh-panel-ui`.
- Desktop 与 Web 共用 `interfaces/panel/App.tsx`。Rust Core 持有应用状态、设置及授权。动态能力遵循现有 Capability 契约。界面共享结构沿用 NSH 控件与现役令牌。 / Desktop and Web share `interfaces/panel/App.tsx`. Rust Core owns application state, settings, and authorization. Dynamic operations use the Capability contract. Shared UI uses NSH primitives and active theme tokens.
- 先连线、再扩展、最后清理。功能缺陷优先通过结构、类型或自动回放永久消除。代码注释用英文，文档中英双语。可独立交付或确需专长、隔离上下文及独立复核的工作可使用子代理，父会话负责集成。 / Wire existing functionality first, extend confirmed gaps next, and remove superseded code last. Prefer structural, type-level, or replay-based regression prevention. Use English code comments and bilingual docs. Delegate independently deliverable work or genuine specialist, isolation, or review work, and integrate it in the parent session.
- 已获确认的设计保留 `shell.palette` 存量 ID。现有默认 `Mod+K` 的动作改为聚焦可见过滤框，原 `Mod+Shift+K` 查找会话继续工作。输入法、斜杠命令、归档全文检索、菜单和抽屉均有独立行为。 / Keep the stored `shell.palette` ID. The default `Mod+K` focuses a visible filter. Keep `Mod+Shift+K` for finding conversations, alongside distinct IME, slash-command, archive-search, menu, and drawer behavior.

## Review Focus / 重点边界

1. 重连或能力撤出时，挂起的 RPC 返回旧数据。Task 6 验证详情清理、旧回包丢弃和重新进入。 / Task 6 checks stale replies after reconnect or revocation, detail disposal, and reentry.
2. 中文输入法组合期间触发 Enter、Escape 或全局绑定。Task 3 验证组合与提交时机，Task 4 验证命令绑定互斥。 / Tasks 3–4 cover Enter, Escape, and command bindings during Chinese composition and commit.
3. 现有自定义键、显式清除绑定或录键对话占用焦点。Task 4 固定 ID、绑定解析和录键优先级。 / Task 4 pins stored IDs, custom or cleared keys, and recorder priority.
4. 筛选去掉选中项，或用户从窄屏弹出菜单回到触发器。Task 3 验证路由和行标识，Task 5 验证菜单焦点往返。 / Tasks 3 and 5 check route and row identity when selection drops out of results and focus return from compact navigation.
5. 基线和新版本响应快慢受数据量、包缓存和 Core 启动影响。Task 7 固定负载和计时边界，保留每次样本。 / Task 7 fixes datasets and timing boundaries and retains each sample when cache, package, and Core startup affect latency.

---

## File map / 文件分工

| Owned boundary / 边界 | Paths / 路径 |
| --- | --- |
| Shell, focus, shortcuts / Shell、焦点和快捷键 | `interfaces/panel/shell/Shell.tsx`, `commands.ts`, `sdk.ts`, `ShortcutEditor.tsx`, shared `interfaces/panel/shell/ListFilter.tsx` |
| Navigation and frame / 导航与框架 | `interfaces/panel/shell/Sidebar.tsx`, `ChatSidebar.tsx`, `MoreDrawer.tsx`, `SettingsSidebar.tsx`, new `PanelChrome.tsx` for shared presentation |
| Domain views / 业务视图 | Existing `interfaces/panel/modules/{Chat,Sessions,Overview,Agents,Teams,Projects,Extensions,Terminal,MemoryVault,Voice,CommunityModule}.tsx` and their current detail modules |
| Rust projection and preference rules / Rust 投影与偏好 | `interfaces/panel/src/lib.rs`, `shared/ui_logic/src/{panel,prefs}/`, current `src/gateway/handlers/panel_capabilities.rs` when projection coverage requires it |
| Acceptance and navigation / 验收与工程导航 | `interfaces/panel/App.test.tsx`, existing `qa/nsh_{panel_parity,prefs,s2_shell,s3_chat}*` fixtures and drivers, `docs/superpowers/runs/2026-12-05-nsh-panel-ui-restoration-verification.md`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md` |

### Task 1. Lock the inventory and measurement inputs / 建立功能清单和测量输入

**Files / 文件.** Create the verification report above. Read historical `interfaces/webchat/src/{app.rs,components,platform}` and `locales` at `4cc118298`. Map to the current projection, module entry points and existing QA scripts. **Produces / 产出.** One inventory row per reachable action with historical anchor, current path, width/role/config, replay, and result. The report records revision, target, package digest, runtime versions, fixture digest, and artifact paths.

- [ ] 从历史 `app.rs`、`mode_sidebar.rs`、`platform/{wide,tablet,phone}` 的有效路由向下追踪，包括 Chat 会话与上下文、Dashboard 用量/日志/运行时、Memory Hub、Agents、Teams、Projects、Terminal、Extensions、Settings、More/Alerts，以及 Browser、Canvas、Voice、Cron、Subagents。补录角色与布局条件，区分已连线、需修复和新增缺口。 / Trace reachable routes and record width, permission, and conditions for each action. Cover the named primary and embedded routes and distinguish existing wiring, defects, and gaps.
- [ ] 用同一份隔离 Gateway 夹具为会话过滤建立 100 和 1,000 条会话两组数据，包含两个 Agent、相同标题、缺失主题、中英文标题及不同更新时间。把 Settings 的稳定中英文标签和 Tab 切换目标列入夹具，记录实际返回和渲染的会话数。复用两套已有 QA 驱动的启动、配对及关闭。 / Record both fixture sizes and edge-case rows, stable Settings labels, navigation targets, and actual returned and rendered conversation counts. Reuse the existing launch, pairing, and teardown drivers.
- [ ] 核验 `169fc17c1b` 的 `nsh test interfaces/panel`、`nsh check interfaces/panel`、`node --test interfaces/panel/web/host.test.mjs` 回执。已有 NSH 275/275、类型检查和 Node 51/51 的基线结果。记录用于 Task 7 成对测量的基线构建入口与环境。 / Verify the 275/275 NSH, type check, and 51/51 Node baseline receipts. Record the baseline build entry and environment for the paired measurements in Task 7.
- [ ] 逐行校对 Git 历史锚点和当前入口，提交 `docs(panel): inventory historical Panel parity`。 / Verify anchors and commit the inventory.

### Task 2. Reuse the completed Settings work / 复用已完成的设置工作

**Files / 文件.** Read reviewed `qa/nsh_prefs/README.md`, `qa/nsh_prefs/windows-settings.py`, `qa/nsh_prefs/web-settings-restoration.cjs` and `docs/superpowers/runs/2026-12-05-nsh-panel-settings-restoration-verification.md` on `restore-nsh-panel-settings`. **Produces / 产出.** Existing `SettingsAppearance`, `ShortcutEditor`, and `Prefs` with live appearance, locale and typing speed under existing persistence ownership.

- [ ] 在恢复分支按原顺序执行 `git cherry-pick -x abfa500761 b02958064e daa1682dea f5598e041a f05a1b3ce9 7e64402c68 64d15c52ac d69be4b821 0fe5765b0a`。逐个检查重复补丁、冲突与提交边界。 / Port the clean settings line in order with provenance. Check duplicates and conflicts at the commit boundaries.
- [ ] 运行 `just panel-tsx-test`，核对已有的 284 项 NSH、51 项 Web Host 测试和已验收的 6 项外观、en/zh/system、50–400 打字速度。核对快捷键录入、按键冲突、保留键和外观预览取消。 / Re-run the branch’s settings suite and compare with its acceptance receipts for the six appearance controls, locale modes, speed range, shortcut recording, collision, reserved keys, and preview cancellation.

### Task 3. Restore the inline filters / 恢复视图内即时过滤

**Files / 文件.** Modify `Sessions.tsx`, `SettingsSidebar.tsx`, `Sidebar.tsx`, `Shell.tsx` and `App.test.tsx`. Create `interfaces/panel/shell/ListFilter.tsx` for the common input and visible empty/filter labels. **Interfaces / 接口.** `ListFilter(props: { label: string, value: () => string, onChange: (value: string) => void, registerFocus?: FilterFocusRegistration })`. `type FilterFocusRegistration = (focus: () => boolean) => () => void`. Shell owns the currently mounted focus callback for each of the `module`, `settings`, and `navigation` locations. Each disposal clears only its own callback. A callback returns `true` only when its input is mounted, visible, and ready to focus. Keep `Sessions.focusRequest?: () => { search: boolean } | null` for Chat’s existing focus and reveal flow.

- [ ] 在 `App.test.tsx` 增加 `conversation filters preserve route and choose the visible row` 和 `Settings group filters apply without a submit`。验证 Agent 范围、标题缺失时匹配键、同名会话稳定标识、原有排序、空结果和清空恢复。设置测试用中文组名和英文页面名，验证匹配组显示子项。 / Add the named regressions and assert agent scope, title/key fallback, identity for duplicate titles, baseline order, empty and cleared results, bilingual labels, and group expansion.
- [ ] 执行 `nsh test interfaces/panel`，核实新增断言在旧路径上触发目标差异。 / Run the suite and observe the intended failures.
- [ ] 在三个现有列表中复用 `ListFilter`，查询直接使用各视图已加载数据。Escape 只在持有非空查询时清空并保留焦点。组合输入期间不消费选行、Escape 或全局命令，提交后重新过滤。路由和选中态继续使用原稳定键。 / Reuse `ListFilter` over data already loaded by each list. Clear a nonempty field on Escape while retaining focus. Leave selection, Escape, and shell shortcuts to the IME during composition, update on commit, and preserve route and selection by stable key.
- [ ] 运行 `just panel-tsx-test` 和中文输入回归，确认先前可达的归档全文搜索仍然显式提交。提交 `feat(panel): restore inline list filtering`。 / Pass the suite and the Chinese IME replay and confirm archive full-text search still submits explicitly.

### Task 4. Move palette actions and remove the overlay / 迁移原命令并清理搜索覆盖层

**Files / 文件.** Modify `Shell.tsx`, `commands.ts`, `commands.test.ts`, `ShortcutEditor.tsx`, `sdk.ts`, `interfaces/panel/src/lib.rs`, `shared/ui_logic/src/prefs/commands.rs`, and palette-specific tests in `App.test.tsx` and `qa/nsh_prefs`. Delete `interfaces/panel/shell/CommandPalette.tsx` once its consumers are migrated. **Consumes / 依赖.** Task 3’s `FilterFocusRegistration`. **Produces / 产出.** `shellCommands` action `focusFilter(): void` behind stored ID `shell.palette`, label `Focus filter` / `聚焦过滤框`, default `mod+k`.

- [ ] 添加 `saved focus-filter shortcuts keep their identifier` 和 `palette replacement focuses the visible pane` 两个回归。分别断言自定义键、显式清除、录键期间快捷键暂停、设置遮盖其他视图时只聚焦设置、无目标时焦点保留。确认活动会话停止与 `Mod+Shift+K` 路径仍可达。 / Add the two regressions covering custom and cleared keys, shortcut recording, pane visibility, no-target focus, and the stop and find-conversation actions. Run `nsh test interfaces/panel` to observe the expected failures before switching the binding.
- [ ] 改用 `focusFilter()`，当前列表优先，后备为可见导航。确保设置、主题、重连、停止回复和查找会话均有本页入口或既有键。保留 `shell.settings`、`shell.scheme`、`shell.reconnect`、`shell.slot.*` 和动态命令的绑定及生命周期。 / Replace the shell action with focus over the active list or visible navigation and map other actions onto their owning surfaces. Preserve the named bindable IDs and dynamic command lifetime.
- [ ] 移除 Shell 的弹窗状态、`CommandPalette.tsx`、`PanelModel::rank_commands` 与 Rust `rank` 路径。以 `git grep` 确认 `keywords`、`Command.group`、`menuCommands` 的消费者后清理仅用于排序/分组的字段。已有 `menu.*` 自定义绑定继续解析可达的 Tab。更新现役 QA 的旧弹窗操作，历史回执保留其原提交用途。 / Remove overlay state, renderer, and ranking. Inspect consumers before deleting ranking-only data and retain bindings for `menu.*` and current tabs. Update active QA while preserving historical receipts as revision-scoped evidence.
- [ ] 执行 `just panel-tsx-test`。用 `git grep -n -e CommandPalette -e rank_commands -- interfaces/panel shared/ui_logic` 核实无活动引用，提交 `refactor(panel): replace global palette with filter focus`。 / Verify the active references are gone and commit.

### Task 5. Share tabs, sidebars, popovers and frame / 统一 Tab、侧栏、菜单与框架

**Files / 文件.** Modify `Shell.tsx`, `Sidebar.tsx`, `ChatSidebar.tsx`, `MoreDrawer.tsx`, `SettingsSidebar.tsx`, `Settings.tsx`, `prefs.ts`, and active module panes as identified in Task 1. Create `PanelChrome.tsx`. **Consumes / 依赖.** `PanelView` and slot identity from `shell/view.ts`, Task 2 preferences, Task 3 `ListFilter`. **Produces / 产出.** `PaneFrame(props: { role: "navigation" | "main" | "detail", label?: string, children: JSX.Element })` and `NavigationRow(props: { label: string, selected: boolean, onPress: () => void, children?: JSX.Element })` using existing NSH View and Button conventions.

- [ ] 扩展 `desktop tabs keep the sidebar and switcher in place across modules` 和现有设置路由、主题测试。覆盖桌面锚定菜单、窄屏 More、Tab 选中标记、Escape 返回触发器、双语可访问名称、六项外观在每类栏位上的继承。 / Extend existing navigation and theme tests to cover popover, drawer, selection, focus return, bilingual accessible names, and appearance inheritance.
- [ ] 统一标题、分隔线、行、空状态和分栏样式，迁移 Shell 左栏、主栏、右详情栏、Chat 工具菜单及 More。保留宽屏分栏保存、短布局切到紧凑详情、当前路由和已选择项。把 Task 1 的每个 Tab 与嵌套页补入相同的视觉和导航骨架。 / Unify chrome and migrate the shell panes and navigation surfaces. Retain stored layouts, compact detail routing, and selection. Apply the shared primitives to each tab and nested page from Task 1.
- [ ] 运行 `just panel-tsx-test` 和桌面/Web 宽窄回放，截图覆盖亮/暗/Glass 与中英文，提交 `refactor(panel): unify tab and pane chrome`。 / Pass the suites and capture matched native and web views for themes, widths, and locales.

### Task 6. Close functional gaps through the existing owners / 依现有能力归属逐项恢复功能

**Files / 文件.** Start from Task 1’s row, corresponding Panel module, `shared/ui_logic/src/panel/projection.rs`, `src/gateway/handlers/panel_capabilities.rs`, `src/gateway/capability_ui.rs`, and `interfaces/panel/modules/CommunityModule.tsx`. **Consumes / 依赖.** `PanelSdk` and `PanelView`. **Produces / 产出.** A verified row per historical action and explicit coverage of existing NSH community tabs and authorization.

- [ ] 分组推进并各自独立提交。第一组 Chat、Dashboard、Agents、Memory。第二组 Teams、Projects、Extensions。第三组 Terminal、Browser、Canvas、Voice、Scheduler、Subagents 和窄屏入口。每组先复核现役入口与 RPC，再加只覆盖缺失行为的回归。 / Work in three independently testable groups. Confirm the current UI and RPC before adding a regression for the missing behavior in each group.
- [ ] 回接动作到已有 RPC、Capability 执行或宿主方法。只有查不到既有契约时才扩展 Rust owner。复用现有投影、连接代际与 SDK 取消机制，避免旧回包重新写入已关闭或已撤销的详情。 / Connect actions to existing RPC, Capability or host commands. Extend the Rust owner for a proven contract gap, and fence stale results through existing projection, connection and cancellation boundaries.
- [ ] 延迟旧连接响应后切换连接并撤销 Capability。验证详情消失、旧响应丢弃、拒绝状态明确、新连接可重载。检查 `CommunityModule` 只转发允许的方法，Web 与桌面各覆盖可用/禁止、空/加载/失败/重试。 / Replay delayed results, a connection change, and capability revocation. Check disposal, stale result rejection, displayed denial, and recovery. Confirm allowed methods and normal, empty, loading, failed, and retry states on both hosts.
- [ ] 查找并删除本组被替换的连线，运行 `just panel-tsx-test` 及对应的路由定向回放，在涉 Rust 的组运行对应包或 handler 的定向测试。 / Remove this group’s superseded wiring, run the shared suite plus route replays, and exercise the focused Rust owner where changed.

### Task 7. Verify, measure, and update the references / 验收、实测和更新参考文档

**Files / 文件.** Extend `qa/nsh_prefs/web-settings-restoration.cjs` and `qa/nsh_prefs/windows-settings.py` with a replay for the same actions on both revisions. Update the verification report and `docs/reference/FEATURE_LOCATOR.md` §§6, 7.5, `docs/reference/DESKTOP_SHELL.md`, and other active reference sections changed by Task 6. **Consumes / 依赖.** Task 1 fixtures, inventory, revision and reproducibility fields.

- [ ] 用 `just panel-tsx-bundle` 和 `just panel-tsx-web` 生成成对包，同一测试进程配置跑基线与变更后版本。测输入到结果、Tab 动作到可交互内容、进程或新浏览器上下文启动到 Panel 可交互。筛选采用基线和结果均可执行的页内输入，另外记录实现后全局快捷键的聚焦是否正确。热路径 5 次预热，之后每主机/版本/数据规模至少 30 次有效样本。冷启动每次使用同一初始 profile 副本，注明 Core 进程状态。 / Build paired packages and measure matched input-to-results, tab-to-interactive content, and cold startup. Measure from the inline input present in both revisions and verify post-change shortcut focus separately. Record five warmups and at least 30 valid samples for each host, revision and dataset combination. Define the initial profile and Core state for cold start.
- [ ] 原样保留成功样本和超时，单独报告错误率。用单调时钟，端点为自动驱动观测到目标可访问元素或列表结果。按最近秩计算 P95，并汇报样本数、中位数、P95、前后比值。源代码用 `git diff-tree --numstat` 对空树统一计数，范围是 `interfaces/panel`、`shared/ui_logic/src/{panel,prefs}`、两个 desktop Panel 适配文件。单列独立测试，记录 In-file 测试包含在源文件行数中。包体积附哈希和构建配置。 / Keep successes and timeouts, report error rate, and use a monotonic clock to the driver-observed target. Report sample count, median, nearest-rank P95, ratio, scoped lines split by standalone tests, and artifact bytes with digests. In-file tests count with source.
- [ ] 交叉回放 Windows 原生、Chrome Web 和已有的权限场景。提交之前检查功能矩阵全部有状态，100× 或减半目标按数据报告。确认 `just panel-tsx-test` 和受影响 Rust 定向检查结果，更新文档链接及完成状态，提交 `docs(panel): record restoration parity and measurements`。 / Replay native Windows, Chrome Web, and authorization scenarios. Verify a disposition for every row, report the performance goals from actual data, run the final suites and targeted checks, update references, and commit.
