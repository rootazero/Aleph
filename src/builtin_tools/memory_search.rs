//! Memory search tool with hybrid retrieval and post-retrieval arbitration
//!
//! Implements `AlephTool` trait for AI agent integration.

use crate::sync_primitives::Arc;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{debug, info};

/// Closed-vocabulary search scope. Replaces the previous three-site
/// `scope == "x"` string match — a new variant now lands in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    All,
    CurrentSession,
    Both,
}

impl Scope {
    fn wants_session_facts(self) -> bool {
        matches!(self, Self::CurrentSession | Self::Both)
    }
    fn wants_long_term(self) -> bool {
        matches!(self, Self::All | Self::Both)
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::All => "all",
            Self::CurrentSession => "current_session",
            Self::Both => "both",
        };
        f.write_str(s)
    }
}

use super::error::ToolError;
use crate::config::types::profile::SmartRecallConfig;
use crate::error::Result;
use crate::memory::context_comptroller::RetrievalResult;
use crate::memory::note_retrieval::NoteFactRetrieval;
use crate::memory::store::raw_memory::RawMemoryStore;
use crate::memory::{
    ComptrollerConfig, ContextComptroller, SqliteMemoryBackend, TokenBudget, DEFAULT_AGENT,
};
use crate::tools::AlephTool;

/// Arguments for `memory_search` tool
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct MemorySearchArgs {
    /// Search query
    pub query: String,
    /// Max results to return (default 10)
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    /// Workspace to search in. If omitted, uses the active workspace from execution context.
    #[serde(default)]
    pub workspace: Option<String>,
    /// Search across multiple specific workspaces (e.g., ["crypto", "health"]).
    /// Takes priority over `workspace` when set.
    #[serde(default)]
    pub workspaces: Option<Vec<String>>,
    /// If true, search across ALL workspaces. Takes highest priority.
    #[serde(default)]
    pub cross_workspace: Option<bool>,
    /// Search scope: "all" (default) searches long-term memory only,
    /// "`current_session`" searches only the current session's compressed summaries,
    /// "both" searches long-term memory and the current session summaries together.
    #[serde(default)]
    pub scope: Option<String>,
}

const fn default_max_results() -> usize {
    10
}

/// A single memory fact result
#[derive(Debug, Clone, Serialize)]
pub struct FactResult {
    pub content: String,
    pub note_type: String,
    /// Caller-facing signal of how strongly the result matched the
    /// query. For the vector leg this is the cosine similarity
    /// (`f.similarity_score`); for the FTS leg this is the rank-
    /// derived pseudo-score (currently `1.0` — FTS rank is tracked
    /// separately in `BM25`, not folded into this field). Two fields
    /// exist because `similarity_score` is reserved for the
    /// vector-only metric so the long-term path can expose a
    /// meaningful value; callers should prefer `similarity_score`
    /// when present and fall back to `confidence` for FTS-only hits.
    pub confidence: f32,
    pub similarity_score: f32,
    pub path: String,
}

/// A single transcript result
#[derive(Debug, Clone, Serialize)]
pub struct TranscriptResult {
    pub user_input: String,
    pub ai_output: String,
    pub context: String,
    pub similarity_score: f32,
}

/// Hard cap on transcript results per search. Transcript chunks run long
/// (up to the indexer's `max_tokens_per_chunk` each), so this is deliberately
/// tighter than the fact-result ceiling.
const MAX_TRANSCRIPT_RESULTS: usize = 5;

/// Per-field char cap for a returned transcript excerpt.
const MAX_TRANSCRIPT_FIELD_CHARS: usize = 1000;

/// Cap `text` at `max_chars` chars, announcing the cut in-band so the model
/// reads a marked excerpt instead of mistaking the cut for the full text.
fn truncate_announced(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars).collect();
    format!("{kept} … [truncated: {total} chars total]")
}

/// Map a stored transcript row back into the tool's result shape.
///
/// The indexer writes `[user]: {u}\n\n[assistant]: {a}` for two-sided turns
/// and bare user text otherwise; a chunked row can cut mid-format, in which
/// case the whole chunk lands in `user_input` unsplit rather than guessed at.
fn raw_transcript_to_result(raw: crate::memory::store::raw_memory::RawMemory) -> TranscriptResult {
    let parsed = raw
        .content
        .strip_prefix("[user]: ")
        .and_then(|rest| rest.split_once("\n\n[assistant]: "))
        .map(|(u, a)| (u.to_string(), a.to_string()));
    let (user_input, ai_output) = parsed.unwrap_or_else(|| (raw.content, String::new()));
    TranscriptResult {
        user_input: truncate_announced(&user_input, MAX_TRANSCRIPT_FIELD_CHARS),
        ai_output: truncate_announced(&ai_output, MAX_TRANSCRIPT_FIELD_CHARS),
        // The row's storage path — carries session + seq provenance.
        context: raw.path.unwrap_or_default(),
        // A substring match carries no graded score; same convention as the
        // session-facts leg's exact-match results.
        similarity_score: 1.0,
    }
}

/// Output from `memory_search` tool
#[derive(Debug, Clone, Serialize)]
pub struct MemorySearchOutput {
    pub facts: Vec<FactResult>,
    pub transcripts: Vec<TranscriptResult>,
    pub query: String,
    pub tokens_saved: usize,
    pub path_clusters: Vec<PathCluster>,
    /// Cross-workspace results from Smart Recall Phase 2 (empty if not triggered)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cross_workspace: Vec<CrossWorkspaceFact>,
    /// Whether Smart Recall Phase 2 was triggered
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub smart_recall_triggered: bool,
    /// How many requested memory partitions this caller could not read.
    ///
    /// Reported because a silently narrowed search is worse than a refused
    /// one: the model asked to "search everything", got fewer results, and has
    /// no way to tell "nothing matched" from "you were not shown it" — so it
    /// confidently reports absence. Omitted when zero, which is every
    /// single-user install and every unrestricted caller.
    #[serde(skip_serializing_if = "is_zero")]
    pub partitions_filtered: usize,
}

/// `skip_serializing_if` for [`MemorySearchOutput::partitions_filtered`] — a
/// named fn because `serde` takes a PATH, not a closure.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A cross-workspace fact returned by Smart Recall Phase 2.
#[derive(Debug, Clone, Serialize)]
pub struct CrossWorkspaceFact {
    pub content: String,
    pub source_workspace: String,
    pub relevance_score: f32,
}

/// A cluster of facts under the same VFS path
#[derive(Debug, Clone, Serialize)]
pub struct PathCluster {
    pub path: String,
    pub fact_count: usize,
    pub top_score: f32,
}

/// Group facts by path, returning clusters where count >= threshold
fn cluster_facts_by_path(facts: &[FactResult], threshold: usize) -> Vec<PathCluster> {
    use std::collections::HashMap;

    let mut groups: HashMap<&str, (usize, f32)> = HashMap::new();
    for fact in facts {
        if fact.path.is_empty() {
            continue;
        }
        let entry = groups.entry(&fact.path).or_insert((0, 0.0));
        entry.0 += 1;
        if fact.similarity_score > entry.1 {
            entry.1 = fact.similarity_score;
        }
    }

    groups
        .into_iter()
        .filter(|(_, (count, _))| *count >= threshold)
        .map(|(path, (count, top_score))| PathCluster {
            path: path.to_string(),
            fact_count: count,
            top_score,
        })
        .collect()
}

/// Where note corpora live, with the temp-dir fallback this file used to spell
/// out three times.
///
/// One spelling because the two fan-outs and the constructor must agree about
/// which directory they are enumerating: a narrowing computed over one
/// directory and applied to a listing of another is a filter that silently
/// admits everything.
///
/// Test-only: the production tool receives its note directory from the
/// factory (`src/builtin_tools/runtime.rs`) and never resolves it here.
#[cfg(test)]
fn note_memory_dir() -> std::path::PathBuf {
    crate::utils::paths::get_note_memory_dir().unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("aleph")
            .join("memory")
            .join("note")
    })
}

/// Memory search tool with hybrid retrieval
pub struct MemorySearchTool {
    raw_store: Arc<dyn RawMemoryStore>,
    note_retrieval: Arc<NoteFactRetrieval<SqliteMemoryBackend>>,
    note_memory_dir: std::path::PathBuf,
    comptroller: Arc<ContextComptroller>,
    /// Shared default workspace ID, written per-request by the execution engine
    /// (`execute.rs`) from the session's agent id.
    /// Falls back to `DEFAULT_AGENT` ("main") when not set.
    default_workspace: Arc<RwLock<String>>,
    /// Shared session key for the current session, set by the execution engine.
    /// Used to scope "`current_session`" searches to the active session's summaries.
    default_session_key: Arc<RwLock<String>>,
    /// Per-agent smart recall configs, keyed by agent id and written by the
    /// execution engine at run start. A map (not a single slot) so concurrent
    /// runs of different agents each write their own entry instead of racing
    /// on one process-global value.
    smart_recall_config: Arc<RwLock<std::collections::HashMap<String, SmartRecallConfig>>>,
    /// Mirror of `MemoryConfig.project_scoped` — session raw chunks are written
    /// under the resolved (optionally project-scoped) agent id, so the
    /// `current_session` scope must derive the same id when reading.
    project_scoped: bool,
}

impl MemorySearchTool {
    /// Tool identifier
    pub const NAME: &'static str = "memory_search";

    /// Tool description for AI prompt
    pub const DESCRIPTION: &'static str =
        "Search personal memory for relevant facts and conversation history. \
        Returns both compressed facts and raw transcripts with redundancy elimination. \
        By default searches the active workspace. Use 'workspaces' to search specific workspaces, \
        or 'cross_workspace: true' to search all workspaces. \
        Use 'scope' to control what is searched: 'all' (default, long-term memory only), \
        'current_session' (only this session's compressed summaries), \
        or 'both' (long-term memory plus current session summaries).";

    // A `similarity_threshold` parameter (and the `[memory]` config key that
    // fed it) used to arrive here as a documented no-op. It was cut, not
    // wired: `NoteFactRetrieval` ranks on RRF-fused rank scores (or
    // rank-derived FTS scores), which carry no honest "similarity in [0,1]"
    // dimension for such a gate to act on.

    /// Create a new `MemorySearchTool` from an already-built retrieval.
    ///
    /// The production wiring lives in `src/builtin_tools/runtime.rs`: the
    /// rerank / scoring / expansion config is applied to the
    /// `NoteFactRetrieval` there, and the tool is built from it. A second
    /// constructor that took the same config was cut: it had no production
    /// caller, so the two faces of "build a memory search tool" could drift
    /// without anything noticing.
    pub(crate) fn from_retrieval(
        raw_store: Arc<dyn RawMemoryStore>,
        note_retrieval: Arc<NoteFactRetrieval<SqliteMemoryBackend>>,
        note_memory_dir: std::path::PathBuf,
    ) -> Self {
        let comptroller_config = ComptrollerConfig::default();
        let comptroller = Arc::new(ContextComptroller::new(comptroller_config));

        Self {
            raw_store,
            note_retrieval,
            note_memory_dir,
            comptroller,
            default_workspace: Arc::new(RwLock::new(DEFAULT_AGENT.to_string())),
            default_session_key: Arc::new(RwLock::new(String::new())),
            smart_recall_config: Arc::new(RwLock::new(std::collections::HashMap::new())),
            project_scoped: false,
        }
    }

    pub(crate) fn with_runtime_settings(
        mut self,
        settings: crate::memory::runtime::MemorySearchSettings,
    ) -> Self {
        self.default_workspace = settings.workspace;
        self.default_session_key = settings.session_key;
        self.smart_recall_config = settings.smart_recall;
        self
    }

    /// Enable per-project scoping for the `current_session` raw-chunk reads,
    /// mirroring `MemoryConfig.project_scoped` (same convention as
    /// `note_manage`'s `with_project_scoping`).
    #[must_use]
    pub const fn with_project_scoping(mut self, enabled: bool) -> Self {
        self.project_scoped = enabled;
        self
    }

    /// Get a shared handle to the default workspace setting.
    ///
    /// The execution engine can update this value when the active workspace changes,
    /// so that tool calls without an explicit `workspace` arg use the correct workspace.
    #[must_use]
    pub fn default_workspace_handle(&self) -> Arc<RwLock<String>> {
        Arc::clone(&self.default_workspace)
    }

    /// Get a shared handle to the current session key.
    ///
    /// The execution engine writes the active session's key string here after
    /// session resolution. Used by `scope="current_session`" to filter `SQLite`
    /// facts under `aleph://session/{session_key}/`.
    #[must_use]
    pub fn default_session_key_handle(&self) -> Arc<RwLock<String>> {
        Arc::clone(&self.default_session_key)
    }

    /// Get a shared handle to the per-agent smart recall configs.
    ///
    /// The execution engine writes the running agent's profile
    /// `SmartRecallConfig` under that agent's id after workspace resolution
    /// (absent key = smart recall disabled for that agent).
    #[must_use]
    pub fn smart_recall_config_handle(
        &self,
    ) -> Arc<RwLock<std::collections::HashMap<String, SmartRecallConfig>>> {
        Arc::clone(&self.smart_recall_config)
    }

    /// Execute memory search (internal implementation)
    async fn call_impl(
        &self,
        mut args: MemorySearchArgs,
    ) -> std::result::Result<MemorySearchOutput, ToolError> {
        use super::{notify_tool_result, notify_tool_start};

        use crate::gateway::agent_env::AgentEnvFilter;
        use crate::gateway::handoff::guard::MemorySources;

        // Resolve search scope: "all" (default), "current_session", or "both".
        // The previous shape silently treated any other string as "all" (both
        // string-comparison branches evaluated false → empty result) — the
        // closed-vocabulary string-match across three sites was drift-prone
        // and a typo would land a query in a "looks like nothing matched"
        // state instead of an actionable error.
        let scope = match args.scope.as_deref().unwrap_or("all") {
            "all" => Scope::All,
            "current_session" => Scope::CurrentSession,
            "both" => Scope::Both,
            other => {
                return Err(ToolError::InvalidArgs(format!(
                    "memory_search: unknown scope '{other}'; expected one of: all, current_session, both"
                )));
            }
        };

        // Resolve workspace filter with priority:
        // cross_workspace: true → All
        // workspaces: [...] → Multiple
        // workspace: "x" → Single
        // default → Single (active workspace)
        //
        // Per-run truth first: the shared workspace handle is process-global
        // and rewritten at every run start, so a concurrent run of another
        // agent can overwrite it mid-turn and this search would read the
        // wrong agent's workspace. The task-local is scoped per tool call by
        // the dispatch chokepoint and cannot race. When the task-local is
        // absent (cron / tests / direct RPC), fall back to the boot default
        // (constructor sets `DEFAULT_AGENT = "main"`) instead of reading the
        // shared handle — the shared handle is process-global state and a
        // long-running search triggered outside any turn can race against the
        // next request's workspace write.
        let default_ws = match crate::tools::turn_context::current_agent_id() {
            Some(agent_id) => agent_id,
            None => DEFAULT_AGENT.to_string(),
        };
        // The partitions an un-argumented search reads: the session's own
        // scope composed onto the base persona, unioned with the org tier.
        // See the `else` branch below for why the bare persona was wrong.
        let default_read_ids = crate::memory::project_scope::session_read_ids(
            &default_ws,
            self.project_scoped,
            crate::projects::current_project_root().as_deref(),
        );
        // All three workspace arguments are MODEL-supplied and name a memory
        // partition directly, which is the same caller-supplied id the gateway
        // gates at ~20 sites with `visibility::partition_visible`. The tool
        // face gated none of them: `cross_workspace: true` reached
        // `list_note_corpora`, i.e. literally every partition on disk
        // (`main`, `main__u-alice`, `main__p-room`, …), and a named
        // `workspace: "main__u-alice"` was accepted verbatim.
        //
        // The actor is `visibility::ambient_actor()`, NOT
        // `visible_owner_filter()` and NOT `scope::ambient_owner()`. Both of
        // the rejected resolvers are wrong in the same direction but for
        // different reasons, and each is wrong on exactly one surface:
        //
        // - `visible_owner_filter()` reads `CALLER_USER`, dead inside a
        //   spawned run, so it is silently always-true for every tool call.
        // - `ambient_owner()` falls back to the run's scope owner, and in a
        //   project ROOM that names the room's CREATOR — identically for
        //   every member. Bob searching from inside Alice's room would resolve
        //   to `u-alice` and get `main__u-alice` (her PERSONAL corpus) admitted
        //   while his own `main__u-bob` was filtered out.
        //
        // `ambient_actor()` prefers this turn's speaker inside a room and is
        // byte-identical to `ambient_owner()` everywhere else
        // (`scope::room_author` returns `None` unless the scope is
        // `Project(_)`). `None` (cron / A2A / tests) stays unrestricted,
        // matching every sibling predicate.
        let actor = crate::gateway::visibility::ambient_actor();
        let admits = |id: &str| {
            crate::memory::project_scope::search_matches_directory(id, &default_read_ids)
                && crate::gateway::visibility::partition_visible_to(id, actor.as_deref())
        };

        let mut filtered_out = 0usize;
        let workspace_filter = if args.cross_workspace.unwrap_or(false) {
            // One arm, not two. This used to branch on the actor —
            // `None => AgentEnvFilter::All` for the unrestricted caller (cron /
            // A2A / tests), enumerate-and-filter for a scoped one — but
            // `partition_visible_to(_, None)` admits everything, so the filtered
            // enumeration IS the whole-disk fan-out when the actor is absent.
            // The branch was two spellings of one answer, and it was the second
            // spelling that let `AgentEnvFilter::All` reach a
            // `retrieve_all_agents` the narrowing does not pass through.
            //
            // Resolved HERE so there is one decision point rather than a second
            // copy of the predicate inside the retrieval fan-out — the property
            // this comment has always claimed, now true of both fan-outs.
            let all = crate::memory::project_scope::list_note_corpora(&self.note_memory_dir);
            let kept: Vec<String> = all.iter().filter(|id| admits(id)).cloned().collect();
            filtered_out = all.len() - kept.len();
            AgentEnvFilter::Multiple(kept)
        } else if let Some(ref wss) = args.workspaces {
            let kept: Vec<String> = wss.iter().filter(|w| admits(w)).cloned().collect();
            filtered_out = wss.len() - kept.len();
            AgentEnvFilter::Multiple(kept)
        } else if let Some(ws) = args.workspace.as_deref() {
            if admits(ws) {
                AgentEnvFilter::Single(ws.to_string())
            } else {
                filtered_out = 1;
                // Fall back to the caller's OWN default rather than erroring:
                // a refusal that names the partition confirms it exists.
                AgentEnvFilter::Multiple(default_read_ids.clone())
            }
        } else {
            // No `workspace` argument — the call the model actually makes, and
            // the one that was broken on a STOCK SINGLE-USER install.
            //
            // Every writer composes the session's scope
            // (`project_scope::session_write_id`, converged for the tool face
            // on `caller_memory_partition`), and a zero-config loopback Panel
            // session resolves to `Personal(u-owner)` — so notes land in
            // `main__u-owner` while this reader searched the bare `main`.
            // "Search my notes" answered "nothing found" about notes written
            // minutes earlier in the same conversation. Round-3 ② fixed nine
            // readers on exactly this argument and did not reach the flagship
            // one, because its census is a seven-name literal list that does
            // not contain `memory_search`.
            //
            // `session_read_ids` rather than `session_write_id` because this is
            // the READ contract: a scoped session unions `[org, its own
            // partition]`, which is what keeps shared org notes reachable from
            // inside a personal or room scope. Outside any scope it is exactly
            // `[base]` — byte-identical to what this branch did before.
            AgentEnvFilter::Multiple(default_read_ids.clone())
        };

        // For logging and path lookups, extract a primary workspace name
        let workspace_label = match &workspace_filter {
            AgentEnvFilter::Single(ws) => ws.clone(),
            AgentEnvFilter::Multiple(wss) => format!("[{}]", wss.join(", ")),
            AgentEnvFilter::All => "ALL".to_string(),
        };

        // Notify tool start
        let args_summary = format!("记忆搜索: {}", args.query);
        notify_tool_start(Self::NAME, &args_summary);

        // Defence in depth (audit-2026-08-26 BTT-2): `max_results` is
        // LLM-supplied and the sister retrieval tools (`recall_context`,
        // `recall_events`, `ctx_search`, `session_search`, `channel_directory`)
        // already clamp at this layer. Without a clamp here, `usize::MAX`
        // makes every `retrieve` / `retrieve_multi_agent` call below (and
        // the session-raw branch above) hand back the entire result set,
        // which the model then has to truncate — paying the full memory
        // cost either way. Same ceiling as `recall_events` (`20`).
        const MAX_MEMORY_SEARCH_RESULTS: usize = 50; // matches recall_context default range
        if args.max_results > MAX_MEMORY_SEARCH_RESULTS {
            tracing::warn!(
                original = args.max_results,
                clamped_to = MAX_MEMORY_SEARCH_RESULTS,
                "memory_search: max_results above ceiling, clamping"
            );
            args.max_results = MAX_MEMORY_SEARCH_RESULTS;
        }

        info!(query = %args.query, max_results = args.max_results, workspace = %workspace_label, scope = %scope, "Executing memory search");

        // Step 1: Session-local search.
        //
        // When scope is "current_session" or "both", query raw_memories for
        // records stored under the active session's path prefix.
        // This restores the search path that was gutted when the facts table
        // was removed (Task 24); session data now lives in raw_memories.
        let session_key =
            crate::tools::turn_context::current_session_key().unwrap_or_else(|| "main".into());
        let restricted = crate::gateway::handoff::guard::restricted_memory_chat(&session_key).await;
        if restricted.is_some() && scope == Scope::CurrentSession {
            return Err(ToolError::Execution(
                crate::gateway::handoff::guard::RAW_HISTORY_DENIED.into(),
            ));
        }
        let session_facts: Vec<FactResult> = if scope.wants_session_facts() && restricted.is_none()
        {
            if session_key.is_empty() {
                Vec::new()
            } else {
                // Session-local raw chunks are written under the session's
                // *resolved* agent id (session_compactor::store_raw_chunk —
                // the id post_turn_compress resolves via project_scope). The
                // session key encodes the owning agent, so parse it rather
                // than trusting the workspace handle (never populated at
                // runtime) or the process-global agent handle (racy across
                // concurrent runs).
                let base_agent =
                    crate::routing::session_key::SessionKey::from_key_string(&session_key)
                        .map_or_else(|| "default".to_string(), |k| k.agent_id().to_string());
                let agent_id = crate::memory::project_scope::session_write_id(
                    &base_agent,
                    self.project_scoped,
                    crate::projects::current_project_root().as_deref(),
                );
                let agent_id = agent_id.as_str();
                let path_prefix = format!("aleph://session/{session_key}/");
                // Saturate: max_results is LLM-supplied and unclamped, so a
                // huge value must not overflow-panic in debug builds.
                let fetch_limit = args.max_results.saturating_mul(2);
                let raws = self
                    .raw_store
                    .get_raw_by_path_prefix(&path_prefix, agent_id, fetch_limit)
                    .await
                    .map_err(|e| {
                        ToolError::Execution(format!("Session raw fact lookup failed: {e}"))
                    })?;

                let query_lower = args.query.to_lowercase();
                raws.into_iter()
                    .filter(|r| r.content.to_lowercase().contains(&query_lower))
                    // Session-raw facts without a source path can't be acted on —
                    // emitting an empty path makes the LLM treat it as a valid
                    // file reference and try to read it.
                    .filter(|r| r.path.is_some())
                    .take(args.max_results)
                    .map(|raw| FactResult {
                        content: raw.content,
                        note_type: raw.source.as_str().to_string(),
                        confidence: 1.0,
                        similarity_score: 1.0,
                        path: raw.path.unwrap_or_default(),
                    })
                    .collect()
            }
        } else {
            Vec::new()
        };

        // Step 2: Long-term memory retrieval (when scope is "all" or "both")
        let (
            long_term_facts,
            long_term_transcripts,
            cross_workspace_results,
            recall_triggered,
            tokens_saved,
        ) = if scope.wants_long_term() {
            // Determine if Smart Recall should be used:
            // Only for single-workspace queries where user didn't explicitly request cross-workspace.
            // Keyed by the running agent's id (default_ws, resolved above from
            // the per-run task-local) so a concurrent run of another agent —
            // which writes its own map entry — cannot swap the profile mid-turn.
            let smart_recall_cfg: Option<SmartRecallConfig> = self
                .smart_recall_config
                .read()
                .await
                .get(&default_ws)
                .cloned();
            let use_smart_recall = matches!(&workspace_filter, AgentEnvFilter::Single(_))
                && args.cross_workspace.is_none()
                && args.workspaces.is_none()
                && smart_recall_cfg.as_ref().is_some_and(|c| c.enabled);

            let (retrieval_result, cross_ws, triggered) = if use_smart_recall {
                // Smart recall: search primary workspace first, then expand to all agents
                // if primary results are sparse. Uses NoteFactRetrieval multi-agent path.
                let primary_ws = match &workspace_filter {
                    AgentEnvFilter::Single(ws) => ws.clone(),
                    _ => unreachable!(),
                };
                let config = smart_recall_cfg.as_ref().ok_or_else(|| {
                    ToolError::Execution("Smart recall config disappeared".into())
                })?;
                let threshold = config.min_primary_results;
                let max_cross = config.max_cross_results;
                debug!(workspace = %workspace_label, "Performing Smart Recall retrieval via NoteFactRetrieval");

                // Phase 1: primary workspace
                let primary_scored = self
                    .note_retrieval
                    .retrieve(&args.query, &primary_ws, args.max_results)
                    .await
                    .map_err(|e| {
                        ToolError::Execution(format!("Smart recall phase 1 failed: {e}"))
                    })?;

                let recall_triggered = primary_scored.len() < threshold;

                // Phase 2: cross-workspace expansion when primary results are sparse
                let cross_scored = if recall_triggered {
                    info!(
                        primary_count = primary_scored.len(),
                        threshold = threshold,
                        "Smart Recall Phase 2 triggered — expanding to all agents"
                    );
                    let memory_dir = &self.note_memory_dir;
                    // The SECOND fan-out, and the one the narrowing above never
                    // reached. `retrieve_all_agents` is `list_note_corpora`
                    // over the whole memory directory, so a sparse primary
                    // result silently widened the search to every `main__u-*`
                    // and `main__p-*` corpus on disk and returned other
                    // people's note content to the model as
                    // `CrossWorkspaceFact`.
                    //
                    // The comment 200 lines up says the actor is "resolved HERE
                    // so there is one decision point rather than a second copy
                    // of the predicate inside the retrieval fan-out" — this is
                    // the fan-out that decision point did not reach. Narrowing
                    // it with the SAME `admits` closure keeps that true rather
                    // than adding the second copy.
                    //
                    // Directory narrowing applies to smart recall as well.
                    let visible: Vec<String> =
                        crate::memory::project_scope::list_note_corpora(memory_dir)
                            .into_iter()
                            .filter(|id| admits(id))
                            .collect();
                    self.note_retrieval
                        .retrieve_multi_agent(&args.query, &visible, args.max_results)
                        .await
                        .map_err(|e| {
                            ToolError::Execution(format!("Smart recall phase 2 failed: {e}"))
                        })?
                } else {
                    Vec::new()
                };

                // Merge primary + cross results, deduplicate by path
                let mut seen_paths = std::collections::HashSet::new();
                let mut merged_facts = Vec::new();
                for sf in primary_scored.iter().chain(cross_scored.iter()) {
                    if seen_paths.insert(sf.fact.path.clone()) {
                        let mut fact = sf.fact.clone();
                        fact.similarity_score = Some(sf.score);
                        merged_facts.push(fact);
                    }
                }

                // Build cross_workspace vec from the expansion results (capped at max_cross)
                let cross_ws: Vec<CrossWorkspaceFact> = if recall_triggered {
                    cross_scored
                        .iter()
                        .filter(|sf| !primary_scored.iter().any(|p| p.fact.path == sf.fact.path))
                        .take(max_cross)
                        .map(|sf| CrossWorkspaceFact {
                            content: sf.fact.content.clone(),
                            source_workspace: sf.fact.agent.clone(),
                            relevance_score: sf.score,
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                if recall_triggered {
                    info!(
                        cross_count = cross_ws.len(),
                        "Smart Recall Phase 2 returned cross-workspace results"
                    );
                }

                let result = RetrievalResult {
                    facts: merged_facts,
                };
                (result, cross_ws, recall_triggered)
            } else {
                // Use NoteFactRetrieval for primary long-term recall, routing
                // each filter variant to its matching retrieval method. A
                // `Multiple`/`All` filter must fan out across agents — collapsing
                // it into the bracketed `workspace_label` (e.g. "[crypto, health]"
                // / "ALL") and calling single-agent `retrieve` searched a
                // non-existent agent and returned nothing.
                debug!(workspace = %workspace_label, "Performing note-based retrieval");
                let scored = match &workspace_filter {
                    AgentEnvFilter::Single(ws) => self
                        .note_retrieval
                        .retrieve(&args.query, ws, args.max_results)
                        .await
                        .map_err(|e| ToolError::Execution(format!("Note retrieval failed: {e}")))?,
                    AgentEnvFilter::Multiple(wss) => self
                        .note_retrieval
                        .retrieve_multi_agent(&args.query, wss, args.max_results)
                        .await
                        .map_err(|e| {
                            ToolError::Execution(format!("Multi-workspace retrieval failed: {e}"))
                        })?,
                    // No longer constructed above — the `cross_workspace` branch
                    // enumerates and filters, which for an unrestricted actor is
                    // the same set. The arm stays because `AgentEnvFilter` is a
                    // shared enum, and it goes through the SAME enumeration so
                    // there is no second path into the corpora on disk.
                    AgentEnvFilter::All => self
                        .note_retrieval
                        .retrieve_multi_agent(
                            &args.query,
                            &crate::memory::project_scope::list_note_corpora(&self.note_memory_dir),
                            args.max_results,
                        )
                        .await
                        .map_err(|e| {
                            ToolError::Execution(format!("Cross-workspace retrieval failed: {e}"))
                        })?,
                };
                // Convert Vec<ScoredFact> → RetrievalResult for the comptroller pipeline.
                let facts = scored
                    .into_iter()
                    .map(|sf| {
                        let mut fact = sf.fact;
                        fact.similarity_score = Some(sf.score);
                        fact
                    })
                    .collect();
                let result = RetrievalResult { facts };
                (result, Vec::new(), false)
            };

            debug!(
                facts_count = retrieval_result.facts.len(),
                "Long-term retrieval completed"
            );

            // Post-retrieval arbitration
            debug!("Performing post-retrieval arbitration");
            let budget = TokenBudget::new(100000); // Large budget for MVP
            let arbitrated = self.comptroller.arbitrate(retrieval_result, budget);

            info!(
                facts = arbitrated.facts.len(),
                tokens_saved = arbitrated.tokens_saved,
                "Arbitration completed"
            );

            let facts: Vec<FactResult> = arbitrated
                .facts
                .into_iter()
                .map(|f| FactResult {
                    content: f.content,
                    note_type: format!("{:?}", f.note_type),
                    confidence: f.similarity_score.unwrap_or(0.0),
                    similarity_score: f.similarity_score.unwrap_or(0.0),
                    path: f.path,
                })
                .collect();

            // Transcripts leg — substring recall over the rows
            // `TranscriptIndexer` writes under `TRANSCRIPT_PATH_PREFIX`.
            // Reads the same admits-narrowed partitions as the facts leg so
            // there is no second visibility decision point, and the store
            // query is agent-scoped SQL-side — one caller's search cannot
            // return another agent's conversation rows.
            let transcript_agents: Vec<String> = match &workspace_filter {
                AgentEnvFilter::Single(ws) => vec![ws.clone()],
                AgentEnvFilter::Multiple(wss) => wss.clone(),
                // Not constructed above (see the facts-leg `All` arm); kept
                // total over the shared enum. Falls back to the caller's own
                // read partitions rather than enumerating the disk.
                AgentEnvFilter::All => default_read_ids.clone(),
            };
            let transcript_cap = args.max_results.min(MAX_TRANSCRIPT_RESULTS);
            let mut revoked = std::collections::HashSet::new();
            let transcripts = loop {
                let mut candidates = Vec::with_capacity(transcript_cap);
                for agent in &transcript_agents {
                    let remaining = transcript_cap - candidates.len();
                    if remaining == 0 {
                        break;
                    }
                    let mut window = remaining;
                    loop {
                        let prefix = crate::memory::transcript_indexer::TRANSCRIPT_PATH_PREFIX;
                        let raws = self
                            .raw_store
                            .search_raw_by_path_prefix(prefix, agent, &args.query, window)
                            .await
                            .map_err(|e| {
                                ToolError::Execution(format!("Transcript recall failed: {e}"))
                            })?;
                        let exhausted = raws.len() < window;
                        let mut sources = MemorySources::current();
                        let mut allowed = Vec::with_capacity(remaining);
                        for raw in raws {
                            let path_key = raw.path.as_deref().and_then(|path| {
                                path.strip_prefix(prefix)?
                                    .rsplit_once('/')
                                    .map(|(key, _)| key)
                            });
                            let Some(source) = raw.session_id.as_deref().or(path_key) else {
                                continue;
                            };
                            if path_key.is_some_and(|key| key != source)
                                || restricted
                                    .as_deref()
                                    .is_some_and(|chat| source == chat || source == session_key)
                                || revoked.contains(source)
                                || !sources.allows(source).await
                            {
                                continue;
                            }
                            allowed.push((source.to_owned(), raw_transcript_to_result(raw)));
                            if allowed.len() == remaining {
                                break;
                            }
                        }
                        #[cfg(test)]
                        tests::pause_after_first_transcript_window().await;
                        if exhausted || allowed.len() == remaining || window == usize::MAX {
                            candidates.extend(allowed);
                            break;
                        }
                        window = window.saturating_mul(2);
                    }
                }
                let mut current = MemorySources::current();
                let count = candidates.len();
                let mut visible = Vec::with_capacity(count);
                for (source, transcript) in candidates {
                    if current.allows(&source).await {
                        visible.push(transcript);
                    } else {
                        revoked.insert(source);
                    }
                }
                if visible.len() == count {
                    break visible;
                }
            };

            (
                facts,
                transcripts,
                cross_ws,
                triggered,
                arbitrated.tokens_saved,
            )
        } else {
            // Scope::CurrentSession — skip long-term retrieval entirely
            (Vec::new(), Vec::new(), Vec::new(), false, 0)
        };

        // Merge session facts with long-term facts
        let mut facts = session_facts;
        facts.extend(long_term_facts);
        let transcripts = long_term_transcripts;

        // Step 3: Compute path clusters.
        // L1 overview loading is DEPRECATED after the notes migration; the
        // facts-table `get_by_path` lookup has been removed.
        let path_clusters = cluster_facts_by_path(&facts, 3);

        // Notify success
        let cross_suffix = if !cross_workspace_results.is_empty() {
            format!(", {} 条跨域回忆", cross_workspace_results.len())
        } else {
            String::new()
        };
        let result_summary = format!(
            "找到 {} 条事实, {} 条对话记录{} (节省 {} tokens)",
            facts.len(),
            transcripts.len(),
            cross_suffix,
            tokens_saved
        );
        notify_tool_result(Self::NAME, &result_summary, true);

        Ok(MemorySearchOutput {
            facts,
            transcripts,
            query: args.query,
            tokens_saved,
            path_clusters,
            cross_workspace: cross_workspace_results,
            smart_recall_triggered: recall_triggered,
            partitions_filtered: filtered_out,
        })
    }
}

impl Clone for MemorySearchTool {
    fn clone(&self) -> Self {
        Self {
            raw_store: self.raw_store.clone(),
            note_retrieval: self.note_retrieval.clone(),
            note_memory_dir: self.note_memory_dir.clone(),
            comptroller: self.comptroller.clone(),
            default_workspace: self.default_workspace.clone(),
            default_session_key: self.default_session_key.clone(),
            smart_recall_config: self.smart_recall_config.clone(),
            project_scoped: self.project_scoped,
        }
    }
}

/// Implementation of `AlephTool` trait for `MemorySearchTool`
#[async_trait]
impl AlephTool for MemorySearchTool {
    const NAME: &'static str = "memory_search";
    const DESCRIPTION: &'static str = Self::DESCRIPTION;

    fn services() -> Vec<aleph_slot_api::capability::Service> {
        vec![crate::memory::runtime::required_service()]
    }

    type Args = MemorySearchArgs;
    type Output = MemorySearchOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        self.call_impl(args).await.map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::notes::NoteIndexer;
    use crate::memory::store::markdown::MarkdownSessionStore;
    use crate::memory::store::MemoryBackend;
    use crate::memory::EmbeddingProvider;

    /// The flagship reader must compose the session's scope, and its second
    /// fan-out must reuse the narrowing the first one computed.
    ///
    /// Source-level for the same reason `every_memory_dispatch_arm_composes_the_partition`
    /// is: the failure is silent in both directions. A reader pointed at the
    /// bare persona finds an empty directory and honestly reports it as empty
    /// ("no notes" about notes written minutes ago), and a fan-out that skips
    /// the actor filter returns other people's notes with no error anywhere.
    /// No test that builds this tool with a base id and asserts against that
    /// same base id can cross either seam.
    ///
    /// This lives here rather than in that census because `memory_search`
    /// composes INTERNALLY — nothing hands it a resolved partition — so the
    /// census's shape (scan a dispatch arm for `caller_memory_partition`) is
    /// structurally unable to ask about it. Which is exactly why it was never
    /// asked: that census is a seven-name literal list, and a whitelist only
    /// covers the world of the day it was written.
    #[test]
    fn the_reader_composes_its_default_scope_and_narrows_both_fan_outs() {
        let src = include_str!("memory_search.rs");
        // Comments stripped before the negative assertion, or the paragraph
        // *explaining* why `retrieve_all_agents` is wrong satisfies the check
        // that it is gone. `gateway/CLAUDE.md` records the mirror of this: a
        // severed wire whose only remaining reference is the comment claiming
        // it is wired. A name in prose is not a call site in either direction.
        let code = crate::utils::source_scan::strip_comment_lines(
            &crate::utils::source_scan::production_prefix(src),
        );

        assert!(
            code.contains("session_read_ids"),
            "an un-argumented `memory_search` must read the partitions the \
             writers wrote to (`project_scope::session_read_ids`), not the bare \
             persona. A zero-config loopback session already resolves to \
             `Personal(u-owner)`, so the bare persona is wrong on a stock \
             single-user install, not only in a multi-user one."
        );
        assert!(
            !code.contains("retrieve_all_agents"),
            "Smart Recall's phase-2 expansion must go through \
             `retrieve_multi_agent` with the corpora this caller may see. \
             `retrieve_all_agents` is `list_note_corpora` over the whole memory \
             directory, so a sparse primary result silently widened the search \
             to every other principal's notes and returned their content to the \
             model as `CrossWorkspaceFact`."
        );
    }

    /// Build the tool against a temp `ALEPH_HOME` + temp sqlite backend.
    /// Caller must hold `ALEPH_HOME_TEST_GUARD` for the env override.
    fn build_tool_on(db: &MemoryBackend, raw_store: Arc<dyn RawMemoryStore>) -> MemorySearchTool {
        let embedder: Arc<dyn EmbeddingProvider> = Arc::new(
            crate::memory::embedding_provider::tests::MockEmbeddingProvider::new(
                1024,
                "mock-model",
            ),
        );
        // Built the way the production factory builds it
        // (`src/builtin_tools/runtime.rs`): the retrieval carries the
        // embedder, the tool is assembled from the retrieval.
        let memory_dir = note_memory_dir();
        let note_indexer = Arc::new(NoteIndexer::new(memory_dir.clone(), db.clone()));
        let retrieval = NoteFactRetrieval::new(note_indexer, embedder);
        MemorySearchTool::from_retrieval(raw_store, Arc::new(retrieval), memory_dir)
    }

    fn default_args(query: &str) -> MemorySearchArgs {
        MemorySearchArgs {
            query: query.to_string(),
            max_results: 10,
            workspace: None,
            workspaces: None,
            cross_workspace: None,
            scope: None,
        }
    }

    tokio::task_local! {
        static FIRST_WINDOW: std::cell::Cell<Option<Arc<tokio::sync::Barrier>>>;
    }

    pub(super) async fn pause_after_first_transcript_window() {
        if let Ok(Some(barrier)) = FIRST_WINDOW.try_with(std::cell::Cell::take) {
            barrier.wait().await;
            barrier.wait().await;
        }
    }

    #[tokio::test]
    async fn handoff_transcript_search_refills_after_a_source_switch() {
        use crate::gateway::handoff::guard::MEMORY_SESSIONS;
        use crate::gateway::router::{DesktopChat, SessionKey};
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        use crate::gateway::session_store::SessionStore;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        for needs_expansion in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let db: MemoryBackend =
                Arc::new(SqliteMemoryBackend::new(&root.path().join("mem.db")).unwrap());
            let raw = Arc::new(MarkdownSessionStore::new(root.path()).await.unwrap());
            let sessions: Arc<dyn SessionStore> = Arc::new(
                FileSessionStore::new(FileSessionStoreConfig {
                    base_dir: root.path().join("sessions"),
                    ..Default::default()
                })
                .unwrap(),
            );
            let tool = build_tool_on(&db, raw.clone());
            let indexer = crate::memory::transcript_indexer::TranscriptIndexer::new(raw);
            let search = async {
                let create = || async {
                    sessions
                        .create_desktop_chat(DesktopChat::new("main").unwrap())
                        .await
                        .unwrap()
                        .to_key_string()
                };
                let source = create().await;
                let other = create().await;
                let denied = SessionKey::desktop_chat("main", "missing").to_key_string();
                let mut rows = vec![(&other, "older"), (&other, "newer"), (&source, "X2")];
                if needs_expansion {
                    rows.push((&denied, "denied"));
                }
                rows.push((&source, "X1"));
                for (seq, (session, reply)) in rows.into_iter().enumerate() {
                    indexer
                        .index_turn_text(
                            session,
                            seq as u32,
                            "quantum sprocket",
                            reply,
                            "owner",
                            "main",
                        )
                        .await;
                }
                let mut args = default_args("quantum sprocket");
                args.max_results = 2;
                args.workspace = Some("main".into());
                args.scope = Some("all".into());
                let replies = |out: MemorySearchOutput| {
                    out.transcripts
                        .into_iter()
                        .map(|row| row.ai_output)
                        .collect::<Vec<_>>()
                };
                assert_eq!(
                    replies(tool.call_impl(args.clone()).await.unwrap()),
                    ["X1", "X2"]
                );
                let gate = Arc::new(tokio::sync::Barrier::new(2));
                let recall = FIRST_WINDOW.scope(
                    std::cell::Cell::new(Some(gate.clone())),
                    tool.call_impl(args),
                );
                let switch = async {
                    gate.wait().await;
                    sessions
                        .switch_chat_agent(&aleph_protocol::chat_handoff::SwitchAgent {
                            session_key: source,
                            agent_id: "second".into(),
                            expected_revision: 0,
                            request_id: "switch".into(),
                        })
                        .await
                        .unwrap();
                    gate.wait().await;
                };
                let (out, ()) = tokio::join!(recall, switch);
                assert_eq!(replies(out.unwrap()), ["newer", "older"]);
            };
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                crate::scope::with_scope(
                    Some(crate::scope::ScopeAttribution::personal("alice")),
                    MEMORY_SESSIONS.scope(sessions.clone(), search),
                ),
            )
            .await
            .unwrap();
        }
    }

    /// End-to-end over the real seam: rows written by `TranscriptIndexer`
    /// must come back out of `memory_search`'s transcripts leg, split back
    /// into user/assistant halves, and rows owned by another agent must not.
    #[tokio::test]
    async fn handoff_unverified_session_cannot_recall_its_transcript_through_mixed_search() {
        use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let root = tempfile::tempdir().unwrap();
        let db: MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&root.path().join("mem.db")).unwrap());
        let store = Arc::new(MarkdownSessionStore::new(root.path()).await.unwrap());
        let key = crate::routing::SessionKey::desktop_chat("main", "private");
        let indexer = crate::memory::transcript_indexer::TranscriptIndexer::new(store.clone());
        for session in [
            "other".into(),
            key.to_key_string(),
            crate::routing::SessionKey::desktop_chat("main", "different").to_key_string(),
        ] {
            indexer
                .index_turn_text(&session, 0, "quantum sprocket", &session, "owner", "main")
                .await;
        }
        let tool = build_tool_on(&db, store.clone());
        let turn = TurnContext {
            session_key: key.clone(),
            run_id: "run".into(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        TURN_CONTEXT
            .scope(turn, async {
                let mut args = default_args("quantum sprocket");
                args.scope = Some("current_session".into());
                assert!(tool.call_impl(args).await.is_err());
                for scope in ["both", "all"] {
                    let mut args = default_args("quantum sprocket");
                    args.scope = Some(scope.into());
                    args.max_results = 1;
                    let out = tool.call_impl(args).await.unwrap();
                    assert_eq!(out.transcripts.len(), 1);
                    assert_eq!(out.transcripts[0].ai_output, "other");
                }
                let recall = crate::builtin_tools::RecallContextTool::new(
                    store,
                    key.to_key_string(),
                    "main",
                );
                assert!(recall
                    .call_impl(crate::builtin_tools::recall_context::RecallContextArgs {
                        query: "quantum sprocket".into(),
                        max_results: 3,
                    })
                    .await
                    .is_err());
            })
            .await;
    }

    #[tokio::test]
    async fn transcripts_leg_recalls_indexed_rows_and_stays_within_the_agent() {
        let _home_guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let prev = std::env::var("ALEPH_HOME").ok();
        // SAFETY: test holds the ALEPH_HOME guard; scoped env override, restored below.
        unsafe {
            std::env::set_var("ALEPH_HOME", home.path());
        }

        let db: MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&home.path().join("mem.db")).unwrap());
        let raw_store = Arc::new(MarkdownSessionStore::new(home.path()).await.unwrap());

        let indexer = crate::memory::transcript_indexer::TranscriptIndexer::new(raw_store.clone());
        indexer
            .index_turn_text(
                "sess-t",
                0,
                "Tell me about the quantum sprocket",
                "It spins clockwise.",
                "owner",
                "main",
            )
            .await;
        // Another agent's transcript with the same marker must not leak in.
        {
            use crate::memory::store::raw_memory::{RawMemory, RawMemorySource};
            let foreign = RawMemory::new(
                "[user]: quantum sprocket secrets".to_string(),
                RawMemorySource::Transcript,
            )
            .with_agent("someone_else")
            .with_session("sess-x")
            .with_path("aleph://transcript/sess-x/0");
            raw_store.insert_raw_memory(&foreign).await.unwrap();
        }

        let tool = build_tool_on(&db, raw_store);
        let out = tool
            .call_impl(default_args("quantum sprocket"))
            .await
            .unwrap();

        assert_eq!(
            out.transcripts.len(),
            1,
            "expected exactly the caller's own transcript row, got {:?}",
            out.transcripts
        );
        let t = &out.transcripts[0];
        assert_eq!(t.user_input, "Tell me about the quantum sprocket");
        assert_eq!(t.ai_output, "It spins clockwise.");
        assert!(
            t.context.starts_with("aleph://transcript/sess-t/"),
            "context should carry the row's storage path, got {}",
            t.context
        );

        match prev {
            // SAFETY: restoring previously-read env var while the ALEPH_HOME guard is held.
            Some(v) => unsafe { std::env::set_var("ALEPH_HOME", v) },
            // SAFETY: removing the env var we set above while the ALEPH_HOME guard is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }

    /// Transcript rows can be long and plentiful; the leg must cap the count
    /// and truncate audibly rather than dumping whole conversations.
    #[tokio::test]
    async fn transcripts_leg_caps_count_and_announces_truncation() {
        let _home_guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let prev = std::env::var("ALEPH_HOME").ok();
        // SAFETY: test holds the ALEPH_HOME guard; scoped env override, restored below.
        unsafe {
            std::env::set_var("ALEPH_HOME", home.path());
        }

        let db: MemoryBackend =
            Arc::new(SqliteMemoryBackend::new(&home.path().join("mem.db")).unwrap());
        let raw_store = Arc::new(MarkdownSessionStore::new(home.path()).await.unwrap());

        let indexer = crate::memory::transcript_indexer::TranscriptIndexer::new(raw_store.clone());
        let long_tail = "x".repeat(1200);
        for seq in 0..(MAX_TRANSCRIPT_RESULTS as u32 + 3) {
            indexer
                .index_turn_text(
                    "sess-cap",
                    seq,
                    &format!("quantum sprocket {long_tail}"),
                    "",
                    "owner",
                    "main",
                )
                .await;
        }

        let tool = build_tool_on(&db, raw_store);
        let out = tool
            .call_impl(default_args("quantum sprocket"))
            .await
            .unwrap();

        assert_eq!(
            out.transcripts.len(),
            MAX_TRANSCRIPT_RESULTS,
            "count must be capped"
        );
        for t in &out.transcripts {
            assert!(
                t.user_input.contains("[truncated:"),
                "an over-long excerpt must announce its cut ({} chars returned)",
                t.user_input.chars().count()
            );
            assert!(
                t.user_input.chars().count() <= MAX_TRANSCRIPT_FIELD_CHARS + 60,
                "excerpt must actually be capped"
            );
        }

        match prev {
            // SAFETY: restoring previously-read env var while the ALEPH_HOME guard is held.
            Some(v) => unsafe { std::env::set_var("ALEPH_HOME", v) },
            // SAFETY: removing the env var we set above while the ALEPH_HOME guard is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }

    #[test]
    fn truncate_announced_keeps_short_text_verbatim_and_marks_long_text() {
        assert_eq!(truncate_announced("short", 10), "short");
        let long = "汉".repeat(20);
        let cut = truncate_announced(&long, 10);
        assert!(cut.starts_with(&"汉".repeat(10)));
        assert!(cut.contains("[truncated: 20 chars total]"));
    }

    #[tokio::test]
    async fn test_memory_search_args_serialization() {
        // Test that args can be serialized/deserialized
        let args = MemorySearchArgs {
            query: "test query".to_string(),
            max_results: 5,
            workspace: None,
            workspaces: None,
            cross_workspace: None,
            scope: None,
        };

        let json = serde_json::to_string(&args).unwrap();
        let deserialized: MemorySearchArgs = serde_json::from_str(&json).unwrap();

        assert_eq!(args.query, deserialized.query);
        assert_eq!(args.max_results, deserialized.max_results);
    }

    #[test]
    fn test_cross_workspace_args_deserialization() {
        // Test cross_workspace: true
        let json = r#"{"query": "exercise plan", "cross_workspace": true}"#;
        let args: MemorySearchArgs = serde_json::from_str(json).unwrap();
        assert!(args.cross_workspace.unwrap());
        assert!(args.workspaces.is_none());

        // Test workspaces: [...]
        let json = r#"{"query": "health tips", "workspaces": ["health", "fitness"]}"#;
        let args: MemorySearchArgs = serde_json::from_str(json).unwrap();
        assert_eq!(args.workspaces.as_ref().unwrap().len(), 2);
        assert!(args.cross_workspace.is_none());

        // Test backward compatibility: just query
        let json = r#"{"query": "hello"}"#;
        let args: MemorySearchArgs = serde_json::from_str(json).unwrap();
        assert!(args.workspace.is_none());
        assert!(args.workspaces.is_none());
        assert!(args.cross_workspace.is_none());
        assert_eq!(args.max_results, 10); // default
    }

    #[test]
    fn test_default_max_results() {
        assert_eq!(default_max_results(), 10);
    }

    #[test]
    fn test_path_cluster_serialization() {
        let cluster = PathCluster {
            path: "aleph://user/preferences/coding/".to_string(),
            fact_count: 5,
            top_score: 0.85,
        };
        let json = serde_json::to_string(&cluster).unwrap();
        assert!(json.contains("aleph://user/preferences/coding/"));
        assert!(json.contains("5"));
    }

    #[test]
    fn test_cluster_facts_by_path() {
        let facts = vec![
            FactResult {
                content: "Fact 1".into(),
                note_type: "Preference".into(),
                confidence: 0.9,
                similarity_score: 0.8,
                path: "aleph://user/preferences/coding/".into(),
            },
            FactResult {
                content: "Fact 2".into(),
                note_type: "Preference".into(),
                confidence: 0.85,
                similarity_score: 0.75,
                path: "aleph://user/preferences/coding/".into(),
            },
            FactResult {
                content: "Fact 3".into(),
                note_type: "Preference".into(),
                confidence: 0.8,
                similarity_score: 0.7,
                path: "aleph://user/preferences/coding/".into(),
            },
            FactResult {
                content: "Fact 4".into(),
                note_type: "Learning".into(),
                confidence: 0.9,
                similarity_score: 0.6,
                path: "aleph://knowledge/learning/".into(),
            },
        ];

        let clusters = cluster_facts_by_path(&facts, 3);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].path, "aleph://user/preferences/coding/");
        assert_eq!(clusters[0].fact_count, 3);
    }
}
