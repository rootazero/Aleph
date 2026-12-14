use super::publication::Publication;
use super::{ChannelPublishError, ChannelRevision};
use super::{ChannelRegistration, ChannelRegistrationEntry, ChannelRegistry};
use crate::capability::provider::ProviderState;
use crate::capability::provider_registry::OwnedResourceExpiry;
use crate::gateway::channel::{Channel, ChannelId, ChannelStatus};
use crate::{ChannelInstanceConfig, Config};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{watch, RwLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelInstancePlatform(&'static str);

impl ChannelInstancePlatform {
    fn from_type(channel_type: Option<&str>) -> Self {
        let platform = aleph_protocol::channels::CONFIGURABLE_CHANNEL_TYPES
            .iter()
            .copied()
            .find(|platform| Some(*platform) == channel_type)
            .unwrap_or("unknown");
        Self(platform)
    }

    pub(crate) fn as_str(self) -> &'static str {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelInstanceState {
    Disabled,
    Unavailable,
    Stopped,
    Connecting,
    Pairing,
    Connected,
}

impl ChannelInstanceState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Unavailable => "unavailable",
            Self::Stopped => "stopped",
            Self::Connecting => "connecting",
            Self::Pairing => "pairing",
            Self::Connected => "connected",
        }
    }
}

impl From<ChannelStatus> for ChannelInstanceState {
    fn from(status: ChannelStatus) -> Self {
        match status {
            ChannelStatus::Disabled => Self::Disabled,
            ChannelStatus::Error => Self::Unavailable,
            ChannelStatus::Disconnected => Self::Stopped,
            ChannelStatus::Connecting => Self::Connecting,
            ChannelStatus::Pairing => Self::Pairing,
            ChannelStatus::Connected => Self::Connected,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChannelInstanceGeneration {
    Declared(u64),
    Published(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChannelInstanceSnapshot {
    pub(crate) id: ChannelId,
    pub(crate) platform: ChannelInstancePlatform,
    pub(crate) state: ChannelInstanceState,
    pub(crate) generation: ChannelInstanceGeneration,
    pub(crate) expiry: OwnedResourceExpiry,
}

pub(super) struct ChannelInstanceRuntime {
    platform: ChannelInstancePlatform,
    status: Arc<RwLock<ChannelStatus>>,
    expiry: OwnedResourceExpiry,
}

impl ChannelInstanceRuntime {
    pub(super) fn is_expired(&self) -> bool {
        self.expiry.is_expired()
    }

    pub(super) fn new(channel: &dyn Channel) -> Self {
        Self {
            platform: ChannelInstancePlatform::from_type(Some(channel.channel_type())),
            status: channel.state().status_handle(),
            expiry: OwnedResourceExpiry::default(),
        }
    }
}

#[derive(Clone)]
struct ChannelDeclaration {
    platform: ChannelInstancePlatform,
    disabled: bool,
    generation: u64,
    expiry: OwnedResourceExpiry,
}

#[derive(Default)]
pub(super) struct ChannelInstanceDeclarations {
    rows: HashMap<ChannelId, ChannelDeclaration>,
    pub(super) publication: Publication,
}

impl ChannelInstanceDeclarations {
    fn update(&mut self, config: &Config) -> bool {
        let retained = |id: &ChannelId, row: &ChannelDeclaration| {
            let id = id.as_str();
            config.channels.get(id).is_some_and(|config| {
                row.platform
                    == ChannelInstancePlatform::from_type(ChannelInstanceConfig::declared_type(
                        id, config,
                    ))
                    && row.disabled == ChannelInstanceConfig::is_explicitly_disabled(config)
            })
        };
        let retains_all = self.rows.iter().all(|(id, row)| retained(id, row));
        if retains_all && self.rows.len() == config.channels.len() {
            self.publication.capture_write();
            return false;
        }
        let generation = if retains_all {
            self.publication.advance_unreserved()
        } else {
            self.publication.withdraw()
        };
        if !retains_all {
            self.rows.retain(|id, row| {
                // On exhaustion only revoke persisted removals or changes. Otherwise
                // the installation loop below handles any changed declarations.
                let keep = if generation.is_none() {
                    retained(id, row)
                } else {
                    config.channels.contains_key(id.as_str())
                };
                if !keep {
                    row.expiry.expire();
                }
                keep
            });
        }
        let Some(generation) = generation else {
            return false;
        };
        for (id, config) in &config.channels {
            let id = ChannelId::new(id);
            let platform = ChannelInstancePlatform::from_type(
                ChannelInstanceConfig::declared_type(id.as_str(), config),
            );
            let disabled = ChannelInstanceConfig::is_explicitly_disabled(config);
            if let Some(existing) = self.rows.get_mut(&id) {
                if existing.platform == platform {
                    existing.disabled = disabled;
                    continue;
                }
            }
            let previous = self.rows.insert(
                id,
                ChannelDeclaration {
                    platform,
                    disabled,
                    generation,
                    expiry: OwnedResourceExpiry::default(),
                },
            );
            if let Some(previous) = previous {
                previous.expiry.expire();
            }
        }
        true
    }
}

impl ChannelRegistry {
    /// Subscribe before capturing the first snapshot. Each signal invalidates the previous snapshot.
    /// Legacy adapters can also change connection state internally between signals.
    pub(crate) fn subscribe_channel_instances(&self) -> watch::Receiver<u64> {
        self.channel_instance_changes.subscribe()
    }

    pub(super) fn notify_channel_instances(&self) {
        self.channel_instance_changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    /// Record persisted declaration changes with the shared configuration guard still held.
    pub(crate) fn record_channel_instance_declarations(&self, config: &Config) {
        let changed = self
            .channel_instance_declarations
            .lock()
            .unwrap()
            .update(config);
        if changed {
            self.notify_channel_instances();
        }
    }
}

impl ChannelInstanceDeclarations {
    /// The caller holds both the source map and the checked installation guard.
    pub(super) fn publish_channel_instance(
        &mut self,
        channels: &mut HashMap<ChannelId, Arc<ChannelRegistrationEntry>>,
        id: &ChannelId,
        entry: Arc<ChannelRegistrationEntry>,
    ) -> Result<(), super::binding::ChannelBindingError> {
        self.publication
            .advance()
            .map_err(|_| super::binding::ChannelBindingError::PublicationExhausted)?;
        let previous = channels.insert(id.clone(), entry);
        if let Some(previous) = previous {
            previous.instance_runtime.expiry.expire();
        }
        if let Some(declaration) = self.rows.get(id) {
            declaration.expiry.expire();
        }
        Ok(())
    }
}

impl ChannelRegistry {
    pub(super) fn notify_channel_instance_unregistered(
        &self,
        id: &ChannelId,
        entry: &ChannelRegistrationEntry,
    ) {
        let mut declarations = self.channel_instance_declarations.lock().unwrap();
        entry.instance_runtime.expiry.expire();
        let generation = declarations.publication.withdraw();
        // The remaining declaration must not reuse its identity from before publication.
        if let (Some(generation), Some(declaration)) = (generation, declarations.rows.get_mut(id)) {
            declaration.generation = generation;
            declaration.expiry = OwnedResourceExpiry::default();
        }
        drop(declarations);
        self.notify_channel_instances();
    }

    /// Capture membership and declaration identity together under the source map guard.
    /// Connection state is sampled from the captured entries after releasing it.
    #[cfg(test)]
    pub(crate) async fn channel_instance_snapshot(&self) -> Vec<ChannelInstanceSnapshot> {
        self.refresh_instance_declarations().await;
        self.instance_batch().await.1
    }

    pub(crate) async fn refresh_instance_declarations(&self) {
        if let Some((config, _, _)) = &self.feishu_source {
            let config = config.read().await;
            self.record_channel_instance_declarations(&config);
        }
    }

    pub(crate) async fn instance_batch(
        &self,
    ) -> (
        Result<Option<ChannelRevision>, ChannelPublishError>,
        Vec<ChannelInstanceSnapshot>,
    ) {
        // Legacy starts can read Config with an adapter write guard held, while
        // list holds the source map read guard and waits for that same adapter.
        let (target, entries, mut declarations) = {
            let channels = self.channels.read().await;
            let declarations = self.channel_instance_declarations.lock().unwrap();
            let entries = channels
                .iter()
                .map(|(id, entry)| (id.clone(), entry.clone()))
                .collect::<Vec<_>>();
            (
                declarations.publication.target(),
                entries,
                declarations.rows.clone(),
            )
        };

        let mut rows = Vec::with_capacity(entries.len() + declarations.len());
        for (id, entry) in entries {
            let declaration = declarations.remove(&id);
            let state = if declaration.is_some_and(|row| row.disabled) {
                ChannelInstanceState::Disabled
            } else {
                entry.channel_instance_state().await
            };
            let generation = match &entry.registration {
                ChannelRegistration::Legacy {
                    publication_revision,
                } => *publication_revision,
                ChannelRegistration::Bound(bound) => bound.entry_revision,
            };
            rows.push(ChannelInstanceSnapshot {
                id,
                platform: entry.instance_runtime.platform,
                state,
                generation: ChannelInstanceGeneration::Published(generation),
                expiry: entry.instance_runtime.expiry.clone(),
            });
        }
        rows.extend(
            declarations
                .into_iter()
                .map(|(id, declaration)| ChannelInstanceSnapshot {
                    id,
                    platform: declaration.platform,
                    state: if declaration.disabled {
                        ChannelInstanceState::Disabled
                    } else {
                        ChannelInstanceState::Unavailable
                    },
                    generation: ChannelInstanceGeneration::Declared(declaration.generation),
                    expiry: declaration.expiry,
                }),
        );
        rows.sort_unstable_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        (target, rows)
    }
}

impl ChannelRegistrationEntry {
    async fn channel_instance_state(&self) -> ChannelInstanceState {
        use ChannelInstanceState as State;
        match &self.registration {
            ChannelRegistration::Bound(bound) => match bound.provider.state() {
                ProviderState::Disabled => State::Disabled,
                ProviderState::Starting => State::Connecting,
                ProviderState::Ready => State::Connected,
                ProviderState::Failed => State::Unavailable,
                ProviderState::Discovered
                | ProviderState::Cold
                | ProviderState::Stopping
                | ProviderState::Stopped => State::Stopped,
            },
            ChannelRegistration::Legacy { .. } => {
                if let Ok(channel) = self.channel.try_read() {
                    return channel.status().into();
                }
                // Several adapters hold the channel write guard across transport I/O.
                (*self.instance_runtime.status.read().await).into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::ownership::OwnershipTree;
    use crate::gateway::channel_registry::{binding::ChannelInitialState, test_support};
    use crate::gateway::interfaces::webhook::{WebhookChannel, WebhookChannelConfig};
    use crate::gateway::security::{SecurityStore, SharedTokenManager};
    use serde_json::json;

    #[tokio::test]
    async fn shared_config_covers_disabled_unbuilt_and_unknown_instances() {
        let mut saved = Config::default();
        saved
            .channels
            .insert("telegram".into(), json!({ "enabled": false }));
        saved
            .channels
            .insert("telegram.work".into(), json!({ "type": "telegram" }));
        saved
            .channels
            .insert("unknown".into(), json!({ "type": "private-field" }));
        let saved = Arc::new(RwLock::new(saved));
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        let registry =
            ChannelRegistry::new().with_feishu_source(saved.clone(), vault, Default::default());
        let mut changes = registry.subscribe_channel_instances();

        let rows = registry.channel_instance_snapshot().await;
        let observed: Vec<_> = rows
            .iter()
            .map(|row| (row.id.as_str(), row.platform.as_str(), row.state.as_str()))
            .collect();
        assert_eq!(
            observed,
            vec![
                ("telegram", "telegram", "disabled"),
                ("telegram.work", "telegram", "unavailable"),
                ("unknown", "unknown", "unavailable"),
            ]
        );
        assert!(rows
            .iter()
            .all(|row| matches!(row.generation, ChannelInstanceGeneration::Declared(_))));
        changes.borrow_and_update();

        {
            let mut saved = saved.write().await;
            let declaration = saved.channels.remove("telegram.work").unwrap();
            registry.record_channel_instance_declarations(&saved);
            saved.channels.insert("telegram.work".into(), declaration);
            registry.record_channel_instance_declarations(&saved);
        }
        assert!(changes.has_changed().unwrap());
        let recreated = registry.channel_instance_snapshot().await;
        assert_ne!(rows[1].generation, recreated[1].generation);
        assert_eq!(rows[0], recreated[0]);
    }

    #[tokio::test]
    async fn instance_snapshot_releases_config_before_waiting_for_channel_map() {
        let saved = Arc::new(RwLock::new(Config::default()));
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        let registry =
            ChannelRegistry::new().with_feishu_source(saved.clone(), vault, Default::default());
        let id = ChannelId::new("webhook");
        registry
            .register(Box::new(WebhookChannel::new(
                id.as_str(),
                WebhookChannelConfig::default(),
            )))
            .await;
        let entry = registry.channels.read().await.get(&id).unwrap().clone();

        // Model the legacy start's adapter guard, then queue list, a map
        // writer, and the instance snapshot in the deadlocking order.
        let adapter = entry.channel.write().await;
        let mut list = Box::pin(registry.list());
        assert!(futures::poll!(&mut list).is_pending());
        let mut map_writer = Box::pin(registry.channels.write());
        assert!(futures::poll!(&mut map_writer).is_pending());
        let mut snapshot = Box::pin(registry.channel_instance_snapshot());
        assert!(futures::poll!(&mut snapshot).is_pending());

        {
            let mut config = saved
                .try_write()
                .expect("snapshot retained the Config guard");
            config
                .channels
                .insert(id.as_str().into(), json!({ "enabled": false }));
            registry.record_channel_instance_declarations(&config);
        }
        assert!(registry.require_channel_enabled(&id).await.is_err());
        drop(adapter);
        assert_eq!(list.await.len(), 1);
        drop(map_writer.await);

        let rows = snapshot.await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].state, ChannelInstanceState::Disabled);
        assert!(matches!(
            rows[0].generation,
            ChannelInstanceGeneration::Published(_)
        ));
    }

    #[tokio::test]
    async fn snapshots_merge_runtime_publications_and_signal_lifecycle_changes() {
        let registry = Arc::new(ChannelRegistry::new());
        let ownership = Arc::new(OwnershipTree::new());
        let id = ChannelId::new("bound");
        let webhook = |id: &ChannelId| {
            Box::new(WebhookChannel::new(
                id.as_str(),
                WebhookChannelConfig {
                    secret: "fixture-secret".into(),
                    callback_url: "http://127.0.0.1:9".into(),
                    ..Default::default()
                },
            ))
        };
        let mut changes = registry.subscribe_channel_instances();
        assert!(registry.channel_instance_snapshot().await.is_empty());

        let legacy = ChannelId::new("legacy");
        registry.register(webhook(&legacy)).await;
        test_support::register_bound(
            &registry,
            &ownership,
            webhook(&id),
            ChannelInitialState::Cold,
        )
        .await;
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        let initial = registry.channel_instance_snapshot().await;
        assert_eq!(
            initial.iter().map(|row| &row.id).collect::<Vec<_>>(),
            vec![&id, &legacy]
        );
        assert!(initial
            .iter()
            .all(|row| row.platform.as_str() == "webhook"
                && row.state == ChannelInstanceState::Stopped));
        assert_ne!(initial[0].generation, initial[1].generation);

        registry.start_channel(&id).await.unwrap();
        registry.start_channel(&legacy).await.unwrap();
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        let started = registry.channel_instance_snapshot().await;
        assert!(started
            .iter()
            .all(|row| row.state == ChannelInstanceState::Connected));
        for (before, after) in initial.iter().zip(started) {
            assert_eq!(before.generation, after.generation);
        }

        registry
            .replace_bound_channel(
                &id,
                webhook(&id),
                test_support::lifecycle_contract(),
                ownership,
                ChannelInitialState::Cold,
            )
            .await
            .unwrap();
        registry.register(webhook(&legacy)).await;
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        for (before, after) in initial
            .iter()
            .zip(registry.channel_instance_snapshot().await)
        {
            assert_ne!(before.generation, after.generation);
            assert_eq!(after.state, ChannelInstanceState::Stopped);
        }

        registry.unregister_bound_channel(&id).await.unwrap();
        registry.unregister(&legacy).await;
        assert!(changes.has_changed().unwrap());
        assert!(registry.channel_instance_snapshot().await.is_empty());
    }

    #[tokio::test]
    async fn a_runtime_removal_cannot_restore_an_old_declaration_generation() {
        let registry = ChannelRegistry::new();
        let mut config = Config::default();
        let id = ChannelId::new("shared.webhook");
        config
            .channels
            .insert(id.as_str().into(), json!({ "type": "webhook" }));
        registry.record_channel_instance_declarations(&config);
        let declaration = registry.channel_instance_snapshot().await.pop().unwrap();
        registry
            .register(Box::new(WebhookChannel::new(
                id.as_str(),
                WebhookChannelConfig::default(),
            )))
            .await;
        registry.unregister(&id).await;
        let fallback = registry.channel_instance_snapshot().await.pop().unwrap();
        assert_eq!(fallback.id, declaration.id);
        assert_eq!(fallback.state, ChannelInstanceState::Unavailable);
        assert_ne!(fallback.generation, declaration.generation);
    }
}
