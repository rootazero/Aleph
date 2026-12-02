//! In-process fixtures for Core consumers of typed outbound MCP bindings.

use std::time::Duration;

use aleph_mcp_provider_ipc::{CatalogSnapshot, ConnectionKey, ConnectionStatus, CoreFrame};
use tokio::sync::mpsc;

use super::{McpBinding, McpManagerHandle, ProviderManager};
use crate::{
    capability::ownership::OwnershipTree,
    extension::{plugin_target::PluginAccess, visibility::ScopeKey},
    gateway::mcp_provider::{McpProviderPolicy, McpProviderRuntime, ProviderSession},
    mcp::manager::{
        provider_catalog::BindingCatalog, provider_definitions::LiveBinding,
        provider_resources::ResourceOwnership, McpManagerConfig, McpManagerEvent,
        McpPersistentConfig,
    },
    sync_primitives::Arc,
};

pub(crate) struct ManagerFixture {
    pub(crate) handle: McpManagerHandle,
    ownership: Arc<OwnershipTree>,
    worker: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl ManagerFixture {
    pub(crate) fn new(configs: impl IntoIterator<Item = McpManagerConfig>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let runtime = McpProviderRuntime::new(
            dir.path().join("unused-provider"),
            dir.path().to_owned(),
            McpProviderPolicy::default(),
        );
        let ownership = Arc::new(OwnershipTree::new());
        let mut persisted = McpPersistentConfig::default();
        persisted.servers = configs
            .into_iter()
            .map(|config| (config.id.clone(), config))
            .collect();
        let (provider, inbox) = ProviderManager::new(
            runtime,
            persisted,
            dir.path().join("mcp.json"),
            ownership.clone(),
        )
        .unwrap();
        let worker = tokio::spawn(provider.clone().run(inbox));
        Self {
            handle: McpManagerHandle { provider },
            ownership,
            worker,
            _dir: dir,
        }
    }

    /// Admit an already connected session without launching a provider binary.
    pub(crate) fn connect(&self, id: &str, timeout: Duration) -> BindingFixture {
        let (attempt, new) = self
            .handle
            .provider
            .definitions()
            .begin(id, &PluginAccess::global(), true)
            .expect("fixture definition admitted");
        assert!(new, "fixture definition already connected");
        let (session, outgoing) = ProviderSession::for_test();
        let scope = ScopeKey::Global;
        let binding = McpBinding {
            catalog: Arc::new(BindingCatalog::new(
                attempt.key(session.generation(), id),
                Some(ResourceOwnership {
                    tree: self.ownership.clone(),
                    scope: scope.clone(),
                }),
            )),
            session,
            scope,
            timeout,
        };
        assert!(attempt
            .live
            .set(LiveBinding {
                binding: binding.clone(),
                oauth: None,
                sampling: false,
            })
            .is_ok());
        attempt.complete(Ok(()));
        BindingFixture { binding, outgoing }
    }

    pub(crate) fn capable(ids: &[&str]) -> Self {
        let manager = Self::new(ids.iter().map(|id| server_config(id)));
        for id in ids {
            let fixture = manager.connect(id, Duration::from_secs(30));
            let mut snapshot = fixture.empty_snapshot(1);
            snapshot.resources.push(crate::mcp::types::McpResource {
                uri: format!("{id}:file:///fixture"),
                name: format!("{id} resource"),
                description: None,
                mime_type: None,
            });
            snapshot
                .resource_templates
                .push(crate::mcp::types::McpResourceTemplate {
                    uri_template: "file:///{path}".into(),
                    name: format!("{id} template"),
                    description: None,
                    mime_type: None,
                });
            snapshot.prompts.push(crate::mcp::prompts::McpPrompt {
                name: format!("{id}:fixture"),
                description: None,
                arguments: Vec::new(),
            });
            fixture.commit(snapshot);
        }
        manager
    }

    pub(crate) fn emit(&self, event: McpManagerEvent) {
        let _ = self.handle.provider.events.send(event);
    }
}

impl Drop for ManagerFixture {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

/// A typed binding without a catalog, for definition and unhealthy-probe tests.
pub(crate) fn unready_binding(id: &str) -> McpBinding {
    let (session, _) = ProviderSession::for_test();
    let key = ConnectionKey {
        provider_generation: session.generation(),
        connection_generation: 1,
        scope_token: uuid::Uuid::new_v4().to_string(),
        owner_token: uuid::Uuid::new_v4().to_string(),
        server_id: id.into(),
    };
    McpBinding {
        catalog: Arc::new(BindingCatalog::new(key, None)),
        session,
        scope: ScopeKey::Global,
        timeout: Duration::from_secs(30),
    }
}

pub(crate) fn server_config(id: &str) -> McpManagerConfig {
    McpManagerConfig::stdio(id, id, "unused-server").with_auto_start(false)
}

pub(crate) struct BindingFixture {
    pub(crate) binding: McpBinding,
    pub(crate) outgoing: mpsc::Receiver<CoreFrame>,
}

impl BindingFixture {
    pub(crate) fn empty_snapshot(&self, revision: u64) -> CatalogSnapshot {
        CatalogSnapshot {
            key: self.binding.key().clone(),
            revision,
            status: ConnectionStatus::Ready,
            tools: Vec::new(),
            resources: Vec::new(),
            resource_templates: Vec::new(),
            prompts: Vec::new(),
            instructions: None,
        }
    }

    pub(crate) fn commit(&self, snapshot: CatalogSnapshot) {
        assert!(self.binding.catalog.commit(snapshot));
    }

    pub(crate) fn retire(&self) {
        self.binding.catalog.retire();
    }

    pub(crate) fn session(&self) -> ProviderSession {
        self.binding.session.clone()
    }
}

#[tokio::test]
async fn provider_handle_clones_share_shutdown_and_event_subscription() {
    let fixture = ManagerFixture::new([]);
    let first = &fixture.handle;
    let second = first.clone();
    let mut subscribed = second.subscribe();
    assert!(format!("{first:?}").contains("is_running"));
    assert!(first.is_running() && second.is_running());
    fixture.emit(McpManagerEvent::ServerStopped {
        server_id: "test".into(),
        server_name: "test".into(),
    });
    loop {
        match subscribed.try_recv().expect("fixture emitted an event") {
            McpManagerEvent::ManagerReady => {}
            McpManagerEvent::ServerStopped { server_id, .. } => {
                assert_eq!(server_id, "test");
                break;
            }
            event => panic!("unexpected event: {event:?}"),
        }
    }
    first.shutdown().await.unwrap();
    assert!(!first.is_running() && !second.is_running());
}

#[tokio::test]
async fn persisted_definition_can_be_added_and_replaced_while_cold() {
    let manager = ManagerFixture::new([]);
    let config = server_config("new").with_auto_start(true);
    manager.handle.add_server(config.clone()).await.unwrap();
    assert_eq!(manager.handle.list_servers().await.unwrap()[0].id, "new");
    assert!(manager.handle.get_binding("new").await.unwrap().is_none());

    let replacement = config.with_auto_start(false);
    manager.handle.add_server(replacement).await.unwrap();
    let live = manager.handle.list_server_configs().await.unwrap();
    assert_eq!(live.len(), 1);
    assert!(!live[0].auto_start);
    let persisted = McpPersistentConfig::load(&manager.handle.provider.config_path)
        .await
        .unwrap();
    assert!(!persisted.servers["new"].auto_start);
    assert!(manager.handle.get_binding("new").await.unwrap().is_none());
}

#[tokio::test]
async fn stop_distinguishes_a_cold_definition_from_a_missing_server() {
    let manager = ManagerFixture::new([server_config("configured").with_auto_start(true)]);

    assert!(manager.handle.stop_server("missing").await.is_err());
    manager.handle.stop_server("configured").await.unwrap();
    assert!(manager
        .handle
        .provider
        .start("configured", &PluginAccess::global(), false)
        .is_none());
}

#[tokio::test]
async fn aggregate_instructions_orders_ready_bindings_and_ignores_stopped_servers() {
    let manager = ManagerFixture::new(["zeta", "stopped", "alpha", "empty"].map(server_config));
    for (id, instructions) in [
        ("zeta", "Zeta instructions"),
        ("alpha", "Alpha instructions"),
        ("empty", " "),
    ] {
        let fixture = manager.connect(id, Duration::from_secs(1));
        let mut snapshot = fixture.empty_snapshot(1);
        snapshot.instructions = Some(instructions.into());
        fixture.commit(snapshot);
    }
    let instructions = manager.handle.aggregate_instructions().await.unwrap();
    assert_eq!(
        instructions
            .iter()
            .map(|entry| (entry.server_name.as_str(), entry.instructions.as_str()))
            .collect::<Vec<_>>(),
        [
            ("alpha", "Alpha instructions"),
            ("zeta", "Zeta instructions")
        ]
    );
    assert!(manager.handle.get_status("absent").await.unwrap().is_none());
}
