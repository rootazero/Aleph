# Memory Galaxy recompute provider / 记忆星云图重算 Provider

## Intent / 目标

Aleph currently computes Memory Galaxy communities, graph insights and relatedness inside Core's Dreaming pipeline. `GraphRecomputeStage` moves CPU work off Tokio's async executor, yet the algorithms still ship in the Core executable and the three derived tables are published in separate transactions. Move the heavy computation to an owned, replaceable capability that runs only when there is work. Keep the existing memory graph RPCs, Panel views and retrieval clients usable while recompute is disabled or unavailable.

Aleph 目前由 Core 内的 Dreaming 计算记忆星云图的社区、图洞察和相关性。`GraphRecomputeStage` 已把 CPU 工作移出 Tokio 异步执行器，但算法依然随 Core 二进制分发，三个派生表也分别提交。此次把重计算迁到拥有独立生命周期、可换版的能力。停用或不可用期间，现有图查询、Panel 与记忆检索继续使用已提交的数据。

## Approaches / 方案

| Approach / 方案 | Trade-off / 取舍 |
|---|---|
| **One process per recompute / 单次任务子进程（已选）** | Cold discovery and reads allocate no process. Normal completion and disable both have an observable exit boundary. Each recompute pays for a spawn and snapshot exchange. / 冷启动与读操作无需子进程，任务结束和停用都有可观察的退出边界，每次重算承担启动和快照传输开销。 |
| On-demand process with an idle lease / 按需启动并空闲退出 | A burst of runs can reuse the process. Idle timers, call ownership and revision handoffs add lifecycle states and races. / 密集任务能复用进程，同时需要管理空闲计时、调用归属及换版竞态。 |

Pi P2's [session workers][p2] show lazy spawn with an idle lease. Chord's [host reload][chord] stages changes before publishing them. [cordis-rs][cordis-rs], [Cordis][cordis], and [deepseek-harness][dsh] tie disposal to an owner and await cleanup. [Pi Durable][durable] distinguishes reusable computation from the committed effects that a reader can recover. The Aleph mapping is explicit timeout and process ownership, with Core-authorized atomic publication. Aleph's Generic Webhook production slice supplies local precedent for trusted companion discovery, launch, cleanup and packaging.

Pi P2 展示惰性启动与空闲退出，Chord 展示预检后发布，Cordis 系列展示所有者等待异步清理，Pi Durable 区分可重做的计算与可恢复的已提交效果。Aleph 采用拥有截止时间的子进程和 Core 授权的原子发布。伴随程序发现、校验、清理和打包优先沿用 Generic Webhook 的生产路径。

Graph reads depend on the existing Memory Resource and its committed SQLite data. This preserves their lifetime independently from the recompute Resource and uses the existing service relation vocabulary. / 图查询依赖现有 Memory Resource 和已提交的 SQLite 数据，查询生命周期独立于重算 Resource，沿用现有服务关系类型。

## Capability and control / 能力与控制

- **One Resource descriptor / 一个 Resource 描述符.** Publish `aleph/resources/memory.graph.recompute` through the existing Capability facade and the operator view of `capabilities.describe`. The live owner supplies the effective state, revision, and generation. Discovery, graph reads and observation are side-effect-free. / 通过现有 Facade 与操作员 `capabilities.describe` 暴露此 Resource，由其生命周期所有者直接提供生效状态、当前版本与代际。发现、查询和观察均无需启动进程。
- **Operator projection / 操作员投影.** Add an optional `descriptor.provider_status` object in the existing `capabilities` rows. Define its shape in the shared protocol for reuse by later Resources. It carries configured enablement and desired revision, effective revision, owner generation, lifecycle state, and an optional stable failure reason. Lifecycle state distinguishes idle, active work, stopping, disabled and unavailable. The capability source explicitly opts in to this projection. Apply existing operator visibility and namespace filtering before adding the row, and read the status from one owner snapshot. Preserve the outer response and cursor contracts. This is a current-state observation. / 在现有 `capabilities` 行的 `descriptor` 内增补可选的 `provider_status` 对象，由共享协议定义，以便后续 Resource 复用。字段包括配置开关、期望版本、生效版本、所有者代际、生命周期状态及可选的稳定故障原因。状态区分空闲、运行、停止中、停用和不可用。由能力源显式启用投影，使用现有操作员可见性和命名空间过滤，一次读取同一个所有者快照。沿用现有外层响应与游标契约，此字段用于查询当前状态。
- **Policy settings / 策略设置.** Use `memory.dreaming.graph_recompute.enabled` and `memory.dreaming.graph_recompute.provider_revision`, through the existing authorized `config.patch` and `config.reload` entry points. Existing configurations default to enabled and the bundled revision. An unchanged healthy update is a no-op. Missing or invalid artifacts produce a visible unavailable state and preserve graph reads and Dreaming. Whole-Memory and Dreaming enablement still constrain scheduling. / 通过现有授权入口 `config.patch` 与 `config.reload` 管理开关与版本。旧配置默认启用并选发行包内版本。健康状态下的同值更新幂等。产物缺失或无效须在运行态可见，图查询及其他 Dreaming 工作仍可用。上层记忆与 Dreaming 的开关继续约束调度。
- **Revision changes / 版本切换.** Resolve and validate a locally trusted candidate using the existing companion distribution mechanisms and a versioned protocol handshake before replacing the current selection. Failure keeps the current effective revision and reports the failed reconciliation. At boot, discovery may inspect locally trusted metadata; a graph job performs its handshake before computing. / 复用受信伴随程序发行、校验与版本握手，预检通过后切换。预检失败保留现行版本，并返回重协调失败。启动时可以检查本地受信元数据，首次任务在计算前完成握手。

## Production flow / 生产路径

1. Dreaming continues to build its existing strategy and project pipelines. The existing `GraphRecomputeStage` remains their entry point. Co-recall aggregation stays in Core as a bounded producer of graph input links. A disabled or unavailable worker yields an explicit skip or failure outcome for recompute, and unrelated stages continue. The next eligible Dreaming cycle recomputes from current data after enablement or an unsuccessful prior run. / 保留策略与项目管线的 `GraphRecomputeStage` 入口。有限额的共现聚合留在 Core，继续生成输入边。重算停用或不可用时记录独立状态，其他阶段继续。启用或前次失败后，下次符合条件的 Dreaming 周期根据当前数据重算。
2. Core creates a partition-scoped input from the existing SQLite sources. The worker gets the graph structure and the note text needed by the existing MinHash calculation. A shared, bounded and versioned IPC contract carries one request and one result, with generation and request identity checked at both ends. The worker has no Aleph database handle. Keep the algorithms and output semantics, and move compute-only implementation and tests to the provider's dependency graph. / Core 读取单个分区的结构及 MinHash 所需内容，经有界、版本化 IPC 完成一次请求与响应，两端核对代际和请求身份。Worker 不持有 Aleph 数据库句柄。保留算法与输出语义，纯计算实现及其测试从 Core 依赖图迁出。
3. The owner admits at most one recompute at a time across global and project Dreaming. It governs job cancellation, deadline, and process reaping. Disable, revision change, Memory stop, and Core shutdown fence further work and invalidate uncommitted old work. A publish already admitted to the serialized commit boundary may finish before a control operation returns. A control receipt requires confirmed cleanup, and a late or mismatched result cannot publish. / 全局及项目 Dreaming 共用一个运行额度，由所有者控制取消、截止时间和进程回收。停用、换版、记忆停止及 Core 退出时立刻停止受理，并封住尚未进入提交边界的旧结果。已进入串行提交边界的事务可以在控制操作返回前完成。控制操作确认回收后才回执，迟到和身份不符的结果不得发布。
4. Core validates response size and shape, endpoints and numeric values against the input. It replaces `notes_graph_cache`, `notes_graph_insights`, and `notes_graph_related` for one partition in one SQLite transaction. Use a coherent read of these derived fields in `graph.query` so one response cannot straddle a commit. Reads still show live structural notes/links with the last committed applicable derived data. When there are no materialized rows, return the current cold-cache shape. Fewer than two current notes must not leave obsolete derived rows available after a successful enabled refresh. / Core 校验响应大小、结构、端点和数值，在一个 SQLite 事务内替换单分区的三个派生表。`graph.query` 在一次一致性读取中取得派生字段，继续返回当前笔记和结构边，以及仍适用的最新已提交派生数据。冷缓存沿用现有形状。启用状态下处理不足两条笔记的分区时清除过期派生行。

## Implementation order / 实施顺序

1. Wire the existing graph stage, Memory ownership, configuration reconciliation and Capability discovery. Prove that both Dreaming pipelines use the same owner and that graph queries remain available with recompute disabled. / 先接通现有图阶段、Memory 所有权、配置重协调与能力发现。验证两条 Dreaming 路径共用所有者，以及停用期间图查询仍可用。
2. Consolidate SQLite publication and reader consistency. Move the existing algorithms and their tests to the companion dependency graph, wire bounded IPC, and retire the production in-process compute path and split publication methods. / 收拢 SQLite 发布和读一致性。迁出既有算法及其测试，接上有界 IPC，清理生产进程内计算和分表发布路径。
3. Connect the companion to existing packaging and release gates. Exercise real lifecycle and failure cases, compare release footprints, and reconcile `FEATURE_LOCATOR.md` and the affected reference docs against production entry points. / 接通伴随程序打包与发行门禁，验证真实生命周期及故障，比较发行构建资源，再根据生产入口校对 `FEATURE_LOCATOR.md` 与相关参考文档。

## Scope and verification / 范围与验证

Preserve the current graph authorization, wire response, Panel rendering and general memory search. Keep site-wide graph scheduling, user-facing configuration UI, algorithm redesign and broader Memory process isolation outside this slice. The builder chooses module boundaries, exact IPC encoding, data limits and error types to fit existing conventions. Production dependencies must keep the graph recompute algorithms out of the `aleph-server` executable. Use existing packaging and release validation for the companion on supported platforms. / 保持现有图查询授权、RPC 响应、Panel 渲染及一般检索行为。全局调度器、设置界面、算法重写和 Memory 整体进程隔离另行处理。实现时依照现有边界选择模块、编码、限额与错误类型。发布版 `aleph-server` 的依赖图应排除重算算法，经现有发行渠道提供伴随程序。

Verify cold boot and discovery without a provider PID, a real recompute and clean exit, reads with cold and retained caches, partition isolation, concurrent stop and replace, corrupt or malformed output, timeout/crash, rollback on a failed commit, and recovery on the next eligible cycle. Report binary size and resident memory for comparable release builds and measure the one-shot cost on a seeded corpus. Report platform evidence at the level actually observed. / 验证冷启动与发现无 Provider 进程、真重算及退出、冷缓存与保留数据查询、分区隔离、并发停用及换版、非法结果、超时/崩溃、数据库失败回滚及下次重算恢复。用可比发行构建测量二进制体积、常驻内存和种子语料单次重算成本，并据实记录平台覆盖。

[p2]: https://github.com/earendil-works/pi/blob/8d91521bf51a18cb362bfc651ea483bcc92a6914/apps/p2/src/hosts/session-workers.ts#L147
[chord]: https://github.com/earendil-works/pi/blob/8d91521bf51a18cb362bfc651ea483bcc92a6914/packages/chord/src/host/host.ts#L979
[cordis-rs]: https://github.com/dshbox/cordis-rs/blob/9722d6844abe46567a22f18e4a2d7bae95825319/crates/cordis-core/src/fiber/mod.rs#L1009
[cordis]: https://github.com/cordiverse/cordis/blob/6b5d9a2e74f3be7ba7b711228310eddf0f5f2dba/packages/core/src/fiber.ts#L592
[dsh]: https://github.com/deepseek-ai/deepseek-harness/blob/841f76d3c51966375ebed9b25512ebce4ac02079/vendor/cordis/src/fiber.ts#L444
[durable]: https://github.com/earendil-works/pi/blob/8d91521bf51a18cb362bfc651ea483bcc92a6914/packages/durable/docs/spec.md#L4128
