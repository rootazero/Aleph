//! Lazy stores owned by the collaboration sources. A published entry never
//! moves to a replacement provider, even if the replacement has the same id.
use super::scheduler::TaskScheduler;
use super::{store::SqliteCoordTaskStore, *};
use crate::capability::provider::ProviderHandle;
use crate::error::{AlephError, Result};
use crate::gateway::event_bus::GatewayEventBus;
use crate::teams::sessions::SessionCoordinator;
use crate::teams::{
    artifacts::SqliteArtifactStore, messages::SqliteMessageStore, sessions::SqliteSessionStore,
    SqliteEventLogStore, SqliteTeamStore,
};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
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
    pub withdrawn: CancellationToken,
    pub retired: CancellationToken,
}

impl Source {
    pub(crate) fn available(&self) -> bool {
        self.provider.is_ready() && !self.withdrawn.is_cancelled() && !self.retired.is_cancelled()
    }
    fn validate(&self, generation: u64) -> Result<()> {
        if self.withdrawn.is_cancelled() || self.retired.is_cancelled() {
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
    source: std::sync::RwLock<Option<Source>>,
    value: RwLock<Option<T>>,
}
impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            source: Default::default(),
            value: RwLock::new(None),
        }
    }
}
impl<T> Slot<T> {
    fn source(&self) -> Result<Source> {
        self.source
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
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
            let conn = open(&source, self.directory.clone(), "teams.db").await?;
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

type SessionWorker = dyn Fn(Arc<SqliteCoordTaskStore>, CancellationToken) -> futures::future::BoxFuture<'static, ()>
    + Send
    + Sync;

pub struct CoordRuntime {
    session_start: OnceLock<Arc<SessionWorker>>,
    session_worker: Mutex<Option<Worker>>,
    task: Slot<SqliteCoordTaskStore>,
    workflow: Slot<()>,
    swarm: Slot<()>,
    // Stop takes the write side only for the transition to Stopping. Never
    // hold a provider, registry or configuration lock across database work.
    pub(crate) admission: Arc<RwLock<()>>,
    resume_dispatch: AtomicBool,
    teams: Arc<TeamsRuntime>,
    pub(super) bus: Arc<GatewayEventBus>,
    owner: Weak<Self>,
    dispatcher: OnceLock<Weak<TaskScheduler>>,
    notifier: OnceLock<Weak<crate::teams::messages::Aggregator>>,
    worker: Mutex<Option<Worker>>,
}
impl CoordRuntime {
    pub fn new(directory: Option<PathBuf>, bus: Arc<GatewayEventBus>) -> Arc<Self> {
        Arc::new_cyclic(|owner| Self {
            task: Slot::default(),
            session_start: Default::default(),
            session_worker: Default::default(),
            workflow: Default::default(),
            swarm: Default::default(),
            admission: Default::default(),
            resume_dispatch: Default::default(),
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
        let Ok(teams) = self.teams.db.source() else {
            return;
        };
        let tasks = if needs_tasks {
            let Ok(tasks) = self.task.source() else {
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

    pub(crate) fn recovery_slots(&self) -> Option<Arc<tokio::sync::Semaphore>> {
        self.dispatcher
            .get()?
            .upgrade()
            .map(|scheduler| scheduler.recovery_slots.clone())
    }

    pub fn install_dispatcher(&self, dispatcher: &Arc<TaskScheduler>) {
        let _ = dispatcher.runtime.set(self.owner.clone());
        let _ = self.dispatcher.set(Arc::downgrade(dispatcher));
    }
    pub fn install_sweeper(&self, coordinator: &Arc<SessionCoordinator>) {
        let _ = self.teams.coordinator.set(Arc::downgrade(coordinator));
    }
    /// At boot the scheduler is installed before the capability sources are
    /// attached. A persisted queue needs a first tick without a new write.
    pub(crate) fn recover_existing(&self) {
        if !self.task.source().is_ok_and(|source| source.available())
            || !(self.member_dispatch_available()
                || self.workflow_available()
                || self.swarm_available())
            || self.dispatcher.get().is_none()
        {
            return;
        }
        let directory = self
            .teams
            .directory
            .clone()
            .or_else(aleph_protocol::paths::data_dir);
        if directory.is_some_and(|dir| dir.join("coord.db").is_file()) {
            self.wake();
        }
    }
    pub(crate) fn install_session_worker(&self, start: Arc<SessionWorker>) {
        let _ = self.session_start.set(start);
        self.recover_existing();
    }

    fn wake_session(&self) {
        let Some(start) = self.session_start.get().cloned() else {
            return;
        };
        let Ok(mut worker) = self.session_worker.try_lock() else {
            return;
        };
        if worker.as_ref().is_some_and(|w| !w.join.is_finished()) || !self.workflow_available() {
            return;
        }
        let Ok(tasks) = self.task.source() else {
            return;
        };
        if !tasks.available() {
            return;
        }
        let cancel = tasks.retired.child_token();
        let stop = cancel.clone();
        let owner = self.owner.clone();
        let join = tokio::spawn(async move {
            let store = {
                let Some(runtime) = owner.upgrade() else {
                    return;
                };
                let slot = match runtime.store(None).await {
                    Ok(slot) => slot,
                    Err(error) => {
                        tracing::warn!(%error,"Session workflow store unavailable");
                        return;
                    }
                };
                Arc::new(slot.as_ref().expect("initialized").clone())
            };
            if !stop.is_cancelled() {
                start(store, stop).await;
            }
        });
        *worker = Some(Worker { cancel, join });
    }

    fn wake(&self) {
        self.wake_session();
        let Ok(mut worker) = self.worker.try_lock() else {
            return;
        };
        let Some(dispatcher) = self.dispatcher.get().and_then(Weak::upgrade) else {
            return;
        };
        let Ok(tasks) = self.task.source() else {
            return;
        };
        if !tasks.available()
            || !(self.member_dispatch_available()
                || self.workflow_available()
                || self.swarm_available())
        {
            return;
        }
        if worker.is_some() {
            dispatcher.signal();
            return;
        }
        let cancel = tasks.retired.child_token();
        let stop = cancel.clone();
        let join = tokio::spawn(async move {
            dispatcher.run_loop(stop).await;
            tracing::info!("TaskScheduler loop stopped");
        });
        *worker = Some(Worker { cancel, join });
    }
    pub(crate) fn mount(&self, name: &str, source: Source) -> Result<()> {
        let target = match name {
            "tasks" => &self.task.source,
            "teams" => &self.teams.db.source,
            "workflow" => &self.workflow.source,
            "swarm" => &self.swarm.source,
            _ => return Ok(()),
        };
        let mut current = target
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if current
            .as_ref()
            .is_some_and(|previous| !previous.retired.is_cancelled())
        {
            return Err(failure("collaboration store already mounted"));
        }
        *current = Some(source);
        Ok(())
    }
    pub(crate) fn member_dispatch_available(&self) -> bool {
        self.task.source().is_ok_and(|s| s.available())
            && self.teams.db.source().is_ok_and(|s| s.available())
    }
    pub(crate) fn swarm_available(&self) -> bool {
        self.swarm.source().is_ok_and(|s| s.available())
    }
    pub(crate) async fn swarm_store(
        &self,
    ) -> Result<tokio::sync::RwLockReadGuard<'_, Option<SqliteCoordTaskStore>>> {
        if !self.swarm_available() {
            return Err(failure("Swarm unavailable"));
        }
        self.store(None).await
    }
    pub(crate) fn workflow_available(&self) -> bool {
        self.workflow.source().is_ok_and(|s| s.available())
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
    #[cfg(test)]
    pub(crate) fn task_retirement(&self) -> CancellationToken {
        self.task.source().unwrap().retired
    }
    #[cfg(test)]
    pub(crate) async fn connection_weak(&self) -> Weak<Mutex<Connection>> {
        self.task
            .value
            .read()
            .await
            .as_ref()
            .map(|store| Arc::downgrade(&store.connection_handle()))
            .unwrap_or_default()
    }
    pub async fn acquire(&self) -> Result<Arc<dyn CoordTaskStore>> {
        let source = self.task.source()?;
        let generation = (source.clone(), source.provider.generation());
        drop(self.store(Some(&generation)).await?);
        Ok(Arc::new(TaskEntry {
            runtime: self
                .owner
                .upgrade()
                .ok_or_else(|| failure("runtime dropped"))?,
            generation: Some(generation),
        }))
    }
    pub(super) async fn store(
        &self,
        generation: Option<&(Source, u64)>,
    ) -> Result<tokio::sync::RwLockReadGuard<'_, Option<SqliteCoordTaskStore>>> {
        let source = self.task.source()?;
        let generation = match generation {
            Some((original, generation)) if original.provider.same_instance(&source.provider) => {
                *generation
            }
            Some(_) => return Err(failure("collaboration source replaced")),
            None => source.provider.generation(),
        };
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
            let conn = open(&source, self.teams.directory.clone(), "coord.db").await?;
            let store = SqliteCoordTaskStore::new(conn).with_event_bus(self.bus.clone());
            store.migrate().await?;
            store.interrupt_decisions(false).await?;
            use crate::gateway::security::store::slot::{users_authority, UsersAuthority};
            if let UsersAuthority::Durable(security) = users_authority() {
                if let Err(error) = store.recover_guided(security).await {
                    tracing::warn!(?error, "Pending native resumes retained for redelivery");
                }
            }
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
        if selected.metadata.get("swarm_run_id").is_some() && !self.swarm_available() {
            return Err(failure("Swarm is stopping"));
        }
        if selected.metadata.get("workflow_run_id").is_some() && !self.workflow_available() {
            return Err(failure("Workflow is stopping"));
        }
        Ok(())
    }
    pub async fn stop(&self) -> Result<()> {
        use crate::capability::provider::ProviderState;
        let admission = self.admission.write().await;
        let source = self.task.source()?;
        let provider = &source.provider;
        if provider.is_ready() {
            provider
                .transition(ProviderState::Stopping)
                .map_err(failure)?;
        }
        drop(admission);
        let calls = &source.calls;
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
        if matches!(name, "workflow" | "tasks") {
            Worker::stop(&mut *self.session_worker.lock().await).await?;
        }
        let mut worker = self.worker.lock().await;
        if name != "tasks" && worker.is_some() {
            self.resume_dispatch.store(true, Ordering::Release);
        }
        let loop_result = Worker::stop(&mut worker).await;
        if matches!(name, "tasks" | "teams") {
            if let Some(sink) = self.notifier.get().and_then(Weak::upgrade) {
                sink.discard_pending().await;
            }
        }
        if name == "teams" {
            Worker::stop(&mut *self.teams.sweeper.lock().await).await?;
        }
        let pause = async {
            let slot = self.task.value.read().await;
            if let Some(store) = slot.as_ref() {
                #[cfg(test)]
                if PAUSE_CUT.try_with(|_| ()).is_ok() {
                    tokio::task::yield_now().await;
                }
                store.pause_source(name).await?;
            }
            Ok::<_, AlephError>(())
        };
        // Even failed persistence must not leave a member running. A retry
        // still owns the dispatcher intent and any unconfirmed attempts.
        let drain = async {
            if let Some(dispatcher) = self.dispatcher.get().and_then(Weak::upgrade) {
                dispatcher.drain_source(name).await?;
            }
            Ok::<_, AlephError>(())
        };
        // Cancellation can synchronously settle the attempt. Invalidate its
        // claim first, but always drain, even when the pause write fails.
        let pause_result = pause.await;
        let drain_result = drain.await;
        loop_result?;
        drain_result?;
        pause_result?;
        match name {
            "tasks" => self.release().await?,
            "teams" => self.teams.stop().await,
            _ => (),
        }
        drop(worker);
        if name != "tasks" && self.resume_dispatch.swap(false, Ordering::AcqRel) {
            self.wake();
        }
        Ok(())
    }
}

struct TaskEntry {
    runtime: Arc<CoordRuntime>,
    generation: Option<(Source, u64)>,
}

macro_rules! task_operations {
    ($($(#[$attr:meta])* $method:ident($($param:ident : $ty:ty),*) -> $result:ty $(=> $wake:ident)?;)*) => {
        #[async_trait::async_trait]
        impl CoordTaskStore for TaskEntry {
            async fn workflow_questions(&self, user: &str, session: &str, receipt: Option<&str>) -> Result<Vec<(run::RunSpec, CoordTask)>> {
                if !self.runtime.workflow_available() || !self.runtime.task.source().is_ok_and(|s| s.available()) {
                    return Ok(Vec::new());
                }
                // Ordinary chat must not create a coordination database.
                if self.runtime.task.value.read().await.is_none() && !self.runtime.teams.directory.clone()
                    .or_else(aleph_protocol::paths::data_dir).is_some_and(|dir| dir.join("coord.db").is_file()) {
                    return Ok(Vec::new());
                }
                let store = self.runtime.store(self.generation.as_ref()).await?;
                store.as_ref().expect("initialized").workflow_questions(user, session, receipt).await
            }
            async fn admit_template(&self) -> Result<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
                let lease = self.runtime.admission.clone().read_owned().await;
                if !self.runtime.teams.db.source()?.available() { return Err(failure("Teams unavailable")); }
                drop(self.runtime.store(self.generation.as_ref()).await?);
                Ok(Some(lease))
            }
            async fn begin_dispatch(&self, claim: &ClaimedTask) -> Result<bool> {
                let store = self.runtime.store(self.generation.as_ref()).await?;
                let _permit = self.runtime.admission.try_read().map_err(|_| failure("collaboration stopping"))?;
                self.runtime.admit_claim(claim)?;
                store.as_ref().expect("initialized").begin_dispatch(claim).await
            }
            async fn settle_scheduled_run(
                &self,
                claim: &ClaimedTask,
                mut outcome: ScheduledRunOutcome,
            ) -> Result<SettlementDisposition> {
                let store = self.runtime.store(self.generation.as_ref()).await?;
                // A failed pause may leave a live claim. A shutdown cancellation
                // must never turn it into a terminal task before the retry.
                if outcome.update.status == Some(CoordTaskStatus::Cancelled)
                    && self.runtime.admit_claim(claim).is_err()
                {
                    outcome.update.status = Some(CoordTaskStatus::Paused);
                    outcome.update.result = Some("Source stopped; verify the previous attempt before resuming".into());
                }
                store.as_ref().expect("initialized").settle_scheduled_run(claim, outcome).await
            }
            async fn claim_scheduled_task(
                &self,
                selected: &CoordTask,
                claim: ScheduledClaim,
            ) -> Result<Option<ClaimedTask>> {
                let store = self.runtime.store(self.generation.as_ref()).await?;
                if selected.scope.columns().0.is_some(){return Ok(None);}
                self.runtime.admit_claim(selected)?;
                let db=store.as_ref().expect("initialized");
                let bound=db.task_run(&selected.id).await?;
                let nested=bound.as_ref().is_some_and(|spec|spec.parent_run.is_some());
                if nested && !(self.runtime.workflow_available() && self.runtime.swarm_available()){return Ok(None)}
                if let Some(parent)=bound.as_ref().filter(|spec|spec.kind==run::RunKind::Workflow).and_then(|s|s.parent_run.as_deref()){
                    let scheduler=self.runtime.dispatcher.get().and_then(Weak::upgrade).ok_or_else(||failure("Swarm scheduler unavailable"))?;
                    let spec=db.child_parent(parent).await?;
                    if scheduler.swarm_authority(&spec).await.is_err(){scheduler.pause_unauthorized_swarm(db,parent,&spec,None).await?;return Ok(None)}
                    if !crate::gateway::goal_budget::swarm_budget_available(scheduler.context.session_store(),&spec.origin.session).await{db.wait_for_budget(parent,None).await?;return Ok(None)}
                }
                if let Some(id)=selected.metadata["swarm_run_id"].as_str(){
                    let db=store.as_ref().expect("initialized");
                    let spec=db.task_run(&selected.id).await?.ok_or_else(||failure("Missing Swarm launch binding"))?;
                    let scheduler=self.runtime.dispatcher.get().and_then(Weak::upgrade).ok_or_else(||failure("Swarm scheduler unavailable"))?;
                    if scheduler.swarm_authority(&spec).await.is_err(){
                        scheduler.pause_unauthorized_swarm(db, id, &spec, None).await?;
                        return Ok(None);
                    }
                }
                let admit = || {
                    let permit = self.runtime.admission.try_read().map_err(|_| failure("collaboration stopping"))?;
                    self.runtime.admit_claim(selected)?;
                    if nested && !(self.runtime.workflow_available() && self.runtime.swarm_available()){return Err(failure("Child source stopped"))}
                    Ok(permit)
                };
                store::claim_with_admission(
                    store.as_ref().expect("initialized"), selected, claim,
                    None,
                    admit,
                ).await
            }
            $( $(#[$attr])* async fn $method(&self, $($param: $ty),*) -> Result<$result> {
                let store = self.runtime.store(self.generation.as_ref()).await?;
                let result = store.as_ref().expect("initialized").$method($($param),*).await;
                $(if result.is_ok() {self.runtime.$wake();})?
                result
            })*
        }
    }
}

task_operations! {
    replay_launch(root:&str,principal:&str,scope:&str,message_id:&str,created_at:i64,plan_digest:&str) -> Option<super::MaterializedWorkflow>;
    commit_launch(graph:&super::CompiledLaunch) -> super::MaterializedWorkflow => wake;
    archive_state(run:&str) -> crate::workflow::archive::ArchiveState;
    launch_history(root:&str,principal:&str,scope:&str) -> Vec<CoordTask>;
    activate_loop_launch(root:&str,run:&str) -> () => wake;
    observe_launch(root:&str,run:&str) -> Vec<CoordTask>;
    launch_tasks(root:&str,principal:&str,scope:&str,run:&str) -> Vec<CoordTask>;
    scoped_workflow_questions(root:&str,principal:&str,scope:&str,session_created_at:i64) -> Vec<CoordTask>;
    workflow_dispatch(id:&str) -> Option<store::dispatch::DispatchRef>;
    create_scoped(scope:&super::TaskScope,input:NewCoordTask) -> CoordTask => wake;
    list_scoped(scope:&super::TaskScope,filter:CoordTaskFilter) -> Vec<CoordTask>;
    list_workflow_tasks(root:&str,run:&str) -> Vec<CoordTask>;
    list_team_tasks(filter:CoordTaskFilter) -> Vec<CoordTask>;
    claim_scoped(scope:&super::TaskScope,selected:&CoordTask,claim:ScheduledClaim) -> Option<ClaimedTask>;
    run_records(user: &str, query: run::RunQuery) -> Vec<run::RunRecord>;
    control_run(user: &str, id: &str, request: &str, action: run::RunControl) -> () => wake;
    team_run_refs(team: &str) -> Vec<super::store::delivery::RunRef>;
    recovery_pending(task_id: &str) -> bool;
    refuse_personal_dispatch(claim: &ClaimedTask) -> bool;
    interrupted_dispatch(claim: &ClaimedTask) -> Option<String>;
    dispatch_evidence(claim: &ClaimedTask) -> recovery::DispatchEvidence;
    record_dispatch_result(claim: &ClaimedTask, outcome: &ScheduledRunOutcome) -> bool;
    create_task(task: NewCoordTask) -> CoordTask => wake;
    record_launch(spec: &run::RunSpec, action: run::LaunchAction) -> Option<run::RunReceipt>;
    commit_run(spec: &run::RunSpec, steps: Vec<run::StepDraft>) -> run::RunReceipt => wake;
    create_workflow_tasks(run_id: &str, tasks: Vec<NewCoordTask>) -> Vec<CoordTask> => wake;
    get_task(id: &str) -> Option<CoordTask>;
    read_task_settlement(id: &str) -> Option<(CoordTask, Option<TaskSettlementSnapshot>)>;
    update_task(id: &str, update: CoordTaskUpdate) -> CoordTask => wake;
    edit_task(id: &str, update: CoordTaskUpdate) -> CoordTask => wake;
    update_task_if_current(observed: &CoordTask, update: CoordTaskUpdate) -> Option<CoordTask> => wake;
    complete_claim(observed: &CoordTask, update: CoordTaskUpdate) -> Option<CoordTask> => wake;
    retry_task(observed: &CoordTask) -> Option<CoordTask> => wake;
    control_task(id: &str, control: TaskControl) -> CoordTaskStatus => wake;


    read_review_target(observed: &CoordTask) -> Option<ReviewTarget>;
    review_task_attempt(target: ReviewTarget, decision: TaskReviewDecision) -> ReviewDisposition => wake;
    submit_review(observed: &CoordTask, decision: TaskReviewDecision) -> ReviewDisposition => wake;
    control_swarm(control: &super::child_run::VerifiedControl) -> serde_json::Value => wake;
    task_run(id: &str) -> Option<run::RunSpec>;
    select_tasks(filter: CoordTaskFilter, selection: run::TaskSelection) -> Vec<CoordTask>;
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
tokio::task_local! {pub(crate) static BEFORE_COMMIT: Box<dyn Fn() + Send>;}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn collaboration_cold_start_and_stop_releases_shared_connection_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = runtime_stop_tests::mounted(dir.path());
        let provider = runtime.task.source().unwrap().provider;
        let (a, b) = tokio::join!(runtime.acquire(), runtime.acquire());
        let old = a.unwrap();
        let _other = b.unwrap();
        let task = old
            .create_task(NewCoordTask {
                team_id: Some("T".into()),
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collaboration_round1_claim_commit_orders_stop() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = runtime_stop_tests::mounted(dir.path());
        let provider = runtime.task.source().unwrap().provider;
        let store = runtime.acquire().await.unwrap();
        let task = store
            .create_task(NewCoordTask {
                team_id: Some("T".into()),
                subject: "commit".into(),
                description: String::new(),
                owner: Some("agent".into()),
                priority: Priority::Normal,
                blocked_by: vec![],
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        let (entered, mut at_commit) = tokio::sync::mpsc::unbounded_channel();
        let (release, wait) = std::sync::mpsc::channel();
        let claim = tokio::spawn(BEFORE_COMMIT.scope(
            Box::new(move || {
                entered.send(()).unwrap();
                let _ = wait.recv();
            }),
            async move { store.claim_scheduled_task(&task, ScheduledClaim::Run).await },
        ));
        at_commit.recv().await.unwrap();
        let stop = runtime.stop();
        tokio::pin!(stop);
        assert!(futures::poll!(&mut stop).is_pending());
        let still_ready = provider.is_ready();
        release.send(()).unwrap();
        assert!(claim.await.unwrap().unwrap().is_some());
        stop.await.unwrap();
        assert!(
            still_ready,
            "stopping became visible before an admitted commit"
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn collaboration_round1_pause_failure_still_cancels_and_restores_dispatch() {
    use crate::teams::dispatcher::lifecycle_tests::{dispatcher, running};
    let dir = tempfile::tempdir().unwrap();
    let runtime = CoordRuntime::new(
        Some(dir.path().to_owned()),
        Arc::new(GatewayEventBus::new()),
    );
    for name in ["tasks", "teams", "workflow"] {
        runtime
            .mount(
                name,
                Source {
                    provider: crate::capability::collaboration::ingress(name),
                    calls: Default::default(),
                    withdrawn: Default::default(),
                    retired: Default::default(),
                },
            )
            .unwrap();
    }
    let store = runtime.acquire().await.unwrap();
    let (d, adapter) = dispatcher(dir.path(), store).await;
    running(&d).await;
    runtime.install_dispatcher(&d);
    let cancel = CancellationToken::new();
    *runtime.worker.lock().await = Some(Worker {
        join: tokio::spawn(cancel.clone().cancelled_owned()),
        cancel,
    });
    let db = runtime
        .task
        .value
        .read()
        .await
        .as_ref()
        .unwrap()
        .connection_handle();
    db.lock()
        .await
        .execute_batch("ALTER TABLE coord_tasks RENAME TO unavailable")
        .unwrap();
    assert!(runtime.stop_source("workflow").await.is_err());
    assert_eq!(adapter.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    db.lock()
        .await
        .execute_batch("ALTER TABLE unavailable RENAME TO coord_tasks")
        .unwrap();
    assert!(runtime.stop_source("workflow").await.is_err());
    runtime.stop_source("workflow").await.unwrap();
    assert!(runtime.worker.lock().await.is_some());
    Worker::stop(&mut *runtime.worker.lock().await)
        .await
        .unwrap();
}

#[cfg(test)]
tokio::task_local! {static PAUSE_CUT: ();}

#[cfg(test)]
async fn cancellation_settlement(name: &str, fail_pause: bool) {
    use crate::teams::dispatcher::lifecycle_tests::{dispatcher, settling_member};
    let dir = tempfile::tempdir().unwrap();
    let runtime = CoordRuntime::new(
        Some(dir.path().to_owned()),
        Arc::new(GatewayEventBus::new()),
    );
    let provider = crate::capability::collaboration::ingress(name);
    for source in ["tasks", "teams", "workflow"] {
        runtime
            .mount(
                source,
                Source {
                    provider: if source == name {
                        provider.clone()
                    } else {
                        crate::capability::collaboration::ingress(source)
                    },
                    calls: Default::default(),
                    withdrawn: Default::default(),
                    retired: Default::default(),
                },
            )
            .unwrap();
    }
    let store = runtime.acquire().await.unwrap();
    let (d, adapter) = dispatcher(dir.path(), store.clone()).await;
    let id = settling_member(&d, &adapter, name == "workflow").await;
    runtime.install_dispatcher(&d);
    let db = runtime
        .task
        .value
        .read()
        .await
        .as_ref()
        .unwrap()
        .connection_handle();
    if fail_pause {
        db.lock().await.execute_batch("CREATE TRIGGER fail_pause BEFORE UPDATE ON coord_tasks WHEN NEW.status='paused' BEGIN SELECT RAISE(ABORT,'pause unavailable'); END;").unwrap();
    }
    provider
        .transition(crate::capability::provider::ProviderState::Stopping)
        .unwrap();
    let stop = PAUSE_CUT.scope((), runtime.stop_source(name)).await;
    assert_eq!(adapter.0.load(Ordering::SeqCst), 1);
    let settlement = adapter.2.get().expect("cancel must settle the attempt");
    if fail_pause {
        assert!(settlement
            .as_ref()
            .unwrap_err()
            .contains("pause unavailable"));
        assert!(stop.is_err());
        db.lock()
            .await
            .execute_batch("DROP TRIGGER fail_pause")
            .unwrap();
        runtime.stop_source(name).await.unwrap();
    } else {
        assert_eq!(settlement.as_ref().unwrap(), &SettlementDisposition::Stale);
        stop.unwrap();
    }
    assert_eq!(
        store.get_task(&id).await.unwrap().unwrap().status,
        CoordTaskStatus::Paused
    );
    provider
        .transition(crate::capability::provider::ProviderState::Stopped)
        .unwrap();
    provider
        .transition(crate::capability::provider::ProviderState::Disabled)
        .unwrap();
    crate::capability::collaboration::set_enabled(&provider, true);
    assert_eq!(
        store.control_task(&id, TaskControl::Resume).await.unwrap(),
        CoordTaskStatus::Pending
    );
    Worker::stop(&mut *runtime.worker.lock().await)
        .await
        .unwrap();
}
#[cfg(test)]
#[tokio::test]
async fn collaboration_round2_workflow_cancel_settles() {
    cancellation_settlement("workflow", false).await;
}
#[cfg(test)]
#[tokio::test]
async fn collaboration_round2_teams_cancel_settles() {
    cancellation_settlement("teams", false).await;
}
#[cfg(test)]
#[tokio::test]
async fn collaboration_round2_pause_failure_cancel_settles() {
    cancellation_settlement("workflow", true).await;
}

#[cfg(test)]
#[path = "runtime_stop_tests.rs"]
pub(crate) mod runtime_stop_tests;
