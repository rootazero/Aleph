# 会话任务清单能力 / Session task list capability

## 目标与边界 / Intent and scope

用户选择仅改会话清单，并订阅 Core 保存成功的快照。同一会话在 Panel Chat 和 TUI 中要显示一致的进度。用户能看见当前步骤，展开余项，重连后继续跟踪。Rust Core 决定任务内容、顺序、状态与访问权限。模型负责分解任务和判断完成。客户端只负责呈现和操作。

The user chose the session checklist and subscriptions to committed Core snapshots. Panel Chat and TUI show the same progress for a session. Users can see the current step, expand the rest, and resume after reconnecting. Rust Core owns content, order, state, and access. The model chooses the steps and marks them complete. Clients render and handle input.

保留 `scratchpad` 的工具名、参数、Markdown 文件、会话绑定、目标、笔记、审批、提示注入、压缩、停机检查和频道进度。保留团队任务、定时任务及子代理列表的现有入口和语义。此轮不添加第二份任务库、独立调度器、任务编辑器或依赖图。以下未由用户指定的细节是本设计的建议。

Keep the `scratchpad` tool, arguments, Markdown, session bindings, objective, notes, approvals, prompt injection, compaction, stop checks, and channel progress. Team tasks, schedules, and subagents keep their existing entry points and semantics. A second store, scheduler, task editor, and dependency graph are out of scope. Details beyond the user choices are proposals.

## 方案对比 / Approaches

| 方案 / Approach | 收益和成本 / Benefits and costs |
| --- | --- |
| A，已选。订阅提交后的快照 / A, selected. Subscribe to committed snapshots | 更新独立于工具输出和回合结束。需处理会话权限、提交顺序、版本和旧客户端。 / Updates work independently of tool output and run completion. This requires session checks, ordered commits, versioning, and compatibility. |
| B，复用工具完成事件 / B. Reuse tool completion events | 改动较小。工具结果丢失时客户端可能到回合结束才获知变化，外部订阅者需要解析工具输出。 / Smaller protocol change. A lost tool result can delay an update until run completion. Consumers must interpret tool output. |

### 参考实现与差距 / Evidence and gaps

| 参考 / Source | 采用或保留的边界 / Decision |
| --- | --- |
| [rpiv-todo](https://github.com/juicesharp/rpiv-mono/tree/7c669d0837cd08497dc34c53a7a17fdfa1a949ee/packages/rpiv-todo) `view/format.ts`, `state/selectors.ts` | 借用树线和三态符号。折叠时必须保留当前项。 / Use tree guides and three glyphs. Always keep the active step visible when collapsed. |
| pi-tasks `c820715` `src/ui/task-widget.ts` 与 pi-cc-extensions `9c06da2` `extensions/renderer/tool/ccstyle-tool.ts` | 总数按全量统计。复用结构化清单，省去文本解析。 / Count every item. Use typed snapshots to avoid parsing rendered text. |
| Pi Durable `8d91521bf` `packages/durable/src/session/writer.ts` | 成功提交后按序发布。保留 Aleph 现有存储格式。 / Publish in commit order. Retain Aleph storage. |
| Cordis `62a4329` `packages/core/src/events.ts` 与 deepseek-harness `da0d984253` `vendor/cordis/src/fiber.ts`, `packages/todo/tool-todo/src/index.ts` | 监听跟随所有者释放。工具和视图共享会话数据。Aleph 跨回合保留进度。 / Dispose listeners with their owner. Tools and views share session data. Aleph keeps progress across turns. |

基线 `f43154b5c9` 的 [Panel](../../../interfaces/panel/modules/chat/Activity.tsx) 默认显示计数及当前项，[TUI](../../../interfaces/tui/src/tui/widgets/tasks_panel.rs) 最多八项。`FEATURE_LOCATOR.md` §3.13 仍描述旧 `TodoPanel`。共享 Panel 模型比较 `scratchpad_completion_seq`，TUI 还从普通工具结果和 trace 两路接收更新。该序号只在一次运行内有效。`scratchpad.rs` 在 `manager.clear()` 前解绑。乱序回退和清空失败的用户影响须先复现。

At `f43154b5c9`, Panel defaults to counts and the active item. TUI caps the list at eight. `FEATURE_LOCATOR.md` §3.13 still describes the old `TodoPanel`. The shared Panel model compares a per-run `scratchpad_completion_seq`. TUI also accepts ordinary tool results and trace updates. `scratchpad.rs` unbinds before `manager.clear()`. Reproduce stale updates and failed clears before claiming observed impact.

## 能力与提交 / Capability and commit

用户已确认只有绑定当前会话的授权运行可以写。沿用 `src/tools/turn_context.rs` 的运行身份和已有工具准入与审批。Panel、TUI 及其他获准客户端只能发现、读取、订阅和本地展开。发现契约需标明写入只适用于授权运行。无绑定的 `tools.invoke` 不能指定会话或借用其他运行的会话句柄写入。显式项目名不授予额外权限。验证拒绝时文件、绑定和版本均未改变。

The user restricted writes to authorized runs bound to the current session. Use the run identity in `src/tools/turn_context.rs` and the existing tool admission and approval paths. Panel, TUI, and other authorized clients can discover, read, subscribe, and expand locally. Discovery marks writes as run-only. Unbound `tools.invoke` cannot choose a session or borrow another run's handle. Project names confer no permission. Verify that rejected calls leave files, bindings, and revisions unchanged.

1. 在现有 Capability 注册和发现路径声明会话清单操作及其事件契约。复用工具注册表中的 `scratchpad` 调用、会话授权和 `chat.history` 读取。发现元数据给出操作、事件名和版本，不能包含清单正文或会话清单目录。每个清单项只是 `PlanItem`。禁止为每一行创建注册项。用实际发现结果驱动一次调用、读取和订阅测试。
2. Core 将同一底层项目的读改写排序，包括显式共享项目。写入从最新快照计算，保留已有的同名步骤继承、显式状态和单进行中约束。一个已提交版本对应一份 `PlanSnapshot`。用这份结果生成工具回执、进度与通知，避免回读到下一次写入。无变化的读取、审批和单纯笔记操作不触发清单变更。切换绑定导致可见清单变化时也要发布。
3. 文件写入成功后才切换或清除绑定。失败要返回可见错误，不能把读取失败当作空清单。核对 `scratchpad_registry` 的持久化错误路径。文件与绑定分开落盘，明确处理两次写入之间的失败。不能恢复旧状态时返回明确的部分失败，重新读取实际状态并触发校正。禁止广播未提交的目标状态。重启后以实际可恢复的绑定与文件为准。
4. 将新快照作为独立会话事件通过现有 Gateway 发布。复用现有会话可见性、订阅过滤和连接释放路径。Core 以规范化会话键检查当前访问权，显式共享项目的其他已绑定会话各自执行权限检查。未授权、无会话或归属不明时拒绝投递。`capability.event` 只保留生命周期审计信息。消息只带清单字段，不带笔记、工具参数或凭据。

1. Describe the list operations and event contract through existing Capability registration and discovery. Reuse `scratchpad` invocation, session checks, and `chat.history`. Expose operation, topic, and schema version in discovery. Keep session names and content private. Items remain `PlanItem` values. Verify discovery, invocation, reading, and subscription together.
2. Core orders read, modify, and write operations for the same underlying project, including explicit sharing. Preserve duplicate-label handling, explicit statuses, and the single active step. Derive each receipt, progress update, and event from the same committed `PlanSnapshot`. Reads, approvals, and note-only actions emit no change unless the visible binding changes.
3. Change or clear a binding only after file success. Surface read and write errors. Exercise failures between file and registry persistence. If rollback cannot restore the prior state, report partial failure, reread actual state, and request reconciliation. Never publish an uncommitted target. Recover from the persisted binding and file after restart.
4. Send a dedicated session event through the Gateway. Reuse session visibility checks, topic filters, and connection cleanup. Check every affected canonical session separately, including shared projects. Reject unknown or unauthorized recipients. Keep `capability.event` for lifecycle audit. Only checklist fields cross the wire. Exclude notes, tool arguments, and credentials.

## 快照与恢复 / Snapshots and recovery

建议事件名 `chat.plan.changed`。保留 [PlanSnapshot](../../../shared/protocol/src/plan.rs) 和 `chat.history.plan`。事件必须包含规范会话键、Core 实例标识、会话内单调递增的版本和完整 `plan`。`plan: null` 表示明确清空。历史响应加可选的同版标识，快照和版本在同一提交边界读取。线上版本采用可在 JavaScript 中无损比较的表示。实例标识随 Core 重启变化，客户端从新的授权历史建立基准，禁止跨实例比较版本。

The proposed topic is `chat.plan.changed`. Keep `PlanSnapshot` and `chat.history.plan`. Require the canonical session key, Core instance, monotonically increasing session revision, and full `plan` in each change. Explicit `null` clears the list. History adds the matching optional stamp and reads content and stamp together. Encode revisions losslessly for JavaScript. After restart, establish a new baseline from authorized history. Revisions are comparable only within one Core instance and session.

Gateway 将主题接入 `event_visibility` 的按会话判定及 `V1_EVENT_TOPICS`。同时验证现有订阅连接和协商 `live_events` 的 v1 连接。仅在订阅成功且历史返回版本时切换至版本化更新。丢失告警或断线后重新同步。收到回合终态时，用同版终态标识确认末次更新，缺标识或落后时合并为一次历史校正。若完整消息超过传输上限，保留现有清单并显示可重试的同步错误，禁止把截断数据当完整列表。

Apply session admission in `event_visibility` and include the topic in `V1_EVENT_TOPICS`. Verify existing subscriptions and v1 connections with `live_events`. Switch to versioned updates only after subscription succeeds and history carries a stamp. Resync on loss or disconnect. At run end, compare the final stamp. Coalesce a missing or newer stamp into one history refresh. If the payload exceeds transport limits, retain the last valid list and show a retryable sync error. Never treat truncated data as a complete list.

- 先订阅再取历史。等待历史时只保留当前连接与会话最新的完整事件。基准建立后接受更新的版本，忽略旧版本、重复、旧连接和其他会话。完整快照可跨过遗漏的中间版本。检测到丢帧、重连或回合结束需要校正时读取权威历史。避免逐帧轮询。删除会话、切换会话和连接关闭时释放绑定在旧视图上的订阅与缓存。
- 新客户端连旧 Core 时仍处理现有历史、工具回显及 `RunSummary.plan`。缺字段表示未提供。连接确认支持版本后，旧载体不能覆盖版本化状态。旧客户端继续收到原字段。共享 Rust 层集中实现更新和选行规则，Panel 与 TUI 保留各自的布局与输入适配。

- Subscribe before fetching history. Retain only the latest full event for the pending connection and session. After hydration, discard duplicates, stale revisions, old connections, and foreign sessions. A full snapshot may skip revisions. Reconcile on reported loss, reconnect, or a run ending with uncertain delivery. Avoid polling. Dispose view subscriptions and buffers on switch, deletion, or disconnect.
- Older servers still use history, tool output, and `RunSummary.plan`. Omission means unavailable. Once version support is established, legacy messages cannot overwrite versioned state. Older clients keep their existing fields. Shared Rust owns ordering and row selection. Each client handles layout and input.

## 稳定编号与中途追加 / Stable numbering and additions

同一清单从 `#1` 顺序编号。用户在执行中补充需求时，已授权运行用现有 `scratchpad.set_plan` 语义提交原有步骤和新增步骤。Core 为新增项依次分配超过该清单历史最大编号的号码。追加不重置当前项、完成状态或旧编号。重复提交同一清单不重复分号。状态变化、展示排序、折叠、切换会话和重启均不改变任务编号。明确清空后新清单从 `#1` 开始。客户端仍只读。

Number a checklist from `#1`. When a user adds requirements during execution, the authorized run submits the existing and added steps through the `scratchpad` tool's `set_plan` action. Core assigns new numbers above the list's previous maximum. Keep existing numbers and progress across retries, status changes, sorting, folding, session switches and restarts. Explicit clear starts a new list at `#1`. Clients remain read-only.

保留 Markdown 复选框以及工具原来的零基 `item_index` 和存储顺序。显示编号独立于工具下标。在 `## Plan` 内用一行可选 Markdown 注释保存编号序列和已分配的最大号，随清单原子写入。旧文件按原顺序赋号，首次成功修改时保存。`PlanItem` 增加可选正整数 `number`。旧 Core 缺编号时按原快照位置展示。整表替换时按去空白后的相同文字逐一匹配，重名按出现顺序继承编号，显式状态优先。无法匹配的改名视为新任务，删除的号码不复用。

Keep Markdown checkboxes, storage order and the tool's zero-based `item_index`. Display numbers are independent. Store the numbers and highest assigned number in one optional Markdown comment under `## Plan`, atomically with the list. Assign legacy rows their original positions starting at one, persisting on the first successful edit. Add an optional positive integer `number` to `PlanItem`. Fall back to source positions for old servers. Match trimmed text once per occurrence in source order, with explicit status taking precedence. Treat unmatched renames as new items and never reuse deleted numbers in a list.

## 聊天体验 / Chat behavior

```text
Todos (1/6)
├ ◐ #2 运行基准
├ ○ #3 核对日志
├ ○ #4 更新文档
└ ○ #5 验证重连
  more 2 条
```

有清单时在输入区上方显示全量完成数和总数。新建时按 `#1`、`#2` 依次排列。展示时按 `◐` 进行中、`○` 等待、`✓` 已完成三组排列，组内按编号升序。恢复已有进度时直接应用相同排序。折叠时取排序后的前四项，标题和展开按钮不占名额。上例展开后依次补出 `○ #6` 和 `✓ #1`。此时再追加 `#7`，它排在 `#6` 后、`#1` 前。展开滚动时进行中项固定在顶部，其余行可滚动。完成项弱化，进行中项高亮，状态和编号可由屏幕阅读器读出。只有目标时保留目标，清空后释放空间。

Show full counts above the composer. Start in numeric order. Group rows by `◐` in progress, `○` pending, then `✓` completed, ascending by number within each group. Restore directly into this order. Collapse to the first four rows, excluding heading and control. Expanding the example reveals `○ #6` then `✓ #1`. An added `#7` follows `#6` and precedes `#1`. Pin the active row while scrolling the rest. Dim completed rows, highlight the active row and expose status and number to assistive technology. Preserve an objective alone and release space on clear.

超过四条时，点击 `more N 条` 展开全部，点击收起恢复折叠。展开后允许滚动，不能挤掉输入区。TUI 启用鼠标时支持点击，同时提供键盘操作，保留原显隐命令。切会话重置展开状态，同会话更新保留用户选择。窄屏按显示宽度裁切，验证中文和组合字符。复用主题和现有本地化约定。子代理区域独立。

With more than four tasks, activate the remaining count to expand the full scrollable list. A collapse action restores the compact view. Keep the composer usable. Support TUI mouse capture and a keyboard alternative. Preserve the existing visibility command. Reset expansion on session switch and preserve it during updates. Clip by display cells and verify CJK and combining characters. Follow existing themes and localization. Keep the subagent area independent.

## 验收与取舍 / Acceptance and tradeoffs

- 先复现失败与竞态，再连线现有 Core、事件及历史，最后改两端显示。覆盖清空写失败、读失败、共享项目并发、重复和乱序、延迟历史、重启、切会话、权限变化、旧版互通及丢帧。真实 Gateway 连接验证两个订阅端与一个无权端。实际 Panel 和 TUI 验证 0、1、4、5、长列表、当前项原在末尾、执行中追加、重名、断线恢复编号、全完成、置顶滚动、点击与键盘。
- 在同一机器上对 `f43154b5c9` 和候选版运行相同发布构建、相同输入的交错重复测量。分开报告清单写入、状态更新到可见、折叠选行和恢复。记录样本、原始日志、p50、p95、分配或字节数及错误率。新功能无旧基线时单列。比较相同职责范围的生产代码增删，测试和文档另计。100 倍和减半是验证目标，未达到就报告实值。
- 删除被替代的重复选行、状态处理与临时桥接。`scratchpad_registry.rs` 中未被调用的 `persist` 别名和关联的 `allow(dead_code)` 也在清理范围。旧协议兼容代码必须有测试。校对 [功能索引](../../reference/FEATURE_LOCATOR.md) §3.13、§5.13、[子系统路由](../../reference/SUBSYSTEM_ROUTING.md) 及相关协议说明。具体类型名、同步原语、快捷键和测量工具由实施者按当前接口与实测选择。

- Reproduce failure and race scenarios before wiring Core, events, history, and then both views. Cover failed clears and reads, concurrent shared writes, duplicates, reordering, late history, restart, session changes, permission changes, old peers, and dropped frames. Exercise two authorized subscribers and an unauthorized client against a real Gateway. Check both rendered clients with 0, 1, 4, 5, and many rows, the active step last in storage, additions during execution, duplicate labels, numbers after reconnect, all complete, pinned scrolling, clicks and keyboard access.
- Compare `f43154b5c9` and the candidate on the same host with matched release builds, identical inputs, and interleaved repetitions. Report writes, update to visibility, window selection, and recovery separately. Record samples, raw logs, p50, p95, allocations or bytes, and errors. Separate new features without a baseline. Compare production lines for equivalent responsibilities. Count tests and docs separately. Report actual results against the 100× and 50% reduction goals.
- Remove redundant selection, state handling, and temporary bridges. Remove the unused `persist` alias and its `allow(dead_code)` in `scratchpad_registry.rs`. Test retained compatibility paths. Update the feature locator sections 3.13 and 5.13, routing, and protocol references. Builders choose concrete type names, synchronization primitives, key bindings, and measurement tools based on the checkout and measurements.
