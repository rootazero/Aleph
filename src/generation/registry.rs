use crate::capability::resource_set::{ResourceLease, ResourceSet, ResourceSpec};
use crate::capability::zahir_facade::ZahirFacade;
use crate::config::types::generation::{GenerationConfig, GenerationProviderConfig};
use crate::gateway::security::SharedTokenManager;
/// Registry for managing generation providers
///
/// This module provides a registry to store and retrieve generation providers by name.
/// It supports filtering providers by generation type and provides convenient lookup methods.
///
/// # Example
///
/// ```rust,ignore
/// use alephcore::generation::{
///     GenerationProviderRegistry, GenerationType, MockGenerationProvider,
/// };
/// use std::sync::Arc;
///
/// let mut registry = GenerationProviderRegistry::new();
///
/// // Register a provider
/// let provider = Arc::new(MockGenerationProvider::new("dalle"));
/// registry.register("dalle".to_string(), provider).unwrap();
///
/// // Retrieve by name
/// let provider = registry.get("dalle").unwrap();
///
/// // Get providers supporting a specific type
/// let image_providers = registry.providers_for_type(GenerationType::Image);
/// ```
use crate::generation::error::{GenerationError, GenerationResult};
use crate::generation::types::GenerationType;
use crate::generation::{
    GenerationOutput, GenerationProgress, GenerationProvider, GenerationRequest, VoiceInfo,
};
use crate::sync_primitives::{Arc, RwLock};
use hmac::{digest::KeyInit, Hmac, Mac};
use sha2::Sha256;
use std::collections::HashMap;
use std::{future::Future, pin::Pin, sync::OnceLock};
use uuid::Uuid;

/// The lease and the exact implementation it authorizes travel together,
/// including through cached handles and every alias. Check on first poll.
struct AdmittedProvider {
    lease: ResourceLease,
    provider: Arc<dyn GenerationProvider>,
}

impl AdmittedProvider {
    fn admit(&self) -> GenerationResult<crate::capability::policy_runtime::RunningCapabilityCall> {
        self.lease.begin().map_err(|_| {
            GenerationError::provider(
                "Generation provider is no longer authorized",
                Some(403),
                self.name(),
            )
        })
    }
}

type ProviderCall<'a, T> = Pin<Box<dyn Future<Output = GenerationResult<T>> + Send + 'a>>;

impl GenerationProvider for AdmittedProvider {
    fn generate(&self, request: GenerationRequest) -> ProviderCall<'_, GenerationOutput> {
        Box::pin(async move {
            let _admission = self.admit()?;
            self.provider.generate(request).await
        })
    }
    fn check_progress(&self, job_id: &str) -> ProviderCall<'_, GenerationProgress> {
        let id = job_id.to_owned();
        Box::pin(async move {
            let _admission = self.admit()?;
            self.provider.check_progress(&id).await
        })
    }
    fn cancel(&self, job_id: &str) -> ProviderCall<'_, ()> {
        let id = job_id.to_owned();
        Box::pin(async move {
            let _admission = self.admit()?;
            self.provider.cancel(&id).await
        })
    }
    fn edit_image(&self, request: GenerationRequest) -> ProviderCall<'_, GenerationOutput> {
        Box::pin(async move {
            let _admission = self.admit()?;
            self.provider.edit_image(request).await
        })
    }
    fn name(&self) -> &str {
        self.provider.name()
    }
    fn supported_types(&self) -> Vec<GenerationType> {
        self.provider.supported_types()
    }
    fn supports(&self, kind: GenerationType) -> bool {
        self.provider.supports(kind)
    }
    fn color(&self) -> &str {
        self.provider.color()
    }
    fn default_model(&self) -> Option<&str> {
        self.provider.default_model()
    }
    fn supports_image_editing(&self) -> bool {
        self.provider.supports_image_editing()
    }
    fn list_voices(&self) -> Vec<VoiceInfo> {
        let Ok(_admission) = self.admit() else {
            return Vec::new();
        };
        self.provider.list_voices()
    }
}

#[derive(PartialEq)]
struct EffectiveInput {
    config: GenerationProviderConfig,
    credential: Option<[u8; 32]>,
    modality: GenerationType,
}

impl EffectiveInput {
    fn digest(key: &str) -> [u8; 32] {
        static KEY: OnceLock<[u8; 32]> = OnceLock::new();
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(KEY.get_or_init(rand::random))
            .expect("HMAC accepts a 32-byte key");
        mac.update(key.as_bytes());
        mac.finalize().into_bytes().into()
    }

    fn new(config: &GenerationProviderConfig, modality: GenerationType) -> Self {
        let mut config = config.clone();
        let credential = config.api_key.take().as_deref().map(Self::digest);
        config.verified = false;
        config.timeout_seconds = config.request_timeout_secs();
        Self {
            config,
            credential,
            modality,
        }
    }
}

#[derive(Clone)]
struct Installed {
    provider: Arc<dyn GenerationProvider>,
    revision: Uuid,
    input: Option<Arc<EffectiveInput>>,
    lease: Option<ResourceLease>,
}

/// Prepared without holding the live registry's write lock.
pub(crate) struct GenerationUpdate {
    expected: Uuid,
    candidate: GenerationProviderRegistry,
    revoked: Vec<String>,
    vault_inputs: HashMap<String, Option<[u8; 32]>>,
}

impl GenerationUpdate {
    pub(crate) fn expect_stored_key(&mut self, name: &str, key: &str) {
        self.vault_inputs
            .insert(name.to_owned(), Some(EffectiveInput::digest(key)));
        // An empty inline key usually means hydrate from the vault. When the
        // write itself blanks the vault, that fallback credential is retired.
        if key.trim().is_empty()
            && self
                .candidate
                .providers
                .get(name)
                .and_then(|entry| entry.input.as_ref())
                .is_some_and(|input| input.config.provider_type != crate::LOCAL_PROVIDER_TYPE)
        {
            self.candidate.remove(name);
            self.revoked.push(name.to_owned());
        }
    }

    /// The config guard spans preparation and publication. Pin the vault
    /// snapshot too, so a delayed candidate cannot reinstall a revoked key.
    pub(crate) fn commit(
        mut self,
        registry: &RwLock<GenerationProviderRegistry>,
        vault: &SharedTokenManager,
    ) -> Result<(), String> {
        let specs = self.candidate.specs();
        vault.with_secret_reader(|read| {
            let mut stale = false;
            for (name, expected) in &self.vault_inputs {
                match read(&format!("gen:{name}")) {
                    Ok(secret)
                        if secret
                            .as_ref()
                            .map(|key| EffectiveInput::digest(key.expose()))
                            == *expected => {}
                    Ok(_) => {
                        stale = true;
                        self.revoked.push(name.clone());
                    }
                    Err(_) => stale = true,
                }
            }
            let mut live = registry
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if live.revision != self.expected {
                return Err("Generation source changed during preparation".into());
            }
            if stale {
                live.revoke_primaries(self.revoked);
                return Err("Generation credentials changed during preparation".into());
            }
            if let Err(error) = live.publish(self.candidate, specs) {
                live.revoke_primaries(self.revoked);
                return Err(error);
            }
            Ok(())
        })
    }
}

/// Registry for managing generation providers
///
/// Stores generation providers indexed by name and provides methods for:
/// - Registering and removing providers
/// - Looking up providers by name
/// - Filtering providers by supported generation types
///
/// # Thread Safety
///
/// The registry itself is not thread-safe. For concurrent access,
/// wrap it in an `Arc<RwLock<GenerationProviderRegistry>>`.
pub struct GenerationProviderRegistry {
    providers: HashMap<String, Installed>,
    resources: Option<ResourceSet>,
    closed: bool,
    revision: Uuid,
    /// Canonical-name → config-name index. The primary table is keyed by the
    /// user's config section name (preserving multi-instance setups like
    /// `dalle-prod` / `dalle-dev`), but every provider also answers to its
    /// canonical [`GenerationProvider::name`] (e.g. `"openai-image"`). Log
    /// lines emitted by the provider itself carry the canonical name while
    /// registry-side logs carry the config name — this index is what lets
    /// the two be correlated during incident triage.
    canonical_index: HashMap<String, String>,
    /// The operator's "set as default" choice per generation type.
    ///
    /// The Panel writes `default_image_provider` / `default_video_provider` /
    /// … and renders the badge, but the generation tools used to pick the
    /// alphabetically first provider of the right type instead, so the choice
    /// never reached the call. The registry is the one place that knows both
    /// the registered providers and the configured defaults, so the default
    /// lives here.
    defaults: HashMap<GenerationType, String>,
}

/// The vault and config writers refer back to the service-owned registry.
/// Neither may keep the service alive or create a second provider collection.
pub(crate) struct GenerationBinding {
    config: std::sync::Weak<tokio::sync::RwLock<crate::Config>>,
    registry: std::sync::Weak<RwLock<GenerationProviderRegistry>>,
}

impl GenerationBinding {
    pub(crate) async fn lock_config(
        &self,
    ) -> Result<tokio::sync::OwnedRwLockWriteGuard<crate::Config>, String> {
        let config = self
            .config
            .upgrade()
            .ok_or("Generation configuration closed")?;
        Ok(config.write_owned().await)
    }

    /// Keep the service registry alive across the caller's save. The returned
    /// commit rechecks the original registry revision and vault inputs.
    pub(crate) fn preview<'a>(
        &self,
        config: &crate::Config,
        vault: &'a SharedTokenManager,
    ) -> Result<impl FnOnce() -> Result<(), String> + 'a, String> {
        let registry = self.registry.upgrade().ok_or("Generation source closed")?;
        let update = GenerationProviderRegistry::preview(&registry, &config.generation, vault)?;
        Ok(move || update.commit(&registry, vault))
    }

    pub(crate) fn reconcile(
        &self,
        config: &crate::Config,
        vault: &SharedTokenManager,
    ) -> Result<(), String> {
        let registry = self.registry.upgrade().ok_or("Generation source closed")?;
        GenerationProviderRegistry::reconcile(&registry, &config.generation, vault, false)
    }
}

impl GenerationProviderRegistry {
    /// Attach the real config and vault writers under the caller's boot read guard.
    pub fn mount(
        config: &Arc<tokio::sync::RwLock<crate::Config>>,
        current: &GenerationConfig,
        vault: &SharedTokenManager,
        facade: Arc<ZahirFacade>,
    ) -> Result<Arc<RwLock<Self>>, String> {
        let registry = Arc::new(RwLock::new(Self::new_projected(facade)));
        vault
            .generation
            .set(GenerationBinding {
                config: Arc::downgrade(config),
                registry: Arc::downgrade(&registry),
            })
            .map_err(|_| "Generation source already bound")?;
        Self::reconcile(&registry, current, vault, true)?;
        Ok(registry)
    }

    /// Create a new empty provider registry
    ///
    /// # Example
    ///
    /// ```rust
    /// use alephcore::generation::GenerationProviderRegistry;
    ///
    /// let registry = GenerationProviderRegistry::new();
    /// assert!(registry.is_empty());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self {
            providers: HashMap::new(),
            resources: None,
            closed: false,
            revision: Uuid::new_v4(),
            canonical_index: HashMap::new(),
            defaults: HashMap::new(),
        }
    }

    /// Create the runtime source. Standalone registries remain usable by fixtures.
    pub fn new_projected(facade: Arc<ZahirFacade>) -> Self {
        Self {
            resources: Some(ResourceSet::new(
                facade,
                "aleph/generation/providers",
                "generation.provider",
            )),
            ..Self::new()
        }
    }

    fn snapshot(&self) -> Self {
        Self {
            providers: self.providers.clone(),
            resources: None,
            closed: self.closed,
            revision: self.revision,
            canonical_index: self.canonical_index.clone(),
            defaults: self.defaults.clone(),
        }
    }

    fn specs(&self) -> Vec<ResourceSpec> {
        self.providers
            .iter()
            .map(|(name, entry)| {
                ResourceSpec::new(
                    name.clone(),
                    entry.revision,
                    serde_json::json!({
                        "modalities": entry.provider.supported_types(), "status": "ready",
                    }),
                )
            })
            .collect()
    }

    fn publish(&mut self, mut candidate: Self, specs: Vec<ResourceSpec>) -> Result<(), String> {
        let same_instances = self.providers.len() == candidate.providers.len()
            && candidate.providers.iter().all(|(name, entry)| {
                self.providers
                    .get(name)
                    .is_some_and(|prior| prior.revision == entry.revision)
            });
        if same_instances
            && candidate.defaults == self.defaults
            && candidate.canonical_index == self.canonical_index
        {
            return Ok(());
        }
        let resources = self
            .resources
            .as_ref()
            .ok_or("Generation projection unavailable")?;
        resources.publish(specs, |leases| {
            for (name, entry) in &mut candidate.providers {
                if self
                    .providers
                    .get(name)
                    .is_none_or(|prior| prior.revision != entry.revision)
                {
                    entry.lease = Some(leases[name].clone());
                    entry.provider = Arc::new(AdmittedProvider {
                        provider: entry.provider.clone(),
                        lease: leases[name].clone(),
                    });
                }
            }
            std::mem::swap(&mut self.providers, &mut candidate.providers);
            std::mem::swap(&mut self.canonical_index, &mut candidate.canonical_index);
            std::mem::swap(&mut self.defaults, &mut candidate.defaults);
            self.revision = candidate.revision;
        })
    }

    /// Pin the exact lease while the caller still holds its configuration snapshot.
    pub(crate) fn endpoint_lease(
        &self,
        name: &str,
        provider_type: &str,
        base_url: Option<&str>,
        key: Option<&str>,
    ) -> Option<ResourceLease> {
        let entry = self.providers.get(name)?;
        let input = entry.input.as_ref()?;
        if super::providers::canonical_provider_type(&input.config.provider_type)
            != super::providers::canonical_provider_type(provider_type)
            || input.config.base_url.as_deref() != base_url
            || input.credential != key.map(EffectiveInput::digest)
        {
            return None;
        }
        entry.lease.clone()
    }

    pub(crate) fn voices_lease(
        &self,
        name: &str,
        config: &GenerationProviderConfig,
        key: Option<&str>,
    ) -> Option<ResourceLease> {
        let installed = &self.providers.get(name)?.input.as_ref()?.config;
        // None selects the URL derived from the base. It is never a wildcard.
        if installed.voices_url != config.voices_url {
            return None;
        }
        self.endpoint_lease(name, &config.provider_type, config.base_url.as_deref(), key)
    }

    /// Close permanently, including when outstanding tools retain the registry.
    pub fn shutdown(&mut self) {
        self.closed = true;
        self.clear();
        self.resources = None;
    }

    fn revoke_primaries(&mut self, names: Vec<String>) {
        for name in names {
            if self.providers.contains_key(&name) {
                self.remove(&name);
            }
        }
    }

    /// Reconcile an already authoritative source, including after a lagged event.
    pub fn reconcile(
        registry: &RwLock<Self>,
        generation: &GenerationConfig,
        vault: &SharedTokenManager,
        boot: bool,
    ) -> Result<(), String> {
        Self::prepare(registry, generation, vault, boot, true)?.commit(registry, vault)
    }

    /// A proposed management edit has not yet committed any revocation.
    pub(crate) fn preview(
        registry: &RwLock<Self>,
        generation: &GenerationConfig,
        vault: &SharedTokenManager,
    ) -> Result<GenerationUpdate, String> {
        Self::prepare(registry, generation, vault, false, false)
    }

    fn prepare(
        registry: &RwLock<Self>,
        generation: &GenerationConfig,
        vault: &SharedTokenManager,
        boot: bool,
        authoritative: bool,
    ) -> Result<GenerationUpdate, String> {
        let prior = registry
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot();
        if prior.closed {
            return Err("Generation source closed".into());
        }
        let mut candidate = Self::new();
        let mut revoked = Vec::new();
        // Stable sorting keeps the configured order of modality attempts per primary.
        let mut entries = generation.merged_providers();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut vault_inputs = HashMap::new();
        let mut unreadable = std::collections::HashSet::new();
        vault.with_secret_reader(|read| {
            for (name, config, _) in &mut entries {
                if !config.enabled || config.provider_type == crate::LOCAL_PROVIDER_TYPE {
                    continue;
                }
                if config.api_key.as_deref().is_none_or(str::is_empty) {
                    match read(&format!("gen:{name}")) {
                        Ok(secret) => {
                            config.api_key = secret.map(|s| s.expose().to_owned());
                            vault_inputs.insert(
                                name.clone(),
                                config.api_key.as_deref().map(EffectiveInput::digest),
                            );
                        }
                        Err(_) => {
                            unreadable.insert(name.clone());
                        }
                    }
                }
            }
        });
        let mut enabled = std::collections::HashSet::new();
        for (name, config, kind) in entries {
            if !config.enabled || candidate.providers.contains_key(&name) {
                continue;
            }
            if unreadable.contains(&name) {
                enabled.insert(name);
                continue;
            }
            if config.provider_type != crate::LOCAL_PROVIDER_TYPE
                && config
                    .api_key
                    .as_deref()
                    .is_none_or(|key| key.trim().is_empty())
            {
                continue;
            }
            enabled.insert(name.clone());
            let input = EffectiveInput::new(&config, kind);
            let old = prior.providers.get(&name);
            if old
                .and_then(|old| old.input.as_ref())
                .is_some_and(|old| old.credential.is_some() && old.credential != input.credential)
            {
                revoked.push(name.clone());
            }
            let installed = if let Some(old) =
                old.filter(|old| old.input.as_deref() == Some(&input))
            {
                old.clone()
            } else {
                let Ok(provider) =
                    crate::generation::providers::create_provider(&name, &config, kind)
                else {
                    tracing::warn!(provider = %name, modality = %kind, "Generation adapter rejected modality");
                    continue;
                };
                Installed {
                    provider,
                    revision: Uuid::new_v4(),
                    input: Some(Arc::new(input)),
                    lease: None,
                }
            };
            candidate.insert(name, installed);
        }
        revoked.extend(
            prior
                .providers
                .keys()
                .filter(|name| !enabled.contains(*name))
                .cloned(),
        );
        if !boot && enabled.len() != candidate.providers.len() {
            if authoritative {
                let mut live = registry
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if live.revision == prior.revision {
                    live.revoke_primaries(revoked);
                }
            }
            return Err("Generation provider preparation failed".into());
        }
        for (kind, default) in [
            (GenerationType::Image, &generation.default_image_provider),
            (GenerationType::Video, &generation.default_video_provider),
            (GenerationType::Speech, &generation.default_speech_provider),
            (GenerationType::Audio, &generation.default_audio_provider),
            (
                GenerationType::Transcription,
                &generation.default_transcription_provider,
            ),
        ] {
            if let Some(name) = default.as_deref().filter(|s| !s.is_empty()) {
                candidate.set_default_provider(kind, name);
            }
        }
        Ok(GenerationUpdate {
            expected: prior.revision,
            candidate,
            revoked,
            vault_inputs,
        })
    }

    /// Register a provider with a unique name
    ///
    /// # Arguments
    ///
    /// * `name` - Unique identifier for the provider
    /// * `provider` - Arc-wrapped provider implementation
    ///
    /// # Returns
    ///
    /// * `Ok(())` - Provider registered successfully
    /// * `Err(GenerationError)` - Provider name already exists
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{GenerationProviderRegistry, MockGenerationProvider};
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// let provider = Arc::new(MockGenerationProvider::new("dalle"));
    ///
    /// // First registration succeeds
    /// registry.register("dalle".to_string(), provider.clone()).unwrap();
    ///
    /// // Duplicate registration fails
    /// let result = registry.register("dalle".to_string(), provider);
    /// assert!(result.is_err());
    /// ```
    pub fn register(
        &mut self,
        name: String,
        provider: Arc<dyn GenerationProvider>,
    ) -> GenerationResult<()> {
        if self.closed {
            return Err(GenerationError::provider(
                "Generation source closed",
                None,
                name,
            ));
        }
        if self.providers.contains_key(&name) {
            // A duplicate registration is a config bug (e.g. two
            // `[generation.openai_image]` sections), not an internal
            // failure — the dedicated variant maps to `invalid_config`
            // with actionable guidance instead of "please try again".
            return Err(GenerationError::DuplicateProvider { name });
        }
        let installed = Installed {
            provider,
            revision: Uuid::new_v4(),
            input: None,
            lease: None,
        };
        if self.resources.is_some() {
            let mut candidate = self.snapshot();
            candidate.revision = Uuid::new_v4();
            candidate.insert(name, installed);
            let specs = candidate.specs();
            return self.publish(candidate, specs).map_err(|_| {
                GenerationError::provider(
                    "Generation provider registration failed",
                    None,
                    "generation",
                )
            });
        }
        self.insert(name, installed);
        self.revision = Uuid::new_v4();
        Ok(())
    }

    fn insert(&mut self, name: String, installed: Installed) {
        // Index the canonical name so `get("openai-image")` resolves the
        // provider registered as config section `"dalle"`. First registration
        // of a canonical name wins: two config sections backed by the same
        // provider type (multi-instance) keep their primary entries, and the
        // canonical lookup deterministically resolves to the FIRST one
        // registered (with a warn so the ambiguity is observable).
        let canonical = installed.provider.name().to_string();
        if canonical != name {
            match self.canonical_index.entry(canonical) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(name.clone());
                }
                std::collections::hash_map::Entry::Occupied(existing) => {
                    tracing::warn!(
                        canonical = %existing.key(),
                        kept = %existing.get(),
                        ignored = %name,
                        "canonical name already claimed by another config section; \
                         canonical lookup keeps the first registration"
                    );
                }
            }
        }
        self.providers.insert(name, installed);
    }

    /// Get a provider by name
    ///
    /// # Arguments
    ///
    /// * `name` - Provider name to look up
    ///
    /// # Returns
    ///
    /// * `Some(Arc<dyn GenerationProvider>)` - Provider found
    /// * `None` - Provider not found
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{GenerationProviderRegistry, MockGenerationProvider};
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// registry.register(
    ///     "dalle".to_string(),
    ///     Arc::new(MockGenerationProvider::new("dalle"))
    /// ).unwrap();
    ///
    /// let provider = registry.get("dalle");
    /// assert!(provider.is_some());
    ///
    /// let missing = registry.get("nonexistent");
    /// assert!(missing.is_none());
    /// ```
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn GenerationProvider>> {
        self.lookup(name).map(|(_, entry)| entry.provider.clone())
    }

    fn lookup(&self, name: &str) -> Option<(&String, &Installed)> {
        self.providers.get_key_value(name).or_else(|| {
            self.providers
                .get_key_value(self.canonical_index.get(name)?)
        })
    }

    /// Get a provider by name or return an error
    ///
    /// This is a convenience method that returns an error instead of `None`.
    ///
    /// # Arguments
    ///
    /// * `name` - Provider name to look up
    ///
    /// # Returns
    ///
    /// * `Ok(Arc<dyn GenerationProvider>)` - Provider found
    /// * `Err(GenerationError)` - Provider not found
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{GenerationProviderRegistry, MockGenerationProvider};
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// registry.register(
    ///     "dalle".to_string(),
    ///     Arc::new(MockGenerationProvider::new("dalle"))
    /// ).unwrap();
    ///
    /// let provider = registry.get_or_err("dalle").unwrap();
    /// assert_eq!(provider.name(), "dalle");
    ///
    /// let result = registry.get_or_err("nonexistent");
    /// assert!(result.is_err());
    /// ```
    #[cfg(test)]
    pub(crate) fn get_or_err(&self, name: &str) -> GenerationResult<Arc<dyn GenerationProvider>> {
        self.get(name).ok_or_else(|| {
            GenerationError::internal(format!("Provider '{name}' not found in registry"))
        })
    }

    /// Get all registered provider names in sorted order
    ///
    /// # Returns
    ///
    /// Vector of provider names sorted alphabetically
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{GenerationProviderRegistry, MockGenerationProvider};
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// registry.register("dalle".to_string(), Arc::new(MockGenerationProvider::new("dalle"))).unwrap();
    /// registry.register("midjourney".to_string(), Arc::new(MockGenerationProvider::new("midjourney"))).unwrap();
    ///
    /// let names = registry.names();
    /// assert_eq!(names, vec!["dalle", "midjourney"]);
    /// ```
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self.providers.keys().cloned().collect();
        names.sort();
        names
    }

    /// Check if a provider is registered
    ///
    /// # Arguments
    ///
    /// * `name` - Provider name to check
    ///
    /// # Returns
    ///
    /// `true` if provider exists, `false` otherwise
    ///
    /// `contains` agrees with [`Self::get`]: a provider registered under its
    /// config section name (e.g. `"dalle"`) is also reported as present when
    /// queried under its canonical name (e.g. `"openai-image"`), since `get`
    /// resolves through `canonical_index`. Without this parity, callers that
    /// guard on `contains` and then call `get(...).unwrap()` would silently
    /// miss the canonical-name alias and panic.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.providers.contains_key(name) || self.canonical_index.contains_key(name)
    }

    /// Get the number of registered providers
    #[must_use]
    pub fn len(&self) -> usize {
        self.providers.len()
    }

    /// Check if the registry is empty
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Get all providers that support a specific generation type
    ///
    /// # Arguments
    ///
    /// * `gen_type` - The generation type to filter by
    ///
    /// # Returns
    ///
    /// Vector of Arc-wrapped providers that support the given type
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{
    ///     GenerationProviderRegistry, GenerationType, MockGenerationProvider,
    /// };
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// registry.register("dalle".to_string(), Arc::new(MockGenerationProvider::new("dalle"))).unwrap();
    ///
    /// let image_providers = registry.providers_for_type(GenerationType::Image);
    /// assert_eq!(image_providers.len(), 1);
    /// ```
    #[must_use]
    pub fn providers_for_type(&self, gen_type: GenerationType) -> Vec<Arc<dyn GenerationProvider>> {
        self.iter()
            .map(|(_, provider)| provider)
            .filter(|p| p.supports(gen_type))
            .cloned()
            .collect()
    }

    /// Get names of all providers that support a specific generation type
    ///
    /// # Arguments
    ///
    /// * `gen_type` - The generation type to filter by
    ///
    /// # Returns
    ///
    /// Vector of provider names that support the given type (sorted)
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{
    ///     GenerationProviderRegistry, GenerationType, MockGenerationProvider,
    /// };
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// registry.register("dalle".to_string(), Arc::new(MockGenerationProvider::new("dalle"))).unwrap();
    ///
    /// let names = registry.names_for_type(GenerationType::Image);
    /// assert_eq!(names, vec!["dalle"]);
    /// ```
    #[must_use]
    pub fn names_for_type(&self, gen_type: GenerationType) -> Vec<String> {
        let mut names: Vec<_> = self
            .iter()
            .filter(|(_, p)| p.supports(gen_type))
            .map(|(name, _)| name.clone())
            .collect();
        names.sort_unstable();
        names
    }

    /// Remove a provider from the registry
    ///
    /// # Arguments
    ///
    /// * `name` - Provider name to remove (either config name or canonical name)
    ///
    /// # Returns
    ///
    /// * `Some(Arc<dyn GenerationProvider>)` - The removed provider
    /// * `None` - Provider was not found
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{GenerationProviderRegistry, MockGenerationProvider};
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// registry.register("dalle".to_string(), Arc::new(MockGenerationProvider::new("dalle"))).unwrap();
    ///
    /// let removed = registry.remove("dalle");
    /// assert!(removed.is_some());
    /// assert!(registry.is_empty());
    ///
    /// let not_found = registry.remove("nonexistent");
    /// assert!(not_found.is_none());
    /// ```
    pub fn remove(&mut self, name: &str) -> Option<Arc<dyn GenerationProvider>> {
        let (removed, primary_key) = if let Some(p) = self.providers.remove(name) {
            (p, name.to_string())
        } else {
            let primary = self.canonical_index.get(name).cloned()?;
            let p = self.providers.remove(&primary)?;
            (p, primary)
        };

        // Keep the canonical index consistent: drop the mapping only when it
        // points at the removed entry (a multi-instance sibling's mapping —
        // if any — was never claimed by this name in the first place).
        if let Some(resources) = &self.resources {
            resources.revoke(&primary_key);
        }
        self.revision = Uuid::new_v4();
        let removed = removed.provider;
        let canonical = removed.name();
        if self
            .canonical_index
            .get(canonical)
            .is_some_and(|v| v == &primary_key)
        {
            self.canonical_index.remove(canonical);
        }
        Some(removed)
    }

    /// Remove all providers from the registry
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use alephcore::generation::{GenerationProviderRegistry, MockGenerationProvider};
    /// use std::sync::Arc;
    ///
    /// let mut registry = GenerationProviderRegistry::new();
    /// registry.register("dalle".to_string(), Arc::new(MockGenerationProvider::new("dalle"))).unwrap();
    /// registry.register("midjourney".to_string(), Arc::new(MockGenerationProvider::new("midjourney"))).unwrap();
    ///
    /// registry.clear();
    /// assert!(registry.is_empty());
    /// ```
    pub fn clear(&mut self) {
        if let Some(resources) = &self.resources {
            if resources.publish(Vec::new(), |_| {}).is_err() {
                for name in self.providers.keys() {
                    resources.revoke(name);
                }
            }
        }
        self.revision = Uuid::new_v4();
        self.providers.clear();
        self.canonical_index.clear();
    }

    /// Get an iterator over all providers
    ///
    /// # Returns
    ///
    /// Iterator yielding (name, provider) pairs
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Arc<dyn GenerationProvider>)> {
        self.providers
            .iter()
            .map(|(name, entry)| (name, &entry.provider))
    }

    /// Get the list of voices available for a given provider
    ///
    /// # Arguments
    ///
    /// * `provider_id` - The provider name to query
    ///
    /// # Returns
    ///
    /// List of voices, or an empty vec if the provider is not found or has none.
    pub fn get_voices_for_provider(&self, provider_id: &str) -> Vec<VoiceInfo> {
        if let Some(provider) = self.get(provider_id) {
            let voices = provider.list_voices();
            if voices.is_empty() {
                tracing::debug!("Provider '{}' has no voices configured", provider_id);
            }
            return voices;
        }
        tracing::warn!("Provider '{}' not found in registry", provider_id);
        vec![]
    }

    /// Get the first provider that supports a generation type
    ///
    /// Useful for simple cases where you just need any provider for a type.
    /// When multiple providers support the type, the one with the
    /// lexicographically smallest name is returned, so the choice is
    /// deterministic regardless of `HashMap` iteration order.
    ///
    /// # Arguments
    ///
    /// * `gen_type` - The generation type to look for
    ///
    /// # Returns
    ///
    /// * `Some((name, provider))` - A provider that supports the type
    /// * `None` - No provider supports this type
    #[must_use]
    pub fn first_for_type(
        &self,
        gen_type: GenerationType,
    ) -> Option<(String, Arc<dyn GenerationProvider>)> {
        self.iter()
            .filter(|(_, p)| p.supports(gen_type))
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(name, p)| (name.clone(), p.clone()))
    }

    /// Record the provider the operator marked as the default for a type.
    ///
    /// The name is the provider's config section name (`dalle-prod`) or its
    /// canonical name (`dalle`) — [`Self::get`] resolves both.
    pub fn set_default_provider(&mut self, gen_type: GenerationType, provider_name: &str) {
        self.revision = Uuid::new_v4();
        self.defaults.insert(gen_type, provider_name.to_string());
    }

    /// The default provider for a type, if the operator picked one that is
    /// actually registered.
    ///
    /// A default that names an unregistered provider falls back to the caller
    /// (the tools fall back to [`Self::first_for_type`]) rather than failing
    /// the call: the provider may simply be disabled right now.
    #[must_use]
    pub fn default_for_type(
        &self,
        gen_type: GenerationType,
    ) -> Option<(String, Arc<dyn GenerationProvider>)> {
        let name = self.defaults.get(&gen_type)?;
        self.lookup(name)
            .filter(|(_, entry)| entry.provider.supports(gen_type))
            .map(|(primary, entry)| (primary.clone(), entry.provider.clone()))
    }
}

impl Default for GenerationProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::{GenerationRequest, MockGenerationProvider};

    fn create_test_provider(name: &str) -> Arc<dyn GenerationProvider> {
        Arc::new(MockGenerationProvider::new(name))
    }

    #[tokio::test]
    async fn generation_alias_keeps_primary() {
        use crate::capability::facade::Scope;
        use crate::capability::owned_resource::ResourceAudience;
        use crate::capability::ownership::OwnershipTree;
        use crate::capability::zahir_facade::ZahirFacade;

        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let visible =
            || facade.describe_owned_resources(&Scope::default(), ResourceAudience::Operator);
        let mut registry = GenerationProviderRegistry::new_projected(facade.clone());
        let install = || {
            Arc::new(
                MockGenerationProvider::new("alias")
                    .with_types(vec![GenerationType::Image, GenerationType::Video]),
            )
        };
        registry.register("primary".into(), install()).unwrap();
        registry.set_default_provider(GenerationType::Video, "primary");
        let alias = registry.get("alias").unwrap();
        registry.set_default_provider(GenerationType::Image, "alias");
        assert_eq!(
            registry.default_for_type(GenerationType::Image).unwrap().0,
            "primary"
        );
        assert!(Arc::ptr_eq(
            &alias,
            &registry.default_for_type(GenerationType::Video).unwrap().1
        ));
        assert!(Arc::ptr_eq(&alias, registry.iter().next().unwrap().1));
        let binding_count = visible().len();
        assert_eq!(binding_count, 1);
        assert_eq!(visible()[0].descriptor.id.name, "primary");
        alias
            .generate(GenerationRequest::image("before"))
            .await
            .unwrap();
        registry
            .register("alias".into(), create_test_provider("other"))
            .unwrap();
        assert_eq!(registry.get("alias").unwrap().name(), "other");
        registry.remove("alias").unwrap();
        assert!(Arc::ptr_eq(&alias, &registry.get("alias").unwrap()));
        let pending = alias.generate(GenerationRequest::image("queued"));
        registry.remove("alias").unwrap();
        registry.register("primary".into(), install()).unwrap();
        let old_alias_call = pending.await;
        assert!(old_alias_call.is_err());
        let replacement = registry.get("primary").unwrap();
        replacement
            .generate(GenerationRequest::image("after"))
            .await
            .unwrap();
        registry.clear();
        let live_count = visible().len();
        assert_eq!(live_count, 0);
        assert!(replacement
            .generate(GenerationRequest::image("cleared"))
            .await
            .is_err());
        registry.register("primary".into(), install()).unwrap();
        let last = registry.get("alias").unwrap();
        drop(registry);
        assert!(visible().is_empty());
        assert!(last
            .generate(GenerationRequest::image("closed"))
            .await
            .is_err());
    }

    #[test]
    fn aliases_follow_primary_revocation() {
        use crate::capability::ownership::OwnershipTree;

        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let mut registry = GenerationProviderRegistry::new_projected(facade);
        registry
            .register("primary".into(), create_test_provider("alias"))
            .unwrap();
        let lease = |name| registry.lookup(name).unwrap().1.lease.clone().unwrap();
        let primary = lease("primary");
        let alias = lease("alias");

        // Publishing without the alias differs from removing the primary by alias.
        let mut next = registry.snapshot();
        next.canonical_index.remove("alias").unwrap();
        let specs = next.specs();
        registry.publish(next, specs).unwrap();
        assert!(registry.get("alias").is_none());
        assert!(registry.get("primary").is_some());
        assert!(primary.begin().is_ok());
        assert!(alias.begin().is_ok());

        registry.remove("primary").unwrap();
        assert!(alias.begin().is_err());
        assert!(primary.begin().is_err());
    }

    #[test]
    fn generation_reconcile_retains_instances_and_distinguishes_revocation_from_preview() {
        use crate::capability::ownership::OwnershipTree;
        use crate::gateway::security::SecurityStore;
        let dir = tempfile::TempDir::new().unwrap();
        let vault = SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        );
        vault.generate_token().unwrap();
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let registry = RwLock::new(GenerationProviderRegistry::new_projected(facade));
        let mut generation = GenerationConfig::default();
        let mut local = GenerationProviderConfig::new(crate::LOCAL_PROVIDER_TYPE);
        local.api_key = Some(String::new());
        generation.speech_providers.insert("local".into(), local);
        generation
            .image_providers
            .insert("alpha".into(), GenerationProviderConfig::new("openai"));
        generation
            .image_providers
            .insert("beta".into(), GenerationProviderConfig::new("openai"));
        let mut rejected = GenerationProviderConfig::new("openai_compat");
        rejected.api_key = Some("fixture-c".into());
        generation
            .image_providers
            .insert("rejected".into(), rejected);
        vault.store_secret("gen:alpha", "fixture-a").unwrap();
        GenerationProviderRegistry::reconcile(&registry, &generation, &vault, true).unwrap();
        let get = |name: &str| registry.read().unwrap().get(name);
        assert!(get("rejected").is_none());
        generation.image_providers.remove("rejected");
        assert!(get("local").is_some());
        assert!(get("beta").is_none());
        let alpha = get("alpha").unwrap();
        vault.store_secret("gen:beta", "fixture-b").unwrap();
        let reload = |g: &GenerationConfig| {
            GenerationProviderRegistry::reconcile(&registry, g, &vault, false)
        };
        reload(&generation).unwrap();
        let revision = registry.read().unwrap().revision;
        reload(&generation).unwrap();
        assert_eq!(revision, registry.read().unwrap().revision);
        let beta = get("beta").unwrap();
        let saved_lease = registry.read().unwrap().providers["beta"]
            .lease
            .clone()
            .unwrap();
        generation.default_image_provider = Some("beta".into());
        generation.image_providers.get_mut("beta").unwrap().verified = true;
        reload(&generation).unwrap();
        assert!(Arc::ptr_eq(
            &beta,
            &registry
                .read()
                .unwrap()
                .default_for_type(GenerationType::Image)
                .unwrap()
                .1
        ));
        let stale = GenerationProviderRegistry::preview(&registry, &generation, &vault).unwrap();
        assert!(saved_lease.admit().is_ok());
        vault.store_secret("gen:beta", "rotated").unwrap();
        reload(&generation).unwrap();
        assert!(saved_lease.admit().is_err());
        assert!(stale.commit(&registry, &vault).is_err());
        assert!(Arc::ptr_eq(&alpha, &get("alpha").unwrap()));
        assert!(!Arc::ptr_eq(&beta, &get("beta").unwrap()));
        let beta = get("beta").unwrap();
        let pinned = registry
            .read()
            .unwrap()
            .endpoint_lease("beta", "openai", None, Some("rotated"))
            .unwrap();
        assert!(pinned.admit().is_ok());
        assert!(registry
            .read()
            .unwrap()
            .endpoint_lease("beta", "openai", None, Some("fixture-b"))
            .is_none());
        let stale_key =
            GenerationProviderRegistry::preview(&registry, &generation, &vault).unwrap();
        vault.delete_secret("gen:beta").unwrap();
        assert!(stale_key.commit(&registry, &vault).is_err());
        assert!(get("beta").is_none());
        vault.store_secret("gen:beta", "rotated").unwrap();
        reload(&generation).unwrap();
        assert!(!Arc::ptr_eq(&beta, &get("beta").unwrap()));
        let beta = get("beta").unwrap();
        generation.image_providers.get_mut("alpha").unwrap().enabled = false;
        generation
            .image_providers
            .get_mut("beta")
            .unwrap()
            .provider_type = "openai_compat".into();
        assert!(GenerationProviderRegistry::preview(&registry, &generation, &vault).is_err());
        assert!(Arc::ptr_eq(&alpha, &get("alpha").unwrap()));
        assert!(reload(&generation).is_err());
        assert!(get("alpha").is_none());
        assert!(Arc::ptr_eq(&beta, &get("beta").unwrap()));
        vault
            .store_secret("gen:beta", "revoked-and-replaced")
            .unwrap();
        assert!(reload(&generation).is_err());
        assert!(get("beta").is_none());
        assert!(get("local").is_some());
        registry.write().unwrap().shutdown();
        generation.image_providers.clear();
        assert!(reload(&generation).is_err());
        assert!(registry.read().unwrap().is_empty());
    }

    // === Basic operations tests ===

    #[test]
    fn test_registry_new() {
        let registry = GenerationProviderRegistry::new();
        assert_eq!(registry.len(), 0);
        assert!(registry.is_empty());
    }

    #[test]
    fn the_configured_default_provider_wins_over_the_first_of_its_type() {
        let mut registry = GenerationProviderRegistry::new();
        registry
            .register(
                "aaa-image".to_string(),
                Arc::new(MockGenerationProvider::image_only("aaa-image")),
            )
            .unwrap();
        registry
            .register(
                "zzz-image".to_string(),
                Arc::new(MockGenerationProvider::image_only("zzz-image")),
            )
            .unwrap();

        // Without a default the tools fall back to the alphabetically first
        // provider of the type.
        assert_eq!(
            registry
                .first_for_type(GenerationType::Image)
                .map(|(name, _)| name),
            Some("aaa-image".to_string())
        );

        registry.set_default_provider(GenerationType::Image, "zzz-image");
        assert_eq!(
            registry
                .default_for_type(GenerationType::Image)
                .map(|(name, _)| name),
            Some("zzz-image".to_string())
        );
        registry.set_default_provider(GenerationType::Speech, "zzz-image");
        assert!(registry.default_for_type(GenerationType::Speech).is_none());
    }

    #[test]
    fn one_legacy_provider_can_be_default_for_both_supported_modalities() {
        let modalities = [GenerationType::Speech, GenerationType::Audio];
        let config = crate::GenerationProviderConfig {
            provider_type: "replicate".to_string(),
            api_key: Some("fixture-key".to_string()),
            capabilities: modalities.to_vec(),
            ..Default::default()
        };
        for first in modalities {
            let mut registry = GenerationProviderRegistry::new();
            let provider =
                crate::generation::providers::create_provider("legacy", &config, first).unwrap();
            registry.register("legacy".to_string(), provider).unwrap();
            for modality in modalities {
                registry.set_default_provider(modality, "legacy");
                let (name, provider) = registry.default_for_type(modality).unwrap();
                assert_eq!(name, "legacy");
                assert!(provider.supports(modality));
            }
        }
    }

    #[test]
    fn a_default_that_names_an_unregistered_provider_resolves_to_nothing() {
        let mut registry = GenerationProviderRegistry::new();
        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();
        registry.set_default_provider(GenerationType::Image, "dalle-disabled");

        assert!(registry.default_for_type(GenerationType::Image).is_none());
        // The fallback the tools use still finds a working provider.
        assert_eq!(
            registry
                .first_for_type(GenerationType::Image)
                .map(|(name, _)| name),
            Some("dalle".to_string())
        );
    }

    #[test]
    fn test_registry_default() {
        let registry = GenerationProviderRegistry::default();
        assert!(registry.is_empty());
    }

    #[test]
    fn test_registry_register() {
        let mut registry = GenerationProviderRegistry::new();
        let provider = create_test_provider("dalle");

        let result = registry.register("dalle".to_string(), provider);
        assert!(result.is_ok());
        assert_eq!(registry.len(), 1);
        assert!(!registry.is_empty());
    }

    #[test]
    fn test_registry_register_duplicate() {
        let mut registry = GenerationProviderRegistry::new();
        let provider1 = create_test_provider("dalle");
        let provider2 = create_test_provider("dalle2");

        registry.register("dalle".to_string(), provider1).unwrap();

        let result = registry.register("dalle".to_string(), provider2);
        assert!(result.is_err());

        // Not `InternalError`: a duplicate registration is a config bug (two
        // sections claiming one name), and the dedicated variant is what maps
        // it to `invalid_config` with actionable guidance instead of "please
        // try again". Asserting the variant — not just `is_err()` — is what
        // keeps that distinction from silently regressing to the catch-all.
        match result {
            Err(GenerationError::DuplicateProvider { name }) => assert_eq!(name, "dalle"),
            other => panic!("Expected DuplicateProvider, got {other:?}"),
        }
    }

    #[test]
    fn test_registry_get() {
        let mut registry = GenerationProviderRegistry::new();
        let provider = create_test_provider("dalle");

        registry.register("dalle".to_string(), provider).unwrap();

        let retrieved = registry.get("dalle");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().name(), "dalle");
    }

    #[test]
    fn test_registry_get_nonexistent() {
        let registry = GenerationProviderRegistry::new();
        assert!(registry.get("nonexistent").is_none());
    }

    #[test]
    fn test_registry_get_or_err() {
        let mut registry = GenerationProviderRegistry::new();
        let provider = create_test_provider("dalle");

        registry.register("dalle".to_string(), provider).unwrap();

        let result = registry.get_or_err("dalle");
        assert!(result.is_ok());
        assert_eq!(result.unwrap().name(), "dalle");
    }

    #[test]
    fn test_registry_get_or_err_not_found() {
        let registry = GenerationProviderRegistry::new();

        let result = registry.get_or_err("nonexistent");
        assert!(result.is_err());

        if let Err(GenerationError::InternalError { message }) = result {
            assert!(message.contains("not found"));
        } else {
            panic!("Expected InternalError");
        }
    }

    #[test]
    fn test_registry_contains() {
        let mut registry = GenerationProviderRegistry::new();
        let provider = create_test_provider("dalle");

        registry.register("dalle".to_string(), provider).unwrap();

        assert!(registry.contains("dalle"));
        assert!(!registry.contains("midjourney"));
    }

    #[test]
    fn test_registry_names() {
        let mut registry = GenerationProviderRegistry::new();

        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();
        registry
            .register("midjourney".to_string(), create_test_provider("midjourney"))
            .unwrap();
        registry
            .register("stable-diffusion".to_string(), create_test_provider("sd"))
            .unwrap();

        let names = registry.names();
        assert_eq!(names, vec!["dalle", "midjourney", "stable-diffusion"]);
    }

    #[test]
    fn test_registry_len() {
        let mut registry = GenerationProviderRegistry::new();
        assert_eq!(registry.len(), 0);

        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();
        assert_eq!(registry.len(), 1);

        registry
            .register("midjourney".to_string(), create_test_provider("mj"))
            .unwrap();
        assert_eq!(registry.len(), 2);
    }

    // === Type filtering tests ===

    #[test]
    fn test_registry_providers_for_type() {
        let mut registry = GenerationProviderRegistry::new();

        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();
        registry
            .register("midjourney".to_string(), create_test_provider("mj"))
            .unwrap();

        let image_providers = registry.providers_for_type(GenerationType::Image);
        assert_eq!(image_providers.len(), 2);
    }

    #[test]
    fn test_registry_names_for_type() {
        let mut registry = GenerationProviderRegistry::new();

        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();
        registry
            .register("midjourney".to_string(), create_test_provider("mj"))
            .unwrap();

        let names = registry.names_for_type(GenerationType::Image);
        assert_eq!(names, vec!["dalle", "midjourney"]);
    }

    #[test]
    fn test_registry_first_for_type() {
        let mut registry = GenerationProviderRegistry::new();

        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();

        let result = registry.first_for_type(GenerationType::Image);
        assert!(result.is_some());

        let (name, provider) = result.unwrap();
        assert_eq!(name, "dalle");
        assert_eq!(provider.name(), "dalle");
    }

    #[test]
    fn test_registry_first_for_type_not_found() {
        let registry = GenerationProviderRegistry::new();

        let result = registry.first_for_type(GenerationType::Video);
        assert!(result.is_none());
    }

    // === Modification tests ===

    #[test]
    fn test_registry_remove() {
        let mut registry = GenerationProviderRegistry::new();
        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();

        let removed = registry.remove("dalle");
        assert!(removed.is_some());
        assert!(registry.is_empty());
        assert!(!registry.contains("dalle"));
    }

    #[test]
    fn test_registry_remove_by_canonical_alias() {
        let mut registry = GenerationProviderRegistry::new();
        // Provider has canonical name "openai-image", registered under config key "dalle"
        registry
            .register("dalle".to_string(), create_test_provider("openai-image"))
            .unwrap();

        assert!(registry.contains("openai-image"));
        assert!(registry.contains("dalle"));

        let removed = registry.remove("openai-image");
        assert!(removed.is_some());
        assert_eq!(removed.unwrap().name(), "openai-image");
        assert!(registry.is_empty());
        assert!(!registry.contains("openai-image"));
        assert!(!registry.contains("dalle"));
    }

    #[test]
    fn test_registry_remove_nonexistent() {
        let mut registry = GenerationProviderRegistry::new();

        let removed = registry.remove("nonexistent");
        assert!(removed.is_none());
    }

    #[test]
    fn test_registry_clear() {
        let mut registry = GenerationProviderRegistry::new();
        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();
        registry
            .register("midjourney".to_string(), create_test_provider("mj"))
            .unwrap();

        assert_eq!(registry.len(), 2);

        registry.clear();

        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
    }

    // === Iterator tests ===

    #[test]
    fn test_registry_iter() {
        let mut registry = GenerationProviderRegistry::new();
        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();
        registry
            .register("midjourney".to_string(), create_test_provider("mj"))
            .unwrap();

        let items: Vec<_> = registry.iter().collect();
        assert_eq!(items.len(), 2);
    }

    // === Usage tests ===

    #[tokio::test]
    async fn test_registry_provider_usage() {
        let mut registry = GenerationProviderRegistry::new();
        registry
            .register("dalle".to_string(), create_test_provider("dalle"))
            .unwrap();

        let provider = registry.get("dalle").unwrap();

        let request = GenerationRequest::image("A sunset over mountains");
        let result = provider.generate(request).await;

        assert!(result.is_ok());
        let output = result.unwrap();
        assert!(output.data.is_url());
    }

    #[test]
    fn test_registry_multiple_providers() {
        let mut registry = GenerationProviderRegistry::new();

        let dalle = create_test_provider("dalle");
        let mj = create_test_provider("midjourney");
        let runway = create_test_provider("runway");

        registry.register("dalle".to_string(), dalle).unwrap();
        registry.register("midjourney".to_string(), mj).unwrap();
        registry.register("runway".to_string(), runway).unwrap();

        assert_eq!(registry.len(), 3);
        assert!(registry.contains("dalle"));
        assert!(registry.contains("midjourney"));
        assert!(registry.contains("runway"));

        let dalle_provider = registry.get("dalle").unwrap();
        assert_eq!(dalle_provider.name(), "dalle");

        let mj_provider = registry.get("midjourney").unwrap();
        assert_eq!(mj_provider.name(), "midjourney");
    }

    #[test]
    fn test_registry_can_re_register_after_remove() {
        let mut registry = GenerationProviderRegistry::new();

        registry
            .register("dalle".to_string(), create_test_provider("dalle-v1"))
            .unwrap();

        // Remove the provider
        registry.remove("dalle");

        // Should be able to register again with the same name
        let result = registry.register("dalle".to_string(), create_test_provider("dalle-v2"));
        assert!(result.is_ok());

        let provider = registry.get("dalle").unwrap();
        assert_eq!(provider.name(), "dalle-v2");
    }
}
