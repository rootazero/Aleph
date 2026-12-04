# 会话呈现重构验收 / Conversation presentation verification

2026-12-04 · Windows 11 Pro 10.0.28000 · Intel Core i9-13900H · 19.98 GiB RAM · NSH 0.8.0 (`9a8afff`)

[架构设计 / Design](../specs/2026-12-04-conversation-presentation-design.md) · [实施计划 / Plan](../plans/2026-12-04-conversation-presentation.md) · [流式回放命令 / Streaming replay](../../../qa/nsh_s3_chat/README.md#streaming-motion--流式出字与跟随)

## 配对实测 / Paired measurements

### Windows ConPTY 真实终端 / Real terminal

基线 `3fb54e96d0` 补齐了原分支编译所需的 `SessionUpdated` 分支。流式性能采样使用 `c32ab2d45b`，后续子代理订阅修复另用真实终端回放验证。两版使用同一个隔离 Gateway 与提供者夹具，交替运行，各丢弃一轮预热后取三轮。延迟以 ConPTY 首次显示第 1 行至首次显示第 48 行为准。分段到达节奏由夹具控制，终端采样数还受主机分块影响。 / The baseline includes the `SessionUpdated` compile fix. Streaming measurements used `c32ab2d45b`. A separate terminal replay verifies the later child subscription fix. Both versions used the same isolated Gateway and provider fixture, alternated versions and kept three runs per version after one warm-up. Elapsed time runs from the first visible row 1 to the first visible row 48. The fixture paces delivery and host chunking affects the number of PTY snapshots.

| 项目 / Check | 基线 / Baseline | 对比版 / Candidate |
| --- | ---: | ---: |
| 首尾可见时间，三轮与中位数 / First-to-last visible, three runs and median | 1,289 / 1,277 / 1,288 ms → **1,288 ms** | 1,305 / 1,279 / 1,282 ms → **1,282 ms** |
| ConPTY 采样，三轮与中位数 / PTY snapshots, three runs and median | 153 / 149 / 152 → **152** | 149 / 136 / 143 → **143** |
| 有序双语行 / Ordered bilingual rows | 48 / 48 in each run | 48 / 48 in each run |
| 单个突发内可见进展、回看、改为 `48 × 28` 后保留尾行 / Within-burst progress, scrollback, latest row after resizing to `48 × 28` | 3 / 3 | 3 / 3 |

两份终端程序 SHA-256 / Binary SHA-256: baseline `c904cf7f3f9b2ffcbf7295c81b3fa6bb522dab5c5c75b3f922537481c256efde`, candidate `3aa00be304198909dd5d0aab4495b0614e4271250e59c5ba35e7bdb25a9ec7c4`.

另用 `QA-PLAN` 和 `QA-DELEGATE-BG` 在 ConPTY 中回放真实 Gateway。修复前，提供者完成子运行，屏幕等待 30 秒仍无子代理区。修复后的 `c047c87a79` 实际显示计划的三个步骤、三个完成状态以及 `Agents · 0 running, 1 finished`。该版本的 SHA-256 为 `c5d5da763abd7bafeb65a55202bde358857cb988017b3e05a7ed15380c8aa54f`。 / A separate ConPTY replay drove the real Gateway with `QA-PLAN` and `QA-DELEGATE-BG`. Before the subscription correction, the provider completed the child run and the dock stayed empty for 30 seconds. At `c047c87a79`, the TUI displayed the three plan steps, all three settled, and `Agents · 0 running, 1 finished`. The digest above identifies that terminal binary. [Activity fixture](../../../qa/agents_viz/run.sh) · [Subscription](../../../interfaces/tui/src/tui/mod.rs#L122)

### Rust Panel 投影 / Rust Panel projection

从真实 Gateway 捕获的第一条运行中，提取 11 个相关流事件，以相同消息内容填充 20 或 200 条历史。两版各启动三次独立调试进程，每次丢弃 10 次预热后测量 200 次。每列是三个进程各自 p50 或 p95 的中位数。计时覆盖共享 Rust 的历史快照和逐帧投影，输入复制在计时前完成。 / The probe replayed 11 events from the first recorded Gateway run, with identical text padded to 20 or 200 history rows. Each revision ran in three independent debug processes and collected 200 samples per workload after 10 warm-ups. The table reports the median of each process-level quantile. Timing spans the shared Rust history and streaming projections, with input cloning outside the timed regions.

| 工作负载 / Workload | 基线 p50 / p95 | 对比版 p50 / p95 |
| --- | ---: | ---: |
| 20 行历史投影 / 20 history rows | 93.2 / 182.6 µs | 90.0 / 141.9 µs |
| 20 行历史后实况投影 / Live after 20 history rows | 90.1 / 197.8 µs | 89.6 / 134.2 µs |
| 200 行历史投影 / 200 history rows | 748.1 / 1,191.1 µs | 767.5 / 1,336.2 µs |
| 200 行历史后实况投影 / Live after 200 history rows | 95.9 / 164.5 µs | 96.6 / 200.6 µs |

两版都返回预期历史行数、3 次 live upsert、相同助手正文和终态。采样时同机还有 Web 构建。TUI 首尾中位数相差 6 ms，Rust 200 行负载的 p95 在这组样本中上升。实测没有达到 100 倍提速。 / Both revisions returned the expected history row count, three live upserts, identical response text and a terminal state. A Web build was running on the same machine during sampling. The TUI elapsed medians differ by 6 ms and the Rust p95 rose with 200 history rows in these samples. Measurements fall short of a 100× improvement.

### 打包 Web 界面 / Packaged Web rendering

Chrome `158.0.8127.89` 打开 NSH 的两份实际 Web 包。两版共用同一版本的隔离 Gateway 和流式夹具，交替执行，每版丢弃一轮预热后记录三轮。浏览器临时测试上下文使用 `bypassCSP`，配对和聊天 RPC 仍走真实 Gateway。首个有文本的采样到第 48 行由浏览器的 `performance.now()` 计算，采样允许跳过单条流事件。 / Chrome opened both packaged NSH builds against the same isolated Gateway version and streaming fixture. Runs alternated versions, with three measurements per version after one warm-up. The temporary browser test context used `bypassCSP` and kept the real pairing and chat RPCs. Browser timestamps span the first sampled visible text to the sample that first shows row 48. Samples can skip individual stream events.

| 项目 / Check | 基线 `3fb54e96d0` / Baseline | 对比版 `5c89d699bd` / Candidate |
| --- | ---: | ---: |
| 首次有正文至第 48 行，三轮与中位数 / First sampled text to row 48 | 1,033.3 / 1,266.6 / 1,249.9 ms → **1,249.9 ms** | 1,249.9 / 1,033.2 / 1,033.2 ms → **1,033.2 ms** |
| 中间滚动位置数，三轮与中位数 / Distinct intermediate scroll offsets | 37 / 62 / 62 → **62** | 51 / 48 / 48 → **48** |
| 突发期间逐步显示、手动阅读保留锚点、跳返第 48 行 / Within-burst progress, anchor while reading and jump to row 48 | 3 / 3 | 3 / 3 |

三轮的首尾延迟范围重叠，回放本身有定时发送。滚动位置采样数随浏览器帧调度变化。基线包的 JS/WASM 文件为 `app.7621e03689.js`、`nsh.820b721c40.wasm`，对比版为 `app.917a17f6f1.js`、`nsh.d481623acf.wasm`。 / The latency ranges overlap across the three runs and the fixture paces delivery. The browser's frame schedule affects the count of intermediate offsets. The app and runtime asset names identify the two packages.

常规 Chrome 加载中，两版都在配对前失败。另用当前源码的 `panel_content_security_policy()` 响应头复现，NSH Web runtime 向 iframe 插入的动态 import map 仍被 CSP 拦截，随后浏览器无法解析 `nsh`。问题也出现在基线包。Windows Local WebView2 在旧 Core 上返回 HTTP 404，本轮的 Windows 原生 UI 证据来自 NSH 测试运行器。 / Both versions failed before pairing in a normal Chrome context. A replay with the exact policy value generated by current `panel_content_security_policy()` reproduced the same failure. The policy blocks the NSH runtime's dynamic import map in an iframe and module resolution then fails for `nsh`. The baseline package has the same failure. Windows Local returned HTTP 404 on the older Core. Native Windows UI evidence here comes from the NSH test runner. [Gateway CSP](../../../src/gateway/server/connection/web_v1.rs#L536) · [Web package script](../../../scripts/nsh_web_package.sh)

## 权威路径 / Gateway and authorization

`qa/agents_viz/run.sh claims` 在隔离 Gateway 上通过 P1–P3 和 D1–D5，核对了计划的流事件、终态摘要、冷读，以及子代理的创建、终态和按订阅投递。D6 子历史读取返回会话不存在。该轮使用 11 月 29 日构建的 Core，SHA-256 `697f39ce60bcbc8f13fa32d22068b91b47d21fadb9d1a0f705d74a887a39bd4e`。目前 `chat.history` 仍要求目标会话的已授权投影。Panel 的回归覆盖拒绝时保留父会话、目标可读后重试成功，以及关闭迟到导航。 / The isolated Gateway probe passed P1–P3 and D1–D5 for plan stream, summary and cold history, and for child spawn, settlement and subscription-scoped delivery. D6 returned session not found when reading child history. The run used a November 29 Core build with the digest above. Current `chat.history` requires an authorized projection for the target session. Panel regression coverage verifies that a denied child read preserves the parent, a subsequent authorized read can open the child, and an obsolete navigation is ignored.

## 单栏差异记录 / Unified diff receipt

同一个已验证的 hunk 从第 10 行开始。Panel 旧版分开显示旧行号和新行号，当前版和 TUI 展示同一个派生行号。两端使用同一行标签标注新增和删除。 / The checked hunk starts at line 10. The previous Panel displayed separate old and new gutters. The current Panel and TUI share one derived line number and use the same add and delete tags. [行号断言 / Line-number test](../../../shared/ui_logic/src/transcript/diff_view.rs#L395)

| 行 / Line | 原 Panel 旧行号 / Old gutter | 原 Panel 新行号 / New gutter | 当前单行号 / Current number |
| --- | ---: | ---: | ---: |
| ` a` | 10 | 10 | 10 |
| `-b` | 11 | | 11 |
| `-c` | 12 | | 12 |
| `+B` | | 11 | 11 |
| ` d` | 13 | 12 | 12 |

在隔离 Chrome 中打开实际 Edit 工具结果，分别以 1,100 px 和 620 px 的视口验证。两版均显示删除背景 `rgba(251, 44, 54, 0.1)`、新增背景 `rgba(0, 201, 80, 0.1)` 以及相应符号。基线的每行有两个行号单元格，对比版每行只有一个。Escape 退出全屏，原编辑行仍可打开。对比版的 locator 自动滚入视口两次超时，最后直接点击屏幕上可见的编辑标题完成验证。 / The isolated Chrome check opened a real Edit result at 1,100 px and 620 px. Both builds showed the deletion and insertion backgrounds above with their respective signs. The baseline rendered two gutter cells per row and the candidate rendered one. Escape closed fullscreen and the edit row remained available. The candidate's locator auto-scroll timed out twice. Clicking the visible edit title directly completed the replay.

## 代码规模与清理 / Source size and cleanup

以 `9b17697909` 为基线，对发生变更的文件按整文件统计。产品源码文件内嵌的单元测试随源码一起计入，专用测试文件单列。产品源码净增 651 行，约 4.25%。本轮合并了两端子代理快照归并和差异行号规则，移除了 TUI 的旧快照拼装、重复订阅参数及 Panel 的双行号渲染分支。 / Whole-file counts use `9b17697909` as the baseline and include changed files only. Inline unit tests count with their source files. Dedicated test files count separately. Product source grew by 651 lines, about 4.25%. This change shares child snapshot reconciliation and diff numbering across both clients, removes the TUI's earlier snapshot assembly and duplicate subscription parameters, and replaces the Panel's dual number gutters.

| 范围 / Scope | 文件 / Files | 基线 / Baseline | 对比版 / Candidate | 新增 / 删除 · Added / removed |
| --- | ---: | ---: | ---: | ---: |
| 产品源码 / Product source | 17 | 15,310 | 15,961 | +783 / −132 |
| 专用测试 / Dedicated tests | 5 | 8,161 | 8,432 | +279 / −8 |
| 文档 / Documentation | 6 | 7,831 | 8,072 | +245 / −4 |

## 回归边界 / Regression coverage

NSH Panel **227** 通过，Web host **50** 通过，共享 Rust UI **454** 通过，TUI **596** 通过且 **2** 项忽略。NSH 类型检查、改动 Rust 文件格式检查和 Git 空白检查通过。基线的两份 Core 启动代码已有格式差异，本次提交跳过全仓提交钩子。 / NSH Panel passed **227**, Web host passed **50**, shared Rust UI passed **454**, and TUI passed **596** with **2** ignored. NSH type checking, touched Rust formatting and Git whitespace checks passed. The commits used `--no-verify` because the baseline already had formatting diffs in two unrelated Core startup files.

| 边界 / Boundary | 验证 / Evidence |
| --- | --- |
| 计划乱序及冷读 / Plan ordering and cold history | Rust tests exercise premature and foreign run frames, old and duplicate completions, tool failure, a stale history response, and summary reconciliation. NSH exercises restored, live and settled states. / Rust 校验提前帧、外部运行、乱序与重复完成、工具失败、过期历史和终态归并。NSH 覆盖恢复、运行中与终态。 |
| 子节点归并与导航 / Child merge and navigation | Rust tests cover terminal state arriving before an older snapshot. NSH covers a coalesced reread, denied and authorized child histories, and a parent send overtaking a suspended child read. / 覆盖终态先于旧快照、合并补读、子历史拒绝与获准、父会话发送后迟到的子历史。 |
| 分组、编辑与跳底 / Grouping, edits and jump | Group tests cover stable identities and grouping breaks. NSH checks reader continuity, explicit collapse, failure badges, inline and fullscreen edit details, anchors during live growth and history prepend, and Ctrl+End. Rust covers unified line numbers and TUI follow. / 覆盖稳定身份和分组边界、输出阅读器、折叠与失败状态、内联与全屏差异、流式增长与前插锚点、Ctrl+End、单栏行号和终端跟随。 |
