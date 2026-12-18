use crate::error::AlephError;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Source of raw memory data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawMemorySource {
    // Legacy — keep for backward compatibility.
    SessionCompressed,
    Transcript,
    ToolOutput,
    Attachment,

    // Spec 1 — Memory Capture Hooks.
    PreCompress,
    Delegation {
        child_agent_id: String,
    },
    SessionEnd {
        reason: SessionEndReason,
    },

    // Phase 3 self-evolution — user-correction signal written by the
    // `flag_user_correction` tool. `severity` is a String round-tripped
    // through `crate::memory::notes::Severity` at the boundary so this
    // module stays free of upward dependencies.
    Correction {
        severity: String,
        suggested_rule: Option<String>,
    },

    // Spec 3 (Dream signals) — one row per tool invocation. The `content`
    // field carries a short human-readable summary; structured stats live
    // in `source_detail` so SQL aggregations can extract them cheaply.
    // Fields are flat strings/primitives for on-disk format stability —
    // higher layers reconstruct any richer structure.
    ToolInvocation {
        tool_name: String,
        success: bool,
        duration_ms: u64,
    },

    // Batch 2 (session-end reflection) — a first-person "lessons learned"
    // distillation produced once a substantive session ends. Unlike the raw
    // `SessionEnd` transcript tail, the content is already condensed into
    // reusable lessons; it is ingestable (the compound ingestor turns it into
    // feedback/lessons notes) and never telemetry.
    Reflection,
}

/// Sub-reason for `RawMemorySource::SessionEnd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    /// Gateway close or idle timeout.
    Disconnect,
    /// LLM called the `session_complete` tool.
    TaskDone,
}

impl RawMemorySource {
    /// Split enum into `(token, optional_detail_json)` for `SQLite` storage.
    /// Legacy variants return `(token, None)` so existing rows stay unchanged.
    #[must_use]
    pub fn to_persisted(&self) -> (&'static str, Option<String>) {
        match self {
            Self::SessionCompressed => ("session_compressed", None),
            Self::Transcript => ("transcript", None),
            Self::ToolOutput => ("tool_output", None),
            Self::Attachment => ("attachment", None),
            Self::PreCompress => ("pre_compress", None),
            Self::Delegation { child_agent_id } => (
                "delegation",
                Some(serde_json::json!({ "child_agent_id": child_agent_id }).to_string()),
            ),
            Self::SessionEnd { reason } => (
                "session_end",
                Some(serde_json::json!({ "reason": reason }).to_string()),
            ),
            Self::Correction {
                severity,
                suggested_rule,
            } => (
                "correction",
                Some(
                    serde_json::json!({
                        "severity": severity,
                        "suggested_rule": suggested_rule,
                    })
                    .to_string(),
                ),
            ),
            Self::ToolInvocation {
                tool_name,
                success,
                duration_ms,
            } => (
                "tool_invocation",
                Some(
                    serde_json::json!({
                        "tool_name": tool_name,
                        "success": success,
                        "duration_ms": duration_ms,
                    })
                    .to_string(),
                ),
            ),
            Self::Reflection => ("reflection", None),
        }
    }

    /// Parse `(token, optional_detail_json)` back into the enum.
    /// Unknown tokens fall through to `ToolOutput` (matches old behaviour).
    pub fn from_persisted(token: &str, detail: Option<&str>) -> Self {
        match token {
            "session_compressed" => Self::SessionCompressed,
            "transcript" => Self::Transcript,
            "tool_output" => Self::ToolOutput,
            "attachment" => Self::Attachment,
            "pre_compress" => Self::PreCompress,
            "delegation" => {
                let child_agent_id = detail
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                    .and_then(|v| {
                        v.get("child_agent_id")
                            .and_then(|x| x.as_str())
                            .map(String::from)
                    })
                    .unwrap_or_default();
                Self::Delegation { child_agent_id }
            }
            "session_end" => {
                let reason = detail
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                    .and_then(|v| {
                        let r = v.get("reason")?.as_str()?;
                        Some(match r {
                            "task_done" => SessionEndReason::TaskDone,
                            _ => SessionEndReason::Disconnect,
                        })
                    })
                    .unwrap_or(SessionEndReason::Disconnect);
                Self::SessionEnd { reason }
            }
            "correction" => {
                let parsed = detail
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                    .unwrap_or_else(|| serde_json::json!({}));
                let severity = parsed
                    .get("severity")
                    .and_then(|x| x.as_str())
                    .map_or_else(|| "low".to_string(), str::to_string);
                let suggested_rule = parsed
                    .get("suggested_rule")
                    .and_then(|x| x.as_str())
                    .map(str::to_string);
                Self::Correction {
                    severity,
                    suggested_rule,
                }
            }
            "tool_invocation" => {
                let parsed = detail
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                    .unwrap_or_else(|| serde_json::json!({}));
                let tool_name = parsed
                    .get("tool_name")
                    .and_then(|x| x.as_str())
                    .map(str::to_string)
                    .unwrap_or_default();
                let success = parsed
                    .get("success")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                let duration_ms = parsed
                    .get("duration_ms")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                Self::ToolInvocation {
                    tool_name,
                    success,
                    duration_ms,
                }
            }
            "reflection" => Self::Reflection,
            _ => Self::ToolOutput,
        }
    }

    /// Backwards-compat shim — existing callers that only had a token.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        self.to_persisted().0
    }
}

/// Identity of a projected event already admitted by the capture policy.
/// This is provenance only and grants no access to the session archive.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RawSourceKey {
    pub session: String,
    pub branch: String,
    pub seq: u64,
}

/// A raw memory record — ephemeral data consumed by `CompressionService`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawMemory {
    pub id: String,
    pub content: String,
    pub source: RawMemorySource,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub path: Option<String>,
    pub attachment_text: Option<String>,
    /// Ordered within the captured partition. Legacy records have no keys.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_keys: Vec<RawSourceKey>,
    /// Half-open byte ranges for keyed lines only. Empty for indivisible rewrites.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_spans: Vec<(usize, usize)>,
    pub is_processed: bool,
    pub created_at: i64,
}

impl RawMemory {
    #[must_use]
    pub fn new(content: String, source: RawMemorySource) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            content,
            source,
            agent_id: "default".to_string(),
            session_id: None,
            path: None,
            attachment_text: None,
            source_keys: Vec::new(),
            source_spans: Vec::new(),
            is_processed: false,
            created_at: chrono::Utc::now().timestamp(),
        }
    }

    /// Legacy compaction stores both input rows and derived dN summaries.
    /// Only the former may contribute fresh evidence to note ingestion.
    pub(crate) fn is_compaction_summary(&self) -> bool {
        if !matches!(self.source, RawMemorySource::SessionCompressed) {
            return false;
        }
        let Some(path) = self
            .path
            .as_deref()
            .and_then(|p| p.strip_prefix("aleph://session/"))
        else {
            return false;
        };
        let Some((prefix, _)) = path.rsplit_once('/') else {
            return false;
        };
        prefix
            .rsplit_once('/')
            .and_then(|(_, level)| level.strip_prefix('d'))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    }

    pub(crate) fn push_session_line(&mut self, line: &str, seq: Option<u64>) {
        if !self.content.is_empty() {
            self.content.push('\n');
        }
        let start = self.content.len();
        self.content.push_str(line);
        if let (Some(seq), Some(session)) = (seq, &self.session_id) {
            self.source_keys.push(RawSourceKey {
                session: session.clone(),
                branch: session.clone(),
                seq,
            });
            self.source_spans.push((start, self.content.len()));
        }
    }

    pub(crate) fn valid_source_spans(&self) -> bool {
        let mut previous = None;
        !self.source_keys.is_empty()
            && self.source_keys.len() == self.source_spans.len()
            && self.source_spans.iter().all(|&(start, end)| {
                let ordered = previous.is_none_or(|last| last < start);
                previous = Some(end);
                ordered
                    && start < end
                    && self.content.get(start..end).is_some()
                    && (start == 0 || self.content.as_bytes()[start - 1] == b'\n')
                    && (end == self.content.len() || self.content.as_bytes()[end] == b'\n')
            })
    }

    /// Remove claimed lines from the trusted input only. Gaps between keyed
    /// ranges are legacy messages, including any newlines inside those messages.
    pub(crate) fn without_claimed_lines(
        &self,
        claimed: &[usize],
    ) -> Result<Option<Self>, AlephError> {
        // A complete replay of an indivisible batch needs no slicing. Mixed
        // legacy lines in a splittable batch must still pass through capture.
        if !self.source_keys.is_empty()
            && (self.source_spans.is_empty() || self.attachment_text.is_some())
            && claimed.iter().copied().eq(0..self.source_keys.len())
        {
            return Ok(None);
        }
        if claimed.is_empty()
            || !self.valid_source_spans()
            || self.attachment_text.is_some()
            || claimed.iter().any(|&i| i >= self.source_keys.len())
        {
            return Err(AlephError::other(
                "cannot split an indivisible capture batch",
            ));
        }
        let mut next = self.clone();
        next.content.clear();
        next.source_keys.clear();
        next.source_spans.clear();
        let mut cursor = 0;
        for (i, &(start, end)) in self.source_spans.iter().enumerate() {
            if cursor < start {
                next.push_session_line(&self.content[cursor..start - 1], None);
            }
            if !claimed.contains(&i) {
                let offset = next.content.len() + usize::from(!next.content.is_empty());
                next.push_session_line(&self.content[start..end], None);
                next.source_keys.push(self.source_keys[i].clone());
                next.source_spans.push((offset, next.content.len()));
            }
            cursor = end + 1;
        }
        if cursor < self.content.len() {
            next.push_session_line(&self.content[cursor..], None);
        }
        Ok((!next.content.is_empty()).then_some(next))
    }

    pub(crate) fn restore_sources_after_capture(&mut self, original: &Self) {
        self.source_keys.clone_from(&original.source_keys);
        if self.content == original.content
            && self.attachment_text == original.attachment_text
            && original.valid_source_spans()
        {
            self.source_spans.clone_from(&original.source_spans);
        } else {
            self.source_spans.clear();
        }
    }

    pub fn with_agent(mut self, agent_id: impl Into<String>) -> Self {
        self.agent_id = agent_id.into();
        self
    }

    pub fn with_session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

/// The raw path prefix written by the user-correction tool.
pub const CORRECTION_PATH_PREFIX: &str = "aleph://correction/";

/// Match the ASCII case-insensitive path prefix used by the correction feed's SQLite index.
pub fn is_correction_path(path: &str) -> bool {
    path.get(..CORRECTION_PATH_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(CORRECTION_PATH_PREFIX))
}

/// A committed correction and its stable append position in the raw index.
#[derive(Debug)]
pub struct SequencedCorrection {
    pub seq: i64,
    pub raw: RawMemory,
}

/// Cursor supplied by the feedback consumer for a status-only read.
#[derive(Clone, Copy)]
pub enum CorrectionStatusCursor {
    Committed(i64),
    Legacy(Option<i64>),
}

/// A page of raw records and its filtered total from the same snapshot.
#[derive(Debug)]
pub struct RawDashboardPage {
    pub memories: Vec<RawMemory>,
    pub total: i64,
}

/// A per-store projection. The raw database remains authoritative for deletions.
#[async_trait]
pub trait WorkflowMemoryObserver: Send + Sync {
    async fn deleted(&self, generation: &str) -> Result<(), AlephError>;
    fn captures(&self, session: Option<&str>) -> bool;
}

pub type WorkflowMemoryLink =
    std::sync::RwLock<Option<std::sync::Weak<dyn WorkflowMemoryObserver>>>;

/// Storage trait for raw memory records.
#[async_trait]
pub trait RawMemoryStore: Send + Sync {
    fn workflow_link(&self) -> Option<&WorkflowMemoryLink> {
        None
    }

    fn workflow_observer(&self) -> Option<std::sync::Arc<dyn WorkflowMemoryObserver>> {
        self.workflow_link()?
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()?
            .upgrade()
    }
    /// Read user-facing raw records, newest first, and count the same matches.
    /// Tool invocations are excluded. `None` selects all partitions and
    /// `Some(&[])` selects none. A trimmed, nonempty query matches a literal
    /// substring of the Markdown body, folding ASCII case only. Pagination
    /// applies after filtering, and a zero limit still returns the count.
    async fn raw_dashboard_page(
        &self,
        _agent_ids: Option<&[String]>,
        _query: Option<&str>,
        _limit: usize,
        _offset: usize,
    ) -> Result<RawDashboardPage, AlephError> {
        Err(AlephError::other(
            "Raw dashboard page is not supported by this store",
        ))
    }

    /// Count matching user-facing raw records without pagination.
    async fn raw_dashboard_count(
        &self,
        _agent_ids: Option<&[String]>,
        _query: Option<&str>,
    ) -> Result<i64, AlephError> {
        Err(AlephError::other(
            "Raw dashboard count is not supported by this store",
        ))
    }

    /// Resolve the owner of a live raw or its retained evidence after cleanup.
    async fn raw_owner(&self, _id: &str) -> Result<Option<String>, AlephError> {
        Err(AlephError::other(
            "Raw ownership lookup is not supported by this store",
        ))
    }

    /// Delete a raw and its evidence, or only the retained evidence after cleanup.
    /// `Ok(false)` means no matching owner. Missing/unreadable indexed files and
    /// failed deletion return errors, not a successful no-op. Implementations
    /// must keep the index unchanged on filesystem failure.
    async fn remove_raw(&self, _id: &str, _agent_id: &str) -> Result<bool, AlephError> {
        Err(AlephError::other(
            "Raw deletion is not supported by this store",
        ))
    }

    /// Workflow checkpoints live in a separate database. Only a backend that
    /// fences insertions against deletion in its own transaction can opt in.
    async fn workflow_deleted(&self, _generation: &str) -> Result<bool, AlephError> {
        Err(AlephError::other(
            "workflow archive deletion fence unavailable",
        ))
    }

    /// A committed event or its tombstone suppresses replay before capture hooks.
    /// The event key is the stable ID of its first chunk.
    async fn workflow_event_recorded(&self, _event: &str) -> Result<bool, AlephError> {
        Err(AlephError::other("workflow event lookup unavailable"))
    }

    /// Publish all filtered chunks in order, or none. First complete writer wins.
    /// Implementations must fence both run and event deletion in this transaction.
    async fn insert_workflow_event(&self, _chunks: Vec<RawMemory>) -> Result<(), AlephError> {
        Err(AlephError::other("atomic workflow archive unavailable"))
    }

    /// Insert a raw memory record.
    async fn insert_raw_memory(&self, raw: &RawMemory) -> Result<(), AlephError>;

    /// Resolve an existing note's raw references inside its own partition.
    /// Keys carry no permission to recover pruned text or open an archive.
    async fn source_keys_for_raw_ids(
        &self,
        _agent_id: &str,
        _ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<RawSourceKey>>, AlephError> {
        Ok(std::collections::HashMap::new())
    }

    /// Commit a filtered batch or return the already claimed source indices
    /// without writing anything. A retry must be filtered from trusted input.
    async fn try_insert_captured(&self, raw: &RawMemory) -> Result<Vec<usize>, AlephError> {
        self.insert_raw_memory(raw).await?;
        Ok(Vec::new())
    }

    /// Like `insert_raw_memory`, but silently discards unique-constraint
    /// violations (first writer wins). Callers must re-read after the call to
    /// get the winning row when a race is possible.
    ///
    /// Default impl calls `insert_raw_memory` and swallows errors whose
    /// message contains "UNIQUE constraint failed". `SQLite` backends override
    /// this with `INSERT OR IGNORE` SQL for proper atomicity.
    async fn insert_raw_memory_or_ignore(&self, raw: &RawMemory) -> Result<(), AlephError> {
        match self.insert_raw_memory(raw).await {
            Ok(()) => Ok(()),
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("UNIQUE constraint failed") || msg.contains("unique constraint") {
                    Ok(())
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Get unprocessed raw memories for an agent, ordered by `created_at` ASC.
    async fn get_unprocessed_raw_memories(
        &self,
        agent_id: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError>;

    /// Mark raw memories as processed after `CompressionService` consumes them.
    async fn mark_raw_as_processed(&self, ids: &[String]) -> Result<usize, AlephError>;

    /// Count unprocessed raw memories for an agent.
    async fn count_unprocessed(&self, agent_id: &str) -> Result<usize, AlephError>;

    /// List the distinct `agent_id` values that have at least one unprocessed
    /// raw memory. Used by `CompressionService::compress` to fan out across
    /// every agent rather than only the historical "main" default.
    /// Default impl returns just `["main"]` for backwards compatibility with
    /// in-memory test stores; the `SQLite` backend overrides with a real query.
    async fn unprocessed_agent_ids(&self) -> Result<Vec<String>, AlephError> {
        Ok(vec!["main".to_string()])
    }

    /// Get raw memories whose `path` starts with the given prefix, scoped to an agent.
    /// Used for session data retrieval (e.g. "<aleph://session/{id>}/").
    async fn get_raw_by_path_prefix(
        &self,
        path_prefix: &str,
        agent_id: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError>;

    /// Same as `get_raw_by_path_prefix`, but only returns rows with
    /// `created_at > since_created_at`. Used by stages that maintain a
    /// per-consumer watermark (e.g. `FeedbackDistill`) to avoid re-processing
    /// rows already distilled in a previous cycle.
    ///
    /// Default impl falls back to fetching the full prefix window and
    /// filtering client-side, so in-memory test stores keep working without
    /// a SQL change.
    async fn get_raw_by_path_prefix_since(
        &self,
        path_prefix: &str,
        agent_id: &str,
        since_created_at: i64,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        let all = self
            .get_raw_by_path_prefix(path_prefix, agent_id, limit)
            .await?;
        Ok(all
            .into_iter()
            .filter(|r| r.created_at > since_created_at)
            .collect())
    }

    /// Freeze the legacy timestamp boundary for this corpus if not yet active.
    /// Pass a successfully read legacy watermark, or `None` if it never existed.
    /// Repeating activation must not move the boundary.
    async fn activate_correction_feed(
        &self,
        _agent_id: &str,
        _legacy_watermark: Option<i64>,
    ) -> Result<(), AlephError> {
        Err(AlephError::other(
            "Correction feed is not supported by this store",
        ))
    }

    /// Read the next page in append order. `None` means the corpus has not yet
    /// been activated; `Some([])` means an active corpus has no eligible rows.
    /// A selected row with an unreadable body must fail the whole page.
    async fn correction_page(
        &self,
        _agent_id: &str,
        _after_seq: i64,
        _limit: usize,
    ) -> Result<Option<Vec<SequencedCorrection>>, AlephError> {
        Err(AlephError::other(
            "Correction feed is not supported by this store",
        ))
    }

    /// Newest corrections and whether this corpus's consumer settled them.
    /// With a sequence cursor, `None` requests a legacy fallback before activation.
    /// The persisted fence takes precedence if activation races the fallback.
    /// Filter pending rows before applying the limit.
    async fn corrections_with_status(
        &self,
        _agent_id: &str,
        _cursor: CorrectionStatusCursor,
        _include_distilled: bool,
        _limit: usize,
    ) -> Result<Option<Vec<(RawMemory, bool)>>, AlephError> {
        Err(AlephError::other(
            "Correction feed is not supported by this store",
        ))
    }

    /// Count raw memories under `path_prefix` created after `since_created_at`,
    /// across EVERY agent partition.
    ///
    /// A user correction recorded inside a project-scoped session lands in
    /// that session's partition (`main<SEP><namespace>`), not in the default
    /// agent's, so a per-agent count cannot see it — the correction exists and
    /// the global count says zero. A store that owns the whole table answers
    /// this with one grouped query; the default answers for the default agent
    /// only, which is what a partition-scoped store can do.
    async fn count_raw_by_path_prefix_since_all_agents(
        &self,
        path_prefix: &str,
        since_created_at: i64,
    ) -> Result<usize, AlephError> {
        Ok(self
            .get_raw_by_path_prefix_since(
                path_prefix,
                crate::routing::DEFAULT_AGENT_ID,
                since_created_at,
                usize::MAX,
            )
            .await?
            .len())
    }

    /// Newest-first substring search over rows under a path prefix, scoped to
    /// an agent. Matching is ASCII-case-insensitive on both ends (the `SQLite`
    /// backend implements it with `LIKE`, whose default collation folds ASCII
    /// only); non-ASCII text matches exactly. Used by the `memory_search`
    /// transcripts leg over `aleph://transcript/` rows.
    ///
    /// Newest-first matters: `get_raw_by_path_prefix` is oldest-first with a
    /// `LIMIT`, so filtering its window client-side would make recent
    /// transcripts unreachable once history outgrows the window. The default
    /// impl below still has that bounded-window shape (fine for small
    /// in-memory test stores); the `SQLite` backend overrides with a real
    /// newest-first query.
    async fn search_raw_by_path_prefix(
        &self,
        path_prefix: &str,
        agent_id: &str,
        needle: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        let window = limit.saturating_mul(50).max(1000);
        let all = self
            .get_raw_by_path_prefix(path_prefix, agent_id, window)
            .await?;
        let needle_lower = needle.to_ascii_lowercase();
        let mut hits: Vec<RawMemory> = all
            .into_iter()
            .filter(|r| r.content.to_ascii_lowercase().contains(&needle_lower))
            .collect();
        // `get_raw_by_path_prefix` returns oldest-first; flip to newest-first
        // before applying the cap so the cap keeps the most recent matches.
        hits.reverse();
        hits.truncate(limit);
        Ok(hits)
    }

    /// Returns the single `RawMemory` row whose `(agent_id, path)` matches
    /// exactly, or `Ok(None)` if no such row exists. Default impl reuses
    /// `get_raw_by_path_prefix` and filters in-Rust; the `SQLite` backend
    /// overrides with an indexed exact-match SELECT for efficiency.
    async fn find_by_path(
        &self,
        path: &str,
        agent_id: &str,
    ) -> Result<Option<RawMemory>, AlephError> {
        let candidates = self.get_raw_by_path_prefix(path, agent_id, 4).await?;
        Ok(candidates
            .into_iter()
            .find(|r| r.path.as_deref() == Some(path)))
    }

    /// Fetch raw memory rows by their explicit ids, scoped to an agent.
    /// Returns an empty vec when `ids` is empty. Default: empty.
    async fn get_raws_by_ids(
        &self,
        _agent_id: &str,
        _ids: &[String],
    ) -> Result<Vec<RawMemory>, AlephError> {
        Ok(Vec::new())
    }

    /// Fetch a bounded prefix of raw IDs for one scoped session, oldest first.
    /// Does not read bodies. Default: empty.
    async fn get_raw_ids_by_session(
        &self,
        _agent_id: &str,
        _session_id: &str,
        _limit: usize,
    ) -> Result<Vec<String>, AlephError> {
        Ok(Vec::new())
    }

    /// Get raw memories by storage source type, scoped to an agent.
    /// Used for cross-session retrieval (e.g. all `SessionCompressed` summaries).
    ///
    /// Default impl fetches all unprocessed memories and filters client-side;
    /// `SQLite` backend overrides with an efficient indexed query.
    async fn get_raw_by_source(
        &self,
        source: RawMemorySource,
        agent_id: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        let token = source.to_persisted().0;
        let all = self
            .get_unprocessed_raw_memories(agent_id, limit.saturating_mul(10))
            .await?;
        Ok(all
            .into_iter()
            .filter(|r| r.source.to_persisted().0 == token)
            .take(limit)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_memory_sources_validate_utf8_and_rewrites() {
        let mut raw =
            RawMemory::new("".into(), RawMemorySource::Transcript).with_session("agent:a:main:s2");
        raw.push_session_line("user: 好\nhello", Some(3));
        raw.push_session_line("assistant: ok", Some(8));
        assert_eq!(raw.source_keys[1].seq, 8);
        assert_eq!(raw.source_keys[0].branch, "agent:a:main:s2");
        assert!(raw.valid_source_spans());
        let mut invalid = raw.clone();
        invalid.source_spans[0].1 = 7;
        assert!(!invalid.valid_source_spans());
        invalid.source_spans[0].1 = raw.content.len();
        assert!(!invalid.valid_source_spans());
        invalid.source_spans.pop();
        assert!(!invalid.valid_source_spans());
        let mut rewritten = raw.clone();
        rewritten.content = "redacted".into();
        rewritten.restore_sources_after_capture(&raw);
        assert!(rewritten.source_spans.is_empty());
        assert_eq!(rewritten.source_keys, raw.source_keys);
        assert!(!rewritten.valid_source_spans());
    }

    #[test]
    fn round_trip_pre_compress() {
        let src = RawMemorySource::PreCompress;
        let (token, detail) = src.to_persisted();
        assert_eq!(token, "pre_compress");
        assert!(detail.is_none());
        let back = RawMemorySource::from_persisted(token, detail.as_deref());
        assert_eq!(back, src);
    }

    #[test]
    fn round_trip_reflection() {
        let src = RawMemorySource::Reflection;
        let (token, detail) = src.to_persisted();
        assert_eq!(token, "reflection");
        assert!(detail.is_none());
        let back = RawMemorySource::from_persisted(token, detail.as_deref());
        assert_eq!(back, src);
    }

    #[test]
    fn round_trip_delegation_with_detail() {
        let src = RawMemorySource::Delegation {
            child_agent_id: "child-42".into(),
        };
        let (token, detail) = src.to_persisted();
        assert_eq!(token, "delegation");
        let detail = detail.expect("delegation carries detail JSON");
        let back = RawMemorySource::from_persisted(token, Some(&detail));
        assert_eq!(back, src);
    }

    #[test]
    fn round_trip_session_end_task_done() {
        let src = RawMemorySource::SessionEnd {
            reason: SessionEndReason::TaskDone,
        };
        let (token, detail) = src.to_persisted();
        assert_eq!(token, "session_end");
        let detail = detail.expect("session_end carries detail JSON");
        let back = RawMemorySource::from_persisted(token, Some(&detail));
        assert_eq!(back, src);
    }

    #[test]
    fn legacy_variants_still_parse() {
        let back = RawMemorySource::from_persisted("session_compressed", None);
        assert_eq!(back, RawMemorySource::SessionCompressed);
    }

    #[test]
    fn round_trip_correction_with_rule() {
        let src = RawMemorySource::Correction {
            severity: "med".into(),
            suggested_rule: Some("never write JSDoc".into()),
        };
        let (token, detail) = src.to_persisted();
        assert_eq!(token, "correction");
        let detail = detail.expect("correction carries detail JSON");
        let back = RawMemorySource::from_persisted(token, Some(&detail));
        assert_eq!(back, src);
    }

    #[test]
    fn round_trip_correction_without_rule() {
        let src = RawMemorySource::Correction {
            severity: "high".into(),
            suggested_rule: None,
        };
        let (token, detail) = src.to_persisted();
        let back = RawMemorySource::from_persisted(token, detail.as_deref());
        assert_eq!(back, src);
    }

    #[test]
    fn round_trip_tool_invocation_success() {
        let src = RawMemorySource::ToolInvocation {
            tool_name: "read_file".into(),
            success: true,
            duration_ms: 42,
        };
        let (token, detail) = src.to_persisted();
        assert_eq!(token, "tool_invocation");
        let detail = detail.expect("tool_invocation carries detail JSON");
        let back = RawMemorySource::from_persisted(token, Some(&detail));
        assert_eq!(back, src);
    }

    #[test]
    fn round_trip_tool_invocation_failure() {
        let src = RawMemorySource::ToolInvocation {
            tool_name: "shell".into(),
            success: false,
            duration_ms: 0,
        };
        let (token, detail) = src.to_persisted();
        let back = RawMemorySource::from_persisted(token, detail.as_deref());
        assert_eq!(back, src);
    }

    #[test]
    fn tool_invocation_missing_detail_falls_back_to_zero() {
        // Defensive: if a buggy writer ever emitted "tool_invocation" with no
        // detail, parse to a zero-stat default rather than panic.
        let back = RawMemorySource::from_persisted("tool_invocation", None);
        assert_eq!(
            back,
            RawMemorySource::ToolInvocation {
                tool_name: String::new(),
                success: false,
                duration_ms: 0,
            }
        );
    }

    #[test]
    fn correction_missing_detail_falls_back_to_low() {
        // Defensive: if a buggy writer ever emitted "correction" with no detail,
        // we should still parse rather than panic — severity defaults to "low".
        let back = RawMemorySource::from_persisted("correction", None);
        assert_eq!(
            back,
            RawMemorySource::Correction {
                severity: "low".into(),
                suggested_rule: None,
            }
        );
    }
}
