# Shell 授权续办提示词 / Shell authorization restart prompt

从最新 `main` 启动新会话，直接按本文继续实施。编号是上一轮的本地任务号，重建任务列表时保留对应关系。先用自己的话复述目标和当前缺口，然后核对实际代码、设计、证据与环境。用户已选择方案 B 受控输入并批准下列两份设计和计划。继续完成可开发的部分，只有改变安全边界、重大方案变更、破坏性操作或需要新的外部授权时才重新确认。

Start a new session on current `main` and implement this handoff. Preserve the previous session's local task numbers when rebuilding the backlog. Restate the goal and gaps, then check the checkout, designs, evidence and environment. Controlled input option B and both designs and plans below are approved. Continue implementable work. Seek confirmation for new trust boundaries, major changes, destructive actions or new external authorization.

## 合并后基线 / Integrated baseline

本轮 `a8ba452c90` 合入 Shell，`364c76a841` 合入远端，`5c0d82abf6` 是交接前实测代码。macOS Core 22,008 通过、0 失败、43 忽略，另跑沙箱 5 项通过。远端整合后首次出现的 7 项失败已逐项复现、修复并重跑。Panel 类型检查和 729 项、Web 宿主 54 项、Provider 与 IPC 172 项通过。Windows-test 实测命名管道正常握手、错误镜像摘要拒绝及共用超时参数。这些数据只覆盖对应测试，#26、#41、#43 仍未完成。请从新会话的最新 `main` 创建工作树，不要回退到历史提交。

The tested code at `5c0d82abf6` includes both merges. All seven reproduced regressions passed after repair. The macOS Core suite passed 22,008 tests with 43 ignored. Five additional sandbox checks, 729 Panel tests, 54 Web host tests and 172 Provider and IPC tests passed. Native Windows pipe tests covered handshake, digest rejection and the timeout argument. Keep #26, #41 and #43 open. Branch from current `main`.

## 起点与资料 / Starting point and sources

- 先读仓库 `AGENTS.md`、[子系统路由 / Routing](../../reference/SUBSYSTEM_ROUTING.md)、[架构红线 / Redlines](../../reference/REDLINES.md)、[功能定位 §3.7 / Locator](../../reference/FEATURE_LOCATOR.md)。核对 [沙箱 / Sandbox](../../reference/SANDBOX.md)、[安全 / Security](../../reference/SECURITY.md)、[工具系统 / Tools](../../reference/TOOL_SYSTEM.md)、[进程管理 / Processes](../../reference/PROCESS_MANAGEMENT.md)、[桌面桥 / Bridge](../../reference/DESKTOP_BRIDGE.md)、[桌面宿主 / Desktop](../../reference/DESKTOP_SHELL.md)、[Linux 桌面 / Linux](../../reference/LINUX_DESKTOP.md)、[Windows 运行时 / Windows](../../reference/WINDOWS_RUNTIME.md)、[发行 / Release](../../reference/RELEASE.md)。现有实现和文档冲突时核验代码，报告并校对差异。 / Read these sections first. Check the implementation and correct and report documentation drift.
- [输入效果边界 / Input authority](../specs/2026-11-26-shell-input-effect-authority-design.md) · [三层权限设计 / Execution permissions](../specs/2026-12-12-agent-execution-permissions-design.md) · [权限收据 / Permission results](../runs/2026-12-12-agent-execution-permissions.md) · [Shell 设计 / Design](../specs/2026-12-12-shell-native-auth-design.md) · [T1–T9 计划 / Plan](2026-12-12-shell-native-auth.md) · [本机操作员设计 / Operator design](../specs/2026-12-13-shell-local-operator-design.md) · [操作员计划 / Operator plan](2026-12-13-shell-local-operator.md)。
- 按时间读 [Shell 收据 / Shell results](../runs/2026-12-12-shell-native-auth.md)、[操作员收据 / Operator results](../runs/2026-12-13-shell-local-operator.md)、[三平台复跑 / Native replay](../runs/2026-12-13-shell-pve-replay.md) 及同名证据目录。`3b7c58d554` 是合并前的任务提交，历史基线 `3bd72ddd2b`。以当前 `main` 的 SHA 和锁定子模块重新测量。 / Read in date order, including the evidence directories. Both SHAs are historical. Recheck current `main` and its pinned submodules.
- 合入远端 `c5d9751621` 后，先对照[通道与提供商代次 / Channel lifetimes](../runs/2026-12-12-zahir-provider-granularity.md)、[替换时的写锁 / Replacement locking](../runs/2026-12-13-zahir-replacement-write-lock.md)、[会话模式 / Mode profiles](../runs/2026-12-12-mode-profiles.md)、[聊天状态 / Session activity](../runs/2026-12-12-chat-session-activity.md) 和[任务清单 / Session plans](../runs/2026-12-13-session-task-capability.md)。检查 `src/gateway/channel_registry/binding.rs` 的 `RetirementAuthority`、`src/gateway/handlers/exec_approvals.rs` 的 `operator_only` 与 `member_can_address_approval`、`src/tools/scoped/mod.rs` 的作用域传播。复用退役与同名替换保护。能发现工具、看到会话或收到审批通知都不授予执行权，模式也不得扩大执行档位。 / Recheck the merged lifecycle, mode, activity and plan changes. Reuse retirement and replacement protections. Discovery, session visibility and approval notices confer no execution authority. Modes cannot widen the execution tier.

## 工作方式 / Workflow

1. 记录 `git status -sb`、`git worktree list --porcelain`、`git rev-parse main` 和 `git submodule status`。从同一个已核对的 `main` 在仓库 `.worktrees/` 新建独立任务分支，#43 用另一棵独立工作树和单独提交。仅在新树内修改、验证、提交。不要直接写 main、动其他任务、推送或发布。 / Record checkout state and create new branches under `.worktrees/` from the same verified main. Give #43 its own tree and commits. Work and commit there only. Leave main, other tasks and remotes untouched.
2. 用 poteto-mode principle 和 graphify，先刷新四个项目相关图谱并回到源码验证。参考根目录为 macOS `/Volumes/TBU4/Github/`、Windows `T:\Github\`、Linux `/home/zou/mnt/macmini/TBU4/`。对比 Codex `exec_command` / `write_stdin`、cc-safety-net 的调用前准入、clawshell 的隐私保护和 Aleph，先给差距表和连线计划。复用已有能力，清理被替换的重复路径。 / Refresh the four relevant graphs, check source, compare these references with Aleph and present a gap table and wiring plan before coding. Reuse existing capabilities and remove superseded paths.
3. 仅为真实并行、专门环境、上下文隔离或独立审阅拆分子任务。采用独立写入目录，主会话负责对齐、复核和集成。并行时优先分出 #43 和独立安全审阅，使用 `magpie/remote-magpie/codex/gpt-6.2-sol`，不用 Claude。中文沟通、英文代码注释、双语文档。 / Delegate only independent work, specialist environments, context isolation or independent review. Isolate writers, retain integration ownership and use the specified model. Communicate in Chinese, comment in English and document bilingually.

沿用 [Capability 架构红线](../../reference/REDLINES.md)。凡需动态发现、调用、替换、订阅或管理的能力走 Capability 契约。模型负责推理与恢复，Harness 只提供工具和可见错误。不得另建平行授权表，禁止把可信入口接到普通远程控制路径。 / Use the Capability contract for discoverable, callable, replaceable, observable or managed operations. Leave reasoning and recovery decisions to the model. Keep authority in Core and private entry points off ordinary remote control paths.

## 优先级与验收 / Priorities and acceptance

第一批并行推进 #26 与 #41A。#43 单列分支、证据和结论，不能成为前两项的前置条件。#41B 逐平台、逐用途独立记账。每轮交付列出已合入的代码、实测证据、仍然拒绝的路径，以及每一项终验还缺什么。 / Start #26 and #41A together. Give #43 its own branch, evidence and conclusion without blocking either track. Report #41B per platform and purpose. Distinguish code, observed behavior, denied paths and outstanding prerequisites.

**#26 · 先接通跨通道实时权限复验 / Live authority across channels**

从 `src/gateway/execution_engine/shell_authority.rs` 的 `PairedShellRoute::for_turn`、`turn_permissions.rs`、`shell_effect.rs`、`shell_dialogue.rs`、`shell_native.rs`、`src/gateway/channel_registry/` 和 `src/tools/scoped/` 跟到真实效果。当前只支持符合条件的配对个人 Panel，含 Channel 覆盖或未受保护的额外配置时拒绝。沿用原 ChannelRegistry、来源绑定、角色和权限所有者。不要直接移除拒绝条件，不能由请求 metadata 自证。Global → Agent → Channel 是上限，原请求和实时策略都要允许，保留档位、角色、Shell 硬拒绝、无人值守限制和逐帧审批。操作员可与请求人不同，不能扩大请求范围。

Trace these paths to actual effects. Only eligible paired personal Panel routes qualify today. Preserve refusal for unverified overlays. Reuse ChannelRegistry, authenticated ingress and the owners of permissions and roles. Require both original and current authority under Global → Agent → Channel, tier, role, hard denials, unattended limits and per-frame approval. Metadata cannot establish trust. A different operator cannot elevate the requester.

等待不持锁。每次真实写入、首个 EOF、原生提交、恢复和发布结果前，按动作核对原通道实例与成员、角色、账户、设备、连接、完整会话、Agent、档位、工作区、策略版本、作业和 Capability 代次。由已有变更源的 guard 覆盖实际效果。许可只能消费一次，不可克隆、序列化或排队。原生提交只唤醒已认证且就绪的助手。先写竞态失败测试，在审批前后和提交窗口注入撤销、同名替换、换工作区、换档、断线、过期和重复问题。实测许可路径与拒绝路径，拒绝须零提示、零写入、零新副作用，部分写入或结果未知不得重放。保留 Linux 固定 jq、macOS/Linux 单问题完整对象 ID 的 Git 交互与配对回归。禁止开放任意 stdin、PTY 或依据提示文字自动确认。

Release locks while waiting. Recheck source instance, membership, identities, connection, session, agent, tier, workspace, policy, job and capability generations at writes, first EOF, native commit, resume and publication. Hold source guards through each effect. Consume a non-clonable, non-serializable permit once at the ready authenticated helper without queuing. Test revocation, replacement, workspace and tier changes, disconnect, expiry and replay around approval and commit. Prove allowed effects and zero new effects or prompts after refusal. Never replay uncertain writes. Keep fixed Linux jq and macOS/Linux full-OID Git protocols. No arbitrary stdin, PTY or prompt-based confirmation.

**#41A · 现在开发，独立提交 / Implement now, commit independently**

Rust Core 是状态和授权唯一权威。沿用 `desktop/shared/src/shell_auth/`、`src/gateway/desktop_capability/shell_auth.rs`、其 `enrollment.rs`、`src/gateway/security/store/shell_operators.rs`、现有 Desktop Bridge、Computer Use 与 `ShellAuthCapability`。按需启动、撤销或退出即释放。实现 Core、宿主及助手的双向活体对端验证，绑定正式签署发行链、受信归档成员、系统安装身份、当前连接和进程、唯一解锁交互会话、可识别账户重建的系统身份，以及系统保护的本机密钥的生成、使用、失效和轮换。首登先验证安装和账户，再接受新公钥。平台适配覆盖 macOS 签名与本机认证、Debian 受信安装和 logind/polkit、Windows 受信发布者及交互登录。

Rust Core owns state and authority. Reuse these modules and the existing capabilities. Initialize on demand and retire on revocation or exit. Implement mutual live peer verification, official release and archive identity, OS installation checks, live process and connection, unique unlocked interactive session, account incarnation and OS-protected key lifecycle. Verify identity before accepting an enrollment key. Cover macOS signing and local authentication, Debian trusted installation and logind/polkit, and Windows trusted publisher and interactive logon.

沿用 60 秒、一次性、绑定双方主体、用途、目标、连接、会话、安装与代次的挑战。用隔离夹具、真实平台 API 的可运行部分、故障注入和负对照验证未签署、错误签名、镜像替换、可写安装、复制密钥、账户重建、锁屏、会话歧义、撤销、超时与重放。测试替身不得进入生产。每个平台独立报告已实现、已编译、已实测、待签署验收。缺真实证书时继续做适配器、拒绝路径、登记界面、执行器和验收脚本，缺证据的平台或用途保持隐藏。

Preserve the 60-second single-use challenge bound to both parties, purpose, target, connection, session, installation and generation. Use isolated fixtures, available OS APIs and negative controls for invalid signatures, substitution, writable installs, copied keys, account recreation, lock, ambiguity, revocation, expiry and replay. Keep test doubles out of production. Track implementation, compilation, observed behavior and outstanding signed evidence per OS. Continue adapters, refusal paths, UI, executors and probes without signing credentials. Hide unverified operations.

**#41B · 正式环境终验 / Signed environment acceptance**

只在真实官方签署安装、受保护密钥、唯一交互账户及授权测试环境齐备时做正向终验。逐平台记录 Core ↔ 宿主 ↔ 助手双向身份、真实系统同意、拒绝、撤销、独立结果和脱敏证据。ad hoc、PID、UID、回环、配对令牌、更新清单、离线包校验或测试挑战单独均不足。不能取证的组合明确标为未验，列出精确前提和复跑入口，只阻塞对应生产启用与终验。禁止通过开发后门、自签替代、放宽校验或伪造成功收据解锁。

Require genuine official installation, protected keys, a unique interactive account and authorized test environment for positive acceptance. Record live bidirectional identities, OS consent, cancellation, refusal, revocation and independent outcomes per platform. No individual manifest, PID, UID, loopback, pairing token, archive, ad hoc signature or fixture suffices. List exact prerequisites and reruns for missing combinations. Block only their activation and acceptance. No development bypasses or fabricated receipts.

**#43 · 独立排查 Windows 隔离 Git / Independent Windows Git investigation**

#42 已完成环境恢复和复跑。先读 [Windows 对照 / Comparison](../runs/2026-12-13-shell-pve-replay/windows-comparison.txt) 和 [执行记录 / QA](../runs/2026-12-13-shell-pve-replay/windows-qa.txt)。区分历史 `83e60f20d55a0f459b7d898ebfb89a40e0f5dd78` 加 `LOCALAPPDATA` 的诊断样本与当前禁用入口。Session 0 曾报 `0xC0000142`。Interactive/Limited 原读取 10 秒超时，诊断改 240 秒后握手成功，执行仍限 10 秒，随后 `Git sandbox job cleanup is unconfirmed` 和 `UnexpectedEof`。从 `crates/aleph-sandbox-provider/src/session/git.rs`、Windows 作业对象、子进程等待、管道排空、取消和终态回执定位首个缺失事件。用同一 MSVC 产物、可核对时序和失败对照证明退出码、输出、作业回收、无残留和不重复执行。事后进程数零无法替代回执。保持 AppContainer、生产超时和 Windows Git 拒绝，独立修复不得阻塞 #26/#41。

#42 restored the environment and replayed the case. Separate the historical fixture from today's disabled entry. Trace the first missing event across job objects, wait, pipe drain, cancellation and terminal receipt. Reproduce both sessions with the same MSVC artifacts and verify output, exit, cleanup and exactly-once behavior. A later empty process list cannot prove cleanup at exit. Retain AppContainer, production deadlines and Windows Git refusal. Keep this work independent.

## 后续功能与测试 / Follow-through

- #39 → #29。#41A 的契约稳定后立即并行开发登记、交接和 #30/#31 的受控适配器，并在测试环境验证拒绝与取消。生产注册与真实执行按平台、用途分别等 #41B 证据齐备。 / Start enrollment, handoff and executor adapters against the stable #41A contract. Test refusal and cancellation now. Gate production registration and execution on #41B per OS and purpose.
- 在可信本机原生入口仅允许有当前 Core 权限的操作员复验并登记本人、查看及撤销。每安装、请求人、用途唯一，替换前先撤销。#29 展示主机、来源、目标和范围，仅绑定操作员能接手。缺桌面时提供等待原因和配对恢复入口，恢复重验。共享 Panel 承担复杂状态界面，严禁普通 RPC、截屏、自动化和回放接触私密授权。 / Implement verified self-enrollment, inspection and revocation with unique bindings, then bound handoff, waiting and revalidated recovery. Keep private consent outside general RPC, capture, automation and replay.
- #30 在 macOS 受信助手、Linux polkit 服务、Windows UAC 助手上锁定系统受信软件源或签名安装包、版本、依赖和已披露的包内脚本范围。系统同意后 Core 复验并一次消费，独立读回版本。#31 由受信宿主引导指定用途的系统密钥服务和官方 GitHub 网页授权，固定 `github.com`、预期账号和权限，独立核对服务端与安全存储。空 `hosts` 即便退出 0 也未登录。禁止明文回退。密码、私钥、令牌、设备码不得进入模型、参数、普通输入、日志或回放。引导用户在系统界面操作并自动复核继续，禁止代填或交给用户敲命令。 / Bind a fixed transaction from a system-trusted source or verified signed package and recheck on consent, then read back the version. Guide OS key use and official GitHub login through trusted UI. Verify host, account, scopes and secure storage independently. Reject empty host results and plaintext fallback. Keep secrets and codes private. Resume after independent checks.
- #32 在最终集成后实测，按三平台 × 三用途报告允许、拒绝、取消、撤销、恢复、重复提交、日志脱敏和结果读回。宽窄屏、双端和不可见性均需验证。优先用类型、自动回归与 CI 固化修复，关键检查移除后负对照应失败。独立复审，更新 `FEATURE_LOCATOR.md`、受影响 reference 和双语收据，分项提交。 / Validate all OS and purpose combinations, narrow and wide UI, client visibility, recovery, redaction and readback. Use typed constraints, regression tests, mutation controls and CI. Review independently and update references and bilingual evidence.

## 实机与复跑约束 / Host and replay constraints

仅用 `Debian-test`、`Windows-test` 已批准 SSH 别名和主工作树 `.superpowers/sdd/2026-11-30-nsh-panel-s6-cutover/` 下对应的 `Debian-test.known_hosts`、`Windows-test.known_hosts`，显式设置 `UserKnownHostsFile`、`StrictHostKeyChecking=yes`、`IdentitiesOnly=yes`、`BatchMode=yes`。不读取私钥，不跨任务清理。独立目录、日志、HOME、配置、端口和构建缓存，核对磁盘、内存、子模块和部署摘要，清理本轮任务、进程、临时交换文件并复核。Debian 13 原生，禁用 Ubuntu 和 Docker。XFCE 经 `xfreerdp3 /v:10.10.10.34` 使用已核对的 TLS 指纹，用户私下登录后复验唯一未锁定 XRDP 桌面。Windows x64 MSVC，PowerShell 用 UTF-16LE `-EncodedCommand`，动态定位 `zou` 的活动会话，以 Interactive/Limited 计划任务核实 WinSta0、令牌和前台 PID。SSH、greeter 或固定 Session 1 不能证明交互身份。

Use only those pinned SSH aliases and host files. Isolate builds, data and evidence. Verify capacity and hashes, then clean only owned resources. Use native Debian 13, verified RDP TLS and a privately authenticated unlocked XFCE session. On Windows use x64 MSVC and a dynamically verified limited interactive task. Neither SSH nor a static session number proves desktop identity.

先读 [CI](../../../.github/workflows/aleph-core-ci.yml) 与三份收据，核实二进制、环境和参数。下列是起步命令，按改动扩展到完整套件。逐个筛选器用 `--list` 核对命中和忽略，`shell_effect`、`shell_policy` 只在 Linux 编译，必须在原生 Debian 执行。打包测试若在 macOS 报缺少 `scripts`，先核对目录实际大小写与 Python 导入路径。 / Check the workflow and receipts for prerequisites. Verify individual filters and skips before running the full suites. Run Linux-only `shell_effect` and `shell_policy` on native Debian. Check directory case and Python imports if macOS cannot find `scripts`.

```bash
cargo build --locked -p aleph-sandbox-provider
cargo test --locked -p alephcore --lib -- shell_authority shell_effect shell_dialogue shell_native shell_operator shell_auth slash_skill_pregrant turn_permissions exec_tier tool_permissions gate_chain
cargo test --locked -p alephcore --lib -- bash_exec shell_access automation_tool partial_output shell_policy command_policy:: bash_jsonl process_registry::
cargo test --locked -p aleph-desktop --lib shell_auth
cargo test --locked -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider
python3 -B -m unittest discover -s qa/sandbox -p 'test_*.py'
python3 -B -m unittest discover -s scripts/tests -p 'test_nsh_package.py'
nsh check interfaces/panel
nsh test interfaces/panel
cargo test --locked -p aleph-panel-ui --test style_guard
cargo test --locked -p alephcore --lib
```

复用 `qa/sandbox/gateway_shell_interaction.py`、`qa/sandbox/paired_jsonl_linux.sh`、`qa/sandbox/native_identity.py`、`qa/nsh_desktop_ipc_smoke.py`、`qa/nsh_desktop_ipc_windows.py` 和 `scripts/verify_nsh_release.py`。`qa/sandbox/native_install.py`、`qa/sandbox/native_login.py` 当前仅有 `--self-test`，计划中的 `--native` 待实现。上轮 Panel 已两次 704/704，麦克风声明已修复。Debian 定向 694+1，SP-5 未证；Windows Provider + IPC 165 通过、5 忽略，隔离 Git 未验收。此前 Debian Dev 同一 Gateway 进程 30 次 Git 读取的 p50 提升 5.58 和 5.43 倍，生产代码净增 5,271 行。保持完整摘要校验。复用 `qa/sandbox/shell_interaction.py compare`，同机、同 release 配置、同负载，预热 5 次后交替顺序测 30 对，分开记录冷启动和人工等待，新能力只报绝对值。复测启动、首输出、增量读取、输入、策略、回收的 p50/p95 和生产、测试、文档行数，报告失败样本与 100 倍、代码减半愿景的实际差距。

Reuse those probes. The install and login scripts currently offer self-tests only. Historical results cover specific builds and workloads. Retain full digest verification. Compare 30 alternating pairs after five warmups on matched release builds. Separate cold starts and human waits. Publish absolute values for new operations, timing distributions, failed samples and code deltas, and distinguish measurements from the aspirational goals.
