# NSH S4 运行与任务观察回执 / Run and task observation receipt

**2026-11-28 · NSH 0.7.2 · 共享 TSX 候选 / shared TSX candidate**

## 行为 / Behavior

- `chat.history` 继续从当前授权的转录读取正文。可选 `run_observation` 从同一 SQLite 读事务取得 actor 运行标记与序号切点。界面在同一目标、主体和会话下续读，遇到游标失效则重新读取当前授权快照。/ History still reads the authorized transcript. Actor start and finish markers have a separate bounded observation cut. [Chat handler](../../../src/gateway/handlers/chat.rs) · [Session store](../../../src/session/store/observation.rs) · [Chat renderer](../../../interfaces/panel/modules/Chat.tsx)
- `teams.list_tasks` 经既有 team scope 放行。任务板和修订来自 `coord.db` 同一事务。触发器记录任务和依赖关系改变，最近保留 256 个修订。共享任务板使用当前投影，游标过期时重取。/ Task snapshots and the 256-revision observation window come from the same `coord.db` transaction after existing team admission. [Task store](../../../src/agents/swarm/tasks/store/observation.rs) · [Teams renderer](../../../interfaces/panel/modules/Teams.tsx)
- 游标签名绑定调用方、角色、作用域、来源和目标。Gateway 重启时签名密钥轮换，下一次读取回到授权快照。实时事件用于触发读取，历史正文始终由 `chat.history` 提供。/ Cursors are bound to the admitted caller, role, scope, source and target. Gateway restart returns the client to a fresh authorized baseline. Live events trigger reads. [Cursor and handler projection](../../../src/gateway/handlers/observation.rs)

## 验收 / Verification

| 路径 / Path | 结果 / Result |
| --- | --- |
| Core | 21 tests selected by `observation`, 32 coordination-store tests, 9 isolation acceptance tests and 12 Web v1 tests passed. The Alice/Bob test verifies reuse of Alice's cursor and denial to Bob. The session store checks physical gaps and retirement. The task store checks cross-team derived status, rollback and retention. |
| Ubuntu 24.04.5 arm64 · GTK Local and Unix IPC | The held Chat reply was visible in the single Aleph window. Two admitted IPC connections read a durable start and the matching finish. The fixture's Write/Edit effect was present. After 257 isolated task updates, the GTK board fetched the current `paused` state. The shell hid on close. |
| Shared TSX and Web host | 119 TSX tests, type checking and 44 Node Web host tests passed. Chat regression checks reconnect and cursor expiry. Teams regression checks live invalidation and resync. |
| Chromium · native TLS and terminating reverse proxy | Real Gateway and packaged NSH Web drove `snapshot → snapshot → resync_required → snapshot`. The second snapshot carried a task update. The last read used no cursor. The private team was absent, the recovered task was rendered at 390 px and only team read RPCs were observed. |

两次 Chromium 使用同一 Gateway 和相同 NSH Web 产物。/ The Chromium runs used the same Gateway and NSH Web artifact.

- Gateway SHA-256 `c441147129f3ce337fdd34443b5891a07e21835b5184c6890610c9cf5d7f5e2d`
- Web index SHA-256 `a7cc228c4a83d68acf868e63e7f8c13abf3082c5b59c2f9b655f9cf7b0c6ff5d`

[Chromium fixture](../../../qa/nsh_s2_shell/README.md#task-observation--任务观察) · [GTK fixture](../../../qa/nsh_s3_chat/README.md#linux-gtk-local-chat--linux-gtk-本地会话) · [S4 plan](../plans/2026-11-28-nsh-s4-observation-recovery.md)
