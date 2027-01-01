use super::application::{ApplicationChange, ApplicationCommit};
use super::*;
use aleph_protocol::workbench::application::{
    AppBundle, Asset, InputSpec, MediaType, OutputKind, SnapshotRef,
};

#[test]
fn application_versions_upgrade_legacy_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE pending_deletions(session TEXT PRIMARY KEY, deleted INTEGER NOT NULL);
         CREATE TABLE documents(session TEXT,scope TEXT,resource TEXT,document TEXT,
             PRIMARY KEY(session,scope,resource));
         INSERT INTO documents VALUES('old','owner','key','old history');",
        )
        .unwrap();
    let store = Store::open(path).unwrap();
    assert_eq!(
        store
            .db
            .query_row("SELECT document FROM documents", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "old history"
    );
    assert_eq!(count(&store), 0);
}

fn access() -> Access {
    Access {
        subject: "owner".into(),
        session: "session".into(),
        project: None,
        actions: [Action::Create, Action::Read, Action::Edit].into(),
    }
}

fn key() -> ResourceKey {
    ResourceKey {
        kind: ResourceKind::Application,
        session: access().session,
        id: "chart".into(),
    }
}

fn bundle() -> AppBundle {
    AppBundle {
        entry: "index.html".into(),
        assets: [(
            "index.html".into(),
            Asset {
                media_type: MediaType::Html,
                content: "<p>chart</p>".into(),
            },
        )]
        .into(),
        summary: "Chart".into(),
        inputs: vec![InputSpec::Boolean {
            id: "show".into(),
            default: false,
        }],
        outputs: vec![OutputKind::SaveVersion],
        sources: vec![],
    }
}

fn save(parent: u64) -> ApplicationChange {
    ApplicationChange::SaveConfig {
        parent: Revision(parent),
        config: [("show".into(), "true".into())].into(),
    }
}

fn commit(
    store: &mut Store,
    base: u64,
    request: &str,
    change: ApplicationChange,
) -> Result<ApplicationCommit> {
    store.commit_application(
        &access(),
        "live",
        &key(),
        Revision(base),
        request,
        change,
        || Ok(()),
    )
}

fn count(store: &Store) -> i64 {
    store
        .db
        .query_row("SELECT count(*) FROM application_versions", [], |r| {
            r.get(0)
        })
        .unwrap()
}

#[test]
fn application_versions_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("apps.db");
    let mut store = Store::open(&path).unwrap();
    let create = commit(&mut store, 0, "first", ApplicationChange::Publish(bundle())).unwrap();
    assert!(create.written);
    let invalid = ApplicationChange::SaveConfig {
        parent: Revision(1),
        config: [("show".into(), "not-a-boolean".into())].into(),
    };
    assert!(matches!(
        commit(&mut store, 1, "second", invalid),
        Err(WorkbenchError::Invalid)
    ));
    assert!(matches!(
        commit(&mut store, 1, "second", save(2)),
        Err(WorkbenchError::NotFound)
    ));
    let saved = commit(&mut store, 1, "second", save(1)).unwrap();
    drop(store);
    let mut store = Store::open(&path).unwrap();
    let first = store
        .app_version(&access(), "live", &key(), Revision(1), || Ok(()))
        .unwrap();
    let second = store
        .app_version(&access(), "live", &key(), Revision(2), || Ok(()))
        .unwrap();
    assert_eq!(second.parent, Some(first.revision));
    assert_ne!(first.config, second.config);
    assert_eq!(first.bundle, second.bundle);
    let mut update = bundle();
    update.summary = "Changed".into();
    commit(&mut store, 2, "update", ApplicationChange::Publish(update)).unwrap();
    assert!(matches!(
        commit(&mut store, 2, "old", save(1)),
        Err(WorkbenchError::Conflict {
            current: Revision(3)
        })
    ));
    commit(&mut store, 3, "old", save(1)).unwrap();
    let fork = store
        .app_version(&access(), "live", &key(), Revision(4), || Ok(()))
        .unwrap();
    assert_eq!(fork.parent, Some(Revision(1)));
    assert_eq!(fork.bundle, first.bundle);
    let other = ResourceKey {
        id: "other".into(),
        ..key()
    };
    assert!(matches!(
        store.commit_application(
            &access(),
            "live",
            &other,
            Revision(0),
            "first",
            ApplicationChange::Publish(bundle()),
            || Ok(())
        ),
        Err(WorkbenchError::RequestMismatch)
    ));
    let replay = commit(&mut store, 1, "second", save(1)).unwrap();
    assert!(!replay.written);
    assert_eq!(saved.receipt, replay.receipt);
    assert!(matches!(
        commit(&mut store, 1, "second", save(2)),
        Err(WorkbenchError::RequestMismatch)
    ));
    assert_eq!(count(&store), 4);
}

#[test]
fn application_commit_is_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("apps.db");
    let mut store = Store::open(&path).unwrap();
    store
        .db
        .execute_batch(
            "CREATE TRIGGER fail_application AFTER INSERT ON application_versions
         BEGIN SELECT RAISE(FAIL,'injected'); END;",
        )
        .unwrap();
    assert!(matches!(
        commit(&mut store, 0, "first", ApplicationChange::Publish(bundle())),
        Err(WorkbenchError::Database(_))
    ));
    assert_eq!(count(&store), 0);
    store
        .db
        .execute_batch("DROP TRIGGER fail_application")
        .unwrap();
    let race = |base, requests: [&str; 2]| {
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            requests
                .map(|request| {
                    let barrier = &barrier;
                    let path = &path;
                    scope.spawn(move || {
                        let writer = Store::open(path);
                        barrier.wait();
                        let mut writer = writer.unwrap();
                        commit(
                            &mut writer,
                            base,
                            request,
                            ApplicationChange::Publish(bundle()),
                        )
                    })
                })
                .map(|h| h.join().unwrap())
        })
    };
    let [a, b] = race(0, ["first", "first"]).map(Result::unwrap);
    assert_ne!(a.written, b.written);
    assert_eq!(a.receipt, b.receipt);
    let results = race(1, ["left", "right"]);
    assert_eq!(
        results
            .iter()
            .filter(|r| r.as_ref().is_ok_and(|c| c.written))
            .count(),
        1
    );
    assert!(results.iter().any(|r| matches!(
        r,
        Err(WorkbenchError::Conflict {
            current: Revision(2)
        })
    )));
    assert_eq!(count(&store), 2);
}

#[test]
fn application_versions_follow_session_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("apps.db");
    let mut store = Store::open(&path).unwrap();
    commit(&mut store, 0, "first", ApplicationChange::Publish(bundle())).unwrap();
    assert!(store.has_documents("session").unwrap());
    assert!(store.prepare_deletion("session", "live").unwrap());
    assert!(store
        .app_version(&access(), "live", &key(), Revision(1), || Ok(()))
        .is_err());
    assert!(commit(&mut store, 1, "blocked", save(1)).is_err());
    drop(store);
    let mut store = Store::open(path).unwrap();
    store
        .db
        .execute_batch(
            "CREATE TRIGGER fail_purge AFTER DELETE ON application_versions
         BEGIN SELECT RAISE(FAIL,'injected'); END;",
        )
        .unwrap();
    assert!(store.retry_deletion("session", Some("new")).is_err());
    assert!(store.needs_instance("session").unwrap());
    assert_eq!(count(&store), 1);
    store.db.execute_batch("DROP TRIGGER fail_purge").unwrap();
    store.retry_deletion("session", Some("new")).unwrap();
    assert!(!store.has_documents("session").unwrap());
    assert_eq!(count(&store), 0);
    assert!(
        store
            .commit_application(
                &access(),
                "new",
                &key(),
                Revision(0),
                "first",
                ApplicationChange::Publish(bundle()),
                || Ok(())
            )
            .unwrap()
            .written
    );
    assert!(store
        .app_version(&access(), "live", &key(), Revision(1), || Ok(()))
        .is_err());
    store.purge("session").unwrap();
    assert_eq!(count(&store), 0);
}

#[test]
fn application_versions_require_current_authority() {
    let mut store = Store::open(":memory:").unwrap();
    let mut app = bundle();
    app.outputs.clear();
    for action in [Action::Read, Action::Create] {
        let mut restricted = access();
        restricted.actions.remove(&action);
        assert!(matches!(
            store.commit_application(
                &restricted,
                "live",
                &key(),
                Revision(0),
                "first",
                ApplicationChange::Publish(app.clone()),
                || Ok(())
            ),
            Err(WorkbenchError::Denied)
        ));
    }
    let mut wrong = key();
    wrong.id = "../app".into();
    for (id, instance, request) in [
        (wrong, "live", "first"),
        (key(), " ", "first"),
        (key(), "live", "bad/id"),
    ] {
        assert!(store
            .commit_application(
                &access(),
                instance,
                &id,
                Revision(0),
                request,
                ApplicationChange::Publish(app.clone()),
                || Ok(())
            )
            .is_err());
    }
    let revoked = || Err::<(), _>(WorkbenchError::Denied);
    for expected_writes in [0, 1] {
        assert!(matches!(
            store.commit_application(
                &access(),
                "live",
                &key(),
                Revision(0),
                "first",
                ApplicationChange::Publish(app.clone()),
                revoked
            ),
            Err(WorkbenchError::Denied)
        ));
        assert_eq!(count(&store), expected_writes);
        commit(
            &mut store,
            0,
            "first",
            ApplicationChange::Publish(app.clone()),
        )
        .unwrap();
    }
    assert!(store
        .app_version(&access(), "live", &key(), Revision(1), revoked)
        .is_err());
    let mut other = access();
    other.project = Some("different".into());
    assert!(store
        .app_version(&other, "live", &key(), Revision(1), || Ok(()))
        .is_err());
    assert!(matches!(
        commit(&mut store, 1, "save", save(1)),
        Err(WorkbenchError::Denied)
    ));
    let mut restricted = access();
    restricted.actions.remove(&Action::Edit);
    assert!(matches!(
        store.commit_application(
            &restricted,
            "live",
            &key(),
            Revision(1),
            "edit",
            ApplicationChange::Publish(bundle()),
            || Ok(())
        ),
        Err(WorkbenchError::Denied)
    ));
    assert_eq!(count(&store), 1);
}

#[test]
fn application_versions_recheck_simulation_on_read_save_and_replay() {
    use aleph_protocol::workbench::trade::{Balance, Simulation};
    let mut store = Store::open(":memory:").unwrap();
    let mut app = bundle();
    let simulation = ResourceKey {
        kind: ResourceKind::Simulation,
        ..key()
    };
    app.sources.push(SnapshotRef {
        key: simulation.clone(),
        revision: Revision(1),
        fields: vec!["bars.close".into()],
    });
    let mut source = Document {
        key: simulation.clone(),
        revision: Revision(1),
        body: Body::Simulation(Simulation {
            source: "private-market-data".into(),
            bars: vec![],
            cursor: 0,
            playing: false,
            initial_cash: Default::default(),
            cash: Balance {
                total: Default::default(),
                frozen: Default::default(),
            },
            positions: Default::default(),
            orders: vec![],
            fills: vec![],
        }),
    };
    let put = |store: &Store, doc: &Document| {
        store
            .db
            .execute(
                "INSERT OR REPLACE INTO documents(session,scope,resource,document) VALUES(?,?,?,?)",
                params![
                    simulation.session,
                    access().scope(Action::Read).unwrap(),
                    serde_json::to_string(&simulation).unwrap(),
                    serde_json::to_string(doc).unwrap()
                ],
            )
            .unwrap();
    };
    let publish =
        |store: &mut Store| commit(store, 0, "publish", ApplicationChange::Publish(app.clone()));
    assert!(publish(&mut store).is_err());
    put(&store, &source);
    let mut other = access();
    other.subject = "other".into();
    assert!(matches!(
        store.commit_application(
            &other,
            "live",
            &key(),
            Revision(0),
            "publish",
            ApplicationChange::Publish(app.clone()),
            || Ok(())
        ),
        Err(WorkbenchError::NotFound)
    ));
    publish(&mut store).unwrap();
    let json: String = store
        .db
        .query_row("SELECT version FROM application_versions", [], |r| r.get(0))
        .unwrap();
    assert!(!json.contains("private-market-data"));
    let check = |store: &mut Store| {
        assert!(store
            .app_version(&access(), "live", &key(), Revision(1), || Ok(()))
            .is_err());
        assert!(publish(store).is_err());
        assert!(commit(store, 1, "save", save(1)).is_err());
        assert_eq!(count(store), 1);
    };
    store.source_access.trade = false;
    check(&mut store);
    store.source_access.trade = true;
    source.revision = Revision(2);
    put(&store, &source);
    check(&mut store);
}

#[test]
fn publish_application_is_internal_only() {
    use crate::builtin_tools::workbench::WorkbenchArgs;
    use crate::workbench::{Command, DocumentCall};

    let schema = serde_json::to_string(&schemars::schema_for!(WorkbenchArgs)).unwrap();
    let get = serde_json::json!({"action":"get", "key":ResourceKey { kind: ResourceKind::Document, ..key() }});
    let args: WorkbenchArgs = serde_json::from_value(get.clone()).unwrap();
    assert_eq!(serde_json::to_value(args).unwrap(), get);
    assert!(!schema.contains("publish_application"));
    assert!(!schema.contains("AppBundle"));
    let mut store = Store::open(":memory:").unwrap();
    for kind in [ResourceKind::Application, ResourceKind::Document] {
        let key = ResourceKey { kind, ..key() };
        let frame = serde_json::json!({"action":"publish_application", "key":key,
            "base_revision":"0", "request_id":"new", "bundle":bundle()});
        assert!(serde_json::from_value::<Command>(frame.clone()).is_err());
        assert!(serde_json::from_value::<WorkbenchArgs>(frame).is_err());
        let command = Command::PublishApplication {
            key,
            base_revision: Revision(0),
            request_id: "new".into(),
            bundle: bundle(),
        };
        assert_eq!(command.session(), access().session);
        assert!(serde_json::to_value(&command).is_err());
        let call = DocumentCall {
            store: &mut store,
            instance: Some("live"),
            current: || Ok(()),
        };
        assert!(matches!(
            call.execute(access(), command),
            Err(WorkbenchError::Denied)
        ));
    }
    assert_eq!(count(&store), 0);
    let receipts: i64 = store
        .db
        .query_row("SELECT count(*) FROM receipts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(receipts, 0);
}

#[test]
fn application_versions_isolate_projects_and_instances() {
    let mut store = Store::open(":memory:").unwrap();
    let targets = [("a", "one"), ("b", "one"), ("a", "two")].map(|(project, instance)| {
        let mut scope = access();
        scope.project = Some(project.into());
        let mut app = bundle();
        app.summary = format!("{project}-{instance}");
        let change = ApplicationChange::Publish(app.clone());
        let first = store
            .commit_application(
                &scope,
                instance,
                &key(),
                Revision(0),
                "same",
                change,
                || Ok(()),
            )
            .unwrap();
        assert!(first.written);
        (scope, instance, app)
    });
    for (scope, instance, app) in targets {
        let mut write = |base, request, change| {
            store
                .commit_application(
                    &scope,
                    instance,
                    &key(),
                    Revision(base),
                    request,
                    change,
                    || Ok(()),
                )
                .unwrap()
        };
        let replay = write(0, "same", ApplicationChange::Publish(app.clone()));
        assert!(!replay.written);
        assert_eq!(replay.receipt.revision, Revision(1));
        assert!(write(1, "config", save(1)).written);
        assert!(write(2, "update", ApplicationChange::Publish(bundle())).written);
        assert!(write(3, "fork", save(1)).written);
        for revision in [1, 2, 4] {
            let version = store
                .app_version(&scope, instance, &key(), Revision(revision), || Ok(()))
                .unwrap();
            assert_eq!(version.bundle, app);
            if revision != 1 {
                assert_eq!(version.parent, Some(Revision(1)));
                assert_eq!(version.config["show"], "true");
            }
        }
    }
}
