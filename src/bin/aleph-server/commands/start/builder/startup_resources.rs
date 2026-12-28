use alephcore::capability::projection_host::ProjectionHost;
use alephcore::error::AlephError;
use alephcore::gateway::server::{
    GatewayError, GatewayListeners, GatewayRunControl, GatewayServer, GatewayShutdown,
};
use alephcore::memory::runtime::MemoryRuntime;
use alephcore::sync_primitives::Arc;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;

use super::super::helpers::{wait_for_graceful_shutdown, ShutdownRequest};
use crate::cli::Args;

/// Keeps acquired startup resources reachable until common cleanup completes.
pub(in crate::commands::start) struct StartupResources {
    acp_manager: Option<Arc<alephcore::acp::manager::AcpAdapterManager>>,
    acp_projection: Option<tokio::task::JoinHandle<()>>,
    acp_persistence: Option<alephcore::acp::manager::AcpPersistence>,
    acp_drain:
        Option<std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), AlephError>> + Send>>>,
    llm_registry: Option<Arc<alephcore::MultiProviderRegistry>>,
    codex_worker: Option<tokio::task::JoinHandle<()>>,
    memory: Option<Arc<MemoryRuntime>>,
    group_runtime: Option<Arc<alephcore::capability::group::GroupRuntime>>,
    skills: Option<Arc<alephcore::skill::provider::SkillsProvider>>,
    voice: Option<Arc<alephcore::gateway::voice::provider::VoiceProviderSupervisor>>,
    projection_host: Option<Arc<ProjectionHost>>,
    ownership_tree: Option<Arc<alephcore::capability::ownership::OwnershipTree>>,
    runtime_withdrawn: bool,
    policy: Option<Arc<alephcore::capability::policy::PolicyEngine>>,
    events: Option<Arc<alephcore::capability::events::InMemoryEventStream>>,
    bridge: Option<alephcore::gateway::capability_events::CapabilityEventBridge>,
    computer_use:
        Option<Arc<alephcore::gateway::desktop_capability::provider::ComputerUseProvider>>,
    terminal_source: Option<Arc<alephcore::capability::tool_adapters::TerminalCapabilitySource>>,
    browser_provider: Option<alephcore::gateway::browser_provider::BrowserProviderRuntime>,
    pub(in crate::commands::start) delegation:
        Option<alephcore::tasks::pr_delegation::bootstrap::Running>,
    mcp_manager: Option<alephcore::mcp::McpManagerHandle>,
    mcp_workers: Vec<tokio::task::JoinHandle<()>>,
    subagents: Option<Arc<alephcore::gateway::subagents::SubagentsCapability>>,
    sandbox_provider: Option<Arc<alephcore::sandbox::provider::SandboxProvider>>,
    a2a_registry: Option<Arc<alephcore::a2a::service::CardRegistry>>,
    a2a_outbound: Option<Arc<alephcore::a2a::provider::A2AProviderRuntime>>,
    a2a_bridge: Option<Arc<alephcore::a2a::adapter::server::AgentLoopBridge>>,
    a2a_workers: Vec<tokio::task::JoinHandle<()>>,
    channels: Option<Arc<alephcore::gateway::channel_registry::ChannelRegistry>>,
    channel_health: Option<alephcore::gateway::channel_health_monitor::ChannelHealthMonitor>,
    channel_shutdown: tokio_util::sync::CancellationToken,
    wakeup_worker: Option<(
        tokio_util::sync::CancellationToken,
        tokio::task::JoinHandle<()>,
    )>,
    delivery_worker: Option<tokio::task::JoinHandle<()>>,
    inbound_worker: Option<tokio::task::JoinHandle<()>>,
    cleanup_called: AtomicBool,
}

impl StartupResources {
    pub(in crate::commands::start) fn new() -> Self {
        Self {
            acp_manager: None,
            acp_projection: None,
            acp_persistence: None,
            acp_drain: None,
            llm_registry: None,
            codex_worker: None,
            memory: None,
            group_runtime: None,
            skills: None,
            voice: None,
            projection_host: None,
            ownership_tree: None,
            runtime_withdrawn: false,
            policy: None,
            events: None,
            bridge: None,
            computer_use: None,
            terminal_source: None,
            browser_provider: None,
            delegation: None,
            mcp_manager: None,
            mcp_workers: Vec::new(),
            subagents: None,
            sandbox_provider: None,
            a2a_registry: None,
            a2a_outbound: None,
            a2a_bridge: None,
            a2a_workers: Vec::new(),
            channels: None,
            channel_health: None,
            channel_shutdown: tokio_util::sync::CancellationToken::new(),
            wakeup_worker: None,
            delivery_worker: None,
            inbound_worker: None,
            cleanup_called: AtomicBool::new(false),
        }
    }

    pub(in crate::commands::start) fn install_voice_provider(
        &mut self,
        provider: Arc<alephcore::gateway::voice::provider::VoiceProviderSupervisor>,
    ) {
        self.voice = Some(provider);
    }

    pub(in crate::commands::start) fn install_computer_use(
        &mut self,
        provider: Arc<alephcore::gateway::desktop_capability::provider::ComputerUseProvider>,
    ) {
        self.computer_use = Some(provider);
    }

    pub(in crate::commands::start) fn install_acp(
        &mut self,
        manager: Arc<alephcore::acp::manager::AcpAdapterManager>,
        persistence: alephcore::acp::manager::AcpPersistence,
    ) {
        self.acp_manager = Some(manager);
        self.acp_persistence = Some(persistence);
    }

    pub(in crate::commands::start) fn install_acp_projection(
        &mut self,
        projection: tokio::task::JoinHandle<()>,
    ) {
        self.acp_projection = Some(projection);
    }

    pub(in crate::commands::start) fn install_group_runtime(
        &mut self,
        runtime: Arc<alephcore::capability::group::GroupRuntime>,
    ) {
        self.group_runtime = Some(runtime);
    }

    pub(in crate::commands::start) fn install_llm_registry(
        &mut self,
        registry: Arc<alephcore::MultiProviderRegistry>,
    ) {
        self.llm_registry = Some(registry);
    }

    pub(in crate::commands::start) fn install_codex_worker(
        &mut self,
        worker: tokio::task::JoinHandle<()>,
    ) {
        self.codex_worker = Some(worker);
    }

    pub(in crate::commands::start) fn install_memory(&mut self, runtime: Arc<MemoryRuntime>) {
        self.memory = Some(runtime);
    }

    pub(in crate::commands::start) fn install_skills(
        &mut self,
        provider: Arc<alephcore::skill::provider::SkillsProvider>,
    ) {
        self.skills = Some(provider);
    }

    pub(in crate::commands::start) fn install_ownership_tree(
        &mut self,
        tree: Arc<alephcore::capability::ownership::OwnershipTree>,
    ) {
        self.ownership_tree = Some(tree);
    }

    pub(in crate::commands::start) fn install_projection_host(
        &mut self,
        host: Arc<ProjectionHost>,
    ) {
        self.projection_host = Some(host);
    }

    pub(in crate::commands::start) fn install_capability_events(
        &mut self,
        policy: Arc<alephcore::capability::policy::PolicyEngine>,
        events: Arc<alephcore::capability::events::InMemoryEventStream>,
        bridge: alephcore::gateway::capability_events::CapabilityEventBridge,
    ) {
        self.policy = Some(policy);
        self.events = Some(events);
        self.bridge = Some(bridge);
    }

    pub(in crate::commands::start) fn install_terminal_source(
        &mut self,
        source: Arc<alephcore::capability::tool_adapters::TerminalCapabilitySource>,
    ) {
        self.terminal_source = Some(source);
    }

    pub(in crate::commands::start) fn install_browser_provider(
        &mut self,
        provider: alephcore::gateway::browser_provider::BrowserProviderRuntime,
    ) {
        self.browser_provider = Some(provider);
    }

    pub(in crate::commands::start) fn install_mcp_manager(
        &mut self,
        manager: alephcore::mcp::McpManagerHandle,
        worker: tokio::task::JoinHandle<()>,
    ) {
        self.mcp_manager = Some(manager);
        self.track_mcp_worker(worker);
    }

    pub(in crate::commands::start) fn track_mcp_worker(
        &mut self,
        worker: tokio::task::JoinHandle<()>,
    ) {
        self.mcp_workers.push(worker);
    }

    async fn shutdown_mcp(&mut self) -> Result<(), AlephError> {
        if let Some(manager) = &self.mcp_manager {
            manager.shutdown().await?;
            self.mcp_manager = None;
        }
        let mut failure = None;
        while let Some(worker) = self.mcp_workers.last_mut() {
            if let Err(error) = worker.await {
                failure.get_or_insert_with(|| {
                    AlephError::other(format!("MCP worker join failed: {error}"))
                });
            }
            self.mcp_workers.pop();
        }
        failure.map_or(Ok(()), Err)
    }

    pub(in crate::commands::start) fn install_subagents(
        &mut self,
        subagents: Arc<alephcore::gateway::subagents::SubagentsCapability>,
    ) {
        self.subagents = Some(subagents);
    }

    async fn shutdown_browser(&mut self) -> Result<(), AlephError> {
        let Some(provider) = &self.browser_provider else {
            return Ok(());
        };
        let companion_cleanup = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            alephcore::builtin_tools::browser_tools::companion::shutdown_all_companions(),
        )
        .await;
        let receipt = provider
            .shutdown(super::super::helpers::ORDERLY_BROWSER_STOP_BUDGET)
            .await;
        if let Some(error) = receipt.error {
            return Err(AlephError::other(format!(
                "browser provider cleanup failed: {error}"
            )));
        }
        self.browser_provider = None;
        match companion_cleanup {
            Ok(0) => Ok(()),
            Ok(unconfirmed) => Err(AlephError::other(format!(
                "{unconfirmed} managed companion exits were unconfirmed"
            ))),
            Err(_) => Err(AlephError::other("managed companion shutdown timed out")),
        }
    }

    pub(in crate::commands::start) fn install_sandbox_provider(
        &mut self,
        provider: Arc<alephcore::sandbox::provider::SandboxProvider>,
    ) {
        self.sandbox_provider = Some(provider);
    }

    fn policy(&self) -> Option<Arc<alephcore::capability::policy::PolicyEngine>> {
        self.policy.clone().or_else(|| {
            self.projection_host
                .as_ref()
                .map(|host| host.facade().policy())
        })
    }

    async fn shutdown_terminal(&mut self) -> Result<(), AlephError> {
        if let Some(source) = &self.terminal_source {
            if let Err(error) = source.shutdown_terminal().await {
                return Err(AlephError::other(format!(
                    "terminal source cleanup failed: {error}"
                )));
            }
            self.terminal_source = None;
        }
        Ok(())
    }

    pub(in crate::commands::start) async fn run_gateway(
        &mut self,
        server: &GatewayServer,
        listeners: GatewayListeners<'_>,
        (shutdown, control): (GatewayShutdown, GatewayRunControl),
        args: &Args,
        daemon_shutdown: Arc<Notify>,
    ) -> Result<(), GatewayError> {
        let gateway = server.serve_listeners(control, listeners);
        let request = Arc::new(ShutdownRequest::new(
            shutdown,
            self.policy(),
            self.sandbox_provider.clone(),
        ));
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        let enrollment = super::super::shell_enrollment::EnrollmentLaunch::start(
            super::super::private_enrollment_endpoint(args),
            server.authorization().clone(),
            request.enrollment_lifetime(),
        );
        let desktop_rx = args
            .desktop_shutdown_stdin
            .then(|| request.spawn_desktop_reader());
        let shutdown = wait_for_graceful_shutdown(args, daemon_shutdown, &request, desktop_rx);
        tokio::pin!(gateway, shutdown);
        let (result, terminal) = tokio::select! {
            biased;
            () = &mut shutdown => tokio::join!(gateway, self.shutdown_terminal()),
            result = &mut gateway => {
                // The desktop reader can cancel while this select is polling the Gateway.
                // Finish the shutdown side effects even if serving returned in that poll.
                let terminal = if request.finish_serving() {
                    shutdown.await;
                    self.shutdown_terminal().await
                } else {
                    Ok(())
                };
                (result, terminal)
            }
        };
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if let Some(enrollment) = enrollment {
            enrollment.shutdown().await;
        }
        if let Err(error) = terminal {
            tracing::warn!(%error, "Terminal shutdown will be retried in owned cleanup");
        }
        result
    }

    pub(in crate::commands::start) fn install_a2a_outbound(
        &mut self,
        outbound: Arc<alephcore::a2a::provider::A2AProviderRuntime>,
    ) {
        self.a2a_outbound = Some(outbound);
    }

    pub(in crate::commands::start) fn install_a2a_bridge(
        &mut self,
        bridge: Arc<alephcore::a2a::adapter::server::AgentLoopBridge>,
    ) {
        self.a2a_bridge = Some(bridge);
    }

    pub(in crate::commands::start) fn install_a2a_registry(
        &mut self,
        registry: Arc<alephcore::a2a::service::CardRegistry>,
    ) {
        self.a2a_registry = Some(registry);
    }

    pub(in crate::commands::start) fn install_a2a_worker(
        &mut self,
        worker: tokio::task::JoinHandle<()>,
    ) {
        self.a2a_workers.push(worker);
    }

    pub(in crate::commands::start) fn install_channel_health(
        &mut self,
        monitor: alephcore::gateway::channel_health_monitor::ChannelHealthMonitor,
    ) {
        self.channel_health = Some(monitor);
    }

    pub(in crate::commands::start) fn install_channels(
        &mut self,
        channels: Arc<alephcore::gateway::channel_registry::ChannelRegistry>,
    ) {
        self.channels = Some(channels);
    }

    pub(in crate::commands::start) fn install_delivery_worker(
        &mut self,
        store: Arc<alephcore::gateway::delivery_queue::DeliveryStore>,
    ) {
        if let Some(channels) = &self.channels {
            self.delivery_worker = alephcore::gateway::delivery_queue::spawn_owned_drain(
                channels.clone(),
                store,
                self.channel_shutdown.clone(),
            );
        }
    }

    pub(in crate::commands::start) fn install_wakeup_runtime(
        &mut self,
        runtime: alephcore::looping::runtime::WakeupRuntime,
    ) {
        let stop = tokio_util::sync::CancellationToken::new();
        let task = tokio::spawn(runtime.run(stop.clone()));
        self.wakeup_worker = Some((stop, task));
    }

    pub(in crate::commands::start) fn channel_shutdown(
        &self,
    ) -> tokio_util::sync::CancellationToken {
        self.channel_shutdown.clone()
    }

    pub(in crate::commands::start) fn install_inbound_worker(
        &mut self,
        worker: Option<tokio::task::JoinHandle<()>>,
    ) {
        self.inbound_worker = worker;
    }

    pub(in crate::commands::start) async fn cleanup(&mut self) -> Result<(), AlephError> {
        self.cleanup_with_gateway_stop(std::future::ready(()), std::future::ready(()))
            .await
    }

    pub(in crate::commands::start) async fn cleanup_with_gateway_stop(
        &mut self,
        quiesce_producers: impl Future<Output = ()>,
        gateway_stop: impl Future<Output = ()>,
    ) -> Result<(), AlephError> {
        if self.cleanup_called.load(Ordering::SeqCst) {
            return Ok(()); // Already cleaned up
        }
        // STOP linearizes with both no-rule admissions and source publication.
        // UI waits must be released before waiting on their operation guards.
        let policy = self.policy();
        if let Some(policy) = &policy {
            policy.stop_admission();
        }
        if let Some(registry) = self.llm_registry.take() {
            registry.close();
        }
        if let Some(provider) = &self.sandbox_provider {
            provider.seal_admission();
        }
        if let Some(group) = &self.group_runtime {
            group.close_admission().await;
        }
        let mut observation_failure = None;
        if let Some(worker) = &mut self.codex_worker {
            if let Err(error) = worker.await {
                observation_failure = Some(AlephError::other(format!(
                    "Codex refresh worker failed: {error}"
                )));
            }
            self.codex_worker = None;
        }
        if let Some(voice) = &self.voice {
            if let Err(error) = voice.shutdown().await {
                observation_failure =
                    Some(AlephError::other(format!("Voice cleanup failed: {error}")));
            } else {
                self.voice = None;
            }
        }
        if let Some(skills) = &self.skills {
            if let Err(error) = skills.stop().await {
                observation_failure.get_or_insert_with(|| {
                    AlephError::other(format!("Skills cleanup failed: {error}"))
                });
            } else {
                self.skills = None;
            }
        }
        if let Some(channels) = &self.channels {
            channels.close_channel_admission().await;
        }
        if let Some(monitor) = self.channel_health.as_mut() {
            monitor.shutdown().await;
            self.channel_health = None;
        }
        if let Some(channels) = &self.channels {
            for (id, result) in channels.shutdown_channels().await {
                if let Err(error) = result {
                    tracing::error!(channel = %id, %error, "Channel cleanup failed");
                    observation_failure.get_or_insert_with(|| {
                        AlephError::other(format!("Channel {id} cleanup failed: {error}"))
                    });
                }
            }
            if observation_failure.is_none() {
                self.channels = None;
            }
        }
        if let Some((stop, task)) = self.wakeup_worker.take() {
            stop.cancel();
            let _ = task.await;
        }
        self.channel_shutdown.cancel();
        for (name, worker) in [
            ("outbound delivery", &mut self.delivery_worker),
            ("inbound router", &mut self.inbound_worker),
        ] {
            if let Some(handle) = worker.as_mut() {
                if let Err(error) = handle.await {
                    tracing::error!(%error, worker = name, "Channel worker join failed");
                    observation_failure.get_or_insert_with(|| {
                        AlephError::other(format!("{name} worker join failed: {error}"))
                    });
                }
                *worker = None;
            }
        }
        if let Some(registry) = self.a2a_registry.take() {
            registry.close().await;
        }
        if let Some(outbound) = &self.a2a_outbound {
            outbound.close().await;
            self.a2a_outbound = None;
        }
        if let Some(bridge) = &self.a2a_bridge {
            bridge.close_and_await().await;
            self.a2a_bridge = None;
        }
        for worker in &self.a2a_workers {
            worker.abort();
        }
        while let Some(worker) = self.a2a_workers.last_mut() {
            if let Err(error) = worker.await {
                if !error.is_cancelled() {
                    tracing::error!(%error, "A2A background worker failed");
                    observation_failure = Some(AlephError::other("A2A worker join failed"));
                }
            }
            self.a2a_workers.pop();
        }
        if let Some(manager) = &self.acp_manager {
            manager.shutdown_all().await;
        }
        if let Some(projection) = self.acp_projection.as_mut() {
            if let Err(error) = projection.await {
                observation_failure.get_or_insert_with(|| AlephError::other(error.to_string()));
            }
            self.acp_projection = None;
        }
        if self.acp_drain.is_none() {
            if let Some(writer) = self.acp_persistence.take() {
                self.acp_drain = Some(Box::pin(writer.close_and_await()));
            }
        }
        if let Some(drain) = self.acp_drain.as_mut() {
            // Retain the join future if the cleanup caller is cancelled.
            if let Err(error) = drain.await {
                observation_failure.get_or_insert(error);
            }
            self.acp_drain = None;
        }
        if let Some(host) = &self.projection_host {
            if host.specials().close_ui_surfaces().await.is_err() {
                observation_failure = Some(AlephError::other("UI source cleanup failed"));
            }
        }
        if let Some(provider) = &self.computer_use {
            match provider.shutdown().await {
                Ok(()) => self.computer_use = None,
                Err(error) => {
                    observation_failure.get_or_insert_with(|| AlephError::other(error.to_string()));
                }
            }
        }
        if let Some(subagents) = self.subagents.take() {
            subagents.shutdown().await;
        }
        let terminal_failure = self.shutdown_terminal().await.err();
        observation_failure = observation_failure.or(terminal_failure);
        let browser_failure = self.shutdown_browser().await.err();
        observation_failure = observation_failure.or(browser_failure);
        // Stop automatic MCP calls before quiescing the remaining producers and policy.
        if let Some(running) = self.delegation.take() {
            if let Err(error) = running.shutdown().await {
                observation_failure.get_or_insert_with(|| AlephError::other(error.to_string()));
            }
        }
        // Join the timers while Memory is available to their dispatch paths.
        quiesce_producers.await;
        if let Some(provider) = &self.sandbox_provider {
            let unconfirmed = alephcore::builtin_tools::bash_exec::shutdown_background_jobs().await;
            if unconfirmed > 0 {
                tracing::warn!(unconfirmed, "shell cleanup was not confirmed on shutdown");
            }
            if let Err(error) = provider.close().await {
                tracing::warn!(%error, "sandbox provider cleanup was not confirmed on shutdown");
                observation_failure.get_or_insert_with(|| {
                    AlephError::other(format!("sandbox provider cleanup failed: {error}"))
                });
            } else {
                self.sandbox_provider = None;
            }
        }
        let failure = match &self.memory {
            Some(memory) => memory.stop().await.err(),
            None => None,
        };
        if let Some(group) = &self.group_runtime {
            group.wait_closed().await;
            self.group_runtime = None;
        }
        if let Some(policy) = &policy {
            policy.wait_for_idle().await;
        }
        // A ready Gateway can now announce its stop while the hook's Runtime
        // binding is still live. Startup-failure cleanup has no announcement.
        gateway_stop.await;
        let mcp_failure = self.shutdown_mcp().await.err();
        observation_failure = observation_failure.or(mcp_failure);
        if !self.runtime_withdrawn {
            if let Some(host) = &self.projection_host {
                if let Some(tree) = &self.ownership_tree {
                    match alephcore::capability::diagnostic_control::DiagnosticControl::new(
                        host.clone(),
                        tree.clone(),
                    ) {
                        Ok(control) => {
                            // Whole-runtime authority ends while the ledger is
                            // open; physical registration scopes stay post-host.
                            let result = control.dispose_runtime();
                            self.runtime_withdrawn = result.is_ok()
                                || tree.is_disposed(
                                    alephcore::capability::ownership::LifetimeScope::Runtime,
                                );
                            if result.is_err() && observation_failure.is_none() {
                                observation_failure =
                                    Some(AlephError::other("runtime capability withdrawal failed"));
                            }
                        }
                        Err(_) if observation_failure.is_none() => {
                            observation_failure =
                                Some(AlephError::other("runtime capability ownership mismatch"));
                        }
                        Err(_) => {}
                    }
                } else if observation_failure.is_none() {
                    observation_failure = Some(AlephError::other(
                        "runtime capability ownership unavailable",
                    ));
                }
            }
        }
        if let Some(host) = &self.projection_host {
            if host.specials().close().is_err() && observation_failure.is_none() {
                observation_failure = Some(AlephError::other("special source close failed"));
            }
        }
        // Emitters may retain Arcs: explicit close drains queued/lagged records
        // and wakes even an idle bridge without waiting for client acknowledgements.
        if let Some(events) = &self.events {
            if events.close().is_err() && observation_failure.is_none() {
                observation_failure = Some(AlephError::other("capability event close failed"));
            }
        }
        if let Some(bridge) = &self.bridge {
            if bridge.clone().join().await.is_err() && observation_failure.is_none() {
                observation_failure =
                    Some(AlephError::other("capability event bridge join failed"));
            }
        }
        let projection_failure = match &self.projection_host {
            Some(host) => {
                let outcome = host.clone().close_and_await().await;
                if outcome.source_joined && outcome.applier_joined {
                    tracing::debug!("projection host drained before registry-scope dispose");
                    None
                } else {
                    Some(AlephError::other(format!(
                        "projection host did not quiesce: source_joined={}, applier_joined={}, source_failed={}, applier_failed={}",
                        outcome.source_joined,
                        outcome.applier_joined,
                        outcome.source_failed,
                        outcome.applier_failed
                    )))
                }
            }
            None => None,
        };
        match failure.or(observation_failure).or(projection_failure) {
            Some(error) => Err(error),
            None => {
                // Cancellation or failure must leave the owned cleanup retryable.
                self.cleanup_called.store(true, Ordering::SeqCst);
                Ok(())
            }
        }
    }

    pub(in crate::commands::start) async fn finish<T, E>(
        &mut self,
        result: Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<AlephError>,
    {
        let cleanup = self.cleanup().await;
        if let Err(error) = &cleanup {
            tracing::warn!(%error, "Startup resource cleanup failed");
        }
        let value = result?;
        cleanup?;
        Ok(value)
    }
}

// Dropping a cancelled startup future must also wake a detached refresh task.
impl Drop for StartupResources {
    fn drop(&mut self) {
        if let Some(registry) = self.llm_registry.take() {
            registry.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use alephcore::capability::descriptor::CapabilityId;
    use alephcore::capability::facade::Reference;
    use alephcore::capability::ownership::{OwnershipTree, VisibilityScope};
    use alephcore::error::AlephError;
    use alephcore::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig, MemoryState};
    use alephcore::sync_primitives::Arc;
    use futures::FutureExt;

    use super::StartupResources;

    #[tokio::test]
    async fn shutdown_closes_llm_registry_and_joins_refresh_worker() {
        use alephcore::gateway::codex_token_refresher::{global, set_global, CodexTokenRefresher};
        use alephcore::gateway::security::{SecurityStore, SharedTokenManager};
        use tokio::sync::RwLock;
        let tmp = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            tmp.path().join("fixture.vault"),
        ));
        let registry = Arc::new(alephcore::MultiProviderRegistry::new(
            "chatgpt".into(),
            alephcore::providers::create_mock_provider(),
        ));
        let mut resources = StartupResources::new();
        resources.install_llm_registry(registry.clone());
        let refresher = Arc::new(CodexTokenRefresher::new(
            Arc::new(RwLock::new(None)),
            Arc::new(RwLock::new(alephcore::Config::default())),
            vault,
            registry.clone(),
            None,
        ));
        let weak = Arc::downgrade(&refresher);
        set_global(refresher.clone());
        assert!(Arc::ptr_eq(&global().unwrap(), &refresher));
        resources.install_codex_worker(refresher.spawn_background());
        tokio::time::timeout(Duration::from_secs(2), resources.cleanup())
            .await
            .unwrap()
            .unwrap();
        assert!(weak.upgrade().is_none());
        assert!(global().is_none());
        assert!(registry.list_providers().is_empty());
        resources.cleanup().await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_joins_a2a_workers_and_closes_the_registry() {
        use alephcore::a2a::domain::{A2AError, AgentCard, TrustLevel};
        use alephcore::a2a::port::AgentResolver;
        use alephcore::a2a::service::CardRegistry;

        let registry = Arc::new(CardRegistry::new());
        let mut resources = StartupResources::new();
        resources.install_a2a_registry(registry.clone());

        let mut worker_stops = Vec::new();
        for _ in 0..2 {
            let (ready, running) = tokio::sync::oneshot::channel();
            let (alive, stopped) = tokio::sync::oneshot::channel::<()>();
            resources.install_a2a_worker(tokio::spawn(async move {
                ready.send(()).unwrap();
                std::future::pending::<()>().await;
                drop(alive);
            }));
            running.await.unwrap();
            worker_stops.push(stopped);
        }

        resources.cleanup().await.unwrap();
        for mut stopped in worker_stops {
            assert!(matches!(
                stopped.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            ));
        }
        let card: AgentCard = serde_json::from_value(serde_json::json!({
            "id": "late", "name": "Late arrival", "version": "1", "interfaces": [],
        }))
        .unwrap();
        assert!(matches!(
            registry
                .register_with_token(card, "https://example.com", TrustLevel::Trusted, None)
                .await,
            Err(A2AError::AgentUnreachable(_))
        ));
    }

    #[tokio::test]
    async fn gateway_stop_follows_worker_shutdown_and_precedes_runtime_withdrawal() {
        use alephcore::capability::ownership::LifetimeScope;
        use alephcore::capability::projection_host::ProjectionHost;
        use alephcore::tools::registry::ToolHandlerRegistry;
        use tokio::sync::oneshot;

        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        assert!(host.wait_until_ready().await);
        let (alive, mut stopped) = oneshot::channel::<()>();
        let mut resources = StartupResources::new();
        resources.install_ownership_tree(tree.clone());
        resources.install_projection_host(host);
        resources.install_a2a_worker(tokio::spawn(async move {
            let _alive = alive;
            std::future::pending::<()>().await;
        }));
        let mut observed_stop = false;

        let quiesced = std::cell::Cell::new(false);
        resources
            .cleanup_with_gateway_stop(async { quiesced.set(true) }, async {
                assert!(quiesced.get());
                assert_eq!(
                    stopped.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                );
                assert!(!tree.is_disposed(LifetimeScope::Runtime));
                observed_stop = true;
            })
            .await
            .unwrap();

        assert!(observed_stop);
        assert!(tree.is_disposed(LifetimeScope::Runtime));
        resources.cleanup().await.unwrap();
    }

    struct ShutdownTool(alephcore::tools::service::ToolDefinition);

    #[async_trait::async_trait]
    impl alephcore::tools::handlers::ToolHandler for ShutdownTool {
        fn definition(&self) -> alephcore::tools::service::ToolDefinition {
            self.0.clone()
        }

        async fn invoke(
            &self,
            _: serde_json::Value,
        ) -> Result<alephcore::tools::service::ToolOutput, alephcore::tools::service::ToolError>
        {
            Ok(alephcore::tools::service::ToolOutput {
                value: serde_json::json!({"ok": true}),
                metadata: Default::default(),
            })
        }
    }

    #[derive(Default)]
    struct ShutdownAudit {
        records: std::sync::Mutex<Vec<alephcore::capability::events::CapabilityEventRecord>>,
        close_on_revoke: std::sync::OnceLock<
            std::sync::Weak<alephcore::capability::projection_host::ProjectionHost>,
        >,
    }

    impl alephcore::capability::events::EventPersistence for ShutdownAudit {
        fn persist(
            &self,
            record: &alephcore::capability::events::CapabilityEventRecord,
        ) -> Result<(), String> {
            self.records.lock().unwrap().push(record.clone());
            if matches!(record.event(), alephcore::capability::events::CapabilityEvent::CapabilityRevoked { id, .. } if id.name == "retained_shutdown_tool")
            {
                if let Some(host) = self
                    .close_on_revoke
                    .get()
                    .and_then(std::sync::Weak::upgrade)
                {
                    // Exercise the real post-mutation Closed check after all
                    // source/tree/STOP locks have been released by observation.
                    let _ = host.close_and_await().now_or_never();
                }
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn runtime_withdrawal_is_observed_before_seal_while_registration_scope_lives() {
        use alephcore::capability::events::{
            CapabilityEvent, CapabilityEventStream, EventError, InMemoryEventStream,
        };
        use alephcore::capability::facade::Zahir;
        use alephcore::capability::ownership::LifetimeScope;
        use alephcore::capability::projection_host::ProjectionHost;
        use alephcore::tools::descriptor::ToolCapabilityDescriptor;
        use alephcore::tools::registry::ToolHandlerRegistry;
        use alephcore::tools::ToolRegistrationScope;

        tokio::time::timeout(Duration::from_secs(10), async {
            for close_after_mutation in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let tree = Arc::new(OwnershipTree::new());
                let memory = MemoryRuntime::new(MemoryRuntimeConfig {
                    metadata_path: root.path().join("memory.db"),
                    note_memory_dir: root.path().join("notes"),
                    retrieval_tuning: Default::default(),
                }, tree.clone());
                let policy = crate::commands::start::capability_init::build_capability_policy(&alephcore::Config::default(), tree.clone()).unwrap();
                let audit = Arc::new(ShutdownAudit::default());
                let events = Arc::new(InMemoryEventStream::with_persistence(64, Some(audit.clone())).unwrap());
                let mut typed = events.subscribe(Default::default());
                let bus = Arc::new(alephcore::gateway::event_bus::GatewayEventBus::new());
                let mut forwarded = bus.subscribe();
                let bridge = crate::commands::start::capability_init::start_capability_event_bridge(&events, bus);
                let registry = ToolHandlerRegistry::new();
                let host = ProjectionHost::mount_with_runtime_and_events(registry.clone(), tree.clone(), memory.clone(), alephcore::capability::special::CapabilityHandlerRegistry::new(), policy.clone(), events.clone(), false, None);
                assert!(host.wait_until_ready().await);
                let definition: alephcore::tools::service::ToolDefinition = serde_json::from_value(serde_json::json!({
                    "name": "retained_shutdown_tool", "description": "Actual retained scope", "input_schema": {"type": "object"}, "source": alephcore::tools::descriptor::ToolSource::Builtin
                })).unwrap();
                let registration = registry.register(ToolCapabilityDescriptor::from_definition(&definition, 0), Arc::new(ShutdownTool(definition))).unwrap();
                let mut scope = ToolRegistrationScope::new("task7-retained-shutdown");
                scope.track(registration);
                let reference = Reference {
                    id: CapabilityId { namespace: "aleph/tools".into(), name: "retained_shutdown_tool".into() },
                    visibility: VisibilityScope::default(),
                };
                host.facade().resolve(reference.clone()).unwrap();
                assert!(tree.generation(&reference.id, &reference.visibility).is_some());
                if close_after_mutation {
                    audit.close_on_revoke.set(Arc::downgrade(&host)).unwrap();
                }
                let mut owner = StartupResources::new();
                owner.install_memory(memory);
                owner.install_ownership_tree(tree.clone());
                owner.install_projection_host(host.clone());
                owner.install_capability_events(policy, events.clone(), bridge);
                let result = owner.cleanup().await;
                if close_after_mutation {
                    assert!(result.is_err(), "a genuine post-mutation Closed error must not be hidden");
                } else {
                    result.unwrap();
                }
                assert!(tree.is_disposed(LifetimeScope::Runtime), "cleanup must truly withdraw Runtime authority while the scope is still alive");
                assert!(tree.generation(&reference.id, &reference.visibility).is_none());
                assert!(registry.resolve_entry("retained_shutdown_tool").is_some(), "physical registration must remain until after host join");
                assert_eq!(scope.len(), 1);
                assert_eq!(host.diagnostic_status().lifecycle, alephcore::capability::diagnostic_control::DiagnosticLifecycle::Closed);
                owner.bridge.as_ref().unwrap().clone().join().await.unwrap();
                let records = events.snapshot().unwrap().records().to_vec();
                assert_eq!(records.iter().filter(|record| matches!(record.event(), CapabilityEvent::CapabilityRevoked { id, .. } if id == &reference.id)).count(), 1);
                let audit_records = audit.records.lock().unwrap().clone();
                assert_eq!(serde_json::to_value(&records).unwrap(), serde_json::to_value(&audit_records).unwrap());
                let mut live = Vec::new();
                while let Ok(frame) = forwarded.try_recv() {
                    let frame: serde_json::Value = serde_json::from_str(&frame).unwrap();
                    if frame["topic"] == "capability.event" { live.push(frame["data"].clone()); }
                }
                assert_eq!(serde_json::Value::Array(live), serde_json::to_value(&records).unwrap());
                let mut typed_records = Vec::new();
                while let Ok(record) = typed.recv().await { typed_records.push(record); }
                assert_eq!(serde_json::to_value(&typed_records).unwrap(), serde_json::to_value(&records).unwrap());
                assert!(matches!(typed.recv().await, Err(EventError::Closed)));
                let report = scope.dispose().await;
                assert!(report.steps.iter().all(|(_, result)| result.is_ok()));
                assert!(registry.resolve_entry("retained_shutdown_tool").is_none());
                assert_eq!(serde_json::to_value(events.snapshot().unwrap().records()).unwrap(), serde_json::to_value(&records).unwrap(), "late physical scope disposal must neither add nor lose a terminal observation");
                assert_eq!(audit.records.lock().unwrap().len(), records.len());
                owner.cleanup().await.unwrap();
                let mut drained = events.subscribe(Default::default());
                while drained.recv().await.is_ok() {}
                assert!(matches!(drained.recv().await, Err(EventError::Closed)));
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn early_startup_cleanup_observes_original_blocking_work() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let tree = Arc::new(OwnershipTree::new());
            let runtime = MemoryRuntime::new(
                MemoryRuntimeConfig {
                    metadata_path: root.path().join("memory.db"),
                    note_memory_dir: root.path().join("notes"),
                    retrieval_tuning: Default::default(),
                },
                tree.clone(),
            );
            let policy = alephcore::capability::production_init::build_capability_policy(&alephcore::Config::default(), tree.clone()).unwrap();
            let events = Arc::new(alephcore::capability::events::InMemoryEventStream::default());
            let bus = Arc::new(alephcore::gateway::event_bus::GatewayEventBus::new());
            let mut forwarded = bus.subscribe();
            let bridge = crate::commands::start::capability_init::start_capability_event_bridge(&events, bus);
            let mut owner = StartupResources::new();
            owner.install_memory(runtime.clone());
            owner.install_ownership_tree(tree.clone());
            owner.install_capability_events(policy.clone(), events.clone(), bridge);
            let host = alephcore::capability::projection_host::ProjectionHost::mount_with_runtime_and_events(alephcore::tools::registry::ToolHandlerRegistry::new(), tree, runtime.clone(), alephcore::capability::special::CapabilityHandlerRegistry::new(), policy.clone(), events.clone(), false, None);
            assert!(host.wait_until_ready().await);
            owner.install_projection_host(host);
            runtime.start().await.unwrap();
            let operation = runtime
                .capture(&Reference {
                    id: CapabilityId {
                        namespace: "aleph/resources".into(),
                        name: "memory.runtime".into(),
                    },
                    visibility: VisibilityScope::default(),
                })
                .unwrap()
                .admit()
                .unwrap();
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, wait) = mpsc::channel();
            let effect = root.path().join("completed");
            let path = effect.clone();
            let mut work = Box::pin(operation.run_blocking(move || {
                let _ = entered.send(());
                wait.recv()
                    .map_err(|error| AlephError::other(error.to_string()))?;
                std::fs::write(path, "real blocking work completed")
                    .map_err(|error| AlephError::other(error.to_string()))
            }));
            assert!(work.as_mut().now_or_never().is_none());
            started.await.unwrap();
            drop(work);
            drop(operation);
            let mut cleanup = Box::pin(owner.cleanup());
            assert!(
                cleanup.as_mut().now_or_never().is_none(),
                "startup cleanup must observe the original pending blocking job"
            );
            drop(cleanup);
            assert!(!effect.exists());
            release.send(()).unwrap();
            owner.cleanup().await.unwrap();
            assert_eq!(runtime.status().state, MemoryState::Off);
            // The original bridge remains joinable after a cancelled cleanup;
            // producer withdrawal was forwarded before the explicit hub seal.
            owner.bridge.as_ref().unwrap().clone().join().await.unwrap();
            let mut revoked = 0;
            while let Ok(frame) = forwarded.try_recv() {
                let frame: serde_json::Value = serde_json::from_str(&frame).unwrap();
                if frame["topic"] == "capability.event" && frame["data"]["event"]["type"] == "capability_revoked" { revoked += 1; }
            }
            assert_eq!(revoked, 1, "the real Memory source final withdrawal drains through the retained bridge");
            owner.cleanup().await.unwrap();
            assert_eq!(
                std::fs::read_to_string(effect).unwrap(),
                "real blocking work completed"
            );
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn early_registration_error_drains_memory_and_its_projection_host() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let root = tempfile::tempdir().unwrap();
            let tree = Arc::new(OwnershipTree::new());
            let runtime = MemoryRuntime::new(
                MemoryRuntimeConfig {
                    metadata_path: root.path().join("memory.db"),
                    note_memory_dir: root.path().join("notes"),
                    retrieval_tuning: Default::default(),
                },
                tree.clone(),
            );
            let mut owner = StartupResources::new();
            owner.install_memory(runtime.clone());
            owner.install_ownership_tree(tree.clone());
            let registry = alephcore::tools::registry::ToolHandlerRegistry::new();
            let host = alephcore::capability::projection_host::ProjectionHost::mount_with_memory(
                registry,
                tree,
                runtime.clone(),
                false,
            );
            owner.install_projection_host(host.clone());
            runtime.start().await.unwrap();
            let result = owner
                .finish(Err::<(), _>(AlephError::other("registration rejected")))
                .await;
            assert!(result
                .unwrap_err()
                .to_string()
                .contains("registration rejected"));
            assert_eq!(runtime.status().state, MemoryState::Off);
            let status = host.diagnostic_status();
            assert_eq!(
                status.lifecycle,
                alephcore::capability::diagnostic_control::DiagnosticLifecycle::Closed
            );
            owner.cleanup().await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn early_startup_failure_preserves_original_error_after_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let runtime = MemoryRuntime::new(
            MemoryRuntimeConfig {
                metadata_path: root.path().join("memory.db"),
                note_memory_dir: root.path().join("notes"),
                retrieval_tuning: Default::default(),
            },
            Arc::new(OwnershipTree::new()),
        );
        let mut owner = StartupResources::new();
        owner.install_memory(runtime.clone());
        runtime.start().await.unwrap();
        let result = owner
            .finish(Err::<(), _>(AlephError::other("original startup failure")))
            .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("original startup failure"));
        assert_eq!(
            runtime.status().state,
            MemoryState::Off,
            "an early error must drain the acquired source"
        );
    }
}
