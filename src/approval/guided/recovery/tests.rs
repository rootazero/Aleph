use super::super::coordinator::Coordinator;
use super::*;
use crate::approval::guided::coordinator::Delegation;
use crate::gateway::security::store::guided::tests::{actor, context, fixture, origin, ready};
use rusqlite::Connection;

async fn tasks(dir: &tempfile::TempDir) -> SqliteCoordTaskStore {
    let tasks = SqliteCoordTaskStore::new(Connection::open(dir.path().join("coord.db")).unwrap());
    tasks.migrate().await.unwrap();
    tasks
}
fn prepared(store: &SecurityStore) -> (Coordinator<'_>, AttemptId, u64) {
    let c = context(store, "step");
    let d = c
        .issue(&actor(store, "alice"), Delegation::default())
        .unwrap();
    let (id, rev) = ready(&c, store, d);
    (c, id, rev)
}
#[tokio::test]
async fn guided_resume_ack_lost() {
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (c, id, rev) = prepared(&store);
    db.wait_guided(&store, id, None).await.unwrap();
    let effects = usize::from(c.claim_for_test(id, rev, &origin()).is_ok());
    store.record_observation(id, Observation::Verified).unwrap();
    let event = store.pending_resumes().unwrap().pop().unwrap();
    assert_eq!(
        store.deliver_resume(&db, &event, false).unwrap(),
        ResumeDisposition::Scheduled
    );
    drop(db);
    drop(store);
    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let db = tasks(&dir).await;
    assert_eq!(db.deliver_guided(&store).await.unwrap(), 0);
    assert!(store.pending_resumes().unwrap().is_empty());
    let scheduled = db.ready_chats(&store).await.unwrap().len();
    assert_eq!((effects, scheduled), (1, 1));
}
#[tokio::test]
async fn guided_crash_boundaries() {
    for boundary in 0..5 {
        let (dir, store) = fixture();
        let db = tasks(&dir).await;
        let (c, id, rev) = prepared(&store);
        db.wait_guided(&store, id, None).await.unwrap();
        let mut effects = 0;
        if boundary >= 1 {
            let _grant = c.claim_for_test(id, rev, &origin()).unwrap();
            if boundary >= 2 {
                effects += 1;
            }
        }
        if boundary >= 3 {
            store.record_observation(id, Observation::Verified).unwrap();
        }
        if boundary >= 4 {
            store
                .deliver_resume(&db, &store.pending_resumes().unwrap()[0], false)
                .unwrap();
        }
        drop(store);
        drop(db);
        let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
        let db = tasks(&dir).await;
        effects += usize::from(
            context(&store, "step")
                .claim_for_test(id, rev, &origin())
                .is_ok(),
        );
        assert!(effects <= 1);
        db.deliver_guided(&store).await.unwrap();
        assert_eq!(
            db.ready_chats(&store).await.unwrap().len(),
            usize::from(boundary >= 3)
        );
    }
}
#[tokio::test]
async fn guided_late_refusal_and_cancellation() {
    for event in [
        Event::Cancel,
        Event::Refused(Observation::Unknown),
        Event::Observed(Observation::NotExecuted),
    ] {
        let (dir, store) = fixture();
        let db = tasks(&dir).await;
        let (c, id, rev) = prepared(&store);
        db.wait_guided(&store, id, None).await.unwrap();
        c.claim_for_test(id, rev, &origin()).unwrap();
        store.record_observation(id, Observation::Verified).unwrap();
        let stale = store.pending_resumes().unwrap().pop().unwrap();
        store.record_guided_event(id, event).unwrap();
        assert!(store.pending_resumes().unwrap().is_empty());
        assert_eq!(
            store.deliver_resume(&db, &stale, false).unwrap(),
            ResumeDisposition::Unauthorized
        );
        assert!(db.ready_chats(&store).await.unwrap().is_empty());
    }
}
#[tokio::test]
async fn guided_coord_resume() {
    for cancelled in [false, true] {
        let (dir, store) = fixture();
        let db = tasks(&dir).await;
        setup_child(&db).await;
        let handle = db.connection_handle();
        assert!(db
            .request_guided_child("child", "wrong", [2; 32])
            .await
            .is_err());
        assert!(db
            .request_guided_child("wrong", "turn", [2; 32])
            .await
            .is_err());
        db.request_guided_child("child", "turn", [2; 32])
            .await
            .unwrap();
        assert!(db
            .request_guided_child("child", "turn", [2; 32])
            .await
            .is_err());
        assert!(db
            .online_waits(&store, "bob", "session")
            .await
            .unwrap()
            .is_empty());
        assert!(db
            .online_waits(&store, "alice", "wrong")
            .await
            .unwrap()
            .is_empty());
        let mut wait = db
            .online_waits(&store, "alice", "session")
            .await
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!((&wait.root[..], &wait.step[..]), ("root", "step"));
        let (_, wrong, _) = prepared(&store);
        assert!(db.claim_online(&store, wrong, &wait).await.is_err());
        let c = crate::gateway::security::store::guided::tests::context_with(
            &store,
            &wait.intent,
            "coordinated",
        );
        let delegation = c
            .issue(&actor(&store, "alice"), Delegation::default())
            .unwrap();
        let (id, rev) = ready(&c, &store, delegation);
        wait.target = [3; 32];
        assert!(db.claim_online(&store, id, &wait).await.is_err());
        wait.target = [2; 32];
        db.claim_online(&store, id, &wait).await.unwrap();
        assert!(db.claim_online(&store, id, &wait).await.is_err());
        assert!(db.pending_submission(id).await.is_ok());
        handle
            .lock()
            .await
            .execute(
                "UPDATE coord_tasks SET claim_id='replacement' WHERE id='task'",
                [],
            )
            .unwrap();
        assert!(db.pending_submission(id).await.is_err());
        handle
            .lock()
            .await
            .execute(
                "UPDATE coord_tasks SET claim_id='claim' WHERE id='task'",
                [],
            )
            .unwrap();
        c.claim_for_test(id, rev, &origin()).unwrap();
        store.record_guided_event(id, Event::Disconnected).unwrap();
        assert!(c.matches_submission(&origin(), id).unwrap());
        let wrong =
            crate::gateway::execution_engine::shell_authority::VerifiedOrigin::same_actor_fixture(
                crate::config::types::policies::PanelIngress::DesktopIpc,
            );
        assert!(!c.matches_submission(&wrong, id).unwrap());
        db.recover_guided(&store).await.unwrap();
        if cancelled {
            handle
                .lock()
                .await
                .execute(
                    "UPDATE coord_tasks SET status='cancelled' WHERE id='task'",
                    [],
                )
                .unwrap();
        }
        assert_eq!(
            handle
                .lock()
                .await
                .query_row(
                    "SELECT count(*) FROM coord_tasks WHERE status='pending'",
                    [],
                    |r| r.get::<_, usize>(0)
                )
                .unwrap(),
            1
        );
        let waits = db.online_waits(&store, "alice", "session").await.unwrap();
        assert_eq!(waits.len(), usize::from(!cancelled));
        if !cancelled {
            assert_eq!(waits[0].verification, Some(id));
            assert!(db
                .verification_current(&store, id, waits[0].target)
                .await
                .unwrap());
            assert!(!db.verification_current(&store, id, [3; 32]).await.unwrap());
            handle
                .lock()
                .await
                .execute(
                    "UPDATE coord_tasks SET claim_id='replacement' WHERE id='task'",
                    [],
                )
                .unwrap();
            assert!(db
                .verification_current(&store, id, waits[0].target)
                .await
                .is_err());
            handle
                .lock()
                .await
                .execute(
                    "UPDATE coord_tasks SET claim_id='claim' WHERE id='task'",
                    [],
                )
                .unwrap();
            assert!(waits[0].interrupted.is_none());
            assert!(db.claim_online(&store, id, &waits[0]).await.is_err());
        }
        store.record_observation(id, Observation::Verified).unwrap();
        assert_eq!(
            db.deliver_guided(&store).await.unwrap(),
            usize::from(!cancelled)
        );
        assert_eq!(
            handle
                .lock()
                .await
                .query_row("SELECT status FROM coord_tasks WHERE id='task'", [], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap(),
            if cancelled { "cancelled" } else { "pending" }
        );
        assert!(db.ready_chats(&store).await.unwrap().is_empty());
        assert_eq!(db.guided_ready(&store, id, true).await.unwrap(), !cancelled);
        assert!(!db.chat_ready(&store, id).await.unwrap());
        if !cancelled {
            let conn = handle.lock().await;
            let allowed = || {
                crate::tasks::coordination::store::guided::dispatch_allowed(
                    &conn,
                    "task",
                    Some(&store),
                )
                .unwrap()
            };
            assert!(allowed());
            assert!(conn.query_row("SELECT claim_id IS NULL AND locked_by IS NULL AND locked_at IS NULL FROM coord_tasks WHERE id='task'",[],|r|r.get::<_,bool>(0)).unwrap());
            store
                .record_guided_event(id, Event::Refused(Observation::Unknown))
                .unwrap();
            assert!(!allowed());
            assert!(crate::tasks::coordination::store::guided::dispatch_allowed(
                &conn, "other", None
            )
            .unwrap());
        }
    }
}

#[tokio::test]
async fn guided_revocation_and_refusal_after_schedule() {
    for revoke in [true, false] {
        let (dir, store) = fixture();
        let db = tasks(&dir).await;
        let c = context(&store, "step");
        let alice = actor(&store, "alice");
        let delegation = c.issue(&alice, Delegation::default()).unwrap();
        let (id, rev) = ready(&c, &store, delegation);
        db.wait_guided(&store, id, None).await.unwrap();
        c.claim_for_test(id, rev, &origin()).unwrap();
        store.record_observation(id, Observation::Verified).unwrap();
        db.deliver_guided(&store).await.unwrap();
        assert!(db.chat_ready(&store, id).await.unwrap());
        if revoke {
            c.revoke(&alice, delegation).unwrap();
        } else {
            store
                .record_guided_event(id, Event::Refused(Observation::Unknown))
                .unwrap();
        }
        assert!(!db.chat_ready(&store, id).await.unwrap());
        assert!(db.ready_chats(&store).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn guided_wait_deadline_and_rediscovery() {
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (c, id, rev) = prepared(&store);
    let before = crate::gateway::security::store::current_timestamp_ms();
    db.wait_guided(&store, id, None).await.unwrap();
    let handle = db.connection_handle();
    let end: i64 = handle
        .lock()
        .await
        .query_row("SELECT expires_at_ms FROM guided_steps", [], |r| r.get(0))
        .unwrap();
    assert!((before + 86_400_000
        ..=crate::gateway::security::store::current_timestamp_ms() + 86_400_000)
        .contains(&end));
    assert!(store.record_observation(id, Observation::Verified).is_err());
    assert_eq!(
        store.recovery_steps("session", "root").unwrap()[0].phase,
        SubmissionPhase::NotSubmitted
    );
    assert!(context(&store, "step")
        .claim_for_test(id, rev, &origin())
        .is_err());
    c.claim_for_test(id, rev, &origin()).unwrap();
    assert_eq!(
        store.recovery_steps("session", "root").unwrap()[0].phase,
        SubmissionPhase::SubmissionRecorded
    );
    store.record_observation(id, Observation::Unknown).unwrap();
    assert!(store.pending_resumes().unwrap().is_empty());
    handle
        .lock()
        .await
        .execute("UPDATE guided_steps SET expires_at_ms=0", [])
        .unwrap();
    store.record_observation(id, Observation::Verified).unwrap();
    assert_eq!(db.deliver_guided(&store).await.unwrap(), 0);
    assert!(!db.chat_ready(&store, id).await.unwrap());
    assert_eq!(db.expire_guided().await.unwrap(), 1);
}

#[tokio::test]
async fn guided_no_repeat_effect_new_call() {
    let (_dir, store) = fixture();
    let (c, id, rev) = prepared(&store);
    c.claim_for_test(id, rev, &origin()).unwrap();
    store.record_observation(id, Observation::Unknown).unwrap();
    assert!(context(&store, "different-call")
        .begin(&origin(), None, &[])
        .is_err());
}

#[tokio::test]
async fn guided_native_submission_survives_release_boundary() {
    use crate::gateway::security::store::UserRole;
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let coordinator = context(&store, "live");
    let id = coordinator.begin(&origin(), None, &[]).unwrap();
    db.wait_guided(&store, id, None).await.unwrap();
    for expected in [true, false] {
        let guard = store
            .try_shell_account_guard("alice", "alice", "alice", UserRole::Admin)
            .unwrap()
            .unwrap();
        assert_eq!(
            coordinator.record_native_submission(id, &guard).is_ok(),
            expected
        );
    }
    store.record_guided_event(id, Event::Disconnected).unwrap();
    drop(store);
    let reopened = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let steps = reopened.recovery_steps("session", "root").unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].phase, SubmissionPhase::SubmissionRecorded);
    assert!(reopened.pending_resumes().unwrap().is_empty());
    reopened
        .record_observation(id, Observation::Verified)
        .unwrap();
    assert_eq!(db.deliver_guided(&reopened).await.unwrap(), 1);
    assert!(db.chat_ready(&reopened, id).await.unwrap());
}

#[tokio::test]
async fn guided_interrupted_wait_requires_fresh_origin_and_new_attempt() {
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (old, id, revision) = prepared(&store);
    db.wait_guided(&store, id, None).await.unwrap();
    assert!(db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .is_empty());
    drop(db);
    let db = tasks(&dir).await;
    db.recover_guided(&store).await.unwrap();
    let wait = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(old.claim_for_test(id, revision, &origin()).is_err());
    let fresh =
        crate::gateway::security::store::guided::tests::context_with(&store, "step", "provider");
    let wrong =
        crate::gateway::execution_engine::shell_authority::VerifiedOrigin::same_actor_fixture(
            crate::config::types::policies::PanelIngress::DesktopIpc,
        );
    assert!(fresh.resume_interrupted(&wrong, wait.until, id).is_err());
    assert!(
        crate::gateway::security::store::guided::tests::context_with(&store, "step", "scope")
            .resume_interrupted(&origin(), wait.until, id)
            .is_err()
    );
    let new = fresh.resume_interrupted(&origin(), wait.until, id).unwrap();
    assert_ne!(id, new);
    db.claim_online(&store, new, &wait).await.unwrap();
    assert!(db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(store.recovery_steps("session", "root").unwrap().len(), 1);
    assert!(store
        .record_observation(new, Observation::Verified)
        .is_err());
}

#[tokio::test]
async fn guided_live_disconnect_only_reopens_unsubmitted_waits() {
    for submitted in [false, true] {
        let (dir, store) = fixture();
        let db = tasks(&dir).await;
        let (c, id, revision) = prepared(&store);
        db.wait_guided(&store, id, None).await.unwrap();
        if submitted {
            c.claim_for_test(id, revision, &origin()).unwrap();
        }
        store.record_guided_event(id, Event::Disconnected).unwrap();
        let waits = db.online_waits(&store, "alice", "session").await.unwrap();
        assert_eq!(waits.len(), usize::from(!submitted));
        assert!(c.claim_for_test(id, revision, &origin()).is_err());
    }
}

#[tokio::test]
async fn guided_restart_between_retry_and_claim() {
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (_, old, _) = prepared(&store);
    db.wait_guided(&store, old, None).await.unwrap();
    store.record_guided_event(old, Event::Disconnected).unwrap();
    let wait = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    let orphan = context(&store, "step")
        .resume_interrupted(&origin(), wait.until, old)
        .unwrap();
    drop(db);
    drop(store);
    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let db = tasks(&dir).await;
    for _ in 0..2 {
        db.recover_guided(&store).await.unwrap();
    }
    let wait = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(wait.interrupted, Some(orphan));
    let new = context(&store, "step")
        .resume_interrupted(&origin(), wait.until, orphan)
        .unwrap();
    db.claim_online(&store, new, &wait).await.unwrap();
    assert!(db.pending_submission(old).await.is_err());
    assert!(db.pending_submission(orphan).await.is_err());
    assert!(db.pending_submission(new).await.is_ok());
}

async fn setup_child(db: &SqliteCoordTaskStore) {
    let handle = db.connection_handle();
    handle
            .lock()
            .await
            .execute_batch(
                "INSERT INTO coord_workflow_runs(run_id,request_digest) VALUES ('root',x'01'); INSERT INTO coord_runs
            VALUES ('root','alice','session','request','{}');INSERT INTO
            coord_tasks(id,subject,status,created_at,claim_id,locked_by,locked_at) VALUES
            ('task','test','in_progress',1,'claim','agent',1),('other','test','pending',1,NULL,NULL,NULL);
            INSERT INTO coord_task_runs(id,task_id,agent_id,started_at,status,dispatch_phase) VALUES('claim','task','agent',1,'running','intent');
            INSERT INTO coord_run_steps VALUES ('root','step',0,'task');
            INSERT INTO workflow_archive_targets(run,root,write_id,generation,enabled) VALUES ('root','session','w','g',1);
            INSERT INTO workflow_archive_dispatches VALUES ('claim','root','step',1);
            INSERT INTO workflow_archive_children(child,dispatch,parent,turn,direct) VALUES('child','claim','session','turn',1);",
            )
            .unwrap();
}

#[tokio::test]
async fn guided_restart_between_first_request_and_claim() {
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    setup_child(&db).await;
    db.request_guided_child("child", "turn", [2; 32])
        .await
        .unwrap();
    db.recover_guided(&store).await.unwrap();
    let wait = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    let c = crate::gateway::security::store::guided::tests::context_with(
        &store,
        &wait.intent,
        "coordinated",
    );
    let delegation = c
        .issue(&actor(&store, "alice"), Delegation::default())
        .unwrap();
    let (orphan, rev) = ready(&c, &store, delegation);
    assert_eq!(
        store.interrupt_requested(&wait.intent, [3; 32]).unwrap(),
        None
    );
    assert!(store
        .online_target(orphan, OnlineState::Fresh)
        .unwrap()
        .is_some());
    drop(db);
    drop(store);
    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let db = tasks(&dir).await;
    for _ in 0..2 {
        db.recover_guided(&store).await.unwrap();
    }
    let wait = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(wait.interrupted, Some(orphan));
    let c = crate::gateway::security::store::guided::tests::context_with(
        &store,
        &wait.intent,
        "coordinated",
    );
    assert!(c.claim_for_test(orphan, rev, &origin()).is_err());
    let new = c.resume_interrupted(&origin(), wait.until, orphan).unwrap();
    db.claim_online(&store, new, &wait).await.unwrap();
    assert!(db.pending_submission(new).await.is_ok());
}

#[tokio::test]
async fn guided_cancel_retry_before_claim_lock() {
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (c, old, _) = prepared(&store);
    db.wait_guided(&store, old, None).await.unwrap();
    store.record_guided_event(old, Event::Disconnected).unwrap();
    let wait = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    let handle = db.connection_handle();
    let guard = handle.lock().await;
    let begin = || c.resume_interrupted(&origin(), wait.until, old);
    tokio::select! {
        biased;
        _ = db.begin_and_claim_online(&store,&wait,begin) => panic!("task lock held"),
        _ = std::future::ready(()) => {}
    }
    drop(guard);
    let next = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    let new = db
        .begin_and_claim_online(&store, &next, begin)
        .await
        .unwrap();
    assert!(db.pending_submission(new).await.is_ok());
}

async fn reapply_wait<'a>(
    store: &'a SecurityStore,
    db: &SqliteCoordTaskStore,
) -> (Coordinator<'a>, AttemptId, Coordinator<'a>, AttemptId) {
    use crate::approval::guided::coordinator::Choice;
    let original = context(store, "step");
    let alice = actor(store, "alice");
    let old = original.begin(&origin(), None, &[]).unwrap();
    db.wait_guided(store, old, None).await.unwrap();
    original.decide(old, 0, &alice, Choice::Refuse).unwrap();
    let (fresh, id) = db
        .reapply_guided(store, old, || {
            original.reapply_from_card(old, &alice, &origin(), None)
        })
        .await
        .unwrap();
    (original, old, fresh, id)
}

#[tokio::test]
async fn guided_reapply_moves_only_the_live_wait_and_requires_new_decisions() {
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (original, old, fresh, id) = reapply_wait(&store, &db).await;
    let alice = actor(&store, "alice");
    assert_ne!(id, old);
    assert!(db.pending_submission(old).await.is_err());
    assert!(db.pending_submission(id).await.is_ok());
    assert!(!fresh.ready_for_release(id, false).unwrap());
    assert!(fresh.project_view(&alice, id).unwrap().can_decide);
    assert!(db
        .reapply_guided(&store, old, || original.reapply_from_card(
            old,
            &alice,
            &origin(),
            None
        ))
        .await
        .is_err());
}

#[test]
fn guided_unknown_after_reapply_is_visible_only_to_the_requester() {
    use crate::approval::guided::coordinator::Choice;
    use crate::gateway::security::store::UserRole;
    let (_dir, store) = fixture();
    let original = context(&store, "step");
    let alice = actor(&store, "alice");
    let old = original.begin(&origin(), None, &[]).unwrap();
    original.decide(old, 0, &alice, Choice::Refuse).unwrap();
    let (fresh, id) = original
        .reapply_from_card(old, &alice, &origin(), None)
        .unwrap();
    fresh.decide(id, 0, &alice, Choice::Approve).unwrap();
    fresh
        .decide(id, 1, &actor(&store, "operator"), Choice::Approve)
        .unwrap();
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", UserRole::Admin)
        .unwrap()
        .unwrap();
    fresh.record_approved_submission(id, &guard).unwrap();
    drop(guard);
    store.record_guided_event(id, Event::Disconnected).unwrap();
    let checks = store.guided_verifications(&alice).unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].id, id);
    assert!(store
        .guided_verifications(&actor(&store, "other"))
        .unwrap()
        .is_empty());
    assert!(store.pending_resumes().unwrap().is_empty());
}

#[tokio::test]
async fn guided_verified_reapply_survives_restart_and_preserves_other_refusals() {
    use crate::approval::guided::coordinator::Choice;
    use crate::gateway::security::store::guided::tests::context_with;
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (_, old, fresh, id) = reapply_wait(&store, &db).await;
    fresh
        .decide(id, 0, &actor(&store, "alice"), Choice::Approve)
        .unwrap();
    fresh
        .decide(id, 1, &actor(&store, "operator"), Choice::Approve)
        .unwrap();
    fresh.claim_for_test(id, 2, &origin()).unwrap();
    store.record_observation(id, Observation::Verified).unwrap();
    drop(db);
    drop(store);

    let store = SecurityStore::open(dir.path().join("security.db")).unwrap();
    let db = tasks(&dir).await;
    db.recover_guided(&store).await.unwrap();
    let steps = store.recovery_steps("session", "root").unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].event.attempt, id);
    assert_eq!(steps[0].phase, SubmissionPhase::Observed);
    assert!(db.chat_ready(&store, id).await.unwrap());
    assert!(store.guided_tx(|db, _| current(db, old)).unwrap().refused);
    assert!(context(&store, "other")
        .begin(&origin(), None, &[])
        .is_err());

    let other = context_with(&store, "independent", "coordinated");
    let other_id = other.begin(&origin(), None, &[]).unwrap();
    other
        .decide(other_id, 0, &actor(&store, "alice"), Choice::Refuse)
        .unwrap();
    assert!(matches!(
        store.recovery_steps("session", "root"),
        Err(GrantError::Refused)
    ));
}

#[tokio::test]
async fn guided_interrupted_reapply_requires_fresh_decisions_on_reconnect() {
    use crate::approval::guided::coordinator::Choice;
    let (dir, store) = fixture();
    let db = tasks(&dir).await;
    let (_, old, fresh, id) = reapply_wait(&store, &db).await;
    let alice = actor(&store, "alice");
    let operator = actor(&store, "operator");
    fresh.decide(id, 0, &alice, Choice::Approve).unwrap();
    fresh.decide(id, 1, &operator, Choice::Approve).unwrap();
    store.record_guided_event(id, Event::Disconnected).unwrap();
    let wait = db
        .online_waits(&store, "alice", "session")
        .await
        .unwrap()
        .pop()
        .unwrap();
    let original = context(&store, "step");
    assert!(original
        .resume_interrupted(&origin(), wait.until, id)
        .is_err());
    assert!(fresh.resume_interrupted(&origin(), 0, id).is_err());
    assert_eq!(wait.intent, fresh.intent().id);
    assert_eq!(wait.interrupted, Some(id));
    let new = db
        .begin_and_claim_online(&store, &wait, || {
            fresh.resume_interrupted(&origin(), wait.until, id)
        })
        .await
        .unwrap();
    assert_ne!(new, id);
    assert!(db.pending_submission(new).await.is_ok());
    assert!(fresh.resume_interrupted(&origin(), wait.until, id).is_err());
    assert!(store.guided_tx(|db, _| current(db, old)).unwrap().refused);
    assert!(!fresh.ready_for_release(new, true).unwrap());
    fresh.decide(new, 0, &alice, Choice::Approve).unwrap();
    assert!(!fresh.ready_for_release(new, true).unwrap());
    fresh.decide(new, 1, &operator, Choice::Approve).unwrap();
    assert!(fresh.ready_for_release(new, false).unwrap());
    assert_eq!(store.recovery_steps("session", "root").unwrap().len(), 1);
}
