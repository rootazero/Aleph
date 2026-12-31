use super::*;
use crate::session::events::{RunOutcome, SessionEventRecord};
use crate::session::store::RecoveryEvents;
use crate::session::tool_execution::{
    ToolExecutionAttempt, ToolExecutionInputEvidence, ToolExecutionKey, ToolExecutionSettlement,
};
use uuid::Uuid;

const SESSION: &str = "agent:alice:main";
const FIRST: u64 = 9_007_199_254_740_992;

fn start(run: &str) -> SessionEvent {
    SessionEvent::RunStarted {
        workspace_evidence: None,
        run_id: run.into(),
        at: 1,
        project_root: None,
        envelope: None,
        telecom_provenance: Default::default(),
    }
}

fn execution(run: &str, call: &str) -> Vec<SessionEvent> {
    let turn_id = Uuid::new_v4();
    let attempt_id = Uuid::new_v4();
    let key = ToolExecutionKey {
        turn_id,
        call_id: call.into(),
    };
    vec![
        start(run),
        SessionEvent::ToolCallRequested {
            turn_id,
            call_id: call.into(),
            name: "file_edit".into(),
            input: serde_json::json!({}),
            identity: None,
            at: 2,
        },
        SessionEvent::ToolExecutionTracked {
            key: key.clone(),
            parent: None,
            operation_owner_user_id: None,
            at: 2,
        },
        SessionEvent::ToolExecutionAdmitted {
            key: key.clone(),
            attempt: ToolExecutionAttempt {
                attempt_id,
                target: crate::capability::descriptor::CapabilityId {
                    namespace: "aleph/tools".into(),
                    name: "file_edit".into(),
                },
                input: ToolExecutionInputEvidence::Withheld,
                owner_generation: Some(1),
                replay: None,
            },
            at: 3,
        },
        SessionEvent::ToolExecutionSettled {
            key,
            attempt_id,
            settlement: ToolExecutionSettlement::Succeeded,
            at: 4,
        },
        SessionEvent::ToolResult {
            turn_id,
            call_id: call.into(),
            output: ToolOutput {
                value: serde_json::json!({}),
                metadata: Default::default(),
            },
            at: 5,
        },
    ]
}

fn snapshot(events: Vec<SessionEvent>) -> RecoveryEvents {
    RecoveryEvents {
        events: events
            .into_iter()
            .enumerate()
            .map(|(i, event)| SessionEventRecord {
                seq: FIRST + i as u64,
                event,
                created_at_ms: 0,
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn repaired_delivery_and_request_share_exact_session_row_across_pages() {
    let mut events = execution("original", "call");
    events.insert(
        5,
        SessionEvent::RunFinished {
            run_id: "original".into(),
            outcome: RunOutcome::Errored,
            at: 4,
        },
    );
    events.insert(6, start("repair"));
    let log = snapshot(events);
    for seq in [FIRST + 1, FIRST + 7] {
        let page = history_tool_calls(SESSION, &log, &HashSet::from([seq]));
        assert_eq!(page[&seq].run_id, "original");
        assert_eq!(
            serde_json::to_value(&page[&seq]).unwrap()["request_row_id"],
            "agent:alice:main:9007199254740993"
        );
        assert_eq!(page[&seq].status, HistoryToolStatus::Succeeded);
    }
}

#[test]
fn distinct_runs_keep_same_call_separate_and_real_failure_is_addressable() {
    let mut events = execution("one", "call");
    let SessionEvent::ToolExecutionSettled {
        settlement, key, ..
    } = &mut events[4]
    else {
        unreachable!()
    };
    *settlement = ToolExecutionSettlement::Failed;
    let turn_id = key.turn_id;
    events[5] = SessionEvent::ToolError {
        turn_id,
        call_id: "call".into(),
        error: "failed".into(),
        delivery_unavailable: false,
        at: 5,
    };
    events.extend(execution("two", "call"));
    let page = history_tool_calls(
        SESSION,
        &snapshot(events),
        &HashSet::from([FIRST + 5, FIRST + 11]),
    );
    assert_eq!(page[&(FIRST + 5)].status, HistoryToolStatus::Failed);
    for i in [5, 11] {
        assert_eq!(
            page[&(FIRST + i)].request_row_id,
            Some(crate::session::projection::row_id(SESSION, FIRST + i - 4))
        );
    }
}

fn unanchored(events: Vec<SessionEvent>) {
    let log = snapshot(events);
    let rows = log.events.iter().map(|r| r.seq).collect();
    for call in history_tool_calls(SESSION, &log, &rows).values() {
        assert!(serde_json::to_value(call)
            .unwrap()
            .get("request_row_id")
            .is_none());
    }
}

#[test]
fn ambiguous_incomplete_and_out_of_order_calls_have_no_anchor() {
    let good = execution("run", "call");
    for index in [1, 5] {
        let mut duplicate = good.clone();
        duplicate.push(good[index].clone());
        unanchored(duplicate);
    }
    let mut collision = good.clone();
    collision.extend(execution("run", "call"));
    unanchored(collision);
    for i in 0..6 {
        let mut missing = good.clone();
        missing.remove(i);
        unanchored(missing);
    }
    let mut early = good.clone();
    early.swap(4, 5);
    unanchored(early);
    unanchored(execution("bad run", "call"));
    unanchored(execution("run", "bad call"));
    unanchored(execution("run", ""));
    let mut child = good.clone();
    if let SessionEvent::ToolExecutionTracked { parent, key, .. } = &mut child[2] {
        *parent = Some(ToolExecutionKey {
            turn_id: key.turn_id,
            call_id: "parent".into(),
        });
    }
    unanchored(child);
    let mut wrong = good.clone();
    if let SessionEvent::ToolExecutionAdmitted { attempt, .. } = &mut wrong[3] {
        attempt.target.name = "another".into();
    }
    unanchored(wrong);
    for outcome in [
        ToolExecutionSettlement::OutcomeUnknown,
        ToolExecutionSettlement::Cancelled,
        ToolExecutionSettlement::AuthorizationRefusedBeforeEntry,
    ] {
        let mut unknown = good.clone();
        if let SessionEvent::ToolExecutionSettled { settlement, .. } = &mut unknown[4] {
            *settlement = outcome;
        }
        unanchored(unknown);
    }
    let mut contradictory = good.clone();
    if let SessionEvent::ToolExecutionSettled { settlement, .. } = &mut contradictory[4] {
        *settlement = ToolExecutionSettlement::Failed;
    }
    unanchored(contradictory);
    let mut incomplete = good.clone();
    if let SessionEvent::ToolExecutionAdmitted { attempt, .. } = &mut incomplete[3] {
        attempt.owner_generation = None;
    }
    unanchored(incomplete);
    let mut unavailable = good;
    if let SessionEvent::ToolExecutionSettled { settlement, .. } = &mut unavailable[4] {
        *settlement = ToolExecutionSettlement::Failed;
    }
    let SessionEvent::ToolResult { turn_id, .. } = unavailable[5] else {
        unreachable!()
    };
    unavailable[5] = SessionEvent::ToolError {
        turn_id,
        call_id: "call".into(),
        error: "unavailable".into(),
        delivery_unavailable: true,
        at: 5,
    };
    unanchored(unavailable);
}

#[test]
fn malformed_sequences_do_not_alias_another_request() {
    let mut log = snapshot(execution("run", "call"));
    log.events[5].seq = FIRST + 1;
    let page = history_tool_calls(SESSION, &log, &HashSet::from([FIRST + 1]));
    assert!(page[&(FIRST + 1)].request_row_id.is_none());
}

#[test]
fn omitted_history_presentation_does_not_expose_a_request_anchor() {
    let mut events = execution("run", "call");
    let SessionEvent::ToolResult { output, .. } = &mut events[5] else {
        unreachable!()
    };
    output.metadata.presentation = Some(aleph_protocol::Presentation::FileChanges {
        changes: vec![
            aleph_protocol::FileChange {
                path: "a.rs".into(),
                kind: aleph_protocol::FileChangeKind::Modified,
                hunks: vec![],
                added: 1,
                removed: 1,
                versions: None,
                unavailable: None,
            };
            512
        ],
    });
    let page = history_tool_calls(SESSION, &snapshot(events), &HashSet::from([FIRST + 1]));
    let call = &page[&(FIRST + 1)];
    assert!(call.delivery_missing);
    assert!(call.presentation.is_none());
    assert!(call.request_row_id.is_none());
}

fn assert_history_pages(log: &RecoveryEvents, status: HistoryToolStatus, anchored: bool) {
    let delivery = log
        .events
        .iter()
        .find(|row| matches!(row.event, SessionEvent::ToolResult { .. }))
        .unwrap();
    for seq in [FIRST + 1, delivery.seq] {
        let page = history_tool_calls(SESSION, log, &HashSet::from([seq]));
        let card = &page[&seq];
        assert_eq!(card.status, status);
        assert_eq!(card.request_row_id.is_some(), anchored, "row {seq}");
    }
}

#[test]
fn history_gap_preserves_both_cards_without_request_anchors() {
    let mut log = snapshot(execution("run", "call"));
    log.history_gap = true;
    assert_history_pages(&log, HistoryToolStatus::Succeeded, false);
}

fn approval_history(
    park: Option<usize>,
    approval: usize,
    by: crate::session::events::ApprovalSource,
) -> RecoveryEvents {
    let mut events = execution("run", "call");
    let SessionEvent::ToolCallRequested { turn_id, .. } = events[1] else {
        unreachable!()
    };
    if let Some(index) = park {
        events.insert(
            index,
            SessionEvent::ToolCallParked {
                turn_id,
                call_id: "call".into(),
                reason: crate::session::events::ParkReason::Approval,
            },
        );
    }
    events.insert(
        approval,
        SessionEvent::ToolCallApproved {
            turn_id,
            call_id: "call".into(),
            by,
            at: 3,
        },
    );
    snapshot(events)
}

#[test]
fn approval_before_admission_or_inside_execution_preserves_anchors() {
    use crate::session::events::ApprovalSource::{Trusted, User};
    for log in [
        approval_history(Some(3), 4, User),
        approval_history(Some(4), 5, User),
        approval_history(None, 3, Trusted),
    ] {
        assert_history_pages(&log, HistoryToolStatus::Succeeded, true);
    }
}

#[test]
fn incomplete_or_conflicting_approval_cannot_anchor_history() {
    use crate::session::events::ApprovalSource::{Trusted, User};
    for log in [
        approval_history(None, 3, User),
        approval_history(Some(3), 4, Trusted),
        approval_history(Some(3), 5, User),
        approval_history(Some(5), 6, User),
        approval_history(Some(4), 6, User),
        approval_history(Some(4), 7, User),
        approval_history(None, 5, Trusted),
    ] {
        assert_history_pages(&log, HistoryToolStatus::Succeeded, false);
    }
}

#[test]
fn approval_after_settlement_cannot_anchor_history() {
    let log = approval_history(Some(3), 6, crate::session::events::ApprovalSource::User);
    assert_history_pages(&log, HistoryToolStatus::Succeeded, false);
}

#[test]
fn approval_after_delivery_cannot_anchor_history() {
    let log = approval_history(Some(3), 7, crate::session::events::ApprovalSource::User);
    assert_history_pages(&log, HistoryToolStatus::Succeeded, false);
}

#[test]
fn retired_call_or_turn_suppresses_anchors_on_both_pages() {
    for call in [Some("call"), None] {
        let mut log = snapshot(execution("run", "call"));
        let SessionEvent::ToolCallRequested { turn_id, .. } = log.events[1].event else {
            unreachable!()
        };
        log.retired_tool_executions.retire_for_test(turn_id, call);
        assert_history_pages(&log, HistoryToolStatus::Unknown, false);
    }
}

#[test]
fn repeated_matching_settlement_keeps_history_anchored() {
    let mut events = execution("run", "call");
    events.insert(5, events[4].clone());
    assert_history_pages(&snapshot(events), HistoryToolStatus::Succeeded, true);
}

#[test]
fn repeated_settlement_cannot_repair_late_sandbox_approval() {
    let log = approval_history(Some(4), 6, crate::session::events::ApprovalSource::User);
    let mut events: Vec<_> = log.events.into_iter().map(|row| row.event).collect();
    events.insert(7, events[5].clone());
    assert_history_pages(&snapshot(events), HistoryToolStatus::Succeeded, false);
}

#[derive(Clone, Copy)]
enum ApprovalStep {
    Approval,
    PreHook,
    Clarification,
    Trusted,
    User,
}

fn phased_history(before: &[ApprovalStep], during: &[ApprovalStep]) -> RecoveryEvents {
    use crate::session::events::{ApprovalSource, ParkReason};
    use ApprovalStep::*;
    let mut events = execution("run", "call");
    let SessionEvent::ToolCallRequested { turn_id, .. } = events[1] else {
        unreachable!()
    };
    let park = |reason| SessionEvent::ToolCallParked {
        turn_id,
        call_id: "call".into(),
        reason,
    };
    let approve = |by| SessionEvent::ToolCallApproved {
        turn_id,
        call_id: "call".into(),
        by,
        at: 3,
    };
    let event = |step: &ApprovalStep| match step {
        Approval => park(ParkReason::Approval),
        PreHook => park(ParkReason::PreHook),
        Clarification => park(ParkReason::Clarification),
        Trusted => approve(ApprovalSource::Trusted),
        User => approve(ApprovalSource::User),
    };
    events.splice(4..4, during.iter().map(event));
    events.splice(3..3, before.iter().map(event));
    snapshot(events)
}

#[test]
fn dispatch_rechecks_and_repeated_sandbox_prompts_preserve_anchors() {
    use ApprovalStep::*;
    for before in [
        &[Trusted, Trusted][..],
        &[PreHook, User],
        &[Approval, User, PreHook, User, Approval, User],
    ] {
        let log = phased_history(before, &[Approval, User, Approval, User]);
        assert_history_pages(&log, HistoryToolStatus::Succeeded, true);
    }
}

#[test]
fn dispatch_approvals_after_admission_cannot_anchor_history() {
    use ApprovalStep::*;
    for during in [&[Trusted][..], &[PreHook, User], &[Approval, User, Trusted]] {
        let log = phased_history(&[], during);
        assert_history_pages(&log, HistoryToolStatus::Succeeded, false);
    }
}

#[test]
fn repeated_hook_prompt_cannot_anchor_history() {
    use ApprovalStep::*;
    let log = phased_history(&[PreHook, User, PreHook, User], &[]);
    assert_history_pages(&log, HistoryToolStatus::Succeeded, false);
}

#[test]
fn duplicate_answers_overlapping_waits_and_clarification_never_authorize() {
    use ApprovalStep::*;
    for steps in [
        &[Approval, User, User][..],
        &[Approval, Approval, User],
        &[PreHook, Approval, User],
        &[Clarification, User],
        &[Clarification],
    ] {
        for log in [phased_history(steps, &[]), phased_history(&[], steps)] {
            assert_history_pages(&log, HistoryToolStatus::Succeeded, false);
        }
    }
}

#[test]
fn legacy_delivery_preserves_both_cards_without_anchors() {
    let mut events = execution("run", "call");
    events.drain(2..5);
    assert_history_pages(&snapshot(events), HistoryToolStatus::Unknown, false);
}
