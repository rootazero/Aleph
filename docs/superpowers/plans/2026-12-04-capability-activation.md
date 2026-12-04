# Capability Activation Implementation Plan / Capability 启停实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. / 按用户指定的协作方式选择执行技能，并以复选框追踪各步骤。

**Goal / 目标** — Make TOML, the grouped Aleph CLI, and the shared NSH Panel manage the same durable activation intent for every capability in scope. / 让 TOML、分组 CLI 和共享 NSH Panel 管理范围内各项能力的同一份持久启停意图。

**Architecture / 架构** — Rust Core routes typed settings targets to the existing owner for persistence, admission, and lifecycle. Settings adapters render the projected intent, effective admission, runtime observation, and apply receipt. The slash catalog and both dispatch paths reuse owner admission. / Rust Core 将类型化设置目标路由到现有 owner，复用其持久化、准入和生命周期。设置端渲染 Core 投影与回执，斜杠命令目录和两条执行路径复用 owner 准入。

**Tech stack / 技术栈** — Rust, Tokio, existing TOML/JSON-RPC contracts, current Aleph CLI terminal dependencies, shared NSH TSX and SDK. / 复用 Rust、Tokio、现有 TOML 与 JSON-RPC 契约、Aleph CLI 终端依赖和共享 NSH TSX 与 SDK。

**Spec / 设计** — [Capability activation design](../specs/2026-12-04-capability-activation-design.md), approved at `1c5ed34f79`. / 已批准设计位于该提交。

## Global constraints / 全局约束

- Work on `D:/Workspace/Aleph-capability-activation`, branch `capability-activation`; use `d30a53fe04` for baseline comparisons. / 在隔离工作树和分支实施，以 `d30a53fe04` 作比较基线。
- Keep defaults and authorizations. Apply explicit, typed writes to owner stores. Reuse the real apply paths and preserve `capabilities.describe`, Panel runtime snapshot and subscriptions. / 保留旧默认值和授权。显式、类型化写入 owner 存储，保留现有运行时查询、快照和订阅契约。
- Test each change through its owner and a real entry point. Cover measured before/after results under equivalent conditions. Preserve credentials, installed definitions, memory data and stable identity. / 每个变化覆盖 owner 和实际入口。用同等条件测量前后结果，保留凭据、安装定义、记忆数据和稳定身份。
- The owner handles admitted work and reports verified application or restart pending. Preserve cleanup, administrative inspection and permissions. / owner 管理已接收工作，据运行证据报告已生效或待重启，并保留清理、诊断和权限检查。
- Follow repository routing and architecture constraints. Use shared NSH Settings for Desktop and Web. / 遵循子系统路由和架构红线，桌面与 Web 共用 NSH Settings。[Routing](../../reference/SUBSYSTEM_ROUTING.md) · [Redlines](../../reference/REDLINES.md)
- Baseline observed before implementation on Windows. The Node Web host suite passed 50/50. `nsh` reports `0.8.0 (9a8afff)`. The complete Panel recipe has yet to report a result. Its first test step is running Cargo because `interfaces/panel/nsh.json` declares a Rust crate. The existing workspace-wide formatting check reports differences on unchanged Rust files. / 实施前 Windows 基线中，Web 宿主 Node 测试通过 50 项；完整 Panel 配方仍待结果，其测试步骤按 NSH 项目声明先运行 Cargo。仓库全量格式检查已在基线 Rust 文件上报告差异。

## Review focus / 审查重点

1. A CLI or Panel toggle races a manual edit or another client. Keep the unrelated edit and reject stale intent. / 并发保留无关人工修改，并拒绝陈旧意图。Task 1.
2. The write succeeds but the owner cannot confirm application, or needs a restart. Show saved intent and current runtime accurately. / 保存成功而生效失败或需要重启时，准确显示已保存意图与运行状态。Tasks 2–3.
3. A disabled target remains in a cached command suggestion or a running turn snapshot. Recheck admission at dispatch and produce a denial for authorized callers. / 旧建议或 turn 快照命中已停用目标时，在执行处复查并返回拒绝。Tasks 3–4.
4. A plugin-owned Skill or MCP server is enabled under a disabled parent, or another source has the same label. Preserve scope, provenance and child intent. / 父级停用或同名来源并存时，保留作用域、来源和子级意图。Tasks 3–4.
5. MCP auto-start is false, a channel is disconnected, or an enabled Terminal is cold. Render distinct admission and running states and respect them on direct invocation. / 分辨 MCP 无自动启动、通道断开和 Terminal 冷态的准入与运行状态。Tasks 2–3 and 5–7.

## Task 1 — Settings contract and first native owner / 设置契约与首个原生 owner

**Files / 文件** — Create `src/capability/settings.rs` and `src/gateway/handlers/capability_settings.rs`. Modify `src/capability/mod.rs`, `src/gateway/handlers/mod.rs`, `src/gateway/server/mod.rs`, `src/gateway/method_census.rs`, `src/gateway/method_admin.rs`, `src/gateway/lane.rs`, `src/config/patcher.rs`, and `src/gateway/handlers/config.rs` at the existing registration/patch boundaries.

**Interfaces / 契约** — RPC `capabilities.settings.list` returns `{items: CapabilitySetting[]}`. RPC `capabilities.settings.set` accepts `{id: string, enabled: boolean, revision: string}` and returns `{item: CapabilitySetting, outcome, message?}`. `CapabilitySetting` fields are `id`, `kind`, `category`, `label`, `origin`, `scope?`, `aliases`, `configured_enabled`, `effective_enabled`, `runtime_state`, `blocked_reason?`, `editable`, and `revision`. `outcome` uses `applied`, `restart_required`, `apply_failed`, `unchanged`. Failed saves and conflicts use structured RPC errors. Rust types `CapabilitySetting`, `SetCapabilitySetting`, `CapabilitySettingReceipt`, and `CapabilitySettingOutcome` carry these shapes. The Core encodes IDs using kind, owner identity and scope; clients treat IDs and revisions as opaque. The revision covers the target's stored state and owner identity. For owners that lack a stable revision, derive a target precondition and compare it inside that owner's existing mutation transaction.

- [ ] `capability_settings_rejects_stale_write_and_preserves_unrelated_edit` tests an authorized list/write round-trip, stale write, wrong ID and unauthorized connection. A repeated write using the current revision returns `unchanged` for an applied setting; an outstanding application failure can be retried. / 用授权 RPC 验证读写、陈旧写入、无效 ID、拒绝未授权连接及失败重试。
- [ ] Run `cargo test --locked -p alephcore capability_settings --lib` and confirm the new test fails before wiring. / 先确认缺口可复现。
- [ ] Register the methods with the same administrator wall and mutation lane as `config.patch`, keeping the existing open runtime projection. Start with Terminal through its existing native policy, `ConfigPatcher`, and `live_apply`; compare the precondition and apply the patch under the same configuration mutation. / 首先打通 Terminal，复用原生字段、补丁器和应用路径。
- [ ] Run the filtered tests, the Gateway method census and lane tests, then commit this slice. / 验证契约、RPC 分类和调度后提交。

## Task 2 — Native runtime owners / 原生运行时 owner

**Files / 文件** — Extend `src/capability/settings.rs`, `src/config/live_apply.rs`, `src/config/reload_impact.rs`, `src/config/capability_groups.rs`, and `src/gateway/handlers/config.rs`. Inspect and change the affected owner entry points in `src/gateway/channel_registry.rs`, `src/gateway/handlers/channel.rs`, `src/capability/group.rs`, `src/gateway/browser_provider/mod.rs`, `src/gateway/desktop_capability/dispatch.rs`, `src/gateway/voice/provider/mod.rs`, `src/gateway/subagents/mod.rs`, and `src/bin/aleph-server/commands/start/mod.rs`. Use the Memory and Sandbox owner paths routed from `docs/reference/FEATURE_LOCATOR.md`.

**Interfaces / 契约** — Consume Task 1 types. Resolve native targets from configured instances and existing owner snapshots. Compute effective Memory and Terminal state from the current group contract. For restart-class owners, combine the persisted flag with the observed boot state to derive the receipt. Existing owner status and cleanup APIs remain the execution authority. / 用实例身份、实际状态与原生配置生成投影，按 owner 既有入口写入并验证。

- [ ] `capability_settings_native_runtime_matrix` uses table cases for every configured Gateway adapter, Memory/Nebula, Sandbox, Browser, Computer Use, Terminal, A2A, ACP, Subagents, Group and Voice. Assert old defaults, direct-entry denial, cold/blocked/pending distinctions, applicable cleanup and persistence. Add an owner test where a missing direct gate or failed receipt needs regression coverage. / 用矩阵覆盖全部原生项及相应直接入口。
- [ ] Run the focused matrix before the fixes. / 先确认尚未接线的用例失败。
- [ ] Connect existing per-owner apply and receipt fields. Cover Gateways with configured instance IDs, including persisted disabled instances, Feishu and generic Webhook hot reload. Check enabled instance state in actual inbound and outbound paths. Cover Nebula reads using the derived-memory gate. Verify Sandbox returns its existing disabled error where isolation is required. Keep Terminal lazy and use existing group transactions. / 优先接线各 owner 的真实准入、生命周期和配置，按重载证据返回状态。
- [ ] Run `cargo test --locked -p alephcore capability_settings --lib` plus filters `live_apply`, `capability_groups`, `channel_registry`, `browser_provider` and `subagents` separately. Run the direct owner regression tests for any changed path. Commit the native owner slices after passing. / 跑矩阵、现有 owner 测试和新增回归后提交。

## Task 3 — Extensions and durable MCP admission / 扩展与 MCP 持久准入

**Files / 文件** — Extend settings routes and `src/gateway/handlers/extensions/lifecycle.rs`, `src/gateway/handlers/mcp_config.rs`, `src/config/types/tools.rs`, `src/config/live_apply.rs`, and `src/config/reload_impact.rs`. Use `src/skill/provider/mod.rs`, `src/skill/config.rs`, existing Plugin owner methods, and MCP paths `src/mcp/manager/handle.rs`, `src/mcp/manager/provider_manager.rs`, `src/mcp/manager/provider_management.rs`, `src/mcp/manager/provider_binding.rs`, `src/mcp/manager/provider_resources.rs` and `src/mcp/manager/provider_catalog.rs` where their admission is affected.

**Interfaces / 契约** — Add `McpConfig.server_enabled: BTreeMap<String, bool>` under `[mcp.server_enabled]`. Missing entries default to `true`. `McpConfig::server_is_enabled(&self, server_id: &str) -> bool` combines the provider flag and the server flag. MCP runtime also applies definition visibility and parent plugin admission. Existing MCP definitions and `auto_start` remain independently owned. Settings writes reuse existing Plugin and Skill scoped methods and the common config patch path for MCP. / 统一按 ID 写 MCP 开关，保留连接定义、作用域和独立自动启动设置。

- [ ] `mcp_server_admission_distinguishes_durable_disable_from_auto_start` asserts an `auto_start=false` server can be started explicitly while enabled. Setting `server_enabled=false` blocks new starts, tools, resources and prompts, including stale bound handles, and retains the same definition through restart. `capability_settings_parent_scope_preserves_child_intent` covers a disabled parent, same label in different scopes, hidden targets and re-enablement. / 覆盖连接、资源、提示词、工具、作用域及可恢复子级意图。
- [ ] Run filtered MCP and extension tests before the wiring. / 先复现现有缺口。
- [ ] Read provider and per-ID policy at owner admission; fence new work on hot application and use existing child cleanup. Apply the map from TOML reload and the same typed write pathway. Merge the server ID as a literal map key, including IDs containing dots. Keep connect/disconnect, installation, and auto-start separate in the existing API. / 接 MCP owner 准入和清理，统一 TOML 重载与设置写入。将 server ID 作为完整映射键处理，包括含点的 ID。
- [ ] Run `cargo test --locked -p alephcore mcp_server_admission --lib`, then filters `capability_settings`, `mcp::manager`, `skill::provider`, and `handlers::extensions` independently. Commit after checking persistent and transient definitions. / 验证后提交。

## Task 4 — Slash catalog and dispatch / 斜杠命令目录与执行

**Files / 文件** — `src/gateway/handlers/commands.rs`, `src/tool_metadata/registry/registration.rs`, `src/tool_metadata/registry/tests.rs`, `src/gateway/execution_engine/slash_command.rs`, `src/gateway/inbound_router/mod.rs`, `src/config/structs.rs`, `src/config/reload_impact.rs`, and settings projection.

**Interfaces / 契约** — Add `Config.commands: CommandActivationConfig` with `CommandActivationConfig.builtin_enabled: BTreeMap<String, bool>` under `[commands.builtin_enabled]`, keyed by catalog canonical ID. Keep builtin entry defaults and use existing command identity for aliases. Reuse Task 3 provider and extension admission. The shared resolver yields allowed, recognized disabled, or undisclosed/unknown according to the existing caller context. An allowed `/mcp:<server-id>` lists explicitly selectable, visible commands or tools for that server using the existing canonical tool invocation syntax. / 以规范 ID 管理内置命令，统一目录、建议和分流，在 MCP 服务入口显示可选工具。

- [ ] `disabled_slash_is_denied_in_engine_and_channel_router` turns off `/loop` or `/cron`, checks alias resolution, prunes suggestions, and confirms a stale exact command produces an error with zero model calls under both dispatch paths. `mcp_slash_lists_visible_tools_and_respects_parent_disable` uses a local MCP fixture with multiple tools and a same-label source; assert the server selection stays explicit and unauthorized entries stay undisclosed. / 覆盖两条执行路径、已禁用别名、旧建议、来源与权限。
- [ ] Run the named tests before adding command policies. / 先复现失败。
- [ ] Extend existing source classification and slash-gate logic. Route recognized-disabled results before fallback to a general run; recheck immediately before invoking through the owner. Reuse current recovery commands and retain their existing permissions. / 复用命令目录与现有闸门，在下发前重新检查。
- [ ] Run the two named filters plus `gateway::handlers::commands`, `tool_metadata::registry`, `slash_command`, and `inbound_router`, then commit. / 验证现有命令兼容和新行为后提交。

## Task 5 — Grouped Aleph CLI / Aleph CLI 分组设置

**Files / 文件** — `interfaces/cli/src/lib.rs`, `interfaces/cli/src/commands/mod.rs`, new `interfaces/cli/src/commands/capability_settings.rs`, using `interfaces/cli/src/commands/config_cmd.rs` for connection and output patterns.

**Interfaces / 契约** — `aleph config capabilities` opens grouped settings on a terminal. `--list` and `--set <id> <true|false>` use Task 1 DTOs and the registered connection. Preserve opaque IDs, server order with category and source grouping, and current JSON output conventions. / 支持截图式分组勾选与可脚本化参数。

- [ ] `capability_settings_cli_groups_sources_and_displays_server_receipts` drives a stub Gateway and CLI argument parsing. Assert separate Built-ins, MCP, Skills and Plugins groups, same-label row IDs, `[x]`/`[ ]`, one set per Space, no write on cancellation, and refresh after conflict. / 验证分类、按键与写入回执。
- [ ] Run `cargo test --locked -p aleph-cli capability_settings` and confirm missing command behavior. / 确认失败。
- [ ] Implement navigation, filtering, explicit toggles, noninteractive list/set, redrawn receipts, and existing CLI error handling. Group headers navigate and the Capability Group row is actionable. Reuse the CLI terminal dependencies. / 实现操作和可读状态。
- [ ] Run the named filter plus CLI help and a real terminal fixture. Commit this slice. / 验证正常入口后提交。

## Task 6 — Shared NSH settings / 共享 NSH 设置

**Files / 文件** — `interfaces/panel/shell/Settings.tsx`, new `interfaces/panel/shell/GatewayCommands.tsx` and `interfaces/panel/shell/CapabilitySettings.tsx` with adjacent tests, and existing `GatewayMcp.tsx`, `GatewaySkills.tsx`, `GatewayPlugins.tsx`, `GatewayChannels.tsx`, `GatewayMemory.tsx`, `GatewayBrowser.tsx`, `GatewayPolicies.tsx`, `GatewayExecution.tsx`, and `GatewayAcp.tsx` under `interfaces/panel/shell/`. Use existing Settings routes for remaining owners where present and register any missing routes in `Settings.tsx`.

**Interfaces / 契约** — Use the existing shared SDK for both settings RPCs. Render configured intent in a checkbox and show the effective state and receipt beside it. MCP connection actions and auto-start remain individually labeled, and runtime capability tabs keep the current subscription. / 组件显示 Core 状态，并保留现有生命周期动作。

- [ ] `CapabilitySettings.test.tsx` verifies settings categories route separately, receipts distinguish cold/blocked/restart/failed, permission disables actions, and stale asynchronous responses preserve newer selections. Stub the SDK and assert exactly one typed settings mutation for a click. / 用 SDK fixture 验证分类、状态、授权和并发刷新。
- [ ] Run `nsh test interfaces/panel` before and after implementing the component, and use `just panel-tsx-test` to run the complete Panel test, type-check, and Web host recipe. / 覆盖组件及完整 Panel 配方。
- [ ] Wire owner rows into their settings pages, reuse shared form controls and render disabled rows for authorized viewers. Keep CLI shape and Panel state aligned through Core. / 把开关放回所属设置页并验证两端一致。
- [ ] Verify Desktop and Web use the same settings implementation, capture the scoped UI evidence, and commit. / 验证桌面和 Web 共享路径后提交。

## Task 7 — Cross-surface replay, measurements and references / 跨端回放、测量和参考文档

**Files / 文件** — `docs/reference/FEATURE_LOCATOR.md` and the affected subsystem reference pages found through routing. Keep test evidence with the delivery report or the existing harness. / 按子系统路由更新实际参考入口。

**Interfaces / 契约** — Use regular CLI, NSH, Core RPC, and config reload/restart entry points. Use separate test-owned `ALEPH_HOME`, unique listener and deterministic local channel/MCP fixtures. Keep baseline and branch fixture inputs identical. / 使用隔离配置与可重放本地夹具。

- [ ] Replay accepted cases through all three write surfaces and observe the other two plus owner admissions. Exercise hot toggle, restart pending, apply failure, rollback to last valid config on invalid reload, channel direct RPCs, memory/Nebula, stale commands, and parent-group behavior. Verify the desktop and Web settings route plus the grouped CLI interaction. / 跨端回放验收矩阵和失败恢复。
- [ ] Measure comparable `commands.list`, settings write/apply and startup-defined probes at `d30a53fe04` and the feature head. Report sample count and median/p95 for equivalent cases and actual source line counts for affected paths. For new endpoints, report the first measurement separately. / 记录实测的前后对比、样本和新增能力的首测。
- [ ] Run the full Panel baseline through `just panel-tsx-test` and retain the Cargo, NSH TSX, NSH check and Web host outcomes separately. Run `cargo fmt` on touched Rust code, affected tests and lints, `just panel-tsx-test` on the feature head, and the repo's RPC census/lane verification. Compare workspace-wide baseline format diagnostics against the feature head. / 分别记录基线和变更后的 Cargo、NSH TSX、NSH 类型检查、Web 宿主及 Rust 验证结果。
- [ ] Remove superseded duplicate gates after proving caller parity. Update references with real TOML paths, defaults, authorization and hot/restart behavior. Request an independent whole-branch review, resolve its concrete findings, verify the staged diff, and commit the result on `capability-activation`. / 清理被替代逻辑，完善参考文档，独立验收并提交。

Tasks 1, 3 and 4 establish cross-subsystem contracts. Tasks 2 and 3 may run independently after Task 1 where shared files have one owner. Tasks 5 and 6 use distinct files and can progress in parallel against the fixed DTO. The main agent owns the contract, integration, evidence, and final verification. Use isolated worktrees for concurrent writers and apply the user's model budgets to focused implementation and independent review. / 先锁定跨模块契约，再并行派发独立的 CLI、Panel 或 owner 工作。共享文件只有一个写入者，主代理负责契约、集成、验证与证据。
