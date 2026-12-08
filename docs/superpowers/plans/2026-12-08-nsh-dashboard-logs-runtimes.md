# Dashboard diagnostics restoration implementation plan / Dashboard 诊断页恢复实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement these tasks. Steps use checkbox syntax for tracking.

**目标 / Goal** — Restore the Server Logs and Runtimes workflows from `4cc118298` in the shared NSH Dashboard. / 在共享 NSH Dashboard 恢复历史日志和运行时工作流。

**架构 / Architecture** — `Overview` owns shared navigation, `GatewayLogs` owns a bounded log view, and `Runtimes` owns inventory presentation and transient per-runtime progress. `PanelSdk` carries Core-authorized calls and notifications. / 共享导航、日志快照和运行时清单由现有页面分别管理，认证调用和事件经 `PanelSdk`。

**技术 / Tech stack** — NSH 0.8.0, TSX, Panel SDK and Rust Core. / NSH 0.8.0、TSX、Panel SDK 与 Rust Core。

**设计 / Spec** — [Approved design / 已确认设计](../specs/2026-12-08-nsh-dashboard-logs-runtimes-design.md)

## 全局约束 / Global constraints

- Use the worktree `.worktrees/nsh-dashboard-logs-runtimes-round2`, the shared native and Web Panel, and the current Core auth and event contracts. / 在隔离工作树内使用原生与 Web 共用 Panel、现有 Core 授权及事件契约。
- Keep log defaults `All` and `100` and line options `50`, `100`, `200`, `500`. / 保留默认筛选及四档行数。
- Use localized UI, bilingual docs, and English code comments. / 界面双语，文档双语，代码注释用英文。

## 重点验证 / Review focus

- Rapid filter changes or a new Gateway can outlast the older log request. / 快速换筛选或切换 Gateway 时，旧日志响应必须失效。
- Long lines must remain readable without changing the underlying log text. / 长行保持可读及原文。
- A terminal install event may arrive before the install reply. / 安装终态可能先于回执到达。
- A dropped progress event or connection must recover from a Core snapshot. / 进度事件丢失或连接中断后通过 Core 清单恢复。
- A user may open the legacy bookmark without permission or enter from a compact Dashboard menu. / 验证权限不足的旧书签与窄屏菜单入口。

## 1. Navigation and Server Logs / 导航与服务日志

- [x] In `interfaces/panel/modules/DiagnosticsDashboard.test.tsx`, drive `Log level` and `Log lines` and check that `daemon.logs` sees `{ lines: 100 }`, `{ lines: 100, level: "warn" }`, and `{ lines: 500, level: "warn" }`. Check the path and a long unmodified log line. Existing `interfaces/panel/App.test.tsx` tests cover permission and connecting. / 为筛选加请求参数断言，验证路径、长行及现有权限与连接测试。
- [x] Run `nsh test interfaces/panel/modules/DiagnosticsDashboard.test.tsx` against the baseline and verify that the restored log controls are missing. / 在基线上运行定向用例并验证日志控件缺失。
- [x] In `interfaces/panel/modules/Overview.tsx` use the document and monitor forms from `interfaces/panel/shell/WorkbenchIcon.tsx`, localize the connection phase and desktop IPC label, and keep `NavigationRow` routing. In `interfaces/panel/modules/GatewayLogs.tsx`, reuse `SettingsSelect`, `PanelHeader`, `PANEL_CARD`, and `Scroll`. Keep file metadata and controls separate from the selectable monospace rows, with generation and request-order checks. / 共用导航与控件，恢复日志元数据和等宽滚动区。
- [x] Run the diagnostics tests and cover the `Gateway logs bookmark` cases in `interfaces/panel/App.test.tsx`. / 回放诊断和日志书签测试。

## 2. Runtimes / 运行时

- [x] Add a diagnostics test with an install reply gated by a deferred promise and `runtimes.install.progress` delivered first. Assert the late reply preserves the terminal feedback and reads Core inventory. Add an accepted reply without progress and assert the inventory is read once. / 定向验证事件先于回执与缺失事件时的回读。
- [x] In `interfaces/panel/modules/Runtimes.tsx`, use the existing status union, Core inventory, and stable runtime name. Render a status icon and text, version, path, hints, dependencies, manual fallback, and `Progress` for active installs. Track per-runtime request state, reconcile accepted and terminal results through `runtimes.list`, and retain actionable errors. / 恢复卡片与进度，并通过现有接口处理受理与终态。
- [x] Run the diagnostics tests and cover the Runtimes cases in `interfaces/panel/App.test.tsx`. / 回放与运行时相关的测试。

## 3. Verification, references, and commit / 验证、参考文档与提交

- [x] Run `nsh test interfaces/panel`, `nsh check interfaces/panel`, and `node --test interfaces/panel/web/host.test.mjs`. Exercise the native Windows and browser paths at narrow and wide sizes using the repository's test entry points. / 运行全套验证并回放原生 Windows 与 Web。
- [x] Compare before and after on the same input. Record control and RPC behavior, line counts, and timing only when samples are comparable. Update `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/DESKTOP_SHELL.md`, and `docs/reference/NSH_PANEL_ROUND_TWO.md` with evidence and any verification limits. / 用同一输入对比并校订索引与参考文档。
- [x] Have an independent reviewer check the branch against the design. Run `git diff --check`, verify scope, and commit on the isolated branch. / 独立复核、检查差异并提交隔离分支。
