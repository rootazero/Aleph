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
    // Extensions may rewrite a batch arbitrarily. Only Core can attest its offsets.
    let original = (!raw.source_keys.is_empty()).then(|| raw.clone());
    let decision = registry.dispatch_on_capture(ctx, &mut raw).await?;
    if let Some(original) = original {
        if raw.agent_id != original.agent_id
            || raw.session_id != original.session_id
            || raw.source != original.source
        {
            return Err(AlephError::other(
                "capture changed the identity of a sourced batch",
            ));
        }
        raw.restore_sources_after_capture(&original);
    } else {
        raw.source_keys.clear();
        raw.source_spans.clear();
    }
    match &decision {
        CaptureDecision::Allow => {
            store.insert_raw_memory(&raw).await?;
        }
        CaptureDecision::Block { reason } => {
            tracing::info!(
                "raw_memory blocked by extension pipeline (reason={reason}, \
                 source_hint={source}, agent={agent})",
                source = ctx.source_hint,
                agent = ctx.agent_id,
            );
        }
    }
    Ok(decision)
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
