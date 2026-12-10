# Shell 安全重构验收 / Shell security verification

基线 / Baseline `fd032793f79f4c5bd3272b88b9bbfcf502ec8a17`。候选为 `refactor/shell-security` 的实现。下表区分 Core 入口测试、原生 Provider 测试和隔离探针。/ The candidate is the implementation on `refactor/shell-security`. The tables distinguish Core entry-point tests, native Provider tests, and isolated probes.

## 架构对照 / Architecture comparison

| 参考 / Reference | 观察 / Observation | Aleph 落点 / Implementation |
| --- | --- | --- |
| Codex `808f3345e9` | `exec_command` 与 `write_stdin` 同属有边界的进程会话，续接使用进程 ID。/ `exec_command` and `write_stdin` share a bounded process session and resume by process ID. | Automation Shell 与 PowerShell 复用 `BashExecTool`、`WorkspaceSandbox` 和原有作业注册表。受控 JSONL 继续使用已有的前缀检查与单次审批。/ Automation Shell and PowerShell reuse those Core components. Controlled JSONL retains its checked prefix and single-use approval. |
| cc-safety-net `deaf9af3` | 预先识别明确的高风险 Git、删除和敏感文件访问。/ Classifies recognizable high-risk Git, deletion, and sensitive-file access before dispatch. | 扩展现有命令策略。常见可合法执行的破坏操作走单次审批，硬拒绝优先。实际读权限由原生 Provider 执行。/ The existing command policy classifies explicit operations, with single-use approval for common legitimate destructive actions and priority for hard denials. The native provider enforces read scope. |
| ClawShell `bf285bd` | 隐私检查后，代理对预先配置的目的地注入认证。/ A proxy injects authentication for configured destinations after privacy checks. | 独立 `shell_access` Tool Capability 使用一次性操作员审批。固定 HTTPS GET、DNS 绑定、禁止重定向，响应按字段发布。/ The separate `shell_access` Tool Capability uses one-time operator approval, a fixed HTTPS GET, DNS pinning, no redirects, and a projected response. |

参考仓库有既有本地修改。对照以本机检出源为准。通过 `graphify update --no-cluster` 刷新所选源范围，节点数 / 边数分别为 Aleph 9,376 / 24,727、Codex 2,383 / 5,606、cc-safety-net 3,467 / 8,295、ClawShell 1,337 / 3,287。/ Reference checkouts carried existing local changes. The comparison follows the inspected source. The graph refresh covered selected source snapshots. [批准的设计 / Approved design](../specs/2026-12-11-shell-security-design.md)

## 原生行为和授权 / Native behavior and authorization

| 执行环境 / Environment | Provider 单元 / Unit | Provider 进程 / Process | IPC 单元 + 集成 / Unit + integration |
| --- | ---: | ---: | ---: |
| Linux x86_64 | 98 | 6 + 2 单独运行的原生用例 / separately run native cases | 47 + 5 |
| macOS arm64 | 108 | 4 | 45 + 5 |
| Windows 11 build 28000 x64 MSVC | 104 | 11 | 40 + 5 |

- Linux 在固定保护位置与显式读取根相交时，基线进程可读合成夹具 5/5，候选在启动前拒绝 5/5。macOS 在同一可读工作区中允许公开文件并拒绝受保护文件，真实子进程退出码分别为 0 和 1。Windows 在授予范围冲突时于目标启动前拒绝。Windows 保持四个系统 AppContainer profile 和一个管理员 WFP 测试为忽略状态。/ Baseline Linux read a synthetic fixture in all five overlapping grants. The candidate refused all five before spawn. The native macOS child read the public file and was denied the protected sibling, exiting 0 and 1 respectively. Windows refused an overlapping grant before starting the target. Four existing AppContainer profile tests and one administrative WFP test stayed ignored.
- 基线的普通工作区 cwd 测试期待可写符号链接在无需审批时通过。同一精确基线可单独复现失败，后端准备后已有路径重验。新回归要求拒绝该路径，并断言原生驱动调用次数为零。原生 macOS 环回测试原来把内建 syslog Unix socket 规则计成公网 IP 放行，断言现在检查 IP 规则。/ The exact baseline reproduces the stale expectation that a writable symlink cwd succeeds without an approval wait. Existing dispatch-time revalidation already refuses it. The regression now asserts refusal and zero driver calls. The macOS loopback assertion now checks outbound IP rules and accounts for the built-in Unix syslog socket rule.
- 凭据权限探针使用生产 Tool 源码和可计数替身，覆盖 10 个场景。无人值守、拒绝、超时、配置漂移、调用身份漂移、目的地址拒绝、重试拒绝和删除配置八种情况下，凭据读取均为零。单次批准调用合成后端一次。对同一目标并发批准一次、拒绝一次，总计读取一次。单线程阻塞池夹具另证实排队过期的请求在执行前停止。/ The credential probe runs the production tool with instrumented adapters across 10 scenarios. Unattended calls, denials, expiry, config drift, identity drift, invalid destinations, denied retries, and removed config produced zero reads. A single approval performed one synthetic read. Two concurrent calls to the same target, one approved and one denied, made one read total. A separate one-thread blocking-pool test verified that queued expired lookups stop before backend access.
- 真实 Linux Secret Service 使用独立 D-Bus、临时环境与会话集合。生产读取器依次观察到条目缺失、读回预期合成值、删除后再次缺失。HTTPS 响应投影使用本机 TLS 夹具。1Password 适配器的合成可执行文件验证了固定参数和环境筛选，还验证了超限输出、非零退出和链接路径会被拒绝。/ A real Linux Secret Service ran on a private D-Bus session with temporary settings and an in-memory collection. The production reader observed the entry missing, read the expected synthetic value, and observed it missing again after deletion. The HTTPS projection test uses a local TLS fixture. A synthetic executable exercised the 1Password adapter's fixed arguments and environment filtering, plus refusal of oversized output, nonzero exits, and symlink paths.

## Core 和回归门禁 / Core and regression gates

| 范围 / Scope | 精确基线 / Exact baseline | 候选 Core 构建 / Candidate Core build |
| --- | --- | --- |
| 16 个测试组，按测试名去重 / 16 test groups, deduplicated by test name | 940 通过 / passed, 4 失败 / failed, 4 忽略 / ignored | 968 通过 / passed, 3 失败 / failed, 4 忽略 / ignored |
| 沙箱测试组 / Sandbox test group | 452 通过 / passed, 1 失败 / failed, 4 忽略 / ignored | 456 通过 / passed, 0 失败 / failed, 4 忽略 / ignored |
| Automation 工具 / Automation tool | 3 通过 / passed | 5 通过 / passed |
| 输出发布 / Output publication | 4 通过 / passed | 11 通过 / passed |

Core 构建发现 `shell_access` 已注册，Panel 工具分组却缺少该工具。补入「文件与代码」后，用更新后的生产模块和从实际注册表提取的 182 个目录条目及 23 个独立注册条目复跑。修复前，既有分组检查和 Panel JSON 探针都失败。修复后，五个相关测试全部通过。Core 的整组计数来自加分组条目前的构建。/ The Core build found that `shell_access` was registered but missing from the Panel's tool categories. After adding it to Files and Code, the isolated module test ran the updated production module with 182 catalog definitions and 23 registry-only entries extracted from the repository. The existing grouping check and the Panel JSON probe both failed before the fix. All five relevant tests passed after it. The aggregate Core counts come from the build before the category entry was added.

基线的工具登记清点失败在候选 Core 中通过。仍可复现两项基线失败，分别是 `src/skill/provider/mod.rs` 的 `INSTALLED` 未走 CapabilitySlot，以及工具 schema 总量超过 104,185 B 上限。候选从 105,965 B 降至 105,341 B，门槛沿用原值。/ The candidate Core passed the tool registration census that failed on the baseline. Two inherited failures reproduced. `INSTALLED` in `src/skill/provider/mod.rs` sits outside a CapabilitySlot, and the registry schema exceeds its 104,185 B ceiling. The candidate reduced schema size from 105,965 B to 105,341 B at the original ceiling.

新增 Tool 的注册和分发检查通过，定义数 192 → 193、分发分支 195 → 196、未分发 0 → 0。Capability 审计的八项陈旧基线及配置审计的两项既有失败在精确基线上复现，候选输出逐字节一致。相同的干净 Git 快照中，文档连线失败 804 → 804、建议 84 → 84，Markdown 缺失目标 214 → 214，逐项比较无新增。/ The tool wiring check passed. Definitions rose from 192 to 193, dispatch arms from 195 to 196, and missing dispatch entries stayed at zero. The capability audit's eight stale baseline entries and the configuration audit's two existing failures reproduced with byte-identical output on the exact baseline. The clean Git snapshots had the same 804 documentation wiring errors, 84 advisories, and 214 missing Markdown targets, with no new diagnostics in the item-by-item comparison.

## 性能和规模 / Performance and size

| 度量 / Metric | 每侧样本 / Samples per side | 基线 p50 / p95 | 候选 p50 / p95 |
| --- | ---: | ---: | ---: |
| Linux release 原生 IPC 单次空操作 / Release native IPC no-op (ms) | 150 | 11.800 / 23.105 | 13.383 / 23.050 |
| Linux debug 原生 IPC 单次空操作 / Debug native IPC no-op (ms) | 150 | 18.223 / 29.155 | 15.102 / 27.292 |
| 命令策略判定 / Command classification (µs) | 50,000 | 6.147 / 8.940 | 6.426 / 9.779 |
| 运行中的后台读取 / Running background read (µs) | 5,000 | 32.131 / 44.982 | 5.309 / 8.102 |
| 终态输出筛查 / Terminal output filtering (µs) | 5,000 | 33.527 / 52.526 | 49.732 / 87.730 |

- 每种度量在同机运行五组交替对照。原生项包含单次 Provider IPC、沙箱调度、真实进程执行和终态回复。release 和 debug 各自两侧均成功 150 次。两侧发布构建使用独立 Cargo 输出目录，实测握手分别为 v1 和 v2。候选配置 32 个合成保护路径，两侧均实际使用 Landlock，因 cgroup 未委派而报告部分原生能力。/ Each metric used five alternating pairs on one host. A native sample includes Provider IPC, sandbox dispatch, a real process, and its terminal reply. Both sides succeeded 150 times in each build profile. The release builds used separate Cargo target directories and negotiated v1 and v2 respectively. The candidate carried 32 synthetic protected paths. Both used Landlock and reported partial native capability because cgroups were undelegated.
- 三项源代码度量使用独立 release 夹具，直接计时实际 Rust 策略与发布函数，不含 Gateway、审批或进程启动。运行中输入都是 4,032 源字节。基线即时发布 4,032 字节，候选等待并于终态发布同样的普通文本，因此实时读取的低延迟反映阶段变化。终态增加 PII 检测，独立合成手机号由明文变为 `[PHONE]`。/ The other three rows use an isolated release harness that times actual Rust policy and publication functions without Gateway, approval, or process startup. Both receive 4,032 source bytes. The baseline publishes them live and the candidate publishes them at completion, so the lower running-read latency reflects deferred work. Terminal processing adds PII detection, demonstrated by the synthetic phone fixture.
- 源代码测量保存在 `source-comparison-final.json`，原生 release 和 debug 测量分别保存在 `native-comparison-release.json` 和 `native-comparison-final.json`。发布二进制哈希见 `native-release-binaries.sha256`。/ The source harness and native release and debug receipts record the measurements. The release binary hashes are in `native-release-binaries.sha256`.

| 范围 / Scope | Rust 文件 / Files | 全部物理行 / All physical lines | 生产物理行 / Production physical lines |
| --- | ---: | ---: | ---: |
| 沙箱、Provider 和路径保护 / Sandbox, Provider, and path rules | 19 | 17,755 → 18,456 | 8,614 → 9,063 |
| 执行与注册 / Execution and registration | 10 | 15,861 → 16,276 | 8,873 → 9,148 |
| 输出与 PII / Publication and PII | 3 | 4,466 → 4,804 | 2,697 → 2,813 |
| 凭据与 SSH / Credentials and SSH | 8 | 2,341 → 4,226 | 1,435 → 2,789 |
| 合计 / Total | 40 | 40,423 → 43,762 | 21,619 → 23,813 |

在改动的 Rust 文件上计数。生产口径排除测试目录及语法树标记的只在测试中编译的项。新增生产代码 2,194 行，主要来自授权的凭据用途和 SSH 静态解析。100 倍提速和减半目标均未达到。/ Counts cover the changed Rust files. The production column excludes integration-test files and AST items that compile only for tests. Production code grew by 2,194 lines, mainly for authorized credential use and static SSH parsing. Neither the 100× latency target nor the 50% size target was reached.

## 行为边界 / Behavior boundaries

- 旧宿主 Shell 路由的清理位置是 `src/builtin_tools/automation_tool.rs` 的 `run_script` 和 `run_background` 入口。公开桌面接口及平台测试继续提供宿主脚本入口。同一工具的 AppleScript、JXA 与 Shortcuts 继续使用桌面接口。/ The old host-shell route was removed from the `run_script` and `run_background` entries in `src/builtin_tools/automation_tool.rs`. The public desktop interface and platform tests retain host scripting. The tool still uses the desktop interface for AppleScript, JXA, and Shortcuts. [Automation entry point](../../../src/builtin_tools/automation_tool.rs) · [Desktop capability](../../../desktop/shared/src/traits/automation.rs)

- 命令规则匹配显式形态。原生读取边界只覆盖已声明的受保护位置及后端能证明的授权，无法核验的重叠拒绝。现存硬链接副本、任意编码后的明文和未知凭据不在本轮验证范围。Windows 固定路径策略要求 AppContainer，实际拒绝用例验证的是冲突时的启动前拒绝。Linux 保留可变工作区 `deny_read_globs` 的不支持结果。/ Command rules match explicit forms. The native read boundary covers declared protected paths and grants the provider can verify. Unverifiable overlap is refused. Preexisting hard-link aliases, arbitrary encodings of plaintext, and unknown secrets are outside this verification. The Windows fixed-path policy requires AppContainer and the Windows refusal case verifies pre-launch conflict rejection. Linux retains the mutable-workspace `deny_read_globs` unsupported result.
- PII 过滤启用时，跨行检测可等待终态。缓冲区缺失关键上下文时扣留剩余内容，按照源字节位置报告。Unix 显式日志只创建新的 `0600` 文件，后续写入过滤后的终态结果，Windows 显式日志返回不支持。/ With PII filtering enabled, cross-line checks can wait for terminal output. Missing buffer context causes withholding with source-byte accounting. Unix explicit logs create a new `0600` file and write filtered terminal output. Windows reports explicit logs unsupported.
- 现有系统钥匙库适配层覆盖 Keychain、Credential Manager 和 Secret Service。本轮使用合成凭据及测试适配器。1Password CLI 与 SSH 静态安全读取目前仅启用于 Unix。SSH 查询需要配置来源及授权，只输出 `HostName`、`User`、`Port`，遇到无法静态求值的目标返回明确错误。/ The existing OS keyring adapter covers Keychain, Credential Manager, and Secret Service. This run uses synthetic credentials and test adapters. The 1Password CLI and secure static SSH lookup currently run on Unix. SSH lookup requires configured sources and approval, returns only `HostName`, `User`, and `Port`, and reports targets that cannot be resolved statically.

## 证据与重跑 / Evidence and reproduction

- 原始回执保存在当前隔离工作树下的 `target/shell-security-evidence/`。原生测试使用 `provider-linux-final.log`、`macos-provider-exact.log`、`windows-native-final.log`。授权与队列探针见 `shell-credential-approval-probe-v2.log` 和 `keyring_deadline-v2.log`，真实 Linux 密钥库见 `native-secret-service-v2.log`，1Password 参数探针见 `one-password-invocation.log`，基线符号链接回归见 `symlink-baseline-isolated.log`。/ These raw receipts record the native runs, credential and queue probes, the private Linux keyring, the synthetic 1Password invocation, and the independent baseline symlink reproduction.
- Core 构建、基线与候选的测试名对比和分组复测见 `core-delivery-build.log`、`core-delivery-comparison.tsv`、`tool-category-red.log` 及 `tool-category-green.log`。/ These receipts record the Core build, the comparison by test name, and the grouping reproduction before and after the fix.
- 使用 `cargo test --locked --offline -p aleph-sandbox-provider -p aleph-sandbox-provider-ipc` 跑原生测试。Linux 可额外运行 `cargo test --locked --offline -p aleph-sandbox-provider --test process -- --ignored --test-threads=1`。对照工具输入分别为精确源码构建的 v1 和 v2 Provider 二进制。/ Run the commands above for the native suites and pass binaries built from the exact two source versions to the matched comparison script. [原生对照脚本 / Native comparison script](../../../qa/sandbox/shell_security_native.py)
- 参考文档将旧 Automation 宿主路径描述改为当前 Core 调用链。Sandbox 发布包的 Provider IPC 协议号为 2。/ The locator now describes Automation's current Core call path in place of the old host path, and the Sandbox release contract records Provider IPC protocol 2. [Feature locator](../../reference/FEATURE_LOCATOR.md) · [Sandbox](../../reference/SANDBOX.md) · [Security](../../reference/SECURITY.md) · [Release](../../reference/RELEASE.md)
