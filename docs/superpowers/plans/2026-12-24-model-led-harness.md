# 模型主导的共享 Harness 实施计划

执行结果见 [2026 年 12 月 25 日验证记录](../../../qa/harness/RESULTS-2026-12-25.md)。下面保留执行前的检查清单和拟议签名。实际接入以 [运行示例](../../../crates/aleph-harness-runtime/examples/minimal.rs) 为准。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让开发者只接入模型和获准的工具即可运行 Agent，让模型自主选择策略、执行方法和工作上下文。

**Architecture:** `aleph-harness-runtime` 推进同一个回合状态机。独立入口绑定内存消息，Aleph 入口绑定 Core 的事件视图和受控执行器，子代理只保留调度和不透明句柄。

**Tech Stack:** Rust 1.99、edition 2021、Tokio、async-trait、Cargo、Python 3、现有 Panel 测试驱动。

**Spec:** [已批准设计](../specs/2026-12-24-model-led-harness-design.md)

## Global Constraints

- 只在 `.worktrees/model-led-harness` 分支目录执行。`CARGO_TARGET_DIR`、临时文件和测试配置放在此目录下。禁止在主工作区写入。
- 不引入产品依赖到共享库，不增加第二个循环，不发布外部包。存量事件必须能回放。
- 宿主逐次授权，保留安全审查、受保护输入、租约、硬预算、幂等和审计。禁止将敏感载荷交给子进程。所有动态能力走 Capability。
- 同时验证 Desktop IPC 和独立 Gateway。按 `9908d56957` 和改后同一口径测量，报告距离 100 倍和减半的实际差距。
- 每项先红后绿。每项收尾用 `git diff --check`、对应测试和按路径提交，不提交基准临时文件。代码注释英文，文档中文。

## Review Focus

1. 同一 ID 但参数不同，拒绝冲突且不执行第二次。
2. 工具返回后撤权，屏蔽输出且不重试执行。
3. 正文和工具同时出现，流式正文不重复，工具结果不遗漏。
4. 模型生成期间用户插话，最终答复不能吞掉未读输入。
5. 旧版本的自写摘要和注入式摘要不能覆盖新消息或获取系统权限。

---

### Task 1: 固定可复现的对照

**Files:** `qa/harness/benchmark.py`、`qa/harness/README.md`、`crates/aleph-harness-runtime/tests/control.rs`、`src/harness/tests/act.rs`。

**Interfaces:** `python3 qa/harness/benchmark.py --root . --label baseline` 输出机器可读的工作负载、样本数、成功率、P50/P95 和生产代码行数。真实服务数据与模拟数据分开。

- [ ] 写最小对照。固定本地脚本模型的回答、工具失败后新调用、长历史和多轮序列，断言 `assert samples and all(s > 0 for s in samples)`，错误回合单列。
- [ ] 先验证空样本失败，再使用相同的发布构建参数测循环及可归因的干预路径。记录机器、提交、命令、输入和原始结果。无法运行的真实服务单列。
- [ ] 跑 `cargo test --locked -p aleph-harness-runtime`、`cargo test --locked -p aleph-subagents-provider --test harness_ports`、`cargo test --locked -p alephcore --lib harness::tests::`，保存基线，提交测量工具。

### Task 2: 共享状态机和独立入口

**Files:** `crates/aleph-harness-runtime/{Cargo.toml,src/lib.rs,src/ports.rs,src/agent.rs,tests/agent.rs,examples/minimal.rs}`、`qa/harness/package.sh`。

**Interfaces:** `Model::respond(&mut self, request: Request<'_>) -> Result<Reply, E>`、`Tools::catalog(&self) -> &[Tool]`、`Tools::execute(&mut self, batch: Batch<'_>) -> Result<Vec<Observation>, E>` 均由共享库定义，模型与执行方法异步。`HarnessLoop::run_agent` 接受模型、工具、输入及可选运行参数，返回带状态和用量的结果。模型正文、结构化调用、图片和供应商私有续接信息分别表示。

- [ ] 在 `tests/agent.rs` 写 `text_and_calls`、`mismatched_results`、`revoked_retry`、`same_id_conflict`、`cancel_and_budget`。断言 `assert_eq!(executions, 1)`、`assert_eq!(deltas.concat(), reply_text)`，缺失、多余、重复结果均失败。跑 `cargo test -p aleph-harness-runtime --test agent` 确认接口缺失。
- [ ] 提取模型响应和工具结果驱动的阶段转换。独立入口提供顺序工具辅助实现、内存历史、流式回调和有界取消。工具结果按 ID 配对和排序，传输错误不得导致整批重执行。
- [ ] `cargo test -p aleph-harness-runtime` 通过。`bash qa/harness/package.sh` 在分支内独立 Cargo 工作区解包，构建只依赖打包产物的消费者并运行，拒绝产品依赖，提交共享入口。

### Task 3: 本地和子代理迁移到同一套阶段转换

**Files:** `src/harness/agent.rs`、`src/harness/agent/{control,remote,phases,think}.rs`、`crates/aleph-subagents-provider/{src/runner.rs,tests/harness_ports.rs}`、`shared/protocol/src/subagents_provider.rs`、任务 2 的共享库和 `tests/control.rs`。

**Interfaces:** `HarnessLoop` 统一推进模型、工具、结束阶段。外部消费者继续调用 `run_agent`。`NativeControl` 使用 Core 事件，`WorkerPorts` 通过 `BeginTurn`、`InvokeModel`、`ExecuteTools`、`Finalize` 驱动同一状态。传输只传已有范围绑定的句柄与阶段数据。

- [ ] 扩展 `worker_sequences_model_tools_and_finalization` 和 `pending_followup_counts_towards_limit_and_cancel_stops_before_turn`。新增 `followup_during_answer`、乱序与错误作用域测试。断言 `assert_eq!(finalizations, 1)`，不丢追问且拒绝非法推进。先运行任务 1 的三组测试验证新增反例。
- [ ] 移除旧 `HarnessPorts` 和重复的按轮控制实现。保留实际取消、分裂、检查点、验证契约、用量和硬限额。必要时同步升级 `SUBAGENTS_PROVIDER_PROTOCOL` 并验证旧协议在执行前失败。
- [ ] 重跑任务 1 的三组测试及独立消费者，确认 `rg 'impl HarnessPorts' src crates` 无残留，提交迁移和旧接口使用者的迁移说明。

### Task 4: 分离策略、执行证据和重试授权

**Files:** `src/harness/agent/{act,prompt,think}.rs`、`src/harness/agent.rs`、`src/harness/tests/act.rs`、`src/tools/{fallback_registry,no_progress}.rs`、`src/thinker/nudges.rs`、`src/builtin_tools/goal.rs`、`src/session/tool_execution.rs`、`src/tools/scoped/tests.rs`。

**Interfaces:** 使用 `ToolExecutionState`、`ToolExecutionSettlement`、`ToolError::OutcomeUnknown`、`ToolError::OutputWithheld` 和调用身份。执行权仍归 `ScopedToolService` 及其授权链。错误报告不指定替代工具顺序。

- [ ] 先写 `confirmed_failure_allows_new_call`、`unknown_survives_unrelated_success`、`withheld_never_reexecutes`、`revoke_before_retry`、`no_forced_recovery_order`。分别断言调用次数为 2、1、1、1，错误不含 `ladder_must_be_climbed_before_fail`。保留现有未知结果测试。运行 `cargo test -p alephcore --lib harness::tests::` 记录失败。
- [ ] 同批和跨批分开处理重复投递及新调用。核对持久化证据，未经核实的写入不能自动重放。显式拒绝、超时、撤权和取消各自结算。保护嵌套调用、守卫改写和受保护输入。移除默认路径强制恢复、重复催促和代选策略，保留显式能力，删除未被使用的注册项和提示。
- [ ] 运行 `cargo test -p alephcore --lib`，覆盖工具授权、会话恢复、模型提示、目标规划及子代理。核查真实副作用计数和脱敏日志，提交。

### Task 5: 让模型提交自己的工作摘要

**Files:** `src/builtin_tools/sessions/{compact_tool,context_view}.rs`、`src/context/compact/manual.rs`、`src/harness/agent/think.rs`、`src/executor/builtin_registry/definitions.rs`。

**Interfaces:** `SessionCompactArgs` 增加 `summary: Option<String>`，与 `instructions` 互斥。模型自写摘要须带 `ranges` 和 `revision`。沿用 `compact_ranges_for_dispatch`，在当前上下文策略批准和版本复验后原子应用。

- [ ] 在现有 `with_compact_history` 夹具写 `self_summary_preserves_originals`、`stale_summary_is_atomic`、`summary_cannot_change_role`。断言 `assert_eq!(summarizer_calls, 0)`、拒绝后版本和原文不变，覆盖保护范围和三种模式。先跑 `cargo test -p alephcore --lib context::compact::manual` 验证失败。
- [ ] 复用现有范围及提交逻辑，原始记录继续可查，历史摘要永不升级为指令。原有生成路径保持兼容。默认仅呈现客观资源数据，窗口硬限制按已授权模式恢复，失败时返回可见原因。
- [ ] 重跑上述测试、`cargo test -p alephcore --lib builtin_tools::sessions` 和任务 4 回归。确认模型实际获得 schema 并能调用，提交。

### Task 6: 补齐门禁、运行双通道并交付

**Files:** `src/harness/tests/budget.rs`、`.github/workflows/repo-contracts.yml`、`qa/harness/dual_channel.py`、`qa/first_ai_desktop.py`、`qa/subagents/provider_lifecycle.py`、`docs/reference/{FEATURE_LOCATOR,HARNESS_PHILOSOPHY,SUBAGENTS_CAPABILITY,SUBSYSTEM_ROUTING,TOOL_SYSTEM,SECURITY}.md` 和实际影响的上下文文档。

**Interfaces:** `python3 qa/harness/dual_channel.py --help` 列出服务器和宿主路径。测试复用已有的本地模型、隔离目录与 Panel 驱动。CI 同时验证共享库、宿主预算和独立打包。

- [ ] 添加共享库和 companion 清单遗漏、具体后端依赖及预算回归测试。临时违规夹具必须使检查失败。修正覆盖范围，禁止靠搬文件绕过行数约束。
- [ ] 执行 `cargo test --workspace` 可行范围内的完整相关测试、CI 同款预算检查和独立消费者。双通道并行验证真实 Panel 的批准、拒绝、取消、撤权、恢复，确认 Gateway 停止后桌面可独立工作。记录通过和未通过项。
- [ ] 用任务 1 的命令改 `--label after`，核对相同输入与成功率，分列时延、调用、Token、费用和代码行差异。真实模型缺失不外推。更新引用及文档，核对所有链接和旧接口残留。提交并独立审阅全分支。
