# NSH Dashboard 导航实施计划 / Dashboard Navigation Implementation Plan

> 面向执行代理和维护者，使用 superpowers:executing-plans 并通过复选框记录进度。/ For agentic workers and maintainers, use superpowers:executing-plans and track progress with the checkboxes.

**目标 / Goal** 将 Dashboard 恢复为全局 Tab，提供六项左栏和窄屏详情导航。/ Restore Dashboard as a global tab with a six-item section rail and compact drill-down.

**架构 / Architecture** Shell 承载 Dashboard 导航并保留全局切换器。共享模块沿用现有路由和 Capability 行为。/ The shell hosts Dashboard navigation and retains the global switcher. The shared module keeps existing route and Capability behavior.

**技术 / Tech stack** NSH TSX, Rust PanelModel, Web host history, NSH test driver.

**设计 / Spec** [Dashboard 导航设计 / Dashboard navigation design](../specs/2026-12-08-nsh-dashboard-navigation-design.md).

## 约束 / Constraints

保留 `aleph:overview` 布局键、旧书签、Capability、现有页面及路由授权。/ Keep the layout key, bookmarks, capabilities, existing pages and route admission.

## 验证重点 / Review focus

验证从详情重新选择 Dashboard、原生和 Web 宽屏左栏的位置、窄屏首页和返回导航、书签及浏览器历史，以及原生 Aleph Hub 左栏。/ Verify Dashboard re-entry from a detail, wide native and Web rail placement, compact home and back navigation, bookmark and history aliases, and the native Aleph Hub rail.

### Task 1 · 恢复 Dashboard 导航 / Restore Dashboard navigation

- [x] 在 `interfaces/panel/App.test.tsx` 验证六项导航、全局列表去重、Dashboard 重选、窄屏菜单及书签。运行定向测试，确认旧实现失败。/ Add regression tests for the six rows, absence of a duplicate global list, Dashboard re-entry, the compact menu and bookmarks. Run the focused tests against the old implementation.
- [x] 修改全局标签并保留布局键。将 Dashboard 导航接入宽屏工作台左栏，支持从全局切换器回首页，以及窄屏首页、菜单和详情间切换。/ Update the global label while preserving the layout key. Mount the Dashboard rows in the wide workbench rail, open Home from the global switcher, and keep the compact home, menu and detail links.
- [x] 更新 `qa/nsh_s2_shell/web-panel.cjs` 的选择器及 `docs/reference/DESKTOP_SHELL.md` 的导航说明。运行 `just panel-tsx-test`、Panel Rust 库测试和 `git diff --check`。/ Update the QA selectors and shell reference. Run `just panel-tsx-test`, the Panel Rust library tests and `git diff --check`.
