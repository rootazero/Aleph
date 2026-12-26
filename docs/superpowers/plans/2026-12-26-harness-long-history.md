# 长历史授权与预算扫描实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**目标**　测量并消除同一次请求内可证明多余的工作，查清两端故障，补 Core 回归。

**架构**　保留 Core 授权、原始记录、模型控制的工作投影与硬预算。只在同一事务、视图和授权范围内复用数据。UI 仍使用共享 Panel。

**技术栈**　Rust 1.101.0、NSH 0.11.0、wasm-bindgen 0.2.129、Python 3、Swift、Node。

**设计**　[方案 B](../specs/2026-12-26-harness-long-history-design.md)，用户已批准连续执行。

## 全局约束

- 以 `1b2acd81ff` 为基线。只在 `.worktrees/harness-long-history` 工作，编译、缓存和去敏证据隔离。Graphify 只运行无 AI 更新。按手册暂存受信程序和 IPC，退出时清理。禁止合并、推送或部署。
- 互斥串行，正常压力、可用至少 60%、交换至多 5300 MiB 且无其他 rustc 才启动。每秒检查，压力异常、可用低于 35%、交换增加超过 128 MiB 或超过 5350 MiB、进程组 RSS 超过 10 GiB 时停止。单编译任务，禁增量和调试信息。禁止放宽或循环重试。
- 种子 20251225。使用合成数据和已获授权的无新增费用模型。中文文档、英文代码注释。保留失败与退出码，不记录正文、身份或密钥。所有任务按路径单独提交。

## 审查重点

1. 工具返回后相同调用 ID 属于另一回合，不能继承审批。
2. 读取期间撤权或删除后重建同名会话，旧结果不得发送。
3. 混合文字和推理内容在取整阈值处的 token 分类必须不变。
4. 组合结束后没有新的输入事件，也应能点击发送一次。
5. 窗口在前台但无输入框，必须区分锁屏、渲染与辅助功能失效。

### Task 1: 基线与可复验证据

涉及 `target/qa/`、`qa/harness/README.md`、`scripts/check_core_regressions.py`。输入为归档、Git 提交和工具链，输出为完整日志、退出码、逐秒采样和版本表。

- [ ] 核对归档 187 项与子模块提交，用 `tools/axes.py` 重算两个摘要，逐字节一致。只对源码副本做 `git apply --check`。查询更新后的图谱并回源。
- [ ] 用隔离保护脚本运行 `RUST_MIN_STACK=33554432 cargo test --locked -p alephcore --lib`。先确认沙箱依赖。只有完整日志才运行 `python3 -B scripts/check_core_regressions.py core <日志> --platform macOS`，分别保存通过、忽略和清单差异。停测后保留缺口，继续独立验证。
- [ ] 对照 `qa/harness/benchmark.py --root . --label baseline` 与 `qa/harness/admission.py`，留存基线程序和有无索引结果。

### Task 2: 双端故障

涉及 `interfaces/panel/App.test.tsx`、`interfaces/panel/modules/Chat.tsx`、`qa/nsh_s2_shell/session_restart.py`、`qa/nsh_s2_shell/session_restart_ax.swift`、`qa/nsh_s3_chat/run.py`、两个目录下的 `web-panel.cjs` 与 `web-chat.cjs`。输入为合成草稿和授权夹具，输出为按条件计数的事件时序与首次失败。

- [ ] 增加按钮测试，组合开始和结束之间不发送，结束后不再更改草稿，直接点击按钮。断言 `expect(rpcParams(app, "chat.send").length).toBe(1)`，核对内容和未结束时的禁用状态。运行 `just panel-tsx-test` 或同一 NSH 测试入口的定向测试，保留首次结果。
- [ ] 交错跑 390/1100、原生 TLS 和反代，核实遮挡、组合、草稿、授权、重连、队列、流式终态、审批、手机提醒、336 token 和实际写入。若按钮状态不随组合变化且可复现，使 `canSubmit(): boolean` 读取同一响应式来源，删除重复状态。复跑原失败序列，不能强制点击。
- [ ] 用同一合成草稿对照直接运行、包内执行、NSWorkspace 与数据目录位置，记录锁屏、前台、窗口、首帧、辅助功能树、IPC 与输入框。关键条件各优先 8 次，锁屏不能算白屏。先为已复现根因加入失败断言，修复后逐条件复测。无归因时保留分母与下一实验。
- [ ] 按实际变更路径提交正确性修复或回归，冻结优化前版本。

### Task 3: 授权读取和预算扫描的独立消融

涉及 `src/context/compact/request.rs`、`src/context/compact/request_tests.rs`、`src/session/store.rs`、`src/context/budget/pressure.rs`，实验副本放 `target/qa/`。输入为同一夹具的当前授权视图，输出为匿名计数、配对耗时、等价检查和保留决定。

- [ ] 在隔离副本中按设计扩展历史探针，区分文件会话、内存与磁盘 SQLite、活动 actor、首次及热读。测 20/100/500 轮、1/16 KiB、8/32/96/192 工具、追加、摘要及撤权。逐请求记录读取、锁、复核、预算、序列化、独占时间、重叠并集和残差，交错计时开关。
- [ ] 对照读取中撤权、并发追加、截断、同名重建、折叠提交和失败回退，断言旧投影不派发、来源失败不按版本变化重试。检查 `projection_events` 与 `validate_view_sources` 的事务边界。无同视图重复则保留读取代码。发现可消除的同视图重复时，先使读取次数断言失败，再复用已验证的只读局部变量并复测。
- [ ] 预算先验证 `assert_eq!(estimate_tokens_aware("中a", 3.5), 1)` 的预期是否符合基线算法，按基线逐条冻结空串、非正比例、双语、推理、图片、工具与预算边界。在隔离副本先断言一次估算只分析一次文本，用实际扫描次数验证失败。候选 `analyze_text(text: &str, prose_ratio: f64) -> (usize, f64)` 保留原比例计算顺序并传回总字符数。复用比例与总数，逐例对照旧版分类和压力，运行 `cargo test --locked -p alephcore --lib context::budget`。
- [ ] 按设计主指标以同二进制测噪声，分测单项和组合，两批各 5 冷、3 预热、30 暖。仅保留两批同向、超噪声、配对 95% 区间下界大于 1、独立复测成立且语义一致的候选。单独提交通过的改动，撤回未证实的改动，移除生产探针。

### Task 4: 验收与交付

涉及 `qa/harness/`、`docs/reference/FEATURE_LOCATOR.md`、`docs/reference/AGENT_LOOP_CONTEXT_BUDGET.md`、相关手册和报告。输入为基线、修复版及候选版，输出为可复验报告和清单。

- [ ] 用 `bash qa/session_order/run.sh`、`bash qa/harness/check.sh`、`cargo test --locked -p aleph-slot-api --test tool_compat`、`python3 -B scripts/check_repo_contracts.py`、CI Harness 预算、Core 全量与清单、Panel、Web、Shell 和聊天套件验证。核对两种临时目录、父子兄弟隔离、旧审批失效、同输入新审批、跨轮 ID、重试、重复交付、未知结果及扣留。真实服务端下 Python 须无跳过。
- [ ] 按 [README](../../../qa/harness/README.md) 构建 release 服务、子代理、TSX 壳、Web 和探针，用 `matrix.py`、`replay.py`、`e2e.py`、`matrix_details.py` 按设计两批跑八项和自摘要。逐批及合并检查缺对、成功率、各阶段耗时、费用、用量和资源。执行 `benchmark.py --paired` 和索引对照。冷 P95 追加样本后再定性。
- [ ] 独立审查差异，超时缩小范围重启。修正并复测后以全新目录连续两次运行 `python3 -B qa/harness/dual_channel.py --approvals` 并提供手册指定的程序参数，核验 IPC、Gateway、组合输入、审批、取消、撤权、流式、历史、用量和重启。
- [ ] 更新定位和参考文档，校验链接及 `git diff --check`，按路径提交。报告生产和测试增删、距 100 倍和 989,582 行的差距及未测项。`git merge-tree --write-tree main HEAD` 预览，归档后核验 `shasum -a 256 -c SHA256SUMS`。
