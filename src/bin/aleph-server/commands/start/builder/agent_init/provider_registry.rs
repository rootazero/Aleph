//! Assemble all eligible transports before publishing the live registry.

use alephcore::gateway::{create_claude_provider_from_env, create_openai_provider_from_env};
use alephcore::sync_primitives::Arc;
use alephcore::{AiProvider, Config, MultiProviderRegistry};

type Transport = Arc<dyn AiProvider>;

pub(super) fn build_multi_provider_registry(
    app_config: &Config,
    shared_token_mgr: &Arc<alephcore::gateway::security::SharedTokenManager>,
    daemon: bool,
    facade: Arc<alephcore::capability::zahir_facade::ZahirFacade>,
) -> alephcore::Result<Option<Arc<MultiProviderRegistry>>> {
    let vault_lookup = |name: &str| {
        let secret = shared_token_mgr.get_secret(&format!("ai:{name}")).ok()??;
        (!secret.expose().trim().is_empty()).then(|| secret.expose().to_owned())
    };
    let env_lookup = |name: &str| match name {
        "anthropic" => create_claude_provider_from_env().ok(),
        "openai" => create_openai_provider_from_env().ok(),
        _ => None,
    };
    // Keep the live publication target available for the first verified provider.
    let (default, providers) = match assemble_providers(app_config, vault_lookup, env_lookup) {
        Some(assembled) => assembled,
        None if alephcore::Config::first_ai_required() => Default::default(),
        None => return Ok(None),
    };
    let registry = MultiProviderRegistry::with_zahir(facade, default, providers)?;
    if !daemon {
        println!(
            "  Providers: {} registered",
            registry.list_providers().len()
        );
    }
    Ok(Some(Arc::new(registry)))
}

fn assemble_providers(
    config: &Config,
    vault_lookup: impl Fn(&str) -> Option<String>,
    env_lookup: impl Fn(&str) -> Option<Transport>,
) -> Option<(String, Vec<(String, Transport)>)> {
    // Preserve env precedence, but never let an environment credential undo a disable.
    let disabled = |name: &str| config.providers.get(name).is_some_and(|cfg| !cfg.enabled);
    let env = ["anthropic", "openai"].into_iter().find_map(|name| {
        // The Anthropic environment factory builds a transport named `claude`.
        if disabled(name) || (name == "anthropic" && disabled("claude")) {
            return None;
        }
        env_lookup(name).map(|provider| (name.to_owned(), provider))
    });
    let mut providers: Vec<_> = env.into_iter().collect();
    let mut candidates: Vec<_> = config.providers.iter().collect();
    candidates.sort_by_key(|(name, _)| *name);
    for (name, cfg) in candidates {
        if !cfg.enabled || providers.first().is_some_and(|(seed, _)| seed == name) {
            continue;
        }
        let mut input = cfg.clone();
        if input
            .api_key
            .as_deref()
            .is_none_or(|key| key.trim().is_empty())
        {
            input.api_key = vault_lookup(name);
        }
        if input.api_key.is_none() && input.protocol() != "ollama" {
            continue;
        }
        if let Ok(provider) = alephcore::providers::create_provider(name, input) {
            providers.push((name.clone(), provider));
        }
    }
    // A stale, disabled or unbuildable default must not hide usable transports.
    let default = config
        .general
        .default_provider
        .as_ref()
        .filter(|name| providers.iter().any(|(key, _)| key == *name))
        .unwrap_or(&providers.first()?.0)
        .clone();
    Some((default, providers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_default_cannot_hide_a_backup_or_return_through_env() {
        let mut config = Config::default();
        config.providers.clear();
        config.general.default_provider = Some("openai".into());
        for name in ["openai", "zulu", "backup"] {
            let mut cfg = alephcore::ProviderConfig::test_config("gpt-4o");
            cfg.enabled = name != "openai";
            cfg.api_key = None;
            cfg.protocol = Some("openai".into());
            config.providers.insert(name.into(), cfg);
        }
        for env_key in [None, Some("openai")] {
            let (default, providers) = assemble_providers(
                &config,
                |_| Some("test-key".into()),
                |name| (Some(name) == env_key).then(alephcore::providers::create_mock_provider),
            )
            .unwrap();
            assert_eq!(default, "backup");
            assert_eq!(
                providers
                    .iter()
                    .map(|(key, _)| key.as_str())
                    .collect::<Vec<_>>(),
                ["backup", "zulu"]
            );
        }
    }

    #[test]
    fn disabled_first_env_candidate_does_not_shadow_next_or_explicit_default() {
        let mut config = Config::default();
        config.providers.clear();
        let mut backup = alephcore::ProviderConfig::test_config("gpt-4o");
        backup.protocol = Some("openai".into());
        config.providers.insert("backup".into(), backup.clone());
        config.general.default_provider = Some("backup".into());
        for disabled in ["anthropic", "claude"] {
            let mut cfg = backup.clone();
            cfg.enabled = false;
            config.providers.insert(disabled.into(), cfg);
            let (default, providers) = assemble_providers(
                &config,
                |_| None,
                |name| {
                    assert_eq!(name, "openai");
                    Some(alephcore::providers::create_mock_provider())
                },
            )
            .unwrap();
            assert_eq!(providers[0].0, "openai");
            assert_eq!(default, "backup");
            config.providers.remove(disabled);
        }
    }
}
