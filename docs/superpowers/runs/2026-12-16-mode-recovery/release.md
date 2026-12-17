# Release 配对测量 / Paired release measurements

## Windows x64 MSVC

[Auto](candidate/windows-release-auto.jsonl.gz) 和[搜索](candidate/windows-release-search.jsonl.gz)各 16 对。[双会话](candidate/windows-release-sessions.jsonl.gz)的第 15 对候选缺失路由计时，保留失败并追加 17、18，合计 17 对有效。以下单位为 ms，区间对应候选减对照。首轮与后续轮取自单会话。搜索列最终回答耗时。

Auto and search each retained 16 measured pairs. The dual-session candidate lacked a route timer in pair 15. Two additional pairs brought the usable count to 17. Intervals show candidate minus control in ms. First and later turns use the single-session series. Search rows measure final answers.

|场景 / Case|p50 A → B|95% CI Δp50|p95 A → B|95% CI Δp95|AB / BA|
|---|---:|---:|---:|---:|---:|
|Auto|106.09 → 105.72|−4.42, 4.05|146.43 → 155.94|−6.92, 24.02|0.81 / −1.41|
|First|134.85 → 137.22|−8.00, 7.68|156.05 → 233.45|−9.25, 87.09|4.42 / −0.01|
|Later Auto|102.93 → 102.28|−3.81, 5.36|121.32 → 144.55|−20.24, 38.50|−0.45 / −1.28|
|Fixed|96.43 → 94.86|−4.39, 2.84|129.77 → 119.53|−23.18, 41.59|−3.01 / −0.54|
|Dual Auto|100.09 → 101.35|−0.15, 3.24|144.37 → 146.17|−11.73, 10.93|1.86 / 0.26|
|Dual first|143.21 → 137.78|−17.80, 17.90|160.87 → 201.01|0.47, 47.71|−2.58 / −5.43|
|New session|112.31 → 113.30|−5.97, 6.73|135.65 → 128.74|−16.69, 8.46|−2.81 / 5.04|
|0 searches|126.14 → 121.54|−19.23, 8.99|156.35 → 170.74|−15.91, 27.88|12.39 / −7.48|
|1 search|681.27 → 685.11|−38.52, 33.55|842.32 → 1237.53|−101.30, 482.67|10.37 / 2.85|
|2 searches|810.33 → 813.15|−43.00, 65.95|1265.75 → 1069.43|−217.94, −8.48|11.01 / −25.29|

Auto 的 p50 与 p95 均未证实提速。双会话首轮 p95 变慢，重复搜索完成 p95 变快。分组多且方向不一，保留两者。初次编译中断后沿用缓存，重验了工作树、子模块和锁文件。 / Neither Auto percentile establishes a speedup. Dual-session first-turn p95 worsened while repeated-search completion p95 improved. Both observations are retained across multiple comparisons. After interruption the build reused its cache and rechecked the checkout, submodules and lockfile.

- A `2a7b79c4ce06e4c907d1d51fb77ab80a81067da38257413b59e3e87459c67bbe`
- B `fe6557de8e9d4ec9bf39d56757da93e45fb0153ccab2cc19019df8543f74caef`

对照 `9b4680d629`，候选 `72911502b6`。两版均使用单任务、禁用增量的 `cargo build --offline --locked --release -p alephcore --bin aleph-server`。使用 Web v1 和脚本响应。排除预热组 0，以完整进程对为单位重采样 10,000 次。差值为候选减对照，单位 ms。AB 和 BA 是两种执行顺序下各进程对 p50 差的中位数。

Control `9b4680d629` and candidate `72911502b6` use the release command above with one build job and incremental compilation off. Each Web v1 series uses scripted responses, excludes warmup group 0 and bootstraps complete process pairs 10,000 times. Differences are candidate minus control in ms. AB and BA show median within-pair p50 changes by order.

## Debian x86_64

[Auto](candidate/debian-release-auto.jsonl.gz) 第 7 组对照计时条数不符合预期。保留原样本，追加第 17、18 组。有效组 17 对。[双会话](candidate/debian-release-sessions.jsonl.gz)和[搜索](candidate/debian-release-search.jsonl.gz)各 16 对。表中 Auto 为首响应，搜索为最终回答。区间都跨零，不能确认提速或等价。

The Auto control had an unexpected route timer count in group 7. The archive retains that group and adds groups 17 and 18, giving 17 valid pairs. Dual-session and search each have 16 pairs. Auto rows measure first response and search rows measure the answer. Every interval below includes zero. The results establish neither a speedup nor equivalence.

|场景 / Case|p50 A → B|95% CI Δp50|p95 A → B|95% CI Δp95|AB / BA|
|---|---:|---:|---:|---:|---:|
|Auto|452.00 → 448.69|−5.00, 1.21|473.53 → 473.35|−5.20, 2.09|−3.31 / −0.83|
|Dual Auto|451.13 → 450.97|−3.63, 3.02|470.09 → 471.53|−2.54, 4.03|0.73 / −1.53|
|New session|448.90 → 445.97|−6.73, 5.26|461.26 → 458.80|−5.44, 2.45|−1.65 / −0.33|
|Search ×0|450.21 → 458.90|−0.27, 12.50|480.68 → 472.73|−7.95, 0.45|−2.67 / 2.62|
|Search ×1|1202.59 → 1197.43|−12.14, 6.10|1225.08 → 1226.29|−5.34, 7.77|−3.87 / −0.77|
|Search ×2|1931.76 → 1933.75|−9.60, 11.81|1968.69 → 1960.43|−20.15, 8.53|6.07 / −4.16|

首次编译因 OOM 终止，内核记录 rustc 匿名驻留 13,276,532 KiB。外层退出 0，未生成程序。重试使用 12 GiB 临时交换空间，核对完成标记、退出码、样本和程序哈希后确认交换文件已移除。

The first compile lost rustc to OOM at 13,276,532 KiB anonymous RSS. The outer zero exit produced no executable. The retry used 12 GiB temporary swap. Completion marker, exit, sample identities, binary digests and swap file removal were verified.

```text
A 297e18151c7fc1b5d1420ec99ac46f7c0bf78fe34f7cc92a83a347f1a19de066
B 39e6aff98238608fb85123b3195f8ef7b99c223436ce8050ce89592a718dcd47
```

从仓库根目录逐组重算，输出包括冷启动、首轮、固定模式和后续 Auto。 / Recompute one series at a time from the repository root, including startup, first turn, fixed mode and subsequent Auto where applicable.

```bash
export PYTHONPATH=qa
for file in docs/superpowers/runs/2026-12-16-mode-recovery/candidate/*-release-*.jsonl.gz; do
  python -B -m mode_round2.report "$file" || exit 1
done
```
