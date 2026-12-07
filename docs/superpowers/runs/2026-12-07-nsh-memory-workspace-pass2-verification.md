# NSH 记忆工作区第二轮验收 / NSH Memory workspace pass two verification

历史交互以 `4cc118298` 为准，性能对照为 `6ce5b311118ac0b0eefbb834de93a005228a990e`。验收使用现役 NSH Panel 与原有 Gateway 契约。 / Historical behavior comes from `4cc118298`. The performance baseline is `6ce5b311118ac0b0eefbb834de93a005228a990e`. Verification uses the current NSH Panel and existing Gateway contracts.

## 设计对照 / Design comparison

| 来源 / Source | 接入现役 Panel / Integration |
| --- | --- |
| Tauri `4cc118298` 的 Memory Hub 和 Galaxy | 恢复 Agent 下拉、纵向图和表导航、密度滑杆、画布浮层、快捷键和笔记关系。宽屏采用获准的右下详情方案，窄屏进入共享详情。 / Restored the Agent disclosure, stacked graph and table navigation, density slider, canvas overlays, keyboard shortcuts, and note relations. The approved design uses a lower-right detail overlay at wide widths and the shared detail page on compact screens. |
| `noop` 的共享侧栏选中状态和 NSH Tasks 的 keyed 列表 | 使用 `NavigationRow` 与 `WorkbenchIcon`，列表及最近访问按 Agent 和笔记 ID 标识。 / Uses `NavigationRow` and `WorkbenchIcon`. Lists and recents are keyed by exact Agent and note ID. |
| NSH Gallery 的 Canvas 与 SplitView，以及 NSH Web 协议 | 绘图、命中和标签共用同一投影。沿用 NSH 事件与 Canvas，Web 和桌面共用 Panel。 / Drawing, picking and labels share a projection. NSH supplies input and Canvas. Web and desktop share the Panel. |
| Aleph Core 与 Capability | 复用 `graph.query`, `graph.search`, `graph.node_detail`、Memory Vault、来源和修订写入入口。 / Reuses `graph.query`, `graph.search`, `graph.node_detail`, Memory Vault, provenance and revision-guarded mutations. |

## 配对 CPU 基准 / Paired CPU benchmark

Windows x64 10.0.28000，Node v26.13.1，视口 1000×640，边预算 320。每个版本先预热 200 帧，比较 100 对样本，每样本 24 帧。每轮在同一进程交替执行两个版本。范围涵盖 CPU 投影、边预算、裁剪和节点可见性。 / Windows x64 10.0.28000, Node v26.13.1, a 1000×640 viewport and an edge budget of 320. Each revision warms up for 200 frames. The comparison uses 100 paired samples of 24 frames each, alternating revisions in the same process. The stage covers CPU projection, edge budgeting, clipping and node visibility.

| 节点 / 输入边 / Nodes and input edges | 基线 P50 / P95 (ms) | 本轮 P50 / P95 (ms) | P95 降幅 / reduction | 两版本相同的可见节点 / 边计数 / Equal visible nodes and edges |
| --- | ---: | ---: | ---: | ---: |
| 100 / 600 | 0.11058 / 0.21368 | 0.05636 / 0.12627 | 40.9% | 197,348 / 756,150 |
| 500 / 3,000 | 0.10803 / 0.21890 | 0.06950 / 0.15398 | 29.7% | 1,006,472 / 766,774 |

P95 分别约有 1.69× 与 1.42× 的阶段加速。此基准的 RPC 次数为 0，Canvas 提交、节点深度排序和宿主帧间隔需单独计量。 / The stage is about 1.69× and 1.42× faster at P95. The benchmark makes zero RPCs. Canvas submission, depth sorting, and host frame intervals require separate measurements.

五个变更的生产文件合计从 2,768 行增至 3,019 行（新增 389 行、删除 138 行）。主要增量来自侧栏与响应式详情、可访问的画布控件及笔记导航。本轮最快的阶段 P95 改进为 1.69×，距离 100× 和代码减半的愿景仍有差距。 / The five changed production files grew from 2,768 to 3,019 lines (389 added, 138 removed). The sidebar, responsive detail, accessible canvas controls, and note navigation account for most of the increase. The largest measured stage P95 speedup was 1.69×. The 100× speedup and half-code goals remain open.

## 自动化检查 / Automated checks

| 检查 / Check | 实测结果 / Result |
| --- | --- |
| Node 宿主与星图 / Node host and Galaxy | 64 项通过，其中星图投影、边裁剪、密度和手势释放 12 项 / 64 passed, including 12 for projection, edge clipping, density, and gesture release |
| Rust Panel 星图转换 / Rust Panel graph conversion | 2 项通过 / 2 passed |
| NSH 类型与 Rust 检查 / NSH type and Rust checks | `nsh check interfaces/panel` 通过 / passed |
| NSH Panel 交互与 RPC / NSH Panel interaction and RPC | 全量 515 项通过。最终预览变更后重跑 Memory 专项，7 项通过，含第二条图外搜索、Wiki、修订冲突和迟到响应。 / All 515 tests passed. The seven focused Memory tests passed again after the preview change, including the second off-window search result, wiki links, revision conflict, and late responses. |
| Windows NSH 原生回放 / Windows NSH native replay | 1 项通过。使用合成笔记打开真实 Windows NSH 开发宿主，验证 Agent 展开、密度控件、图中笔记、详情路径和关闭后返回最近查看。 / One test passed in the real Windows NSH development host with a synthetic note. It exercises Agent disclosure, density control, graph notes, the detail path, and returning to recents. |
| Windows Aleph 桌面宿主 / Windows Aleph desktop shell | Panel 原生包构建通过，`cargo check --locked -p aleph-nsh-shell --features packaged-tsx-panel` 通过 / Panel native bundle built and the feature-enabled shell check passed |

原生回放使用单独的合成笔记入口。Aleph 桌面宿主完成了构建验证，真实 Core、配对与写入回放使用下文的 Chromium 入口。 / The native replay uses a standalone synthetic-note entry. The Aleph desktop shell had build verification. The Chromium replay below covers real Core, pairing, and mutations.

## 真实 Chromium 回放 / Chromium replay

独立打包的基线在同一浏览器用例中缺少 `Link density` 滑杆。候选包首轮已生成滑杆的无障碍节点，真实回放进一步捕捉到零高度。修复沿用 Panel 的滑轨与滑块样式，由同一用例检查可见尺寸、键盘边界、整数步进和密度调整时的 RPC 次数。 / The separately packaged baseline lacked the `Link density` slider in the same browser test. The first candidate exposed its accessibility node, and Chromium caught its zero height. The fix reuses Panel track and thumb styling. The same test checks visibility, keyboard limits, integer steps and RPC counts when changing density.

比较使用 Windows Chromium、1200×850 视口、设备像素比 1 及同一份 Core（SHA-256 `3642fbbc278205f1cf7e4ff6b8f256b01f056a8dfa045e95486b95f03c8c429d`）。每版对概览和邻域执行同一组缩放动作。星图画布从 752×318 增至 752×787。 / The paired runs used Windows Chromium, a 1200×850 viewport, device pixel ratio 1, and the same Core binary (SHA-256 above). Both revisions replayed the same zoom sequence in overview and neighborhood. Canvas dimensions grew from 752×318 to 752×787.

| 场景 / Scenario | 节点 / 边 / Graph response bytes | Canvas 回放 P50/P95 基线 → 本轮 / replay (ms) | 帧间隔 P50/P95 基线 → 本轮 / frame interval (ms) |
| --- | ---: | ---: | ---: |
| 概览 / Overview | 100 / 1,344 / 146,821 | 1.0/2.7 → 0.6/1.9 | 16.7/16.7 → 16.7/16.7 |
| 密集邻域 / Dense neighborhood | 500 / 4,096 / 484,348 | 1.3/2.1 → 1.0/1.9 | 16.7/16.8 → 16.7/16.7 |

Canvas 回放分别采集每版 24 和 25 次绘制。该指标只计回放 Canvas 命令的耗时，帧间隔独立由 `requestAnimationFrame` 采样。 / The Canvas replay recorded 24 and 25 paints per revision, respectively. It measures the time spent replaying Canvas commands. Frame intervals are sampled independently using `requestAnimationFrame`.

| 真实 Gateway 回放 / Real Gateway replay | 结果 / Result |
| --- | --- |
| 普通、冲突、原始记忆 / Normal, conflict, and raw memory | 通过。含同名笔记的精确地址、笔记来源、整理记忆与决策、Vault 翻页往返和导出、冲突保留草稿、改名、删除。 / Passed, including exact addresses for same-title notes, provenance, curated memory and decisions, Vault pagination and export, draft retention after conflict, rename, and delete. |
| 密集邻域 / Dense neighborhood | 通过。覆盖 500 节点、4,096 条边和图外结果的邻域请求。 / Passed with 500 nodes, 4,096 edges, and neighborhood requests for off-window results. |
| 停用星图 / Galaxy disabled | 通过。Vault 路由可打开，星图声明停用时不挂载。 / Passed. The Vault route opens and the disabled graph stays unmounted. |
| 输入与响应式 / Input and responsive layout | 普通与密集通过。含键盘密度、`Shift+1`、`Shift+2`、`Escape`、空白取消、搜索输入优先级、悬停、平移、旋转、滚轮和 Chromium 注入的双指触摸事件。检查 800、720、600、599 px 及 390 px Vault 返回。 / Passed in normal and dense modes. Covers keyboard density changes, the listed shortcuts, blank-click deselection, search input priority, hover, pan, orbit, wheel, and two-finger touch events injected into Chromium. Checks 800, 720, 600 and 599 px, plus the 390 px Vault return path. |

回放按 Agent 和笔记 ID 验证同名命中，分别核对个人和组织分区。Windows 夹具用显式 LF 写入 `MEMORY.md` 分隔符，并在事务结束后关闭 SQLite 连接。触摸覆盖使用浏览器注入事件，本轮没有实体触屏或 macOS 回放数据。 / The replay verifies matching note titles by Agent and note ID, checking personal and organization partitions separately. Windows fixtures write `MEMORY.md` separators with explicit LF and close SQLite connections after the transaction. Touch coverage uses browser-injected events. Physical touch and macOS coverage remain unverified.

独立审阅发现手选第二条图外搜索结果只更新详情。已将搜索结果和画布选点共用精确路径，测试断言第二条使用自己的 `agent_id` 和 `node_id` 打开详情与邻域。正文预览通过 NSH Markdown 解析 YAML 元数据，使用分类与标签控件呈现结构化字段，编辑与冲突重试完整保留原 Markdown。 / Independent review found that selecting a second off-window result only opened its details. Search results and canvas picks now share the same exact path. The test checks that the second result uses its own `agent_id` and `node_id` for detail and neighborhood requests. NSH Markdown recognizes YAML front matter in the preview. Category and tag controls show structured fields, and editing and conflict retries preserve the original Markdown.

## 重放 / Replay

```sh
node --test interfaces/panel/modules/nebulaViewport.test.mjs
cargo test --locked -p aleph-panel-ui nebula --lib
nsh check interfaces/panel
nsh test interfaces/panel
nsh test interfaces/panel --filter Nebula
node qa/memory/nebula_viewport_bench.mjs --baseline 6ce5b3111
```

真实 Web 夹具、独立打包和同源配对方法见 [NSH S2 Shell QA](../../../qa/nsh_s2_shell/README.md)。 / See [NSH S2 Shell QA](../../../qa/nsh_s2_shell/README.md) for the real Web fixtures, separate packages, and testing both packages against the same Core.
