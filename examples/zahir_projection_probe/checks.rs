use super::*;
use aleph_slot_api::descriptor::canonicalize_json;
use alephcore::capability::backend::{CapabilityBackend, ToolBackendAdapter, TOOL_NAMESPACE};
use alephcore::capability::descriptor::{CapabilityId, CapabilityKind, CapabilityRevision};
use alephcore::capability::facade::{CapabilityChange, Cursor};
use alephcore::capability::ownership::{LifetimeScope, OwnerRef};
use alephcore::capability::projection_host::{
    HostSnapshot, ProjectionHandle, DEFAULT_PENDING_CAPACITY,
};
use alephcore::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use alephcore::capability::special::{
    CapabilityDispatchError, CapabilityHandler, CapabilityHandlerCall, CapabilityHandlerRegistry,
    SpecialRegistration,
};
use alephcore::session::store::{migrate_add_session_events, SqliteEventStore};
use alephcore::session::{
    reduce_recovery_run, repair_boundary, InProcessActorSessionService, SessionEvent,
    SessionEventStore, SessionId, SessionService, ToolExecutionAttempt, ToolExecutionInputEvidence,
    ToolExecutionKey, ToolExecutionSettlement, ToolExecutionState,
};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn tool_id(name: &str) -> CapabilityId {
    CapabilityId {
        namespace: TOOL_NAMESPACE.into(),
        name: name.into(),
    }
}

async fn receive(handle: &mut ProjectionHandle) -> ProjectionEvent {
    tokio::time::timeout(Duration::from_secs(5), handle.recv())
        .await
        .expect("projection event within 5 seconds")
        .expect("projection remains open")
}

async fn snapshot(handle: &mut ProjectionHandle) -> HostSnapshot {
    let ProjectionEvent::Snapshot(snapshot) = receive(handle).await else {
        panic!("expected projection snapshot");
    };
    snapshot
}

#[tokio::test]
async fn discovery_and_host_agree_on_scopes_and_descriptors() {
    let registry = registry(10, &json!({"type": "object"}));
    let adapter = ToolBackendAdapter {
        registry: registry.clone(),
    };
    let tree = Arc::new(OwnershipTree::new());
    let facade = ZahirFacade::new(registry.clone(), tree.clone());
    let host = ProjectionHost::mount(registry, tree.clone());
    assert!(host.wait_until_ready().await);
    let effect = adapter.lookup(&tool_id("probe_0000")).unwrap();
    let public = Scope::default();
    let private = VisibilityScope {
        principal: Some("alice".into()),
        ..Default::default()
    };
    for scope in [
        Scope {
            kind: Some(CapabilityKind::Tool),
            namespace: Some(TOOL_NAMESPACE.into()),
            facet: Some(CapabilityFacet::ExternalEffect),
            ..public.clone()
        },
        Scope {
            kind: Some(CapabilityKind::Resource),
            ..public.clone()
        },
        Scope {
            namespace: Some("aleph".into()),
            ..public.clone()
        },
        Scope {
            facet: Some(CapabilityFacet::Subscription),
            ..public.clone()
        },
    ] {
        let expected = if scope.facet == Some(CapabilityFacet::ExternalEffect) {
            vec![effect.clone()]
        } else {
            Vec::new()
        };
        assert_eq!(adapter.enumerate(&scope), expected);
        assert_eq!(
            adapter.snapshot_capabilities(&scope),
            (expected.clone(), 10)
        );
        let described = facade.describe(scope.clone());
        assert_eq!(described.capabilities, expected);
        assert_eq!(described.committed_cursor, Cursor(10));
        let mut handle = host.attach(scope);
        let initial = snapshot(&mut handle).await;
        assert_eq!(initial.registry_cursor, Cursor(10));
        assert_eq!(initial.entries.len(), expected.len());
        assert_eq!(initial.owner_generations.len(), expected.len());
        for item in expected {
            assert!(initial.entries.contains_key(&item.id.name));
            assert!(initial.owner_generations.contains_key(&item.id));
        }
        handle.close().await;
    }

    let scope = Scope {
        visibility: private.clone(),
        ..public
    };
    assert!(facade.describe(scope.clone()).capabilities.is_empty());
    let mut hidden = host.attach(scope.clone());
    assert!(snapshot(&mut hidden).await.entries.is_empty());
    hidden.close().await;

    tree.register(
        effect.id.clone(),
        OwnerRef::Runtime,
        LifetimeScope::Runtime,
        private.clone(),
    )
    .unwrap();
    let mut visible = host.attach(scope.clone());
    let private_snapshot = snapshot(&mut visible).await;
    assert_eq!(private_snapshot.entries.len(), 1);
    assert!(private_snapshot.entries.contains_key(&effect.id.name));
    let mut private_effect = effect;
    private_effect.visibility = private;
    assert_eq!(facade.describe(scope).capabilities, vec![private_effect]);
    visible.close().await;
    let outcome = host.close_and_await().await;
    assert!(outcome.source_joined && outcome.applier_joined);
}

#[tokio::test]
async fn facet_subscription_tracks_tool_membership_across_replacements() {
    let schema = json!({"type": "object"});
    let registry = registry(2, &schema);
    let host = ProjectionHost::mount(registry.clone(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let scope = Scope {
        facet: Some(CapabilityFacet::ExternalEffect),
        ..Scope::default()
    };
    let mut scoped = host.attach(scope.clone());
    let mut full = host.attach(Scope::default());
    let id = tool_id("probe_0000");
    let initial = snapshot(&mut scoped).await;
    assert_eq!(initial.entries.len(), 1);
    assert!(initial.entries.contains_key(&id.name));
    assert_eq!(snapshot(&mut full).await.entries.len(), 2);

    let (descriptor, handler) = probe_tool(&id.name, &schema, ReplayPolicy::Safe);
    registry.replace(descriptor, handler).unwrap();
    assert!(matches!(
        receive(&mut full).await,
        ProjectionEvent::Change(CapabilityChange::Replaced { id: changed, revision: CapabilityRevision(3) }) if changed == id
    ));
    let mut fresh = host.attach(scope.clone());
    let fresh_snapshot = snapshot(&mut fresh).await;
    assert_eq!(fresh_snapshot.registry_cursor, Cursor(3));
    assert!(fresh_snapshot.entries.is_empty());
    assert!(matches!(
        receive(&mut scoped).await,
        ProjectionEvent::Change(CapabilityChange::Unregistered { id: changed, revision: CapabilityRevision(3) }) if changed == id
    ));

    let (descriptor, handler) = probe_tool(&id.name, &schema, ReplayPolicy::Safe);
    registry.replace(descriptor, handler).unwrap();
    assert!(matches!(
        receive(&mut full).await,
        ProjectionEvent::Change(CapabilityChange::Replaced { id: changed, revision: CapabilityRevision(4) }) if changed == id
    ));

    let (descriptor, handler) = probe_tool(&id.name, &schema, ReplayPolicy::Unsafe);
    registry.replace(descriptor, handler).unwrap();
    for handle in [&mut scoped, &mut fresh] {
        assert!(matches!(
            receive(handle).await,
            ProjectionEvent::Change(CapabilityChange::Registered { id: changed, revision: CapabilityRevision(5) }) if changed == id
        ));
    }

    let (descriptor, handler) = probe_tool(&id.name, &schema, ReplayPolicy::Unsafe);
    registry.replace(descriptor, handler).unwrap();
    assert!(matches!(
        receive(&mut scoped).await,
        ProjectionEvent::Change(CapabilityChange::Replaced { id: changed, revision: CapabilityRevision(6) }) if changed == id
    ));
    let outcome = host.close_and_await().await;
    assert!(outcome.source_joined && outcome.applier_joined);
}
#[tokio::test]
async fn facet_subscription_resets_membership_after_queue_overflow() {
    let schema = json!({"type": "object"});
    let registry = registry(1, &schema);
    let host = ProjectionHost::mount(registry.clone(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let mut scoped = host.attach(Scope {
        facet: Some(CapabilityFacet::ExternalEffect),
        ..Scope::default()
    });
    let mut full = host.attach(Scope::default());
    let id = tool_id("probe_0000");
    assert!(snapshot(&mut scoped).await.entries.contains_key(&id.name));
    let initial_revision = snapshot(&mut full).await.registry_cursor.0;
    for offset in 1..=DEFAULT_PENDING_CAPACITY + 1 {
        let policy = if offset == DEFAULT_PENDING_CAPACITY + 1 {
            ReplayPolicy::Safe
        } else {
            ReplayPolicy::Unsafe
        };
        let (descriptor, handler) = probe_tool(&id.name, &schema, policy);
        registry.replace(descriptor, handler).unwrap();
        assert!(matches!(
            receive(&mut full).await,
            ProjectionEvent::Change(CapabilityChange::Replaced { id: changed, revision })
                if changed == id && revision.0 == initial_revision + offset as u64
        ));
    }
    assert!(matches!(
        receive(&mut scoped).await,
        ProjectionEvent::Invalidated
    ));
    let replacement = snapshot(&mut scoped).await;
    assert_eq!(
        replacement.registry_cursor,
        Cursor(initial_revision + DEFAULT_PENDING_CAPACITY as u64 + 1)
    );
    assert!(replacement.entries.is_empty());

    let (descriptor, handler) = probe_tool(&id.name, &schema, ReplayPolicy::Unsafe);
    registry.replace(descriptor, handler).unwrap();
    assert!(matches!(
        receive(&mut scoped).await,
        ProjectionEvent::Change(CapabilityChange::Registered { id: changed, revision })
            if changed == id && revision.0 == replacement.registry_cursor.0 + 1
    ));
    let outcome = host.close_and_await().await;
    assert!(outcome.source_joined && outcome.applier_joined);
}

#[tokio::test]
async fn running_subscriber_sees_registry_replacement_and_owner_revocation() {
    let registry = registry(1, &json!({"type": "object"}));
    let tree = Arc::new(OwnershipTree::new());
    let facade = ZahirFacade::new(registry.clone(), tree.clone());
    let host = ProjectionHost::mount(registry.clone(), tree.clone());
    assert!(host.wait_until_ready().await);
    let mut handle = host.attach(Scope::default());
    let initial = snapshot(&mut handle).await;
    let id = tool_id("probe_0000");
    let original = initial.owner_generations[&id];
    let (descriptor, handler) = probe_tool(
        &id.name,
        &json!({"type": "object", "required": ["x"]}),
        ReplayPolicy::Unsafe,
    );
    registry.replace(descriptor, handler).unwrap();
    assert!(
        matches!(receive(&mut handle).await, ProjectionEvent::Change(CapabilityChange::Replaced { id: changed, revision: CapabilityRevision(2) }) if changed == id)
    );
    assert_eq!(initial.entries[&id.name].descriptor.revision, 1);

    tree.bump(LifetimeScope::Runtime).unwrap();
    assert!(matches!(
        receive(&mut handle).await,
        ProjectionEvent::Invalidated
    ));
    let replacement = snapshot(&mut handle).await;
    assert_eq!(replacement.registry_cursor, Cursor(2));
    assert_eq!(replacement.entries[&id.name].descriptor.revision, 2);
    assert_ne!(replacement.owner_generations[&id], original);

    assert!(tree.revoke(&id));
    assert!(matches!(
        receive(&mut handle).await,
        ProjectionEvent::Invalidated
    ));
    let revoked = snapshot(&mut handle).await;
    assert_eq!(revoked.registry_cursor, Cursor(2));
    assert!(revoked.entries.is_empty() && revoked.owner_generations.is_empty());
    assert!(facade.describe(Scope::default()).capabilities.is_empty());
    handle.close().await;
    let outcome = host.close_and_await().await;
    assert!(outcome.source_joined && outcome.applier_joined);
}

struct SpecialProbe;

#[async_trait]
impl CapabilityHandler for SpecialProbe {
    async fn invoke(
        &self,
        _input: Value,
        _call: CapabilityHandlerCall,
        _cancel: CancellationToken,
    ) -> Result<Value, CapabilityDispatchError> {
        unreachable!("the discovery probe never invokes capabilities")
    }
}

#[test]
fn special_shadowing_respects_the_requested_scope() {
    let schema = json!({"type": "object"});
    let registry = registry(1, &schema);
    let adapter = ToolBackendAdapter {
        registry: registry.clone(),
    };
    let original = adapter.lookup(&tool_id("probe_0000")).unwrap();
    let mut special = original.clone();
    special.kind = CapabilityKind::Ui;
    let mut canonical_schema = Vec::new();
    canonicalize_json(&schema, &mut canonical_schema);
    special.schema.fingerprint = Sha256::digest(canonical_schema).into();
    let specials = CapabilityHandlerRegistry::new();
    let provider = ProviderHandle::new(ProviderLifecycle::new(
        ProviderId::new("projection-probe").unwrap(),
        ProviderTransport::InProcess,
    ));
    specials
        .register(SpecialRegistration::new(
            special,
            schema,
            Arc::new(SpecialProbe),
            provider,
        ))
        .unwrap();
    let facade = ZahirFacade::new_with_specials(registry, Arc::new(OwnershipTree::new()), specials);
    let published = facade.describe(Scope::default());
    assert_eq!(published.committed_cursor, Cursor(1));
    assert_eq!(published.capabilities.len(), 1);
    assert_eq!(published.capabilities[0].id, original.id);
    assert_eq!(published.capabilities[0].kind, CapabilityKind::Ui);
    assert_eq!(
        facade
            .describe(Scope {
                kind: Some(CapabilityKind::Tool),
                ..Scope::default()
            })
            .capabilities,
        vec![original]
    );
}

#[tokio::test]
async fn sqlite_recovery_preserves_four_dispatch_outcomes() {
    use ToolExecutionState::{Legacy, Settled, Unadmitted, Unknown};
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let store = Arc::new(SqliteEventStore::new(conn));
    let service = InProcessActorSessionService::new(store.clone());
    let cases = [
        ("legacy", Legacy, "OUTCOME UNKNOWN"),
        ("unadmitted", Unadmitted, "NOT EXECUTED"),
        ("unknown", Unknown, "OUTCOME UNKNOWN"),
        (
            "settled",
            Settled(ToolExecutionSettlement::Succeeded),
            "deliverable output is unavailable",
        ),
    ];
    for (label, expected, message) in cases {
        let session = SessionId::ephemeral(label);
        let key = ToolExecutionKey {
            turn_id: Uuid::new_v4(),
            call_id: "call".into(),
        };
        let mut events = vec![SessionEvent::ToolCallRequested {
            turn_id: key.turn_id,
            call_id: key.call_id.clone(),
            name: "probe_0000".into(),
            input: json!({}),
            identity: None,
            at: 1,
        }];
        if expected != Legacy {
            events.push(SessionEvent::ToolExecutionTracked {
                key: key.clone(),
                parent: None,
                operation_owner_user_id: None,
                at: 1,
            });
        }
        service.emit_batch(&session, events, None).await.unwrap();
        let attempt_id = Uuid::new_v4();
        if matches!(expected, Unknown | Settled(_)) {
            service
                .commit_tool_execution(
                    &session,
                    SessionEvent::ToolExecutionAdmitted {
                        key: key.clone(),
                        attempt: ToolExecutionAttempt {
                            attempt_id,
                            target: tool_id("probe_0000"),
                            input: ToolExecutionInputEvidence::PublicJson(
                                json!({"rewritten": true}),
                            ),
                            owner_generation: Some(0),
                        },
                        at: 2,
                    },
                )
                .await
                .unwrap();
        }
        if let Settled(settlement) = expected {
            service
                .commit_tool_execution(
                    &session,
                    SessionEvent::ToolExecutionSettled {
                        key,
                        attempt_id,
                        settlement,
                        at: 3,
                    },
                )
                .await
                .unwrap();
        }
        let reduction =
            reduce_recovery_run(&store.load_recovery_events(&session).await.unwrap()).unwrap();
        assert_eq!(reduction.dangling.len(), 1, "{label}");
        assert_eq!(reduction.dangling[0].execution, expected, "{label}");
        assert_eq!(
            repair_boundary(&*store, &session, &reduction, None)
                .await
                .unwrap()
                .appended,
            1,
            "{label}"
        );
        let history = store.load_all_events(&session).await.unwrap();
        assert!(
            matches!(&history.last().unwrap().event, SessionEvent::ToolError { error, delivery_unavailable: true, .. } if error.contains(message)),
            "{label}"
        );
        let repaired =
            reduce_recovery_run(&store.load_recovery_events(&session).await.unwrap()).unwrap();
        assert!(repaired.dangling.is_empty(), "{label}");
    }
}
