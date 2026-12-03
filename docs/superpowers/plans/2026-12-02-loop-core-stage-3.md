# Loop Core Stage 3 Implementation Plan / 循环核心阶段 3 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 870 行的 `run_turn_internal` 按已有编号阶段拆成四个具名方法，循环一轮读起来就是“准备提示 → 调用模型 → 记录回复 → 结束本轮”；Halt 与 Veto 的收尾写入改为一次原子追加。

**Architecture:** 全部在 `src/harness/agent/think.rs` 内完成。`run_turn_internal` 只剩开头（睡眠抑制、`TurnStarted`）与四次调用：

| 方法 | 覆盖的现有阶段 | 返回 |
|---|---|---|
| `prepare_prompt` | 1 读日志与水位、1a 输入护栏、2 组装、2+ recall、preflight、2b 预算、2c 压缩指令、2d-G1/G2 提示 | `Prepared::Ready(TurnPrompt)` 或 `Prepared::Ended(TurnStep)`（输入被拦、会话拆分） |
| `call_model` | 3 主调用与流式、rescue、溢出排空、3a 空响应重试、3b 截断续写、3b-post、服务方来源 | `ModelReply`（响应、流式字节数、`carried`、重试计数、两个降级判定、来源） |
| `record_reply` | 3c 文本工具调用提升、用量记账与校准、校验、4a 输出护栏、增量文本、`AssistantMessage`、停滞活动 | 最终文本与本轮 token 数 |
| `settle_turn` | 截断关闭、工具历史、verifier、Halt / Veto / Done / Act、`TurnCompleted` | `TurnStep` |

三处重复的“`race_llm_call` 失败则 rescue”合成一个 `call_with_rescue`，四处 `build_request_payload(...)` 合成一个方法，用省下的行抵消新签名。

**Tech Stack:** Rust 1.99, tokio；无新依赖。

**Spec:** `docs/superpowers/specs/2026-12-01-loop-core-roadmap-design.md` § Stage 3

**Baseline:** `loop-core` @ `afb96b6d1`（阶段 2 验收并已合入 `origin/main` 66c6d5f36）。harness 实测 5367 行，`CEILING` 5367。

## Design change to approve / 需批准的设计变更

设计文档写有“运行状态收归 `run()` 持有，外部只读的值才保留原子量”。逐个核对后建议**不做**：

- `last_prompt_seq` 被 `src/gateway/execution_engine/steering.rs` 读取，必须留在共享位置。
- `reactive_compact_attempts` 经 `RescueHost` trait 使用，trait 在 `src/context/compact/rescue.rs`，超出本阶段边界。
- `total_tokens`、`terminate_reason`、`tool_timeline`、`token_breakdown`、`last_turn_usage`、`started_at`、`final_session_id` 由调用方在运行后读取。
- 剩下的 `recent_failures`、`fold_nudge_tracker` 只在本实例内使用，而一个 harness 只跑一次运行；搬进 `run()` 要把可变引用穿过 Think、Act 与并行准入，不改正确性。

本计划因此不搬运行状态。若用户坚持，另开一项任务。

## Global Constraints

- 工作区 `.worktrees/loop-core`，分支 `loop-core`；不碰 `main`，不推送。
- 生产改动只在 `src/harness/agent/think.rs`、`src/harness/deps.rs`（一处注释）；测试只在 `src/harness/tests/*`。不改 `SessionEvent` 与 trace 事件形状，不新增文件。
- Task 1–3 是纯搬移：不改行为，不改既有断言，靠现有 harness 用例（228 个）守护。
- `src/harness` 保持 12 文件；每次提交行数 ≤ `CEILING`，只降不升，不靠压缩代码凑数。
- 生产中唯一的 `SessionService` 实现是 `InProcessActorSessionService`，它支持 `emit_batch`。驱动 Halt / Veto 的测试替身若拒绝 `emit_batch`，给它一个按序追加的实现（文档已允许替身覆盖）。
- 测试命令前置 `export CARGO_TARGET_DIR=$PWD/target RUST_MIN_STACK=33554432 CARGO_PROFILE_TEST_DEBUG=0`。本机一次全量测试编译约 60 分钟；Task 1–3 可用 `cargo check --lib --tests` 验证后各自提交，全量测试在 Task 4 一并跑，并记入台账。

## Review Focus

1. 截断响应、空响应、续写、rescue 的顺序与计数不变（`src/harness/tests/stability.rs` 截断用例、`task10_wiring/extras.rs` 的 max-tokens 用例、`reactive_compaction.rs`）。
2. 流式预览与最终文本的字节衔接不变（`response_was_streamed`、`preview_bytes`、`streamed_prefix_len` 的三处用法）。
3. 输入被拦与会话拆分仍提前结束本轮，且 `last_prompt_seq` 在输入护栏之前写入。
4. Halt / Veto 的合成消息与关闭记录在一次追加中落盘，顺序与今天相同（Task 4 测试）。
5. 用量记账仍是每个被丢弃的响应记一次、存活响应记一次。

---

### Task 1: 拆出 `prepare_prompt`

**Files:** Modify `src/harness/agent/think.rs`

**Interfaces:** Produces `struct TurnPrompt { events, tail_start, messages, transient_tail, metadata_tools, budget_tool_tokens }`, `enum Prepared { Ready(TurnPrompt), Ended(TurnStep) }`, `async fn prepare_prompt(&self, session_id, callback, iterations, parent_cancel) -> Result<Prepared, HarnessError>`.

- [ ] 搬移阶段 1–2d-G2，原注释随代码走；`run_turn_internal` 匹配 `Ended` 直接返回。
- [ ] `cargo check --lib --tests`；行数守卫；提交 `refactor(harness): name the prompt preparation step`。

### Task 2: 拆出 `call_model` 与 `call_with_rescue`

**Files:** Modify `src/harness/agent/think.rs`

**Interfaces:** Produces `struct ModelReply { response, streamed, preview_bytes, streamed_prefix_len, carried, max_tokens_retries, empty_after_retries, max_tokens_after_recovery, serving }`, `async fn call_model(&self, session_id, prompt: &mut TurnPrompt, callback, parent_cancel) -> Result<ModelReply, HarnessError>`, `async fn call_with_rescue(&self, rescue_cx, messages, parent_cancel, started) -> Result<ProviderResponse, HarnessError>`.

- [ ] 搬移阶段 3–3b-post 与来源读取；3a、3b 的重发改走 `call_with_rescue`；`RescueCx` 仍在 `started` 之后构造。
- [ ] `cargo check --lib --tests`；行数守卫；提交 `refactor(harness): name the model call step`。

### Task 3: 拆出 `record_reply` 与 `settle_turn`

**Files:** Modify `src/harness/agent/think.rs`, `src/harness/deps.rs`

**Interfaces:** Produces `async fn record_reply(&self, session_id, iterations, prompt: &TurnPrompt, reply: &mut ModelReply, callback) -> Result<(String, u64), HarnessError>`（返回最终文本与 `turn_tokens`）、`async fn settle_turn(&self, session_id, turn_id, iterations, tool_calls_made, text, turn_tokens, reply: ModelReply, tool_history, callback, parent_cancel) -> Result<TurnStep, HarnessError>`。

- [ ] 搬移 3c 至 `AssistantMessage` 与停滞活动到 `record_reply`；截断关闭至 `TurnCompleted` 到 `settle_turn`。
- [ ] 修正 `src/harness/deps.rs:45` 关于 `hit_limit` 来源的旧说明（阶段 1 遗留）。
- [ ] `cargo check --lib --tests`；行数守卫；提交 `refactor(harness): name the reply and settle steps`。

### Task 4: Halt 与 Veto 的收尾一次落盘

**Files:** Modify `src/harness/agent/think.rs`; Test `src/harness/tests/stability.rs`

| 测试 | 断言 |
|---|---|
| `halt_close_out_lands_in_one_batch` | 带两个工具调用的 Halt 轮：合成 `[stop hook halt]` 与两条 `ToolError` 由一次 `emit_batch` 写入，顺序与今天相同 |
| `veto_close_out_lands_in_one_batch` | Veto 轮同上，`[verifier veto]` 与关闭记录一次写入 |
| `a_failed_halt_batch_ends_the_turn_with_the_error` | 批量写失败时本轮返回该错误，不再逐条补写 |

- [ ] 写测试，跑，见红（今天是三次单独追加）。
- [ ] 实现：两条分支各组一个事件列表交给 `emit_batch`；`close_unexecuted_tool_uses` 拆出只构造事件的部分供两处复用；必要的测试替身补 `emit_batch`。
- [ ] 跑 Task 4 测试转绿；提交 `fix(harness): write a halted or vetoed turn's close-out at once`。

### Task 5: 阶段 3 验收

- [ ] 全量测试编译；`harness::`、`session::`、`orchestrator::`、`agents::`、`tools::scoped`、`gateway::session_snapshot` 的失败集合须是基线子集（基线 5 项 + 上游的 `the_harness_spawn_carries_gateway_run_context`）。
- [ ] `cargo clippy -p alephcore --all-targets`，本分支改动的行无新告警。
- [ ] 真机：`qa/run_halt` 的 truncated、stop、steer、crash、cap 重跑。
- [ ] 独立审阅 `afb96b6d1..HEAD`（与阶段 2 相同的审阅模型），Critical / Important 先写失败测试再修。
- [ ] `git fetch` 后合并 `origin/main`，冲突以上游为准重做，重跑测试。
- [ ] `CEILING` 降到实测值，提交 `test(harness): ratchet the line ceiling after stage 3`；向用户报告，并为阶段 4 写计划（阶段 4 触碰 `src/tools/scoped/`，开始前先确认与上游热点的冲突面）。
