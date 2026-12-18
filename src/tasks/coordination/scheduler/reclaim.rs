//! Janitor duties: reap zombie (worker-lost) and orphaned (crash-left) tasks
//! back to a schedulable or terminal state.

use std::collections::HashSet;

use crate::session::boundary_repair::repair_abandoned_attempt;
use crate::session::service::{SessionError, SessionId};
use crate::session::store::SessionEventStore;
use crate::sync_primitives::Arc;
use crate::tasks::coordination::acceptance::{
    read_stale_review_warned_at, with_stale_review_warned_at,
};
use crate::tasks::coordination::retry::{read_retry_budget_reset_at, recovery_abandons_since};
use crate::tasks::coordination::{
    CoordTask, CoordTaskFilter, CoordTaskStatus, CoordTaskUpdate, TaskMetadataUpdate,
};

use super::select::{is_dispatcher_managed, is_stale_review, is_zombie, orphan_reset_status};
use super::TaskScheduler;
use super::MAX_TASK_RECOVERIES;

impl TaskScheduler {
    /// Force-fail tasks that have been `InProgress` for longer than
    /// `zombie_ttl_secs` and are not running in this process.
    ///
    /// Distinct from [`reclaim_orphaned`], which loops orphans back to
    /// Pending — zombies have already exhausted their reasonable runtime, so
    /// retrying would just re-zombify. The dispatcher will broadcast
    /// `TeamTaskFailed` with a descriptive reason so the panel surfaces the
    /// state instead of leaving the task perpetually "in progress".
    ///
    /// Inspired by `ClawTeam`'s `list_zombie_agents(max_hours=2.0)`; threshold
    /// configurable via [`DispatcherConfig::zombie_ttl_secs`].
    pub(super) async fn reclaim_zombies(self: &Arc<Self>) {
        let zombie_ttl = self.config.zombie_ttl_secs;
        if zombie_ttl == 0 {
            return; // 0 = feature disabled
        }

        let in_progress = match self
            .coord_store
            .select_tasks(
                CoordTaskFilter {
                    status: Some(CoordTaskStatus::InProgress),
                    ..Default::default()
                },
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: reclaim_zombies list_tasks failed");
                return;
            }
        };
        // Run-set as a key-only set so the single-source-of-truth predicate
        // [`is_zombie`] decides — no inline copy of the checks to drift from it.
        let running: HashSet<String> = self.running.lock().await.keys().cloned().collect();
        let now = Self::now_epoch();

        for task in in_progress {
            if task.claim_id.is_some() || !is_zombie(&task, &running, now, zombie_ttl) {
                continue;
            }
            let elapsed = now.saturating_sub(task.started_at.unwrap_or(now));
            tracing::warn!(
                task_id = %task.id,
                age_secs = elapsed,
                zombie_ttl_secs = zombie_ttl,
                "dispatcher: declaring task a zombie (no progress beyond zombie_ttl)"
            );
            self.fail_claim(
                &task,
                &format!("zombie timeout: no progress for {elapsed}s (limit {zombie_ttl}s)"),
            )
            .await;
        }
    }

    /// Reconcile claimed attempts by dispatch evidence before handling legacy
    /// rows without an attempt ID. Only the legacy path uses age-based recovery.
    ///
    /// Two things this pass is NOT allowed to do silently:
    ///
    /// * **Recover forever.** A crash orphan spends no retry budget (correct —
    ///   it is not the task's fault) and the reset re-stamps `started_at`, so
    ///   `zombie_ttl_secs` never sees the age accumulate. A task that reliably
    ///   kills its worker was therefore re-dispatched without any bound.
    ///   [`MAX_TASK_RECOVERIES`](super::MAX_TASK_RECOVERIES)
    ///   is that bound; past it the task is failed terminally **with the
    ///   reason spelled out**, because this is the first path from which
    ///   [`fail_task`](Self::fail_task) is reachable at boot — the settle sweep
    ///   will push that text to the launching user as the run's terminal
    ///   summary, and an unattributed `Failed` there is worse than none.
    /// * **Undo a pause.** `workflow(action='pause')` cannot stop an in-flight
    ///   step, so it records the *intent* on the row
    ///   (`paused_from = "in_progress"`) and leaves the status alone. A blind
    ///   reset to `Pending` here would re-dispatch a step the user paused —
    ///   silently, on the next boot. Such a task parks `Paused` instead; the
    ///   stamp rides along and `workflow(action='resume')` clears it.
    pub(super) async fn reclaim_orphaned(self: &Arc<Self>) {
        let in_progress = match self
            .coord_store
            .select_tasks(
                CoordTaskFilter {
                    status: Some(CoordTaskStatus::InProgress),
                    ..Default::default()
                },
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: reclaim_orphaned list_tasks failed");
                return;
            }
        };
        let running_ids: HashSet<String> = self.running.lock().await.keys().cloned().collect();

        for task in in_progress {
            if !is_dispatcher_managed(&task) {
                continue; // leave team_delegate-owned tasks alone
            }
            if task.claim_id.is_some() {
                if !self.available(
                    task.metadata.get("workflow_run_id").is_some(),
                    task.team_id.is_none(),
                ) {
                    continue;
                }
                if !self
                    .running
                    .lock()
                    .await
                    .get(&task.id)
                    .is_some_and(|(_, id)| Some(id) == task.claim_id.as_ref())
                {
                    if let Err(error) = self.recover_dispatch(task).await {
                        tracing::warn!(%error,"dispatcher: dispatch reconciliation failed");
                    }
                }
                continue;
            }
            if running_ids.contains(&task.id) {
                continue; // this process is actively running it
            }
            tracing::info!(task_id = %task.id, "dispatcher: reclaiming orphaned task");

            // Crash-recovery budget. Read BEFORE the lock release / status
            // write so the decision is made against the same row snapshot the
            // reclaim acts on. An unreadable run log recovers (this pass is a
            // safety net, not a judge — degrading to "give up" would turn a
            // transient store hiccup into a dead workflow); the bound simply
            // does not apply for that tick.
            let recoveries = match self.coord_store.list_task_runs(&task.id).await {
                Ok(runs) => {
                    recovery_abandons_since(&runs, read_retry_budget_reset_at(&task.metadata))
                }
                Err(e) => {
                    tracing::warn!(task_id = %task.id, error = %e,
                        "dispatcher: run history unreadable; recovering without counting");
                    0
                }
            };
            if recoveries >= MAX_TASK_RECOVERIES {
                tracing::warn!(
                    task_id = %task.id,
                    recoveries,
                    max_recoveries = MAX_TASK_RECOVERIES,
                    "dispatcher: task worker died repeatedly; abandoning instead of re-dispatching"
                );
                // Attributed on purpose: this string becomes the step's
                // `result`, which the settle sweep renders into the terminal
                // summary pushed to the launching user.
                self.fail_claim(
                    &task,
                    &format!(
                        "abandoned after {recoveries} crash recovery attempt(s) \
                         (limit {MAX_TASK_RECOVERIES}): the worker running this step \
                         died before finishing, every time"
                    ),
                )
                .await;
                continue;
            }

            // The crash boundary of this step's own session is THIS pass's to
            // repair, because this pass is what re-dispatches the step. The
            // boot resume scan hands every team session back here
            // (`resume_coordinator::has_own_scheduler`) precisely so the two
            // never write into one log; if this pass skipped it nobody would,
            // and the next attempt's replay would silently drop every tool call
            // the crash caught in flight — while the recovery section told the
            // member to "reuse work already done".
            //
            // Before the reset, not after: once the row is `Pending` the
            // dispatcher may claim it on the same tick, and a repair racing a
            // live run would append a `RunFinished` into the middle of it.
            if !self.repair_and_stamp_orphan(&task).await {
                continue;
            }

            // A pause that landed while this step was in flight recorded its
            // intent and nothing else (the run could not be stopped). Honour
            // it now: park the step instead of re-dispatching it. The stamp
            // stays on the row — `workflow(action='resume')` restores Pending
            // and clears it in one write, which is the ONLY thing that returns
            // this row to janitor visibility (`Paused` is invisible to
            // `reclaim_zombies` and `abandon_orphaned_runs`, both InProgress-
            // scoped).
            let restore = orphan_reset_status(&task);
            if let Err(e) = self
                .coord_store
                .complete_claim(
                    &task,
                    CoordTaskUpdate {
                        status: Some(restore),
                        ..Default::default()
                    },
                )
                .await
            {
                tracing::warn!(task_id = %task.id, error = %e, status = %restore,
                    "dispatcher: reclaim_orphaned status reset failed");
            }
        }
    }

    /// Repair the crashed attempt's session log and stamp what it produced
    /// onto its own run row.
    ///
    /// Best-effort in every direction (P7): a task with no owner (nothing was
    /// ever dispatched, so there is no session), a process with no event store
    /// wired, an unreadable log — each leaves the reclaim itself untouched,
    /// because resetting the row to `Pending` is the part that must happen.
    /// The two failures (an unreadable log, a stamp that would not write) are
    /// logged; the three "nothing to do" returns — no owner, no event store
    /// wired, an attempt that left nothing behind — are silent, so a
    /// deployment without an event store reclaims quietly (and is listed as
    /// such in `session::store::SESSION_EVENT_STORE_READERS`).
    pub(in crate::tasks::coordination) async fn repair_and_stamp_orphan(
        &self,
        task: &CoordTask,
    ) -> bool {
        let Some(owner) = task.owner.as_deref() else {
            return true;
        };
        let Some(store) = crate::session::store::global_session_event_store() else {
            return true;
        };
        let session = crate::routing::session_key::SessionKey::task(
            owner,
            crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
            &task.id,
        );
        let summary = match repair_crashed_attempt(
            store.as_ref(),
            &session,
            task.claim_id.as_ref().map(|id| id.as_str()),
        )
        .await
        {
            Ok(Some(summary)) => summary,
            Ok(None) => return true,
            Err(SessionError::ReplayInProgress) => return false,
            Err(e) => {
                tracing::warn!(task_id = %task.id, error = %e,
                    "dispatcher: crash-boundary repair of the member session failed");
                return true;
            }
        };
        if let Err(e) = self
            .coord_store
            .stamp_abandoned_run_summary(task, &summary)
            .await
        {
            tracing::warn!(task_id = %task.id, error = %e,
                "dispatcher: stamping the crashed attempt's partial output failed");
        }
        true
    }

    /// Surface tasks silently stalled in `WaitingReview` past the TTL.
    ///
    /// The sibling janitor to [`Self::reclaim_zombies`] for the review gate. A
    /// review-gated task parks in `WaitingReview` after its run and waits for the
    /// lead to call `workflow_step_review` / `task_review`. Nothing reaps it —
    /// both reclaim passes only touch `InProgress` — so a review that never
    /// arrives stalls the task and its whole downstream DAG branch **silently**.
    /// This pass makes that visible: once per park, for each task whose wait
    /// exceeds `zombie_ttl_secs` (reused as the review-stall threshold — no new
    /// knob), it logs a warning AND stamps `stale_review_warned_at` into the
    /// task metadata. The stamp is doing double duty:
    ///
    /// * **Durable dedup** — a stamp at/after the current run's `started_at`
    ///   means this park was already warned; it survives restarts (the
    ///   in-memory set it replaced re-warned after every restart) and needs no
    ///   pruning pass (a later re-run re-stamps `started_at`, re-arming the
    ///   warning naturally).
    /// * **Leader delivery (R5)** — the metadata write goes through
    ///   `update_task`, which re-emits `TeamTaskUpdated{waiting_review}`; the
    ///   existing `TeamNotifier` turns that into a leader-inbox reminder. The
    ///   stall signal finally reaches an actor who can act on it, instead of a
    ///   server log nobody reads.
    ///
    /// It deliberately takes **no** corrective action: the approve/reject verdict
    /// is the lead LLM's call (R7); this only makes the wait visible.
    pub(super) async fn warn_stale_reviews(self: &Arc<Self>) {
        let ttl = self.config.zombie_ttl_secs;
        if ttl == 0 {
            return; // reuse the zombie-detection kill-switch
        }

        let waiting = match self
            .coord_store
            .select_tasks(
                CoordTaskFilter {
                    status: Some(CoordTaskStatus::WaitingReview),
                    ..Default::default()
                },
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: list waiting_review tasks failed");
                return;
            }
        };

        let now = Self::now_epoch();
        for task in &waiting {
            if !is_dispatcher_managed(task) {
                continue; // team_delegate-owned reviews are the caller's problem
            }
            if !is_stale_review(task, now, ttl) {
                continue;
            }
            // Once per park: a stamp at/after this run's start means the
            // current wait was already surfaced (started_at is re-stamped on
            // every re-claim, so a task that returns to review re-arms).
            let started = task.started_at.unwrap_or(0);
            if read_stale_review_warned_at(&task.metadata).is_some_and(|w| w >= started) {
                continue;
            }
            let waited = now.saturating_sub(task.started_at.unwrap_or(now));
            tracing::warn!(
                task_id = %task.id,
                waited_secs = waited,
                zombie_ttl_secs = ttl,
                "dispatcher: task stalled in waiting_review past TTL — lead review never arrived (verdict is the lead's call; not auto-resolving)"
            );
            // Stamp + re-emit (the fresh row from list_tasks is the metadata
            // base — this pass runs before any claim could race it).
            if let Err(e) = self
                .coord_store
                .update_task(
                    &task.id,
                    CoordTaskUpdate {
                        metadata: Some(TaskMetadataUpdate(with_stale_review_warned_at(
                            serde_json::Value::Null,
                            now,
                        ))),
                        ..Default::default()
                    },
                )
                .await
            {
                // Not stamped → next tick warns again; noisy but never silent.
                tracing::warn!(task_id = %task.id, error = %e, "dispatcher: failed to stamp stale-review warning");
            }
        }
    }

    pub(in crate::tasks::coordination) async fn member_running(
        &self,
        claim: &crate::tasks::coordination::ClaimId,
    ) -> bool {
        self.context
            .execution_adapter()
            .get_status(claim.as_str())
            .await
            .is_some_and(|status| {
                status.run_id == claim.as_str()
                    && matches!(
                        status.state,
                        crate::gateway::execution_engine::RunState::Running
                    )
            })
    }

    /// Adopt an executor already in flight. The watcher owns its slot until
    /// actual exit, including the interval between cancellation and shutdown.
    pub(in crate::tasks::coordination) async fn track_recovered(
        self: &Arc<Self>,
        task: &crate::tasks::coordination::ClaimedTask,
        session: Option<String>,
    ) {
        use tokio_util::{sync::CancellationToken, task::TaskTracker};
        let id = task.id.clone();
        let claim = task.claim_id().clone();
        let attempt = (id.clone(), claim.clone());
        let mut running = self.running.lock().await;
        if running.contains_key(&id) {
            return;
        }
        running.insert(
            id.clone(),
            (task.owner.clone().unwrap_or_default(), claim.clone()),
        );
        let permit = self.semaphore.clone().try_acquire_owned().ok();
        let cancel = session.as_ref().map(|_| CancellationToken::new());
        let token = cancel.clone();
        let scheduler = self.clone();
        let completion = TaskTracker::new();
        let child = completion.spawn(async move {
            let _permit = permit;
            if let (Some(session), Some(cancel)) = (session, token) {
                let tracker = scheduler.context.subagents().tracker();
                let scope = Some(session.as_str());
                let dispatch = claim.as_str();
                let mut stopping = false;
                while tracker.running_meta(dispatch, scope).is_some() {
                    tokio::select! {
                        _ = cancel.cancelled(), if !stopping => {
                            stopping = true;
                            tracker.cancel_in_scope(dispatch, scope);
                        },
                        _ = tracker.wait(dispatch, scope, std::time::Duration::from_secs(30)) => {},
                    }
                }
            } else {
                while scheduler.member_running(&claim).await {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
            let mut running = scheduler.running.lock().await;
            if running
                .get(&id)
                .is_some_and(|(_, current)| *current == claim)
            {
                running.remove(&id);
            }
            drop(running);
            scheduler.signal();
        });
        self.track_child(
            task.metadata.get("workflow_run_id").is_some(),
            task.metadata.get("swarm_run_id").is_some(),
            Some(attempt),
            completion,
            child,
            cancel,
            true,
        );
    }

    /// Close interrupted runs by run ID, including runs on terminal tasks.
    /// The sweep runs before this turn claims new work. Workers register their
    /// attempt IDs before spawning and clear those entries after settlement.
    pub(super) async fn abandon_orphaned_runs(self: &Arc<Self>) {
        let mut live: Vec<String> = self
            .running
            .lock()
            .await
            .values()
            .map(|(_, id)| id.as_str().to_owned())
            .collect();
        // A temporarily unavailable executor or a failed recovery read must
        // leave the run available for the next reconciliation pass.
        let active = match self
            .coord_store
            .select_tasks(
                CoordTaskFilter {
                    status: Some(CoordTaskStatus::InProgress),
                    ..Default::default()
                },
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error,"dispatcher: cannot verify active claims");
                return;
            }
        };
        live.extend(
            active
                .into_iter()
                .filter(is_dispatcher_managed)
                .filter_map(|t| t.claim_id.map(|id| id.0)),
        );
        match self.coord_store.abandon_orphaned_runs(&live).await {
            Ok(0) => {}
            Ok(n) => {
                tracing::info!(
                    closed = n,
                    "dispatcher: closed orphaned running run rows as abandoned"
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: abandon_orphaned_runs failed");
            }
        }
    }

    /// Stop an exact member attempt after its task becomes terminal or is replaced.
    pub(super) async fn cancel_runs_of_terminal_tasks(self: &Arc<Self>) {
        use crate::gateway::execution_engine::ExecutionError;
        let running: Vec<_> = self
            .running
            .lock()
            .await
            .iter()
            .map(|(id, (_, claim))| (id.clone(), claim.clone()))
            .collect();
        for (task_id, claim) in running {
            let should_stop = match self.coord_store.get_task(&task_id).await {
                Ok(Some(task)) => {
                    task.status.is_terminal() || task.claim_id.as_ref() != Some(&claim)
                }
                Ok(None) => true,
                Err(error) => {
                    tracing::warn!(%task_id, %error, "dispatcher: cancel sweep could not read task");
                    continue;
                }
            };
            if should_stop {
                if let Some(token) = self
                    .children
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .find(|child| child.attempt.as_ref().is_some_and(|(_, id)| id == &claim))
                    .and_then(|child| child.personal.clone())
                {
                    token.cancel();
                    continue;
                }
                match self
                    .context
                    .execution_adapter()
                    .cancel(claim.as_str())
                    .await
                {
                    Ok(()) => {
                        tracing::info!(%task_id, run_id = %claim.as_str(), "dispatcher: cancelled member run")
                    }
                    Err(ExecutionError::RunNotFound(_)) => {}
                    Err(error) => {
                        tracing::warn!(%task_id, %error, "dispatcher: could not cancel member run")
                    }
                }
            }
        }
    }

    /// Re-deliver clarify questions stranded by a crash between park and send.
    ///
    /// `handle_clarify_task` parks the task `Paused` (with a
    /// `clarify_delivery_pending` stamp) BEFORE delivering the question — if
    /// the daemon dies in that window, the row stays Paused with a question
    /// nobody ever received, dependents stay Blocked, and no other janitor
    /// looks at Paused. This pass resets such tasks (past a short grace, so a
    /// live in-flight delivery is never raced) back to `Pending`; the normal
    /// selection loop then re-runs the delivery. A clarify task whose
    /// delivery WAS confirmed carries `clarify_delivered_at` instead and is
    /// left parked awaiting its answer; one an operator manually paused
    /// carries neither stamp and is never touched (their pause, their
    /// resume). Purely mechanical (R10 — a crash-recovery reset, no
    /// reasoning).
    pub(super) async fn redeliver_stalled_clarify(self: &Arc<Self>) {
        /// A pending stamp younger than this is assumed to be a live delivery
        /// still in flight on this process; older means the delivering tick
        /// died. Generous — a channel send is sub-second.
        const REDELIVERY_GRACE_SECS: u64 = 60;

        let paused = match self
            .coord_store
            .select_tasks(
                CoordTaskFilter {
                    status: Some(CoordTaskStatus::Paused),
                    ..Default::default()
                },
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: redeliver_stalled_clarify list_tasks failed");
                return;
            }
        };

        let now = Self::now_epoch();
        for task in paused {
            if !is_dispatcher_managed(&task) || !crate::workflow::clarify::is_clarify_task(&task) {
                continue;
            }
            let Some(pending_at) =
                crate::workflow::clarify::clarify_delivery_pending_at(&task.metadata)
            else {
                continue; // delivered (awaiting answer) or manually paused
            };
            // A durable notice retries independently, without charging another claim.
            match self.coord_store.task_run(&task.id).await {
                Ok(Some(spec)) if !spec.authorization_digest.is_empty() => continue,
                Err(_) => continue,
                Ok(_) => (),
            }
            if now.saturating_sub(pending_at) < REDELIVERY_GRACE_SECS {
                continue; // possibly a live delivery on this very tick
            }
            tracing::warn!(
                task_id = %task.id,
                parked_secs = now.saturating_sub(pending_at),
                "dispatcher: clarify question parked but never delivered (crash window) — resetting for re-delivery"
            );
            let patch = serde_json::json!({
                crate::workflow::CLARIFY_DELIVERY_PENDING_KEY: serde_json::Value::Null
            });
            if let Err(e) = self
                .coord_store
                .complete_claim(
                    &task,
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Pending),
                        metadata: Some(TaskMetadataUpdate(patch)),
                        ..Default::default()
                    },
                )
                .await
            {
                tracing::warn!(task_id = %task.id, error = %e, "dispatcher: clarify re-delivery reset failed");
            }
        }
    }

    /// Fail clarify questions that were delivered to the channel and never
    /// answered past a generous grace window — the no-answer twin of
    /// [`redeliver_stalled_clarify`](Self::redeliver_stalled_clarify).
    ///
    /// `handle_clarify_task` parks a delivered question `Paused` with a
    /// `clarify_delivered_at` stamp and waits for the user's reply. The
    /// inbound router consumes a session reply when one arrives, so a
    /// responsive user never trips this pass; a user who walks away (closed
    /// the chat, lost the notification, abandoned the run) leaves the task
    /// parked forever, dependents stuck in `Blocked`, and no other janitor
    /// ever looks at it. The same DAG-stall shape the re-delivery janitor
    /// prevents for the pre-delivery crash window.
    ///
    /// Deliberately generous — `ask_user`'s own 600 s timeout is for a single
    /// turn; a workflow run is by definition multi-step and the user has more
    /// context, so a day is the right shape (a slow approval of a long-running
    /// pipeline should not be punished). `0` disables the pass entirely —
    /// same convention as `DispatcherConfig::zombie_ttl_secs`. Operates only
    /// on rows carrying the `clarify_delivered_at` stamp: redelivery rows
    /// (`clarify_delivery_pending`) belong to the sibling janitor, and rows
    /// with neither stamp are an operator's deliberate pause.
    pub(super) async fn fail_unanswered_clarify(self: &Arc<Self>) {
        /// Default grace window: 24 hours. Matches `ask_user`'s generous shape
        /// rather than its 600 s default — a workflow run waits for a user
        /// who is reviewing a long pipeline, not for a single-turn question.
        /// Tunable per-deployment by changing the constant; promote to a
        /// `DispatcherConfig` field only when a real second tuning request
        /// shows up (the rule from `zombie_ttl_secs`'s introduction).
        const NO_ANSWER_GRACE_SECS: u64 = 86_400;

        let paused = match self
            .coord_store
            .select_tasks(
                CoordTaskFilter {
                    status: Some(CoordTaskStatus::Paused),
                    ..Default::default()
                },
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: fail_unanswered_clarify list_tasks failed");
                return;
            }
        };

        let now = Self::now_epoch();
        for task in paused {
            if !is_dispatcher_managed(&task) || !crate::workflow::clarify::is_clarify_task(&task) {
                continue;
            }
            if !should_fail_unanswered_clarify(&task.metadata, now, NO_ANSWER_GRACE_SECS) {
                continue;
            }
            tracing::warn!(
                task_id = %task.id,
                unanswered_secs = now.saturating_sub(
                    crate::workflow::clarify::clarify_delivered_at(&task.metadata).unwrap_or(0)
                ),
                "dispatcher: clarify question delivered but never answered — failing so dependents unblock"
            );
            self.fail_task(
                &task,
                "clarify step was delivered but the user did not answer within the grace window; \
                 failing so downstream steps do not stay Blocked forever (the workflow run is \
                 still listed under `runs` — re-arm via workflow(action='rerun_failed') or \
                 `workflow_step_review(action='retry')` after the question is answered offline)",
            )
            .await;
        }
    }
}

/// Free predicate for [`TaskScheduler::fail_unanswered_clarify`] — a row is
/// eligible to be failed for no-answer timeout iff it carries the
/// `clarify_delivered_at` stamp AND that stamp is at least `grace_secs`
/// seconds in the past. Rows without the stamp are either still in the
/// pre-delivery crash window (owned by `redeliver_stalled_clarify`) or were
/// paused by an operator by hand (deliberate — never auto-fail those).
///
/// Free function so the rule is testable without a dispatcher, a registry
/// and the process-wide event-store slot; the caller resolves all three.
#[must_use]
pub(super) fn should_fail_unanswered_clarify(
    metadata: &serde_json::Value,
    now_epoch: u64,
    grace_secs: u64,
) -> bool {
    let Some(delivered_at) = crate::workflow::clarify::clarify_delivered_at(metadata) else {
        return false; // not delivered yet, or operator-paused
    };
    now_epoch.saturating_sub(delivered_at) >= grace_secs
}

/// Answer the dangling calls of a crash-interrupted member run, close the run
/// marker it left open, and render what it managed to produce.
///
/// A free function over the store rather than a method so the rule is testable
/// without a dispatcher, a registry and the process-wide event-store slot; the
/// caller resolves both.
///
/// The sentence is the *dispatcher's* vocabulary on purpose — `session::
/// boundary_repair` knows nothing about "attempts" or "steps", and
/// `build_recovery_section` prints this text under "partial output
/// (incomplete)" to the NEXT attempt of the same step.
///
/// # Errors
///
/// Propagates the store's errors and the reducer's refusal. `Ok(None)` means
/// the attempt genuinely left nothing behind, which is a different answer from
/// "its log could not be read" — collapsing the two would stamp an empty
/// summary onto a row whose real state is unknown.
pub(super) async fn repair_crashed_attempt(
    store: &dyn SessionEventStore,
    session: &SessionId,
    dispatch_id: Option<&str>,
) -> Result<Option<String>, SessionError> {
    let Some(report) = repair_abandoned_attempt(store, session, dispatch_id).await? else {
        return Ok(None);
    };
    if report.deferred > 0 {
        return Err(SessionError::ReplayInProgress);
    }
    let progress = &report.progress;
    if progress.tool_calls_dispatched == 0
        && progress.assistant_messages == 0
        && report.appended == 0
    {
        return Ok(None);
    }

    let mut out = format!(
        "interrupted by a daemon restart after {} assistant message(s), \
         {}/{} tool call(s) answered",
        progress.assistant_messages, progress.tool_calls_answered, progress.tool_calls_dispatched
    );
    if report.appended > 0 {
        out.push_str(&format!(
            "; {} call(s) were still in flight when it died and their outcome is unknown",
            report.appended
        ));
    }
    if let Some(text) = report.last_assistant.as_deref() {
        out.push_str("\nLast recorded output:\n");
        out.push_str(text);
    }
    Ok(Some(out))
}

#[cfg(test)]
mod unanswered_clarify_tests {
    use super::should_fail_unanswered_clarify;
    use crate::workflow::clarify::{CLARIFY_DELIVERED_AT_KEY, CLARIFY_DELIVERY_PENDING_KEY};

    /// A row with no `clarify_delivered_at` stamp is not "delivered and
    /// unanswered" — either delivery never confirmed (owned by the
    /// redelivery janitor) or an operator paused the row by hand.
    #[test]
    fn rows_without_a_delivery_stamp_are_never_failed() {
        let delivered_at = 1_700_000_000_u64;
        let grace = 60_u64;
        // Redelivery-row stamp present: must NOT be failed by this janitor.
        let pending_only = serde_json::json!({
            CLARIFY_DELIVERY_PENDING_KEY: delivered_at,
        });
        assert!(
            !should_fail_unanswered_clarify(&pending_only, delivered_at + grace + 1, grace),
            "delivery-pending rows belong to redeliver_stalled_clarify"
        );
        // Empty metadata: an operator's manual pause.
        let empty = serde_json::json!({});
        assert!(
            !should_fail_unanswered_clarify(&empty, delivered_at + grace + 1, grace),
            "operator-paused rows (no stamps) are deliberate, never auto-fail"
        );
    }

    /// Delivered recently: the user might still be reading. The grace
    /// window must absorb any plausible interaction delay.
    #[test]
    fn recently_delivered_rows_are_not_failed() {
        let delivered_at = 1_700_000_000_u64;
        let grace = 60_u64;
        let metadata = serde_json::json!({
            CLARIFY_DELIVERED_AT_KEY: delivered_at,
        });
        assert!(
            !should_fail_unanswered_clarify(&metadata, delivered_at, grace),
            "delivered right now is never failed"
        );
        assert!(
            !should_fail_unanswered_clarify(&metadata, delivered_at + grace - 1, grace),
            "one second before grace elapses is still in grace"
        );
    }

    /// Delivered longer ago than the grace window: the user is gone or
    /// ignoring the prompt. The row is eligible to be failed so dependents
    /// stop waiting.
    #[test]
    fn rows_past_the_grace_window_fail() {
        let delivered_at = 1_700_000_000_u64;
        let grace = 60_u64;
        let metadata = serde_json::json!({
            CLARIFY_DELIVERED_AT_KEY: delivered_at,
        });
        assert!(
            should_fail_unanswered_clarify(&metadata, delivered_at + grace, grace),
            "exactly at grace: fail"
        );
        assert!(
            should_fail_unanswered_clarify(&metadata, delivered_at + grace + 1, grace),
            "past grace: fail"
        );
        assert!(
            should_fail_unanswered_clarify(&metadata, delivered_at + 24 * 60 * 60, grace,),
            "24 h past delivery (the actual default grace): fail"
        );
    }

    /// A non-numeric stamp is malformed metadata; `clarify_delivered_at`
    /// reads it as `None` and the predicate then refuses to act on it.
    /// Mirrors the lenient reader in `workflow::clarify` — a corrupted
    /// stamp never triggers a destructive auto-fail.
    #[test]
    fn malformed_delivery_stamp_is_not_failed() {
        let grace = 60_u64;
        let metadata = serde_json::json!({
            CLARIFY_DELIVERED_AT_KEY: "right now",
        });
        assert!(
            !should_fail_unanswered_clarify(&metadata, u64::MAX, grace),
            "a non-numeric stamp is None per the lenient reader; never fails"
        );
    }
}

#[cfg(test)]
mod crashed_attempt_tests {
    use super::repair_crashed_attempt;
    use crate::session::events::{MessageContent, SessionEvent, TurnId};
    use crate::session::service::SessionId;
    use crate::session::store::{migrate_add_session_events, SessionEventStore, SqliteEventStore};
    use std::sync::Arc;

    fn store_and_session() -> (Arc<dyn SessionEventStore>, SessionId) {
        let conn = rusqlite::Connection::open_in_memory().expect("sqlite");
        migrate_add_session_events(&conn).expect("migrate");
        let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
        let sid = crate::routing::session_key::SessionKey::task(
            "worker",
            crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
            format!("task-{}", uuid::Uuid::new_v4()),
        );
        (store, sid)
    }

    async fn seed(store: &Arc<dyn SessionEventStore>, sid: &SessionId, evs: &[SessionEvent]) {
        for (i, ev) in evs.iter().enumerate() {
            store
                .append(sid, (i + 1) as u64, ev, 10 * (i as i64 + 1))
                .await
                .expect("append");
        }
    }

    fn assistant(text: &str) -> SessionEvent {
        SessionEvent::AssistantMessage {
            turn_id: TurnId::new_v4(),
            content: MessageContent {
                text: text.to_string(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: 20,
            model: None,
            model_provider: None,
            model_generation: None,
        }
    }

    /// The re-dispatching scheduler repairs the crash boundary of the attempt
    /// it is about to replace, and hands back a sentence with enough in it to
    /// be worth printing under "partial output (incomplete)".
    ///
    /// RED without the `repair_and_close_abandoned` call: the log keeps a
    /// `tool_use` with no `tool_result` (the next attempt's replay drops it
    /// silently) and an open `RunStarted` (every later boot re-classifies the
    /// session `Interrupted`).
    #[tokio::test]
    async fn task10_round1_claimed_orphan_repairs_and_keeps_summary() {
        use crate::tasks::coordination::{
            recovery::tests::{claim, reopen},
            CoordTaskStatus, CoordTaskStore,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sqlite");
        let db = reopen(&path).await;
        let sent = claim(&db).await;
        assert!(db.begin_dispatch(&sent).await.unwrap());
        let store: Arc<dyn SessionEventStore> = crate::session::store::install_test_event_store();
        let sid = crate::routing::session_key::SessionKey::task(
            "worker",
            crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
            &sent.id,
        );
        seed(
            &store,
            &sid,
            &[
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: sent.claim_id().as_str().into(),
                    at: 10,
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
                assistant("read the spec, starting the edit"),
                SessionEvent::ToolCallRequested {
                    identity: None,
                    turn_id: TurnId::new_v4(),
                    call_id: "c1".into(),
                    name: "file_write".into(),
                    input: serde_json::json!({}),
                    at: 30,
                },
            ],
        )
        .await;

        drop(db);
        let db = reopen(&path).await;
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), db.clone()).await;
        scheduler.dispatch_once().await;
        let events = store.load_all_events(&sid).await.unwrap();
        assert!(events
            .iter()
            .any(|r| matches!(&r.event,SessionEvent::ToolError{call_id,..} if call_id=="c1")));
        assert!(events.iter().any(|r|matches!(&r.event,SessionEvent::RunFinished{run_id,..} if run_id==sent.claim_id().as_str())));
        assert_eq!(
            db.get_task(&sent.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Paused
        );
        let runs = db.list_task_runs(&sent.id).await.unwrap();
        let summary = runs[0].summary.as_deref().unwrap();
        assert!(summary.contains("outcome is unknown") && summary.contains("read the spec"));
    }
    #[tokio::test]
    async fn a_crashed_member_run_is_repaired_closed_and_summarised() {
        let (store, sid) = store_and_session();
        seed(
            &store,
            &sid,
            &[
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: "member-run".into(),
                    at: 10,
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
                assistant("read the spec, starting the edit"),
                SessionEvent::ToolCallRequested {
                    identity: None,
                    turn_id: TurnId::new_v4(),
                    call_id: "c1".into(),
                    name: "file_write".into(),
                    input: serde_json::json!({}),
                    at: 30,
                },
            ],
        )
        .await;

        let summary = repair_crashed_attempt(store.as_ref(), &sid, None)
            .await
            .expect("legal log")
            .expect("the attempt left something behind");
        assert!(
            summary.contains("0/1 tool call(s) answered"),
            "the counters name what actually landed: {summary}"
        );
        assert!(
            summary.contains("outcome is unknown"),
            "the in-flight call is named as unknown, not as landed: {summary}"
        );
        assert!(
            summary.contains("read the spec, starting the edit"),
            "the member's own last words are the partial output: {summary}"
        );

        let events = store.load_all_events(&sid).await.expect("load");
        let repair_at = events
            .iter()
            .position(
                |r| matches!(&r.event, SessionEvent::ToolError { call_id, .. } if call_id == "c1"),
            )
            .expect("the dangling call was answered");
        // The verdict, not merely the marker: a `RunFinished` carrying any
        // other outcome would tell the next reader this attempt reached a
        // terminal state of its own, when in fact its process disappeared.
        let closed_at = events
            .iter()
            .position(|r| {
                matches!(
                    &r.event,
                    SessionEvent::RunFinished { run_id, outcome, .. }
                        if run_id == "member-run"
                            && *outcome == crate::session::events::RunOutcome::Abandoned
                )
            })
            .expect("the run marker the crash left open was closed as Abandoned");
        // Order matters as much as presence: closing the run first would put
        // the repair for a call the run dispatched *after* its own end marker,
        // and the next reduction would charge it to whatever run comes next.
        assert!(
            repair_at < closed_at,
            "the orphan tool call is answered before the run marker closes \
             (repair at {repair_at}, close at {closed_at})"
        );
    }

    /// A step whose worker died before it did anything has nothing to say, and
    /// an empty summary must not be stamped onto its row: "this attempt left
    /// nothing behind" and "I could not read its log" are different answers.
    #[tokio::test]
    async fn an_attempt_that_produced_nothing_reports_nothing() {
        let (store, sid) = store_and_session();
        seed(
            &store,
            &sid,
            &[SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: "member-run".into(),
                at: 10,
                project_root: None,
                envelope: None,
                telecom_provenance:
                    crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
            }],
        )
        .await;

        assert_eq!(
            repair_crashed_attempt(store.as_ref(), &sid, None)
                .await
                .expect("legal log"),
            None
        );
    }
}
