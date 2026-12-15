# Gateway 原版实服校准 / Gateway Stock Calibration Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 从同次无插桩实服原始记录证明每次 Search 读取的批次归属，独立校准两个常驻目录条件的双尾。Prove batch attribution from each uninstrumented run and calibrate both tails under two resident catalogs.

**Architecture:** Rust Core 保持原样。Python 在服务外分别采集、核验、重建历史、计算配对统计。A separate tiny exhaustive oracle audits the history solver. Replay uses immutable inputs and a fresh output directory, independent of live processes or the original worktree.

**Tech Stack:** Rust/Cargo 1.99.1, Cargo.lock, Python 3.14.2, websockets 16.0, unittest, macOS APFS. 模式测试另用 tree-sitter 0.25.2 和 tree-sitter-rust 0.24.2。No production dependencies.

**Spec:** [已批准设计 / Approved design](../specs/2026-12-15-zahir-gateway-value-reuse-r9-design.md) · [完整任务 / Full task](../prompts/2026-12-15-zahir-gateway-value-reuse.md). 2026-12-15 首次批准仅涵盖设计。**本计划待确认。** Confirm this plan before TDD, pilot or calibration. Use superpowers:executing-plans with a single writer. Only independent reviews use read-only agents. No E in this plan.

## Global Constraints / 全局约束

- 基线 `15aa5d6f7e860067140fcd7d584723334064ccff`，已批准文档提交 `75169a2a2b18600a2961f63a5dc6b8c510e03639`。Pin the source, nested gitlinks, flags and hashes from the design. Compare every later production input against this tree. Never move to a drifting main, merge or push.
- 仅操作 `codex/zahir-gateway-value-reuse` 及其私有实验目录。Fresh private HOME, separate ALEPH_HOME, TMPDIR, loopback ports, signed fixtures and isolated targets. No external Search, platform traffic or real secrets. Short user-owned HOME outside temporary grants. Keep raw data outside both Cargo targets and tracked files.
- 使用 `release --locked -j 8`，opt-level 3, incremental false, 64 codegen units. 8 Tokio workers, `RUST_MIN_STACK=268435456`, default priority for servers. Formal timing uses the uninstrumented A executable only. Finish builds before timing. Diagnostic PID evidence never repairs a stock run.
- P0/P1 = 0/128 个正式配置、已绑定已发布、禁用的本地 Webhook。Preserve service, 19 types, authorization, publication and confirmations. No fallback to 1/16, historical hosts or other endpoints after a failed gate.
- 四条授权经典 WS，同一 Operator 可见域。连接 0 发起写入，连接 1、2、3 各读一次。1,000 distinct Search backends, prewrite 99, alternate 100/101 across warm-up and measurement without resetting. Each scheduled write changes every row. One `capabilities.describe` per reader for `aleph/search/providers`. Keep all natural reads.
- 任何明确正确性错误立即停止实验，冻结现场。Missing evidence, new unsupported strata, failed stability, timeouts or missing reads block E. Finish applicable stock verification and reporting. No retry for any of those cases. Only documented environmental exclusions permit two whole-pair retries.
- 按最小可验收单元提交，英文代码注释、双语文档。Every path below is worktree-relative unless rooted in B. Changes to policy, transactions, lock order, observation load or approved gates require renewed review. No production edits.

## Review Focus / 审阅重点

1. T1 — 重用 PID 或跨运行替换 RSS 文件，即使行数不变也必须拒绝。Reject recycled identities and crossed resource logs.
2. T2 — 慢发送时先收到回复，允许接收早于 send 返回。A timestamp tie or delayed return cannot invent a causal edge.
3. T3 — 相同内容再次出现或跨过无关全局版本时，拒绝按整数填空。A repeated value or revision gap needs independent attribution.
4. T4 — 两读分别合法，合起来不可能，必须输出冲突见证。Detect a global cycle despite individually plausible snapshots.
5. T5 — 恰在经验分布跳点或最低支持量边界时不可浮点误判。Use exact mass at a CDF step and inclusive support thresholds.

---

## 文件、命令与交接 / File map and execution contract

从工作树根运行。B 为现有私有证据目录，R 为确认后新建且拒绝覆盖的阶段目录。确认后、T1 前执行 `mkdir -m 700 "$R" && mkdir -m 700 "$R/development"`，拒绝复用旧目录。Use a clean interpreter with the approved versions. The recorded private interpreter is a local convenience. Replay with another checkout supplies its own `PY` and explicit paths.

```sh
W=$(pwd -P)
B="$W-lab"
R="$B/phase1-01"
Q=scripts/zahir_gateway_value_reuse
PY="$(head -1 "$B/short")/python/bin/python3"
export PYTHONDONTWRITEBYTECODE=1
umask 077
```

新建 `scripts/zahir_gateway_value_reuse/`。以下表格和任务的文件名均相对此目录。Each task owns its named module and corresponding `test_*.py`. Use sibling imports as in `scripts/zahir_gateway_response/`. Reuse its strict JSON parsing, frame checks, wire mutations, inventory helpers and diagnostic union calculation where contracts match. Keep old scripts and old failure semantics intact. Never import the adjacent-only classifier into the new verdict path.

| 任务 / Task | 新文件 / New files | 责任 / Contract |
|---|---|---|
| T1 | `records9.py`, `test_records9.py` | r9-v1 记录、时钟及进程校验 / capture integrity |
| T2 | `service.py`, `test_service.py` | 连接、夹具、到达及库存 / launch and capture |
| T3 | `ledger.py`, `test_ledger.py` | 有效提交及快照 / commit evidence |
| T4 | `history.py`, `test_history.py` | 全历史判定和测试专用穷举 / solver and test-only oracle |
| T5 | `statistics9.py`, `test_statistics9.py` | 分层、双尾与配对 / distributions and paired gates |
| T6 | `campaign.py`, `test_campaign.py` | 试点、冻结、排除及阶段依赖 / admission and execution |
| T7 | `replay.py`, `test_replay.py`, `check.sh` | 可迁移回放、历史对照 / portable replay |
| T8–T10 | `B/phase1-01/`, `docs/superpowers/runs/` | 实验、分支决定及报告 / execution, decision and review |

每项测试使用 `unittest.TestCase`。断言片段中 `self` 为测试实例，测试输入由同模块测试内构造，不依赖实验目录。Each test group must first run against the prior implementation and fail for the intended reason. A missing new public entry is a valid first red. Then demonstrate the negative case reaches the intended check, including mutations on otherwise valid inputs. Record command, stdout, stderr, exit, count, source and hashes in R. Zero discovered cases fail. Stage and commit only the named files, even when other paths are staged.

### Task 1: 原始记录可信性 / Authenticate the input to replay

**Files:** `records9.py`, `test_records9.py`. Avoid shadowing round eight’s `records` module. **Interfaces:** `read_run(root: Path) -> dict`, `check_frame(frame: dict, run: dict) -> None`. Invalid evidence raises `ValueError` with a stable field name. Output keys `manifest, schedule, frames, resources, inventory, config` are the sole input to T3.

- [ ] 先写 `test_crossed_rss`、`test_mutated_frame`。Create two valid synthetic runs with the same PID, distinct boot UUIDs and binary hashes. Substitute the resource file, then independently alter a reader, clock, length, hash, key, ID, cursor, row, ACK sequence, early write or plan slot. Assert `with self.assertRaisesRegex(ValueError, 'identity'): read_run(crossed)` and exact field errors on each mutation. Keep one legitimate late frame.
- [ ] 红灯 / Red. `"$PY" -B -m unittest discover -s "$Q" -p test_records9.py -v` must fail on the missing checks.
- [ ] 实现 `r9-v1`。Use `manifest.json`, `schedule.jsonl`, `frames.jsonl.gz`, `resources.jsonl`, `inventory.json`, `config/` and `exit.json` with relative paths and byte hashes. Cross-check OS start identity, server executable SHA, PID, boot UUID, resource identity, role epoch, socket, request ID and planned write. Keep raw requests, events and exact reply bytes, ordered IDs, complete version vectors, state and owner evidence, per-row digests, cursor, lengths, errors and all timings. Verify requests against a regenerated plan. Reject duplicate JSON keys, nonfinite values, missing/extra frames and inconsistent clocks. Persist temporary partial files on failure.
- [ ] 绿灯 / Green. Repeat the red command. Require all mutations rejected, valid input replayed, nonzero tests and exit 0.
- [ ] 提交 / Commit. `git add -- "$Q/records9.py" "$Q/test_records9.py" && git commit -m 'test(zahir): validate revision nine raw evidence' -- "$Q/records9.py" "$Q/test_records9.py"`.

### Task 2: 可控服务与开放到达 / Stock fixture and open-loop arrivals

**Files:** `service.py`, `test_service.py`. **Interfaces:** `schedule(epoch_ns: int, t_ns: int, rounds: int, mode: str) -> list[dict]`, `async capture(spec: dict, out: Path) -> None`. Capture writes T1 files. Spec keys `phase, condition, pair, label, attempt, mode, server, fixture, schedule, seed`. Use separate schedule IDs for T estimation and controls.

- [ ] 写 `test_independent_arrivals`，用阻塞首写的假传输和可控单调时钟核对第 2 轮仍发起。Assert `self.assertEqual(len(schedule(10**9, 40_000_000, 405, 'natural')), 1620)` and first offsets `[-4_000_000, 34_000_000, 40_800_000]`. `test_reply_before_send_return` accepts a full reply while send still waits. `test_inventory_mismatch` rejects configuration-only instances, missing bindings, altered order or a Member socket.
- [ ] 红灯 / Red. `"$PY" -B -m unittest discover -s "$Q" -p test_service.py -v`. Expect missing capture or incorrect ordering.
- [ ] 实现时间表。Integer nanoseconds, round ties to even once. Use interval `max(3T,80 ms)`, zero-based `(round + [0,3,7][reader]) mod 10` over `[−10,5,40,85,96,99,100,102,110,150]` percent. The epoch leaves room for the earliest negative offset. Five warm-up rounds followed continuously by 400 measured rounds. Synchronous sets all offsets to zero. Read-only keeps reader times and omits writes. Never wait for a previous response to schedule the next operation.
- [ ] 实现采集。Adapt the proven lab launch and scope checks into checkout code without importing B. Four FIFO send queues, one receiver per socket, register pending IDs before send. Timestamp planned, enqueue, send invocation, send return, full receive and parse completion on one monotonic clock. Time through full parsing including duplicate detection. Defer expensive row proofs and hashing beyond timing, record backlog and never discard outstanding requests. Record resolution. Separate late scheduling from in-flight delay. No per-read observation RPC. Preserve error and cancellation traces, shutdown only owned processes.
- [ ] 盘点前后逐连接验证四种视图。Require Operator and default visibility, full 1,040/1,168 rows, 1,000 ordered Search rows, Channel instance subset 0/128, matching list, service and 19 types. Preserve original frames. Only four documented tool rows may permute across processes, matched by identity. Check startup bindings, generation, ownership, expiry and authority using the design's independent controlled fixture evidence. Never infer a stock generation from a different PID. Verify raw bytes against each request's actual ID and validated trace. Cursor and row versions are distinct.
- [ ] 绿灯 / Green. Repeat T2 tests. Confirm every reader sees every offset 40 times in measured rounds, all 1,200 slots retained, and tied timestamps impose no extra order.
- [ ] 提交 / Commit. `git add -- "$Q/service.py" "$Q/test_service.py" && git commit -m 'test(zahir): capture four authorized sockets on a frozen clock' -- "$Q/service.py" "$Q/test_service.py"`.

### Task 3: 真实版本账本 / Prove effective commits

**Files:** `ledger.py`, `test_ledger.py`. **Interfaces:** consumes T1 `read_run`. `build_ledger(run: dict) -> dict` returns `anchor, operations, batches, reads, edges, unknown, contradictions`. A batch includes actual commit ordinal, request identity, evidence refs, ordered row vector and digest. Preserve unresolved alternatives for T4.

- [ ] 写 `test_gap_and_repeat`。Anchor revision 12, two effective writes with final 15 and no gap witness. Assert `self.assertTrue(build_ledger(gap)['unknown'])`. With final 14 and all required witnesses assert `self.assertEqual([b['ordinal'] for b in build_ledger(proven)['batches']], [0,1,2])`. `test_retained_rows` verifies a one-row change keeps every other original revision. Include same content at later revisions, failed refresh, retained-only delta, noop, rollback, exhausted revision and restart.
- [ ] 红灯 / Red. `"$PY" -B -m unittest discover -s "$Q" -p test_ledger.py -v`. Expect unresolved evidence incorrectly accepted or missing builder.
- [ ] 以预写 99 后的完整读取为锚点 0，全请求排空后再次取证。Check 405 writes including warm-up. Trace the exact persisted diff, live Search receipt, complete effective input, FIFO dispatch and checked revision assignment along the spec's source chain. Prove an effective full replacement for every alternating write. Only then may final minus anchor equal to effective count certify consecutive assignment. Missing proof, unexplained increments or background reloads prevent induction. Preserve explicit independent witnesses for jumps. Never identify commits by alternating value, ACK order, cursor, round or diff alone.
- [ ] 区分提交、发布、确认和可见区间。Model requests, role epochs, per-socket order, real-time constraints and sparse deltas. Verify proof of no advance on failure/noop. Model withdrawal after persistence separately. Attach a complete expected ordered descriptor and status vector to each possible snapshot. Unknown evidence cannot become an invented intermediate revision.
- [ ] 绿灯 / Green. Repeat the T3 command. Require a distinct cause for ambiguous gap, no advancement, mixed rows, collision and wrong authorization generation.
- [ ] 提交 / Commit. `git add -- "$Q/ledger.py" "$Q/test_ledger.py" && git commit -m 'test(zahir): derive effective Search commits from same-run evidence' -- "$Q/ledger.py" "$Q/test_ledger.py"`.

### Task 4: 独立穷举与全局判定 / Whole-history validation

**Files:** `history.py`, `test_history.py`. **Interfaces:** `judge(ledger: dict) -> dict` returns `verdict, witness, conflicts, assignments, strata`. Verdict strings `unique`, `unknown`, `violation`. `oracle(case: dict) -> dict` lives only in the test module. Assignments key by run, socket and read ID.

- [ ] 先用测试专用 `itertools.permutations` 独立枚举最多 3 写、3 读的小历史。Replay each real-time-consistent ordering against a plain state model, without calling production ledger, graph or matching helpers. For all generated cases assert `self.assertEqual(judge(case)['verdict'], oracle(case)['verdict'])` and compare complete possible assignments, ignoring irrelevant ties.
- [ ] 写 `test_cross_round`，已证批次 1 对关联提交 3 得 `self.assertEqual(result['strata'], {-2: 1})`。Add successor k=+1, deeper backlog, identical values in distinct generations, reordered ACK, stale after confirmation, future, mixed batch, dropped row, colliding writers, recovery, duplicate event and authorization revocation. `test_cycle` uses two same-socket reads first seeing a later state then regressing with no legal intervening operation. Assert violation with conflict edges. Unordered observations alone must stay ambiguous.
- [ ] 红灯 / Red. `"$PY" -B -m unittest discover -s "$Q" -p test_history.py -v`. Check expected failure on the first counterexample.
- [ ] 建立严格先后边，仅当两个时间区间各向外扩一刻度后仍分离。A confirmed visible write before a read bounds it below. A write starting after read completion cannot explain it. Match only complete batches. Insert each read after its visible batch and before the next visible update. For a proven single writer use ordered constraints and propagate read-after-read bounds. For competing writers search feasible orders with pruning and cycle witnesses. At 1,000,000 expanded branch states return unknown with counter and residual alternatives, never accept a partial solution.
- [ ] 已证矛盾或完整历史无解判违规，证据不全或必要归属有分歧判未知。For unique, retain a legal witness and evidence excluding other material assignments. Compute k from actual ordinals, with separate counts per k, backlog length and original planned association. Do not merge sparse bins.
- [ ] 绿灯 / Green. Repeat T4 tests. Require exact oracle agreement, no missing cases and no guessed verdict on budget exhaustion.
- [ ] 提交 / Commit. `git add -- "$Q/history.py" "$Q/test_history.py" && git commit -m 'test(zahir): prove history verdicts against an exhaustive oracle' -- "$Q/history.py" "$Q/test_history.py"`.

### Task 5: 冻结构成与 A/A 统计 / Lock distributions and noise gates

**Files:** `statistics9.py`, `test_statistics9.py`. **Interfaces:** `freeze(pilots: list[dict]) -> dict` for one condition, `quantile(rows: list[tuple[int,int]], weights: dict[int,Fraction] | None, q: Fraction) -> int` for (k, ns), `calibrate(pairs: list[tuple[dict,dict]], weights: dict, indices: list[list[int]]) -> dict`. Input arms combine T1 timings and unique T4 assignments. Output includes `eligible, reasons, endpoints, support, arrival, noise`.

- [ ] 写 `test_cdf_step`。With `half={-1:Fraction(1,2),0:Fraction(1,2)}` assert `self.assertEqual(quantile([(-1,10),(0,100)],half,Fraction(1,2)),10)`. `test_support` checks 29/30 per half, 59/60 full, effective count 399/400 and 799/800, missing pilot layer, new k and pair-label swaps. `test_noise_boundary` checks equality at 5% and 10%, one versus two outlying pairs, shared drift and a single failed p99 endpoint. `test_arrival_joint` rejects two separate sets of four passing pairs whose intersection is only three.
- [ ] 红灯 / Red. `"$PY" -B -m unittest discover -s "$Q" -p test_statistics9.py -v`. Expect failing boundary cases.
- [ ] 每条件取两个独立试点的共同支持，每个实际 k 的权重为合并计数除以 2,400。Natural is untrimmed nearest rank. Adjacent uses −1/0 halves. All-strata uses exact frozen rational weights. Use the smallest observed time reaching q in the weighted empirical CDF. Report natural, both fixed mixes and every stratum. Require both pilot processes and each subsequent arm to cover all required layers. Per layer ≥30 per half, ≥60 full. Each fixed mix requires `1/Σ(w²/n)` ≥400 per half and ≥800 full. Missing first-100 strata are descriptive unknowns. Do not apply adjacent support to no-write or synchronous controls.
- [ ] 根据 `A₂/A₁` 分别统计每条件、尾、构成的完整 400、前 200 和后 200。Require median absolute deviation from 1 ≤0.05 and ≥4/5 within 0.10 on each slice. Absolute difference of paired median ratios ≤0.05 for first 200 versus 400 and first versus last half. For each label median absolute within-process half ratio deviation ≤0.10. Full-window paired absolute late-rate gap ≤5 percentage points and late p95 gap ≤1 ms in the same ≥4/5 pairs, using >1 ms late across all 1,200 reads. No directional wins for A/A.
- [ ] 保存每进程、配对、合并的两时钟 p50/p95/p99、前 100、分层支持、资源、范围和留一结果。Use send-to-full-parse for admission and scheduled-to-parse as a parallel report. Freeze full noise by endpoint. Reset Python `Random(20261215)` per stage, draw 10,000 resamples of whole pairs with replacement for P0 then P1, shared indices across tails and compositions in each condition. Nearest-rank 2.5% and 97.5% interval for medians. Never pool requests for inference. Second noise group and final improvement decisions belong to a separately approved phase.
- [ ] 绿灯 / Green. Repeat T5 tests. Check exact inclusive boundaries and deterministic bytes in two fresh interpreters.
- [ ] 提交 / Commit. `git add -- "$Q/statistics9.py" "$Q/test_statistics9.py" && git commit -m 'test(zahir): enforce support and paired stock stability' -- "$Q/statistics9.py" "$Q/test_statistics9.py"`.

### Task 6: 阶段和停止控制 / Enforce stage transitions

**Files:** `campaign.py`, `test_campaign.py`. **Interfaces:** `advance(root: Path, stage: str, lab: Path, server: Path, fixture: Path) -> int` calls T2→T1→T3→T4→T5. CLI `campaign.py STAGE --root R --lab B --server FILE --fixture DIR`. Exit 0 passes the named stage, 2 records an evidence stop, 1 records a correctness or infrastructure failure. No E command.

- [ ] 写 `test_blocked_stage` 和 `test_exclusions`。Run against synthetic receipts and a fake capture. Assert `self.assertEqual(advance(root,'aa',lab,server,fixture),2)` without a valid freeze. Alter a frozen hash, reuse a PID, inject swap growth plus a missed request, or corrupt one arm. Assert no replacement samples. For environmental noise alone assert `self.assertEqual(attempts,[0,1,2])` with both arms preserved each time. Verify a cargo version query alone never triggers exclusion.
- [ ] 红灯 / Red. `"$PY" -B -m unittest discover -s "$Q" -p test_campaign.py -v`. Expect missing stage guard.
- [ ] 只允许 `register → controls → pilot → freeze → aa`。Every stage writes to an exclusive directory, checks predecessor manifest and exit, saves exact command and immutable outcome. Validate hashes, process IDs, resource logs and correctness before environmental classification. Persist all stopped and excluded attempts. New PID and start identity per arm across phases. No arm reuse. Reject mixed conditions or missing end anchors. Record failed groups before exiting.
- [ ] 使用本机进程采样、优先级、内存压力和换出计数。Capture before/during/after and preserve raw samples, timestamps, sampling intervals, gaps and command classifications. Exclude an entire pair for observed competing compilation, rising swapouts, critical OS pressure or incomparable process settings. Reject missing identity or pressure evidence outright. Version probes must be distinguishable from compilation. Never replace late, sparse, uncertain or incorrect histories. A contaminated unpaired preparation stops before freeze. Record unresolved monitoring blind spots.
- [ ] 绿灯 / Green. Repeat T6 tests. Require exact stage order, correct retry units and a stopped run that replays without pretending to be complete.
- [ ] 提交 / Commit. `git add -- "$Q/campaign.py" "$Q/test_campaign.py" && git commit -m 'test(zahir): isolate stock cohorts and preserve blocked runs' -- "$Q/campaign.py" "$Q/test_campaign.py"`.

### Task 7: 可迁移回放 / Portable replay before sampling

**Files:** `replay.py`, `test_replay.py`, `check.sh`. **Interfaces:** `replay(root: Path, out: Path) -> None` recomputes T1–T6 without server access. `historical(archive: Path, out: Path) -> None` uses the sealed 423 frames and original clocks. CLI `replay.py --root R --out NEW` or `--historical ARCHIVE --out NEW`. `sh check.sh` runs tests with `PY`, rejects zero tests and requires the named negative cases.

- [ ] 写 `test_legacy_21`、`test_relocated` 和 `test_forgeries`。Assert `self.assertEqual((row['seen'],row['bounds'],row['verdict']),(21,[21,23],'unknown'))` on a minimal historic fixture. Replay synthetic valid and stopped groups under a different absolute root without live tools. Check duplicate JSON keys, duplicate events, short frames, cross-reader swaps, fake wait, nested double subtraction, negative CPU, wrong cursor and wrong confirmation sequence. Reject altered manifests, path escape, symlinks outside root and existing output directories.
- [ ] 红灯 / Red. `"$PY" -B -m unittest discover -s "$Q" -p test_replay.py -v`. Expect missing historical or relocation checks.
- [ ] 用同一版本化入口重算 `identity.tsv, batches.tsv, reads.tsv, conflicts.json, support.tsv, tails.tsv, arrival.tsv, pairs.tsv, noise.tsv, exclusions.tsv, decision.json`。Preserve original order, exact units, rational weights, per-process and pooled results. Unknown observations remain explicit. Never use recorded verdicts as inputs. For historical records replay the original adjacent failure separately. Recompute ninth-write lag 809,631,192 ns and in-flight 235,855,125 ns, preserve IDs 10043–10045 and original 22/23 expectation. Emit the limited evidence verdict and never retrofit new send timestamps.
- [ ] 绿灯 / Green. `PY="$PY" sh "$Q/check.sh"` must exercise every T1–T7 case. Recompute from a separate checkout or relocated tracked source export twice and require byte-identical tables via `diff -qr`. Run `"$PY" -B "$Q/replay.py" --historical "$W/../zahir-gateway-response-lab/baseline/aaL-4-0-A" --out "$R/development/legacy21"` and check the three unknown verdicts. Run the task's section 10 legacy commands in fresh output roots with all six original manifest digests verified. Require zero historical table differences, including negative tables.
- [ ] 提交 / Commit. `git add -- "$Q/replay.py" "$Q/test_replay.py" "$Q/check.sh" && git commit -m 'test(zahir): replay stock evidence outside its original worktree' -- "$Q/replay.py" "$Q/test_replay.py" "$Q/check.sh"`.

### Task 8: 先证明条件，再冻结试点 / Establish conditions and freeze the pilot

**Files:** `R/register/`, `R/controls/`, `R/pilot/`, `R/freeze/`. **Interfaces:** T6 CLI. Run stages separately. Inspect each receipt before the next. Resolve the private signed fixture and binary from the approved inventory launch record. Verify fixture manifest, codesign, actual executable bytes and source hash before use. Never silently substitute a rebuilt binary.

```sh
SERVER=$("$PY" -c 'import json,sys; print(json.load(open(sys.argv[1]))["args"][0])' "$B/feasible1/0-0/launch.json")
FIXTURE=$(dirname "$(dirname "$(dirname "$SERVER")")")
run_stock_stage() {
  "$PY" -B "$Q/campaign.py" "$1" --root "$R" --lab "$B" --server "$SERVER" --fixture "$FIXTURE"
}
```

- [ ] 核对 `R/development/` 内 T1–T7 的红绿记录。After T7 run `run_stock_stage register`. Check source and executable manifests, historical replays, clean builds, environment record, workload, seed, schedule algorithm, admission rules, clock and timeout settings. Use the prior stock client’s 75 s startup and 20 s per-request response limits plus a 15 s shutdown bound. Record queued requests even before send. Preserve late replies and incomplete records. A watchdog failure blocks the group permanently. Require current binary hash and unchanged production sources. No tuning from subsequent samples.
- [ ] 执行 `run_stock_stage controls`。Run fresh stock starts in 0,128,128,0 order and separate reversed diagnostics. Check per-socket inventory before/after, empty-to-first publication, remapping, concurrent writes, rejection, retry, demotion, deactivation and read after acknowledgement. Confirm mount and applied ≥ target in diagnostics, including covered writes. Split log streams. Verify no external contact. Prove the target exit using independent traces. Exercise deterministic delayed legal backlog and successor, unordered ACK and negative histories outside natural samples. A wrong observed history is a stop, a deliberately mutated negative must be rejected.
- [ ] 执行 `run_stock_stage pilot`。Use a fresh T-estimation process per condition, five warm-up writes and median of 30 actual full writes, even median by mean of middle two. Save both T values, integer schedules and hashes. Then four different processes in P0,P1,P1,P0 order, each 5+400 rounds. Require every measured read and warm-up assignment proven, all post-drain anchors and all 2,400 measured reads per condition. No observation requests in the timed region. Report coverage and lag before looking at paired noise.
- [ ] 执行 `run_stock_stage freeze`。Write `R/freeze/protocol.json` and `SHA256SUMS` covering per-condition timing, weights, support, exact phase order, retry policy, pinned executable, Python and seed. Recompute eligibility from raw data in a fresh process with T7. A failed pilot ends sampling. Missing layers never lead to post hoc binning or a different schedule.

### Task 9: 正式原版配对及分流 / Calibrate stock pairs and branch

**Files:** `R/aa/`, `R/tables/`, `R/decision.json`. **Interfaces:** T6 `aa` writes decisions and expected tables, T7 independently reconstructs them.

- [ ] 仅在 T8 全部通过时执行 `run_stock_stage aa`。Five new process pairs per condition. Odd pairs P0 then P1, A₁ then A₂ within each. Even pairs reverse both orders with labels unchanged. Each arm uses 5+400 rounds. Without exclusions expect 20 distinct service processes, 24,000 formal reads, 8,000 formal writes. Do not borrow from controls or pilot. Save every attempted run even when blocked.
- [ ] 执行 `"$PY" -B "$Q/replay.py" --root "$R" --out "$B/replay-phase1-01"`，再运行 `diff -qr "$R/tables" "$B/replay-phase1-01"`。Require exact tables including stops. Inspect all 12 condition × tail × composition cells, both halves, 200/400 consistency, paired lag, common support, clock skew, resource pressure and all k. A failure in any cell keeps A. Report any missing stage as unexecuted.
- [ ] 全部通过时，仅提交冻结噪声、反证和最小 E 设计供两路只读复审。Request separate approval of E and final service criteria, then write and confirm phase two before any candidate code. Never use this plan to implement E, run a candidate screen, estimate second noise or infer E/A. On any stop proceed to T10 with A. If phase two is authorized, carry T10 into its final verification.

### Task 10: 原版回归、终审和交付 / Stock regression, review and delivery

**Files:** `R/regression/`, `R/qa/`, `R/reviews/`, `R/SHA256SUMS`. On the A-only branch create `docs/superpowers/runs/2026-12-15-zahir-gateway-value-reuse-r9.md` using the actual delivery date if later, update `docs/reference/ARCHITECTURE.md` and `docs/reference/FEATURE_LOCATOR.md`. **Interfaces:** T7 replay and the task's sections 3, 4, 6–8, including the linked round-seven and round-eight acceptance lists.

- [ ] 核对 `B/approval/baseline.md`、`B/retest-A/`、`B/supplement-01/`、`B/controlruns/` 和 `B/lint-A/`。Parallel baseline 22,195/4/45 and default SIGABRT remain separate. Controlled serial 22,197/2/45 failed runtime terminal event and Unix socket length. Same binary short HOME passed the socket case only. Preserve all first failures, isolated outcomes, rejected groups, empty filters and original checker codes.
- [ ] 在最终检出重新执行以下两组。Split output and record each command's status independently, continuing after failures. Use the actual platform. Compare same-binary isolated reruns with a short private HOME and case-sensitive supplementary filesystem. Never relax timeouts or assertions.

```sh
mkdir "$R/regression"
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=8 >"$R/regression/eight.out" 2>"$R/regression/eight.err"
python3 scripts/check_core_regressions.py core "$R/regression/eight.out" --platform macOS
unset RUST_MIN_STACK RUST_TEST_THREADS
cargo test --locked -p alephcore --lib >"$R/regression/default.out" 2>"$R/regression/default.err"
python3 scripts/check_core_regressions.py core "$R/regression/default.out" --platform macOS
```

- [ ] 按任务第六节 的精确命令重跑 Python、MCP、审计、格式和专项。Use `cargo clippy --locked -p alephcore --lib --tests` and the same command with `aleph-mcp-provider`. Audit Capability, ProviderRegistry, OwnershipTree, ProjectionHost, SearchHandle, ChannelRegistry, cross-tree Memory, facade leases, projection example and project directory RPC. Check every diagnostic patch in an isolated clone, plain before staggered diagnostic, including pass3, wire and diagnostic. Verify compiled test names, positive counts, binary SHA and raw output against actual hunks. Retain direct 0/1/N and persisted 0/2/2N controls plus lease and failed-refresh counterexamples.
- [ ] 在独立服务组执行任务第三、四节 辅助矩阵。At least 5 warm-ups and 30 samples per auxiliary cell. Synchronous and read-only controls each require fresh 5+400 processes and separate interpretation. Never use an internal probe or spare cohort to replace a failed primary gate. Exercise 0/1/16/128 channels, empty/1/100/1,000 Search, all listed change classes, concurrent patches and discoveries, small, nested and error RPC, direct and persisted costs. Preserve CPU, RSS, both clocks, allocation and drop boundaries, trace on/off and wait unions. No subtraction of quantiles. Mark unavailable observations unknown.
- [ ] 核对同进程经典 WS、Web v1 与 IPC 的真实方法。Cover operator/member/restricted/unauthorized, nonce and role rotation, rebind, idempotency first/hit/conflict, voice 1,048,575/1,048,576 bytes and +1 denial, signed Webhook replacement, trusted Feishu, live networking, conflict, binding and the legacy mismatch. Run all protocol and log mutations from sections 3–4 before claiming success. Preserve exact raw bytes and failed fixtures.
- [ ] 按实际证据更新双语报告与定位文档，刷新相关 Graphify 并逐项对照源码。Answer the three admission questions and all 16 report questions. Separate observed, unknown and unexecuted results. Count files, additions, deletions and net by production, tests, tools/patches and docs. Record both full SHAs, main drift, nested checkout status, environment, commands, failures, limitations and reproduction paths. Maintain the original branch and worktree.
- [ ] 发起两路独立只读终审，逐条核对处置。Review protocol/authorization/transaction/lifecycle separately from performance/statistics/causality. Include adverse evidence and any unresolved findings. Fix supported issues and rerun affected checks before sealing.
- [ ] 生成相对路径 SHA-256 清单，独立新进程校验全部清单、复算全部表格并核对差异。Require `git diff --check 15aa5d6f7e860067140fcd7d584723334064ccff HEAD`, unchanged production paths and a clean worktree after path-specific documentation commits. Never overwrite `B/APPROVAL.sha256` or its inputs. No merge or push.
