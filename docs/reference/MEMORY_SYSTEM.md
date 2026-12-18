# Memory System

> Persistent knowledge for LLM conversations via markdown-first notes, ephemeral raw memories, and offline consolidation.

## 1. Purpose

上下文的 L0 是有权限边界的会话原文，L1 是每次请求重建的模型视图，L2 负责独立整理笔记。本文其余章节沿用记忆子系统内部的旧称，记忆 L0 指短期 RawMemory，记忆 L1 指持久笔记。短期记录可以清理，不能单独承担会话原文恢复。

[会话结束投影](../../src/memory/project_scope/history.rs) 在获准的范围内核对会话代次、角色与内容。工具归档不会自动获得记忆摄取授权。RawMemory 的 source_keys 和 source_spans 标记已核实的来源，旧记录缺少来源时不补造。

[Markdown 存储](../../src/memory/store/markdown/raw_memory.rs) 在写入时对来源去重。[压缩服务](../../src/memory/compression/service.rs) 和[做梦复核](../../src/memory/dreaming/stages/note_review.rs) 保留可用的笔记来源。来源标识不保证原文仍可读，显式删除后不能借助去重记录还原正文。

## 2. Design Principles

- **L0 (raw, ephemeral) → L1 (notes, persistent) separation.** Transcripts are transient; knowledge lives as markdown.
- **Markdown is the source of truth; SQLite is a rebuildable index.** Every table can be reconstructed from the `.md` files on disk.
- **One trait per storage concern.** No monolithic `MemoryStore` — each capability is its own trait so callers depend only on what they use.
- **LLM sovereignty.** Classification, merge, and synthesis decisions go to the model, not to regex or keyword heuristics.
- **Real filesystem over VFS abstractions.** Notes are ordinary files a human can `cat`, `grep`, back up, and version-control.

## 3. Two-Layer Data Model

```
Gateway / Agent Loop
    │
    ▼
┌─────────────────────────────────────────────────────────────┐
│ raw Markdown + metadata.db index                            │
│   raw/memories/{agent-sha256}/{uuid}.md                     │
│   agents · workspaces · sessions · raw_memory_index          │
│   consumed by CompressionService (is_processed metadata)     │
└─────────────────────────────────────────────────────────────┘
    │  CompressionService (realtime)
    ▼
┌─────────────────────────────────────────────────────────────┐
│ notes (Markdown files + SQLite index)                        │
│   ~/.aleph/memory/note/{agent}/{category}/*.md               │
│   notes_index · notes_links · notes_fts · notes_vec_{dim}    │
└─────────────────────────────────────────────────────────────┘
    │  Dream Daemon (offline, idle-only)
    ▼
   consolidate / drift / synthesis / lint / decay / digest
    │
    ▼
 queries: NoteFactRetrieval.retrieve() → ScoredFact<MemoryFact>
```

Gateway writes conversation turns to Markdown raw memory through `RawMemoryStore`. The production `MarkdownSessionStore` uses `metadata.db` for file mapping, processing state and correction state. `CompressionService` drains pending rows, reads their Markdown bodies, asks an LLM to extract durable facts, and writes Markdown notes under the Aleph home's `memory/note/{agent}/{category}/`. / Raw 正文存 Markdown，文件映射、处理状态和纠正游标存生产数据库。离线命令 `aleph-migrate import-raw` 将历史 `raw_memories` 逐条送入同一生产存储。 [Raw storage and import](memory/RAW_MEMORY.md)

`NoteIndexer` validates full-document writes before publishing and then maintains the SQLite projections for notes, wikilinks, FTS5 and per-dimension vectors. Raw and Note share Markdown front matter framing. Note reads preserve the body and derive facts and provenance together. Offline, the Dream Daemon consolidates clusters, resolves drift, synthesizes insights, lints schemas, decays weak notes, and emits digests. Queries flow through `NoteFactRetrieval` and return `ScoredFact<MemoryFact>`. / Note 完整编辑先解析再落盘，复用已有索引链路。 [Notes](memory/NOTES.md) · [Retrieval](memory/RETRIEVAL.md)

### 3.1 Cognitive-layer view (working → episodic → semantic → raw)

The two physical tiers above *realise* a human-memory-style four-layer model; [`CognitiveLayer`](../../src/memory/context/enums.rs) is the canonical labelling, derived (not stored) at render time by `assembler::render::cognitive_layer`:

| Cognitive layer | Realised by | Decay |
|---|---|---|
| **Working** (current task) | live session / scratchpad + raw items in the `session_recent` slot | n/a (ephemeral) |
| **Episodic** (experiences, causal chains) | session summaries, `transcript` / `subagent-*` notes | retrieval recency + dream decay |
| **Semantic** (facts & rules) | distilled `preference` / `learning` / `skill` / `reference` notes | severity-floored confidence decay |
| **Raw** (audit / 回溯 base) | Markdown bodies indexed by `raw_memory_index` | owner-authorized deletion |

Retrieved items are stamped with their layer in the assembled memory context (markdown header + XML `layer="…"` attribute) so the model perceives the structure. Notes flagged `permanent: true` (or tagged `permanent` / `pinned`), and categories in `memory.memory_decay.protected_types`, are exempt from decay/archival — the "永久核心知识不受影响" guarantee (see [DREAM_DAEMON.md](memory/DREAM_DAEMON.md) §5.5).

**Hot-surfacing & time-decay at recall** default **on** (`memory.retrieval_scoring`): frequently-recalled notes bubble up (`reinforcement`, from `recall_signals` counts), stale ones fade (`recency`); both read existing data with no extra model calls. See [RETRIEVAL.md](memory/RETRIEVAL.md).

**Embeddings** are pluggable via the `EmbeddingProvider` trait (OpenAI / SiliconFlow / Ollama through the OpenAI-compatible `RemoteEmbeddingProvider`); the **data-stays-local** requirement is met today by pointing it at a local **Ollama**. A *bundled* in-binary ONNX backend is intentionally **not** added — it would pull a heavy single-purpose native dependency into core (violates redline R3 核心轻量化) for a privacy goal the local-Ollama path already satisfies. It remains a clean future addition behind the same trait if the trade-off changes.

## Runtime lifecycle boundary / 运行时生命周期边界

The [current-state locator](FEATURE_LOCATOR.md#current-state--当前现状) is the cross-subsystem entry for this bounded contract and its deferred boundaries. / [当前现状入口](FEATURE_LOCATOR.md#current-state--当前现状) 是该有界契约及其 deferred 边界的跨子系统入口。

The current production slice adds one source-owned `MemoryRuntime` for derived Memory resources, admission and retained work. Off keeps raw chat and Markdown session archival available while rejecting new derived Memory operations. Work admitted before stop drains through the source owner; a later start constructs a fresh derived bundle, so old derived resource and Tool handles do not survive restart. Raw session storage remains separately owned, and Runtime/resource authority is distinct from canonical Tool publication. / 当前生产切片以一个 source-owned `MemoryRuntime` 负责派生 Memory 资源、准入与保留任务。Off 时 raw chat 与 Markdown session 归档继续可用，新的派生 Memory 操作被拒绝；stop 前已准入工作由 source owner 排空，重新 start 构造新的派生 bundle，旧派生资源与 Tool handle 不跨重启存活。raw session storage 仍独立持有，Runtime/resource 权威与 canonical Tool 发布权威分离。

When Memory belongs to a Capability Group, its effective switch combines `memory.enabled` with the group switch. The configuration writer submits native start or closes admission for stop before publishing the new configuration. The stop receipt confirms Off after cleanup or reports the source failure. Transfer requires confirmed cleanup in the current group. / Memory 加入能力组时，`memory.enabled` 和组开关共同决定是否启用。配置写入方在发布新配置前提交原生启动，或关闭准入以停止。停止回执确认清理后的 Off 状态，或返回源端故障。迁移前须确认当前组下的清理已完成。 [Capability Group](ARCHITECTURE.md#capability-group-composition--能力组编排)

The 2026-11-03 bounded source-owned closure makes the runtime bundle the sole production reconciler owner: Admin API resolves the current generation per request, and runtime-created compression rejects missing admission before consuming raw rows or dispatching extensions. The reflector callback is admitted through the same backend operation; session-end raw archival remains available while derived work is Off. `FlushRegistry` remains process-global coordination, not worker ownership. The source census and effect evidence are recorded in the [2026-11-03 run](../superpowers/runs/2026-11-03-memory-source-owned-boundary-run.md), with the approved [design](../superpowers/specs/2026-11-03-memory-source-owned-boundary-design.md) and [implementation plan](../superpowers/plans/2026-11-03-memory-source-owned-boundary-plan.md). / 2026-11-03 有界 source-owned closure 使 runtime bundle 成为唯一生产 reconciler owner：Admin API 每次请求解析当前 generation；runtime 创建的 compression 在消费 raw row 或派发 extension 前拒绝缺失的 admission。reflector callback 通过同一 backend operation 准入；derived Memory Off 时 session-end raw 归档仍可用。`FlushRegistry` 仍是进程级协调器，不是 worker owner。source census 与 effect evidence 见运行记录、已批准设计和实施计划。

These observations close only the named reconciler/compression/callback/flush boundary. They do not establish a universal stop for every Memory writer, a universal scheduler, process isolation, native unloading, RSS reclamation, or exactly-once external effects. / 这些观察只闭合所列 reconciler/compression/callback/flush 边界，不证明所有 Memory writer 的 universal stop、universal scheduler、进程隔离、native unload、RSS 回收或外部效果 exactly-once。

The FileSessionStore archives reused session keys with collision-safe same-day suffixes such as `<key>-1`. Evidence for the 2026-11-02 lifecycle slice is recorded in the [lifecycle run](../superpowers/runs/2026-11-01-memory-runtime-lifecycle-run.md); its approved scope is in the [design](../superpowers/specs/2026-11-01-memory-runtime-lifecycle-design.md). / FileSessionStore 对复用 session key 使用带序号的同日归档目录，例如 `<key>-1`。2026-11-02 生命周期切片的证据见运行记录，批准范围见设计文档。

The 2026-11-04 Windows slice distinguishes an occupied destination from a sharing denial: with no destination, OS errors 5/32/33 retry the same path with six delays of 25/50/100/200/400/800 ms; the nominal total is 1575 ms, not an end-to-end I/O deadline. The existing suffix contract and 1024 collision cap remain. Exhaustion still returns the underlying OS error. Native controlled-handle tests cover recovery after release, bounded failure and preservation of the source and incumbent archive. The rebuilt Windows server passed providerless 102/102 and configured 110/110 probe checks, plus three 20-cycle file-backend archive runs with no first-attempt failures and unchanged prior-archive hashes. The [Windows rename run](../superpowers/runs/2026-11-04-windows-archive-rename-retry-run.md) records these native results separately from the aborted full-lib suite and its baseline comparison. / 2026-11-04 Windows 切片区分目标已存在与共享拒绝：目标不存在时，OS error 5/32/33 在同一路径上按 25/50/100/200/400/800 ms 重试六次，名义总退避 1575 ms，不是端到端 I/O 时限。序号命名契约与 1024 碰撞上限保持不变，耗尽后仍返回底层 OS 错误。Windows 原生受控句柄测试覆盖释放后恢复、有界失败、源目录与既有归档保留；重建 server 的 providerless 102/102、configured 110/110 与三轮 20 次 file backend 归档均通过，无首次失败且旧归档哈希不变。运行记录将这些原生结果与中止的全量库测试及其基线对照分别记载。

The full-lib suite remains non-green; tests after the abnormal exit were not executed. Same-name baseline failures do not establish identical causes. / 全量库测试仍未绿，异常退出后的测试未执行；与基线同名失败不等于根因相同。

The sampled attribution experiment did not establish a store-owned transcript handle leak, so transcript closure is unchanged; the owner of the earlier intermittent live denial remains unexplained. The effective default-backend discrepancy is a separate open finding, and Linux/macOS are unverified by this slice. The run also retains the deferred UI/desktop, RSS reclamation, external-effect exactly-once and cluster/multiprocess boundaries. / 归因采样未证实服务自身 transcript 句柄泄漏，因此未改其关闭方式；此前间歇性 live 拒绝的句柄持有者仍未解释。实际默认 backend 差异留作独立问题，本切片未验证 Linux/macOS；运行记录仍保留 UI/desktop、RSS 回收、外部效果 exactly-once、集群/多进程的 deferred 边界。

## 4. Storage Traits

| Trait | File | Purpose | Primary caller |
|---|---|---|---|
| `NoteStore` | `src/memory/notes/store.rs` | Notes index, wikilinks, FTS, vector search | `NoteFactRetrieval`, `NoteIndexer` |
| `RawMemoryStore` | `src/memory/store/raw_memory.rs` + `src/memory/store/markdown/` | Markdown raw CRUD + metadata `is_processed` flag | `CompressionService`, `SessionCompactor` |
| `DreamStore` | `src/memory/store/mod.rs` | Dream status + daily insights | `DreamDaemon` |
| `CompressionStore` | `src/memory/store/mod.rs` | Compression-run audit metadata | `CompressionService` |

The production `RawMemoryStore` implementation is `MarkdownSessionStore`; `SqliteMemoryBackend` remains the notes/vector/Dream backend and does not implement raw-memory storage. `metadata.db` stores the rebuildable identity and raw metadata indexes.

## 5. Working Memory Assembler

The `WorkingMemoryAssembler` trait (`src/memory/assembler/mod.rs`) produces a `MemoryEnvelope` before every LLM call. This is the bridge between retrieval and prompt injection:

```rust
#[async_trait]
pub trait WorkingMemoryAssembler: Send + Sync {
    async fn assemble(
        &self,
        query: &str,
        agent_id: &str,
        session_id: Option<&str>,
        budget: AssemblyBudget,
        filter: FactSourceFilter,
    ) -> Result<MemoryEnvelope, AlephError>;
}
```

`HybridAssembler` is the production implementation. It:
1. Calls `NoteFactRetrieval::retrieve` for hybrid search
2. Optionally runs LLM re-ranking (`AiProviderReranker`) — this one pins a
   `"respond only with strict JSON"` system message, because `rerank::parse_response`
   accepts nothing else. Anything that asks a model for **prose** (the `/end-summary`
   synthesizer, `SessionReflector`) must take `AiProviderSummaryLlm` instead: the two
   wrap the same provider and differ only in whether that system message is pinned,
   so they look interchangeable and are not. There is deliberately no `SummaryLlm`
   impl on the reranker to fall back on.
3. Hydrates results into `EnvelopeItem`s
4. Applies registered `MemoryExtension::on_retrieve` hooks
5. Renders the envelope to XML via `render_with(&env, RenderStyle::Xml)`

The `MemoryEnvelope` structure (`src/memory/assembler/envelope.rs`) carries schema version, query, slots (each with a `SlotKind`: `UserProfile` / `SessionRecent` / `RelevantNotes` / `Feedback` / `RawFragments` / `Nudges`), and metadata:

```rust
pub struct MemoryEnvelope {
    pub schema_version: String,
    pub generated_at: i64,
    pub query: String,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub slots: Vec<EnvelopeSlot>,
    pub meta: EnvelopeMeta,
}
```

## 6. Scratchpad

The scratchpad (`src/memory/scratchpad/`) is an in-session working-memory buffer — orthogonal to L0/L1. It is per-session and non-archival: when a session ends, the scratchpad is discarded (not compressed into notes).

Key types:

- `ScratchpadConfig` (`manager.rs`) — filename, backup-on-write flag.
- `ScratchpadManager` (`manager.rs`) — writes `scratchpad.md` under `~/.aleph/workspaces/<agent_id>/` (see `default_workspace_root`; per-run project overrides do NOT relocate the scratchpad — runtime working memory stays bound to the agent).

Scratchpad lives at the session level (active plan, current step), whereas L0 raw memory is the session **archive** and L1 notes are cross-session knowledge. The three layers do not overlap: a scratchpad entry never becomes a note directly, and notes never flow back into the scratchpad.

The scratchpad's `## Plan` section is also the agent's **execution list**
(todo/plan): `- [ ]` / `- [~]` / `- [x]` three-state checkboxes written by the
model through the `scratchpad` tool, projected onto the wire as
`aleph_protocol::plan::PlanSnapshot`, and consumed by the run-start
`<execution_plan>` prompt block, the compaction carry
(`context::compact::plan_carry`), the `ScratchpadGoalVerifier` stop guard, the
channel progress push, and the Panel Todo strip. That whole surface — including
the write semantics (whole-list replace with status inheritance, single
in-progress enforced in code, self-healing section upsert) — is documented in
FEATURE_LOCATOR §3.13; this section covers only where the bytes live.

## 7. Memory Event Sourcing

Every mutation to a note is captured as an immutable `MemoryEvent` wrapped in a `MemoryEventEnvelope`. This provides an audit trail and enables time-travel queries.

Events are classified as:
- **Skeleton** — structural mutations persisted immediately (`NoteCreated`, `NoteContentUpdated`, `NoteInvalidated`, `NoteRestored`, `NoteDeleted`, `NoteConsolidated`, `NoteMigrated`)
- **Pulse** — high-frequency observations buffered before persist (`NoteAccessed`)

Key types (`src/memory/events/mod.rs`):

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum MemoryEvent {
    NoteCreated { note_path: String, content: String, note_type: NoteType, ... },
    NoteContentUpdated { note_path: String, old_content: String, new_content: String, reason: String },
    NoteAccessed { note_path: String, query: Option<String>, relevance_score: Option<f32>, ... },
    // ... other variants
}
```

The `MemoryCommandHandler` (`src/memory/events/handler.rs`) projects events into the notes layer: append to event log → fold events via `EventProjector` → write markdown → re-index. This is the "notes dual-write" pattern: event log is the audit source of truth; markdown files are the primary read surface.

## 8. Memory Extensions

The memory pipeline exposes three hook points through the `MemoryExtension` trait (`src/memory/extensions/traits.rs`):

| Hook | When | Purpose |
|------|------|---------|
| `on_retrieve` | After assembly, before XML rendering | Augment/filter/reorder the envelope |
| `on_capture` | Before `insert_raw_memory` | Inspect/redact/block raw memories |
| `produce` | Dedicated scheduler tick | Produce raw memories from external sources |

Dispatch semantics (`src/memory/extensions/registry.rs`):
- `on_retrieve` — sequential broadcast, 2s timeout per plugin
- `on_capture` — chained pipeline, 3s timeout, `Block` short-circuits
- `produce` — parallel per-plugin, 30s timeout

First-party extensions implement `MemoryExtension` directly in Rust; third-party plugins implement the same hooks over MCP via `McpMemoryExtension` (`src/memory/extensions/mcp_adapter.rs`). Both register to the same `MemoryExtensionRegistry`.

The `MemoryProducerScheduler` (`src/memory/extensions/scheduler.rs`) ticks every 10s, calling `produce` on registered extensions and routing results through `insert_with_capture_filter` so producer-generated memories still pass `on_capture`.

## 9. Interfaces

The memory system is exposed to the LLM through built-in tools. Each links to the relevant subdocument.

| Tool | Purpose | Doc |
|---|---|---|
| `note_manage` | CRUD on notes (unified skill/reference/other) | [NOTES.md §11](memory/NOTES.md) |
| `memory_search` | Hybrid retrieval | [RETRIEVAL.md §12.1](memory/RETRIEVAL.md) |
| `memory_browse` | Filesystem browser over notes | [RETRIEVAL.md §12.2](memory/RETRIEVAL.md) |
| `memory_explore` | Multi-hop (Ripple) exploration | [RETRIEVAL.md §12.3](memory/RETRIEVAL.md) |
| `recall_context` | Session raw-data restore | [RETRIEVAL.md §12.4](memory/RETRIEVAL.md) |
| `memory_reflect` | LLM synthesis over retrieved memories | [RETRIEVAL.md §14](memory/RETRIEVAL.md) |
| `session_complete` | Mark task complete, trigger session-end capture | [RAW_MEMORY.md §6.4](memory/RAW_MEMORY.md) |
| `remember` | Curated `MEMORY.md` hot zone (add / replace / remove / atomic batch) | §17 below |
| `flag_user_correction` | Record a user correction — entry point of the correction rail | §17 below |

## 10. TOML Configuration

Keys below are the subset of `MemoryConfig` (`src/config/types/memory/`) that operators actually tune. Defaults are shown inline.

```toml
[memory]
enabled = true                          # master switch
max_context_items = 5                   # max memories injected per turn
retention_days = 90                     # 0 = never delete
vector_db = "sqlite-vec"                # only backend today

ai_retrieval_enabled = true             # LLM-picked vs pure-vector selection
ai_retrieval_timeout_ms = 3000          # cap on LLM selection call
ai_retrieval_max_candidates = 20        # pre-LLM candidate pool size
ai_retrieval_fallback_count = 3         # fallback when LLM selection fails

conflict_similarity_threshold = 0.85    # dedupe/conflict cutoff
max_facts_in_context = 5                # notes injected per turn
raw_memory_fallback_count = 3           # raws used if notes are insufficient

rrf_k = 60                              # Reciprocal Rank Fusion constant
bm25_bonus_weight = 0.15                # extra BM25 lift in fusion
query_expansion_enabled = false         # synonym expansion (off by default)
backup_enabled = true                   # JSONL backup of notes
backup_max_files = 7                    # backup retention

[memory.dreaming]
enabled = true                          # offline consolidation daemon
idle_threshold_seconds = 900            # system idle before a run (15 min)
window_start_local = "02:00"            # allowed run window start
window_end_local = "05:00"              # allowed run window end
max_duration_seconds = 600              # hard cap per run (10 min)
weekly_enabled = true                   # weekly deep synthesis
weekly_interval_days = 7
cluster_dbscan_eps = 0.3                # DBSCAN epsilon (cosine distance)
cluster_dbscan_min_samples = 2
drift_similarity_threshold = 0.85
drift_max_pairs_per_run = 20
synthesis_min_cluster_size = 3
synthesis_max_insights = 10

[memory.memory_decay]
half_life_days = 30.0                   # note-strength half-life
min_strength = 0.1                      # prune threshold
protected_types = ["personal"]          # never decayed

[memory.reflection]
enabled = false                # master switch — flipping this ONE flag lights the
                               # whole lessons + open-loops pipeline (LLM call per
                               # substantive session end, so it stays opt-in)
min_turns = 5                  # substance gate: skip trivial sessions
min_user_chars = 200           # counted in CHARS, not bytes — the gate measures
                               # writing, not encoding (a CJK session used to
                               # clear it at ~1/3 the advertised engagement)
cooldown_minutes = 30          # per-agent throttle; the watermark persists to the
                               # compression_metadata table (consumer key
                               # "session_reflection") so restarts don't reset it
open_loop_tracking = true      # extract unresolved questions / promised follow-ups
                               # in the SAME reflection call → OPEN_LOOPS.md
open_loop_inject_prompt = true # inject persisted open loops into the next
                               # session's curated context (R5 — AI 主动到达)
```

The curated envelope's own render policy — including the two knobs that bound the
**injection** side of open loops — lives in `[memory.curated]`, beside the budgets
for the other two blocks of the same envelope. The split is by owner, not by
feature: `[memory.reflection]` decides whether loops are *written*,
`[memory.curated]` decides how the envelope renders what it finds.

```toml
[memory.curated]
memory_char_limit = 2200       # MEMORY.md hot zone
user_char_limit = 1375         # USER.md profile block
legacy_warn_threshold = 0.95   # NEAR LIMIT banner
open_loops_char_limit = 2000   # <OpenLoops> block
open_loops_max_age_days = 14   # stop injecting a capture older than this; 0 = no
                               # ceiling. OPEN_LOOPS.md is rewritten ONLY when a
                               # reflection runs to completion, so every early
                               # return (cooldown / min_turns / LLM error) leaves
                               # the previous capture in place — without a ceiling
                               # a month of sub-threshold sessions keeps
                               # re-injecting month-old follow-ups. A capture whose
                               # date cannot be read counts as expired, not fresh;
                               # the next completed reflection re-stamps the file.
```

**The section reached the running provider for the first time on 2026-08-07.**
`init_memory_context_provider_with_extensions` had never called
`with_curated_config`; the only caller in the tree was a unit test that built its
own provider, so all five keys parsed, persisted, and changed nothing — the two
`open_loops_*` ones from the day they were added, the three budgets from the
start. The factory now takes the section as a **parameter with no default**, so
a construction site that omits it fails to compile. Do not reintroduce a default
to shorten the signature.

### Panel 记忆设置 / Panel Memory settings

设置 → 记忆在桌面和 Web 共用同一 NSH 页面。**会话反思**包含两个 `open_loops_*`
预算，其余三个预算位于**精选上下文预算**。事实衰减与召回强化分别在**事实衰减**
和**显著性**调整。召回强化使用 `memory.retrieval_scoring.reinforcement_enabled`
和 `reinforcement_weight`。重排由设置 → 重排维护。

Desktop and Web share the NSH Settings → Memory page. **Session Reflection**
contains the two `open_loops_*` budgets. **Curated Context Budget** contains the
other three. **Fact Decay** and **Salience** control decay and recall reinforcement,
respectively. Recall reinforcement uses `memory.retrieval_scoring.reinforcement_enabled`
and `reinforcement_weight`. Settings → Reranking owns reranking.

基础设置中的**记忆与 Nebula**通过 `capabilities.settings.*` 保存网关默认值。跟随默认值的会话从下一轮应用该设置，已保存的单会话设置继续由 Core 解析。
其余表单由管理员通过
`memory_config.get` 读取、通过 `memory_config.update` 仅写改动字段，再回读确认。
Core 递归合并配置，并把 `compression` 投影到 `[policies.memory.compression]`。
`[memory]` 的重载影响为 `ReloadImpact::Restart`。包含 `CuratedConfig` 在内的启动期
配置在下次 Gateway 启动时生效。检索调试、梦境洞察、纠正记录各自调用有范围限制的
诊断接口，数据可见性由 Core 决定。

**Memory and Nebula** in Basic Settings saves the Gateway default through
`capabilities.settings.*`. Conversations that inherit the default use it on the next turn.
Core still resolves any saved conversation override. Administrators load the form
with `memory_config.get`, send edited fields with `memory_config.update`, and
verify them by reading back. Core merges the configuration recursively and maps
`compression` to `[policies.memory.compression]`. `[memory]` has
`ReloadImpact::Restart`. Startup configuration such as `CuratedConfig` takes
effect on the next Gateway start. Retrieval Debug, Dream Insights and Corrections
use scoped diagnostics whose data visibility is determined by Core.

[NSH form](../../interfaces/panel/shell/GatewayMemory.tsx) ·
[Field schema](../../interfaces/panel/shell/memorySettings.ts) ·
[Diagnostics](../../interfaces/panel/shell/MemoryDiagnostics.tsx) ·
[Gateway handlers](../../src/gateway/handlers/memory_config.rs) ·
[Reload impact](../../src/config/reload_impact.rs)

Compression **scheduling** lives under `[policies]`, not `[memory]` (`src/config/types/policies/memory.rs`):

```toml
[policies.memory.compression]
turn_threshold = 20                # conversation turns before a compression run
background_interval_seconds = 3600 # hourly background drain cadence
```

The live compression triggers are: turn threshold, hourly background interval, session-end flush, correction flush (`flag_user_correction`), and the `memory.compress` RPC. The former idle-timeout trigger (and its `idle_timeout_seconds` knob) was removed — it never had a reachable production path; old config files carrying the key still parse (unknown keys ignored). Batch size is fixed at 50 raws per run.

Embedding provider, rerank, scoring pipeline, and noise filter live in dedicated subtables — see [RETRIEVAL.md](memory/RETRIEVAL.md).

## 10b. Per-session memory mode (2026-08-11)

`[memory] enabled` is install-wide. The question users actually have is
per-conversation: *this* thread is a clean-room review, or a demo, or a
transcript someone else will read — do not fold my curated memory, my note index
and my recall hits into it. Turning the global switch off to get that costs
every other conversation its memory, so nobody does; they open a second agent
instead and split their memory partition permanently.

`MemoryMode::{On,Off}` (`src/memory/session_memory_mode.rs`) is the fifth
session knob, alongside the exec tier, the usage mode, the thinking level and
the model pin — same carrier (`identity_meta.custom["memory_mode"]`), same
**request > session > global** precedence, resolved in
`gateway::execution_engine::turn_memory` (a line-for-line twin of `turn_mode`).

**What it gates, and what it deliberately does not:**

- **Gated**: the three *injected* envelopes — curated memory, the wiki
  orientation index, and per-query hybrid recall — at the one point they
  converge, `harness_bridge::prompt_build`. One condition covers the family;
  none of the three builders knows the knob exists.
- **Not gated — the memory tools.** `memory_search`, `remember`, `note_*` stay
  callable. Silently removing a tool the model can see is how a model ends up
  insisting it saved something it did not.
- **Not gated — writes.** A muted conversation still records what it learns.
  Muting the read side must not quietly mute the write side, or a user who
  wanted a clean prompt finds a hole in their history months later.

**The muted case is stated in the prompt** (`OperatingEnvelopeLayer`'s
`MEMORY_MUTED_LINE`, rendered only when off, so every unmuted prompt stays
byte-identical). Withheld memory is indistinguishable from absent memory from
the inside: without the line the model concludes it never knew, and then either
invents a reason for the gap or re-asks what the user already told it. The line
also names what is still reachable, so "no memory" is not read as "the memory
tools are gone".

**codex parity, minus one state.** codex threads carry `memory_mode`
(`enabled` / `disabled` / `polluted`) and its TUI settings page writes it per
thread. Aleph does not port `polluted`: it marks a thread whose context came
from an external MCP source and is therefore unsafe to *learn from* — a
write-side concern Aleph answers elsewhere (`memory_trace`, the ingest
governance gate). This knob is read-side only.

⚠️ **`[memory] enabled` gets its first consumer here — a behaviour change for
installs that set it to `false`.** The flag is documented above as the master
switch, is surfaced by `src/config/ui_hints`, and is logged at startup by both
`config::load` and `config::validate`; before 2026-08-11 **nothing read it to
decide anything**. The gate in `src/memory/assembler/hybrid.rs` reads
`[memory.assembler] enabled`, a different flag with a narrower meaning (whether
hybrid retrieval runs), so an install that turned the master switch off still
had its curated memory and note index folded into every prompt. Those installs
now get what they configured. The alternative — leaving the switch inert and
making the per-session knob purely additive — would have preserved byte-identical
behaviour at the price of keeping a documented switch that does nothing, which is
the worse of the two lies.

Surfaces: `chat.send{memory}` / `agent.run{memory}`, `sessions.patch`
(`memory_mode`), TUI `/memory-mode on|off|default`, and the attach snapshot on
`chat.history`. See [FEATURE_LOCATOR §5.23](FEATURE_LOCATOR.md).

## 11. Knowledge Graph (Wikilinks)

Notes form an Obsidian-compatible knowledge graph through `[[wikilink]]` syntax:

- **Extraction**: `extract_wikilinks()` parses `[[note-name]]` from markdown bodies
- **Resolution**: `src/memory/notes/links/resolve.rs` resolves an explicit path, a file name, or an alias against the indexed notes.
- **Bidirectional linking**: `note_manage` tool supports `link` operations that create reciprocal connections
- **Graph traversal**: `memory_explore` performs multi-hop Ripple exploration across the wikilink graph
- **Maintenance**: Dream Daemon's `note_lint` stage repairs broken wikilinks and rewrites renamed targets

The `notes_links` SQLite table stores outgoing links per note, enabling fast graph traversal without re-parsing markdown.

### Panel graph and note management / 面板图谱与笔记管理

- 记忆工作区使用共用侧栏显示 Agent 身份和搜索范围。宽屏星图右下显示首访选择提示、最近访问和笔记详情，紧凑布局使用独立详情页。统一搜索回车请求 Core 的 `graph.search`，在 Galaxy 中打开第一条带精确地址的结果，在 Vault 中展示结果列表。正文 Wiki 链接优先使用现存有效出链，并以授权搜索中的唯一精确匹配补充。重复标题和失效链接在详情中显示状态。/ The shared sidebar shows Agent identity and search scope. The wide Galaxy overlays selection guidance, recents, and details. Compact layouts open a dedicated detail page. Enter submits `graph.search` to Core. Galaxy opens the first result with an exact address, and Vault displays the matches as a list. Wiki links use active outgoing relations first and can fall back to a unique exact match in authorized search. Details display ambiguous and unavailable link states. [Memory workspace](../../interfaces/panel/modules/MemoryNebula.tsx)
- 星图通过共享 Canvas 绘制透视轨道视图。聚焦依据当前图谱的选中节点和一跳邻居，连线密度控制最多 640 条关系的绘制预算。当前视口帧向弧线、节点、标签和拾取提供同一份投影几何。背景关系按样式合并描边，选中的有向关系在可见目的端显示箭头。微光每 250 ms 单独更新部分节点的亮度，画布隐藏、宿主失活、减少动态效果、手势期间和卸载时停止计时。关闭详情或改选时清除属于旧笔记的邻域请求与重试。 / The shared Canvas draws a perspective orbit view. Focus uses the selected note and its one-hop neighbors in the loaded graph. Link density budgets up to 640 drawn relations. The current viewport frame supplies shared projected geometry for curves, stars, labels, and picking. Background relations draw in style batches, and selected directed relations show arrowheads at visible destinations. Shimmer updates the luminance of a subset of stars every 250 ms and stops while hidden, inactive, under reduced motion, during gestures, and on unmount. Closing the detail or selecting another note clears the old note’s neighborhood request and retry. [Canvas](../../interfaces/panel/modules/NebulaCanvas.tsx) · [Viewport geometry](../../interfaces/panel/modules/nebulaViewport.ts) · [QA replay](../../qa/nsh_s2_shell/README.md#memory-nebula-fixtures--记忆星云夹具) · [配对实测 / Paired verification](../superpowers/runs/2026-12-11-nsh-memory-nebula-simplification.md)

- Vault 的笔记详情、来源和一跳邻域共用 Core 返回的 `(agent_id, node_id)`。从 Vault 打开的邻域可通过 `Back to notes` 恢复原 Agent、已提交的查询、分类和页码。Vault 重新取数并校正越界页。原行仍在有效页时恢复其焦点，原行消失时聚焦 `Refresh notes`。切换 Agent、连接身份变更或读取遭拒会清除返回上下文。 / Vault detail, sources, and the one-hop neighborhood use the `(agent_id, node_id)` returned by Core. `Back to notes` from a Vault neighborhood restores the original Agent, submitted query, facet, and page. Vault fetches fresh results and corrects an out-of-range page. Focus returns to the exact row on the valid page or to `Refresh notes` if the row is gone. An Agent change, connection identity change, or refused read clears the return context. [Vault](../../interfaces/panel/modules/MemoryVault.tsx) · [Memory workspace](../../interfaces/panel/modules/MemoryNebula.tsx)

- The Nebula overview requests 100 notes from the primary read partition, ranked by link count, update time, then path. [`graph.search`](../../src/gateway/handlers/graph/search.rs) can return authorized notes outside that window. [`graph.query`](../../src/gateway/handlers/graph/query.rs) also accepts `{ focus: NoteAddress }` and returns the root plus up to 499 active one-hop neighbors in the exact partition. Focused replies prioritize root edges and report `truncated: true` when the 960 KiB result budget or the 4,096-entry JSON array limit omits edges. / 默认窗口从主读取分区取 100 条；搜索可找到窗口外笔记。聚焦窗口以精确分区的根笔记为中心，最多返回 500 条笔记。聚焦结果优先保留根节点的边，受 960 KiB 结果预算或单个 JSON 数组 4,096 项限制而裁减边时，返回 `truncated: true`。
- [`NoteAddress`](../../shared/protocol/src/memory_graph.rs) identifies the actual partition and note path as `(agent_id, node_id)`. Detail adds exact targets for active outgoing links and backlinks, preserving its existing path and lifecycle fields. The NSH Canvas keeps directed links distinct from the undirected springs used for layout. / 有效出链和回链提供实际分区地址供跳转；详情保留原有路径与生命周期字段。画布用无向弹簧排布，同时保留关系方向。
- [`graph.mutate_note`](../../src/gateway/handlers/graph/mutate.rs) accepts a bound v1 caller, exact address, SHA-256 revision of the Markdown returned by detail, a request-bound idempotency key, and an update, rename, or delete action. Core checks the caller’s partition access and compares the revision under the note corpus lock. Success returns the action status and resulting address. Conflicts preserve the draft. A partial write returns `reconciliation_required` with the affected address and, when applicable, the backlink source. The [checked indexer](../../src/memory/notes/indexer/checked.rs) persists an unfinished rename in the corpus so the same original address, revision and destination can resume after interruption. / 写入由 Core 校验调用方、分区和 Markdown 修订号。成功回执提供操作状态和结果地址，冲突时面板保留草稿。部分落盘通过结构化错误返回受影响的笔记和适用的回链源。未完成的重命名计划随语料库保存，使用原始地址、修订号和目标可继续执行。

### Galaxy recompute provider / 星系图重算 Provider

Dreaming 的全局和项目流程共享 Memory Runtime 持有的 `aleph/resources/memory.graph.recompute`。需要重算时，Core 把单个分区的图快照与有界的笔记正文发给本机 `aleph-graph-provider`。进程完成一项任务后退出。社区划分、图洞察、相关边评分和正文 MinHash 在子进程中计算。Core 验证响应的身份和范围，并在 SQLite 的同一事务中发布三类派生数据。`graph.query` 在一个读事务中取这些派生数据，访问权限仍由 Core 判定。 / The global and project Dreaming pipelines share a runtime-owned resource. Each job sends one partition snapshot and bounded note bodies to the local companion. The child computes communities, insights and related edges, including body MinHash, then exits. Core validates the response, publishes all three derived caches in one SQLite transaction and enforces read permissions. [Core owner](../../src/memory/dreaming/recompute/mod.rs) · [IPC contract](../../crates/aleph-graph-provider-ipc/src/lib.rs)

`memory.dreaming.graph_recompute.enabled` 默认开启，`provider_revision` 默认 `bundled`，由已验证的本机安装目录选择。管理员可通过 `config.patch` 或 `config.reload` 调整，并通过 `capabilities.describe` 查看状态、当前版本和目标版本。候选版本先通过预检，切换时 Core 等待在途任务退出并回收进程。每个 Memory Runtime 同时最多运行一个重算任务。 / The provider is enabled by default and follows the installed selector through `provider_revision = "bundled"`. Operators can change both settings through `config.patch` or `config.reload` and inspect the live status and revisions through `capabilities.describe`. Replacement preflights the candidate and waits for the incumbent job to exit and be reaped. Each Memory Runtime admits at most one recompute at a time.

禁用、忙碌、制品不可用或任务失败时，Dreaming 记录本次结果并继续后续阶段，已发布的派生数据仍可读取。启用时，成功处理只剩零条或一条笔记的分区会清理过期派生数据。 / A disabled, busy, unavailable or failed recompute leaves the last published data readable and records the outcome in Dreaming. An enabled recompute clears stale derived rows when the partition has fewer than two notes. [Design / 设计](../superpowers/specs/2026-12-01-memory-galaxy-recompute-provider-design.md) · [Release measurements / 发行实测](../superpowers/runs/2026-12-01-memory-galaxy-recompute-provider-evidence.md)

## Capability lifecycle status / Capability 生命周期状态（2026-11-01 historical snapshot）

**Historical snapshot / 历史阶段记录（2026-11-01）：** At the watcher/maintenance milestones described below, Memory had not yet been independently cold/stoppable: the shared backend, detached startup rebuild, graph consumers and other writers remained outside those bounded slices. This statement describes that dated milestone, not current production status. / **历史阶段记录（2026-11-01）：** 下述 watcher/maintenance 阶段尚未实现 Memory 独立 cold/stoppable；共享 backend、启动 rebuild、graph consumer 与其他 writer 仍在当时有界切片之外。此句描述特定日期的里程碑，不代表当前生产状态。

The later bounded runtime lifecycle and 2026-11-03 source-owned closure are current. The latter makes the runtime-owned reconciler the only production daemon and makes runtime-bound compression fail closed before raw consumption when admission is absent. See the current [Runtime lifecycle boundary](#runtime-lifecycle-boundary--运行时生命周期边界) and [source-owned boundary run](../superpowers/runs/2026-11-03-memory-source-owned-boundary-run.md). Raw/session archival remains separately owned; this does not establish a stop for every Memory writer. / 后续有界 runtime lifecycle 与 2026-11-03 source-owned closure 才是当前状态。后者使 runtime-owned reconciler 成为唯一生产 daemon，并让 runtime-bound compression 在 admission 缺失时、raw 消费前 fail-closed。见当前运行时边界及 source-owned boundary 运行记录。raw/session 归档仍独立持有；这不证明所有 Memory writer 均停止。

The [watcher shutdown design](../superpowers/specs/2026-10-31-capability-core-note-watcher-shutdown-design.md), [plan](../superpowers/plans/2026-10-31-capability-core-note-watcher-shutdown-plan.md) and [implementation run](../superpowers/runs/2026-10-31-note-watcher-shutdown-run.md) now describe an implemented bounded slice. `NoteVaultWatcher` retains its consumer and producer-stop work, and the common server teardown awaits the same owner in place. This still does not make Memory an independently cold/stoppable provider. At that watcher-only milestone, the shared backend, detached startup rebuild, graph consumers and other Memory writers remained outside its slice. The pinned debouncer hides native join errors, so no native-code unloading, process/thread isolation or RSS reduction is established.

The later [startup maintenance implementation run](../superpowers/runs/2026-11-01-note-maintenance-drain-run.md) implements the next bounded prerequisite: one concrete `NoteMaintenanceOwner` retains the actual orientation bootstrap and `full_rebuild_all` handles. The common post-server funnel drains watcher, then maintenance, before later shared-resource disposal, retaining pending handles on cancellation and the first observed JoinError as sticky evidence. The category JoinSet drains all children before returning its first error; nonfatal bootstrap/corpus failures and rebuild summaries are preserved. / 后续切片已收拢两个启动任务，取消可原位重试；不关闭共享 store，不代表所有 Memory writer 已停止。Early startup errors, OS-signal/live-server E2E and whole-Memory quiescence remain outside this evidence.

### Bounded Memory source-owned closure / 有界 Memory source-owned closure（2026-11-03）

The production Admin API resolves the reconciler from the current `MemoryRuntime` generation on each request; startup no longer starts a second server-owned reconciler. Runtime-created `CompressionService` checks backend admission before raw-row reads, extension dispatch or file effects, and refuses unavailable admission instead of detaching derived work. A retained reflector callback writes through the same backend operation and rejects after stop. Session-end raw archival remains available while derived Memory is Off. `FlushRegistry` remains process-global raw-to-derived coordination; it is not a worker owner. / 生产 Admin API 每次请求都从当前 `MemoryRuntime` generation 解析 reconciler；startup 不再启动第二个 server-owned reconciler。runtime 创建的 `CompressionService` 在读取 raw row、派发 extension 或文件效果前检查 backend admission，并在 admission 不可用时拒绝，而不是 detach 派生任务。保留的 reflector callback 经同一 backend operation 写入，stop 后拒绝。derived Memory Off 时 session-end raw 归档仍可用。`FlushRegistry` 仍是进程级 raw-to-derived 协调器，不是 worker owner。

Source evidence and owner/admission/retention/test census: [2026-11-03 run](../superpowers/runs/2026-11-03-memory-source-owned-boundary-run.md). Scope: [approved design](../superpowers/specs/2026-11-03-memory-source-owned-boundary-design.md) and [implementation plan](../superpowers/plans/2026-11-03-memory-source-owned-boundary-plan.md). This closes only the named boundary; it does not claim universal all-writer stop, native unload, RSS reclamation, process isolation or exactly-once external effects.

Endpoint effect evidence was closed in a separate validation-only slice: the real admin router now pins `204` before the owned daemon's first scan publishes a report, `503` while the runtime is Starting, Draining or Failed, and a restart whose response content — not handler identity — distinguishes the current generation. The full `alephcore --lib` suite fails the same 51 named tests at the pinned pre-slice baseline `063345f2f30bf999b28ee5d84aac860be8432fa7`, so the local delta adds no new full-suite failure. [2026-11-03 validation-closure run](../superpowers/runs/2026-11-03-memory-source-owned-validation-closure-run.md). / 端点效果证据在独立的 validation-only 切片中闭合：真实 admin router 现在钉住 owned daemon 首轮扫描发布前的 `204`、runtime 处于 Starting/Draining/Failed 时的 `503`，以及由响应内容（而非 handler identity）区分当前代的重启。全量 `alephcore --lib` 在固定 pre-slice 基线上失败的是同一批 51 个具名测试，因此本地 delta 没有新增全量失败。见 validation-closure 运行记录。 / 源码证据及 owner/admission/retention/test census 见运行记录，范围见已批准设计与实施计划。本切片只闭合所列边界，不宣称 universal all-writer stop、native unload、RSS 回收、进程隔离或外部 exactly-once。

## 12. Provenance Chain (Evidence Drill-Down) / 证据链

The evidence trace follows recorded references, not a fixed four-level hierarchy. A synthesis note can cite another note; a profile section starts with sessions; a distilled note can cite raw memories directly. None of these references proves that a source supports the claim. / 追溯沿已记录的引用走，不要求经过固定四层，也不裁定原文能否支持陈述。

**L3 (Session-level):** `USER.md` contains a machine-readable `## Sources` block listing, per profile section (Identity, Communication Style, etc.), which session IDs last modified that section. Example: `- Identity: sid_abc, sid_def`.

**L2 (Synthesis-level):** [`NoteSynthesisStage`](../../src/memory/dreaming/stages/note_synthesis.rs) derives the prompt, `links`, and frontmatter `source_notes` from the same ordered input list: at most 15 readable, nonblank previews of 300 characters. Fewer than three usable previews in a category leaves the prior summary unchanged. The stage uses the existing `NoteIndexer` writer. Dreaming's health score is computed after stage writes; it does not roll them back. / 合成提示词、普通链接和来源路径取自同一份实际输入列表；不足三条保留原综述。做梦健康评分发生在写入后，不回滚。

**L1 (Distillation-level):** Regular notes produced by `CompressionService` store per-fact provenance via two mechanisms:
- `source_notes` field: list of raw-memory IDs or notes that fed this note's creation.
- `fact_provenance` field: per fact (parsed from inline HTML comments `<!-- src: <id>, origin: raw_source, inferred: false -->`) tracing individual facts back to raw-memory rows.

Both are materialized into SQLite tables `notes_sources` and `notes_provenance` by the `NoteIndexer` via `index_note()`.

**L0 (Raw source):** Markdown raw bodies are authoritative; `metadata.db` stores the rebuildable `raw_memory_index`. Read APIs:
- `RawMemoryStore::get_raws_by_ids(agent_id, ids)` reads scoped raw bodies; `get_raw_ids_by_session(agent_id, session_id, limit)` returns an ordered ID prefix without reading bodies.
- `NoteStore::notes_citing(agent_id, source_ref, limit)` returns a sorted, deduplicated prefix of reverse matches from the `notes_sources` / `notes_provenance` union. Reverse matches are SQLite projection rows, not a revalidation of each citation against the current file. / 反查是 SQLite 投影，不表示当前 Markdown 已重新核实每条引用。

**Forward Trace / 正向追溯.** [`memory_trace`](../../src/builtin_tools/memory_trace.rs) reads source paths and fact markers from the same Markdown bytes. `raw_source` and `prior_note` identify different kinds of sources. An untyped `source_notes` entry matches an existing exact raw ID first; otherwise a well-formed note path is treated as a possible note. Ordinary `[[wikilinks]]` are navigation, not evidence. On unreadable, missing, or invalid indexed Markdown, the walker can use bounded `sources_of` as a degraded fallback; it does not mix that projection with a successfully parsed file. `facts[]` contains annotations on the requested note only: text without its marker, `origin`, `inferred`, and `source_id`. `inferred` records an annotation, not whether anyone actually said the words.

正向遍历从同一份 Markdown 取来源和事实标注；普通 wikilink 不当证据。可解析文件不与索引旧引用混读；已索引文件不可用时才降级读取 `sources_of`。`inferred` 是标注，不是对用户历史发言的判断。

**Address and presentation / 分区与呈现.** The [shared wire contract](../../shared/protocol/src/memory_trace.rs) serves the existing tool, `memory.trace` RPC, and [Panel drawer](../../interfaces/panel/modules/MemoryProvenance.tsx). The Gateway checks visibility before storage access. A composed ID or `exact_partition: true` with `agent_id` selects the literal partition; the flag grants no additional access. Older bare-ID requests still resolve the current scoped partition, including the curated write ledger. Panel sends the note/raw row's actual address. Note/profile files are confined to the named partition. / Panel 按行的存储地址精确读取；老请求含精选写入账本仍用原 scope。精确寻址不扩大权限，不跨分区补查。

**Limits and status / 上限与状态.** The walk follows authorized sources breadth-first (at most 64 note expansions and 500 source/reverse candidates); raw traces put the requested raw first, and profile traces start from the section's recorded sessions. Note and profile reads are limited to 4 MiB per file. The response shows at most 500 evidence rows and 100 root facts, with an 800-character cap on each fact text or raw excerpt. `max_results` limits evidence or ledger rows only, including zero. `truncated` means a budget omitted work or output; `incomplete` means a recorded source could not be resolved or read. A missing raw is `pruned`; `note_sources` distinguishes `available`, `unavailable`, and `not_visited`. / 预算截断与缺失不可混用；未展开的笔记不标成不可用。

## 13. Subdocument Navigation

- [Notes (L1)](memory/NOTES.md) — markdown-first persistent knowledge, indexing, `note_manage` tool, wikilink graph, event sourcing.
- [Raw Memory (L0)](memory/RAW_MEMORY.md) — ephemeral session data, compression input, capture hooks.
- [Dream Daemon](memory/DREAM_DAEMON.md) — 6-stage offline notes consolidation.
- [Retrieval](memory/RETRIEVAL.md) — hybrid search, scoring, tools, audit, reflection.
- [Extensions](memory/EXTENSIONS.md) — pluggable memory hooks (retrieve, capture, produce).

## 13. Troubleshooting

### High memory / disk usage

Symptom: `~/.aleph/memory/note/` or the SQLite database grow unbounded.

1. Shorten retention: `memory.retention_days = 30`.
2. Raise the decay prune floor: `memory.memory_decay.min_strength = 0.2`.
3. Shrink the decay half-life: `memory.memory_decay.half_life_days = 14.0` so stale notes fade faster.
4. Cap backups: `memory.backup_max_files = 3` (or `memory.backup_enabled = false`).
5. Tighten write-time dedupe: `memory.compound_ingest.dedup_similarity_threshold = 0.9`.

### Slow memory search

Symptom: `memory_search` latency exceeds ~1s.

1. Reduce fan-out: `memory.max_context_items = 3` and `memory.max_facts_in_context = 3`.
2. Shrink the LLM selection pool: `memory.ai_retrieval_max_candidates = 10`.
3. Tighten the LLM timeout: `memory.ai_retrieval_timeout_ms = 1500` (fallback to pure vector faster).
4. Turn off LLM selection entirely: `memory.ai_retrieval_enabled = false`.

### Missing relevant notes

Symptom: a note you know exists does not surface in search results.

1. Raise `memory.max_context_items` and `memory.max_facts_in_context` together.
2. Enable query expansion: `memory.query_expansion_enabled = true`.
3. Increase BM25 weight when the target note is a good lexical match: `memory.bm25_bonus_weight = 0.3`.
4. Use `memory_explore` for multi-hop traversal when single-shot retrieval keeps missing the wikilink neighborhood — see [RETRIEVAL.md](memory/RETRIEVAL.md).

## 14. Orientation layer (Spec 5, shipped 2026-04-14)

Aleph maintains three LLM-readable markdown files per agent —
`SCHEMA.md`, `index.md`, `log.md` — and a `NoteOrientation` trait that
projects the live `notes_index` into them. The orientation envelope
(schema + note index + recent-log tail) is injected at prompt build:
`src/orchestrator/harness_bridge/prompt_build.rs` calls
`MemoryContextProvider::build_orientation_user_message` (which returns
`None` in Tools mode or when no wiki handle is registered) and merges
the resulting XML with the curated-memory envelope via
`merge_stable_memory_envelopes`; the merged string rides the stable
prompt prefix that `CuratedMemoryLayer` injects verbatim, so
deployments without notes stay byte-identical. The same data is
available as the `note_orient` tool in Tools/Hybrid modes. Schema mutation goes through
the always-registered `note_schema` tool with optimistic concurrency via
content hashes. See
[docs/superpowers/specs/2026-04-14-memory-llm-wiki-evolution-design.md §2](../superpowers/specs/2026-04-14-memory-llm-wiki-evolution-design.md)
for the design; the four new markdown files now live alongside the
existing per-category note directories.

## 15. User profile (Spec 7, shipped 2026-04-17)

`USER.md` is a dialectic, session-end-synthesised user model with six
fixed sections (Identity, Communication Style, Motivations, Current
Focus, Stance Shifts, Open Questions). `ProfileSynthesizer` fires after
each `SessionEnd` raw is processed — the LLM merges session insights
into the existing profile with hash-guarded atomic writes. The profile
is injected as a `<UserProfile>` XML envelope on first turn and every
N turns thereafter (configurable). The `user_profile` tool exposes
read access in Tools/Hybrid mode. See
[docs/superpowers/specs/2026-04-14-memory-llm-wiki-evolution-design.md §4](../superpowers/specs/2026-04-14-memory-llm-wiki-evolution-design.md).

## 16. Query filed-back (Spec 8, shipped 2026-04-17)

High-value `memory_reflect` answers are automatically archived as
`query/` category notes. A two-tier gate (cheap: ≥3 sources + ≥200 chars;
LLM: novel synthesis check) decides filing. The `query_filed` SQLite
table deduplicates by `sha256(query)`. `NoteSynthesis` weekly stage
excludes `query/` to prevent recursion. See
[docs/superpowers/specs/2026-04-14-memory-llm-wiki-evolution-design.md §5](../superpowers/specs/2026-04-14-memory-llm-wiki-evolution-design.md).

Reflection records exposure for materialized notes offered to the model, not
just the notes it cites. The assembler preserves the note's owner through both
fallback and reranking; the reflector deduplicates by `(owner, path)` and
writes one batch per owner. Raw memory, summaries and synthetic profile items
remain citable but do not count as note exposure. Public note IDs and citation
paths stay unchanged; owner provenance is in-process only. See
[`src/memory/reflector/recall_signals.rs`](../../src/memory/reflector/recall_signals.rs).

反思曝光记录覆盖提供给模型的实际笔记，不要求模型最终引用。选材降级与重排均保留笔记归属；反思按 `(owner, path)` 去重并逐归属分批写入。原始记忆、摘要与合成画像仍可引用，但不作为笔记曝光。公开笔记 ID 和引用路径不变，归属信息只在进程内传递。

## 17. Correction rail, destination ladder & acknowledgment contract

**Correction rail (显式纠错链).** When the user corrects the model, the
`flag_user_correction` tool writes a `RawMemorySource::Correction` row at
path `aleph://correction/{id}` (severity-tagged, optional
`suggested_rule`) and kicks an **immediate** compress→link drain off the
critical path — the model's own "the user corrected me" judgement replaces
the old keyword `SignalDetector` (R7). The `FeedbackDistill` dream stage
(`src/memory/dreaming/stages/feedback_distill.rs`) later reads corrections
from the owning corpus's raw append feed (runs on **both** the Consolidate
and Synthesize strategies) and asks the LLM to pick `New` / `Strengthen` /
`Supersede` / `Skip` with exact coverage of the presented IDs. High/Critical
signals bypass the batch quorum. The stage saves each bounded plan before
editing notes and advances its sequence cursor only after every decision
has settled. The existing correction list uses the same cursor; `distilled`
means settled, including intentional skips, not necessarily a new note.
This state is independent of CompressionService's `is_processed` flag. The
output is `feedback/` notes, surfaced two ways: normal relevance retrieval,
plus the always-on `FeedbackFloorLoader`
(`src/memory/assembler/feedback_floor.rs`) which unconditionally promotes up
to 6 High/Critical rules into the envelope's `Feedback` slot (pre-populated
like `UserProfile`, never dropped by re-rank). Corrections must NOT be
hand-written as `feedback/` notes — the distillation gate deduplicates and
strengthens them.

**迁移与恢复 / Migration and recovery.** 首次启用时冻结旧时间水位和追加序列边界；边界之后的新纠正按追加序处理，即使同秒或回填旧时间戳也不会被旧水位跳过。边界前已被旧水位标为完成的纠正不自动重放。重启继续同一计划；若预期文件或索引与实际状态冲突，保留待处理批次和游标，不覆盖未知内容。 / Activation freezes the legacy timestamp boundary. New appends use sequence order, but corrections already covered by the legacy mark are not replayed. Conflicting disk or index state blocks the saved batch without discarding it.

See [Dream Daemon §5.7](memory/DREAM_DAEMON.md#57-feedbackdistill) for the required write and verification order.

**Curated hot zone (`remember`).** The `remember` tool is the sole writer
of the per-agent `MEMORY.md` hot zone (see [NOTES.md](memory/NOTES.md)
sibling-concept section): `add` / `replace` / `remove`, plus an atomic
`batch` action — several operations applied all-or-nothing, with the char
budget validated on the **final** state only and duplicate `add`s inside a
batch skipped idempotently.

**Destination ladder (D1).** The single authoritative "where does a new
memory go" ladder lives in the memory-protocol prompt layer
(`src/thinker/layers/memory_protocol.rs`), first matching rung wins:
1. durable preference / identity fact / standing instruction → `remember`
(HOT); 2. user corrected you → `flag_user_correction` (self-discovered
lessons instead go to `note_manage` as `lesson` notes); 3. reusable domain
knowledge → `note_manage` (DURABLE); 4. transient task state → scratchpad,
never a memory tool. Update-over-create is preferred throughout.

**Acknowledgment contract (D4).** Successful writes return a `destination`
receipt (`remember` names the MEMORY.md hot zone; `flag_user_correction`
names the `aleph://correction/{id}` row and the feedback-distillation
rail). The prompts instruct the model to close its reply with ONE short
sentence, in the user's language, saying what was recorded and to which
tier — never quoting the stored content back verbatim, and treating the
tool's success response as terminal (no repeated writes, no re-echo into
another memory tool). This replaces the earlier "silent logging" design.

## 18. Historical comparison: hermes-agent / evolver / EverOS (2026-08-01)

Recorded so the comparison is not redone. Reference trees: `hermes-agent`
(Python, memory outsourced to pluggable providers — Honcho / mem0 / hindsight /
a local "holographic" store), `evolver` (JS, GEP memory graph + recall
verification + conversation distillation), `EverOS` (Python, and the closest
architectural sibling: markdown is the source of truth, SQLite + a vector index
are derived and rebuildable — the same shape as Aleph).

| Capability | hermes-agent | evolver | EverOS | Aleph today | Verdict |
|---|---|---|---|---|---|
| What is worth remembering | prompt-only policy | regex `_PREF_PATTERNS` auto-extract | LLM boundary detection | LLM compound-ingest plan | **Aleph leads.** Never port the regex extractors — R7, and `signal_detector.rs` was deleted for exactly this |
| Frontmatter escaping | n/a (flat text) | n/a (JSONL) | YAML, writer-owned | `yaml_scalar` on every scalar | **Fixed 2026-08-01** — `relations:` bypassed it |
| Degraded (FTS-only) recall fidelity | FTS5 + rerank, always with content | — | BM25 survives without embeddings, rows intact | hydrated via `get_notes_with_content` | **Fixed 2026-08-01** — Aleph returned empty bodies |
| Recall-signal attribution | per-provider store | `run_id` join key | `(app, project, owner)` on every row | per owning namespace | **Fixed 2026-08-01** — EverOS led here |
| Injection budget enforced | `_truncate_to_budget` per block | 800-char hard ceiling | n/a | 70% cap on both paths | **Fixed 2026-08-01** — both refs led here |
| Batch drain / backlog | single FIFO worker, drains fully | queue cap 256, drops oldest | `claim_pending_batch` + orphan sweep, loops | loops until backlog stops shrinking | **Fixed 2026-08-01** |
| Failed-batch retry | retry-once-then-drop | backoff `[5s,15s,60s]` | 2-level budget + `retryable` classification | 6h grace window, both arms | **Fixed 2026-08-01** — Aleph's own `Ok` arm was already right; the `Err` arm had regressed from it |
| Always-on rule floor under budget | — | — | — | pinned `relevance: 1.0`, sorted first | **Aleph-original**, was half-wired; fixed |
| Recall→usefulness feedback | — | `recallVerifier` roundtrip probe | — | `recall_signals` → reinforcement + 5th relevance signal | **Aleph already has the equivalent** |
| Durable sync work queue | — | — | `md_change_state` (status/lsn/claim/orphan sweep) | `raw_memory_index.is_processed` | **Implemented** — pending state is metadata-only and raw bodies remain Markdown source of truth |
| Epoch / env-change invalidation | — | `checkEpochBoundary` | — | wall-clock decay only | **Deliberately not doing** — R10, no consumer |
| Deterministic claim state machine | — | — | — | LLM-driven Strengthen/Supersede | **Deliberately not doing** — R7 |
| Recall credit weighted by channel/outcome | — | `stable_no_error → inert` | — | all channels equal | **Deferred** — genuinely attractive (breaks the circular "retrieved ⇒ proven" loop in `evidence::recall_support`) and R7/R10-legal, but no confirmed defect. Wants its own change with its own evidence |
| Memory index drift doctor check | — | `recallVerifier` | `verify_business_schemas` | none in `src/diagnostics/checks/` | **Deferred** — real gap, R7/R10-clean, but no confirmed defect. If done: do **not** port evolver's content-hash recompute — Aleph notes are user-editable markdown, so hash mismatch is normal; only presence/count drift is meaningful |

## Panel 呈现面与 RPC 形状 / Panel surfaces and RPC contracts

共享 NSH Panel 通过 Gateway RPC 展示 Galaxy 和 Vault（R4）。Core 解析授权范围，跨页排序，并返回详情、溯源和写入使用的精确分区地址。旧 WebChat 的 `Loadable` 和累载方式见功能定位的历史说明。 / The shared NSH Panel renders Galaxy and Vault through Gateway RPCs (R4). Core resolves authorized scope, orders entries across pages, and returns exact partition addresses for detail, provenance, and writes. See the feature locator for the historical WebChat loading implementation. [FEATURE_LOCATOR.md §6.7](FEATURE_LOCATOR.md#67-记忆-vault-面板-memory-vault-panel-)

| RPC | 返回什么 | 谁消费 |
|---|---|---|
| `memory.listFacts` | 笔记页和 `total` 来自同一 SQLite 快照。可选 `facet` 为 `all`（默认）、`facts`、`feedback` 或 `lessons`。授权和类型均先于分页。 / One SQLite snapshot provides the note page and `total`. The optional facet defaults to `all`. Scope and facet are applied before paging. | Vault 笔记层、导出 / Vault notes, export |
| `memory.search` | 分页原始对话和精确 `total`。可选 `query` 对 Markdown 正文做 ASCII 不区分大小写的字面匹配。列表只读该页正文，搜索在同次扫描中计数。 / Paged raw records and exact `total`. `query` is an ASCII case-insensitive literal body match. Browsing reads only bodies on the requested page. Searches match and count in one pass. | Vault 原始记录、CLI / Vault raw records, CLI |
| `graph.search` | 笔记 FTS 命中含 `match_field` 与精确分区。可选 `facet` 同笔记列表，匹配类型后应用命中上限。 / Ranked note hits include `match_field` and the exact partition. The optional note facet applies before the hit cap. | Vault 搜索、Galaxy 导航、Wiki 链接 / Vault search, Galaxy navigation, wiki links |
| `memory.stats` | 返回同一 `scope` 下的笔记、原始记录及图谱计数。Vault 设置 `skip_graph: true`，图谱两项返回 `null`。 / Counts notes, raw records, and graph elements within one `scope`. Vault sends `skip_graph: true` and receives `null` for both graph counts. | Panel 统计卡、CLI `memory stats` / Panel counters, CLI `memory stats` |
| `memory.trace` | 证据链（notes + evidence，含 `pruned`）；`kind: "write_decision"` 时改为写入台账，空 `target` = 不加主题过滤。**wire 上的 `agent_id` 是 base id，分区由服务端经 `resolve_storage_id` 组合**（与 `get_or_load_curated_store` 同一个推导）—— 台账行由 `caller_memory_partition` 写在合成分区，直查 base 会在**每一个**有内容的装机上答「没有记录」，2026-08-21 真机 QA 抓到 | `memory_trace` 工具、Panel 抽屉溯源区（`provenance.rs`）、Panel 热区 ledger（`curated.rs`） |
| `memory.list_corrections` | 用户修正和由 FeedbackDistill 水位线推导的蒸馏状态 / User corrections with distillation status derived from the FeedbackDistill watermark | [Memory Diagnostics](../../interfaces/panel/shell/MemoryDiagnostics.tsx) · [Memory handler](../../src/gateway/handlers/memory/mod.rs) |
| `memory.curated.list` | 热区条目 + 预算用量（chars，不是 bytes） | Panel Curated facet |
| `memory.curated.replace` / `.remove` | 写后的**整份**快照（Panel 因此不需要第二次取数，也就没有「列表与刚写下的文件不一致」的窗口） | Panel Curated facet |

**`memory.curated.*` 的分区解析有且只有一个来源，而且不在 handler 里**：它们把 wire 上的 **base** agent id 原样交给 `MemoryContextProvider::get_or_load_curated_store` —— `remember` 工具调的同一个函数 —— 所以「Panel 读的文件 == 工具写的文件」是按构造成立的。Handler **不得**自行组合 scope：`session_write_id` 非幂等，把一个已组合的 id 再喂进去会得到 `main__u-bob__u-bob`，一个没有写者的幽灵分区。因此调用方自带后缀的 id 被拒（形状与真实空 store 逐字节相同，`limit` 也一样，否则「被拒」与「空的」就能靠一个字段分辨）。突变后必须驱逐冻结的 per-session envelope（`invalidate_curated_for_agent`，键是**已解析**的 id —— 从 store 对象读回来，不要再算一次），否则改过的条目会以旧措辞继续注入每一个已开的会话。

`memory.clear` / `memory.clearFacts` 曾在这张表下方作为「无条件报错的墓碑」被记录；两者已于 2026-08-21 CUT（唯一调用者 `al memory clear` 从未成功过一次，现由 CLI 本地解释并返回非零）。

`graph.neighbors` is intentionally absent from this table — it was cut on 2026-07-26 (zero callers repo-wide; see FEATURE_LOCATOR.md §6.3/附录 A #7). `NoteStore::get_neighbors` remains as a Rust-level API for `note_graph_query`.
