use super::*;
use aleph_slot_api::descriptor::canonicalize_json;
use alephcore::capability::backend::{CapabilityBackend, ToolBackendAdapter, TOOL_NAMESPACE};
use alephcore::capability::descriptor::{CapabilityId, CapabilityKind, CapabilityRevision};
use alephcore::capability::events::InMemoryEventStream;
use alephcore::capability::facade::{CapabilityChange, Cursor};
use alephcore::capability::ownership::{LifetimeScope, OwnerRef};
use alephcore::capability::policy::PolicyEngine;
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
use alephcore::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig};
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

#[tokio::test]
async fn special_shadowing_respects_the_requested_scope() {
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
    let scratch = tempfile::tempdir().unwrap();
    let tree = Arc::new(OwnershipTree::new());
    let memory = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: scratch.path().join("memory.sqlite"),
            note_memory_dir: scratch.path().join("notes"),
            retrieval_tuning: Default::default(),
        },
        tree.clone(),
    );
    let policy =
        Arc::new(PolicyEngine::with_shared_tree(tree.clone(), Default::default()).unwrap());
    let host = ProjectionHost::mount_with_runtime_and_events(
        registry,
        tree,
        memory,
        specials,
        policy,
        Arc::new(InMemoryEventStream::default()),
        false,
        None,
    );
    assert!(host.wait_until_ready().await);
    let facade = host.facade();
    let published = facade.describe(Scope {
        namespace: Some(TOOL_NAMESPACE.into()),
        ..Scope::default()
    });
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
    let stopped = host.close_and_await().await;
    assert!(stopped.source_joined && stopped.applier_joined);
}

#[test]
fn execution_attempt_round_trips_replay_attestation() {
    let mut wire = json!({
        "attempt_id": "00000000-0000-0000-0000-000000000001",
        "target": {"namespace": TOOL_NAMESPACE, "name": "memory_runtime_status"},
        "input": {"public_json": {}},
        "owner_generation": 7
    });
    let old: ToolExecutionAttempt = serde_json::from_value(wire.clone()).unwrap();
    assert!(old.replay.is_none());
    assert_eq!(serde_json::to_value(old).unwrap(), wire);

    wire["replay"] = json!({
        "version": "v1",
        "fingerprint": format!("v1:{}", "a".repeat(64)),
        "owner_user_id": "member",
        "scope_id": "personal:member"
    });
    let attested: ToolExecutionAttempt = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(attested).unwrap(), wire);
    wire["replay"]["version"] = json!("v2");
    assert!(serde_json::from_value::<ToolExecutionAttempt>(wire.clone()).is_err());
    wire["replay"]["workspace_evidence"] = json!({"kind": "no_workspace"});
    let attested_with_workspace: ToolExecutionAttempt =
        serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(attested_with_workspace).unwrap(), wire);

    wire["replay"]["version"] = json!("v3");
    let future: ToolExecutionAttempt = serde_json::from_value(wire).unwrap();
    assert_eq!(
        future.replay,
        Some(alephcore::session::tool_execution::ReplayAttestation::Unsupported)
    );
}

#[tokio::test]
async fn replay_evidence_requires_one_unsettled_attested_root_admission() {
    use alephcore::session::events::{Durability, ParkReason, Retire};
    use alephcore::session::replay::RecoveryCut;
    use alephcore::session::store::{ReplayClaimResult, ToolExecutionAppend};
    use alephcore::session::tool_execution::ReplayAttestation;
    use alephcore::tools::descriptor::{ReplayContractFingerprint, ReplayPolicy, ToolCallIdentity};

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let store = SqliteEventStore::new(conn);
    let session = SessionId::ephemeral("replay-evidence");
    let fingerprint = ReplayContractFingerprint::parse(&format!("v1:{}", "a".repeat(64))).unwrap();
    store
        .append_batch(
            &session,
            1,
            &[(
                SessionEvent::RunStarted {
                    run_id: "crashed".into(),
                    at: 1,
                    project_root: None,
                    workspace_evidence: None,
                    envelope: None,
                    telecom_provenance: Default::default(),
                },
                1,
            )],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();

    let keys = [Uuid::from_u128(1), Uuid::from_u128(2)].map(|turn_id| ToolExecutionKey {
        turn_id,
        call_id: "reused".into(),
    });
    let target = tool_id("probe_0000");
    let inputs = [
        json!({"options": {"limit": 1}}),
        json!({"options": {"limit": 2}}),
    ];
    for (index, request_seq, attempt_id) in [(0, 2, 10), (1, 5, 20)] {
        let key = &keys[index];
        store
            .append_batch(
                &session,
                request_seq,
                &[
                    (
                        SessionEvent::ToolCallRequested {
                            turn_id: key.turn_id,
                            call_id: key.call_id.clone(),
                            name: target.name.clone(),
                            input: inputs[index].clone(),
                            identity: Some(ToolCallIdentity {
                                schema_version: 1,
                                revision: 7,
                                replay_policy: ReplayPolicy::Safe,
                                replay_contract_fingerprint: Some(fingerprint),
                            }),
                            at: 2,
                        },
                        2,
                    ),
                    (
                        SessionEvent::ToolExecutionTracked {
                            key: key.clone(),
                            parent: None,
                            operation_owner_user_id: None,
                            at: 2,
                        },
                        2,
                    ),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        let admission = |input: &Value| SessionEvent::ToolExecutionAdmitted {
            key: key.clone(),
            attempt: ToolExecutionAttempt {
                attempt_id: Uuid::from_u128(attempt_id),
                target: target.clone(),
                input: ToolExecutionInputEvidence::PublicJson(input.clone()),
                owner_generation: Some(9),
                replay: Some(ReplayAttestation::V1 {
                    fingerprint,
                    owner_user_id: "member".into(),
                    scope_id: "personal:member".into(),
                    project_root: None,
                }),
            },
            at: 2,
        };
        if index == 1 {
            // A new turn cannot repeat the first unsettled operation.
            assert_eq!(
                store
                    .append_tool_execution(&session, &admission(&inputs[0]), 2)
                    .await
                    .unwrap(),
                ToolExecutionAppend::ReplayBlocked
            );
        }
        assert_eq!(
            store
                .append_tool_execution(&session, &admission(&inputs[index]), 2)
                .await
                .unwrap(),
            ToolExecutionAppend::Committed(request_seq + 2)
        );
    }
    let mut snapshot = store.load_recovery_events(&session).await.unwrap();
    assert_eq!(
        snapshot.cut,
        Some(RecoveryCut {
            head: 7,
            retirement_generation: 0
        })
    );
    let reduced = reduce_recovery_run(&snapshot).unwrap();
    assert_eq!(reduced.replay_candidates.len(), 2);
    for (index, request_seq, attempt_id) in [(0, 2, 10), (1, 5, 20)] {
        let candidate = &reduced.replay_candidates[index];
        assert_eq!(candidate.dispatch.request_seq, request_seq);
        assert_eq!(candidate.dispatch.key, keys[index]);
        assert_eq!(candidate.attempt_id, Uuid::from_u128(attempt_id));
        assert_eq!(candidate.input, inputs[index]);
    }

    let first_admission = snapshot.events[3].clone();
    let original_events = snapshot.events.clone();
    for case in [
        "unadmitted",
        "duplicate",
        "withheld",
        "unsupported",
        "isolated",
        "child",
        "parked",
        "denied",
        "settled",
        "earlier_run",
    ] {
        snapshot.events.clone_from(&original_events);
        let extra = match case {
            "unadmitted" => {
                snapshot.events.remove(3);
                None
            }
            "duplicate" => Some(first_admission.event.clone()),
            "withheld" | "unsupported" => {
                let SessionEvent::ToolExecutionAdmitted { attempt, .. } =
                    &mut snapshot.events[3].event
                else {
                    panic!("expected admission")
                };
                if case == "withheld" {
                    attempt.input = ToolExecutionInputEvidence::Withheld;
                } else {
                    attempt.replay = Some(ReplayAttestation::Unsupported);
                }
                None
            }
            "isolated" | "child" => {
                let SessionEvent::ToolExecutionTracked {
                    parent,
                    operation_owner_user_id,
                    ..
                } = &mut snapshot.events[2].event
                else {
                    panic!("expected tracking")
                };
                if case == "child" {
                    *parent = Some(keys[1].clone());
                } else {
                    *operation_owner_user_id = Some("member".into());
                }
                None
            }
            "parked" => Some(SessionEvent::ToolCallParked {
                turn_id: keys[0].turn_id,
                call_id: keys[0].call_id.clone(),
                reason: ParkReason::Approval,
            }),
            "denied" => Some(SessionEvent::ToolCallDenied {
                turn_id: keys[0].turn_id,
                call_id: keys[0].call_id.clone(),
                reason: "denied".into(),
                at: 3,
            }),
            "settled" => Some(SessionEvent::ToolExecutionSettled {
                key: keys[0].clone(),
                attempt_id: Uuid::from_u128(10),
                settlement: ToolExecutionSettlement::Succeeded,
                at: 3,
            }),
            "earlier_run" => Some(SessionEvent::RunStarted {
                run_id: "later".into(),
                at: 3,
                project_root: None,
                workspace_evidence: None,
                envelope: None,
                telecom_provenance: Default::default(),
            }),
            _ => unreachable!(),
        };
        if let Some(event) = extra {
            let mut record = original_events[6].clone();
            record.seq = 8;
            record.created_at_ms = 3;
            record.event = event;
            snapshot.events.push(record);
            snapshot.cut = Some(RecoveryCut {
                head: 8,
                retirement_generation: 0,
            });
        } else {
            snapshot.cut = Some(RecoveryCut {
                head: 7,
                retirement_generation: 0,
            });
        }
        let result = reduce_recovery_run(&snapshot).unwrap();
        assert!(
            result
                .replay_candidates
                .iter()
                .all(|candidate| candidate.dispatch.request_seq != 2),
            "{case}"
        );
    }
    let (first, second) = tokio::join!(
        store.claim_replay_call(&session, &reduced.replay_candidates[0]),
        store.claim_replay_call(&session, &reduced.replay_candidates[1]),
    );
    let (ReplayClaimResult::Claimed(first), ReplayClaimResult::Claimed(second)) =
        (first.unwrap(), second.unwrap())
    else {
        panic!("calls in separate turns must retain independent replay budgets");
    };
    assert!(store.validates_replay_claim(&first).await.unwrap());
    assert!(store.validates_replay_claim(&second).await.unwrap());
    store
        .append_batch(&session, 8, &[], Some(Retire::From(4)), Durability::Barrier)
        .await
        .unwrap();
    assert!(!store.validates_replay_claim(&first).await.unwrap());
    assert!(!store.validates_replay_claim(&second).await.unwrap());
    let retired = store.load_recovery_events(&session).await.unwrap();
    assert_eq!(
        retired.cut,
        Some(RecoveryCut {
            head: 7,
            retirement_generation: 1
        })
    );
    assert!(reduce_recovery_run(&retired)
        .unwrap()
        .replay_candidates
        .is_empty());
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
                            replay: None,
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
