//! Immutable projection of the configured roster and published runtime readiness.
//! No credentials, provider instances, or independent registry live here.

use std::collections::{BTreeMap, BTreeSet};

use crate::providers::failover::health::SelectionHealth;
use crate::providers::failover::FailoverProvider;
use crate::providers::model_catalog::{ModelRecord, ModelSource};
use crate::providers::model_policy::{ModelMount, ModelPolicy};
use crate::sync_primitives::{Arc, Weak};
use aleph_protocol::providers::ModelTarget;
use serde::Serialize;

use super::SessionModelPref;
use crate::config::Config;
use crate::providers::{
    model_catalog, presets, protocols::ProtocolRegistry, reasoning_replay::ReasoningReplay,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSelectionError {
    Unavailable,
    Unknown {
        model: String,
        provider: Option<String>,
    },
    Ambiguous {
        model: String,
        providers: Vec<String>,
    },
    Unauthenticated {
        provider: String,
    },
    Unsupported {
        provider: String,
        model: String,
    },
}

impl std::fmt::Display for ModelSelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => write!(f, "Selectable model publication is unavailable; model unchanged."),
            Self::Unknown { model, provider } => write!(f, "Unknown model '{model}' or provider {provider:?}; model unchanged."),
            Self::Ambiguous { model, providers } => write!(f, "Model '{model}' is ambiguous across providers: {}; qualify the provider; model unchanged.", providers.join(", ")),
            Self::Unauthenticated { provider } => write!(f, "Provider '{provider}' has no published usable authentication; model unchanged."),
            Self::Unsupported { provider, model } => write!(f, "Provider '{provider}' or model '{model}' is not currently supported/available; model unchanged."),
        }
    }
}

#[derive(Clone, Debug)]
struct SelectableProvider {
    replay: ReasoningReplay,
    ladder: Vec<String>,
    models: BTreeMap<String, ModelRecord>,
    discovered: BTreeMap<String, ModelRecord>,
    mount: ModelMount,
    wire_family: String,
    mounted: bool,
    discovery_transport_current: bool,
    discovery_vault_backed: bool,
    authenticated: bool,
    available: bool,
}

impl SelectableProvider {
    fn set_mount(&mut self, mount: ModelMount) {
        let endpoint = model_catalog::endpoint_kind_for_base_url(mount.base_url.as_deref());
        self.mount = mount;
        for model in self.models.values_mut() {
            model.endpoint = endpoint;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct SelectableModelsSnapshot {
    // The exact names the run builder can resolve. Reload must not silently
    // grant a newly registered provider absent from that routing map.
    pub(super) routable: BTreeSet<String>,
    providers: BTreeMap<String, SelectableProvider>,
    pub(crate) policy: ModelPolicy,
    pub(crate) health: Option<SelectionHealth>,
    // Read the same swappable primary as the next request without keeping a
    // retired chain or its transports alive through the catalog.
    chain: Option<Weak<FailoverProvider>>,
}

impl SelectableModelsSnapshot {
    /// Project the same config/preset/discovery roster used by the catalog.
    /// `available` and `authenticated` are published construction/registry
    /// results, not guesses made by the selector. Neither retains credentials.
    pub fn from_config(
        config: &Config,
        routable: BTreeSet<String>,
        available: &BTreeSet<String>,
        authenticated: impl Fn(&str) -> bool,
    ) -> Self {
        let providers = config
            .providers
            .iter()
            .map(|(name, pc)| {
                let preset = presets::get_merged_preset(name, &config.presets_override);
                let base_url = pc
                    .base_url
                    .as_deref()
                    .or_else(|| preset.as_ref().map(|p| p.base_url.as_str()));
                let mut base: Vec<String> = pc
                    .all_models()
                    .iter()
                    .flat_map(|ids| ids.split(','))
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .collect();
                base.extend(pc.model_defs.iter().map(|def| def.id.clone()));
                if base.is_empty() {
                    if let Some(preset) = &preset {
                        base.push(preset.default_model.clone());
                    }
                }
                let protocol = pc
                    .protocol
                    .as_deref()
                    .or_else(|| preset.as_ref().map(|p| p.protocol.as_str()));
                let endpoint = model_catalog::endpoint_kind_for_base_url(base_url);
                let roster = presets::model_roster(
                    name,
                    base,
                    model_catalog::ModelSource::Configured,
                    &[],
                    base_url,
                    protocol,
                    &pc.model_defs,
                );
                let ladder = roster.iter().map(|model| model.id.clone()).collect();
                let models = roster
                    .into_iter()
                    .map(|model| {
                        (
                            model.id.clone(),
                            ModelRecord {
                                provider: name.clone(),
                                model: model.id,
                                source: model.source,
                                capabilities: model.capabilities,
                                cost: model.cost,
                                cost_tiers: model.cost_tiers,
                                lifecycle: model.lifecycle,
                                endpoint,
                            },
                        )
                    })
                    .collect();
                (
                    name.clone(),
                    SelectableProvider {
                        ladder,
                        replay: ReasoningReplay::for_target(
                            protocol
                                .and_then(ProtocolRegistry::registered_wire_family)
                                .or(protocol)
                                .unwrap_or_default(),
                            base_url,
                            pc.default_model(),
                        ),
                        models,
                        discovered: BTreeMap::new(),
                        mount: ModelMount::new(
                            name,
                            base_url,
                            protocol.unwrap_or("openai"),
                            pc.api_key.as_deref(),
                        ),
                        wire_family: protocol.unwrap_or("openai").to_owned(),
                        mounted: false,
                        discovery_transport_current: false,
                        discovery_vault_backed: pc.api_key.as_ref().is_none_or(String::is_empty),
                        authenticated: authenticated(name),
                        available: pc.enabled
                            && routable.contains(name)
                            && available.contains(name),
                    },
                )
            })
            .collect();
        Self {
            routable,
            providers,
            policy: ModelPolicy::from_config(config),
            health: None,
            chain: None,
        }
    }

    /// Certify only transports installed in the named run path. Config-only
    /// rebuilds preserve the previous certificate instead of issuing one.
    pub fn certify_discovery_transports(mut self, certified: impl Fn(&str) -> bool) -> Self {
        for (provider, entry) in &mut self.providers {
            entry.discovery_transport_current =
                entry.available && entry.authenticated && certified(provider);
        }
        self
    }

    pub fn replace_discovered(
        &self,
        provider: &str,
        models: &[model_catalog::discovery::DiscoveredModel],
    ) -> Self {
        let mut next = self.clone();
        if let Some(entry) = next.providers.get_mut(provider) {
            if entry.available && entry.authenticated && entry.discovery_transport_current {
                entry.discovered = models
                    .iter()
                    .map(|model| {
                        let record = ModelRecord::resolve_with_protocol(
                            provider,
                            &model.id,
                            entry.mount.base_url.as_deref(),
                            Some(&entry.mount.protocol),
                            ModelSource::Discovered,
                            None,
                        );
                        (model.id.clone(), record)
                    })
                    .collect();
            }
        }
        next
    }

    pub(super) fn replace_configured_roster(&mut self, config: &Config) {
        let mounted = self
            .providers
            .iter()
            .filter(|(_, entry)| entry.available)
            .map(|(name, _)| name.clone())
            .collect();
        let mut next = Self::from_config(config, self.routable.clone(), &mounted, |_| false);
        next.preserve_mounted_routes(self);
        *self = next;
    }

    pub(super) fn preserve_mounted_routes(&mut self, previous: &Self) {
        self.health.clone_from(&previous.health);
        self.chain.clone_from(&previous.chain);
        for (name, entry) in &mut self.providers {
            // Registry refresh alone does not replace the run builder's named
            // transports. Only a new boot publication certifies them again.
            if let Some(prior) = previous.providers.get(name) {
                entry.available &= prior.available;
                entry.mounted = prior.mounted;
                entry.set_mount(prior.mount.clone());
                entry.wire_family.clone_from(&prior.wire_family);
                entry.replay = prior.replay;
                entry.authenticated = prior.authenticated;
                entry.discovery_vault_backed = prior.discovery_vault_backed;
                entry.discovery_transport_current = prior.discovery_transport_current;
                entry.discovered.clone_from(&prior.discovered);
            } else {
                entry.available = false;
                entry.discovery_transport_current = false;
            }
        }
    }

    /// Withdraw execution eligibility while preserving configured IDs for raw
    /// ambiguity checks. Only an actual remount can certify the route again.
    pub(super) fn revoke_routes(&mut self, affected: impl Fn(&str) -> bool, vault_only: bool) {
        for (name, entry) in &mut self.providers {
            if affected(name) && (!vault_only || entry.discovery_vault_backed) {
                entry.available = false;
                entry.mounted = false;
                entry.mount.identity = uuid::Uuid::new_v4().to_string();
                entry.discovered.clear();
                entry.discovery_transport_current = false;
            }
        }
    }

    pub(super) fn restore_refreshed_credential(&mut self, provider: &str) {
        if let Some(entry) = self.providers.get_mut(provider) {
            if entry.discovery_vault_backed {
                entry.available = true;
                entry.authenticated = true;
            }
        }
    }

    /// Return only bindings this publication can select, in provider/model order.
    pub fn choices(&self) -> Vec<aleph_protocol::providers::ChatModelChoice> {
        let mut choices = Vec::new();
        for (provider, entry) in &self.providers {
            if !entry.available || !entry.authenticated {
                continue;
            }
            let provider_label = presets::get_preset(provider)
                .and_then(|preset| preset.display_name)
                .unwrap_or(provider);
            choices.extend(
                entry
                    .models
                    .keys()
                    .chain(
                        entry
                            .discovered
                            .keys()
                            .filter(|id| !entry.models.contains_key(*id)),
                    )
                    .map(|model| aleph_protocol::providers::ChatModelChoice {
                        provider: provider.clone(),
                        model: model.clone(),
                        provider_label: provider_label.to_owned(),
                        model_label: model.clone(),
                    }),
            );
        }
        choices.sort_by(|a, b| (&a.provider, &a.model).cmp(&(&b.provider, &b.model)));
        choices
    }

    pub(crate) fn legacy_provider(&self, key: &str) -> Option<&str> {
        self.routable
            .iter()
            .find(|name| name.eq_ignore_ascii_case(key))
            .map(String::as_str)
    }

    pub(crate) fn fallback_targets(
        &self,
        origin: &ModelTarget,
        req: &crate::providers::capability_gate::RequestRequirements,
        local_only: bool,
        strict: bool,
    ) -> (crate::providers::model_policy::Purpose, Vec<ModelTarget>) {
        use crate::orchestrator::deps_builder::provider_chain::FallbackScope;
        use crate::providers::model_policy::{ModelHealth, Purpose};
        let scope = self.policy.scope.as_ref().filter(|_| !strict);
        let automatic = matches!(scope, Some(FallbackScope::Automatic));
        let purpose = if automatic {
            Purpose::AutomaticFallback
        } else {
            Purpose::ManualFallback
        };
        let mut targets = match scope {
            Some(FallbackScope::Ordered(targets)) => targets.clone(),
            Some(FallbackScope::Legacy(names)) => {
                let mut seen = std::collections::HashSet::new();
                std::iter::once(&origin.provider)
                    .chain(names)
                    .filter_map(|key| self.legacy_provider(key))
                    .filter(|name| seen.insert(*name))
                    .flat_map(|provider| {
                        self.ladder(provider).iter().map(move |model| ModelTarget {
                            provider: provider.to_owned(),
                            model: model.clone(),
                        })
                    })
                    .collect()
            }
            Some(FallbackScope::Automatic) => self
                .choices()
                .into_iter()
                .map(|choice| ModelTarget {
                    provider: choice.provider,
                    model: choice.model,
                })
                .collect(),
            _ => Vec::new(),
        };
        targets.retain(|target| {
            self.eligible_except_health(origin, target, purpose, req, local_only)
                .is_ok()
                && self.model_health(target) != ModelHealth::Cooling
        });
        if automatic {
            targets.sort_by_cached_key(|target| {
                let caps = self.record(target).and_then(|record| record.capabilities);
                let coverage = caps.map_or(0, |caps| {
                    1 + u8::from(caps.supports_vision) + u8::from(caps.supports_tools)
                });
                let index = self
                    .ladder(&target.provider)
                    .iter()
                    .position(|id| id == &target.model)
                    .unwrap_or(usize::MAX);
                (
                    target.model != origin.model,
                    std::cmp::Reverse(coverage),
                    index,
                    self.providers[&target.provider].wire_family
                        != self.providers[&origin.provider].wire_family,
                    target.provider.clone(),
                    target.model.clone(),
                )
            });
        }
        (purpose, targets)
    }

    pub(crate) fn ladder(&self, provider: &str) -> &[String] {
        self.providers
            .get(provider)
            .map_or(&[], |entry| &entry.ladder)
    }

    pub(crate) fn is_local_mount(&self, name: &str) -> bool {
        self.providers.get(name).is_some_and(|entry| {
            model_catalog::endpoint_kind_for_base_url(entry.mount.base_url.as_deref())
                == model_catalog::EndpointKind::Local
        })
    }

    pub(crate) fn matches_transport(
        &self,
        name: &str,
        provider: &dyn crate::providers::AiProvider,
    ) -> bool {
        let Some(identity) = self.mount(name) else {
            return false;
        };
        let mounted = provider
            .as_http_provider()
            .map(|http| http.model_mount())
            .or_else(|| {
                provider
                    .as_ollama_provider()
                    .map(|ollama| ollama.model_mount())
            });
        mounted.map_or_else(
            || !self.providers[name].mounted,
            |mount| mount.identity == identity,
        )
    }

    pub(crate) fn record(&self, target: &ModelTarget) -> Option<&ModelRecord> {
        let entry = self.providers.get(&target.provider)?;
        entry
            .models
            .get(&target.model)
            .or_else(|| entry.discovered.get(&target.model))
    }

    pub(crate) fn mount(&self, provider: &str) -> Option<&str> {
        self.providers
            .get(provider)
            .filter(|p| p.available && p.authenticated)
            .map(|p| p.mount.identity.as_str())
    }

    pub(crate) fn policy_primary(&self, config: &Config) -> Option<ModelTarget> {
        if let Some(chain) = &self.chain {
            return chain.upgrade()?.policy_primary(self);
        }
        let provider = config.general.default_provider.as_ref()?;
        self.mount(provider)?;
        Some(ModelTarget {
            provider: provider.clone(),
            model: self.ladder(provider).first()?.clone(),
        })
    }

    pub fn with_mounted_routes(
        mut self,
        chain: &Arc<FailoverProvider>,
        transport: impl Fn(&str) -> Option<std::sync::Arc<dyn crate::providers::AiProvider>>,
    ) -> Self {
        self.chain = Some(Arc::downgrade(chain));
        self.health = Some(chain.selection_health());
        for (name, entry) in &mut self.providers {
            let mount = transport(name).and_then(|route| {
                // Custom protocols may extend a different wire family.
                entry.wire_family = route.protocol().into_owned();
                if let Some(http) = route.as_http_provider() {
                    Some(http.model_mount())
                } else {
                    route
                        .as_ollama_provider()
                        .map(|ollama| ollama.model_mount())
                }
            });
            if let Some(mount) = mount {
                entry.mounted = mount.base_url.is_some();
                entry.set_mount(mount);
            } else {
                entry.mounted = false;
                entry.mount.identity = uuid::Uuid::new_v4().to_string();
            }
        }
        self
    }

    /// Bind pre-existing manual preferences once, before publishing a boot snapshot.
    pub async fn migrate_manual_grants(
        &mut self,
        config: &Config,
        live: &tokio::sync::RwLock<Config>,
        path: &std::path::Path,
    ) -> crate::error::Result<()> {
        use crate::config::types::ManualGrant;
        use crate::orchestrator::deps_builder::provider_chain::{
            fallback_preferences, FallbackScope,
        };

        if config
            .fallback_provider
            .as_ref()
            .is_some_and(|policy| policy.manual_grants.is_some())
        {
            return Ok(());
        }
        let grant = |name: &str, model: Option<&str>| {
            let entry = self.providers.get(name)?;
            if !entry.mounted || model.is_some_and(|id| !entry.models.contains_key(id)) {
                return None;
            }
            Some(ManualGrant {
                provider: name.to_owned(),
                model: model.map(str::to_owned),
                mount: self.mount(name)?.to_owned(),
            })
        };
        let grants: Vec<_> = match fallback_preferences(config) {
            FallbackScope::Ordered(targets) if !targets.is_empty() => targets
                .iter()
                .filter_map(|target| grant(&target.provider, Some(&target.model)))
                .collect(),
            FallbackScope::Legacy(names) => self
                .providers
                .keys()
                .filter(|name| names.iter().any(|n| n.eq_ignore_ascii_case(name)))
                .filter_map(|name| grant(name, None))
                .collect(),
            _ => return Ok(()),
        };
        config.save_initial_manual_grants(path, &grants)?;
        let mut live = live.write().await;
        if !config.same_manual_grant_inputs(&live) {
            return Err(crate::error::AlephError::invalid_config(
                "Fallback configuration changed during migration",
            ));
        }
        live.fallback_provider.get_or_insert_default().manual_grants = Some(grants.clone());
        self.policy.manual = grants;
        Ok(())
    }

    pub(crate) fn replay_policy(
        &self,
        provider: &str,
        model: Option<&str>,
    ) -> Option<ReasoningReplay> {
        let policy = self.providers.get(provider)?.replay;
        // The transport is fixed at publication. Anthropic's prior-turn
        // behavior depends on the per-call model, including failover.
        Some(match (policy, model) {
            (ReasoningReplay::AnthropicSigned { .. }, Some(model)) => {
                ReasoningReplay::for_target("anthropic", None, model)
            }
            _ => policy,
        })
    }

    /// Runtime readiness in this publication, used when another provider reloads.
    pub fn provider_is_available(&self, provider: &str) -> bool {
        self.providers
            .get(provider)
            .is_some_and(|entry| entry.available)
    }

    pub fn resolve(
        &self,
        provider: Option<&str>,
        model: &str,
    ) -> Result<SessionModelPref, ModelSelectionError> {
        // An explicit provider argument preserves slash-containing vendor IDs.
        // Otherwise a configured prefix is the qualified form; opaque vendor
        // ids (e.g. org/model) still resolve as a whole bare model id.
        let (provider, model) = if provider.is_none() {
            model
                .split_once('/')
                .filter(|(p, _)| self.providers.contains_key(*p))
                .map_or((None, model), |(p, m)| (Some(p), m))
        } else {
            (provider, model)
        };
        match provider {
            Some(name) => self.resolve_qualified(name, model),
            None => self.resolve_raw(model),
        }
    }

    /// Resolve the exact wire ID, without interpreting a slash as shorthand.
    pub fn resolve_raw(&self, model: &str) -> Result<SessionModelPref, ModelSelectionError> {
        let matches: Vec<_> = self
            .providers
            .iter()
            .filter(|(_, entry)| {
                entry.models.contains_key(model)
                    || (entry.available
                        && entry.authenticated
                        && entry.discovered.contains_key(model))
            })
            .map(|(name, _)| name.as_str())
            .collect();
        match matches.as_slice() {
            [] => Err(ModelSelectionError::Unknown {
                model: model.into(),
                provider: None,
            }),
            [name] => self.resolve_qualified(name, model),
            _ => Err(ModelSelectionError::Ambiguous {
                model: model.into(),
                providers: matches.into_iter().map(str::to_owned).collect(),
            }),
        }
    }

    fn resolve_qualified(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<SessionModelPref, ModelSelectionError> {
        let Some(entry) = self.providers.get(provider) else {
            return Err(ModelSelectionError::Unknown {
                model: model.into(),
                provider: Some(provider.into()),
            });
        };
        if !entry.authenticated {
            return Err(ModelSelectionError::Unauthenticated {
                provider: provider.into(),
            });
        }
        if !entry.available
            || !(entry.models.contains_key(model) || entry.discovered.contains_key(model))
        {
            return Err(ModelSelectionError::Unsupported {
                provider: provider.into(),
                model: model.into(),
            });
        }
        Ok(SessionModelPref {
            provider: Some(provider.into()),
            model: model.into(),
        })
    }
}
