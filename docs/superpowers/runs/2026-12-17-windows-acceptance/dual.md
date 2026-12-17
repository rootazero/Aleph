# Windows 双会话首轮复测 / Windows dual-session first-turn recheck

[样本与统计](dual.json)来自本机 Windows 的两个固定 release 程序。A 为 `9b4680d629`，B 为 `72911502b6`，后者与 `191d7f2e6c` 的产品代码相同。噪声对照两侧均用 B。每个进程依次运行两个会话，各八轮。主指标只取第一个会话第一轮的首个有效内容。该实验不能测试两个会话同时竞争锁。

[Samples and estimates](dual.json) use two pinned local Windows releases. A is `9b4680d629`. B is `72911502b6`, with the same product sources as `191d7f2e6c`. The noise control uses B twice. Each process runs two sequential sessions of eight turns. The primary endpoint is the first useful content of the first turn of session one. This does not exercise concurrent session lock contention.

| 批次 / Batch | AB + BA | p95 A → B (ms) | Δ p50 (ms) | Δ p95 (ms) | 95% CI Δ p95 (ms) |
|---|---:|---:|---:|---:|---:|
| dual1 | 9 + 7 | 158.01 → 185.38 | −1.76 | +27.37 | [−17.72, 42.94] |
| noise1 B/B | 8 + 9 | 158.50 → 143.85 | −2.58 | −14.65 | [−22.50, 2.78] |
| dual2 | 8 + 8 | 141.35 → 149.68 | +5.485 | +8.33 | [0.47, 12.44] |

第二批显示回退，首批按顺序拆分方向相反。同程序对照也有明显波动。每批只有 16 或 17 对，最近秩 p95 就是最大值。不能宣称提速或归因于某个内部阶段。首批第 4、14 对的 B 和噪声批第 1 对的对照缺少路由计时，整对剔除，原错误保留。每批排除预热组 0。

The second batch regressed. The first changed sign by order and even the identical-binary control varied. At 16 or 17 pairs, nearest-rank p95 is the maximum. Neither an improvement nor an internal cause is established. Missing route timers excluded whole pairs 4 and 14 in dual1 (B) and 1 in noise1 (control). Errors and warmup group 0 remain in the records.

从 `qa` 运行以下命令。首批和噪声批分别追加两对，第二批无需追加。每次使用新目录。 / Run from `qa` with fresh paths. Append two pairs for dual1 and noise1 only.

```sh
python -B -m mode_round2.run "$A" "$B" "$OUT" --start 0 --pairs 17 --sessions 2
python -B -m mode_round2.run "$A" "$B" "$MORE" --start 17 --pairs 2 --sessions 2
python -B -m mode_round2.report "$OUT/samples.jsonl" "$MORE/samples.jsonl"
```

数组依次为对照与候选 p95、p50 差、p95 差、p95 差区间两端。按完整进程对重采样 10,000 次，种子 1213。`to_strategy`、`to_router`、`to_exec` 分别从发送至策略请求、策略请求至路由请求、路由请求至执行请求，均取 Python 单调时钟。路由时长来自 Core。峰值内存单位 MiB，其余单位毫秒。

Arrays give control and candidate p95, median and p95 differences, then both p95 difference bounds. Resample intact process pairs 10,000 times with seed 1213. `to_strategy`, `to_router` and `to_exec` are successive Python monotonic intervals from send through strategy, router and execution request arrivals. Routing duration comes from Core. Units are milliseconds except peak memory in MiB.
