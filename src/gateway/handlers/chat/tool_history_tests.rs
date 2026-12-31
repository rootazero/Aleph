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
