# NSH Panel 统一界面与历史工作流恢复 / Unified NSH Panel and historical workflow recovery

设计已确认。工作树 `panel/nsh-design-round-two` 从 `afe3b2f12b` 建立。历史交互以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 为定位基点。现行实现、回放与测量从分支起点复测。[上一轮复核 / Previous review](../../reference/NSH_PANEL_ROUND_TWO.md)

The design is approved. The `panel/nsh-design-round-two` worktree starts at `afe3b2f12b`. Historical behavior is traced to `4cc118298a232ae0f442c85806f3aec70f9b0106`. Replays and measurements use the branch point as the current baseline.

## 目标与边界 / Intent and boundaries

让桌面与 Gateway Web 使用同一套 NSH 工作台，用户能在聊天、设置、项目、团队、Agent、记忆与任务等页完成历史工作流，并从共同的视觉与交互规则辨认当前窗格、输入焦点、返回路径和写入结果。保存过的主题、字体大小、密度、圆角、强调色、材质和语言继续使用现有 Rust 偏好投影。历史 Leptos 作为设计和流程证据。Rust Core 管理数据、授权和写入。可动态使用的能力由 Capability 声明，模块继续随会话和能力的生命周期卸载。

Desktop and Gateway Web share one NSH workbench. People can complete historical workflows across Chat, Settings, Projects, Teams, Agents, Memory, and jobs, using consistent pane, focus, return, and write feedback. The existing Rust projection carries stored appearance preferences. Historical Leptos supplies design and workflow evidence. Rust Core owns data, authorization, and writes. Capability declarations govern dynamic operations, and UI mounts follow their lifecycle.

本阶段沿用 Overview 现有的有作用域活动摘要。持久活动、活动清理和真正的服务重启可在明确数据范围、授权和服务对象后单独交付。

This phase keeps the current scoped Overview activity summary. Persistent activity, activity removal, and a service restart can be delivered separately after their data scope, authorization and service target are specified.

## 差距与映射 / Gaps and mappings

| 参考 / Reference | 当前差距与目标 / Current gap and target |
| --- | --- |
| NSH Gallery 的 `look/button.ts`、`look/surface.tsx`、`look/tabs.tsx` / Gallery controls, density and tabs | `panelLook` 和 `SettingsControls` 已有通用外观，任务和模块详情仍直接组合输入与按钮。共用动作层级、字段和选项状态，通过现行 NSH 原语保留语义、焦点、禁用和忙碌行为。 / Shared basics exist, while editors and detail panes still compose controls locally. Share action hierarchy and states while preserving native control semantics. |
| NSH Gallery 的 `look/workspace.tsx`、`look/overlay.ts`，以及 Tasks 的列表与详情 / Gallery resize and overlays, plus Tasks list and detail | 统一左栏、主内容和详情的标题、分隔线与密度。为现有分栏保留键盘调整并补上可发现的拖拽反馈。桌面保留侧栏，窄屏保留返回路径和滚动位置。 / Align headers, separators and density across panes. Keep keyboard resizing, make resizing discoverable, and preserve the rail, return target and scroll position. |
| Sunrise、Cloud Line、Andromeda、Edge of Light 等十张图 / Ten supplied palettes | 浅色从暖白与淡蓝取得背景层次，深色用墨蓝与低对比边线，亮色集中在当前项、焦点和待处理任务。前景对比度与可选强调色需要同时验证。 / Use warm whites and pale blues for light surfaces, ink blues and restrained dividers for dark surfaces, and reserve brighter color for selection, focus and pending work. Verify foreground contrast across the stored accents. |
| 光学聊天、思考卡和浅水水瓶 / Optical chat, thought cards and shallow-water vial | 现有 `ContextVial`、`ContextSheet`、`ThoughtReader` 和 NSH 弹簧已连线。核对高光、玻璃边缘、实测数值、快速更新与减少动态效果，保证用户能读取未知、零和超额状态。 / The vial, breakdown, reader and native springs are wired. Verify optical detail and actual usage through rapid updates, reduced motion, and unknown, zero and overflow states. |
| `4cc118298` 的项目房间 / Historical project room | 旧项目内有 Chat 子页。现役入口创建或恢复同一 Core 房间后切到 Chat。把内嵌房间作为历史恢复的首条纵切，复用现有会话渲染和受权房间调用。 / The historical room had an inline Chat tab. Today it navigates to Chat with the canonical Core room. Restore that inline surface by sharing the existing conversation renderer and authorized room call. [项目入口 / Project entry](../../../interfaces/panel/modules/Projects.tsx) · [Core 房间 / Core room](../../../src/gateway/handlers/projects.rs) |
| 旧 Overview 活动与服务动作 / Historical Overview activity and service actions | 当前活动只汇总挂载时收到的项目、Cron 和会话唤醒事件。持久活动和清理需先确定可见范围与清理对象。服务重启需有真实的生命周期回执及重连验证，历史 `shutdown` 不具备这些语义。 / The current feed summarizes observed project, Cron and wakeup events while mounted. Persistent activity and removal require an explicit visibility and deletion scope. A restart would need an actual lifecycle receipt and reconnect verification, which the historical `shutdown` call did not supply. [Overview](../../../interfaces/panel/modules/Overview.tsx) |
| 旧 Teams、Memory、Agents 详情 / Historical Teams, Memory and Agents detail | 现有看板、Vault、Agent 文件入口均可复用。首先回放「计划或工作器 → 任务 → 结果或重放」及「节点 → 来源或纠正 → 回读」，再核对 Agent 文件和技能详情回到聊天时的导航及状态。 / Reuse the current board, Vault and Agent file entries. Replay plan or worker through task and result, node through provenance or correction and readback, and navigation from Agent files or skills back to Chat. [Teams](../../../interfaces/panel/modules/Teams.tsx) · [Memory](../../../interfaces/panel/modules/MemoryNebula.tsx) · [Agents](../../../interfaces/panel/modules/Agents.tsx) |

## 方案 / Approaches

**推荐现有控件逐步收敛，再恢复业务纵切。** 扩展现有 `PanelChrome`、`panelLook` 和设置控件，把视觉角色、状态和设备尺寸放到它们已服务的入口。用 Chat、Settings 和 Projects 验证共用路径，再沿历史模块清单迁移其他入口。可以分段回放及提交。

**Recommended approach.** Consolidate the existing control layer first, then restore complete workflows. Extend `PanelChrome`, `panelLook`, and the settings controls in place. Exercise Chat, Settings, and Projects before migrating other entries in the historical inventory. Each slice can be replayed and committed independently.

逐页恢复业务可以更早交付个别功能，重复控件会累积到后续迁移。整体替换 Shell 或引入新的 UI 依赖可以更快改动视觉结构，但会扩大焦点、布局持久化、能力挂载及双宿主验证的范围。现有 NSH 原语已覆盖首批操作。

Restoring workflows page by page could deliver individual actions sooner, with more duplicated controls to reconcile later. Replacing the Shell or adding a UI dependency could change the visual structure quickly and would expand the work around focus, restored layout, module mounts, and both hosts. Existing NSH primitives cover the first set of interactions.

## 实施顺序 / Implementation order

1. 建立可运行的历史对照表与基线。按入口记录历史参考、现役模块、Core 方法、缺口和回放。识别哪个差距需要复用现有能力，哪个涉及新的有作用域契约。 / Record historical and current entries, Core methods, gaps, and replay commands against a runnable baseline. Identify which gaps require an existing capability binding or a new scoped contract.
2. 在现有主题投影上统一标题和正文层级、导航图标、列表行、字段、说明与验证文字、下拉、勾选、开关、确认、取消及保存等动作。不同动作共享准则并保留语义差异。触屏目标以 44 CSS px/pt 为初始验证目标，保留用户设置和键盘顺序。把手保留足够宽的交互区。 / Consolidate typography, icons, list rows, fields, descriptions, validation, selectors, checkboxes, switches, and actions on the current theme projection. Preserve native semantics, preferences and keyboard order. Use 44 CSS px/pt as the initial touch target and check resizing affordances.
3. 用 Chat、Settings 和 Projects 验证窗格及控件。共享桌面与 Web 的外观和交互状态。弹簧限于影响空间定位的变化，验证连续反向、取消和减少动态效果。水瓶继续按 Core 返回容量显示，512,000 用作回放夹具。稳定后沿 Teams、Agents、Memory、Overview 和其余历史入口逐页恢复。 / Validate the shared parts in Chat, Settings, and Projects on both hosts. Apply springs to spatial transitions and exercise reversal, cancellation and reduced motion. The vial uses the capacity from Core, with 512,000 as the replay fixture. Then extend the same controls and workflow coverage to Teams, Agents, Memory, Overview, and the other historical entries.
4. 恢复项目房间前确认子页可通过当前授权执行会话操作。共享一套渲染与会话状态机制，任何一次交互只持有一个有效会话控制器。测试反复切换、快速切换、重连、成员撤销、返回和草稿恢复。需要新增 Core 契约的操作在各自纵切明确列出方法、最小作用域和测试。 / Confirm the inline room can use the current authorization before restoration. Reuse the conversation renderer and state mechanism, with one active controller for the interaction. Replay switching, rapid changes, reconnect, membership revocation, return and draft restoration. Any new Core contract is specified with its smallest scope and tests in its own slice.
5. 移除迁移后可证实没有引用的样式和封装。保留兼容入口，复测桌面与 Web。更新 `FEATURE_LOCATOR.md`、`NSH_PANEL_ROUND_TWO.md` 和受影响的 reference 条目，并在工作分支提交。 / Remove locally replaced styles and wrappers after checking usage. Exercise compatibility paths on both hosts. Update the feature locator, round-two review, and affected reference pages, and commit on the worktree branch.

## 验收 / Acceptance

- `just panel-tsx-test`、桌面和 Web 包、变更契约的 Core 定向测试。外观回放覆盖 1440、1024、768、390 宽度以及中英文、深浅色、玻璃和最大字号。原生验证鼠标与键盘，共享 Panel 的窄屏回放验证触控。 / Run the shared suite, build both hosts, and test changed Core contracts. Replay both languages, light, dark, Glass and the largest font size at 1440, 1024, 768 and 390 widths. Exercise pointer and keyboard on native and touch on the compact shared Panel.
- 回放分别验证焦点返回、确认与取消、窄屏返回、连续改变导航或浮层、滚动锚定、断开重连、Core 回读。动效验证空闲停帧和减少动态效果。截图保留实际控件和错误状态作为证据。 / Check focus return, confirmation and cancellation, compact back navigation, repeated panel changes, scroll anchoring, reconnect, and Core readback. Verify that animation idles and respects reduced motion. Capture real controls and error states in screenshots.
- 用固定 Core 与 100、1,000 会话夹具比较启动、切到 Chat、筛选 p50/p95 和超时数。记录包字节和同口径的受版本控制源码行数。启动比较按交替顺序复跑，区分宿主与驱动计时。对能定位的帧问题记录刷新间隔和空闲更新。100 倍与减半是愿景，报告写实际变化及样本条件。 [现有基准入口 / Benchmark entry points](../../../qa/nsh_prefs/README.md)
- Compare startup, switching to Chat, and filtering p50/p95 and timeouts with a pinned Core and 100- and 1,000-session fixtures. Record package bytes and tracked source lines using one definition. Alternate run order and distinguish host timing from automation timing. Measure frame intervals and idle updates for reproducible animation issues. Report observed changes and conditions for the performance and code-size goals.
