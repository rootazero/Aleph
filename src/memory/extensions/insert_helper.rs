//! Bridge helper: runs `on_capture` dispatch then persists the raw memory
//! only if the chain returns Allow. Callers should prefer this helper over
//! calling `RawMemoryStore::insert_raw_memory` directly.

use crate::error::AlephError;
use crate::memory::extensions::registry::MemoryExtensionRegistry;
use crate::memory::extensions::types::{CaptureCtx, CaptureDecision};
use crate::memory::store::raw_memory::{RawMemory, RawMemoryStore};
use crate::sync_primitives::Arc;

pub async fn insert_with_capture_filter(
    store: &Arc<dyn RawMemoryStore>,
    registry: &Arc<MemoryExtensionRegistry>,
    ctx: &CaptureCtx,
    mut raw: RawMemory,
) -> Result<CaptureDecision, AlephError> {
    loop {
        // Always filter the complete batch first. Each conflict strictly reduces
        // the trusted input, never slicing or restoring a plugin's output.
        let original = (!raw.source_keys.is_empty()).then(|| raw.clone());
        let decision = registry.dispatch_on_capture(ctx, &mut raw).await?;
        if let CaptureDecision::Block { reason } = &decision {
            tracing::info!(%reason, source = ctx.source_hint, agent = ctx.agent_id,
                "raw_memory blocked by extension pipeline");
            return Ok(decision);
        }
        let Some(original) = original else {
            raw.source_keys.clear();
            raw.source_spans.clear();
            store.insert_raw_memory(&raw).await?;
            return Ok(decision);
        };
        if raw.agent_id != original.agent_id
            || raw.session_id != original.session_id
            || raw.source != original.source
        {
            return Err(AlephError::other(
                "capture changed the identity of a sourced batch",
            ));
        }
        raw.restore_sources_after_capture(&original);
        let claimed = store.try_insert_captured(&raw).await?;
        if claimed.is_empty() {
            return Ok(decision);
        }
        let Some(unseen) = original.without_claimed_lines(&claimed)? else {
            return Ok(decision);
        };
        raw = unseen;
    }
}

pub(crate) async fn insert_with_runtime_capture_filter(
    store: &Arc<dyn RawMemoryStore>,
    registry: &Arc<MemoryExtensionRegistry>,
    runtime: Option<&std::sync::Weak<crate::memory::runtime::MemoryRuntime>>,
    ctx: &CaptureCtx,
    raw: RawMemory,
) -> Result<CaptureDecision, AlephError> {
    let Some(runtime) = runtime else {
        return insert_with_capture_filter(store, registry, ctx, raw).await;
    };
    let operation = runtime
        .upgrade()
        .and_then(|runtime| runtime.operation().ok());
    let Some(operation) = operation else {
        store.insert_raw_memory(&raw).await?;
        return Ok(CaptureDecision::Allow);
    };
    let store = store.clone();
    let registry = registry.clone();
    let ctx = ctx.clone();
    operation
        .run(async move { insert_with_capture_filter(&store, &registry, &ctx, raw).await })
        .await
}

#[cfg(test)]
#[path = "capture_lifecycle_tests.rs"]
mod lifecycle;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::extensions::traits::MemoryExtension;
    use crate::memory::namespace::NamespaceScope;
    use crate::memory::store::raw_memory::RawMemorySource;
    use crate::sync_primitives::Mutex;
    use async_trait::async_trait;

    struct FakeStore(Mutex<Vec<RawMemory>>);
    #[async_trait]
    impl RawMemoryStore for FakeStore {
        async fn insert_raw_memory(&self, raw: &RawMemory) -> Result<(), AlephError> {
            self.0.lock().unwrap().push(raw.clone());
            Ok(())
        }
        async fn get_unprocessed_raw_memories(
            &self,
            _: &str,
            _: usize,
        ) -> Result<Vec<RawMemory>, AlephError> {
            Ok(vec![])
        }
        async fn mark_raw_as_processed(&self, _: &[String]) -> Result<usize, AlephError> {
            Ok(0)
        }
        async fn count_unprocessed(&self, _: &str) -> Result<usize, AlephError> {
            Ok(0)
        }
        async fn get_raw_by_path_prefix(
            &self,
            _: &str,
            _: &str,
            _: usize,
        ) -> Result<Vec<RawMemory>, AlephError> {
            Ok(vec![])
        }
    }

    struct BlockExt;
    #[async_trait]
    impl MemoryExtension for BlockExt {
        fn name(&self) -> &str {
            "test.block"
        }
        async fn on_capture(
            &self,
            _ctx: &CaptureCtx,
            _raw: &mut RawMemory,
        ) -> Result<CaptureDecision, AlephError> {
            Ok(CaptureDecision::Block {
                reason: "test-block".into(),
            })
        }
    }

    struct RedactBatch;
    #[async_trait]
    impl MemoryExtension for RedactBatch {
        fn name(&self) -> &str {
            "test.redact"
        }
        async fn on_capture(
            &self,
            _: &CaptureCtx,
            raw: &mut RawMemory,
        ) -> Result<CaptureDecision, AlephError> {
            if raw.content.contains("forbidden") || raw.content == "user: reject subset" {
                return Ok(CaptureDecision::Block {
                    reason: "policy".into(),
                });
            }
            raw.content = format!("filtered({})", raw.content.replace("private", "***"));
            Ok(CaptureDecision::Allow)
        }
    }

    #[tokio::test]
    async fn view_memory_sources_recheck_rewritten_overlap_and_honor_both_blocks() {
        use crate::memory::store::markdown::MarkdownSessionStore;
        use crate::memory::store::raw_memory::SessionEndReason;
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn RawMemoryStore> =
            Arc::new(MarkdownSessionStore::new(dir.path()).await.unwrap());
        let reg = Arc::new(MemoryExtensionRegistry::new());
        reg.register(Arc::new(RedactBatch)).unwrap();
        let batch = |lines: &[(u64, &str)]| {
            let mut raw = RawMemory::new(
                String::new(),
                RawMemorySource::SessionEnd {
                    reason: SessionEndReason::Disconnect,
                },
            )
            .with_agent("a")
            .with_session("agent:a:main");
            for &(seq, text) in lines {
                raw.push_session_line(text, Some(seq));
            }
            raw
        };
        for lines in [
            [(1, "user: A"), (2, "user: B")],
            [(2, "user: B"), (3, "user: private C")],
        ] {
            insert_with_capture_filter(&store, &reg, &ctx(), batch(&lines))
                .await
                .unwrap();
        }
        for lines in [
            [(2, "forbidden"), (4, "user: D")],
            [(2, "user: B"), (5, "user: reject subset")],
        ] {
            let decision = insert_with_capture_filter(&store, &reg, &ctx(), batch(&lines))
                .await
                .unwrap();
            assert!(matches!(decision, CaptureDecision::Block { .. }));
        }
        let rows = store.get_unprocessed_raw_memories("a", 8).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|r| r.source_spans.is_empty() && !r.content.contains("private")));
        let c = rows.iter().find(|r| r.source_keys[0].seq == 3).unwrap();
        assert_eq!(c.content, "filtered(user: *** C)");
        assert_eq!(c.source_keys.len(), 1);
        store
            .insert_raw_memory(&batch(&[(4, "user: D"), (5, "user: E")]))
            .await
            .unwrap();
        assert_eq!(store.count_unprocessed("a").await.unwrap(), 3);
    }

    struct ConcurrentCapture(Arc<dyn RawMemoryStore>);

    #[async_trait]
    impl MemoryExtension for ConcurrentCapture {
        fn name(&self) -> &str {
            "test.concurrent"
        }
        async fn on_capture(
            &self,
            _: &CaptureCtx,
            raw: &mut RawMemory,
        ) -> Result<CaptureDecision, AlephError> {
            if raw.content == "user: B\nuser: C" {
                let mut competing = RawMemory::new(String::new(), raw.source.clone())
                    .with_session("agent:a:main")
                    .with_agent("a");
                competing.push_session_line("user: B", Some(2));
                self.0.insert_raw_memory(&competing).await?;
            }
            raw.content = format!("filtered({})", raw.content);
            Ok(CaptureDecision::Allow)
        }
    }

    #[tokio::test]
    async fn view_memory_sources_new_conflict_during_refilter_rechecks_the_remainder() {
        use crate::memory::store::markdown::MarkdownSessionStore;
        use crate::memory::store::raw_memory::SessionEndReason;
        let dir = tempfile::tempdir().unwrap();
        let store: Arc<dyn RawMemoryStore> =
            Arc::new(MarkdownSessionStore::new(dir.path()).await.unwrap());
        let reg = Arc::new(MemoryExtensionRegistry::new());
        reg.register(Arc::new(ConcurrentCapture(store.clone())))
            .unwrap();
        let mut first = RawMemory::new(
            String::new(),
            RawMemorySource::SessionEnd {
                reason: SessionEndReason::Disconnect,
            },
        )
        .with_agent("a")
        .with_session("agent:a:main");
        first.push_session_line("user: A", Some(1));
        store.insert_raw_memory(&first).await.unwrap();
        let mut batch = RawMemory::new(String::new(), first.source)
            .with_agent("a")
            .with_session("agent:a:main");
        batch.push_session_line("user: A", Some(1));
        batch.push_session_line("user: B", Some(2));
        batch.push_session_line("user: C", Some(3));
        let id = batch.id.clone();
        let decision = insert_with_capture_filter(&store, &reg, &ctx(), batch)
            .await
            .unwrap();
        assert_eq!(decision, CaptureDecision::Allow);
        let rows = store.get_raws_by_ids("a", &[id]).await.unwrap();
        assert_eq!(rows[0].content, "filtered(user: C)");
        assert_eq!(rows[0].source_keys.len(), 1);
        assert_eq!(rows[0].source_keys[0].seq, 3);
        assert_eq!(store.count_unprocessed("a").await.unwrap(), 3);
    }

    struct PrefixExt;
    #[async_trait]
    impl MemoryExtension for PrefixExt {
        fn name(&self) -> &str {
            "test.prefix"
        }
        async fn on_capture(
            &self,
            _ctx: &CaptureCtx,
            raw: &mut RawMemory,
        ) -> Result<CaptureDecision, AlephError> {
            raw.content = format!("[X] {}", raw.content);
            Ok(CaptureDecision::Allow)
        }
    }

    fn ctx() -> CaptureCtx {
        CaptureCtx {
            agent_id: "a".into(),
            namespace: NamespaceScope::Owner,
            session_id: None,
            source_hint: "transcript".into(),
        }
    }

    fn raw() -> RawMemory {
        RawMemory::new("hi".into(), RawMemorySource::Transcript)
    }

    #[tokio::test]
    async fn view_memory_sources_rewritten_batch_keeps_keys_without_original_offsets() {
        let inner = Arc::new(FakeStore(Mutex::new(Vec::new())));
        let store: Arc<dyn RawMemoryStore> = inner.clone();
        let reg = Arc::new(MemoryExtensionRegistry::new());
        reg.register(Arc::new(PrefixExt)).unwrap();
        let mut batch = RawMemory::new(
            String::new(),
            RawMemorySource::SessionEnd {
                reason: crate::memory::store::raw_memory::SessionEndReason::Disconnect,
            },
        )
        .with_session("agent:a:main")
        .with_agent("a");
        batch.push_session_line("user: A", Some(1));
        batch.push_session_line("assistant: B", Some(3));
        let keys = batch.source_keys.clone();
        insert_with_capture_filter(&store, &reg, &ctx(), batch.clone())
            .await
            .unwrap();
        reg.register(Arc::new(BlockExt)).unwrap();
        let blocked = insert_with_capture_filter(&store, &reg, &ctx(), batch)
            .await
            .unwrap();
        assert!(matches!(blocked, CaptureDecision::Block { .. }));
        let stored = inner.0.lock().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].content, "[X] user: A\nassistant: B");
        assert_eq!(stored[0].source_keys, keys);
        assert!(stored[0].source_spans.is_empty());
    }

    #[tokio::test]
    async fn no_extensions_allows_and_persists() {
        let store_inner = Arc::new(FakeStore(Mutex::new(Vec::new())));
        let store: Arc<dyn RawMemoryStore> = store_inner.clone();
        let reg = Arc::new(MemoryExtensionRegistry::new());
        let d = insert_with_capture_filter(&store, &reg, &ctx(), raw())
            .await
            .unwrap();
        assert!(matches!(d, CaptureDecision::Allow));
        assert_eq!(store_inner.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn block_extension_prevents_persistence() {
        let store_inner = Arc::new(FakeStore(Mutex::new(Vec::new())));
        let store: Arc<dyn RawMemoryStore> = store_inner.clone();
        let reg = MemoryExtensionRegistry::new();
        reg.register(Arc::new(BlockExt)).unwrap();
        let reg = Arc::new(reg);
        let d = insert_with_capture_filter(&store, &reg, &ctx(), raw())
            .await
            .unwrap();
        assert!(matches!(d, CaptureDecision::Block { .. }));
        assert_eq!(store_inner.0.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn prefix_extension_mutates_persisted_row() {
        let store_inner = Arc::new(FakeStore(Mutex::new(Vec::new())));
        let store: Arc<dyn RawMemoryStore> = store_inner.clone();
        let reg = MemoryExtensionRegistry::new();
        reg.register(Arc::new(PrefixExt)).unwrap();
        let reg = Arc::new(reg);
        let d = insert_with_capture_filter(&store, &reg, &ctx(), raw())
            .await
            .unwrap();
        assert!(matches!(d, CaptureDecision::Allow));
        let stored = store_inner.0.lock().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].content, "[X] hi");
    }
}
