# NSH Panel 终端恢复 / NSH Panel Terminal restoration

## 目标与范围 / Goal and scope

以 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的产品树为交互基准，在 `interfaces/panel/` 恢复 Terminal 的共享左侧框架、终端主体和共享工作区右栏。Terminal 是本批唯一新的右栏接入者。其他 Tab 已有入口继续工作，新增右栏通过共享 Panel 组件提供布局和操作样式。

Use the product tree at `4cc118298a232ae0f442c85806f3aec70f9b0106` as the interaction baseline. Restore the shared left frame, terminal workspace and shared right pane in `interfaces/panel/`. Terminal is the only new right-pane consumer in this batch. Existing entries for other tabs keep working. The new pane uses shared Panel layout and controls.

继续由 Core 持有 Capability、授权、会话、配置和任务事实，由 Terminal Provider 持有原生 PTY 与 VT。共享 NSH Panel 提供桌面和浏览器交互。由实际 Agent、任务及工具状态支撑工作区。旧终端进程识别在基准提交前已归档，它在本批范围之外。参见 [终端运行时边界](../../reference/TERMINAL_RUNTIME.md)、[架构红线](../../reference/REDLINES.md) 和 [NSH 迁移可行性](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md)。

Core remains authoritative for Capabilities, authorization, sessions, config and tasks. The Terminal Provider owns the native PTY and VT. The shared NSH Panel handles desktop and Web interaction. The workspace uses current Agent, task and tool status. Historical terminal-process Agent detection was archived before the baseline and is outside this batch. See the [Terminal runtime boundary](../../reference/TERMINAL_RUNTIME.md), [architecture redlines](../../reference/REDLINES.md) and [NSH migration feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md).

## 方案 / Approaches

| 方案 / Approach | 收益和代价 / Trade-off |
|---|---|
| 已选，终端先接入 / Selected, Terminal first | 共享框架、右栏与内容契约从第一批就可复用，先以 Terminal 验证行为和权限。一个 Tab 的路由和布局需要迁移。 / The shared frame and pane contract are reusable from the first batch. Terminal proves behavior and permissions. One tab's route and layout change. |
| 所有相关 Tab 同批接入 / Migrate all relevant tabs together | 同时统一各 Tab 的工作区入口，涉及聊天上下文、任务路由和各 Tab 的响应式回归。 / Unifies workspace entries in one batch and touches conversation context, task routes and responsive behavior across tabs. |

## 差距与来源 / Gap analysis and sources

| 来源 / Source | 已核对的行为 / Observed behavior | Aleph 设计 / Aleph mapping |
|---|---|---|
| `4cc118298` · `interfaces/webchat/src/components/mode_sidebar.rs`、`nav_menu.rs` | 品牌、主题、折叠和底部模式切换共用。Terminal 的模式内容为空，Settings 独立进入。 / Shared brand, theme, collapse and mode switcher. Terminal has an empty mode-specific section. Settings is a peer entry. | 使用 `Shell` 已有导航与设置入口，Terminal 由 `PanelWorkspace` 和 `PaneFrame` 承载。 / Use the existing `Shell` navigation and settings entry. Mount Terminal in `PanelWorkspace` and `PaneFrame`. |
| `4cc118298` · `interfaces/webchat/src/platform/wide/views/terminal/` | 可横向滚动的会话标签、新建和关闭、键盘与粘贴、服务端屏幕、可配置字体和错误提示。 / Scrollable session tabs, create and close, keyboard and paste, server screen, configurable fonts and visible errors. | 保留 Rust `TerminalModel`，补齐 TSX 的布局、渲染和输入，复用宿主的 KeyEvent、文本输入、剪贴板和测量能力。 / Keep the Rust `TerminalModel`, complete TSX layout, rendering and input with the host's key, text, clipboard and measurement facilities. |
| `4cc118298` · `interfaces/webchat/src/components/right_pane/` | 共享可调宽容器与六个槽位。浏览器和审批可见性随上下文变化。 / Shared resizable container with six slots. Browser and approval visibility follows context. | 复用 Panel 框架和当前模块，在 Terminal 路由提供共享右栏。 / Reuse the Panel frame and current modules in a shared pane mounted on the Terminal route. |
| Noop · `app/ui/page.tsx`、`app/ui/sidebar.tsx`、`app/App.tsx` | 标题和导航行复用同一控件，任务和会话有稳定标识和选中反馈。 / Shared headers and navigation rows, with stable task and conversation IDs and selection feedback. | 统一框架和选中状态。任务控件沿现有 Aleph 路由打开具体工作。 / Share the frame and selection controls. Task controls open work through existing Aleph routes. |
| NSH gallery · `demos/Dock.tsx`、`demos/TerminalDemo.tsx`、`tests/terminal.test.tsx` | 稳定 pane ID、窄窗抽屉、就绪后聚焦、测量尺寸和键盘行为测试。 / Stable pane IDs, a narrow drawer, focus after readiness, measured dimensions and keyboard behavior tests. | 用现役 NSH 组件实现布局和交互。Core 发起 PTY，现有 screen frame 驱动渲染。 / Use current NSH components for layout and interaction. Core starts PTYs and existing screen frames drive rendering. |

工作区布局见 [NSH App Stories](https://nsh.dev/apps/)。Rust/TSX 边界与快照恢复参见 [NSH ADR](../../research/NSH_ADR-001~009.md) 和 [协议](../../research/NSH_PROTOCOL_V1.md)。

See [NSH App Stories](https://nsh.dev/apps/) for workspace layouts. See the [NSH ADRs](../../research/NSH_ADR-001~009.md) and [protocol](../../research/NSH_PROTOCOL_V1.md) for the Rust/TSX boundary and snapshot recovery.

## 布局与操作 / Layout and interactions

```text
宽屏 / Wide
[Panel 导航 / navigation] [Terminal · + · History · 标签 / tabs] [工作区 / Workspace]
                           [错误、连接状态 / errors & connection] [槽位切换 / slots]
                           [终端屏幕或历史 / screen or history]    [当前槽位 / active slot]
```

- 左侧使用共享品牌、主题、折叠和模式切换。终端主体还原可滚动标签、关闭与新建。标题按非空 OSC 标题、shell 名称、会话 ID 的顺序回退。空态、重连和错误均有可读文字。关闭由服务端确认，退出后选中相邻存活会话。 / Use shared branding, theme, collapse and mode switching on the left. Restore scrollable session tabs, close and new. Titles fall back from nonempty OSC title to shell name to session ID. Show readable empty, reconnecting and error states. The server confirms closure. On exit, select a neighboring live session.
- 终端填满剩余高度。键盘和辅助技术可操作标签、按钮、工作区切换与屏幕。宽屏可调整右栏宽度并折叠。窄窗通过共享覆盖层打开工作区，关闭时把焦点交还入口，保持终端选中会话。 / Terminal fills the remaining height. The keyboard and assistive technology can operate tabs, actions, workspace switching and the screen. The wide pane can be resized and collapsed. Compact windows open the workspace in the shared overlay. Closing it restores focus to its opener and preserves Terminal selection.
- 保留现役 History、分页、alternate screen 禁用条件和 IME 提交。核对普通按键、F1–F12、导航键、Ctrl 组合、系统粘贴手势、UTF-8、bracketed paste、全彩/反显/装饰和光标。resize 使用实际内容视口与字体测量，限制请求数量，以当前会话与连接版本提交。 / Preserve current History, pagination, alternate-screen gating and IME commit. Verify ordinary keys, F1–F12, navigation keys, control combinations, platform paste gestures, UTF-8, bracketed paste, colors, inverse and decorations, and the cursor. Report measured content and font dimensions in bounded resize requests scoped to the current connection and session.
- 恢复读取 Core 生效的终端字体和字号。设置复用现有 Capability 管理与授权配置入口，核对启用、scrollback、会话上限、字体、字号和当前版本新增的空闲卸载字段。有授权的用户可以查看和更改相应字段，并得到验证或生效反馈。修改终端字段时保持其他配置原样。 / Restore effective Core font family and size reads. Reuse current Capability management and authorized config surfaces for enablement, scrollback, session limit, font family, size and the current idle-unload field. Authorized users can view and change the applicable fields and receive validation or application feedback. A Terminal update preserves other fields.

## 工作区数据 / Workspace data

| 槽位 / Slot | 初始可见性 / Initial visibility | 接线 / Wiring |
|---|---|---|
| Subagent tree | 默认选中，始终可用 / Selected by default, always available | `Subagents.tsx` 与 `subagent.tree`。任务状态和跳转复用现役团队、任务或会话入口。 / Use `Subagents.tsx` and `subagent.tree`, with existing team, task or conversation routes for task state and navigation. |
| Artifacts | 默认可用 / Available by default | 恢复 Artifacts、Canvas，以及团队会话时的 Deliverables、Tasks。复用 `ConversationFiles`、现役 Canvas 编辑器和团队制品、任务入口。有有效浏览器授权时，使用共用 Browser 内容。 / Restore Artifacts and Canvas, plus Deliverables and Tasks for a team conversation. Reuse `ConversationFiles`, the current Canvas editor and team deliverable and task surfaces. Use the same Browser content when an authorized binding exists. |
| Tray | 可开启，初始收起 / Available to open, collapsed initially | 复用 `WorkspaceTray` 和现有读写操作。 / Reuse `WorkspaceTray` and its existing read/write operations. |
| Capabilities | 获取状态后可见，初始收起 / Available after status lookup, collapsed initially | 复用现有 Capability 状态投影。运行时工具状态来自 Core，通过现有授权入口管理。 / Reuse the current Capability status projection. Core supplies tool state and existing authorized routes handle management. |
| Browser | 有有效绑定才可见 / Available with a valid binding | `native_browser_workspace` 可用且同账户 Desktop IPC 返回有效绑定时，复用 `BrowserWorkspace`。绑定失效时恢复其他可见槽位。 / Reuse `BrowserWorkspace` when the connection advertises `native_browser_workspace` and same-account Desktop IPC reports a valid binding. Fall back to another visible slot when the binding expires. |
| Approvals | 有待审批项才可见 / Available with pending approvals | `createExecutionApprovals` 使用未限定会话的现役查询，展示操作者有权处理的待审批项。即使未选择 Agent 会话也可用。审批项标明归属，操作仍走已有授权。 / Use the existing unscoped `createExecutionApprovals` query for pending items the operator may handle. Keep the slot available without a selected conversation. Identify each item's context and use existing authorization for actions. |

`Shell` 从 `rememberChat` 保存的当前连接导航状态读取最近的 Agent 会话。直接进入 Terminal 且没有会话时，显示空态。切换 PTY 只影响终端。授权撤销、连接更换或会话删除时，立即清除相关内容，并丢弃迟到结果。浏览器用户及 Remote 使用其现有浏览器入口。独立 Browser 槽和 Artifacts 内的 Browser 入口复用相同绑定，任何时刻只有一个操作内容实例。

`Shell` reads the last Agent conversation from the current connection's `rememberChat` intent. Direct Terminal entry without that intent shows an empty state for conversation content. Switching PTYs changes only Terminal. Revocation, connection replacement or conversation deletion invalidates content and stale replies. Web and Remote retain their existing browser entry points. The Browser slot and the entry inside Artifacts share a binding and mount one interactive instance at a time.

槽位选择只接受当前可见的目标，目标消失后回退到第一个已开启槽位。每个活跃内容只保留一套订阅和焦点。Canvas 的草稿、视口和撤销由现役工作区状态维持，切换槽位后仍可继续编辑。左侧折叠、右侧宽度和槽位选择走现有 Panel 偏好机制。历史 `RegistryPane` 对 Capability 和 Approvals 使用默认的空状态，接通其正文与可见性是本批功能增强。

A slot selection is valid while its target is visible. On loss of that target, show the first open slot. Keep one set of subscriptions and one focus owner for active content. Preserve Canvas drafts, viewport and undo through current workspace state so editing can resume after switching slots. Use existing Panel preferences for left collapse, right width and slot selection. The historical `RegistryPane` used empty defaults for Capability and Approvals. Wiring content and visibility for those slots is a functional addition in this batch.

## 迁移与边界 / Delivery and boundaries

1. 先记录现役 NSH 入口的测试结果与可重跑的测量条件。接通右栏可直接使用的模块，补齐授权上下文和共享 UI，再修改 Terminal 视图。确认为同一交互且已迁移所有调用点后，在同批删除重复布局和废弃渲染分支。 / Record current NSH checks and reproducible measurement conditions first. Wire existing modules, authorized context and shared UI before changing the Terminal view. Delete redundant layouts and renderer branches in the same batch after migrating and checking their callers.
2. 继续通过 `PanelSdk` 调用 `pty.*` 并订阅 `pty.screen`、`pty.exit`。`TerminalModel` 保留连接 epoch、选择 revision、订阅覆盖、快照与有界重放。连接或选择变化后忽略迟到结果。离开页面只清理资源。创建必须由 New 操作发起，保留现役显式启动和幂等约定。基准版本的进页自动启动属于本设计明确调整的交互。 / Continue to call `pty.*` through `PanelSdk` and subscribe to `pty.screen` and `pty.exit`. `TerminalModel` retains epoch, selection revision, subscription coverage, snapshots and bounded replay. Ignore stale results after changing connection or selection. Leaving the page releases view resources. New explicitly starts a shell under the current idempotency contract. This proposal changes the baseline's automatic startup on entry.
3. 优先复用现有配置读写。若普通 Terminal 操作者无法在现有授权下读取必要字体设置，只考虑在现有授权 PTY 响应中投影字体和字号的窄字段，并保持旧客户端可解码。所有配置写入按现有策略授权并校验。 / Reuse existing config reads and writes first. If a Terminal operator cannot read the required appearance settings within existing authorization, consider projecting only font family and size in an authorized PTY response while retaining older-client decoding. Authorize and validate config writes through current policy.
4. 槽位的精确 UI 组件复用点、共享 pane 的文件名和最小 API 调整交给实施者。以受影响的调用点和可测试行为决定，不引入额外 VT、PTY manager 或任务状态存储。 / Leave precise component reuse, pane filenames and minimal API adjustments to the builder. Let callers and testable behavior drive those choices. Keep one VT, PTY manager and task state owner.

## 验收与性能 / Acceptance and performance

| 入口 / Entry point | 验收 / Acceptance |
|---|---|
| NSH 组件与类型 / NSH components and types | `just panel-tsx-test` 覆盖主路由、紧凑布局、键盘焦点、槽位选择回退、配置更新结果和连接切换。 / Cover navigation, compact layout, keyboard focus, slot fallback, config update results and connection replacement. |
| Rust 模型与接线 / Rust model and wiring | `cargo test -p aleph-panel-ui --lib`、`cargo test -p alephcore --lib gateway::pty`、`cargo test -p alephcore --lib gateway::capability_terminal_tests`。触及 provider 或共享协议时运行对应 crate 用例。 / Run the Panel model, Gateway PTY and Terminal Capability suites. Run provider or protocol crate tests when touched. |
| 真实 NSH Web 与 Win32 桌面 / Live NSH Web and Win32 desktop | 从本次产物启动可销毁 Gateway 和 provider，扩展 `qa/terminal/nsh_terminal.cjs` 覆盖实际新建、切换、关闭、resize、历史、中文 IME、粘贴、断线恢复、撤销权限、右栏、其他 Tab 回归与进程回收。Windows 通过原生 NSH AppView 使用 Remote，桌面证据单独记录。 / Boot a disposable Gateway and provider from the current build. Extend the live fixture for real create, switch, close, resize, history, Chinese IME, paste, reconnect, revocation, workspace, other-tab regressions and process cleanup. Windows uses the native NSH AppView with a Remote connection. Record desktop evidence separately. |
| 前后对比 / Before and after | 在同一设备、制品配置、窗口尺寸、回放负载和采样方法下，记录打开至首屏、切换、输入至画面和高吞吐时的耗时、分位数、样本数与帧数。以 `git diff --numstat` 及同一组源码的前后统计记录代码量。报告实际倍数及瓶颈，100 倍和减半是优化目标。 / Keep hardware, build profile, viewport, replay and sampling fixed. Measure time to first screen, switching, input to paint, throughput latency, percentiles, sample counts and frames. Record code size with `git diff --numstat` and the same source scope before and after. Report observed ratios and bottlenecks. The 100× and 50% figures are optimization goals. |

每个验证错误先寻找能让错误状态无法表达的设计，再考虑类型或 Lint，随后是可重跑的验证。书面规则用于无法编码的约束，人工核对用于自动化确有缺口的环节。交付时更新 [功能定位 §6.11](../../reference/FEATURE_LOCATOR.md)、[终端运行时](../../reference/TERMINAL_RUNTIME.md) 和 [子系统路由](../../reference/SUBSYSTEM_ROUTING.md) 的现役入口与验证记录。

For each validation failure, first look for a design that makes the invalid state impossible, then a type or lint check, then repeatable verification. Use written rules for constraints that cannot be encoded and manual checks where automation genuinely falls short. Update the active paths and validation evidence in [Feature Locator §6.11](../../reference/FEATURE_LOCATOR.md), [Terminal runtime](../../reference/TERMINAL_RUNTIME.md) and [Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) as part of delivery.
