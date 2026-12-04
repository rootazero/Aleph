# 插件原生宿主验收 / Native plugin host verification

静态阶段验收见下方记录。原生阶段使用同一个 Rust Core 授权和 Provider 生命周期，在实际 Gateway 上分别启动 Pi JSONL RPC 和 DeepSeek Harness ACP。基线 `7baabe3d91c4a14220d8a3915fe797b59a22c665` 不支持这两种原生调用，因此无对应基线时延。 / The static receipt below covers the first phase. The native phase uses the same Rust Core approval and Provider lifecycle to launch upstream Pi JSONL RPC and DeepSeek Harness ACP through the actual Gateway. The baseline does not implement either native operation, so there is no corresponding baseline latency.

[静态验收 / Static receipt](2026-12-04-plugin-static-ingestion-receipt.md) · [授权与调用 / Approval and invocation](../../reference/PLUGIN_SYSTEM.md#pi-与-deepseek-harness-原生运行--native-pi-and-deepseek-harness-execution) · [原生计划 / Native plan](../plans/2026-12-04-plugin-native-host.md)

## 实际行为 / Observed behavior

| 场景 / Scenario | 通过的断言 / Passed assertions |
| --- | --- |
| Pi 1.8.0 | 安装和普通启用不授予原生权限。精确授权后，普通 Agent 工具目录和 `plugins.callTool` 均执行真正的 Pi 回调。仅接收当前调用的通知，命令异常可复现，未批准的命令被拒绝。 / Installation and ordinary enablement grant no native permission. Exact approval enables the actual Pi callback from the ordinary Agent catalogue and `plugins.callTool`. Notifications belong to the current call, command errors are surfaced, and unapproved commands are rejected. |
| DeepSeek Harness 0.2.3-alpha.3 | 实际 ACP Agent 等待 Cordis 工具身份就绪。批准的工具执行体写出可核对的 PID 证据，按 ACP 会话与 tool-call ID 返回终态。未批准的工具在执行体前被拒绝，缺少批准的工具时不发布 Agent。模型通过本地 SSE 测试夹具给出确定性的调用。 / The actual ACP Agent waits for registered Cordis tool identities. The approved tool body writes a verifiable PID marker and produces terminal outcomes correlated by ACP session and tool-call ID. The guard denies an unapproved tool before its body runs, and missing approved tools prevent Agent publication. A local SSE model fixture deterministically requests the tool calls. |
| 授权和生命周期 / Approval and lifecycle | 同名项目实例独立授权，另一个项目无法调用。变化字节导致重载拒绝并保留旧宿主，同内容成功重载会回收上一代。调用中禁用会拒绝晚到结果，回收宿主、测试子进程和私有状态。停用后可更新包，重启不会恢复旧批准。 / Same-ID project instances require independent approval and other projects cannot invoke them. Reload with changed bytes preserves the old host. Successful reload with matching content retires the previous generation. Disable during an active call rejects late output and reaps the host, fixture child, and private state. After disable, the package can be updated and restart does not revive its old approval. |

真实宿主源码接口分别查阅了 Pi `8d91521bf`、DeepSeek Harness `841f76d3c5`，Claude Code 行为以官方清单文档为准。DSH profile 通过已有 ACP 请求类型和 Agent 注册入口接入，保留由 Core 管理的 stdio 进程和完整工具更新。 / Interface analysis used Pi `8d91521bf` and DeepSeek Harness `841f76d3c5`. The official manifest reference defines Claude Code behavior. The DSH profile reuses existing ACP request types and Agent registration while retaining its Core-managed stdio process and structured tool updates.

[Pi RPC](https://docs.pi.dev/latest/rpc) · [Claude Code 插件清单 / Manifest reference](https://code.claude.com/docs/en/plugins/manifest-reference) · [Cordis 工具 / Tools](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/cordis-tutorial/07-into-the-harness.md)

## 配对测量 / Paired measurements

MacBook Pro，Apple M3 Max、36 GiB、macOS 27.2.1 arm64，Rust 1.99.1、Node 26.13.1、Bun 1.4.3。生产候选 `698061740a556c17fbf3d2bad2326c47b174fb6a`。每个宿主九次，交替反转顺序。通过实际 RPC 计量批准至就绪、首次成功调用以及禁用至宿主退出。只有整个场景通过才计入样本，包括随后重启的断言。DSH 使用本地模型夹具，耗时包含该夹具而非远程供应商。 / Apple M3 Max MacBook Pro with 36 GiB, macOS 27.2.1 arm64, Rust 1.99.1, Node 26.13.1, and Bun 1.4.3. Each host ran nine times, reversing the order on alternate trials. The measurements cover approval through readiness, the first successful invocation, and disable through host exit. A sample counts only after the full scenario passes, including restart assertions. DSH uses the local model fixture for this measurement.

| 原生操作 / Native operation | Pi，中位数 [最小, 最大] / Median [min, max], ms | DSH，中位数 [最小, 最大] / Median [min, max], ms |
| --- | ---: | ---: |
| 批准并就绪 / Approve and ready | 1901.42 [1840.35, 1918.91] | 2324.11 [2265.38, 2809.71] |
| 首次调用 / First invocation | 1.07 [0.96, 1.77] | 94.80 [86.06, 101.09] |
| 禁用并退出 / Disable and exit | 11.89 [10.03, 13.92] | 15.00 [13.18, 97.59] |

192 包静态夹具按基线和候选交错各九次，复用静态阶段方法和同一语料。计时阶段与编译分开。 / The final 192-package static fixture repeats the static-phase method and corpus, interleaving baseline and candidate for nine observations each. Timing ran outside compilation.

| 静态操作 / Static operation | 基线 / Baseline, ms | 最终候选 / Final candidate, ms |
| --- | ---: | ---: |
| CLI 冷发现 / Cold CLI discovery | 1110.07 [1096.50, 1386.14] | 1098.13 [1089.63, 1284.18] |
| CLI 安装 / CLI install | 28.85 [27.83, 40.36] | 27.87 [26.79, 42.28] |
| 冷解析 / Cold parsing | 82.02 [79.91, 203.27] | 83.67 [83.26, 86.60] |
| 暖读取 / Warm read | 16.82 [16.07, 18.11] | 16.79 [16.18, 18.34] |
| 修改后强制重扫 / Forced rescan after edit | 0.49 [0.42, 2.46] | 0.47 [0.41, 0.53] |

冷解析的元数据操作 7,824 → 5,088，内容读取 432 → 408，canonicalization 2,328 → 2,304，目录读取 384 次。暖读取两版均为零内容读取，元数据操作由 2,496 增至 2,544。八种单包布局的最终 CLI 发现中位数变化为 −0.87 至 +0.29 ms。静态阶段生产 Rust LOC 为 11,711 → 11,575。将原生阶段一并计入后，45 个含生产代码的变更 Rust 文件约 27,391 → 29,781 物理行，排除测试文件与 `#[cfg(test)]`，另新增 81 行生产 JS。未达到 100 倍提速或代码减半目标。 / Cold parsing used 7,824 → 5,088 metadata operations, 432 → 408 content reads, and 2,328 → 2,304 canonicalizations, with 384 directory reads. Both warm runs used zero content reads, while metadata operations rose from 2,496 to 2,544. Across eight single-package layouts, the final median CLI discovery change ranged from −0.87 to +0.29 ms. Static-phase production Rust LOC was 11,711 → 11,575. With the native phase included, the 45 changed Rust files containing production code total approximately 27,391 → 29,781 physical lines outside test files and `#[cfg(test)]`, plus 81 new lines of production JavaScript. The measurements did not reach the 100× latency or 50% code reduction targets.

原始文件位于验收工作树的 `target/plugin-ingestion-evidence/`。下表为 JSON 文件和每个宿主九份日志按试次顺序拼接的 SHA-256。 / Raw files are under `target/plugin-ingestion-evidence/` in the verification worktree. The hashes cover each JSON file and the nine concatenated logs for each host in trial order.

| 证据 / Evidence | SHA-256 |
| --- | --- |
| `base/b5-final-paired.json` | `9b366e1bdc23b24c50a879ebf867fc9f8e634a039b9597e35ac8cc9e5bb72255` |
| `current/b5-final-paired.json` | `988e8404cc5295773176d3a78a4b9be23d39e0ad1c8dbf8e1762357dfbd3551f` |
| `current/b5-final-native-approval-{1..9}.log` | `ab8e75fc4a2d3922f93fa9165ae910c3d13aba845c8144f446034caa68e30385` |
| `current/b5-final-native-dsh-{1..9}.log` | `e21fb3b12a6c355c7dbc4f01e5c451a08d7cd2bd4d9fb8f7c8289a80fc9d97ca` |

## 独立审阅 / Independent review

静态审阅覆盖共享安装事务、归档作用域和清单缓存，未发现阻塞项。原生审阅发现宿主文件在摘要计算与启动之间可被替换，以及撤权在无法确认终止时仍报告成功。最终实现启动私有副本中的 Node，以宿主原模块路径加载已校验的入口字节。撤权立即关闭准入，终止未确认时返回显式错误并保留监督任务继续清理。宿主的传递依赖和 OS 运行库由管理员维护。 / Static review examined shared installation, archive scope, and manifest caching and found no blockers. Native review identified replacement of host files between hashing and launch, and revocation reporting success with unconfirmed termination. The final implementation starts the private Node copy and loads the verified entrypoint bytes at the upstream module location. Revocation closes admission immediately and reports unconfirmed termination while the supervisor continues cleanup. Operators maintain the host's transitive dependencies and OS libraries.

## 回归与边界 / Regression checks and limits

最终锁定构建通过。Core 的十组定向测试共通过 470 项，另有 1 个默认忽略的计时探针由配对脚本显式执行。静态阶段另有 258 项 CLI 测试通过。十四项静态 Gateway/CLI 场景均验证通过，可见性首轮问题见下文。两项原生场景均使用真实宿主。原生代码拥有 daemon 所属 OS 用户的权限，私有工作目录与受限进程环境用于准备和生命周期管理。此次实机原生验证覆盖 macOS arm64。 / The final locked build passed. Ten targeted Core filters passed 470 tests. The paired harness explicitly ran the one timing probe ignored by default. The static phase also passed 258 CLI tests. All fourteen static Gateway/CLI scenarios passed verification, with the visibility first-run issue recorded below. Both native scenarios used upstream hosts. Native code has the daemon OS user's privileges. Private state and a restricted process environment support preparation and lifecycle management. Live native verification covered macOS arm64.

最终工作区格式检查保留了基线已有的 80 个格式差异块，涉及 30 个路径。变更 Rust 文件的格式检查通过。扩展全量过滤测试和 Gateway 方法普查各有 4 个同名失败在固定基线上复现。Skills 可见性 QA 先通过正式 `skill_list` 触发目录就绪。最后一次候选首轮仍碰到同一首次请求刷新问题，独立启动基线与候选后各复跑一次，均通过。 / Workspace formatting retains 80 pre-existing diff hunks across 30 paths. All changed Rust files pass formatting. The broad extension filter and Gateway method census each have four failures with the same names reproduced on the pinned baseline. Visibility QA requests catalogue readiness through `skill_list`. The first final-candidate run hit the known first-request refresh issue. A fresh baseline and candidate run passed once each.

[QA 正常入口 / QA entry point](../../../qa/plugins/run.sh)
