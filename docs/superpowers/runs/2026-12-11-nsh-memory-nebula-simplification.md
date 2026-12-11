# NSH 记忆星云实测 / NSH Memory Nebula verification

## 固定输入 / Pinned inputs

- 基线 Panel `598700fb11fb9580bdeb2bdc71189e67ec917530`。新版由同一检出加本次差异打包。基线和新版都用 NSH 0.8.0 (`9a8afff`)，在 Debian 13 上使用同一 Gateway `d96db46de0d3e732ccf467dcc16bbf1e69227208` 与 Chromium `156.0.8078.129`。Gateway SHA-256 为 `d00deae4d13536ddbd40acef873f8580f6a6ebe375813edfe08ddc4f979ed64f`。 / Both Panel packages used NSH 0.8.0 with the same real Gateway and Chromium on Debian 13.
- 按文件路径排序，逐文件运行 `sha256sum`，再对清单求 SHA-256。基线 Web 包为 `d060e2cc9054f29ddd193cf6c35710d2ac22ed4df2b8ceef89cfc35ef3048b72`，新版为 `4895e7555022592ec2e79a050f5f52cd87a047e22ca8f0e6b2160146d8d57bc7`。 / These are the Web package digests for the path-sorted SHA-256 manifests.

## 真实 Gateway 回放 / Real Gateway replay

| 场景 / Scenario | 基线 / Baseline | 新版 / Candidate | 覆盖 / Coverage |
| --- | --- | --- | --- |
| `normal`, `--nebula-conflict` | 5/5 | 5/5 | 3D 旋转、平移、缩放、触摸取消与捏合、拾取、精确搜索、详情宽度、修订冲突重试、编辑、改名与删除 / Orbit, pan, zoom, touch cancellation and pinch, picking, exact search, detail widths, conflict retry, edit, rename and delete |
| `dense`, paired and hover samples | 5/5 | 5/5 | 100 点总览、500 点一跳邻域、缩放及悬停 / 100-note overview, 500-note one-hop neighborhood, zoom and hover |
| `off` | 5/5 | 5/5 | 入口可挂载，图查询明确返回 `memory_unavailable` / The surface mounts and the query returns `memory_unavailable` |

两版均先完成真实 Gateway 配对，再通过 `--nebula-only` 跑星云场景。旧版宽范围回放在进入星云前等待 `More: Sessions` 超时。/ Both packages pair with the real Gateway before the focused Nebula scenario. The original broad replay timed out waiting for `More: Sessions` before reaching Nebula.

稠密夹具两版的总览均返回 100 点、1,344 边、146,821 字节，邻域均返回 500 点、4,096 边、484,348 字节。下表的 Canvas 绘图耗时是 `clearRect` 到最终 `restore` 的间隔。浏览器帧包含事件调度和同步等待。表中各分位数取五组交替顺序的配对运行中位数，每轮每组有 24–25 次画布绘制。 / Both dense runs returned identical graph sizes and framed byte counts. Canvas replay measures from `clearRect` to the final `restore`. Browser intervals include scheduling and vsync. Each row reports medians of per-run percentiles across five alternating pairs, with 24–25 Canvas draws per run.

| 稠密图场景 / Dense scenario | 每帧 `stroke()` p50 / Calls per draw | Canvas p50 / p95 (ms) | 浏览器帧 p50 / p95 / Browser interval (ms) |
| --- | ---: | ---: | ---: |
| 100 点缩放 / Overview zoom | 320 → 1 | 1.1 / 2.3 → 0.5 / 0.8 | 16.7 / 50.1 → 16.7 / 50.1 |
| 100 点悬停 / Overview hover | 320 → 1 | 1.4 / 2.3 → 0.5 / 1.0 | 16.7 / 50.1 → 16.7 / 50.1 |
| 500 点缩放 / Neighborhood zoom | 320 → 2 | 1.9 / 2.3 → 1.5 / 1.7 | 16.7 / 50.0 → 16.7 / 50.1 |
| 500 点悬停 / Neighborhood hover | 320 → 2 | 2.0 / 2.2 → 1.5 / 1.7 | 16.7 / 66.7 → 16.7 / 50.1 |

| 普通图动效窗口 / Motion interval | 基线重绘 / 坐标组 / Baseline draws / center sets | 新版重绘 / 坐标组 / Candidate draws / center sets |
| --- | ---: | ---: |
| 活动 1.2 s / Active | 9 / 9 | 4 / 1 |
| 恢复 0.8 s / Resumed | 6 / 6 | 3 / 1 |
| 拖拽、模拟隐藏、减少动态效果、卸载后 / Dragging, simulated hidden, reduced motion, and unmounted | 0 / 0 each | 0 / 0 each |

普通图两版在五轮中均为自动输入 0 次和手动提交 1 次 `graph.search`。调密度触发 0 次额外 `graph.query`，停用场景只发 1 次 `graph.query`。普通图 `readyMs` p50 为 7,199 → 7,156 ms。这个测量含约 6 秒动效检查和侧栏操作。 / In all five runs, typing generated zero `graph.search` requests and submitting generated one. Density changes generated zero additional `graph.query` requests, and the disabled scenario issued one. The normal-route `readyMs` median was 7,199 → 7,156 ms, including roughly six seconds of scripted motion checks and sidebar actions.

## CPU 微基准 / CPU microbenchmarks

Windows x64、Intel Core i5-10400T、Node `26.13.1`、Rust `1.99.1`。表中各分位数为五个独立配对运行的中位数。布局使用发布优化、24 次预热、100 次采样，每次从种子执行 8 步。视口使用 1000×640、320 条边预算、200 帧预热和 100 组 24 帧；两版每组的可见点和裁剪边总数均相等。 / Each percentile is the median of five paired runs. Rust uses optimized builds, 24 warm-ups and 100 samples of eight seeded steps. The viewport uses 200 warm-up frames and 100 samples of 24 frames. Visible-node and clipped-edge totals matched for each viewport fixture.

| 测量 / Measurement | 点 / Notes | 基线 p50 / p95 (ms) | 新版 p50 / p95 (ms) | p50 基线 ÷ 新版 / Baseline ÷ candidate |
| --- | ---: | ---: | ---: | ---: |
| Rust 布局 / Layout | 100 | 0.3403 / 0.4343 | 0.3088 / 0.4473 | 1.10× |
| Rust 布局 / Layout | 500 | 7.1654 / 9.8038 | 6.2264 / 8.5435 | 1.15× |
| 相机交互的投影、预算与裁剪 / Interactive projection, budgeting and clipping | 100 | 0.04963 / 0.07204 | 0.04940 / 0.07183 | 1.00× |
| 相机交互的投影、预算与裁剪 / Interactive projection, budgeting and clipping | 500 | 0.07599 / 0.10821 | 0.07596 / 0.11471 | 1.00× |
| 固定相机几何 / Stationary geometry | 100 | 0.042454 / 0.095475 | 0.000708 / 0.001742 | 59.9× |
| 固定相机几何 / Stationary geometry | 500 | 0.065025 / 0.099142 | 0.000600 / 0.000904 | 108.4× |

固定相机比较的是旧版每次微光重绘时的漂移与曲线重建和新版的几何缓存命中。每个样本批量计时 24 帧，所以单帧亚微秒值是批内均值。新版 500 点交互视口 CPU p95 在这组样本中升高。配对浏览器整帧 p50 均为 16.7 ms。Rust 夹具另外逐位比较了八步后的 1,800 个 `f32` 坐标分量，两版全部相等。 / Stationary timings compare the old ambient drift and curve rebuild with cache hits for the new frame. Sub-microsecond values are per-frame averages of 24 calls. The sampled interactive CPU p95 rose at 500 nodes. Paired browser frame medians were all 16.7 ms. All 1,800 layout coordinate components matched bit-for-bit after eight steps.

## 规模与回归 / Size and regression coverage

| 范围 / Scope | 基线物理行 / Baseline lines | 新版物理行 / Candidate lines | 变化 / Change |
| --- | ---: | ---: | ---: |
| `NebulaCanvas.tsx` + `nebulaViewport.ts` | 690 | 626 | −64 (−9.28%) |
| 星云模块、Canvas、视口、四个 Rust 星云文件及 `NebulaModel` 区段 / End-to-end implementation footprint | 2,097 | 2,027 | −70 (−3.34%) |

同一边界计物理行，包含四个 Rust 文件原位单测。独立 Panel、视口和回放代码另计，`App.test.tsx` +22，`nebulaViewport.test.mjs` −30，Web 回放 +20，视口基准 +45。 / Both counts use the same file and section boundaries. The Rust files include inline tests. Panel specs, viewport specs, replay and benchmark changes are listed separately.

文档物理行增量为 `FEATURE_LOCATOR.md` +5、`MEMORY_SYSTEM.md` 0、QA README +2，设计与实施计划分别 +43、+40。 / The locator adds five physical lines, the memory reference has zero net change, and the QA README adds two. The design and plan add 43 and 40 lines respectively.

- `nsh check interfaces/panel` 通过。`nsh test interfaces/panel --filter Nebula` 从基线 8/8 到新版 9/9。新增回归在旧版以残留的 `Retry graph` 失败。 / NSH type checking passed, and the new test reproduced the stale neighborhood retry on the baseline.
- Windows 原生 Galaxy 夹具 2/2，Panel Memory 设置 7/7，Node Web 宿主与视口 67/67，Rust 布局 8/8，Rust Panel 星云桥接与挂载 2/2。视口测试固定了静置缓存命中、按样式描边、相似边与被裁剪的目标端。CI 的现有 Panel 作业运行视口测试。 / The Windows fixture, Panel Memory settings, Node tests, Rust layout tests, and Rust Panel bridge and mount tests passed. The existing Panel CI job now runs the viewport tests.
- 最终 Graphify 对 Nebula 连线范围完成本地 AST 刷新，得到 752 节点、1,611 边和 31 个社区。查询命中 `createViewportFrame()`、`NebulaModel`、`ForceLayout` 与 Gateway 图查询。全仓扫描完成 AST 提取后停在后续解析阶段，终止前未生成全仓 `graph.json`。 / The final Nebula-scoped AST graph indexed the frame, Rust scene and layout, and the Gateway graph query path. The full-tree run finished AST extraction and was stopped during subsequent resolution before writing a full-tree `graph.json`.

## 复跑 / Reproduce

同一主机和工具链分别从基线与新版运行 `bash scripts/nsh_web_package.sh`。`BASE_WEB` 与 `NEXT_WEB` 指向两个包内含 `index.html` 的目录。`GATEWAY` 指向同一个 Gateway，`NODE_MODULES` 指向含 Playwright 的目录，`OUT` 每次使用新路径。 / Build both packages with the same NSH toolchain, point the environment variables at those packages and the shared Gateway, and use fresh output directories.

```bash
export ALEPH_BROWSER_LIVE_CHROME_PATH=/usr/bin/chromium
for revision in base next; do
  package="$BASE_WEB"
  if [[ $revision == next ]]; then package="$NEXT_WEB"; fi
  common=(--server "$GATEWAY" --web "$package" --node-modules "$NODE_MODULES" --web-only --nebula-only)
  ALEPH_NEBULA_MOTION_SAMPLE=1 python3 qa/nsh_s2_shell/run.py "${common[@]}" \
    --out "$OUT/$revision-normal" --nebula normal --nebula-conflict
  ALEPH_NEBULA_PAIRED_SAMPLE=1 ALEPH_NEBULA_HOVER_SAMPLE=1 python3 qa/nsh_s2_shell/run.py "${common[@]}" \
    --out "$OUT/$revision-dense" --nebula dense
  python3 qa/nsh_s2_shell/run.py "${common[@]}" --out "$OUT/$revision-off" --nebula off
done
```

```bash
nsh check interfaces/panel
nsh test interfaces/panel --filter Nebula
nsh test qa/nsh_s2_shell/native-galaxy/App.test.tsx --target windows
node --test interfaces/panel/web/host.test.mjs interfaces/panel/modules/nebulaViewport.test.mjs
node qa/memory/nebula_viewport_bench.mjs --baseline 598700fb11fb9580bdeb2bdc71189e67ec917530 --ambient-drift-baseline
cargo test --locked -p aleph-panel-ui --lib nebula
rustc --edition=2021 --test qa/memory/nebula_layout_bench.rs -o /tmp/nebula-layout-tests
/tmp/nebula-layout-tests
# Compile and run once per revision, alternating revision order across repetitions.
rustc --edition=2021 -O qa/memory/nebula_layout_bench.rs -o /tmp/nebula-layout-bench
/tmp/nebula-layout-bench
```

本次 worktree 保存未跟踪回执于 `.superpowers/nebula-baseline/`，包括 `bench-final.log`、`bench-repetitions.log`、`panel-final.log`、`native-candidate-config.log`、`panel-memory-settings.log`、`rust-panel-nebula.log`、`final-fast.log`、`replay-final.log`、`replay-repetitions.log`、30 份 `replay-*/web-report.json`、首轮两版截图和 `graphify-final-python.log`。 / The worktree keeps the raw benchmark, test, packaging, replay, and graph logs in the local evidence directory. [QA 夹具 / QA fixtures](../../../qa/nsh_s2_shell/README.md#memory-nebula-fixtures--记忆星云夹具)
