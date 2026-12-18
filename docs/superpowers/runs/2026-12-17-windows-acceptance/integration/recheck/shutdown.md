# 合并复核 / Merge review

2026-12-18 · `main` `83464d9b95` · `mode/m3r-final` `d5ccfeb973` · [上次验证 / Prior checks](README.md) · [逐条数据 / Per-trial evidence](shutdown.json)

建议合并正确性修复。`498cfb2208` 以来只改线上 QA、回归测试和验证文档。未改产品、分类预算、调用次数或授权。百倍提速是愿望，双会话首响应没有稳定改善的证据。Windows 分片覆盖与交互边界见上次验证。未验证非提权 RDP 前台行为，不能据此宣称桌面端到端验收通过。

Recommend merging the correctness fixes. Only live QA, regression tests and documentation changed since `498cfb2208`. Product code, routing budget, call counts and authorization remain unchanged. The 100× goal is aspirational. No consistent first-content gain was established. Prior checks document Windows shard coverage. Non-elevated RDP foreground interaction remains unverified.

## 请求收尾 / Request shutdown

Core 回退并保存历史后，分类线程可能仍在等 Pi。原脚本提前检查错误、关闭标准输入，并在未完成请求之前输出客户端退出记录。迟到错误可能漏报、归入下一条或导致报告无法解析。`5a2634be58` 将错误检查和样本边界放到请求结束后。`d5ccfeb973` 在关闭客户端前等待活跃请求，请求和日志共用原有 45 秒收尾期限。测试先复现了退出时仍有一个活跃请求，修复后为零。模式测试 84 项通过，独立复审未发现新的阻塞。

After Core commits a fallback, Pi may still be classifying. Early error checks and stdin closure could lose or induce failures. Early exit markers could shift an error into the next trial or invalidate the report. `5a2634be58` defers error checks and delimiters. `d5ccfeb973` waits before closing clients within the existing shared 45-second shutdown budget. Active requests at close dropped from one to zero in the regression. All 84 mode tests passed. Independent review found no further blocker.

## 同一 Windows Core 上的 Pi RPC / Pi RPC on one Windows Core

A 使用 `9b4680d629` 的桥接，B 使用各批候选。按 AB/BA 交替，每进程依次运行 Chat、Code、Work，模型为 `magpie/remote-magpie/codex/gpt-6.3-astra`。运行 `qa/mode_round2/live_pairs.py` 与 `live_report.py`，参数见[线上验证](../../../2026-12-16-mode-recovery/live.md)。数据按批次保留进程索引、哈希、失败和缺失项。三批不合并。

A used the `9b4680d629` bridge. B used each batch’s candidate. Each alternating AB/BA process ran Chat, Code and Work in order on the same pinned Core and model. See [live commands](../../../2026-12-16-mode-recovery/live.md). Separate batches retain process indexes, hashes, failures and missing cases.

|批次 / Batch|观察 / Observation|
|---|---|
|19|修复期间资产哈希变化，保护检查中止。仅保存前三对。 / Asset change stopped the run after three pairs. Excluded from final comparison.|
|20|B 的 02、03 在握手超时，10、11、13 在回退后读到 RPC 提前结束，`stream` 第 123 行。五个进程均非零。 / B had two handshake timeouts and three premature RPC EOFs following fallback. All five exited nonzero.|
|21|A 的 13 在加载 TLS 证书时文件缺失，未进入分类。B 全部 16 个进程正常退出，48 条均可核验。 / A lost process 13 before classification due to a missing TLS certificate. All 16 B processes exited cleanly with 48 usable cases.|

|21 · 模式 / Mode|A 正确标签 / valid correct|B 正确标签 / valid correct|A 最终正确 / final|B 最终正确 / final|A 超时 / timeout|B 超时 / timeout|
|---|---|---|---|---|---|---|
|Chat|15/15|16/16|15/15|16/16|2/15|1/16|
|Code|15/15|16/16|15/15|16/16|0/15|0/16|
|Work|15/15|16/16|14/15|13/16|1/15|3/16|
|总计 / Total|45/45|48/48|44/45|45/48|3/45|4/48|

两侧各模式无效响应与桥接错误均为零，分母同最终正确率。七次超时在 Pi 桥接计时中首段均超过五秒，完整标签虽正确，仍按实际回退计入最终选择。A 缺一对的三条输入，按约定不计算完整配对区间，不宣称质量等价或原生供应商表现。Design 只在冻结语料覆盖。

Both sides recorded zero invalid responses and bridge failures in each mode using the final-selection denominators. In all seven timeouts the bridge measured over five seconds to first text. Final selections count actual fallbacks. Missing A inputs prevent the planned complete-pair interval. No equivalence or native-provider claim follows. Design was covered only by the frozen corpus.
