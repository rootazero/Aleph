# 模型目录与用量结算验证 / Model catalog and usage settlement verification

- 日期 / Date · 2026-12-09
- 基线 / Baseline · `a4e8abd9b3`
- 环境 / Environment · macOS arm64, SQLite 3.50.4

## 参考与取舍 / References and approach

| 方面 / Area | 本地 Pi 参考 / Local Pi reference | Aleph 变更 / Aleph change |
|---|---|---|
| 费率 / Tariffs | 已安装 `pi-ai` 按有效模型费率计算，条件档位包含缓存读写。 / Installed `pi-ai` prices the resolved model and counts cache reads and writes toward tier thresholds. | 目录、实际 HTTP 尝试与 `list_models` 复用 Rust Core 费率解析，保留连接证据、配置覆盖及缺价语义。 / The catalog, concrete HTTP attempts, and `list_models` share Core resolution with endpoint evidence, configuration overrides, and missing-price semantics. |
| 模型身份 / Model identity | `usage-totals.js` 按报告模型归组，并支持回退至请求身份。 / `usage-totals.js` groups by reported model with a request identity fallback. | 持久记录出站与报告模型。身份不同时依赖对应连接的证据，并保留未知费用。 / Persist both model IDs and require evidence from the active connection when they differ. |
| 用量展示 / Usage UI | 本地 `pi-cc-extensions` footer 分开展示上下文与累计用量。 / The local `pi-cc-extensions` footer separates context and cumulative usage. | 继续复用 Core 的授权团队报表与共享 Panel，显示已结算的费率来源及设置中有效的档位。 / The authorized Core reports and shared Panel expose settled tariff provenance and effective tiers in settings. |

指定的 `/Volumes/TBU4/Github` 未挂载，`pi.dev/models` 无法解析，独立 `pi-usage` 源码未取得。本次参考为已安装的 Pi 1.8.0 与本地 `pi-cc-extensions`。Graphify 刷新了 Aleph 24 个相关文件与 Pi 7 个参考文件的聚焦图谱。完整仓库更新未在本次运行中结束。 / The specified checkout was unmounted, DNS failed for `pi.dev/models`, and the standalone `pi-usage` source was unavailable. The comparison uses the installed Pi 1.8.0 and local `pi-cc-extensions`. Graphify refreshed focused snapshots of 24 Aleph files and seven Pi reference files. The repository-wide refresh did not complete during this run.

## 结算样本 / Settlement fixtures

| 条件 / Fixture | 基线 / Baseline | 实施后 / Candidate |
|---|---|---|
| 官方 Anthropic Opus 5.5，100,000 输入、10,000 输出 / Official Anthropic Opus 5.5, 100,000 input and 10,000 output | $0.75，完整 / complete | $0.60，完整，官方端点 / complete, direct |
| Sonnet 4.5 输出已包含 2,500 推理 Token / Sonnet 4.5 with 2,500 reasoning tokens included in output | $0.45，部分缺价 / partial | $0.45，完整 / complete |
| 本地测试模型，无配置且无参考价 / Local fixture model with no configured or reference rates | 未知 / unknown | 未知 / unknown |
| 本地测试模型，100,000 输入、10,000 输出，配置阈值 99,999 和 100,000 / Local fixture with 100,000 input and 10,000 output and configured thresholds of 99,999 and 100,000 | 未知 / unknown | $0.25，完整，使用 99,999 的档位 / complete, at the 99,999 threshold |

同机基准提取两版真实费率实现、共用别名代码和候选版的精确模型记录，使用最小提供商夹具，以优化构建执行。每行交替测量两版各 21 批，每批 100,000 次，p95 取第 20 个排序样本。耗时覆盖进程内费率解析与计算。 / The microbenchmark uses actual pricing code from both revisions, shared aliases, and the candidate's exact model facts with a minimal provider fixture. It alternates 21 optimized batches of 100,000 operations per revision. The p95 is the 20th sorted sample. Timing covers in-process tariff resolution and calculation.

| 样本 / Fixture | 基线 / Baseline p50 / p95 | 实施后 / Candidate p50 / p95 |
|---|---:|---:|
| Opus 5.5 | 4.276 / 4.301 µs | 1.889 / 1.902 µs |
| Sonnet 4.5 | 5.539 / 5.645 µs | 5.543 / 5.639 µs |
| 配置费率的本地模型 / Configured local model | 4.587 / 4.667 µs | 4.656 / 4.785 µs |

价格基线由当前检出的旧费率与别名代码生成，包含推理的覆盖差异也由 `cargo test` 在旧实现上复现。现有已入库的 Anthropic 精确端点数据成为出站结算来源。在线厂商目录和新价格仍需来源证据。 / The checked-out previous pricing and alias code produced the baseline. A Rust regression reproduced the inclusive-reasoning coverage failure. Existing exact Anthropic endpoint facts now feed settlement. Newly published vendor data still requires source evidence.

## 同数据 SQL 测量 / Matched SQL measurement

`qa/model_usage_sql_benchmark.py` 用 seed `20261209` 构造 200,000 条 trace，其中 149,908 条含用量，团队范围内有 15,053 次可见尝试。每轮交替执行基线和候选查询，15 轮，断言原有 15 列逐行相同，并验证新增的来源计数。 / The fixture contains 200,000 traces with 149,908 usage-bearing rows and 15,053 attempts in the authorized team scope. Fifteen alternating executions verify equality of the original 15 columns and check the provenance counts.

| Team Runs 规格 / Query | 基线 / Baseline p50 / p95 | 实施后 / Candidate p50 / p95 |
|---|---:|---:|
| 同一查询范围，候选增加来源聚合 / Same scope, candidate also aggregates provenance | 56.170 / 59.282 ms | 60.495 / 63.747 ms |

另测将来源提取直接内联以及压缩成单个 CASE。这两种写法在各自的配对运行中均比基线慢，因此保留物化 CTE 并沿用团队时间索引。插入和磁盘大小的脚本数据来自更早的历史用量重构对照，无法归因于本次费率变更。 / Separate paired runs tested inline extraction and a compact CASE. Both slowed their corresponding baselines, so the materialized CTE and team/time index remain in use. The script's insert and storage figures compare the earlier history-query refactor and do not measure the tariff change.

以 Git 中相同的 18 个生产文件为范围，基线 14,354 行，候选 14,827 行。删除了重复的目录费率合并，新配置校验、端点结算和报表投影使生产代码净增 473 行。 / Across the same 18 production files, the baseline has 14,354 lines and the candidate 14,827. Removing duplicate tariff merging reduced existing logic, while validation, attempt settlement, and reporting resulted in a net increase of 473 lines.

| Web 包 / Web package | 基线 / Baseline | 实施后 / Candidate |
|---|---:|---:|
| 109 个文件的字节数，含 gzip 与 Brotli 副本 / 109 files, including gzip and Brotli variants | 23,081,812 B | 23,084,479 B |
| 应用 JavaScript，Brotli / App JavaScript, Brotli | 248,540 B | 249,115 B |

在相同机器上分别从基线快照和候选检出执行 `CARGO_NET_OFFLINE=true just panel-tsx-web`，使用缓存的 `wasm-bindgen` 0.2.129。 / Both packages were built on the same machine with `CARGO_NET_OFFLINE=true just panel-tsx-web` and cached `wasm-bindgen` 0.2.129.

## Gateway 与界面复验 / Gateway and UI verification

- `qa/model_usage_gateway.py --configure-tariff` 通过真实 Desktop IPC 更新本地 Anthropic 协议夹具的模型费率。每次返回 100 输入和 12 输出 Token，两个配置版本分别结算为 $0.00026 和 $0.00032。重启后两份报表、原无价格报表和尝试去重都通过。配对 Web 普通成员可访问自己的团队，跨团队请求被拒绝。 / The real Desktop IPC applies two cost revisions to a local Anthropic-protocol fixture. Each attempt reports 100 input and 12 output tokens, yielding $0.00026 and $0.00032. Reopen preserves both reports, the earlier unpriced report, and attempt uniqueness. The paired Web member can access its own team and is denied access to another team.
- 同一候选 Gateway 挂载共享 Web 包。Chromium 配对后，Team Runs 显示 `$0.00026`、一次完整配置计价，模型提供商页显示从 100 和 101 个输入 Token 起的两个生效档位。桌面传输通过真实 IPC 验证，共享界面通过完整 NSH 测试验证。 / Chromium paired with the candidate Gateway serving the shared Web package. Team Runs shows `$0.00026` and one complete configured charge. Provider settings show both effective tiers, starting at 100 and 101 prompt tokens. Desktop transport was verified over real IPC. Full NSH tests cover the shared interface.
- `CARGO_NET_OFFLINE=true just panel-tsx-test` 通过 614 项共享 Panel 测试、类型检查和 53 项 Web 宿主测试。 / All 614 shared Panel tests, the type check, and 53 Web host tests passed.
- 最终 Rust 定向套件覆盖定价、模型目录、HTTP 尝试、计量、spend、provider RPC、团队与 trace。首次 8 线程运行中有 487 项通过，目录发现测试 `same_scope_failure_keeps_last_good_inventory` 的挂起状态断言失败。同一二进制串行及再次使用 8 线程重跑，均为 488 项全部通过。 / The final Rust suite covers pricing, the catalog, HTTP attempts, metering, spend, provider RPC, teams, and traces. The first eight-thread run had 487 passes and `same_scope_failure_keeps_last_good_inventory` failed its pending-state assertion. The same binary passed all 488 tests both serially and in a second eight-thread run.
- 全库 Rust 套件在修改后期的候选上两次中止。默认测试线程栈在 ACP 测试溢出，16 MiB 线程栈在 Gateway 定时任务测试溢出。两次运行也出现浏览器等模块测试失败。未建立基线同测结果。 / The broad Rust suite aborted twice on a late candidate build. An ACP test overflowed the default stack and a Gateway cron test overflowed a 16 MiB stack. Both runs also reported failures in browser and other modules. A matched baseline run was unavailable.
- 对这次各只有一个已观测尝试的报告，Desktop IPC 和配对 Web RPC 各采样 25 次，p50 / p95 分别为 0.614 / 0.792 ms 和 0.739 / 1.062 ms。 / With one observed attempt per report, 25 samples each gave p50 / p95 of 0.614 / 0.792 ms over Desktop IPC and 0.739 / 1.062 ms over paired Web RPC.

## 入口与用量边界 / Entry points and usage boundary

- 用量结算使用 Core 实际送出的提供商配置。费率归并发生于请求已观察到用量时，配置版本随尝试持久化为当时的金额、覆盖状态及来源。 / Settlement uses the Core provider configuration captured by the dispatch. An observed attempt persists the resulting amount, coverage, and provenance at settlement time.
- 现有 OpenAI 兼容原始流转发 `HttpProvider::stream_raw` 绕过带团队归属的 Core 用量装饰器。 / The existing raw OpenAI-compatible forwarding path `HttpProvider::stream_raw` bypasses Core's team-attributed usage decorator.
- 文档已更正目录和出站结算分别读两套费率的描述，以及将 `input_tokens_above` 视为包含下界的配置注释。目录线协议用包含下界传输，配置使用严格比较。 / The reference now describes shared tariff resolution. The configuration comment now marks `input_tokens_above` as strict, while the catalog's wire threshold is inclusive.
