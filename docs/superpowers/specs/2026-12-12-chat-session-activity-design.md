# Chat 会话任务状态与跨端已读 / Chat activity and cross-device read receipts

2026-12-12 · 待设计批准 / Proposed for approval · Aleph `0960cf194f` · Orca `31eff247fa`

## 目标与范围 / Intent and scope

用户在同一窗口用 Code 开发，再开 Work 做演示文稿。切换只改变正在看的会话。两个任务独立执行，用户从历史行识别待处理事项。用户选择同一账号跨端同步已读，重启后保留。下文的排队、取消、查看条件和迁移规则是设计建议。

Start a Code task and a Work presentation in one window. Switching changes the view while both tasks continue. Each history row shows what needs attention. The user chose durable read receipts across devices on the same account. Queue, cancellation, viewing, and upgrade rules below are proposals.

范围覆盖共享 Panel 的桌面 IPC 和 Web Gateway。保留历史排序、搜索、分组、团队未读、运行总数、恢复提示和会话内操作。不新建调度器，不自动确认、不切焦点、不加系统通知。不承诺隔离用户主动指定的相同文件或同一外部资源。

Cover Desktop IPC and Web Gateway in the shared Panel. Keep ordering, search, grouping, team unread indicators, counts, recovery messages, and in-chat actions. Keep the scheduler. Never approve on view, steal focus, or send system notifications. Two tasks can still access the same file or external resource if the user chooses it.

## 方案选择 / Approaches

| 选择 / Choice | 得失 / Trade-off |
|---|---|
| A · Core 按用户持久化，用户选定 / User selected durable Core receipts | 桌面和 Web 共享已读，断线后可恢复。需要鉴权、迁移和过期确认保护。 / Desktop and Web converge after reconnect. Requires authorization, migration, and stale receipt protection. |
| B · 仅窗口内确认 / Window-local receipts | 省去持久化，但其他窗口和重启后可能重复提醒。 / Avoids storage changes. Other windows and restarts can repeat alerts. |

Orca 在 `src/renderer/src/attention/agent-attention-acknowledgement.ts` 以状态起点区分心跳和新提醒。`agent-attention-policy.ts` 判断目标是否已查看。Aleph 借鉴这种分工，使用 Core 已有的运行与事件身份，避免以客户端时钟判定新旧。

Orca uses the state start time to distinguish new attention from heartbeats and checks whether the target is visible. Aleph separates the same decisions using Core run and event identities. Client clocks never order receipts.

## 用户看到什么 / What users see

当前 Chat 会话的行始终留空。后台行在固定位置最多显示一个图标，按下表优先级选择。图标带双语可访问名称，颜色仅辅助识别。减少动态效果时用静态运行符号。保留行高、标题布局、键盘操作与窄屏抽屉。

Always hide the badge on the selected chat. Each background row reserves one slot. Use the first applicable row below. Provide localized accessible labels, a static running symbol for reduced motion, and a cue beyond color. Preserve row height, title layout, keyboard navigation, and the narrow drawer.

| 条件 / Condition | 标记 / Badge | 用户离开会话后 / On leaving |
|---|---|---|
| 仍有可回答的提问或可操作审批 / Actionable question or approval | 小方块 / Square | 未解决则恢复，查看不代替回答 / Reappears until resolved |
| 已获许可且正在运行 / Executing with a permit | 转圈 / Spinner | 仍在执行则恢复 / Returns while running |
| 等待首次执行名额且没有执行中的轮次 / Waiting for capacity with no executing turn | 时钟 / Clock | 获得名额后转圈 / Spins once admitted |
| 最新轮次明确失败、放弃或已确认无法恢复 / Latest turn failed, abandoned, or confirmed unrecoverable | 惊叹号 / Exclamation mark | 仅未读 / Only while unread |
| 最新轮次明确完成 / Latest turn completed | 勾 / Check | 仅未读 / Only while unread |
| 主动取消、状态未知、空闲或已读 / Cancelled, unknown, idle, or read | 无 / None | 保留既有恢复与错误说明 / Keep existing recovery and error text |

断线不能推断失败，缺失运行键不能推断成功。恢复中的中断等待 Core 裁决。新一轮取代旧轮次的提醒。旧轮次迟到的结果不得覆盖新轮次。运行中追加排队消息不覆盖运行标记。

Disconnects do not establish failure. A missing running key does not establish success. Await Core recovery decisions. A new turn supersedes prior alerts. Late results cannot override newer turns. A queued follow-up leaves the current executing turn visible.

## 先接通现有模块 / Connect existing sources first

1. [执行准入](../../../src/gateway/execution_engine/gate.rs)先认领会话，再登记，最后等待许可。[运行集合](../../../src/gateway/execution_engine/session_run_registry.rs)因此含等待者。保留同会话互斥和跨会话限额。由现有登记项记录许可阶段，在获得许可、取消或释放时发布版本更新。复用[会话模式](../../../src/gateway/execution_engine/turn_mode.rs)按请求、会话、全局顺序取值。 / Admission claims, registers, then waits for capacity. The running set includes waiters. Preserve per-session exclusion and shared limits. Track the permit phase on the existing registration. Publish changes on acquisition, cancellation, and release. Resolve mode from request, session, then global defaults.
2. [运行快照](../../../src/gateway/handlers/gateway_metrics.rs)和 `stream.running_set_changed` 共用版本和逐连接过滤。保留旧字段与计数。补充可见会话的运行身份与阶段，复用 `clarification.pending` 和 `exec.approvals.pending` 的可见性规则。侧栏只取有权处理的等待状态，不传问题、命令或审批内容。 / Keep compatible snapshot fields and counts. Version and filter live updates like the RPC snapshot. Include visible run identities and phases. Reuse the pending question and approval policies. Send only actionable flags to the sidebar. Keep sensitive details in the current chat.
3. [会话列表](../../../src/gateway/handlers/session/db_handlers/query.rs)已批量读取运行标记。[事件日志](../../../src/session/events.rs)的 `RunFinished.outcome` 区分 `Completed`、`Cancelled`、`Errored`、`Abandoned`。复用同一批数据，按运行身份关联起止事件，排除已撤回记录。`last_run.disposition` 继续描述恢复状态。`clean` 不证明成功。 / Derive the latest outcome from the existing batch of live markers. Match starts and finishes by run identity. Preserve recovery semantics. A clean log alone cannot justify a success badge.
4. 在 Rust Core 生成单一类型化展示状态。通过现有会话接口传递可选字段。若需要新操作，将确认已读接入现有会话能力的授权与发现边界。复用现有事件总线和[可见性投影](../../../src/gateway/event_visibility.rs)。固定的列表展示不另建 Capability 注册表。 / Core owns one typed projection. Extend session responses additively. Route any new acknowledgement operation through the existing session authorization and discovery boundary. Keep the event bus and visibility projection. The row is a view of existing capabilities.
5. [Shell](../../../interfaces/panel/shell/Shell.tsx)保留按会话索引的授权状态，运行总数也由这份数据计算。[Chat](../../../interfaces/panel/modules/Chat.tsx)提供当前会话和内容显示回执。[Sessions](../../../interfaces/panel/modules/Sessions.tsx)负责行展示。清理重复计数缓存和窗口级 `pendingSend`、`sendUnknown` 对其他会话的阻塞。发送、重试、停止、草稿、附件和迟到响应绑定原会话及请求。新建会话尚无键时使用独立草稿身份，收到首个有效回执后迁移。 / Shell indexes authorized state by session and derives the count. Chat supplies selection and rendering evidence. Sessions renders rows. Remove redundant counts and window-wide send blocking. Scope retries, stops, drafts, files, and late responses to the original session and request. Transfer a new draft identity only after a valid first response.

## 已读与一致性 / Read receipts and consistency

- 复用[已验证会话用户](../../../src/gateway/caller_identity.rs) `current_session_control_user()`。同一个 Core 上，已绑定本机所有者和同账号的已配对 Web 共享已读。不同账号分离。Core 校验会话可见性与身份，拒绝客户端指定用户。无可信身份时保留原有可见列表，不读写其他人的已读记录。 / Use the verified session-control user on the same Core. Local owner and a paired Web client for that account share receipts. Separate other users. Check visibility on each operation. Reject client-supplied identities. Unverified connections keep their existing list access without personal receipt access.
- 复用[会话事件库](../../../src/session/store.rs)的 SQLite。按用户与会话保存最新确认的结果标识，包含会话生命周期、运行 ID 和终态事件序号。只存元数据。事务内验证当前有效结果与请求完全匹配。重复确认幂等，旧确认不得清掉新结果。删除、清空、回退及键复用时使过期结果失效。升级前已结束的历史默认静默，升级时记录现有终态边界，跨升级才结束的任务正常提醒。 / Store the latest acknowledged outcome per user and session in the event database. Include the session lifetime, run ID, and terminal sequence. In one transaction, match the current live outcome before recording a receipt. Replays are idempotent. Invalidate obsolete outcomes on removal, clear, rewind, and key reuse. Baseline existing finishes at migration. Turns finishing afterwards can notify.
- 查看要求前台可见、仍选中、对应结果已成功显示。选中立即隐藏，加载失败、预取、隐藏窗口和过期响应不写已读。当前会话在前台收到结果也按相同规则确认。确认失败保留未读并在恢复后重试，避免重复副作用。 / Acknowledge only after the selected foreground chat displays the matching result. Hide immediately on selection. Failed loads, prefetches, hidden windows, and stale responses never acknowledge. Apply the same rule to a live finish in view. Retry failed acknowledgements after recovery.
- 提交成功后只通知该用户仍有权限的连接。按连接代次和来源序号拒绝旧快照。重新连接、丢帧或切换身份时丢弃旧连接数据并批量重读。合并同批失效通知。禁止按历史行轮询、按文本猜结果或把所有用户的已读数据广播到客户端。 / After commit, notify only the same authorized user. Reject stale responses by connection generation and source sequence. Resnapshot after gaps, reconnects, and account changes. Coalesce invalidations. Avoid per-row polling, text inference, and broadcasting receipts across users.

## 轮次边界与查看证据 / Turn boundaries and evidence of viewing

- 等待名额暂时遮住上一轮提醒。新轮次写入有效的 `RunStarted` 才取代上一轮。排队期间取消且未开始，恢复原先未读的提醒。已开始后主动取消，保持无标记。 / A capacity wait temporarily masks the previous alert. A valid `RunStarted` supersedes the previous turn. Cancellation before that restores the previous unread result. Cancellation after start leaves no badge.
- [自动分拆](../../../src/context/compact/session_split.rs)关闭父日志后，子会话用相同的运行 ID 继续。分拆期间抑制父行的中间完成，成功后只在有效后继行显示与确认结果。以分拆关系和运行 ID 共同识别延续。分拆失败恢复父轮次。重启后先核对关联，无法判定时保留未知。 / During an automatic split, suppress the intermediate parent finish. Follow the fork relation and matching run ID. Only the live successor owns the final result and receipt. Restore the parent on compensation. After restart, unresolved lineage remains unknown.
- [恢复器](../../../src/gateway/resume_coordinator.rs)对未回答消息写入的独立 `Abandoned` 也提示失败。用该终态记录身份确认。其他无法解释的孤立结束事件保留原有日志异常提示。回退或清空时同步更新会话的静默边界，避免撤回新轮次后翻出旧提醒。 / A standalone `Abandoned` verdict for an unanswered message is a failure. Use its terminal identity. Preserve diagnostics for other unexplained orphan finishes. On rewind or clear, baseline the remaining history so older alerts stay silent.
- 复用[转录列表](../../../interfaces/panel/modules/chat/TranscriptList.tsx)的末尾跟随和可见区域测量。用户上翻时，正文仍在屏幕外则保留未读。失败无正文时，显示对应轮次的错误或恢复提示即可确认。窗口失焦或内容被遮挡不确认。异步测量结束后复核窗口、会话、结果标识和呈现代次。 / Use transcript follow and viewport measurements. Scrolling back keeps an offscreen outcome unread. For failures without body text, the matching visible error or recovery notice counts. Background or obscured views cannot acknowledge. Recheck focus, session, outcome identity, and render generation after measurement.

## 实证验收 / Evidence for acceptance

基线在隔离工作树中运行。`nsh test interfaces/panel/App.test.tsx --filter` 分别检查授权计数、群聊加载失败保留未读、多会话草稿、迟到模式响应、发送结果未知和当前审批，6 项通过。Orca `agent-attention-policy.test.ts` 由 Bun 执行，2 项通过。另直接调用已读函数核对可见、隐藏、确认 A、未操作 B、重复心跳、新状态和保留结果。以上尚未验证新功能。

The isolated baseline passed six headless Panel cases covering counts, team unread recovery, drafts, stale modes, unknown sends, and current approval. Bun passed two Orca policy tests. Direct calls also checked visibility, independent acknowledgements, duplicate updates, and new and retained outcomes. These checks establish existing behavior only.

1. 在同一 Panel 连接让 Code 与 Work 在执行屏障同时到达。分别检查模式、项目、转录、附件、审批与停止目标。覆盖同会话重复发送、满额等待和发送回执丢失。扩展[双通道用例](../../../qa/auto_mode_dual.py)，先关闭网络跑 IPC，再并发 IPC 与已配对 Web，最后撤销网络并确认 IPC 继续可用。 / Require Code and Work to reach a barrier concurrently on one connection. Check mode, project, transcript, files, approvals, and stop isolation. Exercise duplicates, capacity waits, and lost responses. Also test IPC alone, IPC plus paired Web, and IPC after network withdrawal.
2. 测试重复、乱序、断线、重启、拒绝访问、确认期间新结果到达、升级与回退。覆盖执行前取消、分拆及补偿、独立放弃和屏幕外结果。断言快照与推送权限一致。覆盖桌面、窄屏 Web、键盘、减少动态效果和每个图标的可访问名称。新回归加入现有 Rust 与 Panel CI。 / Test duplicates, reordering, gaps, restart, access denial, concurrent finishes, upgrade, and rewind. Exercise pre-start cancellation, splits, compensation, standalone abandonment, and offscreen results. Assert RPC and event visibility parity. Verify rendered desktop and narrow Web layouts, keyboard access, reduced motion, and accessible names. Add regression tests to existing CI.
3. 同机交替跑基线和候选。对相同历史和事件序列比较首屏、切换、更新延迟分位数、RPC 和 SQL 次数、峰值内存。分别记录样本量、波动和工作量校验。新增行为单列。按相同生产范围统计新增与删除行，测试和生成物分列。100 倍提速与减半是目标，未测或未达均明确列出。 / Alternate baseline and candidate on the same machine. Compare initial display, switching, update latency percentiles, RPC and SQL counts, and peak memory on identical traces. Report samples, dispersion, and work checks. Separate new behavior. Compare the same production scope and report tests and generated files separately. Treat 100× speed and half the lines as targets until measured.

实现者可决定内部类型名、索引与事件合并方式。验收以用户看见的行为与实测结果为准。交付时校正 [FEATURE_LOCATOR §4.10](../../reference/FEATURE_LOCATOR.md#410-多会话平行执行-multi-session-parallel-execution) 的准入顺序和旧 WebChat 路径，核对 §5.16、§6.9 及 [Gateway](../../reference/GATEWAY.md) 的现行契约。

The builder chooses internal names, indexes, and batching. Verify observable behavior and measured results. Correct the admission order and obsolete WebChat paths in the feature locator. Cross-check the current mode, reconnect, and Gateway contracts.
