//! Embedding manager — manages provider lifecycle and active provider switching.

use crate::capability::resource_set::{ResourceLease, ResourceSet, ResourceSpec};
use crate::capability::zahir_facade::ZahirFacade;
use crate::config::types::memory::{EmbeddingProviderConfig, EmbeddingSettings};
use crate::error::AlephError;
use crate::gateway::security::SharedTokenManager;
use crate::memory::embedding_provider::{EmbeddingProvider, RemoteEmbeddingProvider};
use crate::memory::embedding_resolver::resolve;
use crate::sync_primitives::Arc;
use hmac::{digest::KeyInit, Hmac, Mac};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex as StateLock, Weak};
use tokio::sync::Mutex;
use tracing::warn;
use uuid::Uuid;

/// Internal queue item carrying the data needed to embed and persist a note.
struct PendingItem {
    agent_id: String,
    path: String,
    body: String,
}

#[derive(Clone)]
pub(crate) struct ActiveEmbeddingProvider {
    pub(crate) embedder: Arc<dyn EmbeddingProvider>,
    pub(crate) config: Option<Arc<EmbeddingProviderConfig>>,
}

struct Resources {
    saved: ResourceSet,
    runtime: ResourceSet,
    vault: Weak<SharedTokenManager>,
    digest_key: Uuid,
}

impl Resources {
    fn digest(&self, secret: Option<&str>) -> [u8; 32] {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(self.digest_key.as_bytes()).expect("valid HMAC key");
        mac.update(secret.unwrap_or_default().as_bytes());
        mac.finalize().into_bytes().into()
    }
}

struct SavedEntry {
    config: EmbeddingProviderConfig,
    credential: [u8; 32],
    revision: Uuid,
    lease: Option<ResourceLease>,
}

impl SavedEntry {
    fn matches(&self, other: &EmbeddingProviderConfig, credential: &[u8; 32]) -> bool {
        let old = &self.config;
        old.preset == other.preset
            && old.name == other.name
            && old.models == other.models
            && old.api_base == other.api_base
            && old.dimensions == other.dimensions
            && old.batch_size == other.batch_size
            && old.timeout_ms == other.timeout_ms
            && old.max_input_chars == other.max_input_chars
            && old.enabled == other.enabled
            && old.verified == other.verified
            && self.credential == *credential
    }
}

struct Live {
    snapshot: ActiveEmbeddingProvider,
    // Cached transports hold only a weak reference to this exact activation.
    admission: Arc<Option<ResourceLease>>,
}

struct State {
    settings: EmbeddingSettings,
    saved: HashMap<String, SavedEntry>,
    live: Option<Live>,
    stop: Option<tokio::sync::watch::Receiver<bool>>,
}

/// Manages embedding provider lifecycle. All writers use the same source lock.
pub struct EmbeddingManager {
    state: StateLock<State>,
    resources: Option<Resources>,
    /// Pending notes awaiting asynchronous embedding.
    ///
    /// Producers push via `push_pending`; the ingest tail drains via
    /// `flush_pending`. NOTE (known gap, do not treat as wired): the
    /// background dream stages write notes without calling `push_pending`, so
    /// notes they create/update are NOT queued here — their vectors stay stale
    /// until a manual `memory.reembed` migration. Wiring the dream tails is a
    /// real follow-up; this comment previously claimed the queue was
    /// "background-drained (B5.2)", which was never true.
    pending: Mutex<Vec<PendingItem>>,
}

impl EmbeddingManager {
    /// Create a new `EmbeddingManager` from settings
    #[must_use]
    pub fn new(settings: EmbeddingSettings) -> Self {
        Self {
            state: StateLock::new(State {
                settings,
                saved: HashMap::new(),
                live: None,
                stop: None,
            }),
            resources: None,
            pending: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn mounted(
        settings: EmbeddingSettings,
        facade: Arc<ZahirFacade>,
        vault: &Arc<SharedTokenManager>,
    ) -> Result<Arc<Self>, AlephError> {
        let mut manager = Self::new(settings);
        manager.resources = Some(Resources {
            saved: ResourceSet::new(
                facade.clone(),
                "aleph/embedding/providers",
                "aleph.embedding.provider.v1",
            ),
            runtime: ResourceSet::new(
                facade,
                "aleph/embedding/runtime",
                "aleph.embedding.runtime.v1",
            ),
            vault: Arc::downgrade(vault),
            digest_key: Uuid::new_v4(),
        });
        let manager = Arc::new(manager);
        vault.bind_embedding(&manager)?;
        manager.publish_saved(&mut manager.state(), false)?;
        Ok(manager)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn validate(settings: &EmbeddingSettings) -> Result<(), AlephError> {
        let mut names = HashSet::new();
        if settings
            .providers
            .iter()
            .any(|p| p.id.trim().is_empty() || !names.insert(&p.id))
        {
            return Err(AlephError::config(
                "Invalid or duplicate embedding provider identity",
            ));
        }
        Ok(())
    }

    fn publish_saved(&self, state: &mut State, retire: bool) -> Result<(), AlephError> {
        Self::validate(&state.settings)?;
        let Some(resources) = &self.resources else {
            if retire {
                state.live = None;
            }
            return Ok(());
        };
        let vault = resources
            .vault
            .upgrade()
            .ok_or_else(|| AlephError::config("Embedding vault closed"))?;
        let mut candidate = HashMap::new();
        let mut specs = Vec::new();
        vault.with_secret_reader(|read| -> Result<(), AlephError> {
            for provider in &state.settings.providers {
                let secret = read(&format!("embed:{}", provider.id))
                    .map_err(|_| AlephError::config("Embedding credential unavailable"))?;
                let key = secret
                    .as_ref()
                    .map(|s| s.expose())
                    .or(provider.api_key.as_deref());
                let credential = resources.digest(key);
                let revision = state
                    .saved
                    .get(&provider.id)
                    .filter(|old| old.matches(provider, &credential))
                    .map_or_else(Uuid::new_v4, |old| old.revision);
                let mut config = provider.clone();
                config.api_key = None;
                let status = serde_json::json!({
                    "preset": provider.preset,
                    "enabled": provider.enabled,
                    "verified": provider.verified,
                });
                specs.push(ResourceSpec::new(provider.id.clone(), revision, status));
                candidate.insert(
                    provider.id.clone(),
                    SavedEntry {
                        config,
                        credential,
                        revision,
                        lease: None,
                    },
                );
            }
            Ok(())
        })?;
        resources
            .saved
            .publish_retiring(specs, retire.then_some(&resources.runtime), |leases| {
                if retire {
                    state.live = None;
                }
                for (id, entry) in &mut candidate {
                    entry.lease = Some(leases[id].clone());
                }
                state.saved = candidate;
            })
            .map_err(|_| AlephError::config("Embedding configuration publication failed"))
    }

    fn retire(&self, state: &mut State) {
        if let Some(live) = state.live.take() {
            if let Some(resources) = &self.resources {
                resources
                    .runtime
                    .revoke(live.snapshot.embedder.provider_id());
            }
        }
    }

    pub(crate) fn stop(&self) {
        self.retire(&mut self.state());
    }

    pub(crate) fn reconcile(&self, settings: &EmbeddingSettings) -> Result<(), AlephError> {
        let mut state = self.state();
        // Persistence has committed. A later publication error must not restore authority.
        let retire = state.live.as_ref().is_some_and(|live| {
            !settings
                .providers
                .iter()
                .any(|p| p.enabled && p.id == live.snapshot.embedder.provider_id())
        });
        state.settings = settings.clone();
        let result = self.publish_saved(&mut state, retire);
        if retire && result.is_err() {
            self.retire(&mut state);
        }
        if let (Err(_), Some(resources)) = (&result, &self.resources) {
            state.saved.retain(|id, old| {
                if settings
                    .providers
                    .iter()
                    .any(|p| p.id == *id && (p.enabled || !old.config.enabled))
                {
                    return true;
                }
                resources.saved.revoke(id);
                false
            });
        }
        result
    }

    pub(crate) fn secret_changed(&self, id: &str, removed: bool) -> Result<(), AlephError> {
        let mut state = self.state();
        let retire = removed
            && state
                .live
                .as_ref()
                .is_some_and(|l| l.snapshot.embedder.provider_id() == id);
        if !state.settings.providers.iter().any(|p| p.id == id) {
            if retire {
                self.retire(&mut state);
            }
            return Ok(());
        }
        let result = self.publish_saved(&mut state, retire);
        if retire && result.is_err() {
            self.retire(&mut state);
        }
        if let (Err(_), Some(resources)) = (&result, &self.resources) {
            resources.saved.revoke(id);
            state.saved.remove(id);
        }
        result
    }

    fn hydrated(
        &self,
        state: &State,
        provider: &EmbeddingProviderConfig,
    ) -> Result<EmbeddingProviderConfig, AlephError> {
        let mut config = provider.clone();
        if let Some(resources) = &self.resources {
            let entry = state
                .saved
                .get(&config.id)
                .filter(|entry| entry.config.enabled)
                .ok_or_else(|| AlephError::config("Embedding provider unavailable"))?;
            entry
                .lease
                .as_ref()
                .ok_or_else(|| AlephError::config("Embedding provider unavailable"))?
                .admit()?;
            let vault = resources
                .vault
                .upgrade()
                .ok_or_else(|| AlephError::config("Embedding vault closed"))?;
            if let Some(secret) = vault
                .get_secret(&format!("embed:{}", config.id))
                .map_err(|_| AlephError::config("Embedding credential unavailable"))?
            {
                config.api_key = Some(secret.expose().to_owned());
            }
            if !entry.matches(&config, &resources.digest(config.api_key.as_deref())) {
                return Err(AlephError::config("Embedding configuration has changed"));
            }
        }
        Ok(config)
    }

    fn install(
        &self,
        state: &mut State,
        config: EmbeddingProviderConfig,
        provider: RemoteEmbeddingProvider,
    ) -> Result<(), AlephError> {
        let id = config.id.clone();
        let stop = state.stop.clone();
        if stop.as_ref().is_some_and(|signal| *signal.borrow()) {
            return Err(AlephError::config("Embedding runtime stopped"));
        }
        let commit = |lease| {
            let admission = Arc::new(lease);
            let weak = Arc::downgrade(&admission);
            let embedder = provider.with_admission(move || {
                if stop.as_ref().is_some_and(|signal| *signal.borrow()) {
                    return Err(AlephError::config("Embedding runtime stopped"));
                }
                let current: Arc<Option<ResourceLease>> = weak
                    .upgrade()
                    .ok_or_else(|| AlephError::config("Embedding runtime retired"))?;
                current
                    .as_ref()
                    .as_ref()
                    .map(ResourceLease::begin)
                    .transpose()
            });
            state.live = Some(Live {
                snapshot: ActiveEmbeddingProvider {
                    embedder: Arc::new(embedder),
                    config: Some(Arc::new(config)),
                },
                admission,
            });
        };
        if let Some(resources) = &self.resources {
            let spec = ResourceSpec::new(
                id.clone(),
                Uuid::new_v4(),
                serde_json::json!({"active": true}),
            );
            resources
                .runtime
                .publish(vec![spec], |leases| commit(Some(leases[&id].clone())))
                .map_err(|_| AlephError::config("Embedding runtime publication failed"))?;
        } else {
            commit(None);
        }
        Ok(())
    }

    /// Activate only a concrete, successfully constructed transport.
    pub(crate) fn start(
        &self,
        settings: &EmbeddingSettings,
        stop: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), AlephError> {
        self.reconcile(settings)?;
        let mut state = self.state();
        state.stop = Some(stop);
        self.activate(&mut state)
    }

    pub async fn init(&self) -> Result<(), AlephError> {
        self.activate(&mut self.state())
    }

    fn activate(&self, state: &mut State) -> Result<(), AlephError> {
        let Some(desired) = resolve(&state.settings).effective else {
            self.retire(state);
            return Ok(());
        };
        let config = self.hydrated(state, desired)?;
        match RemoteEmbeddingProvider::from_config(&config) {
            Ok(provider) => self.install(state, config, provider),
            Err(_) if state.live.is_none() => {
                warn!("Embedding provider unavailable, using keyword search");
                Ok(())
            }
            Err(_) => Err(AlephError::config(
                "Invalid embedding runtime configuration",
            )),
        }
    }

    pub async fn get_active_provider(&self) -> Option<Arc<dyn EmbeddingProvider>> {
        self.active_snapshot().await.map(|active| active.embedder)
    }

    pub(crate) async fn active_snapshot(&self) -> Option<ActiveEmbeddingProvider> {
        let state = self.state();
        if state.stop.as_ref().is_some_and(|signal| *signal.borrow()) {
            return None;
        }
        let live = state.live.as_ref()?;
        if let Some(lease) = live.admission.as_ref() {
            lease.admit().ok()?;
        }
        Some(live.snapshot.clone())
    }

    /// Get the active provider or return an error.
    pub async fn require_active_provider(&self) -> Result<Arc<dyn EmbeddingProvider>, AlephError> {
        self.get_active_provider().await.ok_or_else(|| {
            AlephError::config("No active embedding provider configured. Please configure one in Settings > Embedding Providers.".to_string())
        })
    }

    /// Switch the active provider.
    ///
    /// Multi-dimension vector columns (`vec_768`, `vec_1024`, `vec_1536`) allow
    /// different providers to coexist — no need to clear the vector store.
    pub async fn switch_provider(&self, new_id: &str) -> Result<(), AlephError> {
        let mut state = self.state();
        let desired = state
            .settings
            .providers
            .iter()
            .find(|p| p.id == new_id && p.enabled)
            .ok_or_else(|| AlephError::config("Embedding provider missing or disabled"))?;
        let config = self.hydrated(&state, desired)?;
        let provider = RemoteEmbeddingProvider::from_config(&config)?;
        self.install(&mut state, config, provider)?;
        state.settings.active_provider_id = new_id.to_owned();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn saved_lease(&self, id: &str) -> Result<ResourceLease, AlephError> {
        self.state()
            .saved
            .get(id)
            .filter(|entry| entry.config.enabled)
            .and_then(|entry| entry.lease.clone())
            .ok_or_else(|| AlephError::config("Embedding provider unavailable"))
    }

    /// Pin both the effective credential and its lease before releasing the source lock.
    pub(crate) fn probe_target(
        &self,
        provider_id: &str,
    ) -> Result<(EmbeddingProviderConfig, Option<ResourceLease>), AlephError> {
        let state = self.state();
        let provider = state
            .settings
            .providers
            .iter()
            .find(|p| p.id == provider_id && p.enabled)
            .ok_or_else(|| AlephError::config("Embedding provider missing or disabled"))?;
        let config = self.hydrated(&state, provider)?;
        let lease = state
            .saved
            .get(provider_id)
            .and_then(|entry| entry.lease.clone());
        Ok((config, lease))
    }

    /// Test a specific provider's connectivity
    pub async fn test_provider(&self, provider_id: &str) -> Result<(), AlephError> {
        let (config, lease) = self.probe_target(provider_id)?;
        let mut provider = RemoteEmbeddingProvider::from_config(&config)?;
        if let Some(lease) = lease {
            provider = provider.with_admission(move || lease.begin().map(Some));
        }
        provider.test_connection().await
    }

    /// Test a provider config without it being saved (for "test connection" button)
    pub async fn test_config(config: &EmbeddingProviderConfig) -> Result<(), AlephError> {
        let provider = RemoteEmbeddingProvider::from_config(config)?;
        provider.test_connection().await
    }

    /// Update the internal settings (called after config save)
    pub async fn update_settings(&self, settings: EmbeddingSettings) {
        if self.reconcile(&settings).is_err() {
            warn!("Could not publish saved embedding settings");
        }
    }

    /// Get a snapshot of current settings
    pub async fn get_settings(&self) -> EmbeddingSettings {
        // rust-doctor-disable-next-line excessive-clone
        self.state().settings.clone()
    }

    /// Enqueue a note for asynchronous embedding.
    ///
    /// Cheap — only the body text is copied. Actual `embed_batch` +
    /// `upsert_embedding` happens on the next `flush_pending` call.
    /// Producers (ingest tail, dream stage tails) are wired in B5.2.
    pub async fn push_pending(&self, agent_id: &str, path: &str, body: &str) {
        let mut q = self.pending.lock().await;
        q.push(PendingItem {
            agent_id: agent_id.to_string(),
            path: path.to_string(),
            body: body.to_string(),
        });
    }

    /// Current depth of the pending queue. Mostly for tests and observability.
    pub async fn pending_len(&self) -> usize {
        self.pending.lock().await.len()
    }

    /// Drain up to `batch_size` items from the queue, embed them via the
    /// active provider, and upsert each vector via `store.upsert_embedding`.
    /// Returns the number of items successfully written.
    ///
    /// Behaviour on degraded paths:
    /// - No active provider: drained items are pushed back to the front of
    ///   the queue (preserving order) and `Ok(0)` is returned.
    /// - `embed_batch` error: drained items are dropped (logged at warn).
    ///   The next `reembed_all` migration will rebuild their vectors.
    /// - Per-row `upsert_embedding` error: that single item is skipped
    ///   (logged at warn); successful peers are still counted.
    pub async fn flush_pending<S>(&self, store: &S, batch_size: usize) -> Result<usize, AlephError>
    where
        S: crate::memory::notes::store::NoteStore + ?Sized + Send + Sync,
    {
        // 1. Drain up to batch_size items, releasing the lock immediately.
        let drained: Vec<PendingItem> = {
            let mut q = self.pending.lock().await;
            let take = q.len().min(batch_size);
            q.drain(..take).collect()
        };
        if drained.is_empty() {
            return Ok(0);
        }

        // 2. Look up the active provider — if none, requeue and return 0.
        let provider = match self.get_active_provider().await {
            Some(p) => p,
            None => {
                let requeued = drained.len();
                let mut q = self.pending.lock().await;
                // Re-prepend so order is preserved (drained items came from
                // the front of the queue).
                let mut combined = drained;
                combined.append(&mut *q);
                *q = combined;
                tracing::debug!(
                    requeued,
                    "flush_pending: no active provider — requeued items"
                );
                return Ok(0);
            }
        };

        // 3. Embed in one batch.
        let texts: Vec<&str> = drained.iter().map(|p| p.body.as_str()).collect();
        let vectors = match provider.embed_batch(&texts).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(
                    batch = drained.len(),
                    error = %e,
                    "flush_pending: embed_batch failed; dropped from queue (reembed_all will catch up)"
                );
                return Ok(0);
            }
        };

        // 4. Persist each vector.
        let dim = provider.dimensions() as u32;
        let mut written = 0;
        for (item, vec) in drained.iter().zip(vectors.iter()) {
            // `body` carries the full on-disk note text (see the producer in
            // `ingest::batch`), so hashing it yields the same value the note
            // index stores as `content_hash` — which is what makes the vector's
            // recorded provenance comparable to the note's current version.
            let embedded_hash = crate::memory::notes::indexer::sha2_hash(&item.body);
            if let Err(e) = store
                .upsert_embedding(&item.path, &item.agent_id, vec, dim, &embedded_hash)
                .await
            {
                tracing::warn!(
                    path = %item.path,
                    error = %e,
                    "flush_pending: upsert_embedding failed; skipping"
                );
                continue;
            }
            written += 1;
        }
        Ok(written)
    }

    /// Test-only: install a provider directly as the active one, bypassing
    /// `init()` + remote config. Used by `tests_pending` to seat a Mock
    /// provider so `flush_pending` can be exercised end-to-end.
    #[cfg(test)]
    pub(crate) async fn install_provider_for_test(&self, provider: Arc<dyn EmbeddingProvider>) {
        self.state().live = Some(Live {
            snapshot: ActiveEmbeddingProvider {
                embedder: provider,
                config: None,
            },
            admission: Arc::new(None),
        });
    }
}

#[cfg(test)]
mod tests_pending {
    use super::*;
    use crate::memory::embedding_provider::tests::MockEmbeddingProvider;
    use crate::memory::notes::store::NoteStore;
    use crate::memory::store::SqliteMemoryBackend;

    fn make_store() -> (tempfile::TempDir, Arc<SqliteMemoryBackend>) {
        let (scratch, path) = crate::utils::scratch::scratch_root();
        (scratch, Arc::new(SqliteMemoryBackend::new(&path).unwrap()))
    }

    #[tokio::test]
    async fn pending_queue_push_and_len() {
        let mgr = EmbeddingManager::new(EmbeddingSettings::default());
        assert_eq!(mgr.pending_len().await, 0);
        mgr.push_pending("default", "preference/a", "body a").await;
        mgr.push_pending("default", "preference/b", "body b").await;
        assert_eq!(mgr.pending_len().await, 2);
    }

    #[tokio::test]
    async fn flush_pending_with_no_provider_requeues() {
        let mgr = EmbeddingManager::new(EmbeddingSettings::default());
        // Note: no init(), no install_provider_for_test — active_provider is None.
        mgr.push_pending("default", "preference/a", "body a").await;
        let (_scratch, store) = make_store();
        let flushed = mgr.flush_pending(store.as_ref(), 64).await.unwrap();
        assert_eq!(flushed, 0);
        assert_eq!(
            mgr.pending_len().await,
            1,
            "items must be requeued when no provider"
        );
    }

    #[tokio::test]
    async fn flush_pending_writes_vectors() {
        let mgr = EmbeddingManager::new(EmbeddingSettings::default());
        let mock: Arc<dyn EmbeddingProvider> =
            Arc::new(MockEmbeddingProvider::new(1024, "mock-1024"));
        mgr.install_provider_for_test(mock).await;

        let (_scratch, store) = make_store();
        mgr.push_pending("default", "preference/a", "body a").await;
        mgr.push_pending("default", "preference/b", "body b").await;
        assert_eq!(mgr.pending_len().await, 2);

        let flushed = mgr.flush_pending(store.as_ref(), 64).await.unwrap();
        assert_eq!(flushed, 2);
        assert_eq!(mgr.pending_len().await, 0);

        let v_a = store
            .get_embedding("preference/a", "default", 1024)
            .await
            .unwrap();
        let v_b = store
            .get_embedding("preference/b", "default", 1024)
            .await
            .unwrap();
        assert!(v_a.is_some(), "preference/a vector should be persisted");
        assert!(v_b.is_some(), "preference/b vector should be persisted");
    }
}
