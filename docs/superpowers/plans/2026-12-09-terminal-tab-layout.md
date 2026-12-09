# 终端标签页布局实施计划 / Terminal Tab Layout Implementation Plan

> **For agentic workers** Use superpowers:executing-plans to implement the approved layout in this session. Steps use checkbox syntax.

**目标 / Goal** 在宽屏左栏的终端标签下管理会话，主区独占终端。 / Manage sessions below Terminal in wide sidebars and dedicate the main pane to the terminal.

**架构 / Architecture** 复用 Shell 已有的 module sidebar owner，在活动导航行下渲染终端控件。终端组件继续持有共享 `TerminalModel` 和一个 SDK。 / Reuse the Shell module sidebar owner to render terminal controls beneath the active navigation row. Terminal retains one shared `TerminalModel` and SDK.

**技术栈 / Tech Stack** NSH TSX, Panel UI, Rust TerminalModel.

**设计 / Spec** [终端标签页布局 / Terminal tab layout](../specs/2026-12-09-terminal-tab-layout-design.md)

## 约束 / Constraints

以 `4cc118298` 的主区结构为参考。保留 Gateway 和 Capability 协议。宽屏侧栏显示会话控件，紧凑布局行内显示。 / Follow the main-pane structure at `4cc118298`. Preserve Gateway and Capability protocols. Place controls in the sidebar on wide layouts and inline on compact layouts.

## 验证 / Review focus

验证宽屏会话控件坐标、紧凑布局、空列表、会话切换和离开后返回。覆盖现有输入、尺寸调整与设置回归。 / Check geometry on wide and compact layouts, empty sessions, session switching, and route reentry. Run the existing input, resize, and settings regressions.

### 恢复 Terminal 布局 / Restore Terminal layout

- [x] 在 `interfaces/panel/App.test.tsx` 用桌面布局和会话交互断言替换旧右栏断言。按 `label:New terminal` 与 `label:Terminal screen` 测量控件和主区，选择第二个会话后等待第二个画面，并验证紧凑布局中控件位于主区。 / Replace the obsolete right-workspace assertions with desktop geometry and session interaction. Measure `label:New terminal` and `label:Terminal screen`, select the second session, wait for its screen, and check that compact controls are inline.
- [x] 运行 `nsh test interfaces/panel --filter 'Terminal tab'`，确认失败由旧布局导致。 / Confirm the old layout fails the targeted tests.
- [x] 在 `interfaces/panel/shell/Sidebar.tsx` 增加可选活动行内容。在 `interfaces/panel/shell/Shell.tsx` 让 Terminal 复用挂载键和侧栏发布者，并直接渲染终端主区。在 `interfaces/panel/modules/Terminal.tsx` 由同一组件渲染会话控件和画面，按窗口宽度选择控件位置。 / Add optional active-row content in `Sidebar.tsx`. In `Shell.tsx`, reuse the mount key and sidebar publisher and render Terminal directly. In `Terminal.tsx`, render controls and screen from the same owner and place controls according to the window size.
- [x] 更新终端验收入口与现行运行时文档中的右栏断言。 / Update the terminal verification entry points and current runtime documentation for the new layout.
- [x] 运行 `just panel-tsx-test` 和样式守卫，复查失败项。全量首轮 641/643 通过。将仍从终端旧右栏进入的子 Agent 测试迁到仪表盘，其余失败项为一次聊天测试超时，两项单独复验均通过。另行通过类型检查、Web 宿主测试、样式守卫和真实 PTY 回放。 / Run `just panel-tsx-test` and the style guard, then check failures. The first full run passed 641 of 643 tests. Move the subagent test from the old Terminal workspace to Dashboard. The other failure was a Chat timeout. Both isolated reruns passed. Type checks, Web host tests, the style guard, and live PTY replays passed separately.
