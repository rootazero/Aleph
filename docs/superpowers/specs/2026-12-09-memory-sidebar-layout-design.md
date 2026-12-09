# Memory 侧栏布局 / Memory Sidebar Layout

Memory 页已使用 Shell 的共享左侧栏和右侧主面板。它向左侧栏提供的导航按内容高度布局，导致连接状态和 Tab 选择器离开窗口底部。桌面星图和表格都应与其他 Tab 使用同一位置的选择器。Agent 列表超出可用高度时，导航可滚动，选择器仍可操作。

Memory already uses the Shell's shared sidebar and main pane. Its navigation sizes itself to its contents, pulling the connection status and tab switcher away from the bottom. Galaxy and Browse notes should keep the switcher in the same position as other desktop tabs. An overflowing Agent list should scroll while the switcher remains usable.

## 方案 / Approaches

- 采用 Hub 的布局做法，在 Memory 发布给共享侧栏的导航外层使用可伸缩的滚动区域。Shell 继续渲染底部控件，Memory 的独立和紧凑布局继续使用现有导航。用户确认了这一方案。
- Apply the Hub pattern by placing the navigation that Memory publishes inside a flexible scroll container. The Shell continues to render the footer, and standalone and compact Memory keep their existing navigation. The user approved this approach.
- 也可以由 Shell 为所有模块提供滚动外层。这会影响已有滚动容器的模块，因此这次修复限定在 Memory 的导航入口。
- The Shell could provide a scroll wrapper for every module. That would affect modules that already manage scrolling, so this change stays at Memory's navigation entry point.
