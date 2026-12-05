# NSH Skills 设置验收 / NSH Skills settings verification

## 环境与对照 / Environment and comparison

历史视觉与功能参考为 `4cc118298`，性能基线为上一版原生 Panel `f9e7984976c114cfb9fa0237aa110bc690a049f4`。机器为 Apple M3 Max（arm64），系统为 macOS 27.2.1，NSH 0.8.0 (`9a8afff`)。每次从一个新的本地 Gateway 数据目录启动，由已构建的 Skills 提供者读取一条合成技能。测量使用两版相同的技能内容，数据目录和 Vault 均为临时夹具。

The historical visual and functional reference is `4cc118298`. The performance baseline is the preceding native Panel at `f9e7984976c114cfb9fa0237aa110bc690a049f4`. The machine is an arm64 Apple M3 Max running macOS 27.2.1 and NSH 0.8.0 (`9a8afff`). Each run starts a local Gateway with a fresh profile and a built Skills provider that reads one synthetic skill. Both variants use the same benchmark skill, and the profile and Vault are disposable.

## 构建与运行 / Build and run

在基线和候选的独立检出中分别构建，环境使用仓库锁定依赖。Web bundle 使用与 Cargo 锁文件匹配的 `wasm-bindgen` CLI。

Build from separate baseline and candidate checkouts using the locked dependencies. The Web bundle uses the `wasm-bindgen` CLI version from the Cargo lockfile.

```sh
just panel-tsx-bundle panel-tsx-web
cargo build --locked -p alephcore -p aleph-skills-provider -p aleph-nsh-shell \
  --features aleph-nsh-shell/tsx-panel --bin aleph-server --bin aleph-skills-provider --bin aleph-nsh-shell
swiftc -O -o /tmp/aleph-skills-ax qa/nsh_s2_shell/session_restart_ax.swift
swiftc -O -o /tmp/aleph-skills-winlist qa/nsh_s2_shell/winlist.swift
```

从候选检出运行 [原生脚本 / native driver](../../../qa/nsh_prefs/skill_settings.py)。`SKILLS_BUILD` 指向本次测量所用检出的 `target/debug`。原生外观、凭据与直接 IPC 验收使用 `--appearance`。可比测量使用 `--count-rpc --samples 9`，并在基线侧加 `--baseline`。每次使用新的输出目录。

Run the native driver from the candidate checkout and set `SKILLS_BUILD` to `target/debug` for the checkout under measurement. Use `--appearance` to verify native appearance and credentials over direct IPC. For matched measurements, use `--count-rpc --samples 9`, adding `--baseline` for the baseline. Use a fresh output directory for each run.

```sh
python3 qa/nsh_prefs/skill_settings.py \
  --server "$SKILLS_BUILD/aleph-server" --skills-provider "$SKILLS_BUILD/aleph-skills-provider" \
  --shell "$SKILLS_BUILD/aleph-nsh-shell" --source-sha "$SKILLS_SOURCE_SHA" \
  --ax /tmp/aleph-skills-ax --winlist /tmp/aleph-skills-winlist \
  --appearance --warmup 1 --samples 2 --out "$SKILLS_NATIVE_RECEIPT"
```

使用 [Web QA](../../../qa/nsh_s2_shell/run.py) 验证真实 Gateway 与 Chromium。`SKILLS_WEB` 指向候选检出的 `interfaces/panel/out-web/Aleph Panel`，`SKILLS_NODE_MODULES` 指向安装了 Playwright 的 `node_modules`。`--web-source-sha` 会把构建源码提交及全包文件摘要保存到 `web-assets.json`，构建时若含未提交源码则附加 `--web-source-dirty`。现有入口可通过 `--preview-bookmarks --viewport-width 390` 或 `1100` 检查旧书签。

Use Web QA with the real Gateway and Chromium. Point `SKILLS_WEB` to the candidate's `interfaces/panel/out-web/Aleph Panel` and `SKILLS_NODE_MODULES` to the Playwright installation. With `--web-source-sha`, the driver writes the build source commit and per-file digests to `web-assets.json`. Include `--web-source-dirty` if the build contained uncommitted source changes. Add `--preview-bookmarks --viewport-width 390` or `1100` to check legacy bookmarks.

```sh
python3 qa/nsh_s2_shell/run.py --server "$SKILLS_BUILD/aleph-server" \
  --skills-provider "$SKILLS_BUILD/aleph-skills-provider" --web "$SKILLS_WEB" \
  --web-source-sha "$SKILLS_SOURCE_SHA" \
  --node-modules "$SKILLS_NODE_MODULES" --web-only --skill-settings --out "$SKILLS_WEB_RECEIPT"
```

## Core 与目录失效 / Core and catalog invalidation

在实际 Desktop IPC 上复现了修订冲突与目录失效。休眠 provider 在 `skills.status` 后保持 `Cold`。显式 `skills.refresh` 启动 provider；作用域更新后的 `skills.status` 从已就绪进程取得新目录。启停写入成功后 Core 拒绝旧修订。故障注入令 provider 返回不完整目录，四次重读均报告不可用，目录修订保持在 `2`。移除注入后恢复至 `3`，全程只启动一次 provider。

Direct Desktop IPC reproduced revision conflicts and catalog invalidation. `skills.status` left the dormant provider `Cold`. Explicit `skills.refresh` started it. A status read after the scope write obtained a fresh catalog from the ready process. Core rejected the previous activation revision after a successful write. An injected incomplete observation yielded four unavailable replies at revision `2`. Removing the fault recovered revision `3` after a single provider launch. [Provider regression / Provider 回归](../../../src/skill/provider/tests.rs)

## 验收覆盖 / Acceptance coverage

面板与 Core 的验收来自产品提交 `b0c3ab6b6d2a6cdf328cea06381f264683d70cd5`。原生与 Web 使用同一个 Core 和提供者构建。原生 Shell 通过直接 Desktop IPC 完成功能验收，计数轮次才使用同一用户下的透传 Socket，只统计 RPC 方法名。Web 使用 Gateway 的 HTTPS/WSS 入口。

Product checks used commit `b0c3ab6b6d2a6cdf328cea06381f264683d70cd5`. Native and Web used the same Core and provider build. Native functional acceptance used direct Desktop IPC. Only the counting runs used a same-user pass-through socket, which kept RPC method counts. Web used the Gateway HTTPS/WSS endpoint.

| 检查 / Check | 观察结果 / Observed result |
|---|---|
| NSH 类型检查与套件 / Type check and suite | 290 项通过。覆盖四种筛选及计数、来源顺序、两种语言、缺失项、凭据写入、依赖失败、删除确认与保护、回执、旧协议回退、替换连接和目录事件。 / 290 passed, covering filters and counts, source ordering, both locales, missing requirements, credential save, dependency failure, removal confirmation and protection, receipts, legacy fallback, replacement connections and catalog events. |
| 原生 UI 与真实 IPC / Native UI and real IPC | 冷打开保持休眠，手动刷新可见技能。启停生成新修订，旧修订被拒绝。重开窗口及 TOML 确认已禁用与独立作用域。原生遮蔽输入写入一次性夹具密钥，AX 输出与目录回读均未出现明文。 / Cold entry stayed dormant, manual refresh showed the skill, and an activation write advanced the revision. Reopening and the TOML both confirmed disabled activation with standalone scope. A masked native field saved a disposable credential that remained absent from accessibility and catalog readback. |
| 原生主题与导航 / Native theme and navigation | 系统、浅色、深色、玻璃四种主题，英语与中文，大字体，460 × 760 窗口返回设置概览。 / System, light, dark and glass, both locales, large type, and return to the settings overview from a 460 × 760 window. |
| Web / Web | 普通窄栏导航和旧书签 390、1100 px 三种场景均通过。三种场景均校验带修订的启停请求、作用域回执和 Core TOML。 / Passed narrow navigation and legacy bookmarks at 390 and 1100 px. All three checked the revisioned activation request, scope receipt and persisted Core TOML. |

证据在工作树 `graphify-out/` 下，`qa-final-native-v5/skills.json` 和 `desktop-*.png` 记录原生验收。`qa-final-web-v4-{narrow,legacy-narrow,legacy-wide}/` 分别保存 `web-report.json`、截图及 `web-assets.json`。三轮使用的构建包包含 109 个文件，逐一核对一致，清单记录以上源码提交及干净的构建源，清单 SHA-256 为 `b169b78d71cba8f85356e9ba2e3a49dafe638dbb93ca6894060e07f9e002cca3`。Core 故障注入结果位于 `skills-incomplete-green.log`。

Evidence is under `graphify-out/` in the worktree. `qa-final-native-v5/skills.json` and `desktop-*.png` record native acceptance. Each `qa-final-web-v4-{narrow,legacy-narrow,legacy-wide}/` directory contains `web-report.json`, screenshots, and `web-assets.json`. All 109 package files matched across the three runs. The manifest records the product commit above and a clean build source. Its SHA-256 is `b169b78d71cba8f85356e9ba2e3a49dafe638dbb93ca6894060e07f9e002cca3`. See `skills-incomplete-green.log` for Core fault injection.

验收在 macOS 完成。Linux 专用的 Rust 提供者测试未在本机执行，同一目录失效与恢复路径已在 macOS 的真实 Gateway 中注入故障验证。真实链路使用本地合成技能，安装、移除和依赖操作的边界由 headless 夹具验证。

Acceptance ran on macOS. The Linux-only Rust provider test was outside this run. The macOS Gateway fault injection exercised the catalog invalidation and recovery path. Real transport runs used a local synthetic skill, with install, removal and dependency boundaries covered by headless fixtures.

## 基线与候选实测 / Matched measurements

基线、候选、基线、候选交替运行。目录进入和首行出现各采 2 次冷启动。每轮在提供者就绪后交替保存 `standalone` 和 `tool`，预热 2 次并记录 9 次，每版共 18 个样本。作用域以原生 AX 按下按钮至目标作用域标签可见为止，计数窗口的额外等待、截屏和重开窗口均在计时之外。P95 使用最邻近秩，冷启动样本的 P95 等于最大值。原始记录见 `graphify-out/qa-skills-matched-{baseline,candidate}-{a,b}/skills.json`。

Runs alternated baseline, candidate, baseline, candidate. Directory entry and first visible row each have two cold samples per variant. After provider readiness, each round alternated `standalone` and `tool` with two warmups and nine recorded scope saves, for 18 samples per variant. Scope timing starts at the native accessibility press and ends when the target scope label is visible. Counter settling, screenshots and window reopening are outside the measurement. P95 uses nearest rank and equals the maximum for the cold samples. Raw receipts are in `graphify-out/qa-skills-matched-{baseline,candidate}-{a,b}/skills.json`.

| 观测 / Measurement | 样本数每版 / n per variant | 基线中位 / P95 / min–max, ms | 候选中位 / P95 / min–max, ms | RPC 每次 / RPCs per operation |
|---|---:|---:|---:|---|
| 冷开页至任一目录状态 / Cold entry to any catalog state | 2 | 352.18 / 352.72 / 351.64–352.72 | 212.18 / 212.99 / 211.37–212.99 | 3 → 1 |
| 冷开页至首条技能可见 / Cold entry to first visible skill | 2 | 407.70 / 409.91 / 405.48–409.91 | 452.29 / 458.56 / 446.03–458.56 | 3 → 3 |
| 保存作用域至新值可见 / Scope save to visible value | 18 | 196.63 / 209.41 / 185.09–209.41 | 197.81 / 216.73 / 190.70–216.73 | 3 → 3 |

候选冷开页只发 `skills.status`，首次显示目录状态的中位耗时减少约 40%。若要看到首条技能，候选需点击刷新，两版都执行 `skills.status`、`skills.refresh` 和 `capabilities.settings.list`，候选中位耗时增加约 11%。每次作用域保存两版都执行 `skills.update` 和 `skills.status`。基线额外执行 `skills.refresh`，候选收到目录事件后额外读取一次 `capabilities.settings.list`。保存耗时在此夹具下接近，支持启停修订、密钥与完整筛选的候选功能单独验收。100 倍提速未达到。

Candidate cold entry uses only `skills.status`, with a roughly 40% lower median to the first catalog state. Seeing the first row requires an explicit refresh in the candidate. Both issue `skills.status`, `skills.refresh` and `capabilities.settings.list`, and the candidate median is roughly 11% higher. Scope saves use `skills.update` and `skills.status` in both versions. The baseline additionally sends `skills.refresh`. The candidate re-lists `capabilities.settings` after the catalog event. Save times were close in this fixture. Revisioned activation, credentials and restored filters have separate functional checks. The measured flows did not reach 100× acceleration.

| 体积 / Size | 基线 / Baseline | 候选 / Candidate |
|---|---:|---:|
| 修改的 Panel 生产文件物理行数 / Physical lines in affected Panel production files | 756 | 1,178 |
| 修改的 Rust 生产文件物理行数 / Physical lines in affected Rust production files | 4,372 | 4,406 |
| Web 包全部文件字节 / Web package bytes across all files | 21,744,473 | 21,770,556 |
| Web 包 `.js` 文件字节 / Web package `.js` file bytes | 1,155,813 | 1,171,869 |

行数取两版相同的生产文件路径集合，含空行和注释，缺失路径计为零，排除测试和文档。修改路径总计 5,128 → 5,584 行，未达到减半目标。Web 文件体积来自两个构建目录的文件字节总和。本次测量只有一个技能，冷启动样本较少，作用域耗时包含 AX 与界面渲染。结果适用于此环境和夹具。

Physical lines use the same affected production paths for both versions, including blank lines and comments, counting missing paths as zero and excluding tests and docs. The total changed from 5,128 to 5,584 lines, short of the 50% reduction goal. Web sizes sum the files in each build directory. The fixture contains one skill and has few cold samples. Scope timing includes accessibility and UI rendering. The results describe this host and fixture.
