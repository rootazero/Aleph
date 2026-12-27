//! One wake loop, fair queue and claim lifecycle for coordination tasks.

mod failure;
mod reclaim;
mod select;
mod settle;

use crate::teams::dispatcher::{schedule::authority, MemberRunOutcome, MemberRunStatus};
use futures::FutureExt;
pub use select::{
    is_dispatcher_managed, is_zombie, orphan_reset_status, select_schedulable,
    MANAGED_BY_DISPATCHER, MANAGED_BY_KEY,
};
use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use tokio::sync::{Mutex, Notify, Semaphore};

use crate::gateway::channel_registry::ChannelRegistry;
use crate::gateway::context::GatewayContext;
use crate::sync_primitives::Arc;
use crate::tasks::coordination::retry::is_retry_eligible;
use crate::tasks::coordination::timeout::effective_timeout_secs;
use crate::tasks::coordination::{ClaimId, CoordTaskId, CoordTaskStore};
use crate::tasks::coordination::{
    ClaimedTask, CoordTask, CoordTaskFilter, CoordTaskStatus, CoordTaskUpdate, ScheduledClaim,
    ScheduledRunOutcome, SettlementDisposition,
};
use crate::teams::artifacts::ArtifactStore;
use crate::teams::context::TeamInboxContextProvider;
use crate::teams::store::TeamStore;

#[derive(Clone, Debug, PartialEq, Eq)]
enum StepTarget {
    Personal(crate::agents::RolePin),
    Member { team_id: String, agent_id: String },
    Clarify,
    Collect,
}

impl StepTarget {
    fn personal(task: &CoordTask, spec: &super::run::RunSpec) -> Option<Self> {
        if !matches!(spec.target, super::run::RunTarget::Personal { .. })
            || spec.snapshot["launch_version"] != 1
        {
            return None;
        }
        let step = task.metadata[crate::workflow::WORKFLOW_STEP_KEY].as_str()?;
        if crate::workflow::clarify::is_clarify_task(task) {
            return Some(Self::Clarify);
        }
        if task.owner.as_deref() == Some(crate::workflow::COLLECT_OWNER)
            && task
                .metadata
                .get(crate::workflow::COLLECT_META_KEY)
                .is_some()
        {
            return Some(Self::Collect);
        }
        let role = if spec.kind == super::run::RunKind::Swarm {
            task.owner.as_deref()?
        } else {
            step
        };
        let pin = serde_json::from_value(spec.snapshot["roles"][role].clone()).ok()?;
        Self::for_task(task, false, Some(&pin))
    }
    // A pin must come from the verified binding, never from editable task metadata.
    fn for_task(
        task: &CoordTask,
        teams_available: bool,
        pin: Option<&crate::agents::RolePin>,
    ) -> Option<Self> {
        if task.team_id.is_none() {
            return pin.cloned().map(Self::Personal);
        }
        if !teams_available || pin.is_some() {
            return None;
        }
        let team_id = task.team_id.as_ref().filter(|id| !id.is_empty())?;
        let owner = task.owner.as_ref()?;
        Some(if crate::workflow::clarify::is_clarify_task(task) {
            Self::Clarify
        } else if owner == crate::workflow::COLLECT_OWNER
            && task
                .metadata
                .get(crate::workflow::COLLECT_META_KEY)
                .is_some()
        {
            Self::Collect
        } else {
            Self::Member {
                team_id: team_id.clone(),
                agent_id: owner.clone(),
            }
        })
    }
}

/// How many times a task may be recovered from a **crash** (its worker
/// vanished mid-run and `reclaim_orphaned` looped it back to `Pending`)
/// before the dispatcher gives up and fails it terminally.
///
/// Distinct from [`DispatcherConfig::default_max_retries`], which bounds
/// *clean* attempt failures. A crash orphan deliberately spends no retry
/// budget, and `reclaim_orphaned` re-stamps `started_at` on every
/// re-dispatch — so `zombie_ttl_secs` can never see the age accumulate and a
/// task that reliably kills its worker was re-dispatched without any bound at
/// all. Counted by
/// [`recovery_abandons_since`](crate::tasks::coordination::retry::recovery_abandons_since),
/// which shares the `retry_budget_reset_at` anchor, so an operator hard-retry
/// re-arms this ceiling exactly as it re-arms the retry ladder.
///
/// `2` mirrors the reference implementation's `MAX_RECOVERIES`: two free
/// recoveries, terminal on the third crash. `0` fails the first crash orphan.
///
/// Deliberately a constant rather than a [`DispatcherConfig`] field: the boot
/// site builds that struct with an exhaustive literal in the `aleph-server`
/// bin crate, so a new field cannot be added from here without editing it.
/// See the parked follow-up in the round report.
pub const MAX_TASK_RECOVERIES: u32 = 2;

/// Tunables for the dispatcher loop.
#[derive(Debug, Clone)]
pub struct DispatcherConfig {
    /// Maximum number of member tasks executing concurrently.
    pub max_concurrent: usize,
    /// A task lock older than this (seconds) is considered stale.
    pub lock_ttl_secs: u64,
    /// Per-task execution timeout (seconds).
    pub task_timeout_secs: u64,
    /// Fallback wake interval (seconds) — catches any missed signal.
    pub fallback_tick_secs: u64,
    /// A task that has been `InProgress` for longer than this (seconds) and is
    /// not running in this process is declared a **zombie** and force-failed.
    /// Acts as a safety net for the rare window where a worker process dies
    /// after the `run_task` spawn but before the outcome-recording code runs —
    /// in that case `reclaim_orphaned` would loop it back to Pending forever.
    ///
    /// Inspired by `ClawTeam`'s `list_zombie_agents(max_hours=2.0)`. Default
    /// is generous (2 hours) — set lower for short-task workloads, but never
    /// below `task_timeout_secs` or healthy long-running tasks get clobbered.
    pub zombie_ttl_secs: u64,
    /// Maximum concurrent tasks a *single owner* (agent / ACP member) may hold
    /// at once. `0` disables the hard cap.
    ///
    /// Independent of [`Self::max_concurrent`], which bounds the **process**.
    /// This bounds each **agent** so one owner cannot monopolise the whole
    /// concurrency pool and starve other team members — the multi-agent
    /// fairness guarantee. Maps to openclaw's per-lane `maxConcurrent` and
    /// hermes' per-source limit, where each owner is a lane.
    ///
    /// Note: even with the hard cap disabled (`0`), the scheduler still applies
    /// **load-balanced round-robin** across owners so freed slots prefer the
    /// least-busy agent — see `select_schedulable`.
    pub max_per_owner: usize,
    /// Default number of times a task whose attempt fails (cleanly `Failed` or
    /// `Timeout`) is automatically re-dispatched before being marked terminally
    /// `Failed`. A per-task `max_retries` in the task metadata overrides this.
    ///
    /// On a retry the task is reset to `Pending`; the next tick re-claims it and
    /// the hand-off builder injects the prior attempts as recovery context, so
    /// the resuming member resumes instead of cold-starting (R9 — *how* to
    /// recover lives in the prompt; this is only the mechanical ceiling).
    ///
    /// `0` reproduces the pre-enhancement behaviour (first failure is terminal).
    /// Default `2` = up to **3 total attempts**, mirroring `ClawTeam`'s bounded
    /// retry. Zombies (a worker that vanished, caught by [`Self::zombie_ttl_secs`])
    /// never retry — they have already exhausted their budget.
    pub default_max_retries: u32,
    /// Base delay (seconds) for **exponential retry backoff**. The delay before
    /// the Nth retry is `base * 2^(N-1)`, capped at [`Self::retry_backoff_cap_secs`]
    /// (see [`backoff_secs`](crate::tasks::coordination::retry::backoff_secs)).
    ///
    /// Without backoff a reset task is re-claimed on the very next tick and a
    /// transient failure (rate-limit / overload) spends the whole retry budget
    /// in milliseconds. `0` disables backoff (immediate re-dispatch — the
    /// pre-enhancement behaviour). Default `5`.
    pub retry_backoff_base_secs: u64,
    /// Upper bound (seconds) on a single retry's backoff delay, so exponential
    /// growth cannot push a re-dispatch arbitrarily far out. Default `120`.
    pub retry_backoff_cap_secs: u64,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 4,
            lock_ttl_secs: 900,
            task_timeout_secs: 600,
            fallback_tick_secs: 60,
            zombie_ttl_secs: 7200, // 2 hours — same threshold ClawTeam uses
            // 0 = no hard per-owner cap; load-balanced round-robin still
            // spreads slots across owners regardless of this value.
            max_per_owner: 0,
            // Up to 3 total attempts (initial + 2 retries) before FailedFinal.
            default_max_retries: 2,
            // Exponential backoff: 5s, 10s, 20s, … capped at 2 minutes. Spaces
            // retries so a transient provider error can clear before re-attempt.
            retry_backoff_base_secs: 5,
            retry_backoff_cap_secs: 120,
        }
    }
}

/// The launch and its nested adapter execution share one completion boundary.
#[derive(Clone)]
struct DispatchChild {
    swarm: bool,
    recovered: bool,
    personal: Option<tokio_util::sync::CancellationToken>,
    workflow: bool,
    attempt: Option<(CoordTaskId, ClaimId)>,
    abort: tokio::task::AbortHandle,
    completion: tokio_util::task::TaskTracker,
}

/// Shared scheduler for coordination tasks.
pub struct TaskScheduler {
    tick: Mutex<()>,
    children: std::sync::Mutex<Vec<DispatchChild>>,
    pub(crate) runtime:
        std::sync::OnceLock<std::sync::Weak<crate::tasks::coordination::runtime::CoordRuntime>>,
    pub(crate) coord_store: Arc<dyn CoordTaskStore>,
    pub(crate) team_store: Option<Arc<dyn TeamStore>>,
    pub(crate) artifact_store: Option<Arc<dyn ArtifactStore>>,
    pub(crate) inbox_provider: Option<Arc<TeamInboxContextProvider>>,
    pub(crate) swarm_models: Option<Arc<crate::MultiProviderRegistry>>,
    pub(crate) context: GatewayContext,
    pub(crate) projects: Arc<crate::projects::ProjectStore>,
    pub(crate) config: DispatcherConfig,
    pub(crate) resume: crate::ResumeConfig,
    pub(crate) recovery_slots: Arc<Semaphore>,
    pub(crate) signal: Arc<Notify>,
    pub(crate) semaphore: Arc<Semaphore>,
    /// In-flight attempts indexed by task for scheduling and recovery.
    pub(crate) running: Arc<Mutex<HashMap<CoordTaskId, (String, ClaimId)>>>,
    /// Workflow run ids whose terminal origin-channel notification has been
    /// attempted this process (see `settle`). In-memory claim for
    /// the send window; the durable `workflow_notified` metadata marker makes
    /// delivery once-only across restarts. Pruned each sweep to runs still
    /// live-and-unnotified so it stays bounded.
    pub(crate) notified_workflow_runs: Arc<Mutex<HashSet<String>>>,
    /// Channel registry used to reach a workflow run's originating channel:
    /// delivers a `clarify` step's question, and pushes a settled run's
    /// terminal summary (`settle`). Held as a `OnceCell` because the
    /// registry is injected after the dispatcher is constructed (the same
    /// deferred-injection the tool registry uses). Unset / unfilled → clarify
    /// steps fail with a clear reason rather than stalling the DAG, and the
    /// settle sweep stays silent.
    pub(crate) channels: Option<Arc<tokio::sync::OnceCell<Arc<ChannelRegistry>>>>,
}

impl TaskScheduler {
    /// Construct a dispatcher. `signal` is shared with `task_create` so a newly
    /// created task wakes the loop immediately.
    pub fn new(
        coord_store: Arc<dyn CoordTaskStore>,
        team_store: Option<Arc<dyn TeamStore>>,
        artifact_store: Option<Arc<dyn ArtifactStore>>,
        inbox_provider: Option<Arc<TeamInboxContextProvider>>,
        context: GatewayContext,
        projects: Arc<crate::projects::ProjectStore>,
        config: DispatcherConfig,
        signal: Arc<Notify>,
    ) -> Self {
        let semaphore = Arc::new(Semaphore::new(config.max_concurrent));
        Self {
            tick: Mutex::new(()),
            children: Default::default(),
            runtime: Default::default(),
            coord_store,
            team_store,
            artifact_store,
            inbox_provider,
            swarm_models: None,
            resume: crate::ResumeConfig::default(),
            recovery_slots: Arc::new(Semaphore::new(
                crate::ResumeConfig::default().max_concurrent,
            )),
            context,
            projects,
            config,
            signal,
            semaphore,
            running: Arc::new(Mutex::new(HashMap::new())),
            notified_workflow_runs: Arc::new(Mutex::new(HashSet::new())),
            channels: None,
        }
    }

    /// Wire the channel-registry cell so workflow `clarify` steps can deliver
    /// their question to the user's originating channel once the registry is
    /// injected. Without it, clarify steps fail fast (the rest of the dispatcher
    /// is unaffected).
    pub fn with_clarify_delivery(
        mut self,
        channels: Arc<tokio::sync::OnceCell<Arc<ChannelRegistry>>>,
    ) -> Self {
        self.channels = Some(channels);
        self
    }

    #[must_use]
    pub fn with_resume_config(mut self, resume: crate::ResumeConfig) -> Self {
        // Keep the single manual slot used by ResumeCoordinator when auto-resume is off.
        self.recovery_slots = Arc::new(Semaphore::new(resume.max_concurrent.max(1)));
        self.resume = resume;
        self
    }

    #[must_use]
    pub fn with_swarm_models(mut self, models: Arc<crate::MultiProviderRegistry>) -> Self {
        self.swarm_models = Some(models);
        self
    }
    /// Wake the dispatch loop for one tick.
    pub fn signal(&self) {
        self.signal.notify_one();
    }

    pub(crate) fn track(
        &self,
        workflow: bool,
        attempt: Option<(CoordTaskId, ClaimId)>,
        completion: tokio_util::task::TaskTracker,
        handle: tokio::task::JoinHandle<()>,
    ) {
        self.track_child(workflow, false, attempt, completion, handle, None, false);
    }
    pub(crate) fn track_child(
        &self,
        workflow: bool,
        swarm: bool,
        attempt: Option<(CoordTaskId, ClaimId)>,
        completion: tokio_util::task::TaskTracker,
        handle: tokio::task::JoinHandle<()>,
        personal: Option<tokio_util::sync::CancellationToken>,
        recovered: bool,
    ) {
        let mut children = self
            .children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        children.retain(|child| !child.completion.is_empty());
        children.push(DispatchChild {
            swarm,
            recovered,
            personal,
            workflow,
            attempt,
            completion,
            abort: handle.abort_handle(),
        });
    }

    pub(crate) async fn drain(&self, workflow_only: bool) -> crate::error::Result<()> {
        self.drain_source(if workflow_only { "workflow" } else { "tasks" })
            .await
    }
    pub(crate) async fn drain_source(&self, source: &str) -> crate::error::Result<()> {
        // Membership is captured at launch. Storage may be unavailable during
        // shutdown and must never be needed to find the affected attempts.
        let mut failure = None;
        for timers in [false, true] {
            // An attempt can enqueue a retry before it exits, so snapshot timers last.
            let children: Vec<_> = self
                .children
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|child| {
                    (source != "workflow" || child.workflow)
                        && (source != "swarm" || child.swarm)
                        && (source != "teams" || child.personal.is_none())
                        && child.attempt.is_none() == timers
                })
                .cloned()
                .collect();
            let results = futures::future::join_all(children.into_iter().map(|child| async move {
                if let Some(cancel) = &child.personal {
                    cancel.cancel();
                    child.completion.close();
                    child.completion.wait().await;
                } else if let Some((_, claim)) = &child.attempt {
                    if !child.completion.is_empty() {
                        if let Err(error) = self
                            .context
                            .execution_adapter()
                            .cancel(claim.as_str())
                            .await
                        {
                            // RunNotFound can precede registration. Only actual
                            // completion makes it safe to forget this attempt.
                            if !child.completion.is_empty() {
                                return Err(crate::error::AlephError::other(format!(
                                    "cancel member {}: {error}",
                                    claim.as_str()
                                )));
                            }
                        }
                    }
                }
                if !child.recovered {
                    child.abort.abort();
                }
                child.completion.close();
                child.completion.wait().await;
                if let Some((id, claim)) = child.attempt {
                    let mut running = self.running.lock().await;
                    if running
                        .get(&id)
                        .is_some_and(|(_, current)| *current == claim)
                    {
                        running.remove(&id);
                    }
                }
                Ok(())
            }))
            .await;
            for error in results.into_iter().filter_map(Result::err) {
                failure.get_or_insert(error);
            }
        }
        self.children
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|child| !child.completion.is_empty());
        failure.map_or(Ok(()), Err)
    }

    /// The receiver is owned by this loop and disappears when it exits.
    pub(crate) async fn run_loop(self: Arc<Self>, stop: tokio_util::sync::CancellationToken) {
        use crate::event::{EventType, GlobalBus};
        let mut events = GlobalBus::global().subscribe_broadcast();
        tracing::info!("TaskScheduler loop started");
        loop {
            if stop.is_cancelled() {
                break;
            }
            tokio::select! {
                biased;
                _ = stop.cancelled() => return,
                _ = self.dispatch_once() => (),
            }
            let fallback = tokio::time::sleep(Duration::from_secs(self.config.fallback_tick_secs));
            tokio::pin!(fallback);
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return,
                    _ = self.signal.notified() => break,
                    _ = &mut fallback => break,
                    event = events.recv() => match event {
                        Ok(event) if matches!(event.event.event_type(),EventType::TeamTaskAssigned | EventType::TeamTaskUpdated | EventType::TeamTaskCompleted | EventType::TeamTaskFailed | EventType::TeamDisbanded) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                        Err(_) => return,
                        _ => (),
                    },
                }
            }
        }
    }
}

impl TaskScheduler {
    pub(super) fn available(&self, workflow: bool, personal: bool) -> bool {
        self.runtime.get().is_none_or(|runtime| {
            runtime.upgrade().is_some_and(|r| {
                (personal || r.member_dispatch_available()) && (!workflow || r.workflow_available())
            })
        })
    }

    #[cfg(feature = "test-helpers")]
    pub async fn dispatch_once_for_test(self: &Arc<Self>) {
        self.dispatch_once().await;
    }

    /// One scheduling tick: reconcile, select, claim, launch.
    pub(crate) async fn dispatch_once(self: &Arc<Self>) {
        // Serialize reconciliation with claim registration, including concurrent wakeups.
        let _tick = self.tick.lock().await;
        let teams = self
            .team_store
            .as_ref()
            .filter(|_| self.available(false, false));
        let swarm_runtime = self
            .runtime
            .get()
            .and_then(|r| r.upgrade())
            .filter(|r| r.swarm_available());
        if let Some(runtime) = &swarm_runtime {
            if runtime.workflow_available() {
                if let Ok(db) = runtime.swarm_store().await {
                    let _permit = runtime.admission.read().await;
                    if let Some(store) = db
                        .as_ref()
                        .filter(|_| runtime.workflow_available() && runtime.swarm_available())
                    {
                        if let Err(error) = store
                            .advance_children(runtime.member_dispatch_available())
                            .await
                        {
                            tracing::warn!(%error,"Child run reconciliation failed");
                        }
                    }
                }
            }
            if let Err(error) = self.coordinate_swarm(runtime).await {
                tracing::warn!(%error,"Swarm coordination failed");
            }
        }
        if teams.is_none() && !self.available(true, true) && swarm_runtime.is_none() {
            return;
        }
        // 1. Release locks held longer than the TTL (crashed-runner safety net).
        if let Err(e) = self
            .coord_store
            .release_stale_locks(self.config.lock_ttl_secs)
            .await
        {
            tracing::warn!(error = %e, "dispatcher: release_stale_locks failed");
        }

        // 2a. Force-fail zombie tasks first — they've already exhausted their
        //     budget and would otherwise be looped back to Pending below.
        //     Order matters: zombie detection inspects `started_at` directly,
        //     so it must run before reclaim_orphaned resets it.
        self.reclaim_zombies().await;

        // 2b. Reclaim orphaned in-progress tasks (restart reconciliation).
        self.reclaim_orphaned().await;

        // 2c. Surface tasks silently stalled awaiting lead review. Non-
        //     destructive: warns only, never advances the verdict (R7 — the
        //     approve/reject call is the lead LLM's, not the dispatcher's).
        self.warn_stale_reviews().await;

        // 2d. Push the terminal summary of any freshly-settled workflow run
        //     to its origin channel (R5 — the launching user hears the end of
        //     an autonomous run instead of polling `status`). Once-only via
        //     in-process claim + durable `workflow_notified` marker.
        if let Err(error) = self.deliver_pending_notices().await {
            tracing::warn!(%error, "Run notice sweep failed");
        }
        self.notify_settled_workflow_runs().await;

        // 2e. Reset clarify tasks stranded Paused by a crash between park and
        //     delivery back to Pending so their question is re-delivered
        //     (runs before step 3, so re-delivery can happen this very tick).
        self.redeliver_stalled_clarify().await;

        // 2h. Fail clarify questions that were delivered but never answered
        //     past the grace window — the no-answer twin of 2e. Without this
        //     a user who walks away leaves a workflow run parked forever with
        //     its dependents stuck in `Blocked`; runs after 2e so a row that
        //     gets re-delivered (and therefore has its delivery stamp reset)
        //     is not also failed in the same tick.
        self.fail_unanswered_clarify().await;

        // 2f. Close `running` run rows whose worker is gone (keyed on the
        //     runs table, not task status — the only pass that can see
        //     cancel-then-crash orphans on already-terminal tasks).
        self.abandon_orphaned_runs().await;

        // 2g. Stop the member runs of tasks that went terminal mid-flight.
        //     `cancel` on either tool face can only write the task row; this
        //     is the single place that can reach the live run behind it, so
        //     every present and future cancel surface inherits the effect.
        self.cancel_runs_of_terminal_tasks().await;

        // 3. List schedulable pending tasks. `derive_status` already excludes
        //    tasks with unsatisfied dependencies (those report as Blocked).
        // The configured limit may have been lowered since the children started.
        let available = self.semaphore.available_permits().min(
            self.config
                .max_concurrent
                .saturating_sub(self.running.lock().await.len()),
        );
        let pending = match self
            .coord_store
            .select_tasks(
                CoordTaskFilter {
                    status: Some(CoordTaskStatus::Pending),
                    ..Default::default()
                },
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: list_tasks failed");
                return;
            }
        };

        // Retry-backoff gate (orthogonal to the fairness selection below): a task
        // re-dispatched after a failure carries a `retry_not_before` deadline in
        // its metadata; skip it until that deadline elapses so a transient
        // failure can clear before the next attempt. Tasks that never failed have
        // no deadline and pass through untouched.
        let now = Self::now_epoch();
        let mut bindings = HashMap::new();
        for task in pending.iter().filter(|t| {
            t.team_id.is_none()
                && (t.metadata.get("workflow_run_id").is_some()
                    || t.metadata.get("swarm_run_id").is_some())
        }) {
            if let Ok(Some(spec)) = self.coord_store.task_run(&task.id).await {
                if let Some(target) = StepTarget::personal(task, &spec) {
                    bindings.insert(task.id.clone(), (spec, target));
                }
            }
        }
        let resolve = |task: &CoordTask| {
            bindings
                .get(&task.id)
                .map(|(_, target)| target.clone())
                .or_else(|| StepTarget::for_task(task, teams.is_some(), None))
        };
        let (internal, agents): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .filter(|t| {
                t.owner.as_deref() != Some(super::child_run::CHILD_OWNER)
                    && is_retry_eligible(&t.metadata, now)
            })
            .partition(|t| matches!(resolve(t), Some(StepTarget::Clarify | StepTarget::Collect)));
        let running_snapshot = self
            .running
            .lock()
            .await
            .iter()
            .map(|(id, (owner, _))| (id.clone(), owner.clone()))
            .collect();
        let mut queue =
            select::FairQueue::new(&agents, &running_snapshot, self.config.max_per_owner);
        let mut internal = select::FairQueue::new(&internal, &running_snapshot, 0);
        let mut slots = available;
        while let Some((task, target)) = internal.next_target(resolve).or_else(|| {
            if slots == 0 {
                None
            } else {
                queue.next_target(resolve)
            }
        }) {
            let swarm = task.metadata.get("swarm_run_id").is_some();
            let nested = (swarm || task.metadata.get("workflow_run_id").is_some())
                && matches!(self.coord_store.task_run(&task.id).await,Ok(Some(spec)) if spec.parent_run.is_some());
            if nested
                && !swarm_runtime
                    .as_ref()
                    .is_some_and(|rt| rt.workflow_available())
            {
                continue;
            }
            if swarm {
                let Some(runtime) = swarm_runtime.as_ref() else {
                    continue;
                };
                let Some(session) = task.metadata["origin_session"].as_str() else {
                    continue;
                };
                let Ok(Some(spec)) = self.coord_store.task_run(&task.id).await else {
                    continue;
                };
                if self.swarm_authority(&spec).await.is_err() {
                    if let (Ok(db), Some(id)) = (
                        runtime.swarm_store().await,
                        task.metadata["swarm_run_id"].as_str(),
                    ) {
                        if let Some(store) = db.as_ref() {
                            if let Err(error) =
                                self.pause_unauthorized_swarm(store, id, &spec, None).await
                            {
                                tracing::warn!(%error,"Could not pause unauthorized Swarm");
                            }
                        }
                    }
                    continue;
                }
                if !crate::gateway::goal_budget::swarm_budget_available(
                    self.context.session_store(),
                    session,
                )
                .await
                {
                    if let (Ok(db), Some(id)) = (
                        runtime.swarm_store().await,
                        task.metadata["swarm_run_id"].as_str(),
                    ) {
                        if let Some(store) = db.as_ref() {
                            if let Err(error) = store.wait_for_budget(id, None).await {
                                tracing::warn!(%error,"Could not pause Swarm");
                            }
                        }
                    }
                    continue;
                }
            }
            let workflow = !swarm && matches!(target, StepTarget::Clarify | StepTarget::Collect)
                || task.metadata.get("workflow_run_id").is_some();
            if !self.available(workflow, task.team_id.is_none()) {
                continue;
            }
            let spec = bindings.get(&task.id).map(|(spec, _)| spec.clone());
            let launch = if let Some(spec) = &spec {
                match self.personal_authority(spec).await {
                    Ok(grant) => authority::AuthorizedLaunch::personal(grant),
                    Err(error) => {
                        self.fail_task(&task, &error.to_string()).await;
                        continue;
                    }
                }
            } else {
                let Some(teams) = teams else { continue };
                let Some(launch) = authority::authorize_claim(
                    |subject| crate::scope::authority::resolve(&subject),
                    teams.as_ref(),
                    self.context.session_store().as_ref(),
                    self.coord_store.as_ref(),
                    &task,
                )
                .await
                else {
                    continue;
                };
                launch
            };
            if !self.available(workflow, task.team_id.is_none()) {
                continue;
            }
            let (prepared, owner) = match target {
                StepTarget::Clarify => {
                    self.handle_clarify_task(&task).await;
                    continue;
                }
                StepTarget::Collect => {
                    self.collect_workflow(&task).await;
                    continue;
                }
                StepTarget::Member { team_id, agent_id } => {
                    let Some(teams) = teams else { continue };
                    match self.prepare_member(teams, &team_id, &agent_id).await {
                        Ok(member) => (Some(member), agent_id),
                        Err(reason) => {
                            if self.available(workflow, false) {
                                self.fail_task(&task, &reason).await;
                            }
                            continue;
                        }
                    }
                }
                StepTarget::Personal(pin) => (None, pin.id),
            };
            if !self.available(workflow, task.team_id.is_none()) {
                continue;
            }
            let recovery_slot = match self.coord_store.recovery_pending(&task.id).await {
                Ok(true) => {
                    let Ok(slot) = self.recovery_slots.clone().try_acquire_owned() else {
                        continue;
                    };
                    Some(slot)
                }
                Ok(false) => None,
                Err(error) => {
                    tracing::warn!(%error, task_id = %task.id, "Could not check recovery admission");
                    continue;
                }
            };
            let Ok(permit) = self.semaphore.clone().try_acquire_owned() else {
                break;
            };
            let task = match self
                .coord_store
                .claim_scheduled_task(&task, ScheduledClaim::Run)
                .await
            {
                Ok(Some(claimed)) => claimed,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(task_id = %task.id, %error, "dispatcher: task claim failed");
                    continue;
                }
            };
            // Team members must resolve the previous run's binding before marking a send.
            if prepared.is_none() {
                match self.coord_store.begin_dispatch(&task).await {
                    Ok(true) => (),
                    Ok(false) => continue,
                    Err(error) => {
                        tracing::warn!(task_id=%task.id,%error,"dispatcher: could not mark dispatch");
                        continue;
                    }
                }
            }
            queue.admit(&owner);
            slots -= 1;

            let claim_id = task.claim_id().clone();
            self.running
                .lock()
                .await
                .insert(task.id.clone(), (owner.clone(), claim_id.clone()));
            let task_id = task.id.clone();
            let dispatcher = Arc::clone(self);
            let attempt = (task_id.clone(), claim_id.clone());
            let completion = tokio_util::task::TaskTracker::new();
            let execution = completion.clone();
            let cancel = spec
                .as_ref()
                .map(|_| tokio_util::sync::CancellationToken::new());
            let token = cancel.clone();
            let child = launch.spawn(completion.track_future(async move {
                let result = AssertUnwindSafe(async {
                    let _permit = permit;
                    let _recovery_slot = recovery_slot;
                    let timeout =
                        effective_timeout_secs(&task.metadata, dispatcher.config.task_timeout_secs);
                    match (prepared, spec, token) {
                        (Some(member), None, None) => {
                            if let Some(outcome) = dispatcher
                                .execute_prepared_member(&task, &owner, member, timeout, &execution)
                                .await
                            {
                                dispatcher.settle_attempt(task, Some(owner), outcome).await;
                            }
                        }
                        (None, Some(spec), Some(cancel)) => match dispatcher
                            .execute_personal(&task, &spec, timeout, &cancel)
                            .await
                        {
                            Ok(outcome) => dispatcher.settle_attempt(task, None, outcome).await,
                            Err(reason) => dispatcher.pause_unconfirmed(&task, reason).await,
                        },
                        _ => unreachable!("claim must have exactly one executor"),
                    }
                })
                .catch_unwind()
                .await;
                if let Err(panic) = result {
                    tracing::error!(%task_id, ?panic, "dispatcher member execution panicked");
                }
                let mut running = dispatcher.running.lock().await;
                if running.get(&task_id).is_some_and(|(_, id)| id == &claim_id) {
                    running.remove(&task_id);
                }
                drop(running);
                dispatcher.signal();
            }));
            self.track_child(
                workflow || nested,
                swarm || nested,
                Some(attempt),
                completion,
                child,
                cancel,
                false,
            );
        }
    }

    async fn collect_workflow(&self, task: &CoordTask) {
        use crate::tasks::coordination::acceptance::tolerate_failed_deps;
        use crate::workflow::{WORKFLOW_RUN_ID_KEY, WORKFLOW_STEP_KEY};
        let Some(mut meta) = crate::workflow::collect::collect_task_meta(&task.metadata) else {
            self.fail_task(task, "invalid collect metadata").await;
            return;
        };
        let Some(run) = task.metadata[WORKFLOW_RUN_ID_KEY]
            .as_str()
            .filter(|id| !id.is_empty())
        else {
            self.fail_task(task, "missing collect workflow run").await;
            return;
        };
        // The same deterministic IDs are used by the atomic graph commit.
        fn bound_step<'a>(row: &'a CoordTask, run: &str) -> Option<&'a str> {
            row.metadata[WORKFLOW_STEP_KEY].as_str().filter(|step| {
                !step.is_empty()
                    && crate::tasks::coordination::store::workflow_task_id(run, step) == row.id
            })
        }
        if bound_step(task, run).is_none() || meta.collect_from.is_empty() {
            self.fail_task(task, "invalid collect workflow step").await;
            return;
        }
        let mut outputs = std::collections::BTreeMap::new();
        for id in &task.dependencies {
            let source = match self.coord_store.get_task(id).await {
                Ok(Some(source)) => source,
                Ok(None) => {
                    self.fail_task(task, "missing collect source").await;
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, task_id=%task.id, "collect source unreadable; left pending");
                    return;
                }
            };
            if source.team_id != task.team_id
                || source.metadata[WORKFLOW_RUN_ID_KEY].as_str() != Some(run)
            {
                self.fail_task(task, "collect source outside workflow run")
                    .await;
                return;
            }
            let Some(step) = bound_step(&source, run).map(str::to_owned) else {
                self.fail_task(task, "invalid collect source step").await;
                return;
            };
            match source.status {
                CoordTaskStatus::Completed => {
                    if let Some(output) = source.result {
                        outputs.insert(step, output);
                    }
                }
                CoordTaskStatus::Failed | CoordTaskStatus::Cancelled
                    if tolerate_failed_deps(&task.metadata) =>
                {
                    meta.collect_from.retain(|id| id != &step);
                }
                CoordTaskStatus::Skipped => {}
                _ => return,
            }
        }
        let result = match meta.reduce_outputs(&outputs) {
            Ok(result) => result,
            Err(error) => {
                self.fail_task(task, &error.to_string()).await;
                return;
            }
        };
        let update = CoordTaskUpdate {
            status: Some(select::completion_status(task)),
            result: Some(result),
            ..Default::default()
        };
        match self.coord_store.update_task_if_current(task, update).await {
            Ok(Some(_)) => self.signal(),
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, task_id=%task.id, "collect settlement failed"),
        }
    }

    /// Wall-clock helper — extracted so tests can substitute a fixed value
    /// instead of `chrono::Utc::now()` if ever needed.
    pub(crate) fn now_epoch() -> u64 {
        chrono::Utc::now().timestamp().max(0) as u64
    }

    async fn pause_unconfirmed(&self, task: &ClaimedTask, reason: &str) {
        let outcome = super::recovery::unconfirmed(task, reason);
        if let Err(error) = self.coord_store.settle_scheduled_run(task, outcome).await {
            tracing::error!(task_id=%task.id,dispatch_id=%task.claim_id().as_str(),%error,"could not pause unconfirmed dispatch");
        }
    }

    pub(super) async fn settle_attempt(
        &self,
        task: ClaimedTask,
        team_owner: Option<String>,
        outcome: MemberRunOutcome,
    ) {
        let task_id = task.id.clone();
        let status = outcome.status.run_status();
        let summary = outcome.reply.clone();
        let error = outcome.error.clone();
        let (update, backoff, artifact) = match outcome.status {
            MemberRunStatus::Timeout if team_owner.is_some() => {
                self.pause_unconfirmed(&task, "executor timed out without a confirmed result")
                    .await;
                return;
            }
            MemberRunStatus::Unconfirmed => {
                self.pause_unconfirmed(
                    &task,
                    error.as_deref().unwrap_or("missing executor response"),
                )
                .await;
                return;
            }
            MemberRunStatus::Completed => {
                use crate::teams::dispatcher::output_contract::SchemaOutcome;
                let reply = outcome.reply.unwrap_or_default();
                let (status, result) =
                    match crate::teams::dispatcher::output_contract::validate_step_output(
                        &task, &reply,
                    ) {
                        SchemaOutcome::NoSchema
                        | SchemaOutcome::Pass
                        | SchemaOutcome::Valid { .. } => (select::completion_status(&task), reply),
                        SchemaOutcome::InvalidJson { reason }
                        | SchemaOutcome::SchemaMismatch { reason } => {
                            tracing::warn!(%task_id, %reason, "dispatcher: workflow step output violates pinned schema");
                            (
                                CoordTaskStatus::Failed,
                                format!("output does not match schema: {reason}"),
                            )
                        }
                    };
                let update = CoordTaskUpdate {
                    status: Some(status),
                    result: Some(result.clone()),
                    ..Default::default()
                };
                (update, 0, Some(result))
            }
            MemberRunStatus::Cancelled => (
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Cancelled),
                    result: Some(format!(
                        "cancelled: {}",
                        error.as_deref().unwrap_or("run cancelled")
                    )),
                    ..Default::default()
                },
                0,
                None,
            ),
            MemberRunStatus::Busy | MemberRunStatus::Failed | MemberRunStatus::Timeout => {
                let default_error = if outcome.status == MemberRunStatus::Busy {
                    "agent busy"
                } else {
                    "unknown error"
                };
                let (update, backoff) = self
                    .failed_run_update(&task, status, error.as_deref().unwrap_or(default_error))
                    .await;
                (update, backoff, None)
            }
        };
        let outcome = ScheduledRunOutcome {
            status,
            summary,
            error,
            update,
        };
        // Persist the exact validated decision before publishing any dependent work.
        if let Err(error) = self
            .coord_store
            .record_dispatch_result(&task, &outcome)
            .await
        {
            tracing::warn!(%task_id,%error,"dispatcher: could not checkpoint result; settling directly");
        }
        let settled = self
            .reconcile(&task, super::recovery::DispatchEvidence::Finished(outcome))
            .await;
        match settled {
            Ok(SettlementDisposition::Stale) => {
                tracing::info!(%task_id, "dispatcher: attempt is no longer current")
            }
            Err(error) => tracing::warn!(%task_id, %error, "dispatcher: failed to settle attempt"),
            Ok(SettlementDisposition::Applied) => {
                if let (Some(owner), Some(result)) = (team_owner, artifact) {
                    self.persist_artifact(&task_id, &owner, &task.subject, &result)
                        .await;
                }
                if backoff > 0 {
                    let signal = Arc::clone(&self.signal);
                    let completion = tokio_util::task::TaskTracker::new();
                    let timer = completion.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
                        signal.notify_one();
                    });
                    self.track_child(
                        task.metadata.get("workflow_run_id").is_some(),
                        task.metadata.get("swarm_run_id").is_some(),
                        None,
                        completion,
                        timer,
                        None,
                        false,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn team_member_settlement_writes_the_team_artifact() {
    use super::{store::SqliteCoordTaskStore, NewCoordTask, Priority};
    use crate::teams::artifacts::SqliteArtifactStore;
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(SqliteCoordTaskStore::new(
        rusqlite::Connection::open_in_memory().unwrap(),
    ));
    db.migrate().await.unwrap();
    let (mut scheduler, _) =
        crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), db.clone()).await;
    let artifacts = Arc::new(SqliteArtifactStore::new_in_memory().await);
    Arc::get_mut(&mut scheduler).unwrap().artifact_store = Some(artifacts.clone());
    let task = db
        .create_task(NewCoordTask {
            team_id: Some("team".into()),
            owner: Some("member".into()),
            subject: "summary".into(),
            description: String::new(),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: serde_json::json!({}),
        })
        .await
        .unwrap();
    let claim = db
        .claim_scheduled_task(&task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    scheduler
        .settle_attempt(
            claim,
            Some("member".into()),
            MemberRunOutcome {
                status: MemberRunStatus::Completed,
                reply: Some("team report".into()),
                error: None,
            },
        )
        .await;
    let saved = artifacts.get_artifacts_for_task(&task.id).await.unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].content, "team report");
}
