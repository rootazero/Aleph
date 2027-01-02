use super::application::{
    ApplicationChange, ApplicationCommit, ApplicationView,
    SummaryQuery::{Exact, Heads, Versions},
};
use super::*;
use aleph_browser_provider_ipc::RuntimeSupport;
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
    let (first, snapshots) = store
        .app_version_with_snapshots(&access(), "live", &key(), Revision(1), || Ok(()))
        .unwrap();
    assert!(snapshots.is_empty());
    let (second, snapshots) = store
        .app_version_with_snapshots(&access(), "live", &key(), Revision(2), || Ok(()))
        .unwrap();
    assert!(snapshots.is_empty());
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
    let (fork, snapshots) = store
        .app_version_with_snapshots(&access(), "live", &key(), Revision(4), || Ok(()))
        .unwrap();
    assert!(snapshots.is_empty());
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
        .app_version_with_snapshots(&access(), "live", &key(), Revision(1), || Ok(()))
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
        .app_version_with_snapshots(&access(), "live", &key(), Revision(1), || Ok(()))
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
        .app_version_with_snapshots(&access(), "live", &key(), Revision(1), revoked)
        .is_err());
    let mut other = access();
    other.project = Some("different".into());
    assert!(store
        .app_version_with_snapshots(&other, "live", &key(), Revision(1), || Ok(()))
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

fn simulation_bundle() -> (AppBundle, Document) {
    use aleph_protocol::workbench::trade::{Balance, Simulation};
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
    let source = Document {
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
    (app, source)
}

fn put_simulation(store: &Store, doc: &Document) {
    let simulation = &doc.key;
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
}

#[test]
fn application_only_runtime_read_projects_sources() {
    let mut store = Store::open(":memory:").unwrap();
    let (app, mut source) = simulation_bundle();
    // The reference is current, but the cursor cannot be projected.
    let Body::Simulation(sim) = &mut source.body else {
        unreachable!()
    };
    sim.cursor = 1;
    put_simulation(&store, &source);
    let publish = |store: &mut Store| {
        commit(store, 0, "publish", ApplicationChange::Publish(app.clone())).unwrap()
    };
    assert!(publish(&mut store).written);
    assert!(commit(&mut store, 1, "save", save(1)).unwrap().written);
    assert!(!publish(&mut store).written);
    let heads = store
        .app_summaries(&access(), "live", remote(), Heads(None), || Ok(()))
        .unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].revision, Revision(2));
    let read =
        || store.app_version_with_snapshots(&access(), "live", &key(), Revision(2), || Ok(()));
    assert!(matches!(read(), Err(WorkbenchError::Invalid)));
    let (_, valid) = simulation_bundle();
    put_simulation(&store, &valid);
    let (version, snapshots) = read().unwrap();
    assert_eq!(version.config["show"], "true");
    assert_eq!(snapshots.len(), 1);
    assert!(snapshots[0].bars.is_empty());
}

#[test]
fn application_snapshots_share_one_guarded_read() {
    use rusqlite::functions::FunctionFlags;
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("apps.db");
    let mut store = Store::open(&path).unwrap();
    let (mut app, mut first) = simulation_bundle();
    let Body::Simulation(sim) = &mut first.body else {
        unreachable!()
    };
    sim.bars.push(
        serde_json::from_value(serde_json::json!({
            "symbol":"A","timestamp":1,"open":"1","high":"3","low":"1","close":"2","volume":"4"
        }))
        .unwrap(),
    );
    sim.cursor = 1;
    let mut second = first.clone();
    second.key.id = "another".into();
    app.sources.push(SnapshotRef {
        key: second.key.clone(),
        revision: second.revision,
        fields: vec!["bars.volume".into()],
    });
    put_simulation(&store, &first);
    put_simulation(&store, &second);
    commit(
        &mut store,
        0,
        "publish",
        ApplicationChange::Publish(app.clone()),
    )
    .unwrap();
    commit(&mut store, 1, "save", save(1)).unwrap();

    // Commit a new second source from another WAL connection during the first read.
    let authority = Arc::new(());
    let guard = Arc::downgrade(&authority);
    let reads = Arc::new(Mutex::new(Vec::new()));
    let observed = reads.clone();
    let writer = Store::open(&path).unwrap();
    second.revision = Revision(2);
    store
        .db
        .create_scalar_function(
            "observe_source",
            1,
            FunctionFlags::SQLITE_UTF8,
            move |ctx| {
                assert_eq!(guard.strong_count(), 2);
                let raw: String = ctx.get(0)?;
                let doc: Document = serde_json::from_str(&raw).unwrap();
                let mut seen = observed.lock().unwrap();
                seen.push(doc.key.id);
                if seen.len() == 1 {
                    put_simulation(&writer, &second);
                }
                Ok(raw)
            },
        )
        .unwrap();
    store
        .db
        .execute_batch(
            "CREATE TEMP VIEW documents AS SELECT session,scope,resource,
             observe_source(document) AS document FROM main.documents",
        )
        .unwrap();
    let read = |revision| {
        store.app_version_with_snapshots(&access(), "live", &key(), Revision(revision), || {
            Ok(authority.clone())
        })
    };
    assert!(matches!(
        store.app_version_with_snapshots(&access(), "live", &key(), Revision(2), || Err::<(), _>(
            WorkbenchError::Denied
        )),
        Err(WorkbenchError::Denied)
    ));
    assert!(matches!(read(3), Err(WorkbenchError::NotFound)));
    assert!(reads.lock().unwrap().is_empty());
    let (version, snapshots) = read(1).unwrap();
    assert_eq!(Arc::strong_count(&authority), 1);
    assert_eq!(version.revision, Revision(1));
    assert_eq!(version.bundle, app);
    assert_eq!(*reads.lock().unwrap(), ["chart", "another"]);
    assert_eq!(
        serde_json::to_value(snapshots).unwrap(),
        serde_json::json!([
            {"key":app.sources[0].key,"revision":"1","bars":[{"close":"2"}]},
            {"key":app.sources[1].key,"revision":"1","bars":[{"volume":"4"}]}
        ])
    );
    for revision in [1, 2] {
        assert!(matches!(read(revision), Err(WorkbenchError::Invalid)));
    }
}

#[test]
fn application_versions_recheck_simulation_on_read_save_and_replay() {
    let mut store = Store::open(":memory:").unwrap();
    let (app, mut source) = simulation_bundle();
    let publish =
        |store: &mut Store| commit(store, 0, "publish", ApplicationChange::Publish(app.clone()));
    assert!(publish(&mut store).is_err());
    put_simulation(&store, &source);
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
            .app_version_with_snapshots(&access(), "live", &key(), Revision(1), || Ok(()))
            .is_err());
        assert!(publish(store).is_err());
        assert!(commit(store, 1, "save", save(1)).is_err());
        assert_eq!(count(store), 1);
    };
    store.source_access.trade = false;
    check(&mut store);
    store.source_access.trade = true;
    source.revision = Revision(2);
    put_simulation(&store, &source);
    check(&mut store);
}

#[test]
fn publish_application_requires_agent_authority() {
    use crate::builtin_tools::workbench::WorkbenchArgs;
    use crate::workbench::{Command, DocumentCall};

    let schema = serde_json::to_string(&schemars::schema_for!(WorkbenchArgs)).unwrap();
    let get = serde_json::json!({"action":"get", "key":ResourceKey { kind: ResourceKind::Document, ..key() }});
    let args: WorkbenchArgs = serde_json::from_value(get.clone()).unwrap();
    assert_eq!(serde_json::to_value(args).unwrap(), get);
    assert!(schema.contains("publish_application"));
    assert!(schema.contains("AppBundle"));
    let mut store = Store::open(":memory:").unwrap();
    for kind in [ResourceKind::Application, ResourceKind::Document] {
        let key = ResourceKey { kind, ..key() };
        let frame = serde_json::json!({"action":"publish_application", "key":key,
            "base_revision":"0", "request_id":"new", "bundle":bundle()});
        let valid = kind == ResourceKind::Application;
        assert_eq!(
            serde_json::from_value::<Command>(frame.clone()).is_ok(),
            valid
        );
        assert_eq!(
            serde_json::from_value::<WorkbenchArgs>(frame.clone()).is_ok(),
            valid
        );
        let command = Command::PublishApplication {
            key,
            base_revision: Revision(0),
            request_id: "new".into(),
            bundle: bundle(),
        };
        assert_eq!(command.session(), access().session);
        assert_eq!(serde_json::to_value(&command).unwrap(), frame);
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
            let (version, snapshots) = store
                .app_version_with_snapshots(&scope, instance, &key(), Revision(revision), || Ok(()))
                .unwrap();
            assert!(snapshots.is_empty());
            assert_eq!(version.bundle, app);
            if revision != 1 {
                assert_eq!(version.parent, Some(Revision(1)));
                assert_eq!(version.config["show"], "true");
            }
        }
    }
}

fn remote() -> ApplicationView {
    ApplicationView {
        negotiated: true,
        local: false,
        support: RuntimeSupport {
            isolated: true,
            offline: true,
            bounded: true,
            terminable: true,
        },
    }
}

#[test]
fn application_summary_visibility_and_current_authority() {
    let mut store = Store::open(":memory:").unwrap();
    commit(&mut store, 0, "first", ApplicationChange::Publish(bundle())).unwrap();
    let mut reader = access();
    reader.actions = [Action::Read].into();
    let changes = store.db.total_changes();
    let app = key();
    struct Guard<'a>(&'a Connection);
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            assert!(self.0.is_autocommit());
        }
    }
    let mut calls = 0;
    let page = store
        .app_summaries(&reader, "live", remote(), Exact(&app, Revision(1)), || {
            calls += 1;
            Ok(Guard(&store.db))
        })
        .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(
        serde_json::to_value(page).unwrap(),
        serde_json::json!([{"key":app,"revision":"1","summary":"Chart","runnable":false,"reason":"remote_read_only"}])
    );
    let heads = |a: &Access, instance: &str, view| {
        store
            .app_summaries(a, instance, view, Heads(None), || Ok(()))
            .unwrap()
    };
    assert!(
        heads(
            &reader,
            "live",
            ApplicationView {
                local: true,
                ..remote()
            }
        )[0]
        .runnable
    );
    assert!(heads(&reader, "new", remote()).is_empty());
    assert!(heads(
        &reader,
        "live",
        ApplicationView {
            negotiated: false,
            ..remote()
        }
    )
    .is_empty());
    for other in [
        Access {
            project: Some("other".into()),
            ..access()
        },
        Access {
            subject: "other".into(),
            ..access()
        },
        Access {
            session: "other".into(),
            ..access()
        },
        Access {
            actions: Default::default(),
            ..access()
        },
    ] {
        assert!(heads(&other, "live", remote()).is_empty());
        assert!(store
            .app_summaries(&other, "live", remote(), Versions(&app, None), || Ok(()))
            .unwrap()
            .is_empty());
    }
    assert!(matches!(
        store.app_summaries(&reader, "live", remote(), Heads(None), || Err::<(), _>(
            WorkbenchError::Denied
        )),
        Err(WorkbenchError::Denied)
    ));
    assert_eq!(store.db.total_changes(), changes);
    store.prepare_deletion("session", "live").unwrap();
    assert!(store
        .app_summaries(&reader, "live", remote(), Heads(None), || Ok(()))
        .unwrap()
        .is_empty());
    store.retry_deletion("session", Some("new")).unwrap();
    let mut fresh = bundle();
    fresh.summary = "New".into();
    store
        .commit_application(
            &access(),
            "new",
            &app,
            Revision(0),
            "first",
            ApplicationChange::Publish(fresh),
            || Ok(()),
        )
        .unwrap();
    for (instance, expected) in [("live", None), ("new", Some("New"))] {
        let page = store
            .app_summaries(
                &reader,
                instance,
                remote(),
                Exact(&app, Revision(1)),
                || Ok(()),
            )
            .unwrap();
        assert_eq!(page.first().map(|s| s.summary.as_str()), expected);
    }
}

#[test]
fn application_summary_pages_and_corrupt_rows() {
    let mut store = Store::open(":memory:").unwrap();
    for i in 0..17 {
        let id = format!("item{i:02}");
        store
            .commit_application(
                &access(),
                "live",
                &ResourceKey {
                    id: id.clone(),
                    ..key()
                },
                Revision(0),
                &id,
                ApplicationChange::Publish(bundle()),
                || Ok(()),
            )
            .unwrap();
        let mut app = bundle();
        app.summary = format!("version{i}");
        commit(
            &mut store,
            i,
            &format!("publish{i}"),
            ApplicationChange::Publish(app),
        )
        .unwrap();
    }
    let app = key();
    let read = |q| store.app_summaries(&access(), "live", remote(), q, || Ok(()));
    assert!(matches!(
        read(Heads(Some(""))),
        Err(WorkbenchError::Invalid)
    ));
    assert!(matches!(
        read(Versions(&app, Some(Revision(0)))),
        Err(WorkbenchError::Invalid)
    ));
    assert!(matches!(
        read(Exact(&app, Revision(u64::MAX))),
        Err(WorkbenchError::Overflow)
    ));
    let first = read(Heads(None)).unwrap();
    assert_eq!(first.len(), 16);
    assert_eq!(first[0].revision, Revision(17));
    assert_eq!(first[15].key.id, "item14");
    let tail = read(Heads(Some("item14"))).unwrap();
    assert_eq!(
        tail.iter().map(|s| s.key.id.as_str()).collect::<Vec<_>>(),
        ["item15", "item16"]
    );
    assert!(read(Heads(Some("item16"))).unwrap().is_empty());
    let versions = read(Versions(&app, None)).unwrap();
    assert_eq!(versions.len(), 16);
    assert_eq!(versions[15].revision, Revision(2));
    let last = read(Versions(&app, Some(Revision(2)))).unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].summary, "version0");
    assert_eq!(read(Exact(&app, Revision(1))).unwrap(), last);
    assert!(read(Versions(&app, Some(Revision(1)))).unwrap().is_empty());
    assert!(read(Exact(&app, Revision(18))).unwrap().is_empty());
    store
        .db
        .execute_batch("UPDATE application_versions SET version='bad' WHERE revision=17")
        .unwrap();
    assert!(matches!(
        read(Heads(None)),
        Err(WorkbenchError::Encoding(_))
    ));
    store.db.execute_batch("UPDATE application_versions SET version=(SELECT version FROM application_versions WHERE revision=16) WHERE revision=17").unwrap();
    assert!(matches!(
        read(Versions(&app, None)),
        Err(WorkbenchError::Invalid)
    ));
    store
        .db
        .execute_batch("DROP TABLE application_versions")
        .unwrap();
    assert!(matches!(
        read(Heads(None)),
        Err(WorkbenchError::Database(_))
    ));
}

#[test]
fn application_summary_rechecks_sources_before_paging() {
    let mut store = Store::open(":memory:").unwrap();
    let (linked, mut source) = simulation_bundle();
    put_simulation(&store, &source);
    for i in 0..17 {
        let id = format!("tail{i:02}");
        store
            .commit_application(
                &access(),
                "live",
                &ResourceKey {
                    id: id.clone(),
                    ..key()
                },
                Revision(0),
                &id,
                ApplicationChange::Publish(bundle()),
                || Ok(()),
            )
            .unwrap();
        commit(
            &mut store,
            i,
            &format!("publish{i}"),
            ApplicationChange::Publish(bundle()),
        )
        .unwrap();
    }
    commit(&mut store, 17, "linked", ApplicationChange::Publish(linked)).unwrap();
    let app = key();
    let heads =
        |store: &Store| store.app_summaries(&access(), "live", remote(), Heads(None), || Ok(()));
    assert_eq!(heads(&store).unwrap()[0].revision, Revision(18));
    let hidden = |store: &Store| {
        let page = heads(store).unwrap();
        assert_eq!(page.len(), 16);
        assert_eq!(page[0].key.id, "tail00");
        assert_eq!(page[15].key.id, "tail15");
        let history = store
            .app_summaries(&access(), "live", remote(), Versions(&app, None), || Ok(()))
            .unwrap();
        assert_eq!(history.len(), 16);
        assert_eq!(history[0].revision, Revision(17));
        assert_eq!(history[15].revision, Revision(2));
        assert!(store
            .app_summaries(
                &access(),
                "live",
                remote(),
                Exact(&app, Revision(18)),
                || Ok(())
            )
            .unwrap()
            .is_empty());
    };
    store.source_access.trade = false;
    hidden(&store);
    store.source_access.trade = true;
    source.revision = Revision(2);
    put_simulation(&store, &source);
    hidden(&store);
    store
        .db
        .execute_batch("UPDATE documents SET document='broken'")
        .unwrap();
    assert!(matches!(heads(&store), Err(WorkbenchError::Encoding(_))));
    store.db.execute_batch("DELETE FROM documents").unwrap();
    hidden(&store);
}

#[test]
fn application_summary_first_page_rejects_empty_app_id() {
    let mut store = Store::open(":memory:").unwrap();
    commit(&mut store, 0, "first", ApplicationChange::Publish(bundle())).unwrap();
    store
        .db
        .execute("UPDATE application_versions SET app_id=''", [])
        .unwrap();
    let result = store.app_summaries(&access(), "live", remote(), Heads(None), || Ok(()));
    assert!(matches!(result, Err(WorkbenchError::Invalid)), "{result:?}");
}

#[test]
fn application_summary_first_page_rejects_text_revision() {
    let mut store = Store::open(":memory:").unwrap();
    commit(&mut store, 0, "first", ApplicationChange::Publish(bundle())).unwrap();
    store
        .db
        .execute("UPDATE application_versions SET revision='broken'", [])
        .unwrap();
    let result = store.app_summaries(&access(), "live", remote(), Versions(&key(), None), || {
        Ok(())
    });
    assert!(
        matches!(
            result,
            Err(WorkbenchError::Database(
                rusqlite::Error::InvalidColumnType(..)
            ))
        ),
        "{result:?}"
    );
}

#[test]
fn application_summary_skips_hidden_payloads_until_visible_tail() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let mut store = Store::open(":memory:").unwrap();
    let (mut linked, mut simulation) = simulation_bundle();
    linked.assets.get_mut("index.html").unwrap().content = "x".repeat(32768);
    put_simulation(&store, &simulation);
    let tail = ResourceKey {
        id: "zz-last".into(),
        ..key()
    };
    store
        .commit_application(
            &access(),
            "live",
            &tail,
            Revision(0),
            "end",
            ApplicationChange::Publish(bundle()),
            || Ok(()),
        )
        .unwrap();
    commit(&mut store, 0, "first", ApplicationChange::Publish(bundle())).unwrap();
    for i in 0..20 {
        let id = format!("hidden{i}");
        store
            .commit_application(
                &access(),
                "live",
                &ResourceKey {
                    id: id.clone(),
                    ..key()
                },
                Revision(0),
                &id,
                ApplicationChange::Publish(linked.clone()),
                || Ok(()),
            )
            .unwrap();
        commit(
            &mut store,
            i + 1,
            &format!("publish{i}"),
            ApplicationChange::Publish(linked.clone()),
        )
        .unwrap();
    }
    // Each load_validated prepares one uncached SELECT of the payload column.
    let loads = Arc::new(AtomicUsize::new(0));
    let counter = loads.clone();
    let documents = Arc::new(AtomicUsize::new(0));
    let reads = documents.clone();
    store
        .db
        .authorizer(Some(move |ctx: AuthContext<'_>| {
            if let AuthAction::Read {
                table_name: "application_versions",
                column_name: "version",
            } = ctx.action
            {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            if let AuthAction::Read {
                table_name: "documents",
                column_name: "document",
            } = ctx.action
            {
                reads.fetch_add(1, Ordering::Relaxed);
            }
            Authorization::Allow
        }))
        .expect("install application payload read counter");
    for query in [Heads(None), Versions(&key(), None)] {
        documents.store(0, Ordering::Relaxed);
        let page = store
            .app_summaries(&access(), "live", remote(), query, || Ok(()))
            .unwrap();
        assert_eq!(page.len(), 16);
        assert_eq!(documents.load(Ordering::Relaxed), 16);
    }
    let hidden = |store: &Store| {
        let app = key();
        for (query, expected) in [(Heads(None), &tail), (Versions(&app, None), &app)] {
            loads.store(0, Ordering::Relaxed);
            let page = store
                .app_summaries(&access(), "live", remote(), query, || Ok(()))
                .unwrap();
            assert_eq!(page.len(), 1);
            assert_eq!(&page[0].key, expected);
            assert_eq!(page[0].revision, Revision(1));
            assert_eq!(loads.load(Ordering::Relaxed), 1);
        }
    };
    store.source_access.trade = false;
    hidden(&store);
    store.source_access.trade = true;
    simulation.revision = Revision(2);
    put_simulation(&store, &simulation);
    hidden(&store);
    store.db.execute_batch("DELETE FROM documents").unwrap();
    hidden(&store);
    store.db.execute_batch("UPDATE application_versions SET version=json_set(version,'$.parent','999') WHERE revision=21").unwrap();
    for query in [Heads(None), Versions(&key(), None)] {
        assert!(matches!(
            store.app_summaries(&access(), "live", remote(), query, || Ok(())),
            Err(WorkbenchError::Invalid)
        ));
    }
}

#[test]
fn application_source_hints_preserve_legacy_rows_and_writers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("apps.db");
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "CREATE TABLE application_versions(
        session TEXT NOT NULL, scope TEXT NOT NULL, instance TEXT NOT NULL,
        app_id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision > 0),
        version TEXT NOT NULL, request TEXT NOT NULL, fingerprint BLOB NOT NULL,
        PRIMARY KEY(session,scope,instance,app_id,revision),
        UNIQUE(session,scope,instance,request));",
    )
    .unwrap();
    let app = key();
    let (linked, simulation) = simulation_bundle();
    let raw = serde_json::to_string(&aleph_protocol::workbench::application::AppVersion {
        key: app.clone(),
        revision: Revision(1),
        parent: None,
        bundle: linked,
        config: Default::default(),
    })
    .unwrap();
    let insert = |instance: &str| {
        old.execute(
        "INSERT INTO application_versions(session,scope,instance,app_id,revision,version,request,fingerprint)
         VALUES(?,?,?,?,1,?,'first',X'00')",
        params![app.session,access().scope(Action::Read).unwrap(),instance,app.id,raw],
    ).unwrap()
    };
    insert("live");
    let mut store = Store::open(&path).unwrap();
    insert("other");
    assert_eq!(
        old.query_row(
            "SELECT count(*) FROM application_versions WHERE version=? AND source_hint_v1 IS NULL",
            [&raw],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    old.execute(
        "DELETE FROM application_versions WHERE instance='other'",
        [],
    )
    .unwrap();
    put_simulation(&store, &simulation);
    commit(&mut store, 1, "saved", save(1)).unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    let heads = || store.app_summaries(&access(), "live", remote(), Heads(None), || Ok(()));
    assert_eq!(heads().unwrap()[0].revision, Revision(2));
    let hint: Vec<u8> = old
        .query_row(
            "SELECT source_hint_v1 FROM application_versions WHERE revision=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    old.execute("DELETE FROM documents", []).unwrap();
    assert!(heads().unwrap().is_empty());
    // Simulate a damaged hint supplied by a writer that bypassed UPDATE invalidation.
    let mut damaged = hint;
    *damaged.last_mut().unwrap() ^= 1;
    old.execute(
        "UPDATE application_versions SET version='bad' WHERE revision=2",
        [],
    )
    .unwrap();
    old.execute(
        "UPDATE application_versions SET source_hint_v1=? WHERE revision=2",
        [damaged],
    )
    .unwrap();
    assert!(matches!(heads(), Err(WorkbenchError::Encoding(_))));
}

#[test]
fn application_source_hint_migration_serializes_first_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    let store = Store::open(&path).unwrap();
    store
        .db
        .execute_batch(
            "DROP TRIGGER IF EXISTS clear_inserted_application_hint;
        DROP TRIGGER IF EXISTS invalidate_application_source_hint_v1;
        ALTER TABLE application_versions DROP COLUMN source_hint_v1;
        BEGIN IMMEDIATE;",
        )
        .unwrap();
    let start = std::sync::Barrier::new(3);
    std::thread::scope(|scope| {
        let opens = [0, 1].map(|_| {
            scope.spawn(|| {
                start.wait();
                Store::open(&path).unwrap();
            })
        });
        start.wait();
        std::thread::sleep(std::time::Duration::from_millis(100));
        store.db.execute_batch("COMMIT").unwrap();
        for open in opens {
            open.join().unwrap();
        }
    });
    for query in [
        "SELECT count(*) FROM pragma_table_info('application_versions') WHERE name='source_hint_v1'",
        "SELECT count(*) FROM sqlite_schema WHERE name='invalidate_application_source_hint_v1'",
        "SELECT count(*) FROM sqlite_schema WHERE name='clear_inserted_application_hint'",
    ] {
        let count: i64 = store.db.query_row(query, [], |row| row.get(0)).unwrap();
        assert_eq!(count, 1, "{query}");
    }
    // Normal opens must be possible while a different connection holds the writer lock.
    store.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    Store::open(&path).unwrap();
    store.db.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn application_source_hint_replacement_cannot_hide_invalid_version() {
    let mut store = Store::open(":memory:").unwrap();
    let (linked, simulation) = simulation_bundle();
    put_simulation(&store, &simulation);
    commit(&mut store, 0, "first", ApplicationChange::Publish(linked)).unwrap();
    store
        .db
        .execute_batch(
            "DELETE FROM documents;
         INSERT OR REPLACE INTO application_versions
         SELECT session,scope,instance,app_id,revision,'bad',request,fingerprint,source_hint_v1
         FROM application_versions;",
        )
        .unwrap();
    for query in [Heads(None), Versions(&key(), None)] {
        assert!(matches!(
            store.app_summaries(&access(), "live", remote(), query, || Ok(())),
            Err(WorkbenchError::Encoding(_))
        ));
    }
}

#[test]
fn application_source_hint_upgrade_ignores_legacy_replacement_and_replaces_trigger() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy-hints.db");
    let mut store = Store::open(&path).unwrap();
    let (linked, simulation) = simulation_bundle();
    put_simulation(&store, &simulation);
    commit(
        &mut store,
        0,
        "first",
        ApplicationChange::Publish(linked.clone()),
    )
    .unwrap();
    let mut hint = serde_json::to_vec(&linked.sources).unwrap();
    let identity = serde_json::to_vec(&(
        key(),
        Revision(1),
        access().scope(Action::Read).unwrap(),
        "live",
    ))
    .unwrap();
    let checksum = Sha256::new()
        .chain_update(identity)
        .chain_update(&hint)
        .finalize();
    hint.extend_from_slice(&checksum);
    store
        .db
        .execute_batch(
            "DROP TRIGGER clear_inserted_application_hint;
        DROP TRIGGER invalidate_application_source_hint_v1;
        CREATE TRIGGER invalidate_application_source_hint_v1 AFTER UPDATE ON application_versions
        WHEN NEW.source_hint_v1 IS NOT NULL BEGIN
            UPDATE application_versions SET source_hint_v1=NULL WHERE rowid=NEW.rowid;
        END; DELETE FROM documents;",
        )
        .unwrap();
    store
        .db
        .execute(
            "INSERT OR REPLACE INTO application_versions
         SELECT session,scope,instance,app_id,revision,'bad',request,fingerprint,?
         FROM application_versions",
            [hint],
        )
        .unwrap();
    drop(store);
    let mut store = Store::open(&path).unwrap();
    assert!(matches!(
        store.app_summaries(&access(), "live", remote(), Heads(None), || Ok(())),
        Err(WorkbenchError::Encoding(_))
    ));
    put_simulation(&store, &simulation);
    commit(&mut store, 1, "second", ApplicationChange::Publish(linked)).unwrap();
    assert!(store
        .db
        .query_row(
            "SELECT source_hint_v1 IS NOT NULL FROM application_versions WHERE revision=2",
            [],
            |row| row.get::<_, bool>(0)
        )
        .unwrap());
}

#[test]
fn application_summary_rechecks_sources_when_hint_differs() {
    let mut store = Store::open(":memory:").unwrap();
    let (linked, simulation) = simulation_bundle();
    put_simulation(&store, &simulation);
    commit(&mut store, 0, "first", ApplicationChange::Publish(linked)).unwrap();
    let hint: Vec<u8> = store
        .db
        .query_row(
            "SELECT source_hint_v1 FROM application_versions",
            [],
            |row| row.get(0),
        )
        .unwrap();
    store.db.execute_batch(
        "UPDATE application_versions SET version=json_set(version,'$.bundle.sources[0].revision','2')",
    ).unwrap();
    store
        .db
        .execute("UPDATE application_versions SET source_hint_v1=?", [hint])
        .unwrap();
    for query in [
        Heads(None),
        Versions(&key(), None),
        Exact(&key(), Revision(1)),
    ] {
        assert!(store
            .app_summaries(&access(), "live", remote(), query, || Ok(()))
            .unwrap()
            .is_empty());
    }
}
