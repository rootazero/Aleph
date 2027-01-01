# Aleph 下一轮任务｜Windows 沙箱工作区权限恢复与完整验收

请从当前 Windows 本机的 Aleph `main` 开始实施。任何仓库操作前，先用自己的话说明用户遇到了什么、哪些现象仍未确诊、怎样证明工作区已恢复。用简体中文沟通和写文档，代码注释用英文。按以下顺序推进，每阶段独立提交、审阅和复验。

1. 优先修复 Windows 工作区访问控制和受保护占位目录残留。
2. 确认有充足、独占的系统提交内存后完成 Rust 定向和全量验收。
3. 单独解决原版 Rust 社区对端兼容性。
4. 单独定位和改善性能回退，核对规模与功能。阶段 3、4 改动后复跑受影响检查，在最终提交重新执行完整验收。

先读本文和[上轮完整任务书](2026-12-30-windows-sandbox-diagnostics.md)。沿用其隔离边界、参考库、审批和诊断契约及验收方法。上轮的起点、分支名、阶段顺序和已完成的实施事项由本文更新。先查现状，保留已经验证的功能。

## 从新树开始

- 上轮起点 `09d51edef4`，任务末次提交 `d424f51a8a`。32 个提交已合入并推送到 `813cac57cc1ef8e27c744ef9e1459632f6654e6a`。原任务树和分支已删除。本提示词在合并点之后提交。合并点和分支末次提交文件树相同。以新会话实际 HEAD 为基线。
- 先读 `AGENTS.md`，运行 `git status -sb`、`git worktree list`、`git log -1`、`git merge-base --is-ancestor 813cac57cc main`，审阅 `git diff 813cac57cc..main`。若已有相关变动，先校正复现与测试预期。只读核验 main，禁止直接在 main 开发、暂存或覆盖现有修改。确认分支和目录未占用后，从 main 创建 `git worktree add -b fix/windows-sandbox-workspace-recovery .worktrees/ws-recovery main`，冲突时用新的短名称。之后所有开发、图谱、测试和归档均在新树。禁止修改、切换、清理其他任务树、分支、后台作业或构建缓存。交付保留本轮新树和分支，未经另行要求不合并、不推送、不部署。
- 使用 Superpowers。实测基线和失败检查先行，提出可比较的方案、代价和推荐，按流程确认设计、写计划。重大跨进程设计、持久状态、协议或授权范围变化、不可逆操作先确认。优先复用现有机制，避免大范围重构。分阶段一次一名实施者，规格、质量和最后整分支差异独立复核，主会话直接检查实际文件、运行结果与产物。每项缺陷保留修前红测、根因、同输入修后绿测。重复动作写成可复跑脚本，记录自主取舍、备选和风险，删除被替代的冗余实现。
- Windows 原生非提升交互账户、PowerShell 7、NTFS、x64 MSVC（含 cl.exe、dumpbin）、仓库锁定工具链及 Python。先记录工具版本、账户和令牌类型、卷、剩余磁盘与提交内存、Cargo.lock、目标和二进制摘要。核对 `skills`、`plugins` 是否为空，按需仅在新树准备仓库锁定的 gitlink 版本。用 `graphify update --help` 核实命令，先用非 AI 静态模式刷新图谱。上轮 `graphify update . --no-cluster` 全库有超时，按帮助选择纯代码提取并注明覆盖缺口。图谱只写各自 `graphify-out/`，以源码和实测为准。沿用上轮任务书第 2 节三库固定提交和八维对照，仅在独立副本刷新，重点比较权限撤回、异常回收和并发归属。
- 每轮使用任务树 `target/qa/` 下唯一、带标记的私有根，隔离安装、用户状态、日志、缓存、临时目录、模型、命名管道、端口和测试工作区。核对所有者、继承、祖先和重解析点。上轮 D 盘祖先的可写权限导致受信安装检查拒绝，用户曾同意仅将必要的安装副本、运行状态和测试工作区放在当前用户私有短目录。核对本轮授权，保持同样严格的范围和可验证的清理。禁止更改祖先权限、系统策略、信任清单或真实安装。只在明确授权的环境运行。上轮没有使用 Debian-test 或 Windows-test。

## 必备资料和边界

- 请读 `docs/reference/` 下的 `SUBSYSTEM_ROUTING.md`、`REDLINES.md`、`ARCHITECTURE.md`、`SANDBOX.md`、`FEATURE_LOCATOR.md`、`CAPABILITY_SETTINGS.md`、`PLUGIN_SYSTEM.md`、`GATEWAY.md`，特别核对 SANDBOX 的 Windows 分阶段复跑、路径长度、首轮证据与清理范围。
- 读[上轮设计](../specs/2026-12-31-windows-sandbox-diagnostics-design.md)及[实施计划](../plans/2026-12-31-windows-sandbox-diagnostics.md)、[原生契约](../specs/2026-12-28-native-sandbox-capability-design.md)、[社区契约](../specs/2026-12-28-community-sandbox-api-design.md)、[审批时钟](../specs/2026-12-30-sandbox-approval-budget-design.md)和[双通道策略](../specs/2026-12-14-shell-policy-design.md)。上轮任务书列有对应计划和历史运行记录。
- **在主仓库根下只读查阅** `.superpowers/verification/2026-12-31-windows-sandbox/`。它受 Git 忽略，不随新树或远端分发。先在主仓库执行 `python -B .superpowers/verification/2026-12-31-windows-sandbox/manifest.py` 核对 256 项。读 `报告.md`、`取舍.md`、`四库对照.md`、`启动与审批.md`、`性能与规模.md`。其中的任务树位置和“未合并”是当时状态。合并点实测在 `.superpowers/verification/2027-01-02-windows-sandbox-main/merge.json`，Provider 组合 613 过、8 忽略，Python 236 过、7 跳过，元数据及接线审计通过。原始 target 和编译缓存已随旧树清除，部分探针依赖旧路径。缺归档时按以下矩阵从当前源码重建，禁止把历史数字当作本次通过证据。
- Rust Core 保持状态、授权和审计唯一权威。可动态组合的能力遵循 Capability。模型负责推理和恢复决策，Harness 提供工具和可见错误。本机桌面以 Desktop IPC 启动运行，Web 或远程通过独立 Gateway，两侧同时实测。保持原生协议 5、Windows 受限令牌、AppContainer 和 Job Object、macOS Seatbelt 和 Linux 原生隔离。禁止以管理员、关闭隔离、放宽授权或导入检查、增加远程管理 RPC、改默认超时、吞错或删测获取通过。
- 保留审批预算，守护模型、同步准备、投递和答复后调度计费，仅真实人工等待可暂停。保持首写前目录、策略根、授权及租约复查，缓存越界、撤权、拒绝记账、迟到答复、EOF 和超时归因不退化。

## 1　工作区恢复

上轮在八个独立工作区比较空目录和预置 `.git/own` 两种初态。正常退出时根权限相同，但已有元数据目录的子项统计多出 2 条包权限项。取消、父断连各可能残留 2 条根权限项，超预算两组观察到 26、6 条。强制结束后分别新增 4 或 3 个空目录，原文件仍在。计数按包安全标识符（SID）前缀统计，不能直接证明每条访问控制项（ACE）归属。进程退出、映射回收和文件系统权限恢复要分别验收。

1. 查归档 `qa_acl_349b3f3d16.json`、`workspace_comparison.py`、`probe_acl.py`、`profile-before.json`、`profile-post3.json`、`crash-clean.json`、`cleanup-state.json`。只读借鉴旧脚本，原脚本有写入自身目录和临时生成测试源的行为，先移植到新树独立输出位置。优先把可重复的断言纳入正式测试。
2. 从 `crates/aleph-sandbox-provider/src/sandbox/` 追踪 `windows_init/imp/app_container.rs` 的 `WorkspaceGrant`、`grant_workspace`、`revoke_workspace`、`MetadataProtection`、`ensure_protected_metadata_deny`、`InitProfile`，`windows_init/imp/mod.rs` 的 `DaclMutex` 与权限设置，`windows_init/policy.rs` 的受保护路径分类，`platforms/common.rs` 的强制终止路径及 `platforms/windows/` 的启动、句柄和作业生命周期。逐段验证部分初始化失败、授权、继承、撤权和清理顺序。已有 Provider 见证退出后补偿映射的机制，直接强杀 Provider 仍可跳过守卫。先证明正常退出与强杀各自缺失的步骤，勿预设同源。
3. 在 `crates/aleph-sandbox-provider/tests/process.rs` 复用 `windows_app_container_empty_env_cmd`、`windows_native_cancel_reaps_a_live_child_with_output_credit_withheld`、`windows_parent_disconnect_reaps_a_live_child`、`job_budget_termination_removes_live_app_container_mapping`。两种初态各跑四种退出。再覆盖启动中断、超时、非零退出、Core 或 Provider 崩溃、重复清理、多进程共享同一工作区和并行不同工作区。新增用例需确认实际走到 AppContainer，另测受限令牌回退。用真实进程信号控制时序，避免仅靠睡眠。
4. 对比执行前、执行中、结束后和新进程复查时的根与后代目录身份、所有者、访问控制列表（ACL）、ACE 类型、对象、继承及保护标志、实际读写能力、文件摘要、占位目录、进程、包和映射。验证已有文件和显式拒绝、其他活动任务授权及外部合法变更均不丢失。无并发修改时恢复原状，有并发时仅撤回本次可证明的增量。测试目录替换、联接、重解析点、占位目录变为非空、原有空目录、授权中途失败和回收失败。禁止全量覆盖旧 DACL、按前缀批量撤权、递归删除工作区或跟随链接。只能删除身份未变、确由本次创建且仍空的占位目录。无法确认时保留对象并显式报告未恢复，不得以清理失败覆盖首个执行错误。
5. 比较最小权限生命周期修复与跨进程恢复方案，说明在不同进程被强杀时谁还能执行、如何验证身份、如何幂等及防止误撤。若需持久化或额外协调者，先给设计和最小实验，取得批准再实施。验收要求八组及新增场景有逐项实测，拒绝写入零副作用、允许写入落点正确，无法恢复的场景单列失败。上轮 33 个旧映射与 14 个包目录缺少直接归属证明，禁止按时间或名称清扫。

## 2　Rust 验收与实机回归

- 先读 `rust-gates.json`、`interruptions.json`、`suite-inventory.json`。上轮单任务 Core 编译私有内存约 28.9 GiB 时再分配 478,150,672 字节失败，退出 101。256 个代码生成单元、投影、全量和类型探针也在提交空间紧张时中断。164 个默认测试目标及文档测试未启动，Server 正式测试未执行，投影独立 rustc 8 项通过不能替代 Cargo。禁止把中止记作测试失败数或伪造退出码。
- 先记录系统提交上限、已提交量、可用提交空间、物理内存、磁盘、分页配置及其他编译负载。使用独占构建窗口或已授权的大内存环境。建议在编译前至少留出 48 GiB 可用提交空间并按实测峰值再加余量，此数是规划建议，非已证实下限。持续采样，预留系统安全余量。独占和容量不满足时先完成小范围验证，记录缺口并等待可用环境，避免反复触发保护。不得擅自修改分页文件或停止他人任务。启动、停止和收尾按父子关系、时间和命令核验本任务进程，另查孤儿进程。
- PowerShell 在新树根按[上轮任务书第 6 节](2026-12-30-windows-sandbox-diagnostics.md#6-可复跑起点与验收)逐条执行锁定、离线命令，替换示例固定输出根为唯一私有目录。核对 `qa/sandbox/windows_verify.py` 和 `qa/sandbox/windows_diagnostics.ps1` 当前参数。以任务树独立 `CARGO_TARGET_DIR`、`RUST_MIN_STACK=33554432` 起步，先单任务定向，记录工具链、特性、参数、原始日志和每条退出状态。按需受控补齐离线依赖。各组不得因重叠而相加。
- 先跑原始 `windows_input`，再跑 Provider、IPC、Slot API 组合及 `windows_diagnostics`、`process`。跑 `Metadata` 和 `Audit`，独立调用 Audit 必须用 `-MetadataPath` 指向同一根本次生成的 `metadata.json`。例如先从 Metadata 成功回执取 `run` 字段作为 `$run`，再执行 `pwsh -NoProfile -File qa/sandbox/windows_diagnostics.ps1 -Phase Verify -VerifyGroup Audit -Root $root -MetadataPath (Join-Path $root "$run/metadata.json")`。跑 `Core` 的完整过滤列表、`Projection`、`Server`、`Cli`、`Reference`、`Python`。复验 `qa/sandbox` 全部 Python 测试，保留长路径回归，不能通过放宽审批摘要匹配让用例通过。
- 依据当前 `cargo metadata --locked --offline --format-version 1` 重列默认、必需特性、忽略和文档测试清单。先检查创建工作树的夹具，把 TEMP、TMP、TMPDIR 及夹具建树范围限定在本任务树的 `.worktrees/` 下，确认 Git 清单前后一致。资源充足时原样执行 `cargo test --locked --offline -j 4 --no-fail-fast`。完整记录每组启动、通过、失败、忽略、中断和缺失。若分组排查则核对覆盖，不能替代原命令。上轮任务书列出的 macOS 集群、夹具卫生和恢复锁／SQLite 历史失败只作线索，Windows 逐项新测。先同机同输入比较未改基线，保留所有失败。
- 按 SANDBOX 的 Windows 分阶段复跑使用匹配 Server、CLI、Provider、清单和摘要。在已有的 `target/qa/` 下用 Prepare 创建新的归档根。另建受信、私有、空的 `-WorkRoot`，将归档根的 `bin` 复制到该工作根并复核摘要。核对转义后 ask 命令不超过 200 字符。新安装首次执行 Policy 前不要预热，保存首次退出码及 `policy.json`、`policy.events.jsonl`，用 `python -B qa/sandbox/shell_interaction.py inspect-policy --out $out` 只读复查。保留兼容字段、记录顺序、审批细节分类、首因、兄弟取消、独立异常和清理错误。不得覆盖首次失败、记录聊天、命令原文、秘密或个人路径。上轮 Windows 首次失败为审批摘要截断，已用短路径修复。旧 Windows 虚拟机 `0xC0000142` 和旧 macOS 偶发启动失败仍未确诊。
- 用默认构建同时跑命名管道 Desktop IPC 和配对 Web Gateway。逐轮核对两端各 7 个策略回合、8 次桌面 TCP 采样为零、动态变更、审批次数、未绑定拒绝、实际文件落点与端间隔离。保留 PowerShell 受限语言、私有临时目录、分流输出、输入和 EOF、非零退出、取消与回收。实跑 `qa/sandbox/release_lifecycle.py`、`gateway_execution.py`、`gateway_startup.py` 及离线回滚和受控崩溃，确认禁用、替换、回滚与恢复。若有界面影响，实测渲染、交互、尺寸和错误恢复。

## 3　原版社区对端兼容性

在独立提交中复测 `qa/sandbox/community_process.rs`。上轮交互账户所有者正确，真实 Core 的直登／插件 × 桌面／Gateway 四种组合均拒绝 `api-ms-win-core-synch-l1-2-0.dll`，错误为 `unverified PE import`。只导入 KERNEL32.dll 的 `community_process_windows.c` 合规夹具四种全过，综合退出仍为 1。先读 `finalqa-Community.json`、`admission-probe.json` 和 `src/sandbox/community/executable.rs`、`src/sandbox/community/windows_state.rs`、`src/security/windows_trust.rs`、`qa/sandbox/community_live.py`。

对照原始二进制、工具链、所有者、导入表和 Core 注册，核实是构建条件、夹具还是产品约束。优先使用受支持的合规构建方法。保留未验证导入、不可信所有者、目录替换的拒绝测试，不扩大信任范围。用 Community 的 `-OriginalPeer` 分开记录原版和对照的四种组合。核验握手、时限、首写撤权、目录替换、取消、回收、禁用和审计。仅允许本机 API 或插件显式绑定并限已授权工作区前台 Bash 与 Python、JavaScript Code Exec。确认无绑定才用原生，失权、绑定损坏或模式不支持时拒绝。禁止静默切换、内置 Docker 或虚拟机。若原版仍被拒绝，保留失败和准确原因。

## 4　性能与代码规模

先建立当前基线，正确性阶段也保留修前样本，最后在独立提交中优化。上轮同二进制比较 `09d51edef4` 与 `e36761b2f6` 的 QA，Provider 为 `1ac68deb81`，有其他编译负载。串行五对 P50 从 97.887 s 到 98.496 s，P95 从 101.324 s 到 133.112 s，吞吐下降 11.54%，峰值工作集 P50 增加 3.82%。逐条刷新独立中位增量约 13.66 ms，尚不能解释整体长尾。不要将上轮对照当作最终合并点的因果结论。

1. 复核 `qa/sandbox/windows_matrix.py`、`policy_evidence.py`、`windows_shell_wait.py`、`bench_receipts.py`、`bench_live_tail.py` 和 `scripts/measure_resource_discovery.py`。按手册准备只读的独立基线源码，核对 Compare 实际加载的模块和二进制。固定主机、安装、策略、负载与参数，先无外部编译干扰复测，分开测量 QA 记录与产品变化，一次改变一个因素。
2. 至少五对独立冷启动和对应热运行，交替顺序，另测二路并发和倒序启动。小样本 P95 标明局限，长尾波动时增加重复。保留逐轮原始样本、P50、P95、吞吐、CPU、进程内存、诊断字节和刷新代价。分解连接、采样、审批、执行、历史收束、撤权和清理开销。不得牺牲隔离、实时授权、证据完整性或改变默认超时来换速度。
3. 长期方向为性能百倍、保留全部功能并删减一半代码。用同口径统计 `src/sandbox/`、`crates/aleph-sandbox-provider/src/`、`crates/aleph-sandbox-provider-ipc/src/` 的 Rust 物理行以及跨目录生产、测试、QA 和文档增删。旧基线 56,219，上一轮末次 56,715。重算本次基线，报告所有回退和未达项。

## 完成与交付

- 最后实施并校对 FEATURE_LOCATOR、SANDBOX 及受影响的路由、架构、设置、Gateway、插件文档。核对路径、符号、命令、默认值、协议、失败恢复和链接。运行 `git diff --check`、变更文件格式和语法检查、接线审计及独立整分支复审，有问题修复后同输入复验。
- 新树 `.superpowers/verification/<日期>-windows-sandbox-recovery/` 留存脱敏回执、样本、脚本、取舍、替代方案、SHA-256 清单及复查命令。先归档校验，再按归属清理。记录前后文件、缓存、进程树、用户配置、映射、包和工作区权限。按标记清理测试根及外部短目录，不跟随联接。异常退出也要清理并用新进程复查。若使用获授权测试虚拟机，逐台清理本轮目录、缓存及独立文件，留存差异。
- 最终交付列出每项修前失败、原因证据、修复、实测范围、修后结果、用户可见影响和未通过项。注明分支、提交、归档路径、首败复查方式、风险及清理证明。区分代码完成、编译、实际运行、测试通过和部署。未达条件的项目保留未完成状态。
