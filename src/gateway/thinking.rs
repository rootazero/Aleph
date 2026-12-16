//! Authenticated projection of the actual chat transport and preference store.
use super::{
    agent_instance::AgentRegistry,
    caller_identity,
    protocol::{
        JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, PERMISSION_DENIED,
        SERVICE_UNAVAILABLE,
    },
    router::SessionKey,
    session_snapshot::custom_str,
    session_store::{
        error::SessionStoreError,
        thinking::{ThinkingAction, ThinkingChange, ThinkingSnapshot},
        types::SessionMetadata,
        SessionStore,
    },
    visibility,
};
use crate::{
    agents::thinking::{normalize_think_level, ThinkLevel},
    capability::{
        descriptor::CapabilityId,
        facade::Scope,
        owned_resource::{
            OwnedResource, ResourceAudience, ResourceContract, ResourceOrder, ResourceSource,
        },
        projection_host::ProjectionHost,
    },
    providers::{
        model_catalog::{Adjustment, ThinkingTarget, ThinkingWire},
        session_model_handle::{self as pins, SessionModelPref},
        DefaultProviderHandle,
    },
    sync_primitives::Arc,
};
use aleph_protocol::thinking::{ThinkingOperation, ThinkingRead, ThinkingView, ThinkingWrite};
use serde_json::{json, Value};
use std::sync::LazyLock;

use super::protocol::REVISION_CONFLICT;
use aleph_protocol::thinking::ThinkingModel;
fn capability_id() -> CapabilityId {
    CapabilityId {
        namespace: "aleph/chat".into(),
        name: "thinking".into(),
    }
}

pub(crate) fn registration() -> OwnedResource {
    static CONTRACT: LazyLock<ResourceContract> = LazyLock::new(|| {
        let mut contract = ResourceContract::operator(
            &json!({"contract_version":1,"read":"thinking.get","session_write":"sessions.patch","default_write":"thinking.set","action":aleph_protocol::commands::THINKING_SELECT}),
            ResourceOrder::Thinking,
        );
        contract.audience = ResourceAudience::MemberAndOperator;
        contract
    });
    OwnedResource::new(capability_id(), &CONTRACT, ResourceSource::Static)
}

pub struct ThinkingResource {
    host: Arc<ProjectionHost>,
    store: Arc<dyn SessionStore>,
    agents: Arc<AgentRegistry>,
    providers: Arc<dyn DefaultProviderHandle>,
}

struct Context {
    subject: String,
    key: Option<SessionKey>,
    target: ThinkingTarget,
    session_write: bool,
    default_write: bool,
}

impl Context {
    fn view(
        &self,
        session: Option<ThinkLevel>,
        default: Option<ThinkLevel>,
        revision: Option<String>,
    ) -> ThinkingView {
        let requested = session.or(default).unwrap_or(ThinkLevel::Medium);
        let profile = &self.target.profile;
        let limit = self.target.limit;
        let choices = profile.choices(limit);
        let budgets = choices
            .iter()
            .filter_map(|level| match profile.resolve(*level, limit).ok()?.wire {
                ThinkingWire::ClaudeBudget(n) | ThinkingWire::GeminiBudget(n) => {
                    Some((level.to_string(), n))
                }
                _ => None,
            })
            .collect();
        let (effective, reason) = match profile.resolve(requested, limit) {
            Ok(result) => (result.effective, result.reason),
            Err(_) => (None, Some(Adjustment::OutputLimit)),
        };
        ThinkingView {
            choices: choices.iter().map(ToString::to_string).collect(),
            legacy_choices: aleph_slot_api::ai::THINK_LEVEL_ALIASES
                .iter()
                .filter(|(level, _)| choices.contains(level))
                .flat_map(|(_, aliases)| aliases.iter().copied())
                .chain(["default"])
                .map(str::to_owned)
                .collect(),
            budgets,
            requested: requested.to_string(),
            effective: effective.map(|x| x.to_string()),
            source: if session.is_some() {
                "session"
            } else if default.is_some() {
                "default"
            } else {
                "builtin"
            }
            .into(),
            default_level: default.map(|x| x.to_string()),
            reason: reason.map(|value| {
                match value {
                    Adjustment::Unsupported => "unsupported",
                    Adjustment::LevelUnavailable => "level_unavailable",
                    Adjustment::OutputLimit => "output_limit",
                }
                .into()
            }),
            can_save: self.session_write && self.default_write,
            revision,
            model_key: self.target.key.clone(),
        }
    }
    fn snapshot(&self, snapshot: ThinkingSnapshot) -> ThinkingView {
        self.view(snapshot.session, snapshot.default, Some(snapshot.version))
    }
}

pub(crate) enum ThinkingRoute {
    Live {
        providers: Arc<dyn DefaultProviderHandle>,
        catalog: pins::ModelCatalog,
        selection: Option<Arc<ThinkingModel>>,
    },
    #[cfg(test)]
    Fixed(String),
}

#[cfg(test)]
impl From<&str> for ThinkingRoute {
    fn from(key: &str) -> Self {
        Self::Fixed(key.to_owned())
    }
}

pub(crate) struct LockedRoute<'a> {
    pub(crate) key: String,
    _registry: Option<Box<dyn crate::providers::default_handle::RouteGuard + 'a>>,
    _models: Option<pins::ModelRoutes<'a>>,
}

impl ThinkingRoute {
    /// Storage has locked the durable metadata. Serialize route changes until
    /// the same worker finishes the commit, with no await inside this scope.
    pub(crate) fn lock(
        &self,
        meta: &SessionMetadata,
    ) -> Result<LockedRoute<'_>, SessionStoreError> {
        let (providers, catalog, selection) = match self {
            Self::Live {
                providers,
                catalog,
                selection,
            } => (providers, catalog, selection),
            #[cfg(test)]
            Self::Fixed(key) => {
                return Ok(LockedRoute {
                    key: key.clone(),
                    _registry: None,
                    _models: None,
                })
            }
        };
        let registry = providers
            .lock_routes()
            .ok_or(SessionStoreError::ThinkingConflict)?;
        let models = catalog.lock();
        let target = ThinkingResource::target(
            providers.as_ref(),
            &models,
            Some(meta),
            selection.as_deref(),
        )
        .ok_or(SessionStoreError::ThinkingConflict)?;
        Ok(LockedRoute {
            key: target.key,
            _registry: Some(registry),
            _models: Some(models),
        })
    }
}

fn session_pin(
    meta: &SessionMetadata,
    live: pins::SessionModelSnapshot,
) -> Option<SessionModelPref> {
    let generation = meta
        .identity_meta
        .as_ref()
        .and_then(|m| m.custom.get(pins::MODEL_PIN_GENERATION_SESSION_KEY))
        .map(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .unwrap_or(Some(0));
    if live.pref.is_some() || (live.generation != 0 && live.generation >= generation?) {
        return live.pref;
    }
    generation?;
    Some(SessionModelPref {
        model: custom_str(meta, pins::MODEL_PIN_SESSION_KEY)?,
        provider: custom_str(meta, pins::MODEL_PIN_PROVIDER_SESSION_KEY),
    })
}

fn method_allowed(method: &str) -> bool {
    !caller_identity::caller_is_member() || !super::method_admin::method_requires_admin(method)
}

impl ThinkingResource {
    pub fn new(
        host: Arc<ProjectionHost>,
        store: Arc<dyn SessionStore>,
        agents: Arc<AgentRegistry>,
        providers: Arc<dyn DefaultProviderHandle>,
    ) -> Self {
        Self {
            host,
            store,
            agents,
            providers,
        }
    }

    fn target(
        providers: &dyn DefaultProviderHandle,
        routes: &pins::ModelRoutes<'_>,
        meta: Option<&SessionMetadata>,
        selection: Option<&ThinkingModel>,
    ) -> Option<ThinkingTarget> {
        // A draft picker is a per-turn selection. Its opaque key carries only
        // the public selection and digest. Revalidate both on every write.
        if let Some(ThinkingModel::Qualified { provider, model }) = selection {
            let binding = routes.catalog()?.resolve(Some(provider), model).ok()?;
            let transport = providers.provider_by_name(binding.provider.as_deref()?)?;
            let mut target = transport.thinking_target(Some(&binding.model))?;
            target.key = serde_json::to_string(&(selection, target.key)).ok()?;
            return Some(target);
        }
        // Match the bridge's ignored-pin fallback, including unavailable named transports.
        if let Some(SessionModelPref {
            provider: Some(name),
            model,
        }) = meta
            .and_then(|meta| session_pin(meta, routes.pin(&meta.key)))
            .and_then(|pin| {
                let catalog = routes.catalog()?;
                match pin.provider.as_deref() {
                    Some(provider) => catalog.resolve(Some(provider), &pin.model),
                    None => catalog.resolve_raw(&pin.model),
                }
                .ok()
            })
        {
            if let Some(provider) = providers.provider_by_name(&name) {
                return provider.thinking_target(Some(&model));
            }
        }
        providers.current().thinking_target(None)
    }

    async fn context(
        &self,
        id: &Option<Value>,
        raw: Option<&str>,
        selection: Option<&ThinkingModel>,
    ) -> Result<Context, JsonRpcResponse> {
        let denied =
            || JsonRpcResponse::error(id.clone(), PERMISSION_DENIED, "Thinking access denied");
        let subject = caller_identity::current_session_control_user()
            .filter(|user| !user.trim().is_empty())
            .ok_or_else(denied)?;
        let audience = if caller_identity::caller_is_member() {
            ResourceAudience::Member
        } else {
            ResourceAudience::Operator
        };
        let scope = Scope {
            namespace: Some(capability_id().namespace),
            ..Scope::default()
        };
        let resources = self.host.describe_owned_resources(&scope, audience).await;
        let resource = resources
            .iter()
            .find(|r| r.descriptor.id == capability_id())
            .ok_or_else(denied)?;
        let admits = |kind: &str, method: &str| {
            resource.contract.schema[kind] == method && method_allowed(method)
        };
        if !admits("read", "thinking.get") {
            return Err(denied());
        }
        let missing = || visibility::not_found_response(id.clone());
        let (key, meta) = if let Some(raw) = raw {
            let key = SessionKey::from_key_string(raw)
                .filter(|k| !k.is_tool_operation())
                .ok_or_else(missing)?;
            let meta = self
                .store
                .get_metadata(&key)
                .await
                .map_err(|_| missing())?
                .filter(|m| {
                    visibility::session_visible_to(m, &subject) && visibility::session_visible(m)
                })
                .ok_or_else(missing)?;
            (Some(key), Some(meta))
        } else {
            (None, None)
        };
        let agent = if let Some(key) = &key {
            self.agents.get(key.agent_id()).await
        } else {
            self.agents.get_default().await
        }
        .ok_or_else(denied)?;
        if !caller_identity::caller_may_act_as_agent(agent.config().allowed_users.as_deref()) {
            return Err(denied());
        }
        let target = Self::target(
            self.providers.as_ref(),
            &pins::ModelCatalog::current().lock(),
            meta.as_ref(),
            selection,
        )
        .ok_or_else(|| {
            JsonRpcResponse::error(
                id.clone(),
                SERVICE_UNAVAILABLE,
                "Model transport unavailable",
            )
        })?;
        Ok(Context {
            subject,
            key,
            target,
            session_write: admits("session_write", "sessions.patch")
                && (raw.is_some() || method_allowed("session.create")),
            default_write: admits("default_write", "thinking.set"),
        })
    }

    async fn read(&self, ctx: &Context) -> Result<ThinkingView, SessionStoreError> {
        match &ctx.key {
            None => Ok(ctx.view(None, self.store.thinking_default(&ctx.subject), None)),
            Some(key) => self
                .store
                .thinking_snapshot(&ctx.subject, key, &ctx.target.key)
                .await
                .map(|s| ctx.snapshot(s)),
        }
    }

    pub async fn handle(&self, request: JsonRpcRequest) -> JsonRpcResponse {
        let id = request.id;
        let invalid =
            || JsonRpcResponse::error(id.clone(), INVALID_PARAMS, "Invalid thinking parameters");
        let failure =
            || JsonRpcResponse::error(id.clone(), INTERNAL_ERROR, "Thinking store unavailable");
        let (raw, selection, write) = match request.method.as_str() {
            "thinking.get" => match serde_json::from_value::<ThinkingRead>(
                request.params.unwrap_or_else(|| json!({})),
            ) {
                Ok(params) => (params.session_key, params.model_override, None),
                Err(_) => return invalid(),
            },
            "sessions.patch" | "thinking.set" => {
                match serde_json::from_value::<ThinkingWrite>(request.params.unwrap_or(Value::Null))
                {
                    Ok(params) => {
                        let selection =
                            serde_json::from_str::<(ThinkingModel, String)>(&params.model_key)
                                .ok()
                                .map(|(selection, _)| selection);
                        (Some(params.session_key.clone()), selection, Some(params))
                    }
                    Err(_) => return invalid(),
                }
            }
            _ => return invalid(),
        };
        let selection = selection.map(Arc::new);
        let ctx = match self
            .context(&id, raw.as_deref(), selection.as_deref())
            .await
        {
            Ok(ctx) => ctx,
            Err(error) => return error,
        };
        let view = match self.read(&ctx).await {
            Ok(view) => view,
            Err(_) => return failure(),
        };
        let Some(write) = write else {
            return JsonRpcResponse::success(id, json!(view));
        };
        let save_default = matches!(write.operation, ThinkingOperation::SaveDefault(_));
        if !ctx.session_write
            || (save_default && (!ctx.default_write || request.method != "thinking.set"))
            || !method_allowed(&request.method)
        {
            return JsonRpcResponse::error(id, PERMISSION_DENIED, "Thinking write denied");
        }
        let conflict = |current: ThinkingView| {
            JsonRpcResponse::error_with_data(
                id.clone(),
                REVISION_CONFLICT,
                "Thinking context changed",
                json!({"current":current}),
            )
        };
        if write.model_key != view.model_key || Some(&write.revision) != view.revision.as_ref() {
            return conflict(view);
        }
        let legacy = matches!(write.operation, ThinkingOperation::LegacySession(_));
        let action = match write.operation {
            ThinkingOperation::ClearSession => ThinkingAction::SetSession(None),
            ThinkingOperation::LegacySession(raw) if raw.trim().eq_ignore_ascii_case("default") => {
                ThinkingAction::SetSession(None)
            }
            ThinkingOperation::SetSession(raw)
            | ThinkingOperation::SaveDefault(raw)
            | ThinkingOperation::LegacySession(raw) => {
                let Some(level) = normalize_think_level(&raw).filter(|level| {
                    (legacy || level.id().eq_ignore_ascii_case(raw.trim()))
                        && view.choices.iter().any(|choice| choice == level.id())
                }) else {
                    return JsonRpcResponse::error_with_data(
                        id,
                        INVALID_PARAMS,
                        format!("Available thinking levels: {}", view.choices.join(", ")),
                        json!({"choices":view.choices}),
                    );
                };
                if save_default {
                    ThinkingAction::SaveDefault(level)
                } else {
                    ThinkingAction::SetSession(Some(level))
                }
            }
        };
        let Some(session) = ctx.key.clone() else {
            return invalid();
        };
        let change = ThinkingChange {
            subject: ctx.subject.clone(),
            session,
            expected_version: write.revision,
            model: ThinkingRoute::Live {
                providers: self.providers.clone(),
                catalog: pins::ModelCatalog::current(),
                selection: selection.clone(),
            },
            action,
        };
        match self.store.save_thinking(change).await {
            Ok(saved) => JsonRpcResponse::success(id, json!(ctx.snapshot(saved))),
            Err(SessionStoreError::ThinkingConflict) => {
                let current = match self
                    .context(&id, raw.as_deref(), selection.as_deref())
                    .await
                {
                    Ok(context) => context,
                    Err(error) => return error,
                };
                match self.read(&current).await {
                    Ok(view) => conflict(view),
                    Err(_) => failure(),
                }
            }
            Err(_) => failure(),
        }
    }
}

#[cfg(test)]
mod tests;
