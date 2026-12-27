//! Gateway ownership of the isolated PR delegation scheduler.
use super::{
    control,
    domain::{DelegationError as Error, Result},
    identity::Authority,
    observe::Observer,
    registration::Registration,
    runtime::{Exclusive, Runtime, Settings},
    store::Store,
    transition::Change,
};
use crate::{
    capability::{descriptor::CapabilityId, projection_host::ProjectionHost},
    gateway::handlers::agent::AgentRunManager,
    mcp::manager::McpManagerHandle,
    session::SessionService,
    tasks::cron::config::CronConfig,
    tools::{scoped::McpReadScope, ToolHandlerRegistry},
};
use aleph_protocol::pr_delegation::Reason;
use std::{collections::BTreeMap, future::Future, sync::Arc, time::Duration};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

mod agent_stamps;
#[cfg(all(target_os = "linux", feature = "pr-delegation-qa"))]
mod fixture;
pub(crate) use agent_stamps::AgentStamps;

tokio::task_local! {
    // Only the Gateway constructing its own tool registry may advertise the adapter.
    static REGISTER_TOOLS: ();
}

pub(crate) fn registering_tools() -> bool {
    REGISTER_TOOLS.try_with(|_| ()).is_ok()
}

#[cfg(test)]
pub(crate) fn registered_tool_for_test() -> crate::tool_metadata::UnifiedTool {
    REGISTER_TOOLS.sync_scope((), || {
        let mut tools = std::collections::HashMap::new();
        crate::executor::BuiltinToolRegistry::register_core_tools(&mut tools);
        tools
            .remove("pr_delegation")
            .expect("QA registry must advertise PR delegation")
    })
}

pub struct Prepared {
    owner: Exclusive,
    manager: McpManagerHandle,
    sources: Vec<Registration>,
    agents: BTreeMap<String, Uuid>,
    settings: Settings,
    file_clock: bool,
    rollback: bool,
}

impl Prepared {
    pub async fn load(
        config: &CronConfig,
        manager: Option<&McpManagerHandle>,
    ) -> Result<Option<Self>> {
        #[cfg(all(target_os = "linux", feature = "pr-delegation-qa"))]
        return fixture::load(config, manager).await;
        #[cfg(not(all(target_os = "linux", feature = "pr-delegation-qa")))]
        {
            let _ = (config, manager);
            Ok(None)
        }
    }

    pub async fn with_tools<F: Future>(prepared: Option<&Self>, build: F) -> F::Output {
        if prepared.is_some() {
            REGISTER_TOOLS.scope((), build).await
        } else {
            build.await
        }
    }
}

pub struct Bootstrap {
    prepared: Mutex<Option<Prepared>>,
    runs: Arc<AgentRunManager>,
    sessions: Arc<dyn SessionService>,
    registry: Arc<ToolHandlerRegistry>,
    config: Arc<RwLock<crate::Config>>,
    host: Arc<ProjectionHost>,
}

impl Bootstrap {
    pub fn new(
        prepared: Prepared,
        runs: Arc<AgentRunManager>,
        sessions: Arc<dyn SessionService>,
        registry: Arc<ToolHandlerRegistry>,
        host: Arc<ProjectionHost>,
        config: Arc<RwLock<crate::Config>>,
    ) -> Self {
        Self {
            prepared: Mutex::new(Some(prepared)),
            runs,
            sessions,
            registry,
            config,
            host,
        }
    }

    pub async fn start(&self) -> Result<Running> {
        let Prepared {
            owner,
            manager,
            sources,
            agents,
            settings,
            file_clock,
            rollback,
        } = self.prepared.lock().await.take().ok_or(Error::Conflict)?;
        let handoff = self.runs.handoff().ok_or(Error::Unavailable)?;
        owner.store.bind_change_events(self.runs.event_bus())?;
        let owner = Arc::new(owner);
        // When replay is blocked, mount only owner controls, with no trusted agent stamps.
        let replay = owner.replay_retirements();
        handoff
            .bind_delegation_agents(&owner, replay.as_ref().ok().map(|_| &agents))
            .await?;
        let mut authorities = Vec::new();
        for registration in sources {
            let authority = Authority::new(registration, &manager, handoff).await?;
            let source = &authority.registration().manifest;
            manager
                .with_active_definition(&source.definition.id, &source.provider_revision, |_, _| ())
                .ok_or(Error::ScopeMismatch)?;
            manager
                .start_server(&source.definition.id)
                .await
                .map_err(|_| Error::Unavailable)?;
            authority.check_catalog().await?;
            authorities.push(authority);
        }
        manager
            .wait_for_tool_projection(tokio::time::Instant::now() + Duration::from_secs(10))
            .await
            .map_err(|_| Error::Unavailable)?;
        let hooks = match crate::extension::try_extension_manager() {
            Some(manager) => manager.loaded_hook_registry().await.ok(),
            None => None,
        };
        let scope = McpReadScope {
            registry: self.registry.clone(),
            facade: self.host.facade(),
            config: self.config.clone(),
            hooks,
        };
        let clock = settings.clone();
        let observer = Arc::new(Observer::new(self.sessions.clone(), scope, move || {
            clock.now()
        }));
        let runtime = Arc::new(Runtime::new(
            owner.clone(),
            authorities,
            observer,
            settings.clone(),
        )?);
        let control = runtime.control();
        let start = async {
            let now = settings.now();
            runtime.recover(now).await?;
            if let Err(error) = replay {
                owner.fail(&error);
            }
            if rollback {
                suspend_all(&owner.store, now)?;
                control.restrict();
            }
            control::mount(&self.host, control.clone())
        }
        .await;
        let capability = match start {
            Ok(capability) => capability,
            Err(error) => {
                if let Err(cleanup) = runtime.shutdown().await {
                    tracing::error!(%cleanup,"PR delegation startup cleanup failed");
                }
                return Err(error);
            }
        };
        let stop = CancellationToken::new();
        let worker = tokio::spawn({
            let runtime = runtime.clone();
            let stop = stop.clone();
            async move {
                let run = runtime.run(stop);
                if !file_clock {
                    return run.await;
                }
                tokio::pin!(run);
                let mut last = settings.now();
                loop {
                    tokio::select! {
                        result = &mut run => return result,
                        _ = tokio::time::sleep(Duration::from_millis(25)) => {
                            let now = settings.now();
                            if now != last {
                                last = now;
                                runtime.wake();
                            }
                        }
                    }
                }
            }
        });
        Ok(Running {
            host: self.host.clone(),
            capability,
            runtime,
            stop,
            worker,
        })
    }
}

fn suspend_all(store: &Store, now: i64) -> Result<()> {
    let mut cursor = Vec::new();
    loop {
        let page = store.page(&cursor, None, 64)?;
        if page.is_empty() {
            return Ok(());
        }
        for key in page {
            cursor = key;
            let Some(row) = store.scheduled(&cursor)? else {
                continue;
            };
            store.apply(Change::Suspend(row.due(), Reason::Paused), now)?;
        }
    }
}

pub struct Running {
    host: Arc<ProjectionHost>,
    capability: CapabilityId,
    // Keep the owner alive for inspection and revocation after a scheduler error.
    runtime: Arc<Runtime>,
    stop: CancellationToken,
    worker: tokio::task::JoinHandle<Result<()>>,
}

impl Running {
    pub async fn shutdown(mut self) -> Result<()> {
        let unmount = self
            .host
            .specials()
            .unregister(&self.capability)
            .map_err(|_| Error::Unavailable);
        self.runtime.control().drain().await;
        self.stop.cancel();
        let result = (&mut self.worker).await.unwrap_or(Err(Error::Unavailable));
        let cleanup = self.runtime.shutdown().await;
        unmount.and(result).and(cleanup)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // The task still owns the runtime and performs its normal teardown on cancellation.
        if !self.stop.is_cancelled() {
            let _ = self.host.specials().unregister(&self.capability);
            self.stop.cancel();
        }
    }
}
