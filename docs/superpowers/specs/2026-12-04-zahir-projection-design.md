# Zahir 投影收敛 / Zahir projection design

## 目标 / Goal

降低 Zahir 从已发布工具注册表构建发现列表和宿主快照的成本。使用同一个 Git 基线测量改善幅度和代码行数，并保留注册表、所有权和投影现有的交付语义。

Reduce the cost of building Zahir discovery lists and host snapshots from a published tool registry. Measure runtime and source size against the same Git baseline, preserving the delivery semantics of the registry, ownership, and projection layers.

## 路线选择 / Approaches

- **本批采用投影收敛。** Pi P2 `apps/p2/src/runtime/durable.ts` 从已发布的注册表组成派生工具快照。Aleph 已有 `CanonicalPublication` 和 `OwnershipTree`，可以直接在捕获的数据上筛选。把筛选移到构建之前需要验证各种作用域、所有者状态和订阅行为的一致性。
- **另行设计受限自动重放。** Pi Durable `packages/durable/src/harness/tool.ts` 在执行前持久化已准备的输入，并在重启时同时校验保存的策略和当前工具的策略。Aleph 已有持久化执行日志和恢复修复，但重启协调器当前没有可信的最终输入。接通重放会改变重启后的执行行为，需要单独验证输入、授权、换代和崩溃重入。用户选择先推进投影。

- **Selected approach.** Pi P2 derives tool snapshots from a published registry composition. Aleph can filter its captured `CanonicalPublication` and `OwnershipTree` data directly. Moving the filter ahead of descriptor construction requires parity across scopes, owner states, and subscription behavior.
- **Bounded automatic replay.** Pi Durable persists prepared input before execution and checks both the stored policy and the current tool policy on restart. Aleph has a durable execution journal and boundary repair. Its restart coordinator lacks trusted final input. Connecting replay changes post-restart execution and requires its own proof for input, authorization, replacement, and crash reentry. The operator selected projection as the first slice.

## 生产路径 / Production paths

1. 用工具种类、命名空间和现有 `tool_facets` 筛选工具。`ToolBackendAdapter::{snapshot_capabilities, enumerate}` 和 `ZahirFacade::describe` 只为最终返回的工具构建描述符并计算指纹。作用域判断复用同一语义，保留特殊条目的覆盖、源可见性和调用者可见性。
2. `ProjectionHost` 驱动的 `ZahirFacade::snapshot_entries_in_scope_from` 只需要筛选工具和绑定，直接用捕获的条目派生结果。复用 `OwnershipTree::generations_for`，保留发布的注册表 cursor 与独立所有权观察。检查第二次扫描和重复构造 ID 是否可从同一候选集合消除。注册、撤销、回收和通知语义由已有入口维护。
3. 使用同一发布切面校验工具注册、替换和撤销。Cordis 的启发是单独验证所有者关闭准入和后续观察到的投影更新。Aleph 的代数与绑定权威仍由 `OwnershipTree` 提供。重启验收覆盖旧日志、未准入、准入结果未知和结算后结果不可用，保存原有执行边界。
4. 随代码校对 `FEATURE_LOCATOR.md` 的当前入口和 `ARCHITECTURE.md` 的 Zahir/恢复描述。把已连线的日志和投影、仅有契约的 `EffectClaim`、生产仍停用的自动重放写清楚。保留历史记录作为当时的证据。

1. Filter tools by kind, namespace, and the existing `tool_facets`. Construct and fingerprint descriptors only for tools returned by `ToolBackendAdapter::{snapshot_capabilities, enumerate}` and `ZahirFacade::describe`. Share scope semantics and preserve special-entry precedence, source visibility, and caller visibility.
2. The `ProjectionHost` path through `ZahirFacade::snapshot_entries_in_scope_from` needs filtered entries and bindings. Derive them from captured entries and reuse `OwnershipTree::generations_for`. Preserve the published registry cursor and the separate owner observation. Derive both sides from one candidate set where it removes redundant scans and IDs. Existing registration, revocation, disposal, and notification entry points retain their semantics.
3. Verify registration, replacement, and revocation through the production publication path. Following the Cordis lifecycle model, verify admission closure and the subsequent observable projection update independently. `OwnershipTree` remains authoritative for bindings and generations. Verify the existing recovery outcomes for legacy history, unadmitted calls, unknown execution, and settled calls with unavailable output.
4. Check the current entry points in `FEATURE_LOCATOR.md` and the Zahir and recovery sections in `ARCHITECTURE.md`. Describe the production journal and projection, the `EffectClaim` contract, and disabled production replay accurately. Retain dated records as historical evidence.

## 验收 / Acceptance

- **正确性。** 使用相同注册表数据对比 ID、描述符、指纹和 cursor，覆盖空结果、全作用域、稀疏 facet、特殊条目覆盖、可见性拒绝、换代和撤销。验证已经运行的订阅最终收到替换后的成员集合，并执行现有持久化恢复测试。
- **测量。** 在同机对 `706e9f95c` 和改动后版本执行相同探针和编译配置。覆盖 100/1,000 个工具、简单和嵌套 schema、全量/稀疏/空作用域。探针记录结果数、样本数、预热和 p50/p95。报告生产路径耗时、触及代码的增删行、测试通过和失败数。100 倍和减半是愿景，报告填实测值。参考项目的源码和测试用例审阅单独标明证据口径。

- **Correctness.** Compare IDs, descriptors, fingerprints, and cursors over the same registry data. Exercise empty, full, and sparse-facet scopes, special-entry shadowing, denied visibility, owner replacement, and revocation. Check that a running subscriber observes the replacement membership and run the existing durable recovery tests.
- **Measurement.** Run the same probe against `706e9f95c` and the changed code with the same build profile on one machine. Exercise 100 and 1,000 tools, small and nested schemas, and full, sparse, and empty scopes. Record result counts, samples, warmup, and p50/p95. Report runtime on production paths, added and removed lines in touched code, and test totals. Report observed results against the aspirational 100× speedup and 50% reduction. Label any reference-project evidence drawn from source and test inspection.
