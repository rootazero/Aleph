# Windows Shell 验证记录 / Windows Shell verification

[设计 / Design](../specs/2026-12-14-shell-policy-design.md) · [计划 / Plan](../plans/2026-12-14-shell-policy.md) · [运行约束 / Runtime limits](../../reference/SANDBOX.md)

本页记录首次测试。后续调试构建的双通道结果、Windows 取消回收及限制见[复测记录](2026-12-15-shell-policy-followup.md)。

This page records the first run. The [follow-up](2026-12-15-shell-policy-followup.md) covers both transports in a later debug build, Windows cancellation and remaining limits.

## 如何解读 / Scope

Windows x64，PowerShell 7.6.11，Rust 1.99.1，Python 3.14。服务和沙箱程序使用锁定依赖、单个构建任务、无调试信息的开发配置。基线和候选在独立安装目录运行。检查各自清单、协议 5 和 SHA-256。首次安装继承了允许其他用户写入的权限，运行时正确拒绝。仅对隔离安装目录限制写入并核验，没有修改生产信任规则。

Windows x64 with PowerShell 7.6.11, Rust 1.99.1 and Python 3.14. Both builds used locked development dependencies, one build job and no debug information. Each installation had its own manifest, protocol 5 and verified digests. The initial installation inherited excessive write access and was rejected. Only the isolated installations received restricted permissions. Production trust checks stayed enabled.

## 五个原型 / Five prototypes

用 `python -m unittest discover -s qa/sandbox -p test_shell_policy_variants.py` 复测。五条路径各覆盖七个场景，每组预热 5 次、测量 30 次。原型使用真实子进程和合成策略。结果只用于选择作业归属与权限边界。 / The harness exercises seven cases per design with five warmups and thirty observations each. Real child processes and synthetic policy decisions test ownership and authorization boundaries only.

| 作业归属 / Ownership | 实验观察 / Observations |
|---|---|
| Rust Core | 远端两次提示，人工会话保留。Remote launch and input prompted separately. Human session retained. |
| 人工终端 / Human terminal | 单槽夹具驱逐一次人工会话。One human eviction under single-slot contention. |
| 独立进程 / Service | 满足相同检查，多一层进程通信。Same checks passed with an extra process boundary. |
| 消息通道 / Messaging | 通道退役后输入丢失。Retiring the message route lost the pending input. |
| 共用标签 / Shared label | 远端只有一次提示。Remote launch approval was lost. |

五条路径在审批中撤权或断线后都没有写入。最终采用已有的 Core 作业表，桌面和配对 Web 分开识别。 / All five recorded zero writes after revocation or disconnect. The implementation uses the existing Core registry and distinct desktop and paired Web origins.

## 配对 Web / Paired Web

使用真实配对和本机临时工作区，用合成模型请求 Bash，在批准框中拒绝 Ask。基线 `c1253ed882` 在 Bash 显式允许时没有提示，工具回执成功退出。早期候选 `54e95a16b1` 在写会话记录时误拒绝。把权限版本与普通记录写入分开后，`30e0bd5d10` 通过以下七个场景。

A synthetic model requested Bash over a real paired connection. With explicit Bash allow, the baseline completed without an Ask prompt. An early candidate refused calls during transcript writes. Separating authority revisions from transcript writes restored the following seven cases on `30e0bd5d10`. The fixture declines Ask.

| 场景 / Case | 工具可见 / Offered | 提示 / Prompts | 标记写入 / Writes |
|---|---|---:|---:|
| Plan | 是 / Yes | 0 | 0 |
| Ask | 是 / Yes | 1 | 0 |
| Auto | 是 / Yes | 0 | 1 |
| Full | 是 / Yes | 0 | 1 |
| Full + Gateway 入口拒绝 / Ingress deny | 否 / No | 0 | 0 |
| Full + 全局拒绝 / Global deny | 否 / No | 0 | 0 |
| Full + Agent 拒绝 / Agent deny | 否 / No | 0 | 0 |

前四行仅 Desktop IPC 入口拒绝，其余层显式允许。快捷指令分发未观测到。 / For the first four cases only Desktop IPC denied Bash. Other policies explicitly allowed it. Shortcut dispatch was not observed.

## 短命令 / Short command

`qa/sandbox/windows_shell_wait.py` 交替启动后台命令并等待结束，校验两行输出、退出状态和截断。采用最后一轮配对数据，起止采样均未发现 rustc 进程。按脚本的最近秩法，p50 和 p95 取升序第 15 和第 29 项。 / Alternating background launch and wait, checking two output lines, exit status and truncation. Final pair, with no rustc process observed at either endpoint. Nearest ranks 15 and 29 give p50 and p95.

| 构建 / Build | 预热 / Warmups | 样本 / Samples | p50 ms | p95 ms | Gateway 峰值 RSS / Peak RSS bytes | stderr 非空 / Nonempty stderr |
|---|---:|---:|---:|---:|---:|---:|
| `c1253ed882` | 5 | 30 | 1254.12 | 1344.72 | 200634368 | 30 |
| `30e0bd5d10` | 5 | 30 | 1285.48 | 1464.04 | 201777152 | 30 |

[逐次数据 / Paired samples](2026-12-15-shell-policy-windows.csv) 中新版有 15/30 次更快。两版最大耗时分别为 4668.99 和 5267.35 毫秒。 / The candidate was faster in 15 of 30 pairs. Maxima were 4668.99 ms for the baseline and 5267.35 ms for the candidate.

两版均检出非空标准错误。诊断运行显示 PowerShell 文件系统驱动器初始化失败。新版 p50 和 p95 分别增加 2.50% 和 8.87%。严格配对在首轮预热即报 `first_read_tool`，复现时读游标未推进，重复调用被验证器否决。未放宽错误检查，首批输出、交互响应和取消到回收均无有效配对数据。

Both builds emitted stderr. A diagnostic run showed a PowerShell filesystem drive initialization failure. The p50 and p95 completion times increased by 2.50% and 8.87%. Strict comparison failed in warmup with `first_read_tool`. A reproduction showed an unchanged cursor and a repeated read veto. Strict checks remain enabled. No matched timing is available for first output, interactive replies or cancellation.

`git diff --numstat c1253ed882 30e0bd5d10 -- src crates desktop interfaces` 覆盖 90 个文件，增加 6773 行、删除 657 行，含测试和夹具。没有达到 100 倍提速或代码减半。 / The source diff spans 90 files including tests and fixtures, with 6,773 additions and 657 deletions. Neither the 100× speed goal nor the half-size goal was met.

## 构建与回归 / Builds and regressions

| 检查 / Check | 结果 / Result |
|---|---|
| Windows 开发构建 / Development build | 服务、Sandbox Provider 和 Terminal Provider 均编译成功。Server and both providers built successfully. |
| Core 专项测试 / Focused Core tests | 隔离副本 304 通过、2 忽略。提供 Terminal Provider 后，人工终端隔离单独通过。剩余忽略项是 MCP 性能测量。Isolated copy, 304 passed, 2 ignored. Terminal isolation passed separately with the companion. One unrelated MCP benchmark remained ignored. |
| CI 名单 / CI test names | 15 条完整测试名均匹配通过记录。All 15 required names matched passing test output. |
| Panel | NSH 756 通过，Web 56 通过。756 NSH and 56 Web tests passed. |
| Python 沙箱 / Sandbox QA | 89 通过，5 项依赖其他平台而跳过。89 passed, 5 platform-specific skips. |
| Windows 解释器 / Interpreter | Shell 20 项、Terminal Provider 115 项通过。三条启动路径均保留后续输入、Unicode 和退出码 23。20 Shell and 115 terminal provider tests passed. Three launch paths preserved subsequent input, Unicode and exit code 23. |
| 原生授权 / Native consent | 共享层 48 通过，签名归档测试忽略。Windows 工厂测试 1 通过。48 shared tests passed, signed archive test ignored. One Windows factory test passed. |

完整 Core 单元测试在 LLVM 生成代码时耗尽内存。使用 Cargo 的测试编译参数对未删减源码执行 `rustc --emit=metadata` 通过，耗时 1658.6 秒。该检查不运行测试。专项测试沿用 Cargo 记录的依赖与编译环境，仅在隔离副本停用范围外的测试函数并调整代码生成单元。正式源码和 CI 没有排除这些测试。各行覆盖范围重叠，不能相加。

The full Core unit test build exhausted memory during LLVM code generation. A metadata-only rustc check using Cargo’s test compiler arguments passed on the unfiltered source in 1658.6 seconds without executing tests. The focused build reused Cargo dependencies and compiler settings, disabled unrelated test functions in an isolated copy and adjusted code generation units. Production sources and CI retain all tests. Counts overlap across rows.

## 复测 / Reproduction

使用已按各自清单安装的服务和沙箱程序。输出路径必须为空。 / Use separate installed servers with matching sandbox manifests and fresh output paths.

```powershell
python qa/sandbox/shell_interaction.py policy --binary $candidate --gateway-only --out $web
python qa/sandbox/shell_interaction.py policy --binary $candidate --out $dual
python qa/sandbox/shell_interaction.py compare --base $base --candidate $candidate --out $strict --warmups 5 --count 30
python qa/sandbox/windows_shell_wait.py --base $base --candidate $candidate --out $waitJson
```

## 可用范围 / Availability

`shared/client/src/local_ipc.rs` 的 `AVAILABLE` 在初测构建中仅在 Unix 为真。该版 Windows 双通道预检返回 `desktop_ipc_unavailable`。受控 Git 终端需要通过 Unix 调试构建的能力检查。没有签名发行归档、已绑定的本机授权服务或真实用户同意记录。真实的安装、凭据用途确认及 GitHub 登录均未验证。

The initial build enabled desktop transport on Unix only. That Windows build reported `desktop_ipc_unavailable`. The controlled Git terminal requires a qualifying Unix debug build. No signed release archive, bound native authorization service or live user consent was available. Installation, credential consent and GitHub sign-in remain unverified.
