# 原生 Local 独立启动验收 / Standalone native Local verification

## 基线与方法 / Baseline and method

对照基线是 `60b75b3d71`，即 `e82b860ead` 加相同的 macOS `openat` 可变参数编译修正。使用 Apple M3 Max、macOS 27.2.1、Rust 1.99.1 的 debug 构建。每次启动使用新建的隔离数据目录、私有 Unix socket 和动态选出的 TCP 端口。同一轮交替运行基线和候选，空闲和占用端口各做 20 轮。首次握手计时从启动 Core 子进程到收到 `system.hello` 响应，包含 5 ms 间隔的 socket 就绪轮询。每次成功启动后在同一条连接上测量 25 次 `health` 请求，并验证 `sessions.list`。占用端口由夹具自身预先绑定。`lsof` 同时用于检查阻塞端口的正对照和 Core 的实际监听表。此实验测量 Core 启动和 IPC 往返，桌面首屏、模型延迟和流式渲染另需测量。

The comparison base is `60b75b3d71`, which applies the same macOS `openat` variadic argument build fix to `e82b860ead`. The test uses an Apple M3 Max, macOS 27.2.1, and Rust 1.99.1 debug builds. Each launch starts with an isolated data directory, a private Unix socket, and a dynamically selected TCP port. The fixture alternates base and candidate in each of the 20 free-port and 20 occupied-port trials. First hello measures process launch through the successful `system.hello` response, including a 5 ms socket-polling interval. Each successful launch makes 25 measured `health` calls over the same connection and checks `sessions.list`. The fixture owns the blocking listener and uses `lsof` to verify both this positive control and the Core's listener table. The experiment measures Core startup and IPC round trips. First paint, model latency, and streaming rendering require separate measurements.

## 实测 / Measurements

| Core 启动方式 / Core mode | 端口 / TCP port | 握手成功 / Ready | 首次握手 P50 / P95（ms） / First hello | `health` P50 / P95（ms） |
| --- | --- | ---: | ---: | ---: |
| 基线双监听 / Baseline dual | 空闲 / Free | 20/20 | 224.462 / 235.360 | 0.139 / 0.413 |
| 候选仅 IPC / Candidate IPC-only | 空闲 / Free | 20/20 | 225.281 / 236.741 | 0.136 / 0.385 |
| 基线双监听 / Baseline dual | 占用 / Occupied | 0/20 | — | — |
| 候选仅 IPC / Candidate IPC-only | 占用 / Occupied | 20/20 | 226.794 / 238.765 | 0.133 / 0.347 |

空闲端口下，基线与候选首次握手范围分别为 215.569–265.827 ms 和 214.208–270.201 ms，P50 相差 0.819 ms。两批数据范围重叠，预跑的方向也相反。占用端口时，40 次候选仅 IPC 启动中的 20 次复现了从 `EADDRINUSE` 到可用的变化，全部 40 次仅 IPC 启动的 Core 均无 TCP 监听。显式双监听通过同一 IPC 回归和 HTTP `/ready`，系统记录一个 TCP 监听。显式双监听遇到端口冲突返回 1。强制发现记录发布失败也返回 1。候选重启后通过 IPC 找回真实会话，并逐字节读取重启前导出的 78 字节附件。另一次真实进程测试让两个桌面宿主并发启动，共用一个 Core，只有一个宿主持有停止管道，重新接管后用 CLI 停止。

With a free port, first-hello ranges were 215.569–265.827 ms for base and 214.208–270.201 ms for candidate, with a 0.819 ms median difference. The ranges overlap and the preceding run had the opposite sign. With the port occupied, 20 candidate launches recovered from the failure observed as `EADDRINUSE` on base. All 40 candidate IPC-only launches had no TCP listener. Explicit dual mode passed the same IPC checks and HTTP `/ready` and had one TCP listener. A dual-mode bind conflict and a forced discovery publication failure each exited with status 1. After restart, the candidate recovered a real session over IPC and read the same 78 bytes exported before shutdown. A separate real-process test admitted two competing desktop hosts to one Core, confirmed sole stop-pipe ownership, and stopped the adopted Core through the CLI.

| 代码计数范围 / Line-count scope | 基线 / Base | 候选 / Candidate | 增加 / Added | 删除 / Removed |
| --- | ---: | ---: | ---: | ---: |
| 21 个改动 Rust 文件的生产区域 / Production regions in 21 changed Rust files | 15,768 | 16,248 | 838 | 358 |

生产区域按 Rust 语法树排除独立测试文件以及 `#[cfg(test)]` 项后统计物理行，包含空行与注释。净增 480 行（3.04%），用于独立监听、准入、兼容发现与关停。 / Counts use Rust syntax to exclude standalone test files and `#[cfg(test)]` items and include blank lines and comments. The scoped change adds a net 480 lines (3.04%) for independent listeners, admission, compatible discovery, and shutdown.

| 构建 / Build | SHA-256 |
| --- | --- |
| 基线 / Base | `feda28d6f1accb9545c0505a5fc9e2e0435a3c65ebbadb5fee8a0dd450253f71` |
| 候选 / Candidate | `27e44ed044f9cbccb852b1b476988faac3ead31be943ed04b4ba7cb8fb62a114` |

## 回归 / Regressions

| 验证 / Check | 结果 / Result |
| --- | --- |
| Gateway 全路径 / Gateway suite | 基线 318 通过、2 失败、1 忽略，候选 319 通过、相同 2 失败、1 忽略 / Base 318 passed, 2 failed, 1 ignored. Candidate 319 passed, same 2 failed, 1 ignored |
| `aleph-server` 二进制测试 / `aleph-server` binary tests | 基线 159 通过、2 失败，候选 161 通过、相同 2 失败 / Base 159 passed, 2 failed. Candidate 161 passed, same 2 failed |
| Desktop IPC、发现、附件 / Desktop IPC, discovery, artifacts | 22、14、16 通过 / 22, 14, and 16 passed |
| Web v1、Webhook / Web v1 and webhooks | 20 通过、1 忽略，Webhook 4 通过 / 20 passed, 1 ignored. Webhooks 4 passed |
| 客户端 / Client | 78 通过。1 条语音中止超时在基线复现 / 78 passed. One voice-abort timeout reproduced on base |
| 桌面宿主 / Desktop host | 11 通过、4 默认忽略，另显式执行 1 条真实 Core 并发启动和接管用例 / 11 passed, 4 ignored by default. One real-Core concurrent launch and adoption test passed when selected explicitly |
| 打包特性下的 NSH / NSH with packaged Panel feature | 114 通过。宿主二进制分别对真实双监听和仅 IPC Core 完成私有握手、读取健康状态并确认关停后拒绝连接 / 114 passed. The host binary completed private handshake and health checks against both dual and IPC-only Core processes and rejected connections after shutdown |
| Clippy 与格式 / Clippy and formatting | Core 与打包特性的 NSH Clippy 均退出 0，仍有既有警告。改动 Rust 文件的格式差异从 13 处降至 12 处 / Core and packaged NSH Clippy exited 0 with inherited warnings. Formatting differences across the changed Rust files fell from 13 to 12 hunks |
| Panel TSX、Web 宿主 / Panel TSX and Web host | 682、53 通过 / 682 and 53 passed |

基线和候选的 Gateway 都失败于 `every_allowlisted_method_is_query_lane` 和 `panel_raw_delete_requires_bound_visible_owner`，两侧失败断言相同。二进制套件的 `actual_startup_and_raw_registration_share_the_factory_arc` 与 `disabled_startup_does_not_construct_diagnostic_control` 都检查启动调用的源码形状，在两侧失败。客户端的 `local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket` 两侧均在 5 秒超时。 / Gateway failures were `every_allowlisted_method_is_query_lane` and `panel_raw_delete_requires_bound_visible_owner`, with matching assertions. The binary suite failed the same startup source-shape checks on both revisions, `actual_startup_and_raw_registration_share_the_factory_arc` and `disabled_startup_does_not_construct_diagnostic_control`. The client test `local_panel_voice_abort_uses_exact_wire_lane_and_timeout_retires_socket` timed out at five seconds on both revisions.

独立设计审阅完成。独立实现审阅和验证夹具任务到期终止，最终变更由主会话复读，基准夹具也由主会话实现并实跑。本报告的运行证据来自 macOS。Linux 原生运行和 Windows Named Pipe 发行验收未覆盖。 / Independent design review completed. The independent implementation review and fixture tasks timed out. The main session reviewed the integrated diff and implemented and ran the fixture directly. This report records macOS runtime evidence. It does not cover a native Linux run or Windows Named Pipe release qualification.

## 复现 / Reproduce

```sh
cargo build --locked --offline -p alephcore --bin aleph-server
PYTHONDONTWRITEBYTECODE=1 python3 qa/standalone_desktop_ipc.py \
  --baseline target/desktop-ipc-evidence/aleph-server-baseline \
  --candidate target/debug/aleph-server \
  --evidence target/desktop-ipc-evidence/reproduction \
  --samples 20 --rpc-samples 25
```

基线在变更应用前以同样的构建参数编译并复制到 `--baseline` 路径。输出目录应为新目录。夹具保存二进制 SHA-256、逐次 `samples.jsonl`、汇总 `report.json` 和子进程日志。 / Compile the baseline with the same options before applying the change and copy it to the `--baseline` path. Use a new evidence directory. The fixture saves binary SHA-256 values, per-launch `samples.jsonl`, aggregate `report.json`, and process logs.

```sh
ALEPH_QA_SERVER="$PWD/target/debug/aleph-server" \
  cargo test --locked --offline -p aleph-desktop-host --features gateway-admission \
  bundled_hosts_share_one_ipc_only_child_and_reclaim_no_stop_pipe -- --ignored --nocapture
RUST_MIN_STACK=268435456 cargo test --locked --offline -p alephcore --lib 'gateway::server::' -- --test-threads=2
RUST_MIN_STACK=268435456 cargo test --locked --offline -p alephcore --lib 'cli::endpoint::'
cargo test --locked --offline -p aleph-nsh-shell --features packaged-tsx-panel --lib
cargo build --locked --offline -p aleph-nsh-shell --features packaged-tsx-panel
python3 qa/nsh_desktop_ipc_smoke.py target/debug/aleph-server \
  target/debug/aleph-nsh-shell target/desktop-ipc-evidence/packaged-dual.log
python3 qa/nsh_desktop_ipc_smoke.py target/debug/aleph-server \
  target/debug/aleph-nsh-shell target/desktop-ipc-evidence/packaged-ipc-only.log --ipc-only
node --test interfaces/panel/web/host.test.mjs
```

[设计 / Design](../specs/2026-12-11-standalone-desktop-ipc-design.md) · [桌面宿主 / Desktop shell](../../reference/DESKTOP_SHELL.md) · [监听生命周期 / Listener lifecycle](../../reference/GATEWAY.md#serving-lifecycle--监听生命周期) · [运行夹具 / Process fixture](../../../qa/standalone_desktop_ipc.py)
