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
    status: tokio::sync::watch::Sender<crate::gateway::mcp_provider::ProviderSnapshot>,
    _dir: tempfile::TempDir,
}

impl ManagerFixture {
    pub(crate) fn new(configs: impl IntoIterator<Item = McpManagerConfig>) -> Self {
        let mut persisted = McpPersistentConfig::default();
        for config in configs {
            persisted.upsert_server(config);
        }
        Self::from_config(persisted)
    }

    pub(crate) fn from_config(persisted: McpPersistentConfig) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let runtime = McpProviderRuntime::new(
            dir.path().join("unused-provider"),
            dir.path().to_owned(),
            McpProviderPolicy::default(),
        );
        let ownership = Arc::new(OwnershipTree::new());
        let (mut provider, inbox) = ProviderManager::new(
            runtime,
            persisted,
            dir.path().join("mcp.json"),
            ownership.clone(),
        )
        .unwrap();
        let mut status = provider.runtime.snapshot();
        status.state = crate::capability::provider::ProviderState::Ready;
        status.generation = 1;
        status.accepting = true;
        status.active_revision = Some("fixture".into());
        let (status, subscriber) = tokio::sync::watch::channel(status);
        Arc::get_mut(&mut provider).unwrap().provider_status = subscriber;
        let worker = tokio::spawn(provider.clone().run(inbox));
        Self {
            handle: McpManagerHandle { provider },
            ownership,
            worker,
            status,
            _dir: dir,
        }
    }

    pub(crate) fn block_config_writes(&self) {
        std::fs::create_dir(self.handle.provider.config_path.with_extension("json.tmp")).unwrap();
    }

    /// Admit an already connected session without launching a provider binary.
    pub(crate) fn connect(&self, id: &str, timeout: Duration) -> BindingFixture {
        self.connect_with_access(id, timeout, &PluginAccess::global())
    }

    fn connect_with_access(
        &self,
        id: &str,
        timeout: Duration,
        access: &PluginAccess,
    ) -> BindingFixture {
        let (attempt, new, scope) = {
            let mut definitions = self.handle.provider.definitions();
            let scope = definitions
                .get(id)
                .expect("fixture definition exists")
                .scope()
                .clone();
            let (attempt, new) = definitions
                .begin(id, access, true)
                .expect("fixture definition admitted");
            (attempt, new, scope)
        };
        assert!(new, "fixture definition already connected");
        let (session, outgoing) = ProviderSession::for_test_with_status(self.status.clone());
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
                sampling: self.handle.provider.sampling_enabled(&attempt),
            })
            .is_ok());
        attempt.complete(Ok(()));
        BindingFixture { binding, outgoing }
    }

    pub(crate) async fn callback(
        &self,
        live: &mut BindingFixture,
        request: aleph_mcp_provider_ipc::CallbackRequest,
    ) {
        let callback = live
            .session()
            .callback_for_test(live.binding.key().clone(), request);
        self.handle.provider.handle_callback(callback).await;
        assert!(matches!(
            live.outgoing.try_recv(),
            Ok(CoreFrame::CallbackResponse { result: Err(_), .. })
        ));
    }

    pub(crate) fn sampling_enabled(&self, id: &str) -> bool {
        self.handle
            .provider
            .definitions()
            .get(id)
            .unwrap()
            .attempt()
            .unwrap()
            .live
            .get()
            .unwrap()
            .sampling
    }

    pub(crate) fn capable(ids: &[&str]) -> Self {
        let manager = Self::new(ids.iter().map(|&id| {
            McpManagerConfig::http(id, id, "https://fixture.invalid/mcp").with_auto_start(false)
        }));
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
    pub(crate) async fn hold_dispatch(&self) -> tokio::sync::RwLockWriteGuard<'_, bool> {
        self.binding.catalog.dispatch_allowed.write().await
    }

    pub(crate) fn announce(&self, revision: u64) {
        assert!(self.binding.catalog.announce(self.binding.key(), revision));
    }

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
async fn catalog_refresh_blocks_dispatch_only_after_submission_until_confirmed() {
    use aleph_mcp_provider_ipc::{Diagnosis, Request, Response, WireFailure};
    use tokio::time::Instant;

    let config = server_config("srv");
    let manager = ManagerFixture::new([config.clone()]);
    let mut fixture = manager.connect("srv", Duration::from_secs(2));
    let snapshot = fixture.empty_snapshot(1);
    fixture.commit(snapshot.clone());
    let provider = &manager.handle.provider;
    let attempt = provider
        .definitions()
        .get("srv")
        .unwrap()
        .attempt()
        .unwrap();
    let session = fixture.session();
    let allowed = &fixture.binding.catalog.dispatch_allowed;
    let deadline = Instant::now() + Duration::from_secs(10);
    let refresh = || provider.update_catalog(&attempt, &config, deadline);
    let mut pending = Vec::new();
    for _ in 0..fixture.outgoing.max_capacity() {
        pending.push(session.enqueue(Request::List, deadline).unwrap());
    }
    assert!(refresh().await.is_err());
    assert!(*allowed.read().await);
    for reply in pending {
        let CoreFrame::Request { id, .. } = fixture.outgoing.try_recv().unwrap() else {
            panic!("expected an enqueued request");
        };
        session.reply_for_test(id, Ok(Response::List { bindings: vec![] }));
        reply.await.unwrap();
    }
    for (reply, confirmed) in [
        (
            Err(WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::TimedOut,
            }),
            false,
        ),
        (Ok(Response::Snapshot { snapshot }), true),
    ] {
        let respond = async {
            let Some(CoreFrame::Request {
                id,
                request: Request::Snapshot { .. },
            }) = fixture.outgoing.recv().await
            else {
                panic!("expected a snapshot request");
            };
            session.reply_for_test(id, reply);
        };
        let (result, ()) = tokio::join!(refresh(), respond);
        assert_eq!(result.is_ok(), confirmed);
        assert_eq!(*allowed.read().await, confirmed);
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
async fn persisted_replacement_failure_keeps_old_definition() {
    use crate::capability::facade::{Reference, ResolveError, Zahir};
    use crate::capability::ownership::VisibilityScope;
    use crate::capability::zahir_facade::ZahirFacade;
    use crate::tools::registry::ToolHandlerRegistry;

    let config = server_config("configured").with_auto_start(true);
    let manager = ManagerFixture::new([]);
    manager.handle.add_server(config.clone()).await.unwrap();
    let connection = manager.connect("configured", Duration::from_secs(1));
    let mut snapshot = connection.empty_snapshot(1);
    snapshot.resources.push(crate::mcp::types::McpResource {
        uri: "file:///fixture".into(),
        name: "old resource".into(),
        description: None,
        mime_type: None,
    });
    connection.commit(snapshot);
    let before = manager
        .handle
        .get_binding("configured")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before.key(), connection.binding.key());
    let old_catalog = before.catalog.ready().unwrap();
    assert_eq!(old_catalog.resources[0].name, "old resource");
    let facade = ZahirFacade::new(ToolHandlerRegistry::new(), manager.ownership.clone());
    facade.register_mcp_source(manager.handle.clone()).unwrap();
    let access = PluginAccess::global();
    let visible = manager.handle.resource_descriptors(&access, |_| true);
    assert_eq!(visible.len(), 1);
    let reference = Reference {
        id: visible[0].id.clone(),
        visibility: VisibilityScope::default(),
    };
    let lease = facade.resolve(reference.clone()).unwrap();
    facade.validate_lease(&lease).unwrap();

    manager.block_config_writes();
    let error = manager
        .handle
        .add_server(config.with_auto_start(false))
        .await
        .expect_err("replacement must fail at the temporary config write");
    let path = &manager.handle.provider.config_path;
    assert!(
        error
            .to_string()
            .contains(&path.with_extension("json.tmp").display().to_string()),
        "{error}"
    );
    let binding = manager
        .handle
        .get_binding("configured")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding.key(), before.key());
    assert!(Arc::ptr_eq(&binding.catalog.ready().unwrap(), &old_catalog));
    facade.validate_lease(&lease).unwrap();
    assert!(matches!(
        facade.resolve(Reference {
            visibility: VisibilityScope {
                allowed_kinds: Some(vec!["Tool".into()]),
                ..VisibilityScope::default()
            },
            ..reference
        }),
        Err(ResolveError::Unknown)
    ));
    assert!(manager.handle.list_server_configs().await.unwrap()[0].auto_start);
    assert!(McpPersistentConfig::load(path).await.unwrap().servers["configured"].auto_start);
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

#[tokio::test]
async fn ready_connection_denies_retired_item() {
    use crate::capability::descriptor::CapabilityId;
    use crate::mcp::{
        prompts::{McpPrompt, PromptResult},
        resources::ResourceContent,
        types::{McpResource, McpResourceTemplate},
    };
    use aleph_mcp_provider_ipc::{Request, Response, WireFailure};

    let manager = ManagerFixture::new([server_config("srv")]);
    let mut fixture = manager.connect("srv", Duration::from_secs(2));
    let mut snapshot = fixture.empty_snapshot(1);
    snapshot.resources.push(McpResource {
        uri: "srv:file:///item".into(),
        name: "item".into(),
        description: None,
        mime_type: None,
    });
    snapshot.prompts.push(McpPrompt {
        name: "srv:summary".into(),
        description: None,
        arguments: vec![],
    });
    snapshot.resource_templates.push(McpResourceTemplate {
        uri_template: "docs:///{path}".into(),
        name: "docs".into(),
        description: None,
        mime_type: None,
    });
    fixture.commit(snapshot);
    let connection = fixture.binding.clone();
    let access = PluginAccess::global();
    for retired in [false, true] {
        if retired {
            for (namespace, name) in [
                ("mcp.resource", "srv:srv:file:///item"),
                ("mcp.prompt", "srv:srv:summary"),
            ] {
                assert!(manager.ownership.revoke(&CapabilityId {
                    namespace: namespace.into(),
                    name: name.into(),
                }));
            }
        }
        assert!(connection.is_ready());
        let calls = async {
            tokio::join!(
                connection.read_resource(&access, "file:///item"),
                connection.get_prompt(&access, "summary", None),
                connection.read_resource(&access, "docs:///live"),
            )
        };
        tokio::pin!(calls);
        let mut item_requests = 0;
        let (resource, prompt, template) = loop {
            tokio::select! {
                result = &mut calls => break result,
                Some(CoreFrame::Request { id, request }) = fixture.outgoing.recv() => {
                    let response = match request {
                        Request::ReadResource { uri, .. } => {
                            if uri != "docs:///live" { item_requests += 1; }
                            Response::ReadResource { content: ResourceContent::Text(uri) }
                        }
                        Request::GetPrompt { .. } => {
                            item_requests += 1;
                            Response::GetPrompt { result: PromptResult { description: None, messages: vec![] } }
                        }
                        _ => panic!("unexpected MCP request"),
                    };
                    fixture.session().reply_for_test(id, Ok(response));
                }
            }
        };
        assert!(matches!(template, Ok(ResourceContent::Text(uri)) if uri == "docs:///live"));
        if retired {
            assert_eq!(item_requests, 0);
            assert!(matches!(resource, Err(WireFailure::NotDispatched { .. })));
            assert!(matches!(prompt, Err(WireFailure::NotDispatched { .. })));
        } else {
            assert_eq!(item_requests, 2);
            resource.unwrap();
            prompt.unwrap();
        }
    }
}

#[tokio::test]
async fn public_read_preserves_a_filled_template_starting_with_its_server_id() {
    use crate::{
        builtin_tools::mcp_resource::{McpReadResourceTool, VisibleServers},
        mcp::{types::McpResourceTemplate, ResourceContent},
        tools::AlephToolDyn,
    };
    use aleph_mcp_provider_ipc::{Request, Response};
    for (template, expected, mismatch) in [
        (
            "srv:docs:///{path}",
            "srv:docs:///other",
            "srv:docs:///one/two",
        ),
        (
            "docs://host{/x}{?x*}",
            "docs://host/a?x=a",
            "docs://host/a?x=b",
        ),
        (
            "docs://host{/x*}{?x*}",
            "docs://host/a/b?x=a&x=b",
            "docs://host/a/b?x=b&x=a",
        ),
    ] {
        let manager = ManagerFixture::new([server_config("srv")]);
        let mut fixture = manager.connect("srv", Duration::from_secs(2));
        let mut snapshot = fixture.empty_snapshot(1);
        snapshot.resource_templates.push(McpResourceTemplate {
            uri_template: template.into(),
            name: "docs".into(),
            description: None,
            mime_type: None,
        });
        fixture.commit(snapshot);
        let tool = McpReadResourceTool::new(VisibleServers::new(
            manager.handle.clone(),
            std::sync::Arc::new(|_| true),
        ));
        let mut read = tool.call(serde_json::json!({"uri":format!("srv:{expected}")}));
        let frame = tokio::select! {
            result = &mut read => panic!("read returned before dispatch: {result:?}"),
            frame = fixture.outgoing.recv() => frame.unwrap(),
        };
        let CoreFrame::Request {
            id,
            request: Request::ReadResource { uri, .. },
        } = frame
        else {
            panic!("expected a read")
        };
        // Mirror the provider's optional routing prefix removal.
        let received = uri.strip_prefix("srv:").unwrap_or(&uri);
        assert_eq!(received, expected);
        fixture.session().reply_for_test(
            id,
            Ok(Response::ReadResource {
                content: ResourceContent::Text(received.into()),
            }),
        );
        assert_eq!(read.await.unwrap()["content"], received);
        assert!(tool
            .call(serde_json::json!({"uri": format!("srv:{mismatch}")}))
            .await
            .is_err());
        assert!(manager
            .ownership
            .revoke(&crate::mcp::manager::provider_resources::item_id(
                "srv",
                "mcp.resource-template",
                template,
            )));
        assert!(tool
            .call(serde_json::json!({"uri":format!("srv:{expected}")}))
            .await
            .is_err());
        assert!(fixture.outgoing.try_recv().is_err());
    }
}

#[tokio::test]
async fn ready_connection_matches_transport_keys_with_overlapping_prefixes() {
    use crate::capability::descriptor::CapabilityId;
    use crate::mcp::{
        prompts::{McpPrompt, PromptResult},
        resources::ResourceContent,
        types::{McpResource, McpResourceTemplate},
    };
    use aleph_mcp_provider_ipc::{Request, Response, WireFailure};

    let manager = ManagerFixture::new([server_config("srv")]);
    let mut fixture = manager.connect("srv", Duration::from_secs(2));
    let mut snapshot = fixture.empty_snapshot(1);
    // The provider qualifies concrete keys once, even when the raw key starts with srv:.
    for prefix in ["srv:srv:", "srv:"] {
        snapshot.resources.push(McpResource {
            uri: format!("{prefix}docs:///item"),
            name: "item".into(),
            description: None,
            mime_type: None,
        });
        snapshot.prompts.push(McpPrompt {
            name: format!("{prefix}summary"),
            description: None,
            arguments: vec![],
        });
    }
    snapshot.resource_templates.push(McpResourceTemplate {
        uri_template: "srv:docs:///{path}".into(),
        name: "prefixed docs".into(),
        description: None,
        mime_type: None,
    });
    fixture.commit(snapshot);
    let connection = fixture.binding.clone();
    let access = PluginAccess::global();
    for (namespace, name) in [
        ("mcp.resource", "srv:srv:docs:///item"),
        ("mcp.prompt", "srv:srv:summary"),
    ] {
        assert!(manager.ownership.revoke(&CapabilityId {
            namespace: namespace.into(),
            name: name.into(),
        }));
    }

    let calls = async {
        tokio::join!(
            connection.read_resource(&access, "srv:docs:///item"),
            connection.read_resource(&access, "srv:unmatched:///other"),
            connection.get_prompt(&access, "srv:summary", None),
            connection.read_resource(&access, "srv:srv:docs:///item"),
            connection.read_resource(&access, "srv:srv:docs:///other"),
            connection.get_prompt(&access, "srv:srv:summary", None),
        )
    };
    tokio::pin!(calls);
    let mut dispatched = 0;
    let (revoked, unmatched, revoked_prompt, resource, template, prompt) = loop {
        tokio::select! {
            result = &mut calls => break result,
            Some(CoreFrame::Request { id, request }) = fixture.outgoing.recv() => {
                dispatched += 1;
                let response = match request {
                    Request::ReadResource { uri, .. } => Response::ReadResource {
                        content: ResourceContent::Text(uri.strip_prefix("srv:").unwrap().into()),
                    },
                    Request::GetPrompt { name, .. } => {
                        assert_eq!(name.strip_prefix("srv:"), Some("srv:summary"));
                        Response::GetPrompt { result: PromptResult { description: None, messages: vec![] } }
                    }
                    _ => panic!("unexpected MCP request"),
                };
                fixture.session().reply_for_test(id, Ok(response));
            }
        }
    };
    assert_eq!(dispatched, 3);
    assert!(matches!(revoked, Err(WireFailure::NotDispatched { .. })));
    assert!(matches!(unmatched, Err(WireFailure::NotDispatched { .. })));
    assert!(matches!(
        revoked_prompt,
        Err(WireFailure::NotDispatched { .. })
    ));
    assert!(matches!(resource, Ok(ResourceContent::Text(uri)) if uri == "srv:docs:///item"));
    assert!(matches!(template, Ok(ResourceContent::Text(uri)) if uri == "srv:docs:///other"));
    prompt.unwrap();
    assert!(fixture.outgoing.is_empty());
}

#[tokio::test]
async fn ready_connection_fences_removed_and_recreated_items_but_finishes_admitted_reads() {
    use crate::capability::{
        descriptor::CapabilityId,
        facade::{Reference, ResolveError, Zahir},
        zahir_facade::ZahirFacade,
    };
    use crate::mcp::{
        resources::ResourceContent,
        types::{McpResource, McpResourceTemplate},
    };
    use crate::tools::registry::ToolHandlerRegistry;
    use aleph_mcp_provider_ipc::{Request, Response, WireFailure};

    let manager = ManagerFixture::new([server_config("srv")]);
    let facade = ZahirFacade::new(ToolHandlerRegistry::new(), manager.ownership.clone());
    facade.register_mcp_source(manager.handle.clone()).unwrap();
    let mut fixture = manager.connect("srv", Duration::from_secs(2));
    let mut snapshot = fixture.empty_snapshot(1);
    snapshot.resources.push(McpResource {
        uri: "srv:file:///item".into(),
        name: "item".into(),
        description: None,
        mime_type: None,
    });
    for pattern in ["docs:///{path}", "other:///{path}", "docs:///{?q}"] {
        snapshot.resource_templates.push(McpResourceTemplate {
            uri_template: pattern.into(),
            name: pattern.into(),
            description: None,
            mime_type: None,
        });
    }
    fixture.commit(snapshot.clone());
    let reference = Reference {
        id: CapabilityId {
            namespace: "mcp.resource".into(),
            name: "srv:srv:file:///item".into(),
        },
        visibility: Default::default(),
    };
    let old = facade.resolve(reference.clone()).unwrap();
    let access = PluginAccess::global();
    let connection = fixture.binding.clone();
    *connection.catalog.dispatch_allowed.write().await = false;
    assert!(matches!(
        connection.read_resource(&access, "file:///item").await,
        Err(WireFailure::NotDispatched { .. })
    ));
    assert!(fixture.outgoing.try_recv().is_err());
    *connection.catalog.dispatch_allowed.write().await = true;
    let read = connection.read_resource(&access, "file:///item");
    tokio::pin!(read);
    let id = tokio::select! {
        result = &mut read => panic!("expected an admitted read, got {result:?}"),
        frame = fixture.outgoing.recv() => match frame.unwrap() {
            CoreFrame::Request { id, request: Request::ReadResource { .. } } => id,
            _ => panic!("expected a read request"),
        },
    };
    assert!(connection.catalog.dispatch_allowed.try_write().is_ok());
    let mut removed = snapshot.clone();
    removed.revision = 2;
    removed.resources.clear();
    fixture.commit(removed);
    assert!(connection.is_ready());
    for uri in ["srv:file:///item", "file:///item"] {
        assert!(matches!(
            connection.read_resource(&access, uri).await,
            Err(WireFailure::NotDispatched { .. })
        ));
    }
    snapshot.revision = 3;
    snapshot.resource_templates.push(McpResourceTemplate {
        uri_template: "file:///{path}".into(),
        name: "files".into(),
        description: None,
        mime_type: None,
    });
    fixture.commit(snapshot);
    assert!(matches!(
        facade.validate_lease(&old),
        Err(ResolveError::StaleOwner)
    ));
    let current = facade.resolve(reference).unwrap();
    facade.validate_lease(&current).unwrap();
    assert!(manager.ownership.revoke(&current.descriptor.id));
    assert!(matches!(
        connection.read_resource(&access, "file:///item").await,
        Err(WireFailure::NotDispatched { .. })
    ));
    assert!(manager.ownership.revoke(&CapabilityId {
        namespace: "mcp.resource-template".into(),
        name: "srv:docs:///{path}".into(),
    }));
    assert!(matches!(
        connection.read_resource(&access, "docs:///missing").await,
        Err(WireFailure::NotDispatched { .. })
    ));
    assert!(fixture.outgoing.is_empty());
    fixture.session().reply_for_test(
        id,
        Ok(Response::ReadResource {
            content: ResourceContent::Text("original".into()),
        }),
    );
    assert!(matches!(read.await, Ok(ResourceContent::Text(text)) if text == "original"));
}

#[tokio::test]
async fn mounted_resource_leases_follow_scope_and_the_issuing_connection() {
    use super::DefinitionOwner;
    use crate::capability::{
        descriptor::{CapabilityId, CapabilityKind},
        facade::{BackendSourceEvidence, Reference, ResolveError, Scope, Zahir},
        ownership::VisibilityScope,
        zahir_facade::ZahirFacade,
    };
    use crate::mcp::types::McpResource;
    use crate::tools::registry::ToolHandlerRegistry;

    let server = "srv:scope";
    let fixture = ManagerFixture::new([server_config(server), server_config("cold")]);
    let facade = ZahirFacade::new(ToolHandlerRegistry::new(), fixture.ownership.clone());
    facade.register_mcp_source(fixture.handle.clone()).unwrap();
    let scope = Scope {
        kind: Some(CapabilityKind::Resource),
        namespace: Some("mcp.resource".into()),
        ..Scope::default()
    };
    let reference = Reference {
        id: CapabilityId {
            namespace: "mcp.resource".into(),
            name: format!("{server}:file:///a:b"),
        },
        visibility: VisibilityScope::default(),
    };
    let publish = |binding: &BindingFixture| {
        let mut snapshot = binding.empty_snapshot(1);
        snapshot.resources.push(McpResource {
            uri: "file:///a:b".into(),
            name: "resource".into(),
            description: None,
            mime_type: None,
        });
        binding.commit(snapshot);
    };
    assert!(facade.describe(scope.clone()).capabilities.is_empty());
    assert!(matches!(
        facade.resolve(reference.clone()),
        Err(ResolveError::Unknown)
    ));

    let first = fixture.connect(server, Duration::from_secs(30));
    publish(&first);
    let lease = facade.resolve(reference.clone()).unwrap();
    assert_eq!(
        facade.describe(scope.clone()).capabilities,
        [lease.descriptor.clone()]
    );
    facade.validate_lease(&lease).unwrap();
    for visibility in [
        VisibilityScope {
            allowed_ids: Some(vec!["other".into()]),
            ..VisibilityScope::default()
        },
        VisibilityScope {
            allowed_kinds: Some(vec!["Tool".into()]),
            ..VisibilityScope::default()
        },
    ] {
        assert!(facade
            .describe(Scope {
                visibility: visibility.clone(),
                ..scope.clone()
            })
            .capabilities
            .is_empty());
        assert!(matches!(
            facade.resolve(Reference {
                visibility,
                ..reference.clone()
            }),
            Err(ResolveError::Unknown)
        ));
    }

    let mut forged = lease.clone();
    let BackendSourceEvidence::McpResource(key) = &mut forged.source else {
        panic!("expected MCP resource evidence");
    };
    key.scope_token.push_str("-wrong");
    assert!(matches!(
        facade.validate_lease(&forged),
        Err(ResolveError::StaleOwner)
    ));
    let mut forged = lease.clone();
    forged.required_resources.push(lease.clone());
    assert!(matches!(
        facade.validate_lease(&forged),
        Err(ResolveError::StaleOwner)
    ));

    first.retire();
    assert!(facade.describe(scope.clone()).capabilities.is_empty());
    assert!(matches!(
        facade.validate_lease(&lease),
        Err(ResolveError::StaleOwner)
    ));
    fixture
        .handle
        .provider
        .definitions()
        .insert(server_config(server), DefinitionOwner::Persisted)
        .unwrap();
    let replacement = fixture.connect(server, Duration::from_secs(30));
    publish(&replacement);
    let current = facade.resolve(reference).unwrap();
    assert_ne!(current.source, lease.source);
    facade.validate_lease(&current).unwrap();
    assert!(matches!(
        facade.validate_lease(&lease),
        Err(ResolveError::StaleOwner)
    ));
}

#[tokio::test]
async fn resource_lookup_skips_hidden_candidates_and_enforces_project_access() {
    use super::DefinitionOwner;
    use crate::capability::descriptor::CapabilityId;
    use crate::capability::facade::BackendSourceEvidence;
    use crate::mcp::types::McpResource;
    use std::cell::Cell;

    let root = tempfile::tempdir().unwrap();
    let fixture = ManagerFixture::new([server_config("srv:local")]);
    fixture
        .handle
        .provider
        .definitions()
        .insert(
            server_config("srv"),
            DefinitionOwner::Transient {
                scope: ScopeKey::project(root.path()),
                token: uuid::Uuid::new_v4(),
            },
        )
        .unwrap();
    let global = fixture.connect("srv:local", Duration::from_secs(30));
    let project =
        fixture.connect_with_access("srv", Duration::from_secs(30), &PluginAccess::LocalOperator);
    for (binding, uri) in [
        (&global, "file:///shared"),
        (&project, "local:file:///shared"),
    ] {
        let mut snapshot = binding.empty_snapshot(1);
        snapshot.resources.push(McpResource {
            uri: uri.into(),
            name: "resource".into(),
            description: None,
            mime_type: None,
        });
        binding.commit(snapshot);
    }
    let id = CapabilityId {
        namespace: "mcp.resource".into(),
        name: "srv:local:file:///shared".into(),
    };
    let visited = Cell::new(0);
    let found = fixture
        .handle
        .resource_lease(&PluginAccess::LocalOperator, &id, None, |_| {
            visited.set(visited.get() + 1);
            visited.get() == 2
        })
        .unwrap();
    assert_eq!(found.descriptor.id, id);
    assert_eq!(visited.get(), 2);
    let access = PluginAccess::global();
    let global_lease = fixture
        .handle
        .resource_lease(&access, &id, None, |_| true)
        .unwrap();
    assert_eq!(
        global_lease.source,
        BackendSourceEvidence::McpResource(global.binding.key().clone())
    );
    assert!(fixture
        .handle
        .resource_lease(&access, &id, Some(project.binding.key()), |_| true)
        .is_none());
    crate::projects::with_project_root(Some(root.path().to_owned()), async {
        let lease = fixture
            .handle
            .resource_lease(
                &PluginAccess::for_run(),
                &id,
                Some(project.binding.key()),
                |_| true,
            )
            .unwrap();
        assert_eq!(
            lease.source,
            BackendSourceEvidence::McpResource(project.binding.key().clone())
        );
    })
    .await;
}

mod zahir_catalog_probe {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/qa/mcp_provider/zahir_catalog_probe.rs"
    ));
}
