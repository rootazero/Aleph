# Windows 终端输出写入 / Windows terminal output writes

目标是降低持续输出的写入成本，逐批保留最后 8192 字节。用 VecDeque 批量淘汰和追加，跨块检查只读取上一块未结束的行。旧版逐字节取模，检查每块之前复制整个缓冲区。

The goal is cheaper streaming while preserving the last 8192 bytes. Batch eviction and append replace per-byte modulo. Cross-chunk checks read only the unfinished line, borrowing it when contiguous.

## 实测 / Measurements

Windows x64, rustc 1.99.1, c1253ed882 → 61285f064c. [原始写入 / Raw](2026-12-16-shell-tail-raw.csv) · [含检查 / Checked](2026-12-16-shell-tail-checked.csv)

| 每块字节 / Bytes | 原始 ns/次 / Raw ns per push | 倍数 / Ratio | 含检查 ns/次 / Checked ns per push | 倍数 / Ratio |
|---:|---:|---:|---:|---:|
| 1 | 10.96 → 9.59 | 1.14 | 12119 → 11079 | 1.09 |
| 64 | 743.61 → 11.89 | 62.57 | 13037 → 10679 | 1.22 |
| 1024 | 15960.84 → 36.71 | 434.82 | 24405 → 11207 | 2.18 |
| 4096 | 46860.11 → 66.99 | 699.49 | 64414 → 14043 | 4.59 |
| 8192 | 92290.14 → 191.60 | 481.68 | 109117 → 16603 | 6.57 |
| 16384 | 91063.28 → 180.08 | 505.69 | 未测 / Not measured | |

每侧预热 5 轮，正式 30 轮交替先后顺序。每轮总纳秒除以次数，取中位数，再用两侧中位数计算倍数。每轮核对两版保留字节和计数。含检查路径每次写入一行，含匹配、锁和通知，没有等待者。两侧共用工作树的检查规则、regex 1.13.2 和 tokio 1.54.2。没有测量进程启动、审批、传输或端到端时延。详见[实机对照](2026-12-16-shell-pve.md)。

Each side warmed up for five rounds, followed by 30 alternating paired rounds. Ratios compare medians of elapsed nanoseconds divided by iteration count. Each pair checks retained bytes and totals. Checked writes include one LF-terminated line, scanning, locks and notification with no waiters. Both use the working tree pattern catalog, regex 1.13.2 and tokio 1.54.2. Process startup, approval, transport and [end-to-end latency](2026-12-16-shell-pve.md) are outside this benchmark.

## 复跑 / Reproduce

在仓库根目录使用已有离线 Cargo 缓存。 / Run at the repository root with a populated offline Cargo cache.

```sh
python qa/sandbox/bench_live_tail.py c1253ed882 61285f064c
python qa/sandbox/bench_live_tail.py c1253ed882 61285f064c --shell
```
