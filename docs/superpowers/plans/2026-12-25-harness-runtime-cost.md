# Harness 运行成本 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让两种临时目录的审批判据一致，连续验证真实 Panel，并验证可控成本能否降低。

**Architecture:** Rust Core 持有状态与授权。Python 夹具核对磁盘、历史、回执。沿用 `matrix.py` 和 `e2e.py` 的配对样本。

**Tech Stack:** Rust 1.101.0、NSH 0.11.0、Python 3、macOS、SQLite。

**Spec:** [审批与性能设计](../specs/2026-12-25-harness-runtime-cost-design.md)

## Global Constraints

- 本树 `perf/harness-runtime-cost`，基线 `7cb87c938f`，先按 [README](../../../qa/harness/README.md) 设置 TMPDIR、CARGO_TARGET_DIR、可信暂存及退出清理。仅用合成数据，未确认免费授权时跳过真实模型并报告。
- 不改变执行前复核、Capability、TurnDriver、协议 v1、历史与自摘要隔离。发现安全失败停止对应实验。每次缺陷先保留失败样本再修复。按文件提交，无推送部署。

## Review Focus

1. 同一工作区通过别名访问时合法写入仍通过。
2. 同名异目录与链接替换不能伪造成功。
3. 取消后重新申请及撤权后拒绝不能复用旧回执。
4. 临时包空白和 Web 用量未呈现须能分别观察。
5. 缺成功配对或成功率下降不得产生提速结论。

---

### Task 1 审批回执

**Files:** `qa/harness/test_approvals.py`、`qa/harness/replay_approvals.py`、`qa/harness/replay.py`。必要时核查 `src/builtin_tools/file_ops/write.rs`。

**Interfaces:** `_write_receipt_matches_disk(state, call, path) -> bool`，由 `_run(active, script, checks)` 调用，保留 `effect_count`。

- [x] 按 README 构建 release server、subagents 并暂存。对同一程序和 IPC 根分别以系统 TMPDIR 和本树目录运行 `python3 -B -m unittest discover -s qa/harness -p test_approvals.py -v`。比较规范根、别名、等长路径、回执解析与磁盘事实，记录四个子用例。
- [x] 加入 `test_receipt_uses_canonical_workspace`，用真实目录、链接和合成回执验证下列结果。运行上一命令，确认失败点与真实失败一致。

```python
self.assertTrue(matches(alias / name, real / name))
self.assertFalse(matches(alias / name, other / name))
self.assertFalse(matches(alias / name, alias / name))
```

- [x] 若仅夹具根路径有误，固定规范工作区根，严格比较预期路径和字节，拒绝链接替换。若证据不同，按首次不一致的边界单独写失败测试，禁止放宽隐私规则。
- [x] 重跑两种目录，检查原有取消、重新授权、撤权、重复及跳过断言。提交 `git commit -m '修复审批回执与磁盘事实核对' -- qa/harness/test_approvals.py qa/harness/replay_approvals.py`，仅列实际改动。

### Task 2 真实双通道

**Files:** `qa/harness/dual_channel.py`、`qa/harness/desktop_approval.py`、`qa/nsh_s3_chat/README.md`。

**Interfaces:** `dual_channel.py --approvals` 读取同批 server、shell、Web 包，输出 `channels.json`、`panels/report.json`、`approvals/`。

- [ ] 核对锁定版 wasm-bindgen，按 Panel README 构建带 `tsx-panel` 的壳、Web 和窗口探针。用相同程序临时打包，记录窗口、输入框和首个可操作事件，定位白屏。 临时包 8 次中有 1 次超时，根因未确认。
- [x] 按 Harness README 原生直接启动连续运行两次，每次新目录。核实 IPC 无 TCP、独立 Gateway、四种审批、组合输入、流、336 token、历史与重启。失败时先固定复现输入，区分事件缺失与渲染丢失，修复后从头连续复验两轮。独立提交确认的缺陷。

### Task 3 配对测量和消融

**Files:** `qa/harness/{matrix,replay,e2e,benchmark,admission}.py` 及相应 `test_*.py`。

**Interfaces:** `rows.jsonl` 以版本、场景、冷热、配对 ID 匹配，`e2e.py` 生成 `report.json`。预热单列。

- [ ] `python3 -B qa/harness/benchmark.py --root . --label baseline`，保留 control 程序。按 README 跑 `admission.py` 有无索引及指纹、自摘要对照，按可节省的任务耗时排序。用已有事件和隔离诊断区分启动、模型、上下文、授权、工具、准入和交付。 已完成对照，未能独立拆出全部阶段的墙钟时间。
- [x] 对首个可控瓶颈固定一个输入，先测调用次数与返回值，再仅删除已证实重复的工作，重跑相同输入。被证伪则撤去实验改动并检查下一候选。复测前删除临时观测。
- [x] 运行 README 矩阵，角色仅 baseline、candidate，分别 `--cases all` 和 `--cases self_summary`，均 `--batches 2 --cold 5 --warmup 3 --hot 30 --seed 20251225`。若产品正确性改变，另以修复后优化前版本作基线。执行 `python3 -B -m unittest discover -s qa/harness -p test_e2e.py` 核实缺配对、成功率下降时拒绝提速结论。
- [x] 核对每版 560 和 70 条正式样本、失败和 P50/P95，按设计 95% 区间与两批方向判断。只提交通过消融的改动，复测 `--label after` 及 `--paired`。

### Task 4 回归与交付

**Files:** `qa/harness/RESULTS-2026-12-26.md`、`qa/harness/README.md`、`docs/reference/FEATURE_LOCATOR.md` 和受影响的 reference。

**Interfaces:** 去敏报告逐项引用本树 `graphify-out/verification/`，保留程序摘要与缺测。

- [x] 按设计交付清单运行 `bash qa/harness/check.sh`、工具兼容、Core、回归清单、CI 预算、Panel、工作区相关测试。设置真实程序变量运行完整 Python 套件，检查无意外跳过。受影响的最终程序重跑双通道。
- [x] 独立审查并复测修正。校对命令、链接、版本、覆盖范围、净行数与长期差距，运行 `python3 -B scripts/check_repo_contracts.py`，按路径提交文档。
- [x] `git merge-tree --write-tree main HEAD` 验证合并预览，核对分支状态及临时资源清理，报告未覆盖项，保留本树。
