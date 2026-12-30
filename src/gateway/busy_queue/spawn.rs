//! Spawn a run onto its session's wait lane, for surfaces whose feedback
//! channel is the run event stream (Panel / CLI over JSON-RPC).
//!
//! The inbound router keeps its own copy of this shape because a chat channel
//! answers with an `OutboundMessage` through the channel registry, not with a
//! `StreamEvent`. What must **not** be duplicated is the rule for *who owes the
//! user a receipt* — that rule lives with [`DeliveryOutcome`], and this is its
//! one implementation for stream surfaces.

use super::{
    durable, register_run_with_policy, BusyQueueConfig, DeliveryOutcome, Registration, TicketGuard,
};
use crate::gateway::agent_instance::{AgentInstance, AgentRegistry};
use crate::gateway::execution_engine::{ExecutionError, RunRequest};
use crate::gateway::handlers::agent::{AgentRunManager, QueuedChatRun};
use crate::gateway::i18n::Locale;
use crate::gateway::router::SessionKey;
use crate::gateway::server::connection::dispatch::{current_panel_shell_origin, PanelShellOrigin};
use crate::gateway::{EventEmitter, ExecutionEngine, StreamEvent};
use crate::sync_primitives::Arc;

/// The live owners mounted by the Panel chat route. These are not a grant.
/// A caller still needs the authenticated connection and exact queued run.
#[doc(hidden)]
#[derive(Clone)]
pub struct PanelShellOwners {
    pub config: Arc<tokio::sync::RwLock<crate::Config>>,
    pub agents: Arc<AgentRegistry>,
    pub agent_manager: Arc<crate::AgentManager>,
    pub sessions: Arc<dyn crate::gateway::session_store::SessionStore>,
    pub sandbox: Arc<dyn crate::sandbox::Sandbox>,
}

struct PairedShellRun {
    origin: PanelShellOrigin,
    owners: PanelShellOwners,
    run_id: String,
    session: SessionKey,
}

impl PairedShellRun {
    fn capture(request: &RunRequest, owners: PanelShellOwners) -> Option<Self> {
        Some(Self {
            origin: current_panel_shell_origin()?,
            owners,
            run_id: request.run_id.clone(),
            session: request.session_key.clone(),
        })
    }
}

tokio::task_local! {
    static PAIRED_SHELL_RUN: Option<PairedShellRun>;
}

pub(crate) fn paired_shell_owners_for_run(
    request: &RunRequest,
) -> Option<(PanelShellOrigin, PanelShellOwners)> {
    PAIRED_SHELL_RUN
        .try_with(|binding| {
            let binding = binding.as_ref()?;
            // Inline nested execution shares task-locals, but not the live
            // provenance of this queued run and its full session key.
            (binding.run_id == request.run_id && binding.session == request.session_key)
                .then(|| (binding.origin.clone(), binding.owners.clone()))
        })
        .ok()
        .flatten()
}

#[cfg(all(test, any(unix, windows)))]
pub(crate) async fn with_paired_shell_worker_fixture<F: std::future::Future>(
    request: &RunRequest,
    owners: PanelShellOwners,
    future: F,
) -> F::Output {
    PAIRED_SHELL_RUN
        .scope(PairedShellRun::capture(request, owners), future)
        .await
}

/// Spawn a Panel / CLI run onto the shared per-session busy wait lane.
///
/// Both RPC entry points (`agent.run` and `chat.send`) route through here so the
/// local surfaces get the same follow-up lane the inbound router gives external
/// channels. Before this, a Panel message that could not be delivered mid-run —
/// an attachment-bearing steer (which `try_inject_steering` deliberately defers,
/// because a steering event has no media seam) or a steering burst at
/// `max_pending_steering` — surfaced as an `AgentBusy` error bubble and the
/// message was simply lost. Now it waits its turn like every other queued
/// message.
///
/// The ticket is taken **synchronously, before the spawn**: registering inside
/// the task would make lane order follow task scheduling instead of arrival
/// order.
///
/// Error reporting is split by whether the attempt actually ran: the engine
/// already emits `RunError` for anything that fails *inside* `execute`, so
/// re-emitting here would show the Panel two error bubbles for one failure. Only
/// the queue-stage outcomes are this function's to report — see the `Purged`
/// arm for the one surface-specific addition.
pub fn spawn_queued_run<P, R, E>(
    engine: Arc<ExecutionEngine<P, R>>,
    request: RunRequest,
    agent: Arc<AgentInstance>,
    emitter: Arc<E>,
    cfg: BusyQueueConfig,
    locale: Locale,
    label: &'static str,
) -> Result<(), &'static str>
where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
    E: EventEmitter + Send + Sync + 'static,
{
    spawn_panel_queued_run(engine, request, agent, emitter, cfg, locale, label, None)
}

/// Carry the authenticated Panel request origin into this ordinary live worker only.
#[allow(clippy::too_many_arguments)]
pub fn spawn_panel_queued_run<P, R, E>(
    engine: Arc<ExecutionEngine<P, R>>,
    request: RunRequest,
    agent: Arc<AgentInstance>,
    emitter: Arc<E>,
    cfg: BusyQueueConfig,
    locale: Locale,
    label: &'static str,
    owners: Option<PanelShellOwners>,
) -> Result<(), &'static str>
where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
    E: EventEmitter + Send + Sync + 'static,
{
    let ticket = register_panel_queue_ticket(
        &request,
        cfg.max_per_session,
        locale,
        crate::gateway::handlers::agent::AcceptedMessage::has_feedback(),
    )?;
    let paired_run = owners.and_then(|owners| PairedShellRun::capture(&request, owners));
    spawn_registered_run(
        engine,
        request,
        agent,
        emitter,
        cfg,
        locale,
        label,
        Some(ticket),
        None,
        paired_run,
    );
    Ok(())
}

/// Submit an exact-cancellable Chat receipt through the same live wait lane.
/// Retain the input for review. The cancellation grant lives only in this process.
#[allow(clippy::too_many_arguments)]
pub async fn spawn_queued_chat_run<P, R, E>(
    engine: Arc<ExecutionEngine<P, R>>,
    request: RunRequest,
    agent: Arc<AgentInstance>,
    emitter: Arc<E>,
    cfg: BusyQueueConfig,
    locale: Locale,
    label: &'static str,
    manager: &AgentRunManager,
    owners: Option<PanelShellOwners>,
) -> Result<(), &'static str>
where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
    E: EventEmitter + Send + Sync + 'static,
{
    // Keep arrival order: take the ticket before waiting on the manager's run map.
    let ticket = register_queue_ticket(&request, cfg.max_per_session, Registration::Journaled)
        .ok_or("Queue admission refused")?;
    if !durable::QueuedRunPayload::from_request(&request, locale)
        .is_some_and(durable::record_for_review)
    {
        return Err("Could not persist queued Chat input");
    }
    let managed = manager.bind_queued_chat_run(&request).await;
    let paired_run = owners.and_then(|owners| PairedShellRun::capture(&request, owners));
    spawn_registered_run(
        engine,
        request,
        agent,
        emitter,
        cfg,
        locale,
        label,
        Some(ticket),
        managed,
        paired_run,
    );
    Ok(())
}

/// Submit an authenticated Panel draft to the live lane and acknowledge only
/// after queue admission succeeds. Like exact Chat receipts, these drafts
/// retain their input for review without restoring the live authority.
#[allow(clippy::too_many_arguments)]
pub async fn spawn_panel_draft<P, R, E>(
    engine: Arc<ExecutionEngine<P, R>>,
    mut request: RunRequest,
    agent: Arc<AgentInstance>,
    emitter: Arc<E>,
    cfg: BusyQueueConfig,
    locale: Locale,
    mode: crate::gateway::handlers::chat::ChatQueueMode,
    interrupt_run_id: Option<&str>,
    manager: Option<&AgentRunManager>,
    owners: Option<PanelShellOwners>,
) -> Result<(), &'static str>
where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
    E: EventEmitter + Send + Sync + 'static,
{
    use crate::gateway::execution_engine::{BusyInputMode, BUSY_INPUT_MODE_KEY};

    let issuer = crate::gateway::caller_identity::current_session_control_user()
        .ok_or("Chat queue controls require an authenticated Panel account.")?;
    request.metadata.insert(
        BUSY_INPUT_MODE_KEY.to_string(),
        BusyInputMode::Queue.as_wire().to_string(),
    );
    let binding = match manager {
        Some(manager) => Some(
            manager
                .prepare_queued_chat_binding()
                .await
                .ok_or("Exact cancellation is unavailable for this Chat receipt.")?,
        ),
        None => None,
    };
    let ticket = engine
        .register_panel_draft(
            &mut request,
            issuer,
            cfg.max_per_session,
            mode,
            interrupt_run_id,
        )
        .await?;
    // No await after replacing drafts: the successful registration hands off
    // to the worker even if the RPC transport drops the response.
    let managed = binding.map(|binding| binding.bind(&request));
    let paired_run = owners.and_then(|owners| PairedShellRun::capture(&request, owners));
    spawn_registered_run(
        engine,
        request,
        agent,
        emitter,
        cfg,
        locale,
        "Chat run",
        Some(ticket),
        managed,
        paired_run,
    );
    Ok(())
}

fn register_panel_queue_ticket(
    request: &RunRequest,
    max_per_session: usize,
    locale: Locale,
    has_feedback: bool,
) -> Result<TicketGuard, &'static str> {
    // A recovered queue entry could only replay the text without its live selection.
    let registration = if has_feedback {
        Registration::LiveFeedback
    } else {
        Registration::Journaled
    };
    let ticket = register_queue_ticket(request, max_per_session, registration)
        .ok_or("Queue admission refused")?;
    if registration == Registration::Journaled
        && !durable::QueuedRunPayload::from_request(request, locale)
            .is_some_and(durable::record_enqueued)
    {
        return Err("Could not persist queued input");
    }
    if ticket.is_cancelled() {
        durable::record_settled(&request.run_id, durable::SettleReason::Purged);
    }
    Ok(ticket)
}

fn register_queue_ticket(
    request: &RunRequest,
    max_per_session: usize,
    registration: Registration,
) -> Option<TicketGuard> {
    if request.owns_worktree() {
        return None;
    }
    // A side question waits on the derived execution session, not the addressed session.
    register_run_with_policy(
        &request.session_key,
        &request.metadata,
        max_per_session,
        &request.run_id,
        registration,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_registered_run<P, R, E>(
    engine: Arc<ExecutionEngine<P, R>>,
    request: RunRequest,
    agent: Arc<AgentInstance>,
    emitter: Arc<E>,
    cfg: BusyQueueConfig,
    locale: Locale,
    label: &'static str,
    ticket: Option<TicketGuard>,
    managed: Option<QueuedChatRun>,
    paired_run: Option<PairedShellRun>,
) where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
    E: EventEmitter + Send + Sync + 'static,
{
    let run_id = request.run_id.clone();
    // The queue may be on a derived /btw session; receipts name the addressed session.
    let session_key = request.session_key.to_key_string();
    let agent_id = agent.id().to_string();
    let turn = crate::gateway::handoff::AdmittedTurn::capture(&run_id, &request.session_key);
    if let Some(managed) = &managed {
        if ticket.is_none() {
            let _ = managed.cancellation.begin_terminal_commit();
        }
    }

    // The transport grant belongs only to this live submission, never the journal.
    use crate::gateway::execution_engine::ThinkingOrigin;
    let origin = ThinkingOrigin::capture(&request);
    let loopback = crate::gateway::caller_identity::current_caller_is_loopback();
    let message = crate::gateway::handlers::agent::AcceptedMessage::capture(&request);
    tokio::spawn(async move {
        let delivery = async {
            match ticket.as_ref() {
                None => DeliveryOutcome::Rejected,
                Some(ticket) => {
                    // The lane's own surface for "still waiting" — the shared
                    // constructor carries the addressed-vs-derived session rule
                    // and the failure policy; see `run_queued_reporter`.
                    let report_emitter: Arc<dyn EventEmitter + Send + Sync> = emitter.clone();
                    let mut report = super::run_queued_reporter(
                        report_emitter,
                        run_id.clone(),
                        session_key.clone(),
                    );
                    let cancellation = managed.as_ref().map(|run| &run.cancellation);
                    let token = cancellation.map(|c| c.token());
                    let mut attempt = || async {
                        let mut next = request.clone();
                        let pending = async {
                            crate::gateway::handlers::agent::AcceptedMessage::check_queued_feedback(&next).await?;
                            super::check_pending_directory(
                                &mut next,
                                &agent,
                                super::PendingDirectory::Live { loopback },
                            )
                            .await
                        };
                        if let Err(error) = pending.await {
                            let result = match cancellation {
                                Some(c) => c.finish(Err(error)),
                                None => Err(error),
                            };
                            if let Err(error) = &result {
                                engine
                                    .emit_pre_admission_run_error(
                                        emitter.as_ref(),
                                        &run_id,
                                        &next.session_key,
                                        &next,
                                        error,
                                    )
                                    .await;
                            }
                            return result;
                        }
                        engine
                            .execute_with_chat_cancellation(
                                next,
                                agent.clone(),
                                emitter.clone(),
                                cancellation,
                            )
                            .await
                    };
                    super::deliver::deliver_with_cancellation(
                        ticket,
                        cfg,
                        &mut attempt,
                        &mut report,
                        token.as_ref(),
                    )
                    .await
                }
            }
        };
        let outcome = crate::gateway::handoff::AdmittedTurn::scope(
            turn,
            run_id.clone(),
            message.scope(ThinkingOrigin::scope(
                origin,
                PAIRED_SHELL_RUN.scope(paired_run, delivery),
            )),
        )
        .await;

        // Executed attempts settle at their own outcome boundary. Only a
        // never-ran receipt belongs to the queue, before the durable settle.
        let outcome = if managed.as_ref().is_some_and(|run| {
            !matches!(outcome, DeliveryOutcome::Executed(_))
                && run.cancellation.begin_terminal_commit().is_err()
        }) {
            DeliveryOutcome::Purged
        } else {
            outcome
        };

        // Which failure (if any) this surface still owes a terminal frame for.
        // `DeliveryOutcome::user_error` covers the two never-ran outcomes; the
        // extra `Purged` arm is surface-specific: a channel hears about a purge
        // once, in the `/stop` reply, but the Panel has an in-flight bubble
        // keyed to this `run_id` and nothing else will ever close it — without a
        // terminal frame the user is left with a spinner they just stopped.
        let mut pending_error = match &outcome {
            DeliveryOutcome::Executed(Ok(())) => {
                tracing::info!(run_id = %run_id, "{label} completed successfully");
                durable::record_settled(&run_id, durable::SettleReason::AttemptConcluded);
                None
            }
            DeliveryOutcome::Executed(Err(e)) => {
                // Raw chain goes to server logs only; the engine already put a
                // sanitized receipt on the wire (shared single source with
                // `ExecutionError::user_receipt`).
                tracing::error!(run_id = %run_id, error = %e, "{label} failed");
                durable::record_settled(&run_id, durable::SettleReason::AttemptConcluded);
                None
            }
            DeliveryOutcome::Purged => {
                tracing::info!(run_id = %run_id, session = %session_key,
                    "{label} dropped: an explicit stop abandoned it while it was queued");
                durable::record_settled(&run_id, durable::SettleReason::Purged);
                Some(ExecutionError::Cancelled)
            }
            DeliveryOutcome::Rejected | DeliveryOutcome::TimedOut => {
                if matches!(outcome, DeliveryOutcome::TimedOut) {
                    durable::record_settled(&run_id, durable::SettleReason::TimedOut);
                }
                outcome.user_error(&agent_id)
            }
        };

        drop(ticket);
        if let Some(managed) = managed {
            match outcome {
                DeliveryOutcome::Executed(result) => managed.settle(&result).await,
                _ => {
                    let result = pending_error.take().map_or(Ok(()), Err);
                    managed.settle(&result).await;
                    pending_error = result.err();
                }
            }
        }

        let Some(e) = pending_error else {
            return;
        };
        tracing::warn!(run_id = %run_id, session = %session_key, error = %e,
            "{label} never reached the agent");
        let (error_code, error_message) = e.user_receipt(locale);
        let seq = emitter.next_seq();
        if let Err(emit_err) = emitter
            .emit(StreamEvent::RunError {
                run_id: run_id.clone(),
                seq,
                error: error_message,
                receipt: e.receipt_kind().display(),
                error_code: Some(error_code.to_string()),
                // This is the one `RunError` producer whose run never reached
                // the engine, so no `RunAccepted` ever seeded the delivery
                // filter's run→session index and `ByRunId` resolution fails
                // closed. Naming the session makes the frame seed itself
                // (`EventVisibilityIndex::note_frame`). Without it every
                // receipt below this line is built, emitted, and then dropped
                // by the gateway before any client sees it — which is what was
                // happening to all three never-ran outcomes.
                session_key: Some(session_key.clone()),
            })
            .await
        {
            tracing::warn!("Failed to emit run error event: {}", emit_err);
        }
    });
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use crate::gateway::busy_queue::{
        cancel_queued_run, mark_admitted_with, register_run_in_lane, try_mark_admitted,
        waiting_since,
    };
    use crate::routing::session_key::SessionKey;

    fn request(id: &str) -> RunRequest {
        RunRequest {
            run_id: id.into(),
            input: "Check A1".into(),
            session_key: SessionKey::main(id),
            metadata: Default::default(),
            attachments: Vec::new(),
            pending_media: Default::default(),
            timeout_secs: None,
            workspace_override: None,
            max_iterations_override: None,
            model_override: None,
            telecom_public: None,
            telecom_authority: None,
        }
    }

    #[test]
    fn selection_admission_withdraws_only_one_ticket_without_a_receipt() {
        let first = request("feedback-first");
        let lane = first.session_key.to_key_string();
        let ticket = register_panel_queue_ticket(&first, 2, Locale::En, true).unwrap();
        let next = register_run_in_lane(&lane, 2, "feedback-next").unwrap();
        assert!(ticket.is_front());
        assert!(!next.is_front());
        assert!(register_run_in_lane(&lane, 2, "feedback-overflow").is_none());
        assert!(register_run_in_lane("other", 2, &first.run_id).is_none());
        assert_eq!(try_mark_admitted(&lane, &first.run_id).unwrap(), None);
        assert!(waiting_since(&lane, &first.run_id).is_none());
        mark_admitted_with(&lane, &first.run_id, |_, _| panic!("duplicate settlement")).unwrap();
        assert!(next.is_front());
        assert!(!cancel_queued_run(&first.run_id));
        assert!(matches!(
            try_mark_admitted(&lane, "feedback-next"),
            Err(ExecutionError::Failed(_))
        ));
        assert!(next.is_front());
    }

    #[test]
    fn ordinary_queue_ticket_requires_a_receipt() {
        let input = request("ordinary-no-receipt");
        let lane = input.session_key.to_key_string();
        let ticket = register_queue_ticket(&input, 1, Registration::Journaled).unwrap();
        assert!(matches!(
            try_mark_admitted(&lane, &input.run_id),
            Err(ExecutionError::Failed(_))
        ));
        assert!(ticket.is_front());
        assert!(waiting_since(&lane, &input.run_id).is_some());
    }

    #[test]
    fn selection_respects_run_conflicts_and_stop() {
        let input = request("feedback-stop");
        let lane = input.session_key.to_key_string();
        let existing = register_run_in_lane("other-stop", 1, &input.run_id).unwrap();
        assert!(register_panel_queue_ticket(&input, 1, Locale::En, true).is_err());
        drop(existing);
        let ticket = register_panel_queue_ticket(&input, 1, Locale::En, true).unwrap();
        assert!(cancel_queued_run(&input.run_id));
        assert!(ticket.is_cancelled());
        assert!(matches!(
            try_mark_admitted(&lane, &input.run_id),
            Err(ExecutionError::Cancelled)
        ));
        drop(ticket);
        assert!(waiting_since(&lane, &input.run_id).is_none());
    }
}
