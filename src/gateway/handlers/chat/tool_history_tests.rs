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
        assert!(page[&(FIRST + i)].evidence_revision.is_none());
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
    assert!(call.evidence_revision.is_none());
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
        assert!(card.evidence_revision.is_none());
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

fn check_events(run: &str, result: serde_json::Value) -> Vec<SessionEvent> {
    let mut events = execution(run, "call");
    for event in &mut events {
        match event {
            SessionEvent::ToolCallRequested { name, input, .. } => {
                *name = "code_check".into();
                *input = check_result();
            }
            SessionEvent::ToolExecutionAdmitted { attempt, .. } => {
                attempt.target.name = "code_check".into()
            }
            SessionEvent::ToolResult { output, .. } => {
                output.value = result.clone();
                output.metadata.code_check =
                    crate::tools::result_processing::code_check::summary(&output.value);
                output.value = serde_json::Value::String(output.value.to_string());
                *output = serde_json::from_slice(&serde_json::to_vec(output).unwrap()).unwrap();
            }
            _ => {}
        }
    }
    events
}

#[tokio::test]
async fn code_check_dispatch_keeps_repaired_results_without_check_evidence() {
    use crate::tools::result_processing::{
        capture_scoped_source, carry_result_capture, code_check, with_dispatch_result_source,
    };
    use std::collections::HashSet;

    async fn dispatch(id: &str, raw: &str, mut repaired: HashSet<String>) -> ToolOutput {
        let mut name = raw.to_owned();
        crate::tools::name_repair::repair_for_dispatch(
            id,
            &mut name,
            &["code_check"],
            &mut repaired,
        );
        assert_eq!(name, "code_check");
        let identity = crate::approval::CallIdentity {
            turn_id: Uuid::new_v4(),
            call_id: id.into(),
        };
        let (result, _) =
            with_dispatch_result_source(None, SESSION, id, &name, !repaired.contains(id), async {
                let mut output = tokio::spawn(carry_result_capture(async move {
                    let mut output = ToolOutput {
                        value: check_result(),
                        metadata: Default::default(),
                    };
                    crate::approval::with_call_identity(Some(identity), async {
                        code_check::capture(&output.value);
                    })
                    .await;
                    code_check::attach(&mut output, "code_check", true);
                    output
                }))
                .await
                .unwrap();
                capture_scoped_source(id, &name, &output.value);
                output.value = crate::providers::message::value_as_model_text(&output.value)
                    .into_owned()
                    .into();
                (Ok(output), None)
            })
            .await;
        result.unwrap()
    }
    for alias in ["code.check", "CODE_CHECK", "code_chek"] {
        let (exact, corrected) = tokio::join!(
            dispatch("call", "code_check", HashSet::new()),
            dispatch("call", alias, HashSet::new())
        );
        assert_eq!(corrected.value, exact.value);
        assert!(exact.metadata.code_check.is_some());
        assert!(corrected.metadata.code_check.is_none());
    }
    for markup in [
        r#"<tool_call>{"name":"code_check"}</tool_call><tool_call>{"name":" code_check "}</tool_call>"#,
        "<function=code_check></function><function=code.check></function>",
    ] {
        let (promotion, indices) = crate::tools::text_tool_call::promote_with_repairs(
            markup,
            &HashSet::from(["code_check"]),
        )
        .unwrap();
        assert_eq!(indices, vec![1]);
        let ids = ["first", "second"];
        let repaired: HashSet<_> = indices.into_iter().map(|i| ids[i].to_string()).collect();
        let (exact, corrected) = tokio::join!(
            dispatch(ids[0], &promotion.calls[0].name, repaired.clone()),
            dispatch(ids[1], &promotion.calls[1].name, repaired)
        );
        assert_eq!(corrected.value, exact.value);
        assert!(exact.metadata.code_check.is_some());
        assert!(corrected.metadata.code_check.is_none());
    }
}

#[tokio::test]
async fn check_history_requires_matching_scoped_capture_before_model_delivery() {
    use crate::tools::result_processing::{
        capture_scoped_source, carry_result_capture, code_check, discard_replaced_source,
        with_result_source,
    };
    for mode in [
        "matched",
        "wrong_call",
        "wrong_identity",
        "unscoped",
        "replaced",
        "foreign",
        "alias",
        "forged",
    ] {
        let (result, _) = with_result_source(None, SESSION, "call", "code_check", async {
            let mut output = tokio::spawn(carry_result_capture(async move {
                let mut output = ToolOutput {
                    value: check_result(),
                    metadata: Default::default(),
                };
                output.metadata.code_check = code_check::summary(&output.value);
                if mode != "forged" {
                    let identity = crate::approval::CallIdentity {
                        turn_id: Uuid::new_v4(),
                        call_id: if mode == "wrong_identity" {
                            "other"
                        } else {
                            "call"
                        }
                        .into(),
                    };
                    crate::approval::with_call_identity(Some(identity), async {
                        code_check::capture(&output.value);
                    })
                    .await;
                }
                let name = if mode == "alias" {
                    "code.check"
                } else {
                    "code_check"
                };
                code_check::attach(&mut output, name, mode != "foreign");
                output
            }))
            .await
            .unwrap();
            let call = if mode == "wrong_call" {
                "other"
            } else {
                "call"
            };
            if mode != "unscoped" {
                capture_scoped_source(call, "code_check", &output.value);
            }
            let text = crate::providers::message::value_as_model_text(&output.value).into_owned();
            if mode == "replaced" {
                discard_replaced_source();
                output.value = "replacement".into();
            } else {
                output.value = text.into();
            }
            (Ok(output), None)
        })
        .await;
        let mut events = check_events("one", serde_json::Value::Null);
        let SessionEvent::ToolResult { output, .. } = &mut events[5] else {
            unreachable!()
        };
        *output = serde_json::from_slice(&serde_json::to_vec(&result.unwrap()).unwrap()).unwrap();
        assert!(output.value.is_string());
        let page = history_tool_calls(
            SESSION,
            &snapshot(events),
            &HashSet::from([FIRST + 1, FIRST + 5]),
        );
        for row in page.values() {
            assert_eq!(row.code_check.is_some(), mode == "matched", "{mode}");
        }
        assert_eq!(page.len(), 2);
    }
}

#[test]
fn check_history_does_not_trust_unattested_objects() {
    let mut events = check_events("one", check_result());
    if let SessionEvent::ToolResult { output, .. } = &mut events[5] {
        *output = serde_json::from_value(serde_json::json!({"value":check_result()})).unwrap();
    }
    let page = history_tool_calls(SESSION, &snapshot(events), &HashSet::from([FIRST + 1]));
    assert!(page[&(FIRST + 1)].code_check.is_none());
    assert!(page[&(FIRST + 1)].evidence_revision.is_none());
}

#[test]
fn check_history_drops_copied_or_protected_metadata() {
    use crate::session::events::ToolSourceGap;
    let mut events = check_events("one", check_result());
    let SessionEvent::ToolResult { output, .. } = &mut events[5] else {
        unreachable!()
    };
    assert!(output.value.is_string());
    assert!(output.metadata.code_check.is_some());
    assert!(crate::tools::result_processing::code_check::summary(&output.value).is_none());
    for gap in [
        ToolSourceGap::Protected,
        ToolSourceGap::Duplicate,
        ToolSourceGap::ForkPreview,
        ToolSourceGap::Unavailable,
    ] {
        let mut copy = output.clone();
        copy.metadata.source_gap(gap);
        assert!(copy.metadata.code_check.is_none());
    }
}

#[test]
fn check_history_preserves_nonzero_and_signal_even_if_ok_is_true() {
    for process in [
        serde_json::json!({"status":"exited", "exit_code":1}),
        serde_json::json!({"status":"signaled", "signal":9}),
    ] {
        let mut value = check_result();
        value["execution"]["process"] = process.clone();
        let page = history_tool_calls(
            SESSION,
            &snapshot(check_events("one", value)),
            &HashSet::from([FIRST + 1]),
        );
        let wire = serde_json::to_value(&page[&(FIRST + 1)]).unwrap();
        assert_eq!(wire["code_check"]["execution"]["process"], process);
        assert!(wire["code_check"].get("ok").is_none());
    }
}

fn check_result() -> serde_json::Value {
    serde_json::json!({"command":"private command", "raw_tail":"private tail", "ok":true,
        "error_count":0,"warning_count":1,
        "diagnostics":[{"file":"src/main.rs","line":3,"col":2,"severity":"warning","message":"sk-abcdefghijklmnopqrstuvwxyz123456789012345678"}],
        "execution":{"kind":"test","process":{"status":"exited","exit_code":0},"output_truncated":true,"drain_incomplete":false}})
}

#[test]
fn check_history_binds_request_and_delivery_to_their_own_run() {
    let mut events = check_events("one", check_result());
    let mut other = check_result();
    other["execution"]["process"] = serde_json::json!({"status":"not_run"});
    events.extend(check_events("two", other));
    let log = snapshot(events);
    for (offset, run, status) in [
        (1, "one", "exited"),
        (5, "one", "exited"),
        (7, "two", "not_run"),
        (11, "two", "not_run"),
    ] {
        let seq = FIRST + offset;
        let page = history_tool_calls(SESSION, &log, &HashSet::from([seq]));
        let row = &page[&seq];
        assert_eq!(row.run_id, run);
        let wire = serde_json::to_value(row).unwrap();
        let summary = &wire["code_check"];
        assert_eq!(
            wire["evidence_revision"],
            (FIRST + if run == "one" { 5 } else { 11 }).to_string()
        );
        assert_eq!(summary["execution"]["process"]["status"], status);
        assert_eq!(summary["execution"]["output_truncated"], true);
        assert_eq!(summary["diagnostics"][0]["line"], 3);
        for forbidden in [
            "private", "abcdefgh", "passed", "\"ok\"", "raw_tail", "command",
        ] {
            assert!(!wire.to_string().contains(forbidden));
        }
    }
    assert!(history_tool_calls(SESSION, &log, &HashSet::from([FIRST + 2])).is_empty());
}

#[test]
fn check_history_requires_available_success_and_structured_delivery() {
    let mut gap = snapshot(check_events("one", check_result()));
    gap.history_gap = true;
    let mut denied = check_events("one", check_result());
    if let SessionEvent::ToolExecutionSettled { settlement, .. } = &mut denied[4] {
        *settlement = ToolExecutionSettlement::AuthorizationRefusedBeforeEntry;
    }
    let mut missing = check_events("one", check_result());
    missing.pop();
    let mut wrong_turn = check_events("one", check_result());
    if let SessionEvent::ToolResult { turn_id, .. } = &mut wrong_turn[5] {
        *turn_id = Uuid::new_v4();
    }
    let mut retired = snapshot(check_events("one", check_result()));
    let SessionEvent::ToolCallRequested { turn_id, .. } = retired.events[1].event else {
        unreachable!()
    };
    retired
        .retired_tool_executions
        .retire_for_test(turn_id, Some("call"));
    let mut duplicate = check_events("one", check_result());
    duplicate.push(duplicate[5].clone());
    for log in [
        gap,
        retired,
        snapshot(wrong_turn),
        snapshot(denied),
        snapshot(missing),
        snapshot(duplicate),
        snapshot(check_events("one", check_result().to_string().into())),
        snapshot(check_events("one", serde_json::json!({}))),
    ] {
        let page = history_tool_calls(SESSION, &log, &HashSet::from([FIRST + 1]));
        assert!(serde_json::to_value(&page[&(FIRST + 1)])
            .unwrap()
            .get("evidence_revision")
            .is_none());
        assert!(serde_json::to_value(&page[&(FIRST + 1)])
            .unwrap()
            .get("code_check")
            .is_none());
    }
}

#[test]
fn check_history_bounds_diagnostics_and_keeps_legacy_execution_absent() {
    let mut result = check_result();
    result.as_object_mut().unwrap().remove("execution");
    result["diagnostics"][0]["message"] = "错\n".repeat(2000).into();
    result["diagnostics"] = vec![result["diagnostics"][0].clone(); 50].into();
    let page = history_tool_calls(
        SESSION,
        &snapshot(check_events("one", result)),
        &HashSet::from([FIRST + 1]),
    );
    let wire = serde_json::to_value(&page[&(FIRST + 1)]).unwrap();
    let summary = &wire["code_check"];
    assert!(wire.get("evidence_revision").is_none());
    assert_eq!(summary["truncated"], true);
    assert!(summary.get("execution").is_none());
    let diagnostics = summary["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty() && diagnostics.len() < 8);
    assert!(diagnostics[0]["message"].as_str().unwrap().len() <= 384);
    assert!(summary.to_string().len() <= 4096);
}

#[test]
fn patch_evidence_reuses_masked_presentation_only_with_a_unique_anchor() {
    let mut events = execution("one", "call");
    for event in &mut events {
        match event {
            SessionEvent::ToolCallRequested { name, .. } => *name = "apply_patch".into(),
            SessionEvent::ToolExecutionAdmitted { attempt, .. } => {
                attempt.target.name = "apply_patch".into()
            }
            SessionEvent::ToolResult { output, .. } => {
                output.value = "untrusted model text".into();
                output.metadata.presentation = Some(serde_json::from_value(serde_json::json!({
                    "kind":"file_changes", "changes":[{"path":"src/tool.rs", "kind":"modified", "added":1, "removed":0,
                    "hunks":[{"old_start":1,"new_start":1,"lines":[{"tag":"add","text":"sk-abcdefghijklmnopqrstuvwxyz123456789012345678"}]}]}]
                })).unwrap());
            }
            _ => {}
        }
    }
    let mut log = snapshot(events);
    let rows = HashSet::from([FIRST + 1]);
    let page = history_tool_calls(SESSION, &log, &rows);
    let wire = serde_json::to_string(&page[&(FIRST + 1)]).unwrap();
    assert_eq!(
        serde_json::to_value(&page[&(FIRST + 1)]).unwrap()["evidence_revision"],
        (FIRST + 5).to_string()
    );
    assert_eq!(wire.matches("src/tool.rs").count(), 1);
    assert!(
        !wire.contains("abcdefgh") && !wire.contains("untrusted") && !wire.contains("code_check")
    );
    for gap in [false, true] {
        log.history_gap = gap;
        let (_, source) = history_tool_sources(SESSION, &log, &rows).next().unwrap();
        let evidence = source.code_evidence(&crate::exec::masker::SecretMasker::new());
        assert_eq!(
            matches!(evidence, Some(HistoryCodeEvidence::Changes(_))),
            !gap
        );
    }
    log.history_gap = false;
    let SessionEvent::ToolResult { output, .. } = &mut log.events[5].event else {
        unreachable!()
    };
    let Some(aleph_protocol::Presentation::FileChanges { changes }) =
        &mut output.metadata.presentation
    else {
        unreachable!()
    };
    changes[0].hunks.clear();
    changes[0].unavailable = Some(aleph_protocol::Unavailable::TooLarge);
    let page = history_tool_calls(SESSION, &log, &rows);
    let card = &page[&(FIRST + 1)];
    assert!(card.presentation.is_some());
    assert!(card.evidence_revision.is_none());
}

#[test]
fn history_evidence_only_resolves_unique_canonical_requests_in_the_authorized_session() {
    let mut events = check_events("one", check_result());
    events.extend(check_events("two", check_result()));
    let log = snapshot(events);
    let request = |seq| SourceKey {
        session: SESSION.into(),
        kind: SourceKind::Evidence,
        id: crate::session::projection::row_id(SESSION, seq),
    };
    let first = request(FIRST + 1);
    let second = request(FIRST + 7);
    let requests = [first.clone(), second.clone(), first.clone()];
    let cards = history_evidence(SESSION, &log, &requests);
    assert_eq!(cards.len(), 2);
    for (key, run, delivery) in [(&first, "one", FIRST + 5), (&second, "two", FIRST + 11)] {
        let (_, card) = cards.iter().find(|(source, _)| *source == key).unwrap();
        assert_eq!(card.request_row_id.as_ref(), Some(&key.id));
        assert_eq!(card.run_id, run);
        assert_eq!(card.call_id, "call");
        assert_eq!(card.evidence_revision, Some(delivery.to_string()));
        assert!(card.code_check.is_some());
    }
    let invalid = [
        request(FIRST + 5),
        SourceKey {
            session: "other".into(),
            ..first.clone()
        },
        SourceKey {
            kind: SourceKind::Sheet,
            ..first.clone()
        },
        SourceKey {
            id: format!("other:{}", FIRST + 1),
            ..first.clone()
        },
        SourceKey {
            id: format!("{SESSION}:0{}", FIRST + 1),
            ..first.clone()
        },
        SourceKey {
            id: format!("{SESSION}:+{}", FIRST + 1),
            ..first.clone()
        },
    ];
    for key in invalid {
        assert!(history_evidence(SESSION, &log, &[key]).is_empty());
    }
    assert!(history_evidence(SESSION, &log, &[]).is_empty());
    assert!(history_evidence(SESSION, &log, &vec![first; SCROLLBACK_MAX_ROWS + 1]).is_empty());
    let mut gap = log;
    gap.history_gap = true;
    assert!(history_evidence(SESSION, &gap, &requests).is_empty());
}

#[cfg(any(unix, windows))]
mod selection;
