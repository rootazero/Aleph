use super::*;

mod mounted;
mod pass3;

const SIZE: usize = 1000;
const SPARSE: &str = "probe/sparse";
const WARMUP: usize = 5;
const SAMPLES: usize = 30;

fn search(index: usize, namespace: &str) -> OwnedResource {
    static CONTRACT: std::sync::LazyLock<ResourceContract> = std::sync::LazyLock::new(|| {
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
}

#[tokio::test]
async fn mixed_catalog_matches_the_rpc_contract() {
    use crate::gateway::channel_registry::capability as channel;
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(Default::default(), tree.clone());
    let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree));
    let id = ChannelId::new("mixed");
    channels
        .register_webhook(&id, json!({}), false)
        .await
        .unwrap();
    let facade = host.facade();
    host.mount_channels(channels.clone()).await.unwrap();
    host.mount_gateway_resources().unwrap();
    let (cursor, entries) = facade.describe_special(&Scope::default());
    let specials = special_descriptions(entries);
    let names = [search(2, SPARSE), search(1, SPARSE)];
    let instance = channels
        .channel_instance_snapshot()
        .await
        .into_iter()
        .find(|instance| instance.id == id)
        .expect("registered webhook instance");
    let mut expected = vec![
        network_access::registration(),
        authorization::registration(),
        crate::builtin_tools::scratchpad::version::registration(),
        #[cfg(unix)]
        crate::capability::recovery::registration(),
        crate::capability::research::registration(),
        crate::capability::workbench::registration(),
        crate::gateway::thinking::registration(),
        search(1, SPARSE),
        search(2, SPARSE),
        channel::instance_registration(
            channel::instance_id(&id),
            instance.generation,
            instance.expiry,
        ),
        channel::registration(),
    ];
    let types = channel::supported_types();
    expected.extend(types.into_iter().map(channel::type_registration));
    expected.sort_by(|a, b| {
        a.contract.order.cmp(&b.contract.order).then_with(|| {
            a.registration()
                .descriptor
                .id
                .name
                .cmp(&b.registration().descriptor.id.name)
        })
    });
    let tokens = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: names.into(),
            },
            |_, _| {},
        )
        .unwrap();
    let response = describe_mounted(Some(json!(19)), Scope::default(), &host).await;
    assert_eq!(response.id, Some(json!(19)));
    let data = response.result.unwrap();
    assert_eq!(data["cursor"], cursor.0);
    let rows: Vec<CapabilityDescription> =
        serde_json::from_value(data["capabilities"].clone()).unwrap();
    let (prefix, resources) = rows.split_at(specials.len());
    assert_eq!(prefix, specials);
    assert_eq!(resources.len(), expected.len());
    let mounted_count = expected.len();
    let mut by_name = std::collections::HashMap::new();
    for row in resources {
        let name = row.descriptor["id"].as_str().unwrap().to_owned();
        assert!(by_name
            .insert(name, row.descriptor["revision"].as_u64())
            .is_none());
    }
    // Channels commit first; Gateway and then the probe resources share their own revisions.
    for name in [
        "aleph/chat/plan",
        "aleph/chat/research",
        "aleph/chat/workbench",
        "aleph/chat/thinking",
        "aleph/gateway/network",
        "aleph/gateway/authorization",
    ] {
        assert_eq!(by_name.get(name), Some(&Some(2)), "{name}");
    }
    for name in ["probe/sparse/test-0001", "probe/sparse/test-0002"] {
        assert_eq!(by_name.get(name), Some(&Some(3)), "{name}");
    }
    for (row, registration) in resources.iter().zip(expected) {
        let source = &registration.registration().descriptor;
        let schema = registration.contract.schema.as_ref();
        let mut descriptor = wire_descriptor(source.clone());
        descriptor["revision"] = row.descriptor["revision"].clone();
        assert!(descriptor["revision"].as_u64().unwrap() > 0);
        if let ResourceSource::Status(status) = &registration.source {
            descriptor["provider_status"] = (**status).clone();
        }
        if source.id == channel::instance_id(&id) {
            descriptor["provider_status"] =
                json!({"channel_id": "mixed", "platform": "webhook", "state": "disabled"});
        }
        assert_eq!(row.descriptor, descriptor);
        assert_eq!(&row.schema, schema);
        assert_eq!(
            row.descriptor["schema"]["fingerprint"],
            hex::encode(crate::capability::owned_resource::canonical_schema_fingerprint(schema))
        );
    }
    channels.unregister_bound_channel(&id).await.unwrap();
    let after = describe_mounted(None, Scope::default(), &host)
        .await
        .result
        .unwrap();
    assert_eq!(after["cursor"], cursor.0);
    let remaining: Vec<CapabilityDescription> =
        serde_json::from_value(after["capabilities"].clone()).unwrap();
    let (prefix, resources) = remaining.split_at(specials.len());
    assert_eq!(prefix, specials);
    assert_eq!(resources.len(), mounted_count - 1);
    assert!(resources
        .iter()
        .all(|row| row.descriptor["provider_status"].is_null()
            || row.descriptor["provider_status"]["configurable"] == true));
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

fn catalog() -> Vec<OwnedResource> {
    (0..SIZE)
        .rev()
        .map(|i| {
            search(
                i,
                if i < 10 {
                    SPARSE
                } else {
                    crate::search::SEARCH_PROVIDER_NAMESPACE
                },
            )
        })
        .collect()
}

async fn measure(
    host: &ProjectionHost,
    case: &str,
    namespace: Option<&str>,
    rows: usize,
    sample: usize,
) -> (Option<u64>, Instant, Instant) {
    let scope = Scope {
        namespace: namespace.map(str::to_owned),
        ..Default::default()
    };
    let start = Instant::now();
    let response = describe_mounted(None, scope, host).await;
    let finished = Instant::now();
    let window = (start, finished);
    let describe = (finished - start).as_nanos();
    let start = Instant::now();
    let bytes = serde_json::to_vec(&response).unwrap();
    let encode = start.elapsed().as_nanos();
    let result = response.result.unwrap();
    let data = result["capabilities"].as_array().unwrap();
    assert_eq!(data.len(), rows, "{case}");
    let data = if rows > SIZE {
        mounted::owned_rows(data)
    } else {
        data
    };
    for pair in data.windows(2) {
        let a = &pair[0]["descriptor"];
        let b = &pair[1]["descriptor"];
        assert_eq!(a["revision"], b["revision"]);
        assert!(
            a["id"].as_str().unwrap().rsplit('/').next()
                < b["id"].as_str().unwrap().rsplit('/').next()
        );
    }
    if sample >= WARMUP {
        println!(
            "DISCOVERY,{case},{sample},{rows},{},{describe},{encode}",
            bytes.len()
        );
    }
    let revision = data
        .first()
        .map(|row| row["descriptor"]["revision"].as_u64().unwrap());
    (revision, window.0, window.1)
}

#[tokio::test]
#[ignore = "explicit discovery measurement"]
async fn discovery_matrix() {
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(Default::default(), tree.clone());
    run_catalog(&host, 0).await;
    host.close_and_await().await;
    measure_channels(tree).await;
}

async fn run_catalog(host: &ProjectionHost, providers: usize) {
    let facade = host.facade();
    let mut tokens = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: catalog(),
            },
            |_, _| {},
        )
        .unwrap();
    for (case, namespace, rows) in [
        ("dense", None, SIZE + providers),
        ("sparse", Some(SPARSE), 10),
        ("empty", Some("probe/absent"), 0),
    ] {
        for sample in 0..WARMUP + SAMPLES {
            measure(host, case, namespace, rows, sample).await;
        }
    }
    let mut revision = measure(host, "initial", Some(SPARSE), 10, 0)
        .await
        .0
        .unwrap();
    for replace in [false, true] {
        for sample in 0..WARMUP + SAMPLES {
            let batch = replace.then(catalog);
            let barrier = std::sync::Barrier::new(2);
            let runtime = tokio::runtime::Handle::current();
            let (next, observed, window) = std::thread::scope(|threads| {
                let peer = threads.spawn(|| {
                    barrier.wait();
                    runtime.block_on(measure(
                        host,
                        if replace { "during_write" } else { "reader" },
                        None,
                        SIZE + providers,
                        sample,
                    ))
                });
                let (next, first, last) = if let Some(batch) = batch {
                    barrier.wait();
                    let start = Instant::now();
                    let next = facade
                        .replace_owned_resources(
                            OwnedDelta {
                                retained: &[],
                                retiring: &tokens,
                                installing: batch,
                            },
                            |_, _| {},
                        )
                        .unwrap();
                    let end = Instant::now();
                    let elapsed = (end - start).as_nanos();
                    if sample >= WARMUP {
                        println!("WRITE,{sample},{elapsed}");
                    }
                    (next, start, end)
                } else {
                    let other = threads
                        .spawn(|| {
                            barrier.wait();
                            runtime.block_on(measure(
                                host,
                                "reader2",
                                None,
                                SIZE + providers,
                                sample,
                            ))
                        })
                        .join()
                        .unwrap();
                    assert_eq!(other.0, Some(revision));
                    (tokens, other.1, other.2)
                };
                let (read, start, end) = peer.join().unwrap();
                let window = (end.max(last) - start.min(first)).as_nanos();
                (next, read.unwrap(), window)
            });
            tokens = next;
            let previous = revision;
            if replace {
                revision += 1;
                let latest = measure(host, "latest", Some(SPARSE), 10, 0).await;
                assert_eq!(latest.0, Some(revision));
            }
            assert!(observed == previous || observed == revision);
            if sample >= WARMUP {
                let case = if replace { "during_write" } else { "reader" };
                println!("RACE,{case},{sample},{observed},{revision},{window}");
            }
        }
    }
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

async fn measure_channels(tree: Arc<OwnershipTree>) {
    let host = ProjectionHost::mount(Default::default(), tree.clone());
    let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree));
    for i in 0..128 {
        channels
            .register_webhook(&ChannelId::new(format!("probe-{i:04}")), json!({}), false)
            .await
            .unwrap();
    }
    host.mount_channels(channels).await.unwrap();
    for sample in 0..WARMUP + SAMPLES {
        measure(
            &host,
            "channels",
            Some("aleph/gateway/channels"),
            128,
            sample,
        )
        .await;
    }
    host.close_and_await().await;
}
