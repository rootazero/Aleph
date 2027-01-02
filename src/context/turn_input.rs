use futures::future::BoxFuture;
use std::{future::Future, sync::Arc};

/// Read one immutable source revision, or deny the entire request.
pub(crate) type TurnInput = Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>;

tokio::task_local! {
    // Keep the dispatch handoff separate so a nested run cannot inherit the input.
    pub(crate) static PENDING: Option<TurnInput>;
    static ACTIVE: Option<TurnInput>;
}

pub(crate) async fn scope<F: Future>(input: Option<TurnInput>, run: F) -> F::Output {
    ACTIVE.scope(input, run).await
}

pub(crate) async fn read() -> crate::error::Result<Option<String>> {
    let Some(resolve) = ACTIVE.try_with(Clone::clone).ok().flatten() else {
        return Ok(None);
    };
    resolve()
        .await
        .map(Some)
        .ok_or_else(|| crate::error::AlephError::other("Turn input unavailable or expired"))
}
