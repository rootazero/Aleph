# Team coordination pass 3 / 团队协作第三轮

The starting `main` was `27c4be50b546b140d4b0dd936ac632d53d976fed`, which contains `d63232d75c`. Work stayed on `refactor/team-coordination-pass3` under `.worktrees/team-coordination-pass3`. The durable attempt and review change is `45656fed93`, the Workflow snapshot change is `5ecea48c70`, and the review follow-ups are `d7e4b8d553` and `f5b7e1bc76`. Test-only commit `92d00a27ac` ports the Kanban and run-history coverage to claims. Handoff history compatibility is in `2fab6eee0f`. / 开工 `main` 为 `27c4be50b546b140d4b0dd936ac632d53d976fed`，包含 `d63232d75c`。实施在 `.worktrees/team-coordination-pass3` 内的 `refactor/team-coordination-pass3`。持久领取及评审提交为 `45656fed93`，Workflow 快照为 `5ecea48c70`，审阅补强为 `d7e4b8d553` 和 `f5b7e1bc76`。测试提交 `92d00a27ac` 将 Kanban 和运行历史回归迁至领取入口。恢复提示的历史兼容补强为 `2fab6eee0f`。 [Plan / 计划](../plans/2026-12-11-team-coordination-attempts-and-settlement.md) · [Pass 2 / 第二轮](2026-12-11-team-coordination-pass2.md)

## Ownership and implementation / 权责与实现

- Teams holds identity, roster, and access. Teams, Workflow, and session wakeups use the Core coordination store. Capability Group holds the desired composition of Providers. Persona remains accessible through `group_chat.*` and `/groupchat`. Public operations use the existing Capability contracts and Gateway methods. / Teams 管身份、成员与访问。Teams、Workflow 和会话唤醒共用 Core 协调任务库。Capability Group 管 Provider 的启停组合。Persona 继续经 `group_chat.*` 和 `/groupchat` 访问。公开操作沿用现有 Capability 契约和 Gateway 方法。 [Ownership / 权责](../../reference/MULTI_AGENT_SYSTEM.md#collaboration-and-capability-ownership--协作与能力归属)
- A claim transaction allocates an ID, acquires the lock, and creates the run row for execution claims. The member run uses that ID. Settlement closes the run and applies the task outcome and lock release together. TTL unlock preserves identity. Stale outcomes can close only their own run, with no task transition, dependent wakeup, or work artifact. The recovery sweep and member cancellation identify exact runs. / 领取事务分配 ID、加锁，并为执行型领取创建运行行。成员执行使用同一 ID。结算同时关闭运行、转换任务并释放锁。TTL 解锁保留身份。陈旧结果只能关闭自己的运行，不能转换任务、唤醒下游或写结算产物。孤儿清理和成员取消均定位精确运行。 [Task writes / 任务写入](../../../src/tasks/coordination/store/crud.rs) · [Dispatcher / 调度器](../../../src/teams/dispatcher/schedule/mod.rs)
- Gateway approval and rejection, `workflow_step_review`, and `task_review` share one transaction. It verifies the exact run and the observed task before storing the verdict and transition. An ended attempt or an explicit member submission is reviewable. A legacy half-written verdict can complete with the same decision and original reviewer. A member who exits after `task_submit` can still record the outcome of that attempt. / Gateway 批准和拒绝、`workflow_step_review` 与 `task_review` 共用同一事务。事务核对精确运行和任务快照，再提交判决与转换。已结束的尝试或成员显式提交的尝试可以评审。迁移前只写了一半的判决可按同一决议补完，并保留原评审者。成员在 `task_submit` 后退出时，仍可记录该次运行的结果。 [Run review / 运行评审](../../../src/tasks/coordination/store/runs.rs) · [Gateway test / Gateway 回归](../../../src/gateway/handlers/teams/tests.rs) · [Submission / 提交](../../../src/builtin_tools/team/task_submit.rs)
- The sweep pages run IDs and derives step status, summary input, and marker provenance from complete single-query snapshots. It re-arms reopened runs before waiting for any channel and re-reads each eligible run before sending. The previous general-list cap remains available to its callers. Delivery failures retain in-process suppression, restart retry, and team-topic fallback. Channel delivery and writing the durable marker are separate operations, so interruption after a successful send and before its marker can still cause a resend on restart. / 扫描按运行 ID 分页，从单查询完整快照导出步骤状态、摘要输入和通知标记。等待渠道之前先处理已经重开的运行，实际发送前再次读取符合条件的运行。通用列表保留原上限。发送失败继续遵循进程内抑制、重启后重试和团队主题回退。渠道送达与持久标记分开提交，发送成功后、写标记前中断时，重启仍可能补发一次。 [Run snapshots / 运行快照](../../../src/tasks/coordination/store/workflow_settlement.rs) · [Notification sweep / 通知扫描](../../../src/teams/dispatcher/schedule/settle.rs)

## Correctness / 正确性

| Replay / 回放 | Starting `main` / 开工基线 | Candidate / 候选 |
|---|---:|---:|
| Independent patch loses the first write / 独立 metadata 更新覆盖第一次写入 | 0 / 600 | 0 / 600 |
| Late task result overwrites cancellation / 迟到结算覆盖取消 | 0 / 600 | 0 / 600 |
| Stale manual retry disturbs its successor / 旧手动重试改动后继领取 | 0 / 600 | 0 / 600 |
| Same owner and second, stale settlement writes / 同秒同执行者的陈旧结算写入 | 600 / 600 | 0 / 600 |
| Same owner and second, stale cleanup unlocks / 同秒同执行者的陈旧清理解锁 | 600 / 600 | 0 / 600 |
| Late approval overwrites cancellation / 迟到审批覆盖取消 | 600 / 600 | 0 / 600 |
| 10,001 steps, deliveries with one step pending / 10,001 步仍有一步待执行时送达次数 | 1 | 0 |
| 10,001 steps, total after final settlement and repeated sweeps / 最后一步完成并重复扫描后的累计送达次数 | 1 | 1 |
| Steps in delivered summary / 实际发送的摘要步数 | 10,000 | 10,001 |
| Extra deliveries on reopening the database / 重开数据库后的重复送达次数 | 0 | 0 |
| Successful restart retry after transport failure / 渠道失败后重启成功补发次数 | 1 | 1 |
| Team topic fallback / 团队主题回退次数 | 1 | 1 |

The store cases use two SQLite connections. The same-second regression pins both claim timestamps in the unit test, and the paired release probe separately verifies all timed interleavings used matching timestamps. The Workflow replay uses production dispatcher settlement and SQLite with a recording transport and team-topic adapter. The replay includes a blocked send and a second reopened run that completes while the channel is blocked. / 存储回放使用两个 SQLite 连接。单测固定两次领取的时间戳，release 探针另行核对所有同秒样本的两个时间戳一致。Workflow 回放使用生产调度器结算及 SQLite，并替换为可记录的渠道和团队主题适配器。回放覆盖前一渠道发送阻塞时，后一重开运行完成的交错。 [Storage tests / 存储单测](../../../src/tasks/coordination/store/tests.rs) · [Workflow store tests / Workflow 存储单测](../../../src/tasks/coordination/store/workflow_settlement/tests.rs) · [Workflow recorder / Workflow 记录夹具](../../../qa/team_coordination/workflow_probe.rs)

Independent review added four executable schedules. The three store regressions failed against `5ecea48c70` before the follow-up. The earlier Workflow branch delivered one summary in the blocked-channel case. The starting baseline and final candidate each delivered both expected summaries. / 独立审阅提出四个可执行交错。补强前的 `5ecea48c70` 未通过新增的三个存储回归。旧 Workflow 候选在渠道阻塞夹具中只送达一条。开工基线和最终候选都送达两条预期摘要。

| Review finding / 审阅发现 | Regression / 回归 |
|---|---|
| A member submits before its process exits / 成员先交接再退出 | `submitted_attempt_keeps_its_finished_run_reviewable` |
| An old verdict was persisted before the task transition / 迁移前只写入判决 | `resumes_a_legacy_review_that_wrote_only_the_verdict` |
| A pause request arrives before the failure and retry settle / 暂停意图先于失败与重试结算 | `normal_retry_can_settle_after_workflow_pause_intent` |
| A running send delays processing a separate reopened run / 前一运行发送阻塞，另一运行重开 | `replay_reopen_while_other_send_is_blocked` |

The failed store run is in `review-storage-reproduced/baseline-tests.log`. The blocked-channel failure is in `review-workflow-before.log`. / 存储失败见 `review-storage-reproduced/baseline-tests.log`。渠道阻塞造成的漏通知见 `review-workflow-before.log`。

The Kanban regression exercises the public Core store entry point. It verifies that stale selection leaves run history empty and the new assignee's claim creates a running attempt. The Core library regression checks ordered failure, timeout, and success records through real claim and settlement transactions. / Kanban 回归走 Core 的公开存储入口，验证陈旧快照留下空历史、新负责人领取后产生运行记录。Core 库回归通过真实领取和结算事务检查同秒内按序记录失败、超时与成功。 [Kanban test / Kanban 测试](../../../tests/teams_kanban_e2e.rs)

Claiming now creates the run row before the member's handoff is built. The recovery query uses the current claim's insertion order as its upper bound before applying the history cap. The replay reproduced recovery text on a first launch before the fix. After the fix, the first launch has no recovery section, and a retry sees the previous error and partial output under attempt 2. A stale handoff excludes successor runs. / 领取现在先写入运行行，再构造成员交接提示。恢复查询以当前领取的写入顺序为上界，再应用历史上限。修复前首次启动也出现了恢复提示。修复后首次启动没有恢复段，重试显示为第 2 次并带上前次错误和未完成产出。陈旧交接排除后继运行。 `handoff-attempt-replay/{before,after}.log` [Handoff tests / 交接测试](../../../src/teams/dispatcher/handoff.rs)

## Latency and query plans / 延迟与查询计划

The paired probes alternate release processes on one Linux host with an Intel Core i9-13900H, 18 logical CPUs, and bundled SQLite. Other verification ran on the same host, so the report retains each process median and compares the spread. / 两套探针在同一台 Intel Core i9-13900H、18 个逻辑 CPU 的 Linux 主机上交替运行 release 进程，SQLite 随探针构建。主机同时运行其他验证，因此保留逐进程中位数并比较波动范围。

The attempts probe warms up with 100 writes per process and uses 1,000 timed writes per operation. Its baseline includes the separate run history write and finalization reads; both sides include the review target read. The Workflow probe warms up with three sweeps and uses 25 timed sweeps per process. It measures store and dispatcher computation on open runs and records query plans outside the timed window. Malformed baselines measure an aborted scan. / 领取探针每进程预热 100 笔，每路径记录 1,000 笔。基线含分开的运行历史写入和结算预读，评审两侧均含目标读取。Workflow 每进程预热 3 次、计时 25 次，测量未结束运行的存储与调度器计算，查询计划在计时窗口之外记录。含损坏数据的基线只记录扫描失败所需时间。 [Store replay / 存储回放](../../../qa/team_coordination/store_probe.py) · [Workflow replay / Workflow 回放](../../../qa/team_coordination/workflow_probe.py)

| Storage operation / 存储操作 | Samples per side / 每侧样本 | Baseline p50 / p95 (µs) | Candidate p50 / p95 (µs) | Failures / 失败数 |
|---|---:|---:|---:|---:|
| Metadata patch, with read / 含预读的 metadata 更新 | 6,000 | 124.883 / 264.149 | 155.777 / 240.400 | 0 → 0 |
| Claim and open run / 领取并创建运行 | 6,000 | 204.500 / 390.202 | 213.210 / 319.293 | 0 → 0 |
| Run and task settlement / 运行及任务结算 | 6,000 | 314.957 / 597.202 | 163.888 / 254.513 | 0 → 0 |
| Review and task transition / 评审及任务转换 | 6,000 | 211.623 / 414.086 | 220.582 / 334.456 | 0 → 0 |

Settlement p95 improved by 2.35×. Across the six process pairs, settlement medians ranged from 268.005 to 350.476 µs before and from 152.600 to 177.114 µs after. The baseline reads run history and current task and releases the lock separately. The candidate closes the run and transitions the task within one write. Metadata patch, claim, and review had higher medians and lower p95s. / 结算 p95 提速 2.35 倍。六组进程中，结算中位数分别在 268.005–350.476 µs 和 152.600–177.114 µs。基线读取运行历史、任务现态并独立解锁，候选在一次写事务中关闭运行并转换任务。metadata 更新、领取和评审的中位数升高，p95 下降。

Representative attempt and settlement updates use the task and run primary-key indexes on both sides. Baseline review first resolves the latest run through `idx_coord_task_runs_task`. Candidate review updates the exact run through `sqlite_autoindex_coord_task_runs_1`. The store receipts are in `delivery-claims/summary.json` and `delivery-claims.log`. / 代表性的领取与结算 SQL 两侧均使用任务和运行主键索引。基线评审通过 `idx_coord_task_runs_task` 先选择最近运行。候选通过 `sqlite_autoindex_coord_task_runs_1` 更新明确运行。存储回执见 `delivery-claims/summary.json` 和 `delivery-claims.log`。

| Workflow sweep / Workflow 扫描 | Samples per side / 每侧样本 | Baseline p50 / p95 (ms) | Candidate p50 / p95 (ms) | Failures / 失败数 |
|---|---:|---:|---:|---:|
| Small / 小库 | 150 | 0.272 / 0.469 | 0.351 / 0.588 | 0 → 0 |
| Large / 大库 | 150 | 57.578 / 64.446 | 59.279 / 66.756 | 0 → 0 |
| Small plus invalid JSON / 小库含非法 JSON | 150 | 0.181 / 0.311 | 0.319 / 0.419 | 150 → 0 |
| Large plus invalid JSON / 大库含非法 JSON | 150 | 35.022 / 40.322 | 56.859 / 67.141 | 150 → 0 |

The large sweep performed one general-list scan on the baseline. The candidate used two run-ID pages and 130 lookups. The large-run medians spanned 51.606–60.610 ms on the baseline and 56.454–61.379 ms on the candidate. The distributions overlap, and the candidate's pooled large-run p50 and p95 were higher in this replay. The malformed cases compare a failed scan with a completed sweep. A separate overflow fixture confirmed one run could fail decoding while a different legacy run still notified. / 大库基线执行一次通用列表扫描。候选执行两页运行 ID 查询及 130 次按运行读取。大库每进程中位数范围分别为 51.606–60.610 ms 和 56.454–61.379 ms，两侧区间重叠。本次回放的候选大库合并样本 p50 和 p95 均较高。损坏夹具两侧分别计量扫描失败和完整扫描。另一个数值溢出夹具确认，单个运行解码失败时，其他历史运行仍能发送通知。

| Same candidate, large Workflow / 同一候选的大库索引对照 | Samples / 样本 | p50 / p95 (ms) | Failures / 失败数 |
|---|---:|---:|---:|
| Expression index removed / 移除表达式索引 | 50 | 1,041.545 / 1,154.655 | 0 |
| Expression index present / 使用表达式索引 | 50 | 57.591 / 66.141 | 0 |

The ablation uses the same query and fixture in both cases. Without the index, SQLite scans `coord_tasks` to page run IDs and scans the task table's primary-key index for each snapshot. With it, SQLite reports `SEARCH coord_tasks USING INDEX idx_coord_tasks_workflow_settlement (<expr>>?)` for paging and `SEARCH t USING INDEX idx_coord_tasks_workflow_settlement (<expr>=?)` for snapshots. The measured p95 improvement was 17.46× in this index comparison. The 100× baseline-to-candidate target was not reached. Per-process ranges and complete traced SQL are in `delivery-workflow/summary.json` and the adjoining raw JSON. / 移除索引前后运行同一查询和夹具。无索引时，SQLite 扫描 `coord_tasks` 生成运行页，并通过任务表主键索引遍历每个快照。有索引时，分页和快照分别使用表达式索引的范围查找与等值查找。该索引对照 p95 提速 17.46 倍。开工基线到候选未达 100 倍目标。逐进程范围和实际 SQL 见 `delivery-workflow/summary.json` 及同目录原始 JSON。

## Code size / 代码量

| Scope / 范围 | Starting `main` / 开工基线 | Candidate / 候选 | Delta / 差值 |
|---|---:|---:|---:|
| Product Rust in changed files / 改动文件中的产品 Rust | 11,183 | 11,174 | −9 (−0.080%) |
| Test Rust in changed files / 改动文件中的测试 Rust | 11,936 | 12,815 | +879 |
| Changed QA files / 改动 QA 文件 | 604 | 1,322 | +718 |
| Product Rust across six coordination areas / 六个相关范围的产品 Rust | 49,795 | 49,807 | +12 (+0.024%) |
| Test Rust across six coordination areas / 六个相关范围的测试 Rust | 40,083 | 40,906 | +823 |

The six areas are `src/teams`, `src/tasks/coordination`, `src/group_chat`, `src/workflow`, `src/capability`, and `src/gateway/handlers/teams`. The census counts physical lines. It classifies dedicated test files and Rust syntax nodes annotated for tests separately. The code halving target was not reached. See `line-counts-delivery.json`. / 六范围为 `src/teams`、`src/tasks/coordination`、`src/group_chat`、`src/workflow`、`src/capability` 和 `src/gateway/handlers/teams`。统计物理行，按测试文件和 Rust 语法树中的测试标注扣出测试。未达代码减半目标。回执为 `line-counts-delivery.json`，脚本为 `count-lines.py`。

## Native and isolated gates / 原生与隔离门禁

| Check / 检查 | Evidence / 回执 |
|---|---|
| Isolated production SQLite store / 隔离生产 SQLite 存储 | 127/127 baseline, 139/139 candidate. The focused Kanban claim test also passed under the store harness. / 基线 127/127，候选 139/139。Kanban 的领取用例也在存储夹具下通过。 `delivery-claims.log`, `kanban-attempt-regressions/store-and-kanban.log` |
| Production Workflow sweep with recording adapters / 生产 Workflow 扫描与记录适配器 | 137/137 baseline, 149/149 candidate inside the probe harness. Both notification replays completed. / 探针环境内基线 137/137，候选 149/149。两侧通知回放完成。 `delivery-workflow/{baseline,candidate}-tests.log` |
| Native Core / 原生 Core | `cargo check --locked -j 1 -p alephcore --lib --test teams_kanban_e2e` exited 0 in 450.2 s on `2fab6eee0f`. `cargo test --locked -j 1 -p alephcore --test teams_kanban_e2e` passed 5/5 and exited 0 in 851.3 s. The Core library test build and all-tests type check were stopped by the 2 GiB available-memory guard before test execution. Cargo returned −15 at 2,085,600 and 2,041,976 KiB available, respectively. / `2fab6eee0f` 的 Core 和 Kanban 类型检查退出 0，耗时 450.2 秒。Kanban 原生集成测试通过 5/5，退出 0，耗时 851.3 秒。Core 库的原生测试构建及全测试目标类型检查在执行测试前触发 2 GiB 可用内存保护，分别在可用 2,085,600 和 2,041,976 KiB 时返回 −15。 `native-delivery-check.log`, `native-kanban.log`, `native-coordination.log`, `native-test-typecheck.log` |
| Documentation and events / 文档与事件 | The aligned doc audit had 709 existing failures and 24 advisories on both sides. The differential added zero. Both event audits report the existing `SubAgentTreeUpdate` parity failure and pass transition and boot checks. / 对齐后的文档审计两侧均有 709 条既有失败和 24 条建议，新增零条。两侧事件审计均报告 `SubAgentTreeUpdate` 既有对称性失败，转换与启动连线检查均通过。 |
| Other gates / 其他门禁 | RPC and tool audits, 36 changed local links, `rustfmt --check` on touched Rust files and `git diff --check` passed. / RPC、工具连线、36 条变更本地链接、改动 Rust 的格式检查及 Git 空白检查通过。 |
| Graphify | The final Core source refresh produced 79,995 nodes and 229,065 edges. The worktree's `graphify-out/` points to the generated graph and report. / 最终 Core 源码图谱有 79,995 个节点、229,065 条边。工作树的 `graphify-out/` 指向生成的图谱和报告。 |

Both timing receipts cover candidate product commit `2fab6eee0f` and starting `main` at `27c4be50b5`. / 两份计时回执覆盖候选产品提交 `2fab6eee0f` 和开工 `main` `27c4be50b5`。 The isolated binaries import the production coordination store. The Workflow binary also imports the production settlement sweep and supplies recording channel and team-event adapters. The native check and test build have separate receipts. The existing Core CI library job includes the source-level storage, dispatcher, and Gateway regressions. This run used a local branch and has no hosted CI result. / 隔离二进制直接导入生产协调任务库。Workflow 二进制也导入生产结算扫描，并使用记录用渠道和团队事件适配器。原生检查和测试构建分别保存回执。现有 Core CI 库测试覆盖存储、调度器和 Gateway 的源码回归，本次本地分支没有托管 CI 结果。 [Core CI / Core 持续集成](../../../.github/workflows/aleph-core-ci.yml)

## Replay and receipts / 重放及原始回执

From `.worktrees/team-coordination-pass3`, compare to a detached checkout at the starting `main`. The output directories contain raw JSON and timings. Capture the driver's output to retain its build log and exit status. / 在 `.worktrees/team-coordination-pass3` 中运行，基线指向开工 `main` 的 detached 检出。输出目录保留 JSON 和采样值。记录驱动输出及退出状态可保留构建日志。

```sh
python3 qa/team_coordination/store_probe.py \
  --baseline ../team-coordination-pass3-baseline --output .superpowers/team-pass3/store-replay
python3 qa/team_coordination/workflow_probe.py \
  --baseline ../team-coordination-pass3-baseline --candidate . --compare-index \
  --output .superpowers/team-pass3/workflow-replay
```

The handoff replay in the local evidence directory imports the production store and the recovery renderer. It runs the same fixture before and after `2fab6eee0f`. / 本地回执目录中的交接回放导入生产存储和恢复文字构造函数，在 `2fab6eee0f` 前后运行同一夹具。 `python3 .superpowers/team-pass3/handoff-replay.py before` · `python3 .superpowers/team-pass3/handoff-replay.py after`

The pass-2 script is replayed from `d63232d75c` against `598700fb11`. Its historical worktree receipts are preserved under `.worktrees/archives/team-coordination-pass2/.superpowers/team-pass2/`. New receipts are in the candidate's `.superpowers/team-pass3/`, including `original-pass2-replay/summary.json`, `original-pass2-replay/candidate-boundaries.json`, and the first main reproduction `starting-main-boundaries/candidate-boundaries.json`. / 第二轮脚本从 `d63232d75c` 检出，使用 `598700fb11` 作基线。旧工作树回执仍保存在 `.worktrees/archives/team-coordination-pass2/.superpowers/team-pass2/`。本轮回执位于候选的 `.superpowers/team-pass3/`，包括历史回放的 `original-pass2-replay/summary.json`、`original-pass2-replay/candidate-boundaries.json`，以及开工复现的 `starting-main-boundaries/candidate-boundaries.json`。
