# 线上桥接对照 / Online bridge comparison

固定 Windows 启动版 Core `9b4680d629`，A 使用启动版 Pi 桥接，B 使用 `729e45659a` 中的桥接。两者都使用 Pi 1.10.0、`magpie/remote-magpie/codex/gpt-6.3-astra`、相同的三条合成请求。共 16 对进程，偶数对 AB，奇数对 BA。期间有其他编译负载。这里只比较桥接，不能代表直接调用供应商或完整产品性能。 / Both arms pin the Windows startup Core and Pi CLI. A runs the original bridge and B runs the reviewed bridge, alternating order over 16 process pairs. Concurrent compilation was present. These measurements cover the bridge, not native provider or full product latency.

[进程哈希与退出码 / Process hashes and exits](candidate/live-index.jsonl) · [逐请求数据 / Request records](candidate/live.json)

|输入 / Input|组 / Arm|计划 / Scheduled|完整标签正确 / Correct among valid|最终正确 / Correct among observed decisions|无效 / Invalid|自然超时 / Timeout|全程可用 / Usable|
|---|---|---:|---:|---:|---:|---:|---:|
|Chat|A|16|15/15|15/15|0/15|0/15|14|
|Chat|B|16|16/16|15/15|0/15|3/15|12|
|Code|A|16|14/14|14/14|0/14|0/14|14|
|Code|B|16|13/13|12/13|0/13|1/13|12|
|Work|A|16|14/14|10/14|0/14|4/14|14|
|Work|B|16|12/12|11/12|0/12|1/12|12|
|总计 / Overall|A|48|43/43|39/43|0/43|4/43|42|
|总计 / Overall|B|48|41/41|38/40|0/40|5/40|36|

B 有一个完整分类标签缺少最终决策。三次 Chat 超时后回退恰好选对，按回退计。9 次可见超时的 Pi 首段均晚于 5000 ms，最早 5013.24 ms。这些持续时间用各自进程的单调时钟单独计算。不能从相减推断单程网络时间。 / One completed label in B lacks an observed decision. Three Chat fallbacks selected the expected mode by coincidence. All nine observed timeouts had a first Pi delta after five seconds. Durations are local to each clock. Their difference cannot identify one-way network time.

失败进程按零起点编号。01-B 握手超时，02-B 等待 15 秒超时，06-A 和 07-A 文件读取失败，07-B 和 08-B 队列等待失败。进程非零退出时仍保留已观察的标签和决策。缺失样本不进入分母，也不能当成成功。覆盖不全，未计算配对区间，线上改善和等价性均未证实。 / Six nonzero processes include handshake timeout (01-B), 15-second timeout (02-B), missing file (06-A, 07-A) and empty queues (07-B, 08-B). Retain observed labels and decisions from failed processes. Missing outcomes cannot establish success. Coverage is incomplete, so no paired interval, improvement or equivalence is claimed.

已完成且内容非法的分类响应计入无效率分母与分子。桥接异常单列，Core 对桥接错误的回退不能证明模型输出非法。复核原始记录后，两组均无显式 `invalid_reply failure`，原有计数不变。进程失败仍按原记录保留。

Completed malformed labels count toward both the denominator and numerator of the invalid rate. A bridge failure is separate, even when Core rejects the placeholder. Neither arm recorded an explicit `invalid_reply failure` on replay. Original counts and process failures are unchanged.

## 重跑 / Reproduce

在候选根目录设置 `PYTHONPATH=qa`，指定启动工作树、固定服务器、全新目录和 Pi CLI 路径。第一条会发送真实合成请求。即使运行失败，也要执行第二条并保留原始结果。 / From the candidate root set `PYTHONPATH=qa`. Supply the startup tree, pinned server, fresh output directory and CLI. The first command sends live synthetic requests. Run the second even after failure and retain the originals.

```bash
python -B -m mode_round2.live_pairs --live "$BASE" "$SERVER" "$OUT" "$CLI" magpie/remote-magpie/codex/gpt-6.3-astra --pairs 16
python -B -m mode_round2.live_report "$OUT" remote-magpie/codex/gpt-6.3-astra
```
