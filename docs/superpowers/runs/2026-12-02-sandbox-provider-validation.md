# Sandbox Provider 验收记录 / Sandbox Provider Validation

## 判定标准 / Acceptance criteria

冷启动和纯 Capability 查询保持零 Sandbox provider 子进程。执行回执同时记录 Core PID、provider PID、安装后二进制路径、SHA-256 和终态。只有观察到明确的终态和进程退出，才确认清理完成。

Cold startup and passive Capability reads leave the Sandbox provider process absent. Execution receipts record the Core and provider PIDs, installed image path, SHA-256, and terminal result. Cleanup requires terminal evidence and observed process exit.

合并后的 `cargo tree --offline --locked -e normal -p alephcore` 只列出 `aleph-sandbox-provider-ipc`。原生 Provider 单独构建。 / The combined Core's normal Cargo dependency graph includes `aleph-sandbox-provider-ipc`. The native provider is built as a separate executable.

## Windows 预验收 / Windows preflight

Windows x86-64 在受信任的安装目录中运行了 Task 2 的 Core 和 Sandbox provider。Core SHA-256 为 `efcf5d39b5134f50f0b9f9a342234b9791c187dd3e2a361e23a4c159589576b0`。安装后的 provider SHA-256 为 `1d20ee84239f4eed05826ed21c9d81658524ad7e157030a8822b0b9c7e3205d1`。

The Task 2 Windows x86-64 binaries ran in a trusted installation directory. Their digests above identify the preflight artifacts.

另外用同一份 Core 验证了 Cargo `release` 构建的 provider。SHA-256 为 `a0248e461ee9c78a9e2cf4209cfa99ec414a0728da87042451ec9aa6edc7f229`。实际命令退出码为 0，结束后观测到零 provider，禁用执行返回退出码 2。/ The same Core also exercised the optimized provider with the digest above. The native command returned exit code 0, the provider process exited, and disabled execution returned exit code 2.

| 入口 / Entry point | 已观察的结果 / Observed result |
| --- | --- |
| `sandbox-debug` | 只读摘要和禁用路径保持零 provider 进程。普通命令通过真实 provider 返回退出码 0 和预期输出，结束后 provider 退出。 / Passive summary and disabled execution left no provider process. An ordinary command returned exit code 0 and the expected output through the real provider, which then exited. |
| Node `tool.call` | 本地中心夹具记录普通 bash 调用回执、禁用拒绝和 Node 注销后的 provider 退出。 / The loopback center fixture recorded an ordinary bash result, disabled denial and provider exit after Node deregistration. |
| Gateway `chat.send` | 本地模型生成普通 bash 调用，Gateway 回传退出码 0 和实际输出。 / The loopback model issued an ordinary bash call, and Gateway returned exit code 0 and the actual output. |
| Core 和 provider 异常退出 / Core and provider crash | 在观察到原生 launcher 后终止夹具持有的 Core 或 provider。两条路径均观察到了清理，provider 崩溃时 Core 返回连接关闭，命令未产生成功标记。 / The fixture terminated its Core or provider after observing the native launcher. Both runs observed cleanup. The provider crash returned a connection-closed error and the command emitted no success marker. |
| 独立安装 / Standalone install | 用真实 `scripts/install.ps1` 和本地下载夹具验证了升级、损坏产物拒绝、不匹配的已安装协议拒绝、回滚以及旧版清单兼容性。 / The real `scripts/install.ps1` with local download fixtures verified upgrade, corrupt artifact rejection, incompatible incumbent protocol rejection, rollback and legacy manifests. |

本机的原生命令走 Windows restricted-token 回退路径。AppContainer 初始化或启动分别出现 `0x800706c6` 和 `0x000000cb`。Windows managed browser 的 WFP 路径需要提升权限，本会话令牌没有该权限。

Native commands on this host used the Windows restricted-token fallback. AppContainer initialization or launch reported `0x800706c6` and `0x000000cb`. Windows managed browser coverage requires an elevated token for WFP, which this session lacks.

## 合并候选版的 Windows 原生验收 / Integrated Windows native verification

Core 从 `6817a067220d0dbdd8032fe4498bb4f514775c31` 用 Cargo `dev` 构建，SHA-256 为 `16fbcba40963a61e78f76d2f41a62eff4791f9e81caebd5ac7ec329f7987574b`。同一安装目录中的 Sandbox provider 为 Cargo `release` 构建，安装版本为 `26.9.1`，协议为 `1`，SHA-256 为 `a0248e461ee9c78a9e2cf4209cfa99ec414a0728da87042451ec9aa6edc7f229`。

The Windows receipts identify the exact Core source revision, installed provider revision, protocol and file digests above.

- `cli.json` 记录摘要时零 provider、普通命令退出 `0`、禁用退出 `2` 且零 provider。普通命令结束后，观察到的 provider 已退出。Core 和 provider 崩溃夹具分别在原生 launcher 存活时终止目标，随后确认所观察的 launcher 和 provider 均退出。Provider 崩溃回执记录了 `sandbox provider connection closed`。 / The CLI receipt records zero provider processes for summary and disabled execution, successful ordinary execution and exit of the serving provider. Both crash fixtures observed the native launcher before termination and confirmed exit of the observed processes. The provider crash surfaced `sandbox provider connection closed`.
- `node.json` 记录真实 Node 的普通 `tool.call` 返回命令结果、禁用调用拒绝和正常注销后的 provider 回收。 / The Node receipt records an ordinary tool result, disabled denial and provider cleanup after normal deregistration.
- `gateway-execution.json` 记录真实 `chat.send` 普通 bash、协议 `2` 候选拒绝、兼容版本替换、禁用拒绝及恢复 `bundled`。错误协议握手后继续使用第 `1` 代。首次执行兼容版本 `0.0.901` 启动第 `2` 代，恢复安装默认版本 `26.9.1` 后启动第 `3` 代。三个服务进程均在关停后消失。 / The Gateway receipt records ordinary bash through `chat.send`, rejection of a wire-protocol `2` candidate, compatible replacement, disabled denial and restoration of `bundled`. The failed probe preserved generation `1`. Compatible execution started generation `2`, and restoring the installed default started generation `3`. All observed serving processes were absent after shutdown.
- 同一主机的普通 CLI 仍走 restricted-token 回退，AppContainer 创建报告 `0x800706c6`。 / Ordinary CLI execution on this host used the restricted-token fallback after AppContainer creation reported `0x800706c6`.

## Windows 打包和回滚 / Windows package and rollback

NSH `0.7.2` 构建了实际 Aleph 桌面宿主和专用 Windows 运行器。`scripts/nsh_package.sh` 使用 Inno Setup `6.7.3` 重编译安装器，将同一组已验证二进制打入 ZIP 和安装器。解包后逐一核对 Core、Terminal、Webhook、Graph、Sandbox 的文件 SHA-256，以及四个 Provider 的 manifest、协议和默认版本。两个解包目录均通过 `sandbox-debug` 原生执行、摘要保持冷态、禁用拒绝和执行后的进程回收。 / NSH `0.7.2` built the Aleph desktop host and its Windows runner. The packaging script rebuilt the installer with Inno Setup `6.7.3`. Both extracted payloads matched the original Core and four Provider binaries, manifests, protocol versions, and default revisions. Each extracted payload passed native `sandbox-debug` execution, a cold summary, disabled denial, and process cleanup.

| 工件 / Artifact | SHA-256 |
| --- | --- |
| `Aleph-26.9.1-windows-x86_64.zip` | `01684dddbcc3e665f42b8dd36e792bcf10c92dcccc0a7485c58d387ff1320684` |
| `Aleph-setup.exe` | `af84d4c1c5289d58778fd1f33db2ed3c669678b078e91c230975b64556c1bc78` |

归档回执为 `package-byte-verification.json`、`package-cli.json` 和 `setup-cli.json`。本地包的 Core 使用与基线一致的 Cargo `dev` profile，Sandbox provider 采用 Cargo `release`。发布工作流使用 release profile 构建发布工件。 / Package receipts are `package-byte-verification.json`, `package-cli.json`, and `setup-cli.json`. The local package contains the same Cargo `dev` Core profile used for the baseline and a Cargo `release` Sandbox provider. The release workflow builds release-profile artifacts.

## Windows 启动基线 / Windows startup baseline

基线 `7e8c3bfda4348359df815b0da113c1339b9cf2e4` 已使用与候选相同的 Cargo `dev` 配置从源码编译。基线服务 SHA-256 为 `7899b6eb7d3cf4413cdd8748f1a95419a920861bf6cf051971cdb425bb67001f`。独立试跑从进程启动到 Gateway `connect` 回执耗时 54,740 ms，Core 工作集为 172,388 KiB。交错测量以独立的成对回执为准。

The baseline commit above was built from source with the same Cargo `dev` profile as the candidate. The fixture dry run reached the Gateway `connect` receipt in 54,740 ms with a Core working set of 172,388 KiB.

`gateway-bench.json` 记录同一台主机交错运行的三对样本。候选版的每次被动读取、禁用及恢复冷态均通过零 provider 进程断言。候选版的启动耗时和 Core 工作集中位数在本轮分别高 578 ms 和 524 KiB。三个样本不足以估计稳定的性能差异。 / The receipt records three interleaved pairs on one host. Every candidate passive read, disable and cold re-enable passed the zero-provider-process assertion. Candidate medians were 578 ms higher for readiness and 524 KiB higher for the Core working set. Three pairs cannot establish a stable performance difference.

| 指标 / Metric | 基线 / Baseline | 候选 / Candidate |
| --- | ---: | ---: |
| Gateway `connect` 中位数 / Median readiness | 22,876 ms | 23,454 ms |
| Core 工作集中位数 / Median working set | 162,376 KiB | 162,900 KiB |

基线原生 `sandbox-debug` 同样通过 restricted token 执行并返回退出码 0。基线的 AppContainer 启动报告 `0x00000539`。/ The baseline's native `sandbox-debug` command also succeeded with the restricted token and returned exit code 0. Its AppContainer launch reported `0x00000539`.

## Core 测试补充证据 / Core test evidence

Windows 的单作业 Core 单元测试构建在可用物理内存降到 1.66 GiB、系统提交余量降到 3.25 GiB 时中止。该命令尚未运行测试。随后用小型夹具直接编译 Core 的 IPC 传输源码，三项队列回归全部通过，覆盖取消时补发确认和流控额度、容量释放及最终准入复核。夹具使用真实 IPC 类型，安装解析由上述 Gateway 和 CLI 回执验证。 / The single-job Windows Core unit-test build was stopped at 1.66 GiB of available physical memory and 3.25 GiB of commit headroom. It had yet to execute tests. A small fixture then compiled the Core transport source directly and passed all three queue regressions for cancellation acknowledgements and credits, capacity release, and final admission revalidation. The fixture used the production IPC types. The Gateway and CLI receipts above cover installed artifact resolution.

Windows 全量测试目标的 `cargo check` 在三个集成夹具完成编译检查后进入 Core 单元测试目标。最终目标在剩余 1.31 GiB 物理内存时停止。三个夹具已迁到新版投影和执行策略接口，单独运行 `cargo check` 复查三个集成目标均通过。Core 增加了只读策略访问方法供实现者读取已批准的能力。上述安装包和原生实测使用该补丁之前的 `6817a0672` 工件。 / The Windows `cargo check` reached the Core unit-test target after checking the three migrated integration fixtures. The final target was stopped at 1.31 GiB of available physical memory. The three migrated integration targets also passed a separate `cargo check`. The fixtures use the current projection and execution policy interfaces, and Core exposes a read-only accessor for approved capabilities. The installed binaries and native receipts above use the preceding `6817a0672` artifacts.

## 平台验收范围 / Platform coverage

| 平台 / Platform | 本地验证 / Local verification | 原生发布验收 / Native release verification |
| --- | --- | --- |
| Windows x86-64 | 已解包的 NSH ZIP 和 Inno 安装器均通过摘要、执行、禁用和回收检查。Provider 和 IPC 共 156 项测试通过，5 项系统 AppContainer/WFP 测试维持默认跳过。 / Both extracted NSH packages passed cold, execution, disable, and cleanup checks. Provider and IPC tests passed 156 cases. Five system AppContainer/WFP cases retained their default skip. | Windows 验收使用 restricted-token 回退。 / Windows native verification used the restricted-token fallback. |
| Linux x86-64 | Provider 与 IPC crate 交叉检查通过。 / Provider and IPC crates passed cross-checks. | 固定 JSONL Shell 需要委托 cgroup v2、固定 bwrap 和 JSONL 工件。 / Fixed JSONL Shell requires delegated cgroup v2 and the fixed bwrap and JSONL artifacts. |
| macOS arm64 | Provider 与 IPC crate 交叉检查通过。 / Provider and IPC crates passed cross-checks. | 发布工作流配置了打包后普通命令的 Seatbelt 原生执行检查。 / The release workflow configures an installed native Seatbelt command check. |

复现入口见 [QA 手册 / QA guide](../../../qa/README.md)。静态流程与架构约束见 [Sandbox 参考 / Sandbox reference](../../reference/SANDBOX.md)。

本机未提供 Linux 或 macOS 原生运行环境。Core 的跨平台检查也缺少目标平台 C 工具链。Linux 固定 JSONL、macOS Seatbelt 原生取消和异常清理，以及 Windows AppContainer 成功路径和提升权限的 WFP managed browser 留待对应环境验证。 / The local host provided neither a native Linux nor a native macOS environment, and Core cross-checks lacked the target C toolchains. Native Linux fixed JSONL, macOS Seatbelt cancellation and crash cleanup, successful Windows AppContainer execution, and elevated WFP managed-browser coverage remain open.
