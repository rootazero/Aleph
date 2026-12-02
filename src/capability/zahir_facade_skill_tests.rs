use super::*;
use crate::capability::descriptor::{CapabilityFacet, CapabilityFacets, SchemaRef};
use crate::capability::ownership::{ClaimState, RunId};
use crate::capability::projection_host::{ProjectionEvent, ProjectionHost};
use crate::capability::provider::{ProviderId, ProviderLifecycle, ProviderTransport};
use crate::capability::provider_registry::{skill_catalog_id, skill_source_id};

fn scope(workspace: &str) -> VisibilityScope {
    VisibilityScope {
        workspace: Some(workspace.into()),
        ..Default::default()
    }
}

fn skill(root: &str, name: &str, visibility: &VisibilityScope) -> CapabilityDescriptor {
    CapabilityDescriptor {
        id: skill_source_id(root, name),
        kind: CapabilityKind::Skill,
        schema: SchemaRef {
            version: 1,
            fingerprint: [0; 32],
        },
        revision: CapabilityRevision(0),
        owner: OwnerRef::Runtime,
        lifetime: LifetimeScope::Runtime,
        visibility: visibility.clone(),
        services: Vec::new(),
        metadata: ProjectionMetadata::default(),
        facets: CapabilityFacets::new(),
    }
}

fn provider(ready: bool) -> ProviderHandle {
    let id = ProviderId::new("skills/catalog").unwrap();
    let lifecycle = if ready {
        ProviderLifecycle::ready(id, ProviderTransport::InProcess)
    } else {
        let mut lifecycle = ProviderLifecycle::new(id, ProviderTransport::InProcess);
        lifecycle.transition(ProviderState::Cold).unwrap();
        lifecycle
    };
    ProviderHandle::new(lifecycle)
}

fn describe_scope(visibility: &VisibilityScope) -> Scope {
    Scope {
        kind: Some(CapabilityKind::Skill),
        visibility: visibility.clone(),
        ..Default::default()
    }
}

fn reference(descriptor: &CapabilityDescriptor) -> Reference {
    Reference {
        id: descriptor.id.clone(),
        visibility: descriptor.visibility.clone(),
    }
}

#[test]
fn skill_lease_rejects_retired_provider_or_owner() {
    let tree = Arc::new(OwnershipTree::new());
    let facade = ZahirFacade::new(ToolHandlerRegistry::new(), tree.clone());
    let provider = provider(true);
    facade.register_skills_provider(provider.clone()).unwrap();
    let generation = provider.generation();
    let visibility = scope("workspace");
    let descriptor = skill("root", "summary", &visibility);
    facade
        .publish_skill_catalog(&visibility, generation, vec![descriptor.clone()])
        .unwrap();
    let reference = reference(&descriptor);
    let lease = facade.resolve(reference.clone()).unwrap();
    assert_eq!(facade.validate_lease(&lease), Ok(()));
    assert!(matches!(
        &lease.source,
        BackendSourceEvidence::Provider { provider_generation, .. } if *provider_generation == generation
    ));

    tree.bump(LifetimeScope::Runtime).unwrap();
    assert_eq!(facade.validate_lease(&lease), Err(ResolveError::StaleOwner));
    let fresh = facade.resolve(reference.clone()).unwrap();
    assert_ne!(fresh.owner_generation, lease.owner_generation);
    assert_eq!(facade.validate_lease(&fresh), Ok(()));

    provider.transition(ProviderState::Stopping).unwrap();
    assert_eq!(
        facade.validate_lease(&fresh),
        Err(ResolveError::StaleProvider)
    );
    assert_eq!(
        facade.resolve(reference.clone()),
        Err(ResolveError::StaleProvider)
    );
    provider.transition(ProviderState::Stopped).unwrap();
    provider.transition(ProviderState::Starting).unwrap();
    provider.transition(ProviderState::Ready).unwrap();
    assert_ne!(provider.generation(), generation);
    assert_eq!(
        facade.resolve(reference.clone()),
        Err(ResolveError::StaleProvider)
    );
    assert!(facade
        .describe(describe_scope(&visibility))
        .capabilities
        .is_empty());
    assert!(facade
        .publish_skill_catalog(&visibility, generation, vec![descriptor.clone()])
        .is_err());

    facade
        .publish_skill_catalog(&visibility, provider.generation(), vec![descriptor])
        .unwrap();
    facade.withdraw_skill_catalogs(generation, None).unwrap();
    let fresh = facade.resolve(reference.clone()).unwrap();
    assert_eq!(facade.validate_lease(&fresh), Ok(()));
    assert!(tree.revoke(&reference.id));
    assert_eq!(facade.validate_lease(&fresh), Err(ResolveError::Revoked));
    assert_eq!(facade.resolve(reference), Err(ResolveError::Revoked));
    assert!(facade
        .describe(describe_scope(&visibility))
        .capabilities
        .is_empty());
}

#[test]
fn skill_catalog_diagnostics_do_not_start_a_cold_provider() {
    let facade = ZahirFacade::new(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    let provider = provider(false);
    let mut transitions = provider.subscribe_changes();
    facade.register_skills_provider(provider.clone()).unwrap();
    let visibility = VisibilityScope::default();
    let scope = describe_scope(&visibility);
    let capabilities = facade.describe(scope.clone()).capabilities;
    assert_eq!(capabilities.len(), 1);
    let catalog = &capabilities[0];
    assert_eq!(catalog.id, skill_catalog_id());
    assert!(catalog.supports(CapabilityFacet::ProviderLifecycle));
    assert_eq!(
        facade.lookup_descriptor(&reference(catalog)),
        Some(catalog.clone())
    );
    assert_eq!(
        facade.resolve(reference(catalog)),
        Err(ResolveError::StaleProvider)
    );
    assert_eq!(
        facade.activate(reference(catalog)),
        Err(ActivationError::Rejected)
    );
    assert_eq!(
        facade.project(TransportTarget::AcpJson, scope).capabilities,
        vec![catalog.id.clone()]
    );
    assert_eq!(provider.snapshot(), (ProviderState::Cold, 0));
    assert!(matches!(transitions.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn skill_catalog_publication_is_atomic_and_withdrawal_preserves_sibling_scopes() {
    let tree = Arc::new(OwnershipTree::new());
    let facade = ZahirFacade::new(ToolHandlerRegistry::new(), tree.clone());
    let provider = provider(true);
    facade.register_skills_provider(provider.clone()).unwrap();
    let generation = provider.generation();
    let a = scope("a");
    let b = scope("b");
    let hidden = scope("other");
    let a_skill = skill("root", "shared", &a);
    let b_skill = skill("root", "shared", &b);
    let extra = skill("other-root", "shared", &a);
    assert_eq!(a_skill.id, b_skill.id);
    assert_ne!(a_skill.id, extra.id);
    let rev_a = facade
        .publish_skill_catalog(&a, generation, vec![a_skill.clone(), extra.clone()])
        .unwrap();
    let rev_b = facade
        .publish_skill_catalog(&b, generation, vec![b_skill.clone()])
        .unwrap();
    assert_eq!(rev_b, rev_a + 1);
    let scoped_a = facade.describe(describe_scope(&a)).capabilities;
    assert_eq!(scoped_a.len(), 2);
    assert!(scoped_a
        .iter()
        .all(|d| d.visibility == a && d.revision == CapabilityRevision(rev_a)));
    let scoped_b = facade.describe(describe_scope(&b)).capabilities;
    assert_eq!(scoped_b.len(), 1);
    assert_eq!(scoped_b[0].visibility, b);
    assert_eq!(scoped_b[0].revision, CapabilityRevision(rev_b));
    assert!(facade
        .describe(describe_scope(&hidden))
        .capabilities
        .is_empty());
    let hidden_ref = Reference {
        id: a_skill.id.clone(),
        visibility: hidden,
    };
    assert!(facade.lookup_descriptor(&hidden_ref).is_none());
    assert_eq!(facade.resolve(hidden_ref), Err(ResolveError::NotVisible));

    let old_a = facade.resolve(reference(&a_skill)).unwrap();
    let denied = skill("root", "revoked", &a);
    tree.revoke(&denied.id);
    assert!(facade
        .publish_skill_catalog(&a, generation, vec![a_skill.clone(), denied])
        .is_err());
    assert_eq!(facade.describe(describe_scope(&a)).capabilities.len(), 2);
    assert_eq!(facade.validate_lease(&old_a), Ok(()));

    let rev = facade
        .publish_skill_catalog(&a, generation, vec![a_skill.clone()])
        .unwrap();
    assert_eq!(rev, rev_b + 1);
    assert!(facade.validate_lease(&old_a).is_err());
    assert!(facade.resolve(reference(&extra)).is_err());
    let b_lease = facade.resolve(reference(&b_skill)).unwrap();
    let a_claim = tree
        .claim(&a_skill.id, &a, OwnerRef::Runtime, "a".into())
        .unwrap();
    let b_claim = tree
        .claim(&b_skill.id, &b, OwnerRef::Runtime, "b".into())
        .unwrap();
    assert_eq!(
        facade
            .withdraw_skill_catalogs(generation, Some(&a))
            .unwrap(),
        rev + 1
    );
    assert_eq!(
        tree.claim_state(&a_claim, &a_skill.id, &a),
        ClaimState::Unknown
    );
    assert_eq!(
        tree.claim_state(&b_claim, &b_skill.id, &b),
        ClaimState::Active
    );
    assert_eq!(facade.validate_lease(&b_lease), Ok(()));
    assert!(facade.describe(describe_scope(&a)).capabilities.is_empty());
    assert_eq!(
        facade
            .withdraw_skill_catalogs(generation, Some(&a))
            .unwrap(),
        rev + 1
    );
    facade.withdraw_skill_catalogs(generation, None).unwrap();
    assert!(facade.validate_lease(&b_lease).is_err());
    assert_eq!(
        tree.claim_state(&b_claim, &b_skill.id, &b),
        ClaimState::Unknown
    );
}

#[test]
fn skill_catalog_withdrawal_preserves_a_rebound_owner() {
    let tree = Arc::new(OwnershipTree::new());
    let facade = ZahirFacade::new(ToolHandlerRegistry::new(), tree.clone());
    let provider = provider(true);
    facade.register_skills_provider(provider.clone()).unwrap();
    let generation = provider.generation();
    let visibility = scope("workspace");
    let mut descriptor = skill("root", "summary", &visibility);
    let revision = facade
        .publish_skill_catalog(&visibility, generation, vec![descriptor.clone()])
        .unwrap();
    let lease = facade.resolve(reference(&descriptor)).unwrap();

    // Return to the original owner and lifetime while keeping the tree
    // generation fixed. Only the registration incarnation distinguishes them.
    for (owner, lifetime) in [
        (OwnerRef::Run(RunId("other".into())), LifetimeScope::Run),
        (OwnerRef::Runtime, LifetimeScope::Runtime),
    ] {
        tree.register(descriptor.id.clone(), owner, lifetime, visibility.clone())
            .unwrap();
    }
    assert_eq!(
        tree.generation(&descriptor.id, &visibility),
        Some(lease.owner_generation)
    );
    assert_eq!(facade.validate_lease(&lease), Err(ResolveError::StaleOwner));
    assert!(matches!(
        facade.publish_skill_catalog(&visibility, generation, vec![descriptor.clone()]),
        Err(SkillCatalogError::OwnershipConflict)
    ));
    let claim = tree
        .claim(
            &descriptor.id,
            &visibility,
            OwnerRef::Runtime,
            "incumbent".into(),
        )
        .unwrap();
    assert_eq!(
        facade
            .withdraw_skill_catalogs(generation, Some(&visibility))
            .unwrap(),
        revision + 1
    );
    assert_eq!(
        tree.claim_state(&claim, &descriptor.id, &visibility),
        ClaimState::Active
    );
    assert!(facade.lookup_descriptor(&reference(&descriptor)).is_none());

    // The stable lifecycle binding is also a prerequisite for every Skill.
    descriptor.id = skill_source_id("root", "different");
    let resolution = reference(&descriptor);
    facade
        .publish_skill_catalog(&visibility, generation, vec![descriptor])
        .unwrap();
    let lease = facade.resolve(resolution.clone()).unwrap();
    assert!(tree.revoke(&skill_catalog_id()));
    assert_eq!(facade.validate_lease(&lease), Err(ResolveError::Revoked));
    assert!(facade.lookup_descriptor(&resolution).is_none());
}

#[tokio::test]
async fn skill_catalog_batch_reaches_live_projection() {
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    let facade = host.facade();
    let provider = provider(true);
    facade.register_skills_provider(provider.clone()).unwrap();
    let visibility = scope("a");
    let mut consumer = host.attach(describe_scope(&visibility));
    let mut sibling = host.attach(describe_scope(&scope("b")));
    for consumer in [&mut consumer, &mut sibling] {
        assert!(matches!(
            tokio::time::timeout(std::time::Duration::from_secs(5), consumer.recv()).await,
            Ok(Some(ProjectionEvent::Snapshot(_)))
        ));
    }
    let revision = facade
        .publish_skill_catalog(
            &visibility,
            provider.generation(),
            vec![
                skill("root", "first", &visibility),
                skill("root", "second", &visibility),
            ],
        )
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = consumer.recv().await {
            if let ProjectionEvent::Snapshot(snapshot) = event {
                if snapshot.resources.len() == 2 {
                    assert_eq!(snapshot.registry_cursor, Cursor(0));
                    assert!(snapshot
                        .resources
                        .iter()
                        .all(|d| d.revision == CapabilityRevision(revision)));
                    return;
                }
            }
        }
        panic!("projection closed before the Skill catalog arrived");
    })
    .await
    .unwrap();
    facade
        .withdraw_skill_catalogs(provider.generation(), Some(&visibility))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(event) = consumer.recv().await {
            if let ProjectionEvent::Snapshot(snapshot) = event {
                assert!(snapshot.resources.is_empty());
                assert_eq!(snapshot.registry_cursor, Cursor(0));
                return;
            }
        }
        panic!("projection closed before Skill withdrawal arrived");
    })
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), sibling.recv())
            .await
            .is_err()
    );
    host.close_and_await().await;
}
