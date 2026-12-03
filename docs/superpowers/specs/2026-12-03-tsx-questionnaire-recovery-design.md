# TSX 问卷恢复反馈 / TSX questionnaire recovery feedback

## 目标 / Goal

TSX Panel 已在桌面和 Web 共用问卷与选项预览。一次 `clarification.pending` 读取失败后，下一次当前快照读取成功应撤下该错误提示。用户仍需看到提交或取消结果未获确认的说明，并决定是否再次操作。

The desktop and web TSX Panel already share the questionnaire and option previews. After a failed `clarification.pending` read, a successful read of the current snapshot clears the read error. Users still see feedback when submission or cancellation was unconfirmed and decide whether to act again.

## 方案 / Approaches

- **分别记录读取错误和写入反馈 / Track read errors and write feedback separately.** 读取失败时优先显示可重试的错误。当前读取成功后，恢复显示仍有效的写入反馈。TSX 控制器多持有一个布尔状态，沿用现有问卷组件、Capability 和 RPC。 / A retryable read error takes precedence while the read fails. A successful current read reveals any remaining write feedback. This adds one boolean to the TSX controller and keeps the existing questionnaire, capability, and RPCs.
- **每次读取成功都清空提示 / Clear all feedback after each successful read.** 仍待答的快照无法证实前次写入发生了什么，这样会提前移除需要用户查看的写入反馈。 / A still-pending snapshot does not establish what happened to the previous write, so this could remove feedback the user needs to see.
- **扩展答案批注 / Add answer notes.** 批注适用于传递选择理由，需要扩展答案和工具回执契约。已选定本轮保留现有预览，将改动集中在反馈恢复。 / Notes carry the user's rationale and require changes to the answer and tool-result contracts. The selected scope keeps the existing previews and repairs feedback recovery.

## 行为与验证 / Behavior and verification

- 当前快照成功对账时清除读错，包括快照为空时。失效会话、连接或被替代的读取结果沿用现有守卫。重试读取沿用现有入口。 / Clear the read error after reconciling a current snapshot, including an empty snapshot. Existing guards cover stale sessions, connections, and superseded reads. Reuse the existing read retry.
- 请求写入保持由用户发起。读错及恢复不改动请求 ID、题目守卫、选项预览或同一请求的草稿。 / Writes continue to originate from users. Read failures and recovery leave request and question guards, option previews, and same-request drafts intact.
- 回归测试覆盖写入结果不明后紧接读取失败，再经手动重试成功对账。确认读取提示清除、写入提示保留、复核草稿保留，并核对原写入只发送一次。另覆盖通知触发的空快照撤下纯读取错误。 / Cover an unconfirmed write followed by a read failure and a successful manual retry. Verify that read feedback clears, write feedback and draft review remain, and the write was sent once. Also cover a notification-triggered empty snapshot clearing a standalone read error.
