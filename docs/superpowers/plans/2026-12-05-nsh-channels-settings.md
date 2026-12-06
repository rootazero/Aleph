# NSH Panel Channels Settings Implementation Plan / NSH Panel 通道设置实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. / 按任务使用上述实施技能，使用复选框记录进度。

**Goal / 目标** — Restore the Tauri-era Channels workflows in the shared NSH Settings tab with authoritative Core outcomes. / 在共享 NSH Settings 页签恢复旧版 Channels 工作流，并显示 Core 的实际结果。

**Architecture / 架构** — Route through the existing Settings shell and connection-scoped `PanelSdk`. Rust publishes the shared platform catalog and owns config, secrets, runtime, pairing, and bindings. The TSX page holds local view state and drafts. / 沿用 Settings 壳和会话级 `PanelSdk`。Rust 发布共享平台目录并管理配置、密钥、运行态、配对和绑定。TSX 持有页面局部状态与草稿。

**Tech Stack / 技术栈** — NSH TSX and `nsh/base`, Rust, Protocol v1, NSH headless tests and Playwright QA. / NSH TSX、`nsh/base`、Rust、Protocol v1、NSH 无头测试与 Playwright QA。

**Spec / 设计** — [Channels settings restoration](../specs/2026-12-05-nsh-channels-settings-design.md), approved at `b6bdb74a4`.

## Global Constraints / 全局约束

- Work in `.worktrees/nsh-channels-settings` on `restore/nsh-channels-settings`. Audited historical tree `4cc118298`, matched measurement base `169fc17c1`. / 所有改动在独立工作树完成。历史取证与运行指标分别使用指定基线。
- All 19 catalog IDs, both `en` and `zh`, System/Light/Dark/Glass, shared Panel layout and native control semantics. Core owns authorization, config, runtime and Capability activation. / 覆盖 19 个目录 ID、中英文与四种外观。共享布局与原生控件语义，Core 持有授权、配置、运行态和 Capability 启用。
- Preserve connection generations, existing Web routes including `/settings/channels/<platform>`, effective runtime receipts, and historical stored values. User docs are bilingual and code comments are English. / 保留会话代次、现有 Web 路由、运行回执及旧值。用户文档中英双语，代码注释英文。
- Use measured comparable samples for the 100× latency and 50% code reduction goals. / 以同口径实测样本评估百倍提速与代码减半目标。

## Review Focus / 审阅重点

| Input or condition / 输入或情况 | Expected behavior / 预期 | Task / 任务 |
|---|---|---|
| Unknown platform URL or direct entry / 未知平台或直达 | Recover to overview with one action. Known links mount the right instance rail. / 可返回总览，有效链接进入对应实例栏。 | 1 |
| Literal ID `team.alpha` alongside `team`, and redacted secrets / 点号旧 ID 与脱敏密钥 | Save touches only the exact instance and keeps blank credentials. / 保存只更新指定实例并保留空白密钥对应的旧值。 | 2 |
| Background refresh while editing and rapid instance changes / 编辑中刷新与快速切换 | Preserve same-instance draft, drop responses from stale selections. / 同实例保留草稿并丢弃过期选择的响应。 | 3 |
| Pairing refusal with valid config and expired pairing code / 配对拒绝或 code 过期 | Form remains usable and pairing exposes a retry. / 表单可用，配对可重试。 | 4 |
| Discord ID `9007199254740993` and member initiating binding / 大 ID 与成员绑定 | No precision loss. Member write denied and admin write can be read back. / ID 精确，成员写入被拒绝，管理员可写入并读回。 | 2, 5 |

## Task 1 — Shared catalog and routed overview / 共享目录和总览导航

**Files / 文件** — `interfaces/panel/src/lib.rs`, `interfaces/panel/shell/GatewayChannels.tsx`, `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/shell/Shell.tsx` (only if routing callback needs injection), `interfaces/panel/App.test.tsx`. Existing `settingsSections.ts` owns the route grammar.

**Interfaces / 接口** — `PanelModel.channel_settings() -> JsonValue` adds `brand_color`, `icon_svg`, and `docs_url`. `GatewayChannels` consumes the current `PanelSdk`, `initialPlatform: string | null`, `chinese: boolean`, `onNavigate: (section: SettingsSection) => void`. `null` selects overview. Shared `Settings` projects the route and locale.

- [ ] Add projection and route assertions / 增加目录与路由断言。Assert exactly 19 unique supported catalog IDs, usable historical metadata for each, and `await app.press("Discord")` from overview shows `Back to channels`, Discord title, and instance selection. Assert direct or unknown platform route and an overview read that makes zero `config.get` calls. Use existing Shell fixture vocabulary.
- [ ] Run `nsh test interfaces/panel --filter 'Channels routes and catalog'` and observe missing metadata or route before implementation. / 确认初始缺口。
- [ ] Project existing metadata in Rust. Render responsive cards with localized title, instance counts and status, plus semantic focus styling. Open platform routes through the shared callback. Restore back/header and safe unknown-platform recovery. Render repository brand art through the supported NSH asset API. Keep the existing detail form reachable while changing the entry point. / 投影现有元数据，恢复总览和平台路由，保持详情可达。
- [ ] Verify `nsh check interfaces/panel`, the targeted route test, and `git diff --check`. Commit `feat(panel): restore routed Channels overview`. / 验证并提交。

## Task 2 — Exact config writes and Discord ID boundary / 精确配置写入与 Discord ID 边界

**Files / 文件** — `src/gateway/server/connection/mod.rs`, `src/gateway/handlers/config.rs`, existing `src/config/patcher.rs` owner if needed, focused tests in the same modules. Reuse `src/gateway/handlers/channel.rs` secret extraction and service reconciliation. Use the existing `src/gateway/interfaces/discord/config.rs` schema.

**Interfaces / 接口** — Normal legacy `config.patch {path:"channels.<id>", patch}` remains accepted. For exact addressing, v1 accepts `config.patch {path:"channels", channel_id:"team.alpha", patch}` only with an explicit nonempty instance key and the ordinary channel field scope. The handler addresses that key as a single map entry through the existing `ConfigPatcher`; reconcile and install secrets using the same literal ID. Discord `allowed_channels` and other snowflake-valued form fields travel as decimal strings in scoped Panel reads and writes and remain numeric on disk where the Core schema expects integers.

- [ ] Add targeted Rust regressions / 增加定向 Rust 回归。`v1_config_requests_are_scoped_to_panel_settings` covers exact addressing, empty ID, incompatible paths and rejection of scope escapes/reserved fields. Handler fixture with `team` and `team.alpha` asserts a write only changes `team.alpha`, retains the existing blank secret, and verifies the stored and returned exact value for `9007199254740993`. Cover unknown instance and malformed decimal input with no persisted mutation.
- [ ] Run `cargo test -p alephcore --lib v1_config_requests_are_scoped_to_panel_settings` and the focused `channel_config_exact_instance` regression. Identify observed failures. / 记录初始失败。
- [ ] Use literal addressing for the new request form through the existing patch validation, persistence and runtime paths. Require an existing exact instance under the write precondition when needed. Resolve the same exact ID for secret storage and Feishu refresh. Keep broader v1 config scopes closed. Project text for snowflake values at the scoped read boundary and normalize only fields owned by the selected Discord schema before validation. / 沿现有配置链实现精确寻址、密钥归属和 ID 转换。
- [ ] Rerun the two tests and existing patcher, scoped config, and channel lifecycle subsets. Verify `git diff --check`. Commit `fix(gateway): preserve exact channel settings addresses and IDs`. / 验证并提交。

## Task 3 — Instance rail, editor, lifecycle and activation / 实例栏、表单、生命周期与启用

**Files / 文件** — `interfaces/panel/shell/GatewayChannels.tsx`, `interfaces/panel/shell/Settings.tsx`, `interfaces/panel/shell/CapabilityActivation.tsx` only as needed for an existing item, `interfaces/panel/shell/channelCopy.ts` for stable localized strings if the catalog locale projection is unsuitable, and `interfaces/panel/App.test.tsx`.

**Interfaces / 接口** — Consume Task 1 props and Task 2 patch shape. Use existing `CapabilityActivation` with `filter: (item) => item.id === "channel:" + selectedId`; consume the Settings-owned capability model. Keep `channels.list` results and `config.get` values distinct. Key drafts by active instance and hold edited fields separately from observed values.

- [ ] Add `Channels editor keeps secret and selection scope` and `Channels lifecycle shows its actual result` NSH regressions. Assert dirty input survives same-instance refresh, old responses cannot change a new selection, blank secret and `has_*` are absent from the patch, and create/status/read-back is visible. Include select with unknown stored option, zero, false, an empty tag list, exact old ID, and descriptive Capability denial/restart state. / 覆盖易错字段并观察真实回执。
- [ ] Run `nsh test interfaces/panel --filter 'Channels editor|Channels lifecycle'` and capture failures. / 记录初始失败。
- [ ] Restore the responsive rail, empty/loading/error states, accessible inputs, native switch/select controls via the installed NSH exports, docs via `openUrl`, and descriptive destructive confirmation. Preserve schemas and dirty data. Use authenticated `PanelSdk` with existing idempotency convention. Overview loads only the list. Instance selection does not reload an unchanged config snapshot. Refresh reads necessary to confirm each mutation. Integrate active-instance Capability and remove the duplicate global channel control when equivalent behavior is reachable. / 恢复实例工作台、复用控件与写入确认，对应移除旧入口。
- [ ] Run targeted checks and `nsh check interfaces/panel`. Verify `git diff --check`. Commit `feat(panel): restore channel configuration and lifecycle`. / 验证并提交。

## Task 4 — Pairing with independent recovery / 配对与独立恢复

**Files / 文件** — Existing pairing region in `interfaces/panel/shell/GatewayChannels.tsx`. Extract `interfaces/panel/shell/ChannelPairingSettings.tsx` if the state and UI have an independent lifetime. `interfaces/panel/App.test.tsx` includes the existing refused-pairing regression. Keep `PairingForm.tsx` for its device-pairing callers.

**Interfaces / 接口** — The pairing UI consumes `sdk`, exact `channelId`, and `chinese`. It calls `channel.pairing.{list,approved,approve,reject,revoke}` and owns read/write status scoped to that instance.

- [ ] Extend the refusal test to assert the channel form remains editable. Add `Channels pairing updates pending and approved senders` with assertions for manual code, approval, rejection, revocation, expired code, retry, and no config reload on a pairing-only action. / 覆盖配对状态独立性和真实读回。
- [ ] Run `nsh test interfaces/panel --filter 'pairing'` and observe separation or refresh failures. / 记录初始失败。
- [ ] Wire localized sections and cleanly reset stale actions at instance change/unmount. Apply existing methods and idempotency, update the affected choices from read-back, and preserve denied or expired context for retry. / 恢复中英文配对操作和精确刷新。
- [ ] Rerun focused pairing tests and `git diff --check`. Commit `fix(panel): isolate channel pairing failures and refreshes`. / 验证并提交。

## Task 5 — Discord workflows and agent binding / Discord 工作流与代理绑定

**Files / 文件** — `interfaces/panel/shell/DiscordChannelSettings.tsx`, `interfaces/panel/shell/GatewayChannels.tsx`, `interfaces/panel/App.test.tsx`, `src/gateway/server/connection/mod.rs`, and scoped Rust authorization tests. Reuse `src/bin/aleph-server/commands/start/builder/handlers/settings.rs` registration and `src/gateway/handlers/workspace.rs` handlers.

**Interfaces / 接口** — `DiscordChannelSettings` consumes selected `channelId`, `PanelSdk`, locale, draft allowlist and a callback to edit it. `agents.list` and `agents.bindings` return Core’s roster and projected channels. `channels.set_agent {channel_id,agent_id}` sets or clears the binding. Only the channel instance explicitly selected supplies the instance ID.

- [ ] Add `Channels Discord uses the selected instance and exact IDs`, covering token validation, guild drill-down, audit, invite documentation, saving the allowlist and switching between two instances. Assert an empty allowlist means all channels. Add Rust scoped admission coverage for `channels.set_agent`, a member denial and an admin set/unset/read-back, exercising the production method. / 验证 Discord 操作、限制和绑定授权。
- [ ] Run targeted headless and Rust protocol tests and capture the missing affordances or allowlist failure. / 记录初始失败。
- [ ] Mount the existing bind verb through v1 under existing admin policy and connect roster/read-back. Restore Discord identity and role guidance, native detail affordances, and explicit allowlist editing via Task 2. Mount scoped controls only for an actual Discord instance. Read status from Core and clear secret validation inputs and obsolete results. / 接通现有绑定，恢复可用 Discord 功能。
- [ ] Rerun targeted tests and `nsh check interfaces/panel`. Verify `git diff --check`. Commit `feat(panel): complete Discord channel administration`. / 验证并提交。

## Task 6 — Host parity, measurements and references / 宿主验收、测量与参考文档

**Files / 文件** — `qa/nsh_prefs/settings_routes.py`, `qa/nsh_prefs/web-settings.cjs` and `qa/channels/` fixture extensions only as needed, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_SHELL.md`, `docs/reference/GATEWAY.md`, `docs/reference/CAPABILITY_SETTINGS.md`, and the measured results report `docs/research/2026-12-05-nsh-channels-verification.md`.

**Interfaces / 接口** — Use current UI routes and production GW methods in Task 1–5. Keep base and delivered samples on the same Linux/NSH build, dimensions, language, theme, config and controlled endpoint fixture.

- [ ] Exercise the real shared NSH app across supported local hosts with existing QA. Assert wide and compact layout, both languages, four theme choices, keyboard focus, route history, Core change read-back, lifecycle and pairing. Establish Core persistence and external fixture boundaries. / 用原生产入口验收主要流程。
- [ ] Run `nsh check interfaces/panel`, `nsh test interfaces/panel`, `node --test interfaces/panel/web/host.test.mjs` (as in `just panel-tsx-test`), and targeted Cargo suites from Tasks 2 and 5. Isolate existing Extensions timeouts to compare with baseline. / 全量及定向检查，与基线对照。
- [ ] Compare base `169fc17c1` and delivery using repeated matched samples of cold/warm navigation, write completion, RPC counts, render and mount counts, same-scope source lines and shipped size. Record raw sample locations, p50/p95, coverage, and exact commands. Identify verifications restricted by unavailable native hosts or external services. / 报告实测与验证条件。
- [ ] Update Feature Locator and subsystem references to match implemented entry points, persistence, Capability ownership, and proven host coverage. Check local anchors and `git diff --check`. Commit `docs(panel): record Channels verification and reference paths`. / 同步文档并提交。
- [ ] Run independent review on the integrated branch using the requested model tier, address findings through the owning tests, and rerun impacted checks. / 对整合分支做独立审阅并回归。
