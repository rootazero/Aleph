# Loop Core Stages 0–1 Implementation Plan / 循环核心阶段 0–1 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 记录基线、加依赖守卫，并修复 G1–G5 与 G10：每个工具调用有确定结局，每个运行结局只有一个来源。

**Architecture:** 改动留在现有 12 个 harness 文件内。已登记但无结局的调用由 session actor 用现有的条件修复写入答案；harness 不另立“是否开始”的判断。运行结局由 `TerminateReason` 推导。

**Tech Stack:** Rust 1.99, tokio, `tokio_util::sync::CancellationToken`, rusqlite；无新依赖。

**Spec:** `docs/superpowers/specs/2026-12-01-loop-core-roadmap-design.md`

**Later stages / 后续阶段：** 阶段 2–5 各自在前一阶段验收后另写计划，因为它们的签名取决于前一阶段的落地形态。本计划不含 `tools/scoped/*` 的任何改动。

## Global Constraints

- 工作区 `.worktrees/loop-core`，分支 `loop-core`；不碰 `main`，不推送。
- `src/harness` 保持 12 文件。自 Task 2 起每次提交的守卫行数 ≤ `CEILING`（5501），`CEILING` 只降不升；不得靠压缩代码凑数。
- 不碰 `interfaces/webchat`、`desktop/`、`src/gateway/server/`、`src/tools/scoped/`；不改 `SessionEvent` 与 trace 事件形状。
- 不得写 `set_terminate_reason(Completed)`（`no_site_records_a_completed_terminate_reason` 守卫）。
- `"sub-agent failed: cancelled"` 与 `"Sub-agent timed out after {}s"` 逐字不变。
- G2 等待上限 5 秒；G10 宽限 10 秒；`MAX_OUTPUT_TOKENS_RECOVERY_LIMIT` = 3；`BATCH_CANCEL_GRACE_SECS` 保持 2。
- 除 Task 3 点名的用例外，不改既有断言；必须改时在提交说明写理由。
- 失败测试复现不了的条目：撤销该修复并在设计文档差距表注明。
- 代码注释英文，文档中英双语。测试命令前置 `export CARGO_TARGET_DIR=$PWD/target`。

## Review Focus

1. 组内一个调用落盘失败时，另一个已有副作用的调用正在跑：它的真实结果必须照常落盘（Task 5 `group_abort_persists_a_sibling_that_finishes_in_time`）。
2. 5 秒后放弃的调用，其 receipt 随后到达：必须被接受，且启动修复不写第二个答案（Task 4 `late_receipt_after_repair_is_accepted`）。
3. 模型每轮都被截断且都带工具调用：run 必须在有限轮内结束（Task 3 `repeated_truncated_tool_turns_end_the_run`）。
4. 降级结束后用户追加消息并得到正常回答：最终原因是 `Completed`（Task 2 `followup_clears_a_degraded_reason`）。
5. 批量派发多波次子代理全部超时：批次时限须容得下每波宽限（Task 6 `fanout_budget_contains_every_wave_grace`）。

---

### Task 1: 基线与依赖守卫（阶段 0）

**Files:**
- Modify: `src/harness/tests/budget.rs`
- Create: `docs/superpowers/runs/2026-12-01-loop-core-baseline.md`

**Interfaces:**
- Produces: 基线失败用例清单；`const BACKEND_EXCEPTIONS: &[(&str, usize)]`（文件，允许处数）。

- [ ] **Step 1: 等基线跑完并记录**

Run: `cargo test --lib harness:: --no-fail-fast`（日志 `/tmp/loop-core-baseline-harness.log`），随后依次跑 `session::`、`orchestrator::`、`agents::subagent`。
Expected: 每组的通过/失败数与失败用例名写入基线文件；`the_harness_line_budget_does_not_grow` 的实测值照录（手工计数为 5517）。

- [ ] **Step 2: 写守卫测试**

```rust
#[test]
fn the_harness_names_no_concrete_backend() {
    // For each BUDGETED file: production lines only, `//` comment lines dropped,
    // count `crate::{builtin_tools,capability,gateway,extension}` per file.
    assert_eq!(found, expected, "shrink BACKEND_EXCEPTIONS, never grow it");
}
```

`BACKEND_EXCEPTIONS`：`agent.rs` 1、`agent/act.rs` 2、`agent/guardrails.rs` 1、`agent/think.rs` 2。`agent/prompt.rs:916` 的 `crate::capability` 若在 `#[cfg(test)]` 之后则不计，否则列入并注明。测试文档注明：只识别路径文本，认不出再导出。用相等断言，使例外减少时也必须同步清单。

- [ ] **Step 3: 变异验证**

在 `agent/act.rs` 临时加一处 `use crate::gateway as _;`，Run: `cargo test --lib harness::tests::budget::the_harness_names_no_concrete_backend`，Expected: FAIL；还原后 PASS。

- [ ] **Step 4: Commit** `test: guard harness backend dependencies and record baseline`

---

### Task 2: 一个结束原因（G4、G5、`run()` 出口收敛）

先做本任务，为后续任务腾出行数。

**Files:**
- Modify: `src/orchestrator/dispatch.rs`, `src/harness/agent.rs`, `src/harness/agent/think.rs`, `src/agents/subagent_spawner/mod.rs`
- Test: `src/harness/tests/stability.rs`, `src/harness/tests/task10_wiring/extras.rs`, `src/agents/subagent_spawner/tests.rs`

**Interfaces:**
- Produces:
  - `TerminateReason::is_forced_stop(&self) -> bool`（const，穷举 match，不用 `_`）。为真：`HitMaxIterations`、`StallTimeout`、`TurnTimeout`、`ConsecutiveFailureCap`、`VerifierVeto`、`StopHookHalt`；其余为假。
  - `AgentHarness::clear_terminate_reason(&self)`
  - `AgentHarness::hit_limit(&self) -> bool`，签名不变，改由 `terminate_reason().is_forced_stop()` 给出；删除 `hit_limit: AtomicBool`。

- [ ] **Step 1: 写失败测试**

| 测试 | 断言 |
|---|---|
| `halt_trace_matches_the_terminate_reason`（复用 `AlwaysHaltVerifier`、`RecordingTraceSink`） | `SessionCompleted { outcome: HitLimit, hit_limit: true }` |
| `exhausted_output_trace_matches_the_terminate_reason` | 纯文本持续 `MaxTokens`：trace `HitLimit`/`true`，`harness.hit_limit() == false` |
| `followup_clears_a_degraded_reason` | 第一轮以 `EmptyResponseExhausted` 结束、追加用户消息、第二轮正常：`terminate_reason() == Completed`，trace `Completed`/`false` |
| `degraded_reason_still_admits_a_followup` | `MaxOutputTokensExhausted` 后的追加消息得到回答 |
| `summary_names_the_stop_that_happened`（spawner，Halt 且无最终文本） | summary 不含 `iteration limit`；`HitMaxIterations` 时仍为 `[no final response: the sub-agent stopped at its iteration limit]` |

- [ ] **Step 2: 运行确认失败**

Run: 依次运行 `cargo test --lib harness::tests::stability`、`cargo test --lib harness::tests::task10_wiring`、`cargo test --lib agents::subagent_spawner`
Expected: 第 1、2、3、5 项 FAIL；第 4 项 PASS（钉住现状）。

- [ ] **Step 3: 实现**

`Ok` 退出由 `is_hit_limit` 推导 trace 的 `outcome` 与 `hit_limit`；`Err` 退出保持 `Cancelled`/`Failed`。循环体 `break Ok(())`。Continue 与 Done 两处 `max_iterations` 检查合为一处；`force_done_with_timeout`/`force_done_with_grace` 合为一个 `force_done`，是否限时由 `GraceReason::Timeout` 决定。follow-up 继续前调用 `clear_terminate_reason`。spawner 的非迭代上限文案为 `format!("[no final response: the sub-agent was stopped ({})]", reason.as_static_str())`。删除 `agent.rs` 约 446 行的孤立注释，并改正 `set_terminate_reason` 的文档。

- [ ] **Step 4: 运行确认通过**

Run: 上述三组，外加 `cargo test --lib orchestrator::`、`harness::tests::budget`
Expected: 全部 PASS，基线已红的用例除外；行数守卫 PASS。

- [ ] **Step 5: Commit** `fix(harness): derive the run outcome from one terminate reason`

---

### Task 3: 截断响应不执行工具调用（G1）

**Files:**
- Modify: `src/harness/agent/think.rs`, `src/harness/agent.rs`, `src/harness/trait_def.rs`
- Test: `src/harness/tests/task10_wiring/extras.rs`

**Interfaces:**
- Consumes: `close_unexecuted_tool_uses`（`think.rs:1651`）
- Produces: `TurnStep { .., truncated: bool }`，其余构造处为 `false`。连续计数是 `run()` 的局部变量。

- [ ] **Step 1: 写失败测试**

| 测试 | 断言 |
|---|---|
| `max_output_tokens_mid_run_does_not_stain_terminate_reason`（有意改写） | 首轮 `call_count == 1`（原为 4）、`Continue`；次轮 `Done`、`Completed` |
| `truncated_tool_calls_are_closed_not_executed` | 工具服务 0 次调用；每个 call id 恰有一条 `ToolError`，文本含 `call not executed` 且不含 `too long`；0 条 `ToolCallRequested` |
| `truncated_text_promoted_calls_are_closed_not_executed` | 文本续写耗尽后提升出的调用同样 0 次执行 |
| `repeated_truncated_tool_turns_end_the_run` | 每轮皆截断：第 4 个截断轮后结束，`MaxOutputTokensExhausted`，provider 调用 4 次 |
| `a_normal_turn_resets_the_truncated_count` | 3 截断、1 正常工具轮、3 截断、1 文本：以 `Completed` 结束 |
| `truncated_turn_skips_the_verifier` | 计数 verifier 在截断轮被调用 0 次 |

- [ ] **Step 2: 运行确认失败** — Run: `cargo test --lib harness::tests::task10_wiring`；Expected: 新增与改写的用例 FAIL。

- [ ] **Step 3: 实现**

续写循环条件加 `response.tool_calls.is_empty()`。循环与文本提升之后，`stop_reason == MaxTokens` 且有调用的，落 assistant 消息，关闭全部调用（理由 `"the response did not finish, so its tool calls were not run"`），返回 `Continue` 且 `truncated: true`，不写 `tool_history`。`run()` 中连续计数 `> MAX_OUTPUT_TOKENS_RECOVERY_LIMIT` 时设 `MaxOutputTokensExhausted` 并结束，不跑 grace turn；任何非截断轮清零。

- [ ] **Step 4: 运行确认通过** — Run: `cargo test --lib harness::`；Expected: 仅基线已红者失败。

- [ ] **Step 5: Commit** `fix(harness): never run tool calls from an unfinished response`

---

### Task 4: 同进程修复本轮调用（G2 的会话侧）

**Files:**
- Modify: `src/session/service.rs`, `src/session/in_process.rs`, `src/session/actor.rs`, `src/session/store.rs`, `src/session/reduction.rs`, `src/session/boundary_repair.rs`, `src/gateway/session_snapshot.rs`（仅补 match 臂）
- Test: `src/session/in_process.rs`（inline tests）

**Interfaces:**
- Produces:
  - `async fn SessionService::repair_tool_calls(&self, id: &SessionId, turn_id: TurnId, call_ids: &[String]) -> Result<usize, SessionError>`，默认拒绝，与 `emit_batch` 同形；生产实现只有 `InProcessActorSessionService`，经 `ActorCommand::RepairToolCalls`。
  - `SessionEventStore::append_tool_execution_repair(..) -> Result<Option<EventSeq>, SessionError>`（原 `Result<bool, _>`）。actor 需要 seq 才能推进 `head_seq` 并广播；唯一其他调用者是 `boundary_repair.rs:377`，改用 `.is_some()`。
  - `DanglingProvenance::RunAborted`：reducer 从不产生，只由修复路径填入。`session_snapshot.rs` 映射为 `EARLIER_RUN`，线上词表不变。

- [ ] **Step 1: 写失败测试**

| 测试 | 断言 |
|---|---|
| `repair_answers_only_the_named_calls` | 两个悬空调用点名一个：返回 1，另一个仍悬空 |
| `repair_tells_unadmitted_from_unknown` | 未 admission 的文本以 `NOT EXECUTED` 开头；有 admission 无 receipt 的以 `OUTCOME UNKNOWN` 开头；两者都不含 `server restarted` |
| `repair_leaves_a_delivered_call_alone` | 返回 0，事件数不变 |
| `repair_is_broadcast_in_sequence` | 订阅者收到修复行，其后 `emit_event` 的 seq 恰好加 1 |
| `late_receipt_after_repair_is_accepted` | 修复后提交 `ToolExecutionSettled` 成功；随后 `repair_boundary` 的 `appended == 0` |
| `a_service_without_repair_refuses` | 默认实现返回 `Err` |

- [ ] **Step 2: 运行确认失败** — Run: `cargo test --lib session::`；Expected: 编译失败，缺 `repair_tool_calls`。

- [ ] **Step 3: 实现**

actor 处理函数：`load_recovery_events` → `reduce_recovery_run` → 按 `turn_id` 与 `call_ids` 过滤 `dangling`，跳过 `Legacy`，把 `provenance` 置为 `RunAborted`，复用 `recovery_text` 生成 `ToolError`，逐条 `append_tool_execution_repair`，写入者走 `finish_emitted`。idle-drain 臂同样处理该命令。`RunAborted` 的措辞为 “the run stopped before …”。

- [ ] **Step 4: 运行确认通过** — Run: `cargo test --lib session::`，`cargo test --lib gateway::session_snapshot`；Expected: PASS。

- [ ] **Step 5: Commit** `feat(session): repair an aborted turn's tool calls in process`

---

### Task 5: 组内错误与取消（G2、G3）

**Files:**
- Modify: `src/harness/agent/act.rs`
- Test: `src/harness/tests/act.rs`

**Interfaces:**
- Consumes: `SessionService::repair_tool_calls`（Task 4）、`close_unexecuted_tool_uses`
- Produces: `async fn AgentHarness::run_group(..) -> Result<usize, HarnessError>`，参数与 `dispatch_group` 相同，`act` 的三个调用点都经它。`dispatch_group` 与 `act_parallel` 增加 `requested: &mut HashSet<String>`。`const GROUP_ABORT_WAIT: Duration = Duration::from_secs(5)`。

- [ ] **Step 1: 写失败测试**（G2 用 `durable_session()` 加真实 `ScopedToolService`，以便有 journal；时间用 `tokio::time::pause`，不可行时用短真实延时）

| 测试 | 断言 |
|---|---|
| `group_abort_persists_a_sibling_that_finishes_in_time` | A 落盘失败，B 随后完成：B 有 `ToolResult` 与 done 回调；返回 A 的原始错误 |
| `group_abort_records_an_unfinished_sibling_as_unknown` | B 不响应取消：等待不超过约 5 秒，B 有一条 `OUTCOME UNKNOWN` |
| `group_abort_does_not_start_queued_calls` | 并发 2、三个调用：第三个 handler 0 次进入，其答案以 `NOT EXECUTED` 开头 |
| `serial_abort_answers_every_call_in_the_group` | 三个串行调用首个落盘失败：后两个各有一条 `call not executed` |
| `request_failure_closes_the_calls_never_requested` | PASS 0 第二个请求落盘失败：第一个被修复，其余被关闭，每个 id 至多一个答案 |
| `serial_group_stops_at_the_next_call_when_cancelled` | 首个调用内取消：后续 0 次进入、0 条 `ToolCallRequested`，各有一条含 `cancelled` 的 `ToolError` |
| `repair_failure_keeps_the_original_error` | `MockSession` 的默认拒绝不覆盖原始错误 |
| `a_withdrawn_backend_ends_the_call_not_the_loop` | 工具首次返回 `ToolError::NotFound` 且清单随之变化：该调用有结局，run 继续，下一轮请求用新清单 |

- [ ] **Step 2: 运行确认失败** — Run: `cargo test --lib harness::tests::act`；Expected: 除 `a_withdrawn_backend_ends_the_call_not_the_loop`（钉住现状）外 FAIL。

- [ ] **Step 3: 实现**

`act_parallel`：组内 `abort` token 是 `run_cancel.child_token()`，每调用 token 由它派生；另设 `aborting: AtomicBool`，future 首次 poll 时为真则不进入 handler。首个错误：置标志、取消 `abort`、以 `GROUP_ABORT_WAIT` 为期限继续排空，期间完成的照常持久化与回调，后续错误只记日志，最后返回首个错误。不用 `run_cancel` 判断排队调用，以保持 `/stop` 今天的行为。
串行：每个调用开始前检查 `run_cancel.is_cancelled()`，剩余者以 `"the run was cancelled before this call started"` 关闭并退出。steer 检查不动。
`run_group` 出错时：`requested` 内的交给 `repair_tool_calls`，其余用 `close_unexecuted_tool_uses`。请求落盘返回 `AppendOutcomeUnknown` 的 id 视为已请求，其他错误视为未请求。修复失败只记日志。

- [ ] **Step 4: 运行确认通过** — Run: `cargo test --lib harness::`，`cargo test --lib tools::scoped`；Expected: 仅基线已红者失败。既有的重叠、完成序、延后、分组取消、未知结局用例全绿。

- [ ] **Step 5: Commit** `fix(harness): give every call in an aborted group an outcome`

---

### Task 6: 子代理超时先取消再收尾（G10）

**Files:**
- Modify: `src/agents/subagent_spawner/mod.rs`, `src/agents/subagent_tool/types.rs`, `src/agents/subagent_tool/loop_tool.rs`
- Test: `src/agents/subagent_spawner/tests.rs`, `src/agents/subagent_tool/tests.rs`

**Interfaces:**
- Produces: `pub(crate) const CHILD_TIMEOUT_GRACE_SECS: u64 = 10`（spawner，供 `types.rs` 使用）。

- [ ] **Step 1: 写失败测试**

| 测试 | 断言 |
|---|---|
| `a_timed_out_child_closes_its_in_flight_call` | 子工具响应取消：子会话中该调用有 `ToolError`/`ToolResult`，错误文本仍为 `Sub-agent timed out after 1s` |
| `a_child_that_ignores_cancel_is_dropped_after_the_grace` | 总耗时 ≤ 超时 + 10 秒 + 余量，错误文本相同 |
| `child_timeout_does_not_cancel_the_parent` | `req.cancel.is_cancelled() == false` |
| `fanout_budget_contains_every_wave_grace` | 行数 1、5、16、64 与许可 1、4：`(cap + 10) * waves <= max_run_timeout_secs()`，只要 `cap > 1` |

- [ ] **Step 2: 运行确认失败** — Run: `cargo test --lib agents::subagent`；Expected: 第 1、4 项 FAIL，第 3 项 PASS。

- [ ] **Step 3: 实现**

子 harness 用 `req.cancel.child_token()`。超时后取消该 token，用 `tokio::pin!` 的同一 future 再等 `CHILD_TIMEOUT_GRACE_SECS`，无论结果如何都返回原超时错误。`wave_aware_child_timeout_cap` 改为 `(max_run_timeout_secs() / rounds).saturating_sub(CHILD_TIMEOUT_GRACE_SECS).max(1)`；`fanout_deadline` 按 `(child_cap + grace) * waves + BATCH_FANOUT_SLACK_SECS` 计算。`subagent_tool/tests.rs:438`、`:1103` 若断言旧上限，按新公式改并在提交说明写理由。

- [ ] **Step 4: 运行确认通过** — Run: `cargo test --lib agents::subagent`；Expected: PASS。

- [ ] **Step 5: Commit** `fix(agents): cancel a timed-out child before dropping it`

---

### Task 7: 阶段 1 验收

**Files:**
- Modify: `src/harness/tests/budget.rs`（`CEILING` 降到实测值）、`docs/superpowers/runs/2026-12-01-loop-core-baseline.md`（追加验收结果）、设计文档（撤销项，如有）

- [ ] **Step 1: 全组测试** — Run: `harness::`、`session::`、`orchestrator::`、`agents::`、`tools::scoped`、`gateway::session_snapshot`；Expected: 失败集合是基线失败集合的子集，行数守卫为绿。
- [ ] **Step 2: Lint** — Run: `cargo clippy -p alephcore --all-targets`；Expected: 本分支改动的文件无新告警。
- [ ] **Step 3: 真机** — 隔离 `HOME` 的 server 与 mock provider，覆盖：截断响应、`/stop`、执行中追加消息。把观察到的事件序列写入验收文件；没能覆盖的明说。
- [ ] **Step 4: 同步上游** — `git fetch` 后合并 `origin/main`，冲突以上游为准重做，再跑 Step 1。
- [ ] **Step 5: Commit** `test(harness): ratchet the line ceiling after stage 1`，随后向用户报告并为阶段 2 写计划。
