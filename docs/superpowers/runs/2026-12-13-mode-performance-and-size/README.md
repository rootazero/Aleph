# Auto 首响应与代码规模第二轮 / Auto latency and code size, round two

**保留 A。** 在 16 个交替进程对中，Auto 首块中位数减少 25.23 ms，p95 减少 34.11 ms。按基线除以候选，分别为 **1.172×、1.128×**，未达到 100×。本轮范围生产行数净减 157，保留 96.56%，未减半。首次工具搜索要多花约 25 ms，搜索后的最终答案未证实加速。B 的增量证据不足，C 未找到可安全重排的独立步骤。

**Keep A.** In 16 alternating pairs Auto first content improved by 25.23 ms at the median and 34.11 ms at p95. The baseline to candidate ratios of 1.172× and 1.128× missed 100×. Production in changed files fell by 157 lines to 96.56%, short of halving. The first tool lookup costs about 25 ms more. Final answers after search showed no proven improvement. B lacked incremental evidence. C had no verified independent step to reschedule.

[设计 / Design](../../specs/2026-12-13-mode-performance-and-size-design.md) · [基线、调用顺序、参考差距 / Baseline, call path and gaps](baseline.md) · [复现与命令 / Reproduction](reproduce.md) · [验收计划 / Plan](../../plans/2026-12-13-mode-performance-and-size.md)

## A 的端到端结果 / End-to-end A results

Windows 11 build 28000，i5-10400T，6 个逻辑处理器。Rust dev 未优化，脚本模型，Web v1。统计从 chat.send 到同一 run_id 首个非空 delta，排除新进程启动、配对和事后历史轮询。各栏为毫秒中位数 / 最近秩 p95。区间是候选减对照，按进程对重采样 10,000 次。 / Windows dev build, scripted provider, Web v1. From send through the first nonempty delta for the same run. Exclude startup, pairing and subsequent history polling. Median / nearest-rank p95 in ms. Intervals use 10,000 paired process resamples, candidate minus control.

| 样本 / Per side | dc13659a00 | A eec6f2c295 | 中位差 95% / Median Δ | p95 差 95% / p95 Δ |
|---|---:|---:|---:|---:|
| 原脚本 / Original Auto 30 | 159.50 / 260.83 | 144.56 / 304.73 | 分时 / sequential | 分时 / sequential |
| 原脚本 / Original fixed 10 | 160.69 / 177.27 | 136.42 / 203.06 | — | — |
| 交替 / Alternating Auto 96 | 171.92 / 301.51 | 146.69 / 267.40 | [−31.17, −21.07] | [−1846.59, −11.20] |
| 首轮 / First 16 | 277.31 / 2234.20 | 253.51 / 290.90 | [−43.05, −4.42] | [−1966.13, −24.88] |
| 后续 / Later Auto 80 | 168.21 / 229.07 | 141.07 / 171.33 | [−32.05, −21.71] | [−89.77, +3.62] |
| 固定 / Fixed 32 | 161.25 / 214.15 | 131.67 / 195.56 | [−36.01, −25.34] | [−112.29, +44.35] |
| 路由 / Routing 96 | 9 / 16 | 9 / 14 | [−1, +1] | [−301, +10] |
| 全部 / All 128 | 167.66 / 286.77 | 139.44 / 261.68 | [−33.84, −22.82] | [−57.65, −5.83] |

[原脚本](original.jsonl.gz)第 5 组候选第 4、5 轮为 304.73、354.89 ms，p95 变差。[交替回放](pairs.jsonl.gz)第 14 组对照缺一次路由计时，保留失败，按同顺序补第 18 组。16 对 Auto 组内中位差均小于零，范围 −41.36 至 −4.29。按对照先跑、候选先跑分层的差值中位数分别为 −21.95、−28.98。对照组 3、6 出现 2234.20、2110.58 ms，导致尾部区间很宽。仅作敏感性分析，去掉这两对后 84 轮 Auto 为 170.16 / 286.77 → 146.69 / 267.40，区间 [−31.71, −19.37]、[−43.05, −5.16]。

The sequential p95 worsened after two slow turns in group 5. In alternating runs a missing control timer invalidated pair 14. Pair 18 repeated the order. All 16 paired medians fell, in both orders. Two control turns above two seconds widen the tail interval. Omitting their entire pairs only for sensitivity leaves both intervals below zero. Sixteen first turns make that stratum’s p95 its maximum.

| 指标 / Measurement | 对照 / Control | A |
|---|---:|---:|
| 原始正常模型选择 / Scripted choices, excluding forced invalid | 25/25 | 25/25 |
| 注入回退 / Injected fallback | 5/30 | 5/30 |
| 交替路由次数 Auto / 固定 / Alternating calls Auto / fixed | 96 / 0 | 96 / 0 |
| 原始执行提示 / Schema / 路由输入字节 / Original prompt, tools, route bytes | 432365 / 6425425 / 22945 | 432365 / 6425425 / 22945 |
| 交替执行提示 / Schema / 路由输入字节 / Alternating bytes | 1383568 / 20561360 / 73424 | 1382281 / 20561360 / 73424 |
| 可见工具 / Visible Chat, Design, Code, Work | 97 / 152 / 156 / 163 | 97 / 152 / 156 / 163 |
| 每八轮 Core CPU ms / Server CPU per eight turns | 2593.75 / 5562.50 | 2304.69 / 2531.25 |
| 进程峰值工作集 MiB / Peak working set | 150.20 / 151.19 | 148.99 / 149.51 |
| 启动至可用 ms / Fixture readiness | 3679.80 / 4035.22 | 3682.68 / 5281.81 |
| 取消 ms / 执行次数 / Cancellation ms, executions | 75.19 / 0 | 71.50 / 0 |
| 强制超时 ms / 执行次数 / Forced timeout ms, executions | 5399.58 / 1 | 5364.16 / 1 |
| 双客户端重叠路由 / 执行对 / Overlapping route, execution pairs | 3 / 4 | 3 / 4 |
| cron 模式及路由次数 / Modes and routes | Chat Work Design Chat, 0 | Chat Work Design Chat, 0 |

第 18 对首轮执行提示 10088 → 8801 字节，两侧均有策略、路由、执行和标题请求。未留正文，具体差异未知。去掉整对后 90 轮 Auto 为 171.92 / 297.76 → 146.26 / 263.99。工具名与 Schema 指纹、历史、路由和选择核对一致。可用时间含夹具开销，p95 增加，未证实启动改善。脚本按预设答案回放。[独立分类](checks.jsonl.gz)用 jev-latest 盲测 32/32，未测线上模型或真实网络准确率。Windows 未跑 Desktop IPC 端到端。

The first prompt in pair 18 was 1287 bytes shorter despite the same four request types. Content was intentionally discarded. Excluding this pair leaves the same direction of change. Inventory, schema hashes, saved choice and routing matched. Readiness includes fixture overhead and its p95 rose. Scripted answers test integration. A separate blind Jev check scored 32/32. Live model accuracy, real network latency and Desktop IPC end-to-end were unmeasured.

## 搜索代价 / Search cost

[41 个完整进程对](search.jsonl.gz)，每进程轮换三个新会话，各一次 Auto Design，分别执行 0、1、2 次真实 tool_search。两侧各 123 次搜索，按历史 call_id 去重。比对模型收到的结果摘要指纹。夹具先发文字，每次调用前额外等待 300 ms。最终答案计至完整收到夹具回答，不能用先发的文字代表工具完成。 / Each of 41 paired processes rotated three fresh Auto Design sessions. Each side made 123 real searches. Deduplicate history by call ID and compare the digests delivered to the model. The fixture streams text before waiting 300 ms per call. Answer timing ends at the final reply chunk.

| 毫秒 / ms | 对照 / Control | A | 中位差区间 / Median Δ 95% |
|---|---:|---:|---:|
| 无搜索首块 / No search | 200.32 / 298.56 | 177.93 / 329.38 | [−34.02, +21.96] |
| 单查首块 / One, first text | 191.65 / 308.17 | 184.58 / 303.47 | [−38.95, +25.90] |
| 单查工具 / One, tool | 10 / 16 | 35 / 46 | [+23, +26] |
| 单查答案 / One, answer | 793.94 / 966.09 | 820.98 / 1015.54 | [−7.24, +70.72] |
| 双查首块 / Two, first text | 209.38 / 302.63 | 168.95 / 277.88 | [−67.36, −15.03] |
| 双查首个工具 / Two, first tool | 9 / 14 | 33 / 40 | [+23, +26] |
| 双查第二个工具 / Two, second tool | 9 / 12 | 10 / 12 | [0, +1] |
| 双查答案 / Two, answer | 976.42 / 1317.81 | 969.15 / 1349.46 | [−39.26, +70.69] |

第 1、30 组对照分别握手超时、证书文件缺失。扩样首次运行至第 32 组候选时 Python 在 libssl-3.dll 异常退出 (0xc0000005)，未写该组样本。保留 18–31 的结果，32–43 各用独立 Python 进程重启。夹具还记录 WinError 10053，已产生完整回执的慢轮次仍计入。样本不代表真实搜索频率。 / Controls 1 and 30 failed handshake and certificate loading. Python crashed inside libssl-3.dll before recording group 32. Retained groups 18–31 and restarted 32–43 with separate Python processes. Kept completed slow turns despite fixture connection aborts. No inference about production search frequency.

## 阶段与取舍 / Stage evidence and decisions

- **A** · [双会话探针](trace.jsonl.gz) 9 对进程，每侧 108 个 Auto 样本。工具准备中位数 39.980 → 15.299 ms。第二次收集定义后到允许清单之间的索引与注册等工作 24.599 → 0.051 ms。Auto 首块 169.98 / 276.13 → 144.195 / 245.46 ms。保留按实例延迟初始化的 BM25，保持可见文档、排序与分词，非空词项才建索引。取消检查在本次命中提升前，不撤销其他调用的成功。隐藏工具仍需授权。
- **B** · 同一试验中 144/144 轮两处使用同一视图，记录大小与估算预算合计 27.329 → 27.883 ms。[同一插桩程序消融](ablation.jsonl.gz) 暂存参数字符串后，16 对中合计 27.733 → 23.465 ms，Auto 149.155 / 272.23 → 141.065 / 248.06 ms。进入独立[无探针实验](../../../../qa/mode_round2/budget-trial.patch)，只复用本轮同一存活视图、相同比例的一次数值估算。未复用权限或模型决定。原脚本 B 为 143.055 / 245.63 ms。[相对 A](b-pairs.jsonl.gz) 16 对为 147.00 / 310.51 → 142.94 / 258.94 ms，差值区间 [−8.310, +0.975]、[−2514.10, +21.69]。[相对基线](b-cumulative.jsonl.gz) 16 对为 171.425 / 287.24 → 143.13 / 276.20 ms。前者第 2 对、后者第 5、14 对失败，已补样。增量未证实，撤回实验，未运行 B 的整组 Rust 回归，未主张失效路径已通过。
- **C** · A 新进程首轮与同进程第二个新会话首轮分别为 245.46、159.10 ms。会话就绪到策略请求 54.851、1.639 ms。事件重发 0.218、0.178，首次历史 0.137、0.111，策略存储至目标 0.154、0.104，调度至提示 0.371、0.234。提供方入口到构建请求 52.389、0.388 ms，区间包含 [HTTP 提供方](../../../../src/providers/http_provider.rs) 的出站检查和 preApiRequest 钩子。未证明其中哪项独立且能移出关键路径，保留原顺序。未将整个差值归给任一钩子。

A reduced tool setup by about 25 ms in nine paired two-session traces. Keep per-instance lazy indexing and check cancellation before promotion without undoing another search. B’s 16-pair instrumented string-reuse experiment reduced accounting and first content, but a numeric one-shot estimate on the same live view and ratio failed to establish incremental improvement in uninstrumented runs. Dropped B without claiming full invalidation coverage. C localized most of the first-session gap to a provider interval containing policy checks and hooks. No independent rescheduling opportunity was established. No change to call order.

## 规模与行为 / Size and behavior

| 生产范围 / Production scope | 基线 / Base | A | 保留比例 / Retained |
|---|---:|---:|---:|
| 本轮解析器计入 14 个文件 / Changed, 14 counted files | 4568 | 4411 | 96.56% |
| 首轮固定 57 个文件 / Fixed 57 files | 25557 | 25501 | 99.78% |
| Core 与共享协议 / Core and shared protocol | 559002 | 558845 | 99.97% |

按 [解析器](../../../../qa/mode_profiles_size.py) 统计。另按 git diff -U0 dc13659a00 eec6f2c295 -- src 核对 16 个 Rust 文件，含两份独立测试。按测试区块优先、再剔除空行与整行注释拆分，生产 +143/−300，测试区块 +272/−24，其他 +11/−68。四种偏好删除重复读写净减 189，统一入口增加 40。预算估算两处净减 23，迁入 pressure 增加 11。搜索增加 5，快照减 1。保留公开协议和失效检查。固定范围只减少 turn_mode 55 和快照 1 行。

The parser excludes standalone and inline tests. The 16-file Rust diff includes two standalone test files. Counting test hunks first, then separating blank and comment-only lines gives the additions and deletions above. Four preference paths now share storage I/O while retaining distinct parsing and precedence. Schema token estimates moved to one field-wise function. Legacy recovery still uses Chat and clears a stale route warning. No protocol change. The fixed cohort captures only 56 lines of the reduction.

## 回归与限制 / Regression checks and limits

| 检查 / Check | 结果 / Result |
|---|---|
| Rust Core 聚焦 / Focused | 1322 passed, 1 ignored (plugin_request_projection_probe), 20305 filtered |
| cargo check --tests | 通过，仍有警告 / Passed with warnings |
| cron_probe / protocol cron / TUI mode | 1 / 3 / 38 passed |
| Panel sessionModes / App mode | 7 / 16 passed |
| Python IPC / original benchmark / paired QA | 4 / 5 / 8 passed |
| Capability wiring audit | 无新增断线 / No newly severed wires |

先复现取消后工具仍被提升、旧记录误报回退。修复后门禁因旧持久化函数名消失而报错。改为检查共享偏好和直接写入路径，用三次故意漏接验证。补充 Linux 非字符串权限的条件测试，未在 Linux 执行。未跑全量 Rust、真实插件热替换端到端、生产构建、真实用户流量或旧记录跨端完整恢复。保留案例覆盖的界限。

Reproduced promotion after cancellation and a spurious fallback on legacy recovery. The former persistence-name scan then failed. Updated the guard to follow the shared helper and direct writes. Three deliberate omissions triggered it. Linux-only malformed permission coverage was not executed on Windows. No full Rust suite, live plugin replacement end-to-end, release profile, user traffic, or full cross-client legacy recovery run.
