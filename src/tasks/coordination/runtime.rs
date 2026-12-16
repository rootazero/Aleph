//! Lazy stores owned by the collaboration sources. A published entry never
//! moves to a replacement provider, even if the replacement has the same id.
use super::{store::SqliteCoordTaskStore, *};
use crate::capability::provider::ProviderHandle;
use crate::error::{AlephError, Result};
use crate::gateway::event_bus::GatewayEventBus;
use crate::teams::{
    artifacts::SqliteArtifactStore, messages::SqliteMessageStore, sessions::SqliteSessionStore,
    SqliteEventLogStore, SqliteTeamStore,
};
use crate::teams::{dispatcher::TeamDispatcher, sessions::SessionCoordinator};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};
use tokio_util::sync::CancellationToken;

fn failure(message: impl ToString) -> AlephError {
    AlephError::Other {
        message: message.to_string(),
        suggestion: None,
    }
}

#[derive(Clone)]
pub(crate) struct Source {
    pub provider: ProviderHandle,
    pub calls: tokio_util::task::TaskTracker,
    pub retired: CancellationToken,
}

impl Source {
    pub(crate) fn available(&self) -> bool {
        self.provider.is_ready() && !self.retired.is_cancelled()
    }
    fn validate(&self, generation: u64) -> Result<()> {
        if self.retired.is_cancelled() {
            return Err(failure("collaboration source retired"));
        }
        self.provider.acquire_call(generation).map_err(failure)
    }
}

struct Worker {
    cancel: CancellationToken,
    join: tokio::task::JoinHandle<()>,
}
impl Worker {
    async fn stop(slot: &mut Option<Self>) -> Result<()> {
        if let Some(worker) = slot {
            worker.cancel.cancel();
            let result = (&mut worker.join).await;
            slot.take();
            result.map_err(failure)?;
        }
        Ok(())
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Slot<T> {
    source: OnceLock<Source>,
    value: RwLock<Option<T>>,
}
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            source: OnceLock::new(),
            value: RwLock::new(None),
        }
    }
}
impl<T> Slot<T> {
    fn source(&self) -> Result<&Source> {
        self.source
            .get()
            .ok_or_else(|| failure("collaboration source not mounted"))
    }
}

type SharedConnection = Arc<Mutex<Connection>>;

#[derive(Default)]
pub(crate) struct TeamsRuntime {
    db: Slot<SharedConnection>,
    coordinator: OnceLock<Weak<SessionCoordinator>>,
    sweeper: Mutex<Option<Worker>>,
    directory: Option<PathBuf>,
}

pub(crate) enum StoreConnection {
    Open(SharedConnection),
    Teams(Arc<TeamsRuntime>),
    Snapshots(Arc<CoordRuntime>),
}
impl StoreConnection {
    pub(crate) fn start_sweeper(&self) {
        let Self::Teams(teams) = self else { return };
        let Ok(mut worker) = teams.sweeper.try_lock() else {
            return;
        };
        if worker.is_some() {
            return;
        }
        let Some(coordinator) = teams.coordinator.get().cloned() else {
            return;
        };
        let Ok(source) = teams.db.source() else {
            return;
        };
        if !source.available() {
            return;
        }
        let cancel = source.retired.child_token();
        let stop = cancel.clone();
        let join = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(std::time::Duration::from_mins(5)) => {}
                }
                let Some(coordinator) = coordinator.upgrade() else {
                    break;
                };
                if let Err(error) = coordinator.sweep_deadlocked(600, 86_400).await {
                    tracing::warn!(%error,"session sweep failed");
                }
            }
        });
        *worker = Some(Worker { cancel, join });
    }
    pub(crate) async fn lock(&self) -> Result<OwnedMutexGuard<Connection>> {
        match self {
            Self::Open(conn) => Ok(conn.clone().lock_owned().await),
            Self::Teams(teams) => teams.lock().await,
            Self::Snapshots(runtime) => {
                let store = runtime.store(None).await?;
                Ok(store
                    .as_ref()
                    .expect("initialized")
                    .connection_handle()
                    .lock_owned()
                    .await)
            }
        }
    }
}

async fn open(
    source: &Source,
    directory: Option<PathBuf>,
    name: &'static str,
) -> Result<Connection> {
    let guard = source.calls.token();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let dir = match directory {
            Some(dir) => dir,
            None => crate::utils::paths::get_data_dir().map_err(failure)?,
        };
        crate::utils::sqlite_open::open_sqlite_safe(&dir.join(name)).map_err(failure)
    })
    .await
    .map_err(failure)?
}

impl TeamsRuntime {
    async fn lock(&self) -> Result<OwnedMutexGuard<Connection>> {
        let source = self.db.source()?;
        let generation = source.provider.generation();
        source.validate(generation)?;
        let mut slot = self.db.value.write().await;
        source.validate(generation)?;
        if slot.is_none() {
            let conn = open(source, self.directory.clone(), "teams.db").await?;
            SqliteTeamStore::migrate_connection(&conn)?;
            SqliteArtifactStore::migrate_connection(&conn)?;
            SqliteEventLogStore::migrate_connection(&conn)?;
            SqliteMessageStore::migrate_connection(&conn)?;
            SqliteSessionStore::migrate_connection(&conn)?;
            source.validate(generation)?;
            *slot = Some(Arc::new(Mutex::new(conn)));
        }
        let guard = slot
            .as_ref()
            .expect("initialized")
            .clone()
            .lock_owned()
            .await;
        source.validate(generation)?;
        Ok(guard)
    }
    async fn stop(&self) {
        let mut slot = self.db.value.write().await;
        if let Some(conn) = slot.as_ref() {
            drop(conn.lock().await);
        }
        slot.take();
    }
}

pub struct CoordRuntime {
    task: Slot<SqliteCoordTaskStore>,
    workflow: OnceLock<Source>,
    teams: Arc<TeamsRuntime>,
    bus: Arc<GatewayEventBus>,
    owner: Weak<Self>,
    dispatcher: OnceLock<Weak<TeamDispatcher>>,
    notifier: OnceLock<Weak<crate::teams::messages::Aggregator>>,
    worker: Mutex<Option<Worker>>,
}
impl CoordRuntime {
    pub fn new(directory: Option<PathBuf>, bus: Arc<GatewayEventBus>) -> Arc<Self> {
        Arc::new_cyclic(|owner| Self {
            task: Slot::default(),
            workflow: Default::default(),
            teams: Arc::new(TeamsRuntime {
                directory,
                ..Default::default()
            }),
            bus,
            owner: owner.clone(),
            dispatcher: Default::default(),
            notifier: Default::default(),
            worker: Default::default(),
        })
    }
    pub fn install_notifier(self: &Arc<Self>, sink: &Arc<crate::teams::messages::Aggregator>) {
        let _ = self.notifier.set(Arc::downgrade(sink));
        sink.bind_runtime(self);
    }

    /// Capture admission before queueing the bus callback, including any
    /// notification timer. Delayed callbacks cannot use a later generation.
    pub fn spawn_team_event(
        &self,
        needs_tasks: bool,
        work: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let Some(teams) = self.teams.db.source.get() else {
            return;
        };
        let tasks = if needs_tasks {
            let Some(tasks) = self.task.source.get() else {
                return;
            };
            Some(tasks)
        } else {
            None
        };
        let mut changes = Vec::new();
        let mut guards = Vec::new();
        for source in std::iter::once(teams).chain(tasks) {
            let mut receiver = source.provider.subscribe_changes();
            let retired = source.retired.clone();
            guards.push(source.calls.token());
            if !source.available() {
                return;
            }
            changes.push(Box::pin(async move {
                tokio::select! { _ = receiver.recv()=>(), _ = retired.cancelled()=>() }
            }));
        }
        tokio::spawn(async move {
            tokio::select! { biased; _ = futures::future::select_all(changes)=>(), _ = work=>() }
            drop(guards);
        });
    }

    pub fn install_dispatcher(&self, dispatcher: &Arc<TeamDispatcher>) {
        let _ = self.dispatcher.set(Arc::downgrade(dispatcher));
    }
    pub fn install_sweeper(&self, coordinator: &Arc<SessionCoordinator>) {
        let _ = self.teams.coordinator.set(Arc::downgrade(coordinator));
    }
    fn wake(&self) {
        let Ok(mut worker) = self.worker.try_lock() else {
            return;
        };
        let Some(dispatcher) = self.dispatcher.get().and_then(Weak::upgrade) else {
            return;
        };
        let (Ok(tasks), Ok(teams)) = (self.task.source(), self.teams.db.source()) else {
            return;
        };
        if !tasks.available() || !teams.available() {
            return;
        }
        if worker.is_some() {
            dispatcher.signal();
            return;
        }
        let cancel = tasks.retired.child_token();
        let stop = cancel.clone();
        let retired = teams.retired.clone();
        let join = tokio::spawn(async move {
            tokio::select! {
                _ = retired.cancelled() => (),
                _ = dispatcher.run_loop(stop) => (),
            }
            tracing::info!("TeamDispatcher loop stopped");
        });
        *worker = Some(Worker { cancel, join });
    }
    pub(crate) fn mount(&self, name: &str, source: Source) -> Result<()> {
        if name == "workflow" {
            self.workflow
                .set(source.clone())
                .map_err(|_| failure("workflow already mounted"))?;
            if let Some(dispatcher) = self.dispatcher.get().and_then(Weak::upgrade) {
                dispatcher
                    .workflow
                    .set(source)
                    .map_err(|_| failure("workflow source already mounted"))?;
            }
            return Ok(());
        }
        let target = match name {
            "tasks" => &self.task.source,
            "teams" => &self.teams.db.source,
            _ => return Ok(()),
        };
        target
            .set(source)
            .map_err(|_| failure("collaboration store already mounted"))
    }
    pub(crate) fn teams(&self) -> Arc<TeamsRuntime> {
        self.teams.clone()
    }
    pub fn entry(self: &Arc<Self>) -> Arc<dyn CoordTaskStore> {
        Arc::new(TaskEntry {
            runtime: self.clone(),
            generation: None,
        })
    }
    pub async fn acquire(&self) -> Result<Arc<dyn CoordTaskStore>> {
        let generation = self.task.source()?.provider.generation();
        drop(self.store(Some(generation)).await?);
        Ok(Arc::new(TaskEntry {
            runtime: self
                .owner
                .upgrade()
                .ok_or_else(|| failure("runtime dropped"))?,
            generation: Some(generation),
        }))
    }
    async fn store(
        &self,
        generation: Option<u64>,
    ) -> Result<tokio::sync::RwLockReadGuard<'_, Option<SqliteCoordTaskStore>>> {
        let source = self.task.source()?;
        let generation = generation.unwrap_or_else(|| source.provider.generation());
        source.validate(generation)?;
        let slot = self.task.value.read().await;
        if slot.is_some() {
            source.validate(generation)?;
            return Ok(slot);
        }
        drop(slot);
        let mut slot = self.task.value.write().await;
        source.validate(generation)?;
        if slot.is_none() {
            let conn = open(source, self.teams.directory.clone(), "coord.db").await?;
            let store = SqliteCoordTaskStore::new(conn).with_event_bus(self.bus.clone());
            store.migrate().await?;
            source.validate(generation)?;
            *slot = Some(store);
        }
        Ok(tokio::sync::RwLockWriteGuard::downgrade(slot))
    }
    fn admit_claim(&self, selected: &CoordTask) -> Result<()> {
        if !self.task.source()?.available() {
            return Err(failure("Tasks is stopping"));
        }
        if selected.team_id.is_some() && !self.teams.db.source()?.available() {
            return Err(failure("Teams is stopping"));
        }
        if selected.metadata.get("workflow_run_id").is_some()
            && !self.workflow.get().is_some_and(Source::available)
        {
            return Err(failure("Workflow is stopping"));
        }
        Ok(())
    }
    pub async fn stop(&self) -> Result<()> {
        use crate::capability::provider::ProviderState;
        let provider = &self.task.source()?.provider;
        if provider.is_ready() {
            provider
                .transition(ProviderState::Stopping)
                .map_err(failure)?;
        }
        let calls = &self.task.source()?.calls;
        calls.close();
        calls.wait().await;
        self.stop_source("tasks").await?;
        if provider.state() == ProviderState::Stopping {
            provider
                .transition(ProviderState::Stopped)
                .map_err(failure)?;
            provider
                .transition(ProviderState::Disabled)
                .map_err(failure)?;
        }
        Ok(())
    }
    async fn release(&self) -> Result<()> {
        let mut slot = self.task.value.write().await;
        if let Some(store) = slot.as_ref() {
            drop(store.connection_handle().lock().await);
        }
        slot.take();
        Ok(())
    }
    pub(crate) async fn stop_source(&self, name: &str) -> Result<()> {
        let mut worker = self.worker.lock().await;
        let active = worker.is_some();
        Worker::stop(&mut worker).await?;
        if matches!(name, "tasks" | "teams") {
            if let Some(sink) = self.notifier.get().and_then(Weak::upgrade) {
                sink.discard_pending().await;
            }
        }
        if name == "teams" {
            Worker::stop(&mut *self.teams.sweeper.lock().await).await?;
        }
        {
            let slot = self.task.value.read().await;
            if let Some(store) = slot.as_ref() {
                for task in store.list_tasks(Default::default()).await? {
                    if name == "workflow" && task.metadata.get("workflow_run_id").is_none() {
                        continue;
                    }
                    if name == "teams" && task.team_id.is_none() {
                        continue;
                    }
                    if !matches!(
                        task.status,
                        CoordTaskStatus::Pending
                            | CoordTaskStatus::InProgress
                            | CoordTaskStatus::Blocked
                    ) {
                        continue;
                    }
                    let update = CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Paused),
                        result: Some(format!(
                            "{name} disabled; verify any previous attempt before resuming"
                        )),
                        ..Default::default()
                    };
                    store.update_task_if_current(&task, update).await?;
                }
                if let Some(dispatcher) = self.dispatcher.get().and_then(Weak::upgrade) {
                    dispatcher.drain(name == "workflow", store).await?;
                }
            }
        }
        match name {
            "tasks" => self.release().await?,
            "teams" => self.teams.stop().await,
            _ => (),
        }
        drop(worker);
        if active && name == "workflow" {
            self.wake();
        }
        Ok(())
    }
}

struct TaskEntry {
    runtime: Arc<CoordRuntime>,
    generation: Option<u64>,
}

macro_rules! task_operations {
    ($($(#[$attr:meta])* $method:ident($($param:ident : $ty:ty),*) -> $result:ty $(=> $wake:ident)?;)*) => {
        #[async_trait::async_trait]
        impl CoordTaskStore for TaskEntry {
            async fn claim_scheduled_task(
                &self,
                selected: &CoordTask,
                claim: ScheduledClaim,
            ) -> Result<Option<ClaimedTask>> {
                let store = self.runtime.store(self.generation).await?;
                let admit = || self.runtime.admit_claim(selected);
                admit()?;
                store::claim_with_admission(
                    store.as_ref().expect("initialized"), selected, claim,
                    None,
                    admit,
                ).await
            }
            $( $(#[$attr])* async fn $method(&self, $($param: $ty),*) -> Result<$result> {
                let store = self.runtime.store(self.generation).await?;
                let result = store.as_ref().expect("initialized").$method($($param),*).await;
                $(if result.is_ok() {self.runtime.$wake();})?
                result
            })*
        }
    }
}

task_operations! {
    create_task(task: NewCoordTask) -> CoordTask => wake;
    create_workflow_tasks(run_id: &str, tasks: Vec<NewCoordTask>) -> Vec<CoordTask> => wake;
    get_task(id: &str) -> Option<CoordTask>;
    read_task_settlement(id: &str) -> Option<(CoordTask, Option<TaskSettlementSnapshot>)>;
    update_task(id: &str, update: CoordTaskUpdate) -> CoordTask;
    edit_task(id: &str, update: CoordTaskUpdate) -> CoordTask => wake;
    update_task_if_current(observed: &CoordTask, update: CoordTaskUpdate) -> Option<CoordTask>;
    complete_claim(observed: &CoordTask, update: CoordTaskUpdate) -> Option<CoordTask>;
    retry_task(observed: &CoordTask) -> Option<CoordTask> => wake;
    control_task(id: &str, control: TaskControl) -> CoordTaskStatus => wake;

    settle_scheduled_run(claim: &ClaimedTask, outcome: ScheduledRunOutcome) -> SettlementDisposition;
    read_review_target(observed: &CoordTask) -> Option<ReviewTarget>;
    review_task_attempt(target: ReviewTarget, decision: TaskReviewDecision) -> ReviewDisposition => wake;
    submit_review(observed: &CoordTask, decision: TaskReviewDecision) -> ReviewDisposition => wake;
    list_tasks(filter: CoordTaskFilter) -> Vec<CoordTask>;
    list_workflow_settlement_run_ids(after: Option<&str>, limit: std::num::NonZeroUsize) -> Vec<String>;
    load_workflow_settlement_run(run_id: &str) -> Option<WorkflowSettlementSnapshot>;
    read_task_observation(team_id: &str, after: Option<TaskObservationCut>) -> TaskObservation;
    get_dependencies(id: &str) -> Vec<CoordTaskId>;
    get_dependents(id: &str) -> Vec<CoordTaskId>;
    get_newly_unblocked(settled_id: &str) -> Vec<CoordTask>;
    ensure_dependencies_exist(blocked_by: &[CoordTaskId]) -> ();
    acquire_lock(task_id: &str, agent_id: &str) -> ();
    release_lock(task_id: &str, agent_id: &str) -> ();
    release_stale_locks(max_age_secs: u64) -> usize;
    #[cfg(test)]
    start_task_run(task_id: &str, agent_id: &str) -> String;
    #[cfg(test)]
    finish_task_run(run_id: &str, status: TaskRunStatus, summary: Option<String>, error: Option<String>) -> ();
    list_task_runs(task_id: &str) -> Vec<CoordTaskRun>;
    list_prior_task_runs(attempt: &CoordTask) -> Vec<CoordTaskRun>;
    abandon_orphaned_runs(live_run_ids: &[String]) -> usize;
    stamp_abandoned_run_summary(task: &CoordTask, summary: &str) -> bool;
    add_task_comment(task_id: &str, author: &str, body: &str) -> CoordTaskComment;
    list_task_comments(task_id: &str) -> Vec<CoordTaskComment>;
    upsert_task_journal(input: NewTaskExitJournal) -> TaskExitJournal;
    get_task_journal(task_id: &str) -> Option<TaskExitJournal>;
    list_team_journals(team_id: &str) -> Vec<TaskExitJournal>;
    delete_team_tasks(team_id: &str) -> usize;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn collaboration_cold_start_and_stop_releases_shared_connection_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = CoordRuntime::new(
            Some(dir.path().to_owned()),
            Arc::new(GatewayEventBus::new()),
        );
        let provider = crate::capability::collaboration::ingress("tasks");
        runtime
            .mount(
                "tasks",
                Source {
                    provider: provider.clone(),
                    calls: Default::default(),
                    retired: Default::default(),
                },
            )
            .unwrap();
        let (a, b) = tokio::join!(runtime.acquire(), runtime.acquire());
        let old = a.unwrap();
        let _other = b.unwrap();
        let task = old
            .create_task(NewCoordTask {
                team_id: None,
                subject: "claim".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        let shared = runtime
            .task
            .value
            .read()
            .await
            .as_ref()
            .unwrap()
            .connection_handle();
        let weak = Arc::downgrade(&shared);
        {
            let db = shared.lock().await;
            let claim = old.claim_scheduled_task(&task, ScheduledClaim::Run);
            tokio::pin!(claim);
            assert!(futures::poll!(&mut claim).is_pending());
            provider
                .transition(crate::capability::provider::ProviderState::Stopping)
                .unwrap();
            drop(db);
            assert!(claim.await.is_err());
            assert_eq!(
                shared
                    .lock()
                    .await
                    .query_row("SELECT COUNT(*) FROM coord_task_runs", [], |row| row
                        .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
        let snapshots = crate::teams::SqliteSnapshotStore::deferred(&runtime);
        assert!(snapshots.list(None).await.is_err());
        shared
            .lock()
            .await
            .execute_batch("ALTER TABLE coord_tasks RENAME TO unavailable")
            .unwrap();
        assert!(runtime.stop().await.is_err());
        assert_eq!(
            provider.state(),
            crate::capability::provider::ProviderState::Stopping
        );
        assert!(old.get_task("missing").await.is_err());
        shared
            .lock()
            .await
            .execute_batch("ALTER TABLE unavailable RENAME TO coord_tasks")
            .unwrap();
        drop(shared);
        runtime.stop().await.unwrap();
        assert!(weak.upgrade().is_none());
        assert!(snapshots.list(None).await.is_err());
        assert!(dir.path().join("coord.db").exists());
        crate::capability::collaboration::set_enabled(&provider, true);
        assert!(old.get_task("missing").await.is_err());
        assert!(runtime
            .acquire()
            .await
            .unwrap()
            .get_task("missing")
            .await
            .unwrap()
            .is_none());
    }
}
