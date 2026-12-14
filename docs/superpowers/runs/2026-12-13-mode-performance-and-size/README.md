# Auto 首响应与代码规模第二轮 / Auto latency and code size, round two

**保留 A。** 16 个交替进程对中，Auto 首个非空文本块中位数减少 24.585 ms（14.34%，1.167×）。p95 点估计减少 27.10 ms（1.105×），差值区间跨零，未证实尾延迟改善。首次搜索工具耗时增加约 25 ms，搜索后最终答案未证实加速。修改范围净减 151 行，保留 96.69%。未达到同路径 100× 或生产代码减半。B 未证实增量收益，C 未找到可安全重排的独立步骤。

**Keep A.** Across 16 alternating pairs the Auto median fell by 24.585 ms (14.34%, 1.167×). The p95 point estimate fell by 27.10 ms (1.105×) with an interval spanning zero. The first lookup costs about 25 ms more. Final answers after search showed no proven improvement. Changed production files lost 151 lines and retained 96.69%. Both challenge targets remain unmet. B lacked incremental evidence. C had no verified independent step to reschedule.

[设计 / Design](../../specs/2026-12-13-mode-performance-and-size-design.md) · [基线、调用顺序、参考差距 / Baseline, call path and gaps](baseline.md) · [复现与命令 / Reproduction](reproduce.md) · [后续实机验证 / Follow-up native validation](pve.md) · [验收计划 / Plan](../../plans/2026-12-13-mode-performance-and-size.md)

## A 的端到端结果 / End-to-end A results

Windows 11 build 28000，i5-10400T，6 个逻辑处理器。Rust dev 未优化，脚本模型，Web v1。统计从 chat.send 到同一 run_id 首个非空 delta，排除新进程启动、配对和事后历史轮询。各栏为毫秒中位数 / 最近秩 p95。区间是候选减对照，按进程对重采样 10,000 次。 / Windows dev build, scripted provider, Web v1. From send through the first nonempty delta for the same run. Exclude startup, pairing and subsequent history polling. Median / nearest-rank p95 in ms. Intervals use 10,000 paired process resamples, candidate minus control.

| 样本 / Per side | dc13659a00 | A eec6f2c295 | 中位差 95% / Median Δ | p95 差 95% / p95 Δ |
|---|---:|---:|---:|---:|
| 原脚本 / Original Auto 30 | 159.50 / 260.83 | 145.82 / 275.25 | 分时 / sequential | 分时 / sequential |
| 原脚本 / Original fixed 10 | 160.69 / 177.27 | 132.67 / 175.74 | — | — |
| 交替 / Alternating Auto 96 | 171.42 / 286.41 | 146.835 / 259.31 | [−31.445, −19.435] | [−44.21, +4.84] |
| 首轮 / First 16 | 273.815 / 294.15 | 245.70 / 332.14 | [−35.455, −11.80] | [−30.24, +49.43] |
| 后续 / Later Auto 80 | 169.035 / 224.51 | 143.31 / 190.93 | [−31.50, −21.865] | [−95, −10.48] |
| 固定 / Fixed 32 | 162.13 / 206.71 | 135.435 / 168.89 | [−31.36, −20.865] | [−77.85, +2.26] |
| 路由 / Routing 96 | 9 / 13 | 10 / 17 | [−0.5, +1] | [−13, +23] |
| 全部 / All 128 | 168.695 / 280.28 | 143.31 / 254.69 | [−30.77, −21.795] | [−44.21, −12.24] |

[原脚本](original.jsonl.gz)两侧最慢五轮均为首轮，候选 p95 变差。[交替回放](pairs.jsonl.gz)第 10 组候选缺一条路由计时，保留失败并按同顺序补第 18 组。16 对 Auto 组内中位差均小于零，范围 −43.625 至 −11.13。对照先跑、候选先跑的差值中位数分别为 −31.99、−22.02。保留第 14 组对照第 2 轮 497.65 ms。仅作敏感性分析，移除整对后为 171.025 / 282.71 → 146.835 / 259.31 ms，区间 [−30.81, −19.10]、[−41.31, +4.84]。首轮只有 16 对，p95 即最大值，候选最大值在第 11 组。

The five slowest turns on each side were first turns in the sequential run, where candidate p95 rose. A missing candidate timer excluded pair 10. Pair 18 repeated its order. All 16 paired Auto medians fell. Removing pair 14 with its slow control turn only for sensitivity still leaves the median interval below zero and p95 inconclusive. With 16 first turns, p95 is the maximum.

| 指标 / Measurement | 对照 / Control | A |
|---|---:|---:|
| 原始正常模型选择 / Scripted choices, excluding forced invalid | 25/25 | 25/25 |
| 注入回退 / Injected fallback | 5/30 | 5/30 |
| 交替路由次数 Auto / 固定 / Alternating calls Auto / fixed | 96 / 0 | 96 / 0 |
| 原始执行提示 / Schema / 路由输入字节 / Original prompt, tools, route bytes | 432365 / 6425425 / 22945 | 432365 / 6425425 / 22945 |
| 交替执行提示 / Schema / 路由输入字节 / Alternating bytes | 1383568 / 20561360 / 73424 | 1383568 / 20561360 / 73424 |
| 可见工具 / Visible Chat, Design, Code, Work | 97 / 152 / 156 / 163 | 97 / 152 / 156 / 163 |
| 每八轮 Core CPU ms / Server CPU per eight turns | 2585.94 / 3015.63 | 2359.38 / 2593.75 |
| 进程峰值工作集 MiB / Peak working set | 149.92 / 150.71 | 148.97 / 149.66 |
| 启动至可用 ms / Fixture readiness | 3685.04 / 4408.26 | 3694.53 / 4838.96 |
| 取消 ms / 执行次数 / Cancellation ms, executions | 75.19 / 0 | 70.76 / 0 |
| 强制超时 ms / 执行次数 / Forced timeout ms, executions | 5399.58 / 1 | 5378.54 / 1 |
| 双客户端重叠路由 / 执行对 / Overlapping route, execution pairs | 3 / 4 | 3 / 4 |
| cron 模式及路由次数 / Modes and routes | Chat Work Design Chat, 0 | Chat Work Design Chat, 0 |

每个完整配对的执行提示字节、工具名与 Schema 指纹、历史、路由和选择一致。可用时间含夹具开销，p95 增加，未证实启动改善。脚本按预设答案回放。[独立分类](checks.jsonl.gz)用 jev-latest 盲测 32/32，未测线上模型或真实网络准确率。Windows 未跑 Desktop IPC 端到端。

Prompt byte counts, inventory and schema hashes, saved choices and routing matched across complete pairs. Readiness includes fixture overhead and its p95 rose. Scripted answers test integration. A separate blind Jev check scored 32/32. Live model accuracy, real network latency and Desktop IPC end-to-end were unmeasured.

## 搜索代价 / Search cost

[42 个完整进程对](search.jsonl.gz)，每进程轮换三个新会话，各一次 Auto Design，分别执行 0、1、2 次真实 tool_search。两侧各 126 次搜索，按历史 call_id 去重。比对模型收到的结果摘要指纹。夹具先发文字，每次调用前额外等待 300 ms。最终答案计至完整收到夹具回答，不能用先发的文字代表工具完成。 / Each of 42 paired processes rotated three fresh Auto Design sessions. Each side made 126 real searches. Deduplicate history by call ID and compare the digests delivered to the model. The fixture streams text before waiting 300 ms per call. Answer timing ends at the final reply chunk.

| 毫秒 / ms | 对照 / Control | A | 中位差 95% / Median Δ | p95 差 95% / p95 Δ |
|---|---:|---:|---:|---:|
| 无搜索首块 / No search | 195.478 / 327.272 | 167.128 / 268.237 | [−54.375, −17.861] | [−326.853, −25.628] |
| 单查首块 / One, first text | 218.552 / 293.315 | 168.475 / 279.034 | [−81.417, −13.706] | [−2441.227, +3.621] |
| 单查工具 / One, tool | 10 / 15 | 34.5 / 48 | [+23, +26] | [+24, +35] |
| 单查答案 / One, answer | 810.514 / 921.911 | 809.209 / 922.187 | [−55.901, +15.483] | [−2407.769, +17.494] |
| 双查首块 / Two, first text | 193.868 / 371.787 | 164.407 / 263.965 | [−79.571, −21.047] | [−2392.829, −16.5] |
| 双查首个工具 / Two, first tool | 9 / 15 | 34.5 / 41 | [+23, +26] | [+23, +49] |
| 双查第二个工具 / Two, second tool | 9 / 12 | 9 / 13 | [−1, +1] | [−1, +5] |
| 双查答案 / Two, answer | 981.258 / 1314.18 | 958.928 / 1312.243 | [−118.204, +3.449] | [−2123.947, +59.92] |

候选第 31 组握手超时，第 34 组证书文件缺失，保留失败并补第 43、44 组。每个进程对由独立 Python 进程运行。对照第 3、36 组分别出现 2649.11、2715.21 ms 首块，保留在表中。敏感性检查去掉这两整对后，单查答案 p95 差区间 [−29.39, +11.576]，双查 [−51.177, +66.575]，仍跨零。夹具仍记录 WinError 10053。样本不代表真实搜索频率。

Candidate groups 31 and 34 failed handshake and certificate loading. Groups 43 and 44 restored the order balance. Each pair ran in a separate Python process. The table retains control groups 3 and 36 with first chunks above 2.6 s. Excluding those whole pairs for sensitivity leaves both answer p95 intervals spanning zero. Fixture logs also recorded WinError 10053. Production search frequency is unknown.

## 阶段与取舍 / Stage evidence and decisions

- **A** · [双会话探针](trace.jsonl.gz) 9 对进程，每侧 108 个 Auto 样本。工具准备中位数 39.980 → 15.299 ms。第二次收集定义后到允许清单之间的索引与注册等工作 24.599 → 0.051 ms。Auto 首块 169.98 / 276.13 → 144.195 / 245.46 ms。保留按实例延迟初始化的 BM25，保持注册表检索范围、排序与分词，非空词项才建索引。取消检查在本次命中提升前，不撤销其他调用的成功。隐藏工具仍需授权。
- **B** · 同一试验中 144/144 轮两处使用同一视图，记录大小与估算预算合计 27.329 → 27.883 ms。[同一插桩程序消融](ablation.jsonl.gz) 暂存参数字符串后，16 对中合计 27.733 → 23.465 ms，Auto 149.155 / 272.23 → 141.065 / 248.06 ms。进入独立[无探针实验](../../../../qa/mode_round2/budget-trial.patch)，只复用本轮同一存活视图、相同比例的一次数值估算。未复用权限或模型决定。原脚本 B 为 143.055 / 245.63 ms。[相对 A](b-pairs.jsonl.gz) 16 对为 148.92 / 251.86 → 145.91 / 255.13 ms，差值区间 [−7.735, +3.715]、[−31.12, +17.35]。[相对基线](b-cumulative.jsonl.gz) 16 对为 171.425 / 287.24 → 143.13 / 276.20 ms。前者第 4 对对照握手超时、后者第 5、14 对失败，已补样。增量未证实，撤回实验，未运行 B 的整组 Rust 回归，未主张失效路径已通过。
- **C** · A 新进程首轮与同进程第二个新会话首轮分别为 245.46、159.10 ms。会话就绪到策略请求 54.851、1.639 ms。事件重发 0.218、0.178，首次历史 0.137、0.111，策略存储至目标 0.154、0.104，调度至提示 0.371、0.234。提供方入口到构建请求 52.389、0.388 ms，区间包含 [HTTP 提供方](../../../../src/providers/http_provider.rs) 的出站检查和 preApiRequest 钩子。未证明其中哪项独立且能移出关键路径，保留原顺序。未将整个差值归给任一钩子。

A reduced tool setup by about 25 ms in nine paired two-session traces. Keep per-instance lazy indexing and check cancellation before promotion without undoing another search. B’s 16-pair instrumented string-reuse experiment reduced accounting and first content, but a numeric one-shot estimate on the same live view and ratio failed to establish incremental improvement in uninstrumented runs. Dropped B without claiming full invalidation coverage. C localized most of the first-session gap to a provider interval containing policy checks and hooks. No independent rescheduling opportunity was established. No change to call order.

## 规模与行为 / Size and behavior

| 生产范围 / Production scope | 基线 / Base | A | 保留比例 / Retained |
|---|---:|---:|---:|
| 本轮解析器计入 14 个文件 / Changed, 14 counted files | 4568 | 4417 | 96.69% |
| 首轮固定 57 个文件 / Fixed 57 files | 25557 | 25501 | 99.78% |
| Core 与共享协议 / Core and shared protocol | 559002 | 558851 | 99.97% |

按 [解析器](../../../../qa/mode_profiles_size.py) 统计。另按 git diff -U0 dc13659a00 f39be4b744 -- src 核对 16 个 Rust 文件，含两份独立测试。按测试区块优先、再剔除空行与整行注释拆分，将 15 行内嵌测试探针计入测试，生产 +145/−300，测试 +322/−24，其他 +11/−68。固定解析器与上述手工分类相差 4 行，主表保留解析器原值。四种偏好删除重复读写净减 189，统一入口增加 40。预算估算两处净减 23，迁入 pressure 增加 11。解析器计搜索增加 11，快照减 1。保留公开协议和失效检查。固定范围只减少 turn_mode 55 和快照 1 行。

The parser excludes standalone and inline tests. The 16-file Rust diff includes two standalone test files. The diff counts 15 inline test-only lines as tests in addition to test hunks. Net production reduction by that classification is 155 lines. The table uses the unchanged parser rules, which give 151. Four preference paths now share storage I/O while retaining distinct parsing and precedence. Schema token estimates moved to one field-wise function. Legacy recovery still uses Chat and clears a stale route warning. No protocol change. The fixed cohort captures only 56 lines of the reduction.

## 回归与限制 / Regression checks and limits

| 检查 / Check | 结果 / Result |
|---|---|
| Rust Core 聚焦 / Focused | 1323 passed, 0 failed, 20305 filtered. 默认忽略的 plugin_request_projection_probe 单独通过 / 1 ignored probe passed separately |
| cargo check --tests | 通过，仍有警告 / Passed with warnings |
| cron_probe / protocol cron / TUI mode | 1 / 3 / 38 passed |
| Panel sessionModes / App mode | 7 / 16 passed |
| Python IPC / original benchmark / paired QA | 4 / 5 / 11 passed |
| Capability wiring audit | 无新增断线 / No newly severed wires |

先复现取消后工具仍被提升、旧记录误报回退。修复后门禁因旧持久化函数名消失而报错。改为检查共享偏好和直接写入路径，用三次故意漏接验证。补充 Linux 非字符串权限的条件测试，未在 Linux 执行。未跑全量 Rust、真实插件热替换端到端、生产构建、真实用户流量或旧记录跨端完整恢复。保留案例覆盖的界限。

Reproduced promotion after cancellation and a spurious fallback on legacy recovery. The former persistence-name scan then failed. Updated the guard to follow the shared helper and direct writes. Three deliberate omissions triggered it. Linux-only malformed permission coverage was not executed on Windows. No full Rust suite, live plugin replacement end-to-end, release profile, user traffic, or full cross-client legacy recovery run.

## 审阅后复验 / Verification after review

独立审阅发现，cron 测试启用 test-helpers 后重新链接了 A。旧 Auto 补样第 18 组、搜索第 17–43 组和 B 增量对照用了另一构建。旧版样本可从本地提交 55e5ca635f 读取，文件名相同。不要混入新表。旧搜索只取最初 15 个同构配对时，单查最终答案 p95 从 1001.933 升至 3346.671 ms，差值区间 [+13.606, +2461.413]。当时 p95 是最大值，第 7 组候选首块已耗时 1675.318 ms，无法仅凭这一对判定索引成本。旧搜索第 1、30 组握手和证书读取失败，首次运行第 32 组时 Python 在 libssl-3.dll 异常退出，随后分进程重试。旧 Auto 第 14 组缺计时，第 3、6 组对照出现 2234.20、2110.58 ms。原有数据全部留在该提交。

Independent review found a relink with test-helpers. The previous Auto replacement group 18, search groups 17–43 and B’s incremental control used a different build. Retrieve the old files at 55e5ca635f for diagnosis only. The first 15 matched search pairs had a worse single-search answer p95, then the maximum. The slow candidate in group 7 took 1675.318 ms before the first chunk. The original samples retain handshake and certificate failures, the retry after a Python SSL crash, a missing timer and two slow Auto control turns. The new tables use independent executable copies and reject hash changes across batches.

| 构建 / Build | SHA-256 |
|---|---|
| 基线 / Control | `e9437c8b6ab3e8dedb46179c9a43db76cd7d7253ddad3f25e7c9194d265caaef` |
| A 复测 / Replay | `d36c7fc758ae88bceb78692e8367915216bf364fee25bea63a987cb3fbd6ad52` |
| B 试验 / Trial | `87d3ba5ac905d02e071bc60a64168d1c8b117b478015ad27e34b409b0eb79875` |
| 对照探针 / Control trace | `08e12efa74963a52511628b8c79cd7db074f39a22402ec284194d2a76a64e5ef` |
| A 探针 / Trace | `54adb66e8570145524607972e141d077d316c885af332c94e2881f72e9500703` |
| 旧 A / Superseded A | `fe1d741db1acc8f9eb99f3e9a4b63340aea70f521b9627d9c26aa459c6a560f2` |
| 排除 / Excluded test-helpers | `109d4d22e152873f4a8410f01031b61f7853612c395eede434dbe3958d6498d1` |

审阅后的回归测试在排名和提升之间暂停查询，令另一条查询先提升共同命中，再取消前者。隔离副本去掉提交前检查时 14 项通过、此项失败，恢复后 15 项通过。并发首查另断言只建一次索引。双会话 Auto 每侧 108 轮拆为进程首轮 9、第二个会话首轮 9、后续 90。单会话没有第二个分组。另修正了注册表范围说明。

A regression test pauses after ranking, allows a second search to promote the shared hit and then cancels the first. Removing the last cancellation check broke only this test. All 15 isolated tests passed with the check present. Concurrent first searches also assert a single index build. Each two-session trace side partitions all 108 Auto turns into 9 first, 9 second-session first and 90 later turns. The single-session report omits the empty group. The reference now describes the registry search scope.
