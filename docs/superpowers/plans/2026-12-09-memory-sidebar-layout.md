# Memory 侧栏布局实施计划 / Memory Sidebar Layout Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans for this single-task fix. Steps use checkboxes for tracking.

**Goal / 目标** — Keep the desktop tab switcher anchored in Galaxy and Browse notes. 将桌面星图和表格的 Tab 选择器固定在共享侧栏底部。

**Architecture / 架构** — Reuse the shared Shell and publish Memory's navigation in a flexible scroll view, following Hub. 沿用共享 Shell，参考 Hub 通过可伸缩的滚动容器发布 Memory 导航。

**Tech Stack / 技术栈** — NSH TSX and the existing Panel test harness. NSH TSX 与现有 Panel 测试工具。

**Spec / 设计** — [Memory Sidebar Layout](../specs/2026-12-09-memory-sidebar-layout-design.md)

## 实施与验证 / Implementation and verification

- [x] 在 `interfaces/panel/App.test.tsx` 添加桌面回归测试，对比 Chat、星图、表格与 Agent 列表超高时选择器的布局坐标，并从 Memory 切回 Chat。Add a desktop regression that compares the switcher's bounds in Chat, Galaxy, Browse notes and with an overflowing Agent list, then switches back to Chat.
- [x] 执行 `nsh test interfaces/panel/App.test.tsx --filter "desktop Memory keeps the workbench tab switcher at the bottom"`，确认当前 Memory 选择器与 Chat 的底部坐标不同。Run the focused test and verify the current Memory and Chat switcher positions differ.
- [x] 在 `interfaces/panel/modules/MemoryNebula.tsx` 将发布给 Shell 的导航放进 `flex-1 min-h-0` 的 `Scroll` 区域。Wrap only the navigation published to the Shell in a flexible `Scroll` with a zero minimum height.
- [x] 重跑回归测试、Panel 全量测试、类型检查和 Web 宿主测试，检查紧凑窗口和浏览器现有流程。Re-run the regression, full Panel suite, type check, and web host tests to cover the existing compact and web flows.

## 验证结果 / Verification results

- 新用例修复前测得「记忆」选择器的 Y 坐标为 431，聊天为 738。修复后两者一致，且滚动 32 个附加 Agent 时选择器留在底部。紧凑布局、浏览器路由、类型检查和 53 个 Web 宿主单测通过。/ Before the fix, the new regression measured the switcher at Y=431 in Memory and Y=738 in Chat. After the fix, the positions matched and the switcher stayed in place while scrolling past 32 additional agents. Compact layout, web routes, the type check, and 53 web host tests passed.
- 使用隔离 Gateway 在真实 macOS 窗口运行两次，均从底部菜单进入「记忆」，确认星图与表格的选择器位置一致，再由选择器返回「对话」。同一夹具的浏览器阶段在 Settings overview 匹配到两个元素后退出。/ Two runs with an isolated Gateway opened Memory from the bottom menu in a native macOS window, verified the switcher's position in Galaxy and Browse notes, and returned to Chat. The fixture's browser stage exited after its Settings overview locator matched two elements.
- Panel 全量 TSX 从基线 641/643 通过变为 643/644 通过。基线的 Dashboard 和 Extensions 超时本次均通过，本次唯一超时的 Subagents 转录用例独立复跑 3/3 通过。/ The full Panel TSX suite went from 641/643 passing at baseline to 643/644 passing with the fix. The baseline Dashboard and Extensions timeouts both passed on the latter run. Its sole timeout, a Subagents transcript test, passed all three isolated reruns.
