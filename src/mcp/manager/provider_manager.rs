//! Core owns outbound MCP admission, credentials, and published snapshots.

use std::{path::PathBuf, time::Duration};

use aleph_mcp_provider_ipc::{
    CallbackRequest, CallbackResponse, ConnectionKey, ConnectionStatus, Diagnosis, Request,
    Response, WireFailure,
};
use tokio::{
    sync::{broadcast, mpsc, Mutex, RwLock as AsyncRwLock, Semaphore},
    time::{timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;

use super::{
    provider_binding::McpBinding,
    provider_catalog::BindingCatalog,
    provider_credentials::connection_spec,
    provider_definitions::{Attempt, DefinitionOwner, Definitions, LiveBinding},
    provider_resources::ResourceOwnership,
    McpManagerConfig, McpManagerEvent, McpPersistentConfig, McpTransportType,
};
use crate::{
    capability::ownership::OwnershipTree,
    extension::{plugin_target::PluginAccess, visibility::ScopeKey},
    gateway::mcp_provider::{McpProviderRuntime, ProviderCallback, ProviderControl},
    mcp::sampling::SamplingCallback,
    secrets::AsyncSecretResolver,
    sync_primitives::{Arc, Mutex as SyncMutex, MutexGuard, RwLock},
};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const CATALOG_RESCAN: Duration = Duration::from_secs(60);
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(60);
const CALLBACK_LIMIT: usize = 16;

pub(crate) type RetireDefinition = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

pub(super) struct ProviderManager {
    pub(super) definition_guards: SyncMutex<std::collections::HashMap<String, RetireDefinition>>,
    pub(super) provider_status:
        tokio::sync::watch::Receiver<crate::gateway::mcp_provider::ProviderSnapshot>,
    pub(super) runtime: McpProviderRuntime,
    pub(super) definitions: SyncMutex<Definitions>,
    pub(super) events: broadcast::Sender<McpManagerEvent>,
    pub(super) tool_barriers: std::sync::OnceLock<mpsc::Sender<tokio::sync::oneshot::Sender<()>>>,
    pub(super) config: Mutex<McpPersistentConfig>,
    pub(super) config_path: PathBuf,
    pub(super) mutation: AsyncRwLock<()>,
    pub(super) secrets: RwLock<Option<Arc<dyn AsyncSecretResolver>>>,
    pub(super) sampling: RwLock<Option<Arc<SamplingCallback>>>,
    ownership: Arc<OwnershipTree>,
    shutdown: CancellationToken,
}

impl ProviderManager {
    pub(super) fn new(
        runtime: McpProviderRuntime,
        config: McpPersistentConfig,
        config_path: PathBuf,
        ownership: Arc<OwnershipTree>,
    ) -> Result<(Arc<Self>, mpsc::Receiver<ProviderControl>), String> {
        let mut definitions = Definitions::default();
        for server in config.servers.values() {
            definitions.insert(server.clone(), DefinitionOwner::Persisted)?;
        }
        let inbox = runtime
            .take_control()
            .ok_or("MCP provider control already owned")?;
        let (events, _) = broadcast::channel(256);
        let manager = Arc::new(Self {
            definition_guards: SyncMutex::default(),
            provider_status: runtime.subscribe(),
            runtime,
            definitions: SyncMutex::new(definitions),
            events,
            tool_barriers: std::sync::OnceLock::new(),
            config: Mutex::new(config),
            config_path,
            mutation: AsyncRwLock::new(()),
            secrets: RwLock::new(None),
            sampling: RwLock::new(None),
            ownership,
            shutdown: CancellationToken::new(),
        });
        Ok((manager, inbox))
    }

    pub(super) fn definitions(&self) -> MutexGuard<'_, Definitions> {
        self.definitions
            .lock()
            .expect("MCP definition lock poisoned")
    }

    pub(super) async fn run(self: Arc<Self>, mut inbox: mpsc::Receiver<ProviderControl>) {
        let _ = self.events.send(McpManagerEvent::ManagerReady);
        let callbacks = Arc::new(Semaphore::new(CALLBACK_LIMIT));
        loop {
            let control = tokio::select! {
                biased;
                () = self.shutdown.cancelled() => break,
                control = inbox.recv() => match control {
                    Some(control) => control,
                    None => break,
                },
            };
            match control {
                ProviderControl::CatalogChanged { key, revision } => {
                    if let Some(attempt) = self.exact_attempt(&key) {
                        if attempt
                            .live
                            .get()
                            .is_some_and(|live| live.binding.catalog.announce(&key, revision))
                        {
                            attempt.catalog_changed.notify_one();
                        }
                    }
                }
                ProviderControl::Callback(callback) => {
                    let Ok(permit) = callbacks.clone().try_acquire_owned() else {
                        continue;
                    };
                    let manager = self.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        manager.handle_callback(callback).await;
                    });
                }
            }
        }
        let _ = self.events.send(McpManagerEvent::ManagerShutdown);
    }

    pub(super) async fn prepare_scope(
        self: &Arc<Self>,
        access: &PluginAccess,
        only: Option<&[String]>,
        deadline: Instant,
    ) {
        let ids: Vec<_> = self
            .definitions()
            .iter()
            .filter(|row| {
                row.eligible(access) && only.is_none_or(|ids| ids.contains(&row.config.id))
            })
            .map(|row| row.config.id.clone())
            .collect();
        // Submit all eligible definitions before waiting on any one handshake.
        let attempts: Vec<_> = ids
            .iter()
            .filter_map(|id| self.start(id, access, false))
            .collect();
        let _ = timeout_at(
            deadline,
            futures::future::join_all(attempts.iter().map(|attempt| attempt.wait())),
        )
        .await;
    }

    pub(super) fn start(
        self: &Arc<Self>,
        id: &str,
        access: &PluginAccess,
        explicit: bool,
    ) -> Option<Arc<Attempt>> {
        self.start_owned(id, access, explicit, None)
    }

    pub(super) fn start_owned(
        self: &Arc<Self>,
        id: &str,
        access: &PluginAccess,
        explicit: bool,
        owner: Option<&DefinitionOwner>,
    ) -> Option<Arc<Attempt>> {
        if self.shutdown.is_cancelled() {
            return None;
        }
        let (attempt, created, config, scope) = {
            let mut definitions = self.definitions();
            if owner.is_some_and(|owner| definitions.get(id).is_none_or(|row| &row.owner != owner))
            {
                return None;
            }
            let (attempt, created) = definitions.begin(id, access, explicit)?;
            let row = definitions.get(id)?;
            (attempt, created, row.config.clone(), row.scope().clone())
        };
        if created {
            let manager = self.clone();
            let flight = attempt.clone();
            tokio::spawn(async move {
                let result = manager.connect(&flight, &config, scope).await;
                let ready = result.is_ok();
                flight.complete(result);
                if ready {
                    manager.watch_catalog(&flight, &config).await;
                }
                // Keep withdrawal ahead of disconnect even on transport loss.
                if let Err(error) = manager.disconnect(&config.id, &flight).await {
                    tracing::warn!("MCP connection cleanup could not be confirmed: {error}");
                }
            });
        }
        Some(attempt)
    }

    pub(super) fn sampling_enabled(&self, attempt: &Attempt) -> bool {
        !attempt.dedicated
            && self
                .sampling
                .read()
                .expect("MCP sampling lock poisoned")
                .is_some()
    }

    async fn connect(
        &self,
        attempt: &Arc<Attempt>,
        config: &McpManagerConfig,
        scope: ScopeKey,
    ) -> Result<(), String> {
        let _transport = attempt.transport.lock().await;
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        let session = tokio::select! {
            biased;
            () = attempt.cancelled.cancelled() => return Err("MCP connection admission ended".into()),
            () = self.shutdown.cancelled() => return Err("MCP manager is shutting down".into()),
            result = timeout_at(deadline, self.runtime.ensure_ready()) => {
                result.map_err(|_| "MCP provider startup timed out")?.map_err(|err| err.to_string())?
            }
        };
        let key = attempt.key(session.generation(), &config.id);
        let sampling = self.sampling_enabled(attempt);
        let secrets = self
            .secrets
            .read()
            .expect("MCP secret resolver lock poisoned")
            .clone();
        let (spec, oauth) = tokio::select! {
            biased;
            () = attempt.cancelled.cancelled() => return Err("MCP connection admission ended".into()),
            result = timeout_at(deadline, async {
                // A failed definition write may roll back its credentials. Keep
                // them out of new bindings until the transaction has settled.
                // Cancellation must interrupt this read while a writer retires us.
                let _credentials = self.mutation.read().await;
                connection_spec(key.clone(), config.clone(), secrets.as_deref(), sampling).await
            }) => {
                result.map_err(|_| "MCP credential resolution timed out")??
            }
        };
        let live = {
            let definitions = self.definitions();
            if !definitions.matches(&config.id, attempt) || session.is_closed() {
                return Err("MCP connection admission ended".into());
            }
            let timeout = config.timeout_seconds.unwrap_or(match config.transport {
                McpTransportType::Stdio => 30,
                McpTransportType::Http | McpTransportType::Sse => 300,
            });
            let live = LiveBinding {
                binding: McpBinding {
                    catalog: Arc::new(BindingCatalog::new(
                        key.clone(),
                        Some(ResourceOwnership {
                            tree: self.ownership.clone(),
                            scope: scope.clone(),
                        }),
                    )),
                    session,
                    scope,
                    timeout: Duration::from_secs(timeout),
                },
                oauth,
                sampling,
            };
            attempt
                .live
                .set(live)
                .map_err(|_| "Duplicate MCP connection admission")?;
            attempt
                .live
                .get()
                .expect("MCP connection admission installed")
        };
        let Response::Connect { binding } = live
            .binding
            .session
            .request(Request::Connect { spec }, deadline)
            .await
            .map_err(|err| err.to_string())?
        else {
            return Err("Unexpected MCP connect response".into());
        };
        if binding.key != key || attempt.cancelled.is_cancelled() {
            return Err("MCP connection admission ended".into());
        }
        live.binding.catalog.announce(&key, binding.revision);
        loop {
            tokio::select! {
                biased;
                () = attempt.cancelled.cancelled() => return Err("MCP connection admission ended".into()),
                () = self.shutdown.cancelled() => return Err("MCP manager is shutting down".into()),
                result = self.update_catalog(attempt, config, deadline) => result?,
            }
            if live.binding.catalog.has_current_snapshot() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("MCP initial catalog discovery timed out".into());
            }
        }
    }

    pub(super) async fn update_catalog(
        &self,
        attempt: &Arc<Attempt>,
        config: &McpManagerConfig,
        deadline: Instant,
    ) -> Result<(), String> {
        let live = attempt.live.get().ok_or("MCP connection is unavailable")?;
        let key = live.binding.key();
        let mut allowed = live.binding.catalog.dispatch_allowed.write().await;
        let reply = live
            .binding
            .session
            .enqueue(Request::Snapshot { key: key.clone() }, deadline)
            .map_err(|err| err.to_string())?;
        *allowed = false;
        let Response::Snapshot { mut snapshot } = reply.await.map_err(|err| err.to_string())?
        else {
            return Err("Unexpected MCP catalog response".into());
        };
        if snapshot.key != *key {
            return Err("MCP catalog identity mismatch".into());
        }
        if let Some(filter) = &config.tool_filter {
            let prefix = format!("{}:", key.server_id);
            snapshot.tools.retain(|tool| {
                filter.allows(tool.name.strip_prefix(&prefix).unwrap_or(&tool.name))
            });
        }
        let tool_count = snapshot.tools.len();
        let resource_count = snapshot.resources.len();
        let prompt_count = snapshot.prompts.len();
        let is_ready = snapshot.status == ConnectionStatus::Ready;
        let definitions = self.definitions();
        if !definitions.matches(&config.id, attempt) {
            return Err("MCP connection admission ended".into());
        }
        let issued = snapshot.revision;
        let previous = live.binding.catalog.snapshot();
        if live.binding.catalog.commit(snapshot) {
            if is_ready
                && previous
                    .as_ref()
                    .is_none_or(|old| old.status != ConnectionStatus::Ready)
            {
                let _ = self.events.send(McpManagerEvent::ServerStarted {
                    server_id: config.id.clone(),
                    server_name: config.name.clone(),
                    tool_count,
                });
            } else {
                let _ = self.events.send(McpManagerEvent::ToolsChanged {
                    server_id: config.id.clone(),
                    tool_count,
                });
            }
            let _ = self.events.send(McpManagerEvent::ResourcesChanged {
                server_id: config.id.clone(),
                resource_count,
            });
            let _ = self.events.send(McpManagerEvent::PromptsChanged {
                server_id: config.id.clone(),
                prompt_count,
            });
        }
        *allowed = live
            .binding
            .catalog
            .snapshot()
            .is_some_and(|current| current.revision == issued);
        Ok(())
    }

    async fn watch_catalog(&self, attempt: &Arc<Attempt>, config: &McpManagerConfig) {
        let Some(live) = attempt.live.get() else {
            return;
        };
        loop {
            tokio::select! {
                biased;
                () = attempt.cancelled.cancelled() => break,
                () = self.shutdown.cancelled() => break,
                () = live.binding.session.wait_closed() => break,
                () = attempt.catalog_changed.notified() => {},
                () = tokio::time::sleep(CATALOG_RESCAN) => {},
            }
            let deadline = Instant::now() + DISCOVERY_TIMEOUT;
            if let Err(error) = self.update_catalog(attempt, config, deadline).await {
                tracing::debug!("MCP catalog refresh failed: {error}");
            }
        }
    }

    fn exact_attempt(&self, key: &ConnectionKey) -> Option<Arc<Attempt>> {
        let definitions = self.definitions();
        let attempt = definitions.get(&key.server_id)?.attempt()?;
        let binding = &attempt.live.get()?.binding;
        (definitions.matches(&key.server_id, &attempt)
            && binding.key() == key
            && !binding.is_retired())
        .then_some(attempt)
    }

    pub(super) async fn handle_callback(&self, callback: ProviderCallback) {
        let deadline = Instant::now() + CALLBACK_TIMEOUT;
        let result = if let Some(attempt) = self.exact_attempt(callback.key()) {
            let live = attempt
                .live
                .get()
                .expect("exact MCP attempt has its binding");
            let work = async {
                match callback.request() {
                    CallbackRequest::OAuthRefresh => {
                        let grant = live.oauth.as_ref().ok_or_else(callback_denied)?;
                        let headers = grant.refresh().await?;
                        Ok(CallbackResponse::OAuthRefresh { headers })
                    }
                    CallbackRequest::Sampling { request } if live.sampling => {
                        let response = self.sample(request.clone()).await?;
                        Ok(CallbackResponse::Sampling { response })
                    }
                    CallbackRequest::MrtrSampling { input_id, request } if live.sampling => {
                        let response = self.sample(request.clone()).await?;
                        Ok(CallbackResponse::MrtrSampling {
                            input_id: input_id.clone(),
                            response,
                        })
                    }
                    _ => Err(callback_denied()),
                }
            };
            tokio::select! {
                biased;
                () = attempt.cancelled.cancelled() => Err(callback_denied()),
                () = live.binding.session.wait_closed() => Err(callback_denied()),
                result = timeout_at(deadline, work) => result.unwrap_or(Err(WireFailure::NotDispatched { diagnosis: Diagnosis::TimedOut })),
            }
        } else {
            Err(callback_denied())
        };
        let result = if self.exact_attempt(callback.key()).is_some() {
            result
        } else {
            Err(callback_denied())
        };
        let _ = callback.respond(result, deadline).await;
    }

    async fn sample(
        &self,
        request: aleph_mcp_provider_ipc::protocol::SamplingRequest,
    ) -> Result<aleph_mcp_provider_ipc::protocol::SamplingResponse, WireFailure> {
        let callback = self
            .sampling
            .read()
            .expect("MCP sampling lock poisoned")
            .clone()
            .ok_or_else(callback_denied)?;
        callback(request).await.map_err(|_| callback_denied())
    }

    pub(super) async fn disconnect(&self, id: &str, attempt: &Arc<Attempt>) -> Result<(), String> {
        let _transport = attempt.transport.lock().await;
        let name = {
            let definitions = self.definitions();
            let Some(row) = definitions.get(id) else {
                return Ok(());
            };
            if !row
                .attempt()
                .is_some_and(|current| Arc::ptr_eq(&current, attempt))
            {
                return Ok(());
            }
            let name = row.config.name.clone();
            definitions.cancel_current(id);
            name
        };
        let _ = self.events.send(McpManagerEvent::ServerStopped {
            server_id: id.to_owned(),
            server_name: name,
        });
        if let Some(live) = attempt
            .live
            .get()
            .filter(|live| !live.binding.session.is_closed())
        {
            let session = &live.binding.session;
            let key = live.binding.key().clone();
            if !matches!(
                session
                    .request(
                        Request::Disconnect { key },
                        Instant::now() + DISCOVERY_TIMEOUT
                    )
                    .await,
                Ok(Response::Disconnect)
            ) {
                self.runtime
                    .fail_generation(session.generation())
                    .await
                    .map_err(|err| err.to_string())?;
            }
        }
        self.definitions().forget(id, attempt);
        Ok(())
    }

    pub(super) fn binding(&self, id: &str) -> Option<McpBinding> {
        self.binding_owned(id, None)
    }

    pub(super) fn binding_owned(
        &self,
        id: &str,
        owner: Option<&DefinitionOwner>,
    ) -> Option<McpBinding> {
        let definitions = self.definitions();
        let row = definitions.get(id)?;
        if owner.is_some_and(|owner| &row.owner != owner) {
            return None;
        }
        let attempt = row.attempt()?;
        let binding = &attempt.live.get()?.binding;
        (definitions.matches(id, &attempt)
            && !binding.is_retired()
            && binding.catalog.ready().is_some())
        .then_some(binding.clone())
    }

    pub(super) fn is_running(&self) -> bool {
        !self.shutdown.is_cancelled()
    }

    pub(super) async fn shutdown(&self) -> Result<(), String> {
        self.shutdown.cancel();
        self.definitions().cancel_all();
        self.runtime.shutdown().await.map_err(|err| err.to_string())
    }
}

fn callback_denied() -> WireFailure {
    WireFailure::NotDispatched {
        diagnosis: Diagnosis::Cancelled,
    }
}
