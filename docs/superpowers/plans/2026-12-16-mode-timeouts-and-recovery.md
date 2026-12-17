# Mode timeouts and recovery Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在真实负载下保留正确分类、撤销终态和支持边界。 Preserve correct classification, revocation and platform contracts under load.

**Architecture:** Rust Core owns authorization and mode state. Separate fixture telemetry from delivery, logical withdrawal from physical close, and public IPC admission from transport tests. / 分开诊断与写回、撤权与关闭、产品准入与传输测试。

**Tech Stack:** Rust, Tokio, Python unittest, Pi RPC, Windows MSVC, Linux cgroup v2.

**Spec:** [Approved B/B/B · 已批准设计 a1593884b4](../specs/2026-12-16-mode-timeouts-and-recovery-design.md)

## Global Constraints

- `9b4680d629501444657f6cbc3a170be1f0bda725` → `mode/m3rc`, `.worktrees/` only, one writer per tree, no main merge or push. / 每树独占，保留基线和负结果。
- `CARGO_BUILD_JOBS=1`, private `CARGO_TARGET_DIR`, one heavy job per host, strict SSH aliases `Debian-test` and `Windows-test` only. Follow [environment and RDP rules](../prompts/2026-12-15-mode-timeouts-and-recovery.md). / 各机串行，隔离数据、端口、子模块和资产，核对 SHA-256。
- Keep R10, Capability, Zahir, protocol 5, 500 ms ack, 30 s outer limit, 5 s wait and classification budget. No permission via mode. Only synthetic online inputs, DeepSeek Flash only. / 不改权限、协议、时限和分类质量。
- Task order follows user priority. Run inline with independent branch review. / 主会话执行，独立审查，多项失败按归因逐项提交。

## Review Focus

1. Delayed output sink must not block a valid label. / 日志拥塞不延迟标签。
2. Valid prefix plus conflicting final text fails closed. / 冲突文本拒绝。
3. Lost retirement ack cannot leave a writable or falsely reaped job. / 丢确认不得误报回收。
4. Failed Dual startup must release its network address. / 双监听失败释放地址。
5. A replaced plugin cannot inherit an older instance's approval. / 替换不能继承审批。

---

### Task 1 · RPC integrity / 分类一致性

**Files:** `qa/mode_round2/live.py`, `qa/test_mode_round2_stream.py`.

**Interfaces:** `Inference.stream(self, prompt, kind)` yields `str` deltas; `Inference.route(self, prompt: str) -> str` returns only the checked label. / 仅分类缓冲。

- [ ] Feed a fake queue to `test_route_final_agrees` with `['wo','rk']`. Assert `route('fixture') == 'work'` for matching final content. Assert `ValueError` for final `chat`, `work extra`, empty, other model or length stop. Verify execution yields before end. / 注入冲突和未结束流。
- [ ] `python -B -m unittest discover -s qa -p test_mode_round2_stream.py` must expose missing checks. / 先记录失败。
- [ ] Accumulate only route deltas, compare full trimmed answer on matching assistant end, validate exact labels, preserve execution streaming and error accounting. / 核验结束、模型、全文与标签。
- [ ] Rerun until all pass. / 同命令全过。
- [ ] `git commit -m 'test: validate complete Pi route replies' -- qa/mode_round2/live.py qa/test_mode_round2_stream.py`

### Task 2 · Delivery / 写回与观测

**Files:** Task 1 files, `qa/auto_mode_gateway.py`, `qa/nsh_s3_chat/fixture_provider.py`, new `qa/mode_round2/trace.py`.

**Interfaces:** `Trace.record(self, *fields) -> None`, `Trace.finish(self) -> None`, per-trial bounded memory, one record per observation, no bodies. / 单次运行关联请求、尝试和运行标识。

- [ ] `test_blocked_sink` hold diagnostic output until HTTP reads `message_stop`, assert order `flush < sink` and exact counts. `test_failed_sink` and `test_overflow` require failed finalization. / 同测断连与取消。
- [ ] Run Task 1 command and record failure before wiring. / 留存失败。
- [ ] Replace synchronous route diagnostics with memory records, flush JSON or final SSE before logging, drain after handlers settle. Fail missing events, broken sink or incomplete shutdown. Keep business writes untouched. / 分开事件与落盘，退出核账。
- [ ] Run `python -B -m unittest discover -s qa -p 'test_mode_round2*.py'`. Replay design §1 cases with old and new fixtures, expect Work under 3000 ms sink delay and Chat for actual expiry. / 按时钟域分列。
- [ ] `git add qa/mode_round2/trace.py` then `git commit -m 'test: decouple live timing from HTTP delivery' -- qa/mode_round2/{trace,live}.py qa/{auto_mode_gateway,test_mode_round2_stream,nsh_s3_chat/fixture_provider}.py`

### Task 3 · Shell admission / 真实审批屏障

**Files:** `tests/paired_shell_gateway.rs`, `src/tools/scoped/dispatch.rs`, `src/gateway/execution_engine/shell_effect.rs`.

**Interfaces:** Preserve the existing pending input future and approval event types, `WaitOutcome::Killed` and stale-session denial. / 保留原审批对象。

- [ ] Drive the pending future to the matching approval, assert first poll pending and exactly one matching card before mutation. After reactivation assert `Stale` and zero new cards. / 暂停后才注入撤销。
- [ ] `cargo test --locked -p alephcore --features test-helpers --test paired_shell_gateway -- --ignored --nocapture` under the installed Linux sandbox must expose the next failed invariant. / 固定安装与当前协议。
- [ ] Preserve invisible unauthorized routes. Recheck original session for previously admitted handles before offering another approval. / 旧对象复验，未授权不可见。
- [ ] Run `cargo test --locked -p alephcore --lib shell_effect` and repeat normal path. Require original output, EOF and no new card. / 全断言通过。
- [ ] `git commit -m 'test: synchronize paired input with approval publication' -- tests/paired_shell_gateway.rs src/tools/scoped/dispatch.rs src/gateway/execution_engine/shell_effect.rs`

### Task 4 · Shell retirement / 封禁与物理回收

**Files:** `src/sandbox/{shell_lifecycle,provider/mod}.rs`, `crates/aleph-sandbox-provider/src/sandbox/platforms/common.rs`, `src/builtin_tools/process_registry.rs`.

**Interfaces:** `request_cancel(&self)` fences writes immediately, `retire_input(&self)` releases the writer idempotently. `InputRetired` → `InputClosed`. / 沿用已有协议。

- [ ] `cancel_fences_before_close` assert old and queued commits fail before FIFO HUP. `lost_ack_retains_slot` assert no terminal event without reap proof. Test double cancel, immediate exit and two waiters with the same terminal result. / 未确认保留槽位。
- [ ] `cargo test --locked -p alephcore --lib shell_lifecycle` and Task 3 demotion variant must detect premature EOF. / 捕获错误顺序。
- [ ] Keep fixed writer inaccessible under existing mutex until retirement. Send Cancel once, settle exit versus stop before closing, drain and reap. Release on teardown. No lock across await. / 断连独立清理，明确 EOF 保持原义。
- [ ] Repeat both orders of 16 variants plus normal and fixed consumer. Require denied input, exact exit, empty group, stable repoll and event counts. Run `cargo test --locked -p aleph-sandbox-provider`. / 非冻结调度必须通过。
- [ ] `git commit -m 'fix: fence paired shell input before retiring its writer' -- src/sandbox/{shell_lifecycle,provider/mod}.rs crates/aleph-sandbox-provider/src/sandbox/platforms/common.rs src/builtin_tools/process_registry.rs`

### Task 5 · Transport / 平台准入

**Files:** `src/gateway/server/mod.rs`, `src/gateway/server/connection/local_ipc/tests.rs`, `shared/client/src/local_ipc/windows.rs`.

**Interfaces:** Private `async fn serve_admitted(&self, control: GatewayRunControl, network_enabled: bool, endpoint: Option<&std::path::Path>) -> Result<(), GatewayError>` called after public gate. / 测试直接装配，生产无绕过。

- [ ] `unsupported_dual_releases_address` assert exact unavailable error, no ready, subsequent bind succeeds. Keep independent actual bind failure test. / 两条路径分别验收。
- [ ] `cargo test --locked -p alephcore --lib local_ipc` reproduce each of 20 names and readiness separately on Windows. / 记录精确选择数。
- [ ] Extract listener body unchanged. Route transport-only tests through private code under cfg(test), retain CLI and public `AVAILABLE` checks. / 真实命名管道与 Unix socket。
- [ ] Rerun plus `cargo test --locked -p aleph-client local_ipc`. Verify peer identity, ACL, impersonation cleanup, first instance, cancellation, cap recovery and no endpoint leaks. / 分列产品拒绝和传输结果。
- [ ] `git commit -m 'test: separate desktop admission and real transport coverage' -- src/gateway/server/{mod,connection/local_ipc/tests}.rs shared/client/src/local_ipc/windows.rs`

### Task 6 · Platform regressions / 逐项修复

**Files:** Windows source list from `rust-results.json` mapped to `src/browser/page_state/build.rs`, `src/builtin_tools/file_ops/path_utils.rs`, `src/extension/{mcp_config/tests,watcher,runtime/wasm/host_functions,runtime/wasm/capability_kernel}.rs`, `src/gateway/{handlers/runtimes,execution_engine/run_loop/tests}.rs`. Debian `tests/{panel_project_rpc,panel_http_publication,nostr_contract_test,nostr_protocol_test,whatsapp_fake_runtime_test,qa_fixture_hygiene}.rs`, `qa/a2a/README.md`, `qa/nsh_s3_chat/motion_native_linux.sh`, `src/bin/aleph-server/{daemon,commands/doctor}.rs`.

**Interfaces:** Preserve production authorization, read-only database probes and daemon lock ownership. / 单项独立红绿循环。

- [ ] For each failing identity run `"$RUNNER" --exact "$NAME" --nocapture`, require one selected. Add controls for `docs/file` vs sibling and traversal, mixed separators, absent descendants, CRLF, delayed discovery, changed HOME and concurrent state. / 保持反例拒绝。
- [ ] Compare isolated and grouped results, record first failing assertion. / 核对 31 和 21 项原名及重命名。
- [ ] Correct the proven layer only. Use component checks after canonicalization, verified FFmpeg + rustc and metadata, explicit per-instance trust and token manager, distinguish simulated refusal and authorized receipt. / 不放宽真实策略。
- [ ] Rebuild and repeat singles, groups and concurrent controls, require no unexplained behavior changes. / 新旧程序分别留哈希。
- [ ] Per independent cause `git commit -m "$CAUSE" -- "${VERIFIED_PATHS[@]}"`. / 按因果分提交。

### Task 7 · Integration evidence / 集成与交付

**Files:** new `qa/mode_round3/verify.py`, `qa/test_mode_round3.py`, `docs/superpowers/runs/2026-12-16-mode-recovery/README.md`, `docs/reference/{FEATURE_LOCATOR,DESKTOP_SHELL,SANDBOX}.md`.

**Interfaces:** `python qa/mode_round3/verify.py RUN_DIR` returns nonzero on missing coverage, unexpected failures or mismatched digests. / 清单与脚本同交付。

- [ ] `test_missing_shard`, `test_wrong_digest`, `test_replaced_plugin` require rejection of dropped test, mismatched asset and reused approval. / 旧租约、已派发请求和新发现分别验证。
- [ ] `python -B -m unittest discover -s qa -p test_mode_round3.py` prove negative cases first. / 记录失败。
- [ ] Verify actual `--list`, `--ignored --list`, exit status, digests and clock domains. Run all design §4 historical pairs and seven suites, including release 1+5 then 8 or 16 AB/BA pairs, 32 frozen labels, native Desktop, old records across clients, plugin swap, Linux Shell and `cargo test --locked --workspace --no-fail-fast`, docs and helpers separately. / 覆盖 Panel、TUI、R10、接线、性能与三种代码口径。
- [ ] Run verifier and `git diff --check`. Publish bilingual counts, confidence intervals, failures and limits. Independent branch review, regression per finding, rerun affected suites. / 未验证项单列，不宣称达标。
- [ ] `git add qa/mode_round3 qa/test_mode_round3.py docs/superpowers/runs/2026-12-16-mode-recovery` then commit those paths and updated references only. / 仅本地提交。
