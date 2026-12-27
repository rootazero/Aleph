use super::domain::{Binding, BindingRecord, DelegationError, Grant, Snapshot};
use super::store::Store;
use super::transition::{Attempt, Change, Command, Outcome, Row, SendResult, Settlement};
use crate::scope::ScopeId;
use crate::session::events::{HandoffInput, RunHandoff};
use aleph_protocol::pr_delegation::{AttemptId, Delivery, Draft, OperationId, Phase, Reason};
use serde_json::json;
use tempfile::{tempdir, TempDir};

const END: i64 = 720_000;
const MONTH: i64 = 30 * 86_400_000;

fn database() -> (TempDir, Store) {
    let dir = tempdir().unwrap();
    let store = Store::open(&dir.path().join("tasks.db")).unwrap();
    (dir, store)
}

fn binding(principal: &str, revision: u64) -> Binding {
    Binding::restore(BindingRecord {
        principal: principal.into(),
        scope: ScopeId::Personal(principal.into()),
        session: "S".into(),
        agent_stamp: uuid::Uuid::nil(),
        handoff: RunHandoff {
            input: HandoffInput::Human,
            agent_id: "alpha".into(),
            revision,
            owner_user_id: principal.into(),
            seed_turn_id: None,
        },
        source_instance: "provider1".into(),
        source_version: 1,
        recipient: principal.into(),
        destination_instance: "inbox1".into(),
        destination_version: 1,
    })
    .unwrap()
}

fn confirm(op: &str, owner: &str, account: &str, reads: u32) -> Change {
    let draft = Draft {
        session: "S".into(),
        source: "checks".into(),
        account: account.into(),
        repository: "example/app".into(),
        pr: 412,
        step: "unit-test".into(),
        deadline: END,
        read_limit: reads,
        destination: "inbox".into(),
    };
    Change::Confirm {
        op: OperationId(op.into()),
        grant: Grant::validate(draft, 0).unwrap(),
        binding: binding(owner, 1),
    }
}

fn project(store: &Store, change: Change, now: i64) -> Row {
    let Outcome::Projection(row) = store.apply(change, now).unwrap() else {
        panic!("expected projection")
    };
    *row
}

fn create(store: &Store, reads: u32) -> Row {
    project(store, confirm("create", "alice", "A", reads), 0)
}

fn claim(store: &Store, change: Change, now: i64) -> Attempt {
    let Outcome::Attempt(attempt) = store.apply(change, now).unwrap() else {
        panic!("expected claim")
    };
    attempt
}

fn dispatch(store: &Store, change: Change, now: i64) -> Attempt {
    let attempt = claim(store, change, now);
    project(store, Change::Dispatched(attempt.clone()), now);
    attempt
}

fn control(row: &Row, op: &str, command: Command) -> Change {
    Change::Control {
        principal: "alice".into(),
        op: OperationId(op.into()),
        id: row.id.clone(),
        version: row.control_version,
        command,
    }
}

fn settle(attempt: &Attempt, result: Settlement) -> Change {
    Change::Settle {
        id: attempt.delegation_id.clone(),
        attempt: attempt.id.clone(),
        result,
    }
}

fn observed(row: &Row, step: &str) -> Settlement {
    Settlement::Observed(
        Snapshot::parse(
            &row.grant,
            json!({"account":"A","repository":"example/app",
        "pr":412,"head":"h2","run":"r2","status":"failed","failed_step":step}),
        )
        .unwrap(),
    )
}

fn candidate(store: &Store, reads: u32) -> Row {
    let row = create(store, reads);
    let read = dispatch(store, Change::ClaimRead(row.due()), 0);
    project(store, settle(&read, observed(&row, "unit-test")), 1)
}

fn noop(store: &Store, change: Change, now: i64) {
    assert!(matches!(store.apply(change, now).unwrap(), Outcome::Noop));
}

#[test]
fn one_claim_two_connections() {
    use std::sync::Barrier;
    let (dir, a) = database();
    let b = Store::open(&dir.path().join("tasks.db")).unwrap();
    for round in 0..50 {
        let row = project(&a, confirm(&round.to_string(), "alice", "A", 12), 0);
        for send in [false, true] {
            let due = b.get(&row.id).unwrap().due();
            let barrier = Barrier::new(2);
            let compete = |store: &Store| {
                let change = if send {
                    Change::ClaimSend(due.clone())
                } else {
                    Change::ClaimRead(due.clone())
                };
                barrier.wait();
                store.apply(change, 1).unwrap()
            };
            let outcomes = std::thread::scope(|scope| {
                let peer = scope.spawn(|| compete(&b));
                [compete(&a), peer.join().unwrap()]
            });
            let winners = outcomes
                .iter()
                .filter(|o| matches!(o, Outcome::Attempt(_)))
                .count();
            assert_eq!(winners, 1);
            assert!(outcomes.iter().any(|o| matches!(o, Outcome::Noop)));
            if !send {
                let read = a.get(&row.id).unwrap().latest.unwrap();
                project(&a, Change::Dispatched(read.clone()), 1);
                project(&a, settle(&read, observed(&row, "unit-test")), 1);
            }
        }
        let after = b.get(&row.id).unwrap();
        assert_eq!((after.remaining_reads(), after.remaining_sends()), (11, 0));
        assert_eq!(a.attempts(&row.id).unwrap().len(), 2);
    }
}

#[test]
fn progress_does_not_cancel_revoke() {
    let (_dir, store) = database();
    let before = create(&store, 12);
    let read = dispatch(&store, Change::ClaimRead(before.due()), 0);
    let after_read = project(&store, settle(&read, observed(&before, "other")), 12);
    assert_eq!(after_read.control_version, before.control_version);
    assert!(after_read.observation_seq > before.observation_seq);
    noop(&store, Change::ClaimRead(before.due()), 60_000);
    let stopped = project(&store, control(&before, "stop", Command::Revoke), 60_001);
    assert_eq!(stopped.phase(), Phase::Revoked);
    assert_eq!(stopped.observation_seq, after_read.observation_seq);
    assert_eq!(stopped.control_version, before.control_version + 1);
    noop(&store, Change::ClaimRead(after_read.due()), 60_002);
    noop(&store, Change::ClaimRead(stopped.due()), 60_002);
    assert!(store.due(END, 3).unwrap().is_empty());
}

#[test]
fn last_read_can_send() {
    let (_dir, store) = database();
    let row = candidate(&store, 1);
    let (remaining_reads, remaining_sends) = (row.remaining_reads(), row.remaining_sends());
    assert_eq!((remaining_reads, remaining_sends), (0, 1));
    assert_eq!(row.phase(), Phase::Candidate);
    assert_eq!(store.due(1, 1).unwrap(), [row.due()]);
    let send = dispatch(&store, Change::ClaimSend(row.due()), END - 1);
    let current = store.get(&row.id).unwrap();
    assert_eq!(
        (current.phase(), current.delivery()),
        (Phase::Sending, Delivery::Sending)
    );
    assert_eq!(current.remaining_sends(), 0);
    let done = project(
        &store,
        settle(&send, Settlement::Send(SendResult::Delivered)),
        END,
    );
    assert_eq!(done.delivery(), Delivery::Delivered);
    noop(&store, Change::ClaimSend(row.due()), END);
}

#[test]
fn last_miss_pauses_and_deadline_excludes_even_a_valid_candidate() {
    let (_dir, store) = database();
    let row = create(&store, 1);
    let read = dispatch(&store, Change::ClaimRead(row.due()), 0);
    let empty = project(&store, settle(&read, observed(&row, "other")), 5);
    assert_eq!(
        (empty.phase(), empty.reason()),
        (Phase::Paused, Some(Reason::BudgetExhausted))
    );
    assert!(store
        .apply(
            control(&empty, "resume", Command::Resume(binding("alice", 2))),
            6
        )
        .is_err());
    assert!(store.due(END - 1, 1).unwrap().is_empty());
    assert_eq!(store.due(END, 1).unwrap(), [empty.due()]);
    assert_eq!(
        project(&store, Change::Retire(empty.due()), END).phase(),
        Phase::Expired
    );
    let (_dir, store) = database();
    let hit = candidate(&store, 1);
    noop(&store, Change::ClaimSend(hit.due()), END);
    assert_eq!(store.get(&hit.id).unwrap().remaining_sends(), 1);
}

#[test]
fn operation_ids_bind_content_and_principal_across_restart() {
    let (dir, store) = database();
    let row = create(&store, 12);
    drop(store);
    let store = Store::open(&dir.path().join("tasks.db")).unwrap();
    assert_eq!(
        project(&store, confirm("create", "alice", "A", 12), 11).id,
        row.id
    );
    assert!(matches!(
        store.apply(confirm("create", "alice", "B", 12), 0),
        Err(DelegationError::Conflict)
    ));
    let second = project(&store, confirm("B", "alice", "B", 12), 0);
    let other = project(&store, confirm("create", "bob", "B", 12), 0);
    assert_ne!(second.id, row.id);
    assert_ne!(other.id, row.id);
    assert_eq!(store.list("alice").unwrap().len(), 2);
    assert_eq!(store.list("bob").unwrap().len(), 1);
    assert_eq!(store.due(1, 2).unwrap().len(), 2);
    assert!(store.due(1, 0).unwrap().is_empty());
    assert_eq!(
        store
            .lookup("alice", &OperationId("create".into()))
            .unwrap(),
        Some(row.id)
    );
    assert!(store
        .apply(control(&other, "steal", Command::Revoke), 2)
        .is_err());
    let attempt = dispatch(&store, Change::ClaimRead(second.due()), 0);
    assert!(matches!(
        store.apply(
            settle(&attempt, observed(&create(&store, 12), "unit-test")),
            1
        ),
        Err(DelegationError::ScopeMismatch)
    ));
    assert_eq!(store.get(&second.id).unwrap().phase(), Phase::Reading);
}

#[test]
fn pause_fences_inflight_reads_and_old_resume() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let read = dispatch(&store, Change::ClaimRead(row.due()), 0);
    let paused = project(
        &store,
        control(&row, "pause", Command::Pause(Reason::Paused)),
        1,
    );
    let resume = |op| control(&paused, op, Command::Resume(binding("alice", 2)));
    assert!(store.apply(resume("resume"), 2).is_err());
    let late = project(&store, settle(&read, observed(&row, "unit-test")), 3);
    assert!(late.progress.observation.is_none());
    assert_eq!(late.phase(), Phase::Paused);
    noop(&store, Change::ClaimSend(late.due()), 4);
    let active = project(&store, resume("resume"), 5);
    assert_eq!(active.phase(), Phase::Waiting);
    assert_eq!(active.binding, binding("alice", 2));
    assert_eq!(active.remaining_reads(), 11);
    noop(&store, Change::ClaimRead(active.due()), 59_999);
    let paused_again = project(
        &store,
        control(&active, "p2", Command::Pause(Reason::Paused)),
        60_000,
    );
    assert!(matches!(
        store.apply(resume("stale"), 60_001),
        Err(DelegationError::Conflict)
    ));
    assert_eq!(
        project(&store, resume("resume"), 60_002).phase(),
        Phase::Paused
    );
    noop(&store, Change::ClaimRead(active.due()), 60_002);
    assert_eq!(
        store.get(&row.id).unwrap().control_version,
        paused_again.control_version
    );
}

#[test]
fn restart_loses_candidate_and_read_but_never_refunds() {
    let (dir, store) = database();
    let hit = candidate(&store, 12);
    let second = project(&store, confirm("second", "alice", "A", 12), 0);
    let read = claim(&store, Change::ClaimRead(second.due()), 0);
    drop(store);
    let store = Store::open(&dir.path().join("tasks.db")).unwrap();
    for row in [hit, second] {
        let due = store.get(&row.id).unwrap().due();
        let recovered = project(&store, Change::Recover(due.clone()), 10);
        assert_eq!(recovered.phase(), Phase::Waiting);
        assert_eq!(recovered.remaining_reads(), 11);
        assert_eq!(recovered.progress.next_read, Some(60_000));
        assert_eq!(recovered.progress.gap.unwrap().reason, Reason::Restarted);
        noop(&store, Change::Recover(due.clone()), 11);
        noop(&store, Change::ClaimSend(due), 11);
        if read.delegation_id == row.id {
            noop(&store, settle(&read, observed(&row, "unit-test")), 11);
        }
    }
    assert!(store.due(59_999, 2).unwrap().is_empty());
    assert_eq!(store.due(60_000, 2).unwrap().len(), 2);
}

#[test]
fn restart_marks_only_missed_read_times_and_never_catches_up() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let first = dispatch(&store, Change::ClaimRead(row.due()), 0);
    let waiting = project(&store, settle(&first, observed(&row, "other")), 3);
    for now in [59_999, 60_000] {
        noop(&store, Change::Recover(waiting.due()), now);
    }
    let recovered = project(&store, Change::Recover(waiting.due()), 180_001);
    assert_eq!(recovered.phase(), Phase::Waiting);
    assert_eq!(recovered.control_version, waiting.control_version);
    assert_eq!(recovered.progress.observation, waiting.progress.observation);
    assert_eq!(recovered.remaining_reads(), 11);
    assert_eq!(recovered.progress.next_read, Some(60_000));
    let gap = recovered.progress.gap.as_ref().unwrap();
    assert_eq!(
        (gap.reason, gap.start, gap.end),
        (Reason::Restarted, 60_000, None)
    );
    noop(&store, Change::Recover(recovered.due()), 180_002);
    let next = dispatch(&store, Change::ClaimRead(recovered.due()), 180_002);
    let current = project(&store, settle(&next, observed(&row, "other")), 180_003);
    assert_eq!(current.progress.next_read, Some(240_002));
    assert_eq!(current.progress.gap.unwrap().end, Some(180_003));
    assert_eq!(store.attempts(&row.id).unwrap().len(), 2);
}

#[test]
fn restart_crossing_deadline_preserves_the_gap_until_an_actual_observation() {
    for limited in [false, true] {
        let (_dir, store) = database();
        let row = create(&store, 12);
        let first = dispatch(&store, Change::ClaimRead(row.due()), 0);
        let outcome = if limited {
            Settlement::Retry {
                reason: Reason::RateLimited,
                retry_at: None,
            }
        } else {
            observed(&row, "other")
        };
        let waiting = project(&store, settle(&first, outcome), 3);
        let expired = project(&store, Change::Recover(waiting.due()), END + 1);
        assert_eq!(expired.phase(), Phase::Expired);
        assert_eq!(expired.control_version, waiting.control_version);
        assert_eq!(expired.remaining_reads(), 11);
        assert_eq!(expired.progress.observation, waiting.progress.observation);
        let gap = expired.progress.gap.as_ref().unwrap();
        let expected = if limited {
            (Reason::RateLimited, 0)
        } else {
            (Reason::Restarted, 60_000)
        };
        assert_eq!((gap.reason, gap.start), expected);
        assert_eq!(gap.end, None);
        noop(&store, Change::Recover(expired.due()), END + 2);
        noop(&store, Change::ClaimRead(expired.due()), END + 2);
        assert_eq!(store.attempts(&row.id).unwrap().len(), 1);
    }
}

#[test]
fn retry_after_preserves_fact_and_gap_through_pause() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let first = dispatch(&store, Change::ClaimRead(row.due()), 0);
    let ok = project(&store, settle(&first, observed(&row, "other")), 3);
    let second = dispatch(&store, Change::ClaimRead(ok.due()), 60_000);
    let error = project(
        &store,
        settle(
            &second,
            Settlement::Retry {
                reason: Reason::RateLimited,
                retry_at: Some(300_000),
            },
        ),
        60_010,
    );
    assert_eq!(error.progress.observation, ok.progress.observation);
    let paused = project(
        &store,
        control(&error, "p", Command::Pause(Reason::Paused)),
        61_000,
    );
    let resumed = project(
        &store,
        control(&paused, "r", Command::Resume(binding("alice", 1))),
        62_000,
    );
    noop(&store, Change::ClaimRead(resumed.due()), 299_999);
    let third = dispatch(&store, Change::ClaimRead(resumed.due()), 300_000);
    let current = project(&store, settle(&third, observed(&row, "unit-test")), 300_001);
    assert_eq!(current.progress.next_read, Some(360_000));
    assert_eq!(current.progress.gap.unwrap().end, Some(300_001));
    noop(&store, settle(&first, observed(&row, "other")), 300_002);
    assert_eq!(store.get(&row.id).unwrap().phase(), Phase::Candidate);
}

#[test]
fn revoked_send_recovers_once_and_only_matching_receipt_can_resolve_unknown() {
    let (dir, store) = database();
    let row = candidate(&store, 1);
    let send = claim(&store, Change::ClaimSend(row.due()), 2);
    project(&store, Change::Dispatched(send.clone()), 3);
    project(&store, control(&row, "stop", Command::Revoke), 4);
    noop(&store, Change::Cleanup, MONTH + 4);
    assert_eq!(store.get(&row.id).unwrap().delivery(), Delivery::Sending);
    drop(store);
    for _ in 0..2 {
        let store = Store::open(&dir.path().join("tasks.db")).unwrap();
        let due = store.get(&row.id).unwrap().due();
        store.apply(Change::Recover(due), 5).unwrap();
        let recovered = store.get(&row.id).unwrap();
        assert_eq!(
            (recovered.phase(), recovered.delivery()),
            (Phase::Revoked, Delivery::Unknown)
        );
        noop(&store, Change::ClaimSend(recovered.due()), 6);
        assert_eq!(recovered.remaining_sends(), 0);
        assert!(store.due(END, 10).unwrap().is_empty());
    }
    let store = Store::open(&dir.path().join("tasks.db")).unwrap();
    noop(
        &store,
        Change::Settle {
            id: row.id.clone(),
            attempt: AttemptId("wrong".into()),
            result: Settlement::Send(SendResult::Delivered),
        },
        7,
    );
    let receipt = || settle(&send, Settlement::Send(SendResult::Delivered));
    let final_row = project(&store, receipt(), 8);
    assert_eq!(
        (final_row.phase(), final_row.delivery()),
        (Phase::Revoked, Delivery::Delivered)
    );
    noop(&store, receipt(), 9);
    noop(
        &store,
        settle(&send, Settlement::Send(SendResult::Rejected)),
        10,
    );
    assert_eq!(store.get(&row.id).unwrap().delivery(), Delivery::Delivered);
    assert!(
        store
            .get(&row.id)
            .unwrap()
            .latest
            .unwrap()
            .conflicting_receipt
    );
}

#[test]
fn send_is_never_reissued_after_a_definite_or_uncertain_result() {
    for (result, delivery) in [
        (
            Settlement::NotDispatched(Reason::Forbidden),
            Delivery::NotSent,
        ),
        (Settlement::Send(SendResult::Rejected), Delivery::Rejected),
        (Settlement::Send(SendResult::Unknown), Delivery::Unknown),
    ] {
        let (_dir, store) = database();
        let row = candidate(&store, 12);
        let send = claim(&store, Change::ClaimSend(row.due()), 2);
        if delivery != Delivery::NotSent {
            project(&store, Change::Dispatched(send.clone()), 2);
        }
        let done = project(&store, settle(&send, result), 3);
        assert_eq!(
            (done.phase(), done.delivery()),
            (Phase::Completed, delivery)
        );
        noop(&store, Change::ClaimRead(done.due()), 60_001);
        noop(&store, Change::ClaimSend(done.due()), 60_001);
        noop(&store, Change::Recover(done.due()), 60_002);
    }
}

#[test]
fn stop_before_dispatch_and_after_dispatch_are_distinct() {
    let (_dir, store) = database();
    let row = candidate(&store, 12);
    let send = claim(&store, Change::ClaimSend(row.due()), 2);
    project(
        &store,
        control(&row, "pause", Command::Pause(Reason::Paused)),
        3,
    );
    noop(&store, Change::Dispatched(send.clone()), 4);
    let stopped = project(
        &store,
        settle(&send, Settlement::NotDispatched(Reason::Paused)),
        5,
    );
    assert_eq!(
        (stopped.phase(), stopped.delivery()),
        (Phase::Paused, Delivery::NotSent)
    );
    assert!(store
        .apply(
            control(&stopped, "resume", Command::Resume(binding("alice", 1))),
            6
        )
        .is_err());
    let (_dir, store) = database();
    let row = candidate(&store, 12);
    let send = claim(&store, Change::ClaimSend(row.due()), 2);
    project(&store, Change::Dispatched(send.clone()), 3);
    noop(
        &store,
        settle(&send, Settlement::NotDispatched(Reason::Paused)),
        4,
    );
    assert_eq!(store.get(&row.id).unwrap().delivery(), Delivery::Sending);
}

#[test]
fn expired_recovery_and_cleanup_leave_only_replay_protection() {
    let (_dir, store) = database();
    let row = candidate(&store, 1);
    let send = claim(&store, Change::ClaimSend(row.due()), 2);
    let expired = project(
        &store,
        Change::Recover(store.get(&row.id).unwrap().due()),
        END,
    );
    assert_eq!(
        (expired.phase(), expired.delivery()),
        (Phase::Expired, Delivery::Unknown)
    );
    noop(&store, Change::Cleanup, END + MONTH - 1);
    assert!(store.get(&row.id).is_ok());
    noop(&store, Change::Cleanup, END + MONTH);
    assert!(matches!(store.get(&row.id), Err(DelegationError::NotFound)));
    assert!(store.attempts(&row.id).unwrap().is_empty());
    assert_eq!(
        store
            .lookup("alice", &OperationId("create".into()))
            .unwrap(),
        Some(row.id.clone())
    );
    assert!(store.apply(confirm("create", "alice", "A", 1), 0).is_err());
    noop(
        &store,
        settle(&send, Settlement::Send(SendResult::Delivered)),
        END + MONTH,
    );
    noop(&store, Change::ClaimSend(row.due()), 2);
    assert!(store.list("alice").unwrap().is_empty());
}

#[test]
fn unknown_schema_is_rejected_without_reset() {
    let (dir, store) = database();
    drop(store);
    let path = dir.path().join("tasks.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute("UPDATE pr_delegation_schema SET version=99", [])
        .unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(DelegationError::UnsupportedVersion)
    ));
    assert_eq!(
        conn.query_row("SELECT version FROM pr_delegation_schema", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        99
    );
}

#[test]
fn expired_attempt_cannot_dispatch_after_clock_rollback() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let read = claim(&store, Change::ClaimRead(row.due()), 0);
    let due = store.get(&row.id).unwrap().due();
    let expired = project(&store, Change::Retire(due), END);
    assert_eq!(expired.phase(), Phase::Expired);
    noop(&store, Change::Dispatched(read), END - 1);
}

#[test]
fn late_settlement_only_updates_original_attempt() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let read = dispatch(&store, Change::ClaimRead(row.due()), 0);
    let revoked = project(&store, control(&row, "stop", Command::Revoke), 1);
    let late = project(&store, settle(&read, observed(&row, "unit-test")), 2);
    assert_eq!(late.due(), revoked.due());
    assert!(late.progress.observation.is_none());
    assert_eq!(late.latest.unwrap().settled_at, Some(2));
}

#[test]
fn stale_binding_cannot_restore_a_newer_pause() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let paused = project(
        &store,
        control(&row, "pause", Command::Pause(Reason::Paused)),
        1,
    );
    let resumed = project(
        &store,
        control(&paused, "resume", Command::Resume(binding("alice", 3))),
        2,
    );
    let paused = project(
        &store,
        control(&resumed, "again", Command::Pause(Reason::Paused)),
        3,
    );
    assert!(matches!(
        store.apply(
            control(&paused, "stale", Command::Resume(binding("alice", 1))),
            4
        ),
        Err(DelegationError::ScopeMismatch)
    ));
}

#[test]
fn admission_alone_cannot_produce_a_fact_or_receipt() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let read = claim(&store, Change::ClaimRead(row.due()), 0);
    noop(&store, settle(&read, observed(&row, "unit-test")), 1);
    assert!(store.get(&row.id).unwrap().progress.observation.is_none());
    project(&store, Change::Dispatched(read.clone()), 2);
    let hit = project(&store, settle(&read, observed(&row, "unit-test")), 3);
    let send = claim(&store, Change::ClaimSend(hit.due()), 4);
    for result in [
        SendResult::Delivered,
        SendResult::Rejected,
        SendResult::Unknown,
    ] {
        noop(&store, settle(&send, Settlement::Send(result)), 5);
    }
    let recovered = project(
        &store,
        Change::Recover(store.get(&row.id).unwrap().due()),
        6,
    );
    assert_eq!(recovered.delivery(), Delivery::Unknown);
    noop(
        &store,
        settle(&send, Settlement::Send(SendResult::Delivered)),
        7,
    );
}

#[test]
fn admission_alone_cannot_confirm_delivery() {
    let (_dir, store) = database();
    let hit = candidate(&store, 12);
    let send = claim(&store, Change::ClaimSend(hit.due()), 2);
    noop(
        &store,
        settle(&send, Settlement::Send(SendResult::Delivered)),
        3,
    );
    assert_eq!(store.get(&hit.id).unwrap().delivery(), Delivery::Sending);
}

#[test]
fn read_settlement_before_dispatch_time_pauses_without_replacing_a_fact() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let first = dispatch(&store, Change::ClaimRead(row.due()), 0);
    let before = project(&store, settle(&first, observed(&row, "other")), 1);
    let next = claim(&store, Change::ClaimRead(before.due()), 60_000);
    project(&store, Change::Dispatched(next.clone()), 60_010);
    let after = project(&store, settle(&next, observed(&row, "unit-test")), 60_009);
    assert_eq!(
        (after.phase(), after.reason()),
        (Phase::Paused, Some(Reason::ClockRollback))
    );
    assert_eq!(after.progress.observation, before.progress.observation);
    noop(&store, Change::ClaimSend(after.due()), 60_011);
}

fn resume_after_rate_limit_during_rollback(store: &Store, user_paused: bool, retry_at: i64) -> Row {
    let row = create(store, 12);
    let first = dispatch(store, Change::ClaimRead(row.due()), 0);
    let before = project(store, settle(&first, observed(&row, "other")), 1);
    let read = dispatch(store, Change::ClaimRead(before.due()), 60_010);
    let reason = if user_paused {
        project(
            store,
            control(&before, "pause", Command::Pause(Reason::Paused)),
            60_011,
        );
        Reason::Paused
    } else {
        Reason::ClockRollback
    };
    let paused = project(
        store,
        settle(
            &read,
            Settlement::Retry {
                reason: Reason::RateLimited,
                retry_at: Some(retry_at),
            },
        ),
        60_009,
    );
    assert_eq!(
        (paused.phase(), paused.reason()),
        (Phase::Paused, Some(reason))
    );
    assert_eq!(paused.progress.gap.as_ref().unwrap().reason, reason);
    assert_eq!(paused.progress.observation, before.progress.observation);
    project(
        store,
        control(&paused, "resume", Command::Resume(binding("alice", 2))),
        60_100,
    )
}

#[test]
fn rollback_preserves_retry_after_and_counts_consecutive_limits() {
    let (_dir, store) = database();
    let active = resume_after_rate_limit_during_rollback(&store, false, 300_000);
    noop(&store, Change::ClaimRead(active.due()), 299_999);
    let read = dispatch(&store, Change::ClaimRead(active.due()), 300_000);
    let limited = project(
        &store,
        settle(
            &read,
            Settlement::Retry {
                reason: Reason::RateLimited,
                retry_at: Some(310_000),
            },
        ),
        300_001,
    );
    noop(&store, Change::ClaimRead(limited.due()), 539_999);
    claim(&store, Change::ClaimRead(limited.due()), 540_000);
}

#[test]
fn user_pause_during_rollback_preserves_retry_after() {
    let (_dir, store) = database();
    let active = resume_after_rate_limit_during_rollback(&store, true, 300_000);
    noop(&store, Change::ClaimRead(active.due()), 299_999);
    claim(&store, Change::ClaimRead(active.due()), 300_000);
}

#[test]
fn rollback_with_retry_after_beyond_deadline_only_allows_expiry() {
    for user_paused in [false, true] {
        let (_dir, store) = database();
        let active = resume_after_rate_limit_during_rollback(&store, user_paused, END + 1);
        assert_eq!(active.progress.next_read, None);
        assert!(store.due(END - 1, 1).unwrap().is_empty());
        noop(&store, Change::ClaimRead(active.due()), END - 1);
        assert_eq!(store.due(END, 1).unwrap(), [active.due()]);
        let retired = project(&store, Change::Retire(active.due()), END);
        assert_eq!(retired.phase(), Phase::Expired);
    }
}

#[test]
fn timed_out_read_cannot_supersede_the_next_read() {
    let (_dir, store) = database();
    let row = create(&store, 12);
    let first = dispatch(&store, Change::ClaimRead(row.due()), 0);
    let timeout = project(
        &store,
        settle(
            &first,
            Settlement::Retry {
                reason: Reason::Disconnected,
                retry_at: None,
            },
        ),
        10,
    );
    let next = dispatch(&store, Change::ClaimRead(timeout.due()), 120_000);
    noop(&store, settle(&first, observed(&row, "unit-test")), 120_001);
    let after = project(&store, settle(&next, observed(&row, "other")), 120_002);
    assert_eq!(after.phase(), Phase::Waiting);
    assert_eq!(after.progress.observation.unwrap().observed_at, 120_002);
}

#[tokio::test]
async fn cron_and_loop_survive() {
    use crate::looping::{Cadence, LoopRegistry, LoopState, LoopStore};
    use crate::scope::{with_scope, ScopeAttribution};
    use crate::tasks::cron::{
        config::{CronConfig, CronJob, ScheduleKind},
        store::CronStore,
    };
    let dir = tempdir().unwrap();
    let path = dir.path().join("tasks.db");
    let config = CronConfig {
        db_path: path.to_str().unwrap().into(),
        ..Default::default()
    };
    let mut cron = CronStore::load(path.clone()).unwrap();
    let job = with_scope(Some(ScopeAttribution::personal("cron-owner")), async {
        let mut job = CronJob::new(
            "existing",
            "agent-1",
            "prompt",
            ScheduleKind::Every {
                every_ms: 60_000,
                anchor_ms: None,
            },
        );
        job.stamp_current_scope();
        job
    })
    .await;
    let expected = serde_json::to_value(&job).unwrap();
    cron.add_job(job);
    let loops = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
    let original = loops
        .try_put(
            LoopState::new("S", "prompt", Cadence::Fixed { interval_ms: 1000 }, 0),
            None,
        )
        .unwrap()
        .unwrap();
    let store = Store::from_config(&config).unwrap();
    let row = candidate(&store, 1);
    cron.persist().unwrap();
    drop((cron, store, loops));
    let store = Store::open(&path).unwrap();
    assert_eq!(store.get(&row.id).unwrap().phase(), Phase::Candidate);
    project(&store, control(&row, "stop", Command::Revoke), 2);
    noop(&store, Change::Cleanup, MONTH + 2);
    let cron = CronStore::load(path.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(cron.jobs()).unwrap(),
        json!([expected])
    );
    let persisted = &cron.jobs()[0];
    assert_eq!(persisted.owner_user_id.as_deref(), Some("cron-owner"));
    assert_eq!(persisted.scope_id.as_deref(), Some("personal:cron-owner"));
    let loops = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
    assert_eq!(loops.read("S").unwrap(), Some(original));
}

#[test]
fn pr_delegation_changed_tracks_only_committed_visible_transitions() {
    use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
    let (_dir, store) = database();
    let bus = std::sync::Arc::new(GatewayEventBus::new());
    let mut frames = bus.subscribe();
    store.bind_change_events(&bus).unwrap();
    let mut refresh = || {
        let event: TopicEvent = serde_json::from_str(&frames.try_recv().unwrap()).unwrap();
        assert_eq!(event.topic, "pr.delegation.changed");
        assert_eq!(event.data, json!({"owner_user_id":"alice"}));
        assert!(frames.is_empty());
    };
    let row = create(&store, 3);
    refresh();
    create(&store, 3);
    assert!(store.apply(confirm("create", "alice", "A", 2), 0).is_err());
    let paused = project(
        &store,
        control(&row, "p", Command::Pause(Reason::Paused)),
        0,
    );
    refresh();
    project(
        &store,
        control(&row, "p", Command::Pause(Reason::Paused)),
        0,
    );
    let active = project(
        &store,
        control(&paused, "r", Command::Resume(binding("alice", 2))),
        0,
    );
    refresh();
    let read = claim(&store, Change::ClaimRead(active.due()), 0);
    refresh();
    noop(&store, Change::ClaimRead(active.due()), 0);
    project(&store, Change::Dispatched(read.clone()), 0);
    let hit = project(&store, settle(&read, observed(&active, "unit-test")), 1);
    refresh();
    let send = dispatch(&store, Change::ClaimSend(hit.due()), 2);
    refresh();
    let sending = store.get(&row.id).unwrap();
    let recovered = project(&store, Change::Recover(sending.due()), 3);
    assert_eq!(recovered.delivery(), Delivery::Unknown);
    refresh();
    noop(&store, Change::Recover(sending.due()), 3);
    project(
        &store,
        settle(&send, Settlement::Send(SendResult::Delivered)),
        3,
    );
    refresh();
    noop(
        &store,
        settle(&send, Settlement::Send(SendResult::Delivered)),
        3,
    );
    let another = project(&store, confirm("next", "alice", "A", 1), 4);
    refresh();
    project(&store, control(&another, "stop", Command::Revoke), 4);
    refresh();
    store.connect().unwrap().execute_batch("CREATE TRIGGER fail_commit BEFORE INSERT ON pr_delegation_operations BEGIN SELECT RAISE(ABORT, 'rollback'); END;").unwrap();
    assert!(store.apply(confirm("bad", "alice", "A", 1), 5).is_err());
    assert!(frames.is_empty());
    noop(&store, Change::Cleanup, MONTH * 12);
    let event: TopicEvent = serde_json::from_str(&frames.try_recv().unwrap()).unwrap();
    assert_eq!(event.data, json!({"owner_user_id":"alice"}));
    assert!(frames.is_empty());
    assert!(store.list("alice").unwrap().is_empty());
}
