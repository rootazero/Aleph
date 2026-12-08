//! LLM provider selection logic for harness bridge.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::orchestrator::dispatch::RunModelDirective;
use crate::orchestrator::errors::FlowError;
use crate::orchestrator::flow_spec::BrainRef;
use crate::providers::session_model_handle::{get_session_model, SessionModelPref};
use crate::providers::{AiProvider, DefaultProviderHandle, ModelOverrideProvider};
use crate::sync_primitives::Arc;

/// Pick the `AiProvider` for a given [`BrainRef`]. `Strict` returns
/// `ProviderUnavailable` when the named provider is not registered; when it
/// also carries a `model` (the "pin" form of an agent's configured model), the
/// picked provider is wrapped in [`ModelOverrideProvider`] so that model is
/// stamped onto every request — giving provider+model pinning real teeth.
///
/// `default_provider` is a live handle (see Step 5 hot-reload): every call to
/// `.current()` reads through the registry's `RwLock`, so UI-driven
/// `set_default` swaps take effect on the very next turn.
pub(super) fn pick_llm(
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
        BrainRef::Strict { provider, model } => {
            let llm = named
                .get(provider)
                .cloned()
                // rust-doctor-disable-next-line excessive-clone
                .ok_or_else(|| FlowError::ProviderUnavailable(provider.clone()))?;
            // Pin the model too when specified — stamp it onto every request.
            Ok(match model {
                // rust-doctor-disable-next-line excessive-clone
                Some(m) => Arc::new(crate::providers::ModelOverrideProvider::new(llm, m.clone())),
                None => llm,
            })
        }
    }
}

/// The transport and initial target selected for a flow. Failover can report a
/// different serving target after dispatch through the provider route witness.
pub(super) struct ModelBinding {
    pub(super) transport: Arc<dyn AiProvider>,
    pub(super) directive: Option<(Option<String>, String)>,
    pub(super) ignored_pin: Option<String>,
}

impl ModelBinding {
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
    ) -> Result<ModelBinding, FlowError> {
        let stored_pin = turn
            .is_none()
            .then(|| get_session_model(session_key))
            .flatten();
        let (explicit, ignored_pin) = bind_model_directive(
            &self.named_providers,
            self.default_provider.as_ref(),
            turn,
            stored_pin,
        )?;
        let (transport, directive) = match explicit {
            Some(binding) => (binding.transport, Some((binding.provider, binding.model))),
            None => (
                pick_llm(brain, &self.default_provider, &self.named_providers)?,
                None,
            ),
        };
        Ok(ModelBinding {
            transport,
            directive,
            ignored_pin,
        })
    }
}

struct BoundModel {
    provider: Option<String>,
    model: String,
    transport: Arc<dyn AiProvider>,
}

fn bind_model_directive(
    named: &HashMap<String, Arc<dyn AiProvider>>,
    default: &dyn DefaultProviderHandle,
    turn: Option<RunModelDirective>,
    stored_pin: Option<SessionModelPref>,
) -> Result<(Option<BoundModel>, Option<String>), FlowError> {
    use crate::providers::model_catalog::discovery_authority::mutation_fence;
    use crate::providers::session_model_handle::{selectable_models, validate_persisted_model};

    let exact = |provider: String, model: String| -> Result<BoundModel, FlowError> {
        let transport = qualified_model_provider(named, provider.clone(), model.clone())?;
        Ok(BoundModel {
            provider: Some(provider),
            model,
            transport,
        })
    };
    match turn {
        Some(RunModelDirective::Selected { provider, model }) => {
            let _fence = mutation_fence();
            if !selectable_models()
                .is_some_and(|snapshot| snapshot.resolve(Some(&provider), &model).is_ok())
            {
                return Err(FlowError::ProviderUnavailable(provider));
            }
            Ok((Some(exact(provider, model)?), None))
        }
        Some(RunModelDirective::Internal(pref)) => {
            let binding = match pref.provider {
                Some(provider) => exact(provider, pref.model)?,
                None => BoundModel {
                    provider: None,
                    transport: Arc::new(ModelOverrideProvider::new(
                        default.current(),
                        pref.model.clone(),
                    )),
                    model: pref.model,
                },
            };
            Ok((Some(binding), None))
        }
        None => {
            let Some(pin) = stored_pin else {
                return Ok((None, None));
            };
            let _fence = mutation_fence();
            if let Ok(pref) = validate_persisted_model(&pin) {
                if let Some(provider) = pref.provider {
                    if let Ok(binding) = exact(provider, pref.model) {
                        return Ok((Some(binding), None));
                    }
                }
            }
            Ok((None, Some(pin.model)))
        }
    }
}

pub(crate) fn qualified_model_provider(
    named: &HashMap<String, Arc<dyn AiProvider>>,
    provider: String,
    model: String,
) -> Result<Arc<dyn AiProvider>, FlowError> {
    let transport =
        exact_named_transport(named, &provider).ok_or(FlowError::ProviderUnavailable(provider))?;
    Ok(Arc::new(ModelOverrideProvider::new(transport, model)))
}

fn exact_named_transport(
    named: &HashMap<String, Arc<dyn AiProvider>>,
    name: &str,
) -> Option<Arc<dyn AiProvider>> {
    let route = named.get(name)?;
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
