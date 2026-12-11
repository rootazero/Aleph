# 原生 Local 独立启动实施计划 / Standalone native Local startup implementation plan

> 实施约定 / Execution: Use `superpowers:executing-plans` for the dependent Core and host work. Use an independent agent for process-fixture work or review with its own deliverable.

**目标 / Goal** — Allow native Local to start and adopt the independent Aleph Core through Desktop IPC alone.

**架构 / Architecture** — Core chooses one listener plan for one serving lifecycle. The desktop host discovers the published Core, verifies the live IPC peer, and connects through the existing v1 RPC path. Network ingress uses the existing transport and Core authorization.

**技术 / Stack** — Rust 1.99.1, Tokio, Clap, Axum, NSH, Python QA.

**设计 / Spec** — [原生 Local 独立启动 / Standalone native Local startup](../specs/2026-12-11-standalone-desktop-ipc-design.md).

## 约束 / Global constraints

- 只在 `.worktrees/desktop-ipc-standalone` 分支实施。 / Build on `codex/desktop-ipc-standalone` in the isolated worktree.
- 三种模式共用 `RpcExecutor`、`ChannelRegistry` 和启动事务。 / Share `RpcExecutor`, `ChannelRegistry`, and the startup transaction across all three modes.
- macOS 和 Linux 启用发行态独立 Local。Windows 保留 `AVAILABLE` 门槛。 / Ship standalone Local on macOS and Linux. Preserve the Windows `AVAILABLE` gate.
- English code comments and bilingual reference documentation. / 代码注释用英文，参考文档中英双语。

## 审阅重点 / Review focus

- 已占用端口和未启用的 TLS 配置在仅 IPC 模式均不会阻止启动。 / Occupied ports and unused TLS settings must leave IPC-only startup available.
- 双监听缺少任一端点则不能发布就绪。 / Dual mode must withhold readiness when its listener set is incomplete.
- 旧记录、陈旧进程记录和路径重新绑定不能导致接错实例。 / Legacy records remain readable. Stale records and a rebound path must never admit another instance.
- 并发宿主只接管获胜子进程，已退出宿主的实例由操作者停止。 / Concurrent hosts adopt one winner. The operator can stop an instance whose original host has quit.
- Panel 重连重新核对身份，浏览器入口随当前连接变化。 / Reconnect verifies identity afresh and refreshes browser availability from the current connection.

## 1. 修复并冻结基线 / Repair and freeze baseline

**Files** `src/sandbox/automation_log.rs`, ignored `target/desktop-ipc-evidence/`.

- [x] 令 `open_at` 给 `libc::openat` 传入经过默认参数提升的 `libc::c_uint`。独立提交。 / Pass promoted `libc::c_uint` to the variadic `libc::openat`. Commit this change separately.
- [x] Run `cargo build --locked -p alephcore --bin aleph-server`. Freeze the executable, revision, toolchain, and SHA-256 before building candidate Core. / 构建并保存基线二进制、提交、工具链与校验和。

## 2. 接通 Core 监听、发现和生命周期 / Wire Core listeners, discovery, and lifecycle

**Files** `src/gateway/server/mod.rs`, `src/bin/aleph-server/{cli.rs,main.rs,daemon.rs,commands/start/mod.rs,commands/start/builder/startup_resources.rs}`, `src/cli/{endpoint.rs,ipc_client.rs}` and their existing test modules.

**Interfaces** `GatewayListeners` models network, dual, and Desktop IPC-only. `GatewayReady` exposes only bound endpoints. `IpcEndpoint` reads URL-bearing v1 and IPC-only v2. `status --json` exposes the verified PID, optional URL, and `desktop_ipc` from one record.

- [x] 新增 CLI 和 Core 验收用例。覆盖缺端点、非启动命令、v1/v2、关闭先于就绪、双监听绑定失败。 / Add focused cases for missing endpoint, non-start commands, v1/v2 discovery, shutdown before commit, and an incomplete dual bind.
- [x] Assemble a typed listener plan for explicit or implicit start. Route `--desktop-ipc-only` through the existing platform gate. Skip TCP/TLS/router assembly for IPC-only, maintain a single ready and shutdown transaction, and preserve HTTP entry points for existing callers. / 仅 IPC 跳过网络装配，保留现有网络调用入口。
- [x] Publish the actual listener set through the existing endpoint transaction and startup hooks. Keep stop identity checks and report disabled networking before HTTP admin token loading. / 使用现有事务发布端点，保留停止身份校验和明确的管理 CLI 错误。
- [x] Run `cargo test --locked -p alephcore --bin aleph-server` and the existing `gateway::server::tests` and `cli::endpoint::tests` library filters. Commit Core with its tests. / 运行二进制及 Core 专项测试后提交。

## 3. 接通宿主启动、接管与重连 / Wire host launch, adoption, and reconnect

**Files** `shared/client/src/{connection.rs,local_ipc.rs,local_ipc/windows.rs}`, `desktop/host/src/local_server.rs` and its admission modules, `desktop/nsh-shell/src/{app.rs,local_service.rs,panel_host.rs,panel_surface.rs}` and existing tests.

**Interfaces** `AlephClient::connect_local_for_pid(endpoint: &Path, expected_pid: u32, hello: &HelloParams)` verifies peer identity before sending hello. Bundled native launch and Panel use the same discovery/verified-connect entry points, with separate private connections.

- [x] Add regressions for IPC peer mismatch, concurrent launch, adoption without stop ownership, and unverified discovery records. The startup deadline bounds contention and discovery. / 用用例覆盖 PID 不匹配、并发启动、接管归属及未验证记录。启动期限约束争用和发现。
- [x] Keep direct local IPC available. Move native bundled discovery and readiness off `admission` HTTP probes. Enable `--desktop-ipc-auto --desktop-ipc-only --desktop-shutdown-stdin` for the native path, retain legacy HTTP admission, and derive `browser_origin` only from the currently verified bundled connection. / 原生默认走已验证 IPC，旧壳保留 HTTP，浏览器地址随验证后的连接更新。
- [x] Run the applicable client, desktop host and NSH shell tests. Verify that current native builds include the TSX Panel and embedded Core paths. Commit host and client changes. / 运行客户端、桌面宿主和原生壳相关测试后提交。

## 4. 对照、独立审阅、文档 / Comparison, review, and documentation

**Files** `qa/nsh_desktop_ipc_smoke.py`, `docs/reference/{DESKTOP_SHELL,GATEWAY,FEATURE_LOCATOR}.md`, `docs/superpowers/runs/`.

- [x] Drive the real binaries with isolated homes. Check free and occupied ports, no Gateway TCP listener in IPC-only, both explicit dual paths, reuse, stop ownership, reconnection, real session reads and attachment chunk reads. Keep the Web v1 and webhook regression coverage. / 用真实二进制验证监听、生命周期、会话与附件并复验 Web v1 和 Webhook。
- [x] Collect alternating baseline and candidate samples with the same build profile and workload. Report success counts, first accepted hello and same-workload RPC P50/P95, raw spread and production line delta. / 交替测量并记录原始样本、成功数、分位数和代码变动。只有成功样本进入耗时统计。
- [x] Run Clippy on changed targets, check format against the baseline, and review the integrated diff. The implementation review worker timed out. The main session reviewed the diff and recorded the limitation. / 执行 Clippy、基线格式对照与集成审阅。独立实现审阅超时，由主会话复核并记录限制。
- [x] Correct documentation drift and record exact commands and evidence. / 校对参考文档并保存复现命令和验证证据。
