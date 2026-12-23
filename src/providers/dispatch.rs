//! Keep a borrowed dispatch check on the request task across nested provider walks.
use std::future::Future;
use tokio::sync::{mpsc, oneshot, watch};

type Grant = oneshot::Sender<watch::Receiver<()>>;

tokio::task_local! {
    static ATTEMPTS: mpsc::UnboundedSender<Grant>;
}

pub(crate) async fn before_provider(provider: &dyn super::AiProvider) -> crate::error::Result<()> {
    let delegated = ATTEMPTS.try_with(|_| {
        provider.as_http_provider().is_some()
            || provider.as_ollama_provider().is_some()
            || provider.as_failover_provider().is_some()
    });
    if matches!(delegated, Ok(false)) {
        before_attempt().await?;
    }
    Ok(())
}

pub(super) async fn before_attempt() -> crate::error::Result<()> {
    let Ok(attempts) = ATTEMPTS.try_with(Clone::clone) else {
        return Ok(());
    };
    loop {
        let (grant, reply) = oneshot::channel();
        let _ = attempts.send(grant);
        let access = reply
            .await
            .map_err(|_| crate::error::AlephError::other("request dispatch cancelled"))?;
        if matches!(access.has_changed(), Ok(false)) {
            return Ok(());
        }
        // A queued grant expired. The same subscription makes scope reject the next request.
    }
}

pub(crate) async fn scope<F, V, E>(
    access: watch::Receiver<()>,
    changed: E,
    verify: impl Fn() -> V,
    call: F,
) -> Result<F::Output, E>
where
    F: Future,
    V: Future<Output = Result<(), E>>,
{
    let (sender, mut requests) = mpsc::unbounded_channel::<Grant>();
    let checks = async {
        while let Some(grant) = requests.recv().await {
            if !matches!(access.has_changed(), Ok(false)) {
                return Err(changed);
            }
            let verified = verify().await;
            if !matches!(access.has_changed(), Ok(false)) {
                return Err(changed);
            }
            verified?;
            let _ = grant.send(access.clone());
        }
        Ok::<(), E>(())
    };
    tokio::select! {
        output = ATTEMPTS.scope(sender, call) => Ok(output),
        Err(error) = checks => Err(error),
    }
}

#[tokio::test]
async fn revoked_grant_cannot_be_consumed_after_queueing() {
    for revoke in [false, true] {
        let (updates, access) = watch::channel(());
        let checked = tokio::sync::Notify::new();
        let verify = || async {
            checked.notify_one();
            Ok(())
        };
        let call = async {
            let attempt = before_attempt();
            tokio::pin!(attempt);
            assert!(futures::poll!(&mut attempt).is_pending());
            checked.notified().await;
            if revoke {
                updates.send_replace(());
            }
            attempt.await.unwrap();
        };
        let result = scope(access, "revoked", verify, call).await;
        assert_eq!(result, if revoke { Err("revoked") } else { Ok(()) });
    }
}
