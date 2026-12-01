# Memory Galaxy recompute provider / 记忆星云图重算伴随程序

## Production path / 生产链路

- `GraphRecomputeStage` remains the entry point for global and project Dreaming. Both schedule through the owner held by Memory Runtime. The owner exposes the `aleph/resources/memory.graph.recompute` Resource in the operator view of `capabilities.describe`. / 全局和项目 Dreaming 沿用同一重算阶段并由 Memory Runtime 内的同一所有者受理。操作员可通过 `capabilities.describe` 查看该 Resource。 [Stage](../../../src/memory/dreaming/stages/graph_recompute.rs) · [Owner](../../../src/memory/dreaming/recompute/mod.rs) · [Gateway projection](../../../src/gateway/handlers/capabilities.rs)
- Core reads one partition and sends a bounded snapshot and the text needed for MinHash. The companion computes one job and exits. Core validates generation, request identity, partition, result endpoints and numeric ranges, then replaces the three derived caches in one SQLite transaction. `graph.query` reads those caches in one transaction. / Core 读取单个分区，向伴随程序发送有界快照和 MinHash 所需正文。伴随程序只运行一项任务。Core 校验代际、请求身份、分区、结果端点和数值范围，再原子替换三类派生缓存。`graph.query` 在同一读事务取出这些缓存。 [IPC](../../../crates/aleph-graph-provider-ipc/src/lib.rs) · [SQLite](../../../src/memory/store/sqlite/notes/store_impl.rs) · [Graph query](../../../src/gateway/handlers/graph/query.rs)
- Boot verifies the installed artifact through the existing companion layout. `config.patch` and `config.reload` preflight a requested revision before retiring the incumbent. The owner awaits any admitted publication and process cleanup before acknowledging disablement or replacement. / 启动沿用现有伴随程序布局核验制品。`config.patch` 和 `config.reload` 预检候选版本，等候已受理的发布事务和子进程回收后才确认停用或切换。 [Trusted installation](../../../src/gateway/pty/provider_install.rs) · [Process supervisor](../../../src/memory/dreaming/recompute/process.rs)

## Limits / 限额

IPC v1 uses a 32 MiB request limit and a 24 MiB response limit. It allows up to 4,096 nodes, 32,768 links, 128 KiB per document and 12 MiB of text per job. Core admits one recompute per Memory Runtime. The control handshake has a five-second deadline and the job exchange has a 45-second deadline. A failed job leaves the last committed caches readable for the next eligible Dreaming run. / IPC v1 的请求上限为 32 MiB，响应上限为 24 MiB。每项任务最多 4,096 个节点、32,768 条链接、单篇正文 128 KiB、正文合计 12 MiB。每个 Memory Runtime 同时受理一项重算。预检与任务交换时限分别为 5 秒和 45 秒。失败时保留上次提交的缓存，下次符合条件的 Dreaming 会重新计算。 [Protocol](../../../crates/aleph-graph-provider-ipc/src/lib.rs) · [Deadlines](../../../src/memory/dreaming/recompute/process.rs)

## macOS release measurements / macOS 发行构建实测

Baseline `76305d5e1` and this branch used the same locked Cargo release profile, default features, LTO and one codegen unit, on macOS 27.2.1 arm64 with Rust 1.99.1. The fixture seeded 12 notes, four linked groups, one bridge and roughly 72 KiB of Markdown. It ran eight startup pairs in alternating order, with one first job and two subsequent jobs per process. Readiness ends when the authenticated Gateway connects. Job time covers the whole `dreaming.run_now` RPC, and the sampler records Core and graph child RSS together at approximately 1 ms intervals. / 基线 `76305d5e1` 与本分支使用相同的锁定依赖、默认 feature、LTO 和单 codegen unit，在 macOS 27.2.1 arm64、Rust 1.99.1 下比较。样本含 12 条笔记、四个链接组、一条桥接及约 72 KiB Markdown。八组交错运行，每次启动执行一次首次任务和两次后续任务。就绪时间截止于 Gateway 鉴权连接成功，任务耗时覆盖整个 RPC，Core 和子进程 RSS 以约 1 ms 间隔同步采样。 [Measurement fixture](../../../qa/memory/graph_provider_lifecycle.py)

| Metric / 指标 | Baseline / 基线 | Companion / 伴随程序 | Median delta / 中位差 |
| --- | ---: | ---: | ---: |
| Core executable / Core 可执行文件, bytes | 192,866,928 | 192,753,200 | −113,728 |
| Additional executable / 额外可执行文件, bytes | 0 | 751,808 | +751,808 |
| Gateway readiness / 就绪, ms | 293.5 (266–542) | 273 (218–324) | −20.5 |
| Idle Core RSS / 空闲 RSS, KiB | 97,632 (95,792–99,040) | 95,320 (94,272–96,640) | −2,312 |
| First job / 首次任务, ms | 85.5 (82–127) | 103 (90–209) | +17.5 |
| Subsequent job / 后续任务, ms | 12.5 (10–16) | 21.5 (18–34) | +9 |
| Peak Core RSS during job / 任务期间 Core 峰值, KiB | 110,816 (108,800–112,928) | 108,776 (106,816–110,304) | −2,040 |
| Peak child RSS during job / 子进程峰值, KiB | 0 | 3,416 (3,136–3,632) | +3,416 |
| Peak simultaneous Core + child RSS / 同时 RSS 峰值, KiB | 110,816 (108,800–112,928) | 112,040 (109,392–113,664) | +1,224 |

Timing and RSS cells show the median and observed range. Both variants produced derived output SHA-256 `7ed1e6749d6c35d7fda029caa87274d8d782f19aa64b3a957ab1810fd548df7b` in every run. Baseline jobs had no companion. Each of the 24 refactor jobs had one observed companion and none after return. These measurements describe the seeded corpus and this host. / 耗时与 RSS 单元格记录中位数和观测范围。两边每次派生输出的哈希均为上述值。24 次重构后任务均观察到单个子进程，返回后清零。这些数字适用于本次语料及测试主机。

## Native release and lifecycle checks / 原生发行与生命周期验证

The local macOS NSH archive used ad hoc signing and passed `codesign --verify --deep --strict` after extraction. The archived Core was 191,632,624 bytes and the signed Graph companion was 747,504 bytes. Launch used a private profile under the user's cache with an install path accepted by companion trust checks. The same fixture exercised cold discovery, all three caches, member partition visibility, live disable and re-enable, a missing candidate preserving the incumbent, crash and timeout recovery, and replacement during a live job through `config.reload`. It also confirmed a child started before Core shutdown was reaped by the time Core exited. / 本机 macOS NSH 包使用临时签名，解包后通过 `codesign --verify --deep --strict`。归档内 Core 为 191,632,624 字节，Graph 为 747,504 字节。原生测试在通过安装信任校验的用户缓存目录使用隔离配置，验证了空闲发现、三类缓存、成员分区权限、热停用与重启用、无效候选保留现行版本、崩溃与超时恢复、活跃期换版及 Core 关停回收。 [Packager](../../../scripts/nsh_package.sh) · [Lifecycle fixture](../../../qa/memory/graph_provider_lifecycle.py)

The macOS fixture also deleted notes through `graph.delete_note` and checked SQLite directly. It confirmed that reaching one note and zero notes clears all three caches on the next eligible run without launching a graph process. / macOS 用例还通过 `graph.delete_note` 删减笔记并直接检查 SQLite。分区缩到一条和零条时，下次符合条件的运行均清空三类缓存，且没有启动图子进程。

The standalone macOS installer also ran against local copies of the release artifacts. It accepted the previous Terminal + Webhook manifest and the current three-companion manifest. For the current format, the install verifier matched all four artifacts, and Dreaming published with the installed Graph companion. The local build-staging path also passed a real job after two consecutive staging passes. / 独立 macOS 安装器用发行制品的本地副本验证了旧版 Terminal + Webhook 清单和当前三伴随程序清单。当前格式的四个制品均通过安装校验，Dreaming 用安装后的 Graph 完成了发布。本机构建的暂存路径连续运行两次后也完成了真实重算。 [Standalone installer](../../../scripts/install.sh) · [Artifact verifier](../../../qa/terminal/release_install.py)

Targeted Rust checks passed for graph publication, graph query permissions and snapshots, note retrieval, Capability discovery, the live-apply guard, and the one-shot binary and IPC crates. Ten packaging tests ran with one platform skip. The repository-wide rustfmt check reports the same set of files with formatting differences on both revisions. / 图缓存发布、图查询权限与快照、笔记检索、Capability 发现、热应用覆盖检查、单任务二进制和 IPC 的定向测试通过。发行打包测试运行十项，其中一项按平台跳过。全仓 rustfmt 报告的格式差异文件集合与基线相同。

The Linux and Windows native release gates are wired in the release matrix. Their packaged lifecycle results require execution on those runners. / Linux 与 Windows 原生门禁已接入发行矩阵，验收结果以对应 runner 上的执行为准。 [Release workflow](../../../.github/workflows/aleph-app-release.yml)
