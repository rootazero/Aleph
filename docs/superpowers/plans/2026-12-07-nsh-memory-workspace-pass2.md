# NSH Memory Workspace Pass Two Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 恢复 `4cc118298` 的记忆侧栏和满幅 Galaxy，并通过现役 NSH Panel 提供历史交互及当前记忆功能。 / Restore the sidebar and full Galaxy workspace from `4cc118298` with its historical interactions and current Memory functionality in NSH Panel.

**Architecture:** 共享侧栏和详情从原有组件连线，星图状态与工具布局集中在记忆模块，投影和绘图留在现有 Canvas 路径。Core 保有精确地址、分区、持久化及授权。 / Wire existing shared sidebar and detail components. Keep Galaxy presentation in the Memory module and projection and drawing in the existing Canvas path. Core owns exact addresses, partitions, persistence and authorization.

**Tech Stack:** NSH TSX and native/web Canvas, Rust `aleph-panel-ui` and `aleph-protocol`, Node test runner, existing NSH Web and desktop replays.

**Spec:** `docs/superpowers/specs/2026-12-07-nsh-memory-workspace-pass2-design.md` at `75bfa014af`.

**执行记录 / Execution record.** Task 1–3 共用侧栏、精确地址导航与详情表面，作为一个实现提交验收。测量、宿主覆盖和审阅结果见 [验收记录](../runs/2026-12-07-nsh-memory-workspace-pass2-verification.md)。 / Tasks 1–3 share the sidebar, exact-address navigation, and detail surface, and are verified as one implementation commit. See the [verification record](../runs/2026-12-07-nsh-memory-workspace-pass2-verification.md) for measurements, host coverage, and review findings.

## Global Constraints / 全局约束

- 在 `.worktrees/nsh-panel-memory-pass2` 中以 `restore/nsh-panel-memory-pass2` 开发，使用同一共享 NSH Panel。 / Work in `.worktrees/nsh-panel-memory-pass2` on `restore/nsh-panel-memory-pass2` and use the shared NSH Panel.
- Core 继续拥有持久状态、分区和授权。Panel 只拥有选择、浮层和相机等界面状态。 / Core owns durable state, partitions and authorization. Panel owns presentation state such as selection, overlays and the camera.
- 先复用现有布局、路由、Gateway 调用和操作，再添加本轮交互。保持 Overview 100 和邻域 500 的已有查询上限。 / Reuse existing layout, routes, Gateway calls and actions first. Keep existing limits of 100 for the overview and 500 for a neighborhood.
- 滑杆为 0–10 整数，初值 5。Markdown 保持禁用 HTML 和 MDX。 / Use integer slider levels from 0 through 10, initially 5. Keep HTML and MDX disabled in Markdown.
- 发布测量以 `6ce5b3111` 为对照，历史布局与交互以 `4cc118298` 为对照。测试回放复用同一夹具。 / Measure against `6ce5b3111`, check historical interactions against `4cc118298` and reuse the same replay fixtures.
- 主进程处理共享状态、Canvas 契约和集成。把有隔离价值的重放分析及最终审阅交给独立子代理。每个工作树只有一个写入者。 / The main session owns shared state, Canvas contracts and integration. Delegate isolated replay analysis and final review. Keep one writer per worktree.

## Review Focus / 审阅重点

- 旧 Agent 的异步结果在切换后到达，确认图、详情和最近访问仍属于当前可见分区。任务 2。 / Late responses from the previous Agent leave the graph, detail and recents scoped to the active visible partition. Task 2.
- 两条同名或同路径笔记来自不同 Agent，精确地址不串用，歧义 Wiki 链接仍可恢复。任务 2。 / Duplicate note titles or paths across Agents retain exact addresses, and ambiguous wiki links remain recoverable. Task 2.
- 390 px、正在编辑或使用输入框时，避免图层覆盖详情操作或让全局快捷键吞掉键盘输入。任务 1 和 3。 / At 390 px or while editing or using an input, the graph does not cover detail actions or consume editing keys. Tasks 1 and 3.
- 快照有缺失坐标的可浏览笔记，列表和搜索仍可打开精确详情，绘图不会把缺坐标的点当成可选星点。任务 2 和 3。 / A browsable note without coordinates remains openable by exact detail from lists and search. Drawing does not expose a false pick target. Tasks 2 and 3.
- 同一分区刷新失败和初次加载失败各有重试入口，并只在刷新时保留原有有效图。任务 3。 / Both refresh and initial load failure can be retried. Only refresh retains an existing valid graph. Task 3.

## Files / 文件分工

| 文件 / File | 职责 / Responsibility |
| --- | --- |
| `interfaces/panel/modules/MemoryNebula.tsx` | 记忆工作区、NSH 侧栏和详情呈现、精确地址、请求生命周期。 / Memory workspace, NSH sidebar and detail presentation, exact addresses and request lifecycle. |
| `interfaces/panel/shell/PanelChrome.tsx`, `interfaces/panel/shell/WorkbenchIcon.tsx` | 共享行、面板和图标的必要小幅扩展，遵循现有模板。 / Small necessary extensions to shared rows, panes and icons in existing patterns. |
| `interfaces/panel/modules/NebulaCanvas.tsx`, `interfaces/panel/modules/nebulaViewport.ts` | 现有帧与输入逻辑、图内控件、视图命中、连线预算、视觉。 / Existing frame and input logic, graph controls, picking, edge budget and appearance. |
| `interfaces/panel/src/lib.rs` | `NebulaModel::scene` 传递 Core 已有的绘图元数据。 / `NebulaModel::scene` passes through existing drawing metadata. |
| `interfaces/panel/modules/nebulaViewport.test.mjs`, `qa/nsh_s2_shell/run.py` | 投影与预算回归、真实宿主案例及重复测量。 / Projection and budget regressions, real host scenarios and repeatable measurement. |
| `qa/memory/nebula_viewport_bench.mjs`, `qa/nsh_s2_shell/README.md` | 配对基准和全功能回放入口。 / Paired benchmark and full replay entry points. |
| `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/SUBSYSTEM_ROUTING.md`, `docs/superpowers/runs/2026-12-07-nsh-memory-workspace-pass2-verification.md` | 生产入口、路由校对、测量、覆盖范围和证据。 / Production entry, routing audit, measurements, coverage and evidence. |

## Task 1 · Wire the existing workspace / 连接现有工作区

**Interfaces:** 消费 `PaneFrame`、`NavigationRow`、`ListFilter`、`WorkbenchIcon`、`Slider` 及 `MemoryNebula` 已有的 `setSidebarContent` 和设置路由。提供一个记忆侧栏和一份可在 Vault、Galaxy 浮层或紧凑屏呈现的详情。 / Consume `PaneFrame`, `NavigationRow`, `ListFilter`, `WorkbenchIcon`, `Slider`, and the existing `setSidebarContent` and settings route. Produce one Memory sidebar and one note detail surface usable by Vault, the Galaxy overlay and compact layouts.

- [ ] 在 `qa/nsh_s2_shell/run.py` 的普通场景验证默认 Galaxy、Agent 当前项、纵向导航、现役设置入口和 390 px 的返回动作。先运行新增断言，确认现有界面的差异。 / Add and first run normal-case assertions for default Galaxy, the current Agent choice, vertical rows, the live settings entry and the 390 px back action.
- [ ] 在 `MemoryNebula.tsx` 用现有共享行和图标替换横向布局，接入可访问的 Agent 展开、搜索输入、工具入口和 0–10 Slider。令图节点列表可按需打开并保留查询结果。 / Replace the horizontal layout with shared rows and icons. Wire accessible Agent disclosure, search input, tools and the 0–10 slider. Keep graph note browsing available on demand and retain query results.
- [ ] 从原有详情结构抽出一份呈现，Galaxy 正常宽度用右下浮层，窄屏遵循现有紧凑详情动作，Vault 继续使用原有共用表面。删除永久占据 Galaxy 空间的列表布局和原疏密按钮。 / Render one detail surface in the lower-right Galaxy overlay at ordinary widths, in the existing compact flow at narrow widths, and in Vault. Remove the permanent Galaxy list layout and old density buttons.
- [ ] 运行 `nsh check interfaces/panel`，通过普通 Web 夹具并确认记忆设置、整理记忆、决策、诊断、导出和批量操作仍可进入。提交这一阶段的实现。 / Run `nsh check interfaces/panel`, pass the normal Web replay and verify reachability of Memory settings, curated memory, decisions, diagnostics, export and batch actions. Commit the slice.

## Task 2 · Restore exact note navigation / 恢复精确笔记导航

**Interfaces:** 保留现有 `NoteAddress = { agent_id: string; node_id: string }`，使用 `select(target: NoteAddress, name: string)` 和 `loadGraph(target?: NoteAddress, center?: boolean)` 的现有请求入口。扩展 `NoteRow` 的可选 `path` 和 `tags` 以呈现已有字段。 / Keep `NoteAddress = { agent_id: string; node_id: string }` and the current `select(target: NoteAddress, name: string)` and `loadGraph(target?: NoteAddress, center?: boolean)` request entries. Extend `NoteRow` with optional `path` and `tags` for fields already provided.

- [ ] 在现有 Memory replay 添加断言，涵盖迟到搜索与详情、重复标题、当前图外结果、无坐标结果、模糊 Wiki 链接、只读与有草稿切换。专门核对 Gateway 请求中的 `agent_id` 和 `node_id`。 / Add Memory replay assertions for stale search and detail, duplicate titles, out-of-window and missing-coordinate results, ambiguous wiki links, read-only access and dirty-draft navigation. Assert `agent_id` and `node_id` on Gateway requests.
- [ ] 扩展 `MemoryNebula.tsx` 当前地址和请求身份校验。Galaxy 显式查询在首个可精确寻址结果上调用选择，视图中缺点时使用已有邻域入口，保留结果列表。Vault 和近期访问使用同一地址双向导航。 / Extend current address and request identity checks. On explicit Galaxy search, select the first exact-address result, use the existing neighborhood route if off-graph, and retain the results. Route Vault and recents through the same exact addresses.
- [ ] 展示分类、路径、标签与 Markdown。Wiki 链接优先从已授权的类型关系解析，其次走当前授权搜索，只在候选唯一可精确寻址时导航。沿用所有修订与写入权限校验。 / Show category, path, tags and Markdown. Resolve wiki links from authorized typed relationships first and authorized search second, navigating only to a unique exact-address result. Retain revision and mutation checks.
- [ ] 运行普通及密集 Web 夹具，验证编辑、改名、删除、冲突恢复及原始记录；没有权限的用例保留禁用状态。通过后提交。 / Run normal and dense Web fixtures for edits, rename, delete, conflict recovery and raw records. Check disabled affordances in unauthorized cases. Commit once passing.

## Task 3 · Restore the Galaxy renderer and interaction / 恢复 Galaxy 渲染和交互

**Interfaces:** 消费 `Scene`、`pickedNode`、`pickOnRelease`、`drawSlots` 和 `drawSegment`。定义 `relationBudget(density: number, edgeCount: number): number`，对有限有效数据分配单调预算，上限 640，在密集场景第 5 档为 320。由 `NebulaCanvas` 增加 `onClearSelection?: () => void`，将聚焦继续交给现有 `focusRequest` 与相机更新。 / Consume `Scene`, `pickedNode`, `pickOnRelease`, `drawSlots` and `drawSegment`. Define `relationBudget(density: number, edgeCount: number): number` for a monotone finite budget with a cap of 640 and 320 at level 5 in the dense case. Add `onClearSelection?: () => void` to `NebulaCanvas` and keep focus on the existing `focusRequest` and camera update path.

- [ ] 在 `nebulaViewport.test.mjs` 固定第 5 档 4096 边返回 320，第 10 档返回 640，0 边返回 0，11 档的稀疏预算单调且不超过候选边数，缺点不会命中。用密集真实夹具验证滑杆无额外 `graph.query`、点击空白、悬停、独立相机聚焦、拖动、触摸、输入框快捷键优先级和初始失败与刷新失败的行为。 / Pin 320 and 640 for levels 5 and 10 at 4096 edges, zero for zero edges, monotone sparse budgets bounded by available edges, and no picks on missing points. In the dense replay, verify no extra `graph.query` for slider movement, blank clicks, hover, local focus, dragging, touch, input key priority and both initial and refresh failures.
- [ ] 在 `NebulaCanvas.tsx` 复用相机与投影，把 +、−、适配、重置、聚焦放进左下；添加范围内的 `Shift+1`、`Shift+2`、`0`、`+`、`−` 和 `Escape`，与按钮共用动作。悬停只在可选星点改变时更新。画图、命中和标签用同一投影。 / Reuse camera and projection, placing zoom, fit, reset and focus at lower left. Bind scoped shortcuts to the same actions as buttons. Update hover only when the pick changes. Share projection across drawing, picking and labels.
- [ ] 在 `MemoryNebula.tsx` 显示图中央加载、断开、空态和带重试的错误，右上显示数量、截断和邻域状态。用共享类型或明确状态区分同分区刷新和新请求初次加载。 / Present centered loading, disconnect, empty and retryable failure states and upper-right counts, truncation and neighborhood state. Distinguish same-partition refresh from initial load with explicit UI state.
- [ ] 使用 `NebulaModel::scene`、Core 的 `updated_at`、`confidence`、现有桥接标记与邻接，绘制社区色、清晰星核和受预算约束的光晕。复用 `drawSlots` 保护重点关系并维持可绘边的有界工作量。 / Use `NebulaModel::scene`, Core `updated_at` and `confidence`, and existing bridge markers and adjacency for community colors, crisp cores and bounded halos. Reuse `drawSlots` for priority relations and bound draw work.
- [ ] 运行 `node --test interfaces/panel/modules/nebulaViewport.test.mjs`、`cargo test -p aleph-panel-ui nebula --lib` 和 `nsh check interfaces/panel`。打包并通过普通、密集和停用 Web 回放。提交通过的实现。 / Run the Node and Rust focused tests and NSH check. Build and pass normal, dense and disabled Web replays. Commit the passing slice.

## Task 4 · Measure, document and review / 实测、更新文档和审阅

**Interfaces:** `just panel-tsx-web`，`qa/nsh_s2_shell/run.py` 的真实网关回放，`qa/memory/nebula_viewport_bench.mjs` 的配对 CPU 测量入口。 / Use `just panel-tsx-web`, the real Gateway replay in `qa/nsh_s2_shell/run.py`, and the paired CPU benchmark in `qa/memory/nebula_viewport_bench.mjs`.

- [ ] 为配对脚本提供 `--baseline 6ce5b3111`，使用独立的基线源码归档与 Web 包，同一 Core 二进制、100 和 500 节点夹具、回放、分辨率、机器和浏览器，同步记录每阶段 P50/P95 和样本数。记录构建版本、尺寸、边数、可绘节点及实际测量覆盖。 / Add `--baseline 6ce5b3111` to the paired script. Use separate baseline source and Web package, the same Core binary, 100- and 500-node fixtures, replay, viewport, machine and browser. Record per-stage P50/P95, samples, builds, viewport, edges, visible nodes and timing scope.
- [ ] 运行普通、密集、停用与带冲突的 Web 回放。Windows 发行入口使用 NSH 原生 Panel，对桌面宿主做构建检查并在原生开发宿主验证共享工作区。可用的 macOS 宿主沿用上轮原生回放入口。窄屏、键鼠和触摸单独记录可回放证据。 / Run normal, dense, disabled, and conflict Web replays. The Windows release mounts the NSH native Panel. Check the desktop shell build and verify the shared workspace in the native development host. Where a macOS host is available, use the previous native replay entry. Record narrow, keyboard and pointer, and touch coverage separately.
- [ ] 比较已触及生产文件的代码总行数和增加删除行数。若绘制或帧延时恶化，先按阶段定位并用更少绘制工作修复，重跑同一配对。记录 100 倍与减半目标的实测差距及任何受阻的宿主覆盖。 / Compare total code lines and added/removed lines for touched production files. For drawing or frame regressions, localize the cost and reduce draw work first, then rerun the pair. Record measured distance from the 100× and half-code goals and any blocked host coverage.
- [ ] 校对 `FEATURE_LOCATOR.md` §6.3、§6.7 和子系统路由。补充双语 QA 使用说明和实测记录。请独立审阅者核对权限、请求竞态、可访问性和验证证据，处理可复现问题后重跑受影响用例并提交。 / Audit `FEATURE_LOCATOR.md` §6.3 and §6.7 and subsystem routing. Add bilingual QA instructions and measured results. Obtain independent review of permissions, stale requests, accessibility and evidence. Fix reproducible findings, rerun affected checks and commit.

### Replay commands / 回放指令

```sh
nsh check interfaces/panel
node --test interfaces/panel/modules/nebulaViewport.test.mjs
cargo test -p aleph-panel-ui nebula --lib
just panel-tsx-web
python3 qa/nsh_s2_shell/run.py --server "$ALEPH_QA_SERVER" \
  --web 'interfaces/panel/out-web/Aleph Panel' --web-only \
  --nebula normal --nebula-conflict --memory-raw \
  --node-modules "$ALEPH_QA_NODE_MODULES" --out "$ALEPH_QA_OUTPUT"
node qa/memory/nebula_viewport_bench.mjs --baseline 6ce5b3111
```

普通用例换成 `dense` 或 `off` 时删除 `--nebula-conflict` 并使用新的输出目录。原生参数及探针见 `docs/superpowers/runs/2026-12-06-nsh-memory-workspace-verification.md`。 / Switch the normal fixture to `dense` or `off` with a fresh output directory and omit `--nebula-conflict`. See `docs/superpowers/runs/2026-12-06-nsh-memory-workspace-verification.md` for native flags and probes.
