# NSH Panel Plugin Settings Implementation Plan / NSH Panel 插件设置实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标** — 在 NSH Panel 恢复 `4cc118298` 中插件管理的布局、操作和反馈，并用真实 Gateway 验收。 / Restore the historical plugin management layout, interactions, and feedback and verify them against the real Gateway.

**Architecture / 架构** — `Settings` 挂载插件页并提供连接绑定的 `PanelSdk`、Capability 设置模型和语言。插件页通过独立读状态和有类型的写操作调用现有 Gateway，使用共享 Panel 外观、NSH 原生控件和 Core 回执。 / Settings supplies the connection-bound SDK, capability settings model and locale. The page calls existing Gateway methods through independent reads and typed write operations, and uses shared appearance, native NSH controls and Core receipts.

**Tech Stack / 技术栈** — NSH TSX、`nsh/base`、Rust Core、Desktop IPC、NSH Web host、Playwright、macOS AX。

**Spec / 设计** — [NSH Panel plugin settings restoration](../specs/2026-12-05-nsh-panel-plugin-settings-design.md)。

## Global Constraints / 全局约束

- 在 `.worktrees/nsh-restore-panel-plugins` 的 `nsh/restore-panel-plugins` 分支工作。实现基线 `f9e798497`，历史参考 `4cc118298`。 / Work in the named isolated branch; use `f9e798497` as the implementation baseline and `4cc118298` as the historical reference.
- Rust Core 拥有实例、授权和持久化。激活先走 `capabilities.settings.list/set`，仅明确 `-32601` 回落旧 API。安装继续省略 `scope`，默认 `user`，清单标为 `global`。 / Keep Core authoritative. Use the capability API for activation, fall back only on explicit `-32601`, and preserve the implicit `user` installation scope reported as `global`.
- 复用当前 `nsh`、`nsh/base`、`panelLook`、Shell 插槽和语言信号。桌面验收经 Desktop IPC，Web 验收经 `/v1/panel/`。 / Reuse the current NSH runtime, controls, appearance, shell slots, and locale signal. Verify Desktop IPC and `/v1/panel/` independently.
- UI 中英双语，Core 诊断原文配本地化上下文，代码注释英文，交付文档双语。 / Localize UI copy and diagnostic context, preserve Core text, use English code comments and bilingual documentation.

## Review Focus / 审查重点

- 两个目录提供同名项，项目实例同名，目录名与实际插件 ID 不一致。选择的市场和回执 selector 决定目标。 / Same-name offers, scoped instances and different manifest IDs must not cause false confirmation. Task 1.
- 目录查询逆序完成，或旧连接在离开页后返回。只有当前连接和最新结果可以改变视图。 / Ignore superseded queries and late results from an old connection. Task 1.
- Core 已保存注册，索引同步失败，随后又出现读错误。应保留已知注册项和重试的上下文。 / Preserve saved registrations and retry context across sync and read failures. Task 1.
- 开关遇到修订冲突、只读限制和旧服务器不支持。重新显示权威值，只有明确不支持才可走旧写入口。 / Restore the authoritative value after conflict, respect read-only limits, and use legacy writes only after explicit unsupported. Task 2.
- 窄屏和长中文文本下，键盘仍能进入对话框、提交或取消并返回入口。 / Preserve keyboard navigation, submission, dismissal and focus restoration under compact layout and long copy. Task 3.

## File Map / 文件职责

| 文件 / File | 职责 / Responsibility |
| --- | --- |
| `interfaces/panel/shell/GatewayPlugins.tsx` | 设置页、安装对话框、注册项与插件卡片，替换现有扁平表单。 / Page, dialog, registrations, and installed cards replace the flat forms. |
| `interfaces/panel/shell/gatewayPluginSettings.ts` | 按 Core 契约实现读取、写入与回执核对，供视图和回归共用。 / Protocol-specific reads, writes and receipt reconciliation. |
| `interfaces/panel/shell/Settings.tsx`, `CapabilityActivation.tsx` | 连接插件页语言及共享 Capability 模型。按需复用激活控制逻辑。 / Wire locale and reuse the shared activation model. |
| `interfaces/panel/App.test.tsx`, `qa/nsh_s2_shell/plugin_settings.{py,cjs}`, `qa/nsh_prefs/settings_routes.py` | 固定渲染和协议回归，执行真实 Core Web 与 Desktop IPC 工作流。 / Cover rendering and protocol regressions and drive real Core on both hosts. |
| `docs/reference/{FEATURE_LOCATOR,PLUGIN_SYSTEM,DESKTOP_SHELL}.md` | 核对运行入口及契约。 / Record verified entry points and contracts. |
| `docs/superpowers/runs/2026-12-05-nsh-panel-plugin-settings-verification.md` | 记录构建、夹具、证据、前后指标、已知限制。 / Record builds, fixture, evidence, measurements and limits. |

### Task 1 — Wire inventory, catalog and lifecycle / 连线清单、目录与生命周期

**Files / 文件** — `interfaces/panel/shell/gatewayPluginSettings.ts`（新增 / create），`interfaces/panel/shell/GatewayPlugins.tsx`，`interfaces/panel/App.test.tsx`。

**Interfaces / 接口** — `createGatewayPluginSettings(sdk: PanelSdk)` owns plugin, marketplace and catalog snapshots. Expose `refresh(): Promise<void>`, `search(query: string): Promise<void>` and `write(operation: PluginOperation): Promise<PluginWriteResult>`. `PluginOperation` is a discriminated union for source install, offer install, update, uninstall, legacy activation, add, remove, and sync. `PluginWriteResult` distinguishes rejected, unknown, confirmed, and confirmed with failed reconciliation. Confirmation text stays in the view. Registration sync failure is a confirmed registration with separate sync diagnostics. If the registration refresh also fails, keep the returned name and source visible with pending confirmation of the full row. / 模型以内聚的操作类型绑定请求参数、刷新对象及回执，界面负责确认文案。

- [ ] 在 `App.test.tsx` 使用现有 Panel 测试宿主及 RPC 调用记录扩展插件回归。 / Extend the plugin regression with the existing Panel host and RPC capture.

  | 用例 / Test | 断言 / Assertion |
  | --- | --- |
  | `plugin inventories settle independently` | `plugin.marketplace.list` 失败时仍显示 `plugins.list` 行，市场区显示读取失败。 / An installed row remains visible and the market section shows a read failure. |
  | `offer installs reconcile the exact receipt` | 两个市场提供 `catalog-name`，选择第二家请求包含该市场。回执 `g:manifest-id` 与快照中的同名项目 selector 不相等，只有回执实例出现后才显示已安装。 / The request names the chosen marketplace and confirms only the receipt selector. |
  | `catalog queries and connections discard late results` | 第二次查询先返回时保持该结果，旧连接失效后的结果不改变显示或写权限。 / Keep the newer query results and ignore results from an invalidated connection. |
  | `marketplace registration survives sync and list errors` | 添加回执 `name` 与输入不同，同步使用回执名称，两次错误后仍保留确认及重试。 / Sync using the returned name and preserve confirmation and retry after both errors. |
  | `unknown writes require reconciliation` | `HOST_UNAVAILABLE` 后重复提交不增加写 RPC 计数，成功读回后才重新开放。 / A repeat does not increase the RPC count until reconciliation succeeds. |

- [ ] 执行 `nsh test interfaces/panel`，记录原实现触发的目标失败，复用现有安装和移除被拒绝测试。 / Run the existing suite and identify the expected baseline failures while retaining the existing refusal test.
- [ ] 以独立读快照区分初次加载、有结果、成功空白和读取失败。新读取和 SDK 失效分别淘汰旧响应，持有有效旧数据的失败保留旧列表。使用 `sdk.active()`、`sdk.onInvalidate()` 和组件 `cleanup()` 约束响应。 / Use independent snapshots with request ordering and connection fences. Preserve last successful data across failures.
- [ ] 用现有 `newIdempotencyKey()` 和 SDK 维护单个写操作。两个安装入口使用各自的参数，均核对 Core selector。将 `plugin.marketplace.add` 串接以回执 `name` 调用的 `plugin.marketplace.update`，根据写操作只刷新其影响的读数据。写入已确认时，即使读回失败也保留确认事实。未知结果在读回前阻止重复提交。 / Serialize writes, keep idempotency, reconcile exact selectors, sync confirmed additions by receipt name, and refresh only affected resources.
- [ ] 对既有目录标记只采用权威证据。验证 `PluginRow`、`MarketplacePluginRow` 与 Core 安装目录的关系。用夹具复现数据不足时，记录缺口和最小的 Core 投影，再验收跨市场同名和不同 manifest ID。 / Derive installed markers from authoritative evidence. Confirm the current contract with fixtures before adding any narrow Core projection required by a demonstrated gap.
- [ ] `nsh test interfaces/panel` 与 `nsh check interfaces/panel` 通过后提交。 / Commit the protocol wiring after the tests and type check pass.

### Task 2 — Reuse Capability activation / 复用 Capability 激活

**Files / 文件** — `interfaces/panel/shell/GatewayPlugins.tsx`，`interfaces/panel/shell/{Settings,CapabilityActivation}.tsx`，`interfaces/panel/App.test.tsx`。

**Interfaces / 接口** — `GatewayPlugins(props: { sdk: PanelSdk; capabilitySettings: CapabilitySettingsModel; chinese: boolean })` consumes the model returned by `createCapabilitySettings(sdk: PanelSdk)`. Keep `refresh()` and let `set(item: CapabilitySetting, enabled: boolean)` return a typed confirmation, refusal or unknown result for Plugins while preserving existing non-Plugins callers. Bind to `plugin:${selector}`, gate plugin lifecycle and activation together, and reconcile the runtime inventory following an attempted activation. / 组件读取响应式 props，通过精确 ID 查 Capability，激活和生命周期写入共用互斥边界。

- [ ] 给现有 Panel 回归增加作用域重复项、`revision_conflict`、只读项、`-32601` 和普通读取错误。断言切换只操作指定 ID，修订冲突后显示 Core 值，`loadError` 只渲染一次，普通错误时没有 `plugins.enable/disable`。 / Add assertions for exact IDs, revision recovery, read-only behavior, single load error and explicit-only legacy fallback.
- [ ] 运行 `nsh test interfaces/panel`，确认失败落在所选行为。 / Verify that the new assertions detect the current gaps.
- [ ] 从共享模型建立按 ID 的派生索引。卡片显示配置开关、`blocked_reason` 及运行诊断各自的位置。共享读取反馈放在已安装区。用模型回执刷新 Capability 和实际受影响的插件清单，并把未知结果交给 Task 1 的恢复流程。 / Derive the activation index once, keep separate blocked and runtime reasons, and use shared receipts and recovery for writes.
- [ ] 清除卡片内重复挂载的 `CapabilityActivation`。执行 `nsh test interfaces/panel` 与 `nsh check interfaces/panel` 后提交。 / Remove per-card activation views, verify the suite and type check, and commit.

### Task 3 — Restore native presentation and shell inheritance / 恢复原生呈现与 Shell 继承

**Files / 文件** — `interfaces/panel/shell/{GatewayPlugins,Settings,panelLook}.tsx`，`interfaces/panel/App.test.tsx`。仅在抽查定位到共享层差异时修改对应 Shell 文件。 / Change a shared shell file only for an observed shared-layer discrepancy.

**Interfaces / 接口** — `GatewayPlugins` uses Task 1 state and Task 2 props, `PANEL_HEADING`, `PANEL_FIELD`, `PANEL_CONTROL`, and the pinned NSH native `Dialog`, input, button and switch APIs verified against the installed package. / 页面消费已有状态、语义外观和原生控件。

- [ ] 给现有测试增加对话框隐藏态、打开后自动目录读取、失败保留输入、取消无写入、中英文动态可及名称、保护原因及运行原因的断言。对运行时焦点行为使用 Task 4 的原生驱动。 / Add render assertions for dialog visibility, first read, retry, cancel, localized action names and reasons. Verify native focus in Task 4.
- [ ] 执行 `nsh test interfaces/panel`，确认对话框、语言和状态断言能捕捉当前缺口。 / Verify the assertions catch the current gaps.
- [ ] 对照历史 `plugins.rs` 和 `settings.plugins.*` 恢复标题和操作、已安装计数和卡片、Marketplaces 和内置市场保护原因。按清单已有数据显示版本、说明、作用域、来源、运行诊断及用量。 / Restore the historical information hierarchy and render inventory metadata where present.
- [ ] 用受控原生对话框组织来源安装和目录。首次打开读取缓存，提交搜索去重，更新索引后刷新当前查询，保留选择与错误反馈。将更新、卸载、市场移除和安装确认连到 Task 1 的相应操作。用共享控件和布局，维持焦点与键盘操作。 / Build the dialog and wire confirmation, cache, query, indexing and keyboard behavior through the existing operations.
- [ ] 核对 Chat、设置和所有内置 Tab 左右内容区使用的 Slot、主题、字级和滚动所有权。只修复验证出的共用差异，删除被替换的扁平表单、确认分支、重复状态和样式。 / Audit the installed slots, theme, typography and scrolling across tabs, fix observed discrepancies and remove superseded code.
- [ ] 运行 `just panel-tsx-test`，要求 Panel 测试、NSH 类型检查和 Web host 单测均通过。提交界面与清理。 / Run `just panel-tsx-test`, require all three checks to pass, then commit the UI and cleanup.

### Task 4 — Verify both hosts and measure / 双端验收与测量

**Files / 文件** — `qa/nsh_s2_shell/plugin_settings.{py,cjs}`，`qa/nsh_prefs/settings_routes.py`（仅限共用驱动方便集成 / reuse its driver where appropriate），`docs/superpowers/runs/2026-12-05-nsh-panel-plugin-settings-verification.md`。

**Interfaces / 接口** — Preserve the Web CLI `python3 qa/nsh_s2_shell/plugin_settings.py "$server" "$web" "$evidence"`. Build revision-matched binaries and Web assets with `just panel-tsx-web`, `just panel-tsx-bundle` and the existing settings QA build configuration. Reuse Gateway setup and macOS AX functions from `qa/nsh_prefs/settings_routes.py`, using the stock app route and real Desktop IPC. / 保留 Web CLI，复用隔离 Gateway 和原生 AX 入口。

- [ ] 把 Web 安装断言放到可及对话框内，保留取消、安装、更新与持久化验证。夹具包含同名市场项、有项目或不同清单 ID 的实例、保护理由及至少一个可重试失败。 / Scope install assertions to the dialog and retain cancel, install, update and persistence coverage with repeatable edge fixtures.
- [ ] 运行 Web CLI 得到可复核的回执。原生执行宽窄布局、浅深色、中英文、键盘开关焦点、来源安装、目录安装、激活、更新和移除，通过 Core 状态核对成功。保留截图、AX 树及可重放命令。 / Drive both real hosts, capture screenshots and AX trees, and verify each mutation in Core.
- [ ] 以独立基线检出和候选检出按同一构建模式、机器及夹具采样。每个操作暖机 5 次、计量至少 30 次，记录市场数、条目数和查询词。首行从路由激活计时，搜索从提交到可见结果，写回读从确认到权威行可见。统计 median、p95 和同区间 RPC 数。 / Warm up five times and measure at least 30 trials per operation on matched builds and fixture. Use consistent timing boundaries and report median, p95, and RPC totals.
- [ ] 用固定生产代码口径比较旧 `GatewayPlugins.tsx` 与候选插件功能文件，单列共享文件的净变更。将历史覆盖、运行数据、命令、SHA、环境与限制记入双语验收文档。 / Compare the same production scope, list shared-code deltas separately and record historical coverage, measurements, commands, revisions and limits.
- [ ] 复现的问题优先用状态设计或类型阻断。运行验证覆盖真正的行为回归。完成独立整分支审阅并修复可复现问题。 / Prefer state-design and type fixes, verify meaningful regressions, and complete an independent whole-branch review.

### Task 5 — Verify the Feature Locator and reference docs / 校对功能索引及参考文档

**Files / 文件** — `docs/reference/FEATURE_LOCATOR.md`（插件章节及 NSH 设置入口 / plugin and NSH settings entries），`docs/reference/PLUGIN_SYSTEM.md`，`docs/reference/DESKTOP_SHELL.md`。

- [ ] 用 `rg` 校对三份文档指向当前 Shell、Settings、插件 RPC、Capability 作用域与真实 QA。将历史引用保留在明确标注的历史条目中。 / Resolve links and symbols against the checkout and keep historical paths labeled as such.
- [ ] 检查文档与验收回执一致，运行 `git diff --check f9e798497`，确认无工作树外变更，将验收与参考文档提交到 `nsh/restore-panel-plugins`。 / Check the docs against the recorded runs, validate the complete diff and commit evidence and references on the isolated branch.
