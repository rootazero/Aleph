use super::*;
use aleph_protocol::workbench::*;
use std::sync::{Arc, Barrier};
use tempfile::TempDir;

pub(super) fn access() -> Access {
    Access {
        subject: "owner".into(),
        session: "session".into(),
        project: Some("project".into()),
        actions: [Action::Copy, Action::Read, Action::Create, Action::Edit].into(),
    }
}

fn key() -> ResourceKey {
    ResourceKey {
        session: "session".into(),
        kind: ResourceKind::Sheet,
        id: "sheet".into(),
    }
}

pub(super) fn document() -> Document {
    Document {
        key: key(),
        revision: Revision(0),
        body: Body::Sheet(Grid {
            rows: vec!["r".into()],
            columns: vec!["c".into()],
            cells: Default::default(),
            sources: Default::default(),
            styles: Default::default(),
        }),
    }
}

pub(super) fn edit(id: &str, base: u64, text: &str) -> Edit {
    Edit {
        key: key(),
        request_id: id.into(),
        base_revision: Revision(base),
        ops: vec![Op::SetCell {
            row_id: "r".into(),
            column_id: "c".into(),
            text: text.into(),
        }],
    }
}

pub(super) fn setup() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
    assert_eq!(
        store.create(&access(), document(), "new").unwrap().revision,
        Revision(1)
    );
    (dir, store)
}

#[test]
fn application_keys_stay_out_of_ordinary_documents() {
    let (_dir, mut store) = setup();
    let app = ResourceKey {
        kind: ResourceKind::Application,
        ..key()
    };
    let mut doc = document();
    doc.key = app.clone();
    assert!(store.create(&access(), doc, "app").is_err());
    store.db.execute(
        "INSERT INTO documents(session,scope,resource,document) SELECT session,scope,?,document FROM documents",
        [serde_json::to_string(&app).unwrap()],
    ).unwrap();
    assert_eq!(store.list(&access()).unwrap(), vec![key()]);
    assert!(store.get(&access(), &app).is_err());
    assert!(store.receipt(&access(), &app, "new").is_err());
}

#[test]
fn same_base_one_commit() {
    let (dir, store) = setup();
    let barrier = Arc::new(Barrier::new(2));
    let threads = ["a", "b"].map(|id| {
        let barrier = barrier.clone();
        let mut db = Store::open(dir.path().join("workbench.db")).unwrap();
        std::thread::spawn(move || {
            barrier.wait();
            (id, db.apply(&access(), edit(id, 1, id)))
        })
    });
    let mut successes = 0;
    for thread in threads {
        let (id, result) = thread.join().unwrap();
        let receipt = store.receipt(&access(), &key(), id).unwrap();
        match result {
            Ok(r) => {
                successes += 1;
                assert_eq!(Some(r), receipt)
            }
            Err(WorkbenchError::Conflict {
                current: Revision(2),
            }) => assert!(receipt.is_none()),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(successes, 1);
}

#[test]
fn lost_reply_returns_original() {
    let (dir, mut store) = setup();
    let a = access();
    let original = store.apply(&a, edit("first", 1, "a")).unwrap();
    store.apply(&a, edit("second", 2, "b")).unwrap();
    drop(store);
    let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
    let retry = store.apply(&a, edit("first", 1, "a")).unwrap();
    assert_eq!(retry, original);
    assert!(matches!(
        store.apply_commit(&a, edit("first", 1, "a")),
        Ok(Commit::Replay(_))
    ));
    assert!(matches!(
        store.create_commit(&a, document(), "new"),
        Ok(Commit::Replay(_))
    ));
    for changed in [
        edit("first", 1, "other"),
        edit("first", 2, "a"),
        edit("new", 3, "a"),
    ] {
        assert!(matches!(
            store.apply(&a, changed),
            Err(WorkbenchError::RequestMismatch)
        ));
    }
    assert!(matches!(
        store.apply(&a, edit("stale", 1, "x")),
        Err(WorkbenchError::Conflict {
            current: Revision(3)
        })
    ));
    assert_eq!(store.get(&a, &key()).unwrap().revision, Revision(3));
}

#[test]
fn large_revision_exact() {
    let wire = serde_json::to_value(Revision(9007199254740993)).unwrap();
    assert_eq!(wire, "9007199254740993");
    for invalid in ["1", "\"01\"", "\"+1\"", "\"18446744073709551616\""] {
        assert!(serde_json::from_str::<Revision>(invalid).is_err());
    }
}

#[test]
fn batch_is_atomic() {
    let (_dir, mut store) = setup();
    let a = access();
    let before = store.get(&a, &key()).unwrap();
    let mut batch = edit("batch", 1, "a");
    batch.ops.push(Op::SetCell {
        row_id: "missing".into(),
        column_id: "c".into(),
        text: "b".into(),
    });
    assert!(store.apply(&a, batch.clone()).is_err());
    batch.ops.clear();
    assert!(store.apply(&a, batch).is_err());
    let after_invalid_batch = store.get(&a, &key()).unwrap();
    assert_eq!(after_invalid_batch, before);
    assert!(store.receipt(&a, &key(), "batch").unwrap().is_none());
}

#[test]
fn scope_and_current_permissions() {
    let (_dir, mut store) = setup();
    let a = access();
    store.apply(&a, edit("req", 1, "secret")).unwrap();
    let reader = Access {
        actions: [Action::Read].into(),
        ..access()
    };
    assert!(matches!(
        store.apply(&reader, edit("req", 1, "secret")),
        Err(WorkbenchError::Denied)
    ));
    assert!(store.receipt(&reader, &key(), "req").is_err());
    let revoked = Access {
        actions: Default::default(),
        ..access()
    };
    assert!(store.get(&revoked, &key()).is_err());
    assert!(store.list(&revoked).is_err());
    assert!(store.create(&revoked, document(), "new").is_err());
    let other_session = Access {
        session: "other".into(),
        ..access()
    };
    assert!(store.get(&other_session, &key()).is_err());
    assert!(store.receipt(&other_session, &key(), "req").is_err());
    let mut other_doc = document();
    other_doc.key.session = "other".into();
    store
        .create(&other_session, other_doc.clone(), "new")
        .unwrap();
    for other in [
        Access {
            subject: "other".into(),
            ..access()
        },
        Access {
            project: Some("other".into()),
            ..access()
        },
        Access {
            project: None,
            ..access()
        },
    ] {
        assert!(store.list(&other).unwrap().is_empty());
        assert!(store.get(&other, &key()).is_err());
        assert!(store.receipt(&other, &key(), "req").unwrap().is_none());
        store.create(&other, document(), "new").unwrap();
        store.apply(&other, edit("req", 1, "other")).unwrap();
        assert_ne!(
            store.get(&a, &key()).unwrap(),
            store.get(&other, &key()).unwrap()
        );
    }
    assert_eq!(store.list(&a).unwrap(), vec![key()]);
    store.purge("session").unwrap();
    assert!(store.list(&a).unwrap().is_empty());
    assert!(store.receipt(&a, &key(), "req").unwrap().is_none());
    assert_eq!(store.list(&other_session).unwrap(), vec![other_doc.key]);
}

#[test]
fn disk_full_at_receipt_rolls_back_document() {
    let (dir, mut store) = setup();
    let a = access();
    let before = store.get(&a, &key()).unwrap();
    store
        .db
        .execute_batch(
            "CREATE TABLE padding(data BLOB);
         CREATE TRIGGER fill_disk BEFORE INSERT ON receipts BEGIN
             INSERT INTO padding VALUES (zeroblob(1048576));
         END;",
        )
        .unwrap();
    // Freeze growth only after the schema and fault injection trigger exist.
    let pages: u64 = store
        .db
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    store
        .db
        .execute_batch(&format!("PRAGMA max_page_count={pages};"))
        .unwrap();
    let result = store.apply(&a, edit("req", 1, "changed"));
    assert!(matches!(result, Err(WorkbenchError::Database(e))
        if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull)));
    drop(store);
    let store = Store::open(dir.path().join("workbench.db")).unwrap();
    assert_eq!(store.get(&a, &key()).unwrap(), before);
    assert!(store.receipt(&a, &key(), "req").unwrap().is_none());
}

#[test]
fn revision_upper_bound() {
    let (dir, mut store) = setup();
    let a = access();
    let mut doc = document();
    doc.revision = Revision(u64::MAX - 1);
    store
        .db
        .execute(
            "UPDATE documents SET document=?",
            [serde_json::to_string(&doc).unwrap()],
        )
        .unwrap();
    let last = store
        .apply(&a, edit("last", u64::MAX - 1, "final"))
        .unwrap();
    assert_eq!(last.revision, Revision(u64::MAX));
    drop(store);
    let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
    assert_eq!(store.receipt(&a, &key(), "last").unwrap(), Some(last));
    assert!(matches!(
        store.apply(&a, edit("overflow", u64::MAX, "no")),
        Err(WorkbenchError::Overflow)
    ));
    assert_eq!(store.get(&a, &key()).unwrap().revision, Revision(u64::MAX));
    assert!(store.receipt(&a, &key(), "overflow").unwrap().is_none());
}

#[test]
fn sheet_constraints() {
    let (_dir, mut store) = setup();
    let a = access();
    let mut doc = document();
    doc.key.id = "second".into();
    doc.revision = Revision(1);
    assert!(store.create(&a, doc.clone(), "new").is_err());
    doc.revision = Revision(0);
    doc.key.kind = ResourceKind::Canvas;
    assert!(store.create(&a, doc.clone(), "new").is_err());
    doc.key.kind = ResourceKind::Sheet;
    let Body::Sheet(grid) = &mut doc.body else {
        panic!()
    };
    grid.rows.push("r".into());
    assert!(store.create(&a, doc, "new").is_err());
    assert!(store
        .apply(&a, edit("big", 1, &"x".repeat(8 * 1024 * 1024)))
        .is_err());
    assert!(store.receipt(&a, &key(), "big").unwrap().is_none());
    store.apply(&a, edit("set", 1, "value")).unwrap();
    let Body::Sheet(grid) = store.get(&a, &key()).unwrap().body else {
        panic!()
    };
    assert_eq!(grid.cells["r"]["c"], "value");
    store.apply(&a, edit("clear", 2, "")).unwrap();
    let Body::Sheet(grid) = store.get(&a, &key()).unwrap().body else {
        panic!()
    };
    assert!(grid.cells.is_empty());
}

#[test]
fn receipt_requires_original_action_without_disclosing_other_requests() {
    let (_dir, mut store) = setup();
    let a = access();
    store.apply(&a, edit("change", 1, "value")).unwrap();
    for (action, allowed, hidden) in [
        (Action::Edit, "change", "new"),
        (Action::Create, "new", "change"),
    ] {
        let limited = Access {
            actions: [Action::Read, action].into(),
            ..access()
        };
        assert!(store.receipt(&limited, &key(), allowed).unwrap().is_some());
        assert_eq!(store.receipt(&limited, &key(), hidden).unwrap(), None);
    }
}

#[test]
fn request_ids_are_scoped_to_full_key() {
    let (_dir, mut store) = setup();
    let a = access();
    let mut second = document();
    second.key.id = "second".into();
    assert!(matches!(
        store.create_commit(&a, second.clone(), "new"),
        Ok(Commit::Written(_))
    ));
    let mut op = edit("shared", 1, "second");
    op.key = second.key.clone();
    assert!(matches!(store.apply_commit(&a, op), Ok(Commit::Written(_))));
    assert!(store.receipt(&a, &key(), "shared").unwrap().is_none());
    store.apply(&a, edit("shared", 1, "first")).unwrap();
    assert_ne!(
        store.get(&a, &key()).unwrap().body,
        store.get(&a, &second.key).unwrap().body
    );
    let mut changed = document();
    let Body::Sheet(grid) = &mut changed.body else {
        panic!()
    };
    grid.columns.push("other".into());
    assert!(matches!(
        store.create(&a, changed, "new"),
        Err(WorkbenchError::RequestMismatch)
    ));
}

#[tokio::test]
async fn revoked_receipt_denied() {
    use crate::capability::{
        ownership::OwnershipTree,
        projection_host::ProjectionHost,
        workbench::{id, Lease},
    };
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        tree.clone(),
    );
    host.mount_gateway_resources().unwrap();
    let lease = Lease::capture(&host).unwrap();
    let (_dir, mut store) = setup();
    let receipt = Command::Receipt {
        key: key(),
        request_id: "new".into(),
    };
    assert!(lease
        .with_current(|| DocumentCall {
            instance: None,
            store: &mut store,
            current: || Ok(())
        }
        .execute(access(), receipt.clone()))
        .unwrap()
        .is_ok());
    assert!(tree.revoke(&id()));
    let after_revoke = lease.with_current(|| {
        DocumentCall {
            instance: None,
            store: &mut store,
            current: || Ok(()),
        }
        .execute(access(), receipt)
    });
    assert!(after_revoke.is_err());
    host.close_and_await().await;
}

#[test]
fn agent_cannot_assert_owner() {
    for field in ["owner", "actor", "project", "subject", "actions"] {
        assert!(serde_json::from_value::<Command>(
            serde_json::json!({"action":"list","session":"session",(field):"owner"})
        )
        .is_err());
    }
}

#[tokio::test]
async fn disabled_never_opens_db() {
    use crate::capability::{
        ownership::OwnershipTree, projection_host::ProjectionHost, workbench::Lease,
    };
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        Arc::new(OwnershipTree::new()),
    );
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("workbench.db");
    assert!(Lease::capture(&host)
        .map(|lease| lease.with_current(|| Store::open(&db)))
        .is_err());
    assert!(!db.exists());
    host.close_and_await().await;
}

#[test]
fn retry_publishes_nothing() {
    let (_dir, mut store) = setup();
    let reply = DocumentCall {
        instance: None,
        store: &mut store,
        current: || Ok(()),
    }
    .execute(
        access(),
        Command::Create {
            document: document(),
            request_id: "new".into(),
        },
    )
    .unwrap();
    let published_for_retry = reply.changed().into_iter().count();
    assert_eq!(published_for_retry, 0);
}

#[tokio::test]
async fn workbench_shutdown_drains_transaction_and_rejects_old_lease_after_restart() {
    use crate::capability::{
        ownership::OwnershipTree, projection_host::ProjectionHost, workbench::Lease,
    };
    let mount = || {
        let host = ProjectionHost::mount(
            crate::tools::registry::ToolHandlerRegistry::new(),
            Arc::new(OwnershipTree::new()),
        );
        host.mount_gateway_resources().unwrap();
        host
    };
    let host = mount();
    let old = Lease::capture(&host).unwrap();
    let transaction = old.enter().await;
    let closing = tokio::spawn(host.clone().close_and_await());
    while !host.is_closing() {
        tokio::task::yield_now().await;
    }
    assert!(old.validate().is_err());
    assert!(!closing.is_finished());
    drop(transaction);
    closing.await.unwrap();
    let restarted = mount();
    assert!(Lease::capture(&restarted).unwrap().validate().is_ok());
    assert!(old.with_current(|| ()).is_err());
    restarted.close_and_await().await;
}

#[test]
fn workbench_checks_authority_inside_the_write_transaction_before_replay() {
    let (dir, mut store) = setup();
    let other = rusqlite::Connection::open(dir.path().join("workbench.db")).unwrap();
    other.busy_timeout(std::time::Duration::ZERO).unwrap();
    let deny = || {
        let busy = other.execute_batch("BEGIN IMMEDIATE").unwrap_err();
        assert_eq!(
            busy.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        Err::<(), _>(WorkbenchError::Denied)
    };
    for command in [
        Command::Create {
            document: document(),
            request_id: "new".into(),
        },
        Command::Apply {
            edit: edit("later", 1, "blocked"),
        },
    ] {
        assert!(matches!(
            DocumentCall {
                instance: None,
                store: &mut store,
                current: deny
            }
            .execute(access(), command),
            Err(WorkbenchError::Denied)
        ));
    }
    assert_eq!(store.get(&access(), &key()).unwrap().revision, Revision(1));
    assert!(store.receipt(&access(), &key(), "later").unwrap().is_none());
}

#[test]
fn workbench_failed_cleanup_survives_reopen_and_blocks_same_key_reuse() {
    let (dir, mut store) = setup();
    store.prepare_deletion("session", "old").unwrap();
    store.db.execute_batch("CREATE TRIGGER fail_cleanup BEFORE DELETE ON documents BEGIN SELECT RAISE(ABORT,'busy'); END").unwrap();
    assert!(store.finish_deletion("session").is_err());
    drop(store);
    let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
    for command in [
        Command::Get { key: key() },
        Command::Receipt {
            key: key(),
            request_id: "new".into(),
        },
        Command::Create {
            document: document(),
            request_id: "new".into(),
        },
    ] {
        assert!(DocumentCall {
            instance: None,
            store: &mut store,
            current: || Ok(())
        }
        .execute(access(), command)
        .is_err());
    }
    store.db.execute_batch("DROP TRIGGER fail_cleanup").unwrap();
    let list = DocumentCall {
        instance: None,
        store: &mut store,
        current: || Ok(()),
    }
    .execute(
        access(),
        Command::List {
            include_catalog: false,
            session: "session".into(),
        },
    )
    .unwrap();
    assert!(matches!(list, Reply::Keys(keys) if keys.is_empty()));
    assert!(store.receipt(&access(), &key(), "new").unwrap().is_none());
    assert!(matches!(
        store.create_commit(&access(), document(), "new"),
        Ok(Commit::Written(_))
    ));
}

#[test]
fn workbench_failed_session_deletion_preserves_document_and_receipt() {
    let (_dir, mut store) = setup();
    let before = store.get(&access(), &key()).unwrap();
    store.prepare_deletion("session", "old").unwrap();
    store.cancel_deletion("session").unwrap();
    store.retry_deletion("session", None).unwrap();
    assert_eq!(store.get(&access(), &key()).unwrap(), before);
    assert!(store.receipt(&access(), &key(), "new").unwrap().is_some());
}

#[test]
fn workbench_confirmation_failure_recovers_by_instance_after_reopen() {
    for same_instance in [true, false] {
        let (dir, mut store) = setup();
        let before = store.get(&access(), &key()).unwrap();
        store.prepare_deletion("session", "old").unwrap();
        store.db.execute_batch("CREATE TRIGGER block_confirmation BEFORE UPDATE ON pending_deletions BEGIN SELECT RAISE(ABORT,'failure'); END").unwrap();
        assert!(store.finish_deletion("session").is_err());
        drop(store);
        let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
        store
            .db
            .execute_batch("DROP TRIGGER block_confirmation")
            .unwrap();
        let instance = if same_instance { "old" } else { "replacement" };
        store.retry_deletion("session", Some(instance)).unwrap();
        if same_instance {
            assert_eq!(store.get(&access(), &key()).unwrap(), before);
            assert!(store.receipt(&access(), &key(), "new").unwrap().is_some());
        } else {
            assert!(store.list(&access()).unwrap().is_empty());
            assert!(store.receipt(&access(), &key(), "new").unwrap().is_none());
            assert!(matches!(
                store.create_commit(&access(), document(), "new"),
                Ok(Commit::Written(_))
            ));
        }
    }
}

#[test]
fn workbench_pre_instance_marker_blocks_reads_but_allows_explicit_deletion() {
    let (dir, store) = setup();
    store
        .db
        .execute_batch(
            "DROP TABLE pending_deletions;
         CREATE TABLE pending_deletions(session TEXT PRIMARY KEY, deleted INTEGER NOT NULL);
         INSERT INTO pending_deletions VALUES('session',0);",
        )
        .unwrap();
    drop(store);
    let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
    assert!(store.retry_deletion("session", Some("live")).is_err());
    assert!(!store.prepare_deletion("session", "live").unwrap());
    store.finish_deletion("session").unwrap();
    assert!(store.list(&access()).unwrap().is_empty());
    assert!(store.receipt(&access(), &key(), "new").unwrap().is_none());
}

#[test]
fn canvas_design_directory_is_scoped_read_only_and_purged() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
    let mut user = access();
    let read = |store: &mut Store, user: &Access, instance: &str| {
        store
            .design_drafts(user, instance, None, || Ok(()))
            .unwrap()
    };
    assert!(read(&mut store, &user, "one").is_empty());
    assert!(!store.has_documents("session").unwrap());
    user.actions.remove(&Action::Create);
    assert!(store
        .design_drafts(&user, "one", Some("cv-1"), || Ok(()))
        .is_err());
    user.actions.insert(Action::Create);
    for _ in 0..2 {
        store
            .design_drafts(&user, "one", Some("cv-1"), || Ok(()))
            .unwrap();
    }
    assert_eq!(read(&mut store, &user, "one").len(), 1);
    assert!(store.list(&user).unwrap().is_empty());
    assert!(read(&mut store, &user, "two").is_empty());
    user.session = "other".into();
    assert!(read(&mut store, &user, "one").is_empty());
    assert!(store.prepare_deletion("session", "one").unwrap());
    store.finish_deletion("session").unwrap();
    assert!(!store.has_documents("session").unwrap());
}

#[test]
fn bad_last_cell_rolls_back() {
    let (_dir, mut store) = setup();
    let mut batch = edit("paste", 1, "first");
    batch.ops.push(serde_json::from_value(serde_json::json!({"op":"paste","row_id":"r","column_id":"c","values":[["ok"],["outside"]]})).unwrap());
    assert!(store.apply(&access(), batch).is_err());
    let doc = store.get(&access(), &key()).unwrap();
    assert_eq!(doc.revision, Revision(1));
    assert_eq!(doc.body, document().body);
    assert!(store.receipt(&access(), &key(), "paste").unwrap().is_none());
}

#[test]
fn legacy_sheet_edit_shrink_and_reopen() {
    for extra_rows in [0, 4096, 4097] {
        let (dir, mut db) = setup();
        let mut old = db.get(&access(), &key()).unwrap();
        let Body::Sheet(grid) = &mut old.body else {
            panic!()
        };
        if extra_rows == 0 {
            grid.rows.push("x".repeat(129));
        } else {
            grid.rows.extend((1..=extra_rows).map(|i| i.to_string()));
        }
        let last = grid.rows.last().unwrap().clone();
        grid.cells
            .insert(last.clone(), [("c".into(), "=literal".into())].into());
        let mut new = old.clone();
        new.revision = Revision(0);
        new.key.id = "new-grid".into();
        assert!(matches!(
            db.create(&access(), new.clone(), "create"),
            Err(WorkbenchError::TooLarge)
        ));
        assert!(matches!(
            db.import(&access(), new.clone(), "import", "csv".into(), || Ok(())),
            Err(WorkbenchError::TooLarge)
        ));
        assert!(db.get(&access(), &new.key).is_err());
        for request in ["create", "import"] {
            assert!(db.receipt(&access(), &new.key, request).unwrap().is_none());
        }
        db.db
            .execute(
                "UPDATE documents SET document=?",
                [serde_json::to_string(&old).unwrap()],
            )
            .unwrap();
        assert!(matches!(
            db.apply(&access(), edit("oversize", 1, &"x".repeat(65537))),
            Err(WorkbenchError::TooLarge)
        ));
        assert!(db.receipt(&access(), &key(), "oversize").unwrap().is_none());
        let mut update = edit("legacy", 1, "");
        update.ops = vec![Op::SetCell {
            row_id: last.clone(),
            column_id: "c".into(),
            text: "=old".into(),
        }];
        db.apply(&access(), update).unwrap();
        drop(db);
        let mut db = Store::open(dir.path().join("workbench.db")).unwrap();
        let Body::Sheet(read) = db.get(&access(), &key()).unwrap().body else {
            panic!()
        };
        assert_eq!(read.cells[&last]["c"], "=old");
        let mut update = edit("grow", 2, "");
        update.ops = vec![Op::InsertRow {
            index: 0,
            id: "new".into(),
        }];
        assert!(db.apply(&access(), update).is_err());
        let mut update = edit("shrink", 2, "");
        update.ops = vec![Op::DeleteRow { id: last }];
        db.apply(&access(), update).unwrap();
        assert_eq!(db.get(&access(), &key()).unwrap().revision, Revision(3));
    }
}

#[test]
fn evicted_export_retry_keeps_the_original_receipt_until_a_new_request() {
    use crate::artifacts::{ArtifactOrigin, ArtifactStore, MAX_ARTIFACTS_PER_SESSION};
    use crate::builtin_tools::artifact_publish::publish_office;
    let (dir, mut store) = setup();
    let artifacts = ArtifactStore::new(dir.path().join("artifacts"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let export = |store: &mut Store, revision, id: &str| {
        store.export(
            &access(),
            ExportReceipt {
                key: key(),
                revision: Revision(revision),
                request_id: id.into(),
                format: OfficeFormat::Html,
                artifact_id: String::new(),
            },
            || Ok(()),
            |receipt, bytes, digest| {
                runtime.block_on(publish_office(&artifacts, receipt, bytes, digest, || {
                    Some(())
                }))
            },
        )
    };
    let original = export(&mut store, 1, "lost").unwrap();
    let live = || {
        runtime
            .block_on(artifacts.list("session"))
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(live(), vec![original.artifact_id.clone()]);
    // Give every later deliverable a strictly newer timestamp than the lost one.
    let (first, _) = runtime
        .block_on(artifacts.read("session", &original.artifact_id))
        .unwrap();
    while chrono::Utc::now().timestamp_millis() <= first.created_at {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    for _ in 0..MAX_ARTIFACTS_PER_SESSION {
        runtime
            .block_on(artifacts.put(
                "session",
                None,
                ArtifactOrigin::Deliverable,
                "other.csv",
                "text/csv",
                b"1",
            ))
            .unwrap();
    }
    let retained = live();
    assert_eq!(retained.len(), MAX_ARTIFACTS_PER_SESSION);
    assert!(!retained.contains(&original.artifact_id));
    store
        .apply(&access(), edit("change", 1, "current"))
        .unwrap();
    drop(store);
    let mut reopened = Store::open(dir.path().join("workbench.db")).unwrap();
    assert!(matches!(
        export(&mut reopened, 1, "lost"),
        Err(WorkbenchError::NotFound)
    ));
    assert!(matches!(
        export(&mut reopened, 2, "lost"),
        Err(WorkbenchError::RequestMismatch)
    ));
    assert_eq!(live(), retained);
    assert!(reopened.exports(&access(), &retained).unwrap().is_empty());
    let new = export(&mut reopened, 2, "new-export").unwrap();
    assert_ne!(new.artifact_id, original.artifact_id);
    assert_eq!(
        reopened.exports(&access(), &live()).unwrap(),
        vec![new.clone()]
    );
    let (_, bytes) = runtime
        .block_on(artifacts.read("session", &new.artifact_id))
        .unwrap();
    assert!(String::from_utf8(bytes).unwrap().contains("current"));
}

fn report(store: &mut Store) -> ResourceKey {
    let key = ResourceKey {
        kind: ResourceKind::Document,
        id: "weekly".into(),
        ..key()
    };
    store
        .create(
            &access(),
            Document {
                key: key.clone(),
                revision: Revision(0),
                body: Body::Document(vec![]),
            },
            "report",
        )
        .unwrap();
    key
}
fn insert_copy(key_report: ResourceKey) -> Edit {
    Edit {
        key: key_report,
        request_id: "snapshot".into(),
        base_revision: Revision(1),
        ops: vec![
            Op::PutBlock {
                block: Block::Paragraph {
                    id: "p".into(),
                    text: "progress".into(),
                },
            },
            Op::CopyGrid {
                source: key(),
                revision: Revision(1),
                block_id: "g".into(),
            },
        ],
    }
}
#[test]
fn report_snapshot_is_independent() {
    let (_dir, mut db) = setup();
    let k = report(&mut db);
    let request = insert_copy(k.clone());
    let receipt = db.apply(&access(), request.clone()).unwrap();
    let snapshot = db.get(&access(), &k).unwrap();
    let Body::Document(blocks) = &snapshot.body else {
        panic!()
    };
    let Block::Grid { grid, .. } = &blocks[1] else {
        panic!()
    };
    assert_ne!(grid.rows[0], "r");
    assert_ne!(grid.columns[0], "c");
    db.apply(&access(), edit("later", 1, "new")).unwrap();
    assert_eq!(db.apply(&access(), request).unwrap(), receipt);
    assert_eq!(db.get(&access(), &k).unwrap(), snapshot);
}
#[test]
fn revoked_copy_rolls_back_text() {
    let (_dir, mut db) = setup();
    let k = report(&mut db);
    let request = insert_copy(k.clone());
    for action in [Action::Copy, Action::Read] {
        let mut a = access();
        a.actions.remove(&action);
        assert!(matches!(
            db.apply(&a, request.clone()),
            Err(WorkbenchError::Denied)
        ));
    }
    db.apply(&access(), edit("later", 1, "new")).unwrap();
    assert!(db.apply(&access(), request).is_err());
    assert_eq!(db.get(&access(), &k).unwrap().body, Body::Document(vec![]));
    assert!(db.receipt(&access(), &k, "snapshot").unwrap().is_none());
}
#[test]
fn mixed_undo_is_one_revision() {
    let (_dir, mut db) = setup();
    let k = report(&mut db);
    let before_undo = db.apply(&access(), insert_copy(k.clone())).unwrap();
    let after_undo = db
        .apply(
            &access(),
            Edit {
                key: k.clone(),
                request_id: "undo".into(),
                base_revision: before_undo.revision,
                ops: ["g", "p"]
                    .map(|id| Op::RemoveBlock {
                        block_id: id.into(),
                    })
                    .into(),
            },
        )
        .unwrap();
    assert_eq!(after_undo.revision.0, before_undo.revision.0 + 1);
    assert_eq!(db.get(&access(), &k).unwrap().body, Body::Document(vec![]));
}

#[test]
fn report_rejects_wrong_kind_duplicate_blocks_and_foreign_copy() {
    let (_dir, mut db) = setup();
    let k = report(&mut db);
    let mut bad = document();
    bad.key = k.clone();
    bad.key.id = "wrong".into();
    assert!(matches!(
        db.create(&access(), bad, "wrong"),
        Err(WorkbenchError::Invalid)
    ));
    let mut edit = insert_copy(k.clone());
    edit.ops.push(edit.ops[1].clone());
    assert!(matches!(
        db.apply(&access(), edit.clone()),
        Err(WorkbenchError::Invalid)
    ));
    edit.ops.pop();
    let Op::CopyGrid { source, .. } = &mut edit.ops[1] else {
        panic!()
    };
    source.session = "other".into();
    assert!(matches!(
        db.apply(&access(), edit),
        Err(WorkbenchError::Denied)
    ));
    assert_eq!(db.get(&access(), &k).unwrap().revision, Revision(1));
}

#[test]
fn export_recovers_publication_once_and_rechecks_access() {
    let temp = TempDir::new().unwrap();
    let mut store = Store::open(temp.path().join("docs")).unwrap();
    store.create(&access(), document(), "create").unwrap();
    store
        .apply(&access(), edit("first", 1, "original"))
        .unwrap();
    let receipt = ExportReceipt {
        key: key(),
        revision: Revision(2),
        format: OfficeFormat::Csv,
        request_id: "save".into(),
        artifact_id: String::new(),
    };
    let mut attempts = Vec::new();
    assert!(store
        .export(
            &access(),
            receipt.clone(),
            || Ok(()),
            |r, b, _| {
                attempts.push(r.clone());
                assert_eq!(b.unwrap(), b"original\r\n");
                Err(WorkbenchError::Denied)
            }
        )
        .is_err());
    assert!(store
        .exports(&access(), std::slice::from_ref(&attempts[0].artifact_id))
        .unwrap()
        .is_empty());
    store.apply(&access(), edit("next", 2, "changed")).unwrap();
    let result = store
        .export(
            &access(),
            receipt.clone(),
            || Ok(()),
            |r, b, _| {
                assert_eq!(r, &attempts[0]);
                assert_eq!(b.unwrap(), b"original\r\n");
                Ok(())
            },
        )
        .unwrap();
    // Eviction affects directory projection only. A retry still locates the receipt.
    assert!(store.exports(&access(), &[]).unwrap().is_empty());
    assert_eq!(
        store
            .exports(&access(), std::slice::from_ref(&attempts[0].artifact_id))
            .unwrap(),
        vec![result.clone()]
    );
    assert_eq!(
        store
            .export(
                &access(),
                receipt.clone(),
                || Ok(()),
                |_, b, _| {
                    assert!(b.is_none());
                    Ok(())
                }
            )
            .unwrap(),
        result
    );
    let mut denied = access();
    denied.actions.remove(&Action::Copy);
    assert!(store
        .export(&denied, receipt.clone(), || Ok(()), |_, _, _| panic!())
        .is_err());
    assert!(store
        .export(
            &access(),
            receipt,
            || Err::<(), _>(WorkbenchError::Denied),
            |_, _, _| panic!()
        )
        .is_err());
    store.purge("session").unwrap();
    assert!(store
        .exports(&access(), std::slice::from_ref(&attempts[0].artifact_id))
        .unwrap()
        .is_empty());
}

#[test]
fn workbench_surviving_sources_keep_the_first_instance_across_recreation() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("source.db");
    let mut store = Store::open(&path).unwrap();
    store.check_source("s", "first", "legacy").unwrap();
    store
        .bind_sources("s", "first", &["legacy".into()])
        .unwrap();
    store.check_source("s", "first", "legacy").unwrap();
    store.purge("s").unwrap();
    drop(store);
    let mut store = Store::open(path).unwrap();
    store
        .bind_sources("s", "second", &["legacy".into(), "fresh".into()])
        .unwrap();
    assert!(matches!(
        store.check_source("s", "second", "legacy"),
        Err(WorkbenchError::Denied)
    ));
    store.check_source("s", "second", "fresh").unwrap();
    store.check_source("other", "second", "legacy").unwrap();
}

#[test]
fn workbench_office_transport_budget_is_atomic() {
    for (text, fits) in [
        ("x".repeat(65535), true),
        ("x".repeat(65536), true),
        ("x".repeat(65537), false),
        (format!("{}a", "界".repeat(21845)), true),
        ("界".repeat(21846), false),
        (vec!["x".repeat(65536); 16].join(","), false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Store::open(dir.path().join("office.db")).unwrap();
        let body = formats::import_office(OfficeFormat::Csv, text.as_bytes()).unwrap();
        let result = db.create(&access(), Document { body, ..document() }, "csv");
        assert_eq!(result.is_ok(), fits, "{} bytes", text.len());
        assert_eq!(
            db.receipt(&access(), &key(), "csv").unwrap().is_some(),
            fits
        );
        assert_eq!(db.get(&access(), &key()).is_ok(), fits);
    }
    let (_dir, mut db) = setup();
    assert!(db
        .apply(&access(), edit("long", 1, &"x".repeat(65537)))
        .is_err());
    assert_eq!(db.get(&access(), &key()).unwrap().revision, Revision(1));
    assert!(db.receipt(&access(), &key(), "long").unwrap().is_none());
}
