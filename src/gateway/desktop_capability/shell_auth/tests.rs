use super::*;
use crate::{
    capability::computer_use::{ComputerUseError, ComputerUseResidual, ComputerUseRuntime},
    gateway::desktop_capability::provider::{ComputerUseDriver, ComputerUseIntent},
};
use aleph_desktop::shell_auth::{
    GitHubGrantReadback, GitHubReadback, NativeProof, NativeTarget, Observation,
    ProtectedKeyAuthentication, ProtectedKeyReadback, TargetLabel,
};
use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};
use tokio::sync::oneshot;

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
    cancel_in_response: Mutex<Option<CancellationToken>>,
    response_gate: Mutex<Option<oneshot::Receiver<()>>>,
    response_started: Arc<AtomicBool>,
    observation_gate: Mutex<Option<oneshot::Receiver<()>>>,
    observation_started: AtomicBool,
    wrong_proof: AtomicBool,
    refuse_manual: AtomicBool,
    refuse_after_release: AtomicBool,
    prompt_cancel: Mutex<Option<CancellationToken>>,
    proof_lifetime: Mutex<Option<CancellationToken>>,
    requested: AtomicUsize,
    delivered: Arc<AtomicUsize>,
    proof: Arc<Mutex<Option<NativeProof>>>,
    settled: Arc<AtomicBool>,
}

#[async_trait::async_trait]
impl ShellAuthCapability for Host {
    async fn observe(&self, target: &NativeTarget) -> Observation {
        if self.refuse_after_release.load(Ordering::SeqCst) {
            return Observation::Absent;
        }
        if matches!(target.operation, NativeRequest::GitHubLogin { .. }) {
            let sessions = self.sessions.lock().unwrap();
            return sessions
                .first()
                .and_then(|operator| existing_account(target, operator))
                .map_or(Observation::Unknown, Observation::Present);
        }
        if self.requested.load(Ordering::SeqCst) > 0 {
            let gate = self.observation_gate.lock().unwrap().take();
            self.observation_started.store(true, Ordering::SeqCst);
            if let Some(gate) = gate {
                gate.await.unwrap();
            }
            wait_for(|| self.settled.load(Ordering::SeqCst)).await;
        }
        if self.delivered.load(Ordering::SeqCst) == 0 {
            return Observation::Absent;
        }
        self.proof
            .lock()
            .unwrap()
            .take()
            .map_or(Observation::Unknown, Observation::Present)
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
        generation_retired: CancellationToken,
    ) -> ConsentResponse {
        assert_eq!(operator.binding().operator(), "os-operator");
        if matches!(request, NativeRequest::Install(_)) || self.refuse_manual.load(Ordering::SeqCst)
        {
            let (decision, queued) = oneshot::channel();
            decision.send(NativeStatus::Denied).unwrap();
            return Box::pin(async move {
                tokio::task::yield_now().await;
                Err(queued.await.unwrap())
            });
        }
        let refuse = self.refuse_after_release.load(Ordering::SeqCst);
        assert!(refuse || matches!(request, NativeRequest::Unlock { .. }));
        *self.prompt_cancel.lock().unwrap() = Some(cancel.clone());
        self.requested.fetch_add(1, Ordering::SeqCst);
        let target = NativeTarget {
            binding: operator.binding().clone(),
            operation: request.clone(),
        };
        let generation_retired = generation_retired.child_token();
        *self.proof_lifetime.lock().unwrap() = Some(generation_retired.clone());
        let (release, waiting) = target
            .protected_rendezvous(
                operator,
                std::time::Instant::now() + Duration::from_secs(2),
                cancel,
                generation_retired,
            )
            .unwrap();
        let operator = operator.clone();
        let purpose = if self.wrong_proof.load(Ordering::SeqCst) {
            "private-mismatched-purpose"
        } else {
            "fixture"
        };
        let delivered = Arc::clone(&self.delivered);
        let proof = Arc::clone(&self.proof);
        let settled = Arc::clone(&self.settled);
        tokio::task::spawn_blocking(move || {
            if let Some(released) = waiting.wait() {
                delivered.fetch_add(1, Ordering::SeqCst);
                if refuse {
                    settled.store(true, Ordering::SeqCst);
                    return;
                }
                let purpose = TargetLabel::new(purpose).unwrap();
                let authenticated_purpose = TargetLabel::new("fixture").unwrap();
                let authentication = ProtectedKeyAuthentication {
                    operator: &operator,
                    purpose: &authenticated_purpose,
                    reauthenticated_at: std::time::Instant::now(),
                };
                *proof.lock().unwrap() = released.use_protected_key(
                    &authentication,
                    |action| action(),
                    |_| true,
                    || {
                        let now = std::time::Instant::now();
                        Some(ProtectedKeyReadback {
                            operator: &operator,
                            purpose: &purpose,
                            used_at: now,
                            plaintext_fallback: false,
                        })
                    },
                );
            }
            drop(isolation);
            settled.store(true, Ordering::SeqCst);
        });
        let response_gate = self.response_gate.lock().unwrap().take();
        let response_started = Arc::clone(&self.response_started);
        let cancel_in_response = self.cancel_in_response.lock().unwrap().take();
        Box::pin(async move {
            response_started.store(true, Ordering::SeqCst);
            if let Some(gate) = response_gate {
                gate.await.map_err(|_| NativeStatus::Unavailable)?;
            }
            while !release.is_waiting() {
                tokio::task::yield_now().await;
            }
            if let Some(cancel) = cancel_in_response {
                cancel.cancel();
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
        if requester != "u-requester"
            || (*operation != request().operation
                && *operation != github_request().operation
                && *operation != install_request().operation)
        {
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

#[test]
fn shell_policy_recovery_reports_verified_ingress() {
    use crate::config::types::policies::PanelIngress;
    for (ingress, label) in [
        (PanelIngress::DesktopIpc, "local_desktop"),
        (PanelIngress::GatewayPanel, "paired_panel"),
    ] {
        assert_eq!(
            serde_json::to_value(NativeOrigin::from(ingress)).unwrap(),
            label
        );
    }
}

fn request() -> NativeHandoffRequest {
    NativeHandoffRequest {
        action_id: "action-1".into(),
        session_key: "agent:main:session-1".into(),
        paired_requester: "u-requester".into(),
        origin: NativeOrigin::PairedPanel,
        binding: HostBinding::new("fixture-host", "os-operator")
            .unwrap()
            .with_identity([1; 32], "os-operator-incarnation")
            .unwrap(),
        operation: NativeRequest::Unlock {
            purpose: TargetLabel::new("fixture").unwrap(),
        },
    }
}

fn install_request() -> NativeHandoffRequest {
    use aleph_desktop::shell_auth::{Artifact, InstallPlan, InstallPrivileges, PackageTrust};
    let mut request = request();
    request.operation = NativeRequest::Install(Box::new(InstallPlan {
        binding: request.binding.clone(),
        installer: [1; 32],
        destination: TargetLabel::new("apps").unwrap(),
        privileges: InstallPrivileges::System,
        source: TargetLabel::new("system").unwrap(),
        trust: PackageTrust::Signed([3; 32]),
        package: Artifact {
            name: TargetLabel::new("git").unwrap(),
            version: TargetLabel::new("1").unwrap(),
            digest: [5; 32],
            scripts: vec![],
        },
        dependencies: vec![],
    }));
    request
}

fn github_request() -> NativeHandoffRequest {
    NativeHandoffRequest {
        operation: NativeRequest::GitHubLogin {
            host: TargetLabel::new("github.com").unwrap(),
            account: TargetLabel::new("fixture-operator").unwrap(),
            scopes: vec![TargetLabel::new("read:org").unwrap()],
            executable_digest: [2; 32],
            profile_digest: [7; 32],
        },
        ..request()
    }
}

fn existing_account(target: &NativeTarget, operator: &OperatorSession) -> Option<NativeProof> {
    let status = br#"{"hosts":{"github.com":[{"state":"success","active":true,"host":"github.com","login":"fixture-operator","tokenSource":"keyring","scopes":"read:org","gitProtocol":"https"}]}}"#;
    let now = std::time::Instant::now();
    target.account_proof(
        status,
        &GitHubReadback {
            operator,
            service: GitHubGrantReadback {
                host: "github.com",
                login: "fixture-operator",
                scopes: &["read:org"],
                expires_at: None,
                observed_at: now,
            },
            executable_digest: [2; 32],
            protected_profile: Some([7; 32]),
            store_observed_at: now,
            plaintext_fallback: false,
        },
    )
}

fn cold_provider(host: Arc<Host>) -> Arc<ComputerUseProvider> {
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

async fn provider(host: Arc<Host>) -> Arc<ComputerUseProvider> {
    use crate::capability::computer_use::ComputerUseAdmission;
    let provider = cold_provider(host);
    provider
        .clone()
        .acquire(
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(2),
        )
        .await
        .unwrap();
    provider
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

async fn prepare_pending(
    provider: &Arc<ComputerUseProvider>,
    request: NativeHandoffRequest,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<PendingConsent, NativeStatus> {
    let host = ReadyShellHost::capture(provider).ok_or(NativeStatus::Unavailable)?;
    super::prepare_for(&host, request, deadline, cancel).await
}

async fn prepare_for(
    provider: &Arc<ComputerUseProvider>,
    request: NativeHandoffRequest,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<ReadyNativeHandoff, NativeStatus> {
    let pending = prepare_pending(provider, request, deadline, cancel).await?;
    pending.begin()?.wait().await
}

#[tokio::test]
async fn native_offer_rejects_a_replacement_with_the_same_selector() {
    let host = Arc::new(Host::default());
    let first = provider(host.clone()).await;
    let live = ReadyShellHost::capture(&first).unwrap();
    let publication = live.publication();
    drop(live);
    assert!(ReadyShellHost::capture(&first)
        .unwrap()
        .matches(&publication));
    let replacement = provider(host).await;
    let current = ReadyShellHost::capture(&replacement).unwrap();
    assert!(!current.matches(&publication));
}

#[tokio::test]
async fn native_offer_cannot_publish_an_approval_after_replacement_or_retirement() {
    let host = Arc::new(Host::default());
    let first = provider(host.clone()).await;
    let replacement = provider(host).await;
    let ready = ReadyShellHost::capture(&first).unwrap();
    let mut published = 0;
    let mut publish = || published += 1;
    assert!(ready.publish_from(&first, &mut publish).is_ok());
    assert_eq!(
        ready.publish_from(&replacement, &mut publish),
        Err(NativeAdmissionError::Stale)
    );
    let shutdown = tokio::spawn({
        let first = first.clone();
        async move { first.shutdown().await }
    });
    wait_for(|| !first.snapshot().intent.enabled).await;
    assert_eq!(
        ready.publish_from(&first, &mut publish),
        Err(NativeAdmissionError::Stale)
    );
    assert_eq!(published, 1);
    drop(ready);
    shutdown.await.unwrap().unwrap();
}

#[tokio::test]
async fn native_handoff_never_starts_a_cold_helper() {
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "first").unwrap()];
    let provider = cold_provider(host.clone());
    let result = prepare_pending(
        &provider,
        request(),
        Instant::now() + Duration::from_secs(2),
        CancellationToken::new(),
    )
    .await;
    assert!(
        provider.snapshot().generation.is_none(),
        "consent launched a cold helper"
    );
    assert!(matches!(result, Err(NativeStatus::Unavailable)));
    assert!(provider.native.cards("u-requester").is_empty());
    assert_eq!(host.requested.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn shell_operator_revoke_before_consent_does_not_prompt() {
    let host = Arc::new(Host::default());
    let provider = provider(host.clone()).await;
    let route = provider.clone();
    let task = tokio::spawn(async move {
        prepare_pending(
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
async fn guided_cancel_during_preparation_and_before_begin() {
    for before_begin in [false, true] {
        let host = Arc::new(Host::default());
        if before_begin {
            *host.sessions.lock().unwrap() =
                vec![OperatorSession::new(request().binding, "first").unwrap()];
        }
        let provider = provider(host.clone()).await;
        let ready = ReadyShellHost::capture(&provider).unwrap();
        let parent = CancellationToken::new();
        let control = parent.child_token();
        let mut preparation = std::pin::pin!(super::prepare_with_control(
            &ready,
            request(),
            Instant::now() + Duration::from_secs(5),
            control.clone()
        ));
        let pending = if before_begin {
            Some(preparation.as_mut().await.unwrap())
        } else {
            tokio::select! {biased; _=&mut preparation=>panic!("no operator"), _=std::future::ready(())=>{}}
            None
        };
        let id = provider.native.cards("u-requester")[0].id;
        assert!(provider
            .native
            .control("u-requester", id, NativeControl::Cancel));
        assert!(control.is_cancelled());
        assert!(!parent.is_cancelled());
        if let Some(pending) = pending {
            assert!(matches!(pending.begin(), Err(NativeStatus::Denied)));
        } else {
            assert!(matches!(preparation.await, Err(NativeStatus::Denied)));
        }
        assert_eq!(host.requested.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn shell_operator_cancel_inside_operator_guard_stops_consent_and_release() {
    for before_prompt in [true, false] {
        let host = Arc::new(Host::default());
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "first").unwrap()];
        let provider = provider(host.clone()).await;
        let cancel = CancellationToken::new();
        let pending = prepare_pending(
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
    let provider = provider(Arc::clone(&host)).await;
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
    assert_eq!(proof.publish(), NativeStatus::Unknown);
    wait_for(|| host.settled.load(Ordering::SeqCst)).await;
    assert_eq!(host.requested.load(Ordering::SeqCst), 1);
    assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
    assert_eq!(provider.native.cards("u-requester")[0].status, "verified");
}

#[tokio::test]
async fn native_handoff_rechecks_private_proof_when_publishing() {
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "first").unwrap()];
    let provider = provider(host.clone()).await;
    let mut ready = prepare_for(
        &provider,
        request(),
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(ready.try_release());
    let receipt = ready.observe().await.unwrap();
    host.proof_lifetime.lock().unwrap().take().unwrap().cancel();
    assert_eq!(
        receipt.publish_after::<()>(|| panic!("expired proof reached settlement")),
        Ok(NativeStatus::Unknown)
    );
    drop(receipt);
    assert_eq!(provider.native.cards("u-requester")[0].status, "unknown");
    assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn native_handoff_never_confirms_a_previous_operator_session() {
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "first").unwrap()];
    let provider = provider(host.clone()).await;
    let mut ready = prepare_for(
        &provider,
        request(),
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(ready.try_release());
    let proof = ready.observe().await.unwrap();
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "second").unwrap()];
    assert_eq!(proof.publish(), NativeStatus::Unknown);
    drop(proof);
    assert_eq!(
        provider.native.cards("u-requester")[0].status,
        NativeStatus::Unknown.as_str()
    );
    assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn native_handoff_does_not_ask_twice_for_verified_github_access() {
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "session-1").unwrap()];
    let provider = provider(Arc::clone(&host)).await;
    let result = prepare_for(
        &provider,
        github_request(),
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
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "session-1").unwrap()];
        let provider = provider(host).await;
        let mut ready = prepare_for(
            &provider,
            if existing {
                github_request()
            } else {
                request()
            },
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
        let provider = provider(Arc::clone(&host)).await;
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

#[tokio::test]
async fn native_handoff_discards_response_from_switched_operator() {
    let host = Arc::new(Host::default());
    let binding = request().binding;
    *host.sessions.lock().unwrap() = vec![OperatorSession::new(binding.clone(), "first").unwrap()];
    let provider = provider(Arc::clone(&host)).await;
    let (respond, gate) = oneshot::channel();
    *host.response_gate.lock().unwrap() = Some(gate);
    let deadline = Instant::now() + Duration::from_secs(5);
    let pending = prepare_pending(&provider, request(), deadline, CancellationToken::new())
        .await
        .unwrap();
    let waiting = tokio::spawn(pending.begin().unwrap().wait());
    wait_for(|| host.response_started.load(Ordering::SeqCst)).await;
    let id = provider.native.cards("u-requester")[0].id;
    assert!(!provider
        .native
        .control("u-requester", id, NativeControl::Retry));
    assert!(matches!(
        prepare_pending(&provider, request(), deadline, CancellationToken::new()).await,
        Err(NativeStatus::Unavailable)
    ));
    *host.sessions.lock().unwrap() = vec![OperatorSession::new(binding, "second").unwrap()];
    respond.send(()).unwrap();
    assert!(matches!(
        waiting.await.unwrap(),
        Err(NativeStatus::Unavailable)
    ));
    assert_eq!(
        provider.native.cards("u-requester")[0].status,
        "unavailable"
    );
    assert!(host
        .prompt_cancel
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .is_cancelled());
    wait_for(|| host.settled.load(Ordering::SeqCst)).await;
    assert_eq!(host.delivered.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn native_handoff_discards_response_that_cancels_requester_in_same_poll() {
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "first").unwrap()];
    let provider = provider(Arc::clone(&host)).await;
    let cancel = CancellationToken::new();
    *host.cancel_in_response.lock().unwrap() = Some(cancel.clone());
    let result = prepare_for(
        &provider,
        request(),
        Instant::now() + Duration::from_secs(5),
        cancel,
    )
    .await;
    assert!(matches!(result, Err(NativeStatus::Denied)));
    assert_eq!(provider.native.cards("u-requester")[0].status, "denied");
    wait_for(|| host.settled.load(Ordering::SeqCst)).await;
    assert_eq!(host.delivered.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn native_handoff_stops_private_observation_on_requester_or_generation_loss() {
    for retire in [false, true] {
        let host = Arc::new(Host::default());
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "first").unwrap()];
        let provider = provider(Arc::clone(&host)).await;
        let cancel = CancellationToken::new();
        let mut ready = prepare_for(
            &provider,
            request(),
            Instant::now() + Duration::from_secs(5),
            cancel.clone(),
        )
        .await
        .unwrap();
        assert!(ready.try_release());
        wait_for(|| host.settled.load(Ordering::SeqCst)).await;
        let (respond, gate) = oneshot::channel();
        *host.observation_gate.lock().unwrap() = Some(gate);
        let observation = tokio::spawn(ready.observe());
        wait_for(|| host.observation_started.load(Ordering::SeqCst)).await;
        let shutdown = if retire {
            let provider = Arc::clone(&provider);
            Some(tokio::spawn(async move { provider.shutdown().await }))
        } else {
            cancel.cancel();
            None
        };
        assert!(tokio::time::timeout(Duration::from_secs(1), observation)
            .await
            .expect("invalidation must end the pending private observation")
            .unwrap()
            .is_err());
        assert!(respond.send(()).is_err());
        assert_eq!(provider.native.cards("u-requester")[0].status, "unknown");
        wait_for(|| host.settled.load(Ordering::SeqCst)).await;
        assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
        if let Some(shutdown) = shutdown {
            shutdown.await.unwrap().unwrap();
        }
    }
}

#[tokio::test]
async fn native_handoff_skips_private_observation_after_operator_changes() {
    let host = Arc::new(Host::default());
    let binding = request().binding;
    *host.sessions.lock().unwrap() = vec![OperatorSession::new(binding.clone(), "first").unwrap()];
    let provider = provider(Arc::clone(&host)).await;
    let mut ready = prepare_for(
        &provider,
        request(),
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(ready.try_release());
    *host.sessions.lock().unwrap() = vec![OperatorSession::new(binding, "second").unwrap()];
    assert!(matches!(ready.observe().await, Err(NativeStatus::Unknown)));
    assert!(!host.observation_started.load(Ordering::SeqCst));
    assert_eq!(provider.native.cards("u-requester")[0].status, "unknown");
}

#[tokio::test]
async fn native_handoff_keeps_unverified_private_results_out_of_recovery() {
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "first").unwrap()];
    host.wrong_proof.store(true, Ordering::SeqCst);
    let provider = provider(Arc::clone(&host)).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = prepare_for(&provider, request(), deadline, CancellationToken::new())
        .await
        .unwrap();
    assert!(ready.try_release());
    assert!(matches!(ready.observe().await, Err(NativeStatus::Unknown)));
    let cards = provider.native.cards("u-requester");
    assert_eq!(cards[0].status, "unknown");
    assert!(!serde_json::to_string(&cards[0])
        .unwrap()
        .contains("private-mismatched-purpose"));
    assert!(provider.native.cards("os-operator").is_empty());
    assert!(!provider
        .native
        .control("u-requester", cards[0].id, NativeControl::Retry));
    assert!(matches!(
        prepare_pending(&provider, request(), deadline, CancellationToken::new()).await,
        Err(NativeStatus::Unavailable)
    ));
    assert_eq!(host.requested.load(Ordering::SeqCst), 1);
    assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
    assert!(host
        .prompt_cancel
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .is_cancelled());
}

#[tokio::test]
async fn native_handoff_discards_disconnected_or_timed_out_response() {
    for disconnect in [true, false] {
        let host = Arc::new(Host::default());
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "first").unwrap()];
        let provider = provider(Arc::clone(&host)).await;
        let (respond, gate) = oneshot::channel();
        *host.response_gate.lock().unwrap() = Some(gate);
        let budget = if disconnect {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(250)
        };
        let waiting = prepare_pending(
            &provider,
            request(),
            Instant::now() + budget,
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .begin()
        .unwrap();
        let waiting = tokio::spawn(waiting.wait());
        wait_for(|| host.response_started.load(Ordering::SeqCst)).await;
        if disconnect {
            drop(respond);
            assert!(matches!(
                waiting.await.unwrap(),
                Err(NativeStatus::Unavailable)
            ));
            assert_eq!(
                provider.native.cards("u-requester")[0].status,
                "unavailable"
            );
        } else {
            assert!(matches!(waiting.await.unwrap(), Err(NativeStatus::Denied)));
            assert!(respond.send(()).is_err());
            assert!(provider.native.cards("u-requester").is_empty());
        }
        assert!(host
            .prompt_cancel
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .is_cancelled());
        wait_for(|| host.settled.load(Ordering::SeqCst)).await;
        assert_eq!(host.requested.load(Ordering::SeqCst), 1);
        assert_eq!(host.delivered.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn guided_install_refusal_after_disconnect_preserves_refusal_fact() {
    assert_refusal_before_release(install_request).await;
}

#[tokio::test]
async fn guided_manual_refusal_after_disconnect_preserves_refusal_fact() {
    assert_refusal_before_release(request).await;
}

async fn assert_refusal_before_release(make_request: fn() -> NativeHandoffRequest) {
    for requester_cancelled in [false, true] {
        let host = Arc::new(Host::default());
        let operation = make_request();
        host.refuse_manual.store(
            matches!(operation.operation, NativeRequest::Unlock { .. }),
            Ordering::SeqCst,
        );
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(request().binding, "first").unwrap()];
        let provider = provider(Arc::clone(&host)).await;
        let waiting = prepare_pending(
            &provider,
            operation,
            Instant::now() + Duration::from_secs(2),
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .begin()
        .unwrap();
        if requester_cancelled {
            waiting.ready.entry.cancel.cancel();
        } else {
            waiting.ready.retired.cancel();
        }
        assert!(matches!(
            waiting.wait_for_decision().await,
            Err((NativeStatus::Denied, true))
        ));
        assert_eq!(provider.native.cards("u-requester")[0].status, "denied");
        assert_eq!(host.delivered.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn guided_oauth_and_hello_refusal_match_requester_card_after_release() {
    for operation in [github_request(), request()] {
        let host = Arc::new(Host::default());
        host.refuse_after_release.store(true, Ordering::SeqCst);
        *host.sessions.lock().unwrap() =
            vec![OperatorSession::new(operation.binding.clone(), "first").unwrap()];
        let provider = provider(Arc::clone(&host)).await;
        let mut ready = prepare_for(
            &provider,
            operation,
            Instant::now() + Duration::from_secs(2),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(ready.try_release());
        wait_for(|| host.settled.load(Ordering::SeqCst)).await;
        let (refuse, refusal) = oneshot::channel();
        ready.retired.cancel();
        refuse.send(()).unwrap();
        let receipt = ready.observe_with_refusal(Some(refusal)).await;
        assert!(matches!(receipt, Err(NativeStatus::Denied)));
        assert_eq!(provider.native.cards("u-requester")[0].status, "denied");
        assert_eq!(host.delivered.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn native_handoff_inventory_is_read_only_and_bound_to_the_live_operator() {
    use aleph_desktop::shell_auth::InstalledInventory;
    let request = install_request();
    let target = NativeTarget {
        binding: request.binding,
        operation: request.operation,
    };
    let host = Arc::new(Host::default());
    let provider = provider(host.clone()).await;
    let ready = ReadyShellHost::capture(&provider).unwrap();
    assert!(ready
        .install_inventory("u-requester", &target)
        .await
        .is_err());
    host.sessions
        .lock()
        .unwrap()
        .push(OperatorSession::new(target.binding.clone(), "session-1").unwrap());
    assert!(ready.install_inventory("other", &target).await.is_err());
    assert!(ready
        .install_inventory("u-requester", &target)
        .await
        .unwrap()
        .is_none());
    let NativeRequest::Install(plan) = &target.operation else {
        unreachable!()
    };
    let inventory = InstalledInventory {
        destination: plan.destination.clone(),
        privileges: plan.privileges,
        installer: plan.installer,
        source: plan.source.clone(),
        trust: plan.trust.clone(),
        packages: vec![plan.package.clone()],
    };
    *host.proof.lock().unwrap() = plan.as_ref().clone().installed_proof(&inventory);
    host.delivered.store(1, Ordering::SeqCst);
    let (operator, proof) = ready
        .install_inventory("u-requester", &target)
        .await
        .unwrap()
        .unwrap();
    let settle = |requester: &str| {
        ready.settle_inventory(requester, &target, &operator, &proof, || Ok::<_, ()>(()))
    };
    assert_eq!(settle("other"), None);
    assert_eq!(settle("u-requester"), Some(Ok(())));
    host.sessions.lock().unwrap().clear();
    assert_eq!(settle("u-requester"), None);
    assert_eq!(host.requested.load(Ordering::SeqCst), 0);
    assert!(provider.native.cards("u-requester").is_empty());
}

#[tokio::test]
async fn native_handoff_revoked_guided_delegation_blocks_verified_preflight() {
    use crate::approval::guided::coordinator::{Delegation, GrantError};
    use crate::gateway::security::store::{guided::tests as guided, UserRole};

    let (_dir, store) = guided::fixture();
    let context = guided::context(&store, "inventory");
    let owner = guided::actor(&store, "alice");
    let delegation = context.issue(&owner, Delegation::default()).unwrap();
    let (id, _) = guided::ready(&context, &store, delegation);
    let host = Arc::new(Host::default());
    *host.sessions.lock().unwrap() =
        vec![OperatorSession::new(request().binding, "session-1").unwrap()];
    let provider = provider(host).await;
    let ready = prepare_for(
        &provider,
        github_request(),
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(!ready.requires_release());
    let proof = ready.observe().await.unwrap();
    context.revoke(&owner, delegation).unwrap();
    let guard = store
        .try_shell_account_guard("alice", "alice", "alice", UserRole::Admin)
        .unwrap()
        .unwrap();
    let result =
        proof.publish_after(|| context.record_verified_preflight(id, &guard).map(|()| true));
    assert!(matches!(result, Err(GrantError::Unauthorized)));
    drop(guard);
    assert_eq!(provider.native.cards("u-requester")[0].status, "verifying");
    drop(proof);
    assert_eq!(provider.native.cards("u-requester")[0].status, "unknown");
    let facts: (i64, i64) = store.conn.lock().unwrap().query_row(
        "SELECT remaining, (SELECT count(*) FROM guided_events WHERE attempt=?1 AND kind='Resume')
         FROM guided_delegations WHERE id=?2",
        rusqlite::params![id.to_string(), delegation.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(facts, (1, 0));
}
