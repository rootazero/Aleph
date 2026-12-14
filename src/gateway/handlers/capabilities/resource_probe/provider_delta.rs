//! Public-API regression and opt-in paired benchmark. No upstream requests.
use crate::{
    capability::{
        descriptor::CapabilityId,
        facade::{Reference, Scope, Zahir},
        ownership::OwnershipTree,
        zahir_facade::ZahirFacade,
    },
    gateway::security::{SecurityStore, SharedTokenManager},
    search::{SearchHandle, SEARCH_PROVIDER_NAMESPACE},
    Config,
};
use std::{
    sync::{Arc, Barrier},
    time::Instant,
};

fn reference(name: &str) -> Reference {
    Reference {
        id: CapabilityId {
            namespace: SEARCH_PROVIDER_NAMESPACE.into(),
            name: name.into(),
        },
        visibility: Default::default(),
    }
}
fn fixture(
    size: usize,
) -> (
    Arc<OwnershipTree>,
    tempfile::TempDir,
    Arc<ZahirFacade>,
    Config,
    SearchHandle,
) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        dir.path().join("t.vault"),
    ));
    vault.generate_token().unwrap();
    let tree = Arc::new(OwnershipTree::new());
    let facade = ZahirFacade::new(Default::default(), tree.clone());
    let mut cfg = Config::default();
    let search = cfg.search.get_or_insert_default();
    search.enabled = true;
    search.default_provider = "alpha".into();
    search.web_fetch_fallback = false;
    search.backends.clear();
    for i in 0..size {
        let name = match i {
            0 => "alpha".to_string(),
            1 => "beta".to_string(),
            _ => format!("p{i}"),
        };
        search.backends.insert(
            name.clone(),
            serde_json::from_value(
                serde_json::json!({"provider_type":"tavily", "api_key":format!("fixture-{name}")}),
            )
            .unwrap(),
        );
    }
    let handle = SearchHandle::from_config(&cfg, vault, facade.clone()).unwrap();
    (tree, dir, facade, cfg, handle)
}

#[test]
fn search_delta_preserves_alpha() {
    let (_tree, _dir, facade, mut cfg, handle) = fixture(8);
    let original = handle.snapshot();
    let old_alpha = original.get_provider("alpha").unwrap().clone();
    let alpha_before = facade.resolve(reference("alpha")).unwrap();
    let beta = facade.resolve(reference("beta")).unwrap();
    assert!(handle.apply_config(&cfg));
    assert!(
        Arc::ptr_eq(&original, &handle.snapshot()),
        "identical apply retired the route"
    );
    cfg.search.as_mut().unwrap().default_provider = "beta".into();
    assert!(handle.apply_config(&cfg));
    assert!(!Arc::ptr_eq(&original, &handle.snapshot()));
    assert_eq!(beta, facade.resolve(reference("beta")).unwrap());
    cfg.search
        .as_mut()
        .unwrap()
        .backends
        .get_mut("beta")
        .unwrap()
        .api_key = Some("rotated".into());
    assert!(handle.apply_config(&cfg));
    let new_alpha = handle.snapshot().get_provider("alpha").unwrap().clone();
    assert!(Arc::ptr_eq(&old_alpha, &new_alpha));
    let alpha_after = facade.resolve(reference("alpha")).unwrap();
    assert_eq!(alpha_before, alpha_after);
    assert!(facade.validate_lease(&beta).is_err());
    let beta = facade.resolve(reference("beta")).unwrap();
    cfg.search.as_mut().unwrap().backends.remove("beta");
    assert!(handle.apply_config(&cfg));
    assert!(facade.validate_lease(&beta).is_err());
    assert!(facade.validate_lease(&alpha_before).is_ok());
    drop(handle);
    drop(original);
    assert!(facade.resolve(reference("alpha")).is_err());
}

fn view(facade: &ZahirFacade) -> Vec<(String, u64)> {
    let mut v: Vec<_> = facade
        .describe(Scope {
            namespace: Some(SEARCH_PROVIDER_NAMESPACE.into()),
            ..Default::default()
        })
        .capabilities
        .into_iter()
        .map(|d| (d.id.name, d.revision.0))
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn route_only_preserves_backends() {
    for size in [1, 2] {
        let (tree, _dir, facade, mut cfg, handle) = fixture(size);
        let mut events = tree.subscribe_changes();
        let old = handle.snapshot();
        let before = view(&facade);
        assert_eq!(old.default_for_test(), "alpha");
        cfg.search.as_mut().unwrap().default_provider = if size == 1 {
            String::new()
        } else {
            "beta".into()
        };
        assert!(handle.apply_config(&cfg));
        let new = handle.snapshot();
        assert_eq!(
            new.default_for_test(),
            if size == 1 { "alpha" } else { "beta" }
        );
        for (name, _) in &before {
            assert!(Arc::ptr_eq(
                old.get_provider(name).unwrap(),
                new.get_provider(name).unwrap()
            ));
        }
        assert_eq!(view(&facade), before);
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
    }
}

#[test]
#[ignore = "paired local benchmark"]
fn pass3_provider_delta() {
    for size in [1, 2, 100, 1000] {
        let (tree, _dir, facade, mut cfg, handle) = fixture(size);
        let mut events = tree.subscribe_changes();
        for mode in ["noop", "route", "single", "all", "concurrent"] {
            // An absent default is promoted to the only available backend.
            if (size == 1 && mode == "route") || (size == 2 && mode != "route") {
                continue;
            }
            for round in 0..35 {
                let snapshot = handle.snapshot();
                let before = view(&facade);
                assert_eq!(before.len(), size);
                let search = cfg.search.as_mut().unwrap();
                if mode == "route" {
                    search.default_provider = if round % 2 == 0 { "beta" } else { "alpha" }.into();
                }
                for (name, b) in &mut search.backends {
                    if mode == "all" || (matches!(mode, "single" | "concurrent") && name == "alpha")
                    {
                        b.api_key = Some(format!("fixture-{mode}-{round}-{name}"));
                    }
                }
                let barrier = Barrier::new(2);
                let mut views = Vec::new();
                let (elapsed, ok) = std::thread::scope(|s| {
                    if mode == "concurrent" {
                        s.spawn(|| {
                            barrier.wait();
                            for _ in 0..3 {
                                let start = Instant::now();
                                let rows = view(&facade);
                                views.push((rows, start.elapsed().as_nanos()));
                            }
                        });
                        barrier.wait();
                    }
                    let start = Instant::now();
                    let ok = handle.apply_config(&cfg);
                    (start.elapsed().as_nanos(), ok)
                });
                let after = view(&facade);
                assert_eq!(after.len(), size);
                let mut read = 0;
                for (rows, ns) in views {
                    assert!(rows == before || rows == after);
                    read += ns;
                }
                let current = handle.snapshot();
                assert_eq!(
                    current.default_for_test(),
                    cfg.search.as_ref().unwrap().default_provider.as_str()
                );
                let route_changes =
                    usize::from(snapshot.default_for_test() != current.default_for_test());
                assert_eq!(route_changes, usize::from(mode == "route"));
                let turnover = before
                    .iter()
                    .filter(|(n, _)| {
                        !Arc::ptr_eq(
                            snapshot.get_provider(n).unwrap(),
                            current.get_provider(n).unwrap(),
                        )
                    })
                    .count();
                let revisions = before.iter().zip(&after).filter(|(a, b)| a != b).count();
                let mut changes = 0;
                while let Ok(e) = events.try_recv() {
                    if matches!(
                        e,
                        crate::capability::ownership::OwnershipChange::SourceBindingsChanged
                    ) {
                        changes += 1;
                    }
                }
                let start = Instant::now();
                drop(snapshot);
                let release = start.elapsed().as_nanos();
                println!("DELTA,{size},{mode},{round},{elapsed},{read},{turnover},{revisions},{changes},{},{route_changes},{release}",usize::from(!ok));
                assert!(ok);
                let expected = match mode {
                    "noop" | "route" => 0,
                    "all" => size,
                    _ => 1,
                };
                assert_eq!(
                    (turnover, revisions, changes),
                    (expected, expected, usize::from(expected > 0))
                );
            }
        }
    }
}

#[test]
#[ignore = "paired local benchmark"]
fn provider_delta_matrix() {
    for size in [1, 100, 1000] {
        let (tree, _dir, facade, mut cfg, handle) = fixture(size);
        let mut events = tree.subscribe_changes();
        for mode in ["noop", "single", "all", "concurrent"] {
            for round in 0..35 {
                let snapshot = handle.snapshot();
                let before = view(&facade);
                assert_eq!(before.len(), size);
                for (name, b) in &mut cfg.search.as_mut().unwrap().backends {
                    if mode == "all" || (mode != "noop" && name == "alpha") {
                        b.api_key = Some(format!("fixture-{mode}-{round}-{name}"));
                    }
                }
                let barrier = Barrier::new(2);
                let mut views = Vec::new();
                let (elapsed, ok) = std::thread::scope(|s| {
                    if mode == "concurrent" {
                        s.spawn(|| {
                            barrier.wait();
                            for _ in 0..3 {
                                let start = Instant::now();
                                let rows = view(&facade);
                                views.push((rows, start.elapsed().as_nanos()));
                            }
                        });
                        barrier.wait();
                    }
                    let start = Instant::now();
                    let ok = handle.apply_config(&cfg);
                    (start.elapsed().as_nanos(), ok)
                });
                let after = view(&facade);
                assert_eq!(after.len(), size);
                let mut read = 0;
                for (rows, ns) in views {
                    assert!(rows == before || rows == after);
                    read += ns;
                }
                let current = handle.snapshot();
                let builds = before
                    .iter()
                    .filter(|(n, _)| {
                        !Arc::ptr_eq(
                            snapshot.get_provider(n).unwrap(),
                            current.get_provider(n).unwrap(),
                        )
                    })
                    .count();
                let revisions = before.iter().zip(&after).filter(|(a, b)| a != b).count();
                let mut changes = 0;
                while let Ok(e) = events.try_recv() {
                    if matches!(
                        e,
                        crate::capability::ownership::OwnershipChange::SourceBindingsChanged
                    ) {
                        changes += 1;
                    }
                }
                println!("DELTA,{size},{mode},{round},{elapsed},{read},{builds},{revisions},{changes},{}",usize::from(!ok));
                assert!(ok);
            }
        }
    }
}
