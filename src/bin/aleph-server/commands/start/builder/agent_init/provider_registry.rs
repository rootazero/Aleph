//! Multi-provider registry construction.
//!
//! Extracted verbatim from `agent_init/mod.rs`. Builds the
//! `MultiProviderRegistry` by registering every configured + keyed provider,
//! injecting vault-stored API keys, and honoring the configured default.
//!
//! Behavior note: the original inline block assigned the resulting registry to
//! the outer `multi_reg` local *and* returned it as the block value; the two
//! were always equal. The caller now derives `multi_reg` from this fn's return
//! value, preserving that invariant.

use alephcore::sync_primitives::Arc;

use alephcore::gateway::{
    available_provider_from_env, can_create_provider_from_env, create_provider_registry_from_env,
};
use alephcore::ProviderRegistry;

/// Build the multi-provider registry from env + config.
///
/// Returns `Some(registry)` when at least a default provider could be
/// constructed (from env or config), otherwise `None`.
pub(super) fn build_multi_provider_registry(
    app_config: &alephcore::Config,
    shared_token_mgr: &Arc<alephcore::gateway::security::SharedTokenManager>,
    daemon: bool,
    facade: Arc<alephcore::capability::zahir_facade::ZahirFacade>,
) -> alephcore::Result<Option<Arc<alephcore::MultiProviderRegistry>>> {
    use alephcore::providers::create_provider;

    // Read api_key from vault for a given provider name
    let vault_key_for = |name: &str| format!("ai:{name}");
    let vault_lookup = |name: &str| -> Option<String> {
        match shared_token_mgr.get_secret(&vault_key_for(name)) {
            // A blank vault entry is "no key", not a key. Hydrating it would
            // register the provider with an empty credential, and every
            // request to that provider would then fail authentication.
            Ok(Some(secret)) => {
                let exposed = secret.expose();
                (!exposed.trim().is_empty()).then(|| exposed.to_string())
            }
            _ => None,
        }
    };
    // Hydrate a ProviderConfig clone with its vault api_key (if present)
    let hydrate = |name: &str, cfg: &alephcore::ProviderConfig| -> alephcore::ProviderConfig {
        let mut c = cfg.clone();
        if c.api_key.as_ref().is_none_or(std::string::String::is_empty) {
            c.api_key = vault_lookup(name);
        }
        c
    };
    let has_key = |name: &str, cfg: &alephcore::ProviderConfig| -> bool {
        cfg.api_key.as_ref().is_some_and(|k| !k.is_empty()) || vault_lookup(name).is_some()
    };

    // Determine default provider name. The operator's explicit choice and the
    // name-ordered fallback are decided ONCE here, so the two registry shapes
    // below cannot drift apart on what "the default" means:
    //
    // - `configured_default`: the operator's explicit `default_provider`.
    // - the fallback: the first enabled+keyed provider in NAME ORDER —
    //   `providers` is a HashMap, so iterating it directly would pick a
    //   different default across restarts (non-deterministic routing).
    //
    // The config-only registry starts on `default_name` (configured, else
    // fallback). The env-seeded registry starts on the env provider and is
    // overridden by `configured_default` alone — there the env provider
    // already IS the fallback.
    let configured_default = app_config.general.default_provider.clone();
    let default_name = configured_default
        .clone()
        .or_else(|| first_enabled_keyed_provider(app_config, &has_key));

    // Try env vars first for the initial provider
    let env_provider = if can_create_provider_from_env() {
        create_provider_registry_from_env().ok().map(|reg| {
            let p = reg.default_provider();
            let name = available_provider_from_env().unwrap_or("env");
            (name, p)
        })
    } else {
        None
    };

    // Assemble the entire source before publishing any registration.
    let (seed, transport) = if let Some((name, provider)) = env_provider {
        (name.to_string(), provider)
    } else {
        let Some(name) = default_name else {
            return Ok(None);
        };
        let Some(cfg) = app_config.providers.get(&name).filter(|cfg| cfg.enabled) else {
            return Ok(None);
        };
        let Ok(provider) = create_provider(&name, hydrate(&name, cfg)) else {
            return Ok(None);
        };
        (name, provider)
    };
    let mut providers = vec![(seed.clone(), transport)];
    for (name, cfg) in &app_config.providers {
        if name == &seed || !cfg.enabled || (!has_key(name, cfg) && cfg.protocol() != "ollama") {
            continue;
        }
        if let Ok(provider) = create_provider(name, hydrate(name, cfg)) {
            providers.push((name.clone(), provider));
        }
    }
    let default = configured_default
        .filter(|name| providers.iter().any(|(key, _)| key == name))
        .unwrap_or(seed);
    let registry = alephcore::MultiProviderRegistry::with_zahir(facade, default, providers)?;
    if !daemon {
        println!(
            "  Providers: {} registered",
            registry.list_providers().len()
        );
    }
    Ok(Some(Arc::new(registry)))
}

/// The first enabled+keyed provider in NAME ORDER.
///
/// `providers` is a HashMap, so iterating it directly would pick a different
/// default across restarts (non-deterministic routing).
fn first_enabled_keyed_provider(
    app_config: &alephcore::Config,
    has_key: &impl Fn(&str, &alephcore::ProviderConfig) -> bool,
) -> Option<String> {
    let mut candidates: Vec<(&String, &alephcore::ProviderConfig)> =
        app_config.providers.iter().collect();
    candidates.sort_by(|a, b| a.0.cmp(b.0));
    candidates
        .into_iter()
        .find(|(name, cfg)| cfg.enabled && has_key(name, cfg))
        .map(|(name, _)| name.clone())
}
