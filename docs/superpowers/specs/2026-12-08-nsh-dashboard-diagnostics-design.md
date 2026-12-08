# NSH Dashboard 的 Agent Trace 与 Subagents / NSH Dashboard Agent Trace and Subagents

## 目标与范围 / Goal and scope

第二轮恢复以 `4cc118298` 的 Tauri Panel 为历史基线，以 `9790458dbc` 的 NSH Panel 为运行基线。恢复 Agent Trace 和 Subagents 的历史显示、控件和操作，并把目录与详情接到共用的 NSH 页面结构。Dashboard 六项主导航、两页书签和现有 Core Capability 契约继续作为正常入口。全 Panel 共用的主题和控件作为实现入口，同时覆盖右工作区嵌入的 Subagents。

Use the Tauri Panel at `4cc118298` for historical parity and the NSH Panel at `9790458dbc` for runtime comparison. Restore both views’ historical visuals, controls and workflows, and connect the directory and detail views through shared NSH layout. Keep the six-section Dashboard navigation, both bookmarks and the existing Core capability contract as normal entry points. Use the shared Panel theme and controls, including for Subagents embedded in the right workspace.

## 方案与取舍 / Approaches and trade-offs

| 方案 / Approach | 行为与成本 / Behavior and cost |
| --- | --- |
| 严格历史交互 / Historical interaction | 恢复紧凑 Trace 时间线、Subagents 缩进树及历史指标，回放仍输入 Task ID，选中节点的详情在树下。改动集中，但长列表中浏览和读详情需来回滚动。 / Restore compact trace rows and indented subagent trees with their historical metrics. Replay still starts from manual task ID and selected details appear below the tree. This is a smaller change with more scrolling between browsing and reading. |
| **已选：历史补齐并加目录详情 / Selected: historical parity with directory and details** | 保留现役操作，加入共用列表与详情结构，Trace 使用现有回放目录，Subagents 共用节点详情和按需转录。代价是需要验证宽窄屏选择、焦点及更多异步读场景。 / Retain current workflows and add a shared list/detail layout. Trace uses the existing replay directory and Subagents shares node details and on-demand transcripts. This requires more coverage for responsive selection, focus and asynchronous reads. |

以历史 Aleph 为内容依据，以 Noop 的稳定阅读位置和 NSH 示例中列表至详情、树方向键交互为实现参考。`nsh.dev/apps/` 的搜索与空态只作为呈现参考。实现通过 Aleph 现有组件和 NSH 0.8.0 能力验证。全站设置页重写和其他 Dashboard 子页的功能重构属于后续独立范围。继续使用现役 Core RPC 和宿主传输，为回放目录补 Protocol v1 挂载。

Use historical Aleph as the source of content. Noop contributes stable reading position and the NSH examples contribute directory/detail navigation and tree keyboard behavior. The app gallery contributes presentation patterns for filtering and empty states. Verify implementation choices against existing Aleph components and NSH 0.8.0. Sitewide settings rewrites and functional refactors of other Dashboard sections are separate work. Use the current Core RPCs and host transport, and mount the replay directory on Protocol v1.

## 布局与共享控件 / Layout and shared controls

```text
宽屏 / Wide
［Dashboard 六项 / Six sections］［时间线或会话树 / Timeline or session tree］［选中项 / Selected detail］
窄屏 / Compact
 Dashboard 菜单 / Menu → 页面列表 / Page list → 选中项 / Selected detail
```

Dashboard 专属左栏保持一级导航。两个页面在自身内容区使用同一个列表与详情布局，由可用宽度决定呈现，嵌入右工作区时使用同一窄布局。选中项消失时回到列表，宽窄重排保留有效选择、筛选、播放位置及展开状态。窄屏详情提供返回按钮并恢复列表焦点。键盘可浏览和激活事件或节点，焦点状态可见。使用 `PaneFrame`、`NavigationRow`、`PanelHeader`、`PanelAction`、`PanelInput` 和现有主题及触屏规则。只把两页都需要的详情容器、状态呈现和视觉样式收口到共享层。布局状态属于 Panel，模块挂载仍由已接入的 Capability 路径决定。

The Dashboard rail remains the section navigator. The two views share a directory/detail layout within the page’s available width. The embedded right workspace uses the same compact layout. Return to the list when the selected item disappears. A resize preserves valid selection, filters, playback position and expansion. Compact detail provides Back and returns focus to the list. Events and tree nodes are reachable and activatable from the keyboard with visible focus. Reuse `PaneFrame`, `NavigationRow`, `PanelHeader`, `PanelAction`, `PanelInput`, theme and touch conventions. Share the detail layout, state presentation and visual styles required by both pages. Layout state lives in the Panel and current capability admission controls mounting.

## Agent Trace

- 恢复状态色点、等宽事件内容、行尾秒表耗时和「当前步 / 总步数」。事件类型与状态有可访问文字。按事件身份保持阅读位置，选择事件显示获准的步骤、分类、状态、完整的**已投影**内容与耗时，实时事件同时显示已有 Run ID。事件列表支持键盘和触屏。复用 Rust `PanelModel.traceRows` 的文本限制和过滤。
- Restore status dots, monospaced content, trailing duration and the current/total step count. Event kinds and status have accessible text labels. Preserve reading position by event identity. Selection shows the admitted step, kind, status, full projected content and duration, plus the existing run ID for live events. Support keyboard and touch. Reuse the text limits and filtering of Rust `PanelModel.traceRows`.
- 保留 Live、独立清空、断流提示、手输 Task ID、回放加载、播放和暂停、步进、滑杆、0.5×、1×、2×、4×、8×。沿用现行 500ms 基准和 500 条 Live 窗口，保留 `(run_id, seq)` 去重。读取历史不会中断订阅生命周期。换任务或离开后，旧响应、选择和时钟按当前请求代次失效。断流状态、加载、空数据、拒绝和读取失败分别呈现。
- Keep Live, explicit clear, gap indication, manual task ID, replay loading, play/pause, stepping, seek and 0.5×, 1×, 2×, 4×, 8× speeds. Keep the current 500 ms cadence, 500-row live window and `(run_id, seq)` deduplication. Replay reads keep the subscription lifecycle intact. Invalidate stale replies, selections and timers on task changes or exit. Present gaps, loading, empty, denial and failures distinctly.
- 回放模式按需打开跨 Agent 历史目录。行显示 Task ID、状态、最近事件时间和条数，选择后使用现有 `trace.get`。按 `next_cursor` 原样请求较早记录，用 Task ID 保持稳定行身份。Agent 页的跳转继续显示 Agent 上下文，并明确目录范围由 operator 接口决定。普通成员保留获准的实时事件，回放拒绝来自 Core。旧 Gateway 缺少目录时仍可手输 Task ID。目录不渲染 prompt preview，详情不展示原始事件 JSON。
- In replay mode, open cross-Agent history on demand. Rows show task ID, status, last-event time and event count, and selection uses current `trace.get`. Pass `next_cursor` back verbatim to request older rows and use task IDs as stable keys. Keep the Agent landing context and identify the operator directory’s scope. Members retain their admitted live events and Core returns replay denials. Older gateways still support manual task ID entry when the directory is unavailable. Omit prompt previews from the directory and raw event JSON from the detail.
- Core 已注册并审计 `trace.list`，当前 v1 只挂载 `trace.get`。在 [Gateway v1 方法表](../../../src/gateway/server/connection/mod.rs) 挂载既有 `trace.list`；沿用 `trace.*` operator 闸、跨主体读取审计与统一分页 DTO。与现役 CLI 和 TUI 相同，operator v1 响应包含 `prompt_preview`。实测确认 member 拿不到目录或预览字段，并验证 operator 读取跨主体页时留下既有审计记录。
- Core already registers and audits `trace.list`. The current v1 method table mounts `trace.get`. Mount existing `trace.list` through the v1 method table and retain the `trace.*` operator gate, cross-principal read audit and shared paging DTO. As with the current CLI and TUI, the operator’s v1 response includes `prompt_preview`. Verify that members receive no directory or preview fields and that reading across principals retains the current audit record.

## Subagents

- 保留获准的会话分组、会话命名与改名跟随、打开 Sessions、初始快照、刷新和事件或断流后的合并重读。恢复 4 种排序与 4 种筛选、独立于筛选的汇总、深度 sparkline、缩进和分支线、5 种状态符号、分支活动热度、Model、工具数、Token、耗时、活动和结果预览及分支节点数。可读文字与状态色并用。指标及树结构继续读 Rust 投影，优先复用现有格式化逻辑。使用稳定节点 ID，保留父子结构和现行叶节点筛选语义。
- Keep authorized session groups and renames, Open Sessions, initial snapshot, refresh and coalesced reads after events or gaps. Restore four sorts and four filters, pre-filter summaries, depth sparkline, indentation and branch lines, five status symbols, branch heat, model, tools, tokens, duration, activity and result preview, and subtree size. Pair color with accessible status text. Keep tree and metric projection in Rust and reuse existing formatting. Use stable node keys and retain parent/child and leaf-filter semantics.
- 默认显示已展开的树，分支开合独立于节点选择。选择节点只读已取回的详情，用户打开转录时才发 `chat.history {session_key, limit: 50}`。隐藏和不可用的子会话、加载、空记录、拒绝和错误各有适当显示。保持现有 50 条上限、请求代次校验和卸载清理。右工作区透传界面语言和相同权限生命周期。
- Start with the tree expanded and separate branch expansion from node selection. Selecting previews the loaded node, and opening its transcript requests `chat.history {session_key, limit: 50}`. Provide appropriate states for missing child sessions, loading, empty, denial and failure. Keep the 50-row cap, request fencing and disposal. The embedded view inherits locale and the same authorization lifecycle.

## 验收与测量 / Acceptance and measurement

- 先补会失败的定向回归。测试所有历史补齐项、目录游标、重复实时事件、无结果与权限拒绝、请求乱序、导航或身份切换后迟到响应、短窗回放、过期选择、树排序筛选和转录按需读取。检查现有 Agent 跳转及 Dashboard 路由。执行 `just panel-tsx-test`、`cargo test -p aleph-panel-ui --lib` 和 `git diff --check`。现役基线已有 Trace 1/1、Subagents 5/5、Web 宿主 53/53 定向结果。
- Start with focused failing regressions. Cover restored elements, directory cursors, duplicate live rows, empty and denied paths, out-of-order requests, stale responses after navigation or identity changes, short playback, stale selection, tree sort/filter and lazy transcripts. Exercise existing Agent landings and Dashboard routes. Run `just panel-tsx-test`, `cargo test -p aleph-panel-ui --lib` and `git diff --check`. The runtime baseline has focused results of Trace 1/1, Subagents 5/5 and Web host 53/53.
- 使用同一 Core 的真实 TLS Gateway 和 Chromium 在 1100／390 px 验证 operator 和 member 路径，并以真实 Desktop IPC 验证 Linux NSH 的宽窄交互。保留点击路径、关键返回及可访问证据。用固定数据量重复交错比较基线和最终版本，记录首批内容和详情可用耗时、样本数及分布、RPC 数、列表范围、产品代码净变化和 Web 包字节。权限和错误路径单独验证。按实测记录收益与限制。
- Exercise operator and member paths with the same Core build on a real TLS Gateway and Chromium at 1100/390 px, and verify wide/compact interaction with Linux NSH over real Desktop IPC. Save interaction, response and accessibility evidence. Interleave repeated runs over fixed data and report sample sizes and distributions, time to first content and usable detail, RPC counts, list bounds, net product lines and Web package bytes. Verify authorization and failures separately. Report measured gains and limits.
- 更新 `docs/reference/FEATURE_LOCATOR.md` 的现行 Dashboard 入口和 `docs/reference/DESKTOP_SHELL.md`。在 `.worktrees/nsh-dashboard-round2` 的 `restore/nsh-dashboard-round2` 提交设计、实现与验证记录。
- Update the current Dashboard section of `docs/reference/FEATURE_LOCATOR.md` and `docs/reference/DESKTOP_SHELL.md`. Commit design, implementation and verification on `restore/nsh-dashboard-round2` in `.worktrees/nsh-dashboard-round2`.
