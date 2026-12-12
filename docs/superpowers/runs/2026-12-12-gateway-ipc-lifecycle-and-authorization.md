# Gateway 独立监听与授权回放 / Gateway listener isolation and authorization replay

## 基线与网络阶段 / Baseline and network stage

在 `main` 从 `5e96b696de` 开始。`d96db46de0d3e732ccf467dcc16bbf1e69227208` 是基线祖先。独立网络监听阶段为 `9ce2d69312`。数据、命令输出和进程退出记录位于本机 `target/gateway-live-evidence/`。前轮发行夹具实际位于 `.worktrees/gateway-network-capability-artifacts/target/gateway-network-evidence/pve-d96db46de0/REPLAY.md`。

Work began on `main` at `5e96b696de`, which includes `d96db46de0d3e732ccf467dcc16bbf1e69227208`. The isolated network listener stage is `9ce2d69312`. Local data, command outputs and process exits are under `target/gateway-live-evidence/`. The prior release replay is available at the retained path above.

| 项目 / Check | 基线 / Baseline | 独立监听阶段 / Listener stage |
| --- | --- | --- |
| 双入口启动遇端口冲突 / Dual startup with an occupied port | 0/20 IPC 就绪 / IPC-ready | 20/20 IPC 就绪，同连接可重试 / IPC-ready, same connection can retry |
| 远端停用回执和 WS 关闭 / Remote disable receipt and WS close | 整进程退出 39.014 ms，客户端在 10 s 内未观察到关闭帧 / Process exited in 39.014 ms, no close frame observed within 10 s | 25.549 ms 收到 RPC 回执，25.746 ms 内两个 WS 收到 1001 / RPC receipt at 25.549 ms, both WS close code 1001 by 25.746 ms |
| HTTP 已准入请求 / Admitted HTTP request | 无同进程停网样本 / No same-process disable sample | 流式请求返回 200；另一轮强制期限与同端口重绑合计 3040.329 ms / Streaming request returned 200; another cycle forced the drain deadline and rebound the same port in 3040.329 ms |
| Core 与应用状态 / Core and application state | 持久配置需要重启 / New configuration applied on restart | Core PID 与已建立的 IPC 稳定，聊天、Cron 和签名 Webhook 继续 / Stable Core PID and established IPC, with continued chat, Cron and signed Webhook |
| mDNS | — | 两个接口收到 Add 和 Rmv，SRV 指向实际绑定端口 / Add and Rmv on two interfaces, with the SRV record pointing to the bound port |

证据见 `main-baseline/report.json`、`candidate-bounds/report.json` 和 `mdns-{before,enabled,disabled}.log`。基线关闭观察和远端停用回执从不同事件计时。首次 Core 切换夹具在端口冲突后保住 IPC，但原值重试被配置补丁提前返回。修复后，以已校验 revision 重试会交给 listener owner，真实进程重绑通过。

See `main-baseline/report.json`, `candidate-bounds/report.json` and `mdns-{before,enabled,disabled}.log`. The baseline shutdown observation and the remote disable receipt start from different events. The first live-switch fixture preserved IPC after a bind conflict but the config patch returned early on a same-value retry. The fixed path forwards a retry with a verified revision to the listener owner, and the real process rebound successfully.

## 匹配条件的 IPC 性能 / Matched IPC performance

每组 20 次启动，共 160 次。IPC 就绪的 140 次启动各运行 25 次 `health`，共 3500 次。各列为毫秒 P50 / P95。`benchmark/report.json` 保留原始样本、端点发现模式和两个二进制 SHA-256。

The benchmark launched 20 processes per cell, 160 in total. Each of the 140 IPC-ready launches ran 25 `health` calls, for 3500 calls. Each latency column reports p50 / p95 in milliseconds. `benchmark/report.json` retains the samples, discovery modes and both executable SHA-256 digests.

| 二进制 / Binary | 模式 / Mode | 端口 / Port | IPC 就绪 / Ready | Socket | Hello | Health RPC |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| 基线 / Baseline | IPC only | 空闲 / Free | 20/20 | 221.527 / 237.628 | 222.108 / 238.132 | 0.126 / 0.313 |
| 独立监听 / Listener stage | IPC only | 空闲 / Free | 20/20 | 219.480 / 235.828 | 220.088 / 236.371 | 0.129 / 0.343 |
| 基线 / Baseline | IPC only | 已占用 / Occupied | 20/20 | 221.557 / 239.237 | 222.206 / 239.775 | 0.120 / 0.329 |
| 独立监听 / Listener stage | IPC only | 已占用 / Occupied | 20/20 | 217.759 / 229.917 | 218.466 / 230.536 | 0.125 / 0.306 |
| 基线 / Baseline | Dual | 空闲 / Free | 20/20 | 224.765 / 256.432 | 225.515 / 257.082 | 0.120 / 0.267 |
| 独立监听 / Listener stage | Dual | 空闲 / Free | 20/20 | 228.550 / 262.769 | 235.190 / 273.468 | 0.124 / 0.462 |
| 基线 / Baseline | Dual | 已占用 / Occupied | 0/20 | — | — | — |
| 独立监听 / Listener stage | Dual | 已占用 / Occupied | 20/20 | 231.474 / 238.343 | 238.430 / 245.789 | 0.164 / 0.389 |

代表性收益是双入口端口冲突时的 IPC 确定性。空闲双入口启动的 Hello P95 从 257.082 ms 增至 273.468 ms，Health P95 从 0.267 ms 增至 0.462 ms。`git diff --numstat --no-renames 5e96b696de..cb8fd8e42e` 覆盖生产提交的全部变更，含夹具、测试和文档，共 50 个文件，新增 2,389 行、删除 1,221 行，净增 1,168 行。这轮测量未达到 100 倍性能或代码减半的目标。

IPC availability under dual-start port contention improved. Free-port dual-start p95 increased from 257.082 ms to 273.468 ms for hello and from 0.267 ms to 0.462 ms for health. `git diff --numstat --no-renames 5e96b696de..cb8fd8e42e` counts 2,389 added lines and 1,221 removed lines across 50 files, including fixtures, tests and documentation. The net increase was 1,168 lines. The measurements fall short of the 100× performance and 50% code reduction targets.

授权阶段用最终 Core 与同一个起点二进制再跑 160 次启动和 3,500 次健康 RPC，退出 `0`。空闲端口的延迟接近，双入口发生端口冲突时 IPC 的变化稳定复现。两轮之间的基线延迟也有波动。原始数据为 `benchmark-authority/report.json`，以下延迟为毫秒 P95。

The final Core was paired with the same starting executable for another 160 launches and 3,500 health RPCs. The replay exited `0`. Free-port latencies were close, and the IPC availability gain under dual-listener port contention reproduced. Baseline latencies also varied between runs. Raw results are in `benchmark-authority/report.json`. Latencies below are p95 in milliseconds.

| 模式 / Mode | 端口 / Port | IPC 就绪 / Ready | 首次 Hello / First hello | Health RPC |
| --- | --- | ---: | ---: | ---: |
| IPC only | 空闲 / Free | 20/20 → 20/20 | 226.419 → 226.727 | 0.283 → 0.312 |
| IPC only | 已占用 / Occupied | 20/20 → 20/20 | 222.749 → 223.340 | 0.303 → 0.299 |
| Dual | 空闲 / Free | 20/20 → 20/20 | 229.602 → 226.310 | 0.304 → 0.297 |
| Dual | 已占用 / Occupied | 0/20 → 20/20 | — → 228.734 | — → 0.345 |

| `git diff --numstat` 范围 / Scope | 监听阶段增删行 / Listener additions and deletions | 授权阶段增删行 / Authorization additions and deletions |
| --- | ---: | ---: |
| Rust `src/`，含模块内测试 / Including in-module tests | +737 / −254 | +1081 / −945 |
| Panel `interfaces/` | +12 / −4 | 0 / 0 |
| 回放 `qa/` / Replay | +307 / −2 | +220 / 0 |
| 参考文档 `docs/` / Reference documentation | 0 / 0 | +38 / −22 |

```bash
export RUST_MIN_STACK=268435456
evidence=target/gateway-live-evidence
cargo build --locked --offline -p alephcore --bin aleph-server
python3 qa/standalone_desktop_ipc.py \
  --baseline "$evidence/aleph-server-baseline" \
  --candidate "$evidence/aleph-server-candidate" \
  --matched-modes --samples 20 --rpc-samples 25 --evidence "$evidence/benchmark-replay"
python3 qa/standalone_desktop_ipc.py \
  --baseline "$evidence/aleph-server-baseline" \
  --candidate "$evidence/aleph-server-gateway-authority" \
  --matched-modes --samples 20 --rpc-samples 25 --evidence "$evidence/benchmark-authority-replay"
python3 qa/gateway_network_live.py --server target/debug/aleph-server \
  --companion target/debug/aleph-webhook-provider --evidence "$evidence/live-replay"
python3 qa/gateway_authorization.py --server target/debug/aleph-server --evidence "$evidence/auth-replay"
python3 qa/gateway_network_mdns.py target/debug/aleph-server "$evidence/mdns-replay"
python3 qa/gateway_network_bind.py target/debug/aleph-server "$evidence/tls-bind-replay"
```

网络阶段基线 `aleph-server-baseline` SHA-256 为 `83260c3e9feabd0ee63627db468604f489a7e6708cf34ea7797c7b4469a9ee65`。网络阶段候选 `aleph-server-candidate` SHA-256 为 `2f9f6c82921666d2849ae926ad06078964c13d814ae2d84175cc2575fb790c68`。两个构建、网络回放和匹配基准均退出 `0`。

The listener-stage baseline and candidate executable digests are listed above. Both builds, the network replay and the matched benchmark exited `0`.

## 最终 Core 门禁 / Final Core gate

授权阶段为 `cb8fd8e42ed5c2bf808754b0461a4e76cf6baecb`。本机调试版 Core SHA-256 为 `b0a4008fd50455813bc077500820fc20fdbd7069fa46e416deb843b55cf9b062`。实际进程的监听、凭据、mDNS 与 WSS CLI 四条回放退出 `0`，随后才向两个 PVE 测试机发送该提交的源码。

The authorization stage is `cb8fd8e42ed5c2bf808754b0461a4e76cf6baecb`. The local debug Core SHA-256 is `b0a4008fd50455813bc077500820fc20fdbd7069fa46e416deb843b55cf9b062`. The live listener, credentials, mDNS and WSS CLI replays each exited `0` before the pinned source was transferred to the two PVE test hosts.

| 回放 / Replay | 观察 / Observation | 本机证据 / Local evidence |
| --- | --- | --- |
| Core 生命周期 / Core lifecycle | 冲突与切换两次进程均正常退出。远端停用回执在 22.436 ms 到达，两个 WS 在 22.699 ms 内收到 1001，已准入的 HTTP 返回 200。 / Both the conflict and cycle processes exited normally. The remote disable receipt arrived at 22.436 ms, both WebSockets received 1001 by 22.699 ms, and admitted HTTP returned 200. | `gateway-authority-network/report.json` |
| 凭据与 TLS / Credentials and TLS | 受信代理与 literal loopback 使用独立进程。一次性票据重放、过期票据均返回 401，撤销跨重绑生效。设备 Cookie 跨监听重绑可用，共享 Token 轮换使旧 Token 与已撤销设备 Cookie 失效。两个 Core 均退出 `0`。 / Trusted proxy and literal loopback used separate processes. Ticket replay and expiry returned 401, revocation persisted across rebind, and the device cookie survived rebind until rotation revoked it alongside the previous shared token. Both Core processes exited `0`. | `gateway-authority-matrix-rerun/report.json` |
| DNS-SD 与 CLI / DNS-SD and CLI | 系统 `dns-sd` 观察到新实例发布、实际 SRV 端口与撤回。现有 CLI 经验证证书的 WSS 与 IPC 恢复路径通过。 / The native `dns-sd` client observed publication, the actual SRV port and withdrawal. The existing CLI passed its certificate-verified WSS and IPC recovery paths. | `gateway-authority-mdns.*`, `gateway-authority-wss.*` |

角色降级会撤回设备的操作员权限，账号停用后该设备无法继续使用授权会话。票据撤销通过兼容 RPC 执行，并在重绑后保留。配置停网期间，已建立的 IPC 仍可查看和撤销设备，重绑后的网络握手拒绝该设备。

Demotion withdraws the device's operator permissions, and account deactivation invalidates its authorized session. Revocation through the compatibility ticket RPC survives rebind. With network access disabled, the established IPC connection can still list and revoke devices. The network handshake then refuses the revoked device after rebind.

`aleph/gateway/network` 暴露启动和运行状态。`aleph/gateway/authorization` 暴露凭据管理方法与会话契约。权限仍由 Core 与持久化安全存储决定。进程测试覆盖网络关闭期间 IPC 查看并撤销设备，以及网络恢复后拒绝该设备。TLS 授权测试使用合成代理来源地址，字面回环另用无代理进程验证。

`aleph/gateway/network` exposes listener lifecycle state. `aleph/gateway/authorization` exposes credential management methods and the session contract. Core and its persistent security store resolve permissions. The process replay exercised IPC device listing and revocation with the network disabled, then checked that the device remained denied after rebind. The TLS authorization replay used a synthetic forwarded address and a separate proxy-free process for literal loopback.

## 本机测试矩阵 / Local test matrix

PVE 和 macOS 发行使用同一个生产提交 `cb8fd8e42e`。后续验证提交 `a870ff6ba7` 和 `cf6e6318f9` 只包含测试与夹具。Cargo 与 Panel 测试日志在 `target/gateway-live-evidence/`。

The PVE and macOS packages use the same production commit `cb8fd8e42e`. Verification commits `a870ff6ba7` and `cf6e6318f9` contain test and fixture changes only. Cargo and Panel logs are in `target/gateway-live-evidence/`.

| 验证 / Check | 本轮回执 / Candidate receipt | 证据 / Evidence |
| --- | --- | --- |
| `cargo test --locked --offline -p alephcore --lib gateway::` | 基线 5,243 通过，候选 5,242 通过。两次均为相同的 19 项失败、16 项跳过，退出 101。独立凭据注册、IPC 轮换事件和语音资源用例通过。 / Baseline 5,243 passed and candidate 5,242 passed. Both runs had the same 19 failing cases and 16 ignored, exit 101. The focused credential registration, IPC rotation event and voice resource cases passed. | `gateway-main-baseline-core.log`, `gateway-authority-core-rerun.log`, `gateway-ipc-rotation-{admission,voice}.log` |
| `cargo test --locked --offline -p alephcore --bin aleph-server` | 起点精确源码因测试导入失败而退出 101。只移除该重复测试后，基线与候选均为 160 通过、同两项失败，退出 101。 / The exact starting revision failed compilation on a test import and exited 101. With only that duplicate test removed, baseline and candidate both had 160 passes, the same two failures and exit 101. | `gateway-main-baseline-server{,-adjusted}.log`, `gateway-authority-server-rerun.log` |
| `cargo test --locked --offline -p aleph-nsh-shell --features packaged-tsx-panel --lib` | 114 通过，退出 0。 / 114 passed, exit 0. | `final-nsh-tests.log` |
| `just panel-tsx-test` | 基线 683/684，候选 681/684。两次均有 Gateway Memory 用例超时，候选另外两项失败分别单跑通过。 / Baseline 683/684 and candidate 681/684. The Gateway Memory test timed out in both runs. The two other candidate failures passed when rerun individually. | `panel-baseline-full.log`, `panel.log`, `panel-other-focused.status` |
| `nsh test interfaces/panel --filter 'Network settings'` | 3/3 通过，退出 0。 / 3/3 passed, exit 0. | `panel-network-focus.log` |
| iOS Simulator | App 构建退出 0。签名的模拟器单元测试 9 suites、43 tests 全通过。 / The app build exited 0. The signed simulator run passed all 43 tests in 9 suites. | `pve-live/ios/{build,test-signed}.exit` |

Gateway 单测比较核对了失败用例名和断言。日志的不同之处来自基线路径、随机 UUID，以及仍失败的源码扫描多显示了新增 `gateway.network.changed` 事件。静态 mDNS 构造器的两项冒烟测试随实现移除，新增一项凭据注册测试。真实 mDNS 回放覆盖发布、SRV 与撤回。本轮起点的 server 二进制测试会因不可见的测试 helper 导入而编译失败。移除重复的测试后，保留库侧的契约覆盖，二进制测试运行到表中记录的两项失败。

The Gateway test comparison checked failure names and assertions. Log differences came from the baseline directory, random UUIDs, and the additional `gateway.network.changed` event in the existing failing source census. Two mDNS constructor smoke tests were removed and one credential registration test was added. The live mDNS replay verifies publication, SRV and withdrawal. The starting revision's server binary tests had an import error for a private test helper. Removing the duplicate test preserved coverage in the library and allowed the binary suite to run to the two failures listed above.

`RUST_MIN_STACK=268435456 cargo clippy --locked --offline -p alephcore --lib --bin aleph-server --no-deps` 退出 0，Core 库报告 90 条警告。Clippy 在本轮修改过的 Rust 文件中指向的四处警告位置均早于基线。Gateway 的五个 Python 夹具通过 Ruff。证据见 `final-clippy.log`。

`RUST_MIN_STACK=268435456 cargo clippy --locked --offline -p alephcore --lib --bin aleph-server --no-deps` exited 0 and reported 90 warnings for the Core library. The four warnings pointing to Rust files changed in this run identify source lines that predate the baseline. Ruff passed for the five Gateway Python fixtures. See `final-clippy.log`.

Graphify 在基线和生产提交上刷新 `src/gateway`。节点、边、社区分别由 23,612、66,263、588 变为 23,682、66,404、586。并发写入与排空验证提交 `cf6e6318f9` 后的全仓图谱为 172,363 个节点、399,682 条边、4,455 个社区。

Graphify refreshed `src/gateway` on the baseline and production commits. Nodes, edges and communities went from 23,612, 66,263 and 588 to 23,682, 66,404 and 586. The whole-repository refresh after verification commit `cf6e6318f9` produced 172,363 nodes, 399,682 edges and 4,455 communities.

## 发行回执 / Release receipts

三端使用生产提交 `cb8fd8e42ed5c2bf808754b0461a4e76cf6baecb` 和相同 gitlinks（`plugins` `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`，`skills` `6c90f1b707378788e62db94ee00732f7b7feaa37`）。发行夹具与逐项回执位于 `target/gateway-live-evidence/pve-live/`。

All three builds use production commit `cb8fd8e42ed5c2bf808754b0461a4e76cf6baecb` and the same gitlinks (`plugins` `b35ad47fe8eec3196b2dee70e51eadeacf3a620c`, `skills` `6c90f1b707378788e62db94ee00732f7b7feaa37`). Release scripts and receipts are in `target/gateway-live-evidence/pve-live/`.

两台 PVE 主机均通过已有的严格 SSH 主机身份配置连接。Debian Core 链接完成后，`debian-retire-fixture-swap.sh` 确认内存余量，回收了该次构建专用的 8 GiB 交换文件，退出 0。Windows 构建期间回收的旧缓存先备份到本机并验证 SHA-256，见 `windows-cache-backup-verify.log`（12,223 个文件）和 `windows-remaining-cache-verify.log`（6,753 个文件）。两次回收均退出 0。

Both PVE hosts used the existing strict SSH host-key configuration. After the Debian Core linked, `debian-retire-fixture-swap.sh` checked memory headroom, reclaimed the build's 8 GiB scratch swap file and exited 0. The Windows cache was backed up locally and verified by SHA-256 before reclamation. See `windows-cache-backup-verify.log` (12,223 files) and `windows-remaining-cache-verify.log` (6,753 files). Both reclamation commands exited 0.

Windows 原生 Shell 构建过程中也备份并校验了前轮验收目录的 230 个文件。`bash windows-reclaim-prior-validation.sh` 和同脚本的 `package` 模式分别复验旧 ZIP 及 41 个已备份的解包文件，回收验收和打包目录中的两份副本。两次退出 0，分别恢复 418,627,584 和 417,366,016 字节。见 `windows-previous-validation-{backup,reclaim}.log` 与 `windows-previous-package-reclaim.log`。

During the Windows native shell build, all 230 files from the prior validation directory were backed up and verified. `bash windows-reclaim-prior-validation.sh` and its `package` mode each reverified the prior ZIP and 41 backed-up files before reclaiming duplicate unpacked copies from the validation and packaging directories. Both exited 0, recovering 418,627,584 and 417,366,016 bytes respectively. See `windows-previous-validation-{backup,reclaim}.log` and `windows-previous-package-reclaim.log`.

随后 `bash windows-reclaim-prior-workbench-package.sh` 复验回退 ZIP 和前轮 Workbench 的两份旧解包目录。每份 41 个文件都与本机备份一致，两份合计回收 797,007,872 字节。以 `output` 模式验证同样的 41 个文件后，另回收前轮构建输出中的 401,530,880 字节。两次退出 0。见 `windows-prior-workbench-package-{backup,reclaim}.log` 和 `windows-prior-workbench-output-reclaim.log`。

`bash windows-reclaim-prior-workbench-package.sh` then reverified the rollback ZIP and two older Workbench unpacked directories. All 41 files in each directory matched the local backup, and reclamation recovered 797,007,872 bytes total. Its `output` mode verified the same 41 files and recovered another 401,530,880 bytes from the prior build output. Both commands exited 0. See `windows-prior-workbench-package-{backup,reclaim}.log` and `windows-prior-workbench-output-reclaim.log`.

`bash windows-compact-prior-replay.sh` 在前轮空闲更新夹具上启用 NTFS 压缩，前后 51 个文件的 SHA-256 一致，退出 0。压缩期间 C 盘可用空间从 881,803,264 增至 1,163,866,112 字节。见 `windows-compact-prior-replay.log`。

`bash windows-compact-prior-replay.sh` enabled NTFS compression on the idle prior update fixture, verified matching SHA-256 values for all 51 files before and after, and exited 0. Free space on C increased from 881,803,264 to 1,163,866,112 bytes during the operation. See `windows-compact-prior-replay.log`.

当前夹具的输出目录和后续解包继承 NTFS 压缩。对 Cargo 已完成的 release 中间产物启用透明压缩后，每个文件均通过压缩前后的 SHA-256 复验。三条命令退出 0。见 `windows-mark-replay-compressed.log`、`windows-compress-completed-build.log` 和 `windows-compress-completed-support.log`。

The output directory and future extracted files in the current fixture inherit NTFS compression. Completed Cargo release intermediates passed a SHA-256 check before and after transparent compression. All three commands exited 0. See `windows-mark-replay-compressed.log`, `windows-compress-completed-build.log`, and `windows-compress-completed-support.log`.

| 输入清单 / Input manifest | SHA-256 |
| --- | --- |
| `source-assets.sha256` | `e7a40dd108511cc3acafa7197c1653e0d4b6bec520398115cd1f06ff7435676a` |
| `build-assets.sha256` | `69b6e6659678375ff6bef6344b4080d69746873190f250bb636e064e1d2fde6e` |
| `web-assets.sha256` | `c14678251a1ffbc19d00ebcf2fdc5017421f694e2a535f78c4452770f08ecfa3` |

### macOS arm64

`bash macos-pinned-build.sh` 退出 0。归档及内含二进制校验通过。`bash macos-pinned-validate.sh core` 退出 0，实际归档的 Core 两条回放都退出 0。远端停用回执 21.815 ms，两个 WS 在 21.958 ms 收到 1001，已准入 HTTP 返回 200，限时排空后 3,034.356 ms 恢复监听。同包 TLS 授权回放证明 Cookie 跨重绑可用、撤销持久、共享凭据轮换生效。

`bash macos-pinned-build.sh` exited 0. The archive and executable SHA-256 checks passed. `bash macos-pinned-validate.sh core` exited 0, and both packaged Core replays exited 0. The remote disable receipt arrived at 21.815 ms, both WebSockets received 1001 by 21.958 ms, admitted HTTP returned 200, and the listener recovered after the bounded drain in 3,034.356 ms. The packaged TLS replay verified cookie continuity across rebind, persistent revocation and shared credential rotation.

| 资产 / Asset | SHA-256 |
| --- | --- |
| `Aleph-26.9.1-macos-aarch64.tar.gz` | `29ff050e569cd53d68aa9c819606146c7431bcd3ead94623ba3b6235eb6aed4a` |
| `Aleph.app/Contents/MacOS/Aleph` | `828fed4da99d2d6440cf7dec0ceace41eb54c9547637c71e81c928980403c712` |
| `Aleph.app/Contents/MacOS/aleph-server` | `e0622322a885a4e1c0d439c75aad71a0065714ea237c4ade804903b35972c210` |
| `aleph-webhook-provider` | `08c4b4edbb7f14278e14912f490a18cbda12b324929efec7664796626bb88cfb` |

`python3 qa/gateway_network_bind.py "$core" "$evidence"` 使用 FIFO 暂停包内 Core 读取 TLS 证书，在状态为 `starting` 时通过原 IPC 连接停用。释放证书后未发布旧监听，重新启用后在原 PID 和 IPC 实例上通过严格证书校验获得 HTTP 200。Core PID 82142，退出 0，证据为 `cancel-tls-bind-tracked/report.json`。追加的 live 回放验证两个 IPC 连接携带同一配置 revision 同时停用时仅一个写入成功。随后在 HTTP 仍处于排空期间关闭 Core，3,030.598 ms 后正常退出，发现记录与 IPC 套接字均已回收。见 `live-shutdown/report.json`。

`python3 qa/gateway_network_bind.py "$core" "$evidence"` holds the packaged Core's TLS certificate read with a FIFO while the original IPC connection disables the listener in `starting`. Releasing the certificate left the withdrawn listener unpublished. Re-enabling returned HTTP 200 with strict certificate verification on the original PID and IPC instance. Core PID 82142 exited 0. See `cancel-tls-bind-tracked/report.json`. The extended live replay verified that only one of two concurrent IPC writes with the same config revision succeeded. Shutdown during the resulting HTTP drain exited normally after 3,030.598 ms and cleared the discovery record and IPC socket. See `live-shutdown/report.json`.

进程日志和 SHA-256 清单由 `macos-pinned-core.path` 定位。`python3 qa/gateway_network_mdns.py "$core" "$evidence"` 对包内 Core 退出 0，`dns-sd` 读取到 SRV 端口 50934，随后在接口 1 和 14 观察到撤回。

`macos-pinned-core.path` locates the process logs and SHA-256 manifest. `python3 qa/gateway_network_mdns.py "$core" "$evidence"` exited 0 against the packaged Core. `dns-sd` resolved SRV port 50934 and then observed withdrawal on interfaces 1 and 14.

锁屏期间，两轮等待均退出 124。解锁后发现等待脚本的 `ioreg | grep -q` 在 `pipefail` 下返回 141。脚本改为先读取完整 `ioreg` 输出再匹配锁状态。解锁后对固定提交签名包运行 `bash macos-pinned-validate.sh gui`，总回执及 IPC-only、双监听两个子场景均退出 0。两者均看到 `onscreen=true` 的 Aleph 窗口。实际点击 `Quit Aleph and Stop Server` 后，Shell PID 85884、85973 均退出 0，所属 Core PID 85888、85978 均已回收。双监听场景在点击后 0.776 秒观察到 TCP 端口关闭。`macos-pinned-gui.path` 指向 `macos-pinned-gui.EQFiWFOy/`，其中包含已复验的包内二进制 SHA-256 和进程回执。

Two waits exited 124 while the screen was locked. After unlock, the wait script's `ioreg | grep -q` returned 141 under `pipefail`. The script now reads the full `ioreg` output before matching the lock state. After unlock, `bash macos-pinned-validate.sh gui` exited 0 against the pinned signed package, and both IPC-only and dual-listener cases exited 0. Both cases observed an Aleph window with `onscreen=true`. Clicking `Quit Aleph and Stop Server` exited Shell PIDs 85884 and 85973 with status 0 and reaped their Core PIDs 85888 and 85978. The dual-listener TCP port was observed closed 0.776 seconds after the click. `macos-pinned-gui.path` points to `macos-pinned-gui.EQFiWFOy/`, which contains reverified packaged executable SHA-256 values and process receipts.

### iOS Simulator arm64

`bash ios/real-relay.sh` 用实际 iOS App 的 WKWebView 和 Simulator 专用 CA 访问 macOS 签名包内的 Core。用户绑定票据完成配对，IPC 名册看到设备连接；关闭网络后该设备离线，重开并无票据重启 App 后，原 Cookie 恢复为同一设备的新连接。25 秒观察窗内没有自动重连。Core PID 18408、夹具和 Simulator App 终止命令均退出 0。App SHA-256 为 `1f122dc283c005c333acffe5a4fc647444b951928c6f12d8e86b3047c5f7b89e`，证据为 `ios/real-relay.J6U41snb/`。

`bash ios/real-relay.sh` used the real iOS app's WKWebView and a simulator-only CA to reach the Core from the signed macOS package. The principal-bound ticket paired the device and the IPC roster showed an active connection. The device went offline when ingress closed. After rebind, relaunching the app without a ticket recovered the same device through its cookie. No automatic reconnect occurred during the 25-second observation window. Core PID 18408, the fixture and the simulator app termination command all exited 0. The app SHA-256 is `1f122dc283c005c333acffe5a4fc647444b951928c6f12d8e86b3047c5f7b89e`. See `ios/real-relay.J6U41snb/`.

### Debian-test amd64

`bash linux-build.sh` 构建、打包和 SHA-256 校验均成功，退出 0。通过严格 SSH 下载归档后本机复算一致。`bash debian-checks.sh` 退出 0，包内 Core、GTK/IBus 回放及两组 Chromium 矩阵均通过。`pulled/debian/run.n5hRJzQz/` 记录包内启动与 GTK 回执。

`bash linux-build.sh` built and packaged the distribution, verified its SHA-256 and exited 0. The local readback matched after transfer over strict SSH. `bash debian-checks.sh` exited 0 and passed the packaged Core, GTK/IBus and both Chromium matrices. See `pulled/debian/run.n5hRJzQz/` for the packaged startup and GTK receipts.

| 资产 / Asset | SHA-256 |
| --- | --- |
| `Aleph-26.9.1-linux-x86_64.tar.gz` | `c019b9603764bd96782c8650f73d648c0c67b9e289e3ec9713ce661719796696` |
| `Aleph/Aleph` | `21f89326db7a735ccecdcb357d19d31aaad25a09ac2af8315ef41499219563fd` |
| `Aleph/aleph-server` | `d4e06c4eef308d2885b35e7c0b0be25acb452d0cce6ffa6462349237a45a8b30` |
| `aleph-webhook-provider` | `071ffb6b2b9c3beed909aa2d88e72af8b83fcbf622a9c0a8e41b69fb445614f0` |

包内 Core 的端口冲突和循环进程 PID 50293、50331 均退出 0。停用回执 7.006 ms，两个 WS 在 8.054 ms 内收到 1001，已准入 HTTP 返回 200，限时排空与重绑 3,008.908 ms。GTK 通过真实 IBus libpinyin 选出“中国”，Chat 仅持久化一条消息。窗口内启用网络时保持 Core PID 50652 和原 IPC 连接，窗口关闭时 Core 仍运行，退出应用后监听器和 Core 在约 151 ms 内回收，Shell 退出 0。

Packaged Core PIDs 50293 and 50331 exited 0 after the conflict and lifecycle cases. Remote disable acknowledged in 7.006 ms, both WebSockets received 1001 by 8.054 ms, admitted HTTP returned 200, and bounded drain and rebind took 3,008.908 ms. The GTK replay selected `中国` through IBus libpinyin and persisted one Chat message. Enabling ingress from the window preserved Core PID 50652 and the existing IPC connection. Closing the window kept the Core running. Quitting the app reclaimed the listener and Core in about 151 ms, and the shell exited 0.

包内 `aleph-server` 的直连 TLS、受信代理分别运行 390 和 1100 px，浏览器会话矩阵 `pulled/debian/tls.Uoec8wa9/` 与真实 UI 矩阵 `pulled/debian/tls.46b2fAp8/` 各四项，以及该八项的 Core，均退出 0。两个会话代理在清理时收到 SIGTERM，退出 -15。

Against the archived `aleph-server`, each direct TLS and trusted reverse-proxy case ran at 390 and 1100 px. All four browser session cases in `pulled/debian/tls.Uoec8wa9/`, all four UI cases in `pulled/debian/tls.46b2fAp8/` and their eight Core processes exited 0. The two session proxy processes received SIGTERM and exited -15 during cleanup.

`bash debian-link-replay.sh` 在只启用 `lo` 的网络命名空间中以相同 UID 运行生产链接产物。冲突和循环 Core PID 34285、34325 均退出 0。远端收到停用回执用时 5.361 ms，两条 WS 在 5.616 ms 内收到 1001，已准入 HTTP 返回 200，限时排空后 3,006.218 ms 恢复监听。证据为 `pulled/debian/link-probe.sMLtHvoT/evidence/report.json`。

`bash debian-link-replay.sh` ran the linked production Core under the same UID in a network namespace with only `lo` up. The conflict and lifecycle Core processes, PID 34285 and 34325, both exited 0. The remote disable receipt arrived in 5.361 ms, both WebSockets received 1001 by 5.616 ms, admitted HTTP returned 200, and rebind followed the bounded drain in 3,006.218 ms. See `pulled/debian/link-probe.sMLtHvoT/evidence/report.json`.

链接产物 `aleph-server` SHA-256 为 `fc41617724d99bc6a4421951d9c74dce86a2fb9ab6e126ec6a1625fc85edf799`。`bash debian-link-tls.sh session` 在该产物上运行 Chromium 的直连和受信代理，两种路径各用 390 和 1100 px。四项和各自的 Core 均退出 0。每项均验证过期票据 401、配对 204、重放 401 和 Cookie 在新 WS 上延续身份。代理由夹具以 SIGTERM 回收，退出 −15。见 `pulled/debian/tls.eadw4lNe/`。

The linked `aleph-server` SHA-256 is `fc41617724d99bc6a4421951d9c74dce86a2fb9ab6e126ec6a1625fc85edf799`. `bash debian-link-tls.sh session` ran Chromium over direct TLS and a trusted proxy at 390 and 1100 px each. All four cases and their Core processes exited 0. Each verified 401 for an expired ticket, 204 for pairing, 401 for replay and cookie identity continuity on a new WebSocket. The harness retired the proxies with SIGTERM, exit −15. See `pulled/debian/tls.eadw4lNe/`.

`bash debian-link-tls.sh ui` 在同一 Core 上验证相同四种路径的真实 Web Panel。四项和各自的 Core 均退出 0。该轮使用本机按生产提交构建的 Web 资产目录，`index.html` SHA-256 为 `e474b902913a682c6c753b9689e3455c83680b79051c0b4dd5100640d4adb1d1`。逐项报告见 `pulled/debian/tls.8gn04Meu/`。

`bash debian-link-tls.sh ui` exercised the real Web Panel on the same Core over the same four combinations. All four cases and their Core processes exited 0. This replay used the locally built Web assets at the production commit. The `index.html` SHA-256 is `e474b902913a682c6c753b9689e3455c83680b79051c0b4dd5100640d4adb1d1`. See `pulled/debian/tls.8gn04Meu/` for each scenario.

`bash debian-private-peer.sh` 在隔离命名空间中使用真实 TCP 源地址 `192.168.255.19`、严格 TLS 和无代理连接。缺失或错误凭据被拒绝，兼容共享 Token 与配对后的设备 Token 获准，一次性票据重放被拒绝，IPC 离线撤销在重绑后仍生效。Core PID 39540、夹具均退出 0。见 `debian-private-peer.log`。

`bash debian-private-peer.sh` used the actual TCP source address `192.168.255.19` in the isolated namespace, strict TLS and a direct connection. The Core refused missing or invalid credentials, accepted the legacy shared token and paired device token, rejected ticket replay and kept the device revoked across rebind after offline IPC revocation. Core PID 39540 and the harness both exited 0. See `debian-private-peer.log`.

### Windows-test x64 MSVC

首次构建任务被 Windows 空闲睡眠引起的重启中断，计划任务返回 `0x40010004`，构建子进程没有退出回执。系统日志见 `windows-task-interruption.log`。`bash windows-retry-worker.sh` 重启同一源码的构建，构建 worker 在作用域内保持系统唤醒，并在 `finally` 清除唤醒请求。重试启动退出 0。

An idle sleep transition rebooted Windows during the first build. Task Scheduler returned `0x40010004` and the child had no exit receipt. See `windows-task-interruption.log`. `bash windows-retry-worker.sh` relaunched the build from the same source. The worker requests that Windows stay awake for the build and clears the wake request in `finally`. Relaunch exited 0.

Rust 发行目标在 142 分 05 秒完成。`bash windows-linked-preflight.sh` 用链接产物 `aleph-server.exe`（SHA-256 `b930e2b9498e25917a2613ceb5ee4a64f7bd475f907002f94f3fa6f04ea25686`）验证 Windows 保留的纯网络入口。旧配置和手动重启后启用网络的进程均退出 0，在约 5.63 和 5.68 秒内撤回监听。显式禁网时，缺少 Desktop IPC 入口的进程按发行守卫约定退出 1。夹具退出 0，证据为 `pulled/windows/linked-preflight-4feaf39582/report.json`。

The Rust release targets finished in 142 minutes 05 seconds. `bash windows-linked-preflight.sh` ran the linked `aleph-server.exe`, SHA-256 `b930e2b9498e25917a2613ceb5ee4a64f7bd475f907002f94f3fa6f04ea25686`, through the Windows network-only path. The legacy and manually re-enabled runs exited 0 and withdrew the listener in about 5.63 and 5.68 seconds. With network access explicitly disabled, the process without a Desktop IPC endpoint exited 1 as required by the release guard. The harness exited 0. See `pulled/windows/linked-preflight-4feaf39582/report.json`.

Windows MSVC 计划任务和构建子进程退出均为 0。便携包 `Aleph-26.9.1-windows-x86_64.zip` 在源主机与本机的 SHA-256 均为 `2f3f0044487ac459bf17c44b2d12489813a5cb2699787fa44199230980ae93da`，`unzip -t` 通过。包内 Core SHA-256 与链接产物一致，桌面程序 `Aleph.exe` 为 `e5ece1428813900f5732c8996eb1eaa99942dad1746f392843db36dd1611495f`。测试机缺少 Inno Setup，本轮 Windows 发行资产为 ZIP。

The Windows MSVC scheduled task and build child both exited 0. The portable archive `Aleph-26.9.1-windows-x86_64.zip` matched SHA-256 `2f3f0044487ac459bf17c44b2d12489813a5cb2699787fa44199230980ae93da` on the build host and locally. `unzip -t` passed. The packaged Core digest matched the linked artifact, and the desktop `Aleph.exe` digest was `e5ece1428813900f5732c8996eb1eaa99942dad1746f392843db36dd1611495f`. The Windows test host lacked Inno Setup and produced the ZIP release asset.

首次包内验收、Named Pipe 守卫编译和更新公共夹具传输均因 C 盘空间耗尽失败。`bash windows-reclaim-new-output.sh` 保留首次失败日志，校验本机及测试机的 ZIP 后回收不完整的测试解包，并逐一比对 41 个完整打包文件在 ZIP 内的 SHA-256，再回收同一份散装输出目录。脚本退出 0，可用空间从 0 增至 642,940,928 字节。

The first archive replay, Named Pipe guard compilation, and public update-fixture transfer failed when the C drive filled. `bash windows-reclaim-new-output.sh` preserved the failure logs, verified the ZIP on both hosts and reclaimed the partial test extraction. It then matched all 41 package output files to the ZIP contents by SHA-256 and reclaimed the duplicate directory. The script exited 0, increasing available space from 0 to 642,940,928 bytes.

`bash windows-archive-runner-cache.sh` 从已完成的 Windows runner 构建归档 1,055 个中间产物到本机，在两端校验 SHA-256 后回收远端副本。命令退出 0，可用空间从 626,876,416 增至 2,958,553,088 字节。随后 `bash windows-release-retry.sh` 使用同一 ZIP 重试，`bash windows-packaged-network.sh` 对重新解包的 Core 独立验证纯网络入口并退出 0。

`bash windows-archive-runner-cache.sh` archived 1,055 intermediates from the completed Windows runner build and verified SHA-256 on both hosts before reclaiming the remote copies. It exited 0, with available space increasing from 626,876,416 to 2,958,553,088 bytes. `bash windows-release-retry.sh` then reused the same ZIP. `bash windows-packaged-network.sh` exercised the network-only path against the newly extracted Core and exited 0.

非提权 Windows Console Session 1 的授权 Remote 回放中，真实 Microsoft Pinyin 输入 `ni`，提交 `你`，由 SQLite 回读确认。原生 Save As 对话框第一次取消后未创建文件，第二次保存 44 字节至指定位置，SHA-256 为 `bf1a21bef1847c986db088c3fb728489afa578ae617e92724749a17bf81deed3`。两个场景退出 0。夹具使用强制清理，Shell、Core 记录为 `-1`，两次均检查监听已撤回。首次未提交凭据的三个 GUI 预检停在 Authorize，对应子进程退出 1。证据见 `pulled/windows/collected-authorized-01c92ce059/`，其中 15 个报告、截图和回执均通过 SHA-256 复验。

The authorized Remote replay used unelevated Windows Console Session 1. Microsoft Pinyin entered `ni` and committed `你`, verified by SQLite readback. The native Save As dialog left no file on cancellation and then wrote 44 bytes to the selected path, SHA-256 `bf1a21bef1847c986db088c3fb728489afa578ae617e92724749a17bf81deed3`. Both scenarios exited 0. The harness forced cleanup, recorded `-1` for Shell and Core, and confirmed the listener closed in both cases. The three initial GUI prechecks submitted no credentials, stopped at Authorize, and exited 1. All 15 reports, screenshots and receipts under `pulled/windows/collected-authorized-01c92ce059/` passed SHA-256 verification.

`bash windows-await-guard.sh` 使用 ZIP 内的 Core 和同提交通过 `cargo build --locked --release -p aleph-nsh-shell --bin aleph-nsh-shell --no-default-features -j 2` 编译的状态 CLI。CLI SHA-256 为 `5c1997ff5e5316e45d3e4f0346e1fddaa4593aa65e376ce8a53918ee4b7bb7ca`。两条命令都明确返回 `Desktop IPC is unavailable on this platform`，各退出 1。没有创建管道、配置目录或锁。守卫夹具退出 0，见 `windows-guard-ssh.log` 中的 `GUARD_EXIT=0`。早期聚合包装器的退出 1 保留，因为它还包含未授权窗口预检和对普通打包 UI 调用状态命令的超时。授权原生 UI、包内网络和独立发行守卫均有各自的退出 0 回执。

`bash windows-await-guard.sh` used the packaged Core and a status CLI built at the same revision with `cargo build --locked --release -p aleph-nsh-shell --bin aleph-nsh-shell --no-default-features -j 2`. The CLI SHA-256 was `5c1997ff5e5316e45d3e4f0346e1fddaa4593aa65e376ce8a53918ee4b7bb7ca`. Both commands reported `Desktop IPC is unavailable on this platform` and exited 1 without creating a pipe, profile directory, or lock. The guard harness exited 0. See `GUARD_EXIT=0` in `windows-guard-ssh.log`. The earlier aggregate wrapper retained exit 1 for the unauthorized window prechecks and a timeout calling the status command on the packaged UI. Authorized native UI, packaged network, and the standalone release guard each have exit 0 receipts.

### 签名更新与回退 / Signed replacement and rollback

`bash collect-and-sign.sh` 生成覆盖 macOS、Debian 和 Windows 本轮发行包的单一开发签名清单。清单 `out/latest.json` SHA-256 为 `1c957c69a25e9b1863253803cf8d3b361dce2fd4fba6744c5de552d962846bbf`，签名 `out/latest.json.sig` SHA-256 为 `a132c0f50c2cd3477a4b4ad3ba4521167760d7cc4303756b7076d5cc6564b397`。`bash deploy-public-replacement.sh` 重传同一份清单及公开的测试材料，开发私钥保留在本机。

`bash collect-and-sign.sh` created one development-signed manifest for the macOS, Debian, and Windows release archives. Manifest `out/latest.json` has SHA-256 `1c957c69a25e9b1863253803cf8d3b361dce2fd4fba6744c5de552d962846bbf`, and signature `out/latest.json.sig` has SHA-256 `a132c0f50c2cd3477a4b4ad3ba4521167760d7cc4303756b7076d5cc6564b397`. `bash deploy-public-replacement.sh` retransmitted that exact manifest and public fixture material. The development private key stayed local.

`bash replay-already-signed.sh` 分别以 `macos`、`linux` 和 `windows` 运行，三次均退出 0。三端的 updater、实际 Core 数据往返和预配对包场景均退出 0，安装目录完成替换并还原。证据见 `updater-ref/replay.xU89FlOi/`、`pulled/debian/replay.8zDUSQsH/` 和 `pulled/windows/replay-a4615026ee3a/` 中的 `receipt.exit`、`update.log` 与场景报告。

`bash replay-already-signed.sh` exited 0 for `macos`, `linux`, and `windows`. The updater, live Core data round trip, and prepaired package scenario all exited 0 on each platform. Installation directories were replaced and restored. See `receipt.exit`, `update.log`, and the scenario reports under `updater-ref/replay.xU89FlOi/`, `pulled/debian/replay.8zDUSQsH/`, and `pulled/windows/replay-a4615026ee3a/`.
