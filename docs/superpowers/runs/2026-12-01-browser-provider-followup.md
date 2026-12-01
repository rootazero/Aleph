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

## Linux desktop package / Linux 桌面包

NSH 0.7.2 构建了 `Aleph-26.9.1-linux-x86_64.tar.gz`，SHA-256 为 `ad7f942ea2f2a75579c939f9d5a3996d3627988351f1f940f6134687c166e200`。在 Hyprland 真机上从解包目录启动 NSH Local 模式。验收核对了包内 Gateway 子进程和 Browser Provider 可执行文件，观察到 `Cold`，用真实 Chromium 打开页面并读取快照后观察到 `Ready`，通过磁盘配置重载得到 `Disabled`，随后观察到零浏览器进程。 / The archive built with NSH 0.7.2 launched on a real Hyprland desktop. The harness identified the Gateway child and the Browser Provider inside the unpacked release, observed `Cold`, opened a page in Chromium and read its snapshot, then observed `Ready`, `Disabled` after config reload, and zero Browser processes. [Linux desktop harness](../../../qa/browser_provider/verify_nsh_linux.py)

## Obscura online provisioning / Obscura 在线安装

`qa/browser_dual/run.sh provision` 在空 ledger 中通过 Gateway 的 `runtime_manage` 启动真实联网安装。任务返回成功后，`obscura --version` 为 `0.2.7`，ledger 只有一条 `Ready` 实例。安装二进制 SHA-256 为 `547f9d8a60048983f0e45c310f160d1239575af062af28e4f6755e361f8abcbf`，与预先校验的官方二进制一致。随后把资源镜像设为不可达地址，校验元数据仍使用官方来源，资源下载失败后安装目录没有二进制或残留下载文件。

The online test started with an empty ledger and used the Gateway's production installer. The verified v0.2.7 binary matched the official reference, was executable, and appeared as the only `Ready` Obscura entry. The unreachable mirror case reached a terminal asset-download failure, kept the official checksum source, and left neither a binary nor a partial download. [Provisioning selector](../../../qa/browser_dual/run.sh) · [Terminal outcome checks](../../../qa/browser_dual/drive.py)
