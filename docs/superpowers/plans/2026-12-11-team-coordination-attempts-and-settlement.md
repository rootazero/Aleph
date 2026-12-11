# 持久领取与 Workflow 结算实施计划 / Durable Claims and Workflow Settlement Implementation Plan

> **给执行者 / For agentic workers.** 使用 `superpowers:executing-plans` 逐项执行。只有任务可独立交付，或独立审阅有明确收益时，才用 `superpowers:subagent-driven-development`。 / Execute task by task with `superpowers:executing-plans`. Use `superpowers:subagent-driven-development` only for independent deliverables or a distinct review.

**目标 / Goal.** 让任务结算和评审只能作用于被授权的执行尝试，并让 Workflow 完成判定覆盖完整任务图。 / Bind settlement and review to the authorized attempt and evaluate Workflow completion across every step.

**架构 / Architecture.** 由 SQLite 在领取事务内分配持久 ID，运行、结算、评审和解锁沿用同一身份。Workflow 使用按运行分批、按运行读取完整任务状态的独立查询。两条路径可分别提交与回归。 / Allocate a durable ID in the SQLite claim transaction and carry it through run history, settlement, review, and lock release. Give Workflow a separate query that batches run IDs and reads each run completely. Verify and commit the two changes independently.

**技术栈 / Tech stack.** Rust、Tokio、rusqlite、现有 Core CI 和 Python QA 探针。 / Rust, Tokio, rusqlite, existing Core CI, and the Python QA probe.

**依据 / Specification.** 从 `main` 上包含 `d63232d75c` 的检出开始。以开工时实际 `main` 快照作 A/B 基线。 / Start from a checkout of `main` containing `d63232d75c`. Use the actual starting `main` revision as the A/B baseline. [第二轮验收 / Pass 2 evidence](../runs/2026-12-11-team-coordination-pass2.md) · [团队边界 / Team ownership](../../reference/MULTI_AGENT_SYSTEM.md#collaboration-and-capability-ownership--协作与能力归属) · [架构红线 / Architecture redlines](../../reference/REDLINES.md)

## 全局约束 / Global constraints

- 从 `main` 在仓库 `.worktrees/` 下创建命名分支和隔离 worktree。保存实际基线 SHA，子代理使用只读检出或各自隔离写入。 / Branch from `main` in a named worktree beneath `.worktrees/`. Record the actual baseline SHA. Use read-only or separate worktrees for agents.
- 沿用 `coord.db`、团队作用域、现有 RPC 与 Tool 契约、Capability Group 和 Persona 兼容入口。将新的尝试身份留在 Core 内部，验证旧记录和现有序列化。 / Preserve `coord.db`, team scope, existing RPC and tool contracts, Capability Group, and Persona compatibility. Keep attempt identity inside Core and verify legacy records and current serialization.
- 事务提交后才发布成功事件。失败、陈旧调用及重放不能产生额外的任务状态事件、产物或重试定时器。外部渠道的发送失败与重试继续遵循当前可观察语义。 / Publish success events after commit. Failed, stale, and replayed calls must produce no extra task-state events, artifacts, or retry timers. Preserve existing observable channel delivery failure and retry behavior.
- 以可复现的原生测试与实际查询计划决策。上一轮本机内存保护中止了原生测试构建和测试目标类型检查。单作业并保留保护线。如仍受限，独立报告原生门禁和通过的存储探针，安排有资源的 CI 验证。 / Base decisions on reproducible native tests and query plans. Pass 2 hit the local memory guard during native test code generation and type checking. Build serially with a memory guard. If constrained, report the native gate separately from passing storage probes and verify on adequately provisioned CI.

## 开工基线 / Starting baseline

在仓库根、`main` 工作区干净时执行。若目标路径已存在，先验证状态和 SHA，再复用或另选本轮路径。 / Run from the repository root with a clean `main`. Verify an existing path and revision before reusing it or choosing another path for this pass.

```sh
base=$(git rev-parse main)
git merge-base --is-ancestor d63232d75c "$base"
git worktree add -b refactor/team-coordination-pass3 .worktrees/team-coordination-pass3 "$base"
git worktree add --detach .worktrees/team-coordination-pass3-baseline "$base"
```

## 审阅重点 / Review focus

| 场景 / Scenario | 验收 / Acceptance |
|---|---|
| 同执行者、同一秒重新领取 / Same agent and same second | 后继状态和锁保持有效，旧尝试只可结束自己的运行记录。 / The successor status and lock survive, while the old worker may close only its own run row. |
| TTL 解锁、崩溃重启、迁移前待审批 / TTL unlock, restart, pre-migration review | 未被继承的长任务仍可正常结算。恢复能识别并处理旧运行。迁移前已完成的待评审运行仍可审批。 / A long task with no successor can settle. Recovery handles old runs. Finished pre-migration runs awaiting review stay reviewable. |
| 取消、重跑或双评审与批准交错 / Cancel, retry, or competing reviews | 一次事务决定胜负，旧评审无法修改后继运行。 / One transaction decides the winner and the stale review cannot mutate a successor. |
| 10,001 步、跨分页及损坏的旧 metadata / 10,001 steps, pagination, malformed legacy metadata | 完成判定看到唯一未结算步骤。旧脏行可诊断且不会使其他运行停止扫描。 / Completion sees the sole unsettled step. Malformed legacy rows are diagnosable and do not block other runs. |
| 重新打开、通知失败、渠道回退 / Reopen, delivery failure, fallback | 恢复原有重发和去重语义。同一运行的一份快照驱动完成判定、摘要和选择通知标记。 / Preserve existing resend and deduplication semantics. One run snapshot drives completion, summary, and selection of the notification marker. |

## 任务 1 · 确立失败基线 / Task 1 · Capture failing baselines

**入口 / Files.** `qa/team_coordination/store_probe.py`、`qa/team_coordination/store_probe/src/boundaries.rs`、`src/tasks/coordination/store/tests.rs` 和 `src/teams/dispatcher/schedule/settle.rs` 的测试。 / Use those replay and test entry points.

- [ ] 先用第二轮原始基线 `598700fb11` 和候选 `d63232d75c` 核对原探针，并保存 `summary.json` 和 `candidate-boundaries.json`。原脚本期望三个旧竞态在基线复现，双方使用不同接口。随后调整本轮 QA 驱动，让起点 `main` 与新候选均使用第二轮之后的接口，对三个已修竞态两侧要求零复现，并单独比较本轮三个边界。 / First replay the original probe with legacy baseline `598700fb11` and candidate `d63232d75c`, retaining both JSON files. The original script uses different interfaces and expects the old races on the legacy side. Adapt the new QA driver to compare the starting `main` with the new candidate on post-pass-2 interfaces. Require zero recurrences of the three fixed races on both sides and compare the three new boundaries separately.
- [ ] 让两连接交错可控。在旧快照和后继快照中固定同秒，再断言陈旧写入、陈旧解锁和评审覆盖。构造前 10,000 行已结算、最后一行待执行的 Workflow。 / Stage both SQLite connections deterministically. Make both snapshots share the timestamp and assert stale outcome, stale unlock, and review overwrite. Place the sole pending step beyond the first 10,000 rows.
- [ ] 按当前行为记录基线，标注存储、Core 调度器、Gateway 或渠道证据的实际层级。 / Record baseline behavior and label the actual boundary exercised by each receipt.

```sh
# Run from the pass-2 commit checkout, with the original baseline worktree.
python3 qa/team_coordination/store_probe.py --baseline ../team-coordination-pass2-baseline --output .superpowers/team-pass3/original-pass2-replay
```

## 任务 2 · 持久化领取并原子结算 / Task 2 · Persist claims and settle atomically

**文件 / Files.** `src/tasks/coordination/{mod.rs,store/{schema,crud,runs,locks,mod,tests}.rs}`，`src/teams/dispatcher/schedule/{mod,select,failure,reclaim}.rs`，以及 `src/teams/dispatcher/clarify.rs` 中共享领取的调用点。 / Use the store and dispatcher files plus shared claim callers in clarification.

**拟定接口 / Proposed interface.** 在 Core 定义 `ClaimId` 和内部领取结果 `ClaimedTask`。`claim_scheduled_task` 返回 `Result<Option<ClaimedTask>>`。`settle_scheduled_run(&self, claim: &ClaimedTask, outcome: ScheduledRunOutcome) -> crate::error::Result<SettlementDisposition>` 返回已应用或陈旧。集中校验 ClaimId 的路径也服务回收和澄清。 / Define `ClaimId` and internal `ClaimedTask`. Return it from `claim_scheduled_task`. The proposed settlement operation reports whether the claim was applied or stale. Reuse its identity checks for reclaim and clarification.

- [ ] 增加失败回归 `successor_claim_survives_same_second_stale_settlement`、`expired_lock_preserves_the_current_attempt`、`stale_cleanup_cannot_release_successor`。断言运行记录、结果和事件次数。 / Add the named failing regressions and assert run history, result, and event count.
- [ ] 设计增量迁移。优先考虑在 `coord_tasks` 增加可空的当前领取 ID，并将执行型领取 ID 复用为 `coord_task_runs.id`。由同一事务写入领取和运行行。澄清可使用同类型令牌，但保持原来的运行历史语义。先验证迁移幂等和旧数据，再确定字段名及投影。 / Prefer a nullable claim ID in `coord_tasks` and reuse it as the run-row ID for execution claims. Write claim and run row together. Clarification can use the same token type with its existing history semantics. Prove idempotent migration and old-data behavior before finalizing the projection.
- [ ] 统一经过一条按 ID 校验的结算路径。先计算运行结果和 schema 校验，再把运行行、任务状态和匹配的解锁写入同一事务。仅 TTL 解锁时保持尝试身份。重试、回收、取消后的终态和后继领取按测试明确失效规则。旧执行者如要结束自身历史行，只允许按自己的 ID 写入，禁止任务副作用。 / Compute the outcome and validate its schema before the transaction. Update run history, task status, and matching lock together. A TTL-only unlock preserves identity. Pin invalidation rules for retry, reclaim, cancellation, and succession with tests. A stale worker may close only its own history row, without task side effects.
- [ ] 覆盖升级时的运行中、等待澄清、待审批与已归档记录，并在两连接及 dispatcher 回收路径重跑。删除迁移后无调用的按持锁者清理及分离的最终判断，保留有现存调用的接口。 / Exercise in-flight, parked, reviewable, and archived rows across upgrade, two connections, and dispatcher reclaim. Remove superseded owner-only cleanup and split finalization checks once callers are migrated.
- [ ] 通过下方原生存储和调度器门禁，提交独立变更。 / Pass the storage and dispatcher gates below, then commit this change independently.

## 任务 3 · 评审判决与任务状态同事务 / Task 3 · Commit review and task transition together

**文件 / Files.** `src/tasks/coordination/store/{runs,crud,tests}.rs`、`src/tasks/coordination/mod.rs`、`src/gateway/handlers/teams/workflow.rs`、`src/builtin_tools/team/task_review.rs`。 / Change the store and both adapters.

**拟定接口 / Proposed interface.** `review_task_attempt(&self, expected: ReviewTarget, decision: TaskReviewDecision) -> crate::error::Result<ReviewDisposition>`。`ReviewTarget` 要绑定任务 ID、期望状态及精确运行 ID，`ReviewDisposition` 区分应用、陈旧与无可审运行。 / Bind the task ID, expected state, and exact run ID. Distinguish applied, stale, and unavailable review targets.

- [ ] 增加 `review_cancel_interleaving_has_one_winner`、`review_cannot_stamp_a_successor_run`、`legacy_waiting_review_remains_reviewable`。覆盖取消夹在两笔旧写入之间、批准与拒绝竞争、批准与重跑竞争。 / Add the named regressions for cancellation between the old writes, approval racing rejection, and approval racing retry.
- [ ] 在同一事务中读取指定运行、验证其属于任务且可评审、核对当前尝试及状态、写判决和任务转换。旧数据库无 ClaimId 时，基于已经结束的明确运行 ID 和事务中的任务快照定义迁移路径。 / Verify the exact run, its ownership, its eligibility, and the current task state inside the transaction. Write the verdict and transition together. Base compatibility for existing rows on a specific finished run ID and the transactional task snapshot.
- [ ] 让 Gateway 与 Tool 复用新入口。保留来源、grounding 和 reviewer 授权检查。只在提交成功后写评审评论及发布现有事件。对陈旧结果保留可辨识响应并覆盖两个适配器。 / Route both adapters through the operation, keeping source, grounding, and reviewer admission checks. Write comments and emit existing events after success. Cover observable conflict responses on both adapters.
- [ ] 回放评审竞态并确认基线可复现、候选拒绝旧判决。通过门禁，独立提交。 / Replay staged races, confirm baseline reproduction and candidate rejection, then commit separately after verification.

## 任务 4 · 按 Workflow 运行读取完整结算输入 / Task 4 · Load complete Workflow settlement input

**文件 / Files.** `src/tasks/coordination/{mod.rs,store/{schema,crud,mod,tests}.rs}`、`src/teams/dispatcher/schedule/settle.rs`。核对 `src/workflow/compile.rs` 的 metadata 键与 `coord_workflow_runs` 的用途。 / Verify the Workflow metadata keys and the existing run registry semantics.

**拟定接口 / Proposed interface.** `list_workflow_settlement_run_ids(&self, after: Option<&str>, limit: NonZeroUsize) -> crate::error::Result<Vec<String>>` 与 `load_workflow_settlement_run(&self, run_id: &str) -> crate::error::Result<Option<WorkflowSettlementSnapshot>>`。批次限制应用于运行 ID。每份快照完整覆盖该运行的调度步骤、状态及通知判断所需数据。 / Limit run-ID batches and load a complete snapshot of dispatcher steps and notification state for each selected run.

- [ ] 增加 `settlement_sees_pending_step_beyond_general_list_cap`、`settlement_pages_complete_runs_in_stable_order`、`settlement_handles_legacy_rows_and_malformed_metadata`，以及渠道发送失败和 reopen 的 Dispatcher 验证。 / Add the named regressions plus dispatcher verification for failed channel delivery and reopen.
- [ ] 用 `EXPLAIN QUERY PLAN` 和实测比较旧扫描与按运行查询。优先验证可兼容旧行、对非法 JSON 安全的 `workflow_run_id` 表达式索引。已有 `coord_workflow_runs` 注册表用于创建去重，若要用它分页，先证明它覆盖旧数据或有可验证的补录。 / Compare using `EXPLAIN QUERY PLAN` and timings. First evaluate a legacy-compatible, invalid-JSON-safe expression index on `workflow_run_id`. The existing registry deduplicates creation. Use it for paging only after proving coverage or a tested backfill.
- [ ] 用稳定游标分批读取运行 ID，单次事务或同一查询快照得出该运行的状态、摘要输入与标记来源。用现有 `is_settled()` 判定语义。保留交互来源过滤、渠道回退、重开及送达失败重试。验证分页、重试和取消交错。 / Page run IDs using a stable cursor. Derive status, summary input, and marker provenance in one read snapshot per run. Preserve `is_settled()` semantics, interactive origin filtering, fallback, reopen, and resend after failure. Verify cancel and retry interleavings.
- [ ] 复测 10,001 行，有待执行时不发送，最后一步结算后可发送一次。确认通用任务列表的现有上限和调用方语义仍成立。通过门禁，独立提交。 / Prove zero delivery with one pending step and one delivery after final settlement. Verify the general list still honors its current contract. Commit after the gates pass.

## 任务 5 · 验收与交接 / Task 5 · Verify and document

- [ ] 同机同配置交替跑基线与候选。记录领取与结算、评审写入、普通与大 Workflow 扫描的样本数、p50、p95、失败数及查询计划。按产品、测试和 QA 分开记行数，用实测报告目标达成情况。 / Alternate baseline and candidate on the same host and configuration. Record sample sizes, p50, p95, failures, and query plans for claim, settle, review, and small and large Workflow scans. Separate product, test, and QA line counts and report the measured results.
- [ ] 保留现有三类第二轮回归，将三个边界探针从观察数据提升为自动断言。通过相应的 CI 目标。对确有资源限制的原生目标如实记录。 / Keep the three pass-2 regressions and turn the three boundary observations into automated assertions. Pass relevant CI targets and report resource-limited native runs accurately.
- [ ] 刷新 Graphify 和 Feature Locator，校对 `docs/reference/{ARCHITECTURE,GATEWAY,MULTI_AGENT_SYSTEM,SUBSYSTEM_ROUTING}.md` 中受影响的入口和权责。用双语验收报告链接可重放命令和原始回执，逐项核对新增文档问题。 / Refresh Graphify and Feature Locator. Update affected reference entries and link runnable evidence from a bilingual report. Compare documentation findings against the baseline.

```sh
cargo check --locked -j 1 -p alephcore --lib
cargo test --locked -j 1 -p alephcore --lib tasks::coordination
cargo test --locked -j 1 -p alephcore --lib teams::dispatcher
cargo test --locked -j 1 -p alephcore --test teams_kanban_e2e
just check-event-wiring
just check-doc-wiring
git diff --check
```

门禁还应运行任务 3 新增的 Gateway、Tool 用例和任务 4 的通知夹具。仓库审计使用同基线逐条比较，保留对现有告警的可见性。 / Also run the new Gateway and tool cases from Task 3 and the notification fixture from Task 4. Compare repository audit findings entry by entry with the starting baseline.
