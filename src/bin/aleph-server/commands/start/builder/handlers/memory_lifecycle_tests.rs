use std::sync::Arc;

use alephcore::capability::ownership::OwnershipTree;
use alephcore::gateway::event_bus::GatewayEventBus;
use alephcore::gateway::protocol::{JsonRpcRequest, SERVICE_UNAVAILABLE};
use alephcore::gateway::security::{SecurityStore, SharedTokenManager};
use alephcore::gateway::GatewayServer;
use alephcore::memory::extensions::MemoryExtensionRegistry;
use alephcore::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig, MemoryServicesConfig};
use alephcore::memory::store::markdown::MarkdownSessionStore;
use alephcore::memory::store::raw_memory::RawMemoryStore;
use alephcore::routing::DEFAULT_AGENT_ID;
use serde_json::json;

fn fixture_vault(root: &std::path::Path) -> Arc<SharedTokenManager> {
    let vault = SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        root.join("test.vault"),
    );
    vault.generate_token().unwrap();
    Arc::new(vault)
}

#[tokio::test]
async fn off_graph_and_memory_rpc_fail_explicitly() {
    let root = tempfile::tempdir().unwrap();
    let metadata = root.path().join("derived.db");
    let runtime = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: metadata.clone(),
            note_memory_dir: root.path().join("notes"),
            retrieval_tuning: Default::default(),
        },
        Arc::new(OwnershipTree::new()),
    );
    let raw: Arc<dyn RawMemoryStore> = Arc::new(
        MarkdownSessionStore::new(&root.path().join("raw"))
            .await
            .unwrap(),
    );
    let mut config = alephcore::Config::default();
    config.memory.embedding.providers.clear();
    config.memory.dreaming.enabled = false;
    config.memory.profile.enabled = false;
    let config = Arc::new(tokio::sync::RwLock::new(config));
    runtime
        .configure_services(MemoryServicesConfig {
            app_config: config.clone(),
            raw_store: raw.clone(),
            session_store: None,
            provider: None,
            provider_secrets: None,
            extensions: Arc::new(MemoryExtensionRegistry::new()),
            state_db: None,
            default_agent_id: DEFAULT_AGENT_ID.to_string(),
            curated_root: root.path().join("agents"),
            snapshot_dir: root.path().join("sessions"),
        })
        .unwrap();
    let mut server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
    super::register_memory_handlers(
        &mut server,
        &raw,
        &Arc::new(GatewayEventBus::new()),
        &config,
        None,
        &runtime,
        &fixture_vault(root.path()),
        false,
    );
    super::register_graph_handlers(&mut server, &runtime);

    assert!(
        !metadata.exists(),
        "registration must leave the source cold"
    );
    for method in [
        "memory.stats",
        "memory.listFacts",
        "memory.list_corrections",
        "memory.compress",
        "memory.reembed",
        "graph.query",
        "graph.search",
        "graph.node_detail",
        "graph.update_note",
        "graph.rename_note",
        "graph.delete_note",
    ] {
        let response = server
            .handlers_mut()
            .handle(&JsonRpcRequest::new(
                method,
                Some(json!({})),
                Some(json!(1)),
            ))
            .await;
        let error = response
            .error
            .unwrap_or_else(|| panic!("{method} served a stopped source"));
        assert_eq!(error.code, SERVICE_UNAVAILABLE, "{method}");
        assert_eq!(error.message, "memory_unavailable", "{method}");
        assert_eq!(error.data.unwrap()["state"], "off", "{method}");
    }
    assert!(
        !metadata.exists(),
        "unavailable RPCs must not open the source"
    );

    for _ in 0..2 {
        runtime.start().await.unwrap();
        for method in ["memory.stats", "graph.query"] {
            let response = server
                .handlers_mut()
                .handle(&JsonRpcRequest::new(
                    method,
                    Some(json!({})),
                    Some(json!(2)),
                ))
                .await;
            assert!(response.error.is_none(), "{method}: {:?}", response.error);
        }
        runtime.stop().await.unwrap();
        let response = server
            .handlers_mut()
            .handle(&JsonRpcRequest::new(
                "graph.query",
                Some(json!({})),
                Some(json!(3)),
            ))
            .await;
        assert_eq!(response.error.unwrap().message, "memory_unavailable");
    }
    drop(server);
}

#[tokio::test]
async fn reembed_rejects_stale_or_pending_target_before_start() {
    use alephcore::EmbeddingProviderConfig;

    let endpoint = wiremock::MockServer::start().await;
    let root = tempfile::tempdir().unwrap();
    let ownership = Arc::new(OwnershipTree::new());
    let runtime = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: root.path().join("derived.db"),
            note_memory_dir: root.path().join("notes"),
            retrieval_tuning: Default::default(),
        },
        ownership.clone(),
    );
    let raw: Arc<dyn RawMemoryStore> = Arc::new(
        MarkdownSessionStore::new(&root.path().join("raw"))
            .await
            .unwrap(),
    );
    let mut provider = EmbeddingProviderConfig::ollama();
    provider.api_base = endpoint.uri().replace("127.0.0.1", "localhost");
    let provider_id = provider.id.clone();
    let mut config = alephcore::Config::default();
    config.memory.embedding.active_provider_id = provider_id.clone();
    config.memory.embedding.providers = vec![provider];
    let vault = fixture_vault(root.path());
    let facade =
        alephcore::capability::zahir_facade::ZahirFacade::new(Default::default(), ownership);
    let manager = runtime
        .mount_embedding_resources(config.memory.embedding.clone(), facade, &vault)
        .unwrap();
    assert!(manager.require_active_provider().await.is_err());
    config.memory.dreaming.enabled = false;
    config.memory.profile.enabled = false;
    let config = Arc::new(tokio::sync::RwLock::new(config));
    runtime
        .configure_services(MemoryServicesConfig {
            app_config: config.clone(),
            raw_store: raw.clone(),
            session_store: None,
            provider: None,
            provider_secrets: None,
            extensions: Arc::new(MemoryExtensionRegistry::new()),
            state_db: None,
            default_agent_id: DEFAULT_AGENT_ID.to_string(),
            curated_root: root.path().join("agents"),
            snapshot_dir: root.path().join("sessions"),
        })
        .unwrap();
    let mut server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
    super::register_memory_handlers(
        &mut server,
        &raw,
        &Arc::new(GatewayEventBus::new()),
        &config,
        None,
        &runtime,
        &vault,
        false,
    );
    runtime.start().await.unwrap();
    let old = manager.require_active_provider().await.unwrap();

    let handlers = server.handlers_mut();
    let stale = handlers
        .handle(&JsonRpcRequest::new(
            "memory.reembed",
            Some(json!({ "expected_provider_id": "stale" })),
            Some(json!(1)),
        ))
        .await;
    assert_eq!(stale.error.unwrap().message, "embedding_target_changed");
    config.write().await.memory.embedding.providers[0].models = vec!["new-model".into()];
    let pending = handlers
        .handle(&JsonRpcRequest::new(
            "memory.reembed",
            Some(json!({ "expected_provider_id": provider_id })),
            Some(json!(2)),
        ))
        .await;
    assert_eq!(pending.error.unwrap().message, "embedding_restart_required");
    assert!(endpoint.received_requests().await.unwrap().is_empty());

    runtime.stop().await.unwrap();
    assert!(manager.require_active_provider().await.is_err());
    assert!(old.embed("stopped").await.is_err());
    runtime.start().await.unwrap();
    assert_eq!(
        manager
            .require_active_provider()
            .await
            .unwrap()
            .model_name(),
        "new-model"
    );
    assert!(old.embed("stale").await.is_err());
    assert!(endpoint.received_requests().await.unwrap().is_empty());
    let legacy = handlers
        .handle(&JsonRpcRequest::new("memory.reembed", None, Some(json!(3))))
        .await;
    assert!(legacy.result.unwrap()["task_id"].is_string());
    runtime.stop().await.unwrap();
}
