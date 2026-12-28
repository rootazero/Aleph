# Agent Loop Context Budget

> Context management architecture for the Aleph agent system.

## 每次请求的上下文视图

[模型请求入口](../../src/harness/agent/think.rs) 通过 [RequestHistory](../../src/context/compact/request.rs) 装配 L1。Core 从 L0 原文和当前策略出发，仅应用有效折叠。原文窗口也受模型容量约束。下文的三个预算处理步骤都属于请求侧，L2 记忆整理单独运行。

[窗口计算](../../src/context/compact/view.rs) 把工具调用及其结果作为完整交互组。固定项保护整组，最近闭合组不能主动折叠。可恢复的超窗组可以整组换成分页引用，无法容纳必需内容时报错。context_status 的 usage 是估算，不能当作提供商实测用量或缓存命中。

模型先查询 `context_status`，再向 `session_compact` 原样传入 `revision` 和选定的 `ranges`。[版本标识](../../src/context/compact/manual.rs)对摘要字符分组，避免随机连续数字触发银行卡隐私保护。调用方保留下划线，跨版本遇到 `stale context revision` 时重新查询并核对范围。前序普通工具组结算后才提交。提交时复核版本与授权，摘要不会退休原文。后续模型请求沿用当前运行。遇到溢出时由 [rescue](../../src/context/compact/rescue.rs) 判断是否能继续，已执行的外部操作由执行日志约束。

在 `BuiltinAllowed` 下，模型可用 `session_compact` 提交自己的 `summary`，同时提供一个候选范围和对应的 `revision`。正文非空且最多 200 行，与 `instructions` 互斥。摘要按历史助手内容呈现。范围过期、触及保护记录、折叠后没有节省或授权变化时，原记录保持不变。省略 `summary` 仍走既有摘要生成流程。`Off` 和 `PluginOnly` 均不接受直接写入。

[历史回放](../../qa/harness/replay_history.py)同时检查 Core 历史、模型收到的请求和最终答案。[默认矩阵](../../qa/harness/matrix.py)的 `long_history` 检查同一会话内早期事实能否用于回答。另选 `--cases self_summary` 检查原文仍留在历史中、选定片段在请求中被替换，且摘要只以助手角色出现。运行环境见 [Harness 验证指南](../../qa/harness/README.md)。

## 分叉与完整重置

`context=fork` 和 `/btw` 在[复制已选事件](../../src/agents/subagent_spawner/fork.rs)时重新核对父会话中的请求与结果。[来源校验](../../src/session/raw_view.rs)通过且展示文本等于完整主归档、没有关联正文时，子会话独立保存结果。其余情况只允许展示主归档内逐字匹配的非空连续片段，并标明预览。预览在原文视图中仍是缺口，无法用于恢复原文。无法验证的内容只保留执行回执。

[完整重置](../../src/session/store.rs)在事务内保存旧日志末尾序号。新原文视图跳过该序号及之前的记录，单条删除仍可留下缺口。升级前未记录的重置位置无法追溯。

## Overview

The context budget system manages token usage across agent turns using a three-tier architecture:

```
┌─────────────────────────────────────────────────────────────┐
│                    TIER 3: LLM Compactor                    │
│      ContextCompactor (LLM summary + fingerprint cache)     │
├─────────────────────────────────────────────────────────────┤
│                 TIER 2: Pre-flight cheap passes             │
│  file_op_supersede → tool_result_pruning → image_stripping  │
│        → structured/ (content-type-aware reduction)         │
├─────────────────────────────────────────────────────────────┤
│                    TIER 1: Inline (ingress)                 │
│  compress → hygiene (ANSI strip → structured/ → distill)    │
│      → persist original + inline signal / marker / truncate  │
└─────────────────────────────────────────────────────────────┘
```

`structured/` appears in both Tier 1 and Tier 2: the same content-type router
serves the ingress cleaner and the stale-result pruning pass, which is why it
lives in `src/tool_output/structured/` rather than under `src/context/budget/`.

## Tier 1: Inline Result Limiting

Applied at tool-execution time, before anything reaches the history.
Each tool declares an optional per-result size limit
(`ToolDefinition.max_result_tokens`, falling back to the global default).

When a result exceeds it, `src/tool_output/ingress.rs::clean_for_ingress_of`
cleans the structured value before flattening. It strips terminal escapes,
reduces recognized content, and distills repetitive errors or paths. This
keeps line boundaries available to the cleaners.

`apply_result_budget` can store the original in `ToolResultStore` and index it
with `ContentIndex`. A successful index and callable `ctx_search` enable
scoped recovery. The fallback names `file_read` only when the file passes its
path and format checks. A complete marker identifies the blob for authorized
`trace.tool_output` reads when the result budget can hold it. Trace recovery
checks each marker against the session and the selected tool call. An indexed
structured result can include its reduced signal inline. When space is tight,
`apply_result_budget` can shorten a new index hint. It keeps a footer supplied
by the tool whole when the footer fits, and retains the final summary line
when there is room. If the full truncation notice leaves no room for text, the result
keeps a UTF-8 prefix and adds an ellipsis when there is space. The complete
result, including any truncation text and recovery footer, uses the same budget.

超预算结果经 `clean_for_ingress_of` 保留结构和换行后清理。`apply_result_budget`
可保存原文并建立索引。`ctx_search` 只能检索授权范围内的切片。回退到
`file_read` 前会验证路径、文件大小与文本格式。已保存但模型无法回取的原文，可在
结果预算容纳完整标记时通过获授权的 `trace.tool_output` 分页读取。读取时逐条校验
标记归属的会话与工具调用。预算紧张时可以缩短新生成的索引提示。工具已提供的
回读说明在预算容得下时完整保留，末尾摘要行在有余量时保留。
完整截断说明挤掉正文时，保留 UTF-8 正文前缀，有余量则加省略号。
最终结果连同截断说明和回读提示一起计量。

Two producers cap themselves so they never reach this cascade: `file_read`
sizes its window against `text.rs::read_window_tokens()`, and `file_ops`
`list`/`search`/`stats` cap their entry lists (aggregates stay exact). See
FEATURE_LOCATOR §3.14 and §3.4.
See [AGENT_LOOP_TOOL_EXECUTION.md](./AGENT_LOOP_TOOL_EXECUTION.md) for the
execution pipeline (grouping/cascade semantics live there, not here).

## Tier 2: Pre-flight Pipeline

Runs at the start of every Think turn — BEFORE the budget pressure check
and BEFORE the LLM compactor — to proactively shrink context with cheap,
LLM-free transforms.

### Wiring

`AgentHarness::run_turn_staged` 通过 `RequestHistory::load_for_request` 读取受权历史。`RequestHistory::preflight` 在首请求、溢出重试和宽限请求执行预检。Fabric 按同一策略快照保护最近交互组和瞬态后缀，依次处理替换、允许的内置回退、组合和拦截。仅当预检保证消息未变且预算参数匹配时复用测量。策略已变则重新装配。

`Ready(None)` 表示调用方没有可复用的测量。缺少 Fabric、预检和交接压缩均未启用，或预检改变了消息，都可能走这条路径。`ContextBudget::reuse_measurement` 只检查预算、估算比例和推理回放设置。调用方负责保证消息、系统提示和工具输入没有改变。`think.rs` 在追加预算提示后调用 `measure_prompt` 重测。统计重复工作时要区分首次测量、复用命中、输入变化后的重测和工具结果返回后的下一次请求，见[预算消融记录](../../qa/harness/RESULTS-2026-12-27-core-ablation.md)。

复测时分别记录预检内 `measure_prompt` 的调用次数、`Ready` 是否携带测量，以及 `reuse_measurement` 回退到重测的次数。预检可能测量候选消息，携带测量也可能因参数变化而失效。追加提示后的重测单列。对照授权读取时，[原文快照](../../src/session/store.rs)还要检查重置边界和退役记录的折叠依据，普通 `query_rows` 只读未退役行。不能用后者替换[请求组装](../../src/context/compact/request.rs)首尾的授权与版本复核。本轮预检探针尚无可执行结果，已验证的差分和未测范围见[构建与探针记录](../../qa/harness/RESULTS-2026-12-27-core-build.md)。恢复计时前按[跨平台复核](../../qa/harness/RESULTS-2026-12-28-core-cross-platform.md)确认同一提交的 Core 全库、平台清单和匹配的 release 套件。仓库契约中的 [Harness 行数检查](../../src/harness/tests/budget.rs)只核对源文件，不能证明请求预算或复用语义正确。

模型入口通过 `measure_prompt` 计入系统提示、工具定义和本轮附加消息。加入增长提醒后重新测量。需要压缩时释放预算锁，由 `fold_or_reload` 尝试范围折叠并重新读取历史。插件调用约束见[上下文插件](CONTEXT_PLUGINS.md)。

### The system prompt is budgeted too

With context management on (the default), the run's refined `token_budget` also
sizes the system prompt (`prompt_build::system_prompt_budget` →
`TokenBudget::from_context_window`): a char cap that grows with the window and
a **token hard gate** (`max_total_tokens`) that head/tail-truncates an
oversized dynamic suffix (memory, notes, soul). Wide windows get a larger prompt
than the legacy fixed cap; a narrow window with a CJK-heavy suffix can now be
truncated where it used to pass untouched. `enabled = false` restores the fixed
cap with no token gate.

### PreflightStage Trait

`src/context/budget/preflight.rs`:

```rust
#[async_trait]
pub trait PreflightStage: Send + Sync {
    fn name(&self) -> &'static str;
    async fn prepare(
        &self,
        messages: &mut Vec<UnifiedMessage>,
        pressure: &ContextPressure,
        fresh_tail_count: usize,
    ) -> usize; // returns tokens freed
}
```

### Cheap-Pass Stages (live)

Located in `src/context/budget/cheap_passes/`:

- **FileOpSupersedeStage** (`file_op_supersede.rs`) — a later *successful*
  write to a path supersedes earlier reads of the same path (pairing by
  `tool_call_id`, `is_error == false` required); the stale read is replaced
  by a stub naming the superseding tool.
- **ToolResultPruningStage** (`tool_result_pruning.rs`) — replaces stale
  oversized `ToolResult` text with a one-line placeholder, **preserving
  `ContentBlock::Image` blocks** (screenshots must not silently vanish;
  image lifecycle belongs to the stripping stage below). Skips when the
  placeholder wouldn't save tokens.
- **HistoricalImageStrippingStage** (`image_stripping.rs`) — drops
  `ContentBlock::Image` blocks from every message preceding the newest
  image-bearing turn (outside the fresh tail), ~1500 tokens per image.
- **structured/** (`src/tool_output/structured/`) — content-type-aware
  tool-result reduction (log / search / diff / json); tries each candidate
  shape in order and falls back to first-line truncation when none produces a
  meaningful shrink. Shared with the Tier 1 ingress cleaner. `Some(Reduction)`
  guarantees the body is smaller **in bytes** (central
  `is_meaningful_shrink`) — line counts do not bound context, since one kept
  200 KB minified line is a 94 % line reduction and a 1 % token reduction. See
  FEATURE_LOCATOR §2.7 and §3.14.

## Tier 3: LLM Compactor

When the Harness bridge receives prior turns with a new prompt, it imports
those turns only into a new session. It decodes the first active row before
writing, then consults the durable event head if that row has been retired or
is absent. Subsequent requests replay the active summary and retained tail
from the Session event log, including after a process restart.

Harness bridge 收到历史和新提示时，先严格解码首条活跃事件。该事件已退休或
不存在时，通过 Session 服务的持久事件序号判断是否为新会话。后续请求从事件日志
重放当前摘要和保留的尾部，进程重启后也沿这条路径续跑。

`src/context/compact/compactor.rs::ContextCompactor::compact()` is invoked
by `src/harness/agent/think.rs` when the budget directive requires it (directive
dispatch lives in `src/context/compact/directive.rs`; the harness only
consumes the outcome). Falls back to deterministic truncation on provider
failure — and when the compaction window carries a prior running summary,
both fallback paths carry the summary **body** forward verbatim and
first-line-truncate only the raw gap behind it (gutting the summary to its
marker line would persist silent history loss through the fingerprint
cache). The 5-section summary template (Primary Request / Key Decisions /
Files & Code / Current State / Pending) is hermes-compatible.

### Execution-list carry (`plan_carry`)

Every compaction drain site funnels through
`compactor.rs::splice_preserved`, which replaces the drained range with
`[preserved user turns…, summary, execution list?]`. The trailing element is
`src/context/compact/plan_carry.rs::plan_carry_message` — the model's own
todo/plan checklist, re-injected below the summary because it is live state
the model acts on next turn, not history.

Why it is needed: the `scratchpad` tool echoes the updated checklist in every
mutating result, and that echo is the model's only structural record of what
it already finished inside a run. It is a tool-result message, so compaction
summarizes it into prose. `<execution_plan>` does not cover the gap — that
block is resolved **once per run** into the frozen system prompt, so after a
mid-run compaction it still shows the turn-0 snapshot.

Port of hermes-agent's `TodoStore.format_for_injection()`, with one deliberate
divergence: hermes filters to *active* items (its flat text list made the model
re-do finished work), while Aleph carries the **full** list. Aleph's steps are
index-addressed by `start_item` / `complete_item`, so dropping the finished
ones would corrupt every index the model is about to use; the explicit
`[x]` / `[~]` / `[ ]` glyphs already do the disambiguation.

Properties: pure (no I/O, no session key — everything comes from the messages
being drained); `None` for a window with no plan or a fully-finished one, so
calm runs pay nothing; and it recognises its own `[Execution list preserved
across context compaction]` marker, so a plan survives repeated compaction
passes after the originating tool result is long gone. Zero lines in
`src/harness/`. See FEATURE_LOCATOR §3.13.

### Fingerprint cache (cross-run carry-over)

The harness rebuilds the message list from the session log every turn, so an
in-place compaction is discarded by the next rebuild. The compactor therefore
keeps a fingerprint cache (`CompactionCache { start, end, hash, summary }`,
openteams compression-cache parity): when the previously covered range still
hashes identically in the rebuilt list, the cached summary is reapplied with
**zero API cost** (`CompactStrategy::CacheReuse`). Once the un-summarized gap
behind the summary grows past 8 messages / ~4 K estimated tokens, one LLM
merge folds the gap into the prior summary (fed explicitly as prior state —
no re-summarizing, no paraphrase decay) and the cache cover widens
monotonically. Any change inside the covered prefix (e.g. a preflight pass
pruning differently) misses the hash and falls back to a full recompaction.

Contract details (locked by tests, see FEATURE_LOCATOR §2.14/§2.15):

- **Coordinates**: `store_cache` records `[window_start, window_end)` — the
  exact hashed range. (Recording `cut_end` was a bug: any 48 K-budget window
  clamp made every turn miss.)
- **Cross-run carry-over** (`COMPACTION_CARRYOVER`, 2026-07-17): the
  compactor instance is per-run, but the cache is seeded from / written
  through to a process-wide per-session slot (bounded, insertion-order
  eviction, purged on hash miss) — the session-keyed twin of
  `CALIBRATION_CARRYOVER`. Without it every run boundary re-paid the
  side-channel summarization call and the re-worded summary re-keyed the
  provider's message-prefix cache. Hash validation makes stale carry-over
  fail-safe: rewritten history between runs simply misses.
- **Watchdog interplay**: `compact()` notifies the process-wide
  `CacheMonitor` (so post-compaction provider-cache misses aren't flagged)
  for every strategy EXCEPT `Skipped` and `CacheReuse` — a byte-identical
  reapply leaves the provider-visible prefix unchanged, and a miss there is
  precisely the stable-prefix bug the watchdog exists to catch.

## Token-Estimate Calibration (server-observed feedback)

Every tier above reacts to a single number: `ContextPressure::ratio`, derived
from a heuristic char-per-token estimate (`pressure.rs::detect_content_ratio`,
1.5 CJK / 2.5 code / 3.5 prose). A fixed ratio is necessarily wrong for any
given conversation's real token mix, so the budget **calibrates the estimate
against the provider's reported prompt size** after each turn.

### Mechanism

`src/context/budget/mod.rs`:

```rust
impl ContextBudget {
    /// Feed back the provider's ground-truth prompt size for the request just sent.
    pub fn observe_actual_usage(&mut self, observed_prompt_tokens: usize);
}
```

- `before_turn()` / `note_compaction_effect()` scale their `ContextPressure`
  snapshot by `self.calibration` (via `ContextPressure::calibrated`). Within a
  run, until the first observation `calibration` is `None` → factor `1.0`.
- **Cross-run carry-over** (`CALIBRATION_CARRYOVER`,
  `src/orchestrator/harness_bridge/runner_impl.rs`): the EWMA factor a run
  converged to is stored keyed by model id and seeded into the next run on
  the *same* model (`ContextBudget::seed_calibration`) — the first
  `before_turn` of a follow-up run (the one carrying the full accumulated
  history, where drift is largest) no longer starts uncalibrated. Breaker /
  diminishing-returns / split counters remain strictly per-run; a model
  switch misses the slot and starts uncalibrated as before.
- After each LLM turn, `src/harness/agent/think.rs` calls
  `observe_actual_usage(usage.prompt_tokens_total())`. The saved `last_pressure`
  is the calibrated estimate of *that exact prompt*, so `observed / estimated`
  (with the previous factor backed out) is the residual error. It is clamped to
  `[0.25, 4.0]` (rejecting transient noise — mid-flight resends, degenerate
  usage reports) and EWMA-smoothed (`α = 0.3`) into the running multiplier.
- `TokenUsage::prompt_tokens_total()` (`src/providers/adapter.rs`) folds the
  cached + cache-creation portions back in — unconditionally summing all three
  counters — so a warm cache hit (tiny `input_tokens`) doesn't look like the
  prompt shrank. There is no Anthropic-vs-OpenAI convention detection: every
  adapter normalises its provider's usage into **disjoint** counters before
  they are recorded (Anthropic reports them that way natively; the OpenAI and
  Gemini paths subtract the cached portion out of the inclusive prompt total).
  Guessing the convention from token magnitudes was deleted as a bug — it
  misclassified every Anthropic turn whose cached prefix was smaller than its
  fresh input, and the same heuristic survived in the usage rollup until
  §2.18, where it over-reported the hit rate by up to 2x in exactly the
  degraded regime.
- `RequestHistory::window` 使用 `peek_pressure` 在同一校准口径下计算固定开销、候选交互组与最终请求。包装和推理重放导致组间估算偏差时，收紧可用额度后重新投影。旧 `compact_to_fit` 的逐条驱逐仅保留在兼容测试路径。

### Effect

The estimate converges to *this conversation's* true tokenizer ratio within a
few turns, adapting to content mix, the provider's tokenizer, and cache
behaviour the static ratio cannot capture. This is purely an accuracy
improvement to the number that already drives compaction — it adds no new
decision category and makes no LLM call (R7/R10-safe). Compared to codex's
one-shot server-observed prefill snapshot, the EWMA multiplier is continuous:
it also corrects the estimate of the *growing tail* the provider hasn't yet
counted.

## Provider Prompt Cache Interplay

The context layer's output is the prefix the provider caches; the two are
co-designed (FEATURE_LOCATOR §2.15):

- **Anthropic**: `cache_control` breakpoints (system stable tail + last-3
  sliding messages, ≤4 total) are injected at request-build time in
  `src/providers/protocols/anthropic/adapter/cache.rs`; persisted history
  never carries markers. TTL tiers via `cache_retention = off|short|long`.
- **OpenAI**: content-addressed `prompt_cache_key`
  (`openai_common/prompt_cache.rs::derive_prompt_cache_key`, static-prefix
  hash with session-id fallback) + `prompt_cache_retention: "24h"` on
  official endpoints when retention is `long`.
- **Watchdog**: `CacheMonitor` (per-agent, armed only after observed cache
  activity) warns on ≥3 consecutive misses — the live alarm for a broken
  stable prefix.
- **Contract test**: `src/providers/protocols/anthropic/adapter_tests/prefix_stability.rs`
  pins "turn N+1 is a strict prefix extension of turn N" on raw request
  bodies.

## Budget Structure

```rust
pub struct Budget {
    pub max_tokens: usize,
    pub warning_threshold: f32,
    pub critical_threshold: f32,
}
```

### Per-model threshold overrides (`[[context_budget.model_thresholds]]`)

`token_budget` is already model-aware — it is sized for the *smallest* context
window on the failover chain (`derive_chain_min_budget`,
`src/orchestrator/deps_builder/context_budget.rs`). "The chain" is the one the
failover walk itself uses, asked of the built chain at boot
(provider names from the effective fallback chain), not a
re-derivation from config — so a provider the walk cannot reach never sizes the
budget. Each provider contributes its declared `models`; preset ladder rungs
are not counted (a migration onto one is caught by the reactive rescue). The
conservative consequence: a single
**narrow fallback sibling** caps the compaction budget for an otherwise-wide
primary, so the primary compacts earlier than its real window requires. When the
chain-min winner is *not* the primary and the budget falls below
`CHAIN_MIN_UNDERCUT_WARN_FRACTION` (60%) of the primary's own usable window,
`build_context_budget_config` logs a one-line startup advisory naming the
offending sibling and the fix (reorder/trim `[fallback_provider].chain`, pin
an explicit `token_budget`, or `enabled = false`). It is observability only — the safe smaller budget
still stands. The **trigger fractions** can also vary per
model: a narrow 200k-window model often wants to compact earlier than a 1M model
(less absolute headroom above the warning line). Declare overrides keyed off the
same chain-min model that sizes the budget:

```toml
[context_budget]            # on by default; `enabled = false` opts out
warning_threshold = 0.70   # global defaults
critical_threshold = 0.85

[[context_budget.model_thresholds]]
model = "kimi"             # case-insensitive substring of the model id OR provider key
warning_threshold = 0.60   # compact this narrow model sooner
critical_threshold = 0.78
```

Matching is first-wins in declaration order; the matcher is a case-insensitive
substring tested against the resolved model id and then the provider key. Each
field falls back independently to the top-level threshold, then the built-in
`0.70 / 0.85` — so an absent or non-matching override is byte-identical to the
prior behaviour. Resolved thresholds pass the same `0 < warning < critical ≤ 1.0`
defensive gate as the global config (`build_context_budget_config`), so a
mis-configured override disables the budget rather than silently degrading it.

## Related Documents

- [AGENT_LOOP_TOOL_EXECUTION.md](./AGENT_LOOP_TOOL_EXECUTION.md) - Tool execution context and pipeline
- [AGENT_LOOP_RECOVERY.md](./AGENT_LOOP_RECOVERY.md) - Truncation recovery mechanisms
