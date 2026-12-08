# NSH Memory 历史行为补齐与 Galaxy 性能设计 / NSH Memory parity and Galaxy performance design

状态为已完成独立审阅并获用户确认。 / This design has completed independent review and received user approval.

## 目标与基线 / Goal and baselines

在已经合入的 Memory 工作区上查漏补缺。对照 Capability 重构前的 Tauri 与 Leptos 源码，恢复从左侧菜单到图谱、Vault 清单、右侧详情和记忆设置的连续体验。Galaxy 的外观、相机、交互和生命周期必须能通过同一套 NSH Panel 进入并验证。沿用宽工作区的右下详情，紧凑布局或 Galaxy 宽度低于 400 点时使用独立详情页。 / Audit the merged Memory workspace against its pre-Capability Tauri and Leptos source. Restore the experience across navigation, Galaxy, the Vault list, note detail, and Memory settings. Verify Galaxy visuals, camera, interaction, and lifecycle through the shared NSH Panel. Keep the existing bottom-right detail surface on wide layouts and dedicated detail page on compact layouts or when the Galaxy is narrower than 400 points.

历史基点为 `4cc118298a232ae0f442c85806f3aec70f9b0106`。该提交树包含 `desktop/shell/src/main.rs` 及 `interfaces/webchat/src/platform/wide/views/memory_hub/` 和 `interfaces/webchat/src/platform/wide/views/memory/`。性能基点为当前隔离分支起点 `9790458dbc`。上次 Chromium 绘制 P95 1.9 ms 和帧间隔 P95 约 16.7 ms 来自上一轮的测试环境。新一轮重跑两侧。 / The historical tree at `4cc118298a232ae0f442c85806f3aec70f9b0106` contains the Tauri shell and Memory views. The performance baseline is `9790458dbc`, the starting point of this isolated branch. The previous 1.9 ms Chromium draw P95 and approximately 16.7 ms frame interval P95 belong to the previous test environment. Rerun both revisions for this change.

## 对照与恢复清单 / Audit and restoration checklist

| 范围 / Area | 证据与当前缺口 / Evidence and current gap | 验收 / Acceptance |
|---|---|---|
| 左侧工作区 / Sidebar | 历史侧栏显示 Agent 身份标记与搜索范围提示。NSH 已使用共用 `NavigationRow`、`ListFilter`，提供 Agent、星图和表格切换、搜索、密度和设置。 / The historical sidebar showed agent identity and a search scope hint. NSH already provides Agent, graph and list navigation, search, density, and settings using shared controls. | 复用 `agents.list` 已有身份信息和共享搜索控件，恢复有帮助的范围提示与当前身份，保留连接异常、权限限制和键盘焦点。 / Reuse identity from `agents.list` and the shared search control. Restore scope cues and identity while preserving connection states, permission restrictions, and keyboard focus. |
| 星图视口 / Galaxy viewport | 历史轨道相机使用透视、一跳邻域聚焦和图谱范围内的快捷键。NSH 当前用正交旋转，聚焦单点，快捷键依赖视口焦点。 / The historical orbit camera used perspective, one-hop focus, and graph-scoped shortcuts. NSH currently uses an orthographic rotation, point focus, and viewport-focused shortcuts. | 同一投影贯穿点、边、标签和拾取，用真实位置适配和聚焦。覆盖星图区域的键鼠、触摸、快捷键和可编辑控件冲突。保留定位后的上下文与稳定视口。 / Use one projection for points, links, labels, and picking. Cover keyboard, pointer, touch, and editable-control conflicts. Fit and focus on the actual geometry and keep the surrounding context in view. |
| 星图外观 / Galaxy presentation | 历史包含弧形连线、社区色、桥接点、邻域高亮、星点光晕与漂移。NSH 已保留关系类型、置信度和部分高亮。 / The historical scene had curved links, communities, bridges, neighborhood highlights, halos, and drift. NSH already preserves relation types, confidence, and some highlights. | 恢复可辨认的层次、关系与动效。相同原始关系数据保持相同含义，密度为 0 或 10、节点重叠和画布边缘都有清楚结果。 / Restore the recognizable hierarchy, relation styling, and motion. Preserve relation semantics and handle density extremes, node overlap, and viewport edges. |
| 右侧与图表切换 / Detail and Vault | NSH 已有精确地址、Wiki 链接、出入链、修订校验、最近查看、诊断、分批操作与反馈。历史首访星图有可操作的空选择提示，检索 X-Ray 和纠正队列位于库内。 / NSH already has exact addresses, wiki links, backlinks, revision checks, recents, diagnostics, batch operations, and feedback. The historical graph provided first-visit selection guidance and the Vault hosted retrieval X-Ray and corrections. | 对照 `galaxy/node_detail_panel.rs`、`memory/mod.rs`、`drawer.rs` 和 `facets.rs`，校验首访、空库、分页、关系查看、细节抽屉、纠正及检索轨迹。缺入口时连到现有能力和共用列表。 / Compare first visit, empty libraries, pagination, relations, detail, corrections, and retrieval traces. Connect missing entries to existing capabilities and shared list controls. |
| 设置 / Settings | 历史 28 个可写嵌套字段中的 27 个在 `memorySettings.ts` 有定义。`memory_decay.access_boost` 已从 Core 删除，旧 `memory.vector_db` 只读信息所指的选择字段也已从 Core 删除。启用入口使用当前 Capability 的激活状态。 / The current form defines 27 of 28 historical editable nested fields. Core removed `memory_decay.access_boost` and the old `memory.vector_db` key. Activation uses the current Capability state. | 对剩余字段核实显示、解析、保存与 Core 回读，记录废弃项及原因。 / Verify rendering, parsing, save, and Core readback for supported fields. Document retired fields and their reasons. |

```text
Memory  [Agent ▾]     Galaxy  [node count / retry / return to overview]
Galaxy                ·       link curves        ★ selected note
Browse notes                    ↘        ·      [note and relations]
Search notes                                    [recent notes on first visits]
Link density          [−] [+] [Fit] [Reset] [Focus]
Memory settings
```

紧凑模式沿用已有共用侧栏和独立详情页。图形交互用 `Graph notes` 提供并行的可访问入口。 / Compact mode uses the shared sidebar and dedicated detail page. `Graph notes` provides an accessible path to graph interactions.

## 实现选择 / Approaches

| 方案 / Approach | 取舍 / Trade-off |
|---|---|
| NSH Canvas 按需重绘 / On-demand NSH Canvas | 可恢复相机、光晕、弧线和选择行为。静置绘制开销最低，旧版环境动效只在交互期间出现。 / Restores the camera, halos, curves, and selection with minimal idle drawing. Ambient effects appear only during interaction. |
| NSH Canvas 按需重绘与受控动效 / On-demand NSH Canvas with bounded motion | 沿用同一渲染路径并复现空闲漂移和微光。需要单独限制刷新并测量绘制工作。设计采用此方案。 / Uses the same renderer and restores idle drift and twinkle. It requires a separate redraw budget and measurement. This is the selected design. |

`noop` 的 `SidebarRow` 提供一致的选择、悬停和菜单状态参考。NSH Gallery 的 `CanvasDemo.tsx` 与 `SplitViewDemo.tsx` 提供绘图和响应式布局用例。`nsh.dev/apps/` 提供跨端应用的呈现背景。NSH 的 Canvas 在 Windows 通过 Direct2D、macOS 通过 CoreGraphics、Web 通过浏览器实现，原生 GPU View 的上游支持仍存在平台缺口。 / `noop` illustrates consistent sidebar states. NSH Gallery provides drawing and responsive layout examples. The showcase provides cross-platform application context. NSH Canvas uses Direct2D on Windows, CoreGraphics on macOS, and the browser on Web. The upstream GPU View still has platform gaps. [NSH showcase](https://nsh.dev/apps/)

## 职责与变更顺序 / Responsibilities and order of changes

1. 从 `MemoryNebula.tsx`、`MemoryVault.tsx`、`GatewayMemory.tsx` 和历史源码完成控件矩阵，先连通已有入口。`PanelSdk` 和现有 Capability 接入负责调用与错误显示。Core 继续负责可见分区、查询、写入和权限。沿用 `graph.query` 的 100 条概览和 500 条一跳窗口，使用精确地址及现有修订契约。 / Complete the control matrix from current and historical source and connect existing surfaces first. `PanelSdk` and existing Capability integration handle calls and errors. Core owns partition visibility, reads, writes, and authorization. Keep the existing 100-node overview and 500-node one-hop query windows with exact addresses and revisions.
2. 复用共享 Rust 布局。给 `NebulaCanvas.tsx` 和 `nebulaViewport.ts` 建立唯一的视口几何，保留可预测的缩放锚点、深度拾取和画布尺寸变化后的相机语义。邻域聚焦以选中节点和当前窗口内一跳邻居为输入。密度控制的是显示边数，邻域选取依据完整已获授权窗口。关系、桥接、日期和类型继续来自已加载的响应。 / Reuse the shared Rust layout. Maintain one viewport geometry with anchored zoom, depth picking, and camera behavior through resize. Focus uses the selected node and its one-hop neighbors in the authorized window. Density controls displayed edges. Relationship data, bridges, dates, and types come from the loaded response.
3. 在共享 Canvas 恢复弧线、光晕和有预算的漂移。NSH 动效仅在星图显示且宿主处于活动状态时运行，遵守 `reduceMotion()` 并在卸载时释放。拖拽、触摸和滚轮接管相机时暂停环境动画。移动的节点、边端点和拾取共用当帧位置。浏览器和 Native 运行时的实际绘制成本分别验证。 / Restore curves, glow, and bounded drift on the shared Canvas. Run motion only for a visible Galaxy on an active host, respect `reduceMotion()`, and clean up on unmount. Suspend ambient motion while drag, touch, or wheel owns the camera. Use the same frame positions for nodes, endpoints, and picking. Verify browser and native drawing costs independently.
4. 测量后再优化。优先按相机、场景、尺寸与动效变化复用投影及深度顺序，按选中与密度变化复用既有边预算，分别统计缓存命中场景、完整交互和静置动效。保持透明度、遮挡和拾取一致。旧正交或单点聚焦路径的调用方迁移后清理，适配测试和说明同步更新。 / Measure before optimizing. Prioritize reuse of projection and depth order by camera, scene, size, and motion changes. Extend the existing edge-budget reuse and assess cache hits, full interaction, and idle motion separately. Preserve opacity, occlusion, and picking. Remove superseded projection or point-focus paths once their callers are migrated, and update the associated tests and references.

边界包括空图、单星、重叠星、视锥边界、超过显示预算的邻边、失效地址、过期响应、缩放极值和窄视口。`qa/nsh_s2_shell` 复用停用 Memory、无权分区、冲突和部分索引失败等隔离夹具。若核心功能有复现失败，先修有类型或自动化验证的持久原因。 / Cover empty and single-note graphs, overlap, frustum edges, over-budget neighbors, stale addresses, late responses, zoom extremes, and narrow viewports. Reuse isolated fixtures for disabled Memory, inaccessible partitions, conflicts, and partial indexing failure. Fix reproduced regressions at the source and cover them with types or automated verification.

## 证据与验收 / Evidence and acceptance

- 运行现有 Node 视口单测、定向及完整 NSH Panel 测试和 `nsh check`。只为现有用例无法捕捉的回归补覆盖。/ Run existing Node viewport tests, targeted and full NSH Panel tests, and `nsh check`. Add coverage for regressions that existing tests cannot catch.
- 用同一 Core、相同 100/500 节点夹具、回放、窗口、设备像素比及构建模式在基点和候选上重放，使用 `qa/memory/nebula_viewport_bench.mjs` 与 `qa/nsh_s2_shell` 现有入口。分别报告场景生成、CPU 视口工作、宿主绘制回调耗时和帧间隔的测量边界、P50/P95、样本数、图尺寸、绘制量与硬件。使用实际回放验证命中和交互结果。 / Replay baseline and candidate with the same Core, 100/500-node fixtures, viewport, device pixel ratio, hardware, and build mode. Reuse the paired viewport benchmark and shell replays. Report measurement scope, P50/P95, sample size, graph size, and submitted draw work for scene generation, CPU viewport work, host draw callback, and frame interval. Verify picking and interaction in the real replay.
- Chromium 覆盖键鼠、触摸、紧凑布局、警告、刷新、分区和两种图规模。Windows 在实际 NSH 开发宿主验证同一入口、视口、焦点和交互。能访问的其他宿主执行同类复验，每个平台分别记录覆盖。 / Exercise pointer, keyboard, touch, compact layout, warnings, retry, partitions, and both graph sizes in Chromium. Verify the same workspace entry, viewport, focus, and interaction in the Windows NSH development host. Repeat where other hosts are available and report coverage per platform.
- 对齐静态或交互场景评估回归。候选的环境动效 `[active, inactive, reduced motion]` 单独计数。动效应在停止交互后才恢复，进入后台、关闭标签或减少动态效果后绘制次数应稳定。若候选增加交互延迟，定位到场景、投影或绘制阶段后再重跑。/ Evaluate regressions on aligned static and interaction scenarios. Count ambient motion separately in active, inactive, and reduced-motion states. It resumes after interaction and stops adding draws in the background, after closing the tab, or with reduced motion enabled. Localize added interaction latency to scene building, projection, or drawing and replay after fixing it.
- 报告同范围投产代码的前后行数，用实测说明距 100 倍速度与减半代码的距离。结束时校对 `FEATURE_LOCATOR.md` 、`MEMORY_SYSTEM.md` 和相关 reference 入口并提交到隔离分支。 / Report matched production line counts and measured distance from 100× speed and a 50% code reduction. Check the feature locator, Memory system reference, and related entry points before committing to the isolated branch.
