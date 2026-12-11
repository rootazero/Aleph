use super::*;
use crate::providers::message::ContentBlock;
use crate::session::events::{
    now_ms, MessageContent, RunOutcome, SessionEvent, SessionEventRecord, ToolOutput,
    ToolOutputMetadata, TurnTrigger,
};
use serde_json::json;

/// Tests construct events with monotonic seq counters; the prompt
/// builder doesn't read `seq` itself but the type requires the field.
fn mk_record(event: SessionEvent) -> SessionEventRecord {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    SessionEventRecord {
        seq: SEQ.fetch_add(1, Ordering::Relaxed),
        event,
        created_at_ms: now_ms(),
    }
}

#[test]
fn signature_only_response_survives_event_round_trip_and_prompt_replay() {
    use crate::providers::adapter::{NativeToolCall, ProviderResponse};
    use crate::providers::reasoning_replay::ReasoningReplay;
    use crate::session::projection::project_assistant_response;

    let signature = "{\"id\":\"rs_1\",\"ec\":\"encrypted\"}\n";
    let raw_blocks = vec![json!({
        "type": "tool_use", "id": "c1", "name": "search", "input": {"q": "rust"},
    })];
    let response = ProviderResponse {
        thinking: None,
        thinking_signature: Some(signature.into()),
        reasoning_replay: Some(ReasoningReplay::ResponsesEncrypted),
        tool_calls: vec![NativeToolCall {
            id: "c1".into(),
            name: "search".into(),
            arguments: json!({"q": "rust"}),
            thought_signature: None,
        }],
        ..Default::default()
    };
    let content = project_assistant_response(&response, String::new(), raw_blocks.clone());
    assert_eq!(content.thinking, None);
    assert_eq!(content.thinking_signature.as_deref(), Some(signature));
    assert_eq!(content.blocks, raw_blocks);
    assert!(content.text.is_empty());
    let turn = uuid::Uuid::new_v4();
    let event = SessionEvent::AssistantMessage {
        turn_id: turn,
        content,
        usage: None,
        at: now_ms(),
        model: None,
        model_provider: None,
        model_generation: None,
    };
    // Exercise the durable JSON boundary, as a restart does.
    let restored = serde_json::from_str(&serde_json::to_string(&event).unwrap()).unwrap();
    let events = vec![
        mk_record(restored),
        mk_record(SessionEvent::ToolResult {
            turn_id: turn,
            call_id: "c1".into(),
            output: ToolOutput {
                value: json!("ok"),
                metadata: ToolOutputMetadata::default(),
            },
            at: now_ms(),
        }),
    ];
    let messages = build_prompt(&events, 0);
    let replayed = ReasoningReplay::ResponsesEncrypted.project(&messages);
    let UnifiedMessage::Assistant { content } = &replayed[0] else {
        panic!("expected assistant tool turn");
    };
    assert_eq!(content.len(), 2);
    assert!(
        matches!(&content[0], ContentBlock::Thinking { thinking, signature: sig, .. }
        if thinking.is_empty() && sig.as_deref() == Some(signature))
    );
    assert!(
        matches!(&content[1], ContentBlock::ToolCall { id, name, arguments, .. }
        if id == "c1" && name == "search" && arguments == &json!({"q": "rust"}))
    );
    assert!(
        matches!(&replayed[1], UnifiedMessage::ToolResult { tool_call_id, .. }
        if tool_call_id == "c1")
    );
    let ordinary = ReasoningReplay::Drop.project(&messages);
    assert!(!ordinary[0]
        .content_blocks()
        .iter()
        .any(|block| matches!(block, ContentBlock::Thinking { .. })));
}

#[test]
fn replay_signature_only_requires_responses_origin_and_surviving_tool() {
    let encrypted = "{\"id\":\"rs_1\",\"ec\":\"encrypted\"}\n";
    for signature in [None, Some("ordinary-sig"), Some(""), Some(encrypted)] {
        for resolved_tool in [false, true] {
            let content = MessageContent {
                text: "answer".into(),
                blocks: vec![json!({
                    "type": "tool_use", "id": "c1", "name": "search", "input": {},
                })],
                thinking: None,
                thinking_signature: signature.map(str::to_string),
            };
            let resolved = if resolved_tool {
                std::collections::HashSet::from(["c1"])
            } else {
                std::collections::HashSet::new()
            };
            let blocks = reconstruct_assistant_blocks(&content, &resolved, false).unwrap();
            let reasoning: Vec<_> = blocks
                .iter()
                .filter(|block| matches!(block, ContentBlock::Thinking { .. }))
                .collect();
            assert_eq!(
                reasoning.len(),
                usize::from(resolved_tool && signature == Some(encrypted))
            );
            assert!(blocks.iter().any(
                |block| matches!(block, ContentBlock::Text { text, .. } if text == "answer")
            ));
        }
    }
    let orphan = MessageContent {
        text: String::new(),
        blocks: vec![json!({"type": "tool_use", "id": "c1", "name": "t", "input": {}})],
        thinking: None,
        thinking_signature: Some(encrypted.into()),
    };
    assert!(
        reconstruct_assistant_blocks(&orphan, &std::collections::HashSet::new(), false)
            .is_none()
    );
}

#[test]
fn build_prompt_compiles_and_runs() {
    let events: Vec<SessionEventRecord> = Vec::new();
    let out = build_prompt(&events, 0);
    assert!(out.is_empty(), "empty events → empty output");
}

/// REGRESSION: the orphan scan is bounded to the assistant's OWN turn.
///
/// A weaker/proxied model can reuse a call id across turns. With an
/// unbounded forward scan, the later turn's result marked the earlier
/// turn's abandoned `tool_use` as resolved — so an assistant message the
/// provider had already cached started rendering with an extra block, and
/// the whole message prefix was re-billed at `cache_creation` (and the
/// replayed block was still unpaired on the wire).
#[test]
fn a_reused_call_id_cannot_un_orphan_an_earlier_turn() {
    let turn_a = uuid::Uuid::new_v4();
    let turn_b = uuid::Uuid::new_v4();
    let assistant = |turn, text: &str| {
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: text.into(),
                blocks: vec![
                    json!({"type": "tool_use", "id": "c1", "name": "file_read", "input": {}}),
                ],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        })
    };
    let events: Vec<SessionEventRecord> = vec![
        assistant(turn_a, "turn A — abandoned before any result landed"),
        assistant(turn_b, "turn B — reuses the same call id"),
        mk_record(SessionEvent::ToolResult {
            turn_id: turn_b,
            call_id: "c1".into(),
            output: ToolOutput {
                value: json!("ok"),
                metadata: ToolOutputMetadata::default(),
            },
            at: now_ms(),
        }),
    ];

    let out = build_prompt(&events, 0);
    let tool_use_blocks: usize = out
        .iter()
        .filter_map(|m| match m {
            UnifiedMessage::Assistant { content } => Some(content),
            _ => None,
        })
        .flatten()
        .filter(|b| matches!(b, ContentBlock::ToolCall { id, .. } if id == "c1"))
        .count();
    assert_eq!(
        tool_use_blocks, 1,
        "only turn B owns the result for c1 — turn A's block must stay an \
         orphan and be dropped"
    );
    assert!(
        out.iter().any(|m| matches!(
            m,
            UnifiedMessage::Assistant { content }
                if content.iter().any(|b| matches!(
                    b,
                    ContentBlock::Text { text, .. } if text.starts_with("turn A")
                ))
        )),
        "dropping the orphan must not erase turn A's text"
    );
}

/// REGRESSION: in an autonomous tool loop (cron / subagent), the turn that
/// follows a tool round has NO new user message in the tail — the loop
/// continues on tool results alone. The provider must still see the
/// ORIGINAL user task, or the model loses what it was asked to do (Claude
/// replies "you didn't send any content"; weaker models loop, re-inventing
/// inputs). With `tail_start` = "just after the last assistant turn", the
/// opening task is windowed out. The full conversation must be emitted.
#[test]
fn autonomous_continuation_preserves_original_task() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "TASK: summarize today's Iran war news".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: String::new(),
                blocks: vec![
                    json!({"type": "tool_use", "id": "c1", "name": "web_fetch", "input": {"url": "https://bbc.com"}}),
                ],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        }),
        mk_record(SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: turn,
            call_id: "c1".into(),
            name: "web_fetch".into(),
            input: json!({"url": "https://bbc.com"}),
            at: now_ms(),
        }),
        mk_record(SessionEvent::ToolResult {
            turn_id: turn,
            call_id: "c1".into(),
            output: ToolOutput {
                value: json!("<headlines>"),
                metadata: ToolOutputMetadata::default(),
            },
            at: now_ms(),
        }),
    ];

    let tail_start = crate::harness::agent::tail_start_index(&events);
    let messages = build_prompt(&events, tail_start);

    let has_task = messages.iter().any(|m| match m {
        UnifiedMessage::User { content } => content
            .iter()
            .any(|b| matches!(b, ContentBlock::Text { text, .. } if text.contains("TASK: summarize today's Iran war news"))),
        _ => false,
    });
    assert!(
        has_task,
        "autonomous continuation dropped the original user task; messages={messages:#?}",
    );
}

/// codex `<turn_aborted>` parity: a user-cancelled run must leave a
/// visible interruption note at its position in the replayed
/// conversation; Completed/Errored terminal markers stay invisible.
#[test]
fn cancelled_run_marker_surfaces_interruption_note() {
    let turn = uuid::Uuid::new_v4();
    let user_msg = |text: &str| {
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: text.into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        })
    };
    let finished = |outcome: RunOutcome| {
        mk_record(SessionEvent::RunFinished {
            run_id: "r1".into(),
            outcome,
            at: now_ms(),
        })
    };
    let assistant = mk_record(SessionEvent::AssistantMessage {
        turn_id: turn,
        content: MessageContent {
            text: "working on the big task".into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        usage: None,
        at: now_ms(),
        model: None,
        model_provider: None,
        model_generation: None,
    });

    let note_present = |events: &[SessionEventRecord]| {
        build_prompt(events, 0).iter().any(|m| match m {
            UnifiedMessage::User { content } => content.iter().any(|b| {
                matches!(b, ContentBlock::Text { text, .. }
                    if text.contains("interrupted by the user"))
            }),
            _ => false,
        })
    };

    // Interrupt-mode restart shape: task → partial answer → user /stop →
    // replacement instruction. The new run must see the interruption.
    let cancelled = vec![
        user_msg("do the big task"),
        assistant.clone(),
        finished(RunOutcome::Cancelled),
        user_msg("actually, do something else"),
    ];
    assert!(
        note_present(&cancelled),
        "cancelled run left no interruption note in the replayed prompt",
    );

    // A normally-completed run is the ordinary seam between turns — no note.
    let completed = vec![
        user_msg("do the big task"),
        assistant,
        finished(RunOutcome::Completed),
        user_msg("thanks, next topic"),
    ];
    assert!(
        !note_present(&completed),
        "completed run must not fabricate an interruption note",
    );
}

/// Regression: when the previous assistant turn emitted tool_use blocks
/// but `act()` was interrupted before persisting a ToolResult/ToolError
/// for one of them, `build_prompt` must drop the orphan. Anthropic
/// (and Anthropic-compatible) APIs reject orphan tool_use blocks with
/// HTTP 400 ("tool_call_ids did not have response messages"), and the
/// orphan is otherwise replayed on every subsequent turn — bricking the
/// session.
#[test]
fn drops_orphan_tool_use_blocks_from_replayed_assistant() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::TurnStarted {
            turn_id: turn,
            trigger: TurnTrigger::UserMessage,
            at: now_ms(),
        }),
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "first".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: "Let me check.".into(),
                blocks: vec![
                    json!({"type": "tool_use", "id": "kept_id", "name": "tool_a", "input": {}}),
                    json!({"type": "tool_use", "id": "orphan_id", "name": "tool_b", "input": {}}),
                ],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        }),
        mk_record(SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: turn,
            call_id: "kept_id".into(),
            name: "tool_a".into(),
            input: json!({}),
            at: now_ms(),
        }),
        mk_record(SessionEvent::ToolResult {
            turn_id: turn,
            call_id: "kept_id".into(),
            output: ToolOutput {
                value: json!("ok"),
                metadata: ToolOutputMetadata::default(),
            },
            at: now_ms(),
        }),
        // Note: NO ToolResult/ToolError for "orphan_id" — this is the bug shape.
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "another query".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
    ];

    // Tail starts after the AssistantMessage (index 2 → tail_start = 3).
    let messages = build_prompt(&events, 3);

    let assistant_blocks = messages
        .iter()
        .find_map(|m| match m {
            crate::providers::message::UnifiedMessage::Assistant { content } => Some(content),
            _ => None,
        })
        .expect("assistant message present");
    let tool_use_ids: Vec<&str> = assistant_blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolCall { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_use_ids,
        vec!["kept_id"],
        "orphan tool_use must be filtered; only matched call survives",
    );
    // The text block is preserved even though one tool_use was dropped.
    assert!(assistant_blocks
        .iter()
        .any(|b| matches!(b, ContentBlock::Text { text, .. } if text == "Let me check.")));
}

/// REGRESSION (mid-loop steering ordering): the gateway injects a user
/// message straight into the live log, so it can land *between* an assistant
/// `tool_use` and its `tool_result`(s). Replayed verbatim that produces
/// `assistant[tool_use] → user → tool_result`, which Anthropic rejects with
/// HTTP 400 and lenient OpenAI-compatible proxies answer with an *empty*
/// completion — exhausting the empty-response retry and surfacing
/// "model returned empty response consecutively". The builder must keep every tool result contiguous
/// with its assistant turn and re-emit the injected user message AFTER them.
#[test]
fn steering_and_reverse_completions_preserve_model_tool_order() {
    use crate::session::tool_execution::{
        ToolExecutionAttempt, ToolExecutionInputEvidence, ToolExecutionKey,
        ToolExecutionSettlement,
    };
    let turn = uuid::Uuid::new_v4();
    let attempt_id = uuid::Uuid::new_v4();
    let key = ToolExecutionKey {
        turn_id: turn,
        call_id: "c1".into(),
    };
    let mut events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "do the task".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: String::new(),
                blocks: vec![
                    json!({"type": "tool_use", "id": "c1", "name": "tool_a", "input": {}}),
                    json!({"type": "tool_use", "id": "c2", "name": "tool_b", "input": {}}),
                ],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        }),
        mk_record(SessionEvent::ToolCallRequested {
            turn_id: turn,
            call_id: key.call_id.clone(),
            name: "tool_a".into(),
            input: json!({}),
            identity: None,
            at: now_ms(),
        }),
        mk_record(SessionEvent::ToolExecutionTracked {
            key: key.clone(),
            parent: None,
            operation_owner_user_id: None,
            at: now_ms(),
        }),
        mk_record(SessionEvent::ToolExecutionAdmitted {
            key: key.clone(),
            attempt: ToolExecutionAttempt {
                attempt_id,
                target: crate::capability::descriptor::CapabilityId {
                    namespace: "tool".into(),
                    name: "tool_a".into(),
                },
                input: ToolExecutionInputEvidence::Withheld,
                owner_generation: None,
                replay: None,
            },
            at: now_ms(),
        }),
        mk_record(SessionEvent::ToolResult {
            turn_id: turn,
            call_id: "c2".into(),
            output: ToolOutput {
                value: json!("result-2"),
                metadata: ToolOutputMetadata::default(),
            },
            at: now_ms(),
        }),
        // Steering lands before recovery supplies the missing first reply.
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "STEER: also handle the edge case".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
        mk_record(SessionEvent::ToolError {
            turn_id: turn,
            call_id: "c1".into(),
            error: "The caller stopped waiting before observing settlement.".into(),
            delivery_unavailable: true,
            at: now_ms(),
        }),
        mk_record(SessionEvent::ToolExecutionSettled {
            key,
            attempt_id,
            settlement: ToolExecutionSettlement::Succeeded,
            at: now_ms(),
        }),
    ];
    for (index, event) in events.iter_mut().enumerate() {
        event.seq = index as u64 + 1;
    }

    let messages = build_prompt(&events, 1);
    assert!(
        matches!(&messages[2], UnifiedMessage::ToolResult { content, .. }
        if matches!(&content[..], [ContentBlock::Text { text, .. }]
            if text.contains("the execution owner observed success") && text.contains("output is unavailable")))
    );

    // Position of the injected steering message and of each tool result.
    let steer_idx = messages
        .iter()
        .position(|m| match m {
            UnifiedMessage::User { content } => content.iter().any(|b| {
                matches!(b, ContentBlock::Text { text, .. }
                    if text.contains("STEER: also handle the edge case"))
            }),
            _ => false,
        })
        .expect("steering message must survive in the prompt");
    let tool_result_positions: Vec<_> = messages
        .iter()
        .enumerate()
        .filter_map(|(i, message)| match message {
            UnifiedMessage::ToolResult { tool_call_id, .. } => Some((i, tool_call_id.as_str())),
            _ => None,
        })
        .collect();

    assert_eq!(tool_result_positions, [(2, "c1"), (3, "c2")]);
    // The whole point: every tool result precedes the injected user message,
    // so tool_use/tool_result stay paired and the conversation is valid.
    assert!(
        tool_result_positions
            .iter()
            .all(|&(position, _)| position < steer_idx),
        "steering message must be re-emitted AFTER all tool results; \
         got steer at {steer_idx}, results at {tool_result_positions:?}; \
         messages={messages:#?}",
    );
}

/// Boundary case: when ALL tool_use blocks in the previous assistant
/// turn are orphans AND the assistant has no text, the entire assistant
/// message must be elided (no empty placeholder pushed). The signed
/// thinking block, if any, is also dropped because it would otherwise
/// stand alone — Anthropic rejects a thinking block without a paired
/// action.
#[test]
fn drops_entire_assistant_when_only_orphans_remain() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: String::new(),
                blocks: vec![
                    json!({"type": "tool_use", "id": "orphan_only", "name": "tool_x", "input": {}}),
                ],
                thinking: Some("planning...".into()),
                thinking_signature: Some("sig_z".into()),
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        }),
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "next".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
    ];

    let messages = build_prompt(&events, 1);
    assert!(
        !messages.iter().any(|m| matches!(
            m,
            crate::providers::message::UnifiedMessage::Assistant { .. }
        )),
        "no assistant message should be emitted when only orphans + thinking remain",
    );
    assert_eq!(messages.len(), 1, "expected only the new user message");
}

/// G2 (opencode parity): a real mid-loop user message — synthetic=false
/// AND tail_start > 0 — must be wrapped in `<system-reminder>` so the
/// model recognises it as a user interjection. The conversation-opening
/// user message (tail_start == 0) is never wrapped.
#[test]
fn g2_wraps_real_midloop_user_message_in_system_reminder() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: "Working on it.".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        }),
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "actually wait, do this instead".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
    ];
    let messages = build_prompt(&events, 1);
    let user_text = messages
        .iter()
        .find_map(|m| match m {
            crate::providers::message::UnifiedMessage::User { content } => {
                content.first().and_then(|b| match b {
                    ContentBlock::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("user message present");
    assert!(
        user_text.contains("<system-reminder>"),
        "real mid-loop user message must be wrapped; got: {user_text}",
    );
    assert!(
        user_text.contains("actually wait, do this instead"),
        "original user text preserved inside wrap",
    );
}

/// G2: synthetic user messages (verifier vetoes, MAX_STEPS hints) must
/// pass through unwrapped — the model has already been trained on the
/// `<system-reminder>` shape; wrapping a synthetic reminder inside
/// another reminder muddles the signal.
#[test]
fn g2_does_not_wrap_synthetic_user_message() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: "Done.".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        }),
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "[verifier veto] something".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: true,
            author_user_id: None,
        }),
    ];
    let messages = build_prompt(&events, 1);
    let user_text = messages
        .iter()
        .find_map(|m| match m {
            crate::providers::message::UnifiedMessage::User { content } => {
                content.first().and_then(|b| match b {
                    ContentBlock::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("user message present");
    assert!(
        !user_text.contains("<system-reminder>"),
        "synthetic user message must not be re-wrapped; got: {user_text}",
    );
    assert_eq!(user_text, "[verifier veto] something");
}

/// P2: when ≥3 tool errors accumulate in the tail window,
/// `build_prompt` MUST append a trailing user message carrying the
/// run-level failure summary (wrapped in `<system-reminder>`). This
/// is computed transient from session events — never persisted, so
/// the session log stays a faithful record while the LLM still sees
/// aggregate guidance ahead of its next Think.
#[test]
fn p2_appends_attempt_summary_when_threshold_crossed() {
    let turn = uuid::Uuid::new_v4();
    let mut events: Vec<SessionEventRecord> = vec![mk_record(SessionEvent::UserMessage {
        turn_id: turn,
        content: MessageContent {
            text: "find news on X".into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        at: now_ms(),
        synthetic: false,
        author_user_id: None,
    })];
    // 3 search calls all rate-limited
    for i in 0..3 {
        let cid = format!("call_{i}");
        events.push(mk_record(SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: turn,
            call_id: cid.clone(),
            name: "search".into(),
            input: json!({"q": "X"}),
            at: now_ms(),
        }));
        events.push(mk_record(SessionEvent::ToolError {
            turn_id: turn,
            call_id: cid,
            error: "HTTP 429 rate limit exceeded".into(),
            delivery_unavailable: false,
            at: now_ms(),
        }));
    }

    let messages = build_prompt(&events, 0);

    // Last message must be the synthetic summary user message.
    let last = messages.last().expect("at least one message");
    let last_text = match last {
        crate::providers::message::UnifiedMessage::User { content } => {
            content.first().and_then(|b| match b {
                ContentBlock::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
        }
        _ => None,
    }
    .expect("trailing user text present");
    assert!(
        last_text.contains("<system-reminder>"),
        "summary must be wrapped in system-reminder; got: {last_text}",
    );
    assert!(
        last_text.contains("(3 failures)"),
        "summary must report total count; got: {last_text}",
    );
    assert!(
        last_text.contains("search × 3 (rate_limited)"),
        "summary must group by (tool, kind); got: {last_text}",
    );
}

/// P2: below the threshold (2 failures), no summary is appended —
/// each error's own persistence_hint is sufficient and the aggregate
/// would be noise.
#[test]
fn p2_no_summary_below_threshold() {
    let turn = uuid::Uuid::new_v4();
    let mut events: Vec<SessionEventRecord> = vec![mk_record(SessionEvent::UserMessage {
        turn_id: turn,
        content: MessageContent {
            text: "first".into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        at: now_ms(),
        synthetic: false,
        author_user_id: None,
    })];
    for i in 0..2 {
        let cid = format!("call_{i}");
        events.push(mk_record(SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: turn,
            call_id: cid.clone(),
            name: "search".into(),
            input: json!({}),
            at: now_ms(),
        }));
        events.push(mk_record(SessionEvent::ToolError {
            turn_id: turn,
            call_id: cid,
            error: "HTTP 429".into(),
            delivery_unavailable: false,
            at: now_ms(),
        }));
    }

    let messages = build_prompt(&events, 0);
    let trailing_summary = messages.iter().rev().any(|m| match m {
        crate::providers::message::UnifiedMessage::User { content } => content.iter().any(|b| {
            matches!(b, ContentBlock::Text { text, .. } if text.contains("<system-reminder>") && text.contains("Tool attempt summary"))
        }),
        _ => false,
    });
    assert!(
        !trailing_summary,
        "no summary should be appended when failures < threshold",
    );
}

/// A deferred/stall-closed tool result has NO `ToolCallRequested` event
/// (the steer checkpoint and the stall closure emit the result before the
/// request event ever fires). The tool name must still resolve — from the
/// assistant turn's own `tool_use` block — because providers that key the
/// result on the function name (Gemini `functionResponse`) reject an
/// "unknown" placeholder.
#[test]
fn deferred_result_without_requested_event_resolves_name_from_tool_use_block() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "go".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
        mk_record(SessionEvent::AssistantMessage {
            turn_id: turn,
            content: MessageContent {
                text: String::new(),
                blocks: vec![
                    json!({"type": "tool_use", "id": "d1", "name": "web_search", "input": {"q": "x"}}),
                ],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        }),
        // Deferred result: no ToolCallRequested for "d1" anywhere.
        mk_record(SessionEvent::ToolResult {
            turn_id: turn,
            call_id: "d1".into(),
            output: ToolOutput {
                value: json!({"deferred": true}),
                metadata: ToolOutputMetadata::default(),
            },
            at: now_ms(),
        }),
    ];

    let messages = build_prompt(&events, 1);
    let resolved_name = messages
        .iter()
        .find_map(|m| match m {
            UnifiedMessage::ToolResult { tool_name, .. } => Some(tool_name.clone()),
            _ => None,
        })
        .expect("tool result present");
    assert_eq!(
        resolved_name, "web_search",
        "deferred result must resolve its name from the assistant tool_use block",
    );
}

/// Pair-integrity guard (hermes orphan-result parity): a ToolResult whose
/// originating assistant tool_use never made it into the rebuilt prompt
/// (missing assistant turn — failed persist, split-child head) must be
/// downgraded to plain user text, NOT replayed as a structural ToolResult
/// the provider rejects with HTTP 400.
#[test]
fn orphaned_tool_result_without_assistant_is_downgraded_to_text() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![
        mk_record(SessionEvent::UserMessage {
            turn_id: turn,
            content: MessageContent {
                text: "go".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }),
        // No AssistantMessage for this call anywhere in the log.
        mk_record(SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: turn,
            call_id: "lost1".into(),
            name: "web_fetch".into(),
            input: json!({"url": "https://x"}),
            at: now_ms(),
        }),
        mk_record(SessionEvent::ToolResult {
            turn_id: turn,
            call_id: "lost1".into(),
            output: ToolOutput {
                value: json!("fetched body"),
                metadata: ToolOutputMetadata::default(),
            },
            at: now_ms(),
        }),
    ];

    let messages = build_prompt(&events, 0);
    assert!(
        !messages
            .iter()
            .any(|m| matches!(m, UnifiedMessage::ToolResult { .. })),
        "orphaned result must not be replayed as a structural ToolResult; \
         messages={messages:#?}",
    );
    let note = messages
        .iter()
        .find_map(|m| match m {
            UnifiedMessage::User { content } => content.iter().find_map(|b| match b {
                ContentBlock::Text { text, .. } if text.contains("Orphaned result") => {
                    Some(text.clone())
                }
                _ => None,
            }),
            _ => None,
        })
        .expect("downgraded orphan note present");
    assert!(note.contains("web_fetch") && note.contains("fetched body"));
}

/// G2: the conversation-opening user message (tail_start == 0) is the
/// genuine first prompt and must NOT be wrapped — wrapping would
/// confuse the model on turn 1.
#[test]
fn g2_does_not_wrap_opening_user_message() {
    let turn = uuid::Uuid::new_v4();
    let events: Vec<SessionEventRecord> = vec![mk_record(SessionEvent::UserMessage {
        turn_id: turn,
        content: MessageContent {
            text: "hello, help me with X".into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        at: now_ms(),
        synthetic: false,
        author_user_id: None,
    })];
    let messages = build_prompt(&events, 0);
    let user_text = messages
        .iter()
        .find_map(|m| match m {
            crate::providers::message::UnifiedMessage::User { content } => {
                content.first().and_then(|b| match b {
                    ContentBlock::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("user message present");
    assert!(
        !user_text.contains("<system-reminder>"),
        "opening user message must not be wrapped; got: {user_text}",
    );
    assert_eq!(user_text, "hello, help me with X");
}
