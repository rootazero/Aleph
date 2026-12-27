# 会话唤醒与 Cron / Session wakeups and Cron

## 选择调度入口 / Choose a scheduling entry point

| 入口 / Entry | 执行位置 / Execution context | 恢复规则 / Recovery |
| --- | --- | --- |
| `/loop`、`loop` 工具、Dashboard → Scheduled Tasks → Session wakeups | 唤醒原会话，继承已验证的创建者权限和对话上下文。 / Wake the originating conversation with the verified creator's permissions and conversation context. | Gateway 停止期间无唤醒。重启后固定间隔和日历任务取下一时点，漏过的模型节奏进入暂停。 / No wakes while Gateway is offline. Fixed and calendar schedules advance to the next slot. Adaptive schedules pause after a missed deadline. |
| `/cron manage`、CLI `cron`、Dashboard → Scheduled Tasks → Cron | Gateway 创建独立作业，按作业设置使用稳定作业会话或单次运行会话。 / Gateway starts an independent job with either a stable job session or a separate session for each run. | Gateway 依现有作业策略处理补跑，运行记录在 Cron 历史。 / Gateway applies the job’s catch-up settings and records run history. |
| 操作系统 cron / OS cron | 由操作系统启动命令行。 / The operating system launches the command. | 由操作系统和调用的命令决定。 / Recovery follows the OS scheduler and the invoked command. |

`/cron manage list`、`/cron manage run <id>` 和 `/cron manage create --name "Review" --prompt "Summarize changes" --schedule '{"type":"every","every_ms":3600000}'` 使用同一 Cron 服务。 / These forms use the canonical Cron service. [Cron 服务 / Cron service](../../src/tasks/cron/service/mod.rs)

## 配置会话唤醒 / Configure a session wakeup

- `/loop 10m Review the build` 使用固定间隔。`/loop Review the build` 使用模型节奏。模型可用 `next_wake` 随当前唤醒回合的 `update` 操作为下一轮指定时间。 / A leading interval selects fixed cadence. A plain objective selects adaptive cadence. During the admitted wake turn, the model can pass `next_wake` to the `update` operation.
- `/loop event task <id> Review the result` 等待授权协调任务结算。创建时已经结算的任务会显示当前状态。结构化 `clock_and_task` 可同时接受时钟和指定的任务终态。 / Subscribe to settlement of an authorized coordination task. A task already settled at attachment yields its current status. A structured `clock_and_task` trigger combines a clock with selected task outcomes.
- `/loop monitor <id> Review the command` 观察本会话已有的后台命令。`bash` 的 `background: true` 与 `monitor: {prompt, idle_ms}` 创建带监视的受管命令。 / Observe a background command owned by this session, or create a managed command with the `bash` monitor option. An idle wake is issued once per quiet episode when configured.
- 新建工作流需要当前用户明确授权。注册模板和临时阶段列表共用 [Workflow 启动检查](WORKFLOW_TEMPLATES.md)。只有持久化的所属监听通过复核后才可派发。附加监听只观察已有运行。旧计划缺少启动凭证时等待确认。 / Registered templates and inline stages require explicit user intent. Dispatch waits for the persisted owning watch to pass authorization. Attach only observes an existing run. Legacy pending plans without proof of intent wait for confirmation.
- 结构化 `trigger` 支持日历、单链工作流和有限子 Agent 批次。工作流支持已注册定义、阶段列表和已有运行。批次需要可信安装中的 Subagents Provider 和允许无人值守派发的工具策略，最多接受 32 个独立工作项，最多 8 个并行，并受原生准入限制。 / The typed trigger also supports calendars, ordered workflows and independent subagent batches. Workflows can use a registered definition, a stage list or an existing run. Batches require the Subagents Provider in a trusted installation and a tool policy that permits unattended dispatch. Each batch accepts up to 32 independent items with at most eight concurrent items under native admission limits. [Subagents 安装 / Subagents installation](AGENT_SYSTEM.md)
- `/loop status`、`/loop pause`、`/loop resume` 和 `/loop stop` 管理当前会话。已经准入的唤醒或本循环拥有的子工作结算后，才允许替换。观察已有任务和命令不会取得它们的所有权。 / These controls operate on the current session. Replacement waits for admitted wakes and owned work to settle. Observation leaves ownership with the original task or command.

共享操作和触发器字段见 [Loop 操作契约 / Loop operation contract](../../shared/protocol/src/loop_wakeups.rs)。Panel 使用身份受限的 `loop.wakeup.changed` 通知重新读取状态。 / Panel refreshes its snapshot after receiving the session-scoped change notification.

## 状态与重启 / State and restart

[恢复设置](WORK_CONTINUITY.md)中的 `wakeup` 控制唤醒接续。查看历史不会重新创建触发器，原循环保留调度权。

Gateway 的 `loops.db` 保存实例、到期时间、待唤醒记录和关联 ID。运行准入先取得现有会话运行位和并发名额，再原子记账。会话忙时，匹配事件合并为一个待唤醒，排队用户消息仍走原入口。 / The SQLite row stores the instance, deadlines, pending wake and correlation IDs. Admission acquires the existing session slot and concurrency permit before recording the wake. Busy sessions coalesce matching signals while human inputs continue through the ordinary queue.

在线与重启结算均按唤醒 run ID 读取会话日志。每次准入的唤醒只累计一次可核实的输入和输出令牌，同会话的手动回合用量独立。缺少结算证据的唤醒标记中断，令牌计量不完整的限额实例保持暂停，直到创建者明确确认预算。原生任务库和子 Agent 记录用于核对已启动的工作，无法确认是否派发的子项标记中断。 / Live and restart settlement read the session log by wake run ID. Each admitted wake adds its verified input and output tokens once. Manual turns in the same conversation are accounted for separately. A wake with inconclusive settlement is marked interrupted. A token-bounded loop with incomplete usage remains paused until its creator confirms a budget. Native task and subagent records reconcile work already started. An unconfirmed batch dispatch becomes interrupted.

协调任务通知在写入唤醒意图前复核原事件源租约。若 Gateway 观察到租约被撤销，订阅以 `source_withdrawn` 持久结算，重启后仍保持关闭。 / Task notifications revalidate the captured event-source lease before recording a wake. When the Gateway observes withdrawal, it persists the closed subscription as `source_withdrawn` across restart.

[实现入口 / Implementation map](FEATURE_LOCATOR.md#42-会话唤醒--session-wakeups) · [设计与对比 / Design and comparison](../superpowers/specs/2026-12-03-loop-capability-design.md)
