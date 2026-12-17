# Debian 首响应与恢复 / Debian latency and recovery

在 Debian-test 使用同一合成回放。启动版 `9b4680d629` 的开发构建 SHA-256 为 `8afecfe24cc08bf38de9562a4c8156a4cc2ed0ada2c71b13aba0b3f405848b44`。候选 `729e45659a` 的生产源码对应 `cf860c7c5fbc1edc9e0d97d96c3c44f4dbe1c15c47dd5a26ab427b289540f0c8`。固定启动版加源码补丁的构建可能保留启动版的 Git 标记。每行分别比较同一种传输，单位为毫秒。

Both dev binaries used the same synthetic replay on Debian-test. The candidate was built by applying its source changes to the startup checkout, so embedded Git metadata may identify the startup revision. Compare within rows only. Latency ends at the first nonempty client chunk. Routing is a nested Core duration. All times are in milliseconds.

|路径 / Path|每侧次数 / n per side|启动版 p50 / p95|候选 p50 / p95|
|---|---:|---:|---:|
|[Desktop IPC](candidate/desktop-ipc.json) Auto|120|119.420 / 185.24|119.395 / 184.57|
|IPC 首轮 / First|20|182.87 / 194.82|181.59 / 186.88|
|IPC 后续 Auto / Later|100|117.845 / 130.30|118.045 / 129.09|
|IPC 固定 / Fixed|40|114.79 / 120.08|115.06 / 119.90|
|IPC 路由 / Routing|120|5 / 7|5 / 7|
|[Web v1](candidate/linux-web.json) Auto|84|507.590 / 592.22|510.235 / 581.34|
|Web 后续 Auto / Later|70|506.035 / 537.77|508.670 / 538.52|
|Web 固定 / Fixed|28|502.92 / 517.48|503.66 / 513.34|

IPC 四批的 Auto 中位数依次为 119.435→120.750、119.725→119.395、118.280→118.470、119.585→119.485。每批先运行的一侧更快。按 20 对完整进程重采样，候选减启动版 p50 的 95% 区间为 [−1.28, 1.33]，p95 为 [−4.95, 2.02]。顺序仅按批次交替，没有证实提速。测量时暂停本任务的编译，完成后恢复。首次抓取时索引仍在写入，校验失败，待八次退出后重新核对 57 个文件的 SHA-256。

IPC used four alternating batches. The first side in each batch was faster. The intervals above resample whole process pairs and do not establish a speedup. The task's compiler was frozen during IPC measurement, then resumed. An early copy failed hash verification while the index was changing. All 57 files were verified again after completion.

`mode_round2.run` 调用 `web=True`，产物为 `web.log`。最初目录名含 ipc，归档改为 Web。第 4 对候选在暂停期间超时，第 14 对启动版缺少一条路由计时。两对均保留并从主统计成对排除，[单独复跑](candidate/linux-web-retries.json)均通过。Web 后续 Auto 中位数差的 95% 区间为 [+0.32, +5.79]，存在变慢信号，无法仅据此归因。首响应分布不代表线上模型。

The Web driver used paired Web v1 despite the original directory name. The candidate in pair 4 timed out during a pause. The control in pair 14 lacked one route timer. Both failed pairs remain in the archive and were excluded together with their counterparts. Both separate retries passed. Later Web Auto turns show a possible slowdown. These samples neither identify its cause nor measure live inference.

[重启和插件日志](candidate/recovery-reload.json)记录两次强制中断后的恢复和三次热替换。旧记录恢复为 Chat，保留模式的对照按原模式恢复。每次替换均观察到 A、旧请求被拒、两次 B。此处未测量替换期间已派发的调用。

Recovery followed two forced stops. A legacy record resumed as Chat and the control retained its mode. Three reload trials each observed A, refusal of a stale request and two B calls. These trials do not cover a handler already in flight.

## 复现 / Reproduction

在隔离的 Linux 工作树根目录运行，`BASE` 和 `SERVER` 使用上述固定程序。`out` 为可信路径下的新私有目录。每个 IPC 批次的首个进程仅预热。历史无传输字段的数据单独重算。

Run at the isolated Linux checkout root with pinned binaries and a new private output directory under trusted ancestors. Each IPC invocation warms up once. Keep historical captures without transport metadata separate.

```bash
export PYTHONPATH="$PWD/qa" TMPDIR="$out"
for step in 1-base 1-new 2-new 2-base 3-base 3-new 4-new 4-base; do
  exe=$SERVER
  if [[ $step == *-base ]]; then exe=$BASE; fi
  python3 -B qa/mode_profiles_bench.py "$exe" "$out/$step"
done
python3 -B -m mode_round2.desktop_batches "$out" > "$out/desktop.jsonl"
python3 -B -m mode_round2.run "$BASE" "$SERVER" "$out/web" --start 0 --pairs 17
for name in desktop-ipc linux-web linux-web-retries; do
  python3 -B -m mode_round2.report "docs/superpowers/runs/2026-12-16-mode-recovery/candidate/$name.jsonl.gz"
done
```
