# Loop Core Stage 2 Implementation Plan / 循环核心阶段 2 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 串行与并行两条 Act 路径共用一条单调用流程（准入 → 执行 → 提交），差别只剩调度方式；并消除 G6 列出的分歧。

**Architecture:** `src/harness/agent/act.rs` 内拆出三个按调用工作的方法：`admit_call`（开始回调、trace、请求与 journal、护栏、跨批失败拒绝、批内备忘命中）、`execute_call`（返回自首次 poll 计时的 future 与在途登记）、`commit_call`（有效输入标记、预算、落盘、完成回调，返回失败记忆的变化）。`act_serial` 逐个串起三步并立即更新失败记忆；`act_parallel` 先按请求序准入全部调用，再以 `buffer_unordered` 执行，按完成序提交，组末按请求序更新失败记忆。名称修复移到 `dispatch_batch` 分组之前，每批读一次工具清单。

**Tech Stack:** Rust 1.99, tokio, futures `buffer_unordered`；无新依赖。

**Spec:** `docs/superpowers/specs/2026-12-01-loop-core-roadmap-design.md` § Stage 2

**Baseline:** `loop-core` @ `dfddf3a9d`（阶段 1 验收，`docs/superpowers/runs/2026-12-01-loop-core-baseline.md`）。harness 实测 5423 行，`CEILING` 5423。

## Global Constraints

- 工作区 `.worktrees/loop-core`，分支 `loop-core`；不碰 `main`，不推送。
- 只改 `src/harness/agent/act.rs` 与 `src/harness/tests/*`，以及引用被删方法名的注释。不碰 `src/tools/scoped/`、`interfaces/webchat`、`desktop/`、`src/gateway/server/`；不改 `SessionEvent` 与 trace 事件形状。
- `src/harness` 保持 12 文件；每次提交行数 ≤ `CEILING`，只降不升，不靠压缩代码凑数。
- 必须保持（设计文档 Stage 2）：失败记忆串行逐调用即时更新、并行组末按请求序更新；sanitize 改写后整组并行度降为 1；同批重复与私有 JSONL 强制串行；并行调用的时钟自首次 poll 起；完成序的实时回调；结果按请求序进入提示；阶段 1 的收尾、取消、转向行为。
- 私有 JSONL 输入：不做名称修复、不带 identity、不进缓存键、不经预算、护栏启用时拒绝。
- 除下表点名的用例外，不改既有断言；必须改时在提交说明写理由。
- 测试命令前置 `export CARGO_TARGET_DIR=$PWD/target RUST_MIN_STACK=33554432 CARGO_PROFILE_TEST_DEBUG=0`。本机一次全量测试编译约 20–50 分钟，可让多个任务的 RED 共用一次编译，但提交保持分开，并在台账记录。

## Review Focus

1. 并行组的完成回调仍按完成序，时长为各自执行时长（`act_parallel_fires_live_done_in_completion_order_with_real_durations`、`queued_parallel_call_is_timed_from_its_own_start_not_admission`）。
2. 护栏改写仍让整组串行（`guardrail_rewrite_serializes_the_parallel_batch`），拦截只跳过该调用（`tool_call_guardrail_block_applies_on_parallel_fast_path`）。
3. 名称修复改变并发归类后，被修复的调用确实进入并行组，且请求日志记录修复后的名字（Task 2 `a_repaired_name_joins_the_parallel_group`）。
4. 私有输入的结果从不进预算（Task 1 `private_input_result_is_never_spilled`）。
5. 组中途存储失败时，每个调用仍恰有一个答案（`group_abort_*`、`serial_abort_answers_every_call_in_the_group`、`an_unknown_request_*`）。

---

### Task 1: 共用提交（G6：完成回调与预算）

**Files:**
- Modify: `src/harness/agent/act.rs`
- Test: `src/harness/tests/act.rs`

**Interfaces:**
- Produces: `commit_call(&self, session_id, turn_id, call: &NativeToolCall, private: bool, outcome: JournaledOutcome, dur_ms, callback, iteration, budget_turn_id) -> Result<Committed, HarnessError>`，其中 `Committed { memo: Option<bool>, output: Option<ToolOutput> }`：`memo` 同今天的 `commit_parallel_outcome`（`true` 清空，`false` 记录），`output` 是预算后的输出，供串行备忘使用。`commit_parallel_outcome` 删除。

- [ ] **Step 1: 写失败测试**

| 测试 | 断言 |
|---|---|
| `parallel_done_callback_sees_the_budgeted_output` | 两个可并行调用、预算 10 token：被溢出的那个，完成回调拿到的输出与落盘的 `ToolResult` 相同（含 `[Full output persisted: `）。今天回调拿到的是预算前全文 → RED |
| `private_input_result_is_never_spilled`（特征测试） | 私有 JSONL 调用返回超预算文本：落盘与回调都是原文，`TurnResultBudget` 未记录该调用 |

- [ ] **Step 2: 运行确认失败** — Run: `cargo test --lib harness::tests::act`；Expected: 第一条 FAIL，第二条 PASS。
- [ ] **Step 3: 实现** — `act_serial` 执行后的 `match outcome` 与 `commit_parallel_outcome` 合并为 `commit_call`。成功：非私有时 `apply_turn_budget`，落盘，回调传预算后输出；失败：`compose_tool_error_msg`、`persist_tool_error`、回调。有效输入标记在两种结局前写入。串行用 `output` 填批内备忘，按 `memo` 立即 `clear_failures` / `record_failure`；并行存入 `memo_updates`。
- [ ] **Step 4: 运行确认通过** — Run: `cargo test --lib harness::`；Expected: 仅基线 `per_tool_budget_overrun_recovers_as_tool_error_not_run_abort` 失败；行数守卫绿。
- [ ] **Step 5: Commit** `refactor(harness): one commit path for serial and parallel tool calls`

### Task 2: 共用准入，名称修复移到分组前（G6：名称修复）

**Files:**
- Modify: `src/harness/agent/act.rs`
- Test: `src/harness/tests/act.rs`

**Interfaces:**
- Consumes: `commit_call`（Task 1）
- Produces: `admit_call(&self, session_id, turn_id, call: NativeToolCall, memo: &HashMap<(String, String), ToolOutput>, callback, iteration) -> Result<Admission, HarnessError>`，`enum Admission { Settled { executed: bool }, Ready(AdmittedCall) }`，`struct AdmittedCall { call, private_input: Option<Value>, journal: Option<ExecutionJournal>, cache_key: Option<(String, String)>, sanitized: bool }`。`Settled` 覆盖：私有输入被护栏拒绝、护栏拦截、跨批失败拒绝、批内备忘命中（`executed: true`）。并行路径传空备忘。
- `dispatch_batch` 在算并发声明之前读一次 `dispatchable_list()` 并对非私有调用做名称修复；`act_serial` 去掉 `offered_defs` 参数。读清单仍在第一组的转向检查之前。

- [ ] **Step 1: 写失败测试**

| 测试 | 断言 |
|---|---|
| `a_repaired_name_joins_the_parallel_group` | 并行度 4，两个可并行的 200 ms 调用，其一名字大小写错误：两者区间重叠，总时长 < 350 ms；`ToolCallRequested` 记录修复后的名字。今天错名的声明为 `Global`，整批串行 → RED |
| `duplicate_calls_in_one_batch_run_once`（特征测试，若现有用例未覆盖） | 同批两次相同调用：工具执行 1 次，两条 `ToolResult`，第二条 `latency_ms == 0` |

- [ ] **Step 2: 运行确认失败** — Run: `cargo test --lib harness::tests::act`；Expected: 第一条 FAIL。
- [ ] **Step 3: 实现** — PASS 0 与串行循环的准入代码改为调用 `admit_call`；`act_parallel` 的 `blocked`、`skip`、`sanitized` 三个并列数组由 `Admission` 取代，`sanitized` 仍使整组并行度为 1。私有输入在 `admit_call` 中投影，不做修复、不带 identity。
- [ ] **Step 4: 运行确认通过** — Run: `cargo test --lib harness::`；Expected: 同 Task 1；`g3_repairs_case_mismatched_tool_name`、`g3_does_not_repair_when_lowercase_is_also_unknown`、`fixed_jsonl_calls_project_before_trace_and_replay`、`src/harness/tests/guardrails.rs` 全绿。
- [ ] **Step 5: Commit** `refactor(harness): admit serial and parallel tool calls the same way`

### Task 3: 共用执行（G6：时钟、在途登记、私有执行）

**Files:**
- Modify: `src/harness/agent/act.rs`
- Test: `src/harness/tests/act.rs`

**Interfaces:**
- Consumes: `AdmittedCall`（Task 2）
- Produces: `execute_call(&self, session_id, turn_id, admitted: &mut AdmittedCall, cancel: CancellationToken) -> (BoxFuture<'static, (JournaledOutcome, u64)>, Option<InFlightGuard>)`。future 自首次 poll 计时，包含 `with_tool_admission`、`with_call_identity`、`ExecutionJournal::scope`，私有输入走 `execute_shell_jsonl`。并行的 `aborting` 检查留在 `act_parallel` 的包装里。

- [ ] **Step 1: 写测试**

| 测试 | 断言 |
|---|---|
| `serial_call_is_timed_from_its_own_start`（有意改变） | 慢会话写入（每次 `emit` 等 150 ms）下的单个 10 ms 调用：`ToolResult.metadata.latency_ms < 100`。今天串行时钟从写请求前开始 → RED |

- [ ] **Step 2: 运行确认失败**；**Step 3: 实现** — 两条路径都用 `execute_call` 构造 future；串行 `await` 它，并行包入 `aborting` 检查后交给 `buffer_unordered`。删去重复的 future 构造与 `started_at` 数组；合成错误（护栏、跨批拒绝）仍用准入时的 `Instant`。
- [ ] **Step 4: 运行确认通过** — Run: `cargo test --lib harness::`；Expected: 同 Task 1。
- [ ] **Step 5: Commit** `refactor(harness): one execution future for serial and parallel tool calls`

### Task 4: 阶段 2 验收

**Files:**
- Modify: `src/harness/tests/budget.rs`（`CEILING` 降到实测值并补一段说明）、`docs/superpowers/runs/2026-12-01-loop-core-baseline.md`（追加阶段 2 结果）、`act.rs` 中过期的分区注释（"Shared helpers" 横幅、`emit_cross_batch_refusal` 的说明）

- [ ] **Step 1: 全组测试** — `harness::`、`session::`、`orchestrator::`、`agents::`、`tools::scoped`、`gateway::session_snapshot`；Expected: 失败集合等于基线集合。
- [ ] **Step 2: Lint** — `cargo clippy -p alephcore --all-targets`；Expected: 改动行无新告警。
- [ ] **Step 3: 真机** — 重建 server，`qa/run_halt/run.sh` 的 truncated、stop、steer、crash、cap 全部重跑。
- [ ] **Step 4: 独立审阅** — 只读审阅 `dfddf3a9d..HEAD`（`gpt-6.2-sol`，失败时换 `kimi-3.1-pro`），重点即上面的 Review Focus。Critical/Important 先写失败测试再修。
- [ ] **Step 5: 同步上游** — `git fetch`；有新提交则合并 `origin/main` 并重跑 Step 1。
- [ ] **Step 6: Commit** `test(harness): ratchet the line ceiling after stage 2`，然后向用户报告，并为阶段 3 写计划。

## Self-review / 自查

- 覆盖：设计 Stage 2 的每条“必须保持”都有既有或新增用例；G6 的四处分歧（回调输出、私有预算、失败记忆时机、名称修复）分属 Task 1、1、1、2。
- 有意改变的行为两处：并行完成回调改为预算后输出（与落盘、历史回放一致）；串行时长改为执行时长（与并行一致）。两者都在提交说明写明。
- 未纳入：阶段 1 延后的小项（会话日志诊断把未请求即关闭的调用报为 `ReceiptWithoutDispatch`；`src/agents/subagent_tool/spawn.rs:287` 等处对任何强制结束都写 "iteration limit"；`src/harness/deps.rs:45` 文档不准；超大批次的子任务时限下限）。`deps.rs` 一条并入阶段 3。
