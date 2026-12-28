//! Model profiles for delegation, with optional catalog browsing and live refresh.

use crate::providers::model_policy::{ModelHealth, Purpose};
use crate::providers::session_model_handle::selectable_models;
use aleph_protocol::providers::ModelTarget;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::types::provider::ModelDef;
use crate::config::Config;
use crate::error::Result;
use crate::gateway::security::SharedTokenManager;
use crate::providers::metadata::Modality;
use crate::providers::model_catalog::{ModelRecord, ModelSource};
use crate::sync_primitives::Arc;
use tokio::sync::RwLock;

use crate::providers::probe::provider_vault_key;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListModelsArgs {
    #[serde(default)]
    #[schemars(description = "Include catalog entries outside the current delegation scope.")]
    pub all: bool,

    /// When true, ask each credentialed provider for its live model list
    /// before answering.
    #[serde(default)]
    #[schemars(
        description = "Ask each configured provider for its current model list before answering \
            (one network call per provider, ~10s cap each). Use when the built-in roster looks \
            stale, when a model you expect is missing, or when the provider is an aggregator \
            whose catalog changes independently of Aleph releases."
    )]
    pub refresh: bool,
}

/// One catalog model with its static capability + cost metadata. Absent
/// fields (`None`) mean "not in the reference table" — unknown, not zero.
#[derive(Debug, Clone, Serialize)]
pub struct ModelEntry {
    /// Provider ID for delegation or a user-confirmed session proposal.
    pub provider: String,
    /// Exact model ID, including any vendor namespace.
    pub model: String,
    /// The provider has a usable credential (config `api_key` or vault entry).
    pub configured: bool,
    pub selectable: bool,
    pub delegatable: bool,
    pub health: ModelHealth,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub specialty: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_note: Option<String>,
    /// This is the current system default (provider + its default model).
    pub is_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Max total context window in tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Max output tokens per response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Accepts image input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    /// Supports native tool / function calling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    /// Has an extended-thinking / reasoning mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_reasoning: Option<bool>,
    /// USD per million input tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_per_mtok: Option<f64>,
    /// USD per million output tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_per_mtok: Option<f64>,
    /// `"direct"` when the rate is the serving provider's own published price,
    /// `"vendor_inferred"` when it was taken from the model's vendor because
    /// the provider is an aggregator / cloud reseller — treat the latter as a
    /// floor. Absent when the model has no rate at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_basis: Option<crate::pricing::RateBasis>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cost_tiers: Vec<aleph_protocol::providers::catalog::RateTier>,
    /// Endpoint locality of the provider serving this model: `"local"`
    /// (on-machine / LAN) or `"cloud"` (public API). Lets the model prefer an
    /// on-machine option (privacy / offline / cost) when one exists. Always
    /// present — an absent/unparseable `base_url` classifies as `"cloud"`.
    pub endpoint: String,
    /// `"active"` / `"preview"` / `"deprecated"`. A deprecated id will be
    /// refused by `select_model`; prefer `successor` instead.
    pub status: String,
    /// The model the vendor points at, when this one is deprecated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub successor: Option<String>,
    /// Caveat attached to a non-active status (retirement date, preview note).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_note: Option<String>,
    /// How Aleph knows about this id: `"preset_default"` (the provider's
    /// shipped default), `"preset_fallback"` (a curated alternative from the
    /// same vendor), `"preset_aux"` (the cheap tier), `"configured"` (listed
    /// by the operator) or `"discovered"` (returned by the provider's live
    /// `/models` endpoint just now).
    pub source: String,
}

#[derive(Debug, Serialize)]
pub struct ListModelsOutput {
    pub ok: bool,
    /// Delegatable models by default, with additional references for `all`.
    pub models: Vec<ModelEntry>,
    /// Human-readable summary (counts + current default + the `all` hint).
    pub message: String,
}

/// LLM-facing model catalog. Holds optional handles injected at registry
/// construction (mirrors [`SelfConfigTool`](crate::builtin_tools::self_config)):
/// config for the provider/credential state, vault for keys stored outside
/// `config.toml`.
#[derive(Clone, Default)]
pub struct ListModelsTool {
    config: Option<Arc<RwLock<Config>>>,
    vault: Option<Arc<SharedTokenManager>>,
}

impl ListModelsTool {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(mut self, config: Arc<RwLock<Config>>) -> Self {
        self.config = Some(config);
        self
    }

    pub fn with_vault(mut self, vault: Arc<SharedTokenManager>) -> Self {
        self.vault = Some(vault);
        self
    }

    /// The provider's usable credential: an `api_key` in `config.toml` or a
    /// secret under `ai:{provider}` in the vault. Mirrors `handle_catalog`'s
    /// `has_api_key` derivation.
    fn resolve_api_key(&self, name: &str, cfg_api_key: Option<&String>) -> Option<String> {
        if let Some(key) = cfg_api_key {
            return Some(key.clone());
        }
        let vault = self.vault.as_ref()?;
        crate::gateway::handlers::resolve_vault_secret(&provider_vault_key(name), vault)
    }

    /// True when the provider has a usable credential.
    fn provider_configured(&self, name: &str, cfg_api_key: Option<&String>) -> bool {
        self.resolve_api_key(name, cfg_api_key).is_some()
    }

    /// Ask every credentialed provider for its live model list, concurrently.
    ///
    /// Returns providers with an accepted fresh, cached, or stale inventory. The
    /// projection reads the current inventory after all requests finish.
    /// Failures are dropped, not surfaced as errors: discovery is an
    /// enrichment pass over a catalog that already works, so one unreachable
    /// vendor must not fail the tool call. The per-provider reasons are logged
    /// and the counts come back in the tool's `message`.
    ///
    /// The config lock is taken only to *build the target list* and released
    /// before any network call — a `list_models { refresh: true }` must not
    /// hold a read lock across ~10s of I/O while other turns want to write it.
    async fn discover_live_models(
        &self,
        config: &Arc<RwLock<Config>>,
    ) -> (
        Vec<(
            crate::providers::model_catalog::discovery::DiscoveredModels,
            DiscoverySource,
        )>,
        usize,
    ) {
        use crate::providers::model_catalog::{
            refresh_configured_models, RefreshMode, RefreshOutcome,
        };
        let targets: Vec<_> = {
            let cfg = config.read().await;
            cfg.providers
                .iter()
                .filter(|(name, pc)| {
                    pc.enabled
                        && crate::providers::model_catalog::discovery::listing_address(&cfg, name)
                            .is_ok()
                        && self.provider_configured(name, pc.api_key.as_ref())
                })
                .map(|(name, _)| name.clone())
                .collect()
        };
        let attempted = targets.len();
        let results = futures::future::join_all(targets.into_iter().map(|provider| async move {
            let outcome = refresh_configured_models(
                config,
                &provider,
                RefreshMode::PreferFreshCache,
                |name, _| self.resolve_api_key(name, None),
            )
            .await;
            (provider, outcome)
        }))
        .await;
        let out = results.into_iter().filter_map(|(provider, outcome)| {
            match outcome {
                Ok(RefreshOutcome::Fresh(listing)) => Some((listing, DiscoverySource::Fresh)),
                Ok(RefreshOutcome::CacheHit(listing)) => Some((listing, DiscoverySource::Cache)),
                Ok(RefreshOutcome::Stale { listing, cause }) => {
                    tracing::debug!(%provider, error = %cause, "model discovery failed; checking stale inventory");
                    Some((listing, DiscoverySource::Stale))
                }
                Err(error) => {
                    tracing::debug!(%provider, %error, "model discovery skipped");
                    None
                }
            }
        }).collect();
        (out, attempted)
    }
}

enum DiscoverySource {
    Fresh,
    Cache,
    Stale,
}

/// Look up the operator-declared override for `model` from a `model_defs`
/// list. None if no row matches — `enrich` then falls back to the catalog
/// join for that id.
fn model_def_for<'a>(model_defs: &'a [ModelDef], model: &str) -> Option<&'a ModelDef> {
    model_defs.iter().find(|d| d.id == model)
}

/// Project a `(provider, model)` pair into a fully-enriched [`ModelEntry`].
///
/// The four-table join itself lives in
/// [`ModelRecord::resolve`](crate::providers::model_catalog::ModelRecord) —
/// this only flattens it into the tool's wire shape, so a fifth dimension
/// added to the catalog reaches the LLM without another hand-written join.
fn enrich(
    provider: &str,
    model: &str,
    configured: bool,
    is_default: bool,
    display_name: Option<String>,
    base_url: Option<&str>,
    protocol: Option<&str>,
    source: ModelSource,
    model_def: Option<&crate::config::types::provider::ModelDef>,
) -> ModelEntry {
    let record =
        ModelRecord::resolve_with_protocol(provider, model, base_url, protocol, source, model_def);
    profile(record, configured, is_default, display_name)
}

fn profile(
    record: ModelRecord,
    configured: bool,
    is_default: bool,
    display_name: Option<String>,
) -> ModelEntry {
    let caps = record.capabilities;
    let rate = record.cost;
    ModelEntry {
        selectable: false,
        delegatable: false,
        health: ModelHealth::Unknown,
        specialty: None,
        user_note: None,
        provider: record.provider,
        model: record.model,
        configured,
        is_default,
        display_name,
        context_window: caps.map(|c| c.context_window),
        max_output_tokens: caps.map(|c| c.max_output_tokens),
        supports_vision: caps.map(|c| c.supports_vision),
        supports_tools: caps.map(|c| c.supports_tools),
        supports_reasoning: caps.map(|c| c.supports_reasoning),
        input_per_mtok: rate.and_then(|r| r.input_per_mtok),
        output_per_mtok: rate.and_then(|r| r.output_per_mtok),
        price_basis: rate.map(|r| r.basis),
        cost_tiers: record.cost_tiers,
        endpoint: record.endpoint.as_str().to_string(),
        status: record.lifecycle.status.as_str().to_string(),
        successor: record.lifecycle.successor.map(|s| s.into_owned()),
        status_note: record.lifecycle.note.map(|s| s.into_owned()),
        source: record.source.as_str().to_string(),
    }
}

#[async_trait]
impl crate::tools::AlephTool for ListModelsTool {
    const NAME: &'static str = "list_models";
    const DESCRIPTION: &'static str =
        "List models available for delegation with exact provider and model IDs, capabilities, \
        pricing, lifecycle and health. User notes and specialties are descriptive only. \
        Delegation leaves the session unchanged. Use select_model only to propose a session \
        change for user confirmation. Pass all=true to browse additional entries, or refresh=true for live provider listings.";

    type Args = ListModelsArgs;
    type Output = ListModelsOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let Some(config) = self.config.as_ref() else {
            return Ok(ListModelsOutput {
                ok: false,
                models: Vec::new(),
                message: "Model catalog unavailable: no config handle.".to_string(),
            });
        };

        // Live discovery runs before the main read lock is taken (see
        // `discover_live_models`) so no network I/O happens under it.
        let (accepted, discovery_attempted) = if args.refresh {
            self.discover_live_models(config).await
        } else {
            (Vec::new(), 0)
        };

        let guard = config.read().await;
        let (mut fresh_count, mut cache_count, mut stale_count) = (0, 0, 0);
        let discovered: std::collections::HashMap<String, Vec<String>> = accepted
            .into_iter()
            .filter_map(|(accepted, source)| {
                let provider = &accepted.provider;
                if !guard.providers.get(provider).is_some_and(|pc| pc.enabled) {
                    return None;
                }
                let listing = crate::providers::model_catalog::discovery::configured_inventory(
                    config,
                    &guard,
                    provider,
                    |name, _| self.resolve_api_key(name, None),
                )?;
                if !listing.same_acceptance(&accepted) {
                    return None;
                }
                match source {
                    DiscoverySource::Fresh => fresh_count += 1,
                    DiscoverySource::Cache => cache_count += 1,
                    DiscoverySource::Stale => stale_count += 1,
                }
                Some((
                    accepted.provider,
                    accepted.models.into_iter().map(|model| model.id).collect(),
                ))
            })
            .collect();
        let default_provider = guard.general.default_provider.clone();

        let mut models: Vec<ModelEntry> = Vec::new();
        let mut configured_providers = std::collections::HashSet::new();

        let snapshot = selectable_models();
        let session = crate::tools::turn_context::current_turn_context()
            .map(|ctx| ctx.session_key.to_key_string());
        if let Some(snapshot) = snapshot.as_ref() {
            let origin = snapshot.delegation_origin(&guard, session.as_deref());
            for choice in snapshot.choices() {
                let target = ModelTarget {
                    provider: choice.provider,
                    model: choice.model,
                };
                let Some(record) = snapshot.record(&target) else {
                    continue;
                };
                let delegatable = origin.as_ref().is_some_and(|origin| {
                    snapshot
                        .eligible(origin, &target, Purpose::Delegation)
                        .is_ok()
                });
                if !args.all && !delegatable {
                    continue;
                }
                let is_default = default_provider.as_ref() == Some(&target.provider)
                    && guard
                        .providers
                        .get(&target.provider)
                        .is_some_and(|pc| pc.default_model() == target.model);
                let mut row = profile(
                    record.clone(),
                    true,
                    is_default,
                    Some(choice.provider_label),
                );
                row.selectable = row.status != "deprecated";
                row.delegatable = delegatable;
                row.health = snapshot.model_health(&target);
                if let Some(note) = snapshot.note(&target) {
                    row.specialty.clone_from(&note.specialty);
                    row.user_note.clone_from(&note.note);
                }
                configured_providers.insert(target.provider);
                models.push(row);
            }
        }

        if args.all {
            self.append_catalog(&guard, &discovered, &mut models, &mut configured_providers);
        }

        // Configured first, then by provider name, then model — deterministic.
        models.sort_by(|a, b| {
            b.configured
                .cmp(&a.configured)
                .then_with(|| a.provider.cmp(&b.provider))
                .then_with(|| a.model.cmp(&b.model))
        });

        models.dedup_by(|a, b| a.provider == b.provider && a.model == b.model);

        let default_label = match &default_provider {
            Some(p) => format!("current default provider: '{p}'"),
            None => "no default provider set".to_string(),
        };
        let mut message = format!(
            "{} model(s) across {} configured provider(s); {}. {}",
            models.len(),
            configured_providers.len(),
            default_label,
            if args.all {
                "Showing all presets."
            } else {
                "Only delegatable models shown. Pass all=true to browse the catalog."
            }
        );
        if args.refresh {
            // Say how many providers actually answered. Silence here would let
            // "I refreshed and this is everything" stand for "every provider I
            // asked timed out and you are reading the built-in roster".
            message.push_str(&format!(
                " Live refresh: {fresh_count}/{discovery_attempted} provider(s) returned fresh lists; \
                 {cache_count} recent cached, {stale_count} stale after an error."
            ));
        }
        let deprecated = models.iter().filter(|m| m.status == "deprecated").count();
        if deprecated > 0 {
            message.push_str(&format!(
                " {deprecated} listed id(s) are deprecated — see `successor` before selecting."
            ));
        }

        message.push_str(" Delegation leaves the session unchanged. Session changes require user confirmation via select_model.");

        Ok(ListModelsOutput {
            ok: true,
            models,
            message,
        })
    }
}

impl ListModelsTool {
    fn append_catalog(
        &self,
        guard: &Config,
        discovered: &std::collections::HashMap<String, Vec<String>>,
        models: &mut Vec<ModelEntry>,
        configured_providers: &mut std::collections::HashSet<String>,
    ) {
        let default_provider = &guard.general.default_provider;
        // Built-in chat presets, joined with per-provider credential state.
        let entries = crate::providers::catalog::presets_for_modality(Modality::Chat);
        let preset_ids: std::collections::HashSet<&str> = entries.iter().map(|e| e.name).collect();

        for entry in &entries {
            let Some(preset) = crate::providers::presets::get_preset(entry.name) else {
                continue;
            };
            // A provider configured under an *alias* (`kimi` for `moonshot`)
            // attaches to the canonical row. The matched config key matters
            // beyond the config itself: vault secrets (`ai:<name>`) and
            // discovery results are both keyed by the *config* name, not the
            // canonical one.
            let (cfg_name, cfg) = match guard.providers.get_key_value(entry.name).or_else(|| {
                preset
                    .aliases
                    .iter()
                    .find_map(|a| guard.providers.get_key_value(*a))
            }) {
                Some((n, c)) => (n.as_str(), Some(c)),
                None => (entry.name, None),
            };
            let configured =
                self.provider_configured(cfg_name, cfg.and_then(|c| c.api_key.as_ref()));
            if configured {
                configured_providers.insert(cfg_name.to_string());
            }
            let display_name = preset.display_name.map(String::from);

            let curated: Vec<(String, ModelSource)> = if configured {
                preset
                    .fallback_models
                    .iter()
                    .map(|m| ((*m).to_string(), ModelSource::PresetFallback))
                    .chain(
                        preset
                            .default_aux_model
                            .map(|m| (m.to_string(), ModelSource::PresetAux)),
                    )
                    .collect()
            } else {
                Vec::new()
            };
            let effective =
                crate::providers::presets::get_merged_preset(entry.name, &guard.presets_override);
            let catalog = if configured {
                preset.catalog_models_for(
                    cfg.and_then(|c| c.base_url.as_deref())
                        .or_else(|| effective.as_ref().map(|preset| preset.base_url.as_str())),
                    cfg.and_then(|c| c.protocol.as_deref())
                        .or_else(|| effective.as_ref().map(|preset| preset.protocol.as_str())),
                )
            } else {
                &[]
            };
            let candidates: Vec<(String, ModelSource)> =
                std::iter::once((preset.default_model.to_string(), ModelSource::PresetDefault))
                    .chain(curated)
                    .chain(
                        cfg.map(|c| c.models.clone())
                            .unwrap_or_default()
                            .into_iter()
                            .map(|m| (m, ModelSource::Configured)),
                    )
                    .chain(
                        cfg.into_iter()
                            .flat_map(|c| &c.model_defs)
                            .map(|def| (def.id.clone(), ModelSource::Configured)),
                    )
                    .chain(
                        discovered
                            .get(cfg_name)
                            .into_iter()
                            .flatten()
                            .map(|m| (m.clone(), ModelSource::Discovered)),
                    )
                    .chain(
                        catalog
                            .iter()
                            .map(|m| (m.to_string(), ModelSource::PresetCatalog)),
                    )
                    .collect();

            // Reference-only entries come after configured and discovered IDs.
            let mut seen = std::collections::HashSet::new();
            for (model, source) in candidates {
                let key = model.to_ascii_lowercase();
                if model.is_empty() || !seen.insert(key) {
                    continue;
                }
                let is_default = default_provider.as_deref() == Some(cfg_name)
                    && model == cfg.map_or(preset.default_model, |pc| pc.default_model());
                models.push(enrich(
                    cfg_name,
                    &model,
                    configured,
                    is_default,
                    display_name.clone(),
                    cfg.and_then(|c| c.base_url.as_deref())
                        .or_else(|| effective.as_ref().map(|p| p.base_url.as_str())),
                    cfg.and_then(|c| c.protocol.as_deref())
                        .or_else(|| effective.as_ref().map(|p| p.protocol.as_str())),
                    source,
                    cfg.and_then(|c| model_def_for(&c.model_defs, &model)),
                ));
            }
        }

        // Custom providers: user-added entries with no matching built-in preset
        // (e.g. an OpenAI-compatible relay). Same credential gate. A config
        // keyed by an *alias* (`kimi`) attached to its canonical row above,
        // so "no preset answers to this name" is the filter — not just "name
        // is not a canonical id".
        for (name, cfg) in &guard.providers {
            if preset_ids.contains(name.as_str())
                || crate::providers::presets::get_preset(name).is_some()
            {
                continue;
            }
            let configured = self.provider_configured(name, cfg.api_key.as_ref());
            if configured {
                configured_providers.insert(name.clone());
            }
            let candidates: Vec<(&String, ModelSource)> = cfg
                .models
                .iter()
                .map(|m| (m, ModelSource::Configured))
                .chain(
                    cfg.model_defs
                        .iter()
                        .map(|def| (&def.id, ModelSource::Configured)),
                )
                .chain(
                    discovered
                        .get(name.as_str())
                        .into_iter()
                        .flatten()
                        .map(|m| (m, ModelSource::Discovered)),
                )
                .collect();
            let mut seen = std::collections::HashSet::new();
            for (model, source) in candidates {
                if model.is_empty() || !seen.insert(model.to_ascii_lowercase()) {
                    continue;
                }
                let is_default = default_provider.as_deref() == Some(name.as_str())
                    && cfg.default_model() == model;
                models.push(enrich(
                    name,
                    model,
                    configured,
                    is_default,
                    None,
                    cfg.base_url.as_deref(),
                    cfg.protocol.as_deref(),
                    source,
                    model_def_for(&cfg.model_defs, model),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::AlephTool;
    use serde_json::json;

    fn config_with(
        provider: &str,
        api_key: Option<&str>,
        models: &[&str],
        default: bool,
    ) -> Arc<RwLock<Config>> {
        let mut cfg = Config::default();
        let pc: crate::config::types::provider::ProviderConfig = serde_json::from_value(json!({
            "api_key": api_key,
            "enabled": true,
            "models": models,
        }))
        .unwrap();
        cfg.providers.insert(provider.to_string(), pc);
        if default {
            cfg.general.default_provider = Some(provider.to_string());
        }
        Arc::new(RwLock::new(cfg))
    }

    use crate::providers::session_model_handle::{
        update_configured_selection, with_test_selectable_models, SelectableModelsSnapshot,
    };

    use crate::providers::model_policy::EligibilityError;

    fn policy_target(provider: &str) -> ModelTarget {
        ModelTarget {
            provider: provider.into(),
            model: "vendor/model".into(),
        }
    }

    fn policy_config() -> Config {
        let mut config = Config::default();
        config.general.default_provider = Some("primary".into());
        for name in ["primary", "remote"] {
            config.providers.insert(
                name.into(),
                serde_json::from_value(json!({
                    "base_url": format!("https://{name}.example/v1"),
                    "api_key": "test-credential",
                    "enabled": true,
                    "models": ["vendor/model", "sibling"]
                }))
                .unwrap(),
            );
        }
        let target = policy_target("remote");
        let grant = published(&config).mount_grant(&target).unwrap();
        config.fallback_provider = Some(
            serde_json::from_value(json!({
                "selection": {"ordered": [target]},
                "manual_grants": [{"provider": "remote", "model": target.model, "mount": grant.mount}]
            }))
            .unwrap(),
        );
        config
    }

    fn published(config: &Config) -> SelectableModelsSnapshot {
        let routes = config
            .providers
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        SelectableModelsSnapshot::from_config(config, routes.clone(), &routes, |_| true)
    }

    #[tokio::test]
    async fn model_policy_discovery_is_not_permission() {
        let config = policy_config();
        let snapshot = published(&config);
        let origin = policy_target("primary");
        let resolved = snapshot.resolve(Some("remote"), "vendor/model").unwrap();
        let target = ModelTarget {
            provider: resolved.provider.unwrap(),
            model: resolved.model,
        };
        assert_eq!(target.model, "vendor/model");
        assert_eq!(
            snapshot.eligible(&origin, &target, Purpose::ManualFallback),
            Ok(())
        );
        for purpose in [Purpose::AutomaticFallback, Purpose::Delegation] {
            assert_eq!(
                snapshot.eligible(&origin, &target, purpose),
                Err(EligibilityError::Unauthorized)
            );
        }
        let tool = ListModelsTool::new().with_config(Arc::new(RwLock::new(config)));
        with_test_selectable_models(Some(snapshot), async {
            let out = tool.call(ListModelsArgs::default()).await.unwrap();
            assert!(out
                .models
                .iter()
                .any(|m| m.provider == "primary" && m.model == "sibling"));
            assert!(out.models.iter().all(|m| m.provider != "remote"));
            let all = tool
                .call(ListModelsArgs {
                    all: true,
                    refresh: false,
                })
                .await
                .unwrap();
            assert!(all
                .models
                .iter()
                .any(|m| m.provider == "remote" && m.model == "vendor/model"));
        })
        .await;
    }

    fn mounted(config: &Config) -> SelectableModelsSnapshot {
        use crate::providers::{create_provider, FailoverProvider, StaticDefault};
        let transport = |name: &str| {
            let mut pc = config.providers.get(name)?.clone();
            if pc.protocol() != "ollama" {
                pc.api_key.get_or_insert_with(|| "vault-key".into());
            }
            Some(create_provider(name, pc).unwrap())
        };
        let chain = FailoverProvider::new(
            Arc::new(StaticDefault::new(transport("primary").unwrap())),
            Vec::new(),
            Default::default(),
            Default::default(),
            Default::default(),
        );
        published(config).with_mounted_routes(&Arc::new(chain), transport)
    }

    #[tokio::test]
    async fn model_policy_manual_migration_binds_only_initial_mounts() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let origin = policy_target("primary");
        let remote = policy_target("remote");
        let missing = policy_target("missing");
        for legacy in [false, true] {
            let mut config = policy_config();
            if legacy {
                config.fallback_provider = None;
                config.general.fallback_providers = vec!["REMOTE".into(), "missing".into()];
            } else {
                config.fallback_provider = Some(
                    serde_json::from_value(json!({
                        "selection": {"ordered": [remote, missing]}
                    }))
                    .unwrap(),
                );
            }
            let mut doc = toml::Value::try_from(&config).unwrap();
            doc.as_table_mut()
                .unwrap()
                .insert("unknown_section".into(), toml::Value::String("keep".into()));
            if !legacy {
                doc["fallback_provider"]
                    .as_table_mut()
                    .unwrap()
                    .insert("unknown_setting".into(), toml::Value::Boolean(true));
            }
            let original = toml::to_string(&doc).unwrap();
            let config: Config = toml::from_str(&original).unwrap();
            let live = RwLock::new(config.clone());
            let mut snapshot = mounted(&config);
            assert_eq!(
                snapshot.eligible(&origin, &remote, Purpose::ManualFallback),
                Err(EligibilityError::Unauthorized)
            );
            assert!(snapshot
                .migrate_manual_grants(&config, &live, &dir.path().join("absent"))
                .await
                .is_err());
            assert_eq!(
                snapshot.eligible(&origin, &remote, Purpose::ManualFallback),
                Err(EligibilityError::Unauthorized)
            );
            fs::write(&path, original).unwrap();
            snapshot
                .migrate_manual_grants(&config, &live, &path)
                .await
                .unwrap();
            assert_eq!(
                snapshot.eligible(&origin, &remote, Purpose::ManualFallback),
                Ok(())
            );
            let saved = fs::read_to_string(&path).unwrap();
            assert!(!saved.contains("vault-key"));
            let mut saved_doc: toml::Value = toml::from_str(&saved).unwrap();
            let table = saved_doc.as_table_mut().unwrap();
            if legacy {
                table.remove("fallback_provider");
            } else {
                table
                    .get_mut("fallback_provider")
                    .unwrap()
                    .as_table_mut()
                    .unwrap()
                    .remove("manual_grants");
            }
            assert_eq!(saved_doc, doc);
            let mut restarted: Config = toml::from_str(&saved).unwrap();
            assert_eq!(
                live.read().await.fallback_provider,
                restarted.fallback_provider
            );
            assert_eq!(
                mounted(&restarted).eligible(&origin, &remote, Purpose::ManualFallback),
                Ok(())
            );
            let mut added = restarted.providers["remote"].clone();
            added.base_url = Some("https://missing.example/v1".into());
            restarted.providers.insert("missing".into(), added);
            restarted.providers.get_mut("remote").unwrap().base_url =
                Some("https://replacement.example/v1".into());
            let mut next = mounted(&restarted);
            next.migrate_manual_grants(&restarted, &RwLock::new(restarted.clone()), &path)
                .await
                .unwrap();
            for target in [&remote, &missing] {
                assert_eq!(
                    next.eligible(&origin, target, Purpose::ManualFallback),
                    Err(EligibilityError::Unauthorized)
                );
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        }
    }

    fn restart_with_policy(env_key: &str, saved: &crate::config::types::FallbackProviderToml) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(env_key, toml::to_string(saved).unwrap())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
    }

    fn native_ollama_config(base_url: Option<&str>) -> Config {
        let mut config = policy_config();
        let provider = config.providers.get_mut("remote").unwrap();
        provider.protocol = Some("ollama".into());
        provider.base_url = base_url.map(str::to_owned);
        provider.api_key = None;
        config.fallback_provider = None;
        config
    }

    #[test]
    fn model_policy_ollama_restart_scopes_automatic_and_delegation_grants() {
        const POLICY: &str = "ALEPH_TEST_SAVED_OLLAMA_POLICY";
        let target = policy_target("remote");
        if let Ok(saved) = std::env::var(POLICY) {
            let origin = policy_target("primary");
            for (url, expected) in [
                ("http://localhost:11435", Ok(())),
                (
                    "http://localhost:11436",
                    Err(EligibilityError::Unauthorized),
                ),
            ] {
                let mut config = native_ollama_config(Some(url));
                config.fallback_provider = Some(toml::from_str(&saved).unwrap());
                let snapshot = mounted(&config);
                for purpose in [Purpose::AutomaticFallback, Purpose::Delegation] {
                    assert_eq!(snapshot.eligible(&origin, &target, purpose), expected);
                }
            }
            return;
        }
        let config = native_ollama_config(Some("http://localhost:11435/"));
        let grant = mounted(&config).mount_grant(&target).unwrap();
        let saved = crate::config::types::FallbackProviderToml {
            automatic_grants: vec![grant.clone()],
            delegation_grants: vec![grant],
            ..Default::default()
        };
        restart_with_policy(POLICY, &saved);
    }

    #[tokio::test]
    async fn model_policy_ollama_restart_preserves_legacy_manual_grant_only_for_original_endpoint()
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = native_ollama_config(None);
        config.general.fallback_providers = vec!["remote".into()];
        std::fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
        let config: Config = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut initial = mounted(&config);
        initial
            .migrate_manual_grants(&config, &RwLock::new(config.clone()), &path)
            .await
            .unwrap();
        let origin = policy_target("primary");
        let target = policy_target("remote");
        let saved = std::fs::read_to_string(&path).unwrap();
        for (url, expected) in [
            ("http://localhost:11434/", Ok(())),
            (
                "http://localhost:11435",
                Err(EligibilityError::Unauthorized),
            ),
        ] {
            let mut restarted: Config = toml::from_str(&saved).unwrap();
            restarted.providers.get_mut("remote").unwrap().base_url = Some(url.into());
            assert_eq!(
                mounted(&restarted).eligible(&origin, &target, Purpose::ManualFallback),
                expected
            );
        }
    }

    #[test]
    fn model_policy_restart_keeps_unchanged_mount_grants() {
        const POLICY: &str = "ALEPH_TEST_SAVED_FALLBACK_POLICY";
        let mut config = policy_config();
        let origin = policy_target("primary");
        let target = policy_target("remote");
        if let Ok(saved) = std::env::var(POLICY) {
            config.fallback_provider = Some(toml::from_str(&saved).unwrap());
            let snapshot = published(&config);
            assert_eq!(
                snapshot.eligible(&origin, &target, Purpose::ManualFallback),
                Ok(())
            );
            config.fallback_provider.as_mut().unwrap().selection = None;
            let snapshot = published(&config);
            for purpose in [Purpose::AutomaticFallback, Purpose::Delegation] {
                assert_eq!(snapshot.eligible(&origin, &target, purpose), Ok(()));
            }
            return;
        }
        let grant = published(&config).mount_grant(&target).unwrap();
        let mut saved = config.fallback_provider.unwrap();
        saved.automatic_grants.push(grant.clone());
        saved.delegation_grants.push(grant);
        restart_with_policy(POLICY, &saved);
    }

    #[test]
    fn model_policy_restart_rejects_replaced_manual_mount() {
        let mut config = policy_config();
        let origin = policy_target("primary");
        let target = policy_target("remote");
        let grant = published(&config).mount_grant(&target).unwrap();
        config
            .fallback_provider
            .as_mut()
            .unwrap()
            .delegation_grants
            .push(grant);
        config.providers.get_mut("remote").unwrap().base_url =
            Some("https://replacement.example/v1".into());
        let restarted = published(&config);
        for purpose in [Purpose::ManualFallback, Purpose::Delegation] {
            assert_eq!(
                restarted.eligible(&origin, &target, purpose),
                Err(EligibilityError::Unauthorized)
            );
        }
    }

    #[test]
    fn model_policy_discovered_relay_does_not_inherit_official_facts() {
        use crate::providers::capability_gate::RequestRequirements;
        for (provider, model, url, protocol) in [
            (
                "deepseek",
                "deepseek-flash",
                "https://relay.example/v1",
                "openai",
            ),
            (
                "deepseek",
                "deepseek-flash",
                "https://api.deepseek.com/",
                "anthropic",
            ),
            (
                "claude",
                "claude-opus-5-5",
                "https://relay.example/v1",
                "anthropic",
            ),
        ] {
            let mut config = policy_config();
            let mut relay = config.providers.remove("remote").unwrap();
            relay.base_url = Some(url.into());
            relay.protocol = Some(protocol.into());
            config.providers.insert(provider.into(), relay);
            let target = ModelTarget {
                provider: provider.into(),
                model: model.into(),
            };
            let snapshot = mounted(&config)
                .certify_discovery_transports(|_| true)
                .replace_discovered(
                    provider,
                    &[serde_json::from_value(json!({"id": model})).unwrap()],
                );
            let record = snapshot.record(&target).unwrap();
            assert_eq!(record.source, ModelSource::Discovered);
            assert_eq!(
                record.cost.as_ref().map(|cost| cost.basis),
                Some(crate::pricing::RateBasis::VendorInferred)
            );
            if provider == "deepseek" {
                let vision = RequestRequirements {
                    needs_vision: true,
                    ..Default::default()
                };
                assert_eq!(
                    snapshot.eligible_for(
                        &policy_target(provider),
                        &target,
                        Purpose::Delegation,
                        &vision,
                        false
                    ),
                    Err(EligibilityError::CapabilityMismatch)
                );
            }
        }
    }

    #[tokio::test]
    async fn model_policy_replaced_mount_revokes_grant() {
        let mut config = policy_config();
        let origin = policy_target("primary");
        let target = policy_target("remote");
        let grant = published(&config).mount_grant(&target).unwrap();
        config
            .fallback_provider
            .as_mut()
            .unwrap()
            .delegation_grants
            .push(grant);
        let snapshot = published(&config);
        assert_eq!(
            snapshot.eligible(&origin, &target, Purpose::Delegation),
            Ok(())
        );
        let mut rotated = config.clone();
        rotated.providers.get_mut("remote").unwrap().api_key = Some("another-credential".into());
        let remounted = published(&rotated);
        assert_eq!(
            remounted.eligible(&origin, &target, Purpose::Delegation),
            Err(EligibilityError::Unauthorized)
        );
        assert_eq!(
            remounted.eligible(&origin, &target, Purpose::ManualFallback),
            Err(EligibilityError::Unauthorized)
        );
        with_test_selectable_models(Some(snapshot), async {
            config.providers.get_mut("remote").unwrap().base_url =
                Some("https://replacement.example/v1".into());
            update_configured_selection(&config, |name| name == "remote");
            let snapshot = crate::providers::session_model_handle::selectable_models().unwrap();
            assert!(snapshot
                .eligible(&origin, &target, Purpose::Delegation)
                .is_err());
            assert_eq!(
                published(&config).eligible(&origin, &target, Purpose::Delegation),
                Err(EligibilityError::Unauthorized)
            );
            let tool = ListModelsTool::new().with_config(Arc::new(RwLock::new(config)));
            let out = tool.call(ListModelsArgs::default()).await.unwrap();
            assert!(out.models.iter().all(|m| m.provider != "remote"));
        })
        .await;
    }

    #[tokio::test]
    async fn model_policy_live_grants_and_notes_are_target_scoped() {
        use crate::providers::model_catalog::discovery_authority::config_replaced;
        let config = policy_config();
        let origin = policy_target("primary");
        let target = policy_target("remote");
        let snapshot = published(&config);
        let grant = snapshot.mount_grant(&target).unwrap();
        let mut next = config.clone();
        next.fallback_provider = Some(
            serde_json::from_value(json!({
                "automatic_grants": [grant],
                "notes": [{"target": target, "note": "supports vision", "specialty": "examples"}]
            }))
            .unwrap(),
        );
        assert_eq!(
            published(&next).eligible(&origin, &target, Purpose::AutomaticFallback),
            Ok(())
        );
        assert_eq!(
            published(&next).eligible(&origin, &target, Purpose::Delegation),
            Err(EligibilityError::Unauthorized)
        );
        next.fallback_provider
            .as_mut()
            .unwrap()
            .delegation_grants
            .push(grant);
        let config = Arc::new(RwLock::new(config));
        let tool = ListModelsTool::new().with_config(config.clone());
        with_test_selectable_models(Some(snapshot), async {
            {
                let mut live = config.write().await;
                config_replaced(&live, &next);
                *live = next;
            }
            let out = tool.call(ListModelsArgs::default()).await.unwrap();
            let row = out
                .models
                .iter()
                .find(|m| m.provider == "remote" && m.model == target.model)
                .unwrap();
            assert!(row.delegatable);
            assert_eq!(row.user_note.as_deref(), Some("supports vision"));
            assert_eq!(row.specialty.as_deref(), Some("examples"));
            assert_eq!(row.supports_vision, None);
            assert_eq!(row.health, ModelHealth::Unknown);
            assert!(out
                .models
                .iter()
                .filter(|m| m.provider == "primary")
                .all(|m| m.user_note.is_none()));
            assert!(!serde_json::to_string(&out)
                .unwrap()
                .contains("test-credential"));
            {
                let mut live = config.write().await;
                let mut revoked = live.clone();
                revoked
                    .fallback_provider
                    .as_mut()
                    .unwrap()
                    .delegation_grants
                    .clear();
                config_replaced(&live, &revoked);
                *live = revoked;
            }
            let snapshot = crate::providers::session_model_handle::selectable_models().unwrap();
            assert!(snapshot
                .eligible(&origin, &target, Purpose::Delegation)
                .is_err());
            let out = tool.call(ListModelsArgs::default()).await.unwrap();
            assert!(out.models.iter().all(|m| m.provider != "remote"));
        })
        .await;
    }

    #[tokio::test]
    async fn model_policy_missing_publication_does_not_authorize() {
        let tool = ListModelsTool::new().with_config(Arc::new(RwLock::new(policy_config())));
        with_test_selectable_models(None, async {
            let out = tool.call(ListModelsArgs::default()).await.unwrap();
            assert!(out.models.is_empty());
            let all = tool
                .call(ListModelsArgs {
                    all: true,
                    refresh: false,
                })
                .await
                .unwrap();
            assert!(!all.models.is_empty());
            assert!(all.models.iter().all(|m| !m.delegatable));
        })
        .await;
    }

    #[tokio::test]
    async fn model_policy_health_and_hard_requirements() {
        use crate::providers::capability_gate::RequestRequirements;
        use crate::providers::failover::health::SelectionHealth;
        let config = policy_config();
        let mut snapshot = published(&config);
        let health = SelectionHealth {
            breaker: Default::default(),
            providers: None,
            models: Some(Default::default()),
        };
        snapshot.health = Some(health.clone());
        let origin = policy_target("primary");
        let mut target = origin.clone();
        target.model = "sibling".into();
        let vision = RequestRequirements {
            needs_vision: true,
            ..Default::default()
        };
        assert_eq!(
            snapshot.eligible_for(&origin, &target, Purpose::Delegation, &vision, false),
            Err(EligibilityError::CapabilityMismatch)
        );
        assert_eq!(
            snapshot.eligible_for(
                &origin,
                &target,
                Purpose::Delegation,
                &RequestRequirements::default(),
                true
            ),
            Err(EligibilityError::Unauthorized)
        );
        assert_eq!(
            snapshot.eligible(&origin, &target, Purpose::Delegation),
            Ok(())
        );
        health
            .models
            .as_ref()
            .unwrap()
            .cool("primary", "sibling", std::time::Duration::from_secs(30))
            .await;
        assert_eq!(
            snapshot.eligible(&origin, &target, Purpose::Delegation),
            Err(EligibilityError::Cooling)
        );
        assert_eq!(
            snapshot.eligible(&origin, &origin, Purpose::Delegation),
            Ok(())
        );
        let tool = ListModelsTool::new().with_config(Arc::new(RwLock::new(config)));
        with_test_selectable_models(Some(snapshot), async {
            let out = tool.call(ListModelsArgs::default()).await.unwrap();
            assert!(!out.models.iter().any(|m| m.model == "sibling"));
            let all = tool
                .call(ListModelsArgs {
                    all: true,
                    refresh: false,
                })
                .await
                .unwrap();
            let row = all
                .models
                .iter()
                .find(|m| m.provider == "primary" && m.model == "sibling")
                .unwrap();
            assert_eq!(row.health, ModelHealth::Cooling);
            assert!(!row.delegatable);
        })
        .await;
    }

    #[test]
    fn model_policy_origin_uses_served_target_without_consuming_witness() {
        use crate::providers::route_witness::{record_success, take, Dialed};
        let config = policy_config();
        let snapshot = published(&config);
        let key = "model-policy-origin-test";
        let dial = |provider| Dialed::new(provider, Some("vendor/model".into()));
        record_success(key, dial("primary"), dial("remote"));
        assert_eq!(
            snapshot.delegation_origin(&config, Some(key)),
            Some(policy_target("remote"))
        );
        assert_eq!(take(key).unwrap().served.provider, "remote");
        assert_eq!(
            snapshot.delegation_origin(&config, Some(key)),
            Some(policy_target("primary"))
        );
    }

    #[test]
    fn model_policy_runtime_gates_and_locality() {
        let mut config = policy_config();
        let origin = policy_target("primary");
        let target = policy_target("remote");
        let routes = config
            .providers
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        let anonymous =
            SelectableModelsSnapshot::from_config(&config, routes.clone(), &routes, |name| {
                name != "remote"
            });
        assert_eq!(
            anonymous.eligible(&origin, &target, Purpose::ManualFallback),
            Err(EligibilityError::Unavailable)
        );
        config.providers.get_mut("remote").unwrap().enabled = false;
        assert_eq!(
            published(&config).eligible(&origin, &target, Purpose::ManualFallback),
            Err(EligibilityError::Unavailable)
        );
        config.providers.get_mut("remote").unwrap().enabled = true;
        config.providers.get_mut("remote").unwrap().base_url =
            Some("http://localhost:11434".into());
        let local = published(&config);
        assert_eq!(
            local.eligible(&origin, &target, Purpose::ManualFallback),
            Err(EligibilityError::Unauthorized)
        );
        config
            .fallback_provider
            .as_mut()
            .unwrap()
            .manual_grants
            .as_mut()
            .unwrap()[0]
            .mount = local.mount_grant(&target).unwrap().mount;
        let snapshot = published(&config);
        assert_eq!(
            snapshot.eligible_for(
                &origin,
                &target,
                Purpose::ManualFallback,
                &Default::default(),
                true
            ),
            Ok(())
        );
        let unknown = ModelTarget {
            provider: "remote".into(),
            model: "unknown".into(),
        };
        assert_eq!(
            snapshot.eligible(&origin, &unknown, Purpose::ManualFallback),
            Err(EligibilityError::Unknown)
        );
    }

    #[tokio::test]
    async fn lists_only_configured_by_default() {
        // The Anthropic preset is keyed "claude" (protocol "anthropic").
        // Credential it; every other preset (no api_key) is excluded.
        // (ProviderConfig.models rejects an empty list; the default model is
        // de-duplicated against it case-insensitively.)
        let cfg = config_with(
            "claude",
            Some("sk-test"),
            &["claude-sonnet-4-5-20250514"],
            true,
        );
        let snapshot = published(&*cfg.read().await);
        let tool = ListModelsTool::new().with_config(cfg);

        let out = with_test_selectable_models(Some(snapshot), tool.call(ListModelsArgs::default()))
            .await
            .unwrap();
        assert!(out.ok);
        assert!(!out.models.is_empty(), "configured provider must appear");
        assert!(
            out.models.iter().all(|m| m.provider == "claude"),
            "only the credentialed provider is listed by default"
        );
        // The anthropic default model carries capability + cost metadata.
        let def = out
            .models
            .iter()
            .find(|m| m.is_default)
            .expect("a default model");
        assert!(def.configured);
        assert!(def.context_window.is_some(), "capability metadata surfaced");
        assert!(def.input_per_mtok.is_some(), "cost metadata surfaced");
    }

    #[tokio::test]
    async fn all_flag_includes_unconfigured_presets() {
        let cfg = config_with(
            "claude",
            Some("sk-test"),
            &["claude-sonnet-4-5-20250514"],
            true,
        );
        let tool = ListModelsTool::new().with_config(cfg);

        let configured_only = tool
            .call(ListModelsArgs {
                all: false,
                refresh: false,
            })
            .await
            .unwrap();
        let everything = tool
            .call(ListModelsArgs {
                all: true,
                refresh: false,
            })
            .await
            .unwrap();
        assert!(
            everything.models.len() > configured_only.models.len(),
            "all=true surfaces presets without a credential"
        );
        // Unconfigured presets are flagged as such.
        assert!(everything.models.iter().any(|m| !m.configured));
    }

    #[tokio::test]
    async fn no_config_handle_is_graceful() {
        let tool = ListModelsTool::new();
        let out = tool.call(ListModelsArgs::default()).await.unwrap();
        assert!(!out.ok);
        assert!(out.models.is_empty());
    }

    #[test]
    fn enrich_surfaces_endpoint_locality() {
        // A public vendor base_url classifies as "cloud"; a loopback Ollama
        // endpoint classifies as "local" — letting the model prefer
        // on-machine inference when one is configured.
        let cloud = enrich(
            "claude",
            "claude-sonnet-4-6",
            true,
            true,
            None,
            Some("https://api.anthropic.com"),
            Some("anthropic"),
            ModelSource::PresetDefault,
            None,
        );
        assert_eq!(cloud.endpoint, "cloud");

        let local = enrich(
            "ollama",
            "llama-3.3-70b",
            true,
            false,
            None,
            Some("http://localhost:11434"),
            None,
            ModelSource::Configured,
            None,
        );
        assert_eq!(local.endpoint, "local");

        // Absent base_url falls back to the conservative cloud default.
        let unknown = enrich(
            "custom",
            "mystery-model",
            false,
            false,
            None,
            None,
            None,
            ModelSource::Configured,
            None,
        );
        assert_eq!(unknown.endpoint, "cloud");
    }

    /// The curated roster is the reason the LLM can now see more than one model
    /// per vendor. Before this round `list_models` returned only the default
    /// plus whatever the operator had typed into config, while the Panel picker
    /// showed the preset's whole fallback chain from the same data.
    #[tokio::test]
    async fn preset_fallbacks_and_aux_reach_the_model() {
        let cfg = config_with("claude", Some("sk-test"), &["claude-sonnet-5"], true);
        let tool = ListModelsTool::new().with_config(cfg);
        let out = tool
            .call(ListModelsArgs {
                all: true,
                refresh: false,
            })
            .await
            .unwrap();

        let ids: Vec<&str> = out.models.iter().map(|m| m.model.as_str()).collect();
        let preset = crate::providers::presets::get_preset("claude").unwrap();
        for expected in preset.fallback_models {
            assert!(
                ids.contains(expected),
                "fallback {expected} missing from {ids:?}"
            );
        }
        let aux = preset.default_aux_model.unwrap();
        assert!(ids.contains(&aux), "aux {aux} missing from {ids:?}");

        // Provenance is reported, so the model can tell a curated alternative
        // from something the operator pinned.
        let default_row = out.models.iter().find(|m| m.is_default).unwrap();
        assert_eq!(default_row.model, "claude-sonnet-5");
        assert!(out.models.iter().any(|m| m.source == "preset_fallback"));
    }

    /// Lifecycle reaches the model: a retired id it might otherwise pick is
    /// labelled, with the successor to use instead.
    #[tokio::test]
    async fn retired_configured_model_is_labelled_with_its_successor() {
        let cfg = config_with("deepseek", Some("sk-test"), &["deepseek-chat"], true);
        let snapshot = published(&*cfg.read().await);
        let retired = ModelTarget {
            provider: "deepseek".into(),
            model: "deepseek-chat".into(),
        };
        assert_eq!(
            snapshot.eligible(&retired, &retired, Purpose::Delegation),
            Err(EligibilityError::Unavailable)
        );
        let tool = ListModelsTool::new().with_config(cfg);
        let out = tool
            .call(ListModelsArgs {
                all: true,
                refresh: false,
            })
            .await
            .unwrap();

        let retired = out
            .models
            .iter()
            .find(|m| m.model == "deepseek-chat")
            .expect("configured model is listed");
        assert_eq!(retired.status, "deprecated");
        assert_eq!(retired.successor.as_deref(), Some("deepseek-v4-flash"));
        assert!(out.message.contains("deprecated"), "{}", out.message);

        // The preset's own default is current, and says so.
        assert!(out.models.iter().any(|m| m.provider == "deepseek"
            && m.source == "preset_default"
            && m.status == "active"));
    }

    /// Aggregator-served models used to carry no price at all, which also made
    /// `cost_aware` routing rank them last. They now price through the vendor,
    /// flagged so the reseller margin is not passed off as a quote.
    #[test]
    fn aggregator_rows_carry_an_inferred_price_basis() {
        let row = enrich(
            "openrouter",
            "anthropic/claude-sonnet-5",
            true,
            false,
            None,
            Some("https://openrouter.ai/api"),
            None,
            ModelSource::Configured,
            None,
        );
        assert_eq!(
            row.price_basis,
            Some(crate::pricing::RateBasis::VendorInferred)
        );
        assert!(row.input_per_mtok.is_some());

        let direct = enrich(
            "claude",
            "claude-sonnet-5",
            true,
            true,
            None,
            Some("https://api.anthropic.com"),
            Some("anthropic"),
            ModelSource::PresetDefault,
            None,
        );
        assert_eq!(direct.price_basis, Some(crate::pricing::RateBasis::Direct));
    }
}
