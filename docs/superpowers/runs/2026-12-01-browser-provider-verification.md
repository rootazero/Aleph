# Browser Provider 验证记录 / Browser Provider verification

- 基线 / Baseline `eb166acce`
- 生产切换 / Production cutover `48dcd7994`
- Gateway 配置和 Viewer 修复 / Gateway config and viewer fixes `e143978b2`
- 引擎兼容修复 / Engine compatibility fixes `e8c62a207`、`a850ba751`
- 验证主机 / Verification host Linux x86-64, kernel `7.3.6-arch1-2`

## 进程与构建边界 / Process and build boundary

`cargo tree --locked -p alephcore -e normal` 的基线包含 `aleph-cdp`。候选版 Gateway 的 Browser 相关正常依赖只包含 `aleph-browser-provider-ipc`。`aleph-browser-provider` 链接 `aleph-cdp` 并运行引擎。Gateway 保留授权、产物路径、Capability 投影，以及 Provider 生命周期管理。

The baseline Gateway production dependency tree contains `aleph-cdp`. The candidate Gateway's browser-related normal dependencies contain `aleph-browser-provider-ipc`. The Browser Provider links `aleph-cdp` and runs the engines. Gateway owns authorization, artifact paths, Capability projection, and Provider lifecycle management.

本机 NSH 打包测试通过两个 Linux 用例。安装校验拒绝经组可写父目录加载的 Provider。实机用例把 release 产物复制到当前用户所有的私有目录，再通过项目的开发安装器生成带 SHA-256 的 Provider 安装记录。 / Two Linux NSH packaging tests passed. Installation verification rejected the provider beneath a group-writable parent. Real-browser fixtures copied the release artifacts to a private operator-owned directory and used the repository's development installer to create the SHA-256-bound provider installation record. [Staging](../../../scripts/stage_development_provider.sh) · [Packaging tests](../../../scripts/tests/test_nsh_package.py)

Linux 优化构建的 Gateway 从 238,506,424 字节变为 236,675,384 字节。兼容修复后的独立 Browser Provider 为 11,472,104 字节。这些数字是磁盘文件大小，进程常驻内存见下节。 / The Linux optimized Gateway changed from 238,506,424 to 236,675,384 bytes. The compatible Browser Provider build is 11,472,104 bytes. The next section measures resident process memory separately.

| 产物 / Artifact | SHA-256 |
|---|---|
| 基线 Gateway / Baseline Gateway | `c83dbe8ac059280a40099dc542d5a7c287b8d50c5cee72ed2325a555dca02c00` |
| 候选 Gateway / Candidate Gateway | `bb030b03c5181195ed953500255ee76c718347e2fcf3c1032984bf0b8cd76b64` |
| 候选 Browser Provider / Candidate Browser Provider | `ffeec452e3891f021e2e185caf54ac3b6ca3b0c37f1547fbe0b94f63213f5bff` |

## Linux PSS

基线和候选版使用同一主机、同一 Btrfs 文件系统、同一 Chrome 可执行文件和固定的本地页面。每轮新启动 Gateway，先查询 `browser_config.get`、`tools.catalog` 和 `capabilities.describe`，再通过实际 `browser_open` 和 `browser_snapshot` 激活浏览器。每阶段从 `/proc/<pid>/smaps_rollup` 取七次 PSS。基线用 pidfd 终止本轮 Chrome，候选版使用 `config.reload` 停用 Provider。随后在 Gateway 继续运行时采样。表格记录最终发布构建的三组交替对照，每组列出本轮中位数及所有轮次的原始样本范围。每次采样前都确认同一可执行文件 inode 上只有本轮 Gateway，避免 PSS 被并行用例分摊。

Both versions ran on the same host and Btrfs filesystem with the same Chrome executable and local page. Each fresh Gateway answered `browser_config.get`, `tools.catalog`, and `capabilities.describe` before the real `browser_open` and `browser_snapshot` calls. The harness took seven readings per phase from `/proc/<pid>/smaps_rollup`. The baseline used a pidfd to stop its fixture-owned Chrome. The candidate disabled Browser Provider via `config.reload`. Gateway stayed running for stopped-state readings. The table shows the per-run medians and full sample ranges across three alternating pairs of the final release builds. Before each reading, the harness checked that the measured Gateway was the only process using its executable inode, which prevents another test run from sharing its file-backed PSS. [PSS fixture](../../../qa/browser_provider/measure_linux.py)

| 阶段 / Phase | 版本 / Build | Gateway medians [range], KiB | Browser tree medians [range], KiB | Combined medians [range], KiB |
|---|---|---:|---:|---:|
| 冷启动 / Cold | 基线 / Baseline | 134,118 / 134,286 / 134,072 [133,980–134,306] | 0 / 0 / 0 [0–0] | 134,118 / 134,286 / 134,072 [133,980–134,306] |
| 冷启动 / Cold | 候选 / Candidate | 156,982 / 155,261 / 156,450 [154,039–157,007] | 0 / 0 / 0 [0–0] | 156,982 / 155,261 / 156,450 [154,039–157,007] |
| 使用中 / Active | 基线 / Baseline | 147,468 / 148,517 / 147,277 [147,169–148,517] | 422,526 / 424,209 / 422,718 [410,527–428,874] | 569,994 / 572,726 / 569,995 [557,696–576,715] |
| 使用中 / Active | 候选 / Candidate | 169,967 / 169,063 / 169,309 [169,045–169,967] | 438,046 / 435,454 / 436,514 [425,068–441,081] | 608,013 / 604,519 / 605,823 [594,124–610,725] |
| 停止后 / Stopped | 基线 / Baseline | 148,416 / 149,578 / 148,260 [148,204–149,578] | 0 / 0 / 0 [0–0] | 148,416 / 149,578 / 148,260 [148,204–149,578] |
| 停止后 / Stopped | 候选 / Candidate | 171,595 / 170,538 / 171,058 [170,536–171,598] | 0 / 0 / 0 [0–0] | 171,595 / 170,538 / 171,058 [170,536–171,598] |

以三轮中位数的中位数计，Gateway 冷态增加 22,332 KiB（16.7%），使用中合计增加 35,828 KiB（6.3%），停止后 Gateway 增加 22,642 KiB（15.3%）。冷态文件映射 PSS 的中位数从 85,166 KiB 增至 108,597 KiB，匿名 PSS 从 48,472 KiB 降至 47,440 KiB。额外诊断逐项读取 `/proc/<pid>/smaps`，该轮冷态 `aleph-server` 可执行文件映射 PSS 为 83,068 KiB 与 112,308 KiB，解释了该轮 29,405 KiB 总增量中的大部分。浏览器进程树可独立回收，冷态 Gateway 和使用中总 PSS 的下降目标仍未实现。

Across the three runs, the median Gateway cold PSS increased by 22,332 KiB (16.7%), combined active PSS by 35,828 KiB (6.3%), and stopped Gateway PSS by 22,642 KiB (15.3%). The median cold file-backed PSS rose from 85,166 KiB to 108,597 KiB, while anonymous PSS fell from 48,472 KiB to 47,440 KiB. A separate diagnostic read individual mappings from `/proc/<pid>/smaps`. The cold `aleph-server` executable mapping measured 83,068 KiB and 112,308 KiB, accounting for most of that run's 29,405 KiB increase. Independent browser process reclamation was verified. Reducing Gateway cold PSS and combined active PSS remains an open objective.

额外两组交替启动在 WebSocket 握手后、首条应用 RPC 前采样。基线的 Gateway 可执行 `r-xp` 映射为 59,522–59,666 KiB，候选为 80,894–81,390 KiB。随后三个被动查询只带来较小增量，差异在服务启动阶段便已出现。 / Two additional alternating startup checks sampled after the WebSocket handshake and before the first application RPC. Gateway executable `r-xp` mappings measured 59,522–59,666 KiB on the baseline and 80,894–81,390 KiB on the candidate. The three passive queries produced smaller increments. The main difference was already present during startup.

候选版三次均验证初次激活第 1 代、停用后进程树退出、重启用仍冷态、再调用进入第 2 代、经 pidfd 杀死该代后清空进程树并在后续调用进入第 3 代。不存在的替换版本被拒绝，第 3 代保持可用。初始停用、授权拒绝和缺少安装候选项时均无浏览器子进程。

All three candidate runs verified the first activation on generation 1, tree exit after disable, passive re-enable, generation 2 on the next call, a pidfd-confirmed worker crash and cleanup, then generation 3 serving subsequent calls. An unavailable replacement was rejected and generation 3 remained available. Disabled startup, denied approval, and a missing install candidate all left the browser process tree absent.

## 功能与回归验证 / Functional verification

- Linux 上的实际 Chrome 验证覆盖 CDP 打开、工具调用、frame 定位和 `browser_exec`。Managed 用例覆盖 Playwright 打开、工具、frame、本机复用、已启动浏览器的挂载、空闲回收、代理执行、有窗口启动，以及浏览器和 Auto 两条 PDF 路径。PDF 用例根据工具返回的路径读取产物并检查 `%PDF` 文件头。 / Real Chrome covered CDP open, tools, frame targeting, and `browser_exec`. Managed tests covered Playwright open, tools, frames, ambient reuse, attachment, idle reap, exec offload, headed launch, and both Browser and Auto PDF paths. The PDF test read the returned path and checked the `%PDF` signature. [Managed QA](../../../qa/browser_managed/run.sh)
- 独立的 Existing Session 用例使用实际的 Chrome DevTools MCP 1.14.0，覆盖精确页面选择、操作、上传、能力缺口提示和停用后用户浏览器继续运行。 / The separate Existing Session scenario used Chrome DevTools MCP 1.14.0 and covered exact page selection, operations, upload, unsupported-operation guidance, and preservation of the user's Chrome on stop. [Existing Session fixture](../../../qa/browser_managed/drive_tools.py)
- 双引擎用例以预装 Obscura `v0.2.7` 和 Chrome 验证打开、快照、点击、阻塞隔离、所属进程回收、能力清单、逃逸路径拒绝和跨引擎切换。在线安装一轮写入了实际运行时，同时发生宿主 OOM 和验收连接断开。独占重跑取得安装任务终态，GitHub 发布资产下载失败。最后一次重跑在元数据请求中收到 HTTP 403，匿名配额已耗尽。`provision` 全场景仍待验。 / Dual-engine tests used preinstalled Obscura `v0.2.7` and Chrome for open, snapshot, click, stalled-engine isolation, owned-process cleanup, capability listing, escape-path refusal, and switching across engines. One network run installed the runtime, and its QA connection dropped during a host OOM. A serial retry retrieved the job's terminal result, which reported a GitHub release asset download failure. The last retry received HTTP 403 at release metadata because the anonymous rate limit was exhausted. Full `provision` verification remains open. [Dual-engine QA](../../../qa/browser_dual/run.sh)
- Viewer 测试通过实际 Gateway 配对、授权、WebSocket 和 Playwright 浏览器完成。已验证流式画面、只读权限、同一标签页多连接、切换绑定、授权边界、断开回收、实时撤销、导航撤销、目标关闭和真实十分钟 TTL。本机 Linux 的 sandbox 缺少 `spawn_managed` 实现，伴侣场景需要在支持的宿主上补验。 / Viewer tests used Gateway pairing, grants, WebSocket, and a real Playwright browser. They covered streaming, read-only permissions, connections to the same tab, binding changes, grant boundaries, disconnect cleanup, live revocation, navigation fencing, target closure, and a real ten-minute TTL. The managed-companion scenario requires a host whose sandbox implements `spawn_managed`. [Viewer QA](../../../qa/browser_live/run.sh)
- 最终优化版 Provider 的 Rust 单元测试 1,088 项通过，4 项忽略。共享 IPC 与 CDP 测试分别通过 37 项和 97 项。Core 生产库类型检查通过。Core 单测的产物编译与 `cargo check --tests` 都在单测目标被 Linux OOM killer 终止，后者记录的匿名常驻内存为 14,022,064 KiB。Gateway 行为另由上面的优化构建与实机 QA 验证。 / The final optimized Provider passed 1,088 Rust unit tests, with four ignored. The shared IPC and CDP suites passed 37 and 97 tests respectively. The Core production library passed type checking. The Linux OOM killer terminated both Core test code generation and the unit-test target in `cargo check --tests`, with 14,022,064 KiB of anonymous RSS in the latter attempt. The optimized Gateway build and real-browser tests above supplied separate Gateway behavior evidence.
- 独立集成审阅发现的三个边界已修复。在 CDP 入队点复核撤销，允许配置短暂暂停接纳期间同代 Viewer 的撤销清理，并在 Provider 启动后立即发送初始占用状态。 / Fixes from independent integration review check revocation at CDP enqueue, admit viewer cleanup for the current generation during a policy pause, and send initial demand immediately after Provider startup. [Provider transport](../../../crates/aleph-browser-provider/src/transport.rs) · [Viewer input control](../../../crates/aleph-browser-provider/src/browser/live/control.rs) · [Gateway supervisor](../../../src/gateway/browser_provider/mod.rs)

[Browser Provider reference](../../reference/BROWSER_PROVIDER.md) · [Linux PSS harness](../../../qa/browser_provider/measure_linux.py) · [QA selectors](../../../qa/README.md)
