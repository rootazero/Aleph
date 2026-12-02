//! Session loops, scheduling bounds, and durable control state.

pub(crate) mod batch;
pub mod control;
pub(crate) mod monitor;
pub mod pursuit;
pub mod runtime;
pub(crate) mod schedule;
mod store;
pub mod task_events;
pub mod types;
pub mod wakeups;
pub(crate) mod workflow;

pub use store::{LoopStore, StoredLoop};
pub use types::{Cadence, LoopState, LoopStatus};

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::error::Result;
use crate::sync_primitives::Arc;

/// How long past its scheduled wake an in-flight tick may stay unconfirmed
/// before the registry treats it as dead and lets a new tick be claimed. A
/// live tick clears its pending marker within milliseconds of waking; only a
/// panicked/aborted task leaves it behind, and without this grace the loop
/// would stall forever as an `Active` that never fires again.
const PENDING_TICK_STALE_GRACE_MS: u64 = 60_000;

/// Retry delay when a woken tick found the agent's run slot held by another
/// run (AgentBusy). Short enough that a watch loop resumes promptly once the
/// slot frees, long enough not to hammer a long-running collision. Must stay
/// below `PENDING_TICK_STALE_GRACE_MS` so a re-armed tick is never treated as
/// stale before it wakes.
const BUSY_RETRY_DELAY_MS: u64 = 30_000;

// The busy AND the authority-unknown re-arm (round 11) rely on this: a
// re-armed tick must never look stale before it wakes.
const _: () = assert!(BUSY_RETRY_DELAY_MS < PENDING_TICK_STALE_GRACE_MS);

/// Outcome of [`LoopRegistry::try_claim_tick`] — the single atomic decision
/// the continuation hook acts on after a run completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TickDecision {
    /// A tick was claimed: spawn it with `delay_ms`; at fire time it must
    /// [`LoopRegistry::confirm_fire`] with `wake_ms` before executing.
    Fire {
        delay_ms: u64,
        wake_ms: u64,
        prompt: String,
    },
    /// A safety cap tripped: the loop was stopped and `note` stored as its
    /// stop reason (returned so the caller can log/notify).
    Exhausted { note: String },
    /// Nothing to do: no active loop, or a tick is already in flight.
    Idle,
}

/// Outcome of [`LoopRegistry::try_claim_tick_bound`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundTick {
    /// The live loop is the incarnation the caller pre-read. `decision` is the
    /// normal claim outcome; `origin` is the creator telecom origin of THAT
    /// live loop (`None` = ordinary), read under the same lock as the claim,
    /// and `instance` is the identity the claimed tick must carry into
    /// [`LoopRegistry::confirm_fire_for`] and the re-arms.
    Claimed {
        decision: TickDecision,
        origin: Option<crate::gateway::telecom::TelecomPublicContext>,
        instance: u64,
    },
    /// The loop was stopped, replaced or restarted since the caller's
    /// pre-read (or is no longer active). Nothing was written; the caller
    /// must drop its snapshot-derived work.
    Replaced,
}

/// Outcome of [`LoopRegistry::rearm_after_busy`] — the loop sibling of
/// `goal::RearmDecision` (parallel, not shared, like `commit_field_update`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RearmDecision {
    /// Re-spawn the same tick after `delay_ms`, confirming `wake_ms`.
    Retry { delay_ms: u64, wake_ms: u64 },
    /// A cap tripped while the collision played out: the loop was stopped with
    /// `note` (returned so the caller clears the welded strategy and notifies
    /// the origin channel — R5), mirroring `stop_loop_on_failure`.
    Exhausted { note: String },
    /// Loop gone, stopped, or already re-claimed — drop this tick.
    Drop,
}

/// Outcome of [`LoopRegistry::transition`] — the single atomic lifecycle move
/// (`pause` / `resume` / `stop`) every caller goes through, so the legality
/// matrix and the pending-marker bookkeeping live in exactly one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionOutcome {
    /// The loop moved to the requested status; `from` is what it was.
    Applied { from: LoopStatus },
    /// The loop exists but the move is illegal or a no-op (already there, or
    /// resuming a terminal `Stopped`). `current` is what it actually is, so the
    /// caller can report the truth instead of a generic failure.
    Refused { current: LoopStatus },
    /// No loop registered for this session at all.
    Missing,
}

/// The session-keyed loop authority. Every transition commits to SQLite.
pub struct LoopRegistry {
    store: LoopStore,
}

#[cfg(test)]
impl Default for LoopRegistry {
    fn default() -> Self {
        Self {
            store: LoopStore::in_memory().expect("open test loop store"),
        }
    }
}

impl LoopRegistry {
    pub fn with_store(store: LoopStore) -> Result<Self> {
        // Validate the current persisted rows before offering the authority to callers.
        store.list()?;
        Ok(Self { store })
    }

    pub fn try_put(
        &self,
        state: LoopState,
        expected_revision: Option<u64>,
    ) -> Result<Option<StoredLoop>> {
        self.store.replace(state, expected_revision)
    }

    #[cfg(test)]
    pub fn put(&self, state: LoopState) {
        self.store
            .put_for_test(&state)
            .expect("write test loop state");
    }

    pub fn read(&self, session_id: &str) -> Result<Option<StoredLoop>> {
        self.store.get(session_id)
    }

    #[must_use]
    pub fn get(&self, session_id: &str) -> Option<LoopState> {
        log_store_failure(self.read(session_id), None).map(|row| row.state)
    }

    #[must_use]
    pub fn get_active(&self, session_id: &str) -> Option<LoopState> {
        self.get(session_id).filter(LoopState::is_active)
    }

    #[must_use]
    pub fn list_all(&self) -> Vec<LoopState> {
        log_store_failure(self.store.list(), Vec::new())
            .into_iter()
            .map(|row| row.state)
            .collect()
    }

    /// The one atomic lifecycle move: `pause`, `resume` and every flavour of
    /// `stop` (tool, cap, failure, session retirement, agent deletion) go
    /// through here instead of the `get` → mutate → `put` shape they each used
    /// to spell out. Two things that used to be re-derived per call site are now
    /// invariants of the type:
    ///
    /// 1. **Legality.** `Stopped` is terminal — only `start` (a fresh `put`)
    ///    leaves it, so resuming one is `Refused`, not a silent resurrection.
    ///    `Paused` is reachable only from `Active`, `Active` only from `Paused`.
    ///    A move to the status a loop already has is `Refused` too, so callers
    ///    can report "already stopped" honestly.
    /// 2. **Pending-marker hygiene.** Leaving `Active` clears
    ///    `pending_tick_wake_ms`, which is what makes pause/resume actually
    ///    responsive: the sleeping tick's `confirm_fire` then mismatches (`None`
    ///    ≠ `Some(wake)`) and skips, and `resume` starts from a clean slate. Had
    ///    the marker survived, the next `try_claim_tick` would return `Idle`
    ///    until the 60 s stale grace elapsed *past the original wake* — for a
    ///    loop paused early in a 1 h cadence that is a ~56-minute dead zone
    ///    after resume.
    ///
    /// `reason` is stored as the loop's `stop_reason` (the "why it is not
    /// ticking" note surfaced by `status`/`list`) for the quiet states, and
    /// cleared on a resume — a running loop has no stop reason.
    pub fn transition(
        &self,
        session_id: &str,
        to: LoopStatus,
        reason: Option<String>,
    ) -> TransitionOutcome {
        self.transition_inner(session_id, None, to, reason)
    }

    /// [`Self::transition`] fenced to ONE loop incarnation: the move applies
    /// only when the live row's [`LoopState::instance`] equals `instance`,
    /// checked under the same lock as the write. A stale tick (one claimed for
    /// a loop that has since been stopped and restarted) therefore cannot stop
    /// or pause the REPLACEMENT loop. A different incarnation answers
    /// [`TransitionOutcome::Refused`] carrying the live status and writes
    /// nothing; callers act on `Applied` only (clear the welded strategy,
    /// notify the origin).
    ///
    /// Same-incarnation moves (pause+resume, field update, a paused loop being
    /// stopped by a failure) keep the instance, so they stay legal under the
    /// ordinary legality matrix. Every continuation-side lifecycle move in
    /// `execution_engine/execute.rs` uses this form; the unbound
    /// [`Self::transition`] is for user-initiated verbs, which act on whatever
    /// loop is live.
    pub fn transition_for(
        &self,
        session_id: &str,
        instance: u64,
        to: LoopStatus,
        reason: Option<String>,
    ) -> TransitionOutcome {
        self.transition_inner(session_id, Some(instance), to, reason)
    }

    fn transition_inner(
        &self,
        session_id: &str,
        expected_instance: Option<u64>,
        to: LoopStatus,
        reason: Option<String>,
    ) -> TransitionOutcome {
        let result = self.store.change(session_id, |current| {
            transition_row(current, expected_instance, to, reason)
        });
        log_store_failure(result, TransitionOutcome::Missing)
    }

    pub(crate) fn transition_at_revision(
        &self,
        session_id: &str,
        revision: u64,
        to: LoopStatus,
        reason: Option<String>,
    ) -> Result<Option<TransitionOutcome>> {
        self.store
            .change_at_revision(session_id, Some(revision), |current| {
                transition_row(current, None, to, reason)
            })
    }

    pub(crate) fn list_rows(&self) -> Result<Vec<StoredLoop>> {
        self.store.list()
    }

    /// Kill switch: stop every loop that is still running or merely paused,
    /// across ALL sessions, under ONE lock guard. Returns the session keys
    /// actually stopped (already-stopped loops are left untouched and omitted),
    /// so the caller can clear each one's welded strategy and report a truthful
    /// count.
    ///
    /// The bulk sibling of [`Self::transition`] and the incident-response
    /// counterpart to `list_all`: before this, a loop started on one channel was
    /// *visible* from anywhere (`loop(action='list')`) but only stoppable from
    /// its own session, so "stop everything" was not expressible in
    /// conversation at all (R6 one core many channels / R8 chat IS the admin
    /// panel).
    pub fn stop_all(&self, reason: &str) -> Vec<String> {
        let result = self.store.change_all(|states| {
            let mut stopped = Vec::new();
            for state in states
                .iter_mut()
                .filter(|state| state.status != LoopStatus::Stopped)
            {
                *state = withdraw_pending(state.clone())
                    .with_status(LoopStatus::Stopped)
                    .with_stop_reason(Some(reason.to_owned()));
                stopped.push(state.session_id.clone());
            }
            stopped
        });
        log_store_failure(result, Vec::new())
    }

    /// Deactivation freeze (spec §10): pause every loop OWNED BY `user_id`
    /// that is still running or merely paused (mirrors [`Self::stop_all`]'s
    /// scan), going through [`Self::transition`] — THE single atomic
    /// lifecycle move (CLAUDE.md A4) — instead of hand-rolling a second one.
    /// Returns the count actually paused (a loop already `Paused` reports
    /// `Refused` from `transition` and is not counted, mirroring `stop_all`'s
    /// "already-stopped loops are left untouched and omitted").
    ///
    /// The owner half of the predicate is
    /// [`aleph_protocol::users::owned_by`], shared with the three sibling
    /// sweeps and with [`Self::count_owned_by`] — a legacy loop with
    /// `owner_user_id: None` belongs to nobody and is never swept. One-way
    /// freeze: reactivating the user does not auto-resume its loops (spec is
    /// silent on auto-resume).
    ///
    /// The status half is NOT shared with the counter, deliberately: this
    /// reports what the freeze CHANGED, the counter reports what the
    /// principal OWNS. See [`Self::count_owned_by`].
    pub fn pause_all_owned_by(&self, user_id: &str) -> usize {
        let reason = format!("Account '{user_id}' was deactivated — pursuit frozen.");
        let result = self.store.change_all(|states| {
            let mut applied = 0;
            for state in states.iter_mut().filter(|state| {
                state.status != LoopStatus::Stopped
                    && aleph_protocol::users::owned_by(state.owner_user_id.as_deref(), user_id)
            }) {
                applied += usize::from(state.status == LoopStatus::Active);
                *state = withdraw_pending(state.clone())
                    .with_status(LoopStatus::Paused)
                    .with_stop_reason(Some(reason.clone()));
            }
            applied
        });
        log_store_failure(result, 0)
    }

    /// How many loops `user_id` OWNS — the read-only counterpart of
    /// [`Self::pause_all_owned_by`], and the loops leg of `users.get`'s
    /// dossier.
    ///
    /// Same owner predicate ([`aleph_protocol::users::owned_by`]), a
    /// **deliberately different** status filter: the freeze counts only loops
    /// it moved out of `Active`; this counts every loop she owns, `Stopped`
    /// ones included. Reusing the freeze's status filter here would hide the
    /// stopped loops the operator is about to leave without an owner.
    #[must_use]
    pub fn count_owned_by(&self, user_id: &str) -> usize {
        self.list_all()
            .iter()
            .filter(|l| aleph_protocol::users::owned_by(l.owner_user_id.as_deref(), user_id))
            .count()
    }

    /// The continuation hook's whole post-run decision, under ONE lock guard:
    /// seed the token baseline, gate on an in-flight tick, then either claim
    /// the next tick (bump the counter, stamp the pending wake) or stop an
    /// exhausted loop with its reason. Read-modify-write races that plagued
    /// the get→await→put shape (a hook `put` resurrecting a loop the user
    /// stopped mid-await, or two completing runs each enqueuing a tick) are
    /// impossible here. `tokens_total` is the session's live cumulative token
    /// count (`None` → unavailable, budget unenforced this tick).
    ///
    /// **Unbound**: claims whatever loop is live for the session right now.
    /// Production callers that act on a PRE-READ snapshot (its caps, its
    /// creator telecom origin) must use [`Self::try_claim_tick_bound`] - a
    /// census in the execution-engine tests pins that.
    #[must_use]
    pub fn try_claim_tick(
        &self,
        session_id: &str,
        tokens_total: Option<u64>,
        now_ms: u64,
    ) -> TickDecision {
        let result = self.store.change(session_id, |state| {
            Self::claim_tick_locked(state, tokens_total, now_ms)
        });
        log_store_failure(result, TickDecision::Idle)
    }

    /// [`Self::try_claim_tick`] for the loop incarnation the caller PRE-READ
    /// (`expected`), atomically with the read of that loop's creator telecom
    /// origin.
    ///
    /// The post-run hook reads a snapshot, then awaits the live token total
    /// before it claims; `stop`+`start` (or a restart under another origin)
    /// can land in that window. Claiming "whatever is live" and spawning the
    /// tick with the snapshot's origin would pair a new loop with an old
    /// origin. Here, under ONE lock: the live row must be active and carry the
    /// same [`LoopState::instance`], else [`BoundTick::Replaced`] with nothing
    /// written; only then does the claim run, and the origin read from the
    /// live row is returned WITH the decision - the caller spawns the tick
    /// from it and from nothing else. No clock is compared.
    #[must_use]
    pub fn try_claim_tick_bound(
        &self,
        expected: &LoopState,
        tokens_total: Option<u64>,
        now_ms: u64,
    ) -> BoundTick {
        let result = self.store.change(&expected.session_id, |state| {
            let (origin, instance) = match state.as_ref() {
                Some(live) if live.is_active() && live.instance == expected.instance => {
                    (live.telecom_origin.clone(), live.instance)
                }
                _ => return BoundTick::Replaced,
            };
            let decision = Self::claim_tick_locked(state, tokens_total, now_ms);
            BoundTick::Claimed {
                decision,
                origin,
                instance,
            }
        });
        log_store_failure(result, BoundTick::Replaced)
    }

    fn claim_tick_locked(
        slot: &mut Option<LoopState>,
        tokens_total: Option<u64>,
        now_ms: u64,
    ) -> TickDecision {
        let Some(current) = slot.as_ref() else {
            return TickDecision::Idle;
        };
        if !current.is_active() {
            return TickDecision::Idle;
        }
        // Lazy token-baseline capture on the first claim that sees a budget:
        // just-captured → 0 spent, never a false over-budget.
        let state = match (
            current.token_budget,
            current.baseline_captured,
            tokens_total,
        ) {
            (Some(_), false, Some(total)) => current.clone().with_baseline(total),
            _ => current.clone(),
        };
        // Budget enforcement needs the live total; without one (or without a
        // budget at all) pass 0 so only the iteration/deadline caps apply.
        let tokens_now = if state.token_budget.is_some() {
            tokens_total.unwrap_or(0)
        } else {
            0
        };
        // A tick already in flight blocks another claim — this is the fan-out
        // gate. Past the stale grace the enqueued task is presumed dead and
        // the claim proceeds (its own confirm_fire will then mismatch).
        //
        // `now_ms == 0` is the documented "clock unavailable" sentinel — the
        // rest of the module treats it as fail-open (`exhausted`,
        // `fires_out_of_bounds`, `is_final_deadline_tick`, `live_status`).
        // Failing CLOSED here would strand a previously-healthy loop as a
        // dormant Active until the next user input, for a blip that may
        // last only one SystemTime call. Match the module-wide fail-open
        // discipline by skipping the in-flight gate when we cannot tell.
        if let Some(wake) = state.pending_tick_wake_ms {
            if now_ms != 0 && now_ms < wake.saturating_add(PENDING_TICK_STALE_GRACE_MS) {
                // Persist a just-seeded baseline even when skipping.
                *slot = Some(state);
                return TickDecision::Idle;
            }
        }
        // Project the wake BEFORE stamping anything: the tick claimed here
        // executes one cadence from now, and a wall-clock deadline bounds when
        // the loop may still ACT, not merely when it may still be scheduled.
        let delay_ms = pursuit::tick_delay_ms(&state, now_ms);
        let wake_ms = now_ms.saturating_add(delay_ms);
        let out_of_bounds = pursuit::fires_out_of_bounds(&state, wake_ms, now_ms);
        // `is_active()` was established above, so `should_fire` here is exactly
        // `!exhausted` — these two arms are total and every exit persists
        // `state`, which is what keeps a just-seeded token baseline.
        if pursuit::exhausted(&state, tokens_now, now_ms) || out_of_bounds {
            // Ask the shared note-picker as of the moment that actually bound
            // us: at `now_ms` a projected overrun has not happened yet, so it
            // would fall through to the iteration-cap wording.
            let bound_at = if out_of_bounds { wake_ms } else { now_ms };
            let note = pursuit::stop_reason_note(&state, tokens_now, bound_at);
            *slot = Some(
                state
                    .with_status(LoopStatus::Stopped)
                    .with_stop_reason(Some(note.clone())),
            );
            TickDecision::Exhausted { note }
        } else {
            let prompt = pursuit::tick_prompt(&state, tokens_now, now_ms);
            // Bump BEFORE the tick runs so caps hold even if it crashes; clear
            // the consumed model-paced wake so a model that forgot to re-set
            // `next_wake` falls back to the cadence default instead of
            // busy-looping on a stale past wake.
            *slot = Some(
                state
                    .spent_iteration()
                    .with_next_wake_ms(None)
                    .with_pending_tick(Some(wake_ms)),
            );
            TickDecision::Fire {
                delay_ms,
                wake_ms,
                prompt,
            }
        }
    }

    /// Re-arm a tick after an AgentBusy collision: the woken tick already
    /// confirmed (pending cleared) but could not run because another run of
    /// this agent held the slot — possibly in a DIFFERENT session, whose
    /// completion re-enters the hook under ITS OWN key and therefore never
    /// re-arms this loop. Without this, a busy collision left the loop a
    /// silently dormant `Active` until the user next spoke in this exact
    /// session. Re-stamps the pending marker with a short retry delay so the
    /// SAME claimed tick fires again shortly — no iteration bump (the tick was
    /// already counted at claim). Returns [`RearmDecision::Retry`] to schedule,
    /// [`RearmDecision::Exhausted`] when a cap tripped during the collision (the
    /// loop is stopped with its reason; the caller clears the welded strategy and
    /// notifies — R5), or [`RearmDecision::Drop`] when the loop is gone/stopped or
    /// another tick was claimed meanwhile.
    ///
    /// **Unbound**: re-arms whatever loop is live. A claimed tick re-arming
    /// across an await must use [`Self::rearm_after_busy_for`].
    #[must_use]
    pub fn rearm_after_busy(&self, session_id: &str, now_ms: u64) -> RearmDecision {
        self.rearm_after_interruption(session_id, now_ms, BUSY_RETRY_DELAY_MS)
    }

    /// [`Self::rearm_after_busy`] for the tick claimed on loop incarnation
    /// `instance`: [`RearmDecision::Drop`] unless the live loop still IS that
    /// incarnation. Once the tick confirmed, its pending marker is cleared, so
    /// a loop replaced during the busy window looks exactly like "ours, ready
    /// to re-arm" - the instance is what tells them apart, and with it the
    /// creator origin the re-spawned tick carries.
    #[must_use]
    pub fn rearm_after_busy_for(
        &self,
        session_id: &str,
        now_ms: u64,
        instance: u64,
    ) -> RearmDecision {
        self.rearm_inner(session_id, now_ms, BUSY_RETRY_DELAY_MS, Some(instance))
    }

    /// [`rearm_after_busy`](Self::rearm_after_busy) with a caller-chosen delay:
    /// the same claimed tick, the same two bounds, re-armed `delay_ms` from now
    /// instead of the fixed busy-collision backoff.
    ///
    /// The second caller is the continuation hook's FAILURE arm: a tick whose
    /// run died on a rate-limit / unreachable provider is parked for as long as
    /// the provider's own `Retry-After` asks (clamped by the caller) rather
    /// than stopping the loop for good. Both bounds below therefore matter more
    /// than they did for a 30 s collision — a multi-hour outage can park the
    /// same tick many times over, and `fires_out_of_bounds` is what keeps those
    /// parks from re-arming a tick that would wake past `timeout_minutes`.
    ///
    /// The delay is a parameter rather than a second copy of this body because
    /// the *decision* — is this loop still claimable, and would waking then be
    /// out of bounds — is one question with one answer; only the wait differs.
    #[must_use]
    pub fn rearm_after_interruption(
        &self,
        session_id: &str,
        now_ms: u64,
        delay_ms: u64,
    ) -> RearmDecision {
        self.rearm_inner(session_id, now_ms, delay_ms, None)
    }

    /// [`Self::rearm_after_interruption`] bound to loop incarnation
    /// `instance` (see [`Self::rearm_after_busy_for`]).
    #[must_use]
    pub fn rearm_after_interruption_for(
        &self,
        session_id: &str,
        now_ms: u64,
        delay_ms: u64,
        instance: u64,
    ) -> RearmDecision {
        self.rearm_inner(session_id, now_ms, delay_ms, Some(instance))
    }

    fn rearm_inner(
        &self,
        session_id: &str,
        now_ms: u64,
        delay_ms: u64,
        expected_instance: Option<u64>,
    ) -> RearmDecision {
        let result = self.store.change(session_id, |slot| {
            match slot.as_ref() {
                Some(s)
                    if s.is_active()
                        && s.pending_tick_wake_ms.is_none()
                        && expected_instance.is_none_or(|i| s.instance == i) =>
                {
                    // Deadline may have passed while the collision played out;
                    // token budget is claim-side only (no live counter here). The
                    // retry wake is projected for the same reason `try_claim_tick`
                    // projects its own: re-arming into a wake past the deadline
                    // would run a full turn out of bounds.
                    let wake = now_ms.saturating_add(delay_ms);
                    let out_of_bounds = pursuit::fires_out_of_bounds(s, wake, now_ms);
                    let deadline_expired = s.deadline_ms.is_some_and(|d| now_ms != 0 && now_ms > d);
                    let iteration_overflow =
                        s.max_iterations.is_some_and(|max| s.iterations_used > max);
                    if deadline_expired || out_of_bounds || iteration_overflow {
                        let bound_at = if out_of_bounds { wake } else { now_ms };
                        let note = pursuit::stop_reason_note(s, 0, bound_at);
                        let stopped = s
                            .clone()
                            .with_status(LoopStatus::Stopped)
                            .with_stop_reason(Some(note.clone()));
                        *slot = Some(stopped);
                        return RearmDecision::Exhausted { note };
                    }
                    let rearmed = s.clone().with_pending_tick(Some(wake));
                    *slot = Some(rearmed);
                    RearmDecision::Retry {
                        delay_ms,
                        wake_ms: wake,
                    }
                }
                _ => RearmDecision::Drop,
            }
        });
        log_store_failure(result, RearmDecision::Drop)
    }

    /// Atomically commit a tool-side field update (caps / prompt / cadence /
    /// `next_wake`) to an Active loop under ONE lock guard, so it can never
    /// clobber the `pending_tick_wake_ms` a concurrent `confirm_fire` /
    /// `rearm_after_busy` mutated between the tool's read and this write.
    ///
    /// The `loop` tool computes `next` from a `get` snapshot that may be stale
    /// by the time it writes back — during a user turn the loop's next tick is
    /// sleeping with a pending marker, and if that tick fires (or re-arms after
    /// an AgentBusy) in the tool's read→write gap, a plain `put` would restore
    /// the tool's stale pending and strand the loop: a resurrected past marker
    /// blocks the next `try_claim_tick` until the 60s stale grace elapses. This
    /// method re-reads the LIVE pending here and keeps it, so the tick pipeline
    /// stays the single owner of that field (the documented invariant: never
    /// `put` a hand-carried pending). `reschedule` = the update re-paced or
    /// re-targeted the loop, so the in-flight tick is superseded — clear the
    /// marker (its `confirm_fire` then mismatches and skips) and this run's
    /// completion re-claims a fresh tick from the updated state.
    ///
    /// `iterations_used` and every other field are taken from `next`: they are
    /// not concurrently mutated during a user turn (the counter only bumps in
    /// `try_claim_tick`, which the completion hook runs AFTER the turn, never
    /// interleaved with an in-turn tool call). Returns `false` — a no-op — if
    /// the loop vanished or was stopped since the tool's read (a concurrent
    /// stop won the race); the caller reports that honestly.
    ///
    /// `status` and `stop_reason` are taken from the LIVE row for the same
    /// reason `pending_tick_wake_ms` is: they belong to the lifecycle pipeline
    /// ([`Self::transition`] / [`Self::try_claim_tick`]), not to a field update.
    /// A paused loop IS updatable — re-pacing while quiet is what pause is for —
    /// so without this guard a snapshot read while the loop was `Active`, racing
    /// a concurrent `pause`, would write its stale `Active` back and silently
    /// un-pause the loop.
    #[must_use]
    pub fn commit_field_update(&self, next: LoopState, reschedule: bool) -> bool {
        log_store_failure(
            self.commit_field_update_inner(next, reschedule, None),
            false,
        )
    }

    pub(crate) fn commit_field_update_at_revision(
        &self,
        next: LoopState,
        reschedule: bool,
        revision: u64,
    ) -> Result<bool> {
        self.commit_field_update_inner(next, reschedule, Some(revision))
    }

    fn commit_field_update_inner(
        &self,
        next: LoopState,
        reschedule: bool,
        expected_revision: Option<u64>,
    ) -> Result<bool> {
        let session_id = next.session_id.clone();
        let update = |slot: &mut Option<LoopState>| {
            match slot.as_ref() {
                Some(live) if live.is_adjustable() && live.instance == next.instance => {
                    let pending = if reschedule {
                        None
                    } else {
                        live.pending_tick_wake_ms
                    };
                    let (status, stop_reason) = (live.status, live.stop_reason.clone());
                    // Owner/scope attribution (P1 data isolation) is stamped once
                    // at creation and never re-derived from a tool snapshot —
                    // same ownership rule as `status`/`stop_reason` above.
                    let (owner_user_id, scope_id) =
                        (live.owner_user_id.clone(), live.scope_id.clone());
                    // The creator's telecom origin is likewise creation-owned.
                    let telecom_origin = live.telecom_origin.clone();
                    // ...and so is the incarnation identity: a tool snapshot
                    // (possibly of a replaced loop) must never re-label the live row.
                    let instance = live.instance;
                    // A reschedule discards a still-sleeping tick the same way
                    // `transition` does, so it owes the same refund. `next` carries
                    // the tool's snapshot of `iterations_used`, which is not
                    // concurrently mutated during a user turn.
                    let mut next = if reschedule && live.pending_tick_wake_ms.is_some() {
                        next.refund_iteration()
                    } else {
                        next
                    };
                    next.owner_user_id = owner_user_id;
                    next.scope_id = scope_id;
                    next.telecom_origin = telecom_origin;
                    next.instance = instance;
                    if reschedule && next.creator_principal.is_some() {
                        let same_sources = next.task_watch == live.task_watch
                            && next.process_watch == live.process_watch
                            && next.workflow_watch == live.workflow_watch
                            && next.batch_watch == live.batch_watch;
                        invalidate_wakes(&mut next, same_sources);
                    }
                    // Honest accounting: `is_adjustable` accepts an Active loop that
                    // has already hit the iteration cap (Active means "the hook will
                    // look at it", not "the hook will fire it"). Without this, a
                    // `loop(action='update', max_iterations=10)` on a 5/5 Active
                    // loop silently succeeds and the next claim Exhausted-stops it
                    // anyway — the user reported a change that never ran. Pass 0 for
                    // `tokens_now` and `now_ms`: only the iteration-cap arm of
                    // `exhausted` fires without inputs, and that is the case the
                    // caller here actually has visibility into (deadline/budget
                    // exhaustion is the hook's own stop path).
                    if pursuit::exhausted(&next, 0, 0) {
                        return false;
                    }
                    *slot = Some(
                        next.with_status(status)
                            .with_stop_reason(stop_reason)
                            .with_pending_tick(pending),
                    );
                    true
                }
                _ => false,
            }
        };
        match expected_revision {
            Some(revision) => self
                .store
                .change_at_revision(&session_id, Some(revision), update)
                .map(|updated| updated.unwrap_or(false)),
            None => self.store.change(&session_id, update),
        }
    }

    /// Fire-time gate for a woken tick: proceed only if the loop is still
    /// Active and this tick is still the one on the books (`wake_ms` matches
    /// the pending marker), clearing the marker in the same lock guard. A
    /// `false` means the tick was superseded — the user stopped the loop or
    /// started a new one during the delay — and must NOT execute (the ghost
    /// tick this kills used to burn a full stale LLM turn).
    ///
    /// **Unbound** (matches the wake marker only); a tick that will execute
    /// with a captured creator origin must use [`Self::confirm_fire_for`].
    #[must_use]
    pub fn confirm_fire(&self, session_id: &str, wake_ms: u64) -> bool {
        self.confirm_fire_inner(session_id, wake_ms, None)
    }

    /// [`Self::confirm_fire`] for the tick claimed on loop incarnation
    /// `instance`: also requires the live loop to be that incarnation, so a
    /// replacement can never be fired as the loop (and with the origin) the
    /// tick was claimed for, whatever its wake marker happens to be.
    #[must_use]
    pub fn confirm_fire_for(&self, session_id: &str, wake_ms: u64, instance: u64) -> bool {
        self.confirm_fire_inner(session_id, wake_ms, Some(instance))
    }

    fn confirm_fire_inner(
        &self,
        session_id: &str,
        wake_ms: u64,
        expected_instance: Option<u64>,
    ) -> bool {
        let result = self.store.change(session_id, |slot| match slot.as_ref() {
            Some(s)
                if s.is_active()
                    && s.pending_tick_wake_ms == Some(wake_ms)
                    && expected_instance.is_none_or(|i| s.instance == i) =>
            {
                let cleared = s.clone().with_pending_tick(None);
                *slot = Some(cleared);
                true
            }
            _ => false,
        });
        log_store_failure(result, false)
    }
}

fn transition_row(
    current: &mut Option<LoopState>,
    expected_instance: Option<u64>,
    to: LoopStatus,
    reason: Option<String>,
) -> TransitionOutcome {
    let Some(live) = current.as_ref() else {
        return TransitionOutcome::Missing;
    };
    let from = live.status;
    let legal = matches!(
        (from, to),
        (LoopStatus::Active, LoopStatus::Paused | LoopStatus::Stopped)
            | (LoopStatus::Paused, LoopStatus::Active | LoopStatus::Stopped)
    );
    if !legal || expected_instance.is_some_and(|instance| live.instance != instance) {
        return TransitionOutcome::Refused { current: from };
    }
    let mut next = if to == LoopStatus::Active {
        live.clone()
    } else {
        let mut next = refund_sleeping_tick(live.clone());
        invalidate_wakes(&mut next, to == LoopStatus::Paused);
        next
    }
    .with_status(to);
    if next.creator_principal.is_some() {
        match to {
            LoopStatus::Active => {
                let now = crate::session::events::now_ms() as u64;
                if !matches!(next.cadence, Cadence::ModelPaced { .. })
                    || next.next_wake_ms.is_none_or(|due| due <= now)
                {
                    next.next_wake_ms =
                        schedule::next_after(&next.cadence, next.created_at_ms, now);
                }
            }
            LoopStatus::Paused => {}
            LoopStatus::Stopped => next.next_wake_ms = None,
        }
    }
    next.stop_reason = if to == LoopStatus::Active {
        None
    } else {
        reason
    };
    *current = Some(next);
    TransitionOutcome::Applied { from }
}

fn withdraw_pending(state: LoopState) -> LoopState {
    let mut next = refund_sleeping_tick(state);
    invalidate_wakes(&mut next, false);
    next
}

fn refund_sleeping_tick(state: LoopState) -> LoopState {
    let state = if state.is_active() && state.pending_tick_wake_ms.is_some() {
        state.refund_iteration()
    } else {
        state
    };
    state.with_pending_tick(None)
}

fn invalidate_wakes(state: &mut LoopState, preserve_events: bool) {
    let pending = state
        .wakeup
        .as_ref()
        .is_some_and(|wake| wake.admitted_at_ms.is_none())
        .then(|| state.wakeup.take())
        .flatten();
    let deferred = state.deferred_wake.take();
    if preserve_events {
        for reason in pending
            .into_iter()
            .chain(deferred)
            .flat_map(|wake| wake.reasons)
        {
            if !matches!(reason, wakeups::WakeReason::Schedule { .. }) {
                wakeups::record(state, reason);
            }
        }
    }
}

fn log_store_failure<T>(result: Result<T>, fallback: T) -> T {
    match result {
        Ok(value) => value,
        Err(error) => {
            tracing::error!(%error, "loop storage operation failed");
            fallback
        }
    }
}

/// Process-global registry. Initialized once at daemon boot
/// (`constructor.rs`); `None` until then so tests / early-boot read as "no
/// loop subsystem" and the continuation hook stays dormant.
///
/// `ConsumerDecides`, with the sharpest reader worth naming: `execute.rs`'s
/// loop continuation does `crate::looping::global().is_some_and(|reg|
/// reg.confirm_fire(..))`, so an uninstalled registry makes `confirmed` false
/// and the tick is dropped with the log line *"loop: tick superseded during its
/// delay (loop stopped or replaced)"* — a confident explanation of something
/// that did not happen. The other ten readers each choose differently.
static GLOBAL: CapabilitySlot<Arc<LoopRegistry>> =
    CapabilitySlot::new("looping/registry", MissingSemantics::ConsumerDecides);

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn global_slot() -> &'static dyn SlotStatus {
    &GLOBAL
}

/// Install the global registry at boot. Idempotent.
pub fn init_global(registry: Arc<LoopRegistry>) {
    let _ = GLOBAL.install(registry);
}

/// Read the global registry, if initialized.
#[must_use]
pub fn global() -> Option<Arc<LoopRegistry>> {
    GLOBAL.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::looping::types::{Cadence, LoopState, LoopStatus};

    fn st(sess: &str) -> LoopState {
        LoopState::new(sess, "p", Cadence::Fixed { interval_ms: 1000 }, 0)
    }

    #[test]
    fn durable_registry_reloads_state_and_fences_a_replaced_instance() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("loops.db");
        let reg = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        let original = reg.try_put(st("session"), None).unwrap().unwrap();
        assert!(reg.confirm_fire_for("session", 500, original.state.instance) == false);
        drop(reg);

        let reg = LoopRegistry::with_store(LoopStore::open(&path).unwrap()).unwrap();
        let observed = reg.read("session").unwrap().unwrap();
        assert_eq!(observed, original);
        let replacement = reg
            .try_put(st("session"), Some(original.revision))
            .unwrap()
            .unwrap();
        assert!(replacement.revision > original.revision);
        assert_ne!(replacement.state.instance, original.state.instance);
        assert!(reg
            .try_put(st("session"), Some(original.revision))
            .unwrap()
            .is_none());
        assert_eq!(reg.read("session").unwrap(), Some(replacement));
    }

    #[test]
    fn put_then_get_returns_state() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        assert_eq!(reg.get("a").unwrap().session_id, "a");
        assert!(reg.get("missing").is_none());
    }

    #[test]
    fn put_overwrites_same_session() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        reg.put(st("a").spent_iteration());
        assert_eq!(reg.get("a").unwrap().iterations_used, 1);
    }

    #[test]
    fn claim_refuses_a_tick_whose_wake_would_land_past_the_deadline() {
        // `interval='2h', timeout_minutes=1`: no tick can run in-bounds, and
        // the deadline is the ONLY bound (start drops the default tick cap
        // when a deadline is present). Before the projection this claimed a
        // tick that executed 119 minutes past the user's limit.
        let reg = LoopRegistry::default();
        reg.put(
            LoopState::new(
                "a",
                "p",
                Cadence::Fixed {
                    interval_ms: 7_200_000,
                },
                0,
            )
            .with_deadline_ms(Some(60_000)),
        );
        match reg.try_claim_tick("a", None, 1_000) {
            TickDecision::Exhausted { note } => {
                assert!(note.contains("time limit"), "{note}");
            }
            other => panic!("expected Exhausted, got {other:?}"),
        }
        assert_eq!(reg.get("a").unwrap().status, LoopStatus::Stopped);
        assert!(
            reg.get("a").unwrap().pending_tick_wake_ms.is_none(),
            "a refused claim must not leave a pending marker"
        );
    }

    #[test]
    fn claim_still_fires_when_the_wake_lands_inside_the_deadline() {
        // Guard against over-refusal: 10m cadence, 25m window → the wake at
        // 10m is in-bounds and must fire.
        let reg = LoopRegistry::default();
        reg.put(
            LoopState::new(
                "a",
                "p",
                Cadence::Fixed {
                    interval_ms: 600_000,
                },
                0,
            )
            .with_deadline_ms(Some(1_500_000)),
        );
        assert!(matches!(
            reg.try_claim_tick("a", None, 0),
            TickDecision::Fire { .. }
        ));
        // …and the claim at 20m, whose wake would be 30m, refuses.
        let reg2 = LoopRegistry::default();
        reg2.put(
            LoopState::new(
                "a",
                "p",
                Cadence::Fixed {
                    interval_ms: 600_000,
                },
                0,
            )
            .with_deadline_ms(Some(1_500_000)),
        );
        assert!(matches!(
            reg2.try_claim_tick("a", None, 1_200_000),
            TickDecision::Exhausted { .. }
        ));
    }

    #[test]
    fn clock_unavailable_still_fails_open_on_the_projection() {
        let reg = LoopRegistry::default();
        reg.put(st("a").with_deadline_ms(Some(60_000)));
        assert!(
            matches!(reg.try_claim_tick("a", None, 0), TickDecision::Fire { .. }),
            "now_ms == 0 means clock unavailable — never trip on it"
        );
    }

    #[test]
    fn token_budget_still_outranks_the_deadline_projection_in_the_note() {
        // Both bind at once: the note must name the token budget, matching
        // `stop_reason_note`'s documented priority order.
        let reg = LoopRegistry::default();
        reg.put(
            LoopState::new(
                "a",
                "p",
                Cadence::Fixed {
                    interval_ms: 7_200_000,
                },
                0,
            )
            .with_deadline_ms(Some(60_000))
            .with_token_budget(Some(100))
            .with_baseline(1_000),
        );
        match reg.try_claim_tick("a", Some(5_000), 1_000) {
            TickDecision::Exhausted { note } => assert!(note.contains("token budget"), "{note}"),
            other => panic!("expected Exhausted, got {other:?}"),
        }
    }

    #[test]
    fn rearm_refuses_a_retry_whose_wake_crosses_the_deadline() {
        let reg = LoopRegistry::default();
        // Deadline 10s away; the busy retry is +30s, so it lands out of bounds.
        reg.put(st("a").with_deadline_ms(Some(11_000)));
        match reg.rearm_after_busy("a", 1_000) {
            RearmDecision::Exhausted { note } => assert!(note.contains("time limit"), "{note}"),
            other => panic!("expected Exhausted, got {other:?}"),
        }
        assert_eq!(reg.get("a").unwrap().status, LoopStatus::Stopped);
        // A deadline comfortably past the retry still re-arms.
        let reg2 = LoopRegistry::default();
        reg2.put(st("b").with_deadline_ms(Some(600_000)));
        assert!(matches!(
            reg2.rearm_after_busy("b", 1_000),
            RearmDecision::Retry { .. }
        ));
    }

    #[test]
    fn superseding_a_sleeping_tick_refunds_its_claim() {
        // Claim bumps to 1 and stamps a pending marker; pausing retires that
        // tick before it ever ran, so the count must go back to 0. Without the
        // refund, five re-paces of a max_iterations=5 loop reported "5/5" and
        // stopped at the cap having executed nothing.
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        assert!(matches!(
            reg.try_claim_tick("a", None, 1_000),
            TickDecision::Fire { .. }
        ));
        assert_eq!(reg.get("a").unwrap().iterations_used, 1);
        reg.transition("a", LoopStatus::Paused, Some("held".into()));
        assert_eq!(
            reg.get("a").unwrap().iterations_used,
            0,
            "a tick that never ran must not consume the cap"
        );

        // A reschedule discards the sleeping tick the same way.
        let reg2 = LoopRegistry::default();
        reg2.put(st("b"));
        assert!(matches!(
            reg2.try_claim_tick("b", None, 1_000),
            TickDecision::Fire { .. }
        ));
        let snapshot = reg2.get("b").unwrap();
        assert!(reg2.commit_field_update(snapshot, true));
        assert_eq!(reg2.get("b").unwrap().iterations_used, 0);
    }

    #[test]
    fn a_tick_that_actually_fired_keeps_its_claim() {
        // Once `confirm_fire` clears the marker the tick IS running; stopping
        // mid-flight must not hand its budget back.
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        let TickDecision::Fire { wake_ms, .. } = reg.try_claim_tick("a", None, 1_000) else {
            panic!("expected Fire");
        };
        assert!(reg.confirm_fire("a", wake_ms));
        reg.transition("a", LoopStatus::Stopped, Some("done".into()));
        assert_eq!(reg.get("a").unwrap().iterations_used, 1);
    }

    #[test]
    fn list_all_returns_every_session_regardless_of_status() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        reg.put(st("b").with_status(LoopStatus::Stopped));
        reg.put(st("c"));
        let all = reg.list_all();
        assert_eq!(
            all.len(),
            3,
            "one row per session, active and stopped alike"
        );
        let ids: std::collections::HashSet<_> = all.iter().map(|l| l.session_id.as_str()).collect();
        assert!(ids.contains("a") && ids.contains("b") && ids.contains("c"));
        assert!(
            LoopRegistry::default().list_all().is_empty(),
            "empty registry"
        );
    }

    #[test]
    fn get_active_filters_stopped() {
        let reg = LoopRegistry::default();
        reg.put(st("a").with_status(LoopStatus::Stopped));
        assert!(reg.get("a").is_some(), "get returns regardless of status");
        assert!(reg.get_active("a").is_none(), "get_active skips Stopped");
    }

    #[test]
    fn claim_fires_and_stamps_pending_wake() {
        let reg = LoopRegistry::default();
        reg.put(st("a")); // Fixed 1000ms cadence
        let d = reg.try_claim_tick("a", None, 5_000);
        let TickDecision::Fire {
            delay_ms, wake_ms, ..
        } = d
        else {
            panic!("expected Fire, got {d:?}");
        };
        assert_eq!(delay_ms, 1_000);
        assert_eq!(wake_ms, 6_000);
        let s = reg.get("a").unwrap();
        assert_eq!(s.iterations_used, 1, "bumped before the tick runs");
        assert_eq!(s.pending_tick_wake_ms, Some(6_000));
    }

    #[test]
    fn claim_while_tick_in_flight_is_idle() {
        // The fan-out gate: a user turn completing while a tick sleeps must
        // NOT enqueue a second chain.
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        assert!(matches!(
            reg.try_claim_tick("a", None, 5_000),
            TickDecision::Fire { .. }
        ));
        assert_eq!(reg.try_claim_tick("a", None, 5_500), TickDecision::Idle);
        assert_eq!(
            reg.get("a").unwrap().iterations_used,
            1,
            "skipped claim must not burn a tick"
        );
    }

    #[test]
    fn stale_pending_tick_is_reclaimed() {
        // A pending marker long past its wake (dead task) must not stall the
        // loop forever.
        let reg = LoopRegistry::default();
        reg.put(st("a").with_pending_tick(Some(6_000)));
        let past_grace = 6_000 + PENDING_TICK_STALE_GRACE_MS + 1;
        assert!(matches!(
            reg.try_claim_tick("a", None, past_grace),
            TickDecision::Fire { .. }
        ));
    }

    #[test]
    fn claim_on_exhausted_loop_stops_with_reason() {
        let reg = LoopRegistry::default();
        reg.put(st("a").with_max_iterations(Some(1)).spent_iteration());
        let d = reg.try_claim_tick("a", None, 5_000);
        assert!(matches!(&d, TickDecision::Exhausted { note } if note.contains("iteration")));
        let s = reg.get("a").unwrap();
        assert!(!s.is_active());
        assert!(s.stop_reason.is_some());
    }

    #[test]
    fn claim_seeds_token_baseline_once() {
        let reg = LoopRegistry::default();
        reg.put(st("a").with_token_budget(Some(500)));
        // First claim with a live total seeds the baseline (0 spent → fires).
        assert!(matches!(
            reg.try_claim_tick("a", Some(10_000), 5_000),
            TickDecision::Fire { .. }
        ));
        let s = reg.get("a").unwrap();
        assert!(s.baseline_captured);
        assert_eq!(s.tokens_at_start, 10_000);
        // Over budget on a later claim → Exhausted with the budget note.
        reg.put(s.with_pending_tick(None));
        let d = reg.try_claim_tick("a", Some(10_600), 6_000);
        assert!(matches!(&d, TickDecision::Exhausted { note } if note.contains("token budget")));
    }

    #[test]
    fn rearm_after_busy_restamps_pending_without_iteration_bump() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        let TickDecision::Fire { wake_ms, .. } = reg.try_claim_tick("a", None, 5_000) else {
            panic!("expected Fire");
        };
        assert!(reg.confirm_fire("a", wake_ms), "tick fires");
        let ticks_before = reg.get("a").unwrap().iterations_used;
        // AgentBusy at fire time → re-arm the same tick with a retry delay.
        let RearmDecision::Retry {
            delay_ms: delay,
            wake_ms: wake,
        } = reg.rearm_after_busy("a", 7_000)
        else {
            panic!("expected re-arm");
        };
        assert_eq!(wake, 7_000 + delay);
        let s = reg.get("a").unwrap();
        assert_eq!(s.pending_tick_wake_ms, Some(wake));
        assert_eq!(
            s.iterations_used, ticks_before,
            "retry must not burn a tick"
        );
        // While the retry is pending, neither a second re-arm nor a fresh
        // claim may double-schedule.
        assert!(matches!(
            reg.rearm_after_busy("a", 7_100),
            RearmDecision::Drop
        ));
        assert_eq!(reg.try_claim_tick("a", None, 7_100), TickDecision::Idle);
        // The retry confirms and fires like any tick.
        assert!(reg.confirm_fire("a", wake));
    }

    #[test]
    fn rearm_after_busy_refuses_stopped_and_stops_past_deadline() {
        let reg = LoopRegistry::default();
        reg.put(st("stopped").with_status(LoopStatus::Stopped));
        assert!(matches!(
            reg.rearm_after_busy("stopped", 5_000),
            RearmDecision::Drop
        ));
        // Deadline passed during the collision → stop with the real reason
        // instead of re-arming a tick that could only fire out of bounds. The
        // cap-trip now surfaces as Exhausted so the caller notifies + cleans up.
        reg.put(st("late").with_deadline_ms(Some(4_000)));
        assert!(matches!(
            reg.rearm_after_busy("late", 5_000),
            RearmDecision::Exhausted { .. }
        ));
        let s = reg.get("late").unwrap();
        assert!(!s.is_active());
        assert!(s.stop_reason.as_deref().unwrap_or("").contains("time"));
    }

    #[test]
    fn commit_field_update_preserves_live_pending_not_stale() {
        // The race the atomic commit exists to close: the tool read a snapshot
        // carrying pending=100, computed a cap change, but a tick fired+re-armed
        // meanwhile so the LIVE pending is now 200. A plain put would restore
        // the stale 100 and stall the loop; commit must keep the live 200.
        let reg = LoopRegistry::default();
        reg.put(st("a").with_pending_tick(Some(100)));
        // The tool's snapshot has to carry the LIVE row's incarnation: the
        // commit refuses a snapshot of a replaced loop. Take the snapshot
        // from the live row (same instance), not from a fresh `st()`.
        let stale_next = reg
            .get("a")
            .unwrap()
            .with_max_iterations(Some(9))
            .with_pending_tick(Some(100));
        // Simulate the concurrent tick pipeline moving pending to 200.
        reg.put(reg.get("a").unwrap().with_pending_tick(Some(200)));
        assert!(
            reg.commit_field_update(stale_next, false),
            "active → commits"
        );
        let s = reg.get("a").unwrap();
        assert_eq!(s.max_iterations, Some(9), "cap change applied");
        assert_eq!(
            s.pending_tick_wake_ms,
            Some(200),
            "live pending preserved, stale clobber avoided"
        );
    }

    #[test]
    fn commit_field_update_reschedule_clears_pending() {
        // A re-pace / re-target supersedes the in-flight tick: pending cleared
        // regardless of what the live marker was, so confirm_fire mismatches.
        let reg = LoopRegistry::default();
        reg.put(st("a").with_pending_tick(Some(200)));
        let next = reg.get("a").unwrap().with_cadence(Cadence::Fixed {
            interval_ms: 120_000,
        });
        assert!(reg.commit_field_update(next, true));
        assert!(reg.get("a").unwrap().pending_tick_wake_ms.is_none());
    }

    #[test]
    fn commit_field_update_refuses_stopped_or_missing_loop() {
        // Lost the race to a concurrent stop / cap-exhaustion → no-op false,
        // so the tool reports the update did not land instead of lying.
        let reg = LoopRegistry::default();
        reg.put(st("a").with_status(LoopStatus::Stopped));
        assert!(!reg.commit_field_update(st("a").with_max_iterations(Some(5)), false));
        assert!(
            !reg.commit_field_update(st("gone").with_max_iterations(Some(5)), false),
            "no loop for this session → false"
        );
    }

    #[test]
    fn commit_field_update_never_clobbers_owner_scope() {
        // Mirrors `commit_field_update_preserves_live_pending_not_stale`: a
        // tool-side field update built from a bare `st()` snapshot (no owner
        // stamped) must not roll back the owner/scope recorded at creation.
        let reg = LoopRegistry::default();
        let attr = crate::scope::ScopeAttribution::personal("u-alice");
        reg.put(st("a").with_owner_scope(Some(&attr)));
        // The snapshot carries the live row's incarnation but NO owner scope
        // (the tool never re-stamps one) — the commit must not roll the
        // creation-time owner back.
        let next = reg
            .get("a")
            .unwrap()
            .with_owner_scope(None)
            .with_max_iterations(Some(9));
        assert!(reg.commit_field_update(next, false));
        let s = reg.get("a").unwrap();
        assert_eq!(s.max_iterations, Some(9), "cap change applied");
        assert_eq!(s.owner_user_id.as_deref(), Some("u-alice"));
        assert_eq!(s.scope_id.as_deref(), Some("personal:u-alice"));
    }

    #[test]
    fn commit_field_update_never_clobbers_the_telecom_origin() {
        // A tool-side field update is built from a snapshot that never carries
        // the creator's origin; it must neither drop it nor let the updating
        // run's (possibly different) context replace it.
        let ctx = crate::gateway::telecom::run_origin::sample_public_context("b-1");
        let reg = LoopRegistry::default();
        reg.put(st("a").with_telecom_origin(Some(ctx.clone())));
        // The snapshot carries the live incarnation but no origin — the
        // creator's origin is creation-owned.
        let next = reg
            .get("a")
            .unwrap()
            .with_telecom_origin(None)
            .with_max_iterations(Some(9));
        assert!(reg.commit_field_update(next, true));
        assert_eq!(reg.get("a").unwrap().telecom_origin, Some(ctx.clone()));

        // And an ordinary loop is not promoted by an update built from a
        // snapshot that claims one.
        reg.put(st("b"));
        let forged = reg
            .get("b")
            .unwrap()
            .with_max_iterations(Some(3))
            .with_telecom_origin(Some(ctx));
        assert!(reg.commit_field_update(forged, false));
        assert_eq!(reg.get("b").unwrap().telecom_origin, None);
    }

    #[test]
    fn pause_then_resume_keeps_the_telecom_origin() {
        let ctx = crate::gateway::telecom::run_origin::sample_public_context("b-1");
        let reg = LoopRegistry::default();
        reg.put(st("a").with_telecom_origin(Some(ctx.clone())));
        reg.transition("a", LoopStatus::Paused, Some("user".into()));
        reg.transition("a", LoopStatus::Active, None);
        assert_eq!(reg.get("a").unwrap().telecom_origin, Some(ctx));
    }

    #[test]
    fn a_restarted_loop_under_none_replaces_the_old_origin() {
        let ctx = crate::gateway::telecom::run_origin::sample_public_context("b-1");
        let reg = LoopRegistry::default();
        reg.put(st("a").with_telecom_origin(Some(ctx)));
        reg.put(st("a")); // `put` overwrites the whole session entry
        assert_eq!(reg.get("a").unwrap().telecom_origin, None);
    }

    #[test]
    fn pause_all_owned_by_pauses_exactly_that_users_loops() {
        let reg = LoopRegistry::default();
        let alice = crate::scope::ScopeAttribution::personal("u-alice");
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        reg.put(st("s-alice-1").with_owner_scope(Some(&alice)));
        reg.put(st("s-alice-2").with_owner_scope(Some(&alice)));
        reg.put(st("s-bob").with_owner_scope(Some(&bob)));
        // A legacy (pre-P1) loop: owner_user_id is None, never alice's.
        reg.put(st("s-legacy"));

        let count = reg.pause_all_owned_by("u-alice");
        assert_eq!(count, 2, "only alice's two loops are paused");

        assert_eq!(reg.get("s-alice-1").unwrap().status, LoopStatus::Paused);
        assert_eq!(reg.get("s-alice-2").unwrap().status, LoopStatus::Paused);
        assert_eq!(
            reg.get("s-bob").unwrap().status,
            LoopStatus::Active,
            "bob's loop must be untouched"
        );
        assert_eq!(
            reg.get("s-legacy").unwrap().status,
            LoopStatus::Active,
            "legacy None-owner rows belong to the platform owner, not alice — untouched"
        );
    }

    /// The deliberate asymmetry, pinned with two explicit numbers rather than
    /// with an equality: a loop alice owns but has already stopped is
    /// 0-changed to the freeze and still hers in the dossier.
    #[test]
    fn count_owned_by_counts_what_she_owns_not_what_a_freeze_would_change() {
        let reg = LoopRegistry::default();
        let alice = crate::scope::ScopeAttribution::personal("u-alice");
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        reg.put(st("s-alice-active").with_owner_scope(Some(&alice)));
        reg.put(
            st("s-alice-stopped")
                .with_owner_scope(Some(&alice))
                .with_status(LoopStatus::Stopped),
        );
        reg.put(st("s-bob").with_owner_scope(Some(&bob)));
        reg.put(st("s-legacy"));

        assert_eq!(
            reg.count_owned_by("u-alice"),
            2,
            "the read counts what she OWNS, the stopped loop included"
        );
        assert_eq!(
            reg.pause_all_owned_by("u-alice"),
            1,
            "the freeze reports only what it CHANGED — the stopped loop is 0-changed"
        );
        assert_eq!(
            reg.count_owned_by("u-nobody"),
            0,
            "an unstamped loop appears in no principal's dossier"
        );
    }

    #[test]
    fn pause_all_owned_by_is_a_no_op_for_a_user_with_no_loops() {
        let reg = LoopRegistry::default();
        let bob = crate::scope::ScopeAttribution::personal("u-bob");
        reg.put(st("s-bob").with_owner_scope(Some(&bob)));
        assert_eq!(reg.pause_all_owned_by("u-alice"), 0);
        assert_eq!(reg.get("s-bob").unwrap().status, LoopStatus::Active);
    }

    #[test]
    fn transition_enforces_the_legality_matrix() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        // Active → Paused → Active → Stopped is the legal round trip.
        assert_eq!(
            reg.transition("a", LoopStatus::Paused, Some("user".into())),
            TransitionOutcome::Applied {
                from: LoopStatus::Active
            }
        );
        assert_eq!(reg.get("a").unwrap().stop_reason.as_deref(), Some("user"));
        assert_eq!(
            reg.transition("a", LoopStatus::Active, None),
            TransitionOutcome::Applied {
                from: LoopStatus::Paused
            }
        );
        assert!(
            reg.get("a").unwrap().stop_reason.is_none(),
            "resuming clears the why-it-is-not-ticking note"
        );
        assert!(matches!(
            reg.transition("a", LoopStatus::Stopped, Some("done".into())),
            TransitionOutcome::Applied { .. }
        ));
        // Stopped is terminal: neither resume nor pause may resurrect it, and a
        // second stop is a reportable no-op rather than a silent success.
        for to in [LoopStatus::Active, LoopStatus::Paused, LoopStatus::Stopped] {
            assert_eq!(
                reg.transition("a", to, None),
                TransitionOutcome::Refused {
                    current: LoopStatus::Stopped
                },
                "{to:?} out of Stopped must be refused"
            );
        }
        assert_eq!(
            reg.get("a").unwrap().stop_reason.as_deref(),
            Some("done"),
            "a refused move must not overwrite the real stop reason"
        );
        assert_eq!(
            reg.transition("gone", LoopStatus::Stopped, None),
            TransitionOutcome::Missing
        );
    }

    #[test]
    fn pause_retires_the_in_flight_tick_so_resume_is_immediate() {
        // The dead-zone bug this guards: a loop paused early in a long cadence
        // keeps a far-future pending marker, and `try_claim_tick` would answer
        // Idle until 60s past THAT wake — ~56 minutes of silence after resume on
        // an hourly loop. Leaving Active must clear the marker.
        let reg = LoopRegistry::default();
        reg.put(LoopState::new(
            "a",
            "p",
            Cadence::Fixed {
                interval_ms: 3_600_000,
            },
            0,
        ));
        let TickDecision::Fire { wake_ms, .. } = reg.try_claim_tick("a", None, 1_000) else {
            panic!("expected Fire");
        };
        assert!(reg.get("a").unwrap().pending_tick_wake_ms.is_some());

        assert!(matches!(
            reg.transition("a", LoopStatus::Paused, None),
            TransitionOutcome::Applied { .. }
        ));
        assert!(reg.get("a").unwrap().pending_tick_wake_ms.is_none());
        // The tick still sleeping out its hour must not execute on wake.
        assert!(
            !reg.confirm_fire("a", wake_ms),
            "paused loop kills its tick"
        );
        // While paused, the hook sees nothing to do.
        assert_eq!(reg.try_claim_tick("a", None, 2_000), TickDecision::Idle);
        assert!(reg.get_active("a").is_none());

        // Resume, and the very next completed run claims a fresh tick — no wait
        // for the retired wake or the stale grace.
        assert!(matches!(
            reg.transition("a", LoopStatus::Active, None),
            TransitionOutcome::Applied { .. }
        ));
        assert!(matches!(
            reg.try_claim_tick("a", None, 2_000),
            TickDecision::Fire { .. }
        ));
    }

    #[test]
    fn stop_all_quiets_every_session_and_reports_only_real_stops() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        reg.put(st("b").with_status(LoopStatus::Paused));
        reg.put(
            st("c")
                .with_status(LoopStatus::Stopped)
                .with_stop_reason(Some("earlier cap".into())),
        );
        let mut stopped = reg.stop_all("Stopped by kill switch.");
        stopped.sort();
        assert_eq!(
            stopped,
            vec!["a".to_string(), "b".to_string()],
            "already-stopped loops are not re-reported"
        );
        for s in ["a", "b"] {
            let l = reg.get(s).unwrap();
            assert!(!l.is_active() && !l.is_paused());
            assert_eq!(l.stop_reason.as_deref(), Some("Stopped by kill switch."));
            assert!(l.pending_tick_wake_ms.is_none());
        }
        assert_eq!(
            reg.get("c").unwrap().stop_reason.as_deref(),
            Some("earlier cap"),
            "an untouched loop keeps its original reason"
        );
        assert!(LoopRegistry::default().stop_all("x").is_empty());
    }

    /// `transition(_, Stopped, _)` already refunds an unrun tick when leaving
    /// Active with a claimed-but-unfired marker. `stop_all` used to write the
    /// status change directly and silently skip the refund, so a 1-cap loop
    /// hit by a kill switch would land `iterations_used: 1/1` having
    /// executed nothing. Pinned here so the two write paths cannot drift.
    #[test]
    fn stop_all_refunds_iteration_on_active_with_pending_tick() {
        let reg = LoopRegistry::default();
        // Claim a tick on a 1-cap loop — the bump to iterations_used=1
        // happens in `try_claim_tick` (spent_iteration), so the registry now
        // holds Active with pending_tick_wake_ms=Some(…) and iterations_used=1.
        let cap_one = st("a").with_max_iterations(Some(1));
        reg.put(cap_one.clone());
        let _ = reg.try_claim_tick("a", None, 1_000);
        let claimed = reg.get("a").unwrap();
        assert_eq!(claimed.iterations_used, 1);
        assert!(
            claimed.pending_tick_wake_ms.is_some(),
            "claim must stamp the pending marker"
        );

        let stopped = reg.stop_all("kill switch");
        assert_eq!(stopped, vec!["a".to_string()]);
        let after = reg.get("a").unwrap();
        assert_eq!(after.status, LoopStatus::Stopped);
        assert_eq!(
            after.iterations_used, 0,
            "the unrun tick's claim must be refunded, not carried into Stopped"
        );
        assert!(after.pending_tick_wake_ms.is_none());
    }

    /// `try_claim_tick` must match the module-wide fail-open discipline when
    /// the clock is unavailable (`now_ms == 0` sentinel). Today only this
    /// gate fails closed; the bug strands a healthy loop until the next user
    /// input. Pinned here so a future refactor cannot silently flip it back.
    #[test]
    fn try_claim_tick_proceeds_when_clock_unavailable_and_tick_in_flight() {
        let reg = LoopRegistry::default();
        reg.put(st("a").with_max_iterations(Some(3)));
        // Pre-seed an in-flight marker as if a previous claim had been made
        // and the wake is in the future.
        let pre = reg
            .get("a")
            .unwrap()
            .clone()
            .with_pending_tick(Some(1_000_000));
        reg.put(pre);
        // now_ms == 0 means the clock is unavailable. The in-flight gate must
        // fall through, the claim must proceed, and the loop must Fire.
        let decision = reg.try_claim_tick("a", None, 0);
        assert!(
            matches!(decision, TickDecision::Fire { .. }),
            "clock-unavailable must not strand an Active loop: {decision:?}"
        );
    }

    #[test]
    fn commit_field_update_keeps_the_live_lifecycle_state() {
        // A paused loop is updatable (that is what pause is for), but the tool's
        // snapshot may have been taken while it was still Active. Committing the
        // snapshot's status would silently un-pause it.
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        let stale_active_snapshot = reg.get("a").unwrap().with_max_iterations(Some(7));
        assert!(matches!(
            reg.transition("a", LoopStatus::Paused, Some("held".into())),
            TransitionOutcome::Applied { .. }
        ));
        assert!(
            reg.commit_field_update(stale_active_snapshot, false),
            "a paused loop accepts field updates"
        );
        let live = reg.get("a").unwrap();
        assert_eq!(live.max_iterations, Some(7), "the cap change landed");
        assert!(live.is_paused(), "the live pause survived a stale snapshot");
        assert_eq!(live.stop_reason.as_deref(), Some("held"));
    }

    #[test]
    fn confirm_fire_clears_pending_and_gates_supersede() {
        let reg = LoopRegistry::default();
        reg.put(st("a"));
        let TickDecision::Fire { wake_ms, .. } = reg.try_claim_tick("a", None, 5_000) else {
            panic!("expected Fire");
        };
        // Wrong wake (superseded by a stop/start cycle) → refuse.
        assert!(!reg.confirm_fire("a", wake_ms + 1));
        // Matching wake → proceed exactly once.
        assert!(reg.confirm_fire("a", wake_ms));
        assert!(reg.get("a").unwrap().pending_tick_wake_ms.is_none());
        assert!(!reg.confirm_fire("a", wake_ms), "second confirm refused");
        // Stopped during the delay → refuse.
        reg.put(st("b"));
        let TickDecision::Fire { wake_ms: wb, .. } = reg.try_claim_tick("b", None, 5_000) else {
            panic!("expected Fire");
        };
        reg.put(reg.get("b").unwrap().with_status(LoopStatus::Stopped));
        assert!(!reg.confirm_fire("b", wb), "ghost tick must not execute");
    }

    /// The variant is the operator-facing severity of this handle going
    /// missing (`FailsOpen` => Error and a non-zero `aleph doctor`;
    /// `IndistinguishableDefault` / `ConsumerDecides` => Warning;
    /// `FailsClosed` => Info), and it is DERIVED from the consumers named on
    /// the static above. Pinned in the module that owns the handle, because
    /// that is the only place a reclassification and a re-read of those
    /// consumers can be made to happen together — the aggregate figure in
    /// FEATURE_LOCATOR cannot tell a reclassification from a new slot.
    /// `census::every_slot_pins_its_own_missing_semantics` requires this by
    /// slot id.
    #[test]
    fn the_registry_slot_pins_its_missing_semantics() {
        assert_eq!(global_slot().id(), "looping/registry");
        assert!(
            matches!(global_slot().missing(), MissingSemantics::ConsumerDecides),
            "`looping/registry` is classified ConsumerDecides from its consumers; changing that \
             means re-reading them, not re-typing this line"
        );
    }
}
