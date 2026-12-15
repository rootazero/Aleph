# Zahir 第十轮原版到达实验 / Stock Arrival Study Phase 1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 只改变预排读取时点，检验同一方案能否在 P0/P1 通过支持、独立验证和双尾 A/A。Determine whether one schedule qualifies on stock in both conditions.

**Architecture:** 独立 R10 测量入口复用 R9 的无状态原语。Immutable cohorts feed an offline history judge, exact selection and a separate replay. A terminal stop still leads to stock acceptance and reporting.

**Tech Stack:** macOS arm64, Rust/Cargo 1.99.1, Python 3.14.2, websockets 16.0, tree-sitter 0.25.2, tree-sitter-rust 0.24.2, unittest, Fraction, SHA-256.

**Spec:** [批准的设计 / Approved design](../specs/2026-12-15-zahir-arrival-distribution-design.md) at 721a788c2cf927b43ef3b88108c684489fa593e7. Read together with the [任务 / brief](../prompts/2026-12-15-zahir-arrival-distribution.md), [R9 §§1–11](../prompts/2026-12-15-zahir-gateway-value-reuse.md) and [R9 T10](2026-12-15-zahir-gateway-value-reuse-r9-phase1.md). This plan awaits confirmation.

## Global Constraints

- 确认计划后由同一写入者使用 executing-plans 和 TDD。Only in `.worktrees/zahir-arrival-distribution` on `codex/zahir-arrival-distribution` from 0ab30f43a670b6e4883afa134bd06345eb3be177. No main changes, merge, push, external traffic, production edits, dependency changes, E or new approvals inferred from old runs.
- Rust Core 保持状态、授权、所有权、事务、发布、锁序与错误语义。Keep Capability, hosts, Panel, Search, Channel, persistence, caches, threads, protocol and B/C/D unchanged. English comments, bilingual docs, Chinese communication. DeepSeek Flash only if used.
- 无插桩原版固定 SHA-256 d76a851b7c1fe9746daf40a439fb2c824ca88f46592c3664df4fdb278cb41b25. Separate diagnostic 2c6f429ed2ad7425aa758ebbc76803ef6302b6319ef50ee669caf585f2cde1e1. Locked release opt 3, 64 codegen units, incremental false, serde_json 1.0.154 alloc/default/float_roundtrip/raw_value/std, 8 Tokio workers, 268435456 B server stack, nice 0. No compilation during timing. No old data, test doubles or exploratory PIDs in qualification.
- 两条件、五向量、所有次序、门槛及事故规则严格遵守设计 §§2–6。Sequential fresh processes, private short HOME, ALEPH_HOME, TMPDIR, state, ports and verified signed local fixtures. R9 remains byte-replayable. No relabel, retune, silent fallback or sample replacement.

## Review Focus

1. 负偏移与半纳秒舍入跨越预热边界仍须连续 / No phase reset or double rounding (T1).
2. 伪造新目录、重签旧数据仍须拒绝 / Renamed evidence must fail even when locally resealed (T2, T8).
3. 握手缺主体 ID 时禁止把运行 UUID 当授权 / Never fabricate principal or permission from capture identity (T3).
4. 同连接响应顺序与跨连接完成顺序不同 / Reorder by planned identifiers for windows, defer attribution through drain (T4, T5).
5. 双臂同向漂移或两项迟发分别通过 / Detect shared drift and disjoint late-arrival successes (T7).

---

## 执行约定与文件 / Execution and files

在独立工作树根运行，后续命令复用同一组变量。Run only after confirmation. L is the private sibling, B the immutable R9 archive. Select a fresh numbered R once, log the path outside R and resume that exact root only via a verified predecessor. No new root to bypass a failed experiment.

~~~sh
umask 077
W=$PWD
L=$W-lab
B=$(dirname "$W")/zahir-gateway-value-reuse-lab
R=$L/phase1-01
Q=scripts/zahir_arrival
P=scripts/zahir_gateway_value_reuse
PY=$L/py/bin/python3
export PYTHONDONTWRITEBYTECODE=1 PYTHONPATH="$W/$Q:$W/$P:$W/qa/channels:$W/qa"
~~~

T1–T9 在 Q 下新建同名模块和 test_ 前缀的单测。Read P/service.py, records9.py, ledger.py, history.py, statistics9.py, campaign.py and replay.py before changing the corresponding boundary. Keep P immutable. Use distinct R10 module names. The file map follows the data flow.

| 单元 / Unit | 职责 / Responsibility |
|---|---|
| schedule10.py, seals10.py | 冻结时间表及阶段身份 / timing and lineage |
| capture10.py, ledger10.py | 实服记录、授权、因果归属 / live evidence and history |
| support10.py, select10.py, calibration10.py | 构成、共同选择、独立校准 / exact decision functions |
| campaign10.py, replay10.py | 状态转换与异地复算 / stage runner and portable replay |
| R/development, R/stages, R/regression, R/qa, R/reviews | 红绿记录、原始组、失败、终审 / evidence only |
| docs/superpowers/runs/YYYY-MM-DD-zahir-arrival-distribution.md, docs/reference/ARCHITECTURE.md, docs/reference/FEATURE_LOCATOR.md | 按实际交付日期唯一命名，双语报告与定位 / dated report and references |

每个测试类用 unittest.TestCase，异步用 IsolatedAsyncioTestCase。The snippets below are methods or assertions in the named test, with fixture setup specified in the same task. Test-only builders use deterministic synthetic fixtures in that test module, never a registered root. Capture commands, stdout/stderr, exit code, UTC times, environment and input hashes under L/development before registration, copy into R/development at registration. A missing module alone is insufficient red evidence. Create only the named interface stub if needed, demonstrate the wrong behavior, then implement. Use ValueError for invalid inputs, structured verdicts for valid evidence. Preserve failures. For T1–T9 use the following shell functions from W. Each commit contains only its two files.

~~~sh
check_unit() { "$PY" -B -m unittest -v "test_$1"; }
commit_unit() {
  git add -- "$Q/$1.py" "$Q/test_$1.py" &&
  git diff --cached --check -- "$Q/$1.py" "$Q/test_$1.py" &&
  git commit -m "test(zahir): $2" -- "$Q/$1.py" "$Q/test_$1.py"
}
~~~

Data contract / 数据约定。Use integer ns and integer counts, exact Fraction internally. Serialize rational values as reduced [numerator,denominator] with positive denominator, k keyed by canonical signed decimal strings. Hash actual raw bytes, serialize derived records deterministically in UTF-8, sort object keys only. Keep array order. Each arm dict carries stage, condition (0 or 128), vector (0–4 or null), label, pass index, logical pair, attempt, identity, evidence digest, writes and reads. Each read stores round, socket, id, write, plan, enqueue, start, returned, received, end, write_start, write_end, k, backlog, length, resolution and links to raw frame and batch proof. Keep warm-ups. A decision dict has status, reasons and metrics. Invalid input blocks all further acquisition. Never treat exit zero alone as a semantic pass. Keep run logs outside sealed inputs during verification. Use an explicit environment allowlist for service processes without inherited credentials.

数据流 / Data flow. T3 returns manifest, inventory, configuration snapshots, raw frames, events, schedule, resources, launch and exit. T4 joins frames and assignments on (run, socket, id) and read.write to the associated write ID. Keep write fields null in readonly, read arrays empty in estimate. T5 windows are keyed full, first, last, prefix. Each metric carries counts, both ESS values, p, in_flight, after, lag_rate, lag_p95_ns and per-clock/mix quantiles. T6 select returns status, winner, weights, scores, reasons and references to the winner's four arms. T8 adds predecessor digests, T per condition and registered vector to form the frozen object. T6 validate and T7 calibrate consume that object with verified arm references. Pairs map condition to five ordered (A1,A2) tuples. Use the same decisions on capture and replay, with independent numerical cross-checks in T9.

### Task 1: 时间表与进程次序 / Schedule and launch order

**Files:** Create `$Q/schedule10.py`, test `$Q/test_schedule10.py`.

**Interfaces:** Consumes design §3. Produces `period(ns: list[int]) -> int`, `slots(origin: int, t: int, vector: int, mode: str) -> list[dict]`, `order(stage: str) -> list[tuple]` (vector or None, condition, pass or pair, label).

- [ ] **Step 1: 红例 / Red** Write `test_continuous_grid` and the mutations in Step 3 before implementation.

~~~python
self.assertEqual(period([99]*5 + [100]*15 + [101]*15), 100)
a = slots(500_000_000, 100_000_000, 0, 'natural')
self.assertEqual(len(a), 1620)
self.assertEqual(a[0]['plan'], 490_000_000)
self.assertEqual(next(x['plan'] for x in a if x['round']==5 and x['socket']==1), 2_099_000_000)
s = order('selection')
self.assertEqual([x[:2] for x in s[10:]], [x[:2] for x in reversed(s[:10])])
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit schedule10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 按设计 §3 原样录入五向量。Use integer Fraction and round ties-to-even once at each prescribed boundary. Exclude exactly five of 35 writes. Reuse service.schedule for delay (4, 60 ms) and estimate (35, 100 ms). Natural, sync and readonly use 405 rounds and R9 frame IDs. Stable ties, offsets and spacing per spec. Assert all 5×3 readers, every offset 40 times per reader over full and 20 per half, exact order with V0(01)…V4(01), P1/P0/P0/P1 validation and alternating A/A. Reject invalid IDs and lengths.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit schedule10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit schedule10 'freeze open-loop arrival schedules'`.

### Task 2: 封存边界 / Evidence chain

**Files:** Create `$Q/seals10.py`, test `$Q/test_seals10.py`.

**Interfaces:** Consumes records9.file_hash(path), records9.parse(raw). Produces `seal(root: Path, previous: str, expected: set[str]) -> str`, `verify(root: Path, previous: str, expected: set[str], digest: str) -> None`, `claim(seen: dict, arm: dict) -> None`.

- [ ] **Step 1: 红例 / Red** Write `test_resealed_swap` and the mutations in Step 3 before implementation.

~~~python
h = seal(root, prior, {'frames'})
verify(root, prior, {'frames'}, h)
(root/'frames').write_bytes(b'changed')
with self.assertRaises(ValueError): verify(root, prior, {'frames'}, h)
claim(seen, arm)
with self.assertRaises(ValueError): claim(seen, dict(arm, label='A2'))
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit seals10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 临时 root 仅含 frames，prior 为固定 64 位十六进制测试根，seen 初始为空。Derive expected paths and labels from the registered order and outcome, never trust the listing itself. Exclusive creation, relative POSIX paths, independent external roots, strict JSON types and duplicates. Test links, traversal, extra files, missing attempts, digest substitution, repeated PID, boot/start identity, UUID and reused raw evidence with renamed labels. Preserve partial stages as blocked.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit seals10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit seals10 'bind acquisition to verified predecessors'`.

### Task 3: 实服记录 / Stock acquisition

**Files:** Create `$Q/capture10.py`, test `$Q/test_capture10.py`.

**Interfaces:** Consumes T1 slots, service.dispatch, service.inventory, records9.check_frame and T2 seals. Produces `async capture(spec: dict, out: Path) -> None`, `read(root: Path, spec: dict) -> dict`, `authority(run: dict) -> list[dict]`.

- [ ] **Step 1: 红例 / Red** Write `test_no_fabricated_principal` and the mutations in Step 3 before implementation.

~~~python
self.assertEqual(len(authority(run)), 4)
self.assertIsNone(authority(run)[0]['principal_id'])
self.assertEqual(authority(run)[0]['role'], 'operator')
run['inventory']['roles'][1]['socket'] = 0
with self.assertRaises(ValueError): authority(run)
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit capture10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 用四个 authorized=true 的 operator 握手和前后四视图构造合成 run。Adapt service.capture and records9.read_run in Q with a distinct r10-v1 envelope, leaving R9 intact. Follow design P1/P3 and R9 fixture configuration. Preserve socket identity, endpoint, role evidence, scope derivation, raw bytes, state versions, event and process clocks, PID/start/boot, loaded binary, hashes, resources and launch config. No extra timed observations. Regenerate slots from verified spec. Test fake sockets with idle writer notifications, send failure, 20 s timeout, swapped IDs, changed scope or authorization, duplicate keys, invalid clock order, altered raw trace, PID/priority and counts. Check teardown even on partial capture.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit capture10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit capture10 'capture and verify independent stock sockets'`.

### Task 4: 排空后归属 / Post-drain history

**Files:** Create `$Q/ledger10.py`, test `$Q/test_ledger10.py`.

**Interfaces:** Consumes T3 read and ledger.receipt, vector, snapshots, history.judge(ledger, budget=1_000_000). Produces `prove(run: dict, budget: int = 1_000_000) -> dict` (verdict, assignments, witness, conflicts), `analyze(root: Path, spec: dict) -> dict` returning a verified arm only on unique.

- [ ] **Step 1: 红例 / Red** Write `test_drained_history` and the mutations in Step 3 before implementation.

~~~python
self.assertEqual(prove(delayed)['verdict'], 'unique')
self.assertTrue({-3,3} <= {a['k'] for a in prove(delayed)['assignments']})
self.assertEqual(prove(gap)['verdict'], 'unknown')
self.assertEqual(judge(cycle)['verdict'], 'violation')
with self.assertRaises(ValueError): prove(noop)
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit ledger10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 以四轮 delay、末锚点多一次推进、整体成环及正式槽 noop 为夹具。Pass the synthetic cycle directly to history.judge. Never admit synthetic ledgers on the capture path. Use R9 history model for synthetic DAGs and reproduce ledger.live checks with T1 slots. Independently verify exact bodies, raw receipts, ordered 1,000 rows, snapshots, cursor, trace, diff and persisted config. Apply P2 counts, maintain ordinal from post-99 anchor, inferred flag, FIFO and ±ε bounds. Check every read including warm-ups. Validate reads seen before ACK after drain. Require unchanged no-write anchor, no k there. Compare small histories with test_history.oracle, include budget exhaustion, duplicate events, repeated values, post-commit stale, future, mixed, missing, restart, concurrent rollback/recovery and ambiguous historical 21. Never map invalid evidence to an environmental retry.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit ledger10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit ledger10 'prove same-process stock histories'`.

### Task 5: 分层与窗口 / Weighted windows

**Files:** Create `$Q/support10.py`, test `$Q/test_support10.py`.

**Interfaces:** Consumes T4 arm, statistics9.quantile(rows, weights, q), ess(counts, weights). Produces `windows(arm: dict) -> dict`, `support(counts: dict, weights: dict, half: bool) -> bool`, `metrics(arm: dict, weights: dict) -> dict` with full, first, last, prefix windows.

- [ ] **Step 1: 红例 / Red** Write `test_boundaries` and the mutations in Step 3 before implementation.

~~~python
for n, b, ok in [(1200,253,False),(1200,254,True),(600,126,False),(600,127,True)]:
    for x in (b,n-b):
        self.assertEqual(support({-1:n-x,0:x}, HALF, n==600), ok)
self.assertTrue(support({-1:600,0:540,1:60}, HALF, False))
self.assertEqual(quantile([(-1,2),(0,8),(1,99)], HALF, F(99,100)), 8)
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit support10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 从 statistics9 导入 HALF 和 Fraction 别名 F。按 round/socket 排序，5–204、205–404，前 100 仅描述。Exact ≥60/30 counts and ≥800/400 ESS on each weight domain, full union check independent of HALF. Report per-k, offset, socket, half, prefixes, lag, backlog, overlap, planned and actual p50/95/99, writing trend, load and resources per §§4–5. Test shuffled completion, third layer, missing prefix, tied weighted ranks, 2ε edges, in-flight 119/120 and after 59/60 per half, >1 ms strictly, no-write and sync separately.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit support10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit support10 'enforce exact support and overlap'`.

### Task 6: 共同方案与验证 / Winner and holdout

**Files:** Create `$Q/select10.py`, test `$Q/test_select10.py`.

**Interfaces:** Consumes T5 metrics. Produces `select(arms: list[dict]) -> dict`, `validate(frozen: dict, held: list[dict]) -> dict`, `comparable(left: dict, right: dict) -> bool` on full-window lag summaries.

- [ ] **Step 1: 红例 / Red** Write `test_winner_and_drift` and the mutations in Step 3 before implementation.

~~~python
f = select(equal)
self.assertEqual(f['winner'], 0)
self.assertEqual(f['weights'][128][0], F(1,2))
self.assertEqual(validate(f, good)['status'], 'pass')
self.assertEqual(validate(f, drift)['status'], 'stop')
self.assertEqual(select(empty_eligible)['status'], 'stop')
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit select10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 构建 20 个独立合成臂，先各半 600/600、代表性合格、相同迟发，再单独改变各项。Freeze condition-specific counts/2400 before testing both arms in every cell. Check 20%/10% floors and exact ≤10 pp cross-process ranges per required window and within-process half differences for current and in-flight. Require both full lag gaps ≤5 pp and ≤1 ms on each specified comparison. Rank by negative minimum of 24 exact ESS ratios, maximum within-condition full p range, total absolute V0 distance, ID. Test all tie levels, tails permuted, per-condition disagreement, unsupported union, empty eligible, invalid evidence halting whole contest. Verify four held arms cumulatively, both against both selection runs plus each other within condition. Log signed score difference. A new layer, 61/600 drift or lag failure stops, no fallback. Apply these checks incrementally to each holdout prefix, distinguishing incomplete from pass.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit select10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit select10 'freeze one schedule and reject failed holdouts'`.

### Task 7: 独立噪声 / Independent noise

**Files:** Create `$Q/calibration10.py`, test `$Q/test_calibration10.py`.

**Interfaces:** Consumes T5 metrics, T6 comparable, statistics9.draw(), stable(ratios). Produces `calibrate(frozen: dict, held: list[dict], pairs: dict) -> dict` with per-cell ratios, noise, intervals and reasons.

- [ ] **Step 1: 红例 / Red** Write `test_joint_veto` and the mutations in Step 3 before implementation.

~~~python
self.assertEqual(len(draw()[0]), 10_000)
self.assertTrue(stable([F(21,20)]*3+[F(11,10),F(6,5)]))
self.assertEqual(calibrate(f, held, balanced)['status'], 'pass')
for case in (split_lag, common_drift, last_tail):
    self.assertEqual(calibrate(f, held, case)['status'], 'stop')
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit calibration10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 每条件五对，baseline 合成各对等值。Construct split_lag with separate rate/p95 failures in different pairs so only 3/5 jointly pass, common_drift with both labels +11% last vs first, last_tail with only P1 all-strata last-half p99 median +6%. Before noise require unique identities and cumulative support/representation/drift. Use label ratios A₂/A₁ independent of physical order. Check design §5 all 36 windows, 4/5 inclusive 10%, median absolute deviation from unity ≤5%, both median-ratio differences ≤0.05, each label median absolute half drift ≤10%, zero denominator rejection. Preserve 12 full noise values only on success. Record raw five ratios, leave-one-out ranges and 10,000 common whole-pair draws with ranks 250/9750, seed 20261215 reset per stage, P0 then P1. Test parity reversal and a one-ns boundary violation.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit calibration10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit calibration10 'gate all labeled stock pairs'`.

### Task 8: 阶段准入 / Campaign state machine

**Files:** Create `$Q/campaign10.py`, test `$Q/test_campaign10.py`.

**Interfaces:** Consumes T1–T7 plus campaign.monitoring(path), environment(series). Produces `advance(root: Path, stage: str, lab: Path) -> int`, `retry(attempt: int, reasons: set[str], valid: bool) -> bool`. CLI in T10.

- [ ] **Step 1: 红例 / Red** Write `test_no_preview` and the mutations in Step 3 before implementation.

~~~python
with self.assertRaises(ValueError): advance(unfrozen, 'holdout', lab)
with self.assertRaises(ValueError): advance(failed, 'aa', lab)
launcher.assert_not_called()
self.assertTrue(retry(1, {'swap'}, True))
self.assertFalse(retry(2, {'swap'}, True))
self.assertFalse(retry(0, {'swap'}, False))
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit campaign10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 在临时目录模拟未封存和已失败前序，mock 本模块的 capture。Implement strict sequence register, controls, estimate, selection, freeze, holdout, validated, aa, eligibility, using explicit expected arm IDs. Register from W at the committed T9 HEAD. Require zero production, lockfile, submodule and legacy-tool diff from the launch pin. Use L/baseline/server, L/combined-build/server and hash-verified provider copies in L/helper-target/release. Check signatures and stage fresh fixture trees. Never launch against an archived HOME. Freeze T1 vectors, T2 expected paths and test/control recipes as stage inputs. No implicit stage creation on read. Return 0 complete, 2 scientific stop, CLI 1 invalid/error with failed evidence retained. On each launch and replay verify T2 roots, source, roles, environment, prior outcomes and no future samples. Stop holdout at first failed process. No retry outside A/A. For A/A only, original attempt 0 plus at most two immediate same-order whole-pair repeats. Only verified compile contention, increasing swapouts, pressure 4 or documented nice/worker/stack mismatch with otherwise valid data qualify. Test version-only probes, absent pressure, slow outlier, wrong binary, early files, forged order, interrupted partial stage and attempt exhaustion. Separate regression path works after any stop.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit campaign10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit campaign10 'block cross-stage contamination and retries'`.

### Task 9: 可搬迁复算 / Portable replay

**Files:** Create `$Q/replay10.py`, test `$Q/test_replay10.py`.

**Interfaces:** Consumes T1–T8 offline functions without live capture. Produces `replay(root: Path, roots: Path, out: Path) -> int` and CLI `replay10.py --root DIR --roots FILE --out NEW`.

- [ ] **Step 1: 红例 / Red** Write `test_relocated_replay` and the mutations in Step 3 before implementation.

~~~python
self.assertEqual(replay(moved, roots, fresh), 0)
self.assertEqual((fresh/'decision.json').read_bytes(), expected)
with self.assertRaises(ValueError): replay(tampered, roots, other)
with self.assertRaises(ValueError): replay(moved, roots, fresh)
~~~

- [ ] **Step 2: 验红 / Verify red** Run `check_unit replay10`. Require a failure on the claimed behavior.
- [ ] **Step 3: 实现 / Implement** 对全通过、选参空集、验证半途停止和失败重试各建小型原始夹具。Use full expected counts in acceptance tests. No original filesystem paths, imports from lab or service launches. Read raw frames and registered inputs, reconstruct outcomes, timing, per-arm ledger, selection, holdout, rejected attempts, calibration and tables from scratch. Store binaries, fixture manifests and source hashes as relative evidence or content-addressed copies. Never require paths recorded in launch logs to exist. Use separate roots for regression and auxiliary evidence. A faithful stopped replay returns 0 with decision stop, missing proof of stop fails. Compare bytes for every deterministic table including missing states and expected file set. Independently cross-check weighted CDF by exact mass accumulation and nearest ranks. Keep R7–R9 original replays including three unknown reads. Test stale root, fake pass stored over failed gate, path escape, old r9-v1 campaign and pre-existing output.
- [ ] **Step 4: 验绿 / Verify green** Run `check_unit replay10`. Require nonzero tests, OK and no skips.
- [ ] **Step 5: 提交 / Commit** Run `commit_unit replay10 'regenerate evidence from sealed bytes'`.

### Task 10: 登记与分批执行 / Register and acquire

**Files:** R/stages/{register,controls,estimate,selection,freeze,holdout,validated,aa,eligibility}, L/phase1-01.roots.json, R/development. **Interfaces:** T8 CLI `"$PY" -B "$Q/campaign10.py" --root "$R" --stage STAGE --lab "$L"`; roots file is R plus .roots.json outside it. Run one stage per command. Inspect exit and sealed decision before the next step. Only 0 with complete verified predecessor permits continuation. On 1 or 2 go to T11, preserve the failed stage, never resume acquisition past a stop. If the seal is corrupt, log the command and last verified predecessor outside the failed tree. Replay must reject corruption. T11 and T12 cannot promote a blocked run.

- [ ] 确认 W、HEAD、main 双向差、工具版本、嵌套仓库和原始证据。Run `git status -sb && git submodule status && git rev-list --left-right --count main...origin/main` and `(cd "$L" && shasum -a 256 -c PRECHOICE.sha256)`. Expect clean task tree, matching gitlinks, 1,208 OK. Record drift. Reverify design-review/SHA256SUMS, build flags, features, signed binaries, isolated fixtures and disk. Block mismatches.
- [ ] Run `"$PY" -B -m unittest discover -s "$Q" -p 'test_*.py' -v` and separately the same command with P. Expect nonempty green suites, including 22 R9 tests. Reproduce brief §2 in a fresh output, all three root hashes before checks, historical table and attribution diffs empty. Preserve original command logs and rerun the six old Core checkers expecting six exit 1 results.
- [ ] **register** 独占新 R。Bind exact HEAD, clean tree, spec and plan hashes, input and test manifests, identities, executable, fixture recipes, environment sampler, schedule generation, controls, ordering, gates, seed and runner. Persist seal externally before controls. Reject any old raw input as a new arm.
- [ ] **controls** 用新私有路径复做设计 §2 P1–P3。Adapt only verified copies of L/exploration fixture, spike, remap, inventory and role checks inside the registered control recipe, with all inputs hashed at registration. Preserve 0/128/128/0 and reverse, 1/16, remaps, separate observed startup control, role denial and revocation. Check all views, confirmed same mount applied ≥ target, Search bypass, 1,000 actual rows, every status and digest. Force four delayed rounds in P0,P1,P1,P0 with ±3 observed and unique assignment, including old 21 counterexample replay separately. No timed run until complete.
- [ ] **estimate** P0 then P1. Verify 35 effective writes each, seal both T and regenerate candidate schedules before the first selection process.
- [ ] **selection** T1 顺序逐一执行，20 fresh processes, 24,000 measured reads, 8,000 writes. Retain every attempted schedule, including individually ineligible ones. Stop immediately on integrity, identity, environment or attribution failure.
- [ ] **freeze** 验证 T6 轨迹、候选并集、正有理权重、胜者及全部门槛。Empty set → stop. Check external digest before any holdout process exists.
- [ ] **holdout** P1,P0,P0,P1, at most 4,800 reads and 1,600 writes. Verify each arrival history and compare each process before launching another. Block replacement and preview.
- [ ] **validated** 独立复算 T6 并封存通过凭据。Require unchanged T, vector and weights, verify signed margin and cross-stage comparisons before A/A.
- [ ] **aa** acquire five alternating paired blocks per design §3, fixed labels, both conditions, 24,000 accepted reads and 8,000 writes when complete. Track attempts separately. No noise inspection before all eligibility checks.
- [ ] **eligibility** T7 逐格复算。Save all 36 verdicts or explicit missing states. Even full success enables only a later separate proposal after T11–12. No E work.

### Task 11: 无条件验收 / Unconditional stock acceptance

**Files:** R/regression, R/qa, R/aux, R/secondary. **Interfaces:** T3 capture, T4 prove, T9 replay and approved design §6, R9 T10. Use independent logs for every command with both streams, start/end, exact binary hash, names, ignores, status and environment. Continue independent checks after failures. Never convert known failure to pass.

- [ ] 最终检出先按下列两组分别执行。Save a copy of each exact binary before the next build, run each checker even on abort. Compare baseline 22,196/3/45 and default SIGABRT, both checker 1. Require no unexplained regression. Isolate each failure and compare default/8 MiB, private HOME, case-sensitive short TMPDIR, SUN_LEN, EOF, binding/poison, Runtime event and database I/O on the same executable. Record untested platforms.

~~~sh
mkdir "$R/regression"
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=8 >"$R/regression/eight.out" 2>"$R/regression/eight.err"
"$PY" -B scripts/check_core_regressions.py core "$R/regression/eight.out" --platform macOS
env -u RUST_MIN_STACK -u RUST_TEST_THREADS cargo test --locked -p alephcore --lib >"$R/regression/default.out" 2>"$R/regression/default.err"
"$PY" -B scripts/check_core_regressions.py core "$R/regression/default.out" --platform macOS
~~~

- [ ] 重跑 R9 §6 专项、L/checks/*.cmd 和 L/isolate.sh 所列非空筛选，使用新输出路径。Verify 116 historical Python tests plus R9 and R10, parser versions, both wiring audits and `cargo fmt --all -- --check`. Run `cargo test --locked -p aleph-mcp-provider -- --test-threads=1` and `cargo test --locked -p alephcore --example zahir_projection_probe` (baseline 102 plus 1 ignored doctest and 8 passes). Run `cargo clippy --locked -p alephcore --lib --tests` and the same for aleph-mcp-provider. Preserve warnings and exits.
- [ ] 各补丁在独立副本执行 git apply --check、实际应用、反向检查、核验新增文件与 hunk、强制重编及非空探针。Cover L/patch-check ten sets and three extra Channel probes, plain before diagnostic. Confirm matching source features and no instrumented production. Complete all builds before timed controls.
- [ ] 按 R9 §§3–4、T10 全矩阵运行。Channel 0/1/16/128, Search empty/1/100/1,000, change classes, concurrent discovery, trace both ways, nested/small/error RPC, direct/persistent counts, leases, rollback, diagnostic CPU/allocation/destruction. Each auxiliary cell ≥5+30, p99 maximum at 30. Separate fresh sync and readonly per condition 5+400 using sealed T and winner or V0 if none. If T unavailable report blocked, never estimate a replacement. Preserve no-write notifications. Compare fresh V0 and selected natural arms only where observed.
- [ ] 执行 [R8 实服命令 / service commands](2026-12-15-zahir-gateway-response.md) lines 300–311 using new trusted fixtures and outputs. Include joint classic WS/Web v1/IPC, role rotation, nonce, rebind, replay denial, idempotency hit/conflict, Voice 1,048,575/1,048,576 B accepted and +1 too_large, signed Webhook, Feishu, network live and bind, legacy receipt and dual project completed/history visibility. Verify nested exits and raw mutations, preserve failures, no assertion changes.

### Task 12: 独立复算、双路终审与交付 / Replay, reviews and handoff

**Files:** R/reviews, R/SHA256SUMS, dated run and both reference documents above. **Interfaces:** T9 CLI, source and outcomes from T10–11.

- [ ] 用另一完整独立检出及固定子模块，另建空 OUT。Run `"$PY" -B scripts/zahir_arrival/replay10.py --root "$R" --roots "$R.roots.json" --out "$OUT"` twice with separate new outputs, reset PYTHONPATH to the new checkout, remove access to the original working path from replay inputs. Require exit 0, identical decisions and `diff -qr` empty between each deterministic table tree and originals. Verify independent derivation, including rejected attempts, regressions, auxiliary records and stop states.
- [ ] 按任务 §8 和 R9 §8 全部 16 问编写双语报告。Lead with selection, per-process full and split support, independent validation, noise cells, drift, counterexamples and E eligibility. Include unexecuted stages and reasons, unknowns, causal limits, all first failures, excluded groups, commands, hashes, reviews, versions and main drift. Update architecture and locator only for verified facts. Refresh scoped Graphify in isolation and check edges against current source.
- [ ] 对确切 diff 和报告并行做两路只读终审。Protocol/authorization/transaction/lifecycle and performance/statistics/causality/selection bias. Archive both and dispositions, verify each against original evidence. Fix supported problems and rerun affected checks without changing frozen criteria or reusing evidence for new eligibility.
- [ ] 封存相对路径清单，根哈希单独保存。Use a fresh process for `(cd "$R" && shasum -a 256 -c SHA256SUMS)` and independently repeat T9 table verification. Exclude the manifest itself. Keep report commit identity outside self-referential hashes.
- [ ] 按路径提交并核对最终状态。Set REPORT to the actual dated run path. Run `git add -- "$REPORT" docs/reference/ARCHITECTURE.md docs/reference/FEATURE_LOCATOR.md` then `git commit -m 'docs(zahir): report stock arrival decision and limitations' -- "$REPORT" docs/reference/ARCHITECTURE.md docs/reference/FEATURE_LOCATOR.md`. Verify clean task status, `git diff --check 0ab30f43a670b6e4883afa134bd06345eb3be177 HEAD` and classify all file and line changes into production (zero), tests, tools/diagnostics and docs. Retain local worktree and branch. Stop before E regardless of results.
