use super::*;
use crate::{
    capability::computer_use::{ComputerUseError, ComputerUseResidual, ComputerUseRuntime},
    gateway::desktop_capability::provider::{ComputerUseDriver, ComputerUseIntent},
};
use aleph_desktop::shell_auth::{native_rendezvous, TargetLabel};
use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

struct Driver;

#[async_trait::async_trait]
impl ComputerUseDriver for Driver {
    async fn start(
        &self,
        _generation: u64,
        _revision: Option<&str>,
        _stop: CancellationToken,
    ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
        Ok(Arc::new(Self))
    }
}

#[async_trait::async_trait]
impl ComputerUseRuntime for Driver {
    fn revision(&self) -> &str {
        "fixture"
    }

    fn is_native_serving(&self) -> bool {
        true
    }

    async fn retire(&self, _deadline: Instant) -> Result<(), ComputerUseResidual> {
        Ok(())
    }

    async fn isolate_shell_consent(&self) -> Result<ShellConsentIsolation, ComputerUseError> {
        Ok(Arc::new(
            Arc::new(tokio::sync::RwLock::new(())).write_owned().await,
        ))
    }
}

#[derive(Default)]
struct Host {
    sessions: Mutex<Vec<OperatorSession>>,
    cancel_at_commit: Mutex<Option<CancellationToken>>,
    prompt_cancel: Mutex<Option<CancellationToken>>,
    requested: AtomicUsize,
    delivered: Arc<AtomicUsize>,
    settled: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl ShellAuthCapability for Host {
    async fn observe(
        &self,
        target: &aleph_desktop::shell_auth::NativeTarget,
    ) -> aleph_desktop::shell_auth::Observation {
        use aleph_desktop::shell_auth::{NativeProof, Observation};
        if self.requested.load(Ordering::SeqCst) > 0 {
            wait_for(|| self.settled.load(Ordering::SeqCst)).await;
        }
        if self.delivered.load(Ordering::SeqCst) > 0 {
            Observation::Present(NativeProof::Unlocked {
                binding: target.binding.clone(),
                purpose: TargetLabel::new("fixture").unwrap(),
            })
        } else {
            Observation::Absent
        }
    }

    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        Ok(self.sessions.lock().unwrap().clone())
    }

    fn begin_consent(
        &self,
        operator: &OperatorSession,
        request: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        _generation_retired: CancellationToken,
    ) -> ConsentResponse {
        assert_eq!(operator.binding().operator(), "os-operator");
        assert!(matches!(request, NativeRequest::Unlock { .. }));
        *self.prompt_cancel.lock().unwrap() = Some(cancel);
        self.requested.fetch_add(1, Ordering::SeqCst);
        let (release, waiting) = native_rendezvous();
        let delivered = Arc::clone(&self.delivered);
        let settled = Arc::clone(&self.settled);
        tokio::task::spawn_blocking(move || {
            if waiting.wait(Duration::from_secs(2)) {
                delivered.fetch_add(1, Ordering::SeqCst);
            }
            drop(isolation);
            settled.store(true, Ordering::SeqCst);
        });
        Box::pin(async move {
            while !release.is_waiting() {
                tokio::task::yield_now().await;
            }
            Ok(release)
        })
    }

    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        if requester != "u-requester" || *operation != request().operation {
            return false;
        }
        let Ok(sessions) = self.sessions.try_lock() else {
            return false;
        };
        if let Some(cancel) = self.cancel_at_commit.lock().unwrap().take() {
            cancel.cancel();
        }
        resolve_operator(operator.binding(), &sessions)
            .ok()
            .as_ref()
            == Some(operator)
            && release()
    }
}

fn request() -> NativeHandoffRequest {
    NativeHandoffRequest {
        action_id: "action-1".into(),
        session_key: "agent:main:session-1".into(),
        paired_requester: "u-requester".into(),
        origin: NativeOrigin::PairedPanel,
        binding: HostBinding::new("fixture-host", "os-operator").unwrap(),
        operation: NativeRequest::Unlock {
            purpose: TargetLabel::new("fixture").unwrap(),
        },
    }
}

fn provider(host: Arc<Host>) -> Arc<ComputerUseProvider> {
    let mut provider = ComputerUseProvider::new(
        Arc::new(Driver),
        ComputerUseIntent {
            enabled: true,
            revision: None,
        },
    );
    provider.shell_host = Some(host);
    Arc::new(provider)
}

async fn wait_for(predicate: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !predicate() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn prepare_for(
    provider: &Arc<ComputerUseProvider>,
    request: NativeHandoffRequest,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<ReadyNativeHandoff, NativeStatus> {
    let pending = super::prepare_for(provider, request, deadline, cancel).await?;
    pending.begin()?.wait().await
}

#[tokio::test]
async fn shell_operator_revoke_before_consent_does_not_prompt() {
    let host = Arc::new(Host::default());
    let provider = provider(host.clone());
    let route = provider.clone();
    let task = tokio::spawn(async move {
        super::prepare_for(
            &route,
            request(),
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
    });
    wait_for(|| !provider.native.cards("u-requester").is_empty()).await;
    let id = provider.native.cards("u-requester")[0].id;
    *host.sessions.lock().unwrap() = vec![OperatorSession::new(request().binding, "new").unwrap()];
    assert!(provider
        .native
        .control("u-requester", id, NativeControl::Retry));
    let pending = task.await.unwrap().unwrap();
    assert_eq!(host.requested.load(Ordering::SeqCst), 0);
    host.sessions.lock().unwrap().clear();
    assert!(matches!(pending.begin(), Err(NativeStatus::Unavailable)));
    assert_eq!(
        provider.native.cards("u-requester")[0].status,
        NativeStatus::Unavailable.as_str()
    );
    assert_eq!(host.requested.load(Ordering::SeqCst), 0);
    assert_eq!(host.delivered.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn shell_operator_cancel_inside_operator_guard_stops_consent_and_release() {
    for before_prompt in [true, false] {
        let host = Arc::new(Host::default());
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "first").unwrap()];
        let provider = provider(host.clone());
        let cancel = CancellationToken::new();
        let pending = super::prepare_for(
            &provider,
            request(),
            Instant::now() + Duration::from_secs(5),
            cancel.clone(),
        )
        .await
        .unwrap();
        if before_prompt {
            *host.cancel_at_commit.lock().unwrap() = Some(cancel);
            assert!(matches!(pending.begin(), Err(NativeStatus::Denied)));
            assert_eq!(host.requested.load(Ordering::SeqCst), 0);
        } else {
            let mut ready = pending.begin().unwrap().wait().await.unwrap();
            let prompt_cancel = host.prompt_cancel.lock().unwrap().take().unwrap();
            assert!(!prompt_cancel.is_cancelled());
            *host.cancel_at_commit.lock().unwrap() = Some(cancel);
            assert!(!ready.try_release());
            assert!(prompt_cancel.is_cancelled());
            drop(ready);
            wait_for(|| host.settled.load(Ordering::SeqCst)).await;
        }
        assert_eq!(
            provider.native.cards("u-requester")[0].status,
            NativeStatus::Denied.as_str()
        );
        assert_eq!(host.delivered.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn native_handoff_routes_recovery_to_requester_and_consent_to_os_operator() {
    let host = Arc::new(Host::default());
    let provider = provider(Arc::clone(&host));
    let route = Arc::clone(&provider);
    let task = tokio::spawn(async move {
        prepare_for(
            &route,
            request(),
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
    });
    wait_for(|| !provider.native.cards("u-requester").is_empty()).await;
    let cards = provider.native.cards("u-requester");
    let id = cards[0].id;
    let card = serde_json::to_value(&cards[0]).unwrap();
    assert_eq!(card["requester"], "u-requester");
    assert_eq!(card["target"], "fixture");
    assert_eq!(card["impact"], "Allow access for this purpose only");
    assert!(!card.to_string().contains("os-operator"));
    assert!(provider.native.cards("os-operator").is_empty());
    assert!(provider.native.cards("u-other-admin").is_empty());
    assert!(!provider
        .native
        .control("u-other-admin", id, NativeControl::Retry));
    assert_eq!(host.requested.load(Ordering::SeqCst), 0);
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "session-1").unwrap()];
    assert!(provider
        .native
        .control("u-requester", id, NativeControl::Retry));
    let mut ready = task.await.unwrap().unwrap();
    assert!(ready.try_release());
    assert!(!ready.try_release());
    let proof = ready.observe().await.unwrap();
    assert_eq!(provider.native.cards("u-requester")[0].status, "verifying");
    assert_eq!(proof.publish(), NativeStatus::Verified);
    wait_for(|| host.settled.load(Ordering::SeqCst)).await;
    assert_eq!(host.requested.load(Ordering::SeqCst), 1);
    assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
    assert_eq!(provider.native.cards("u-requester")[0].status, "verified");
}

#[tokio::test]
async fn native_handoff_never_confirms_a_previous_operator_session() {
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "first").unwrap()];
    let provider = provider(host.clone());
    let mut ready = prepare_for(
        &provider,
        request(),
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(ready.try_release());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "second").unwrap()];
    let proof = ready.observe().await.unwrap();
    assert_eq!(proof.publish(), NativeStatus::Unknown);
    drop(proof);
    assert_eq!(
        provider.native.cards("u-requester")[0].status,
        NativeStatus::Unknown.as_str()
    );
    assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn native_handoff_does_not_ask_twice_for_verified_access() {
    let host = Arc::new(Host::default());
    host.delivered.store(1, Ordering::SeqCst);
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "session-1").unwrap()];
    let provider = provider(Arc::clone(&host));
    let result = prepare_for(
        &provider,
        request(),
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await;
    let mut ready = result.unwrap();
    assert!(!ready.requires_release());
    assert!(!ready.try_release());
    let proof = ready.observe().await.unwrap();
    assert_eq!(provider.native.cards("u-requester")[0].status, "verifying");
    assert_eq!(proof.publish(), NativeStatus::Verified);
    assert_eq!(host.requested.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn native_handoff_cannot_publish_when_requester_recheck_fails() {
    for existing in [true, false] {
        let host = Arc::new(Host::default());
        host.delivered
            .store(usize::from(existing), Ordering::SeqCst);
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "session-1").unwrap()];
        let provider = provider(host);
        let mut ready = prepare_for(
            &provider,
            request(),
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(ready.requires_release(), !existing);
        if !existing {
            assert!(ready.try_release());
        }
        let proof = ready.observe().await.unwrap();
        assert_eq!(provider.native.cards("u-requester")[0].status, "verifying");
        // A failed live guard drops the proof without invoking its commit closure.
        drop(proof);
        assert_eq!(provider.native.cards("u-requester")[0].status, "unknown");
    }
}

#[tokio::test]
async fn native_handoff_rejects_cancel_user_switch_and_provider_withdrawal() {
    for invalidation in ["cancel", "switch", "withdraw"] {
        let host = Arc::new(Host::default());
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "session-1").unwrap()];
        let provider = provider(Arc::clone(&host));
        let mut ready = prepare_for(
            &provider,
            request(),
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let id = provider.native.cards("u-requester")[0].id;
        let mut shutdown = None;
        match invalidation {
            "cancel" => assert!(provider
                .native
                .control("u-requester", id, NativeControl::Cancel)),
            "switch" => {
                *host.sessions.lock().unwrap() =
                    vec![OperatorSession::new(request().binding, "session-2").unwrap()]
            }
            _ => {
                let retiring = Arc::clone(&provider);
                shutdown = Some(tokio::spawn(async move { retiring.shutdown().await }));
                wait_for(|| !provider.snapshot().intent.enabled).await;
            }
        }
        assert!(!ready.try_release(), "{invalidation}");
        drop(ready);
        wait_for(|| host.settled.load(Ordering::SeqCst)).await;
        assert_eq!(host.requested.load(Ordering::SeqCst), 1);
        assert_eq!(host.delivered.load(Ordering::SeqCst), 0);
        if let Some(shutdown) = shutdown {
            shutdown.await.unwrap().unwrap();
        }
    }
}
