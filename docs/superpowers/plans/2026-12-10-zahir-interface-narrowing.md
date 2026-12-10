# Zahir 接口收敛实施计划 / Zahir interface narrowing implementation plan

> **For agentic workers:** Use `superpowers:executing-plans` for native execution. Track each step with the checkboxes below. / 在当前会话执行，并用下列复选框记录进度。

## 目标与架构 / Goal and architecture

让 Zahir 的公共 Rust 接口对应实际能力契约，用可复跑的验证覆盖 Agent、Gateway 和插件行为。 / Align the public Rust facade with the implemented capability contract and verify Agent, Gateway, and plugin behavior with reproducible checks.

能力来源发布并撤销状态，Zahir 派生作用域描述和租约，Agent Harness 与协议适配器使用各自的生产入口。 / Capability sources publish and revoke their state. Zahir derives scoped descriptions and leases. The Agent Harness and protocol adapters use their production entry points.

[Capability Plane](../../reference/ARCHITECTURE.md#capability-plane) · [插件能力发布设计 / Plugin capability publication design](../specs/2026-12-09-plugin-capability-convergence-design.md)

## 约束 / Constraints

持久化与协议契约由源头持有。以 `4352331923` 为基线，使用同一探针、构建参数和主机。记录实际运行结果与构建限制。 / Persisted data and wire contracts remain source-owned. Use `4352331923` as the baseline with the same probe, build flags, and host. Record observed results and build limitations.

| 验收边界 / Review focus | 验证 / Check |
| --- | --- |
| 隐藏、空、窄作用域 / Hidden, empty, and narrow scopes | 现有 Zahir 单测与探针中的作用域对照 / Existing Zahir unit tests and the probe's scope comparisons |
| 冷发现、无加载 / Cold discovery without loading | 检查插件 Tool 的确切 ID、状态及 WASM 读取和实例计数 / Assert the exact plugin Tool ID, state, and WASM read and instantiation counts |
| 陈旧或拒绝的执行 / Stale or denied execution | 既有 canonical 插件调用、替换和拒绝测试 / Existing canonical plugin execution, replacement, and denial tests |
| 真实协议发现 / Production protocol discovery | 既有 MCP canonical 列表、通知和权限测试，以及 Gateway typed describe 测试 / Existing canonical MCP list, notification, and authorization tests, plus Gateway typed describe tests |
| Rust API 下游 / Rust API consumers | 搜索受跟踪源码、插件 SDK 与共享协议，检查所有实施者 / Search tracked sources, the plugin SDK, and shared protocols, and check every implementer |

## 1. 冻结基线 / Freeze the baseline

- [x] 用 `graphify extract src/capability --code-only` 生成子系统基线并查询 Zahir、Tool 来源和托管视图。同期启动仓库根目录抽取，复用其 AST 缓存完成最终刷新。 / Capture the subsystem baseline with `graphify extract src/capability --code-only` and query Zahir, the Tool source, and hosted views. Start a repository-root extraction and reuse its AST cache for the final refresh.
- [x] 执行 `cargo build --locked -p alephcore --example zahir_projection_probe` 并独立运行探针三次，保留 CSV。 / Build the existing probe, run it three times, and retain its CSV.

## 2. 删除未消费的投影接口 / Remove the unused projection API

- [x] 在 `src/capability/{facade,events,zahir_facade}.rs` 删除 `Zahir::project`、`TransportTarget`、`Projection` 及实现，保留作为描述符字段的 `ProjectionMetadata`。 / Remove the API, its implementations, and its result and target types. Retain descriptor `ProjectionMetadata`.
- [x] 在 Capability、插件生命周期及 Gateway describe 验证中，删除重复断言，并通过 `Zahir::describe` 保留可见身份、冷态与唯一性检查。 / Remove redundant assertions and preserve identity, cold state, and uniqueness checks through `Zahir::describe` in the affected tests.
- [x] 执行 `cargo check --locked -p alephcore --lib --tests --examples`，检查生产、单测和示例编译边界。 / Check the production, unit-test, and example targets with `cargo check --locked -p alephcore --lib --tests --examples`.
- [x] 执行 `cargo test --locked -p alephcore --example zahir_projection_probe`。 / Run the probe tests with `cargo test --locked -p alephcore --example zahir_projection_probe`.
- [x] 尝试用 `cargo test --locked -p alephcore --lib --no-run` 构建 Core 测试程序。Windows `rustc` 以 `0xc0000409 (STATUS_STACK_BUFFER_OVERRUN)` 退出，未运行这批 Core 单测。 / Attempt the Core test build. Windows `rustc` exited with `0xc0000409 (STATUS_STACK_BUFFER_OVERRUN)` before the focused Core unit tests could run.
- [x] 运行独立的 `mcp_scope_isolation` 和 `plugin_visibility` 集成测试。 / Run the standalone `mcp_scope_isolation` and `plugin_visibility` integration tests.

## 3. 校对文档与前后证据 / Align documentation and compare evidence

- [x] 对齐 Architecture、Feature Locator、Subsystem Routing 与研究总纲中的概念和真实接口。 / Align concepts and production entry points in Architecture, Feature Locator, Subsystem Routing, and the research document.
- [x] 用相同命令复测候选，检查结果规模，比较各次的 P50/P95 及波动，并统计变更 Rust 文件的行数。 / Repeat the same probe on the candidate, verify result counts, compare P50 and P95 and their spread, and count Rust lines in the changed files.
- [x] 检查格式、文档链接、源码引用及更新后的图谱。 / Check formatting, document links, source references, and the refreshed code graph.

## 验证记录 / Verification record

基线为 `43523319232b3841ef4d7ed9b60b3feeb6856c50`。候选为本次工作树。两版探针都用 `cargo build --locked -p alephcore --example zahir_projection_probe` 在 Windows MSVC、Intel Core i9-13900H 与 Rust 1.99.1 上构建。 / The baseline is `43523319232b3841ef4d7ed9b60b3feeb6856c50`. The candidate is this working tree. Both probes used `cargo build --locked -p alephcore --example zahir_projection_probe` on Windows MSVC, Intel Core i9-13900H, and Rust 1.99.1.

| 项目 / Measure | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| 七个变更 Rust 文件的行数 / Physical lines in the seven modified Rust files | 14,248 | 14,190 |
| `Zahir::project` 的仓内生产调用 / In-repository production calls to `Zahir::project` | 0 | 0 |
| Capability Graphify 子图节点 / Capability graph nodes | 2,487 | 2,478 |
| Capability Graphify 子图连线 / Capability graph edges | 7,563 | 7,534 |

`cargo check --locked -p alephcore --lib --tests --examples` 通过。候选行为探针的 8 项测试全部通过。改动的 Rust 文件采用仓库的 Rust 2021 格式，全部通过检查。全仓格式检查报告的 34 个文件均位于本次变更之外。变更文档的 69 处相对链接通过路径和标题检查。 / `cargo check --locked -p alephcore --lib --tests --examples` passed. All eight candidate probe tests passed. The changed Rust files passed formatting under the repository's Rust 2021 edition. The workspace-wide check reported differences in 34 files outside the patch. All 69 changed relative documentation links passed path and heading validation.

完整 Core 测试程序在 Windows 上触发 `rustc` 的 `0xc0000409 (STATUS_STACK_BUFFER_OVERRUN)`。本轮对 `capability::zahir_facade`、`stage_f_`、`stage_g_`、Gateway typed describe 和 MCP Face Core 单测的覆盖限于类型检查。独立的 `mcp_scope_isolation` 运行 3 项、`plugin_visibility` 运行 1 项，全部通过。与行为探针合计，运行了 12 项 Rust 测试，0 项失败。 / The full Core test executable hit `rustc` exit `0xc0000409 (STATUS_STACK_BUFFER_OVERRUN)` on Windows. The focused Zahir, Stage F and G, Gateway typed describe, and MCP Face Core unit tests were type-checked. Separately, three `mcp_scope_isolation` tests and one `plugin_visibility` test passed. With the behavior probe, 12 Rust tests ran and none failed.

仓库已有 Markdown 检查器的自测通过。全仓扫描仍报告 193 处既有缺失目标，变更文档中为 0，按相对文件和链接目标与基线对照也没有新增。 / The repository Markdown checker's self-test passed. Its full scan still reports 193 existing missing targets, with zero in changed documents and zero new entries when matched to the baseline by file and target.

实时协议验证使用候选 `aleph-server` 和仓库的 `qa/mcp_face/run.sh`，每个场景使用独立数据目录和回环端口。`handshake` 的 24 项和 `tools` 的 9 项驱动断言全部通过。 / Live protocol checks used the candidate `aleph-server` and the repository’s `qa/mcp_face/run.sh`, with a separate data directory and loopback port for each scenario. All 24 `handshake` and nine `tools` driver assertions passed.

基线与候选的 `list_changed` 场景均有 7 项通过、2 项失败。两版的静态插件停用与启用均改变了 `tools/list`，两次 SSE 通知均超时。MCP 拉取列表会读取当前插件可见性，SSE 由规范 Tool 注册表发布与暴露配置变更唤醒。这个既有缺口的回归入口是同一个线上协议场景，修复点在静态插件可见性的发布路径。 / The baseline and candidate each passed seven `list_changed` assertions and failed two. Disabling and enabling the static plugin changed `tools/list` in both builds, and both SSE notifications timed out. MCP list reads current plugin visibility. SSE wakes on canonical Tool registry publications and exposure configuration changes. Use the same live protocol scenario for regression coverage when wiring static plugin visibility into publication. [MCP Face](../../../src/gateway/mcp_face/mod.rs) · [Plugin source](../../../src/extension/mod.rs) · [Live MCP QA](../../../qa/mcp_face/run.sh)

仓库根目录的 `graphify-out/graph.json` 已更新，包含 128,261 个节点和 357,922 条连线。查询确认 `Zahir`、`ProjectionHost::attach` 和 `ToolHandlerRegistry` 指向当前生产源码。Graphify 的本地 AST 运行缺少 46 个 SQL 文件的解析支持，另有 2 个 Swift 文件只部分解析。Windows 上的临时查询索引在 Capability 与 Browser Provider 两个子图上逐项与标准运行结果核对，节点、边与元数据一致。 / The refreshed `graphify-out/graph.json` contains 128,261 nodes and 357,922 links. Queries resolved `Zahir`, `ProjectionHost::attach`, and `ToolHandlerRegistry` to their current production source. This local AST run could not parse 46 SQL files and partially parsed two Swift files. The temporary Windows lookup index matched the standard Graphify output element for element, including its nodes, links, and metadata, in the Capability and Browser Provider subgraphs.

### 探针计时 / Probe timings

两版可执行文件按交替顺序各运行 5 次。每次覆盖 24 个场景，每场景预热 15 次并采样 75 次，每版共计 9,000 次计时。探针检查结果数量、能力身份、所有者与游标。表中每列是五次独立运行各自 P50 或 P95 的中位数，单位为毫秒。 / The two executables ran five times each in alternating order. Each process ran 24 scenarios with 15 warmups and 75 samples per scenario, for 9,000 timings per version. The probe checks result counts, capability identity, owners, and cursors. Each table cell is the median of the five process-level P50 or P95 measurements, in milliseconds.

| 入口 / Entry point | 1,000 个 Tool，嵌套 schema / 1,000 Tools, nested schema | 基线 P50 / Baseline | 候选 P50 / Candidate | 基线 P95 / Baseline | 候选 P95 / Candidate |
| --- | --- | ---: | ---: | ---: | ---: |
| `describe` | 全量 / Full | 43.354 | 43.435 | 51.457 | 50.469 |
| `describe` | 10% 可见 / 10% visible | 6.365 | 6.425 | 7.383 | 8.216 |
| `ProjectionHost::attach` | 全量 / Full | 4.804 | 4.802 | 6.151 | 6.263 |
| `ProjectionHost::attach` | 10% 可见 / 10% visible | 2.720 | 2.697 | 3.209 | 3.478 |

首轮 24 个场景中，配对 P50 的中位变化为 −1.45% 至 +3.17%，P95 为 −18.71% 至 +35.38%。用干净的分离检出重新构建基线探针，再重复同样的五组配对，P50 的中位变化为 −3.34% 至 +1.23%，P95 为 −23.19% 至 +30.46%。两轮中各自全部 48 组指标的两版五次测量范围均重叠，未观察到可归因于删除 `Zahir::project` 的稳定加速。原始 CSV、采样脚本与日志保存在 `.superpowers/zahir-interface-evidence/`，第二轮保存在其中的 `detached-baseline-pair/`。 / Across the first 24 scenarios, the median paired changes ranged from −1.45% to +3.17% for P50 and −18.71% to +35.38% for P95. Rebuilding the baseline probe from a clean detached checkout and repeating the five pairs yielded P50 changes from −3.34% to +1.23% and P95 changes from −23.19% to +30.46%. Both rounds had overlapping five-run ranges across all 48 metric rows. Neither round detected a consistent speedup attributable to removing `Zahir::project`. The raw CSVs, sampling script, and logs are in `.superpowers/zahir-interface-evidence/`, with the repeat in `detached-baseline-pair/`.
