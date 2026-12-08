# NSH Memory 与 Galaxy 验证 / NSH Memory and Galaxy verification

历史界面来自 `4cc118298a232ae0f442c85806f3aec70f9b0106` 的完整提交树。性能对照使用 `9790458dbcd702772d581b7965c9679f0760585e` 和最终生产代码 `c0043e162ef1d153c0281861f7092aa9e5fcd01d`。两份 Web 包使用仓库 `scripts/nsh_web_package.sh` 构建。Windows WASM 编译复用 Zig 0.15.2 的 C 编译器，目标为 `wasm32-freestanding`。 / The full tree at `4cc118298a232ae0f442c85806f3aec70f9b0106` is the historical UI reference. The paired production revisions are `9790458dbcd702772d581b7965c9679f0760585e` and `c0043e162ef1d153c0281861f7092aa9e5fcd01d`. Both Web packages use `scripts/nsh_web_package.sh` with Zig 0.15.2 as the C compiler for `wasm32-freestanding` on Windows.

## 功能对照 / Feature audit

| 历史行为 / Historical behavior | 共享 NSH Panel / Shared NSH Panel |
| --- | --- |
| Agent 身份、搜索范围、首访选点提示 / Agent identity, scoped search, first-visit selection guidance | 复用导航和过滤控件，显示 `agents.list` 已有的身份标记、当前 Agent 搜索范围及空选择提示。 / Reuses shared navigation and filter controls with identity from `agents.list`, active search scope and first-visit guidance. |
| Vault 筛选、详情、检索 X-Ray 与纠正 / Vault filters, detail, retrieval X-Ray and corrections | 保留分页、内容与分区筛选、详情抽屉、精确地址、关系和写入约束。检索轨迹与纠正通过已有 Memory diagnostics 打开。 / Keeps paging, content and partition filters, detail, exact addresses, relationships, and write guards. Retrieval and corrections open through the existing Memory diagnostics. |
| Galaxy 环绕、邻域、弧线与光晕 / Galaxy orbit, neighborhood, curves and halos | 点、边、标签与拾取共用透视投影。邻域聚焦使用已获授权的一跳边，密度独立控制绘制预算。 / Points, links, labels, and picking share perspective projection. Focus uses the authorized one-hop links. Density controls the draw budget independently. |
| 记忆设置 / Memory settings | 27 个历史可写嵌套字段仍有效，另有 2 个当前字段。`memory_decay.access_boost` 与旧只读 `memory.vector_db` 对应的键已从 Core 删除。启用状态走现有 Capability。 / The 27 supported historical editable nested fields and two additional current fields use the current form. Core removed `memory_decay.access_boost` and the retired `memory.vector_db` key. Activation uses the existing Capability. |

## 性能环境与范围 / Performance environment and scope

Windows 11 Pro build 28000，Intel Core i9-13900H，18 逻辑处理器，Node 26.13.1，Rust 1.99.1，NSH 0.8.0。真实 Web 回放共用本机 Chromium headless 1254、同一隔离夹具、1200 × 850 窗口、设备像素比 1 及 Core SHA-256 `0612f41d51ca97aebb2d6cf6db1bc7e78dff1b0adf5acddba1197857359ec17b`。 / Windows 11 Pro build 28000, Intel Core i9-13900H with 18 logical processors, Node 26.13.1, Rust 1.99.1 and NSH 0.8.0. Both Web replays use the installed headless Chromium 1254, the same isolated fixture, a 1200 × 850 window at device pixel ratio 1 and the Core SHA-256 above.

Node 测量投影、可见性、边预算与裁剪，100 对各 24 帧，初次预热 200 帧。基线与候选因透视投影和裁剪语义而显示不同数量的点和边。该数据描述整段计算在相同输入图上的耗时。 / The Node measurement covers projection, visibility, edge budgeting, and clipping, with 100 pairs of 24 frames after 200 warm-up frames. Perspective and clipping semantics change the visible geometry. The figures describe the cost of the pipeline for the same input graphs.

| 节点／边 / Nodes/edges | 基线 P50／P95 ms / Baseline | 候选 P50／P95 ms / Candidate | 基线 → 候选累计可见点 / Visible nodes | 基线 → 候选累计可见边 / Visible edges |
| --- | ---: | ---: | ---: | ---: |
| 100 / 600 | 0.0382 / 0.0647 | 0.0309 / 0.0520 | 197348 → 196107 | 756150 → 755352 |
| 500 / 3000 | 0.0610 / 0.1430 | 0.0637 / 0.1330 | 1006472 → 1049774 | 766774 → 767109 |

Rust `ForceLayout`、Panel `NebulaModel.scene` 及布局基准源码与基线一致。`rustc -O qa/memory/nebula_layout_bench.rs` 的两轮 A/B 结果在 500 节点、3000 边下 P95 为 9.56–9.72 ms 和 9.70–9.85 ms，复验时有其他构建进程。另用本地探针直接调用开发构建的 `NebulaModel::scene`，每个图预热 20 次后取 100 样本，计时包含 JSON 到协议结构的解码、索引、布局与 JSON 输出构造。100 点／600 边 P50/P95 为 4.69/7.42 ms，500 点／3000 边为 59.30/70.83 ms。该探针说明场景阶段的范围与开发构建的成本，Web WASM、RPC、宿主绘制与前后提速均由各自测量解释。 / Rust `ForceLayout`, Panel `NebulaModel.scene`, and the layout benchmark have identical source on both revisions. Two A/B runs of the optimized Rust layout benchmark at 500 nodes and 3000 edges yielded P95 ranges of 9.56–9.72 ms and 9.70–9.85 ms while other builds were running. A local probe directly timed the development build of `NebulaModel::scene` with 100 samples after 20 warm-ups per graph. It includes schema decoding, indexing, layout, and JSON output construction. P50/P95 were 4.69/7.42 ms for 100 nodes and 600 edges, and 59.30/70.83 ms for 500 nodes and 3000 edges. Those are development scene costs. The separate Web, RPC, and host measurements have their own scope.

Chromium 测量两版共通的 12 次缩放往返及适配。Canvas 统计从 `clearRect` 到最后一层 `restore` 的 JavaScript 回放耗时，帧间隔由 `requestAnimationFrame` 记录。使用 `prefers-reduced-motion` 固定画面。下表先在每次回放计算 P50/P95，再取三次回放的中位数。 / Chromium measures the same 12 zoom-in/out cycles and fit action on both packages. Canvas time spans `clearRect` through the final `restore` in the JavaScript replay. Frame intervals come from `requestAnimationFrame`. Reduced motion holds the scene steady. The table reports the median of the per-run P50/P95 values over three replays.

| 节点／边 / Nodes/edges | Canvas P50/P95 ms 基线 → 候选 / Baseline → Candidate | 单轮 Canvas P95 范围 / Per-run P95 range | 帧间隔 P95 ms / Frame interval P95 | 绘制样本／版 / Draws per build |
| --- | ---: | ---: | ---: | ---: |
| 100 / 1344 | 0.6 / 1.9 → 0.6 / 2.1 | 1.8–2.1 → 1.3–2.5 | 16.8 → 16.8 | 72 |
| 500 / 4096 | 0.9 / 1.6 → 1.0 / 1.4 | 1.5–1.8 → 1.4–1.8 | 16.8 → 16.8 | 75 |

三次回放累计帧间隔样本在 100 节点为 244 → 253、500 节点为 296 → 278，峰值描边均为 320。100 节点的 Canvas P95 中位数多 0.2 ms，500 节点少 0.2 ms，两组单轮范围均重叠。Node 100 节点视口计算的 P95 在本次合成夹具上约快 1.24 倍。当前测量距离 100 倍目标仍很远。 / There were 244 → 253 frame-interval samples at 100 nodes and 296 → 278 at 500 nodes. Peak strokes remained 320. Median Canvas P95 increased by 0.2 ms at 100 nodes and decreased by 0.2 ms at 500 nodes. The per-run ranges overlap at both sizes. In the synthetic Node fixture, 100-node viewport P95 was about 1.24× faster. The measured results remain far from the 100× goal.

固定相机补测使用实际可接收指针事件的可见星点。每版各回放 12 次进入和离开，每个图规模各测 24 次绘制和 49 个帧间隔。 / The fixed-camera run targets a visible star that receives pointer events. Each build replays 12 entries and exits, measuring 24 draws and 49 frame intervals per graph size.

| 节点／边 / Nodes/edges | 悬停 Canvas P50/P95 ms / Hover Canvas P50/P95 ms | 帧间隔 P95 ms / Frame interval P95 ms |
| --- | ---: | ---: |
| 100 / 1344 | 0.7 / 1.4 → 0.7 / 1.6 | 16.7 → 16.8 |
| 500 / 4096 | 1.0 / 1.2 → 1.1 / 1.4 | 16.7 → 16.8 |

Web 包清单 SHA-256 分别为 `2bae4c878ca8d4c9da23fdf07bfd3d3b4fc7c1e198837a6bbc4ac808cb58f480` 和 `9570cf9986d1f94a53b30dd1a3cc79a43d01faa7eff161aaeffc95632776da67`。 / The Web asset manifest SHA-256 values are listed in baseline and candidate order above.

## 宿主覆盖 / Host coverage

| 入口 / Entry point | 覆盖 / Coverage |
| --- | --- |
| Chromium，真实 Gateway，普通夹具 / Chromium, real Gateway, normal fixture | 星图范围快捷键、搜索焦点、鼠标环绕与平移、触摸缩放与取消、缩放后拾取、390 px Vault 分页与详情、精确地址、修订冲突及重试、导出。 / Graph shortcuts, search focus, pointer orbit and pan, injected touch pinch and cancel, picking after zoom, Vault pagination and detail at 390 px, exact addresses, revision conflict and retry, and export. |
| Chromium，密集与停用夹具 / Chromium, dense and disabled fixtures | 500 节点、4096 条边的一跳邻域，固定 320 条绘制预算，截断状态与停用后的不可用状态。 / A 500-node, 4096-edge neighborhood, 320-edge draw budget, truncation, and unavailable runtime state. |
| Chromium，记忆设置夹具 / Chromium, Memory settings fixture | 从停用状态启用 Memory，保存并由 Core 回读压缩阈值 23、受保护类型 `preference` 与 `project`、计划时间 `03:30`。普通成员写入返回 `-32000` 并保留只读诊断。 / Activates Memory from the disabled state. Core reads back compression threshold 23, protected types `preference` and `project`, and schedule `03:30`. A member write returns `-32000` while read-only diagnostics remain available. |
| Windows NSH 开发宿主 / Windows NSH development host | 2 项通过。独立夹具复用生产 `NebulaCanvas` 与 `ListFilter`，检查输入焦点、选点时的图谱快捷键和隐藏后的解绑。生产 Panel 原生包构建和 `aleph-nsh-shell` 打包功能检查通过。 / Two tests passed using production `NebulaCanvas` and `ListFilter` in a standalone fixture. They cover input focus, graph shortcuts with a selected note, and disposal on hide. The production Panel bundle and packaged `aleph-nsh-shell` check passed. |

Node 视口和 Web host 共 68 项通过，Panel 全量 572 项通过，Panel Rust 库 21 项通过。`nsh check`、最终原生包与桌面宿主 `cargo check` 均通过。 / Node viewport and Web host tests passed 68 of 68. The full Panel passed 572 tests and the Panel Rust library passed 21. The NSH type check, final native bundle, and desktop shell check also passed.

Windows 独立绘制夹具使用合成图。完整 Panel 在 `nsh test --target windows` 模式遇到 `aleph/panel` 原生模块加载限制。Windows 发行宿主的交互、原生后台动效、物理触屏与 macOS 尚无本轮记录。 / The Windows drawing fixture uses a synthetic graph. The full Panel hit an `aleph/panel` native module loading limitation under `nsh test --target windows`. This run has no interaction evidence for the Windows production shell, native background motion, a physical touchscreen, or macOS.

### 动效和绘制预算 / Motion and draw budget

| 浏览器状态 / Browser state | 观测时间 / Window | 重绘次数 / Draws |
| --- | ---: | ---: |
| 活跃星图 / Active | 1212 ms | 9 |
| 拖动期间 / Held drag | 802 ms | 0 |
| 模拟隐藏页面 / Simulated hidden page | 1202 ms | 0 |
| 减少动态效果 / Reduced motion | 1214 ms | 0 |
| 重新开启动效 / Motion resumed | 801 ms | 6 |
| 切到 Vault，卸载画布 / Vault, Canvas unmounted | 810 ms | 0 |

密集夹具初次回放一帧最多执行 1000 次填充，每个邻点都有单独光晕。最终用同一次填充中的点大小区分密集邻点，保留选中与悬停光晕，峰值回到 501 次。回放断言上限为图中节点数加 26。`Shift+2` 的回归由几何断言和真实回放共同覆盖，选中星固定在画布中心且一跳邻居仍可见。 / The first dense replay reached 1000 fills per draw because each neighbor received a halo. The final version distinguishes dense neighbors by radius in the existing fill while retaining selected and hovered halos. The maximum returned to 501. The replay asserts a limit of the node count plus 26. Geometry and real replay both cover `Shift+2`: the selected note stays centered and its one-hop neighbors remain visible.

### 生产代码范围 / Production code scope

| 文件 / File | 基线行数 / Baseline | 候选行数 / Candidate |
| --- | ---: | ---: |
| `interfaces/panel/modules/MemoryNebula.tsx` | 842 | 855 |
| `interfaces/panel/modules/NebulaCanvas.tsx` | 283 | 389 |
| `interfaces/panel/modules/nebulaViewport.ts` | 196 | 296 |
| 合计 / Total | 1321 | 1540 |

统计覆盖三个改动的生产文件。物理行增加 219 行（16.6%），排除空行和纯注释后为 1252 → 1461 行，增加 209 行（16.7%）。以有效行计，距减半目标 835 行。 / Counts cover the three changed production files. Physical lines increased by 219 (16.6%). Excluding blank and comment-only lines yields 1252 → 1461 lines, an increase of 209 (16.7%) and 835 lines above the 50% target.

## 复现 / Reproduction

```bash
node --test interfaces/panel/modules/nebulaViewport.test.mjs
node qa/memory/nebula_viewport_bench.mjs --baseline 9790458dbc
nsh check interfaces/panel
nsh test interfaces/panel --filter Nebula
nsh test interfaces/panel --jobs 4
cargo test --locked -p aleph-panel-ui --lib
nsh test qa/nsh_s2_shell/native-galaxy/App.test.tsx --target windows
nsh build interfaces/panel -o interfaces/panel/out-bundle
cargo check --locked -p aleph-nsh-shell --features packaged-tsx-panel
```

真实 Gateway 命令、两版配对回放及动效开关见 [记忆星云夹具 / Memory Nebula fixtures](../../../qa/nsh_s2_shell/README.md#memory-nebula-fixtures--记忆星云夹具)。 / See the fixture instructions for the real Gateway commands, paired replay, and motion probe.
