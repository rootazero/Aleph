# Team coordination verification / 团队协作验收

## Architecture / 架构

| Domain / 领域 | Current owner and entry points / 当前归属与入口 |
|---|---|
| Teams | `ScopedTeamStore` owns identity, roster and access. `teams.chat.*` activates roster members. `TeamDispatcher` resolves execution targets and schedules tasks. / `ScopedTeamStore` 持有身份、成员与可达性。`teams.chat.*` 激活团队成员。`TeamDispatcher` 解析执行目标并调度任务。 [Team store](../../../src/teams/scoped.rs) · [Dispatcher](../../../src/teams/dispatcher/schedule/mod.rs) |
| Coordinated tasks / 协调任务 | The existing store owns the task DAG, dependencies, runs and settlement under `src/tasks/coordination/`. Workflow materializes tasks there. Session wakeups consume settlement. / 原有任务库迁入 `src/tasks/coordination/`，持有任务图、依赖、运行与结算。Workflow 写入任务，会话唤醒消费结算。 [Task store](../../../src/tasks/coordination/store/mod.rs) · [Session wakeups](../../reference/SESSION_WAKEUPS.md) |
| Capability Group / 能力组 | A group records provider membership and enablement intent. Each provider still decides admission, owns its lifecycle and reports its result. / 能力组记录 Provider 归属和启停意图。各 Provider 持有准入、生命周期及结果。 [Capability Group](../../reference/ARCHITECTURE.md#capability-group-composition--能力组编排) |
| Persona Roundtable / Persona 圆桌 | `group_chat.*` and `/groupchat` retain independent Persona configuration, session IDs, caller ownership and round history. / `group_chat.*` 与 `/groupchat` 沿用独立的 Persona 配置、会话 ID、所有者与轮次记录。 [Gateway reference](../../reference/GATEWAY.md#persona-roundtable--persona-圆桌) |

Use the Capability contract for operations external callers dynamically discover, invoke, replace, manage or subscribe to. Keep IDs and authorization with the relevant application domain. A new team operation exposed as both a Tool and an RPC should use one Core implementation after the respective access checks. / 外部调用方需要动态发现、调用、替换、管理或订阅的操作走 Capability 契约。实体 ID 和授权由所属领域管理。新增团队操作同时提供 Tool 与 RPC 时，各入口授权后调用同一个 Core 实现。 [Design](../specs/2026-12-10-team-coordination-architecture-design.md) · [Feature locator](../../reference/FEATURE_LOCATOR.md#44-协调任务--coordinated-tasks)

## Reproduction / 复现

Build the pinned baseline `43523319232b3841ef4d7ed9b60b3feeb6856c50` and the candidate using independent `CARGO_TARGET_DIR` values. Both use `cargo build --release --locked --bin aleph-server`. Use the same Linux host and Panel Web package. The fixture requires Python 3 and Node with a global `WebSocket`. It launches a local deterministic Anthropic-compatible model service. / 在独立的 `CARGO_TARGET_DIR` 中构建基线 `43523319232b3841ef4d7ed9b60b3feeb6856c50` 和候选，两边均使用 `cargo build --release --locked --bin aleph-server`。使用同一 Linux 主机和 Panel Web 包。夹具需要 Python 3 和提供全局 `WebSocket` 的 Node，并在本机启动确定性的 Anthropic 兼容服务。

```sh
python3 qa/team_coordination/run.py "$baseline_server" "$new_evidence_dir" \
  --candidate "$candidate_server" --runs 5 --rounds 8 --board-rows 128
```

The runner alternates which revision starts each pair. Every sample boots a fresh Gateway, seeds the same 128 task rows, discards two warmup measurements, and verifies eight timed cycles. Fan-out time ends at the live reply event. Durable history is checked separately in each cycle. The runner checks task rows with SQLite, exercises the Tool and RPC on the same task, and reopens a database copied from the baseline. / 夹具交替先运行基线和候选。每个样本新启动 Gateway，写入同样的 128 条任务，舍弃两轮预热，验证随后八轮计时。群聊扇出在收到实时回复事件时停止计时，每轮再单独核查持久历史。夹具用 SQLite 核验任务行，让 Tool 与 RPC 交替操作同一任务，并重开从基线复制的数据库。

The channel fixture uses the built `aleph-webhook-provider` companion and a new installation directory under a private, operator-owned path. It uses signed loopback ingress, pairing, signed callbacks and a final SQLite check. / 渠道夹具使用已构建的 `aleph-webhook-provider` 和操作者持有私有路径下的新安装目录。它验证回环签名请求、配对、签名回调及 SQLite 最终记录。 [Webhook fixture](../../../qa/team_coordination/persona_webhook.py)

```sh
uv run --no-project --with websockets python qa/team_coordination/persona_webhook.py \
  --server "$candidate_server" --companion "$webhook_provider" \
  --out "$new_evidence_dir" --installation "$new_private_installation"
```

## Performance / 性能

Both release binaries ran on the same Linux x86_64 workstation with an Intel Core i5-10400T, Rust `1.99.1` and Node `24.22.0`. Gateway latency uses the median of the five per-run medians and p95 over 40 timed samples per side. The range shows the lowest and highest per-run medians. / 两个 release 二进制在同一台 Linux x86_64 工作站上运行，使用 Intel Core i5-10400T、Rust `1.99.1`、Node `24.22.0`。Gateway 延迟中位数取五次运行各自中位数的中位数，p95 使用每侧 40 个计时样本。范围记录单次运行中位数的最小值及最大值。

| Gateway path / 路径 | Median baseline → candidate / 中位数（ms） | p95 baseline → candidate（ms） | Run-median range baseline → candidate / 单轮中位数范围（ms） |
|---|---:|---:|---:|
| RPC pause and resume pair / RPC 暂停及恢复 | 42.890 → 42.788（−0.24%） | 45.000 → 45.552（+1.23%） | 42.772–43.012 → 42.277–43.105 |
| Read 128 task rows / 读取 128 条任务 | 3.904 → 3.914（+0.25%） | 5.020 → 5.609（+11.74%） | 3.017–4.342 → 3.513–4.738 |
| One-member Team Chat live reply / 一位成员的实时回复 | 475.855 → 465.959（−2.08%） | 518.787 → 484.450（−6.62%） | 464.659–499.009 → 462.680–478.953 |

Across the five boots per side, median Gateway process CPU time was 1.80 → 1.69 s and median client wall time for the whole fixture was 9.505 → 8.854 s. There were zero unexpected errors and 10 verified durable Team Chat replies per boot on both revisions. Fan-out uses a local deterministic model and includes the normal scheduling, model protocol and Gateway event path. The ranges overlap. The board's p95 rose in this sample. / 每侧五次启动，整个夹具的 Gateway 进程 CPU 时间中位数为 1.80 → 1.69 秒，客户端墙钟时间中位数为 9.505 → 8.854 秒。两侧均无意外错误，每次启动均验证 10 条持久团队回复。扇出在本机确定性模型下经过正常调度、模型协议和 Gateway 事件路径。各范围有重叠，本次样本的任务板 p95 上升。

A separate in-process benchmark drove the real `team_task_control` Tool against a 128-row SQLite database with the event bus attached. Each revision ran five interleaved boots with 100 warmups and 1,000 verified pairs per boot. Median fell from 822.032 to 683.746 μs (−16.82%) and p95 from 1,156.572 to 1,050.692 μs (−9.16%). Run medians spanned 651.899–906.820 μs and 637.092–797.309 μs. The end-to-end manual control median moved by 0.24%. The measured paths did not reach the 100× target. / 独立进程内基准在 128 行 SQLite 数据库和已接入的事件总线上执行真实 `team_task_control`。每侧交替运行五次，每次预热 100 对、计时并验证 1,000 对。中位数从 822.032 降至 683.746 微秒（−16.82%），p95 从 1,156.572 降至 1,050.692 微秒（−9.16%）。单轮中位数范围分别为 651.899–906.820 和 637.092–797.309 微秒。端到端人工任务控制的中位数只变动 0.24%。实测路径未达到 100 倍目标。

The scheduling microbenchmark used the same five-boot and 5,000-sample setup per side. It timed the baseline lock followed by the `InProgress` update and the candidate's transactional claim. Both arms verified a claimed task, its lock and metadata, and one successful transition event before resetting the task outside the timed section. Median fell from 625.638 to 435.950 μs (−30.32%), and p95 from 1,092.318 to 698.133 μs (−36.09%). This measures the store's write path after the dispatcher has selected a task. / 调度微基准同样每侧交替启动五次，计时 5,000 次。基线计时领取锁及随后的 `InProgress` 写入，候选计时事务领取。两侧都核对任务、锁、metadata 和一次成功状态事件，计时后再重置任务。中位数从 625.638 降至 435.950 微秒（−30.32%），p95 从 1,092.318 降至 698.133 微秒（−36.09%）。此结果量的是调度器已经选中任务后，任务库的写入路径。

In a separate Linux transport experiment, the same candidate release binary ran five alternating boots per arm with eight timed rounds per boot. A local preload recorded `TCP_NODELAY=0` at accept, then either left it at `0` or set it to `1`. The pause/resume median was 48.513 → 8.249 ms (5.88×) and p95 was 61.494 → 18.209 ms. Task-board medians were 10.979 → 8.651 ms and fan-out p95 was 640.805 → 823.027 ms. Native test compilation ran in parallel throughout this experiment, so compare its two arms separately from the release benchmark above. The intervention shows a large transport contribution for the control pair on this host. It is a diagnostic setting applied only to the disposable test process. / 独立的 Linux 传输实验使用同一候选 release 二进制，每侧交替启动五次，每次计时八轮。测试用预加载库记录接受连接时的 `TCP_NODELAY=0`，对照保留 `0`，干预设为 `1`。暂停恢复中位数为 48.513 → 8.249 ms（5.88 倍），p95 为 61.494 → 18.209 ms。任务板中位数为 10.979 → 8.651 ms，扇出 p95 为 640.805 → 823.027 ms。实验期间原生测试同时编译，因此仅在该实验内部比较两组。结果显示本机任务控制对的延迟有相当一部分来自传输。该设置只用于一次性诊断进程。

| Artifact / 产物 | SHA-256 |
|---|---|
| Baseline `aleph-server` / 基线 | `33ee5cf24e98a7455e8d27023c95105861269a2c43e717a1eeec4ef06f30a188` |
| Candidate `aleph-server` / 候选 | `f9274111aeb546bef72c4aa5cae6d20ff4785cc08dd7d4e460f37b025f429458` |
| Shared Panel Web `index.html` / 共享 Panel Web 入口 | `73a6c8e09bf0c4701f4c15b1a3104959b8168dd4677874c0239a8810f10f0167` |

## Runtime compatibility / 运行兼容

The candidate passed 378 distinct focused Core tests. The Cargo library test executable used release dependencies and `opt-level=0` for `alephcore` to shorten verification. The performance fixtures above used the production release binaries. / 候选通过 378 项去重的 Core 定向测试。为缩短验收时间，Cargo 库测试使用 release 依赖，并单独将 `alephcore` 的优化级设为 `0`；前述性能测量使用正常 release 二进制。

| Core test filter / Core 测试筛选 | Passed / 通过 |
|---|---:|
| `tasks::coordination` | 104 |
| `builtin_tools::team::task_control` | 9 |
| `teams::dispatcher` | 109 |
| `gateway::handlers::teams` | 40 |
| `workflow::compile` | 31 |
| `group_chat` | 70 |
| `capability_group` | 14 |
| Native Terminal lifecycle, run explicitly / 显式执行的原生 Terminal 生命周期 | 1 |

| Entry point / 入口 | Baseline / 基线 | Candidate / 候选 |
|---|---|---|
| Team Room with native Subagents companion / 使用原生 Subagents 的团队 Room | 46 passed / 46 通过 | 46 passed / 46 通过 |
| Persona `group_chat.*` with and without its runtime / Persona RPC 有与无运行时 | Three persisted rounds with runtime. All six methods returned `-32603` without it. / 有运行时写入三轮，无运行时六个方法均返回 `-32603`。 | Same / 相同 |
| Persona slash commands through native Webhook / 原生 Webhook 斜杠命令 | Three signed replies persisted. A call from another conversation was rejected. / 三个签名回复持久化，拒绝跨会话调用。 | Same / 相同 |
| Teams Workspace with live Chromium over TLS / 真实 Chromium 经 TLS 使用团队工作台 | `1100px` and `390px` passed / 两种宽度均通过 | Same / 相同 |
| Extended session wakeups / 扩展会话唤醒 | Cron, task restart, ordered Workflow, native process success/failure, busy/coalesced and withdrawn-source cases passed. / Cron、任务重启、顺序 Workflow、原生进程成功和失败、忙时合并及来源撤回场景通过。 | Same / 相同 |
| Capability Group over Gateway with native Terminal / Gateway 能力组与原生 Terminal | Terminal `Disabled → Ready → Disabled`, Memory `off → running → off`. Stale revision rejected, stopped terminal session revoked, moved membership persisted. / 拒绝过期修订，停止后回收 Terminal 会话，迁移成员写入配置。 | Same / 相同 |
| Teams kanban store integration suite / 团队任务板存储集成测试 | 6 passed / 6 通过 | 6 passed / 6 通过 |
| Empty team board via Gateway / Gateway 空团队任务板 | Returned zero task rows. / 返回零条任务。 | Same / 相同 |
| Candidate reopens baseline data / 候选重开基线数据 | Wrote 128 task rows, 10 team replies, and 3 Persona rounds. / 写入 128 条任务、10 条团队回复及 3 轮 Persona 记录。 | Retained all counts and verified original team and task IDs. The ended Persona session stayed out of the live list. / 核对原团队与任务 ID，三类记录计数保持，已结束的 Persona 会话未进入实时列表。 |

The Gateway keeps the `-32602` invalid-status response. The Tool now uses the same validation text, whose first word is capitalized. / Gateway 保留无效状态的 `-32602` 响应。Tool 改用相同校验文本，首词由小写改为大写。

On this Linux host the native companion tests initially failed when the installation lived under the group-writable checkout. The trusted runs use the same binaries and manifests staged under an operator-owned private path. The production trust check stayed enabled. / 在此 Linux 主机，原生伴侣初次放在组可写的检出目录下，测试出现安装校验失败。正式验收使用相同的二进制和清单，放在操作者持有的私有目录中。生产信任检查保持启用。

## Source footprint / 源码规模

Counts are physical lines in tracked Rust source, including colocated tests. Paths are paired across the move, and a final row subtracts only the newly added tests. / 以 Git 跟踪 Rust 源文件的物理行计数，保留同文件测试。迁移前后目录配对，末行仅扣除本次新增回归测试。

| Area / 范围 | Baseline files / 文件 | Candidate files / 文件 | Baseline lines / 行 | Candidate lines / 行 | Δ lines / 行 |
|---|---:|---:|---:|---:|---:|
| `src/tasks/coordination/`（原 Swarm / former Swarm） | 19 | 18 | 7,683 | 8,031 | +348 |
| `src/teams/` | 54 | 54 | 25,507 | 25,470 | −37 |
| `src/builtin_tools/team/` | 31 | 31 | 8,128 | 8,055 | −73 |
| `src/gateway/handlers/teams/` | 8 | 8 | 5,320 | 5,234 | −86 |
| `src/group_chat/` | 9 | 9 | 3,967 | 3,967 | 0 |
| `src/capability/group*` | 2 | 2 | 1,076 | 1,076 | 0 |
| **Total / 合计** | **123** | **122** | **51,681** | **51,833** | **+152** |
| **Excluding 179 new regression-test lines / 扣除 179 行新增回归测试** | **123** | **122** | **51,681** | **51,654** | **−27** |

The five files that implement or call these transitions went from 2,886 to 2,812 lines (−74, −2.56%). The Tool and RPC files shed 159 lines together, the dispatcher schedule and clarification files shed 37, and the store's `crud.rs` adds 122. The six-area total grew by 0.294% with the regression tests included. The 50% reduction target was missed. / 实现或调用这些转换的五个文件从 2,886 降到 2,812 行（−74，−2.56%）。工具与 RPC 两个文件共减少 159 行，调度与澄清两文件合计减少 37 行，任务库 `crud.rs` 增加 122 行。包含回归测试的六处范围总行数增加 0.294%，未达到减半目标。

## Reproducible boundaries / 可复现边界

| Boundary / 边界 | Baseline observation / 基线观测 | Durable mechanism / 长期防复发方式 |
|---|---|---|
| A paused task had been selected for dispatch / 已选中的任务先提交暂停 | Stale claim committed `in_progress` and lock `worker`. / 旧领取写成 `in_progress` 并取得 `worker` 锁。 | The coordination store rechecks derived status, lock, owner, team and metadata inside the same transaction that records the claim. / 在写领取的同一事务内复核派生状态、锁、所有者、团队和 metadata。 |
| The dispatch claim committed first / 调度领取先提交 | Stale pause committed `paused` with lock `worker` still attached. / 旧暂停写成 `paused`，仍挂有 `worker` 锁。 | The Tool and Gateway use the same typed Core transition. A rejected or idempotent operation publishes no successful state-change event. / 工具和 Gateway 共用强类型 Core 转换，拒绝或幂等操作不会发布成功状态变更事件。 |
| Old review pause marker and unrelated metadata / 旧评审挂起标记及其余 metadata | The old format includes `paused_from: waiting_review`. / 旧格式包含 `paused_from: waiting_review`。 | The transition reads and clears that marker from the committed row while retaining unrelated metadata, and restores `waiting_review`. / 转换基于已提交行读取、清除该标记，保留其他字段并恢复 `waiting_review`。 |
| Clarification parks before delivery / 澄清先挂起再发送 | The lock and delivery-pending stamp came from separate writes. / 原锁和待投递标记分两次写入。 | One claim commits the lock, `paused`, and the pending-delivery stamp. A stale metadata snapshot loses. / 同一领取事务提交锁、`paused` 和待投递标记，旧 metadata 快照不能领取。 |

The regression tests order both writes deterministically and count emitted events. A runtime probe raced pause against run claim across two SQLite connections 500 times. Pause won 4 times and claim won 496. A second probe alternated launch order for 500 races between run and clarification claims on separate connections. Each claim type won 250 times. Both probes observed zero inconsistent rows and zero duplicate state-change events. The invariant depends on live SQLite state and application rules, so the typed transition and runtime tests enforce it. The Core CI library-test command already discovers these tests. / 回归测试固定写入顺序并校验事件数量。第一组探针用两个独立 SQLite 连接运行 500 次暂停与执行领取竞态，暂停赢 4 次，领取赢 496 次。第二组探针交替启动顺序，运行 500 次执行领取与澄清领取竞态，两类各赢 250 次。两组探针均未出现不一致记录或重复状态事件。此约束依赖 SQLite 实时状态和业务规则，由强类型事务操作和运行时测试共同守住。Core CI 现有 library 测试命令会发现这些用例。 [Regression tests](../../../src/tasks/coordination/store/tests.rs) · [Transactions](../../../src/tasks/coordination/store/crud.rs) · [CI](../../../.github/workflows/aleph-core-ci.yml)

## Remaining write boundaries / 其余写入边界

The two observations reproduce on both releases. The store probe combines two metadata patches prepared from the same row. The final blob loses the first writer's `first` key. A second probe reads `pending`, writes `cancelled`, and then exercises the stale final-failure write pattern. The final status is `failed`. Both probes order real store writes directly. / 两项在基线和候选均可复现。存储探针从同一行生成两份 metadata 更新，后一次写入覆盖前一次的 `first` 字段。另一探针依次读取 `pending`、写入 `cancelled`、按旧失败结算模式写入，最终状态变为 `failed`。两项均直接控制真实存储写入顺序。 [Generic update](../../../src/tasks/coordination/store/crud.rs) · [Dispatcher failure](../../../src/teams/dispatcher/schedule/failure.rs)

A follow-up can move individual metadata patches into the same transaction as their related domain operation and require current-state or attempt predicates for retry and terminal settlement. Review, skip, cancel, authority refusal and clarification receipts have different actor or state rules and should be tested with their actual callers before folding any operations together. / 后续可将 metadata 局部更新移入对应领域事务，并为重试及终态结算增加当前状态或运行尝试前置条件。评审、跳过、取消、权限拒绝与澄清回执各有独立调用者或状态规则，合并任一操作前应验证真实入口和交错顺序。 [Authority path](../../../src/teams/dispatcher/schedule/authority.rs) · [Clarification path](../../../src/teams/dispatcher/clarify.rs)

## Reference verification / Reference 校对

The current Reference and Feature Locator link to the moved Core module and live validation entry points. The repository-wide wiring audit reported 693 → 670 failures and 24 → 24 advisories with the same submodule revisions. A record-by-record multiset comparison found zero new failures or advisories. All 77 local links checked in the changed documents resolved. / 现行 Reference 和 Feature Locator 已指向新的 Core 模块路径和实际验收入口。在同一组子模块版本下，全仓文档连线检查为 693 → 670 条失败、24 → 24 条建议。按记录逐项比较，新增失败和建议均为零。变更文档中核查的 77 条本地链接全部有效。 [Feature locator](../../reference/FEATURE_LOCATOR.md) · [Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [Wiring audit](../../../scripts/doc_wiring_audit.py)

This run's raw receipts are under `.superpowers/teams-group-swarm/` in the checkout that launched the audit. `comparison/report.json`, `task-control-micro/report.json`, `scheduler-claim-micro/report.json`, and `transport-ablation/report.json` contain per-run metrics. `cross-connection-race.log` and `two-schedulers-race-2.log` contain the concurrency results. `doc-baseline.json` and `doc-candidate-final.json` contain the link audit inputs. / 本轮原始回执存于发起验收的检出目录下 `.superpowers/teams-group-swarm/`。前四个 JSON 提供分轮性能数据，两份日志记录并发测试结果，最后两份 JSON 是文档连线的原始报告。
