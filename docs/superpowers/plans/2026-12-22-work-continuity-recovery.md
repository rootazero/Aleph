# 工作连续性与灾难恢复实施计划

> **执行者必读**　逐项使用 superpowers:subagent-driven-development 或 superpowers:executing-plans。用 `- [ ]` 复选框记录实际验收进度。

**目标**　断电后先还原已确认的工作，再按当前权限与证据安全接续。主库损坏时能独立救援，最后才请 Agent 核实。

**架构**　沿用 Rust Core 的事件、任务、队列和工具权威来源。独立副本只读派生。恢复、调度和投影各保留一个写入者。以下四段共享同一提交顺序、身份与撤销契约，按顺序交付，每段可独立验收。

**技术栈**　Rust、SQLite、serde、JSONL、共享 Panel TSX、Python 3、GitHub Actions。

**已批准设计**　[c94926606d 工作连续性与灾难恢复](../specs/2026-12-22-work-continuity-recovery-design.md)。每项先读设计和本计划，以下函数签名为拟新增的最小接口，明确标为沿用的除外。

## 全局约束

- 只在 `.worktrees/session-recovery` 的 `codex/session-recovery` 分支实施。Pi 只读参考。测试和故障注入使用隔离数据目录，禁止操作用户真实数据。每项只暂存列明的路径，提交前 `git diff --cached --check`。每项的提交步骤在该工作树根目录执行。
- 保留原授权、租约、暂停、取消、审批、预算与各调度器的所有权。恢复读取不启动已停用能力，不依赖长期记忆、网络或模型。宿主只做适配。代码注释英文，文档中文。
- 默认 B，允许按类型设 A、C。自动窗口 24 小时、连续尝试 3 次、并发 2。已确认主库提交、独立副本覆盖、历史完整、可切换主库、可执行分别判断。禁止用降级持久性换性能。
- 首版信任未整体回滚的原设备目录。已知导入必须重验。删除父代保留合法独立分叉，动态引用失效。不得复制私有推理、凭证、可复用授权或被扣留的输入。
- 每项测试先写反例。下文断言中的局部变量由同一测试用真实临时库或受控外部服务取回。红灯必须命中预期反例，编译缺失时先加最小类型和拒绝式实现，零用例、环境失败不算。绿灯逐项复跑相邻既有回归。评审问题优先用类型、定制 lint 或自动测试固化并删除重复实现。以下提交命令只适用于路径中确有本项改动的文件。
- 生产路径按仓库已有模块接线。新增 Rust 子模块由所列父模块声明。测试入口 `tests/work_continuity.rs` 统一用 `--features test-helpers`，不向生产开放故障开关。首次基线先运行 `cargo test --locked -p alephcore --features test-helpers --test resume_coordinator_integration --test session_service_crash_recovery` 并记录既有失败。

## 审阅重点

1. 外部响应丢失后手动与自动恢复同时触发，不能换键重复调用（T12）。
2. 旧会话键被复用，迟到的写入不能复活旧内容（T08）。
3. 读得到消息却缺模型签名块，保持只读且不自动切库（T09）。
4. 回填期间刚好撤回最后一条消息，重启不能留下旧命中（T10）。
5. 远端切换主体后迟到的 UI 响应，不能显示前一个主体的内容（T16）。

## 一、先建立可反驳的基线和提交保证

### 文件职责与执行顺序

各项先列完整文件集合，再给出接口与动作。每个代码块中的 `files` 数组在本项开始时于 Bash 设置，提交步骤沿用同一终端；数组内的路径相对工作树根。执行前确认这些路径没有无关修改；仅当本项确实修改该文件才保留在数组中。集成测试中的命名用例置于测试二进制根部，保证 --exact 能命中。Python --self-test 和 --check-fixture 输出实际用例名及断言计数。T01–04 负责基线与确认屏障，T05–10 负责可独立读取的副本与恢复，T11–13 负责业务执行权，T14–17 负责用户入口与交付。T05–09 只在隔离测试目录启用副本，T08 的失效门禁与 T09 的切换校验通过后，T10 才接入生产启动。T11–13 共享策略，T13 接通之前禁止放宽原有自动执行条件。

### T01 建立跨进程故障夹具

**文件**　新增 `tests/work_continuity.rs`、`qa/work_continuity/probe.py`，其余按需修改。测试位于 `qa/work_continuity/probe.py`。

```bash
files=(Cargo.toml tests/work_continuity.rs qa/work_continuity/probe.py)
```

**接口**　消费现有 SqliteEventStore::new 和真实临时文件。新增 Python run_case(point: str, backend: str, root: Path) -> dict，输出 ack、visible、effects、exit 与 seed。

- [ ] 在上述测试文件写 `restart_after_ack`，核心断言为 `assert set(report["ack"]) <= set(report["visible"]) and report["exit"] != 0`。
- [ ] 运行 `python3 qa/work_continuity/probe.py --self-test`。故意让读回进程打开空目录，断言必须捕获丢失。
- [ ] 在 tests/work_continuity.rs 用单独的 child_driver 用例充当子进程，Python 通过 cargo test --no-run 的 JSON 输出定位测试二进制，传入临时根目录、故障点和角色，父进程通过管道接收确认，在指定位置杀掉独立写进程，再启动全新读进程。外部服务计数独立于被杀进程。将负对照改为期望被检测，真实 SQLite 和文件后端分别通过。为集成测试声明 test-helpers 限制。
- [ ] 重跑同一命令，确认 `restart_after_ack` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 建立跨进程故障夹具" -- "${files[@]}"`。

### T02 冻结基准与故障样本

**文件**　新增 `qa/work_continuity/bench.py`，其余按需修改。测试位于 `qa/work_continuity/bench.py`。

```bash
files=(qa/work_continuity/bench.py qa/work_continuity/probe.py tests/work_continuity.rs)
```

**接口**　消费 T01 run_case。新增 measure(root: Path, seed: int, cold: bool) -> dict。

- [ ] 在上述测试文件写 `fixture_has_real_dependencies`，核心断言为 `assert (messages, children, finished, blocked) == (8437, 407, 25, 27)`。
- [ ] 运行 `python3 qa/work_continuity/bench.py --check-fixture`。去掉一个子关联后必须拒收样本。
- [ ] 生成第 26 项只完成部分平台的固定种子样本，保存原始计时、提交号、设备、构建和同步配置。运行 python3 qa/work_continuity/bench.py --baseline，记录 1 万/10 万/100 万事件和 100/1000/10000 会话冷、热各组。采集首次可读、全部核对、确认 P50/P95/P99、峰值内存、刷盘、写入字节、磁盘和落后量。冻结改动前基线至隔离工作树 target/work-continuity，记录生产代码范围与净行数。
- [ ] 重跑同一命令，确认 `fixture_has_real_dependencies` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 冻结基准与故障样本" -- "${files[@]}"`。

### T03 绑定身份与来源位置

**文件**　新增 `src/session/continuity/mod.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/mod.rs src/session/continuity/mod.rs src/session/store.rs tests/work_continuity.rs)
```

**接口**　沿用 SessionId、EventSeq。新增 ScopeKey { instance: Uuid, workspace: String, owner: String, session: SessionId, incarnation: Uuid }、Position { source: Source, commit: u64, visibility: u64 }。Source 枚举 Session、Task、Queue、Child、Process。Position 的 commit 为来源内已完整提交的批次号，visibility 为退役版本；同一批次不截页，批次内以 native_id 区分记录。新增 SqliteEventStore::continuity_page(&self, after: Option<u64>, limit: u32) -> Result<Vec<(u64, ScopeKey, Position)>, SessionError>，异步。

- [ ] 在上述测试文件写 `incarnation_survives_restart`，核心断言为 `assert_eq!(reopened, first); assert_ne!(reused.incarnation, first.incarnation);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- incarnation_survives_restart --exact`。重开分配新代或复用键沿用旧代时失败。
- [ ] 在原迁移中加入不可复用代和稳定分页键，和原批次同事务更新。读取当前所有者与工作区，旧记录歧义隔离，禁止用路径猜测。按主键连续翻页，覆盖无运行标记与合法退役。
- [ ] 重跑同一命令，确认 `incarnation_survives_restart` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 绑定身份与来源位置" -- "${files[@]}"`。

### T04 锁定对外确认边界

**文件**　修改以下既有文件。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/events.rs src/session/store.rs src/session/actor.rs src/gateway/busy_queue/durable.rs src/gateway/session_projector.rs tests/work_continuity.rs)
```

**接口**　沿用 durability_of(event: &SessionEvent) -> Durability 与 append_batch。新增 requires_receipt(event: &SessionEvent) -> bool，穷举匹配。

- [ ] 在上述测试文件写 `confirmed_batch_survives_kill`，核心断言为 `assert!(acknowledged.is_subset(&recovered)); assert!(!unknown_commit_was_retried);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- confirmed_batch_survives_kill --exact`。在队列准入、完整回复、压缩切点、子项回执和完成通知之前人为阻塞提交，断言不能提前收确认。
- [ ] 在事件所属事务合并屏障，只有成功后才发持久确认。队列载荷和去重键完整落盘后才接收。提交未知按身份查回。覆盖写满、只读、退役、流片段和仅任务占位。对真实连接断言日志模式和同步等级，保留平台刷盘报告。
- [ ] 重跑同一命令，确认 `confirmed_batch_survives_kill` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 锁定对外确认边界" -- "${files[@]}"`。

## 二、独立副本和启动修复

### T05 收集各来源的增量事实

**文件**　新增 `src/session/continuity/export.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/continuity/mod.rs src/session/continuity/export.rs src/session/store.rs src/tasks/coordination/store/schema.rs src/tasks/coordination/store/journal.rs src/tasks/coordination/store/crud.rs src/gateway/busy_queue/durable.rs src/agents/background_persistence.rs src/builtin_tools/process_journal.rs tests/work_continuity.rs)
```

**接口**　消费 T03 ScopeKey、Position。新增 RecoveryRecord { scope: ScopeKey, at: Position, version: u16, native_id: String, dependencies: Vec<String>, payload: PublicFact } 与异步方法 RecoverySource::read_page(&self, scope: &ScopeKey, after: Position, limit: u32) -> Result<Vec<RecoveryRecord>, SessionError>。

- [ ] 在上述测试文件写 `source_commit_and_export_are_atomic`，核心断言为 `assert_eq!(page_ids, committed_ids); assert!(!encoded.contains(secret_canary));`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- source_commit_and_export_are_atomic --exact`。写事务回滚、通知丢失、同时间戳改两次时不能多出或漏掉变更。
- [ ] 用仓库既有 async_trait 生成可由 dyn RecoverySource 调用的异步方法。首次读取从 commit 0 开始，批次编号从 1 开始。每页检查范围、排序、去重、引用与完整批次边界。在原来源内实现读取，已有顺序记录直接用。可变表通过事务内变更表与触发器覆盖所有写入口、删除和版本。文件来源先确保有可恢复的顺序记录。PublicFact 用仅含公开字段的枚举，穷举映射会话、分支、摘要、任务、队列、工具、父子及产物引用。注入凭证与 Withheld 哨兵，禁止直接序列化整个事件。
- [ ] 重跑同一命令，确认 `source_commit_and_export_are_atomic` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 收集各来源的增量事实" -- "${files[@]}"`。

### T06 发布不可变增量与快照

**文件**　新增 `src/session/continuity/replica.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/continuity/mod.rs src/session/continuity/replica.rs tests/work_continuity.rs)
```

**接口**　消费 T05 RecoveryRecord。新增 Manifest { version: u16, scope: ScopeKey, covered: Vec<Position>, segments: Vec<Segment>, snapshot: Option<Segment> }，Segment 含相对文件名、来源、首末位置、字节数和摘要。publish(root: &Path, previous: Option<&Manifest>, batch: &[RecoveryRecord]) -> Result<Manifest, SessionError>。

- [ ] 在上述测试文件写 `manifest_is_only_publish_point`，核心断言为 `assert!(actual == previous || actual == verified_next); assert_eq!(duplicates, 0);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- manifest_is_only_publish_point --exact`。半段、改名后清单前和读回前强杀，不能读到半个批次。
- [ ] 按代隔离目录，拒绝越界路径和符号链接。复用原存储权限和加密保护，不可用时拒绝明文。JSONL 段和 JSON 清单分别写临时文件、刷盘、改名和同步目录。清单最后发布，重复输入去重。快照校验通过后回收旧段。保留脱敏错误、版本和覆盖范围。
- [ ] 重跑同一命令，确认 `manifest_is_only_publish_point` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 发布不可变增量与快照" -- "${files[@]}"`。

### T07 离线验证和只读查询

**文件**　新增 `src/session/continuity/inspect.rs`、`src/bin/aleph-server/commands/recovery.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/continuity/mod.rs src/session/continuity/inspect.rs src/bin/aleph-server/cli.rs src/bin/aleph-server/main.rs src/bin/aleph-server/commands/mod.rs src/bin/aleph-server/commands/recovery.rs tests/work_continuity.rs)
```

**接口**　消费 T06 Manifest。新增 inspect(root: &Path, scope: &ScopeKey, access: &RecoveryAccess) -> Result<Inspection, SessionError>。RecoveryAccess 在 inspect.rs 定义，字段私有，由 Core 根据已验证主体、可信设备归属、当前可见性和独立失效记录构造。T08 接通前无依据拒读。Inspection 含 verified、gaps、orphans、diagnostics。

- [ ] 在上述测试文件写 `offline_never_bridges_a_gap`，核心断言为 `assert_eq!(verified_end, 7); assert_eq!(orphans, vec![9]); assert!(unauthorized.is_empty());`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- offline_never_bridges_a_gap --exact`。损坏第 8 条、移除清单、替换未知版本或撤销依据，读取第 9 条为连续历史时失败。
- [ ] 实现 aleph-server recovery list、inspect、export，支持完整 ID、工作区和关键词，独立于服务启动。先验证主体、代、授权新鲜度与失效记录。缺失时只给脱敏诊断。段头只生成候选，限制读取长度。测试禁网、无模型、旧备份导入与路径穿越。运行 cargo build --locked -p alephcore --bin aleph-server 并实测三命令。
- [ ] 重跑同一命令，确认 `offline_never_bridges_a_gap` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 离线验证和只读查询" -- "${files[@]}"`。

### T08 让删除和回退优先于副本

**文件**　新增 `src/session/continuity/revocation.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/continuity/mod.rs src/session/continuity/revocation.rs src/session/continuity/replica.rs src/session/continuity/inspect.rs src/gateway/handlers/session/db_handlers/modify.rs src/gateway/handlers/chat.rs src/gateway/continuation_lifecycle.rs src/gateway/session_manager/ops/crud.rs src/gateway/session_store/file_backend/mod.rs src/gateway/session_store/sqlite_backend/mod.rs tests/work_continuity.rs)
```

**接口**　消费 T03 ScopeKey 与 T07 RecoveryAccess。新增 begin_invalidation(root: &Path, scope: &ScopeKey, next_visibility: u64) -> Result<Invalidation, SessionError>、Invalidation::finish(self, committed: Position) -> Result<(), SessionError>。

- [ ] 在上述测试文件写 `late_writer_cannot_resurrect_parent`，核心断言为 `assert!(old_read.is_err() && late_publish.is_err()); assert_eq!(fork_text, copied); assert!(dynamic_ref.is_none());`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- late_writer_cannot_resurrect_parent --exact`。删除后复用同一键，同时释放被阻塞的旧发布者，检查旧全文命中为零。
- [ ] 按代持锁可靠记录拒读意图，再提交原删除、回退、过期或撤回，清除旧段、索引、临时文件和缓存，最后解除允许的版本。各入口汇合一次，避免重复加锁。每阶段强杀后重做。独立分叉按自身保留期保留，共享产物按有效持有关系回收，临时侧会话照旧清理，旧代不得反向重建。
- [ ] 重跑同一命令，确认 `late_writer_cannot_resurrect_parent` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 让删除和回退优先于副本" -- "${files[@]}"`。

### T09 区分可读、可重建和可执行

**文件**　新增 `src/session/continuity/restore.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/continuity/mod.rs src/session/continuity/restore.rs src/session/continuity/inspect.rs tests/work_continuity.rs)
```

**接口**　消费 T07 Inspection。新增 assess(report: &Inspection, authoritative: &[Position]) -> Readiness，含 history_complete、authority_complete、protocol_ready 三个 bool。restore(root: &Path, scope: &ScopeKey, access: &RecoveryAccess) -> Result<Readiness, SessionError>。

- [ ] 在上述测试文件写 `missing_signature_blocks_promotion`，核心断言为 `assert!(r.history_complete); assert!(!r.authority_complete && !r.protocol_ready);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- missing_signature_blocks_promotion --exact`。可见文本齐全但工具调用缺签名块，或只剩滞后副本时禁止切换。
- [ ] 隔离目录重建。最新位置须来自独立于副本的权威证据。缺失则只读。复核原始字段、退役、因果引用与读回结果。按实际数据库的物理切换范围冻结全部相关写入，复核各代后原子替换指针。共享库不能拿单一会话替换全库。保留原件，测试切换中断及切换后有新写入禁止直接回滚。
- [ ] 重跑同一命令，确认 `missing_signature_blocks_promotion` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 区分可读、可重建和可执行" -- "${files[@]}"`。

### T10 回填、追赶与启动发现

**文件**　新增 `src/session/continuity/catchup.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/continuity/mod.rs src/session/continuity/catchup.rs src/gateway/projection_reconciler.rs src/gateway/session_projector.rs src/gateway/handlers/session/db_handlers/query.rs src/bin/aleph-server/commands/start/mod.rs tests/work_continuity.rs)
```

**接口**　消费 T03 continuity_page、T05 read_page、T06 publish、T08 失效版本及 T09 restore。新增异步 catch_up(source: &dyn RecoverySource, root: &Path, scope: &ScopeKey) -> Result<Manifest, SessionError>。沿用 request_repair(&self, id: &SessionId) -> RepairReport。

- [ ] 在上述测试文件写 `backfill_respects_concurrent_rewind`，核心断言为 `assert_eq!(old_hits, 0); assert_eq!(cold_session_count, 1); assert_eq!(second_pass_writes, 0);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- backfill_respects_concurrent_rewind --exact`。窗口外无标记会话漏项，或回填后撤回内容复活时失败。
- [ ] 每页 256 条起测，先上次会话、未完项和欠账，再遍历全部。对比旧读结果，切换前重查版本。按批上限与时间刷新，终态和关机主动追赶，空闲停轮询。落盘失败保留欠账，不阻塞健康会话。修复目录与历史只走原投影写者。覆盖停用副本仍清理、旧写者版本拒绝和主库损坏降级启动。
- [ ] 重跑同一命令，确认 `backfill_respects_concurrent_rewind` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 回填、追赶与启动发现" -- "${files[@]}"`。

## 三、安全续跑与调度权

### T11 把 A、B、C 收敛为可测试的策略

**文件**　新增 `src/session/continuity/policy.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/config/types/resume.rs src/session/continuity/mod.rs src/session/continuity/policy.rs src/gateway/resume_coordinator.rs tests/work_continuity.rs)
```

**接口**　消费 T09 Readiness 和已有 ResumeConfig。在 src/config/types/resume.rs 定义 ResumeConfig.by_kind: BTreeMap<RecoveryKind, ResumeMode>（serde 缺省为空），ResumeMode::{Wait,Safe,Automatic}，RecoveryKind::{Chat,Child,Task,Team,Swarm,Workflow,Wakeup,Tool,Unknown}，decide(config: &ResumeConfig, input: &RecoveryInput) -> Decision。在 policy.rs 定义 RecoveryInput，携带来源类型、父约束、Readiness、当前授权与能力代、运行处置、年龄秒数、尝试次数、是否手动、暂停和预算证据。Decision 为 Observe、Verify、Continue 或 Hold(HoldReason)，HoldReason 为枚举，对外稳定字符串。

- [ ] 在上述测试文件写 `policy_matrix_preserves_stops`，核心断言为 `assert_eq!(default_mode, ResumeMode::Safe); assert_eq!(limits, (86400, 3, 2)); assert_eq!(started_when_disabled, 0);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- policy_matrix_preserves_stops --exact`。旧配置、未知类型、父暂停、能力停用、24 小时边界、第三次崩溃和显式禁用逐格对照。
- [ ] 以 [resume.by_kind] 保存类型覆盖，序列化值 A/B/C。未知配置值报错。先判权限、暂停、预算、父级和协议，再判策略。A 等待，B 只安全继续，C 可在预算内核实。年龄和次数到限只阻止自动执行，保留中断事实。显式继续建立关联尝试，旧 Abandoned 不批量重开。修正 enabled 注释和全部 ResumeConfig 构造。
- [ ] 重跑同一命令，确认 `policy_matrix_preserves_stops` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 把 A、B、C 收敛为可测试的策略" -- "${files[@]}"`。

### T12 阻断重复外部效果

**文件**　修改以下既有文件。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/session/tool_execution.rs src/session/boundary_repair.rs src/session/continuity/policy.rs src/gateway/resume_coordinator.rs src/gateway/handlers/resume.rs src/gateway/admin_api/resume.rs tests/resume_coordinator_integration.rs tests/work_continuity.rs)
```

**接口**　消费 T11 decide、现有 ToolExecutionKey、ToolExecutionState、ReplayAttestation。在 policy.rs 定义 EffectEvidence 枚举 Confirmed、ProvenAbsent、ValidIdempotency、Queryable、Missing、Conflict。新增 effect_decision(state: ToolExecutionState, evidence: &EffectEvidence, mode: ResumeMode) -> Decision。

- [ ] 在上述测试文件写 `manual_and_boot_do_not_send_twice`，核心断言为 `assert_eq!(mail_service_count, 1); assert_eq!(confirmed_receipts, 1); assert_eq!(new_keys, 0);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- manual_and_boot_do_not_send_twice --exact`。发信成功、回执前崩溃，启动和手动同时继续。无证明时必须暂停，查询确认后只补回执。
- [ ] 复用原准入与结算事务，逻辑键稳定、物理尝试独立。过期租约、Failed、Cancelled、Legacy、Withheld、未知证明与提交未知不能推断未生效。核对当前归属、目标、输入与重放契约。禁止模型改键绕过未知效果，用户另发操作需明确风险。覆盖 C 查询、幂等保证过期与离线 B。
- [ ] 重跑同一命令，确认 `manual_and_boot_do_not_send_twice` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 阻断重复外部效果" -- "${files[@]}"`。

### T13 让调度器与队列各自只领取一次

**文件**　修改以下既有文件。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/gateway/resume_coordinator.rs src/gateway/busy_queue/recovery.rs src/tasks/coordination/store/dispatch.rs src/tasks/coordination/store/settlement.rs src/agents/background_persistence.rs src/looping/wakeups.rs src/workflow/mod.rs src/swarm/mod.rs src/bin/aleph-server/commands/start/mod.rs tests/work_continuity.rs)
```

**接口**　消费 T11 decide、T12 effect_decision 和既有 reduce_recovery_run(snapshot: &RecoveryEvents) -> Result<RunReduction, LogContradiction>。新增 owner_for(input: &RecoveryInput) -> Option<RecoveryKind>，由原生派发者在持有当前版本时调用。

- [ ] 在上述测试文件写 `one_owner_after_two_boots`，核心断言为 `assert_eq!(claimed, 1); assert_eq!(children, 407); assert!(!step_27_started); assert_eq!(step_25_retries, 0);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- one_owner_after_two_boots --exact`。父子同时恢复、队列重投、迟到结算及连续两次启动不得双领。
- [ ] 覆盖后台子代理与父级收件、任务与子运行、团队成员、Swarm、Workflow、计划唤醒、独立工具和普通对话。队列未派发输入保留原语义。重查目录、成员、预算与当前能力代，沿用原调度器事务领取。未响应输入与丢失占位分别处理。第 26 项只接续证据允许的部分。移除被替代的重复候选判断。
- [ ] 重跑同一命令，确认 `one_owner_after_two_boots` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 让调度器与队列各自只领取一次" -- "${files[@]}"`。

## 四、用户入口与发布验证

### T14 通过已有会话入口公开恢复状态

**文件**　修改以下既有文件。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/gateway/handlers/resume.rs src/gateway/handlers/session/db_handlers/query.rs src/gateway/handlers/session/db_handlers/types.rs src/gateway/handlers/config.rs src/gateway/session_store/mod.rs src/bin/aleph-server/commands/start/builder/agent_init/common_handlers.rs tests/work_continuity.rs)
```

**接口**　消费 T09 Readiness、T11 Decision 和 T06 Manifest。新增 RecoveryView { incarnation: Uuid, revision: u64, history_complete: bool, authority_complete: bool, protocol_ready: bool, reason: Option<String>, actions: Vec<String>, lag: Vec<SourceLag> }。SourceLag 包含来源、覆盖位置、欠账数、最早时间与错误码。

- [ ] 在上述测试文件写 `old_client_cannot_bypass_hold`，核心断言为 `assert_eq!(cross_owner_rows, 0); assert_eq!(stale_dispatches, 0); assert!(legacy_history_readable);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- old_client_cannot_bypass_hold --exact`。旧客户端省略版本、过期主体提交继续和远端重复连接不能产生额外派发。
- [ ] 在 sessions.list 和会话详情附可选 recovery，sessions.changed 只通知再读。沿用 agent.resume、已有停止与配置接口，提交时重新核验身份、版本与权限。状态字段采用 snake_case，动作 continue、stop、inspect、rescue 按 Core 当前允许范围返回。诊断不泄露路径、输入或其他主体 ID。
- [ ] 重跑同一命令，确认 `old_client_cannot_bypass_hold` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 通过已有会话入口公开恢复状态" -- "${files[@]}"`。

### T15 提供只读 Agent 搜救

**文件**　新增 `src/capability/recovery.rs`，其余按需修改。测试位于 `tests/work_continuity.rs`。

```bash
files=(src/capability/mod.rs src/capability/recovery.rs src/builtin_tools/mod.rs src/builtin_tools/session_search.rs src/gateway/handlers/resume.rs src/bin/aleph-server/commands/start/builder/agent_init/common_handlers.rs tests/work_continuity.rs)
```

**接口**　消费 T07 inspect、T14 RecoveryView。新增 collect_evidence(access: &RecoveryAccess, scope: &ScopeKey, roots: &[PathBuf]) -> Result<EvidenceBundle, SessionError>，EvidenceBundle 在 recovery.rs 定义，按事实、出处、推断、冲突和缺失分组。

- [ ] 在上述测试文件写 `rescue_never_executes_evidence`，核心断言为 `assert_eq!(executed_commands, 0); assert_eq!(foreign_hits, 0); assert_eq!(original_log, after);`。
- [ ] 运行 `cargo test --locked -p alephcore --features test-helpers --test work_continuity -- rescue_never_executes_evidence --exact`。材料含命令、伪造完成、跨项目软链接和已撤回记录时不能执行或越权。
- [ ] 在现有 Capability 契约注册按需只读能力。只有确定性证据不足且用户明确发起才可查询会话、任务、Git、工作树、产物及验收记录。禁用 Git 外部驱动。无模型可导出脱敏证据。确认后由原创建入口建立带来源的新会话，原记录不改，推断不能结算。
- [ ] 重跑同一命令，确认 `rescue_never_executes_evidence` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 提供只读 Agent 搜救" -- "${files[@]}"`。

### T16 在共享 Panel 展示并控制恢复

**文件**　新增 `interfaces/panel/modules/chat/Recovery.tsx`、`interfaces/panel/modules/chat/Recovery.test.tsx`，其余按需修改。测试位于 `interfaces/panel/modules/chat/Recovery.test.tsx`。

```bash
files=(interfaces/panel/modules/Chat.tsx interfaces/panel/modules/Sessions.tsx interfaces/panel/modules/AgentSettings.tsx interfaces/panel/modules/chat/RunActivity.tsx interfaces/panel/modules/chat/Recovery.tsx interfaces/panel/modules/chat/Recovery.test.tsx)
```

**接口**　消费 T14 recovery 线格式与 T15 授权动作。新增 Recovery.tsx 的 Recovery(props: RecoveryProps): JSX.Element，props 含 view、onAction、sessionKey，动作类型来自服务端允许集合。

- [ ] 在上述测试文件写 `ignore_late_recovery_after_switch`，核心断言为 `assert.equal(previousOwnerTextVisible, false); assert.equal(resumeCalls, 0); assert.equal(blockedStep, 27);`。
- [ ] 运行 `just panel-tsx-test`。切换用户后迟到的事件、重复重连及旧代响应不得显示前一主体内容。
- [ ] 按主体、工作区、代和 revision 丢弃陈旧响应。复用原会话路由、工作台关联和任务看板，区分生成中、已保存、滞后与待核实。正常恢复不弹窗。设置页保存各类 A/B/C，删除前提示独立分叉。状态详情显示覆盖位置、最早未覆盖时间和错误码，接续前复核剩余额度。覆盖查看依据、停止、继续、搜救和新会话确认。桌面与 Web 各实测窄宽窗口、键盘和重连。
- [ ] 重跑同一命令，确认 `ignore_late_recovery_after_switch` 实际执行且通过，失败数为零。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 在共享 Panel 展示并控制恢复" -- "${files[@]}"`。

### T17 固定跨端、整机与性能验收

**文件**　新增 `qa/work_continuity/acceptance.py`、`docs/reference/WORK_CONTINUITY.md`，其余按需修改。测试位于 `qa/work_continuity/acceptance.py`。

```bash
files=(qa/work_continuity/probe.py qa/work_continuity/bench.py qa/work_continuity/acceptance.py .github/workflows/aleph-core-ci.yml docs/reference/FEATURE_LOCATOR.md docs/reference/TOOL_SYSTEM.md docs/reference/MULTI_AGENT_SYSTEM.md docs/reference/SESSION_WAKEUPS.md docs/reference/WORKFLOW_TEMPLATES.md docs/reference/SUBSYSTEM_ROUTING.md docs/reference/WORK_CONTINUITY.md)
```

**接口**　消费 T01 run_case 和 T02 measure。新增 verify_report(report: dict, required_platforms: list[str]) -> list[str]，返回失败项，命令行非空退出 1。

- [ ] 在上述测试文件写 `process_kill_is_not_power_loss`，核心断言为 `assert verify_report(kill_only, ["macOS"]); assert not verify_report(complete, ["macOS"])`。
- [ ] 运行 `python3 qa/work_continuity/acceptance.py --self-test`。只有进程报告、伪造空样本或不同持久等级的性能数据必须被拒绝。
- [ ] 接入下述分层 CI 门禁，实跑可用环境，保留失败样本。为评审缺陷增加编译约束或最小回归。校对列出的 reference 文件，去掉旧语义，新增配置和命令定位，验证链接。按同职责比较净生产行数，分列测试、搬迁与生成物。
- [ ] 重跑同一命令，确认 `process_kill_is_not_power_loss` 实际执行且通过，失败数为零。完成下方发布核验并记录未验证平台。
- [ ] 仅提交本项。执行 `git add -- "${files[@]}" && git diff --cached --check -- "${files[@]}" && git commit -m "recovery: 固定跨端、整机与性能验收" -- "${files[@]}"`。

## T17 发布核验

- [ ] 每次合并跑 `cargo test --locked -p alephcore --features test-helpers --test work_continuity --test resume_coordinator_integration --test session_service_crash_recovery` 和 `cargo test --locked -p alephcore --lib -- session::tool_execution tasks::coordination workflow:: swarm::`。检查各测试集合非零且没有失败。运行 `qa/session_order/run.sh` 比较双后端，`just panel-tsx-test` 验证共享界面。
- [ ] 运行 `python3 qa/work_continuity/probe.py --matrix`。对输入、工具、投影、发布、删除、迁移、切换及恢复自身每个故障点至少连续重启两次。断网、无模型、Memory 关闭时仍可读。每次记录 seed、确认序列、服务端效果、拒绝原因和脱敏日志。每轮断言已确认项不丢、未知操作不重发、越权读取为零。
- [ ] 在独立 Gateway 与 Panel 跑 `python3 qa/work_continuity/acceptance.py --live`。覆盖两种存储、真实 RPC、停用能力、不同主体、重复审批、用户停止和切换远端。存档桌面与 Web 交互证据。命令失败、超时或跳过场景均不能计为通过。
- [ ] 定时运行 `python3 qa/work_continuity/bench.py --compare` 和带报告种子的随机故障矩阵。每组至少 5 次独立重复，报告原始分布与噪声，记录冷缓存控制方法、真实采样数、剖析栈和 I/O 计数。无法清缓存只报告热读。仅同等保证且收益超过波动时报告倍数。100 倍热点目标与同职责生产代码减半分别给出实测差距。
- [ ] 仅在隔离虚拟机和获准断电的专用设备执行整机试验。外部观察者在每个故障点记录已确认 ID、服务回执和机器配置，再分别强制关机、物理断电。重启对照读回集合。运行 `python3 qa/work_continuity/acceptance.py --release` 核对目标平台报告。缺设备时保留缺口并阻止该平台的断电保证发布，不在开发机模拟真实断电。
- [ ] 对照已批准设计 §1–8 清点证据、删除重复实现，验证引用。记录每个保留的兼容入口、未覆盖风险、失败原始样本和实际运行命令。确认 `git diff --check c94926606d` 无输出。
