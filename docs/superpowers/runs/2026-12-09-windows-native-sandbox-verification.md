# Windows Sandbox 原生验收 / Windows Sandbox native acceptance

## 运行身份 / Run identity

在 `Windows-test` 的 `WINDOWS11-VIRT` 上以 Windows 11 build 28000、x64 MSVC、活动控制台 Session 1 的 Limited 账户运行。远端夹具根为 `C:/Users/zou/azw-a746-f1c486c5`。源码、构建目标、配置、用户目录、WebView2 数据、输出和回环监听均为本次夹具实例分配。远端从传输的 Git 对象恢复源码，两端回读三个提交、两条 gitlink 和五个传输文件的 SHA-256。/ The fixture ran on Windows 11 build 28000 under x64 MSVC in the Limited account on active console Session 1. Source, build output, configuration, home, WebView2 data, logs and loopback listeners were allocated for this fixture. The Windows checkout was restored from transferred Git objects. Both ends read back the three commits, two gitlinks and five transfer hashes.

| 对象 / Object | Git SHA | Pack SHA-256 |
|---|---|---|
| Aleph | `a746e3dd33ef971792f4a1fa71137af0f5a1a931` | `c14c18d1ea44f6679ca015fb9400fe62019d42ddf9390dfd194e1f9c52659a77` |
| `plugins` | `b35ad47fe8eec3196b2dee70e51eadeacf3a620c` | `e36b783fbb0416a929e46fff45d5be4dc0529f5736acfd50ccd787441324244c` |
| `skills` | `6c90f1b707378788e62db94ee00732f7b7feaa37` | `70277d51dff21a2ef9c798b1abc3364b00ffbab16a4167bb99d2e5965f153f4d` |

`nsh-web-panel.tar.gz` 两端的 SHA-256 为 `851be53ef71be22e8174113f30aae047c7ec1bf2ff1ed4394f795f5e208fce0e`。两条 gitlink 均与独立检出的子仓库 HEAD 一致。/ Both ends recorded the stated SHA-256 for `nsh-web-panel.tar.gz`. Each gitlink matched the HEAD of its separately restored submodule.

首次严格 SSH 校验缺少匹配的本机 pin。获授权更新后，首次信任 Windows 主机提供的 ED25519 指纹 `SHA256:OVYNmSFVzBC8fiY0xKU8Lb7IRX3vyGc6qpaN+j2p/AQ`，后续连接固定该密钥，启用 `StrictHostKeyChecking=yes` 和 `IdentitiesOnly=yes`。旧指纹未能独立对照。既有私钥权限从 `0644` 改为 `0600`。已完成测试的 Cargo 缓存清理后回到约 30.4 GiB 可用空间，保留旧验收记录与工具链。/ The first strict SSH attempt had no matching local pin. The authorized refresh pinned the ED25519 key advertised by the host and all later connections used strict host verification and the existing identity. The previous fingerprint was unavailable for independent comparison. The existing private key's permissions were corrected from `0644` to `0600`. Reclaiming Cargo caches from completed runs restored about 30.4 GiB free, with previous receipts and toolchains retained.

## Windows Provider 原生测试 / Native Windows Provider tests

`cargo test --locked --release -p aleph-sandbox-provider -p aleph-sandbox-provider-ipc -- --test-threads=1` 在 Windows 退出 `0`。104 个 Provider 单测、10 个 Provider 进程测试、40 个 IPC 单测、5 个 IPC 文档测试，共 159 项通过，另有 5 项标记忽略。进程用例包含扣留输出信用时取消回收、stdout 与 stderr 分离并各自 EOF。/ The Windows test process exited `0`. All 104 Provider unit tests, 10 Provider process tests, 40 IPC unit tests and 5 IPC doctests passed. Five tests were ignored. The process suite exercised cancellation and reap with output credit withheld and separate stdout and stderr through both EOFs.

## 目标令牌诊断 / Target token diagnostics

探针在目标进程内调用 Win32 token API，读取其 PID、Session、AppContainer 位、受限 SID 数、完整性级别和 Job 成员身份。宿主对照会话为 Session 1，Medium IL `8192`，无 AppContainer 或受限 SID。宿主自身已在 Task Scheduler Job 内，Provider 的终态 `windows_launcher_job_assigned` 则单独证明了启动器绑定动作。受限分支调用 `CreateRestrictedToken(DISABLE_MAX_PRIVILEGE)`，随后设 Low IL `4096`，未传入 restricting SID 列表。/ The target queried Windows for its own PID, session, AppContainer bit, restricted SID count, integrity and Job membership. The Session 1 host control had Medium IL `8192` and no AppContainer or restricting SIDs. The host control itself was already in a Task Scheduler Job. The Provider terminal reported its separate launcher Job assignment. The restricted branch calls `CreateRestrictedToken(DISABLE_MAX_PRIVILEGE)` and sets Low IL `4096`, with no restricting SID list. [Windows init](../../../crates/aleph-sandbox-provider/src/sandbox/windows_init/imp/mod.rs#L319)

### 独立 Provider 对照 / Standalone Provider controls

这组是正常前台 IPC 入口产生的终态，二进制 SHA-256 为 `2459d7f67a378cee4bd0116bfefc7e5747702fcdd81d14277cde1df72196fe3f`。`0` 和 `64` 是 Provider 传回的退出码。出现 `64` 的用例只启动并回收了可信启动器。目标成功时实际读取 PID，确认已回收。/ These terminal receipts came through normal foreground IPC using the specified Provider hash. `0` and `64` are exit codes returned by the Provider. The strict failures started and reaped the trusted launcher. Successful target rows include observed PIDs and verified reap.

| 策略 / Policy | 目标 token / Target token | IL | 结果 / Result |
|---|---|---:|---|
| 默认（允许网络） / Default (network allowed) | 受限 / Restricted | 4096 | `0`，AppContainer 初始化 `0x800706c6` 后回退 / Fall back after AppContainer setup returned `0x800706c6` |
| 关闭 AppContainer，允许受限令牌 / Disable AppContainer, allow restricted token | 受限 / Restricted | 4096 | `0` |
| 强制受限 / Require restricted token | 受限 / Restricted | 4096 | `0` |
| 两项令牌隔离关闭 / Both token options disabled | 宿主 / Host | 8192 | `0` |
| 强制 AppContainer（允许网络） / Require AppContainer (network allowed) | 无目标 / No target | — | `64`，`0x00000539` |
| 强制 AppContainer（禁止网络） / Require AppContainer (network denied) | 无目标 / No target | — | `64`，`0x000000cb` |
| 强制 AppContainer（禁止网络，私有 profile 环境） / Require AppContainer (network denied, private profile environment) | AppContainer | 4096 | `0`，`TokenIsAppContainer=1` |
| 强制 AppContainer（允许网络，私有 profile 环境） / Require AppContainer (network allowed, private profile environment) | 无目标 / No target | — | `64`，`0x00000539` |
| 关闭并要求 AppContainer / Disable and require AppContainer | 无目标 / No target | — | `unsupported_policy`，无启动器 / no launcher |

`0x000000cb` 对应缺少环境选项。仅向夹具执行计划提供私有 `USERPROFILE`、`LOCALAPPDATA`、`APPDATA`、`TEMP`、`TMP` 和系统 `SystemRoot` 后，禁止网络的 AppContainer 启动成功。允许网络仍返回 `0x00000539`（无效 SID）。对同一 Windows API 的独立查询确认 `internetClient` 和 `privateNetworkClientServer` 各返回包含一条有效 SID 的数组，数组地址和元素地址不同。当前代码把返回的数组地址存入单个 `SID_AND_ATTRIBUTES.Sid`。这已确认是 API 参数形状不符，验收保持了原提交。 / `0x000000cb` reports a missing environment option. Supplying the private environment listed above in the fixture plan let the network-denied AppContainer start. Network-enabled setup still reported `0x00000539` for an invalid SID. On the same Windows host the capability API returned a one-element array for each named capability, with a valid entry at a different address from the array itself. The source puts the returned array address into an individual `SID_AND_ATTRIBUTES.Sid`. The API shape mismatch is confirmed, and the checkout under acceptance kept the pinned source. [AppContainer profile creation](../../../crates/aleph-sandbox-provider/src/sandbox/windows_init/imp/app_container.rs#L80)

## 发布包验收 / Release package acceptance

在 Windows 用标准发行入口生成 `Aleph-26.9.1-windows-x86_64.zip`。Windows 写出五项 SHA-256，本机回读 ZIP 和探针，再从 ZIP 内提取三个运行件计算哈希。四份运行回执分别记录实际使用的制品哈希。/ The standard Windows release pipeline produced `Aleph-26.9.1-windows-x86_64.zip`. Windows recorded five SHA-256 digests. The local verifier retrieved the archive and probe, then hashed all three executables from the archive. The four runtime receipts identify the binaries they actually used.

| 制品 / Asset | SHA-256 |
|---|---|
| `Aleph-26.9.1-windows-x86_64.zip` | `b18d057bb70a197d123d1e5140de40f383622309fb08e85f97b9dda16b143ccc` |
| `aleph-server.exe` | `4360b521cc36469a76266928ff538438ffa9a0b52787ef2c375084f0691b5a75` |
| `aleph-sandbox-provider.exe` | `5bc0360999430fbff66c0801d3fa26cf924827273232764e1d54794a160d1286` |
| `Aleph.exe` | `b2d9b3b014185fd908af82600b3b677702a020fd45afb08452d719aae0d04dc8` |
| `token-probe.exe` | `5a0458d123e26f7b6333c62e26fec9621e8dc75ec64287772224dde4c3670a52` |

### 发布包目标令牌 / Release target tokens

通过包内 Core 与 Provider 读取九个用例的目标令牌。成功启动的六个目标均确认回收。/ Nine cases exercised the packaged Core and Provider. All six targets that started were confirmed reaped.

| 策略 / Policy | 次数 / Cases | 目标令牌 / Target token | IL | 实际退出码 / Exit |
|---|---:|---|---:|---:|
| 默认 / Default | 3 | 受限 / Restricted | 4096 | `0` |
| 关闭 AppContainer，允许受限令牌 / Disable AppContainer, allow restricted token | 1 | 受限 / Restricted | 4096 | `0` |
| 强制受限 / Require restricted token | 1 | 受限 / Restricted | 4096 | `0` |
| 两项令牌隔离关闭 / Both token options disabled | 1 | 宿主 / Host | 8192 | `0` |
| 强制 AppContainer，允许网络 / Require AppContainer, network allowed | 1 | 无目标 / No target | — | `64` |
| 强制 AppContainer，禁止网络 / Require AppContainer, network denied | 1 | 无目标 / No target | — | `64` |
| 关闭并要求 AppContainer / Disable and require AppContainer | 1 | 无目标 / No target | — | `2` |

### Core 与 Gateway / Core and Gateway

包内 Core 的冷态摘要查询和原生命令退出均为 `0`。禁用沙箱时命令退出 `2`。故障夹具强制结束 Core 的退出码为 `1`，强制结束 Provider 时 Core 命令退出 `2`。五个场景均无残留 Provider 进程。/ The packaged Core returned `0` for the cold status query and native command. The disabled command returned `2`. The forced Core stop returned `1`, and the Core command returned `2` when the fixture killed the Provider. No Provider process remained in any of the five cases.

包内 Gateway 从 `Cold`、代 `0` 开始。不兼容候选保留运行中的 Provider，兼容候选完成接替，禁用后 Bash 返回清晰错误，回滚后恢复执行。运行中各检查点的代际序列为 `1 → 1 → 2 → 3`。/ The packaged Gateway started `Cold` at generation `0`. The incompatible candidate left the incumbent serving, the compatible candidate took over, Bash returned a disabled error after the configuration change, and execution recovered after rollback. The serving generations at those checkpoints were `1 → 1 → 2 → 3`.

### 桌面生命周期 / Desktop lifecycle

最终回执 `receipt-9618c59d` 中，Lifecycle、Tokens、Gateway、Desktop 的真实子进程均退出 `0`，用时分别为 `20.885`、`31.609`、`17.223`、`7.558` 秒。桌面使用 Session 1 的原生 Aleph 窗口，从 `Authorize this device` 验证一次性票据。夹具关闭两个挡住授权位置的 Windows 安全中心提示后，位置仍由 Windows Terminal 所有，遂通过 UI Automation 调用真实的 Authorize 按钮。Panel 随后显示 `Aleph Hub`、`已连接` 和 `消息`。/ In receipt `receipt-9618c59d`, all four child processes exited `0` after `20.885`, `31.609`, `17.223` and `7.558` seconds respectively. The native Aleph window ran in Session 1 and redeemed a one-time ticket at its authorization wall. After two overlapping Windows Security prompts were dismissed, Windows Terminal still owned the pointer location. The fixture invoked the actual Authorize control through Windows UI Automation. The connected Panel then exposed `Aleph Hub`, `已连接` and `消息`.

托盘探针右击真实 Aleph 通知图标，在属于桌面进程的 Win32 菜单点击 `Quit Aleph`。桌面先退出 `0`，Core 此时仍在监听。控制助手向 Core 的私有控制台发出 Ctrl-C，Core 退出 `0`，回环端口 `50411` 随后关闭。两个进程均走正常退出。/ The probe right-clicked the real Aleph notification icon and selected `Quit Aleph` from the desktop process's Win32 menu. The shell exited `0` while the Core was still listening. The helper sent Ctrl-C to the Core's private console. The Core exited `0` and loopback port `50411` closed. Both processes exited normally.

同一发布包的独立指针探针 `pairing-probe-88df3903` 关闭了 75 个堆叠的 Windows 安全中心对话框，确认按钮中心由 Aleph 的 `NshWindow` 持有后，以鼠标按下和抬起完成授权。此回执验证指针输入，完整退出证据来自上面的发布包生命周期。/ A separate pointer probe on the same release, `pairing-probe-88df3903`, dismissed 75 stacked Windows Security dialogs, verified that Aleph's `NshWindow` owned the button location, and completed authorization with a mouse press and release. The full exit evidence comes from the release lifecycle above.

本机汇总 `windows-final-evidence.json` 由 `summarize-acceptance.py` 从本轮取回的回执生成。四份运行回执的制品哈希均匹配，缺失回执数为 `0`。文档链接检查的自测通过。与 Sandbox Capability 基线相比，全仓失效链接由 `210` 处降为 `209` 处，本轮新增链接均可解析。/ `summarize-acceptance.py` produced `windows-final-evidence.json` from the retrieved receipts. All four runtime receipts matched the asset hashes, with zero missing receipts. The Markdown link check passed its self-test. Relative to the Sandbox Capability baseline, the repository has 209 unresolved links, down from 210, and all links added in the follow-up resolve.

## 重跑与故障恢复 / Reproduction and recovery

本机隔离工作树的 `.superpowers/sdd/2026-12-09-sandbox-windows/` 保存源对象清单、单独的 `known_hosts`、重跑脚本、源码与打包日志及原始回执。运行目录由 `remote-root.txt` 指定。`remote.py` 固定 `Windows-test`、既有认证和本轮主机密钥。/ The worktree's `.superpowers/sdd/2026-12-09-sandbox-windows/` holds the source manifest, dedicated host pin, runners, source and packaging logs, and raw receipts. `remote-root.txt` selects the isolated Windows root. `remote.py` uses only `Windows-test`, its established identity and the pinned key.

```bash
cd .superpowers/sdd/2026-12-09-sandbox-windows
(cd source && sha256sum -c SHA256SUMS)
sha256sum -c web-assets.sha256
sha256sum -c windows-harness.sha256
diff -u windows-harness.sha256 windows-harness-readback.sha256
root=$(<remote-root.txt)
{
    printf '$root="%s"\n' "$root"
    cat check-run-state.ps1
} | python3 remote.py
python3 collect-results.py
python3 summarize-acceptance.py
```

新一轮先生成独有的远端根，从 `source/` 恢复三个 Git 仓库。`restore-source.ps1` 在导入前检查传输哈希，随后核对仓库和 gitlink。`build-web.sh` 生成固定版本的 Web 资产，`start-release.sh` 传输并调度打包，`package-windows.sh` 在 Windows 回读 Web 哈希后使用发行构建入口。`start-task.ps1` 的 `provider`、`token-diagnostic`、`ui-deps`、`release` 和 `qa` 阶段使用交互式 Limited 会话。`submit-qa.py` 等待实际构建退出，再调度 QA 并拉回结果。/ For a new run use a fresh remote root and restore all three repositories from `source/`. `restore-source.ps1` checks transport hashes before Git import and then verifies the checkout and gitlinks. `build-web.sh` builds the pinned Web package, `start-release.sh` transfers it and schedules packaging, and Windows verifies its digest before `package-windows.sh` invokes the standard release builders. The scheduled phases run in the Limited interactive session. `submit-qa.py` checks the real build exit, schedules QA, and collects the receipts.

在同一发布包上重跑 QA 时，先用 `check-run-state.ps1` 确认上次任务已结束，再归档旧的 `qa.exit` 和 `qa.log`，避免轮询读取旧结果。每次运行会创建独立的 `receipt-*` 目录。/ Before rerunning QA on the same archive, use `check-run-state.ps1` to confirm that the prior task has finished and archive the old `qa.exit` and `qa.log` so the monitor reads the new result. Each run creates its own `receipt-*` directory.

```bash
root=$(<remote-root.txt)
{
    printf '$root="%s"\n' "$root"
    cat <<'PS'
$ErrorActionPreference = 'Stop'
$task = 'AzWindowsSandbox-' + [IO.Path]::GetFileName($root) + '-qa'
if ((Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue).State -eq 'Running') {
    throw 'The acceptance task is still running'
}
$stamp = [DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss')
foreach ($name in @('qa.exit', 'qa.log')) {
    $prior = Join-Path $root $name
    if (Test-Path -LiteralPath $prior) {
        Move-Item -LiteralPath $prior -Destination (Join-Path $root "$stamp-$name")
    }
}
PS
} | python3 remote.py && python3 submit-qa.py
python3 summarize-acceptance.py
```

恢复时先看远端对应的 `*.exit` 和 `*.log`。调度的 `provider`、`release` 和 `qa` 退出文件独立于 SSH。PowerShell 针对原生命令的 stderr 使用 `Continue`，再检查实际子进程退出码。锁定依赖的离线解析因缺少 `rquickjs` 失败后，在同一隔离目录保留 `--locked` 重试。暂时的 SSH shell 加载错误通过固定密钥的连接重试恢复。GUI 与 Gateway 的 Python 依赖在同一 Limited 会话安装到夹具目录，避免由 SSH 管理员令牌创建的文件 ACL 干扰。/ To resume, inspect the remote phase's `*.exit` and `*.log`. The worker exit files are independent of SSH. Native command stderr remains enabled while PowerShell checks each child exit explicitly. A locked retry with registry access recovered the offline `rquickjs` miss in the same isolated root. A transient SSH shell load error recovered with pinned retries. The GUI and Gateway Python dependencies are installed under the Limited session into fixture-local directories, avoiding the ACLs produced by the SSH administrator token.

**打包阶段的网络故障与恢复 / Packaging network failure and recovery**：首次 `release` 在全部 Rust 发行二进制编完后，于 `nsh package` 生成的 `nsh-app-aleph-panel-ui-describe` 依赖解析处失败（`unable to update registry crates-io` / `Could not resolve host: index.crates.io`，退出码 `1`）。此时虚拟机已无 DNS，`static.crates.io:443` 也不可达；构建用的 `CARGO_HOME` 已缓存 `nsh-core 0.8.0` 的 crate、源码和索引。该次日志与退出码保留为 `release-attempt1-network.{log,exit}`。在不触碰产品源码的前提下，`build-windows.ps1` 增加 `CARGO_NET_OFFLINE=true`，并先在隔离副本中用 `cargo generate-lockfile --offline` 证明可解析（退出 `0`，锁定 `nsh-core 0.8.0`），再重新调度同一阶段。重跑因首次打包步骤改动了 Panel 路径依赖的 mtime 而重新编译 Core。/ The first `release` compiled every Rust release binary and then failed while resolving `nsh-core` for the `nsh package` describe crate, because the VM no longer had DNS. Its log and exit code are retained as `release-attempt1-network.{log,exit}`. The fixture Cargo cache already held the crate, its source and index. `build-windows.ps1` now sets `CARGO_NET_OFFLINE=true`, proven first in an isolated copy with `cargo generate-lockfile --offline` (exit `0`, `nsh-core 0.8.0`), and the same phase was rescheduled. The rerun recompiles Core because the first packaging attempt changed mtimes of Panel path dependencies.

桌面夹具通过隔离用户目录的 `.aleph/.desktop-shell-target` 指向本轮 Core。菜单探针校验隐藏 NSH 宿主的窗口进程身份，再向该句柄发送托盘上下文回调，使用 Win32 原生菜单选中 `Quit Aleph`。旧包预演的 `desktop-rehearsal-verified/` 单独保存。它验证了菜单探针和定向 Ctrl-C 的有效性，桌面与 Core 退出码均为 `0`。/ The packaged GUI targets the fixture Core through `.aleph/.desktop-shell-target` in its isolated home. The probe checks ownership of the hidden NSH host window, sends that handle the tray context callback and selects `Quit Aleph` from the native Win32 menu. The older-package rehearsal is retained separately under `desktop-rehearsal-verified/`. It verified the menu probe and scoped Ctrl-C delivery, with desktop and Core both exiting `0`.
