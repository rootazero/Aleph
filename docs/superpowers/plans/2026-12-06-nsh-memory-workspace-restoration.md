# NSH 记忆工作台恢复实施计划 / NSH Memory Workspace Restoration Implementation Plan

> **For agentic workers:** Use `superpowers:subagent-driven-development` or `superpowers:executing-plans` to execute the tasks. Track verifiable steps with the checkboxes. / 按所选实施技能执行并勾选验证步骤。

**Goal / 目标** — Restore the pre-Capability Memory workspace, retain the active Memory features, and verify both with the current Core. / 恢复 Capability 前的记忆工作台，保留当前功能并通过现行 Core 验证。

**Architecture / 架构** — Shell owns desktop chrome and module lifetime. `MemoryNebula` owns the shareable module navigation and scoped reads. Vault renders those reads, NSH Canvas renders the Rust scene across hosts, and Core owns addresses, authorization, lifecycle, and writes. / Shell 管理桌面外壳和模块生命周期，MemoryNebula 管理模块导航和分区读取。Vault 展示读取结果，NSH Canvas 跨宿主渲染 Rust 场景，Core 管理精确地址、授权、生命周期及写入。

**Tech Stack / 技术栈** — NSH `0.8.0`, TSX, Rust and Cargo, shared Panel SDK, desktop IPC, Web v1, NSH test and Node test. / NSH `0.8.0`、TSX、Rust 与 Cargo、共享 Panel SDK、桌面 IPC、Web v1、NSH 与 Node 测试。

**Spec / 设计** — [2026-12-06-nsh-memory-workspace-restoration-design.md](../specs/2026-12-06-nsh-memory-workspace-restoration-design.md).

## 全局约束 / Global constraints

- 功能参照 `4cc118298a232ae0f442c85806f3aec70f9b0106`，测量基线为 `673504549d2d49912beb8cf693c05491c3e692bc`。只在 `.worktrees/nsh-memory-parity` 写产品代码。 / Use the historical revision for behavior and the pre-change NSH revision for measurements. Make product edits in `.worktrees/nsh-memory-parity`.
- 复用 `aleph:memory-nebula`、当前 Capability、已挂载的 SDK 和设置页面。窄屏、桌面和 Web 共用模块及 Canvas。新写操作须经 Core 校验。 / Reuse the tab, Capability, mounted SDK and settings page. Share the module and Canvas across compact, desktop, and Web. Route new writes through Core authorization.
- 先连线并验证，再清理旧控件。根代理汇总有依赖的修改。仅委派能独立验收的任务或独立审查，同一工作树一次只安排一个写入者。 / Wire and verify before removing superseded controls. The parent integrates dependent work. Delegate independent deliverables or review, with one writer per worktree.

## 审查重点 / Review focus

- 输入法组合、清空或切换分区时，迟到的检索结果不能恢复旧视图。 / Composition, clearing, and partition changes fence stale hits. Task 1.
- 不同分区可能有同路径笔记，且旧响应可能缺地址。 / Partitions may share paths, and older rows may lack exact addresses. Task 2.
- 一次批量删除可能包含所有者请求、不可见地址和可重试失败，断线后应能核对结果。 / A batch can mix owned rows, hidden addresses, and retryable failures across a disconnect. Task 3.
- 旋转后点可能深度重叠，双指变单指时不能误选。 / Orbit can overlap nodes in depth, and lifting one finger must not select. Task 4.
- 宿主可能不会提供可关联的帧提交时戳，夹具回放也可能掉帧。 / Hosts may lack correlated submission timestamps and replay may drop frames. Task 5.

### Task 1: 连接 Shell、视图与唯一搜索入口 / Wire Shell, views, and one search entry

**Files / 文件** — Modify `interfaces/panel/shell/{Shell,ChatSidebar}.tsx`, `interfaces/panel/modules/{MemoryNebula,MemoryVault}.tsx`, `interfaces/panel/App.test.tsx`. Reuse `interfaces/panel/shell/{PanelChrome,panelLook,ListFilter}.tsx` and `interfaces/panel/shell/settingsSections.ts`.

**Interfaces / 接口** — `MemoryNebula(props)` accepts `registerFilterFocus: FilterFocusRegistration`, `chinese: () => boolean`, optional `setSidebarContent: (content: (() => JSX.Element) | null) => void`, and `openMemorySettings: () => void`. The tab publishes the sidebar while mounted using the existing Chat publication pattern. `MemoryVault` consumes `query: () => string` and `rawQuery: () => { term: string; generation: number } | null`. `MemoryNebula` owns `type MemoryView = "galaxy" | "vault"`, the canonical Agent, the compact navigation, draft, and submission state. / MemoryNebula 管理桌面左栏发布、所选 Agent、紧凑导航和统一检索状态，MemoryVault 接收检索值。

- [ ] Add `Memory sidebar submits search once and fences an old Agent result`. Assert one editable search, zero submission RPCs while typing, one `graph.search` after Enter, explicit `agent_id`, and no stale hits after clearing or switching. Assert `view: "table"` still opens Vault and compact navigate/back preserves the active subview. / 新增行为断言，覆盖精确参数、迟到响应、旧路由和紧凑返回。
- [ ] Run `nsh test interfaces/panel --filter 'Memory sidebar'` and record the missing behavior. / 记录实现前的失败。
- [ ] Use the stable desktop sidebar body for the Memory title, Agent, Galaxy/Table, `ListFilter`, and the `"memory"` Settings link. Use the same controls in a module-owned left pane on wide Web and in the compact menu, and keep the footer module picker. Discover Agent choices once in the module. Call `graph.query({limit: 100, agent_id})` for an overview and retain the exact `focus` address for 500-node requests. Call `graph.search({query, agent_id})` on note submit and set `rawQuery` on raw submit. Fence with request generation, module lifetime, and captured partition. Load after the selection is known and refresh only the state whose scope changed. / 复用稳定侧栏，保留模块菜单与搜索焦点，按现有 Core 契约接通 Agent 和检索。
- [ ] Rerun the targeted test, `nsh test interfaces/panel --filter 'Web Memory'` and `nsh check interfaces/panel`. Expect all three to pass. Commit `feat(panel): restore Memory workspace navigation and search`. / 验证导航及路由后提交。

### Task 2: 恢复 Vault、预览、详情与已有工具 / Restore Vault, preview, details, and existing tools

**Files / 文件** — Modify `interfaces/panel/modules/{MemoryNebula,MemoryVault,MemoryExport}.tsx` and `interfaces/panel/App.test.tsx`. Reuse `interfaces/panel/modules/{CuratedMemory,MemoryWriteLedger,MemoryProvenance}.tsx`, `interfaces/panel/shell/{GatewayMemory,MemoryDiagnostics}.tsx`, and the `TextView` Markdown pattern from `interfaces/panel/modules/chat/ConversationFiles.tsx`.

**Interfaces / 接口** — Extend Vault with `searchHits: () => NoteRow[] | null`, retaining `onSelect(address: NoteAddress, name: string)`. Extend `MemoryExport` with optional `agentId: () => string` and update its scoped requests. Use `type VaultFacet = "all" | "facts" | "feedback" | "lessons" | "raw" | "search"`; curated, retrieval diagnostics, and write ledger keep their scoped view surfaces. Use the existing revisioned `NoteDraft` shape for a single note. / Vault 接收服务端匹配结果并按 Core 精确地址选择。导出使用当前 Agent 参数，精选、诊断和写入记录继续复用。

- [ ] Add `Vault filters the loaded notes and opens exact shared paths`. Assert general facts (including a custom category), `feedback`, `goal-lessons`, scoped stats and export, two equal paths from distinct partitions, no fabricated address on an old row, no repeat `graph.search` when paging a response, and return from note detail to the same facet/page. / 验证当前窗口分类、同路径、地址缺失、数据范围、翻页和返回状态。
- [ ] Run `nsh test interfaces/panel --filter 'Vault filters'` and record the expected failing assertion. / 记录缺失行为。
- [ ] Wire `memory.stats` and the paged `memory.listFacts`/`memory.search` calls. Use the historical loaded-window classifier and case-insensitive `content` substring filtering (the current list supplies filenames) verified in `interfaces/webchat/src/platform/wide/views/memory/data.rs` at the historical revision. Keep Core totals for the server pager. Show submitted graph hits separately, keep raw content search semantic, and clear stale results on partition changes. Scope source links and export to the returned Core address and the selected Agent respectively. Render note Markdown using read-only `TextView` with HTML and MDX disabled, and reuse the addressed relationship navigation for linked notes. Keep focus, edit, rename, conflict, partial reconciliation, ledger, diagnostics, curated notes and provenance. / 恢复分类、统计、预览和已有工具，保留服务器分页及精确地址。
- [ ] Run `nsh test interfaces/panel --filter 'Vault'`, `nsh test interfaces/panel --filter 'Nebula'` and `nsh test interfaces/panel --filter 'Curated Memory'`. Expect all to pass. Commit `feat(panel): restore Memory Vault and note detail`. / 验证 Vault、星图笔记和精选后提交。

### Task 3: 恢复具备授权的选择及批量操作 / Restore authorized selection and batch actions

**Files / 文件** — Modify `src/gateway/handlers/{panel_capabilities.rs,mod.rs}`, `src/gateway/server/connection/{mod.rs,dispatch.rs,rpc/tests.rs}`, and `interfaces/panel/modules/{MemoryNebula,MemoryVault}.tsx`, `interfaces/panel/App.test.tsx`. Inspect `src/bin/aleph-server/commands/start/builder/handlers/memory.rs` and `src/gateway/handlers/memory/mod.rs` for the existing raw handler and route. Preserve `shared/protocol/src/memory_graph.rs` request shapes.

**Interfaces / 接口** — `project_memory_nebula(result: &mut serde_json::Value, mutation_mounted: bool, raw_delete_mounted: bool)` projects independent permissions according to registered, enabled Core methods. `MemoryNebula` passes `canDeleteRaw: () => boolean` to Vault. Note writes send `GraphMutateNoteParams {address, revision, action, idempotency_key}`. Raw deletes send `memory.delete({id})`; Core resolves the owning partition. Bulk actions call the existing single-row operations. / 单项权限分别投影，笔记按修订号修改，原始记录归属由 Core 解析，批量动作逐项复用。

- [ ] Add `panel_raw_delete_requires_bound_visible_owner` in `src/gateway/server/connection/rpc/tests.rs` and `Vault batch delete retains only retryable failures` in `interfaces/panel/App.test.tsx`. Assert permitted/unmounted and unauthenticated/read-only/hidden/missing/Off behavior, per-item confirmation and settlement, no deletion replay on conflict, addressed revisions, and no success reissue during retry. / 先固定权限、错误与部分失败契约。
- [ ] Run `cargo test -p alephcore panel_raw_delete_requires_bound_visible_owner --lib` and `nsh test interfaces/panel --filter 'Vault batch delete'`. Record failed behavior. / 记录 RED。
- [ ] Admit the registered raw handler on Web v1 after applying the authenticated write gate and assert the existing internal raw-store behavior when derived Memory is Off. If the Core-owned raw write remains mounted Off, keep the Memory surface's existing availability governed by its Capability and cover direct RPC Off behavior according to that Core contract. Check equivalent Desktop IPC authorization. Use confirmation in Vault, keep per-item results and retry only unresolved rows; use the same idempotency key for a retried unchanged note request. Coalesce graph, detail, and page refresh after final settlement. Reuse the save boundary for batch export. Read selected notes by exact address and export Markdown content, include buffered selected raw rows, and report any unavailable selections explicitly. / Web v1 与桌面写入走同一授权口径，保留原始记录生命周期语义，并按结果刷新和重试。
- [ ] Rerun both tests, `cargo test -p alephcore nebula_publication_tracks_mounted_reads --lib`, `nsh test interfaces/panel --filter 'Nebula'`, and `node --test interfaces/panel/web/host.test.mjs`. Record equivalent authorization evidence and commit `feat(memory): restore scoped batch actions`. / 验证权限、星图和 Web Host 后提交。

### Task 4: 恢复共享空间星图 / Restore the shared spatial Galaxy

**Files / 文件** — Modify `interfaces/panel/src/lib.rs`, `interfaces/panel/modules/{NebulaCanvas.tsx,nebulaViewport.ts,nebulaViewport.test.mjs,MemoryNebula.tsx}` and `interfaces/panel/App.test.tsx`. Reuse `shared/ui_logic/src/nebula/{layout,vec3}.rs`.

**Interfaces / 接口** — `NebulaModel.scene(graph: JsonValue) -> JsonValue` emits 3D `Scene.points` in Core row order. Define `type Point3 = [number, number, number]`, `type Camera = Viewport & { yaw: number; pitch: number }`, and `projectScene(points: Point3[], camera: Camera): ProjectedPoint[]` with `type ProjectedPoint = {x: number; y: number; depth: number}`. `NebulaCanvas` takes a reactive density value and retains the existing focus request. Keep screen-space edge clipping and picking against the same projection used for drawing. / 同一三维投影用于绘制、聚焦和拾取，节点索引与 Core 响应顺序一致。

- [ ] Extend `nebula_scene_preserves_similarity_edge_kind` to check three finite coordinates. Add `picking returns the foreground node after orbit` and `pinch release cannot pick` to the viewport and NSH gesture tests. Cover anchored zoom, empty/zero-size fit, resize, category or community styling, and edge budgets at min/max. / 固定坐标、环绕、深度、手势转换和绘制预算。
- [ ] Run `cargo test -p aleph-panel-ui nebula_scene` and `node --test interfaces/panel/modules/nebulaViewport.test.mjs`. Record failing positional assertions. / 记录 RED。
- [ ] Send the layout’s existing Z coordinate, orbit on one-finger or primary drag, pan with Shift/middle/two fingers, zoom at the wheel or pinch anchor, and honor fit, reset, zoom and keyboard focus actions. Render far to near, pick the top visible eligible node, and keep incident edges ahead of background under the existing budget. Reuse projected points per frame and remove the displaced planar point and controls paths. / 恢复旧星图的空间交互和共享 Canvas 绘制，删除被替换的实现。
- [ ] Rerun the Rust and Node tests, `nsh test interfaces/panel --filter 'Nebula'`, and `nsh check interfaces/panel`. Run the gesture scenario on macOS and Web using `nsh test interfaces/panel --filter 'Nebula' --target macos` and `--target web`. Record target limitations separately and commit `feat(panel): restore spatial Memory Galaxy`. / 验证同一套空间逻辑在两类宿主的输入与输出。

### Task 5: 实测、修剪和参考文档 / Measure, prune, and update references

**Files / 文件** — Update `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL}.md`. Use `qa/memory_lifecycle/probe.py` and `qa/nsh_panel_parity.py`/`qa/nsh_panel_driver.js` entry points where applicable. Add a repeatable focused fixture/collector under `qa/` only for observations the existing harness cannot express. / 优先复用已有探针，补齐当前探针无法捕捉的同条件观测。

**Interfaces / 接口** — The measurement receipt records commit, host/version, build, fixture and graph sizes, viewport/pixel scale, warm-up, completed frames, timer resolution and sample count, P50/P95, draw operations and RPC count. Record both timings or the specific missing endpoint. / 记录对照版本、夹具、宿主、构建、视口、热身、完整帧、采样、P50/P95、绘制量和请求量。

- [ ] Fix the line-count manifest before edits to the measured files. Count `interfaces/panel/modules/{MemoryNebula,MemoryVault,MemoryExport,MemoryProvenance,MemoryWriteLedger,CuratedMemory,NebulaCanvas}.tsx`, `interfaces/panel/modules/nebulaViewport.ts`, `interfaces/panel/shell/{GatewayMemory,MemoryDiagnostics}.tsx` and `interfaces/panel/shell/memorySettings.ts`, `shared/ui_logic/src/nebula/`, `shared/protocol/src/memory_graph.rs`, and `src/gateway/handlers/graph/` production source. For shared files attribute the Memory slot/lifecycle/settings entry in `Shell.tsx` and workbench sidebar, Rust Nebula bridge in `interfaces/panel/src/lib.rs`, and relevant named Memory handlers plus registration, projection and transport match arms. Keep generic unrelated blocks, inline tests and emitted files outside this count. Add all moved/new in-scope lines to the candidate count and list attribution ranges per commit. / 逐文件固定计数清单，记录共享文件的代码段及候选迁移行。
- [ ] Run a fixture through real desktop IPC and Web v1 with authorized and hidden partitions, notes, raw records, conflicts, and turn-derived data. Verify the actual UI routes, search, focus/resize, confirmed writes, Off behavior and remount. Save the host capture and RPC outcomes. / 通过两类真实通道核对功能与授权，保存可复核证据。
- [ ] Measure the pre-change revision and candidate with the spec’s 100/500-node graphs, matched release inputs and host draw boundary. Retain only correlated frames and disclose dropped samples; report restored interactions separately. Rerun `just panel-tsx-test`, `node --test interfaces/panel/modules/nebulaViewport.test.mjs`, `cargo test -p aleph-nsh-shell --features tsx-panel`, and the focused Core tests. Rerun any failing baseline test in isolation and compare the outputs. / 同条件测量并核对测试失败是否已存在。
- [ ] Remove only proven superseded wiring. Update both reference documents in Chinese and English with source paths, actual comparison table, raw mutation permission, fixture commands, exercised hosts, unresolved observations and goal outcomes. Run `git diff --check` and verify clean scope before committing `docs: record Memory restoration and measurements`. / 完成清理、基准表、验证记录和最终提交。
