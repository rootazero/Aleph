//! Provider wrapper that stamps `RequestPayload.model` before delegating.
//!
//! Model binding in Aleph is done by *wrapping* the chosen base provider so it
//! forces a specific model onto every request, rather than threading the model
//! through every call site. Two consumers share this wrapper:
//!
//! * child execution — an explicit child model/request override pins the child's model;
//! * `pick_llm` — a `BrainRef::Strict { provider, model: Some(..) }` (an explicit
//!   model binding) stamps that model onto the picked provider, closing the model
//!   half of provider/model pinning.
//!
//! All trait methods except `process` delegate verbatim to the inner provider,
//! so wrapping is transparent to name/color/protocol/tool-support.

use crate::sync_primitives::Arc;
use std::borrow::Cow;
use std::future::Future;
use std::pin::Pin;

use crate::error::Result;
use crate::providers::adapter::{ProviderResponse, RequestPayload};
use crate::providers::AiProvider;

struct BoundProvider {
    name: String,
    mount: Option<String>,
    listed: bool,
}

/// Stamps an explicit model on every request. A provider-only Strict binding
/// leaves the request model alone but has the same revocation boundary.
pub struct ModelOverrideProvider {
    inner: Arc<dyn AiProvider>,
    model: Option<String>,
    binding: Option<BoundProvider>,
}

impl ModelOverrideProvider {
    /// Wrap `inner`, forcing `model` onto every request.
    pub fn new(inner: Arc<dyn AiProvider>, model: impl Into<String>) -> Self {
        Self {
            inner,
            model: Some(model.into()),
            binding: None,
        }
    }

    pub(crate) fn bound(inner: Arc<dyn AiProvider>, name: String, model: Option<String>) -> Self {
        let binding =
            super::session_model_handle::selectable_models().map(|snapshot| BoundProvider {
                mount: snapshot.mount(&name).map(str::to_owned),
                // Strict custom IDs need not be in the selectable catalog.
                listed: model
                    .as_deref()
                    .is_some_and(|id| snapshot.resolve(Some(&name), id).is_ok()),
                name,
            });
        Self {
            inner,
            model,
            binding,
        }
    }

    fn prepare(&self, payload: &mut RequestPayload<'_>) -> Result<()> {
        if let Some(model) = &self.model {
            payload.model = Some(model.clone());
        }
        if let Some(binding) = &self.binding {
            let name = &binding.name;
            let transport = match self.inner.as_failover_provider() {
                Some(chain) => chain.exact_transport(name),
                None => Some(self.inner.clone()),
            };
            if !super::session_model_handle::selectable_models().is_some_and(|snapshot| {
                snapshot.mount(name) == binding.mount.as_deref()
                    && transport
                        .as_deref()
                        .is_some_and(|provider| snapshot.matches_transport(name, provider))
                    && (!super::model_policy::local_only(payload.metadata.as_ref())
                        || snapshot.is_local_mount(name))
                    && (!binding.listed
                        || self
                            .model
                            .as_deref()
                            .is_some_and(|id| snapshot.resolve(Some(name), id).is_ok()))
            }) {
                return Err(crate::error::AlephError::provider(
                    "model authorization withdrawn",
                ));
            }
        }
        Ok(())
    }

    async fn execute_request<'a>(
        &'a self,
        mut payload: RequestPayload<'a>,
        sink: Option<&'a dyn crate::providers::DeltaSink>,
    ) -> Result<ProviderResponse> {
        self.prepare(&mut payload)?;
        let chained = self.inner.as_failover_provider().is_some();
        // A chain writes its own witness. Only a bound direct transport can
        // attest to the parent's exact target, never a child model stamp.
        let witness = self
            .binding
            .as_ref()
            .filter(|_| !chained)
            .and_then(|binding| {
                let session = payload.metadata.as_ref()?.get("session_id")?.clone();
                let model = payload
                    .model
                    .clone()
                    .or_else(|| self.inner.serving_model_hint().map(Cow::into_owned));
                Some((
                    session,
                    super::route_witness::Dialed::new(&binding.name, model),
                ))
            });
        let response = match sink {
            None => self.inner.process(payload).await,
            Some(sink) if chained => self.inner.execute_streaming_dyn(payload, sink).await,
            Some(sink) => {
                super::failover::execute_exact_stream(self.inner.as_ref(), payload, sink).await
            }
        }?;
        if let Some((session, served)) = witness {
            super::route_witness::record_success(&session, served.clone(), served);
        }
        Ok(response)
    }
}

impl AiProvider for ModelOverrideProvider {
    fn process<'a>(
        &'a self,
        payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(self.execute_request(payload, None))
    }

    /// Same stamp as `process`, then delegate — without this override the trait
    /// default collapses to `process` and replays the response in one batch, so
    /// live streaming would silently switch off for exactly the sessions that
    /// have a `select_model` pick or an explicit child model/request override.
    fn execute_streaming_dyn<'a>(
        &'a self,
        payload: RequestPayload<'a>,
        sink: &'a dyn crate::providers::DeltaSink,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(self.execute_request(payload, Some(sink)))
    }

    fn supports_streaming(&self) -> bool {
        self.inner.supports_streaming()
    }

    fn as_http_provider(&self) -> Option<&crate::providers::http_provider::HttpProvider> {
        self.inner.as_http_provider()
    }

    fn name(&self) -> &str {
        self.inner.name()
    }

    fn color(&self) -> &str {
        self.inner.color()
    }

    fn supports_native_tools(&self) -> bool {
        self.inner.supports_native_tools()
    }

    fn protocol(&self) -> Cow<'_, str> {
        self.inner.protocol()
    }

    fn model_behavior_override(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.inner.model_behavior_override()
    }

    fn behavior_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.inner.behavior_hint()
    }

    /// The stamped model IS the serving model — this wrapper exists to pin it.
    fn thinking_target(
        &self,
        model: Option<&str>,
    ) -> Option<crate::providers::model_catalog::ThinkingTarget> {
        self.inner.thinking_target(self.model.as_deref().or(model))
    }

    fn serving_model_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.model
            .as_deref()
            .map(Cow::Borrowed)
            .or_else(|| self.inner.serving_model_hint())
    }

    /// This wrapper pins the MODEL, not the provider — the provider is still
    /// whoever the inner chain resolves to.
    fn serving_provider_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.inner.serving_provider_hint()
    }

    /// This wrapper cannot prove a session target (it knows no generation);
    /// forward to the inner chain, which may.
    fn last_request_target(&self) -> Option<crate::providers::ResolvedModelTarget> {
        self.inner.last_request_target()
    }

    /// The pinned model reaches the wire on every call, so it is the model the
    /// policy resolves for — the caller's `model` is overridden just as the
    /// request's is.
    fn reasoning_replay(
        &self,
        model: Option<&str>,
    ) -> crate::providers::reasoning_replay::ReasoningReplay {
        self.inner.reasoning_replay(self.model.as_deref().or(model))
    }

    fn clears_tool_results_server_side(&self) -> bool {
        self.inner.clears_tool_results_server_side()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::message::UnifiedMessage;
    use crate::sync_primitives::Mutex;

    /// Inner provider that records the `model` it was handed.
    struct Recorder {
        seen: Mutex<Option<String>>,
    }

    impl AiProvider for Recorder {
        fn process<'a>(
            &'a self,
            payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
            *self.seen.lock().unwrap() = payload.model.clone();
            Box::pin(async move { Ok(ProviderResponse::text_only("inner".to_string())) })
        }
        fn name(&self) -> &str {
            "recorder"
        }
        fn color(&self) -> &str {
            "#000"
        }
    }

    #[tokio::test]
    async fn stamps_model_onto_payload() {
        let inner = Arc::new(Recorder {
            seen: Mutex::new(None),
        });
        let wrapped = ModelOverrideProvider::new(inner.clone(), "claude-opus-4");
        let msgs = [UnifiedMessage::user("hi")];
        // Caller leaves model unset — the wrapper must fill it.
        let _ = wrapped.process(RequestPayload::new(&msgs)).await.unwrap();
        assert_eq!(inner.seen.lock().unwrap().as_deref(), Some("claude-opus-4"));
    }

    #[tokio::test]
    async fn stamp_overrides_caller_model() {
        let inner = Arc::new(Recorder {
            seen: Mutex::new(None),
        });
        let wrapped = ModelOverrideProvider::new(inner.clone(), "pinned-model");
        let msgs = [UnifiedMessage::user("hi")];
        let payload = RequestPayload::new(&msgs).with_model(Some("caller-model".to_string()));
        let _ = wrapped.process(payload).await.unwrap();
        assert_eq!(inner.seen.lock().unwrap().as_deref(), Some("pinned-model"));
    }

    #[test]
    fn delegates_metadata_to_inner() {
        let inner = Arc::new(Recorder {
            seen: Mutex::new(None),
        });
        let wrapped = ModelOverrideProvider::new(inner, "m");
        assert_eq!(wrapped.name(), "recorder");
        assert_eq!(wrapped.color(), "#000");
    }

    #[test]
    fn delegates_behavior_override_to_inner() {
        struct OverrideInner;
        impl AiProvider for OverrideInner {
            fn process<'a>(
                &'a self,
                _payload: RequestPayload<'a>,
            ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
                Box::pin(async { Ok(ProviderResponse::text_only("inner".to_string())) })
            }
            fn name(&self) -> &str {
                "inner"
            }
            fn color(&self) -> &str {
                "#000"
            }
            fn model_behavior_override(&self) -> Option<std::borrow::Cow<'_, str>> {
                Some(std::borrow::Cow::Borrowed("openrouter-anthropic"))
            }
        }
        let wrapped = ModelOverrideProvider::new(Arc::new(OverrideInner), "m");
        assert_eq!(
            wrapped.model_behavior_override().as_deref(),
            Some("openrouter-anthropic")
        );
    }

    #[test]
    fn delegates_behavior_hint_to_inner() {
        struct HintInner;
        impl AiProvider for HintInner {
            fn process<'a>(
                &'a self,
                _payload: RequestPayload<'a>,
            ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
                Box::pin(async { Ok(ProviderResponse::text_only("inner".to_string())) })
            }
            fn name(&self) -> &str {
                "inner"
            }
            fn color(&self) -> &str {
                "#000"
            }
            fn behavior_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
                Some(std::borrow::Cow::Borrowed("strict"))
            }
        }
        let wrapped = ModelOverrideProvider::new(Arc::new(HintInner), "m");
        assert_eq!(wrapped.behavior_hint().as_deref(), Some("strict"));
    }

    /// The stamped model is the serving model — the wrapper reports it even
    /// when the inner provider has no opinion (default `None`), so the
    /// context-gauge window resolves from the actually-pinned model.
    #[test]
    fn serving_model_hint_reports_stamped_model() {
        let inner = Arc::new(Recorder {
            seen: Mutex::new(None),
        });
        let wrapped = ModelOverrideProvider::new(inner, "kimi-k2.7");
        assert_eq!(wrapped.serving_model_hint().as_deref(), Some("kimi-k2.7"));
    }

    /// `last_request_target` forwards to the inner chain — the wrapper knows no
    /// generation, so it must not invent one (and must not report its own
    /// stamped model as the serving target).
    #[test]
    fn forwards_last_request_target_to_inner() {
        struct TargetInner;
        impl AiProvider for TargetInner {
            fn process<'a>(
                &'a self,
                _payload: RequestPayload<'a>,
            ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
                Box::pin(async { Ok(ProviderResponse::text_only("inner".to_string())) })
            }
            fn name(&self) -> &str {
                "inner"
            }
            fn color(&self) -> &str {
                "#000"
            }
            fn last_request_target(&self) -> Option<crate::providers::ResolvedModelTarget> {
                Some(crate::providers::ResolvedModelTarget {
                    provider: "openai".to_string(),
                    model: "gpt-5".to_string(),
                    generation: 7,
                })
            }
        }
        let wrapped = ModelOverrideProvider::new(Arc::new(TargetInner), "gpt-5");
        assert_eq!(
            wrapped.last_request_target(),
            Some(crate::providers::ResolvedModelTarget {
                provider: "openai".to_string(),
                model: "gpt-5".to_string(),
                generation: 7,
            })
        );
    }
}
