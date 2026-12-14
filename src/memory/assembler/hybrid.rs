//! Default implementation of [`WorkingMemoryAssembler`] — hybrid retrieval +
//! LLM re-rank (B strategy) with deterministic skeleton fallback (C strategy).

use super::envelope::{
    EnvelopeItem, EnvelopeMeta, EnvelopeSlot, MemoryEnvelope, SlotKind, SCHEMA_VERSION,
};
use super::error::AssemblerError;
use super::fallback::{skeleton_pack, sort_by_pinned_relevance, Candidate};
use super::feedback_floor::FeedbackFloorLoader;
use super::gather::{GatherInputs, Gatherer};
use super::hydration::estimate_tokens;
use super::profile::UserProfileLoader;
use super::rerank::{build_prompt, parse_response};
use super::{AssemblyBudget, WorkingMemoryAssembler};
use crate::config::types::memory::AssemblerConfig;
use crate::error::AlephError;
use crate::memory::note_retrieval::NoteFactRetrieval;
use crate::memory::session_resume::reader::SnapshotReader;
use crate::memory::session_search_summary::FactSourceFilter;
use crate::memory::store::raw_memory::RawMemoryStore;
use crate::memory::store::MemoryBackend;
use crate::memory::SqliteMemoryBackend;
use crate::providers::adapter::RequestPayload;
use crate::providers::message::UnifiedMessage;
use crate::providers::AiProvider;
use crate::sync_primitives::Arc;
use async_trait::async_trait;
use std::collections::HashMap;
use tracing::info;

/// Abstraction over the LLM call used by the re-rank stage. The default
/// implementation wraps `Arc<dyn AiProvider>`; tests inject stubs.
#[async_trait]
pub trait LlmReranker: Send + Sync {
    async fn complete(&self, prompt: &str, model: Option<&str>) -> Result<String, AlephError>;
}

/// System message pinned onto the re-rank call. The reply is fed straight to
/// `rerank::parse_response`, which only accepts strict JSON — so this belongs
/// to the re-rank path and to nothing else.
const RERANK_SYSTEM_PROMPT: &str =
    "You respond only with strict JSON. No prose. No markdown fences.";

/// Default reranker that drives any [`AiProvider`] with a single user message.
pub struct AiProviderReranker {
    provider: Arc<dyn AiProvider>,
}

impl AiProviderReranker {
    pub fn new(provider: Arc<dyn AiProvider>) -> Arc<Self> {
        Arc::new(Self { provider })
    }
}

#[async_trait]
impl LlmReranker for AiProviderReranker {
    async fn complete(&self, prompt: &str, model: Option<&str>) -> Result<String, AlephError> {
        let messages = vec![UnifiedMessage::user(prompt.to_string())];
        let mut payload = RequestPayload::new(&messages).with_system(Some(RERANK_SYSTEM_PROMPT));
        if let Some(m) = model {
            payload.model = Some(m.to_string());
        }
        let response = self.provider.process(payload).await?;
        Ok(response.text_content())
    }
}

/// Prose counterpart of [`AiProviderReranker`]: same provider, **no system
/// override at all**.
///
/// It is a separate type precisely so it cannot be confused with the reranker.
/// `AiProviderReranker` used to double as the only production `SummaryLlm` by
/// delegating to `LlmReranker::complete`, on the theory that one impl "keeps
/// the two traits in sync". The two traits have opposite output contracts, so
/// what that kept in sync was the wrong half: every `SummaryLlm` consumer asks
/// for prose in a format its own prompt spells out — the `/end-summary`
/// synthesizer wants a plain-text digest of a target token length, and
/// `SessionReflector` wants two sections under the verbatim headers `LESSONS:`
/// / `OPEN_LOOPS:` (which `split_sections` matches literally) with a bare
/// `NONE` sentinel. A model obeying "strict JSON, no prose" satisfies neither.
///
/// No system message is set here on purpose: each caller's prompt already
/// carries its full output contract, and a second voice would only compete
/// with it.
pub struct AiProviderSummaryLlm {
    provider: Arc<dyn AiProvider>,
}

impl AiProviderSummaryLlm {
    pub fn new(provider: Arc<dyn AiProvider>) -> Arc<Self> {
        Arc::new(Self { provider })
    }
}

#[async_trait]
impl crate::memory::session_search_summary::synthesizer::SummaryLlm for AiProviderSummaryLlm {
    async fn complete(&self, prompt: &str) -> Result<String, AlephError> {
        let messages = vec![UnifiedMessage::user(prompt.to_string())];
        let response = self
            .provider
            .process(RequestPayload::new(&messages))
            .await?;
        Ok(response.text_content())
    }
}

pub struct HybridAssembler {
    gatherer: Gatherer,
    reranker: Arc<dyn LlmReranker>,
    config: AssemblerConfig,
}

impl HybridAssembler {
    pub fn new(
        retrieval: Arc<NoteFactRetrieval<SqliteMemoryBackend>>,
        snapshots: Arc<SnapshotReader>,
        backend: MemoryBackend,
        raw_store: Arc<dyn RawMemoryStore>,
        profile: Arc<UserProfileLoader>,
        feedback_floor: Arc<FeedbackFloorLoader>,
        reranker: Arc<dyn LlmReranker>,
        config: AssemblerConfig,
    ) -> Self {
        Self {
            gatherer: Gatherer {
                retrieval,
                snapshots,
                backend,
                raw_store,
                profile,
                feedback_floor,
                project_scoped: config.project_scoped,
            },
            reranker,
            config,
        }
    }

    fn now(&self) -> i64 {
        chrono::Utc::now().timestamp()
    }

    async fn run_rerank(
        &self,
        query: &str,
        candidates: &[Candidate],
        total_budget: u32,
    ) -> Result<Vec<EnvelopeSlot>, &'static str> {
        // Public paths can collide across owners. Alias only the private
        // selection view; hydration must still use the original candidates.
        let mut seen = std::collections::HashSet::new();
        let aliased;
        let selection_candidates = if candidates.iter().any(|c| !seen.insert(c.id.as_str())) {
            aliased = candidates
                .iter()
                .enumerate()
                .map(|(index, candidate)| Candidate {
                    id: format!("selection-{index}"),
                    ..candidate.clone()
                })
                .collect::<Vec<_>>();
            aliased.as_slice()
        } else {
            candidates
        };
        let prompt = build_prompt(query, selection_candidates, total_budget);
        let timeout = std::time::Duration::from_millis(self.config.rerank_timeout_ms);

        let raw = match tokio::time::timeout(
            timeout,
            self.reranker
                .complete(&prompt, self.config.rerank_model.as_deref()),
        )
        .await
        {
            Ok(Ok(text)) => text,
            Ok(Err(_)) => return Err("llm_error"),
            Err(_) => return Err("llm_timeout"),
        };

        let decisions = match parse_response(&raw, selection_candidates, total_budget) {
            Ok(v) => v,
            Err(AssemblerError::RerankEmpty) => return Err("llm_empty_slots"),
            Err(AssemblerError::RerankParse(_)) => return Err("llm_parse_error"),
        };

        let by_id: HashMap<&str, &Candidate> = selection_candidates
            .iter()
            .zip(candidates)
            .map(|(selection, original)| (selection.id.as_str(), original))
            .collect();
        let mut slots: Vec<EnvelopeSlot> = Vec::new();

        // The two pinned slots below are added ON TOP of the LLM-chosen slots,
        // which `parse_response` has already scaled to 70% of `total_budget`.
        // Charging them their full static `fallback_skeleton` figures therefore
        // overshot the envelope (with headroom 300: 210 + 500 + 200 = 910).
        // Bound the pinned pair to the remaining 30% so the whole envelope
        // stays within budget.
        //
        // Tiny-budget short-circuit: a 0-token or sub-floor total would
        // otherwise compute `pinned_cap = 0`, then `pinned_cap.max(1) = 1`,
        // and the pin steals 1 token from an envelope that cannot afford it.
        // Skip the pin entirely for budgets below MIN_PIN_BUDGET (4 tokens is
        // the smallest useful pin: a single fact under our 4 chars/token
        // heuristic). Mirrors the `candidates_considered < 3` short-circuit
        // that already gates the LLM re-rank.
        const MIN_PIN_BUDGET: u32 = 4;
        let pin_enabled = total_budget >= MIN_PIN_BUDGET;
        let pinned_cap = u32::try_from((f64::from(total_budget) * 0.3) as u64).unwrap_or(u32::MAX);
        let clamp_pinned = |configured: u32| -> u32 {
            if configured == 0 || !pin_enabled {
                0
            } else {
                configured.min(pinned_cap.max(1))
            }
        };

        // Feedback (user-taught rules) is pre-populated first — exempt from the
        // LLM re-rank's discretion. Ordering matters as much as inclusion:
        // `hydrate` charges the slot budget strictly in item order and drops
        // everything past its exhaustion point, and `gather` pushes retrieval matches
        // into the pool BEFORE the always-on High/Critical floor. Collecting in
        // pool order therefore put the floor entry last in line for the budget,
        // so query-matched feedback notes could evict the standing rule the
        // floor exists to guarantee. Sorting by pinned relevance (floor entries
        // carry 1.0; RRF scores are «1.0) makes the eviction unrepresentable.
        // Same comparator the deterministic path already uses in `skeleton_pack`.
        let now = self.now();
        let mut feedback_cands: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| c.slot_hint == SlotKind::Feedback)
            .collect();
        sort_by_pinned_relevance(&mut feedback_cands, now);
        if !feedback_cands.is_empty() {
            let items = feedback_cands
                .into_iter()
                .map(candidate_to_item)
                .collect::<Vec<_>>();
            slots.push(EnvelopeSlot {
                kind: SlotKind::Feedback,
                items,
                tokens_used: 0,
                tokens_budget: clamp_pinned(self.config.fallback_skeleton.feedback_tokens),
            });
        }

        // UserProfile always appended first if present in candidates. Same
        // budget-order hazard as Feedback above.
        let mut profile_cands: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| c.slot_hint == SlotKind::UserProfile)
            .collect();
        sort_by_pinned_relevance(&mut profile_cands, now);
        if !profile_cands.is_empty() {
            let items = profile_cands
                .into_iter()
                .map(candidate_to_item)
                .collect::<Vec<_>>();
            slots.push(EnvelopeSlot {
                kind: SlotKind::UserProfile,
                items,
                tokens_used: 0,
                tokens_budget: clamp_pinned(self.config.fallback_skeleton.user_profile_tokens),
            });
        }

        for (kind, ids, budget) in decisions {
            let items = ids
                .into_iter()
                .filter_map(|id| by_id.get(id.as_str()).copied())
                .map(candidate_to_item)
                .collect::<Vec<_>>();
            if items.is_empty() {
                continue;
            }
            slots.push(EnvelopeSlot {
                kind,
                items,
                tokens_used: 0,
                tokens_budget: budget,
            });
        }
        Ok(slots)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal packaging helper aggregating pipeline metrics, candidate stats, and timing across retrieval stages"
    )]
    fn pack_envelope(
        &self,
        query: &str,
        agent_id: &str,
        session_id: Option<&str>,
        candidates_considered: usize,
        slots: Vec<EnvelopeSlot>,
        strategy: &'static str,
        used_fallback: bool,
        fallback_reason: Option<String>,
        llm_rerank_latency_ms: Option<u64>,
        total_latency_ms: u64,
    ) -> MemoryEnvelope {
        let mut slots = slots;
        hydrate(&mut slots);
        MemoryEnvelope {
            schema_version: SCHEMA_VERSION.to_string(),
            generated_at: self.now(),
            query: query.to_string(),
            agent_id: agent_id.to_string(),
            session_id: session_id.map(str::to_string),
            slots,
            meta: EnvelopeMeta {
                strategy: strategy.into(),
                candidates_considered,
                used_fallback,
                fallback_reason,
                llm_rerank_latency_ms,
                total_latency_ms,
            },
        }
    }
}

#[async_trait]
impl WorkingMemoryAssembler for HybridAssembler {
    async fn assemble(
        &self,
        query: &str,
        agent_id: &str,
        session_id: Option<&str>,
        budget: AssemblyBudget,
        filter: FactSourceFilter,
    ) -> Result<MemoryEnvelope, AlephError> {
        let start = std::time::Instant::now();

        // Readiness gate (Pillar 2): if a prior session's end-flush is still
        // consolidating this agent's memory, briefly wait so this session sees
        // the linked notes. Returns immediately when no flush is in progress.
        let partition = crate::memory::project_scope::session_write_id(agent_id, false, None);
        let flush_id = if crate::memory::project_scope::directory_owner(&partition).is_some() {
            partition.as_str()
        } else {
            agent_id
        };
        crate::memory::flush::global_registry()
            .await_ready(flush_id, std::time::Duration::from_secs(2))
            .await;

        if !self.config.enabled {
            let env = self.pack_envelope(
                query,
                agent_id,
                session_id,
                0,
                Vec::new(),
                "disabled",
                true,
                Some("assembler_disabled".into()),
                None,
                start.elapsed().as_millis() as u64,
            );
            emit_tracing(&env, query);
            return Ok(env);
        }

        // Stage 1: gather (with source filter applied post-gather)
        let gathered = self
            .gatherer
            .gather(&GatherInputs {
                query: query.to_string(),
                agent_id: agent_id.to_string(),
                session_id: session_id.map(str::to_string),
                pool_limit: self.config.candidate_pool_limit,
                filter,
            })
            .await;
        let candidates_considered = gathered.len();

        // Fast-path: tiny pool or forced fallback skips LLM.
        let too_small = candidates_considered < 3;
        if self.config.force_fallback || too_small {
            let reason = if self.config.force_fallback {
                "forced"
            } else {
                "tiny_pool"
            };
            let slots = skeleton_pack(
                &gathered,
                &self.config.fallback_skeleton,
                budget.total_tokens,
                self.now(),
            );
            let env = self.pack_envelope(
                query,
                agent_id,
                session_id,
                candidates_considered,
                slots,
                "skeleton_fallback_v1",
                true,
                Some(reason.into()),
                None,
                start.elapsed().as_millis() as u64,
            );
            emit_tracing(&env, query);
            return Ok(env);
        }

        // Stage 2: LLM rerank
        let rerank_start = std::time::Instant::now();
        let rerank_outcome = self.run_rerank(query, &gathered, budget.total_tokens).await;
        let rerank_latency = rerank_start.elapsed().as_millis() as u64;

        match rerank_outcome {
            Ok(slots) => {
                let env = self.pack_envelope(
                    query,
                    agent_id,
                    session_id,
                    candidates_considered,
                    slots,
                    "hybrid_v1",
                    false,
                    None,
                    Some(rerank_latency),
                    start.elapsed().as_millis() as u64,
                );
                emit_tracing(&env, query);
                Ok(env)
            }
            Err(reason) => {
                let slots = skeleton_pack(
                    &gathered,
                    &self.config.fallback_skeleton,
                    budget.total_tokens,
                    self.now(),
                );
                let env = self.pack_envelope(
                    query,
                    agent_id,
                    session_id,
                    candidates_considered,
                    slots,
                    "skeleton_fallback_v1",
                    true,
                    Some(reason.into()),
                    Some(rerank_latency),
                    start.elapsed().as_millis() as u64,
                );
                emit_tracing(&env, query);
                Ok(env)
            }
        }
    }

    fn render_style(&self) -> super::render::RenderStyle {
        self.config.render_style
    }
}

fn candidate_to_item(c: &Candidate) -> EnvelopeItem {
    EnvelopeItem {
        // rust-doctor-disable-next-line excessive-clone
        id: c.id.clone(),
        // rust-doctor-disable-next-line excessive-clone
        title: c.title.clone(),
        // rust-doctor-disable-next-line excessive-clone
        content: c.full_content.clone(),
        // rust-doctor-disable-next-line excessive-clone
        source: c.source.clone(),
        relevance: c.relevance,
        tokens: 0,
        updated_at: c.updated_at,
        note_provenance: c.note_provenance.clone(),
        extra: Default::default(),
    }
}

fn hydrate(slots: &mut [EnvelopeSlot]) {
    for slot in slots.iter_mut() {
        let mut used = 0u32;
        let budget_chars = slot.tokens_budget.saturating_mul(4) as usize;
        let mut processed = 0usize;
        for item in slot.items.iter_mut() {
            let remaining_chars = budget_chars.saturating_sub((used as usize).saturating_mul(4));
            // Cap by CHARACTERS, matching how `budget_chars` and
            // `estimate_tokens` are both denominated. A byte cap here silently
            // under-filled every non-ASCII envelope ~3x (CJK is 3 bytes/char).
            let truncated_len =
                crate::utils::text_format::truncate_chars(&item.content, remaining_chars).len();
            if truncated_len < item.content.len() {
                item.content.truncate(truncated_len);
            }
            item.tokens = estimate_tokens(&item.content);
            used = used.saturating_add(item.tokens);
            processed += 1;
            if used >= slot.tokens_budget {
                break;
            }
        }
        // Items past the break were never truncated: they still carry their
        // full gathered content with `tokens: 0`, so a retain keyed on
        // "non-empty content" would keep them and leak them verbatim into the
        // rendered prompt. Cut the unprocessed tail before filtering. This is
        // also what empties a zero-budget slot: its first item truncates to
        // empty, `used >= 0` breaks immediately, and everything behind it is
        // dropped here instead of surviving untruncated.
        slot.items.truncate(processed);
        slot.tokens_used = used;
        // Every surviving item was truncated above, and `estimate_tokens`
        // never returns 0 for non-empty text — so empty content is exactly
        // "truncated to nothing" and is dropped.
        slot.items.retain(|i| !i.content.is_empty());
    }
}

fn emit_tracing(env: &MemoryEnvelope, query: &str) {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(query.as_bytes());
    let query_hash = hex::encode(h.finalize());
    let total_tokens: u32 = env.slots.iter().map(|s| s.tokens_used).sum();
    info!(
        target: "memory.assembler",
        query_hash = %query_hash,
        agent_id = %env.agent_id,
        session_id = ?env.session_id,
        strategy = %env.meta.strategy,
        used_fallback = env.meta.used_fallback,
        fallback_reason = ?env.meta.fallback_reason,
        candidates = env.meta.candidates_considered,
        llm_rerank_ms = ?env.meta.llm_rerank_latency_ms,
        total_ms = env.meta.total_latency_ms,
        slot_count = env.slots.len(),
        total_tokens,
        "assembly completed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::assembler::envelope::{EnvelopeItem, ItemSource};
    use crate::memory::session_search_summary::synthesizer::SummaryLlm;
    use crate::providers::adapter::ProviderResponse;
    use crate::sync_primitives::Mutex;
    use std::future::Future;
    use std::pin::Pin;

    /// Records the system prompt of every request it serves.
    ///
    /// Deliberately a mock `AiProvider` and not a mock `SummaryLlm`: the bug
    /// this guards lives *below* the `SummaryLlm` boundary, so a stub at that
    /// boundary is exactly what let a "strict JSON, no prose" system message
    /// ride the prose path unnoticed.
    struct SystemPromptRecorder {
        seen: Mutex<Vec<Option<String>>>,
    }

    impl SystemPromptRecorder {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                seen: Mutex::new(Vec::new()),
            })
        }

        fn last_system(&self) -> Option<String> {
            let guard = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            guard.last().cloned().flatten()
        }
    }

    type ProviderFuture<'a> =
        Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>;

    impl AiProvider for SystemPromptRecorder {
        fn process<'a>(&'a self, payload: RequestPayload<'a>) -> ProviderFuture<'a> {
            self.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(payload.system_prompt.map(str::to_string));
            Box::pin(async move { Ok(ProviderResponse::text_only("ok".to_string())) })
        }
        fn name(&self) -> &str {
            "system-prompt-recorder"
        }
        fn color(&self) -> &str {
            "#000"
        }
    }

    #[tokio::test]
    async fn prose_path_sends_no_json_system_prompt_while_rerank_still_does() {
        let provider = SystemPromptRecorder::new();

        // Prose path: the distillation prompts spell out their own contract
        // (verbatim `LESSONS:` / `OPEN_LOOPS:` headers, a bare NONE sentinel,
        // a target token length). Any system message demanding JSON would make
        // every one of those unparseable.
        let prose = AiProviderSummaryLlm::new(provider.clone());
        SummaryLlm::complete(&*prose, "LESSONS:\n...")
            .await
            .unwrap();
        let sys = provider.last_system();
        assert!(
            sys.is_none(),
            "prose path must not pin a system message, got {sys:?}"
        );

        // Rerank path keeps its JSON contract — `parse_response` needs it.
        let reranker = AiProviderReranker::new(provider.clone());
        LlmReranker::complete(&*reranker, "rank these", None)
            .await
            .unwrap();
        assert_eq!(
            provider.last_system().as_deref(),
            Some(RERANK_SYSTEM_PROMPT),
            "rerank path must still demand strict JSON"
        );
    }

    #[test]
    fn hydrate_truncates_content_to_slot_budget() {
        let mut slots = vec![EnvelopeSlot {
            kind: SlotKind::RelevantNotes,
            items: vec![EnvelopeItem {
                id: "note://a".into(),
                title: "a".into(),
                content: "x".repeat(10_000),
                source: ItemSource::Note {
                    path: "a".into(),
                    category: "reference".into(),
                },
                relevance: 1.0,
                tokens: 0,
                updated_at: 0,
                note_provenance: None,
                extra: Default::default(),
            }],
            tokens_used: 0,
            tokens_budget: 100,
        }];
        hydrate(&mut slots);
        assert!(slots[0].items[0].content.len() <= 400);
        assert!(slots[0].tokens_used <= 100);
    }

    /// The slot budget is denominated in CHARACTERS, not bytes: `budget_chars`
    /// is `tokens_budget * 4` and [`estimate_tokens`] divides `chars().count()`
    /// by 4. Feeding that number to a byte-capped truncator under-filled every
    /// non-ASCII envelope roughly threefold (CJK is 3 bytes/char) — a silent
    /// loss of recalled memory, invisible to the ASCII-only test above.
    #[test]
    fn hydrate_budget_is_chars_not_bytes() {
        let mut slots = vec![EnvelopeSlot {
            kind: SlotKind::RelevantNotes,
            items: vec![EnvelopeItem {
                id: "note://cjk".into(),
                title: "cjk".into(),
                // 1000 CJK chars = 3000 bytes, well past either reading.
                content: "中".repeat(1000),
                source: ItemSource::Note {
                    path: "cjk".into(),
                    category: "reference".into(),
                },
                relevance: 1.0,
                tokens: 0,
                updated_at: 0,
                note_provenance: None,
                extra: Default::default(),
            }],
            tokens_used: 0,
            tokens_budget: 100,
        }];
        hydrate(&mut slots);
        // 100 tokens buys 400 chars by this module's heuristic. Byte-capping
        // yielded ~133 chars (400 bytes backed off to a boundary) and 33 tokens.
        assert_eq!(slots[0].items[0].content.chars().count(), 400);
        assert_eq!(slots[0].tokens_used, 100);
    }

    fn over_budget_item(id: &str) -> EnvelopeItem {
        EnvelopeItem {
            id: id.into(),
            title: id.into(),
            // Marker prefix + bulk: each item alone overflows the 100-token
            // (400-char) budgets used below, so any surviving untruncated item
            // is visible in the rendered output by its marker.
            content: format!("MARKER-{id} {}", "x".repeat(2000)),
            source: ItemSource::Note {
                path: id.into(),
                category: "reference".into(),
            },
            relevance: 1.0,
            tokens: 0,
            updated_at: 0,
            note_provenance: None,
            extra: Default::default(),
        }
    }

    fn envelope_with(slots: Vec<EnvelopeSlot>) -> MemoryEnvelope {
        MemoryEnvelope {
            schema_version: SCHEMA_VERSION.to_string(),
            generated_at: 0,
            query: "q".into(),
            agent_id: "default".into(),
            session_id: None,
            slots,
            meta: EnvelopeMeta {
                strategy: "hybrid_v1".into(),
                candidates_considered: 3,
                used_fallback: false,
                fallback_reason: None,
                llm_rerank_latency_ms: None,
                total_latency_ms: 0,
            },
        }
    }

    #[test]
    fn hydrate_drops_items_left_unprocessed_when_budget_exhausts_mid_slot() {
        let mut slots = vec![EnvelopeSlot {
            kind: SlotKind::RelevantNotes,
            items: vec![
                over_budget_item("note://a"),
                over_budget_item("note://b"),
                over_budget_item("note://c"),
            ],
            tokens_used: 0,
            tokens_budget: 100,
        }];
        hydrate(&mut slots);

        // The first item alone exhausts the budget; the tail must be gone,
        // not sitting there untruncated with `tokens: 0`.
        assert_eq!(slots[0].items.len(), 1);
        assert_eq!(slots[0].items[0].id, "note://a");
        let total_chars: usize = slots[0]
            .items
            .iter()
            .map(|i| i.content.chars().count())
            .sum();
        assert!(
            total_chars <= 400,
            "slot content ({total_chars} chars) exceeds the 100-token budget"
        );

        // Effect check: what actually reaches the prompt is bounded too.
        let rendered = super::super::render::render_envelope(&envelope_with(slots));
        assert!(rendered.contains("MARKER-note://a"));
        assert!(
            !rendered.contains("MARKER-note://b") && !rendered.contains("MARKER-note://c"),
            "items past the budget must not reach the rendered prompt:\n{rendered}"
        );
    }

    #[test]
    fn hydrate_renders_a_zero_budget_slot_as_empty() {
        // A disabled slot (budget 0) must inject nothing: before the
        // unprocessed-tail cut, the first item truncated to empty and broke
        // the loop, and every item behind it leaked into the prompt verbatim.
        let mut slots = vec![EnvelopeSlot {
            kind: SlotKind::RelevantNotes,
            items: vec![
                over_budget_item("note://a"),
                over_budget_item("note://b"),
                over_budget_item("note://c"),
            ],
            tokens_used: 0,
            tokens_budget: 0,
        }];
        hydrate(&mut slots);

        assert!(slots[0].items.is_empty());
        assert_eq!(slots[0].tokens_used, 0);
        let rendered = super::super::render::render_envelope(&envelope_with(slots));
        assert_eq!(
            rendered, "",
            "a zero-budget slot must render nothing at all"
        );
    }
}
