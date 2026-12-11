# 插件 Tool PVE 验收回执 / Plugin Tool PVE validation receipt

本次在授权的两台 PVE 测试机上复验 Gateway、出站 MCP Provider 和跨接口回归。原本机实测的 Windows 结果、实现范围和 Windows Core 单测编译崩溃仍以原回执为准。 / This run rechecks the Gateway, outbound MCP Provider and cross-interface regression on the two authorized PVE hosts. The earlier receipt retains the local Windows results, change scope and Windows Core unit-test compiler crash. [本机实测 / Local validation](2026-12-10-plugin-tool-cross-interface.md)

## 源码与运行环境 / Source and runtime identity

| 项目 / Item | 两端回读 / Verified on both hosts |
| --- | --- |
| `main` 提交及 tree / commit and tree | `0ef1f162c9323e6e3a7401858217091f27b43511` · `6ff8a9f089a54bbad57dd934c45dae9b88f02f12` |
| 候选提交及 tree / Candidate commit and tree | `9b8637cbfc0d1a73e0dad79be2fd264dd8a1bf5d` · `226179fde2b00223b434eaec38399c9cbb2fcc6f` |
| `plugins` gitlink 及子仓库 HEAD / gitlink and submodule HEAD | `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` |
| `skills` gitlink 及子仓库 HEAD / gitlink and submodule HEAD | `6c90f1b707378788e62db94ee00732f7b7feaa37` |
| `source-repos.tar.gz` SHA-256 | `38c2f9d90be77adba0ab4823e5d5da0e3280d4c64d61c9a1b2a0313675ebf7f1` |

本机从现有 Git 对象打包，两端以既有主机密钥通过 `Debian-test` 和 `Windows-test` 接收。SSH 和 SCP 均启用 `StrictHostKeyChecking=yes` 与 `IdentitiesOnly=yes`。两端对源码包重新计算 SHA-256，通过 `git fsck --full`，核对提交、tree、gitlink 和干净的 Git 工作树，再确认两提交间 Rust 源码和 Cargo 配置一致。每台主机从固定的 `main` 构建产物，候选夹具使用该机的同一组 Gateway 与 Provider。 / The archive came from local Git objects and reached both aliases using existing host keys with strict host checking and `IdentitiesOnly=yes`. Each host recomputed the archive hash, ran `git fsck --full`, checked the commit, tree, gitlinks and clean checkouts, and verified the Rust and Cargo inputs were identical across revisions. Each host builds from pinned `main` and uses its matching Gateway and Provider for the candidate fixture.

- `Debian-test` 为 Debian 13 x86_64，`zou` UID 1001，Rust 1.99.1 `x86_64-unknown-linux-gnu`，Python `websockets 15.0.1`。先验证 Bubblewrap，再用原生 debug 产物运行 Linux Provider 夹具。独有根目录为 `/home/zou/aleph-plugin-tool-9b8637cbfc-20261210`。旧 S6 整包所用 Ubuntu 24.04 amd64 镜像在主机上回读为 `sha256:562111b88caa79c71391c0c4d3c2114a7d5c35915c20561fd893cb1e07929e6b`。 / Debian 13 x86_64, `zou` UID 1001, Rust 1.99.1 `x86_64-unknown-linux-gnu`, and `websockets 15.0.1`. Bubblewrap passed preflight. The Provider fixture uses native debug artifacts under the job's private root. The recorded Ubuntu digest identifies the image from the earlier S6 package run. [S6 PVE 回执 / S6 PVE receipt](2026-11-30-nsh-s6-pve-source-receipt.md)
- `Windows-test` 通过 Visual Studio 2026 v18.2.0 `Hostx64/x64` 环境构建，Rust 1.99.1 `x86_64-pc-windows-msvc`，Python 3.14 和 `websockets 17.4`。独有根目录为 `C:/Users/zou/AppData/Local/Aleph-plugin-tool-9b8637cbfc-20261210`。兼容夹具经 SSH 运行 Gateway 协议。桌面 UI、IME 和整包替换的证据保留在既有 S6 回执。 / Windows builds in the VS 2026 v18.2.0 `Hostx64/x64` environment with Rust 1.99.1 `x86_64-pc-windows-msvc`, Python 3.14, and `websockets 17.4`. Its isolated compatibility fixture exercises Gateway protocols through SSH. The S6 receipts retain the desktop UI, IME and package replacement evidence. [Windows Remote 回执 / Windows Remote receipt](2026-12-01-nsh-s6-windows-remote-receipt.md) · [整包回执 / Package receipt](2026-12-01-nsh-s6-final-package-receipt.md)

## Debian 运行结果 / Debian runtime results

原版 `main` 和候选的完整 Linux Provider 套件均退出 `0`。候选在原版 Gateway 与 Provider 产物上运行增强夹具。两次完整套件均在确认一个请求已经抵达 stdio 后终止 Provider，实际得到 `outcome unknown`，派发次数保持为 `1`，各自的 Provider、guardian 和 stdio 进程均回收。候选停用插件时回收旧 stdio PID `1543328`，恢复后使用 PID `1543358`，关闭 Gateway 后回收恢复代次的 PID `1543321`、`1543357` 和 `1543358`。Debian 的 Python 夹具自检实际执行 11 项并全部通过。 / Both the original `main` and candidate Linux Provider suites exited `0`. The candidate exercised the new fixture against the original Gateway and Provider artifacts. Each full run killed the Provider after stdio observed a request. Both observed `outcome unknown`, one dispatch and reaping of the Provider, guardian and stdio processes. The candidate retired stdio PID `1543328`, used PID `1543358` on recovery, and reaped the recovered generation's three processes at Gateway shutdown. All 11 Debian Python fixture self-tests passed.

| 候选阶段 / Candidate phase | 模型首份名单 / First model list | MCP `tools/list` | 同一 SSE 会话通知 / Notices in the same session | 累计 stdio 初始化 / Cumulative inits |
| --- | --- | --- | --- | --- |
| 冷态 / Cold | 162，目标缺席 / absent | 首次请求触发下一阶段 / First request triggers discovery | 0 | 0 |
| 发现 / Discovered | 168，目标可见 / present | `agent_list`, `plugin_qa-scope_mock__qa_echo` | 1 | 1 |
| 停用 / Disabled | 162，目标缺席 / absent | `agent_list` | 1 | 1 |
| 冷重挂载 / Cold remount | — | 被动订阅 / Passive subscription | 0 | 1 |
| 恢复 / Restored | 168，目标可见 / present | `agent_list`, `plugin_qa-scope_mock__qa_echo` | 1 | 2 |

原始 SSE trace 有 3 条 `notifications/tools/list_changed`。Harness、MCP、撤回后尝试、恢复后的 stdio marker 分别派发 `1 / 1 / 0 / 1` 次。撤回后旧名称返回 `-32602`。对照本机 Windows 完整模型名单，Linux 在四个已观测阶段均多 `browser_exec`、`browser_open`、`browser_snapshot`，目标 Tool 的可见性一致。 / The SSE trace contains three `notifications/tools/list_changed` frames. The Harness call, MCP call, withdrawn attempt and recovered call have `1 / 1 / 0 / 1` stdio dispatches. The withdrawn name returns `-32602`. In each observed model snapshot, Linux offers three additional browser tools compared to the local Windows snapshot. Target Tool visibility matches.

| Debian 产物 / Artifact | 远端及本机 SHA-256 / Remote and local SHA-256 |
| --- | --- |
| `aleph-server` | `af610482524cf5e30f746c2d40cbf17dd68978d8cfb0ef579650feac6c5358bf` |
| `aleph-mcp-provider` | `ee9338dac512f46eb3c0f50da70829aaa412caf39cab0ef7f22fd63a6276e566` |
| `manifest.json` | `033f0f6cdf7fd5f46bf52c42c18f180201bc99844bedcf8dde9e17a917c8d8fd` |

本机以 `verify-assets.py` 对照远端构建哈希与传回文件。后续 Cargo 集成测试重新链接了共享 `target/debug/aleph-server`，使针对构建目录的复核退出 `1`。改从两次运行各自的 `feature/install` 重新读回 Gateway、Provider 和 manifest，六项均匹配表中哈希。`debian-runtime-asset-recheck.log` 保存独立核对结果。`debian-remote/qa-traces.tar.gz` 保留两份运行的原始 trace。 / The local verifier matches the transferred bytes to the build hashes. Cargo later relinked the shared `target/debug/aleph-server` for the integration test profile, so a recheck of the build directory exited `1`. A recheck of the Gateway, Provider and manifest inside both fixture installs matched all six hashes. The archive retains the raw traces from both runs.

`mcp_scope_isolation` 实际通过 3 项，`plugin_visibility` 实际通过 1 项。命令、结果和退出 `0` 见 `debian-remote/receipts/integration.{command,log,exit}`。 / `mcp_scope_isolation` ran three tests and `plugin_visibility` ran one. All four passed. The integration receipt retains the command, output and exit `0`.

## Debian Core 定向单测 / Debian targeted Core unit tests

| 阶段 / Attempt | 实际结果 / Observed result |
| --- | --- |
| 初次 `cargo test --lib`，12 GiB 临时 swap / First compile with 12 GiB temporary swap | Cargo 退出 `101`，rustc 收到 `SIGKILL`。内核记录 `Out of memory: Killed process 1545817 (rustc)`。 / Cargo exit `101`, rustc `SIGKILL`, and a kernel OOM record. |
| 同命令重试，24 GiB 临时 swap / Same command with 24 GiB temporary swap | 编译及链接成功，libtest 实际启动 4 项。MCP 测试线程栈溢出，进程 `SIGABRT`，Cargo 退出 `101`。 / Compilation and linking succeeded. Libtest started four tests, then hit a stack overflow in the MCP test thread. `SIGABRT`, Cargo exit `101`. |
| 直接复跑同一 libtest 二进制 / Direct rerun of the same libtest binary | `RUST_MIN_STACK=33554432`、`--test-threads=1`，4 项通过、退出 `0`。 / With a 32 MiB minimum thread stack and serial execution, all four passed and exited `0`. |

复跑二进制 `alephcore-2f44bde82dee400b` SHA-256 为 `3b56b884511fd69aae536d01044653808de10733b8a2faf2d62374547d96560f`。首次 OOM 日志、栈溢出和最终通过分别保存在 `unit-oom`、`unit-retry` 与 `unit-direct` 回执。Cargo 包装重试意外触发重新编译，按 PID、UID 和工作目录确认后终止了仅属于本轮的编译进程，再直接执行已链接的同一二进制。两份本轮专用 swap 均停用且文件已删除，独立检查 `/sbin/swapon --show` 为空，Debian 剩余 34 GiB。 / The named binary and SHA-256 identify the executable used in both libtest runs. The OOM, stack overflow and successful execution have separate receipts. A Cargo wrapper retry began an unnecessary rebuild. Its job-owned processes were identified and stopped before direct execution of the linked binary. Both temporary swap files were disabled and removed. An independent check found no active swap and 34 GiB free.

| 证据层 / Evidence layer | 实际断言 / Observed assertion |
| --- | --- |
| 旧目录名 / Stale catalog name | 同一真实 MCP 会话在停用后拒绝旧名称，返回 `-32602`，对应 marker 的 stdio 派发为零。 / The same real MCP session rejects the withdrawn name with `-32602` and zero stdio dispatches. |
| 已捕获租约和代次 / Captured lease and generation | Core 的 `stage_g_production_host_replacement_fences_stale_facade_and_drops_exact_owner` 拒绝旧 publication、generation 及绑定，并验证旧实例随所有权释放。MCP face 定向单测对应旧 Capability 事实副作用为零，健康来源为一。 / Core rejects stale publication, generation and binding and verifies disposal when ownership is released. The targeted MCP face test observes zero effects from stale Capability facts and one effect after recovery. |
| 已派发请求 / Already-dispatched request | 两次 Linux 完整套件在 stdio 收到请求后杀掉 Provider，返回 `outcome unknown`，派发保持一次并回收进程。 / Both Linux full suites kill the Provider after stdio receives the call, return `outcome unknown`, retain one dispatch and reap the process tree. |

## Windows 运行结果 / Windows runtime results

MSVC 构建、Provider 安装和跨接口夹具均实际退出 `0`。首份模型名单为 `159 / 165 / 159 / — / 165`，目标的可见性、同一授权会话的 MCP 名单，以及 SSE `0 / 1 / 1 / 0 / 1` 与 Debian 表中各阶段一致。原始 SSE trace 共 3 帧。四个 marker 分别派发 `1 / 1 / 0 / 1` 次，旧名称请求返回 `-32602`。stdio 的两个实例 PID 为 `2196` 和 `1424`。回执为 `windows-remote/receipts/cross_interface.{command,log,exit}` 和 `windows-remote/qa-traces/`。 / The MSVC build, Provider staging and cross-interface fixture each exited `0`. The first model lists contain `159 / 165 / 159 / — / 165` tools. Target visibility, authorized MCP lists and SSE `0 / 1 / 1 / 0 / 1` match the Debian phases. The raw SSE capture has three frames. Marker dispatches are `1 / 1 / 0 / 1`, and the old name returns `-32602`. The two stdio instance PIDs are `2196` and `1424`.

| Windows 产物 / Artifact | 远端及本机 SHA-256 / Remote and local SHA-256 |
| --- | --- |
| `aleph-server.exe` | `e5f0c90b829b7f84ab0b194d174bca9c453355e5e27abb02a6fc5935cf8ee1fa` |
| `aleph-mcp-provider.exe` | `3dd2dcef0a85f0b40c79636808701d825b97600ee089e42c154fc538898df1ff` |
| `manifest.json` | `0b030818a2b79c36ccc4ac4b7133ee5812b651c34d9c36220d77a8113c8e3a51` |

Windows 运行目录的文件与 MSVC 构建产物匹配，夹具运行后的三项哈希再次匹配。本机回读核验见 `pve-assets-verified.log`，远端完整路径见 `windows-remote/receipts/assets-post.log`。 / The private Windows runtime files match the MSVC artifacts. The three checksums still match after execution and after transfer. The Windows post-run receipt keeps the full paths.

## 复跑与证据 / Replay and evidence

本机原始证据根目录为 `.superpowers/plugin-tool-cross-interface/pve-9b8637cbfc/`。`prepare-source.sh` 从固定提交与 Git 对象生成传输包，`debian-run.sh`、`windows-run.ps1` 与 `windows-launch.ps1` 记录真实子进程的命令、日志和退出码，`collect-pve.sh` 回收日志和产物。SSH 启动与传输同样记录日志，但以下验证以运行器保存的 `.exit` 为准。 / The local evidence directory contains the source preparation, host runners, Windows launcher and collection scripts. The host runners preserve real child commands, logs and exit codes. Transport and launch logs record SSH separately from the child results.

按上述固定源码重建后，两端均执行 `cargo build --locked -p alephcore -p aleph-mcp-provider --bin aleph-server --bin aleph-mcp-provider` 和 `bash scripts/stage_development_provider.sh debug mcp`。各自设 `CARGO_TARGET_DIR` 到隔离根目录的 `target`，`CARGO_BUILD_JOBS=1`、`CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0` 和 `CARGO_PROFILE_TEST_DEBUG=0`。运行时指定 Gateway 和带相邻 `manifest.json` 的 Provider 路径。 / Rebuild the pinned source using these commands and a private target directory, one build job, no incremental cache, and debug information disabled. Each runner receives the Gateway path and the staged Provider with its adjacent manifest.

Debian 依次在 `main` 和 `candidate` 工作树运行，用不同的 `--work-dir` 保存数据。Windows 在 x64 开发环境构建后复制至私有 `runtime`，设置 Gateway 副本所有者为当前 `zou` SID，给目录和叶文件登记显式 ACL，再以系统 Python 运行兼容夹具。 / Debian runs the original and candidate worktrees in order with distinct work directories. Windows copies its x64 build into a private runtime directory, gives the operator ownership of the Gateway copy, applies explicit directory and file ACLs, and runs the compatibility driver with system Python.

```bash
bash qa/mcp_provider/run.sh --gateway "$gateway" --provider "$provider" --work-dir "$work_dir" --keep
python3 -B -m unittest discover -s qa/mcp_provider -v
cargo test --locked -p alephcore --test mcp_scope_isolation --test plugin_visibility
cargo test --locked -p alephcore --lib -- stage_g_ real_call_tool_denies_stale_capability_facts_without_effect_and_allows_healthy_source
RUST_MIN_STACK=33554432 "$unit_binary" stage_g_ real_call_tool_denies_stale_capability_facts_without_effect_and_allows_healthy_source --test-threads=1
```

```powershell
python -B qa/mcp_provider/drive_windows.py --gateway $gateway --provider $provider --work-dir $workDir
```

Windows 首次脱离 SSH 的启动未留下子进程退出码。前台重试发现 PowerShell 将 `Select-String` 的 `host:` 识别为路径，改用显式 `-LiteralPath` 和 `-Pattern`。下一次编译已生成两个目标，但 Windows PowerShell 5.1 把 Cargo 的 stderr 进度包装成 `NativeCommandError` 并终止记录脚本。修复仅在调用原生子进程时将 `$ErrorActionPreference` 设为 `Continue`，立即记录 `$LASTEXITCODE` 并恢复原设置。 / The first detached Windows launch left no child exit record. A foreground retry exposed positional `Select-String` parsing of `host:` as a path. Explicit `-LiteralPath` and `-Pattern` fixed it. The next compile linked both targets, but Windows PowerShell 5.1 wrapped Cargo's stderr progress in `NativeCommandError` and stopped the capture script. The corrected wrapper sets `Continue` during the native invocation, records `$LASTEXITCODE` immediately, and restores the previous preference.

MSVC 构建确认退出 `0` 后，按阶段恢复。SSH 环境缺少 Node 导致 staging 退出 `127`，本机传入 Node `v26.13.1` x64，仅加入本任务 PATH，远端回读 SHA-256 `f5109dc868ec38703ad8f305e0aceece717cb60d4889873f434017af4e96cccb`。禁用 ACL 继承时叶文件成为空 DACL，显式登记三个可信主体后恢复文件读取。最后 `mcp_config.provider_status` 定位到 Gateway 副本由 Administrators 所有，Core 因此按共享安装判定，拒绝有当前用户写权限的目录。把私有运行副本的所有者设置为当前 `zou`，通过原有 Core 安装信任检查。失败及恢复的原始日志见 `windows-foreground-{2,3,4,5,6,7}.log` 和 `windows-diagnose{,-runtime}.log`。 / After confirming the MSVC build exited `0`, the runner resumed individual stages. Staging initially exited `127` because Node was absent from the SSH environment. Local x64 Node `v26.13.1` was transferred, hash-checked and added to this job's PATH. Explicit file ACEs repaired empty leaf DACLs after inheritance was disabled. Provider status then identified the Administrators-owned Gateway copy as a shared install, where the operator's write ACE failed the Core check. Setting the copy's owner to `zou` made it an operator install and passed the existing trust policy. The foreground and diagnostic logs retain each failure and recovery.
