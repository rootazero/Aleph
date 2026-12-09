//! Request-scoped provider usage observation.

use std::borrow::Cow;
use std::cell::Cell;
use std::future::Future;

use crate::error::Result;
use crate::providers::adapter::{ProviderResponse, TokenUsage};
use crate::providers::AiProvider;
use crate::sync_primitives::Arc;

#[derive(Debug, Clone)]
pub(crate) struct AttemptUsage {
    pub attempt_id: uuid::Uuid,
    pub route: AttemptRoute,
    pub reported_model: Option<String>,
    pub usage: TokenUsage,
    pub estimate: Option<crate::pricing::CostEstimate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttemptRoute {
    pub provider: String,
    pub model: Option<String>,
}

pub(crate) type AttemptUsageObserver = dyn Fn(&AttemptUsage) + Send + Sync;

tokio::task_local! {
    static OBSERVER: Arc<AttemptUsageObserver>;
    static DELEGATED: Cell<bool>;
}

pub(crate) async fn with_attempt_usage<F: Future>(
    observer: Arc<AttemptUsageObserver>,
    future: F,
) -> F::Output {
    delegate_attempt();
    OBSERVER.scope(observer, future).await
}

/// A concrete provider or nested chain assumes responsibility for its attempt(s).
/// Marking delegation even on an empty result avoids inferring usage from a
/// chain's final response, while an earlier failed attempt cannot mark a sibling.
pub(crate) fn delegate_attempt() {
    let _ = DELEGATED.try_with(|delegated| delegated.set(true));
}

pub(crate) fn capture_observer() -> Option<Arc<AttemptUsageObserver>> {
    OBSERVER.try_with(Arc::clone).ok()
}

pub(crate) fn observe_usage(
    provider: &str,
    model: Option<&str>,
    reported_model: Option<String>,
    usage: &TokenUsage,
) {
    let _ = OBSERVER.try_with(|observer| {
        observer(&AttemptUsage {
            attempt_id: uuid::Uuid::new_v4(),
            route: AttemptRoute {
                provider: provider.to_owned(),
                model: model.map(str::to_owned),
            },
            reported_model,
            usage: usage.clone(),
            estimate: None,
        });
    });
}

/// Fall back to the final usage for a legacy provider without native observation.
/// Scope one compatibility marker to this invocation, even for concurrent calls.
pub(crate) async fn observe_candidate(
    provider: &dyn AiProvider,
    provider_name: &str,
    requested_model: Option<&str>,
    future: impl Future<Output = Result<ProviderResponse>>,
) -> Result<ProviderResponse> {
    if OBSERVER.try_with(|_| ()).is_err() {
        return future.await;
    }
    delegate_attempt();
    DELEGATED
        .scope(Cell::new(false), async {
            let response = future.await?;
            if !DELEGATED.with(Cell::get) {
                if let Some(usage) = &response.usage {
                    let model = requested_model
                        .map(Cow::Borrowed)
                        .or_else(|| provider.serving_model_hint());
                    observe_usage(provider_name, model.as_deref(), None, usage);
                }
            }
            Ok(response)
        })
        .await
}
