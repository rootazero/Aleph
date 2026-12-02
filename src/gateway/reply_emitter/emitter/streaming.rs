use crate::sync_primitives::Ordering;
use async_trait::async_trait;
use tracing::{debug, warn};

use super::super::sanitize::sanitize_llm_output;
use super::{NativeStreamState, ReplyEmitter};
use crate::gateway::channel::OutboundMessage;
use crate::gateway::event_emitter::{EventEmitError, EventEmitter, RunSummary, StreamEvent};
use crate::gateway::streaming::StreamAction;

/// Status strings shown while a Teams-native stream is buffering.
/// Relocated from `gateway::interfaces::msteams::types` after the
/// msteams channel module was severed — the only live consumer was
/// the native-stream `start` path here.
const TEAMS_STATUS_TEXTS: &[&str] = &[
    "Looking that up...",
    "Pulling the pieces together...",
    "Checking the details...",
    "Putting an answer together...",
];

/// Pick a pseudo-random status string from `TEAMS_STATUS_TEXTS`.
/// Originally `pick_status_text` in the now-deleted msteams tree.
#[must_use]
fn pick_status_text() -> &'static str {
    use std::time::SystemTime;
    let seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as usize;
    TEAMS_STATUS_TEXTS[seed % TEAMS_STATUS_TEXTS.len()]
}

impl ReplyEmitter {
    /// Deliver a completed run's answer: the whole body of the `RunComplete`
    /// arm, called between [`ReplyEmitter::begin_answering`] and
    /// [`ReplyEmitter::end_answering`] so the side-answer badge covers exactly
    /// this call and nothing before or after it.
    async fn deliver_final_answer(&self, summary: RunSummary) -> Result<(), EventEmitError> {
        // Stop the persistent typing indicator
        self.typing_cancel.cancel();

        // Finalize native stream if active
        if self.bound_reply.is_none() && !self.native_disabled.load(Ordering::SeqCst) {
            if let Some(ref handler) = self.native_handler {
                let state = self.native_stream_state.lock().await.take();
                if let Some(s) = state {
                    let text = {
                        let mut buffer = self.buffer.lock().await;
                        let raw = std::mem::take(&mut *buffer);
                        sanitize_llm_output(&raw).into_owned()
                    };
                    if !text.is_empty() {
                        // Marked here rather than into `text`: the
                        // failure arm below re-fills the buffer with
                        // `text` for the ordinary path to deliver, and
                        // that path marks again at the chokepoint.
                        let message = OutboundMessage::text(
                            self.route.conversation_id.as_str(),
                            self.mark_side_answer(&text).as_ref(),
                        );
                        match handler
                            .stream_finalize(&self.route.conversation_id, &s.stream_id, message)
                            .await
                        {
                            Ok(_result) => {
                                self.has_sent.store(true, Ordering::SeqCst);
                                // Stop typing, react success, close the media
                                // leg — then return. This branch used to
                                // `let _ =` the drain, silently dropping every
                                // attachment; and because it returns early it
                                // never reaches the cleanup at the end of
                                // `RunComplete`, so it has to close the leg
                                // itself. `deliver_run_media` is both halves.
                                self.typing_cancel.cancel();
                                self.react_on_inbound("\u{1f44d}").await;
                                self.deliver_run_media().await;
                                return Ok(());
                            }
                            Err(e) => {
                                warn!("Native stream_finalize failed, falling back: {}", e);
                                // Re-fill buffer for normal path
                                *self.buffer.lock().await = text;
                            }
                        }
                    }
                }
            }
        }

        // Choose the body before terminal metadata can make an empty buffer look populated.
        let mut text = std::mem::take(&mut *self.buffer.lock().await);
        let body_from_summary = text.is_empty();
        if body_from_summary {
            text = summary.final_response.clone().unwrap_or_default();
        }
        let mut suffix = String::new();

        // Hermes-summary-wiring: append a one-line cap notice when
        // the run did not complete cleanly. Pulls `terminate_reason`
        // off the enriched RunSummary; silent when the field is
        // missing (legacy producers) or equals "completed".
        if let Some(notice) = cap_notice_for(&summary, self.config.locale) {
            suffix.push_str(&notice);
        }

        // Append fallback notice for non-Panel channels (Telegram, CLI, etc.).
        // The arrow is dropped when the model id is unchanged — the run
        // moved to a different *provider* serving the same id, and
        // "gpt-4o → gpt-4o" reads as a bug. Same guard the TUI and CLI
        // renderers already apply; this one lacked it because until the
        // route witness landed, nothing could set `is_fallback` truthfully
        // and the branch never actually ran.
        if let Some(info) = self.fallback_info.lock().await.take() {
            let head = match info.original_model.as_deref() {
                Some(orig) if orig != info.model => {
                    format!("{orig} \u{2192} {}", info.model)
                }
                _ => info.model.clone(),
            };
            let notice = format!("\n\n\u{26a1} {head} ({})", info.provider);
            suffix.push_str(&notice);
        }

        // Optional runtime-metadata footer (model · tokens · duration
        // · cost · cwd, plus an opt-in `tools` digest). Off unless
        // `gateway.runtime_footer.enabled = true` in TOML.
        if self.config.footer.enabled {
            let model_label = self.model_label.lock().await.clone();
            let cwd = std::env::current_dir()
                .ok()
                .and_then(|p| p.to_str().map(|s| s.to_string()));
            let home = std::env::var("HOME").ok();
            let inputs = crate::gateway::runtime_footer::RuntimeFooterInputs {
                model: model_label.as_deref(),
                total_tokens: Some(summary.total_tokens),
                cwd: cwd.as_deref(),
                duration_ms: summary.duration_ms,
                cost_usd: summary.estimated_cost_usd,
                tool_summaries: &summary.tool_summaries,
            };
            let block = crate::gateway::runtime_footer::build_footer_block(
                &self.config.footer,
                &inputs,
                home.as_deref(),
            );
            if !block.is_empty() {
                suffix.push_str(&block);
            }
        }

        text.push_str(&suffix);
        let reasoning = self.take_reasoning_buffer().await;
        if self.bound_stream_selected() {
            return self.settle_bound_reply(&text, reasoning.as_deref()).await;
        }

        if !text.is_empty() {
            if self.should_voice().await {
                let _ = self.send_as_voice(&text).await;
            } else if self.config.stream_enabled {
                // Send explicit reasoning first if available.
                //
                // Its own message, and never the answer — `send_aside_to_channel`
                // rather than `send_to_channel` because the latch is already
                // open here (see this function's caller) and the badge must
                // not reach a chain-of-thought preview.
                if let Some(ref r) = reasoning {
                    self.send_aside_to_channel(&format!("🤔 {r}")).await;
                }
                // Finalize the streaming controller
                let mut ctrl = self.streaming.lock().await;
                if body_from_summary && ctrl.buffer().is_empty() && ctrl.message_id().is_none() {
                    ctrl.push_chunk(summary.final_response.as_deref().unwrap_or_default());
                }
                // Only decorate the current tail: earlier overflow pages are already delivered.
                ctrl.push_chunk(&suffix);
                match ctrl.finalize() {
                    StreamAction::SendFinal(final_text) => {
                        drop(ctrl);
                        if self.should_voice().await {
                            let _ = self.send_as_voice(&final_text).await;
                        } else {
                            self.send_to_channel(&final_text).await;
                        }
                    }
                    StreamAction::EditFinal(final_text) => {
                        let final_text = sanitize_llm_output(&final_text);
                        // Edit-based streaming: the message is already
                        // on screen, unmarked, growing. The badge
                        // therefore arrives ATOMICALLY AT SETTLE, in
                        // this one rewrite, rather than from the first
                        // frame — the alternative would mean marking
                        // every debounced edit, i.e. marking the
                        // streaming chunks, which is precisely what the
                        // marker is not for.
                        let final_text = self.mark_side_answer(&final_text);
                        let msg_id = ctrl.message_id().cloned();
                        drop(ctrl);
                        if let Some(msg_id) = msg_id {
                            let _ = self
                                .channel_registry
                                .edit(
                                    &self.route.channel_id,
                                    &self.route.conversation_id,
                                    &msg_id,
                                    &final_text,
                                )
                                .await;
                        }
                    }
                    StreamAction::Done => {
                        // Body bytes can be up-to-date while the visible cursor still needs settling.
                        let settled = sanitize_llm_output(ctrl.buffer()).into_owned();
                        let msg_id = ctrl.message_id().cloned();
                        drop(ctrl);
                        if let Some(msg_id) = msg_id {
                            if !settled.is_empty() {
                                let _ = self
                                    .channel_registry
                                    .edit(
                                        &self.route.channel_id,
                                        &self.route.conversation_id,
                                        &msg_id,
                                        &self.mark_side_answer(&settled),
                                    )
                                    .await;
                            }
                        }
                    }
                    _ => {
                        drop(ctrl);
                    }
                }
                let media = self.drain_and_send_media().await;
                self.send_media_standalone(media).await;
            } else {
                self.send_to_channel_with_reasoning(&text, reasoning.as_deref())
                    .await;
            }
        }

        // React with 👍 on successful completion
        self.react_on_inbound("👍").await;

        // Last chance to deliver media, then drop the temp files. Every
        // drain above hangs off a non-empty reply, so a run that produced
        // ONLY media — the model calls `media_send` and stops — left the
        // queue full and the user with nothing. Idempotent: the buffer is
        // `mem::take`n, so a run that already drained finds it empty.
        self.deliver_run_media().await;
        Ok(())
    }
}

#[async_trait]
impl EventEmitter for ReplyEmitter {
    async fn emit(&self, event: StreamEvent) -> Result<(), EventEmitError> {
        match event {
            StreamEvent::ResponseChunk {
                delta,
                is_final,
                is_intermediate,
                ..
            } => {
                if self.bound_stream_selected() {
                    if is_intermediate {
                        if !delta.is_empty() && !self.run_complete_handled.load(Ordering::SeqCst) {
                            self.send_aside_to_channel(&delta).await;
                        }
                    } else {
                        self.push_bound_snapshot(&delta).await;
                    }
                    return Ok(());
                }
                if is_intermediate {
                    if delta.is_empty() {
                        // Intermediate boundary marker from DeltaSink: the LLM
                        // finished one iteration (tool use) and will continue.
                        if self.config.stream_enabled {
                            // Voice mode: streaming was skipped, buffer holds
                            // the text for RunComplete to convert to TTS.
                            // Do NOT finalize or clear — just reset controller.
                            if self.should_voice().await {
                                let mut ctrl = self.streaming.lock().await;
                                ctrl.reset();
                            } else {
                                // Streaming mode: the text was already delivered via
                                // real-time edits.  Finalize the current streamed
                                // message (perform any pending edit), then reset the
                                // controller so the next iteration starts a fresh
                                // message.  Do NOT send a new standalone message —
                                // the text is already visible to the user.
                                let mut ctrl = self.streaming.lock().await;
                                match ctrl.finalize() {
                                    StreamAction::EditFinal(text) => {
                                        let text = sanitize_llm_output(&text);
                                        if let Some(msg_id) = ctrl.message_id().cloned() {
                                            let _ = self
                                                .channel_registry
                                                .edit(
                                                    &self.route.channel_id,
                                                    &self.route.conversation_id,
                                                    &msg_id,
                                                    &text,
                                                )
                                                .await;
                                        }
                                    }
                                    StreamAction::SendFinal(text) => {
                                        // Rare: text never reached initial threshold.
                                        // Send it now as a new message.
                                        drop(ctrl);
                                        self.send_to_channel(&text).await;
                                        // Re-acquire for reset below
                                        let mut ctrl = self.streaming.lock().await;
                                        ctrl.reset();
                                        let mut buffer = self.buffer.lock().await;
                                        let _ = std::mem::take(&mut *buffer);
                                        return Ok(());
                                    }
                                    StreamAction::Done => {
                                        if let Some(msg_id) = ctrl.message_id().cloned() {
                                            let text = sanitize_llm_output(ctrl.buffer());
                                            let _ = self
                                                .channel_registry
                                                .edit(
                                                    &self.route.channel_id,
                                                    &self.route.conversation_id,
                                                    &msg_id,
                                                    &text,
                                                )
                                                .await;
                                        }
                                    }
                                    _ => {}
                                }
                                ctrl.reset();
                                drop(ctrl);
                                // Clear buffer (text was already streamed)
                                let mut buffer = self.buffer.lock().await;
                                let _ = std::mem::take(&mut *buffer);
                            } // end else (non-voice)
                        } else {
                            // Non-streaming: flush buffer as standalone message
                            let mut buffer = self.buffer.lock().await;
                            let accumulated = std::mem::take(&mut *buffer);
                            drop(buffer);
                            if !accumulated.is_empty() {
                                if self.should_voice().await {
                                    let _ = self.send_as_voice(&accumulated).await;
                                } else {
                                    self.send_to_channel(&accumulated).await;
                                }
                            }
                        }
                    } else {
                        // Non-empty intermediate: send immediately as standalone message
                        if self.should_voice().await {
                            let _ = self.send_as_voice(&delta).await;
                        } else {
                            self.send_to_channel(&delta).await;
                        }
                    }
                    // Do NOT buffer — this is a separate message from the final response
                } else {
                    // React with 👀 on first non-intermediate chunk and start typing indicator
                    if !self.has_sent.load(Ordering::SeqCst) && !delta.is_empty() {
                        self.react_on_inbound("👀").await;
                        self.start_typing_indicator();
                    }

                    // Existing behavior: accumulate text into buffer
                    if !delta.is_empty() {
                        self.buffer.lock().await.push_str(&delta);
                    }

                    // Real-time streaming: push chunks to controller and act
                    // Skip streaming text when voice mode is active — buffer only,
                    // voice reply will be sent on RunComplete.
                    if self.config.stream_enabled && !delta.is_empty() && !self.should_voice().await
                    {
                        let mut ctrl = self.streaming.lock().await;
                        ctrl.push_chunk(&delta);
                        match ctrl.poll_action() {
                            StreamAction::SendInitial(text) => {
                                let mut text = sanitize_llm_output(&text).into_owned();
                                text.push_str(
                                    crate::gateway::reply_emitter::emitter::STREAMING_CURSOR,
                                );
                                let message = OutboundMessage {
                                    conversation_id: self.route.conversation_id.clone(),
                                    text,
                                    attachments: vec![],
                                    reply_to: self.route.reply_to.clone(),
                                    inline_keyboard: None,
                                    metadata: Default::default(),
                                };
                                if let Ok(result) = self
                                    .channel_registry
                                    .send(&self.route.channel_id, message)
                                    .await
                                {
                                    ctrl.record_sent(result.message_id);
                                    self.has_sent.store(true, Ordering::SeqCst);
                                    self.typing_cancel.cancel();
                                }
                            }
                            StreamAction::Edit(text) => {
                                let text = sanitize_llm_output(&text).into_owned();
                                let overflow_threshold = self.overflow_threshold();
                                if overflow_threshold > 0
                                    && text.chars().count() > overflow_threshold
                                {
                                    // Overflow: finalize current message, start new one
                                    let char_boundary = text
                                        .char_indices()
                                        .nth(overflow_threshold)
                                        .map_or(text.len(), |(i, _)| i);
                                    let (head, tail) = text.split_at(char_boundary);

                                    // Edit current message with head (clean, no cursor)
                                    if let Some(msg_id) = ctrl.message_id() {
                                        let msg_id = msg_id.clone();
                                        let _ = self
                                            .channel_registry
                                            .edit(
                                                &self.route.channel_id,
                                                &self.route.conversation_id,
                                                &msg_id,
                                                head,
                                            )
                                            .await;
                                    }

                                    // Reset controller and push overflow text back
                                    ctrl.reset();
                                    ctrl.push_chunk(tail);

                                    // Send new message with overflow + cursor
                                    let mut overflow_text = tail.to_string();
                                    overflow_text.push_str(
                                        crate::gateway::reply_emitter::emitter::STREAMING_CURSOR,
                                    );
                                    let message = OutboundMessage {
                                        conversation_id: self.route.conversation_id.clone(),
                                        text: overflow_text,
                                        attachments: vec![],
                                        reply_to: None,
                                        inline_keyboard: None,
                                        metadata: Default::default(),
                                    };
                                    if let Ok(result) = self
                                        .channel_registry
                                        .send(&self.route.channel_id, message)
                                        .await
                                    {
                                        ctrl.record_sent(result.message_id);
                                    }
                                } else {
                                    // Normal edit with cursor
                                    let mut text_with_cursor = text;
                                    text_with_cursor.push_str(
                                        crate::gateway::reply_emitter::emitter::STREAMING_CURSOR,
                                    );
                                    if let Some(msg_id) = ctrl.message_id() {
                                        let msg_id = msg_id.clone();
                                        match self
                                            .channel_registry
                                            .edit(
                                                &self.route.channel_id,
                                                &self.route.conversation_id,
                                                &msg_id,
                                                &text_with_cursor,
                                            )
                                            .await
                                        {
                                            Ok(()) => ctrl.record_edit(),
                                            // Flood control: feed the channel's
                                            // retry hint into the controller so it
                                            // widens its debounce (and falls back to
                                            // a final-only flush after repeated
                                            // strikes) instead of hammering the
                                            // throttled endpoint on the next chunk.
                                            Err(
                                                crate::gateway::channel::ChannelError::RateLimited {
                                                    retry_after_secs,
                                                },
                                            ) => ctrl.record_edit_throttled(Some(
                                                std::time::Duration::from_secs(retry_after_secs),
                                            )),
                                            Err(_) => {}
                                        }
                                    }
                                }
                            }
                            StreamAction::Wait => {}
                            _ => {}
                        }
                    }

                    // Native streaming: forward chunks in real-time
                    if !self.native_disabled.load(Ordering::SeqCst) {
                        if let Some(ref handler) = self.native_handler {
                            let accumulated = {
                                let buffer = self.buffer.lock().await;
                                sanitize_llm_output(&buffer).into_owned()
                            };

                            let mut state = self.native_stream_state.lock().await;
                            if state.is_none() && accumulated.chars().count() >= 20 {
                                // First chunk with enough content: start streaming
                                let status = pick_status_text();
                                match handler
                                    .stream_start(&self.route.conversation_id, status)
                                    .await
                                {
                                    Ok(stream_id) => {
                                        *state = Some(NativeStreamState {
                                            stream_id,
                                            sequence: 0,
                                            last_update: std::time::Instant::now(),
                                        });
                                    }
                                    Err(e) => {
                                        warn!("Native stream_start failed, falling back: {}", e);
                                        self.native_disabled.store(true, Ordering::SeqCst);
                                    }
                                }
                            } else if let Some(ref mut s) = *state {
                                // Throttle updates at 1500ms
                                if s.last_update.elapsed() >= std::time::Duration::from_millis(1500)
                                {
                                    s.sequence += 1;
                                    if let Err(e) = handler
                                        .stream_update(
                                            &self.route.conversation_id,
                                            &s.stream_id,
                                            &accumulated,
                                            s.sequence,
                                        )
                                        .await
                                    {
                                        warn!("Native stream_update failed: {}", e);
                                        // Don't disable — try to finalize later
                                    }
                                    s.last_update = std::time::Instant::now();
                                }
                            }
                        }
                    }

                    // Instant mode: flush on final chunk (skip if native streaming active)
                    if !self.config.stream_enabled && is_final && self.native_handler.is_none() {
                        let mut buffer = self.buffer.lock().await;
                        if !buffer.is_empty() {
                            // A producer that closes the answer here rather than
                            // at `RunComplete` — the slash fast path is the one
                            // that does; the real agent-loop drain always emits
                            // `is_final: false`. Same answer arriving through a
                            // second door, so it latches the same flag rather
                            // than getting a rule of its own — and closes it,
                            // for the same reason `RunComplete` does: an opener
                            // whose closer is "some later caller will do it" is
                            // an invariant about call order, not about this
                            // block.
                            self.begin_answering();
                            let text = std::mem::take(&mut *buffer);
                            drop(buffer);
                            let reasoning = self.take_reasoning_buffer().await;
                            if self.should_voice().await {
                                let _ = self.send_as_voice(&text).await;
                            } else {
                                self.send_to_channel_with_reasoning(&text, reasoning.as_deref())
                                    .await;
                            }
                            self.end_answering();
                        }
                    }
                    // Typewriter mode: do nothing here, wait for RunComplete
                }
            }

            StreamEvent::RunComplete { summary, .. } => {
                // RunComplete is single-sourced from the orchestrator drain
                // (helpers::run_dispatch_and_drain_classified); keep this
                // guard as defence against any future duplicate producer.
                if self.run_complete_handled.swap(true, Ordering::SeqCst) {
                    tracing::debug!(run_id = %self.run_id, "Ignoring duplicate RunComplete");
                    return Ok(());
                }

                // `RunComplete` is THE terminal frame for badging: it is the
                // only event that carries a run's answer, so the latch is open
                // for exactly the call below and closed on its far side. Opened
                // after the duplicate guard so a second `RunComplete` cannot
                // re-open it for a delivery that already happened.
                //
                // The delivery is a function rather than an inline block for
                // one reason: its body has an early return (the native-stream
                // branch delivers and stops), and a latch closed at two exits
                // is a latch that will one day be closed at one.
                self.begin_answering();
                let delivery = self.deliver_final_answer(summary).await;
                self.end_answering();
                delivery?;
            }

            StreamEvent::RunError { error, .. } => {
                // Stop the persistent typing indicator
                self.typing_cancel.cancel();
                if self.bound_stream_selected() {
                    if self.run_complete_handled.swap(true, Ordering::SeqCst) {
                        return Ok(());
                    }
                    let partial = std::mem::take(&mut *self.buffer.lock().await);
                    let reasoning = self.take_reasoning_buffer().await;
                    let delivery = self.settle_bound_reply(&partial, reasoning.as_deref()).await;
                    warn!(run_id = %self.run_id, %error, "Run failed");
                    if !matches!(
                        delivery,
                        Err(EventEmitError::Delivery(
                            crate::gateway::channel::ChannelError::DeliveryIndeterminate
                        ))
                    ) {
                        self.send_error(&error).await;
                    }
                    return delivery;
                }

                // Flush any partial response
                let text = {
                    let mut buffer = self.buffer.lock().await;
                    std::mem::take(&mut *buffer)
                };
                let reasoning = self.take_reasoning_buffer().await;
                if !text.is_empty() {
                    if self.should_voice().await {
                        let _ = self.send_as_voice(&text).await;
                    } else {
                        self.send_to_channel_with_reasoning(&text, reasoning.as_deref())
                            .await;
                    }
                }

                warn!("Run {} failed: {}", self.run_id, error);
                self.send_error(&error).await;

                // React with 👎 on error
                self.react_on_inbound("👎").await;
            }

            StreamEvent::AskUser { question, .. } => {
                // Drain any pending media before sending the question
                let media_attachments = self.drain_and_send_media().await;
                self.send_media_standalone(media_attachments).await;

                if self.bound_stream_selected() {
                    if self.should_voice().await {
                        let _ = self.send_as_voice(&question).await;
                    } else {
                        self.send_to_channel(&question).await;
                    }
                    return Ok(());
                }

                // Flush buffer first
                let text = {
                    let mut buffer = self.buffer.lock().await;
                    std::mem::take(&mut *buffer)
                };
                let reasoning = self.take_reasoning_buffer().await;
                if !text.is_empty() {
                    if self.should_voice().await {
                        let _ = self.send_as_voice(&text).await;
                    } else {
                        self.send_to_channel_with_reasoning(&text, reasoning.as_deref())
                            .await;
                    }
                }

                if self.should_voice().await {
                    let _ = self.send_as_voice(&question).await;
                } else {
                    self.send_to_channel(&question).await;
                }
            }

            // Accumulate explicit reasoning chunks for separate delivery
            StreamEvent::Reasoning { content, .. } => {
                if !content.is_empty() {
                    let mut buf = self.reasoning_buffer.lock().await;
                    if !buf.is_empty() && !buf.ends_with('\n') {
                        buf.push('\n');
                    }
                    buf.push_str(&content);
                }
            }

            // Store fallback info for non-Panel notification
            StreamEvent::ModelResolved { model_info, .. } => {
                // Cache the resolved model name for the runtime-footer renderer.
                // Done unconditionally — the footer is opt-in, so the cost of a
                // mutex write per run is negligible vs threading a state check.
                *self.model_label.lock().await = Some(model_info.model.clone());
                if model_info.is_fallback {
                    *self.fallback_info.lock().await = Some(model_info);
                }
            }

            StreamEvent::ToolStart { tool_name, .. } => {
                self.react_on_inbound("🔧").await;
                debug!(target: "multimodal", probe = "P7_reaction", run_id = %self.run_id, tool = %tool_name, "Tool started — reaction set");
            }

            StreamEvent::ToolEnd { .. } => {
                // Tool finished — back to thinking state
                self.react_on_inbound("👀").await;
            }

            // Other events are not routed to channels. RunRetrying is a
            // transient Panel status line; channels already signal liveness
            // via typing indicators and would render it as message spam.
            // RunQueued is the same kind of transient status — a channel has
            // no lane concept to report on. Deliberately unwired here: it is
            // the same shape as approval waits only reaching the grant
            // surface, never the waiting one, and belongs with that fix
            // rather than a half-measure in this file.
            StreamEvent::RunAccepted { .. }
            | StreamEvent::RunQueued { .. }
            // A folded follow-up: the run it joined delivers the reply.
            | StreamEvent::RunJoined { .. }
            | StreamEvent::ToolUpdate { .. }
            | StreamEvent::AgentTrace { .. }
            | StreamEvent::UncertaintySignal { .. }
            | StreamEvent::ContextGauge { .. }
            | StreamEvent::RunRetrying { .. } => {
                debug!("Ignoring event for channel routing: {:?}", event);
            }
        }

        Ok(())
    }

    fn next_seq(&self) -> u64 {
        self.seq_counter.fetch_add(1, Ordering::SeqCst)
    }
}

/// Append a one-line notice when the run hit a cap. Returns `None` for a
/// clean exit so the user sees just the model's reply on the happy path.
///
/// # The fifth surface
///
/// [`aleph_protocol::terminate`] is the one table five surfaces render a
/// `terminate_reason` from, and this was the row it named as **out of scope**:
/// a private map of seven English labels, no `terminate_detail`, and a raw
/// token for everything else. Joining the table closes three gaps at once.
///
/// * Coverage. Fourteen of the table's fifteen tokens are halts (all but
///   `completed`, which every badge surface suppresses). The private map
///   answered seven of those fourteen; the other seven fell through
///   `other => other`, and six of the seven are snake_case identifiers a
///   channel user was handed as prose — `reactive_compact_exhausted` at a
///   person. (`failed` is the seventh and read acceptably by accident.)
/// * The umbrella. `budget_exhausted_partial_result` names *that* a budget ran
///   out, never which one. [`effective_token`](aleph_protocol::terminate::effective_token)
///   is the precedence rule the TUI and the Panel already apply.
/// * The language. This one was recorded as a product decision rather than a
///   refactor, on the grounds that it would move the bytes every `zh`
///   deployment's channels emit — which is true, and the direction it moves
///   them is *toward* the paragraph they are stuck to. When a run halts with no
///   text of its own, `helpers::run_dispatch_and_drain_classified` returns
///   `i18n::render_loop_halt`'s output as the reply body, resolved from
///   `[general] language`; this tag is appended beneath it. A `zh` install has
///   therefore been shipping a Chinese paragraph with an English label glued to
///   the bottom, and the split was never anybody's decision — it was two halves
///   of one message that had never been read together.
///
/// The locale is [`ReplyEmitterConfig::locale`](crate::gateway::reply_emitter::ReplyEmitterConfig),
/// resolved from the same `[general] language` read that stamps the run's
/// `metadata["locale"]`, so the two halves derive from one key.
///
/// An unrecognised token still reaches the reader verbatim — that fall-through
/// is the table's, and is the one behaviour here that must not change: a core
/// newer than this binary must say something true, and the raw token is truer
/// than a neutral placeholder.
fn cap_notice_for(
    summary: &crate::gateway::event_emitter::RunSummary,
    locale: crate::gateway::i18n::Locale,
) -> Option<String> {
    let token = aleph_protocol::terminate::effective_token(
        summary.terminate_reason.as_deref(),
        summary.terminate_detail.as_deref(),
    )?;
    let label = aleph_protocol::terminate::label(token, locale.into());
    Some(format!("\n\n\u{26a0}\u{fe0f} {label}"))
}

#[cfg(test)]
mod cap_notice_tests {
    use super::cap_notice_for;
    use crate::gateway::event_emitter::RunSummary;
    use crate::gateway::i18n::Locale;

    fn summary_with(reason: Option<&str>) -> RunSummary {
        RunSummary {
            terminate_reason: reason.map(str::to_string),
            ..Default::default()
        }
    }

    fn notice(reason: Option<&str>, locale: Locale) -> Option<String> {
        cap_notice_for(&summary_with(reason), locale)
    }

    #[test]
    fn completed_returns_none() {
        for locale in [Locale::En, Locale::Zh] {
            assert!(notice(Some("completed"), locale).is_none());
        }
    }

    #[test]
    fn missing_reason_returns_none() {
        assert!(notice(None, Locale::En).is_none());
    }

    /// A run that died rather than capped still owes the channel a word.
    ///
    /// `"failed"` used to ride an `other => other` fall-through; it now has a
    /// row in the shared table, and in English the bytes are unchanged. The
    /// assertion stays because what it pins is not the map entry but that a
    /// crash produces a notice at all — a table that started swallowing tokens
    /// it did not recognise would restore "a crash reads as a clean finish".
    #[test]
    fn a_failed_run_gets_a_notice() {
        assert_eq!(
            notice(Some("failed"), Locale::En).as_deref(),
            Some("\n\n\u{26a0}\u{fe0f} failed")
        );
        assert_eq!(
            notice(Some("failed"), Locale::Zh).as_deref(),
            Some("\n\n\u{26a0}\u{fe0f} \u{8fd0}\u{884c}\u{5931}\u{8d25}")
        );
    }

    #[test]
    fn hit_max_iterations_renders_label() {
        let s = notice(Some("hit_max_iterations"), Locale::En).expect("notice");
        assert!(s.contains("hit max iterations"), "got {s:?}");
        assert!(s.starts_with("\n\n"));
    }

    /// The reason this row joined the table: one message, one language.
    ///
    /// `render_loop_halt` writes the paragraph above this tag from
    /// `[general] language`. Before the join, a `zh` deployment shipped that
    /// paragraph in Chinese and this label in English, every time.
    #[test]
    fn a_zh_deployment_gets_a_zh_label() {
        let s = notice(Some("hit_max_iterations"), Locale::Zh).expect("notice");
        assert!(
            s.contains("\u{5df2}\u{8fbe}\u{8fed}\u{4ee3}\u{4e0a}\u{9650}"),
            "the tag must be in the same language as the halt paragraph it is \
             appended to, got {s:?}"
        );
    }

    /// Every token the enum can produce now has words, not just the seven the
    /// private map happened to list.
    ///
    /// `reactive_compact_exhausted` is the sharpest of the seven that did not:
    /// it is what a run says when the context overflowed and compaction could
    /// not recover it, and a channel user was handed that identifier raw.
    #[test]
    fn a_token_the_private_map_never_had_now_reads_as_prose() {
        let s = notice(Some("reactive_compact_exhausted"), Locale::En).expect("notice");
        assert!(s.contains("context overflow"), "got {s:?}");
        assert!(
            !s.contains("reactive_compact_exhausted"),
            "the raw token must not reach the reader once the table has words \
             for it, got {s:?}"
        );
    }

    /// The umbrella token must not hide which cap was actually hit.
    ///
    /// Same precedence rule the TUI and the Panel apply
    /// (`terminate::effective_token`): `terminate_detail` names the real cap,
    /// `terminate_reason` only says a budget ran out.
    #[test]
    fn the_detail_beats_the_umbrella_reason() {
        let summary = RunSummary {
            terminate_reason: Some("budget_exhausted_partial_result".to_string()),
            terminate_detail: Some("max_output_tokens_exhausted".to_string()),
            ..Default::default()
        };
        let s = cap_notice_for(&summary, Locale::En).expect("notice");
        assert!(s.contains("max output tokens"), "got {s:?}");
        assert!(
            !s.contains("partial result"),
            "the umbrella must give way to the cap it is hiding, got {s:?}"
        );
    }

    /// Every row of the shared table reaches a channel as that row's words.
    ///
    /// Walks [`labelled_tokens`](aleph_protocol::terminate::labelled_tokens)
    /// rather than restating them, so a sixteenth row is covered by the commit
    /// that adds it — the same shape as the panel's guard on the other copy of
    /// these strings.
    ///
    /// What it proves and what it does not: it is not independent verification
    /// of the words (they come from the table both here and in the assertion).
    /// It fails when a **second** table grows back in this file — a `match`
    /// arm added for one token would have to reproduce the table's bytes in
    /// both languages to stay green, which is the same work as calling the
    /// table — and when a token stops being covered at all, which is the state
    /// this row was in for seven of the fourteen halts: the private map listed
    /// the other seven and let these through as raw identifiers.
    #[test]
    fn every_labelled_token_reaches_the_channel_as_the_tables_words() {
        use aleph_protocol::terminate::{label, labelled_tokens, UiLocale, CLEAN_TOKEN};

        let mut checked = 0_usize;
        for token in labelled_tokens() {
            if token == CLEAN_TOKEN {
                // Suppressed on every badge surface; `effective_token` returns
                // `None` for it and the assertion above pins that.
                continue;
            }
            for (locale, ui) in [(Locale::En, UiLocale::En), (Locale::Zh, UiLocale::Zh)] {
                let rendered = notice(Some(token), locale)
                    .unwrap_or_else(|| panic!("{token} produced no notice in {locale:?}"));
                assert!(
                    rendered.contains(label(token, ui)),
                    "{token} in {locale:?} rendered {rendered:?}, which is not this \
                     table's words for it"
                );
            }
            checked += 1;
        }

        assert!(
            checked >= 14,
            "walked only {checked} tokens — the table shrank or this walk stopped \
             reaching it, and every assertion above is vacuous"
        );
    }

    #[test]
    fn unknown_reason_falls_through_to_raw_string() {
        // A future TerminateReason variant lands here without code change —
        // user sees the canonical name instead of "completed" or nothing.
        for locale in [Locale::En, Locale::Zh] {
            let s = notice(Some("new_future_cap"), locale).expect("notice");
            assert!(s.contains("new_future_cap"));
        }
    }
}
