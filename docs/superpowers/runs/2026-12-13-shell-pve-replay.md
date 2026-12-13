# Shell 原生测试复验 / Native Shell replay

范围为隔离分支 `codex/shell-native-auth` 从 `043d184646` 到 `5fa850b54a` 的本地验证。上次收据见[本机操作员登记](2026-12-13-shell-local-operator.md)。Windows 的历史桌面对照与当前 Provider 回归分开记录。未启用生产登记或原生授权。

Local verification covers the isolated branch from `043d184646` through `5fa850b54a`. See the [prior operator receipt](2026-12-13-shell-local-operator.md). The historical Windows comparison is separate from current Provider tests. Production enrollment and native authorization remain unavailable.

## Windows 失败位置 / Windows failure boundary

| 项目 / Item | 回执 / Evidence |
| --- | --- |
| 初次环境 / Initial environment | `Windows-test`, `zou`, console 1 Active, Rust 1.99.1 x86_64-pc-windows-msvc, MSVC 14.50.35717 Hostx64/x64, SDK 10.0.26100.0 |
| 对照样本 / Diagnostic input | `83e60f20d55a0f459b7d898ebfb89a40e0f5dd78` + explicit child LOCALAPPDATA, payload SHA-256 `797ea6778aa7f9f69c190920ced96e6d8c6a94953be71955d719ec16883ba14d` matched on both hosts |
| 构建 / Build | C drive 466,604,032 B → 0 B. `aleph-protocol` compilation reported `rustc-LLVM ERROR: IO failure on output stream: no space on device`. Cargo exit 101 |
| 初次回收 / First cleanup | `%TEMP%\aleph-native-msvc-e96105d0e8-9f37a1\target`, logical size 408,822,702 B. SHA-256, path, link and idle checks preceded removal. Free space rose to 365,568,000 B |
| SSH | OpenSSH for Windows 9.5, timeout after `SSH2_MSG_KEXINIT sent` or `Exceeded MaxStartups`, exit 255 before authentication |

这是历史诊断样本，当前 Windows Provider 已撤下该 Git 入口。初次构建时无法判断交互桌面是否仍会触发 `0xC0000142`。写满磁盘在前，SSH 故障在后，两者的因果关系未确认。仅使用指定别名、已固定的主机密钥和 IdentitiesOnly。首次检查保留了两份其他任务缓存。后经核对来源、时间和活动进程，清理已结束的 `cb8fd8e42e` 任务的 `release/deps` 缓存，可用空间从 365,408,256 增至 6,534,389,760 字节。再次检查时等待 67 秒仍未收到密钥交换回复，已停止该客户端。macOS 上用 PowerShell 7.7.1 复验了诊断脚本。模拟的一项指定测试通过、零项执行、名称错误和真实子进程失败分别返回 0、240、240、101。这些结果只覆盖脚本。恢复后先确认构建和缓存归属，再核对剩余空间、部署摘要、当前登录用户和会话。用同一对 MSVC 二进制对照 Session 0 和动态查询的 Interactive/Limited 会话，记录窗口归属、前台 PID、子进程退出码与清理结果。

The diagnostic input predates the withdrawal of Git from the Windows Provider. The first build could not establish whether desktop execution still produces `0xC0000142`. Disk exhaustion preceded the SSH failures. Causality is unknown. SSH used only the authorized alias with pinned host verification and IdentitiesOnly. Both caches were initially retained. After checking ownership, timestamps and running processes, removing the completed `cb8fd8e42e` build’s `release/deps` increased free space from 365,408,256 to 6,534,389,760 bytes. In a later check the local client still had no key exchange reply after 67 seconds and was stopped. A local PowerShell 7.7.1 rehearsal on macOS verified the diagnostic runner against four simulated results. It returned 0 for a single named pass, 240 for zero tests and a mismatched test name, and 101 for a failing child. These results cover the runner only. After recovery, check active builds and cache ownership, free space, deployed hashes and current login. Compare the same MSVC binaries in Session 0 and the dynamically identified Interactive/Limited session, recording window ownership, foreground PID, exit codes and cleanup.

### Windows 桌面对照 / Windows desktop comparison

历史样本的测试清单原先引用了归档外的依赖目录。只修正相对路径后构建成功。首次重跑时，Windows PowerShell 在子进程退出后取不到 ExitCode。改用 .NET Process 持有句柄，异步读取标准输出和错误。首两次计划任务超过等待时间，随后独立执行桌面探针，再用批处理启动同一测试。各次注册均为 Interactive/Limited，退出后核对任务已删除。测试没有发起提权。

The historical test manifest referenced dependencies outside the archive. Correcting the relative paths allowed it to build. Windows PowerShell initially lost the exit code. The SSH harness retained a .NET Process and drained both streams asynchronously. Two scheduled tasks timed out. A desktop-only probe and then a batch launcher ran under Interactive/Limited. The test checked task removal and requested no elevation.

| [同一组程序 / Same binaries](2026-12-13-shell-pve-replay/windows-comparison.txt) | SSH | Interactive/Limited |
| --- | --- | --- |
| 会话 / Session | 0 | 1 |
| 交互与提权 / Interactive, elevated | 0, 1 | 1, 0 |
| 前台窗口 PID / Foreground PID | 0 | 6252 |
| 测试结果 / Fixture result | 101, 4.28 s | 101, 695.58 s |
| 到达位置 / Last evidence | Provider ready, Git exit -1073741502 (`0xC0000142`), reaped | `tests/git_pipe.rs:107` read timeout before Provider startup acknowledgement |

两次执行使用相同的历史 Provider、Git 和测试二进制。两种启动方式和进程令牌不同，不能把差异单独归因于桌面。前台 PID 表示本次桌面的前台窗口，不代表属于 Aleph。

The Provider, Git and test executables matched. Launch methods and process tokens differed, so the comparison cannot isolate the desktop as a cause. The foreground PID describes the desktop at sample time and does not identify an Aleph window.

第三次对照只修改历史测试程序，将 `read_frame` 的等待时间从 10 秒延长到 240 秒，保留 10 秒执行限制。Session 1、WinSta0、完整性级别 8192、无提权，前台 PID 5612。此轮取得 Provider PID 6916，但随即收到 `Git sandbox job cleanup is unconfirmed` 和 `UnexpectedEof`。历史版本 `crates/aleph-sandbox-provider/src/session/git.rs:132` 在 `control.settled()` 返回 false 时关闭连接，未取得 Git 退出码。测试耗时 901.31 秒，退出 101，计划任务已删除。不能据此断定出现与 SSH 相同的错误或已实现 Windows 隔离 Git。

A diagnostic build changed only the historical fixture’s frame read deadline from 10 to 240 seconds. Execution retained its 10-second limit. The unelevated session 1 probe reported WinSta0, integrity 8192 and foreground PID 5612. Provider PID 6916 completed the handshake. The historical session then reported unconfirmed cleanup at `git.rs:132` and the client received early EOF. No Git exit code was delivered. The test exited 101 in 901.31 seconds and the task was removed. The SSH error remains unconfirmed on the desktop. Windows isolated Git remains unavailable.

随后查询本轮 5 个计划任务名称、测试目录下的相关可执行文件及 PID 6916 和其直接子进程，匹配的计划任务和进程均为 0。C 盘剩余 4,157,378,560 字节。事后检查无法补足退出当时缺失的回执。

A later check found no matching entries for the five task names or relevant test-directory processes, PID 6916 and its direct children. The C drive had 4,157,378,560 bytes free. A later observation cannot recover a missing completion receipt.

### 当前 Provider / Current Provider

[测试回执](2026-12-13-shell-pve-replay/provider-tests.txt)涵盖 Provider 和 IPC。Windows 先检查平台是否支持 Git 模式，拒绝时报告 `UnsupportedPolicy`，特性为 `GitObjectType`。原断言只接受 `CapabilityDenied`，实测在 `tests/process.rs:573` 失败。`5fa850b54a` 按平台断言具体类型，各端仍须满足未启动、未回收子进程。生产入口没有变化。

The linked receipts cover the Provider and IPC. Windows checks mode availability first and reports `UnsupportedPolicy` for `GitObjectType`. The old assertion required `CapabilityDenied` and failed. Commit `5fa850b54a` tests the platform-specific error and still requires no child spawn or reap. No production entry changed.

| 平台 / Platform | 常规通过 / Passed | 失败 / Failed | 忽略 / Ignored | 另跑 / Separate |
| --- | ---: | ---: | ---: | --- |
| macOS | 172 | 0 | 0 | — |
| Debian | 165 | 0 | 2 | 2 passed |
| Windows MSVC | 165 | 0 | 5 | 4 AppContainer profile tests and 1 administrative WFP test not run |

Debian 在委派的 systemd 子组中单独执行两项原生用例。日志提示 `cgroup subtree_control write rejected`，未验证 SP-5。Windows 使用独立离线工作区，保留原始清单和锁文件。依赖包均与原锁文件的名称、版本和校验值对应。该次构建沿用 `989e844deb` 的两个 crate 和协议源码，唯一差异为已核对 SHA-256 的 6 行测试补丁。首次完整构建使用 4 GiB 启动门槛。重跑只重编测试，在 4,153,823,232 字节可用空间下，将临时脚本启动门槛定为 3 GiB，运行时仍保留 2 GiB。仓库的默认值未变。

Debian ran the two native tests separately with systemd delegation. A subtree control warning means SP-5 was not verified. Windows used a reduced offline workspace retaining the original manifest and lock. Package names, versions and checksums matched the original lock. Only the six-line test patch, checked by SHA-256, differed from the two crates and protocol source at `989e844deb`. The initial build required 4 GiB free. For the incremental test with 4,153,823,232 bytes available at inspection, a temporary wrapper required 3 GiB at start and retained the 2 GiB running reserve. Repository defaults remain unchanged.

### Windows 管道实测 / Native pipe tests

在 Windows 上对 `9fc5a513ec` 的三个测试模块运行 [16 项检查](2026-12-13-shell-pve-replay/windows-qa.txt)，15 项通过，跳过 Unix 套接字检查，耗时 32.090 秒。两个独立进程使用同一个程序文件分别监听管道，客户端必须认出实际连接的服务端。反向检查用状态管道识别客户端。另有普通 Git CLI、分帧对话与构建磁盘保护检查。该记录保留实际用例名与状态，省略终止测试子进程时的系统提示。

Three Windows test modules at `9fc5a513ec` ran 16 cases in 32.090 seconds. Fifteen passed and one Unix socket case was skipped. Two instances of one executable listened on different pipes. The client identified its actual server, and a status pipe identified its client. The run also included ordinary Git, dialogue and disk guard cases. The receipt omits a child termination message printed during a disk guard test. The Windows desktop application was not exercised by these tests.

## 已复验 / Verified locally

| 检查 / Check | 结果 / Result |
| --- | --- |
| `python3 -m unittest discover -s qa/sandbox -p 'test_*.py'` | macOS 55 passed, 1 skipped (native Windows pipe). Debian 53 passed, 3 skipped. Mocked Windows checks exercise the PID direction, wrong image, wrong process and exit during measurement. |
| `python3 -m unittest -v scripts.tests.test_nsh_package` | macOS 23 passed, 2 skipped (production update key and Linux ELF). Native microphone usage declaration restored. WebView media access unchanged. |
| `python3 -B -m unittest -v scripts.tests.test_nsh_package.StandaloneStaging` | Debian 3 passed, including native ELF stripping with unchanged Cargo output, provider staging and installer integrity checks. |
| `python3 qa/nsh_desktop_ipc_smoke.py --ipc-only --check-peers SERVER HOST NEW_LOG` | macOS exit 0, both child PIDs and image digests matched, health succeeded, the client refused after shutdown. Server SHA-256 `d258a3ca0fda0d83edffbf6b50b873f1f2cdc36b93acd9cd82440895500c3006`, host `6f2a32c14bcf301cb940717d81184d30b4ef514de55a1b271b42350806f02967`. |
| `python qa/nsh_desktop_ipc_windows.py smoke SERVER HOST --gateway-log NEW_LOG --local-only --check-peers` | Pending real Windows run. No SMB control pair in this mode. |

[构建保护](../../../qa/sandbox/native_build.py)以隔离的 `CARGO_TARGET_DIR` 所在卷为准。4 GiB 启动下限、2 GiB 运行余量是为测试选择的保护值。以历史空闲值重放时未创建子进程，运行中模拟降至阈值以下时回收了进程，正常与失败退出码 0 和 101 均透传。轮询不能保证挡住两次检查之间的突发写入。

The [build guard](../../../qa/sandbox/native_build.py) checks the volume of an isolated `CARGO_TARGET_DIR`. The 4 GiB start and 2 GiB runtime margins are QA choices. Replaying the historical free space prevented launch, a simulated runtime drop stopped the child, and exit codes 0 and 101 were preserved. Polling cannot guarantee protection against writes between samples.

归档成员的摘要与运行时程序文件测量分开验收。两者都不证明正式平台签署、活跃操作员或机器密钥。Debian 在宿主直接编译，`7c173a29d6` 修正了测试缺失的导入。重编译收到 SIGKILL，内存事件显示一次 OOM kill。XFCE 安装期间暂停，安装完成后恢复。全程直接使用 Debian 13，未使用 Ubuntu 容器。

Archive member digests and runtime image file checks are separate. Neither proves platform signing, interactive operator identity or machine key custody. Native Debian compilation no longer reported the missing test import after `7c173a29d6`. The compiler received SIGKILL and memory events recorded one OOM kill. The builds paused during XFCE installation and resumed on Debian 13 after setup. No Ubuntu container was used.

## 受控 Git 实测 / Controlled Git replay

在两台机器运行 `python3 qa/sandbox/shell_interaction.py gateway --measure-input --binary SERVER --out NEW_DIR`。脚本来自 `1991ddb040`，传输归档 SHA-256 为 `a13dcebaeefc445e7bddc367458e8f556e176fbf915da87d331b81a28e5a9e13`。合成模型发出工具请求到收到结果计为一次往返。每台机器在同一 Git 进程中测 30 次。中位数取中间两项平均值，p95 取排序后第 29 项。原始结果只移除了本地启动参数。

Both machines ran the command above with the same QA revision. Each sample spans the synthetic model's tool request through result delivery. Thirty samples share one Git process per machine. The median averages the two middle observations and p95 uses rank 29. Receipts omit only the local invocation.

| 实测 / Receipt | Git PID | p50 ms | p95 ms | 退出 / Exit |
| --- | ---: | ---: | ---: | ---: |
| [macOS](2026-12-13-shell-pve-replay/macos-gateway.json) | 30523 | 169.22 | 194.25 | 0 |
| [Debian](2026-12-13-shell-pve-replay/debian-gateway.json) | 61989 | 1094.39 | 1122.58 | 0 |
| [Debian 989e844deb A1](2026-12-13-shell-pve-replay/debian-idle-gateway.json) | 64355 | 1015.11 | 1099.51 | 0 |
| [Debian 90273dda06 B1](2026-12-13-shell-pve-replay/debian-after-gateway.json) | 68711 | 181.97 | 188.39 | 0 |
| [Debian 90273dda06 B2](2026-12-13-shell-pve-replay/debian-b2-gateway.json) | 69860 | 180.59 | 192.17 | 0 |
| [Debian 989e844deb A2](2026-12-13-shell-pve-replay/debian-a2-gateway.json) | 71033 | 981.42 | 1005.18 | 0 |

两端均拒绝未配对、跨会话、过期提示和错误输入，断线后作业状态为已终止，重连与重启后旧作业均拒绝写入及 EOF。未绑定时拒绝安装、登录和解锁。PID 61989 同时编译 Core，不计入下述对照。

A 和 B 的 Debian dev 二进制之间，生产源码仅改变 Provider 文件摘要实现。每组的沙箱 Provider 和清单 SHA-256 相同。分别按 A→B 和 B→A 比较，B 的往返中位数为 A 的 1/5.58 和 1/5.43。反向对照首次运行 A 在输入延迟阶段收到 `turn_model_timeout`，未取得完整样本，使用相同参数单独重跑 A 得到 A2。超时原因未确定。结果仅适用于所测构建，不外推到发行包或其他平台。

Both systems rejected unpaired access, foreign sessions, stale prompts and invalid input. A disconnect killed the job. After reconnect and restart the old job rejected writes and EOF. Without enrollment all three native actions were refused. PID 61989 overlapped a Core build and is excluded from the comparison.

Only the Provider file digest implementation changed in production source between Debian dev binaries A and B. Provider and manifest digests matched throughout. The A/B median ratios were 5.58 and 5.43 in forward and reverse order. During the reverse comparison, the first A run ended with `turn_model_timeout` during input measurement and yielded no complete series. A2 is a separate retry with the same parameters. The cause remains unknown. These measurements apply only to the tested dev builds.

Debian 的首次重启检查超时。扩展到 163 条历史消息仍未找到对应回复。复查发现重启时会话还有活动任务，历史从 158 条变为 159 条后才空闲。测试现在等会话的运行任务和待处理请求清空后再启用单轮模型，仍检查原超时和运行编号。未修改 Gateway 的恢复语义。

The initial Debian restart check timed out even with 163 history rows. A diagnostic run observed an active turn after startup and an idle session only after history grew from 158 rows to 159. The fixture now waits for both the active run and pending work to drain before arming the single-turn model. The original timeout and run ID checks remain. Gateway recovery behavior is unchanged.

## Provider 摘要开销 / Provider digest cost

停止编译后，在 Debian 运行 [分段脚本](2026-12-13-shell-pve-replay/git_timing.py)。[15 次观测](2026-12-13-shell-pve-replay/git-io.jsonl)中，工具请求到首次观察到 Git 读取的中位数为 621.06 ms，观察到写出到模型收到结果为 363.65 ms。每次读写落在同一次轮询中，2 ms 是请求的轮询间隔，不能推断 Git 耗时为零。脚本在 Git 启动后采样本轮子进程的计数器，记录纳秒值。这两段时间都包含其他工作，不能单独归因于摘要校验。

With compilation stopped, run the timing script from the checkout root with the path to the staged server. Across 15 observations on Debian the median from tool request to observed Git read was 621.06 ms, and from observed write to model receipt was 363.65 ms. All reads and writes appeared within the same poll. A requested 2 ms polling interval cannot establish zero elapsed time. Sampling starts after Git launches and records nanoseconds using the child’s I/O counters. Both intervals include other work and cannot be attributed solely to hashing.

[微基准](2026-12-13-shell-pve-replay/digest.rs)使用 Rust 2021、sha2 0.11.1、ring 0.17.14。用同一个 Provider 文件路径作为唯一参数。每轮交替先后顺序，预热 5 轮，测量 30 轮，计时包含重新打开文件、完整读取和计算摘要。每次计时结束后与同一份参考摘要核对。Debian 使用 10,056,808 字节的沙箱 Provider。macOS 使用 SHA-256 为 `2d0d8c0de7f375ecc1d0d9441e768c1c2d6ddf3b6e854a1b8c0429bd53baab00` 的沙箱 Provider，期间另有 Core 编译任务。单位为毫秒。

The benchmark uses Rust edition 2021, sha2 0.11.1 and ring 0.17.14. Pass the same Provider path as the only argument. Five warmups precede 30 alternating pairs. Timing covers opening the file, reading it in full and computing SHA-256. Each result is checked against the same reference after timing. The macOS samples overlap a separate Core compile. Values are milliseconds.

| 平台与配置 / Profile | sha2 p50 | ring p50 | sha2 p95 | ring p95 |
| --- | ---: | ---: | ---: | ---: |
| [Debian dev](2026-12-13-shell-pve-replay/debian-dev.csv) | 289.759 | 26.620 | 309.216 | 28.240 |
| [Debian release](2026-12-13-shell-pve-replay/debian-release.csv) | 46.221 | 26.180 | 48.479 | 27.327 |
| [macOS dev](2026-12-13-shell-pve-replay/macos-dev.csv) | 54.614 | 4.331 | 86.194 | 9.728 |
| [macOS release](2026-12-13-shell-pve-replay/macos-release.csv) | 4.285 | 3.831 | 7.013 | 5.556 |

`90273dda06` 仅替换逐块校验的 SHA-256 实现，不缓存成功结果。通过修改 256 KiB + 1 字节文件的最后一字节，验证相同大小、相同路径的不同内容仍被拒绝。`bc4b8e45df` 独立编译的安装校验模块 [7 项测试通过](2026-12-13-shell-pve-replay/focused-tests.txt)。

Commit `90273dda06` changed the streaming SHA-256 implementation without caching verification. The test changes only the last byte of a 256 KiB + 1 byte file and checks that verification still rejects it at the same path and size. The provider installation module passed seven tests in isolation.

## Unix 文件锁 / Unix lock lifetime

macOS 定向运行在 `src/utils/atomic_io.rs` 触发一次锁竞争，682 通过、1 失败、1 忽略。复制受锁文件描述符并保持副本存活，能够稳定复现释放守卫后仍返回 `WouldBlock` 的情况。首次失败时是否有并发派生的子进程持有副本，未直接观测。`c2cee2e4e3` 在 Unix 守卫析构时主动解锁，未增加重试。macOS 与 Debian 各自独立编译该模块，均为 [9 项通过](2026-12-13-shell-pve-replay/archive-lock.txt)。

The macOS targeted suite reported 682 passes, one failure and one ignored test. Keeping a duplicate file descriptor open reproduced `WouldBlock` after dropping the guard. No trace establishes who held a duplicate in the first failure. At `c2cee2e4e3` the Unix guard explicitly unlocks at drop. All nine tests of the isolated module passed on macOS and Debian.

macOS 重新编译 `c2cee2e4e3` 后用 4 个测试线程和默认并发各跑一次，两轮均为 700 通过、0 失败、1 忽略，分别耗时 16.33 和 10.48 秒。前一版 684 个名称全部保留。用相同 SHA-256 的测试程序在受信安装位置单独运行 Seatbelt，1 项通过。复验命令如下，测试目录位于本工作树内。

Both four-thread and default-concurrency runs at `c2cee2e4e3` passed 700 tests with one ignored in 16.33s and 10.48s respectively. All 684 earlier names remained. Seatbelt passed separately using the same executable digest at a trusted installation path. Run the following from the isolated checkout.

~~~bash
RUST_MIN_STACK=16777216 CARGO_TARGET_DIR="$PWD/target" cargo test --config 'profile.test.package.alephcore.debug=0' --config 'profile.test.package.alephcore.codegen-units=256' --locked -p alephcore --lib -- \
  bash_interaction protected_input:: command_policy:: scrub:: bash_jsonl bash_exec automation_tool security_kernel_hook:: fixed_jsonl_calls_project_before_trace_and_replay private_input_result name_repair:: task11_rewrite_tests:: shell_dialogue:: shell_authority:: shell_workspace:: shell_auth:: desktop_capability:: exec_approvals:: shell_access:: shell_lifecycle:: shell_policy:: workspace::tests:: turn_permissions:: exec_tier:: tool_permissions:: gate_chain:: process_registry:: partial_output shell_native:: shell_origin_cannot_be_replayed exec::parser:: shell_session_guard old_git_writer_protocol paired_shell_approval_reaches_fixed_consumer atomic_pipe:: shell_session:: shell_workspace:: configured_observation_requires shell_archive_lock shell_workspace_archive_guard operator_requester:: shell_session_witness shell_account_contention fixed_git_provider_failure sandbox_stop_timeout_blocks_reenable shell_operator_ gateway::security::store:: approval::operator_requester:: gateway::channel_policy:: gateway::desktop_capability::session:: gateway::handlers::exec_approvals:: sandbox::scrub:: tools::protected_input:: bash_exec shell_access automation_tool partial_output shell_policy command_policy:: exec_tier:: tool_permissions:: turn_permissions:: gate_chain:: bash_jsonl process_registry:: provider_install:: atomic_io:: --test-threads=4
~~~

[计数脚本](2026-12-12-shell-native-auth/count_lines.py)在与 `3bd72ddd2b` 的差异路径上统计，含注释和空行，生产代码 54,466 → 59,737，净增 5,271 行。未达到减半和 100 倍加速目标。

The linked counter covers changed paths relative to `3bd72ddd2b` and includes comments and blank lines. Production code grew from 54,466 to 59,737 lines, up 5,271. Neither the 50% reduction nor the 100× performance goal was met.

## Panel 全量回归 / Panel regression suite

| 版本 / Revision | 通过 / Passed | 失败 / Failed | 耗时 / Elapsed |
| --- | ---: | ---: | ---: |
| 前轮 / Previous run | 698 | 6 | 12m33s |
| `989e844deb` | 700 | 4 | 12m39s |
| `6ef365361e` | 702 | 2 | 11m35s |
| `dbbe6faa03` | 704 | 0 | 11m15s |
| `dbbe6faa03` 复跑 / Repeat | 704 | 0 | 11m17s |

`nsh check interfaces/panel` 和 `nsh test interfaces/panel` 在 macOS 运行。首尾逐名比对，704 项均保留。`c408ce86d1` 修正模式列表的重复刷新。后续仅修改测试，延迟回执时以请求开始和目标视图生效为同步条件，核对切换后旧回复未覆盖当前内容。各轮失败用例并非完全相同，不用这组时间评估产品性能。

macOS ran the Panel type check and full headless suite. All 704 original test names matched the final list. Commit `c408ce86d1` fixed a mode refresh loop. Subsequent Panel changes affected only tests. Held replies now wait for request start and observable view transitions, preserving stale-response checks. Failures varied between runs. The durations do not measure product performance.

## Linux 固定输入 / Linux fixed input

[复验脚本](../../../qa/sandbox/fixed_jsonl_linux.py)与[运行方式](../../../qa/README.md)覆盖同一份沙箱 Provider 的两条路径。未委托的 SSH 会话没有发出 ready，未启动 jq。委托组内同一个 jq 子进程收到 46 字节，在 EOF 前返回对象、数组和字符串三项摘要，退出 0，控制组已回收。`systemd-run` 记录该次复测为 105 ms，峰值内存 10.4 MiB。脚本的 SHA-256 为 `15574b8c227123db09e7237445e32a54e738f152c644950258a482c3494e6244`。这个结果仅覆盖 Provider。

The [replay](../../../qa/sandbox/fixed_jsonl_linux.py) uses the [same binary in two contexts](../../../qa/README.md). The ordinary SSH run refused before ready without launching jq. In a delegated supervisor subgroup, one jq child accepted 46 bytes and returned all three summaries before EOF. The child exited 0 and its group was removed. systemd recorded 105 ms and a peak of 10.4 MiB for the delegated probe. These are Provider measurements only.

## Debian 13 与远程桌面 / Debian 13 and XRDP

本机与 Debian 用 `989e844deb7a76a32d59786f572791e0bf54050f` 的同一份程序源码。核对主归档和两个子模块的 Git 提交及归档摘要。桌面测试脚本单独来自 `83a32a645fc0c6554045c7bd3baebcbe41072c26`，两个版本之间只有测试变更。NSH 0.8.0 在 macOS 生成 Panel，两个嵌入文件逐一核对。Debian 的 NSH 命令行版本为 0.7.2，宿主依赖锁定 0.8.0。

The application sources on both machines match `989e844deb7a76a32d59786f572791e0bf54050f`. Git archive identities and digests matched for the application and both submodules. The separate QA archive is from `83a32a645fc0c6554045c7bd3baebcbe41072c26`, a test-only change. The two embedded files built with NSH 0.8.0 on macOS matched after transfer. Debian has NSH CLI 0.7.2 and the Rust host depends on 0.8.0.

| 文件 / Input | SHA-256 |
| --- | --- |
| aleph-server (Debian 90273dda06) | `4b1477e4482e1c07dff98495cede45dddc97215e75b781cef8b175008d4063ab` |
| aleph-server (Debian 989e844deb) | `2d49091ea66df06ee4436913c219e64b00c52efeb3a2a7077d44acd0e9e664e3` |
| aleph-nsh-shell (Debian) | `a0bfd5232708f128e430c4314a1a81d3cde384bcb4c47d9841d0635732aa5305` |
| aleph-sandbox-provider (Debian) | `005de2168c444e881ff041a94c8c556f5a62236bac5c96ca7c0c0399155ad1bd` |
| aleph-computer-use-provider (Debian) | `31f1c378823e02cfbb9ad93d0a14c09cdc58d9fe76e7503b25fac1f7c6cbb46b` |
| Cargo.lock | `acbd4e993907ea048b536657ce3ed706e230cdc7e195b3224c063559d4ce4a79` |
| bundle.js | `8a35233e01abd477a150f0199c354d2f229afcf5ca89753a3d7b3ca136f101cc` |
| capabilities.json | `e63931e3521b116685a788d201eca4cf2009b3e89352de14de60686f9d327cfa` |
| qa/nsh_desktop_ipc_smoke.py | `387b1d650c49fbb13d3fad5382a19a5ee5020a2fd6b06f7372ff1daa33d80caf` |

在没有交换空间的 13,916 MiB 宿主上，测试和服务端编译均触发可用内存低于 1,000,000 KiB 的保护。服务端最后一次采样为 984,352 KiB。复用[此前的受限构建](2026-12-04-zahir-production-replay.md)与[大规模测试](2026-12-10-plugin-tool-cross-interface-pve.md)经验，临时启用 24 GiB 交换文件。单个 Cargo 任务，Core 128 个代码生成单元，关闭调试信息和增量编译，systemd 的 MemoryHigh、MemoryMax、MemorySwapMax 分别为 9、10、22 GiB。原生服务端构建 19m54s，峰值内存 9 GiB、交换空间 6.5 GiB，退出 0。

With 13,916 MiB of RAM and no swap, both the test and server builds hit the guard below 1,000,000 KiB available. The server sample was 984,352 KiB. Following prior bounded builds, the retry used a temporary 24 GiB swap file, one Cargo job, 128 Core codegen units, no debug info or incremental builds, and systemd memory high, maximum and swap maximum of 9, 10 and 22 GiB respectively. The native dev server built in 19m54s, peaking at 9 GiB memory and 6.5 GiB swap, exit 0.

在 Debian 验证 `989e844deb` 的 Core 时，调整了该次编译服务的 MemoryHigh 至 11 GiB、MemoryMax 至 11,520 MiB。服务用时 46 分 2 秒，峰值内存 11 GiB、交换空间 12.6 GiB，OOM 终止 0 次。Core 定向运行 28.30 秒，694 通过、0 失败、1 忽略。随后已移除该次临时交换文件，SwapTotal 为 0。

For the Debian Core test build at `989e844deb` the service limits were adjusted to 11 GiB high and 11,520 MiB maximum. Runtime was 46m02s with 11 GiB memory and 12.6 GiB swap peaks, no OOM kills. The targeted run finished in 28.30s with 694 passes and one ignored case. The temporary swap was removed and SwapTotal returned to zero.

[定位对照的退出记录](2026-12-13-shell-pve-replay/focused-tests.txt)包含 `989e844deb` 的单独审批用例和 `01cc810083` 的脚本对照。同一测试程序放在 deps 子目录失败两次，放到已安装 Provider 的服务端旁通过四次。环境变量只启用测试，Provider 定位实际依赖当前可执行文件。[复验入口](../../../qa/sandbox/paired_jsonl_linux.sh)在委派的 systemd 子组内执行，检查指定用例恰好通过一次并回收临时副本。真实审批测试通过，零测试与失败退出两个对照均被拒绝。

The ignored approval case failed twice with the same executable under deps and passed four times beside the staged server. The environment variable gates the test. Provider discovery uses the running executable. The wrapper then passed the actual case under systemd delegation and rejected both the zero-test control and a failing child. Temporary runner cleanup passed.

`90273dda06` 的服务端复编用时 24 分 51.657 秒，内存峰值 9 GiB，交换空间峰值 6.7 GiB。测试前核对本次 16 GiB 临时交换文件的归属、权限和 UUID，关闭并移除该文件。`SwapTotal` 为 0，OOM 计数为 0。

The server rebuild at `90273dda06` took 24m51.657s and peaked at 9 GiB resident memory and 6.7 GiB swap. After checking owner, mode and UUID, the second temporary 16 GiB swap file was deactivated and removed before measurement. SwapTotal and the OOM kill count were zero.

`xfreerdp3` 3.15.0 使用 TLS 和已核对的证书指纹。无交互输入时在认证提示退出，代码 145。未输入口令。SSH 下的 `--rdp --ipc-only --check-peers` 在创建服务日志前拒绝。此检查要求当前用户已在未锁定的 XRDP 桌面里，核对显示器、本轮 Panel 的连接状态、窗口进程和前台窗口。它是测试条件，不是登记信任来源。

FreeRDP 3.15.0 requested TLS with a pinned certificate. Without interactive input the client exited at the authentication prompt with code 145. No password was supplied. Under SSH, `--rdp --ipc-only --check-peers` refused before creating the server log. This probe requires an unlocked XRDP session for the current user and checks the display, Panel connection, window owner and foreground window. The probe cannot authorize enrollment.
