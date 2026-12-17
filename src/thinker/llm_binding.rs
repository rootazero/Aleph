//! A transport and all its purpose-specific peers share one registration.
//! Admission is deliberately inside each future, including the streaming path.

use crate::capability::resource_set::ResourceLease;
use crate::error::{AlephError, Result};
use crate::providers::adapter::{ProviderResponse, RequestPayload};
use crate::providers::failover::FailoverProvider;
use crate::providers::reasoning_replay::ReasoningReplay;
use crate::providers::{AiProvider, DeltaSink, HttpProvider, ResolvedModelTarget};
use std::borrow::Cow;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub(crate) struct ProviderAdmission(OnceLock<ResourceLease>);

impl ProviderAdmission {
    pub(super) fn install(&self, lease: &ResourceLease) {
        self.0.get_or_init(|| lease.clone());
    }

    pub(crate) fn admit(&self) -> Result<crate::capability::policy_runtime::RunningCapabilityCall> {
        self.0
            .get()
            .ok_or_else(|| AlephError::provider("Provider is not mounted"))?
            .begin()
    }

    pub(super) fn bind(
        self: &Arc<Self>,
        provider: Arc<dyn AiProvider>,
    ) -> Result<Arc<dyn AiProvider>> {
        if let Some(http) = provider.as_http_provider() {
            // A downcast must not bypass admission, including on an internal retry.
            http.bind_admission(self.clone())?;
            return Ok(provider);
        }
        if let Some(ollama) = provider.as_ollama_provider() {
            ollama
                .admission
                .set(self.clone())
                .map_err(|_| AlephError::provider("Transport already bound"))?;
            return Ok(provider);
        }
        Ok(Arc::new(BoundProvider {
            provider,
            admission: self.clone(),
        }))
    }
}

struct BoundProvider {
    provider: Arc<dyn AiProvider>,
    admission: Arc<ProviderAdmission>,
}

impl AiProvider for BoundProvider {
    fn process<'a>(
        &'a self,
        payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            let _admission = self.admission.admit()?;
            self.provider.process(payload).await
        })
    }

    fn execute_streaming_dyn<'a>(
        &'a self,
        payload: RequestPayload<'a>,
        sink: &'a dyn DeltaSink,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            let _admission = self.admission.admit()?;
            self.provider.execute_streaming_dyn(payload, sink).await
        })
    }

    fn name(&self) -> &str {
        self.provider.name()
    }
    fn color(&self) -> &str {
        self.provider.color()
    }
    fn supports_native_tools(&self) -> bool {
        self.provider.supports_native_tools()
    }
    fn protocol(&self) -> Cow<'_, str> {
        self.provider.protocol()
    }
    fn model_behavior_override(&self) -> Option<Cow<'_, str>> {
        self.provider.model_behavior_override()
    }
    fn behavior_hint(&self) -> Option<Cow<'_, str>> {
        self.provider.behavior_hint()
    }
    fn thinking_target(
        &self,
        model: Option<&str>,
    ) -> Option<crate::providers::model_catalog::ThinkingTarget> {
        self.provider.thinking_target(model)
    }

    fn serving_model_hint(&self) -> Option<Cow<'_, str>> {
        self.provider.serving_model_hint()
    }
    fn serving_provider_hint(&self) -> Option<Cow<'_, str>> {
        self.provider.serving_provider_hint()
    }
    fn last_request_target(&self) -> Option<ResolvedModelTarget> {
        self.provider.last_request_target()
    }
    fn reasoning_replay(&self, model: Option<&str>) -> ReasoningReplay {
        self.provider.reasoning_replay(model)
    }
    fn clears_tool_results_server_side(&self) -> bool {
        self.provider.clears_tool_results_server_side()
    }
    fn as_ollama_provider(&self) -> Option<&crate::providers::OllamaProvider> {
        self.provider.as_ollama_provider()
    }
    fn as_http_provider(&self) -> Option<&HttpProvider> {
        self.provider.as_http_provider()
    }
    fn as_failover_provider(&self) -> Option<&FailoverProvider> {
        self.provider.as_failover_provider()
    }
    fn supports_streaming(&self) -> bool {
        self.provider.supports_streaming()
    }
}
