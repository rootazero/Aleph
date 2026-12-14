# Zahir R6 测量交付实施计划 / Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** 交付可移植的回放和真实 Gateway 检查。Ship portable replay and real Gateway checks.

**Architecture** 原始采集端留在隔离实验室。仓库工具只消费日志，QA 只观察客户端。Keep collectors isolated. Analyze archived logs offline and check live client observations separately.

**Tech Stack** Python 3.11+ standard library, existing Aleph QA, Rust 1.99.1.

**Spec** [双语设计 / Approved design](../specs/2026-12-14-zahir-provider-incremental-design.md)

## Global Constraints / 全局约束

- 基于 c837250fc59e9aa6b8cc907c7b03948e36725434。只改工具、测试、QA 和文档。No production, DELTA or DELTA_HELD edits. Local commits only.
- E 指向相邻实验目录的 evidence。D 指向独立 delivery 目录，禁止写入 E。Use the sealed inputs read-only and retain follow-up evidence separately.
- 仓库自测独立于 E。不得将时间资格与矩阵结构混为一谈。Synthetic tests need no archive. Only the full verifier checks timing eligibility.

## Review Focus / 审查重点

1. 伪造一次成功构造，必须拒绝。Reject phantom noop builds.
2. 日志乱序、缺轮或混合进程必须失败。Reject missing, reordered or mixed frames.
3. 早期获取和写锁交叠只能扣一次。Count each overlap once.
4. 单行版本跳过共享 revision 合法，混合快照非法。Accept shared revision jumps, reject hybrids.
5. 返回重复通道或丢失实例必须失败。Reject duplicate or missing channels.

---

### Task 1 / 日志与统计 / Replay and statistics

**Files** Create scripts/provider_replay.py, scripts/measure_provider_updates.py and scripts/test_provider_updates.py.

**Interfaces** 从封存 tools/round6.py、analysis.py、tables_r6.py 移植。Port replay(path: Path) -> list, costs(a: int, b: int, waits: list, holds: list) -> tuple, produce(root: Path, prefix: str, out: Path) -> dict. Commands accept a single log or matrix directory, prefix and fresh output directory, respectively.

- [ ] 先写负例。Add synthetic frames and mutate the build counter, process, position and waits. Include the following checks.

    `def test_early_wait(self):`

    `    self.assertEqual(costs(0, 100, [(1, 31), (60, 63)], [(5, 30), (62, 72)]), (100, 67, 74))`

    `def test_rank(self):`

    `    self.assertEqual(pct(range(1, 31)), [15, 29, 30])`

- [ ] 运行 python3 -B -m unittest discover -s scripts -p test_provider_updates.py。Expect missing module, then verify rejection of broken fixtures after porting.
- [ ] 校验每进程 840 行、5 轮预热、8 模式、三个规模，识别挂载和顺序。Validate the complete 30-process grid and emit processes, runs, pooled, pairs and causal TSVs. Rerank after per-request subtraction.
- [ ] 重跑自测并执行 python3 -B scripts/measure_provider_updates.py "$E" series16 "$D/tables"。Expect 720 process cells, 96 pooled cells and diff -ru "$E/tables-series16" "$D/tables" empty.
- [ ] 提交 / Commit with git add scripts/{provider_replay,measure_provider_updates,test_provider_updates}.py && git commit -m 'test: replay provider event matrices and rerank individual reads'.

### Task 2 / 实服验证 / Live checks

**Files** Create qa/channels/measure_provider_updates.py and qa/channels/test_provider_updates.py. Modify qa/channels/measure_search_publication.py only to inject a runner with its original default. Update qa/channels/webhook_provider_lifecycle.py.

**Interfaces** run(binary: Path, rounds: int, exercise_fn=exercise), async exercise(clients, rounds), expected_versions(old, new, mode, index), validate_instances(rows, names). Reuse publication_window for changed batches. Preserve the old CLI and four-client framing.

- [ ] 写失败用例。Assert the following cases with unittest. Use an otherwise valid row for duplicates.

    `expected_versions([10, 10], [12, 10], "single", 0)`

    `self.assertRaises(ValueError, expected_versions, [10, 10], [12, 11], "all", 0)`

    `self.assertRaises(ValueError, validate_instances, [row, row], {"webhook"})`

    `self.assertRaises(ValueError, validate_instances, [], {"webhook"})`

- [ ] 执行 python3 -B -m unittest discover -s qa/channels -p 'test_*publication*.py' 并单跑 python3 -B qa/channels/test_provider_updates.py。Expect the new imports to fail initially.
- [ ] 参照 tools/live.py 与 channel.patch 实现四种补丁、摘要与版本验证，保留旧入口。Match the approved patch values and mode classifier response. Check SHA-256 of service, NUL and channel ID against Resource descriptor ID, schema contract, positive revision and exact names.
- [ ] 重跑两套自测。Run python3 -B qa/channels/measure_provider_updates.py --server "$SERVER" --rounds 35. Expect 140 bracketed writes, three concurrent reads each, zero mixed batches. Recheck the original publication entry.
- [ ] 按 E 中 webhook3、feishu3、auth、network-live、network-bind 的 cmd 使用工作树脚本，改写输出到 D。Require all five exit codes zero. Preserve original failures.
- [ ] 提交 / Commit with git add qa/channels/{measure_provider_updates,test_provider_updates,measure_search_publication,webhook_provider_lifecycle}.py && git commit -m 'test: check live Search updates and channel instance discovery'.

### Task 3 / 回归、文档和审阅 / Verification, docs and review

**Files** Update docs/reference/ARCHITECTURE.md and docs/reference/FEATURE_LOCATOR.md. Create docs/superpowers/runs/2026-12-13-zahir-provider-incremental.md and separate delivery evidence.

**Interfaces** Use Task 1 TSVs, Task 2 logs and archived commands.json. Record every command and exit, binary hashes, all exclusions and failure dispositions. 原始计时不重采。No candidate comparison or production gain.

- [ ] 核对 git diff --exit-code c837250fc5 -- src Cargo.toml Cargo.lock。Check the unchanged Core against clean8 and clean-default, both 22014 passed, 43 ignored. Verify both macOS checks, targeted tests, examples, audits, Clippy, Graphify, fmt and patch checks. Rerun affected tests.
- [ ] 报告逐项回答 16 问，写出实验限制与反证。Document all sixteen answers, attribution boundaries, risks, line deltas and source links. Refresh the scoped graph.
- [ ] 运行 git diff --check，单独提交三份文档。Commit the three documents with git commit -m 'docs: report measured provider update boundaries'.
- [ ] 只读整分支审阅后复核每条意见并验证修订。Resolve independent review findings. Verify git status --short is empty.
- [ ] 以新进程执行 python3 -B "$E/tools/verify_session.py" "$E"。Expect checked series16. Seal D independently and verify every digest from a fresh process. Retain both directories and the isolated branch.
