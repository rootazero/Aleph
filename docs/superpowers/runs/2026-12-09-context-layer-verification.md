# Aleph Context 重构验证 / Context refactor verification

## 范围与实验环境 / Scope and environment

基线 `b0021e2e2ea8bc297fa34051d33c5c63821b376e`，候选源码 `a2e7ad8f17`，隔离分支 `refactor/context-layer`。测试机器使用 Intel Core i5-10400T（12 个逻辑 CPU）和 Linux x86-64，两版使用 Rust 1.99.1 和 Cargo 1.99.1，按 `cargo build --locked --bin aleph-server` 构建 dev 二进制。真实 Gateway 连接本地 Anthropic/OpenAI 协议录制器。用户请求、Session Store、Capability 调度、工具输出和诊断走运行时入口。录制器为确定性夹具，供应商缓存收益需要线上返回的 usage 另行验证。

The baseline is `b0021e2e2ea8bc297fa34051d33c5c63821b376e` and the candidate source is `a2e7ad8f17` on `refactor/context-layer`. Both versions were built with Rust and Cargo 1.99.1 using `cargo build --locked --bin aleph-server` on the same Intel Core i5-10400T Linux x86-64 machine (12 logical CPUs). A real Gateway targets the local Anthropic/OpenAI protocol recorder. User requests, the Session Store, Capability dispatch, tool output, and diagnostics use their runtime entry points. Recorder usage is deterministic fixture data. Provider cache savings require usage reported by a live provider.

二进制 SHA-256 / Binary SHA-256

| 基线 / Baseline | 候选 / Candidate |
| --- | --- |
| `2c1dd3194a5cdc9809fc7cd617c4a071cde8d3c30f741f73ebf31c6f08c33cae` | `8eda65de08bc980d966686a4b4301f2e0c93007d4f3ae8395a3d63df2f8350a4` |

| 比较维度 / Comparison | 参考实现 / Reference | Aleph 映射和验证 / Mapping and verification |
| --- | --- | --- |
| 大结果 / Large results | context-mode `521531e8` 按字节选择内联或索引，执行输出按来源查询。/ Selects inline or indexed output by size and supports source-scoped retrieval. | 复用 `ToolResultStore`、SQLite FTS、`ctx_search` 最终结果预算和现有 trace 回读。通过真实 ingress、溢出、访问作用域和重启验证。/ Reuses the result store, SQLite FTS, bounded search, and trace retrieval. Verify ingress, overflow, scope, and restart. |
| 折叠与重放 / Folds and replay | billion-context `a392b529d` 由事件及折叠锚点生成请求，保护开场消息与缓存前缀。/ Derives requests from events and fold anchors while protecting the opening message and cache prefix. | 复用 Session 的持久 head 和现有 provider replay 投影。原始任务和新折叠后的保留内容分别由普通回放与连续折叠夹具检验。/ Reuses the durable Session head and provider replay projection. Separate regular replay and successive-fold cases check the original task and retained content. |
| 估算与使用量 / Estimates and usage | billion-context 根据实际请求和 usage 归因，区分缺失观测，衡量折叠的缓存回本。/ Attributes actual requests and usage, distinguishes missing observations, and measures fold breakeven. | 请求内共享估算，决策时应用当前校准。诊断使用可观测的 cache reads。继续复用 `context.breakdown`、CacheMonitor 和 `core/fold-economics`。/ Reuses request-local estimates and applies current calibration at decision time. Diagnostics use observed cache reads and retain the existing breakdown, monitor, and fold check. |

图谱以隔离副本重新生成。Aleph Context 调用链基线 4,673 节点、13,973 边，候选 4,692 节点、14,056 边。context-mode 16,820 节点、37,739 边，billion-context 22,917 节点、71,752 边。完整 Aleph 图谱长时间未产出，本轮图谱用两版同范围的 Context、Harness、Session 和相关入口快照重建。对照项目的 98% 输出缩减与 5× token 节省来自各自的工作负载和指标。

The refreshed isolated Aleph graphs contain 4,673 nodes and 13,973 edges for the baseline, and 4,692 nodes and 14,056 edges for the candidate. The context-mode graph contains 16,820 nodes and 37,739 edges. The billion-context graph contains 22,917 nodes and 71,752 edges. After the whole Aleph graph build did not yield a result during the investigation, both versions were rebuilt over the same Context, Harness, Session, and integration paths. The upstream 98% output reduction and 5× token savings use different fixtures and metrics.

## 产品变更与反例 / Product changes and counterexamples

| 行为 / Behavior | 基线观察 / Baseline observation | 修复与验收 / Fix and acceptance |
| --- | --- | --- |
| Think 预算 / Think budget | 37 个真实请求窗口内有 111 次完整压力估算。/ 111 complete estimates across 37 actual request windows. | 沿预检结果传递有效性。输入未改写时复用原始估算，预算发布和 fold nudge 使用当前校准。保守失效覆盖插件、折叠、参数、末步提示和取消。/ Preserve validity through preflight, reuse the raw estimate when inputs hold, and apply current calibration at publication and the nudge. Invalidate conservatively on plugin, fold, configuration, hint, and cancellation paths. |
| 结果回读 / Result recovery | 90,007 行原文超过 SQLite FTS 行上限，footer 宣称可用 `file_read`，现有文件策略拒绝。/ The 90,007-line original exceeds the FTS limit. `file_read` was advertised and rejected by the existing file policy. | 检查实际文件读路径。原文已保存时保留预算容许的完整 marker。trace 逐条检查存储目录、会话和调用归属。覆盖低预算、旧 marker、跨会话与重启。/ Check the actual file path policy. Preserve the complete marker when budget permits. Trace validates containment, session, and call ownership for each candidate. Cover tiny budgets, earlier markers, cross-session requests, and restart. |
| 缓存使用量 / Cache usage | 准确持久化 6 条带 cache reads、5 条仅带 cache creation 的记录，以及一次无 usage 回包。诊断以 11 次调用宣称 75%，读率实际来自 6 次。另一个夹具发送 10 条显式零读取、5 条仅创建记录，基线只计入 5 条。/ Six observed reads, five creation-only usages, and one missing usage response were persisted accurately. The check reported 75% over 11 calls using six read observations. A separate fixture sent ten explicit zero reads and five creation-only records. The baseline counted five. | 用读字段非空的样本计算分子、分母与样本数。显式零计为已观测。/ Derive the numerator, denominator, and sample count from observed cache reads, including explicit zero. |
| 折叠与重启 / Fold continuation and restart | 12 次用户提交产生 130 条用户事件。seq 1 被折叠后，下一次历史导入以为 Session 是空的。退休的开场内容进入请求，最新摘要在重启后缺失。/ Twelve user sends yielded 130 user events. History import treated retirement of sequence 1 as an empty Session. Retired opening content reappeared and the latest summary was absent after restart. | 严格解码首条活跃事件。缺失时用包含退休行的持久 head 判断是否需要初次导入。覆盖损坏的活跃首行、连续折叠与重启后的摘要和保留尾部。/ Decode the first active row strictly. If it is absent, use the durable head, including retired rows, to decide whether to import history. Cover a corrupt first row and the retained tail and summary after successive folds and restart. |

## 性能 / Performance

同一 36 轮 CJK/Rust 历史关闭后台摘要后，逐请求对齐 GDB 断点和 mock HTTP 完整收包时间。以下是单次基线和压力候选各 37 个窗口的仪器化测量。所列时间包括断点暂停成本。`prepare_turn` 区间含预算判定，旧预检区间只含预检。早期两次探针使用相同对话，启动时生成的 system prompt 中 Agent 名称有差异。最终无探针夹具固定 Agent 身份并核对整组请求摘要。常规延迟使用这组独立样本。

For the same 36-turn CJK/Rust history with background summaries disabled, GDB landmarks were aligned to each captured request. The following instrumented measurements cover 37 windows each for the baseline and the pressure-stage candidate. Times include breakpoint overhead. The candidate `prepare_turn` window includes the budget decision. The baseline preflight window covers preflight alone. Instrumented runs used the same conversation, and the generated system prompt’s agent label differed between the two early captures. The final uninstrumented fixture stabilizes the agent identity and verifies full request digests. End-to-end latency uses those separate probe-free samples.

| 指标 / Metric | 基线 / Baseline | 压力候选 / Pressure candidate |
| --- | ---: | ---: |
| 全量压力估算 / Full pressure scans | 111 | 37 |
| 事件读取中位数 / Median event read | 0.440 ms | 0.405 ms |
| 消息投影中位数 / Median replay projection | 0.509 ms | 0.510 ms |
| 单次压力估算中位数 / Median full scan | 3.190 ms | 3.176 ms |
| 预检与候选预算准备中位数 / Median preflight or candidate preparation | 18.607 ms | 4.305 ms |

这一工作负载的事件读取和投影均小于压力计量及准备区间，未触发活跃视图重构的证据门槛。默认记忆摘要仍会在每轮结束后扫描、分块并提交摘要。一个带 profiler 的基线运行观测到 433 次摘要请求，其中 77 个不同的消息体。它与关闭摘要的 Think 隔离臂分开报告，避免把后台摘要的请求量写成 Context 压力优化的收益。

Event reads and replay were smaller than pressure measurement and preparation in this workload. The evidence threshold for an active view was not met. Default memory summarization still reads and chunks prior messages after each turn. One profiled baseline run recorded 433 summary requests and 77 distinct message bodies. The memory-on and isolated Think conditions are reported separately to preserve attribution.

### 生产代码体积 / Production source size

| 同口径统计 / Matched scope | 基线 / Baseline | 候选 / Candidate | 变化 / Delta |
| --- | ---: | ---: | ---: |
| `src/context/`（35 文件 / files） | 12,684 | 12,767 | +83 |
| 直接改动的集成文件 / Directly modified integration files（8） | 6,037 | 6,036 | −1 |
| 合计 / Total | 18,721 | 18,803 | +82 |

统计物理行，含注释和空行，排除独立测试文件、末尾内联测试模块及仅在测试配置编译的项。清除了旧估算与结果拼接分支，新增了有效性传递和恢复检查。生产代码总量增加 0.44%，未达到减半目标。

The inventory counts physical lines, including comments and blanks. It excludes standalone test files, terminal inline test modules, and items compiled only for tests. Shared estimation and result fitting replaced redundant branches, and the changes added validity propagation and recovery checks. The measured production scope grew by 0.44%, missing the target of halving it.

### 无探针 Gateway 配对 / Uninstrumented Gateway pairs

每个场景先跑一对预热，随后以交替顺序采集五对。延迟从提交用户请求到本地供应商录制器完整收包，单位为毫秒。等待运行时探测完成后才开始回放。表中的基线、候选和倍率均使用每轮主模型请求规范化摘要一致的样本，列出中位数和范围。规范化仅替换夹具的 Aleph home 路径。后台摘要请求单独计数。

Each condition began with one warm-up pair followed by five measured pairs in alternating order. Latency runs from sending the user request through complete receipt by the local provider recorder, in milliseconds. Replay starts after runtime probing has completed. The table reports medians and observed ranges for baseline, candidate and ratios on pairs whose normalized main-model request digests match for every user turn. Normalization substitutes the fixture Aleph home path. Background summary requests are counted separately.

| 场景 / Condition | 等价配对 / Equivalent | 首次基线 / Baseline first | 首次候选 / Candidate first | 最后基线 / Baseline last | 最后候选 / Candidate last | 配对倍率 / Paired ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 5 轮，摘要关闭 / 5 history turns, summaries off | 5/5 | 658.04 [641.10–680.40] | 680.20 [638.93–697.24] | 576.22 [572.38–625.87] | 563.61 [556.62–597.96] | 1.035 [0.957–1.114] |
| 36 轮，摘要关闭 / 36 history turns, summaries off | 5/5 | 656.60 [638.84–666.05] | 672.20 [644.71–696.17] | 668.87 [655.32–677.49] | 634.55 [612.79–672.80] | 1.054 [1.007–1.091] |
| 36 轮，默认摘要 / 36 history turns, default summaries | 5/5 | 678.98 [643.31–695.20] | 663.69 [650.20–665.76] | 709.33 [682.72–719.31] | 664.11 [636.94–785.68] | 1.068 [0.900–1.121] |

下表各列为基线到候选的中位数。相同值省略范围。消息与 HTTP 字节取最后一次请求，事件行和序列化字节取该请求前的持久日志，RSS 取 Gateway 进程峰值。摘要请求数取夹具结束时已录到的请求，包含后台调度的波动。

The following medians and observed ranges show baseline to candidate. A constant value is listed once. Message and HTTP bytes come from the final request. Event counts and serialized bytes come from the log immediately before that request. RSS is the Gateway process high-water mark. Summary request counts reflect captures by fixture completion and can vary with background scheduling.

| 场景 / Condition | 事件行 / Event rows | 事件字节 / Event bytes | 消息字节 / Message bytes | HTTP 字节 / HTTP bytes | RSS MiB | 摘要请求 / Summaries |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 5 轮，摘要关闭 / 5 history turns, summaries off | 35 → 35 | 25,185 → 25,185 | 24,052 → 24,052 | 222,222 → 222,222 | 351.35 [332.61–357.89] → 349.30 [336.12–366.32] | 0 → 0 |
| 36 轮，摘要关闭 / 36 history turns, summaries off | 252 [250–252] → 250 [249–252] | 181,332 [181,047–181,332] → 181,047 [180,759–181,332] | 147,742 → 147,742 | 345,571 → 345,571 | 394.42 [389.26–410.00] → 393.74 [391.90–408.91] | 0 → 0 |
| 36 轮，默认摘要 / 36 history turns, default summaries | 252 [250–252] → 252 [250–252] | 181,332 [181,047–181,332] → 181,332 [181,047–181,332] | 147,742 → 147,742 | 345,571 → 345,571 | 398.62 [396.23–404.16] → 402.39 [396.80–413.12] | 429 [428–434] → 430 [428–434] |

三组各有 5 对请求摘要一致的计时样本。末轮收包延迟的配对倍率中位数为 1.035×、1.054×、1.068×。两组的末轮倍率范围包含慢于基线的样本。关闭摘要的两组首次收包中位数分别增加 22.16 ms 和 15.60 ms。实测结果未达到 100× 目标。

Each condition produced five measured pairs with identical normalized request digests. Median paired speedups for receipt of the final request were 1.035×, 1.054×, and 1.068×. Two conditions included individual final-request pairs in which the candidate was slower. The median time to receive the first request increased by 22.16 ms and 15.60 ms in the two conditions with summaries disabled. The measured results fell short of the 100× goal.

## 文档校对与可复跑证据 / References and reproducible evidence

- 压力估算器位于 `src/context/budget/pressure.rs`，判定与发布位于 `src/context/budget/mod.rs`，模型覆盖值在 `src/orchestrator/deps_builder/context_budget.rs` 解析。功能定位旧文把部分判定指向了估算器。/ Estimators, decisions, and model override resolution live in separate modules. The locator had pointed some decisions to the estimator. [FEATURE_LOCATOR](../../reference/FEATURE_LOCATOR.md)
- Think 的入口为 `run_turn_staged`，准备阶段为 `prepare_turn`。工具入口清理在 `tool_output::ingress::clean_for_ingress_of`。旧文仍使用 `run_turn` 和 `tool_output::hygiene::clean_result_value`。/ The current Think and ingress entries supersede the names recorded by the earlier guide. [AGENT_LOOP_CONTEXT_BUDGET](../../reference/AGENT_LOOP_CONTEXT_BUDGET.md)
- 工具回读文档现在说明多候选 marker、授权作用域及完整 marker 的预算条件。/ The trace guide now describes multiple candidates, authorization scope, and the intact marker requirement. [TRANSCRIPT_RENDERING](../../reference/TRANSCRIPT_RENDERING.md)
- `qa/context_slim/run.sh` 支持 `QA_BIN`、`QA_ROOT`、`SKIP_BUILD=1`。夹具使用 Python `websockets`，工具路径需要已安装的可信 Sandbox provider。历史臂以 `QA_HISTORY_TURNS` 设定轮数，`QA_HISTORY_MEMORY=off` 关闭后台摘要。原始记录位于工作树 `.superpowers/context-layer/` 的 `accepted-verification-matrix/`、`probe-baseline-long/`、`probe-candidate-pressure/` 和 `production-lines-accepted.tsv`。/ The runner accepts those overrides. It uses Python `websockets`, and tool cases require an installed, trusted Sandbox provider. Set `QA_HISTORY_TURNS` for the replay length and `QA_HISTORY_MEMORY=off` to disable background summaries. The worktree evidence directory holds the original paired data, probe recordings, and file manifest. [Run script](../../../qa/context_slim/run.sh)
- 复跑计时可分别选择已保存的基线和候选二进制，使用新的 `QA_ROOT` 执行 `qa/context_slim/run.sh history`。`accepted-verification-matrix/samples.jsonl` 保存每次运行的请求摘要与时间窗口，`verify_matrix_polished.py` 和 `summarize_matrix_polished.py` 记录配对顺序与聚合口径。/ To rerun timings, select either saved executable and run `qa/context_slim/run.sh history` with a fresh `QA_ROOT`. The per-run request digests and timing windows are in `accepted-verification-matrix/samples.jsonl`. The matrix and summary scripts in the evidence directory implement the pairing and aggregation.
- 图谱证据使用同源文件范围，分别位于 `aleph-context-graph/graphify-out/`、`aleph-context-polished-graph/graphify-out/` 和 `references/` 下两个项目的 `graphify-out/`。/ The evidence directory contains the baseline and candidate `graphify-out/` snapshots for the same paths, and both reference project graphs under `references/`.

## 测试结果 / Test results

| 真实 Gateway 场景 / Gateway scenario | 基线通过／失败 / Baseline pass/fail | 候选通过／失败 / Candidate pass/fail |
| --- | ---: | ---: |
| `replay` | 10/0 | 10/0 |
| `carve` | 5/0 | 5/0 |
| `ingress` | 10/0 | 10/0 |
| `breakdown` | 14/0 | 14/0 |
| `optout` | 13/0 | 13/0 |
| `gate` | 5/0 | 5/0 |
| `firstparty` | 16/0 | 16/0 |
| `overflow` | 10/2 | 12/0 |
| `usage` | 26/1 | 27/0 |
| `usage-zero` | 34/1 | 35/0 |
| `fold` | 30/4 | 34/0 |
| `image` | 16/0 | 16/0 |

| Rust 过滤器 / Rust test filter | 通过 / Passed | 失败 / Failed | 忽略 / Ignored |
| --- | ---: | ---: | ---: |
| `builtin_tools::ctx_search` | 12 | 0 | 0 |
| `builtin_tools::decompress` | 17 | 0 | 1 |
| `context::` | 555 | 0 | 0 |
| `diagnostics::checks::cache_hit_rate` | 6 | 0 | 0 |
| `diagnostics::checks::fold_economics` | 4 | 0 | 0 |
| `gateway::handlers::tool_output` | 16 | 0 | 0 |
| `harness::agent::prompt` | 16 | 0 | 0 |
| `harness::tests::budget` | 2 | 1 | 0 |
| `harness::tests::reactive_compaction` | 14 | 0 | 0 |
| `orchestrator::harness_bridge::session_seed::tests` | 1 | 0 | 0 |
| `orchestrator::harness_bridge::tests::history_input` | 3 | 0 | 0 |
| `orchestrator::harness_bridge::tests::seed_session` | 3 | 0 | 0 |
| `providers::http_provider::replay_tests` | 10 | 0 | 0 |
| `providers::metering` | 16 | 0 | 0 |
| `session::store` | 56 | 1 | 0 |
| `tools::result_processing` | 47 | 0 | 0 |
| `tools::result_store` | 30 | 0 | 0 |

基线已经存在两条清单断言失败，分别检查 Harness 文件集合与 Session Store 读取方。`the_harness_is_still_exactly_the_twelve_files_r10_names` 的实际集合多出 `control.rs`、`phases.rs` 和 `remote.rs`，`the_event_store_reader_census_matches_the_tree` 的实际集合多出 `src/gateway/handlers/observation.rs`。同版本清单比较确认两条失败在改动前已存在。Harness 行数门禁从 5,083 下降到 5,079 并通过。

The baseline fails two inventory assertions. `the_harness_is_still_exactly_the_twelve_files_r10_names` finds `control.rs`, `phases.rs`, and `remote.rs` in addition to the listed files. `the_event_store_reader_census_matches_the_tree` finds `src/gateway/handlers/observation.rs` in addition to its inventory. The same mismatches were reproduced before the change. The Harness line ratchet passes at 5,079, down from 5,083.

配置、Context 与诊断连线审计通过，相关 Rust 格式、Python 与 Bash 语法、文档相对链接和 Git whitespace 检查通过。同范围文档审计在基线和候选均返回既有的 703 条失败和 24 条提示，逐项比较一致。

The configuration, Context, and diagnostics wiring audit passed, along with Rust formatting, Python and Bash syntax, relative documentation links, and the Git whitespace check. Under identical scope, the documentation audit returned the same 703 existing failures and 24 advisories on both versions.

候选的 12 个 Gateway 场景通过 197 项断言。基线通过 189 项，8 项失败分布在原文回读指引、缓存诊断和连续折叠三条路径。用量夹具每个有 usage 的回包报告 50 个原始输入 token 和 12 个输出 token，再独立设置缓存读或写字段。诊断在 6 条可观测读时报告样本不足，在 10 条显式零读取时报告 0%。

The candidate passed 197 assertions across 12 Gateway scenarios. The baseline passed 189, with eight failures in recovery guidance, cache diagnostics, and successive folds. Each response with usage in the usage fixture reports 50 raw input tokens and 12 output tokens, with cache reads and writes set independently. The check reports insufficient observations for six measured reads and a 0% hit rate for ten explicitly observed zero reads.

折叠夹具验证单会话内的真实账本连线。相同的 12 次用户提交后，第二次折叠前的本地估算由 263,445 降到 12,809 token。`core/fold-economics` 读取两条提交记录，使用现有秒级时间窗将后续调用计入估算。折叠判定按每轮节省估算乘以观察轮数，再扣除已归因的摘要成本。此夹具的账本和重启证据限定在单会话。

The single-session fold fixture checks the live ledger. After the same twelve user sends, the local estimate before the second fold went from 263,445 to 12,809 tokens. `core/fold-economics` reads both committed records and uses its existing second-granularity time window for subsequent calls. The verdict multiplies estimated savings per turn by observed turns and deducts attributed summarizer usage. Ledger and restart evidence from this fixture covers a single session.
