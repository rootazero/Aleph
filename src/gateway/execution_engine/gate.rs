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

impl<P, R> ExecutionEngine<P, R>
where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
{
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
        run_id: &str,
        agent: &Arc<AgentInstance>,
        cancel_tx: mpsc::Sender<()>,
        cancel_rx: &mut mpsc::Receiver<()>,
        cancel_token: tokio_util::sync::CancellationToken,
        chat_cancellation: Option<&crate::gateway::execution_adapter::ChatRunCancellation>,
    ) -> Result<GateOutcome, ExecutionError> {
        if let Some(cancellation) = chat_cancellation {
            cancellation.check()?;
        }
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
            .admit(&request.session_key, run_id, chat_cancellation)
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
                    let cancel_target = sibling.as_ref().filter(|s| {
                        super::steering::has_steering_content(request)
                            && !super::steering::interrupt_targets_an_unseen_run(
                                s.admitted_at,
                                crate::gateway::busy_queue::waiting_since(
                                    &request.session_key.to_key_string(),
                                    run_id,
                                ),
                            )
                    });
                    if let Some(target) = cancel_target {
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
                        if let Err(e) = self.cancel_session(&request.session_key).await {
                            warn!(
                                session = %request.session_key.to_key_string(),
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
                            session = %request.session_key.to_key_string(),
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
                            self.config.mid_turn_steering,
                            self.config.max_pending_steering,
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
            let admitted_at = std::time::Instant::now();
            if owned_worktree {
                slot.owned_registration = Some((Arc::clone(&self.active_runs), admitted_at));
            }
            runs.insert(
                run_id.to_string(),
                ActiveRun {
                    request: snapshot,
                    owned_worktree,
                    state: RunState::Running,
                    started_at: chrono::Utc::now(),
                    admitted_at,
                    completed_at: None,
                    steps_completed: 0,
                    current_tool: None,
                    cancel_tx: Some(cancel_tx),
                    cancel_token: cancel_token.clone(),
                    seq_counter: crate::sync_primitives::AtomicU64::new(0),
                    chunk_counter: crate::sync_primitives::AtomicU32::new(0),
                },
            );
        }

        // Acquire a run-lifetime concurrency permit — try non-blocking first;
        // if both caps (global + per-agent) are currently full, queue (await)
        // rather than fail the run (audit 1.2). The wait is visible via
        // `ConcurrencySnapshot::waiting`; if this future is dropped while
        // parked here, `slot` drops → the session claim is released (no leak).
        // While parked we also select on the run's cancellation channel so
        // that a `/stop` request is honoured without waiting for an unrelated
        // run to release its permit.
        let agent_id = request.session_key.agent_id().to_string();
        slot._permit = match self.concurrency.try_acquire(&agent_id) {
            Some(permit) => Some(permit),
            None => tokio::select! {
                biased;
                _ = cancel_rx.recv() => None,
                _ = cancel_token.cancelled(), if chat_cancellation.is_some() => None,
                permit = self.concurrency.acquire(&agent_id) => Some(permit),
            },
        };
        if slot._permit.is_none() || (chat_cancellation.is_some() && cancel_token.is_cancelled()) {
            // Do not leave a registered run behind if neither the execution nor the permit wait will own it.
            self.active_runs.write().await.remove(run_id);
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
        Ok(GateOutcome::Admitted(slot))
    }
}

#[cfg(test)]
mod tests {
    use super::super::session_run_registry::SessionRunRegistry;
    use super::*;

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
