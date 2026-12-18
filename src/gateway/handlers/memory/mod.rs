//! Memory RPC Handlers
//!
//! Handlers for memory management: search, delete, clear, stats, compression.

use serde::{Deserialize, Serialize};
use serde_json::json;

pub mod runtime;

use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use super::parse_params;
use crate::memory::store::raw_memory::RawMemoryStore;
use crate::memory::store::MemoryBackend;
use crate::sync_primitives::Arc;

/// Memory entry for JSON serialization.
///
/// One raw conversation record, one body. It used to advertise `user_input` /
/// `ai_output` "so the panel can style the two halves independently" — but
/// `RawMemory` stores a single `content` field, so `ai_output` went out as
/// `""` on every row this handler ever returned, and `window_title` likewise.
/// The Panel's two-weight Q/A card was styling a distinction the store cannot
/// make; both fields are gone rather than kept as permanently-empty strings a
/// future reader would try to fill.
#[derive(Debug, Clone, Serialize)]
pub struct MemoryEntry {
    pub id: String,
    pub agent_id: String,
    /// The recorded turn text.
    pub content: String,
    /// Session the row was recorded in, when known. Already selected by the
    /// dashboard query — previously dropped on the floor here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub timestamp: i64,
}

// ============================================================================
// Search
// ============================================================================

/// Parameters for memory.search
#[derive(Debug, Deserialize)]
pub struct SearchParams {
    /// Search query text (optional - returns recent if empty)
    #[serde(default)]
    pub query: Option<String>,
    /// Filter by agent ID (workspace isolation)
    #[serde(default)]
    pub agent_id: Option<String>,
    /// Maximum results (default: 20)
    #[serde(default = "default_limit")]
    pub limit: u32,
    /// Number of rows to skip for pagination (browse mode only, default: 0)
    #[serde(default)]
    pub offset: u32,
}

const fn default_limit() -> u32 {
    20
}

impl Default for SearchParams {
    fn default() -> Self {
        Self {
            query: None,
            agent_id: None,
            limit: default_limit(),
            offset: 0,
        }
    }
}

/// Search raw memory (Layer 1 conversation records).
///
/// Return one page of raw conversation records and its exact filtered total.
/// An empty query browses; a nonempty query matches the raw record body.
/// `RawMemoryStore::raw_dashboard_page` reads both values from one snapshot.
/// Note full-text search is handled by `graph.search`.
pub async fn handle_search(
    request: JsonRpcRequest,
    raw_store: Arc<dyn RawMemoryStore>,
) -> JsonRpcResponse {
    let params: SearchParams = request
        .params
        .as_ref()
        .and_then(|p| serde_json::from_value(p.clone()).ok())
        .unwrap_or_default();

    // Scope to an agent namespace even when agent_id is omitted: passing None
    // drops the SQL `WHERE agent_id` clause and returns every agent's raw
    // memories, violating workspace isolation.
    let agent_id = params
        .agent_id
        .as_deref()
        .unwrap_or(crate::routing::DEFAULT_AGENT_ID);

    // P1 partition isolation (spec §11-1c): a caller-supplied partition
    // suffix (`main__u-bob`) the caller does not own is invisible — same
    // empty-result shape as an unknown agent_id, no existence oracle. The
    // default (no suffix) always passes this check, so the common path is
    // unaffected.
    if !crate::gateway::visibility::partition_visible(agent_id) {
        return JsonRpcResponse::success(request.id, json!({ "memories": [], "total": 0 }));
    }

    let query = params
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty());

    // Every raw writer composes the session's scope, so reading the base id
    // verbatim read a partition nothing writes to. Resolved AFTER the
    // visibility gate above, which judges the id the caller actually sent.
    // See `memory_scope`'s module doc.
    let partitions = super::memory_scope::read_partitions(agent_id);

    let page = match raw_store
        .raw_dashboard_page(
            Some(&partitions),
            query,
            params.limit as usize,
            params.offset as usize,
        )
        .await
    {
        Ok(page) => page,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Search raw memories failed: {e}"),
            )
        }
    };

    let entries: Vec<MemoryEntry> = page
        .memories
        .into_iter()
        .map(|m| MemoryEntry {
            id: m.id,
            agent_id: m.agent_id,
            content: m.content,
            session_id: m.session_id,
            timestamp: m.created_at,
        })
        .collect();
    JsonRpcResponse::success(
        request.id,
        json!({ "memories": entries, "total": page.total }),
    )
}

// ============================================================================
// Delete
// ============================================================================

/// Parameters for memory.delete
#[derive(Debug, Deserialize)]
pub struct DeleteParams {
    /// Memory ID to delete
    pub id: String,
}

/// Delete a single raw memory entry (Layer 1 conversation record).
///
/// Raw bodies live in Markdown files; the raw store deletes the file and
/// updates its derived metadata index. After queue cleanup the same owner
/// check permits forgetting retained provenance alone. (Layer-2
/// knowledge notes are a separate model curated via the `note_manage` tool and
/// are not affected by this handler.)
///
/// P1 partition isolation (spec §11-1c): this endpoint addresses a row by
/// bare `id` with no `agent_id` — unlike `memory.search`/`memory.listFacts`,
/// there is no caller-supplied partition to default or check directly. The
/// row's OWNING partition is resolved first (`raw_owner`) and run
/// through `visibility::partition_visible` BEFORE the delete executes: an id
/// that doesn't exist and an id whose partition is invisible to the caller
/// get the exact same response (no oracle), and a denied delete never
/// touches the row.
pub async fn handle_delete(
    request: JsonRpcRequest,
    raw_store: Arc<dyn RawMemoryStore>,
) -> JsonRpcResponse {
    let params: DeleteParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let not_found = || {
        JsonRpcResponse::error(
            request.id.clone(),
            INTERNAL_ERROR,
            format!("No raw memory found with id '{}'", params.id),
        )
    };
    let owner = match raw_store.raw_owner(&params.id).await {
        Ok(Some(owner)) if crate::gateway::visibility::partition_visible(&owner) => owner,
        Ok(_) => return not_found(),
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Delete raw memory failed: {e}"),
            )
        }
    };

    match raw_store.remove_raw(&params.id, &owner).await {
        Ok(true) => JsonRpcResponse::success(request.id, json!({ "ok": true })),
        Ok(false) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("No raw memory found with id '{}'", params.id),
        ),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Delete raw memory failed: {e}"),
        ),
    }
}

// ============================================================================
// List Facts
// ============================================================================

/// Parameters for `memory.listFacts`.
#[derive(Debug, Default, Deserialize)]
pub struct ListFactsParams {
    /// Filter by agent ID (workspace isolation)
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    facet: crate::memory::notes::store::NoteFacet,
    /// Maximum results (default: 50)
    #[serde(default = "default_facts_limit")]
    pub limit: usize,
    /// Number of rows to skip for pagination (default: 0)
    #[serde(default)]
    pub offset: usize,
}

const fn default_facts_limit() -> usize {
    50
}

/// Fact entry for JSON serialization.
///
/// `tags` / `link_count` / `updated_at` are already carried by every
/// `NoteIndexEntry` the underlying query returns — this handler used to drop
/// them, leaving the panel with nothing per row but a filename.
#[derive(Debug, Clone, Serialize)]
pub struct FactEntry {
    pub id: String,
    pub agent_id: String,
    pub content: String,
    #[serde(rename = "fact_type")]
    pub note_type: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub category: String,
    pub path: String,
    pub tags: Vec<String>,
    pub link_count: usize,
}

/// List note memories (compiled knowledge notes from `notes_index`).
pub async fn handle_list_facts(request: JsonRpcRequest, db: MemoryBackend) -> JsonRpcResponse {
    let params: ListFactsParams = if request.params.as_ref().is_some_and(|p| !p.is_null()) {
        match parse_params(&request) {
            Ok(params) => params,
            Err(response) => return response,
        }
    } else {
        ListFactsParams::default()
    };

    let agent_id = params
        .agent_id
        .as_deref()
        .unwrap_or(crate::routing::DEFAULT_AGENT_ID);

    // P1 partition isolation: same "invisible partition reads as an unknown
    // agent" contract as `memory.search` above.
    if !crate::gateway::visibility::partition_visible(agent_id) {
        return JsonRpcResponse::success(request.id, json!({ "facts": [], "total": 0 }));
    }

    // The partitions this session's writers actually wrote to. Resolved AFTER
    // the visibility gate, which judges the base id the caller sent. See
    // `memory_scope`'s module doc for why the reader used to miss every note
    // on a stock install.
    let partitions = super::memory_scope::read_partitions(agent_id);
    list_notes(
        request.id,
        db,
        &partitions,
        params.offset,
        params.limit,
        params.facet,
    )
    .await
}

#[derive(Deserialize)]
struct ProjectMemoryParams {
    project_id: String,
    #[serde(default)]
    default_agent_id: String,
}

pub async fn handle_project_memory(request: JsonRpcRequest, db: MemoryBackend) -> JsonRpcResponse {
    use crate::memory::project_scope::{is_composed_id, scoped_agent_id};
    use crate::routing::SessionKey;

    let params: ProjectMemoryParams = match parse_params(&request) {
        Ok(params) => params,
        Err(response) => return response,
    };
    let store = crate::projects::ProjectStore::shared();
    let project =
        match super::projects::gate_project(&store, request.id.clone(), &params.project_id) {
            Ok(project) => project,
            Err(response) => return response,
        };
    let key = match project.current_session_key.as_deref() {
        Some(claimed) => match SessionKey::parse(claimed) {
            Some(key) => key,
            None => return crate::gateway::visibility::not_found_response(request.id),
        },
        None => SessionKey::project_room(params.default_agent_id, &project.id),
    };
    let agent = key.agent_id();
    let partition = scoped_agent_id(agent, &project.id);
    if is_composed_id(agent) || !crate::gateway::visibility::partition_visible(&partition) {
        return crate::gateway::visibility::not_found_response(request.id);
    }
    use crate::memory::notes::store::NoteFacet;
    list_notes(request.id, db, &[partition], 0, 100, NoteFacet::All).await
}

async fn list_notes(
    id: Option<serde_json::Value>,
    db: MemoryBackend,
    partitions: &[String],
    offset: usize,
    limit: usize,
    facet: crate::memory::notes::store::NoteFacet,
) -> JsonRpcResponse {
    match db.list_note_page(partitions, facet, limit, offset).await {
        Ok(page) => {
            let entries: Vec<FactEntry> = page
                .entries
                .into_iter()
                .map(|n| FactEntry {
                    id: n.path.clone(),
                    agent_id: n.agent_id,
                    content: n.filename.clone(),
                    note_type: n.category.clone(),
                    created_at: n.created_at,
                    updated_at: n.updated_at,
                    category: n.category,
                    path: n.path,
                    tags: n.tags,
                    link_count: n.link_count,
                })
                .collect();

            JsonRpcResponse::success(id, json!({ "facts": entries, "total": page.total }))
        }
        Err(e) => JsonRpcResponse::error(id, INTERNAL_ERROR, format!("List notes failed: {e}")),
    }
}

// ============================================================================
// Stats
// ============================================================================

/// Parameters for `memory.stats`.
#[derive(Debug, Default, Deserialize)]
pub struct StatsParams {
    /// Scope every count to one agent/partition. Omitted meaning depends on
    /// the caller (P1, spec §11-1c): an **unrestricted** caller (internal,
    /// cron, or an operator with no `CALLER_USER` scope) gets the whole
    /// store; a **member** gets the org partition
    /// ([`crate::routing::DEFAULT_AGENT_ID`]) instead — the whole-store
    /// rollup is never handed to a scoped caller just because they left this
    /// field off.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// Skip the graph window when only note and raw-record counts are needed.
    #[serde(default)]
    pub skip_graph: bool,
}

/// Get memory statistics.
///
/// **Every count in one response shares one scope.** Mixing a cross-agent note
/// count with an agent-scoped list is what made the console's stat cards
/// contradict the rows beneath them, and what fed the raw pager a total that
/// did not describe the list it was paging.
///
/// The note graph is inherently per-agent, so an unscoped request returns
/// `null` for the graph counts rather than passing the default agent's graph
/// off as everyone's. A failed graph fetch for a *scoped* request also
/// returns `null`, not `0` — a failure to count is not "counted zero", and
/// padding it with a plausible-looking `0` would tell the panel something
/// false with total confidence.
///
/// P1 partition isolation (spec §11-1c): an explicit `agent_id` the caller
/// does not own reads as a real-but-empty agent (zero counts, not an error —
/// the same shape a genuinely unused agent id produces, so there is no
/// existence oracle). Omitting `agent_id` scopes a member to the org
/// partition rather than falling through to the whole-store rollup — see
/// [`StatsParams::agent_id`].
pub async fn handle_stats(
    request: JsonRpcRequest,
    raw_store: Arc<dyn RawMemoryStore>,
    db: MemoryBackend,
) -> JsonRpcResponse {
    use crate::memory::notes::store::NoteStore;

    let params: StatsParams = request
        .params
        .as_ref()
        .and_then(|p| serde_json::from_value(p.clone()).ok())
        .unwrap_or_default();

    let agent: Option<String> = match params.agent_id {
        Some(requested) => {
            if !crate::gateway::visibility::partition_visible(&requested) {
                // Invisible partition: report the same "real, empty agent"
                // shape a never-used agent_id would produce, without ever
                // touching the store under the caller's chosen name.
                return JsonRpcResponse::success(
                    request.id,
                    json!({
                        "totalMemories": 0,
                        "totalFacts": 0,
                        "totalGraphNodes": (!params.skip_graph).then_some(0),
                        "totalGraphEdges": (!params.skip_graph).then_some(0),
                        "scope": "agent",
                    }),
                );
            }
            Some(requested)
        }
        // unrestricted caller (`None`): whole-store rollup, unchanged.
        None => crate::gateway::visibility::visible_owner_filter()
            .map(|_| crate::routing::DEFAULT_AGENT_ID.to_string()),
    };
    let scope = if agent.is_some() { "agent" } else { "global" };
    // Resolved AFTER the visibility gate above. `None` here is the
    // unrestricted whole-store rollup and stays unpartitioned.
    let partitions: Option<Vec<String>> =
        agent.as_deref().map(super::memory_scope::read_partitions);
    let partitions = partitions.as_deref();

    let raw_count = match raw_store.raw_dashboard_count(partitions, None).await {
        Ok(count) => count,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Count raw memories failed: {e}"),
            )
        }
    };
    let note_count = match partitions {
        Some(ids) => db.count_notes_multi(ids).await.unwrap_or(0),
        None => db.count_all_notes().await.unwrap_or(0),
    };

    // These counts describe the same single-partition graph as `graph.query`.
    // Note addresses carry a partition for follow-up calls, but graph edges
    // and insights still identify their endpoints by path within that window.
    let graph_partition = agent
        .as_deref()
        .filter(|_| !params.skip_graph)
        .map(super::memory_scope::primary_read_partition);
    let (graph_nodes, graph_edges) = match graph_partition.as_deref() {
        Some(a) => match db.get_graph_data(a, 10000).await {
            Ok((entries, links)) => (Some(entries.len() as i64), Some(links.len() as i64)),
            // A failed fetch is "we could not count", not "this agent has
            // zero nodes" — report the same `null` an unscoped request gets,
            // not a confident-looking zero.
            Err(_) => (None, None),
        },
        None => (None, None),
    };

    JsonRpcResponse::success(
        request.id,
        json!({
            "totalMemories": raw_count,
            "totalFacts": note_count,
            "totalGraphNodes": graph_nodes,
            "totalGraphEdges": graph_edges,
            "scope": scope,
        }),
    )
}

// ============================================================================
// Compress
// ============================================================================

/// Trigger memory compression
pub async fn handle_compress(
    request: JsonRpcRequest,
    service: Arc<crate::memory::compression::CompressionService>,
) -> JsonRpcResponse {
    match service.compress().await {
        Ok(result) => JsonRpcResponse::success(
            request.id,
            json!({
                "memoriesProcessed": result.memories_processed,
                "factsExtracted": result.facts_extracted,
                "factsInvalidated": result.facts_invalidated,
                "durationMs": result.duration_ms,
            }),
        ),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Compression failed: {e}"),
        ),
    }
}

// ============================================================================
// App List
// ============================================================================
// List Corrections
// ============================================================================

/// Read-only listing of user corrections (raw `flag_user_correction` rows)
/// and their distillation status. Surfaces the correction→feedback lifecycle
/// to the panel; performs NO mutation (R7/R8: distillation stays LLM-driven).
///
/// P1 partition isolation (spec §11-1c): same caller-supplied `agent_id`
/// shape as `memory.search`, and the rows carry verbatim `content` (a
/// correction is something the user typed at the agent). An invisible
/// partition reads as an empty correction list — the same shape a partition
/// with no corrections produces.
pub async fn handle_list_corrections(
    request: JsonRpcRequest,
    raw_store: Arc<dyn RawMemoryStore>,
    db: MemoryBackend,
) -> JsonRpcResponse {
    use crate::memory::dreaming::stages::feedback_state::list_corrections;
    use crate::memory::store::raw_memory::RawMemorySource;

    #[derive(serde::Deserialize, Default)]
    struct Params {
        agent_id: Option<String>,
        limit: Option<usize>,
        include_distilled: Option<bool>,
    }
    let params: Params = request
        .params
        .as_ref()
        .and_then(|p| serde_json::from_value(p.clone()).ok())
        .unwrap_or_default();

    let agent_id = params
        .agent_id
        .as_deref()
        .unwrap_or(crate::routing::DEFAULT_AGENT_ID);
    // P1 partition isolation — see this fn's doc. Before the watermark read,
    // so a denied caller learns nothing about the partition's dream state
    // either.
    if !crate::gateway::visibility::partition_visible(agent_id) {
        return JsonRpcResponse::success(request.id, json!({ "corrections": [] }));
    }

    let limit = params.limit.filter(|n| *n > 0).unwrap_or(50);
    let include_distilled = params.include_distilled.unwrap_or(true);

    // `flag_user_correction` composes the session's scope like every other
    // writer, so the fix queue read the wrong partition on a stock install.
    // Resolved AFTER the visibility gate — see `memory_scope`'s module doc.
    let partitions = super::memory_scope::read_partitions(agent_id);

    // Status belongs to the feedback consumer in each partition, not the
    // CompressionService processing bit. Read the committed cursor before the
    // raw rows, so a simultaneous advance can at worst show stale pending.
    let mut rows = Vec::new();
    for partition in &partitions {
        let found =
            list_corrections(&db, raw_store.as_ref(), partition, include_distilled, limit).await;
        match found {
            Ok(found) => rows.extend(found),
            Err(error) => {
                tracing::warn!(%error, %partition, "memory.list_corrections state unavailable");
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "Correction status unavailable",
                );
            }
        }
    }
    // Merge into one newest-first ordering and cap once. Each partition was
    // fetched to the full `limit` rather than a share of it, so a union whose
    // corrections all live in one partition returns exactly what a
    // single-partition read would.
    rows.sort_by_key(|(r, _)| std::cmp::Reverse(r.created_at));
    rows.truncate(limit);

    let corrections: Vec<_> = rows
        .into_iter()
        .map(|(r, distilled)| {
            let (severity, suggested_rule) = match &r.source {
                RawMemorySource::Correction {
                    severity,
                    suggested_rule,
                } => (severity.clone(), suggested_rule.clone()),
                _ => ("low".to_string(), None),
            };
            json!({
                "id": r.id,
                "content": r.content,
                "severity": severity,
                "suggested_rule": suggested_rule,
                "status": if distilled { "distilled" } else { "pending" },
                "created_at": r.created_at,
            })
        })
        .collect();
    JsonRpcResponse::success(request.id, json!({ "corrections": corrections }))
}

// ============================================================================
// Trace (evidence-chain walk)
// ============================================================================
/// Walk a memory claim down to ground-truth evidence.
///
/// Read-only; R4-compliant (I/O only). Forwards to
/// [`crate::builtin_tools::memory_trace::MemoryTraceTool::call_impl`].
///
/// ## Why this composes the caller's partition
///
/// Both things this reads — the write-decision ledger and the evidence chain —
/// are written under the COMPOSED partition (`remember` and
/// `flag_user_correction` go through `caller_memory_partition`, notes and raws
/// through `session_write_id`). The tool face has resolved the same way since
/// the day that was found; this face never did, so on any scoped session — and
/// a loopback Panel session is `Personal(u-owner)`, i.e. the stock
/// single-machine install — it read the bare persona and answered "there are
/// none" for a store with a full ledger. The Panel's write-attempt ledger,
/// whose entire purpose is answering "why was that never remembered?", was
/// therefore empty on every install that had anything to show.
///
/// `agent_id` on the wire stays the BASE id (that is what the agent picker
/// holds), and the resolution is `MemoryContextProvider::resolve_storage_id`
/// — the same call `get_or_load_curated_store` makes, so the ledger the Panel
/// shows belongs to the store whose entries are above it. Resolving here rather
/// than in the client keeps composition on the server, where it cannot be
/// double-applied (`session_write_id` is not idempotent).
///
/// `mcp` is `None` only before boot phase 2 wires the provider; there is no
/// scope to compose then either, so the bare id is the correct answer.
pub async fn handle_trace(
    request: JsonRpcRequest,
    raw_store: Arc<dyn RawMemoryStore>,
    db: MemoryBackend,
    mcp: Option<
        crate::sync_primitives::Arc<crate::thinker::memory_context_provider::RuntimeMemoryContext>,
    >,
) -> JsonRpcResponse {
    use crate::builtin_tools::memory_trace::{MemoryTraceArgs, MemoryTraceTool};
    use aleph_protocol::memory_trace::{TraceRequest, TraceResult};

    let params: TraceRequest = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if params.exact_partition && params.agent_id.is_none() {
        return JsonRpcResponse::error(
            request.id,
            crate::gateway::protocol::INVALID_PARAMS,
            "memory.trace: exact_partition requires agent_id".to_string(),
        );
    }

    let agent = params
        .agent_id
        .unwrap_or_else(|| crate::routing::DEFAULT_AGENT_ID.to_string());

    // P1 partition isolation (spec §11-1c): same "invisible partition reads
    // as an unknown agent" contract as `memory.search`/`memory.listFacts` —
    // an empty evidence chain, not an error, and no store touch under the
    // caller's chosen name.
    if !crate::gateway::visibility::partition_visible(&agent) {
        let empty = TraceResult {
            target: params.target,
            ..TraceResult::default()
        };
        return JsonRpcResponse::success(
            request.id,
            serde_json::to_value(empty).unwrap_or_default(),
        );
    }

    let note_memory_dir = match crate::memory::runtime::MemoryOperation::current() {
        Some(operation) => operation.note_memory_dir().to_path_buf(),
        None => match crate::utils::paths::get_note_memory_dir() {
            Ok(directory) => directory,
            Err(error) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("memory.trace: note dir: {error}"),
                )
            }
        },
    };

    // A stored address is already a partition, not an input to scope
    // composition. Legacy callers still select their current scoped store.
    let partition =
        if params.exact_partition || crate::memory::project_scope::is_composed_id(&agent) {
            agent
        } else if let Some(mcp) = mcp {
            mcp.resolve_storage_id(&agent)
        } else {
            agent
        };

    let tool = MemoryTraceTool::new(db, raw_store, partition, note_memory_dir);
    match tool
        .call_impl(MemoryTraceArgs {
            target: params.target,
            kind: params.kind,
            max_results: params.max_results,
        })
        .await
    {
        Ok(res) => {
            JsonRpcResponse::success(request.id, serde_json::to_value(res).unwrap_or_default())
        }
        Err(e) => JsonRpcResponse::error(request.id, INTERNAL_ERROR, format!("memory.trace: {e}")),
    }
}

use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::memory::reembed::ReembedProgress;
use crate::memory::EmbeddingProvider;
use crate::sync_primitives::{AtomicBool, Mutex, Ordering};
use tokio::sync::watch;

#[cfg(test)]
#[path = "reembed_lifecycle_tests.rs"]
mod reembed_lifecycle_tests;

/// One active migration and the latest terminal result for this runtime.
#[derive(Default)]
pub struct ReembedState {
    jobs: Mutex<ReembedJobs>,
    #[cfg(test)]
    migration_gate: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify, AtomicBool)>>,
    #[cfg(test)]
    progress_gate: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify, AtomicBool)>>,
}

#[derive(Default)]
struct ReembedJobs {
    active: Option<ActiveReembed>,
    finished: Option<(String, serde_json::Value)>,
}

struct ActiveReembed {
    id: String,
    cancel: Arc<AtomicBool>,
    progress: watch::Receiver<ReembedProgress>,
}

impl ReembedState {
    fn jobs(&self) -> std::sync::MutexGuard<'_, ReembedJobs> {
        self.jobs.lock().unwrap_or_else(|error| error.into_inner())
    }
}

struct RunningGuard {
    state: Arc<ReembedState>,
    id: String,
}

impl RunningGuard {
    fn finish(&self, outcome: serde_json::Value) {
        let mut jobs = self.state.jobs();
        if jobs.active.as_ref().is_some_and(|job| job.id == self.id) {
            jobs.active = None;
            jobs.finished = Some((self.id.clone(), outcome));
        }
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.finish(json!({"error": "Re-embedding stopped before reporting a result"}));
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReembedTaskParams {
    #[serde(default, deserialize_with = "read_explicit_task_id")]
    task_id: Option<String>,
}

fn read_explicit_task_id<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<String>, D::Error> {
    let id = String::deserialize(de)?;
    if id.trim().is_empty() {
        return Err(serde::de::Error::custom("Empty task_id"));
    }
    Ok(Some(id))
}

#[allow(clippy::result_large_err)]
fn read_reembed_task(request: &JsonRpcRequest) -> Result<Option<String>, JsonRpcResponse> {
    match request.params.as_ref() {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Object(_)) => {
            super::parse_params::<ReembedTaskParams>(request).map(|params| params.task_id)
        }
        Some(_) => Err(JsonRpcResponse::error(
            request.id.clone(),
            INVALID_PARAMS,
            "Expected object params",
        )),
    }
}

/// Parameters for memory.reembed
#[derive(Debug, Default, Deserialize)]
pub struct ReembedParams {
    /// Target dimension (optional, defaults to current embedder's dimension)
    #[serde(default)]
    pub target_dim: Option<usize>,
    /// Reject a delayed request whose intended provider is no longer live.
    #[serde(default)]
    pub expected_provider_id: Option<String>,
}

pub(crate) fn handle_owned_reembed(
    request_id: Option<serde_json::Value>,
    params: ReembedParams,
    operation: crate::memory::runtime::MemoryOperation,
    memory_dir: std::path::PathBuf,
    embedder: Arc<dyn EmbeddingProvider>,
    event_bus: Arc<GatewayEventBus>,
    reembed_state: Arc<ReembedState>,
) -> JsonRpcResponse {
    let db = operation.backend().clone();
    let target_dim = params.target_dim.unwrap_or_else(|| embedder.dimensions());
    let task_id = format!("reembed-{}", uuid::Uuid::new_v4());
    let cancel = Arc::new(AtomicBool::new(false));
    let (progress_tx, mut progress_rx) = watch::channel(ReembedProgress {
        phase: "notes",
        total: 0,
        completed: 0,
        failed: 0,
    });
    {
        let mut jobs = reembed_state.jobs();
        if jobs.active.is_some() {
            return JsonRpcResponse::error(request_id, -32001, "Reembed already in progress");
        }
        jobs.active = Some(ActiveReembed {
            id: task_id.clone(),
            cancel: cancel.clone(),
            progress: progress_rx.clone(),
        });
    }
    let guard = RunningGuard {
        state: reembed_state.clone(),
        id: task_id.clone(),
    };

    // Spawn progress forwarder
    let eb_progress = Arc::clone(&event_bus);
    let tid_progress = task_id.clone();
    #[cfg(test)]
    let progress_gate = reembed_state.progress_gate.clone();
    let forwarder = async move {
        while progress_rx.changed().await.is_ok() {
            let p = progress_rx.borrow().clone();
            #[cfg(test)]
            if let Some(gate) = &progress_gate {
                gate.2.store(
                    crate::memory::runtime::MemoryOperation::current().is_some(),
                    Ordering::SeqCst,
                );
                gate.0.notify_one();
                gate.1.notified().await;
            }
            let _ = eb_progress.publish_json(&TopicEvent::new(
                "memory.reembed.progress",
                serde_json::json!({
                    "task_id": tid_progress,
                    "phase": p.phase,
                    "total": p.total,
                    "completed": p.completed,
                    "failed": p.failed,
                }),
            ));
        }
    };
    if let Err(error) = operation.spawn(crate::memory::runtime::carry(forwarder)) {
        return JsonRpcResponse::error(request_id, INTERNAL_ERROR, error.to_string());
    }

    #[cfg(test)]
    let migration_gate = reembed_state.migration_gate.clone();
    let migration = async move {
        #[cfg(test)]
        if let Some(gate) = &migration_gate {
            gate.2.store(
                crate::memory::runtime::MemoryOperation::current().is_some(),
                Ordering::SeqCst,
            );
            gate.0.notify_one();
            gate.1.notified().await;
        }

        let result = crate::memory::reembed::reembed_all(
            &db,
            &memory_dir,
            &embedder,
            target_dim,
            32,
            Some(progress_tx),
            cancel,
        )
        .await;

        let mut outcome = match result {
            Ok(result) => json!({
                "facts_updated": result.facts_updated,
                "facts_total": result.facts_total,
                "facts_skipped": result.facts_skipped,
                "errors": result.errors,
                "cancelled": result.cancelled,
            }),
            Err(error) => json!({"error": error.to_string()}),
        };
        guard.finish(outcome.clone());
        outcome["task_id"] = json!(guard.id);
        let _ = event_bus.publish_json(&TopicEvent::new("memory.reembed.completed", outcome));
    };
    if let Err(error) = operation.spawn(crate::memory::runtime::carry(migration)) {
        return JsonRpcResponse::error(request_id, INTERNAL_ERROR, error.to_string());
    }

    JsonRpcResponse::success(
        request_id,
        json!({ "status": "started", "task_id": task_id }),
    )
}

/// Read the active or latest finished migration, optionally scoped to a task.
pub(crate) fn handle_reembed_status(
    request: JsonRpcRequest,
    reembed_state: &ReembedState,
) -> JsonRpcResponse {
    let task_id = match read_reembed_task(&request) {
        Ok(id) => id,
        Err(error) => return error,
    };
    let jobs = reembed_state.jobs();
    let matches = |id: &str| task_id.as_deref().is_none_or(|requested| requested == id);
    let snapshot = if let Some(job) = jobs.active.as_ref().filter(|job| matches(&job.id)) {
        let current = job.progress.borrow();
        let mut snapshot = json!({
            "status": "running", "task_id": job.id,
            "cancelling": job.cancel.load(Ordering::Acquire),
        });
        if current.total > 0 {
            snapshot["progress"] = json!({
                "phase": current.phase, "total": current.total,
                "completed": current.completed, "failed": current.failed,
            });
        }
        snapshot
    } else if let Some((id, outcome)) = jobs.finished.as_ref().filter(|(id, _)| matches(id)) {
        json!({"status": "finished", "task_id": id, "outcome": outcome})
    } else {
        json!({"status": if task_id.is_some() { "not_found" } else { "idle" }})
    };
    JsonRpcResponse::success(request.id, snapshot)
}

/// Cancel a running reembed migration. Older clients may omit the task ID.
pub(crate) fn handle_reembed_cancel(
    request: JsonRpcRequest,
    reembed_state: &ReembedState,
) -> JsonRpcResponse {
    let task_id = match read_reembed_task(&request) {
        Ok(id) => id,
        Err(error) => return error,
    };
    let jobs = reembed_state.jobs();
    let Some(job) = jobs.active.as_ref() else {
        return JsonRpcResponse::error(request.id, -32001, "No reembed task is running");
    };
    if task_id.as_deref().is_some_and(|id| id != job.id) {
        return JsonRpcResponse::error(request.id, -32001, "Reembed task is no longer running");
    }
    job.cancel.store(true, Ordering::Release);
    JsonRpcResponse::success(request.id, json!({ "status": "cancelled" }))
}

#[cfg(test)]
async fn raw_test_store() -> (tempfile::TempDir, Arc<dyn RawMemoryStore>) {
    let dir = tempfile::tempdir().unwrap();
    let store = crate::memory::store::markdown::MarkdownSessionStore::new(dir.path())
        .await
        .unwrap();
    (dir, Arc::new(store))
}

#[cfg(test)]
mod list_corrections_tests {
    use super::*;
    use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};
    use crate::memory::store::sqlite::SqliteMemoryBackend;
    use crate::sync_primitives::Arc;
    use serde_json::json;

    async fn seed(
        db: &dyn RawMemoryStore,
        id_suffix: &str,
        created_at: i64,
        processed: bool,
        sev: &str,
    ) {
        let mut raw = RawMemory::new(
            format!("correction {id_suffix}"),
            RawMemorySource::Correction {
                severity: sev.to_string(),
                suggested_rule: Some(format!("rule {id_suffix}")),
            },
        )
        .with_agent("main")
        .with_path(format!("aleph://correction/{id_suffix}"));
        raw.created_at = created_at;
        raw.is_processed = processed;
        db.insert_raw_memory(&raw).await.unwrap();
    }

    #[tokio::test]
    async fn maps_status_from_feedback_distill_watermark() {
        let backend = SqliteMemoryBackend::in_memory().unwrap();
        let (_raw_dir, raw_store) = raw_test_store().await;
        // c1 sits at/below the watermark → distilled; c2 sits above → pending
        // even though CompressionService already flipped its `is_processed`
        // flag (the flag that used to be misread as "distilled").
        seed(raw_store.as_ref(), "c1", 1000, true, "high").await;
        seed(raw_store.as_ref(), "c2", 2000, true, "low").await;
        backend
            .set_dream_watermark("feedback_distill", "main", 1500)
            .unwrap();
        let db: crate::memory::store::MemoryBackend = Arc::new(backend);

        let req = JsonRpcRequest::with_id(
            "memory.list_corrections",
            Some(json!({ "agent_id": "main" })),
            json!(1),
        );
        let resp = handle_list_corrections(req, raw_store, db).await;
        assert!(resp.is_success(), "{:?}", resp.error);
        let items = resp.result.unwrap()["corrections"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items.len(), 2);
        let c1 = items
            .iter()
            .find(|i| i["suggested_rule"] == "rule c1")
            .unwrap();
        assert_eq!(c1["status"], "distilled");
        assert_eq!(c1["severity"], "high");
        let c2 = items
            .iter()
            .find(|i| i["suggested_rule"] == "rule c2")
            .unwrap();
        assert_eq!(
            c2["status"], "pending",
            "above-watermark rows stay pending regardless of is_processed"
        );
    }

    #[tokio::test]
    async fn corrections_list_keeps_new_backdated_rows_pending_after_activation() {
        let backend = SqliteMemoryBackend::in_memory().unwrap();
        let (_raw_dir, raw_store) = raw_test_store().await;
        seed(raw_store.as_ref(), "legacy", 1000, true, "high").await;
        backend
            .set_dream_watermark("feedback_distill", "main", 1500)
            .unwrap();
        raw_store
            .activate_correction_feed("main", Some(1500))
            .await
            .unwrap();
        seed(raw_store.as_ref(), "backdated", 1000, true, "high").await;
        backend
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE compression_metadata SET value='not a timestamp' WHERE key=?1",
                    ["dream_watermark__feedback_distill__main"],
                )
                .map_err(|error| crate::error::AlephError::other(error.to_string()))
            })
            .await
            .unwrap();
        assert!(backend
            .get_dream_watermark("feedback_distill", "main")
            .is_err());
        let db: crate::memory::store::MemoryBackend = Arc::new(backend);

        let req = JsonRpcRequest::with_id(
            "memory.list_corrections",
            Some(json!({ "agent_id": "main", "include_distilled": false })),
            json!(1),
        );
        let response = handle_list_corrections(req, raw_store, db).await;
        assert!(response.is_success(), "{:?}", response.error);
        let result = response.result.unwrap();
        let items = result["corrections"].as_array().unwrap();
        assert_eq!(
            items.len(),
            1,
            "legacy is settled; backdated is still pending"
        );
        assert_eq!(items[0]["suggested_rule"], "rule backdated");
        assert_eq!(items[0]["status"], "pending");
    }

    #[tokio::test]
    async fn no_watermark_means_nothing_distilled() {
        let backend = SqliteMemoryBackend::in_memory().unwrap();
        let (_raw_dir, raw_store) = raw_test_store().await;
        // is_processed=true used to render this row "distilled" instantly
        // (sedimentation kicks within seconds); with no FeedbackDistill
        // watermark committed yet it must report pending.
        seed(raw_store.as_ref(), "c1", 1000, true, "high").await;
        let db: crate::memory::store::MemoryBackend = Arc::new(backend);

        let req = JsonRpcRequest::with_id(
            "memory.list_corrections",
            Some(json!({ "agent_id": "main" })),
            json!(1),
        );
        let resp = handle_list_corrections(req, raw_store, db).await;
        let items = resp.result.unwrap()["corrections"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["status"], "pending");
    }

    #[tokio::test]
    async fn include_distilled_false_filters_below_watermark() {
        let backend = SqliteMemoryBackend::in_memory().unwrap();
        let (_raw_dir, raw_store) = raw_test_store().await;
        seed(raw_store.as_ref(), "c1", 1000, true, "high").await;
        seed(raw_store.as_ref(), "c2", 2000, false, "low").await;
        backend
            .set_dream_watermark("feedback_distill", "main", 1500)
            .unwrap();
        let db: crate::memory::store::MemoryBackend = Arc::new(backend);

        let req = JsonRpcRequest::with_id(
            "memory.list_corrections",
            Some(json!({ "agent_id": "main", "include_distilled": false })),
            json!(1),
        );
        let resp = handle_list_corrections(req, raw_store, db).await;
        let items = resp.result.unwrap()["corrections"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["status"], "pending");
        assert_eq!(items[0]["suggested_rule"], "rule c2");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_search_params_defaults() {
        let json = json!({});
        let params: SearchParams = serde_json::from_value(json).unwrap();
        assert!(params.query.is_none());
        assert!(params.agent_id.is_none());
        assert_eq!(params.limit, 20);
        assert_eq!(params.offset, 0);
    }

    #[test]
    fn test_search_params_offset_parsed() {
        let json = json!({ "limit": 50, "offset": 100 });
        let params: SearchParams = serde_json::from_value(json).unwrap();
        assert_eq!(params.limit, 50);
        assert_eq!(params.offset, 100);
    }

    #[test]
    fn test_list_facts_params_offset_default() {
        let params: ListFactsParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(params.limit, 50);
        assert_eq!(params.offset, 0);
    }

    #[test]
    fn test_memory_entry_serialize() {
        let entry = MemoryEntry {
            id: "test-id".to_string(),
            agent_id: "main".to_string(),
            content: "Hello".to_string(),
            session_id: Some("s-1".to_string()),
            timestamp: 1234567890,
        };

        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json["id"], "test-id");
        assert_eq!(json["content"], "Hello");
        assert_eq!(json["session_id"], "s-1");
    }

    #[test]
    fn test_memory_entry_no_session() {
        let entry = MemoryEntry {
            id: "test-id".to_string(),
            agent_id: "main".to_string(),
            content: String::new(),
            session_id: None,
            timestamp: 0,
        };

        let json = serde_json::to_value(&entry).unwrap();
        assert!(json.get("session_id").is_none());
    }

    /// The row shape carries one body and no permanently-empty companions.
    /// `ai_output` / `window_title` were on this wire for as long as it
    /// existed and were `""` in every response, because `raw_memories` has a
    /// single `content` column — a Panel card that styled "the answer half"
    /// was rendering a distinction the store cannot make.
    #[test]
    fn the_raw_row_has_no_permanently_empty_companion_fields() {
        let entry = MemoryEntry {
            id: "test-id".to_string(),
            agent_id: "main".to_string(),
            content: "one body".to_string(),
            session_id: None,
            timestamp: 0,
        };

        let json = serde_json::to_value(&entry).unwrap();
        for gone in ["ai_output", "user_input", "window_title"] {
            assert!(json.get(gone).is_none(), "{gone} is back on the wire");
        }
    }

    /// `validFacts` mirrored `totalFacts` exactly (notes have no invalidated
    /// state), so it was a second number that could only ever agree with the
    /// first — and three clients rendered it as if it meant something.
    #[test]
    fn stats_no_longer_advertises_a_duplicate_fact_count() {
        // These handlers moved into this directory module when the Markdown
        // session store landed, so the old `memory.rs` path this guard used
        // to read no longer exists — the file it has to read is THIS one.
        // `file!()` is relative to the package root, which is where the test
        // binary runs; the manifest path is the fallback for a runner that
        // does not.
        let src = std::fs::read_to_string(file!())
            .or_else(|_| {
                std::fs::read_to_string(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/src/gateway/handlers/memory/mod.rs"
                ))
            })
            .expect("this file is readable")
            .replace('\r', "");

        let production = crate::utils::source_scan::production_prefix(&src);
        assert!(
            !production.contains("validFacts"),
            "handle_stats is emitting validFacts again"
        );
    }
}

#[cfg(test)]
mod trace_tests {
    use super::*;
    use crate::memory::notes::store::NoteStore;
    use crate::memory::notes::KnowledgeNote;
    use crate::memory::store::raw_memory::{RawMemory, RawMemorySource};
    use crate::memory::store::sqlite::SqliteMemoryBackend;
    use crate::sync_primitives::Arc;
    use serde_json::json;

    #[tokio::test]
    async fn returns_markdown_evidence_through_the_admitted_runtime() {
        use crate::capability::facade::Reference;
        use crate::capability::ownership::{OwnershipTree, VisibilityScope};
        use crate::memory::notes::NoteIndexer;
        use crate::memory::runtime::{resource_id, MemoryRuntime, MemoryRuntimeConfig};
        use aleph_protocol::memory_trace::{
            NoteSourceStatus, TraceKind, TraceRequest, TraceResult,
        };

        let dir = tempfile::tempdir().unwrap();
        let note_dir = dir.path().join("notes");
        let runtime = MemoryRuntime::new(
            MemoryRuntimeConfig {
                metadata_path: dir.path().join("m.db"),
                note_memory_dir: note_dir.clone(),
                retrieval_tuning: Default::default(),
            },
            Arc::new(OwnershipTree::new()),
        );
        runtime.start().await.unwrap();
        let operation = runtime
            .capture(&Reference {
                id: resource_id(),
                visibility: VisibilityScope::default(),
            })
            .unwrap()
            .admit()
            .unwrap();
        let db = operation.backend().clone();
        let (_raw_dir, raw_store) = raw_test_store().await;
        let mut raw = RawMemory::new("user: I run daily".into(), RawMemorySource::Transcript);
        raw.id = "raw-ev1".into();
        raw.agent_id = "main".into();
        raw_store.insert_raw_memory(&raw).await.unwrap();

        let result: TraceResult = operation
            .scope(async {
                let indexer = NoteIndexer::new(note_dir, db.clone());
                let source = KnowledgeNote {
                    title: "exercise".into(),
                    category: "habits".into(),
                    source_notes: vec!["raw-ev1".into()],
                    ..Default::default()
                };
                indexer.write_note("main", "habits", &source).await.unwrap();
                let synthesis = KnowledgeNote {
                    title: "summary".into(),
                    category: "synthesis".into(),
                    facts: vec!["daily running <!-- src: habits/exercise, origin: prior_note, inferred: false -->".into()],
                    source_notes: vec!["habits/exercise".into()],
                    ..Default::default()
                };
                indexer
                    .write_note("main", "synthesis", &synthesis)
                    .await
                    .unwrap();

                let params = TraceRequest {
                    agent_id: Some("main".into()),
                    target: "synthesis/summary".into(),
                    kind: TraceKind::Note,
                    max_results: Some(1),
                    exact_partition: true,
                };
                let req = JsonRpcRequest::with_id(
                    "memory.trace",
                    Some(serde_json::to_value(params).unwrap()),
                    json!(1),
                );
                let resp = handle_trace(req, raw_store, db, None).await;
                assert!(resp.is_success(), "{:?}", resp.error);
                serde_json::from_value(resp.result.unwrap()).unwrap()
            })
            .await;
        runtime.stop().await.unwrap();

        assert_eq!(result.notes, ["synthesis/summary"]);
        assert_eq!(result.note_sources.len(), 1);
        assert_eq!(result.note_sources[0].source_path, "habits/exercise");
        assert_eq!(result.note_sources[0].status, NoteSourceStatus::Available);
        assert_eq!(result.facts[0].text, "daily running");
        assert_eq!(result.facts[0].origin, "prior_note");
        assert_eq!(
            result.facts[0].source_id.as_deref(),
            Some("habits/exercise")
        );
        assert_eq!(
            result.evidence[0].via_note.as_deref(),
            Some("habits/exercise")
        );
        assert_eq!(
            result.evidence[0].content.as_deref(),
            Some("user: I run daily")
        );
        assert!(!result.incomplete && !result.truncated);
    }

    /// The Panel's write-decision ledger asks for an agent's RECENT decisions
    /// rather than one fact's history, and it does that by sending an empty
    /// `target` — `recent_write_decisions` drops a blank subject filter.
    ///
    /// That behaviour is load-bearing for a shipped surface but reads like an
    /// accident at the call site (a required `String` parameter, deliberately
    /// empty), so it is pinned here: tightening this handler to reject an
    /// empty target would silently empty the Panel's ledger, and nothing else
    /// in the tree would go red.
    #[tokio::test]
    async fn an_empty_write_decision_target_lists_the_recent_ledger() {
        use crate::memory::store::sqlite::memory_write_decisions::MemoryWriteReason;
        use crate::memory::store::sqlite::SqliteMemoryBackend;

        let dir = tempfile::tempdir().unwrap();
        let db: crate::memory::store::MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&dir.path().join("m.db")).unwrap());
        let (_raw_dir, raw_store) = raw_test_store().await;

        db.record_write_decision("main", "add", MemoryWriteReason::OverBudget, "likes tea")
            .unwrap();
        db.record_write_decision(
            "main",
            "remove",
            MemoryWriteReason::Written,
            "ships fridays",
        )
        .unwrap();

        let resp = handle_trace(
            JsonRpcRequest::with_id(
                "memory.trace",
                Some(json!({
                    "agent_id": "main",
                    "target": "",
                    "kind": "write_decision",
                    "max_results": 20,
                })),
                json!(1),
            ),
            raw_store,
            db,
            None,
        )
        .await;

        assert!(resp.is_success(), "{:?}", resp.error);
        let rows = resp.result.unwrap()["write_decisions"]
            .as_array()
            .expect("write_decisions array")
            .clone();
        assert_eq!(
            rows.len(),
            2,
            "an empty target must not filter anything out"
        );
        // Newest first, and the refusal is present — a ledger that only kept
        // the writes that landed could not answer "why was that not
        // remembered", which is the entire reason it exists.
        assert_eq!(rows[0]["action"], "remove");
        assert!(rows.iter().any(|r| r["reason"] == "over_budget"));
    }

    /// The ledger a scoped session reads is the one its own writes land in.
    ///
    /// `remember` records decisions under `caller_memory_partition`, so on any
    /// scoped session the rows are keyed `main__u-alice` while the Panel's
    /// agent picker still holds the base id `main`. Reading the base id there
    /// answered "no write attempts recorded yet" for a store with a full
    /// ledger — and since a loopback Panel session is `Personal(u-owner)`,
    /// that was every stock single-machine install. Found by driving the real
    /// Panel (`qa/memory_curated/`), not by any test in this file: both faces
    /// were individually self-consistent.
    #[tokio::test]
    async fn a_scoped_session_reads_the_ledger_its_own_writes_landed_in() {
        use crate::memory::store::sqlite::memory_write_decisions::MemoryWriteReason;
        use crate::memory::store::sqlite::SqliteMemoryBackend;

        let dir = tempfile::tempdir().unwrap();
        let db: crate::memory::store::MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&dir.path().join("m.db")).unwrap());
        let (_raw_dir, raw_store) = raw_test_store().await;

        // One row in each partition, so "it found something" cannot pass by
        // reading the wrong one.
        db.record_write_decision(
            "main",
            "add",
            MemoryWriteReason::Written,
            "bare persona row",
        )
        .unwrap();
        db.record_write_decision(
            "main__u-alice",
            "add",
            MemoryWriteReason::Duplicate,
            "alice's own row",
        )
        .unwrap();

        let mcp = Arc::new(
            crate::thinker::memory_context_provider::RuntimeMemoryContext::new(
                crate::memory::runtime::MemoryRuntime::new(
                    crate::memory::runtime::MemoryRuntimeConfig {
                        metadata_path: dir.path().join("unused-runtime.db"),
                        note_memory_dir: dir.path().join("unused-note"),
                        retrieval_tuning: Default::default(),
                    },
                    Arc::new(crate::capability::ownership::OwnershipTree::new()),
                ),
            ),
        );
        let req = JsonRpcRequest::with_id(
            "memory.trace",
            Some(json!({
                "agent_id": "main",
                "target": "",
                "kind": "write_decision",
                "max_results": 20,
            })),
            json!(1),
        );

        let resp = crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("u-alice")),
            handle_trace(req, raw_store.clone(), db, Some(mcp)),
        )
        .await;

        assert!(resp.is_success(), "{:?}", resp.error);
        let rows = resp.result.unwrap()["write_decisions"]
            .as_array()
            .expect("write_decisions array")
            .clone();
        assert_eq!(rows.len(), 1, "exactly alice's partition, {rows:?}");
        assert_eq!(rows[0]["subject"], "alice's own row");
    }

    #[tokio::test]
    async fn trace_addresses_exact_storage_partition() {
        use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig};
        use crate::memory::store::sqlite::SqliteMemoryBackend;
        use crate::thinker::memory_context_provider::RuntimeMemoryContext;

        let dir = tempfile::tempdir().unwrap();
        let db: MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&dir.path().join("m.db")).unwrap());
        let (_raw_dir, raw_store) = raw_test_store().await;
        let mcp = Arc::new(RuntimeMemoryContext::new(MemoryRuntime::new(
            MemoryRuntimeConfig {
                metadata_path: dir.path().join("unused-runtime.db"),
                note_memory_dir: dir.path().join("unused-note"),
                retrieval_tuning: Default::default(),
            },
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        )));
        for (partition, text) in [
            ("main", "org exercise evidence"),
            ("main__u-alice", "alice exercise evidence"),
            ("main__u-bob", "foreign exercise evidence"),
        ] {
            let mut raw = RawMemory::new(text.into(), RawMemorySource::Transcript);
            raw.id = format!("raw-exercise-{partition}");
            raw.agent_id = partition.into();
            raw_store.insert_raw_memory(&raw).await.unwrap();
            let note = KnowledgeNote {
                title: "exercise".into(),
                category: "habits".into(),
                facts: vec!["daily running".into()],
                source_notes: vec![raw.id],
                ..Default::default()
            };
            db.index_note(&note, partition, "habits").await.unwrap();
        }

        let query = |agent: Option<&str>, exact, target, kind| {
            let mut params = json!({ "target": target, "kind": kind });
            if let Some(agent) = agent {
                params["agent_id"] = json!(agent);
            }
            if exact {
                params["exact_partition"] = json!(true);
            }
            let request = JsonRpcRequest::with_id("memory.trace", Some(params), json!(1));
            crate::gateway::caller_identity::CALLER_USER.scope(
                Some("u-alice".into()),
                crate::scope::with_scope(
                    Some(crate::scope::ScopeAttribution::personal("u-alice")),
                    handle_trace(request, raw_store.clone(), db.clone(), Some(mcp.clone())),
                ),
            )
        };

        for (agent, exact, text) in [
            ("main", true, "org exercise evidence"),
            ("main__u-alice", false, "alice exercise evidence"),
            ("main", false, "alice exercise evidence"),
        ] {
            let response = query(Some(agent), exact, "habits/exercise", "note").await;
            assert!(
                response.is_success(),
                "{agent}, {exact}: {:?}",
                response.error
            );
            assert_eq!(
                response.result.unwrap()["evidence"][0]["content"],
                text,
                "partition {agent}, exact={exact}",
            );
        }
        assert_eq!(
            query(None, true, "habits/exercise", "note")
                .await
                .error
                .unwrap()
                .code,
            crate::gateway::protocol::INVALID_PARAMS,
        );
        let denied = query(Some("main__u-bob"), true, "raw-exercise-main__u-bob", "raw").await;
        let absent = query(Some("unknown"), true, "raw-exercise-main__u-bob", "raw").await;
        assert!(denied.is_success() && absent.is_success());
        assert_eq!(denied.result, absent.result);
    }

    /// P1 partition isolation: bob tracing alice's partition by name gets an
    /// empty evidence chain — the same shape an unused partition produces —
    /// not alice's real notes/evidence.
    #[tokio::test]
    async fn foreign_partition_traces_empty_not_the_owners_evidence() {
        use crate::gateway::caller_identity::CALLER_USER;

        let dir = tempfile::tempdir().unwrap();
        let db: crate::memory::store::MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&dir.path().join("m.db")).unwrap());
        let (_raw_dir, raw_store) = raw_test_store().await;

        let note = KnowledgeNote {
            title: "alice-secret".into(),
            category: "habits".into(),
            facts: vec!["daily running".into()],
            source_notes: vec!["raw-ev1".into()],
            ..Default::default()
        };
        db.index_note(&note, "main__u-alice", "habits")
            .await
            .unwrap();
        let mut raw = RawMemory::new("user: I run daily".into(), RawMemorySource::Transcript);
        raw.id = "raw-ev1".into();
        raw.agent_id = "main__u-alice".into();
        raw_store.insert_raw_memory(&raw).await.unwrap();

        let req = JsonRpcRequest::with_id(
            "memory.trace",
            Some(
                json!({ "agent_id": "main__u-alice", "target": "habits/alice-secret", "kind": "note" }),
            ),
            json!(1),
        );
        let resp = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_trace(req, raw_store.clone(), db, None).await
            })
            .await;
        assert!(resp.is_success(), "success, not an error: {:?}", resp.error);
        let result = resp.result.unwrap();
        assert!(result["notes"].as_array().unwrap().is_empty());
        assert!(result["evidence"].as_array().unwrap().is_empty());
    }
}

#[cfg(test)]
mod delete_tests {
    use super::*;
    use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};

    async fn db() -> (tempfile::TempDir, Arc<dyn RawMemoryStore>) {
        raw_test_store().await
    }

    fn req(id: &str) -> JsonRpcRequest {
        JsonRpcRequest::with_id("memory.delete", Some(json!({ "id": id })), json!(1))
    }

    async fn seed(db: &Arc<dyn RawMemoryStore>, id: &str, agent_id: &str) {
        let mut raw = RawMemory::new("content".to_string(), RawMemorySource::Transcript);
        raw.id = id.to_string();
        raw.agent_id = agent_id.to_string();
        db.insert_raw_memory(&raw).await.unwrap();
    }

    #[tokio::test]
    async fn archive_delete_requires_the_initiating_partition() {
        let (_scratch, db) = db().await;
        let generation = uuid::Uuid::new_v4().to_string();
        let id = format!("wf:{generation}:record");
        seed(&db, &id, "main__u-alice").await;
        for (user, authorized) in [("u-bob", false), ("u-alice", true)] {
            let resp = crate::gateway::caller_identity::CALLER_USER
                .scope(Some(user.to_string()), handle_delete(req(&id), db.clone()))
                .await;
            assert_eq!(resp.is_success(), authorized);
            assert_eq!(db.workflow_deleted(&generation).await.unwrap(), authorized);
        }
    }

    #[tokio::test]
    async fn view_memory_sources_delete_after_cleanup_is_scoped_and_prevents_replay() {
        use crate::gateway::caller_identity::CALLER_USER;
        let (dir, store) = db().await;
        let owner = "main__u-alice";
        let mut row = RawMemory::new(String::new(), RawMemorySource::Transcript)
            .with_agent(owner)
            .with_session("agent:main:main:s2");
        row.push_session_line("user: private", Some(9));
        let ids = std::slice::from_ref(&row.id);
        store.insert_raw_memory(&row).await.unwrap();
        store.mark_raw_as_processed(ids).await.unwrap();
        rusqlite::Connection::open(dir.path().join("metadata.db"))
            .unwrap()
            .execute(
                "DELETE FROM raw_memory_index WHERE id=?1 AND is_processed=1",
                [&row.id],
            )
            .unwrap();
        assert_eq!(
            store.raw_owner(&row.id).await.unwrap().as_deref(),
            Some(owner)
        );
        assert!(!store.remove_raw(&row.id, "main__u-bob").await.unwrap());
        let denied = CALLER_USER
            .scope(
                Some("u-bob".into()),
                handle_delete(req(&row.id), store.clone()),
            )
            .await;
        assert!(denied.error.is_some());
        assert_eq!(
            store.source_keys_for_raw_ids(owner, ids).await.unwrap()[&row.id],
            row.source_keys
        );
        let allowed = CALLER_USER
            .scope(
                Some("u-alice".into()),
                handle_delete(req(&row.id), store.clone()),
            )
            .await;
        assert!(allowed.is_success());
        assert!(store
            .source_keys_for_raw_ids(owner, ids)
            .await
            .unwrap()
            .is_empty());
        assert!(store.raw_owner(&row.id).await.unwrap().is_none());
        let absent = CALLER_USER
            .scope(
                Some("u-alice".into()),
                handle_delete(req(&row.id), store.clone()),
            )
            .await;
        assert_eq!(denied.error.unwrap().message, absent.error.unwrap().message);
        row.id = uuid::Uuid::new_v4().to_string();
        store.insert_raw_memory(&row).await.unwrap();
        assert_eq!(store.count_unprocessed(owner).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn owner_can_delete_their_own_row() {
        let (_scratch, db) = db().await;
        seed(&db, "r1", "main__u-alice").await;

        let resp = crate::gateway::caller_identity::CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                handle_delete(req("r1"), db.clone()).await
            })
            .await;
        assert!(resp.is_success(), "{:?}", resp.error);
        assert_eq!(
            db.get_raws_by_ids("main__u-alice", &["r1".to_string()])
                .await
                .unwrap()
                .len(),
            0,
            "the row is actually gone"
        );
    }

    /// P1's own acceptance case: bob deleting alice's raw memory by its bare
    /// id — same "not found" response a genuinely missing id produces (no
    /// oracle), and the row is left completely intact.
    #[tokio::test]
    async fn foreign_partition_delete_is_denied_row_intact() {
        let (_scratch, db) = db().await;
        seed(&db, "r1", "main__u-alice").await;

        let resp = crate::gateway::caller_identity::CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_delete(req("r1"), db.clone()).await
            })
            .await;
        assert!(resp.error.is_some(), "must be denied, not succeed");

        // Same response shape a genuinely unknown id produces — compared
        // against the SAME id string on a fresh, empty store, so any
        // difference can only come from the denial itself, not from the id
        // appearing in the message.
        let (_scratch2, empty_db) = self::db().await;
        let unknown_resp = crate::gateway::caller_identity::CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_delete(req("r1"), empty_db).await
            })
            .await;
        assert_eq!(
            resp.error.unwrap().message,
            unknown_resp.error.unwrap().message,
            "denied and genuinely-missing must be byte-identical (no oracle)"
        );

        // The row is intact — alice can still delete (and thus still read) it.
        let alice_resp = crate::gateway::caller_identity::CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                handle_delete(req("r1"), db).await
            })
            .await;
        assert!(
            alice_resp.is_success(),
            "row must still exist for its real owner: {:?}",
            alice_resp.error
        );
    }

    #[tokio::test]
    async fn unknown_id_reports_not_found() {
        let (_scratch, db) = db().await;
        let resp = handle_delete(req("nope"), db).await;
        assert!(resp.error.is_some());
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;
    use crate::memory::notes::store::NoteStore;
    use crate::memory::notes::KnowledgeNote;
    use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};
    use crate::memory::store::sqlite::SqliteMemoryBackend;
    use crate::sync_primitives::Arc;

    async fn db() -> (tempfile::TempDir, MemoryBackend, Arc<dyn RawMemoryStore>) {
        let (scratch, raw_store) = raw_test_store().await;
        let db: MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&scratch.path().join("notes.db")).unwrap());
        (scratch, db, raw_store)
    }

    fn req(params: serde_json::Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "memory.search".to_string(),
            params: Some(params),
            id: Some(serde_json::json!(1)),
        }
    }

    async fn seed(db: &MemoryBackend, raw_store: &Arc<dyn RawMemoryStore>) {
        // One raw conversation row…
        let raw = RawMemory {
            id: "raw-1".to_string(),
            content: "we should run smoke tests before deploy".to_string(),
            source: RawMemorySource::Transcript,
            agent_id: "main".to_string(),
            session_id: Some("s-77".to_string()),
            path: None,
            attachment_text: None,
            source_keys: Vec::new(),
            source_spans: Vec::new(),
            is_processed: false,
            created_at: 1_700_000_000,
        };
        raw_store.insert_raw_memory(&raw).await.unwrap();

        // …and one note whose body ALSO contains the word "smoke", so an
        // accidental note-FTS branch would be visible in the assertion.
        let note = KnowledgeNote {
            title: "deploy-notes".to_string(),
            category: "facts".to_string(),
            facts: vec!["smoke".to_string()],
            created_at: 1_700_000_000,
            updated_at: 1_700_000_500,
            content_hash: "h1".to_string(),
            ..Default::default()
        };
        db.index_note(&note, "main", "facts").await.unwrap();
    }

    /// The core regression: a query must NEVER return note rows. The old
    /// handler ran a note FTS search here and returned note paths as if they
    /// were conversation records, so the console's "Raw" tab showed note
    /// filenames and its delete button targeted a table that does not hold them.
    #[tokio::test]
    async fn query_returns_raw_rows_never_notes() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let resp = handle_search(
            req(serde_json::json!({
                "agent_id": "main",
                "query": "smoke",
                "limit": 20
            })),
            raw_store,
        )
        .await;

        let memories = resp.result.expect("success")["memories"]
            .as_array()
            .expect("memories array")
            .clone();
        assert_eq!(memories.len(), 1, "only the raw row matches, not the note");
        assert_eq!(memories[0]["id"], "raw-1");
        assert_eq!(memories[0]["session_id"], "s-77");
        assert!(
            memories[0]["content"]
                .as_str()
                .unwrap()
                .contains("smoke tests"),
            "raw content must be returned verbatim, not a note filename"
        );
    }

    #[tokio::test]
    async fn empty_query_browses_all_raw_rows() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let resp = handle_search(
            req(serde_json::json!({
                "agent_id": "main",
                "query": "",
                "limit": 20
            })),
            raw_store,
        )
        .await;

        assert_eq!(
            resp.result.expect("success")["memories"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn query_with_no_match_returns_empty_not_error() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let resp = handle_search(
            req(serde_json::json!({
                "agent_id": "main",
                "query": "zzz-nothing-matches",
                "limit": 20
            })),
            raw_store,
        )
        .await;

        assert!(resp.error.is_none());
        assert!(resp.result.expect("success")["memories"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    /// B4 phantom-page regression, filtered case: `total` must be the
    /// FILTERED row count returned from the page snapshot, not the
    /// whole-store count and not the page size. Seed count (5) and match
    /// count (2) are deliberately different numbers so a store-total
    /// implementation cannot pass by coincidence, and the page is capped
    /// below the match count so `memories.len()` can't be mistaken for it
    /// either.
    #[tokio::test]
    async fn total_reflects_filtered_count_not_store_count() {
        let (_scratch, _db, raw_store) = db().await;

        for (i, content) in [
            "apple pie recipe",
            "banana bread recipe",
            "apple crumble recipe",
            "cherry tart recipe",
            "date squares recipe",
        ]
        .into_iter()
        .enumerate()
        {
            let raw = RawMemory {
                id: format!("raw-{i}"),
                content: content.to_string(),
                source: RawMemorySource::Transcript,
                agent_id: "main".to_string(),
                session_id: None,
                path: None,
                attachment_text: None,
                source_keys: Vec::new(),
                source_spans: Vec::new(),
                is_processed: false,
                created_at: 1_700_000_000 + i as i64,
            };
            raw_store.insert_raw_memory(&raw).await.unwrap();
        }

        let resp = handle_search(
            req(serde_json::json!({
                "agent_id": "main",
                "query": "apple",
                "limit": 1
            })),
            raw_store.clone(),
        )
        .await;

        let result = resp.result.expect("success");
        assert_eq!(
            result["memories"].as_array().unwrap().len(),
            1,
            "page is capped by limit"
        );
        assert_eq!(
            result["total"], 2,
            "total must be the filtered count (2 rows contain 'apple'), not \
             the store total (5 seeded) and not the page size (1)"
        );

        // Empty query: total covers all (non-telemetry) rows.
        let resp = handle_search(
            req(serde_json::json!({
                "agent_id": "main",
                "query": "",
                "limit": 20
            })),
            raw_store,
        )
        .await;
        assert_eq!(resp.result.expect("success")["total"], 5);
    }

    /// P1 partition isolation: alice's raw memories, addressed by their real
    /// partition id, are invisible to bob — same empty shape an unknown
    /// agent_id would produce (no existence oracle), not an error.
    #[tokio::test]
    async fn foreign_partition_reads_empty_not_the_owners_rows() {
        use crate::gateway::caller_identity::CALLER_USER;

        let (_scratch, _db, raw_store) = db().await;
        let raw = RawMemory {
            id: "alice-secret".to_string(),
            content: "alice's private note".to_string(),
            source: RawMemorySource::Transcript,
            agent_id: "main__u-alice".to_string(),
            session_id: None,
            path: None,
            attachment_text: None,
            source_keys: Vec::new(),
            source_spans: Vec::new(),
            is_processed: false,
            created_at: 1_700_000_000,
        };
        raw_store.insert_raw_memory(&raw).await.unwrap();

        // Sanity: the row is really there for its owner.
        let owner_resp = CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                handle_search(
                    req(serde_json::json!({ "agent_id": "main__u-alice" })),
                    raw_store.clone(),
                )
                .await
            })
            .await;
        assert_eq!(
            owner_resp.result.expect("success")["memories"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "alice must see her own partition"
        );

        // Bob addresses the same partition by name — invisible.
        let bob_resp = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_search(
                    req(serde_json::json!({ "agent_id": "main__u-alice" })),
                    raw_store,
                )
                .await
            })
            .await;
        let result = bob_resp.result.expect("success, not an error");
        assert!(
            result["memories"].as_array().unwrap().is_empty(),
            "bob must not see alice's partition"
        );
        assert_eq!(result["total"], 0);
    }

    /// Final-review I6: `memory.list_corrections` carried the same
    /// unenforced `agent_id` shape as `memory.search` above, and its rows
    /// carry verbatim `content` — things the user typed at the agent.
    #[tokio::test]
    async fn list_corrections_hides_a_foreign_partition() {
        use crate::gateway::caller_identity::CALLER_USER;

        let (_scratch, db, raw_store) = db().await;
        let correction = RawMemory {
            id: "alice-correction".to_string(),
            content: "no, my address is 12 Privacy Lane".to_string(),
            source: RawMemorySource::Correction {
                severity: "high".to_string(),
                suggested_rule: Some("remember the address".to_string()),
            },
            agent_id: "main__u-alice".to_string(),
            session_id: None,
            path: Some("aleph://correction/alice-correction".to_string()),
            attachment_text: None,
            source_keys: Vec::new(),
            source_spans: Vec::new(),
            is_processed: false,
            created_at: 1_700_000_000,
        };
        raw_store.insert_raw_memory(&correction).await.unwrap();

        let ask = |caller: &'static str| {
            let db = db.clone();
            let raw_store = raw_store.clone();
            async move {
                CALLER_USER
                    .scope(Some(caller.to_string()), async {
                        handle_list_corrections(
                            req(serde_json::json!({ "agent_id": "main__u-alice" })),
                            raw_store.clone(),
                            db,
                        )
                        .await
                    })
                    .await
            }
        };

        // Sanity: the row is really there for its owner — otherwise the deny
        // assertion below would pass for the wrong reason.
        let owner = ask("u-alice").await;
        assert_eq!(
            owner.result.expect("success")["corrections"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "alice must see her own correction"
        );

        let bob = ask("u-bob").await;
        assert!(
            bob.result.expect("success, not an error")["corrections"]
                .as_array()
                .unwrap()
                .is_empty(),
            "bob must not see alice's corrections"
        );
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;
    use crate::memory::notes::store::NoteStore;
    use crate::memory::notes::KnowledgeNote;
    use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};
    use crate::memory::store::sqlite::SqliteMemoryBackend;
    use crate::sync_primitives::Arc;

    async fn db() -> (tempfile::TempDir, MemoryBackend, Arc<dyn RawMemoryStore>) {
        let (scratch, raw_store) = raw_test_store().await;
        let db: MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&scratch.path().join("notes.db")).unwrap());
        (scratch, db, raw_store)
    }

    fn req(params: Option<serde_json::Value>) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "memory.stats".to_string(),
            params,
            id: Some(serde_json::json!(1)),
        }
    }

    fn note(title: &str) -> KnowledgeNote {
        KnowledgeNote {
            title: title.to_string(),
            category: "facts".to_string(),
            facts: vec!["f".to_string()],
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
            content_hash: format!("h-{title}"),
            ..Default::default()
        }
    }

    fn raw(id: &str, agent: &str) -> RawMemory {
        RawMemory {
            id: id.to_string(),
            content: "c".to_string(),
            source: RawMemorySource::Transcript,
            agent_id: agent.to_string(),
            session_id: None,
            path: None,
            attachment_text: None,
            source_keys: Vec::new(),
            source_spans: Vec::new(),
            is_processed: false,
            created_at: 1_700_000_000,
        }
    }

    /// Two agents, asymmetric data. Scoped stats must describe ONE of them.
    async fn seed(db: &MemoryBackend, raw_store: &Arc<dyn RawMemoryStore>) {
        db.index_note(&note("a1"), "alpha", "facts").await.unwrap();
        db.index_note(&note("a2"), "alpha", "facts").await.unwrap();
        db.index_note(&note("b1"), "beta", "facts").await.unwrap();
        raw_store
            .insert_raw_memory(&raw("r1", "alpha"))
            .await
            .unwrap();
        raw_store
            .insert_raw_memory(&raw("r2", "alpha"))
            .await
            .unwrap();
        raw_store
            .insert_raw_memory(&raw("r3", "beta"))
            .await
            .unwrap();
    }

    /// The regression: the stat cards used to show a cross-agent note count and
    /// a global raw count while the rows underneath were agent-scoped, so
    /// switching agents left the numbers describing a different population.
    #[tokio::test]
    async fn scoped_stats_describe_only_that_agent() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let r = handle_stats(
            req(Some(serde_json::json!({ "agent_id": "alpha" }))),
            raw_store.clone(),
            db,
        )
        .await;
        let v = r.result.expect("success");

        assert_eq!(v["scope"], "agent");
        assert_eq!(v["totalFacts"], 2, "alpha has 2 notes, not 3");
        assert_eq!(v["totalMemories"], 2, "alpha has 2 raw rows, not 3");
    }

    #[tokio::test]
    async fn scoped_stats_can_skip_graph_counts() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let response = handle_stats(
            req(Some(json!({ "agent_id": "alpha", "skip_graph": true }))),
            raw_store,
            db,
        )
        .await;
        let stats = response.result.expect("success");

        assert_eq!(stats["scope"], "agent");
        assert_eq!(stats["totalFacts"], 2);
        assert_eq!(stats["totalMemories"], 2);
        assert_eq!(stats["totalGraphNodes"], serde_json::Value::Null);
        assert_eq!(stats["totalGraphEdges"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn unscoped_stats_are_global_and_disclaim_graph_counts() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let r = handle_stats(req(None), raw_store.clone(), db).await;
        let v = r.result.expect("success");

        assert_eq!(v["scope"], "global");
        assert_eq!(v["totalFacts"], 3, "all agents");
        assert_eq!(v["totalMemories"], 3, "all agents");
        // The note graph is inherently per-agent. Rather than silently report
        // the default agent's graph as if it were everyone's, an unscoped
        // request declines to answer.
        assert!(v["totalGraphNodes"].is_null());
        assert!(v["totalGraphEdges"].is_null());
    }

    #[tokio::test]
    async fn scoped_stats_answer_graph_counts() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let r = handle_stats(
            req(Some(serde_json::json!({ "agent_id": "alpha" }))),
            raw_store.clone(),
            db,
        )
        .await;
        let v = r.result.expect("success");
        assert_eq!(v["totalGraphNodes"], 2, "alpha's two notes are two nodes");
        assert!(v["totalGraphEdges"].is_i64());
    }

    /// `null` means "could not count", not "counted zero". An agent that
    /// genuinely has no notes must still get back a real `0`, not `null` —
    /// otherwise the fix that makes a *failed* graph fetch report `null`
    /// (see `handle_stats`) would also blur an empty-but-successful fetch
    /// into "unanswerable".
    #[tokio::test]
    async fn scoped_stats_zero_notes_reports_real_zero_not_null() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await; // "gamma" is never seeded — zero notes, not an error

        let r = handle_stats(
            req(Some(serde_json::json!({ "agent_id": "gamma" }))),
            raw_store.clone(),
            db,
        )
        .await;
        let v = r.result.expect("success");

        assert_eq!(v["scope"], "agent");
        assert_eq!(
            v["totalGraphNodes"], 0,
            "gamma has zero notes, but zero is a real, known count"
        );
        assert_eq!(v["totalGraphEdges"], 0);
        assert!(!v["totalGraphNodes"].is_null());
        assert!(!v["totalGraphEdges"].is_null());
    }

    /// P1: a member who omits `agent_id` is scoped to the org partition
    /// (`DEFAULT_AGENT_ID`, "main"), never the whole-store rollup — that
    /// rollup is reserved for unrestricted (internal/cron/operator-with-
    /// no-scope) callers, tested separately below.
    #[tokio::test]
    async fn member_omitted_agent_id_gets_org_partition_not_whole_store() {
        use crate::gateway::caller_identity::CALLER_USER;

        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await; // "alpha"/"beta" — neither is the org partition
        raw_store
            .insert_raw_memory(&raw("r-main", "main"))
            .await
            .unwrap();
        db.index_note(&note("main-note"), "main", "facts")
            .await
            .unwrap();

        let r = CALLER_USER
            .scope(Some("u-alice".to_string()), async {
                handle_stats(req(None), raw_store.clone(), db).await
            })
            .await;
        let v = r.result.expect("success");

        assert_eq!(v["scope"], "agent", "member always gets a scoped answer");
        assert_eq!(v["totalMemories"], 1, "only the org (\"main\") row");
        assert_eq!(v["totalFacts"], 1, "only the org (\"main\") note");
    }

    /// The same omitted-`agent_id` request from an unrestricted caller (no
    /// `CALLER_USER` scope — internal/cron/legacy single-user) keeps the
    /// pre-P1 whole-store rollup, unchanged.
    #[tokio::test]
    async fn unrestricted_omitted_agent_id_still_gets_whole_store() {
        let (_scratch, db, raw_store) = db().await;
        seed(&db, &raw_store).await;

        let r = handle_stats(req(None), raw_store.clone(), db).await;
        let v = r.result.expect("success");
        assert_eq!(v["scope"], "global");
        assert_eq!(v["totalFacts"], 3, "whole store, all agents");
    }

    /// Defense in depth: a member explicitly naming a foreign partition gets
    /// the same real-but-empty shape a genuinely unused agent id would
    /// produce — not the victim's real counts.
    #[tokio::test]
    async fn foreign_explicit_partition_reads_as_empty_not_the_owners_counts() {
        use crate::gateway::caller_identity::CALLER_USER;

        let (_scratch, db, raw_store) = db().await;
        raw_store
            .insert_raw_memory(&raw("r1", "main__u-alice"))
            .await
            .unwrap();
        raw_store
            .insert_raw_memory(&raw("r2", "main__u-alice"))
            .await
            .unwrap();

        let r = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_stats(
                    req(Some(serde_json::json!({ "agent_id": "main__u-alice" }))),
                    raw_store.clone(),
                    db,
                )
                .await
            })
            .await;
        let v = r.result.expect("success, not an error");
        assert_eq!(v["totalMemories"], 0, "not alice's real count of 2");
        assert_eq!(v["totalGraphNodes"], 0);
        assert_eq!(v["totalGraphEdges"], 0);
    }
}

#[cfg(test)]
mod list_facts_tests {
    use super::*;
    use crate::memory::notes::store::NoteStore;
    use crate::memory::notes::KnowledgeNote;
    use crate::memory::store::sqlite::SqliteMemoryBackend;
    use crate::sync_primitives::Arc;

    fn db() -> (tempfile::TempDir, MemoryBackend) {
        let (scratch, path) = crate::utils::scratch::scratch_root();
        (scratch, Arc::new(SqliteMemoryBackend::new(&path).unwrap()))
    }

    fn req(params: serde_json::Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "memory.listFacts".to_string(),
            params: Some(params),
            id: Some(serde_json::json!(1)),
        }
    }

    #[tokio::test]
    async fn total_counts_the_whole_store_not_the_page() {
        let (_scratch, db) = db();
        for i in 0..7 {
            let note = KnowledgeNote {
                title: format!("n{i}"),
                category: "facts".to_string(),
                facts: vec!["f".to_string()],
                created_at: 1_700_000_000,
                updated_at: 1_700_000_000,
                content_hash: format!("h{i}"),
                ..Default::default()
            };
            db.index_note(&note, "main", "facts").await.unwrap();
        }

        let v = handle_list_facts(
            req(serde_json::json!({ "agent_id": "main", "limit": 3, "offset": 0 })),
            db,
        )
        .await
        .result
        .expect("success");

        assert_eq!(v["facts"].as_array().unwrap().len(), 3, "page is capped");
        assert_eq!(v["total"], 7, "total describes the store, not the page");
    }

    #[tokio::test]
    async fn project_notes_follow_the_claimed_agent_and_project_membership() {
        use crate::gateway::caller_identity::CALLER_USER;
        use crate::gateway::protocol::RESOURCE_NOT_FOUND;
        use crate::memory::project_scope::scoped_agent_id;
        use crate::routing::SessionKey;

        let _guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let projects = crate::projects::ProjectStore::shared();
        let room = projects
            .create("memory fixture room", Some("u-notes-member"), None)
            .unwrap();
        let (_scratch, db) = db();
        let fallback = scoped_agent_id("main", &room.id);
        let claimed = scoped_agent_id("scribe", &room.id);
        for partition in [fallback.as_str(), claimed.as_str(), "scribe"] {
            let note = KnowledgeNote {
                title: format!("notes in {partition}"),
                category: "facts".to_string(),
                facts: vec!["synthetic room note".to_string()],
                content_hash: format!("hash-{partition}"),
                ..Default::default()
            };
            db.index_note(&note, partition, "facts").await.unwrap();
        }
        let request = || req(json!({ "project_id": room.id, "default_agent_id": "main" }));
        let read = |user: &str| {
            CALLER_USER.scope(
                Some(user.to_owned()),
                handle_project_memory(request(), db.clone()),
            )
        };
        let default_notes = read("u-notes-member").await.result.unwrap();
        assert_eq!(default_notes["total"], 1);
        assert_eq!(default_notes["facts"][0]["agent_id"], fallback);
        assert!(projects
            .get(&room.id)
            .unwrap()
            .unwrap()
            .current_session_key
            .is_none());

        let key = SessionKey::project_room("scribe", &room.id).to_key_string();
        projects.claim_session_key(&room.id, &key).unwrap();
        let claimed_notes = read("u-notes-member").await.result.unwrap();
        assert_eq!(claimed_notes["total"], 1);
        assert_eq!(claimed_notes["facts"][0]["agent_id"], claimed);
        assert_eq!(
            read("u-notes-outsider").await.error.unwrap().code,
            RESOURCE_NOT_FOUND
        );
    }

    /// tags / link_count / updated_at are already on every NoteIndexEntry the
    /// query returns. They used to be dropped here, which is why the panel had
    /// nothing to show per row beyond a filename.
    #[tokio::test]
    async fn passes_through_tags_link_count_and_updated_at() {
        let (_scratch, db) = db();
        let mut note = KnowledgeNote {
            title: "tagged".to_string(),
            category: "facts".to_string(),
            facts: vec!["f".to_string()],
            created_at: 1_700_000_000,
            updated_at: 1_700_009_999,
            content_hash: "h".to_string(),
            ..Default::default()
        };
        note.tags = vec!["rust".to_string(), "ci".to_string()];
        db.index_note(&note, "main", "facts").await.unwrap();

        let v = handle_list_facts(
            req(serde_json::json!({ "agent_id": "main", "limit": 50, "offset": 0 })),
            db,
        )
        .await
        .result
        .expect("success");

        let row = &v["facts"][0];
        assert_eq!(row["updated_at"], 1_700_009_999_i64);
        let tags: Vec<String> = serde_json::from_value(row["tags"].clone()).unwrap();
        assert_eq!(tags, vec!["rust".to_string(), "ci".to_string()]);
        assert!(row["link_count"].is_u64());
    }

    /// P1 partition isolation, `listFacts` twin of `handle_search`'s test:
    /// a foreign partition reads as empty, not the owner's real facts.
    #[tokio::test]
    async fn foreign_partition_reads_empty_not_the_owners_facts() {
        use crate::gateway::caller_identity::CALLER_USER;

        let (_scratch, db) = db();
        db.index_note(
            &KnowledgeNote {
                title: "alice-secret".to_string(),
                category: "facts".to_string(),
                facts: vec!["f".to_string()],
                created_at: 1_700_000_000,
                updated_at: 1_700_000_000,
                content_hash: "h".to_string(),
                ..Default::default()
            },
            "main__u-alice",
            "facts",
        )
        .await
        .unwrap();

        let r = CALLER_USER
            .scope(Some("u-bob".to_string()), async {
                handle_list_facts(req(serde_json::json!({ "agent_id": "main__u-alice" })), db).await
            })
            .await;
        let v = r.result.expect("success, not an error");
        assert!(v["facts"].as_array().unwrap().is_empty());
        assert_eq!(v["total"], 0);
    }
}

/// The read half of the partition contract, exercised end to end through the
/// handlers rather than through `memory_scope` alone.
///
/// Its own module because the property is cross-cutting — `listFacts`, `search`
/// and `stats` have to agree with each other, and a test that lives inside any
/// one of their modules reads as being about that one handler.
#[cfg(test)]
mod partition_union_tests {
    use super::*;
    use crate::memory::notes::store::NoteStore;
    use crate::memory::notes::KnowledgeNote;
    use crate::memory::store::raw_memory::{RawMemory, RawMemorySource};
    use crate::memory::store::sqlite::SqliteMemoryBackend;
    use crate::sync_primitives::Arc;
    use serde_json::json;

    /// D2, the behavioural half: on a stock loopback install every writer
    /// composes `Personal(u-owner)`, so a reader handed the base persona the
    /// agent picker holds must still find what those writers wrote.
    ///
    /// The runtime twin of `memory_scope`'s source-level census. Both are
    /// needed and neither substitutes for the other: the census proves each
    /// handler still *calls* the resolver, this proves calling it *works* —
    /// the census would stay green if `read_partitions` itself started
    /// returning the bare id.
    ///
    /// Seeded in BOTH partitions so "it found something" cannot pass by reading
    /// only the org tier, which is what these handlers did before.
    #[tokio::test]
    async fn a_scoped_session_lists_the_notes_and_raws_its_own_writes_landed_in() {
        let dir = tempfile::tempdir().unwrap();
        let db: crate::memory::store::MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&dir.path().join("m.db")).unwrap());
        let (_raw_dir, raw_store) = raw_test_store().await;

        for (partition, title) in [("main", "org-tier-note"), ("main__u-alice", "alices-note")] {
            let note = KnowledgeNote {
                title: title.into(),
                category: "wiki".into(),
                facts: vec!["a fact".into()],
                ..Default::default()
            };
            db.index_note(&note, partition, "wiki").await.unwrap();

            let mut raw = RawMemory::new(
                format!("transcript in {partition}"),
                RawMemorySource::Transcript,
            );
            raw.agent_id = partition.into();
            raw_store.insert_raw_memory(&raw).await.unwrap();
        }

        let scope = crate::scope::ScopeAttribution::personal("u-alice");

        // --- memory.listFacts -------------------------------------------------
        let req = JsonRpcRequest::with_id(
            "memory.listFacts",
            Some(json!({ "agent_id": "main", "limit": 50 })),
            json!(1),
        );
        let resp =
            crate::scope::with_scope(Some(scope.clone()), handle_list_facts(req, db.clone())).await;
        assert!(resp.is_success(), "{:?}", resp.error);
        let body = resp.result.unwrap();
        let titles: Vec<String> = body["facts"]
            .as_array()
            .expect("facts array")
            .iter()
            .map(|f| f["path"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(
            titles.iter().any(|p| p.contains("alices-note")),
            "the note the writer actually wrote must be listed; got {titles:?}"
        );
        assert!(
            titles.iter().any(|p| p.contains("org-tier-note")),
            "the org tier stays readable - pre-P1 notes and every unscoped \
             principal's writes live there; got {titles:?}"
        );
        assert_eq!(
            body["total"], 2,
            "`total` sizes the pager, so it must count the same union the list \
             enumerated - a single-partition total paired with a union list is \
             the phantom-page bug with the operands swapped"
        );

        // --- memory.search (raws) ---------------------------------------------
        let req = JsonRpcRequest::with_id(
            "memory.search",
            Some(json!({ "agent_id": "main", "limit": 50 })),
            json!(2),
        );
        let resp =
            crate::scope::with_scope(Some(scope.clone()), handle_search(req, raw_store.clone()))
                .await;
        assert!(resp.is_success(), "{:?}", resp.error);
        let body = resp.result.unwrap();
        assert_eq!(
            body["total"], 2,
            "raws are written through the same composed partition as notes"
        );

        // --- memory.stats ------------------------------------------------------
        let req = JsonRpcRequest::with_id(
            "memory.stats",
            Some(json!({ "agent_id": "main" })),
            json!(3),
        );
        let resp = crate::scope::with_scope(
            Some(scope.clone()),
            handle_stats(req, raw_store.clone(), db.clone()),
        )
        .await;
        assert!(resp.is_success(), "{:?}", resp.error);
        let body = resp.result.unwrap();
        assert_eq!(body["totalFacts"], 2, "stat card must agree with the list");
        assert_eq!(
            body["totalMemories"], 2,
            "stat card must agree with the list"
        );
        // The galaxy cannot represent a union (`NoteNodeDto` has no agent_id),
        // so `graph.query` reads the session's own partition alone - and these
        // two counts label THAT picture, so they are scoped the same way. One
        // note lives there; asserting it pins the asymmetry as deliberate.
        assert_eq!(
            body["totalGraphNodes"], 1,
            "the graph counts describe the galaxy, which is single-partition by \
             construction - see graph/query.rs"
        );
    }

    /// With no ambient scope - internal, cron, A2A - every one of these
    /// handlers is byte-for-byte what it was before D2: exactly the bare id,
    /// nothing unioned in. The change is additive to scoped callers only.
    #[tokio::test]
    async fn an_unscoped_caller_still_sees_exactly_the_partition_it_named() {
        let dir = tempfile::tempdir().unwrap();
        let db: crate::memory::store::MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&dir.path().join("m.db")).unwrap());
        let (_raw_dir, _raw_store) = raw_test_store().await;

        for (partition, title) in [("main", "org-tier-note"), ("main__u-alice", "alices-note")] {
            let note = KnowledgeNote {
                title: title.into(),
                category: "wiki".into(),
                facts: vec!["a fact".into()],
                ..Default::default()
            };
            db.index_note(&note, partition, "wiki").await.unwrap();
        }

        let req = JsonRpcRequest::with_id(
            "memory.listFacts",
            Some(json!({ "agent_id": "main", "limit": 50 })),
            json!(1),
        );
        let resp = handle_list_facts(req, db.clone()).await;
        assert!(resp.is_success(), "{:?}", resp.error);
        let body = resp.result.unwrap();
        assert_eq!(
            body["total"], 1,
            "no scope means no union: alice's partition must not appear"
        );
        assert!(body["facts"][0]["path"]
            .as_str()
            .unwrap_or_default()
            .contains("org-tier-note"));
    }

    /// P1 isolation survives the change: an explicit partition address is
    /// honored verbatim, so naming somebody else's partition is still refused
    /// rather than silently rewritten to the caller's own - which is what
    /// composing a composed id would have done.
    #[tokio::test]
    async fn naming_a_foreign_partition_is_still_refused_not_rewritten() {
        use crate::gateway::caller_identity::CALLER_USER;

        let dir = tempfile::tempdir().unwrap();
        let db: crate::memory::store::MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&dir.path().join("m.db")).unwrap());
        let (_raw_dir, _raw_store) = raw_test_store().await;

        let note = KnowledgeNote {
            title: "alices-note".into(),
            category: "wiki".into(),
            facts: vec!["a fact".into()],
            ..Default::default()
        };
        db.index_note(&note, "main__u-alice", "wiki").await.unwrap();

        let req = JsonRpcRequest::with_id(
            "memory.listFacts",
            Some(json!({ "agent_id": "main__u-alice", "limit": 50 })),
            json!(1),
        );
        let resp = CALLER_USER
            .scope(
                Some("u-bob".to_string()),
                crate::scope::with_scope(
                    Some(crate::scope::ScopeAttribution::personal("u-bob")),
                    handle_list_facts(req, db.clone()),
                ),
            )
            .await;
        assert!(resp.is_success(), "{:?}", resp.error);
        let body = resp.result.unwrap();
        assert_eq!(
            body["total"], 0,
            "bob must not read alice's partition, and must not have his request \
             quietly rewritten into his own either"
        );
    }
}

pub mod sessions;
