# NSH 记忆页第二轮恢复 / NSH Memory workspace restoration, pass two

## 目标与范围 / Intent and scope

恢复 `4cc118298` 记忆页的侧栏和 Galaxy 工作区，让用户能在星云图中看清关系、找到笔记、阅读上下文并采取行动。以该节点的 `interfaces/webchat` 源码核对界面与交互，以 `6ce5b3111` 衡量本轮改动。桌面和浏览器使用同一个 NSH Panel。记忆页通过共享 Panel 组件体现跨 Tab 的一致性，本轮范围是 Memory 及其共用组件所需的增量。

Restore the sidebar and Galaxy workspace from `4cc118298` so users can see relationships, find and read notes, and act on them. Audit interaction and layout against the `interfaces/webchat` sources at that revision and measure this round against `6ce5b3111`. Desktop and browser use the same NSH Panel. Apply cross-tab consistency through shared Panel components and limit shared changes to what Memory needs.

## 对比与选型 / Comparison and approach

| 对照 / Reference | 核实的差异或可复用做法 / Verified gap or reusable pattern | 本轮设计 / Application |
| --- | --- | --- |
| `4cc118298` `memory_hub/sidebar.rs` | Agent 下拉选单、纵向带图标导航、统一搜索和 0–10 滑杆。现役 NSH 使用横向导航和三个连线级别。 / Agent dropdown, vertical icon rows, unified search and a 0–10 slider. Current NSH uses horizontal rows and three link levels. | 复用共享 `NavigationRow`、`ListFilter`、外观、图标及 NSH `Slider`。 / Reuse shared `NavigationRow`, `ListFilter`, appearance, icons and NSH `Slider`. |
| `4cc118298` `memory/galaxy/{mod,galaxy_canvas,viewport_controls,overlay,node_detail_panel}.rs` | 满幅图面、悬停标签、显式焦点、图内状态及近期和详情。现役 NSH 有 3D 操作和权限校验后的详情，图下常驻列表与详情。 / Full graph surface, hover labels, explicit focus, inline status, recent visits and detail. Current NSH has 3D gestures and authorized detail with a permanent list and detail under the graph. | 恢复图内布置和操作，将已有列表保留为可打开的入口，将同一详情组件接到图内浮层和紧凑详情面。 / Restore the graph layout and controls, keep the list available on demand, and place the same detail surface in the graph overlay and compact detail view. |
| `noop/app/ui/sidebar.tsx`、`nsh/examples/tasks/pages/TaskList.tsx` | 可访问的选中行、菜单状态、键控列表和显式导航。 / Accessible selected rows, menu state, keyed lists and explicit navigation. | 使用共享行和可访问的展开控件、现有便携导航及精确笔记地址。 / Use shared rows, accessible disclosure controls, existing portable navigation and exact note addresses. |
| `nsh/examples/gallery/demos/{CanvasDemo,SplitViewDemo}.tsx`、[NSH App Stories](https://nsh.dev/apps/) | Gallery 证明 NSH Canvas 可画渐变、文字和图形，也展示列表与详情分栏。App Stories 提供同一技术栈的桌面应用参照。 / Gallery demonstrates gradients, text and shapes on NSH Canvas, and list-detail split panes. App Stories provides desktop application references. | 在现有 Canvas 管线设计星点和连线，在共享 Panel 容器中承载控制和可交互详情。 / Style stars and edges in the existing Canvas pipeline and host interactive controls and detail in shared Panel containers. |
| `docs/research/NSH_ADR-001~009.md`、`docs/research/NSH_PROTOCOL_V1.md`、`docs/research/2026-11-28-nsh-panel-wasm-replacement-feasibility.md` | TSX 与主机适配展示和输入，协议独立于界面，Core 权限检查覆盖实际调用。 / TSX and hosts adapt display and input, the protocol stays presentation-agnostic, and Core checks authorization on invocation. | 接通现有布局、路由、Memory SDK、Gateway 与 Capability。 / Wire the existing layout, route, Memory SDK, Gateway and Capability paths. |

用户选择让 Galaxy 填满右侧工作区，正常宽度用右下浮层展示近期访问或详情，窄屏用共享详情面。固定右侧阅读栏是可行方案，长篇阅读时可以让图面和详情各自滚动，代价是占用星图宽度并改变历史构图。右下浮层让整体探索和即时阅读共用一张完整画布。实现时根据实际可用空间限制浮层大小，在画布容不下控件和详情时切换到紧凑呈现。

The user chose Galaxy to fill the right workspace, with recent visits or detail in a lower-right overlay at ordinary widths and the shared detail surface at narrow widths. A permanent right-side reading pane could provide independent scrolling during long reading sessions, at the cost of graph width and a different composition from the historical layout. The overlay keeps exploration and quick reading on a full canvas. Bound it by the available space and use the compact presentation where the canvas cannot accommodate controls and detail together.

## 侧栏与工具 / Sidebar and tools

- 恢复 Agent 下拉、当前选中标记、Galaxy 和 Vault 纵向图标行、搜索及 Galaxy 专用 0–10 整数滑杆。保留可访问名称、焦点、按 Enter 提交、重试、清空查询、搜索状态和原始记录模式。选择 Agent 和切换视图沿用当前草稿与请求隔离。
- 记忆设置直接进入现役设置页。保留整理记忆、写入决策、诊断、Vault 导出及现有批量操作入口。使用共享的工具菜单、行或面板容器，使工具可从当前 Memory 工作区发现并打开，避免常驻工具内容挤压图面。
- 滑杆调整本地图面连线。0 为最疏，10 为当前可用数据中最密，默认使用中间档附近以接近当前默认视觉密度。保留选中关系、已有边预算与裁剪。固定视口和选择下，增加档位可以保留或增加可绘边。滑动沿用已经授权的图快照。

- Restore the Agent dropdown, selected marker, vertical Galaxy and Vault icon rows, search and a Galaxy-only 0–10 integer slider. Keep accessible names and focus, Enter submission, retry, query clearing, search status and raw-record mode. Keep the existing draft and request isolation for Agent and view changes.
- Route Memory settings directly to the active settings page. Keep curated memory, write decisions, diagnostics, Vault export and existing batch actions reachable. Use shared tool menus, rows or panel containers so users can discover and open tools without permanent tool content occupying the graph.
- Apply the slider to graph edges locally. Zero is sparsest and ten is densest within the available data, with a default near the middle calibrated to current default density. Retain selected relations, the existing edge budget and clipping. Raising the slider can retain or add drawable edges for a fixed view and selection. Slider changes reuse the authorized snapshot.

## 星云图与笔记 / Galaxy and notes

- 画布填满 Galaxy 主区。左下显示缩放、适配、重置和聚焦选中节点，右上显示装载计数与截断提示，中央显示断开、加载、空态和可重试失败。显示有界邻域状态及返回概览入口。刷新失败时保留可安全使用的同 Agent 快照并显示重试。
- 恢复星空背景、清晰星核、受预算约束的光晕、按社区着色、按更新时间和现有邻接信息区分星点、按关系重点或置信度区分连线。复用现有投影与命中检测，让鼠标悬停和选择标签贴近对应节点；触屏用点击显示标签。画布数据、标签、命中和工具使用同一帧与同一节点身份。实际绘制性能决定光晕的实现和密度。
- 保留缩放锚点、拖动、3D 旋转和触控。单击节点选中并突出局部关系，单击空白可取消选择。适配 `Shift+1`、重置 `0`、聚焦选中 `Shift+2`、缩放 `+`/`−` 和取消选择 `Escape` 与可见按钮共用动作。键盘行为限定在活动 Galaxy 交互区，文字输入、控件、打开的菜单或草稿优先处理。保留独立的 Core 有界邻域查询，聚焦相机是本地操作。
- 有选中节点时同一记忆详情显示分类、可用路径和标签、Markdown、关系、来源及现有操作。无选中节点时可找回近期访问，搜索结果和图节点列表均可用键盘访问。Galaxy 的显式查询成功后打开第一条具有精确地址的结果并居中，同时保留完整结果列表。提供在 Galaxy 和 Vault 中查看同一地址的入口。当前图外的命中项走已有 Core 精确地址的邻域查询。Markdown 内部关系只通过当前授权结果中的精确地址或无歧义的授权搜索结果进入。歧义或未解析链接显示可恢复状态。继续使用禁用 HTML 和 MDX 的 NSH Markdown 呈现。
- 共享同一详情实现供 Galaxy 浮层、紧凑详情和 Vault 使用。查看范围变化、搜索选择、返回和关闭沿用现有的请求隔离及路由契约。正在写入或有草稿时，空白点击、Escape、最近记录和跨视图动作遵循既有草稿保护。编辑、改名、删除、冲突恢复、来源链接、原始记录和导出由当前 Core 路径提供。

- Fill the Galaxy main area with Canvas. Put zoom, fit, reset and focus controls at lower left, counts and truncation at upper right, and connection, loading, empty and retryable failure states at the center. Show bounded neighborhoods and a way back to the overview. Retain a usable snapshot from the same Agent if a refresh fails and offer retry.
- Restore a dark star field, crisp star cores, bounded halos, community color, node emphasis from update time and available adjacency, and edge emphasis from relation priority or confidence. Reuse projection and picking for pointer hover and selection labels anchored to nodes. Touch exposes labels on tap. Draw, labels, picking and controls share a frame and node identity. Measured draw performance governs halo implementation and density.
- Keep anchored zoom, drag, 3D orbit and touch. Clicking a node selects it and highlights nearby relations. Clicking empty space can clear selection. Bind `Shift+1` for fit, `0` for reset, `Shift+2` for focus, `+`/`−` for zoom and `Escape` for deselection to the same actions as the visible controls. Scope keys to the active Galaxy interaction area and give inputs, controls, open menus and drafts priority. Keep the Core bounded neighborhood query as a separate action. Camera focus is local.
- Show category, available path and tags, Markdown, relationships, provenance and existing actions in the selected note detail. Make recent visits available without a selection, and make both search results and graph node browsing keyboard accessible. After an explicit Galaxy search, open and center the first result with an exact address and keep the complete result list available. Provide ways to view the same exact address in Galaxy and Vault. A result outside the current graph takes the existing exact-address Core neighborhood route. Markdown note links navigate through an exact address in authorized results or an unambiguous authorized search result. Ambiguous and unresolved links get a recoverable state. Keep NSH Markdown rendering with HTML and MDX disabled.
- Share one detail implementation across the Galaxy overlay, compact detail and Vault. Keep existing request isolation and route contracts when changing scope, selecting a search result, navigating back or closing detail. While editing or saving, blank clicks, Escape, recent notes and view switches honor existing draft protection. Edits, renames, deletes, conflict recovery, provenance, raw records and export use current Core paths.

## 边界与实现顺序 / Boundaries and implementation sequence

先接通共享侧栏、Canvas 控件、搜索结果、详情与设置的现有路径，再补齐状态浮层、节点元数据、疏密、鼠标与键盘操作和视觉还原。检查 `GraphNode`、详情响应及授权结果各自可提供的元数据。用少量明确的 UI 状态标记活动图层和详情呈现，组件卸载和 Agent 切换释放相应输入及请求，并核对异步返回属于同一 Agent 和笔记。

Wire the shared sidebar, Canvas controls, search results, detail and settings through existing paths first, then restore status overlays, node metadata, density, pointer and keyboard actions, and graph styling. Check which metadata comes from `GraphNode`, detail responses and authorized results. Keep explicit UI state for the active graph layer and detail presentation. Release scoped input and requests on unmount and Agent changes, and verify that async results belong to the same Agent and note.

Core 继续拥有持久状态、分区和授权。Panel 只拥有选择、浮层和相机等界面状态，通过 `graph.query`、`graph.search`、`graph.node_detail`、已有变更路径和设置能力处理数据。新设置或新可组合能力须有可验证的必要性和独立范围。清理已被替换的横向导航、关系调节按钮，以及永久占据星图空间的结果列表布局。保留对应功能的入口，正文和投影使用单一实现。

Core owns durable state, partitions and authorization. Panel owns presentation state such as selection, overlays and the camera, and uses `graph.query`, `graph.search`, `graph.node_detail`, existing mutation routes and settings capabilities. Any new setting or composable capability requires demonstrated need and a separate scope. Remove superseded horizontal navigation, relation increment controls and the permanent layout for graph results while keeping their capabilities reachable. Keep one implementation each for detail and projection.

## 验收与数据 / Acceptance and measurement

- 用真实 NSH Web 和可运行的本机 NSH 宿主验证进入记忆页、桌面及窄屏布局、Agent 切换、搜索、滑杆、鼠标和触屏交互、键盘与编辑冲突、最近访问、设置和 Vault 连线。覆盖连接失败、空图、截断、迟到响应、只读与写入权限、缺失坐标及同名笔记。记录宿主、视口和截图或回放。每个宿主分别记录实际验证范围。
- 以 `6ce5b3111` 和最终候选共享同一夹具、同一节点及边分布、同一操作回放。用现有 100/500 节点场景比较 CPU 投影和绘制或帧延时的 P50/P95，同步报告边数、可绘节点数、样本量、硬件、宿主、分辨率及测量覆盖范围。对热路径优先复用与减少绘制工作，进一步并行或更换后端依次由耗时、帧预算及宿主证据决定。对 100 倍性能和代码减半提供实际比值及统计口径。
- 发生验证错误时优先使错误不可表达，其次使用类型检查或 Lint，再用自动化回放或就地自检。按本轮回归增加最小必要覆盖。更新双语 `FEATURE_LOCATOR.md` 对应段落、受影响的 reference 入口和 QA 复现记录，记录历史源码位置与当前运行入口。

- Verify the Memory entry, desktop and narrow layouts, Agent changes, search, slider, pointer and touch, keyboard and draft conflicts, recent visits, settings and Vault wiring on the actual NSH Web build and available native NSH hosts. Cover disconnect, empty graph, truncation, stale responses, read-only and write permissions, missing coordinates and duplicate titles. Record hosts, viewport and screenshots or replay. Report actual coverage per host.
- Compare `6ce5b3111` and the final candidate using the same fixture, node/edge distribution and interaction replay. Use the existing 100- and 500-node scenarios to compare P50/P95 for CPU projection and drawing or frame latency. Report edge and visible node counts, sample size, hardware, host, resolution and timing scope. Reuse existing work and reduce draw work first. Use timing, frame budget and host evidence to decide whether further parallelism or a backend change is justified. Report measured ratios and counting scope for the 100× performance and half-code goals.
- Prefer making verification errors unrepresentable, then use types or lint, then automated replay or focused self-checks. Add the smallest necessary coverage for this round’s regressions. Update the affected bilingual `FEATURE_LOCATOR.md` sections, reference entry points and QA replay notes with the historical source and current executable paths.
