# Zahir Projection Implementation Plan

> **For agentic workers.** Use superpowers:executing-plans or superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax.

**目标 / Goal.** 通过现有生产入口降低工具发现和宿主快照的成本。 Reduce the cost of tool discovery and host snapshots through existing production entry points.

**架构 / Architecture.** 从已捕获的注册表和所有权读取派生结果，复用 facet 语义，只在调用者需要描述符时构建它。Derive results from captured registry and owner data, share facet semantics, and build descriptors when the caller needs them.

**技术 / Tech stack.** Rust, existing Aleph test fixtures, `std::time::Instant`.

**规格 / Spec.** [Zahir projection design](../specs/2026-12-04-zahir-projection-design.md)

## 约束 / Global constraints

在 `work/zahir-durable-cordis` 工作检出操作。注册表 cursor 来自同一发布，所有者来自独立读取。保留注册表、所有权和投影的现有交付语义。对 `706e9f95c` 和改动后版本使用相同探针和编译配置，覆盖 100/1,000 个工具、简单和嵌套 schema、全量/稀疏/空作用域。

Work in `work/zahir-durable-cordis`. Read the registry cursor from its publication and owners in a separate observation. Preserve existing registry, ownership, and projection delivery semantics. Use the same probe and build profile for `706e9f95c` and the changed code, with 100 and 1,000 tools, small and nested schemas, and full, sparse, and empty scopes.

## 审阅焦点 / Review focus

- 工具空作用域仍可返回匹配非工具条目。 An empty tool scope can still return matching non-tool entries.
- `ExternalEffect` 继续依据工具已有来源和重放属性判定。 `ExternalEffect` continues to depend on the existing source and replay attributes.
- 特殊条目与工具重名时保留现有覆盖规则。 Preserve current special-entry precedence when a tool shares its ID.
- 撤销、换代或可见性变化后，快照和订阅反映当前有效绑定。 Snapshots and subscriptions reflect live bindings after revocation, replacement, or a visibility change.
- 旧日志与已跟踪调用仍由现有恢复状态分辨。 The existing recovery states distinguish legacy history and tracked calls.

## 文件 / Files

| File | Role |
| --- | --- |
| `src/capability/backend.rs` | 作用域判定与描述符构建 / Scope filtering and descriptor construction |
| `src/capability/zahir_facade.rs` | 发现和宿主快照 / Discovery and host snapshots |
| `examples/zahir_projection_probe.rs` | 可复现的生产路径测量 / Reproducible measurement through the production APIs |
| `examples/zahir_projection_probe/checks.rs` | 公开入口与 SQLite 恢复回归 / Public API and SQLite recovery regressions |
| `docs/reference/FEATURE_LOCATOR.md` | 事实源与生产入口 / Current authorities and entry points |
| `docs/reference/ARCHITECTURE.md` | 投影和恢复语义 / Projection and recovery semantics |
| `docs/superpowers/runs/2026-12-04-zahir-projection-run.md` | 命令、测量、验证限制 / Commands, measurements, and verification limits |

## 1. 基线和复现探针 / Baseline and reproducible probe

- [x] Use `examples/zahir_projection_probe.rs` to measure `ZahirFacade::describe` and `ProjectionHost::attach`. Use 100 and 1,000 tools, 10% with an external-effect facet, simple and nested schemas, and full, sparse, and empty scopes. Keep setup and correctness assertions outside the timed sections. The standalone entry avoids the memory cost of building the lib test binary for measurement.
- [x] Pin the baseline at `706e9f95c` with an identical probe fixture in a separate checkout. Attempt `cargo test --locked --offline -p alephcore --lib capability:: -- --test-threads=2`; rustc was killed before tests ran. Collect separate benchmark executions and verification results in steps 2 and 3.

## 2. 生产投影与行为验证 / Production projection and parity

- [x] In `backend.rs`, add `ToolBackendAdapter::tool_in_scope(tool: &ToolCapabilityDescriptor, scope: &Scope) -> bool`. Share kind and exact namespace matching with `descriptor_in_scope` and use `tool_facets` for the requested facet.
- [x] Apply the predicate before descriptor construction in `snapshot_capabilities` and `enumerate`. Preserve each API's existing visibility behavior and the registry revision of the captured publication.
- [x] In `ZahirFacade::describe`, select visible, unshadowed tools with a live owner before constructing each descriptor. Preserve the registry cursor and existing special and resource contributions.
- [x] In `snapshot_entries_in_scope_from`, select tool IDs before `OwnershipTree::generations_for`. Use the observed keys to obtain entries from the same registry cut.
- [x] Run `cargo test --locked --offline -p alephcore --example zahir_projection_probe` on both revisions. This exercises the public capability and SQLite recovery APIs using a small test binary after the lib test build was killed. Record the results for scoped discovery, visibility, special precedence, owner invalidation, and four durable recovery outcomes. Compare both runs of the latency probe under the same profile.

## 3. 文档与提交 / References and commits

- [x] Check the current Zahir, Capability, and recovery descriptions in `FEATURE_LOCATOR.md` and `ARCHITECTURE.md` against production startup and the behavior proved by tests. Preserve dated history and record the two benchmark revisions, commands, result counts, p50, p95 and production line deltas.
- [x] Run scoped format and diff checks, obtain an independent read-only review of the code and regression evidence, and commit the projection and verified document updates on the isolated branch.
