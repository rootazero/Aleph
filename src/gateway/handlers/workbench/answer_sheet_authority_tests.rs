use super::*;
use crate::{
    gateway::{
        event_bus::GatewayEventBus,
        session_manager::SessionState,
        session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
    },
    session::store::SessionEventStore,
};
use answer_sheet::{
    tests::{events, params},
    Request,
};

#[tokio::test]
async fn answer_sheet_stop_or_rewind_after_resolution_denies_both_lists_create_and_replay() {
    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let log = crate::session::store::install_test_event_store();
    let bus = Arc::new(GatewayEventBus::new());
    crate::gateway::event_emitter::team_fanout::set_team_event_bus(bus.clone());
    for stop in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let sessions = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().into(),
            ..Default::default()
        })
        .unwrap();
        let key = SessionKey::main(if stop { "stop" } else { "rewind" });
        let session = key.to_key_string();
        let meta = crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            sessions.get_or_create(&key),
        )
        .await
        .unwrap();
        let access = authorize(&meta, "alice".into(), session.clone()).unwrap();
        let instance = sessions.workbench_instance(&key).await.unwrap();
        for row in events(&session, &instance) {
            log.append(&key, row.seq, &row.event, row.created_at_ms)
                .await
                .unwrap();
        }
        let path = dir.path().join("workbench.db");
        let mut db = Store::open(&path).unwrap();
        let mut p = params();
        p["session"] = json!(session);
        p["session_instance"] = json!(instance);
        let forward = Request::parse("workbench.list", p.clone()).unwrap();
        p["request_id"] = json!("first");
        p["factor"] = json!(3);
        let first = Request::parse("workbench.create", p.clone()).unwrap();
        p["request_id"] = json!("second");
        let second = Request::parse("workbench.create", p).unwrap();
        let snapshot = log.load_recovery_events(&key).await.unwrap();
        let source = first.source(&db, &access).unwrap().unwrap();
        let verified = first
            .verify(&source, &snapshot.events, &access)
            .unwrap()
            .unwrap();
        let authority = AnswerSheetAuthority {
            session: sessions
                .capture_workbench_session(&key, &instance)
                .await
                .unwrap(),
            history: Some((log.clone(), snapshot.cut.unwrap().retirement_generation)),
        };
        let apply = |db: &mut Store, request: &Request| {
            request.execute(
                db,
                &access,
                Some(&verified),
                || Ok(()),
                || authority.try_pin(&key, "alice"),
            )
        };
        let mut notifications = bus.subscribe();
        let receipt = apply(&mut db, &first).unwrap();
        let event: Value = serde_json::from_str(&notifications.try_recv().unwrap()).unwrap();
        assert_eq!(event["topic"], "workbench.changed");
        let reverse = Request::parse(
            "workbench.list",
            json!({"session":session, "session_instance":instance, "key":receipt["key"]}),
        )
        .unwrap();
        let bound = apply(&mut db, &forward).unwrap();
        assert_eq!(bound["sheets"][0]["key"], receipt["key"]);
        assert_eq!(apply(&mut db, &reverse).unwrap(), bound);
        if stop {
            sessions
                .set_state(&key, SessionState::Stopped)
                .await
                .unwrap();
        } else {
            assert_eq!(log.retire_from(&key, 2).await.unwrap(), 3);
        }
        assert_eq!(sessions.workbench_instance(&key).await.unwrap(), instance);
        for operation in [&forward, &reverse, &second, &first] {
            assert!(matches!(apply(&mut db, operation), Err(Error::Denied)));
        }
        assert!(notifications.try_recv().is_err());
        let read = rusqlite::Connection::open(path).unwrap();
        for table in ["documents", "receipts", "answer_sheet_origins"] {
            let count: i64 = read
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 1, "{table}");
        }
    }
}
