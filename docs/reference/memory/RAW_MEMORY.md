# Raw Memory (L0)

> L0 会话与附件数据供压缩和上下文恢复使用。Markdown 持有正文，`metadata.db` 持有文件映射和持久工作状态。 / L0 conversation and attachment data supports compression and session-context restore. Markdown owns the body, and `metadata.db` owns the file mapping and durable work state.

## 1. Role

Raw memory is the L0 **ephemeral** layer of Aleph's memory stack. Conversation turns, session-compaction summaries, tool output, attachment text, corrections, and related capture events are written through `RawMemoryStore`. The production implementation is `MarkdownSessionStore`: each record's body is a readable Markdown file under `raw/memories/<sha256(agent_id)>/`, while `metadata.db` stores `raw_memory_index` fields such as ID, owner, session, source, path, processing state, and timestamp.

`metadata.db` also owns the `agents`, `workspaces`, and `sessions` identity tables, the correction sequence and activation fences, and the Raw processing flag. The compression pipeline reads through `RawMemoryStore` and marks the metadata row processed after the note write succeeds. Back up `metadata.db` with `raw/` to retain the full production state. / 备份时一起保留 `metadata.db` 与 `raw/`。Markdown 文件缺少压缩状态、纠正序号与激活边界，恢复时依赖数据库。

Raw records remain queryable by literal path prefix, source, session, ID, and owner for session-context tools. Owner and visibility checks are applied before reads, dashboard results, and deletion.

## 2. When to Use Raw Memory vs Notes

| Data kind                              | Storage        | Why |
|----------------------------------------|----------------|-----|
| Conversation turn transcripts          | Markdown raw memory + `metadata.db` index | High volume, ephemeral, consumed by `TranscriptIndexer` and compression. |
| Session d0/d1/d2 hierarchical summaries | Markdown raw memory + `metadata.db` index | Session-scoped; read back by `SessionSummarySource`. |
| Attachment extracted text              | Markdown raw memory + `metadata.db` index | Travels with its originating turn and remains file-backed. |
| Tool outputs that should feed compression | Markdown raw memory + `metadata.db` index | `RawMemorySource::ToolOutput`; optional input to note extraction. |
| User preferences, stable decisions     | Notes (L1)     | Long-lived; belong in versioned, human-readable Markdown. |
| Synthesized insights / distilled facts | Notes (L1)     | Output of `CompressionService`; survives raw capture processing. |

The rule of thumb: capture data that must remain auditable or feed compression in Markdown raw memory; store durable, human-facing knowledge as Notes.

## 3. Markdown Layout and Metadata Index

A Raw record has typed YAML front matter and a verbatim body. The shared parser recognizes whole-line `---` delimiters, LF, CRLF, and an initial UTF-8 BOM. The file path uses the SHA-256 agent key and a generated UUID. Deletion uses a recovery tombstone under `raw/recovery/` to reconcile interrupted file and SQLite operations at startup. / Raw 和 Note 共用 Markdown 文件边界解析。Raw 的目录与文件名由存储层生成，删除中断通过恢复记录协调。 [Markdown framing](../../../src/memory/markdown_frontmatter.rs)

The SQLite side contains metadata only:

```sql
CREATE TABLE IF NOT EXISTS raw_memory_index (
    id              TEXT PRIMARY KEY,
    file_id         TEXT NOT NULL UNIQUE,
    agent_id        TEXT NOT NULL,
    session_id      TEXT,
    path            TEXT,
    source          TEXT NOT NULL,
    is_processed    INTEGER NOT NULL CHECK (is_processed IN (0, 1)),
    created_at      INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_raw_memory_agent_path
    ON raw_memory_index(agent_id, path) WHERE path IS NOT NULL;
```

Every lookup and search reads the Markdown body through the index. `is_processed` is durable work state, and pending rows are ordered by `created_at`. The partial unique path index preserves per-agent path identity while allowing different agents to use the same path. Path-scoped body search skips unreadable documents and diagnoses them so a damaged candidate does not hide other matches. Queue and direct reads report the failure. / 路径正文搜索可越过损坏候选。工作队列和直接读取仍报告损坏。

### 3.1 导入旧 SQLite Raw / Import legacy SQLite Raw

停服后使用旧库的一致备份作为源，并备份目标 home 的 `metadata.db` 与 `raw/`。 / Stop Aleph, use a consistent copy of the legacy SQLite source, and back up the destination `metadata.db` and `raw/`.

```bash
aleph-migrate import-raw --db /path/to/legacy-memory.db --aleph-home /path/to/aleph-home
```

The command reads `raw_memories` from a read-only snapshot in `created_at, rowid` order. Each row lands in the production Markdown store with its original ID, scope, fields and processing state. For correction paths, the old `feedback_distill` watermark determines whether Dream already distilled the row, separately from the compression flag. The importer stops at the first invalid or conflicting row. The committed prefix survives. Retry with the same source snapshot after resolving the conflict. Equivalent rows are skipped with their current work state intact. A different historical correction marker is a conflict, including an existing live row with the same ID. / 导入逐条提交，首个冲突即停止。修复后用同一源快照重跑，已提交的等价条目保持现有状态。若同 ID 条目的历史纠正标记不同，导入将报告冲突。 [Importer](../../../src/bin/aleph-migrate/import_raw.rs) · [Store transaction](../../../src/memory/store/markdown/raw_memory.rs)

The session workflow (`export`, `transform`, `index`, `verify`) uses the standalone `migration-session-index.db` artifact. It holds the session migration index and can be published only at a new path. The service reads Raw from the production `MarkdownSessionStore`. / 会话迁移索引采用单独产物，逐条 Raw 导入直接复用生产存储。 [Migration CLI](../../../src/bin/aleph-migrate/main.rs)

## 4. `RawMemory` + `RawMemorySource`

From `src/memory/store/raw_memory.rs`:

```rust
/// Source of raw memory data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawMemorySource {
    // Legacy — keep for backward compatibility.
    SessionCompressed,
    Transcript,
    ToolOutput,
    Attachment,

    // Spec 1 — Memory Capture Hooks.
    PreCompress,
    Delegation { child_agent_id: String },
    SessionEnd { reason: SessionEndReason },

    // Phase 3 self-evolution — user-correction signal.
    Correction { severity: String, suggested_rule: Option<String> },

    // Spec 3 (Dream signals) — one row per tool invocation. `content` carries
    // a short human-readable summary; structured stats live in `source_detail`.
    ToolInvocation { tool_name: String, success: bool, duration_ms: u64 },

    // Batch 2 (session-end reflection) — a first-person "lessons learned"
    // distillation produced once a substantive session ends. Already condensed;
    // ingestable (compound ingestor turns it into feedback/lessons notes).
    Reflection,
}

/// Sub-reason for `RawMemorySource::SessionEnd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    /// Gateway close or idle timeout.
    Disconnect,
    /// LLM called the `session_complete` tool.
    TaskDone,
}

/// A raw memory record — ephemeral data consumed by CompressionService.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawMemory {
    pub id: String,
    pub content: String,
    pub source: RawMemorySource,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub path: Option<String>,
    pub attachment_text: Option<String>,
    pub is_processed: bool,
    pub created_at: i64,
}
```

The basic constructor defaults `agent_id` to `default`, generates a UUID and stamps `created_at`. The builder methods are `with_agent`, `with_session` and `with_path`.

> **Removed 2026-08-06:** the `layer` column / field and its `with_layer` builder. It had zero producers and zero consumers — every row ever written carried `NULL` — while nine SELECT/INSERT statements still named it. Summary depth was always encoded in `path` (`d0`/`d1`/`d2`); "reserved for later" outlived the later. The column is nullable with no default, so dropping it from the DDL and the statements leaves existing databases readable (the stale column is simply never touched again) — the migration this was deferred over did not exist.

**Legacy persistence.** The old SQLite `raw_memories` table encoded `RawMemorySource` using `to_persisted()` → `(&'static str, Option<String>)`. The current SQLite index uses the token for filtering, while the full typed source, including its detail, lives in the Markdown front matter. / 下表是旧 SQLite 源的 token 与详情编码。

| Variant | Token | Detail JSON |
|---|---|---|
| `SessionCompressed` | `"session_compressed"` | `None` |
| `Transcript` | `"transcript"` | `None` |
| `ToolOutput` | `"tool_output"` | `None` |
| `Attachment` | `"attachment"` | `None` |
| `PreCompress` | `"pre_compress"` | `None` |
| `Delegation { child_agent_id }` | `"delegation"` | `{ "child_agent_id": "..." }` |
| `SessionEnd { reason }` | `"session_end"` | `{ "reason": "disconnect" \| "task_done" }` |
| `Correction { severity, suggested_rule }` | `"correction"` | `{ "severity": "...", "suggested_rule": "..." }` |
| `ToolInvocation { tool_name, success, duration_ms }` | `"tool_invocation"` | `{ "tool_name": "...", "success": true, "duration_ms": 42 }` |
| `Reflection` | `"reflection"` | `None` |

The importer accepts the known tokens and reconstructs each source with the historical `from_persisted(token, detail)` rules. Unknown tokens are reported as row errors. / 导入沿用已知类型的历史解码语义，遇到未知 token 时报告相应记录。

## 5. `RawMemoryStore` Trait

Trait defined in `src/memory/store/raw_memory.rs`; the production implementation is `MarkdownSessionStore` in `src/memory/store/markdown/raw_memory.rs`.

| Method | Purpose |
|---|---|
| `async fn insert_raw_memory(&self, raw: &RawMemory) -> Result<(), AlephError>` | Persist a single record. Used by every writer in §6. |
| `async fn insert_raw_memory_or_ignore(&self, raw: &RawMemory) -> Result<(), AlephError>` | Like `insert_raw_memory`, but silently discards duplicate identity conflicts (first writer wins). The Markdown implementation keeps the body file-backed and indexes metadata only. |
| `async fn get_unprocessed_raw_memories(&self, agent_id: &str, limit: usize) -> Result<Vec<RawMemory>, AlephError>` | Batch-fetch pending Markdown-backed records, ordered by `created_at ASC`, using the `raw_memory_index` pending index. |
| `async fn mark_raw_as_processed(&self, ids: &[String]) -> Result<usize, AlephError>` | Flip rows to `is_processed = 1` after `CompressionService` consumes them. Returns affected row count. |
| `async fn count_unprocessed(&self, agent_id: &str) -> Result<usize, AlephError>` | Backpressure / scheduling signal for compression triggers. |
| `async fn unprocessed_agent_ids(&self) -> Result<Vec<String>, AlephError>` | Distinct `agent_id` values with pending work. Used by `CompressionService` to fan out across agents. |
| `async fn get_raw_by_path_prefix(&self, path_prefix: &str, agent_id: &str, limit: usize) -> Result<Vec<RawMemory>, AlephError>` | Path-scoped lookup used by session-context tooling (e.g. `aleph://session/{id}/`). |
| `async fn get_raw_by_path_prefix_since(&self, path_prefix: &str, agent_id: &str, since_created_at: i64, limit: usize) -> Result<Vec<RawMemory>, AlephError>` | Like `get_raw_by_path_prefix`, but only returns rows with `created_at > since`. Used by watermark-based consumers. |
| `async fn find_by_path(&self, path: &str, agent_id: &str) -> Result<Option<RawMemory>, AlephError>` | Exact-match lookup by `(agent_id, path)` through the metadata index, followed by Markdown body loading. |
| `async fn get_raw_by_source(&self, source: RawMemorySource, agent_id: &str, limit: usize) -> Result<Vec<RawMemory>, AlephError>` | Filter by source type. Used for cross-session retrieval of specific source kinds. |
| `raw_dashboard_page` | `memory.search` 透过一次 SQLite 事务返回授权范围内的原始记录页和总数。浏览只读取该页的 Markdown，正文搜索单次遍历并统计字面匹配。 / `memory.search` reads a scoped page and count in one SQLite transaction. Browsing loads Markdown for the page only. Text search counts literal matches in a single pass. |
| `raw_dashboard_count` | `memory.stats` 复用同一计数入口，无搜索时只查索引。 / `memory.stats` reuses the count path and reads only the index when there is no search term. |

## 6. Writers

### 6.1 SessionCompactor

`src/memory/session_compactor/mod.rs` owns the hierarchical session summary pipeline. On every post-turn tick it semantic-chunks compressible messages, generates a d0 (leaf) summary per chunk, then condenses d0→d1 when count ≥ `d1_min_fanout` (default 4) and d1→d2 when count ≥ `d2_min_fanout` (default 3). Each summary is written with `RawMemorySource::SessionCompressed` at path `aleph://session/{session_id}/d{depth}/{seq}`. In addition, `store_raw_chunk` writes the verbatim pre-compression conversation chunk at `aleph://session/{session_id}/raw/{seq}` (also `SessionCompressed`) so `recall_context` can recover the originals after the context window has been replaced.

Relevant config fields on `SessionCompactorConfig`: `d1_min_fanout = 4`, `d2_min_fanout = 3`, plus `max_summary_depth` (gates the d1→d2 step).

### 6.2 TranscriptIndexer

`src/memory/transcript_indexer/indexer.rs` handles near-realtime per-turn indexing (plain rows, no embeddings — recall over them is the substring transcripts leg of `memory_search`). `index_turn_text(session_key, seq, user_input, ai_output, namespace, agent)` combines the `[user]` / `[assistant]` pair, chunks it through `chunk_text` when estimated tokens (chars ÷ 4) exceed `max_tokens_per_chunk`, and inserts one `RawMemory` per chunk at path `aleph://transcript/{session_key}/{seq}` (or `…_chunk{i}` for multi-chunk turns; the prefix constant is `transcript_indexer::TRANSCRIPT_PATH_PREFIX`). `source = "transcript"`.

The chunker reads `max_tokens_per_chunk`, `overlap_tokens`, and `enable_chunking` from `src/memory/transcript_indexer/config.rs`, defaulting to 400, 80, and true. This indexer does not use an embedding-based semantic chunker.

### 6.3 Gateway Media Pipeline (attachment_text)

The optional `RawMemory::attachment_text` field carries extracted text alongside its originating turn. When supplied, note ingestion includes an attachment excerpt in its input; see `src/memory/notes/ingest/ingestor/helpers.rs`. Do not infer from that consumer that ordinary Gateway message ingestion always populates the field.

### 6.4 Capture Hooks (Spec 1)

Capture hooks write Markdown-backed raw records through `RawMemoryStore`. Each record has a dedicated `RawMemorySource` variant; `CompressionService::compress_to_notes` groups the drained batch per source and hands each group to `CompoundIngestor::ingest_batch`, which derives the group's specialised system prompt via `memory::compression::source_prompts::prompt_for`.

- **`PreCompress`** — emitted by `SessionCompactor` before a session chunk is dropped to summary. The pre-drop raw text is written to Markdown raw storage so the RESCUE prompt can extract durable knowledge before the chunk is gone. Producer: `src/memory/session_compactor/mod.rs` (production path) and `src/memory/session_compactor/post_turn_compress.rs` (event-driven variant; the former src/components/session_compactor/compactor.rs was cut with the whole src/components/ module on 2026-08-01). Writer injected via `SessionCompactor::with_raw_memory_writer(..)`.
- **`Delegation { child_agent_id }`** — emitted by `A2ASubAgent::execute` (`src/a2a/sub_agent.rs`) on the success branch just before `Ok(SubAgentResult)`. Content carries delegation prompt + sub-agent summary; the LESSON prompt distills durable parent-agent lessons (tool patterns, gotchas, failure modes). Parent `agent_id` lifted from `request.execution_context.metadata["parent_agent_id"]` (falls back to `"default"`).
- **`SessionEnd { reason }`** — two flavours:
  - `reason = Disconnect`: emitted by `SessionManager::close_session` (`src/gateway/session_manager/ops/emit.rs`) with the conversation tail (up to 64 most-recent messages). The row passes the memory-extension `on_capture` filters (registry resolved from the startup-registered `SESSION_END_MCP` cell; no registry → direct insert). DIGEST prompt distills user preferences, project progress, unfinished items.
  - `reason = TaskDone`: emitted by the new `session_complete` builtin tool (`src/builtin_tools/session_complete.rs`) when the LLM marks a self-contained task complete. RETRO prompt captures transferable lessons — the R8 LLM-sovereignty path for task-boundary detection.

All producers are synchronous-write / async-extract: each writes exactly one Markdown-backed raw record and returns; extraction runs later in `CompressionService` per its normal schedule. Emission is fire-and-forget (`tokio::spawn`) so hook overhead is kept out of the hot path.

See: [docs/superpowers/specs/2026-04-13-memory-evolution-spec1-capture-hooks-design.md](../../superpowers/specs/2026-04-13-memory-evolution-spec1-capture-hooks-design.md)

## 7. Readers

### 7.1 CompressionService

`src/memory/compression/service.rs` drives the L0→L1 distillation. Per workspace tick it calls `get_unprocessed_raw_memories(workspace_id, batch_size)` from the Markdown-backed store, then partitions the batch: `RawMemorySource::ToolInvocation` rows are per-call **telemetry** (consumed by the insights aggregator and dream signal metrics by source, independent of `is_processed`), not knowledge — they never enter the note-extraction LLM batch and are marked processed immediately so the unprocessed queue stays bounded. `Transcript` rows **are** ingested alongside SessionEnd / PreCompress / Delegation / Reflection (the historical filter that excluded them assumed a separate per-turn pipeline that never landed; excluding them starved L1 — Spec 1 G3-B). `Correction` rows are primarily consumed by the `FeedbackDistill` dream stage via the `aleph://correction/` path prefix, isolated from the `is_processed` flag this pipeline owns.

The remaining ingestable rows are grouped by prompt-affecting source identity (a mixed drain MUST be split — the ingestor derives its per-source prompt from `raws[0].source`, so ungrouped Reflection/SessionEnd/Delegation rows would silently degrade to whichever source was fetched first). Each group goes through `CompoundIngestor::ingest_batch`, which writes/updates markdown notes under `<memory_dir>/<workspace>/<category>/<file>.md`; rows are marked processed per group right after that group's ingest settles (a failed group stays unprocessed and retries; an empty plan defers rows still within a 6-hour grace window). The latest `created_at` of the drained batch is persisted by `set_last_compression_timestamp`.

#### Partitions a flush is responsible for

`RawMemoryStore` is keyed by `agent_id`, and **one session writes into more than one partition**: turn-level records go through `project_scope::session_write_id` while the SessionEnd digest is filed under the bare agent id. The hourly background tick iterates `unprocessed_agent_ids()` and so covers all of them; the real-time flush (`memory::flush::flush_agent_memory`, Pillar 2) drained only the id it was handed.

`flush_partitions` now resolves the base id **plus every composed sibling** (`{base}__…`) that currently holds unprocessed rows, and drains each. Without it, with project or personal scoping enabled, "real-time flush" was real time for the digest and up to an hour for everything the session actually said — while `FlushRegistry::await_ready`, keyed on the base id, told the next session the consolidation it was waiting for had finished.

Matched on the `{base}__` prefix, never a bare `starts_with(base)`: `main` and `mainframe` are unrelated corpora, not parent and child. A failure to enumerate degrades to the base partition alone rather than skipping the flush.

### 7.2 recall_context

`src/builtin_tools/recall_context.rs` is the LLM-facing tool that lets the model recover pre-compression conversation details. `RecallContextTool::call_impl` builds the path prefix `aleph://session/{session_id}/raw/` and calls `get_raw_by_path_prefix(prefix, "default", args.max_results)`. Each returned `RawMemory` becomes a `RecalledFragment { content, relevance_score: 1.0, source_path: r.path }`. The `aleph://session/{id}/raw/{seq}` convention is produced by `SessionCompactor::store_raw_chunk` (see §6.1); this is the only path scheme `recall_context` reads.

### 7.3 session_summary_source

`src/memory/session_compactor/summary_source.rs` implements zero-cost context compaction. When the agent harness needs to shrink its window, `SessionSummarySource::try_reuse` scans `aleph://session/{session_id}/` (any depth), sorts highest-depth-first (`d2` > `d1` > `d0`, then newest within a depth), and assembles summaries into a single synthetic `[Context Summary (from session memory)]` user message within a token budget of `tokens_before / 2`. No LLM call is required — the d-summaries produced by `SessionCompactor` are reused in place.

## 8. Lifecycle

Rows move through four phases:

```
+--------+     +-----------+     +----------+     +----------------------+
| insert | --> | queryable | --> | consumed | --> | retained-but-inert   |
+--------+     +-----------+     +----------+     +----------------------+
                is_processed=0                      is_processed=1
                (visible to                         (invisible to
                 CompressionService                  CompressionService;
                 and path readers)                   still visible to
                                                     path-prefix readers)
```

1. **Insert** — writers in §6 call `insert_raw_memory`.
2. **Queryable** — `CompressionService` batches the record via `get_unprocessed_raw_memories`; path-prefix readers (`recall_context`, `SessionSummarySource`, `SessionCompactor::count_valid_facts_at_depth`) load it from Markdown regardless of `is_processed`.
3. **Consumed** — on successful Note write, `mark_raw_as_processed(ids)` flips the metadata index state to `is_processed = 1`. The record drops out of the pending index but stays readable by path.
4. **Retained-but-inert** — the Markdown body and metadata index row persist until an owner-authorized deletion. There is no automatic time-based eviction in the current codebase; explicit deletion goes through `RawMemoryStore::remove_raw` so the body, index row, and recovery tombstone stay consistent.

The metadata pending index (`WHERE is_processed = 0`) keeps compression work queries bounded. Path-prefix queries are filtered by owner and literal path semantics, then load the current Markdown body.

Operational implication: owner-authorized raw deletion is exposed through the raw store API. The server does not issue ad-hoc SQL deletes against a content table.

## 9. Retention Invariant (Provenance Chain Protection)

**Any future time-based or size-based garbage-collection sweep of Markdown raw memory must exclude records referenced by the provenance chain.** Concretely: before deleting a row, verify that `notes_citing(agent_id, raw_id, 1)` returns no projected match in the same partition and that the projection is current. An empty bounded lookup alone does not prove that manually edited Markdown has been reindexed. / 删除前用同分区、有界反查检查引用，并确认投影已追上 Markdown。 If a row is still referenced, it must be retained even if it falls outside the retention window.

Today (as of 2026-06-27) no time-based sweep exists; this invariant documents the pin to honor when one is added.

⚠️ **This invariant was stated against a query that did not yet answer it.** From 2026-06-27 to 2026-08-23 `notes_citing` read `notes_sources` alone — note-level citation — so a raw quoted by a single fact (`<!-- src: <raw-id> -->`) whose id never reached that note's `source_notes` list read back as *not cited*. A GC honouring the invariant as written would have deleted exactly the rows the fact-level markers point at, and the evidence chain would have degraded them to `pruned: true` with nothing to say why. The query is now the `UNION` of both tables, backed by `idx_prov_agent_source`, and the sentence above is true of it. The lesson generalises past this pin: **an invariant expressed in terms of a helper is only as strong as what that helper actually reads**, and neither half has a test that fails when they diverge — the helper's own tests passed the whole time. The provenance chain — linking notes back to their raw-memory sources across three levels (L3 user-profile sessions → L2 synthesized notes → L1 distilled-note facts → L0 raw rows) — creates a bidirectional dependency: just as CompressionService produces notes from raws, the evidence chain allows drill-down queries to recover the source raw memories that fed a given fact or profile section. Deleting a raw while notes still point to it breaks the chain and orphans evidence.

See [MEMORY_SYSTEM.md §12](../MEMORY_SYSTEM.md) for the full provenance chain documentation.

## See Also

- [Notes (L1)](NOTES.md) — where processed raw rows land after distillation.
- [Retrieval](RETRIEVAL.md) §12.4 — `recall_context` tool wiring and session-scoped lookup semantics.
