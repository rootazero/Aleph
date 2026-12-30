# Aleph 下一轮任务｜在 Windows 原生环境修复沙箱执行限制，补齐首次双通道故障诊断

请直接在 Windows 本机，从 Aleph 当前 `main` 完整实施并验证本任务。开始任何仓库操作前，先用自己的话说明你理解的目标、用户看到的症状、哪些问题尚未确诊、怎样证明已解决。随后持续推进到实现、实测、独立审阅和交付。使用简体中文回复和写文档，代码注释用英文。

这轮的用户目标是让受限命令在 Windows 上可靠启动、按授权执行并清理干净，同时让第一次 Desktop IPC 与 Gateway 并行运行即使只失败一次，也能从脱敏回执判断失败在哪一步。优先处理下方 A、B，两项都要做。C 是独立的兼容性问题。不要假定三者同源。已有明确边界内的修复和验证直接做，重大架构变化、不可逆操作或扩大授权范围先确认。

## 1. 起点与工作边界

- 上轮沙箱分支从 `19584f0c95` 到 `e81875b529`，30 个提交已合入。远端四份工作空间研究文档随 `ca39528766` 同步，验证过的合并点为 `3dddfbbf20216aa86859c67cf2fe2f1ce4a7cf83`。本提示词的提交在它之后。旧树及分支已清理。Windows 不需要 Mac 的文件或旧二进制。
- 先读 `AGENTS.md`。用 `git status -sb`、`git worktree list`、`git log -1`、`git merge-base --is-ancestor 3dddfbbf20 main` 检查起点。若本机落后，先核对远端和差异，在仓库内从已同步的 main 起点建树。不要重置、覆盖、自动暂存现有修改或强行改写 main。对更新的基线先看 `git diff 3dddfbbf20..main`，确认是否已有修复。只在仓库 `.worktrees/` 下新建独立短路径任务树，例如 `git worktree add -b fix/windows-sandbox-start .worktrees/ws-start main`。重名选新名。之后切到新树根，所有开发、构建、测试、提交均在该树内进行。校验 `plugins`、`skills` 与起点 gitlink 一致，避免空子模块造成误判。不要修改主检出或其他任务树及分支。本提示不授权合并、推送、部署、覆盖安装或变更正式用户配置。
- 使用可用的 Superpowers 流程，先记录基线和复现，再写增量设计与分阶段计划。每阶段一名实施者，规格复核、质量复核和最终跨阶段复审独立进行。主会话直接核实代码、测试和实际产物。没有独立审阅条件时列出缺口。修复前先写能失败的检查，用相同输入验证修后结果。重复动作做成可重跑脚本。每个设计、审美及诊断信息取舍随做随记，写明备选、选择理由、影响和证据，交付时逐项列出。
- 使用 Windows 原生 PowerShell 7、MSVC 工具链和当前仓库支持的 Rust、Python。先记录系统版本、架构、实际用户与令牌上下文、工作路径、文件系统、工具版本、依赖锁及二进制摘要。优先普通交互账户。WSL、SSH 会话、虚拟机和交叉编译的结果分别记录。新的直接在机测试不依赖 `Windows-test` 或 `Debian-test`。无额外授权不访问其他主机。不得改全局 ACL、执行策略、防护配置、证书、系统服务或共享工具链。
- 临时产物放 `target/qa/`，每次运行建唯一私有目录和所有权标记。隔离安装、配置、工作区、日志、缓存、端口、命名管道、模型夹具和临时环境。使用短路径、仅属主可写的安装根，显式核对实际所有者、继承权限和重解析点。不要把真实配置、个人路径、口令、令牌、命令原文或完整环境放进回执。开始前和结束后记录目录、独立文件、缓存、相关进程树、临时用户配置、AppContainer 映射与包目录差异。仅清理可归属本轮的新增项，勿跟随联接删除外部内容。异常退出也要回收，再用新进程复查。留存脱敏证据、脚本和 SHA-256 清单到新树 `.superpowers/verification/<日期>-windows-sandbox/`。

## 2. 先读的依据和不可破坏的行为

路径均相对仓库根。先读 `docs/reference/SUBSYSTEM_ROUTING.md`、`docs/reference/REDLINES.md`、`docs/reference/ARCHITECTURE.md`、`docs/reference/SANDBOX.md`、`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/CAPABILITY_SETTINGS.md`、`docs/reference/PLUGIN_SYSTEM.md`、`docs/reference/GATEWAY.md`。

- 原生与社区契约见 `docs/superpowers/specs/2026-12-28-native-sandbox-capability-design.md`、`docs/superpowers/specs/2026-12-28-community-sandbox-api-design.md`、`docs/superpowers/plans/2026-12-28-native-sandbox-capability.md`。
- 审批时钟见 `docs/superpowers/specs/2026-12-30-sandbox-approval-budget-design.md`、`docs/superpowers/plans/2026-12-30-sandbox-approval-budget.md`。守护模型判断、同步准备、投递、答复后调度都计费，仅真实人工等待可暂停。保留缓存会话越界拒绝、撤权、迟到答复、拒绝记账、首写前目录和策略根复核、超时及 EOF 错误归因。已有修复按回归验证，避免重写审批系统。
- 双通道历史见 `docs/superpowers/specs/2026-12-14-shell-policy-design.md`、`docs/superpowers/plans/2026-12-14-shell-policy.md`、`docs/superpowers/runs/2026-12-15-shell-policy-windows.md` 和 `docs/superpowers/runs/2026-12-15-shell-policy-followup.md`。旧记录使用的 `aleph-client/qa-windows-desktop-ipc` 特性已不在本轮起点的 Cargo 清单中。先查 `shared/client/src/local_ipc.rs` 中 `windows_desktop_ipc_available_in_standard_builds` 和当前实现，以默认构建实测。已有 Windows 驱动器枚举诊断、相对路径偏移、进程私有驱动器修正及 TCP 采样开销的历史记录，与本轮新症状分别取证。
- Rust Core 是状态、授权和审计的唯一权威。可动态发现、调用、替换或管理的能力遵循 Capability 契约。模型负责推理与恢复决策，Harness 提供工具和可见错误。桌面宿主只处理 I/O 和协议适配，界面复用 Panel。本机桌面由 Desktop IPC 启动和运行，Web 或远程走独立 Gateway。两条路径同时运行并各自验证。
- 内置默认只用系统原生后端，保持 macOS Seatbelt、Linux 原生隔离、Windows 受限令牌、AppContainer、Job Object 和原生协议兼容性，起点协议为 5。社区适配器只经本机 API 或插件显式绑定，限已授权工作区的前台 Bash 和 Python、JavaScript Code Exec。保持审批、网络、审计、撤销和退出回收。确认无绑定才走原生。绑定损坏、失权、不可验证或模式不支持时拒绝。禁止静默切换、内置 Docker 或 VM、增加远程管理 RPC、放宽权限或导入检查、关闭隔离、改默认超时、吞错或跳过失败用例。

深入分析前用 `graphify update --help` 确认非 AI 静态模式，上轮命令为 `graphify update . --no-cluster`。刷新 Aleph 及参考仓库图谱，仅写本树及独立参考副本各自的 `graphify-out/`。优先使用 `T:\Github\` 已有源码的独立副本，缺失时可把下列官方快照放入任务树 QA 目录。记录提交、覆盖、失败及替代的源码核验。图谱帮助导航，最终依据源码与实测。给三库和 Aleph 做同口径对比，逐项列出 Windows 隔离、启动握手、执行入口、时限、审批、取消、诊断及回收的文件证据、差距和采纳理由，区分未实现与未查到。

| 参考仓库 | 上轮固定版本 |
|---|---|
| anthropics/sandbox-runtime | `47408b1994099a3c42dbb849e95d225dbfabaf2b` |
| openai/codex | `966b4b198f0ab6743ef3b98460abec5cd198d910` |
| anthropics/claude-quickstarts | `9089c6a3c9cee90dcc882aacad5a7b79589d890d` |

## 3. A · Windows 原生执行限制

**已知现象。** 上轮 Windows-test 选定的原生进程 8 项、IPC 6 项通过，`findstr` 输入及 EOF 三组通过。`crates/aleph-sandbox-provider/tests/windows_input.rs` 中 `redirected_powershell_temp_root_is_visible_and_private` 在第 53 行得到空首行。单独重放同一参数，PowerShell 7 文件存在，进程返回 `-1073741502`，即 `0xC0000142`（`STATUS_DLL_INIT_FAILED`），标准输出和错误流均为空。具体模块与原因未知。尚未证明语言模式、临时根可见性或退出清理符合预期。此证据来自虚拟机上的隔离构建。

1. 原样跑下方 `windows_input`，先保留首次失败。沿 `crates/aleph-sandbox-provider/src/sandbox/platforms/windows/` 中 `driver.rs`、`launcher.rs`、`managed_launch.rs`、`job.rs`，以及 `crates/aleph-sandbox-provider/src/sandbox/windows_init/` 中 `args.rs`、`policy.rs`、`imp/app_container.rs` 核实真实路径。区分宿主发起、Provider hello 和配置、初始化、创建进程、PowerShell 自身启动、脚本运行、管道 EOF、退出与回收。记录分阶段系统错误、进程退出码的有符号和十六进制形式、双流长度、截断标志、时间和清理结果。空输出时保留底层错误。
2. 在同一用户、二进制、参数和输入下比较受控的无副作用宿主探针与真实隔离执行。一次只改变一个已识别条件，核实系统路径、程序版本及位数、工作目录、最小环境、私有 TEMP/TMP、目录权限与句柄生命周期。查证允许读取的系统和应用诊断，定位到最早异常边界，避免仅凭状态码猜测具体 DLL。保持全部生产隔离与信任校验。遇到平台确实不支持的组合，须给出可复现依据、明确受限能力、结构化失败及安全回收，保留未达成的验收项。
3. 用原始测试证明语言模式为 `ConstrainedLanguage`、临时目录在私有根内可见且退出后消失、状态成功。覆盖相对路径真实落点、拒绝写入零副作用、输入与 EOF、分流输出、非零退出、取消、父断连、并发连续执行、崩溃和资源清理。验证 Provider 生命周期、超时、配置失败、切换、回滚、禁用和失效后拒绝。不得用模拟结果替代真实 PowerShell。

## 4. B · 首次双通道异常的诊断缺口

**已知现象。** 上轮首个候选在 macOS 的 `policy-head1-failure.json` 记录 `scope=dual_transport`、`status=failed`、`failure=shell_policy_launch_failed`、10 条已完成回合和三次桌面 TCP 采样 `[0,0,0]`。最后三条完成记录属于桌面 ask、auto、full。两侧并发，不能由列表顺序推断失败端或认定启动进程失败。随后连续 5 轮 70 回合、40 次桌面 TCP 零监听、20 组社区流程通过。基线与候选各 6 轮诊断和 3 轮负载复测未再复现。原因未明，Windows 上是否相同也未知。

1. 首次运行前准备唯一输出目录，保留未经预热的原始回执。查 `qa/nsh_panel_gateway.py` 的 `shell_policy_turn`、`check_shell_policy`，`qa/sandbox/shell_interaction.py` 的 `capture_policy`、`policy`，`qa/nsh_desktop_ipc_smoke.py` 的 `shell_policy_desktop`、`desktop_network_listeners`，对应测试 `qa/sandbox/test_gateway_shell_interaction.py`。起点第 138 行混合了缺少工具块、工具错误和 `success` 非真，非法 JSON 还可能走单独异常。起点 `policy` 只保留异常组第一个异常。先用受控夹具让这些情况产生可区分的失败测试。
2. 先补 QA 诊断，保留兼容字段和退出语义。每次尝试在调用前登记稳定关联号、入口、模式、回合、阶段、单调时间、冷暖状态和构建标识。区分准备、监听或管道就绪、连接与配对、请求、审批、工具响应、历史收束、实际副作用和清理。保留有限长度、脱敏的子错误分类和必要状态，区分块缺失、错误、解析失败、字段缺失、明确失败、超时、取消、断连和并发多错。首因、并发异常和次生清理错误分别保存，失败也落盘，早期部分证据不被重试覆盖。不要转储聊天内容、原始工具块、命令、密钥或完整路径。对异常文本、嵌套错误、损坏输出和异常退出做隐私及持久化回归。只有 QA 边界确实缺失的信号才考虑最小生产补充。
3. 验证新安装的匹配 Server、CLI、Provider、清单及摘要，使用同账户隔离实例，同时运行 Windows 命名管道桌面端和配对 Web Gateway。覆盖首次冷启动、连续热启动、顺序变化、并发负载、两端分别拒绝、审批、实时变更和撤权。建议至少 5 轮独立冷启动加热启动和负载对照，报告样本量与每轮结果。逐轮核对当前完整策略矩阵，上轮每轮 14 回合、8 次桌面 TCP 监听采样全零，拒绝零副作用。单独核对真实文件落点、审批次数及两端策略互不串用。`--gateway-only` 只可辅助定位。参考 `qa/sandbox/windows_shell_wait.py`，区分测量脚本成本和执行延迟。
4. 若偶发事件仍无法复现，分别交付已由受控测试证明的诊断改进、真实双通道结果和仍未确诊的问题。保留下一次首次失败所需的最短采集命令、回执字段说明及定位步骤。禁止用多次重跑后的成功覆盖首次异常，或把注入故障写成原事故根因。

## 5. C · 独立核对社区对端与原生回归

上轮 Windows SSH 环境中新建文件的所有者曾为 Administrators，出现 `entry has an untrusted owner`。校正测试进程的文件归属后，Rust 对端仍报 `unverified PE import`，两种工具链构建均导入 `api-ms-win-core-synch-l1-2-0.dll`。只依赖 `KERNEL32.dll` 的独立 C 夹具在末轮 16 项通过、3 项未选，另 3 轮各 4 项通过。原始 Rust 夹具兼容性仍未验证，不能据此解释 PowerShell 失败。

核对 `src/sandbox/community/executable.rs`、`src/sandbox/community/windows_state.rs`、`qa/sandbox/community_process.rs` 和 `qa/sandbox/community_live.py`。在交互用户环境复核原始夹具、所有者与导入验证，分开报告真实产品约束和测试夹具问题。优先复用合规的构建或夹具，保留不可信所有者、未验证导入和目录替换的拒绝测试。不得因测试失败扩大信任清单。真实跑社区直登和插件两种路径，核对握手、超时、首写撤权、目录替换、取消、回收、禁用和审计。不把测试对端称为已部署的 Docker 或 VM。

## 6. 可复跑起点与验收

在新树根执行 PowerShell。先确认 Python 入口与依赖可用，检查 Cargo 配置和现有锁文件。以下为分步入口，先执行 A 的原始测试并记录退出码，再分别执行其余组。缺少离线依赖时按仓库方式受控补齐并记录。每条原生命令保留输出及 `$LASTEXITCODE`，不要用最后一条命令掩盖前面的失败。

```powershell
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target'
$env:RUST_MIN_STACK = '33554432'
$qa = Join-Path $PWD 'target/qa/windows-sandbox'
New-Item -ItemType Directory -Force -Path $qa | Out-Null
cargo test --locked --offline -p aleph-sandbox-provider --test windows_input -- --nocapture
cargo metadata --locked --offline --format-version 1 | Set-Content -Encoding utf8NoBOM (Join-Path $qa 'metadata.json')
$env:ALEPH_TASK9_METADATA_JSON = Join-Path $qa 'metadata.json'
python -B scripts/capability_wiring_audit.py
cargo test --locked --offline -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider -p aleph-slot-api
cargo test --locked --offline -p alephcore --lib -- sandbox::community sandbox::workspace sandbox::provider sandbox::exec_approval approval::guardian_requester approval::operator_requester exec::approval::channel_bridge exec::manager:: builtin_tools::bash_exec:: builtin_tools::code_exec:: approval_budget first_write_ every_production_approval_park_is_stamped_or_named_exempt
cargo test --locked --offline -p alephcore --example zahir_projection_probe
cargo test --locked --offline -p alephcore --bin aleph-server
cargo test --locked --offline -p aleph-cli
cargo build --locked --offline -p aleph-slot-api --example sandbox_reference
python -B -m unittest discover -s qa/sandbox -p 'test_*.py'
```

按当前安装契约生成受信的独立安装，设置 `$server` 为该安装中 `aleph-server.exe` 的实际路径。每次使用新目录。首次运行前检查脚本参数及工具依赖。

```powershell
$out = Join-Path $qa ('policy-' + [guid]::NewGuid().ToString('N'))
python -B qa/sandbox/shell_interaction.py policy --binary $server --out $out
```

- 结合 `qa/sandbox/release_lifecycle.py`、`qa/sandbox/gateway_execution.py`、`qa/sandbox/gateway_startup.py` 和社区入口验证实机行为。先核对平台前提，Unix 专用夹具需提供等价 Windows 检查并标明差异。按需补齐 Windows IPC、Provider、审批、桌面客户端和集成测试。按影响范围实际运行界面、检查状态、错误恢复和不同窗口尺寸。无 UI 变更也需真实验证两条通道。
- 全量执行 `cargo test --locked --offline -j 4 --no-fail-fast` 前先核验夹具。创建 Git 工作树的夹具限定在任务树 `.worktrees/` 内，分组清单不重不漏。记录不支持项及复现，保留失败测试。新合并点 macOS 定向 837 过、12 忽略，Python 156 项含 6 跳过，接线和 36 条相对链接通过。上轮 macOS Core 库 23,667 过、48 忽略。全量有 4 项既有失败，涉及 `tests/cluster_node_runtime.rs` 同进程文件往返、`tests/qa_fixture_hygiene.rs` 的 `qa/sandbox/local_macos_auth.sh`、`tests/spec_c_invariants.rs` 的恢复锁和 SQLite 打开方式。旧版同样复现，集群分进程 30 轮通过。Windows 需实测新基线。严禁将不同平台、重叠套件或重试计数相加。
- 长期挑战是保留全部功能、性能提升百倍、代码减半，持续识别边界条件和逻辑漏洞。先解决执行正确性和可诊断性。优化前后同机、同负载、同参数交替多轮实测，保留脚本和原始样本，报告冷暖启动、P50、P95、吞吐、内存及诊断开销。参考 `qa/sandbox/bench_receipts.py`、`qa/sandbox/bench_live_tail.py`、`scripts/measure_resource_discovery.py`。上轮 macOS 冷启动就绪中位数 215 ms，原生放行中位数 10.6771 ms，仅供背景。固定统计 `src/sandbox/`、`crates/aleph-sandbox-provider/src/`、`crates/aleph-sandbox-provider-ipc/src/` 三目录及跨目录的生产、测试变化，旧三目录 Rust 物理行数 56,219。保留实时授权与租约复查。清除被替代的代码、无效分支、重复逻辑和过期文档。报告实际回退和未达目标。
- 最后实施并校对 `docs/reference/FEATURE_LOCATOR.md`、`docs/reference/SANDBOX.md` 和受影响的路由、架构、设置、Gateway、插件文档。核对路径、符号、命令、协议、限制、默认值和错误恢复。跑 `git diff --check` 和受影响的格式检查。独立审阅完整分支差异，修复后复验。逐项交付修前失败、根因证据、修后通过、用户可见变化、首次失败回执与复查命令、实际运行范围、未解决问题、风险、取舍清单及替代方案、分支、提交、归档和清理证明。保留新任务树供复核。

上轮本机归档位于 Mac 主检出的 `.superpowers/verification/2026-12-30-sandbox-budget/`，Git 忽略。若已有合法本地副本，可只读查阅 `报告.md`、`限制与复查.md`、`Windows-test/报告.md`、`Windows-head/报告.md`、`policy-head1-failure.json`、`live/verify.py`、`取舍.md` 和 `性能与规模.md`。未取得副本时直接按本文重建证据。不要照搬绑定旧树、旧提交或虚拟机的脚本。
