//! Generation-provider registry: initial build and authoritative reconciliation.

use alephcore::capability::zahir_facade::ZahirFacade;
use alephcore::gateway::handlers::generation_providers::GENERATION_PROVIDERS_CHANGED_TOPIC;
use alephcore::generation::GenerationProviderRegistry;
use alephcore::sync_primitives::{Arc, RwLock};
use tokio::sync::broadcast::error::RecvError;

/// Bound to the service even if tool caches keep registry handles alive.
pub(super) struct GenerationLifetime {
    pub(super) registry: Arc<RwLock<GenerationProviderRegistry>>,
    listener: tokio::task::JoinHandle<()>,
}

impl Drop for GenerationLifetime {
    fn drop(&mut self) {
        self.listener.abort();
        self.registry
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .shutdown();
    }
}

pub(super) fn init_generation_registry(
    app_config: &alephcore::Config,
    app_config_arc: Arc<tokio::sync::RwLock<alephcore::Config>>,
    event_bus: Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    vault: Arc<alephcore::gateway::security::SharedTokenManager>,
    facade: Arc<ZahirFacade>,
    daemon: bool,
) -> alephcore::Result<GenerationLifetime> {
    let mut rx = event_bus.subscribe();
    let registry =
        GenerationProviderRegistry::mount(&app_config_arc, &app_config.generation, &vault, facade)
            .map_err(alephcore::AlephError::provider)?;
    let count = registry
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len();
    if count > 0 && !daemon {
        println!("  Generation providers: {count} registered");
    }

    // Management writes commit directly. The subscriber repairs missed events
    // and covers changes from other config writers without extending service life.
    let weak = Arc::downgrade(&registry);
    let listener = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Err(RecvError::Closed) => break,
                Err(RecvError::Lagged(_)) => {}
                Ok(event) => {
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&event) else {
                        continue;
                    };
                    let config_changed = value["topic"] == "config.changed"
                        && value["data"]["section"].as_str().is_none_or(|section| {
                            matches!(section.split('.').next(), Some("generation" | "voice"))
                        });
                    if value["topic"] != GENERATION_PROVIDERS_CHANGED_TOPIC
                        && value["topic"] != "config.reloaded"
                        && !config_changed
                    {
                        continue;
                    }
                }
            }
            let config = app_config_arc.read().await;
            let Some(registry) = weak.upgrade() else {
                break;
            };
            if GenerationProviderRegistry::reconcile(&registry, &config.generation, &vault, false)
                .is_err()
            {
                tracing::warn!(
                    "Failed to apply generation providers from the current configuration"
                );
            }
        }
    });
    Ok(GenerationLifetime { registry, listener })
}
