# Windows Desktop IPC 双账户验收 / Two-account verification

Windows-test 上两个非提权进程分别核验当前 SID。已登录的 zou 在会话 1 启动真实 Core 和 NSH。临时本地普通账户只参与管道测试。两端对照均成功后才采信拒绝结果。

Two limited processes checked their own SIDs on Windows-test. The interactive owner launched Core and NSH in session 1. A temporary local standard account exercised the pipes. Both control directions had to succeed.

| 观察 / Observation | 结果 / Result |
|---|---|
| Distinct SIDs / 不同账户 | true |
| Owner NSH health before and after / 前后健康查询 | 2 healthy |
| Control directions / 双向对照 | 2 passed |
| Guest opening Core / 访问受保护管道 | Win32 5, 5, 5 |
| NSH to guest / 反向身份拒绝 | system.hello refused, exit 1, 0 application bytes |
| Core shutdown / 正常退出 | exit 0 |
| Remaining test accounts, tasks, servers / 复查剩余账户、任务、服务 | 0, 0, 0 |

## 复跑 / Reproduction

在隔离 Windows 测试机上，经授权后用 Windows PowerShell 5.1 管理会话执行[夹具](../../../qa/windows_ipc_accounts.ps1)。仅在当前账户有一个交互会话时运行。传入受信安装的绝对路径和预先独立核对的摘要。脚本创建限时普通账户和当前用户的低权限计划任务，结束时删除二者。保留测试目录中的结果和错误流。不要在生产设备运行。

Use an authorized elevated Windows PowerShell 5.1 session on an isolated test machine with exactly one interactive session for the owner. Supply absolute executable paths and independently verified SHA-256 values. The harness creates a temporary standard account and a limited owner task, removes both on exit and retains evidence in the test directory. Keep this off production systems.

```powershell
.\qa\windows_ipc_accounts.ps1 -Server $server -HostExe $hostExe -ServerHash $serverHash -HostHash $hostHash
```

实测使用调试开关移除前的 MSVC 二进制。Core 取自 157c50cff7，NSH 取自 ada42de799。以下摘要对应实测文件。两个版本之间的管道认证源码相同。未对签名安装包执行这轮测试。

The two-account run used MSVC development binaries built with the previous QA feature. Core was built from 157c50cff7 and NSH from ada42de799. Their transport authentication sources matched. This run did not exercise a signed package.

| Binary | SHA-256 |
|---|---|
| aleph-server.exe | 0c5d4ded2eae9e9a5ac8aa3a4254d8c7b441acfb807a8b31db14bb6f3608f5d4 |
| aleph-nsh-shell.exe | fee05a77e474b05184ae873d4a69927dc35ba626c3d83553f26519ab9b186e3f |

PowerShell 5.1 初始化重定向输入时可能先写 UTF-8 标记。独立子进程首字节对照为 EF 和 0A。夹具使用无标记 UTF-8，按 Core 约定发送单字节换行。首次测试中曾遇到任务未启动和关闭超时，均未计入成功。

Windows PowerShell 5.1 can prepend a UTF-8 preamble to redirected stdin. The first-byte probe observed EF with the preamble and 0A without it. The harness uses BOM-free UTF-8 for Core's single newline. Earlier unstarted tasks and shutdown timeouts were excluded from success.

## 标准构建 / Standard builds

去除调试开关前，默认构建的新回归测试失败。去除后，Windows 上 `cargo test --locked -p aleph-client --lib local_ipc` 与加 `--release` 的版本分别 13 项通过。优化构建设置 CARGO_PROFILE_RELEASE_LTO=false。两组均未传入 QA 特性。CI 已校验 YAML 和 Bash 语法，未在远端执行。

The new standard-build regression failed before removing the debug gate. Both the default and release client IPC suites passed 13 tests without QA features. The optimized test disabled link-time optimization. Local YAML and Bash syntax checks passed. Remote CI was not run.

## 其他验收 / Other gates

分别运行三个 Windows 严格流式负载时，基线三次均为 first_read_tool，候选三次均为 first_read_stderr。没有可用的成功延迟样本。9b5d536571 新增受保护安装的签名发行物读取，授权测试 50 通过、1 忽略。签名成功路径仍未实测。

Independent Windows strict streaming probes returned first_read_tool on all three baseline workloads and first_read_stderr on all three candidate workloads. No successful latency sample was available. Commit 9b5d536571 added protected Windows release evidence loading. Shell authorization tests had 50 passes and one ignored test. A successful signed launch remains unverified.
