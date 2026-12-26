//! SQLite-backed implementation of [`CoordTaskStore`].
//!
//! Uses `Arc<tokio::sync::Mutex<rusqlite::Connection>>` for thread-safe
//! async access. The `Blocked` status is never stored — it is derived at
//! query time from unresolved dependency edges.
//!
//! ## Layout
//! - `helpers` — `now_epoch`, `db_err`, `summarize`
//! - `row_decode` — `read_task_row`, `load_dependencies`, `derive_status`, `load_task`
//! - `schema` — DDL migration (sync, runs under the mutex lock)
//! - `crud` — create / get / update / list / delete task rows
//! - `deps` — dependency edges and newly-unblocked queries
//! - `locks` — task lock acquire / release / stale-release
//! - `runs` — task-run lifecycle and run reviews
//! - `comments` — task comment append / list
//! - `journal` — per-task and per-team journals
//! - this module — `SqliteCoordTaskStore` + the thin `CoordTaskStore` trait
//!   impl that delegates to the topic submodules above

pub(crate) mod archive;
mod clarify;
mod comments;
mod crud;
pub(super) use crud::claim_with_admission;
pub(crate) use crud::workflow_task_id;
pub(crate) mod delivery;
mod deps;
pub mod dispatch;
pub(crate) mod guided;

fn guided_dispatch_allowed(conn: &Connection, task: &str) -> crate::error::Result<bool> {
    use crate::gateway::security::store::slot::{users_authority, UsersAuthority};
    let store = match users_authority() {
        UsersAuthority::Durable(store) => Some(store),
        _ => None,
    };
    guided::dispatch_allowed(conn, task, store).map_err(helpers::db_err)
}
mod helpers;
mod journal;
pub(super) mod launch;
mod locks;
mod observation;
mod row_decode;
mod runs;
mod runs_graph;
mod schema;
mod settlement;
mod swarm;
mod workflow_settlement;

#[cfg(test)]
pub(crate) mod launch_tests;
#[cfg(test)]
mod tests;

use crate::sync_primitives::Arc;

use async_trait::async_trait;
use rusqlite::Connection;
use tokio::sync::Mutex;

use super::{
    CoordTask, CoordTaskComment, CoordTaskFilter, CoordTaskId, CoordTaskRun, CoordTaskStore,
    CoordTaskUpdate, NewCoordTask, ScheduledClaim, TaskControl, TaskObservation,
    TaskObservationCut, TaskScope, TaskSettlementSnapshot,
};

use helpers::{now_epoch, summarize};

// ---------------------------------------------------------------------------
// SqliteCoordTaskStore
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SqliteCoordTaskStore {
    workflow_changed: Arc<tokio::sync::Notify>,
    conn: Arc<Mutex<Connection>>,
    bus: Option<Arc<crate::gateway::event_bus::GatewayEventBus>>,
}

impl SqliteCoordTaskStore {
    /// Create a new store wrapping the given connection.
    /// Call `migrate` before using the store.
    pub fn new(conn: Connection) -> Self {
        // Secondary writers may open an already migrated database. SQL
        // functions are connection-local even though the triggers are durable.
        let conn = Arc::new_cyclic(|owner| {
            if let Err(error) = schema::install_recovery_functions(&conn, owner.clone()) {
                tracing::error!(%error, "coordination recovery functions unavailable");
            }
            Mutex::new(conn)
        });
        Self {
            workflow_changed: Arc::default(),
            conn,
            bus: None,
        }
    }

    /// Attach an event bus so the store emits topic events on mutations.
    /// Builder is no-op safe: stores constructed without a bus simply skip emission.
    #[must_use]
    pub fn with_event_bus(mut self, bus: Arc<crate::gateway::event_bus::GatewayEventBus>) -> Self {
        self.bus = Some(bus);
        self
    }

    /// Hand out a clone of the inner connection handle so a sibling store
    /// living in the same database file (currently
    /// [`crate::teams::snapshots::SqliteSnapshotStore`]) can share the lock
    /// and avoid the `SQLite` "database is locked" hazard that would arise
    /// from two independent connections to the same file.
    #[must_use]
    pub fn connection_handle(&self) -> Arc<Mutex<Connection>> {
        Arc::clone(&self.conn)
    }

    /// Publish a `team.<team_id>.task.<verb>` topic AND broadcast the matching
    /// [`AlephEvent`] on [`GlobalBus`] so [`TeamEventLogger`] persists it in
    /// `team_events`. Centralising both emissions here means the panel/RPC
    /// paths get audit-logged the same way the dispatcher path does — no
    /// caller-side responsibility, no drift.
    ///
    /// No-op when the task has no `team_id` (`CoordTasks` can be orphan-scoped).
    async fn emit_task_topic(&self, task: &CoordTask, previous: Option<&CoordTask>, verb: &str) {
        if matches!(&task.scope, super::TaskScope::Workflow { .. }) {
            self.notify_workflows();
        }
        if !matches!(&task.scope, TaskScope::Team { team } if Some(team) == task.team_id.as_ref()) {
            return;
        }
        // --- 1. Gateway WS topic (existing path, fire-and-forget) ----------
        if let Some(bus) = &self.bus {
            if let Some(team_id) = task.team_id.as_deref() {
                let topic = format!("team.{team_id}.task.{verb}");
                let payload = serde_json::json!({
                    "topic": topic,
                    "data": {
                        "task_id": task.id,
                        "team_id": team_id,
                        "status": task.status.as_str(),
                        "owner": task.owner,
                        "priority": task.priority.as_str(),
                        "timestamp": now_epoch(),
                    },
                });
                let _ = bus.publish_json(&payload);
            }
        }

        // --- 2. AlephEvent broadcast for downstream listeners --------------
        // TeamEventLogger persists these into `team_events` so the kanban
        // drawer can render a full timeline. GlobalBus is a singleton; no
        // injection required, and broadcast is safe with zero subscribers.
        let Some(team_id) = task.team_id.clone() else {
            return;
        };
        let task_id = task.id.clone();
        let bus = crate::event::GlobalBus::global();

        // Assignment is a transition, not just a field on creation. Emit it
        // for both the initial owner and every later change to a new owner.
        let owner_changed = previous.is_some_and(|old| old.owner != task.owner);
        if (verb == "created" || owner_changed) && task.owner.is_some() {
            let owner = task.owner.as_deref().unwrap_or_default();
            bus.broadcast(
                "coord_task_store",
                &task_id,
                crate::event::AlephEvent::TeamTaskAssigned {
                    team_id: team_id.clone(),
                    task_id: task_id.clone(),
                    assignee_id: owner.to_string(),
                },
            )
            .await;
        }
        let previous_status = previous.map(|old| old.status.as_str().to_string());

        match verb {
            "created" => {
                bus.broadcast(
                    "coord_task_store",
                    &task_id,
                    crate::event::AlephEvent::TeamTaskUpdated {
                        team_id: team_id.clone(),
                        task_id: task_id.clone(),
                        status: task.status.as_str().to_string(),
                        previous_status: previous_status.clone(),
                    },
                )
                .await;
            }
            "completed" => {
                bus.broadcast(
                    "coord_task_store",
                    &task_id,
                    crate::event::AlephEvent::TeamTaskCompleted {
                        team_id: team_id.clone(),
                        task_id: task_id.clone(),
                        result_summary: task.result.as_ref().map(|r| summarize(r, 500)),
                    },
                )
                .await;
            }
            "failed" => {
                bus.broadcast(
                    "coord_task_store",
                    &task_id,
                    crate::event::AlephEvent::TeamTaskFailed {
                        team_id: team_id.clone(),
                        task_id: task_id.clone(),
                        error: task.result.clone().unwrap_or_default(),
                    },
                )
                .await;
            }
            // "updated" (incl. InProgress) and "cancelled" — emit a generic
            // TeamTaskUpdated carrying the new status string. There is no
            // dedicated TeamTaskCancelled variant; the status field disambiguates.
            _ => {
                bus.broadcast(
                    "coord_task_store",
                    &task_id,
                    crate::event::AlephEvent::TeamTaskUpdated {
                        team_id: team_id.clone(),
                        task_id: task_id.clone(),
                        status: task.status.as_str().to_string(),
                        previous_status,
                    },
                )
                .await;
            }
        }
    }

    /// Run schema migration (creates tables + indexes). See `schema::migrate`
    /// for the full sync body; this is a thin async wrapper that owns the
    /// `tokio::sync::Mutex` lock.
    pub async fn migrate(&self) -> crate::error::Result<()> {
        let conn = self.conn.lock().await;
        schema::install_recovery_functions(&conn, Arc::downgrade(&self.conn))
            .map_err(helpers::db_err)?;
        schema::migrate(&conn)?;
        swarm::migrate(&conn)?;
        observation::migrate(&conn)?;
        dispatch::migrate(&conn)?;
        delivery::migrate(&conn)?;
        settlement::migrate(&conn)
    }
}

// ---------------------------------------------------------------------------
// CoordTaskStore implementation
// ---------------------------------------------------------------------------

#[async_trait]
impl CoordTaskStore for SqliteCoordTaskStore {
    async fn scoped_workflow_questions(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
        session_created_at: i64,
    ) -> crate::error::Result<Vec<CoordTask>> {
        clarify::questions(self, root, principal, scope, session_created_at).await
    }

    async fn workflow_dispatch(
        &self,
        id: &str,
    ) -> crate::error::Result<Option<dispatch::DispatchRef>> {
        SqliteCoordTaskStore::workflow_dispatch(self, id).await
    }

    // --- Task CRUD ---

    async fn create_task(&self, input: NewCoordTask) -> crate::error::Result<CoordTask> {
        let scope = TaskScope::legacy(input.team_id.as_deref());
        crud::create_task(self, &scope, input).await
    }

    async fn create_scoped(
        &self,
        scope: &TaskScope,
        input: NewCoordTask,
    ) -> crate::error::Result<CoordTask> {
        if matches!(scope, TaskScope::Unattributed) {
            return Err(crate::error::AlephError::invalid_input(
                "Task scope required",
            ));
        }
        crud::create_task(self, scope, input).await
    }

    async fn list_scoped(
        &self,
        scope: &TaskScope,
        filter: CoordTaskFilter,
    ) -> crate::error::Result<Vec<CoordTask>> {
        crud::list_scoped(self, filter, crud::TaskListWindow::Exact(scope)).await
    }

    async fn list_team_tasks(
        &self,
        filter: CoordTaskFilter,
    ) -> crate::error::Result<Vec<CoordTask>> {
        crud::list_scoped(self, filter, crud::TaskListWindow::Teams).await
    }

    async fn list_workflow_tasks(
        &self,
        root: &str,
        run: &str,
    ) -> crate::error::Result<Vec<CoordTask>> {
        crud::list_scoped(
            self,
            CoordTaskFilter::default(),
            crud::TaskListWindow::Run(root, run),
        )
        .await
    }

    async fn control_swarm(
        &self,
        control: &super::child_run::VerifiedControl,
    ) -> crate::error::Result<serde_json::Value> {
        self.apply_control(control).await
    }
    async fn record_launch(
        &self,
        spec: &super::run::RunSpec,
        action: super::run::LaunchAction,
    ) -> crate::error::Result<Option<super::run::RunReceipt>> {
        runs_graph::record_launch(self, spec, action).await
    }

    async fn commit_run(
        &self,
        spec: &super::run::RunSpec,
        steps: Vec<super::run::StepDraft>,
    ) -> crate::error::Result<super::run::RunReceipt> {
        runs_graph::commit_run(self, spec, steps).await
    }

    async fn create_workflow_tasks(
        &self,
        run_id: &str,
        tasks: Vec<NewCoordTask>,
    ) -> crate::error::Result<Vec<CoordTask>> {
        crud::create_workflow_tasks(self, run_id, tasks).await
    }

    async fn replay_launch(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
        message_id: &str,
        created_at: i64,
        plan_digest: &str,
    ) -> crate::error::Result<Option<launch::MaterializedWorkflow>> {
        launch::replay(
            &*self.conn.lock().await,
            root,
            principal,
            scope,
            message_id,
            created_at,
            plan_digest,
        )
    }

    async fn commit_launch(
        &self,
        graph: &launch::CompiledLaunch,
    ) -> crate::error::Result<launch::MaterializedWorkflow> {
        launch::commit(self, graph).await
    }

    async fn archive_state(
        &self,
        run: &str,
    ) -> crate::error::Result<crate::workflow::archive::ArchiveState> {
        archive::run_state(&*self.conn.lock().await, run)
    }

    async fn launch_history(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
    ) -> crate::error::Result<Vec<CoordTask>> {
        launch::rows(self, root, Some((principal, scope)), None).await
    }

    async fn activate_loop_launch(&self, root: &str, run: &str) -> crate::error::Result<()> {
        let changed = self.conn.lock().await.execute(
            "UPDATE coord_workflow_runs SET awaiting_loop=0 WHERE root=?1 AND run_id=?2 AND awaiting_loop=1",
            rusqlite::params![root,run],
        ).map_err(helpers::db_err)?;
        if changed > 0 {
            self.notify_workflows();
        }
        Ok(())
    }

    /// Poll an already authorized loop subscription without a live user turn.
    async fn observe_launch(&self, root: &str, run: &str) -> crate::error::Result<Vec<CoordTask>> {
        launch::rows(self, root, None, Some(run)).await
    }

    async fn launch_tasks(
        &self,
        root: &str,
        principal: &str,
        scope: &str,
        run: &str,
    ) -> crate::error::Result<Vec<CoordTask>> {
        launch::rows(self, root, Some((principal, scope)), Some(run)).await
    }

    async fn get_task(&self, id: &str) -> crate::error::Result<Option<CoordTask>> {
        crud::get_task(self, id).await
    }

    async fn read_task_settlement(
        &self,
        id: &str,
    ) -> crate::error::Result<Option<(CoordTask, Option<TaskSettlementSnapshot>)>> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(helpers::db_err)?;
        let Some(task) = row_decode::load_task(&tx, id).map_err(helpers::db_err)? else {
            return Ok(None);
        };
        let evidence = settlement::read(&tx, id)?;
        tx.commit().map_err(helpers::db_err)?;
        Ok(Some((task, evidence)))
    }

    async fn update_task(
        &self,
        id: &str,
        update: CoordTaskUpdate,
    ) -> crate::error::Result<CoordTask> {
        crud::update_task(self, id, update, crud::TaskWrite::Internal)
            .await?
            .ok_or_else(|| helpers::not_found_err(id))
    }

    async fn edit_task(
        &self,
        id: &str,
        update: CoordTaskUpdate,
    ) -> crate::error::Result<CoordTask> {
        crud::update_task(self, id, update, crud::TaskWrite::Boundary)
            .await?
            .ok_or_else(|| helpers::not_found_err(id))
    }

    async fn update_task_if_current(
        &self,
        observed: &CoordTask,
        update: CoordTaskUpdate,
    ) -> crate::error::Result<Option<CoordTask>> {
        crud::update_task(
            self,
            &observed.id,
            update,
            crud::TaskWrite::IfCurrent(observed),
        )
        .await
    }

    async fn complete_claim(
        &self,
        observed: &CoordTask,
        update: CoordTaskUpdate,
    ) -> crate::error::Result<Option<CoordTask>> {
        crud::update_task(
            self,
            &observed.id,
            update,
            crud::TaskWrite::CompleteClaim(observed),
        )
        .await
    }

    async fn retry_task(&self, observed: &CoordTask) -> crate::error::Result<Option<CoordTask>> {
        crud::update_task(
            self,
            &observed.id,
            CoordTaskUpdate::default(),
            crud::TaskWrite::Retry(observed),
        )
        .await
    }

    async fn control_task(
        &self,
        id: &str,
        control: TaskControl,
    ) -> crate::error::Result<super::CoordTaskStatus> {
        crud::control_task(self, id, control).await
    }

    async fn claim_scheduled_task(
        &self,
        selected: &CoordTask,
        claim: ScheduledClaim,
    ) -> crate::error::Result<Option<super::ClaimedTask>> {
        crud::claim_scheduled_task(self, selected, claim).await
    }

    async fn claim_scoped(
        &self,
        scope: &TaskScope,
        selected: &CoordTask,
        claim: ScheduledClaim,
    ) -> crate::error::Result<Option<super::ClaimedTask>> {
        crud::claim_scoped_at(self, scope, selected, claim, now_epoch()).await
    }

    async fn recovery_pending(&self, task_id: &str) -> crate::error::Result<bool> {
        self.conn
            .lock()
            .await
            .query_row(
                // A workflow can time out while waiting for a slot, before reserving a child.
                // Its retry still needs a permit. A dispatched timeout is an ordinary retry.
                "SELECT COALESCE((SELECT r.dispatch_result IS NULL AND (
                    r.status='abandoned' OR (
                        r.status='timeout' AND r.dispatch_phase='intent' AND t.scope_run IS NOT NULL
                        AND NOT EXISTS (SELECT 1 FROM coord_workflow_dispatches d WHERE d.dispatch_id=r.id)
                    ))
                 FROM coord_task_runs r JOIN coord_tasks t ON t.id=r.task_id
                 WHERE r.task_id=?1 ORDER BY r.rowid DESC LIMIT 1), 0)",
                [task_id],
                |row| row.get(0),
            )
            .map_err(helpers::db_err)
    }

    async fn interrupted_dispatch(
        &self,
        claim: &super::ClaimedTask,
    ) -> crate::error::Result<Option<String>> {
        dispatch::interrupted_dispatch(&*self.conn.lock().await, claim)
    }
    async fn begin_dispatch(&self, claim: &super::ClaimedTask) -> crate::error::Result<bool> {
        runs::begin_dispatch(self, claim).await
    }
    async fn refuse_personal_dispatch(
        &self,
        claim: &super::ClaimedTask,
    ) -> crate::error::Result<bool> {
        // Unlike withdrawal, refusal must still pause if the process exits before settlement.
        self.conn
            .lock()
            .await
            .execute(
                "UPDATE coord_task_runs SET dispatch_phase='refused'
             WHERE id=?1 AND task_id=?2 AND status='running' AND dispatch_phase='sent'
               AND dispatch_result IS NULL AND EXISTS (
                 SELECT 1 FROM coord_tasks WHERE id=?2 AND claim_id=?1 AND team_id IS NULL
                   AND scope_run IS NULL AND status='in_progress' AND locked_by=?3 AND locked_at=?4
               )",
                rusqlite::params![
                    claim.claim_id().as_str(),
                    claim.id,
                    claim.owner,
                    claim.locked_at
                ],
            )
            .map(|rows| rows == 1)
            .map_err(helpers::db_err)
    }

    async fn dispatch_evidence(
        &self,
        claim: &super::ClaimedTask,
    ) -> crate::error::Result<super::recovery::DispatchEvidence> {
        runs::dispatch_evidence(self, claim).await
    }
    async fn record_dispatch_result(
        &self,
        claim: &super::ClaimedTask,
        outcome: &super::ScheduledRunOutcome,
    ) -> crate::error::Result<bool> {
        runs::record_dispatch_result(self, claim, outcome).await
    }

    async fn settle_scheduled_run(
        &self,
        claim: &super::ClaimedTask,
        outcome: super::ScheduledRunOutcome,
    ) -> crate::error::Result<super::SettlementDisposition> {
        crud::settle_scheduled_run(self, claim, outcome).await
    }

    async fn workflow_questions(
        &self,
        user: &str,
        session: &str,
        receipt: Option<&str>,
    ) -> crate::error::Result<Vec<(super::run::RunSpec, CoordTask)>> {
        runs_graph::workflow_questions(self, user, session, receipt).await
    }
    async fn run_records(
        &self,
        user: &str,
        query: super::run::RunQuery,
    ) -> crate::error::Result<Vec<super::run::RunRecord>> {
        runs_graph::records(self, user, query).await
    }
    async fn control_run(
        &self,
        user: &str,
        id: &str,
        request: &str,
        action: super::run::RunControl,
    ) -> crate::error::Result<()> {
        runs_graph::control(self, user, id, request, action).await
    }
    async fn team_run_refs(&self, team: &str) -> crate::error::Result<Vec<delivery::RunRef>> {
        let db = self.conn.lock().await;
        let mut stmt=db.prepare("SELECT s.run_id,coalesce((SELECT max(version) FROM coord_notices n WHERE n.run_id=s.run_id),0),s.step_id,s.task_id FROM coord_run_steps s JOIN coord_tasks t ON t.id=s.task_id WHERE t.team_id=?1").map_err(helpers::db_err)?;
        let rows = stmt
            .query_map([team], |r| {
                Ok(delivery::RunRef {
                    run_id: r.get(0)?,
                    version: r.get(1)?,
                    step_id: r.get(2)?,
                    task_id: r.get(3)?,
                })
            })
            .map_err(helpers::db_err)?;
        rows.collect::<rusqlite::Result<_>>()
            .map_err(helpers::db_err)
    }

    async fn task_run(&self, id: &str) -> crate::error::Result<Option<super::run::RunSpec>> {
        let conn = self.conn.lock().await;
        runs_graph::task_run(&conn, id)
    }
    async fn select_tasks(
        &self,
        filter: CoordTaskFilter,
        selection: super::run::TaskSelection,
    ) -> crate::error::Result<Vec<CoordTask>> {
        let conn = self.conn.lock().await;
        crud::select_tasks(&conn, filter, &selection)
    }

    async fn list_tasks(&self, filter: CoordTaskFilter) -> crate::error::Result<Vec<CoordTask>> {
        crud::list_tasks(self, filter).await
    }

    async fn list_workflow_settlement_run_ids(
        &self,
        after: Option<&str>,
        limit: std::num::NonZeroUsize,
    ) -> crate::error::Result<Vec<String>> {
        workflow_settlement::list_run_ids(self, after, limit).await
    }

    async fn load_workflow_settlement_run(
        &self,
        run_id: &str,
    ) -> crate::error::Result<Option<super::WorkflowSettlementSnapshot>> {
        workflow_settlement::load_run(self, run_id).await
    }

    async fn read_task_observation(
        &self,
        team_id: &str,
        after: Option<TaskObservationCut>,
    ) -> crate::error::Result<TaskObservation> {
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(helpers::db_err)?;
        let observed = observation::read(&tx, team_id, after)?;
        tx.commit().map_err(helpers::db_err)?;
        Ok(observed)
    }

    // --- DAG queries ---

    async fn get_dependencies(&self, id: &str) -> crate::error::Result<Vec<CoordTaskId>> {
        deps::get_dependencies(self, id).await
    }

    async fn get_dependents(&self, id: &str) -> crate::error::Result<Vec<CoordTaskId>> {
        deps::get_dependents(self, id).await
    }

    async fn get_newly_unblocked(&self, settled_id: &str) -> crate::error::Result<Vec<CoordTask>> {
        deps::get_newly_unblocked(self, settled_id).await
    }

    // --- Task locking ---

    async fn acquire_lock(&self, task_id: &str, agent_id: &str) -> crate::error::Result<()> {
        locks::acquire_lock(self, task_id, agent_id).await
    }

    async fn release_lock(&self, task_id: &str, agent_id: &str) -> crate::error::Result<()> {
        locks::release_lock(self, task_id, agent_id).await
    }

    async fn release_stale_locks(&self, max_age_secs: u64) -> crate::error::Result<usize> {
        locks::release_stale_locks(self, max_age_secs).await
    }

    // --- Run history -------------------------------------------------------

    #[cfg(test)]
    async fn start_task_run(&self, task_id: &str, agent_id: &str) -> crate::error::Result<String> {
        runs::start_task_run(self, task_id, agent_id).await
    }

    #[cfg(test)]
    async fn finish_task_run(
        &self,
        run_id: &str,
        status: super::TaskRunStatus,
        summary: Option<String>,
        error: Option<String>,
    ) -> crate::error::Result<()> {
        runs::finish_task_run(self, run_id, status, summary, error).await
    }

    async fn list_task_runs(&self, task_id: &str) -> crate::error::Result<Vec<CoordTaskRun>> {
        runs::list_task_runs(self, task_id, None).await
    }

    async fn list_prior_task_runs(
        &self,
        attempt: &CoordTask,
    ) -> crate::error::Result<Vec<CoordTaskRun>> {
        runs::list_task_runs(self, &attempt.id, attempt.claim_id.as_ref()).await
    }

    async fn abandon_orphaned_runs(&self, live_run_ids: &[String]) -> crate::error::Result<usize> {
        runs::abandon_orphaned_runs(self, live_run_ids).await
    }

    async fn stamp_abandoned_run_summary(
        &self,
        task: &CoordTask,
        summary: &str,
    ) -> crate::error::Result<bool> {
        runs::stamp_abandoned_run_summary(self, task, summary).await
    }

    async fn read_review_target(
        &self,
        observed: &CoordTask,
    ) -> crate::error::Result<Option<super::ReviewTarget>> {
        runs::read_review_target(self, observed).await
    }

    async fn review_task_attempt(
        &self,
        target: super::ReviewTarget,
        decision: super::TaskReviewDecision,
    ) -> crate::error::Result<super::ReviewDisposition> {
        crud::review_task_attempt(self, target, decision).await
    }

    // --- Comments ----------------------------------------------------------

    async fn add_task_comment(
        &self,
        task_id: &str,
        author: &str,
        body: &str,
    ) -> crate::error::Result<CoordTaskComment> {
        comments::add_task_comment(self, task_id, author, body).await
    }

    async fn list_task_comments(
        &self,
        task_id: &str,
    ) -> crate::error::Result<Vec<CoordTaskComment>> {
        comments::list_task_comments(self, task_id).await
    }

    // --- Exit Journal (R3) --------------------------------------------------

    async fn upsert_task_journal(
        &self,
        input: crate::tasks::coordination::NewTaskExitJournal,
    ) -> crate::error::Result<crate::tasks::coordination::TaskExitJournal> {
        journal::upsert_task_journal(self, input).await
    }

    async fn get_task_journal(
        &self,
        task_id: &str,
    ) -> crate::error::Result<Option<crate::tasks::coordination::TaskExitJournal>> {
        journal::get_task_journal(self, task_id).await
    }

    async fn delete_team_tasks(&self, team_id: &str) -> crate::error::Result<usize> {
        crud::delete_team_tasks(self, team_id).await
    }

    async fn list_team_journals(
        &self,
        team_id: &str,
    ) -> crate::error::Result<Vec<crate::tasks::coordination::TaskExitJournal>> {
        journal::list_team_journals(self, team_id).await
    }
}

#[cfg(test)]
mod review_tests {
    use super::SqliteCoordTaskStore;
    use crate::tasks::coordination::{
        CoordTaskFilter, CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, NewCoordTask, Priority,
        ReviewDisposition, ReviewVerdict, ReviewerKind, TaskReviewDecision, TaskReviewVerdict,
        TaskRunStatus,
    };

    async fn make_store() -> SqliteCoordTaskStore {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let store = SqliteCoordTaskStore::new(conn);
        store.migrate().await.unwrap();
        store
    }

    #[tokio::test]
    async fn legacy_waiting_review_remains_reviewable() {
        let store = make_store().await;
        let task = store
            .create_task(NewCoordTask {
                team_id: Some("t1".into()),
                subject: "review-me".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();

        let run_id = store.start_task_run(&task.id, "worker").await.unwrap();
        store
            .finish_task_run(&run_id, TaskRunStatus::Completed, Some("ok".into()), None)
            .await
            .unwrap();

        let task = store
            .update_task(
                &task.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::WaitingReview),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        store
            .conn
            .lock()
            .await
            .execute("ALTER TABLE coord_tasks DROP COLUMN claim_id", [])
            .unwrap();
        store.migrate().await.unwrap();
        store.migrate().await.unwrap();
        assert_eq!(
            store
                .submit_review(
                    &task,
                    TaskReviewDecision {
                        verdict: TaskReviewVerdict::Approve,
                        reviewer_kind: ReviewerKind::User,
                        reviewer_id: Some("alice".into()),
                    }
                )
                .await
                .unwrap(),
            ReviewDisposition::Applied
        );
        assert_eq!(
            store.get_task(&task.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Completed
        );

        let runs = store.list_task_runs(&task.id).await.unwrap();
        let last = runs.last().expect("at least one run");
        assert_eq!(last.review_verdict, Some(ReviewVerdict::Approved));
        assert_eq!(last.reviewer_kind, Some(ReviewerKind::User));
        assert_eq!(last.reviewer_id.as_deref(), Some("alice"));
    }

    #[tokio::test]
    async fn abandon_orphaned_runs_closes_only_dead_rows() {
        let store = make_store().await;
        let mk = |subject: &str| NewCoordTask {
            team_id: Some("t1".into()),
            subject: subject.into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: serde_json::json!({}),
        };
        let live = store.create_task(mk("live")).await.unwrap();
        let dead = store.create_task(mk("dead")).await.unwrap();
        let live_run = store.start_task_run(&live.id, "worker").await.unwrap();
        let _dead_run = store.start_task_run(&dead.id, "worker").await.unwrap();

        // Sweep with only `live` in flight → dead's row closes as Abandoned.
        let closed = store
            .abandon_orphaned_runs(std::slice::from_ref(&live_run))
            .await
            .unwrap();
        assert_eq!(closed, 1);

        let dead_runs = store.list_task_runs(&dead.id).await.unwrap();
        assert_eq!(dead_runs.len(), 1);
        assert_eq!(dead_runs[0].status, TaskRunStatus::Abandoned);
        assert!(dead_runs[0].ended_at.is_some());
        assert!(dead_runs[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("interrupted"));

        // Live row untouched — and still finishable afterwards.
        let live_runs = store.list_task_runs(&live.id).await.unwrap();
        assert_eq!(live_runs[0].status, TaskRunStatus::Running);
        store
            .finish_task_run(&live_run, TaskRunStatus::Completed, None, None)
            .await
            .unwrap();

        // Empty live set (boot sweep) closes everything still running.
        let _r2 = store.start_task_run(&dead.id, "worker").await.unwrap();
        let closed = store.abandon_orphaned_runs(&[]).await.unwrap();
        assert_eq!(closed, 1);
    }

    /// The crash-recovery ceiling is only real if the rows the janitor writes
    /// are the rows the counter reads. Asserted end to end (write → read back →
    /// count), not against the sentinel literal: a drift between the two sides
    /// is silent — the budget simply reads 0 forever and the unbounded
    /// re-dispatch loop comes back.
    #[tokio::test]
    async fn janitor_closed_rows_are_the_rows_the_recovery_budget_counts() {
        use crate::tasks::coordination::retry::recovery_abandons_since;

        let store = make_store().await;
        let task = store
            .create_task(NewCoordTask {
                team_id: Some("t1".into()),
                subject: "crashy".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();

        // Two crashes: a run row left open, closed by the boot sweep.
        for _ in 0..2 {
            let _ = store.start_task_run(&task.id, "worker").await.unwrap();
            store.abandon_orphaned_runs(&[]).await.unwrap();
        }
        // ...and one attempt the dispatcher itself deferred (agent busy). It
        // lands under the same status on purpose, and must NOT read as a crash.
        let busy = store.start_task_run(&task.id, "worker").await.unwrap();
        store
            .finish_task_run(
                &busy,
                TaskRunStatus::Abandoned,
                None,
                Some("Agent busy, attempt deferred: Agent is busy: worker".into()),
            )
            .await
            .unwrap();

        let runs = store.list_task_runs(&task.id).await.unwrap();
        assert_eq!(runs.len(), 3);
        assert_eq!(
            recovery_abandons_since(&runs, None),
            2,
            "two crashes counted, the busy deferral not"
        );
    }

    #[tokio::test]
    async fn skipped_satisfies_dependency_at_query_time() {
        let store = make_store().await;
        let parent = store
            .create_task(NewCoordTask {
                team_id: Some("t1".into()),
                subject: "parent".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        let child = store
            .create_task(NewCoordTask {
                team_id: Some("t1".into()),
                subject: "child".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: vec![parent.id.clone()],
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();

        // Child sees Blocked while parent is Pending.
        let pending_child = store.get_task(&child.id).await.unwrap().unwrap();
        assert_eq!(pending_child.status, CoordTaskStatus::Blocked);

        // Mark parent as Skipped — child should become Pending (unblocked).
        store
            .update_task(
                &parent.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Skipped),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let unblocked_child = store.get_task(&child.id).await.unwrap().unwrap();
        assert_eq!(unblocked_child.status, CoordTaskStatus::Pending);
    }

    #[tokio::test]
    async fn failed_dependency_makes_child_unsatisfiable() {
        let store = make_store().await;
        let parent = store
            .create_task(NewCoordTask {
                team_id: Some("t1".into()),
                subject: "parent".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        let child = store
            .create_task(NewCoordTask {
                team_id: Some("t1".into()),
                subject: "child".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: vec![parent.id.clone()],
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();

        // Parent still Pending → child is merely Blocked (deps may yet complete).
        assert_eq!(
            store.get_task(&child.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Blocked
        );

        // Fail the parent → child can never run → Unsatisfiable. Verified via
        // both the get_task (derive_status) path and the list_tasks inline path.
        store
            .update_task(
                &parent.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Failed),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        assert_eq!(
            store.get_task(&child.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Unsatisfiable
        );

        let listed = store
            .list_tasks(CoordTaskFilter {
                team_id: Some("t1".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        let listed_child = listed.iter().find(|t| t.id == child.id).unwrap();
        assert_eq!(listed_child.status, CoordTaskStatus::Unsatisfiable);

        // The dedicated filter returns the child; the Blocked filter does not.
        let unsat = store
            .list_tasks(CoordTaskFilter {
                team_id: Some("t1".into()),
                status: Some(CoordTaskStatus::Unsatisfiable),
            })
            .await
            .unwrap();
        assert_eq!(unsat.len(), 1);
        assert_eq!(unsat[0].id, child.id);

        let blocked = store
            .list_tasks(CoordTaskFilter {
                team_id: Some("t1".into()),
                status: Some(CoordTaskStatus::Blocked),
            })
            .await
            .unwrap();
        assert!(blocked.iter().all(|t| t.id != child.id));
    }
}

#[cfg(test)]
mod abandoned_summary_tests {
    use super::SqliteCoordTaskStore;
    use crate::tasks::coordination::{CoordTaskStore, NewCoordTask, Priority, TaskRunStatus};

    async fn make_store() -> SqliteCoordTaskStore {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let store = SqliteCoordTaskStore::new(conn);
        store.migrate().await.unwrap();
        store
    }

    fn new_task(subject: &str) -> NewCoordTask {
        NewCoordTask {
            team_id: Some("t1".into()),
            subject: subject.into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: serde_json::json!({}),
        }
    }

    /// The crashed attempt's partial output lands on its own row, and
    /// `build_recovery_section` reads it out of `summary` — the "partial output
    /// (incomplete)" slot that was empty for exactly the population it exists
    /// for.
    #[tokio::test]
    async fn a_crashed_attempt_gets_its_partial_output_stamped() {
        let store = make_store().await;
        let task = store.create_task(new_task("step")).await.unwrap();
        store.start_task_run(&task.id, "worker").await.unwrap();

        let stamped = store
            .stamp_abandoned_run_summary(&task, "got as far as reading the file")
            .await
            .unwrap();
        assert!(stamped, "the still-running row is the crashed attempt");

        let runs = store.list_task_runs(&task.id).await.unwrap();
        assert_eq!(
            runs[0].summary.as_deref(),
            Some("got as far as reading the file")
        );
    }

    /// A finished attempt already wrote its own summary; a later stamp must not
    /// replace a deliverable with a fragment.
    #[tokio::test]
    async fn a_completed_attempts_summary_is_never_overwritten() {
        let store = make_store().await;
        let task = store.create_task(new_task("step")).await.unwrap();
        let run = store.start_task_run(&task.id, "worker").await.unwrap();
        store
            .finish_task_run(
                &run,
                TaskRunStatus::Completed,
                Some("the real answer".into()),
                None,
            )
            .await
            .unwrap();

        let stamped = store
            .stamp_abandoned_run_summary(&task, "a fragment")
            .await
            .unwrap();
        assert!(
            !stamped,
            "there is no crashed attempt waiting for a summary"
        );
        let runs = store.list_task_runs(&task.id).await.unwrap();
        assert_eq!(runs[0].summary.as_deref(), Some("the real answer"));
    }

    /// Re-stamping on a later tick keeps the first, fuller reading: a second
    /// pass reduces over a log that has already been repaired, so its counters
    /// are strictly poorer.
    #[tokio::test]
    async fn a_second_stamp_does_not_overwrite_the_first() {
        let store = make_store().await;
        let task = store.create_task(new_task("step")).await.unwrap();
        store.start_task_run(&task.id, "worker").await.unwrap();

        assert!(store
            .stamp_abandoned_run_summary(&task, "first reading")
            .await
            .unwrap());
        assert!(!store
            .stamp_abandoned_run_summary(&task, "poorer second reading")
            .await
            .unwrap());
        let runs = store.list_task_runs(&task.id).await.unwrap();
        assert_eq!(runs[0].summary.as_deref(), Some("first reading"));
    }
}
