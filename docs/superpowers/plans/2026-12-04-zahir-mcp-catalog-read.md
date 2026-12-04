# Zahir MCP Catalog Read Implementation Plan / Zahir MCP 目录读取实施计划

> **For agentic workers:** Use superpowers:executing-plans in the parent session, with independent whole-branch review. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Publish each MCP Resource descriptor once and resolve and validate through the issuing catalog. / 将 MCP Resource 描述符构建移到发布，并通过发放目录解析和校验。

**Architecture** — The existing `BindingCatalog` publishes the ordered descriptors, exact tokens and local ID lookup together. `McpManagerHandle` retains access to the live definitions. Zahir reads the same authority for list and point lookup. / 现有 `BindingCatalog` 同时发布有序 descriptor、精确令牌和本地 ID 查找。`McpManagerHandle` 持有活跃连接访问入口，Zahir 列表和单项读取共享该来源。

**Tech Stack** — Rust, Tokio watch, `OwnershipTree`, existing MCP provider, Rust and Python tests. / Rust、Tokio watch、`OwnershipTree`、现有 MCP Provider 及 Rust/Python 测试。

**Spec** — [Design / 设计](../specs/2026-12-04-zahir-mcp-catalog-read-design.md).

## Global constraints / 全局约束

- Base `7baabe3d91c4a14220d8a3915fe797b59a22c665` plus identical test-only compile fix in both measurements. Work in `refactor/zahir-second-pass` and derived isolated benchmark worktrees. / 测量基线为该提交加同一 test-only 编译修复。变更在隔离分支和测量 worktree 内进行。
- Preserve list order, scopes, wire IDs, fingerprints, event order and `Unknown` / `StaleOwner` semantics. Keep `OwnershipTree` authoritative and use the existing connection directory. / 保留列表顺序、作用域、wire ID、指纹、事件顺序和错误语义。所有权留在共享 tree，连接留在现有目录。

## Review focus / 评审重点

- Unordered token return with mixed facets and multiple rows. / 混合 facet 与多条目令牌返回无序。
- Live generation changes without destroying the exact token, stale lease after withdrawal, and a failed conflicting publish after announce. / 保留精确 token 的 generation 变更、撤回后的旧 lease、公告后的冲突发布失败。
- A colon in either side of an opaque ID, and a first candidate hidden by caller scope. / ID 两侧包含冒号，首个候选被调用者作用域过滤。
- Failed or closed provider session, disabled/cold definitions, and a non-UTF-8 workspace. / 连接失败或关闭、停用或冷态定义、非 UTF-8 项目路径。
- The output of the fixture and the production Gateway test are measured and reported separately. / 分别测量并报告夹具与生产 Gateway 验收。

### Task 1: Fix and verify the common baseline / 修复并验证共同基线

- [x] In the exhaustive test classifier in `src/browser/error.rs:266`, classify `BrowserError::CdpOutcomeUnknown { .. }` alongside `Cdp` as `EngineOnly`. Its message names the engine and carries an uncertain outcome without a recovery verb. / 在穷尽测试分类中把该错误与 `Cdp` 一起归到 `EngineOnly`，符合错误文本。
- [x] Run the catalog and Browser error suites. The catalog passed 3/3. Browser passed 8/9 and reported a pre-existing recovery-verb assertion. Record the remaining failure and use the test-only repair `72877e480` in both builds. / 目录 3/3，Browser 8/9，记录基线中恢复动词断言的失败，对照两侧使用相同的测试编译修复。

### Task 2: Publish and use exact catalog entries / 发布和读取精确目录条目

**Files / 文件** — `src/mcp/manager/provider_resources.rs`, `src/mcp/manager/provider_catalog.rs`, `src/mcp/manager/handle.rs`, `src/capability/zahir_facade.rs`.

- [x] Add a focused regression in `provider_catalog.rs` for ordered mixed facets and exact token lookup. Check `resource(&id)` agrees with the catalog list after commit, returns `None` for a missing ID and during an announced newer revision, and observes a new generation after replacement. Keep the announce and retire notification tests. / 添加混合 facet 回归，覆盖顺序、命中、未命中、公告和换代，并保留已有通知验证。
- [x] In `provider_resources.rs`, introduce `ResourcePublication` with ordered descriptors, correspondingly ordered `RegistrationToken`s`, and a `HashMap<CapabilityId, usize>`. Build descriptors and the index once per publish, associate returned tokens by ID, and preserve transactional replace and retire behavior. `previous` uses the same tokens used for lookup. / 保存有序 descriptor、配对的 token 和按 ID 的本地索引，复用真实令牌执行撤回。
- [x] Add `BindingCatalog::resource(&self, id: &CapabilityId) -> Option<(CapabilityDescriptor, OwnerGeneration)>` and emit list descriptors from the same publication. Both use live `source_binding_generation`, preserving Ready status, announcement and retirement fences. / 单项和列表读取同一份已提交 publication，复用精确实时所有权验证。
- [x] Add `McpManagerHandle::resource_lease` for full-ID resolve across live definitions and validation within the exact issuing `ConnectionKey`. Share liveness and access predicates with `resource_descriptors`. / 列表和单项共用活性与访问检查，resolve 按完整 ID，validate 按发放连接。
- [x] Route Zahir's three MCP namespaces through point lookup. Share the visibility predicate with list, continue past hidden candidates, and keep full lease equality at validation. Add scoped, replacement, disconnected, and forged-lease-field cases. / 切换三个 namespace 的读取入口并添加定向回归，保留可见性筛选和完整 lease 比较。
- [x] Run the focused catalog and mounted regressions (6 passed), the broader MCP, Capability and Gateway Provider suite (539 passed, same 4 baseline failures), and the Provider and IPC suites (156 passed). The macOS production QA attempt stopped at the Linux platform check. Changed-file `rustfmt --check`, `git diff --check`, and independent review passed. / 定向 6 项通过，组合 539 项通过并复现同样的 4 个基线失败，Provider 和 IPC 共 156 项通过。生产 QA 在 macOS 停于 Linux 环境检查。格式、差异检查和独立审阅通过。

### Task 3: Measure and reconcile references / 实测和校对参考文档

- [x] Run the same in-crate probe across both worktrees in baseline, update, update, baseline order. All four runs passed their per-operation assertions. The full report covers 0/10/100/1,000 entries, one and four connections, p50/p95, sample counts, and retained bytes. / 两个工作树按基线、更新、更新、基线顺序执行相同探针，四次均通过逐次结果校验。完整报告记录不同目录规模、连接数、p50/p95、样本数和保留内存。 [Verification / 验收](../runs/2026-12-04-zahir-mcp-catalog-read-verification.md)
- [x] Verify that reads reuse published descriptors and remove read-time SHA-256, the linear token search per descriptor, and full list construction during point lookup. Record production (+106) and test/probe (+473) lines against the shared baseline. / 核实读路径清理并分别记录生产与测试物理行数。
- [x] Commit the implementation as `bb447399e` and reconcile `docs/reference/{FEATURE_LOCATOR,MCP_CAPABILITY,ARCHITECTURE}.md` with the measured evidence in the documentation commit. / 代码和测试提交为 `bb447399e`。文档提交依据实际验收结果同步三个参考文档。
