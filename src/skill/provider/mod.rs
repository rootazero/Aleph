//! Gateway ownership of the private Skills provider and scoped catalog views.

mod catalog;
mod context;
mod markdown;
mod process;
mod turn;

pub(crate) use turn::{
    admitted_entry, current_turn, is_enabled, scope_explicit_invocation, with_prepared_turn,
    with_turn, SkillPregrant, SkillTurn,
};
#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use aleph_skills_provider_ipc::{
    ObservationKey, ProviderReply, ProviderRequest, SkillDocument, WireError, WirePath, PROVIDER_ID,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{timeout_at, Instant};

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityKind, CapabilityRevision,
    SchemaRef,
};
use crate::capability::facade::{Reference, ResolveError, Zahir};
use crate::capability::ownership::{LifetimeScope, OwnerRef};
use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::capability::provider::{
    ProviderCallError, ProviderHandle, ProviderId, ProviderLifecycle, ProviderLifecycleError,
    ProviderState, ProviderTransport,
};
use crate::capability::provider_registry::{skill_source_id, SkillCatalogError};
use crate::capability::zahir_facade::ZahirFacade;
use crate::gateway::pty::provider_install::{
    resolve_skills_provider, InstalledTerminalProvider, ProviderInstallError,
};

use catalog::CatalogCache;
pub use catalog::{SkillCatalog, SkillCatalogChange, SkillContext, SkillEntry};
use process::{Process, OPERATION_TIMEOUT, RESTART_BACKOFF};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SkillsConfig {
    pub provider: SkillsProviderConfig,
}

impl<'de> Deserialize<'de> for SkillsConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct StoredSkillsConfig {
            provider: SkillsProviderConfig,
            // These retired, inert settings can still appear in existing config files.
            #[serde(rename = "auto_match_enabled")]
            _auto_match_enabled: serde::de::IgnoredAny,
            #[serde(rename = "enabled")]
            _enabled: serde::de::IgnoredAny,
            #[serde(rename = "skills_dir")]
            _skills_dir: serde::de::IgnoredAny,
        }

        let stored = StoredSkillsConfig::deserialize(deserializer)?;
        Ok(Self {
            provider: stored.provider,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SkillsProviderConfig {
    pub enabled: bool,
    pub provider_revision: String,
}

impl Default for SkillsProviderConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            provider_revision: "bundled".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillAccess {
    Passive,
    ObserveRunning,
    ForegroundTurn,
    Explicit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillsProviderStatus {
    pub state: ProviderState,
    pub generation: u64,
    pub desired_revision: String,
    pub selected_revision: Option<String>,
    pub catalog_revision: u64,
    pub error: Option<&'static str>,
}

#[derive(Debug, thiserror::Error)]
pub enum SkillProviderError {
    #[error("Skills provider is disabled")]
    Disabled,
    #[error("no current Skills catalog is available")]
    Dormant,
    #[error("Skills provider is waiting to retry")]
    Backoff,
    #[error("Skills provider has a child awaiting cleanup")]
    CleanupPending,
    #[error("Skills provider operation timed out")]
    Timeout,
    #[error("could not prepare the bundled Skills snapshot: {0}")]
    Bootstrap(String),
    #[error("Skills provider has stopped")]
    Closed,
    #[error("Skills request was cancelled by provider shutdown")]
    Interrupted,
    #[error("Skills catalog changed before the operation completed")]
    Stale,
    #[error("Skills catalog could not be observed completely")]
    Incomplete,
    #[error("Skills provider returned an unexpected response")]
    Protocol,
    #[error("Skills provider installation: {0}")]
    Install(String),
    #[error("Skills provider I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not confirm Skills provider exit: {0}")]
    Reap(std::io::Error),
    #[error(transparent)]
    Wire(#[from] WireError),
    #[error(transparent)]
    Lifecycle(#[from] ProviderLifecycleError),
    #[error(transparent)]
    Admission(#[from] ProviderCallError),
    #[error(transparent)]
    Registry(#[from] SkillCatalogError),
    #[error("Skills capability lease is invalid: {0:?}")]
    Lease(ResolveError),
}

impl From<ProviderInstallError> for SkillProviderError {
    fn from(error: ProviderInstallError) -> Self {
        Self::Install(error.to_string())
    }
}

struct Bookkeeping {
    status: SkillsProviderStatus,
    input_revision: u64,
    plugin_revision: u64,
    applied_interrupt: u64,
    cache: CatalogCache,
    markdown: markdown::MarkdownBindings,
}

impl Bookkeeping {
    fn admits_context(&self, context: &SkillContext) -> bool {
        context
            .plugin_revision
            .is_none_or(|revision| revision == self.plugin_revision)
    }

    fn advance(&mut self) {
        // Counter exhaustion would make old catalog authority ambiguous.
        self.input_revision = self
            .input_revision
            .checked_add(1)
            .expect("Skills input revision exhausted");
        self.status.catalog_revision = self
            .status
            .catalog_revision
            .checked_add(1)
            .expect("Skills catalog revision exhausted");
    }
}

struct Shared {
    handle: ProviderHandle,
    data: Mutex<Bookkeeping>,
    changes: watch::Sender<SkillsProviderStatus>,
    interrupt: watch::Sender<u64>,
    facade: OnceLock<Arc<ZahirFacade>>,
}

impl Shared {
    fn validate_entry(
        &self,
        context: &SkillContext,
        entry: &SkillEntry,
    ) -> Result<(), SkillProviderError> {
        let catalog = cached_catalog(self, context, false).ok_or(SkillProviderError::Stale)?;
        if !catalog.contains(entry) {
            return Err(SkillProviderError::Stale);
        }
        self.handle.acquire_call(entry.generation)?;
        self.facade
            .get()
            .ok_or(SkillProviderError::Stale)?
            .validate_lease(&entry.lease)
            .map_err(SkillProviderError::Lease)
    }

    fn with_data<R>(&self, update: impl FnOnce(&mut Bookkeeping) -> R) -> R {
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = update(&mut data);
        self.changes.send_if_modified(|status| {
            if *status == data.status {
                return false;
            }
            *status = data.status.clone();
            true
        });
        result
    }

    fn invalidate(&self, change: SkillCatalogChange) {
        self.with_data(|data| {
            data.advance();
            let scope = match &change {
                SkillCatalogChange::All => {
                    data.cache.clear();
                    None
                }
                SkillCatalogChange::Scope(scope) => {
                    data.cache.remove(scope);
                    Some(scope)
                }
            };
            data.markdown.withdraw(scope);
            self.withdraw(data.status.generation, scope);
        });
    }

    fn withdraw(
        &self,
        generation: u64,
        scope: Option<&crate::capability::ownership::VisibilityScope>,
    ) {
        if let Some(facade) = self.facade.get() {
            if let Err(error) = facade.withdraw_skill_catalogs(generation, scope) {
                tracing::error!(%error, generation, "Skills catalog withdrawal failed");
            }
        }
    }

    fn interrupt(&self) -> u64 {
        self.with_data(|data| {
            let next = self
                .interrupt
                .borrow()
                .checked_add(1)
                .expect("Skills interrupt counter exhausted");
            self.interrupt.send_replace(next);
            data.advance();
            data.cache.clear();
            data.markdown.clear();
            self.withdraw(data.status.generation, None);
            next
        })
    }

    fn admit(&self) -> Result<u64, SkillProviderError> {
        self.with_data(|data| {
            if *self.interrupt.borrow() != data.applied_interrupt {
                return Err(SkillProviderError::Interrupted);
            }
            if data.status.state == ProviderState::Disabled {
                return Err(SkillProviderError::Disabled);
            }
            Ok(data.applied_interrupt)
        })
    }

    fn transition(&self, state: ProviderState) -> Result<(), SkillProviderError> {
        self.with_data(|data| {
            let transition = self.handle.transition(state)?;
            data.status.state = transition.to;
            data.status.generation = transition.generation;
            Ok(())
        })
    }
}

type Reply<T> = oneshot::Sender<Result<T, SkillProviderError>>;

enum Demand {
    Catalog {
        context: SkillContext,
        start_if_needed: bool,
        deadline: Instant,
        reply: Reply<Arc<SkillCatalog>>,
    },
    Read {
        context: SkillContext,
        entry: SkillEntry,
        deadline: Instant,
        reply: Reply<SkillDocument>,
    },
    Resource {
        context: SkillContext,
        entry: SkillEntry,
        path: WirePath,
        deadline: Instant,
        reply: Reply<String>,
    },
}

struct Work {
    demand: Demand,
    epoch: u64,
}

enum Control {
    Reconcile {
        config: SkillsProviderConfig,
        interrupt: Option<u64>,
        reply: Reply<bool>,
    },
    Stop {
        reply: Reply<()>,
    },
}

/// One Gateway owner. Its actor owns the child and remains responsible for
/// reaping even if the caller waiting for a lifecycle receipt disconnects.
pub struct SkillsProvider {
    shared: Arc<Shared>,
    demand: mpsc::Sender<Work>,
    control: mpsc::Sender<Control>,
    stopped: watch::Receiver<bool>,
}

static INSTALLED: CapabilitySlot<Weak<SkillsProvider>> =
    CapabilitySlot::new("skills/provider", MissingSemantics::ConsumerDecides);

pub(crate) const fn global_skills_provider_slot() -> &'static dyn SlotStatus {
    &INSTALLED
}

/// Install the Gateway process owner for paths that also run in CLI or tests.
pub fn install(provider: &Arc<SkillsProvider>) -> Result<(), &'static str> {
    INSTALLED
        .install(Arc::downgrade(provider))
        .then_some(())
        .ok_or("Skills provider already installed")
}

pub(crate) fn passive_usage_roots() -> Vec<PathBuf> {
    if let Some(provider) = current() {
        if provider.status().state != ProviderState::Ready {
            return Vec::new();
        }
        return context::ordinary_usage_roots();
    }
    super::default_skill_dirs()
}

pub(crate) fn current() -> Option<Arc<SkillsProvider>> {
    INSTALLED.get().and_then(Weak::upgrade)
}

#[cfg(test)]
#[tokio::test]
async fn gateway_slot_tracks_installation_without_owning_the_provider() {
    const CHILD: &str = "ALEPH_TEST_SKILLS_PROVIDER_SLOT";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::gateway_slot_tracks_installation_without_owning_the_provider"
                )
                .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
                .unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("ALEPH_HOME", home.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("skills provider slot verified"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr),
        );
        return;
    }

    use crate::capability::{ALL_SLOTS, Outcome};

    let slot = ALL_SLOTS
        .iter()
        .find(|slot| slot.id() == "skills/provider")
        .unwrap();
    assert_eq!(slot.missing(), MissingSemantics::ConsumerDecides);
    assert_eq!(slot.outcome(), None);
    assert!(current().is_none());
    let home = PathBuf::from(std::env::var_os("ALEPH_HOME").unwrap());
    let legacy_dir = home.join(".agents").join("skills");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_roots = passive_usage_roots();
    assert!(legacy_roots.contains(&legacy_dir));
    let provider = SkillsProvider::boot(
        SkillsProviderConfig {
            enabled: false,
            ..Default::default()
        },
        home,
        true,
    )
    .await;
    install(&provider).unwrap();
    assert_eq!(slot.outcome(), Some(&Outcome::Installed));
    assert!(Arc::ptr_eq(&current().unwrap(), &provider));
    assert_eq!(install(&provider), Err("Skills provider already installed"));
    assert!(passive_usage_roots().is_empty());
    provider.stop().await.unwrap();
    drop(provider);
    assert!(current().is_none());
    assert_eq!(passive_usage_roots(), legacy_roots);
    println!("skills provider slot verified");
}

impl SkillsProvider {
    pub async fn boot(
        config: SkillsProviderConfig,
        home: PathBuf,
        bundled_only: bool,
    ) -> Arc<Self> {
        Self::boot_with_server(
            config,
            std::env::current_exe().ok(),
            Some(Bootstrap { home, bundled_only }),
        )
        .await
    }

    async fn boot_with_server(
        config: SkillsProviderConfig,
        server: Option<PathBuf>,
        bootstrap: Option<Bootstrap>,
    ) -> Arc<Self> {
        let resolved = if config.enabled {
            resolve(server.as_deref(), &config).await.map(Some)
        } else {
            Ok(None)
        };
        let (artifact, error) = match resolved {
            Ok(artifact) => (artifact, None),
            Err(error) => {
                tracing::warn!(%error, "Skills provider unavailable at boot");
                (None, Some("installation"))
            }
        };
        let handle = ProviderHandle::new(ProviderLifecycle::new(
            ProviderId::new(PROVIDER_ID).expect("fixed Skills provider identifier"),
            ProviderTransport::Bridge,
        ));
        let state = if config.enabled {
            ProviderState::Cold
        } else {
            ProviderState::Disabled
        };
        handle
            .transition(state)
            .expect("legal Skills boot transition");
        let status = SkillsProviderStatus {
            state,
            generation: handle.generation(),
            desired_revision: config.provider_revision.clone(),
            selected_revision: artifact.as_ref().map(|artifact| artifact.revision.clone()),
            catalog_revision: 0,
            error,
        };
        let (changes, _) = watch::channel(status.clone());
        let (interrupt, _) = watch::channel(0);
        let shared = Arc::new(Shared {
            handle,
            changes,
            interrupt,
            facade: OnceLock::new(),
            data: Mutex::new(Bookkeeping {
                status,
                input_revision: 0,
                plugin_revision: 0,
                applied_interrupt: 0,
                cache: CatalogCache::default(),
                markdown: markdown::MarkdownBindings::default(),
            }),
        });
        let (demand, work) = mpsc::channel(32);
        let (control, controls) = mpsc::channel(8);
        let (done, stopped) = watch::channel(false);
        tokio::spawn(
            Actor {
                shared: shared.clone(),
                server,
                artifact,
                config,
                process: None,
                retry_at: None,
                bootstrap,
                online_sync: None,
                sync_task: None,
            }
            .run(work, controls, done),
        );
        Arc::new(Self {
            shared,
            demand,
            control,
            stopped,
        })
    }

    pub fn status(&self) -> SkillsProviderStatus {
        self.shared.changes.borrow().clone()
    }

    pub(crate) fn observed_commands(&self, context: &SkillContext) -> Vec<SkillEntry> {
        self.shared.with_data(|data| {
            if !data.admits_context(context)
                || data.status.state != ProviderState::Ready
                || data.applied_interrupt != *self.shared.interrupt.borrow()
            {
                return Vec::new();
            }
            data.cache
                .latest_for_roots(context)
                .map_or_else(Vec::new, |catalog| catalog.entries.clone())
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<SkillsProviderStatus> {
        self.shared.changes.subscribe()
    }

    pub fn mount(&self, facade: Arc<ZahirFacade>) -> Result<(), SkillProviderError> {
        self.shared.with_data(|_| {
            if self.shared.facade.get().is_some() {
                return Err(SkillProviderError::Protocol);
            }
            facade.register_skills_provider(self.shared.handle.clone())?;
            self.shared
                .facade
                .set(facade)
                .map_err(|_| SkillProviderError::Protocol)
        })
    }

    pub async fn catalog(
        &self,
        context: &SkillContext,
        access: SkillAccess,
    ) -> Result<Arc<SkillCatalog>, SkillProviderError> {
        let start_if_needed = match access {
            SkillAccess::Passive | SkillAccess::ObserveRunning => {
                if let Some(catalog) = cached_catalog(&self.shared, context, false) {
                    return Ok(catalog);
                }
                match self.status().state {
                    ProviderState::Ready if access == SkillAccess::ObserveRunning => false,
                    ProviderState::Disabled => return Err(SkillProviderError::Disabled),
                    _ => return Err(SkillProviderError::Dormant),
                }
            }
            SkillAccess::ForegroundTurn | SkillAccess::Explicit => true,
        };
        self.request(|deadline, reply| Demand::Catalog {
            context: context.clone(),
            start_if_needed,
            deadline,
            reply,
        })
        .await
    }

    pub async fn read(
        &self,
        context: &SkillContext,
        entry: &SkillEntry,
    ) -> Result<SkillDocument, SkillProviderError> {
        self.request(|deadline, reply| Demand::Read {
            context: context.clone(),
            entry: entry.clone(),
            deadline,
            reply,
        })
        .await
    }

    pub async fn read_resource(
        &self,
        context: &SkillContext,
        entry: &SkillEntry,
        path: WirePath,
    ) -> Result<String, SkillProviderError> {
        self.request(|deadline, reply| Demand::Resource {
            context: context.clone(),
            entry: entry.clone(),
            path,
            deadline,
            reply,
        })
        .await
    }

    async fn request<T>(
        &self,
        demand: impl FnOnce(Instant, Reply<T>) -> Demand,
    ) -> Result<T, SkillProviderError> {
        let epoch = self.shared.admit()?;
        let deadline = Instant::now() + OPERATION_TIMEOUT;
        let (reply, receipt) = oneshot::channel();
        timeout_at(deadline, async {
            self.demand
                .send(Work {
                    demand: demand(deadline, reply),
                    epoch,
                })
                .await
                .map_err(|_| SkillProviderError::Closed)?;
            receipt.await.map_err(|_| SkillProviderError::Closed)?
        })
        .await
        .map_err(|_| SkillProviderError::Timeout)?
    }

    pub(crate) fn plugin_revision(&self) -> u64 {
        self.shared.with_data(|data| data.plugin_revision)
    }

    pub(crate) fn replace_plugin_roots(&self, publish: impl FnOnce()) {
        self.shared.with_data(|data| {
            publish();
            data.plugin_revision = data
                .plugin_revision
                .checked_add(1)
                .expect("Skills plugin revision exhausted");
            data.advance();
            data.cache.clear();
            data.markdown.withdraw(None);
            self.shared.withdraw(data.status.generation, None);
        });
    }

    pub fn invalidate(&self, change: SkillCatalogChange) {
        self.shared.invalidate(change);
    }

    pub async fn reconcile(
        &self,
        config: SkillsProviderConfig,
    ) -> Result<bool, SkillProviderError> {
        let (reply, receipt) = oneshot::channel();
        let slot = self
            .control
            .reserve()
            .await
            .map_err(|_| SkillProviderError::Closed)?;
        let interrupt = (!config.enabled).then(|| self.shared.interrupt());
        slot.send(Control::Reconcile {
            config,
            interrupt,
            reply,
        });
        receipt.await.map_err(|_| SkillProviderError::Closed)?
    }

    pub async fn stop(&self) -> Result<(), SkillProviderError> {
        let (reply, receipt) = oneshot::channel();
        let mut stopped = self.stopped.clone();
        if let Ok(slot) = self.control.reserve().await {
            self.shared.interrupt();
            slot.send(Control::Stop { reply });
            if let Ok(result) = receipt.await {
                result?;
            }
        }
        stopped
            .wait_for(|stopped| *stopped)
            .await
            .map_err(|_| SkillProviderError::Closed)?;
        Ok(())
    }
}

fn cached_catalog(
    shared: &Shared,
    context: &SkillContext,
    fresh: bool,
) -> Option<Arc<SkillCatalog>> {
    shared.with_data(|data| {
        let catalog = data.cache.get(context)?;
        if data.admits_context(context)
            && data.applied_interrupt == *shared.interrupt.borrow()
            && data.status.state == ProviderState::Ready
            && data.status.generation == catalog.generation
            && (!fresh || catalog.is_fresh())
        {
            Some(catalog)
        } else {
            None
        }
    })
}

async fn resolve(
    server: Option<&Path>,
    config: &SkillsProviderConfig,
) -> Result<InstalledTerminalProvider, SkillProviderError> {
    let server = server
        .ok_or_else(|| SkillProviderError::Install("Gateway executable is unknown".into()))?
        .to_path_buf();
    let revision =
        (config.provider_revision != "bundled").then(|| config.provider_revision.clone());
    tokio::task::spawn_blocking(move || resolve_skills_provider(&server, revision.as_deref()))
        .await
        .map_err(|error| SkillProviderError::Install(error.to_string()))?
        .map_err(Into::into)
}

struct Bootstrap {
    home: PathBuf,
    bundled_only: bool,
}

struct Actor {
    shared: Arc<Shared>,
    server: Option<PathBuf>,
    artifact: Option<InstalledTerminalProvider>,
    config: SkillsProviderConfig,
    process: Option<Process>,
    retry_at: Option<Instant>,
    bootstrap: Option<Bootstrap>,
    online_sync: Option<PathBuf>,
    sync_task: Option<tokio::task::JoinHandle<()>>,
}

impl Actor {
    async fn run(
        mut self,
        mut work: mpsc::Receiver<Work>,
        mut control: mpsc::Receiver<Control>,
        done: watch::Sender<bool>,
    ) {
        let mut shutting_down = false;
        loop {
            let command = tokio::select! {
                biased;
                command = control.recv() => command,
                result = async {
                    match &mut self.process {
                        Some(process) => process.wait().await,
                        None => std::future::pending().await,
                    }
                }, if self.shared.handle.state() == ProviderState::Ready => {
                    if let Err(error) = result {
                        tracing::warn!(%error, "Skills provider wait failed");
                    }
                    if let Err(error) = self.failed().await {
                        tracing::error!(%error, "Skills provider cleanup failed");
                    }
                    continue;
                }
                demand = work.recv(), if !shutting_down => {
                    if let Some(demand) = demand {
                        self.handle(demand).await;
                        continue;
                    }
                    None
                }
            };
            match command {
                Some(Control::Reconcile {
                    config,
                    interrupt,
                    reply,
                }) => {
                    let result = if shutting_down {
                        Err(SkillProviderError::Closed)
                    } else {
                        self.reconcile(config).await
                    };
                    if let Some(interrupt) = interrupt.filter(|_| !shutting_down) {
                        self.shared.with_data(|data| {
                            data.applied_interrupt = data.applied_interrupt.max(interrupt);
                        });
                    }
                    let _ = reply.send(result);
                }
                Some(Control::Stop { reply }) => {
                    shutting_down = true;
                    work.close();
                    let result = self.retire().await;
                    self.finish_online_sync().await;
                    let stopped = result.is_ok();
                    let _ = reply.send(result);
                    if stopped {
                        done.send_replace(true);
                        return;
                    }
                }
                None => {
                    let stopped = self.retire().await.is_ok();
                    self.finish_online_sync().await;
                    done.send_replace(stopped);
                    return;
                }
            }
        }
    }

    async fn finish_online_sync(&mut self) {
        if let Some(task) = self.sync_task.take() {
            task.abort();
            if let Err(error) = task.await {
                if !error.is_cancelled() {
                    tracing::warn!(%error, "Official Skills refresh task failed");
                }
            }
        }
    }

    async fn handle(&mut self, work: Work) {
        let admit = self.shared.admit().and_then(|epoch| {
            if work.epoch == epoch {
                Ok(epoch)
            } else {
                Err(SkillProviderError::Interrupted)
            }
        });
        match work.demand {
            Demand::Catalog {
                context,
                start_if_needed,
                deadline,
                reply,
            } if !reply.is_closed() => {
                let result = match admit {
                    Ok(epoch) => {
                        self.catalog(context, deadline, epoch, start_if_needed)
                            .await
                    }
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            Demand::Read {
                context,
                entry,
                deadline,
                reply,
            } if !reply.is_closed() => {
                let result = match admit {
                    Ok(epoch) => self.read(context, entry, deadline, epoch).await,
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            Demand::Resource {
                context,
                entry,
                path,
                deadline,
                reply,
            } if !reply.is_closed() => {
                let result = match admit {
                    Ok(epoch) => self.resource(context, entry, path, deadline, epoch).await,
                    Err(error) => Err(error),
                };
                let _ = reply.send(result);
            }
            _ => {}
        }
    }

    async fn ensure_ready(
        &mut self,
        deadline: Instant,
        epoch: u64,
    ) -> Result<(), SkillProviderError> {
        check_deadline(deadline)?;
        self.check_epoch(epoch)?;
        if !self.config.enabled {
            return Err(SkillProviderError::Disabled);
        }
        if self.process.is_some() {
            return if self.shared.handle.state() == ProviderState::Ready {
                Ok(())
            } else {
                Err(SkillProviderError::CleanupPending)
            };
        }
        if self
            .retry_at
            .is_some_and(|retry_at| retry_at > Instant::now())
        {
            return Err(SkillProviderError::Backoff);
        }
        self.shared.transition(ProviderState::Starting)?;
        let launch = async {
            if self.artifact.is_none() {
                self.artifact = Some(
                    timeout_at(deadline, resolve(self.server.as_deref(), &self.config))
                        .await
                        .map_err(|_| SkillProviderError::Timeout)??,
                );
            }
            self.check_epoch(epoch)?;
            Process::launch(
                self.artifact.as_ref().expect("resolved Skills artifact"),
                deadline,
            )
            .await
        }
        .await;
        match launch {
            Ok(process) => {
                if let Err(error) = self.check_epoch(epoch) {
                    self.process = Some(process);
                    self.failed().await?;
                    return Err(error);
                }
                self.publish_ready(process)
            }
            Err(error) => {
                self.failed().await?;
                Err(error)
            }
        }
    }

    fn publish_ready(&mut self, process: Process) -> Result<(), SkillProviderError> {
        self.process = Some(process);
        self.retry_at = None;
        self.shared.transition(ProviderState::Ready)?;
        self.publish_selection(None);
        Ok(())
    }

    fn publish_selection(&self, error: Option<&'static str>) {
        self.shared.with_data(|data| {
            data.status
                .desired_revision
                .clone_from(&self.config.provider_revision);
            data.status.selected_revision = self
                .artifact
                .as_ref()
                .map(|artifact| artifact.revision.clone());
            data.status.error = error;
        });
    }

    async fn failed(&mut self) -> Result<(), SkillProviderError> {
        self.shared.transition(ProviderState::Failed)?;
        self.shared.invalidate(SkillCatalogChange::All);
        self.retry_at = Some(Instant::now() + RESTART_BACKOFF);
        self.publish_selection(Some("provider_unavailable"));
        if let Some(process) = self.process.as_mut() {
            if let Err(error) = process.kill().await {
                self.publish_selection(Some("reap_failed"));
                return Err(error);
            }
            self.process = None;
        }
        Ok(())
    }

    async fn retire(&mut self) -> Result<(), SkillProviderError> {
        let state = self.shared.handle.state();
        if matches!(state, ProviderState::Ready | ProviderState::Starting) {
            self.shared.transition(ProviderState::Stopping)?;
        }
        self.shared.invalidate(SkillCatalogChange::All);
        if let Some(process) = self.process.as_mut() {
            if let Err(error) = process.retire().await {
                if self.shared.handle.state() == ProviderState::Stopping {
                    self.shared.transition(ProviderState::Failed)?;
                }
                self.publish_selection(Some("reap_failed"));
                return Err(error);
            }
            self.process = None;
        }
        if matches!(
            self.shared.handle.state(),
            ProviderState::Stopping | ProviderState::Failed
        ) {
            self.shared.transition(ProviderState::Stopped)?;
        }
        Ok(())
    }

    async fn reconcile(
        &mut self,
        config: SkillsProviderConfig,
    ) -> Result<bool, SkillProviderError> {
        if !config.enabled {
            let changed = config != self.config;
            if changed {
                self.retire().await?;
                self.artifact = None;
                self.config = config;
                self.shared.transition(ProviderState::Disabled)?;
                self.publish_selection(None);
            }
            return Ok(changed);
        }
        let deadline = Instant::now() + OPERATION_TIMEOUT;
        let candidate = match timeout_at(deadline, resolve(self.server.as_deref(), &config)).await {
            Ok(Ok(candidate)) => candidate,
            Ok(Err(error)) => return self.preflight_failed(&config, error),
            Err(_) => return self.preflight_failed(&config, SkillProviderError::Timeout),
        };
        let same = self.artifact.as_ref().is_some_and(|artifact| {
            artifact.revision == candidate.revision && artifact.digest == candidate.digest
        });
        if same && config == self.config {
            self.publish_selection(None);
            return Ok(false);
        }
        let mut process = match Process::launch(&candidate, deadline).await {
            Ok(process) => process,
            Err(error) => return self.preflight_failed(&config, error),
        };
        let was_running = self.shared.handle.state() == ProviderState::Ready;
        if !was_running {
            process.retire().await?;
            self.retire().await?;
            self.artifact = Some(candidate);
            self.config = config;
            self.retry_at = None;
            if self.shared.handle.state() != ProviderState::Cold {
                self.shared.transition(ProviderState::Cold)?;
            }
            self.publish_selection(None);
            return Ok(true);
        }
        if let Err(error) = self.retire().await {
            process.kill().await?;
            return Err(error);
        }
        self.artifact = Some(candidate);
        self.config = config;
        self.shared.transition(ProviderState::Starting)?;
        self.publish_ready(process)?;
        Ok(true)
    }

    fn preflight_failed(
        &self,
        attempted: &SkillsProviderConfig,
        error: SkillProviderError,
    ) -> Result<bool, SkillProviderError> {
        self.shared.with_data(|data| {
            data.status
                .desired_revision
                .clone_from(&attempted.provider_revision);
            data.status.error = Some("preflight_failed");
        });
        Err(error)
    }

    fn check_epoch(&self, epoch: u64) -> Result<(), SkillProviderError> {
        if *self.shared.interrupt.borrow() == epoch {
            Ok(())
        } else {
            Err(SkillProviderError::Interrupted)
        }
    }

    async fn exchange(
        &mut self,
        request: &ProviderRequest,
        deadline: Instant,
        epoch: u64,
    ) -> Result<ProviderReply, SkillProviderError> {
        check_deadline(deadline)?;
        self.check_epoch(epoch)?;
        let mut interrupt = self.shared.interrupt.subscribe();
        let process = self.process.as_mut().ok_or(SkillProviderError::Dormant)?;
        let result = tokio::select! {
            biased;
            _ = interrupt.wait_for(|current| *current != epoch) => Err(SkillProviderError::Interrupted),
            response = process.exchange(request, deadline) => response,
        };
        match result {
            Ok(ProviderReply::Error(error)) => Err(error.into()),
            Ok(reply) => Ok(reply),
            Err(error) => {
                self.failed().await?;
                Err(error)
            }
        }
    }

    async fn bad_reply<T>(&mut self) -> Result<T, SkillProviderError> {
        self.failed().await?;
        Err(SkillProviderError::Protocol)
    }

    async fn catalog(
        &mut self,
        context: SkillContext,
        deadline: Instant,
        epoch: u64,
        start_if_needed: bool,
    ) -> Result<Arc<SkillCatalog>, SkillProviderError> {
        check_deadline(deadline)?;
        self.check_epoch(epoch)?;
        if let Some(catalog) = cached_catalog(&self.shared, &context, start_if_needed) {
            return Ok(catalog);
        }
        if !self.shared.with_data(|data| data.admits_context(&context)) {
            return Err(SkillProviderError::Stale);
        }
        if start_if_needed {
            self.ensure_ready(deadline, epoch).await?;
        } else if self.process.is_none() || self.shared.handle.state() != ProviderState::Ready {
            return Err(SkillProviderError::Dormant);
        }
        if let Some(bootstrap) = &self.bootstrap {
            let home = bootstrap.home.clone();
            let needs_sync =
                tokio::task::spawn_blocking(move || crate::bundled::extract_bundled_skills(&home))
                    .await
                    .map_err(|error| SkillProviderError::Bootstrap(error.to_string()))?
                    .map_err(SkillProviderError::Bootstrap)?;
            if needs_sync && !bootstrap.bundled_only {
                self.online_sync = Some(bootstrap.home.clone());
            }
            self.bootstrap = None;
            check_deadline(deadline)?;
            self.check_epoch(epoch)?;
        }
        let scope = serde_json::to_vec(&(&context.visibility, &context.roots))
            .expect("Skills scope and roots serialize");
        let input_revision = self
            .shared
            .with_data(|data| data.admits_context(&context).then_some(data.input_revision))
            .ok_or(SkillProviderError::Stale)?;
        let key = ObservationKey {
            scope: hex::encode(aleph_skills_provider_ipc::manifest_digest(&scope)),
            input_revision,
        };
        let request = ProviderRequest::Catalog {
            key: key.clone(),
            roots: context.roots.clone(),
        };
        let ProviderReply::Catalog(observation) = self.exchange(&request, deadline, epoch).await?
        else {
            return self.bad_reply().await;
        };
        if observation.validate(&key, &context.roots).is_err() {
            return self.bad_reply().await;
        }
        let result = self.shared.with_data(|data| {
            check_deadline(deadline)?;
            if *self.shared.interrupt.borrow() != epoch {
                return Err(SkillProviderError::Interrupted);
            }
            if data.input_revision != key.input_revision || !data.admits_context(&context) {
                return Err(SkillProviderError::Stale);
            }
            if !observation.complete {
                let removed = data.cache.remove(&context.visibility);
                data.markdown.withdraw(Some(&context.visibility));
                self.shared
                    .withdraw(data.status.generation, Some(&context.visibility));
                // Retrying an empty observation must not publish another invalidation.
                if removed {
                    data.status.catalog_revision = data
                        .status
                        .catalog_revision
                        .checked_add(1)
                        .expect("Skills catalog revision exhausted");
                }
                return Err(SkillProviderError::Incomplete);
            }
            let next = data
                .status
                .catalog_revision
                .checked_add(1)
                .expect("Skills catalog revision exhausted");
            let visibility = context.visibility.clone();
            let generation = data.status.generation;
            let entries = self
                .publish_entries(observation, &context, generation)
                .inspect_err(|_| {
                    let removed = data.cache.remove(&visibility);
                    data.markdown.withdraw(Some(&visibility));
                    self.shared.withdraw(generation, Some(&visibility));
                    if removed {
                        data.status.catalog_revision = next;
                    }
                })?;
            let catalog = SkillCatalog::new(entries, context, generation, next);
            if let Some(evicted) = data.cache.insert(catalog.clone()) {
                data.markdown.withdraw(Some(&evicted));
                self.shared.withdraw(generation, Some(&evicted));
            }
            data.status.catalog_revision = next;
            Ok(catalog)
        });
        if let Some(home) = result.is_ok().then(|| self.online_sync.take()).flatten() {
            self.sync_task = Some(tokio::task::spawn_blocking(move || {
                if let Err(error) =
                    crate::bundled::sync_official_now(&home, crate::bundled::SyncKind::Skills)
                {
                    tracing::warn!(%error, "Official Skills refresh failed");
                }
            }));
        }
        result
    }

    fn publish_entries(
        &self,
        observation: aleph_skills_provider_ipc::CatalogObservation,
        context: &SkillContext,
        generation: u64,
    ) -> Result<Vec<SkillEntry>, SkillProviderError> {
        let facade = self
            .shared
            .facade
            .get()
            .ok_or(SkillProviderError::Dormant)?;
        let visibility = &context.visibility;
        let (lifetime, owner) = match &visibility.session {
            Some(session) => (LifetimeScope::Session, OwnerRef::Session(session.clone())),
            None => (LifetimeScope::Runtime, OwnerRef::Runtime),
        };
        let descriptors: Vec<_> = observation
            .entries
            .iter()
            .map(|summary| CapabilityDescriptor {
                id: skill_source_id(&summary.ticket.root_id, summary.metadata.id.as_str()),
                kind: CapabilityKind::Skill,
                schema: SchemaRef {
                    version: aleph_skills_provider_ipc::PROTOCOL_VERSION.into(),
                    fingerprint: summary.ticket.digest,
                },
                revision: CapabilityRevision(0),
                lifetime,
                visibility: visibility.clone(),
                owner: owner.clone(),
                services: Vec::new(),
                metadata: Default::default(),
                facets: CapabilityFacets::new().with(CapabilityFacet::Callable),
            })
            .collect();
        let ids: Vec<_> = descriptors
            .iter()
            .map(|descriptor| descriptor.id.clone())
            .collect();
        facade.publish_skill_catalog(visibility, generation, descriptors)?;
        observation
            .entries
            .into_iter()
            .zip(ids)
            .map(|(summary, id)| {
                let lease = facade
                    .resolve(Reference {
                        id,
                        visibility: visibility.clone(),
                    })
                    .map_err(SkillProviderError::Lease)?;
                Ok(SkillEntry {
                    summary,
                    lease,
                    generation,
                })
            })
            .collect()
    }

    async fn read_entry(
        &mut self,
        context: &SkillContext,
        entry: &SkillEntry,
        request: ProviderRequest,
        deadline: Instant,
        epoch: u64,
    ) -> Result<ProviderReply, SkillProviderError> {
        self.shared.validate_entry(context, entry)?;
        let result = self.exchange(&request, deadline, epoch).await;
        if matches!(
            &result,
            Err(SkillProviderError::Wire(WireError::StaleTicket))
        ) {
            self.shared
                .invalidate(SkillCatalogChange::Scope(context.visibility.clone()));
        }
        let reply = result?;
        self.shared.validate_entry(context, entry)?;
        Ok(reply)
    }

    async fn read(
        &mut self,
        context: SkillContext,
        entry: SkillEntry,
        deadline: Instant,
        epoch: u64,
    ) -> Result<SkillDocument, SkillProviderError> {
        let request = ProviderRequest::Read {
            ticket: entry.summary.ticket.clone(),
        };
        let ProviderReply::Read(document) = self
            .read_entry(&context, &entry, request, deadline, epoch)
            .await?
        else {
            return self.bad_reply().await;
        };
        if document.validate(&entry.summary).is_err() {
            return self.bad_reply().await;
        }
        Ok(*document)
    }

    async fn resource(
        &mut self,
        context: SkillContext,
        entry: SkillEntry,
        path: WirePath,
        deadline: Instant,
        epoch: u64,
    ) -> Result<String, SkillProviderError> {
        if !path.is_relative_file() {
            return Err(WireError::InvalidPath.into());
        }
        let request = ProviderRequest::ReadResource {
            ticket: entry.summary.ticket.clone(),
            relative_path: path.clone(),
        };
        match self
            .read_entry(&context, &entry, request, deadline, epoch)
            .await?
        {
            ProviderReply::Resource {
                ticket,
                relative_path,
                content,
            } if ticket == entry.summary.ticket
                && relative_path == path
                && content.len() <= aleph_skills_provider_ipc::MAX_RESOURCE_BYTES =>
            {
                Ok(content)
            }
            _ => self.bad_reply().await,
        }
    }
}

fn check_deadline(deadline: Instant) -> Result<(), SkillProviderError> {
    if Instant::now() < deadline {
        Ok(())
    } else {
        Err(SkillProviderError::Timeout)
    }
}
