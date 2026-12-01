# Browser Provider follow-up / Browser Provider 后续验收

## Linux Gateway memory / Linux Gateway 内存

在同一台 Linux 真机上重新交替运行三组基线与候选，每组通过真实 Chromium 打开页面、读取快照并退出到零浏览器进程。基线与候选是上轮验收记录中的同一对优化构建，SHA-256 分别为 `c83dbe8ac059280a40099dc542d5a7c287b8d50c5cee72ed2325a555dca02c00` 和 `bb030b03c5181195ed953500255ee76c718347e2fcf3c1032984bf0b8cd76b64`。

The same two optimized executables from the previous run were measured on the same Linux host in three alternating pairs. Each pair opened a real Chromium fixture, read its snapshot, and reached zero Browser processes after shutdown. [Measurement procedure](2026-12-01-browser-provider-verification.md) · [Linux harness](../../../qa/browser_provider/measure_linux.py)

| PSS Phase / 阶段 | Baseline / 基线 KiB | Browser Provider / 候选 KiB | Change / 变化 |
|---|---:|---:|---:|
| Cold Gateway / Gateway 冷态 | 135,311 | 131,728 | −3,583 (−2.65%) |
| Active Gateway / Gateway 活跃 | 149,677 | 145,773 | −3,904 (−2.61%) |
| Active Gateway plus Browser tree / 活跃合计 | 570,692 | 578,602 | +7,910 (+1.39%) |
| Stopped Gateway / Gateway 停止后 | 150,055 | 147,801 | −2,254 (−1.50%) |
| Cold and stopped Browser tree / 冷态及停止后浏览器树 | 0 | 0 | 0 |

旧候选在上轮的冷态 PSS 为 156,450 KiB，本轮为 131,728 KiB。逐文件清空页缓存并通过 `fincore` 确认零缓存后，基线与候选在首个应用 RPC 前的可执行段 PSS 区间分别为 58,582–59,178 与 58,366–59,018 KiB。用相同二进制仅对可执行段施加 `MADV_RANDOM`，得到候选 58,746–59,482 KiB，对照为 58,670–59,450 KiB。这两个单变量试验均未复现先前超过 20 MiB 的冷态差距。

The unchanged candidate measured 156,450 KiB cold in the earlier run and 131,728 KiB here. After evicting the individual executable from the file cache and confirming zero cache residency with `fincore`, pre-RPC executable mapping PSS was 58,582–59,178 KiB on the baseline and 58,366–59,018 KiB on the candidate. The candidate mapped 58,746–59,482 KiB with `MADV_RANDOM` on its executable segment and 58,670–59,450 KiB under the control. Neither manipulation reproduced the earlier cold gap. The two runs leave the repeatability of the Gateway saving open.

在相同候选上交替测试默认、4 个、2 个 Tokio 工作线程，各两次。Gateway 冷态 PSS 中位数依次为 128,917、129,231、127,823 KiB，整进程线程数依次为 24、16、14。4 线程的中位数更高，2 线程仅节省约 1.1 MiB。 / Two alternating runs each at the default, four, and two Tokio worker threads reduced the total Gateway thread count from 24 to 16 and 14. Median cold PSS was 128,917, 129,231, and 127,823 KiB, respectively. The two-thread setting saved about 1.1 MiB and would change Gateway concurrency for every workload.

## Linux allocator trade-off / Linux 分配器取舍

相同候选二进制在默认 glibc、`glibc.malloc.arena_max=2`、以及仅对 Gateway 定时调用 `malloc_trim` 三种条件下各交错执行三次。每次都完成真实浏览器的启停和崩溃恢复检查。另用 16 个并发 WebSocket 客户端，每客户端执行 30 次 `capabilities.describe`、`tools.catalog` 和 `browser_config.get` 的轮替请求，交错比较默认设置和两个分配区各四次。合并三个 RPC 的每轮 p95 中位数从 17.88 ms 上升到 37.28 ms，480 个请求的总耗时中位数从 317.68 ms 上升到 451.85 ms。保留 glibc 的默认并发策略。

Three interleaved runs each compared the same candidate under stock glibc, a two-arena cap, and periodic `malloc_trim` scoped to the Gateway. Each completed real browser lifecycle and crash recovery checks. A separate 16-client WebSocket workload ran 30 mixed passive RPCs per client, with four interleaved runs each for stock glibc and two arenas. The median run p95 rose from 17.88 ms to 37.28 ms, and elapsed time for 480 requests rose from 317.68 ms to 451.85 ms. The release keeps glibc's default arena policy.

| PSS Phase / 阶段 | Stock / 默认 KiB | Two arenas / 两个分配区 KiB | Periodic trim / 定时回收 KiB |
|---|---:|---:|---:|
| Cold Gateway / Gateway 冷态 | 133,650 | 130,433 | 131,115 |
| Active Gateway / Gateway 活跃 | 145,758 | 141,986 | 143,803 |
| Active Gateway plus Browser tree / 活跃合计 | 581,034 | 579,215 | 584,531 |
| Stopped Gateway / Gateway 停止后 | 147,498 | 143,817 | 146,196 |

## Compact Linux release / Linux 紧凑发布构建

Linux 发布流水线与从源码打包 NSH 的入口对 `alephcore` 使用 `opt-level=s` 和 64 个 codegen units，并在发布前剥离 Gateway 副本的符号。三种构建各完成三次交错实测，每次启动真实 Chromium 并验证空闲、停用、崩溃清理和重新启动。紧凑版较同轮的原发布版少用 23.95 MiB Gateway 冷态 PSS，较重构前基线少用 3.79 MiB。活跃时 Gateway 与浏览器合计较原发布版少用 23.34 MiB，较重构前基线多用 4.73 MiB。 [发布构建入口](../../../scripts/build_release_binaries.sh)

The Linux release workflow and source-built NSH packaging use size optimization and 64 codegen units for `alephcore` and strip the release copy of the Gateway. All nine interleaved runs launched Chromium and checked idle state, operator disable, crash cleanup, and restart. The compact build reduced cold Gateway PSS by 23.95 MiB versus the stock release and by 3.79 MiB versus the pre-refactor baseline. Combined active PSS was 23.34 MiB lower than stock and 4.73 MiB above the baseline.

| PSS phase / 阶段 | Pre-refactor / 重构前 KiB | Stock release / 原发布版 KiB | Compact / 紧凑版 KiB |
|---|---:|---:|---:|
| Cold Gateway / Gateway 冷态 | 132,102 | 152,747 | 128,218 |
| Active Gateway / Gateway 活跃 | 146,773 | 163,155 | 139,100 |
| Active Gateway plus Browser tree / 活跃合计 | 565,323 | 594,067 | 570,171 |
| Stopped Gateway / Gateway 停止后 | 147,306 | 163,258 | 140,217 |
| Cold Gateway file-backed PSS / Gateway 冷态文件映射 | 84,010 | 103,575 | 77,982 |
| Cold and stopped Browser tree / 冷态及停止后浏览器树 | 0 | 0 | 0 |

独立验证的紧凑 Gateway 为 220,051,120 字节，SHA-256 `a2a2714da0cb603d2d5f80d2a53c262312712c7bbf1318bdc1f2a3cdca1297e0`。16 客户端各发送 30 个混合 RPC，四轮交错测试的 p95 中位数为 15.32→17.38 ms，总耗时中位数为 311.39→353.00 ms。这是降低 Linux 发布内存足迹的实测取舍。

The verified compact Gateway was 220,051,120 bytes. Four interleaved runs of the 16-client, 480-request workload measured median run p95 of 15.32→17.38 ms and median elapsed time of 311.39→353.00 ms. These are the latency costs observed for the lower-memory Linux release.

## Linux desktop package / Linux 桌面包

NSH 0.7.2 构建了 `Aleph-26.9.1-linux-x86_64.tar.gz`，SHA-256 为 `ad7f942ea2f2a75579c939f9d5a3996d3627988351f1f940f6134687c166e200`。在 Hyprland 真机上从解包目录启动 NSH Local 模式。验收核对了包内 Gateway 子进程和 Browser Provider 可执行文件，观察到 `Cold`，用真实 Chromium 打开页面并读取快照后观察到 `Ready`，通过磁盘配置重载得到 `Disabled`，随后观察到零浏览器进程。 / The archive built with NSH 0.7.2 launched on a real Hyprland desktop. The harness identified the Gateway child and the Browser Provider inside the unpacked release, observed `Cold`, opened a page in Chromium and read its snapshot, then observed `Ready`, `Disabled` after config reload, and zero Browser processes. [Linux desktop harness](../../../qa/browser_provider/verify_nsh_linux.py)

## Obscura online provisioning / Obscura 在线安装

`qa/browser_dual/run.sh provision` 在空 ledger 中通过 Gateway 的 `runtime_manage` 启动真实联网安装。任务返回成功后，`obscura --version` 为 `0.2.7`，ledger 只有一条 `Ready` 实例。安装二进制 SHA-256 为 `547f9d8a60048983f0e45c310f160d1239575af062af28e4f6755e361f8abcbf`，与预先校验的官方二进制一致。随后把资源镜像设为不可达地址，校验元数据仍使用官方来源，资源下载失败后安装目录没有二进制或残留下载文件。

The online test started with an empty ledger and used the Gateway's production installer. The verified v0.2.7 binary matched the official reference, was executable, and appeared as the only `Ready` Obscura entry. The unreachable mirror case reached a terminal asset-download failure, kept the official checksum source, and left neither a binary nor a partial download. [Provisioning selector](../../../qa/browser_dual/run.sh) · [Terminal outcome checks](../../../qa/browser_dual/drive.py)
