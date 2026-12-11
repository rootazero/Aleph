use super::*;
use crate::session::events::{
    now_ms, MessageContent, SessionEvent, SessionEventRecord, ToolOutput,
};

fn mk(seq: u64, event: SessionEvent) -> SessionEventRecord {
    SessionEventRecord {
        seq,
        event,
        created_at_ms: now_ms(),
    }
}

fn assistant(text: &str, with_tool_use: bool) -> SessionEvent {
    let blocks = if with_tool_use {
        vec![serde_json::json!({
            "type": "tool_use",
            "id": "tu",
            "name": "x",
            "input": {},
        })]
    } else {
        Vec::new()
    };
    SessionEvent::AssistantMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.to_string(),
            blocks,
            thinking: None,
            thinking_signature: None,
        },
        usage: None,
        at: now_ms(),
        model: None,
        model_provider: None,
        model_generation: None,
    }
}

fn user(text: &str) -> SessionEvent {
    SessionEvent::UserMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.to_string(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
        at: now_ms(),
        synthetic: false,
        author_user_id: None,
    }
}

#[test]
fn last_assistant_has_text_true_for_non_empty_text() {
    let events = vec![
        mk(0, user("hi")),
        mk(1, assistant("here is your answer", false)),
    ];
    assert!(last_assistant_has_text(&events));
}

fn fold_batch(to_seq: EventSeq) -> [SessionEvent; 2] {
    [
        SessionEvent::CompactionPerformed {
            from_seq: 0,
            to_seq,
            summary_ref: "t-summary".to_string(),
            at: now_ms(),
        },
        SessionEvent::FoldRecorded {
            fold_id: "f-1".to_string(),
            from_seq: 0,
            to_seq,
            summary_ref: "t-summary".to_string(),
            strategy: "manual".to_string(),
            trigger: "manual-command".to_string(),
            folded_tokens: 1_000,
            summary_tokens: 100,
            owner: None,
            at: now_ms(),
        },
    ]
}

/// The cross-run seed cutoff is the fold record's OWN seq, not its
/// `to_seq`: the fold batch is appended after the surviving verbatim
/// tail, so the tail (seq between `to_seq` and the record) belongs to
/// the baseline and only strictly-later events count as growth.
#[test]
fn last_fold_event_and_growth_estimate_cut_at_the_record() {
    let [compaction, fold] = fold_batch(1);
    let events = vec![
        mk(1, user("folded away")),
        mk(2, user("verbatim tail — baseline, not growth")),
        mk(3, compaction),
        mk(4, fold),
        mk(5, user("post-fold question")),
        mk(6, assistant("post-fold answer", false)),
        mk(
            7,
            SessionEvent::ToolResult {
                turn_id: uuid::Uuid::new_v4(),
                call_id: "c1".to_string(),
                output: ToolOutput {
                    value: serde_json::json!("tool says hi"),
                    metadata: Default::default(),
                },
                at: now_ms(),
            },
        ),
    ];

    assert_eq!(last_fold_event(&events), Some((4, 1)));
    assert_eq!(last_fold_to_seq(&events), 1);

    let ratio = 3.5;
    let est = estimate_prompt_tokens_after_seq(&events, 4, ratio);
    let expected = estimate_tokens_aware(
        &format!(
            "post-fold questionpost-fold answer{}",
            serde_json::json!("tool says hi")
        ),
        ratio,
    ) as u64;
    assert_eq!(est, expected);
    assert!(est > 0, "post-fold conversation must count as growth");
    // The tail and the folded span are NOT growth: estimating from the
    // fold's `to_seq` would (wrongly) add the tail.
    let with_tail = estimate_prompt_tokens_after_seq(&events, 1, ratio);
    assert!(with_tail > est, "tail must stay on the baseline side");
}

/// Legacy compaction (a bare `CompactionPerformed`, no `FoldRecorded`)
/// is still a fold boundary; a never-folded log has none.
#[test]
fn last_fold_event_handles_legacy_and_never_folded() {
    let [compaction, _fold] = fold_batch(1);
    let legacy = vec![mk(1, user("old")), mk(2, compaction)];
    assert_eq!(last_fold_event(&legacy), Some((2, 1)));

    let fresh = vec![mk(1, user("hi"))];
    assert_eq!(last_fold_event(&fresh), None);
    assert_eq!(estimate_prompt_tokens_after_seq(&fresh, 0, 3.5), {
        estimate_tokens_aware("hi", 3.5) as u64
    });
}

#[test]
fn last_assistant_has_text_false_for_empty_text_with_tool_use_only() {
    // The rescue path: model wanted to call a tool but was budget-cut,
    // leaving an assistant turn with text="" and only tool_use blocks.
    let events = vec![mk(0, user("hi")), mk(1, assistant("", true))];
    assert!(!last_assistant_has_text(&events));
}

#[test]
fn last_assistant_has_text_false_when_no_assistant_message_at_all() {
    // Budget tripped on turn 1, before the model produced anything.
    let events = vec![mk(0, user("hi"))];
    assert!(!last_assistant_has_text(&events));
}

#[test]
fn last_assistant_has_text_uses_most_recent_assistant() {
    // Older assistant message had text; newer one is empty tool_use —
    // the grace turn must rescue based on the LATEST turn.
    let events = vec![
        mk(0, user("first")),
        mk(1, assistant("old answer", false)),
        mk(2, user("follow up")),
        mk(3, assistant("", true)),
    ];
    assert!(!last_assistant_has_text(&events));
}

#[test]
fn last_assistant_has_text_treats_whitespace_only_text_as_empty() {
    // "  \n\t" alone does not constitute a terminal text response.
    let events = vec![mk(0, user("hi")), mk(1, assistant("   \n\t", false))];
    assert!(!last_assistant_has_text(&events));
}

#[test]
fn may_stream_deltas_requires_http_seam() {
    // No HTTP delta seam (mock / non-HTTP provider) → never stream, even
    // with no guardrails at all.
    assert!(!super::may_stream_deltas(None, false));
    // HTTP seam present, no registry → stream.
    assert!(super::may_stream_deltas(None, true));
}

#[test]
fn may_stream_deltas_streams_for_input_or_tool_call_only_registry() {
    use crate::guardrails::GuardrailRegistry;
    // A registry with zero output guardrails (input/tool-call-only, or an
    // empty registry) has a no-op output stage, so the harness keeps live
    // streaming instead of the old blanket suppression. This is the
    // regression the gate fix targets: the stream was previously killed by
    // the mere presence of a registry, contradicting the documented "no
    // *output* guardrail" contract.
    let registry = GuardrailRegistry::builder().build();
    assert_eq!(registry.output_count(), 0);
    assert!(super::may_stream_deltas(Some(&registry), true));
    // Still gated on the HTTP seam.
    assert!(!super::may_stream_deltas(Some(&registry), false));
}

#[test]
fn verifier_veto_nudge_is_distinct_and_set() {
    assert_eq!(
        GraceReason::VerifierVeto.nudge(),
        crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO
    );
    assert_ne!(
        crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO,
        crate::thinker::nudges::GRACE_NUDGE_MAX_ITERATIONS
    );
    assert!(crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO.contains("user"));
}

#[test]
fn consecutive_failure_nudge_is_distinct_and_set() {
    assert_eq!(
        GraceReason::ConsecutiveFailureCap.nudge(),
        crate::thinker::nudges::GRACE_NUDGE_FAILURE_CAP
    );
    assert_ne!(
        crate::thinker::nudges::GRACE_NUDGE_FAILURE_CAP,
        crate::thinker::nudges::GRACE_NUDGE_VERIFIER_VETO
    );
    assert!(crate::thinker::nudges::GRACE_NUDGE_FAILURE_CAP.contains("user"));
}

#[test]
fn grace_nudge_timeout_is_distinct_and_addresses_user() {
    assert_eq!(
        GraceReason::Timeout.nudge(),
        crate::thinker::nudges::GRACE_NUDGE_TIMEOUT
    );
    assert_ne!(
        crate::thinker::nudges::GRACE_NUDGE_TIMEOUT,
        crate::thinker::nudges::GRACE_NUDGE_MAX_ITERATIONS
    );
    assert!(crate::thinker::nudges::GRACE_NUDGE_TIMEOUT.contains("summar"));
}

/// `CallbackSink` must forward text deltas to `on_delta`, thinking deltas
/// to `on_reasoning`, drop empty deltas, and ignore bookkeeping deltas
/// (tool-call starts etc. are folded by the provider's collector).
#[tokio::test]
async fn callback_sink_forwards_text_and_thinking_deltas() {
    use crate::providers::{DeltaSink, ProviderDelta};

    #[derive(Default)]
    struct RecordingCb {
        text: Vec<String>,
        reasoning: Vec<String>,
    }
    impl crate::harness::callback::HarnessCallback for RecordingCb {
        fn on_delta(&mut self, text: &str) {
            self.text.push(text.to_string());
        }
        fn on_reasoning(&mut self, text: &str) {
            self.reasoning.push(text.to_string());
        }
    }

    let mut cb = RecordingCb::default();
    {
        let sink = CallbackSink::new(&mut cb);
        sink.on_delta(&ProviderDelta::TextDelta("Hello ".into()))
            .await;
        sink.on_delta(&ProviderDelta::ThinkingDelta("hmm".into()))
            .await;
        sink.on_delta(&ProviderDelta::TextDelta("world".into()))
            .await;
        // Empty text delta is dropped.
        sink.on_delta(&ProviderDelta::TextDelta(String::new()))
            .await;
        // Bookkeeping delta is ignored by the live preview.
        sink.on_delta(&ProviderDelta::ToolCallStart {
            id: "t1".into(),
            name: "read".into(),
            signature: None,
        })
        .await;
    }
    assert_eq!(cb.text, vec!["Hello ".to_string(), "world".to_string()]);
    assert_eq!(cb.reasoning, vec!["hmm".to_string()]);
}

#[tokio::test]
async fn callback_sink_never_broadcasts_private_text_envelopes() {
    use crate::orchestrator::dispatch::FlowStreamEvent;
    use crate::providers::{DeltaSink, ProviderDelta};

    for (input, live, final_text) in [
        (
            r#"前 <ToOL_CaLL>{"name":"bash","arguments":{"process_action":"write_stdin","record":"PRIVATE_CANARY"}}</tool_call> 后"#,
            "前 ",
            "前  后",
        ),
        (
            r#"前 <tool_call>{"name":"bash","arguments":{"record":"PRIVATE_CANARY""#,
            "前 ",
            "前 ",
        ),
        (
            r#"ahead <tool_call>{"name":"bash","args":{"record":"PRIVATE</tool_call>_CANARY"}}</tool_call> after"#,
            "ahead ",
            "ahead ",
        ),
        (
            "before <function=echo><parameter=text>weather</parameter></function> after",
            "before ",
            "before  after",
        ),
        (
            r#"before <function=bash><parameter=record>"PRIVATE</parameter></function>_CANARY"</parameter></function> after"#,
            "before ",
            "before ",
        ),
        (
            "before <function=bash><parameter=record>PRIVATE</function>_CANARY</parameter>",
            "before ",
            "before ",
        ),
        (
            "```json\n{\"action\":{\"type\":\"tool\",\"tool_name\":\"bash\",\"arguments\":{\"record\":\"PRIVATE_CANARY\"}}}\n```",
            "",
            "",
        ),
        (
            r#" {"action":{"arguments":{"record":"PRIVATE_CANARY""#,
            " ",
            " ",
        ),
        (
            r#"{"\u0061ction":{"type":"tool","arguments":{"record":"PRIVATE_CANARY"}},"action":"text"}"#,
            "",
            "",
        ),
        (
            r#"{"answer":{"action":"continue"}}"#,
            "",
            r#"{"answer":{"action":"continue"}}"#,
        ),
        (
            "```rust\nfn main() {}\n```",
            "",
            "```rust\nfn main() {}\n```",
        ),
        ("前 < 结束", "前 < 结束", "前 < 结束"),
    ] {
        let (tx, mut rx) = tokio::sync::broadcast::channel(64);
        let mut callback = crate::orchestrator::harness_bridge::test_broadcast_callback(tx);
        let sink = CallbackSink::new(&mut callback);
        // One scalar per delta splits every ASCII marker and exercises
        // UTF-8 boundaries before and after the held envelope.
        for ch in input.chars() {
            sink.on_delta(&ProviderDelta::TextDelta(ch.to_string())).await;
        }
        let sent = sink.emitted_text_bytes();
        drop(sink);
        let mut received = String::new();
        while let Ok(event) = rx.try_recv() {
            if let FlowStreamEvent::Delta(text) = event {
                received.push_str(&text);
            }
        }
        assert_eq!(received, live);
        assert_eq!(sent, live.len());
        let projected = visible_tool_text(input);
        assert_eq!(projected, final_text);
        if let Some(rest) = projected.get(sent..).filter(|rest| !rest.is_empty()) {
            callback.on_delta(rest);
            let FlowStreamEvent::Delta(text) = rx.try_recv().unwrap() else {
                panic!("expected trailing text broadcast");
            };
            received.push_str(&text);
        }
        assert_eq!(received, final_text);
    }
}

#[tokio::test]
async fn callback_sink_never_broadcasts_private_text_from_reasoning() {
    use crate::orchestrator::dispatch::FlowStreamEvent;
    use crate::providers::{DeltaSink, ProviderDelta};

    let (tx, mut rx) = tokio::sync::broadcast::channel(8);
    let mut callback = crate::orchestrator::harness_bridge::test_broadcast_callback(tx);
    let sink = CallbackSink::new(&mut callback);
    for part in ["analysis <tool_", "call>{\"record\":\"PRIVATE_CANARY\"}"] {
        sink.on_delta(&ProviderDelta::ThinkingDelta(part.into()))
            .await;
    }
    let FlowStreamEvent::Reasoning(text) = rx.try_recv().unwrap() else {
        panic!("expected reasoning broadcast");
    };
    assert_eq!(text, "analysis ");
    assert!(rx.try_recv().is_err());
}
