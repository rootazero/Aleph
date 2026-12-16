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
    assert_eq!(result, Err(NativeStatus::Denied));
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
        Err(NativeStatus::Denied)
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
    assert!(matches!(begin().await, Err(NativeStatus::Denied)));
    assert_eq!(
        (
            dialogs.load(Ordering::SeqCst),
            commits.load(Ordering::SeqCst)
        ),
        (1, 1)
    );
}
