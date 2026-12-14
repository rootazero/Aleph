use super::{CompressResult, SessionCompactor};
use crate::error::AlephError;
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::router::SessionKey;
use crate::memory::extensions::insert_helper::insert_with_runtime_capture_filter;
use crate::memory::extensions::types::CaptureCtx;
use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};
use crate::sync_primitives::Arc;
use tokio::task::JoinSet;
use tracing::{info, warn};

/// Maximum in-flight pre-compress raw-memory writes per cycle. Each spawned
/// task holds a writer handle and a captured-filter registry clone; without
/// a cap, a long session can produce 50+ tasks and the unbounded fan-out
/// holds the LLM context window open until they finish. The cap is per-call
/// (the per-cycle totals are bounded by the semantic chunk count, which the
/// chunker already caps at `leaf_chunk_tokens`).
const MAX_INFLIGHT_PRECOMPRESS: usize = 8;

/// Run one pre-compress raw-memory write. Extracted as a free function so the
/// 'static future captures no `&self` reference — a future patch that adds
/// one would break the spawn boundary, not silently hold a stale reference.
async fn write_precompress_raw(
    writer: Arc<dyn RawMemoryStore>,
    registry: Option<Arc<crate::memory::extensions::MemoryExtensionRegistry>>,
    runtime: Option<std::sync::Weak<crate::memory::runtime::MemoryRuntime>>,
    raw: RawMemory,
) {
    if let Some(registry) = registry {
        let ctx = CaptureCtx {
            // raw.agent_id and raw.session_id are plain String (not Option)
            // on the per-compress write path. The orchestrator already
            // populates both via .with_agent / .with_session above; the
            // pre-compress raw is the same struct.
            agent_id: raw.agent_id.clone(),
            namespace: crate::memory::namespace::NamespaceScope::Owner,
            session_id: raw.session_id.clone(),
            source_hint: "pre_compress".into(),
        };
        if let Err(e) =
            insert_with_runtime_capture_filter(&writer, &registry, runtime.as_ref(), &ctx, raw)
                .await
        {
            tracing::warn!("pre_compress raw_memory write failed: {e}");
        }
    } else if let Err(e) = writer.insert_raw_memory(&raw).await {
        tracing::warn!("pre_compress raw_memory write failed: {e}");
    }
}

impl SessionCompactor {
    /// Compress synchronously scoped calls and callers using the legacy root.
    pub async fn post_turn_compress(
        &self,
        agent: &AgentInstance,
        session_key: &SessionKey,
        project_root: Option<&std::path::Path>,
    ) -> Result<CompressResult, AlephError> {
        let partition = crate::memory::project_scope::session_write_id(
            agent.id(),
            self.project_scoped,
            project_root,
        );
        self.post_turn_compress_partition(agent, session_key, partition)
            .await
    }

    /// `agent_id` is the run's resolved partition captured before spawning.
    // rust-doctor-disable-next-line high-cyclomatic-complexity
    pub(crate) async fn post_turn_compress_partition(
        &self,
        agent: &AgentInstance,
        session_key: &SessionKey,
        agent_id: String,
    ) -> Result<CompressResult, AlephError> {
        if !self.config.enabled {
            return Ok(CompressResult::default());
        }

        let session_id = session_key.to_key_string();
        tracing::info!(target: "session_compactor", session = %session_id, "compress_start");

        // Acquire per-(session_id, agent_id) lock for the whole function body.
        // Two concurrent sessions that share an agent_id would otherwise derive
        // the same `next_seq` from `count_valid_facts_at_depth` and race the
        // UNIQUE constraint on the `path = d{depth}/{next_seq}` insert. The
        // lock map is lazy — first caller creates the per-key Mutex, subsequent
        // callers clone the Arc. Mirrors `CompressionService::ingest_locks`.
        let per_key_lock = {
            let mut map = self.compress_locks.lock().await;
            map.entry((session_id.clone(), agent_id.clone()))
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _per_key_guard = per_key_lock.lock().await;
        let ratio = self.config.token_estimate_ratio;

        let pairs = crate::memory::project_scope::history::pairs(
            agent.session_store().as_ref(),
            session_key,
            &agent_id,
            None,
        )
        .await
        .map_err(|error| AlephError::other(format!("compaction history: {error}")))?;
        if pairs.len() <= self.config.fresh_tail_count {
            return Ok(CompressResult::default());
        }

        let split =
            super::context_window::partition_fresh_tail_pairs(&pairs, self.config.fresh_tail_count);
        if split == 0 {
            return Ok(CompressResult::default());
        }

        // Bounded fan-out for the pre-compress writes. JoinSet::abort_all on
        // drop (or on graceful shutdown via a future cancellation token)
        // prevents the previously unbounded `tokio::spawn` list from leaking
        // background tasks after a daemon cancel.
        let mut precompress_set: JoinSet<()> = JoinSet::new();

        let compressible = &pairs[..split];

        let compressible_messages: Vec<crate::providers::message::UnifiedMessage> = compressible
            .iter()
            .map(|(role, content)| {
                if role == "assistant" {
                    crate::providers::message::UnifiedMessage::assistant(content)
                } else {
                    crate::providers::message::UnifiedMessage::user(content)
                }
            })
            .collect();

        let units = crate::context::compact::tool_aware_chunker::parse_semantic_units(
            &compressible_messages,
        );
        let chunker = crate::context::compact::tool_aware_chunker::ToolAwareChunker::new(
            self.config.leaf_chunk_tokens,
            ratio,
        );
        let semantic_chunks = chunker.chunk(&units, &compressible_messages);

        if semantic_chunks.is_empty() {
            return Ok(CompressResult::default());
        }

        let existing_d0 = self
            .count_valid_facts_at_depth(&session_id, &agent_id, 0)
            .await?;
        let mut next_seq = existing_d0.min(u32::MAX as usize) as u32;
        let mut d0_created = 0u32;

        for semantic_chunk in &semantic_chunks {
            let chunk: Vec<(String, String)> = semantic_chunk
                .message_indices()
                .into_iter()
                .filter_map(|idx| compressible.get(idx).cloned())
                .collect();

            if chunk.is_empty() {
                continue;
            }

            let raw_content: String = {
                use std::fmt::Write as _;
                let mut buf = String::new();
                for (i, (role, text)) in chunk.iter().enumerate() {
                    if i > 0 {
                        buf.push_str("\n\n");
                    }
                    let _ = write!(buf, "[{role}]: {text}");
                }
                buf
            };

            if let Some(ref writer) = self.raw_memory_writer {
                if !raw_content.is_empty() {
                    let raw = RawMemory::new(raw_content.clone(), RawMemorySource::PreCompress)
                        .with_agent(&agent_id)
                        .with_session(&session_id);
                    // rust-doctor-disable-next-line excessive-clone
                    let writer = writer.clone();
                    // rust-doctor-disable-next-line excessive-clone
                    let registry_opt = self.capture_registry.clone();
                    // Backpressure: if the JoinSet is full, await one slot
                    // before adding the next. Keeps the in-flight count at
                    // MAX_INFLIGHT_PRECOMPRESS regardless of session length.
                    if precompress_set.len() >= MAX_INFLIGHT_PRECOMPRESS {
                        // `None` means the set drained on its own, which is the
                        // same "there is room now" the await is here for.
                        let _ = precompress_set.join_next().await;
                    }
                    precompress_set.spawn(write_precompress_raw(
                        writer,
                        registry_opt,
                        self.memory_runtime.clone(),
                        raw,
                    ));
                }
            }

            let summary_text = self.generate_summary(&chunk, 0, None).await;
            let source_tokens: usize = chunk
                .iter()
                .map(|(_, c)| super::context_window::estimate_tokens(c, ratio))
                .sum();

            let fact = super::summary_engine::summary_to_fact(
                &session_id,
                0,
                next_seq,
                summary_text,
                chunk.len(),
                source_tokens,
                &agent_id,
            );

            // rust-doctor-disable-next-line excessive-clone
            let raw = RawMemory::new(fact.content.clone(), RawMemorySource::SessionCompressed)
                .with_agent(&agent_id)
                .with_session(&session_id)
                // rust-doctor-disable-next-line excessive-clone
                .with_path(fact.path.clone());
            let insert_ok = if let Some(ref registry) = self.capture_registry {
                let ctx = CaptureCtx {
                    // rust-doctor-disable-next-line excessive-clone
                    agent_id: agent_id.clone(),
                    namespace: crate::memory::namespace::NamespaceScope::Owner,
                    // rust-doctor-disable-next-line excessive-clone
                    session_id: Some(session_id.clone()),
                    source_hint: "session_compressed".into(),
                };
                match insert_with_runtime_capture_filter(
                    &self.database,
                    registry,
                    self.memory_runtime.as_ref(),
                    &ctx,
                    raw,
                )
                .await
                {
                    Ok(_) => true,
                    Err(e) => {
                        warn!(
                            error = %e,
                            session = %session_id,
                            seq = next_seq,
                            "Failed to store d0 summary to raw_memories"
                        );
                        false
                    }
                }
            } else {
                match self.database.insert_raw_memory(&raw).await {
                    Ok(()) => true,
                    Err(e) => {
                        warn!(
                            error = %e,
                            session = %session_id,
                            seq = next_seq,
                            "Failed to store d0 summary to raw_memories"
                        );
                        false
                    }
                }
            };
            if insert_ok {
                d0_created += 1;

                self.store_raw_chunk(&session_id, &agent_id, next_seq as usize, &raw_content)
                    .await?;

                if let Some(ref indexer) = self.indexer {
                    indexer
                        .index_turn_text(
                            &session_id,
                            next_seq,
                            &raw_content,
                            "",
                            "owner",
                            &agent_id,
                        )
                        .await;
                }
            }

            next_seq += 1;
        }

        // Drain the pre-compress JoinSet before reporting d0_created: the
        // chunks' `applied` count is already incremented synchronously, so
        // this only affects any in-flight pre-compress writes that lag the
        // summary loop. The `AbortHandle` is `None` on a fully-drained set,
        // so the await returns immediately in the common case.
        while precompress_set.join_next().await.is_some() {
            // drain
        }

        info!(
            session = %session_id,
            d0_created,
            chunks = semantic_chunks.len(),
            compressible_messages = compressible.len(),
            "Post-turn compression: d0 summaries generated"
        );

        let mut d1_created = 0u32;
        let total_d0 = self
            .count_valid_facts_at_depth(&session_id, &agent_id, 0)
            .await?;
        if total_d0 >= self.config.d1_min_fanout {
            d1_created = self
                .try_condense(&session_id, &agent_id, 0, 1, self.config.d1_min_fanout)
                .await?;
        }

        let mut d2_created = 0u32;
        if self.config.max_summary_depth >= 2 {
            let total_d1 = self
                .count_valid_facts_at_depth(&session_id, &agent_id, 1)
                .await?;
            if total_d1 >= self.config.d2_min_fanout {
                d2_created = self
                    .try_condense(&session_id, &agent_id, 1, 2, self.config.d2_min_fanout)
                    .await?;
            }
        }

        Ok(CompressResult {
            d0_created,
            d1_created,
            d2_created,
        })
    }
}
