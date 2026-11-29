# S4 会话与任务观察恢复 / Session and task observation recovery

本计划细化 [完整迁移设计](../specs/2026-11-28-nsh-panel-full-migration-design.md#运行路径--runtime-paths) 和 [S4 路线图](2026-11-22-nsh-panel-migration-roadmap.md#s4恢复契约--observation-recovery)。目标是在可恢复的范围内接回已授权会话或任务，并在无法证明连续性时让两端重新读取该范围的完整视图。普通 Chat 发送继续使用现有幂等键和结果未知语义。

## 已核对的事实源 / Verified sources

| 观察范围 / Scope | 当前边界 / Current boundary |
|---|---|
| Chat 呈现 | [`chat::handle_history`](../../../src/gateway/handlers/chat.rs) 先用现有会话可见性判据，再通过 `SessionStore::history_page` 读取已呈现的历史。现行默认 `FileSessionStore` 与兼容的 SQLite `SessionManager` 均可提供该页。在途运行状态单独读取。当前返回值没有 actor 序号与投影同切点契约。 |
| 会话 actor | [`SessionEventStore`](../../../src/session/store.rs) 的 `append_batch`、`load_events_range`、`load_head_seq` 使用同一会话序号空间。单次 SQLite 读事务可固定读取切面。读取头部和区间的两个独立调用不能充当同切点快照。软删除可改变旧区间且不增加头部序号，因此需要在同次读取中验证 retire generation。actor 原始记录含内部内容，Panel 只接收 Core 从同一切点投影且通过作用域判据的字段。 |
| 团队任务板 | [`teams::handle_list_tasks`](../../../src/gateway/handlers/teams/tasks.rs) 通过 team gate 读取 `coord.db` 当前任务；`handle_list_task_events` 则从单独的 `EventLogStore` 读取审计事件。任务写入后的 [`emit_task_topic`](../../../src/agents/swarm/tasks/store/mod.rs) 分别向 Gateway topic 和 GlobalBus 发布，后者由 [`TeamEventLogger`](../../../src/teams/events.rs) 异步追加。一次任务写入可以已经对任务板可见，但审计消费者尚未落库。即使读取两个库使用相同时间戳，也无法证明任务快照和审计历史连续。 |
| Live 传输 | [`event_admission`](../../../src/gateway/server/connection/event_admission.rs) 约束 v1 topic 和可见性。本地和 Web Host 已对告警、丢帧和重连做失效处理。现行 Remote 使用已认证的 `/ws`，需要独立验证能力协商。 |

## 实际会话交叉核对 / Cross-check against a real conversation

已验收的 [Linux 原生 Remote Chat](../runs/2026-11-28-nsh-native-remote-receipt.md) 夹具在同一次运行中留下 17 条 SQLite `session_events` 记录和 10 条 FileSessionStore transcript 记录。Transcript 保留消息 ID、角色和正文字段，未写入 actor 序号。数量差异反映双方采用不同的记录粒度，无法据此建立公共游标。共享 Chat 在丢帧后重读 `chat.history`，并重新确认当前会话的读取权限。 / The Linux native Remote fixture produced 17 actor events and 10 file transcript records. The transcript has message IDs, roles and content, with no actor sequence. The shared Chat revalidates the selected session by reading `chat.history` after a live gap.

[`chat.history`](../../../src/gateway/handlers/chat.rs) 已在 `session.last_run` 返回 actor 的运行归约，其中 `last_run_from_events` 和 `last_run_from_markers` 都复用同一个 reducer。夹具实际包含 `RunStarted` 与 `RunFinished` 各一条。运行观察可以从这些既有事实开始，下一步需要原子地读取观察范围、日志头和退役代际。 / The fixture has one start and one finish marker. `chat.history` already exposes the shared reducer's last-run result. Run observation can reuse it once the read pins its scope, head and retire generation together.

任务主表的运行时 SQL 写入包括创建、通用更新、团队删除和三种锁状态更新，另有历史 schema 重建；任务依赖随创建事务写入独立表。若任务观察涵盖锁或依赖，事务内投影也需要覆盖这些字段。 / Runtime task writes include create, update, team deletion and three lock updates. Dependencies live in a separate table and are created in the task transaction. Both affect the scope of any task observation contract.

## 实施切片 / Implementation slices

1. **先交付会话观察 / Start with a session scope.** 以单个可见会话为范围，复用 actor 的 SQLite 读取边界。在一次事务里取得投影所需的已提交事件、可界定的上界和退役代际。先用 `chat.history` 的真实 fixture 交叉验证 actor 投影是否覆盖同一用户可见的内容；无法由 actor 证明的旧导入历史保留现有读取路径，标记需要重取。证明投影对齐前，不能把 actor 序号附到 `chat.history` 的输出。若只覆盖运行观察，就把契约限制为运行观察并保留 Chat 历史原有事实源。
2. **任务先做现有快照的可靠重读 / Establish reliable task refresh.** 以已授权团队为范围，复用 `teams.list_tasks` 的过滤与可见性，任务通知只触发刷新。为了交付可续读的任务变更，先枚举 `coord_tasks` 的全部写入者（包括团队冻结、批量更新和删除）。最小的可验证接缝是让观察所需的任务变化与其状态变更共用 `coord.db` 事务，并让任务板快照从同一事务读取上界。它增加任务写入维护成本，且上线前的历史无法获得该保证。先以并发写入夹具验证写入者覆盖，再决定是否落盘这段投影。缺失连续性时返回 `resync_required` 并重读当前任务板。
3. **共享宿主和呈现 / Share recovery across hosts.** 从既有 v1 分发接线，使读取和恢复请求都走当前 Core admission。每次读重新校验当前 principal、scope 与目标范围。游标使用不透明格式，绑定主体、范围、数据代际与单一事实源；旧游标、不同主体、可见性变化或无法解释的序号缺口触发重新同步。宿主先接收有限的 live 失效通知再请求快照，快照后有通知就补读至稳定上界；重复通知可合并，丢失通知强制重读。将恢复状态放在现有共享 TSX，保持旧连接代际的回调无法更新当前视图。Remote 同样遵循服务实际声明的能力，缺恢复能力时继续使用现有重读流程。

## 验收 / Acceptance

- 在快照读与通知交界暂停测试写入，再注入并发追加，验证同一 scope 内无遗漏、无重复。覆盖退役、历史耗尽、旧游标、授权撤销、重连及缓冲溢出，断言重新同步时仍走当前授权。
- 在 native Desktop 和真实浏览器上观察可见状态，覆盖活动会话重连、任务板切换、旧 UI 回调加入当前连接的拒绝，以及同一回复或任务不会重复出现。验证未知 Chat 发送期间网络丢失，实际写入次数和工作区效果均不被恢复流程重做。
- 只有能从 Core 事实源证明连续性的范围进入 S4 完成回执。交互验证沿用 S3 的隔离 Gateway 和桌面、浏览器驱动。
