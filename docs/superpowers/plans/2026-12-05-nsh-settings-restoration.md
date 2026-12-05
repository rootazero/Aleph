# NSH Settings restoration implementation plan / NSH 设置恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal / 目标** — Restore the pre-Capability Settings UI and working operations across the current 25 settings entries, overview and detail routes. / 恢复 Capability 改造前的设置 UI 与真实操作，覆盖当前 25 个设置入口、概览和详情路由。

**Architecture / 架构** — The shared NSH shell chooses one page and mounts it with the existing connection-scoped SDK. Core owns configuration, authorization and runtime effects. Device preferences and host operations use their existing owners. / 共享 NSH 外壳经现有连接作用域 SDK 挂载选中设置页。Core 掌管配置、授权和运行态，本机偏好和宿主操作沿用现有权威。

**Tech Stack / 技术栈** — NSH TSX, Rust Core, typed desktop host, Web adapter. / NSH TSX、Rust Core、类型化桌面宿主、Web 适配层。

**Spec / 规格** — [NSH Panel 界面与设置恢复 / NSH Panel UI and settings restoration](../specs/2026-12-05-nsh-panel-parity-design.md).

## Global constraints / 全局约束

- Work on `nsh-settings-parity` from `e730d24c0`. Use `4cc118298a232ae0f442c85806f3aec70f9b0106` as the primary historical UI reference. / 在 `nsh-settings-parity` 从 `e730d24c0` 交付，以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 为历史 UI 主基点。
- Scope covers Settings only. Check other modules for shared theme, locale, switcher and mount regressions. / 本轮恢复设置 Tab，其他模块只做主题、语言、切换和挂载回归。
- Keep existing authorization, scoped SDK fencing, revision/idempotency semantics, stored user values and usable deep links. Read production handlers before extending Core. / 保留授权、SDK 代次隔离、修订/幂等语义、存量数据和可用深链接。扩展 Core 前先核对生产 handler。
- Use the current NSH renderer and build. Consult the legacy source as historical evidence. Keep code comments in English and user-facing labels in Chinese and English. / 使用现有 NSH 渲染和构建，旧源码仅作历史证据。代码注释使用英文，界面支持中英文。
- Keep one writer per worktree. Split independent page groups or reviews only when the parent can advance separate work. Verify and integrate all results in this branch. / 每个 worktree 保持单一写入者。仅并行独立页面组或审阅，由主会话验证并集成到本分支。

## Review focus / 审阅重点

| Input / 条件 | Expected behavior / 预期 | Test owner / 归属 |
|---|---|---|
| Bookmark without a section or channel detail bookmark / 无分类书签或频道详情书签 | Overview or correct platform, browser back restores the route / 恢复概览或对应平台，浏览器返回恢复路由 | 1, 7 |
| Desktop offline from Gateway, OS declines autostart / Gateway 断连或系统拒绝开机启动 | Native control reports the real receipt independently of Core / 宿主控件独立报告真实回执 | 2 |
| Stored Glass mode from current release, no material key / 现有 Glass 偏好无材质键 | Existing appearance survives upgrade, new material persists separately / 升级后保留原效果，新材质独立持久化 | 3 |
| Another client updates a Capability while settings is open / 另一客户端并发调整能力 | Refetch on conflict, distinguish configured/effective and reject a stale handle / 冲突后重读，区分配置与生效，旧句柄被拒 | 7 |
| Member submits a protected write or masked secret comes back / 成员尝试受保护写入或读回密钥遮蔽值 | Show refusal and preserve last confirmed state. Placeholder stays out of writes / 显示拒绝并保留确认状态，遮蔽占位值不参与写入 | 5, 8 |

## P0 evidence / 基线证据

- [x] Cache the Rust and NSH baseline from `e730d24c0`: NSH `0.8.0 (9a8afff)`, `nsh test interfaces/panel` 243 passed, `nsh check interfaces/panel` exit 0 with existing undocumented-export warnings. / 保留上述测试基线。
- [x] Refresh/query focused Graphify graphs at the historical and NSH revisions and reconcile all 25 labels with `interfaces/panel/shell/settingsSections.ts`. / 刷新并查询两个基点的相关图谱，台账与当前 25 项顺序逐项一致。
- [ ] Before Task 1 product edits, record cold and warm Settings entry/navigation on a baseline build using the Settings entry sequence below. Use `nsh test --trace` to count NSH commits, and build on the desktop launcher and Web fixture paths in `qa/nsh_prefs/` for host measurements. Keep the trace, commit, host, NSH version, viewport, theme, language and Core fixtures. Count baseline production files used by each settings task with `git ls-tree` and count equivalent files after closeout. / 开始产品修改前，在基线构建记录设置入口的冷/热导航，保留跟踪、版本和运行条件，按任务涉及的生产文件记录可重测的代码行数。

## P1 shell and local settings / 外壳与本地设置

### Task 1 — Overview, navigation and mount boundaries / 概览、导航和挂载边界

**Files / 文件** — Modify `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/shell/Shell.tsx`, `interfaces/panel/shell/SettingsSidebar.tsx` and `interfaces/panel/web/host.js` only if route encoding needs adjustment. Create `interfaces/panel/shell/SettingsOverview.tsx` for the overview content. Test `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Keep `SettingsSection` and `settingsPage(section: SettingsSection)` from `interfaces/panel/shell/settingsSections.ts`. Preserve `"all"` as the existing host event and `#/settings` bookmark encoding, and render an overview for it. Overview receives `sdk: PanelSdk | null`, localized language choice and `openSection(section: SettingsSection): void` from the existing shell. Reuse current connection-generation lifecycle in `Shell.tsx`.

- [ ] Add `settings opens the overview and mounts only the selected form`. Open Settings from the bottom switcher, assert overview and provider, generation and memory entry links, assert the General form is absent, then open General and assert its read fires once. Drive the existing `aleph.route.changed` with `{ settings: "all" }` on Web, navigate to General, then verify back and `channels/<platform>` still resolve. / 覆盖概览入口、单页挂载、Web 旧书签及频道详情。
- [ ] Run `nsh test interfaces/panel --filter 'settings opens the overview'`. Expect failure at the missing overview on the baseline. / 验证缺少概览时用例失败。
- [ ] In `Shell.tsx`, select the overview on fresh Settings entry. In `Settings.tsx`, dispatch one form per existing section and remove obsolete aggregate-only opener state after migrating its consumers. In `SettingsOverview.tsx`, use existing scoped reads for provider, generation and memory readiness with independent loading/refusal/empty states, and restore the historical help entry. / 完成概览和单页分派，按消费者证据清理聚合页状态。
- [ ] Check Settings grouping and search in both locales using the same section labels. Verify the active row, keyboard focus, scroll and back action at narrow and wide widths. Reuse the existing sidebar and shared controls for any corrections. / 双语核对分组、搜索、选中项、键盘焦点、滚动与宽窄屏返回，沿用现有侧栏和共用控件。
- [ ] Re-run the route test and the existing `App.test.tsx` Settings/More/bookmark tests. Verify narrow viewport uses a visible settings back action and that leaving Settings preserves the active module. Commit with `Restore the NSH Settings overview and routed pages`. / 验证窄屏返回、现有路由和模块保留并提交。

### Task 2 — General, including native launch at login / 常规与开机启动

**Files / 文件** — Modify `interfaces/panel/shell/GatewayGeneral.tsx` and the General mount in `interfaces/panel/shell/Settings.tsx`. Use `desktop/nsh-shell/src/panel_host.rs` and trace its macOS construction in `desktop/nsh-shell/src/panel_surface/macos.rs`. Reuse `desktop/nsh-shell/src/autostart.rs` and `shared/protocol/src/panel_shell.rs`. Test `interfaces/panel/App.test.tsx` and relevant existing desktop host tests.

**Interfaces / 接口** — Keep `general_config.get/update` and `config.reload` on `PanelSdk`. Current `desktop/nsh-shell/src/panel_bridge.js` exposes autostart for the embedded document path. For native NSH, adapt local commands `aleph.autostart.status` with `null` params and `aleph.autostart.set` with `{ enabled: boolean }` through `nsh/host` to the same `autostart::Reader::{query,set}` and serialized `AutostartStatus`. Retain the current macOS install identity and isolated QA nonce behavior. / Gateway 与宿主分别沿 SDK 和本机 host 命令。

- [ ] Add `settings general renders native autostart receipts independently of Gateway`. Test enabled/disabled/failed/unavailable responses, a pending set followed by a failed read-back, disconnect before opening General, and Web with no native host command. Assert no optimistic state change after a failed set and no autostart Gateway RPC. / 覆盖宿主回执、断线与 Web 反馈。
- [ ] Run `nsh test interfaces/panel --filter 'settings general renders native autostart'`. Expect failure at the missing control. / 验证基线失败。
- [ ] Mount the local autostart control independently of the Gateway SDK. Use the typed host receipt and explicit availability, keep at most one write to the platform effect in flight, and ignore component updates after unmount. Preserve language and reload confirmation from Core. / 接入实际宿主回执，保留 Core 语言和重载行为。
- [ ] Run the filtered Panel test, `cargo test -p aleph-nsh-shell autostart`, and verify on the isolated signed desktop QA bundle that toggling and reopening reads the real host state. Verify Web unavailable and restore the QA bundle’s initial state after the check. Commit with `Wire General Settings to the native autostart owner`. / 验证真实桌面回读、Web 状态，提交。

### Task 3 — Appearance and Behavior / 外观与行为

**Files / 文件** — Modify `interfaces/panel/shell/prefs.ts`, `interfaces/panel/shell/ThemePicker.tsx`, `interfaces/panel/shell/Settings.tsx` and `interfaces/panel/shell/GatewayBehavior.tsx`. Trace visual effects through existing `applyPrefs` and `interfaces/panel/modules/chat/` renderer. Test `interfaces/panel/App.test.tsx` and the existing prefs and chat test suites.

**Interfaces / 接口** — Extend the existing `Appearance` preference with optional `material?: "luxe" | "liquid" | "aurora"`. Keep `ThemeMode` and existing stored meaning of `glass`. Use the existing pref application path and semantic surface tokens. Keep `behavior_config.get/update` and the current output mode contract. / 材质是独立客户端偏好，输出模式由 Core 设置管理。

- [ ] Add `settings appearance keeps Glass and material independent`. Assert stored Glass without material retains the current paint, selecting Liquid persists separately, reload restores both, and switching material leaves theme selected. Verify configured locale strings and accessible labels. / 覆盖旧数据和材质独立性。
- [ ] Add `settings behavior applies typing pace to visible output` if P1 tracing confirms an actual presentation path. Verify different selected speeds result in different visual pacing for identical streamed text, while instant and reduced motion stay immediate. Trace production consumer before restoring the control. / 恢复速度前验证真实呈现路径与减弱动效。
- [ ] Run `nsh test interfaces/panel --filter 'settings appearance keeps Glass'` and the Behavior filter if applicable. Expect failure at the missing behavior. / 验证基线回归失败。
- [ ] Extend the existing store and shared tokens, reproduce the three historical materials and four themes, and use a host fallback on platforms without the native effect. For Behavior wire actual output mode and an effective presentation preference if needed. Document historical input scope/semantics in the receipt. / 恢复独立材质和真实输出行为。
- [ ] Run the filtered tests, exercise both locales and four theme modes on desktop/Web across Settings and a second module and confirm reduced motion. Commit each independent slice once verified. / 验证中英文、四档主题、跨模块、两端及减弱动效。

### Task 4 — Shortcuts, Tab layout and Session history / 快捷键、页签布局与会话历史

**Files / 文件** — Modify `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/shell/prefs.ts` or `interfaces/panel/shell/SessionArchive.tsx` only where current consumers fail the existing contract. Use `interfaces/panel/shell/SessionArchiveSearch.tsx` and `interfaces/panel/shell/SessionArchivePreview.tsx`. Test `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Existing prefs binding/layout store and the existing archive SDK/scopes. Preserve `shortcuts`, `menu` and `sessions` routes. / 沿用偏好、归档 SDK 和三个现有入口。

- [ ] Run existing shortcut conflict and archive interaction tests. Pin unresolved installed/customized shortcuts, cleared binding, unavailable layout entries or archive paging with the smallest regression test in `App.test.tsx`. / 用已有测试并补实际缺失断言。
- [ ] Verify edit/save/reload/reset, module removal after customization, archive search/paging, summary, attachments and opening an authorized session. Repair the smallest owner where a case fails. / 逐项确认真实体验，最小修复。
- [ ] Verify narrow and wide navigation through all three entries and commit any changes. / 验证宽窄屏并提交实际修改。

## P2 providers and data / 提供商与数据

### Task 5 — Model and Embedding providers / 模型与嵌入提供商

**Files / 文件** — Modify `interfaces/panel/shell/GatewayProviders.tsx`, `interfaces/panel/shell/GatewayEmbeddingProviders.tsx`. Reuse catalog semantics from `interfaces/panel/modules/AgentSettings.tsx`. Verify registrations in `src/bin/aleph-server/commands/start/builder/handlers/settings.rs` and `src/bin/aleph-server/commands/start/builder/handlers/memory.rs`. Test `interfaces/panel/App.test.tsx` and focused Core fixture/handler tests.

**Interfaces / 接口** — Model: `providers.list/get/create/update/delete/setDefault/test/catalog/modelsRefresh` and `providers.oauthLogin/oauthLogout/oauthStatus` where supported by the active backend. Embedding: `embedding_providers.list/get/add/update/remove/setActive/test/presets`; `memory.reembed` and `memory.reembed.cancel` for managed jobs. Write secrets through existing config handlers and display presence flags. / 沿生产提供商和重嵌入契约，回显凭据存在状态。

- [ ] Add tests named `settings providers confirms CRUD and preserves a masked secret` and `settings embedding distinguishes a started job from completion`. Assert each success reads confirmed state, refused writes and network errors retain prior state, and a partial update omits untouched secrets. / 覆盖确认态、保留凭据、失败与任务状态。
- [ ] Run `nsh test interfaces/panel --filter 'settings providers confirms CRUD'` and `nsh test interfaces/panel --filter 'settings embedding distinguishes'`. Expect missing controls before edits. / 验证最小失败。
- [ ] Wire provider forms and model refresh through the current registered calls. Restore OAuth only through the active registered flow so that login, status and logout report Core state. Wire embedding presets, CRUD, test, activate, job progress and cancel with existing lifecycle state. / 恢复可操作流程与真实状态。
- [ ] Re-run filters and use an isolated Gateway, controlled provider endpoint and disposable config to prove create/update/test/reload/delete, read-back and cancel. Record which OAuth backends completed on a controlled service. Commit model and embedding independently. / 隔离验证并按子系统提交。

### Task 6 — Reranking, Generation, Search and Memory / 重排序、生成、搜索和记忆

**Files / 文件** — Modify `interfaces/panel/shell/GatewayReranking.tsx`, `interfaces/panel/shell/GatewayGeneration.tsx`, `interfaces/panel/shell/GatewaySearch.tsx`, `interfaces/panel/shell/GatewayMemory.tsx`. Verify affected methods in `src/bin/aleph-server/commands/start/builder/handlers/settings.rs` and `src/bin/aleph-server/commands/start/builder/handlers/memory.rs`. Test `interfaces/panel/App.test.tsx` and reuse `qa/memory_lifecycle/probe.py` where applicable.

**Interfaces / 接口** — Keep current page SDK inputs and `memory_config.get/summary/update`. Use the legacy route/field table in the spec to check actual effects before surfacing historical fields. / 沿现有 SDK 接口对照字段和实际消费者。

- [ ] Build a per-field differential from `4cc118298` and current schemas for provider-specific reranking, generation image/video/voice defaults and test, Search/Fetch backend and fallback, memory compression/decay/backend plus trace, Dream and corrections. Mark the exact production registration and effect for each missing UI row. / 保存四页字段、生产注册和效果的逐项差异。
- [ ] For each actual gap, add a focused page assertion before wiring it. Verify reranking provider changes, generation/test/read-back, account/backend deletion or invalid token, and disabled memory effect or failed save. / 按实际缺项增加有失败信号的断言并接线。
- [ ] Run focused NSH and owner tests and an isolated Core probe for each changed path. Record configured versus effective behavior and read-back failures. Commit each independently verified page group. / 验证真实 Core 与配置/生效状态，按组提交。

## P3 channels, extensions and capabilities / 频道、扩展与能力

### Task 7 — Restore per-platform and extension controls / 恢复各平台和扩展控件

**Files / 文件** — Modify only affected owners in `interfaces/panel/shell/GatewayChannels.tsx`, `GatewayMcp.tsx`, `GatewayPlugins.tsx`, `GatewaySkills.tsx`, `GatewayAcp.tsx`, `GatewayBrowser.tsx`, `CapabilityActivation.tsx` and the section dispatch in `Settings.tsx` (all under `interfaces/panel/shell/`). Test in `interfaces/panel/App.test.tsx`, plus `qa/channels/` for channel lifecycles where supported.

**Interfaces / 接口** — `config.get/patch`, existing `channels.*` and pairing APIs, owning MCP/plugin/skill/ACP/browser handlers and `capabilities.settings.*`. Keep `SetCapabilitySetting { id, enabled, revision }` and the normalized configured/effective/runtime receipt. / 复用领域注册与修订化 Capability 回执。

- [ ] Partition independent work into channel forms, extension forms, and capability/Browser verification. Inventory each old platform field from `interfaces/webchat/src/platform/wide/views/settings/channels/definitions.rs` at `4cc118298`, mapping changed/retired fields to actual production behavior. / 按频道、扩展和能力拆分，列出平台字段和实际消费者。
- [ ] Use existing tests plus a focused failure case for each newly restored effect. Cover channel detail bookmark and rejected pairing, extension installation/uninstall failure, ACP test refusal, live Browser driver availability and Capability revision conflict with a stale handle. / 锁定详情路由、操作失败和旧句柄等边界。
- [ ] Restore only confirmed operations through their existing owners. In Commands and Capability groups assert live declaration updates, missing declarations and effective state without adding registry/cache. / 使用当前操作权威，验证内置命令及能力组实时变化。
- [ ] Run focused Panel tests and isolated services or test accounts for changed endpoints, then independently review and commit each group. / 使用隔离服务验证并独立审阅各组。

## P4 policy and runtime administration / 策略与运行管理

### Task 8 — Policies, Security, Execution, Workspaces and Network / 策略、安全、执行、工作区与网络

**Files / 文件** — Modify only affected owners in `interfaces/panel/shell/GatewayPolicies.tsx`, `GatewaySecurity.tsx`, `GatewayCredentials.tsx`, `GatewayExecution.tsx`, `GatewayWorkspaces.tsx`, `GatewayNetwork.tsx` (all under `interfaces/panel/shell/`). Use current registrations in `src/gateway/handlers/exec_grants.rs` and `src/gateway/handlers/config.rs`. Test in `interfaces/panel/App.test.tsx` and run owning Core handler tests.

**Interfaces / 接口** — `exec.grants.list`, `exec.grant.revoke`, existing policy/security/credentials/Execution/Workspace RPCs, `environments.list`, `cluster.enroll`, `cluster.deregister`, and authorized connection setup. / 复用长期授权、领域配置和连接通道。

- [ ] Add a test `settings policies refreshes standing grants after confirmed revocation` and assert refusal leaves the row visible. Trace protected Security fields, Execution restart, Workspace archive/restore and Network enroll/deregister against registered authority and read-back. / 检验撤权回读、拒绝及各页运行反馈。
- [ ] Wire grant list and revoke, restore confirmed Security fields with masked defaults, complete the Connection/Cluster UI through the currently authorized host and Gateway operations. Keep existing Execution and Workspace operations and fix only failed cases. / 优先接线已有 domain handler，补齐真实缺项。
- [ ] Verify member/admin identities on isolated Gateway, denial and persistence, and test restart-required distinct from effective state. Commit role-sensitive pages and Network separately after review. / 实测成员/管理员、持久化和运行态并分组提交。

## P5 closeout / 收口

### Task 9 — Cross-host receipts, before/after data and reference reconciliation / 跨宿主回执、前后数据与参考文档

**Files / 文件** — Update `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_SHELL.md` and add a run receipt under `docs/superpowers/runs/` if measurements warrant a separate report. Review `docs/reference/SUBSYSTEM_ROUTING.md` and update only if the ownership or verification route changes.

- [ ] Run `nsh check interfaces/panel`, `nsh test interfaces/panel --junit <artifact>/panel-junit.xml` and all focused Core/host tests used by Tasks 1–8. / 运行完整现有验证入口。
- [ ] Walk all 25 pages in a real NSH Desktop build and a paired Web build with an isolated Core. Capture Settings overview, General and an authenticated advanced page in both locales and widths. Exercise each changed save, refusal state, a reconnect, preference reload and bottom switcher round trip. Record evidence per action and actual platform. / 用真机和隔离 Core 核对每个页面与实际动作，留存证据。
- [ ] Repeat P0’s measurement sequence: cold open Settings, open General, switch to Appearance then return to Settings and Chat. Collect at least 20 warm repetitions per build plus 5 cold launches, with time for navigation/confirmed saves kept separate. Use existing NSH traces to count render commits and RPCs. Report p50/p95, raw capture paths, mount/cleanup, Settings scope line counts and bundle size with identical sampling conditions. / 按可复查口径报告实测的数据与行为覆盖。
- [ ] Review consumers before deleting superseded code. Update reference docs with current files, registered methods, host ownership, isolated validation and platform results. Record `4cc118298a232ae0f442c85806f3aec70f9b0106:interfaces/webchat/src/app.rs` (`MainContent`, `DashboardRouter` and phone routes) as the historical starting point for future tab restorations. Check for unrelated changes and commit actual evidence/refs in `nsh-settings-parity`. / 按消费者证据清理，核对文档，记录其他页签后续恢复的历史路由入口并提交。
