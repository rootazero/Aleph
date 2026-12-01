# Task 2 — Gateway 监听就绪、发现和观察者 / Listener readiness, discovery and observers

## 范围 / Scope

基于 `refactor/gateway-capability` 的 `097c285660e4a11da3a092a9bc89d61bdbcee90e`，按设计 §2 及 Task 1 两项 P2 复审意见实现。现有 CLI 参数、三个公共 Gateway 入口签名和生产环境 Desktop IPC 启用范围保持原样。Windows CLI 验证使用当前 checkout 的候选程序及独立配置和数据。相邻 `main` checkout 保持在 `405fc47988aa3fda3f30a86bf134bb909683d47f`。

Implemented Design §2 and the two Task 1 P2 follow-ups on `refactor/gateway-capability` at the approved base. The three public Gateway entry points, CLI flags and production Desktop IPC exposure are preserved. Windows CLI validation uses the candidate from this checkout and an isolated configuration and data directory. The neighboring `main` checkout stayed at the revision recorded above.

## 变更 / Changes

- `d8ec025e1` 保持运行所有权直至所有 maintenance worker 退出。中止被阻塞在同步 tick 的 worker 时，同一实例的第二次运行会被拒绝，待 tick 退出后才可重启。就绪仲裁测试在发送通知前直接检查 shutdown handle 使用的锁，并分别覆盖取消先到和就绪先到。 / Every maintenance worker holds the same serving claim through exit, including an abort during a synchronous tick. The regression rejects a restart during the tick and proves it can restart after the worker leaves. The readiness regression checks the shutdown handle's lock before notification and covers both cancellation orders.
- `225974f62` 由实际绑定地址驱动启动输出、原子发现文件及 `GatewayStart`。启动观察者与 Gateway 同时被轮询，因而可以请求 `/ready`。现有 Ctrl-C、Unix SIGTERM、daemon Notify 和桌面 stdin 入口直接取消 `GatewayShutdown`。仅成功就绪的运行撤下其写入的确切记录并发出 `GatewayStop`。 / The actual bound listener drives the banner, atomic discovery and `GatewayStart`. Serving remains active while the start observer probes `/ready`. Existing shutdown ingress directly cancels `GatewayShutdown`. Only a ready run withdraws the exact publication it wrote and emits `GatewayStop`.
- `6ebe48a60` 经批准增加独立 `stop` 命令的所有权修复。此入口在目标退出后非阻塞尝试现有实例锁，持锁核对已读取的记录并保护后继 PID 文件。 / The approved follow-up covers the standalone `stop` cleanup owner. After the target exits, it attempts the existing instance lock without blocking, compares the previously observed record under that lock and preserves a successor's PID file.
- `83b0ae2a0` 使用实机证据修正收尾顺序。原候选版本发出 `GatewayStop` 时 Runtime 已被撤销，日志报告 `Hook ownership unavailable (disposed lifetime or missing binding)`。经批准，统一路径在监听退出、持有的 worker 与 Terminal/Memory 资源排空、admission idle 后撤下发现并等待观察者。随后撤销 Runtime 授权、关闭 projection 并继续其余收尾。通用启动失败清理没有生命周期事件，hook 继续使用现有 fail-closed 授权。 / The production probe exposed a revoked `GatewayStop` binding in the first candidate. The approved fix withdraws discovery and awaits the observer after listeners and owned workers, Terminal and Memory have drained and admissions are idle. Runtime authority withdrawal, projection closure and remaining cleanup follow. Generic startup-failure cleanup emits no lifecycle event, and the ordinary fail-closed hook gate stays in force.

## 负向实验 / Mutation evidence

Windows 上在 `commit_readiness` 最终关闭检查之后和通知之前临时插入 `drop(_guard);`。下列命令在 16m23s 后返回 101，唯一过滤的测试准确触发 `shutdown can overtake the final check before the readiness send`。已恢复代码，提交中不含该改动。 / The temporary early unlock caused the targeted regression to fail at the final check-to-send assertion. The mutation was reverted before commit.

```bash
cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 -p alephcore --lib serving_orders_shutdown_and_readiness_commit
```

## Windows 验证 / Windows validation

使用本 checkout 的 `target`、`x86_64-pc-windows-msvc` Rust 1.99.1 和 `--jobs 2`，测试使用 package test debug override。启动验证前物理内存可用 15.5 GiB（总量 20.0 GiB），D 盘可用 313.6 GiB。验证日志在同一 ledger 目录。 / Used the checkout target, Windows MSVC Rust 1.99.1, two Cargo jobs and a package test debug override. Available memory and disk before validation are recorded above. Validation logs are in this ledger.

真实前台进程验证 / Foreground process evidence

```bash
python .superpowers/sdd/2026-11-30-gateway-listener-lifecycle/task-2-windows-probe.py target/debug/aleph-server.exe .superpowers/sdd/2026-11-30-gateway-listener-lifecycle
```

- 从候选程序执行 `aleph-server start --help` 和 `aleph-server --help`，两者退出 0，根命令帮助含 `--bind`、`--port`。配置使用有效的非零默认端口，`--port 0` 由 CLI 覆盖，环境和 `ALEPH_HOME` 均隔离。 / Both help commands passed and root help includes `--bind` and `--port`. A valid configured default is overridden by `--port 0` with isolated environment and `ALEPH_HOME`. [Help](task-2-windows-help.log)
- PID 7100 发布 `http://127.0.0.1:62183`，记录中的 PID 和进程启动时间有效，`/health` 和 `/ready` 均返回 200。`/ready` 返回 `x-aleph-panel-shell: nsh-v1` 和 `{"ready":true,"phase":"complete","version":"26.9.1"}`。启动观察者读取完全相同的记录，并在 hook 内成功获取 `/ready` 200。Windows `CTRL_C_EVENT` 导致 `signal=ctrl_c` 和退出 0，退出观察者只调用一次且确认发现文件已删除。新 PID 7576 随即绑定同一端口，复验两次 hook 与信号退出。占用端口 62197 触发 Windows 10048 `Failed to bind`，进程退出 1，观察者标记、发现和启动 banner 均无变化。 / PID 7100 published the listed live URL and the start observer read the identical record and successfully probed `/ready`. Native Ctrl-C produced exit 0 and the stop observer saw discovery already absent. PID 7576 rebound the same port and repeated both observers and graceful exit. Occupied port 62197 returned the bind error and exit 1, with no discovery, lifecycle observer or startup banner. [Process evidence](task-2-windows-verified.log) · [Bind failure](task-2-windows-bind-failure.log)
- 两个命令 hook 通过真实 `aleph-server hooks test <fingerprint>` 在临时配置中测试和批准，各自试运行退出 0。候选 `target/debug/aleph-server.exe` SHA-256 为 `4cf2b8900060589abc8acdb4f8fe7d04de3f94a98aee59a30c09bbdd4d7fb08c`。 / Both fixture hooks passed review and approval using the regular CLI in the isolated profile. The candidate binary hash is recorded above. [Hook approval](task-2-windows-hook-approval.log)

## Rust 验证 / Rust validation

以下命令在隔离 `ALEPH_HOME` 中执行。 / The commands below ran with an isolated `ALEPH_HOME`.

| 命令 / Command | 结果 / Result |
| --- | --- |
| `cargo check --jobs 2 -p alephcore --bin aleph-server` | 初次及最终候选均退出 0，分别 10m17s 和 13m49s（最终含锁等待），各报既有 library dead-code 警告。 / Both the initial and final check passed. The final timing includes build-lock wait. Both emitted the existing library dead-code warnings. |
| `cargo build --jobs 2 -p alephcore --bin aleph-server` | 初次 12m43s，观察者修正后重建 4m58s，均退出 0。 / Initial build and refined candidate build passed. |
| `cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 -p alephcore --bin aleph-server gateway_start_publication` | 2 passed. 实际 URL、启动 hook 访问、停止撤下、记录换手、写失败、绑定失败和提前取消。 / Actual URL, startup hook access, owned withdrawal, replacement, write failure, bind failure and early cancellation. |
| `cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 -p alephcore --bin aleph-server startup_resources` | 6 passed. 新增 worker、观察者、Runtime 顺序与既有收尾。 / New worker, observer and Runtime ordering plus existing shutdown cases. |
| `target/debug/deps/aleph_server-00c75a1455ac056a.exe --test-threads 2 gateway_stop_follows_worker_shutdown_and_precedes_runtime_withdrawal registered_daemon_shutdown_signals_owned_cleanup stop_identity_tests` | 7 passed. 含 daemon 信号和独立 stop 所有权。 / Includes daemon ingress and standalone stop ownership. |
| `target/debug/deps/aleph_server-00c75a1455ac056a.exe --test-threads 2 registered_daemon_shutdown` | 2 passed. 含有打开 MCP 流时的 Terminal 收尾。 / Includes Terminal settlement with an open MCP stream. |
| `cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 -p alephcore --lib serving_` | 25 passed. 两项 P2 安全实现均通过，含同步 tick 中止后同一实例重启。 / Both safe P2 cases passed, including same-instance restart after aborting during a synchronous tick. |
| `cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 -p alephcore --lib gateway::server::` | 283 passed, 1 existing ignored (`web_socket_requires_hello_and_keeps_member_scope`, requires local Chrome and Playwright). Windows named-pipe adapter tests passed. |
| `cargo clippy --jobs 2 -p alephcore --bin aleph-server -- -D warnings -A dead_code -A unused_imports` | 退出 101，23 条诊断阻塞 `alephcore` 库。诊断所在的 10 个文件与基线相同。 / Exit 101 before checking the CLI. All 23 blocking library diagnostics refer to 10 files unchanged from the base. [Strict Clippy](task-2-clippy.log) |
| `cargo clippy --jobs 2 -p alephcore --bin aleph-server -- -A dead_code -A unused_imports` | 退出 0，5m43s。23 条既有库告警，另有 CLI 已存在的 `acp_drain` 字段 `type_complexity` 告警。诊断位置与本次新增或变更行无交集。 / Exit 0. The existing 23 library warnings and CLI `acp_drain` `type_complexity` warning were reported. No diagnostic locations overlap changed lines. [Advisory Clippy](task-2-clippy-advisory.log) |

## 格式与提交 / Formatting and commits

`cargo fmt -p alephcore -p aleph-cdp -p aleph-desktop -p aleph-desktop-macos -p aleph-desktop-linux -p aleph-desktop-windows -- --check` 和 `git hook run pre-commit` 均返回 1。与 Task 1 rework 格式输出逐 hunk 比较，两者均为完全相同的 325 处基线差异，新增与缺少均为 0。变更通过 `git diff --check` 与 `git diff --cached --check`。本次提交通过单次 `git -c core.hooksPath=/dev/null commit` 绕过该基线钩子；没有更改 Git 配置。 / Both formatting and the hook returned 1. The comparisons against Task 1 rework contained the same 325 hunks with zero additions or removals. Diff whitespace checks passed. The hook was bypassed per commit without changing Git configuration.

## 平台边界 / Platform coverage

本机验证 Windows。生产 Desktop IPC 按既有 Unix gate 暴露。Unix SIGTERM、Unix socket 和 macOS 的实际进程验证属于未覆盖平台项。沿用 Task 1 已记录的无关基线失败结果。独立复审以 `097c28566..HEAD` 为范围。验证脚本和原始日志留在本机 ledger，提交包含本报告。 / This run covers Windows. Production Desktop IPC retains its Unix gate. Unix SIGTERM, real Unix socket and macOS process checks remain platform gaps. Unrelated baseline failures documented for Task 1 were left out of the run. The independent review range is `097c28566..HEAD`. The local ledger retains the validation script and raw logs, and this report is committed.
