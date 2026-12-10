# Team coordination implementation plan / 团队协作实施计划

> **For agentic workers** Use `superpowers:executing-plans` or `superpowers:subagent-driven-development`. Run each verification against its pinned checkout. / 使用上述技能执行，按固定检出验证每一步。

**Goal / 目标** Put coordinated tasks under Core's task domain, make pause, resume, and scheduler claim agree on committed state, and verify Teams and existing group contracts. / 将协调任务归入 Core 任务领域，让暂停、恢复和调度领取以同一提交状态为准，并验证 Teams 和现有各组契约。

**Architecture / 架构** `TaskControl` expresses manual intent. `SqliteCoordTaskStore` commits it under the current row and publishes the existing topic after commit. Team and transport adapters retain their authorization and wire shapes. / `TaskControl` 表达手动操作。任务库依据当前行提交，在提交后发布原有主题。团队和传输适配器沿用授权与协议形状。

**Tech stack / 技术栈** Rust, Tokio, rusqlite, Protocol v1, Node and Python QA. / Rust、Tokio、rusqlite、Protocol v1，以及 Node 和 Python 验收工具。

**Spec / 设计** [Team coordination design](../specs/2026-12-10-team-coordination-architecture-design.md).

## Global constraints / 全局约束

- Baseline `43523319232b3841ef4d7ed9b60b3feeb6856c50`. Record release hashes, source scope, and the exact fixture. / 记录固定基线的 release 哈希、源码统计范围和同版夹具。
- Keep Protocol v1 shapes, `teams.db`, `coord.db`, task IDs, topic names, authority checks, and Persona configuration, RPC and channel contracts. / 沿用协议形状、数据库、任务 ID、主题名、授权和 Persona 契约。
- TeamDispatcher owns intent-free execution policy. Capability Group derives admission from its existing config and providers. / 团队调度器持有确定性执行策略，能力组沿用配置与 Provider 准入。
- Maintain bilingual reference guidance. The report records unmeasured or missed targets explicitly. / 双语维护参考文档，报告明确量化目标的实测结果和证据缺口。

## Review focus / 复核重点

- A queued or stale claim must leave a committed pause and metadata intact. / 过期领取应保留暂停状态和 metadata。 Task 2.
- Old review-origin stamps must restore waiting-review and preserve unrelated metadata. / 旧评审来源标记应恢复待评审状态并保留其他 metadata。 Task 2.
- Foreign and missing IDs keep the same response shape on the RPC face. / 其他用户和缺失 ID 在 RPC 上保持相同拒绝形状。 Task 2.
- A task without a team stays readable through the appropriate Core store path. / 无团队任务通过适用的 Core 路径读取。 Task 3.
- Persona and Teams remain distinct across provider configuration, channel ingress, and restart. / Persona 和 Teams 在 Provider 配置、渠道入口和重启保持各自行为。 Tasks 1 and 4.

### Task 1. Freeze the baseline and reproducible workloads / 固定基线和可复跑负载

**Files / 文件** `qa/team_coordination/`, `qa/teamchat_rooms/`, `qa/nsh_s2_shell/`, and ignored baseline logs. / 复用现有验收夹具和忽略的基线日志。

**Interfaces / 接口** A release `aleph-server` path, fresh fixture state, output directory, and seeded workload. The runner records responses, committed results and elapsed time. / 使用 release 服务路径、隔离数据、证据目录和固定负载。

- [x] Record the pinned release artifact and count the six Rust source areas from the design. Confirmed 123 files and 51,681 physical Rust lines including colocated tests. / 已记录产物，基线共 123 个文件、51,681 行。
- [x] Run the existing Team Room and Teams workbench fixtures and exercise Persona start, continue, history and end through the actual Gateway, then cover `/groupchat` via the channel path. Keep captured outcomes. / 基线运行团队 Room、团队工作台和 Persona RPC、渠道操作，保存结果。
- [x] Build the smallest repeatable comparison runner for real task pause/resume, board reads, and confirmed Team Chat fan-out. Check data, event and return counts before timing is accepted. / 编写最小可重跑对照，计时前校验各路径的数据、事件和返回数量。

### Task 2. Commit task controls and claims against the current state / 依据当前状态提交任务控制和领取

**Files / 文件** `src/agents/swarm/tasks/{mod.rs,store/mod.rs,store/crud.rs,store/tests.rs}`, `src/builtin_tools/team/task_control.rs`, `src/gateway/handlers/teams/workflow.rs`, and `src/teams/dispatcher/schedule/mod.rs`.

**Interfaces / 接口** Add `TaskControl::{Pause, Resume}` and `CoordTaskStore::control_task(&self, id: &str, control: TaskControl) -> crate::error::Result<CoordTaskStatus>`. Use `CoordTaskStore::claim_scheduled_task(&self, selected: &CoordTask, claim: ScheduledClaim) -> crate::error::Result<Option<CoordTask>>` for a run or clarification. An accepted claim returns the committed task. / 新增强类型手动操作，用同一调度领取接口提交普通运行或澄清挂起，成功时返回已提交任务。

- [x] Reproduce claim-after-pause and stale-pause-after-claim before the fix. Use the same store mutations and fix their execution order. Assert final status, lock and metadata in the probe and observer effects in the permanent regression. / 固定两种执行顺序，在修复前通过任务库复现并断言状态、锁与 metadata，在回归测试中断言观察副作用。
- [x] Implement `control_task` and `claim_scheduled_task` with transaction-local status checks. Use existing row decoding and notification. Drop the connection guard before publishing. Preserve the legacy resume response status, including dependency-derived board status. / 事务内做状态校验，复用行解码与事件发布，释放连接锁再通知，兼容返回状态与依赖派生状态。
- [x] Replace both interfaces' pause/resume decision logic and wire successful claims into the dispatcher. Preserve the authorization boundary, RPC error codes and accepted task states. Verify idempotence, parked review, unrelated metadata, two claimers, foreign IDs and both operation orders. / 工具与 RPC 共用暂停恢复逻辑，调度执行已提交的领取结果。保留授权边界、RPC 错误码和可接受状态，验证幂等、旧评审挂起、其他 metadata、双领取、外部任务 ID 与两种执行顺序。
- [x] Run the Core library test executable with the task-control, coordination store and Teams filters. Commit the verified changes. / 运行 Core 库测试程序的任务控制、任务库和 Teams 定向测试后提交。

### Task 3. Move coordinated tasks to the task domain / 将协调任务迁入任务领域

**Files / 文件** Move `src/agents/swarm/tasks/` to `src/tasks/coordination/`. Modify `src/tasks/mod.rs`, `src/agents/mod.rs`, and checked-in callers. / 移动模块并更新所有仓库内调用方。

**Interfaces / 接口** `alephcore::tasks::coordination::{CoordTaskStore, CoordTask, ...}` replaces the old Rust import. SQLite tables and public Protocol v1 names keep their stable identity. / 用新 Rust 路径接入，沿用 SQLite 及协议名。

- [x] Update every Rust caller in one move. The release build compiles the Core library and `aleph-server`. The tracked-source search found zero production `agents::swarm` references. / 同一批迁移调用方。release 构建编译 Core 库及 `aleph-server`，现行源码旧导入为零。
- [x] Run coordination, workflow materialization, task settlement and wakeup tests against the moved module. Verify a database created by the baseline opens in the candidate and preserves task IDs and replay cuts. / 定向验证任务库、Workflow、结算和唤醒，并读取由基线创建的数据库。

### Task 4. Verify, measure, and publish current Reference guidance / 验证、实测和更新现行 Reference

**Files / 文件** `docs/reference/{FEATURE_LOCATOR,MULTI_AGENT_SYSTEM,SUBSYSTEM_ROUTING,ARCHITECTURE,GATEWAY}.md` and a bilingual receipt under `docs/superpowers/runs/`.

**Interfaces / 接口** Consume the release baseline and candidate binaries and the same verification driver. / 使用前后 release 产物和同一验证驱动。

- [x] Compare five interleaved release boots per side. Keep per-run latency, error and write receipts. Probe the transport contribution with the same candidate binary and keep physical line counts separate. / 每侧五次交替启动，保存延迟、错误与实际写入回执。固定候选二进制对照传输贡献，另计物理行数。
- [x] Exercise the no-provider path, Persona compatibility, Capability Group lifecycle, Team Room, workspace, and the current session wakeup path. / 实测无 Provider、Persona 兼容、能力组生命周期、团队 Room、工作台与当前会话唤醒。
- [x] Update current Reference with actual code and test anchors. Run `python3 scripts/doc_wiring_audit.py`, compare the baseline report, and verify all new links. Write the measured results and unresolved findings into the bilingual receipt. / 更新 Reference，跑现有连线检查，复核新增链接并记录实证及待解事项。
