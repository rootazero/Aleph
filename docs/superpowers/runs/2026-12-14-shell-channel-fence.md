# #26 通道送达取消复验 / Channel delivery cancellation verification

2026-12-14 · `codex/shell-channel-fence` · 基线 / Baseline `9fdc9c0fec` · [送达记录 / Previous delivery report](2026-12-14-shell-channel-delivery.md) · [续办记录 / Follow-up](2026-12-14-shell-authority-followup.md)

## 调用链 / Call chain

1. `dispatch` 在 Bash 准入时将实时来源绑定到原入站回执。`IngressReceipt::shell_delivery` 恢复原会话和回复目标，`ShellIngress::admit` 在送达效果点复核原实例、入站谱系、已认证用户、会话和实时策略。`Publication` 跟踪发布轮次与确认，`publish_channel_instance` 变更实际实例，旧实例在实时准入时失效。 [Bash 调度 / Bash dispatch](../../../src/tools/scoped/dispatch.rs) · [入站回执 / Ingress receipt](../../../src/gateway/channel_registry/binding/ingress.rs) · [权限来源 / Authority source](../../../src/gateway/execution_engine/shell_authority.rs) · [发布 / Publication](../../../src/gateway/channel_registry/publication.rs) · [实例 / Instances](../../../src/gateway/channel_registry/instances.rs)

   Bash admission binds the live source to the original ingress receipt. `IngressReceipt::shell_delivery` recovers the original conversation and reply target. `ShellIngress::admit` checks the original instance, ingress lineage, authenticated user, session and current policy at the effect boundary. `Publication` tracks publication rounds and acknowledgments. `publish_channel_instance` changes the active instance, and live admission fences the previous instance.
2. 审批适配器把受限请求路由到 `ChannelApprovalBridge::request_for_tool`。原生卡片通过 `LiveDelivery::run` 逐次轮询复验，文本审批走 `send_guarded_reply`。通道确认后才发布 Gateway 镜像。取消等待时由既有注册接收端删除对应代次，镜像通过 `ApprovalExpired` 关闭对应卡片。正常解决和超时沿用现有终态。 [审批适配器 / Approval adapter](../../../src/approval/adapters.rs) · [通道审批 / Channel approval](../../../src/exec/approval/channel_bridge.rs) · [注册代次 / Registration generation](../../../src/exec/manager.rs)

   The approval adapter routes restricted requests to `ChannelApprovalBridge::request_for_tool`. Native cards recheck live authority at each poll of `LiveDelivery::run`. Text approvals use `send_guarded_reply`. The Gateway mirrors the card after channel confirmation. If the wait is cancelled, the existing registration receiver removes its generation and `ApprovalExpired` closes the matching mirror card. Normal resolution and timeout retain their existing terminal events.
3. 非流式受限回复经 `send_receipt_reported`、`send_guarded_reply`、`admit_bound_send` 进入 Feishu `call_guarded_send`。流式 `submit_reply` 对打开、快照及结束分别取回来源，通过 Feishu `stream_call` 进入同一个 IPC 写入器。取消唤醒已停在写入或刷新的写入器。首字节前丢弃该帧并保留连接。已经开始写入且尚未离开写入器时，取消关闭连接以防续写，保留可能已写入的判定。受限回复仍只在内存中排队。普通回复保留原入站谱系与积压队列语义。交互式 Shell 继续要求配对的个人 Panel。 [普通回复 / Ordinary replies](../../../src/gateway/channel_registry.rs) · [送达任务 / Delivery task](../../../src/gateway/channel_registry/binding.rs) · [流式回复 / Reply stream](../../../src/gateway/channel_registry/binding/reply_stream.rs) · [Feishu 适配层 / Feishu adapter](../../../src/gateway/interfaces/feishu/bound.rs) · [IPC 写入器 / IPC writer](../../../crates/aleph-feishu-provider-ipc/src/duplex.rs)

   Restricted non-streaming replies follow `send_receipt_reported`, `send_guarded_reply` and `admit_bound_send` into Feishu `call_guarded_send`. Streaming `submit_reply` retrieves the source for each open, snapshot and settle, then Feishu `stream_call` reaches the same IPC writer. Cancellation wakes the writer while it is waiting to write or flush. Cancellation before the first byte skips the frame and preserves the connection. Once bytes have started and the frame is still in the writer, cancellation closes the connection to stop resumption and preserves the possibly-written classification. Restricted replies stay in memory. Ordinary replies retain their original ingress lineage and backlog behavior. Interactive Shell still requires an eligible paired personal Panel.

## 离线验证 / Offline validation

测试使用当前任务树下的 `target/shell-channel-fence`，设置 `CARGO_NET_OFFLINE=true`，采用 `cargo test --locked -j2`。每组先运行 `--list`。Core 测试设置 `RUST_MIN_STACK=134217728`。

Tests used `target/shell-channel-fence` under this worktree, `CARGO_NET_OFFLINE=true` and `cargo test --locked -j2`. Each group ran with `--list` first. Core tests used `RUST_MIN_STACK=134217728`.

- 写入器修复前，两个新增 IPC 用例均失败。首字节前取消流式快照，后续普通帧无法写出。非流式发送等刷新时被取消，IPC 连接未在测试期限内关闭。 / Both new IPC tests failed before the writer fix. Cancelling a stream snapshot before the first byte blocked a later ordinary frame. Cancelling a non-streaming send during flush left the IPC connection open past the test deadline.

- 飞书 IPC 修复后，12 项测试全部通过。审批取消修复前的 Core 构建因资源压力被终止，未取得该用例的失败日志。集成分支在审批镜像过期前进一步保证注销原代次。 / All 12 Feishu IPC tests passed after the fix. Memory pressure interrupted the pre-fix Core build, so the approval case has no recorded failing run. The integration branch also unregisters the original generation before publishing mirror expiry.

## 未覆盖边界 / Remaining boundaries

本轮使用 macOS 本地假传输及 IPC。真实服务的远端提交、已发送帧的服务端行为、其他适配器的传输取消、以及仅撤销来源时一个不主动唤醒的传输何时恢复轮询，均未取得实测证据。审批过期仅更新本地镜像。远端若已经收到卡片，其旧回复仍受注册代次与实时准入限制。本轮未进行外部发送、远程操作或凭据访问。

This run uses local macOS transport and IPC fixtures. Remote commitment, service behavior for bytes already sent, transport cancellation in other adapters and the time to re-poll a parked transport on source revocation alone remain unverified. Approval expiry updates the local mirror. If the remote service already received a card, its old reply remains subject to registration generation and live admission. This run performed no external sends, remote operations or credential access.
