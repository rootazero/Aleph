# Design 模式反馈链路验证 / Design Mode feedback-loop verification

基线为 `111621e178fb9a337a76b14d85a045c7d763e8db`，候选位于 `refactor/design-mode`。本轮接通现有桌面平台的预览、草稿反馈和离线交付。受管启动仍采用当前 Sandbox Provider 平台能力表。 / The baseline is `111621e178fb9a337a76b14d85a045c7d763e8db` and the candidate is on `refactor/design-mode`. This round connects preview, draft feedback, and offline delivery on the existing desktop platforms. Managed launch follows the current Sandbox Provider capability table. [设计 / Design](../specs/2026-12-10-design-mode-feedback-loop-design.md) · [计划 / Plan](../plans/2026-12-10-design-mode-feedback-loop.md)

## 对照项目 / Reference projects

| 项目 / Project | 比较点与 Aleph 落点 / Observed pattern and Aleph application |
| --- | --- |
| Orca `31eff247fa0717f8f86cafa87a225897c509b366` | 定位、边界和像素来自同一对象。Aleph 保留冻结图与点击位置的绑定，合并截图两侧的读取。 / Locator, bounds, and pixels describe one object. Aleph preserves the frozen-frame binding and combines each side’s reads. |
| Cowart `38bdafeff47374ddbc11b12bddbc4f1f4cf14587` | 持久画布版本与临时选区分开。Aleph 复用 Canvas 修订冲突和会话中的草稿标识。 / Durable canvas revisions and temporary selections have distinct lifetimes. Aleph reuses Canvas revision checks and draft identity. |
| Open Design `556ccc524a803e5d914883d888ee7e15c46b42ce` | 最终成品经过校验再发布。Aleph 通过已有发布工具验证流程图，保持同一个产物目录。 / Validate the final deliverable before publication. Aleph validates flowcharts through its existing publish tool and artifact catalog. |
| Open Lovable `806b8072f28afea11fa2b028cac1449eff74c511` | 更新后刷新同一预览。Aleph 用会话与资源 ID 重新查验授权，再恢复 viewer。 / Refresh the same preview after edits. Aleph rechecks authorization by conversation and resource ID before recovering a viewer. |
| Archify `11b0d6031853bdae89eed57e7979aabbf0034097` | 交付字节与独立浏览器检查绑定。Aleph 用同一个产物的 SHA-256 串起发布、下载和离线渲染。 / Bind the delivered bytes to an independent browser check. Aleph uses one artifact’s SHA-256 across publication, download, and offline rendering. |

## Chromium 实测 / Chromium measurements

Linux，Chromium `158.0.8127.18`，Rust/Cargo `1.99.1`，Provider release。基线和候选各用新 Chromium 进程和同一已加载的回环页面，交替运行。每轮排除一对预热，测量从冻结到首次成功点选。计时覆盖本地 CDP 中继往返及截图后处理，浏览器启动在计时区间之前。固定组使用 `taskset -c 6-11`。p95 用最近秩。 / Linux, Chromium `158.0.8127.18`, Rust/Cargo `1.99.1`, and Provider release builds. Alternating baseline and candidate process instances loaded the same loopback page before timing. Each run excluded one warmup pair and measured from freeze through the first successful selection. Timing includes local CDP relay round trips and image processing. The fixed runs used `taskset -c 6-11`. The table uses nearest-rank p95.

| 批次 / Run | 对数 / Pairs | 冻结中位数 / Freeze median | 点选中位数 / Pick median | 合计中位数 / Total median | 合计 p95 / Total p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 默认调度 / Default scheduling | 9 | 174.68 → 181.31 ms | 63.56 → 64.00 ms | 228.97 → 245.31 ms | 364.43 → 417.72 ms |
| 固定 CPU 1 / Fixed CPU 1 | 19 | 164.92 → 160.62 ms | 68.92 → 50.84 ms | 225.58 → 202.97 ms | 343.04 → 402.63 ms |
| 固定 CPU 2 / Fixed CPU 2 | 13 | 147.05 → 148.21 ms | 69.65 → 49.81 ms | 199.89 → 189.22 ms | 301.58 → 241.33 ms |

| 测量项 / Measurement | 9 对 / 9 pairs | 19 对 / 19 pairs | 13 对 / 13 pairs |
| --- | ---: | ---: | ---: |
| 非截图 CDP 往返合计中位数 / Non-screenshot CDP round-trip sum median | 122.75 → 105.10 ms | 114.32 → 97.36 ms | 105.23 → 93.89 ms |
| 两次截图往返合计中位数 / Two screenshot round trips, sum median | 82.50 → 103.25 ms | 97.03 → 82.45 ms | 94.48 → 76.76 ms |
| JPEG 编码加裁剪合计中位数 / JPEG encoding and crop, sum median | 19.52 → 20.44 ms | 19.47 → 19.78 ms | 17.83 → 18.17 ms |
| 候选点选更快 / Candidate pick faster | 4 / 9 | 19 / 19 | 11 / 13 |

41 对计时样本的 CDP 请求均从 15 降至 9，截图均为 2 次。视口为 `785×457`，裁剪 JPEG 均为 2,336 字节，SHA-256 为 `0dc73c6f2902760b5eb1963cffd86fb5242bdafd6d7fdf903ba9f092c4ed2806`。测试还检查纯绘制变化、元素移位、滚动、缩放和导航后旧帧拒绝。缩放会异步触发 resize 修订，夹具先断言旧帧失效，再等待两次动画帧后冻结新画面。 / All 41 measured pairs used 15 → 9 CDP calls with two screenshots each. The `785×457` viewport produced the same 2,336-byte crop with the SHA-256 above. The test also rejects stale frames after paint-only changes, element movement, scroll, zoom, and navigation. Zoom dispatches its resize revision asynchronously. The fixture checks that the old frame is stale, then waits for two animation frames before freezing a fresh one. [Provider implementation and fixture](../../../crates/aleph-browser-provider/src/browser/live/selection.rs)

固定 CPU 两轮的点选中位数各下降约 26% 和 28%。默认调度下的点选中位数接近持平，冻结加点选的合计时延随批次浮动。截图往返是其中一项主要成本，两次像素读取仍服务于冻结画面和拒绝陈旧内容。实测范围为一个本地页面和一种浏览器版本。 / The fixed-CPU runs reduced median pick latency by about 26% and 28%. The default-scheduling median pick time was nearly flat. Total latency varied by run, with screenshot round trips a major component. The two pixel reads support the frozen image and stale-content checks. Measurements cover one local page and one browser build.

可复核数据保存在工作树 `target/design-mode-audit/release-paired-01/`、`release-paired-02/`、`release-paired-03/` 中，每轮含 `samples.json`、`summary.json` 和 CDP 轨迹。原先的调试构建单次检查用于确认原有裁剪契约。 / The worktree retains `samples.json`, `summary.json`, and CDP traces under the three listed run directories. The original single debug-build check established the starting crop contract.

## 代码规模 / Source scope

固定七个路径包含原有内联测试。SDK 审阅修复和独立测试文件有各自统计口径。 / The fixed seven-path scope includes existing inline tests. The SDK review fix and separate test files have separate counts.

| 口径 / Scope | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| 固定七个源码文件 / Fixed seven source files | 7,485 | 7,625 |
| 另含 Shell SDK / Including Shell SDK | 8,070 | 8,221 |
| Provider 点选生产部分 / Provider selection before inline tests | 347 | 359 |

七个路径为 Gateway 的 `design_preview.rs`、`browser_live_runtime.rs`、`mod.rs`，Panel 的 `Chat.tsx`、`DesignPreview.tsx`、`draftAttachments.ts`，以及 Browser Provider 的 `selection.rs`。注册接入共用的 Viewer 入口，重复 CDP 读取路径已删除。新增长度主要来自预览恢复、状态校验和浏览器回归。这一轮在固定范围内增加了 140 行，距离代码减半和 100 倍性能的愿景仍有差距。 / The seven paths are Gateway’s `design_preview.rs`, `browser_live_runtime.rs`, and `mod.rs`, Panel’s `Chat.tsx`, `DesignPreview.tsx`, and `draftAttachments.ts`, and the Browser Provider’s `selection.rs`. Design registration now uses the common Viewer setup, and redundant CDP reads were removed. Preview recovery, state checks, and browser regression coverage account for most of the additions. The fixed scope grew by 140 lines. The measurements are below the goals of halving the code and improving performance 100-fold.

## 验证覆盖 / Verification coverage

| 验证 / Check | 实测 / Observed |
| --- | --- |
| Core Desktop IPC | 旧版缺少 Viewer 运行时时返回 `-32601`。候选真实 IPC 的 Design 3/3，完整 IPC 22/22。相邻事件测试显式等待另一连接的 `presence.joined`，再检查事件顺序与授权。 / The old build returned `-32601` without a Viewer runtime. The candidate passed 3/3 Design checks and 22/22 in the full IPC suite over actual IPC. The adjacent event test waits for the other connection’s `presence.joined` before checking event order and authorization. |
| Core 交付、Canvas 与 Viewer / Core publication, Canvas, and Viewer | `artifact_publish` 14/14，Canvas 12/12，相邻 Browser Viewer 10/10。 / `artifact_publish` passed 14/14, Canvas 12/12, and adjacent Browser Viewer tests 10/10. |
| Provider release 单测 / Provider release unit tests | 958 通过，5 忽略，真实 Chromium 点选另行执行。 / 958 passed, 5 ignored. The real Chromium selection test ran separately. |
| 定向 NSH Design / Focused NSH Design | 5/5。覆盖授权失效、导航后重新确认、状态读取失败、离开 Chat 后关闭晚到 viewer、可选评语。 / 5/5. Covers expired grants, renewed consent after navigation, status read failure, late viewer close after leaving Chat, and optional comments. |
| 全量 NSH Panel 与 Web Host / Full NSH Panel and Web Host | `just panel-tsx-test` 退出码 0，NSH 648/648、`nsh check` 通过、Web Host 53/53。 / `just panel-tsx-test` exited with code 0. NSH passed 648/648, `nsh check` passed, and Web Host passed 53/53. |
| Canvas 单独复跑 / Isolated Canvas rerun | 原全量运行的 Canvas 显示与关闭测试超时，单独复跑 1/1，最终全量通过。 / The Canvas reveal and dismiss test timed out in the first full run, then passed in isolation and in the final full run. |
| 独立代码审查 / Independent code review | 针对 Provider 禁用、授权与导航竞态、晚到 viewer 清理修正后通过终审。 / The final review passed after fixes for disabled-provider reporting, navigation and authorization races, and late viewer cleanup. |
| 仓库内 Markdown 链接 / Repository Markdown links | 基线与候选均有 212 条既有缺失链接，按来源和目标去重为相同的 192 组，新增 0。 / Both runs found 212 existing broken links, representing the same 192 source–target pairs, with zero added. |
| 原生 macOS Managed / Native macOS Managed | M4 arm64、macOS 27.2.1、Chrome 158.0.8127.108。Core、Browser Provider 和 Sandbox Provider 从同一候选源码构建，三个二进制哈希校验一致。实际启动受管预览，执行确认、截图、模型收图、发布和关闭。 / On an M4 arm64 Mac running macOS 27.2.1 and Chrome 158.0.8127.108, all three binaries were built from the same candidate and verified by hash. The live replay covered managed launch, consent, capture, model submission, publication, and shutdown. |

## 真实交付回放 / Production delivery replay

Linux 上构建并启动候选 `aleph-server`，通过实际 TLS 配对和 Web v1 发送 Design 聊天。该回放使用固定合成 JPEG 与脚本化模型。原生主机的回放见下节，Composer 交互由 NSH 测试覆盖。 / The candidate `aleph-server` ran on Linux. The replay sent Design chat through actual TLS pairing and Web v1, using a fixed synthetic JPEG and a scripted model. The native host replay follows below. NSH tests cover composer interaction.

| 验证 / Check | 实测 / Observed |
| --- | --- |
| 模型收到点选反馈 / Model receives selection feedback | 模型收到定位、边界、文件名与逐字节一致的 1,119 字节 JPEG。会话保持 `design`，图片归入同一会话。 / The model received the locator, bounds, filename, and byte-identical 1,119-byte JPEG. The session retained `design` mode and archived the attachment. |
| 发布、预览和下载 / Publication, text preview, and download | `design-replay-中文.html` 为 9,277 字节。存储、`artifacts.read_text` 和配对后的 HTTP 下载具有同一个 SHA-256 `d31d4e7bb4371a85a29e7031445a215df77718da83b97dad07a248bf354747e8`。下载未携带 Cookie 时为 HTTP 401，配对后为 200。Web v1 上的原生预览操作返回 `-32601`。 / The 9,277-byte HTML matched storage, `artifacts.read_text`, and the paired HTTP download by SHA-256. Downloads returned HTTP 401 without the cookie and 200 after pairing. The desktop-only preview operation returned `-32601` on Web v1. |
| 离线 Chromium / Offline Chromium | 浏览器显示 1 张 SVG 流程图、2 个节点、1 条边、中文和 Emoji。脚本 0 个，网络请求 0 次，并保存实际截图。 / The browser displayed one SVG flowchart with two nodes, one edge, Chinese labels, and an emoji. It found zero scripts and made zero network requests. The run saved a screenshot. |
| 无效发布、Markdown 与 Canvas / Invalid publication, Markdown, and Canvas | 循环图被拒绝，RPC 产物清单和已有文件的哈希均一致。Markdown 生成并下载 8,409 字节独立 HTML。Canvas 修订 1 → 2，旧修订重试返回 `-32031`，读回最新标题。 / A cyclic flowchart was rejected. RPC artifact listings and on-disk hashes matched before and after. Markdown produced a downloadable 8,409-byte standalone HTML file. Canvas advanced from revision 1 to 2, rejected a stale retry with `-32031`, and returned the latest title. |

工作树 `target/design-mode-audit/delivery/runs/replay-me0fo01_/` 保留 `receipt.json`、下载的 HTML、`browser.json` 和 `offline-preview.png`。 / The worktree retains the receipt, downloaded HTML, browser observations, and screenshot in that run directory.

### macOS 受管预览回放 / macOS managed preview replay

从候选生产源码 `d49e565e47` 构建原生 Gateway 和两个 Provider。脚本化模型通过生产 `browser_companion` 工具启动受管服务。回放通过 Desktop IPC 驱动 Core，NSH 测试另外覆盖原生 Panel 操作。 / The native Gateway and both providers were built from candidate production revision `d49e565e47`. A scripted model used the production `browser_companion` tool to start a managed server. The replay drove Core over Desktop IPC. The NSH suite separately exercised the native Panel controls.

| 验证 / Check | 实测 / Observed |
| --- | --- |
| 运行权限 / Launch and consent | 只为夹具 URL 配置 `browser_open` 许可，正常审批通道通过一次 `allow-once`。资源为 `design_companion`、`Pending` 和 `managed`。确认前打开返回 `-32008`，确认后成功。 / A browser-open allowlist entry covered the fixture URL. The normal approval channel accepted one `allow-once` decision. The managed design resource started `Pending`. Opening returned `-32008` before confirmation and succeeded afterward. |
| 原生点选 / Native capture | 视口 `756×469`，冻结帧 JPEG 4,175 字节。实际点选定位为 `:root > body:nth-of-type(1) > button:nth-of-type(1)`，边界 `(64, 72, 160, 80)`，错误的帧序号返回 `-32033`。裁剪后 JPEG 2,203 字节，SHA-256 `9a543b6bf0c050b0ec1a7eb87e9cd31619b81ba11030543e0777cc76371b80ab`。 / The `756×469` viewport produced a 4,175-byte frozen frame. Selection returned the locator and bounds shown above. An incorrect frame sequence returned `-32033`. The crop was 2,203 bytes with the SHA-256 shown above. |
| 同会话发布与清理 / Same-session publication and cleanup | 模型收到真实截图的精确字节，随后发布 `macos-原型回放.html`。Core 读回 9,261 字节含 SVG 的 HTML，SHA-256 `036919ed51ade868ca9fae826cbacc8985153c0440434dbec481aee398e89197`。Gateway 退出码 0，受管服务端口关闭。 / The model received the actual crop byte for byte and published `macos-原型回放.html`. Core read back 9,261 bytes of HTML with inline SVG and the SHA-256 shown above. The Gateway exited with code 0 and the managed port closed. |

工作树 `target/design-mode-audit/mac-candidate/native-replay-7/` 保留原生回执、整帧 JPEG、点选 JPEG 和 HTML。独立解码核对点选图为 `160×80`，整帧与裁剪中对应的按钮背景像素分别为 RGB `(205, 22, 24)` 与 `(203, 23, 24)`。 / The worktree retains the native receipt, frame JPEG, crop JPEG, and HTML in that run directory. Independent decoding confirmed a `160×80` crop and sampled the corresponding button background in the frame and crop at RGB `(205, 22, 24)` and `(203, 23, 24)`.

## 文档校准 / Reference reconciliation

旧版工作流要求页面变化后刷新，但失效 viewer 会阻断恢复。它也描述发送定位和 JPEG，Composer 则在填写评语前禁止提交。这两处行为现已对齐。现有原生入口曾在缺少 Viewer origin 时遇到未注册 RPC，参考文档现在区分平台能力、运行时可用性、会话资源和确认状态。 / The previous workflow directed users to refresh after a page change even though an invalid viewer could block recovery. It described submitting locator details and a JPEG while the composer required a comment. Both paths now follow the documented behavior. The existing native entry could also reach an unregistered RPC when Viewer origin was absent. The references now distinguish platform support, runtime availability, conversation resources, and consent. [Design workflow](../../reference/DESIGN_WORKFLOW.md) · [Feature locator](../../reference/FEATURE_LOCATOR.md) · [Subsystem routing](../../reference/SUBSYSTEM_ROUTING.md) · [Browser viewer](../../reference/BROWSER_LIVE_VIEWER.md)
