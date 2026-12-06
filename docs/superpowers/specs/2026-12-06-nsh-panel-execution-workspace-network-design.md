# NSH Panel 执行、工作区与网络设置 / Execution, workspace, and network settings

2026-12-06 · 历史基准 / Historical reference `4cc118298` · 实施基准 / Implementation base `67030cb137`

## 目标 / Intent

在共享 NSH Panel 中恢复桌面用户曾经能看到和操作的执行、工作区、网络与集群设置。以 Capability 重构之前的 `4cc118298` 为历史基准，以当前 NSH 路由、Rust Core 状态和授权、Capability 启停及调用契约为实施基础。会话、任务、工具和设置在共用外壳中获得一致的导航、面板、间距与焦点行为。三个目标页保持 Desktop 与 Web 共用 TSX。

Restore the execution, workspace, network, and cluster settings users could see and operate in the desktop Panel. Use the pre-Capability revision `4cc118298` for historical behavior. Build on the current NSH routes, Rust Core state and authorization, and Capability activation and invocation contracts. Apply shared navigation, pane styling, spacing, and focus behavior across conversations, tasks, tools, and Settings. The three pages use the same TSX on Desktop and Web.

本轮迁移的页面为 Execution、Workspaces 和 Network & Cluster。其他 Tab 参与共用外壳核对与回归。通过其现有入口复用需要调整的公共组件，保留各 Tab 已有的内容与交互。各自的业务视图继续定义自己的状态和操作。避免为三个表单扩张全局状态、添加持续轮询、复制权限表或将本地表单操作注册为公共 Capability。跨客户端动态发现与调用继续走现有 Capability 契约。

The page migration covers Execution, Workspaces, and Network & Cluster. Audit and regression-test the other tabs through the same shell. Route shared component changes through their existing entry points and preserve their content and interactions. Domain views continue to manage their own presentation state and operations. Keep the three forms free of global state expansion, continuous polling, duplicate permission tables, and public Capabilities for local form actions. Existing Capability contracts continue to handle discovery and invocation across clients.

## 对照及方案 / Comparison and approaches

| 范围 / Area | 历史行为 / Historical behavior | 当前覆盖与缺口 / Current coverage and gaps |
|---|---|---|
| 侧栏 / Sidebar | Advanced 有 Execution、Workspaces，Services & Cluster 有 Network & Cluster。 / Advanced includes Execution and Workspaces. Services & Cluster contains Network & Cluster. | 三条现有路由均可达，网络分组和页面名称已经简化。 / All three routes are reachable. The Network group and page have shorter names. |
| 执行 / Execution | 进页读取，两个数值字段，显示可读时长。 / Load on entry, two numeric fields, and a readable duration. | 两个字段与两个 RPC 齐全，支持字段级保存和回读，读取需手动触发。 / Both fields and both RPCs exist. Field-level writes and readback work. Initial loading requires an extra action. |
| 工作区 / Workspaces | 宽窗名录与详情，连接后读取，`workspace.changed` 刷新，以及创建、编辑、归档、恢复。 / Wide-window roster and detail, connected reads, `workspace.changed` refresh, create, edit, archive, and restore. | 六个 RPC 齐全，保留筛选与归档确认。缺少实时刷新和部分详情及字段提示。 / All six RPCs exist, with filtering and archive confirmation. Live refresh and some metadata and field guidance are missing. |
| 网络 / Network | 服务连接与集群管理分节，节点上下线刷新，节点登记后给出接入命令。 / Separate service connection and cluster groups, live node refresh, and a join command after enrollment. | 三个集群 RPC 齐全，支持重连和确认注销。紧凑布局隐藏集群，首次列表读取需手动触发，缺少接入说明。 / All three cluster RPCs exist, with reconnect and confirmed deregistration. Compact layout hides the cluster. Initial loading requires an extra action and enrollment lacks join instructions. |
| 布局 / Layout | noop 采用设置分组及行，NSH Tasks 将名录与详情关联到共享选择。 / noop uses grouped preference rows. NSH Tasks connects list and detail through shared selection. | Aleph 已有 `PaneFrame`、`NavigationRow`、`SettingsGroup`、`SettingsRow` 与共用表单控件。 / Aleph already provides `PaneFrame`, `NavigationRow`, `SettingsGroup`, `SettingsRow`, and shared form controls. |

经用户选定，沿用共享外壳，按页面恢复。先核对各 Tab 和左右栏复用现有组件的情况，在公共入口上解决边框、间距、导航行和紧凑布局的一致性，再恢复三个设置页。各业务页面独立保留其状态与契约。这个方案使回归范围能按页面验证，并保留共同的视觉与导航规则。

The user chose to restore the pages within the shared shell. Audit the existing components used by each tab and its left and right panes. Address consistency in borders, spacing, navigation rows, and compact layout at the shared entry points, then restore the three pages. Each business view retains its state and contracts. This keeps regressions verifiable by route while sharing visual and navigation rules.

另一个方案先统一各 Tab 的左右栏插槽与紧凑布局生命周期，再迁移设置页。它能一次收敛布局分支，也会使会话、任务和工具的导航、焦点恢复与窄窗行为同时进入迁移范围。旧 Leptos 页面用作控件和操作流程的对照。NSH 以现有运行时及 typed SDK 表达这些交互。

The other approach would first unify left and right pane slots and compact layout lifecycles for every tab, then migrate Settings. It can consolidate layout branches in one pass and also puts conversation, task, and tool navigation, focus restoration, and compact behavior into the migration. The old Leptos pages serve as a reference for controls and workflows. NSH expresses those interactions through the existing runtime and typed SDK.

源码基准 / Source references: [历史侧栏 / Historical sidebar](https://github.com/rootazero/Aleph/blob/4cc118298/interfaces/webchat/src/components/settings_sidebar.rs#L213-L225) · [历史执行 / Historical execution](https://github.com/rootazero/Aleph/blob/4cc118298/interfaces/webchat/src/platform/wide/views/settings/execution.rs) · [历史工作区 / Historical workspaces](https://github.com/rootazero/Aleph/blob/4cc118298/interfaces/webchat/src/platform/wide/views/settings/workspaces.rs) · [历史网络 / Historical network](https://github.com/rootazero/Aleph/tree/4cc118298/interfaces/webchat/src/platform/wide/views/settings/network) · [当前设置 / Current Settings](../../../interfaces/panel/shell/Settings.tsx) · [共用外壳 / Shared chrome](../../../interfaces/panel/shell/PanelChrome.tsx) · [共用设置控件 / Shared settings controls](../../../interfaces/panel/shell/SettingsControls.tsx)

参考取舍 / Reference choices: noop `74a2b351216e` 的 `app/ui/settings.tsx` 提供分组和行模式。NSH `575f6d8043a8` 的 `examples/tasks/pages/TaskList.tsx` 与 `examples/tasks/pages/TaskDetail.tsx` 提供名录与详情模式。Deskfolk 的任务与结果、Disktree 的逐层浏览补充了窄窗呈现的参考。/ noop `74a2b351216e` provides preference groups and rows in `app/ui/settings.tsx`. NSH `575f6d8043a8` provides a roster and detail pattern in its Tasks example. Deskfolk task and result views and Disktree hierarchy views inform compact navigation. [Deskfolk](https://nsh.dev/apps/deskfolk/) · [Disktree](https://nsh.dev/apps/disktree/)

## 布局与导航 / Layout and navigation

- 设置侧栏在 Advanced 中保留 Execution、Workspaces，恢复 Services & Cluster 分组和 Network & Cluster 标题。原有路由、书签、后退行为和其他分组继续工作。新的或改动的标签沿用 Panel 中英文语言设置。 / Keep Execution and Workspaces under Advanced. Restore the Services & Cluster group and Network & Cluster title. Existing routes, bookmarks, Back behavior, and other groups continue to work. New and revised labels follow the Panel language setting.
- 宽窗设置页用现有设置侧栏和内容区。工作区内容区内，名录与选中工作区详情并排，详情可编辑。紧凑宽度沿用现有断点，选择一行进入详情，通过返回控件回到名录。窗口跨断点时保留选中项和草稿。网络的两节在宽窄布局均可到达。 / Use the current Settings sidebar and content area in wide windows. Within Workspaces, show the roster beside the selected editable detail. At the existing compact breakpoint, a row opens detail and a Back control returns to the roster. Keep selection and drafts across the breakpoint. Both Network groups are reachable at every supported width.
- 从 `Shell`、`ChatSidebar`、`SettingsSidebar`、`Sidebar`、`MoreDrawer` 与 `panelLook` 核对现有 Tab 外壳及左右栏。使用 `PaneFrame` 和 `NavigationRow` 承接已共用的视觉和导航行为，设置页使用 `SettingsControls` 形成一致的分组、输入与动作层级。只在确有共同语义的调用点收敛重复写法。 / Audit existing tab shells and side panes through `Shell`, `ChatSidebar`, `SettingsSidebar`, `Sidebar`, `MoreDrawer`, and `panelLook`. Use `PaneFrame` and `NavigationRow` for shared pane and navigation behavior. Use `SettingsControls` for consistent settings groups, fields, and actions. Consolidate duplicates at call sites that already share semantics.

## 页面行为 / Page behavior

### 执行 / Execution

连接就绪且页面可见时读取 `execution_config.get`，表单以 Core 回包填充。保留超时、迭代上限和 Capability 启停。按当前 Core 约束接受整数，超时为 60 至 604800 秒，迭代为 5 至 10000。有效超时显示按本地化单位换算的时长。沿用当前的 `execution_config.update` 字段级变更和回读。只有已确认的保存展示成功，重启状态使用 Core 的 `reload_impact`。未修改时不发送更新。读取失败时可重试，写入后结果无法确认时提示回读，输入错误留在字段旁。

Read `execution_config.get` when this page is visible and the connection is ready. Populate the form from Core. Keep timeout, iteration limit, and Capability activation. Accept integers within the current Core ranges of 60–604800 seconds and 5–10000 iterations. Show a localized readable duration for valid timeouts. Keep the current field-level `execution_config.update` and readback. Report success after confirmation, with restart impact from Core's `reload_impact`. An unchanged draft issues no update. Failed reads can be retried, unconfirmed writes prompt a readback, and input errors stay next to the associated fields.

### 工作区 / Workspaces

连接就绪时读取名录，保留手动刷新、显示已归档、加载、空态与失败反馈。新建显示 ID、名称、描述和图标，空名称沿用现有按 ID 回退的行为。详情展示 ID、名称、描述、图标、profile、创建时间、最近活动和归档状态。编辑只提交变化字段，保留当前清空描述和图标的能力。已归档条目可查阅和恢复，归档前确认，已归档 ID 继续由 Core 保留。

Read the roster when connected. Keep manual refresh, archived filtering, loading, empty, and failure feedback. Creation shows ID, name, description, and icon. An empty name follows the existing fallback to ID. Detail shows ID, name, description, icon, profile, creation time, recent activity, and archive state. Edit only changed fields and keep the current ability to clear description or icon. Archived items remain readable and restorable. Confirm before archiving. Core continues to reserve archived IDs.

`workspace.changed` 刷新名录。受影响的详情即使正在编辑，也从 Core 回读状态，保留草稿和载入草稿时的字段值。不同字段的外部改动直接合入当前视图。同一字段在两边被改成不同值时，并列显示当前值和草稿，提供采用当前值或确认覆盖两个动作。外部归档后保留草稿供核对，禁用保存并按 Core 状态提供恢复。筛选隐藏所选条目时，保留详情直到用户切换或返回。新建、更新、归档和恢复以现有回包或回读为准。未知写入结果先刷新确认。

`workspace.changed` refreshes the roster. Reread affected detail from Core even during editing, keeping the draft and the field values from when it was loaded. Merge external changes to different fields. When both clients changed a field to different values, show the current value beside the draft with actions to use the current value or confirm overwriting it. Preserve the draft for review after an external archive, disable save, and offer restoration according to Core state. A filter that hides the selected row keeps its detail until the user switches or returns. Reconcile create, update, archive, and restore using the existing reply or readback. Refresh to resolve an indeterminate write outcome.

设计决策 / Design decision — 冲突提示基于已回读的 Core 状态。保存继续使用当前字段级 `workspace.update`，并发写入遵循现有 Core 契约。验收覆盖各改不同字段、同字段冲突和外部归档。 / Conflict prompts use confirmed Core state. Save continues to use the current field-level `workspace.update`, with concurrent writes following its existing Core contract. Verify disjoint edits, same-field conflicts, and external archiving.

### 网络与集群 / Network and cluster

服务连接区显示实时连接状态、本地或远程类型、脱敏端点和现有重连动作。Desktop IPC 标识为本地，网络端点按 loopback 或远程目标标识。继续通过原生菜单和连接表单切换 Desktop 目标。集群区在页面进入且连接就绪时读取 `environments.list`，订阅 Core 转发的 `node.connected` 和 `node.disconnected`。支持手动刷新。对读取被拒绝的连接展示 Core 的错误，清除以前的节点数据并收起动作。列表展示名称、ID、在线状态、可用版本、标签、在线命令和离线时间。时间缺失时显示从未连接，未来值按刚刚处理。

Service Connection shows live state, local or remote type, a redacted endpoint, and the existing reconnect action. Label Desktop IPC as local. Distinguish loopback from remote network targets. The native menu and connection form continue to switch Desktop targets. Cluster loads `environments.list` on entry when connected and responds to Core-forwarded `node.connected` and `node.disconnected` topics. Manual refresh remains available. For a denied read, show the Core error, clear previously displayed nodes, and hide actions. Rows show name, ID, online state, available version, tags, online commands, and offline time. A missing timestamp displays Never connected. A future value displays Just now.

登记后显示新建或复用的状态、节点 ID 和标签说明。按节点 ID 从 Core 名录回读实际登记名称，再用它生成接入命令。CLI 会在 `--center` 后追加 `/ws`。只有 Desktop 已连接的非 loopback、明确使用旧 `/ws` 的远程目标才预填中心基址，保留 TLS 和路径前缀。Web 的 `/v1/ws`、Desktop IPC、loopback 和无法判断的端点使用空白中心地址字段，提示填写工作节点可达的 `ws` 或 `wss` 基址。地址始终可编辑，输入有效且节点名称已确认时才提供复制。地址或命令中不包含身份材料、查询参数、片段或本地套接字路径。沿用确认注销、幂等键和未知结果先刷新的规则。

After enrollment, show whether the registration was created or reused, its ID, and tag guidance. Read the registered name from Core's roster by node ID and use it in the join command. The CLI appends `/ws` to `--center`. Prefill the base only for a connected Desktop remote target that explicitly uses the legacy `/ws` path and is outside loopback, preserving TLS and the route prefix. Web `/v1/ws`, Desktop IPC, loopback, and ambiguous endpoints start with an empty center field that asks for a `ws` or `wss` base reachable from the worker. The address stays editable. Enable copying once the input is valid and the registered name is confirmed. Exclude credentials, query parameters, fragments, and Unix socket paths. Keep deregistration confirmation, idempotency keys, and refresh before retrying an indeterminate outcome.

设计决策 / Design decisions — 以操作员确认的地址作为节点侧入口。命令区提供 POSIX shell 与 PowerShell 两种格式，默认 POSIX，按所选 Shell 引用参数。桌面与 Web 验证用同一组包含空格、引号和 Unicode 的合法名称，检查输出还原到同一组 CLI 参数。真实接入使用夹具已知可达的中心路由。 / Use the operator-confirmed address as the node-facing endpoint. Offer POSIX shell and PowerShell formats with POSIX as the default, quoting arguments for the selected shell. Use the same accepted names containing spaces, quotes, and Unicode in Desktop and Web checks, verify that both formats reconstruct the same CLI arguments, and join a real test node through the fixture's reachable center route. [Web 宿主 / Web host](../../../interfaces/panel/web/host.js) · [节点 CLI / Node CLI](../../../src/bin/aleph-server/commands/node.rs)

## 数据边界与实现顺序 / Data boundaries and implementation order

1. 先通过 [Panel SDK](../../../interfaces/panel/shell/sdk.ts) 和 [Desktop Host](../../../desktop/nsh-shell/src/panel_host.rs) 验证路由、连接代次与事件投递。共享 rust 协议、RPC 入口、授权和 Capability 页面保持现行语义。若宿主遗漏已授权的事件，修复其既有转发路径。新 RPC 或授权规则有必要时回到设计确认。 / Verify routes, connection generations, and event delivery through the Panel SDK and Desktop Host first. Preserve the semantics of the shared Rust protocol, RPC entry points, authorization, and Capability views. If a host omits an authorized event, fix its existing forwarding path. Revisit the design if a new RPC or permission rule becomes necessary.
2. 复用已存在的设置分组、行和控件，补上宽窄布局需要的共用部分。按 Execution、Workspaces、Network & Cluster 依次形成可单独验证的切片，功能穿过 UI、SDK、宿主、Core 与回读。移除被替代的执行展开状态、紧凑时隐藏集群的分支，以及由共享组件覆盖的重复渲染。 / Reuse the existing settings groups, rows, and controls, extending the shared pieces needed for wide and compact layout. Build separately verifiable slices in Execution, Workspaces, then Network & Cluster, with interactions through UI, SDK, host, Core, and readback. Remove the superseded Execution expansion state, the rule that hides Cluster in compact layout, and rendering duplicated by shared components.
3. 事件只使已挂载且当前连接的页面数据失效。读取同一列表时维持一个进行中的请求，合并其间的刷新通知并在结束后补一次，丢弃旧连接、旧筛选和旧选择的响应。路由离开时回收订阅。`connection.stale` 或重新连接触发快照重读。用现有 SDK 的作用域与清理语义，只有存在共同调用点且能消除重复状态时才提取状态逻辑。 / Events invalidate only a mounted page on the current connection. Keep one read in flight for a given list and coalesce intervening invalidations into a follow-up. Discard responses from stale connections, filters, or selections. Dispose subscriptions on exit. A stale or replaced connection triggers a fresh snapshot. Use current SDK scope and disposal semantics. Extract shared state logic where common callers remove duplicate state handling.
4. 校对 [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md)、[Desktop Shell](../../reference/DESKTOP_SHELL.md) 和 [Cluster](../../reference/CLUSTER.md) 的相关段落，记录实际页面入口、作用域、事件和验收命令。 / Reconcile the relevant sections of FEATURE_LOCATOR, Desktop Shell, and Cluster with the actual page entry points, scopes, events, and verification commands.

架构依据 / Architecture references: [子系统路由 / Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [架构红线 / Redlines](../../reference/REDLINES.md) · [NSH ADR 001–009](../../research/) · [NSH Protocol V1](../../research/NSH_PROTOCOL_V1.md) · [Panel WASM 替换可行性 / Panel WASM replacement feasibility](../../research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md)

## 验收与度量 / Verification and measurement

| 检查层 / Layer | 验收证据 / Acceptance evidence |
|---|---|
| Panel 运行时 / Panel runtime | `just panel-tsx-test`。基线为 NSH 356 项通过与 Web 宿主 52 项通过。复用现有测试，针对宽窄切换、乱序回包、实时刷新保留草稿、拒绝与重连、入群参数补齐回归保护。 / Baseline is 356 NSH and 52 Web host tests passing. Reuse current tests and cover layout transitions, out-of-order replies, draft preservation on live refresh, denial and reconnect, and enrollment arguments. |
| 原生桌面 / Native Desktop | 使用真实 NSH Shell 和 Gateway Desktop IPC，复用 [桌面 QA / Desktop QA](../../../qa/nsh_s2_shell/README.md) 的 `run.py --execution-settings` 并覆盖两个其余页面的宽窄窗口、真实回读和集群动作。工作区以第二客户端变更触发事件，网络以测试节点上下线触发事件。执行改动要在 Core 按字段回读，并检查夹具 TOML。 / Use a real NSH Shell and Gateway Desktop IPC. Reuse `run.py --execution-settings` and exercise wide and compact layout, real readback, and cluster actions for the other two pages. Produce workspace events from a second client and cluster events from a test node. Check execution changes through field-by-field Core readback and the fixture TOML. |
| 已认证 Web / Authenticated Web | 使用真实 Gateway 的 TLS 夹具，分别运行 `tls_query_handoff.py --network-settings` 与 `--workspace-settings`。验证路由、按钮、节点登记与注销、工作区各状态、非管理员拒绝，检查 Gateway 回读。可比的 UI 截图使用相同语言、主题和视口。 / Run the real Gateway TLS fixture separately with `tls_query_handoff.py --network-settings` and `--workspace-settings`. Verify routes, actions, enrollment and deregistration, workspace states, non-admin denial, and Gateway readback. Compare screenshots at the same language, theme, and viewport. |
| 可比度量 / Comparable measurement | 以 `67030cb137` 与实施提交为前后两列，在相同机器、构建模式、路由、视口与夹具下记录路由到首份 Core 数据、手动或事件到渲染、RPC 次数及空闲请求。只比较两版共同支持的动作，恢复的交互单列。预热后报告样本数、中位数、p95 和原始记录位置。 / Use `67030cb137` and the implementation revision. Keep machine, build mode, route, viewport, and fixture constant. Measure route to first Core-backed display, manual or event to rendered update, RPC counts, and idle requests. Compare overlapping actions and report restored actions separately. After warm-up, report sample count, median, p95, and raw evidence location. |
| 代码范围 / Code count | 基线有 3/3 路由、11/11 业务 RPC 和 0/2 组实时订阅。三个目标 TSX 共 446 行。用同一文件清单和 `wc -l` 对照目标页；共享改动与净增删分列，不能通过移动代码记为减少。100 倍与减半是愿景，交付填写复现实测。 / Baseline has 3/3 routes, 11/11 business RPCs, and 0/2 live subscription groups. The three target TSX files total 446 lines. Use the same file list and `wc -l` for both revisions, reporting shared changes and net lines separately. Moving code does not count as deletion. Report reproducible measurements for the 100× speed and half-code goals. |

遇到错误时先评估现有类型或状态建模是否能让该错误无法发生，然后选择可自动运行的最小永久修复。优先使用实际复现与回归实验，只有自动保障不够时才升级到书面规则或人工审阅。工作全程在 `.worktrees/nsh-panel-execution-workspace-network` 的独立分支完成。

For failures, first assess whether the existing types or state model can prevent recurrence, then choose the smallest permanent check that can run automatically. Prefer actual reproduction and regression checks, escalating to written rules or manual review when automated protections are insufficient. Complete the work on the isolated branch in `.worktrees/nsh-panel-execution-workspace-network`.
