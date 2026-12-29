//! Consolidated unit tests for the harness_bridge module.

mod handoff;

use crate::sync_primitives::Arc;
use std::collections::HashMap;

use tokio::sync::{broadcast, Mutex};
use tokio_util::sync::CancellationToken;

use crate::agents::AgentRegistry;
use crate::harness::callback::HarnessCallback;
use crate::orchestrator::dispatch::{FlowOutcome, FlowStreamEvent, HarnessRunner};
use crate::orchestrator::errors::FlowError;
use crate::orchestrator::flow_spec::{FlowInput, FlowSpec};
use crate::providers::AiProvider;
use crate::routing::session_key::SessionKey;
use crate::session::events::SessionEvent;
use crate::session::service::{SessionId, SessionService};

use super::context_blocks::*;
use super::prompt_build::*;
use super::*;

use crate::gateway::telecom::persisted_marker::{PersistedTelecomMarker, MARKER_VERSION};
use crate::gateway::telecom::public_context::test_support::sample_public_context;
use crate::orchestrator::flow_spec::FlowHistoryTurn;
use crate::session::events::MessageContent;
use session_seed::seed_session;

#[test]
fn broadcast_callback_fans_lifecycle_events() {
    let (tx, mut rx) = broadcast::channel::<FlowStreamEvent>(16);
    let mut cb = super::callback::BroadcastCallback::new(tx, 200_000);

    cb.on_delta("hello ");
    cb.on_delta("world");
    // Exactly one tool-start signal now exists. Its name-only twin
    // (`on_tool_call`) was deleted (D4): it had no call id, so the synthetic
    // `id: "legacy"` it used to invent produced a second, undeadable tool row
    // (`ToolCallDone` only ever carries the real id) that nothing keyed by call
    // id — the inline approval card — could pair against.
    cb.on_tool_call_start(
        "call-1",
        "read_file",
        &serde_json::json!({ "path": "a.rs" }),
    );

    let mut received = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        received.push(ev);
    }

    // 3 events: two Deltas + exactly ONE ToolCallStart for the one tool call.
    assert_eq!(
        received.len(),
        3,
        "one tool call must produce exactly one ToolCallStart; got {received:?}"
    );
    match &received[0] {
        FlowStreamEvent::Delta(s) => assert_eq!(s, "hello "),
        other => panic!("expected Delta(\"hello \"), got {other:?}"),
    }
    match &received[1] {
        FlowStreamEvent::Delta(s) => assert_eq!(s, "world"),
        other => panic!("expected Delta(\"world\"), got {other:?}"),
    }
    match &received[2] {
        FlowStreamEvent::ToolCallStart { id, name, args } => {
            assert_eq!(name, "read_file");
            assert_eq!(id, "call-1", "the emitted id must be the harness call id");
            assert_eq!(args, &serde_json::json!({ "path": "a.rs" }));
        }
        other => panic!("expected ToolCallStart, got {other:?}"),
    }
}

/// P4: `on_complete_with_outcome` is the single emitter of the terminal
/// `Complete(outcome)` event. The outcome payload survives the
/// callback → broadcast hop unchanged.
#[test]
fn broadcast_callback_on_complete_with_outcome_emits_terminal_event() {
    use crate::orchestrator::dispatch::{FlowOutcome, TerminateReason, TokenBreakdown};

    let (tx, mut rx) = broadcast::channel::<FlowStreamEvent>(16);
    let mut cb = super::callback::BroadcastCallback::new(tx, 200_000);

    let outcome = FlowOutcome {
        final_text: "all done".into(),
        iterations: 4,
        tool_calls_made: 2,
        total_tokens: 1500,
        hit_limit: true,
        terminate_reason: TerminateReason::HitMaxIterations { used: 4 },
        duration_ms: 1234,
        token_breakdown: TokenBreakdown {
            input: 800,
            output: 600,
            ..Default::default()
        },
        tool_timeline: Vec::new(),
        estimated_cost: None,
        cost_coverage: None,
        context_tokens: 0,
        context_window: 0,
        serving_model: None,
        serving_provider: None,
        private_lookup: None,
    };
    cb.on_complete_with_outcome(&outcome);

    let received: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert_eq!(received.len(), 1, "exactly one Complete event");
    match &received[0] {
        FlowStreamEvent::Complete(o) => {
            assert_eq!(o.final_text, "all done");
            assert_eq!(o.iterations, 4);
            assert_eq!(o.tool_calls_made, 2);
            assert_eq!(o.total_tokens, 1500);
            assert!(o.hit_limit);
            assert_eq!(
                o.terminate_reason,
                TerminateReason::HitMaxIterations { used: 4 }
            );
            assert_eq!(o.duration_ms, 1234);
            assert_eq!(o.token_breakdown.input, 800);
            assert_eq!(o.token_breakdown.output, 600);
        }
        other => panic!("expected Complete, got {other:?}"),
    }
}

#[test]
fn classify_harness_error_network_is_transient() {
    let err = crate::harness::trait_def::HarnessError::Llm(crate::error::AlephError::network(
        "connection reset mid-stream",
    ));
    let out = super::error::classify_harness_error(err, "anthropic");
    assert!(matches!(out, FlowError::Transient { .. }));
}

#[test]
fn classify_harness_error_http_500_is_transient() {
    let err = crate::harness::trait_def::HarnessError::Llm(crate::error::AlephError::network(
        "upstream returned 500",
    ));
    let out = super::error::classify_harness_error(err, "anthropic");
    assert!(matches!(out, FlowError::Transient { .. }));
}

#[test]
fn classify_harness_error_generic_is_internal() {
    let err = crate::harness::trait_def::HarnessError::Llm(crate::error::AlephError::Other {
        message: "opaque failure".into(),
        suggestion: None,
    });
    let out = super::error::classify_harness_error(err, "anthropic");
    assert!(matches!(out, FlowError::Internal(_)));
}

#[test]
fn classify_harness_error_4500_is_not_server_transient() {
    // Word-boundary check: "4500" contains "500" substring but is not status 500.
    let err = crate::harness::trait_def::HarnessError::Llm(crate::error::AlephError::Other {
        message: "processed 4500 items then gave up".into(),
        suggestion: None,
    });
    let out = super::error::classify_harness_error(err, "anthropic");
    assert!(matches!(out, FlowError::Internal(_)));
}

/// Mid-run gauge cadence: `on_context_usage` fans a self-contained
/// `ContextGauge` event carrying the construction-time window, and stays
/// silent when either side is 0 (unknown window / no billed tokens).
#[test]
fn broadcast_callback_emits_context_gauge_with_prewired_window() {
    let (tx, mut rx) = broadcast::channel::<FlowStreamEvent>(16);
    let mut cb = super::callback::BroadcastCallback::new(tx, 200_000);

    cb.on_context_usage(0, 10); // no billed tokens → suppressed
    cb.on_context_usage(42_000, 55_000);

    let received: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert_eq!(received.len(), 1, "zero-occupancy call must be suppressed");
    match &received[0] {
        FlowStreamEvent::ContextGauge {
            context_tokens,
            context_window,
            total_tokens,
        } => {
            assert_eq!(*context_tokens, 42_000);
            assert_eq!(*context_window, 200_000);
            assert_eq!(*total_tokens, 55_000);
        }
        other => panic!("expected ContextGauge, got {other:?}"),
    }
}

#[test]
fn broadcast_callback_suppresses_context_gauge_without_window() {
    let (tx, mut rx) = broadcast::channel::<FlowStreamEvent>(16);
    let mut cb = super::callback::BroadcastCallback::new(tx, 0);
    cb.on_context_usage(42_000, 55_000);
    assert!(
        rx.try_recv().is_err(),
        "unknown window (0) must not emit a gauge event"
    );
}

#[test]
fn broadcast_callback_is_silent_when_no_receivers() {
    // No active receiver — `send` returns Err(SendError) but
    // BroadcastCallback swallows it so the harness loop is unaffected.
    let (tx, _rx) = broadcast::channel::<FlowStreamEvent>(1);
    drop(_rx);
    let mut cb = super::callback::BroadcastCallback::new(tx, 200_000);
    cb.on_delta("nobody is listening");
    cb.on_tool_call_start("call-1", "read_file", &serde_json::Value::Null);
    // No panic = pass.
}

// -- input-block receipt -------------------------------------------------

use crate::session::events::{ErrorKind, RunOutcome, SessionEventRecord, TurnTrigger};

/// The durable log a guardrail-refused run leaves behind before the receipt:
/// a user turn, a run that started, and a run that finished `Completed`.
/// Byte-identical to a clean empty run — which is the whole problem.
fn blocked_run_log(turn: uuid::Uuid) -> Vec<SessionEventRecord> {
    let ev = |seq, event| SessionEventRecord {
        seq,
        event,
        created_at_ms: 0,
    };
    vec![
        ev(
            1,
            SessionEvent::TurnStarted {
                turn_id: turn,
                trigger: TurnTrigger::UserMessage,
                at: 0,
            },
        ),
        ev(
            2,
            SessionEvent::UserMessage {
                turn_id: turn,
                content: msg("my card is 4111 1111 1111 1111"),
                at: 0,
                synthetic: false,
                author_user_id: None,
            },
        ),
        ev(
            3,
            SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: "r1".into(),
                at: 0,
                project_root: None,
                envelope: None,
                telecom_provenance:
                    crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
            },
        ),
        ev(
            4,
            SessionEvent::RunFinished {
                run_id: "r1".into(),
                outcome: RunOutcome::Completed,
                at: 0,
            },
        ),
    ]
}

async fn error_events(
    service: &std::sync::Arc<dyn SessionService>,
    sid: &SessionId,
) -> Vec<SessionEvent> {
    service
        .get_events(sid, None, None)
        .await
        .expect("read back the log")
        .into_iter()
        .map(|r| r.event)
        .filter(|e| matches!(e, SessionEvent::Error { .. }))
        .collect()
}

/// A run that said nothing because its input was refused leaves a receipt in
/// the SSOT log, filed under the turn whose input was refused.
///
/// Without it the reason lives only in the live `SafetyBlock` frame, and every
/// client that attaches later sees an unanswered user message.
#[tokio::test]
async fn a_refused_input_leaves_a_durable_receipt_on_the_run_it_ended() {
    let service = fresh_service();
    let sid = SessionKey::ephemeral("blocked-receipt");
    let turn = uuid::Uuid::new_v4();
    let log = blocked_run_log(turn);
    for r in &log {
        service
            .emit_event(&sid, r.event.clone())
            .await
            .expect("seed the log");
    }

    let mut terminal = Vec::new();
    super::callback::record_input_block(&mut terminal, &log, Some("blocked by pii guardrail"), 0);
    service.emit_batch(&sid, terminal, None).await.unwrap();

    let errors = error_events(&service, &sid).await;
    assert_eq!(
        errors.len(),
        1,
        "expected exactly one receipt, got {errors:?}"
    );
    match &errors[0] {
        SessionEvent::Error {
            turn_id,
            kind,
            message,
            recoverable,
            ..
        } => {
            assert_eq!(
                *turn_id,
                Some(turn),
                "the receipt must be filed under the refused turn, not floated free"
            );
            assert_eq!(*kind, ErrorKind::Guardrail);
            assert_eq!(message, "blocked by pii guardrail");
            assert!(
                !*recoverable,
                "an input screen is not something the model can retry past"
            );
        }
        other => panic!("expected Error, got {other:?}"),
    }
}

/// `on_safety_block` is overloaded: it also fires for an output sanitize and
/// for a blocked tool call. Both of those runs necessarily produced assistant
/// output, and a run that spoke is not the unanswered-message shape this
/// receipt exists to cure — writing one there would report a refusal to a user
/// who got an answer.
#[test]
fn a_run_that_produced_assistant_output_leaves_no_receipt() {
    let log = blocked_run_log(uuid::Uuid::new_v4());
    let mut terminal = Vec::new();
    super::callback::record_input_block(&mut terminal, &log, Some("output sanitized by pii"), 1);
    assert!(
        terminal.is_empty(),
        "a run with assistant output must not be reported as refused"
    );
}

#[test]
fn an_ordinary_run_leaves_no_receipt() {
    let log = blocked_run_log(uuid::Uuid::new_v4());
    let mut terminal = Vec::new();
    super::callback::record_input_block(&mut terminal, &log, None, 0);
    assert!(terminal.is_empty());
}

/// The latch is what carries the reason from the harness callback to the
/// receipt; the live frame alone cannot, because it is gone on reload.
///
/// First-wins: a later cosmetic sanitize notice must not overwrite the reason a
/// run actually stopped for.
#[test]
fn the_callback_latches_the_first_safety_block_reason() {
    let (tx, _rx) = broadcast::channel::<FlowStreamEvent>(16);
    let mut cb = super::callback::BroadcastCallback::new(tx, 200_000);
    assert_eq!(cb.blocked_reason(), None, "a fresh run has latched nothing");

    cb.on_safety_block("blocked by pii guardrail");
    cb.on_safety_block("output sanitized by secrets");

    assert_eq!(cb.blocked_reason(), Some("blocked by pii guardrail"));
}

/// Which runs owe a durable receipt, and — the half that was only prose — which
/// deliberately do not.
///
/// The receipt exists for one shape: a screened-out input ends the run `Ok`
/// having said nothing, so the log reads byte-identically to a clean empty run
/// and the reason survives only in a live frame that reload throws away.
///
/// Its documented edge is a steering message screened out MID-run, after the
/// same run already produced assistant output. That run did answer, so it is
/// not the silent shape the receipt cures — a ruling, not an oversight, and one
/// that reads exactly like a missing case to the next person who finds it. It
/// had no test; this is it.
///
/// Both halves together, because the edge assertion alone stays green if the
/// receipt stops being written at all.
#[test]
fn the_input_block_receipt_covers_the_silent_run_and_only_that_one() {
    use super::callback::input_block_receipt;
    const REASON: &str = "blocked by pii guardrail";

    assert_eq!(
        input_block_receipt(Some(REASON), 0),
        Some(REASON),
        "a run that was screened out before it said anything owes a receipt"
    );

    assert_eq!(
        input_block_receipt(Some(REASON), 1),
        None,
        "the documented edge: a run that already spoke is not the silent shape \
         this receipt cures. Changing this is a product decision about mid-run \
         steering, not a bug fix — the reasoning is on `input_block_receipt`."
    );

    assert_eq!(
        input_block_receipt(None, 0),
        None,
        "a run that was never blocked owes nothing"
    );
}

// -- seed_session tests --------------------------------------------------

use crate::session::in_process::InProcessActorSessionService;
use crate::session::store::{migrate_add_session_events, SessionEventStore, SqliteEventStore};

fn fresh_service() -> std::sync::Arc<dyn SessionService> {
    // rust-doctor-disable-next-line unwrap-in-production
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    // rust-doctor-disable-next-line unwrap-in-production
    migrate_add_session_events(&conn).unwrap();
    let store: std::sync::Arc<dyn SessionEventStore> =
        std::sync::Arc::new(SqliteEventStore::new(conn));
    std::sync::Arc::new(InProcessActorSessionService::new(store))
}

#[tokio::test]
async fn seed_session_prompt_emits_one_user_message() {
    let service = fresh_service();
    let sid = SessionKey::ephemeral("seed-prompt");
    super::session_seed::seed_session(
        service.as_ref(),
        &sid,
        FlowInput::Prompt("hello".into()),
        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    // rust-doctor-disable-next-line unwrap-in-production
    .expect("seed Prompt");

    // rust-doctor-disable-next-line unwrap-in-production
    let events = service.get_events(&sid, None, None).await.unwrap();
    let user_count = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::UserMessage { .. }))
        .count();
    assert_eq!(user_count, 1);
}

#[tokio::test]
async fn seed_session_history_replays_turns_and_adds_prompt() {
    let service = fresh_service();
    let sid = SessionKey::ephemeral("seed-history");
    let turns = vec![
        FlowHistoryTurn::User(MessageContent {
            text: "q1".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        }),
        FlowHistoryTurn::Assistant(MessageContent {
            text: "a1".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        }),
        FlowHistoryTurn::User(MessageContent {
            text: "q2".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        }),
        FlowHistoryTurn::Assistant(MessageContent {
            text: "a2".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        }),
    ];
    seed_session(
        service.as_ref(),
        &sid,
        FlowInput::History {
            turns,
            prompt: "q3".into(),
        },
        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    // rust-doctor-disable-next-line unwrap-in-production
    .expect("seed History");

    // rust-doctor-disable-next-line unwrap-in-production
    let events = service.get_events(&sid, None, None).await.unwrap();
    let users: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            // rust-doctor-disable-next-line excessive-clone
            SessionEvent::UserMessage { content, .. } => Some(content.text.clone()),
            _ => None,
        })
        .collect();
    let assistants: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            // rust-doctor-disable-next-line excessive-clone
            SessionEvent::AssistantMessage { content, .. } => Some(content.text.clone()),
            _ => None,
        })
        .collect();
    let turn_started_count = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::TurnStarted { .. }))
        .count();

    assert_eq!(users, vec!["q1", "q2", "q3"]);
    assert_eq!(assistants, vec!["a1", "a2"]);
    assert_eq!(
        turn_started_count, 1,
        "exactly one TurnStarted for the trailing prompt"
    );
}

#[tokio::test]
async fn history_input_does_not_reseed_when_log_nonempty() {
    let service = fresh_service();
    let sid = SessionKey::ephemeral("seed-noreseed");

    // Pre-seed ONE user message so the log is non-empty
    seed_session(
        service.as_ref(),
        &sid,
        FlowInput::Prompt("earlier".into()),
        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    // rust-doctor-disable-next-line unwrap-in-production
    .unwrap();

    // Then seed History with the SAME history turn + a new prompt
    let turns = vec![FlowHistoryTurn::User(MessageContent {
        text: "earlier".into(),
        blocks: Vec::new(),
        thinking: None,
        thinking_signature: None,
    })];
    seed_session(
        service.as_ref(),
        &sid,
        FlowInput::History {
            turns,
            prompt: "new".into(),
        },
        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    // rust-doctor-disable-next-line unwrap-in-production
    .unwrap();

    // Collect user texts from get_events
    // rust-doctor-disable-next-line unwrap-in-production
    let events = service.get_events(&sid, None, None).await.unwrap();
    let user_texts: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            // rust-doctor-disable-next-line excessive-clone
            SessionEvent::UserMessage { content, .. } => Some(content.text.clone()),
            _ => None,
        })
        .collect();

    // Assert: "earlier" is NOT re-seeded (would appear twice without the guard),
    // only the new "new" is added
    assert_eq!(user_texts, vec!["earlier".to_string(), "new".to_string()]);
}

#[tokio::test]
async fn history_input_rejects_an_undecodable_first_live_event_before_writing() {
    use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker;

    let conn = rusqlite::Connection::open_in_memory().expect("open event store");
    migrate_add_session_events(&conn).expect("migrate event store");
    let store = std::sync::Arc::new(SqliteEventStore::new(conn));
    let sid = SessionKey::ephemeral("seed-bad-first-event");
    store
        .insert_raw_row_for_test(&sid, 1, "from_the_future", r#"{"type":"from_the_future"}"#)
        .await;
    let service = InProcessActorSessionService::new(store.clone());
    let history = || FlowInput::History {
        turns: vec![FlowHistoryTurn::User(MessageContent {
            text: "retired user turn".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        })],
        prompt: "new user turn".into(),
    };
    let error = seed_session(
        &service,
        &sid,
        history(),
        PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    .expect_err("refuse to append before validating the live event");
    assert!(error.to_string().contains("session seed: log read failed"));
    assert_eq!(
        store.load_head_seq(&sid).await.expect("read durable head"),
        1
    );

    assert!(store
        .retire_record(&sid, 1)
        .await
        .expect("retire invalid row"));
    seed_session(
        &service,
        &sid,
        history(),
        PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    .expect("resume using the durable head after retirement");
    let events = service
        .get_events(&sid, None, None)
        .await
        .expect("read continuation");
    let user_texts: Vec<_> = events
        .iter()
        .filter_map(|row| match &row.event {
            SessionEvent::UserMessage { content, .. } => Some(content.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(user_texts, ["new user turn"]);
}

#[tokio::test]
async fn history_input_does_not_restore_a_retired_prefix() {
    use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker;
    use crate::session::events::Retire;

    let service = fresh_service();
    let sid = SessionKey::ephemeral("seed-retired-prefix");
    seed_session(
        service.as_ref(),
        &sid,
        FlowInput::Prompt("retired user turn".into()),
        PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    .expect("seed original turn");
    let events = service
        .get_events(&sid, None, None)
        .await
        .expect("read seed");
    service
        .emit_batch(
            &sid,
            Vec::new(),
            Some(Retire::Through {
                through: events.last().expect("initial events").seq,
                live: events.len(),
            }),
        )
        .await
        .expect("retire seeded events");
    assert!(service
        .get_events(&sid, None, None)
        .await
        .expect("read retired log")
        .is_empty());

    seed_session(
        service.as_ref(),
        &sid,
        FlowInput::History {
            turns: vec![FlowHistoryTurn::User(MessageContent {
                text: "retired user turn".into(),
                blocks: Vec::new(),
                thinking: None,
                thinking_signature: None,
            })],
            prompt: "new user turn".into(),
        },
        PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    .expect("seed continuation");

    let events = service
        .get_events(&sid, None, None)
        .await
        .expect("read continuation");
    let user_texts: Vec<_> = events
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::UserMessage { content, .. } => Some(content.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(user_texts, ["new user turn"]);
}

#[tokio::test]
async fn seed_session_multimodal_emits_one_user_per_entry() {
    let service = fresh_service();
    let sid = SessionKey::ephemeral("seed-multimodal");
    let msgs = vec![
        MessageContent {
            text: "m1".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
        MessageContent {
            text: "m2".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
    ];
    super::session_seed::seed_session(
        service.as_ref(),
        &sid,
        FlowInput::Multimodal(msgs),
        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        None,
    )
    .await
    // rust-doctor-disable-next-line unwrap-in-production
    .expect("seed Multimodal");

    // rust-doctor-disable-next-line unwrap-in-production
    let events = service.get_events(&sid, None, None).await.unwrap();
    let users: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            // rust-doctor-disable-next-line excessive-clone
            SessionEvent::UserMessage { content, .. } => Some(content.text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(users, vec!["m1", "m2"]);
}

/// The carrier-before-message contract every `FlowInput` shape must keep: the
/// LAST real `UserMessage` is preceded (earlier seq) by exactly one
/// `SeedProvenance` naming its exact `turn_id`, carrying the run's origin, and
/// the reducer reads that origin back. No body ever reaches the marker.
async fn assert_carrier_binds_last_user(
    service: &dyn SessionService,
    sid: &SessionKey,
    expect: PersistedTelecomMarker,
) {
    use crate::session::reduction::{is_disposition_bearing, unanswered_seed_provenance};
    // rust-doctor-disable-next-line unwrap-in-production
    let events = service.get_events(sid, None, None).await.unwrap();
    let (user_seq, user_turn) = events
        .iter()
        .rev()
        .find_map(|r| match &r.event {
            SessionEvent::UserMessage {
                turn_id,
                synthetic: false,
                ..
            } => Some((r.seq, *turn_id)),
            _ => None,
        })
        .expect("a real seed UserMessage");
    let carriers: Vec<_> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::SeedProvenance {
                turn_id,
                telecom_provenance,
                ..
            } => Some((r.seq, *turn_id, telecom_provenance.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(carriers.len(), 1, "exactly one carrier per seed");
    assert!(carriers[0].0 < user_seq, "carrier precedes the message");
    assert_eq!(carriers[0].1, user_turn, "bound by exact turn_id");
    // Nothing between the carrier and the message but the seed's own framing.
    assert!(events
        .iter()
        .filter(|r| r.seq > carriers[0].0 && r.seq < user_seq)
        .all(|r| matches!(
            r.event,
            SessionEvent::TurnStarted { .. } | SessionEvent::UserMessage { .. }
        )));
    let bearing: Vec<_> = events
        .iter()
        .filter(|r| is_disposition_bearing(&r.event))
        .cloned()
        .collect();
    let got = unanswered_seed_provenance(&bearing, user_seq);
    assert_eq!(format!("{got:?}"), format!("{expect:?}"));
    assert!(!format!("{:?}", carriers[0].2).contains("secret-body"));
}

fn public_origin() -> PersistedTelecomMarker {
    // Wire form of a current Public marker (the same shape `RunStarted` persists).
    let ctx = sample_public_context("b-secret");
    serde_json::from_value(serde_json::json!({
        "version": MARKER_VERSION, "state": "public", "channel": "sms",
        "region": "r-secret", "binding_ref": "b-secret", "connection_generation": 3,
        "caller_digest": ctx.provenance().caller_digest().as_str(),
    }))
    .expect("current public marker")
}

fn text(t: &str) -> MessageContent {
    MessageContent {
        text: t.into(),
        blocks: Vec::new(),
        thinking: None,
        thinking_signature: None,
    }
}

#[tokio::test]
async fn seed_carrier_binds_the_last_user_message_for_every_input_shape() {
    for public in [false, true] {
        let origin = || {
            if public {
                public_origin()
            } else {
                PersistedTelecomMarker::Ordinary
            }
        };
        let inputs: Vec<(&str, FlowInput)> = vec![
            ("prompt", FlowInput::Prompt("secret-body".into())),
            (
                "messages",
                FlowInput::Messages(vec![text("first"), text("secret-body")]),
            ),
            (
                "history",
                FlowInput::History {
                    turns: vec![
                        FlowHistoryTurn::User(text("q1")),
                        FlowHistoryTurn::Assistant(text("a1")),
                    ],
                    prompt: "secret-body".into(),
                },
            ),
            (
                "multimodal",
                FlowInput::Multimodal(vec![text("m1"), text("secret-body")]),
            ),
        ];
        for (name, input) in inputs {
            let service = fresh_service();
            let sid = SessionKey::ephemeral(format!("carrier-{name}-{public}"));
            super::session_seed::seed_session(service.as_ref(), &sid, input, origin(), None)
                .await
                .expect(name);
            assert_carrier_binds_last_user(service.as_ref(), &sid, origin()).await;
        }
    }
}

#[tokio::test]
async fn resume_and_empty_inputs_write_no_carrier() {
    for (name, input) in [
        ("resume", FlowInput::Resume),
        ("messages", FlowInput::Messages(Vec::new())),
        ("multimodal", FlowInput::Multimodal(Vec::new())),
    ] {
        let service = fresh_service();
        let sid = SessionKey::ephemeral(format!("nocarrier-{name}"));
        super::session_seed::seed_session(
            service.as_ref(),
            &sid,
            input,
            PersistedTelecomMarker::Ordinary,
            None,
        )
        .await
        .expect(name);
        // rust-doctor-disable-next-line unwrap-in-production
        let events = service.get_events(&sid, None, None).await.unwrap();
        assert!(
            !events
                .iter()
                .any(|r| matches!(r.event, SessionEvent::SeedProvenance { .. })),
            "{name}: a carrier with nothing to vouch for is noise"
        );
    }
}

// BUG-2/BUG-3 regression coverage — `last_user_query` must round-trip the
// most recent user-side text out of every `FlowInput` variant so the
// gateway path can hand it to `MemoryContextProvider::build_memory_user_message`.
// Empty strings degrade cleanly to "" so callers can short-circuit
// retrieval without a panic.

fn msg(text: &str) -> crate::session::events::MessageContent {
    crate::session::events::MessageContent {
        text: text.to_string(),
        blocks: Vec::new(),
        thinking: None,
        thinking_signature: None,
    }
}

#[test]
fn last_user_query_extracts_prompt() {
    let q = super::last_user_query(&FlowInput::Prompt("hello world".into()));
    assert_eq!(q, "hello world");
}

#[test]
fn last_user_query_extracts_history_prompt() {
    let input = FlowInput::History {
        turns: vec![],
        prompt: "next turn please".into(),
    };
    assert_eq!(super::last_user_query(&input), "next turn please");
}

#[test]
fn last_user_query_extracts_last_non_empty_message() {
    let input = FlowInput::Messages(vec![msg("first"), msg("second")]);
    assert_eq!(super::last_user_query(&input), "second");
}

#[test]
fn last_user_query_skips_trailing_empty_messages() {
    let input = FlowInput::Messages(vec![msg("real query"), msg(""), msg("")]);
    assert_eq!(super::last_user_query(&input), "real query");
}

#[test]
fn last_user_query_handles_multimodal() {
    let input = FlowInput::Multimodal(vec![msg("first"), msg("multimodal-tail")]);
    assert_eq!(super::last_user_query(&input), "multimodal-tail");
}

#[test]
fn last_user_query_returns_empty_for_empty_messages() {
    let input = FlowInput::Messages(vec![]);
    assert_eq!(super::last_user_query(&input), "");
}

// Note on build_system_prompt coverage: the prompt assembly path itself
// requires a wired `MemoryContextProvider` (LLM-backed reranker, embedder,
// hybrid assembler, FactSourceFilter pipeline). That is exercised in the
// P0 joint e2e validation step against a live aleph-server, where curated
// markers and retrieval markers can be planted in a known-state fixture
// and the resulting RequestPayload.system_prompt asserted via TraceSink.
// Adding a unit test here would require a heavy fixture stack (provider,
// session_service, tool_service, agent registry) that the surrounding
// file already builds via `fresh_service` for `seed_session` only.

/// Regression: the assembled prompt must not claim "No tools available" nor
/// mandate the legacy `{reasoning, action}` JSON envelope. Tool schemas reach
/// the model through native `tool_use`, so either string would be a lie the
/// model then acts on.
///
/// Both producers are now gone — `ResponseFormatLayer` was unregistered
/// 2026-05-10, `ToolsLayer` deleted 2026-07-26 — so this is a tripwire against
/// re-introducing prompt-injected tool listings without the parser half.
#[test]
fn harness_bridge_prompt_config_skips_tools_and_response_format_layers() {
    use crate::thinker::prompt_builder::{PromptBuilder, PromptConfig};

    let prompt = PromptBuilder::new(PromptConfig::default()).build_system_prompt(&[]);

    assert!(
        !prompt.contains("No tools available"),
        "ToolsLayer leaked the empty-tools sentinel into a native-tool-use prompt:\n{prompt}"
    );
    assert!(
        !prompt.contains("## Response Format"),
        "ResponseFormatLayer leaked the JSON-envelope mandate into a native-tool-use prompt:\n{prompt}"
    );
    assert!(
        !prompt.contains("\"reasoning\""),
        "Prompt still references the {{reasoning, action}} envelope schema:\n{prompt}"
    );
}

// (A "companion check" doc comment for the `native_tools_enabled = false`
// branch used to sit here with no test body under it — the body had already
// been deleted. Both the flag and `ToolsLayer` are gone as of 2026-07-26.)

// -- resolve_max_iterations tests (H1: cap the Think→Act loop) ----------
//
// The harness loop must always be capped. Before this wiring the
// orchestrator passed `max_iterations: None`, so a model that kept
// emitting tool calls looped forever. These tests pin the resolution
// rules: per-flow override wins, zero means "unset", and a misconfigured
// default still yields a non-zero cap.

#[test]
fn resolve_max_iterations_uses_default_when_no_override() {
    assert_eq!(super::resolve_max_iterations(None, None, 200), 200);
}

#[test]
fn resolve_max_iterations_flow_override_wins() {
    assert_eq!(super::resolve_max_iterations(None, Some(50), 200), 50);
}

#[test]
fn resolve_max_iterations_treats_zero_override_as_unset() {
    assert_eq!(super::resolve_max_iterations(None, Some(0), 200), 200);
}

#[test]
fn resolve_max_iterations_falls_back_when_default_is_zero() {
    // Misconfigured `[execution] max_iterations = 0` must still cap.
    assert_eq!(
        super::resolve_max_iterations(None, None, 0),
        super::FALLBACK_MAX_ITERATIONS
    );
}

#[test]
fn resolve_max_iterations_never_returns_zero() {
    assert_eq!(
        super::resolve_max_iterations(None, Some(0), 0),
        super::FALLBACK_MAX_ITERATIONS
    );
}

/// D2: runtime override is the highest-priority layer — beats both
/// flow override and default. Zero on runtime layer falls through.
#[test]
fn resolve_max_iterations_runtime_override_wins_over_flow_override() {
    assert_eq!(super::resolve_max_iterations(Some(20), Some(50), 200), 20);
}

#[test]
fn resolve_max_iterations_runtime_override_wins_over_default() {
    assert_eq!(super::resolve_max_iterations(Some(20), None, 200), 20);
}

#[test]
fn resolve_max_iterations_zero_runtime_falls_through_to_flow() {
    assert_eq!(
        super::resolve_max_iterations(Some(0), Some(50), 200),
        50,
        "0 runtime override is 'unset' — flow override applies"
    );
}

// (`legacy_prompt_config_still_emits_tools_layer` was deleted with `ToolsLayer`
// on 2026-07-26. It pinned the "legacy path" — `native_tools_enabled = false` —
// which no production writer ever selected, and whose consumer, the
// `{reasoning, action}` text-envelope parser, had been gone since 2026-05-10.
// The surviving guard is the negative one above: no prompt may claim "No tools
// available" while schemas travel by native tool_use.)

fn goal_for_summary() -> crate::goal::Goal {
    // Passive, no caps → the byte-identical baseline shape.
    crate::goal::Goal::new("sess", "Ship the deadline feature", 0, 1_000)
}

#[test]
fn goal_summary_no_caps_is_bare_objective() {
    let g = goal_for_summary();
    assert_eq!(
        render_goal_summary(&g),
        "Ship the deadline feature (status=active)"
    );
}

#[test]
fn goal_summary_surfaces_budget_and_iteration() {
    let g = goal_for_summary()
        .with_budget(Some(5_000))
        .with_pursuit(crate::goal::PursuitMode::Active { max_iterations: 8 })
        .spent_continuation(2_000);
    let out = render_goal_summary(&g);
    assert!(out.contains(", budget=5000"), "got: {out}");
    assert!(out.contains(", autonomous iteration 1/8"), "got: {out}");
}

/// The goal summary enters the SYSTEM PROMPT, which is the prefix of every
/// message-level prompt-cache breakpoint. It must therefore be a pure function
/// of the goal — no wall clock. It still tells the model a deadline EXISTS; the
/// remaining time is delivered every turn on the transient tail message
/// (`live_deadline_status`), where changing bytes cost only themselves.
///
/// This test used to assert the opposite (`", deadline in ~1h30m"` rendered into
/// the prompt), which is precisely the bug: a countdown in the cached prefix
/// re-keys the entire conversation history on EVERY turn — cache write (1.25x)
/// instead of cache read (0.1x), for as long as the goal is alive.
#[test]
fn goal_summary_is_clock_free_so_the_cache_prefix_survives() {
    let now_ms = 1_000_000;
    let g = goal_for_summary().with_deadline_ms(Some(now_ms + 90 * 60 * 1_000));

    let out = render_goal_summary(&g);
    assert!(out.contains(", deadline set"), "got: {out}");
    assert!(
        !out.contains("~1h30m") && !out.contains("in ~"),
        "no countdown may reach the cached prefix; got: {out}"
    );

    // The load-bearing property, stated directly: two builds an hour apart are
    // byte-identical, so the prefix hash — and the whole conversation cache —
    // survives. Nothing about `render_goal_summary` can reintroduce a clock
    // without failing here.
    assert_eq!(render_goal_summary(&g), out);
}

#[test]
fn goal_summary_says_when_the_pursuit_is_parked() {
    use crate::goal::{Goal, PursuitMode};
    let task_parked = Goal::new("s", "obj", 0, 1_000)
        .with_pursuit(PursuitMode::Active { max_iterations: 5 })
        .with_wait_on_task("task-7".into(), Some("waiting on the build".into()), 1_000);
    let out = render_goal_summary(&task_parked);
    assert!(out.contains("parked"), "got: {out}");
    assert!(out.contains("task-7"), "got: {out}");

    let timer_parked = Goal::new("s", "obj", 0, 1_000)
        .with_pursuit(PursuitMode::Active { max_iterations: 5 })
        .with_wait_until(999_000, None, 1_000);
    let out = render_goal_summary(&timer_parked);
    assert!(out.contains("parked"), "got: {out}");
    // The remaining wait is clock-derived and belongs on the far side of the
    // prompt-cache breakpoint (`live_deadline_status`), never here: a byte
    // that changes every run would re-key the whole conversation prefix.
    assert!(!out.contains("999"), "no clock-derived bytes here: {out}");
}

#[test]
fn an_unparked_goal_summary_is_byte_identical_to_before() {
    use crate::goal::{Goal, PursuitMode};
    let g = Goal::new("s", "Migrate auth", 0, 1_000)
        .with_pursuit(PursuitMode::Active { max_iterations: 5 });
    assert_eq!(
        render_goal_summary(&g),
        "Migrate auth (status=active, autonomous iteration 0/5)"
    );
}

#[test]
fn deadline_render_buckets_and_edges() {
    let now = 1_000_000_u64;
    // sub-minute → seconds
    assert_eq!(render_deadline(now + 30_000, now), "deadline in ~30s");
    // minutes bucket
    assert_eq!(render_deadline(now + 5 * 60_000, now), "deadline in ~5m");
    // hours+minutes bucket
    assert_eq!(
        render_deadline(now + (2 * 3600 + 15 * 60) * 1000, now),
        "deadline in ~2h15m"
    );
    // already past → blocked next hook
    assert_eq!(render_deadline(now - 1, now), "deadline passed");
    // exactly now → passed (>= guard)
    assert_eq!(render_deadline(now, now), "deadline passed");
    // no clock available → existence only, no misleading countdown
    assert_eq!(render_deadline(now + 60_000, 0), "deadline set");
}

#[test]
fn parked_countdown_is_rendered_relative_to_now() {
    // Same convention as `render_deadline`: no clock (0) degrades instead of
    // lying, and an elapsed park reads as due rather than negative.
    assert_eq!(render_park_wait(600_000, 0), "parked, wake time unknown");
    assert_eq!(render_park_wait(600_000, 300_000), "parked, ~5m left");
    assert_eq!(render_park_wait(600_000, 600_001), "parked, wake due");
}

/// The terminal settle is owed on BOTH arms of a finished run.
///
/// `AgentHarnessRunner::run` used to return the harness error through a
/// `run_result.map_err(..)?` placed *above* the settle, so a run that failed
/// after doing work never built a `FlowOutcome`: the gateway synthesized
/// `FlowOutcome::default()` and the terminal `RunComplete` frame claimed
/// `terminate_reason: "completed"`, 0 tokens, 0 loops, no cost and no tool
/// timeline. `TerminateReason::ReactiveCompactExhausted` — whose only two
/// producers set it and immediately return `Err` — could therefore never
/// reach any renderer at all.
///
/// Source-level because runtime cannot tell the two apart: "the failure arm
/// settled" and "the failure arm never ran" produce the same *type*, and
/// separating them needs a full orchestrator + failing-provider rig. The
/// invariant is positional, so a positional check is the honest instrument.
///
/// Comments and `#[cfg(test)]` code are stripped first — the paragraph above
/// names both markers, and a guard its own prose can satisfy is not a guard.
#[test]
fn the_terminal_settle_runs_on_both_arms_of_a_finished_run() {
    assert!(settles_both_harness_results(include_str!("runner_impl.rs")));
}

fn settles_both_harness_results(source: &str) -> bool {
    use syn::visit::{self, Visit};
    use syn::{Expr, Pat, Stmt};

    fn is_method(call: &syn::ExprMethodCall, receiver: &str, method: &str) -> bool {
        call.method == method
            && matches!(&*call.receiver, Expr::Path(path) if path.path.is_ident(receiver))
    }

    #[derive(Default)]
    struct Runner<'a>(Option<&'a syn::Block>);

    impl<'ast> Visit<'ast> for Runner<'ast> {
        fn visit_impl_item_fn(&mut self, method: &'ast syn::ImplItemFn) {
            if method.sig.ident == "run" {
                assert!(
                    self.0.replace(&method.block).is_none(),
                    "ambiguous harness run body"
                );
            }
        }
    }

    #[derive(Default)]
    struct Checks {
        settles: usize,
        receipts: usize,
        early_exit: bool,
    }

    impl<'ast> Visit<'ast> for Checks {
        fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
            self.settles += usize::from(is_method(call, "cb", "on_complete_with_outcome"));
            visit::visit_expr_method_call(self, call);
        }

        fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
            if let Expr::Path(path) = &*call.func {
                self.receipts += usize::from(
                    path.path
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "record_input_block"),
                );
            }
            visit::visit_expr_call(self, call);
        }

        fn visit_expr_try(&mut self, _: &'ast syn::ExprTry) {
            self.early_exit = true;
        }

        fn visit_expr_return(&mut self, _: &'ast syn::ExprReturn) {
            self.early_exit = true;
        }

        fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
    }

    let file = syn::parse_file(source).expect("harness runner parses");
    let mut runner = Runner::default();
    runner.visit_file(&file);
    let Some(body) = runner.0 else { return false };
    fn runs_harness(expr: &Expr) -> bool {
        let mut inner = expr;
        for (path, arity) in [
            ("crate::context::compact::progress::scope", 4),
            ("crate::session::continuity::export::with_run", 4),
            ("crate::session::continuity::binding::with_binding", 6),
        ] {
            let Expr::Call(call) = inner else {
                return false;
            };
            let Expr::Path(callee) = &*call.func else {
                return false;
            };
            if call.args.len() != arity
                || !callee
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .eq(path.split("::"))
            {
                return false;
            }
            inner = &call.args[arity - 1];
        }
        matches!(inner, Expr::MethodCall(method) if is_method(method, "harness", "run"))
    }
    let Some(run) = body.stmts.iter().position(|stmt| {
        matches!(stmt, Stmt::Local(local) if matches!(&local.pat, Pat::Ident(id) if id.ident == "run_result")
            && local.init.as_ref().is_some_and(|init| matches!(&*init.expr, Expr::Await(call)
                if runs_harness(&call.base))))
    }) else {
        return false;
    };
    let Some(settle) = body.stmts.iter().position(|stmt| {
        matches!(stmt, Stmt::Expr(Expr::MethodCall(call), _) if is_method(call, "cb", "on_complete_with_outcome"))
    }) else {
        return false;
    };
    if run >= settle {
        return false;
    }
    let mut checks = Checks::default();
    checks.visit_block(body);
    let mut before_settle = Checks::default();
    for stmt in &body.stmts[run + 1..settle] {
        before_settle.visit_stmt(stmt);
    }
    let mut ok_receipt = Checks::default();
    for stmt in &body.stmts[run + 1..settle] {
        if let Stmt::Expr(Expr::If(branch), _) = stmt {
            if matches!(&*branch.cond, Expr::MethodCall(call) if is_method(call, "run_result", "is_ok"))
            {
                ok_receipt.visit_block(&branch.then_branch);
            }
        }
    }
    // Exactly one terminal emission for both outcomes, with no early error
    // propagation and exactly one receipt under the success-only gate.
    checks.settles == 1
        && !before_settle.early_exit
        && checks.receipts == 1
        && ok_receipt.receipts == 1
        && matches!(body.stmts.last(), Some(Stmt::Expr(Expr::MethodCall(call), None))
            if is_method(call, "run_result", "map"))
}

#[test]
fn the_settle_guard_rejects_early_error_propagation_and_ungated_receipts() {
    let source = include_str!("runner_impl.rs");
    for (needle, replacement) in [
        (
            "let mut run_result = run_result.map_err",
            "run_result?; let mut run_result = run_result.map_err",
        ),
        ("if run_result.is_ok() {", "if run_result.is_err() {"),
        (
            "continuity::export::with_run(",
            "continuity::export::other(",
        ),
        (
            "continuity::binding::with_binding(",
            "continuity::binding::other(",
        ),
        ("harness.run(&session_id", "other.run(&session_id"),
        (
            "cb.on_complete_with_outcome(&outcome);",
            "if run_result.is_ok() { cb.on_complete_with_outcome(&outcome); }",
        ),
    ] {
        let changed = source.replacen(needle, replacement, 1);
        assert_ne!(changed, source);
        assert!(!settles_both_harness_results(&changed));
    }
    let formatted = source.replace(
        "run_result.map(|()| outcome)",
        "run_result\n    .map( |()| outcome )",
    );
    assert!(settles_both_harness_results(&formatted));
}

// -- the failure arm settles: end-to-end ---------------------------------

/// Assemble a runner whose only provider fails on every call, so `run()`
/// reaches its error arm having actually entered the loop — the shape the
/// source-level guard above can only check positionally.
///
/// Every optional collaborator is `None`: this fixture exercises the run
/// pipeline's terminal settle, not its context / memory / skill wiring.
fn runner_with_failing_provider(
    session_service: std::sync::Arc<dyn SessionService>,
    agent_id: &str,
) -> AgentHarnessRunner {
    let registry = std::sync::Arc::new(AgentRegistry::new());
    registry.register(crate::agents::AgentDef::new(
        agent_id,
        crate::agents::AgentMode::Primary,
    ));
    // Authentication, not a network blip: the failover / retry layers treat a
    // bad key as terminal, so the loop gives up on the first call instead of
    // spending the test's wall clock on backoff.
    let provider: std::sync::Arc<dyn AiProvider> = std::sync::Arc::new(
        crate::providers::MockProvider::new("never returned")
            .with_name("settle-probe-provider")
            .with_error(crate::providers::MockError::Authentication(
                "invalid api key".into(),
            )),
    );
    runner_with_default_provider(session_service, registry, provider)
}

/// Runner literal shared by fixtures: every optional collaborator `None`,
/// `provider` as the Core default.
fn runner_with_default_provider(
    session_service: std::sync::Arc<dyn SessionService>,
    registry: std::sync::Arc<AgentRegistry>,
    provider: std::sync::Arc<dyn AiProvider>,
) -> AgentHarnessRunner {
    AgentHarnessRunner {
        agent_registry: registry,
        session_service,
        tool_service: std::sync::Arc::new(crate::tools::NullToolService::new()),
        tool_descriptor_lookup: None,
        default_provider: std::sync::Arc::new(
            crate::providers::default_handle::StaticDefault::new(provider),
        ),
        named_providers: HashMap::new(),
        verifier_chain: None,
        context_budget_config: None,
        context_budget_refiner: None,
        skill_system: None,
        guardrails: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        default_max_iterations: 2,
        default_prompt_mode: crate::thinker::prompt_mode::PromptMode::Minimal,
        power: None,
        memory_context_provider: None,
        raw_memory_store: None,
        memory_project_scoped: false,
        tool_catalog: None,
        session_epoch_registrar: None,
        cheap_provider: None,
        mcp_handle: None,
        prompt_extra_files: None,
        parallel_tool_concurrency: None,
        primary_context_window: None,
        estimate_overhead_cache: std::sync::Arc::new(
            crate::orchestrator::harness_bridge::context_estimate::OverheadCache::default(),
        ),
        response_language: None,
    }
}

#[tokio::test]
async fn i18n_ui_switch_preserves_model_input_bytes() {
    use crate::config::types::GeneralConfig;
    use crate::providers::MockProvider;

    async fn render(
        runner: &mut AgentHarnessRunner,
        general: &GeneralConfig,
        session: &SessionId,
        provider: &MockProvider,
    ) -> String {
        runner.response_language = general.effective_response_language().map(str::to_owned);
        runner
            .build_system_prompt(
                "i18n-agent",
                session,
                "Explain tides",
                provider,
                2,
                None,
                &crate::sandbox::factory::NoopSandbox,
                None,
                false,
                None,
                None,
                &crate::thinker::TurnEnvelope::none(),
            )
            .await
            .expect("registered agent produces a system prompt")
            .0
    }

    let mut runner = runner_with_failing_provider(fresh_service(), "i18n-agent");
    let session = SessionKey::ephemeral("i18n-agent");
    let provider = MockProvider::new("unused");
    let mut general: GeneralConfig = toml::from_str("language = 'zh-Hans'").unwrap();
    let before = render(&mut runner, &general, &session, &provider).await;
    assert!(before.contains("Chinese (Simplified)"));
    general.language = Some("en".into());
    let after = render(&mut runner, &general, &session, &provider).await;
    assert_eq!(before.as_bytes(), after.as_bytes());
    general.response_language = Some("auto".into());
    let automatic = render(&mut runner, &general, &session, &provider).await;
    assert!(!automatic.contains("## Response Language"));
}

fn probe_spec(agent_id: &str) -> std::sync::Arc<FlowSpec> {
    std::sync::Arc::new(FlowSpec {
        id: format!("{agent_id}-flow"),
        description: "terminal settle probe".into(),
        agent: agent_id.to_string(),
        brain: crate::orchestrator::flow_spec::BrainRef::Default,
        session_strategy: crate::orchestrator::flow_spec::SessionStrategy::Reuse,
        overrides: crate::orchestrator::flow_spec::FlowOverrides::default(),
    })
}

/// Drive a whole run against a provider that always fails and return both
/// halves of the contract: what `run()` returned, and every event the flow's
/// broadcast channel carried.
async fn run_until_it_fails(
    agent_id: &str,
) -> (Result<FlowOutcome, FlowError>, Vec<FlowStreamEvent>) {
    run_failing_provider_with_service(agent_id, fresh_service()).await
}

async fn run_failing_provider_with_service(
    agent_id: &str,
    service: std::sync::Arc<dyn SessionService>,
) -> (Result<FlowOutcome, FlowError>, Vec<FlowStreamEvent>) {
    let runner = runner_with_failing_provider(service, agent_id);
    let (tx, mut rx) = broadcast::channel::<FlowStreamEvent>(256);
    let key = SessionKey::ephemeral(agent_id).to_key_string();

    let result = runner
        .run(
            key,
            probe_spec(agent_id),
            FlowInput::Prompt("does not matter".into()),
            std::sync::Arc::new(crate::sandbox::factory::NoopSandbox),
            tx,
            CancellationToken::new(),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            crate::thinker::TurnEnvelope::default(),
            None,
            "probe-run".to_string(),
            None,
        )
        .await;

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    (result, events)
}

#[tokio::test]
async fn failed_run_finish_never_broadcasts_a_completion() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER reject_finish BEFORE INSERT ON session_events
        WHEN NEW.event_type = 'run_finished' BEGIN SELECT RAISE(ABORT, 'terminal refused'); END;",
    )
    .unwrap();
    let service =
        InProcessActorSessionService::new(std::sync::Arc::new(SqliteEventStore::new(conn)));
    let (result, events) =
        run_failing_provider_with_service("terminal-refused", std::sync::Arc::new(service)).await;
    assert!(
        matches!(result, Err(FlowError::ReceiptUnavailable)),
        "{result:?}"
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, FlowStreamEvent::Complete(_))));
}

#[tokio::test]
async fn final_binding_refuses_withdrawn_selection_and_reports_ignored_pin() {
    use crate::gateway::handlers::agent::{build_run_request, AgentRunParams};
    use crate::orchestrator::dispatch::RunModelDirective;
    use crate::providers::session_model_handle::{
        clear_session_model, get_session_model_snapshot, set_session_model,
        with_test_selectable_models, SelectableModelsSnapshot,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    struct Recorder {
        name: &'static str,
        calls: AtomicUsize,
        saw_inline_image: AtomicBool,
        saw_text_image_notice: AtomicBool,
    }
    impl Recorder {
        fn new(name: &'static str) -> Self {
            Self {
                name,
                calls: AtomicUsize::new(0),
                saw_inline_image: AtomicBool::new(false),
                saw_text_image_notice: AtomicBool::new(false),
            }
        }
    }
    impl AiProvider for Recorder {
        fn process<'a>(
            &'a self,
            payload: crate::providers::adapter::RequestPayload<'a>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                    > + Send
                    + 'a,
            >,
        > {
            use crate::providers::message::ContentBlock;
            self.calls.fetch_add(1, Ordering::Relaxed);
            for block in payload
                .messages
                .iter()
                .flat_map(|message| message.content_blocks())
            {
                match block {
                    ContentBlock::Image { .. } => {
                        self.saw_inline_image.store(true, Ordering::Relaxed)
                    }
                    ContentBlock::Text { text, .. }
                        if text.contains("not viewable by this model") =>
                    {
                        self.saw_text_image_notice.store(true, Ordering::Relaxed);
                    }
                    _ => {}
                }
            }
            Box::pin(async {
                Err(crate::providers::MockError::Authentication("fixture".into()).into())
            })
        }
        fn name(&self) -> &str {
            self.name
        }
        fn color(&self) -> &str {
            "#000000"
        }
        fn serving_provider_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(self.name.into())
        }
        fn serving_model_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some("codex-mini-latest".into())
        }
    }

    let agent_id = "withdrawal-fixture";
    let key = SessionKey::ephemeral(agent_id);
    let key_string = key.to_key_string();
    let mut config = crate::Config::default();
    let mut relay = crate::config::ProviderConfig::test_config("claude-sonnet-5.5");
    relay.context_window = Some(77_777);
    config.providers.insert("relay".into(), relay);
    let ready = std::collections::BTreeSet::from(["relay".to_string()]);
    let eligible = SelectableModelsSnapshot::from_config(&config, ready.clone(), &ready, |_| true);
    let relay = config.providers.remove("relay").unwrap();
    let withdrawn = SelectableModelsSnapshot::from_config(&config, ready.clone(), &ready, |_| true);
    config.providers.insert("relay".into(), relay);
    config.context_budget = Some(crate::ContextBudgetToml {
        enabled: true,
        ..Default::default()
    });

    let agents = Arc::new(AgentRegistry::new());
    agents.register(crate::agents::AgentDef::new(
        agent_id,
        crate::agents::AgentMode::Primary,
    ));
    let old = Arc::new(Recorder::new("relay"));
    let default = Arc::new(Recorder::new("default-route"));
    let mut runner = runner_with_default_provider(fresh_service(), agents, default.clone());
    runner.named_providers.insert("relay".into(), old.clone());
    runner.primary_context_window = Some(33_333);
    runner.context_budget_refiner =
        crate::orchestrator::deps_builder::build_context_budget_refiner(&config, "default-route");
    assert!(runner.context_budget_refiner.is_some());
    let (tx, mut rx) = broadcast::channel::<FlowStreamEvent>(256);
    let run = |directive: Option<RunModelDirective>, input| {
        runner.run(
            key_string.clone(),
            probe_spec(agent_id),
            input,
            Arc::new(crate::sandbox::factory::NoopSandbox),
            tx.clone(),
            CancellationToken::new(),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            crate::thinker::TurnEnvelope::default(),
            directive,
            uuid::Uuid::new_v4().to_string(),
            None,
        )
    };

    let selected = with_test_selectable_models(Some(eligible.clone()), async {
        let params: AgentRunParams = serde_json::from_value(serde_json::json!({
            "input": "hi", "model_override": {"kind":"qualified", "provider":"relay", "model":"claude-sonnet-5.5"}
        })).unwrap();
        let request = build_run_request("early-validation".into(), &key, params, None, None, &Default::default()).await.unwrap();
        request.validate_dispatch_model().unwrap();
        request.run_model_directive()
    }).await;
    // The gateway check passed, but withdrawal happens before the real
    // runner acquires its transport. Both transport mounts still exist.
    assert!(
        matches!(with_test_selectable_models(Some(withdrawn.clone()), run(selected, FlowInput::Prompt("hi".into()))).await,
        Err(FlowError::ProviderUnavailable(provider)) if provider == "relay")
    );
    assert_eq!(old.calls.load(Ordering::Relaxed), 0);
    assert_eq!(default.calls.load(Ordering::Relaxed), 0);
    assert!(rx.try_recv().is_err());

    set_session_model(
        &key_string,
        Some("relay".into()),
        "claude-sonnet-5.5".into(),
    );
    let before = get_session_model_snapshot(&key_string);
    let image = crate::gateway::channel::Attachment {
        id: "vision-test".into(),
        mime_type: "image/png".into(),
        filename: Some("photo.png".into()),
        size: None,
        url: None,
        path: None,
        data: Some(vec![0x89, 0x50, 0x4e, 0x47]),
        is_voice_note: false,
        is_video_note: false,
    };
    let media = Arc::new(crate::media::processor::PendingMedia::new(
        Arc::new(crate::media::processor::MediaProcessor::new(None, None)),
        vec![image],
    ));
    let input = FlowInput::PendingAttachments {
        message: crate::session::events::MessageContent {
            text: "describe the image".into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        media,
    };
    let spec = probe_spec(agent_id);
    let estimate = || runner.estimate_context(&key, &spec);
    let active_estimate = with_test_selectable_models(Some(eligible), async {
        let pin = before.pref.as_ref().unwrap();
        assert!(crate::providers::session_model_handle::validate_persisted_model(pin).is_ok());
        assert!(
            crate::providers::capabilities_for(&pin.model)
                .unwrap()
                .supports_vision
        );
        estimate().await.unwrap()
    })
    .await;
    assert_eq!(active_estimate.window_tokens, 77_777);
    let stale_estimate = with_test_selectable_models(Some(withdrawn.clone()), estimate())
        .await
        .unwrap();
    assert_eq!(stale_estimate.window_tokens, 33_333);
    assert_eq!(old.calls.load(Ordering::Relaxed), 0);
    assert_eq!(default.calls.load(Ordering::Relaxed), 0);
    // The gateway holds pending image data when the pin is withdrawn. The
    // runner's text-only default must get a description marker, not pixels.
    let _ = with_test_selectable_models(Some(withdrawn), run(None, input)).await;
    let after = get_session_model_snapshot(&key_string);
    clear_session_model(&key_string);
    assert_eq!(after.pref, before.pref);
    assert_eq!(after.generation, before.generation);
    assert!(
        matches!(rx.try_recv(), Ok(FlowStreamEvent::ModelResolved(info))
        if info.is_fallback && info.original_model.as_deref() == Some("claude-sonnet-5.5")
            && info.provider == "default-route" && info.model == "codex-mini-latest")
    );
    assert_eq!(old.calls.load(Ordering::Relaxed), 0);
    assert!(default.calls.load(Ordering::Relaxed) > 0);
    assert!(!default.saw_inline_image.load(Ordering::Relaxed));
    assert!(default.saw_text_image_notice.load(Ordering::Relaxed));

    // Flow budget configuration follows the declared provider key even when
    // the transport's live provider hint names a different endpoint.
    runner
        .named_providers
        .insert("relay".into(), default.clone());
    let mut custom = spec.as_ref().clone();
    custom.brain = crate::orchestrator::flow_spec::BrainRef::Strict {
        provider: "relay".into(),
        model: Some("claude-sonnet-5.5".into()),
    };
    let flow_id = custom.id.clone();
    let registry = crate::orchestrator::flow_registry::FlowRegistry::new(
        std::collections::HashMap::from([(flow_id.clone(), Arc::new(custom))]),
    );
    let orchestrator = crate::orchestrator::Orchestrator::new(
        Arc::new(registry),
        Arc::new(std::collections::HashMap::from([(
            agent_id.into(),
            flow_id,
        )])),
        fresh_service(),
        crate::orchestrator::sandbox_factory::build_sandbox_factory(Arc::new(|_| {
            unreachable!("context estimate does not start a sandbox")
        })),
        Arc::new(runner),
    );
    assert_eq!(
        orchestrator
            .estimate_context(&key)
            .await
            .unwrap()
            .window_tokens,
        77_777
    );
    assert_eq!(old.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn cancelling_blocked_attachment_preparation_leaves_the_session_empty_and_dispatchable() {
    let result = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(run_blocked_attachment_cancellation());
        })
        .unwrap()
        .join();
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

async fn run_blocked_attachment_cancellation() {
    use crate::media::cache::CachedMedia;
    use crate::media::processor::{MediaProcessor, PendingMedia};
    use crate::media::{TranscriptionResult, TranscriptionService};
    use crate::orchestrator::{build_sandbox_factory, FlowRegistry, FlowRequest, Orchestrator};
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;

    struct BlockedTranscription {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }
    #[async_trait::async_trait]
    impl TranscriptionService for BlockedTranscription {
        async fn transcribe(
            &self,
            _audio: &CachedMedia,
            _language: Option<&str>,
        ) -> anyhow::Result<TranscriptionResult> {
            self.started.notify_one();
            self.release.notified().await;
            Ok(TranscriptionResult {
                text: "transcript".into(),
                language: None,
            })
        }
    }

    struct LiveHint(std::sync::atomic::AtomicBool);
    impl AiProvider for LiveHint {
        fn process<'a>(
            &'a self,
            _payload: crate::providers::adapter::RequestPayload<'a>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async {
                Err(crate::providers::MockError::Authentication("fixture".into()).into())
            })
        }
        fn name(&self) -> &str {
            "live-hint"
        }
        fn color(&self) -> &str {
            "#000000"
        }
        fn serving_model_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
            let switched = self.0.load(std::sync::atomic::Ordering::SeqCst);
            Some(
                if switched {
                    "after-switch"
                } else {
                    "before-switch"
                }
                .into(),
            )
        }
    }

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let processor = Arc::new(MediaProcessor::new(
        Some(Box::new(BlockedTranscription {
            started: started.clone(),
            release: release.clone(),
        })),
        None,
    ));
    let pending_media = || {
        Arc::new(PendingMedia::new(
            processor.clone(),
            vec![crate::gateway::channel::Attachment {
                id: "blocked-audio".into(),
                mime_type: "audio/mp3".into(),
                filename: Some("voice.mp3".into()),
                size: None,
                url: None,
                path: None,
                data: Some(vec![0xFF, 0xFB]),
                is_voice_note: false,
                is_video_note: false,
            }],
        ))
    };
    let service = fresh_service();
    let agent_id = "blocked-attachment-fixture";
    let key = SessionKey::ephemeral(agent_id);
    let spec = probe_spec(agent_id);
    let provider = Arc::new(LiveHint(false.into()));
    let agents = Arc::new(AgentRegistry::new());
    agents.register(crate::agents::AgentDef::new(
        agent_id,
        crate::agents::AgentMode::Primary,
    ));
    let orch = Orchestrator::new(
        Arc::new(FlowRegistry::new(HashMap::from([(
            spec.id.clone(),
            spec.clone(),
        )]))),
        Arc::new(HashMap::from([(agent_id.into(), spec.id.clone())])),
        service.clone(),
        build_sandbox_factory(Arc::new(|_| {
            Ok(Arc::new(crate::sandbox::factory::NoopSandbox))
        })),
        Arc::new(runner_with_default_provider(
            service.clone(),
            agents,
            provider.clone(),
        )),
    );
    let request = |input| FlowRequest {
        flow_id: None,
        agent_id: agent_id.into(),
        run_id: uuid::Uuid::new_v4().to_string(),
        input,
        channel: None,
        session_hint: Some(key.to_key_string()),
        scope: crate::scope::FlowScope::unscoped(),
        parent_session: None,
        depth: 0,
        tool_service: None,
        trace_sink: None,
        event_tx: None,
        interaction_manifest: None,
        workspace_override: None,
        max_iterations_override: None,
        transient_context: None,
        think_level: None,
        envelope: crate::thinker::TurnEnvelope::none(),
        model_directive: None,
        telecom_public: None,
    };
    let with_audio = |text: &str| FlowInput::PendingAttachments {
        message: crate::session::events::MessageContent {
            text: text.into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        media: pending_media(),
    };
    let first = orch
        .dispatch(request(with_audio("transcribe this")))
        .await
        .unwrap();
    assert_eq!(first.session_key, key.to_key_string());
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    first.cancel.cancel();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), first.completion)
            .await
            .unwrap()
            .unwrap(),
        Err(FlowError::Cancelled)
    ));
    assert!(service
        .get_events(&key, None, None)
        .await
        .unwrap()
        .is_empty());

    let second = orch
        .dispatch(request(with_audio("try again")))
        .await
        .expect("cancelled runner released its session lock");
    assert_eq!(second.session_key, key.to_key_string());
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    provider.0.store(true, std::sync::atomic::Ordering::SeqCst);
    release.notify_one();
    // The mock provider intentionally refuses, but the new run must finish
    // and seed its own prompt rather than inheriting the cancelled turn.
    let outcome = tokio::time::timeout(Duration::from_secs(5), second.completion)
        .await
        .unwrap()
        .unwrap();
    assert!(
        outcome.is_err(),
        "the default fixture refuses every request"
    );
    let events = service.get_events(&key, None, None).await.unwrap();
    let prompts: Vec<_> = events
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::UserMessage { content, .. } => Some(content.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(prompts, ["try again"]);
    let saved_model = events.iter().find_map(|record| match &record.event {
        SessionEvent::RunStarted {
            envelope: Some(envelope),
            ..
        } => envelope.model.as_deref(),
        _ => None,
    });
    assert_eq!(saved_model, Some("after-switch"));
}

/// The behavioural half of `the_terminal_settle_runs_on_both_arms_of_a_finished_run`.
///
/// A provider that fails on every call ends the run in `Err` *after* the loop
/// has started, which is precisely the case that used to produce no
/// `FlowOutcome` at all: the gateway synthesized `FlowOutcome::default()` and
/// the terminal frame told four live renderers the run had `completed`.
///
/// This is the rig the earlier round said did not exist. It does now, and it
/// pins the effect (a `Complete` frame reached the channel) rather than the
/// call (`on_complete_with_outcome` was invoked).
#[tokio::test]
async fn a_run_that_fails_inside_the_loop_still_broadcasts_its_outcome() {
    let (result, events) = run_until_it_fails("settle-probe-broadcast").await;

    assert!(
        result.is_err(),
        "the fixture's only provider rejects every call; got {result:?}"
    );

    let outcomes: Vec<&FlowOutcome> = events
        .iter()
        .filter_map(|e| match e {
            FlowStreamEvent::Complete(o) => Some(o),
            _ => None,
        })
        .collect();
    assert_eq!(
        outcomes.len(),
        1,
        "a finished run owes exactly one terminal frame on either arm; got {}",
        outcomes.len()
    );
}

/// The reason a failed run reports must not be this enum's `Default`.
///
/// `FlowOutcome::terminate_reason` defaults to `Completed`, and until
/// `TerminateReason::Failed` existed that default was also what an unrecorded
/// failure reported — so `aleph exec`, `aleph watch`, the TUI footer and the
/// channel cap-notice all read a crashed run as a clean finish.
#[tokio::test]
async fn a_failed_run_does_not_report_itself_completed() {
    let (result, events) = run_until_it_fails("settle-probe-reason").await;
    assert!(result.is_err(), "got {result:?}");

    let outcome = events
        .iter()
        .find_map(|e| match e {
            FlowStreamEvent::Complete(o) => Some(o),
            _ => None,
        })
        .expect("the failure arm must settle; see the sibling test");

    assert_eq!(
        outcome.terminate_reason,
        crate::orchestrator::dispatch::TerminateReason::Failed,
        "a run that died without recording a cause of its own reports `Failed`"
    );
    assert_eq!(
        outcome.terminate_reason.as_static_str(),
        "failed",
        "the wire token every client-side label map keys on"
    );
    assert!(
        !outcome.hit_limit,
        "a crash is not a cap — surfaces that gate on this flag advise raising \
         a budget, which is wrong advice for a provider failure"
    );
}

/// The bridge fills in `Failed` only when the loop recorded nothing, and
/// `Completed` is what "recorded nothing" looks like. That reading is only
/// sound while no site ever *assigns* `Completed` — the field is initialised
/// to it in `AgentHarness::new` and then only ever moved off it.
///
/// If a cap site ever starts writing `Completed` deliberately, the bridge would
/// silently relabel that run `Failed` whenever it also returned `Err`. Nothing
/// else in the tree would notice.
///
/// Walks the whole crate rather than naming the files that record reasons
/// today: `set_terminate_reason` is `pub(crate)`, so the next writer can land
/// anywhere, and a guard that lists its own inputs is blind to exactly the
/// member that was added after it was written.
///
/// The window per call site is the call's own balanced parentheses, not a line
/// count — `think.rs` spells the argument fully-qualified across three lines,
/// and a fixed window would either miss it or read into the next statement.
///
/// The scan reads PRODUCTION code only: `production_code_text` returns an
/// empty string for a declared test module, so a file under `src/` that is
/// test code cannot come back as "100% production" and be scanned as if it
/// shipped. It also blanks every literal's payload, so a `)` inside a string
/// can no longer truncate the argument window.
#[test]
fn no_site_records_a_completed_terminate_reason() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sites = 0usize;
    for (path, src) in crate::utils::source_scan::rust_sources_under(&root) {
        let code =
            crate::utils::source_scan::production_code_text(std::path::Path::new(&path), &src);
        let bytes = code.as_bytes();
        for (at, _) in code.match_indices("set_terminate_reason(") {
            let open = at + "set_terminate_reason".len();
            let mut depth = 0i32;
            let mut end = open;
            for (i, b) in bytes.iter().enumerate().skip(open) {
                match b {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let arg = &code[open..=end];
            sites += 1;
            assert!(
                !arg.contains("TerminateReason::Completed"),
                "{path} assigns `Completed`. The orchestrator bridge reads a \
                 still-default reason on the error arm as `Failed`; a deliberate \
                 `Completed` write would be indistinguishable from that default. \
                 Offending call: {arg}"
            );
        }
    }
    // The floor is derived from the production call sites the scanner above
    // now sees. Eight `set_terminate_reason(` occurrences exist in production
    // code: the definition and `force_done` in `src/harness/agent.rs`, two in
    // `src/harness/agent/control.rs` (cancel, repeated truncation), and four
    // in `src/harness/agent/think.rs` (halt, the two degraded endings, rescue
    // exhaustion). The floor of 7 sits one below that count, so one site can be
    // removed without the guard going blind while a bulk deletion still trips it.
    assert!(
        sites >= 7,
        "expected the harness loop's cap sites to still record reasons; found \
         only {sites} `set_terminate_reason` calls, so this guard is watching \
         an empty set"
    );
}

/// Drive one run on the failing-provider rig with the context-budget handles
/// boot would build from `config`, and report whether the run measured its
/// prompt's message split — the effect only a live `HarnessDeps.context_budget`
/// produces (`ContextBudget::before_turn` publishes it before the provider is
/// called, so the failing provider does not hide it).
async fn run_measures_its_messages(agent_id: &str, config: &crate::config::Config) -> bool {
    let registry = crate::thinker::prompt_size_registry::install_test_prompt_size_registry();
    let mut runner = runner_with_failing_provider(fresh_service(), agent_id);
    runner.context_budget_config =
        crate::orchestrator::build_context_budget_config(config, "primary", &[]);
    runner.context_budget_refiner =
        crate::orchestrator::build_context_budget_refiner(config, "primary");
    let key = SessionKey::ephemeral(agent_id).to_key_string();
    let (tx, _rx) = broadcast::channel::<FlowStreamEvent>(256);
    let result = runner
        .run(
            key.clone(),
            probe_spec(agent_id),
            FlowInput::Prompt("measure me".into()),
            std::sync::Arc::new(crate::sandbox::factory::NoopSandbox),
            tx,
            CancellationToken::new(),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            crate::thinker::TurnEnvelope::default(),
            None,
            "budget-probe-run".to_string(),
            None,
        )
        .await;
    assert!(
        result.is_err(),
        "the rig's provider rejects every call; got {result:?}"
    );
    let record = registry
        .latest(&key)
        .expect("the runner records a prompt-size row for every run");
    record.messages.is_some()
}

/// Default on, end to end: a config that never wrote `[context_budget]` gives
/// the run a live context budget, and an explicit `enabled = false` does not.
///
/// Asserts the effect (the run measured its message split), not the handle —
/// dropping the builder's result on the way to the runner turns this red.
#[tokio::test]
async fn a_config_without_a_context_budget_section_runs_with_one() {
    let no_section = crate::config::Config::default();
    assert!(no_section.context_budget.is_none());
    assert!(
        run_measures_its_messages("default-on-budget-probe", &no_section).await,
        "a missing [context_budget] must reach the harness as a live budget"
    );

    let opted_out = crate::config::Config {
        context_budget: Some(crate::ContextBudgetToml {
            enabled: false,
            ..crate::ContextBudgetToml::default()
        }),
        ..crate::config::Config::default()
    };
    assert!(
        !run_measures_its_messages("opted-out-budget-probe", &opted_out).await,
        "an explicit enabled = false must leave the run without a budget"
    );
}

/// Context management on by default reaches the system prompt too: a default
/// install's prompt gets the window-sized char cap and a token hard gate,
/// while an explicit `enabled = false` keeps the legacy fixed cap with no gate.
#[test]
fn a_default_install_sizes_and_gates_the_system_prompt() {
    use crate::thinker::prompt_budget::TokenBudget;
    let run_budget = |config: &crate::config::Config| {
        crate::orchestrator::build_context_budget_config(config, "primary", &[])
            .map(|c| c.token_budget)
    };

    let window = run_budget(&crate::config::Config::default()).expect("on by default");
    let on = system_prompt_budget(Some(window), None);
    let sized = TokenBudget::from_context_window(window);
    assert!(on.max_total_tokens.is_some(), "the token hard gate is on");
    assert_eq!(on.max_total_tokens, sized.max_total_tokens);
    assert_eq!(on.max_total_chars, sized.max_total_chars);

    let opted_out = crate::config::Config {
        context_budget: Some(crate::ContextBudgetToml {
            enabled: false,
            ..crate::ContextBudgetToml::default()
        }),
        ..crate::config::Config::default()
    };
    let off = system_prompt_budget(run_budget(&opted_out), None);
    assert_eq!(
        off.max_total_tokens, None,
        "no token gate when switched off"
    );
    assert_eq!(off.max_total_chars, TokenBudget::default().max_total_chars);
}

/// G1b. Program order — thinking, then the turn boundary, then text —
/// survives into seq order through the one drain, with every frame produced
/// by its REAL producer: `BroadcastCallback` for the reasoning and text
/// frames, `AgentTraceEmitSink::on_trace` for the turn boundary. The three
/// calls run back to back on this current-thread runtime with no `.await`
/// between them, so the channel's delivery order is the emission order, and
/// the drain stamps `seq` in that order.
///
/// What makes it red: any producer that defers its send to another task. The
/// pre-2026-09-23 sink queued trace events on its own mpsc and emitted them
/// from a spawned task, so the `agent_trace` frame took its seq there — absent
/// from this drain, or stamped after the `response_chunk` it should precede.
/// Lives here rather than beside the sink because `BroadcastCallback` is
/// private to `harness_bridge`; the sink and the drain are crate-visible.
#[tokio::test]
async fn trace_frames_keep_their_place_in_the_run_seq_order() {
    use crate::gateway::event_emitter::{CollectingEventEmitter, EventEmitter, StreamEvent};
    use crate::gateway::execution_engine::event_drain::{emit_flow_event, DrainState};
    use crate::gateway::execution_engine::AgentTraceEmitSink;
    use crate::harness::trace::LoopTraceEvent;
    use crate::harness::{NoopTraceSink, TraceSink};
    use crate::orchestrator::flow_event_channel;
    use crate::sync_primitives::AtomicU64;

    let (tx, mut rx) = flow_event_channel();
    let mut cb = super::callback::BroadcastCallback::new(tx.clone(), 200_000);
    let sink = AgentTraceEmitSink::new(Arc::new(NoopTraceSink), &tx, Arc::new(AtomicU64::new(1)));

    cb.on_reasoning("thinking");
    sink.on_trace(&LoopTraceEvent::TurnStarted { iteration: 2 });
    cb.on_delta("hello");

    let inner = Arc::new(CollectingEventEmitter::new());
    let emitter: Arc<dyn EventEmitter> = inner.clone();
    let state = Arc::new(Mutex::new(DrainState::default()));
    while let Ok(ev) = rx.try_recv() {
        emit_flow_event(ev, &emitter, "run-order", &state)
            .await
            .expect("drain ok");
    }

    let frames: Vec<(&str, u64)> = inner
        .events()
        .await
        .iter()
        .map(|e| match e {
            StreamEvent::Reasoning { seq, .. } => ("reasoning", *seq),
            StreamEvent::AgentTrace { seq, .. } => ("agent_trace", *seq),
            StreamEvent::ResponseChunk { seq, .. } => ("response_chunk", *seq),
            other => panic!("unexpected frame {other:?}"),
        })
        .collect();
    assert_eq!(
        frames.iter().map(|f| f.0).collect::<Vec<_>>(),
        ["reasoning", "agent_trace", "response_chunk"],
        "{frames:?}"
    );
    assert!(
        frames.windows(2).all(|w| w[0].1 < w[1].1),
        "seq must be strictly increasing in emission order: {frames:?}"
    );
    drop((cb, sink, tx));
}

/// The run's markers carry the id the ENGINE gave the run — the one
/// `execute()` stamps on its `AssistantRunMeta` — read back from the log,
/// not from the call. A locally-minted marker id (ruling A5, until
/// 2026-09-24) made every by-id reader miss: a synthesized stamp and the
/// late meta read as two runs and the session was billed twice (F1).
/// The provider fails, so the run ends on the error arm — which is also
/// the arm that must still close its bracket.
#[tokio::test]
async fn the_run_markers_carry_the_engine_run_id() {
    let service = fresh_service();
    let runner = runner_with_failing_provider(service.clone(), "marker-id-probe");
    let (tx, _rx) = broadcast::channel::<FlowStreamEvent>(256);
    let key = SessionKey::ephemeral("marker-id-probe");

    let _ = runner
        .run(
            key.to_key_string(),
            probe_spec("marker-id-probe"),
            FlowInput::Prompt("x".into()),
            std::sync::Arc::new(crate::sandbox::factory::NoopSandbox),
            tx,
            CancellationToken::new(),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            crate::thinker::TurnEnvelope::default(),
            None,
            "engine-run-42".to_string(),
            None,
        )
        .await;

    let markers: Vec<(&'static str, String)> = service
        .get_events(&key, None, None)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|r| match r.event {
            SessionEvent::RunStarted { run_id, .. } => Some(("start", run_id)),
            SessionEvent::RunFinished { run_id, .. } => Some(("finish", run_id)),
            _ => None,
        })
        .collect();
    assert_eq!(
        markers,
        vec![
            ("start", "engine-run-42".to_string()),
            ("finish", "engine-run-42".to_string()),
        ],
        "one bracket, both markers under the engine's run id"
    );
}

// -- public telecom run fixture ------------------------------------------

/// Runner whose OWNER session service already holds `canary` in a prior owner
/// turn, with `provider` as the Core default. Used by
/// `public_run::tests` to prove the public path never reads owner history.
pub(super) async fn runner_with_provider_for_public(
    provider: std::sync::Arc<dyn AiProvider>,
    canary: &str,
) -> (AgentHarnessRunner, SessionKey) {
    let service = fresh_service();
    let sid = SessionKey::ephemeral("owner-main");
    service.attach(sid.clone()).await.expect("attach owner");
    let turn = uuid::Uuid::new_v4();
    service
        .emit_event(
            &sid,
            crate::session::events::SessionEvent::UserMessage {
                turn_id: turn,
                content: crate::session::events::MessageContent {
                    text: format!("owner secret: {canary}"),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                at: crate::session::events::now_ms(),
                synthetic: false,
                author_user_id: None,
            },
        )
        .await
        .expect("plant owner canary");
    let registry = std::sync::Arc::new(AgentRegistry::new());
    (
        runner_with_default_provider(service, registry, provider),
        sid,
    )
}

/// Owner session event count for the planted owner key, so a test can assert
/// a public run wrote nothing to the owner service.
pub(super) async fn owner_event_count(runner: &AgentHarnessRunner, owner: &SessionKey) -> usize {
    runner
        .session_service
        .get_events(owner, None, None)
        .await
        .map(|v| v.len())
        .unwrap_or(0)
}

#[tokio::test]
async fn workspace_evidence_runner_preserves_native_identity_and_provenance() {
    use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace};
    use crate::session::events::WorkspaceEvidence;
    let mut cases = vec![
        None,
        Some(ExecWorkspace::Directory("ordinary".into())),
        Some(ExecWorkspace::Directory("literal-\u{fffd}".into())),
        Some(ExecWorkspace::UnverifiedDirectory("legacy-\u{fffd}".into())),
    ];
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        cases.push(Some(ExecWorkspace::Directory(
            std::ffi::OsString::from_wide(&[0xd800]).into(),
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        cases.push(Some(ExecWorkspace::Directory(
            std::ffi::OsString::from_vec(vec![0xff]).into(),
        )));
    }
    for binding in cases {
        let service = fresh_service();
        let runner = runner_with_failing_provider(service.clone(), "workspace-probe");
        let (tx, _rx) = broadcast::channel::<FlowStreamEvent>(256);
        let key = SessionKey::ephemeral("workspace-probe");
        let path = binding.as_ref().map(|b| b.root().to_path_buf());
        let expected = binding.as_ref().map_or(
            WorkspaceEvidence::NoWorkspace,
            ExecWorkspace::workspace_evidence,
        );
        let _ = with_exec_workspace_binding(
            binding,
            runner.run(
                key.to_key_string(),
                probe_spec("workspace-probe"),
                FlowInput::Prompt("x".into()),
                std::sync::Arc::new(crate::sandbox::factory::NoopSandbox),
                tx,
                CancellationToken::new(),
                None,
                None,
                None,
                path.clone(),
                None,
                None,
                None,
                crate::thinker::TurnEnvelope::default(),
                None,
                "workspace-run".into(),
                None,
            ),
        )
        .await;
        let markers = service.get_events(&key, None, None).await.unwrap();
        let (root, evidence) = markers
            .into_iter()
            .find_map(|r| match r.event {
                SessionEvent::RunStarted {
                    project_root,
                    workspace_evidence,
                    ..
                } => Some((project_root, workspace_evidence)),
                _ => None,
            })
            .expect("runner emitted its marker");
        assert_eq!(evidence, Some(expected));
        assert_eq!(
            root.as_deref(),
            path.as_deref().and_then(std::path::Path::to_str)
        );
    }
}

mod mode_route {
    use super::*;
    use crate::orchestrator::dispatch::RunModelDirective;
    use crate::orchestrator::flow_spec::BrainRef;
    use crate::providers::adapter::{ProviderResponse, RequestPayload, ToolChoice};
    use crate::providers::failover::{
        FailoverConfig, FailoverHealth, FailoverNode, FailoverProvider,
    };
    use crate::providers::session_model_handle::{
        clear_session_model, get_session_model_snapshot, set_session_model,
        with_test_selectable_models, SelectableModelsSnapshot,
    };
    use crate::providers::StaticDefault;
    use std::{borrow::Cow, collections::BTreeSet, future::Future, pin::Pin};

    #[derive(Default)]
    struct Recorder {
        name: Option<&'static str>,
        models: std::sync::Mutex<Vec<String>>,
        fail: bool,
        timeout_once: bool,
    }

    impl AiProvider for Recorder {
        fn process<'a>(
            &'a self,
            request: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            assert_eq!(request.messages.len(), 1);
            assert_eq!(request.messages[0].text_content(), "decide");
            assert!(request.tools.is_none());
            assert_eq!(request.tool_choice, Some(ToolChoice::None));
            self.models.lock().unwrap().push(request.model.unwrap());
            Box::pin(async move {
                if self.timeout_once && self.models.lock().unwrap().len() == 1 {
                    return Err(crate::error::AlephError::Timeout { suggestion: None });
                }
                if self.fail {
                    return Err(crate::error::AlephError::provider(
                        "HTTP 429 too many requests: private error",
                    ));
                }
                Ok(ProviderResponse::text_only(" raw output ".into()))
            })
        }
        fn name(&self) -> &str {
            self.name.unwrap_or("openai")
        }
        fn color(&self) -> &str {
            "#000"
        }
        fn serving_provider_hint(&self) -> Option<Cow<'_, str>> {
            Some(self.name().into())
        }
        fn serving_model_hint(&self) -> Option<Cow<'_, str>> {
            Some("transport-default".into())
        }
    }

    fn snapshot(custom: bool, authenticated: bool) -> SelectableModelsSnapshot {
        let mut config = crate::Config::default();
        let mut provider = crate::config::ProviderConfig::test_config("chosen");
        provider.models.push("pinned".into());
        if custom {
            provider.base_url = Some("https://custom.example/v1".into());
        }
        config.providers.insert("openai".into(), provider);
        let ready = BTreeSet::from(["openai".to_string()]);
        SelectableModelsSnapshot::from_config(&config, ready.clone(), &ready, |_| authenticated)
    }

    fn runner(agent: &str, default: Arc<Recorder>) -> AgentHarnessRunner {
        let agents = Arc::new(AgentRegistry::new());
        agents.register(crate::agents::AgentDef::new(
            agent,
            crate::agents::AgentMode::Primary,
        ));
        runner_with_default_provider(fresh_service(), agents, default)
    }

    #[tokio::test]
    async fn mode_route_keeps_validated_primary_when_default_changes_before_first_request() {
        use crate::providers::message::UnifiedMessage;
        use crate::providers::CredentialMount;

        let key = SessionKey::ephemeral("mode-route-frozen-primary");
        let session = key.to_key_string();
        let brain = BrainRef::Default;
        for replacement in ["other", "openai"] {
            let original = Arc::new(Recorder::default());
            let next = Arc::new(Recorder {
                name: Some(replacement),
                ..Default::default()
            });
            let slot = Arc::new(CredentialMount::new(original.clone()));
            let chain = FailoverProvider::new(
                slot.clone(),
                vec![],
                HashMap::from([
                    ("openai".into(), vec!["transport-default".into()]),
                    ("other".into(), vec!["other-model".into()]),
                ]),
                FailoverHealth::default(),
                FailoverConfig::default(),
            );
            let mut host = runner(key.agent_id(), original.clone());
            host.default_provider = Arc::new(StaticDefault::new(Arc::new(chain)));
            let mut config = crate::Config::default();
            config.providers.insert(
                "openai".into(),
                crate::ProviderConfig::test_config("transport-default"),
            );
            config.providers.insert(
                "other".into(),
                crate::ProviderConfig::test_config("transport-default"),
            );
            let ready = BTreeSet::from(["openai".to_owned(), "other".to_owned()]);
            let published =
                SelectableModelsSnapshot::from_config(&config, ready.clone(), &ready, |_| true);
            with_test_selectable_models(Some(published), async {
                let (_, _, guard) = host.bind_mode_model(&brain, &session, None).unwrap();
                let auto = host
                    .bind_flow_model(&brain, &session, None, Some(&guard))
                    .unwrap();
                let manual = host.bind_flow_model(&brain, &session, None, None).unwrap();
                slot.replace(next.clone());

                let messages = [UnifiedMessage::user("decide")];
                let request =
                    || RequestPayload::new(&messages).with_tool_choice(Some(ToolChoice::None));
                auto.transport.process(request()).await.unwrap();
                assert_eq!(*original.models.lock().unwrap(), ["transport-default"]);
                assert!(next.models.lock().unwrap().is_empty());
                manual.transport.process(request()).await.unwrap();
                assert_eq!(next.models.lock().unwrap().len(), 1);
            })
            .await;
        }
    }

    #[tokio::test]
    async fn mode_route_rejects_new_catalog_and_replaced_transport_before_execution() {
        let key = SessionKey::ephemeral("mode-route-generation");
        let session = key.to_key_string();
        let brain = BrainRef::Strict {
            provider: "openai".into(),
            model: Some("chosen".into()),
        };
        let mut host = runner(key.agent_id(), Arc::new(Recorder::default()));
        host.named_providers
            .insert("openai".into(), Arc::new(Recorder::default()));
        with_test_selectable_models(Some(snapshot(true, true)), async {
            let (_, _, guard) = host.bind_mode_model(&brain, &session, None).unwrap();
            assert!(host
                .bind_flow_model(&brain, &session, None, Some(&guard))
                .is_ok());
            with_test_selectable_models(Some(snapshot(true, true)), async {
                assert!(host
                    .bind_flow_model(&brain, &session, None, Some(&guard))
                    .is_err());
            })
            .await;
            host.named_providers
                .insert("openai".into(), Arc::new(Recorder::default()));
            assert!(host
                .bind_flow_model(&brain, &session, None, Some(&guard))
                .is_err());
            assert!(host.bind_flow_model(&brain, &session, None, None).is_ok());
        })
        .await;
    }

    #[tokio::test]
    async fn model_policy_strict_preserves_cooling_and_retry_budget() {
        use crate::providers::message::UnifiedMessage;
        use crate::providers::ModelCooldown;
        for streaming in [false, true] {
            for (cooling, id) in [
                (true, "chosen"),
                (false, "chosen"),
                (false, "custom/unlisted"),
            ] {
                let primary = Arc::new(Recorder {
                    timeout_once: true,
                    ..Default::default()
                });
                let mut host = runner("strict-budget", primary.clone());
                let cooldown = ModelCooldown::default();
                if cooling {
                    cooldown
                        .cool("openai", "chosen", std::time::Duration::from_secs(60))
                        .await;
                }
                let route = FailoverProvider::new(
                    Arc::new(StaticDefault::new(primary.clone())),
                    vec![],
                    HashMap::from([("openai".into(), vec!["chosen".into(), "gpt-4o-mini".into()])]),
                    FailoverHealth::default(),
                    FailoverConfig {
                        max_retries: 1,
                        ..Default::default()
                    },
                )
                .with_model_cooldown(cooldown)
                .with_published_policy();
                host.named_providers
                    .insert("openai".into(), Arc::new(route));
                let strict = BrainRef::Strict {
                    provider: "openai".into(),
                    model: Some(id.into()),
                };
                let messages = [UnifiedMessage::user("decide")];
                let mut config = crate::Config::default();
                let mut provider = crate::config::ProviderConfig::test_config("chosen");
                provider.models.push("gpt-4o-mini".into());
                config.providers.insert("openai".into(), provider);
                let ready = BTreeSet::from(["openai".to_owned()]);
                let published =
                    SelectableModelsSnapshot::from_config(&config, ready.clone(), &ready, |_| true);
                with_test_selectable_models(Some(published), async {
                    let binding = host
                        .bind_flow_model(&strict, "strict-budget", None, None)
                        .unwrap();
                    let request =
                        RequestPayload::new(&messages).with_tool_choice(Some(ToolChoice::None));
                    let result = if streaming {
                        binding
                            .transport
                            .execute_streaming_dyn(request, &crate::providers::NoopSink)
                            .await
                    } else {
                        binding.transport.process(request).await
                    };
                    if cooling {
                        assert!(primary.models.lock().unwrap().is_empty());
                        assert!(result.is_err());
                    } else {
                        assert_eq!(*primary.models.lock().unwrap(), [id, id]);
                        result.unwrap();
                    }
                })
                .await;
            }
        }
    }

    #[tokio::test]
    async fn model_policy_binding_priority_and_strict_execution() {
        use crate::providers::message::UnifiedMessage;
        let key = SessionKey::ephemeral("model-policy-binding");
        let session = key.to_key_string();
        let primary = Arc::new(Recorder {
            fail: true,
            ..Default::default()
        });
        let other = Arc::new(Recorder {
            name: Some("other"),
            ..Default::default()
        });
        let mut host = runner(key.agent_id(), other.clone());
        let route = FailoverProvider::new(
            Arc::new(StaticDefault::new(primary.clone())),
            vec![FailoverNode {
                name: "other".into(),
                models: vec!["fallback".into()],
                provider: other.clone(),
            }],
            HashMap::from([("openai".into(), vec!["chosen".into(), "pinned".into()])]),
            FailoverHealth::default(),
            FailoverConfig::default(),
        );
        host.named_providers
            .insert("openai".into(), Arc::new(route));
        let strict = BrainRef::Strict {
            provider: "openai".into(),
            model: Some("chosen".into()),
        };
        let messages = [UnifiedMessage::user("decide")];
        let request = || RequestPayload::new(&messages).with_tool_choice(Some(ToolChoice::None));
        with_test_selectable_models(Some(snapshot(true, true)), async {
            let bound = host.bind_flow_model(&strict, &session, None, None).unwrap();
            assert!(bound.transport.process(request()).await.is_err());
            assert!(other.models.lock().unwrap().is_empty());
            set_session_model(&session, Some("openai".into()), "pinned".into());
            let pin = get_session_model_snapshot(&session);
            let selected = RunModelDirective::Selected {
                provider: "openai".into(),
                model: "chosen".into(),
            };
            let turn = host
                .bind_flow_model(&strict, &session, Some(selected), None)
                .unwrap();
            assert!(turn.transport.process(request()).await.is_err());
            let pinned = host.bind_flow_model(&strict, &session, None, None).unwrap();
            assert!(pinned.transport.process(request()).await.is_err());
            assert_eq!(
                *primary.models.lock().unwrap(),
                ["chosen", "chosen", "pinned"]
            );
            assert_eq!(get_session_model_snapshot(&session), pin);
            let preferred = BrainRef::Preferred {
                provider: "missing".into(),
            };
            with_test_selectable_models(Some(snapshot(true, false)), async {
                let ignored = host
                    .bind_flow_model(&preferred, &session, None, None)
                    .unwrap();
                assert_eq!(ignored.ignored_pin.as_deref(), Some("pinned"));
                assert_eq!(ignored.initial_route().0, "other");
                assert_eq!(get_session_model_snapshot(&session), pin);
                let _ = pinned.transport.process(request()).await;
                assert_eq!(primary.models.lock().unwrap().len(), 3);
            })
            .await;
            clear_session_model(&session);
        })
        .await;
    }

    #[tokio::test]
    async fn selected_and_pinned_use_only_eligible_auxiliary_without_mutating_pin() {
        let key = SessionKey::ephemeral("mode-route-pin");
        let spec = probe_spec(key.agent_id());
        let recorder = Arc::new(Recorder::default());
        let other = Arc::new(Recorder::default());
        let mut runner = runner(key.agent_id(), other.clone());
        runner
            .named_providers
            .insert("openai".into(), recorder.clone());
        let selected = RunModelDirective::Selected {
            provider: "openai".into(),
            model: "chosen".into(),
        };
        let session = key.to_key_string();
        set_session_model(&session, Some("openai".into()), "pinned".into());
        let before = get_session_model_snapshot(&session);
        for (custom, directive) in [
            (false, Some(selected.clone())),
            (true, Some(selected.clone())),
            (true, None),
        ] {
            let result = with_test_selectable_models(
                Some(snapshot(custom, true)),
                runner.decide_mode(&key, &spec, directive, "decide", &Default::default()),
            )
            .await;
            assert_eq!(result.unwrap(), " raw output ");
        }
        let execution = with_test_selectable_models(Some(snapshot(false, true)), async {
            runner
                .bind_flow_model(&spec.brain, &session, None, None)
                .unwrap()
        })
        .await;
        assert_eq!(
            execution.transport.serving_model_hint().as_deref(),
            Some("pinned")
        );
        let denied = with_test_selectable_models(
            Some(snapshot(false, false)),
            runner.decide_mode(&key, &spec, Some(selected), "decide", &Default::default()),
        )
        .await;
        let after = get_session_model_snapshot(&session);
        clear_session_model(&session);
        assert!(denied.is_err());
        assert_eq!(before, after);
        assert_eq!(
            *recorder.models.lock().unwrap(),
            ["gpt-5.4-mini", "chosen", "pinned"]
        );
        assert!(other.models.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn default_without_a_ready_catalog_skips_inference() {
        let key = SessionKey::ephemeral("mode-route-default");
        let spec = probe_spec(key.agent_id());
        let recorder = Arc::new(Recorder::default());
        let runner = runner(key.agent_id(), recorder.clone());
        for catalog in [None, Some(snapshot(false, false))] {
            let result = with_test_selectable_models(
                catalog,
                runner.decide_mode(&key, &spec, None, "decide", &Default::default()),
            )
            .await;
            assert!(result.is_err());
        }
        assert!(recorder.models.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn strict_route_with_a_different_live_primary_skips_inference() {
        let key = SessionKey::ephemeral("mode-route-changed");
        let mut spec = probe_spec(key.agent_id());
        Arc::make_mut(&mut spec).brain = BrainRef::Strict {
            provider: "original".into(),
            model: None,
        };
        let recorder = Arc::new(Recorder::default());
        let mut runner = runner(key.agent_id(), recorder.clone());
        runner
            .named_providers
            .insert("original".into(), recorder.clone());
        let result = with_test_selectable_models(
            Some(snapshot(false, true)),
            runner.decide_mode(&key, &spec, None, "decide", &Default::default()),
        )
        .await;
        assert!(result.is_err());
        assert!(recorder.models.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn strict_custom_model_has_no_retry_or_failover() {
        let key = SessionKey::ephemeral("mode-route-strict");
        let mut spec = probe_spec(key.agent_id());
        Arc::make_mut(&mut spec).brain = BrainRef::Strict {
            provider: "openai".into(),
            model: Some("chosen".into()),
        };
        let primary = Arc::new(Recorder {
            fail: true,
            ..Default::default()
        });
        let other = Arc::new(Recorder::default());
        let chain = FailoverProvider::new(
            Arc::new(StaticDefault::new(primary.clone())),
            vec![FailoverNode {
                name: "other".into(),
                models: vec!["other-model".into()],
                provider: other.clone(),
            }],
            HashMap::new(),
            FailoverHealth::default(),
            FailoverConfig::default(),
        );
        let mut runner = runner(key.agent_id(), other.clone());
        runner
            .named_providers
            .insert("openai".into(), Arc::new(chain));
        let error = with_test_selectable_models(
            Some(snapshot(true, true)),
            runner.decide_mode(&key, &spec, None, "decide", &Default::default()),
        )
        .await
        .unwrap_err();
        assert!(!error.contains("private error"));
        assert_eq!(*primary.models.lock().unwrap(), ["chosen"]);
        assert!(other.models.lock().unwrap().is_empty());
    }
}

mod model_policy_attachment {
    use super::*;
    use crate::media::processor::{MediaProcessor, PendingMedia};
    use crate::providers::adapter::{ProviderResponse, RequestPayload};
    use crate::providers::message::ContentBlock;
    use crate::providers::session_model_handle::{
        with_test_selectable_models, SelectableModelsSnapshot,
    };
    use std::future::Future;
    use std::pin::Pin;

    use crate::tools::runtime::{LoopTool, ToolResult};
    use serde_json::json;

    const PARENT: &str = "codex-mini-latest";
    const CHILD: &str = "claude-sonnet-5.5";

    #[derive(Default)]
    struct Recorder(
        std::sync::Mutex<Vec<Vec<ContentBlock>>>,
        Option<&'static str>,
    );

    impl AiProvider for Recorder {
        fn process<'a>(
            &'a self,
            payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            self.0.lock().unwrap().push(
                payload
                    .messages
                    .iter()
                    .flat_map(|message| message.content_blocks().iter().cloned())
                    .collect(),
            );
            if self.1 == Some("relay") {
                return Box::pin(async {
                    Err(crate::error::AlephError::provider(
                        "HTTP 429 too many requests",
                    ))
                });
            }
            Box::pin(async { Ok(ProviderResponse::text_only("done".into())) })
        }
        fn name(&self) -> &str {
            self.1.unwrap_or("relay")
        }
        fn color(&self) -> &str {
            "#000000"
        }
        fn serving_provider_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(self.name().into())
        }
        fn serving_model_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(PARENT.into())
        }
    }

    fn snapshot(vision: bool) -> SelectableModelsSnapshot {
        let mut config = crate::Config::default();
        let models = if vision {
            format!("{PARENT},{CHILD}")
        } else {
            PARENT.to_owned()
        };
        let mut provider = crate::config::ProviderConfig::test_config(&models);
        provider.base_url = Some("https://relay.invalid/v1".into());
        config.providers.insert("relay".into(), provider);
        let names = std::collections::BTreeSet::from(["relay".into()]);
        SelectableModelsSnapshot::from_config(&config, names.clone(), &names, |_| true)
    }

    async fn parent(
        session: &str,
        media: Arc<PendingMedia>,
        cancel: CancellationToken,
    ) -> Vec<ContentBlock> {
        let recorder = Arc::new(Recorder::default());
        let runner = parent_runner(recorder.clone());
        run_parent(&runner, session, photo_input(media), cancel)
            .await
            .unwrap();
        let blocks = recorder.0.lock().unwrap().pop().unwrap();
        blocks
    }

    fn parent_runner(provider: Arc<dyn AiProvider>) -> AgentHarnessRunner {
        let agents = Arc::new(AgentRegistry::new());
        agents.register(crate::agents::AgentDef::new(
            "default",
            crate::agents::AgentMode::Primary,
        ));
        let mut runner = runner_with_default_provider(fresh_service(), agents, provider.clone());
        runner.named_providers.insert("relay".into(), provider);
        runner
    }

    fn photo_input(media: Arc<PendingMedia>) -> FlowInput {
        FlowInput::PendingAttachments {
            message: crate::session::events::MessageContent {
                text: "describe this photo".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            media,
        }
    }

    async fn run_parent(
        runner: &AgentHarnessRunner,
        session: &str,
        input: FlowInput,
        cancel: CancellationToken,
    ) -> Result<FlowOutcome, FlowError> {
        run_parent_with_envelope(runner, session, input, cancel, Default::default()).await
    }

    async fn run_parent_with_envelope(
        runner: &AgentHarnessRunner,
        session: &str,
        input: FlowInput,
        cancel: CancellationToken,
        envelope: crate::thinker::TurnEnvelope,
    ) -> Result<FlowOutcome, FlowError> {
        let (events, _rx) = broadcast::channel(128);
        runner
            .run(
                session.to_owned(),
                probe_spec("default"),
                input,
                Arc::new(crate::sandbox::factory::NoopSandbox),
                events,
                cancel,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                envelope,
                None,
                "parent-run".into(),
                None,
            )
            .await
    }

    fn photo() -> PendingMedia {
        PendingMedia::new(
            Arc::new(MediaProcessor::new(None, None)),
            vec![crate::gateway::channel::Attachment {
                id: "photo".into(),
                mime_type: "image/png".into(),
                filename: Some("private-name.png".into()),
                size: None,
                url: None,
                path: None,
                data: Some(b"pixels".to_vec()),
                is_voice_note: false,
                is_video_note: false,
            }],
        )
    }

    fn child_tool(
        session: &str,
        run: &str,
        media: Arc<PendingMedia>,
        recorder: Arc<Recorder>,
    ) -> crate::agents::subagent_tool::SubagentTool {
        use crate::providers::route_witness::{record_success, Dialed};
        let parent = Dialed::new("relay", Some(PARENT.into()));
        record_success(session, parent.clone(), parent);
        child_tool_for_served_parent(session, run, media, recorder)
    }

    fn child_tool_for_served_parent(
        session: &str,
        run: &str,
        media: Arc<PendingMedia>,
        recorder: Arc<Recorder>,
    ) -> crate::agents::subagent_tool::SubagentTool {
        use crate::providers::{FailoverConfig, FailoverHealth, FailoverProvider, StaticDefault};
        let route = FailoverProvider::new(
            Arc::new(StaticDefault::new(recorder)),
            vec![],
            Default::default(),
            FailoverHealth::default(),
            FailoverConfig::default(),
        )
        .with_published_policy();
        crate::agents::subagent_tool::SubagentTool::new(
            Arc::new(route),
            crate::harness::chain_context::ChainContext::new(),
            Arc::new(AgentRegistry::with_builtins()),
            Arc::new(crate::agents::background_tracker::BackgroundAgentTracker::new()),
            fresh_service(),
            Arc::new(crate::tools::NullToolService::new()),
        )
        .with_parent_session_id(session)
        .with_pending_media(run, Some(media))
    }

    fn reference(blocks: &[ContentBlock]) -> String {
        blocks
            .iter()
            .filter_map(ContentBlock::as_text)
            .find_map(|text| {
                text.split_once("attachment_refs=[\"")
                    .and_then(|(_, tail)| tail.split_once('"'))
                    .map(|(id, _)| id.to_owned())
            })
            .expect("scoped attachment reference")
    }

    #[tokio::test]
    async fn attachment_scope_rejects_stale_or_unauthorized_requests() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let other = SessionKey::ephemeral("default").to_key_string();
        let media = Arc::new(photo());
        let cancel = CancellationToken::new();
        let recorder = Arc::new(Recorder::default());
        with_test_selectable_models(Some(snapshot(true)), async {
            let id = reference(&parent(&session, media.clone(), cancel.clone()).await);
            let input = json!({"task":"describe", "model":CHILD, "attachment_refs":[id]});
            for (key, run) in [(&other, "parent-run"), (&session, "other-run")] {
                let tool = child_tool(key, run, media.clone(), recorder.clone());
                assert!(matches!(tool.execute(input.clone(), CancellationToken::new()).await, ToolResult::Error { .. }));
            }
            let tool = child_tool(&session, "parent-run", media.clone(), recorder.clone());
            for denied in [
                json!({"task":"describe", "model":PARENT, "attachment_refs":[id]}),
                json!({"task":"describe", "model":CHILD, "attachment_refs":["/private/photo.png"]}),
                json!({"task":"describe", "model":CHILD, "attachment_refs":[uuid::Uuid::new_v4().to_string()]}),
                json!({"batch_tasks":[{"task":"describe", "model":CHILD}], "attachment_refs":[id]}),
            ] {
                assert!(matches!(tool.execute(denied, CancellationToken::new()).await, ToolResult::Error { .. }));
            }
            with_test_selectable_models(Some(snapshot(false)), async {
                assert!(matches!(tool.execute(input.clone(), CancellationToken::new()).await, ToolResult::Error { .. }));
            }).await;
            cancel.cancel();
            assert!(matches!(tool.execute(input, CancellationToken::new()).await, ToolResult::Error { .. }));
            assert!(recorder.0.lock().unwrap().is_empty());
        }).await;
        crate::providers::route_witness::clear(&session);
        crate::providers::route_witness::clear(&other);
    }

    #[tokio::test]
    async fn expired_and_local_only_attachments_never_reach_cloud() {
        for local in [false, true] {
            let session = SessionKey::ephemeral("default").to_key_string();
            let media = Arc::new(photo().with_local_only(local));
            let recorder = Arc::new(Recorder::default());
            with_test_selectable_models(Some(snapshot(true)), async {
                let id = if local {
                    let issued = media
                        .image_instructions(
                            &aleph_protocol::providers::ModelTarget {
                                provider: "relay".into(),
                                model: PARENT.into(),
                            },
                            &session,
                            "parent-run",
                            &CancellationToken::new(),
                            crate::providers::session_model_handle::selectable_models(),
                        )
                        .unwrap();
                    reference(&[ContentBlock::Text {
                        text: issued,
                        cache_control: None,
                    }])
                } else {
                    reference(&parent(&session, media.clone(), CancellationToken::new()).await)
                };
                let tool = child_tool(&session, "parent-run", media, recorder.clone());
                if !local {
                    tokio::time::pause();
                    tokio::time::advance(std::time::Duration::from_secs(3600)).await;
                }
                let result = tool
                    .execute(
                        json!({"task":"describe", "model":CHILD, "attachment_refs":[id]}),
                        CancellationToken::new(),
                    )
                    .await;
                assert!(matches!(result, ToolResult::Error { .. }), "{result:?}");
                assert!(recorder.0.lock().unwrap().is_empty());
            })
            .await;
            crate::providers::route_witness::clear(&session);
        }
    }

    #[tokio::test]
    async fn model_policy_attachment_delegation() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let media = Arc::new(photo());
        let cancel = CancellationToken::new();
        crate::providers::session_model_handle::set_session_model(
            &session,
            Some("relay".into()),
            PARENT.into(),
        );
        let blocks = with_test_selectable_models(
            Some(snapshot(true)),
            parent(&session, media.clone(), cancel.clone()),
        )
        .await;
        crate::providers::session_model_handle::clear_session_model(&session);
        let parent_received_image = blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. }));
        assert!(!parent_received_image);
        let text = format!("{blocks:?}");
        assert!(
            text.contains("attachment_refs"),
            "missing scoped delegation instruction"
        );
        assert!(!text.contains("private-name") && !text.contains("cGl4ZWxz"));
        let id = reference(&blocks);
        let recorder = Arc::new(Recorder::default());
        let tool = child_tool_for_served_parent(&session, "parent-run", media, recorder.clone());
        let result = with_test_selectable_models(
            Some(snapshot(true)),
            tool.execute(
                json!({"batch_tasks":[
                    {"task":"describe", "model":CHILD, "attachment_refs":[id]},
                    {"task":"no image", "model":CHILD},
                ]}),
                CancellationToken::new(),
            ),
        )
        .await;
        assert!(matches!(result, ToolResult::Success { .. }), "{result:?}");
        let calls = recorder.0.lock().unwrap();
        assert_eq!(calls.len(), 2, "{result:?}");
        let authorized_child_reads = calls
            .iter()
            .flatten()
            .filter(|b| matches!(b, ContentBlock::Image { data, .. } if data == "cGl4ZWxz"))
            .count();
        assert_eq!(authorized_child_reads, 1);
        assert!(calls.iter().any(|call| call
            .iter()
            .any(|block| matches!(block, ContentBlock::Image { .. }))
            && call.iter().any(|block| block
                .as_text()
                .is_some_and(|text| text.contains("describe")))));
        crate::providers::route_witness::clear(&session);
    }

    #[tokio::test]
    async fn native_vision_keeps_pixels_without_references() {
        let session = SessionKey::ephemeral("default").to_key_string();
        crate::providers::session_model_handle::set_session_model(
            &session,
            Some("relay".into()),
            CHILD.into(),
        );
        let blocks = with_test_selectable_models(
            Some(snapshot(true)),
            parent(&session, Arc::new(photo()), CancellationToken::new()),
        )
        .await;
        crate::providers::session_model_handle::clear_session_model(&session);
        assert!(blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Image {data,..} if data == "cGl4ZWxz")));
        assert!(!blocks
            .iter()
            .filter_map(ContentBlock::as_text)
            .any(|s| s.contains("attachment_refs")));
    }

    #[tokio::test]
    async fn no_vision_candidate_explains_user_choice() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let blocks = with_test_selectable_models(
            Some(snapshot(false)),
            parent(&session, Arc::new(photo()), CancellationToken::new()),
        )
        .await;
        let text = format!("{blocks:?}");
        assert!(text.contains("no authorized vision model") && text.contains("ask the user"));
    }
    struct RedactPhoto;

    #[async_trait::async_trait]
    impl crate::guardrails::InputGuardrail for RedactPhoto {
        fn name(&self) -> &str {
            "redact-photo"
        }
        async fn evaluate_input(&self, _: &str) -> crate::guardrails::GuardrailDecision {
            crate::guardrails::GuardrailDecision::Sanitize(crate::guardrails::Replacement {
                text: "[redacted]".into(),
                source: self.name().into(),
            })
        }
    }

    #[tokio::test]
    async fn sanitized_attachment_loses_notice_and_delegation_authority() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let media = Arc::new(photo());
        let cancel = CancellationToken::new();
        let recorder = Arc::new(Recorder::default());
        let mut runner = parent_runner(recorder.clone());
        runner.guardrails = Some(Arc::new(
            crate::guardrails::GuardrailRegistry::builder()
                .with_input(Arc::new(RedactPhoto))
                .build(),
        ));
        with_test_selectable_models(Some(snapshot(true)), async {
            let issued = media
                .image_instructions(
                    &aleph_protocol::providers::ModelTarget {
                        provider: "relay".into(),
                        model: PARENT.into(),
                    },
                    &session,
                    "parent-run",
                    &cancel,
                    crate::providers::session_model_handle::selectable_models(),
                )
                .unwrap();
            let (_, ids) = issued.split_once("attachment_refs=").unwrap();
            let ids: serde_json::Value = serde_json::from_str(ids).unwrap();
            run_parent(
                &runner,
                &session,
                photo_input(media.clone()),
                cancel.clone(),
            )
            .await
            .unwrap();
            let blocks = recorder.0.lock().unwrap().pop().unwrap();
            assert!(blocks.iter().any(|b| b.as_text() == Some("[redacted]")));
            let tool = child_tool(&session, "parent-run", media, recorder.clone());
            let result = tool
                .execute(
                    json!({"task":"describe", "model":CHILD, "attachment_refs":ids}),
                    CancellationToken::new(),
                )
                .await;
            assert!(!blocks
                .iter()
                .filter_map(ContentBlock::as_text)
                .any(|s| s.contains("attachment_refs")));
            assert!(matches!(result, ToolResult::Error { .. }), "{result:?}");
            assert!(recorder.0.lock().unwrap().is_empty());
            assert!(!cancel.is_cancelled());
        })
        .await;
        crate::providers::route_witness::clear(&session);
    }

    fn native_config(local: bool) -> crate::Config {
        let mut cfg = crate::Config::default();
        let mut pc = crate::ProviderConfig::test_config(PARENT);
        pc.base_url = Some(
            if local {
                "http://127.0.0.1:1234/v1"
            } else {
                "https://relay.invalid/v1"
            }
            .into(),
        );
        pc.model_defs =
            serde_json::from_value(json!([{"id":PARENT,"input":{"image":true,"text":true}}]))
                .unwrap();
        cfg.providers.insert("relay".into(), pc);
        cfg
    }

    fn project(cfg: &crate::Config) -> SelectableModelsSnapshot {
        let names = cfg
            .providers
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        SelectableModelsSnapshot::from_config(cfg, names.clone(), &names, |_| true)
    }

    #[tokio::test]
    async fn local_only_attachment_receipt_survives_history_rebuild() {
        use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
        use crate::gateway::session_projector::MessageProjector;
        use crate::gateway::session_store::SessionStore;
        use crate::session::service::RawStoreAccess;

        let id = SessionKey::ephemeral("default");
        let session = id.to_key_string();
        let runner = parent_runner(Arc::new(Recorder::default()));
        with_test_selectable_models(
            Some(project(&native_config(true))),
            run_parent(
                &runner,
                &session,
                photo_input(Arc::new(photo().with_local_only(true))),
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap();

        let temp = tempfile::tempdir().unwrap();
        let rebuilt: Arc<dyn SessionStore> = Arc::new(
            SessionManager::new(SessionManagerConfig {
                db_path: temp.path().join("local-image-rebuilt.db"),
                ..Default::default()
            })
            .unwrap(),
        );
        rebuilt.get_or_create(&id).await.unwrap();
        let log = runner
            .session_service
            .raw_store(RawStoreAccess(()))
            .unwrap();
        let projector = MessageProjector::with_event_store(rebuilt.clone(), None, Some(log));
        projector.request_repair(&id).await;
        let rows = rebuilt.get_history(&id, None).await.unwrap();
        let mut users = rows.iter().filter(|row| row.role == "user");
        let user = users.next().unwrap();
        assert_eq!(user.content, "describe this photo");
        assert_eq!(
            user.metadata
                .as_ref()
                .and_then(|metadata| metadata.get("run_id"))
                .and_then(|run| run.as_str()),
            Some("parent-run")
        );
        assert!(users.next().is_none());
        crate::providers::route_witness::clear(&session);
    }

    #[tokio::test]
    async fn local_only_attachment_is_absent_from_history_and_later_cloud_turns() {
        let id = SessionKey::ephemeral("default");
        let session = id.to_key_string();
        let recorder = Arc::new(Recorder::default());
        let runner = parent_runner(recorder.clone());
        let media = Arc::new(photo().with_local_only(true));
        with_test_selectable_models(Some(project(&native_config(true))), async {
            for input in [
                photo_input(media.clone()),
                FlowInput::ResumeWithAttachments(media),
            ] {
                run_parent(&runner, &session, input, CancellationToken::new())
                    .await
                    .unwrap();
                let calls = recorder.0.lock().unwrap();
                assert_eq!(
                    calls
                        .last()
                        .unwrap()
                        .iter()
                        .filter(|b| {
                            matches!(b, ContentBlock::Image { data, .. } if data == "cGl4ZWxz")
                        })
                        .count(),
                    1
                );
            }
        })
        .await;
        with_test_selectable_models(
            Some(project(&native_config(false))),
            run_parent(
                &runner,
                &session,
                FlowInput::Prompt("follow up".into()),
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap();
        let events = runner
            .session_service
            .get_events(&id, None, None)
            .await
            .unwrap();
        let calls = recorder.0.lock().unwrap();
        assert_eq!(calls.len(), 3);
        let cloud = calls.last().unwrap();
        assert!(cloud
            .iter()
            .any(|b| b.as_text() == Some("describe this photo")));
        assert!(cloud
            .iter()
            .filter_map(ContentBlock::as_text)
            .any(|t| t.contains("follow up")));
        assert!(!cloud
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. })));
        let user_blocks: Vec<_> = events
            .iter()
            .filter_map(|row| match &row.event {
                crate::session::events::SessionEvent::UserMessage { content, .. } => {
                    Some(&content.blocks)
                }
                _ => None,
            })
            .collect();
        assert_eq!(user_blocks.len(), 2);
        assert_eq!(
            *user_blocks[0],
            vec![json!({"Json":{"value":{"aleph_attachment":{"local_only":true}}}})]
        );
        assert!(user_blocks[1].is_empty());
        crate::providers::route_witness::clear(&session);
    }

    #[tokio::test]
    async fn local_only_attachment_blocks_cloud_native_vision_override() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let recorder = Arc::new(Recorder::default());
        let runner = parent_runner(recorder.clone());
        let media = Arc::new(photo().with_local_only(true));
        let result = with_test_selectable_models(
            Some(project(&native_config(false))),
            run_parent(
                &runner,
                &session,
                photo_input(media),
                CancellationToken::new(),
            ),
        )
        .await;
        assert!(result.is_err());
        assert!(recorder.0.lock().unwrap().is_empty());
    }

    fn authorized_cloud_fallback() -> (
        AgentHarnessRunner,
        SelectableModelsSnapshot,
        Arc<Recorder>,
        Arc<Recorder>,
    ) {
        use crate::providers::failover::FailoverNode;
        use crate::providers::{FailoverConfig, FailoverHealth, FailoverProvider, StaticDefault};
        let local = Arc::new(Recorder(Default::default(), Some("relay")));
        let cloud = Arc::new(Recorder(Default::default(), Some("cloud")));
        let mut cfg = native_config(true);
        cfg.providers
            .insert("cloud".into(), crate::ProviderConfig::test_config(CHILD));
        let grant = project(&cfg)
            .mount_grant(&aleph_protocol::providers::ModelTarget {
                provider: "cloud".into(),
                model: CHILD.into(),
            })
            .unwrap();
        cfg.fallback_provider = Some(toml::from_str("selection = 'automatic'").unwrap());
        cfg.fallback_provider
            .as_mut()
            .unwrap()
            .automatic_grants
            .push(grant);
        let provider = FailoverProvider::new(
            Arc::new(StaticDefault::new(local.clone())),
            vec![FailoverNode {
                name: "cloud".into(),
                models: vec![CHILD.into()],
                provider: cloud.clone(),
            }],
            [("relay".into(), vec![PARENT.into()])].into(),
            FailoverHealth::default(),
            FailoverConfig::default(),
        )
        .with_published_policy();
        let runner = parent_runner(Arc::new(provider));
        (runner, project(&cfg), local, cloud)
    }

    #[tokio::test]
    async fn local_only_parent_compaction_skips_cheap_and_blocks_authorized_cloud_fallback() {
        fn saw_summary(provider: &Recorder) -> bool {
            provider.0.lock().unwrap().iter().flatten().any(|block| {
                matches!(block, ContentBlock::Text { text, .. }
                    if text.contains("<summary>") && text.contains("private history"))
            })
        }

        for restricted in [false, true] {
            for use_cheap in [true, false] {
                let (mut runner, snapshot, local, cloud) = authorized_cloud_fallback();
                let cheap = Arc::new(Recorder(Default::default(), Some("cheap-cloud")));
                if use_cheap {
                    runner.cheap_provider = Some(cheap.clone());
                }
                runner.context_budget_config = Some(crate::context::budget::ContextBudgetConfig {
                    token_budget: 16_000,
                    warning_threshold: 0.1,
                    critical_threshold: 0.85,
                    token_estimate_ratio: 3.5,
                    fresh_tail_count: 1,
                    summarizer_input_budget: 48_000,
                    circuit_breaker_max: 2,
                    max_splits: 3,
                    fold_nudge_growth_tokens: 50_000,
                });
                let turns = (0..12)
                    .flat_map(|i| {
                        [
                            FlowHistoryTurn::User(text(&format!("private history {i}"))),
                            FlowHistoryTurn::Assistant(text(&"previous answer ".repeat(80))),
                        ]
                    })
                    .collect();
                let session = SessionKey::ephemeral("default").to_key_string();
                let result = with_test_selectable_models(
                    Some(snapshot),
                    run_parent_with_envelope(
                        &runner,
                        &session,
                        FlowInput::History {
                            turns,
                            prompt: "continue".into(),
                        },
                        CancellationToken::new(),
                        crate::thinker::TurnEnvelope {
                            local_only: restricted,
                            ..Default::default()
                        },
                    ),
                )
                .await;
                // The local primary fails. Distinguish the summary from the turn itself.
                assert_eq!(saw_summary(&cheap), use_cheap && !restricted);
                assert_eq!(saw_summary(&local), restricted || !use_cheap);
                assert_eq!(saw_summary(&cloud), !restricted && !use_cheap);
                if restricted {
                    assert!(cheap.0.lock().unwrap().is_empty());
                    assert!(cloud.0.lock().unwrap().is_empty());
                    assert!(result.is_err());
                }
            }
        }
    }

    #[tokio::test]
    async fn local_only_text_run_request_blocks_authorized_cloud_fallback() {
        use crate::gateway::execution_engine::{helpers::history_to_flow_input, RunRequest};
        for restricted in [false, true] {
            let (runner, snapshot, local, cloud) = authorized_cloud_fallback();
            let mut request = RunRequest {
                run_id: "parent-run".into(),
                input: "summarize this text".into(),
                session_key: SessionKey::ephemeral("default"),
                timeout_secs: None,
                metadata: Default::default(),
                attachments: vec![],
                pending_media: Default::default(),
                workspace_override: None,
                max_iterations_override: None,
                model_override: None,
                telecom_public: None,
                telecom_authority: None,
            };
            if restricted {
                request.metadata.insert("local_only".into(), "true".into());
            }
            let result = with_test_selectable_models(
                Some(snapshot),
                run_parent_with_envelope(
                    &runner,
                    &request.session_key.to_key_string(),
                    history_to_flow_input(vec![], request.input.clone()),
                    CancellationToken::new(),
                    request.turn_envelope(),
                ),
            )
            .await;
            assert_eq!(local.0.lock().unwrap().len(), 1);
            assert_eq!(cloud.0.lock().unwrap().len(), usize::from(!restricted));
            assert_eq!(result.is_err(), restricted);
        }
    }

    #[tokio::test]
    async fn exact_model_witness_requires_a_successful_call() {
        use crate::providers::{route_witness, ModelOverrideProvider};
        with_test_selectable_models(Some(snapshot(true)), async {
            for fail in [true, false] {
                let session = SessionKey::ephemeral("default").to_key_string();
                let recorder = Arc::new(Recorder(Default::default(), fail.then_some("relay")));
                let provider = ModelOverrideProvider::bound(
                    recorder.clone(),
                    "relay".into(),
                    Some(CHILD.into()),
                );
                let request = RequestPayload::new(&[])
                    .with_metadata(Some([("session_id".into(), session.clone())].into()));
                assert_eq!(provider.process(request).await.is_err(), fail);
                assert_eq!(recorder.0.lock().unwrap().len(), 1);
                assert_eq!(
                    route_witness::current_served(&session),
                    (!fail).then(|| route_witness::Dialed::new("relay", Some(CHILD.into())))
                );
                route_witness::clear(&session);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn local_only_attachment_blocks_authorized_cloud_fallback_after_local_failure() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let (runner, snapshot, local, cloud) = authorized_cloud_fallback();
        let result = with_test_selectable_models(
            Some(snapshot),
            run_parent(
                &runner,
                &session,
                photo_input(Arc::new(photo().with_local_only(true))),
                CancellationToken::new(),
            ),
        )
        .await;
        let local_calls = local.0.lock().unwrap();
        assert_eq!(local_calls.len(), 1);
        assert!(local_calls[0]
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { data, .. } if data == "cGl4ZWxz")));
        assert!(cloud.0.lock().unwrap().is_empty());
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn parallel_attachment_readers_reuse_the_same_authorized_bytes() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let (_scratch, dir) = crate::utils::scratch::scratch_root();
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let path = dir.join("photo.png");
        tokio::fs::write(&path, b"pixels").await.unwrap();
        let media = Arc::new(PendingMedia::new(
            Arc::new(MediaProcessor::new(None, None)),
            vec![crate::gateway::channel::Attachment {
                id: "photo".into(),
                mime_type: "image/png".into(),
                filename: None,
                size: None,
                url: None,
                path: Some(path.to_string_lossy().into_owned()),
                data: None,
                is_voice_note: false,
                is_video_note: false,
            }],
        ));
        let recorder = Arc::new(Recorder::default());
        with_test_selectable_models(Some(snapshot(true)), async {
            let id = reference(&parent(&session, media.clone(), CancellationToken::new()).await);
            let tool = child_tool(&session, "parent-run", media, recorder.clone());
            let row = json!({"task":"describe", "model":CHILD, "attachment_refs":[id]});
            let result = tool
                .execute(json!({"batch_tasks":[row,row]}), CancellationToken::new())
                .await;
            assert!(matches!(result, ToolResult::Success { .. }), "{result:?}");
            tokio::fs::remove_file(&path).await.unwrap();
            let result = tool.execute(row, CancellationToken::new()).await;
            assert!(matches!(result, ToolResult::Success { .. }), "{result:?}");
            let calls = recorder.0.lock().unwrap();
            assert_eq!(calls.len(), 3);
            assert!(calls.iter().all(|call| call
                .iter()
                .any(|b| matches!(b, ContentBlock::Image { data, .. } if data == "cGl4ZWxz"))));
        })
        .await;
        crate::providers::route_witness::clear(&session);
    }

    #[tokio::test]
    async fn directory_resume_reuses_the_same_attachment_without_reseeding() {
        let session = SessionKey::ephemeral("default").to_key_string();
        let media = Arc::new(photo());
        let recorder = Arc::new(Recorder::default());
        let runner = parent_runner(recorder.clone());
        let cancel = CancellationToken::new();
        with_test_selectable_models(Some(snapshot(true)), async {
            run_parent(
                &runner,
                &session,
                photo_input(media.clone()),
                cancel.clone(),
            )
            .await
            .unwrap();
            let id = reference(&recorder.0.lock().unwrap().pop().unwrap());
            run_parent(
                &runner,
                &session,
                FlowInput::ResumeWithAttachments(media.clone()),
                cancel,
            )
            .await
            .unwrap();
            let blocks = recorder.0.lock().unwrap().pop().unwrap();
            assert_eq!(reference(&blocks), id);
            assert_eq!(
                blocks
                    .iter()
                    .filter(|b| b.as_text() == Some("describe this photo"))
                    .count(),
                1
            );
            let tool = child_tool(&session, "parent-run", media, recorder.clone());
            let result = tool
                .execute(
                    json!({"task":"describe", "model":CHILD, "attachment_refs":[id]}),
                    CancellationToken::new(),
                )
                .await;
            assert!(matches!(result, ToolResult::Success { .. }), "{result:?}");
            assert!(recorder
                .0
                .lock()
                .unwrap()
                .iter()
                .flatten()
                .any(|b| matches!(b, ContentBlock::Image { .. })));
        })
        .await;
        crate::providers::route_witness::clear(&session);
    }
}
