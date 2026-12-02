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

NSH 0.7.2 在 Hyprland 真机上验证了两份发布包。初版 `Aleph-26.9.1-linux-x86_64.tar.gz` 的 SHA-256 为 `ad7f942ea2f2a75579c939f9d5a3996d3627988351f1f940f6134687c166e200`，含紧凑 Gateway 的最终包为 `31e3e54b0395689caa070a23f87666baaee5bccada9030aedce13ed704847670`。两份包均从解包目录启动 NSH Local 模式，经真实 Chromium 打开页面、读取快照，从 `Cold` 进入 `Ready`，通过磁盘配置重载进入 `Disabled`，随后确认浏览器进程归零。

The NSH 0.7.2 archives each launched from the extracted release on a real Hyprland desktop. The harness identified the bundled Gateway and Browser Provider, opened a page in Chromium, read its snapshot, and observed `Cold`, `Ready`, then `Disabled` after config reload with zero Browser processes. The compact Gateway also passed real CDP tools, managed tools, both Browser and Auto PDF rendering, Chrome DevTools MCP Existing Session, CDP-to-Obscura switching, and live Viewer closure on target destruction. [Linux desktop harness](../../../qa/browser_provider/verify_nsh_linux.py)

另外使用同一紧凑 Gateway 与重新构建的退出修复版 Browser Provider，重新跑通上述六个真实场景，并通过同目标 Viewer 与全部控制入口测试。 / Using the measured compact Gateway and a newly built Browser Provider containing the Viewer release fix, all six cases passed again. The same-target Viewer and all control entry points passed as well.

## macOS desktop package / macOS 桌面包

在 Apple Silicon Mac 上使用 NSH 0.7.2 构建 `Aleph-26.9.1-macos-aarch64.tar.gz`，SHA-256 为 `8094158f08e94a518d07f6e145f20ace75f11147ea42a596318ac6c635587dcd`。验证了本地 ad-hoc 签名、四个 Provider 的独立签名、协议和 SHA-256，并比对归档与包内文件。将应用复制到正常用户安装路径后，实机看到 NSH 主窗口和包内 Gateway，首次空闲时 Browser Provider 未启动。通过原生菜单执行 **Quit Aleph and Stop Server** 后，确认包内 Gateway 退出并释放监听端口。Browser Provider SHA-256 为 `e865c46b4d4594fbbce309881f5b64f9f994591f81a4e580c86696c6d4c305b7`。

The Apple Silicon host built and opened the locally ad-hoc-signed NSH 0.7.2 archive. The fixture verified the independent provider signatures, protocols, checksums and archived contents. The native window opened with the bundled Gateway and zero Browser processes while idle. The native Quit Aleph and Stop Server menu reaped the Gateway and closed its listener.

同一原生包也完成了真实 Chrome 打开页面、读取快照和停用 Browser Provider。另一次停用复现 Darwin 的 `EPERM`：进程已退出但尚未回收时，向其进程组发送信号会返回该错误。Gateway 现先回收已退出的子进程，再等待进程组消失。用 Darwin 上实际退出的子进程执行回归测试通过。 [退出确认](../../../src/gateway/browser_provider/lifecycle.rs)

The native package also opened the fixture in Chrome, read its snapshot, and disabled the Browser Provider. Another run reproduced Darwin's `EPERM` when signaling a group with an exited, unreaped member. The updated Gateway reaps the exited child and waits for the process group to disappear before confirming shutdown. The regression passed against a real exited child on Darwin.

托管伴侣的首次真机测试在 Seatbelt 加载规则时失败。将实际生成的 profile 交给 `/usr/bin/sandbox-exec` 后复现 `port missing in network address: 127.0.0.1`。用 `localhost:<port>` 表达默认拒绝策略中的 bind 和 inbound 规则后，同一原生服务在批准端口成功监听并返回就绪证明。在相邻端口运行时，bind 返回 `Operation not permitted`。 [Seatbelt 端口规则](../../../src/sandbox/platforms/macos/seatbelt.rs) · [托管策略](../../../src/builtin_tools/browser_tools/companion/process.rs)

The first managed-companion run stopped while Seatbelt loaded the generated profile. Replaying that profile through `/usr/bin/sandbox-exec` reproduced `port missing in network address: 127.0.0.1`. With default-deny network rules and `localhost:<port>` for bind and inbound, the same native service listened and returned its readiness proof on the approved port. The neighboring port failed bind with `Operation not permitted`.

含端口限制及 Darwin 进程组修复的第二份原生包 SHA-256 为 `51d3ee9185d3fda60998b9643efb64eca3fe784bf6a82933aefa85a6338d0f85`。包内 Gateway 完成真实 Chrome、快照和停用。托管伴侣通过实际 Agent 工具、单次审批及设备配对启动。Playwright Viewer 收到帧，随后用户接管并点击，沙箱内的服务计数恰好增加一次，最后用户交回控制。退出后确认 Gateway、Provider、伴侣、私有 Chrome 和监听端口全部清理。Gateway 日志仍报告标签页关闭未确认，桌面退出菜单也有一次超时。前者来自最后一个 Viewer 断开时留下的目标控制墓碑，后者来自 Cron 等待下一次轮询。 [Viewer 解绑](../../../crates/aleph-browser-provider/src/browser/live/mod.rs) · [Cron 退出](../../../src/tasks/cron/service/timer.rs)

The second native archive with port confinement and Darwin process-group cleanup repeated the real Chrome snapshot and disable cycle. The managed companion started through an Agent tool with one-time approval and device pairing. The Playwright Viewer received a frame. The user then took control, clicked once, and ceded control. The sandboxed service counted exactly one click. The Gateway, Provider, companion, private Chrome and listener were all absent after exit. Gateway still reported an unconfirmed tab close, and the native Quit menu timed out in one run. The trace showed a target-control tombstone left by detaching the last Viewer and a separate Cron delay until the next polling interval.

退出修复让最后一个 Viewer 断开时释放控制权，使仍存活的标签页可继续由 Agent 使用和关闭。Cron 的睡眠现在可被退出信号唤醒。Linux Gateway 编译检查通过，Browser Provider 发布版单测串行执行为 1,089 通过、4 忽略。单独编译当前 Cron `state.rs` 和 `timer.rs` 并链接发布版依赖，7 项定向测试均通过，其中包括睡眠中的定时器退出时没有派发任务的回归。此前 Linux 主机在编译 Core 全量测试二进制时触及内存上限。 [Viewer 回归](../../../crates/aleph-browser-provider/src/browser/live/tests.rs) · [Cron 回归](../../../src/tasks/cron/service/timer.rs)

The shutdown fix releases control when the last Viewer disconnects, so the Agent can still use and close a live tab. A shutdown signal now wakes the sleeping Cron timer. The Linux Gateway compile check passed, and the serial release-mode Browser Provider suite returned 1,089 passes and four ignored tests. Compiling the current Cron state and timer sources in isolation against release dependencies gave seven passes, including the regression that shuts down the sleeping timer without dispatching a job. The full Core test binary hit the Linux host's memory limit in the earlier validation.

含两项退出修复的最终 Apple Silicon NSH 包通过严格递归签名验证。归档 SHA-256 为 `6983dfdc0b40580009b2dc29edacbacd8b5ddfc2cb792bd467844b9a76f0edd8`，包内 Gateway 为 `1731b41dbc495077fbee537e61c78d152cdefbcc85395e5440d8996e6750e0c4`，Browser Provider 为 `6273822d2e7b10074629908f87a048d66d064bf9d2d900ec1f1b8b7dcdd0845b`。从该归档安装后，真机打开 NSH 窗口、启动真实 Chrome、读取快照并停用，确认 Browser 进程归零。原生 **Quit Aleph and Stop Server** 菜单随后关闭了 Gateway 和监听端口。另一轮运行用同一包内二进制启动沙箱托管伴侣，配对 Viewer 收到真实 JPEG，接管、点击一次并交回控制。最后断开 Viewer，Gateway 以 0 退出，且监听端口、Provider、伴侣进程和私有 Chrome 均已清理。

The final Apple Silicon NSH archive passed strict recursive signature verification. Its extracted app showed the native NSH window, opened the fixture in Chrome, read its snapshot, and reached `Disabled` with zero Browser processes. The native Quit Aleph and Stop Server menu then reaped the Gateway and closed its listener. In a separate run with the same packaged binaries, the paired Viewer received a real JPEG from the sandboxed companion. The user took control, registered exactly one click, and ceded control. After the Viewer disconnected, the Gateway exited with status 0. Its listener, Provider, companion service and private Chrome were all absent.

## Windows desktop package / Windows 桌面包

Windows x86_64 真机使用 NSH 0.7.2 生成 `Aleph-26.9.1-windows-x86_64.zip`，SHA-256 为 `01b7933b08aa400c5efc2020a607a383793f3864d28ba7bbde2bff2f92ed2266`。包从当前用户的受信安装目录启动，在已登录的 RDP 桌面出现原生窗口；WebView2 加载实际 Aleph Panel。核对包内 Gateway 的监听端口归属后，观察 Browser Provider 从 `Cold` 到真实 Chrome 打开页面并读取快照的 `Ready`，再通过配置重载进入 `Disabled`，确认 Provider 和私有 Chrome 进程归零。包内 Browser Provider SHA-256 为 `537172b28d9698b051ab129789e18cabdb1d5856f514a7d2fb85de41c604754e`。

The native Windows x86_64 build produced an NSH 0.7.2 ZIP. The extracted app opened a window in the logged-on RDP session, and WebView2 loaded the Aleph Panel. The harness checked local listener ownership against the bundled Gateway, opened a page in real Chrome, read its snapshot, and verified the Provider and private Chrome exited after config reload. The archive was built on a host without Inno Setup and contains the portable application.

配置显式 Viewer origin 后，真机通过一次性配对票据注册设备。经过实际 Agent 工具发布资源、用户确认和帧权限授权，独立 Viewer 收到真实 JPEG。最后确认 Gateway 监听和私有安装的 WebView2 进程均退出。另用该 Windows 发布构建的 Core 库在原机执行生产托管启动预检。预检在创建进程前拒绝，并列出四项待验证的 AppContainer 与 WFP 条件。 [Windows 托管启动预检](../../../src/sandbox/platforms/windows/managed_launch.rs)

With the isolated Gateway's explicit Viewer origin configured, the native fixture enrolled a device with a one-use ticket. A real Agent tool published the resource. The paired user decided its safety status, granted frame access and received a real JPEG in the standalone Viewer. The Gateway listener and the private install's WebView2 processes were absent after cleanup. A native probe linked against Core from the Windows release build exercised the production managed-launch preflight on the same host. It refused before process creation and reported four unverified AppContainer and WFP conditions.

## Obscura online provisioning / Obscura 在线安装

`qa/browser_dual/run.sh provision` 在空 ledger 中通过 Gateway 的 `runtime_manage` 启动真实联网安装。任务返回成功后，`obscura --version` 为 `0.2.7`，ledger 只有一条 `Ready` 实例。安装二进制 SHA-256 为 `547f9d8a60048983f0e45c310f160d1239575af062af28e4f6755e361f8abcbf`，与预先校验的官方二进制一致。随后把资源镜像设为不可达地址，校验元数据仍使用官方来源，资源下载失败后安装目录没有二进制或残留下载文件。

The online test started with an empty ledger and used the Gateway's production installer. The verified v0.2.7 binary matched the official reference, was executable, and appeared as the only `Ready` Obscura entry. The unreachable mirror case reached a terminal asset-download failure, kept the official checksum source, and left neither a binary nor a partial download. [Provisioning selector](../../../qa/browser_dual/run.sh) · [Terminal outcome checks](../../../qa/browser_dual/drive.py)
