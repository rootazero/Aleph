# Shell #43 Windows 作业回收与 Git 终态回执 / Windows job reaping and Git terminal receipts

基线 `91e22d2a7b71d6b3c5fcac8ca82524fe8c48fe45`，隔离分支 `codex/shell-windows-receipt`。代码提交 `4a3d84a2e8`、`8e90adf33d`、`3b31d86654` 和 `dbdf5f8a3f`。Windows Provider 的可用模式继续为 Foreground 和 ControlledShell。AppContainer 策略、Git 作业截止时间和取消后 2 秒等待沿用原设置。

The isolated branch `codex/shell-windows-receipt` starts at `91e22d2a7b71d6b3c5fcac8ca82524fe8c48fe45`. Code commits are `4a3d84a2e8`, `8e90adf33d`, `3b31d86654` and `dbdf5f8a3f`. Windows Provider continues to advertise Foreground and ControlledShell. The AppContainer policy, Git execution deadline and two-second wait after cancellation use the existing settings.

## 首个可证缺口 / First missing evidence

| 历史诊断样本 / Historical diagnostic | 最后已知事件 / Last observed event |
| --- | --- |
| `83e60f20d55a0f459b7d898ebfb89a40e0f5dd78`，显式设置子进程 `LOCALAPPDATA`，SSH Session 0 / SSH Session 0 with explicit child `LOCALAPPDATA` | Provider 就绪，两路 EOF，`Finished` 退出码 `-1073741502`（`0xC0000142`），`reaped=true`，无对象类型记录。 / Provider ready, both EOFs, `Finished` with exit `-1073741502` (`0xC0000142`) and `reaped=true`, zero object type records. |
| 同组程序，Interactive/Limited，10 秒帧读取 / Same artifacts, Interactive/Limited, 10-second frame read | 帧读取超时。 / Frame read timed out. |
| Interactive/Limited，仅将诊断帧读取延至 240 秒，保留 10 秒执行期限 / Interactive/Limited with a diagnostic 240-second frame read and the same 10-second execution limit | 获得 Provider PID。服务端报 `Git sandbox job cleanup is unconfirmed`，客户端报 `UnexpectedEof`。 / Provider PID observed, then server-side `Git sandbox job cleanup is unconfirmed` and client-side `UnexpectedEof`. |

历史源码在 `ManagedProcess::wait` 成功后才将作业标为 `reaped`。交互样本首个可证缺口是成功的作业回收确认。可见的通道关闭发生在 `Finished` 保留之前。旧记录缺少原始等待错误、作业计数及自然退出读回，无法确定首个失败的 Win32 调用。Windows QA 中 Python 夹具测试 15 项通过、1 项跳过，覆盖本地 Git 夹具及传输探针。 / Historical code marks the job `reaped` after `ManagedProcess::wait` succeeds. The first missing proof in the interactive sample is successful job reaping. The channel closed before the provider reserved `Finished`. The original wait error, job count and natural-exit readback are absent, so the first failed Win32 call is unknown. Windows QA passed 15 Python fixture and transport tests with one skip. [历史对照 / Historical comparison](2026-12-13-shell-pve-replay/windows-comparison.txt) · [夹具记录 / Fixture evidence](2026-12-13-shell-pve-replay/windows-qa.txt) · [历史收据 / Historical receipt](2026-12-13-shell-pve-replay.md)

## 修复与因果验证 / Changes and regression evidence

- Git 等待报错时立即收束排空并保留细节，作业未确认回收时继续关闭会话。进程回收后等待两路排空，取消或超时打断排空时回执带 `drain_incomplete`。输出仍只包含有界、规范化的对象类型。 / A Git wait error ends the drain promptly and retains the cause. Unconfirmed cleanup still closes the session. A terminal receipt follows reaping and drain, and cancellation or deadline interruption sets `drain_incomplete`. Output remains bounded and normalized. [Git 路径 / Git path](../../../crates/aleph-sandbox-provider/src/session/git.rs)
- Windows 作业等待转交后台任务后，后者仍持有 Job 句柄。丢弃进程对象现在也请求终止该 Job，后台任务继续通过原有顺序确认清空并拆除隔离资源。独立回归使用真实 AppContainer 的 `sort.exe`、打开的 stdin、两路输出和空作业读回。 / A background wait retains a Job handle. Dropping the process now also requests termination in that state, leaving the existing background owner to confirm an empty job and tear down confinement in order. The native regression uses `sort.exe` in a real AppContainer with stdin open, both output pipes and job accounting readback. [Windows 启动器 / Windows launcher](../../../crates/aleph-sandbox-provider/src/sandbox/platforms/windows/launcher.rs)
- macOS `session::git::tests:: --list` 确认 5 项。基线 2 通过、3 失败，修复后 5 通过。失败点分别为排空期间取消、排空截止与等待错误后仍等待管道。成功对照验证归一化 stdout、隐藏 stderr、每路一个 EOF 和一个含真实返回码的终态。 / macOS listed five Git unit tests. Before the fix, two passed and three failed. After the fix, all five passed. The failures exercised cancellation during drain, the drain deadline and blocked pipes after a failed wait. The success control checked normalized stdout, private stderr, one EOF per stream and one terminal receipt with the exit code.
- macOS Git 进程筛选 `--list` 命中 3 项，恢复门禁后 3 项通过。重放负对照仅让已使用 ID 再入场，真实 Provider 收到新描述符后发出第二个 `Ready`，新增断言失败。修复状态下同一重放在观察窗内没有事件，Provider 确认 `Stopped`。 / macOS listed and passed three Git process tests. The replay mutation admitted a previously used ID. The real Provider received fresh descriptors and issued a second `Ready`, failing the new assertion. With the guard restored, the replay produced no event during the observation window and the Provider acknowledged `Stopped`. [进程测试 / Process tests](../../../crates/aleph-sandbox-provider/tests/process.rs)
- macOS Provider 加 IPC 176 项通过，0 失败、0 忽略。Windows GNU 目标通过 `cargo check --tests` 和 `cargo test --no-run`，生成 4 个测试二进制。 / macOS Provider and IPC passed 176 tests with zero failures and zero ignored. The Windows GNU target passed `cargo check --tests` and `cargo test --no-run`, producing four test executables.

## 可复跑命令与日志 / Reproduction and logs

在本工作树中运行下列命令。原始日志保存在本工作树 `target/shell43-evidence/`，包括 `git-red.log`、`git-green-list.log`、`git-negative-replay.log`、`git-process.log`、`provider-final.log`、`windows-gnu-final-build.log` 和 Windows-test 的构建、执行与清理日志。 / Run these commands from this worktree. Raw records are under `target/shell43-evidence/`, including `git-red.log`, `git-green-list.log`, `git-negative-replay.log`, `git-process.log`, `provider-final.log`, `windows-gnu-final-build.log` and the Windows-test build, run and cleanup logs.

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo test --locked -p aleph-sandbox-provider --bin aleph-sandbox-provider -- session::git::tests:: --list
cargo test --locked -p aleph-sandbox-provider --test process -- git_object_type --list
cargo test --locked -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider
```

## Windows-test 本轮 / Current Windows-test run

使用固定 `Windows-test` 别名、主树的 `Windows-test.known_hosts` 和交接的全部 SSH 检查参数。PowerShell 使用 UTF-16LE `-EncodedCommand`。完成认证的一次探针读回 `zou` 的唯一活动控制台会话和 4,845,203,456 字节可用空间。命名的控制台会话本身只用于定位候选桌面。 / Used the pinned `Windows-test` alias, the main worktree’s `Windows-test.known_hosts` and all SSH checks in the handoff. PowerShell used UTF-16LE `-EncodedCommand`. An authenticated probe found one active console session for `zou` and 4,845,203,456 bytes free. The console entry identifies the candidate desktop. [交接 / Handoff](../plans/2026-12-13-shell-authorization-handoff.md)

构建只使用本轮专用临时目录。SSH 输入传输停在 0 字节，结束该连接后通过固定主机 SFTP 上传归档。远端 SHA-256 `228b1cc8137bec20d1c83c5978abe01b5f5aa3aafc988ce2c80edbd0aff8efcc` 与本地一致，归档来自 `8e90adf33d`。在 Scoop 持久目录找到 Rust 1.99.1 x86_64-pc-windows-msvc，`vcvars64.bat` 成功初始化 VS Community x64。首次 Cargo 返回 101，归档缺少工作区清单声明的 58 个 `tests` 入口和 8 个 `benches` 入口。补传这两个目录，远端校验 SHA-256 `a35684dfd839fe49023bd0df5b57be3c17f3632ef6487badde11e20911723990`，保留待测源码和锁文件。 / The build uses a task-owned temporary directory. The SSH stdin upload stalled at zero bytes. After closing that connection, pinned SFTP transferred the archive. The remote SHA-256 `228b1cc8137bec20d1c83c5978abe01b5f5aa3aafc988ce2c80edbd0aff8efcc` matched the local archive from `8e90adf33d`. Rust 1.99.1 x86_64-pc-windows-msvc was found in Scoop’s persistence directory, and `vcvars64.bat` initialized VS Community x64. The first Cargo attempt returned 101 because the archive omitted 58 `tests` and eight `benches` targets declared by the workspace manifest. The supplemental archive matched SHA-256 `a35684dfd839fe49023bd0df5b57be3c17f3632ef6487badde11e20911723990`. It added only those directories.

Windows x64 MSVC 隔离构建于 10:49:37 UTC 成功退出，Cargo 报 19 分 53 秒，C 盘剩余 4,055,740,416 字节。供两个会话复用的 Launcher 测试二进制 SHA-256 为 `034c4a8c38d251a6c4eeced2d21c04402b973e62f3cd3b1bb74ee4f3dc11646e`。进程测试二进制摘要为 `84cefc7f9e28a2d674edd40b97f6cfebf962e1f2ecff29526db145138ca560a9`。 / The isolated Windows x64 MSVC build exited successfully at 10:49:37 UTC. Cargo reported 19 minutes and 53 seconds, with 4,055,740,416 bytes free on the C drive. The launcher test binary for both sessions has SHA-256 `034c4a8c38d251a6c4eeced2d21c04402b973e62f3cd3b1bb74ee4f3dc11646e`. The process test binary has SHA-256 `84cefc7f9e28a2d674edd40b97f6cfebf962e1f2ecff29526db145138ca560a9`.

Session 0 以 `zou` 运行，位于 `Service-0x0-62a4f4e$`，提权状态 `1`，前台 PID `0`。两个 Launcher 测试的 `--exact --ignored --list` 分别命中 1 项。自然退出和取消等待测试各以 Rust 测试退出码 101 结束，首个失败位置均为 `CreateProcessW(AppContainer, suspended)`，Win32 错误 203（`ERROR_ENVVAR_NOT_FOUND`）。此次运行尚未得到子进程退出或 Job 回收。 / Session 0 ran as `zou` on `Service-0x0-62a4f4e$`, with elevation `1` and foreground PID `0`. Each exact ignored-test listing found one test. The natural-exit and dropped-wait tests both exited 101 at `CreateProcessW(AppContainer, suspended)` with Win32 error 203 (`ERROR_ENVVAR_NOT_FOUND`). This run produced no child exit or job reaping evidence.

`dbdf5f8a3f` 将 `LOCALAPPDATA` 显式传给两个 `sort.exe` 测试的子进程，复用历史 Git 诊断提供该变量的做法。此变更限于测试夹具。Windows GNU 测试二进制已重新编译。 / `dbdf5f8a3f` explicitly passes `LOCALAPPDATA` to the two `sort.exe` test children, matching the environment setup in the historical Git diagnostic. This change is scoped to the test fixture. The Windows GNU test executable was rebuilt.

计划任务动态识别 `zou` 的活动会话 `1`，以 `Interactive`、`Limited` 注册并启动。状态从 `Running`（`267009`）转为 `Ready`，最后结果 `267014`（`0x41306`，`SCHED_S_TASK_TERMINATED`）。任务没有写出桌面探针日志或测试退出文件，因此缺少本轮 WinSta0、前台 PID 和交互测试结果。 / The scheduled task identified `zou` in active session `1`, registered with `Interactive` logon and `Limited` run level, and started. It moved from `Running` (`267009`) to `Ready` with result `267014` (`0x41306`, `SCHED_S_TASK_TERMINATED`). It produced no desktop probe log or test exit file, so this run has no WinSta0, foreground PID or interactive test result.

运行前后分别读回 14 个 `aleph-sandbox-*` AppContainer 映射，按名称做集合比较，新增与移除均为 0。 / The pre-run and post-run snapshots each contained 14 `aleph-sandbox-*` AppContainer mappings. Comparing names found zero additions and zero removals.

清理先注销本轮任务。旧上传连接遗留的零字节归档仍被打开，通过专属 EncodedCommand 签名及 `zou` 所有者确认两项 PowerShell 进程归属后关闭，复查匹配数为 0。清理再次运行后读回专用目录不存在、计划任务不存在、归属进程 0，C 盘可用 4,845,707,264 字节。11:08:42 UTC 通过独立的只读 SSH 查询复核这三项结果，C 盘可用 4,845,703,168 字节。 / Cleanup first unregistered the task. A zero-byte archive from the stalled upload still had an open handle. The task’s unique EncodedCommand signature and `zou` ownership identified two PowerShell processes. Both were stopped and the matching count returned to zero. The cleanup retry confirmed that the task directory and scheduled task were absent, with zero owned processes and 4,845,707,264 bytes free on C. A separate read-only SSH query confirmed all three findings at 11:08:42 UTC, with 4,845,703,168 bytes free.

本轮原生 MSVC 构建和 Session 0 精确选测已核实。另一路 Windows Provider 线协议筛选在三次 SSH 握手失败后结束，进程测试未启动。Windows 上实际的 Job 回收和管道排空、测试夹具调整后的 MSVC 复验，以及交互 Git 对照仍缺成功回执。 / The native MSVC build and exact test selection in Session 0 were verified. The separate Windows Provider wire-test run ended after three SSH handshake failures, before its tests started. Native job reaping and pipe drain, MSVC replay with the fixture change, and the interactive Git comparison still lack a successful receipt.

## `dbdf5f8a3f` Launcher 原生复验 / Native Launcher replay

复验使用 Windows-test 的独立目录 `aleph-shell43-launcher-dbdf5f-298c61`。固定主工作树的已知主机密钥与严格 SSH、SFTP 参数，PowerShell 命令以 UTF-16LE 编码。预检发现 `zou` 的活动控制台会话为 1，C 盘可用 4,845,641,728 字节，有 4 个逻辑处理器和约 10.4 GiB 可用物理内存。构建使用独立 HOME、Cargo 缓存、目标目录和临时目录。这两个精确测试使用记录型网络后端，无服务端口。

The replay used the isolated `aleph-shell43-launcher-dbdf5f-298c61` directory on Windows-test, with the pinned main-worktree host key, strict SSH and SFTP options, and UTF-16LE PowerShell commands. Preflight found an active console session for `zou` (session 1), 4,845,641,728 bytes free on C, four logical processors and about 10.4 GiB of available physical memory. The build used a separate HOME, Cargo cache, target and temporary directory. The two exact tests use a recording network backend and open no service port.

复用 `8e90adf33d` 的源码归档并补齐工作区清单入口，从 `dbdf5f8a3f` 覆盖两份变化的源文件。本地与远端均校验六项输入。`launcher.rs` 的 SHA-256 为 `86b6b908bb55eec6e632c14e52a04c4a3f0c872f98114a79a379be352e950b06`。仅构建 Launcher 所在的 Provider 二进制测试入口。Rust 为 `1.99.1`、主机目标 `x86_64-pc-windows-msvc`，Visual Studio 2026 初始化 `vcvars64.bat` 后选用 `Hostx64\x64\cl.exe`。

The build reused the `8e90adf33d` source archive, added the workspace manifest targets and overlaid the two changed source files from `dbdf5f8a3f`. Six inputs were verified on both ends. `launcher.rs` has SHA-256 `86b6b908bb55eec6e632c14e52a04c4a3f0c872f98114a79a379be352e950b06`. Cargo selected only the Provider binary test target that contains the Launcher suite. Rust `1.99.1` reported host `x86_64-pc-windows-msvc`, and Visual Studio 2026 selected `Hostx64\x64\cl.exe` after `vcvars64.bat` ran.

```powershell
cargo test --frozen --target x86_64-pc-windows-msvc -p aleph-sandbox-provider --bin aleph-sandbox-provider --no-run
```

Cargo 报告 15 分 11 秒，构建于 `11:36:49.6982672Z` 成功退出。C 盘剩余 4,043,800,576 字节。PE 机器类型为 `0x8664`，产物 `aleph_sandbox_provider-34f2db14bb3e23dd.exe` 的 SHA-256 为 `87c8984c85a2302323043b06b9df697249f5d198c1f7cb48a61c16d43c261cc1`。

Cargo reported 15 minutes and 11 seconds. The build succeeded at `11:36:49.6982672Z`, with 4,043,800,576 bytes free on C. PE machine type was `0x8664`, and `aleph_sandbox_provider-34f2db14bb3e23dd.exe` had SHA-256 `87c8984c85a2302323043b06b9df697249f5d198c1f7cb48a61c16d43c261cc1`.

构建期间在同一活动会话注册两个 Interactive/Limited 探针。Windows PowerShell 桌面探针从 Running（267009）变为 Ready，最后结果 `267014`（`0x41306`），未写出入口日志。仅执行一次目录回显的 `cmd.exe` 探针写入本轮目录并返回 0，证实调度器可以启动这个入口。两项探针均未提供 WinSta0、前台 PID 和测试进程提权状态的完整证据。

Two Interactive/Limited probes were registered in the same active session while the build ran. The Windows PowerShell desktop probe moved from Running (267009) to Ready with result `267014` (`0x41306`) and did not write its bootstrap log. The `cmd.exe` probe echoed its working directory to a file in the isolated directory and returned 0, confirming that the scheduler could start that action. Neither probe supplied the full WinSta0, foreground PID and test-process elevation evidence.

同一产物在 SSH Session 0 诊断中以 `zou`、提权状态 `1`、前台 PID `0` 运行。两个 `--exact --ignored --list` 均命中 1 项，随后的两次运行均退出 0。自然退出测试通过排序输出和成功退出断言（0.92 秒）。待决等待丢弃测试通过空 Job 读回、隔离拆除顺序和两路 EOF 断言（0.83 秒）。通过 `cmd.exe` 引导的桌面复跑遇到本轮目录清理，未能写出启动脚本或执行测试。

The same artifact ran in SSH Session 0 as `zou`, with elevation `1` and foreground PID `0`. Each `--exact --ignored --list` selected one test and both runs exited 0. The natural-exit test verified sorted output and successful exit (0.92 seconds). The dropped-wait test verified an empty job, confinement teardown order and EOF on both pipes (0.83 seconds). The desktop replay using the `cmd.exe` bootstrap reached its script write during cleanup and produced no test run.

清理删除本轮目录并注销本轮计划任务。删除前启动的一次只读复核读到目录仍在。删除后重新连接，于 `11:40:55.5130307Z` 启动独立复核，确认目录不存在、任务不存在、归属进程为 0，C 盘可用 4,837,961,728 字节。运行前后各有 14 个 `aleph-sandbox-*` AppContainer 映射，名称集合一致。原始记录保存在 `target/shell43-launcher-replay/`，包括 `inputs.sha256`、`build-1.log`、`native-cargo.log`、`native-ssh.log`、`status-cmd-2.log` 与 `cleanup-verify-final.log`。

Cleanup removed the isolated directory and unregistered its scheduled tasks. A read-only check started during deletion still saw the directory. A separate read-only connection started the post-deletion check at `11:40:55.5130307Z` and confirmed the directory and tasks were absent, the owned-process count was 0, and C had 4,837,961,728 bytes free. The before and after sets contained the same 14 `aleph-sandbox-*` AppContainer mappings. Raw evidence is in `target/shell43-launcher-replay/`, including `inputs.sha256`, `build-1.log`, `native-cargo.log`, `native-ssh.log`, `status-cmd-2.log` and `cleanup-verify-final.log`.

## #43 续办，固定 Git 终态顺序 / Fixed Git terminal ordering

从 `e316e41ed9` 在同一隔离树续办，代码提交为 `2dc0e994ef`。原测试先加断言并复现：`ManagedProcess::wait` 已返回成功，stderr 仍开着，生命周期却尚未记录回收。现在等待成功即记录回收，之后才完成排空、入队两路 EOF，并保留一个 `Finished`。排空期间收到取消仍标记 `stopped`。同一套 Git 会话代码仅在 Windows 的测试构建中编译。Windows 的生产固定 Git 请求保持禁用。

Continued from `e316e41ed9` in the same isolated worktree with code commit `2dc0e994ef`. The regression first showed that a successful `ManagedProcess::wait` was still unrecorded while stderr remained open. A successful wait now records reaping immediately. Drain then completes, the two EOFs are queued, and one `Finished` is reserved. Cancellation during drain still sets `stopped`. Windows compiles the same Git session code in its test build only. The production fixed Git request remains disabled.

Git 测试使用实际会话监督器、帧编码与终态准备逻辑，受控子进程替身提供两路管道和可延迟、可失败的等待。正常对照以两个方向验证顺序：等待已返回时仍要等管道，管道已关闭时仍要等回收。错误对照先读到 `Ready` 和规范化 stdout，再注入等待错误，记录保留原错误，未生成 EOF 或 `Finished`。截止与取消对照复核 `drain_incomplete`。Windows 专用进程测试先发带实际目录身份的固定请求，再以同一 ID 发通用请求，断言两路独立 EOF 后仅收到一个无启动、无回收的拒绝，并以 `Stopped` 收尾。 / The tests use the Git supervisor, frame encoding and terminal preparation with controlled pipes and a wait that can be held or failed. The success controls verify both prerequisites independently: open pipes hold back the receipt after successful wait, and closed pipes cannot substitute for wait confirmation. After the peer reads `Ready` and normalized stdout, the fault control fails the wait, preserves the cause and emits neither EOF nor `Finished`. Deadline and cancellation controls verify `drain_incomplete`. The Windows process test sends a fixed request with real directory identities before a generic request with the same ID. It expects separate stream EOFs followed by one refusal with neither a spawn nor a reap, then `Stopped`.

历史交互诊断中，`83e60f20d5` 的 `settled()` 只有在 `SPAWNED` 或 `RUNNING` 时为假。`Git sandbox job cleanup is unconfirmed` 因此把首个缺口定位到启动之后、成功的托管等待与回收确认之前。`ready()` 会先更新内部阶段，线路上的 `Ready` 仍可能因取消、截止或连接关闭而缺失。旧日志只有 Provider PID 与 `UnexpectedEof`，无法证明客户端已读到作业 `Ready`。等待返回错误或取消后等待到期都能留下该状态，日志缺少原始错误和 Job 计数，无法精确到 Win32 调用。此轮故障对照检验了同类缺失回执的现行分支。 / In the historical interactive run, `settled()` at `83e60f20d5` is false only in `SPAWNED` or `RUNNING`. Thus `Git sandbox job cleanup is unconfirmed` places the first missing lifecycle proof after spawn and before a successful managed wait and cleanup confirmation. `ready()` updates the internal phase before the wire event, which can be skipped on cancellation, deadline or disconnect. The old log has the provider PID and `UnexpectedEof`, leaving receipt of the job-level `Ready` unproven. A wait error or expiration of the cancellation wait can leave that state, and the log does not contain the original error or Job accounting. This round exercised the corresponding missing-receipt branch of the current supervisor.

macOS Provider 与 IPC 合计 177 项通过，0 失败、0 忽略，固定 Git 真实 Provider 进程筛选 3 项通过。Linux GNU 测试目标通过交叉 `cargo check --tests`，Windows GNU 编译出 Provider 单元测试和进程测试两个 PE 产物。原始日志位于 `target/shell43-git-resume/`，包括 `git-isolated-red.log`、`git-list.log`、`git-process.log`、`macos-provider-ipc.log`、`linux-gnu-check.log` 和 `windows-gnu-build.log`。工具自动审查在启动 SSH 前拦截了固定主机的预检命令，本轮未创建 Windows-test 目录、任务、进程或 AppContainer，也没有取得新的 MSVC 或 Windows 桌面证据。 / macOS Provider and IPC passed 177 tests with zero failures and zero ignored. The real Provider process selection passed three fixed Git tests. Linux GNU passed cross-target `cargo check --tests`. Windows GNU produced the Provider unit and process test PE binaries. Raw logs are under `target/shell43-git-resume/`, including `git-isolated-red.log`, `git-list.log`, `git-process.log`, `macos-provider-ipc.log`, `linux-gnu-check.log` and `windows-gnu-build.log`. Automatic tool review blocked the pinned-host preflight before SSH ran. This round created no Windows-test directory, task, process or AppContainer, and collected no new MSVC or Windows desktop evidence.

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo test --locked -p aleph-sandbox-provider --bin aleph-sandbox-provider -- session::git::tests:: --list
cargo test --locked -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider
CARGO_TARGET_DIR="$PWD/target/windows-gnu" \
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
  cargo test --locked --target x86_64-pc-windows-gnu -p aleph-sandbox-provider --no-run
```

## `2dc0e994ef` Windows 原生复跑 / Native Windows replay

Windows-test 使用固定已知主机密钥及严格 SSH、SFTP 参数，在专属目录 `aleph-shell43-msvc-2dc0-fa7d0a85` 内解包同一提交的工作区构建输入。源码包的 Git 归档头为 `2dc0e994ef89d0cfa8d88d5b65b798cbb720cf1e`，SHA-256 为 `a8b47cf1f984e72cf46733626e18e7bbb13705742ebf59e8894b887adcbd429f`，两端一致。离线 Cargo 缓存只包含依赖注册表，SHA-256 为 `743ac13bbac2b4a19fae7f43903f0db562a8006ca3e534672e71e30f793331cf`，两端一致。预检在 SSH Session 0 读到 `zou` 的活动控制台会话 1、C 盘可用 4,837,707,776 字节、可用内存 11,107,660 KiB。

Windows-test used the pinned host key and strict SSH and SFTP settings. The workspace build inputs were extracted into `aleph-shell43-msvc-2dc0-fa7d0a85`. The Git archive contains commit `2dc0e994ef89d0cfa8d88d5b65b798cbb720cf1e` and matched SHA-256 `a8b47cf1f984e72cf46733626e18e7bbb13705742ebf59e8894b887adcbd429f` on both ends. The offline Cargo cache contains registry data and matched SHA-256 `743ac13bbac2b4a19fae7f43903f0db562a8006ca3e534672e71e30f793331cf`. The SSH Session 0 preflight found the active `zou` console in session 1, 4,837,707,776 bytes of free C drive space and 11,107,660 KiB of available memory.

Rust 1.99.1 报告主机目标 `x86_64-pc-windows-msvc`，Visual Studio 2026 初始化 x64 编译环境。Cargo 耗时 14 分 40 秒，构建包装器于 `16:08:46.8851934Z` 退出 0。三份产物均为 PE x64 (`0x8664`)，远端、两组测试入口重算及下载后本地复核的摘要一致。

Rust 1.99.1 reported host target `x86_64-pc-windows-msvc`, and Visual Studio 2026 initialized its x64 build environment. Cargo took 14 minutes and 40 seconds. The build wrapper exited 0 at `16:08:46.8851934Z`. All three outputs are PE x64 (`0x8664`). The digests matched on the host, in both test launchers, and in the local check after download.

```powershell
cargo test --frozen --target x86_64-pc-windows-msvc -p aleph-sandbox-provider --bin aleph-sandbox-provider --test process --no-run
```

| 产物 / Artifact | SHA-256 |
| --- | --- |
| `aleph_sandbox_provider-34f2db14bb3e23dd.exe` | `889ea3c532c4bf5fc750a7457fc6c93ad50bd41cf95edf0cd6fa6a734a8a4989` |
| `process-3a96d1ead7e41a87.exe` | `62b11bc73685b0be5c8905f6793818a45b410ebc70a5eee05eba9cc39c9dfc29` |
| `aleph-sandbox-provider.exe` | `80adef09e993d98697fbc54754ae7116e486cb17a673b330dc46fab4d377a28e` |

SSH Session 0 的 `zou` 进程位于服务窗口站，前台 PID 为 0，提权状态为 1。两个原生测试入口的 `--list` 分别列出 117 项单元测试和 12 项进程测试。随后分别用 `--exact --list` 命中真实 Windows Job 内核测试与五项 Git 监督器测试，6 项精确执行全部通过。Job 对照确认分配后归属、活动进程计数和终止后计数清零。Git 对照确认回收与双路排空排序、超时、取消及等待失败回执，使用受控子进程替身。Windows 生产固定 Git 入口处于禁用状态。

The `zou` SSH process in Session 0 was on a service window station, with foreground PID 0 and elevation 1. The native harnesses listed 117 unit tests and 12 process tests. Exact listing selected the real Windows Job test and five Git supervisor tests. All six exact runs passed. The Job test confirmed assignment, active-process accounting and a zero count after termination. The Git tests use a controlled process fixture to verify reaping, both drains, deadline, cancellation and wait failure. The Windows production fixed Git route is disabled.

同一 Session 0 的三个 Launcher 测试各由 `--exact --ignored --list` 命中。`stdin_eof_and_stdout_flow_through_the_pipes` 和 `dropping_a_pending_wait_reaps_the_job_and_closes_both_output_pipes` 通过。`cancelled_wait_keeps_the_teardown_and_a_retry_completes_it` 在 `launcher.rs:818` 启动子进程时失败，`CreateProcessW(AppContainer, suspended)` 返回 Win32 203 (`ERROR_ENVVAR_NOT_FOUND`)。该 `PING.EXE` 夹具传入空环境，而通过的两个 `sort.exe` 夹具显式传入 `LOCALAPPDATA`。本次等待取消测试缺少进入等待及重试的证据。

Each of the three Launcher tests was selected by `--exact --ignored --list` in Session 0. `stdin_eof_and_stdout_flow_through_the_pipes` and `dropping_a_pending_wait_reaps_the_job_and_closes_both_output_pipes` passed. `cancelled_wait_keeps_the_teardown_and_a_retry_completes_it` failed at `launcher.rs:818` when `CreateProcessW(AppContainer, suspended)` returned Win32 203 (`ERROR_ENVVAR_NOT_FOUND`). The `PING.EXE` fixture passed an empty environment. Both passing `sort.exe` fixtures explicitly supplied `LOCALAPPDATA`. This run of the wait-cancellation test did not reach the wait or retry assertions.

### 非提权桌面 / Non-elevated desktop

三个用于会话和枚举复验的计划任务以 `zou`、`Interactive`、`Limited` 启动。初始 `cmd` 写出入口记录，后续 PowerShell 无会话回执，任务最终状态码 `267014`。直接 x64 控制台入口于 `16:20:53.8333709Z` 读回动态发现的活动 Session 1、窗口站 `WinSta0`、线程与输入桌面均为 `Default`、前台 PID `2088` 和 `elevated=0`（令牌类型 `3`）。移除控制台依赖的 x64 GUI 入口于 `16:25:04.6477419Z` 读回相同字段。两个入口均重新校验三份原生构建产物的 SHA-256 和 PE 架构。

Three scheduled tasks for session and list verification used `zou`, `Interactive` logon and `Limited` run level. The first `cmd` action wrote its entry marker. The following PowerShell action produced no session receipt, and the task ended with status `267014`. At `16:20:53.8333709Z` the direct x64 console entry confirmed the dynamically discovered active session 1, window station `WinSta0`, `Default` thread and input desktops, foreground PID `2088` and `elevated=0` (token type `3`). At `16:25:04.6477419Z` an x64 GUI entry without a console dependency confirmed the same fields. Both runners verified the SHA-256 and PE architecture of all three native outputs in the desktop session.

控制台入口已启动单元测试 `--list`，任务以 `267014` 结束前没有枚举回执。GUI 入口的单元测试 `--list` 退出 0，列出的 117 个名称与 SSH Session 0 的顺序逐项一致。它随后启动进程测试 `--list`，到任务以 `267014` 结束仍无枚举回执。这一轮未进入精确测试断言。

The console entry launched the unit harness with `--list`. The task ended with status `267014` before a list receipt. The GUI entry completed the unit `--list` with exit 0. All 117 names matched the SSH Session 0 list in order. It then launched the process harness with `--list`, and the task ended with status `267014` before that list completed. These attempts did not reach the exact test assertions.

分组入口在同一非提权桌面复核三份产物并启动 Windows 进程测试，精确选择双路 EOF、撤销时扣留输出额度、父端断连回收、Job 配额用尽与复用、超过配额拒绝五项。监测看到测试进程 `4496` 与它启动的四个 Provider 进程。分组未在复跑入口的 180 秒等待上限内返回完整结果，入口记录 `Harness timeout` 且退出 212，随后未进入 Launcher 分组。此上限属于复验脚本。

The grouped runner verified all three outputs again in the same non-elevated desktop. It started the Windows process harness with exact filters for separate output through both EOFs, cancellation with output credit withheld, parent-disconnect reaping, Job budget reuse and refusal above the budget. The process watcher observed harness PID `4496` and four Provider processes it spawned. The runner's 180-second wait ended before the group returned its full result. It reported `Harness timeout` and exited 212 before starting the Launcher group. The wait limit belongs to the replay script.

随后在 `WinSta0` 的同一非提权 Session 1 复核三份原生产物，单独精确运行 `windows_native_cancel_reaps_a_live_child_with_output_credit_withheld`。观察到测试 PID `6972` 与 Provider PID `2752`。测试进程退出 101，libtest 记录 0 通过、1 失败、11 筛除，耗时 42.78 秒。`tests/process.rs:105` 的 `Provider::event` 等待读取 IPC 帧时返回 `Elapsed(())`，该条回执没有标识等待的是哪一帧。非提权桌面取消和回收仍待通过。

An exact run of `windows_native_cancel_reaps_a_live_child_with_output_credit_withheld` followed in the same non-elevated `WinSta0` session 1 after rechecking all three artifacts. The watcher recorded harness PID `6972` and Provider PID `2752`. The harness exited 101, and libtest recorded 0 passed, 1 failed and 11 filtered out in 42.78 seconds. `Provider::event` returned `Elapsed(())` while waiting for an IPC frame at `tests/process.rs:105`. The receipt does not identify the awaited frame. Cancellation and reaping on the non-elevated desktop remain unverified.

### 清理与证据 / Cleanup and evidence

2026-12-13 17:13:00 UTC 独立复查确认本轮进程 0 个，工作目录与计划任务均已移除，剩余 4,837,298,176 字节。 / An independent check at 17:13:00 UTC on 2026-12-13 found no task-owned processes, directory or scheduled task and 4,837,298,176 free bytes (`cleanup-verify-final.log`).

按已观测到的 3 个 Launcher 测试 PID 和 5 个 Provider PID 检查，AppContainer 注册表映射和包目录均为 0。移除本轮计划任务和临时树内容后，Windows 报告空目录的共享冲突。查询该目录的句柄得到 PID `444`。复核 Session 1、启动时间、系统 PowerShell 路径和原始启动载荷后，确认该进程来自本轮第一个 `cmd` 任务。仅停止该进程并确认退出。再次查询时目录句柄数为 0，`RemoveDirectoryW` 返回成功，目录已移除。

The AppContainer registry and package checks found zero matches for the three observed Launcher test PIDs and five observed Provider PIDs. After the replay tasks and temporary files were removed, Windows reported a sharing violation for the empty directory. The directory handle query returned PID `444`. Its session, start time, system PowerShell path and exact bootstrap payload established ownership by the first `cmd` task. That process alone was stopped and its exit confirmed. The next query found zero directory handles. `RemoveDirectoryW` succeeded and the directory was gone.

本工作树的 `target/shell43-msvc-2dc0/` 保留构建、三份原生产物及复核结果、枚举、测试和清理日志。构建证据包括 `native-cargo.log`、`native-artifacts.json` 和 `local-artifacts-verified.log`。测试证据包括 `native-ssh-r2.log`、`native-launcher-ssh-r2.log`、`native-gui-desktop-unit-list.log`、`native-batch-desktop.log`、`native-cancel-desktop.log` 和 `native-cancel-libtest.log`。清理证据包括 `verify-profiles-final.log`、`cleanup-owned-bootstrap-1.log`、`cleanup-own-directory-final.log` 和 `cleanup-verify-final.log`。

The worktree retains the build, three native binaries and digest verification, harness lists, tests and cleanup logs under `target/shell43-msvc-2dc0/`. Build evidence includes `native-cargo.log`, `native-artifacts.json` and `local-artifacts-verified.log`. Test evidence includes `native-ssh-r2.log`, `native-launcher-ssh-r2.log`, `native-gui-desktop-unit-list.log`, `native-batch-desktop.log`, `native-cancel-desktop.log` and `native-cancel-libtest.log`. Cleanup evidence includes `verify-profiles-final.log`, `cleanup-owned-bootstrap-1.log`, `cleanup-own-directory-final.log` and `cleanup-verify-final.log`.

## 非提权桌面取消阶段诊断 / Non-elevated desktop cancellation stages

回归测试 `provider_ipc_timeout_reports_the_wait_phase` 保持 Tokio 双工管道打开且不发送帧。旧读路径只报 `Elapsed(())`，测试按预期失败。测试驱动增加 `Hello`、`Configured`、`Ready`、`LivePid`、取消前输出、取消后终态和 `Stop (Stopped)` 的阶段标记。相对计时以 Provider 启动前为起点，每次 IPC 读继续使用 10 秒截止，并记录该次等待的时长。标记只记录阶段、读结果和耗时。macOS `process` 套件 8 项全部通过，Windows GNU 同一测试目标交叉编译成功。

The regression `provider_ipc_timeout_reports_the_wait_phase` holds a Tokio duplex stream open without sending a frame. It failed against the previous read path, which reported only `Elapsed(())`. The test harness now labels `Hello`, `Configured`, `Ready`, `LivePid`, pre-cancel output, the post-cancel terminal event, and `Stop (Stopped)`. Elapsed time starts immediately before the Provider is spawned. The harness records the duration of each IPC read under the existing 10-second deadline and logs only the wait stage, read outcome and timing. All eight macOS `process` tests passed, and the same test target cross-compiled for Windows GNU.

原 MSVC 测试程序的 Cargo 环境常量写入了旧远端 Provider 绝对路径。旧临时目录已清理，本轮在独立目录以 Rust `1.99.1-x86_64-pc-windows-msvc` 重编 `process` 测试程序，仅替换源码归档中的测试驱动。原 Provider 复制到新测试程序内嵌的路径后，在非提权桌面启动前重新校验 SHA-256 `80adef09e993d98697fbc54754ae7116e486cb17a673b330dc46fab4d377a28e`。

The original MSVC test executable contains the previous remote Provider path as a Cargo compile-time constant. With that temporary directory already removed, the replay used a fresh directory and Rust `1.99.1-x86_64-pc-windows-msvc` to rebuild the `process` test executable with the test harness as the sole source substitution. The original Provider was copied to the path embedded in the new test executable and checked again on the non-elevated desktop against SHA-256 `80adef09e993d98697fbc54754ae7116e486cb17a673b330dc46fab4d377a28e`.

MSVC 的 `cargo test --frozen --target x86_64-pc-windows-msvc -p aleph-sandbox-provider --test process --no-run` 用时 13 分 50 秒。`process-b370f041d1d642d4.exe` 的 SHA-256 为 `47f05ae9367dd57a5249cf695220f43d55cdb0ccf221fa03007baad51fb88163`。远程清单、取回产物和桌面启动器的校验值一致，两份运行产物均为 x64 PE。启动器从 `zou` 的 Session 1、`WinSta0\Default` 桌面启动单项测试，令牌提权标志为 0，类型为 3。

The MSVC command `cargo test --frozen --target x86_64-pc-windows-msvc -p aleph-sandbox-provider --test process --no-run` took 13 minutes and 50 seconds. SHA-256 `47f05ae9367dd57a5249cf695220f43d55cdb0ccf221fa03007baad51fb88163` matched across the remote manifest, the retrieved `process-b370f041d1d642d4.exe` and the desktop launcher. Both executables are x64 PE files. The launcher started the one test under `zou` in session 1 on `WinSta0\Default`, with token elevation flag 0 and elevation type 3.

`windows_native_cancel_reaps_a_live_child_with_output_credit_withheld` 本次首个缺帧是 `Hello`。Rust 测试驱动打印 `provider IPC timed out waiting for Hello: elapsed=33.771022s wait=10.0056426s`。独立 Windows 进程观察器确认测试 PID `2756` 和 Provider PID `816`，记录 Provider 创建于 `17:57:05.5060030Z`、首次采样于 `17:57:08.0267123Z`。桌面启动器于 `17:57:34.5296617Z` 收到超时行，距 Windows 记录的 Provider 创建约 29.024 秒。测试在发送 `Configure` 前中止，本轮证据止于启动握手。取消、回收和 AppContainer 执行阶段仍待验证。

The first missing frame in `windows_native_cancel_reaps_a_live_child_with_output_credit_withheld` was `Hello`. The Rust harness printed `provider IPC timed out waiting for Hello: elapsed=33.771022s wait=10.0056426s`. The independent Windows process watcher observed harness PID `2756` and Provider PID `816`. It recorded the Provider creation at `17:57:05.5060030Z` and first observed it at `17:57:08.0267123Z`. The desktop launcher received the timeout line at `17:57:34.5296617Z`, about 29.024 seconds after Windows recorded the Provider creation. The test stopped before sending `Configure`. This replay establishes the startup handshake failure. Cancellation, reaping and AppContainer execution remain unverified.

桌面启动器设置 `RUST_BACKTRACE=1`，并在收到阶段诊断时独立记录 UTC。收到 `Hello` 超时诊断后，现有 180 秒外层监视期限触发，启动器记录 `Harness timeout` 并返回 212。完整 Rust 回溯和 libtest 退出状态未取回。现有证据定位了首个缺帧，尚不足以确定 Provider 启动阻塞点或验证修复。

The desktop launcher set `RUST_BACKTRACE=1` and independently timestamped the diagnostic line. After it received the `Hello` timeout, the existing 180-second outer watch expired. The launcher recorded `Harness timeout` and returned 212. A complete Rust backtrace and the libtest exit status were unavailable. The first missing frame is established. The point blocking Provider startup and a corresponding fix remain unverified.

观测到的 Provider PID `816` 对应的 AppContainer 映射和包目录均为 0。独立清理复核于 `18:04:44.3615787Z` 确认本轮临时目录和计划任务均不存在，匹配进程为 0。本工作树 `target/shell43-cancel-phase-6bbd/` 保留失败与通过的本地日志 `red-local.log`、`green-local.log`，MSVC 构建和取回校验 `build-foreground.log`、`native-cargo.log`、`local-artifacts-verified.log`，以及桌面和清理证据 `native-cancel-desktop.log`、`native-cancel-desktop.exit`、`native-cancel-libtest.log`、`process-watch-3.log`、`verify-profiles-1.log`、`cleanup-verify-final.log`。

The AppContainer check found zero registry mappings and zero package directories for observed Provider PID `816`. The independent cleanup check at `18:04:44.3615787Z` found the run directory absent, the scheduled task absent and zero matching processes. The worktree retains the local failure and passing logs `red-local.log` and `green-local.log`, MSVC build and retrieved artifact checks `build-foreground.log`, `native-cargo.log` and `local-artifacts-verified.log`, and the desktop and cleanup evidence `native-cancel-desktop.log`, `native-cancel-desktop.exit`, `native-cancel-libtest.log`, `process-watch-3.log`, `verify-profiles-1.log` and `cleanup-verify-final.log` under `target/shell43-cancel-phase-6bbd/`.

## #43 启动诊断与等待取消夹具 / Startup diagnostics and wait cancellation fixture

本轮从 `50d533cd9f1d24be9178f2023fff2c6522ba5ed9` 续办，代码提交为 `d57ac7a60e4881f002f44c011e5de8f748317cee`。工作树和提交树的子模块 SHA 一致，`plugins` 为 `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`，`skills` 为 `eaf2d59234501b91021bd826a0f8a941b7a94da3`。在 `target/shell43-cancel-phase-6bbd/` 复用历史桌面记录和产物，本机复算的四份已有 MSVC 可执行文件摘要与原收据一致，PE 架构均为 x64。

The follow-up starts at `50d533cd9f1d24be9178f2023fff2c6522ba5ed9`, with code at `d57ac7a60e4881f002f44c011e5de8f748317cee`. Both the worktree and the commit tree matched the submodule SHAs `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` for `plugins` and `eaf2d59234501b91021bd826a0f8a941b7a94da3` for `skills`. The follow-up reused the desktop records and artifacts in `target/shell43-cancel-phase-6bbd/`. Local SHA-256 verification of four existing MSVC executables matched the prior receipts, and all four are x64 PE files.

测试驱动记录 Provider 创建请求、返回的 PID、IPC 读结果、清理前退出状态、终止请求和有界等待结果。Windows 测试驱动显式开启 `ALEPH_SANDBOX_PROVIDER_STARTUP_TRACE=1`，通过 stderr 记录进入 `serve`、参数校验、关闭协议句柄继承、初始化日志与 Tokio 运行时、开始写入 `Hello`、刷新 `Hello` 完成。诊断输出只有阶段、PID 和计时，默认关闭。上一轮桌面夹具已对 `provider IPC` 行记录 UTC。IPC 测试保留 10 秒读取期限，生产超时、AppContainer 和授权策略沿用原设置，Windows 固定 Git 入口仍处于禁用状态。

The harness records the Provider spawn request, returned PID, IPC read outcome, exit status before cleanup, termination request and bounded wait result. The Windows harness explicitly enables `ALEPH_SANDBOX_PROVIDER_STARTUP_TRACE=1`. The Provider then records entry to `serve`, argument validation, protocol handle inheritance sealing, tracing and Tokio runtime initialization, the start of the `Hello` write, and completion of its flush on stderr. The opt-in trace contains only stages, PID and timing. The existing desktop launcher timestamps `provider IPC` lines in UTC. IPC tests retain their 10-second read deadline. Production timeouts, AppContainer and authorization retain their existing settings, and Windows fixed Git remains disabled.

等待取消测试改用前一轮已运行过的 `sort.exe`，保持 stdin 打开使子进程可控地存活。AppContainer 测试夹具显式提供 `LOCALAPPDATA`，对应上一轮空环境在 `CreateProcessW` 返回的 Win32 203。测试断言首次等待超时后仍持有待决等待，终止后再次等待得到退出码 1，Job 计数归零，隔离资源移除记录为 `remove:true`。这条测试及新增的 Windows 启动 stderr 顺序断言已经交叉编译，运行结果仍待原生 MSVC 复验。

The wait-cancellation test now uses the previously exercised `sort.exe` fixture and keeps stdin open to hold the child alive. The AppContainer test helper explicitly supplies `LOCALAPPDATA`, addressing the prior Win32 203 from `CreateProcessW` with an empty environment. The test checks that the initial wait remains pending when the timeout cancels it, that the retry after termination returns exit code 1, that the Job count reaches zero, and that confinement teardown records `remove:true`. This case and the new Windows stderr startup-order assertion cross-compiled. Native MSVC results for both are pending.

| 验证 / Verification | 实测结果 / Observed result |
| --- | --- |
| macOS `cargo test --locked -p aleph-sandbox-provider -p aleph-sandbox-provider-ipc` | 179 通过，0 失败、0 忽略。 / 179 passed, 0 failed, 0 ignored. |
| macOS 精确选测 `provider_ipc_failure_cleanup_reaps_a_provider_waiting_for_configure` / Exact macOS cleanup regression | PID `64135` 收到 `Hello`，扣留 `Configure` 后读取超时，清理前仍存活。终止请求成功，约 0.825 ms 后等待返回信号 9，重复查询得到相同退出状态。随后 `ps -p 64135` 找不到该进程。 / PID `64135` sent `Hello`. With `Configure` withheld, the read timed out and the process was still alive at cleanup. Termination succeeded, the wait returned signal 9 after about 0.825 ms, and another query returned the same status. A later `ps -p 64135` found no process. |
| `cargo test --locked --target x86_64-pc-windows-gnu -p aleph-sandbox-provider --no-run` | Rust 1.99.1 和现有 MinGW 链接器构建两个 x64 PE 测试产物，SHA-256 见 `windows-gnu.sha256`。 / Rust 1.99.1 and the existing MinGW linker built two x64 PE test executables. See `windows-gnu.sha256`. |
| Windows-test 只读预检 / Windows-test read-only preflight | 平台 CC Safety Net `analysis.dynamic-shell-source` 拒绝了两次调用，分别使用动态生成和固定字面的 UTF-16LE `-EncodedCommand`，两者均指定固定别名和主树已知主机文件以及严格 SSH 参数。原因为 `shell execution source cannot be verified safely`。 / CC Safety Net rule `analysis.dynamic-shell-source` rejected both calls with `shell execution source cannot be verified safely`. The calls used generated and literal UTF-16LE `-EncodedCommand` inputs, respectively, with the fixed host alias, pinned main-worktree known-hosts file and strict SSH options. |

两个 Windows-test 调用在发起 SSH 前均被平台拒绝，因而本轮没有远端连接、上传、原生构建、桌面登录尝试或新建任务资源。当前磁盘、工具链、活动会话、WinSta0 和前台进程归属均未核验。历史 `Hello` 超时仍保留为失败样本。其初始化阻塞点、非提权 Windows 桌面上的 `Hello` 和真实 AppContainer 取消回收仍待复现。交叉编译日志与摘要、macOS 精确回收日志及四份历史 MSVC 产物复核记录保存在 `target/shell43-cancel-phase-6bbd/followup-50d533/`。

Both Windows-test calls were blocked before SSH started. This follow-up created no remote connection, upload, native build, desktop logon attempt or task resources. Current disk space, toolchain, active session, WinSta0 and foreground process ownership remain unverified. The historical `Hello` timeout remains the observed failure. The point of interruption during startup, the non-elevated Windows desktop handshake, and real AppContainer cancellation and reaping remain open. The cross-build log and digests, exact macOS cleanup log and verification of all four historical MSVC artifacts are under `target/shell43-cancel-phase-6bbd/followup-50d533/`.

## 2026-12-14 原生复跑与首帧时间 / Native rerun and first-frame timing

后续通过已有固定别名、固定主机公钥和已检查的部署脚本恢复了 Windows-test 连接。独立路径构建的 x64 MSVC 产物来自 `d57ac7a60e`。两个驱动均核对了同一 Provider，SHA-256 为 `054837938d23875ee4be296e0642ae03b9da05691f35eb1c37d481495cefcfeb`。启动前动态确认唯一活动账户 zou，Interactive/Limited 任务在会话 1 的 WinSta0/Default、非提权令牌上执行。输入桌面也是 Default，前台 PID 5664 属于同一账户和会话。传输为控制台，未取得 RDP 证据。

A subsequent retry through the existing pinned host alias and reviewed deployment scripts reached Windows-test. Both drivers verified the same x64 MSVC Provider built from `d57ac7a60e` with the SHA-256 above. The Interactive/Limited task verified the active account, session, non-elevated token, station, input desktop and foreground owner. The observed session was a console session. RDP remains untested.

- 标准进程套件的六个独立用例均失败。五个用例在等待 Hello 时超时，随后对 Provider 的清理返回退出码 1。另一个仅记录 Elapsed。启动器取消测试的 libtest 文件写入 ok，但外层驱动等待 PID 6916 退出超时，终止后仍未及时确认退出，驱动返回 212。缺少完整作业回执。 / Six exact process cases failed. Five timed out at Hello and obtained Provider exit 1 during cleanup. One reported only Elapsed. The cancelled-wait launcher case logged ok inside libtest but the outer harness could not confirm PID 6916 termination and exited 212. Job completion remains unconfirmed.
- 独立观测使用相同受限桌面，直接以 `serve 7` 启动 Provider，启用 `ALEPH_SANDBOX_PROVIDER_STARTUP_TRACE=1`，异步排空 stderr。首帧单独观测上限 120 秒，生产和标准测试期限未改。 / The separate observer launched the same binary with the specified arguments and startup trace, drained stderr concurrently and allowed 120 seconds for observing the first frame only. Production and exact test deadlines were unchanged.

| 事件 / Event | 计时起点 / Clock origin | 实测 / Elapsed |
|---|---|---:|
| Process.Start 返回 / returned | 驱动启动计时 / observer start | 35.669 s |
| 协议句柄就绪 / protocol handles sealed | 进入 serve / serve entry | 0.2505 ms |
| tracing 就绪 / tracing ready | serve | 4.7458302 s |
| runtime 就绪 / runtime ready | serve | 4.7476763 s |
| 开始写 Hello / writing Hello | serve | 9.4955999 s |
| Hello 刷出 / flushed | serve | 14.2479672 s |
| 收到首帧 / frame received | 驱动启动计时 / observer start | 97.421 s |

帧内容符合协议 5 和代次 7。观测端关闭输入，没有发送 Configure。Provider 报缺配置，退出码 1，驱动确认 PID 5116 退出并返回 0。两套时钟的起点不同。单次带跟踪观测无法把延迟归因于某一初始化步骤或虚拟机调度。没有启动 Git，Windows 受控 Git 继续禁用。 / The observer verified protocol 5 and generation 7, then closed stdin before Configure. The Provider reported missing configuration and exited 1. The observer reaped PID 5116 and exited 0. The clocks have different origins. One traced run cannot isolate the cause of the delay. No Git job ran and controlled Git on Windows remains disabled.

本地证据保存在以下目录。 / Local evidence is in `target/shell43-cancel-phase-6bbd/followup-50d533/` including `native-desktop.log`, `launcher35.log`, `native-probe.cs`, `native-probe.log`, `native-probe.exit` and `*.libtest.log`.

清理后独立查询确认本轮进程为 0、任务和目录均不存在，磁盘可用 5,122,412,544 字节。 / An independent check after cleanup found no matching processes, scheduled tasks or directory and 5,122,412,544 bytes available. See `target/shell-evidence/verify36w.log`.

## 2026-12-14 RDP 前提复核 / RDP prerequisite check

在 `codex/shell-win43-rdp` 基线 `9fdc9c0fec` 核对了现有回执。历史 Session 0 样本的 Git 退出码是 `0xC0000142`。延长读取的交互样本收到 Provider 握手，随后服务端报告 `Git sandbox job cleanup is unconfirmed`，客户端得到 `UnexpectedEof`。较新的非提权控制台严格运行 0/6，独立观察在 97.421 秒收到 `Hello` 后关闭 stdin，未发送 `Configure`。另有启动器用例在 libtest 中通过，外层返回 212。事后查无残留证明当时检查时资源已消失，作业终态仍缺独立回执。 [历史桌面对照](2026-12-13-shell-pve-replay.md#windows-桌面对照--windows-desktop-comparison) · [续办汇总](2026-12-14-shell-authority-followup.md#windows-作业--windows-jobs)

The existing receipts were reviewed on `codex/shell-win43-rdp` at baseline `9fdc9c0fec`. The historical Session 0 Git sample exited with `0xC0000142`. The interactive sample with the extended read received the Provider handshake, followed by server-side `Git sandbox job cleanup is unconfirmed` and client-side `UnexpectedEof`. The newer unelevated console run passed zero of six strict cases. The separate observer received `Hello` after 97.421 seconds and closed stdin before sending `Configure`. Another launcher case passed inside libtest and returned 212 from its outer driver. The later cleanup check confirms absence at the time of that check. Independent job terminal evidence remains missing. [Historical desktop comparison](2026-12-13-shell-pve-replay.md#windows-桌面对照--windows-desktop-comparison) · [Follow-up summary](2026-12-14-shell-authority-followup.md#windows-作业--windows-jobs)

[前提探针](../../../qa/sandbox/windows_rdp_preflight.py)只对固定 `Windows-test` 别名发起非交互 SSH。PowerShell 通过 UTF-16LE `-EncodedCommand` 查询 `qwinsta`、采样时刻、观察进程会话号和系统盘可用字节。JSON 仅保留 `zou` 的会话号、传输候选和状态。成功解析快照返回 0，传输、查询或解析失败返回 2。12 月 14 日的 `rdp_candidate` 仅凭唯一活动 `zou` 行的 `rdp-tcp#` 会话名判断。所有回执均为 `verified_interactive_context=false`。账户身份、令牌提权、输入桌面、前台窗口归属和可信用户授权需在实际桌面独立确认。探针按英文 `qwinsta` 状态解析，遇到未知格式或状态即返回无效快照。

The [prerequisite probe](../../../qa/sandbox/windows_rdp_preflight.py) uses non-interactive SSH to the pinned `Windows-test` alias. Its UTF-16LE `-EncodedCommand` observes `qwinsta`, observation time, the observer process session and free system-drive bytes. The JSON keeps only `zou` session IDs, transport candidates and states. Exit 0 indicates a parsed snapshot. Exit 2 indicates a transport, query or parsing failure. The December 14 probe derived `rdp_candidate` from the `rdp-tcp#` session name on the single active `zou` row. Every receipt has `verified_interactive_context=false`. Account identity, token elevation, input desktop, foreground ownership and trusted user authorization require independent confirmation in the actual desktop. The parser recognizes English `qwinsta` states and treats unfamiliar formats or states as an invalid snapshot.

```bash
python3 -B -m unittest discover -s qa/sandbox -p 'test_windows_rdp_preflight.py' -v
python3 -B -m unittest discover -s qa/sandbox -p 'test_*.py'
python3 -B qa/sandbox/windows_rdp_preflight.py
```

| 本轮证据 / Current evidence | 结果 / Result |
| --- | --- |
| macOS 定向回归 / Focused macOS regressions | 7 通过。覆盖控制台、断线、未知或多活动会话、有效但未验证的 RDP 候选、无效输入、底层查询失败和 SSH 故障。 / 7 passed. Covers console, disconnected, unknown or multiple active sessions, an unverified RDP candidate, invalid input, underlying query failures and SSH failures. |
| macOS Sandbox QA | 85 项，83 通过、2 跳过。 / 85 cases, 83 passed and 2 skipped. |
| Windows-test `2026-12-14T09:09:18.417325Z` | SSH 返回 255，探针返回 2，无会话快照。 / SSH exited 255 and the probe exited 2 with no session snapshot. |
| Windows-test `2026-12-14T09:09:43.703762Z` | SSH 返回 255，报告 `connection_reset`。探针返回 2，无会话快照。 / SSH exited 255 with `connection_reset`. The probe exited 2 with no session snapshot. |
| Windows-test `2026-12-14T09:11:28.241510Z` | 达到本地 SSH 等待上限 30 秒。探针返回 2，无会话快照。 / The local 30-second SSH wait expired. The probe exited 2 with no session snapshot. |

本轮 #43 仍未达到可信 RDP 终态。当前会话、令牌和磁盘数据均未取得。交互任务、Windows 构建和 Git 执行次数均为 0。生产 Windows 仍只公布 Foreground 和 ControlledShell。真实桌面验证需要将 `Hello`、`Configure`/`Configured`、作业启动与取消、两路 EOF、单一终态、Job 清空和外层进程退出逐项关联，才能证明本次作业独立收束。原始预检 JSON 与 QA 日志保存在本工作树 `target/qa-shell43/`。

The trusted RDP terminal result for #43 is still open. Current session, token and disk data were unavailable. This run launched zero interactive tasks, Windows builds or Git executions. Production Windows advertises Foreground and ControlledShell. A trusted desktop replay needs to correlate `Hello`, `Configure`/`Configured`, job launch and cancellation, both EOFs, a single terminal receipt, an empty Job and the outer process exit to independently prove completion. Raw preflight JSON and the QA log are under `target/qa-shell43/` in this worktree.

## 2026-12-15 WTS 与 MSVC 复测 / WTS and MSVC rerun

预检 `9436b888b9` 要求唯一活动会话的名称及其 WTS 协议 2 同时成立。SSH 盘点超时从 30 秒调整到 180 秒，保留故障阶段，丢弃原始调试信息。Provider 期限不变。先复现七个误判，修复后定向 9 项通过，Sandbox QA 85 通过、2 跳过。

The probe now requires a single active session with an RDP station name and WTS protocol 2 for the same ID. SSH inventory waits up to 180 seconds and records only failure stages. Provider deadlines are unchanged. Seven negative cases failed before the fix. All nine focused tests passed afterward. Sandbox QA passed 85 with two skipped.

| UTC | 实测 / Observation |
|---|---|
| 13:30:29 | WTS 控制台 1，协议 0，RDP 连接数 0。 / Console 1, protocol 0, no established RDP connection. |
| 13:50:41 | 新探针确认控制台 1，协议 0。 / New probe confirmed console 1 and protocol 0. |
| 14:04:39 | Session 0 枚举 process 15、忽略 0，单测 117、忽略 6。仅运行六个无桌面单测，6 通过。 / Session 0 listed 15 process cases, none ignored, and 117 unit cases, six ignored. Only six non-desktop unit cases ran and passed. |
| 14:10:36 | 控制台，任务关联进程和计划任务均为 0，工作目录删除后确认不存在。 / Console only. Zero matching processes or scheduled tasks. Confirmed the disposable root absent after cleanup. |

源码来自 `ea958497e0` 和锁定子模块，包含 Provider、IPC、协议及 Cargo 工作区所需文件。源码包 SHA-256 为 `27000ee6192841b73e69e407be48bb9d8ccc024a20ead499747fb52659b24bef`。VS 18 x64、Rust 1.99.1，两个构建任务，关闭增量和调试信息，运行 `cargo test --frozen --target x86_64-pc-windows-msvc -p aleph-sandbox-provider --no-run`，1261.508 秒，退出 0。以下回传摘要与 Windows 侧一致。

The minimal workspace archive included the locked submodules and Provider, IPC and protocol sources from `ea958497e0`. The frozen build took 1261.508 seconds with VS 18 x64, Rust 1.99.1, two jobs, no incremental compilation or debug symbols. Exit code was zero. All three SHA-256 values matched after retrieval.

| 文件 / File | SHA-256 |
|---|---|
| aleph-sandbox-provider.exe | 43c323f2091555b36794457506caa78fa6ca7d2e260cf1ae1110a310813b8bf3 |
| process-3a96d1ead7e41a87.exe | b748d0095930033fa7fdd2ad595208ba26d3c6f6e739d8e6604de5a108218ffc |
| aleph_sandbox_provider-34f2db14bb3e23dd.exe | 3b00b780f4d376d52f546b086599589ccab46a7e7341a662d2dd8f6482efd84c |

本树 `target/validation/msvc/` 保存新程序和日志，旧产物 `05483793…` 不在当前检出。令牌、前台归属、真实 RDP 六项严格测试和 Git 终态未验。复跑时还原 process 驱动嵌入的 Provider 路径，在已核验的非提权 RDP 桌面按前节事件顺序重测。Windows 受控 Git 继续禁用。

New binaries and logs are in `target/validation/msvc/`. The historical binary was unavailable. Token, foreground ownership, six strict RDP cases and Git terminal receipt remain unverified. Restore the embedded Provider path and replay the preceding event sequence on a verified unelevated RDP desktop. Controlled Git stays disabled on Windows.
