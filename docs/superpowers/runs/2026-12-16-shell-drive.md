# Windows PowerShell 临时盘与流式读取 / Windows PowerShell temp drive and streaming

在 Windows-test 的普通交互会话中复现了包临时目录缺失。修复前，受限 PowerShell 报告 \Packages\…\AC\Temp 不存在。换用操作员的真实本地应用目录时，探针报告 FullLanguage，因此弃用该方案。启动器改为在独立目录中提供包临时盘，父进程持有外层目录，以便工作进程被取消后清理。未过滤标准错误。此测试机没有映射网络盘，不能据此判断另一台机器的网络盘枚举错误已解决。

In a limited interactive Windows-test session the package temp directory was missing. Pointing LOCALAPPDATA at the operator's actual profile produced FullLanguage, so we discarded that approach. The launcher prepares a private package temp root. The parent owns its enclosing directory across cancellation. The runner retains stderr checks. This host had no mapped network drive and does not cover network drive enumeration failures on other hosts.

## 测量 / Measurements

[原始回执 / Raw receipt](2026-12-16-shell-drive.json) 包含 105 次执行。每项先预热 5 次，再统计 30 次。全部成功，按最近秩复算分位数与回执一致。测试结束后未发现本次计划任务和服务进程残留。 / All 105 executions passed. Each workload has five warmups and 30 measured trials. Recomputed nearest-rank percentiles matched. No scheduled tasks or server processes from the runs remained.

| 指标 / Metric | p50 ms | p95 ms |
|---|---:|---:|
| 短命令首输出 / Short first output | 5150.03 | 5562.60 |
| 短命令完成 / Short completion | 9916.28 | 10741.89 |
| 分段首输出 / Staged first output | 5245.46 | 5818.21 |
| 分段完成 / Staged completion | 11456.81 | 12131.96 |
| 取消至回收 / Cancel to cleanup | 225.74 | 355.70 |

服务端沿用 157c50cff7，Provider 对应 66799cf95d，测量脚本对应 453e16ec12。后续终端字段和绑定检查不在本次构建内。旧安装在同机未通过首读，没有可比较的严格基线。短命令完成时间包含启动、首读、第二个命令释放标记和等待退出。 / This run used server 157c50cff7, provider 66799cf95d and runner 453e16ec12. It predates subsequent terminal field and binding changes. The previous installation failed initial reads on this host, so no strict speedup can be calculated. Short completion includes launch, first read, a second command to release the marker and waiting for exit.

## 复跑 / Reproduction

在装有 PowerShell 7 的 Windows 主机上使用与服务匹配的已安装 Provider。输出目录须为新目录。 / Use a Windows host with PowerShell 7, a matching installed provider and a fresh evidence directory.

```powershell
cargo test --locked -p aleph-sandbox-provider --test windows_input
python qa/sandbox/shell_interaction.py baseline --binary $server --out $out --streaming --read-ms 3500 --warmups 5 --count 30
```

[进程测试 / Process tests](../../../crates/aleph-sandbox-provider/tests/windows_input.rs) 验证 ConstrainedLanguage、临时盘存在及正常退出后目录清理。流式测量使用合成数据和隔离配置。3500 ms 是首段每次读取的最长等待时间。 / The process test checks ConstrainedLanguage, visibility and cleanup after normal exit. Streaming uses synthetic data and isolated settings. Each initial read can wait up to 3500 ms.
