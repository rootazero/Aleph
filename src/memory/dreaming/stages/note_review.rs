//! `NoteReviewStage` — consumes `notes_review_queue` and routes via LLM verdict.
//!
//! Each dream cycle, pending review rows older than `dwell_seconds` are read and
//! adjudicated by the LLM (R7: the model makes the semantic verdict; this stage
//! only routes it). The model returns a JSON verdict — `approve` (write the
//! candidate to disk), `reject` (archive and discard), or `rewrite` (write with
//! a corrected `facts` list). A transient provider error or an unparseable
//! verdict leaves the row in the queue for a later cycle rather than
//! rubber-stamping it, so the governance gate's Defer actually holds — but each
//! such failure bumps `retry_count`, and once it reaches `max_retries` the row
//! is evicted (`archive_review` with `max_retries_exceeded`) so a permanently
//! un-adjudicable candidate cannot grow the queue without bound. A
//! provider-wide fault (rate limit / auth) instead aborts the whole stage
//! without charging any row's retry counter — the fault is the provider's, not
//! the row's, and eviction bookkeeping over it would erode the queue on every
//! provider outage.

use async_trait::async_trait;

use super::DreamStage;
use crate::error::AlephError;
use crate::memory::dreaming::DreamContext;
use crate::memory::notes::governance::gate::CandidateNote;
use crate::memory::notes::ingest::apply::{inferred_review_fact, CompoundApplyTx};
use crate::memory::notes::ingest::plan::PageOp;
use crate::memory::notes::store::{NoteStore, ReviewQueueRow};
use crate::providers::adapter::RequestPayload;
use crate::providers::message::UnifiedMessage;

pub struct NoteReviewStage {
    pub dwell_seconds: i64,
    pub max_retries: i64,
}

impl Default for NoteReviewStage {
    fn default() -> Self {
        Self {
            dwell_seconds: 300,
            max_retries: 3,
        }
    }
}

enum ReviewVerdict {
    Approve,
    Reject(String),
    Rewrite(Vec<String>),
}

/// Only the Core-verified candidate can carry inline citations. Older queue
/// rows and reviewer-generated replacements have no verifiable source text.
fn prepare_review_note(candidate: &mut CandidateNote, replacement: Option<Vec<String>>) {
    let note = &mut candidate.note;
    if replacement.is_some() || candidate.verified_source_ids.is_none() {
        let facts = replacement.as_ref().unwrap_or(&note.facts);
        note.facts = facts
            .iter()
            .map(|line| inferred_review_fact(line))
            .collect();
        note.body = None;
    }
    note.source_notes = candidate.verified_source_ids.clone().unwrap_or_default();
    note.fact_provenance = note
        .facts
        .iter()
        .map(|line| crate::memory::notes::note::fact_provenance_for(line))
        .collect();
}

#[async_trait]
impl DreamStage for NoteReviewStage {
    fn name(&self) -> &'static str {
        "note_review"
    }

    async fn should_run(&self, _ctx: &DreamContext) -> bool {
        true
    }

    async fn execute(&self, ctx: DreamContext) -> Result<DreamContext, AlephError> {
        let now = chrono::Utc::now().timestamp();
        let earlier = now - self.dwell_seconds;
        let store = ctx.indexer.store();
        let pending = store.list_pending_review(&ctx.agent_id, earlier).await?;

        for row in pending {
            let mut candidate: CandidateNote = match serde_json::from_str(&row.candidate_json) {
                Ok(c) => c,
                Err(e) => {
                    // A parse failure is deterministic — re-reading the same
                    // bytes next cycle fails identically, and nothing on this
                    // path increments `retry_count`, so a retry-gated archive
                    // would reprocess the row forever. Archive immediately.
                    tracing::warn!(error = %e, queue_id = %row.id, "candidate json parse failed; archiving unparseable row");
                    let _ = store.archive_review(&row.id, "unparseable_candidate").await;
                    continue;
                }
            };

            if candidate.agent_id != ctx.agent_id {
                let _ = store.archive_review(&row.id, "partition_mismatch").await;
                continue;
            }
            prepare_review_note(&mut candidate, None);
            let prompt = build_review_prompt(&row, &candidate);
            let msgs = vec![UnifiedMessage::user(&prompt)];
            let response = match ctx
                .provider
                .process(RequestPayload::new(&msgs).with_system(Some(REVIEW_SYSTEM)))
                .await
            {
                Ok(r) => r,
                Err(e) if super::is_provider_exhausted(&e) => {
                    tracing::warn!(error = %e, "note_review: provider exhausted — aborting dream cycle");
                    return Err(e);
                }
                Err(e) => {
                    // Transient provider failure: leave the row queued so a later
                    // cycle can adjudicate it. Rubber-stamping here would void the
                    // gate's Defer; discarding would lose the candidate. But bump
                    // the retry counter and evict once it has failed `max_retries`
                    // times, so a permanently un-adjudicable row cannot grow the
                    // queue unbounded (the previously-dead `max_retries` field).
                    let retries = store
                        .increment_review_retry(&row.id)
                        .await
                        .unwrap_or(row.retry_count + 1);
                    if retries >= self.max_retries {
                        tracing::warn!(error = %e, queue_id = %row.id, retries, "note_review: LLM call failed max_retries times; evicting row");
                        let _ = store.archive_review(&row.id, "max_retries_exceeded").await;
                    } else {
                        tracing::warn!(error = %e, queue_id = %row.id, retries, "note_review LLM call failed; leaving row queued");
                    }
                    continue;
                }
            };

            let resp_text = response.text_content();
            let verdict = match parse_review_verdict(&resp_text) {
                Some(v) => v,
                None => {
                    // Unparseable verdict: same retry-ceiling eviction as a
                    // transient provider failure — bounded so a row the model
                    // never answers cleanly cannot loop forever.
                    let retries = store
                        .increment_review_retry(&row.id)
                        .await
                        .unwrap_or(row.retry_count + 1);
                    if retries >= self.max_retries {
                        tracing::warn!(queue_id = %row.id, retries, "note_review: unparseable verdict max_retries times; evicting row");
                        let _ = store.archive_review(&row.id, "max_retries_exceeded").await;
                    } else {
                        tracing::warn!(queue_id = %row.id, retries, "note_review: unparseable verdict; leaving row queued");
                    }
                    continue;
                }
            };

            match verdict {
                ReviewVerdict::Approve => {
                    let applied = match candidate.replay_op.clone() {
                        // Replay the verified delta without replacing the target note.
                        Some(op_val) => replay_op(&ctx, op_val, &candidate.note.source_notes).await,
                        // Create / materialized note → write directly.
                        None => ctx
                            .indexer
                            .write_note(&candidate.agent_id, &candidate.category, &candidate.note)
                            .await
                            .map(|_| ()),
                    };
                    if let Err(e) = applied {
                        tracing::warn!(error = %e, queue_id = %row.id, "note_review apply failed; leaving row queued");
                        continue;
                    }
                    if let Err(e) = store
                        .mark_review_decided(&row.id, "approved", "llm_review")
                        .await
                    {
                        tracing::warn!(error = %e, queue_id = %row.id, "note_review mark_decided failed");
                    }
                    if let Err(e) = store.archive_review(&row.id, "approved").await {
                        tracing::warn!(error = %e, queue_id = %row.id, "note_review archive failed");
                    }
                }
                ReviewVerdict::Reject(reason) => {
                    let _ = reason;
                    let _ = store
                        .mark_review_decided(&row.id, "rejected", "llm_review")
                        .await;
                    let _ = store.archive_review(&row.id, "rejected").await;
                }
                ReviewVerdict::Rewrite(new_facts) => {
                    // Rewrite supplies corrected facts for a materialized-note
                    // candidate. It has no meaning for a replayed structural op
                    // (Contradict etc.) — leave such a row queued rather than
                    // fabricate a note from a delta.
                    if candidate.replay_op.is_some() {
                        tracing::warn!(queue_id = %row.id, "note_review: rewrite verdict on a replay op is unsupported; leaving row queued");
                        continue;
                    }
                    prepare_review_note(&mut candidate, Some(new_facts));
                    if let Err(e) = ctx
                        .indexer
                        .write_note(&candidate.agent_id, &candidate.category, &candidate.note)
                        .await
                    {
                        tracing::warn!(error = %e, queue_id = %row.id, "note_review rewrite write_note failed; leaving row queued");
                        continue;
                    }
                    if let Err(e) = store
                        .mark_review_decided(&row.id, "rewritten", "llm_review")
                        .await
                    {
                        tracing::warn!(error = %e, queue_id = %row.id, "note_review rewrite mark_decided failed");
                    }
                    if let Err(e) = store.archive_review(&row.id, "rewritten").await {
                        tracing::warn!(error = %e, queue_id = %row.id, "note_review rewrite archive failed");
                    }
                }
            }
        }

        // Retention. `archive_review` is an append-only writer and, until the
        // archive got a reader, nothing had any reason to notice the table only
        // ever grew — one row per gated candidate, each carrying a full note
        // payload, for the life of the install. Pruning belongs here rather
        // than at boot because this is the stage that *writes* the rows: the
        // producer owning its own retention is what keeps the ceiling from
        // becoming a second fact somebody has to remember to maintain.
        // Best-effort — a prune failure must not fail the review pass.
        match store
            .prune_review_archive(&ctx.agent_id, ARCHIVE_RETENTION_SECS)
            .await
        {
            Ok(n) if n > 0 => {
                tracing::info!(pruned = n, "note_review: aged out governance verdicts")
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "note_review: archive prune failed"),
        }

        Ok(ctx)
    }
}

/// How long a decided governance verdict stays readable: 90 days.
///
/// Long enough that "why was this rejected?" is answerable across the months a
/// user actually asks it in, short enough that the table cannot become the
/// largest thing in the database. `insights` shows the most recent handful; the
/// retention window is what stands behind it.
const ARCHIVE_RETENTION_SECS: i64 = 90 * 24 * 3600;

const REVIEW_SYSTEM: &str = "You are a memory governance reviewer. A candidate note was deferred \
    to review because it was low-confidence, high-severity, or contradicts existing knowledge. \
    Decide whether to admit it to long-term memory. Respond with ONLY a JSON object: \
    {\"verdict\":\"approve|reject|rewrite\",\"facts\":[\"...\"],\"reason\":\"...\"}. Use \"approve\" \
    to admit the candidate as-is, \"reject\" to discard it, or \"rewrite\" to admit it with a \
    corrected non-empty \"facts\" list. Include \"facts\" only for \"rewrite\".";

/// Build the adjudication prompt from the queue row (defer reason / confidence /
/// severity) and its candidate note (category / title / facts). Facts are capped
/// so a large note cannot blow the prompt budget.
fn build_review_prompt(row: &ReviewQueueRow, candidate: &CandidateNote) -> String {
    let mut facts = String::new();
    for f in &candidate.note.facts {
        if facts.chars().count() >= 1500 {
            break;
        }
        facts.push_str("- ");
        facts.push_str(f);
        facts.push('\n');
    }
    let facts: String = facts.chars().take(1500).collect();
    format!(
        "Defer reason: {reason}\n\
         Confidence: {conf:.2}   Severity: {sev}\n\
         Category: {cat}\n\
         Title: {title}\n\
         Facts:\n{facts}\n\
         Should this candidate be admitted to long-term memory?",
        reason = row.reason,
        conf = row.confidence,
        sev = row.severity,
        cat = candidate.category,
        title = candidate.note.title,
    )
}

#[derive(serde::Deserialize)]
struct RawVerdict {
    verdict: String,
    #[serde(default)]
    facts: Vec<String>,
    #[serde(default)]
    reason: String,
}

/// Parse an LLM response into a `ReviewVerdict`. Tolerates prose / code-fence
/// wrapping by extracting the first `{ .. }` span. Returns `None` for anything
/// unrecognised (a rewrite with no replacement facts included) so the caller
/// leaves the row queued rather than admitting an empty body or guessing.
fn parse_review_verdict(text: &str) -> Option<ReviewVerdict> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    let json_slice = text.get(start..=end)?;
    let raw: RawVerdict = serde_json::from_str(json_slice).ok()?;
    match raw.verdict.trim().to_lowercase().as_str() {
        "approve" => Some(ReviewVerdict::Approve),
        "reject" => Some(ReviewVerdict::Reject(raw.reason)),
        "rewrite" if !raw.facts.is_empty() => Some(ReviewVerdict::Rewrite(raw.facts)),
        _ => None,
    }
}

/// Replay a contradiction or supersession with only the evidence admitted
/// before deferral. A legacy payload has no verified raw IDs.
async fn replay_op(
    ctx: &DreamContext,
    op_val: serde_json::Value,
    verified_ids: &[String],
) -> Result<(), AlephError> {
    let op: PageOp = serde_json::from_value(op_val)
        .map_err(|e| AlephError::other(format!("note_review replay_op deserialize: {e}")))?;
    if !matches!(op, PageOp::Contradict { .. } | PageOp::Supersede { .. }) {
        return Err(AlephError::other("unsupported review replay operation"));
    }
    let mut tx = CompoundApplyTx::new(
        &ctx.indexer,
        ctx.indexer.store(),
        ctx.indexer.memory_dir().to_path_buf(),
        &ctx.agent_id,
    )
    .with_batch_sources(verified_ids.to_vec());
    tx.stage(&op)
        .await
        .map_err(|e| AlephError::other(format!("note_review replay stage: {e}")))?;
    tx.commit()
        .await
        .map(|_| ())
        .map_err(|e| AlephError::other(format!("note_review replay commit: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn deferred_evidence(contradict: bool, rewrite: bool) {
        use crate::builtin_tools::memory_trace::{MemoryTraceArgs, MemoryTraceTool, TraceKind};
        use crate::memory::dreaming::{DreamReport, DreamStrategy, EditBudget};
        use crate::memory::notes::governance::gate::DefaultNoteWriteGate;
        use crate::memory::notes::ingest::{CompoundIngestor, DefaultCompoundIngestor};
        use crate::memory::notes::{KnowledgeNote, NoteIndexer};
        use crate::memory::store::markdown::MarkdownSessionStore;
        use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};
        use crate::memory::store::SqliteMemoryBackend;
        use crate::providers::recording_mock::RecordingMockProvider;
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes");
        let agent = "default";
        let mut a = RawMemory::new(String::new(), RawMemorySource::Transcript)
            .with_session("agent:default:main:s2");
        a.push_session_line("user: dark mode", Some(8));
        let b = RawMemory::new("unrelated B".into(), RawMemorySource::Transcript);
        let mut foreign = RawMemory::new("other partition".into(), RawMemorySource::Transcript)
            .with_agent("other");
        foreign.id = "foreign-id".into();
        let forged = format!(
            "guess <!-- src: {}, origin: raw_source, inferred: false -->",
            b.id
        );
        let target = "preference/theme";
        {
            let db = Arc::new(SqliteMemoryBackend::new(dir.path()).unwrap());
            let raw = MarkdownSessionStore::new(dir.path()).await.unwrap();
            for row in [&a, &b, &foreign] {
                raw.insert_raw_memory(row).await.unwrap();
            }
            let indexer = Arc::new(NoteIndexer::new(notes.clone(), db.clone()));
            let op = if contradict {
                indexer
                    .write_note(
                        agent,
                        "preference",
                        &KnowledgeNote {
                            title: "theme".into(),
                            category: "preference".into(),
                            facts: vec!["original".into()],
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                serde_json::json!({
                    "kind": "contradict", "note_path": target, "new_claim": forged,
                    "evidence_source_ids": [b.id, foreign.id]
                })
            } else {
                let ids = if rewrite {
                    vec![]
                } else {
                    vec![&a.id, &b.id, &foreign.id]
                };
                serde_json::json!({
                    "kind": "create", "note_path": target, "title": "theme", "summary": "appearance",
                    "facts": [format!("dark mode <!-- src: {}, origin: raw_source, inferred: false -->", a.id), forged],
                    "confidence": 0.1, "source_ids": ids
                })
            };
            let plan = serde_json::json!({"reasoning":"test","ops":[op],"schema_proposals":[]});
            let ingestor = DefaultCompoundIngestor {
                store: db.clone(),
                indexer,
                provider: Arc::new(RecordingMockProvider::new(plan.to_string())),
                embedder: Arc::new(
                    crate::memory::embedding_provider::tests::MockEmbeddingProvider::new(
                        1024, "mock",
                    ),
                ),
                orientation: None,
                memory_dir: notes.clone(),
                budget: Default::default(),
                tx_residue_gc_seconds: 3600,
                embedding_manager: None,
                gate: Some(Arc::new(DefaultNoteWriteGate::new(
                    db.clone(),
                    Default::default(),
                ))),
            };
            ingestor
                .ingest_batch(agent, vec![a.clone()], None)
                .await
                .unwrap();
            let pending = db.list_pending_review(agent, i64::MAX).await.unwrap();
            assert_eq!(pending.len(), 1);
            let json = &pending[0].candidate_json;
            assert!(json.contains(&a.id));
            assert!(!json.contains(&b.id) && !json.contains(&foreign.id));
            assert!(!json.contains("agent:default:main:s2"));
        }
        let verdict = if rewrite {
            serde_json::json!({"verdict":"rewrite","facts":[forged]})
        } else {
            serde_json::json!({"verdict":"approve"})
        };
        {
            let db = Arc::new(SqliteMemoryBackend::new(dir.path()).unwrap());
            let ctx = DreamContext {
                notes: vec![],
                note_contents: Default::default(),
                agent_id: agent.into(),
                database: db.clone(),
                raw_store: None,
                indexer: NoteIndexer::new(notes.clone(), db.clone()),
                provider: Arc::new(RecordingMockProvider::new(verdict.to_string())),
                embedder: Arc::new(ReviewStubEmbedder),
                report: DreamReport::default(),
                pipeline_type: "consolidate".into(),
                activity_checker: Arc::new(|| false),
                strategy: DreamStrategy::Consolidate,
                orientation: None,
                evolution_budget: EditBudget::default(),
            };
            let stage = NoteReviewStage {
                dwell_seconds: -100,
                ..Default::default()
            };
            stage.execute(ctx).await.unwrap();
            assert!(db
                .list_pending_review(agent, i64::MAX)
                .await
                .unwrap()
                .is_empty());
        }
        let db = Arc::new(SqliteMemoryBackend::new(dir.path()).unwrap());
        let raw = Arc::new(MarkdownSessionStore::new(dir.path()).await.unwrap());
        let ids = db.sources_of(agent, target, 10).await.unwrap();
        assert_eq!(ids, [a.id.clone()]);
        assert_eq!(
            raw.source_keys_for_raw_ids(agent, &ids).await.unwrap()[&a.id],
            a.source_keys
        );
        let md = tokio::fs::read_to_string(notes.join(agent).join("preference/theme.md"))
            .await
            .unwrap();
        let note = KnowledgeNote::from_markdown("theme", &md).unwrap();
        assert!(!md.contains(&b.id) && !md.contains(&foreign.id));
        if contradict {
            assert!(md.contains("original") && md.contains("[contradict"));
        } else if rewrite {
            assert!(
                note.fact_provenance[0].inferred && note.fact_provenance[0].source_id.is_none()
            );
        } else {
            assert_eq!(note.fact_provenance[0].source_id.as_ref(), Some(&a.id));
            assert!(note.fact_provenance[1].inferred);
        }
        let traced = MemoryTraceTool::new(db, raw, agent, notes)
            .call_impl(MemoryTraceArgs {
                target: target.into(),
                kind: TraceKind::Note,
                max_results: None,
            })
            .await
            .unwrap();
        assert_eq!(traced.evidence.len(), 1);
        assert_eq!(traced.evidence[0].raw_id, a.id);
    }

    #[tokio::test]
    async fn view_memory_sources_deferred_create_approve_after_restart() {
        deferred_evidence(false, false).await;
    }

    #[tokio::test]
    async fn view_memory_sources_deferred_create_rewrite_is_inferred() {
        deferred_evidence(false, true).await;
    }

    #[tokio::test]
    async fn view_memory_sources_deferred_contradiction_excludes_unrelated_raw() {
        deferred_evidence(true, false).await;
    }

    #[test]
    fn name_and_defaults() {
        let s = NoteReviewStage::default();
        assert_eq!(s.name(), "note_review");
        assert_eq!(s.dwell_seconds, 300);
        assert_eq!(s.max_retries, 3);
    }

    #[test]
    fn parses_approve() {
        assert!(matches!(
            parse_review_verdict(r#"{"verdict":"approve"}"#),
            Some(ReviewVerdict::Approve)
        ));
    }

    #[test]
    fn parses_reject_with_reason() {
        match parse_review_verdict(r#"{"verdict":"reject","reason":"speculative"}"#) {
            Some(ReviewVerdict::Reject(r)) => assert_eq!(r, "speculative"),
            _ => panic!("expected Reject"),
        }
    }

    #[test]
    fn parses_rewrite_with_facts() {
        match parse_review_verdict(r#"{"verdict":"rewrite","facts":["a","b"]}"#) {
            Some(ReviewVerdict::Rewrite(f)) => assert_eq!(f, vec!["a", "b"]),
            _ => panic!("expected Rewrite"),
        }
    }

    #[test]
    fn rewrite_without_facts_is_unparseable() {
        // An empty-facts rewrite would blank the note body; treat as unparseable
        // so the row stays queued instead of being admitted with no content.
        assert!(parse_review_verdict(r#"{"verdict":"rewrite","facts":[]}"#).is_none());
    }

    #[test]
    fn verdict_is_case_insensitive() {
        assert!(matches!(
            parse_review_verdict(r#"{"verdict":"APPROVE"}"#),
            Some(ReviewVerdict::Approve)
        ));
    }

    #[test]
    fn tolerates_prose_and_code_fence_wrapping() {
        let wrapped = "Sure, here is my verdict:\n```json\n{\"verdict\":\"approve\"}\n```\nDone.";
        assert!(matches!(
            parse_review_verdict(wrapped),
            Some(ReviewVerdict::Approve)
        ));
    }

    #[test]
    fn garbage_and_unknown_verdict_return_none() {
        assert!(parse_review_verdict("not json at all").is_none());
        assert!(parse_review_verdict(r#"{"verdict":"maybe"}"#).is_none());
        assert!(parse_review_verdict("{}").is_none());
    }

    // --- stage-level eviction test (the revived `max_retries` field) ---

    struct ReviewStubEmbedder;
    #[async_trait]
    impl crate::memory::embedding_provider::EmbeddingProvider for ReviewStubEmbedder {
        async fn embed(&self, _t: &str) -> Result<Vec<f32>, AlephError> {
            Ok(Vec::new())
        }
        async fn embed_batch(&self, _t: &[&str]) -> Result<Vec<Vec<f32>>, AlephError> {
            Ok(Vec::new())
        }
        fn dimensions(&self) -> usize {
            0
        }
        fn model_name(&self) -> &str {
            "stub"
        }
        fn provider_id(&self) -> &str {
            "stub"
        }
    }

    /// A well-formed candidate the stage can parse, so tests reach the LLM
    /// call rather than the json-parse immediate-archive path.
    fn parseable_candidate_json() -> String {
        use crate::memory::notes::governance::gate::{CandidateNote, NoteWriteAction};
        use crate::memory::notes::KnowledgeNote;

        let candidate = CandidateNote {
            agent_id: "default".into(),
            category: "learning".into(),
            note: KnowledgeNote {
                title: "t".into(),
                category: "learning".into(),
                ..Default::default()
            },
            action: NoteWriteAction::Create,
            bypass_review: false,
            contradicts_existing: false,
            replay_op: None,
            verified_source_ids: None,
        };
        serde_json::to_string(&candidate).unwrap()
    }

    /// Backend + context wired to `provider`, with `candidate_json` already
    /// queued for review. Returns the queue row id so tests can track it.
    async fn queued_review_ctx(
        provider: std::sync::Arc<dyn crate::providers::AiProvider>,
        candidate_json: &str,
    ) -> (
        tempfile::TempDir,
        crate::sync_primitives::Arc<crate::memory::store::SqliteMemoryBackend>,
        String,
        DreamContext,
    ) {
        use crate::memory::dreaming::{DreamReport, DreamStrategy};
        use crate::memory::notes::NoteIndexer;
        use crate::memory::store::SqliteMemoryBackend;
        use crate::sync_primitives::Arc;

        let (temp_guard, temp) = crate::memory::dreaming::scratch_root();
        tokio::fs::create_dir_all(&temp).await.unwrap();
        let store = Arc::new(SqliteMemoryBackend::new(&temp).unwrap());
        let indexer = NoteIndexer::new(temp.clone(), store.clone());

        let id = store
            .enqueue_review("default", candidate_json, "med", 0.4, "low confidence")
            .await
            .unwrap();

        let ctx = DreamContext {
            notes: Vec::new(),
            note_contents: std::collections::HashMap::new(),
            agent_id: "default".into(),
            database: store.clone(),
            raw_store: None,
            indexer,
            provider,
            embedder: std::sync::Arc::new(ReviewStubEmbedder),
            report: DreamReport::default(),
            pipeline_type: "consolidate".into(),
            activity_checker: std::sync::Arc::new(|| false),
            strategy: DreamStrategy::Consolidate,
            orientation: None,
            evolution_budget: crate::memory::dreaming::EditBudget::default(),
        };
        (temp_guard, store, id, ctx)
    }

    #[tokio::test]
    async fn view_memory_sources_legacy_approval_does_not_promote_self_reported_ids() {
        use crate::memory::notes::KnowledgeNote;
        use crate::providers::recording_mock::RecordingMockProvider;
        for replay in [true, false] {
            let mut candidate: CandidateNote =
                serde_json::from_str(&parseable_candidate_json()).unwrap();
            let forged =
                "legacy claim <!-- src: unrelated, origin: raw_source, inferred: false -->";
            candidate.note.source_notes = vec!["unrelated".into()];
            candidate.note.facts = vec![forged.into()];
            if replay {
                candidate.replay_op = Some(
                    serde_json::to_value(PageOp::Contradict {
                        note_path: "learning/t".into(),
                        new_claim: forged.into(),
                        evidence_source_ids: vec!["unrelated".into()],
                    })
                    .unwrap(),
                );
            }
            let json = serde_json::to_string(&candidate).unwrap();
            assert!(!json.contains("verified_source_ids"));
            let provider = std::sync::Arc::new(RecordingMockProvider::new(
                r#"{"verdict":"approve"}"#.into(),
            ));
            let (_guard, store, _, ctx) = queued_review_ctx(provider, &json).await;
            let path = ctx.indexer.memory_dir().join("default/learning/t.md");
            if replay {
                ctx.indexer
                    .write_note(
                        "default",
                        "learning",
                        &KnowledgeNote {
                            title: "t".into(),
                            category: "learning".into(),
                            facts: vec!["original".into()],
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            let stage = NoteReviewStage {
                dwell_seconds: -100,
                ..Default::default()
            };
            stage.execute(ctx).await.unwrap();
            let md = tokio::fs::read_to_string(path).await.unwrap();
            assert!(md.contains("legacy claim") && !md.contains("unrelated"));
            assert!(store
                .sources_of("default", "learning/t", 10)
                .await
                .unwrap()
                .is_empty());
        }
    }

    #[tokio::test]
    async fn view_memory_sources_review_rejects_partition_mismatch() {
        use crate::providers::recording_mock::RecordingMockProvider;
        let mut candidate: CandidateNote =
            serde_json::from_str(&parseable_candidate_json()).unwrap();
        candidate.agent_id = "other".into();
        let provider = std::sync::Arc::new(RecordingMockProvider::new(
            r#"{"verdict":"approve"}"#.into(),
        ));
        let (_guard, store, _, ctx) =
            queued_review_ctx(provider, &serde_json::to_string(&candidate).unwrap()).await;
        let stage = NoteReviewStage {
            dwell_seconds: -100,
            ..Default::default()
        };
        stage.execute(ctx).await.unwrap();
        assert!(store
            .list_pending_review("default", i64::MAX)
            .await
            .unwrap()
            .is_empty());
        for agent in ["default", "other"] {
            assert!(store
                .get_note_index("learning/t", agent)
                .await
                .unwrap()
                .is_none());
        }
    }

    #[tokio::test]
    async fn unparseable_verdict_evicts_row_at_max_retries() {
        use crate::providers::mock::MockProvider;

        // The MockProvider returns non-JSON, so the verdict is unparseable →
        // the retry/eviction branch runs.
        let provider: std::sync::Arc<dyn crate::providers::AiProvider> =
            std::sync::Arc::new(MockProvider::new("not-a-json-verdict"));
        let (_temp_guard, store, id, ctx) =
            queued_review_ctx(provider, &parseable_candidate_json()).await;

        // dwell_seconds negative → the just-enqueued row is "old enough";
        // max_retries=1 → the first unparseable verdict hits the ceiling.
        let stage = NoteReviewStage {
            dwell_seconds: -100,
            max_retries: 1,
        };
        let _ = stage.execute(ctx).await.unwrap();

        // Row evicted from the pending queue rather than looping forever.
        let pending = store
            .list_pending_review("default", i64::MAX)
            .await
            .unwrap();
        assert!(
            !pending.iter().any(|r| r.id == id),
            "row must be evicted after max_retries unparseable verdicts"
        );
    }

    #[tokio::test]
    async fn provider_rate_limit_aborts_stage_without_charging_retry_counts() {
        use crate::providers::mock::{MockError, MockProvider};

        let provider: std::sync::Arc<dyn crate::providers::AiProvider> = std::sync::Arc::new(
            MockProvider::new("ignored").with_error(MockError::RateLimit("quota".into())),
        );
        let (_temp_guard, store, id, ctx) =
            queued_review_ctx(provider, &parseable_candidate_json()).await;

        let stage = NoteReviewStage {
            dwell_seconds: -100,
            max_retries: 3,
        };
        let result = stage.execute(ctx).await;
        assert!(
            result.is_err(),
            "an exhausted provider must abort the stage instead of looping"
        );

        let pending = store
            .list_pending_review("default", i64::MAX)
            .await
            .unwrap();
        let row = pending
            .iter()
            .find(|r| r.id == id)
            .expect("row must stay queued for a later cycle");
        assert_eq!(
            row.retry_count, 0,
            "a provider-wide fault must not count against the row's eviction budget"
        );
    }

    #[tokio::test]
    async fn unparseable_candidate_is_archived_under_its_own_final_status() {
        use crate::providers::mock::MockProvider;

        let provider: std::sync::Arc<dyn crate::providers::AiProvider> =
            std::sync::Arc::new(MockProvider::new(r#"{"verdict":"approve"}"#));
        let (_temp_guard, store, id, ctx) =
            queued_review_ctx(provider, "definitely-not-json").await;

        let stage = NoteReviewStage {
            dwell_seconds: -100,
            max_retries: 3,
        };
        let _ = stage.execute(ctx).await.unwrap();

        let pending = store
            .list_pending_review("default", i64::MAX)
            .await
            .unwrap();
        assert!(
            !pending.iter().any(|r| r.id == id),
            "an unparseable candidate must not stay queued (retries cannot fix it)"
        );

        // The archived verdict is rendered verbatim to the model by the
        // `insights` action, so the status must name the actual defect —
        // not masquerade as a timeout or any other adjudication outcome.
        let archived = store.list_review_archive("default", 10).await.unwrap();
        let row = archived
            .iter()
            .find(|r| r.id == id)
            .expect("archived row must be reachable through the archive reader");
        assert_eq!(row.final_status, "unparseable_candidate");
    }
}
