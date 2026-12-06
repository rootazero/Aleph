# NSH Panel 工作区与界面恢复 / NSH Panel workspace and interface restoration

## 目标 / Intent

回到 `4cc118298a232ae0f442c85806f3aec70f9b0106` 中仍在 `interfaces/webchat` 的 Tauri Panel 代码，找回操作者能一边对话一边处理会话资源的体验。当前 NSH Panel 继续作为共享界面，Rust Core 继续决定应用事实、授权和 Capability 可用性。历史实现用于核对行为、布局和控件，最新 Core 及当前 Platform 契约用于核对能否使用这些能力。

Recover the Tauri Panel workflows present under `interfaces/webchat` at `4cc118298a232ae0f442c85806f3aec70f9b0106`. Operators must be able to work with session resources while conversing. NSH Panel remains the shared interface, with Rust Core authoritative for application data, authorization, and capability availability. The historical code provides the behavior and UI baseline. Current Core and platform contracts determine where those operations are available today.

## 方案 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
| --- | --- |
| **扩展现有共享外壳，用户已选 / Extend the existing shared shell, selected** | 保留当前页签路由、设置导航和宿主接线。在共同的外壳样式上增加右栏，先接 Chat。需验证分栏布局、响应式与焦点行为。 / Preserve existing tab routing, settings navigation, and host wiring. Add a trailing pane in the shared shell style and connect Chat first. Verify split geometry, responsiveness, and focus. |
| NSH `SplitView` 接管外壳 / Drive the shell with NSH `SplitView` | 复用多栏和窄屏导航，需把当前外壳及 Chat 内容与其列导航契约接合，影响范围包括自定义页签和设置。 / Reuse column and compact navigation while adapting the shell and Chat to its column navigation contract, including custom tabs and settings. |

noop 的会话导航、任务界面和窄屏 Reader Sheet，以及 NSH Gallery 的 `SplitView`、`DockArea` 和可调分栏提供交互参照。采用能独立验证的 NSH 原语复用拖动、键盘和焦点。右栏是普通 Panel 内容。ADR-001 和 ADR-007 分别约束共享渲染与 Core 状态恢复。动态社区页签继续走现有 Capability 投影和隔离渲染路径。

Use noop’s conversation navigation, task views, and compact Reader Sheet, and the NSH Gallery `SplitView`, `DockArea`, and resizing primitives as interaction references. Reuse NSH primitives where their drag, keyboard, and focus behavior can be verified. The trailing pane is ordinary Panel content. ADR-001 and ADR-007 govern shared rendering and Core state recovery respectively. Dynamic community tabs retain their Capability projection and isolated rendering path.

- [NSH apps](https://nsh.dev/apps/) · [ADR-001–009](../../research/NSH_ADR-001~009.md) · [Protocol v1](../../research/NSH_PROTOCOL_V1.md) · [NSH migration feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md)

## 共享布局 / Shared layout

宽屏布局把左侧导航、主内容和右工作区作为并排区域。打开工作区时主列继续显示转录、活跃运行和撰写器。布局依据扣除左栏后实际可用的内容宽度切换。窄屏工作区占当前内容区，用户通过可见返回和受支持的 Escape 或系统返回回到原位置。右栏和其他页签使用现有 `panelLook` 的主题、间距、圆角、可见焦点和选中样式。顶级页签可以声明自己的内容和栏位。左栏继续使用当前会话、设置或模块导航，也继续支持当前布局按用户配置显示、隐藏和排序。

Wide layouts place the leading navigation, main content, and trailing workspace side by side. Transcript, live runs, and composer remain visible while the workspace is open. Use the available content width after the leading navigation to select the layout. The compact workspace occupies the content area, with a visible return action and Escape or system back where supported. Return to the prior conversation position. Pane chrome follows the existing `panelLook` theme, spacing, radii, focus, and selection treatment. Top-level tabs can supply their own content and pane roles. Leading panes continue to use the current conversation, settings, or module navigation and respect the existing user-configured visibility and order.

```
宽屏 / Wide
┌──────────┬─────────────────────────┬──────────────────────────┐
│ 会话导航  │ 转录、运行状态、撰写器    │ 工作区页签 · 关闭          │
│ Sessions │ Transcript and composer │ Files · Canvas · Activity │
└──────────┴─────────────────────────┴──────────────────────────┘

窄屏 / Compact
[会话 / Conversation] ⇄ [返回 / Back · 工作区 / Workspace]
```

右栏可拖宽、键盘调宽和重置。保留历史 280 px 最小值作为宽屏起点，按实际空间限制最大宽度并确保主列可用。宽屏目标尺寸、紧凑切换点和焦点细节由实施阶段凭借真实宿主结果确定。尺寸保存走现有偏好或布局持久化契约，优先以可向后兼容的可选字段表示。同一浏览器来源仍可读到有效旧宽度时，可单次应用，随后由新契约读写。拖动期间只更新显示，提交时合并写入。当前开关和已选页签属于呈现状态。

Support pointer and keyboard resize and a reset action. Use the historical 280 px minimum as the wide-layout starting point and clamp using the measured content width while reserving usable room for the transcript. Establish the maximum, compact transition, and focus behavior with real-host measurements. Persist the preferred size through the existing preferences or layout contract as a backward-compatible optional field. Where a valid legacy value is still available on the same browser origin, seed the new setting from it once. Resize locally while dragging and coalesce writes on commit. Open state and the selected view are presentation state.

## 工作区内容 / Workspace content

| 内容 / Surface | 复用和验收 / Reuse and acceptance |
| --- | --- |
| 附件、文件、交付物 / Attachments, files, and deliverables | 将 `ConversationFiles` 接入右栏，复用已有 Core 会话授权、附件收发和预览下载路径。保持草稿选择、移除、发送、文件预览与项目文件入口。团队会话按已有 Core 数据显示任务及交付物。 / Mount `ConversationFiles` in the workspace. Reuse Core session authorization, attachment transfer, preview, and download. Preserve draft selection, removal and submission, file previews, and the project files entry point. In team sessions, render tasks and deliverables from the existing Core data. |
| 白板与画布 / Whiteboards and canvases | 复用 `CanvasLibrary`、`CanvasEditor` 和深链接。保持新建、打开和版本冲突处理，以及已支持的图片、批注与实时更新。切换页签、显隐和宽窄转换保留同一工作区内的选中画布、视口、撤销和未提交编辑。 / Reuse `CanvasLibrary`, `CanvasEditor`, and deep links. Preserve creation, opening, revision conflicts, and supported images, annotations and live updates. Protect canvas selection, viewport, undo, and unsubmitted edits when changing workspace views, visibility, or layout. |
| 内置浏览器 / Built-in browser | 把 `BrowserWorkspace` 接入 Native Local Chat。复用握手能力、Core 分配的标签页、引擎、导航、画面和输入。隐藏后暂停画面与输入，返回时对照 Provider 的真实标签页。 / Mount `BrowserWorkspace` in Native Local Chat. Reuse negotiated availability, Core tab identities, engines, navigation, frames, and input. Pause frame polling and input while hidden, and reconcile Provider tabs on return. |
| Design 原型预览 / Design prototype preview | 只在满足当前会话模式、平台及现有权限条件时呈现。复用风险确认、冻结画面、点选与裁剪，结果进入当前有效的草稿。隐藏、切换会话或权限撤销时释放 Viewer，按需重新获取资源。 / Offer Design preview under the existing session mode, platform, and authorization conditions. Reuse the share decision, frozen frame, element selection, and crop into the current draft. Release the viewer when hidden, on scope changes, or on authorization loss. Reload resources on demand. |
| 任务、代理、工具和审批 / Tasks, agents, tools, and approvals | 复用 Chat 的 Plan、子代理和转录工具状态，以及团队任务、现有审批列表及 Capability 投影。工具标识和详情沿用转录契约。会话或主体变化后清除旧投影，权限由 Core 裁定。原历史 Capability、审批占位用当前真实数据呈现。 / Reuse Chat’s plan, subagent, and transcript tool state, team tasks, the current approval list, and Capability projections. Keep transcript identities and detail contracts for tools. Clear stale projections when the session or principal changes. Core decides permissions. Populate the historical Capability and approval placeholders from current data. |
| 托盘 / Tray | 恢复主动固定、取回到草稿、下载和移除。先核对已有附件存储及引用能否覆盖历史的草稿、会话产物和手选文件。只在现有路径不足时补齐最小的 Core 数据契约，并保持来源权限、主体隔离和非公开存储。 / Restore explicit pinning, reuse in drafts, download, and removal. Check the existing attachment stores and references for the historical sources of draft attachments, conversation artifacts, and manually selected files. Extend the Core contract only for verified gaps, retaining source authorization, principal isolation, and private storage. |

当前会话或授权范围只挂一份各活动组件。会话级文件与 Design 预览按有效会话和连接范围隔离。账户范围的浏览器只在现有设备与连接授权中工作。画布的保留范围沿用当前画布授权，切换主体时销毁。能用现有 snapshot、live event 和 generation 守卫就复用。晚到响应仅在作用域仍有效时应用。支持窄屏返回、历史书签、显隐切换、重新配对和宿主窗口尺寸变化。

Mount a single instance of each active view for its scope. Isolate files and Design preview by authorized session and connection. The account-level browser stays within its existing device and connection authority. Keep canvas state within its existing access scope and discard it on a principal change. Reuse snapshots, live events, and generation guards. Apply late replies only to their still-valid scope. Cover compact back navigation, existing deep links, visibility changes, re-pairing, and host resize.

## 设置与页签核对 / Settings and tab parity

从历史路由及控件实现建立核对表，对照当前 `SETTINGS_GROUPS`、Core 配置字段、原生宿主设置和 Capability 声明。字段级记录入口、读值、修改、保存后读回、禁用条件以及权限。覆盖常规与外观、行为、快捷键、页签布局、会话历史、各类模型提供商、搜索与记忆、频道、扩展、浏览器、执行、策略、安全、工作区和网络。复用当前页面、端点及共用控件，随后补齐确证缺失的行为。历史路由指向的仍受支持功能保留可达入口，随 Capability 或平台变化的行为在核对表列出当前对应契约。对 Chat 之外所有顶级页签同时检查共享外壳和左右栏适配情况。

Inventory the historical routes and controls against current `SETTINGS_GROUPS`, Core config fields, native host settings, and Capability declarations. Record entry, read, edit, saved readback, disabled conditions, and authorization at the field level. Cover general, appearance, behavior, shortcuts, tab layout, session history, providers, search, memory, channels, extensions, browser, execution, policies, security, workspaces, and network. Reuse current pages, endpoints, and controls, and close confirmed gaps. Retain a route to supported historical features and record the current contract for behaviors affected by platform or Capability changes. Check shared chrome and pane integration for every top-level tab outside Chat as well.

## 实施顺序与验证 / Delivery and verification

1. 固定 `97035deee` 的可重放基线及历史核对表。用真实宿主验证宽窄布局、拖动与焦点，并定好共用栏位契约。 / Pin the replayable `97035deee` baseline and historical acceptance inventory. Verify responsive layout, drag, and focus on real hosts, and settle the shared pane contract.
2. 先接入当前组件和书签，再补遗留功能和设置。合并重复按钮、分支和会话状态，并移除被新入口替换且无调用者的代码。 / Wire current components and deep links first. Restore remaining functionality and settings, consolidate duplicate controls and state, and remove unreachable code replaced by the new entry points.
3. 用 NSH 测试和类型检查验证作用域、晚到响应、隐显、宽度与焦点。使用现有 QA 入口，在独立 Core 上重放宽窄 Web、可用的原生桌面和真实 Provider 场景。按环境明确验证覆盖面，尤其是目前需要 macOS `Managed` Sandbox Provider 的 Design 原型启动。 / Use NSH tests and type checking for scope, late replies, visibility, width, and focus. Replay wide and compact Web, available native hosts, and real Provider cases through existing QA on isolated Core. Report measured coverage by environment, including prototype launch where the macOS `Managed` Sandbox Provider is required today.
4. 用同一宿主、样本、预热和操作测量前后结果。只比较两份实现都支持的操作。报告交互延迟 p50 和 p95、工作区请求量、发布包大小与同口径生产代码物理行数。新增工作流分别列出成功率或绝对值。把 100 倍与减半作为可测目标，结果按实测报告。 / Compare supported operations using the same host, workload, warm-up, and samples. Report interaction latency p50 and p95, workspace request volume, package size, and physical production lines under the same counting rules. Report new flows by observed success or absolute measurements. Treat 100× speed and half the code as measurable goals and report the observed results.
5. 每项已复现错误先判断类型与设计是否可消除，再选择成本最低的永久性修复和可重复回归检查。校对 `FEATURE_LOCATOR.md`、`DESKTOP_SHELL.md` 和受影响的 reference 文档。在 `restore/nsh-chat-workspace` 工作树提交。 / For each reproduced failure, prefer eliminating the invalid state through design or types, then use the cheapest durable fix and repeatable regression check. Update `FEATURE_LOCATOR.md`, `DESKTOP_SHELL.md`, and affected reference documents. Commit in the `restore/nsh-chat-workspace` worktree.

- [Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [Architecture redlines](../../reference/REDLINES.md) · [Desktop shell](../../reference/DESKTOP_SHELL.md) · [Design workflow](../../reference/DESIGN_WORKFLOW.md) · [Canvas](../../reference/CANVAS.md)
