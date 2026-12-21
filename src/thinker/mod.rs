//! Thinker - Prompt construction, identity, and provider registry
//!
//! This module provides:
//! - Prompt building (system prompts via layered pipeline)
//! - Identity resolution (soul, workspace files)
//! - Provider registry (model routing at the registry level)
//! - Security context and interaction paradigms

pub mod context;
pub mod identity_files;
pub mod identity_profile;
pub mod interaction;
pub mod layers;
pub mod memory_context_provider;
pub mod nudges;
pub mod project_instructions;
pub mod prompt_budget;
pub mod prompt_builder;
/// Cross-layer contract guards (reachability, byte ratchet, no duplicate
/// sentences). Test-only — see the module docs for why these live outside any
/// single layer's own tests.
#[cfg(test)]
mod prompt_contract;
pub mod prompt_layer;
pub mod prompt_mode;
pub mod prompt_pipeline;
pub mod prompt_sanitizer;
pub mod prompt_size_registry;
pub mod protocol_tokens;
pub mod runtime_context;
pub mod security_context;
pub mod soul;
pub mod soul_archetypes;
pub(crate) mod xml_util;

use crate::sync_primitives::Arc;

pub use context::{ContextAggregator, TurnEnvelope};
pub use interaction::{
    Capability, InteractionConstraints, InteractionManifest, InteractionParadigm,
};
pub use memory_context_provider::{MemoryContextConfig, MemoryContextProvider};
pub use prompt_budget::TokenBudget;
pub use prompt_builder::{PromptBuilder, PromptConfig};
pub use prompt_layer::{LayerInput, PromptLayer};
pub use soul::{SoulManifest, SoulVoice};

use crate::providers::AiProvider;

/// Provider registry for model routing.
///
/// Name → provider lookup and nothing more. It deliberately carries **no health
/// state**: a second breaker used to live here, predicting a candidate before
/// each request, and it decided no dial — the one that gates dialing is
/// `FailoverProvider`'s, fed by the walk that actually reaches the wire.
pub trait ProviderRegistry: Send + Sync {
    /// Get provider for a specific model
    fn get(&self, model: &str) -> Option<Arc<dyn AiProvider>>;

    /// Get default provider
    fn default_provider(&self) -> Arc<dyn AiProvider>;

    /// List all registered provider names
    fn list_providers(&self) -> Vec<String> {
        vec![]
    }
}

/// Simple provider registry with single provider
pub struct SingleProviderRegistry {
    provider: Arc<dyn AiProvider>,
}

impl SingleProviderRegistry {
    pub fn new(provider: Arc<dyn AiProvider>) -> Self {
        Self { provider }
    }
}

impl ProviderRegistry for SingleProviderRegistry {
    fn get(&self, _model: &str) -> Option<Arc<dyn AiProvider>> {
        Some(self.provider.clone())
    }

    fn default_provider(&self) -> Arc<dyn AiProvider> {
        self.provider.clone()
    }
}

/// Provider registry that supports runtime hot-swapping.
///
/// When the user switches the default provider via the Panel,
/// the new provider is atomically swapped in without restarting the server.
pub struct SwappableProviderRegistry {
    provider: crate::sync_primitives::RwLock<Arc<dyn AiProvider>>,
}

impl SwappableProviderRegistry {
    pub fn new(provider: Arc<dyn AiProvider>) -> Self {
        Self {
            provider: crate::sync_primitives::RwLock::new(provider),
        }
    }

    /// Atomically swap the underlying provider.
    pub fn swap(&self, new_provider: Arc<dyn AiProvider>) {
        let mut guard = self.provider.write().unwrap_or_else(|e| e.into_inner());
        *guard = new_provider;
    }
}

impl ProviderRegistry for SwappableProviderRegistry {
    fn get(&self, _model: &str) -> Option<Arc<dyn AiProvider>> {
        Some(
            self.provider
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }

    fn default_provider(&self) -> Arc<dyn AiProvider> {
        self.provider
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod swappable_registry_tests {
    use super::*;

    struct TaggedProvider {
        tag: String,
    }
    impl AiProvider for TaggedProvider {
        fn process(
            &self,
            _payload: crate::providers::adapter::RequestPayload<'_>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                Ok(crate::providers::adapter::ProviderResponse::text_only(
                    String::new(),
                ))
            })
        }
        fn name(&self) -> &str {
            &self.tag
        }
        fn color(&self) -> &str {
            "#000"
        }
    }

    #[test]
    fn test_swappable_registry_returns_initial_provider() {
        let provider = Arc::new(TaggedProvider {
            tag: "initial".into(),
        });
        let registry = SwappableProviderRegistry::new(provider);

        assert_eq!(registry.default_provider().name(), "initial");
    }

    #[test]
    fn test_swappable_registry_swap_changes_provider() {
        let p1 = Arc::new(TaggedProvider {
            tag: "provider-a".into(),
        });
        let p2: Arc<dyn AiProvider> = Arc::new(TaggedProvider {
            tag: "provider-b".into(),
        });

        let registry = SwappableProviderRegistry::new(p1);
        assert_eq!(registry.default_provider().name(), "provider-a");

        registry.swap(p2);
        assert_eq!(registry.default_provider().name(), "provider-b");

        // get() should also return the swapped provider
        assert_eq!(registry.get("any-model").unwrap().name(), "provider-b");
    }
}

mod llm_binding;
use crate::capability::resource_set::{ResourceSet, ResourceSpec};
use crate::capability::zahir_facade::ZahirFacade;
use crate::error::{AlephError, Result};
pub(crate) use llm_binding::ProviderAdmission;
use std::collections::HashMap;

#[derive(Clone)]
pub(crate) struct ProviderBinding {
    pub(crate) provider: Arc<dyn AiProvider>,
    pub(crate) revision: uuid::Uuid,
    admission: Arc<ProviderAdmission>,
}

impl ProviderBinding {
    fn new(provider: Arc<dyn AiProvider>) -> Result<Self> {
        let admission = Arc::new(ProviderAdmission::default());
        Ok(Self {
            provider: admission.bind(provider)?,
            revision: uuid::Uuid::new_v4(),
            admission,
        })
    }

    fn matches(&self, provider: &Arc<dyn AiProvider>, purpose: bool) -> bool {
        if Arc::ptr_eq(&self.provider, provider) {
            return true;
        }
        if let Some((old, new)) = self
            .provider
            .as_http_provider()
            .zip(provider.as_http_provider())
        {
            return old.same_effective_input(new, purpose);
        }
        if let Some((old, new)) = self
            .provider
            .as_ollama_provider()
            .zip(provider.as_ollama_provider())
        {
            return old.name() == new.name()
                && crate::providers::HttpProvider::same_config(&old.config, &new.config, purpose);
        }
        false
    }
}

#[derive(Clone, Default)]
struct RegistryState {
    providers: HashMap<String, ProviderBinding>,
    /// Insertion order of provider names, used for fallback when default is removed.
    provider_order: Vec<String>,
    default_name: String,
    // The assembled chain owns its mount across withdrawal and re-login.
    credential_mount: Option<(String, std::sync::Weak<crate::providers::CredentialMount>)>,
}

impl RegistryState {
    fn default_without(&self, name: &str) -> Option<String> {
        if self.default_name != name && self.providers.contains_key(&self.default_name) {
            return Some(self.default_name.clone());
        }
        self.provider_order.iter().find(|key| *key != name).cloned()
    }

    fn remove(&mut self, name: &str) -> Option<ProviderBinding> {
        let binding = self.providers.remove(name)?;
        self.provider_order.retain(|n| n != name);
        if self.default_name == name {
            self.default_name = self.default_without(name).unwrap_or_default();
        }
        Some(binding)
    }
}

/// Serialise source writers separately from readers and the Zahir commit lock.
pub struct MultiProviderRegistry {
    state: crate::sync_primitives::RwLock<RegistryState>,
    source: std::sync::Mutex<Option<ResourceSet>>,
    closed: tokio_util::sync::CancellationToken,
}

impl MultiProviderRegistry {
    /// Standalone callers own a private authority. The server shares its facade.
    pub fn new(name: String, provider: Arc<dyn AiProvider>) -> Self {
        let facade = ZahirFacade::new(
            Default::default(),
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        );
        Self::with_zahir(facade, name.clone(), vec![(name, provider)])
            .expect("initial provider must be a fresh, valid transport")
    }

    pub fn with_zahir(
        facade: Arc<ZahirFacade>,
        default_name: String,
        providers: Vec<(String, Arc<dyn AiProvider>)>,
    ) -> Result<Self> {
        let mut next = RegistryState {
            default_name,
            ..Default::default()
        };
        for (name, provider) in providers {
            if next
                .providers
                .insert(name.clone(), ProviderBinding::new(provider)?)
                .is_some()
            {
                return Err(AlephError::provider("Duplicate provider name"));
            }
            next.provider_order.push(name);
        }
        if !(next.providers.is_empty() && next.default_name.is_empty())
            && !next.providers.contains_key(&next.default_name)
        {
            return Err(AlephError::provider("Missing initial default provider"));
        }
        let source = ResourceSet::new(facade, "aleph/llm/providers", "aleph.llm.provider.v1");
        let registry = Self {
            state: Default::default(),
            source: std::sync::Mutex::new(None),
            closed: tokio_util::sync::CancellationToken::new(),
        };
        registry.publish(&source, next, || {})?;
        *registry.source.lock().unwrap_or_else(|e| e.into_inner()) = Some(source);
        Ok(registry)
    }

    fn publish(
        &self,
        source: &ResourceSet,
        mut next: RegistryState,
        on_commit: impl FnOnce(),
    ) -> Result<()> {
        let specs = next
            .providers
            .iter()
            .map(|(name, binding)| {
                ResourceSpec::new(
                    name.clone(),
                    binding.revision,
                    serde_json::json!({"state": "ready"}),
                )
            })
            .collect();
        source
            .publish(specs, |leases| {
                for (name, binding) in &next.providers {
                    binding.admission.install(&leases[name]);
                }
                let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
                std::mem::swap(&mut *state, &mut next);
                on_commit();
            })
            .map_err(|_| AlephError::provider("Provider publication failed"))
    }

    pub fn register(&self, name: String, provider: Arc<dyn AiProvider>) {
        if self.install(name, provider, false, None).is_err() {
            tracing::error!("Provider registration failed");
        }
    }

    /// Associate the host's renewable route with this registry only. All future
    /// installs update the mount at the same commit point as the registration.
    pub(crate) fn attach_credential_mount(
        &self,
        name: &str,
        mount: &Arc<crate::providers::CredentialMount>,
    ) {
        let writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        if writer.is_some() {
            let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
            state.credential_mount = Some((name.into(), Arc::downgrade(mount)));
        }
    }

    /// Install an already prepared transport. Promotion alone preserves its identity.
    pub(crate) fn install(
        &self,
        name: String,
        provider: Arc<dyn AiProvider>,
        promote: bool,
        expected: Option<uuid::Uuid>,
    ) -> Result<Arc<dyn AiProvider>> {
        let writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        let source = writer
            .as_ref()
            .ok_or_else(|| AlephError::provider("Provider registry closed"))?;
        let mut next = self.state.read().unwrap_or_else(|e| e.into_inner()).clone();
        let previous = next.providers.get(&name);
        if expected.is_some_and(|revision| previous.map(|p| p.revision) != Some(revision)) {
            return Err(AlephError::provider("Stale provider renewal"));
        }
        if let Some(retained) = previous.filter(|p| p.matches(&provider, false)) {
            if promote && next.default_name != name {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .default_name = name;
            }
            return Ok(retained.provider.clone());
        }
        let binding = ProviderBinding::new(provider)?;
        let installed = binding.provider.clone();
        if previous.is_none() {
            next.provider_order.push(name.clone());
        }
        if promote || next.providers.is_empty() {
            next.default_name = name.clone();
        }
        let mount = next
            .credential_mount
            .as_ref()
            .filter(|(key, _)| key == &name)
            .and_then(|(_, mount)| mount.upgrade());
        next.providers.insert(name, binding);
        self.publish(source, next, || {
            if let Some(mount) = mount {
                mount.replace(installed.clone());
            }
        })?;
        Ok(installed)
    }

    pub fn default_name(&self) -> Option<String> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state
            .providers
            .contains_key(&state.default_name)
            .then(|| state.default_name.clone())
    }

    pub(crate) fn default_after_removal(&self, name: &str) -> Option<String> {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .default_without(name)
    }

    pub(crate) fn is_default(&self, name: &str) -> bool {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .default_name
            == name
    }

    pub(crate) fn check_removal(&self, name: &str) -> Result<()> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        if state.providers.len() == 1 && state.providers.contains_key(name) {
            return Err(AlephError::provider("Cannot remove the last provider"));
        }
        Ok(())
    }

    pub fn remove(&self, name: &str) -> Result<Option<Arc<dyn AiProvider>>> {
        let writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        let source = writer
            .as_ref()
            .ok_or_else(|| AlephError::provider("Provider registry closed"))?;
        self.check_removal(name)?;
        let mut next = self.state.read().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(removed) = next.remove(name) else {
            return Ok(None);
        };
        self.publish(source, next, || {})?;
        Ok(Some(removed.provider))
    }

    /// A committed removal or credential change cannot wait for a successful reload.
    pub(crate) fn revoke(&self, name: &str, expected: uuid::Uuid) {
        let writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(source) = writer.as_ref() {
            if self
                .provider_binding(name)
                .is_some_and(|binding| binding.revision == expected)
            {
                source.revoke(name);
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(name);
            }
        }
    }

    /// A persisted config can revoke several identities together. Retain all
    /// other leases and select the fallback from the surviving insertion order.
    pub(crate) fn withdraw_matching(&self, revoked: impl Fn(&str) -> bool) -> Result<()> {
        let writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        let Some(source) = writer.as_ref() else {
            return Ok(()); // Already closed and withdrawn.
        };
        let mut next = self.state.read().unwrap_or_else(|e| e.into_inner()).clone();
        let removed: Vec<_> = next
            .providers
            .keys()
            .filter(|name| revoked(name))
            .cloned()
            .collect();
        if removed.is_empty() {
            return Ok(());
        }
        for name in &removed {
            next.remove(name);
        }
        self.publish(source, next, || {}).inspect_err(|_| {
            // The save is authoritative even when a retained lease went stale.
            for name in removed {
                source.revoke(&name);
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&name);
            }
        })
    }

    pub(crate) fn withdraw(&self, name: &str) {
        if let Some(binding) = self.provider_binding(name) {
            self.revoke(name, binding.revision);
        }
    }

    /// Config or credentials have committed independently. Fail closed on a stale source.
    pub(crate) fn install_committed(
        &self,
        name: &str,
        provider: Arc<dyn AiProvider>,
        promote: bool,
    ) -> Result<()> {
        let previous = self.provider_binding(name);
        self.install(name.into(), provider, promote, None)
            .map(|_| ())
            .inspect_err(|_| {
                if let Some(binding) = previous {
                    self.revoke(name, binding.revision);
                }
            })
    }

    pub(crate) async fn closed(&self) {
        self.closed.cancelled().await;
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.is_cancelled()
    }

    pub fn close(&self) {
        let mut writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        self.closed.cancel();
        drop(writer.take());
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = RegistryState::default();
    }

    pub fn set_default(&self, name: &str) -> crate::error::Result<()> {
        let _writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if !state.providers.contains_key(name) {
            return Err(crate::error::AlephError::provider(format!(
                "Provider '{name}' not found in registry"
            )));
        }
        state.default_name = name.to_string();
        Ok(())
    }

    /// Snapshot the exact provider and the revision of its active registration.
    pub(crate) fn provider_binding(&self, name: &str) -> Option<ProviderBinding> {
        let state = self.state.read().unwrap_or_else(|error| error.into_inner());
        state.providers.get(name).cloned()
    }

    /// List all registered provider names (inherent method for direct access)
    pub fn list_providers(&self) -> Vec<String> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = state.providers.keys().cloned().collect();
        names.sort();
        names
    }
}

impl ProviderRegistry for MultiProviderRegistry {
    fn get(&self, model_key: &str) -> Option<Arc<dyn AiProvider>> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        // Try "provider/model" format
        if let Some(provider_name) = model_key.split('/').next() {
            if let Some(binding) = state.providers.get(provider_name) {
                return Some(binding.provider.clone());
            }
        }
        // Try model name → preset resolution
        if let Some(provider_name) = crate::providers::resolve_provider_from_model(model_key) {
            if let Some(binding) = state.providers.get(&provider_name) {
                return Some(binding.provider.clone());
            }
        }
        None
    }

    fn default_provider(&self) -> Arc<dyn AiProvider> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        state
            .providers
            .get(&state.default_name)
            .or_else(|| {
                // Deterministic fallback: pick the lexicographically smallest key
                state
                    .providers
                    .keys()
                    .min()
                    .and_then(|k| state.providers.get(k))
            })
            .map(|binding| binding.provider.clone())
            .unwrap_or_else(|| Arc::new(DummyProvider))
    }

    fn list_providers(&self) -> Vec<String> {
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = state.providers.keys().cloned().collect();
        names.sort();
        names
    }
}

/// Live default-provider resolution: each `current()` call reads through the
/// registry's `RwLock`, so UI-driven `set_default()` swaps are visible on the
/// very next harness dispatch turn (no restart needed).
impl crate::providers::DefaultProviderHandle for MultiProviderRegistry {
    fn lock_routes(&self) -> Option<Box<dyn crate::providers::default_handle::RouteGuard + '_>> {
        // All publications and default changes take this writer first. Never
        // hold the state lock across I/O or recursively acquire its read side.
        let writer = self.source.lock().unwrap_or_else(|e| e.into_inner());
        writer.as_ref()?;
        Some(Box::new(writer))
    }

    fn current(&self) -> crate::sync_primitives::Arc<dyn crate::providers::AiProvider> {
        <Self as ProviderRegistry>::default_provider(self)
    }

    /// Live snapshot of every registered provider name, so an auto-derived
    /// failover chain reflects runtime `register`/`remove` without a restart.
    fn provider_names(&self) -> Vec<String> {
        self.list_providers()
    }

    fn bind_transport(
        &self,
        name: &str,
        provider: Arc<dyn AiProvider>,
    ) -> Option<Arc<dyn AiProvider>> {
        let binding = self.provider_binding(name)?;
        if !binding.matches(&provider, true) {
            // A custom transport has no comparable configuration. Only its
            // already-mounted instance is safe to use for that identity.
            return (binding.provider.as_http_provider().is_none()
                && binding.provider.as_ollama_provider().is_none()
                && provider.as_http_provider().is_none()
                && provider.as_ollama_provider().is_none())
            .then_some(binding.provider);
        }
        binding.admission.bind(provider).ok()
    }

    /// Exact-name lookup against the live registry (not model resolution), so
    /// auto-derived fallback nodes bind to the current provider instance.
    fn provider_by_name(
        &self,
        name: &str,
    ) -> Option<crate::sync_primitives::Arc<dyn crate::providers::AiProvider>> {
        self.provider_binding(name).map(|binding| binding.provider)
    }
}

/// Dummy provider returned when [`MultiProviderRegistry`] has no registered providers.
///
/// `process()` returns an error so callers get a recoverable failure instead of a panic.
/// This is a last-resort fallback — callers should check [`ProviderRegistry::list_providers()`]
/// before using [`ProviderRegistry::default_provider()`].
struct DummyProvider;

impl crate::providers::AiProvider for DummyProvider {
    fn process<'a>(
        &'a self,
        _payload: crate::providers::adapter::RequestPayload<'a>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async {
            Err(crate::error::AlephError::provider(
                "No providers registered in MultiProviderRegistry",
            ))
        })
    }
    fn name(&self) -> &str {
        "dummy"
    }
    fn color(&self) -> &str {
        "#000"
    }
}

#[cfg(test)]
mod multi_registry_tests {
    use super::*;

    struct NamedProvider {
        tag: String,
    }
    impl AiProvider for NamedProvider {
        fn process(
            &self,
            _: crate::providers::adapter::RequestPayload<'_>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async {
                Ok(crate::providers::adapter::ProviderResponse::text_only(
                    String::new(),
                ))
            })
        }
        fn name(&self) -> &str {
            &self.tag
        }
        fn color(&self) -> &str {
            "#000"
        }
    }

    fn p(name: &str) -> Arc<dyn AiProvider> {
        Arc::new(NamedProvider { tag: name.into() })
    }

    #[tokio::test]
    async fn llm_cached_binding_after_rotation() {
        use crate::providers::{adapter::RequestPayload, DefaultProviderHandle, NoopSink};
        let registry = MultiProviderRegistry::new("alpha".into(), p("alpha"));
        registry.register("beta".into(), p("beta"));
        let alpha = registry.provider_binding("alpha").unwrap();
        let alpha_revision = alpha.revision;
        registry.set_default("beta").unwrap();
        let cached = registry.get("beta/model").unwrap();
        let default = registry.current();
        let pending = cached.process(RequestPayload::new(&[]));
        registry.register("beta".into(), p("beta"));
        let retained = registry.provider_binding("alpha").unwrap();
        let retained_revision = retained.revision;
        assert_eq!(alpha_revision, retained_revision);
        assert!(Arc::ptr_eq(&alpha.provider, &retained.provider));
        let stale_beta_call = pending.await;
        assert!(stale_beta_call.is_err());
        assert!(default
            .execute_streaming_dyn(RequestPayload::new(&[]), &NoopSink)
            .await
            .is_err());
        assert!(alpha
            .provider
            .process(RequestPayload::new(&[]))
            .await
            .is_ok());
        let replacement = registry.current();
        assert!(replacement.process(RequestPayload::new(&[])).await.is_ok());
        registry.remove("beta").unwrap();
        registry.register("beta".into(), p("beta"));
        assert!(replacement.process(RequestPayload::new(&[])).await.is_err());
        drop(registry);
        assert!(alpha
            .provider
            .process(RequestPayload::new(&[]))
            .await
            .is_err());
    }

    #[test]
    fn test_default() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        assert_eq!(r.default_provider().name(), "openai");
    }

    #[test]
    fn test_get_by_slash_prefix() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        r.register("anthropic".into(), p("anthropic"));
        assert_eq!(
            r.get("anthropic/claude-opus-4-6").unwrap().name(),
            "anthropic"
        );
    }

    #[test]
    fn test_get_by_model_prefix() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        r.register("anthropic".into(), p("anthropic"));
        assert_eq!(r.get("claude-opus-4-6").unwrap().name(), "anthropic");
    }

    #[test]
    fn test_unknown_returns_none() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        assert!(r.get("unknown-xyz").is_none());
    }

    #[test]
    fn test_set_default() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        r.register("anthropic".into(), p("anthropic"));
        r.set_default("anthropic").unwrap();
        assert_eq!(r.default_provider().name(), "anthropic");
    }

    /// `DefaultProviderHandle::current()` must reflect a `set_default()` swap
    /// without rebuilding the handle. This is the load-bearing guarantee for
    /// UI-driven default-provider changes (Step 5 hot-reload).
    #[test]
    fn default_handle_reflects_set_default_swap() {
        use crate::providers::DefaultProviderHandle;
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        r.register("anthropic".into(), p("anthropic"));
        assert_eq!(r.current().name(), "openai");
        r.set_default("anthropic").unwrap();
        assert_eq!(r.current().name(), "anthropic");
    }

    #[test]
    fn thinking_route_guard_excludes_changes_but_allows_inference_reads() {
        use crate::providers::DefaultProviderHandle;
        let registry = MultiProviderRegistry::new("a".into(), p("a"));
        registry.register("b".into(), p("b"));
        let guard = registry.lock_routes().unwrap();
        assert!(matches!(
            registry.source.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
        assert_eq!(registry.current().name(), "a");
        assert_eq!(registry.provider_by_name("b").unwrap().name(), "b");
        drop(guard);
        registry.set_default("b").unwrap();
        assert_eq!(registry.current().name(), "b");
    }

    #[test]
    fn test_remove() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        r.register("anthropic".into(), p("anthropic"));
        assert!(r.remove("anthropic").unwrap().is_some());
        assert!(r.get("anthropic/x").is_none());
    }

    #[test]
    fn test_cannot_remove_last() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        assert!(r.remove("openai").is_err());
    }

    #[test]
    fn test_remove_default_auto_switches() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        r.register("anthropic".into(), p("anthropic"));
        r.remove("openai").unwrap();
        assert_eq!(r.default_provider().name(), "anthropic");
    }

    #[test]
    fn test_list_providers() {
        let r = MultiProviderRegistry::new("openai".into(), p("openai"));
        r.register("anthropic".into(), p("anthropic"));
        let mut list = r.list_providers();
        list.sort();
        assert_eq!(list, vec!["anthropic", "openai"]);
    }
}
