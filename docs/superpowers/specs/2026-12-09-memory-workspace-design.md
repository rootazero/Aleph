# Memory 工作区重构设计 / Memory workspace refactoring design

- 日期 / Date: 2026-12-09
- 基线 / Baseline: `e8e2aafcc3ea6965c7004243fdde01c349d28830`
- 目标入口 / Entry points: `/dashboard/memory`, Memory tab (`aleph:memory-nebula`)
- 参考 / Reference: Memos `a8689b7`

## 意图与体验 / Intent and experience

用户从 Memory tab 进入时先看到星图，使用旧 `/dashboard/memory` 书签时直达 Vault。两条入口进入同一共享 Panel 工作区。星图负责发现和沿关系导航，Vault 负责精确查找、阅读和管理。用户通过一致的 Agent 范围、条目地址和操作反馈在两种视图之间切换。

The Memory tab opens Galaxy first. The `/dashboard/memory` bookmark opens Vault directly. Both enter one shared Panel workspace. Galaxy serves discovery and relationship navigation. Vault serves lookup, reading, and management. Agent scope, entry addresses, and action feedback carry across the two views.

```text
Memory tab               → Galaxy ↔ Vault → Scoped detail / 作用域详情
/dashboard/memory        → Vault  ↔ Galaxy
Vault: Agent · Notes / Raw records · Filter / Search · List · Pager
```

Vault 采用紧凑的条目摘要，优先展示标题、类别、更新时间与已有标签。用户通过同一条目打开详情、溯源或星图中的精确位置。正文随详情按需读取。加载、空集、失败、撤销选择和导出取消均有明确反馈，首屏加载与有旧结果可供查看的刷新分别呈现。编辑使用现有草稿和版本机制。

Vault shows compact rows built from titles, categories, timestamps, and tags already available to it. An entry can open its scoped detail, provenance, or graph position. Body content loads with detail. Show clear feedback for loading, empty results, failures, clearing selection, and export cancellation. Distinguish initial loading from refreshing a visible page. Editing uses the existing draft and revision mechanisms.

## 方案与决定 / Approaches and decision

| 方案 / Approach | 收益与代价 / Benefits and cost |
| --- | --- |
| **星图优先 / Galaxy first（用户选择 / selected）** | 保留两条入口各自的初始视图，在共享工作区中集中改造 Vault 的检索、列表和操作。用户继续通过图探索，旧书签直接支持精确查找。 / Keep distinct landing views within the shared workspace. Improve search, listing, and actions in Vault. Users keep graph-led discovery and direct bookmark lookup. |
| **Vault 优先 / Vault first** | 两条入口都以 Memos 风格列表开始，日常查找更直接，图探索多一步切换，Memory tab 的默认行为会改变。 / Both entries open a list. Routine lookup starts there and graph discovery takes a view switch, changing the Memory tab landing behavior. |

范围覆盖两条入口、共用的记忆读取和受影响的导出行为。Overview 的导出按钮由同一个 `MemoryExport` 组件服务，因此共享的导出结果反馈也须验证。设置页、权限模型、存储内容和图谱布局算法按现有契约运行。将所有笔记物化才能翻页、将旧结果当成新查询结果、或让用户在导出取消后收到成功提示，均构成验收失败。

Scope covers the two entries, their shared memory reads, and affected export behavior. Verify shared export feedback from Overview because its button uses the same `MemoryExport` component. Settings, authorization, stored content, and graph layout follow their existing contracts. Materializing every note to display a page, presenting old results as a new query's results, and reporting success after export cancellation each fail acceptance.

## 参考对照 / Reference comparison

| 维度 / Area | Memos `a8689b7` | Aleph 当前情况与设计映射 / Aleph current behavior and design mapping |
| --- | --- | --- |
| 工作区 / Workspace | `web/src/pages/Home.tsx` 将筛选、排序、列表和卡片组合为一个入口。 / Home composes filters, ordering, rows, and cards. | `/dashboard/memory` 已进入同一 Vault。改造落在现有两个入口和共享 Panel 导航中。 / The bookmark already enters the same Vault. Build on the existing entry points and shared navigation. |
| 筛选和分页 / Filtering and paging | `web/src/components/PagedMemoList/PagedMemoList.tsx` 组合查询条件并呈现初始与下一页重试。`server/api/memo_service.go` 使用服务端范围和分页。 / The list composes query inputs and shows initial and next-page retries. The server applies scope and paging. | Core 在分页之前执行授权范围内的分类筛选，Panel 只维护正在编辑和已经提交的查询。保留现有页式导航，并提供重试。 / Core filters the authorized collection before paging. Panel owns editable and submitted query input and retains pager navigation with retries. |
| 条目和编辑 / Entry and edit | `web/src/components/MemoView` 组合紧凑正文、附件和同步状态。 / MemoView composes compact content, attachments, and sync feedback. | Vault 使用已有索引元数据作为摘要，详情继续通过精确地址读取。写入使用 Aleph 的版本校验和幂等键。 / Use index metadata for compact rows, fetch detail by exact address, and use Aleph's revisions and idempotency keys for writes. |

## Rust Core 和 Capability / Rust Core and Capability

1. **笔记列表与分页。** 沿用 `memory.listFacts` 的 `agent_id`、`limit`、`offset`、`facts` 与 `total`，接受可选的 `facet`。支持 `all`、`facts`、`feedback`、`lessons`。缺省等同于 `all`。`feedback` 与 `lessons` 对应索引的 `feedback` 与 `goal-lessons` 类别，`facts` 包含其余已有类别。由现有可见性校验和 `read_partitions` 决定分区。统一授权分区与分类作为总数和页面的共同条件。给最近更新时间相等的行按 `agent_id`、`path` 定序。同路径不同分区的条目都保留。页面读出后才计算其链接数，计数和分页在同一读快照中完成。使用已有 SQLite 迁移入口添加可服务分区和排序的索引。保留现有全量笔记调用供真实全量消费者使用。

   **Note list and paging.** Keep the `memory.listFacts` input and reply contracts. Add optional `facet`: `all`, `facts`, `feedback`, or `lessons`, with omission equivalent to `all`. `feedback` and `lessons` map to `feedback` and `goal-lessons`; `facts` contains every other existing category. Derive partitions through existing visibility checks and `read_partitions`. Use the same partition and category predicates for the page and count. Break equal update timestamps by `agent_id` and `path`, preserving same-path entries in distinct partitions. Compute link counts for the page and read the count and rows in one snapshot. Add the index through the existing SQLite migration path. Preserve bulk listing for consumers that need all notes.

2. **笔记搜索。** `graph.search` 沿用现有全文索引、排序和精确地址，支持与列表相同的可选 `facet`。在现有结果上限前过滤。Vault 明示它显示的是本次搜索返回的结果，结果数量不能代表全库命中数。Galaxy 的搜索入口在范围内定位首条可寻址结果。草稿、视图切换或更新的选择须优先于较早的异步搜索结果。原始记录继续使用 `memory.search`。

   **Note search.** `graph.search` uses its existing full-text index, ranking, and exact addresses with the same optional `facet`. Apply the facet before the existing result cap. Vault identifies the displayed set as returned results and reports its size as such. Galaxy search can open its first addressable hit, with drafts, view changes, and newer selection taking precedence over earlier asynchronous results. Raw records use `memory.search`.

3. **原始记录。** `memory.search` 保持现有查询和 `memories`、`total` 形状。由后端一次读取返回同一授权范围、同一存储快照的页面和计数。调用者仍通过既有 Capability 和 Runtime 入口调用这些读写操作。权限判断沿用 Core 的 Agent、会话、用户和房间规则。

   **Raw records.** Keep existing `memory.search` query inputs and the `memories` and `total` reply. The backend returns page and count for the same authorized scope from one snapshot. Callers continue through existing Capability and Runtime entry points. Core applies its Agent, session, user, and room rules.

## Panel 状态与操作 / Panel state and actions

- **条目标识与请求状态 / Entry identity and requests.** 按连接、Agent、集合和已提交查询标识列表请求。Agent、查询或类别改变时从第一页读。相同查询的刷新可继续显示已有行，较晚返回的旧请求不能替换当前结果。保留批量选择跨页的现有范围与 Galaxy 往返语义。删除后当前页越界时回到最后一页。搜索框输入在提交前是草稿，清空并提交恢复列表。 / Identify list requests by connection, Agent, collection, and applied query. Restart at page one when Agent, query, or facet changes. Keep current rows during a same-query refresh and ignore stale replies. Keep existing selection scope and behavior across pages and view transitions. Recover the last valid page after deletion. Search text stays a draft until submitted; submitting an empty query returns to browsing.
- **复用边界 / Reuse boundaries.** 从 `MemoryVault` 提取或合并仅实际重复的读状态和反馈，沿用 `MemoryNebula` 的路由、精确地址、关系、草稿与分区状态。用现有组件承载精确笔记、原始记录、溯源、精选记忆、写入记录和诊断。职责按请求、显示、操作拆分，删掉被替代的当前页分类和回退分支。 / Consolidate duplicated read state and feedback around `MemoryVault`. Use `MemoryNebula` routing, exact addresses, relationships, drafts, and scope. Existing components serve details, raw records, provenance, curated entries, write ledger, and diagnostics. Separate request, presentation, and action responsibilities and remove the superseded page-local filter and fallback branches.
- **导出和写入反馈 / Export and mutation feedback.** JSON 和 Markdown 的选中笔记导出共用读取判定。验证精确地址和有效 `revision`，真实空正文可导出，文件读取失败计入未导出。依据宿主可观察的结果呈现反馈。桌面确认保存后显示已保存，原生对话框取消后显示已取消。Web 宿主通过浏览器发起下载，界面显示已发起下载。部分可读时显示已准备和无法准备的数量。沿用版本校验、按地址的归属检查和既有写入回执。 / Selected-note JSON and Markdown exports share the same read checks. Require exact address and valid `revision`, allow genuinely empty bodies, and count unreadable files as unavailable. Report the outcome observable to each host. Desktop reports completion or cancellation from its native dialog. Web reports that the browser download started. Count prepared and unavailable entries in partial results. Use existing revision checks, address ownership, and mutation receipts.

## 验证与交付 / Verification and delivery

- **基线 / Baseline.** `nsh test interfaces/panel` 于基线提交通过 613 项。`MemoryNebula.tsx`、`MemoryVault.tsx` 和 `MemoryExport.tsx` 分别为 855、478 和 69 行，共 1,402 物理行。SQLite 3.50.4 探针使用合成内存数据库、两个授权分区、一个未授权分区、每条笔记两条链接，返回 30 条。每项完成 9 次交错测量，探针与基线每次返回相同的条目和总数。探针用 `UNION ALL` 合并按索引读取的分区序列，再为页面计算链接数，`EXPLAIN QUERY PLAN` 确认了索引使用和有序合并。它用于决定应验证哪个生产查询。 / The baseline Panel suite passed 613 tests. The three Panel modules total 1,402 physical lines. The SQLite 3.50.4 probe uses an in-memory fixture with two authorized partitions, one excluded partition, and two links per note. It returns 30 rows. Nine alternating pairs per case returned matching entries and counts. The probe merges indexed partition streams with `UNION ALL` before computing links for the page. `EXPLAIN QUERY PLAN` confirmed index usage and ordered merge. This guides the production query experiment.

  | 授权笔记 / Visible notes | Offset | 当前查询 / Current p50 | 分页探针 / Probe p50 | 倍数 / Ratio |
  | ---: | ---: | ---: | ---: | ---: |
  | 1,000 | 0 | 2.479 ms | 0.187 ms | 13.2× |
  | 1,000 | 333 | 3.953 ms | 0.339 ms | 11.7× |
  | 10,000 | 0 | 27.235 ms | 0.478 ms | 56.9× |
  | 10,000 | 3,333 | 26.478 ms | 1.347 ms | 19.7× |
  | 100,000 | 0 | 333.178 ms | 2.721 ms | 122.4× |
  | 100,000 | 33,333 | 326.955 ms | 12.600 ms | 25.9× |

- **回归 / Regression.** 在临时数据库和 NSH 测试里覆盖后续页才出现的类型、精确范围、跨分区同路径、时间戳相同、数据变动后的越界页、缓慢响应时切换连接或 Agent、查询重试、正文缺失与真实为空、导出取消和并发删除时的原始记录快照。跑既有 Panel 和相关 Rust 验证。用 `qa/nsh_s2_shell/web-panel.cjs` 的旧书签场景验证真实 Gateway 中的重定向、刷新、前进后退和 Vault 读取，并验证 Memory tab 的 Galaxy 落点。检查宽屏和紧凑布局下的列表、详情和键盘导航。 / Cover later-page facets, exact scope, cross-partition path collisions, tied times, pages invalidated by writes, slow responses across connection and Agent changes, retries, unreadable versus empty bodies, cancellation, and raw snapshot consistency under deletion. Run the existing Panel suite and focused Rust verification. Use the bookmark case in `qa/nsh_s2_shell/web-panel.cjs` to verify redirect, reload, history and Vault reads against Gateway. Verify Galaxy entry and wide and compact list, detail, and keyboard flows.
- **性能和代码量 / Performance and size.** 比较同一硬件、同一构建模式和同一夹具下的前后 p50、p95、返回行数和 RPC 数。至少测笔记量 1k、10k、100k 的第一页与深页，包含真实 Core RPC 和打开 Vault 至首个可读条目的时延。把 100× 作为可归属到实测热路径的目标，明确说明每项达成情况。以三份 Panel 模块及其抽出和新增的生产模块为工作区代码边界，另按此次改动的相同生产文件集合计算 Panel 和 Core 的总量，报告两项离减半目标的差距。 / Compare p50, p95, returned rows, and RPC counts on identical hardware, build mode, and fixtures. Measure first and deep pages at 1k, 10k and 100k notes, including real Core RPC and time to the first readable Vault entry. Report the 100× goal against measured hot paths. Measure workspace code across the three Panel modules plus resulting added or extracted production modules. Separately report the total over the same set of affected Panel and Core production files at both revisions. Report each gap to the halving goal.
- **文档与提交 / Documentation and commits.** `FEATURE_LOCATOR.md` 补齐 `/dashboard/memory` 的兼容路由，注明 Galaxy 首条命中导航和 Vault 保留搜索结果的差异。校对当前 `Loadable` 描述的历史归属，并更新 `MEMORY_SYSTEM.md` 和适用的参考入口。沿 `refactor/memory-surfaces` 分支提交，把验证结果和仍存在的差异与提交一并报告。 / Document the `/dashboard/memory` compatibility route in `FEATURE_LOCATOR.md`, describe first-hit navigation in Galaxy and result browsing in Vault, and scope the `Loadable` description to its historical implementation. Update `MEMORY_SYSTEM.md` and affected references. Commit on `refactor/memory-surfaces` and report validation and outstanding differences with the commit.
