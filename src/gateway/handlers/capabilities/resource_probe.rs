use super::*;
use crate::capability::{
    descriptor::CapabilityId, ownership::OwnershipTree, projection_host::ProjectionHost,
};
use crate::gateway::{
    channel::ChannelId, channel_registry::ChannelRegistry, network_access, security::authorization,
};
use crate::sync_primitives::Arc;
use std::time::Instant;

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
            crate::gateway::channel_registry::capability::instance_registration(
                crate::gateway::channel_registry::capability::instance_id(&id),
            )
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
                        crate::gateway::resource_registration(
                            CapabilityId {
                                namespace: namespace.into(),
                                name: format!("test-{index:04}"),
                            },
                            crate::search::search_provider_schema(),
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
