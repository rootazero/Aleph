//! Failover provider chain assembly.

use crate::sync_primitives::Arc;
use aleph_protocol::providers::{FallbackChoice, ModelTarget, RoutingMode};
use std::collections::{HashMap, HashSet};

use crate::config::Config;
use crate::providers::{
    create_provider, AiProvider, CredentialMount, DefaultProviderHandle, FailoverConfig,
    FailoverHealth, FailoverNode, FailoverProvider, ModelCooldown, ProviderCooldown, StaticDefault,
};

/// Provider routing assembled once at boot.
///
/// `default` is the global failover chain — wired as `deps.llm` for the main
/// harness and used as the subagent provider when no explicit provider/model
/// route is selected. `agent_overrides` is the configured provider-route map:
/// each key names the primary of a request-scoped chain.
#[derive(Clone)]
pub struct ProviderChain {
    pub default: Arc<dyn DefaultProviderHandle>,
    pub agent_overrides: HashMap<String, Arc<dyn AiProvider>>,
    /// Present when the OAuth account is mounted as a secondary named route.
    pub codex_mount: Option<Arc<CredentialMount>>,
    /// The concrete chain supplies the health view for the published snapshot.
    pub chain: Arc<FailoverProvider>,
    budget_providers: Vec<String>,
}

/// Build the provider routing: the global failover chain plus the
/// configured provider-route override map.
///
/// The global chain follows the live default. Named chains pin only their
/// primary, sharing the same health state, registry and published policy.
pub fn build_failover_chain(
    config: &Config,
    primary_provider_key: &str,
    default_provider: Arc<dyn DefaultProviderHandle>,
) -> ProviderChain {
    // Catalog of every configured provider's model list, keyed by toml name.
    // Lets the live primary — and each fallback — fail over across models.
    // `presets::model_ladder` folds the preset's curated fallback chain in
    // behind the operator's own `models` (see its doc) — the same leaf the
    // `providers.catalog` picker roster merges through.
    let model_catalog: HashMap<String, Vec<String>> = config
        .providers
        .iter()
        // rust-doctor-disable-next-line excessive-clone
        .map(|(name, pc)| {
            (
                name.clone(),
                crate::providers::presets::model_ladder(
                    name,
                    pc.all_models().to_vec(),
                    pc.base_url.as_deref(),
                ),
            )
        })
        .collect();

    // Shared circuit-breaker health: the global chain and every per-hint
    // override see the same provider-outage picture.
    let health = FailoverHealth::default();
    // The slot is install-ONCE: the first chain to register owns the
    // process-global breaker state. A second chain built in the same
    // process (a reload, or a second `build_provider_chain` call) silently
    // diverges from it — its own `health` is never the one the gateway
    // reads. Say so instead of dropping the result on the floor.
    if crate::providers::failover::global_health().is_some() {
        tracing::warn!(
            "failover chain: the process-global circuit-breaker health is already registered; \
             this chain's own health will NOT be the one the gateway reads"
        );
    }
    crate::providers::failover::register_global_health(health.clone());

    // Shared per-model rate-limit cooldown: a model-specific 429 sidelines that
    // one model (not the whole provider) across every chain built here.
    let model_cooldown = ModelCooldown::default();

    // Shared per-provider rate-limit cooldown gate: after a provider 429s, the
    // next turn paces itself before re-dialing it. Scoped exactly like `health`.
    let provider_cooldown = ProviderCooldown::default();

    // Operator-tunable in-place retry budget (`[fallback_provider].max_retries`),
    // falling back to the built-in default. Useful for single-provider setups
    // with no sibling to fail over to.
    let failover_config = FailoverConfig {
        max_retries: config
            .fallback_provider
            .as_ref()
            .and_then(|fb| fb.max_retries)
            .unwrap_or_else(|| FailoverConfig::default().max_retries),
        ..FailoverConfig::default()
    };

    // Build every non-primary provider once, reused by both the fallback
    // chain and the per-hint override registry (no double construction).
    let mut built: HashMap<String, Arc<dyn AiProvider>> = HashMap::new();
    for (name, pc) in &config.providers {
        if !pc.enabled || name.eq_ignore_ascii_case(primary_provider_key) {
            continue; // the primary is already built behind `default_provider`
        }
        // rust-doctor-disable-next-line excessive-clone
        match create_provider(name, pc.clone()) {
            Ok(provider) => {
                // rust-doctor-disable-next-line excessive-clone
                if let Some(bound) = default_provider.bind_transport(name, provider) {
                    built.insert(name.clone(), bound);
                }
            }
            Err(e) => tracing::warn!(
                provider = %name,
                error = %e,
                "provider build failed; skipping"
            ),
        }
    }

    let (fallbacks, _) = assemble_fallbacks(config, primary_provider_key, &built, &model_catalog);

    tracing::info!(
        primary = %primary_provider_key,
        fallback_count = fallbacks.len(),
        override_count = built.len(),
        "failover chain assembled"
    );

    let codex_mount = built
        .get("chatgpt")
        .map(|provider| Arc::new(CredentialMount::new(Arc::clone(provider))));
    // Context sizing happens before publication. Execution uses the full
    // mounted roster, narrowed by the snapshot at the start of each request.
    let budget_providers = fallbacks.into_iter().map(|node| node.name).collect();
    let routes = built
        .iter()
        .map(|(name, provider)| FailoverNode {
            name: name.clone(),
            models: Vec::new(),
            provider: provider.clone(),
        })
        .collect();
    let global_provider = FailoverProvider::new(
        default_provider,
        routes,
        model_catalog,
        health,
        failover_config,
    )
    .with_published_policy()
    .with_model_cooldown(model_cooldown)
    .with_provider_cooldown(provider_cooldown);
    let global_provider = if let Some(mount) = &codex_mount {
        global_provider.with_renewable_fallback("chatgpt".into(), Arc::clone(mount))
    } else {
        global_provider
    };
    let global_chain = Arc::new(global_provider);
    // rust-doctor-disable-next-line excessive-clone
    let global: Arc<dyn AiProvider> = global_chain.clone();
    // rust-doctor-disable-next-line excessive-clone
    let default: Arc<dyn DefaultProviderHandle> = Arc::new(StaticDefault::new(global.clone()));

    // A named primary must not invoke a nested walk with a fresh policy.
    let agent_overrides: HashMap<String, Arc<dyn AiProvider>> = built
        .into_iter()
        .map(|(name, provider)| {
            let primary: Arc<dyn DefaultProviderHandle> = match &codex_mount {
                Some(mount) if name == "chatgpt" => {
                    Arc::clone(mount) as Arc<dyn DefaultProviderHandle>
                }
                _ => Arc::new(StaticDefault::new(provider)),
            };
            let pinned = global_chain.with_primary_handle(primary);
            (name, Arc::new(pinned) as Arc<dyn AiProvider>)
        })
        .collect();

    ProviderChain {
        default,
        agent_overrides,
        codex_mount,
        chain: global_chain,
        budget_providers,
    }
}

/// Conservative boot-time provider set for context sizing before publication.
#[must_use]
pub fn chain_fallback_names(chain: &ProviderChain) -> Vec<String> {
    chain.budget_providers.clone()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FallbackScope {
    Disabled,
    Automatic,
    Ordered(Vec<ModelTarget>),
    Legacy(Vec<String>),
}

/// Resolve intent before looking up providers. An empty ordered list stays explicit.
pub(crate) fn resolve_fallback_scope(config: &Config) -> FallbackScope {
    if config
        .fallback_provider
        .as_ref()
        .is_some_and(|p| p.mode == Some(RoutingMode::Default))
    {
        return FallbackScope::Disabled;
    }
    fallback_preferences(config)
}

pub(crate) fn fallback_preferences(config: &Config) -> FallbackScope {
    if let Some(policy) = &config.fallback_provider {
        match &policy.selection {
            Some(FallbackChoice::Automatic) => return FallbackScope::Automatic,
            Some(FallbackChoice::Ordered(targets)) => {
                let mut seen = HashSet::new();
                let ordered = targets
                    .iter()
                    .filter(|target| seen.insert(*target))
                    .cloned()
                    .collect();
                return FallbackScope::Ordered(ordered);
            }
            None => {
                let chain = policy.resolved_chain();
                if !chain.is_empty() {
                    return FallbackScope::Legacy(chain);
                }
            }
        }
    }
    if config.general.fallback_providers.is_empty() {
        FallbackScope::Automatic
    } else {
        FallbackScope::Legacy(config.general.fallback_providers.clone())
    }
}

fn assemble_fallbacks(
    config: &Config,
    primary_provider_key: &str,
    built: &HashMap<String, Arc<dyn AiProvider>>,
    model_catalog: &HashMap<String, Vec<String>>,
) -> (Vec<FailoverNode>, bool) {
    let node_for = |name: &str, provider: &Arc<dyn AiProvider>| FailoverNode {
        name: name.to_string(),
        models: model_catalog.get(name).cloned().unwrap_or_default(),
        // rust-doctor-disable-next-line excessive-clone
        provider: provider.clone(),
    };

    let protocol_of = |name: &str| -> Option<&str> {
        config
            .providers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, pc)| pc.protocol.as_deref().unwrap_or("openai"))
    };
    let primary_protocol = protocol_of(primary_provider_key);

    let chain_names = match resolve_fallback_scope(config) {
        FallbackScope::Disabled => return (Vec::new(), false),
        FallbackScope::Ordered(targets) => {
            let mut nodes = Vec::new();
            for ModelTarget { provider, model } in targets {
                let Some(handle) = built.get(&provider) else {
                    tracing::warn!(%provider, %model, "fallback provider unavailable or primary");
                    continue;
                };
                if !model_catalog
                    .get(&provider)
                    .is_some_and(|models| models.contains(&model))
                {
                    tracing::warn!(%provider, %model, "fallback model unavailable");
                    continue;
                }
                nodes.push(FailoverNode {
                    name: provider,
                    models: vec![model],
                    provider: Arc::clone(handle),
                });
            }
            return (nodes, false);
        }
        FallbackScope::Automatic => {
            let excluded = config
                .fallback_provider
                .as_ref()
                .map_or(&[][..], |policy| policy.excluded.as_slice());
            let mut nodes = Vec::new();
            for (name, provider) in built {
                let mut node = node_for(name, provider);
                if !node.models.is_empty() {
                    node.models.retain(|model| {
                        !excluded
                            .iter()
                            .any(|target| target.provider == *name && target.model == *model)
                    });
                    if node.models.is_empty() {
                        continue;
                    }
                }
                nodes.push(node);
            }
            nodes.sort_by(|a, b| a.name.cmp(&b.name));
            if let Some(primary) = primary_protocol {
                nodes.sort_by_key(|node| {
                    !protocol_of(&node.name).is_some_and(|p| p.eq_ignore_ascii_case(primary))
                });
            }
            return (nodes, true);
        }
        FallbackScope::Legacy(names) => names,
    };

    let mut fallbacks: Vec<FailoverNode> = Vec::new();
    for name in chain_names {
        if name.eq_ignore_ascii_case(primary_provider_key) {
            tracing::warn!(provider = %name, "failover chain: entry matches primary; skipping");
            continue;
        }
        let Some((built_key, provider)) = built
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name.as_str()))
        else {
            tracing::error!(
                provider = %name,
                "failover chain: '{name}' is not defined under [providers] (or failed to \
                 build) — fix the [fallback_provider].chain entry; skipping it",
            );
            continue;
        };
        // Loud diagnostic for a cross-protocol fallback: it still runs (the
        // operator configured it on purpose), but a protocol mismatch is the
        // root of the request-conversion rejection class, so make it visible.
        if let (Some(prim), Some(fbp)) = (&primary_protocol, protocol_of(&name)) {
            if !fbp.eq_ignore_ascii_case(prim) {
                tracing::warn!(
                    primary_protocol = %prim,
                    fallback = %name,
                    fallback_protocol = %fbp,
                    "failover chain: fallback protocol differs from primary — cross-protocol \
                     failover converts the request shape and some OpenAI-compatible endpoints \
                     reject it (e.g. -10003); prefer a same-protocol fallback",
                );
            }
        }
        // The node's NAME is the `[providers]` key (the one the built map is
        // keyed by), not the chain entry's spelling — so the chain reports
        // the provider the way the config declares it.
        fallbacks.push(node_for(built_key, provider));
    }

    (fallbacks, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::FallbackProviderToml;
    use crate::orchestrator::deps_builder::common::cfg_with_fallback;
    use crate::providers::StaticDefault;
    use crate::ProviderConfig;

    fn mock_provider_config() -> ProviderConfig {
        let mut pc = ProviderConfig::test_config("mock-model");
        pc.protocol = Some("mock".to_string());
        pc
    }

    fn provider_config_with_protocol(proto: &str) -> ProviderConfig {
        let mut pc = ProviderConfig::test_config("mock-model");
        pc.protocol = Some(proto.to_string());
        pc
    }

    fn mock_handle(name: &str) -> Arc<dyn DefaultProviderHandle> {
        let provider = create_provider(name, mock_provider_config()).expect("mock provider");
        Arc::new(StaticDefault::new(provider))
    }

    /// The already-built non-primary provider set, exactly as
    /// `build_failover_chain` constructs it before assembling the chain.
    fn built_map(names: &[&str]) -> HashMap<String, Arc<dyn AiProvider>> {
        names
            .iter()
            .map(|n| {
                (
                    n.to_string(),
                    create_provider(n, mock_provider_config()).expect("mock provider"),
                )
            })
            .collect()
    }

    fn fallback_names(nodes: &[FailoverNode]) -> Vec<&str> {
        nodes.iter().map(|n| n.name.as_str()).collect()
    }

    /// Test-local shorthand for the shared ladder leaf as the failover chain
    /// builder seeds it: operator `models` as the base.
    fn ladder_of(name: &str, pc: &ProviderConfig) -> Vec<String> {
        crate::providers::presets::model_ladder(
            name,
            pc.all_models().to_vec(),
            pc.base_url.as_deref(),
        )
    }

    #[test]
    fn model_ladder_appends_preset_rungs_after_operator_models() {
        // The preset's curated fallback chain is the failover ladder within
        // one provider: operator-listed models keep priority, unlisted
        // curated rungs append behind them, case-insensitively deduped.
        let pc = ProviderConfig::test_config("gpt-5.6");
        let ladder = ladder_of("openai", &pc);
        assert_eq!(ladder[0], "gpt-5.6", "operator's first model stays first");
        let preset = crate::providers::presets::get_preset("openai").unwrap();
        for rung in preset.fallback_models {
            assert!(
                ladder.iter().any(|m| m.eq_ignore_ascii_case(rung)),
                "curated rung {rung} missing from the failover ladder"
            );
        }
        assert_eq!(ladder.len(), preset.fallback_models.len());
    }

    #[test]
    fn model_ladder_resolves_alias_names() {
        // A provider configured under an alias (`kimi`) still gets the
        // canonical preset's (`moonshot`) curated ladder.
        let pc = ProviderConfig::test_config("some-custom-model");
        let ladder = ladder_of("kimi", &pc);
        let preset = crate::providers::presets::get_preset("moonshot").unwrap();
        assert_eq!(ladder[0], "some-custom-model");
        assert!(ladder.len() > 1, "alias must resolve the preset ladder");
        for rung in preset.fallback_models {
            assert!(ladder.iter().any(|m| m.eq_ignore_ascii_case(rung)));
        }
    }

    #[test]
    fn model_ladder_skips_merge_when_base_url_moved() {
        // A relocated endpoint serves its own inventory — the curated ids
        // would be opaque 400s there, so no preset rungs are appended.
        let mut pc = ProviderConfig::test_config("my-relay-model");
        pc.base_url = Some("https://relay.internal/v1".to_string());
        let ladder = ladder_of("openai", &pc);
        assert_eq!(ladder, vec!["my-relay-model".to_string()]);

        // Explicitly keeping the preset's base_url is *not* a move.
        let mut pc = ProviderConfig::test_config("my-relay-model");
        pc.base_url = Some("https://api.openai.com/v1".to_string());
        let ladder = ladder_of("openai", &pc);
        assert!(ladder.len() > 1);
    }

    #[test]
    fn model_ladder_leaves_unknown_providers_untouched() {
        let pc = ProviderConfig::test_config("my-model");
        let ladder = ladder_of("my-custom-relay", &pc);
        assert_eq!(ladder, vec!["my-model".to_string()]);
    }

    #[test]
    fn assemble_fallbacks_auto_derives_when_no_chain_configured() {
        // No `[fallback_provider]` at all, but two other enabled providers
        // exist → they become the fallback chain (sorted) so the primary can
        // still fail over.
        let cfg = cfg_with_fallback(
            None,
            vec![
                ("primary", mock_provider_config()),
                ("aux2", mock_provider_config()),
                ("aux1", mock_provider_config()),
            ],
        );
        let built = built_map(&["aux1", "aux2"]);
        let (nodes, auto_derived) = assemble_fallbacks(&cfg, "primary", &built, &HashMap::new());
        assert!(auto_derived, "no configured chain → auto-derived");
        assert_eq!(fallback_names(&nodes), vec!["aux1", "aux2"]);
    }

    #[test]
    fn model_policy_invalid_manual_chain_stays_empty() {
        let cfg = cfg_with_fallback(
            Some(FallbackProviderToml {
                chain: vec!["minimax".to_string(), "chatgpt".to_string()],
                ..Default::default()
            }),
            vec![
                ("kimi", mock_provider_config()),
                ("x302", mock_provider_config()),
            ],
        );
        // `kimi` is the primary, so only `x302` is in the built set.
        let built = built_map(&["x302"]);
        let (nodes, auto_derived) = assemble_fallbacks(&cfg, "kimi", &built, &HashMap::new());
        assert!(!auto_derived && nodes.is_empty());
    }

    #[test]
    fn model_policy_config_roundtrip() {
        let built = built_map(&["one", "two"]);
        let catalog = HashMap::from([("one".to_string(), vec!["a/b".to_string()])]);
        for (input, automatic, names) in [
            ("", true, vec!["one", "two"]),
            ("chain = []", true, vec!["one", "two"]),
            (r#"provider = "two""#, false, vec!["two"]),
            (r#"chain = ["two"]"#, false, vec!["two"]),
            (r#"mode = "default""#, false, vec![]),
            (r#"selection = { ordered = [] }"#, false, vec![]),
            (
                "selection.ordered = [{provider='one', model='gone'}, {provider='primary', model='a/b'}]",
                false,
                vec![],
            ),
            (
                "selection = 'automatic'\nchain = ['two']",
                true,
                vec!["one", "two"],
            ),
        ] {
            let policy: FallbackProviderToml = toml::from_str(input).unwrap();
            let saved = toml::to_string(&policy).unwrap();
            let restored = toml::from_str(&saved).unwrap();
            assert_eq!(policy, restored, "{input}");
            let cfg = cfg_with_fallback(Some(restored), vec![]);
            let (nodes, auto_derived) = assemble_fallbacks(&cfg, "primary", &built, &catalog);
            assert_eq!(auto_derived, automatic, "{input}");
            assert_eq!(fallback_names(&nodes), names, "{input}");
        }
    }

    #[test]
    fn model_policy_ordered_targets_keep_first_occurrence_and_saved_preferences() {
        let input = r#"
            [general]
            fallback_providers = ["general"]
            [fallback_provider]
            mode = "default"
            provider = "legacy"
            chain = ["one"]
            max_retries = 0
            excluded = [{ provider = "one", model = "a/b" }]
            selection.ordered = [
                { provider = "one", model = "a/b" },
                { provider = "two", model = "a/b" },
                { provider = "one", model = "a/b" },
                { provider = "one", model = "other" },
            ]
        "#;
        let cfg: Config = toml::from_str(input).unwrap();
        assert_eq!(resolve_fallback_scope(&cfg), FallbackScope::Disabled);
        let saved = toml::to_string(cfg.fallback_provider.as_ref().unwrap()).unwrap();
        let mut restored: FallbackProviderToml = toml::from_str(&saved).unwrap();
        assert_eq!(Some(&restored), cfg.fallback_provider.as_ref());
        let target = |provider: &str, model: &str| ModelTarget {
            provider: provider.into(),
            model: model.into(),
        };
        assert_eq!(restored.excluded, [target("one", "a/b")]);
        assert_eq!(restored.max_retries, Some(0));
        restored.mode = Some(RoutingMode::Auto);
        let mut cfg = Config {
            fallback_provider: Some(restored),
            ..cfg
        };
        assert_eq!(
            resolve_fallback_scope(&cfg),
            FallbackScope::Ordered(vec![
                target("one", "a/b"),
                target("two", "a/b"),
                target("one", "other"),
            ])
        );
        let built = built_map(&["one", "two"]);
        let catalog = HashMap::from([
            (
                "one".to_string(),
                vec!["a/b".to_string(), "other".to_string()],
            ),
            ("two".to_string(), vec!["a/b".to_string()]),
        ]);
        let (nodes, auto) = assemble_fallbacks(&cfg, "primary", &built, &catalog);
        assert!(!auto);
        assert_eq!(fallback_names(&nodes), ["one", "two", "one"]);
        assert_eq!(nodes[0].models, ["a/b"]);
        assert_eq!(nodes[1].models, ["a/b"]);
        assert_eq!(nodes[2].models, ["other"]);

        cfg.fallback_provider.as_mut().unwrap().selection = Some(FallbackChoice::Automatic);
        let (nodes, auto) = assemble_fallbacks(&cfg, "primary", &built, &catalog);
        assert!(auto);
        assert_eq!(nodes[0].models, ["other"]);
        assert_eq!(nodes[1].models, ["a/b"]);
        cfg.fallback_provider.as_mut().unwrap().selection = None;
        assert_eq!(
            resolve_fallback_scope(&cfg),
            FallbackScope::Legacy(vec!["one".into(), "legacy".into()])
        );
        cfg.fallback_provider = None;
        assert_eq!(
            resolve_fallback_scope(&cfg),
            FallbackScope::Legacy(vec!["general".into()])
        );
    }

    #[test]
    fn assemble_fallbacks_prefers_same_protocol_in_auto_derive() {
        // Primary is anthropic-protocol (e.g. Kimi). Auto-derive must list the
        // same-protocol fallback first even though its name sorts LATER, so the
        // derived chain stays homogeneous and avoids the cross-protocol request
        // conversion that an OpenAI-compat endpoint rejects (-10003).
        let cfg = cfg_with_fallback(
            None,
            vec![
                ("primary", provider_config_with_protocol("anthropic")),
                ("a_openai", provider_config_with_protocol("openai")),
                ("z_anthropic", provider_config_with_protocol("anthropic")),
            ],
        );
        let built = built_map(&["a_openai", "z_anthropic"]);
        let (nodes, auto_derived) = assemble_fallbacks(&cfg, "primary", &built, &HashMap::new());
        assert!(auto_derived, "no configured chain → auto-derived");
        // Same-protocol (anthropic) first despite the later name, then the
        // cross-protocol one — protocol affinity beats the name-sort tiebreak.
        assert_eq!(fallback_names(&nodes), vec!["z_anthropic", "a_openai"]);
    }

    #[test]
    fn assemble_fallbacks_honors_explicit_chain_without_auto_deriving() {
        // A valid explicit chain is used verbatim; auto-derivation must NOT
        // append other enabled providers (`aux`) behind operator intent.
        let cfg = cfg_with_fallback(
            Some(FallbackProviderToml {
                chain: vec!["fb".to_string()],
                ..Default::default()
            }),
            vec![
                ("primary", mock_provider_config()),
                ("fb", mock_provider_config()),
                ("aux", mock_provider_config()),
            ],
        );
        let built = built_map(&["fb", "aux"]);
        let (nodes, auto_derived) = assemble_fallbacks(&cfg, "primary", &built, &HashMap::new());
        assert!(
            !auto_derived,
            "explicit chain → honored static, not auto-derived"
        );
        assert_eq!(fallback_names(&nodes), vec!["fb"]);
    }

    #[test]
    fn assemble_fallbacks_falls_back_to_the_legacy_general_key() {
        // `[general] fallback_providers` promises in its own doc comment that
        // these providers are tried in order on a transient failure. Its only
        // consumer used to be the registry's pre-request resolver, which named
        // a badge and dialed nothing — so an operator who set it silently got
        // the auto-derived name-sorted chain instead of the order they asked
        // for. It now feeds the chain that is actually walked.
        let mut cfg = cfg_with_fallback(
            None,
            vec![
                ("primary", mock_provider_config()),
                ("aaa", mock_provider_config()),
                ("zzz", mock_provider_config()),
            ],
        );
        cfg.general.fallback_providers = vec!["zzz".to_string(), "aaa".to_string()];

        let built = built_map(&["aaa", "zzz"]);
        let (nodes, auto_derived) = assemble_fallbacks(&cfg, "primary", &built, &HashMap::new());
        assert!(
            !auto_derived,
            "the legacy key is operator intent, not a derived chain"
        );
        assert_eq!(
            fallback_names(&nodes),
            vec!["zzz", "aaa"],
            "operator order must survive; auto-derivation would have name-sorted these"
        );
    }

    #[test]
    fn the_canonical_chain_outranks_the_legacy_general_key() {
        let mut cfg = cfg_with_fallback(
            Some(FallbackProviderToml {
                chain: vec!["fb".to_string()],
                ..Default::default()
            }),
            vec![
                ("primary", mock_provider_config()),
                ("fb", mock_provider_config()),
                ("legacy", mock_provider_config()),
            ],
        );
        cfg.general.fallback_providers = vec!["legacy".to_string()];

        let built = built_map(&["fb", "legacy"]);
        let (nodes, _) = assemble_fallbacks(&cfg, "primary", &built, &HashMap::new());
        assert_eq!(fallback_names(&nodes), vec!["fb"]);
    }

    /// The compaction budget is sized from the chain the walk uses, so a
    /// provider the walk cannot reach does not shrink it. Here the walk takes
    /// the legacy `[general] fallback_providers` (`mid`); `tiny` is enabled
    /// but outside it. The config-level twin this replaced ignored the legacy
    /// key and counted every enabled provider, pinning the budget to `tiny`'s
    /// 16k floor.
    #[test]
    fn the_budget_is_sized_from_the_chain_the_walk_uses() {
        let with_model = |model: &str| {
            let mut pc = mock_provider_config();
            pc.models = vec![model.to_string()];
            pc
        };
        let mut primary = with_model("claude-sonnet-4-6");
        primary.context_window = Some(1_000_000);
        primary.max_tokens = Some(64_000);
        let mut cfg = cfg_with_fallback(
            None,
            vec![
                ("primary", primary),
                ("mid", with_model("kimi-k2")),
                ("tiny", with_model("step-1-8k")),
            ],
        );
        cfg.general.fallback_providers = vec!["mid".to_string()];

        let chain = build_failover_chain(&cfg, "primary", mock_handle("primary"));
        let fallbacks = chain_fallback_names(&chain);
        assert_eq!(fallbacks, vec!["mid".to_string()], "the walk's own chain");

        let budget = crate::orchestrator::deps_builder::build_context_budget_config(
            &cfg, "primary", &fallbacks,
        )
        .expect("context management is on by default");
        let kimi = crate::providers::model_catalog::capabilities_for("kimi-k2").expect("catalog");
        assert_eq!(
            budget.token_budget,
            u64::from(kimi.context_window) - u64::from(kimi.max_output_tokens),
            "sized for the narrowest provider the walk can reach, not for `tiny`"
        );
    }

    #[test]
    fn failover_chain_wraps_primary_even_without_fallback_section() {
        // No `[fallback_provider]` — the primary is still wrapped so it gains
        // model-level fallback, transient retry, and a circuit breaker.
        let cfg = cfg_with_fallback(None, vec![("primary", mock_provider_config())]);
        let chain = build_failover_chain(&cfg, "primary", mock_handle("primary"));
        assert_eq!(chain.default.current().name(), "failover");
        // Only the primary is configured → no provider-route overrides.
        assert!(chain.agent_overrides.is_empty());
    }

    #[test]
    fn failover_chain_builds_with_configured_chain() {
        let cfg = cfg_with_fallback(
            Some(FallbackProviderToml {
                chain: vec!["fb".to_string()],
                ..Default::default()
            }),
            vec![
                ("primary", mock_provider_config()),
                ("fb", mock_provider_config()),
            ],
        );
        let chain = build_failover_chain(&cfg, "primary", mock_handle("primary"));
        assert_eq!(chain.default.current().name(), "failover");
        // `fb` is a non-primary configured provider → it gets a pinned
        // provider-route override; the primary never gets one because selecting
        // it is equivalent to the default route.
        assert!(chain.agent_overrides.contains_key("fb"));
        assert!(!chain.agent_overrides.contains_key("primary"));
        assert_eq!(chain.agent_overrides["fb"].name(), "failover");
    }

    #[test]
    fn failover_chain_skips_self_reference_and_unknown_providers() {
        // `Primary` (self, case-insensitive) and `ghost` (absent from
        // `[providers]`) are both skipped with a warn log; the build still
        // succeeds and yields a failover handle.
        let cfg = cfg_with_fallback(
            Some(FallbackProviderToml {
                chain: vec!["Primary".to_string(), "ghost".to_string()],
                ..Default::default()
            }),
            vec![("primary", mock_provider_config())],
        );
        let chain = build_failover_chain(&cfg, "primary", mock_handle("primary"));
        assert_eq!(chain.default.current().name(), "failover");
    }

    #[test]
    fn agent_overrides_cover_every_non_primary_provider() {
        // Three providers configured; `aux1` / `aux2` are not even in the
        // fallback chain, but explicit provider/model routes can pin either
        // configured provider.
        let cfg = cfg_with_fallback(
            Some(FallbackProviderToml {
                chain: vec!["aux1".to_string()],
                ..Default::default()
            }),
            vec![
                ("primary", mock_provider_config()),
                ("aux1", mock_provider_config()),
                ("aux2", mock_provider_config()),
            ],
        );
        let chain = build_failover_chain(&cfg, "primary", mock_handle("primary"));
        assert_eq!(chain.agent_overrides.len(), 2);
        assert!(chain.agent_overrides.contains_key("aux1"));
        assert!(chain.agent_overrides.contains_key("aux2"));
        assert!(!chain.agent_overrides.contains_key("primary"));
    }
}
