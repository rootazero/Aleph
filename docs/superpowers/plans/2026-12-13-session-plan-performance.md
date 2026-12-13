# Session checklist performance Implementation Plan / 会话清单性能实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
> 主负责人逐项实施、集成和验收。测量、持久化与分发、最终分支交给不同的独立审阅者。 / The lead implements, integrates and verifies. Use separate reviewers for measurement, persistence and delivery, and the final branch.

**Goal:** 缩短千项首次写入和重连等待，保护短清单与输入。 / Reduce first-write and reconnect waits at 1,000 items while protecting short lists and input.

**Architecture:** 保持 Core 权威，仅在同一请求内消除实测冗余。独立校准和无探针验证决定是否保留。 / Core owns state. Remove measured duplication within one request. Calibrate independently and qualify uninstrumented builds.

**Tech Stack:** Rust, Cargo release, Python unittest, WebSocket, Desktop IPC, NSH, Playwright, tmux.

**Spec:** [已批准的方案 A / Approved design A](../specs/2026-12-13-session-plan-performance-design.md) · [原始交接 / Handoff](../prompts/2026-12-13-session-plan-performance.md)

## Global Constraints

- B = `c5d9751621f0a4a272c134e2a583de9490da075c` in `../session-plan-perf-control`. C = `codex/session-plan-performance`. Historical A = `f43154b5c9` only in another new control tree. / B 不动，C 独立提交，A 单独报告。
- 每树独立设置 `CARGO_TARGET_DIR="$PWD/target"`、`TMPDIR="$PWD/target/tmp"`，证据写 C 的 `target/investigation/` 新目录。仅 macOS IPC 可用 `/tmp` 私有短目录。 / Separate targets and profiles. Only the macOS IPC endpoint needs a private short path. No shared build output, merge, push or raw data commits.
- 不动主仓、其他工作树和进程。采样串行，记录负载，保留失败与未测项。 / Leave unrelated work untouched. Serialize sampling, record load and retain failures and gaps.
- 不变更协议、事务、授权、持久化格式、限流和 UI 交互。任何改变这些边界的方案须另行批准。 / Preserve protocol, transaction, authority, storage, limits and UI semantics. No cross-request cache.
- 以下脚本路径相对 `qa/session_plan/`，运行命令相对候选树根。`$OUT` 是该次全新的证据目录。 / Script names below are relative to `qa/session_plan/`. Run commands from C. Use a fresh `$OUT` for every run.

## Review Focus

1. 两侧同时漏掉整组或最后阶段仍应失败。 / Reject symmetric omissions, including the last phase on both sides.
2. 相同的错误历史不能证明转存结果正确。 / Identical incorrect reads after a spill must fail independent validation.
3. 同一 PID、旧二进制或顺序错记会使配对无效。 / Reject process reuse across sides, stale builds and misreported order.
4. 文件内容不变不能掩盖重新绑定或目录别名。 / Byte equality must not suppress rebinding or alias-owner delivery.
5. 旧行残留、迟到终态和半帧不能作为可见成功。 / Stale rows, late terminal frames and truncated frames must not count as success.

---

### Task 1: 实验清单与统计 / Experiment manifest and statistics

**Files** · `measure.py`, new `paired.py`, `test_measure.py`, `check.sh`, `.github/workflows/aleph-core-ci.yml`.

**Interfaces** · `paired.schedule_groups() -> list[tuple[int, str, str]]` returns process group, launch-first side and execution-first side per pair. `validate(rows: list[dict], manifest: dict) -> None` checks the ordered log. `estimate(pairs: list[dict], metric: str) -> dict` returns relative median, interval, differences, stratified wins and leave-one-group results. 保留 `compare(samples, trials)` 的无序汇总能力，正式入口先验原始序列。 / Validate chronology before the existing order-independent summary.

- [ ] 在 `test_measure.py` 加 `test_grid_rejects_symmetric_loss` 和 `test_balanced_orders`。 / Drop both final pairs, a phase, duplicate a row and swap two launches separately. Assert each fails and each order cell has five pairs.

```python
self.assertEqual(sorted(Counter((launch, first) for _, launch, first in schedule_groups()).values()), [5]*4)
with self.assertRaises(ValueError):
    validate([r for r in rows if r['phase'] != 'reconnect_history'], manifest)
```

- [ ] 运行 `python3 -B -m unittest discover -s qa/session_plan -p 'test_measure.py'`，记录新测试失败。 / Capture red before implementation.
- [ ] 落盘批次、工作负载、阶段、两种顺序、组、配对、侧、试次和输入摘要。 / Persist the expected grid first. Record actual launches and start order independently. Reject unexpected rows, incomplete warm-ups and failed batches for qualification. Retain errors in denominators.
- [ ] 实现最近秩 p50/p95/p99、分层成对重抽 10,000 次、种子 20261213 和双侧 95% 区间。 / Resample pairs within launch × execution strata. `test_constant_difference` requires 100 → 90 to yield `[-0.1, -0.1]`. `test_group_reversal` must reject a leave-one-group sign reversal. Treat zero baselines separately as absolute deltas.
- [ ] 将不依赖实服的单测加入 `check.sh`，核对工作流已有调用，显式阻止零命中。 / Run the named unit tests through the existing CI entry, checking nonzero counts. Re-run the red command to green and commit `test: reject incomplete session plan comparisons`.

### Task 2: 写入与恢复证据 / Write and recovery evidence

**Files** · `run.py`, `live.py`, `measure.py`, `test_measure.py`, `test_live.py`, `selection_probe.rs`.

**Interfaces** · Keep `turn(url, script, actions, marker, frames, key=None)` compatible. Extend `write_samples(fixture, trials, *, only=None, restore=False, workload='first', recovery='legacy')` to yield rows for task 1. `verify_plan(expected: dict | None, actual: dict | None) -> None` checks all wire fields. / 保留原调用和时钟，增加独立预期。

- [ ] `test_spill_rejects_same_wrong_history` 用两次相同的错号历史，`test_same_session_changes` 用相同、改动、清空。 / Prove false verification and exercise same-session changes.

```python
expected = snapshots()['1000']
wrong = dict(expected, items=[dict(i, number=1) for i in expected['items']])
with self.assertRaises(ValueError):
    verify_plan(expected, wrong)
```

- [ ] 运行任务 1 单测记录失败。 / Record red. Ensure the empty case distinguishes an explicit empty receipt from history `null`.
- [ ] 在 `run.py` 与 `live.py` 使用本树 `TMPDIR` 存放配置、数据库和临时文件，macOS 仅为服务 IPC 分配私有短目录。 / Use a checkout-local profile and a separate private macOS socket directory. `test_profile_isolation` must verify distinct homes and endpoint paths, directory ownership and cleanup after a failed boot. Reuse this launcher for activity and UI fixtures. Never relax the Core check.
- [ ] 记录输入摘要、会话唯一性、运行及工具 ID、版本和真实结束帧字节。 / Preserve start-to-end timing. Verify spills from independent input and event evidence. In a separate diagnostic capture payload sizes for events, history and spilled files plus call counts. Do not add subscribers or extra reads to the primary write window.
- [ ] 分批实现 `first`、`identical`、`changed` 和 `legacy`、`first_read`。 / Match prefixes and binding counts. Give first recovery no pre-read. Keep the original spill pre-read on the legacy path. Check stable stamps on no-op and advancing stamps on edits. Use a later authorized event as a barrier for non-delivery assertions.
- [ ] 在两侧执行 `cargo build --locked --release -p alephcore --bin aleph-server -p aleph-tui --bin aleph-tui`。 / Bind each artifact to a clean source revision, lockfile, flags, toolchain and SHA-256. Reject mismatched binaries and shared PIDs in `test_provenance`. Run the selection probe in a separate job, recording actual implementation and batch means.
- [ ] 运行 `SESSION_PLAN_SERVER=target/release/aleph-server SESSION_PLAN_RELEASE_TEST=1 python3 -B -m unittest discover -s qa/session_plan -p 'test_*.py'`。 / Require passing live and unit tests with no missing required cases. Commit `test: distinguish spilled receipts and first history reads`.

### Task 3: 真实交互与校准 / Visible interactions and calibration

**Files** · `terminal_latency.py`, `views.py`, `panel.cjs`, `measure.py`, `paired.py`, `test_measure.py`, new `experiment.py`.

**Interfaces** · `experiment.py --base PATH --candidate PATH --mode control|candidate --out DIR` orchestrates two batches and writes `manifest.json`, `observations.jsonl` and `summary.json`. Candidate mode requires `--control DIR`. `calibrate(batches: list[dict]) -> dict` emits per-path margins. / 控制批次另写 `margins.json` 并校验来源。

- [ ] `test_stale_row_is_not_visible` 要求旧标题与旧编号即使仍在屏幕也不通过。`test_frozen_margin` 用两批区间验证边界。 / Require the expected new row and frozen limits.

```python
self.assertEqual(calibrate([{'write': [-.03, .02]}, {'write': [-.01, .04]}])['write'], .04)
```

- [ ] 先运行任务 1 的单测捕获失败，再增加屏幕状态与样本匹配。 / Capture red, then time input echo, submit-to-row and reconnect-to-row independently. Keep the six-item control, add 1,000 items, and record polling resolution and timeouts. Verify drafts, active number and new title on real screens.
- [ ] 使用 `test_measure.py` 验证 `test_zero_baseline_uses_absolute_delta`，为零字节、零次分配的对照保留单位，不报告无限倍数。 / Require a 0 → 3 byte change to report +3 B and no ratio.
- [ ] 固定四组独立服务，每组五对，组内交替，预热与负载相同。 / Collect process CPU, peak RSS and I/O deltas by group with matched controls. Measure allocations separately under equal instrumentation. Commit `test: calibrate paired checklist experiments` after passing unit and smoke tests.
- [ ] 由独立审阅者复核脚本、原始样本和故障注入。 / Obtain a complete measurement review, address findings with red/green tests and recheck before formal sampling. The earlier timed-out review is partial.
- [ ] 执行 `python3 -B qa/session_plan/experiment.py --base ../session-plan-perf-control --candidate ../session-plan-perf-control --mode control --out "$OUT"`。 / Run two 20 × 30 control batches per side for isolated 1,000 first, then matched guards for 0, 1, 4, 5, 100, 1,000, all done and objective only. Separate mixed stress. Check 2,400 write plus reconnect observations per primary batch, no errors, four order strata. Freeze maximum absolute control interval endpoints, scripts and digests before any B/C comparison.

### Task 4: 归因与单项候选 / Attribution and isolated candidates

**Files** · Temporary instrumented copies of `src/builtin_tools/scratchpad.rs`, `src/builtin_tools/scratchpad/{commit,version}.rs`, `src/builtin_tools/scratchpad_registry.rs`, `src/memory/scratchpad/manager.rs`, `src/memory/scratchpad/manager/numbering.rs`, `src/gateway/handlers/chat.rs`, `src/gateway/execution_engine/event_drain.rs` and `src/gateway/server/connection/`. Save a reproducible diagnostic patch and driver under `qa/session_plan/`. / 探针仅在本轮额外隔离树，默认构建零探针。

**Interfaces** · Emit per-stage records `(run, session, tool, revision, parent, stage, count, wall_ns, self_ns, alloc_count, alloc_bytes, bytes)` to local evidence. Preserve all public API signatures. / 同步子阶段可扣除，异步交叠单独报告。

- [ ] 在 `qa/session_plan/test_measure.py` 以人工构造的嵌套与并行区间先测分析器 `qa/session_plan/stages.py` 的 `exclusive_ns(parent: tuple[int, int], children: list[tuple[int, int]]) -> int`。 / In `test_stage_overlap`, assert `self_ns == 40` for a 100 ns parent with child spans `[10,50]` and `[40,70]`. Separate concurrent tasks, lock wait and hold. Reject unmatched spans. Record red then green.
- [ ] 对照开关，逐段核对设计表中的解析、编号、格式化、写盘、绑定、owners、快照、转存、发布与恢复。 / Measure probe perturbation. Match plan-free and plan-bearing histories. Run `python3 -B qa/chat_session_activity.py target/release/aleph-server "$OUT/activity"` on B and C. Preserve `/rename Activity` failures separately from plan reads. Commit the reproducible diagnostics only.
- [ ] 按耗时排序，先证伪再写一个候选。 / Predeclare one attacked path and expected reduction. Test binding-count scaling and alias identity before directory changes, payload shares before transport changes. If no measurable redundancy exists, report that outcome.
- [ ] 在相应 Rust 模块加最小行为测试，先复现缺陷或验证等价性。 / For reuse check `assert_eq!(ScratchpadManager::decode(&document)?, snapshot)` across duplicates, Unicode, legacy numbering, ellipses and no-ops. For rebinding check same bytes still publish to the new session and aliases observe real edits. Test cancellation, rollback, concurrent writes and stale recovery. Run `cargo test --locked -p alephcore --lib scratchpad` and verify named cases.
- [ ] 每个候选单独提交，重建无探针 C。 / For each commit run task 3 with `--candidate . --mode candidate --control "$CONTROL"` in a fresh directory. Both batches must beat `−ε` at the upper confidence bound on the attacked path, favor C in both orders and survive group removal. Require no repeatable material regression elsewhere. Repeat one matched batch for ambiguity. Save diff and results and `git revert --no-edit "$CANDIDATE_SHA"` on failure.
- [ ] 持久化与分发独立审查，修复后重测。 / Recheck both paths together, including short lists, input, visible recovery, tails and resource guards. Revert unsupported production changes. Compare historical A separately using identical supported paths. No production delta is a valid negative result.

### Task 5: 双通道验收和交付 / Dual-channel acceptance and delivery

**Files** · `check.sh`, `views.py`, `live.py`, `recovery.py`, `deletion.py`, `docs/reference/{FEATURE_LOCATOR,GATEWAY,TRANSCRIPT_RENDERING,SUBSYSTEM_ROUTING}.md`, new `docs/superpowers/runs/2026-12-13-session-plan-performance.md`.

**Interfaces** · Consume task 3 reports and raw logs. `delivery.sha256` covers local evidence. / 原始日志不入库。

- [ ] 在 `test_live.py` 运行 `test_partial_frame_fails`，注入声明 182 B、正文 0 B，断言失败并记录长度、阶段和时间。 / Reproduce first. Preserve frame and terminal-version checks through every round. Never turn the failed attempt into success by retrying.
- [ ] 在各自树内构建 B 与 C，使用 C 的夹具验两套二进制，并在各自目录运行库测试。 / Build in each tree and point C's harness at each executable. Run library suites in their respective trees. 使用 `bash qa/session_plan/check.sh`、任务 2 的发布测试、`cargo test --locked -p aleph-client --lib`、`cargo test --locked -p shared-ui-logic --features panel --lib`、`cargo test --locked -p aleph-tui --lib`、`cargo test --locked -p aleph-protocol --lib`、`cargo test --locked -p aleph-nsh-shell --lib --features tsx-panel` 和 `cargo test --locked -p alephcore --lib -- scratchpad session_projector session_activity event_admission plan_discovery plan_history`。 / Verify nonzero counts, exact historical tests and no new failures against B.
- [ ] 按[前轮构建步骤](../runs/2026-12-13-session-task-capability.md)准备原生与 Web，运行 `nsh test interfaces/panel --junit "$OUT/panel.xml"` 和 `node --test interfaces/panel/web/host.test.mjs interfaces/panel/modules/nebulaViewport.test.mjs`。 / Match all five historical names from the design. Run the following in isolated profiles with free ports and retain each exit status. `qa/plan_handoff/run.sh` resolves the debug binary. Record that build separately and exclude it from release measurements. / 交接脚本默认取 debug 二进制，单列功能结果，不计入发布性能。

```bash
export NODE_PATH="$PWD/target/view-tools/node_modules"
python3 -B qa/session_plan/run.py --case live --root . --out "$OUT/live"
python3 -B qa/session_plan/deletion.py --server target/release/aleph-server
python3 -B qa/session_plan/recovery.py --server target/release/aleph-server --tui target/release/aleph-tui --out "$OUT/recovery"
python3 -B qa/session_plan/run.py --case views --root . --out "$OUT/views"
for mode in handoff deny floor; do
  mkdir -p "$OUT/$mode"
  QA_ROOT="$OUT/$mode" KEEP=1 bash qa/plan_handoff/run.sh "$mode"
done
```

- [ ] 核对同一 Core 原生 IPC 与 Web/TUI Gateway 的 6 → 7 → 0、权限、丢终态、重启、窄屏、双语、键鼠、草稿与跨会话未读。 / Check concurrent sends, independent drafts and unread receipts, no early acknowledgement, and no resurrection after deletion, alongside the full design matrix. Run `web-tui` if locked and native after unlock. Keep incomplete gates open and document platform limits.
- [ ] 按现役源码校对索引和契约，双语报告列阶段、参考项目、历史 76 路径和实际分类增减、候选 SHA 与撤回、噪声、风险和证据位置。 / Correct only verified documentation drift. Commit `docs: report session checklist performance evidence`.
- [ ] 新审阅者复核 B 到最终 C，逐项固化问题并复测受影响结果。 / Review the full branch independently, fix and rerun affected gates. Verify `shasum -a 256 -c delivery.sha256` from the evidence directory, `git diff --check c5d9751621..HEAD` and `git status -sb` in both trees. Report actual results, unresolved failures and unverified platforms.
