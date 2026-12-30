//! Session seeding logic for harness bridge.

use crate::gateway::handoff::AdmittedTurn;
use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker;
use crate::orchestrator::errors::FlowError;
use crate::orchestrator::flow_spec::{FlowHistoryTurn, FlowInput};
use crate::session::events::{
    now_ms, HandoffInput, MessageContent, RunHandoff, SeedExecution, SessionEvent, TurnTrigger,
};
use crate::session::service::{SessionId, SessionService};

#[derive(Clone)]
struct SeedOrigin {
    execution: Option<Box<SeedExecution>>,
    turn_id: uuid::Uuid,
    local_only: bool,
    telecom_provenance: PersistedTelecomMarker,
    source_run_id: Option<String>,
    handoff: Option<RunHandoff>,
}

#[derive(Debug)]
pub(super) struct SeededTurn {
    pub(super) framed_turn_id: Option<uuid::Uuid>,
    pub(super) handoff: Option<RunHandoff>,
}

/// Seed the session log with the events required for the given [`FlowInput`].
///
/// * `Prompt` — one `UserMessage` event.
/// * `Messages` — one `UserMessage` event per entry.
/// * `History` — each turn replayed in order as the role-appropriate event,
///   then the `prompt` as a trailing `UserMessage`.
/// * `Multimodal` — a `TurnStarted` followed by one `UserMessage` event per
///   entry (each may carry non-text `blocks` — images — that
///   `harness::agent::prompt` replays into the provider message).
///
/// Run origin (R1 of the telecom addendum). Immediately BEFORE the final real
/// `UserMessage` of the seed — the one an unanswered-tail resume would
/// retrigger for — a [`SessionEvent::SeedProvenance`] is written carrying
/// `origin` and that message's exact `turn_id`. `origin` is the SAME
/// captured marker value the run's `RunStarted` will carry (`Ordinary` for every non-telecom run, `Public` for a telecom one),
/// so a crash between the seed and `RunStarted` leaves a server-authored,
/// typed, versioned record of the run's origin instead of nothing.
/// Both resume variants seed nothing and so write no carrier.
///
/// Every emitted event shares a fresh `turn_id` except the trailing
/// `UserMessage` of `History` and the `Multimodal` entries, which also emit a
/// `TurnStarted` event so the harness loop identifies the new user turn
/// correctly. Return the ID only for a framed turn with one unambiguous
/// question. The caller independently verifies human ingress.
pub(super) async fn seed_session(
    service: &dyn SessionService,
    session_id: &SessionId,
    input: FlowInput,
    origin: PersistedTelecomMarker,
    source: Option<(&SeedExecution, &crate::thinker::TurnEnvelope)>,
) -> Result<SeededTurn, FlowError> {
    let source_run_id = source.map(|(execution, _)| execution.run_id.as_str());
    let admitted = source_run_id.and_then(|run| AdmittedTurn::capture(run, session_id));
    let mut handoff = admitted.as_ref().map(AdmittedTurn::run_handoff);
    if let (FlowInput::Resume | FlowInput::ResumeWithAttachments(_), Some(run), Some(turn)) =
        (&input, source_run_id, admitted.as_ref())
    {
        let events = service
            .get_events(session_id, None, None)
            .await
            .map_err(|error| FlowError::Internal(format!("handoff seed read: {error}")))?;
        let legacy = turn.binding.revision == 0
            && turn.seed_turn_id.is_none()
            && !events.iter().any(|row| {
                matches!(
                    &row.event,
                    SessionEvent::SeedProvenance {
                        handoff: Some(_),
                        ..
                    }
                )
            });
        if !legacy {
            let first = crate::gateway::handoff::live_boundary(turn, run, &events, &events)
                .map_err(|error| FlowError::Internal(format!("chat handoff: {error}")))?;
            let Some(SessionEvent::SeedProvenance {
                handoff: Some(original),
                ..
            }) = crate::session::reduction::unanswered_seed_marker(&events, first)
            else {
                return Err(FlowError::Internal("missing chat handoff seed".into()));
            };
            handoff = Some(original.clone());
        }
    }
    let turn_id = uuid::Uuid::new_v4();
    let has_seed = match &input {
        FlowInput::Resume | FlowInput::ResumeWithAttachments(_) => false,
        FlowInput::Messages(messages) | FlowInput::Multimodal(messages) => !messages.is_empty(),
        _ => true,
    };
    let keep_receipt = match &input {
        FlowInput::Multimodal(messages) => matches!(messages.as_slice(),
            [message] if handoff.is_some() || !message.blocks.is_empty()),
        _ => handoff.is_some(),
    };
    if let Some(proof) = handoff.as_mut().filter(|_| has_seed) {
        proof.seed_turn_id = Some(turn_id);
        if source.is_some_and(|(_, envelope)| envelope.human_turn)
            && (matches!(&input, FlowInput::History { .. })
                || matches!(&input, FlowInput::Multimodal(messages) if messages.len() == 1))
        {
            proof.input = HandoffInput::Human;
        }
    }
    let origin = SeedOrigin {
        execution: source.map(|(execution, _)| Box::new(execution.clone())),
        turn_id,
        local_only: source.is_some_and(|(_, envelope)| envelope.local_only),
        telecom_provenance: origin,
        source_run_id: source_run_id.filter(|_| keep_receipt).map(str::to_owned),
        handoff: handoff.clone(),
    };
    let framed_turn_id = match input {
        FlowInput::Prompt(text) => seed_prompt(service, session_id, text, origin)
            .await
            .map(|_| None),
        FlowInput::Messages(msgs) => seed_messages(service, session_id, msgs, origin)
            .await
            .map(|_| None),
        FlowInput::History { turns, prompt } => {
            seed_history(service, session_id, turns, prompt, origin)
                .await
                .map(Some)
        }
        FlowInput::Multimodal(msgs) => {
            let single_message = msgs.len() == 1;
            let turn_id = seed_multimodal(service, session_id, msgs, origin).await?;
            Ok(single_message.then_some(turn_id))
        }
        FlowInput::PendingAttachments { .. } => Err(FlowError::Internal(
            "attachments must be resolved before session seeding".into(),
        )),
        FlowInput::Resume | FlowInput::ResumeWithAttachments(_) => Ok(None),
    }?;
    Ok(SeededTurn {
        framed_turn_id,
        handoff,
    })
}

/// Write the [`SessionEvent::SeedProvenance`] carrier for the seed message
/// `turn_id` that is about to be written. Always called immediately before
/// that message: a crash between the two leaves a carrier with no message,
/// which reduces as `Clean` (nothing to resume) — never the reverse.
async fn emit_seed_provenance(
    service: &dyn SessionService,
    session_id: &SessionId,
    origin: SeedOrigin,
) -> Result<(), FlowError> {
    service
        .emit_event(
            session_id,
            SessionEvent::SeedProvenance {
                execution: origin.execution,
                turn_id: origin.turn_id,
                local_only: origin.local_only,
                handoff: origin.handoff,
                source_run_id: origin.source_run_id,
                loop_wakeup: crate::looping::wakeups::current_origin()
                    .filter(|origin| origin.key.session_id == session_id.to_key_string()),
                telecom_provenance: origin.telecom_provenance,
                at: now_ms(),
            },
        )
        .await
        .map(|_| ())
        .map_err(|e| FlowError::Internal(format!("session seed: {e}")))
}

async fn seed_prompt(
    service: &dyn SessionService,
    session_id: &SessionId,
    text: String,
    origin: SeedOrigin,
) -> Result<(), FlowError> {
    let turn_id = origin.turn_id;
    emit_seed_provenance(service, session_id, origin).await?;
    emit_user_message(
        service,
        session_id,
        turn_id,
        MessageContent {
            text,
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
    )
    .await
}

async fn seed_messages(
    service: &dyn SessionService,
    session_id: &SessionId,
    msgs: Vec<MessageContent>,
    origin: SeedOrigin,
) -> Result<(), FlowError> {
    // Only the LAST message can be the unanswered one (the reducer takes the
    // last real `UserMessage`), so the carrier binds to it alone.
    let last = msgs.len().saturating_sub(1);
    for (i, content) in msgs.into_iter().enumerate() {
        if i == last {
            let turn_id = origin.turn_id;
            emit_seed_provenance(service, session_id, origin.clone()).await?;
            emit_user_message(service, session_id, turn_id, content).await?;
        } else {
            emit_message(service, session_id, content, true).await?;
        }
    }
    Ok(())
}

async fn seed_history(
    service: &dyn SessionService,
    session_id: &SessionId,
    turns: Vec<FlowHistoryTurn>,
    prompt: String,
    origin: SeedOrigin,
) -> Result<uuid::Uuid, FlowError> {
    // Decode the first live row before writing anything. A fold can retire
    // seq 1, so a missing row still requires checking the durable head before
    // importing history. Range upper bounds are exclusive and seq starts at 1.
    const FIRST_EVENT_EXCLUSIVE_END: crate::session::events::EventSeq = 2;
    let log_read_error =
        |error| FlowError::Internal(format!("session seed: log read failed: {error}"));
    let first = service
        .get_events(session_id, None, Some(FIRST_EVENT_EXCLUSIVE_END))
        .await
        .map_err(log_read_error)?;
    let existing = !first.is_empty()
        || service
            .attach(session_id.clone())
            .await
            .map_err(log_read_error)?
            .head_seq
            != 0;
    if !existing {
        for turn in turns {
            match turn {
                FlowHistoryTurn::User(content) => {
                    emit_message(service, session_id, content, true).await?;
                }
                FlowHistoryTurn::Assistant(content) => {
                    emit_message(service, session_id, content, false).await?;
                }
            }
        }
    }
    // Announce a new user turn so the harness scans from the right
    // tail boundary (see `tail_start_index` in agent.rs). The pair has one
    // constructor (`SessionEvent::user_turn`, shared with the L0 fast path);
    // the seed's write shape — two `emit_event`s — is unchanged.
    let turn_id = origin.turn_id;
    emit_seed_provenance(service, session_id, origin).await?;
    for event in SessionEvent::user_turn(
        turn_id,
        MessageContent {
            text: prompt,
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
        crate::scope::ambient_room_author(),
        now_ms(),
    ) {
        service
            .emit_event(session_id, event)
            .await
            .map_err(|e| FlowError::Internal(format!("session seed: {e}")))?;
    }
    Ok(turn_id)
}

async fn seed_multimodal(
    service: &dyn SessionService,
    session_id: &SessionId,
    msgs: Vec<MessageContent>,
    origin: SeedOrigin,
) -> Result<uuid::Uuid, FlowError> {
    // Same turn framing as `History`'s trailing prompt: a multimodal
    // turn continues an existing conversation, so it must open its own
    // turn — otherwise `current_turn_id` inherits the PREVIOUS turn's
    // id and this turn's assistant reply is filed under it.
    let turn_id = origin.turn_id;
    // Every entry shares `turn_id`, so one carrier (before the `TurnStarted`
    // that precedes them all) binds the whole turn. Nothing to vouch for when
    // there is no message.
    if !msgs.is_empty() {
        emit_seed_provenance(service, session_id, origin).await?;
    }
    service
        .emit_event(
            session_id,
            SessionEvent::TurnStarted {
                turn_id,
                trigger: TurnTrigger::UserMessage,
                at: now_ms(),
            },
        )
        .await
        .map_err(|e| FlowError::Internal(format!("session seed: {e}")))?;
    for content in msgs {
        service
            .emit_event(
                session_id,
                SessionEvent::UserMessage {
                    turn_id,
                    content,
                    at: now_ms(),
                    synthetic: false,
                    author_user_id: crate::scope::ambient_room_author(),
                },
            )
            .await
            .map_err(|e| FlowError::Internal(format!("session seed: {e}")))?;
    }
    Ok(turn_id)
}

/// The real seed `UserMessage` with a caller-chosen `turn_id` (so a
/// [`SessionEvent::SeedProvenance`] can name it before it exists). Byte-for-byte
/// the event `emit_message(.., true)` writes. The `author_user_id` stamp is
/// right for `History`'s replayed prior turns too: that transcript was
/// supplied by *this* caller, so in a room it belongs to them and nobody else.
async fn emit_user_message(
    service: &dyn SessionService,
    session_id: &SessionId,
    turn_id: uuid::Uuid,
    content: MessageContent,
) -> Result<(), FlowError> {
    service
        .emit_event(
            session_id,
            SessionEvent::UserMessage {
                turn_id,
                content,
                at: now_ms(),
                synthetic: false,
                author_user_id: crate::scope::ambient_room_author(),
            },
        )
        .await
        .map(|_| ())
        .map_err(|e| FlowError::Internal(format!("session seed: {e}")))
}

pub(super) async fn emit_message(
    service: &dyn SessionService,
    session_id: &SessionId,
    content: MessageContent,
    is_user: bool,
) -> Result<(), FlowError> {
    if is_user {
        // Also stamps `History`'s replayed prior turns, which is right for the
        // same reason the stamp exists (see `emit_user_message`): that
        // transcript was supplied by *this* caller.
        return emit_user_message(service, session_id, uuid::Uuid::new_v4(), content).await;
    }
    let event = SessionEvent::AssistantMessage {
        turn_id: uuid::Uuid::new_v4(),
        content,
        // Replayed history, not an observed call — no tokens to attribute.
        usage: None,
        at: now_ms(),
        model: None,
        model_provider: None,
        model_generation: None,
    };
    service
        .emit_event(session_id, event)
        .await
        .map(|_| ())
        .map_err(|e| FlowError::Internal(format!("session seed: {e}")))
}

#[cfg(test)]
pub(crate) async fn seed_selection_for_test(
    path: &std::path::Path,
    id: &SessionId,
    run_id: &str,
    text: &str,
    marker: serde_json::Value,
    with_media: bool,
) -> crate::session::store::RecoveryEvents {
    use crate::media::processor::{MediaProcessor, PendingMedia};
    use crate::session::{
        store::{migrate_add_session_events, SqliteEventStore},
        InProcessActorSessionService,
    };
    use std::sync::Arc;
    let conn = rusqlite::Connection::open(path).unwrap();
    migrate_add_session_events(&conn).unwrap();
    let service = InProcessActorSessionService::new(Arc::new(SqliteEventStore::new(conn)));
    let pending = with_media.then(|| {
        Arc::new(PendingMedia::new(
            Arc::new(MediaProcessor::new(None, None)),
            vec![crate::gateway::channel::Attachment {
                id: "note".into(),
                mime_type: "text/plain".into(),
                filename: Some("note.txt".into()),
                size: None,
                url: None,
                path: None,
                data: Some(b"note".to_vec()),
                is_voice_note: false,
                is_video_note: false,
            }],
        ))
    });
    let input = FlowInput::marked_turn(text, &[], Some(marker.clone()), pending.as_ref()).unwrap();
    let input = match input {
        FlowInput::PendingAttachments { message, media } => {
            let blocks = media.persistent_blocks(None, true, run_id).await;
            assert!(!blocks.is_empty());
            FlowInput::resolved_media(message, blocks)
        }
        other => other,
    };
    let execution = SeedExecution {
        run_id: run_id.into(),
        workspace: crate::session::events::WorkspaceEvidence::NoWorkspace,
        envelope: crate::session::events::RunEnvelopeSnapshot {
            model_provider: Some("relay".into()),
            model: Some("active".into()),
            ..Default::default()
        },
    };
    let envelope = crate::thinker::TurnEnvelope::default();
    let seeded = seed_session(
        &service,
        id,
        input,
        PersistedTelecomMarker::Ordinary,
        Some((&execution, &envelope)),
    )
    .await
    .unwrap();
    let turn = seeded.framed_turn_id.unwrap();
    service.detach(id).await.unwrap();
    drop(service);
    let store = SqliteEventStore::new(rusqlite::Connection::open(path).unwrap());
    use crate::session::SessionEventStore;
    let snapshot = store.load_recovery_events(id).await.unwrap();
    let mut users = snapshot.events.iter().filter_map(|row| match &row.event {
        SessionEvent::UserMessage {
            turn_id,
            content,
            synthetic: false,
            ..
        } => Some((row.seq, *turn_id, content)),
        _ => None,
    });
    let (seq, user_turn, content) = users.next().unwrap();
    assert!(users.next().is_none());
    assert_eq!(user_turn, turn);
    assert_eq!(content.text, text);
    assert_eq!(content.blocks.iter().filter(|b| **b == marker).count(), 1);
    assert_eq!(content.blocks.len() > 1, with_media);
    assert!(!serde_json::to_string(content).unwrap().contains("chosen"));
    assert!(
        matches!(crate::session::reduction::unanswered_seed_marker(&snapshot.events, seq),
        Some(SessionEvent::SeedProvenance { source_run_id: Some(source), turn_id, .. }) if source == run_id && *turn_id == turn)
    );
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::session_key::SessionKey;
    use crate::session::events::{EventSeq, SessionEventRecord};
    use crate::session::service::{SessionError, SessionHandle};
    use async_trait::async_trait;
    use std::sync::Mutex;
    use tokio::sync::broadcast;

    /// A service whose log READ fails. Writes are recorded (so the test can
    /// see what the seed would have written) but the read is the only thing
    /// the seed's guard depends on.
    struct UnreadableLog {
        emitted: Mutex<Vec<SessionEvent>>,
    }

    #[async_trait]
    impl SessionService for UnreadableLog {
        async fn attach(&self, _id: SessionId) -> Result<SessionHandle, SessionError> {
            Err(SessionError::Storage("log unreadable".into()))
        }

        async fn get_events(
            &self,
            _id: &SessionId,
            _from: Option<EventSeq>,
            _to: Option<EventSeq>,
        ) -> Result<Vec<SessionEventRecord>, SessionError> {
            Err(SessionError::Storage("log unreadable".into()))
        }

        async fn emit_event(
            &self,
            _id: &SessionId,
            event: SessionEvent,
        ) -> Result<EventSeq, SessionError> {
            let mut emitted = self.emitted.lock().unwrap();
            emitted.push(event);
            Ok(u64::try_from(emitted.len()).unwrap_or(u64::MAX))
        }

        async fn subscribe(
            &self,
            _id: &SessionId,
        ) -> Result<broadcast::Receiver<SessionEventRecord>, SessionError> {
            Err(SessionError::Storage("log unreadable".into()))
        }

        async fn wake(&self, _id: &SessionId) -> Result<SessionHandle, SessionError> {
            Err(SessionError::Storage("log unreadable".into()))
        }

        async fn detach(&self, _id: &SessionId) -> Result<(), SessionError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn local_only_prompt_persists_seed_restriction_without_a_handoff() {
        let service = UnreadableLog {
            emitted: Mutex::new(Vec::new()),
        };
        let sid = SessionKey::ephemeral("local-only-seed");
        let envelope = crate::thinker::TurnEnvelope {
            local_only: true,
            ..Default::default()
        };
        seed_session(
            &service,
            &sid,
            FlowInput::Prompt("hello".into()),
            PersistedTelecomMarker::Ordinary,
            Some((
                &SeedExecution {
                    run_id: "run".into(),
                    workspace: crate::session::events::WorkspaceEvidence::NoWorkspace,
                    envelope: crate::session::events::RunEnvelopeSnapshot {
                        local_only: true,
                        model_provider: Some("prepared".into()),
                        model: Some("first".into()),
                        ..Default::default()
                    },
                },
                &envelope,
            )),
        )
        .await
        .unwrap();
        let emitted = service.emitted.lock().unwrap();
        assert!(matches!(
            emitted.as_slice(),
            [SessionEvent::SeedProvenance { local_only: true, turn_id, execution: Some(binding), .. },
             SessionEvent::UserMessage { turn_id: user_turn, .. }] if turn_id == user_turn && binding.envelope.model.as_deref()==Some("first")
        ));
    }

    /// A failed log read must NOT be read as "the log is empty". The old
    /// guard logged a warning and answered "empty", which re-seeded the whole
    /// prior history into a log that may already have held it — the exact
    /// duplication the guard exists to prevent. The seed now refuses.
    #[tokio::test]
    async fn a_failed_log_read_refuses_to_seed_history() {
        let service = UnreadableLog {
            emitted: Mutex::new(Vec::new()),
        };
        let sid = SessionKey::ephemeral("seed-read-fail");

        let result = seed_session(
            &service,
            &sid,
            FlowInput::History {
                turns: vec![FlowHistoryTurn::User(MessageContent {
                    text: "prior turn".into(),
                    blocks: Vec::new(),
                    thinking: None,
                    thinking_signature: None,
                })],
                prompt: "new turn".into(),
            },
            PersistedTelecomMarker::Ordinary,
            None,
        )
        .await;

        assert!(
            result.is_err(),
            "an unreadable log must fail the seed, not be treated as an empty one"
        );

        let emitted = service.emitted.lock().unwrap();
        let replayed_prior = emitted.iter().any(|e| {
            matches!(e, SessionEvent::UserMessage { content, .. } if content.text == "prior turn")
        });
        assert!(
            !replayed_prior,
            "the prior history must not be replayed into a log of unknown contents"
        );
    }
}
