# Shell 续办实测 / Shell follow-up evidence

2026-12-14 · 授权分支从 `e3e9948a3b` 续办，Windows 独立分支从 `50d533cd9f` 续办。共同基线为 `91e22d2a7b`。与[首轮记录](2026-12-14-shell-authority-live.md)分开计数。 / The authorization branch resumes at the first revision above and the separate Windows branch at the second. Both started at the same main revision. Counts here are distinct from the [first run](2026-12-14-shell-authority-live.md).

## 验收范围 / Acceptance scope

| 项目 / Item | 证据 / Observed | 仍缺 / Outstanding |
|---|---|---|
| #26 | Unix 创建握手、带来源的审批、后台结果与本轮后续回复 / Unix creation handshake, source-bound approvals, background results and subsequent replies | 第三方远端提交、所有适配器的端到端实测和 Windows 创建确认 / Remote commitment, end-to-end coverage for every adapter and Windows spawn confirmation |
| #41A | macOS 与 Linux 自有子进程握手、三平台发行证据暂存与密钥条件检查 / Owned-child handshake on macOS and Linux, platform staging and key prerequisites | 已认证三方、安装级密钥轮换与 Linux 服务 / Authenticated three-party session, installed key rotation and Linux service |
| #41B | 未签署或缺成员时拒绝 / Rejection of unsigned or incomplete evidence | 正式签署正向 0/9 / Zero of nine official positive combinations |
| #43 | Windows 同一 MSVC Provider 观测到迟到的 Hello / Late Hello on the same MSVC Provider | 生产期限内握手、隔离 Git 终态、RDP / In-budget handshake, isolated Git terminal proof and RDP |
| #39 | 连接复验、绑定代次与操作意图核对 / Connection, generation and intent checks | Core 选择范围及本机受保护的配对身份接入 / Core scope selection and protected local paired identity |
| #29 | 已有交接状态与取消规则仍适用 / Existing handoff and cancellation rules retained | 生产签发者与真实绑定操作员 / Production issuer and real bound operator |
| #30 | 独立库存查询只收到选择条件 / Independent inventory receives selectors only | 受信安装助手、真实系统同意和安装读回 / Trusted installers, OS consent and package readback |
| #31 | 账户、权限集合及最早到期时间一致性 / Account, scope and earliest expiry reconciliation | 真实密钥消费者及官方在线登录执行器 / Live key consumer and official online login executor |
| #32 | 定向、变异、发行探针与绝对延迟 / Focused tests, mutations, release probes and absolute latency | 托管 CI、独立终审及正式矩阵 / Hosted CI, independent final review and official matrix |

## 创建与送达 / Launch and delivery

`ca490c043a`、`4f22afaaae`、`b4fc72209f`、`d5802a2871`。作业请求只携带专用连接。Unix Provider 准备就绪后请求授权。Core 在有效来源、作业和期限下同步确认，并在该次确认内等待创建回执。就绪等待和进程结束等待均在此窗口外。取消、超时或连接关闭会阻止尚未放行的创建。发出放行后丢失创建回执时，Core 停用连接，执行结果未知，禁止重放。超时不能证明进程从未启动。Windows 对需要该协议的请求维持拒绝。

Each guarded job receives a dedicated connection. The Unix Provider requests a decision when ready. Core checks the live source, job and deadline and waits for the creation receipt inside that decision. Readiness and child exit waits stay outside. Cancellation, timeout and closure prevent ungranted launches. A lost receipt after grant retires the connection with an unknown outcome and no replay. Timeout alone cannot prove the process never started. Windows refuses launches requiring this protocol.

旧路径在拒绝样本中已启动子进程。修正后真实 Provider 验证了允许、拒绝及终态。取消与 Core 断开分别有回归用例。macOS 并发复跑曾 10 次中 5 次出现 BrokenPipe，保留传递的描述符到收到就绪帧后，移除诊断输出连续 30 轮通过。移除丢失回执时的连接停用后，3 项传输试验中 1 项失败。恢复后连续 10 轮通过。

The earlier denial case spawned a child. Real Provider tests now cover allow, deny and terminal results. Cancellation and lost Core have dedicated regressions. Parallel macOS runs once failed with BrokenPipe in five of ten runs. Holding the transferred descriptor through readiness passed 30 consecutive rounds without diagnostic output. Removing retirement on a missing receipt broke one of three isolated transport cases. All three passed ten rounds after restoration.

[通道送达记录](2026-12-14-shell-channel-delivery.md)涵盖限流、替换、过期卡片和部分写入。首次 Bash 调用之后，本轮后续普通回复和流式更新复用入站来源。受限审批不再广播给插件。原有社交通道输入范围不变。测试在本地传输边界观察写入，不声称远端服务提交可撤回。

The [delivery record](2026-12-14-shell-channel-delivery.md) covers throttling, replacement, stale cards and partial writes. Following the first Bash invocation, regular replies and stream updates retain the ingress source for that turn. Restricted approvals skip global plugin notifications. Social-channel input permissions are unchanged. Local transport checks cannot retract a remote service commit.

## 安装身份和真实环境 / Installed identity and real platforms

[启动器记录](2026-12-14-shell-authority-next-host.md)描述了 macOS 接入。Linux 在 `f7111a279d` 接入相同的 Unix 启动流程，额外要求真实内核对端、受保护安装、可信服务及账户与桌面证明。两个平台都在尝试认证自有子进程后释放连接。握手本身没有权限选择请求人、用途或代理操作员。没有使用远端 Panel 身份或默认首个管理员。

The [launcher report](2026-12-14-shell-authority-next-host.md) covers macOS. Linux gained the same Unix launch flow in the revision above, requiring a kernel-confirmed peer, protected installation, trusted service, account and desktop evidence. Both platforms release the link after attempting to authenticate their own child. The handshake grants no requester, purpose or operator selection. No remote Panel identity or default administrator is substituted.

| 平台 / Platform | 观测 / Observation | 缺失 / Missing |
|---|---|---|
| macOS | Secure Enclave 和本机认证策略可用 / Enclave and owner authentication available | 官方 Developer ID 安装及受保护证据目录，真实同意和机器密钥 / Official Developer ID install, protected evidence, real consent and machine key |
| Debian 13 | 无 TPM 资源管理设备、服务镜像或 systemd 单元，只有 greeter 和 SSH / No TPM resource manager, broker image or unit, greeter and SSH only | 受信安装与服务、TPM、polkit、唯一未锁定的 XRDP 用户 / Trusted installation and broker, TPM, polkit and unique unlocked XRDP session |
| Windows | 原生平台加密提供程序报告硬件标志，SSH Session 0，仅核对能力 / Hardware flag observed in SSH Session 0 | 真实发布者、命名管道启动器、交互登录与受信助手 / Official publisher, named-pipe launcher, interactive logon and trusted helper |

`qa/sandbox/native_key.py` 仅读取可用性并记录程序摘要，不运行指定文件。Windows 使用[同等只读探针](2026-12-14-shell-authority-followup/platform-provider.ps1)。SSH 首次复核时连接重置。重试后原生退出码 2 表示未验，外层核对器退出码 0。三个平台均未在探针中创建、导出或使用密钥。

The key probe records prerequisites and the selected binary digest without executing that binary. Windows used the [read-only PowerShell probe](2026-12-14-shell-authority-followup/platform-provider.ps1). After an SSH reset the inner process returned 2 for unverifiable and its result checker returned 0. No key was created, exported or used by these probes.

`6fd2d2e402` 在[发行校验](../../reference/RELEASE.md)中增加单平台受保护安装证据的准备步骤，逐项核对已复制的数据。测试覆盖错误签名、归档替换、缺少平台程序、错误版本、目标已存在和 Windows 路径歧义。测试清单只在独立夹具中使用。没有向系统安装目录写入文件。

[Release verification](../../reference/RELEASE.md) can stage per-platform evidence after checking the copied bytes. The tests exercise wrong signatures, archive substitution, omitted peers, version mismatch, existing output and ambiguous Windows paths. Fixture manifests remain isolated. No system installation directory was modified.

三个用途在全部三个系统上都未正式验证。每个组合需要已授权的官方安装、受保护密钥、唯一未锁定桌面、已绑定操作员和 Core、宿主与助手的双向身份。先验证拒绝、取消、撤销、超时、断线、恢复、重复提交与脱敏，再独立读回实际安装、受保护的密钥消费或官方账户和权限范围。没有完成的组合保持隐藏。

All three purposes remain unverified on all three systems. Each needs an approved official install, protected key, one unlocked desktop, bound operator and reciprocal identity across Core, host and helper. Verify refusal, cancellation, revocation, expiry, disconnect, recovery, duplicate submission and redaction. Independently read back the installed product, the protected key consumer or the official account and scopes. Unverified combinations stay hidden.

## Windows 作业 / Windows jobs

独立分支 `codex/shell-windows-receipt` 的 `ffe199784e` 记录了非提权控制台桌面的结果。MSVC 版本为 `d57ac7a60e`，Provider SHA-256 为 `054837938d23875ee4be296e0642ae03b9da05691f35eb1c37d481495cefcfeb`。严格运行六项均失败。独立观察保留原生产期限，另设 120 秒观察窗，97.421 秒收到 Hello，其中进入服务后到刷出为 14.2479672 秒。没有发出 Configure。该结果不能证明取消、Git 隔离或回收。另一启动器用例内部通过，但外层返回 212。清理后任务、目录和匹配进程均不存在。

The independent Windows branch records a non-elevated console session, not an RDP result. Six strict runs failed. A separate 120-second observation using the same Provider received Hello after 97.421 seconds, including 14.2479672 seconds from service entry to flush. Production limits were preserved. No Configure was sent, leaving cancellation, isolated Git and cleanup receipts unverified. Another launcher case passed internally but its outer driver returned 212. Post-run checks found no owned tasks, directory or matching process.

最后一次只读会话复查先遇到 SSH 重置和超时。重试返回的会话表只列出控制台会话，外层退出码 1，未作为通过记录。未发起交互登录。 / The last read-only session check encountered an SSH reset and a timeout. Its retry listed only a console session and the outer command exited 1. This observation is excluded from passes. No interactive login was initiated.

## 创建延迟 / Creation latency

[70 条原始记录](2026-12-14-shell-authority-followup/spawn.csv)。macOS release，固定 /usr/bin/true。同一 Provider，预热 5 对后交替顺序 30 对。每列按最近秩计算 p50 / p95，单位毫秒。只报告新能力绝对值。 / [70 raw records](2026-12-14-shell-authority-followup/spawn.csv) from the same macOS release Provider and fixed executable. Five warm-up pairs and 30 alternating pairs. Nearest-rank p50 / p95 in milliseconds. These are absolute timings for a new path.

| 结果 / Outcome | 就绪 / Ready | 放行至回执 / Grant to ack | 累计至终态 / Total to terminal |
|---|---:|---:|---:|
| 允许 / Granted | 0.3370 / 0.5617 | 0.2465 / 0.6314 | 12.0377 / 16.2821 |
| 拒绝 / Refused | 0.3376 / 0.6024 | — | 0.5827 / 1.0199 |

SHA-256 `e717d8156ec55ae3081c5b9ee11a2bef1712fe948d8718c5e4b50ad4273b4153`。拒绝样本没有创建进程。首轮 Gateway 对照不包含本轮改动。 / No refused sample spawned a process. The first Gateway comparison predates this work.

## 续办变更量 / Follow-up changes

采用[首轮分类脚本](2026-12-14-shell-authority-live/changes.py)的零上下文差异统计。授权分支截至 `97f699584e`，Windows 分支截至 `ffe199784e`，不包含最后的文档提交。计数列为新增、删除和净增。 / The [original classifier](2026-12-14-shell-authority-live/changes.py) counts zero-context hunks through the two revisions above, excluding the final documentation commit. Columns give additions, deletions and net growth.

| 类别 / Category | 授权 / Authorization | Windows |
|---|---:|---:|
| 生产 / Product | 1593 / 314 / +1279 | 27 / 1 / +26 |
| 测试 / Tests | 869 / 28 / +841 | 170 / 44 / +126 |
| 自动化 / QA | 398 / 35 / +363 | 0 / 0 / 0 |
| 构建 / Build | 16 / 1 / +15 | 0 / 0 / 0 |
| 文档与证据 / Docs and evidence | 244 / 0 / +244 | 50 / 0 / +50 |

## 复跑与环境 / Reproduction and environment

从任务分支根目录执行。先核对测试名称和忽略原因，避免将空筛选计入通过。独立测试只在对应平台运行。 / Run from the task checkout. Check discovered names and ignore reasons before interpreting results. Use the corresponding OS for native checks.

```bash
export RUST_MIN_STACK=134217728
cargo build --locked -p aleph-sandbox-provider
cargo test --locked -p alephcore --lib -- --list shell_channel channel_bridge origin_fanout reply_emitter
cargo test --locked -p alephcore --lib -- --test-threads=1 shell_channel channel_bridge origin_fanout reply_emitter
cargo test --locked -p aleph-desktop --lib -- --list shell_auth
cargo test --locked -p aleph-desktop --lib -- shell_auth
cargo test --locked -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider -p aleph-feishu-provider-ipc
python3 -B -m unittest discover -s qa/sandbox -p 'test_*.py'
python3 -B -m unittest discover -s scripts/tests -p 'test_nsh_package.py'
```

macOS 创建测量使用 release 配置，手动选择忽略的测量用例。 / For the macOS release measurement, run the ignored case explicitly.

```bash
cargo test --locked --release -p aleph-sandbox-provider --test process -- --list shell_channel
cargo test --locked --release -p aleph-sandbox-provider --test process -- --ignored --list shell_channel
cargo test --locked --release -p aleph-sandbox-provider --test process -- --exact shell_channel_requires_live_core_at_process_creation
cargo test --locked --release -p aleph-sandbox-provider --test process -- --exact --ignored shell_channel_measure_spawn_receipts --nocapture
```

本机密钥条件探针需要已有的本机程序和全新输出目录，退出码 2 表示无法给出正式验收结论。 / The read-only key probe expects an existing binary and a new output directory. Exit 2 means official acceptance is unverifiable.

```bash
python3 -B qa/sandbox/native_key.py --native --binary "$LOCAL_BINARY" --out "$NEW_RECEIPT_DIR"
```

## 实测和限制 / Runs and limitations

| 环境 / Environment | 范围 / Scope | 通过、失败、忽略 / Pass, fail, skip |
|---|---|---|
| macOS `9f08b0ae49` | Core 全量，单线程 1,436.60 秒 / Full Core, single thread, 1,436.60 s | 22,048, 0, 43 |
| macOS | 原有回归名单 / Existing Core regression list | 70, 0, 0 |
| macOS `9f08b0ae49` | Core 定向及通道 / Core focused and routing | 517, 0, 0 + 633, 0, 5 |
| macOS | 单独运行 / Opt-in Seatbelt, Feishu, Sandbox | 1 + 6 + 4, 0, 0 |
| macOS | Provider + IPC / Feishu IPC | 176, 0, 0 + 10, 0, 0 |
| macOS | Desktop Shell Auth / NSH TSX | 55, 0, 1 + 102, 0, 0 |
| macOS | Sandbox QA / NSH packaging | 76, 0, 2 + 24, 0, 2 |
| Debian 13 `efe629ea28` | Provider + IPC + Feishu IPC | 178, 0, 3 |
| Debian 13 | 上一行忽略用例另跑 / Previous ignored cases run explicitly | 3, 0, 0 |
| Debian 13 | Desktop Shell Auth / NSH TSX / NSH embedded | 57, 0, 1 + 101, 0, 0 + 115, 0, 0 |
| Windows MSVC `d57ac7a60e` | 控制台严格测试 / Strict console cases | 0, 6, 0 |

Core 首次集成时通道测试 632 通过、1 失败、5 忽略。最初的独立测试漏掉了真实 `Job::drop`。创建成功后尚未收到终态，释放作业会发送 Cancel。修正后的用例先检查无多余的 Execute，再匹配唯一取消帧的作业 ID。隔离测试连续 50 轮、实际 Core 二进制连续 30 轮通过。生产逻辑未改。

The first integrated routing run reported 632 passes, one failure and five skips. The isolated fixture omitted the real job destructor. A successfully launched job still needs cancellation when dropped before terminal evidence. The corrected assertion checks for unexpected execution frames first and then verifies exactly one matching cancellation. It passed 50 isolated rounds and 30 runs in the actual Core binary. Production logic was unchanged.

Core SHA-256 `9146b975ea7a946c6e847c952c0442eba1aafc5768a9309bd30b0ffe0622ad99`。[单独运行脚本](2026-12-14-shell-authority-live/macos_optional.sh)使用重新构建的 Feishu Provider 和本轮 Sandbox Provider，复用了首轮 Gateway 作为安装路径夹具。5 项 Feishu 忽略用例均在 6 项单独运行组中。各组有重叠，不累加。 / The [optional runner](2026-12-14-shell-authority-live/macos_optional.sh) used a rebuilt Feishu Provider, this run’s Sandbox Provider and the previous Gateway as an installation fixture. All five skipped Feishu cases are among the six explicit passes. Groups overlap.

CI 要求 Core 17 项、Desktop 8 项、Provider 与 IPC 5 项逐名通过。回放使用本轮 macOS Core 和 Debian Desktop、IPC 日志，两个 Linux 专用 Core 用例沿用首轮 Debian 记录。原始失败日志被拒绝。对每一项分别删除、改为忽略，60 个反例均被拒绝。未运行托管 CI。

CI requires 17 Core, eight Desktop and five Provider or IPC passes by name. Replay used current macOS Core and Debian Desktop and IPC logs, plus the earlier Debian results for two Linux-only Core cases. It rejected the original failing run and all 60 individual deletion or ignore controls. Hosted CI did not run.

macOS 打包套件启动后增加了三个路径反例。最终版本复跑发行清单组 3 项通过。Debian 原生检查包含服务端二进制编译检查，SP-5 记录 cgroup 子树控制写入失败，因此不计为资源限制通过。Linux 运行证据包 SHA-256 为 `0cc75baf666abca36638fd8d441bcc4c01ff86bd74a8c25c9f0ca09584980e32`。两台测试机的临时资源均已清理。指定复审模型返回 HTTP 429，未取得最新独立意见。

Three additional path controls were added after macOS packaging started. The final manifest suite passed all three tests. Debian included a server binary check. SP-5 reported a cgroup subtree control write error, so no resource enforcement claim is made. The digest above identifies the Linux evidence archive. Both test hosts were cleaned up. The designated review model returned HTTP 429, leaving final independent review open.
