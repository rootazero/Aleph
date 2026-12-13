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

计划任务动态识别 `zou` 的活动会话 `1`，以 `Interactive`、`Limited` 注册并启动。首个状态为 `Running`，结果码 `267009`。交互测试退出回执和本轮清理复核须以随后读回的日志为准。 / The scheduled task identified `zou` in active session `1`, registered with `Interactive` logon and `Limited` run level, and started. The first query returned `Running` and status `267009`. The interactive exit receipt and cleanup confirmation depend on the subsequent readback.
