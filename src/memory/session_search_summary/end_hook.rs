//! Spec B — `on_session_end` hook handler. Produces (or skips) a
//! `/end-summary` `RawMemory` when a session truly ends.
//!
//! Behaviour priority:
//!   1. Short-circuit if /end-summary already exists.
//!   2. Reuse highest-depth <aleph://session/{sid}/d{depth}/{seq>} fact (zero-LLM).
//!   3. Fall back to `SummarySynthesizer::lazy_for` (one LLM call).

use crate::sync_primitives::Arc;

use crate::error::AlephError;
use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, RawMemoryStore};

use super::synthesizer::SummarySynthesizer;

#[derive(Clone)]
pub struct SessionEndSummarizer {
    pub store: Arc<dyn RawMemoryStore>,
    pub synthesizer: Arc<SummarySynthesizer>,
}

impl SessionEndSummarizer {
    /// Idempotent. Returns Ok(()) on success even if nothing was written
    /// (i.e. the /end-summary already existed).
    pub async fn produce(&self, agent_id: &str, session_id: &str) -> Result<(), AlephError> {
        // Step 0 — short-circuit.
        if super::lookup::retrieve_summary_fact(&self.store, agent_id, session_id)
            .await?
            .is_some()
        {
            return Ok(());
        }

        // Step 1 — reuse highest-depth compactor fact, if any.
        if let Some(reused) = self.reuse_highest_depth_fact(agent_id, session_id).await? {
            self.store.insert_raw_memory_or_ignore(&reused).await?;
            return Ok(());
        }

        // Step 2 — fall back to lazy synthesis.
        let _ = self.synthesizer.lazy_for(agent_id, session_id).await?;
        Ok(())
    }

    /// Returns a freshly-constructed `RawMemory` at /end-summary path, with
    /// content reused from the highest-depth d{depth}/{seq} row in this
    /// session. Returns Ok(None) if no d* rows exist.
    async fn reuse_highest_depth_fact(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<Option<RawMemory>, AlephError> {
        let prefix = format!("aleph://session/{session_id}/d");
        let candidates = self
            .store
            .get_raw_by_path_prefix(&prefix, agent_id, 64)
            .await?;

        let best = candidates
            .into_iter()
            .filter(|r| matches!(r.source, RawMemorySource::SessionCompressed))
            .max_by_key(|r| extract_depth_from_path(r.path.as_deref().unwrap_or("")));

        Ok(best.map(|src| {
            RawMemory::new(src.content, RawMemorySource::SessionCompressed)
                .with_agent(agent_id)
                .with_session(session_id)
                .with_path(format!("aleph://session/{session_id}/end-summary"))
        }))
    }
}

use crate::memory::session_compactor::extract_depth as extract_depth_from_path;

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;

    use super::super::synthesizer::test_support::make_store;
    use crate::gateway::router::SessionKey;
    use crate::gateway::session_manager::SessionState;
    use crate::gateway::session_store::error::SessionStoreError;
    use crate::gateway::session_store::types::*;
    use crate::gateway::session_store::SessionStore;
    use crate::memory::session_search_summary::lookup::retrieve_summary_fact;
    use crate::memory::session_search_summary::synthesizer::SummaryLlm;

    // -----------------------------------------------------------------------
    // MockSummaryLlm — counts calls, returns a fixed response
    // -----------------------------------------------------------------------

    struct MockSummaryLlm {
        response: String,
        call_count: AtomicUsize,
    }

    impl MockSummaryLlm {
        fn with_response(s: impl Into<String>) -> Arc<Self> {
            Arc::new(Self {
                response: s.into(),
                call_count: AtomicUsize::new(0),
            })
        }

        fn call_count(&self) -> usize {
            self.call_count.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl SummaryLlm for MockSummaryLlm {
        async fn complete(&self, _prompt: &str) -> Result<String, AlephError> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            Ok(self.response.clone())
        }
    }

    // Exercise the production load_window, including a first switch at the read boundary.
    struct SummarySessions {
        store: SessionManager,
        switch: crate::sync_primitives::Mutex<Option<crate::projects::SelectedDirectory>>,
        root: tempfile::TempDir,
    }

    impl SummarySessions {
        fn new() -> Arc<Self> {
            let root = tempfile::tempdir().unwrap();
            Arc::new(Self {
                store: SessionManager::new(SessionManagerConfig {
                    db_path: root.path().join("sessions.db"),
                    ..Default::default()
                })
                .unwrap(),
                switch: Default::default(),
                root,
            })
        }
    }

    #[async_trait]
    impl SessionStore for SummarySessions {
        fn transcript_file(&self, _key: &SessionKey) -> Option<std::path::PathBuf> {
            None
        }
        async fn get_or_create(
            &self,
            _key: &SessionKey,
        ) -> Result<SessionMetadata, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn get_metadata(
            &self,
            key: &SessionKey,
        ) -> Result<Option<SessionMetadata>, SessionStoreError> {
            SessionStore::get_metadata(&self.store, key).await
        }
        async fn list_sessions(
            &self,
            _filter: SessionFilter,
        ) -> Result<Vec<SessionMetadata>, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn delete_session(
            &self,
            _key: &SessionKey,
        ) -> Result<DeleteResult, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn reset_session(&self, _key: &SessionKey) -> Result<bool, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn append_message(
            &self,
            _key: &SessionKey,
            _msg: MessageRecord,
        ) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn get_history(
            &self,
            key: &SessionKey,
            limit: Option<usize>,
        ) -> Result<Vec<MessageRecord>, SessionStoreError> {
            let switch = self.switch.lock().unwrap().take();
            if let Some(selection) = switch {
                self.store
                    .compare_directory(key, 0, Some(selection))
                    .await?;
                self.store
                    .add_message(key, "assistant", "private project answer")
                    .await
                    .unwrap();
            }
            SessionStore::get_history(&self.store, key, limit).await
        }
        async fn search_messages(
            &self,
            _query: &str,
            _max_results: usize,
        ) -> Result<Vec<SearchHit>, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn list_checkpoints(
            &self,
            _key: &SessionKey,
        ) -> Result<Vec<CheckpointSummary>, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn branch_from_checkpoint(
            &self,
            _key: &SessionKey,
            _checkpoint_id: &str,
            _new_key: &SessionKey,
        ) -> Result<SessionMetadata, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn restore_checkpoint(
            &self,
            _key: &SessionKey,
            _checkpoint_id: &str,
        ) -> Result<SessionMetadata, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn close_session(
            &self,
            _key: &SessionKey,
            _topic: Option<&str>,
        ) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn set_topic(
            &self,
            _key: &SessionKey,
            _topic: &str,
        ) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn set_state(
            &self,
            _key: &SessionKey,
            _state: SessionState,
        ) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn get_state(&self, _key: &SessionKey) -> Result<SessionState, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn get_identity_context(
            &self,
            _session_key: &str,
            _source_channel: &str,
        ) -> Result<aleph_protocol::IdentityContext, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn get_current_epoch(
            &self,
            _base_key_pattern: &str,
        ) -> Result<u32, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn get_session_topic(
            &self,
            _key: &SessionKey,
        ) -> Result<Option<String>, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn cleanup_expired(&self) -> Result<usize, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn patch_session(
            &self,
            _key: &SessionKey,
            _patch: &SessionPatch,
        ) -> Result<bool, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn get_session_preview(
            &self,
            _key: &SessionKey,
            _message_limit: usize,
        ) -> Result<SessionPreview, SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn set_idle(&self, _key: &SessionKey) -> Result<(), SessionStoreError> {
            Err(SessionStoreError::DatabaseError("stub".into()))
        }
        async fn stamp_and_bill_in_range(
            &self,
            _key: &SessionKey,
            _after_seq: u64,
            _before_seq: u64,
            _metadata: &serde_json::Value,
            _bill: Option<&crate::gateway::session_store::RunBill>,
        ) -> Result<crate::gateway::session_store::StampOutcome, SessionStoreError> {
            // No row here carries a source seq, so no row is in any range —
            // with or without a bill: nothing is stamped, so nothing is billed.
            Ok(crate::gateway::session_store::StampOutcome::NoRowInRange)
        }
    }

    #[tokio::test]
    async fn directory_memory_lazy_window_discards_a_first_switch_during_read() {
        let sessions = SummarySessions::new();
        let key = SessionKey::main("lazy-switch");
        let session = key.to_key_string();
        sessions.store.get_or_create(&key).await.unwrap();
        for text in ["old", "hello", "world"] {
            sessions
                .store
                .add_message(&key, "user", text)
                .await
                .unwrap();
        }
        let personal = "lazy-switch__u-owner";
        assert_eq!(
            sessions
                .load_window(personal, &session, 2, 4)
                .await
                .unwrap(),
            [("user".into(), "hello".into())]
        );
        let path = sessions.root.path().to_owned();
        *sessions.switch.lock().unwrap() = Some(crate::projects::SelectedDirectory {
            cwd: path.clone(),
            project_root: path,
        });
        let pairs = sessions
            .load_window(personal, &session, 4, 128)
            .await
            .unwrap();
        assert!(sessions.switch.lock().unwrap().is_none());
        assert!(pairs.is_empty(), "unverified history escaped: {pairs:?}");
    }

    // -----------------------------------------------------------------------
    // Helper
    // -----------------------------------------------------------------------

    fn make_summarizer(
        store: Arc<dyn RawMemoryStore>,
        session_store: Arc<dyn SessionStore>,
        llm: Arc<dyn SummaryLlm>,
    ) -> SessionEndSummarizer {
        let synthesizer = Arc::new(SummarySynthesizer::new(store.clone(), session_store, llm));
        SessionEndSummarizer { store, synthesizer }
    }

    // -----------------------------------------------------------------------
    // Test 1: short_circuits_when_summary_exists
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn short_circuits_when_summary_exists() {
        let (_raw_dir, store) = make_store().await;
        let session_store = SummarySessions::new();
        let llm = MockSummaryLlm::with_response("LLM should not be called");

        // Pre-seed an /end-summary row.
        let raw = RawMemory::new(
            "Existing summary".to_string(),
            RawMemorySource::SessionCompressed,
        )
        .with_agent("agent-1")
        .with_session("sk1")
        .with_path("aleph://session/sk1/end-summary");
        store.insert_raw_memory(&raw).await.unwrap();

        let summarizer = make_summarizer(store.clone(), session_store, llm.clone());
        summarizer.produce("agent-1", "sk1").await.unwrap();

        // LLM must not be called.
        assert_eq!(
            llm.call_count(),
            0,
            "LLM must not be called when /end-summary already exists"
        );

        // Existing row must be unchanged.
        let existing = retrieve_summary_fact(&store, "agent-1", "sk1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(existing.content, "Existing summary");
    }

    // -----------------------------------------------------------------------
    // Test 2: reuses_highest_depth_fact_without_llm
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn reuses_highest_depth_fact_without_llm() {
        let (_raw_dir, store) = make_store().await;
        let session_store = SummarySessions::new();
        let llm = MockSummaryLlm::with_response("LLM should not be called");

        // Seed d0 and d2 rows.
        let d0 = RawMemory::new("d0 detail".to_string(), RawMemorySource::SessionCompressed)
            .with_agent("agent-1")
            .with_session("sk2")
            .with_path("aleph://session/sk2/d0/0");
        store.insert_raw_memory(&d0).await.unwrap();

        let d2 = RawMemory::new(
            "d2 abstract".to_string(),
            RawMemorySource::SessionCompressed,
        )
        .with_agent("agent-1")
        .with_session("sk2")
        .with_path("aleph://session/sk2/d2/0");
        store.insert_raw_memory(&d2).await.unwrap();

        let summarizer = make_summarizer(store.clone(), session_store, llm.clone());
        summarizer.produce("agent-1", "sk2").await.unwrap();

        // Written row's content must be from d2 (highest depth wins).
        let written = retrieve_summary_fact(&store, "agent-1", "sk2")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            written.content, "d2 abstract",
            "highest-depth fact must be reused"
        );
        assert_eq!(
            written.path.as_deref(),
            Some("aleph://session/sk2/end-summary")
        );

        // LLM must not be called.
        assert_eq!(
            llm.call_count(),
            0,
            "LLM must not be called when d* facts exist"
        );
    }

    // -----------------------------------------------------------------------
    // Test 3: falls_back_to_synthesizer_when_no_d_facts
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn falls_back_to_synthesizer_when_no_d_facts() {
        let (_raw_dir, store) = make_store().await;
        let session_store = SummarySessions::new();
        let key = SessionKey::Main {
            agent_id: "agent-1".into(),
            main_key: "sk3".into(),
            epoch: 0,
        };
        session_store.store.get_or_create(&key).await.unwrap();
        session_store
            .store
            .add_message(&key, "user", "Hello")
            .await
            .unwrap();
        session_store
            .store
            .add_message(&key, "assistant", "Hi there")
            .await
            .unwrap();
        let llm = MockSummaryLlm::with_response("Fallback summary text");

        let summarizer = make_summarizer(store.clone(), session_store, llm.clone());
        summarizer.produce("agent-1", "sk3").await.unwrap();

        // /end-summary must be written with the LLM output.
        let written = retrieve_summary_fact(&store, "agent-1", "sk3")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(written.content, "Fallback summary text");

        // LLM must be called exactly once.
        assert_eq!(
            llm.call_count(),
            1,
            "LLM must be called exactly once for fallback"
        );
    }

    // -----------------------------------------------------------------------
    // Unit tests for extract_depth_from_path
    // -----------------------------------------------------------------------

    #[test]
    fn extract_depth_parses_d0() {
        assert_eq!(extract_depth_from_path("aleph://session/sid/d0/0"), 0);
    }

    #[test]
    fn extract_depth_parses_d2() {
        assert_eq!(extract_depth_from_path("aleph://session/sid/d2/0"), 2);
    }

    #[test]
    fn extract_depth_returns_0_for_end_summary() {
        assert_eq!(
            extract_depth_from_path("aleph://session/sid/end-summary"),
            0
        );
    }
}
