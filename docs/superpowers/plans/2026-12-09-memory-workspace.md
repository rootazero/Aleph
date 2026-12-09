# Memory 工作区实施计划 / Memory Workspace Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让两个既有入口共用可靠且可测量的记忆工作区。 / Improve both existing entries through one reliable, measurable Memory workspace.

**Architecture:** Core 执行可见性判断、有界分页、全文索引筛选和一致快照。Shared Panel 管理路由、查询输入、渲染和宿主可观察的操作反馈。 / Core owns authorization, bounded paging, full-text filters, and consistent snapshots. Shared Panel owns entry routing, inputs, presentation, and host-observable outcomes.

**Tech Stack:** Rust, Tokio, rusqlite, SQLite FTS5, shared NSH TSX Panel, `aleph-server`, Playwright.

**Spec:** [Memory 工作区重构设计 / Memory workspace refactoring design](../specs/2026-12-09-memory-workspace-design.md) (`a3a6139a7d`).

## 全局约束 / Global Constraints

- 工作树 `/D:/Workspace/Aleph/.worktrees/memory-surfaces`，分支 `refactor/memory-surfaces`。其他写入者各用 `.worktrees/` 下的隔离分支。 / Main implementation uses `refactor/memory-surfaces`; concurrent writers use their own branches below `.worktrees/`.
- Memory tab 初始 Galaxy，`/dashboard/memory` 初始 Vault。继续使用现有 Capability 声明、`MemoryRuntime`、Core 的可见性和精确地址。 / Memory tab lands in Galaxy and the legacy bookmark in Vault. Use existing Capability declarations, `MemoryRuntime`, Core visibility and exact entry addresses.
- 旧调用保持已有请求和响应形状。`facet` 缺省为 `all`，`facts` 包含除 `feedback` 与 `goal-lessons` 外的索引类别。 / The existing request and response shapes remain valid. Omission means `all`; `facts` covers every indexed category except `feedback` and `goal-lessons`.
- Web 显示下载已发起，桌面显示已保存或已取消。所有用户可见的新文案走现有中英标签方式。 / Web reports download initiation; desktop reports completed save or cancellation. New user-visible strings use the existing bilingual label convention.
- 测试失败优先通过设计消除。各实现提交运行对应测试并核对 diff，最终发布前同时比较行为、延迟和生产代码量。 / Prefer design changes that prevent repeat failures. Verify each implementation commit and compare behavior, latency, and production line counts before delivery.

## 审阅重点 / Review Focus

1. 鉴于可见作用域内可能有同路径，详情和选择都使用返回的 `(agent_id, path)`。任务 1、3、4。 / Use returned `(agent_id, path)` for details and selection when visible partitions share a path. Tasks 1, 3, 4.
2. 一条记录删除后的空页应回到最后一页；错误时只能保留同查询结果。任务 2、3。 / Recover the last page after deletion and preserve old rows only for the same query. Tasks 2, 3.
3. 必须区分有效的空正文与缺失的正文，也须区分原生取消与浏览器已开始下载。任务 4。 / Distinguish empty content from missing content, and native cancellation from download initiation. Task 4.
4. 授权分区为空、`limit == 0` 和很大的 offset 需要返回正确 total，避免绑定溢出。任务 1、2。 / Empty scope, zero limit and oversized offsets return correct totals without integer overflow. Tasks 1, 2.
5. 用户切换视图、Agent 或连接后，旧加载、搜索和导出回执要受原操作范围约束。任务 3、4。 / Scope late loads, searches and export receipts to the originating view, Agent and connection. Tasks 3, 4.

## 任务 1 · Core 笔记分页和分类 / Core note paging and facets

文件 / Files

- `src/memory/notes/store.rs` 定义 `NoteFacet` 与页形状。 / Define the note filter and page shape.
- `src/memory/store/sqlite/{schema/ddl.rs,notes/store_impl.rs,notes/tests.rs}` 实现索引、同快照列表，以及分类感知 FTS。 / Add the index, snapshot reads and facet-aware FTS.
- `src/gateway/handlers/{memory/mod.rs,graph/search.rs,graph_types.rs}` 将可选 `facet` 接到既有读取入口。 / Wire the optional facet through existing RPC entry points.

接口 / Interfaces

- `NoteFacet::{All, Facts, Feedback, Lessons}` 使用 `serde(rename_all = "snake_case")`。 / Serialize with snake case.
- `NotePage { entries: Vec<NoteIndexEntry>, total: i64 }`；在 `SqliteMemoryBackend` 上提供 `list_note_page(&self, partitions: &[String], facet: NoteFacet, limit: usize, offset: usize) -> Result<NotePage, AlephError>`。
- `search_notes_fts_multi_with_facet(&self, query: &str, partitions: &[String], limit: usize, facet: NoteFacet) -> Result<Vec<NoteIndexEntry>, AlephError>` 在同一 SQLite 笔记实现中复用单分区 FTS 语句；既有未分类的调用器继续走其公开方法。 / Reuse the single-partition FTS query in the SQLite implementation; existing unfiltered callers retain their entry point.
- RPC `memory.listFacts({agent_id, limit, offset, facet?}) -> {facts, total}`、`graph.search({query, agent_id, limit?, facet?}) -> {results}`。

- [ ] 先写 `note_page_applies_facets_before_limit_and_preserves_cross_partition_addresses`，用次页才有的 `feedback` 记录断言 `total == 1` 且第一页返回它；用相同时间和路径的双分区记录断言分页拼接产出按 `(updated_at DESC, agent_id, path)` 排序的两个地址。 / Assert facet-before-limit, cross-partition paths and deterministic ties.
- [ ] 同一测试夹具加一个未授权分区、零 limit 和大 offset，断言 `total` 和返回行的作用域正确。加 `graph_search_applies_note_facet_before_limit`，安排被排除者排在原上限内，期望选中类别的候选仍出现。 / Pin excluded partitions, count-only and overflow-safe requests, and filtering before the FTS limit.
- [ ] 运行 `cargo test -p alephcore --lib note_page_` 和 `cargo test -p alephcore --lib graph_search_applies_note_facet_before_limit`，捕获现有路径失败或新接口仍缺失的证据。 / Verify the red test cycle.
- [ ] 通过现有 notes schema 加 `(agent_id, updated_at DESC, path)` 索引。用带绑定值的授权分区查询，空分区直接回空。查询同一读事务中的 total 和页；使用 `EXPLAIN QUERY PLAN` 实测单分区及多分区有序读取，页内计算链接数。FTS 在每分区 cap 前加同一类别谓词并保留现有搜索排序。 / Use the existing schema setup and bound partition values. Read count and rows transactionally; verify the ordered plan and compute links only for the page. Apply the same filter before each partition's FTS cap without changing its ordering.
- [ ] 让 `handle_list_facts` 及必要时复用同一页语义的 project handler 调用新页函数。保留空结果的可见性回执和既有 `FactEntry` DTO。无效显式 `facet` 使用 `INVALID_PARAMS`。运行前述两个测试，并跑 `cargo test -p alephcore --lib gateway::handlers::memory` 与 `cargo test -p alephcore --lib gateway::handlers::graph`。 / Verify existing read shapes, visibility and both gateway suites.
- [ ] 提交范围内生产代码与回归测试。 / Commit production files and focused regression coverage.

## 任务 2 · Core 原始记录快照 / Core raw record snapshot

文件 / Files

- `src/memory/store/raw_memory.rs`、`src/memory/store/markdown/raw_memory.rs` 与现有 raw store 测试、`src/gateway/handlers/memory/mod.rs`。

接口 / Interfaces

- `RawDashboardPage { memories: Vec<RawMemory>, total: i64 }`。
- `RawMemoryStore::raw_dashboard_page(&self, agent_ids: Option<&[String]>, query: Option<&str>, limit: usize, offset: usize) -> Result<RawDashboardPage, AlephError>`，Gateway `memory.search` 使用此接口，继续返回 `{memories, total}`。 / Gateway uses the page interface and keeps the public shape.

- [ ] 写 `raw_dashboard_page_returns_page_and_count_from_one_snapshot`。用第二连接或可控屏障安排同范围删除，断言查询返回可解释为删除前或删除后的成对 `(ids, total)`。同夹具验证查询内容大小写、作用域、超出 offset 后的 total 和 `limit == 0`。 / Use a controlled deletion race and assert an internally consistent pair, plus query and edge-case parity.
- [ ] 运行 `cargo test -p alephcore --lib raw_dashboard_page` 确认新契约缺失或失败。 / Verify the red test cycle.
- [ ] 在 Markdown 后端接到一个现有 `with_raw_db` 调用与 `TransactionBehavior::Immediate` 读窗口。空查询在一事务内计数及取页。正文查询每条最多读取一次，匹配时同时累加总数和收集页面。用 `dashboard_filter` 保持同一查询和分区。以调用点清单为依据清理被替换的重复读取，供统计使用的 count 语义保持可用。 / Use one read transaction, with a count and indexed page for browsing and one Markdown pass for text search. Reuse `dashboard_filter`; remove superseded reads while retaining counts used by statistics.
- [ ] Gateway 用一次 `raw_dashboard_page` 代替列表加总数调用。跑 `cargo test -p alephcore --lib raw_dashboard` 以及 `cargo test -p alephcore --lib gateway::handlers::memory`，核对快照测试和既有调用都通过。 / Switch the gateway and verify the store and handler suites.
- [ ] 提交。此任务的存储实现可在隔离 worktree 与任务 1 的笔记仓储并行；由主 agent 串行整合共同 Gateway 文件。 / Commit. The isolated store work can run with Task 1; the primary agent serializes edits in the shared Gateway handler.

## 任务 3 · Vault 查询、列表和导航 / Vault queries, list and navigation

文件 / Files

- `interfaces/panel/modules/{MemoryVault,MemoryNebula}.tsx`、同目录按职责需要的模块、`interfaces/panel/App.test.tsx`。保持 `interfaces/panel/web/host.js` 与 `src/gateway/server/connection/web_v1.rs` 两个既有落点的兼容回归。 / Modify the existing views and focused tests, preserving route compatibility in the two existing hosts.

接口 / Interfaces

- 复用 `MemoryVault` 的 `agentId`、`rawQuery`、`refreshGeneration` 与 `MemoryNebula` 的 `search`, `select`, `navigateNote`。管理连接下的已应用 `facet` 和搜索词，将 category 过滤从 `visibleNotes()` 移到 RPC 输入。 / Use existing scope and navigation contracts; send the applied facet with the existing read.

- [ ] 在 NSH 现有夹具添加 `Vault applies its facet across the entire authorized list`，断言 `memory.listFacts` 在改变分类后发送 `{agent_id, limit: 30, offset: 0, facet: "feedback"}`；当 fixture 的第一页原先缺少该类时仍呈现匹配条目和过滤后的计数。 / Pin Core-backed pagination across facets.
- [ ] 添加 `Vault keeps matching results while refresh fails and ignores a stale scope`，断言同查询失败仍见原行和重试，新 Agent 或已提交查询即刻显示其状态并阻止旧响应覆盖。现有路由、批量选择和深链测试继续做保护。 / Pin refresh recovery and late replies across scopes, using existing entry and selection tests.
- [ ] 运行 `nsh test interfaces/panel --filter "Vault"`，确认新场景确实抓到当前路径的问题。 / Verify the red test cycle.
- [ ] 合并分页与搜索结果的呈现状态，明确输入草稿与已应用查询，搜索结果显示返回条数。调用现有精确详情与溯源，紧凑摘要显示已有分类、更新时间和标签。类别变更，按当前集合重读第一页或重新提交笔记搜索。保持 Galaxy 的条目导航、草稿和选择优先级。 / Consolidate list state and render compact entries without per-row detail calls. Re-read or re-submit on facet changes and preserve Galaxy interaction priorities.
- [ ] 删除 `noteFacet` 本地截页分类及当前页文本回退，清理已被合并的请求状态和重复的重试呈现。验证 `nsh check interfaces/panel`、`nsh test interfaces/panel --filter "Vault"` 与 `nsh test interfaces/panel --filter "Nebula"`。 / Remove superseded branches and verify type checking and view behavior.
- [ ] 提交。 / Commit.

## 任务 4 · 导出和宿主结果 / Export and host outcomes

文件 / Files

- `interfaces/panel/modules/{MemoryExport,MemoryVault}.tsx`、`interfaces/panel/App.test.tsx`；若现有 native test seam 需要，沿用 `interfaces/panel/src/lib.rs` 的 PanelModel 入口。 / Reuse the PanelModel seam for native verification if needed.

接口 / Interfaces

- `saveMemoryExport(content: string, format?: "json" | "markdown"): Promise<"saved" | "cancelled" | "download-started">`。 `readSelectedNote` 共用精确地址、正文和 `revision` 验证。 / Share exact address, content and revision checks for selected notes.

- [ ] 扩充现有 `Vault exports only the selected Vault scope across pages` 的有效详情 fixture，使其包含 revision。写 `Vault distinguishes unreadable and empty notes during markdown export`，断言缺版本算未导出而有效空串可导出；全都不可读时宿主保存调用为零。 / Pin valid empty exports, unavailable read outcomes and exact scope.
- [ ] 在现有 Dashboard 和 Vault 导出测试中分开断言 Web 发起下载、桌面取消及正常保存，并验证旧 Agent 或连接的延迟回执不会污染当前组件。 / Pin host outcomes and scope fencing.
- [ ] 运行 `nsh test interfaces/panel --filter "export"` 检查新断言失败，然后统一 JSON 和 Markdown 的读判定以及宿主结果映射。失败、部分可准备、取消后均恢复交互。 / Verify red, then implement the shared checks and restore controls after settlement.
- [ ] 运行 `nsh test interfaces/panel --filter "export"` 和 `nsh check interfaces/panel`，提交。 / Verify and commit.

## 任务 5 · 对照验证、参考文档和交付 / Comparison, reference documentation and delivery

文件 / Files

- `docs/reference/{FEATURE_LOCATOR,MEMORY_SYSTEM,SUBSYSTEM_ROUTING}.md`，相关 QA 只扩展现有 `qa/nsh_s2_shell/web-panel.cjs` 场景。测量证据先放 `.superpowers/memory-surfaces/`。 / Update current references, extend the existing live QA case when needed, and save measurements in the worktree evidence directory.

- [ ] 跑 `nsh test interfaces/panel` 并与基线 613 项、0 失败对照。跑任务 1、2 的 Rust 分组。首屏、分类晚命中、分页越界、精确深链、编辑冲突、原生与 Web 导出均有指定验证入口。 / Run full Panel and focused Core suites, including interaction and lifecycle cases.
- [ ] 构建匹配的 Gateway 与 Web 资源，然后用 `python qa/nsh_s2_shell/run.py --server <server> --web <web-assets> --web-only --preview-bookmarks --viewport-width <390|1100> --out <out>` 在紧凑和宽屏跑真实 Gateway。检查 `legacy_dashboard_memory_bookmark` 步骤有成功的 Vault RPC、刷新与浏览器历史。Memory tab 的 Galaxy 挂载使用产品测试验证。 / Build matching Gateway and Web assets. Run the preview bookmark scenario against the real Gateway at both widths and verify the `legacy_dashboard_memory_bookmark` step, including the Vault read, reload, and history. Verify Galaxy entry through the product test.
- [ ] 复用基线提交 `e8e2aafcc3ea6965c7004243fdde01c349d28830` 与同一 1k、10k、100k 数据、分页 offset、机器及构建级别跑 Core RPC 和界面首个可读条目测量。报告 p50、p95、行数、RPC 数和样本数。单列 SQLite 探针数据，标记每项 100× 目标的实测结果。按固定文件边界计算 Panel 基线 1,402 行与重构后总量，另列完整生产 diff 的增加、删除和净变化。 / Compare repeatable live performance and code counts on a constant boundary. Report SQLite measurements separately and include actual gaps to both goals.
- [ ] 以现有代码为准校对路由、两种搜索落点、历史 `Loadable`、分页筛选和宿主导出语义。参考文档写中英双语，附真实验证路径。独立审阅全分支，核对未改的签名与授权入口及所有要求。 / Update bilingual current references and independently review the whole branch against the agreed contract.
- [ ] `git diff --check`，复核范围内 fmt、测试和证据，提交文档及验收变更，确认 `refactor/memory-surfaces` 状态和提交列表。 / Verify formatting and evidence, commit docs and acceptance changes, and confirm branch status and commits.
