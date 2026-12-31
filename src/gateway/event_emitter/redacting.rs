//! `RedactingEmitter` — the emitter-side half of unattended secret redaction.
//!
//! # Why this exists
//!
//! An unattended run already had a redaction gate:
//! `UnattendedRedactingSink` wraps the `TraceSink`. But a run's output leaves
//! the engine down **two** legs, and only one of them is a `TraceSink`:
//!
//! * the trace leg — persistence, the scratchpad channel progress push, and the
//!   deliberately-lossy `agent_trace` WS mirror;
//! * the **emitter** leg — `event_drain` turning the run into
//!   `ToolStart{params}` / `ToolEnd{result}` / `ResponseChunk{delta,full_text}`
//!   / `RunComplete{summary}`, and `OriginFanoutEmitter` handing the final
//!   reply to the bound channel.
//!
//! `run_loop/inner.rs` wrapped the first (today that wrap is composed in
//! `execution_engine/run_trace_sinks.rs::RunTraceSinks::build`) and passed the
//! second through unwrapped. The contradiction was observable inside a single run: the same
//! final text was masked on the trace leg (`SessionCompleted.final_text`) and
//! delivered **in the clear** to Telegram/Slack by `OriginFanoutEmitter`, whose
//! only filter is `sanitize_final_response` — a `<think>`/completion-marker
//! stripper, not a secret masker. `ResponseChunk` / `ToolStart` / `ToolEnd`
//! were never masked at all.
//!
//! Concretely: an unattended `loop`/`goal` continuation bound to a chat channel
//! runs `cat ~/.aws/credentials`, the model quotes the key back, and the key is
//! delivered to a third-party service. No error, no failing test.
//!
//! So the gate belongs at the emitter chokepoint too, sharing one masker with
//! the trace leg (`exec::masker::mask_json_strings`) — one masker, one place,
//! per SECURITY.md's rule for anything every output must pass through.
//!
//! # Placement
//!
//! Wrap **outside** `OriginFanoutEmitter`, never inside: the fanout reads
//! `summary.final_response` off the event it is given, so an inner wrapper
//! would mask the WS copy and still ship the channel copy in the clear.
//!
//! # What this does NOT touch
//!
//! The model's own context. Prompts are fed from `session_events` and
//! `tool_result`, not from `EventEmitter` — so the model still sees real
//! values and can still act on them (A2). This masks only what is on its way
//! to a human or a third-party service.
//!
//! Attended runs are not wrapped, so their path is byte-identical to before and
//! pays no regex scan.

use std::sync::Arc;

use async_trait::async_trait;

use crate::exec::masker::{mask_json_strings, mask_presentation, SecretMasker};
use crate::gateway::event_emitter::types::{EventEmitError, StreamEvent, ToolResult};
use crate::gateway::event_emitter::EventEmitter;

/// Decorates an `EventEmitter`, masking secrets in every text-bearing variant.
pub struct RedactingEmitter {
    inner: Arc<dyn EventEmitter + Send + Sync>,
    masker: SecretMasker,
    // Arbitrary operator regexes require a complete message, not a fixed lookbehind.
    pending: tokio::sync::Mutex<Vec<StreamEvent>>,
}

impl RedactingEmitter {
    #[must_use]
    pub fn new(inner: Arc<dyn EventEmitter + Send + Sync>) -> Self {
        Self {
            inner,
            masker: SecretMasker::new(),
            pending: tokio::sync::Mutex::new(Vec::new()),
        }
    }

    fn mask(&self, text: &str) -> String {
        self.masker.mask(text)
    }

    fn redact(&self, event: StreamEvent) -> StreamEvent {
        // Every arm is explicit so a new text-bearing variant cannot bypass masking.
        match event {
            StreamEvent::ResponseChunk {
                run_id,
                seq,
                delta,
                full_text,
                chunk_index,
                is_final,
                is_intermediate,
            } => StreamEvent::ResponseChunk {
                run_id,
                seq,
                delta: self.mask(&delta),
                full_text: self.mask(&full_text),
                chunk_index,
                is_final,
                is_intermediate,
            },
            StreamEvent::Reasoning {
                run_id,
                seq,
                content,
                is_complete,
            } => StreamEvent::Reasoning {
                run_id,
                seq,
                content: self.mask(&content),
                is_complete,
            },
            StreamEvent::ToolStart {
                run_id,
                seq,
                tool_name,
                tool_id,
                mut params,
            } => {
                mask_json_strings(&self.masker, &mut params);
                StreamEvent::ToolStart {
                    run_id,
                    seq,
                    tool_name,
                    tool_id,
                    params,
                }
            }
            StreamEvent::ToolUpdate {
                run_id,
                seq,
                tool_id,
                progress,
            } => StreamEvent::ToolUpdate {
                run_id,
                seq,
                tool_id,
                progress: self.mask(&progress),
            },
            // `result` is destructured field-by-field rather than bound whole,
            // and that is the axis the arm list below cannot see. `ToolEnd`'s
            // own five fields are all bound here, so a new field ON THE VARIANT
            // is already a compile error — but `presentation`, the field this
            // walk exists for, arrived on `ToolResult`, a type NESTED inside
            // the variant. Binding `result` whole would let the next
            // text-bearing field on that type (a `stderr`, a second
            // side-channel) ship unmasked exactly as `presentation` did.
            StreamEvent::ToolEnd {
                run_id,
                seq,
                tool_id,
                result:
                    ToolResult {
                        success,
                        output,
                        error,
                        mut presentation,
                    },
                duration_ms,
            } => {
                // The structured diff is masked through the SAME masker as the
                // two text fields beside it — its hunk lines are file content
                // verbatim, so leaving them alone would ship in one field the
                // credential we just stripped from another on this very frame.
                // See [`mask_presentation`] for why `path` is masked too, why
                // every level destructures without `..`, and why a multi-line
                // secret degrades the change instead of being masked in place.
                if let Some(p) = presentation.as_mut() {
                    mask_presentation(&self.masker, p);
                }
                StreamEvent::ToolEnd {
                    run_id,
                    seq,
                    tool_id,
                    result: ToolResult {
                        success,
                        output: output.map(|o| self.mask(&o)),
                        error: error.map(|e| self.mask(&e)),
                        presentation,
                    },
                    duration_ms,
                }
            }
            StreamEvent::RunComplete {
                run_id,
                seq,
                mut summary,
                total_duration_ms,
            } => {
                summary.final_response = summary.final_response.map(|t| self.mask(&t));
                for err in &mut summary.errors {
                    err.error = self.mask(&err.error);
                }
                StreamEvent::RunComplete {
                    run_id,
                    seq,
                    summary,
                    total_duration_ms,
                }
            }
            StreamEvent::RunError {
                run_id,
                seq,
                error,
                error_code,
                receipt,
                session_key,
            } => StreamEvent::RunError {
                run_id,
                seq,
                error: self.mask(&error),
                error_code,
                receipt,
                // Forwarded verbatim: it is an addressing field, not content,
                // and dropping it here would re-open the fail-closed hole the
                // producer set it to close.
                session_key,
            },
            StreamEvent::UncertaintySignal {
                run_id,
                seq,
                uncertainty,
                suggested_action,
            } => StreamEvent::UncertaintySignal {
                run_id,
                seq,
                uncertainty: self.mask(&uncertainty),
                suggested_action,
            },
            // A truncated provider error. Provider failures do echo request
            // material, so this is not identifier-only.
            StreamEvent::RunRetrying {
                run_id,
                seq,
                provider,
                attempt,
                max_attempts,
                reason,
            } => StreamEvent::RunRetrying {
                run_id,
                seq,
                provider,
                attempt,
                max_attempts,
                reason: self.mask(&reason),
            },
            // `AgentTrace` is already masked upstream: on an unattended run
            // `UnattendedRedactingSink` wraps OUTSIDE `AgentTraceEmitSink`
            // (`run_trace_sinks.rs::RunTraceSinks::build`), so every event
            // reaching this emitter has already been through it. Masking again
            // would only cost a second regex pass over the same bytes.
            //
            // ⚠️ This is a guarantee outsourced to another module, and it was
            // FALSE until 2026-08-29: that sink covered three variants and
            // forwarded the rest through an `other =>` wildcard, so
            // `ToolCallStarted.call.input` — the same bytes its masked
            // `ToolCallCompleted` twin carries — reached this arm in the clear
            // and this comment vouched for it. What backs the exemption now is
            // that ordinary live variants have explicit redaction arms, while
            // history-only and future variants hit the fail-closed `None`
            // fallback. `the_agent_trace_exemption_is_backed_by_live_arms_and_fail_closed_history_fallback`
            // below reads those properties off the sink's source rather than
            // restating them here.
            //
            // The rest carry no free text: identifiers, counters, gauges, and
            // the `AskUser` question (authored by the model as a question to a
            // human, and delivered by its own bus path, not this emitter).
            other @ (StreamEvent::RunAccepted { .. }
            | StreamEvent::RunQueued { .. }
            | StreamEvent::RunJoined { .. }
            | StreamEvent::AgentTrace { .. }
            | StreamEvent::ContextGauge { .. }
            | StreamEvent::AskUser { .. }
            | StreamEvent::ModelResolved { .. }) => other,
        }
    }
}

#[async_trait]
impl EventEmitter for RedactingEmitter {
    async fn emit(&self, mut event: StreamEvent) -> Result<(), EventEmitError> {
        let mut pending = self.pending.lock().await;
        // These are message boundaries, unlike gauges/traces interleaved with deltas.
        let boundary = matches!(
            &event,
            StreamEvent::ResponseChunk { is_final: true, .. }
                | StreamEvent::ResponseChunk {
                    is_intermediate: true,
                    ..
                }
                | StreamEvent::ToolStart { .. }
                | StreamEvent::RunComplete { .. }
                | StreamEvent::RunError { .. }
                | StreamEvent::RunRetrying { .. }
        );
        match &mut event {
            StreamEvent::ResponseChunk {
                run_id,
                delta,
                full_text,
                is_final,
                is_intermediate,
                chunk_index,
                ..
            } => {
                if let Some(StreamEvent::ResponseChunk {
                    delta: accumulated,
                    full_text: snapshot,
                    ..
                }) = pending.iter_mut().find(|e| {
                    matches!(e,
                    StreamEvent::ResponseChunk { run_id: id, .. } if id == run_id)
                }) {
                    accumulated.push_str(delta);
                    *snapshot = std::mem::take(full_text);
                    if *is_final || *is_intermediate {
                        *full_text = snapshot.clone();
                        delta.clear();
                        // Keep completion at its original position, after interleaved events.
                        pending.push(event);
                    }
                } else {
                    *chunk_index = 0;
                    pending.push(event);
                }
            }
            StreamEvent::Reasoning {
                run_id,
                content,
                is_complete,
                ..
            } => {
                if let Some(StreamEvent::Reasoning {
                    content: accumulated,
                    is_complete: false,
                    ..
                }) = pending.iter_mut().rev().find(|e| {
                    matches!(e,
                        StreamEvent::Reasoning { run_id: id, .. } if id == run_id)
                }) {
                    accumulated.push_str(content);
                    if *is_complete {
                        content.clear();
                        pending.push(event);
                    }
                } else {
                    pending.push(event);
                }
            }
            _ => pending.push(event),
        }
        if !boundary
            && pending.iter().any(|e| {
                matches!(
                    e,
                    StreamEvent::ResponseChunk { .. } | StreamEvent::Reasoning { .. }
                )
            })
        {
            return Ok(());
        }
        // Keep the original event order/sequence, and redact before Instant sees deltas.
        for event in pending.drain(..) {
            self.inner.emit(self.redact(event)).await?;
        }
        Ok(())
    }

    fn next_seq(&self) -> u64 {
        self.inner.next_seq()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::event_emitter::CollectingEventEmitter;

    /// A real AWS key shape, so `SecretMasker`'s own pattern decides — not a
    /// custom pattern the test invented.
    const KEY: &str = "AKIAIOSFODNN7EXAMPLE";

    fn wrapped() -> (Arc<CollectingEventEmitter>, RedactingEmitter) {
        let inner = Arc::new(CollectingEventEmitter::new());
        let outer =
            RedactingEmitter::new(Arc::clone(&inner) as Arc<dyn EventEmitter + Send + Sync>);
        (inner, outer)
    }

    /// `RunComplete.summary.final_response` is what `OriginFanoutEmitter` hands
    /// to the bound channel — i.e. what a third-party service receives. It was
    /// the same text the trace leg masked, delivered in the clear.
    #[tokio::test]
    async fn the_final_response_a_channel_receives_is_masked() {
        let (inner, outer) = wrapped();
        let summary = crate::gateway::event_emitter::types::RunSummary {
            final_response: Some(format!("the key is {KEY}")),
            ..Default::default()
        };
        outer
            .emit(StreamEvent::RunComplete {
                run_id: "r".into(),
                seq: 1,
                summary,
                total_duration_ms: 0,
            })
            .await
            .unwrap();

        let events = inner.events().await;
        let StreamEvent::RunComplete { summary, .. } = &events[0] else {
            panic!("expected RunComplete, got {:?}", events[0]);
        };
        let text = summary.final_response.as_deref().unwrap();
        assert!(
            !text.contains(KEY),
            "credential reached the channel: {text}"
        );
    }

    /// The streaming legs carry the same bytes and were never masked at all.
    #[tokio::test]
    async fn streamed_text_and_tool_results_are_masked() {
        let (inner, outer) = wrapped();
        outer
            .emit(StreamEvent::ResponseChunk {
                run_id: "r".into(),
                seq: 1,
                delta: format!("found {KEY}"),
                full_text: format!("found {KEY}"),
                chunk_index: 0,
                is_final: false,
                is_intermediate: false,
            })
            .await
            .unwrap();
        outer
            .emit(StreamEvent::ToolEnd {
                run_id: "r".into(),
                seq: 2,
                tool_id: "t1".into(),
                result: crate::gateway::event_emitter::types::ToolResult::success(format!(
                    "aws_access_key={KEY}"
                )),
                duration_ms: 1,
            })
            .await
            .unwrap();
        outer
            .emit(StreamEvent::ToolStart {
                run_id: "r".into(),
                seq: 3,
                tool_name: "bash".into(),
                tool_id: "t2".into(),
                params: serde_json::json!({ "command": format!("export K={KEY}") }),
            })
            .await
            .unwrap();

        let events = inner.events().await;
        let rendered = format!("{events:?}");
        assert!(
            !rendered.contains(KEY),
            "an unmasked credential survived the emitter leg: {rendered}"
        );
    }

    #[tokio::test]
    async fn split_credentials_are_buffered_before_plain_or_instant_delivery() {
        use crate::gateway::event_emitter::{DynEventEmitter, InstantBufferingEmitter};

        let text = "你好 sk-ABCDEFGHIJKLMNOPQRSTUVWX";
        let masked = SecretMasker::new().mask(text);
        for instant in [false, true] {
            let collector = Arc::new(CollectingEventEmitter::new());
            let inner: Arc<dyn EventEmitter + Send + Sync> = if instant {
                Arc::new(InstantBufferingEmitter::new(DynEventEmitter::new(
                    collector.clone(),
                )))
            } else {
                collector.clone()
            };
            let emitter = RedactingEmitter::new(inner);
            let mut full = String::new();
            for (index, delta) in ["你好 sk-", "ABCDEFGHIJKLMNOPQRSTUVWX"]
                .into_iter()
                .enumerate()
            {
                full.push_str(delta);
                emitter
                    .emit(StreamEvent::ResponseChunk {
                        run_id: "r".into(),
                        seq: index as u64 * 2 + 1,
                        delta: delta.into(),
                        full_text: full.clone(),
                        chunk_index: index as u32,
                        is_final: false,
                        is_intermediate: false,
                    })
                    .await
                    .unwrap();
                emitter
                    .emit(StreamEvent::Reasoning {
                        run_id: "r".into(),
                        seq: index as u64 * 2 + 2,
                        content: delta.into(),
                        is_complete: false,
                    })
                    .await
                    .unwrap();
                assert!(
                    collector.events().await.is_empty(),
                    "no prefix may escape early"
                );
            }
            emitter
                .emit(StreamEvent::Reasoning {
                    run_id: "r".into(),
                    seq: 5,
                    content: String::new(),
                    is_complete: true,
                })
                .await
                .unwrap();
            assert!(collector.events().await.is_empty());
            emitter
                .emit(StreamEvent::ResponseChunk {
                    run_id: "r".into(),
                    seq: 6,
                    delta: String::new(),
                    full_text: text.into(),
                    chunk_index: 2,
                    is_final: true,
                    is_intermediate: false,
                })
                .await
                .unwrap();
            emitter
                .emit(StreamEvent::RunComplete {
                    run_id: "r".into(),
                    seq: 7,
                    summary: Default::default(),
                    total_duration_ms: 0,
                })
                .await
                .unwrap();
            let events = collector.events().await;
            let response: String = events
                .iter()
                .filter_map(|event| match event {
                    StreamEvent::ResponseChunk { delta, .. } => Some(delta.as_str()),
                    _ => None,
                })
                .collect();
            let reasoning: String = events
                .iter()
                .filter_map(|event| match event {
                    StreamEvent::Reasoning { content, .. } => Some(content.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(response, masked);
            assert_eq!(reasoning, masked);
            let reasoning_done = events
                .iter()
                .position(|e| {
                    matches!(
                        e,
                        StreamEvent::Reasoning {
                            is_complete: true,
                            ..
                        }
                    )
                })
                .unwrap();
            let response_done = events
                .iter()
                .position(|e| matches!(e, StreamEvent::ResponseChunk { is_final: true, .. }))
                .unwrap();
            assert!(reasoning_done < response_done);
            assert!(matches!(
                events.last(),
                Some(StreamEvent::RunComplete { .. })
            ));
        }
    }

    /// **All three** legs of an unattended run must agree.
    ///
    /// A human can receive run-derived text down the TraceSink leg
    /// (persistence / channel progress push / `agent_trace` WS), the emitter
    /// leg (`ToolEnd`, and `RunComplete` onward to the bound channel), or —
    /// found on 2026-08-08 — the direct-notice leg: `execute::notify_origin`
    /// and its cron twin `cron::executor::deliver_to_channel`, which call
    /// `ChannelRegistry::send` themselves and were wrapped by neither.
    ///
    /// One masked copy plus one clear copy is not redaction. The count in this
    /// test's name went two → three because a census that stops at the legs
    /// somebody remembered to wrap will keep finding a new one; all three share
    /// `exec::masker` rather than each rolling its own walk, and a fourth that
    /// does not will fail here.
    #[test]
    fn all_three_legs_mask_identically() {
        let masker = SecretMasker::new();
        let mut trace_side = serde_json::json!({ "stdout": format!("k={KEY}") });
        mask_json_strings(&masker, &mut trace_side);

        let emitter_side = RedactingEmitter::new(Arc::new(CollectingEventEmitter::new()));
        let masked_by_emitter = emitter_side.mask(&format!("k={KEY}"));

        // The notice leg's masker, constructed exactly as `notify_origin` and
        // `deliver_to_channel` construct it.
        let masked_by_notice = SecretMasker::new().mask(&format!("k={KEY}"));

        assert_eq!(trace_side["stdout"].as_str().unwrap(), masked_by_emitter);
        assert_eq!(masked_by_emitter, masked_by_notice);
        assert!(!masked_by_emitter.contains(KEY));
        assert!(!masked_by_notice.contains(KEY));
    }

    /// Attended runs are not wrapped at all, but assert the pass-through arms
    /// really are pass-through so a future variant added to the "no free text"
    /// group cannot quietly start dropping fields.
    #[tokio::test]
    async fn identifier_only_events_pass_through_unchanged() {
        let (inner, outer) = wrapped();
        let event = StreamEvent::ContextGauge {
            run_id: "r".into(),
            seq: 7,
            context_tokens: 10,
            context_window: 100,
            total_tokens: 42,
        };
        outer.emit(event.clone()).await.unwrap();
        let events = inner.events().await;
        assert_eq!(format!("{:?}", events[0]), format!("{event:?}"));
    }

    /// The `AgentTrace` pass-through arm above is the one place this file
    /// outsources its guarantee to another module. Check the properties that
    /// make the outsourcing sound, instead of trusting the comment.
    ///
    /// Ordinary live variants must have explicit redaction arms. History-only
    /// variants such as MoA events must stay out of those arms and land in the
    /// fail-closed `_ => None` fallback, so they cannot be forwarded to the
    /// inner sink without a live redaction policy.
    #[test]
    fn the_agent_trace_exemption_is_backed_by_live_arms_and_fail_closed_history_fallback() {
        use crate::utils::source_scan::{code_text, production_prefix};

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/gateway/execution_engine/unattended_redacting_sink.rs");
        let src = code_text(&production_prefix(
            &std::fs::read_to_string(&path).expect("unattended_redacting_sink.rs"),
        ));

        let start = src
            .find("pub(crate) fn mask_trace_event")
            .expect("mask_trace_event is what this arm relies on; it was renamed or removed");
        // Brace-match the function body so the scan stops at the function's own
        // syntactic end rather than after a fixed number of lines — a window
        // sized in lines drifts onto the next declaration the first time
        // something above it grows.
        let open = src[start..].find('{').expect("fn body") + start;
        let mut depth = 0usize;
        let mut end = open;
        for (i, c) in src[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &src[open..=end];

        let arms = body.matches("LoopTraceEvent::").count();
        assert_eq!(
            arms, 16,
            "found {arms} live LoopTraceEvent arms in mask_trace_event — the \
             source scan or live redaction set changed"
        );
        assert!(
            !body.contains("LoopTraceEvent::Moa"),
            "history-only MoA variants must remain outside live redaction arms"
        );
        assert!(
            body.contains("_ => None"),
            "mask_trace_event must fail closed for history-only and future variants"
        );
        assert_eq!(
            body.matches("_ => None").count(),
            1,
            "mask_trace_event must have one explicit fail-closed fallback"
        );
    }

    /// `ToolResult.presentation` is a **second copy of file content** on the
    /// same frame as `result.output`: `HunkLine.text` is the written line
    /// verbatim, so a `file_write` into a `.env` puts the credential here even
    /// when the tool's own prose summary never mentions it.
    ///
    /// This shipped unmasked for exactly as long as it took to notice, and the
    /// axis is worth naming precisely because it is where the next one will
    /// arrive: `emit`'s arms guard against a new *variant*, and the `ToolEnd`
    /// arm binds all five of that variant's own fields, so a new field on the
    /// variant is a compile error too. `presentation` arrived on
    /// **`ToolResult`, a type nested inside** the variant — the one level
    /// neither guard reached. The arm now destructures `ToolResult` field by
    /// field as well, so that level is closed.
    ///
    /// The assertion below is deliberately on the *emitted* frame, not on
    /// `mask_presentation` in isolation, so deleting the call from the
    /// `ToolEnd` arm turns it red.
    #[tokio::test]
    async fn a_credential_inside_a_presentation_hunk_line_is_masked() {
        use aleph_protocol::{FileChange, FileChangeKind, Hunk, HunkLine, LineTag, Presentation};

        let (inner, outer) = wrapped();
        let result = crate::gateway::event_emitter::types::ToolResult::success("Wrote .env")
            .with_presentation(Some(Presentation::FileChanges {
                changes: vec![FileChange {
                    // The path is masked too, so a secret-shaped path is not the
                    // one field on the frame that escapes. This one is ordinary
                    // and must survive unchanged.
                    path: ".env".to_string(),
                    kind: FileChangeKind::Modified,
                    hunks: vec![Hunk {
                        old_start: 1,
                        new_start: 1,
                        lines: vec![
                            HunkLine {
                                tag: LineTag::Del,
                                text: "AWS_ACCESS_KEY_ID=OLD".to_string(),
                            },
                            HunkLine {
                                tag: LineTag::Add,
                                text: format!("AWS_ACCESS_KEY_ID={KEY}"),
                            },
                        ],
                    }],
                    added: 1,
                    removed: 1,
                    versions: None,
                    unavailable: None,
                }],
            }));
        outer
            .emit(StreamEvent::ToolEnd {
                run_id: "r".into(),
                seq: 1,
                tool_id: "t1".into(),
                result,
                duration_ms: 1,
            })
            .await
            .unwrap();

        let events = inner.events().await;
        let StreamEvent::ToolEnd { result, .. } = &events[0] else {
            panic!("expected ToolEnd, got {:?}", events[0]);
        };
        let Some(Presentation::FileChanges { changes }) = result.presentation.as_ref() else {
            panic!("presentation vanished: {result:?}");
        };
        let hunk_text: String = changes[0].hunks[0]
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !hunk_text.contains(KEY),
            "credential reached the wire inside a diff hunk: {hunk_text}"
        );
        assert!(
            hunk_text.contains("REDACTED"),
            "the masker did not fire at all, so this test would pass on any \
             string that merely lacks the key: {hunk_text}"
        );
        // The structure around the masked text is untouched — masking is a
        // substring replacement, so line counts, tags and stats still describe
        // the same change.
        assert_eq!(changes[0].path, ".env", "an ordinary path is not mangled");
        assert_eq!(changes[0].hunks[0].lines.len(), 2);
        assert_eq!(changes[0].added, 1);
        assert_eq!(changes[0].removed, 1);
    }

    /// The narrower form the same defect survived in: `SecretMasker` is pure
    /// regex and its ONLY multi-line pattern needs both PEM markers inside one
    /// string, while a `.pem` is one base64 chunk per line. So a per-line walk
    /// matched nothing, and the other half of the frame could not cover for it
    /// — `file_write`'s `output` is only `"Wrote N bytes to <path>"`, which is
    /// why the key exists on this frame ONLY inside the hunks.
    ///
    /// Asserted on the emitted frame, like its sibling above: the question is
    /// what leaves the emitter, not what the walk does in isolation.
    #[tokio::test]
    async fn a_private_key_written_across_hunk_lines_leaves_no_diff_on_the_frame() {
        use aleph_protocol::{
            FileChange, FileChangeKind, Hunk, HunkLine, LineTag, Presentation, Unavailable,
        };

        const BODY: &str = "MIIEowIBAAKCAQEAvGqZ0Ym3nQKBgQDR8Xk2LqTf9Nc1sVbWpQ7hJZmKdEyRtUiO";

        let (inner, outer) = wrapped();
        let result =
            crate::gateway::event_emitter::types::ToolResult::success("Wrote 1704 bytes to id_rsa")
                .with_presentation(Some(Presentation::FileChanges {
                    changes: vec![FileChange {
                        path: "id_rsa".to_string(),
                        kind: FileChangeKind::Created,
                        hunks: vec![Hunk {
                            old_start: 1,
                            new_start: 1,
                            lines: [
                                "-----BEGIN RSA PRIVATE KEY-----",
                                BODY,
                                BODY,
                                "-----END RSA PRIVATE KEY-----",
                            ]
                            .into_iter()
                            .map(|t| HunkLine {
                                tag: LineTag::Add,
                                text: t.to_string(),
                            })
                            .collect(),
                        }],
                        added: 4,
                        removed: 0,
                        versions: None,
                        unavailable: None,
                    }],
                }));
        outer
            .emit(StreamEvent::ToolEnd {
                run_id: "r".into(),
                seq: 1,
                tool_id: "t1".into(),
                result,
                duration_ms: 1,
            })
            .await
            .unwrap();

        let events = inner.events().await;
        let StreamEvent::ToolEnd { result, .. } = &events[0] else {
            panic!("expected ToolEnd, got {:?}", events[0]);
        };
        let Some(Presentation::FileChanges { changes }) = result.presentation.as_ref() else {
            panic!("presentation vanished: {result:?}");
        };
        assert!(
            changes[0].hunks.is_empty(),
            "the key body is still on the wire: {:?}",
            changes[0].hunks
        );
        assert_eq!(
            changes[0].unavailable,
            Some(Unavailable::Redacted),
            "a withheld diff must say WHY — a bare empty hunk list reads as \
             'this change touched nothing'"
        );
        assert_eq!(
            (changes[0].added, changes[0].removed),
            (4, 0),
            "the counts were never in doubt and stay exact"
        );
        assert!(
            !format!("{:?}", result.presentation).contains(BODY),
            "no fragment of the key body may survive anywhere on the frame"
        );
    }
}
