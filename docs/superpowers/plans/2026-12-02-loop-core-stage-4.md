# Loop Core Stage 4 Implementation Plan / 循环核心阶段 4 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让绑定了 canonical registry 的生产工具（例如只读的 `file_ops list`、`read_file`）重新能在一轮内并行执行，同时不放松热替换安全：调度时给出的并发声明，在 dispatch 用真正要执行的那一代 handler 复核，不一致就拒绝，不执行。/ Restore parallel execution for canonical production tools without weakening hot-replacement safety: dispatch re-checks the scheduled concurrency claim against the captured handler and refuses on mismatch.

**Why now / 为什么:** 这是“主会话做协调者、一次拆出多个并行线程”的地基（G9）。今天生产环境所有 canonical 工具的调度声明恒为 `Global`（`src/tools/scoped/mod.rs:690`，`4c8a1e7de` 有意如此），`act_parallel` 对它们走不到，一轮里的多个只读调用只能串行执行。

**Architecture:**

| 环节 | 位置 | 改动 |
|---|---|---|
| 调度 | `ScopedToolService::call_concurrency_claim`（`src/tools/scoped/mod.rs:663`） | canonical 分支不再恒为 `Global`：用 `ToolHandlerRegistry::capture_entry` 取当代 handler 的快照，返回 `entry.handler.concurrency_claim(input)`。快照只用于分组，不保留。MCP 来源、取不到快照的，仍为 `Global`。 |
| 携带 | `src/tools/concurrency.rs` | 新增任务作用域 `SCHEDULED_CLAIM`，提供 `with_scheduled_claim(claim, fut)` 与 `scheduled_claim()`，仿照 `crate::approval::with_call_identity`。不扩展 `CallIdentity`：它有几十处构造点，而且与并发无关。 |
| harness | `src/harness/agent/act.rs` | `AdmittedCall` 增加 `scheduled_claim: Option<ConcurrencyClaim>`，只有并行组的调用才填（由 `dispatch_batch` 已经算出的 `claims` 给出）。`execute_call` 有值时用 `with_scheduled_claim` 包住执行 future。串行组与单调用不带声明，行为与今天相同。 |
| 复核 | `src/tools/scoped/dispatch.rs:1075` 一带 | 在 handler 已捕获、`effective_input` 已定稿（hook 改写之后）、call-identity 检查之后、`*capture = Some(..)` 之前：若 `scheduled_claim()` 有值且本次有捕获的 canonical entry，用现有的 `dispatch_concurrency_claim(name, &effective_input, captured, descriptor)` 重算；不相等则 `commit_refusal` 并返回 `ToolError`，handler 未进入，`capture` 保持 `None`（即“未越过派发线”）。 |

复核放在 dispatch 而不是调度，因为只有 dispatch 持有真正执行的那一代 handler 和最终输入。它同时覆盖两种变宽：调度后 handler 换代，以及 hook 改写参数。授权、审批、lease 与 generation 校验不变。

**Tech Stack:** Rust 1.99, tokio；无新依赖。

**Spec:** `docs/superpowers/specs/2026-12-01-loop-core-roadmap-design.md` § Stage 4

**Baseline:** `loop-core` @ `281143cd5`（阶段 3 验收）。harness 实测 5359 行，`CEILING` 5359。开始前 `git fetch`；若 `origin/main` 改动了 `src/tools/scoped/{mod,dispatch}.rs` 中本计划要动的函数，先合并并停下报告冲突面。

## Decisions to approve / 需批准的取舍

1. **harness 行数。** 携带声明预计让 harness 增加约 8–12 行，而 `CEILING` 已等于实测值。按规则不能上调，也不能挤行。Task 0 先找真实的重复或已失效代码来抵消；若找不到足够的行，停下来请你在两条路里选：(a) 有记录地把 `CEILING` 上调到实测值，理由写进 `budget.rs` 台账；(b) 本阶段只做调度与复核，harness 侧不携带声明，等于并行仍走不到，**不推荐**。
2. **MCP 来源的 canonical 工具本阶段仍为 `Global`。** dispatch 对它们还要 `bind_visible_servers` 换 handler，调度时没有这一步，两边声明天然可能不同，复核会把正常调用误拒。先只放开非 MCP 来源。
3. **拒绝用哪个错误。** 用 `ToolError::Execution`，文案中性、写明“未执行”，例如 `"call not executed — the tool changed after this call was scheduled"`，由模型决定是否重试（R10：循环不重试、不改派）。不新增 `ToolError` 变体，不改事件形状。
4. **只复核带声明的调用。** 没有 `scheduled_claim` 的调用（串行组、单调用、RPC 直调）不复核，与今天相同。非 canonical 调用（request-local、fixture、子代理）即便带了声明也不复核，因为它们不涉及换代，而调度与 dispatch 两条非 canonical 分类路径本来就不保证逐字相同，复核会造成误拒。

## Global Constraints

- 工作区 `.worktrees/loop-core`，分支 `loop-core`；不碰 `main`，不推送。
- 生产改动限于 `src/tools/scoped/mod.rs`（`call_concurrency_claim`）、`src/tools/scoped/dispatch.rs`（一处复核）、`src/tools/concurrency.rs`（任务作用域）、`src/harness/agent/act.rs`。不改 `SessionEvent` 与 trace 形状。
- `src/harness` 保持 12 文件；harness 只依赖 `crate::tools::concurrency`，不得引用 `crate::tools::scoped`（依赖守卫 `the_harness_names_no_concrete_backend`）。
- 每个新测试先观察失败再写生产代码（TDD）。`src/tools/scoped/tests.rs` 中固定旧行为的两个测试是**有意改写**，提交说明写理由：
  - `actual_file_ops_read_is_admitted_but_canonical_scheduling_is_global`（约 `:6360`）
  - `public_scheduler_keeps_global_canonical_and_shared_compatibility_claims`（约 `:7445`）
- 构建：`export CARGO_TARGET_DIR=$PWD/target RUST_MIN_STACK=33554432 CARGO_PROFILE_TEST_DEBUG=0`，nohup，一次只跑一个构建；一次全量测试编译约 20–60 分钟。

## Review Focus

1. 调度快照与 dispatch 捕获之间换代：声明变宽必拒、handler 未进入、`capture` 为 `None`、ledger 记拒绝。
2. hook 把只读参数改写成写参数：同样拒绝。
3. 冲突的写仍串行；子代理、不在允许清单、查不到的工具仍为 `Global`。
4. 审批卡片在并行组中仍各自按 `CallIdentity` 关联（既有行为，回归检查）。
5. 拒绝在并行组内只影响那一个调用，同组其它调用照常完成，且所有调用都有结局。

---

### Task 0: 行数预算

**Files:** 只读测量；可能修改 `src/harness/**`

- [ ] fetch 并确认冲突面（见 Baseline）。
- [ ] 按设计草拟 harness 改动，测量增量。
- [ ] 在 harness 中找能抵消增量的真实重复或已失效代码，列出来。不足时停下，按“需批准的取舍 1”请用户决定。

### Task 1: 调度给出 canonical handler 的真实声明

**Files:** Modify `src/tools/scoped/mod.rs`；Test `src/tools/scoped/tests.rs`

- [ ] RED：改写 `actual_file_ops_read_is_admitted_but_canonical_scheduling_is_global` 为 `canonical_read_is_scheduled_with_its_handler_claim`：`file_ops list` 得到 `Shared`，写操作仍为 `Global` 或 `Exclusive`。改写 `public_scheduler_keeps_global_canonical_...` 中 canonical 那半：canonical 得到 handler 的声明，兼容那半不变。
- [ ] 观察失败后实现：`capture_entry` 快照，MCP 来源与取不到快照的返回 `Global`。
- [ ] 子代理、不在允许清单的工具仍为 `Global`（既有用例保持绿）。

### Task 2: dispatch 复核已调度的声明

**Files:** Modify `src/tools/concurrency.rs`、`src/tools/scoped/dispatch.rs`；Test `src/tools/scoped/tests.rs`

- [ ] RED：`a_claim_widened_after_scheduling_is_refused_before_the_handler`：在 `with_scheduled_claim(Shared)` 中调度后用 `replace` 换成声明为 `Global` 的 handler，dispatch 返回 `ToolError`，新旧 handler 都未进入，effective 为 `None`。
- [ ] RED：`a_hook_rewrite_that_widens_the_claim_is_refused`：`BeforeToolCall` 把只读参数改写成写参数，同样拒绝。
- [ ] RED：`an_unchanged_claim_is_admitted`：声明不变时照常执行。
- [ ] 实现任务作用域与复核。

### Task 3: harness 随并行组调用携带声明

**Files:** Modify `src/harness/agent/act.rs`；Test `src/harness/tests/act.rs`

- [ ] RED：`parallel_calls_carry_their_scheduled_claim`：测试工具在 `execute` 里读 `scheduled_claim()`，并行组调用读到各自的声明，串行组与单调用读到 `None`。
- [ ] RED：`canonical_reads_overlap_on_the_scoped_service`：两个只读调用经绑定 canonical registry 的真实 `ScopedToolService` 执行，时间区间确有重叠（延时 handler，总耗时 < 两倍单次）。
- [ ] 实现：`AdmittedCall.scheduled_claim`，`execute_call` 包裹。
- [ ] 复核拒绝时同组其它调用照常完成，所有调用都有结局。

### Task 4: 阶段 4 验收

- [ ] 全量测试编译；六组失败集合须是基线子集。
- [ ] `cargo clippy -p alephcore --all-targets`，本分支改动的行无新告警。
- [ ] 真机：`qa/run_halt` 五个场景重跑，并新增一条“一轮多个只读调用的时间区间确有重叠”。先做小实验确定可观测的方式：读 FIFO 的只读调用会阻塞，驱动方确认两个 FIFO 同时有读者即证明重叠；若 `read_file`/`file_ops` 拒绝读 FIFO，改用 trace 中各调用的开始、结束时间。
- [ ] 独立审阅 `281143cd5..HEAD`（与阶段 2、3 相同的审阅模型），Critical / Important 先写失败测试再修。
- [ ] `git fetch` 并合并 `origin/main`，重跑测试；`CEILING` 降到实测值（或按 Task 0 的决定处理）；向用户报告，并确认阶段 5 的门槛（终端/Shell 分支是否已合入）。

## Not in this stage / 本阶段不做

- MCP 来源 canonical 工具的并行（取舍 2）。
- 一次调用一个 tokio task、所有权树（路线图方案 C）。
- 阶段 5 的受保护输入接缝。
