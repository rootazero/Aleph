# NSH 记忆工作台恢复验证 / NSH Memory workspace restoration verification

历史行为基点为 `4cc118298a232ae0f442c85806f3aec70f9b0106`。源码和计算对照基点为 `673504549d2d49912beb8cf693c05491c3e692bc`，候选为 `nsh-memory-parity`。桌面和 Web 共用 NSH Panel，Core 决定入口发现、分区可见性和实际写入。 / Historical behavior comes from `4cc118298a232ae0f442c85806f3aec70f9b0106`. The source and compute comparison uses `673504549d2d49912beb8cf693c05491c3e692bc` against `nsh-memory-parity`. Desktop and Web share the NSH Panel. Core owns discovery, partition visibility, and writes.

## 功能与授权 / Behavior and authorization

| 能力 / Capability | 验证结果 / Evidence |
|---|---|
| 桌面外壳 / Desktop Shell | macOS 原生应用两次从左下角「记忆」菜单进入工作台，显示左栏、右侧图谱、笔记详情和 500 节点邻域，保留了两次截图。 / The native macOS app opened Memory from the lower-left menu twice, displaying the sidebar, Galaxy, note detail, and a 500-node neighborhood. Both runs retained screenshots. |
| 浏览器与窄屏 / Web and compact | Chrome 真实 HTTPS Web v1 通过普通、密集、Off 夹具。390px 视口覆盖 Vault 服务端分页和笔记详情返回。图谱搜索通过一次显式提交，选中准确分区地址。 / Live Chrome over HTTPS Web v1 passed normal, dense, and Off fixtures. At 390px the Vault exercised server pagination and detail return. Graph search uses one explicit submit and selects exact partition addresses. |
| 图谱 / Galaxy | Chrome 验证主键环绕、中键和 Shift 平移、滚轮缩放、复位、缩放后的画布选点、窗口调整、出链与回链和 500 节点／4,096 边的一跳视图。投影单测覆盖前景选点、缩放锚点、裁剪和拖动或捏合时抑制选点。 / Chrome exercised primary-drag orbit, middle-button and Shift-drag pan, wheel zoom, reset, pixel picking after zoom, resize, links and backlinks, and a 500-node, 4,096-edge one-hop view. Projection tests cover foreground picking, zoom anchors, clipping, and click suppression after drag or pinch. |
| 笔记 / Notes | Chrome 更新 Markdown、重命名、删除并读回，Vault 下载的 JSON 与精确地址返回的 Markdown 一致。真实磁盘改写使旧草稿保存被拒，重新读取后显式采用新版本，以新幂等键保存。TSX 验证部分重命名恢复、同名跨分区、最近访问和迟到请求过滤。 / Chrome updated, renamed, and deleted a note with readback. The Vault JSON download matched the Markdown returned for the exact address. An external file change rejected the stale draft, and reloading and explicitly adopting the new revision allowed a fresh write with a new key. TSX covers partial rename recovery, duplicate paths across partitions, recent notes, and stale replies. |
| 原始记录 / Raw records | Chrome 验证服务端搜索、确认前零删除请求、确认后删除与读回，普通模式验证溯源。三套夹具的真实同账户 Desktop IPC 均验证归属记录删除、同键重放、不可见和缺失记录同等拒绝、删除后零读回。 / Chrome exercised server search, zero delete requests before confirmation, deletion and readback, and normal-mode provenance. Actual same-account Desktop IPC passed owner deletion, same-key replay, indistinguishable denial for invisible and missing records, and zero readback in all three fixtures. |
| 生命周期 / Lifecycle | Off 夹具中图谱返回 `memory_unavailable`，Web 和 Desktop IPC 仍可按授权删除原始记录。TSX 验证批处理中断后回到 Vault 仍可看到已完成和未发送的逐项状态，仅重试可恢复项。 / In Off the graph returns `memory_unavailable` while authorized raw deletion works over Web and Desktop IPC. TSX exercises per-item settlement after leaving and returning to Vault, with retries limited to recoverable items. |
| 记忆工具 / Memory tools | Chrome 验证精选条目、写入记录和笔记／原始记录溯源。检索透视、修正队列、诊断和设置沿用现有共享组件。 / Chrome exercised curated entries, the write ledger, and note or raw provenance. Retrieval tracing, the corrections queue, diagnostics, and settings use existing shared components. |

## 同条件对照 / Matched measurements

Apple M4 arm64。同源码 CPU 比较使用 Node v26.13.1，1,000×640 视口、320 边预算、200 帧热身，各 100 个交错样本，每个样本为 24 帧均值，计时粒度约 0.000041 ms。有并发构建负载。CPU 边界为投影、预算、裁剪及可见性判断，两个版本完成相同的可见节点与边计数。 / Apple M4 arm64. The source-matched CPU comparison uses Node v26.13.1, a 1,000×640 viewport, a 320-edge budget, 200 warm-up frames, and 100 interleaved samples per implementation, each averaging 24 frames. Timer resolution was about 0.000041 ms. Builds were running concurrently. The interval covers projection, budget selection, clipping, and visibility, with identical visible-node and edge counts.

Rust 布局使用优化构建并从相同输入创建布局、生成种子和迭代八步。100／500 节点分别带 600／3,000 条边。每组 24 次热身和 100 次采样。两个版本的布局源码相同，表中列一组共享测量。 / The optimized Rust layout benchmark constructs the layout, seeds the positions, and takes eight steps. The 100- and 500-node fixtures contain 600 and 3,000 edges. Each uses 24 warm-up runs and 100 timed samples. Both revisions use identical layout source, so the table shows one shared measurement.

Chrome 158.0.8127.108 在 macOS 27.2.1 上以 1,100×720、DPR 1 运行。图谱加载后执行 12 组缩放往返和适应视口。回放取 `clearRect` 到画布最外层 `restore` 的完整样本，计时粒度为 0.1 ms。两个 Web 包来自精确对照源码与候选 `4c7c7d432`，连接同一个候选 Core 二进制。密集对照使用纯图谱夹具。 / Chrome 158.0.8127.108 on macOS 27.2.1 uses 1,100×720 at DPR 1. Once the graph loads, the probe performs twelve zoom-in/out pairs and fit. Replay samples cover complete intervals from `clearRect` through the outer Canvas `restore`, at 0.1 ms resolution. Both Web packages came from the exact baseline source and candidate `4c7c7d432`, and both used the same candidate Core binary. The dense comparison uses the graph-only fixture.

| 指标 / Metric | 对照 / Baseline | 候选 / Candidate |
|---|---:|---:|
| Rust 布局 / Rust layout，100 节点，P50 / P95（ms） | 0.134208 / 0.222334（共享 / shared） | 同一实现 / Same implementation |
| Rust 布局 / Rust layout，500 节点，P50 / P95（ms） | 3.328292 / 3.576500（共享 / shared） | 同一实现 / Same implementation |
| CPU 100 节点 P50 / P95（ms） | 0.061306 / 0.379467 | 0.044651 / 0.300573 |
| CPU 500 节点 P50 / P95（ms） | 0.123557 / 0.581415 | 0.053075 / 0.338613 |
| Chrome 普通概览 Canvas 回放 / Normal overview Canvas replay，24 次，P50 / P95（ms） | 0.2 / 0.4 | 0.2 / 0.4 |
| Chrome 密集概览 Canvas 回放 / Dense overview Canvas replay，24 次，P50 / P95（ms） | 0.3 / 0.9 | 0.3 / 0.9 |
| Chrome 500 节点聚焦 Canvas 回放 / Focused Canvas replay，25 次，P50 / P95（ms） | 0.4 / 0.5 | 0.4 / 0.5 |
| Chrome 500 节点聚焦 rAF / Focused rAF，51 / 56 次，P50 / P95（ms） | 16.7 / 16.7 | 16.7 / 16.7 |
| Chrome 500 节点聚焦 P95 绘制 / Focused P95 drawing，fills / strokes | 211 / 320 | 205 / 320 |
| Chrome 500 节点聚焦页面 JS 堆峰值 / Focused peak page JS heap（bytes） | 57,854,347 | 48,276,898 |
| Chrome `graph.search` 请求 / RPCs，键入／提交 / typing / submit | 0 / 1 | 0 / 1 |
| 生产源码行数 / Production source lines | 5,253 | 5,785 (+10.13%) |

500 节点 CPU P95 为对照的 58.2%。三种 Chrome Canvas 回放的 P95 在 0.1 ms 的计时粒度下相同。表中的 JS 堆峰值来自单次运行并包含整个页面。macOS release 缺少从投影开始到宿主绘制提交的可关联同边界采样，100 倍目标无法判定。生产源码增加 10.13%，减半目标未达到。 / The 500-node CPU P95 was 58.2% of baseline. P95 for all three Chrome Canvas replay scenarios was equal at the 0.1 ms measurement resolution. The reported heap peaks come from single runs and cover the full page. Equivalent correlated macOS release samples from projection start through host draw submission are unavailable, so the 100× target remains undetermined. Production source increased 10.13%, missing the half-size target.

## 自动验证 / Automated checks

候选通过 NSH Panel 373 项测试、视口及 Web 宿主 62 项 Node 测试、macOS Shell 111 项 Rust 测试、Rust 图谱场景测试以及 Panel 类型检查。低并发全量复跑通过。并发构建期间曾超时的用例也已单独跑通。现有无模型生命周期探针通过 101 项检查，覆盖真实 turn 持久化、原始 Markdown 归档、Off 与启动切换、信号退出和重新启动。 / The candidate passed 373 NSH Panel tests, 62 Node tests for viewport and Web host behavior, 111 macOS Shell Rust tests, the Rust graph scene test, and the Panel type check. The complete suite passed with reduced concurrency. Tests that timed out during concurrent builds also passed individually. The existing providerless lifecycle probe passed 101 checks, including live turn persistence, raw Markdown archive, Off transitions, signal shutdown, and restart.

最终 Core 源码通过 16 项 Gateway RPC 回归和 1 项 Capability 投影测试。默认测试线程栈运行至 `shell_origin_cannot_be_replayed_or_rebound` 时溢出，设置 `RUST_MIN_STACK=33554432` 后全组通过。这组测试含原始记录归属授权和图谱部分写入回执的同键重放。 / The final Core source passed 16 Gateway RPC regressions and one Capability projection test. The default test thread stack overflowed in `shell_origin_cannot_be_replayed_or_rebound`. The full group passed with `RUST_MIN_STACK=33554432`, including raw-record ownership and same-key replay of a partial graph write receipt.

NSH 独立目标测试的 Web 构建停在 `zstd-sys`，macOS 测试宿主无法加载 `aleph/panel`。宿主层验证使用仓库支持的 Web 打包入口及实际 macOS Shell。 / NSH's standalone Web target test stopped while building `zstd-sys`, and its standalone macOS test host could not load `aleph/panel`. Host verification used the repository's Web packaging entry point and the actual macOS Shell.

## 复现 / Reproduction

运行 `nsh test interfaces/panel --jobs 2`、`nsh check interfaces/panel`、`node --test interfaces/panel/modules/nebulaViewport.test.mjs interfaces/panel/web/host.test.mjs`、`cargo test -p aleph-nsh-shell --features tsx-panel`。CPU 基准由下列命令运行。 / Run the Panel, viewport, host, and shell checks above. Run the CPU benchmark with the following commands.

```sh
node qa/memory/nebula_viewport_bench.mjs
rustc --edition=2021 -O qa/memory/nebula_layout_bench.rs -o /tmp/nebula-layout-bench
/tmp/nebula-layout-bench
RUST_MIN_STACK=33554432 cargo test --jobs 2 -p alephcore --lib gateway::server::connection::rpc::tests
RUST_MIN_STACK=33554432 cargo test --jobs 2 -p alephcore --lib nebula_publication_tracks_mounted_reads
```

从同一检出构建 `aleph-server` 和 `just panel-tsx-web`，在 macOS 运行以下命令。将 `normal` 换为 `dense` 或 `off`，并省略 `--nebula-conflict`，可重跑其他两套夹具。浏览器探针的依赖路径可用 `--node-modules` 指定。 / Build `aleph-server` and `just panel-tsx-web` from the same checkout. Use the command below on macOS. Replace `normal` with `dense` or `off` and omit `--nebula-conflict` to run the other fixtures. Supply browser dependencies with `--node-modules` if needed.

```sh
export ALEPH_BROWSER_LIVE_CHROME_PATH='/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'
python3 qa/nsh_s2_shell/run.py \
  --server target/debug/aleph-server --web 'interfaces/panel/out-web/Aleph Panel' \
  --web-only --nebula normal --nebula-conflict --memory-raw \
  --node-modules node_modules --out graphify-out/memory-normal
```

用 `git archive 673504549d2d49912beb8cf693c05491c3e692bc` 将对照源码解包到独立目录，在该目录运行 `scripts/nsh_web_package.sh`。运行密集性能对照时，两次都使用 `--web-only --nebula dense`，各自传入对应 Web 包并共用 `--server`。 / Extract the baseline with `git archive 673504549d2d49912beb8cf693c05491c3e692bc` into a separate directory and run its `scripts/nsh_web_package.sh`. For the dense performance comparison, run `--web-only --nebula dense` with each Web package and the same `--server`.

`report.json` 保存宿主、构建哈希和 IPC 结果，`web-report.json` 保存请求和绘制统计，同目录保留截图与网关日志。Web 性能对照和下述首轮原生采样共用 Core SHA256 `e6fae62b6cf5fb3e99a63e65e2db102c7e61fcd143b0cd6e690cbdd0c6bad339`。本地证据位于 `graphify-out/memory-exact-baseline-{normal,dense-graph}`、`graphify-out/memory-gesture-{normal,fixed,off,native}` 及 `graphify-out/memory-search-{baseline,candidate}`。 / `report.json` records hosts, build hashes, and IPC results. `web-report.json` records RPC and drawing metrics. Each run retains screenshots and Gateway logs. The Web performance comparison and initial native samples shared the Core binary identified here. The listed local directories retain those observations.

最终 Core SHA256 `e063737316f36270fdd98fb0f124a8687c4a7834e459338433da8a170a52165c` 通过普通、Off、密集 Web v1 及两次 macOS 原生入口的复验。三套夹具的 Desktop IPC 复验均通过权限公布、归属记录删除、同键重放、隐藏与缺失记录的等价拒绝及删除后读回为零。证据见 `graphify-out/memory-final-live-{normal,off,native}`。同一二进制的无模型生命周期探针通过 101/101 项，报告位于 `graphify-out/memory-final-lifecycle/*/results.json`。 / Final Core with the SHA256 shown here passed the normal, Off, and dense Web v1 reruns and two native macOS launches. All three Desktop IPC fixtures verified permission publication, owner deletion, same-key replay, indistinguishable denial for hidden and missing records, and zero results on readback. The listed live directories retain the evidence. The providerless lifecycle probe passed all 101 checks with the same binary and wrote its report in the listed lifecycle directory.

## 原生复现 / Native reproduction

构建 `just panel-tsx-bundle`、`cargo build -p aleph-nsh-shell --features tsx-panel` 后，编译窗口和文字探针，从实际菜单驱动应用。脚本在 `desktop-report.json` 与截图中保留结果。两次 500 节点邻域识别首轮分别用时 1,613 ms 和 1,460 ms，最终 Core 复验为 1,156 ms 和 1,133 ms，均包含窗口截图及 OCR。Shell SHA256 为 `f56ca73cd04964fc77e219421d7f6cef5ef6d2e5e149bb23b814d4058d06c4ee`。 / After bundling the Panel and building the shell, compile the window and text probes and drive the actual menu. The runner retains `desktop-report.json` and screenshots. The two 500-node neighborhood observations took 1,613 ms and 1,460 ms on the first run and 1,156 ms and 1,133 ms with final Core, including capture and OCR. The shell SHA256 is shown here.

```sh
xcrun swiftc qa/nsh_s2_shell/winlist.swift -o /tmp/aleph-winlist
xcrun swiftc qa/nsh_s3_chat/native-view.swift -o /tmp/aleph-native-view
python3 qa/nsh_s2_shell/run.py \
  --server target/debug/aleph-server --shell target/debug/aleph-nsh-shell \
  --web 'interfaces/panel/out-web/Aleph Panel' --winlist /tmp/aleph-winlist \
  --native-view /tmp/aleph-native-view --desktop-memory-menu --nebula dense \
  --memory-raw --node-modules node_modules --out graphify-out/memory-native
```

## 源码计数清单 / Source count manifest

排除空行、纯注释、测试及生成物。共享文件计入记忆专用的导入、入口、桥接及注册代码段。 / The count excludes blank lines, comment-only lines, tests, and generated files. Shared files include Memory-specific imports, entries, bridges, and registration blocks.

候选代码为 `2cc03dabb`，对照为 `673504549d`。箭头两边为各版本中所计入的行号。 / The candidate is `2cc03dabb` and the baseline is `673504549d`. The ranges on either side of each arrow identify the counted lines in the respective revision.

| 路径 / Path | 对照 / Baseline | 候选 / Candidate | 代码段 / Attribution |
|---|---:|---:|---|
| `interfaces/panel/modules/MemoryNebula.tsx` | 505 | 644 | 生产文件 / Production file |
| `interfaces/panel/modules/MemoryVault.tsx` | 193 | 429 | 生产文件 / Production file |
| `interfaces/panel/modules/MemoryExport.tsx` | 56 | 58 | 生产文件 / Production file |
| `interfaces/panel/modules/MemoryProvenance.tsx` | 88 | 88 | 生产文件 / Production file |
| `interfaces/panel/modules/MemoryWriteLedger.tsx` | 56 | 56 | 生产文件 / Production file |
| `interfaces/panel/modules/CuratedMemory.tsx` | 121 | 121 | 生产文件 / Production file |
| `interfaces/panel/modules/NebulaCanvas.tsx` | 149 | 217 | 生产文件 / Production file |
| `interfaces/panel/modules/nebulaViewport.ts` | 134 | 159 | 生产文件 / Production file |
| `interfaces/panel/shell/GatewayMemory.tsx` | 203 | 203 | 生产文件 / Production file |
| `interfaces/panel/shell/MemoryDiagnostics.tsx` | 758 | 758 | 生产文件 / Production file |
| `interfaces/panel/shell/memorySettings.ts` | 181 | 181 | 生产文件 / Production file |
| `shared/protocol/src/memory_graph.rs` | 146 | 146 | 生产文件 / Production file |
| `src/gateway/handlers/memory_curated.rs` | 174 | 174 | 生产文件 / Production file |
| `src/gateway/handlers/memory_scope.rs` | 14 | 14 | 生产文件 / Production file |
| `src/gateway/handlers/memory/runtime.rs` | 157 | 157 | 生产文件 / Production file |
| `src/gateway/handlers/memory_config.rs` | 282 | 282 | 生产文件 / Production file |
| `shared/ui_logic/src/nebula/fnv1a.rs` | 10 | 10 | 生产文件 / Production file |
| `shared/ui_logic/src/nebula/layout.rs` | 147 | 147 | 生产文件 / Production file |
| `shared/ui_logic/src/nebula/mod.rs` | 41 | 41 | 生产文件 / Production file |
| `shared/ui_logic/src/nebula/vec3.rs` | 48 | 48 | 生产文件 / Production file |
| `src/gateway/handlers/graph/manage.rs` | 226 | 226 | 生产文件 / Production file |
| `src/gateway/handlers/graph/mod.rs` | 43 | 43 | 生产文件 / Production file |
| `src/gateway/handlers/graph/mutate.rs` | 113 | 113 | 生产文件 / Production file |
| `src/gateway/handlers/graph/node_detail.rs` | 123 | 123 | 生产文件 / Production file |
| `src/gateway/handlers/graph/query.rs` | 208 | 208 | 生产文件 / Production file |
| `src/gateway/handlers/graph/search.rs` | 78 | 78 | 生产文件 / Production file |
| `interfaces/panel/shell/Shell.tsx` | 7 | 27 | 12,71-73,421,930-931 → 12-13,72-74,129,140,424,717-719,759-762,807-809,899-901,944-949 |
| `src/gateway/handlers/panel_capabilities.rs` | 17 | 22 | 1,62-77 → 1,62-82 |
| `src/gateway/handlers/mod.rs` | 18 | 19 | 1399-1411,1429-1434 → 1399-1411,1429-1435 |
| `src/gateway/server/connection/mod.rs` | 23 | 24 | 110,113-116,118-129,331-334,582-583 → 110,113-116,118-129,331-335,583-584 |
| `interfaces/panel/src/lib.rs` | 67 | 67 | 41,367,523,531,746-748,1119-1183 → 41,367,523,531,746-748,1119-1183 |
| `src/gateway/handlers/memory/mod.rs` | 616 | 616 | 1-325,355-524,562-766,820-1010 → 1-325,355-524,562-766,820-1010 |
| `src/gateway/server/connection/dispatch.rs` | 3 | 3 | 667-669 → 667-669 |
| `src/bin/aleph-server/commands/start/builder/handlers/memory.rs` | 138 | 138 | 1-50,57-74,81-155 → 1-50,57-74,81-155 |
| `src/bin/aleph-server/commands/start/builder/handlers/agents.rs` | 43 | 43 | 578-620 → 578-620 |
| `src/gateway/server/connection/rpc.rs` | 67 | 102 | 4,12,25,28-31,84,93,110,123-141,145,196-222,252-262 → 4-6,14,27,30-33,86,95,112,125-143,147,198-242,272-298 |
| **Total** | **5253** | **5785** | **110.13%** |
