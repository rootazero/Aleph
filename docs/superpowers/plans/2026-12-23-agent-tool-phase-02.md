# Aleph 工具体系第二期实施计划 · 单个 PR 检查委托

> **执行代理**须使用 `superpowers:subagent-driven-development`，逐项跟踪 `- [ ]`。用户已选择逐任务独立实施与复审。

**目标**　本人授权后，Aleph 在指定期限和额度内跟随一个 PR 的最新提交，首次读到指定步骤失败时向本地接收端尝试提醒一次。普通等待期模型请求总数为零。

**架构**　Rust Core 在现有任务库保存独立委托，按控制版本和尝试 ID 裁决读、发、停止与恢复。管理入口和受限工具通过同一 Capability 调用 Core。共享 Panel 展示 Core 投影，隔离环境使用真实 Gateway、同版 MCP Provider、脚本模型和本地接收进程。

**技术栈**　Rust、Tokio、rusqlite、fs2、serde、schemars、NSH TSX、Python 3.11+、`websockets>=15,<17`、Bubblewrap。

**规格**　[用户已批准的第二期设计](../specs/2026-12-23-agent-tool-phase-02-design.md)，提交 `9b7868696808b4b261d98b62316e000b31eb84fe`。基点 `2963171fd67b0b6bc87915aebe38dbbd287dd695`。

## 全局约束

- 只在 `.worktrees/agent-tool-phase-02` 的 `feat/agent-tool-phase-02` 工作。计划内路径相对此工作树。文档中文，代码注释英文。保留一期行为、既有 Git 历史和 MCP 门禁。
- 仅测试构建 `pr-delegation-qa` 加受信隔离清单可开放。禁止真实业务、真实通知、自动新建目标、外部写入、生产订阅和第三至六期实现。不得合并、推送、部署或清理工作树。
- 每次执行先读规格、本任务和依赖任务的接口。每项由新实施者完成，再由不同的审查者核对规格和代码质量。可复现问题先补失败用例，修正后独立复审。完成一项才进入下一项。通过后更新复选框并记录提交与证据。
- 测试先红后绿。以下测试片段给出须实现的断言，夹具构造与同模块测试放在一起。每次保存失败原因、命令、退出码、耗时和日志。提交前检查 `git diff --check`、暂存路径和无关变动，只提交该项文件。删除被取代的实验路径，不提交 `target/`、图谱或原始流量。
- 用[一期准备步骤](../../../qa/mcp_provider/README.md)核对 `plugins`、`skills` 的 gitlink、实际 HEAD 与嵌入内容。只用独立 HOME、ALEPH_HOME、TMPDIR、技能目录、数据库和仅回环网络。使用工作树内虚拟环境，禁用宿主凭据和用户技能。按需在隔离环境显式提供离线 Cargo 缓存、工具链和本树可写目标目录。检查可用内存、磁盘和共享编译任务，串行 Cargo，不终止其他任务。
- 下文 `C` 表示命令数组 `C=(cargo test --locked -p alephcore --lib)`，增加特性后 `Q=(cargo test --locked -p alephcore --features pr-delegation-qa)`。Python 从工作树根运行。`W=$PWD/target/qa-live` 为本轮私有证据根，权限 700。日志分任务、提交和尝试编号存放，禁止用旧日志替代重跑。

## 审查重点

1. 最后一次读取命中时额度恰好归零，仍可在截止前发送一次。截止恰好到达则不发。见任务 2、6。
2. Agent 从甲换乙再换回甲，同名来源删除再建，新旧版本绝不可互认。见任务 3、4。
3. 用户点击撤销时恰好完成一次后台读取，进度刷新不能让撤销变成版本冲突。见任务 2、4。
4. 发送写入接收端后 Gateway 崩溃，反复重启和旧回执都不能触发第二次发送。见任务 6、9。
5. 创建阶段的标题晚到，或请求体截断，模型计数器仍须发现请求，等待期不能靠过滤过关。见任务 8、9。

## 文件与依赖

`shared/protocol/src/pr_delegation.rs` 拥有线协议。下文 `D` 指 `src/tasks/pr_delegation/`，负责领域状态、存储、身份、控制、执行和恢复。`src/mcp/manager/` 负责来源租约与回调边界。`src/gateway/` 和 `src/bin/aleph-server/commands/start/` 负责入口与生命周期。`interfaces/panel/` 负责视图。下文 `M` 指 `qa/mcp_provider/`，负责独立计量、故障注入和验收。文件首次列出时创建，已有文件按明确入口修改。

按任务 1 至 11 顺序执行。任务 1 至 6 不开放产品入口，任务 7 才装配对外能力。下文 Rust 的 `Result<T>` 指领域错误 `Result<T, DelegationError>`，时间使用 UTC 毫秒 `i64`。在跨 crate 的启动接口显式映射错误。

---

### 任务 1　固定授权内容、快照语义与预算算法

**文件**　修改 `shared/protocol/src/lib.rs`、`src/tasks/mod.rs`。新增 `shared/protocol/src/pr_delegation.rs`、`D/mod.rs`、`D/domain.rs`、`D/schedule.rs`。测试放在对应模块。

**接口**　协议提供 `Draft`、`Operation`、`Reply`、`View`、`Phase`、`Delivery` 和独立的 `DelegationId`、`AttemptId`、`OperationId`。Core 在 `D/domain.rs` 定义 `DelegationError`、受限的 `Grant` 与持久 `Binding`。`Grant` 仅代表校验后的授权内容。`Binding` 包含主体、作用域、会话、Core 生成的 `RunHandoff`、来源及接收端实例和版本，禁止从管理请求反序列化为授权。任务 3 实现其受信构造。Core 提供 `Grant::validate(draft: Draft, now: i64) -> Result<Grant>`、`Snapshot::parse(grant: &Grant, value: serde_json::Value) -> Result<Snapshot>`、`Snapshot::matches(&self, grant: &Grant) -> bool`、`next_read(last: i64, interval: i64, errors: u32, retry_at: Option<i64>, deadline: i64) -> Option<i64>`。

- [x] 写 `wire_denies_authority_fields`，断言 `serde_json::from_value::<Operation>(forged).is_err()`，覆盖未知版本、动作、客户端提交的 owner、额度余额、Agent 版本和 `confirmed`。写 `step_and_budget`，断言 `assert!(!other_step.matches(&grant))`、`assert_eq!(next_read(0, 300000, 1, Some(1200000), 3600000), Some(1200000))`、`assert_eq!(next_read(3300000, 300000, 0, None, 3600000), None)`。加入零额度、过去截止、溢出、极大错误次数、未知状态、账户错配和换提交。
- [x] 跑 `cargo test --locked -p aleph-protocol pr_delegation` 和 `"${C[@]}" tasks::pr_delegation`，确认新断言因缺协议或算法而失败。
- [x] 定义版本 1 严格枚举。动作含 `PreviewCreate`、`ConfirmCreate`、`List`、`Get`、`Lookup`、`Pause`、`PreviewResume`、`ConfirmResume`、`Revoke`。草稿限定会话、来源、账户、仓库、PR、步骤、截止、读取上限和接收位置。投影覆盖规格「入口与反馈」全部字段，生命周期和通知结算分离。只接受绑定来源的一次完整快照。仅 `failed` 且 `failed_step` 完全匹配才命中。时间差除以正额度向上取整，至少 60000 毫秒。首错二倍，指数退避上限 `max(interval, 900000)`，更晚的限流时刻优先，禁止溢出回绕。
- [x] 重跑两条命令，确认各自执行了新增用例且失败数为零。用 6、12、24、60 次额度枚举 3600 个起点，断言 120 秒失败命中 `[601, 1321, 2761, 3541]`。
- [x] 提交 `feat: 定义单 PR 委托契约与有界读取规则`。

### 任务 2　让持久化领取、控制和结算可线性排序

**文件**　新增 `D/store.rs`、`D/transition.rs`、`D/store_tests.rs`，更新 `D/mod.rs`。参考 `src/tasks/cron/config.rs`、`src/tasks/cron/store.rs`、`src/utils/sqlite_open.rs`，不改 Cron 表。

**接口**　消费任务 1。以 `CronConfig::expand_db_path()` 解析路径，存储可由独立 SQLite 连接共享，测试使用独立目录。提供 `Store::open(path: &Path) -> Result<Store>`、`Store::apply(&self, change: Change, now: i64) -> Result<Outcome>`、`Store::due(&self, now: i64, limit: usize) -> Result<Vec<Due>>`、`Store::get(&self, id: &DelegationId) -> Result<Row>`、`Store::list(&self, principal: &str) -> Result<Vec<Row>>`、`Store::lookup(&self, principal: &str, op: &OperationId) -> Result<Option<DelegationId>>`。`Due` 仅含 ID 和版本。`Row` 保存 `Grant`、`Binding`、控制版本、观测序号及独立通知结果。`Change` 区分确认、暂停、撤销、领取读或发、结算、恢复未结尝试、退役和清理。`Outcome` 区分投影、唯一 `Attempt` 和无操作。

- [x] 写 `one_claim_two_connections`、`progress_does_not_cancel_revoke`、`last_read_can_send`、`cron_and_loop_survive`。断言 `assert_eq!(winners, 1)`、`assert_eq!(after_read.control_version, before.control_version)`、`assert_eq!((remaining_reads, remaining_sends), (0, 1))`。再验最后一读未命中、重复确认、同 ID 不同内容、两个账户、过期恢复、重复结算和旧队列。
- [x] 跑 `"${C[@]}" tasks::pr_delegation::store_tests`，确认缺失事务行为。用真实 `CronStore::persist` 和 `LoopRegistry` 复现共存要求。
- [x] 以独立版本表保存委托、尝试和操作去重记录。用到期索引、条件事务和唯一约束防重复。在一个事务中检查控制版本、观测版本、状态、时间和预算，预扣后持久化唯一在途项。控制只改变控制版本，后台进度只改变观测序号。读归零仍允许有效候选发送。区分明确未派发、已派发、成功、拒绝和未知。迟到结算只更新原尝试。保留最近有效事实、缺口、累计数和必要证据，终态详情按历史留存期清理，默认 30 天。未结项和防重放标识不能提前清理。
- [x] 重跑测试。双连接竞争至少 50 轮，真实关库重开两次。断言旧暂停恢复失败、停止后新领取为零、过期清理不复活、未知库版本拒绝、无关 Cron 和循环原样保留。
- [x] 提交 `feat: 在任务库原子裁决委托和尝试`。

### 任务 3　绑定受信来源、接收位置和会话版本

**文件**　新增 `D/identity.rs`、`D/registration.rs`、`D/identity_tests.rs`，更新 `D/mod.rs`、`src/mcp/manager/provider_management.rs`、`src/mcp/manager/handle.rs`、`src/mcp/manager/provider_manager.rs`。核对 `src/capability/settings.rs` 和 `src/gateway/handoff/{admission,restore}.rs` 的实际失效路径。

**接口**　消费 `Grant`、`Store`、`Row` 与现有 `McpManagerHandle`、`SessionStore`。`D/registration.rs` 定义 `Manifest`，只包含隔离目录内的来源定义引用、实例标识、版本、账户、接收进程和位置白名单。提供 `Registration::install(store: &Store, manifest: &Manifest) -> Result<Registration>`、`Authority::bind(&self, principal: &str, grant: &Grant) -> Result<Binding>` 和 `Authority::authorize(&self, row: &Row, action: Action) -> Result<Permit>`，后两者为异步。`Action` 为 `View`、`Stop`、`Resume`、`Read`、`Send`。前三者携带当前已验证主体，后两者核对原主体实时权限。`Permit` 仅由本模块构造，绑定当前控制版本、动作和有效租约，不能序列化为未来权限。

- [x] 写 `same_name_new_instance`、`agent_round_trip`、`disabled_source_and_wrong_receiver`，断言 `assert!(old_permit.validate().is_err())`、`assert_ne!(before.agent_revision, after.agent_revision)`。另验旧配置无 ID、清单冲突、变更中断、普通重启重新取得连接、跨作用域和仅有管理员可见性。
- [x] 跑 `"${C[@]}" tasks::pr_delegation::identity_tests`，观察旧实例无法识别的失败。
- [x] 持久登记隔离清单中的实例、服务定义版本、提供者、账户、只读契约、接收端和位置。定义更新或删除先持久退役旧登记，失败不续权，断线不等于删除。验证租约时使用当前 `McpBinding`、目录代次和 Capability 可用性。直接预览由 `HandoffService::snapshot` 和 `admit_turn` 校验当前本人。只保存 Core 生成的 `RunHandoff` 证据。定时调用走 `restore_turn` 和 `AdmittedTurn::revalidate`，拒绝非桌面会话或缺失所有者与绑定证明的请求，不放宽 `owned_by` 的模块可见性。`Permit::validate(&self) -> Result<()>` 复核已捕获的有效性。接入设置、定义、会话变更已有失效机制，使最后交付和失效有序。原主人失去业务读权仍能停止，不能读历史详情。
- [x] 重跑身份用例和 `"${C[@]}" gateway::handoff`。用同名删除再建、甲乙甲切换及普通重启做三组相反断言。缺少权威绑定时拒绝。
- [x] 提交 `feat: 校验委托的持久来源与当前会话授权`。

### 任务 4　实现本人预览、确认和最小工具权限

**文件**　新增 `D/control.rs`、`D/control_tests.rs`、`src/gateway/handlers/pr_delegation.rs`、`src/builtin_tools/pr_delegation.rs`，修改对应 `mod.rs`。沿用 `src/looping/control.rs` 的特殊 Capability 注册和 `src/gateway/caller_identity.rs`，路由装配留给任务 7。

**接口**　消费任务 1 至 3。提供 `Control::invoke(&self, caller: Caller, op: Operation) -> Result<Reply>`、`invoke_rpc(op: Operation) -> Result<Reply>`、`invoke_tool(op: ToolOperation) -> Result<Reply>`，均异步。`Caller` 仅接受受信连接上下文或回合上下文。`ToolOperation` 只含 `Draft` 和本人 `Get`，`Draft` 只构造导航信息，不转换为 `PreviewCreate`。`control::mount(host: &ProjectionHost, control: Arc<Control>) -> Result<CapabilityId>` 注册 Task 能力。`handle_manage(request: JsonRpcRequest) -> JsonRpcResponse` 为异步网关适配器。

- [ ] 写 `preview_is_not_a_grant`、`bound_confirmation`、`control_after_loss_of_access` 和 `duplicate_commit_after_disconnect`。断言 `assert_eq!(reads_before_confirmation, 0)`、`assert_eq!(first_id, replay_id)`、`assert!(tool_cannot_confirm)`。错误账户、连接、内容、过期、操作员代批、旧版本及断线后旧句柄均须拒绝。
- [ ] 跑 `"${C[@]}" tasks::pr_delegation::control_tests`，确认未实现的本人确认用例失败。
- [ ] `Caller` 由 Core 根据 `current_session_control_user()`、连接及调用来源构造。预览在原连接保留一次性句柄，绑定规范化操作、主体、会话版本、操作 ID 和 300000 毫秒有效期。确认时串行复核，持久成功后消费。重复操作先核对本人及内容，查询已有结果不再次执行。恢复只能重新确认原范围内当前 Agent，保留预算、限流和截止。撤销永久生效。受限工具仅生成无句柄草稿和读取本人脱敏状态。无确认入口时返回 Panel 导航信息。
- [ ] 重跑控制用例，加入进度与撤销竞争、错误作用域、旧恢复、同时确认和确认后响应丢失。检查状态查询业务流量为零。
- [ ] 提交 `feat: 约束本人确认和委托管理能力`。

### 任务 5　追踪一次受限读取到实际 MCP 派发

**文件**　新增 `D/observe.rs`、`D/observe_tests.rs`，更新 `D/mod.rs`、`src/tools/scoped/{mod,dispatch}.rs`、`src/tools/execution_journal.rs`、`src/mcp/manager/{provider_binding,provider_manager}.rs`。复用 `src/mcp/tool_bridge.rs` 已挂载的实际工具名。

**接口**　消费 `Row`、`Attempt`、`Permit` 和 `Snapshot::parse`。提供异步 `Observer::read(&self, attempt: &Attempt, permit: Permit) -> Result<Snapshot>`。私有执行边界只接收绑定当前尝试的许可，返回可分类的未派发、暂时故障、限流、契约错误或明确快照。通过尝试 ID 关联已有执行日志。

- [ ] 写 `one_exact_read`、`revoked_at_handoff`、`no_sampling_or_fallback`。断言 `assert_eq!(calls, [("pr_checks", "example/app", 412)])`、`assert_eq!((sampling, messages, fallback_calls), (0, 0, 0))`。夹具在目录更新和最终工具派发间设置屏障，旧代次不得调用服务。
- [ ] 跑 `"${C[@]}" tasks::pr_delegation::observe_tests`，先证实缺少受限通路。
- [ ] 由当前授权构造最小作用域，沿用 `ScopedToolService`、入口授权和工具日志。限定唯一来源及 `repository`、整数 `pr`，在最终实际交付前核对未变参数、代次、权限、截止和尝试。拒绝嵌套、替代调用、扩大作用域、隐式重试和交互追问。在 Provider 回调处理前对专用登记连接禁用 Sampling，不能依赖调用方异步局部变量跨进程传播。明确超时与错误分类，业务 `failed` 为成功读取。
- [ ] 重跑读取用例和 `"${C[@]}" mcp::manager`，验证普通手动直读、非委托来源和原有日志路径不受影响。缺字段、错账户、旧版本和工具替换均不得产生通知候选。
- [ ] 提交 `feat: 通过现有作用域派发单次只读检查`。

### 任务 6　调度、停止竞争与单次送达

**文件**　新增 `D/runtime.rs`、`D/delivery.rs`、`D/runtime_tests.rs`，更新 `D/mod.rs`。通知权限由任务 3 的 `Action::Send` 核验。`src/tasks/shared/delivery.rs` 的通用回退行为保持不变。

**接口**　消费任务 2 至 5。提供 `Runtime::recover(&self, now: i64) -> Result<()>`、`Runtime::tick(&self, now: i64) -> Result<usize>`、`Runtime::shutdown(&self) -> Result<()>`、`Receiver::submit(&self, attempt: &Attempt, permit: Permit, snapshot: &Snapshot) -> Result<Receipt>`，均异步。`Receipt` 按同一委托、尝试、实例、位置关联 `accepted` 或 `rejected`。`Runtime` 和 `Control` 共用同一委托的最终准入裁决。异步 `Runtime::run(&self, cancel: CancellationToken) -> Result<()>` 启动先恢复，随后按变更或下次到期调用 `tick`，取消时调用 `shutdown`。

- [ ] 写 `stop_at_each_boundary`、`expired_last_read`、`unknown_survives_two_restarts`、`rollback_never_rearms`。分别在事务前、预扣后未交付、服务收到、回执落库前暂停或撤销。断言 `assert_eq!(new_admissions_after_stop, 0)`、`assert!(sink_calls <= 1)`、`assert_eq!(delivery, Delivery::Unknown)`。另测等待暂停期间变化、重复失败、到期前一毫秒、恰好截止、跨截止重启和时钟回拨。
- [ ] 跑 `"${C[@]}" tasks::pr_delegation::runtime_tests`，验证运行时缺失导致失败。
- [ ] 先用独占调度权恢复在途，再扫描有界到期批次。使用进程内单调时间防止短间隔重入，持久 UTC 回拨时暂停。每次操作有独立超时。读取和发送各自申请许可并预扣，在不可撤回交付前与控制和依赖失效串行裁决。等待回执期间释放锁和数据库事务。尝试、控制版本或最新快照不符只结算。最后一读命中且未截止可发，跨重启未发候选作废。已预扣但证明未交付时显示未发出，否则未知。接收进程使用有界逐行 JSON、固定事实模板和唯一尝试 ID。超时后仅同一可信管道允许匹配迟到结算，禁止重发或回退。
- [ ] 执行测试和 `"${C[@]}" tasks::pr_delegation`。验证间隔、退避、限流、慢请求、无补跑、暂停不轮询、显式撤权终止、失联读已扣费、重复回执和未知转明确结果均保留原控制状态。全局模拟限额只能收紧，合成第二领域不能借权。
- [ ] 提交 `feat: 实现有界调度、停止和未知投递结算`。

### 任务 7　接入 Gateway 生命周期及双通道

**文件**　修改 `Cargo.toml`、`src/bin/aleph-server/commands/start/{mod.rs,builder/startup_resources.rs}`、`src/gateway/{handlers/mod.rs,method_census.rs,server/connection/mod.rs}`、`src/executor/builtin_registry/{builder/core_tools.rs,registry/tool_registry_impl.rs}`。新增 `D/bootstrap.rs`、`tests/pr_delegation_gateway.rs`，更新 `D/mod.rs`。

**接口**　新增默认关闭的 `pr-delegation-qa`。`Bootstrap::start(&self) -> Result<Running>`、`Running::shutdown(self) -> Result<()>` 为异步启动和回收接口。装配任务 4 的 `pr.delegation.manage` 和受限工具 `pr_delegation`、任务 5 的读取者与任务 6 的运行时。仅夹具依赖和测试入口受构建特性控制。

- [ ] 写 `default_build_closed`、`one_scheduler_per_database`、`only_verified_owner_can_manage`。断言 `assert!(!default_tools.contains("pr_delegation"))`、`assert_eq!(live_owners, 1)`。测试无清单、非法清单、锁占用、启动部分失败、未配对与跨连接确认。
- [ ] 在 `Cargo.toml` 声明默认关闭的空特性，使两套测试目标可编译。用 `cargo test --locked -p alephcore --test pr_delegation_gateway` 检查普通构建真实能力发现，记录原有关闭行为。运行 `"${Q[@]}" --test pr_delegation_gateway`，确认有合法清单时的开放用例先失败。
- [ ] 解析任务库实际路径并对规范化同库路径持有进程独占文件锁。通过 `StartupResources` 接管启动中断和正常关闭，先停止委托运行时再关闭 MCP。先取锁，再核对清单、安装登记、启动接收管道、挂载能力和重装运行时。缺少任一前提不开放，失败按逆序回收。管理 RPC 仅直接交互可达，禁止工具透传。工具注册和实际派发一致。按到期时间或变更唤醒，停止领取、结算或保留未知后才释放锁。测试时钟及屏障仅允许隔离启动器控制。
- [ ] 重跑两种构建测试和 `cargo test --locked -p alephcore --test loop_wakeups_gateway`、`python3 scripts/capability_wiring_audit.py`。验证关闭新建、停止派发、清等待项、保留查看撤销和手动读取，重启或重启用不复活。默认构建不能被清单激活。
- [ ] 提交 `feat: 接入隔离委托的 Gateway 生命周期和入口`。

### 任务 8　让独立计量器能证明零请求

**文件**　新增 `M/delegation_fixture.py`、`M/delegation_evidence.py`、`M/test_delegation.py`，复用 `M/baseline_fixture.py`、`M/baseline_evidence.py`、`M/drive.py`，修改 `.github/workflows/repo-contracts.yml`。

**接口**　`async def capture(reader, writer, ledger)` 在请求进入时编号。`def verify_delegation(root: Path) -> dict` 交叉核对独立时钟、阶段、服务请求、Core 尝试、接收端和模型入口。`def serve_sink()` 与任务 6 匹配，支持延迟、错配、拒绝、收后断线。所有新增 Python 文件放在 `qa/mcp_provider/`。

- [ ] 写 `test_inject_each_role`、`test_title_barrier`、`test_truncated_body`、`test_tamper_fact_or_receipt`。七个注入请求断言 `self.assertEqual((wire, parsed), (7, 5))`。每种额外请求、缺日志、跨阶段未结连接、改写 h2 或伪造回执都须 `with self.assertRaises(AssertionError)`。
- [ ] 跑 `python -B -m unittest discover -s qa/mcp_provider -p test_delegation.py`，证明旧解析后入口漏记无效 JSON 和短请求体。
- [ ] 在请求体解析前记每次 HTTP 请求。未结束请求和无法归因的连接使验证失败。用辅助任务结束信号与端点排空屏障切分创建、等待、命中、主动查询。独立统计规划、模式、标题、决策、未知与重试。扩展隔离 stdio 的动态快照和异常脚本，保留一期固定事实。接收端先记录再应答，不自行去重。校验器必须在 `-O` 下有效。
- [ ] 普通与 `python -B -O -m unittest discover -s qa/mcp_provider -p test_delegation.py` 均通过。把两条命令加入现有 MCP 步骤，保留一期两模式和作用域检查。运行 `python -B -m unittest discover -s qa/mcp_provider` 确认原测试通过。
- [ ] 提交 `test: 对委托模型入口和回执实施独立计量`。

### 任务 9　用真实进程验证授权、恢复和成本

**文件**　新增 `M/delegation.py`、`M/delegation_scenarios.py`，更新 `M/README.md`、`M/test_delegation.py`。复用 `M/drive.py`、`M/baseline.py` 和 `qa/nsh_s2_shell/verify_loop_wakeups.py` 的隔离、认证及 IPC 助手。

**接口**　`async def run_scenario(case, runtime, root: Path) -> dict`。`python -B qa/mcp_provider/delegation.py --gateway "$G" --default-gateway "$G0" --provider "$P" --work-dir "$W" --keep` 为实服入口。逐例返回证据目录，未运行或失败必须非零退出。

- [ ] 写 `test_live_matrix_requires_all_phases`，断言 `self.assertEqual(wait_http, 0)`、`self.assertEqual(hit_http, 0)`、`self.assertEqual((reads, sends), (12, 0))`，最后一项仅用于一小时稳定未命中场景。删除行、错误关联或缺一整个场景必须拒绝。
- [ ] 运行任务 8 单测，用缺少一个阶段的证据确认矩阵完整性测试先失败。
- [ ] 在 `M/delegation.py` 中复用 `drive.gateway_sandbox` 与 `drive.gateway`，在 `M/delegation_scenarios.py` 实现下列场景。每个场景传入独立清单、时钟和屏障，在同一目录重启时保留任务库和原登记。输出逐阶段 JSON 供任务 8 校验。分别用普通构建加清单、测试构建不带清单作关闭对照。
- [ ] 依一期 README 串行构建 `cargo build --locked -p alephcore --bin aleph-server`，另存为 `$G0`，再构建 `cargo build --locked -p alephcore --bin aleph-server --features pr-delegation-qa` 得 `$G`。执行 `cargo build --locked -p aleph-mcp-provider` 与 `bash scripts/stage_development_provider.sh debug mcp`，按摘要取得 `$P`。核对三份二进制、清单、提交和隔离环境。每个场景隔离进程与时钟，使用直接读取核对 A、`example/app`、412、`h2/r2`、`failed`、`unit-test`。
- [ ] 执行实服入口。分别覆盖任务 1 至 7 的拒绝与恢复边界。用进程终止及两次重启验证读在途、候选、发送前后和收后失联。覆盖 429、服务离线、无变化、暂停中换提交、交接、同名替换、两账户、原循环和无关目标并存、并行手动读取、双 Gateway 及运行时回退。独立验证 IPC 和 Gateway。每段等待及命中模型入口总数为零。主动查询另计。记录固定时钟延迟、真实耗时分布、业务与协议请求、库增长和直接读取结果。发生未授权效果、重复投递、停止后新准入或未知报成功，停止放行并保留脱敏复现。
- [ ] 重放完整证据通过，分别污染一条服务事实、模型记录和回执后必须失败。核对原件未变和子进程回收。提交 `test: 验证单个 PR 委托跨进程恢复和授权边界`。

### 任务 10　让用户在共享 Panel 管理委托

**文件**　修改 `interfaces/panel/modules/Overview.tsx`、`interfaces/panel/App.test.tsx`。新增 `interfaces/panel/modules/{PrDelegations.tsx,PrDelegationEditor.tsx,prDelegationFields.ts,PrDelegations.test.tsx}`、`qa/nsh_s2_shell/{verify_pr_delegations.py,pr_delegations_web.cjs}`。复用 `ScheduledTaskWorkspace.tsx` 与会话选择器。

**接口**　`PrDelegations` 沿用 `SessionWakeups` 的 `sdk` 和 `chinese` 属性。`prDelegationFields.ts` 的 `DelegationReply` 对应任务 1 的 `Reply`，覆盖成功和错误分支。`parseDelegationReply(value: unknown): DelegationReply` 对照协议 1 验证响应，加入 Rust 序列化样本和 TSX 消费一致性检查。运行 `python qa/nsh_s2_shell/verify_pr_delegations.py --gateway "$G" --provider "$P" --work-dir "$W"`。

- [ ] 写 `hidden_when_unavailable`、`preview_before_confirm`、`resume_shows_binding_change`、`lost_reply_looks_up_operation`。本人确认前断言 `expect(confirmCalls).toBe(0)`，超时重连后断言 `expect(createCalls).toBe(1)`。覆盖错误版本、失去权限和未知送达不可重发。
- [ ] 跑 `just panel-tsx-test`，确认入口、动作或投影断言先失败。
- [ ] 按已发布能力显示独立标签。创建页选择本人会话和预置来源、账户、PR、步骤、期限、预算及位置，展示时区、预计节奏、最晚读取与漏报提示。详情完整展示授权、证据、缺口、下一动作和结算。切换 Agent 前后并列展示，控制按 Core 权限启用。断线标过期，重连、通知和冲突后重查。宽窄屏保留选中与返回焦点，兼顾中英文、键盘和无障碍名称。禁止客户端推断授权或自行轮询业务。
- [ ] 重跑 `just panel-tsx-test`、`just panel-tsx-web`、`cargo test --locked -p aleph-panel-ui --lib`、`cargo test --locked -p aleph-nsh-shell --features tsx-panel` 及上述实服入口。沿用 `verify_loop_wakeups.py` 的 `panel_web_dir` 指向本轮构建，排除旧包。实际检查桌面和窄屏截图、选择会话、取消预览、确认、暂停、恢复、撤销、超时、断线与未知状态。验证适用的原生 IPC 和 Web Gateway，核对界面与服务端证据一致。
- [ ] 提交 `feat: 在共享计划任务页管理 PR 委托`。

### 任务 11　验证整个分支并同步文档

**文件**　更新 `docs/reference/{FEATURE_LOCATOR,TOOL_SYSTEM,MCP_CAPABILITY,SESSION_WAKEUPS,GATEWAY,CAPABILITY_SETTINGS,SUBSYSTEM_ROUTING}.md` 的受影响段落、`docs/research/2026-12-22-agent-tool-system.md`、`docs/superpowers/specs/2026-12-22-agent-tool-system-roadmap.md`。新增 `docs/superpowers/runs/2026-12-23-agent-tool-phase-02.md`。

**接口**　消费任务 8 至 10 的校验器及证据，交付可复跑的中文验收记录。所有结论绑定实际实测提交。

- [ ] 对基点以来完整差异独立审查。对每个可复现缺陷先运行最小失败断言，再修复、删去过期路径、独立复审。对照现有文档和新入口，先记录缺失的定位、错误路径和未更新的状态。
- [ ] 在最终代码上重新构建并执行任务 9、10。另独立执行 `python -B qa/mcp_provider/baseline.py --gateway "$G0" --provider "$P" --work-dir "$W" --keep` 和 `bash qa/mcp_provider/run.sh --gateway "$G0" --provider "$P" --work-dir "$W"`。一期 20 例须有 16 次有效读取、2 次空搜索和 2 次撤销拒绝。核对重放与篡改反例。不得把历史 114 次模型入口当成本轮实测值。
- [ ] 串行运行 `cargo test --locked -p alephcore --lib`、`"${Q[@]}" --lib tasks::pr_delegation`、`cargo test --locked -p aleph-protocol`、任务 7 的两种集成测试、`python3 scripts/capability_wiring_audit.py`、`python3 scripts/check_repo_contracts.py` 和现有 MCP CI 命令。分别报告通过、失败、忽略、过滤、未跑和耗时。复核基点 CI。基点的 [Security Audit](https://github.com/rootazero/Aleph/actions/runs/51217652215) 在 Clippy 报 `large_enum_variant`，[Rust Doctor](https://github.com/rootazero/Aleph/actions/runs/51217652087) 因包含 `harness_error_class_tests` 在内的模块解析失败而中止。重新核对 [Rust Core](https://github.com/rootazero/Aleph/actions/runs/51217652108)，区分已有失败与新增回归。
- [ ] 再用 `graphify extract "$PWD" --out "$PWD" --code-only --max-workers 2` 或同版离线等价命令刷新本树。按同一参数把只读 Pi 参考源提取到本树 `graphify-out/pi/`。记录解析缺口并用源码确认。用 `git diff --numstat 2963171fd67b0b6bc87915aebe38dbbd287dd695` 区分产品、测试和文档。对照相同输入的请求数、成本、延迟与功能覆盖，无实测不宣称百倍或减半。
- [ ] 更新本任务列出的定位、参考、研究、路线图和报告。写明构建、配置与版本、复现命令、日志、退役和回退结果、独立审查结论、未测影响及三期待决事项。只保留脱敏数据。检查链接和路径，复审最终差异并提交 `docs: 同步单 PR 委托入口与验收证据`。
- [ ] 在最终提交运行 `python3 scripts/check_git_history.py 2963171fd67b0b6bc87915aebe38dbbd287dd695`、`git diff --check 2963171fd67b0b6bc87915aebe38dbbd287dd695..HEAD`、`git status -sb`，确认门禁通过且工作树干净。保留分支、工作树和证据，交用户决定后续处理。
