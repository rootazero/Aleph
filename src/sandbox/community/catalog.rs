//! Passive projection of operator decisions and this Core's process owners.
use super::*;
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};
use std::sync::{Arc, Mutex, PoisonError};
use tokio_util::{
    sync::CancellationToken,
    task::{task_tracker::TaskTrackerToken, TaskTracker},
};

// The registry is atomically replaced. Ignore the online audit tail as well as
// the archive pointer. Never take a creating lock or recover jobs on discovery.
#[derive(Default, Deserialize)]
struct Catalog {
    sources: BTreeMap<String, Source>,
    bindings: Vec<Binding>,
    jobs: BTreeMap<Uuid, String>,
    cleanup_unconfirmed: BTreeSet<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct AdapterStatus {
    declared: bool,
    plugin: bool,
    enabled: bool,
    authorized: bool,
    selected: bool,
    starting: bool,
    available: bool,
    failed: bool,
    cleanup_unconfirmed: bool,
    generation: u64,
}

// Complete one exact job after reading its registry row but before probing its lock.
#[cfg(test)]
pub(super) static FINISH_BEFORE_PROBE: Mutex<Option<Dispatch>> = Mutex::new(None);

impl Catalog {
    fn blocked(&self, store: &CommunityRegistry, id: &str) -> bool {
        #[cfg(test)]
        {
            let mut pending = FINISH_BEFORE_PROBE.lock().unwrap();
            if pending.as_ref().is_some_and(|job| {
                self.jobs
                    .get(&job.execution_id())
                    .is_some_and(|owner| owner == id)
            }) {
                pending
                    .take()
                    .unwrap()
                    .finish(aleph_slot_api::sandbox::Cleanup::Confirmed)
                    .unwrap();
            }
        }
        if self.cleanup_unconfirmed.contains(id) {
            return true;
        }
        let missing: Vec<_> = self
            .jobs
            .iter()
            .filter_map(|(&job, owner)| {
                (owner == id && !store.running(job).unwrap_or(false)).then_some(job)
            })
            .collect();
        if missing.is_empty() {
            return false;
        }
        // finish_locked removes a job before releasing its lock. Recheck all
        // suspect UUIDs in one atomic image taken after the last lock probe.
        let Ok(Some(latest)) = store.read_passive::<Catalog>() else {
            return true;
        };
        latest.cleanup_unconfirmed.contains(id)
            || missing
                .iter()
                .any(|job| latest.jobs.get(job).is_some_and(|owner| owner == id))
    }

    fn grants<'a>(&'a self, id: &'a str) -> impl Iterator<Item = Uuid> + 'a {
        self.bindings
            .iter()
            .filter_map(move |b| (b.id == id).then_some(b.grant.as_ref()?.authorization))
    }
}

type SourceKey = (String, Option<Uuid>);

#[derive(Default)]
pub(crate) struct CommunityRuntime {
    pub(crate) publication: Mutex<()>,
    owners: Mutex<BTreeMap<SourceKey, Arc<Adapter>>>,
    tasks: TaskTracker,
}

impl CommunityRuntime {
    pub(crate) fn seal(&self) {
        self.tasks.close();
    }

    pub(crate) async fn drain(&self) -> Result<(), crate::sandbox::SandboxError> {
        tokio::time::timeout(process::STOP_WAIT + process::CHILD_WAIT, self.tasks.wait())
            .await
            .map_err(|_| {
                crate::sandbox::SandboxError::ExecutionFailed(
                    "community sandbox cleanup timed out".into(),
                )
            })
    }

    pub(super) fn track(
        &self,
        registry: &CommunityRegistry,
        selection: &Selection,
    ) -> Result<Tracked, CommunityError> {
        // Register before testing closure. A racing close either observes this
        // token through finish_locked, or prevents this task from starting.
        let token = self.tasks.token();
        if self.tasks.is_closed() {
            return Err(CommunityError::Cancelled);
        }
        let key = (selection.binding().id.clone(), Some(selection.generation));
        let adapter = self
            .owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.clone())
            .or_insert_with(|| Adapter::new(registry, key))
            .clone();
        Ok(Tracked {
            adapter,
            _token: token,
        })
    }

    pub(crate) fn sample(
        &self,
        registry: &CommunityRegistry,
        enabled: bool,
    ) -> Result<Vec<(Arc<Adapter>, AdapterStatus)>> {
        let state = registry.read_passive::<Catalog>()?.unwrap_or_default();
        let ids: BTreeSet<_> = state
            .sources
            .keys()
            .chain(state.bindings.iter().map(|b| &b.id))
            .chain(state.jobs.values())
            .chain(&state.cleanup_unconfirmed)
            .collect();
        let adapters = {
            let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
            owners.retain(|(id, generation), adapter| {
                Arc::strong_count(adapter) > 1
                    || ids.contains(id)
                        && state.sources.get(id).map(|source| source.generation) == *generation
            });
            ids.into_iter()
                .map(|id| {
                    let key = (id.clone(), state.sources.get(id).map(|s| s.generation));
                    owners
                        .entry(key.clone())
                        .or_insert_with(|| Adapter::new(registry, key))
                        .clone()
                })
                .collect::<Vec<_>>()
        };
        Ok(adapters
            .into_iter()
            .map(|owner| {
                let status = owner.status(&state, enabled);
                (owner, status)
            })
            .collect())
    }
}

pub(super) struct Tracked {
    pub(super) adapter: Arc<Adapter>,
    _token: TaskTrackerToken,
}

pub(crate) struct Adapter {
    registry: CommunityRegistry,
    key: SourceKey,
    pub(crate) handle: ProviderHandle,
    processes: Mutex<Processes>,
}

#[derive(Default)]
struct Processes {
    jobs: BTreeMap<Uuid, Job>,
    representative: Option<Uuid>,
    failed: bool,
}

struct Job {
    ready: bool,
    retiring: bool,
    authorization: Uuid,
    cancel: CancellationToken,
    shutdown: CancellationToken,
    deadline: tokio::time::Instant,
}

impl Job {
    fn active(&self) -> bool {
        !self.retiring
            && !self.cancel.is_cancelled()
            && !self.shutdown.is_cancelled()
            && self.deadline > tokio::time::Instant::now()
    }
}

impl Adapter {
    fn new(registry: &CommunityRegistry, key: SourceKey) -> Arc<Self> {
        let id =
            ProviderId::new(format!("sandbox.{}", key.0)).expect("nonempty adapter provider id");
        let handle = ProviderHandle::new(ProviderLifecycle::new(id, ProviderTransport::Bridge));
        handle
            .transition(ProviderState::Cold)
            .expect("initial adapter state");
        Arc::new(Self {
            registry: registry.clone(),
            key,
            handle,
            processes: Mutex::default(),
        })
    }

    pub(crate) fn id(&self) -> &str {
        &self.key.0
    }

    fn update(&self, change: impl FnOnce(&mut Processes)) {
        use ProviderState::*;
        let mut state = self
            .processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        change(&mut state);
        // A generation represents one peer. Keep that peer across unrelated
        // starts, and rotate the generation before another peer can serve.
        let next = state
            .representative
            .filter(|id| {
                state
                    .jobs
                    .get(id)
                    .is_some_and(|job| job.ready && job.active())
            })
            .or_else(|| {
                state
                    .jobs
                    .iter()
                    .find(|(_, job)| job.ready && job.active())
                    .map(|(&id, _)| id)
            })
            .or_else(|| {
                state
                    .jobs
                    .iter()
                    .find(|(_, job)| job.active())
                    .map(|(&id, _)| id)
            });
        let transition = |to| {
            self.handle
                .transition(to)
                .expect("serialized community lifecycle")
        };
        if state.representative != next && state.representative.is_some() {
            transition(Stopping);
        }
        // Lease retirement precedes terminal validation and reaping. Keep the
        // last peer stopping until its outcome is known or a successor starts.
        if self.handle.state() == Stopping && (next.is_some() || state.jobs.is_empty()) {
            transition(if state.failed && next.is_none() {
                Failed
            } else {
                Stopped
            });
        }
        if state.representative != next && next.is_some() {
            transition(Starting);
        }
        state.representative = next;
        if next.is_some_and(|id| state.jobs[&id].ready) && self.handle.state() == Starting {
            transition(Ready);
        }
    }

    pub(super) fn start(
        &self,
        job: &Dispatch,
        cancel: CancellationToken,
        shutdown: CancellationToken,
        deadline: tokio::time::Instant,
    ) {
        let authorization = job
            .selection()
            .binding()
            .grant
            .as_ref()
            .expect("admitted dispatch")
            .authorization;
        self.update(|state| {
            state.jobs.insert(
                job.execution_id(),
                Job {
                    ready: false,
                    retiring: false,
                    authorization,
                    cancel,
                    shutdown,
                    deadline,
                },
            );
        });
    }

    pub(super) fn ready(&self, id: Uuid) {
        self.update(|state| {
            if let Some(job) = state.jobs.get_mut(&id) {
                job.ready = true;
            }
            state.failed = false;
        });
    }

    pub(super) fn retire(&self, id: Uuid) {
        self.update(|state| {
            if let Some(job) = state.jobs.get_mut(&id) {
                job.retiring = true;
            }
        });
    }

    pub(super) fn stop(&self, id: Uuid, failed: bool) {
        self.update(|state| {
            state.jobs.remove(&id);
            state.failed |= failed;
        });
    }

    fn matches(&self, state: &Catalog, processes: &Processes) -> bool {
        processes.representative.is_some_and(|id| {
            let job = &processes.jobs[&id];
            job.ready
                && job.active()
                && state.jobs.get(&id) == Some(&self.key.0)
                && state
                    .grants(self.id())
                    .any(|grant| grant == job.authorization)
        })
    }

    // Called outside directory locks. A second Core may have revoked an active
    // grant since the last discovery, before the process cancellation poll.
    pub(crate) fn current(&self, generation: u64) -> bool {
        let Ok(Some(state)) = self.registry.read_passive::<Catalog>() else {
            return false;
        };
        let Some(source) = state.sources.get(self.id()) else {
            return false;
        };
        if Some(source.generation) != self.key.1
            || self.registry.require_enabled(source).is_err()
            || state.blocked(&self.registry, self.id())
        {
            return false;
        }
        let processes = self
            .processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.matches(&state, &processes) && self.handle.acquire_call(generation).is_ok()
    }

    fn status(&self, state: &Catalog, enabled: bool) -> AdapterStatus {
        let source = state.sources.get(self.id());
        let enabled = enabled && source.is_some_and(|s| self.registry.require_enabled(s).is_ok());
        let cleanup_unconfirmed = state.blocked(&self.registry, self.id());
        let processes = self
            .processes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let authorized = state.grants(self.id()).next().is_some();
        let eligible = enabled && authorized && !cleanup_unconfirmed;
        AdapterStatus {
            declared: source.is_some(),
            plugin: source.is_some_and(|s| s.plugin.is_some()),
            enabled,
            authorized,
            selected: state.bindings.iter().any(|b| b.id == self.id()),
            starting: eligible
                && processes
                    .jobs
                    .values()
                    .any(|job| !job.ready && job.active()),
            available: eligible && self.matches(state, &processes),
            failed: processes.failed,
            cleanup_unconfirmed,
            generation: self.handle.generation(),
        }
    }
}
