use super::{handle_owned_reembed, handle_reembed_cancel, handle_reembed_status};
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::protocol::JsonRpcRequest;
use crate::memory::embedding_provider::tests::MockEmbeddingProvider;
use crate::memory::notes::store::NoteStore;
use crate::memory::notes::{KnowledgeNote, NoteIndexer};
use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig, MemoryState};
use crate::memory::store::SqliteMemoryBackend;
use crate::memory::EmbeddingProvider;
use crate::sync_primitives::{Arc, AtomicBool, Ordering};
use std::future::Future;
use std::time::Duration;
use tokio::sync::Notify;

#[tokio::test]
async fn reembed_stop_observes_migration_and_forwarder() {
    let root = tempfile::TempDir::new().unwrap();
    let metadata = root.path().join("metadata.db");
    let note_dir = root.path().join("notes");
    let mut runtime = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: metadata.clone(),
            note_memory_dir: note_dir.clone(),
            retrieval_tuning: Default::default(),
        },
        Arc::new(crate::capability::ownership::OwnershipTree::new()),
    );
    let migration = Arc::new((Notify::new(), Notify::new(), AtomicBool::new(false)));
    let progress = Arc::new((Notify::new(), Notify::new(), AtomicBool::new(false)));
    let state = Arc::get_mut(&mut Arc::get_mut(&mut runtime).unwrap().reembed).unwrap();
    state.migration_gate = Some(migration.clone());
    state.progress_gate = Some(progress.clone());
    let state = runtime.reembed.clone();
    runtime.start().await.unwrap();
    let operation = runtime.operation().unwrap();
    let indexer = NoteIndexer::new(note_dir.clone(), operation.backend().clone());
    operation
        .run(async move {
            indexer
                .write_note(
                    "default",
                    "reference",
                    &KnowledgeNote {
                        title: "owned-reembed".into(),
                        category: "reference".into(),
                        facts: vec!["A migration must finish its actual vector write.".into()],
                        ..KnowledgeNote::default()
                    },
                )
                .await?;
            Ok(())
        })
        .await
        .unwrap();
    let events = Arc::new(GatewayEventBus::new());
    let mut notifications = events.subscribe();
    let embedder: Arc<dyn EmbeddingProvider> =
        Arc::new(MockEmbeddingProvider::new(1024, "owned-lifecycle"));
    let expected_signature =
        crate::memory::embedding_signature::provider_signature(embedder.as_ref());
    let response = handle_owned_reembed(
        JsonRpcRequest::new("memory.reembed", None, Some(serde_json::json!(1))),
        operation,
        note_dir.clone(),
        embedder.clone(),
        events.clone(),
        state.clone(),
    )
    .await;
    assert!(response.is_success(), "{:?}", response.error);
    let task_id = response.result.unwrap()["task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    tokio::time::timeout(Duration::from_secs(10), migration.0.notified())
        .await
        .unwrap();
    assert!(
        migration.2.load(Ordering::SeqCst),
        "the migration must carry admission"
    );
    let stale_cancel = handle_reembed_cancel(
        JsonRpcRequest::new(
            "memory.reembed.cancel",
            Some(serde_json::json!({"task_id": "expired-task"})),
            Some(serde_json::json!(2)),
        ),
        &state,
    );
    assert!(
        stale_cancel.is_error(),
        "an expired task cannot cancel the current task"
    );
    let status = || {
        handle_reembed_status(
            JsonRpcRequest::new(
                "memory.reembed.status",
                Some(serde_json::json!({"task_id": task_id})),
                None,
            ),
            &state,
        )
        .result
        .unwrap()
    };
    assert_eq!(status()["status"], "running");
    assert_eq!(status()["cancelling"], false);
    {
        let mut stop = Box::pin(runtime.stop());
        assert!(stop
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            .is_pending());
        assert_eq!(runtime.status().state, MemoryState::Draining);
    }
    migration.1.notify_one();
    tokio::time::timeout(Duration::from_secs(10), progress.0.notified())
        .await
        .unwrap();
    assert!(
        progress.2.load(Ordering::SeqCst),
        "the forwarder must carry the same admission"
    );
    let completion = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let message: serde_json::Value =
                serde_json::from_str(&notifications.recv().await.unwrap()).unwrap();
            if message["topic"] == "memory.reembed.completed" {
                break message;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(completion["data"]["facts_updated"], 1);
    assert_eq!(completion["data"]["errors"], serde_json::json!([]));
    let terminal = status();
    assert_eq!(terminal["status"], "finished");
    assert_eq!(terminal["outcome"]["facts_updated"], 1);
    assert_eq!(terminal["outcome"]["facts_skipped"], 0);
    {
        let mut retry = Box::pin(runtime.stop());
        assert!(
            retry
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
                .is_pending(),
            "a finished migration must not detach its blocked progress forwarder"
        );
    }
    progress.1.notify_one();
    let stopped = tokio::time::timeout(Duration::from_secs(10), runtime.stop())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.state, MemoryState::Off);
    let forwarded: serde_json::Value = serde_json::from_str(
        &tokio::time::timeout(Duration::from_secs(10), notifications.recv())
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(forwarded["topic"], "memory.reembed.progress");
    assert_eq!(forwarded["data"]["completed"], 1);
    let check = SqliteMemoryBackend::new(&metadata).unwrap();
    assert!(check
        .stale_vector_paths("default")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        check.get_embedding_signature().unwrap().as_deref(),
        Some(expected_signature.as_str())
    );
    check.close().unwrap();

    runtime.start().await.unwrap();
    let observed = super::runtime::handle_memory(
        JsonRpcRequest::new(
            "memory.reembed.status",
            Some(serde_json::json!({"task_id": task_id})),
            Some(serde_json::json!(3)),
        ),
        runtime.clone(),
        Arc::new(tokio::sync::RwLock::new(crate::Config::default())),
        Arc::new(GatewayEventBus::new()),
    )
    .await;
    assert!(observed.is_success(), "{:?}", observed.error);
    let snapshot = observed.result.unwrap();
    assert_eq!(snapshot["status"], "finished");
    assert_eq!(snapshot["task_id"], task_id);
    assert_eq!(snapshot["outcome"]["facts_updated"], 1);

    let second = handle_owned_reembed(
        JsonRpcRequest::new("memory.reembed", None, None),
        runtime.operation().unwrap(),
        note_dir,
        embedder,
        events,
        state.clone(),
    )
    .await;
    let second_id = second.result.unwrap()["task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(second_id, task_id);
    tokio::time::timeout(Duration::from_secs(10), migration.0.notified())
        .await
        .unwrap();
    let cancel = |task_id: &str| {
        handle_reembed_cancel(
            JsonRpcRequest::new(
                "memory.reembed.cancel",
                Some(serde_json::json!({"task_id": task_id})),
                None,
            ),
            &state,
        )
    };
    assert!(cancel(&task_id).is_error());
    let active = || {
        handle_reembed_status(
            JsonRpcRequest::new("memory.reembed.status", None, None),
            &state,
        )
        .result
        .unwrap()
    };
    assert_eq!(active()["task_id"], second_id);
    assert_eq!(active()["cancelling"], false);
    assert!(cancel(&second_id).is_success());
    assert_eq!(active()["cancelling"], true);
    migration.1.notify_one();
    progress.1.notify_one();
    runtime.stop().await.unwrap();
    assert_eq!(active()["status"], "finished");
    assert_eq!(active()["outcome"]["cancelled"], true);
}
