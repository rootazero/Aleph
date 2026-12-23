//! Goal wait-barrier wake service — the event/boot half of the goal wait
//! barrier (hermes `GoalManager` wait parity, mapped onto Aleph's existing
//! machinery).
//!
//! The barrier itself is model-owned state on the [`crate::goal::Goal`] row
//! (`goal(update, wait_minutes=… | wait_for_task=…)`, R7/R8) and the DEADLINE
//! kind is woken by the claim pipeline WHEN a claim happens:
//! `try_claim_continuation` arms an exact timer through the normal `Fire`
//! machinery at the next `post_run`. What that leaves uncovered — and what
//! this service exists for:
//!
//! 1. **Task barriers** have no wake instant: this service subscribes to the
//!    GlobalBus task-settle events (the same one-line pattern as
//!    `TeamDispatcher::subscribe_task_events`) and wakes any goal parked on
//!    the settling task.
//! 2. **Restarts** kill the sleeping timer task and may swallow a settle
//!    event: `Self::rearm_parked_goals` runs once at boot — re-arming
//!    claimed timers with their remaining delay (the stored pending marker IS
//!    the `confirm_fire` key, so the CAS still holds), claiming never-claimed
//!    timer barriers, and re-checking task barriers against the live
//!    `CoordTaskStore` (fail-open: a vanished task reads as settled, so a
//!    stale barrier can never wedge a pursuit forever — hermes' rule). A
//!    replayed timer whose deadline expired while the daemon was down is
//!    arbitrated (Blocked + origin notice) instead of woken: bypassing the
//!    claim must not also bypass the claim's bounds.
//! 3. **Timer barriers written by a producer that never reaches `post_run`**:
//!    `post_run` is the ONLY thing that turns a timer barrier into an armed
//!    `tokio` sleep, and it runs on the `Ok(response)` arm of a run alone. A
//!    park written from the FAILURE arm (`block_goal_on_failure`'s transient
//!    park) therefore has no waker at all — and the park clears
//!    `pending_continuation_ms`, so no in-flight timer survives it either.
//!    `Self::sweep_once` closes that by treating an elapsed, unclaimed timer
//!    barrier exactly like a settled task barrier. Bounded lateness (one sweep
//!    interval) instead of "until someone happens to type in that session".
//!
//! Identity: a boot/event wake has no completing run to inherit policy
//! metadata from (the deadline path claimed at `post_run` does, and keeps
//! it). It shares `channel_policy::system_continuation_identity` with
//! `ResumeCoordinator::stamp_origin_identity`: a `guest` role floor PLUS the
//! origin channel's `tool_permissions` deny layer when an origin route exists,
//! `unattended` when none does — never fail-open operator, and never bypassing
//! a per-channel tool deny.
//!
//! Lives outside `src/harness/` (R10); holds no judgment — the decision to
//! park and what to do on wake are the model's, carried by the resume prompt
//! (R9).

use std::collections::HashMap;

use tracing::{info, warn};

use super::execute::{spawn_continuation_run, ContinuationKind};
use super::goal_continuation::now_ms;
use super::{ContinuationDeps, UNATTENDED_KEY};
use crate::gateway::agent_instance::{origin_route_from_store, AgentInstance, AgentRegistry};
use crate::gateway::handoff::{desktop_key, restore_turn, AdmittedTurn, HandoffError};
use crate::gateway::session_store::SessionStore;
use crate::goal::{ContinuationDecision, Goal};
use crate::routing::session_key::SessionKey;
use crate::sync_primitives::Arc;
use crate::tasks::coordination::CoordTaskStore;

pub struct GoalWakeService {
    deps: ContinuationDeps,
    /// For the boot recheck of task barriers. `None` → recheck skipped
    /// (fail-open wake instead: with no store the task can never settle).
    coord_store: Option<Arc<dyn CoordTaskStore>>,
    /// For the token budget on wake claims. A wake has no completing run to
    /// read a live total from, so this used to pass `None` and every wake was
    /// budget-unenforced — and the wake service is the ONLY driver a
    /// task-barrier pursuit ever has, so its whole budget could be spent
    /// through this hole. `None` (not injected / read failure) keeps the old
    /// fail-open behavior.
    session_store: Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
}

impl GoalWakeService {
    #[must_use]
    pub fn new(
        deps: ContinuationDeps,
        coord_store: Option<Arc<dyn CoordTaskStore>>,
        session_store: Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
    ) -> Self {
        Self {
            deps,
            coord_store,
            session_store,
        }
    }

    /// Subscribe to task-settle events on the GlobalBus. Call once at boot;
    /// the bus holds the callback (and this service) for the process
    /// lifetime. An event for a task nobody waits on is a cheap no-op scan.
    pub fn subscribe(self: &Arc<Self>) {
        use crate::event::{AlephEvent, EventFilter, EventType, GlobalBus};
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            // The id is a handle, not a guard: this subscription lives for the
            // process, so the id is bound only to say that on purpose.
            let _sub_id = GlobalBus::global()
                .subscribe_async(
                    EventFilter::new(vec![
                        EventType::TeamTaskCompleted,
                        EventType::TeamTaskFailed,
                        EventType::TeamTaskUpdated,
                    ]),
                    move |event| {
                        // Sync callback: extract (task_id, settled cause) and
                        // hand the async work to a task.
                        let settled = match &event.event {
                            AlephEvent::TeamTaskCompleted { task_id, .. } => {
                                Some((task_id.clone(), "completed".to_string()))
                            }
                            AlephEvent::TeamTaskFailed { task_id, .. } => {
                                Some((task_id.clone(), "failed".to_string()))
                            }
                            // `cancelled`/`skipped` are real emitted verbs (the
                            // `_` arm of emit_task_topic). `Unsatisfiable` is
                            // NOT emitted (it is derived at read time, never
                            // stored) — a goal parked on a task that derives
                            // Unsatisfiable is caught by the periodic recheck
                            // (`is_settled()` includes Unsatisfiable), not here.
                            AlephEvent::TeamTaskUpdated {
                                task_id, status, ..
                            } if matches!(status.as_str(), "cancelled" | "skipped") => {
                                Some((task_id.clone(), status.clone()))
                            }
                            _ => None,
                        };
                        if let Some((task_id, status)) = settled {
                            let svc = Arc::clone(&svc);
                            tokio::spawn(async move {
                                svc.wake_task_barriers(&task_id, &status).await;
                            });
                        }
                    },
                )
                .await;
            info!("GoalWakeService subscribed to task settle events (goal wait barriers)");
        });
    }

    /// Wake every goal parked on `task_id`. Cross-session scan is a cheap
    /// full read of the (small) goals table, only ever run on a settle event.
    async fn wake_task_barriers(&self, task_id: &str, status: &str) {
        let Some(store) = crate::goal::global() else {
            return;
        };
        let goals = match store.list_all() {
            Ok(g) => g,
            // A read failure must not silently drop every wake for this
            // settle event — log it so the loss is diagnosable.
            Err(e) => {
                warn!(error = %e, task = %task_id,
                    "goal wake: failed to list goals for task-barrier wake; skipping this event");
                return;
            }
        };
        let parked: Vec<Goal> = goals
            .into_iter()
            .filter(|g| g.is_active() && g.waiting_on_task.as_deref() == Some(task_id))
            .collect();
        for goal in parked {
            self.wake(&goal, &format!("task '{task_id}' settled ({status})"))
                .await;
        }
    }

    /// Boot sweep: re-establish wakes for goals parked across a restart.
    pub async fn rearm_parked_goals(&self) {
        let Some(store) = crate::goal::global() else {
            return;
        };
        let now = now_ms();
        let goals = match store.list_all() {
            Ok(g) => g,
            Err(e) => {
                warn!(error = %e, "goal wake: boot list_all failed; parked goals not re-armed");
                return;
            }
        };
        for goal in goals {
            if !goal.is_active() || !matches!(goal.pursuit, crate::goal::PursuitMode::Active { .. })
            {
                continue;
            }
            if goal.waiting_on_task.is_some() {
                // Task barrier: recheck against the live store (the shared
                // path the periodic tick also runs).
                self.recheck_task_barrier(&goal, "while the daemon was down")
                    .await;
            } else if let Some(wake_ms) = goal.pending_continuation_ms {
                // A CLAIMED deadline timer died with the previous process.
                // Re-spawn its wake run directly using the STORED marker as
                // the confirm_fire key — never route it back through a fresh
                // claim, because the pending gate (`now < wake + 60s grace`)
                // would reject a claim for a marker whose wake already passed
                // or is imminent, silently stranding the pursuit until the
                // next run in the session. Restricted to barrier-carrying
                // goals — a generic crashed pending marker keeps the
                // pre-existing stale-grace recovery (its prompt is
                // unrecoverable). delay 0 when the wake already elapsed.
                //
                // Bypassing the claim also bypasses every bound the claim
                // evaluates, and a restart is exactly when a parked wake is
                // most likely to have outlived its deadline. Arbitrate here
                // rather than waking a goal whose wall-clock budget expired
                // while the daemon was down; `confirm_fire` is the second,
                // narrower net for the same condition.
                //
                // `wake_ms.max(now)` because this is a FIRE-time evaluation:
                // `fires_out_of_bounds` projects a scheduled wake, which is the
                // right question at claim time and the wrong one here — a wake
                // armed for `T - 20m` under a deadline of `T` is forever "in
                // bounds" no matter how many hours the daemon was down. At fire
                // time `now >= wake`, so the max collapses to `now > deadline`,
                // the same fact `should_continue` reads (and which this path
                // never consults).
                if goal.waiting_until_ms.is_some() {
                    if crate::goal::pursuit::fires_out_of_bounds(&goal, wake_ms.max(now), now) {
                        self.arbitrate_out_of_bounds(&goal, now).await;
                        continue;
                    }
                    // No claim to bind to here (the marker was claimed by the
                    // previous process), so read the creator origin for the
                    // goal we just listed, in one store call that also checks
                    // it is still that goal. A goal replaced after this read
                    // is caught by the run's marker-keyed `confirm_fire`.
                    let origin = match store.bound_origin(&goal) {
                        Ok(crate::goal::BoundOrigin::Origin(origin)) => origin,
                        Ok(crate::goal::BoundOrigin::Replaced) => {
                            info!(session = %goal.session_id,
                                "goal wake: goal replaced before the boot re-arm; wake dropped");
                            continue;
                        }
                        Ok(crate::goal::BoundOrigin::Refused(reason)) => {
                            warn!(session = %goal.session_id, %reason,
                                "goal wake: telecom origin untrustworthy; boot re-arm dropped");
                            continue;
                        }
                        Err(e) => {
                            warn!(session = %goal.session_id, error = %e,
                                "goal wake: telecom origin lookup failed; boot re-arm dropped");
                            continue;
                        }
                    };
                    self.spawn_wake_run(
                        &goal,
                        crate::goal::pursuit::wait_resume_prompt(&goal, "the wait elapsed"),
                        wake_ms.saturating_sub(now),
                        wake_ms,
                        origin,
                    )
                    .await;
                }
            } else if goal.has_wait_barrier() {
                // Timer barrier stamped but never claimed (crash between the
                // tool write and the next post_run), or one that elapsed
                // while we were down: claim now — the claim pipeline arms the
                // remaining timer or fires immediately as appropriate.
                self.claim_and_spawn(&goal, None).await;
            }
        }
    }

    /// Spawn the periodic barrier sweep loop. Runs [`Self::sweep_once`] every
    /// `interval_secs` for the process lifetime; the sweep is the bounded
    /// backstop behind BOTH barrier kinds' primary wakers.
    pub fn spawn_periodic_recheck(self: &Arc<Self>, interval_secs: u64) {
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker =
                tokio::time::interval(std::time::Duration::from_secs(interval_secs.max(1)));
            ticker.tick().await; // consume the immediate first tick.
            loop {
                ticker.tick().await;
                svc.sweep_once().await;
            }
        });
    }

    /// One pass of the periodic sweep — the tick loop's entire body, factored
    /// out so it is drivable directly (the clock is not a testable seam) and so
    /// the two barrier kinds' backstops are visibly the same scan.
    ///
    /// **Task barriers.** The GlobalBus subscription is the primary waker, but
    /// it can miss a settle that fired BEFORE the barrier row existed (the
    /// model parks on a task that just completed), a typo'd / deleted task id,
    /// and a task that derives to `Unsatisfiable` (never stored, so no event
    /// ever carries its id).
    ///
    /// **Timer barriers.** The claim pipeline is the primary waker, and it only
    /// runs at `post_run` — i.e. only on the SUCCESS arm of a run. A park
    /// written from the failure arm (`block_goal_on_failure`'s transient park
    /// after a 429) is never seen by it, and the park clears
    /// `pending_continuation_ms` so no in-flight timer survives either. Without
    /// this arm such a goal sits `Active`-and-parked until someone types in
    /// that session or the daemon restarts — for an unattended pursuit, neither
    /// is coming, and the user is holding a "retrying in ~5m" push that is a
    /// lie. Both guards are load-bearing:
    /// - `pending_continuation_ms.is_none()` — a barrier that WAS claimed has a
    ///   live armed `tokio` sleep holding the marker as its `confirm_fire` key;
    ///   claiming it again here would double-fire it. Its counterpart lives in
    ///   `GoalStore::confirm_fire`: firing that timer consumes the BARRIER too,
    ///   so a wake already in flight never presents this shape either.
    /// - `waiting_until_ms <= now` — an unelapsed barrier is not due yet, and
    ///   the next `post_run` (or the boot re-arm) arms it exactly.
    ///
    /// A wake up to one interval late is the deliberate price: the shortest
    /// park this covers is a retry, and a retry is not a deadline.
    ///
    /// Cheap: one `list_all` plus one `get_task` per genuinely task-parked goal.
    pub async fn sweep_once(&self) {
        let Some(store) = crate::goal::global() else {
            return;
        };
        let goals = match store.list_all() {
            Ok(g) => g,
            Err(e) => {
                warn!(error = %e,
                    "goal wake: failed to list goals on periodic recheck; retrying next tick");
                return;
            }
        };
        let now = now_ms();
        for goal in goals {
            if !goal.is_active() || !matches!(goal.pursuit, crate::goal::PursuitMode::Active { .. })
            {
                continue;
            }
            if goal.waiting_on_task.is_some() {
                self.recheck_task_barrier(&goal, "on periodic recheck")
                    .await;
            } else if goal.pending_continuation_ms.is_none()
                && goal.waiting_until_ms.is_some_and(|until| until <= now)
            {
                // `wake` clears the barrier under a CAS before claiming, so a
                // goal that moved on between the `list_all` and here is left
                // alone — the same guard the task arm relies on.
                self.wake(&goal, "the wait elapsed").await;
            }
        }
    }

    /// Recheck one task-parked goal against the live `CoordTaskStore` and wake
    /// it if the awaited task has settled / vanished (fail-open — a task that
    /// cannot be found can never settle, so waking one step early beats
    /// parking forever, hermes' rule). No-op while the task is still live (the
    /// subscription covers that). Shared by the boot sweep and the periodic
    /// tick. `when` labels the wake cause for the resume prompt.
    async fn recheck_task_barrier(&self, goal: &Goal, when: &str) {
        let Some(task_id) = goal.waiting_on_task.clone() else {
            return;
        };
        let cause = match &self.coord_store {
            Some(cs) => match cs.get_task(&task_id).await {
                Ok(Some(t)) if t.status.is_settled() => {
                    Some(format!("task '{task_id}' settled ({}) {when}", t.status))
                }
                Ok(Some(_)) => None, // still live — the subscription covers it.
                Ok(None) => Some(format!("the awaited task '{task_id}' no longer exists")),
                Err(e) => {
                    warn!(session = %goal.session_id, error = %e,
                        "goal wake: task recheck failed; leaving parked");
                    None
                }
            },
            None => Some(format!(
                "the awaited task '{task_id}' cannot be tracked (no task store)"
            )),
        };
        if let Some(cause) = cause {
            self.wake(goal, &cause).await;
        }
    }

    /// Clear the barrier (CAS — a goal that moved on, or that moved on to a
    /// DIFFERENT wait, is left alone) and claim + spawn the wake continuation.
    async fn wake(&self, goal: &Goal, cause: &str) {
        let now = now_ms();
        // The barrier we observed, not just the session: between reading the
        // snapshot and getting here the goal may have been re-pointed at
        // another task. Releasing THAT barrier would resume the pursuit
        // before the task it now waits for has settled.
        match crate::goal::global().map(|s| s.clear_observed_wait(goal, now)) {
            Some(Ok(true)) => {}
            Some(Ok(false)) => {
                info!(session = %goal.session_id,
                    "goal wake: barrier already gone or the goal moved on to another wait; skipping wake");
                return;
            }
            Some(Err(e)) => {
                warn!(session = %goal.session_id, error = %e, "goal wake: barrier clear failed");
                return;
            }
            None => return,
        }
        info!(session = %goal.session_id, cause = %cause, "goal wake: waking parked pursuit");
        self.claim_and_spawn(
            goal,
            Some(crate::goal::pursuit::wait_resume_prompt(goal, cause)),
        )
        .await;
    }

    /// Claim the next continuation through the normal atomic pipeline and
    /// spawn it. `override_prompt` replaces the claim's generic prompt (a
    /// wake should say WHY it fired — R9); `None` keeps the claim's own.
    async fn claim_and_spawn(&self, goal: &Goal, override_prompt: Option<String>) {
        let Some(store) = crate::goal::global() else {
            return;
        };
        let session = goal.session_id.clone();
        let gate_configured = self.deps.gate.is_some() || goal.gate_command.is_some();
        // The tree total in `over_budget`'s coordinate system (own session +
        // each enrolled delegation member's delta). Without it every wake was
        // a free step past the token budget — and for a task-barrier pursuit
        // this service is the only driver there is. `None` (no store, an
        // unparseable key, or a read failure) keeps the budget unenforced for
        // this claim, exactly as before; the next post_run re-enforces it.
        //
        // Through `live_tokens`, the same wrapper `post_run` uses, rather than
        // a second call into `tree_tokens`: it short-circuits on
        // `goal.token_budget?`, so a budget-less goal touches no session state
        // at all — the common path this had quietly started paying for.
        let tokens = match SessionKey::parse(&session) {
            Some(key) => {
                super::goal_continuation::live_tokens(&self.session_store, &key, goal).await
            }
            None => None,
        };
        // BOUND to the snapshot `goal`: the token read above was awaited, so the
        // user may have replaced the goal since the wake service read it. The
        // store checks identity and resolves the goal CREATOR's telecom origin
        // atomically with the claim and returns it; the wake run is spawned
        // from that origin and no other (a wake has no completing run).
        let (decision, origin) =
            match store.try_claim_continuation_bound(goal, tokens, now_ms(), gate_configured, None)
            {
                Ok(crate::goal::BoundClaim::Claimed { decision, origin }) => (decision, origin),
                Ok(crate::goal::BoundClaim::Replaced) => {
                    info!(session = %session,
                    "goal wake: goal was replaced or cleared before the claim; wake dropped");
                    return;
                }
                Ok(crate::goal::BoundClaim::Refused(reason)) => {
                    warn!(session = %session, %reason,
                    "goal wake: telecom origin untrustworthy; wake dropped");
                    return;
                }
                Err(e) => {
                    warn!(session = %session, error = %e, "goal wake: claim failed");
                    return;
                }
            };
        match decision {
            ContinuationDecision::Fire {
                claimed,
                delay_ms,
                wake_ms,
                prompt,
            } => {
                self.spawn_wake_run(
                    &claimed,
                    override_prompt.unwrap_or(prompt),
                    delay_ms,
                    wake_ms,
                    origin,
                )
                .await;
            }
            ContinuationDecision::Exhausted { note } => {
                // The wake found no runway left — the store already blocked
                // the goal with its reason; push the notice like post_run
                // would (R5: an autonomous ending must not be silent). Via the
                // shared ladder: this arm is reachable from the boot re-arm,
                // where the agent legitimately is not registered yet, and the
                // hand-rolled `registry.get`-only version silently dropped the
                // push for exactly that case.
                super::goal_continuation::notify_goal_stop(
                    &self.deps.registry,
                    self.session_store.as_ref(),
                    &session,
                    &note,
                )
                .await;
                info!(session = %session, note = %note,
                    "goal wake: pursuit exhausted at wake; goal blocked");
            }
            ContinuationDecision::Idle | ContinuationDecision::AwaitingGate(_) => {
                // Idle: another claim beat us (fine). AwaitingGate cannot
                // arise from an Active goal's wake; leave it to post_run.
            }
        }
    }

    /// Spawn the wake continuation run with re-derived (fail-closed) identity.
    async fn spawn_wake_run(
        &self,
        goal: &Goal,
        prompt: String,
        delay_ms: u64,
        wake_ms: u64,
        origin: Option<crate::gateway::telecom::TelecomPublicContext>,
    ) {
        let session = goal.session_id.clone();
        let Some(key) = SessionKey::parse(&session) else {
            warn!(session = %session, "goal wake: unparseable session key; cannot wake");
            return;
        };
        // A desktop chat's stable key does not name its executing agent. Resolve
        // the agent at fire time, after the timer, including on every retry.
        let session_manager = if desktop_key(&key) {
            self.session_store.clone()
        } else {
            let Some(agent) = self.deps.registry.get(key.agent_id()).await else {
                warn!(session = %session, agent = %key.agent_id(),
                    "goal wake: agent not registered; wake dropped (confirm_fire will lapse via stale grace)");
                return;
            };
            Some(agent.session_store())
        };
        let mut policy_meta =
            rehydrate_owner_scope(goal, wake_identity(session_manager.as_ref(), &key).await);
        let workspace = match restore_goal_workspace(goal, &mut policy_meta) {
            Ok(workspace) => workspace,
            Err(reason) => {
                warn!(session = %session, %reason, "goal wake: inconsistent workspace evidence");
                if desktop_key(&key) {
                    block_desktop_wake(goal, Some(wake_ms), "The saved workspace no longer matches this goal. Check the directory before resuming.");
                }
                return;
            }
        };
        let desktop_goal = desktop_key(&key).then(|| Arc::new(goal.clone()));
        spawn_continuation_run(
            self.deps.registry.clone(),
            self.deps.adapter.clone(),
            key,
            session,
            prompt,
            policy_meta,
            workspace,
            self.deps.event_bus.clone(),
            session_manager,
            Some(delay_ms),
            ContinuationKind::Goal { wake_ms },
            // Restored from the goal's creator record (separate origin table),
            // never from the goal row JSON and never guessed.
            origin,
            desktop_goal,
        );
    }

    /// A parked wake outlived its wall-clock deadline while the daemon was
    /// down. Block the goal with the deadline note and push the same origin
    /// notice every other structural stop pushes (R5). Uses `confirm_fire`
    /// rather than a bespoke write so the Blocked transition, the barrier
    /// drop and the marker clear all come from the one guard that already
    /// owns them — and so a concurrent claim cannot race this into firing.
    async fn arbitrate_out_of_bounds(&self, goal: &Goal, now: u64) {
        let Some(store) = crate::goal::global() else {
            return;
        };
        let Some(wake_ms) = goal.pending_continuation_ms else {
            return;
        };
        let note = match store.confirm_parked_fire(goal, wake_ms, now) {
            Ok(crate::goal::FireDecision::OutOfBounds { note }) => note,
            // Proceed / Superseded: the row moved under us between the sweep's
            // read and this write — leave it to the normal pipeline. `Proceed`
            // additionally CONSUMED the pending marker, so this boot re-arm
            // dropped the wake it was replaying; what re-establishes it is
            // `sweep_once`, which claims exactly that shape (Active + elapsed
            // timer barrier + no pending marker) within one interval. Without
            // that arm this return is a silent stall.
            Ok(_) => return,
            Err(e) => {
                warn!(session = %goal.session_id, error = %e,
                    "goal wake: failed to arbitrate an out-of-bounds parked wake");
                return;
            }
        };
        super::goal_continuation::clear_goal_welded_strategy(&goal.session_id);
        // The goal is now Blocked regardless of what happens below, so the
        // notice is the user's only signal (R5). `notify_goal_stop` owns both
        // failure floors this site used to keep inline — an unparseable session
        // id and an unresolvable origin — and both still carry the note, which
        // is the only record of why the goal ended. It also owns the
        // agent-miss fallback: the agent not being registered is a REAL case
        // here, not just a deletion race, because `rearm_parked_goals` runs
        // before agent loading is guaranteed complete.
        if super::goal_continuation::notify_goal_stop(
            &self.deps.registry,
            self.session_store.as_ref(),
            &goal.session_id,
            &note,
        )
        .await
        {
            info!(session = %goal.session_id, note = %note,
                "goal wake: parked wake outlived its deadline while down; goal blocked");
        }
    }
}

pub(super) fn block_desktop_wake(goal: &Goal, marker: Option<u64>, note: &str) {
    let session = goal.session_id.as_str();
    warn!(session, note, "goal wake: desktop admission refused");
    if let Some(store) = crate::goal::global() {
        if let Err(error) = store.block_if_current(session, note, now_ms(), Some((goal, marker))) {
            warn!(session, %error, "goal wake: could not persist the refusal");
        }
    }
}

/// A goal supplies new input. A saved human seed or a different personal
/// scope cannot be replayed, including by a later post-run hook.
pub(super) async fn restore_desktop_goal(
    sessions: Option<&Arc<dyn SessionStore>>,
    registry: &Arc<AgentRegistry>,
    request: &super::RunRequest,
    goal: &Goal,
) -> Result<(AdmittedTurn, Arc<AgentInstance>), HandoffError> {
    if goal.session_id != request.session_key.to_key_string()
        || goal
            .handoff
            .as_ref()
            .is_some_and(|proof| proof.seed_turn_id.is_some())
    {
        return Err(HandoffError::Conflict);
    }
    let (turn, agent) = restore_turn(
        sessions.ok_or(HandoffError::Unavailable)?,
        registry,
        &request.session_key,
        goal.handoff.as_ref(),
    )
    .await?;
    let mut turn = turn.ok_or(HandoffError::Conflict)?;
    let owner = turn.owner_user_id.as_str();
    let personal = crate::scope::ScopeAttribution::personal(owner);
    let saved_scope = crate::scope::ScopeAttribution::from_persisted(
        goal.owner_user_id.as_deref(),
        goal.scope_id.as_deref(),
    );
    if saved_scope.as_ref() != Some(&personal)
        || super::request_scope(request).as_ref() != Some(&personal)
        || goal.author_user_id.as_deref().is_some_and(|id| id != owner)
        || request
            .metadata
            .get(super::AUTHOR_USER_KEY)
            .is_some_and(|id| id != owner)
    {
        return Err(HandoffError::Forbidden);
    }
    turn.goal_run_id = Some(request.run_id.clone());
    Ok((turn, agent))
}

/// Rehydrate owner/scope attribution (P1 data isolation) into a wake run's
/// metadata from the goal's OWN persisted `owner_user_id`/`scope_id` fields.
///
/// `wake_identity` above has no completing run to inherit `carry_policy_metadata`
/// from — this IS the run with no predecessor, mirroring cron's fire path
/// (`executor::build_cron_metadata`) — so attribution must be reconstructed
/// from the durable row instead. Fail-closed via
/// [`crate::scope::ScopeAttribution::from_persisted`]: a legacy (pre-P1) goal
/// with neither column set, or an incoherent pair, emits nothing — the wake
/// stays unscoped, zero behavior change. Without this, a wake's
/// `memory.project_scoped` / retrieval / compaction reads would silently fall
/// back to the unscoped namespace even though the goal was created inside a
/// personal or project scope.
///
/// Also re-emits the goal's original requester ([`Goal::author_user_id`]) as
/// `AUTHOR_USER_KEY` — the fifth key `carry_policy_metadata` carries on the
/// hook path (round 11, R-b).
fn rehydrate_owner_scope(
    goal: &Goal,
    mut policy_meta: HashMap<String, String>,
) -> HashMap<String, String> {
    if let Some(attr) = crate::scope::ScopeAttribution::from_persisted(
        goal.owner_user_id.as_deref(),
        goal.scope_id.as_deref(),
    ) {
        crate::scope::stamp_metadata(&mut policy_meta, &attr);
    }
    if let Some(author) = goal.author_user_id.as_deref() {
        policy_meta.insert(
            crate::gateway::execution_engine::AUTHOR_USER_KEY.to_string(),
            author.to_string(),
        );
    }
    policy_meta
}

/// Restore the frozen binding before scheduling. The normal continuation
/// gate rechecks the actor and resolves the directory again after the delay.
fn restore_goal_workspace(
    goal: &Goal,
    policy: &mut HashMap<String, String>,
) -> Result<Option<crate::sandbox::context::ExecWorkspace>, &'static str> {
    let evidence = goal.workspace_evidence.as_ref();
    if let Some(evidence) = evidence {
        if let Some(binding) = evidence.directory_binding() {
            if evidence.verified_path()? != goal.workspace.as_deref() {
                return Err("goal path disagrees with session directory");
            }
            policy.insert(
                crate::projects::DIRECTORY_KEY.into(),
                serde_json::to_string(&binding).map_err(|_| "invalid session directory")?,
            );
        }
    }
    Ok(goal.workspace.as_ref().map(|root| {
        crate::sandbox::context::ExecWorkspace::restore_directory(root.into(), evidence)
    }))
}

/// Fail-closed identity for a wake run with no completing run to inherit from.
/// With an origin route: the shared `system_continuation_identity` stamp —
/// `guest` role floor PLUS the channel's `tool_permissions` DENY layer (so a
/// wake never bypasses a per-channel tool deny; the deny layer used to be
/// dropped here entirely). With none: `unattended`. Same stance, and now the
/// exact same derivation, as `ResumeCoordinator::stamp_origin_identity`.
async fn wake_identity(
    sessions: Option<&Arc<dyn SessionStore>>,
    session_key: &SessionKey,
) -> HashMap<String, String> {
    let origin = match sessions {
        Some(store) => origin_route_from_store(store, session_key).await,
        None => None,
    };
    match origin {
        Some((channel, conversation)) => {
            crate::gateway::channel_policy::system_continuation_identity(&channel, &conversation)
        }
        None => {
            let mut meta = HashMap::new();
            meta.insert(UNATTENDED_KEY.to_string(), "true".to_string());
            meta
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::gateway::{
        agent_instance::{AgentInstanceConfig, AgentState},
        caller_identity::with_verified_caller_identity,
        event_emitter::EventEmitter,
        execution_adapter::ExecutionAdapter,
        execution_engine::{
            session_run_registry::SessionRunRegistry,
            tests::{goal_store_global, GOAL_SWEEP_LOCK},
            ExecutionError, RunRequest, RunStatus,
        },
        handoff::{HandoffFixture, HandoffService},
        router::DesktopChat,
        session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
    };
    use crate::tools::{
        turn_context::{TurnContext, TURN_CONTEXT},
        AlephTool,
    };
    use aleph_protocol::chat_handoff::SwitchAgent;
    use std::time::Duration;

    type WakeAttempt = (RunRequest, String, Option<AdmittedTurn>, bool);

    enum Registration {
        Direct,
        Wait(Arc<tokio::sync::Barrier>),
        CancelWithDegradedUsers,
    }

    struct WakeRecorder {
        attempts: tokio::sync::mpsc::UnboundedSender<WakeAttempt>,
        registration: Registration,
    }

    #[async_trait::async_trait]
    impl ExecutionAdapter for WakeRecorder {
        async fn execute(
            &self,
            request: RunRequest,
            agent: Arc<AgentInstance>,
            _emitter: Arc<dyn EventEmitter + Send + Sync>,
        ) -> Result<(), ExecutionError> {
            let turn = AdmittedTurn::capture(&request.run_id, &request.session_key);
            if let Registration::Wait(barrier) = &self.registration {
                barrier.wait().await;
                barrier.wait().await;
            }
            let registered = SessionRunRegistry::default()
                .admit_run(
                    &request.session_key,
                    None,
                    &request.run_id,
                    None,
                    Some(&agent),
                    Default::default(),
                )
                .await;
            self.attempts
                .send((
                    request,
                    agent.id().to_owned(),
                    turn,
                    matches!(&registered, Ok(true)),
                ))
                .unwrap();
            if matches!(self.registration, Registration::CancelWithDegradedUsers) {
                use crate::gateway::security::store::{
                    install_degraded_users_store, SecurityStore,
                };
                assert!(registered.unwrap());
                install_degraded_users_store(
                    Arc::new(SecurityStore::in_memory().unwrap()),
                    "users unavailable".into(),
                );
                return Err(ExecutionError::Cancelled);
            }
            registered.map(|_| ())
        }
        async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
            Err(ExecutionError::RunNotFound(run_id.to_owned()))
        }
        async fn get_status(&self, _: &str) -> Option<RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
    }

    fn desktop_goal(turn: &AdmittedTurn) -> Goal {
        let mut goal = Goal::new(&turn.chat_key.to_key_string(), "resume", 0, now_ms())
            .with_owner_scope(Some(&crate::scope::ScopeAttribution::personal(
                &turn.owner_user_id,
            )))
            .with_pursuit(crate::goal::PursuitMode::Active { max_iterations: 5 });
        goal.handoff = Some(turn.run_handoff());
        goal
    }

    fn recording_wake(
        registry: Arc<AgentRegistry>,
        sessions: Arc<dyn SessionStore>,
        registration: Registration,
    ) -> (
        GoalWakeService,
        tokio::sync::mpsc::UnboundedReceiver<WakeAttempt>,
    ) {
        let (attempts, rx) = tokio::sync::mpsc::unbounded_channel();
        let wake = GoalWakeService::new(
            ContinuationDeps {
                registry,
                adapter: Arc::new(WakeRecorder {
                    attempts,
                    registration,
                }),
                gate: None,
                event_bus: None,
            },
            None,
            Some(sessions),
        );
        (wake, rx)
    }

    async fn assert_blocked(session: &str) {
        let store = goal_store_global();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let saved = store.get(session).unwrap().unwrap();
                if saved.status == crate::goal::GoalStatus::Blocked {
                    assert!(saved.note.is_some_and(|note| !note.is_empty()));
                    assert!(saved.pending_continuation_ms.is_none());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the denied wake must remain visible and recoverable");
    }

    #[tokio::test]
    async fn desktop_goal_revoked_after_restore_cannot_register() {
        let _guard = GOAL_SWEEP_LOCK.lock().await;
        let (f, turn) = HandoffFixture::switched().await;
        let goal = desktop_goal(&turn);
        let store = goal_store_global();
        store.put_with_origin(&goal, None).unwrap();
        let agent = f.agents.get("second").await.unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let (wake, mut rx) = recording_wake(
            f.agents.clone(),
            agent.session_store(),
            Registration::Wait(barrier.clone()),
        );
        wake.claim_and_spawn(&goal, None).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            barrier.wait().await;
            f.agents
                .register_config(
                    AgentInstanceConfig {
                        allowed_users: Some(vec!["bob".into()]),
                        ..agent.config().clone()
                    },
                    agent.session_store(),
                )
                .await;
            barrier.wait().await;
            let (request, agent_id, admitted, registered) = rx.recv().await.unwrap();
            assert_eq!(request.session_key, f.key);
            assert_eq!(agent_id, "second");
            assert_eq!(admitted, Some(turn));
            assert!(!registered);
        })
        .await
        .unwrap();
        assert_blocked(&goal.session_id).await;
        store.delete(&goal.session_id).unwrap();
    }

    #[tokio::test]
    async fn desktop_goal_retries_a_replaced_instance_with_the_same_owner() {
        let _guard = GOAL_SWEEP_LOCK.lock().await;
        let (f, turn) = HandoffFixture::switched().await;
        let goal = desktop_goal(&turn);
        let store = goal_store_global();
        store.put_with_origin(&goal, None).unwrap();
        let agent = f.agents.get("second").await.unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let (wake, mut rx) = recording_wake(
            f.agents.clone(),
            agent.session_store(),
            Registration::Wait(barrier.clone()),
        );
        wake.claim_and_spawn(&goal, None).await;
        let first_run = tokio::time::timeout(Duration::from_secs(3), async {
            barrier.wait().await;
            assert!(
                f.agents
                    .set_allowed_users("second", Some(vec!["alice".into()]))
                    .await
            );
            barrier.wait().await;
            let (first, _, _, registered) = rx.recv().await.unwrap();
            assert!(!registered);
            loop {
                let saved = store.get(&goal.session_id).unwrap().unwrap();
                assert!(saved.is_active());
                assert_eq!(saved.continuations_used, 1);
                if saved.pending_continuation_ms.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            first.run_id
        })
        .await
        .unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        tokio::time::timeout(Duration::from_secs(3), async {
            barrier.wait().await;
            barrier.wait().await;
            let (request, agent_id, admitted, registered) = rx.recv().await.unwrap();
            assert_eq!(request.session_key, f.key);
            assert_eq!(agent_id, "second");
            assert_eq!(admitted, Some(turn));
            assert_ne!(request.run_id, first_run);
            assert!(registered);
        })
        .await
        .unwrap();
        let saved = store.get(&goal.session_id).unwrap().unwrap();
        assert_eq!(saved.continuations_used, 1);
        assert!(saved.pending_continuation_ms.is_none());
        store.delete(&goal.session_id).unwrap();
    }

    #[tokio::test]
    async fn desktop_goal_cancelled_after_registration_stays_stopped_when_users_are_unavailable() {
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let (f, turn) = HandoffFixture::switched().await;
        let goal = desktop_goal(&turn);
        let store = goal_store_global();
        store.put_with_origin(&goal, None).unwrap();
        let agent = f.agents.get("second").await.unwrap();
        let (wake, mut rx) = recording_wake(
            f.agents.clone(),
            agent.session_store(),
            Registration::CancelWithDegradedUsers,
        );
        wake.claim_and_spawn(&goal, None).await;
        drop(wake);
        tokio::time::timeout(Duration::from_secs(3), async {
            let (_, _, _, registered) = rx.recv().await.unwrap();
            assert!(registered);
            assert!(rx.recv().await.is_none());
        })
        .await
        .expect("a cancelled goal must release its adapter without scheduling another attempt");
        assert!(matches!(
            restore_turn(
                &agent.session_store(),
                &f.agents,
                &f.key,
                goal.handoff.as_ref()
            )
            .await,
            Err(HandoffError::Unavailable)
        ));
        let saved = store.get(&goal.session_id).unwrap().unwrap();
        assert!(saved.is_active());
        assert_eq!(saved.continuations_used, 1);
        assert!(saved.pending_continuation_ms.is_none());
        store.delete(&goal.session_id).unwrap();
    }

    async fn unavailable_desktop_goal(
        max_iterations: u32,
    ) -> (
        HandoffFixture,
        AdmittedTurn,
        tokio::sync::mpsc::UnboundedReceiver<WakeAttempt>,
    ) {
        let (f, turn) = HandoffFixture::switched().await;
        let goal =
            desktop_goal(&turn).with_pursuit(crate::goal::PursuitMode::Active { max_iterations });
        let store = goal_store_global();
        store.put_with_origin(&goal, None).unwrap();
        let agent = f.agents.get("second").await.unwrap();
        let (wake, mut rx) = recording_wake(
            f.agents.clone(),
            agent.session_store(),
            Registration::Direct,
        );
        agent
            .set_state(AgentState::Error {
                message: "temporarily unavailable".into(),
            })
            .await;
        wake.claim_and_spawn(&goal, None).await;
        let first_wake = store
            .get(&goal.session_id)
            .unwrap()
            .unwrap()
            .pending_continuation_ms
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let saved = store.get(&goal.session_id).unwrap().unwrap();
                assert!(saved.is_active());
                assert_eq!(saved.continuations_used, 1);
                if saved
                    .pending_continuation_ms
                    .is_some_and(|wake| wake > first_wake)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(rx.try_recv().is_err());
        agent.set_state(AgentState::Idle).await;
        (f, turn, rx)
    }

    async fn assert_desktop_retry(
        f: HandoffFixture,
        turn: AdmittedTurn,
        mut rx: tokio::sync::mpsc::UnboundedReceiver<WakeAttempt>,
    ) {
        let session = f.key.to_key_string();
        let store = goal_store_global();
        tokio::task::yield_now().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        let (request, agent_id, admitted, registered) =
            tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(request.session_key, f.key);
        assert_eq!(agent_id, "second");
        assert_eq!(admitted, Some(turn));
        assert!(registered);
        let saved = store.get(&session).unwrap().unwrap();
        assert_eq!(saved.continuations_used, 1);
        assert!(saved.pending_continuation_ms.is_none());
        assert!(!saved.has_wait_barrier());
        store.delete(&session).unwrap();
    }

    #[tokio::test]
    async fn desktop_goal_retries_unavailable_restore_without_another_iteration() {
        let _guard = GOAL_SWEEP_LOCK.lock().await;
        let (f, turn, rx) = unavailable_desktop_goal(1).await;
        assert_desktop_retry(f, turn, rx).await;
    }

    #[test]
    fn desktop_goal_restarts_during_unavailable_restore_retry() {
        let _guard = GOAL_SWEEP_LOCK.blocking_lock();
        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        };
        let (f, turn, old_rx) = runtime().block_on(async {
            let (f, turn, rx) = unavailable_desktop_goal(1).await;
            let store = goal_store_global();
            let session = f.key.to_key_string();
            let retry = store.get(&session).unwrap().unwrap();
            let due = retry.pending_continuation_ms.unwrap();
            // A completing turn races the due timer before it confirms the fire.
            assert_eq!(
                store
                    .try_claim_continuation(&session, None, due + 1, false, None)
                    .unwrap(),
                ContinuationDecision::Idle
            );
            (f, turn, rx)
        });
        assert!(old_rx.is_closed());
        runtime().block_on(async {
            let agent = f.agents.get("second").await.unwrap();
            let (wake, rx) = recording_wake(
                f.agents.clone(),
                agent.session_store(),
                Registration::Direct,
            );
            wake.rearm_parked_goals().await;
            assert_desktop_retry(f, turn, rx).await;
        });
    }

    #[tokio::test]
    async fn desktop_goal_failure_and_refusal_preserve_a_replacement_or_new_claim() {
        let _guard = GOAL_SWEEP_LOCK.lock().await;
        let (_fixture, turn) = HandoffFixture::switched().await;
        let goal = desktop_goal(&turn);
        let session = &goal.session_id;
        let store = goal_store_global();
        let mut replacement = goal.clone();
        replacement.created_at_ms += 1;
        for live in [
            replacement,
            goal.clone().with_pending_continuation(Some(42)),
        ] {
            store.put_with_origin(&live, None).unwrap();
            for error in [
                "provider failed",
                "Rate limit error: 429 rate limited; retry after 1 seconds",
            ] {
                super::super::goal_continuation::block_goal_on_failure(
                    session,
                    &ExecutionError::Failed(error.into()),
                    None,
                    Some(&goal),
                )
                .await;
                assert_eq!(store.get(session).unwrap().unwrap(), live);
            }
            super::super::execute::halt_on_refused_authority(
                ContinuationKind::Goal { wake_ms: 1 },
                session,
                crate::scope::authority::RefusalReason::Gone,
                "principal gone",
                None,
                Some(&goal),
            )
            .await;
            assert_eq!(store.get(session).unwrap().unwrap(), live);
        }
        store.delete(session).unwrap();
    }

    #[tokio::test]
    async fn desktop_goal_wakes_as_its_creator_after_the_tool_turn_ends() {
        let _guard = GOAL_SWEEP_LOCK.lock().await;
        with_verified_caller_identity(
            Some("member".into()),
            Some("alice".into()),
            true,
            None,
            Some("alice".into()),
            async {
                let root = tempfile::tempdir().unwrap();
                let sessions: Arc<dyn SessionStore> = Arc::new(
                    FileSessionStore::new(FileSessionStoreConfig {
                        base_dir: root.path().join("sessions"),
                        ..Default::default()
                    })
                    .unwrap(),
                );
                let key = sessions
                    .create_desktop_chat(DesktopChat::new("main").unwrap())
                    .await
                    .unwrap();
                let session = key.to_key_string();
                let agents = Arc::new(AgentRegistry::new());
                let config = |id: &str| AgentInstanceConfig {
                    agent_id: id.into(),
                    workspace: root.path().join(id),
                    agent_dir: root.path().join("agents").join(id),
                    ..Default::default()
                };
                for id in ["main", "second"] {
                    agents.register_config(config(id), sessions.clone()).await;
                }
                let service =
                    HandoffService::new(sessions.clone(), agents.clone(), Default::default());
                let legacy = Goal::new(&session, "old", 0, 0)
                    .with_owner_scope(crate::scope::current_scope().as_ref());
                let legacy_request = crate::gateway::execution_engine::continuation_request(
                    &key, "wake".into(), rehydrate_owner_scope(&legacy, HashMap::new()), None, None,
                );
                assert!(restore_desktop_goal(Some(&sessions), &agents, &legacy_request, &legacy)
                    .await
                    .is_ok());
                sessions
                    .switch_chat_agent(&SwitchAgent {
                        session_key: session.clone(),
                        agent_id: "second".into(),
                        expected_revision: 0,
                        request_id: "select".into(),
                    })
                    .await
                    .unwrap();
                assert!(matches!(
                    restore_desktop_goal(Some(&sessions), &agents, &legacy_request, &legacy).await,
                    Err(HandoffError::Conflict)
                ));
                let mut turn = service.admit_turn(&key, Some(1)).await.unwrap();
                turn.seed_turn_id = Some(uuid::Uuid::new_v4());
                let context = TurnContext {
                    session_key: turn.execution_key.clone(),
                    run_id: "creator".into(),
                    channel_id: "gui:chat".into(),
                    conversation_id: session.clone(),
                    caller_role: Some("member".into()),
                    channel_tool_permissions: None,
                    unattended: false,
                    plan_gate: None,
                    side_question: false,
                    telecom_authority: None,
                };
                let store = goal_store_global();
                let tool = crate::builtin_tools::GoalTool::new(store.clone());
                let args: crate::builtin_tools::GoalArgs = serde_json::from_value(serde_json::json!({
                    "action": "set", "objective": "resume the analysis", "pursuit_max_iterations": 6,
                    "handoff": {"agent_id": "main", "revision": 0, "owner_user_id": "mallory"}
                })).unwrap();
                let mismatched = AdmittedTurn::scope(
                    Some(turn.clone()),
                    "different-run".into(),
                    TURN_CONTEXT.scope(context.clone(), tool.call(args.clone())),
                ).await;
                assert!(mismatched.is_err());
                AdmittedTurn::scope(
                    Some(turn),
                    context.run_id.clone(),
                    TURN_CONTEXT.scope(context.clone(), async move {
                        let task = crate::tools::turn_context::carry_tool_invocation(async move {
                            tool.call(args).await
                        });
                        tokio::spawn(task).await.unwrap().unwrap();
                    }),
                ).await;
                let goal = store
                    .get(&session)
                    .unwrap()
                    .expect("the goal belongs to the stable chat");
                assert!(store
                    .get(&context.session_key.to_key_string())
                    .unwrap()
                    .is_none());
                let (wake, mut rx) = recording_wake(agents.clone(), sessions.clone(), Registration::Direct);
                wake.claim_and_spawn(&goal, None).await;
                let (request, agent, admitted, registered) =
                    tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(request.session_key, key);
                assert_ne!(request.run_id, context.run_id);
                assert_eq!(agent, "second");
                let admitted = admitted.unwrap();
                assert_eq!(admitted.binding.revision, 1);
                assert_eq!(admitted.owner_user_id, "alice");
                assert_eq!(admitted.seed_turn_id, None);
                assert_eq!(goal.handoff.as_ref().unwrap().seed_turn_id, None);
                assert!(registered);

                // A grant revoked while the timer sleeps must stop this goal, even though main is available.
                let now = now_ms();
                let parked =
                    store
                        .get(&session)
                        .unwrap()
                        .unwrap()
                        .with_wait_until(now + 200, None, now);
                store.put_with_origin(&parked, None).unwrap();
                wake.claim_and_spawn(&parked, None).await;
                agents
                    .register_config(
                        AgentInstanceConfig {
                            allowed_users: Some(vec!["bob".into()]),
                            ..config("second")
                        },
                        sessions.clone(),
                    )
                    .await;
                assert_blocked(&session).await;
                assert!(rx.try_recv().is_err());
                store.delete(&session).unwrap();
            },
        )
        .await;
    }

    #[tokio::test]
    async fn directory_goal_timer_reopens_the_claimed_project_and_rechecks_access() {
        use crate::gateway::busy_queue::verify_directory_replay;
        use crate::gateway::execution_engine::{
            continuation_request, helpers::assert_selected_run,
        };
        use crate::gateway::session_store::types::SessionMetadata;
        use crate::goal::{BoundClaim, GoalStore, PursuitMode};
        use crate::projects::{resolve_directory, DirectoryBinding};
        use crate::sandbox::context::ExecWorkspace;
        use crate::session::events::WorkspaceEvidence;

        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("goals.db");
        let root = temp.path().canonicalize().unwrap();
        let cwd = root.join("src");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let binding = DirectoryBinding {
            revision: 9,
            selection: Some(resolve_directory(&cwd).unwrap()),
        };
        let workspace = ExecWorkspace::Directory(cwd.clone());
        let key = SessionKey::main("wake");
        let goal = Goal::new(&key.to_key_string(), "resume", 0, 1_000)
            .with_pursuit(PursuitMode::Active { max_iterations: 5 })
            .with_wait_until(61_000, None, 1_000);
        let store = GoalStore::open(&db).unwrap();
        store.put_without_origin(&goal).unwrap();
        assert!(matches!(
            store
                .try_claim_continuation_in_directory(
                    &goal,
                    None,
                    1_000,
                    false,
                    Some(&workspace),
                    Some(&binding),
                )
                .unwrap(),
            BoundClaim::Claimed {
                decision: ContinuationDecision::Fire {
                    wake_ms: 61_000,
                    ..
                },
                ..
            }
        ));
        // A later turn cannot rebind a parked timer across a restart.
        let reset = DirectoryBinding {
            revision: 10,
            selection: None,
        };
        store
            .try_claim_continuation_in_directory(&goal, None, 2_000, false, None, Some(&reset))
            .unwrap();
        drop(store);
        let store = GoalStore::open(&db).unwrap();
        let saved = store.get(&goal.session_id).unwrap().unwrap();
        assert_eq!(
            saved.workspace_evidence,
            Some(WorkspaceEvidence::SessionDirectory {
                revision: 9,
                cwd: cwd.to_str().unwrap().into(),
                project_root: root.to_str().unwrap().into(),
            })
        );
        let mut inconsistent = saved.clone();
        inconsistent.workspace = Some(root.to_string_lossy().into_owned());
        assert!(restore_goal_workspace(&inconsistent, &mut HashMap::new()).is_err());
        let mut policy = rehydrate_owner_scope(&saved, HashMap::new());
        let restored = restore_goal_workspace(&saved, &mut policy).unwrap();
        let request = continuation_request(&key, "continue".into(), policy, restored, None);
        assert_selected_run(&request, &binding).await;
        let row = SessionMetadata::default();
        let check = |granted| {
            verify_directory_replay(
                &request.metadata,
                request.workspace_path(),
                &key,
                Some(&row),
                granted,
                false,
            )
        };
        assert!(check(true).is_ok());
        assert!(check(false).is_err());
        // The folder still exists, but no longer belongs to this project.
        std::fs::rename(root.join(".git"), root.join("old-git")).unwrap();
        assert!(check(true).is_err());
        std::fs::remove_dir(&cwd).unwrap();
        assert!(check(true).is_err());

        // An explicit reset on a fresh claim clears the old path, retaining its own revision.
        store
            .confirm_fire(&goal.session_id, 61_000, 61_000)
            .unwrap();
        store
            .try_claim_continuation_in_directory(&saved, None, 62_000, false, None, Some(&reset))
            .unwrap();
        let cleared = store.get(&goal.session_id).unwrap().unwrap();
        let mut policy = HashMap::new();
        assert!(restore_goal_workspace(&cleared, &mut policy)
            .unwrap()
            .is_none());
        assert_eq!(
            crate::gateway::busy_queue::directory_binding(&policy).unwrap(),
            Some(reset)
        );
    }

    fn owned_goal() -> Goal {
        let attr = crate::scope::ScopeAttribution::personal("u-alice");
        Goal::new("agent:s:main", "obj", 0, 0).with_owner_scope(Some(&attr))
    }

    /// The gap this function exists to close: `spawn_wake_run` has no
    /// completing run to inherit `carry_policy_metadata` from, so it must
    /// rehydrate owner/scope from the goal's own persisted fields and emit
    /// both metadata keys into the run it builds.
    #[test]
    fn rehydrate_owner_scope_emits_both_keys_from_persisted_fields() {
        let meta = rehydrate_owner_scope(&owned_goal(), HashMap::new());
        assert_eq!(
            meta.get(crate::scope::OWNER_META_KEY).map(String::as_str),
            Some("u-alice")
        );
        assert_eq!(
            meta.get(crate::scope::SCOPE_META_KEY).map(String::as_str),
            Some("personal:u-alice")
        );
    }

    /// Existing keys (e.g. `wake_identity`'s unattended marker / channel
    /// permission layer) are preserved alongside the rehydrated attribution —
    /// this augments the wake's metadata, it does not replace it.
    #[test]
    fn rehydrate_owner_scope_preserves_existing_metadata_keys() {
        let mut base = HashMap::new();
        base.insert(UNATTENDED_KEY.to_string(), "true".to_string());
        let meta = rehydrate_owner_scope(&owned_goal(), base);
        assert_eq!(meta.get(UNATTENDED_KEY).map(String::as_str), Some("true"));
        assert_eq!(
            meta.get(crate::scope::OWNER_META_KEY).map(String::as_str),
            Some("u-alice")
        );
    }

    /// A legacy (pre-P1) goal with no owner/scope columns emits neither key —
    /// zero behavior change for goals that predate P1.
    #[test]
    fn rehydrate_owner_scope_is_a_no_op_for_a_legacy_goal() {
        let legacy = Goal::new("agent:s:main", "obj", 0, 0);
        let meta = rehydrate_owner_scope(&legacy, HashMap::new());
        assert!(!meta.contains_key(crate::scope::OWNER_META_KEY));
        assert!(!meta.contains_key(crate::scope::SCOPE_META_KEY));
    }

    /// The wake path is the continuation with no predecessor; without the
    /// author it resolves authority against the room CREATOR (R-b).
    #[test]
    fn rehydrate_owner_scope_carries_the_author() {
        let goal = owned_goal().with_author(Some("u-bob".into()));
        let meta = rehydrate_owner_scope(&goal, HashMap::new());
        assert_eq!(
            meta.get(crate::gateway::execution_engine::AUTHOR_USER_KEY)
                .map(String::as_str),
            Some("u-bob")
        );
    }

    #[test]
    fn rehydrate_owner_scope_writes_no_author_for_a_goal_without_one() {
        let meta = rehydrate_owner_scope(&owned_goal(), HashMap::new());
        assert!(!meta.contains_key(crate::gateway::execution_engine::AUTHOR_USER_KEY));
    }
}
