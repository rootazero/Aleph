# 模型用量记账重构验收 / Model usage accounting verification

基线 / Baseline `e8e2aafcc3` · macOS arm64 · Rust `1.99.1` · SQLite `3.50.4`

设计和实施顺序见 [设计](../specs/2026-12-09-model-usage-accounting-design.md)与 [计划](../plans/2026-12-09-model-usage-accounting.md)。 / The [design](../specs/2026-12-09-model-usage-accounting-design.md) and [plan](../plans/2026-12-09-model-usage-accounting.md) record the approved scope and implementation sequence.

## 对照与落地 / Reference comparison

| 对照 / Reference | 源码中采用的模式 / Observed pattern | Aleph 实现 / Aleph implementation |
| --- | --- | --- |
| pi-extensions `packages/pi-otel/src/durable-projection.ts`、`packages/pi-usage/src/types.ts` | 费用出处随投影保存，供应商额度有独立口径。 / Durable cost provenance and separate quota windows. | 保存请求结算时的费用、来源与覆盖度。 / Freeze the amount, source and coverage at attempt settlement. |
| Orca `src/main/usage/usage-event-attribution.ts`、`src/main/usage/usage-rollup-merge.ts` | 运行归属稳定，聚合沿归属边界。 / Stable attribution bounds rollups. | 由 Core 可信的团队聊天和任务入口写入归因，在聚合前校验会话及任务可见性。 / Attribute at Core team chat and task entry points and check current visibility before aggregation. |
| deepseek-harness `packages/llm/token-meter/src/turn-usage.ts` | 按请求尝试归并用量，终态覆盖采样，失败尝试可保留已报告数据。 / Fold samples by attempt, let terminal values supersede samples, retain reported usage on failed attempts. | 叶子请求各自归并、取消时保存已观测用量，通过现有计量和 trace 路径一次结算。 / Merge per leaf request, settle observed counts on cancellation, and use the existing metering and trace path. |
| Aleph 基线 / Aleph baseline | Gemini 用输出与推理计数的大小猜测是否重叠；fallback 用量依赖最终响应；团队接口分别维护聚合。 / Gemini inferred overlap by comparing counts, fallback metering depended on the final response, and team adapters maintained separate rollups. | 协议声明计数语义，按实际发出和上游报告的两个模型标识保存，RPC 与工具共用 Core 报表。 / Normalize by protocol, store dispatched and reported model IDs separately, and share the Core report between RPC and tool. |

## 同数据基准 / Matched SQL benchmark

运行 `python3 qa/model_usage_sql_benchmark.py --repeats 15 --sizes 20000 200000`。脚本从基线和当前源码取出查询，使用种子 `20261209` 生成同一数据，开启 WAL、`synchronous=NORMAL`。20,000 条 trace 中有 15,053 条用量记录，200,000 条中有 149,908 条。两版所有旧口径查询逐行一致。 / The script extracts both queries from source, generates a matched file-backed WAL dataset with seed `20261209`, uses `synchronous=NORMAL`, and verifies that all legacy result rows agree.

| Trace 数 / Rows | 旧口径查询 / Legacy query | 基线 p50 / p95 ms | 当前 p50 / p95 ms | p50 倍数 / Speedup |
| ---: | --- | ---: | ---: | ---: |
| 20,000 | 2 个 Agent，全历史 / Two agents, all history | 8.616 / 9.385 | 0.041 / 0.048 | 210× |
| 20,000 | 2 个 Agent，最近 20% / Two agents, latest 20% | 8.224 / 8.411 | 0.013 / 0.015 | 633× |
| 20,000 | 1,000 个 Agent，全历史 / All agents, all history | 36.274 / 38.535 | 23.622 / 23.929 | 1.54× |
| 200,000 | 2 个 Agent，全历史 / Two agents, all history | 83.844 / 86.047 | 0.322 / 0.358 | 260× |
| 200,000 | 2 个 Agent，最近 20% / Two agents, latest 20% | 83.062 / 84.749 | 0.067 / 0.072 | 约 / approx. 1,240× |
| 200,000 | 1,000 个 Agent，全历史 / All agents, all history | 369.199 / 383.369 | 310.907 / 323.676 | 1.19× |

| 200,000 条 trace / 200,000 traces | 基线 / Baseline | 当前 / Current |
| --- | ---: | ---: |
| 重连 p50，2 个 Agent 全历史 / Reconnect p50, two agents all history | 84.046 ms | 0.627 ms |
| 重连 p50，2 个 Agent 最近 20% / Reconnect p50, two agents latest 20% | 84.022 ms | 0.186 ms |
| 重连 p50，1,000 个 Agent 全历史 / Reconnect p50, all agents | 371.919 ms | 303.317 ms |
| 旧格式单行插入 p50 / p95 / Legacy single insert p50 / p95 | 0.025 / 0.197 ms | 0.058 / 0.266 ms |
| 有归因单行插入 p50 / p95 / Attributed single insert p50 / p95 | — | 0.042 / 0.067 ms |
| SQLite 文件大小 / SQLite file size | 68,366,336 B | 70,701,056 B |
| 用量迁移 / Usage migration | — | 184.91 ms |
| 新口径，15,053 次团队尝试 p50 / p95 / Team report SQL p50 / p95 | — | 56.895 / 59.438 ms |

新建索引使选择性查询从扫表切换到 `idx_trace_usage_agent_time`，团队归因按 team/time 筛选。代价是 200,000 条样本多占 2.33 MB（3.42%）和额外写入时间。写入样本较小，首次运行和重连均保留 OS 页缓存。表中是 SQL 执行时间，页面耗时还包括权限检查、Gateway 传输和渲染。 / Query plans confirm indexed agent/time and team/time lookups. The 200,000-row dataset adds 2.33 MB (3.42%) of storage and incurs additional write latency. Writes use a small sample, and the OS page cache remains warm across reconnects. These are SQL timings, before application visibility checks, transport and rendering.

## 真实入口 / Live entry points

- `python3 qa/model_usage_gateway.py --server target/debug/aleph-server --out <new-directory>` 使用隔离 Gateway 和本地脚本 Anthropic 服务。Desktop IPC 的请求、数据库与 `teams.usage` 对得上：1 次调用，100 输入、12 输出、112 总量，价格未知。配对 Web v1 普通成员读到自身团队同口径的数据，并被拒绝访问另一团队。停止并重启 Gateway 后，报表、尝试键和 JSON 事件逐项相等。 / The isolated Gateway and scripted Anthropic service reconcile Desktop IPC reads with persistence, check paired Web member allow and deny cases, and compare the report, attempt keys, and event payloads after restart.
- 重启验收捕获了 trace 旧迁移反复重建表的问题。SQLite 的表内 `UNIQUE` 索引没有 `sqlite_master.sql`，改用索引列识别之后，新增字段和不含归因的旧行都可跨启动保留。 / The restart check exposed a repeated trace rebuild. SQLite omits `sqlite_master.sql` for implicit unique indexes, so the migration now checks indexed columns and preserves usage attribution and legacy rows across boots.
- 在客户端上分别重复读取一次调用的 Team Runs 报表 25 次。Desktop IPC p50 / p95 为 0.556 / 0.795 ms，配对 Web v1 为 0.711 / 0.936 ms。计时覆盖 RPC 往返、服务端授权和查询。现有基线没有 Team Runs 模式，表格中的历史查询另用同一数据做了前后对比。 / Each transport read the one-attempt report 25 times, including the RPC round trip, authorization, and query. Desktop IPC measured 0.556 / 0.795 ms p50 / p95 and paired Web v1 measured 0.711 / 0.936 ms. The matched baseline comparison above covers the existing legacy query.
- `qa/nsh_s3_chat/run.py --restoration` 通过原生 Shell 和 Chromium，Chrome Dashboard 读取一次调用、112 Token。 / The restoration replay passed in the native Shell and Chromium, including a one-attempt, 112-token Dashboard report.
- `--rich` 的原生 Chat 和 Chromium 历史回放均验证最近完成回合为 448 Token，原生水位为最近请求的 112 Token。完整 rich 流程在后续的滚动步骤超时，随后两次重跑在 macOS 窗口未进入前台时停止。 / The rich replay checked 448 accumulated turn tokens in native Chat and Chromium history. The native gauge showed 112 for the last request. The broader rich flow timed out on a later scroll assertion, and two retries stopped because macOS did not bring the window on screen.

## 回归与边界 / Regression and coverage

- Rust 定向套件通过，团队 40、数据库 47、定价 50、会话费用 3、会话投影 58、会话存储 118、Core Provider 1,437、支出 88。Protocol、Slot API 和 Shared UI 合计 1,265 项通过。挂载的 `team_usage` 通过真实工具注册表返回与 RPC 相同的报表。Provider 用例覆盖已收到用量的失败尝试、fallback 与取消。会话投影用例覆盖修复先行、费用终态后到以及 SQLite 和文件后端的重复回放。 / Scoped suites passed across teams, database, pricing, session cost, projection, stores, providers, spend, and shared crates. The mounted `team_usage` registry call matched the RPC report. Provider tests cover errors with reported usage, fallback, and cancellation. Projection tests cover late settlement after repair and repeated replay on both stores.
- Panel 用量测试、TypeScript 检查、Web Host Node 测试、原生 bundle 和 Web package 通过。全量 Panel 一轮 613/614，工具折叠用例超时，同一用例单独复跑通过。广域 Rust 命中 Generation 配置样本、Harness 结构守卫及非用量测试错误，执行引擎广域跑还出现栈溢出。用量定向结果与这些广域结果分别记录。 / Panel usage tests, type checking, Web host tests and both bundles passed. The full Panel pass timed out in one collapsed-tool case, which passed in isolation. Broader Rust sweeps encountered generation fixtures, harness guards and non-usage test errors, and execution-engine tests hit a stack overflow.
- 文档纠偏包括 `shared/protocol/src/events.rs` 将缓存比例的计算错误归给 SQL、`MODEL_CATALOG` 的 Token 桶重叠描述，以及 `FEATURE_LOCATOR`、`SUBSYSTEM_ROUTING`、`DESKTOP_SHELL` 的现行入口、计价和显示口径。SQL 汇总计数，Core 负责比例及覆盖语义。 / The protocol comments now place cache ratios in Core, and the catalog identifies reasoning as a subset of generated output. The reference guides document current entry points, pricing, and display semantics.

| 相对 `e8e2aafcc3` 的变更 / Changes since `e8e2aafcc3` | 增加行 / Added lines | 删除行 / Deleted lines |
| --- | ---: | ---: |
| 实现文件，含内嵌测试 / Implementation files, including colocated tests | 2,567 | 889 |
| 独立测试和 QA 文件 / Standalone tests and QA files | 1,077 | 25 |
| 文档及计划 / Documentation and plans | 209 | 3 |

`git diff --check` 通过。全仓 `cargo fmt --all -- --check` 报告 35 个文件，均在本分支变更清单之外。 / `git diff --check` passed. The workspace-wide formatting check reported 35 files, all outside this branch’s changed paths.

当前协议使用 Core 费率与旧历史估算。各接入协议的 fixture 没有可作为实际发票金额使用的上游字段。中止回合已报告的用量写入 trace 与支出账本，会话金额仍随已投影的 assistant run 入账。 / Current adapters use Core rates and legacy history estimates. The exercised protocols provide no authoritative invoice amounts. Observed usage on cancelled attempts remains in trace and spend, while session billing follows projected assistant runs.
