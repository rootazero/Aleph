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
use crate::generation::{GenerationProvider, VoiceInfo};
use crate::sync_primitives::Arc;
use std::collections::HashMap;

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
    providers: HashMap<String, Arc<dyn GenerationProvider>>,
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

impl GenerationProviderRegistry {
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
            canonical_index: HashMap::new(),
            defaults: HashMap::new(),
        }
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
        if self.providers.contains_key(&name) {
            // A duplicate registration is a config bug (e.g. two
            // `[generation.openai_image]` sections), not an internal
            // failure — the dedicated variant maps to `invalid_config`
            // with actionable guidance instead of "please try again".
            return Err(GenerationError::DuplicateProvider { name });
        }
        // Index the canonical name so `get("openai-image")` resolves the
        // provider registered as config section `"dalle"`. First registration
        // of a canonical name wins: two config sections backed by the same
        // provider type (multi-instance) keep their primary entries, and the
        // canonical lookup deterministically resolves to the FIRST one
        // registered (with a warn so the ambiguity is observable).
        let canonical = provider.name().to_string();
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
        self.providers.insert(name, provider);
        Ok(())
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
        // Primary lookup by config section name; fall back to the canonical
        // name (e.g. a log line referencing "openai-image" can find the
        // provider registered as "dalle").
        self.providers.get(name).cloned().or_else(|| {
            self.canonical_index
                .get(name)
                .and_then(|config_name| self.providers.get(config_name).cloned())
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
        self.providers
            .values()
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
            .providers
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
        self.providers.clear();
        self.canonical_index.clear();
    }

    /// Get an iterator over all providers
    ///
    /// # Returns
    ///
    /// Iterator yielding (name, provider) pairs
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Arc<dyn GenerationProvider>)> {
        self.providers.iter()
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
        self.providers
            .iter()
            .filter(|(_, p)| p.supports(gen_type))
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(name, p)| (name.clone(), p.clone()))
    }

    /// Record the provider the operator marked as the default for a type.
    ///
    /// The name is the provider's config section name (`dalle-prod`) or its
    /// canonical name (`dalle`) — [`Self::get`] resolves both.
    pub fn set_default_provider(&mut self, gen_type: GenerationType, provider_name: &str) {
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
        self.get(name)
            .filter(|provider| provider.supports(gen_type))
            .map(|provider| (name.clone(), provider))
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
