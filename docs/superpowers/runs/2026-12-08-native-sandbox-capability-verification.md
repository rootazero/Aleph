# Sandbox Capability verification / Sandbox Capability 验收

基线为 `b0021e2e2e`。原生测试与性能测量均在同一台 Linux x86_64 主机运行，内核 `7.3.6-arch1-2`，Rust `1.99.1`，系统 `bwrap 0.13.1`。基线和候选 Provider 分别从隔离工作树构建，构建参数为 `cargo build --locked` 和 `CARGO_PROFILE_DEV_DEBUG=0`。 / The baseline was `b0021e2e2e`. Native execution and timing used the same Linux x86_64 host with kernel `7.3.6-arch1-2`, Rust `1.99.1`, and system `bwrap 0.13.1`. Both provider binaries came from isolated checkouts using `cargo build --locked` and `CARGO_PROFILE_DEV_DEBUG=0`.

原始日志、IPC 与 Gateway JSON 回执、测速脚本及行数统计保存在隔离工作树的 `.superpowers/sdd/2026-12-08-native-sandbox-capability/`。 / The isolated worktree retains the raw logs, IPC and Gateway JSON receipts, latency harness and line-count script under `.superpowers/sdd/2026-12-08-native-sandbox-capability/`.

## Design comparison / 参考项目与 Aleph

| 参考 / Reference | 源码核对 / Observed behavior | Aleph 对应 / Aleph implementation |
|---|---|---|
| sandbox-runtime `0bbebed` | 依赖诊断与命令包装分开，Windows 容器配置另有生命周期。 / Dependency diagnostics, command wrapping and Windows profile lifecycle are distinct. | 用现有 driver 记录已知前置条件，执行结果归属于实际请求。 / Existing drivers report known prerequisites. Actual results belong to individual executions. |
| Codex `808f3345e9` | 类型化编译沙箱计划，Windows readiness 查询与设置分开。 / Typed sandbox planning and separate Windows readiness and setup. | 保留 Core 授权、Provider 私有协议和现有安装校验。Capability 查询读取当前代快照。 / Core authorizes, the provider enforces, and existing installation verification applies. Capability discovery reads the serving generation's snapshot. |
| Claude Quickstarts `4a4224b` | macOS 示例和自托管会话说明区分宿主与会话约束。 / The macOS example and self-hosted session guide identify their respective isolation boundaries. | 发行夹具验证 Seatbelt 的工作区允许读写、配置拒绝和进程回收。 / The release fixture checks allowed workspace reads and writes, configured denial, and cleanup under Seatbelt. |

## Provider evidence / Provider 原生与协议证据

| 验证 / Check | 基线 / Baseline | 候选 / Candidate |
|---|---:|---:|
| Provider 和 IPC 测试 / Default provider and IPC tests | 152 passed | 155 passed |
| 另行启用的 Linux 原生进程用例 / Additional opt-in Linux native process cases | — | 2 passed, including a proxied launch with required Landlock |
| Linux 真实前台 `/usr/bin/true` / Real Linux foreground executions | 60/60 | 60/60 |
| Linux 固定读策略拒绝且无子进程 / Typed configured-read-policy denial with no child | 12/12 | 12/12 |
| Linux 已安装 Landlock 的库回执 / Landlock installation outcome reported by init | — | `Partial` in 60/60 and in the required-Landlock execution |
| Apple Silicon Provider 与 IPC 测试目标编译 / Provider and IPC test targets type-checked | — | `aarch64-apple-darwin` passed |
| Windows Provider 与 IPC 测试目标编译 / Provider and IPC test targets type-checked | — | `x86_64-pc-windows-gnu` passed |
| Core Sandbox Provider 测试 / Core Sandbox Provider tests | — | 13 default + 3 with the candidate provider + 3 against the legacy provider |
| Gateway Capability 测试 / Gateway Capability tests | — | 4 passed |
| 委派 cgroup v2 的 Fixed JSONL / Fixed JSONL with delegated cgroup v2 | — | 1 passed, covering EOF, stop, timeout and shutdown |
| Standalone staging Python 测试 / Standalone staging Python tests | — | 3 passed |

Linux 普通命令复用同一 `bwrap` 可信执行文件检查。原生可信 init 在加载 Landlock 和 seccomp 后，经独立 Unix datagram 返回证据，随后关闭写端再执行目标程序。真实代理场景使用临时本地套接字，目标 shell 核对了代理环境，进程以 0 退出并回收，回执仍为 `Partial`。`Partial` 是 Landlock 库返回的安装状态，无法据此判断某一条具体文件规则。常规会话没有委派 cgroup 时，Fixed JSONL 预检为 `fixed_jsonl_prerequisites`。在临时委派的 cgroup v2 supervisor 中，验证安装版执行 `jq` 成功，并核对了 CPU、内存、swap 和 PID 上限及任务结束后的回收。 / Ordinary Linux execution shares trusted `bwrap` lookup. The trusted native init sends evidence over a separate Unix datagram after Landlock and seccomp setup, closes the writer, and then executes the target. A real proxied launch used a temporary local socket. The target checked its proxy environment, exited successfully, and was reaped, with the same `Partial` receipt. `Partial` is the installation status returned by the Landlock library. It does not establish the effect of any individual rule. Outside a delegated cgroup, Fixed JSONL preflight reported `fixed_jsonl_prerequisites`. In a temporarily delegated cgroup v2 supervisor, the installed provider ran `jq`. The fixture checked CPU, memory, swap and PID limits and post-execution cleanup.

临时进程级故障注入让 `landlock_create_ruleset` 返回 `ENOSYS`。同一个安装二进制在可选模式下执行 `/usr/bin/true` 并返回 `Unavailable`，在严格模式下由 init 返回退出码 64，没有 Landlock 安装回执。两个启动进程均已回收。 / A process-local fault made `landlock_create_ruleset` return `ENOSYS`. With the same installed binary, the optional mode ran `/usr/bin/true` and reported `Unavailable`. Strict mode stopped in init with exit status 64 and had no Landlock installation receipt. Both launch processes were reaped.

本机登录 macOS 原生宿主时 SSH 返回 `Permission denied (publickey)`，也没有可用的 Windows 原生运行宿主。macOS Seatbelt 的新增发行场景有交叉编译结果，实际约束仍待原生回执。Windows 配置矛盾在启动前返回类型化拒绝。当前原生终态字段仅证明直接启动器已加入 Job Object。目标的 AppContainer、受限 token 或兼容 token 档位仍未知，严格隔离初始化失败、取消与后代回收也需要 Windows 原生验证。发行工作流已启用 Windows Gateway 观测断言。 / SSH to the macOS host returned `Permission denied (publickey)`, and no native Windows runner was available. The added macOS release fixture has cross-target build evidence, with native enforcement receipts pending. Windows rejects contradictory configuration before launch. The current native terminal field proves that the direct launcher was assigned to its Job Object. The target token tier remains unknown. Strict setup failure, cancellation and descendant cleanup still need native Windows receipts. The Windows release workflow now enables Gateway observation assertions.

[Provider process tests](../../../crates/aleph-sandbox-provider/tests/process.rs) · [Fixed JSONL native fixture](../../../src/sandbox/fixed_jsonl_provider_tests.rs) · [Packaged native fixtures](../../../qa/sandbox/release_lifecycle.py) · [Gateway execution fixture](../../../qa/sandbox/gateway_execution.py) · [Release workflow](../../../.github/workflows/aleph-app-release.yml)

## Provider latency / Provider 延迟

同机 12 组交替 A/B 与 B/A，调用通过真实私有 IPC，成功执行 `/usr/bin/true` 后核对子进程回收，拒绝路径核对未创建子进程。表内为毫秒中位数和最小–最大值，配对倍率是各组候选除以基线的中位数。热执行每次取四条命令中位数。测量期间主机还有 Rust 编译负载，范围重叠，无法确认整体延迟改善。 / Twelve same-host pairs alternated A/B and B/A. The real private IPC ran `/usr/bin/true`, checked reaping, and checked that the denial spawned no child. Values are median and min–max in milliseconds. The paired ratio is the median of candidate divided by baseline within each pair. Each warm sample is the median of four commands. Rust compilation ran concurrently and the ranges overlap, so these samples do not establish an overall latency improvement.

| 步骤 / Step | 基线 ms / Baseline | 候选 ms / Candidate | 配对倍率 / Paired ratio |
|---|---:|---:|---:|
| 配置回执 / Configure acknowledgement | 5.261 (4.351–13.005) | 5.735 (5.038–19.213) | 1.209× |
| 首次 foreground / First foreground | 18.070 (9.697–29.114) | 15.813 (9.303–25.321) | 0.833× |
| 热 foreground / Warm foreground | 16.025 (12.686–19.388) | 15.876 (14.341–19.682) | 1.042× |
| 配置策略拒绝 / Configured-policy denial | 2.028 (1.711–9.089) | 2.124 (1.882–5.006) | 1.111× |

两个制品的 SHA-256 分别为 `cd00d41bde239af3e6ce55a45c29e5771e6eabb4b467a4cd66b181c0a288c0b6` 和 `790f65d2301a3b9714d2a31acde4f17efd5fcbf6c20e4ba96aed22a76954fee5`。文件大小从 9,432,264 到 9,516,176 字节。 / Baseline and candidate SHA-256 values are `cd00d41bde239af3e6ce55a45c29e5771e6eabb4b467a4cd66b181c0a288c0b6` and `790f65d2301a3b9714d2a31acde4f17efd5fcbf6c20e4ba96aed22a76954fee5`. File sizes were 9,432,264 and 9,516,176 bytes.

## Gateway artifact provenance / Gateway 制品出处

基线 `b0021e2e2e` 与候选 `f9f8f89847` 的 `aleph-server` 使用同一未优化配置构建。制品 SHA-256 分别为 `89843b8f71712ed480c67ebc850b904fa6a400f6dbf03a010f37718e4138ad52` 和 `81962e22b30f2d1d1fed0fbd344db7d4d1b91d951ec6607e599ef628f8096cbf`，大小分别为 808,131,056 与 808,613,600 字节。初次共享 Cargo 目标目录时，候选复用了基线 Core，该次输出已归档。候选从独立目录重建，修复终态投递许可作用域后通过编译。制品构建后提交的 `7363cd4245` 仅整理 Rust 格式，四个文件在提交前后经同一版本 `rustfmt` 规范化的输出逐字节相同。 / Baseline `b0021e2e2e` and candidate `f9f8f89847` used the same unoptimized Core build profile. Their SHA-256 digests were `89843b8f71712ed480c67ebc850b904fa6a400f6dbf03a010f37718e4138ad52` and `81962e22b30f2d1d1fed0fbd344db7d4d1b91d951ec6607e599ef628f8096cbf`, and their sizes were 808,131,056 and 808,613,600 bytes. The initial shared Cargo target reused the baseline Core and those diagnostics were archived. The separate candidate build passed after shortening the terminal-delivery permit scope. Commit `7363cd4245` followed the artifact build and only formats Rust. The same `rustfmt` version produced byte-identical canonical output for all four files before and after the commit.

## Installed Gateway / Gateway 安装件

四组使用真实 Gateway RPC 和发布目录接受的数字修订号，执行相同的普通 Bash、拒绝不兼容清单、切换兼容修订、禁用、回滚和退出回收。表中 A 是基线，B 是候选。冷态和禁用查询均无观测字段，且未启动 Provider。 / All four pairings used real Gateway RPCs and numeric revisions accepted by the release layout. Each ran the same ordinary Bash command, rejected an incompatible manifest, switched to a compatible revision, disabled, rolled back and cleaned up on exit. A identifies the baseline and B the candidate. Cold and disabled queries omitted observations and started no provider.

| Core / Provider | 代际序列 / Generation sequence | 发布原生观测 / Native observation published |
|---|---|---|
| A / A | 1 → 1 → 2 → 3 | 无 / None |
| A / B | 1 → 1 → 2 → 3 | 无 / None |
| B / A | 1 → 1 → 2 → 3 | 切换到 B 的代际 2 / Generation 2 after the switch to B |
| B / B | 1 → 1 → 2 → 3 | 初始及保留代际 1，回滚代际 3 / Initial and retained generation 1, then restored generation 3 |

同机七组交替 A/B、B/A，14 次安装件运行全部通过。共 28 次 Bash 成功、14 次禁用拒绝、280 次计时的冷态查询。每次运行两版均发送 31 个 RPC，冷态、首次执行后、热执行后和禁用后的 Provider 进程数均为 `0 → 1 → 1 → 0`。表内为墙钟毫秒中位数和最小–最大值，配对倍率是同组候选除以基线的中位数。 / Seven same-host pairs alternated A/B and B/A, with all 14 installed runs passing. They recorded 28 successful Bash calls, 14 disabled refusals and 280 timed cold queries. Each run sent 31 RPCs on both versions. Provider process counts were `0 → 1 → 1 → 0` at cold discovery, after first and warm execution, and after disable. The table shows wall-clock median and min–max in milliseconds. The ratio is the median of candidate divided by baseline within each pair.

| 步骤 / Step | 基线 ms / Baseline | 候选 ms / Candidate | 配对倍率 / Paired ratio |
|---|---:|---:|---:|
| Gateway 可连接 / Gateway ready | 1085.480 (1020.081–1737.099) | 1024.709 (972.205–1145.319) | 0.904× |
| 首个冷态 describe / First cold describe | 41.097 (40.688–41.908) | 41.454 (40.965–43.267) | 1.007× |
| 后续冷态 describe / Subsequent cold describe | 4.361 (3.652–4.833) | 4.706 (3.987–9.543) | 1.092× |
| 首次已授权 foreground / First authorized foreground | 1795.104 (1767.661–1866.446) | 1832.996 (1794.422–1979.404) | 1.020× |
| 热 foreground / Warm foreground | 1151.488 (1135.309–1219.088) | 1158.611 (1148.935–1211.773) | 1.004× |
| 停用后的拒绝 / Disabled refusal | 1102.617 (1083.185–1116.995) | 1118.920 (1091.503–1135.598) | 1.018× |

同一候选制品通过 Linux 发行入口 `release_lifecycle.py --native --crash-core` 的冷态、原生执行、禁用拒绝和 Core 被终止后的回收检查，也通过 `gateway_execution.py --observations both`。原生执行退出码为 `0`，禁用为 `2`，被终止的 Core 为 `-9`，各场景均无残留 Provider PID。 / The same candidate artifacts passed the Linux release entry point with `--native --crash-core` and the standalone Gateway entry point with `--observations both`. The native command exited `0`, the disabled call exited `2`, and the terminated Core exited `-9`. Every case left zero provider PIDs.

首次已授权执行的配对中位数增加 2.0%，未达到 100 倍提速目标。后续冷态查询的配对中位数增加 9.2%。启动在这组数据中缩短 9.6%，而同一制品使用临时修订名的先导组配对倍率为 1.000×，两组结果不足以确认启动有稳定改善。 / First authorized execution showed a 2.0% increase in median paired latency, missing the 100× speedup goal. Subsequent cold queries increased by 9.2% on the same measure. Startup was 9.6% faster in this set, while the preliminary set with the same artifacts and temporary revision names yielded a paired ratio of 1.000×. The two sets do not establish a reproducible startup improvement.

## Code size and references / 代码量与参考文档

统计两版中 `src/sandbox/`、Provider 与 IPC crate 的 `src/`、Gateway Capability handler 下 Git 跟踪的 Rust 文件。用 Rust 语法树排除两个单独的测试文件及受 `cfg(test)` 或 `cfg(all(test, ...))` 控制的项。原始清单与脚本保存在工作树证据目录。 / Counts cover Git-tracked Rust files in `src/sandbox/`, the provider and IPC `src/` trees, and the Gateway Capability handler. The Rust syntax tree excludes two standalone test files and items gated by `cfg(test)` or `cfg(all(test, ...))`. The worktree evidence includes the count and script.

| 口径 / Metric | 基线 / Baseline | 候选 / Candidate | 差值 / Delta |
|---|---:|---:|---:|
| 生产 Rust 物理行 / Physical Rust production lines | 24,574 | 25,027 | +453 (+1.84%) |
| 同范围含测试 / Same scope including tests | 40,515 | 41,228 | +713 (+1.76%) |

`SANDBOX.md` 补齐现行 `LoopbackPorts`、`max_memory_mb`、`timeout_secs` 与代际观测契约。旧 Seatbelt 链接已指向 Provider crate，`FEATURE_LOCATOR.md` 标注旧 PTY 和原生 drain 路径的历史出处。`RELEASE.md` 补充 v1 协商和 Linux `bwrap` 信任约束。文档链接检查器的空白目标回归用例通过。用同一检查器忽略检出前缀和行号后对比，现存缺失目标从 210 项降到 209 项，唯一变化是 Seatbelt 链接已修复。 / `SANDBOX.md` now matches the current `LoopbackPorts`, `max_memory_mb`, `timeout_secs` and generation observation contract. The Seatbelt link points to the provider crate. `FEATURE_LOCATOR.md` marks former PTY and native drain paths as historical, and `RELEASE.md` covers v1 negotiation and Linux `bwrap` trust requirements. The link checker passed its blank-destination regression case. With the same checker and normalized checkout prefixes and line numbers, missing targets decreased from 210 to 209. The only changed finding was the resolved Seatbelt link.

[Sandbox reference](../../reference/SANDBOX.md) · [Feature Locator](../../reference/FEATURE_LOCATOR.md) · [Release reference](../../reference/RELEASE.md)
