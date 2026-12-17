# 配对 Shell 基线差距 / Paired Shell baseline gaps

Debian-test, 9b4680d629, UID 1001, Work, protocol 5, systemd delegated groups. 已核对 `--list` 和 `--ignored --list`，每个用例在独立进程中运行。原始断言、30 秒外围时限和 5 秒终态时限全部保留。 / Checked both inventories and used a separate process per case. The original assertions, 30 s outer limit and 5 s terminal wait remain intact.

|样本 / Sample|结果 / Outcome|
|---|---|
|batch5 原程序 / original|固定消费者 3/3，Panel 1/31，只有 eof-demote 通过，30 次外围超时。 / Consumer 3/3, Panel 1/31. Only eof-demote passed. 30 outer timeouts.|
|free1 确认卡片后再撤销 / wait for card before mutation|10/30, 8 Killed, 2 Done(137), 20 Done(0) failed Killed assertion|
|frozen1 仅冻结被测子组 / hold only the delegated job|30/30, 28 Killed, 2 Done(137)|
|livea/liveb 详细时序 / detailed traces|撤销 4 Done(0)、2 Killed，主动结束子进程 2 Done(137)。 / 4 Done(0), 2 Killed on stop and revocation, 2 Done(137) on induced child exit.|
|icea/iceb 详细时序 / detailed traces|撤销 6 Killed，主动结束 2 Done(137)。 / 6 Killed, 2 Done(137).|

`tests/paired_shell_gateway.rs` 只轮询一次就等待卡片。`src/gateway/execution_engine/shell_effect.rs` 先 await 会话守卫，首次 Pending 可早于审批发布。探针改为驱动至收到同一审批后暂停。普通路径在首次拒绝后重新激活账户，仍被拒绝，但命中工具资格检查的通用错误，未满足预期的 Stale。 / One poll can yield during session admission before the approval is emitted. The probe drove the future until receipt of the matching card and then parked it. Reactivation still denied the original operation through the generic tool eligibility check, failing the Stale assertion.

`src/sandbox/shell_lifecycle.rs` 在本地设置取消并丢弃写端。跨进程 Cancel 到达 Provider 要经过异步队列。`crates/aleph-sandbox-provider/src/sandbox/platforms/common.rs` 优先检查退出。四次退出先被选中，后到的取消没有改变 Done(0)。两次取消先被选中，回收也读到退出 0，却发布 Killed。冻结组收到信号 9。`src/builtin_tools/process_registry.rs` 依据回收确认和 stopped 位发布终态，Done 进入正常广播，Killed 唤醒等待者但不广播正常完成。 / Local cancellation and writer disposal race with delivery of the queued Cancel. The provider checks exit first. In four runs it selected an exit before receiving cancellation. In two it selected cancellation, reaped status 0 and published Killed. Frozen jobs received signal 9. The registry uses confirmed reaping and the stopped flag. Only Done entered normal completion broadcast. This observation covers the registry and broadcast boundary, not rendering by a desktop client.

`fifo1`、`fifo2` 核对 `/records` 与 jq 打开描述符的设备、inode 和 FIFO 类型，只轮询不读数据。六次撤销先观察到 HUP 且队列为空，之后 279–2939 µs 观察到进程退出。两次主动退出先观察到 pidfd 就绪，457 和 598 µs 后观察到 HUP。八次输入均被拒绝，复读终态一致，子组无残留。 / A non-consuming observer matched the FIFO by device and inode. HUP with no queued bytes preceded observed exit by 279–2939 µs in six revocations. Both induced exits preceded HUP by 457 and 598 µs. These are observation intervals, not syscall times. All eight denied the pending input, repeated the same terminal state and left no job group.

保留早期 SSH 会话中断、共享路径权限拒绝、首版错误观察 stdin、普通路径失败及全部失败断言。原始未插桩超时与插桩后的终态失败分列。 / Preserve session loss, installation trust rejection, initial probes observing null stdin, normal-path failure and every failed assertion. Keep outer timeouts separate from terminal failures after synchronization.
