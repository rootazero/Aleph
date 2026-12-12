# Gateway 网络接入能力验收 / Gateway network access verification

## 构建与样本 / Builds and samples

基线 `598700fb11`，Core 候选 `acebbb641f`，原生启动和共享设置 `52f6746cfd`。在 Apple M3 Max、macOS 27.2.1 arm64 上使用同一 Cargo debug 构建参数与一次性 `ALEPH_HOME`。两份二进制按交替顺序用相同参数分别启动双监听和 IPC-only。每个组合启动 20 次。每次就绪后通过同一 IPC 连接执行 50 次 `health`，合计 160 次启动和 6,000 次 IPC 请求。启动指标是从创建进程到 IPC socket 可用的观察耗时，首握手包括一次真实 `system.hello`。每个延迟单元格为毫秒 P50 / P95。

Baseline `598700fb11`, Core candidate `acebbb641f`, and native launch and shared Settings `52f6746cfd`. Runs used identical Cargo debug options and disposable `ALEPH_HOME` directories on an Apple M3 Max running macOS 27.2.1 arm64. The two binaries alternated launches with identical arguments for dual and IPC-only mode. Each combination ran 20 launches. Every ready process served 50 `health` requests on the same IPC connection, for 160 launches and 6,000 IPC requests. Startup measures observed time from process creation until the IPC socket becomes available. First hello includes a real `system.hello`. Latencies are P50 / P95 in milliseconds.

| 启动方式 / Mode | Core | 就绪 / Ready | TCP 监听 / Listeners | IPC socket | First hello | IPC `health` RTT |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 双监听，空闲端口 / Dual, free port | Baseline | 20/20 | 1 | 221.042 / 228.012 | 221.736 / 228.641 | 0.120 / 0.250 |
| 双监听，空闲端口 / Dual, free port | Candidate | 20/20 | 1 | 219.035 / 231.222 | 219.682 / 231.770 | 0.122 / 0.250 |
| 双监听，端口占用 / Dual, occupied port | Baseline | 0/20 | — | — | — | — |
| 双监听，端口占用 / Dual, occupied port | Candidate | 0/20 | — | — | — | — |
| IPC-only，空闲端口 / Free port | Baseline | 20/20 | 0 | 213.020 / 227.494 | 213.586 / 228.195 | 0.117 / 0.244 |
| IPC-only，空闲端口 / Free port | Candidate | 20/20 | 0 | 209.104 / 228.709 | 209.701 / 229.256 | 0.113 / 0.231 |
| IPC-only，端口占用 / Occupied port | Baseline | 20/20 | 0 | 211.671 / 226.711 | 212.209 / 227.292 | 0.116 / 0.229 |
| IPC-only，端口占用 / Occupied port | Candidate | 20/20 | 0 | 206.673 / 218.717 | 207.178 / 219.344 | 0.117 / 0.229 |

同机上两个模式的启动中位数都略低，空闲端口场景的启动 P95 略高。只有 20 次启动的单机样本，适用范围是这组负载。`--rpc-samples 100` 的试跑触发已有 RPC 限流，正式对照两边都改为 50 次。提交 `2e5950ea24` 将监听类型的导入限制到测试。性能样本来自该导入整理前的等价生产逻辑。Core 共 15 个修改文件，增 473 行、删 46 行，桌面启动及 Panel 共 5 个修改文件，增 49 行、删 9 行。统计含内嵌测试与 Panel 回归用例。按路径排除 `App.test.tsx` 后为 19 个文件增 491 行、删 55 行。

Median startup was slightly lower in both modes on this host, while free-port P95 startup was slightly higher. The estimates apply to this workload and its 20 launches per cell. A trial with `--rpc-samples 100` reached the existing RPC rate limit, so the comparison used 50 on both sides. Commit `2e5950ea24` scoped the listener type import to tests. Performance samples predate that import cleanup and exercise equivalent production logic. The 15 changed Core files add 473 lines and remove 46. The five desktop launch and Panel files add 49 and remove nine. These counts include inline tests and the Panel regression. Excluding `App.test.tsx`, the 19 source files add 491 lines and remove 55.

## 实际行为 / Observed behavior

| 场景 / Scenario | 真实进程观察 / Process observation |
| --- | --- |
| 配置缺省 / Absent configuration | 原生 Local 0 TCP，旧显式 IPC 加网络启动 1 TCP。 / Native Local had zero TCP listeners, existing explicit IPC plus network launch had one. |
| 保存关闭 / Save disable | 操作员经 WS 收到 `restart_required`，TOML 为 `false`，当前 HTTP 和 WS 仍可用。保留 host、port 和未知同节键。 / Operator received `restart_required` over WS. TOML was `false`, while HTTP and WS still served. Host, port and an unknown sibling key survived. |
| 生效及 IPC 恢复 / Apply and IPC recovery | 重启后 TCP 连接被拒绝且发现无 URL。原生 IPC 完成聊天、会话查询、定时任务的创建与成功执行。配对票据创建和节点登记都明确拒绝。经 IPC 保存开启后为 `true`，同一进程仍无 TCP。 / After restart TCP refused connections and discovery omitted the URL. Native IPC ran chat, session queries and a scheduled job to completion. Ticket creation and node enrollment were refused. Saving `true` over IPC left the same process without TCP. |
| 配置和命令恢复 / Config and command recovery | 保存关闭后仅网络命令明确报错。保存开启后制造绑定冲突，双监听启动退出。强制 IPC-only 仍可打开同一会话并显示覆盖原因。释放端口后双监听发布 URL，恢复配对票据、历史会话和签名 Webhook。 / A network-only command failed with recovery instructions after saving disable. A bind conflict aborted dual startup after saving enable. Forced IPC-only opened the saved session and displayed the override. Releasing the port restored the dual advertisement, pairing tickets, session history and signed Webhook ingress. |
| 授权和重试 / Authorization and retries | 匿名和配对成员均无法修改。通用 `config.patch` 拒绝直接写入或整节覆盖启停字段。过期 revision 返回冲突，相同幂等键重放同一回执，使用当前 revision 重复提交同意图仍为待重启。 / Anonymous and paired member requests could not mutate the setting. Generic `config.patch` rejected both direct writes and an enclosing table patch. A stale revision conflicted, the same idempotency key replayed its receipt, and a fresh revision for the same pending intent retained the restart status. |
| Channel 生命周期 / Channel lifecycle | 当前检出构建的 Webhook Provider 在禁网和启网时均启动。禁网时入口不可连，启网后错误签名 403，正确签名和已配对发送者完成回调。对照启动后的通道配置相同。 / The Webhook Provider built from this checkout started with either network setting. Ingress was unreachable while off. Once enabled an invalid signature returned 403 and a valid signature from a paired sender produced a callback. Channel config matched after startup. |
| TLS 与 CLI 兼容 / TLS and CLI compatibility | 双监听发布 HTTPS 地址，私有 IPC 可读设置，HTTPS `/ready` 通过证书校验，既有 CLI 通过 WSS 列出 `gateway:network`。 / Dual startup published the HTTPS origin. Settings remained readable through private IPC, HTTPS `/ready` validated the certificate, and the existing CLI listed `gateway:network` over WSS. |
| 私有端点与持久数据 / Private endpoint and durable data | 打包 NSH 二进制在两种监听模式均通过私有 IPC 探测。绑定冲突和强制发布失败的夹具退出 1，跨重启恢复会话与 78 字节附件。 / The bundled NSH binary passed private IPC admission in both modes. The fixture observed exit 1 on bind and forced publication failure and recovered the session and its 78-byte attachment across restart. |

保存回执和关停探针均有真实远端连接。等参数关停中，基线和候选分别在 75.139 ms 与 74.359 ms 退出，且观察到发现撤回。两个客户端在 10 秒窗口内均未报告已建立 WS 的关闭。实时切换仍须证明同进程的独立监听、排空、发现更新、断开前回执送达和 IPC 恢复。 / A real remote client observed the persisted receipt and exercised the shutdown probe. Under identical shutdown arguments, the baseline and candidate exited in 75.139 ms and 74.359 ms respectively and discovery was withdrawn. Neither client reported closure of the established WebSocket within ten seconds. Live switching still requires proof of independent ingress, draining, discovery updates, receipt delivery before disconnection and IPC recovery in the same process. [实时切换候选 / Live switch candidate](../specs/2026-12-11-gateway-network-live-switch.md)

## 回归与范围 / Regression and scope

| 测试 / Test | 基线 / Baseline | 候选 / Candidate |
| --- | --- | --- |
| Core `gateway::` | 5,240 pass, 20 fail, 16 ignored | 5,242 pass, same 20 fail, 16 ignored |
| Core `aleph-server` | 161 pass, 2 fail | 161 pass, same 2 fail |
| Core `gateway::network_access` | — | 2 pass |
| Core `capability::settings::` / `config::save::` | — | 4 / 4 pass |
| Core `cli::endpoint::` | — | 14 pass |
| 共享 NSH 网络设置 / Shared NSH Network Settings | — | 3 pass, includes pending-restart and enrollment regression |
| Panel Web host | — | 53 pass |
| Native NSH packaged process | — | 2 pass, dual and IPC-only |
| Native NSH `packaged-tsx-panel` library | — | 114 pass |
| Core 与 NSH Clippy / Core and NSH Clippy | — | Exit 0, inherited warnings remain |

`gateway::` 的 20 个失败和服务器的 2 个失败按名称逐项比较相同。服务器失败分别为 `commands::start::capability_init::tests::actual_startup_and_raw_registration_share_the_factory_arc` 和 `commands::start::tests::disabled_startup_does_not_construct_diagnostic_control`。日志保留全部失败名和断言。完整 Panel 套件在最后一条回归用例加入之前通过 682 项，最终 Network Settings 定向套件包含该用例，最终 Panel 静态检查和 bundle 通过。Linux 与 Windows 没有真实进程实测。Windows 继续按既有发行门控选择宿主入口。CLI 经现有 WebSocket 可访问设置，IPC-only 的操作员恢复使用原生 Local 或本机配置。三路独立审阅均在 30 分钟超时，主会话复核了启动、授权和监听生命周期。

The 20 `gateway::` failures and two server failures matched by name. The server failures are `commands::start::capability_init::tests::actual_startup_and_raw_registration_share_the_factory_arc` and `commands::start::tests::disabled_startup_does_not_construct_diagnostic_control`. Logs retain every failed name and its assertions. The full Panel run passed 682 tests before the last regression was added. The final targeted Network Settings run includes it, and final Panel checks and bundling passed. Linux and Windows process execution remain unverified. Windows continues to use the existing release gate. The CLI reaches settings through its existing WebSocket path. Native Local or the local configuration provides IPC-only operator recovery. All three independent reviewers timed out after 30 minutes. The parent session inspected startup, authorization and listener lifecycle.

本机发现文件的发布和撤回已通过实际进程验证。另用 `dns-sd -Z _aleph._tcp local.` 观察启网和禁网，两个 4 秒窗口内均未看到该隔离实例的端口，mDNS 播报与撤回仍待端到端验证。`graphify update src/gateway` 写入 23,616 个节点、66,273 条边；全仓更新完成 AST 提取后仍未写出新图，运行超过一小时后停止。

Process tests verified publication and withdrawal in local discovery. A separate `dns-sd -Z _aleph._tcp local.` probe saw no fixture port in either four-second window, leaving end-to-end mDNS advertisement and withdrawal unverified. `graphify update src/gateway` produced 23,616 nodes and 66,273 edges. The repository-wide run completed AST extraction and was stopped after more than an hour without a new graph.

## 同源 PVE 补验 / Same-source PVE follow-up

Windows、Debian 和 macOS 从 `d96db46de0d3e732ccf467dcc16bbf1e69227208` 构建并实测各自的发行资产。PVE 两端核对了提交、gitlink、源码包 SHA-256 和发行资产 SHA-256。Linux 使用固定的 Ubuntu 24.04 amd64 镜像 `sha256:bd3b1d444edb73ca9cd64dffff71a2c41337e9bda92826a4d0f3e0b02733b1f9`，在 Debian 13 x86_64 运行。Windows 使用 x64 MSVC，GUI 在 `zou` 的非提权 Console Session 1 运行。 / Windows, Debian and macOS ran release assets built from `d96db46de0d3e732ccf467dcc16bbf1e69227208`. Both PVE hosts verified revision, gitlinks, source archive and asset SHA-256 values. The Linux artifact was built in the pinned Ubuntu 24.04 amd64 image above and ran on Debian 13 x86_64. Windows used x64 MSVC and `zou`'s unelevated Console Session 1.

| 平台 / Platform | 发行资产 SHA-256 / Release asset SHA-256 | 结果 / Result |
| --- | --- | --- |
| Debian | `b54e6c57c118c26224c31e6e88e21ac09fa3662ee2de0c2f171ca0b819ca7dbb` | GTK + IBus 提交 `中国`，SQLite/RPC 读回，设置重启生效，TCP 与 Core 分别回收。Chromium 在 390/1100 px × 直连 TLS/受信代理的 Panel 与会话矩阵共八项通过。 / Native GTK, Chinese IBus, SQLite/RPC readback, restart activation and separate TCP/Core teardown. All eight packaged browser TLS cases passed. |
| Windows | `3eaf9be34efc4764bc85572c422748d715801badb427d99ef90a96a2e4a367b2` | 原生 Remote、Microsoft Pinyin 与 SQLite、取消和保存原始字节均通过。ZIP Core 与同源无默认特性的状态 CLI 都按守卫拒绝 Named Pipe。两项 UI 夹具强制回收进程，独立网络用例记录正常 Core 退出。发行资产为 ZIP，本轮未产出 Setup。 / Native Remote, Microsoft Pinyin and SQLite, cancel and byte-exact save passed. The ZIP Core and same-source no-default-features CLI refused Named Pipe as expected. UI cleanup forced its processes to exit. Separate network runs recorded clean Core exits. This build emitted a ZIP. |
| macOS | `f009b98685921d83b84ce4187fcb9629b3817d76647b3fc1bfdabbb2c76fb945` | IPC-only 和双监听的原生窗口、菜单退出及 Core 回收通过。TCP 关闭期间从 IPC 查看、撤销已配对设备，阻止签发票据，重新开放后拒绝已撤销 Token。 / Native window, menu quit and Core teardown passed in IPC-only and dual modes. Offline IPC could list and revoke paired devices, while new tickets were blocked. Reopening TCP rejected the revoked token. |

三端用同一份开发签名清单 `39765c32d87d8ab6e8b99fbe353cf6144b6ea8053c0d2bd701c5c2b045f770cb` 完成整包替换与回退，回读已有对话、配对身份及停机 SQLite 快照。回放命令、原始报告和本地校验表见保留工作树的 `.worktrees/gateway-network-capability/target/gateway-network-evidence/pve-d96db46de0/REPLAY.md` 和同目录 `validation-receipts.sha256`。 / All platforms used the same development-signed manifest for whole-package replacement and rollback, with conversation, paired-identity and stopped SQLite snapshot readback. The retained worktree paths above hold runnable commands, raw reports and verified digests.

## 复现 / Reproduce

在隔离候选工作树执行。使用从 `598700fb11` 在变更前编译并保存的基线，或通过同级隔离工作树重建。Python 需有 `websockets`，本次版本为 16.0。运行日志与二进制均保存在工作树忽略的证据目录。 / Run inside the isolated candidate worktree. Use the executable built and saved at `598700fb11` before the change, or rebuild it in a sibling isolated worktree. Python needs `websockets`, version 16.0 in this run. Logs and binaries are retained in the worktree’s ignored evidence directory.

```sh
export CARGO_TARGET_DIR="$PWD/../../target" RUST_MIN_STACK=268435456
evidence="$PWD/target/gateway-network-evidence"
mkdir -p "$evidence"
git worktree add --detach ../gateway-network-baseline 598700fb11
(cd ../gateway-network-baseline && cargo build --locked --offline -p alephcore --bin aleph-server)
cp "$CARGO_TARGET_DIR/debug/aleph-server" "$evidence/aleph-server-baseline"
cargo build --locked --offline -p alephcore --bin aleph-server
cp "$CARGO_TARGET_DIR/debug/aleph-server" "$evidence/aleph-server-candidate"
cargo build --locked --offline -p aleph-webhook-provider
PYTHONDONTWRITEBYTECODE=1 python3 qa/standalone_desktop_ipc.py \
  --baseline "$evidence/aleph-server-baseline" --candidate "$evidence/aleph-server-candidate" \
  --evidence "$evidence/matched-benchmark-repro" --matched-modes --samples 20 --rpc-samples 50
cargo build --locked --offline -p aleph-cli --bin aleph
PYTHONDONTWRITEBYTECODE=1 python3 qa/gateway_network_access.py \
  --baseline "$evidence/aleph-server-baseline" --server "$evidence/aleph-server-candidate" \
  --companion "$CARGO_TARGET_DIR/debug/aleph-webhook-provider" \
  --cli "$CARGO_TARGET_DIR/debug/aleph" --evidence "$evidence/activation-repro"
```

```sh
cargo test --locked --offline -p alephcore --bin aleph-server
cargo test --locked --offline -p alephcore --lib gateway:: -- --test-threads=2
cargo test --locked --offline -p alephcore --lib cli::endpoint::
cargo test --locked --offline -p alephcore --lib capability::settings::
cargo test --locked --offline -p alephcore --lib config::save::
nsh test interfaces/panel/App.test.tsx --filter 'Network settings'
nsh check interfaces/panel
node --test interfaces/panel/web/host.test.mjs
just panel-tsx-bundle
cargo test --locked --offline -p aleph-nsh-shell --features packaged-tsx-panel --lib
cargo clippy --locked --offline -p alephcore --bin aleph-server -p aleph-nsh-shell \
  --features aleph-nsh-shell/packaged-tsx-panel
cargo build --locked --offline -p aleph-nsh-shell --features packaged-tsx-panel
python3 qa/nsh_desktop_ipc_smoke.py "$evidence/aleph-server-candidate" \
  "$CARGO_TARGET_DIR/debug/aleph-nsh-shell" "$evidence/repro-nsh-dual.log"
python3 qa/nsh_desktop_ipc_smoke.py "$evidence/aleph-server-candidate" \
  "$CARGO_TARGET_DIR/debug/aleph-nsh-shell" "$evidence/repro-nsh-ipc.log" --ipc-only
```

原始证据根目录 / Raw evidence root `target/gateway-network-evidence/`

- `matched-benchmark-50/{report.json,samples.jsonl,*.log}` 保存 SHA-256、逐启动计时与唯一观察到的监听数量。 / Stores SHA-256, per-launch measurements and listener counts.
- `activation-timed/{report.json,*.log}` 保存匹配关停计时。`activation-complete/{report.json,cli-tls.json,*.log}` 另含 CLI/WSS 与 HTTPS 检查。 / Store matched shutdown timings. The complete run also includes CLI over WSS and HTTPS checks.
- `baseline-gateway-tests.log`, `candidate-gateway-tests.log`, `baseline-server-tests.log`, `candidate-server-tests.log` 保存回归结果。 / Store regression results.
- `nsh-{dual,ipc}-smoke.log`, `nsh-lib-tests.log`, `panel-network-tests.log`, `panel-web-tests.log`, `panel-ui-final.status` 保存打包宿主、共享 Settings 和 Web host 检验结果。 / Store the packaged host, shared Settings and Web host checks.
- `final-clippy.log`, `graphify-gateway.log`, `graphify-full.sample`, `mdns-observation/` 保存 lint、图谱刷新和 DNS-SD 查询。 / Store lint, graph refresh and DNS-SD observations.

[实施计划 / Implementation plan](../plans/2026-12-11-gateway-network-capability.md) · [能力设置 / Capability settings](../../reference/CAPABILITY_SETTINGS.md) · [运行生命周期 / Serving lifecycle](../../reference/GATEWAY.md#serving-lifecycle--监听生命周期)
