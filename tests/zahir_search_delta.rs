//! Public-API regression and opt-in paired benchmark. No upstream requests.
use alephcore::{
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
fn fixture() -> (tempfile::TempDir, Arc<ZahirFacade>, Config, SearchHandle) {
    let dir = tempfile::tempdir().unwrap();
    let vault = Arc::new(SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        dir.path().join("t.vault"),
    ));
    vault.generate_token().unwrap();
    let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
    let mut cfg = Config::default();
    let search = cfg.search.get_or_insert_default();
    search.enabled = true;
    search.default_provider = "alpha".into();
    search.web_fetch_fallback = false;
    search.backends.clear();
    for name in [
        "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta",
    ] {
        search.backends.insert(
            name.into(),
            serde_json::from_value(
                serde_json::json!({"provider_type":"tavily", "api_key":format!("fixture-{name}")}),
            )
            .unwrap(),
        );
    }
    let handle = SearchHandle::from_config(&cfg, vault, facade.clone()).unwrap();
    (dir, facade, cfg, handle)
}

#[test]
fn search_delta_preserves_alpha() {
    let (_dir, facade, mut cfg, handle) = fixture();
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

#[test]
#[ignore = "paired local benchmark"]
fn measure_search_delta() {
    for mode in ["noop", "single", "all", "concurrent"] {
        let (_dir, facade, mut cfg, handle) = fixture();
        let mut rotations = 0;
        let mut errors = 0;
        let mut times = Vec::new();
        let mut reads = Vec::new();
        for round in 0..110 {
            let search = cfg.search.as_mut().unwrap();
            let before: Vec<_> = search
                .backends
                .keys()
                .map(|n| facade.resolve(reference(n)).unwrap())
                .collect();
            for (name, b) in &mut search.backends {
                if mode == "all" || (mode != "noop" && name == "beta") {
                    b.api_key = Some(format!("fixture-{round}-{name}"));
                }
            }
            let barrier = Barrier::new(2);
            std::thread::scope(|s| {
                if mode == "concurrent" {
                    s.spawn(|| {
                        barrier.wait();
                        for _ in 0..20 {
                            let start = Instant::now();
                            let snapshot = facade.describe(Scope {
                                namespace: Some(SEARCH_PROVIDER_NAMESPACE.into()),
                                ..Default::default()
                            });
                            let elapsed = start.elapsed().as_nanos();
                            assert_eq!(snapshot.capabilities.len(), 8);
                            if round >= 10 {
                                reads.push(elapsed);
                            }
                        }
                    });
                    barrier.wait();
                }
                let start = Instant::now();
                let ok = handle.apply_config(&cfg);
                let elapsed = start.elapsed().as_nanos();
                if round >= 10 {
                    times.push(elapsed);
                    errors += usize::from(!ok);
                }
            });
            if round >= 10 {
                rotations += before
                    .iter()
                    .filter(|l| facade.validate_lease(l).is_err())
                    .count();
            }
        }
        for (op, mut v) in [("update", times), ("describe", reads)] {
            if v.is_empty() {
                continue;
            }
            v.sort_unstable();
            println!(
                "SEARCH {mode} {op} n={} p50_ns={} p95_ns={} rotations={rotations} errors={errors}",
                v.len(),
                v[v.len() / 2 - 1],
                v[v.len() * 95 / 100 - 1]
            );
        }
        assert_eq!(errors, 0);
    }
}
