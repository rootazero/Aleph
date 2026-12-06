# NSH Panel ACP Implementation Plan / NSH Panel ACP 实施计划

> **For agentic workers:** Use the approved execution workflow. Track steps with checkboxes. / 采用已批准的执行方式，并逐项记录验证结果。

**Goal / 目标** — Restore the historical ACP settings interactions through the current NSH Panel and Gateway. / 通过当前 NSH Panel 与 Gateway 恢复历史 ACP 设置交互。

**Architecture / 架构** — The existing Settings route renders the shared split layout. The view owns only the draft and selection. Its scoped SDK invokes Core-owned Capability and ACP RPCs. / 设置路由使用共享双栏布局，视图只持有草稿与选择。设置作用域 SDK 调用 Rust Core 的 Capability 与 ACP RPC。

**Stack / 技术栈** — NSH 0.8.0 TSX, Rust Gateway v1, `nsh/test`, Cargo.

**Spec / 设计** — [ACP settings restoration](../specs/2026-12-06-nsh-acp-settings-design.md)

## Constraints / 约束

- Historical source is `4cc118298a232ae0f442c85806f3aec70f9b0106`. Production uses the existing NSH build and Capability contract. / 历史参考是 `4cc118298a232ae0f442c85806f3aec70f9b0106`。生产沿用现有 NSH 构建与 Capability 契约。
- Scope is the ACP settings page and its Gateway wiring. Code lives in `.worktrees/nsh-acp-settings`. / 范围是 ACP 设置与 Gateway 连线，代码在 `.worktrees/nsh-acp-settings`。

## Review focus / 复核重点

- V1 admits the two existing admin methods and keeps the enable write idempotent. / v1 挂载既有的两个管理方法并继续为启停写入提供幂等保护。
- Pending restart uses runtime state for harness reachability. / 等待重启时依据运行状态决定能否访问适配器管理。
- After explicit rejection, the editor keeps the draft. Ambiguous commit requires refresh before another write. / 明确拒绝时保留草稿，提交结果未知时刷新后才允许继续写入。
- An unchanged configuration keeps argument boundaries and unrelated Core fields. / 保存时保留原参数边界和 Core 的其他字段。
- Narrow navigation returns to ACP, and preset deletion stays unavailable. / 窄屏能返回 ACP 目录，预设不显示删除入口。

## 1. Wire Gateway methods / 接入 Gateway 方法

Files / 文件 `src/gateway/server/connection/mod.rs`, `src/gateway/lane.rs`, `src/gateway/handlers/capability_settings.rs`, `src/acp/manager/{harness_admin,tests}.rs`.

- [x] Verify that v1 admits the ACP metadata and harness toggle, along with Capability Settings list and set. Assert admin scope, Query and Mutate classification, and idempotency. / 验证预设、单项启停与 Capability 列表及写入的 v1 准入，覆盖权限、读写通道与幂等性。
- [x] Mount the existing handler names and parse the Capability Settings body after removing transport metadata. Retain inactive harness entries without starting their adapters. / 挂载既有方法，从 Capability 设置请求体移除传输元数据后解析，保留停用的适配器配置且不启动适配器。
- [x] Run the focused Rust tests and format-check the touched Rust files. / 运行聚焦 Rust 测试并核对变更文件格式。

## 2. Restore Settings page / 恢复设置页

Files / 文件 `interfaces/panel/shell/{Settings,ModelSettingsLayout,GatewayAcp,AcpHarnessEditor,CapabilityActivation}.tsx`, `interfaces/panel/App.test.tsx`.

- [x] Test saved probe refusal, narrow navigation, canonical preset editing, and stale draft handling. Exercise create/edit/toggle/delete, Chinese dark mode and restart receipts with isolated Gateway fixtures. / 测试探测拒绝、窄屏导航、读取预设权威数据及过期草稿。用隔离 Gateway 验证增删改、启停、中文深色及重启回执。
- [x] Pass `chinese`, `wide`, and the Capability Settings model to `GatewayAcp`. Add ACP to the shared split layout. / 将 `chinese`、`wide` 与 Capability 设置模型传入 ACP，并接入共享双栏。
- [x] Match preset metadata to live harnesses by ID and edit only canonical `acp.get` data. Use effective state with the older Gateway read fallback. / 按 ID 合并预设和运行目录，编辑时使用 `acp.get` 权威数据，并为旧 Gateway 保留读取回退。
- [x] Share fields across create and edit. Provide explicit save and per-harness activation, availability results with duration, and deletion confirmation. / 新建和编辑共用字段，支持显式保存和启停、含耗时的可用性结果及删除确认。
- [x] Run focused and full Panel tests, the type check, the Web host tests, and native and Web runtime fixtures. / 运行定向及完整 Panel 测试、类型检查、Web 宿主测试和两种宿主的运行夹具。

## 3. Verify and document / 验证与记录

Files / 文件 `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,CAPABILITY_SETTINGS}.md` · [验收 / Verification](../runs/2026-12-06-nsh-acp-settings-receipt.md).

- [x] Record test outcomes, paired page timings, bundle sizes, and comparable view line counts. / 记录测试结果、配对的页面耗时、包体积和同口径的视图行数。
- [x] Record routes, state ownership, and historical sources in the references. / 在参考文档记录当前路由、状态权威与历史来源。
- [x] Review the diff and verify the isolated workspace for commit. / 提交前复核改动与隔离工作区。
