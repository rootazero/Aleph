# Vault 邻域往返验证 / Vault neighborhood round-trip replay

基线为本地 `main` 的 `9e611e88c3f1bb8911d43d9583abd46e052734f4`，包含 `3160b13982`。候选版本在 `memory/vault-neighborhood-return`。两版使用同一 Gateway 二进制、NSH 0.8.0 (`9a8afff`)、Chromium `156.0.8078.129` 和 Playwright `1.58.2`，每次生成独立夹具。 / The baseline was the local main revision shown above and included `3160b13982`. Baseline and candidate used the same Gateway binary and toolchain with fresh fixture data for each run.

Gateway revision `d96db46de0d3e732ccf467dcc16bbf1e69227208` · SHA-256 `d00deae4d13536ddbd40acef873f8580f6a6ebe375813edfe08ddc4f979ed64f`。

## 同一旅程前后对照 / Paired journeys

| 视口和入口 / Viewport and entry | Core 精确地址 / Exact address `(agent_id, node_id)` | 旧版返回 / Baseline return | 新版返回 / Candidate return |
| --- | --- | --- | --- |
| 390 px 第二页 / Page 2 | `main__u-owner`, `reference/nebula-029` | `Browse notes` → `1–30 of 101`，焦点 / focus `BODY` | `Back to notes` → `31–60 of 101`，焦点回原行 / exact row focused |
| 390 px 已提交查询 / Submitted query `nebula-000` | `main__u-owner`, `reference/nebula-000` | 查询清空 / query cleared，`1–30 of 101`，焦点 / focus `BODY` | 保留查询 / query retained，`1–3 of 3 returned matches`，个人分区原行获焦 / personal row focused |
| 1100 px 已提交查询 / Submitted query `nebula-000` | `main`, `reference/nebula-000` | 查询清空 / query cleared，`1–30 of 101`，焦点 / focus `BODY` | 保留查询 / query retained，`1–3 of 3 returned matches`，组织分区原行获焦 / organization row focused |

每条旅程核对详情请求与返回地址、`memory.trace` 的分区与目标、以及 `graph.query.focus` 的请求和返回地址。两条同名同路径笔记分别返回个人分区的 `reference/nebula-001`（available）和组织分区的 `reference/organization-source`（unavailable）。旧版完成这三条精确读取，在返回断言失败。 / Each journey compared the detail request and response, the exact trace partition and target, and the neighborhood focus request and response. The personal and organization notes with the same name and path returned distinct sources and statuses. The baseline matched the addresses and failed the return assertions.

| 页面动作 / Page action | 旧版 RPC / Baseline | 新版 RPC / Candidate |
| --- | --- | --- |
| 打开列表并到达入口 / Open list and reach entry | 每条 3 / 3 per journey | 每条 3 / 3 per journey |
| 打开详情 / Open detail | 1 × `graph.node_detail` | 1 × `graph.node_detail` |
| 查看来源 / Show sources | 1 × `memory.trace` | 1 × `memory.trace` |
| 打开一跳邻域 / Open neighborhood | 1 × `graph.query` | 1 × `graph.query` |
| 返回第二页 / Return from page 2 | 1 × `memory.stats`, 1 × `memory.listFacts(offset=0)` | 1 × `memory.stats`, 1 × `memory.listFacts(offset=30)` |
| 返回已提交查询 / Return from submitted query | 1 × `memory.stats`, 1 × `memory.listFacts(offset=0)` | 1 × `memory.stats`, 1 × `graph.search(query=nebula-000)` |

正常往返的读取数持平。若授权结果使保存的有界页失效，沿用 Vault 现有分页纠正：NSH 删除夹具先请求 `offset=30`，再请求有效的 `offset=0`，并检查返回的结果。真实 Gateway 追加宽屏删除场景，确认 `graph.mutate_note` 只发一次，删除 `main__u-owner` 分区笔记，同名组织笔记仍在搜索结果中，焦点落到 `Refresh notes`。两版修订冲突回放均记录一次拒绝与三条成功写入。草稿中打开邻域的动作停用，发出零条写入。 / Normal round trips used the same number of reads. The NSH last-page deletion fixture observed the existing out-of-range recovery, with one read at the saved offset and one at the corrected offset. In the real Gateway deletion journey, a single confirmed exact-partition mutation removed the personal note, left its organization twin in the search results, and focused `Refresh notes`. Both conflict replays recorded one rejected attempt and three successful writes. The draft paused neighborhood navigation and sent zero writes.

独立审查补充了原版本与修订版的回放对照。800 px 视口中，图谱区域较窄时直接展开邻域，详情会让出画布。宽屏进入邻域后缩到 390 px，详情中的 `Back to notes` 返回 Vault，`Close note` 关闭详情。若返回时批量选择仍开启，焦点回到原行的选择按钮。 / The review replay pairs the initial candidate and the revised build. At 800 px with a constrained graph region, showing a neighborhood reveals the canvas. After opening a neighborhood wide and resizing to 390 px, `Back to notes` in the detail returns to Vault and `Close note` closes the detail. If batch selection remains active, focus returns to the original row's selection button.

## 验证范围 / Verification scope

| 门禁 / Gate | 结果 / Result |
| --- | --- |
| `nsh check interfaces/panel` | 通过 / Passed |
| `nsh test interfaces/panel --filter Vault` | 13/13，含分页、提交条件、草稿、来源或邻域读取拒绝及迟到回复 / Includes paging, submitted scope, draft, source or neighborhood read refusal, and late response |
| `nsh test interfaces/panel --filter Nebula` | 9/9 |
| `node --test interfaces/panel/web/host.test.mjs interfaces/panel/modules/nebulaViewport.test.mjs` | 67/67 |
| Debian Chromium + Gateway `normal --nebula-conflict` | 旧版 / baseline 0/3 连续往返 / round trips；新版 / candidate 3/3，另通过精确删除 / plus exact deletion |
| Debian Chromium + Gateway `dense` | 500 点、4,096 边，回放通过 / 500 nodes, 4,096 edges, replay passed |
| Debian Chromium + Gateway `off` | 回放通过，运行时停用时显示不可用 / Replay passed, with the unavailable state shown |
| `nsh test qa/nsh_s2_shell/native-galaxy/App.test.tsx --target windows` | 2/2，覆盖原生 Galaxy 快捷键、搜索焦点与隐藏后的清理 / Native Galaxy shortcuts, search focus, and cleanup on hide |

拒绝与身份切换的细粒度覆盖使用 NSH 模拟 RPC。真实 Gateway 往返在 Debian 的 Chromium 中执行。原生验证范围为 Windows Galaxy 夹具。`dense` 为渲染回归门禁，本轮未做配对性能基准。 / Read denial and identity transitions were covered by controlled NSH responses. The real Gateway round trips ran in Chromium on Debian, and native verification covered the Windows Galaxy fixture. The dense replay was a render regression gate. This change was not measured with a paired performance benchmark.

## 复跑与证据 / Reproduction and evidence

以各版本源码执行 `bash scripts/nsh_web_package.sh`。复跑旧版时，将新版 `qa/nsh_s2_shell/web-panel.cjs` 用作测试驱动，`BASE_WEB` 仍指向旧版打包。`NEXT_WEB` 指向新版打包。两个路径都应包含 `index.html`。每次使用新的输出目录。 / Run `bash scripts/nsh_web_package.sh` on each version. Use the candidate test driver for both runs, while keeping each web package tied to its own source. Each package directory contains `index.html`. Use a fresh output directory per run.

```bash
export ALEPH_BROWSER_LIVE_CHROME_PATH=/usr/bin/chromium
export AR_wasm32_unknown_unknown=/usr/bin/llvm-ar-19
common=(--server "$GATEWAY" --node-modules "$NODE_MODULES" --web-only --nebula-only)
python3 qa/nsh_s2_shell/run.py "${common[@]}" --web "$BASE_WEB" --out "$OUT/base-normal" --nebula normal --nebula-conflict
python3 qa/nsh_s2_shell/run.py "${common[@]}" --web "$NEXT_WEB" --out "$OUT/next-normal" --nebula normal --nebula-conflict
python3 qa/nsh_s2_shell/run.py "${common[@]}" --web "$NEXT_WEB" --out "$OUT/next-dense" --nebula dense
python3 qa/nsh_s2_shell/run.py "${common[@]}" --web "$NEXT_WEB" --out "$OUT/next-off" --nebula off
```

工作树内 `.superpowers/vault-neighborhood-return/` 保存 `baseline-normal-receipt/`、`review-red-3/`、`reviewed-normal/`、`reviewed-dense/` 和 `reviewed-off/`，包括 `web-report.json`、`web-assets.json`、`gateway.log`、`web.log` 与截图。`web-vault-journey-*-returned.png` 展示每一条返回路径，`feature-sources.sha256` 固定用于构建和回放的源码。报告 `memory_vault_neighborhood_return` 步骤记录精确地址、焦点和每个动作的请求。 / The worktree contains the paired raw reports, package hashes, logs and screenshots under the directory above. The `memory_vault_neighborhood_return` steps contain the per-action wire requests, exact address, and focus for each journey.
