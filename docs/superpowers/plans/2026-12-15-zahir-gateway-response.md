# Zahir 8 Gateway Response Implementation Plan / Gateway 响应实验实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. 主会话是唯一写入者，独立代理只做只读审阅。The parent is the sole writer. Delegate read-only review only.

**Goal:** 在协议与权限完全一致时，验证移动已有 JSON 结果能否降低真实优化服务的双挂载双尾延迟。Test whether moving an owned JSON result reduces both tails on both real service assemblies with identical bytes and authority.

**Architecture:** Rust Core 保留唯一授权与状态。先用 A 证明两种装配和独立噪声，再决定能否进入唯一候选 E。Rust Core owns authority and state. Prove assembly and noise on A before admitting E. Only the post-middleware success envelope may change.

**Tech Stack:** Rust 1.99.1, Cargo --locked, serde_json 1.0.154, Tokio, macOS arm64, Python 3.14.2, websockets. 沿用现有依赖。Reuse existing dependencies.

**Spec:** [已批准的双语设计 / Approved design](../specs/2026-12-15-zahir-gateway-response-design.md) at `f8e9bef4cd60c5cc1201492f2b74a0c27c669059`. 同读[前轮验收清单](../prompts/2026-12-14-zahir-staggered-reads.md)与[前轮报告](../runs/2026-12-14-zahir-staggered-reads.md)。Read both for the inherited regression and evidence requirements.

## Global Constraints / 全局约束

- 已批准隔离装配、条件 E、实服判据。实施前仍需用户确认本计划。Assembly, conditional E and criteria approved. Wait for explicit plan confirmation before executing.
- 固定 A 为 `9121bfd641619fd6eeb683d20d4e26bacf0f5145`。仅在 `.worktrees/zahir-gateway-response` 的 `codex/zahir-gateway-response` 按路径提交。Keep this worktree and branch. No merge, push, shared build, unrelated changes or writes to sealed data.
- 只读 L 为主检出的 `.worktrees/zahir-gateway-response-lab`。新证据在其未封存子目录 `execution-01/`，冲突则选下一编号并记入报告。Use L only as input except for a fresh numbered execution directory X outside the sealed file set. Never write inside L/baseline, L/history, L/tools or the round-seven lab.
- 独立私有 HOME、ALEPH_HOME、TMPDIR、构建目录、持久化、端口与可信目录。短路径权限 0700。Local synthetic data, loopback WS, no external Search, no real secrets. Verify private provider manifests and signatures. Use only Flash if selecting DeepSeek.
- 所有源码副本从 A 或明确保存的候选 diff 重建。所有实验补丁在副本内。Only one possible production diff, in dispatch.rs. No changes to permissions, transaction boundaries, lock order, publication, discovery, dependencies, shared Panel or host semantics. Escalate any necessary expansion separately.
- 每条命令记工作目录、非敏感参数、源码、时间、独立 stdout/stderr 和退出码，包括失败。Hash tools, inputs and outputs. No unbounded retries, selective deletion, synthetic zeros or silent skips. English code comments, bilingual docs, Chinese replies.

## Review Focus / 审阅重点

1. 完全相同的 Search 行掩盖多余的 Gateway 来源。Reject a surplus binding even if filtered bytes match (T2).
2. 写者晚发导致整批落后两轮。Preserve the complete earlier vector and stop qualification without claiming a stale read (T3).
3. PID 重用或并发读者串帧。Reject a reused PID with the wrong launch identity or reader (T3).
4. 一个尾部或固定构成失败。Reject the candidate even if all other cells pass (T4).
5. 缺失 ID、显式 null 结果与无头拒绝混淆。Preserve success bytes and direct errors independently (T6).

---

## File map and control flow / 文件与分支

下文 S 为 `scripts/zahir_gateway_response`，Q 为 `qa/channels`。新文件按首次用到时创建。Do not create unused files on a stopped branch. Python commands run at the worktree root under the isolated environment. 以下脚本是计划交付物。Run scripts below are implementation deliverables. 采用测试驱动开发（TDD），新增断言先红后绿。Run new tests red before green. Set the following names in the private shell. Select a fresh X before creating any outputs.

~~~sh
W=$(git rev-parse --show-toplevel)
A=9121bfd641619fd6eeb683d20d4e26bacf0f5145
S=scripts/zahir_gateway_response
Q=qa/channels
L="$W/../zahir-gateway-response-lab"
P7="$W/../zahir-staggered-reads-lab"
H="$W/../zahir-provider-incremental-lab/evidence"
X="$L/execution-01"
umask 077
~~~

| 位置 / Files | 职责 / Responsibility |
|---|---|
| S/environment.py, S/test_environment.py | 隔离、命令与身份 / Isolation, subprocess records, provenance |
| S/mounts.py, S/test_mounts.py, S/fixture.patch, S/default.patch, S/extra.patch | 夹具预言机、仅启动装配差异和等价检查 / Fixture oracle, startup-only patches and proof |
| S/records.py, S/test_records.py, S/live.py, S/test_live.py | v8 帧校验、负载及时钟 / Versioned capture, workload and validation |
| S/decision.py, S/test_decision.py, S/experiment.py, S/test_experiment.py | 配对推断、登记和停止状态 / Paired inference, registration and stopping |
| S/wire.patch, S/diagnostic.patch, S/test_diagnostic.py, S/diagnostic.py | A 字节预言机、隔离故障、阶段归因 / A byte oracle, faults and stage accounting |
| src/gateway/server/connection/dispatch.rs and dispatch/response_tests.rs | 唯一条件生产改动与 Rust 回归 / Conditional production change and Rust tests |
| S/regression.py, S/test_regression.py, S/replay.py, S/test_replay.py | 回归矩阵、封存与可搬迁回放 / Regression matrix, seals and relocatable replay |
| docs/reference/ARCHITECTURE.md, docs/reference/FEATURE_LOCATOR.md, docs/superpowers/runs/2026-12-15-zahir-gateway-response.md | 架构、定位与结果 / Architecture, lookup and results. If the report starts on a later date use its actual creation date; add a numeric suffix on collision. |

**路径 / Paths**　T1 → T2 → T3 → T4 → T5 → T6 → T7 → T8 → T9 → T10。T2 的等价性反证、T3–T5 的不可校准、T6–T8 的淘汰都转 T9、T10。若 T5 未放行，T6、T7 仅执行原版部分。对失败路径仍执行可独立完成的 A 的日志反例、机制、授权、回归和交付。Never run E after a failed prerequisite. A failed harness test must be diagnosed independently. Record a scientific stop as a tested negative result, never as a passing candidate. If E is withdrawn repeat final verification on A.

每次提交只暂存该任务的明确文件并运行 `git diff --cached --check`。For each task set the shell positional arguments to its exact changed paths and MESSAGE to the indicated commit message. Run `git add -- "$@"`, `git diff --cached --check`, then `git commit -m "$MESSAGE" -- "$@"`. Do not commit experiment binaries, raw data or secrets. Record evidence-only tasks in X/decisions.tsv.

### T1. Freeze the execution environment / 冻结实验环境与原版回归

先核对 A 身份和封存文件，再建立私有运行目录。遇到同名目录或符号链接逃逸即失败。命令退出码、标准输出和错误分别保留。对照与最终版使用完全相同的两组 Core 启动参数。

**Files:** S/environment.py, S/test_environment.py. Read L/base.txt, L/env/host, L/tools/localprobe.py and the approved spec.

**Interfaces:** `create_run(root: Path, tag: str, source: str) -> Path`, `record(out: Path, argv: list[str], env: dict[str, str], cwd: Path) -> int`. 每次启动记录唯一 run ID、PID、进程启动身份与实际可执行文件散列。Record launch identity, PID and executable digest together.

- [ ] **红 / Red**　Add tests before implementing. Use a temporary root, a pre-existing output and an isolated child exiting 7.

~~~python
def test_run_is_exclusive(self):
    create_run(self.root, 'A01', self.sha)
    with self.assertRaises(FileExistsError):
        create_run(self.root, 'A01', self.sha)

def test_exit_preserved(self):
    self.assertEqual(record(self.out, [sys.executable, '-c', 'raise SystemExit(7)'], self.env, self.root), 7)
    self.assertEqual((self.out / 'exit').read_text().strip(), '7')
~~~

- [ ] Run `python3 -B -m unittest discover -s "$S" -p test_environment.py -v`. Confirm a missing implementation failure. 确认测试进入目标接口。
- [ ] **绿 / Green**　Implement the two interfaces. Reject directory traversal and symlink aliases. Use fresh tags, private short paths, isolated Cargo cache and target, installed cargo/rustc in private HOME/.cargo/bin, offline Cargo and RUSTUP_AUTO_INSTALL=0. 继承本轮修正，检查无新 .rustup 自动安装。Rerun both tests, require OK.
- [ ] Verify `python3 -B "$L/tools/seal-a.py" check` gives 632 and `9519a70074321ed42c6ff2a34f8a4b4fc8bf268c3007b55a1e98d78f8e87845f`. 逐一核对 gitlink、实际 HEAD、A 的 Cargo.lock、release 特性与签名。Run `git ls-tree "$A" plugins skills`, `git -C plugins rev-parse HEAD`, `git -C skills rev-parse HEAD` and `cargo tree --locked -p alephcore -e features -i serde_json`. Verify the built serde_json artifact features as well. No production drift permitted.
- [ ] 从冻结 A 的独立副本先执行 T9 的两条 Core 命令和日志检查。Run both T9 Core configurations on A before candidate work. Preserve all failures and classify them before attributing any regression. Keep build jobs out of all timing windows.
- [ ] Commit `Isolate Gateway measurement runs and record command identity`.

### T2. Prove the two assemblies on A / 原版挂载证明

先对照两套原夹具与 P 的来源清单。若发现不可绕开的绑定冲突，记录调用点、固定负例并停止候选。只有没有结构性反证时才分别构建两个实验装配。不得只凭 Search 结果一致放行。

**Files:** S/mounts.py, S/test_mounts.py, conditional S/fixture.patch, S/default.patch, S/extra.patch. Inspect scripts/zahir_staggered/plain.patch:62–89,384–389,452–453, src/gateway/handlers/capabilities/resource_probe/discovery/mounted.rs:23–118, src/bin/aleph-server/commands/start/mod.rs:515–534,917–923,1149–1164,3557–3559, builder/agent_init/mod.rs and builder/startup_resources.rs under that directory.

**Interfaces:** `compare_mount(expected: dict, observed: dict) -> list[str]` returns every mismatch. `prove(root: Path, mount: str) -> bool` writes X/mounts/{default,extra}/proof.json with field paths and evidence. Consume T1 record. 证明门槛为零差异。No unexplained differences allowed.

- [ ] **红 / Red**　Use one minimal valid manifest and its independent copies. Run `python3 -B -m unittest discover -s "$S" -p test_mounts.py -v` and confirm these fail before implementation.

~~~python
def test_equal_filter_does_not_prove_mount(self):
    self.assertEqual(compare_mount(self.expected, self.same), [])
    self.same['sources'].append('aleph/gateway/network')
    self.assertIn('sources', compare_mount(self.expected, self.same))

def test_order_and_lifetime(self):
    self.same['rows'].reverse()
    self.same['withdrawals'] = 2
    self.assertTrue({'rows', 'withdrawals'} <= set(compare_mount(self.expected, self.same)))
~~~

- [ ] **绿 / Green**　Implement exact ordered comparison of source and binding identities, role visibility, full rows, status, vector, cursor, lifecycle and events. 预先列明进程内随机身份的双射，检查跨请求复用和到期，原始帧永不归一化。Any other dynamic mismatch fails. Test missing, duplicate, disabled, wrong audience, stale and swapped identities separately. Repeat the test command and require OK.
- [ ] **先证伪 / Falsify first**　Trace the single production host through all source registrations and teardown. Map each required binding to its consumer and compare P with both fixture manifests. Keep the P full catalogues from L/baseline/sm1-0 and sm1-1 as negative controls. If a mandatory registration cannot coexist with the target without changing authority, a handler, transaction or readiness semantics, record the exact conflicting call and stop qualification. 禁止增加第二 host 或在响应端删行。
- [ ] If still feasible, generate expected manifests in a test copy from the real fixture constructors using S/fixture.patch. 默认用空 registry、新树和 mount，额外用已启动的 Memory、Browser、Voice 和 Sandbox。Require Browser controls 0/1/0/0/0. Attach one SearchHandle through that same facade. Verify readiness and retain sources through the last response. Confirm Memory stop and host close after the window with no repeated withdrawal.
- [ ] 在不同 A 副本各用一份启动补丁。Check each with `git apply --check "$W/$S/default.patch"` or its extra counterpart from its own copy, then apply only that patch. Build real servers using the T5 command. For each condition verify binding provenance in a separate diagnostic pair and all visible bytes and events on the uninstrumented A. Use separate processes, authorized WS, identical operation sequences and no alternative handler. Reject any extra production-only source. No clocks enter calibration yet.
- [ ] Run `python3 -B "$S/mounts.py" --root "$X" --both`. Require two independently evidenced matches for admission. P alone must fail. On a proven obstruction retain negative tests and enter the A-only path. 此后只执行 T3 的 A 记录与反例、T6 的隔离 A 预言机、T7 的 A 诊断和 T9、T10 全部验证。Skip T4, T5 and T8 in that case. No candidate files, outcome estimates or synthetic double mount. Record unattempted patches as absent. Commit `Check Gateway assembly provenance against both discovery fixtures` with only the files actually used.

### T3. Validate clocks, identities and committed batches / 日志与批次反例

按构建、进程启动身份、连接、读者和请求编号关联原始帧。逐个拒绝串运行、伪造等待、重复扣除、时序或摘要错误。计划独立于完成，晚发不能重排或删样，完整第三批次保留并阻断候选。

**Files:** S/records.py, S/test_records.py, S/live.py, S/test_live.py. Read L/tools/original.py and L/baseline/recount0/{invalid,failed-clocks}.tsv. Reuse Q/measure_search_publication.py and Q/webhook_provider_lifecycle.py for synthetic configuration and WS connection semantics.

**Interfaces:** `validate_run(path: Path, identity: dict) -> dict`, `classify(vector: tuple[int, ...], before: tuple[int, ...], after: tuple[int, ...]) -> str`, `schedule(epoch: int, t: int, rounds: int) -> list[tuple[int, int, int]]` returning round, connection and planned ns, `async def capture(server: Path, config: dict, out: Path) -> None`. Use T1 launch identity. 新入口须兼容第七轮回放或单独版本化。v8 格式独立，旧记录仅用原入口回放。Do not silently upgrade older logs.

- [ ] **红 / Red**　Write the assertions before the readers. Use integer vectors only after proving ordered ID, row count and digest equality. A conflicting payload with an equal vector must fail validation.

~~~python
def test_backlog_is_not_a_stale_verdict(self):
    self.assertEqual(classify((21,)*1000, (22,)*1000, (23,)*1000), 'other')
    self.assertEqual(classify((22,)*1000, (22,)*1000, (23,)*1000), 'old')
    self.assertEqual(classify((23,)*1000, (22,)*1000, (23,)*1000), 'new')

def test_reused_pid_or_reader(self):
    for field in ('launch', 'reader', 'binary', 'receipt', 'cursor'):
        with self.subTest(field=field), self.assertRaises(ValueError):
            validate_run(self.mutated[field], self.identity)

def test_open_loop(self):
    self.assertEqual(schedule(1000, 100, 1), [(0,0,1000),(0,1,990),(0,2,1005),(0,3,1040)])
~~~

- [ ] Run `python3 -B -m unittest discover -s "$S" -p 'test_*.py' -v`. Require the new checks to fail for the intended reason. 之后各 Python 任务均在新增测试后和实现后分别运行这一命令，记录测试名及预期红绿。Use this same red/green command for all subsequent Python tasks.
- [ ] Implement v8 identity (build SHA-256, run, PID, process start identity, RSS stream, connection, reader, sequence, request and write ID, receipt), exact plan, actual and parse-end ns, ordered IDs, raw frame, full revision vector, row count, digest, cursor, failure and exclusion fields. 先验原始重复键和 UTF-8 长度，再比对版本、完整行和确认。Keep unmodified random traces and validate lineage separately. Reject missing or duplicate frames, cross-run contamination, negative CPU, reversed clocks, mismatched plan, early writer, wrong count, mixed batch, stale after confirmed write, wrong hash or fake contention. Add one failing mutation per field and require positive fixtures to pass unchanged.
- [ ] Implement the T3 clock schedule. 写者为连接 0，读者 1–3，固定绝对计划，预编码请求。Use stride max(3T,80,000,000 ns) and floor division of T × slot by 100, including negative offsets. Index (-10,5,40,85,96,99,100,102,110,150) by (3i+r−1) mod 10. Use independent receive loops with exact ID correlation. Stamp immediately before send and after full parse. Log actual reader and writer backlog, launch lag, lag >1 ms, missing calls and timeouts. Preserve the entire attempted schedule and pending requests even on exceptions.
- [ ] Associate full committed vectors to the write by unique existing receipts, before/after reads and event identities where available. 区分已确认下界、已发起上界与实际提交。A third legitimate batch stays in natural output and blocks qualification. Mixed or ambiguous state, missing either batch, unknown order or a failed read also blocks. Do not shift arrivals, infer a commit from an acknowledgment or substitute a diagnostic run. Multiwriter replay requires actual commit order. Verify all three failed round-ten rows as 21 within [21,23] and retain the historical assertion failure unchanged.
- [ ] Repeat the test command. Require all v8 mutations rejected and both known valid batches accepted. Commit `Validate correlated Gateway frames and cross-round backlog`.

### T4. Test the retention decision / 统计判据自测

按进程对推断。每个挂载分别检查 p95、p99 的自然和各半构成。每格初筛、正式、复测至少胜 4/5、16/20、4/5。正式与复测的中位改善至少为 10%、两倍初始噪声、两倍复测噪声三者最大值，自助区间上界严格小于 1。任何受保护路径中位回退超过 5% 即淘汰。

**Files:** S/decision.py, S/test_decision.py. **Interfaces:** consume T3 validated runs. Implement `rank(ns: list[int], percentile: int) -> int`, `balanced(old: list[int], new: list[int], percentile: int) -> int`, `outcome(candidate: int, control: int) -> str`, `evaluate(registration: dict, pairs: list[dict], stage: str) -> dict` returning pass, per-cell metrics and blocking reasons.

- [ ] **红 / Red**　Run the T3 test command with these cases. The formal fixture has 20 complete pairs, all eight cells at 0.80 before mutation, initial and replication noise 0.02, stable prefixes, no guard regressions or exclusions. 每次变异只改一个条件。

~~~python
def test_rank_and_bounds(self):
    self.assertEqual(rank(list(range(1,31)), 99), 30)
    self.assertEqual(balanced([1]*99, [100], 95), 100)
    with self.assertRaises(ValueError): balanced([], [100], 99)
    self.assertEqual([outcome(x,100) for x in (98,99,101,102)], ['win','tie','tie','loss'])

def test_one_cell_veto(self):
    self.assertTrue(evaluate(self.reg, self.formal, 'formal')['pass'])
    for pair in self.formal:
        pair['extra']['balanced']['p99']['E'] = pair['extra']['balanced']['p99']['A']
    self.assertFalse(evaluate(self.reg, self.formal, 'formal')['pass'])
~~~

- [ ] **绿 / Green**　Nearest rank ceil(qN/100). For the balanced cumulative distribution give each old sample mass 1/(2Nold) and each new sample 1/(2Nnew). Use integer cross-products for inclusive ties 0.99–1.01, thresholds and balanced rank. Never divide individual request counts into independent observations. 按挂载 × 分位 × 构成分别报告八格。
- [ ] Freeze five labelled A/A ratios per cell, with noise the third sorted absolute deviation from one. Screen wins ≥4/5, formal ≥16/20, independent repeat ≥4/5 in every cell. Formal and repeat require 1−median(E/A) ≥ max(10%, 2×initial noise, 2×replication noise). 复测噪声只能抬高门槛，同步复判正式组。Use the initial floor provisionally until replication calibration. A screen failure stops immediately. Never pool stages to rescue failure.
- [ ] For each stage reset Python Random(20261215). In default, extra order draw 10,000 bootstrap vectors of pair indices with replacement per mount, vector length equal to pair count. Reuse indices across that mount’s two tails and both compositions. Require nearest-rank 97.5th percentile of median ratios <1 for formal and repeat. Report both percentile limits, ranges, win/tie/loss, raw per-process and pooled values, paired effects, compositions and leave-one-pair-out noise. 区间逐格解释，八格均须通过。
- [ ] Test ratios of exactly 1 at the upper bound, noise floors, 5% versus >5% regression, one absent class, missing pairs, all ties and 3/5, 15/20, 3/5 failures. Require results at 100/200/400 rounds, median ratio below one at 200, 400 and each half and absolute 200/400 difference ≤0.05. Apply to each formal and repeat natural and balanced cell. Reject write p95, CPU per equal workload, peak RSS, synchronous read and each adjacent/small RPC median regression above 5%, with both read tails separate. Rerun T3 suite and require OK. Commit `Test joint paired tail and regression decisions`.

### T5. Register and calibrate A / 预登记与独立校准

登记前核对两种装配证明。每挂载分开校准写入中位数和五对 A/A 噪声。环境排除必须整对重跑，最多两次。完整性和归属问题优先停止。先封存规则和 A 数据，E 只在通过后构建，首个 E 结果前封存候选身份。

**Files:** S/experiment.py, S/test_experiment.py, S/live.py and S/test_live.py. **Interfaces:** consume T1–T4. `admit(stage: str, evidence: dict) -> bool`, `run_stage(root: Path, stage: str) -> int`. Expose `python3 -B "$S/experiment.py" --root "$X" --stage NAME`. Write immutable numbered stage manifests with parent hashes and decisions.

- [ ] **红 / Red**　Run T3 suite. Verify a second environmental retry may be consumed but a third cannot. Keep every failed group.

~~~python
def test_no_shortcut(self):
    self.assertFalse(admit('candidate', {'mounts':['P']}))
    self.assertFalse(admit('candidate', {'mounts':['default','extra'], 'aa_pairs':[5,4]}))
    self.assertFalse(admit('retry', {'attempt':1, 'cargo':True, 'ambiguous':True}))
    self.assertFalse(admit('retry', {'attempt':3, 'cargo':True}))
~~~

- [ ] **绿 / Green**　Before calibration record hypothesis, falsifiers, all fixed thresholds, slot permutation, seeds, connection topology, workload, clocks, independent validation, supported assemblies, hardware, priority, CPU, stack, filesystem, load, swap counters, memory pressure, build hashes and retry policy. 禁止使用 P 的 T、噪声或前轮数值。Reject any missing proof or changed input. Confirm the positive two-mount case and repeat T3 tests.
- [ ] Use distinct targets and immutable binary copies for each timing and diagnostic build. Run the same command in each source copy. Store actual feature sets, lock digest, profile and signed binary hash. Confirm matching options and source diffs. No builds during timings.

~~~sh
CARGO_PROFILE_RELEASE_CODEGEN_UNITS=64 CARGO_PROFILE_RELEASE_INCREMENTAL=false CARGO_PROFILE_RELEASE_OPT_LEVEL=3  cargo build --release --locked -p alephcore --bin aleph-server -j 8 --message-format=json-render-diagnostics
codesign --verify --strict "$SERVER"
shasum -a 256 "$SERVER" Cargo.lock
~~~

- [ ] **红 / Red**　Use T3 suite. Add `test_screen_blocks_formal` with `self.assertFalse(admit('formal', self.one_failed_screen))` and `test_replication_cannot_lower_floor` with `self.assertGreaterEqual(self.updated_floor, self.frozen_floor)` using T4 calculated thresholds. Include omitted data, 5% boundary and a replayed exclusion attempt.
- [ ] **绿 / Green**　Implement stage transitions, append-only attempts and paired order before the calibration freeze. Check both tools and executable hashes at each launch. Verify the new tests pass. Freeze the driver now. Link the exact E identities to it after the candidate builds. Keep all instrumentation out of timing. Same machine and topology, Tokio workers 8, RUST_MIN_STACK=268435456, same priority. 核对实服请求确实经过目标出口，诊断只作独立路径证据。
- [ ] Run stage `calibrate` only after both proofs. 真实授权连接，单进程 1,000 个不同后端，先 10→99，再 100/101 全变，确认每次恰好 1,000 条有效差异。Freeze each T from five warm-ups plus 30 independent A writes without readers. Run five fresh A/A pairs per mount, alternating AB/BA and mount order, 5 warm plus 400 scheduled rounds per process. No per-request schedule correction. Keep sync, idle and forced interleaving separate. CPU and peak process RSS sources must remain comparable between arms.
- [ ] Record complete groups including discarded attempts. Only observed cargo/rustc, increased swapouts or severe local pressure ≥4 qualify for whole-pair retries, at most two per pair or pilot. All integrity failures and ambiguous vectors override retry. Stop qualification on any unresolved condition. Verify registered A/A noise per cell, freeze the A-side manifest and admit E only if all proofs succeed. 在首次候选结果前补齐 E 的 diff、二进制和诊断哈希，禁止更改已冻结的规则。Commit `Register paired Gateway runs and enforce admission prerequisites`.

### T6. Freeze A bytes and test one owned success / 字节预言机与条件候选

固定 trace 后逐字节比较。只移动 2.0 标准成功响应的已有字段，缺失 ID 写 null，显式 null 结果始终存在。错误和非标准组合保留原转换、回退与释放边界。首次成功、幂等命中、提前错误和 voice 预算分别验收。

**Files:** S/wire.patch in isolated copies, conditional src/gateway/server/connection/dispatch.rs and src/gateway/server/connection/dispatch/response_tests.rs. Read src/gateway/protocol.rs:123–134, src/gateway/trace_context.rs:58–118, src/gateway/server/connection/rpc.rs:226,298–396, rpc/directory.rs under connection and src/gateway/handlers/voice_turn.rs:98–99,569,654,737,745–761.

**Interfaces:** Test-only `fn original_bytes(response: &JsonRpcResponse, header: &str) -> String` copies the A conversion and insertion literally. Only after T5, private `fn encode_response(response: JsonRpcResponse, trace_header: String) -> String` consumes the response at dispatch.rs:965. No public API additions.

- [ ] On A capture independent fixed-header bytes from the original exit. Run the isolated wire oracle against deliberately changed order, missing keys, null vs absent, nested header, changed ID type, missing error.data, wrong error precedence, byte budget ±1, dropped row, wrong batch, accepted stale token and replayed wrong ID. 每个变异先触发预定断言，再运行同输入的原版正例。Record exact bytes, lengths and test names. If T5 is closed run only these A checks in an isolated copy.
- [ ] **红 / Red**　On an admitted branch add tests in the named Rust module. Include this success test and an early-error case through the existing process_request path. In `direct_error_keeps_original_bytes` use the same malformed input in both builds and require `assert_eq!(direct.as_bytes(), a_direct.as_bytes())` and `assert!(!direct.contains("traceparent"))`. Fixture JSON below uses a fixed nonzero trace.

~~~rust
#[test]
fn missing_id_preserves_explicit_null_result() {
    let h = "00-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-bbbbbbbbbbbbbbbb-01";
    let r = JsonRpcResponse::success(None, serde_json::Value::Null);
    let expected = original_bytes(&r, h);
    assert_eq!(expected, format!(r#"{{"id":null,"jsonrpc":"2.0","result":null,"traceparent":"{h}"}}"#));
    assert_eq!(encode_response(r, h.to_owned()).as_bytes(), expected.as_bytes());
}
~~~

- [ ] Run `cargo test --locked -p alephcore --lib response_tests:: -- --nocapture`. Confirm the new function is absent before implementation. Verify malformed JSON and Member admin denial preserve the exact direct A error bytes without traceparent. 首次回执重解析同一输出，缓存命中、等待、冲突和目录重试不补头。
- [ ] **绿 / Green**　In dispatch.rs match the complete response fields explicitly. Guard version "2.0", Some(result), None error. Move strings, result and ID into a serde_json Map with explicit Null for missing ID. Keep sibling insertion and to_string fallback shared. Borrow the original response in every other case, preserving its lifetime through encoding and the to_value failure fallback. Do not route through json!, Value clone, a serialized intermediate or an extra task. 原有 trace 生成、voice 预算和中间件不动。
- [ ] Rerun Rust tests with absent, null, empty, integer, decimal, negative zero, Unicode/escaped, boolean, array and object IDs. Assert raw bytes for empty, large, nested, raw_value lookalike, explicit null, error with data, both/neither and nonstandard version. Inject conversion and encoding failures only in the isolated oracle. Expect literal null and empty string respectively. Require exact voice budget acceptance, rejection one byte below, acceptance one above, extra base64 included. All success and direct-error mutations must fail as intended.
- [ ] Save candidate-only diff, source hashes and Rust results in X before any timing. Commit the reusable oracle patch separately as `Pin original Gateway response bytes and failure behavior`. On an A-only path commit only that patch and record the missing candidate as unattempted. If admitted and green, commit the two conditional Rust paths together as `Move standard success fields into the Gateway envelope` and record its exact SHA for independent withdrawal. 否则不保留生产差异，转 T9。

### T7. Attribute removed work / 成本归因

在独立副本按同一请求识别分配、编码、发送和最终析构。对照含头与无头、小型与大型结果，验证没有隐藏克隆和延后释放。严格分离两端时钟，诊断缺项标未知，实际删除标缺席。

**Files:** S/diagnostic.patch, S/diagnostic.py, S/test_diagnostic.py. Read L/diag/src/z8.rs, L/tools/fixed.rs and the original server exit. **Interfaces:** `stage_costs(events: list[dict], request: dict) -> dict`, `union_ns(intervals: list[tuple[int, int]]) -> int`. Consume validated T3 identities and T6 bytes. Keep stage and client clocks distinct.

- [ ] **红 / Red**　Use the T3 test command. On an A-only branch use synthetic removed-stage events solely for validator tests. Require duplicate time subtraction, invented lock contention, missing stage, negative CPU and a mismatched PID to fail.

~~~python
def test_overlap_and_removed_stage(self):
    self.assertEqual(union_ns([(1,5),(3,7),(7,9)]), 8)
    self.assertEqual(stage_costs(self.e_success, self.request)['rebuild'], 'absent')
    with self.assertRaises(ValueError): stage_costs(self.false_wait, self.request)
~~~

- [ ] **绿 / Green**　Implement per-request inclusive/exclusive times using the union of nested children and explicit residuals. Record entry, queue and wake, early lookup, live authorization, filter, mapping, merge/retry, envelope, trace, encode, send, drops and cleanup. 区分实际等锁、线程 CPU、调度暂停和两端在途。Only use same-process monotonic differences or bounded clock mappings. For sensitivity subtract W and O separately per request after union by lock, then rerank. Mark unsupported observations unknown. Never subtract percentiles.
- [ ] 在首次 E 性能实验前冻结所有输入。Before the first candidate measurement verify the frozen T5 driver and transition tests. Build all plain and diagnostic variants, then seal both arms, drivers and preregistration. Any changed input invalidates the registration. Functional TDD checks remain separate from timing.
- [ ] Generate separate optimized diagnostic copies with identical probes on A and E. Check patch applicability against each exact source and verify no counter code enters any main binary. Finish all builds before any candidate measurements. For the same authorized payload and result, run 5+100 fixed samples per process over five processes, 0/1/100/1,000 rows with/without trace, plus small/error/large nested real RPC controls. Inspect alloc/realloc requested bytes, frees, thread CPU, wall, wire, full outer boundary and final drop. Check for delayed cleanup, cloning and displaced work, quantify probe overhead in separate matched diagnostic runs. E 移除阶段标缺席；若 A 分支停止，只复核 A。
- [ ] Rerun the T3 suite. Require full byte agreement and independent evidence of removal through cleanup, otherwise reject E. Commit `Measure response construction through final cleanup in isolated copies`.

### T8. Run independent service comparisons / 实服配对

先校验哈希与准入状态，再顺序运行初筛、正式、复测噪声和复测。每个正式进程先预热 5 轮再测 400 轮，逐项核对两个半段和前缀稳定性。任何不合格候选都必须先保存完整证据再仅撤回候选提交，并重新验证 A。

**Files:** reuse S/experiment.py, S/live.py, S/decision.py, S/test_experiment.py and S/test_live.py. **Interfaces:** T5 run_stage, T3 capture, T4 evaluate. Run `screen`, `formal`, `replication-noise`, `replicate` in that order only when admitted. Every stage consumes the sealed preceding stage.

- [ ] Recheck T5 transition tests, the sealed identities and both independent assembly proofs before opening the screen. Require byte and authority checks from T6 and a passing mechanism comparison from T7.
- [ ] Collect five uninstrumented pairs per mount. Publish all eight cells. If any cell wins fewer than four, close E and skip formal and replication. Otherwise collect 20 new pairs per mount. Require all T4 thresholds. If still qualified, collect five fresh A/A pairs per mount, recheck the formal floor and then five new E/A pairs per mount. Preserve labeled arm order per pair. 后一阶段不得补救前一阶段失败。
- [ ] Compare synchronous, idle, planned and actual natural arrival, fixed mass, old/new and controlled interleavings separately. T5 workload unchanged, sync uses a common epoch, idle omits the writer. For adjacent paths use actual production P with matched A/E, same authorization and payloads, five fresh alternating pairs of 5+400 for small and synchronous controls. Report p50/p95/p99 and all T4 regressions. Use identical dedicated process resource windows and validated process identities.
- [ ] Apply this withdrawal rule to every failure from T6 through final review. If any gate fails archive diff, hashes, failed groups, reasons and withdrawal record. Revert only the identified candidate commit via `git revert --no-edit "$E_COMMIT"` after checking a clean branch and the exact path list. Keep independent oracle and measurement evidence. No branch reset. Verify retained production exactly equals A or the single qualifying diff. Record the final disposition in X/decisions.tsv.

### T9. Verify baseline and final service / 双端回归与真实服务

完整执行基线及最终版本验证。先跑 128 MiB 栈、8 线程，再清空栈和线程环境变量运行默认配置。逐项保存首次错误、同一二进制复跑和补充配置，分别检查 macOS 70 项。专项探针、历史回放、静态检查和实服矩阵各自记录结果。若 E 未放行，原版仍执行可独立完成的所有检查。

**Files:** S/regression.py, S/test_regression.py and S/live.py. Reuse scripts/check_core_regressions.py, Q fixtures and qa/project_cwd. **Interfaces:** `matrix(root: Path, arm: str) -> list[dict]`, `classify_failure(first: dict, reruns: list[dict]) -> dict`. Consume T1 record and T3 capture where applicable. Execute on A and the final checkout even after rejection. The baseline Core commands below are directly runnable during T1 without this driver.

- [ ] **红 / Red**　Use the T3 suite with `test_retry_never_erases_failure` asserting `self.assertEqual(classify_failure({'exit':134}, [{'exit':0}])['first']['exit'], 134)`. Assert `test_missing_gate_is_unknown` keeps an incomplete log unresolved and `test_legacy_network_separate` keeps old and live results distinct.
- [ ] **绿 / Green**　Implement the command matrix and run the T3 suite. Require each execution to retain raw stderr, stdout, status, binary hash, platform, ignored list and flags. Aggregate failures after running every independent check. Output under X/regression/{A,final}/ only. Do not use successful retries as the original result.
- [ ] **Core**　In each isolated checkout run the following in order, recording each independently, including both checkers after failures. Use the captured stdout path for each log. Verify 70 macOS checks per complete log. Default stack and thread settings are removed for the second run. 首次失败须原环境同二进制隔离复现，另测补充配置，禁止改断言和超时。

~~~sh
RUST_MIN_STACK=134217728 cargo test --locked -p alephcore --lib -- --test-threads=8
python3 scripts/check_core_regressions.py core "$LOG_EIGHT" --platform macOS
unset RUST_MIN_STACK RUST_TEST_THREADS
cargo test --locked -p alephcore --lib
python3 scripts/check_core_regressions.py core "$LOG_DEFAULT" --platform macOS
~~~

- [ ] Track all seven historical issues independently. Use the current binary with `"$CORE" --exact "$CASE" --test-threads=1 --nocapture` using names resolved from its --list. Compare sessions_send_inside_the_harness_spawn_carries_the_requests_origin default vs 8 MiB, directory_layers_skills_obey_boundary_and_nearest_first insensitive vs private case-sensitive APFS, parallel project bind and subsequent poisoned locks vs serial, raw_capture_registered_session_complete_respects_off_on_off database I/O, every_process_action_face_reaches_the_journal_resolver EOF, test_install_failed_event_carries_stderr_field timeout and legacy network restart_required vs applied. 历史 22,179 通过、45 忽略仅作参照，不作本轮结果。Keep the historical 128 MiB serial case-sensitive run separate.
- [ ] Use the exact listed binary and nonempty filters for capability, provider_registry, ownership, projection_host, search::handle, gateway::handlers::capabilities, channel_registry, memory, cross-facade/instance leases, protocol, authorization, trace_context, voice_turn, idempotency and project directory tests. Run `cargo test --locked -p alephcore --example zahir_projection_probe`. For each of provider_delta_matrix, resource_timings, discovery_matrix, mounted_contention, pass3_discovery and pass3_provider_delta run `RUST_MIN_STACK=134217728 "$CORE" "$FILTER" --ignored --nocapture --test-threads=1` and require the intended test actually ran. 核对直接构造 0/1/N、持久化 0/2/2N、未变身份健康租约、单次提交和通知、版本耗尽、完整回滚、两类 nonce、跨 Facade 首代同名租约、刷新失败撤回与恢复。Keep external lease applicability unresolved without direct evidence.
- [ ] **补丁 / Patches**　Check each with `git apply --check "$PATCH"` at the root of a fresh isolated source copy. Separately check scripts/resource_discovery_trace.patch and scripts/resource_discovery_trace_pass3.patch, apply to different copies, build and run controlled_discovery and controlled_pass3_discovery with the ignored-test command. Check scripts/zahir_staggered/plain.patch then apply it before checking diagnostic.patch. Separately check test-{plain,catalog,control,wake,life}.patch from sibling zahir-provider-incremental-lab/evidence (H). Preserve mismatches. No historical script writes to its source lab. Use current scripts and new output paths for replay.
- [ ] Run `python3 -B -m unittest discover -s "$DIR" -p "$PATTERN" -v` per directory. scripts/zahir_staggered, S, qa/project_cwd and a private copy of H/tools use test_*.py. scripts uses test_provider_updates.py, test_measure_resource_discovery*.py and test_check_core_regressions.py separately. Q uses test_provider_updates.py and test_measure_search_publication.py. Replay the 16 provider series with `python3 -B scripts/measure_provider_updates.py "$H" "series$i" "$X/replay-$i"` against their reference tables. Compare each output with H/tables-series$i. Recheck both round-seven seals and reproduce the prior candidate decision with fresh output. Require both B and C rejected and no diff.

~~~sh
(cd "$P7" && python3 -B seal7.py check && python3 -B candidates/seal.py check)
python3 -B scripts/zahir_staggered/decision.py "$P7/candidates/evidence" "$P7/evidence/tables-2/pairs.tsv" "$X/r7-replay"
diff -ru "$P7/candidates/evidence/replay-1" "$X/r7-replay"
~~~

历史路径迁移先核对 CLI，不在旧工作树创建目录。
- [ ] Run `python3 scripts/capability_wiring_audit.py`, `python3 scripts/rpc_wiring_audit.py`, `cargo fmt --all -- --check`, `cargo clippy --locked -p alephcore --lib --tests` and `git diff --check "$A" HEAD`. Preserve warnings and separate newly introduced diagnostics.
- [ ] **实服 / Service**　Use the actual production assembly on A and final. Build and verify private trusted Webhook, Feishu and Skills companions. Use `cargo build --locked --release -p aleph-webhook-provider -p aleph-feishu-provider -p aleph-skills-provider -p aleph-cli` in a separate target outside timed intervals. Set CLI to the built al and SKILLS_PROVIDER to the built aleph-skills-provider. The skills gitlink directory is not the provider executable. Stage Feishu under a private fixture.app/Contents/Resources/aleph-providers/feishu/26.9.1 with the matching fixture.app/Contents/MacOS server. Reuse the verified manifest format in the current checkout. Resolve W as the worktree, SERVER as the unmodified release copy, HOOK as the verified Webhook fixture and FEISHU_SERVER as the signed private server with its matching Resources manifest. Never point replacement or corruption tests at shared artifacts. Verify macOS signatures, executable SHA-256, manifest, private ownership and directory permissions before and after. Run the trusted ignored Feishu cases with ALEPH_FEISHU_7A_SERVER set to that copy.
- [ ] Add the same-process synthetic matrix to S/live.py. Use a minimum 5+30 per auxiliary performance cell. Cover 0/1/100/1,000 rows, empty and large nested RPC, identity/semantic noop, unrelated, route-only, first/middle/last single change, full change, insert/delete, activation, synthetic credential, private policy, failure recovery, same/different-key concurrent patches. Exercise one-to-one, one-to-many and many-to-many with committed order. For 0/1/16/128 Channel instances verify Search and Channel filters, full discovery and channels.list with exact order, status, digest, vector and cursor. 分开记录 Channel 确认、重映射与重试。Exercise Operator, Member, restricted and unauthenticated calls through rotation, demotion, deactivation, rebind, stale credential, idempotent hit/conflict, timeout, cancellation, errors, trace, voice limits and project RPCs. Preserve identities and handler reachability without secrets. Any missing direct evidence stays unverified.
- [ ] Run the live entries below from the worktree, each with independent output and exit status. Reuse bundled project-directory tests with actual revisions, never their historical defaults. Distinguish the legacy network expectation. All current-path checks require semantic success, including conflict recovery. Pre-existing failures are reported separately and remain unresolved unless independently fixed and verified. Reject E on any new failure. If that happens repeat all final A checks after withdrawal.

~~~sh
python3 -B qa/channels/measure_provider_updates.py --server "$SERVER"
python3 -B qa/channels/measure_search_publication.py --server "$SERVER" --rounds 35
python3 -B qa/channels/measure_channel_discovery.py --server "$SERVER" --namespace aleph/gateway/channels --companion "$HOOK"
python3 -B qa/channels/webhook_provider_lifecycle.py --server "$SERVER" --stage provider --companion "$HOOK" --replacement
python3 -B qa/channels/feishu_provider_lifecycle.py --server "$FEISHU_SERVER" --stage provider --round-trip
python3 -B qa/gateway_authorization.py --server "$SERVER" --evidence "$OUT/auth"
python3 -B qa/gateway_network_live.py --server "$SERVER" --evidence "$OUT/live" --companion "$HOOK"
python3 -B qa/gateway_network_bind.py "$SERVER" "$OUT/bind"
python3 -B qa/gateway_network_access.py --server "$SERVER" --evidence "$OUT/legacy" --companion "$HOOK" --cli "$CLI"
python3 -B qa/project_cwd/dual.py --binary "$SERVER" --out "$OUT/dual"
python3 -B qa/project_cwd/switches.py --binary "$SERVER" --out "$OUT/switch" --queue
python3 -B qa/project_cwd/resources.py --binary "$SERVER" --skills "$SKILLS_PROVIDER" --out "$OUT/resources"
~~~

- [ ] If a real distinct candidate exists, run `python3 -B qa/project_cwd/measure.py --base "$A_SERVER" --candidate "$E_SERVER" --base-rev "$A" --candidate-rev "$E_COMMIT" --out "$OUT/project-pairs"` with the script's pinned Python dependencies. If E never existed, report this comparison unavailable and retain actual A project RPC coverage. 禁止将 A 伪装成 E。
- [ ] Verify exit codes, payload assertions, byte and authorization matrices and lifecycle results. Commit `Record Gateway regressions and preserve first failures`.

### T10. Independent review and durable replay / 独立终审与封存交付

回放必须脱离原工作树，在两个新目录中重算相同结果。按用户的 16 个问题写双语报告。刷新相关 Graphify 并逐项核对源码。双向独立只读终审后逐项复核，封存原始及失败组，另起进程验清单并报告完整 SHA 与 main 漂移。

**Files:** S/replay.py, S/test_replay.py and the three documentation paths in the file map. **Interfaces:** `replay(root: Path, output: Path) -> None` consumes T1–T9 relative evidence records. CLI `python3 -B "$S/replay.py" --root "$X" --out "$NEW"`. No checkout-specific absolute input paths or writes under sealed roots.

- [ ] **红 / Red**　Create tests `test_relocated_replay` asserting `self.assertEqual(self.hashes(self.new), self.expected)` after moving a fixture, and `test_tampered_frame` asserting `with self.assertRaises(ValueError): replay(self.tampered, self.new)`. Use T3 suite before implementation.
- [ ] **绿 / Green**　Validate every manifest path, hash, identity and expected group before replay. Recompute stage decisions, failures, exclusions, per-process and pooled tables including missing-data states. Require byte-identical tables from two new directories using separate processes. Recheck the earlier 632-file seal. 不得依赖已删除工作树或在封存目录内重写结果。Rerun tests and preserve outcomes.
- [ ] Update both references and write the bilingual run report. Cover all sixteen requested questions in order, explicitly marking unknown and unattempted items. Include original failures, retry provenance, environment and source drift, exposure boundaries, causality, adjacent regressions, candidates and rollback, maintenance cost, falsifiers, next priorities, principles and reproducible commands. Report production, tests, tools/patches and docs separately by files, additions, deletions and net lines. 对混合文件按行分类并披露文件数重叠。Refresh relevant Graphify outputs only in this task’s isolated scope and verify every relevant edge against source.
- [ ] Run two independent read-only final reviews of the exact proposed final diff and report, one protocol/authorization/lifecycle and one measurement/statistics/causality. 主会话用源码和原始帧逐条处置。Reverify any revisions, retain both review texts and dispositions, hash raw groups, commands, tools, diffs and replay tables in a relative SHA-256 manifest. Verify with a fresh process and repeat all table comparisons from a fresh output. No circular self-hash.
- [ ] Commit `Publish Gateway response findings and reproducible verification` by path. Check `git status --short --branch`, `git rev-parse HEAD main`, `git rev-list --left-right --count "$A"...main`, gitlinks and actual checkouts. Deliver full SHAs, retained worktree and branch, report, design, plan, seal and replay paths. 不合并、不推送。No merge or push.
