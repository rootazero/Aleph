# Capability Group implementation evidence / 能力组实施证据

The approved production members are Terminal and derived Memory. Group writes go through the canonical configuration lock, and each source reports its own startup or cleanup outcome. / 已批准的生产成员为 Terminal 与派生 Memory。组写入经过统一配置锁，各成员的启动或清理结果由其源端报告。

[Design / 设计](../specs/2026-12-02-capability-group-design.md) · [Plan / 计划](../plans/2026-12-02-capability-group.md) · [Production reference / 生产参考](../../reference/ARCHITECTURE.md#capability-group-composition--能力组编排)

## Reference mapping / 参考实现映射

| Reference / 参考 | Pattern observed / 实现模式 | Aleph mapping / Aleph 落地 |
|---|---|---|
| DeepSeek Harness `841f76d3c5`, `vendor/loader/src/config/group.ts` | Stable entry IDs drive group update and child disposal. Failures are reported per child. / 以稳定 ID 差量更新和清理，按子项报告失败。 | Stable member IDs and per-source receipts let successful siblings keep their state. / 稳定成员 ID 和独立源端回执保留已成功成员的状态。 |
| Cordis `6b5d9a2`, `packages/loader/src/config/group.ts` | `EntryGroup` owns a child lifecycle under its parent context. / `EntryGroup` 在父 context 下管理子项生命周期。 | The group persists composition intent, and the native provider owns its running resources and cleanup. / 组持久化编排意图，原生提供者持有并清理运行资源。 |
| Cordis RS `9722d68`, `crates/cordis-loader/src/plan.rs` | Typed `EntryGroup` validates structural membership during plan construction. / 类型化 `EntryGroup` 在生成计划时校验成员结构。 | Typed member IDs enforce one group per member before publishing desired configuration. / 发布配置意图前，以类型化成员 ID 校验唯一归属。 |
| Pi p2 `8d91521bf`, `apps/p2/src/runtime/durable.ts` | Rebuilds composition, updating the cached snapshot after successful assembly. / 重组成功后才替换缓存视图。 | Config commits validate candidate membership and retirement before replacing the current view. / 替换当前视图前校验候选归属和旧成员清理状态。 |
| Pi Durable `8d91521bf`, `packages/durable/src/harness/task-graph.ts` | Task graph provisions only the required component and releases it when ownership ends. / task graph 只挂载所需组件，归属结束后释放。 | Terminal stays Cold until authorized demand. Derived Memory starts only when effectively enabled and releases its bundle on stop. / Terminal 保持 Cold 直至获得授权的需求，派生 Memory 按有效开关启动并在停止时释放 bundle。 |
| Pi Chord `8d91521bf`, `packages/chord/src/host/attempt.ts` | Validates dependencies before activation and drains calls before close. / 激活前验证依赖，关停前排空调用。 | Validate ownership transitions before saving and close native admission before drain. Transfer requires cleanup evidence. / 保存前校验归属变更，排空前关闭原生准入，迁移要求清理回执。 |

## Production entry points / 生产入口

| Entry / 入口 | Evidence in source / 源码证据 |
|---|---|
| Startup and shutdown / 启动和停机 | [Composition root](../../../src/bin/aleph-server/commands/start/mod.rs) · [Startup resources](../../../src/bin/aleph-server/commands/start/builder/startup_resources.rs) |
| Operator tool / 操作员工具 | [Typed requests](../../../src/capability/group/tool.rs) · [Gateway invocation](../../../src/gateway/handlers/tools_invoke.rs) |
| Writes and explicit reload / 持久化与显式重载 | [Config patcher](../../../src/config/patcher.rs) · [Gateway reload](../../../src/gateway/handlers/config.rs) |
| Source admission and outcomes / 源端准入与回执 | [Group runtime](../../../src/capability/group.rs) · [Terminal source](../../../src/capability/tool_adapters.rs) · [Memory stop receipt](../../../src/memory/runtime/stop.rs) |
| Native lifecycle integration test / 原生生命周期集成测试 | [Gateway and Terminal companion test](../../../src/gateway/capability_terminal_tests/capability_group.rs) |

## macOS verification / macOS 验证

Ran the focused Core suites with `cargo test --locked --offline -p alephcore --lib <filter>`. The companion cases used a built `aleph-terminal-provider` through `ALEPH_TASK4A_COMPANION`. / 使用上述 Cargo 命令运行 Core 定向套件。真实 companion 用例通过 `ALEPH_TASK4A_COMPANION` 指向已构建的 `aleph-terminal-provider`。

| Suite / 套件 | Passed / 通过 |
|---|---:|
| Group configuration and Gateway integration (`capability_group`) / 组配置和 Gateway 集成 | 14 |
| Group stop and restart with the real Terminal companion / 真实 Terminal companion 停用和重启 | 1 |
| Memory runtime and configuration patcher / Memory 运行时和配置补丁 | 64 |
| Native Terminal provider including the verified install fixture / 原生 Terminal 与已验证安装用例 | 19 |
| Gateway event classification, tool invocation, authorization, and configuration / Gateway 事件分类、工具调用、授权和配置 | 59 |

The Group integration exercised operator discovery and invocation, member denial, stop fences, stale revision rejection, persisted transfer, and removal of the final group. The real Terminal case obtained a `Stopped` cleanup receipt, checked that the retired session was unavailable, and confirmed a higher generation on the next authorized Spawn. / Group 集成覆盖操作员发现和调用、普通成员拒绝、停止时限制准入、拒绝过期版本、迁移持久化，以及删除最后一个组。真实 Terminal 用例取得 `Stopped` 清理回执，确认旧会话不可用，并验证下一次授权 Spawn 使用更高代际。

`cargo check --locked --offline -p alephcore --lib --bin aleph-server` passed. The verification scope was macOS and the selected Core suites. The older Terminal config revision replacement fixture requires a second companion build and remained ignored. Failure and cancellation regression evidence comes from the native provider tests. / 上述 `cargo check` 通过。本轮验证覆盖 macOS 和定向 Core 套件。既有的 Terminal 配置版本替换用例依赖第二个 companion 构建，本轮保持忽略。失败与取消的回归证据来自原生成员测试。
