# Aleph NSH Panel 第二轮设计 / Aleph NSH Panel round-two design

设计待确认。分支 `panel-nsh-round-two` 从 `673504549d` 创建。历史基点是 `4cc118298a232ae0f442c85806f3aec70f9b0106`。

This design is proposed. Branch `panel-nsh-round-two` starts at `673504549d`. The historical reference is `4cc118298a232ae0f442c85806f3aec70f9b0106`.

## 目标 / Intent

桌面和 Gateway Web 使用同一套 NSH 工作台。用户可跨页签保留方向感，用同一套外观偏好和键盘交互进入会话、团队、记忆、Agent、任务与设置。通过历史源码定位设计和交互，通过现行入口复用 Rust 状态、授权、生命周期与 Capability 契约。每项恢复都有可执行或可观察的验收。

Desktop and Gateway Web share one NSH workbench. Users retain their bearings across tabs and use consistent appearance and keyboard controls for conversations, teams, memory, agents, jobs, and settings. Historical source identifies workflows and visual intent. Current Rust state, authorization, lifecycles, and Capability contracts drive each operation. Every restored behavior has an executable or observable acceptance check.

Cloud Line 与 Sunrise 提供浅色参考，Andromeda 与 Edge of Light 提供深色参考。以暖白和低饱和墨蓝划分表面，用受主题约束的蓝紫、暖色和其他既有强调色标记焦点与选中状态。透明和渐变集中在浮层、输入区和水瓶，正文、历史记录及列表保持清晰。沿用现有字体和字号设置，核验中英文字形、数字读数和紧凑窗内的截断。控制台中使用真实内容和真实状态。

Cloud Line and Sunrise inform the light surfaces. Andromeda and Edge of Light inform the dark surfaces. Warm whites and desaturated ink blues distinguish surfaces. Existing accent choices drive focus and selection. Translucency and gradients are concentrated in overlays, the composer, and the vial. Text, transcripts, and lists remain legible. Retain the typography settings and verify Chinese and English glyphs, numeric readouts, and truncation in compact windows.

```text
┌────────────────┬──────────────────────────────┬─────────────────┐
│ 导航 / Browse   │ 当前工作区 / Workspace       │ 详情 / Inspector │
│ 会话或模块项     │ 标题、子页签、内容与主操作     │ 选中项、来源、操作 │
│ 模块切换 ↑      │ 聊天中显示输入区与用量        │                 │
└────────────────┴──────────────────────────────┴─────────────────┘
```

右栏只在模块有详情时出现。窄窗使用可返回的全宽详情，保留选中对象、焦点恢复和模块切换入口。

The inspector appears when the module has related detail. A compact window uses a full-width detail with a back action and retains the selected entity, focus restoration, and module navigation.

## 方案比较 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| 渐进迁移共享层，拟采用 / Incremental migration of shared components, proposed | 扩展 `panelLook.tsx` 的现有标题、子页签、控件和浮层惯例，按真实调用点收敛窗格、列表和状态提示。每批可独立验证并删除被替代的代码。 / Extend the established workspace, tabs, controls, and overlay conventions. Converge panes, lists, and states through actual callers, allowing each batch to be verified and its superseded code removed. |
| 统一替换主题令牌 / Theme-token sweep | 能快速对齐色彩，仍需后续处理页签结构、详情面板和缺少的功能入口。 / Aligns color quickly. Tab structure, inspectors, and missing workflow entry points require a second pass. |
| 一次重搭 NSH 页面 / Rebuild the NSH pages together | 能一次发布完整布局，扩大对焦点、路由、流式会话和模块生命周期的回归面。 / Publishes a coherent layout in one pass and expands regression exposure across focus, routing, streaming chat, and module lifecycles. |

NSH Gallery 的表面、页签和按压反馈提供组件与行为的分工参考。`tasks` 的列表到详情提供窄窗导航参考。NSH App Stories 的 Deskfolk 提供可读的任务分栏参考。Aleph 现有组件和已测的导航行为决定实现落点。 / NSH Gallery demonstrates the division between component styling and behavior. The tasks example demonstrates list-to-detail navigation. Deskfolk in NSH App Stories illustrates a legible task split pane. Aleph’s existing components and tested navigation determine the implementation. [NSH App Stories](https://nsh.dev/apps/)

## 数据与实现顺序 / Data and rollout

1. **完成历史清单 / Complete the historical inventory.** 以 `MainContent`、`DashboardRouter` 和移动端路由逐项映射到当前页签。记录入口、数据、操作、授权、成功结果和可复跑场景。覆盖 Chat、Overview、Agents、Projects、Teams、Memory、Jobs、Runtimes、Extensions、终端、Alerts 和 Settings 的实际路由。第 4 步列的是已识别的首批缺口。该轮的功能验收覆盖清单中所有历史工作流。历史入口合并时，记录通过当前入口达到同一结果的路径。核对 `FEATURE_LOCATOR.md` 的历史与当前描述。 / Map the historical desktop and phone routes to current tabs. Record entry point, data, operations, authorization, observable results, and a reproducible scenario across the actual routes for Chat, Overview, Agents, Projects, Teams, Memory, Jobs, Runtimes, Extensions, terminal, Alerts, and Settings. Step 4 lists the first identified gaps. Acceptance covers every historical workflow in the inventory. If entry points have converged, document how to reach the same outcome through the current entry. Check historical and current statements in the locator.
2. **接通外观 / Connect appearance.** 让 [Rust appearance](../../../shared/ui_logic/src/prefs/appearance.rs) 的持久偏好及令牌经现有 `applyPrefs` 到 NSH。用 [现有共享组件 / existing components](../../../interfaces/panel/shell/panelLook.tsx) 表达窗口、侧栏、内容、详情、选中、焦点、边线和输入等角色。先找出能表达这些角色的现有令牌，缺位才扩展。验收旧偏好记录、`system/light/dark/glass`、材质、强调色、字号、圆角、密度、语言和重新打开后的回读。 / Apply persisted settings and tokens from Rust through `applyPrefs`. Express the workspace, navigation, content, inspector, selection, focus, divider, and field through the shared components. Add a token only when existing roles cannot express it. Verify previous preference records and live updates plus restart readback for each appearance setting and locale.
3. **整合聊天与动画 / Integrate chat and motion.** [Chat](../../../interfaces/panel/modules/Chat.tsx) 复用 `ContextVial`、`ContextSheet`、`ThoughtReader` 和现有上下文投影。水瓶使用同一主题的玻璃和液面配色，读取 Core 实测占用与模型容量。512,000 是验收夹具，另测未知容量、零占用、超容量与回读。使用现有阻尼弹簧统一浮层与页签反馈，尊重减少动态效果，验证收起或卸载后停止驱动更新及恢复焦点。 / Reuse the vial, context sheet, thought reader, and current context projection. Derive glass and liquid styling from the active theme. Display measured Core usage and model capacity, with 512,000 as one fixture alongside unknown, zero, over-capacity, and history restore cases. Use the existing damped spring for transitions. Verify reduced motion, stopping updates on dismissal and unmount, and returning focus.
4. **逐页迁移并补齐接线 / Migrate modules and reconnect workflows.** 首批核验 Teams 搜索、状态过滤和任务操作，Agents 详情深链，Overview 定时任务趋势，Memory Vault 多选与导出，以及 Projects 房间的项目上下文。Teams 按历史状态矩阵恢复合法的拖拽、任务快捷操作、详情操作和审批，确认规则沿用历史行为。Memory Vault 按 Agent 和记录类型保留跨页选择，导出当前范围选中的笔记或原始记录为 Markdown，沿用 50 条上限，超限时显示提示并阻止部分导出。纠错数据复用已接线的 `MemoryDiagnostics`。逐项检查权限、参数、失败反馈与回读。通过现行 Capability 或受授权的 RPC 执行数据操作。缺少后端操作时，先核实已有 Core 入口与扩展点，再在当前契约内补齐最小操作；需要改变授权或能力生命周期时，先确认具体跨层变更。迁移后删除失去调用方的局部组件与样式。 / Verify Teams search, filtering, and task actions, agent detail links, scheduled-job trends, Memory Vault selection and export, and project context during room chats first. Restore state-appropriate drag, quick actions, drawer actions and approvals using the historical confirmation behavior. Keep cross-page Vault selection scoped to agent and record type. Export the selected notes or raw entries in the active scope as Markdown with the historical 50-item cap, showing feedback and blocking partial export above it. Reuse `MemoryDiagnostics` for corrections. Verify authorization, request shape, failure feedback, and readback. Run operations through the current Capability or authorized RPC. For a missing backend operation, check existing Core entry points and extension points and add the minimal operation within the current contract. Confirm any required change to authorization or Capability lifecycles before building it. Remove superseded local components and styles after migrating their callers.
5. **集成验收 / Verify integration.** 用真实 macOS NSH 与 Gateway Web 验证主题、键盘、两种语言、窗格、重载和重新连接。覆盖 1440、1024、768、390 宽度，复用 `just panel-tsx-test`、[appearance benchmarks](../../../qa/nsh_prefs/README.md)、[shell QA](../../../qa/nsh_s2_shell/README.md) 和 [chat QA](../../../qa/nsh_s3_chat/README.md)。维护网络断开、Capability 禁用、快速切换及旧会话数据的回归场景。 / Verify appearance, keyboard operation, both locales, panes, reload, and reconnect in the macOS NSH shell and Gateway Web. Exercise 1440, 1024, 768 and 390 widths with the current suites and drivers. Cover disconnects, disabled Capabilities, rapid switching, and previous session data.

## 验收与交付 / Acceptance and delivery

| 范围 / Scope | 实测基线与对照方法 / Measured baseline and comparison |
| --- | --- |
| 自动测试 / Automated tests | 基线 369 项 NSH、52 项 Web 宿主测试全部通过，`nsh check` 通过。按批次复跑，新增测试只覆盖当前测试漏掉的可见回归。 / Baseline passes 369 NSH and 52 Web host tests plus `nsh check`. Re-run per batch and cover observable regressions missed by existing tests. |
| 交互延迟 / Interaction latency | 固定同一 Core、机器、宿主、视口和 100、1,000 条会话夹具。分别测冷启动、页签切换、过滤和打开上下文，保留原始样本及中位数、分位数。 / Pin Core, machine, host, viewport, and 100/1,000-session fixtures. Measure cold start, tab navigation, filtering and opening context, retaining samples and medians/percentiles. |
| 体积与动效 / Size and motion | 从版本化文件统计生产源码行数，沿用相同包含规则，同时比较同一构建命令的 Web 包字节数。记录运动开启和减少动态效果时的帧耗时、取消行为，以及无操作时的更新次数。 / Count tracked production source lines with the same inclusion rule and compare Web bundle bytes from the same build command. Measure frame time, cancellation and idle updates with motion enabled and reduced. |
| 功能与代码清理 / Workflows and cleanup | 历史清单逐项记录入口和结果。迁移批次交付可验证行为、删除位置与测试证据。更新 `FEATURE_LOCATOR.md` 和受到影响的 reference 条目，提交 worktree 分支。 / Record entry point and result for each historical workflow. Each migration batch records verified behavior, deletion sites, and test evidence. Update the locator and affected reference sections, then commit on the worktree branch. |

把 100 倍与减半作为审查热点和重复实现的目标，根据相同环境下的样本报告具体收益。在候选版测试前测量基线重复运行的波动。对超出波动且可复现的关键路径退步，先定位并修复。来自功能恢复的包体或行数变化逐项记录。调整并发需要定位到可复现的瓶颈。 / Use the 100× and halving goals to investigate measurable hot spots and duplication. Report observed gains under controlled conditions. Measure repeated-run baseline variability before testing the candidate. Investigate and fix reproducible critical-path regressions beyond that variability. Account for bundle or line-count changes attributable to restored behavior. A concurrency change requires a reproduced bottleneck.
