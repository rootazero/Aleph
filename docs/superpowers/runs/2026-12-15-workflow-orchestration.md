# 工作流编排验证 / Workflow orchestration verification

基线 / Baseline `02cd0daac0f4586da6baa53b7a4f72d0700c9a49` · [设计与参考快照 / Design and references](../specs/2026-12-15-workflow-orchestration-design.md) · [计划 / Plan](../plans/2026-12-15-workflow-orchestration.md) · [用户入口 / Commands](../../reference/WORKFLOW_TEMPLATES.md)

## 调度决策 / Scheduling decision

选用 A。会话任务和工作流步骤共用 Tasks 存储，工作流与团队分别领取。用户明确发起工作流，模型仍可直接用 Tasks 和普通子代理。起草、执行和记忆归属分开，临时角色不会取得注册成员身份。

A shares task storage and isolates claims. Explicit user intent starts workflows. Ordinary tracking and parallel delegation remain independent. An ephemeral role does not acquire a registered member's identity or memory destination.

[五版实验 / Five variants](../../../qa/workflow_variants.py) 在 SQLite 上执行同一组输入与故障。结果衡量调度模型，不能推断 Rust 服务端到端性能。The experiment checks state transitions on SQLite. It does not measure the Rust server.

| 方案 / Variant | 场景通过 / Passed | 观察 / Observation |
|---|---:|---|
| A 共享存储、分开调度 / Separate schedulers | 7/7 | 团队变慢时工作流先结束 / Workflow finishes earlier under team load |
| B 共享循环 / Shared loop | 7/7 | 慢团队场景整批更快 / Lower combined time under team load |
| C 镜像状态 / Mirrored state | 6/7 | 写入中断后分歧 / Interrupted writes diverge |
| D 内存图 / In-memory graph | 4/7 | 重启和未知结果重复投递 / Redelivery on restart and uncertain outcomes |
| E 临时团队 / Temporary team | 2/7 | 成员记忆串写，主库缺失 / Misrouted writes and missing root records |

正确性通过后，每场景预热四轮，交错测量 30 对。Four warmups and 30 interleaved pairs per scenario, limited to variants that passed the correctness checks.

| 场景 / Scenario | 整批中位 / Batch median ms | 整批 p95 / Batch p95 ms | 工作流中位 / Workflow median ms | 步/秒 / Steps/s |
|---|---:|---:|---:|---:|
| A 无团队 / No team | 79.677 | 96.175 | 72.471 | 24.44 |
| B 无团队 / No team | 80.617 | 92.310 | 73.588 | 24.66 |
| A 慢团队 / Slow team | 279.286 | 302.673 | 187.173 | 35.57 |
| B 慢团队 / Slow team | 260.091 | 288.749 | 253.630 | 38.13 |

## 调度查询 / Dispatch query

[查询对照 / Query comparison](../../../qa/workflow_due.py) 使用 SQLite 3.54.1 内存库、相同索引和数据，读取生产 SQL。每轮比对完整返回行，含外会话、无归属和等待 Loop 绑定的对照记录。比较的是新增调度器的两种查询写法，旧版没有该调度器。

SQLite 3.54.1 in memory with identical indexes and rows. Every sample compares full result sets, including negative controls for foreign tasks, missing ownership and pending loop registration. The correlated query is an earlier implementation of the new scheduler. The baseline release had no such scheduler.

| 运行 / Runs | 活跃 / Active | 每图步数 / Width | 相关子查询中位、p95 / Correlated µs | 活跃索引中位、p95 / Indexed µs |
|---:|---:|---:|---:|---:|
| 10000 | 0 | 1 | 6643.436 / 11709.540 | 8.568 / 19.998 |
| 10000 | 1 | 1 | 9223.422 / 12084.511 | 15.465 / 38.806 |
| 10000 | 100 | 2 | 11193.131 / 14293.519 | 196.311 / 250.420 |
| 1000 | 1000 | 2 | 1298.722 / 2037.585 | 1118.612 / 1751.807 |
| 1 | 1 | 1000 | 5.132 / 7.492 | 56.588 / 94.145 |

采用按活跃步骤索引后去重的查询，避免每轮遍历历史运行。单图千步全部活跃时，原查询找到首个匹配即可结束，新查询需去重，实测中位增加 51.456 微秒。查询加速不能外推到模型推理、工具执行或完整工作流。

The partial index avoids rescanning completed runs. For a single wide active graph the correlated lookup stops at the first hit, while the indexed query deduplicates all active steps. Its median increased by 51.456 µs. These results exclude inference, tools and end-to-end execution.
