use super::*;
use crate::shell_auth::{HostBinding, TargetLabel};
use std::sync::atomic::{AtomicUsize, Ordering};

fn fixture() -> (OperatorSession, NativeTarget) {
    let binding = HostBinding::new("local-1", "alice")
        .unwrap()
        .with_identity([1; 32], "account")
        .unwrap();
    let operator = OperatorSession::new(binding.clone(), "session").unwrap();
    (
        operator,
        NativeTarget {
            binding,
            operation: NativeRequest::Unlock {
                purpose: TargetLabel::new("git-sign").unwrap(),
            },
        },
    )
}

#[test]
fn shell_policy_native_denial() {
    let (operator, target) = fixture();
    let mut dialogs = 0;
    let mut commits = 0;
    let retired = CancellationToken::new();
    retired.cancel();
    let attempt = NativeAttempt::new(
        operator,
        target,
        "bob".into(),
        CancellationToken::new(),
        retired,
        CancellationToken::new(),
    );
    let result = attempt.start(|| {
        dialogs += 1;
        Ok(())
    });
    if result.is_ok() {
        commits += 1;
    }
    assert_eq!(result, Err(NativeStatus::Unavailable));
    assert_eq!((dialogs, commits), (0, 0));
}

#[test]
fn shell_policy_native_readback() {
    let (operator, target) = fixture();
    let attempt = NativeAttempt::new(
        operator.clone(),
        target.clone(),
        "bob".into(),
        CancellationToken::new(),
        CancellationToken::new(),
        CancellationToken::new(),
    );
    let (mut release, waiting) = attempt.rendezvous().unwrap();
    let worker = std::thread::spawn(move || {
        let grant = waiting.wait().unwrap();
        let purpose = TargetLabel::new("git-sign").unwrap();
        let wrong = TargetLabel::new("unrelated").unwrap();
        grant.use_protected_key(
            &ProtectedKeyAuthentication {
                operator: &operator,
                purpose: &purpose,
                reauthenticated_at: Instant::now(),
            },
            |effect| effect(),
            |_| true,
            || {
                Some(ProtectedKeyReadback {
                    operator: &operator,
                    purpose: &wrong,
                    used_at: Instant::now(),
                    plaintext_fallback: false,
                })
            },
        )
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !release.is_waiting() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(release.try_release_before(deadline));
    let verified = worker
        .join()
        .unwrap()
        .is_some_and(|proof| target.verifies(&proof));
    assert!(!verified);
}

#[test]
fn shell_policy_native_late_result() {
    let (operator, target) = fixture();
    let tries = AtomicUsize::new(0);
    let cancel = CancellationToken::new();
    let attempt = NativeAttempt::new(
        operator,
        target,
        "bob".into(),
        cancel.clone(),
        CancellationToken::new(),
        CancellationToken::new(),
    );
    assert_eq!(
        attempt.start(|| {
            tries.fetch_add(1, Ordering::SeqCst);
            cancel.cancel();
            Ok(())
        }),
        Err(NativeStatus::Unavailable)
    );
    assert!(attempt.rendezvous().is_err());
    let retries = tries.load(Ordering::SeqCst) - 1;
    assert_eq!(retries, 0);
}

struct TestKey {
    operator: OperatorSession,
    purpose: TargetLabel,
    commits: Arc<AtomicUsize>,
}
impl KeyService for TestKey {
    fn authenticate(&self) -> Option<ProtectedKeyAuthentication<'_>> {
        Some(ProtectedKeyAuthentication {
            operator: &self.operator,
            purpose: &self.purpose,
            reauthenticated_at: Instant::now(),
        })
    }
    fn use_configured_key(&self, purpose: &TargetLabel) -> bool {
        assert_eq!(purpose, &self.purpose);
        self.commits.fetch_add(1, Ordering::SeqCst) == 0
    }
    fn readback(&self) -> Option<ProtectedKeyReadback<'_>> {
        Some(ProtectedKeyReadback {
            operator: &self.operator,
            purpose: &self.purpose,
            used_at: Instant::now(),
            plaintext_fallback: false,
        })
    }
    fn with_live_authority(&self, effect: &mut dyn FnMut() -> bool) -> bool {
        effect()
    }
}

struct TestAction {
    operator: OperatorSession,
    operation: NativeRequest,
    dialogs: Arc<AtomicUsize>,
    commits: Arc<AtomicUsize>,
}
impl NativeAction for TestAction {
    fn resolve(&self) -> Result<NativeRequest, IdentityError> {
        Ok(self.operation.clone())
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator == &self.operator && operation == &self.operation && release()
    }
    fn observe(&self, _: &NativeTarget) -> NativeProbe<'_> {
        NativeProbe::Absent
    }
    fn begin(
        &self,
        attempt: &NativeAttempt,
        _: ShellConsentIsolation,
    ) -> Result<NativeWorker, NativeStatus> {
        self.dialogs.fetch_add(1, Ordering::SeqCst);
        let NativeRequest::Unlock { purpose } = &attempt.target.operation else {
            return Err(NativeStatus::Denied);
        };
        let key = TestKey {
            operator: self.operator.clone(),
            purpose: purpose.clone(),
            commits: self.commits.clone(),
        };
        Ok(NativeWorker::Protected(Box::new(move || {
            Ok(ProtectedUse::Key(Box::new(key)))
        })))
    }
}

#[tokio::test]
async fn shell_policy_native_verified_once_and_retired_before_prompt() {
    let (operator, target) = fixture();
    let dialogs = Arc::new(AtomicUsize::new(0));
    let commits = Arc::new(AtomicUsize::new(0));
    let retired = CancellationToken::new();
    let host = BoundAction {
        action: Arc::new(TestAction {
            operator: operator.clone(),
            operation: target.operation.clone(),
            dialogs: dialogs.clone(),
            commits: commits.clone(),
        }),
        operator: operator.clone(),
        requester: "bob".into(),
        target: target.clone(),
        retired: retired.clone(),
        pending: Mutex::new(None),
    };
    let isolation = Arc::new(Arc::new(tokio::sync::RwLock::new(())).write_owned().await);
    let begin = || {
        host.begin_consent(
            &operator,
            &target.operation,
            isolation.clone(),
            CancellationToken::new(),
            CancellationToken::new(),
        )
    };
    assert!(matches!(host.observe(&target).await, Observation::Absent));
    let mut release = tokio::time::timeout(Duration::from_secs(3), begin())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(commits.load(Ordering::SeqCst), 0);
    let deadline = Instant::now() + Duration::from_secs(3);
    assert!(release.try_release_before(deadline));
    assert!(!release.try_release_before(deadline));
    assert!(
        matches!(host.observe(&target).await,Observation::Present(proof) if target.verifies(&proof))
    );
    assert!(matches!(host.observe(&target).await, Observation::Absent));
    retired.cancel();
    assert!(matches!(begin().await, Err(NativeStatus::Unavailable)));
    assert_eq!(
        (
            dialogs.load(Ordering::SeqCst),
            commits.load(Ordering::SeqCst)
        ),
        (1, 1)
    );
}

#[test]
fn guided_manual_refusal_before_release_survives_disconnect() {
    let (operator, target) = fixture();
    let retired = CancellationToken::new();
    let attempt = NativeAttempt::new(
        operator,
        target,
        "bob".into(),
        CancellationToken::new(),
        retired.clone(),
        CancellationToken::new(),
    );
    let (ready, mut result) = oneshot::channel();
    let observation = attempt.run(
        NativeWorker::Protected(Box::new(move || {
            retired.cancel();
            Err(NativeStatus::Denied)
        })),
        ready,
    );
    assert!(matches!(observation, Observation::Unknown));
    assert!(matches!(result.try_recv(), Ok(Err(NativeStatus::Denied))));
    assert!(matches!(
        attempt.rendezvous(),
        Err(NativeStatus::Unavailable)
    ));
}

#[test]
fn guided_install_refusal() {
    use crate::shell_auth::install::fixed::{authentication, Authentication};
    let (operator, mut target) = fixture();
    let plan =
        crate::shell_auth::install::fixed::signed_plan(&target.binding, [1; 32], [2; 32], [3; 32])
            .unwrap();
    target.operation = NativeRequest::Install(Box::new(plan));
    let retired = CancellationToken::new();
    let attempt = NativeAttempt::new(
        operator,
        target,
        "bob".into(),
        CancellationToken::new(),
        CancellationToken::new(),
        retired.clone(),
    );
    let (ready, mut result) = oneshot::channel();
    let observation = attempt.run(
        NativeWorker::Installer(Box::new(move || {
            retired.cancel();
            Err(authentication(
                Authentication::Refused,
                retired.is_cancelled(),
            ))
        })),
        ready,
    );
    assert!(matches!(observation, Observation::Unknown));
    let status = result.try_recv().unwrap().err().unwrap();
    assert_eq!(status, NativeStatus::Denied);
    // The same retired session without an OS refusal cannot veto a later request.
    assert_eq!(attempt.start(|| Ok(())), Err(NativeStatus::Unavailable));
    assert_eq!(
        authentication(Authentication::Lost, false),
        NativeStatus::Unknown
    );
    assert_ne!(
        authentication(Authentication::Ready, true),
        NativeStatus::Verified
    );
}

#[test]
fn guided_install_inventory() {
    use crate::shell_auth::install::fixed::{inventory, settle, signed_plan, Transaction};
    let (operator, _) = fixture();
    let make = |root| signed_plan(operator.binding(), root, [2; 32], [3; 32]);
    assert!(make([0; 32]).is_none());
    let plan = make([1; 32]).unwrap();
    let mut actual = inventory(&plan, [3; 32]);
    assert_eq!(settle(&plan, Some(&actual)), NativeStatus::Verified);
    actual.packages[0].version = TargetLabel::new("wrong").unwrap();
    let wrong_version = settle(&plan, Some(&actual));
    assert_ne!(wrong_version, NativeStatus::Verified);
    assert_ne!(
        settle(&plan, Some(&inventory(&plan, [4; 32]))),
        NativeStatus::Verified
    );
    let mut tx = Transaction::new(plan.clone());
    assert!(!tx.take(&make([5; 32]).unwrap(), true));
    assert!(!tx.take(&plan, true));
    assert!(!Transaction::new(plan.clone()).take(&plan, false));
    let mut tx = Transaction::new(plan.clone());
    assert!(tx.take(&plan, true));
    assert!(!tx.take(&plan, true));
}

#[tokio::test]
async fn guided_refusal_survives_retirement_only_once() {
    let (operator, target) = fixture();
    let retired = CancellationToken::new();
    let attempt = NativeAttempt::new(
        operator,
        target,
        "bob".into(),
        CancellationToken::new(),
        retired.clone(),
        CancellationToken::new(),
    );
    let (mut release, _) = attempt.rendezvous().unwrap();
    let refusal = release.refusal_sender();
    let decision = release.take_refusal().unwrap();
    retired.cancel();
    assert!(!release.is_waiting());
    assert!(release.take_refusal().is_none());
    refusal.send(()).unwrap();
    assert!(decision.await.is_ok());
}
