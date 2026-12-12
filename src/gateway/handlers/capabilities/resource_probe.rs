use super::*;
use crate::capability::{
    descriptor::CapabilityId, ownership::OwnershipTree, projection_host::ProjectionHost,
};
use crate::gateway::{
    channel::ChannelId, channel_registry::ChannelRegistry, network_access, security::authorization,
};
use crate::sync_primitives::Arc;
use std::time::Instant;

use crate::capability::owned_resource::{
    OwnedResource, ResourceContract, ResourceOrder, ResourceSource,
};
fn static_resource(id: CapabilityId) -> OwnedResource {
    static CONTRACT: std::sync::LazyLock<ResourceContract> = std::sync::LazyLock::new(|| {
        ResourceContract::operator(network_access::schema(), ResourceOrder::Network)
    });
    OwnedResource::new(id, &CONTRACT, ResourceSource::Static)
}

#[tokio::test]
async fn declared_resource_round_trip() {
    use crate::capability::facade::{Reference, Zahir};
    use crate::gateway::caller_identity::CALLER_ROLE;
    let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
    let facade = host.facade();
    let id = CapabilityId {
        namespace: "test/resources".into(),
        name: "extra".into(),
    };
    let declare = || static_resource(id.clone());
    let tokens = facade
        .replace_owned_resources(&[], vec![declare()], |_, _| {})
        .unwrap();
    let scope = Scope {
        namespace: Some(id.namespace.clone()),
        ..Default::default()
    };
    let reference = Reference {
        id: id.clone(),
        visibility: Default::default(),
    };
    let lease = facade.resolve(reference.clone()).unwrap();
    let read = |scope| describe_mounted(None, scope, &host);
    let data = read(scope.clone()).await.result.unwrap();
    let rows = data["capabilities"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["schema"], *network_access::schema());
    assert_eq!(rows[0]["descriptor"]["schema"]["version"], 1);
    assert_eq!(
        rows[0]["descriptor"]["schema"]["fingerprint"],
        hex::encode(lease.descriptor.schema.fingerprint)
    );
    let operator = CALLER_ROLE
        .scope(Some("operator".into()), read(scope.clone()))
        .await
        .result
        .unwrap();
    assert_eq!(operator["capabilities"], data["capabilities"]);
    let restricted = CALLER_ROLE
        .scope(Some("member".into()), read(scope.clone()))
        .await
        .result
        .unwrap();
    assert_eq!(restricted["capabilities"], json!([]));
    for other in [
        Scope {
            namespace: Some("other".into()),
            ..Default::default()
        },
        Scope {
            facet: Some(CapabilityFacet::Callable),
            ..scope.clone()
        },
        Scope {
            visibility: crate::capability::ownership::VisibilityScope {
                principal: Some("other".into()),
                ..Default::default()
            },
            ..scope.clone()
        },
    ] {
        assert_eq!(read(other).await.result.unwrap()["capabilities"], json!([]));
    }
    facade
        .replace_owned_resources(&tokens, vec![], |_, _| {})
        .unwrap();
    assert_eq!(
        read(scope.clone()).await.result.unwrap()["capabilities"],
        json!([])
    );
    assert!(facade.resolve(reference.clone()).is_err());
    let fresh = facade
        .replace_owned_resources(&[], vec![declare()], |_, _| {})
        .unwrap();
    facade
        .replace_owned_resources(&tokens, vec![], |_, _| {})
        .unwrap();
    assert!(facade.validate_lease(&lease).is_err());
    facade
        .validate_lease(&facade.resolve(reference).unwrap())
        .unwrap();
    facade
        .replace_owned_resources(&fresh, vec![], |_, _| {})
        .unwrap();
    let closed_scope = scope.clone();
    facade
        .register_runtime_provider(declare().registration().clone())
        .unwrap();
    assert_eq!(read(scope).await.result.unwrap()["capabilities"], json!([]));
    let extra = static_resource(CapabilityId {
        namespace: id.namespace,
        name: "still-bound".into(),
    });
    let tokens = facade
        .replace_owned_resources(&[], vec![extra], |_, _| {})
        .unwrap();
    host.clone().close_and_await().await;
    assert_eq!(
        read(closed_scope).await.result.unwrap()["capabilities"],
        json!([])
    );
    facade
        .replace_owned_resources(&tokens, vec![], |_, _| {})
        .unwrap();
}

#[tokio::test]
async fn owned_discovery_never_mixes_gateway_batches() {
    let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
    let facade = host.facade();
    let batch = || {
        vec![
            network_access::registration(),
            authorization::registration(),
        ]
    };
    let mut tokens = facade
        .replace_owned_resources(&[], batch(), |_, _| {})
        .unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let writer = barrier.clone();
    let task = std::thread::spawn(move || {
        for _ in 0..64 {
            writer.wait();
            tokens = facade
                .replace_owned_resources(&tokens, batch(), |_, _| {})
                .unwrap();
        }
        tokens
    });
    let mut observations = Vec::new();
    for _ in 0..64 {
        barrier.wait();
        let scope = Scope {
            namespace: Some("aleph/gateway".into()),
            ..Default::default()
        };
        observations.push(describe_mounted(None, scope, &host).await);
    }
    let tokens = task.join().unwrap();
    host.facade()
        .replace_owned_resources(&tokens, vec![], |_, _| {})
        .unwrap();
    for response in observations {
        let data = response.result.unwrap();
        let rows = data["capabilities"].as_array().unwrap();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["descriptor"]["id"], "aleph/gateway/network");
        assert_eq!(
            rows[0]["descriptor"]["revision"],
            rows[1]["descriptor"]["revision"]
        );
    }
    host.close_and_await().await;
}

#[tokio::test]
async fn mount_conflicts_do_not_publish() {
    for channel in [false, true] {
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(Default::default(), tree.clone());
        let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        let id = ChannelId::new("conflicting-webhook");
        channels
            .register_webhook(&id, json!({}), false)
            .await
            .unwrap();
        let conflict = if channel {
            static_resource(crate::gateway::channel_registry::capability::instance_id(
                &id,
            ))
        } else {
            authorization::registration()
        };
        let facade = host.facade();
        let tokens = facade
            .replace_owned_resources(&[], vec![conflict], |_, _| {})
            .unwrap();
        let mut events = tree.subscribe_changes();
        let result = if channel {
            host.mount_channels(channels).await
        } else {
            host.mount_gateway_resources()
        };
        assert!(result.is_err());
        assert!(
            matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ),
            "partial publication: channel={channel}"
        );
        facade
            .replace_owned_resources(&tokens, vec![], |_, _| {})
            .unwrap();
        host.close_and_await().await;
    }
}

#[tokio::test]
async fn mounted_groups_publish_and_retire_once() {
    use crate::capability::facade::{Reference, Zahir};
    for channel in [false, true] {
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(Default::default(), tree.clone());
        let registry = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        let id = ChannelId::new("registered");
        registry
            .register_webhook(&id, json!({}), false)
            .await
            .unwrap();
        let mut events = tree.subscribe_changes();
        let ids = if channel {
            use crate::gateway::channel_registry::capability;
            host.mount_channels(registry).await.unwrap();
            [
                capability::channel_service_id(),
                capability::instance_id(&id),
            ]
        } else {
            host.mount_gateway_resources().unwrap();
            [
                network_access::capability_id(),
                authorization::capability_id(),
            ]
        };
        let facade = host.facade();
        let leases = ids.map(|id| {
            facade
                .resolve(Reference {
                    id,
                    visibility: Default::default(),
                })
                .unwrap()
        });
        assert_eq!(leases[0].descriptor.revision, leases[1].descriptor.revision);
        let count = |events: &mut tokio::sync::broadcast::Receiver<
            crate::capability::ownership::OwnershipChange,
        >| {
            let mut count = 0;
            while let Ok(event) = events.try_recv() {
                if matches!(
                    event,
                    crate::capability::ownership::OwnershipChange::SourceBindingsChanged
                ) {
                    count += 1;
                }
            }
            count
        };
        assert_eq!(count(&mut events), 1);
        host.clone().close_and_await().await;
        host.close_and_await().await;
        assert_eq!(count(&mut events), 1);
        for lease in leases {
            assert!(facade.validate_lease(&lease).is_err());
        }
    }
}

#[tokio::test]
#[ignore = "explicit resource measurement"]
async fn resource_timings() {
    for size in [2, 1, 100, 1000] {
        let gateway = size == 2;
        let namespace = if gateway {
            "aleph/gateway"
        } else {
            crate::search::SEARCH_PROVIDER_NAMESPACE
        };
        let scope = Scope {
            namespace: Some(namespace.into()),
            ..Default::default()
        };
        let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
        let facade = host.facade();
        let batch = || {
            if gateway {
                vec![
                    network_access::registration(),
                    authorization::registration(),
                ]
            } else {
                (0..size)
                    .map(|index| {
                        static CONTRACT: std::sync::LazyLock<ResourceContract> =
                            std::sync::LazyLock::new(|| {
                                ResourceContract::operator(
                                    crate::search::search_provider_schema(),
                                    ResourceOrder::Search,
                                )
                            });
                        OwnedResource::new(
                            CapabilityId {
                                namespace: namespace.into(),
                                name: format!("test-{index:04}"),
                            },
                            &CONTRACT,
                            ResourceSource::Static,
                        )
                    })
                    .collect()
            }
        };
        for sample in 0..35 {
            let entries = batch();
            let start = Instant::now();
            let tokens = facade
                .replace_owned_resources(&[], entries, |_, _| {})
                .unwrap();
            let install = start.elapsed().as_nanos();
            assert_eq!(tokens.len(), size);
            let entries = batch();
            let start = Instant::now();
            let next = facade
                .replace_owned_resources(&tokens, entries, |_, _| {})
                .unwrap();
            let replace = start.elapsed().as_nanos();
            let start = Instant::now();
            let data = describe_mounted(None, scope.clone(), &host)
                .await
                .result
                .unwrap();
            let describe = start.elapsed().as_nanos();
            let rows = data["capabilities"].as_array().unwrap();
            assert_eq!(rows.len(), size);
            let revision = &rows[0]["descriptor"]["revision"];
            let mut fingerprints = std::collections::HashSet::new();
            for row in rows {
                let descriptor = &row["descriptor"];
                assert_eq!(&descriptor["revision"], revision);
                let fingerprint = &descriptor["schema"]["fingerprint"];
                if fingerprints.insert(fingerprint) {
                    assert_eq!(
                        fingerprint,
                        &hex::encode(
                            crate::gateway::channel_registry::binding::canonical_schema_fingerprint(
                                &row["schema"]
                            )
                        )
                    );
                }
            }
            let start = Instant::now();
            facade
                .replace_owned_resources(&next, vec![], |_, _| {})
                .unwrap();
            let withdraw = start.elapsed().as_nanos();
            if sample >= 5 {
                println!("RESOURCE,{size},{sample},{install},{replace},{describe},{withdraw}");
            }
        }
        host.close_and_await().await;
    }
}
