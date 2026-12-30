use super::*;
use std::time::Instant;

fn seed(store: &CommunityRegistry, requests: usize) {
    let mut locked = store.lock().unwrap();
    for _ in 0..requests {
        locked.state.record("demo", "begin").unwrap();
        locked.state.record("demo", "finished").unwrap();
    }
    locked.save().unwrap();
}

fn timed<T>(operation: impl FnOnce() -> T) -> (T, u128) {
    let start = Instant::now();
    let result = operation();
    (result, start.elapsed().as_micros())
}

#[test]
#[ignore = "local registry I/O measurement"]
fn measure_registry_io() {
    for requests in [0, 100, 3000] {
        for sample in 1..=5 {
            let f = Fixture::new();
            let store = &f.store;
            seed(store, requests);
            let path = store.root.join("registry.json");
            let bytes = path.metadata().unwrap().len();
            let (locked, read) = timed(|| store.lock().unwrap());
            let (_, save) = timed(|| locked.save().unwrap());
            drop(locked);
            let (route, unbound) = timed(|| store.binding_at(&f.workspace).unwrap());
            assert!(route.is_none());
            let (selection, resolve) = timed(|| store.resolve(&f.workspace).unwrap());
            assert!(selection.is_none());
            let (status, full) = timed(|| store.status().unwrap());
            assert_eq!(status.audit.len(), requests * 2);
            for (i, event) in status.audit.iter().enumerate() {
                assert_eq!(event.revision, i as u64 + 1);
                assert_eq!(event.id, "demo");
                assert_eq!(event.action, ["begin", "finished"][i % 2]);
            }
            f.register();
            let selected = f.select();
            let (route, bound) = timed(|| store.binding_at(&f.workspace).unwrap());
            assert_eq!(route.as_ref(), Some(selected.binding()));
            let (job, begin) = timed(|| store.begin(&selected).unwrap());
            let (_, finish) = timed(|| job.finish(Cleanup::Confirmed).unwrap());
            let history = store.status().unwrap().audit;
            assert_eq!(history.len(), requests * 2 + 4);
            assert_eq!(history[requests * 2 + 2].action, "begin");
            assert_eq!(history[requests * 2 + 3].action, "finished");
            println!("requests={requests} sample={sample} bytes={bytes} read_us={read} save_us={save} unbound_us={unbound} resolve_us={resolve} full_us={full} bound_us={bound} begin_us={begin} finish_us={finish}");
        }
    }
}

fn segments(store: &CommunityRegistry) -> Vec<PathBuf> {
    fs::read_dir(&store.root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("audit-")
        })
        .collect()
}

#[test]
fn legacy_audit_migrates_on_save_and_only_full_status_reads_segments() {
    let f = Fixture::new();
    let store = &f.store;
    let mut locked = store.lock().unwrap();
    for _ in 0..131 {
        locked.state.record("demo", "register").unwrap();
    }
    let events = serde_json::to_value(&locked.state.audit).unwrap();
    let path = store.root.join("registry.json");
    let legacy = serde_json::to_vec(&locked.state).unwrap();
    fs::write(&path, &legacy).unwrap();
    drop(locked);
    assert_eq!(
        serde_json::to_value(store.status().unwrap().audit).unwrap(),
        events
    );
    assert_eq!(fs::read(&path).unwrap(), legacy);
    let locked = store.lock().unwrap();
    locked.save().unwrap();
    let files = segments(store);
    assert!(!files.is_empty());
    locked.save().unwrap();
    drop(locked);
    assert_eq!(segments(store).len(), files.len());
    assert!(store.lock().unwrap().state.audit.len() < 64);
    assert_eq!(
        serde_json::to_value(store.status().unwrap().audit).unwrap(),
        events
    );
    f.register();
    let selected = f.select();
    let original = fs::read(&files[0]).unwrap();
    let changed = String::from_utf8(original)
        .unwrap()
        .replace("register", "revoke");
    fs::write(&files[0], changed).unwrap();
    assert!(store.status().is_err());
    fs::remove_file(&files[0]).unwrap();
    assert!(store.status().is_err());
    assert_eq!(
        store.binding_at(&f.workspace).unwrap().as_ref(),
        Some(selected.binding())
    );
    assert!(store.resolve(&f.workspace).unwrap().is_some());
}

#[test]
fn failed_rotation_does_not_commit_revocation_or_replay_orphans_on_job_loss() {
    let f = Fixture::new();
    f.register();
    let selected = f.select();
    seed(&f.store, 30);
    let job = f.store.begin(&selected).unwrap();
    let path = f.store.root.join("registry.json");
    let before = fs::read(&path).unwrap();
    let error = state::FAIL_REGISTRY_WRITE
        .sync_scope(path.clone(), || f.store.revoke("demo"))
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("injected registry write failure"));
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(segments(&f.store).len(), 1);
    job.check_current().unwrap();
    drop(job);
    let other = CommunityRegistry::at(f.package.with_file_name("data"));
    let status = other.status().unwrap();
    assert_eq!(status.revision, 64);
    assert!(status.cleanup_unconfirmed.contains("demo"));
    assert!(other.resolve(&f.workspace).is_err());
    other.ack_cleanup("demo", 64).unwrap();
    assert!(other.resolve(&f.workspace).unwrap().is_some());
    let status = f.store.status().unwrap();
    assert_eq!(status.audit.len(), 65);
    assert_eq!(status.audit[63].action, "cleanup-unconfirmed");
    assert_eq!(status.audit[64].action, "ack-cleanup");
    assert!(status.audit.iter().all(|event| event.action != "revoke"));
}

#[test]
fn concurrent_revocations_cross_segments_in_commit_order() {
    let f = Fixture::new();
    f.register();
    let selected = f.select();
    seed(&f.store, 30);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            let store = CommunityRegistry::at(f.package.with_file_name("data"));
            scope.spawn(move || {
                for _ in 0..17 {
                    store.revoke("demo").unwrap();
                }
            });
        }
    });
    assert!(f.store.resolve(&f.workspace).is_err());
    assert!(f.store.begin(&selected).is_err());
    assert!(f.store.lock().unwrap().state.audit.len() < 64);
    let status = f.store.status().unwrap();
    assert_eq!(status.audit.len(), 130);
    for (index, event) in status.audit.iter().enumerate() {
        assert_eq!(event.revision, index as u64 + 1);
        if index >= 62 {
            assert_eq!(event.action, "revoke");
        }
    }
}
