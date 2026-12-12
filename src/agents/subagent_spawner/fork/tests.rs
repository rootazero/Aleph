//! Tests for [`super`] — fork selection policy and its drift guards.

use super::*;
use crate::providers::message::UnifiedMessage;
use crate::session::events::{MessageContent, RunOutcome, ToolOutput};
use crate::session::tool_execution::ToolExecutionKey;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn rec(event: SessionEvent) -> SessionEventRecord {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SessionEventRecord {
        seq: SEQ.fetch_add(1, Ordering::Relaxed),
        event,
        created_at_ms: 0,
    }
}

fn content(text: &str) -> MessageContent {
    MessageContent {
        text: text.to_string(),
        blocks: Vec::new(),
        thinking: None,
        thinking_signature: None,
    }
}

fn user(turn: TurnId, text: &str) -> SessionEventRecord {
    rec(SessionEvent::UserMessage {
        turn_id: turn,
        content: content(text),
        at: 0,
        synthetic: false,
        author_user_id: None,
    })
}

fn assistant(turn: TurnId, text: &str) -> SessionEventRecord {
    rec(SessionEvent::AssistantMessage {
        turn_id: turn,
        content: content(text),
        usage: None,
        at: 0,
        model: None,
        model_provider: None,
        model_generation: None,
    })
}

fn call(turn: TurnId, id: &str) -> SessionEventRecord {
    rec(SessionEvent::ToolCallRequested {
        identity: None,
        turn_id: turn,
        call_id: id.to_string(),
        name: "bash".to_string(),
        input: serde_json::json!({}),
        at: 0,
    })
}

fn result(turn: TurnId, id: &str, body: &str) -> SessionEventRecord {
    rec(SessionEvent::ToolResult {
        turn_id: turn,
        call_id: id.to_string(),
        output: ToolOutput {
            value: serde_json::Value::String(body.to_string()),
            metadata: Default::default(),
        },
        at: 0,
    })
}

/// Three complete turns followed by the in-flight turn that is calling us.
fn parent_log() -> (Vec<SessionEventRecord>, Vec<TurnId>) {
    let turns: Vec<TurnId> = (0..4).map(|_| uuid::Uuid::new_v4()).collect();
    let mut log = Vec::new();
    for (i, t) in turns.iter().take(3).enumerate() {
        log.push(user(*t, &format!("ask {i}")));
        log.push(call(*t, &format!("c{i}")));
        log.push(result(*t, &format!("c{i}"), &format!("out {i}")));
        log.push(assistant(*t, &format!("answer {i}")));
    }
    // The live turn: the model asked for a sub-agent and no result exists yet.
    let live = turns[3];
    log.push(user(live, "now delegate this"));
    log.push(call(live, "spawn-call"));
    (log, turns)
}

fn unbounded() -> ForkBudget {
    ForkBudget {
        max_turns: None,
        max_chars: usize::MAX,
    }
}

// ---------------------------------------------------------------------------
// Persisted prompt compatibility
// ---------------------------------------------------------------------------

#[test]
fn fork_kinds_track_the_prompt_builder() {
    use crate::harness::agent::prompt::build_prompt_with_transient_tail;

    let persisted_prompt = |records: &[SessionEventRecord]| {
        let (mut messages, transient) = build_prompt_with_transient_tail(records, 0);
        messages.truncate(messages.len() - transient);
        messages
    };
    let legacy_turn = TurnId::new_v4();
    let turn = TurnId::new_v4();
    let live_turn = TurnId::new_v4();
    let mut message = assistant(turn, "");
    let SessionEvent::AssistantMessage { content, .. } = &mut message.event else {
        unreachable!();
    };
    content.blocks = ["first", "second"]
        .into_iter()
        .map(|id| serde_json::json!({"type": "tool_use", "id": id, "name": "bash", "input": {}}))
        .collect();

    for tracked in [false, true] {
        let mut records = vec![
            user(legacy_turn, "previous request"),
            call(legacy_turn, "nested-ok"),
            result(legacy_turn, "nested-ok", "legacy visible result"),
            user(turn, "run both commands"),
            rec(message.event.clone()),
            call(turn, "first"),
        ];
        let key = |call_id: &str| ToolExecutionKey {
            turn_id: turn,
            call_id: call_id.into(),
        };
        let marker = |id, parent| {
            rec(SessionEvent::ToolExecutionTracked {
                key: key(id),
                parent,
                operation_owner_user_id: None,
                at: 0,
            })
        };
        if tracked {
            records.push(marker("first", None));
            for id in ["nested-ok", "nested-error", "late-child"] {
                records.push(call(turn, id));
                records.push(marker(id, Some(key("first"))));
            }
            records.push(result(turn, "nested-ok", "internal success"));
            records.push(rec(SessionEvent::ToolError {
                turn_id: turn,
                call_id: "nested-error".into(),
                error: "internal failure".into(),
                delivery_unavailable: false,
                at: 0,
            }));
        }
        records.push(call(turn, "second"));
        if tracked {
            records.push(marker("second", None));
        }
        // The journal settles in completion order. The model reads call order.
        records.push(result(turn, "second", "second result"));
        records.push(result(turn, "first", "first result"));
        if tracked {
            records.push(result(turn, "late-child", "late internal reply"));
        }
        let closed = records.len();
        records.push(user(live_turn, "pending delegation"));
        records.push(call(live_turn, "spawn-call"));

        let planned = plan(&records, &unbounded());
        assert_eq!(planned.turns_copied, 2);
        assert_eq!(planned.read_through, Some(records[closed - 1].seq));
        assert!(planned.events.iter().all(is_prompt_bearing));
        let seed: Vec<_> = planned.events.into_iter().map(rec).collect();
        let actual = persisted_prompt(&seed);
        let ordered_replies: Vec<_> = actual
            .iter()
            .filter_map(|message| match message {
                UnifiedMessage::ToolResult { tool_call_id, .. } => Some(tool_call_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ordered_replies, ["first", "second"]);
        let actual = serde_json::to_value(&actual).unwrap();
        assert!(actual.to_string().contains("legacy visible result"));
        assert_eq!(
            actual,
            serde_json::to_value(persisted_prompt(&records[..closed])).unwrap(),
            "forked persisted prompt changed (tracked={tracked})"
        );
    }
}

/// `RunFinished` is prompt-bearing only when it marks a cancellation.
///
/// Carrying `Completed` would inject an interruption note into a child whose
/// parent was never interrupted — a fabricated event, which is worse than a
/// missing one because the model cannot tell it is fabricated.
#[test]
fn only_a_cancelled_run_marker_is_carried() {
    for (outcome, expected) in [
        (RunOutcome::Cancelled, true),
        (RunOutcome::Completed, false),
        (RunOutcome::Errored, false),
    ] {
        let e = SessionEvent::RunFinished {
            run_id: "r".into(),
            outcome,
            at: 0,
        };
        assert_eq!(is_prompt_bearing(&e), expected);
    }
}

// ---------------------------------------------------------------------------
// Selection policy
// ---------------------------------------------------------------------------

/// The parent is *inside* the `subagent` call while the fork is planned, so its
/// own pending `ToolCallRequested` is the newest thing in the log. Carrying it
/// would show the child "I asked someone to do this" as the last thing that
/// happened, and `build_prompt` would drop the orphan half-turn anyway.
#[test]
fn the_in_flight_turn_is_not_carried() {
    let (log, turns) = parent_log();
    let plan = plan(&log, &unbounded());

    assert_eq!(plan.turns_available, 3, "three turns are closed");
    assert_eq!(plan.turns_copied, 3);
    assert!(
        !plan.events.iter().any(|e| turn_of(e) == Some(turns[3])),
        "the live turn leaked into the fork"
    );
    assert!(
        plan.receipt().is_some_and(|n| n.contains("3 of 3")),
        "a full fork still reports itself"
    );
}

/// The stability property the whole feature rests on: two forks taken at
/// different moments of the same parent share a byte-identical *prefix*, so the
/// second one's provider cache read covers everything the first one wrote.
///
/// This is what would break if the cut moved with the in-flight turn, or if the
/// slice were taken on an event count instead of on turn boundaries.
#[test]
fn a_later_fork_extends_the_earlier_forks_prefix() {
    let (mut log, _) = parent_log();
    let early = plan(&log, &unbounded());

    // The parent's in-flight turn lands, and a new one opens.
    let live = turn_of(&log.last().expect("non-empty").event).expect("has a turn");
    log.push(result(live, "spawn-call", "child said ok"));
    log.push(assistant(live, "and so"));
    let next = uuid::Uuid::new_v4();
    log.push(user(next, "keep going"));
    log.push(call(next, "spawn-2"));

    let later = plan(&log, &unbounded());

    assert!(
        later.events.len() > early.events.len(),
        "the later fork should have gained the turn that closed"
    );
    // Compared as serialized bytes, not as values: "byte-identical prefix" is
    // literally the property the provider's cache keys on, so asserting it in
    // that currency is the assertion, not a proxy for it.
    let bytes = |events: &[SessionEvent]| -> Vec<String> {
        events
            .iter()
            .map(|e| serde_json::to_string(e).expect("events serialize"))
            .collect()
    };
    assert_eq!(
        bytes(&later.events[..early.events.len()]),
        bytes(&early.events),
        "the later fork must EXTEND the earlier one, not re-render it — a \
         changed prefix is a full cache re-write, which is the cost this \
         feature exists to avoid"
    );
}

#[test]
fn max_turns_takes_the_newest_whole_turns() {
    let (log, turns) = parent_log();
    let plan = plan(
        &log,
        &ForkBudget {
            max_turns: Some(2),
            max_chars: usize::MAX,
        },
    );

    assert_eq!(plan.turns_copied, 2);
    assert_eq!(plan.turns_available, 3);
    assert!(
        !plan.events.iter().any(|e| turn_of(e) == Some(turns[0])),
        "the oldest turn should have been dropped, not the newest"
    );
    // Whole turns: the surviving turns keep their call/result pairs intact.
    let calls: usize = plan
        .events
        .iter()
        .filter(|e| matches!(e, SessionEvent::ToolCallRequested { .. }))
        .count();
    let results: usize = plan
        .events
        .iter()
        .filter(|e| matches!(e, SessionEvent::ToolResult { .. }))
        .count();
    assert_eq!(calls, results, "a turn was sliced through a tool pair");
}

/// Dropping history is allowed; dropping it quietly is not. A child that thinks
/// it can see the whole conversation will answer the wrong question with
/// complete confidence.
#[test]
fn a_truncated_fork_says_so() {
    let (log, _) = parent_log();
    let plan = plan(
        &log,
        &ForkBudget {
            max_turns: Some(1),
            max_chars: usize::MAX,
        },
    );
    let note = plan
        .receipt()
        .expect("a fork that carried something reports it");
    assert!(note.contains('1') && note.contains('3'), "note: {note}");
}

#[test]
fn the_char_budget_cuts_on_turn_boundaries() {
    let (log, _) = parent_log();
    let one_turn = plan(
        &log,
        &ForkBudget {
            max_turns: Some(1),
            max_chars: usize::MAX,
        },
    )
    .chars;

    // Room for two turns but not three.
    let plan = plan(
        &log,
        &ForkBudget {
            max_turns: None,
            max_chars: one_turn * 2 + one_turn / 2,
        },
    );
    assert_eq!(plan.turns_copied, 2);
    assert!(plan.chars <= one_turn * 2 + one_turn / 2);
}

/// A budget too small for even the newest turn yields nothing — and says so via
/// `is_empty`, so the caller refuses the fork rather than seeding a child with a
/// half turn that starts mid-tool-pair.
#[test]
fn a_budget_smaller_than_one_turn_carries_nothing() {
    let (log, _) = parent_log();
    let plan = plan(
        &log,
        &ForkBudget {
            max_turns: None,
            max_chars: 1,
        },
    );
    assert!(plan.is_empty());
    assert_eq!(plan.turns_copied, 0);
    assert_eq!(plan.turns_available, 3);
}

/// A copied window must never *begin* with a tool result: an Anthropic-
/// compatible backend rejects a `tool_result` with no preceding `tool_use`
/// with HTTP 400, on the child's very first call. Same snap `session_split`
/// applies at its own boundary.
#[test]
fn a_window_never_opens_on_an_orphan_tool_result() {
    // A turn whose `tool_use` was written under a *different* turn id — the
    // shape whole-turn slicing cannot produce but a synthetic closure can.
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    let log = vec![
        result(a, "stray", "orphaned output"),
        user(b, "hello"),
        assistant(b, "hi"),
    ];
    let plan = plan(&log, &unbounded());
    assert!(
        !matches!(
            plan.events.first(),
            Some(SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. })
        ),
        "fork opened on an orphan tool result: {:?}",
        plan.events.first()
    );
}

#[test]
fn an_empty_parent_log_plans_an_empty_fork() {
    let plan = plan(&[], &unbounded());
    assert!(plan.is_empty());
    assert_eq!(plan.turns_available, 0);
    assert!(plan.receipt().is_none());
}

// ---------------------------------------------------------------------------
// Budget derivation
// ---------------------------------------------------------------------------

fn cfg(token_budget: u64) -> crate::context::budget::ContextBudgetConfig {
    crate::context::budget::ContextBudgetConfig {
        token_budget,
        warning_threshold: 0.70,
        critical_threshold: 0.85,
        token_estimate_ratio: 4.0,
        fresh_tail_count: 4,
        summarizer_input_budget: 48_000,
        circuit_breaker_max: 3,
        max_splits: 3,
        fold_nudge_growth_tokens: 50_000,
    }
}

/// The ceiling is the child's own compaction warning line, minus the system
/// block that shares the window — not a constant somebody picked. Seeding a
/// child above that line makes its first Think pay an LLM to summarise the
/// history we just paid to copy.
#[test]
fn the_budget_is_derived_from_the_childs_own_warning_line() {
    let budget = ForkBudget::for_child(Some(&cfg(200_000)), 20_000, None)
        .expect("a 200k window leaves room");
    // 200_000 * 0.70 * 4.0 = 560_000 chars, minus the 20k system block.
    assert_eq!(budget.max_chars, 540_000);
}

/// No `[context_budget]` means no window to reason about. Inventing a ceiling
/// here would be the guessed constant `for_child` exists to avoid, and copying
/// unbounded would hand an unmanaged child a transcript it cannot compact.
#[test]
fn without_a_context_budget_there_is_no_fork_budget() {
    assert!(ForkBudget::for_child(None, 0, None).is_none());
}

/// A window the system prompt has already eaten leaves no room to fork into.
#[test]
fn a_system_prompt_that_fills_the_window_refuses_the_fork() {
    assert!(ForkBudget::for_child(Some(&cfg(8_000)), 1_000_000, None).is_none());
    // ...and the boundary is the floor, not zero.
    let tight = cfg(1_000); // 1_000 * 0.7 * 4 = 2_800 chars
    assert!(ForkBudget::for_child(Some(&tight), 0, None).is_some());
    assert!(ForkBudget::for_child(Some(&tight), 1_000, None).is_none());
}
