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
    OwnedDelta, OwnedResource, ResourceContract, ResourceOrder, ResourceSource,
};
mod discovery;
mod provider_delta;

fn static_resource(id: CapabilityId) -> OwnedResource {
    static CONTRACT: std::sync::LazyLock<ResourceContract> = std::sync::LazyLock::new(|| {
        ResourceContract::operator(network_access::schema(), ResourceOrder::Network)
    });
    OwnedResource::new(id, &CONTRACT, ResourceSource::Static)
}

#[tokio::test]
async fn owned_batch_identity() {
    use crate::gateway::caller_identity::CALLER_ROLE;
    let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
    let facade = host.facade();
    let resource = |namespace: &str| {
        static_resource(CapabilityId {
            namespace: namespace.into(),
            name: "shared".into(),
        })
    };
    let tokens = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: vec![resource("test/a"), resource("test/b")],
            },
            |_, _| {},
        )
        .unwrap();
    assert!(facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &tokens,
                installing: vec![resource("test/a"), resource("test/a")]
            },
            |_, _| panic!("duplicate publication")
        )
        .is_err());
    let mut ids = std::collections::HashSet::new();
    for namespace in ["test/a", "test/b"] {
        let scope = Scope {
            namespace: Some(namespace.into()),
            ..Default::default()
        };
        let result = describe_mounted(None, scope.clone(), &host)
            .await
            .result
            .unwrap();
        let rows = result["capabilities"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["schema"], *network_access::schema());
        ids.insert(rows[0]["descriptor"]["id"].as_str().unwrap().to_owned());
        let member = CALLER_ROLE
            .scope(Some("member".into()), describe_mounted(None, scope, &host))
            .await;
        assert_eq!(member.result.unwrap()["capabilities"], json!([]));
    }
    let distinct_ids = ids.len();
    assert_eq!(distinct_ids, 2);
    facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &tokens,
                installing: vec![],
            },
            |_, _| {},
        )
        .unwrap();
    host.close_and_await().await;
}

#[test]
fn fingerprint_matches_lowercase_hex_for_every_byte() {
    for start in (0..256).step_by(32) {
        let bytes = std::array::from_fn(|i| (start + i) as u8);
        assert_eq!(fingerprint_hex(&bytes), hex::encode(bytes));
    }
}

#[test]
fn wire_fields_preserve_protocol_bytes() {
    use crate::capability::{
        descriptor::{CapabilityFacets, CapabilityKind, CapabilityRevision},
        ownership::LifetimeScope,
    };
    let mut descriptor = network_access::registration()
        .registration()
        .descriptor
        .clone();
    descriptor.id = CapabilityId {
        namespace: "租户/a".into(),
        name: "x/β".into(),
    };
    descriptor.kind = CapabilityKind::EventSource;
    descriptor.lifetime = LifetimeScope::External;
    descriptor.revision = CapabilityRevision(u64::MAX);
    descriptor.schema.version = u32::MAX;
    descriptor.schema.fingerprint = [0xab; 32];
    descriptor.facets = CapabilityFacets::new()
        .with(CapabilityFacet::Callable)
        .with(CapabilityFacet::ProviderLifecycle);
    let expected = json!({
        "id": "租户/a/x/β", "namespace": "租户/a", "kind": "EventSource", "revision": u64::MAX,
        "schema": {"version": u32::MAX, "fingerprint": "ab".repeat(32)}, "lifetime": "External",
        "facets": {"callable": true, "external_effect": false, "provider_lifecycle": true}
    });
    assert_eq!(
        serde_json::to_vec(&wire_descriptor(descriptor)).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
}

#[test]
fn descriptions_preserve_protocol_bytes() {
    let rows = vec![
        CapabilityDescription {
            descriptor: json!({"id": "tool/z", "facets": {"callable": true}}),
            schema: json!({"properties": {"name": {"type": "string"}}, "required": ["name"]}),
        },
        CapabilityDescription {
            descriptor: json!({"id": "tool/a"}),
            schema: Value::Null,
        },
    ];
    for (id, cursor, descriptions) in [
        (None, Cursor(0), Vec::new()),
        (Some(json!("request")), Cursor(u64::MAX), rows),
    ] {
        let expected = JsonRpcResponse::success(
            id.clone(),
            json!({"capabilities": descriptions, "cursor": cursor.0}),
        );
        let actual = encode_descriptions(id, cursor, descriptions);
        assert_eq!(
            serde_json::to_vec(&actual).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
    }
}

#[tokio::test]
async fn declared_resource_round_trip() {
    use crate::capability::facade::{Reference, Zahir};
    use crate::gateway::caller_identity::CALLER_ROLE;
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(Default::default(), tree.clone());
    let facade = host.facade();
    let id = CapabilityId {
        namespace: "test/resources".into(),
        name: "extra".into(),
    };
    let declare = || static_resource(id.clone());
    let tokens = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: vec![declare()],
            },
            |_, _| {},
        )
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
    assert_eq!(read(scope.clone()).await.result.unwrap(), data);
    let replacement = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &tokens,
                installing: vec![declare()],
            },
            |_, _| {},
        )
        .unwrap();
    let current = facade.resolve(reference.clone()).unwrap();
    assert!(facade.validate_lease(&lease).is_err());
    facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &tokens,
                installing: vec![],
            },
            |_, _| {},
        )
        .unwrap();
    facade.validate_lease(&current).unwrap();
    let replaced = read(scope.clone()).await.result.unwrap();
    assert_eq!(replaced["cursor"], data["cursor"]);
    assert_eq!(
        replaced["capabilities"][0]["descriptor"],
        wire_descriptor(current.descriptor.clone())
    );
    assert_ne!(replaced["capabilities"], data["capabilities"]);
    facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &replacement,
                installing: vec![],
            },
            |_, _| {},
        )
        .unwrap();
    assert_eq!(
        read(scope.clone()).await.result.unwrap()["capabilities"],
        json!([])
    );
    assert!(facade.resolve(reference.clone()).is_err());
    let fresh = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: vec![declare()],
            },
            |_, _| {},
        )
        .unwrap();
    facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &tokens,
                installing: vec![],
            },
            |_, _| {},
        )
        .unwrap();
    assert!(facade.validate_lease(&lease).is_err());
    facade
        .validate_lease(&facade.resolve(reference).unwrap())
        .unwrap();
    facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &fresh,
                installing: vec![],
            },
            |_, _| {},
        )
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
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: vec![extra],
            },
            |_, _| {},
        )
        .unwrap();
    let revoked = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &tokens,
                retiring: &[],
                installing: vec![static_resource(CapabilityId {
                    namespace: "test/resources".into(),
                    name: "revoked".into(),
                })],
            },
            |_, _| {},
        )
        .unwrap();
    let revoked_lease = facade
        .resolve(Reference {
            id: revoked[0].capability().clone(),
            visibility: Default::default(),
        })
        .unwrap();
    assert_eq!(
        read(closed_scope.clone()).await.result.unwrap()["capabilities"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    tree.revoke_registration(&revoked[0]);
    assert!(facade.validate_lease(&revoked_lease).is_err());
    let live = read(closed_scope.clone()).await.result.unwrap();
    assert_eq!(live["capabilities"].as_array().unwrap().len(), 1);
    assert_eq!(
        live["capabilities"][0]["descriptor"]["id"],
        "test/resources/still-bound"
    );
    facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &revoked,
                installing: vec![],
            },
            |_, _| {},
        )
        .unwrap();
    host.clone().close_and_await().await;
    assert_eq!(
        read(closed_scope).await.result.unwrap()["capabilities"],
        json!([])
    );
    facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &tokens,
                installing: vec![],
            },
            |_, _| {},
        )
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
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: batch(),
            },
            |_, _| {},
        )
        .unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let writer = barrier.clone();
    let task = std::thread::spawn(move || {
        for _ in 0..64 {
            writer.wait();
            tokens = facade
                .replace_owned_resources(
                    OwnedDelta {
                        retained: &[],
                        retiring: &tokens,
                        installing: batch(),
                    },
                    |_, _| {},
                )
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
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &tokens,
                installing: vec![],
            },
            |_, _| {},
        )
        .unwrap();
    for response in observations {
        let data = response.result.unwrap();
        let rows = data["capabilities"].as_array().unwrap();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["descriptor"]["id"], "aleph/gateway/network");
        assert_eq!(rows[1]["descriptor"]["id"], "aleph/gateway/authorization");
        assert_eq!(&rows[0]["schema"], network_access::schema());
        assert_eq!(&rows[1]["schema"], authorization::schema());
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
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: vec![conflict],
                },
                |_, _| {},
            )
            .unwrap();
        use crate::capability::facade::{Reference, Zahir};
        let reference = |id| Reference {
            id,
            visibility: Default::default(),
        };
        let incumbent = reference(tokens[0].capability().clone());
        let lease = facade.resolve(incumbent.clone()).unwrap();
        let previous = facade.provider_revision_for_test();
        let mut events = tree.subscribe_changes();
        let result = if channel {
            host.mount_channels(channels).await
        } else {
            host.mount_gateway_resources()
        };
        assert!(result.is_err());
        assert_eq!(facade.provider_revision_for_test(), previous);
        let first = if channel {
            crate::gateway::channel_registry::capability::channel_service_id()
        } else {
            network_access::capability_id()
        };
        assert!(facade.resolve(reference(first)).is_err());
        facade.validate_lease(&lease).unwrap();
        assert_eq!(
            facade.resolve(incumbent).unwrap().descriptor.revision,
            lease.descriptor.revision
        );
        assert!(
            matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ),
            "partial publication: channel={channel}"
        );
        facade
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &tokens,
                    installing: vec![],
                },
                |_, _| {},
            )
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
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(Default::default(), tree.clone());
        let facade = host.facade();
        let mut events = tree.subscribe_changes();
        let mut check_event = || {
            assert!(matches!(
                events.try_recv(),
                Ok(crate::capability::ownership::OwnershipChange::SourceBindingsChanged)
            ));
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
        };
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
                .replace_owned_resources(
                    OwnedDelta {
                        retained: &[],
                        retiring: &[],
                        installing: entries,
                    },
                    |_, _| {},
                )
                .unwrap();
            let install = start.elapsed().as_nanos();
            check_event();
            assert_eq!(tokens.len(), size);
            let entries = batch();
            let start = Instant::now();
            let next = facade
                .replace_owned_resources(
                    OwnedDelta {
                        retained: &[],
                        retiring: &tokens,
                        installing: entries,
                    },
                    |_, _| {},
                )
                .unwrap();
            let replace = start.elapsed().as_nanos();
            check_event();
            let start = Instant::now();
            let data = describe_mounted(None, scope.clone(), &host)
                .await
                .result
                .unwrap();
            let describe = start.elapsed().as_nanos();
            let rows = data["capabilities"].as_array().unwrap();
            assert_eq!(rows.len(), size);
            let revision = &rows[0]["descriptor"]["revision"];
            for (index, row) in rows.iter().enumerate() {
                let (name, schema) = if gateway {
                    if index == 0 {
                        ("network".to_owned(), network_access::schema())
                    } else {
                        ("authorization".to_owned(), authorization::schema())
                    }
                } else {
                    (
                        format!("test-{index:04}"),
                        crate::search::search_provider_schema(),
                    )
                };
                assert_eq!(row["descriptor"]["id"], format!("{namespace}/{name}"));
                assert_eq!(&row["schema"], schema);
                let descriptor = &row["descriptor"];
                assert_eq!(&descriptor["revision"], revision);
                let fingerprint = &descriptor["schema"]["fingerprint"];
                if !gateway {
                    assert_eq!(fingerprint, &rows[0]["descriptor"]["schema"]["fingerprint"]);
                }
                if gateway || index == 0 {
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
                .replace_owned_resources(
                    OwnedDelta {
                        retained: &[],
                        retiring: &next,
                        installing: vec![],
                    },
                    |_, _| {},
                )
                .unwrap();
            let withdraw = start.elapsed().as_nanos();
            check_event();
            assert_eq!(
                describe_mounted(None, scope.clone(), &host)
                    .await
                    .result
                    .unwrap()["capabilities"],
                json!([])
            );
            if sample >= 5 {
                println!("RESOURCE,{size},{sample},{install},{replace},{describe},{withdraw}");
            }
        }
        host.close_and_await().await;
    }
}
