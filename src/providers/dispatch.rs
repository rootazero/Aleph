//! Keep a borrowed dispatch check on the request task across nested provider walks.
use std::future::Future;
use tokio::sync::{mpsc, oneshot, watch};

type Grant = oneshot::Sender<watch::Receiver<()>>;

tokio::task_local! {
    static ATTEMPTS: mpsc::UnboundedSender<Grant>;
}

pub(crate) async fn before_provider(
    provider: &dyn super::AiProvider,
) -> crate::error::Result<Option<watch::Receiver<()>>> {
    let delegated = ATTEMPTS.try_with(|_| {
        provider.as_http_provider().is_some()
            || provider.as_ollama_provider().is_some()
            || provider.as_failover_provider().is_some()
    });
    if matches!(delegated, Ok(true)) {
        return Ok(None);
    }
    acquire_attempt().await
}

// Preserve the original handoff grant across route persistence. A changed
// subscription must go back through the scope's policy error path.
pub(super) async fn after_dial(access: Option<watch::Receiver<()>>) -> crate::error::Result<()> {
    crate::context::turn_input::read().await?;
    if access.is_some_and(|lease| !matches!(lease.has_changed(), Ok(false))) {
        before_attempt().await?;
    }
    Ok(())
}

pub(super) async fn before_attempt() -> crate::error::Result<()> {
    acquire_attempt().await.map(drop)
}

async fn acquire_attempt() -> crate::error::Result<Option<watch::Receiver<()>>> {
    let Ok(attempts) = ATTEMPTS.try_with(Clone::clone) else {
        return crate::context::turn_input::read().await.map(|_| None);
    };
    loop {
        let (grant, reply) = oneshot::channel();
        let _ = attempts.send(grant);
        let access = reply
            .await
            .map_err(|_| crate::error::AlephError::other("request dispatch cancelled"))?;
        crate::context::turn_input::read().await?;
        if matches!(access.has_changed(), Ok(false)) {
            return Ok(Some(access));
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

#[tokio::test]
async fn route_binding_wait_keeps_the_original_handoff_grant() {
    for revoke in [false, true] {
        let (updates, access) = watch::channel(());
        let checks = std::cell::Cell::new(0);
        let verify = || async {
            checks.set(checks.get() + 1);
            Ok(())
        };
        let call = async {
            let grant = acquire_attempt().await.unwrap();
            if revoke {
                updates.send_replace(());
            }
            after_dial(grant).await.unwrap();
        };
        let result = scope(access, "revoked", verify, call).await;
        assert_eq!(result, if revoke { Err("revoked") } else { Ok(()) });
        assert_eq!(checks.get(), 1);
    }
}

#[tokio::test]
async fn provider_retry_rechecks_turn_input_with_or_without_handoff() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    for handoff in [false, true] {
        let live = Arc::new(AtomicBool::new(true));
        let source = live.clone();
        let input: crate::context::turn_input::TurnInput = Arc::new(move || {
            let allowed = source.load(Ordering::SeqCst);
            Box::pin(async move { allowed.then(|| "private-A1".to_owned()) })
        });
        let attempts = async {
            before_attempt().await.unwrap();
            live.store(false, Ordering::SeqCst);
            assert!(before_attempt().await.is_err());
        };
        crate::context::turn_input::scope(Some(input), async {
            if handoff {
                let (_updates, access) = watch::channel(());
                scope(access, (), || async { Ok(()) }, attempts)
                    .await
                    .unwrap();
            } else {
                attempts.await;
            }
        })
        .await;
        before_attempt().await.unwrap();
    }
}
