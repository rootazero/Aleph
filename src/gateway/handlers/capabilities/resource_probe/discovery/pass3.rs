use super::*;

#[tokio::test]
async fn recreated_name_rejects_old_token() {
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(Default::default(), tree.clone());
    let facade = host.facade();
    let replace = |retiring: &[_], installing| {
        facade
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring,
                    installing,
                },
                |_, _| {},
            )
            .unwrap()
    };
    let old = replace(&[], vec![search(0, SPARSE)]);
    assert!(tree.registration_generation(&old[0]).is_some());
    replace(&old, vec![]);
    assert_eq!(measure(&host, "withdrawn", Some(SPARSE), 0, 0).await, None);
    let fresh = replace(&[], vec![search(0, SPARSE)]);
    assert_eq!(old[0].capability(), fresh[0].capability());
    assert_eq!(tree.registration_generation(&old[0]), None);
    assert!(tree.registration_generation(&fresh[0]).is_some());
    assert!(measure(&host, "recreated", Some(SPARSE), 1, 0)
        .await
        .is_some());
    replace(&fresh, vec![]);
    host.close_and_await().await;
}

#[tokio::test]
async fn browser_discovery_respects_scope_without_activation() {
    use crate::capability::{
        browser_source::{browser_provider_id, BrowserCapabilitySource},
        policy::PolicyEngine,
        special::CapabilityHandlerRegistry,
    };
    use crate::gateway::browser_provider::{BrowserProviderDesired, BrowserProviderRuntime};
    use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let source = BrowserCapabilitySource::new(BrowserProviderRuntime::new(
        path.join("absent"),
        path.join("browser"),
        BrowserProviderDesired::from_config(&Default::default()),
    ));
    let before = source.snapshot();
    let tree = Arc::new(OwnershipTree::new());
    let memory = MemoryRuntime::new(
        MemoryRuntimeConfig {
            metadata_path: path.join("metadata.db"),
            note_memory_dir: path.join("notes"),
            retrieval_tuning: Default::default(),
        },
        tree.clone(),
    );
    let policy = PolicyEngine::with_shared_tree(tree.clone(), Default::default()).unwrap();
    let host = ProjectionHost::mount_with_runtime_sources(
        Default::default(),
        tree,
        memory,
        CapabilityHandlerRegistry::new(),
        Arc::new(policy),
        Default::default(),
        false,
        Some(&source),
        None,
        None,
    );
    let facade = host.facade();
    let (desc, status) = facade.describe_browser_provider(&Scope::default()).unwrap();
    assert_eq!(desc.id, browser_provider_id());
    assert_eq!(status, before);
    assert!(facade
        .describe_browser_provider(&Scope {
            namespace: Some(SPARSE.into()),
            ..Default::default()
        })
        .is_none());
    assert_eq!(source.snapshot(), before);
    host.close_and_await().await;
}

#[test]
fn true_empty_is_distinct_from_namespace_miss() {
    for (case, entries) in [("true_empty", 0), ("empty", SIZE)] {
        let fixture = fixture_entries(case);
        let hits = fixture
            .iter()
            .filter(|item| item.registration().descriptor.id.namespace == "probe/absent")
            .count();
        assert_eq!((fixture.len(), hits), (entries, 0), "{case}");
    }
}

#[tokio::test]
async fn matched_output_has_equal_wire_bytes() {
    let scope = Scope {
        namespace: Some(SPARSE.into()),
        ..Default::default()
    };
    let mut expected = None;
    for entries in [catalog(), catalog().into_iter().rev().collect()] {
        let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
        let tokens = host
            .facade()
            .replace_owned_resources(
                OwnedDelta {
                    retained: &[],
                    retiring: &[],
                    installing: entries,
                },
                |_, _| {},
            )
            .unwrap();
        let response = describe_mounted(None, scope.clone(), &host).await;
        let rows = response.result.as_ref().unwrap()["capabilities"]
            .as_array()
            .unwrap();
        assert_eq!(rows.len(), 10);
        assert!(rows
            .iter()
            .all(|row| row["descriptor"]["revision"].as_u64().unwrap() > 0));
        let bytes = serde_json::to_vec(&response).unwrap();
        assert_eq!(&bytes, expected.get_or_insert_with(|| bytes.clone()));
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
        host.close_and_await().await;
    }
}

fn fixture_entries(case: &str) -> Vec<OwnedResource> {
    match case {
        "true_empty" => vec![],
        "empty" => catalog(),
        _ => panic!("unknown fixture {case}"),
    }
}

async fn measure(
    host: &ProjectionHost,
    case: &str,
    namespace: Option<&str>,
    rows: usize,
    sample: usize,
) -> Option<u64> {
    let scope = Scope {
        namespace: namespace.map(str::to_owned),
        ..Default::default()
    };
    let start = Instant::now();
    let response = describe_mounted(None, scope, host).await;
    let describe = start.elapsed().as_nanos();
    let start = Instant::now();
    let bytes = serde_json::to_vec(&response).unwrap();
    let encode = start.elapsed().as_nanos();
    let result = response.result.unwrap();
    let data = result["capabilities"].as_array().unwrap();
    assert_eq!(data.len(), rows, "{case}");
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
        // Racing reads have two valid revisions, checked against the actual publication below.
        if !case.ends_with("during_write") {
            use sha2::{Digest, Sha256};
            println!(
                "WIRE,{case},{sample},{}",
                hex::encode(Sha256::digest(&bytes))
            );
        }
        println!(
            "DISCOVERY,{case},{sample},{rows},{},{describe},{encode}",
            bytes.len()
        );
    }
    data.first()
        .map(|row| row["descriptor"]["revision"].as_u64().unwrap())
}

fn case_prefix(case: &str) -> String {
    if case == "dense" {
        String::new()
    } else {
        format!("{case}_")
    }
}

async fn run_readers(host: &ProjectionHost, case: &str, namespace: Option<&str>, rows: usize) {
    let runtime = tokio::runtime::Handle::current();
    let prefix = case_prefix(case);
    let first = format!("{prefix}reader");
    let second = format!("{prefix}reader2");
    for sample in 0..WARMUP + SAMPLES {
        let gate = std::sync::Barrier::new(2);
        let read = |label: &str| {
            gate.wait();
            runtime.block_on(measure(host, label, namespace, rows, sample))
        };
        std::thread::scope(|threads| {
            let peer = threads.spawn(|| read(&first));
            let other = threads.spawn(|| read(&second));
            assert_eq!(peer.join().unwrap(), other.join().unwrap());
        });
    }
}

// Keep the read fixture fixed while a complete Search batch rotates in the same registry.
async fn replace_during_read(
    host: &ProjectionHost,
    case: &str,
    namespace: Option<&str>,
    rows: usize,
    mut tokens: Vec<crate::capability::ownership::RegistrationToken>,
) -> Vec<crate::capability::ownership::RegistrationToken> {
    let runtime = tokio::runtime::Handle::current();
    let facade = host.facade();
    let label = format!("{}during_write", case_prefix(case));
    let mut revision = measure(host, "before", Some(SPARSE), 10, 0).await.unwrap();
    for sample in 0..WARMUP + SAMPLES {
        // A newly mounted source can advance the catalog without changing retained rows.
        let catalog_revision = facade.provider_revision_for_test();
        let batch = catalog();
        let gate = std::sync::Barrier::new(2);
        let (next, observed) = std::thread::scope(|threads| {
            let peer = threads.spawn(|| {
                gate.wait();
                runtime.block_on(measure(host, &label, namespace, rows, sample))
            });
            gate.wait();
            let started = Instant::now();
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
            let ns = started.elapsed().as_nanos();
            if sample >= WARMUP {
                if case == "dense" {
                    println!("WRITE,{sample},{ns}");
                } else {
                    println!("WRITE,{case},{sample},{ns}");
                }
            }
            (next, peer.join().unwrap())
        });
        tokens = next;
        let latest = measure(host, "latest", Some(SPARSE), 10, 0).await.unwrap();
        assert_eq!(latest, catalog_revision + 1);
        assert_eq!(facade.provider_revision_for_test(), latest);
        if matches!(case, "sparse" | "dense") {
            assert!(observed == Some(revision) || observed == Some(latest));
        }
        revision = latest;
    }
    tokens
}

#[tokio::test]
#[ignore = "explicit discovery measurement"]
async fn pass3_discovery() {
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(Default::default(), tree.clone());
    let facade = host.facade();
    let absent = Some("probe/absent");
    assert!(fixture_entries("true_empty").is_empty());
    for sample in 0..WARMUP + SAMPLES {
        measure(&host, "true_empty", absent, 0, sample).await;
    }
    run_readers(&host, "true_empty", absent, 0).await;
    let mut tokens = facade
        .replace_owned_resources(
            OwnedDelta {
                retained: &[],
                retiring: &[],
                installing: fixture_entries("empty"),
            },
            |_, _| {},
        )
        .unwrap();
    let cases = [
        ("dense", None, SIZE),
        ("sparse", Some(SPARSE), 10),
        ("empty", absent, 0),
    ];
    for (case, namespace, rows) in cases {
        for sample in 0..WARMUP + SAMPLES {
            measure(&host, case, namespace, rows, sample).await;
        }
    }
    for (case, namespace, rows) in cases {
        run_readers(&host, case, namespace, rows).await;
        tokens = replace_during_read(&host, case, namespace, rows, tokens).await;
    }
    let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree));
    for i in 0..128 {
        channels
            .register_webhook(&ChannelId::new(format!("probe-{i:04}")), json!({}), false)
            .await
            .unwrap();
    }
    host.mount_channels(channels).await.unwrap();
    let ns = Some("aleph/gateway/channels");
    for sample in 0..WARMUP + SAMPLES {
        measure(&host, "channels", ns, 128, sample).await;
    }
    run_readers(&host, "channels", ns, 128).await;
    tokens = replace_during_read(&host, "channels", ns, 128, tokens).await;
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

#[tokio::test(flavor = "current_thread")]
async fn first_channel_read_cannot_ack_incomplete_batch() {
    use crate::gateway::channel_registry::capability::CHANNEL_INSTANCE_NAMESPACE;
    let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
    let channels = Arc::new(ChannelRegistry::new());
    host.mount_channels(channels.clone()).await.unwrap();
    let mut config = crate::Config::default();
    config.channels.clear();
    config.channels.insert(
        "telegram.probe".into(),
        json!({"type":"telegram", "enabled":false}),
    );
    channels.record_channel_instance_declarations(&config);
    let scope = Scope {
        namespace: Some(CHANNEL_INSTANCE_NAMESPACE.into()),
        ..Default::default()
    };
    let mut read = std::pin::pin!(describe_mounted(Some(json!(13)), scope, &host));
    if let std::task::Poll::Ready(early) = futures::poll!(&mut read) {
        panic!(
            "synchronous read before worker returned {:?} rows",
            early
                .result
                .as_ref()
                .and_then(|result| result["capabilities"].as_array())
                .map(Vec::len)
        );
    }
    let response = tokio::time::timeout(std::time::Duration::from_secs(2), read)
        .await
        .unwrap();
    let value = response.result.unwrap();
    let rows = value["capabilities"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["descriptor"]["provider_status"]["channel_id"],
        "telegram.probe"
    );
    host.clone().close_and_await().await;
}
