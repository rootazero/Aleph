# Aleph 会话唤醒验收 / Session wakeup verification

- 日期 / Date — 2026-12-03
- 分支 / Branch — `refactor/loop-capability`
- 基线 / Base — `cce18bfd2`
- 设计 / Design — [Session wakeup Capability design](../specs/2026-12-03-loop-capability-design.md)
- 步骤 / Journey — [Gateway and Panel QA](../../../qa/nsh_s2_shell/README.md#session-wakeups--会话唤醒)

## 验收环境 / Test environment

Linux release-profile Gateway 构建提交为 `06e049fc7`，启用 `bundled-web-panel`。可执行文件 SHA-256 为 `f7227347408f1b39be5e404623292d94e074ee35ac420f856f08f8fed1b589c9`。扩展 Gateway 回执为 `aleph-wakeups-qa-3k9sjpv2/report.json`，Chromium 回执、V1 记录与截图位于 `aleph-wakeups-qa-o43o7pd8/`。开发版对照快照为 `647041c94`，扩展 Gateway 回执为 `aleph-wakeups-qa-ghxmvjj8/report.json`。 / The Linux release Gateway was built at `06e049fc7` with `bundled-web-panel`. The SHA-256 above identifies the executable. The extended Gateway receipt and Chromium artifacts use the run IDs above. The earlier dev-profile comparison uses product snapshot `647041c94`.

Linux 隔离 HOME 启动真实 Gateway，使用本地可控模型、真实 Sandbox 和 Subagents companion、已验证的配对调用方，以及共享 TSX Panel 的实际 Web 包。Desktop 控制经真实 Unix socket 通过 V1 帧往返，并重放相同幂等键。模型夹具用屏障控制长请求与中断，SQLite 和会话日志用于读取持久结果。 / The Linux journey starts the real Gateway in isolated homes with a controlled local model, real Sandbox and Subagents companions, verified paired callers, and the packaged shared TSX Panel. Desktop control uses the real Unix-socket V1 framing and replays an identical idempotency key. Model barriers control contention and interruption. SQLite and session journals provide persisted readback.

## 已验证行为 / Observed behavior

| 范围 / Area | 检查 / Check |
|---|---|
| 同会话 / Same session | 固定唤醒保留原会话上下文。手动轮次持有准入槽期间，跨多个周期累计零次准入，释放后合并为一次。 / A fixed wake retains conversation context. Several due periods admit zero turns while a manual turn holds the slot, then coalesce into one wake after release. |
| 身份和恢复 / Identity and recovery | 创建者可以控制实例，另一成员被拒绝。暂停状态和实例标识重启后保留。对运行中 Gateway 执行强制终止后，已准入的次数保留，令牌用量不确定时进入暂停并要求显式确认预算。 / The creator controls the instance and another member is denied. Pause and instance identity survive restart. A forced Gateway exit preserves the admitted iteration, and uncertain usage pauses a token-bounded loop pending explicit budget confirmation. |
| 模型节奏 / Model pacing | 模型提交下一次延时。两次唤醒按日志中的本次运行精确结算 15 个令牌，期间插入的手动轮次不计入唤醒预算。 / The model sets the next delay. Two wakes settle exactly 15 tokens from their run journals, excluding an interleaved manual turn. |
| 任务和流程 / Tasks and workflow | 现有终态在订阅时直接读取。订阅后完成又重开的任务仍产生一次唤醒。两个工作流阶段按前置硬依赖运行，完成结果唤醒原会话。 / A preexisting terminal task is read back at subscription. A task completed and reopened after subscription still produces one wake. Two ordered stages run with a hard dependency and their settlement wakes the original session. |
| 进程 / Process | 真实后台命令先触发一次无输出唤醒，再触发一次成功唤醒。另一个命令触发一次失败唤醒。 / A real background command produces one inactivity wake followed by one success wake. A second command produces one failure wake. |
| 子 Agent / Subagents | 两个独立工作项到达本地模型，子上下文分开，父会话仅收到一次聚合唤醒。 / Two independent native items reach the controlled model in separate child contexts, followed by one aggregate wake in the parent session. |
| Cron | `/cron manage create`、`cron.list`、`/cron manage run`、`cron.runs` 使用同一持久作业，模型请求落在独立作业会话。 / These faces observe the same durable job, with the model request in a separate job session. |
| Panel | 打包 Web App 经已配对的 V1 创建、暂停、恢复、编辑和停止同一实例。刷新后仍显示已修改的提示词。记录唯一幂等键、已提交的状态事件和回读。 / The paired packaged Web App creates, pauses, resumes, edits, and stops one instance over V1. A refresh reads back the edited prompt. The journey records unique idempotency keys and committed invalidation. |

## 自动检查 / Automated checks

- 共享 Panel 全量测试复跑 206/206，App 目标测试 120/120，Web host 50/50。首次全量运行 205/206，Extensions 的延迟事件测试超时，单独复跑该模块 13/13。 / The full shared Panel test rerun passed 206/206, the targeted App suite passed 120/120, and the Web host suite passed 50/50. The first full Panel run reached 205/206 after an Extensions delayed-settlement timeout. The focused module rerun passed 13/13.
- Rust 集成测试通过。Cron 44 项通过、2 项自动忽略，Gateway 会话唤醒 1 项通过。该轮覆盖截至 `54b8175f7` 的产品代码。后续 `11296aca2` 通过 Core、Gateway 二进制、Cron、会话唤醒和恢复协调器测试目标的编译检查。所有测试目标的检查遇到基线已有的 `panel_project_context` 重复测试模块。 / The Rust integration run passed 44 Cron tests (2 ignored) and 1 Gateway wakeup test on the earlier product snapshot. The selected build check passed for Core, the Gateway binary, and the Cron, wakeup and recovery coordinator test targets at `11296aca2`. The all-target check reached a duplicate `panel_project_context` test module already present at the base.
- Core 全量单测最初两次构建在 19 GiB Linux 主机上触发内核 OOM。补测使用单个 Cargo job、仅对 Core 去掉调试信息，并在编译期间加挂临时 swap。首次成功构建也补齐了 `LoopWakeupChanged` 在网关事件可见性测试中的分类。 / The first two Core library test builds hit the kernel OOM killer on the 19 GiB Linux host. The follow-up used one Cargo job, omitted debug info for Core only, and enabled temporary swap during compilation. The first successful build also added the `LoopWakeupChanged` classification to the Gateway event visibility tests.
- RPC 与工具接线检查通过。配置审计的两个未接线类型、事件审计的 `SubAgentTreeUpdate`、Capability 审计的 `projected_channels`，以及 781 条文档审计失败，均在 `cce18bfd2` 基线复现。受本分支影响的当前入口与文档链接单独核对。 / RPC and tool wiring checks passed. Comparison with `cce18bfd2` reproduced the two inert configuration types, the `SubAgentTreeUpdate` event issue, the `projected_channels` capability failure, and the 781 documentation findings. The branch's active routes and documentation links were checked directly.

## 独立审查 / Independent review

首轮审查发现两处影响正确性的边界。任务完成后立即重开可能覆盖终态，因此 CoordTask 事务现在保留精确实例和版本的终态证据。会话累计计数会吸收并发手动轮次，因此用量从匹配的 run 日志区间结算。扩展旅程分别覆盖了这两条路径。 / The first review found that a reopened task could overwrite terminal evidence and that session-wide deltas could charge manual turns. The CoordTask transaction now retains terminal evidence by incarnation and revision, and usage is settled from matching run journal intervals. The extended journey exercises both paths.

接线复审补上事件源撤销和批量装配冲突。任务通知从已捕获的注册、所有权和提供者代次取得准入，再写入唤醒记录。Runtime 批量装配遇到冲突会拒绝整组，并撤销本次创建的处理器。 / The wiring review added event-source withdrawal and atomic mount conflict handling. A task notification gains admission against its captured registration, owner and provider generation before persisting a wake. A conflicting Runtime group rejects the whole mount and rolls back the handlers created by that attempt.

新增撤销用例在旧 Gateway 上复现了一次错误唤醒。同一用例在发布版确认撤销之后的任务完成产生零次唤醒，重启后该订阅仍为 `source_withdrawn`。崩溃恢复用例与撤销用例分别使用各自的会话，以分别验证预算确认与来源租约。 / The previous Gateway wrongly admitted one wake in the withdrawal regression. The same test on the release Gateway observed zero wakes when the task completed after revocation. The subscription remained `source_withdrawn` after restart. The crash recovery and source withdrawal cases use separate sessions to exercise the budget confirmation and source lease independently.

### Linux 原生窗口补测 / Linux native window follow-up

Linux Wayland 会话中的 NSH 0.7.2 宿主打开真实 GTK 主窗口，通过同账户 Unix Desktop IPC 连接上文的发布版 Gateway。通过 AT-SPI 创建 `5m` 固定唤醒、编辑提示、刷新并重新打开详情，再暂停、恢复、停止。Core 回读保持同一实例 ID 和固定 cadence，修订号依次为 1 至 5，窗口最终显示 `Status · stopped`。回执与截图位于 `linux-native-wakeups-20261203-124709/`。宿主 SHA-256 为 `65c540f877a0afe5e23cd7d9508231f38380dfa13a2d20b7bd938b66297370b7`。 / The NSH 0.7.2 host opened a real GTK window in a Linux Wayland session and connected to the release Gateway above over same-account Unix Desktop IPC. AT-SPI created a fixed `5m` wakeup, edited its prompt, refreshed and reopened its details, paused, resumed, and stopped it. Core returned the same instance ID and cadence at revisions 1 through 5, and the window finally showed `Status · stopped`. The run directory contains the receipt and screenshot. The SHA-256 above identifies the host.

[Linux 窗口测试脚本 / Linux window driver](../../../qa/nsh_s2_shell/verify_loop_wakeups_native_linux.py)

### Core 全量补测 / Full Core library follow-up

用 `cargo --config profile.dev.package.alephcore.debug=0 test --locked -j 1 -p alephcore --lib --no-run --message-format=json` 取得测试二进制。运行使用独立的短路径 HOME 和临时目录、真实 Rust 工具链路径、四个测试线程和 32 MiB 的测试线程栈。 / The command above produces the Core library test binary. The run uses a separate short-path HOME and temporary directory, an explicit Rust toolchain path, four test threads, and a 32 MiB test thread stack.

首轮 `8b78826bf` 构建注册了 21,496 项。21,371 项通过，88 项失败，36 项忽略。Browser Provider 空闲测试单独执行仍超时。最小 Tokio 对照显示，测试持有 `watch::Ref` 时，关闭阶段对同一通道调用 `send_replace` 会阻塞。`43221fe86` 先取布尔值并释放读快照，再关闭夹具。`1130a238b` 修复 `/loop` 对工具 schema 字节预算的回归，并补齐本分支新增的命令、RPC、会话日志读者、来源广播与 Telecom 持久写入的检查登记。 / The first `8b78826bf` build registered 21,496 tests. It recorded 21,371 passes, 88 failures and 36 ignored cases. The Browser Provider idle test also timed out in isolation. A minimal Tokio probe showed that `send_replace` during shutdown blocks while the test retains a `watch::Ref` on the same channel. Commit `43221fe86` releases the snapshot after extracting the boolean, before shutting down the fixture. Commit `1130a238b` restores the tool schema budget and classifies the branch's new command, RPC, journal reader, origin fanout, and Telecom persistence entries in the existing checks.

复测在 19 GiB 主机上使用 20 GiB 临时 swap，编译期间采样到 `rustc` 峰值驻留内存 14.46 GiB、峰值 swap 10.30 GiB，系统最低可用内存 1.33 GiB。之前挂起的 Browser Provider 用例单独通过。定向复测 105 项通过，其中 `looping::` 52 项全部通过，schema 字节预算、会话日志读者、Telecom 来源和广播检查也通过。唯一失败是通用 RPC 清单仍登记六个已移除的 RPC。使用基线 `cce18bfd2` 的源码和同一检查重现了这六个条目。`2262bd063` 补充的原生子 Agent 工作目录断言晚于全量测试二进制的源码快照，使用仓库原有源码扫描器独立运行通过。 / On the 19 GiB host, the rerun used 20 GiB of temporary swap. Compilation samples showed a `rustc` peak RSS of 14.46 GiB, peak swap usage of 10.30 GiB, and at least 1.33 GiB of system memory available. The formerly hanging Browser Provider test passed in isolation. The focused run passed 105 tests, including all 52 `looping::` tests and the schema budget, session journal reader, Telecom origin, and origin fanout checks. Its sole failure concerned six retired RPC names still listed in the general census. The same check found the same six names in baseline `cce18bfd2`. Commit `2262bd063` added a native child workspace assertion after the full test binary's source snapshot was taken. That assertion passed separately with the repository's source scanner.

`43221fe86` 的全量二进制执行完全部 21,496 项，21,379 通过、81 失败、36 忽略，耗时 405.73 秒，退出码 101。此前挂起的用例在全量中也通过。保留全量日志 `core-guard-recheck-tests.log`、定向日志 `core-guard-recheck-focused.log` 和基线复现 `core-base-scans/method-scan.log`。另有三项源码形状检查在 `cce18bfd2` 单独复现。余下失败尚未逐项归因。本轮新增失败的 Extensions 投影用例单独执行时仍触发测试夹具的配置写入保护，策略修订用例单独复跑通过。全量结束后临时 swap 已卸载并删除，主机只保留原有 512 MiB swap。 / The `43221fe86` binary finished its run of all 21,496 registered tests in 405.73 seconds with exit code 101. It reported 21,379 passes, 81 failures, and 36 ignored cases. The previously hanging test passed in the full run too. The run retains the full and focused logs, plus the baseline RPC reproduction. Three other source-shape checks also reproduced against `cce18bfd2`. The remaining failures have partial attribution. In isolation, the newly failing Extensions projection test still reached the fixture guard against writing the config file, while the strategy revision test passed. The temporary swap was turned off and removed after the run, leaving the host's original 512 MiB swap.

## 验收范围 / Verification scope

实测覆盖 Linux Gateway、Chromium Web Panel、Linux Desktop V1 socket 和 Linux GTK 原生窗口。macOS 与 Windows 各自使用对应的平台验收 prompt。 / The live tests cover Linux Gateway, Chromium Web Panel, the Linux Desktop V1 socket, and the Linux GTK window. macOS and Windows use their respective platform prompts. [macOS](../prompts/2026-12-03-session-wakeups-macos.md) · [Windows](../prompts/2026-12-03-session-wakeups-windows.md)

事件源代次由当前 Gateway 持有。撤销一旦被协调器观察并写入 SQLite，关闭状态可跨重启保留。若进程在观察前退出，重启会重新解析已配置的运行时来源。 / Each Gateway owns its event-source generation. Withdrawal survives restart once the coordinator observes it and commits the closed state to SQLite. If the process exits before observation, startup resolves the configured runtime source afresh.
