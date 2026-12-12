# Team coordination pass 2 / 团队协作第二轮

## Ownership / 所有权

Teams is the entry point for multi-agent collaboration. `ScopedTeamStore` owns team identity, membership, and access. Team Chat uses the roster and transcript. `TeamDispatcher` executes eligible durable tasks. Teams 是多代理协作入口。`ScopedTeamStore` 持有团队身份、成员和访问规则。团队群聊使用成员名册和会话记录。`TeamDispatcher` 执行符合条件的持久任务。 [Multi-Agent System](../../reference/MULTI_AGENT_SYSTEM.md#collaboration-and-capability-ownership--协作与能力归属)

| Concept / 概念 | Owns / 持有 | Composition / 组合入口 |
|---|---|---|
| Teams | Identity, roster, access, and collaboration records / 身份、成员、访问与协作记录 | Canonical Tools for agents and scoped `teams.*` for clients. Team Chat uses `teams.chat.*`. / Agent 走规范 Tool，客户端走带作用域的 `teams.*`，团队群聊走 `teams.chat.*`。 |
| Coordinated tasks / 协调任务 | DAG, task rows, run history, and settlement in `coord.db` / `coord.db` 中的任务图、任务行、尝试历史和结算 | Teams dispatches, Workflow materializes, and session wakeups follow settlement. / Teams 调度，Workflow 生成任务图，会话唤醒观察结算。 |
| Capability Group / 能力组 | Provider activation intent and member receipts / Provider 启停意图与成员回执 | `capability_group` Tool and settings. Each Provider retains authorization, admission, and lifecycle. / `capability_group` 工具及设置入口，授权、准入与生命周期归各 Provider。 |
| Persona Roundtable / Persona 圆桌 | Independent sessions, personas, and owner / 独立会话、Persona 和所有者 | `group_chat.*` and `/groupchat`. `history` reads active sessions. / `group_chat.*` 和 `/groupchat`，`history` 读取活动会话。 |
| Swarm | Historical name for the retired package / 已退役包的历史名称 | Its surviving task store lives under `src/tasks/coordination/`. / 遗留任务库归入 `src/tasks/coordination/`。 |

The Capability contract covers operations and resources that agents and runtimes discover, invoke, subscribe to, or replace. The Core aggregates and rows that implement those operations remain internal. Keep Team Chat as the current collaboration surface and retain Persona compatibility at its existing endpoints. Verify real Persona usage and history requirements before scheduling a migration. / Capability 契约覆盖 Agent 或 Runtime 需要发现、调用、订阅或替换的操作与资源。实现这些操作的 Core 聚合和数据行是内部状态。以团队群聊承接当前协作演进，圆桌沿用现有兼容入口。迁移前先测实际圆桌调用和历史回放需求。 [Research](../../research/Everything-externally-composable-is-a-Capability.md) · [First-pass design](../specs/2026-12-10-team-coordination-architecture-design.md) · [First-pass verification](2026-12-10-team-coordination-verification.md)

## Changes / 改动

- Both public task editors apply metadata patches to the row read in the SQLite write transaction. The same transaction pins authorship and protects dispatcher ownership. Internal writers send explicit patches and preserve unrelated keys. / 两个公开任务编辑入口在 SQLite 写事务内读行、应用 metadata patch、固定作者并检查调度归属。内部写入者提交明确的 patch，保留无关键。
- Dispatcher outcome writes compare the task state and claim observed by the caller against the current row. Conflicts produce no task-write events, completion artifacts, or retry timers from the rejected write. Clarification delivery and reply also compare the observed clarification markers, and the router consumes a reply only after a successful write. / 调度结算对比观察到的状态、领取信息和当前行。冲突的写入不会产生任务写入事件、完成产物或重试定时器。澄清送达和答复还校验澄清标记，路由只在落库成功后消费回复。
- Explicit retry shares one transaction across the Gateway, team control, and Workflow entry points. It requeues, resets the retry budget, and releases the previous lock together. / Gateway、团队控制和 Workflow 的显式重试共用事务，重排、重置重试预算和清除旧锁一并提交。 [Task contract](../../../src/tasks/coordination/mod.rs) · [Store](../../../src/tasks/coordination/store/crud.rs) · [Regressions](../../../src/tasks/coordination/store/tests.rs)

## Measurements / 实测

Baseline `598700fb11` and the pass-2 candidate ran against separate SQLite databases using the production `SqliteCoordTaskStore` and bundled SQLite in release builds. The probe substitutes the surrounding process event bus and scope adapter. On one Linux host with an Intel i9-13900H and `rustc 1.99.1`, six process pairs alternated baseline and candidate order. In every pair, each side staged 100 executions of each race using two SQLite connections to the same temporary database. Each timing path discarded 100 warm-up samples and recorded 1,000 successful writes per process. Patch samples include the explicit read on both sides. Settlement samples start after the claim. / 基线 `598700fb11` 与第二轮候选使用相同的生产 `SqliteCoordTaskStore` 入口和随程序构建的 SQLite，在各自数据库上运行 release 构建。探针替代外部进程事件总线和调用者作用域适配。在同一台 Intel i9-13900H Linux 主机上使用 `rustc 1.99.1`，交替顺序运行六组基线与候选进程。每组每侧都用同一临时库的两个 SQLite 连接精确编排每种竞态 100 次。每个计时路径每进程丢弃 100 次预热、保留 1,000 次成功写入。补丁计时两侧均包含显式预读，结算计时从领取后开始。 [Replay and benchmark](../../../qa/team_coordination/store_probe.py)

| Observed failure / 可观察故障 | Baseline / 基线 | Candidate / 候选 |
|---|---:|---:|
| Second metadata edit erases the first edit / 第二次 metadata 编辑覆盖第一次 | 600 / 600 | 0 / 600 |
| Late `Failed`, `Pending`, `Completed` or `WaitingReview` overwrites cancellation / 迟到失败、重排、完成或待评审覆盖取消 | 600 / 600 | 0 / 600 |
| Stale manual retry changes the successor or releases its claim / 陈旧手动重试改写同持有者后继任务或释放其领取 | 600 / 600 | 0 / 600 |
| Coordination module tests under the isolated harness / 隔离夹具内的协调模块测试 | 123 passed / 通过 | 127 passed / 通过 |

| Successful write / 成功写入 | Samples per side / 每侧样本 | p50 baseline → candidate / 基线 → 候选 | p95 baseline → candidate / 基线 → 候选 |
|---|---:|---:|---:|
| Metadata edit with read / 含预读的 metadata 编辑 | 6,000 | 93.375 → 76.658 µs (−17.9%) | 134.808 → 108.454 µs (−19.5%) |
| Dispatcher settlement write / 调度结算落库 | 6,000 | 134.581 → 127.715 µs (−5.1%) | 194.941 → 179.325 µs (−8.0%) |

| Rust line-count scope / Rust 行数范围 | Baseline / 基线 | Candidate / 候选 | Change / 差值 |
|---|---:|---:|---:|
| Changed Rust files except the dedicated store test file / 排除任务库专用测试文件的 19 个改动 Rust 文件 | 21,889 | 21,773 | −116 (−0.53%) |
| All 20 changed Rust files / 全部 20 个改动 Rust 文件 | 23,478 | 23,622 | +144 (+0.61%) |
| Six directories (`src/teams`, `src/tasks/coordination`, `src/group_chat`, `src/workflow`, `src/capability`, `src/gateway/handlers/teams`) / 六个目录 | 90,249 | 90,519 | +270 (+0.30%) |

These latency figures cover successful writes at the storage boundary. The experiment reached neither the 100× acceleration target nor the halving target. The separate QA harness is outside the Rust product-file counts. / 延迟数据覆盖存储边界的成功写入。本轮未达到 100 倍提速或减半目标。独立 QA 夹具未计入产品 Rust 行数。

From the candidate checkout, replay using a separate detached baseline checkout at `598700fb11`. / 在候选检出中用独立的 `598700fb11` 基线检出复测。

```sh
python3 qa/team_coordination/store_probe.py \
  --baseline ../team-coordination-pass2-baseline \
  --output .superpowers/team-pass2/store-probe-replay
```

## Verification / 验证

The Core library passed `cargo check --locked -j 1 -p alephcore --lib`. On this host the native library test build reached 1,626,492 KiB of available memory and the native test target check reached 1,939,860 KiB. The memory guard stopped both during compilation. The isolated storage tests and call-sequence probes completed. Native execution of dispatcher and Gateway tests is still unverified. / Core 库通过 `cargo check --locked -j 1 -p alephcore --lib`。本机原生 library 测试构建与独立的测试目标类型检查分别消耗至仅剩 1,626,492 KiB 与 1,939,860 KiB 可用内存，均在编译阶段由保护程序中止。隔离存储测试和调用序列探针已完成，调度器与 Gateway 原生测试的运行结果仍待验证。

The four added storage regressions are part of the existing Core library test target used by CI. They cover independent metadata patches and authorship, stale outcomes after cancellation, retry against a successor, and settling a run after its lock expires. The packaged replay compares releases against the same SQLite fixtures. It checks storage events and task transitions. Dispatcher artifact delivery is outside the replay. / 四条新增存储回归进入 CI 已有的 Core library 测试目标，覆盖独立 metadata patch 和作者归属、取消后的陈旧结算、重试误触后继领取，以及锁过期后的正常结算。可重放探针对两版运行相同的 SQLite 夹具，检查存储事件与任务状态。调度器产物送达需要另做运行时验证。 [CI test target](../../../.github/workflows/aleph-core-ci.yml) · [Store regressions](../../../src/tasks/coordination/store/tests.rs)

The 26 added or changed local links resolved. The repository documentation audit found the same 681 failures and 24 advisories on both checkouts, with zero new findings. RPC and tool wiring audits passed. The domain and Capability audits produced identical failures on both sides. The seam audit dropped the stale `agents-public-api` entry for `check_no_cycle_sync` and found no new severed wires. The event audit now reads the active task-store path. Candidate and path-corrected baseline both passed the event cut and live wiring checks, and both reported `SubAgentTreeUpdate has no production producer`. The refreshed Graphify code graph covers 549 files, 18,467 nodes, and 49,368 edges. / 26 个新增或改动的本地链接全部有效。仓库文档审计两侧均为 681 项失败和 24 项提示，新增为零。RPC 与工具连线审计通过，领域与 Capability 连线审计两侧失败项完全相同。seam 审计移除了 `check_no_cycle_sync` 在 `agents-public-api` 下的过期记录，没有新增断线。事件审计改读当前任务库路径；候选与只校正路径的基线都通过事件边界和生产连线检查，均报告 `SubAgentTreeUpdate has no production producer`。刷新后的 Graphify 代码图谱覆盖 549 个文件、18,467 个节点和 49,368 条边。 [Documentation audit](../../../scripts/doc_wiring_audit.py) · [Event audit](../../../scripts/event_wire_audit.py)

## Remaining boundaries / 后续边界

1. Claim comparisons use stored status, owner lock, and timestamps. The candidate probe requeued and reclaimed the same task for the same owner in the same second 100 times. The old snapshot passed the store check in all 100 cases. Dispatcher finalization also checks the latest run ID, then writes the task and releases the lock through separate calls. Allocate a durable claim ID during `claim_scheduled_task` and use it to bind settlement, run history, and cleanup to one attempt. / 领取检查使用任务状态、持锁者和时间戳。候选探针在同一秒内将任务重排后再交给同一持锁者，共 100 次，旧快照均通过存储检查。调度器另有最新运行 ID 检查，其后分开写任务和清理锁。后续应在 `claim_scheduled_task` 时分配持久领取 ID，将结算、运行记录和清理绑定到同一次尝试。 [Claim and writes](../../../src/tasks/coordination/store/crud.rs) · [Run finalization](../../../src/teams/dispatcher/schedule/mod.rs)
2. Review commands write the verdict and task status separately. In 25 storage-level replays of the Gateway approval sequence, another SQLite connection cancelled the task between these writes. The later approval set the task to `Completed` in all 25 cases. The replay uses the store calls and bypasses Gateway authentication and routing. Bind the verdict to an explicit attempt and commit it with the task transition. / 评审命令分开写判决和任务状态。按 Gateway 审批顺序在存储层回放 25 次，在两笔写入之间由另一个 SQLite 连接取消任务，25 次都被后续审批改为 `Completed`。回放调用存储方法，未经过 Gateway 鉴权与路由。应将判决绑定显式尝试，并与状态转换一并提交。 [Gateway review](../../../src/gateway/handlers/teams/workflow.rs) · [Run records](../../../src/tasks/coordination/store/runs.rs)
3. The workflow settlement sweep reconstructs runs from the general task listing. In a fixture with 10,001 rows for one workflow run, the list returned 10,000 completed rows and omitted the sole pending step. The fixture exercises the sweep input. Move completion checks to a run-scoped query that covers all steps before changing notification behavior. / Workflow 结算扫描从通用列表重组运行。用同一 Workflow 的 10,001 行构造夹具，通用列表返回 10,000 个已完成步骤，遗漏了唯一待运行步骤。夹具验证的是结算输入。后续把完成判定改为覆盖全量步骤的按运行查询，再验证通知行为。 [Task list](../../../src/tasks/coordination/store/crud.rs) · [Settlement sweep](../../../src/teams/dispatcher/schedule/settle.rs) · [Boundary probe](../../../qa/team_coordination/store_probe/src/boundaries.rs)
