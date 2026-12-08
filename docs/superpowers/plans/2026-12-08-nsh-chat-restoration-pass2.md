# NSH Chat 第二轮恢复实施计划 / Second-pass NSH Chat restoration implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标 / Goal**　补齐 `4cc118298` 中可核对的 Chat 工作流，并在现有 NSH Panel 中验收。 Restore the Chat workflows verified at `4cc118298` and exercise them through the shared NSH Panel.

**架构 / Architecture**　NSH 复用共享控件与 Gateway SDK。Core 持有团队事务、运行准入和待领取草稿。 NSH reuses the shared controls and Gateway SDK. Core owns team transactions, run admission, and recoverable drafts.

**技术栈 / Tech stack**　Rust、SQLite、TypeScript、原生 NSH 0.8.0、Desktop IPC、Web v1。 Rust, SQLite, TypeScript, native NSH 0.8.0, Desktop IPC, and Web v1.

**设计 / Spec**　[第二轮恢复设计 / Second-pass restoration design](../specs/2026-12-08-nsh-chat-restoration-pass2-design.md)

## 全局约束 / Global constraints

- 在 `.worktrees/nsh-chat-restore-round-2` 的 `codex/nsh-chat-restore-round-2` 推进。历史对照用 `4cc118298`，测量基线用 `9790458dbc`。 Work on `codex/nsh-chat-restore-round-2` in `.worktrees/nsh-chat-restore-round-2`. Use `4cc118298` for historical comparison and `9790458dbc` for measurements.
- Desktop 用真实 Desktop IPC，Web 用现有 Web v1。使用已安装的 NSH 0.8.0。Web v1 响应上限为 1 MiB。 Desktop uses real Desktop IPC and Web uses Web v1. Use NSH 0.8.0. Respect the Web v1 1 MiB response limit.
- 用共享导航行、窗格、列表筛选和弹层。按既定 Capability 策略和作用域处理授权。文档中英双语，代码注释英文。 Reuse shared navigation rows, panes, list filters, and popovers. Apply existing Capability policy and scope. Write bilingual documentation and English code comments.
- 队列草稿包括完整文本和附件。待领取条目有界，生命周期随同一 Core 进程。 Queued drafts include complete text and attachments. Bound pending recoveries and retain them for the same Core process.
- 按用户给定的分派规则并行处理独立交付物。相邻改动共用同一键、同一线协议和同一授权路径，每个文件只指定一个写入者。 Parallelize independent deliverables under the user's delegation rules. Keep neighboring changes on the same keys, wire contracts, and authorization path. Assign each file one writer.

## 审阅重点 / Review focus

| 输入或状态 / Input or state | 测试归属 / Owning test |
| --- | --- |
| 流式文本、附件和草稿共存时执行复制、重试或清除。 / Copy, retry, or clear with streaming text, attachments, and an unsent draft. | 任务 1，输入框与转录。 / Task 1, composer and transcript. |
| 重复选员、伪造不可用 Agent、同一键改写请求以及事务中途失败。 / Duplicate or inaccessible agent, changed request under the same key, or a failed transaction. | 任务 2，团队授权、回执和事务。 / Task 2, team authorization, receipt, and transaction. |
| 待领取内容超过单帧，响应遗失，同一会话有其他用户条目或正在准入。 / Oversize recovery, lost response, another user's entry, or concurrent admission. | 任务 3，队列竞争和分段回读。 / Task 3, queue races and bounded reads. |
| 群聊历史读取期间收到更新，随后切换主体。 / An update arrives during team history load, followed by a principal change. | 任务 4，左栏未读与会话连接。 / Task 4, rail state and connection. |
| 领取期间用户编辑、切换会话或断线且重复领取。 / The user edits, switches conversations, or disconnects and retries during recovery. | 任务 4，草稿交接。 / Task 4, draft handoff. |

## 实施任务 / Implementation tasks

### Task 1: 输入框和时间线 / Composer and transcript

文件 / Files: `interfaces/panel/modules/Chat.tsx`, `interfaces/panel/modules/chat/TranscriptList.tsx`, `interfaces/panel/modules/chat/VoiceOrb.tsx`, `interfaces/panel/App.test.tsx`.

接口 / Interface: `VoiceOrb(props: { reducedMotion: boolean })`, `TranscriptList` 的可选 `retryLastPrompt?: () => void`，保留现有 `sendMessage` 签名。 `VoiceOrb(props: { reducedMotion: boolean })`, optional `TranscriptList` prop `retryLastPrompt?: () => void`, and the existing `sendMessage` signature.

- [ ] 在 `App.test.tsx` 扩充已有 composer 夹具。用 NSH 语音触发器断言打开时采集调用为零。按住 450 ms 后检查录音态、释放及取消。`clearDraftRetainsAttachments` 断言草稿文本清空、附件及历史保持。`retryLastPromptKeepsDraft` 断言同一会话只发送一次历史最后提示，保留编辑中的正文和附件。现有附件所需参数不可重建时检查错误提示和零发送。 Add these assertions to the existing NSH composer fixture.
- [ ] 用 `nsh test interfaces/panel/App.test.tsx --filter 'desktop composer'` 验证新增断言能捕捉旧行为。 Verify the added assertions fail against the existing behavior.
- [ ] 在 `VoiceOrb.tsx` 绘制约 20 px 小球，沿用 `ContextVial.tsx` 的 NSH 绘制、减少动效和清理模式。在 `Chat.tsx` 把待机、录音、准备和转写绑定到现有 Voice 状态。原生触发器保持单一焦点目标。 Implement the roughly 20 px orb and bind its states to the existing Voice controls.
- [ ] 在 `Chat.tsx` 的会话操作里增加 `clearDraft(): void`。清空文本并关闭自动完成菜单，保留附件和历史。 Add the draft action to the existing conversation controls.
- [ ] 在虚拟转录的文本行使用 NSH `Clipboard.writeText`，复用 `GatewayCredentials.tsx` 的回执语义。`retryLastPrompt()` 只挂在最新已完成回复，读取当前会话最后提示，走 `sendMessage` 的会话、幂等和运行准入。当前草稿、先前回复和选中行继续留在原处。 Add copy and retry through the existing platform and send paths.
- [ ] 运行定向 composer、转录回归和 `nsh check interfaces/panel`。三者通过后提交本任务。 Run the targeted composer and transcript tests and NSH check. Commit on success.

### Task 2: 自由选员建群 / Roster-based team creation

文件 / Files: `src/teams/{store,scoped}.rs`, `src/builtin_tools/team/create.rs`, `src/gateway/handlers/tools_invoke.rs`, `src/bin/aleph-server/commands/start/builder/agent_init/tool_catalog_init.rs`. 共用 V1 与方法分类文件在任务 5 统一接线。 Task 5 owns the shared v1 allowlist and method classification files.

接口 / Interface: `teams.create_from_roster({ leader_id, member_ids, team_name?, idempotency_key }) -> { team_id }`. `TeamStore::create_team_with_members(&self, input: NewTeam, member_ids: &[String], auto_name: bool) -> Result<Team>` records the leader as `leader` and each selected agent as `member`.

- [ ] 在团队存储测试增加 `roster_creation_rolls_back_on_member_failure`。在插入团队后让成员写入失败，断言团队、成员和命名标记均未持久化。给固定入口测试成功后能读回组长和各成员，空名触发一次自动命名，拒绝未知字段、重复或不可用 Agent，拒绝不同请求复用同一幂等键。 Add rollback, authorized readback, validation, and same-key replay assertions.
- [ ] 运行 `cargo test --locked -p alephcore --lib roster_creation`，确认新断言缺少实现。 Verify the new assertions exercise missing behavior.
- [ ] 在 SQLite 事务中写入团队及成员。复用现有 owner 和 scope 归属及成员验证。通过 `ScopedTeamStore` 转发领域操作。 Write the team and memberships in one SQLite transaction with existing ownership and scope semantics.
- [ ] 在 `tools_invoke.rs` 中增加固定入口 `handle_create_from_roster`。参数限制为现有 Agent ID、可选组名和幂等键。按 Core `caller_may_act_as_agent` 校验组长和成员。复用团队创建 Capability 的策略与执行记录，以及 `store.rs` 的事务路径。角色提示局限在团队上下文。提交后广播既有目录变更。 Add the fixed handler with policy checks, team-only writes, and post-commit invalidation.
- [ ] 运行团队存储与处理器定向测试。核对成功与重放的 `team_id`，关闭或拒绝 Capability 时零写入，组长 `SOUL.md` 内容保持一致。提交团队领域实现。 Run the targeted store and handler tests. Commit the team implementation.

### Task 3: 等待队列撤回和领取 / Waiting-only withdrawal and recovery

文件 / Files: `src/gateway/busy_queue/mod.rs`, `src/gateway/busy_queue/recovery.rs`, `src/gateway/execution_engine/gate.rs`, `src/gateway/handlers/chat.rs`, `src/bin/aleph-server/commands/start/builder/agent_init/common_handlers.rs`.

接口 / Interfaces:

| 方法 / Method | 请求与结果 / Request and result |
| --- | --- |
| `chat.queue.withdraw` | `{ session_key, run_id, action: "edit" \| "remove", idempotency_key }` → `{ status: "recoverable", recovery_id, byte_len }` 或 / or `{ status: "removed" }` |
| `chat.queue.recovery.read` | `{ session_key, recovery_id, offset }` → `{ offset, data_base64, next_offset }`，末段 / final `next_offset: null` |
| `chat.queue.recovery.ack` | `{ session_key, recovery_id, idempotency_key }` → `{ status: "acknowledged" }` |
| `chat.history` | 增加可选 `recoverable_drafts: Array<{ recovery_id, run_id, byte_len }>`。 / Add optional `recoverable_drafts: Array<{ recovery_id, run_id, byte_len }>`. |

分段返回最多 48 KiB 原始字节。完整草稿用 `{ message, attachments: Array<{ name, mime_type, data }> }`，与 Panel 的上传格式一致。附件 `data` 和每个响应块分别使用 Base64。`byte_len` 按完整 JSON 的 UTF-8 字节数计。精确标识未授权或不存在的资源统一走已有拒绝语义。 The read method returns at most 48 KiB per chunk before Base64 encoding. The complete payload uses `{ message, attachments: Array<{ name, mime_type, data }> }`, the Panel upload shape. Each attachment's `data` and each response chunk use Base64. `byte_len` counts the UTF-8 bytes in the complete JSON. Use existing refusal semantics for inaccessible or missing identifiers.

- [ ] 在 `execution_engine/gate.rs` 测试 `withdraw_panel_draft_races_admission`。准入先获得会话锁时撤回失败，撤回先获得锁时该 run 无法再获准。验证其它 run 不受影响。在 `busy_queue/recovery.rs` 测试 `panel_recovery_reads_full_payload_across_frames`。用 384 KiB 文本和 512 KiB 附件构造超过 1 MiB 的编码结果，断言每段原始字节数 `<= 48 * 1024`，合并结果与输入逐字节相等。增加容量满时保持等待项、错主体拒绝、取回回执重放和重复确认用例。 Add tests for admission parity, bounded reads, ownership, and replay. With 384 KiB of text and a 512 KiB attachment, assert `chunk_len <= 48 * 1024` and exact byte equality after reassembly.
- [ ] 运行 `cargo test --locked -p alephcore --lib panel_recovery` 和 `cargo test --locked -p alephcore --lib withdraw_panel_draft`，确认新增断言覆盖缺失行为。 Verify the tests exercise the missing behavior.
- [ ] 在 `gate.rs` 新增 `ExecutionEngine::withdraw_panel_draft`，参数使用 `SessionKey`、当前验证主体、准确 run ID 和操作。持有与 `register_panel_draft` 强制插入共用的准入锁，在同一队列临界区保留可领取数据并撤回。使用现有取消标记和唤醒。实现按会话有界的恢复存储，领取写入前准备完整可分段数据。 Implement withdrawal under the existing session admission lock and queue critical section. Prepare recoverable data before cancellation.
- [ ] 在 `handlers/chat.rs` 为请求校验规范化的会话键、现有会话授权、`current_session_control_user` 与条目拥有者。保留仅当前主体可见的回执和历史摘要。分页兼容空结果，`ack` 支持同键重放。绑到已初始化的会话运行准入，Core 缺少队列支持时返回现有不可用语义。 Add session and ownership checks, receipts, and history projection. Bind handlers to initialized queue support.
- [ ] 跑通两组定向测试与既有 `busy_queue` 回归。提交 Core 队列实现。 Run the focused tests and existing `busy_queue` regression. Commit the queue implementation.

### Task 4: Chat 左栏与队列控件 / Chat rail and queue controls

文件 / Files: `interfaces/panel/shell/{ChatSidebar,Shell}.tsx`, `interfaces/panel/modules/{Sessions,TeamDetails,Chat}.tsx`, `interfaces/panel/modules/chat/TeamConversation.tsx`, `interfaces/panel/modules/chat/recoverDraft.ts`, `interfaces/panel/modules/chat/draftAttachments.ts`, `interfaces/panel/App.test.tsx`. 与任务 1 共用的文件在其提交后修改。 Apply after Task 1 for any shared files.

接口 / Interfaces: `recoverDraft(sdk, sessionKey, recoveryId, byteLen): Promise<{ message: string; attachments: DraftPayload[] }>`。群聊用任务 2 的固定入口，队列用任务 3 的回执。 The group form and queue actions use the wire contracts from Tasks 2 and 3.

- [ ] 在现有 `App.test.tsx` 增加左栏测试。测试宽屏查找、紧凑返回、折叠、打开群聊、组名可空、请求失败保留输入、同一连接里的未读更新和主体变化时清理。复用会话改名、删除、项目、Hub 和右栏的既有测试入口。 Add fixture coverage for rail navigation, group creation, and unread state.
- [ ] 增加队列控件测试。拥有者才出现 **取回编辑** 与 **移除**。取回响应前新输入或切换会话时，原会话出现待领取条目，当前草稿保持原值。读失败或断线后重试。收齐并成功写入草稿后才调用确认。 Add fixture coverage for owner actions, mid-request edits, handoff, and reconnect.
- [ ] 运行 `nsh test interfaces/panel/App.test.tsx --filter 'Chat'` 检查新增场景初始失败。 Verify the new tests fail against the prior UI.
- [ ] 在 Chat 左栏复用 Sessions 列表和共享行，将当前 Agent、搜索、新对话、群聊和历史放在同一个可导航窗格。群聊行复用既有预览、改名及解散。按获准事件更新未读，成功读取当前历史才清除已读范围。使用 NSH 锚定表单和现有名册，提交时用稳定幂等键，成功跳转到 `team_id`。 Wire the shared rail, group actions, and authorized event-driven unread state.
- [ ] 在 `recoverDraft.ts` 逐段读取，校验 offset、总长度和附件结构。`Chat.tsx` 复用会话草稿和附件容器。等待 Core 回执后更新队列。恢复动作校验主体、会话及草稿版本，提交本地草稿后确认领取。复用现有 UI 按钮和消息提示。 Wire bounded recovery and caller-owned queue controls into the existing draft lifecycle.
- [ ] 运行 Chat 和 Teams 定向回归以及 `nsh check interfaces/panel`。提交 Panel 侧栏和队列接线。 Run targeted regressions and commit the Panel wiring.

### Task 5: 接线、真实 Gateway 验收与参考文档 / Integration, live QA, and references

文件 / Files: `src/gateway/{lane,method_admin,method_visibility,method_census}.rs`, `src/gateway/server/connection/{mod,rpc}.rs`, `qa/nsh_s3_chat/run.py`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,GATEWAY,TRANSCRIPT_RENDERING}.md`, `docs/superpowers/runs/2026-12-08-nsh-chat-restoration-pass2-verification.md`.

- [ ] 在现有 V1 测试固定四条新增 RPC 的方法准入、身份和负载。Legacy `teams.create` 与通用 `tools.invoke` 继续受现有 V1 拒绝断言保护。用现有 payload fingerprint 回执路径约束重放，缓存读取校验当前主体和连接授权。读取分段走查询 lane，撤回、确认及创建走 mutation lane。 Pin the four new RPCs and keep the existing v1 legacy-method denials under test. Bind mutation replay to request identity and payload. Classify chunk reads as queries and mutations as writes.
- [ ] 运行 `cargo test --locked -p alephcore --lib gateway::server::connection`、`cargo test --locked -p alephcore --lib method_census`、`cargo test --locked -p alephcore --lib method_visibility` 和 `just panel-tsx-test`。确认路由、旧模块、NSH 以及 Web host 回归通过。 Run connection, method classification, NSH, and Web host regressions.
- [ ] 用 `just panel-tsx-bundle panel-tsx-web`、`cargo build --locked --bin aleph-server`、`cargo build --locked -p aleph-nsh-shell --features tsx-panel` 构建当前检出。运行 `qa/nsh_s3_chat/run.py --rich --continuity` 的真实 Gateway 回放，复用现有 macOS 录制和 AX 工具。扩充回放以核对 Hub、选员、队列、右栏、剪贴板和语音触发器。按 `qa/nsh_voice/README.md` 核对真实音频，按 `qa/nsh_s2_shell/README.md` 核对团队详情。 Build and replay the current checkout with the existing isolated native and Web QA paths.
- [ ] 以相同构建配置在本机复跑 `9790458dbc` 与实现提交。用原 QA 时间戳报告适用共享操作的 p50、p95 和样本量，核对队列 RPC 数、产物字节与相同范围的源码行数。新操作基线标为「缺少入口」。实机未覆盖的平台或情形按实际阻塞记录。 Report matched p50, p95, sample counts, RPC counts, artifact sizes, and source counts. Record unavailable baseline controls and device coverage precisely.
- [ ] 校正以上四份 reference。记录旧版「清除草稿」与现行清空历史的区别、NSH 0.8.0 的实际检出与过往迁移评估版本。按用户要求提交交付记录并完成独立整体验收。 Correct the references, record the observed version and behavioral differences, and commit the verified branch.
