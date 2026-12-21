//! Boot-time first AI status, bounded discovery and verified provider installation.
use super::{json, Arc, JsonRpcRequest, JsonRpcResponse, Value, INVALID_PARAMS};
use crate::gateway::{
    caller_identity::current_caller_role,
    handlers::{
        providers::{
            handlers::refresh_selectable_publication,
            helpers::{build_provider_config_for_persistence, vault_key},
        },
        HandlerRegistry,
    },
    security::SharedTokenManager,
    server::connection::dispatch::{first_ai_can_commit, first_ai_is_local},
};
use crate::{
    providers::{self, model_catalog::discovery_authority, probe::verify_first_ai},
    Config, MultiProviderRegistry, ProviderConfig,
};
use serde::Deserialize;
use std::hash::{BuildHasher, RandomState};
use tokio::sync::RwLock;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Draft {
    service: String,
    model: String,
    auth: String,
    api_key: Option<String>,
    version: String,
    #[serde(default)]
    confirm_chat_only: bool,
}

struct FirstAi {
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
    registry: Option<Arc<MultiProviderRegistry>>,
    versions: RandomState,
}

fn admin() -> bool {
    current_caller_role().as_deref() == Some("operator")
}

fn failure(error: &str) -> Value {
    json!({"status":"RecoverableFailure","error":error})
}
fn conflict() -> Value {
    json!({"status":"Conflict"})
}

impl HandlerRegistry {
    pub fn install_first_ai_handlers(
        &mut self,
        config: Arc<RwLock<Config>>,
        vault: Arc<SharedTokenManager>,
        registry: Option<Arc<MultiProviderRegistry>>,
    ) {
        let state = Arc::new(FirstAi {
            config,
            vault,
            registry,
            versions: RandomState::new(),
        });
        for method in [
            "wizard.firstAIStatus",
            "wizard.discoverLocal",
            "wizard.connectFirstAI",
        ] {
            let state = state.clone();
            self.register(method, move |request| state.clone().handle(request));
        }
    }
}

impl FirstAi {
    fn version(&self, config: &Config) -> String {
        let default = self.registry.as_ref().and_then(|r| r.default_name());
        let binding = default
            .as_ref()
            .and_then(|name| self.registry.as_ref()?.provider_binding(name))
            .map(|b| b.revision);
        format!(
            "{:016x}",
            self.versions.hash_one((
                &config.general.default_provider,
                default,
                binding,
                serde_json::to_vec(&config.providers).ok()
            ))
        )
    }

    async fn handle(self: Arc<Self>, request: JsonRpcRequest) -> JsonRpcResponse {
        let local = first_ai_is_local();
        if !local || !admin() || !Config::first_ai_required() {
            return JsonRpcResponse::success(request.id, failure("restricted"));
        }
        let result = match request.method.as_str() {
            "wizard.firstAIStatus" => {
                let config = self.config.read().await;
                json!({"status":"Eligible","local":local,"version":self.version(&config)})
            }
            "wizard.discoverLocal" => {
                json!({"services":providers::local_discovery::discover_local().await})
            }
            "wizard.connectFirstAI" => {
                let Ok(draft) =
                    serde_json::from_value::<Draft>(request.params.unwrap_or(Value::Null))
                else {
                    return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Invalid AI draft");
                };
                self.connect(draft, local)
                    .await
                    .unwrap_or_else(|value| value)
            }
            _ => failure("restricted"),
        };
        JsonRpcResponse::success(request.id, result)
    }

    fn prepare(
        &self,
        config: &Config,
        draft: &Draft,
        local: bool,
    ) -> Result<ProviderConfig, Value> {
        let name = &draft.service;
        if !Config::first_ai_required() || self.version(config) != draft.version {
            return Err(conflict());
        }
        if draft.model.trim().is_empty()
            || draft.model.trim() != draft.model
            || draft.model.chars().any(char::is_control)
        {
            return Err(failure("model"));
        }
        let key = self
            .vault
            .get_secret(&vault_key(name))
            .map_err(|_| failure("credentials"))?;
        if draft.auth == "oauth" && name == "chatgpt" {
            let mut provider = config
                .providers
                .get(name)
                .cloned()
                .ok_or_else(|| failure("credentials"))?;
            let preset = providers::presets::get_preset(name).ok_or_else(|| failure("model"))?;
            if !provider.enabled
                || provider.base_url.as_deref() != Some(preset.base_url)
                || provider.protocol() != preset.protocol
            {
                return Err(conflict());
            }
            provider.models = vec![draft.model.clone()];
            provider.api_key = Some(
                key.ok_or_else(|| failure("credentials"))?
                    .expose()
                    .to_owned(),
            );
            return Ok(provider);
        }
        if config.providers.contains_key(name)
            || self
                .registry
                .as_ref()
                .is_some_and(|r| r.provider_binding(name).is_some())
        {
            return Err(conflict());
        }
        let (url, protocol, api_key) = match (draft.auth.as_str(), name.as_str()) {
            ("local", "ollama") if local => (Some("http://127.0.0.1:11434"), Some("ollama"), None),
            ("local", "lmstudio") if local => (
                Some("http://127.0.0.1:1234/v1"),
                Some("openai"),
                Some("lm-studio"),
            ),
            ("apiKey", _) => {
                let preset = providers::presets::get_merged_preset(name, &config.presets_override)
                    .ok_or_else(|| failure("model"))?;
                if !preset.base_url.starts_with("https://")
                    || super::super::oauth::is_supported_oauth_provider(name)
                {
                    return Err(failure("restricted"));
                }
                let api_key = draft
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| failure("credentials"))?;
                (None, None, Some(api_key))
            }
            _ => return Err(failure("restricted")),
        };
        let params=serde_json::from_value(json!({"enabled":true,"models":[draft.model],"base_url":url,"protocol":protocol,"api_key":api_key})).map_err(|_|failure("model"))?;
        build_provider_config_for_persistence(name, params, &config.presets_override, None)
            .map_err(|_| failure("model"))
    }

    async fn connect(self: Arc<Self>, draft: Draft, local: bool) -> Result<Value, Value> {
        let registry = self.registry.clone().ok_or_else(|| failure("save"))?;
        let tested = {
            let cfg = self.config.read().await;
            self.prepare(&cfg, &draft, local)?
        };
        let transport = providers::create_provider(&draft.service, tested.clone())
            .map_err(|_| failure("model"))?;
        let tools = verify_first_ai(transport.as_ref(), &draft.model)
            .await
            .map_err(failure)?;
        if !tools && !draft.confirm_chat_only {
            return Ok(json!({"status":"ChatOnlyConfirmation"}));
        }
        let mut cfg = self.config.clone().write_owned().await;
        if !admin() || !first_ai_can_commit().await {
            return Err(failure("restricted"));
        }
        let mut provider = self.prepare(&cfg, &draft, local)?;
        if provider.api_key != tested.api_key
            || provider.base_url != tested.base_url
            || provider.protocol() != tested.protocol()
            || provider.models != tested.models
        {
            return Err(conflict());
        }
        // Once the write starts, a cancelled RPC must not interrupt compensation.
        tokio::spawn(async move {
            let name = &draft.service;
            let oauth = draft.auth == "oauth";
            let key = provider.api_key.take();
            provider.verified = true;
            let mut candidate = cfg.clone();
            candidate.providers.insert(name.clone(), provider);
            candidate.general.default_provider = Some(name.clone());
            let writes = key
                .filter(|_| !oauth)
                .map(|key| (vault_key(name), key))
                .into_iter()
                .collect::<Vec<_>>();
            let receipt = self
                .vault
                .store_secret_batch_with_receipt(&writes)
                .map_err(|_| failure("save"))?;
            let previous_default = registry.default_name();
            let previous = registry.provider_binding(name);
            let installed = registry
                .install(name.clone(), transport, true, None)
                .is_ok();
            let saved = installed
                && registry.is_default(name)
                && tokio::task::spawn_blocking({
                    let candidate = candidate.clone();
                    move || candidate.save_first_ai(&Config::effective_path())
                })
                .await
                .is_ok_and(|result| result.is_ok());
            if !saved {
                let mut rolled_back = true;
                if installed {
                    if let Some(binding) = previous {
                        rolled_back &= registry
                            .install(name.clone(), binding.provider, false, None)
                            .is_ok();
                    } else {
                        registry.withdraw(name);
                    }
                    if let Some(default) = previous_default {
                        rolled_back &= registry.set_default(&default).is_ok();
                    }
                }
                rolled_back &= self.vault.rollback_secret_batch(receipt).is_ok();
                return Err(failure(if rolled_back { "save" } else { "rollback" }));
            }
            discovery_authority::replace_config(&mut cfg, candidate);
            Config::finish_first_ai();
            drop(cfg);
            refresh_selectable_publication(&self.config, Some(&registry), name, true).await;
            Ok(json!({"status":"Connected","model":draft.model,"chatOnly":!tools}))
        })
        .await
        .map_err(|_| failure("rollback"))?
    }
}
