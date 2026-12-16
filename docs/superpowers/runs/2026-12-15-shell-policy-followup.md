# Windows Shell 双通道和回收复测 / Windows Shell transport and cleanup follow-up

[初测与原型 / Initial run and prototypes](2026-12-15-shell-policy-windows.md) · [运行条件 / Runtime conditions](../../reference/SANDBOX.md) · [设计 / Design](../specs/2026-12-14-shell-policy-design.md)

## 实机权限 / Live permissions

Windows x64，PowerShell 7.6.11，Rust 1.99.1，Python 3.14。使用调试断言和 `aleph-client/qa-windows-desktop-ipc` 构建服务。两个进程在同一 Windows 账户下并行运行。桌面进程通过命名管道启动，Web 通过另一实例的配对 Gateway 连接。两端沿用同一聊天标签。表内每格为审批提示次数 / 实际写入次数。Ask 测试选择拒绝。

Windows x64 with PowerShell 7.6.11, Rust 1.99.1 and Python 3.14. A debug build with the opt-in client feature ran a named-pipe desktop instance and a paired Web Gateway in parallel under the same account. Both used the same chat label. Each cell counts approval prompts / observed writes. The operator denied Ask.

| 入口 / Origin | Plan | Ask | Auto | Full | 全局拒绝 / Global deny | Agent deny | 入口拒绝 / Ingress deny |
|---|---:|---:|---:|---:|---:|---:|---:|
| Desktop IPC | 0/0 | 1/0 | 0/1 | 0/1 | 0/0 | 0/0 | 0/0 |
| Paired Web | 0/0 | 1/0 | 0/1 | 0/1 | 0/0 | 0/0 | 0/0 |

桌面进程的 8 次 TCP 监听采样均为零。两端分别拒绝未绑定的登录、安装、解锁和未登记的交互命令。未观察到快捷指令分派。早期诊断版曾一次漏掉 Web Ask 提示，未确认原因。随后诊断版及带特性的构建均通过。这些测试不覆盖跨账户访问控制，Windows 默认构建保留关闭状态。

All eight desktop TCP listener samples were zero. Both origins refused unbound login, installation and unlock requests and an unregistered interactive command. Shortcut dispatch was unobserved. One early diagnostic run missed a Web Ask prompt for an undetermined reason. Both the repeated diagnostic and the feature build passed. Cross-account access remains unverified and Windows IPC stays off by default.

### 运行中切换入口策略 / Live policy changes

[双通道脚本](../../../qa/sandbox/shell_interaction.py)使用上表的服务端和 `eb1652714c` 的 Provider。两端分别在当前进程内把 Bash 从允许改为拒绝，再恢复允许。每步校验保存响应和独立查询中的配置值及生效值。另一入口始终保持拒绝。以下结果单列，不计入上面的 14 项。

The [dual-transport probe](../../../qa/sandbox/shell_interaction.py) used the same server with the provider from `eb1652714c`. Each running instance denied Bash and then restored it. The save reply and a fresh query agreed on configured and effective rules. The opposite entry remained denied. These checks are separate from the 14 cases above.

| 入口 / Origin | 禁用后可见 / Visible after deny | 写入 / Writes | 恢复后可见 / Visible after restore | 写入 / Writes |
|---|---|---:|---|---:|
| Desktop IPC | 否 / No | 0 | 是 / Yes | 1 |
| Paired Web | 否 / No | 0 | 是 / Yes | 1 |

同一轮还检查了四次 Ask 单次批准。两端分别在规则不变时写入一次。在审批等待期间撤销再恢复当前入口的权限，两端均收到批准响应，但都返回拒绝，写入零次。脚本只对会话、随机标记文件命令和可选决定都匹配的请求发出单次批准。

Four additional Ask cases used single-use approvals. Each transport wrote once under unchanged rules. After revoking and restoring the rule while approval was pending, both resolution calls succeeded but the tools refused execution and wrote nothing. The probe matched the session, unique marker command and decision set before approving.

一次早期联测在第 12 项后超时，未定位到具体调用。用同一进程依次监听 0、1、2、0 个端口，先加 IPv4 再加 IPv6。PowerShell 四次查询用时 5277、4778、4990、5157 毫秒。直接读取系统 TCP 表用时 29.30、0.22、0.29、0.18 毫秒。两种方法计数一致。这是验收脚本开销，不能代表 Shell 执行延迟。

One earlier run timed out after 12 cases. The failing call was undetermined. A fixture opened IPv4 and then IPv6 listeners before closing both. Both queries reported 0, 1, 2 and 0. PowerShell took 5277, 4778, 4990 and 5157 ms. Reading native owner tables took 29.30, 0.22, 0.29 and 0.18 ms. This measures test overhead only.

## 输出与等待 / Output and waiting

在 AppContainer 中，PowerShell 启动时枚举驱动器遇到拒绝访问。实测进程工作目录仍正确，PowerShell 提供程序的位置却偏离工作目录。旧脚本退出 0 但没有创建相对路径文件。加上进程私有的工作区驱动器后，文件出现在预期位置。前后均为受限语言。PowerShell 仍写入驱动器诊断，严格流式比较在预热期以 `first_read_stderr` 失败。

PowerShell hit access denial during drive enumeration inside AppContainer. The process working directory stayed correct while the provider location drifted. The original command exited zero without creating the relative file. Mounting the working directory on a process-local drive produced the expected file under the same constrained language mode. PowerShell still reported the drive error. Strict streaming failed at warm-up with `first_read_stderr`.

[固定样本 / Fixed schedule](2026-12-15-shell-window-count.csv) 使用 `c1253ed882` 和 `34fd76a4c4` 的调试程序，工作区修正对两侧相同。只单列精确匹配的驱动器诊断。重试间隔 1200 毫秒，候选首段读取请求额外允许 3500 毫秒等待。每组 5 次预热和 30 次测量，轮换次序。诊断脚本沿用 `windows_shell_wait.py` 的单次作业，记录失败并继续下一轮。预热失败 2/15 和 1/15，正式失败 4/90 和 7/90。按双方均成功的样本计算最近秩 p50 / p95，单位毫秒。编译同时进行，不据此推断性能变化的原因。Gateway 峰值工作集分别为 223731712 和 223330304 字节。

The fixed schedule used the two debug builds above with the same working-directory correction. Only exact drive diagnostics were counted separately. Both retried after 1200 ms. Candidate first reads also allowed a 3500 ms wait. Five warm-ups and thirty measurements alternated order for each workload. A diagnostic harness retained each failed turn and continued with the next scheduled trial. Warm-up failures were 2/15 and 1/15. Measured failures were 4/90 and 7/90. Nearest-rank p50 / p95 in milliseconds use only mutually successful trials. Concurrent builds prevent attribution. Peak Gateway working sets were 223731712 and 223330304 bytes.

| 指标 / Metric | 配对数 / Pairs | 基线 / Base | 候选 / Candidate |
|---|---:|---:|---:|
| 一行首段 / Short first output | 24 | 2724 / 2743 | 1999 / 14322 |
| 一行完成 / Short completion | 24 | 5106 / 12215 | 4870 / 17382 |
| 多行首段 / Staged first output | 27 | 2733 / 2785 | 2097 / 3967 |
| 多行完成 / Staged completion | 27 | 4605 / 5554 | 3987 / 14871 |
| 修复前取消 / Cancellation before teardown fix | 29 | 2161 / 2884 | 2174 / 2308 |

## 取消与进程回收 / Cancellation and process cleanup

Windows 包装进程结束后，内部进程仍持有输出管道，导致回收等待两秒。修复后先终止 Job Object，等待包装进程和作业内所有子进程退出，再排空管道。真实双进程测试在暂缓读取输出时复现了 2034.18 毫秒的延迟，修复后测得 30.44 毫秒。测试还核验两条输出流各结束一次，以及已启动、已停止和已回收三个标志。

A descendant held an output pipe after the wrapper exited. The Provider now terminates the Windows job, waits for the wrapper and verifies the job is empty before draining. A two-process test with output credits withheld measured 2034.18 ms before and 30.44 ms after. It also checks both stream endings and the spawned, stopped and reaped flags.

两轮均固定服务端，只替换协议 5 的 Provider。首段读取两侧均最多等待 3500 毫秒。每侧 5 次预热均通过，随后交替测量 30 次。计时从取消请求到确认回收，计时后重读同一作业核验已发布的首行。表中为双方均成功的配对样本，单位毫秒。两轮各有一个失败，第二轮使用已提交脚本并按预期以非零状态退出。并发编译期间的这些结果仅说明取消路径，不能外推到启动、整体吞吐或系统授权。

Both rounds held the server constant and switched only the protocol 5 Provider. Both sides allowed 3500 ms for initial reads. Five warm-ups per side passed before thirty alternating trials. Timing ran from cancel submission to confirmed cleanup. A subsequent read checked the first line survived. Each round lost one pair. The committed runner correctly exited nonzero in round two. The table includes only mutually successful trials in milliseconds. Concurrent compilation limits interpretation beyond cancellation.

| 明细 / Trials | 配对 / Pairs | 旧版 p50 / p95 | 新版 p50 / p95 | 失败 / Failure |
|---|---:|---:|---:|---|
| [诊断 / Probe](2026-12-15-shell-tree-count.csv) | 29 | 2164.8959 / 2715.3650 | 170.6360 / 256.7163 | 新版 / New `first_output_missing` |
| [复跑 / Repeat](2026-12-15-shell-tree-final.csv) | 29 | 2160.2467 / 3627.6563 | 155.9801 / 208.6128 | 旧版 / Old `cleanup_tool` |

复跑使用 [Windows 诊断脚本](../../../qa/sandbox/windows_shell_wait.py)。两个安装目录使用同一服务端，分别配套下表的 Provider 和清单。再次运行双通道测试，权限表和拒绝检查均通过。

The [Windows diagnostic](../../../qa/sandbox/windows_shell_wait.py) used separate installations with the same server. Both origins passed the policy table and refusal checks again with the new Provider.

```sh
python qa/sandbox/windows_shell_wait.py --base "$BASE_SERVER" --candidate "$CANDIDATE_SERVER" --out "$NEW_JSON" --streaming --cancel-only --base-read-ms 3500 --candidate-read-ms 3500 --record-failures
```

| 文件 / Artifact | SHA-256 |
|---|---|
| Server 34fd76a4c4 | 7e55facf25c66a75e529d42d470df867d2c2d48f8a74f904519b3b3ae4abebfe |
| Provider 34fd76a4c4 | 95804ee86c4c24cbed76129c826e01ffd5666d7c425d4cdc058dc0c34992290d |
| 原清单 / Old manifest | 4f7db8a2d673ee4d2d6876fc49ff5105bb658679d84ada76256a8441a7bab68e |
| Provider eb1652714c | 2c3cf31184376df7fbf0ef545b94b6ca46df0247399dcc5b3cea7129dfbd7b54 |
| 新清单 / New manifest | 11b6b5d0389a6e86788e4a4af8d7376c0736a10d0783a80b3be2a57f62290f24 |

## 原生授权和输入 / Native consent and input

本地管道对端查询返回 Windows 错误 229。现在直接核验内核管道的拒绝远程标志、连接状态、通信方向、进程实例和会话。两个独立进程的[身份测试](../../../desktop/shared/src/shell_auth/identity/windows/peer_tests.rs)覆盖了进程不匹配、方向错误和断开。宿主授权测试通过 49 项，签名归档测试忽略 1 项。当前机器没有受信安装和本机操作目录。检查到的 39 个 GitHub 发布记录中，没有满足本次版本校验的签名归档及配套清单。未触发真实安装、凭据确认或 GitHub 登录。

Windows returned error 229 for the local pipe peer lookup. Validation now checks the kernel pipe's remote rejection flag, connection state, direction, process identity and session. The [two-process test](../../../desktop/shared/src/shell_auth/identity/windows/peer_tests.rs) covers a different process, reversed direction and disconnect. Host authorization tests passed 49 cases and skipped one requiring a signed archive. This machine lacked a trusted installation and operator catalog. None of 39 inspected GitHub releases supplied the required signed package and manifests for this build. Live installation, credential consent and GitHub login did not run.

[Windows 管道测试](../../../crates/aleph-sandbox-provider/tests/windows_input.rs)在无网络 AppContainer 内启动系统 findstr，验证多行匹配、无匹配和空输入结束。它只验证进程和管道。当前可发布的交互适配器仍限通过预检的 Linux 和 macOS 调试版 Git。没有向模型开放 Windows 终端、人工会话或任意程序输入。

The [Windows pipe test](../../../crates/aleph-sandbox-provider/tests/windows_input.rs) ran the system findstr utility in a network-isolated AppContainer. It checked multiple lines, no matches and empty EOF. This verifies only the process and pipes. Interactive publication still requires the Git adapter on a qualifying Linux or macOS debug build. Models have no write access to Windows terminals, human sessions or arbitrary programs.

Git 交互终端的中断路径确认进程回收，未确认流结束时将尾部标记为不完整。`TerminalOutput::drain` 目前只有单元测试调用。上述取消延迟和输出保留测试均针对普通 Shell，无法证明交互终端正常退出后的尾部已完整交付。

The interactive Git interrupt path checks reaping and marks an unconfirmed stream incomplete. Only unit tests currently call `TerminalOutput::drain`. The ordinary Shell cancellation measurements and retained-output checks do not establish complete tail delivery on normal interactive exit.

## 12 月 16 日审批复测 / December 16 approval retests

旧版在收到批准后若策略失效，仍会提示无人收到申请。服务端 `1ae239e9c2` 区分审批失败与权限复验失败，并保留调用方的实际工具名。两端撤销再恢复后都明确报告策略拒绝，未写入标记。该版本在普通 Ask 场景仍出现未弹出确认就拒绝执行的情况。追踪在桌面和 Web 各捕获一次 `policy` 错误，旧错误码无法区分配置写锁与策略变化。

After a policy change, earlier builds could report that nobody received a request even after an approval. Server `1ae239e9c2` distinguished review failures from authorization failures and retained the actual tool name. Both transports reported a policy refusal and zero writes after revocation and restoration. Ordinary Ask requests still occasionally failed before prompting. Traces captured a `policy` error on each transport. That code could indicate either lock contention or a changed rule.

`157c50cff7` 仅在只读预检时允许对配置锁竞争做四次有界等待。权限变更直接拒绝，提交和发布均不重试。该版本的 Core 补测选跑 295 项全部通过，另有 240 项被过滤。工作流的 21 条断言均匹配本地日志，未运行远端 CI。

`157c50cff7` allows four bounded waits on a busy configuration lock during read-only checks. Changed rules fail immediately. Submission and publication never retry. All 295 selected Core tests passed with 240 filtered out. Local logs matched all 21 workflow assertions. Remote CI did not run.

新构建第一次联测通过。随后三次追踪中，一次通过，一次触发 RPC 限流，一次在 8 秒内未连上管道。脚本 `181b7bd1fb` 在工具返回后停止查询待审批列表，启动子进程时单独给管道连接 20 秒，读取仍限 8 秒。之后连续三轮通过，每轮 14 个权限场景、4 次热切换和 4 次批准检查。两端各正常写入一次，撤销再恢复后各写入零次，24 次桌面 TCP 采样都未发现监听。测试仅覆盖同用户调试构建。

The new build passed the first run. Of three additional traces, one passed, one hit the RPC limit and one failed to connect within eight seconds. Probe `181b7bd1fb` stops polling after the tool returns and allows 20 seconds for a newly launched child to expose its pipe. Reads retain the eight-second limit. Three consecutive runs then passed 14 policy cases, four live changes and four approvals each. Each transport wrote once on approval and never after revocation and restoration. All 24 desktop TCP samples showed zero listeners. Coverage is limited to same-user debug builds.

| 构建 / Build | SHA-256 |
|---|---|
| Server | `0c5d4ded2eae9e9a5ac8aa3a4254d8c7b441acfb807a8b31db14bb6f3608f5d4` |
| Provider | `2b102a00cb0c39e06a91f2093a77e2967cc3b752a7c30e2c4e74007a19cccfa1` |
| Manifest | `064b8a896878a05a68f32a88f13d11cbe2a3053b2881e127fe82fbfb5d3da93c` |

## 检查范围 / Coverage

| 检查 / Check | 通过 / Passed | 跳过或忽略 / Skipped or ignored |
|---|---:|---:|
| Sandbox Python | 103 | 5 |
| Sandbox Provider | 130 | 6 |
| Desktop host shell authorization | 49 | 1 |
| Client local IPC | 12 | 0 |

按初测相同口径，从 `c1253ed882` 比较 `src`、`crates`、`desktop` 和 `interfaces` 中变动的文件，按测试属性分离 Rust 内联测试。生产部分增加 4598 行、删除 714 行。另计 `shared` 增加 9 行、删除 4 行。未实现代码减半或整体 100 倍提速。

Using the initial scope and baseline, the changed files under the four paths above added 4598 and removed 714 production lines after separating Rust test attributes. The additional shared path added nine and removed four lines. Neither halving code size nor a 100× overall speedup was demonstrated.

完整 Core 单元测试在单后端任务、1024 个代码生成单元下运行了 6068 秒，随后 LLVM 报内存不足，未执行测试。下文的分批验证单独计数。它使用相同的生产源码，在隔离副本中按源文件路径散列筛选测试。各批次无法证明单体二进制的链接、全局状态或跨批次测试交互。

The full Core test build ran for 6068 seconds with one backend worker and 1024 code generation units before LLVM ran out of memory. No tests ran in that invocation. Separate batches use unchanged production sources in isolated copies with tests selected by source path hash. Batches cannot establish single-binary linking, global state or cross-batch test interactions.

### Core 分批结果 / Core batches

四份隔离副本使用 `58c08ca1d0` 的生产源码。先取源文件相对路径的 SHA-256 首字节，再对 4 取余选择保留测试的批次。其余批次在相应测试属性前插入 `#[cfg(any())]`。每批用编译产物的 `--list` 核对执行记录。第 0、3 批默认栈溢出，表中列出增大线程栈后的完整复跑。

Four isolated copies used production sources from `58c08ca1d0`. The first SHA-256 byte of each relative source path modulo four selected the batch. Other copies disabled the corresponding test attributes with `#[cfg(any())]`. Each log matched its binary's `--list` inventory. Batches 0 and 3 required larger thread stacks to finish.

| 批次 / Batch | 通过 / Passed | 失败 / Failed | 忽略 / Ignored |
|---|---:|---:|---:|
| 0 | 5747 | 29 | 9 |
| 1 | 6101 | 8 | 12 |
| 2 | 4858 | 4 | 11 |
| 3 | 5509 | 3 | 15 |
| 按全名去重 / Distinct names | 21819 | 44 | 44 |
| [计入补测 / Including retests](2026-12-15-shell-core-retests.csv) | 21856 | 8 | 43 |

22,306 条记录对应 21,907 个测试名，重叠项的结果一致。补测使用 `4f6f6caa3b` 的权限处理和测试修改，启用 Windows IPC 调试特性，使用 32 MiB 线程栈、Git 原始 LF 夹具和固定版本的技能。选中 272 项全部通过，其中 23 项来自本机 IPC 模块。另在真实 Git 工作树和齐备的插件目录复测，使用终端服务单独运行隔离测试。43 项名称包含 `shell_policy_` 的测试均有成功记录。工作流中 20 项 Shell 和 Windows IPC 断言均匹配本地日志，未运行远端 CI。补测数字不包含后续审批错误处理的改动。

The 22,306 records represented 21,907 distinct names. Duplicate results agreed. The follow-up included the permission handler and test changes from `4f6f6caa3b`, debug Windows IPC, a 32 MiB test thread stack, LF fixtures from Git and pinned skills. All 272 selected tests passed, including 23 local IPC tests. Separate runs used a Git worktree, bundled plugins and a built terminal provider. All 43 tests containing `shell_policy_` passed. Local logs matched all 20 Shell and Windows IPC assertions in the workflow. Remote CI did not run. These counts predate the follow-up change to approval error handling.

8 项失败均能单独或按模块复现。3 项涉及主目录路径，另 5 项分别涉及 MCP 的 `/usr/bin/python3` 夹具、Wasm 工作区读取、扩展监听排除目录、全局技能归属和运行时安装终态事件。未用同等条件跑完基线，无法据此判断回归归属。

Eight failures reproduced individually or by module. Three concern home paths. The others cover the MCP `/usr/bin/python3` fixture, Wasm workspace reads, extension watcher exclusions, global skill classification and the runtime install completion event. Without a matching full baseline run, regression attribution remains open.
