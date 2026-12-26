//! LLM provider selection logic for harness bridge.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::orchestrator::dispatch::RunModelDirective;
use crate::orchestrator::errors::FlowError;
use crate::orchestrator::flow_spec::BrainRef;
use crate::providers::model_catalog::discovery_authority::mutation_fence;
use crate::providers::session_model_handle::{
    get_session_model, selectable_models, validate_persisted_model, ModelSelectionError,
    SessionModelPref,
};
use crate::providers::{AiProvider, DefaultProviderHandle, ModelOverrideProvider};
use crate::sync_primitives::Arc;

fn pick_transport(
    brain: &BrainRef,
    default_provider: &Arc<dyn DefaultProviderHandle>,
    named: &HashMap<String, Arc<dyn AiProvider>>,
) -> Result<Arc<dyn AiProvider>, FlowError> {
    match brain {
        BrainRef::Default => Ok(default_provider.current()),
        BrainRef::Preferred { provider } => {
            if let Some(llm) = named.get(provider) {
                // rust-doctor-disable-next-line excessive-clone
                Ok(llm.clone())
            } else {
                // Silent fallback is intentional — Preferred means "use this if
                // available, otherwise default." A debug log signals the mismatch
                // so operators can spot misconfigured preferred providers.
                tracing::debug!(
                    provider = %provider,
                    "preferred provider not registered, falling back to default"
                );
                Ok(default_provider.current())
            }
        }
        BrainRef::Strict { provider, .. } => named
            .get(provider)
            .and_then(|route| match route.as_failover_provider() {
                Some(chain) => chain.strict_route(provider),
                None => Some(Arc::clone(route)),
            })
            .ok_or_else(|| FlowError::ProviderUnavailable(provider.clone())),
    }
}

/// The transport and initial target selected for a flow. Failover can report a
/// different serving target after dispatch through the provider route witness.
/// Only valid for the live turn. A hot reload must not silently change the
/// recipient of execution after a different provider has classified the turn.
#[derive(Debug, Clone)]
pub struct ModeBindingGuard {
    catalog: std::sync::Weak<crate::providers::session_model_handle::SelectableModelsSnapshot>,
    transport: std::sync::Weak<dyn AiProvider>,
    provider: String,
    model: String,
}

impl PartialEq for ModeBindingGuard {
    fn eq(&self, other: &Self) -> bool {
        self.catalog.ptr_eq(&other.catalog)
            && self.transport.ptr_eq(&other.transport)
            && self.provider == other.provider
            && self.model == other.model
    }
}
impl Eq for ModeBindingGuard {}

pub(super) struct ModelBinding {
    pub(super) transport: Arc<dyn AiProvider>,
    pub(super) directive: Option<(Option<String>, String)>,
    pub(super) ignored_pin: Option<String>,
}

impl ModelBinding {
    fn qualified(
        named: &HashMap<String, Arc<dyn AiProvider>>,
        provider: String,
        model: String,
    ) -> Result<Self, FlowError> {
        let transport = named
            .get(&provider)
            .and_then(|route| exact_transport(route, &provider))
            .ok_or_else(|| FlowError::ProviderUnavailable(provider.clone()))?;
        Ok(Self {
            transport,
            directive: Some((Some(provider), model)),
            ignored_pin: None,
        })
    }

    fn fixed_model<'a>(&'a self, brain: &'a BrainRef) -> Option<&'a str> {
        match (&self.directive, brain) {
            (Some((_, model)), _) => Some(model),
            (None, BrainRef::Strict { model, .. }) => model.as_deref(),
            _ => None,
        }
    }

    fn into_execution(mut self, brain: &BrainRef) -> Self {
        let exact = match (&self.directive, brain) {
            (Some((provider, _)), _) => {
                Some(provider.clone().unwrap_or_else(|| self.initial_route().0))
            }
            (None, BrainRef::Strict { provider, .. }) => Some(provider.clone()),
            _ => None,
        };
        if let Some(provider) = exact {
            let model = self.fixed_model(brain).map(str::to_owned);
            self.transport = Arc::new(ModelOverrideProvider::bound(
                self.transport,
                provider,
                model,
            ));
        }
        self
    }

    pub(super) fn initial_route(&self) -> (String, Option<String>) {
        if let Some((Some(provider), model)) = &self.directive {
            return (provider.clone(), Some(model.clone()));
        }
        let (provider, hint) = self.transport.as_failover_provider().map_or_else(
            || {
                (
                    self.transport
                        .serving_provider_hint()
                        .map_or_else(|| self.transport.name().to_owned(), Cow::into_owned),
                    self.transport.serving_model_hint().map(Cow::into_owned),
                )
            },
            crate::providers::failover::FailoverProvider::initial_route,
        );
        let model = self
            .directive
            .as_ref()
            .map(|(_, model)| model.clone())
            .or(hint);
        (provider, model)
    }

    pub(super) fn context_route(&self, brain: &BrainRef) -> (String, Option<String>) {
        match (&self.directive, brain) {
            (
                None,
                BrainRef::Strict {
                    provider,
                    model: Some(model),
                },
            ) => (provider.clone(), Some(model.clone())),
            _ => self.initial_route(),
        }
    }
}

impl super::AgentHarnessRunner {
    pub(super) fn bind_flow_model(
        &self,
        brain: &BrainRef,
        session_key: &str,
        turn: Option<RunModelDirective>,
        routed: Option<&ModeBindingGuard>,
    ) -> Result<ModelBinding, FlowError> {
        let pin = stored_pin(session_key, turn.as_ref());
        let _fence = (routed.is_some()
            || pin.is_some()
            || matches!(turn, Some(RunModelDirective::Selected { .. })))
        .then(mutation_fence);
        let mut binding = self.bind_transport(brain, turn, pin)?;
        if let Some(guard) = routed {
            let (provider, hint) = binding.initial_route();
            if provider != guard.provider
                || binding.fixed_model(brain).or(hint.as_deref()) != Some(guard.model.as_str())
                || !selectable_models().is_some_and(|s| guard.catalog.ptr_eq(&Arc::downgrade(&s)))
            {
                return Err(FlowError::ProviderUnavailable(guard.provider.clone()));
            }
            let primary = exact_transport(&binding.transport, &provider)
                .filter(|t| guard.transport.ptr_eq(&Arc::downgrade(t)))
                .ok_or_else(|| FlowError::ProviderUnavailable(guard.provider.clone()))?;
            if let Some(chain) = binding.transport.as_failover_provider() {
                binding.transport = Arc::new(chain.with_frozen_primary(primary));
            }
        }
        Ok(binding.into_execution(brain))
    }

    pub(super) fn bind_mode_model(
        &self,
        brain: &BrainRef,
        session_key: &str,
        turn: Option<RunModelDirective>,
    ) -> Result<(Arc<dyn AiProvider>, String, ModeBindingGuard), String> {
        // Resolve the override and auxiliary against one publication. Release the fence before I/O.
        let pin = stored_pin(session_key, turn.as_ref());
        let _fence = mutation_fence();
        let snapshot = selectable_models().ok_or("mode catalog unavailable")?;
        let binding = self
            .bind_transport(brain, turn, pin)
            .map_err(|_| "mode binding unavailable")?;
        let (provider, hint) = binding.initial_route();
        if let (
            None,
            BrainRef::Strict { provider: name, .. } | BrainRef::Preferred { provider: name },
        ) = (&binding.directive, brain)
        {
            if self.named_providers.contains_key(name) && name != &provider {
                return Err("mode provider changed".into());
            }
        }
        if !snapshot.provider_is_available(&provider) {
            return Err("mode provider unavailable".into());
        }
        let transport = exact_transport(&binding.transport, &provider)
            .filter(|transport| transport.as_failover_provider().is_none())
            .ok_or("mode transport unavailable")?;
        let model = binding
            .fixed_model(brain)
            .or(hint.as_deref())
            .filter(|id| !id.trim().is_empty())
            .ok_or("mode model unavailable")?;
        if matches!(
            snapshot.resolve(Some(&provider), model),
            Err(ModelSelectionError::Unauthenticated { .. })
        ) {
            return Err("mode provider unauthenticated".into());
        }
        let auxiliary = crate::providers::presets::get_preset(&provider)
            .and_then(|preset| preset.default_aux_model)
            .filter(|id| snapshot.resolve(Some(&provider), id).is_ok());
        if !selectable_models().is_some_and(|current| Arc::ptr_eq(&current, &snapshot)) {
            return Err("mode catalog changed".into());
        }
        let guard = ModeBindingGuard {
            catalog: Arc::downgrade(&snapshot),
            transport: Arc::downgrade(&transport),
            provider,
            model: model.to_owned(),
        };
        Ok((transport, auxiliary.unwrap_or(model).to_owned(), guard))
    }

    fn bind_transport(
        &self,
        brain: &BrainRef,
        turn: Option<RunModelDirective>,
        stored_pin: Option<SessionModelPref>,
    ) -> Result<ModelBinding, FlowError> {
        let exact =
            |provider, model| ModelBinding::qualified(&self.named_providers, provider, model);
        let mut ignored_pin = None;
        match turn {
            Some(RunModelDirective::Selected { provider, model }) => {
                if !selectable_models()
                    .is_some_and(|snapshot| snapshot.resolve(Some(&provider), &model).is_ok())
                {
                    return Err(FlowError::ProviderUnavailable(provider));
                }
                return exact(provider, model);
            }
            Some(RunModelDirective::Internal(pref)) => {
                if let Some(provider) = pref.provider {
                    return exact(provider, pref.model);
                }
                let route = self.default_provider.current();
                let transport = if let Some(chain) = route.as_failover_provider() {
                    let (name, _) = chain.initial_route();
                    chain
                        .exact_transport(&name)
                        .ok_or(FlowError::ProviderUnavailable(name))?
                } else {
                    route
                };
                return Ok(ModelBinding {
                    transport,
                    directive: Some((None, pref.model)),
                    ignored_pin: None,
                });
            }
            None => {
                if let Some(pin) = stored_pin {
                    if let Ok(SessionModelPref {
                        provider: Some(provider),
                        model,
                    }) = validate_persisted_model(&pin)
                    {
                        if let Ok(binding) = exact(provider, model) {
                            return Ok(binding);
                        }
                    }
                    ignored_pin = Some(pin.model);
                }
            }
        }
        Ok(ModelBinding {
            transport: pick_transport(brain, &self.default_provider, &self.named_providers)?,
            directive: None,
            ignored_pin,
        })
    }
}

fn stored_pin(session_key: &str, turn: Option<&RunModelDirective>) -> Option<SessionModelPref> {
    turn.is_none()
        .then(|| get_session_model(session_key))
        .flatten()
}

#[cfg(test)]
pub(crate) fn qualified_model_provider(
    named: &HashMap<String, Arc<dyn AiProvider>>,
    provider: String,
    model: String,
) -> Result<Arc<dyn AiProvider>, FlowError> {
    Ok(ModelBinding::qualified(named, provider, model)?
        .into_execution(&BrainRef::Default)
        .transport)
}

fn exact_transport(route: &Arc<dyn AiProvider>, name: &str) -> Option<Arc<dyn AiProvider>> {
    if let Some(chain) = route.as_failover_provider() {
        return chain.exact_transport(name);
    }
    (route.serving_provider_hint().as_deref() == Some(name)).then(|| Arc::clone(route))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::adapter::{ProviderResponse, RequestPayload};
    use crate::providers::message::UnifiedMessage;
    use crate::providers::StaticDefault;
    use crate::sync_primitives::Mutex;
    use std::future::Future;
    use std::pin::Pin;

    /// Provider that records the model it was handed and reports its name.
    struct Recorder {
        name: String,
        seen: Mutex<Option<String>>,
    }

    impl Recorder {
        fn arc(name: &str) -> Arc<Self> {
            Arc::new(Self {
                name: name.to_string(),
                seen: Mutex::new(None),
            })
        }
    }

    impl AiProvider for Recorder {
        fn process<'a>(
            &'a self,
            payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = payload.model.clone();
            Box::pin(async move { Ok(ProviderResponse::text_only("ok".to_string())) })
        }
        fn name(&self) -> &str {
            &self.name
        }
        fn color(&self) -> &str {
            "#000"
        }
    }

    fn named(rec: Arc<Recorder>) -> HashMap<String, Arc<dyn AiProvider>> {
        let mut m: HashMap<String, Arc<dyn AiProvider>> = HashMap::new();
        m.insert("openai".to_string(), rec);
        m
    }

    fn default_handle() -> Arc<dyn DefaultProviderHandle> {
        Arc::new(StaticDefault::new(Recorder::arc("default")))
    }

    fn pick_llm(
        brain: &BrainRef,
        default_provider: &Arc<dyn DefaultProviderHandle>,
        named: &HashMap<String, Arc<dyn AiProvider>>,
    ) -> Result<Arc<dyn AiProvider>, FlowError> {
        Ok(ModelBinding {
            transport: pick_transport(brain, default_provider, named)?,
            directive: None,
            ignored_pin: None,
        }
        .into_execution(brain)
        .transport)
    }

    #[tokio::test]
    async fn strict_with_model_stamps_it() {
        let rec = Recorder::arc("openai");
        let brain = BrainRef::Strict {
            provider: "openai".to_string(),
            model: Some("gpt-5".to_string()),
        };
        let llm = pick_llm(&brain, &default_handle(), &named(rec.clone())).unwrap();
        let msgs = [UnifiedMessage::user("hi")];
        let _ = llm.process(RequestPayload::new(&msgs)).await.unwrap();
        assert_eq!(
            rec.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_deref(),
            Some("gpt-5")
        );
    }

    #[tokio::test]
    async fn strict_without_model_does_not_stamp() {
        let rec = Recorder::arc("openai");
        let brain = BrainRef::Strict {
            provider: "openai".to_string(),
            model: None,
        };
        let llm = pick_llm(&brain, &default_handle(), &named(rec.clone())).unwrap();
        let msgs = [UnifiedMessage::user("hi")];
        let _ = llm.process(RequestPayload::new(&msgs)).await.unwrap();
        assert_eq!(
            rec.seen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_deref(),
            None
        );
    }

    #[test]
    fn strict_unknown_provider_errors() {
        let brain = BrainRef::Strict {
            provider: "ghost".to_string(),
            model: Some("x".to_string()),
        };
        let empty: HashMap<String, Arc<dyn AiProvider>> = HashMap::new();
        assert!(pick_llm(&brain, &default_handle(), &empty).is_err());
    }
}
