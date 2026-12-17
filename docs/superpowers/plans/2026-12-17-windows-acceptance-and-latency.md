# Windows Acceptance and First-Turn Latency Implementation Plan / Windows 验收与首轮延迟实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 清零 Windows Core 失败，验证双会话首轮收益。 / Resolve Windows Core failures and verify dual-session first-turn performance.

**Architecture:** Rust Core 独占状态和授权，夹具隔离环境。按请求追踪并单独验证每项优化。 / Core owns state and authorization. Fixtures isolate the environment. Trace by request and test each optimization independently.

**Tech Stack:** Rust MSVC x64, Python, libtest, Cargo, Pi RPC, Windows-test, Debian-test.

**Spec:** [批准的双基线设计 / Approved dual-baseline design](../specs/2026-12-17-windows-acceptance-and-latency-design.md) · [Original constraints / 原约束](../prompts/2026-12-15-mode-timeouts-and-recovery.md)

## Global Constraints

- `9b4680d629` 原始，`191d7f2e6c` 增量，`72911502b6` 已测。 / Original, incremental and measured revisions respectively. Compare sources, assets, features and SHA-256 before reuse.
- 仅 `.worktrees/`，一人一树，一机一个重构建，`CARGO_BUILD_JOBS=1`，独立 `CARGO_TARGET_DIR`。 / Exclusive worktrees and targets, one heavy build per host. No main merge or push.
- 保留 Capability、Zahir、R10、完整标签、五秒上限、五模式、授权、恢复和 Windows Local 限制。 / Preserve leases, quality, the five-second ceiling, modes, authorization, recovery and Windows Local gate.
- 下列命令从独立树根运行，设置 `PYTHONPATH=qa`，输出路径必须新建。 / Run from isolated roots with `PYTHONPATH=qa` and fresh output paths. Keep raw failures and sanitized receipts. Use only the approved SSH aliases and original RDP procedures.

## Review Focus

1. 临时目录继承仓库祖先，隔离后仍能找到真实项目。 / Temp ancestry must not hide genuine repositories.
2. 可信文件经过 junction，仍拒绝安装。 / Reject redirected trusted files.
3. 回执延迟或过期，保留新版本。 / Stale receipts cannot clear newer revisions.
4. 确认后替换父目录，不得复用授权。 / Substitution cannot reuse a confirmation.
5. 同长度替换和取消不能复用旧快照。 / Same-size changes and cancellation invalidate stale work.

---

### Task 1. 固定可复跑清单 / Pin the Windows inventory

**Files:** `qa/mode_round2/core_shards.py`, `qa/test_mode_round2_shards.py`, new `qa/mode_round2/windows_focus.py`.

**Interfaces:** Read `m3rv.failed` and `m3rv.stats` from [the control](../runs/2026-12-16-mode-recovery/candidate/windows-control.json). `focus(root: Path, output: Path) -> int` writes `results.jsonl` with name, executable digest, thread count, environment variant, exit and assertion location. Reject missing, duplicate or ignored selections. Module CLI accepts `root output`.

- [ ] 原程序复现 / Reproduce `test_spawn_and_drop_kills_child` and `typed_calls_drive_one_receiver_until_eof` with and without explicit Python and Git cat. Keep both outcomes.
- [ ] 红测 / Add `test_windows_temp_aliases` asserting `env['TEMP'] == env['TMP'] == env['TMPDIR']` and `test_focus_requires_exact_names` rejecting successful empty output. Run `python -B -m unittest discover -s qa -p test_mode_round2_shards.py` and capture failures.
- [ ] 统一临时目录 / Set all three variables to the selected private root per shard. Check effective temp path in a child. Keep explicit tool paths and separate user data. Verify aliases and selection tests pass.
- [ ] 逐项与分组 / Run `python -B -m mode_round2.windows_focus "$PINNED" "$INITIAL"` against the three pinned executables. Record each of 25 once alone and once each in one- and four-thread groups. Archive nonzero outcomes. Commit harness and fixtures by path.

### Task 2. Provider 与终端 / Installation and reload

**Files:** `src/gateway/pty/provider_install/tests.rs`, `src/gateway/handlers/config/terminal_tests.rs`. Preserve existing public signatures. Consume Task 1 receipts and produce per-revision event order and ACL observations.

- [ ] 保存失败 / Run `cargo test --locked -p alephcore --lib -- provider_install terminal_idle_timeout_patches terminal_reload_releases --test-threads=1` in the focused build or pass those filters to each owning pinned executable. Identify seven installation and two terminal names separately.
- [ ] 对照 / Alternate trusted and untrusted task-private ancestor permissions ABBA with fixed path length and bytes. Assert the selected revision survives staging interruption, bad metadata and junctions. Never change shared permissions.
- [ ] 回执 / Hold the lifecycle receipt with a test barrier. Assert a reader obtains the config guard before release and `pending_revision == Some(newer_revision)` after a stale receipt. Preserve the original timeout and retry assertions.
- [ ] 最小修复 / Correct only demonstrated fixture assumptions. If reproduced on a valid product path, test the failing production boundary before editing its owning module. Rerun both filters and Task 1 with rebuilt artifacts. Require all nine names green and commit install and reload separately.

### Task 3. 目录确认、根与技能 / Directory identity and scope

**Files:** `src/gateway/handlers/session/db_handlers/directory/creation.rs`, `src/projects/directory.rs`, `src/teams/dispatcher/runner.rs`, `src/thinker/project_instructions.rs`, `src/tools/directory_transition/tests.rs`, `src/tools/scoped/tests.rs`, `src/utils/paths.rs`.

**Interfaces:** Existing 14 remaining named cases from Task 1. Preserve directory, evidence and skill lookup APIs.

- [ ] 红测 / Run the owning executables with `--exact NAME --nocapture` for each name. Capture operation, OS error, handle owner and lifetime for `directory_cas_confirmation_pins_parent_and_is_one_shot`.
- [ ] 控制变量 / Vary closure timing alone. Require first unchanged use succeeds, second use and parent substitution fail. Keep the identity proof alive through validation.
- [ ] 路径矩阵 / Alternate matched roots with and without Git ancestors, then separately vary nested markers, length, drive and separators. Use a private non-repository parent under Windows-test task storage if necessary. Assert `nearest_root == nested`, sibling rejection, nearest-first skills with plugin skills last, complete absolute evidence, one closer and retry marker.
- [ ] 修复并复验 / Fix platform assumptions only where product behavior is correct. Otherwise fix the first proven divergence. Rerun Task 1 on rebuilt shards, require all 25 green in each schedule. Commit by root cause.

### Task 4. 定位并验证延迟 / Attribute latency and test alternatives

**Files:** `qa/mode_round2/run.py`, `qa/mode_round2/pairs.py`, `qa/mode_round2/report.py`, `qa/test_mode_round2.py`. Use separate throwaway probes at measured call sites. Preserve `compare(pairs, field='first_ms', *, draws=10000)`.

- [ ] 原始对照 / Run `python -B -m mode_round2.run "$ORIGINAL" "$INCREMENTAL" "$OUT" --start 0 --pairs 17 --sessions 2`. Recompute `python -B -m mode_round2.report "$OUT/samples.jsonl"`. Record missing timers separately and append balanced pairs until at least 16 valid. Repeat with identical binaries to quantify noise.
- [ ] 归因 / Correlate request, session and clock domain across queue, verification, projection, routing, execution, delivery and peak memory. Test `test_overlapping_spans` with `[0,6]` and `[4,9]` expecting union `9`, reject cross-domain subtraction. Run `python -B -m unittest discover -s qa -p test_mode_round2.py` before and after correcting any aggregation error. Measure probe overhead.
- [ ] 假设一 / Count identical verified inputs parsed more than once per request. Only if repeated, prototype request-local reuse of pure parsed values. Preserve reads and checks. Run `python -B -m mode_round2.manifest_pairs "$OLD_TEST" "$NEW_TEST" "$MOUT"` and Core snapshot tests. Require rejection of restored-mtime replacements, deletion, withdrawal and hot swap.
- [ ] 假设二 / Correlate two session waits on one lock. Only with measured contention, prototype pure computation outside it with revision validation at publication. Hold publication during a concurrent change and cancellation. Assert zero stale publications or extra executions. Discard unsupported prototypes and record counterevidence.
- [ ] 双基线 / For each surviving change compare independently against both controls twice using the same command with fresh outputs. Also run single-session defaults and `--search`. Bootstrap whole process pairs, split AB/BA. Both target-stage and dual first-content p95 upper 95% bounds must be negative vs incremental with no reproducible regression in median, other scenarios, startup, completion, cancellation or memory. Require the same vs original to claim overall gain. Keep unresolved regressions open. Commit only qualifying optimizations and all experiment results.

### Task 5. 最终验收 / Final acceptance

**Files:** `docs/reference/FEATURE_LOCATOR.md`, new `docs/superpowers/runs/2026-12-17-windows-acceptance/README.md` and sanitized evidence alongside it.

- [ ] 全量 / Create the empty `$FULL` directory first. Set `CORE_SHARDS=3`. Run `python -B -m mode_round2.core_shards scan "$SCAN"`, then `build "$FULL" "$SCAN"` and `run "$FULL"` through the same module. Compare both lists against the incremental inventory separately. Require 21,968 existing names, 44 existing ignores, explained additions only, zero failures and verified child exits.
- [ ] 跨平台 / Repeat the [seven suites](../runs/2026-12-16-mode-recovery/README.md) and original verification commands. Verify Windows-test interactive limited session, foreground PID and actual interaction. Keep Web, native pipes and product IPC distinct. Report missing evidence as open.
- [ ] 复核 / Run `python -B -m unittest discover -s qa -p 'test*mode*.py'`, `python -B scripts/capability_wiring_audit.py` and `git diff --check 9b4680d629`. Require successful exits. Recount original production scopes. Independent review with `gpt-6.3-astra` medium, pin findings in regressions and rerun affected suites.
- [ ] 交付 / Commit bilingual results, reproducible commands, hashes, failures and outstanding gaps by path. Report local branch and commits. No main merge or push.
