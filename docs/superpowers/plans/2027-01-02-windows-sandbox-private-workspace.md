# Windows 原生沙箱私有工作区与延迟写回 Implementation Plan

> **2027-01-02 进度**　任务 1–3 的临时验证未满足生产条件。11 层目录句柄固定后，12 次上级改名均未成功。当前卷未证实掉电保护。两路 AppContainer 夹具相互读取和创建文件均未成功，实际命令可编辑本次副本。受限令牌能读取副本外明确允许的输入，缺少基于真实批准范围和源对象权限的完整判定。单次执行的临时 Provider 已向测试父进程分别交付入组、归零、映射清理回执，仍需验证真实 Core、并发、限时及租约撤销。任务 4–7 未接线。快照增强后，原生产路径 8 组仍全部失败。见 [Windows 分阶段复跑](../../reference/SANDBOX.md#windows-分阶段复跑)。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 Windows 原生命令只在受保护的私有副本中运行，成功退出且复核通过后由 Core 逐文件完整提交，保留原工作区权限和外部编辑。

**Architecture:** Core 持有原始对象、授权、租约、输入清单和发布决定。Provider 及 init 只接收副本映射，负责隔离和作业终态。先独立验证单文件故障完整性、运行期保护和作业证据，再接线。

**Tech Stack:** Windows 11、NTFS、非提升交互账户、x64 MSVC、锁定 Rust 工具链、现有 windows-sys 0.61、Tokio、PowerShell 7、Python。

**Spec:** [已批准设计](../specs/2027-01-02-windows-sandbox-private-workspace-design.md) · [本轮任务书](../prompts/2027-01-02-windows-sandbox-workspace-recovery.md) · [原始验收命令](../prompts/2026-12-30-windows-sandbox-diagnostics.md#6-可复跑起点与验收)

## Global Constraints

- 始终在 `.worktrees/ws-recovery` 的 `fix/windows-sandbox-workspace-recovery` 上执行。禁止切换、修改或清理其他任务树，保留本树，不合并、推送、部署。中文文档、英文代码注释。每阶段一名实施者，独立规格与质量审阅，主会话复跑。每次仅按本任务明确路径暂存和提交。
- 原计划任务 1 的快照及八组红测继续使用。停止原地 DACL 授权与撤回方案。不得向原工作区添加包权限或占位，不得以复制绕开授权和拒读。不能按 SID 前缀清理、回写旧 ACL、递归删除原目录或跟随联接。不得降低断言、跳过失败测试或为实验增加生产降级入口。
- 只覆盖 Windows `execution_modes()` 声明的 `Foreground`、`ControlledShell`。保留协议 5、Rust Core 权威、原始安装和租约校验、首写复核、审批计费、隔离及默认时限。仅真实人工等待可暂停。无持久日志、额外常驻进程或权限扩大。其他平台和社区模式保持原样。
- 全批预检不通过时写入数为 0。发布中断后允许保留部分已完成文件，每个文件只许完整旧版或完整新版。已存在文件身份和未授权改变的安全属性须保留。无自动回滚、重放或成功误报。Core 崩溃后无精确清单保证。
- 实验根用本树 `target/qa/` 下新建的独占带标记私有目录，核验属主、继承、父链、重解析与空间。TEMP、TMP、TMPDIR 指向它，工作树夹具仅在本树 `.worktrees/` 下。设置本树 `CARGO_TARGET_DIR=target` 的绝对路径和 `RUST_MIN_STACK=33554432`。外部短目录须单独授权。
- 受控实验失败只存档，在可独立验证的任务间继续。任务 1–3 任一生产门槛未过时，禁止生产接线与宣称完成。每项红绿输入、退出码、耗时、二进制摘要、首因、取舍和复查结果分目录归档。新增验证放 `.superpowers/verification/2027-01-02-windows-sandbox-recovery/private-v2/`（下称 V），不覆盖既有归档。实验专用代码不得以闲置生产模块交付。
- 大构建前检查提交空间、独占、分页配置、磁盘和其他构建，持续采样并保留余量。48 GiB 是可用提交空间规划建议。条件不足只做独立小实验，不改系统设置或停止他人作业。

## Review Focus

1. 最终复核后外部写者只改 ACL 或同名换入等长文件，不能覆盖。任务 1、6。
2. 副本保护文件可写但发布被拒，运行期保护仍判失败。任务 2。
3. 同一 PID 被复用或终态先于清空凭证到达，缺少匹配证据不能发布。任务 3、5。
4. 被策略省略的文件与沙箱生成的占位都不形成删除意图。任务 4、6。
5. 十个变更写到第四个失去授权、磁盘耗尽或 Core 退出，不产生半个文件，不对后六个动手。任务 1、7。

---

## 文件和验证入口

任务 1–3 先独立执行红测及实验，用 V 下脚本独占创建临时测试目标，按已核验内容还原。文中的 Cargo 过滤命令须在对应临时目标已装入时运行。全部门槛成立后才将通过的实验转换为受维护的最小实现及回归测试，并分别审查和提交。若某项失败，记录阻断并继续其他两项实验，不将实验代码留在正式路径。任务 4–6 的内部实现先由集成夹具驱动，任务 7 一并启用，不能将中间提交当成可发布版本。

相对仓库根，`I` 为 `crates/aleph-sandbox-provider-ipc`，`P` 为 `crates/aleph-sandbox-provider`，`W` 为 `P/src/sandbox`，`C` 为 `src/sandbox/provider`，`D` 为 `C/private_workspace`。下表是文件职责，不要求预先创建空模块。以绝对路径调用技能脚本时仍从本工作树运行。

| 位置 | 职责 |
|---|---|
| `I/src/protected_paths.rs`、`I/src/policy.rs`、`I/src/lib.rs` | 共享规则、既有模式与协议常量，不增加公开帧 |
| `I/src/windows_workspace/{mod,object,witness}.rs` | 仅 Windows 的对象引用、私有进程身份与执行证据 |
| `W/windows_init/imp/app_container.rs`、`W/windows_init/policy.rs`、`W/platforms/windows/{driver,job}.rs`、`P/src/session.rs` | 副本内权限、启动屏障、作业确认与映射清理 |
| `C/mod.rs`、`C/transport.rs`、`D/{mod,snapshot,diff,publish}.rs` | Core 准入、路径映射、差异、提交与清理。仅 Core 持有源写权限 |
| `P/tests/process/workspace.rs`、`I/tests/windows_workspace.rs`、`D/tests.rs` | 实际命令、共享契约、Core 集成回归。V 下留存独立试验与历史失败 |

以下为 PowerShell 测试命令缩写。每次运行先核对测试名和实际执行数，零项匹配为失败。正式测试与实验输出分开保存。

```powershell
$V = '.superpowers/verification/2027-01-02-windows-sandbox-recovery/private-v2'
$PTest = @('test','--locked','--offline','-j','1','-p','aleph-sandbox-provider','--test','process')
$ITest = @('test','--locked','--offline','-j','1','-p','aleph-sandbox-provider-ipc','--test','windows_workspace')
$CTest = @('test','--locked','--offline','-j','1','-p','alephcore','--lib')
```

### Task 1: 先证明逐文件完整提交的可行性

**Files:** 先在 V 新建 `commit_probe.py` 和 `commit_cases.rs`，复用原归档 `private-copy/disconnect.rs` 的单文件夹具和 `task2/checked.py` 的独立写者同步方法。核对 `src/utils/atomic_write.rs`、`src/utils/atomic_io.rs` 的 Windows 保证。

**Interfaces:** `commit_probe.py --case all` 在本轮私有根中独占构建测试目标。按场景输出脱敏 JSON 行，字段为 `operation, cut, old_or_new, identity_ok, acl_ok, external_kept, touched_after_failure`。形成可供任务 6 使用的系统语义证据，不导出未经验证的写入函数。

- [ ] 写 `existing_file_interrupted`、`create_interrupted`、`late_external_edit`。断言 `assert!(actual == old || actual == new)`、`assert_eq!(id_after, id_before)`（修改既有文件）、`assert!(external_kept && acl_ok)`。独立父进程等到首块写入、完整内容就绪和提交完成信号后分别强制结束本轮写者，另开进程复读。新建允许原本不存在或完整存在。
- [ ] 执行 `python -B "$V/commit_probe.py" --case all`。对照部分写入后中断原地编辑、临时文件改名替换、同名换入和仅 ACL 变更。预计既有简单写法至少一项失败，分开记录身份、字节和权限。
- [ ] 核对 Windows 官方支持范围和当前卷语义，验证候选机制是否支持保留原对象身份、外部变更和单文件完整性。针对创建、修改、删除、改名、短写、空间不足、提交后确认丢失分别实验。不得用旧 ACL 回写、事后重试或仅凭无并发结果推断原子性。进程被杀不等于断电，断电语义需有系统保证和相应证据。
- [ ] 同命令复跑。放行要求所有动作均有适用的保证与实测，`assert_eq!(touched_after_failure, 0)`。无满足条件的实现就保留红测和反例，继续任务 2、3 的独立部分，向用户报告具体不相容条件，禁止接入。仅实验时校验归档，不提交空实现。

### Task 2: 证明副本内运行时保护及源目录隔离

**Files:** `P/tests/process/workspace.rs`、`W/windows_init/{mod,policy}.rs`、`W/windows_init/imp/{mod,app_container}.rs`、`I/src/protected_paths.rs`。先在 V 以临时测试目标复现。

**Interfaces:** 消费 `PROTECTED_METADATA_SUBPATHS`、`classify_protected_metadata`、`snapshot(root: &Path) -> io::Result<Snapshot>`、`compare(before: &Snapshot, after: &Snapshot) -> Vec<Difference>`。输出经验证的副本保护构建顺序及 `workspace_private_protection` 测试，禁止对原根调用授权函数。

- [ ] 用真实目标身份在小夹具验证四类已有与缺失元数据、已有子文件、拒读和普通文件。断言 `assert_eq!(protected_after, protected_before)`、`assert!(!forbidden_read && !source_write)`、`assert!(ordinary_write)`。提供根绝对路径的夹具不能接触真实用户文件。
- [ ] 跑 `python -B "$V/../private-copy/check_protection.py"` 复核历史退出 1，再用 `cargo @PTest workspace_private_protection -- --nocapture` 复现既有子文件保护失败，确认完整目标令牌和实际文件结果。
- [ ] 按原策略检查分类、初始权限、继承、实际身份和最终有效访问，确定首个偏差。只在私有夹具验证最小修正，包含父目录替换保护、只读、只写、拒读和可选受限令牌模式。不能建立完整保护时启动数必须为 0。
- [ ] 原命令同输入重跑当前测试。历史失败记录保持不变。确认 `assert!(compare(&source_before, &source_after).is_empty())`，副本运行时和发布时两道检查分别通过。达到共同门槛后按实际路径提交 `fix(sandbox): 验证 Windows 私有工作区运行期保护`。

### Task 3: 证明绑定进程、清空作业和完成回执相互独立

**Files:** `I/tests/windows_workspace.rs`、`P/tests/process/workspace.rs`，复用归档 `task4/channel.py`、`task4/job_deadline.py` 的独立输入，先在 V 实验。通过后共享实现位于 `I/src/windows_workspace/{mod,object,witness}.rs` 和 `I/src/lib.rs`，按需在 `I/Cargo.toml` 仅启用 windows-sys 所需特性。

**Interfaces:** `ObjectId { volume: u64, file: [u8; 16] }`，`ExecutionKey { id: ExecutionId, nonce: [u8; 16], root: ObjectId }`。私有 `Witness::accept(&mut self, key: &ExecutionKey, receipt: Receipt) -> Result<(), WitnessError>`，`Witness::confirmed(&self, key: &ExecutionKey) -> bool`。凭证类型区分握手、入组、清空及映射回收。只接受来源已校验的私有连接。

- [ ] 写 `private_witness_identity`、`private_witness_limits` 和 `workspace_job_evidence`。错代、相同 PID 不同创建时间、同用户未验证进程、错根、截断、重复冲突断言 `assert!(accepted.is_err())`。相同重放 `assert_eq!(count, 1)`。真实管道测 32 与 33 个在途执行、8_388_608 与 8_388_609 字节、累加超限及同时两项待确认记录。
- [ ] 跑 `cargo @ITest private_witness_` 和 `cargo @PTest workspace_job_evidence`。旧接口无绑定证明应失败。复核额外 Job 句柄延迟目标退出及强杀后观察者缺少归零证据的对照。
- [ ] 实现私有实验，活着的持有者先禁止新入组，调用 `SandboxJob::wait_empty(limit)` 和 `active_process_count()` 后才发清空凭证。Core 不持额外作业句柄。确认目标未继承控制句柄及随机值，取消和截止时间均可结束等待。
- [ ] 同命令验证两种合法终态顺序。强杀持有者、仅 EOF、通知丢失和混装均 `assert!(!witness.confirmed(&key))`，不得发布或声称已清理。三项独立实验评审通过后，按路径提交 `test(sandbox): 固定私有工作区的进程与退出证据契约`。

### Task 4: Core 构造受策略约束的输入副本

**Files:** `C/mod.rs`、`D/{mod,snapshot,tests}.rs`、`I/src/windows_workspace/object.rs`。复用 `I/src/{protected_paths,policy}.rs`，不重复维护保护名单。

**Interfaces:** 消费任务 3 的 `ObjectId`。Core 专用 `PrivateWorkspace::prepare(plan: &ExecutionPlan, guard: &PublicationGuard) -> Result<Self, SandboxError>`、`PrivateWorkspace::mapped_plan(&self, plan: &ExecutionPlan) -> Result<ExecutionPlan, SandboxError>`。定义 `PublicationGuard::revalidate(&self) -> Result<(), SandboxError>` 绑定原根、工作目录、最新授权、租约、代次、取消与剩余期限。清单 `InputManifest` 记录相对组件、身份、父身份、类型、原安全状态、链接数、长度、摘要、目录成员及 `Present | Absent | Excluded | Generated` 来源。

- [ ] 写 `private_workspace_inputs`、`private_workspace_paths`、`private_workspace_revoked`。空读写列表断言 `assert_eq!(policy.filesystem, FsPolicy::WorkspaceOnly)`。验证 `assert_eq!(mapped.root.cwd, private_root.join("sub"))`、`assert_eq!(mapped.args, plan.args)`、`assert_ne!(source_id, copy_id)`、`assert_eq!(forbidden_reads, 0)`。撤权及非法对象均 `assert_eq!(launches, 0)`。
- [ ] 跑 `cargo @CTest private_workspace_`，预期缺少准备接口或现有原路径计划未隔离。先核对构建条件。
- [ ] 实现按句柄定位和受限复制。先对原始根集合执行 `check_protected_read_paths`，再映射结构化字段，副本端保留拒读复核。覆盖嵌套工作目录、原绝对路径、长路径、空树、非 ASCII、名称冲突、流、硬链接、联接、越卷、并发变更、拒读输入及写权限不足。测量深度、目录数、总量与峰值，缺少必要产品额度时先提交依据。
- [ ] 同命令验证持有期不泄露其他根、输入字节及策略未变，复制中取消和空间不足均无源目录变化。提交 `feat(sandbox): 按原始策略准备 Windows 私有输入副本`。

### Task 5: 绑定原生启动与真实完成证明

**Files:** `C/{mod,transport}.rs`、`P/src/{main,session}.rs`、`W/platforms/windows/{driver,job}.rs`、`P/tests/process.rs`、`P/tests/process/workspace.rs`、`D/tests.rs`。

**Interfaces:** 消费任务 3 的 `Witness`、任务 4 的映射计划与守卫。定义 `ExecutionOutcome::eligible(&self, key: &ExecutionKey, witness: &Witness) -> bool`，聚合原有 `Completion`、流终态和私有确认。执行期间维持原始 `ExecutionId` 与副本一一绑定。

- [ ] 写 `private_workspace_terminal`、`workspace_private_handshake`。仅当 `spawned && reaped && !stopped && exit_code == Some(0) && error.is_none() && !drain_incomplete`、原输出终态完整且匹配私有确认时 `assert!(eligible)`。输出上限截断另测。混装两方向及启动屏障前断连均断言 `assert_eq!(source_mutations, 0)`。
- [ ] 跑 `cargo @PTest workspace_private_handshake`、`cargo @CTest private_workspace_terminal`，确认原返回点无法给出完整发布证明。
- [ ] 对匹配安装验证本机双向连接和副本能力。init 入组后才能改变副本或启动目标。沿用 `start_job`、`run_job`、`check_protected_read_roots`、`profile_for` 和 `SandboxJob`，区分已回收与可发布。保留原始输入计费、输出信用、非零退出及超时归因。接线在集成夹具中验证，不能提前将未写回结果报告成功。
- [ ] 同命令验证真实父断连、预算终止、目标活跃时单进程退出、权限准备失败、旧版拒绝与正常退出。确认协议 5 未变、Windows 仍只提供两种模式。提交 `feat(sandbox): 绑定副本运行与作业完成证明`。

### Task 6: 计算差异并在写入前整批检查

**Files:** `D/{diff,publish,tests}.rs`、`I/src/windows_workspace/object.rs`。仅选择任务 1 已证明的动作。

**Interfaces:** 消费任务 4 的 `InputManifest` 和 `PublicationGuard`。测试以 `ChangeSet::contains_delete(&self, path: &Path) -> bool` 查询计划动作。定义 `PrivateWorkspace::changes(&self) -> Result<ChangeSet, SandboxError>`、`ChangeSet::preflight(self, guard: &PublicationGuard) -> Result<PreparedBatch, SandboxError>`，`PreparedBatch` 持有确定顺序、前置条件与有效对象引用。

- [ ] 写 `private_workspace_diff`、`private_workspace_batch_conflict`。按来源区分省略、缺失、占位和真实删除，断言 `assert!(!changes.contains_delete(excluded))`、`assert!(!changes.contains_delete(generated))`。最后一个目标冲突、保护项变化、任一输入实质变更或身份不明均 `assert_eq!(writes, 0)`。
- [ ] 跑 `cargo @CTest private_workspace_diff private_workspace_batch_conflict`，确认无差异计算及整批拒绝能力。
- [ ] 在 Core 固定副本并重新枚举，验证所有已提供输入与原有父成员。候选仅来自授权范围。按源根身份协调冲突，处理大小写改名、交换、删除、空目录、新建重名与新硬链接。拒绝未经证明的覆盖或删除。临时、配置、凭证及保护内容不得进入候选。
- [ ] 同命令验证不同根可同时到达持有屏障，同根和跨进程冲突不覆盖。验证预检没有在源目录创建临时对象。提交 `feat(sandbox): 计算副本差异并在首写前拒绝整批冲突`。

### Task 7: 逐文件提交、报告中断和回收私有对象

**Files:** `D/{mod,publish,tests}.rs`、`C/mod.rs`、`P/tests/process/workspace.rs`。保留历史原矩阵为单独对照。

**Interfaces:** 消费 `ExecutionOutcome::eligible` 和 `PreparedBatch`。定义 `PreparedBatch::commit(self, guard: &PublicationGuard) -> PublishReport`、`PrivateWorkspace::cleanup(self, witness: &Witness) -> Result<(), SandboxError>`。报告包含 `completed, pending, uncertain` 计数与首个发布错误。已有命令首因和后续清理错误分开。

- [ ] 写 `private_workspace_cut_four`、`private_workspace_cleanup`、`private_workspace_no_replay`。10 个目标在第 4 个提交前撤权，断言 `assert_eq!((completed, pending, uncertain), (3, 7, 0))`。第 4 个提交中失去确认时，若无法重读则 `assert_eq!((completed, pending, uncertain), (3, 6, 1))`。强杀 Core 后由独立读者核验每个文件完整且最后 6 个未触碰，不假定有回执。
- [ ] 跑 `cargo @CTest private_workspace_`，确认原路径未实现提交和分项回收。
- [ ] 发布前使用真实执行资格，每项前复查守卫及系统条件。首次失败即停止，禁止整批覆盖、二次提交或反向覆盖。仅按原始创建证据清理私有对象。归零证据缺失时不发布且不清扫，保留错误。处理无变更、发布完成但清理失败、确认重放和发布期间取消。
- [ ] 通过既有 `run_job` 返回路径接线，全链保留命令退出事实，写回或清理失败不报整体成功。仅清除确认不再使用的旧代码，保留副本所需的隔离与映射清理。
- [ ] 同命令及 `cargo @PTest workspace_` 通过，核验真实命令流、授权和目录。提交 `feat(sandbox): 逐文件完整发布并报告部分完成与清理失败`。

### Task 8: 重跑原始输入、双通道和整分支审查

**Files:** `D/tests.rs`、`P/tests/process/workspace.rs`、`qa/sandbox/{windows_verify.py,windows_diagnostics.ps1,test_windows_qa_profiles.py}`、`docs/reference/{FEATURE_LOCATOR,SANDBOX}.md` 及确受影响的参考文档。

**Interfaces:** 复用任务 1–7 的检查和原生验收入口。Core 全链测试名包含 `sandbox::provider`，Provider 用 `process`，IPC 用 `windows_workspace`。不能将直接启动 init 的测试计为 Core 发布验收。

- [ ] 将两种初态乘四种退出绑定到真实 Core 与匹配 Provider。写 `private_workspace_restore_matrix`，断言 `assert_eq!(observed.len(), 8)`、`assert!(failures.is_empty())`。再覆盖真实副本实验的 11 种输入、启动中断、超时、非零、撤权、重复、混装、两端崩溃及并发。每组保存启动前、运行中、结束后及新进程的对象、有效访问、原文件、子进程、映射和包证据。
- [ ] 先跑 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider --test windows_input -- --nocapture`，再跑 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider -p aleph-slot-api`、`cargo @PTest`、`cargo @CTest private_workspace_`。确认 `windows_diagnostics` 和新测试实际被执行。遗漏时先写 `test_workspace_restore_included`，断言 `self.assertIn("private_workspace_restore_matrix", observed)`，补现有脚本后复跑。
- [ ] 按[任务书第 2 节](../prompts/2027-01-02-windows-sandbox-workspace-recovery.md)与[第 6 节原命令](../prompts/2026-12-30-windows-sandbox-diagnostics.md#6-可复跑起点与验收)复验。Metadata 与 Audit 使用同一轮元数据，重列特性、忽略与文档测试。条件满足后原样运行 `cargo test --locked --offline -j 4 --no-fail-fast`，按实际退出和中断逐项报告。
- [ ] 使用新安装冷启动 Desktop IPC 和配对 Gateway，分别核对 7 回合、桌面 TCP 零监听 8 次、动态审批、输出与写回时机。生命周期、崩溃、Python 及接线审计沿用原命令。不得以预热或单通道结果代替。
- [ ] 校对功能定位、沙箱及受影响的路由、架构、设置、Gateway 和插件文档。运行 `git diff --check`、变更文件格式、语法及链接检查，按路径提交 `docs(sandbox): 记录 Windows 私有工作区发布语义及验收`。独立整分支复审，按原输入复验，先校验脱敏归档与 SHA-256 再按归属清理。
- [ ] 当前阶段全部通过后，按本轮任务书第 3、4 节分别规划原版社区对端四组合、性能与规模。保留同机五对冷暖、倒序、两路并发及最终提交全量复验。不得将后续阶段记为本计划已通过。
