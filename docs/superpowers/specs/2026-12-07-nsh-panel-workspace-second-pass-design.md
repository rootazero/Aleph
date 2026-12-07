# NSH Panel 第二轮恢复设计 / NSH Panel second-pass restoration

## 目标和基线 / Goal and baselines

恢复 `4cc118298a232ae0f442c85806f3aec70f9b0106` 中仍适用的 Panel 行为，以及第二轮要求的 NSH 集成。优先让普通会话、团队会话和项目内联会话中的右侧工作区容易发现、开合可靠、内容可操作。随后逐 Tab 和逐设置页核对现行入口、控件、保存和读回，并补齐有证据的缺口。当前对照基线为 `47ebd4f1b259a9f3a6bf18bea19baf4982ff0825`。上一轮验收作为导航索引，其数值和平台覆盖仅代表当时的检出。 / Restore applicable historical behaviors and the requested NSH integrations. Start with discoverable, reliable workspace access in direct, team, and inline project conversations. Then audit each current tab and settings page for entry points, controls, persistence, and readback, and fix confirmed gaps. Use the current baseline for before/after comparison and the previous receipt as an index. [上一轮 / Previous receipt](../runs/2026-12-06-nsh-chat-workspace.md)

## 方案 / Approaches

- **已选定，共享外框优先 / Selected, shared chrome first.** 复用 `WorkspacePane`、`PaneFrame`、`PanelAction`、`PanelTabs` 及共享导航行。Chat、Team 和 Terminal 使用相同的交互样式，各自持有适合其业务的视图选择和生命周期。这样可在原生入口逐项验收。 / Reuse the shared pane, frame, actions, tabs, and navigation rows. Chat, Team, and Terminal share interaction patterns while their modules own selection and lifecycle. Each native entry point can be verified independently.
- **跨 Tab 集中状态 / Centralized cross-tab state.** 先把 Chat、Team、Terminal 的选择、开合与挂载迁入同一个状态模型。这使通用转移规则集中，但会在恢复入口前同时改变多个已连通的工作区。 / A common state model would centralize transitions and require changing several live workspaces before restoring the missing controls.

## Chat 操作 / Chat interactions

- 顶栏始终提供一个可发现、可键盘操作的右栏按钮，在当前路由支持右栏时可用，有本地化名称和展开状态。宽窗并排，窄窗打开同一工作区并提供返回。保留 Escape、键盘和拖动调宽、现有宽度偏好及显式复位，核实旧版双击复位能否通过现有 NSH 手势表达。 / Provide one discoverable and keyboard-accessible header control wherever the conversation route offers a workspace. It exposes a localized name and expanded state. Use a split view on wide windows and the same workspace with Back in compact windows. Preserve Escape, keyboard and pointer resizing, current width preferences, and reset. Check whether the existing NSH gesture support can also restore double-click reset.
- 将开合与所选视图分开。收起后，同一会话重新展开恢复上次仍可用的视图。第一次打开优先显示会话文件，缺少该入口时依当前会话可用项回退；团队使用其任务或交付物。显式入口可直接打开对应视图。进入另一会话、项目或连接时，重新评估可用项并清除旧作用域的短期状态。现有设备偏好继续保存宽度。 / Track visibility independently of selection. Reopening restores the last available view in the current conversation. Prefer conversation files on first open, fall back to eligible views, and use team tasks or deliverables for teams. Explicit entry points select their own view. Re-evaluate availability and clear transient state when the conversation, project, or connection changes. Keep width in the existing device preferences.
- 收起、返回和 Escape 复用一个关闭路径。焦点回到实际触发器，触发器消失时回到当前会话合适的标题栏控制或撰写器。能力撤销、切换主机、窄窗重排或异步响应完成后，隐藏或失效的视图不会获得焦点。 / Collapse, Back, and Escape use one close path. Restore focus to the real trigger, then the current header control or composer if needed. Hidden and ineligible views cannot receive focus after grant changes, host switches, resize, or asynchronous completion.
- 恢复折叠时新制品提示及 Canvas 运行内手动收起规则。用当前 Core 已授权且能确定会话或运行归属的事件；历史回放、重复事件以及其他会话不会增加计数或打开视图。如果现行契约缺少可靠上下文，记录阻塞，并在既有授权路径补齐所需字段后验证。 / Restore the collapsed new-artifact indicator and the historical same-run Canvas dismissal rule. Use authorized Core events with verified conversation or run identity. History replay, duplicates, and unrelated conversations cannot increment the count or open a view. If the current contract lacks the required context, record the gap and verify any added field over the existing authorization path.

## 连线和生命周期 / Integration and lifecycle

| 功能 / Feature | 现有入口和恢复验收 / Existing entry point and acceptance |
| --- | --- |
| 附件、文件、托盘 / Attachments, files, tray | 复用撰写器草稿、`ConversationFiles` 和 `WorkspaceTray`。从原生选择器添加附件、预览并发送，验证固定、重新用于草稿和逐字节下载。会话切换、读写失败和权限撤销应保持草稿与目标匹配。 / Reuse drafts, `ConversationFiles`, and `WorkspaceTray`. Exercise native file picking, preview, sending, pinning, reuse, and byte-identical download. Keep drafts and targets scoped through failures, grant changes, and session switches. |
| 内置浏览器 / Built-in browser | 复用 `BrowserWorkspace` 与现行浏览器协议。验证选中标签、画面、输入、关开后恢复可用标签，以及重新连接或关闭标签后的自然回退。仅在协议协商和会话允许时提供入口。 / Reuse `BrowserWorkspace` and its negotiated transport. Verify selected tab, frames, input, reopening, and fallback after reconnect or tab closure. Offer the view where the session and negotiated protocol allow it. |
| Design 预览 / Design preview | 延用 `DesignPreview` 的会话和资源版本校验。通过真实原型验证预览、选择元素、冻结截图、形成草稿并发送。关闭或更换会话后，过期截图回调不得写入编辑器。 / Reuse `DesignPreview` session and resource revision checks. Verify live prototype preview, selection, frame capture, draft creation, and send. A stale capture must never write into the composer after close or session change. |
| 白板 / Canvas | 复用 `CanvasLibrary`、`CanvasEditor` 和 Core Canvas RPC。验证目录、深链接、编辑保存以及切换视图后返回。仅在当前作用域内保留白板临时编辑状态，切换权限或连接后释放受保护资源。 / Reuse the library, editor, and Core Canvas RPC. Verify listing, deep links, edits, and returning to the same editor after switching views. Retain editor state within its eligible scope and release resources when that scope ends. |
| 团队、任务与工具状态 / Teams, tasks, and tool activity | 复用团队交付物、任务、活动及审批视图，保持现有请求、可见性和会话跳转。共用右栏外框与控件，按各页面已有数据模型连接。 / Reuse deliverables, tasks, activity, and approvals. Preserve their request, visibility, and navigation behavior through the shared pane and controls. |

## 框架、设置与边界 / Shell, settings, and boundaries

审查旧路由、现行 Tab 和设置分组，记录每项是已恢复、待补齐，还是已经由现行产品流程接替。设置页应有一致的导航、表单反馈和保存读回，左右栏沿用共享框架。以现有专用宿主验收社区 Tab，保持独立扩展契约。 / Cross-check historical routes, live tabs, and settings groups. Record restored items, gaps, and workflows superseded by current product behavior. Use consistent navigation, form feedback, and save/readback within the shared frame. Verify community tabs through their existing extension host and contract.

Rust Core 保持应用状态与授权的唯一权威。桌面宿主通过真实 Desktop IPC 接入，共享 NSH TSX 承载界面。工作区布局及焦点属于本地呈现。浏览器自身继续使用现行集成。新增可动态调用的能力需走 Capability 契约。 / Rust Core owns application state and authorization. The desktop host uses real Desktop IPC and shared NSH TSX supplies the UI. Workspace geometry and focus are local presentation. The embedded browser uses its current integration. Any new dynamically composable operation goes through Capability. [桌面架构 / Desktop architecture](../../reference/DESKTOP_SHELL.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [NSH 协议 / NSH protocol](../../research/NSH_PROTOCOL_V1.md)

## 验收与提交 / Verification and commits

1. 固定基线和测试夹具。先通过原生布局或 headless 测试捕获可复现的开合、焦点、会话隔离、能力变化和旧偏好兼容问题。 / Freeze the baseline and fixtures. Capture reproducible regressions in layout, focus, session isolation, grant changes, and older preferences through native or headless tests.
2. 验证现有功能完整链路。桌面使用真实 NSH 与 Desktop IPC，另用配对 Web Gateway 验证共享界面和窄窗。记录平台、命令和具体功能，区分模拟和真实后端。 / Verify real desktop flows through NSH and Desktop IPC, and test shared UI and compact layout over the paired Web Gateway. Record each platform, command, and workflow, and identify fixtures and real backends.
3. 用同一主机、Core、数据、窗口和驱动，对比可复现的列表、预览、开合及请求次数。报告样本、p50/p95、产物体积和同口径生产代码行数。缺少可比旧入口的功能单列验收实测。出现回归时找出瓶颈并增加可自动复现的检查。 / Measure equivalent file, preview, and toggle operations with the same host, Core, data, viewport, and driver. Record samples, p50/p95, RPC counts, package bytes, and production lines with a consistent definition. Report real acceptance results separately where the baseline lacks the entry point. Trace regressions and add an automated check where practical.
4. 更新 `FEATURE_LOCATOR.md` 和相关 reference 导航，引用验收回执。删除新路径已替代且确认无调用的旧逻辑，按可验证的提交单元收口到 `restore/nsh-panel-workspace`。 / Update `FEATURE_LOCATOR.md` and related reference navigation with receipt links. Remove superseded logic confirmed to have no callers. Keep verified commits in `restore/nsh-panel-workspace`.
