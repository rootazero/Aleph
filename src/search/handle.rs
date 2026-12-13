//! Live, hot-swappable search provider registry.
//!
//! The `[search]` section is read once at boot into a [`SearchRegistry`] the
//! `search` builtin tool captures. A config edit alone never reaches that
//! capture, so this handle provides the live-apply path: one process-global,
//! lock-free cell the tool reads on *every* call and the config-write path
//! (`config::live_apply`'s `search` arm) swaps on every `[search]` write.
//! The next search sees the new registry with **no daemon restart**.
//!
//! Two differences from `route` are load-bearing:
//!
//! 1. **The vault travels with the handle.**
//!    `crate::config::types::SearchBackendConfig::api_key` is
//!    `skip_serializing` — a patched `Config` never carries search keys, so
//!    rebuilding a registry from `cfg` alone would silently drop every
//!    credential (the factory skips key-less backends, and the swap would
//!    replace a working registry with an empty one under a success
//!    response). The handle keeps the [`SharedTokenManager`] `Arc` boot was
//!    handed and re-resolves `search:<name>` keys at apply time, mirroring
//!    the boot hydration in `commands/start/mod.rs` ("Search backends:
//!    vault key \"search:`&lt;name&gt;`\"").
//! 2. **Proposals and durable writes have different failure semantics.**
//!    A failed proposal leaves every binding intact. A failed persisted
//!    reload fences changed bindings before reporting restart required.
//!    Unchanged providers retain their leases in both cases.

use arc_swap::ArcSwap;

use super::capability::{
    registrations, BoundSearchProvider, SearchPublication, SEARCH_LEASE, SEARCH_PROVIDER_NAMESPACE,
};
use crate::capability::facade::{BackendLease, Zahir};
use crate::capability::ownership::RegistrationToken;
use crate::capability::zahir_facade::ZahirFacade;
use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::config::Config;
use crate::error::{AlephError, Result as AlephResult};
use crate::gateway::security::SharedTokenManager;
use crate::search::{SearchAnswer, SearchOptions, SearchRegistry};
use crate::sync_primitives::{Arc, Mutex, PoisonError};

/// Why a live `[search]` apply did not happen.
#[derive(Debug, thiserror::Error)]
pub enum SearchApplyError {
    /// A backend's API key could not be re-resolved from the vault. Avoid
    /// publishing a partial registry with silently skipped providers.
    #[error("vault read for search backend '{backend}' failed: {message}")]
    VaultRead { backend: String, message: String },
    #[error("search provider publication failed: {0}")]
    Publication(String),
}

#[derive(Default)]
struct Published {
    tokens: Vec<RegistrationToken>,
    inputs: Option<Inputs>,
    // A withdrawal invalidates the old route even if the next configuration
    // exactly matches the remaining bindings.
    needs_republish: bool,
}

#[derive(PartialEq, Eq)]
struct Inputs {
    config: crate::config::types::SearchConfigInternal,
    credentials: std::collections::HashMap<String, [u8; 32]>,
    private: bool,
}

impl Inputs {
    fn capture(config: &crate::config::types::SearchConfigInternal, private: bool) -> Self {
        use hmac::{digest::KeyInit, Hmac, Mac};
        static KEY: std::sync::LazyLock<[u8; 32]> = std::sync::LazyLock::new(rand::random);
        let mut config = config.clone();
        let mut credentials = std::collections::HashMap::new();
        for (name, b) in &mut config.backends {
            b.verified = false;
            if let Some(secret) = b.api_key.take() {
                let mut mac =
                    <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&*KEY).expect("fixed HMAC key");
                mac.update(secret.as_bytes());
                credentials.insert(name.clone(), mac.finalize().into_bytes().into());
            }
        }
        Self {
            config,
            credentials,
            private,
        }
    }
    fn agrees(&self, old: &Self, name: &str) -> bool {
        self.config.backends.get(name).is_some_and(|b| {
            old.config.backends.get(name) == Some(b)
                && self.credentials.get(name) == old.credentials.get(name)
                && (self.private == old.private
                    || !matches!(b.provider_type.as_str(), "searxng" | "firecrawl"))
        })
    }
}

/// Live search registry shared between the `search` tool (reader) and the
/// config-write path (writer).
///
/// The publication gate coordinates router snapshots with Zahir replacement.
/// Vault reads and provider construction finish before taking the gate.
pub struct SearchHandle {
    registry: ArcSwap<SearchRegistry>,
    /// Boot's vault handle, kept so a live rebuild can re-resolve the API
    /// keys a patched `Config` provably does not carry (see the module doc).
    vault: Arc<SharedTokenManager>,
    facade: Option<Arc<ZahirFacade>>,
    publication_gate: Arc<Mutex<()>>,
    bindings: Mutex<Published>,
}

impl SearchHandle {
    /// Seed a handle from the registry boot resolved for the tool face —
    /// i.e. the output of the configured/`from_tavily_key`/empty decision,
    /// so the very first snapshot matches what the tool would have captured
    /// before this handle existed.
    #[must_use]
    pub fn new(initial: Arc<SearchRegistry>, vault: Arc<SharedTokenManager>) -> Self {
        Self {
            registry: ArcSwap::new(initial),
            vault,
            facade: None,
            publication_gate: Arc::new(Mutex::new(())),
            bindings: Mutex::default(),
        }
    }

    /// Preserve usable startup backends when one credential cannot be read.
    pub fn from_config(
        cfg: &Config,
        vault: Arc<SharedTokenManager>,
        facade: Arc<ZahirFacade>,
    ) -> Result<Self, SearchApplyError> {
        let mut handle = Self::new(Arc::new(SearchRegistry::unconfigured(None)), vault);
        handle.facade = Some(facade);
        handle.reload(cfg, true)?;
        Ok(handle)
    }

    pub fn new_projected(
        initial: SearchRegistry,
        vault: Arc<SharedTokenManager>,
        facade: Arc<ZahirFacade>,
    ) -> Result<Self, SearchApplyError> {
        let mut handle = Self::new(Arc::new(SearchRegistry::unconfigured(None)), vault);
        handle.facade = Some(facade);
        handle.publish(
            initial,
            &mut handle
                .bindings
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            false,
        )?;
        Ok(handle)
    }

    fn publish(
        &self,
        mut registry: SearchRegistry,
        state: &mut Published,
        types: bool,
    ) -> Result<(), SearchApplyError> {
        use super::capability::{FALLBACKS, TYPES};
        use crate::capability::owned_resource::OwnedDelta;
        let Some(facade) = &self.facade else {
            self.registry.store(Arc::new(registry));
            return Ok(());
        };
        let previous = self.registry.load_full();
        let (mut retained, retiring): (Vec<_>, Vec<_>) =
            state.tokens.iter().cloned().partition(|token| {
                let id = token.capability();
                match id.namespace.as_str() {
                    TYPES => true,
                    FALLBACKS => previous
                        .web_fetch_fallback
                        .as_ref()
                        .zip(registry.web_fetch_fallback.as_ref())
                        .is_some_and(|(a, b)| Arc::ptr_eq(a, b)),
                    _ => previous
                        .get_provider(&id.name)
                        .zip(registry.get_provider(&id.name))
                        .is_some_and(|(a, b)| Arc::ptr_eq(a, b)),
                }
            });
        registry.health.inherit(
            &previous.health,
            retained
                .iter()
                .filter(|t| t.capability().namespace != TYPES)
                .map(|t| t.capability().name.clone()),
        );
        let installing = registrations(&registry, &retained, types);
        let providers: Vec<_> = installing
            .iter()
            .map(|item| item.registration().provider.clone())
            .collect();
        let _commit = self
            .publication_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        registry.publication = Some(SearchPublication::new(self.publication_gate.clone()));
        let mut pending = Some(registry);
        let swap = |routes| {
            if let Some(publication) = &previous.publication {
                publication.retire();
            }
            self.registry.store(Arc::new(routes));
        };
        let added = facade
            .replace_owned_resources(
                OwnedDelta {
                    retained: &retained,
                    retiring: &retiring,
                    installing,
                },
                |tree, tokens| {
                    let mut registry = pending.take().expect("one publication");
                    for (binding, provider) in tokens.iter().zip(providers) {
                        let id = binding.capability();
                        let wrap = |inner| {
                            Arc::new(BoundSearchProvider {
                                inner,
                                tree: tree.clone(),
                                binding: binding.clone(),
                                provider,
                                facade: facade.clone(),
                            }) as Arc<dyn super::SearchProvider>
                        };
                        match id.namespace.as_str() {
                            TYPES => {}
                            FALLBACKS => {
                                registry.web_fetch_fallback =
                                    registry.web_fetch_fallback.take().map(wrap)
                            }
                            _ => {
                                let inner = registry
                                    .get_provider(&id.name)
                                    .expect("prepared search provider")
                                    .clone();
                                registry.add_provider(id.name.clone(), wrap(inner));
                            }
                        }
                    }
                    swap(registry);
                },
            )
            .map_err(SearchApplyError::Publication)?;
        if let Some(routes) = pending {
            swap(routes);
        }
        retained.extend(added);
        state.tokens = retained;
        Ok(())
    }

    pub async fn search_provider(
        &self,
        lease: &BackendLease,
        query: &str,
        options: &SearchOptions,
    ) -> AlephResult<SearchAnswer> {
        let registry = self.snapshot();
        let facade = self
            .facade
            .as_ref()
            .filter(|_| lease.descriptor.id.namespace == SEARCH_PROVIDER_NAMESPACE)
            .ok_or_else(|| AlephError::provider("Expected a Search provider lease"))?;
        facade
            .validate_lease(lease)
            .map_err(super::capability::resolve_error)?;
        let mut options = options.clone();
        options.providers = vec![lease.descriptor.id.name.clone()];
        SEARCH_LEASE
            .scope(lease.clone(), registry.search(query, &options))
            .await
    }

    /// Capture the current route after its Zahir registration batch commits.
    #[must_use]
    pub fn snapshot(&self) -> Arc<SearchRegistry> {
        let _commit = self
            .publication_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.registry.load_full()
    }

    /// Rebuild the registry from `cfg` — re-resolving backend API keys from
    /// the vault — and publish it as one atomic swap. `false` means the old
    /// registry is still serving and the caller must not report the change
    /// as live (`apply_live_sections` binds this to `landed`).
    #[must_use]
    pub fn apply_config(&self, cfg: &Config) -> bool {
        self.reload(cfg, false)
            .map_err(|error| tracing::warn!(%error,"Search reload failed"))
            .is_ok()
    }

    fn reload(&self, cfg: &Config, startup: bool) -> Result<(), SearchApplyError> {
        let mut state = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        let mut search = cfg.search.clone().filter(|s| s.enabled).unwrap_or_default();
        self.rebuild(
            &mut state,
            &mut search,
            cfg.ssrf.allow_private_network,
            startup,
        )
    }

    pub(crate) fn apply_persisted(&self, cfg: &Config) -> bool {
        self.refresh(cfg, None)
    }

    pub(crate) fn refresh(&self, cfg: &Config, changed_key: Option<&str>) -> bool {
        let mut state = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        let mut search = cfg.search.clone().filter(|s| s.enabled).unwrap_or_default();
        if let Some(name) = changed_key {
            let Some(row) = search.backends.get_mut(name) else {
                return true;
            };
            row.api_key = None;
        }
        let private = cfg.ssrf.allow_private_network;
        if let Err(error) = self.rebuild(&mut state, &mut search, private, false) {
            tracing::warn!(%error,"Persisted Search configuration did not load");
            // Compare the hydrated proposal even when a different backend failed
            // construction or publication. A patch may rotate several keys.
            let inputs = Inputs::capture(&search, private);
            let revoked: Vec<_> = state
                .tokens
                .iter()
                .map(RegistrationToken::capability)
                .filter(|id| {
                    id.namespace == SEARCH_PROVIDER_NAMESPACE
                        && !state
                            .inputs
                            .as_ref()
                            .is_some_and(|old| inputs.agrees(old, &id.name))
                })
                .map(|id| id.name.clone())
                .collect();
            for name in revoked {
                self.revoke(&mut state, &name);
            }
            return false;
        }
        true
    }

    /// Validate a proposed batch without publishing it or revoking any leases.
    /// Offline patchers can still check factories with the available credentials.
    pub(crate) fn preflight_patch(
        cfg: &Config,
        vault: Option<&SharedTokenManager>,
    ) -> Result<(), SearchApplyError> {
        let Some(mut search) = cfg.search.clone().filter(|s| s.enabled) else {
            return Ok(());
        };
        let private = cfg.ssrf.allow_private_network;
        if let Some(handle) = try_global_search_handle() {
            let state = handle
                .bindings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let old = handle.registry.load_full();
            Self::prepare(
                &mut search,
                private,
                false,
                Some(&handle.vault),
                Some((&state, &old)),
            )
            .map(drop)
        } else {
            Self::prepare(&mut search, private, false, vault, None).map(drop)
        }
    }

    fn rebuild(
        &self,
        state: &mut Published,
        search: &mut crate::config::types::SearchConfigInternal,
        private: bool,
        startup: bool,
    ) -> Result<(), SearchApplyError> {
        let old = self.registry.load_full();
        // Re-read the vault and current bindings after persistence. A preview
        // cannot authorize publishing a credential that has since changed.
        if let Some((registry, inputs)) = Self::prepare(
            search,
            private,
            startup,
            Some(&self.vault),
            Some((state, &old)),
        )? {
            self.publish(registry, state, startup)?;
            state.inputs = Some(inputs);
            state.needs_republish = false;
        } else if let Some(facade) = &self.facade {
            facade
                .replace_owned_resources(
                    crate::capability::owned_resource::OwnedDelta {
                        retained: &state.tokens,
                        retiring: &[],
                        installing: vec![],
                    },
                    |_, _| {},
                )
                .map_err(SearchApplyError::Publication)?;
        }
        Ok(())
    }

    fn prepare(
        search: &mut crate::config::types::SearchConfigInternal,
        private: bool,
        startup: bool,
        vault: Option<&SharedTokenManager>,
        previous: Option<(&Published, &SearchRegistry)>,
    ) -> Result<Option<(SearchRegistry, Inputs)>, SearchApplyError> {
        // Finish hydration for every name so failure handling can compare
        // credentials independently of hash map iteration order.
        let mut failure = None;
        for (name, backend) in &mut search.backends {
            if name.trim().is_empty() {
                failure = Some(SearchApplyError::Publication(
                    "Empty Search provider identity".into(),
                ));
                continue;
            }
            if backend.api_key.is_none() {
                let Some(vault) = vault else { continue };
                let key = crate::gateway::handlers::search_config::dto::vault_key(name);
                match vault.get_secret(&key) {
                    Ok(Some(secret)) => backend.api_key = Some(secret.expose().to_owned()),
                    Ok(None) => {}
                    Err(_) if startup => {
                        tracing::warn!(backend=%name,"Search credential unavailable at startup")
                    }
                    Err(_) => {
                        failure = Some(SearchApplyError::VaultRead {
                            backend: name.clone(),
                            message: "credential unavailable".into(),
                        });
                    }
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let inputs = Inputs::capture(search, private);
        if previous.is_some_and(|(state, _)| {
            !state.needs_republish && state.inputs.as_ref() == Some(&inputs)
        }) {
            return Ok(None);
        }
        let fallback = previous.and_then(|(_, old)| old.web_fetch_fallback.clone());
        let factories = super::ProviderFactoryRegistry::with_defaults();
        let mut failed = false;
        let registry = SearchRegistry::build_with(Some(search), fallback, |name, b| {
            if let Some((state, old)) = previous {
                if state
                    .inputs
                    .as_ref()
                    .is_some_and(|prior| inputs.agrees(prior, name))
                {
                    if let Some(provider) = old.get_provider(name) {
                        return Some(provider.clone());
                    }
                }
            }
            match factories.build_for_reload(name, b, private) {
                Ok(provider) => provider,
                Err(_) => {
                    failed = true;
                    None
                }
            }
        });
        if failed && !startup {
            return Err(SearchApplyError::Publication(
                "Search backend construction failed".into(),
            ));
        }
        let registry = registry.unwrap_or_else(|| SearchRegistry::unconfigured(None));
        Ok(Some((registry, inputs)))
    }

    fn revoke(&self, state: &mut Published, name: &str) {
        let Some(facade) = &self.facade else { return };
        let Some(index) = state.tokens.iter().position(|t| {
            t.capability().namespace == SEARCH_PROVIDER_NAMESPACE && t.capability().name == name
        }) else {
            return;
        };
        if let Err(error) = facade.replace_owned_resources(
            crate::capability::owned_resource::OwnedDelta {
                retained: &[],
                retiring: &state.tokens[index..=index],
                installing: vec![],
            },
            |_, _| {},
        ) {
            tracing::error!(%error,"Search withdrawal failed");
            return;
        }
        state.tokens.swap_remove(index);
        state.needs_republish = true;
        if let Some(inputs) = state.inputs.as_mut() {
            inputs.config.backends.remove(name);
            inputs.credentials.remove(name);
        }
    }
}

impl Drop for SearchHandle {
    fn drop(&mut self) {
        if let Some(facade) = &self.facade {
            let state = self
                .bindings
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            if let Err(error) = facade.replace_owned_resources(
                crate::capability::owned_resource::OwnedDelta {
                    retained: &[],
                    retiring: &state.tokens,
                    installing: vec![],
                },
                |_, _| {},
            ) {
                tracing::error!(%error,"Search teardown failed");
            }
        }
    }
}

/// Process-global live handle. Installed once at boot from the loaded config
/// (when the agent stack is built at all); swapped in place thereafter via
/// the handle's interior [`ArcSwap`].
///
/// `MissingSemantics::ConsumerDecides`: the one reader is
/// `config::live_apply`'s `search` arm, and its decision is the honest
/// downgrade — absent handle (CLI process, test, or a boot that never built
/// the agent stack) means the write persisted but nothing runtime-side
/// received it, so the verdict must be `Restart`, not `Live`.
static GLOBAL_SEARCH_HANDLE: CapabilitySlot<Arc<SearchHandle>> =
    CapabilitySlot::new("search/registry-handle", MissingSemantics::ConsumerDecides);

/// The handle above, type-erased for the roster — same shape as every other
/// slot accessor (`spend::global_policy_slot` et al.), so the roster reads
/// the return type and never the value.
pub(crate) const fn global_search_handle_slot() -> &'static dyn SlotStatus {
    &GLOBAL_SEARCH_HANDLE
}

/// Install the boot-built handle. Returns `false` when one was already
/// installed — the same idempotence every `CapabilitySlot` install promises.
pub fn install_global_search_handle(handle: Arc<SearchHandle>) -> bool {
    GLOBAL_SEARCH_HANDLE.install(handle)
}

/// Record that boot reached this slot and could not install it — called from
/// the `else` of the gate that would have built the agent stack, so the
/// capability-wiring diagnostic can say WHY a `[search]` write needs a
/// restart in this process instead of reading "never reached".
pub fn decline_global_search_handle(because: &'static str) {
    GLOBAL_SEARCH_HANDLE.decline(because);
}

// Isolate patcher tests from the process-wide, install-once boot slot.
#[cfg(test)]
tokio::task_local! {
    static TEST_SEARCH_HANDLE: Arc<SearchHandle>;
}

/// Fetch the global handle if boot installed one. The config-write path uses
/// this to hot-apply: present in a running daemon, `None` in a CLI process,
/// a test, or before the agent stack is assembled — in which case the
/// on-disk write still takes effect at the next start, and the caller must
/// say so.
pub fn try_global_search_handle() -> Option<Arc<SearchHandle>> {
    #[cfg(test)]
    if let Ok(handle) = TEST_SEARCH_HANDLE.try_with(Arc::clone) {
        return Some(handle);
    }
    GLOBAL_SEARCH_HANDLE.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::{SearchBackendConfig, SearchConfigInternal};
    use crate::gateway::security::SecurityStore;

    fn vault_with_token() -> (tempfile::TempDir, Arc<SharedTokenManager>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(SecurityStore::in_memory().expect("store"));
        let vault = Arc::new(SharedTokenManager::new(store, dir.path().join("t.vault")));
        vault.generate_token().expect("token");
        (dir, vault)
    }

    fn ddg_config(max_results: usize) -> SearchConfigInternal {
        SearchConfigInternal {
            enabled: true,
            default_provider: "ddg".to_string(),
            web_fetch_fallback: false,
            fallback_providers: None,
            max_results,
            timeout_seconds: 10,
            backends: std::collections::HashMap::from([(
                "ddg".to_string(),
                SearchBackendConfig {
                    provider_type: "duckduckgo".to_string(),
                    api_key: None,
                    base_url: None,
                    engine_id: None,
                    engines: None,
                    min_request_interval_ms: None,
                    verified: false,
                    allow_private_upstream: false,
                },
            )]),
            ..Default::default()
        }
    }

    async fn projected_http_pair() -> (
        tempfile::TempDir,
        wiremock::MockServer,
        Arc<ZahirFacade>,
        Config,
        SearchHandle,
    ) {
        use crate::capability::ownership::OwnershipTree;
        use crate::search::{SearchProvider, SearchResult};
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};

        // Production providers reject loopback even with private networking
        // enabled. Keep the real publication and lease path, and count requests
        // at an HTTP fixture whose only destination is the local mock server.
        struct TestUpstream(String);
        #[async_trait::async_trait]
        impl SearchProvider for TestUpstream {
            fn name(&self) -> &str {
                "test-upstream"
            }
            fn is_available(&self) -> bool {
                true
            }
            async fn search(
                &self,
                query: &str,
                _: &SearchOptions,
            ) -> AlephResult<Vec<SearchResult>> {
                reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .post(&self.0)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap();
                Ok(vec![SearchResult::new(
                    query,
                    "https://example.org/",
                    "fixture",
                )])
            }
        }
        let server = MockServer::start().await;
        Mock::given(path("/search"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let (dir, vault) = vault_with_token();
        let mut cfg = Config::default();
        cfg.ssrf.allow_private_network = true;
        let search = cfg.search.get_or_insert_default();
        search.enabled = true;
        search.default_provider = "alpha".into();
        search.web_fetch_fallback = false;
        search.backends.clear();
        let mut registry = SearchRegistry::new("alpha");
        for name in ["alpha", "beta"] {
            registry.add_provider(
                name.into(),
                Arc::new(TestUpstream(format!("{}/search", server.uri()))),
            );
            vault
                .store_secret(&format!("search:{name}"), "original")
                .unwrap();
            search.backends.insert(
                name.into(),
                serde_json::from_value(serde_json::json!({
                    "provider_type": if name == "alpha" { "firecrawl" } else { "tavily" },
                    "api_key": "original"
                }))
                .unwrap(),
            );
        }
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let handle = SearchHandle::new_projected(registry, vault, facade.clone()).unwrap();
        handle.bindings.lock().unwrap().inputs =
            Some(Inputs::capture(search, cfg.ssrf.allow_private_network));
        for row in search.backends.values_mut() {
            row.api_key = None;
        }
        (dir, server, facade, cfg, handle)
    }

    fn search_reference(name: &str) -> crate::capability::facade::Reference {
        crate::capability::facade::Reference {
            id: crate::capability::descriptor::CapabilityId {
                namespace: SEARCH_PROVIDER_NAMESPACE.into(),
                name: name.into(),
            },
            visibility: Default::default(),
        }
    }

    #[tokio::test]
    async fn search_delta_retired_routes_cannot_dispatch_retained_providers() {
        let (_dir, server, facade, mut cfg, handle) = projected_http_pair().await;
        let snapshot = handle.snapshot();
        let lease = facade.resolve(search_reference("alpha")).unwrap();
        cfg.search.as_mut().unwrap().default_provider = "beta".into();
        assert!(handle.apply_config(&cfg));
        for providers in [vec![], vec!["alpha".into()]] {
            let options = SearchOptions {
                providers,
                ..Default::default()
            };
            assert!(matches!(
                snapshot.search("retired", &options).await,
                Err(AlephError::Validation(_))
            ));
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 0);
        let options = SearchOptions::default();
        assert_eq!(
            handle
                .search_provider(&lease, "retained", &options)
                .await
                .unwrap()
                .provider,
            "alpha"
        );
        assert_eq!(
            handle
                .snapshot()
                .search("current", &options)
                .await
                .unwrap()
                .provider,
            "beta"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn search_delta_revocation_order() {
        let (_dir, server, facade, mut cfg, handle) = projected_http_pair().await;
        let original = handle.snapshot();
        let old = original.get_provider("alpha").unwrap();
        let alpha = facade.resolve(search_reference("alpha")).unwrap();
        let beta = facade.resolve(search_reference("beta")).unwrap();
        let search = cfg.search.as_mut().unwrap();
        let removed = search.backends.remove("alpha").unwrap();
        search.backends.insert(
            "broken".into(),
            serde_json::from_value(serde_json::json!({
                "provider_type": "searxng", "base_url": "invalid"
            }))
            .unwrap(),
        );
        assert!(!handle.apply_config(&cfg));
        assert!(facade.validate_lease(&alpha).is_ok());
        cfg.search
            .as_mut()
            .unwrap()
            .backends
            .insert("alpha".into(), removed);
        handle
            .vault
            .store_secret("search:alpha", "rotated")
            .unwrap();
        assert!(!handle.apply_persisted(&cfg));
        let options = SearchOptions::default();
        let stale_call = old.search("revoked", &options).await;
        let stale_route = original.search("revoked route", &options).await;
        assert_eq!(server.received_requests().await.unwrap().len(), 0);
        assert!(stale_call.is_err());
        assert!(stale_route.is_err());
        assert!(facade.validate_lease(&alpha).is_err());
        assert!(facade.resolve(search_reference("alpha")).is_err());
        assert!(facade.validate_lease(&beta).is_ok());
        let search = cfg.search.as_mut().unwrap();
        search.backends.remove("broken");
        search.backends.remove("alpha");
        // The inputs now match the surviving bindings. The old route still
        // names alpha, so reconciliation must rebuild and promote beta.
        assert!(handle.apply_persisted(&cfg));
        assert!(handle.snapshot().get_provider("alpha").is_none());
        assert!(old.search("stale", &options).await.is_err());
        assert_eq!(
            handle
                .snapshot()
                .search("recovered", &options)
                .await
                .unwrap()
                .provider,
            "beta"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn search_delta_generic_patch_preflights_batch_and_reconciles_private_network() {
        use crate::config::{
            backup::ConfigBackup,
            patcher::{ConfigPatcher, PatchRequest},
        };
        use serde_json::json;

        let (dir, server, facade, mut cfg, handle) = projected_http_pair().await;
        cfg.search.as_mut().unwrap().default_provider = "beta".into();
        assert!(handle.apply_config(&cfg));
        let handle = Arc::new(handle);
        let original = handle.snapshot();
        let alpha = facade.resolve(search_reference("alpha")).unwrap();
        let beta = facade.resolve(search_reference("beta")).unwrap();
        let path = dir.path().join("config.toml");
        cfg.save_to_file(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let shared = Arc::new(tokio::sync::RwLock::new(cfg));
        let patcher = ConfigPatcher::new(
            shared.clone(),
            path.clone(),
            ConfigBackup::new(dir.path().join("backups"), 5),
        );
        let apply = |path: &str, patch, dry_run| {
            TEST_SEARCH_HANDLE.scope(
                handle.clone(),
                patcher.apply(PatchRequest {
                    path: path.into(),
                    patch,
                    health_check: false,
                    dry_run,
                }),
            )
        };
        for dry_run in [true, false] {
            let error = apply(
                "search.backends",
                json!({
                    "alpha": null,
                    "beta": {"provider_type": "searxng", "base_url": "invalid"}
                }),
                dry_run,
            )
            .await
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("Search backend construction failed"),
                "{error}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            let current = shared.read().await;
            let rows = &current.search.as_ref().unwrap().backends;
            assert!(rows.contains_key("alpha"));
            assert_eq!(rows["beta"].provider_type, "tavily");
            assert!(Arc::ptr_eq(&original, &handle.snapshot()));
            assert!(facade.validate_lease(&alpha).is_ok());
            assert!(facade.validate_lease(&beta).is_ok());
        }

        let result = apply("ssrf.allow_private_network", json!(false), false)
            .await
            .unwrap();
        assert!(!shared.read().await.ssrf.allow_private_network);
        assert!(result.live_applied.contains(&"search"));
        assert!(!result.live_applied.contains(&"ssrf"));
        assert!(facade.validate_lease(&alpha).is_err());
        assert!(facade.validate_lease(&beta).is_ok());
        assert!(Arc::ptr_eq(
            original.get_provider("beta").unwrap(),
            handle.snapshot().get_provider("beta").unwrap()
        ));
        assert!(original
            .get_provider("alpha")
            .unwrap()
            .search("stale", &SearchOptions::default())
            .await
            .is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 0);

        // A valid removal still lands through the same patcher after rejection.
        let result = apply("search.backends", json!({"alpha": null}), false)
            .await
            .unwrap();
        assert!(result.live_applied.contains(&"search"));
        assert!(handle.snapshot().get_provider("alpha").is_none());
        assert!(facade.resolve(search_reference("alpha")).is_err());
        assert!(facade.validate_lease(&beta).is_ok());
    }

    #[tokio::test]
    async fn search_delta_network_policy_retires_only_sensitive_bindings() {
        let (_dir, server, facade, mut cfg, handle) = projected_http_pair().await;
        let original = handle.snapshot();
        let alpha = facade.resolve(search_reference("alpha")).unwrap();
        let beta = facade.resolve(search_reference("beta")).unwrap();
        cfg.ssrf.allow_private_network = false;
        assert!(handle.apply_persisted(&cfg));
        assert!(facade.validate_lease(&alpha).is_err());
        assert!(facade.validate_lease(&beta).is_ok());
        assert!(original
            .get_provider("alpha")
            .unwrap()
            .search("stale", &SearchOptions::default())
            .await
            .is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 0);
    }

    use crate::search::{SearchProvider, SearchResult};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    #[derive(Default)]
    struct WaitingProvider {
        entered: AtomicUsize,
        started: Notify,
        finish: Notify,
    }

    #[async_trait::async_trait]
    impl SearchProvider for WaitingProvider {
        fn name(&self) -> &str {
            "office"
        }
        fn is_available(&self) -> bool {
            true
        }
        async fn search(&self, query: &str, _: &SearchOptions) -> AlephResult<Vec<SearchResult>> {
            self.entered.fetch_add(1, Ordering::Relaxed);
            if query == "in flight" {
                self.started.notify_one();
                self.finish.notified().await;
            }
            Ok(vec![SearchResult::new(
                query,
                "https://example.org",
                "fixture",
            )])
        }
    }

    #[tokio::test]
    async fn same_name_republication_routes_only_new_calls() {
        use crate::capability::descriptor::CapabilityId;
        use crate::capability::facade::Reference;
        use crate::capability::ownership::OwnershipTree;

        let registry = |provider: Arc<WaitingProvider>| {
            let mut next = SearchRegistry::new("office");
            next.add_provider("office".into(), provider);
            next
        };
        let (_dir, vault) = vault_with_token();
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let old = Arc::new(WaitingProvider::default());
        let new = Arc::new(WaitingProvider::default());
        let handle =
            SearchHandle::new_projected(registry(old.clone()), vault, facade.clone()).unwrap();
        let reference = Reference {
            id: CapabilityId {
                namespace: SEARCH_PROVIDER_NAMESPACE.into(),
                name: "office".into(),
            },
            visibility: Default::default(),
        };
        let previous = handle.snapshot();
        let stale = facade.resolve(reference.clone()).unwrap();
        let options = SearchOptions::default();
        handle
            .search_provider(&stale, "before", &options)
            .await
            .unwrap();
        {
            let mut bindings = handle
                .bindings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert_eq!(bindings.tokens.len(), 1);
            handle
                .publish(registry(new.clone()), &mut bindings, false)
                .unwrap();
            assert_eq!(bindings.tokens.len(), 1);
        }
        assert!(previous.publication.as_ref().unwrap().admit().is_err());
        assert!(handle
            .search_provider(&stale, "stale", &options)
            .await
            .is_err());
        let current = facade.resolve(reference).unwrap();
        let retired = previous.get_provider("office").unwrap();
        assert!(SEARCH_LEASE
            .scope(current.clone(), retired.search("retired", &options))
            .await
            .is_err());
        handle
            .search_provider(&current, "after", &options)
            .await
            .unwrap();
        assert_eq!(old.entered.load(Ordering::Relaxed), 1);
        assert_eq!(new.entered.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn projected_provider_retires_leases_while_admitted_search_finishes() {
        use crate::builtin_tools::SearchTool;
        use crate::capability::descriptor::CapabilityId;
        use crate::capability::facade::{Reference, Scope};
        use crate::capability::ownership::{LifetimeScope, OwnershipTree, VisibilityScope};
        use crate::tools::adapters::McpRegistryTool;
        use crate::tools::descriptor::ToolCapabilityDescriptor;
        use crate::tools::handlers::builtin::BuiltinHandler;
        use crate::tools::runtime::LoopToolRegistry;
        use crate::tools::service::{ToolError, ToolOutput, ToolService};
        use crate::tools::ScopedToolService;

        let scope = Scope {
            namespace: Some(SEARCH_PROVIDER_NAMESPACE.into()),
            ..Scope::default()
        };
        let tree = Arc::new(OwnershipTree::new());
        let rules = toml::from_str::<Config>(
            "[policies.capability_constraints.\"aleph/search/providers/office\"]\nresource = { unit = \"active_calls\", max_active = 1 }\n",
        ).unwrap();
        let policy =
            crate::capability::production_init::build_capability_policy(&rules, tree.clone())
                .unwrap();
        let tools = Arc::new(crate::tools::registry::ToolHandlerRegistry::default());
        let facade = ZahirFacade::new_with_specials_and_policy(
            tools.as_ref().clone(),
            tree.clone(),
            Default::default(),
            policy,
        );
        let provider = Arc::new(WaitingProvider::default());
        let mut registry = SearchRegistry::new("office");
        registry.add_provider("office".into(), provider.clone());
        let (_dir, vault) = vault_with_token();
        let handle =
            Arc::new(SearchHandle::new_projected(registry, vault, facade.clone()).unwrap());
        let reference = Reference {
            id: CapabilityId {
                namespace: SEARCH_PROVIDER_NAMESPACE.into(),
                name: "office".into(),
            },
            visibility: scope.visibility.clone(),
        };
        let tool = SearchTool::with_handle(handle.clone());
        let handler: Arc<dyn crate::tools::handlers::ToolHandler> =
            Arc::new(BuiltinHandler::new(SearchTool::NAME.into(), Arc::new(tool)));
        let descriptor = ToolCapabilityDescriptor::from_definition(&handler.definition(), 0);
        tools.register(descriptor, handler).unwrap();
        let mut loop_tools = LoopToolRegistry::new();
        loop_tools.bind_canonical_registry(tools.clone(), Arc::new(|_| true));
        assert!(loop_tools.bind_canonical_facade(facade.clone()));
        let entries = tools.entries_snapshot();
        let search_entry = &entries[SearchTool::NAME];
        loop_tools.register(Box::new(McpRegistryTool::from_registry_entry(
            search_entry.handler.clone(),
            &search_entry.descriptor,
        )));
        async fn call_tool(
            service: &ScopedToolService,
            call_id: String,
            providers: Vec<&str>,
        ) -> Result<ToolOutput, ToolError> {
            crate::approval::with_call_identity(
                Some(crate::approval::CallIdentity {
                    turn_id: crate::session::events::TurnId::nil(),
                    call_id,
                }),
                service.execute(
                    SearchTool::NAME,
                    serde_json::json!({
                        "query": "boundary test", "providers": providers,
                    }),
                ),
            )
            .await
        }

        let loop_tools = Arc::new(loop_tools);
        let allowed = std::collections::BTreeSet::from([SearchTool::NAME.to_owned()]);
        let restricted_tools = ScopedToolService::new(loop_tools.clone(), allowed.clone())
            .with_resource_visibility(VisibilityScope {
                allowed_ids: Some(vec!["other".into()]),
                ..Default::default()
            });
        for (index, providers) in [vec!["office"], Vec::new()].into_iter().enumerate() {
            let error = call_tool(
                &restricted_tools,
                format!("search-scope-{index}"),
                providers,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("outside the call scope"));
        }
        assert_eq!(provider.entered.load(Ordering::Relaxed), 0);
        let scoped_tools = ScopedToolService::new(loop_tools, allowed);

        let stale = facade.resolve(reference.clone()).unwrap();
        let snapshot = handle.snapshot();
        let routed = snapshot.get_provider("office").unwrap();
        tree.bump(LifetimeScope::Runtime).unwrap();
        let stale_result = SEARCH_LEASE
            .scope(
                stale,
                routed.search("stale owner", &SearchOptions::default()),
            )
            .await;
        assert!(stale_result.is_err());
        assert_eq!(provider.entered.load(Ordering::Relaxed), 0);

        let lease = facade.resolve(reference.clone()).unwrap();
        assert_eq!(
            facade
                .describe_owned_resources(
                    &scope,
                    crate::capability::owned_resource::ResourceAudience::Operator
                )
                .len(),
            1
        );
        let previous = handle.snapshot();
        let opts = SearchOptions::default();
        let (result, ()) =
            tokio::join!(handle.search_provider(&lease, "in flight", &opts), async {
                provider.started.notified().await;
                for (index, providers) in [vec!["office"], Vec::new()].into_iter().enumerate() {
                    let result =
                        call_tool(&scoped_tools, format!("search-policy-{index}"), providers).await;
                    assert!(result
                        .unwrap_err()
                        .to_string()
                        .contains("Search provider policy denied invocation"));
                }
                assert_eq!(provider.entered.load(Ordering::Relaxed), 1);
                assert!(handle.apply_config(&Config {
                    search: Some(ddg_config(5)),
                    ..Config::default()
                }));
                assert!(facade.resolve(reference).is_err());
                assert!(facade.validate_lease(&lease).is_err());
                assert!(handle
                    .search_provider(&lease, "stale lease", &opts)
                    .await
                    .is_err());
                let retired = previous.get_provider("office").unwrap();
                assert!(retired.search("stale route", &opts).await.is_err());
                assert!(previous.publication.as_ref().unwrap().admit().is_err());
                let current = facade.describe_owned_resources(
                    &scope,
                    crate::capability::owned_resource::ResourceAudience::Operator,
                );
                assert_eq!(
                    current
                        .iter()
                        .map(|item| item.descriptor.id.name.as_str())
                        .collect::<Vec<_>>(),
                    ["ddg"]
                );
                provider.finish.notify_one();
            });
        assert_eq!(result.unwrap().results[0].title, "in flight");
        assert_eq!(provider.entered.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn exhausted_catalog_withdrawal_clears_search_routes_and_authority() {
        use crate::capability::facade::Scope;
        use crate::capability::owned_resource::ResourceAudience;
        use crate::capability::ownership::OwnershipTree;
        use crate::capability::provider_registry::ProviderRegistry;

        let providers = ProviderRegistry::new();
        let facade = ZahirFacade::new_with_providers(
            Default::default(),
            Arc::new(OwnershipTree::new()),
            providers.clone(),
        );
        let (_dir, vault) = vault_with_token();
        let handle = SearchHandle::new_projected(
            SearchRegistry::unconfigured(Some("fixture-secret")),
            vault,
            facade.clone(),
        )
        .unwrap();
        let visible =
            || facade.describe_owned_resources(&Scope::default(), ResourceAudience::Operator);
        assert_eq!(visible().len(), 1);
        providers.exhaust_revision_for_test();
        let mut bindings = handle.bindings.lock().unwrap();
        handle
            .publish(SearchRegistry::new("none"), &mut bindings, false)
            .unwrap();
        assert!(bindings.tokens.is_empty());
        assert!(visible().is_empty());
        assert_eq!(providers.entries().len(), 1);
        assert!(handle.snapshot().get_provider("tavily").is_none());
    }

    #[test]
    fn projected_config_conflict_keeps_the_previous_routes_and_catalogue() {
        use crate::capability::descriptor::CapabilityId;
        use crate::capability::facade::{Reference, Scope};
        use crate::capability::ownership::{LifetimeScope, OwnerRef, OwnershipTree};

        let tree = Arc::new(OwnershipTree::new());
        let facade = ZahirFacade::new(Default::default(), tree.clone());
        let (_dir, vault) = vault_with_token();
        let handle = SearchHandle::new_projected(
            SearchRegistry::unconfigured(Some("fixture-secret")),
            vault,
            facade.clone(),
        )
        .unwrap();
        let id = |name: &str| CapabilityId {
            namespace: SEARCH_PROVIDER_NAMESPACE.into(),
            name: name.into(),
        };
        let original = handle.snapshot();
        let tavily = Reference {
            id: id("tavily"),
            visibility: Default::default(),
        };
        let lease = facade.resolve(tavily.clone()).unwrap();
        use sha2::{Digest, Sha256};
        let schema = serde_json::to_vec(crate::search::search_provider_schema()).unwrap();
        let legacy: [u8; 32] = Sha256::digest(schema).into();
        assert_eq!(lease.descriptor.schema.fingerprint, legacy);
        tree.register(
            id("ddg"),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            Default::default(),
        )
        .unwrap();
        assert!(!handle.apply_config(&Config {
            search: Some(ddg_config(5)),
            ..Config::default()
        }));
        assert!(Arc::ptr_eq(&original, &handle.snapshot()));
        assert_eq!(facade.resolve(tavily).unwrap(), lease);
        assert_eq!(
            facade
                .describe_owned_resources(
                    &Scope::default(),
                    crate::capability::owned_resource::ResourceAudience::Operator
                )
                .into_iter()
                .map(|row| row.descriptor)
                .collect::<Vec<_>>(),
            [lease.descriptor]
        );
    }

    /// The whole point of the handle: a config write swaps the registry, and
    /// the tool's very next snapshot reads the new generation — no restart.
    #[test]
    fn apply_config_swaps_the_registry_the_next_snapshot_reads() {
        let (_dir, vault) = vault_with_token();
        let handle = SearchHandle::new(Arc::new(SearchRegistry::new("none")), vault);

        let cfg = Config {
            search: Some(ddg_config(9)),
            ..Config::default()
        };

        assert!(handle.apply_config(&cfg), "a buildable config must land");
        assert_eq!(handle.snapshot().default_options().max_results, 9);
    }

    /// A live apply must reach through the vault for keys the patched config
    /// provably does not carry (`api_key` is `skip_serializing`). Stored key
    /// in, hydrated backend out — a keyless rebuild would have skipped the
    /// backend and produced the empty-registry fallback instead.
    #[test]
    fn apply_config_re_resolves_backend_keys_from_the_vault() {
        let (_dir, vault) = vault_with_token();
        vault
            .store_secret("search:tavily", "tvly-test-key")
            .expect("store");
        let handle = SearchHandle::new(Arc::new(SearchRegistry::new("none")), vault);

        let mut search = ddg_config(5);
        search.default_provider = "tavily".to_string();
        search.backends.insert(
            "tavily".to_string(),
            SearchBackendConfig {
                provider_type: "tavily".to_string(),
                api_key: None, // as a patched config always arrives
                base_url: None,
                engine_id: None,
                engines: None,
                min_request_interval_ms: None,
                verified: false,
                allow_private_upstream: false,
            },
        );
        let cfg = Config {
            search: Some(search),
            ..Config::default()
        };

        assert!(handle.apply_config(&cfg));
        assert!(
            handle.snapshot().get_provider("tavily").is_some(),
            "the vault-held key must have constructed the backend"
        );
    }

    /// The honest-failure half: when the vault cannot be read (no token
    /// loaded — the state `SharedTokenManager::get_secret` errors on), the
    /// old registry keeps serving and the caller is told the apply did not
    /// happen, so the write surface downgrades to `Restart` instead of
    /// reporting a swap that never occurred.
    #[test]
    fn a_rebuild_that_cannot_resolve_its_secrets_keeps_the_old_registry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(SecurityStore::in_memory().expect("store"));
        // No `generate_token`: every `get_secret` errors.
        let vault = Arc::new(SharedTokenManager::new(store, dir.path().join("t.vault")));
        std::mem::forget(dir);

        let initial = Arc::new(SearchRegistry::new("none"));
        let handle = SearchHandle::new(Arc::clone(&initial), vault);

        let mut search = ddg_config(5);
        // A keyless keyed backend forces the vault read that fails.
        search.backends.insert(
            "tavily".to_string(),
            SearchBackendConfig {
                provider_type: "tavily".to_string(),
                api_key: None,
                base_url: None,
                engine_id: None,
                engines: None,
                min_request_interval_ms: None,
                verified: false,
                allow_private_upstream: false,
            },
        );
        let cfg = Config {
            search: Some(search),
            ..Config::default()
        };

        assert!(
            !handle.apply_config(&cfg),
            "a registry that could not be built correctly must not be stored"
        );
        assert!(
            Arc::ptr_eq(&handle.snapshot(), &initial),
            "the previous generation must still be serving"
        );
    }

    /// See `session::service::tests::the_accessor_exposes_this_handle_to_the_roster`
    /// for why this asserts through the accessor rather than the static.
    #[test]
    fn the_accessor_exposes_this_handle_to_the_roster() {
        let slot = global_search_handle_slot();
        assert_eq!(slot.id(), "search/registry-handle");
        assert!(matches!(slot.missing(), MissingSemantics::ConsumerDecides));
    }
}
