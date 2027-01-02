# Windows 沙箱工作区恢复实施计划

> **历史计划**　原地授权与撤回方案已停止。仅保留原验收条件、测试和实验记录。后续请按[私有工作区实施计划](2027-01-02-windows-sandbox-private-workspace.md)核对前置条件。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在正常退出和单进程被强制结束后，核验并恢复本次 Windows 沙箱引入的权限与空占位目录，保护原有文件、其他任务及外部变更。

**Architecture:** init 负责正常撤回，Provider 监督 init，Core 监督 Provider。先分别证明权限更新、对象归属、进程交接可行，再接入执行路径。只有经验证的存活参与方可以接手。

**Tech Stack:** Windows 11、NTFS、PowerShell 7、Rust 1.101.0、x64 MSVC、已有 windows-sys 0.61、Tokio 和 Python。

**Spec:** [已批准设计](../specs/2027-01-02-windows-sandbox-workspace-recovery-design.md) · [本轮任务书](../prompts/2027-01-02-windows-sandbox-workspace-recovery.md) · [上轮命令与验收](../prompts/2026-12-30-windows-sandbox-diagnostics.md#6-可复跑起点与验收)

## Global Constraints

- 在 `.worktrees/ws-recovery` 分支 `fix/windows-sandbox-workspace-recovery` 实施，基线 `349d34d1e8`，设计 `34f4b9a829`。只提交列明的路径，保留工作树。不合并、推送、部署或修改正式安装。
- 每次一名实施者，提交后独立规格审阅、质量审阅，主会话复查并用原输入重跑。每个步骤的红、绿、首因、用时、二进制摘要与取舍留在新树 `.superpowers/verification/2027-01-02-windows-sandbox-recovery/` 的独立子目录，不覆盖原始 22 项证据。
- 保持原生协议 5、Rust Core 权威、首写复核、审批计费、隔离、信任与默认超时。不得扩大权限、关闭保护、吞错、跳过失败用例或引入磁盘恢复记录。代码注释英文，文档中文。
- 非提升交互账户。每次用 `target/qa/` 新建私有带标记目录，核对属主、祖先、非重解析和受保护继承。TEMP、TMP、TMPDIR 指向本轮私有临时目录，工作树夹具另限本任务树 `.worktrees/` 下。`CARGO_TARGET_DIR` 为任务树 `target`，`RUST_MIN_STACK=33554432`。Cargo 使用 `--locked --offline`，定向 `-j 1`。每条命令保存输出和原始退出状态。
- 不修改其他构建、分页文件或祖先权限。大构建前核对独占窗口、提交内存和安全余量，48 GiB 是规划建议。受信短目录须有本轮授权。无资源时保留缺口，继续独立小范围实验。

## Review Focus

1. 根权限项数相同但自动继承标志改变，原状比较必须失败。任务 1、2。
2. 外部进程恰在末次读取后写入合法项，任何覆盖都算失败。任务 2。
3. 创建者先退出，另一个任务仍在使用占位，不能早删或接管替代对象。任务 3、6。
4. 已修改但上级未收到确认，重放不能误撤或二次删除。任务 4、6。
5. 允许受限令牌回退时发生交接失败，不能启动目标或报告成功。任务 5、7。

---

## 文件和职责

以下路径均相对新树。`P` 表示 `crates/aleph-sandbox-provider`，`I` 表示 `crates/aleph-sandbox-provider-ipc`，`W` 表示 `crates/aleph-sandbox-provider/src/sandbox/windows_init`，`D` 表示 `crates/aleph-sandbox-provider/src/sandbox/platforms/windows`。缩写只用于下文文件清单，不用于 shell 命令。

| 文件 | 职责 |
|---|---|
| `P/tests/process.rs`、`P/tests/process/workspace.rs`、`P/tests/windows_input.rs` | 复用真实目标、映射与输出信号，检查恢复前后对象及可见效果 |
| `I/src/lib.rs`、`I/Cargo.toml`、`I/src/windows_workspace/{mod,acl,objects,witness}.rs` | 仅 Windows 编译。共用对象身份、允许与拒绝增量、已验证的接手记录及内部交接。只补当前 windows-sys 所需特性 |
| `W/mod.rs`、`W/imp/mod.rs`、`W/imp/app_container.rs`、`W/policy.rs` | 沿用受保护对象分类、profile 身份与初始化，替换旧路径列表及宽泛撤权 |
| `D/driver.rs`、`D/job.rs`、`P/src/sandbox/platforms/common.rs`、`P/src/session.rs` | 入 Job 屏障、作业清空、收尾确认与返回结果 |
| `src/sandbox/provider/transport.rs`、`src/sandbox/provider/transport/windows.rs`、`P/src/main.rs` | 代次握手、Core 观察、Provider 断连和进程终止后的接手 |
| `qa/sandbox/windows_verify.py`、`qa/sandbox/windows_diagnostics.ps1` 及现有测试 | 仅在既有验证入口无法覆盖新增检查时补接线 |

每个任务只暂存该任务实际变动的文件。先执行 `git diff --check` 和变更文件格式检查，按清单执行 `git add -- <文件>`、`git diff --cached --check`、`git commit -m "<该任务提交名>" -- <相同文件>`。红测证据归档，不把预期失败伪装为通过，不将未闭合的试验路径接入生产。

### Task 1: 让现有进程测试捕获修前失败

**文件**　`P/tests/process.rs`、新增 `P/tests/process/workspace.rs`，复用 `P/tests/windows_input.rs` 的独立进程输入方式。

**接口**　由 `P/tests/process.rs` 用 `#[cfg(windows)] #[path = "process/workspace.rs"] mod workspace;` 引入，复用同一测试二进制中的私有辅助函数。消费 `windows_live_child_with_output_credit_withheld`、`live_app_container_mapping`、`mapping_exists`。测试辅助函数 `snapshot(root: &Path) -> io::Result<Snapshot>` 和 `compare(before: &Snapshot, after: &Snapshot) -> Vec<Difference>`。`Snapshot` 按相对路径保存卷与文件 ID、属主、组、DACL 存在性和保护及继承标志、原始有序 ACE、目录条目和文件摘要。对外仅输出脱敏差异。

- [ ] 先测试比较器 `workspace_detects_flag_only_change`、`workspace_detects_inherited_deny`，分别断言 `assert!(!compare(&before, &flag_only).is_empty())`、`assert!(!compare(&before, &child_deny).is_empty())`。缺比较器时确认编译错误位置。
- [ ] 实现只读快照与比较。遇到重解析点只记录链接自身，不遍历目标。用 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider --test process workspace_detects_` 验证两项通过。提交 `test(sandbox): 比较工作区对象身份和权限继承状态`。
- [ ] 增加 `workspace_restore_matrix`，复用正常、取消、父断连、超预算用例，空目录及已有 `.git/own` 各跑一次。正常样本用输入管道保持目标活动，强制退出用实际输出和进程句柄。开始前、运行中、退出后及新进程复查。先收全八份结果再 `assert!(failures.is_empty(), "{failures:?}")`。按每个目标令牌完整 SID 归属，单列没有证明的项。
- [ ] 运行 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider --test process workspace_restore_matrix -- --nocapture`，预期当前正常组发现拒绝项或标志差异，强制组发现允许项和空目录。该红测与任务 5、6 的修复一起交付。独立可复跑的红测副本先存本地归档，不向正式测试加入忽略标记。

### Task 2: 证明权限更新能保留外部写入

**文件**　`I/src/windows_workspace/{mod,acl}.rs`、`I/src/lib.rs`、`I/Cargo.toml`，测试在 `I/tests/windows_workspace.rs`。实验先放私有 QA 根，不改变生产分支执行路径。

**接口**　输入由当前对象读出的描述符和本次 SID。`AclDelta::between(before: &Descriptor, applied: &Descriptor, sid: &PackageSid) -> Result<AclDelta, RestoreError>`，`AclDelta::withdraw(&self, current: &Descriptor) -> Result<Descriptor, RestoreError>`。`Descriptor` 保留原始 ACE、控制标志及空 DACL 与无 DACL 的区别。`RestoreError` 区分身份变化、冲突、归属不明、系统调用与验证失败。

- [ ] 先写 `workspace_acl_concurrent_writer`，用父子管道同步，独立写者在最后一次读取后、实际写入前添加合法显式项，收到写入成功确认再放行。先复放旧方法，检查 `assert!(after.contains(&external))`，记录旧方法是否覆盖，并核实真实读写效果。另跑只改变继承标志和后代继承的对照。
- [ ] 写 `workspace_acl_exact_delta`，覆盖显式允许和拒绝、重复项、外部拒绝、同 SID 旧项、未知 ACE、继承和空 DACL。断言 `assert_eq!(delta.withdraw(&applied)?, before)`、`assert_eq!(delta.withdraw(&before)?, before)`，无法区分合并项时 `assert!(ambiguous.is_err())`。
- [ ] 先实现内存增量。按原始 ACE 和重数核对，未涉及项保持原序。不得将旧 DACL 整表写回，拒绝按 SID 清除所有项。运行 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider-ipc --test windows_workspace workspace_acl_exact_delta`，应全部通过。
- [ ] 单独验证系统提供的对象更新机制是否能保护最后读写窗口。以打开同一对象的第二进程实际完成权限写入为判据，分别检查普通共享方式、受限共享方式和原有已打开句柄。不把进程内互斥、文件共享标志或回读相同当成排他证明。以 `workspace_acl_concurrent_writer` 重放根和后代，要求合法变更完整且原有访问仍可用。
- [ ] **放行条件**。必须有可说明的系统语义及实测支持。若写入仍能丢失，保留失败，禁止接入该写法。继续任务 3、4 的独立实验，并按设计提交避免改写共享描述符或可验证排他的取舍，未获批准不得缩减对并发的承诺。审阅通过的独立增量和测试提交 `test(sandbox): 验证权限增量及外部并发写入`。

### Task 3: 证明占位目录的身份和最后使用者

**文件**　`I/src/windows_workspace/objects.rs`、`I/tests/windows_workspace.rs`、`W/policy.rs`。使用任务 2 的 `RestoreError`。

**接口**　`ObjectId { volume: u64, file: [u8; 16] }`，`VerifiedObject::open(root: &File, relative: &Path) -> Result<VerifiedObject, RestoreError>`，`StubLease::release(self) -> Result<Release, RestoreError>`。`Release` 区分原有对象、仍在使用、已删除及已完成。无法证实时返回错误。

- [ ] 写 `workspace_stub_preserves_existing`、`workspace_stub_replaced`。已有空目录、变非空、改名、目录替换和联接均检查 `assert!(sentinel_unchanged())`。仅本次新建、身份未变且仍空的目录可被删除。
- [ ] 执行 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider-ipc --test windows_workspace workspace_stub_` 确认旧的只按路径方案不能证明归属。
- [ ] 仅通过已核验根和目录对象定位，独占创建时取得实际对象身份，保持引用，删除时核对原父目录和同一对象，通过同一文件句柄请求空目录删除。缺少唯一使用者证明时 `assert!(result.is_err() && stub.exists())`，不启用跨进程删除。
- [ ] 重跑本组并复查外部哨兵。提交 `fix(sandbox): 绑定占位目录身份并仅删除已核验空目录`。

### Task 4: 最小实验验证现有进程接手

**文件**　`I/src/windows_workspace/witness.rs`、`I/src/windows_workspace/objects.rs`、`I/tests/windows_workspace.rs`、`D/job.rs`、`P/tests/process/workspace.rs`。仅测试进程验证后才在任务 5、6 接入正式启动。

**接口**　沿用 `ExecutionId`。`OperationKey` 包含执行编号、启动随机值和本次操作序号。`Witness::prepare(&mut self, intent: &Intent) -> Result<(), RestoreError>`、`Witness::applied(&mut self, key: &OperationKey, delta: &AclDelta) -> Result<(), RestoreError>`、`Witness::finish(&mut self, key: &OperationKey) -> Result<(), RestoreError>`。`Intent` 绑定根、对象引用、计划动作和原状态。以 `MAX_IN_FLIGHT_JOBS` 限在途任务，内部单条与每个执行未释放记录的总字节分别不超过 `MAX_PAYLOAD_BYTES`，每次执行仅可有一项待确认变更，沿用原执行期限。超限在下一次变更前停止并收尾，测试边界值及多一个字节的拒绝。

- [ ] 写 `workspace_witness_identity`、`workspace_witness_replay`。错代、同用户未核验进程、错对象、重复冲突、截断确认均 `assert!(accepted.is_err())`。相同记录重放 `assert_eq!(applied_count, 1)`。启动目标检查没有继承恢复通道、句柄或启动随机值。
- [ ] 写 `workspace_job_observer`，先以额外 Job 句柄对照，测试结束显式收尾。再在分配前关联独立完成端口，用已确认入组和活动数归零通知证明退出。关闭 Provider 后 `assert!(target_exited && empty_confirmed)`，丢失通知或错序时 `assert!(!recovery_attempted)`。Core 不额外持有 Job 句柄。
- [ ] 执行 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider-ipc --test windows_workspace workspace_witness_` 和 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider --test process workspace_job_observer`，保存缺失交接或退出证据的红测。
- [ ] 实现仅本机、核验双方进程与创建时间的私有通道。上级核对原执行和策略范围，持有受限对象引用。取消和超时结束等待，持 DACL 锁时禁止等待跨进程答复。覆盖意图后、修改后确认前、确认后以及正常完成时丢失回执。仅凭 EOF 不接管。
- [ ] 在 `I/tests/windows_workspace.rs` 写 `workspace_stub_shared`，以两个独立进程按两种顺序离开，先断言 `assert!(stub.exists())`，最后一个离开后断言 `assert!(!stub.exists())`。并行不同根验证互不等待。模拟创建者在移交确认前退出，断言 `assert!(result.is_err() && stub.exists())`。
- [ ] 在 `I/src/windows_workspace/objects.rs` 增加 `StubLease::transfer(&mut self, peer: &mut Witness) -> Result<(), RestoreError>`。仅通过已核验连接交接原始创建证据和对象引用，并由接收方复查。共享内存只提示可能的参与者。运行 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider-ipc --test windows_workspace workspace_stub_`，确认所有退出顺序、并发和证据缺失均符合预期。
- [ ] 原输入复测，逐个核对进程结束、句柄不延长存活、证据不足时未操作文件。提交 `test(sandbox): 验证进程间恢复交接与作业退出观察`。通道或 Job 证据不可靠时不接入正式运行。

### Task 5: 恢复正常退出和部分失败

**文件**　`W/mod.rs`、`W/imp/mod.rs`、`W/imp/app_container.rs`、`D/driver.rs`、`P/tests/windows_input.rs`、`P/tests/process/workspace.rs`。前置为任务 2 至 4 对应放行条件已满足。

**接口**　`WorkspaceGrant::restore(&mut self) -> Result<(), RestoreError>` 消费已确认记录。`AppContainerProfile::grant_workspace` 返回 `Result<(), LaunchError>`，增加明确的不可回退工作区错误。保留既有 `InitProfile` 映射身份验证。

- [ ] 写 `workspace_partial_failure`、`workspace_no_unsafe_fallback`。依次在根授权、元数据保护、拒读保护、启动及清理阶段注入受控失败。断言 `assert!(!target_started)`、`assert_eq!(reported.primary, original_error)`，清理错误单列。真正未进入 AppContainer 且原策略允许的回退另断言 `assert_eq!(workspace_changes, 0)`。
- [ ] 先运行 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider --test process workspace_`，核实失败位于预期条件。
- [ ] 建立 Job 接管屏障，首次变更前等待上级确认。互斥量获取失败不得继续写入，异常释放后重新核验。正常收尾仅在 Provider 确认只剩 init 且不会再启动目标后放行，否则交给 Provider。逆序撤回已确认项，移除被替代的仅路径列表和宽泛撤权逻辑，析构只做可重复的兜底。
- [ ] 重跑 `windows_input`、正常组、非零、超时、部分失败、合法回退，核对有效访问、原始标志、文件落点和拒绝零副作用。提交 `fix(sandbox): 恢复正常退出和部分初始化的工作区状态`。

### Task 6: 接入 Provider 和 Core 补偿

**文件**　`P/src/main.rs`、`P/src/session.rs`、`D/driver.rs`、`D/job.rs`、`P/src/sandbox/platforms/common.rs`、`src/sandbox/provider/transport.rs`、新增 `src/sandbox/provider/transport/windows.rs`、`P/tests/process.rs`、`P/tests/process/workspace.rs`。

**接口**　复用任务 4 的 `Witness`，`recover_confirmed_exit(&mut self, id: ExecutionId) -> Result<(), RestoreError>` 仅消费已确认退出的本代记录。原有 `handshake`、`cleanup_confirmed`、`reap` 和 `ShellLifecycle` 保留各自职责。

- [ ] 写 `workspace_takeover`、`workspace_handshake_pairing`。分别结束 init、Core、Provider，覆盖启动前后、执行中及收尾确认丢失。验证 `assert!(mapping_gone && job_empty && workspace_restored)`。所有见证者丢失独立报告未恢复。新旧两个混装方向均验证涉及工作区修改时 `assert!(!target_started && !workspace_changed)`。
- [ ] 运行任务 1 的八组矩阵和 `cargo test --locked --offline -j 1 -p aleph-sandbox-provider --test process workspace_takeover` 确认强制终止红测。Core 组合以资源允许时 `cargo test --locked --offline -j 1 -p alephcore --lib -- sandbox::provider` 实跑。
- [ ] 按代次完成握手，按执行编号登记作用域。Core 断连走现有 Provider 终止路径。Provider 退出后 Core 核实原进程与作业结束再接手。扣除已正常恢复的项，仍有任务使用时保留占位并传递责任。进程已回收但权限恢复失败时禁止把整个清理报告为成功。
- [ ] 重跑八组和补充场景，验证空目录数量、根与后代、其他任务可用性、并发退出两种顺序、超预算全部作业、重复清理和首因。确认公共协议仍为 5。提交 `fix(sandbox): 在上级进程确认退出后接手工作区恢复`。

### Task 7: 第一阶段验收与后续独立阶段

**文件**　`qa/sandbox/windows_verify.py`、`qa/sandbox/windows_diagnostics.ps1`、`qa/sandbox/test_windows_qa_profiles.py`、`docs/reference/SANDBOX.md`、`docs/reference/FEATURE_LOCATOR.md` 及实际受影响的参考文档。

- [ ] 检查现有 `process`、`Input`、`Providers` 入口是否自动包含新测试。若遗漏，先写 `test_workspace_restore_included`，断言 `self.assertIn('workspace_restore_matrix', observed)`，用真实测试清单验证遗漏后补接线。无需新入口时直接保存覆盖证明。
- [ ] 先跑原始 `windows_input`，再跑 Provider、IPC、Slot API、`windows_diagnostics` 和 `process`。使用新归档根跑 Metadata 与 Audit，Audit 指向本次 `run/metadata.json`。按任务书逐项保存原始结果和首败。
- [ ] 资源与授权满足后依次执行任务书第 2 节全部 Rust、Python、默认双通道、生命周期及崩溃验收。更新默认目标、忽略、特性与文档测试清单。原样运行 `cargo test --locked --offline -j 4 --no-fail-fast`，中断单列。首轮策略不预热，核对每端 7 回合和 8 次桌面 TCP 零监听采样。
- [ ] 第二阶段可用结果齐备后，以第 3 节真实原版与对照四组合为独立阶段，保留所有者和导入拒绝检查。第 4 节性能优化另立阶段，先用未改基线及相同安装完成无外部干扰的五对冷暖、倒序和二路并发采样。每阶段按实测根因细化独立修复计划，不预设合规构建或提速结论。两阶段均须独立提交复验。
- [ ] 校对路由、架构、设置、沙箱、插件和 Gateway 的路径、符号、协议、失败恢复与命令，逐项检查相对链接。提交 `docs(sandbox): 更新工作区恢复定位与 Windows 验收步骤`。最终提交完整重验、整分支独立审阅，按归属清理前先复核 SHA-256 清单。新进程复查映射、包、工作区和用户配置，逐项交付未达条件。
