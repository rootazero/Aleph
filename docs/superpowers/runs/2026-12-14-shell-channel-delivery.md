# Shell 通道审批与后台送达复验 / Live Shell channel approvals and background delivery

2026-12-14 · #26 · `codex/shell-authority-next-delivery` · 回执代码 / Code under test `9b2245f84e`、`6c8e40a2c0` · [上轮记录 / Previous run](2026-12-14-shell-authority-live.md) · [批准计划 / Approved plan](../plans/2026-12-13-shell-authorization-handoff.md)

## 边界 / Effect boundary

Shell 文本审批、超时通知和独立后台 Bash 完成的最终回复沿用原入站回执。发送需要原通道实例、会话、账号和权限来源仍有效，并使用回执的会话和回复目标。后续发送及限流重试会复验，受限消息缺少可序列化的实时来源，因此不进入持久队列。Telegram 原生审批卡在适配器每次被轮询时复验。若传输状态为可能已送达，受限 Telegram 发送不重放。收到旧审批卡的回复也不能释放另一条相同参数的审批。所有等待都在来源锁释放后进行。

Text approvals, timeout notices and the final channel reply from an independent background Bash completion retain the original ingress receipt. Sending requires the original channel instance, session, account and authority to remain current and uses the receipt's conversation and reply target. Later sends and rate-limit retries recheck the source. Restricted messages stay out of the durable queue because their live source cannot be serialized. Native Telegram cards recheck at each adapter poll. Guarded Telegram sends with uncertain delivery are discarded without replay. A response to a retired card cannot release another pending approval for the same arguments. Waits run after releasing source locks.

Feishu IPC 队列只持有实时复验回调。写入端在每次写入或刷新前复验。首字节前撤销可丢弃该帧并保留连接。部分写入后撤销会关闭连接，并保留可能已写入的结果。通道审批在受限卡片确认送达后才镜像到 Gateway，失效时不会转发到操作员审批。普通非受限审批继续使用现有回退路径。通道守卫依据原入站回执判定，未添加社交通道交互权限。

The Feishu IPC queue carries a live revalidation callback. The writer checks it immediately before each write or flush. Revocation before the first byte drops the frame and preserves the connection. Revocation after a partial write closes the connection and preserves the possibly-written outcome. The Gateway mirrors a restricted approval only after the channel confirms delivery. A restricted approval failure stops at its original channel. Ordinary approvals retain their existing fallback. The channel check uses the original ingress receipt and adds no interactive social-channel grant.

## 离线验证 / Offline verification

- 在保留原 IPC 写入行为、仅接入调用入口的对照中，队列阻塞后撤销和部分写入后撤销两个用例均失败。修复后 Feishu IPC 库 10 项通过，两个竞态用例连续复跑 5 轮均通过。 / Both IPC race tests failed with the original writer behavior behind the new entry point. All 10 Feishu IPC library tests passed with the fix. The two race tests passed in five consecutive reruns.
- 已编写 Core 定向用例，覆盖原生审批传输等待后撤销、旧卡片回复隔离，以及原始入站回执的有效送达、限流重试、撤销、同名替换和 admission 关闭。首次 Core 编译因宿主资源争用被停止。后续 macOS 构建 `efe629ea28` 的通道套件逐名确认了下方三个用例通过。测试通道与 IPC 均使用本地假传输。 / Focused Core cases cover revocation during native approval delivery, isolation between old and fresh cards, and authenticated ingress for live delivery, rate-limit retry, revocation, same-name replacement and admission closure. The initial Core build was stopped during host resource contention. The subsequent macOS channel suite at `efe629ea28` passed all three named tests below. Channel and IPC fixtures use local fake transports.

```bash
CARGO_NET_OFFLINE=true cargo test --locked -p aleph-feishu-provider-ipc
CARGO_NET_OFFLINE=true RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=1 shell_channel_rechecks_source_while_ordinary_replies_keep_lineage native_channel_approval_rechecks_revocation_after_transport_wait retired_shell_approval_cannot_resolve_a_fresh_identical_card
```

## 未覆盖边界 / Remaining boundaries

首次使用 Bash 后，这一轮的模型回复、流式快照和结束消息都携带同一来源。后台完成通知沿用原入站回执。受限审批只走带来源的请求器，不再向全局插件发送审批通知。参见[续办记录](2026-12-14-shell-authority-followup.md)。

Once Bash is used, subsequent model replies, snapshots and stream settlement for that turn carry the same source. Background completion retains the original receipt. Restricted approvals use the guarded requester without global plugin fan-out. See the [follow-up report](2026-12-14-shell-authority-followup.md).

旧版持久队列中的纯文本审批缺少独立标记和实时来源，保留原记录。已交给 Feishu Provider 或 Telegram HTTP 客户端的请求，仍需调用端与服务端证据才能确认远端提交。本轮未向真实通道或外部 API 发送消息。

Legacy plain-text approvals lack a marker and a live source. Existing durable rows remain in place. Requests handed to the Feishu Provider or Telegram HTTP client still need client and service evidence of remote commitment. This run sent no real channel messages or external API requests.
