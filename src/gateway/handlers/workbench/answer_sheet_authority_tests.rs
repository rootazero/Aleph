use super::*;
use crate::workbench::playback::{observe_contention, WRITE_WAIT};
use crate::{
    gateway::{
        event_bus::GatewayEventBus,
        session_manager::SessionState,
        session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
    },
    session::{
        events::SessionEvent,
        service::{AnswerAuthority, AnswerGuard, AnswerStamp},
        store::SessionEventStore,
        InProcessActorSessionService, SessionError, SessionService,
    },
};
use answer_sheet::{
    tests::{events, params},
    Request,
};
use futures::FutureExt;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::time::timeout;

struct SeedAuthority(WorkbenchSession);

#[async_trait::async_trait]
impl AnswerAuthority for SeedAuthority {
    async fn try_enter(
        &self,
        key: &SessionKey,
        run_id: &str,
    ) -> Option<tokio::sync::OwnedRwLockReadGuard<()>> {
        if self.0.meta.key != key.to_key_string() || run_id != "r" {
            return None;
        }
        Arc::new(tokio::sync::RwLock::new(())).try_read_owned().ok()
    }

    async fn try_guard(&self) -> Option<Box<dyn AnswerGuard + '_>> {
        struct Pinned<T>(T);
        impl<T> AnswerGuard for Pinned<T> {}
        Some(Box::new(Pinned(self.0.try_pin_for_panel("alice")?)))
    }
}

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
        let mut rows = events(&session, &instance);
        let mut meta_row = rows.pop().unwrap();
        for row in rows {
            log.append(&key, row.seq, &row.event, row.created_at_ms)
                .await
                .unwrap();
        }
        let rejected = log
            .append(&key, meta_row.seq, &meta_row.event, meta_row.created_at_ms)
            .await
            .unwrap_err();
        assert!(matches!(rejected, SessionError::Other(_)));
        assert_eq!(log.load_head_seq(&key).await.unwrap(), 3);

        let expected = json!(meta_row.event);
        let SessionEvent::AssistantRunMeta { answer, .. } = &mut meta_row.event else {
            panic!("expected run metadata");
        };
        let stamp = AnswerStamp {
            value: answer.take().unwrap(),
            authority: Box::new(SeedAuthority(
                sessions
                    .capture_workbench_session(&key, &instance)
                    .await
                    .unwrap(),
            )),
        };
        let service = InProcessActorSessionService::new(log.clone());
        assert_eq!(
            service
                .emit_answer_stamp(&key, meta_row.event, stamp)
                .await
                .unwrap(),
            4
        );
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
        assert_eq!(snapshot.events.len(), 4);
        assert_eq!(json!(snapshot.events[3].event), expected);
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
            history: Some((
                log.clone(),
                HistoryPin::Retirement(snapshot.cut.unwrap().retirement_generation),
            )),
        };
        let authority_key = key.clone();
        let pin_attempted = Arc::new(AtomicBool::new(false));
        let attempted = pin_attempted.clone();
        let apply = move |db: &mut Store, request: &Request| {
            request.execute(
                db,
                &access,
                Some(&verified),
                || Ok(()),
                || {
                    attempted.store(true, Ordering::SeqCst);
                    authority.try_pin(&authority_key, "alice")
                },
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
        let wait = WRITE_WAIT.get_or_init(tokio::sync::Notify::new);
        // A retry from the previous scenario can leave one unused permit.
        let _ = wait.notified().now_or_never();
        observe_contention(&db);
        let mut blocker = rusqlite::Connection::open(&path).unwrap();
        let lock = blocker
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        pin_attempted.store(false, Ordering::SeqCst);
        let writer = tokio::task::spawn_blocking(move || {
            let result = apply(&mut db, &second);
            (result, db, apply, second)
        });
        let limit = Duration::from_secs(5);
        timeout(limit, wait.notified())
            .await
            .expect("writer did not contend");
        // An early pin could itself block the revocation below.
        assert!(
            !pin_attempted.load(Ordering::SeqCst),
            "source pinned before write lock"
        );
        timeout(limit, async {
            if stop {
                sessions
                    .set_state(&key, SessionState::Stopped)
                    .await
                    .unwrap();
            } else {
                assert_eq!(log.retire_from(&key, 2).await.unwrap(), 3);
            }
        })
        .await
        .expect("source revocation blocked");
        lock.rollback().unwrap();
        let (result, mut db, apply, second) = timeout(limit, writer).await.unwrap().unwrap();
        assert!(matches!(result, Err(Error::Denied)));
        assert!(pin_attempted.load(Ordering::SeqCst));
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
