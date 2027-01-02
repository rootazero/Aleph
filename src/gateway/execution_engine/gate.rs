//! Admission gate for [`ExecutionEngine::execute`]: reserve the *session's*
//! run slot (per-session mutual exclusion — Task 6 replaces the old
//! per-agent `AgentState` gate), apply the per-channel busy-input policy
//! (Interrupt / Queue / Steer) when the slot is already held on THIS
//! session, and — once the slot is held — acquire a run-lifetime
//! concurrency permit and register the run in `active_runs`.
//!
//! Verbatim extraction from `execute()` (Task 2, behavior-preserving split)
//! so Task 6's gate rewrite has a small, isolated landing zone.
//!
//! # Task 6: per-session claim + run-lifetime permit
//!
//! The admission predicate is now [`super::session_run_registry::SessionRunRegistry::try_claim`]
//! instead of `agent.try_start_run` — two sessions of the SAME agent now run
//! in parallel; only a second run on the SAME session is rejected. Once
//! admitted, a [`super::concurrency::ConcurrencyLimiter`] permit bounds total
//! concurrency (global + per-agent caps). Both the session claim and the
//! permit are held for the run's whole lifetime by the [`RunSlot`] RAII
//! guard `execute()` binds at the top of its body — dropping it (including
//! on early return or panic) releases both.

use super::concurrency::RunPermit;
use super::{ActiveRun, ExecutionEngine, ExecutionError, RunRequest, RunState};
use crate::gateway::agent_instance::AgentInstance;
use crate::routing::session_key::SessionKey;
use crate::sync_primitives::Arc;
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Outcome of [`ExecutionEngine::admit_run`] — tells `execute()` whether to
/// proceed with the run or return immediately.
pub(super) enum GateOutcome {
    /// Session slot claimed, a concurrency permit acquired, and the run
    /// registered in `active_runs` — proceed with the run. Carries the RAII
    /// [`RunSlot`] that `execute()` must hold for the run's lifetime;
    /// dropping it releases the session claim + permit (including on early
    /// return or panic).
    Admitted(RunSlot),
    /// Already handled inline by steering a live sibling on this session.
    /// Ordinary Chat follows that sibling via `RunJoined`; an exact receipt
    /// closes independently. Neither starts a new run.
    HandledInline {
        /// The live run the message was folded into.
        joined_run_id: String,
    },
}

/// RAII guard for an admitted run: holds the session's run-mutex claim and
/// the run-lifetime `ConcurrencyLimiter` permit for as long as it's alive.
///
/// `execute()` binds this in its own body scope (NOT inside the `admit_run`
/// match arm) so it lives across the run's execution — including every early
/// return between admission and completion, and a panic unwind. Where and in
/// what order it is released is owned by `execute()` itself: the comment
/// above its terminal `match result` names both release sites, and
/// `execute_holds_the_run_slot_through_the_meta_stamp_and_releases_it_on_both_arms`
/// pins them. It is not restated here, so there is one copy of it.
pub(super) struct RunSlot {
    registry: Arc<super::session_run_registry::SessionRunRegistry>,
    session_key: SessionKey,
    run_id: String,
    /// The run-lifetime concurrency permit. `Option` only so the `RunSlot` can
    /// be constructed the instant the session claim is taken — guarding the
    /// claim across the `ConcurrencyLimiter::acquire().await` below — and have
    /// the permit slotted in once acquired. It is always `Some` by the time
    /// `admit_run` returns [`GateOutcome::Admitted`]. Dropping the slot drops
    /// the permit (freeing the global + per-agent semaphore slots) and releases
    /// the session claim.
    _permit: Option<RunPermit>,
    owned_registration: Option<(
        Arc<tokio::sync::RwLock<std::collections::HashMap<String, ActiveRun>>>,
        std::time::Instant,
    )>,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        self.registry.release(&self.session_key, &self.run_id);
        if let (Some((runs, admitted_at)), Ok(runtime)) = (
            self.owned_registration.take(),
            tokio::runtime::Handle::try_current(),
        ) {
            let run_id = self.run_id.clone();
            runtime.spawn(async move {
                let mut runs = runs.write().await;
                if runs.get(&run_id).is_some_and(|run| {
                    run.admitted_at == admitted_at && matches!(run.state, RunState::Running)
                }) {
                    runs.remove(&run_id);
                }
            });
        }
    }
}

fn exact_force_target<'a>(
    claimed_id: Option<&str>,
    interrupt_run_id: Option<&str>,
    active_runs: &'a std::collections::HashMap<String, ActiveRun>,
    request: &RunRequest,
    issuer: &str,
) -> Result<Option<&'a ActiveRun>, &'static str> {
    let Some(expected) = interrupt_run_id else {
        return if claimed_id.is_none() {
            Ok(None)
        } else {
            Err("An active run requires its exact interrupt_run_id. Refresh before using force insert.")
        };
    };
    let changed = "The observed run is no longer available to interrupt. Your drafts were kept.";
    if claimed_id != Some(expected) {
        return Err(changed);
    }
    let target = active_runs
        .get(expected)
        .filter(|target| {
            target.request.session_key == request.session_key
                && matches!(target.state, RunState::Running)
                && target.cancel_tx.is_some()
        })
        .ok_or(changed)?;
    if crate::gateway::busy_queue::workspace_evidence(&target.request)
        != crate::gateway::busy_queue::workspace_evidence(request)
    {
        return Err("Directory changed. Your drafts were kept.");
    }
    let incoming_mode = super::BusyInputMode::Interrupt.for_shared_room(
        super::run_loop::request_is_in_a_room(request),
        &request.metadata,
        &target.request.metadata,
    );
    if incoming_mode != super::BusyInputMode::Interrupt
        || target
            .request
            .metadata
            .get(super::AUTHOR_USER_KEY)
            .map(String::as_str)
            != Some(issuer)
    {
        return Err("Only the author of the active run can interrupt it with force insert.");
    }
    Ok(Some(target))
}

impl<P, R> ExecutionEngine<P, R>
where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
{
    pub(crate) async fn register_panel_draft(
        &self,
        request: &mut RunRequest,
        issuer: String,
        max_per_session: usize,
        mode: crate::gateway::handlers::chat::ChatQueueMode,
        interrupt_run_id: Option<&str>,
    ) -> Result<crate::gateway::busy_queue::TicketGuard, &'static str> {
        use crate::gateway::{busy_queue, handlers::chat::ChatQueueMode};

        if request
            .metadata
            .contains_key(crate::gateway::btw::BTW_METADATA_KEY)
            || request.owns_worktree()
        {
            return Err("This turn uses a separate execution lane. Use normal Send.");
        }
        super::run_loop::deny_if_over_spend(request)
            .map_err(|_| "Your spending limit prevents this draft from being sent.")?;

        let key = request.session_key.to_key_string();
        if mode == ChatQueueMode::Queue {
            let claimed = self.session_run_registry.run_id_for(&key);
            return crate::session::continuity::export::with_run(
                &request.session_key.clone(),
                None,
                claimed.as_deref(),
                async { busy_queue::register_panel_draft(request, issuer, max_per_session, false) },
            )
            .await;
        }

        // Serialize removal of waiting tickets with their claim of the slot.
        // Hold the active map's read guard through cancellation to keep its
        // authorization snapshot and the exact handles tied to the same run.
        let _admission = self.session_run_registry.lock_after_clear(&key).await;
        let active_runs = self.active_runs.read().await;
        let claimed_id = self.session_run_registry.run_id_for(&key);
        let target = exact_force_target(
            claimed_id.as_deref(),
            interrupt_run_id,
            &active_runs,
            request,
            &issuer,
        )?;
        let ticket = crate::session::continuity::export::with_run(
            &request.session_key.clone(),
            None,
            claimed_id.as_deref(),
            async { busy_queue::register_panel_draft(request, issuer, max_per_session, true) },
        )
        .await?;
        if let Some(target) = target {
            target.signal_cancel();
        }
        Ok(ticket)
    }

    pub(crate) async fn withdraw_panel_draft(
        &self,
        session: &SessionKey,
        issuer: &str,
        run_id: &str,
        action: crate::gateway::busy_queue::recovery::WithdrawAction,
        key: &str,
    ) -> Result<serde_json::Value, &'static str> {
        let canonical = session.to_key_string();
        let _admission = self.session_run_registry.lock_after_clear(&canonical).await;
        // The claim becomes visible before the runner joins active_runs.
        if self
            .session_run_registry
            .owns_admitted_draft(&canonical, run_id, issuer)
        {
            return Err("This draft has already started and cannot be withdrawn");
        }
        crate::gateway::busy_queue::recovery::withdraw(&canonical, issuer, run_id, action, key)
    }

    /// Admission gate for a run. Verbatim extraction of the original
    /// `execute()` body (`execute.rs:123-247`) — see Task 2 (behavior-
    /// preserving split). Task 6 replaces the per-agent gate predicate with
    /// `SessionRunRegistry::try_claim` and adds the run-lifetime concurrency
    /// permit; the busy-input branches (Interrupt / Queue / Steer) are
    /// unchanged. `cancel_tx` is consumed: stored into the registered
    /// [`ActiveRun`] on [`GateOutcome::Admitted`], otherwise simply dropped
    /// (identical to the original inline control flow).
    pub(super) async fn admit_run(
        &self,
        request: &RunRequest,
        btw_main_session: Option<&SessionKey>,
        agent: &Arc<AgentInstance>,
        cancel_tx: mpsc::Sender<()>,
        cancel_rx: &mut mpsc::Receiver<()>,
        cancel_token: tokio_util::sync::CancellationToken,
        chat_cancellation: Option<&crate::gateway::execution_adapter::ChatRunCancellation>,
    ) -> Result<GateOutcome, ExecutionError> {
        if let Some(cancellation) = chat_cancellation {
            cancellation.check()?;
        }
        let run_id = request.run_id.as_str();
        let loop_origin = crate::looping::wakeups::current_origin();
        if loop_origin.as_ref().is_some_and(|origin| {
            origin.run_id != run_id || origin.key.session_id != request.session_key.to_key_string()
        }) {
            return Err(ExecutionError::Cancelled);
        }
        // Reserve the SESSION's run slot first (per-session mutual exclusion —
        // INV-SEQ / audit 4.2: exactly one run may be `Running` per session at
        // a time, or two runs could interleave writes into the same
        // `session_events` transcript). Sessions of the same agent no longer
        // contend with each other — they run in parallel, bounded only by
        // `ConcurrencyLimiter` below. Registering the run in `active_runs`
        // before reserving the slot (the previous order) inserted a transient
        // `Running` row that inflated the concurrent-run count and could
        // spuriously reject a sibling run. `simple.rs` already uses this
        // ordering (its own per-agent `try_start_run` gate, untouched).
        let claimed = self
            .session_run_registry
            .admit_run(
                &request.session_key,
                btw_main_session,
                run_id,
                chat_cancellation,
                Some(agent),
                cancel_token.clone(),
            )
            .await?;
        if !claimed {
            if loop_origin.is_some() {
                return Err(ExecutionError::AgentBusy(
                    request.session_key.to_key_string(),
                ));
            }
            // A run is already active on THIS session. The per-channel
            // busy-input policy (stamped into metadata by the inbound router;
            // absent → Steer) decides what happens to this message. The run
            // was never registered, so there is nothing to undo on either
            // path.
            // ONE read of `active_runs` for the whole decision. Every arm below
            // needs something from the same sibling — its author (the P2 room
            // rule), its id and admission instant (`Interrupt`), its model and
            // workspace (`Steer`) — and resolving each of those separately let
            // the mode be chosen against one snapshot and applied against
            // another. `find_busy_sibling` drops the read guard before
            // returning: the `Interrupt` arm's `cancel_session` takes the same
            // lock, and holding it across a queued writer would deadlock.
            let sibling =
                super::steering::find_busy_sibling(&self.active_runs, run_id, &request.session_key)
                    .await;

            // P2 (spec §10): in a shared project room, `Steer` / `Interrupt`
            // are authority over YOUR OWN turn, not a room-mate's. The guard is
            // a no-op outside a room and for two turns by the same author, so
            // nothing pre-P2 changes shape. `session_key` is passed because
            // "is this a room" has two answers on this path — the producer's
            // stamp, which is `personal:<speaker>` for a channel turn, and the
            // gateway's own claim — and admission runs before `request_scope`
            // can reconcile them.
            // A restricted completion must pass fresh admission. Steering or interrupting
            // a sibling here would skip the source guard at registration.
            if crate::event::global_bus::delivery_requires_source() {
                return Err(ExecutionError::AgentBusy(agent.id().to_string()));
            }
            let declared = super::BusyInputMode::from_metadata(&request.metadata);
            let busy_mode = match sibling.as_ref() {
                // The room question has one answer in the process
                // (`run_loop::request_is_in_a_room`), which consults the
                // gateway's own claim rather than the producer's raw stamp —
                // reading the raw stamp here made the rule a no-op on every
                // producer that needs `request_scope`'s correction.
                Some(s) => declared.for_shared_room(
                    super::run_loop::request_is_in_a_room(request),
                    &request.metadata,
                    &s.metadata,
                ),
                None => declared,
            };
            match busy_mode {
                super::BusyInputMode::Interrupt => {
                    // Cancel the running sibling on THIS session — AND any
                    // in-flight delegated children it owns — then let the inbound
                    // router's FIFO busy queue restart this message as a fresh run
                    // once the slot frees. The new run reads the interrupted
                    // task's full context from the session log plus this
                    // instruction. Reuses `cancel_session` + the `AgentBusy`
                    // delivery path; no new dispatch machinery (R10).
                    //
                    // A content-less request (resume-style continuation, or a
                    // synthetic run that lost the `try_start_run` race and only
                    // inherited an `Interrupt` busy-input key) must never cancel a
                    // healthy sibling: there is nothing new to contribute, so
                    // tearing down in-flight work is pure loss. Symmetric with the
                    // `Steer` empty-content guard, and the same intrinsic
                    // protection Hermes gives `internal` events. Likewise, when no
                    // same-session sibling is running (e.g. a cross-session busy),
                    // there is nothing to cancel — the message just waits its turn.
                    //
                    // A live sub-agent fan-out is no longer a special case. It
                    // used to force this Interrupt to *demote* to the follow-up
                    // queue, because a delegated fan-out was un-cancellable and
                    // cancelling the parent would detach its member runs (a token
                    // leak). Item 1 made delegated members cooperatively
                    // cancellable — `cancel_session` walks the tracker and fires
                    // each child's per-run token — so an Interrupt now cancels the
                    // whole session uniformly, exactly like `/stop`, rather than
                    // second-guessing the channel's declared `Interrupt` policy
                    // (R10: the gateway does not re-score in-flight work). Operators
                    // who want in-flight work preserved use the first-class `Queue`
                    // / `Steer` modes. (`/stop` and Panel `chat.abort` are explicit
                    // user-stops that already route straight through
                    // `cancel_session`, NOT this branch.)
                    //
                    // The third guard is temporal, and it is what keeps a
                    // *burst* of interrupt-mode messages from eating itself.
                    // Once the lane stopped holding an admitted run's ticket,
                    // every queued message reached the engine while its own
                    // predecessor was running and cancelled it — an N-message
                    // burst left one survivor and N-1 destroyed turns. A
                    // message may only supersede a run that was already
                    // admitted when the message began waiting; see
                    // `steering::interrupt_targets_an_unseen_run`.
                    let session = request.session_key.to_key_string();
                    let cancel_target = sibling.as_ref().filter(|s| {
                        super::steering::has_steering_content(request)
                            && !super::steering::interrupt_targets_an_unseen_run(
                                s.admitted_at,
                                crate::gateway::busy_queue::waiting_since(&session, run_id),
                            )
                    });
                    if let Some(target) = cancel_target {
                        #[cfg(test)]
                        tokio::task::yield_now().await;
                        let admission = self
                            .session_run_registry
                            .lock_turn(&request.session_key, btw_main_session, run_id, Some(agent))
                            .await?;
                        if self.session_run_registry.run_id_for(&session).as_deref()
                            != Some(target.run_id.as_str())
                        {
                            return Err(ExecutionError::AgentBusy(agent.id().to_string()));
                        }
                        let inline = chat_cancellation
                            .map(|cancellation| cancellation.begin_inline_attempt())
                            .transpose()?;
                        // Cancel the leader's own run AND its delegated children
                        // (no detached-member leak). A bare `self.cancel(target)`
                        // would kill only the parent and re-open that leak. No
                        // interruption marker is persisted here: the harness
                        // bridge emits `RunFinished{Cancelled}` when each cancelled
                        // loop tears down, and the prompt builder replays it as a
                        // `<system-reminder>` interruption note (covers /stop,
                        // Panel chat.abort and this Interrupt mode alike) — single
                        // source, nothing stored twice.
                        let cancelled = self.cancel_session(&request.session_key).await;
                        drop(admission);
                        if let Err(e) = cancelled {
                            warn!(
                                session = %session,
                                error = %e,
                                "busy-input interrupt: cancel_session failed"
                            );
                        }
                        // Interrupt never consumes this receipt: it remains queued.
                        if let Some(inline) = inline {
                            inline.refuse();
                        }
                        if let Some(cancellation) = chat_cancellation {
                            cancellation.check()?;
                        }
                        info!(
                            session = %session,
                            superseded = %target.run_id,
                            "busy-input interrupt: cancelled running sibling and any delegated children; message will restart as a fresh run via the busy queue",
                        );
                    }
                    return Err(ExecutionError::AgentBusy(agent.id().to_string()));
                }
                super::BusyInputMode::Queue => {
                    // Follow-up lane (openclaw `followup` / hermes `queue` /
                    // Pi `followUp` / OpenSquilla `followup` parity): leave the
                    // running task untouched — no mid-loop injection, no
                    // cancellation — and let the inbound router's FIFO busy
                    // queue deliver this message as a fresh run once the
                    // current one finishes.
                    return Err(ExecutionError::AgentBusy(agent.id().to_string()));
                }
                super::BusyInputMode::Steer => {
                    // Mid-loop steering: if the busy run is on THIS session,
                    // inject the message into the live event log so the running
                    // loop picks it up at its next turn boundary (codex parity).
                    // No sibling on THIS session means a cross-session busy
                    // agent — there is no live loop to fold into, so the
                    // message waits its turn in the lane.
                    let joined_run_id = match sibling.as_ref() {
                        Some(s) => super::steering::try_inject_steering(
                            &self.config,
                            &self.session_run_registry,
                            s,
                            self.orchestrator.as_ref(),
                            request,
                            run_id,
                            chat_cancellation,
                        )
                        .await?
                        .then(|| s.run_id.clone()),
                        None => None,
                    };
                    if let Some(joined_run_id) = joined_run_id {
                        // An inline fold IS the turn: `execute()` returns
                        // `Ok(())` on `HandledInline`, so `run_loop::inner` —
                        // the only other place these resolvers run — is never
                        // reached. Each of them persists a request-carried pick
                        // onto the session as a side effect (stamp-on-carry), so
                        // skipping them drops a `{mode|thinking|memory}` choice
                        // that rode this message while the request still reports
                        // success, and the NEXT ordinary turn resolves from the
                        // session's stale stamp. Nothing errors; the knob simply
                        // appears not to stick. The values are unused here — a
                        // fold builds no prompt and no tool surface.
                        //
                        // The tier is not merely stamped: a differing tier
                        // already deferred the whole request in
                        // `try_inject_steering`, because folding it would run
                        // this text under the sibling's permissions.
                        //
                        // Same contract, same reasoning, and the same census
                        // (`slash_command.rs::every_stamp_on_carry_resolver_runs_on_the_fast_path`)
                        // as the slash-command fast path — the other surface that
                        // completes a turn without reaching the loop.
                        let _ = self.resolve_turn_permissions(request, agent.as_ref()).await;
                        let _ = self.resolve_turn_mode(request).await;
                        let _ = self.resolve_turn_think_level(request).await;
                        let _ = self.resolve_turn_memory_mode(request).await;
                        return Ok(GateOutcome::HandledInline { joined_run_id });
                    }
                    return Err(ExecutionError::AgentBusy(agent.id().to_string()));
                }
            }
        }

        // Session slot claimed. Build the RAII `RunSlot` NOW — before acquiring
        // the concurrency permit — so the claim is released on EVERY exit path,
        // including a mid-`await` future drop. Previously the claim was a bare
        // `try_claim` insert until the `RunSlot` was constructed *after*
        // `concurrency.acquire().await`; a future dropped in that window (e.g.
        // runtime shutdown) leaked the claim and left the session permanently
        // busy — every later message on it hit the busy-input path forever.
        // The permit is slotted in once acquired.
        let mut slot = RunSlot {
            registry: Arc::clone(&self.session_run_registry),
            session_key: request.session_key.clone(),
            run_id: run_id.to_string(),
            _permit: None,
            owned_registration: None,
        };

        // Register the run BEFORE acquiring the concurrency permit, because the
        // acquire below is an unbounded wait and `active_runs` is the only
        // registry any stop path consults.
        //
        // The run has already left the busy lane at this point — `try_claim`
        // calls `busy_queue::mark_admitted`, which withdraws its ticket
        // unconditionally. Registering after the permit therefore left a window,
        // as long as the per-agent cap keeps it waiting, in which the run
        // existed nowhere: `cancel` and `cancel_session` read `active_runs` and
        // miss, `cancel_queued_run` and `purge` find no ticket. Stop answered
        // "no run is active" and then the cancelled turn ran anyway, minutes
        // later, when a permit freed up. Defaults make that easy to hit — one
        // agent serves every session, and `max_runs_per_agent` is 3.
        //
        // Registering early also makes the waiting run a legitimate steer
        // target: a follow-up injected into the session log while it parks is
        // read when it starts, instead of being queued behind it.
        //
        // Team may forcibly abort the owner after its cancellation grace.
        // Track that registration without holding the actual checkout lease.
        let owned_worktree = request.owns_worktree();
        let mut snapshot = request.clone();
        if owned_worktree {
            snapshot.workspace_override = None;
        }
        {
            let mut runs = self.active_runs.write().await;
            if let Some(cancellation) = chat_cancellation {
                cancellation.check()?;
            }
            crate::event::global_bus::with_delivery_guard(|| {
                let admitted_at = std::time::Instant::now();
                if owned_worktree {
                    slot.owned_registration = Some((Arc::clone(&self.active_runs), admitted_at));
                }
                runs.insert(
                    run_id.to_string(),
                    ActiveRun {
                        request: snapshot,
                        has_feedback:
                            crate::gateway::handlers::agent::AcceptedMessage::has_feedback(),
                        owned_worktree,
                        state: RunState::Running,
                        started_at: chrono::Utc::now(),
                        admitted_at,
                        completed_at: None,
                        steps_completed: 0,
                        current_tool: None,
                        cancel_tx: Some(cancel_tx),
                        wake_cancellation: crate::looping::wakeups::WakeCancellation::current(),
                        cancel_token: cancel_token.clone(),
                        seq_counter: crate::sync_primitives::AtomicU64::new(0),
                        chunk_counter: crate::sync_primitives::AtomicU32::new(0),
                    },
                );
            })
            .ok_or(ExecutionError::Cancelled)?;
        }

        // Acquire a run-lifetime concurrency permit — try non-blocking first;
        // if both caps (global + per-agent) are currently full, queue (await)
        // rather than fail the run (audit 1.2). The wait is visible via
        // `ConcurrencySnapshot::waiting`; if this future is dropped while
        // parked here, `slot` drops → the session claim is released (no leak).
        // While parked we also select on the run's cancellation channel so
        // that a `/stop` request is honoured without waiting for an unrelated
        // run to release its permit.
        let agent_id = agent.id().to_string();
        // bind_worktree_run has already verified the session and installed its
        // canonical cwd. Multiple sessions of one task share the same slots.
        // Team and nested runs keep their existing agent-wide admission.
        let checkout = match &request.session_key {
            SessionKey::Subagent { .. } => None,
            key if crate::projects::binding::worktree_session(key).is_some()
                && request
                    .metadata
                    .contains_key(crate::projects::binding::WORKTREE_SESSION) =>
            {
                request.workspace_path()
            }
            _ => None,
        };
        slot._permit = match self.concurrency.try_acquire_for(&agent_id, checkout) {
            Some(permit) => Some(permit),
            None => tokio::select! {
                biased;
                _ = cancel_rx.recv() => None,
                _ = cancel_token.cancelled() => None,
                permit = self.concurrency.acquire_for(&agent_id, checkout) => Some(permit),
            },
        };
        if slot._permit.is_none() || cancel_token.is_cancelled() {
            // Do not leave a registered run behind if neither the execution nor the permit wait will own it.
            let run = self.active_runs.write().await.remove(run_id);
            if let Some(wake) = run.and_then(|run| run.wake_cancellation) {
                wake.permit_wait_cancelled();
            }
            return Err(ExecutionError::Cancelled);
        }

        if let Some(origin) = loop_origin {
            let admitted = match crate::looping::global() {
                Some(registry) => {
                    let sessions = agent.session_store();
                    crate::looping::wakeups::admit_gateway_wakeup(
                        &registry,
                        &origin,
                        &request.session_key,
                        sessions.as_ref(),
                    )
                    .await
                }
                None => Err(ExecutionError::Cancelled),
            };
            if let Err(error) = admitted {
                self.active_runs.write().await.remove(run_id);
                return Err(error);
            }
        }
        if cancel_token.is_cancelled()
            || !crate::event::global_bus::with_delivery_guard(|| {
                self.session_run_registry
                    .mark_running(&request.session_key, run_id)
            })
            .unwrap_or(false)
        {
            self.active_runs.write().await.remove(run_id);
            return Err(ExecutionError::Cancelled);
        }
        Ok(GateOutcome::Admitted(slot))
    }
}

#[cfg(test)]
mod tests {
    use super::super::session_run_registry::SessionRunRegistry;
    use super::*;

    use super::super::tests::{gate_test_request, test_engine};
    use crate::gateway::busy_queue;
    use crate::gateway::caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER};
    use crate::gateway::handlers::chat::ChatQueueMode::{ForceInsert, Queue};

    #[tokio::test]
    async fn handoff_admission_wake_and_switch_share_one_run_claim() {
        use crate::gateway::{
            agent_instance::{AgentInstanceConfig, AgentRegistry},
            event_bus::GatewayEventBus,
            handlers::agent::AgentRunManager,
            handoff::HandoffError,
            router::{AgentRouter, DesktopChat},
        };
        use aleph_protocol::chat_handoff::{SwitchAgent, SwitchBlock};
        let temp = tempfile::tempdir().unwrap();
        let agent = super::super::tests::gate_test_agent(&temp, "main").await;
        let store = agent.session_store();
        let agents = Arc::new(AgentRegistry::new());
        agents
            .register_config(
                AgentInstanceConfig {
                    agent_id: "second".into(),
                    workspace: temp.path().join("second"),
                    agent_dir: temp.path().join("second-agent"),
                    ..Default::default()
                },
                store.clone(),
            )
            .await;
        let engine = Arc::new(test_engine());
        let runs = Arc::new(
            AgentRunManager::new(
                Arc::new(AgentRouter::new()),
                Arc::new(GatewayEventBus::new()),
                agents,
                engine.clone(),
            )
            .with_session_store(store.clone()),
        );
        crate::gateway::caller_identity::with_verified_caller_identity(
            Some("member".into()),
            Some("alice".into()),
            true,
            None,
            Some("alice".into()),
            async {
                let key = store
                    .create_desktop_chat(DesktopChat::new("main").unwrap())
                    .await
                    .unwrap();
                let change = SwitchAgent {
                    session_key: key.to_key_string(),
                    agent_id: "second".into(),
                    expected_revision: 0,
                    request_id: "switch".into(),
                };
                let registry = &engine.session_run_registry;
                let service = runs.handoff().unwrap();
                let side = crate::gateway::btw::side_key_for(&key);
                let lane = side.to_key_string();
                let _ticket = busy_queue::register(&lane, 1, "side").unwrap();
                assert!(registry
                    .admit_run(
                        &side,
                        Some(&key),
                        "side",
                        None,
                        Some(&agent),
                        Default::default()
                    )
                    .await
                    .unwrap());
                assert!(busy_queue::waiting_since(&lane, "side").is_none());
                assert_eq!(
                    service.switch_agent(change.clone()).await,
                    Err(HandoffError::Blocked(SwitchBlock::Running))
                );
                registry.release(&side, "side");

                let start = tokio::sync::Barrier::new(2);
                let wake = async {
                    start.wait().await;
                    registry
                        .admit_run(&key, None, "wake", None, Some(&agent), Default::default())
                        .await
                };
                let switch = async {
                    start.wait().await;
                    service.switch_agent(change.clone()).await
                };
                let (woke, switched) = tokio::join!(wake, switch);
                assert_eq!(
                    u8::from(matches!(woke, Ok(true))) + u8::from(switched.is_ok()),
                    1
                );
                if switched.is_err() {
                    assert_eq!(switched, Err(HandoffError::Blocked(SwitchBlock::Running)));
                    assert_eq!(
                        registry.run_id_for(&key.to_key_string()).as_deref(),
                        Some("wake")
                    );
                    registry.release(&key, "wake");
                    service.switch_agent(change).await.unwrap();
                }
                assert!(matches!(
                    registry
                        .admit_run(&key, None, "late", None, Some(&agent), Default::default())
                        .await,
                    Err(ExecutionError::Cancelled)
                ));
                assert!(registry.run_id_for(&key.to_key_string()).is_none());
            },
        )
        .await;
    }

    fn draft(session: &SessionKey, id: &str, issuer: &str, text: &str) -> RunRequest {
        let mut request = gate_test_request(session, id);
        request.input = text.to_owned();
        request
            .metadata
            .insert(super::super::AUTHOR_USER_KEY.to_string(), issuer.to_owned());
        request
    }

    fn attachment(id: &str) -> crate::gateway::channel::Attachment {
        crate::gateway::channel::Attachment {
            id: id.to_owned(),
            mime_type: "text/plain".into(),
            filename: Some(id.to_owned()),
            size: Some(1),
            url: None,
            path: None,
            data: Some(vec![b'a']),
            is_voice_note: false,
            is_video_note: false,
        }
    }

    #[tokio::test]
    async fn withdraw_panel_draft_races_admission() {
        use busy_queue::recovery::WithdrawAction::Edit;
        let engine = test_engine();
        let session = SessionKey::peer("main", "withdraw-race");
        let key = session.to_key_string();
        let registry = &engine.session_run_registry;
        let mut request = draft(&session, "withdraw-first", "alice", "recover me");
        let ticket = engine
            .register_panel_draft(&mut request, "alice".into(), 4, Queue, None)
            .await
            .unwrap();
        let mut other = draft(&session, "other", "bob", "keep me");
        let other_ticket = engine
            .register_panel_draft(&mut other, "bob".into(), 4, Queue, None)
            .await
            .unwrap();
        let permit = registry.lock_admission(&key).await;
        let mut withdrawing = Box::pin(engine.withdraw_panel_draft(
            &session,
            "alice",
            "withdraw-first",
            Edit,
            "first",
        ));
        assert!(futures::poll!(&mut withdrawing).is_pending());
        let mut admission =
            Box::pin(registry.admit(&session, "withdraw-first", None, Default::default()));
        assert!(futures::poll!(&mut admission).is_pending());
        drop(permit);
        let receipt = withdrawing.await.unwrap();
        assert!(matches!(admission.await, Err(ExecutionError::Cancelled)));
        assert!(ticket.is_cancelled());
        assert!(!other_ticket.is_cancelled());
        drop(ticket);
        assert_eq!(
            engine
                .withdraw_panel_draft(&session, "alice", "withdraw-first", Edit, "first")
                .await
                .unwrap(),
            receipt
        );
        let permit = registry.lock_admission(&key).await;
        let mut admission = Box::pin(registry.admit(&session, "other", None, Default::default()));
        assert!(futures::poll!(&mut admission).is_pending());
        let mut withdrawing =
            Box::pin(engine.withdraw_panel_draft(&session, "bob", "other", Edit, "late"));
        assert!(futures::poll!(&mut withdrawing).is_pending());
        drop(permit);
        assert!(admission.await.unwrap());
        let already_started = "This draft has already started and cannot be withdrawn";
        assert_eq!(withdrawing.await.unwrap_err(), already_started);
        let foreign = engine
            .withdraw_panel_draft(&session, "alice", "other", Edit, "foreign")
            .await;
        assert_ne!(foreign.unwrap_err(), already_started);
        assert_eq!(registry.run_id_for(&key).as_deref(), Some("other"));
    }

    #[tokio::test]
    async fn panel_force_insert_replaces_only_own_fifo_drafts_and_preserves_attachments() {
        let engine = test_engine();
        let session = SessionKey::peer("main", "panel-force-fifo");
        let key = session.to_key_string();
        let mut first = draft(&session, "first", "alice", "first body");
        first.attachments.push(attachment("first.txt"));
        let first = engine
            .register_panel_draft(&mut first, "alice".into(), 4, Queue, None)
            .await
            .unwrap();
        let mut other = draft(&session, "other", "bob", "private to Bob");
        let other = engine
            .register_panel_draft(&mut other, "bob".into(), 4, Queue, None)
            .await
            .unwrap();
        let legacy = busy_queue::register(&key, 4, "legacy").unwrap();
        let mut second = draft(&session, "second", "alice", "second body");
        second.attachments.push(attachment("second.txt"));
        let second = engine
            .register_panel_draft(&mut second, "alice".into(), 4, Queue, None)
            .await
            .unwrap();

        let visible = CALLER_ROLE
            .scope(
                Some("member".into()),
                CALLER_USER.scope(
                    Some("alice".into()),
                    CALLER_VERIFIED_USER.scope(Some("alice".into()), async {
                        busy_queue::pending_for_caller(&key)
                    }),
                ),
            )
            .await;
        assert_eq!(visible[0].message.as_deref(), Some("first body"));
        assert_eq!(visible[0].owned, Some(true));
        assert_eq!(
            (visible[1].message.as_ref(), visible[1].owned),
            (None, None)
        );
        assert_eq!(
            (visible[2].message.as_ref(), visible[2].owned),
            (None, None)
        );

        let mut current = draft(&session, "replacement", "alice", "current body");
        current.attachments.push(attachment("current.txt"));
        let replacement = engine
            .register_panel_draft(&mut current, "alice".into(), 4, ForceInsert, None)
            .await
            .unwrap();
        assert_eq!(current.input, "first body\n\nsecond body\n\ncurrent body");
        assert_eq!(
            current
                .attachments
                .iter()
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>(),
            ["first.txt", "second.txt", "current.txt"]
        );
        assert!(first.is_cancelled() && second.is_cancelled());
        assert!(!other.is_cancelled() && !legacy.is_cancelled() && !replacement.is_cancelled());
        let pending = busy_queue::pending_for(&key);
        assert_eq!(
            pending
                .iter()
                .map(|p| (p.run_id.as_str(), p.ahead))
                .collect::<Vec<_>>(),
            [("other", 0), ("legacy", 1), ("replacement", 2)]
        );
        assert!(pending
            .iter()
            .all(|p| p.message.is_none() && p.owned.is_none()));
    }

    #[tokio::test]
    async fn panel_force_insert_refusal_preserves_waiters_and_allows_empty_draft_with_attachments()
    {
        let engine = test_engine();
        let session = SessionKey::peer("main", "panel-force-refusal");
        let key = session.to_key_string();
        let mut command = draft(&session, "command", "alice", "/help");
        let command = engine
            .register_panel_draft(&mut command, "alice".into(), 3, Queue, None)
            .await
            .unwrap();
        let mut force = draft(&session, "replacement", "alice", "");
        force.attachments.push(attachment("current.txt"));
        assert!(engine
            .register_panel_draft(&mut force, "alice".into(), 3, ForceInsert, None)
            .await
            .is_err());
        assert!(!command.is_cancelled());
        assert!(force.input.is_empty());
        drop(command);
        let file_only = engine
            .register_panel_draft(&mut force, "alice".into(), 3, ForceInsert, None)
            .await
            .unwrap();
        assert!(force.input.is_empty());
        assert_eq!(force.attachments[0].id, "current.txt");
        drop(file_only);

        // Dropping the ticket leaves its run ID reserved in the queue journal.
        force.run_id = "merged-replacement".into();
        let mut first = draft(&session, "first", "alice", "first body");
        first.attachments = (0..10).map(|i| attachment(&i.to_string())).collect();
        let first_ticket = engine
            .register_panel_draft(&mut first, "alice".into(), 3, Queue, None)
            .await
            .unwrap();
        assert!(engine
            .register_panel_draft(&mut force, "alice".into(), 3, ForceInsert, None)
            .await
            .is_err());
        assert!(!first_ticket.is_cancelled());
        assert_eq!(busy_queue::pending_for(&key)[0].run_id, "first");
        drop(first_ticket);
        first.run_id = "first-without-attachments".into();
        first.attachments.clear();
        let first = engine
            .register_panel_draft(&mut first, "alice".into(), 3, Queue, None)
            .await
            .unwrap();
        let replacement = engine
            .register_panel_draft(&mut force, "alice".into(), 3, ForceInsert, None)
            .await
            .unwrap();
        assert!(first.is_cancelled());
        assert!(!replacement.is_cancelled());
        assert_eq!(force.input, "first body");
        assert_eq!(force.attachments[0].id, "current.txt");
    }

    #[tokio::test]
    async fn panel_force_insert_and_waiter_admission_serialize_on_the_same_slot() {
        let engine = test_engine();
        let session = SessionKey::peer("main", "panel-force-admission");
        let key = session.to_key_string();
        let registry = &engine.session_run_registry;
        let mut waiting = draft(&session, "waiting", "alice", "waiting body");
        let waiting = engine
            .register_panel_draft(&mut waiting, "alice".into(), 3, Queue, None)
            .await
            .unwrap();
        let permit = registry.lock_admission(&key).await;
        let mut force = draft(&session, "replacement", "alice", "current body");
        let mut force_submission =
            Box::pin(engine.register_panel_draft(&mut force, "alice".into(), 3, ForceInsert, None));
        assert!(futures::poll!(&mut force_submission).is_pending());
        let mut attempting =
            Box::pin(registry.admit(&session, "waiting", None, Default::default()));
        assert!(futures::poll!(&mut attempting).is_pending());
        drop(permit);
        let _replacement = force_submission.await.unwrap();
        assert!(matches!(attempting.await, Err(ExecutionError::Cancelled)));
        assert!(waiting.is_cancelled());
        assert_eq!(registry.run_id_for(&key), None);

        drop(_replacement);
        let mut admitted = draft(&session, "admitted", "alice", "already claimed");
        let _admitted = engine
            .register_panel_draft(&mut admitted, "alice".into(), 3, Queue, None)
            .await
            .unwrap();
        assert!(registry
            .admit(&session, "admitted", None, Default::default())
            .await
            .unwrap());
        let mut late = draft(&session, "late", "alice", "late draft");
        assert!(engine
            .register_panel_draft(&mut late, "alice".into(), 3, ForceInsert, None)
            .await
            .is_err());
        assert_eq!(registry.run_id_for(&key).as_deref(), Some("admitted"));
        assert_eq!(late.input, "late draft");
        assert!(busy_queue::pending_for(&key).is_empty());
    }

    #[tokio::test]
    async fn directory_switch_updates_force_target_and_goal_without_retargeting_the_original() {
        use super::super::execute::{carry_policy_metadata, continuation_request};
        use super::super::helpers::{assert_selected_run, RunOutput};
        use crate::projects::{resolve_directory, DirectoryBinding, DIRECTORY_KEY};
        use crate::sandbox::context::ExecWorkspace;

        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let session = SessionKey::main("switch-goal");
        let mut initial = draft(&session, "run", "alice", "move to project B");
        let original = DirectoryBinding {
            revision: 1,
            selection: Some(resolve_directory(a.path()).unwrap()),
        };
        initial.workspace_override = Some(ExecWorkspace::Directory(
            original.selection.as_ref().unwrap().cwd.clone(),
        ));
        initial.metadata.insert(
            "project_root".into(),
            initial.workspace_path().unwrap().display().to_string(),
        );
        initial.metadata.insert(
            DIRECTORY_KEY.into(),
            serde_json::to_string(&original).unwrap(),
        );
        let mut active = running(initial.clone());
        let output = RunOutput::default();
        assert_selected_run(output.final_request(&initial), &original).await;
        let selected = DirectoryBinding {
            revision: 2,
            selection: Some(resolve_directory(b.path()).unwrap()),
        };
        output
            .start_directory_phase(&mut active, &initial, &selected, Some(4))
            .unwrap();
        let final_request = output.final_request(&initial);
        let goal = continuation_request(
            &session,
            "continue".into(),
            carry_policy_metadata(&final_request.metadata),
            final_request.workspace_override.clone(),
            None,
        );
        assert_selected_run(&goal, &selected).await;
        assert_selected_run(&initial, &original).await;
        let runs = std::collections::HashMap::from([("run".to_string(), active)]);
        let force = |incoming| {
            exact_force_target(Some("run"), Some("run"), &runs, incoming, "alice").is_ok()
        };
        assert!(!force(&initial));
        let mut replacement = draft(&session, "new", "alice", "interrupt B");
        replacement.workspace_override = goal.workspace_override;
        // Live drafts carry both fields, as stamped by build_run_request.
        replacement.metadata.insert(
            "project_root".into(),
            replacement.workspace_path().unwrap().display().to_string(),
        );
        replacement.metadata.insert(
            DIRECTORY_KEY.into(),
            serde_json::to_string(&selected).unwrap(),
        );
        assert!(force(&replacement));
    }

    fn running(request: RunRequest) -> ActiveRun {
        let (cancel_tx, _rx) = mpsc::channel(1);
        ActiveRun {
            request,
            has_feedback: false,
            owned_worktree: false,
            state: RunState::Running,
            started_at: chrono::Utc::now(),
            admitted_at: std::time::Instant::now(),
            completed_at: None,
            steps_completed: 0,
            current_tool: None,
            cancel_tx: Some(cancel_tx),
            wake_cancellation: None,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            seq_counter: Default::default(),
            chunk_counter: Default::default(),
        }
    }

    #[tokio::test]
    async fn panel_force_insert_signals_only_the_exact_authorized_active_run() {
        let engine = test_engine();
        let session = SessionKey::peer("main", "panel-force-exact");
        let registry = &engine.session_run_registry;
        let key = session.to_key_string();
        let observed = running(draft(&session, "observed", "alice", "observed"));
        let observed_token = observed.cancel_token.clone();
        let successor = running(draft(&session, "successor", "alice", "successor"));
        let successor_token = successor.cancel_token.clone();
        let foreign = running(draft(
            &SessionKey::peer("main", "other-session"),
            "foreign",
            "alice",
            "foreign",
        ));
        let foreign_token = foreign.cancel_token.clone();
        engine.active_runs.write().await.extend([
            ("observed".into(), observed),
            ("successor".into(), successor),
            ("foreign".into(), foreign),
        ]);
        assert!(registry.try_claim(&session, "observed"));

        let mut bob = draft(&session, "bob", "bob", "current");
        let mut alice = draft(&session, "replacement", "alice", "current");
        for id in [None, Some("successor"), Some("foreign")] {
            assert!(engine
                .register_panel_draft(&mut alice, "alice".into(), 3, ForceInsert, id)
                .await
                .is_err());
        }
        assert!(engine
            .register_panel_draft(&mut bob, "bob".into(), 3, ForceInsert, Some("observed"))
            .await
            .is_err());
        assert!(!observed_token.is_cancelled());
        assert!(busy_queue::pending_for(&key).is_empty());
        let _replacement = engine
            .register_panel_draft(&mut alice, "alice".into(), 3, ForceInsert, Some("observed"))
            .await
            .unwrap();
        assert!(observed_token.is_cancelled());
        registry.release(&session, "observed");
        assert!(registry.try_claim(&session, "successor"));
        let mut stale = draft(&session, "stale", "alice", "stale");
        assert!(engine
            .register_panel_draft(&mut stale, "alice".into(), 3, ForceInsert, Some("observed"))
            .await
            .is_err());
        assert!(!successor_token.is_cancelled() && !foreign_token.is_cancelled());
        assert_eq!(busy_queue::pending_for(&key)[0].run_id, "replacement");
    }

    /// Regression: a `RunSlot` holding a session claim but **no permit yet**
    /// (`_permit: None`) — the exact state `admit_run` is in while parked on
    /// `ConcurrencyLimiter::acquire().await` — must still release the claim on
    /// drop. This is what turns a mid-await future drop from a permanent-busy
    /// leak into a clean release.
    #[test]
    fn run_slot_releases_session_claim_on_drop_without_permit() {
        let registry = Arc::new(SessionRunRegistry::default());
        let sk = SessionKey::peer("main", "conv-1");
        assert!(registry.try_claim(&sk, "run-1"));

        let slot = RunSlot {
            registry: Arc::clone(&registry),
            session_key: sk.clone(),
            run_id: "run-1".to_string(),
            _permit: None,
            owned_registration: None,
        };
        assert!(
            !registry.try_claim(&sk, "run-2"),
            "claim is held while the slot is alive"
        );

        drop(slot);
        assert!(
            registry.try_claim(&sk, "run-3"),
            "dropping the permit-less slot releases the session claim"
        );
    }
}
