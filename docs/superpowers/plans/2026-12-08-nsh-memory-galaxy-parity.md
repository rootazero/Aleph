# NSH Memory 与 Galaxy 恢复实施计划 / NSH Memory and Galaxy restoration implementation plan

执行结果、用例覆盖及实现调整见[验证记录 / verification record](../runs/2026-12-08-nsh-memory-galaxy-parity-verification.md)。

> **For agentic workers:** Use `superpowers:subagent-driven-development` for independent deliveries and `superpowers:executing-plans` for dependent integration. Steps use checkbox (`- [ ]`) syntax. Keep concurrent writers in separate worktrees under `.worktrees/`.

**目标 / Goal** 以 Capability 重构前的界面为基点，补齐共享 NSH Memory 工作区，恢复可跨宿主验证和测量的 Galaxy。 / Restore missing behavior from the pre-Capability Memory workspace and verify Galaxy across hosts with reproducible measurements.

**架构 / Architecture** Panel 使用现有 Capability、`PanelSdk`、共享控件与 Rust `NebulaModel.scene(graph: JsonValue) -> JsonValue`。`MemoryNebula` 负责编排工作区，`NebulaCanvas` 管理视口和交互，`nebulaViewport.ts` 负责投影、邻域适配、边和拾取几何。 / Panel reuses existing capabilities, `PanelSdk`, shared controls, and the Rust scene model. The workspace manages navigation while the Canvas and viewport module own interaction and geometry.

**技术栈 / Tech stack** NSH TSX、NSH Canvas、Rust、Node test runner、真实 Gateway 回放。 / NSH TSX, NSH Canvas, Rust, Node tests, and live Gateway replay.

**设计 / Spec** [NSH Memory 与 Galaxy 恢复设计 / NSH Memory and Galaxy parity](../specs/2026-12-08-nsh-memory-galaxy-parity-design.md)

## 全局约束 / Global constraints

- `4cc118298a232ae0f442c85806f3aec70f9b0106` 是界面和行为基点，`9790458dbc` 是性能与代码量基点。只在 `.worktrees/nsh-memory-round2` 及其独立任务工作树写入。 / Use the historical tree for UI and behavior and the branch starting point for performance and line counts. Write only in the isolated worktree and its task worktrees.
- Core 保留数据、授权和分区权威。保留 100 节点概览、500 节点一跳窗口、精确地址、revision 校验、既有配置与易用错误反馈。 / Core retains data, authorization, and partition ownership. Keep the 100-node overview, 500-node one-hop window, exact addresses, revision checks, configuration, and actionable errors.
- 保留共用侧栏、`Graph notes`、键鼠和触摸。宽图使用右下详情，紧凑布局或 Galaxy 宽度不足 400 点时使用独立详情。 / Preserve shared navigation, `Graph notes`, keyboard and pointer interaction, and touch. Wide graphs use the bottom-right detail with a dedicated page for compact layouts or Galaxy widths below 400 points.
- 遵守系统的减少动态效果设置，处理失焦、退到后台和卸载。原生与 Web 共用渲染器。代码注释英文，文档中英双语。 / Respect reduced motion, focus loss, backgrounding, and unmounting. Share the renderer across native and Web. Use English code comments and bilingual documentation.

## 审阅重点 / Review focus

| 边界 / Input | 可观察结果 / Observable behavior | 归属 / Task |
|---|---|---|
| 相同路径属于不同工作区，切换后旧请求迟到 / The same path belongs to different partitions and the prior request resolves late | 当前 Agent 标记和筛选提示正确，旧内容无法填充新窗口。 / The current agent cue and search hint remain correct and late data cannot populate the new window. | 1 |
| 超过显示边预算的一跳邻居和窄视口 / A direct neighbor falls outside the display budget in a narrow viewport | 一跳拟合仍基于全窗口授权数据，选中星与邻居可见。 / The full authorized window drives focus and fits the selected node with its neighbor. | 2 |
| 空图、单星、重叠节点、非有限点与边界 / Empty, singleton, overlapping, non-finite, and boundary points | 拟合相机有限，最近可见重叠星优先，变换与拾取一致。 / The fitted camera stays finite, the nearest visible overlap wins, and picking agrees with drawing. | 2 |
| 编辑搜索或笔记时触发 `+`、`0` 或 Escape / `+`, `0`, or Escape while editing search or a note | 编辑控件消费按键，视口保持当前相机。 / The editor keeps its keystrokes and the viewport keeps its camera. | 3 |
| 拖动或捏合途中切换后台、启用减少动态效果或路由离开 / Drag or pinch followed by backgrounding, enabling reduced motion, or route exit | 手势清理后无遗留绘制和误选。 / Gesture cleanup leaves no stray draw or selection. | 3 |

## 文件与任务边界 / Files and task boundaries

| 任务 / Task | 文件和职责 / Files and responsibility |
|---|---|
| 1. 工作区连线 / Workspace wiring | `interfaces/panel/modules/MemoryNebula.tsx`, `interfaces/panel/modules/MemoryVault.tsx`, `interfaces/panel/shell/GatewayMemory.tsx`, `interfaces/panel/shell/MemoryDiagnostics.tsx`, `interfaces/panel/App.test.tsx`。工作区、可达性及已有查询入口。 / Workspace controls, navigation, and existing query surfaces. |
| 2. 视口数学 / Viewport geometry | `interfaces/panel/modules/nebulaViewport.ts`, `interfaces/panel/modules/nebulaViewport.test.mjs`。透视、邻域拟合、边几何、排序基础及拾取验证。 / Perspective, neighborhood fitting, link geometry, depth, and picking checks. |
| 3. Canvas 集成 / Canvas integration | `interfaces/panel/modules/NebulaCanvas.tsx`, `interfaces/panel/modules/MemoryNebula.tsx`, `interfaces/panel/App.test.tsx`。生命周期、输入、同帧绘制与拾取。 / Lifecycle, input, shared frame geometry, and picking. |
| 4. 跨端证据 / Cross-host evidence | `qa/memory/nebula_viewport_bench.mjs`, `qa/nsh_s2_shell/run.py` 的现有 Galaxy 回放入口，`docs/superpowers/runs/2026-12-08-nsh-memory-galaxy-verification.md`。只在现有采集无法覆盖新场景时补探针。 / Reuse paired measurement and Galaxy replay entry points and extend probes where existing collection lacks coverage. |
| 5. 文档与提交 / Reference and commits | `docs/reference/FEATURE_LOCATOR.md`, `docs/reference/MEMORY_SYSTEM.md`, `docs/reference/SUBSYSTEM_ROUTING.md`。按当前实现校正定位、行为和验证入口。 / Reconcile implementation locations, behavior, and verification entry points. |

### Task 1: 工作区控件和既有能力连线 / Connect existing workspace controls and capabilities

**接口 / Interfaces** 现有 `agents.list` 的 `AgentSummary.emoji: Option<String>` 映射到 Panel 的 `Agent.emoji?: string | null`。现有 `MemoryDiagnostics(props: { sdk: PanelSdk; chinese?: () => boolean; agentId?: string })` 在工作区复用时保留 `agentId` 和准入。保留 `NebulaCanvas` 当前父层调用签名，任务 3 负责额外视口输入。 / Project the optional emoji from `agents.list`, reuse scoped diagnostics with existing authorization, and keep the current parent-to-Canvas contract until Task 3.

- [ ] 从 `4cc118298` 读取 `memory_hub/sidebar.rs`、`memory/galaxy/node_detail_panel.rs`、`memory/mod.rs`、`memory/drawer.rs` 和 `memory/facets.rs`，把入口、控件、请求与无数据状态逐项映射到当前实现。核实 27 个历史字段的保存和 Core 回读用例。 / Inventory old controls, requests, and empty states against current code and verify saved/readback coverage for the 27 historical fields.
- [ ] 在 `App.test.tsx` 增补 `Nebula shows scoped search and first-visit details`，断言模拟 `agents.list` 返回 `emoji: "🧪"` 时当前 Agent 显示身份、搜索后显示范围、未选中时显示选择提示。切到第二 Agent 后断言无旧分区详情。扩充现有 Vault 与设置测试，仅覆盖矩阵发现的缺口。 / Assert the mock identity, search scope, first-visit detail, and isolation on agent changes, plus other gaps identified by the audit in their existing tests.
- [ ] 运行 `nsh test interfaces/panel --filter Nebula`，确认新增断言在当前功能缺口处失败。 / Run the targeted tests and confirm the assertion reproduces the missing behavior.
- [ ] 通过 `NavigationRow`、`ListFilter`、已有右下 `PaneFrame` 和 Vault 控件补齐行为。保持窄屏可用。旧 X-Ray 或纠正入口确有不可达情况时，连接现有 `MemoryDiagnostics` 及其作用域，只在打开对应面板时读取数据。 / Restore the missing UI through existing controls and keep compact navigation usable. If the historical X-Ray or corrections entry is inaccessible, connect the current scoped diagnostics and load data when opened.
- [ ] 运行 `nsh test interfaces/panel --filter Nebula`、`nsh test interfaces/panel --filter Memory` 及 `nsh check interfaces/panel`。预期目标测试全通过。提交工作区变更。 / Run the focused suites and checks, then commit the workspace delivery.

### Task 2: 透视、邻域适配与同帧几何 / Perspective, neighborhood fitting, and frame geometry

**接口 / Interfaces** 保留 `Point`、`Point3`、`Viewport`、`ProjectedPoint`、`projectScene(points: Scene["points"], camera: Camera): ProjectedPoint[]`、`fitCamera(points: Scene["points"], width: number, height: number, yaw?: number, pitch?: number): Camera`。给 `Camera` 增加可选的 `distance?: number`，供迁移及配对脚本共用。生产相机由 `fitCamera` 初始化后提供有限距离。新导出 `focusCamera(scene: Scene, index: number, width: number, height: number, camera: Camera): Camera | null`。现有 `clipEdge` 与 `drawSegment` 移植到同一 Canvas 项，`drawSegment` 的 pen 结构按现有方法签名补齐弧线指令。 / Preserve the shared geometry contracts. Add the optional camera distance for compatibility with existing callers and the paired benchmark. The fitted production camera has a finite distance. Export neighborhood focus and reuse existing link paths.

- [ ] 给 `nebulaViewport.test.mjs` 加 `perspective projects nearer points larger and preserves depth picking` 与 `focus fits one-hop links outside the drawn edge budget`。验证同方向、前后两个点的屏幕距离比，重叠点选取、空图、无效位置、单星、窄图和越绘制预算的邻居。检查曲线路径端点、裁剪和现有关系样式。 / Add projection and focus cases with checks for near versus far spacing, overlap, invalid input, empty and singleton graphs, narrow viewports, and over-budget neighbors. Verify link endpoints, clipping, and relationship styles.
- [ ] 运行 `node --test interfaces/panel/modules/nebulaViewport.test.mjs` 并确认新用例复现。 / Run the viewport tests and confirm the added cases fail on the current behavior.
- [ ] 在 `nebulaViewport.ts` 用共享旋转坐标及可复用的场景深度上界计算透视。缩放继续走 `zoomAt` 的二维锚点计算。相机距离对同场景保持稳定，聚焦由完整 `scene.edges` 收集直接邻居，当前 yaw/pitch 和距离保留。为弧线控制点和裁剪使用同份投影。 / Apply perspective using shared rotated coordinates and a stable scene depth bound; keep anchored zoom. Focus collects direct neighbors from the full edge list and preserves orbit and distance. Use shared projected positions for curve controls and clipping.
- [ ] 重跑 Node 单测及 `node qa/memory/nebula_viewport_bench.mjs --baseline 9790458dbc`。检查共同工作量和结果差异，提交独立视口变更。 / Rerun the viewport tests and paired benchmark, inspect the work counts, and commit the geometry delivery.

### Task 3: NSH Canvas 输入、表现和生命周期 / Integrate NSH Canvas input, appearance, and lifecycle

**接口 / Interfaces** 以任务 2 的 `focusCamera` 和 `projectScene` 驱动现有 `NebulaCanvas(props)`，保留 `focusRequest?: () => { index: number; revision: number } | null` 和按索引 `onSelect`。`MemoryNebula` 挂载时给相机提供当前 Galaxy 范围的键盘可达入口。 / Use the viewport helpers through the existing Canvas props and keep revisioned focus and index selection. Scope accessible keyboard behavior to the mounted Galaxy.

- [ ] 扩充真实 Galaxy 回放与 NSH 测试的可调用覆盖，验证 `+` 和 `0` 在图谱生效，在搜索与笔记输入内保持本义。验证触摸结束、取消、窗口失焦和后续点按；减少动态效果、隐藏和卸载后环境重绘计数停止。 / Extend observable test coverage for scoped shortcuts, touch cancel and follow-up clicks, focus loss, and stopped ambient draw counts in reduced-motion, hidden, and unmounted states.
- [ ] 用 `nsh check interfaces/panel` 核实已锁版本的 `lifecycle()` 和 `reduceMotion()`。用小段验证检查画布路径弧线、背景状态、键盘传播和画刷 API。若 NSH 锁定版本缺少生命周期信号，通过现有宿主环境适配提供等效状态，并在 Windows 与 Chromium 验证暂停。 / Verify installed NSH exports and behavior before wiring lifecycle, curves, key propagation, and paints. If the pinned version lacks lifecycle state, expose equivalent state through the existing host environment adapter and verify pause behavior on Windows and Chromium.
- [ ] 将 Canvas 聚焦切换到任务 2 的 `focusCamera`，清理单点计算。复用最近提交绘制的投影做拾取。缓存相机、场景、尺寸与动效相位未变时的投影和深度顺序，保持边预算按选择与密度更新。 / Replace single-point focus, reuse committed-frame geometry for picking, and cache projection and depth order by camera, scene, size, and motion phase. Keep edge budgeting sensitive to density and selection.
- [ ] 补回边、桥接点、选中邻域、光晕与有限节奏的环境动画。用 NSH 生命周期、`reduceMotion()` 和清理回调管理定时，拖拽、触摸、滚轮结束或取消后才恢复。让键位覆盖 Galaxy 范围，并验证输入与编辑控件优先。 / Restore curves, bridge styling, selected neighborhoods, glow, and bounded ambient motion. Gate timers on lifecycle, reduced motion, disposal, and input ownership. Preserve editor key handling.
- [ ] 重跑 Node、`nsh test interfaces/panel --filter Nebula`、`nsh check interfaces/panel` 和 390 点的 Web 冒烟回放。预期实际选中索引与屏上当前绘制一致，相关测试全通过。提交 Canvas 交付。 / Rerun the viewport and focused Panel suites, check types, and smoke-test at 390 points. Commit when the rendered location and selected index agree and the tests pass.

### Task 4: 配对测量与原生回放 / Replay and measure paired builds

- [ ] 用 `git archive 9790458dbc` 构建 Web 基线，使用 `scripts/nsh_web_package.sh` 构建候选。两个构建分别保留包与版本哈希。使用同一个 Core 构建、同一个 Chromium、同样的 1200×850、DPR 1、固定图尺寸和回放顺序。 / Archive and package the baseline and candidate separately and record hashes. Use the same Core, Chromium, 1200×850 viewport, DPR 1, fixtures, and replay sequence.
- [ ] 运行 `node qa/memory/nebula_viewport_bench.mjs --baseline 9790458dbc` 和 `ALEPH_NEBULA_PAIRED_SAMPLE=1 python qa/nsh_s2_shell/run.py --web-only --server <core> --web <package> --web-source-sha <sha> --node-modules <directory> --nebula <normal|dense> --out <fresh-directory>`，两版均跑。现有探针之外的采集以最小改动补齐，单独记录 `NebulaModel.scene`、CPU 视口、Canvas 回调和帧间隔的实际测量边界。 / Run the CPU and both package replays and add only missing probes. Record the measured boundaries of the Rust scene, viewport CPU, Canvas callback, and frame interval independently.
- [ ] 候选追加普通冲突、Off、紧凑交互和 Memory 设置保存回读。以 `docs/superpowers/runs/2026-12-07-nsh-memory-workspace-pass2-verification.md` 的 Windows NSH 开发宿主入口复跑，硬件能支持时复验真实指针和触摸。运行对应 macOS 等原生回放需有对应宿主。 / Replay conflicts, disabled runtime, compact interactions, and settings readback. Verify the Windows NSH development host using the known entry, with physical input where available, and record actual host coverage.
- [ ] 比较同一工作量下的 P50/P95、样本和绘制量，分开呈现持续交互、缓存命中、前台静置及后台／减少动态效果。出现回归时定位阶段、修正、重跑同一配对。把真实证据、边界和复现命令写入本轮验证记录。 / Compare timings, samples, and draw work by interaction, cache hits, active idle, and background or reduced motion. Fix measured regressions and rerun the pair. Record evidence and reproducible commands.
- [ ] 用 `nsh check interfaces/panel`、`nsh test interfaces/panel --jobs 2`、Node 视口测试及 `cargo test -p aleph-panel-ui --lib` 验证最终分支。若本轮修改 Core，再运行对应 Gateway 测试和路由文档指定入口。 / Check the branch with Panel, viewport, and Rust tests. Run routed Gateway tests if this delivery touches Core.

### Task 5: 校对 reference 并提交 / Reconcile references and commit

- [ ] 更新 `FEATURE_LOCATOR.md` Memory §6.3 的历史与当前定位、兼容特性和导航入口。更新 `MEMORY_SYSTEM.md` 的视口、背景状态和性能查证入口。与 `SUBSYSTEM_ROUTING.md` 对照，修正实际变化的路径。 / Update the locator and system reference and reconcile routed files with the final implementation.
- [ ] 以基线和最终版本的同范围投产代码统计有效行数，记录增加删除数量、测量区间、距离 100 倍性能和减半代码目标的实测差距。 / Count comparable production lines and report additions, removals, timing scope, and the distance from the two stretch goals.
- [ ] 跑 `git diff --check 9790458dbc`，复核测试日志、文档指向与代码清理。独立审阅聚焦状态竞争、错误连线与实际回放。将设计、计划、验证报告和 reference 改动提交在隔离分支。 / Verify the diff, evidence, references, and cleanup. Focus independent review on state races, error paths, and replay evidence. Commit the design, plan, verification, and reference updates on the isolated branch.
