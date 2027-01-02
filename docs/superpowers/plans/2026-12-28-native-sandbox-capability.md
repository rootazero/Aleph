# Native Sandbox Capability Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让原生 Sandbox 以真实运行时资源接入统一目录，收敛预检与命令准备逻辑，为工具提供可识别的失败原因。

**Architecture:** `SandboxProvider` 持有执行权威，`OwnedResource` 绑定同一注册及实时来源。`WorkspaceSandbox` 保留命令准备与审批，Provider 独立验证并调用各系统的原生隔离能力。

**Tech Stack:** Rust、Tokio、Serde、Zahir、Python 3、macOS Seatbelt、Linux bubblewrap/seccomp/Landlock、Windows AppContainer 与 Job Object。

**Spec:** [原生方案](../specs/2026-12-28-native-sandbox-capability-design.md)。[社区 API](../specs/2026-12-28-community-sandbox-api-design.md) 增补已批准，原生功能不依赖社区包。任务 5a–5d 依次实施增补，任务 6 统一验收。

## Global Constraints

- 在 `.worktrees/sandbox-20261228/` 的 `refactor/sandbox-20261228` 分支执行。基线 `5761f947c0`。锁定依赖，所有构建和临时输出在本工作树 `target/`，保留证据放 `.superpowers/verification/`。代码注释英文、文档中文。
- 内置和默认只能使用系统原生后端。保留协议 5、`aleph/resources/sandbox`、`sandbox:native`、`sandbox.enabled`、Runtime owner 与 lifetime、ProviderLifecycle、Bridge、真实句柄及 schema 版本 1。保留原有可见性、授权、审计、代理、取消、超时、回收与更新顺序。禁止按失败自动换后端或升级权限。
- 先用同一输入记录缺陷或行为差异，再改代码并复验。每步只提交当步列出的实际改动，检查 `git diff --cached --check`。不得借迁移删除测试、历史记录或兼容入口。以下断言中的变量由相邻测试的 fixture 提供。

## Review Focus

1. 冷态和禁用状态可描述，但状态读取不能启动程序或颁发可执行租约（任务 2）。
2. 描述采样期间同 ID 来源被替换，旧状态不能挂在新注册上（任务 2）。
3. Linux 两端共享规则，执行时仍重查本地条件，任一专属检查失败均拒绝（任务 3）。
4. 审批等待中取消或配置换代，旧请求不得生效，资源按原语义释放（任务 4）。
5. 普通命令的 stderr 恰好含相同文本，不能产生可信的沙箱错误分类（任务 5）。

---

## 文件分工与实施顺序

### Task 1　建立可复跑的测量入口

**文件**　新增 `qa/sandbox/bench_receipts.py`、`qa/sandbox/test_bench_receipts.py`，复用 `crates/aleph-sandbox-provider/tests/process.rs` 的 release 测量以及 `qa/sandbox/bench_live_tail.py`。输入为每轮 `receipt,pair,sequence,allowed,staged,grant,total` 纳秒记录，输出为分组后的 JSON。

- [ ] 写 `test_nearest_rank_and_invalid_samples`，断言 `percentile(list(range(1, 21)), 95) == 19`、`statistics.median([1, 2]) == 1.5`。`test_incomplete_or_duplicate_pair` 对空输入、重复序号、缺失配对、负耗时或阶段之和超过总耗时断言 `self.assertRaises(ValueError)`。
- [ ] 运行 `python3 -m unittest discover -s qa/sandbox -p test_bench_receipts.py`，确认缺少目标模块时失败。
- [ ] 实现 `percentile(values: list[int], p: int) -> int` 与 `summarize(logs: list[Path]) -> dict`。每轮验证 35 对、每对一次放行一次拒绝，忽略非记录日志，合并原始样本。分别输出样本量、准备加握手、授权后回执与总耗时 P50/P95 毫秒，保留每轮结果。参数为按顺序传入的日志路径。
- [ ] 测试通过后，采用无图谱负载的可比窗口，从当前未改产品代码的提交采集基线。设 `QA="$PWD/target/qa/native-sandbox"`，`mkdir -p "$QA/base" "$QA/new"`，下列命令先取 `arm=base`，任务 6 改为 `arm=new`。保留 CPU、OS、Rust 版本、提交版本及每轮原始记录。

```bash
set -e
arm=base
for i in 1 2 3; do
  cargo test --locked --release -p aleph-sandbox-provider --test process shell_channel_measure_spawn_receipts -- --exact --ignored --nocapture >"$QA/$arm/$i.log" 2>&1
done
python3 qa/sandbox/bench_receipts.py "$QA/$arm/"*.log >"$QA/$arm/receipts.json"
cargo test --locked -p alephcore --lib mounted_contention -- --ignored --nocapture >"$QA/$arm/discovery.log" 2>&1
```

- [ ] 确认两组各 105 条、挂载测量确有执行。按路径提交 `test(sandbox): 脚本化原生执行回执基线`。

### Task 2　真实句柄与受管资源目录

**文件**　`src/capability/{owned_resource,provider_registry,zahir_facade,projection_host}.rs`、`src/sandbox/provider/mod.rs`、`src/gateway/handlers/capabilities.rs` 及其 `resource_probe/discovery/mounted.rs`、`src/capability/settings.rs`、`src/config/patcher.rs`。复用既有 `ProviderRegistration`、`OwnedDelta` 与 `SandboxProvider::status()`。

- [ ] 先用 `sandbox_capability_reads_are_passive` 固定基线的描述符、schema 字节指纹、顺序、过滤和诊断快照。新增 `sandbox_owned_binding_is_passive`，断言 `assert_eq!(owned.len(), 1)`、`assert!(entry.provider.same_instance(owner.handle()))`、`assert_eq!(owner.status().generation, before.generation)`、`assert!(cold_lease.is_err())`。分别覆盖禁用、运维、成员和空来源。
- [ ] `cargo test --locked -p alephcore --lib sandbox_owned_binding_is_passive` 应因当前受管目录没有这一项而失败。
- [ ] 新增 `ResourceOrder::Sandbox` 于 `Network` 前，`ResourceSource::Sandbox(Arc<SandboxProvider>)` 保留真实来源。新增 `OwnedResource::sandbox(owner: Arc<SandboxProvider>) -> Self`，从 `owner.registration()` 取得真实 ID 和句柄，核对 `same_instance`，按原描述符保留指纹，受众 `Operator`。借用 `ResourceSource` 匹配，兼容原有 Static、Status 和 Channel 分支。
- [ ] 由现有 `mount_sandbox` 通过 `replace_owned_resources` 一次绑定。`ProjectionHost` 在最后一次等待后按授权取行，释放目录锁后调用 `status()`，用原令牌再次核实有效性与来源同一性，再将当前读数转为已有 `ResourceSource::Status`。`diagnostic_status` 通过同一绑定读取类型化状态。删专用 OnceLock、描述特判、手工双注册及 Gateway 独立拼装，Browser 保持原位。保留 `resolve_provider_entry` 对真实代际的校验，不缓存启动时的代际。
- [ ] 新增 `sandbox_replaced_during_projection`，用同步屏障在读取期间更换同 ID 来源，断言 `assert!(!published_old_status)`、`assert!(facade.validate_lease(&old_lease).is_err())`（沿现有 Zahir 租约校验入口）。`sandbox_catalog_publication_count` 断言 `assert_eq!(notifications, 1)`、`assert_eq!(revision_after_reads, published_revision)`。重复注册失败不得改变原绑定。复查禁用、重启、旧代完成、关闭、成员可见性、失败后保留配置和两个游标来源。
- [ ] 分别运行 `cargo test --locked -p alephcore --lib` 加过滤词 `sandbox`、`capability::zahir_facade`、`gateway::handlers::capabilities::`、`capability_settings`，再执行 `cargo test --locked -p alephcore --example zahir_projection_probe` 和 `python3 scripts/capability_wiring_audit.py`。确认测试非空、无失败、审计无新增断线。按路径提交 `refactor(capability): 以真实生命周期发布 Sandbox 资源`。

### Task 3　共享 Linux 模式判断

**文件**　`crates/aleph-sandbox-provider-ipc/src/linux_preflight.rs`、`src/sandbox/provider/mod.rs`、`crates/aleph-sandbox-provider/src/sandbox/platforms/linux/bwrap.rs` 与 `bwrap/jsonl.rs`。

- [ ] 新增 `mode_requirements_matrix`，以当前两端的可用配置为对照，断言 `assert!(valid.git_configured())`、`assert!(!zero_quota.jsonl_configured())`、`assert!(!zero_pids.jsonl_configured())`、`assert!(!denied_globs.git_configured())`。分别关闭每个必要选项，验证一个模式专有条件不影响另一个模式。用既有宿主测试覆盖 Provider 初始化文件不可用、Core 安装件不可用和受保护路径不符。
- [ ] 在 Linux 运行 `cargo test --locked -p aleph-sandbox-provider-ipc mode_requirements_matrix`，先确认共享类型缺失。其他系统不能用零条测试代替。
- [ ] 实现 `ModeRequirements` 仅持有原配置值和 `deny_read_globs` 是否为空，提供 `git_configured(&self) -> bool`、`jsonl_configured(&self) -> bool`、`git_available(&self) -> bool`、`jsonl_available(&self) -> bool`。前两项为纯配置判断，后两项短路后实时调用已有宿主检查。两端各自构造参数，保持固定程序常量唯一。保留各自的安装件解析、工作区检查、`open_jsonl_sandbox_init()` 和派发时复核，删除冗余判断。
- [ ] Linux 运行 `cargo test --locked -p aleph-sandbox-provider-ipc -p aleph-sandbox-provider` 及 `cargo test --locked -p alephcore --lib fixed_jsonl`。确认前后同一输入结果一致并记录实际运行条数。按路径提交 `refactor(sandbox): 共享 Linux 执行模式前置条件`。

### Task 4　整理准备与审批顺序

**文件**　`src/sandbox/workspace/mod.rs`、`src/sandbox/workspace/approval.rs`，新增 `src/sandbox/workspace/prepare.rs`。保留 `prepare_command(&self, cmd: SandboxCommand, startup_deadline: Option<tokio::time::Instant>, admission: Admission<'_>) -> Result<PreparedCommand, SandboxError>`。

- [ ] 用现有测试驱动记录普通、固定 Git、固定 JSONL、受管四条路径。新增 `prepare_preserves_stage_order`，断言 `assert_eq!(events, ["before", "approval", "prepare_execution", "run"])`，延后确认的 Git 在正式确认前不得进入 `run`。新增 `prepare_cancellation_releases_guards`，断言 `assert_eq!(dispatch_count, 0)` 和 `assert_eq!(live_guards, 0)`。分别覆盖空工作区、隐式目录、审批中换代和截止时间已过。
- [ ] `cargo test --locked -p alephcore --lib sandbox::workspace` 记录重构前行为。若有差异，先确定可复现根因，保留相同断言复验。纯提取要求旧行为测试先通过。
- [ ] 在 `approval.rs` 提取 `WorkspaceSandbox::approve_elevation(&self, cmd: &SandboxCommand, ws: &SessionWorkspace) -> Result<(), SandboxError>`，原样保留基线、拒绝记录、审批落账、会话缓存与取消守卫。`prepare.rs` 负责工作区和派发准备，现有 `DispatchPaths::revalidate` 继续在等待完成后与最终派发时调用。用 `prepare_environment(&self, cmd: &mut SandboxCommand, managed: bool) -> Result<Option<ActiveProxy>, SandboxError>` 封装代理、DNS 和受管规则。原入口只编排步骤和所有权转移，保留截止时间起点、收尾钩子与特殊 Git 确认。删除旧实现与不再必要的复杂度豁免。
- [ ] 复跑该套件与 `cargo test --locked -p alephcore --lib sandbox::provider`，核对成功、拒绝、审批取消、代理释放、工作区、超时与跨代用例。按路径提交 `refactor(sandbox): 分离工作区准备、审批与派发`。

### Task 5　按类型保留失败类别

**文件**　`src/builtin_tools/{code_exec,bash_exec,process_registry}.rs`。复用 `sandbox_result_to_output(result: Result<SandboxOutput, SandboxError>, language: String, timeout_secs: u64) -> CodeExecOutput` 和 `merge_advisory`。

- [ ] 新增 `sandbox_advisory_only_for_typed_failures`，断言 `assert!(backend.advisory.unwrap().starts_with("sandbox.backend_unavailable"))`、`assert!(policy.advisory.unwrap().starts_with("sandbox.unsupported_policy"))`。对相同文本的非零退出、普通错误、拒绝和超时断言 `assert!(!has_trusted_code)`，仍保留原退出码、部分输出、截断量和 stderr。
- [ ] 执行 `cargo test --locked -p alephcore --lib sandbox_advisory_only_for_typed_failures`，预期原通用错误没有分类。
- [ ] 在共用映射内实现 `sandbox_error_advisory(error: &SandboxError) -> Option<String>`，只对两个变体返回固定标识与说明，无路径、命令或凭据。按原语义合并重复提示。`src/builtin_tools/bash_exec.rs` 写自动化日志失败时调用同一 `merge_advisory`，保留原提示在前。新增 `automation_log_error_preserves_sandbox_advisory`，同时验证 `assert!(note.contains("sandbox.backend_unavailable"))` 和 `assert!(note.contains("Automation log write failed"))`。新增 `sandbox_advisory_survives_poll` 验证 `assert_eq!(advisory.matches(code).count(), 1)`，历史缺失数据不补猜类别。
- [ ] 分别用 `cargo test --locked -p alephcore --lib` 运行 `code_exec`、`bash_exec`、`process_registry`，通过后按路径提交 `feat(sandbox): 为工具保留后端与策略错误分类`。

### Task 5a　公开本机适配器协议与一致性样例

**文件**　`crates/aleph-slot-api/src/{lib,sandbox}.rs`、该 crate 下的 examples 和 tests、`qa/sandbox/`。本计划 5a–5d 均受[已批准的增补设计](../specs/2026-12-28-community-sandbox-api-design.md)全文约束。

- [ ] 在 `aleph-slot-api` 为清单、握手、执行、取消、两路输出和终态各写固定 JSON 往返测试，先确认缺失。按增补设计定义独立的 `aleph.sandbox.v1` 严格线类型和常量。固定显式标签、字段、单位和版本。拒绝未知字段、错误版本、保留 ID、非法入口、空或重复能力。对照 Core 实际策略与 `SandboxCommand` 的限制设计字段，保持私有 IPC 独立。
- [ ] 增加可单独构建的本机参考进程和静态清单。只响应确定的测试向量，绝不执行收到的命令。通过管道测试成功、拒绝、取消、EOF、错误身份和超限。每帧最多 1 MiB，每个输出块解码后最多 64 KiB。
- [ ] 执行 `cargo test --locked -p aleph-slot-api --all-targets` 和样例进程一致性测试。记录样例调用方法并提交。

### Task 5b　来源快照、工作区授权与插件生命周期

**文件**　`src/sandbox/community/`、`src/sandbox/mod.rs`、`src/extension/` 的清单与原生包安装、更新、禁用和卸载路径及其测试。

- [ ] 先在临时目录测试直接登记、插件声明 `sandbox_adapter`、同名冲突、摘要变化、过期修订、目录身份变化、重叠根和跨重启撤销。确认只靠登记不能执行。沿用 Core 受信用户状态和现有安全快照与原子写入模式。实现增补设计“真实权限与选择”和“操作员如何接入”的 Core 操作，插件与直接登记共用状态机。
- [ ] 快照绑定来源、代次、清单、可执行文件与全部包内容，拒绝链接逃逸、脚本、不可确认的依赖和不安全入口。检查内容顺序、修改时间不敏感、失败保留旧记录。以可信工作区身份选择，保留不可用绑定，显式 reset 才恢复原生。为派发提供重查和撤销通知，支持在途任务、清理未确认的持久化阻塞、显式核实与审计。安装与查询无启动副作用。
- [ ] 执行 `cargo test --locked -p alephcore --lib sandbox::community` 及受影响的插件套件，复验原有插件带与不带声明的行为，提交。

### Task 5c　受限派发与适配器进程回收

**文件**　`src/sandbox/community/`、相关进程测试和 `qa/sandbox/`。复用 5a 的类型、5b 的授权及撤销状态。

- [ ] 以独立样例进程先测正常返回、拒绝、错误 ID、帧乱序、重复终态、超长无换行、输出截断、提前断线和取消超时。实现增补设计“公开接口与生命周期”全过程。以已核实快照启动，清理环境和无关句柄，限制工作目录、数据范围和传输，禁止无损表达不了的请求。执行前复验，握手计入时限，不能重试。
- [ ] 对调用丢弃、停用、卸载、超时和关闭走同一有界清理流程，回收本机进程，清理未确认时阻塞来源并记录。对显式策略特性逐项验证，不能推断隔离事实。执行 `cargo test --locked -p alephcore --lib sandbox::community` 及真实子进程测试，核查撤销、无残余进程、阻塞和恢复，提交。

### Task 5w　补齐 Windows 社区适配器的受限启动与回收

**文件**　`src/sandbox/community/` 的平台启动、管道、进程管理和相关测试，必要时更新根清单中的 Windows API 特性。只处理 5c 的 Windows 实现。

- [ ] 先添加 Windows 专用行为测试，验证仅继承指定的三个标准句柄、环境和工作目录受控，能完成真实握手和正常输出，拒绝启动时无遗留进程。沿用已有 Windows API 依赖，显式指定句柄继承列表，并以 Job 管理本机进程生命周期，启动失败时回收。保持原生 Provider 独立。
- [ ] 保留首次写入与最终验权共用锁、阻塞时不派发、锁外续写和有界回收。验证取消、超时、清理未确认，所有失败均禁止自动换后端或重放。重跑本机社区套件。Windows 无实机时至少对实际启动模块及其测试交叉编译检查，记录检查范围和未实测项，提交。

### Task 5r　把工作区绑定接入实际派发

**文件**　`src/{sandbox,builtin_tools,gateway}/`、必要的 Core 调用方与对应测试。

- [ ] 先对无绑定、显式选择、子目录、不可用绑定、禁用、权限变化和模式边界写失败测试。在共享入口按可信工作区及明确调用资格裁决，保留检查、审批、限额、清理和换代校验。只允许普通前台 Bash 和 Code Exec，拒绝其他所有模式与不支持的策略。不可切回原生或宿主，未接入宿主也要拦截不可用绑定。默认路径不启动外部程序，保持未选择工作区的原生行为。
- [ ] 经真实工具与 5c 进程验证成功、拒绝、撤销和取消，输出回执和诊断区分第三方报告与原生证据。核对注册表读写、执行与审批等待间的并发变化。运行受影响的 Core、工具、工作区及社区测试，提交。

### Task 5i　测量并限制持锁读写审计历史的成本

**文件**　`src/sandbox/community/` 的状态存储、回归测试与测量入口。只优化实测热点，保留权限和审计事实。

- [ ] 先加可重跑的测量，使用真实注册表路径和隔离数据。在相同条件下分别测空历史、百次和数千次请求对应的记录量，重复记录取锁读取、原子保存、绑定查询的耗时及文件大小。读回核对实际事件和顺序。检查每次执行两次记录以及被动查询与无绑定路径的成本。保留前后相同命令和原始数据。
- [ ] 复用现有持久化与锁。对证实的逐字节读取和零散写入使用缓冲。若历史增长仍明显，按现有项目实践将完整历史移出执行热路径，保留所有事件与既有状态兼容。确保失败和重试不会丢失、重复或伪造已提交的审计，也不使选择和撤权失去原子性。区分显式要求完整历史与普通被动查询。避免引入额外后台任务、数据库和依赖。
- [ ] 先写出能复现问题的测试，再验证历史跨边界、重复打开、并发、失败恢复、撤权和失联。重跑社区套件及相同测量。只报告可重复测量的局部效果，列明未改善项，提交。

### Task 5p　将社区来源发布到受管目录

**文件**　`src/{capability,sandbox,gateway}/`、必要的服务装配和对应测试。

- [ ] 先测空目录、被动查询、来源新增、切换、撤销、插件停用、重新安装、失联与旧租约。发布仅运维可见、有真实句柄的 `aleph/resources/sandbox.<id>`，状态查询被动，撤销和更换来源使旧租约失效，原生设置与默认路径语义不变。复用任务 2 的受管目录路径，保留单一状态权威，不暴露敏感路径或用户数据给普通调用者。
- [ ] 验证 Core 从外部登记的持久状态与插件安装两种渠道获取最新变化，覆盖并发与重复查询，检查原生与第三方状态区分、目录一致性和设置兼容。运行受影响的 Capability、社区、服务测试与接线审计，提交。

### Task 5d　接入本机运维并实测两条通道

**文件**　`interfaces/cli/`、`src/bin/aleph-server/`、本机管理接口、相应测试和 `qa/sandbox/`。

- [ ] 先测旧命令兼容、合法与非法管理请求。接入增补设计列出的全部 `aleph sandbox` 命令和本机运维授权，禁止项目、远程和 Agent 端写选择。CLI 不直接写授权文件，沿用 5b 的预览、摘要和修订校验。保留已有诊断和原生命令。
- [ ] 运行受影响的 Core、CLI、服务、Capability、工具及接线审计，新增可重跑的隔离验收脚本，用直接登记和插件包分别实际验证授权前后、取消、撤销、重启和显式恢复，两条通道都验证执行及权限。提交。

### Task 6a　定位并消除挂载目录的性能回退

**文件**　聚焦 `src/capability/{projection_host,zahir_facade,provider_registry,owned_resource}.rs`、`src/sandbox/community/catalog.rs` 及对应测试，按实测原因缩小范围。

- [ ] 先复核控制器归档的同机数据。在原生、无社区绑定的 1,004 行目录上，5 组和新一轮 13 组交替对比均变慢。以 13 组为例，dense/describe P50 从 3.939 ms 上升到 4.424 ms，during_write/describe 从 9.440 ms 上升到 9.911 ms，稀疏目录持平。复用原有基准和测试二进制，分解采样，找出稳定增加的具体成本。
- [ ] 先用测试覆盖要改变的行为边界。优先消除重复扫描、分配与不必要的锁内工作。不得缓存授权、跳过实时状态校验、增加另一份注册表、削弱排序、可见性、代际、撤权、失效或退出保证。避免无关重构。
- [ ] 复跑相同规模与参数，交替对比至少 13 组，复核延迟、吞吐和观测版本。无稳定收益的实验撤回。复跑相关 Rust 目录、沙箱、社区、投影和接线审计，提交有效改动，记录未解决的回退并归档证据。

### Task 6b　排查社区发布包间歇失败

**文件**　`qa/sandbox/community_live.py`、`qa/sandbox/test_reference_adapter.py` 及直接相关的测试和夹具。若确认产品问题，先以最小复现定位再单独修复。

- [ ] 核对发布版四组社区验收中的非 JSON 结果和交互管理请求超时。采集可归因的本地模型、受控请求及运行状态，确认触发条件，补回归并复测。不能用放宽断言、盲目重试或跳过失败掩盖问题。
- [ ] 解决一致性样例使用 select.select 等待子进程管道在 Windows 不兼容的问题，保持超时和输出校验。复查可执行文件名的平台约定。
- [ ] 运行相关自动化测试和 macOS 双通道发布实包，连续至少五轮、每轮四组，逐条核验管理拒绝、适配器、取消、恢复与清理。记录仍未解释的失败，不把单次通过当作修复。

### Task 6c　消除社区执行编号与内容保护规则的误碰

**文件**　`src/sandbox/community/dispatch.rs`、社区或工作区回归测试和相应验收夹具。

- [ ] 使用实测执行编号和真实结果保护路径重现误判，确认导致回执丢失的是 Core 生成的执行编号。只调整本机生成的随机关联编号，保留 UUID v4 表示、精确的请求与审计对应和原始第三方内容保护。不得修改隐私规则，不得忽略受保护内容，不得重试执行。
- [ ] 增加可重复的编号生成及受保护输出反例。修复 6b 余下的共享夹具随机标识、测试命名和管道读取线程退出问题，保留严格断言。
- [ ] 定向 Rust、Python 回归，验证真实执行与日志一致，独立复审。控制器重新构建并运行发布包。

### Task 6　原生验收与文档同步

**文件**　更新 `docs/reference/{FEATURE_LOCATOR,SANDBOX,ARCHITECTURE,CAPABILITY_SETTINGS,SUBSYSTEM_ROUTING}.md`。验收资料与代码分开归档。使用任务 1 的 `summarize` 结果和仓库发行流程生成的隔离安装件，`SERVER` 指向已配套安装 Provider 的测试 `aleph-server`，不得改动用户正式安装。

- [ ] 在相同平台、参数和负载下复跑任务 1 的 `new` 组。执行 `python3 qa/sandbox/bench_live_tail.py 5761f947c0 HEAD --shell`。逐项对比冷启动、短请求、目录争用与大输出；仅对稳定重复出现的热点调整代码，每个调整单独加测试和复测，收益不足则撤回该项。按相同目录统计生产、测试与文档净变化，注明未达到的目标。
- [ ] 每个可用平台运行 `python3 qa/sandbox/release_lifecycle.py --server "$SERVER" --native --receipt "$QA/new/native.json"` 及 `python3 qa/sandbox/gateway_execution.py --server "$SERVER" --work-root "$QA/new/exec" --receipt "$QA/new/gateway.json"`。核对 macOS Seatbelt、Linux 模式矩阵和 Windows 令牌与 Job 证据的实际边界，记录失败、缺失和不适用。
- [ ] 运行 `python3 qa/sandbox/shell_interaction.py policy --binary "$SERVER" --out "$QA/new/policy"`，验证 Desktop IPC 和 Gateway 两端。以 `python3 qa/sandbox/gateway_startup.py --baseline "$BASE_SERVER" --candidate "$SERVER" --work-root "$QA/new/startup" --receipt "$QA/new/startup.json" --samples 5` 交替测量两份隔离安装。该脚本只对候选执行冷态断言；将 `BASE_SERVER` 单独作为 `--candidate`、另用独立目录与回执复验基线状态。检查冷态查询、目录、设置、首跑复用、取消、部分输出和退出结果，缺失某端时单列。
- [ ] 复跑 5d 的直接登记与插件真实进程验收，记录平台、数据可见性、拒绝与回收结果。补齐 `PLUGIN_SYSTEM.md`、Capability 契约、公开协议字段与版本策略、清单及一致性接入步骤。有可用且已获准的第三方环境时用一次性工作区验证，分列未运行的后端。
- [ ] 更新五份文档中的当前入口、状态、限制、验证命令及目录锁描述；对新增相对链接断言 `assert (document.parent / target).is_file()`，用 `rg` 复核实际符号，保留已标注的历史路径。重新运行接线审计、相关 Rust 测试和 `git diff --check 5761f947c0`。按路径提交 `docs(sandbox): 校对原生执行链与 Capability 验收入口`，交付逐平台结果与残留差距。
