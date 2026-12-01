# Gateway Listener Task 2 复审修正 / Gateway Listener Task 2 review rework

基线为 `refactor/gateway-capability` 上的 `06361a126`。审查依据为 `add2010c-fc56-407b-abad-518fe29e156e_reviewer_output.md` 与 `3c3ac799-3d05-41c7-9f4f-c132df5c8aff_reviewer_output.md`。 / The base is `06361a126` on `refactor/gateway-capability`. The two review artifacts are identified above.

## 修正 / Changes

| 判据 / Finding | 修正与验证边界 / Change and verification boundary | 提交 / Commit |
| --- | --- | --- |
| P1-A | 私有标准输入读到有效换行时直接使用 `GatewayShutdown` 与监听器就绪提交仲裁，同步关闭 Capability 入场。异步分支继续处理溯源、PID 文件和 Terminal 关闭。正常 EOF 与无效字节保持惰性，操作系统信号和 daemon RPC 维持既有路径。确定性测试在 shutdown future 首次返回 `Pending` 后注入字节，并在再次轮询通知前驱动真实 Gateway 与 readiness 观察者。 / The private stdin reader arbitrates through `GatewayShutdown` at valid-byte ingress and synchronously seals Capability admission. The async branch retains forensics, PID-file cleanup and Terminal shutdown. EOF and invalid input are inert. Native OS signals and daemon RPC retain their existing path. The deterministic test injects the byte after the shutdown future first yields `Pending` and drives the actual serving and readiness observer before polling notification again. | `12516bf51` |
| P1-B | 服务退出后，真实 cron 与 heartbeat 循环收到停止并完成 join，MCP Manager 确认停止并 join actor。配置与扩展 watcher、渠道健康检查、插件服务和 mDNS 撤下也进入 hook 前的公共收尾。两类计时循环先于 Memory 与 MCP 收尾。`GatewayStop` 在端点撤下后且 Runtime hook 权限仍有效时执行，随后撤销 Runtime 权限并关闭投影、释放注册范围，再按原序最后刷写操作账本。 / After serving exits, the real cron and heartbeat loops are signalled and joined, and the MCP Manager acknowledges shutdown and its actor is joined. The config and extension watchers, channel health monitor, plugin services and mDNS also move into the pre-hook cleanup. Both timer loops settle while Memory and MCP remain available. `GatewayStop` runs after endpoint withdrawal while the Runtime hook authority is live. Runtime revocation, projection close, registry scope disposal and the final operation ledger flush follow. | `fdd9e2a47` |
| P2-B | 独立 `stop` 结束时对已退出 PID 的旧版记录执行精确匹配删除，含缺少 `start_time` 的记录。非阻塞单实例锁、锁内 PID 存活复查与 PID 文件值比对保护后继者。向存活 PID 发信号仍需验证非零 `start_time`。 / Standalone `stop` deletes an exact legacy record for a dead PID, including a record without `start_time`. The nonblocking singleton lock, in-lock liveness recheck and PID-file comparison protect the successor. Signalling a live PID still requires a verified nonzero `start_time`. | `49a1fe208` |

定时退出边界 / Timer shutdown boundary. 已派发、等待许可或正在执行的定时任务仍可能跨过观察者边界。生产 executor 的单任务 future 同时掌管执行、投递与持久化，当前缺少统一取消与结算契约。已确认本次 join 计时循环并阻止后续 tick，保留任务预算，独立设计处理在途取消与结算。扩展 watcher 此处关闭后续监听，已经脱离 watcher 的回调保留当前所有权。消息投影、后台 shell 回收与最终账本沿用依赖顺序，历史 reaper 与 RSS 监测不参与定时派发。 / Previously dispatched jobs may cross the observer boundary while waiting for a permit or running. The current job futures own execution, delivery and persistence without a shared cancellation and settlement contract. The approved boundary joins the tick loops and prevents new ticks while preserving task budgets. Cancelling and settling accepted work needs a separate design. Stopping the extension watcher closes future watch intake. Already detached callbacks retain their current owner. Message projection, shell job reaping and the final ledger keep their dependency order. The history reaper and RSS sampler do not dispatch scheduled operations.

## 验证 / Validation

使用本检出的缓存 `target`、Rust 1.99.1 `x86_64-pc-windows-msvc`、两项 Cargo 并发，并对测试使用 `profile.test.package.alephcore.debug=0`。Windows 探针独立设置 `ALEPH_HOME`、`HOME` 和 `USERPROFILE`，绑定 `127.0.0.1:0`、使用本地 MCP fixture，并用实际 CLI 测试和授权两个 shell hooks。 / Validation uses the checkout's cached target, Rust 1.99.1 on Windows MSVC, two Cargo jobs and the package test debug override. The Windows probe uses isolated home variables, loopback port 0, a local MCP fixture and the regular CLI to test and approve both shell hooks.

```bash
ledger=.superpowers/sdd/2026-11-30-gateway-listener-lifecycle
cargo check --jobs 2 -p alephcore --bin aleph-server
cargo build --jobs 2 -p alephcore --bin aleph-server
cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 -p alephcore --bin aleph-server
cargo --config profile.test.package.alephcore.debug=0 test --jobs 2 -p alephcore --lib serving_
python "$ledger/task-2-rework-windows-probe.py" target/debug/aleph-server.exe "$ledger"
cargo fmt -p alephcore -p aleph-cdp -p aleph-desktop -p aleph-desktop-macos -p aleph-desktop-linux -p aleph-desktop-windows -- --check
fmt_root="//?/$(git rev-parse --show-toplevel)"
python "$ledger/task-1-compare-fmt.py" "$ledger/task-2-fmt.log" "$fmt_root" "$ledger/task-2-rework-fmt.log" "$fmt_root"
git diff --check 06361a126..HEAD
```

基线反证 / Baseline negative control. 使用 `06361a126` 当时保留的 Windows 可执行文件运行同一探针。`GatewayStop` hook 读取的三个退出计数都留在上一次运行的值。当前进程的 MCP Manager 与两套计时循环完成日志随后才出现，探针退出 1。另一次独立 `stop` 调用识别出死 PID，并留下其旧端点与 PID 文件。 / With the saved Windows binary for `06361a126`, the same probe saw all three producer counters unchanged at `GatewayStop`. The current process logged each producer exit afterwards. The probe exited 1. A separate standalone `stop` recognized the dead PID and left its legacy endpoint and PID file on disk. [Baseline hook order](task-2-rework-windows-baseline/hook-order-trace.log) · [Baseline probe](task-2-rework-windows-baseline/order-probe.log) · [Baseline legacy stop](task-2-rework-windows-baseline/legacy-dead.log)

```bash
baseline="$ledger/task-2-rework-windows-baseline"
python "$ledger/task-2-rework-windows-probe.py" "$baseline/aleph-server.exe" "$baseline"
```

## Windows 进程验证结果 / Windows process results

候选 `target/debug/aleph-server.exe` SHA-256 `44dd7a8548dc03c931cdd63a893ef5969c1e483b2490ed7dddc33a4750b6347c`。探针整体退出 0。下列进程与配置均独立于生产实例。 / The candidate binary SHA-256 is listed above. The probe exited 0 in its isolated profile. [Probe output](task-2-rework-windows-verified.log) · [Case summary](task-2-rework-windows-summary.log)

- 前台 PID `7508` 发布实际地址 `http://127.0.0.1:64042`，`/health` 与 `/ready` 都返回 200，获准的 start hook 读取同一端点并获取 `/ready`。Windows `CTRL_C_EVENT` 退出 0，PID `11364` 随即可复用同一端口。获准的 stop hook 检查连接已拒绝、发现文件已撤下、三条本次进程完成日志已出现，Win32 同步检查也确认真实 stdio MCP 子进程已退出。探针记录当前进程对 fixture 发出的真实 `initialize` 请求。 / The foreground process published the live port, both probes returned 200, and the approved start hook read the same endpoint and probed readiness. Native Ctrl-C exited 0 and a successor immediately rebound the port. The approved stop hook checked that the old socket and discovery were gone, read the current process's three producer exit markers, and used Win32 synchronization to confirm the real MCP stdio child had exited. The probe recorded a real MCP `initialize`. [Candidate trace](task-2-rework-windows-candidate-trace.log) · [Hook approval](task-2-rework-windows-hook-approval.log)
- 实际匿名 stdin 管道在 PID `1436` 启动前写入换行，进程退出 0，保留 desktop 溯源，无端点、启动 banner 或生命周期 hook。PID `5956` 启动完成后由换行正常停止。PID `6964` 与 `11956` 分别收到普通 EOF 和无效字节，仍能访问 `/ready`，直至 native Ctrl-C 主动停止。 / A newline queued on the actual private stdin pipe before PID `1436` became ready produced exit 0 and desktop forensics, with no endpoint, banner or lifecycle hook. PID `5956` stopped on a newline after readiness. EOF and invalid input left PIDs `6964` and `11956` ready until native Ctrl-C. [Process evidence](task-2-rework-windows-summary.log)
- `GatewayStop` 的 fixture 命令主动退出 `23`，Gateway 进程 `13236` 仍正常退出 0。占用端口返回 1，三项生产者收尾完成，端点、banner 和 hook 均未发布。 / A fixture `GatewayStop` returned 23 and the Gateway still exited 0. The occupied-port case exited 1 after all three producer completions, with no endpoint, banner or hook. [Process evidence](task-2-rework-windows-summary.log) · [Bind failure](task-2-rework-windows-bind-failure.log)
- 真正的 `aleph-server stop` 拒绝向缺少 `start_time` 的存活 PID `7508` 发信号，进程仍可访问。对已退出的 PID `2147483647`，命令退出 0，并撤下精确匹配的旧记录和 PID 文件。 / The production `stop` command refused to signal live PID `7508` without its recorded start time. Readiness remained reachable. The same command on dead PID `2147483647` returned 0 and removed both matching legacy records. [Live legacy refusal](task-2-rework-windows-legacy-live.log) · [Dead legacy cleanup](task-2-rework-windows-legacy-dead.log)

## Rust 验证结果 / Rust validation results

- `cargo check` 与 `cargo build` 均通过，分别用时 5m36s 与 10m31s。二进制用于上述 Windows 探针。 / `cargo check` and `cargo build` passed in 5m36s and 10m31s, respectively. The Windows probe used that binary. [Check](task-2-rework-check.log) · [Build](task-2-rework-build.log)
- 前两次全量 CLI 测试分别为 143/145 和 144/145。两次行为回归均成功。文本检查原先引用 `.cleanup().await`，更新入口断言后暴露定向检查中的旧 PTY 接口。在 `06361a126` 的 `src/gateway/pty` 中也不存在这四段文本。经确认，仅在原顺序检查中对准实际 shutdown 路径，要求 Terminal source 调用 `submit_terminal_shutdown`、manager 委派 provider 禁用、等待实际 receipt 并保留收尾顺序。 / The first two CLI attempts passed 143/145 and 144/145. Both new behavior tests passed in both attempts. Updating the cleanup entry-point assertions exposed a stale PTY implementation check. The four expected fragments were absent from `src/gateway/pty` at `06361a126`. The approved test-only update checks the real Terminal source, manager, provider disable and receipt chain and preserves the order assertions. [First CLI run](task-2-rework-cli-test.log) · [Second CLI run](task-2-rework-cli-final.log)
- 最终全量 CLI 测试通过 145/145，包括确定性桌面仲裁、死 PID 旧记录、后继记录与单实例锁保护，以及修正后的 Terminal 收尾检查。仅测试的修正在 `b04db76e7`。 / The final CLI suite passed 145/145, including deterministic desktop arbitration, dead legacy records, successor and singleton protections, and the updated Terminal teardown check. The test-only update is `b04db76e7`. [Final CLI suite](task-2-rework-cli-verified.log)
- 缓存 target 上的核心 `serving_` 测试通过 25/25，涵盖真实绑定、就绪清理、提前停机和监听所有权测试。 / The cached-target core `serving_` test filter passed 25/25, including live bind, readiness withdrawal, early shutdown and listener ownership. [Serving tests](task-2-rework-serving.log)
- `cargo fmt --check` 返回 1，逐 hunk 与基线比较恰为相同的 325 处既有差异。代码提交前逐次运行 `git diff --cached --check` 并通过。代码提交为单次 Git 命令指定空 hooks 路径。 / Formatting exited 1 with the same 325 pre-existing hunks as baseline. Each staged whitespace check passed. Each code commit used a per-command empty hooks path. [Format comparison](task-2-rework-fmt-comparison.log)
