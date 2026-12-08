# NSH Dashboard Diagnostics Implementation Plan / NSH Dashboard 诊断页实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — 恢复 Agent Trace 和 Subagents 的历史呈现并增加目录与详情。 Restore the historical Trace and Subagents workflows with directory and detail views.

**Architecture** — 在原 Dashboard 入口下复用 Panel 控件和同一分栏。Core 继续负责授权及数据，NSH 只管理呈现状态。 Reuse the Dashboard entry points and shared Panel controls. Core owns authorization and data, and NSH owns presentation state.

**Tech Stack** — Rust Core / Protocol v1 / NSH 0.8.0 / TSX / Chromium / Linux Desktop IPC.

**Spec** — [设计 / Design](../specs/2026-12-08-nsh-dashboard-diagnostics-design.md).

## Global Constraints / 全局约束

- Use `4cc118298` for historical parity and `9790458dbc` for runtime measurement. 在 `restore/nsh-dashboard-round2` 的隔离工作树提交。
- Keep Core authorization, stable bookmarks, six primary navigation rows and scoped SDK lifecycles. 继续复用 `PanelModel.traceRows` 和 `PanelModel.subagentTrees`。
- Keep 500 ms cadence, 500 live rows, and 0.5× through 8× replay. 转录仍使用 `chat.history {session_key, limit: 50}`。
- Exercise the built Panel at 1100/390 px through TLS Chromium and through Linux Desktop IPC. 中英文界面共用宽窄布局和主题。

## Review Focus / 审阅重点

- A member must receive an authorization error when querying the operator trace directory. 成员响应不得包含目录或摘要字段（Task 1）。
- A slow list page or replay response must lose authority on mode change or disposal. 模式切换后旧响应失效（Task 3）。
- Returning from compact detail restores access to the selected row and a resize keeps valid selection. 窄屏返回和宽度变化保留阅读连续性（Task 2）。
- A filtered, collapsed or removed node must not leave interactive detail for an invalid selection. 选择随可见树校验（Task 4）。
- Renames and child progress may update a selected node without rereading its transcript. 转录只随显式激活或重试读取（Task 4）。

## 1. Mount the existing directory / 挂载现有目录

**Files** — `src/gateway/server/connection/mod.rs`, existing gateway v1 request tests and `src/gateway/handlers/trace_replay.rs` tests.

**Contract** — `trace.list { limit, before?: { last_timestamp, task_id } } -> { traces, next_cursor }`. `trace.get { task_id }` retains its existing reply. Neither handler needs a new authorization path.

- [ ] Add v1 mount regression for `trace.list` alongside `trace.get`, with member denial and existing operator boundary covered by the route and Gateway checks. 加入 v1 method regression，现行 v1 拒绝 `trace.list`。
- [ ] Mount only the registered `trace.list` handler, preserving admin gate and audit. 在 v1 方法表增加 `trace.list`。
- [ ] Run the focused v1 mount and trace replay checks and commit the Core change. 执行定向测试并提交。

## 2. Share the list/detail surface / 共用列表详情

**Files** — `interfaces/panel/shell/PanelChrome.tsx`, `interfaces/panel/shell/panelLook.tsx`, `interfaces/panel/modules/Overview.tsx` and `interfaces/panel/shell/PanelRightWorkspace.tsx`.

**Contract** — `PanelListDetail` in `PanelChrome.tsx` receives localized accessibility labels, optional `compact`, a reactive `selected` predicate, `back`, and list and detail content as stable render functions. It uses the actual available width, and callers retain choice and focus identifiers outside the responsive branches.

- [ ] Define a focused width-change and Back test using existing Panel automation. 验证同一选择在宽窄之间保留，返回后可以继续使用列表。
- [ ] Use `PaneFrame`, shared navigation rows/actions and existing measured layout conventions. Reuse these controls for both views and pass `chinese` to the embedded Subagents surface. 用共享容器与控件收口呈现。
- [ ] Run `nsh check interfaces/panel` after wiring consumers, and verify the responsive behavior in Task 5. 接入后检查编译与真机交互。

## 3. Restore Agent Trace / 恢复 Agent Trace

**Files** — `interfaces/panel/modules/AgentTrace.tsx`, `interfaces/panel/modules/DiagnosticsDashboard.test.tsx`; a focused module for the replay directory if its state warrants extraction.

**Contract** — `AgentTrace` keeps `sdk`, `contextAgentId` and `chinese`. Project events with existing Rust `PanelModel.traceRows`; key live items by `(run_id, seq)` and playback items by step within the current load. Consume Tasks 1 and 2.

- [ ] Add tests for row selection and projected details, exact older-page cursor, selection after loading a new task, member directory denial, and delayed replies after switching to Live. 写定向失败用例，覆盖单步回放和重复事件。
- [ ] Restore status dot, monospaced summary, trailing duration and step count with keyboard and touch activation. Preserve the current replay clock and clean up requests and timers on mode or module lifecycle boundaries. 补齐历史元素，清空与断流分别呈现。
- [ ] Open history on demand, show task metadata, append older rows once, and reuse the manual replay loader when a directory row is chosen. Keep manual replay usable after an unavailable directory. 目录不显示 prompt preview。
- [ ] Run `nsh test interfaces/panel/modules/DiagnosticsDashboard.test.tsx` and commit the Trace change. 执行定向测试并提交。

## 4. Restore Subagents / 恢复 Subagents

**Files** — `interfaces/panel/modules/Subagents.tsx`, `interfaces/panel/shell/PanelRightWorkspace.tsx`, `interfaces/panel/App.test.tsx` and focused Subagents coverage.

**Contract** — Consume Task 2, keep Rust grouping, rollups, sorting and filtering, and retain `chat.history({ session_key, limit: 50 })`. `Subagents` takes the current `sdk`, optional `chinese`, and optional forced compact layout for the embed.

- [ ] Add tests for metadata and five lifecycle states, separate expansion and selection, explicit transcript activation, scope invalidation and refresh without extra transcript RPCs. 覆盖无 child、空、失败和拒绝转录。
- [ ] Wire depth sparkline, branch indentation and activity heat from Rust projection. Show historic row metrics and result preview and use one detail for dashboard and embed. 恢复工具数、Token、耗时、Model、活动、结果和子树数量。
- [ ] Reuse the current refreshing and rename paths. Fence requests by active SDK, session and component cleanup. Keep stable identity across progress and handle missing or filtered selection. 保持角色、翻译与原有 Sessions 跳转。
- [ ] Run `nsh test interfaces/panel/App.test.tsx --filter 'Dashboard subagents'`, focused Subagents coverage and `nsh check interfaces/panel`. 验证并提交功能。

## 5. Verify through production entry points / 通过正常入口验收

**Files** — `qa/nsh_s2_shell/` existing runner and fixtures, `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_SHELL.md`, `docs/superpowers/runs/2026-12-08-nsh-dashboard-diagnostics-verification.md`.

- [ ] Run `just panel-tsx-test`, `cargo test -p aleph-panel-ui --lib` and the relevant Gateway cases. 保存日志、命令与检出 SHA。
- [ ] Use the same built Gateway for 1100/390 Chromium cases with both principals. Use real Linux Desktop IPC for a wide and a compact run with populated Trace and Subagents data. 记录可访问树、操作和 RPC 证据。
- [ ] Compare interleaved baseline/final runs from identical data. Record sample distributions, time to first content and usable detail, RPC counts, row bounds, net product lines and package bytes. 用表格展示已测差异及边界。
- [ ] Update both reference documents and commit the validation record. Run `git diff --check` and confirm the isolated branch status. 校对入口、Scope、版本兼容和验证路径。
