# 会话与启动固定成本 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 分离可靠性故障、测试器等待和产品关键路径，保留经独立复测证实的改动。

**Architecture:** Rust Core 持有会话和授权。沿用 Python 回放器和真实双通道，实验数据独立于正式计时。

**Tech Stack:** Rust 1.101.0、Python 3、NSH 0.11.0、wasm-bindgen 0.2.129。

**Spec:** [已批准的设计](../specs/2026-12-26-harness-fixed-cost-design.md)

## Global Constraints

- 基线 `d544ad1ad5854e4c48cdf1465d40d150788d53ca`，工作树 `perf/harness-fixed-cost`。执行[验证说明](../../../qa/harness/README.md)中的私有暂存、锁定构建和清理流程。
- 每批 5 冷、3 预热、30 暖，两批，种子 20251225。原始失败不得覆盖。只用合成输入，不采集身份、正文或私有载荷。
- 保持授权、交付、租约、锁、刷盘和审计不变量。每个新发现先建立失败测试，分项提交，撤回没有收益的性能改动。

## Review Focus

1. 端点先于首次轮询就绪时，计时不能推断出负等待。
2. 并行子阶段交叠时，独占时间只扣除区间并集。
3. 跨秒或首次激活必须写入真实状态。
4. 视图更新后旧的标签引用不能冒充一次有效按压。
5. 成对记录缺失或安全停测时不得公布加速比。

### Task 1 基线与可靠性

- [ ] 核对 `plugins` 和 `skills` 的 gitlink，在工作树分别准备基线与候选 target。按 README 构建 `aleph-server`、`aleph-subagents-provider`、壳、Web 和探针，检查 SHA256 与版本。
- [ ] 用 `qa/harness/dual_channel.py --approvals` 运行基线。对直接、包内、NSWorkspace 三种启动记录窗口与输入框，NSWorkspace 至少八次。用 `assert selected_tab == 'context'` 的等价可观察结果、实际请求和 336 token 对照失效引用。默认与规范目录分别运行 `test_approvals`，检查实际写入。
- [ ] 对已复现问题保留失败日志，按最早偏差修复、同条件重跑并单独提交。产品修复另建修复后基线。

### Task 2 分段实验

- [ ] 在 `qa/harness/test_fixed_cost.py` 写 `test_overlapping_intervals`，断言 `covered_ns([(1,5),(3,8)]) == 7`，以及 `test_first_poll_ready`，断言 `covered_ns([]) == 0`。运行 `python3 -B -m unittest discover -s qa/harness -p test_fixed_cost.py` 确认缺失接口。
- [ ] 在 `qa/harness/fixed_cost.py` 实现 `covered_ns(intervals: list[tuple[int,int]]) -> int`，排序合并，拒绝倒置区间。重复测试须通过。沿 `qa/harness/replay.py` 的 `Host.start` 记录单调时刻，未知就绪保留界限。
- [ ] 按设计表依次对 `src/gateway/session_store/file_backend/{mod,meta}.rs`、`src/harness/agent/think.rs` 和 `src/bin/aleph-server/main.rs` 做受控实验。按状态核实 `assert writes == 1` 针对首次激活与跨秒路径，复核已有故障注入、并发、重启测试。分别输出每任务分段、残差与上限。
- [ ] 先导同版交错估计噪声。固定 `qa/nsh_s3_chat/fixture_provider.py` 的标准 300 ms，另做无等待对照。按设计排名，先失败测试再单因素消融，逐个复测，删除临时诊断，提交有消费者的脚本与合格改动。

### Task 3 验收与审查

- [ ] 沿 README 执行 `matrix.py` 和 `matrix_details.py`，验证 `assert len(rows) == 630` 每版，预热 54。用 `e2e.py` 检查缺配对时 `assert result['speedup'] is None`，独立跑三项负例和目标复测，冷尾另增至少 30 对。
- [ ] 运行设计列出的全套回归、预算、真实 Core Python、微基准及索引对照。最后在新目录连续两轮 `dual_channel.py --approvals`，分测原生 TLS 与反代。保留所有退出码与未覆盖项。
- [ ] 更新 `qa/harness/README.md`、本轮结果报告、`docs/reference/FEATURE_LOCATOR.md` 和涉及的 reference，核查链接。独立审查、逐条回归、隔离预览最新 main。执行 `shasum -a 256 -c graphify-out/verification/SHA256SUMS` 校验去敏归档。
