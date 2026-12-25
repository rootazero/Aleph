use super::*;
use crate::shell_auth::{HostBinding, TargetLabel};
use std::sync::atomic::{AtomicBool, Ordering};

struct Catalog {
    target: NativeTarget,
    operator: OperatorSession,
    ambiguous: AtomicBool,
    queued_denial: AtomicBool,
}

#[async_trait::async_trait]
impl ShellAuthCapability for Catalog {
    fn targets(&self, _: &str) -> Vec<NativeTarget> {
        vec![self.target.clone()]
    }
    async fn observe(&self, _: &NativeTarget) -> Observation {
        Observation::Absent
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        Ok(vec![
            self.operator.clone();
            if self.ambiguous.load(Ordering::SeqCst) {
                2
            } else {
                1
            }
        ])
    }
    fn begin_consent(
        &self,
        _: &OperatorSession,
        _: &NativeRequest,
        _: ShellConsentIsolation,
        cancel: CancellationToken,
        _: CancellationToken,
    ) -> ConsentResponse {
        assert!(matches!(
            self.target.operation,
            NativeRequest::Install(_) | NativeRequest::Unlock { .. }
        ));
        let queued_denial = self.queued_denial.load(Ordering::SeqCst);
        Box::pin(async move {
            if queued_denial {
                tokio::task::yield_now().await;
                Err(NativeStatus::Denied)
            } else {
                cancel.cancelled().await;
                Err(NativeStatus::Unavailable)
            }
        })
    }
    fn try_with_operator(
        &self,
        _: &OperatorSession,
        _: &str,
        _: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        !self.ambiguous.load(Ordering::SeqCst) && release()
    }
}

fn fixture() -> (LocalShellHost, Arc<Catalog>, CancellationToken) {
    host_fixture(EnrollmentPurpose::Unlock {
        purpose: "sign".into(),
    })
}

fn host_fixture(purpose: EnrollmentPurpose) -> (LocalShellHost, Arc<Catalog>, CancellationToken) {
    let binding = HostBinding::new("local", "admin")
        .unwrap()
        .with_identity([1; 32], "account")
        .unwrap();
    let operator = OperatorSession::new(binding.clone(), "session").unwrap();
    let target = NativeTarget {
        operation: match &purpose {
            EnrollmentPurpose::Install => NativeRequest::Install(Box::new(
                crate::shell_auth::install::fixed::signed_plan(&binding, [1; 32], [2; 32], [3; 32])
                    .unwrap(),
            )),
            EnrollmentPurpose::SshConnect { host, account } => NativeRequest::SshConnect {
                host: TargetLabel::new(host).unwrap(),
                account: TargetLabel::new(account).unwrap(),
            },
            EnrollmentPurpose::Login { .. } => NativeRequest::GitHubLogin {
                host: TargetLabel::new("github.com").unwrap(),
                account: TargetLabel::new("alice").unwrap(),
                scopes: vec![TargetLabel::new("read:org").unwrap()],
                executable_digest: [1; 32],
                profile_digest: [2; 32],
            },
            _ => NativeRequest::Unlock {
                purpose: TargetLabel::new("sign").unwrap(),
            },
        },
        binding,
    };
    let catalog = Arc::new(Catalog {
        target,
        operator: operator.clone(),
        ambiguous: AtomicBool::new(false),
        queued_denial: AtomicBool::new(false),
    });
    let retired = CancellationToken::new();
    let host = LocalShellHost::default();
    let active = ActiveHost {
        operator,
        requester: "alice".into(),
        purpose,
        operations: catalog.clone(),
        retired: retired.clone(),
        current: Box::new(|| true),
        bound: Box::new(|| true),
    };
    assert!(host.active.set(active).is_ok());
    (host, catalog, retired)
}

#[tokio::test]
async fn shell_policy_host_binding() {
    let (host, catalog, _) = fixture();
    let eligible_targets = host.targets("alice").len();
    assert_eq!(eligible_targets, 1);
    assert!(host.targets("bob").is_empty());
    assert!(LocalShellHost::default().targets("alice").is_empty());
    let mut released = 0;
    assert!(!host.try_with_operator(
        &catalog.operator,
        "alice",
        &NativeRequest::Unlock {
            purpose: TargetLabel::new("other").unwrap()
        },
        &mut || {
            released += 1;
            true
        }
    ));
    catalog.ambiguous.store(true, Ordering::SeqCst);
    assert!(host.verified_sessions().await.is_err());
    assert!(host.targets("alice").is_empty());
    assert!(!host.try_with_operator(
        &catalog.operator,
        "alice",
        &catalog.target.operation,
        &mut || {
            released += 1;
            true
        }
    ));
    assert_eq!(released, 0);
}

#[test]
fn shell_policy_host_retirement() {
    let (host, catalog, retired) = fixture();
    retired.cancel();
    let mut released = 0;
    for host in [host, LocalShellHost::default()] {
        assert!(host.targets("alice").is_empty());
        assert!(!host.try_with_operator(
            &catalog.operator,
            "alice",
            &catalog.target.operation,
            &mut || {
                released += 1;
                true
            }
        ));
    }
    assert_eq!(released, 0);
}

#[tokio::test]
async fn guided_install_refusal_survives_host_retirement() {
    assert_refusal_survives_retirement(EnrollmentPurpose::Install).await;
}

#[tokio::test]
async fn guided_manual_refusal_survives_host_retirement() {
    assert_refusal_survives_retirement(EnrollmentPurpose::Unlock {
        purpose: "sign".into(),
    })
    .await;
}

enum Interruption {
    Host,
    Generation,
    Gateway,
}

async fn assert_refusal_survives_retirement(purpose: EnrollmentPurpose) {
    for source in [Interruption::Host, Interruption::Generation] {
        assert_consent_interruption(purpose.clone(), source, true).await;
    }
}

#[tokio::test]
async fn guided_retirement_preserves_unavailable_without_cancelling_gateway() {
    for source in [Interruption::Host, Interruption::Generation] {
        assert_consent_interruption(EnrollmentPurpose::Install, source, false).await;
    }
}

#[tokio::test]
async fn guided_gateway_cancellation_reaches_consent() {
    assert_consent_interruption(EnrollmentPurpose::Install, Interruption::Gateway, false).await;
}

async fn assert_consent_interruption(
    purpose: EnrollmentPurpose,
    source: Interruption,
    queued_denial: bool,
) {
    let (host, catalog, retired) = host_fixture(purpose);
    catalog.queued_denial.store(queued_denial, Ordering::SeqCst);
    let generation = CancellationToken::new();
    let cancel = CancellationToken::new();
    let response = host.begin_consent(
        &catalog.operator,
        &catalog.target.operation,
        Arc::new(Arc::new(tokio::sync::RwLock::new(())).write_owned().await),
        cancel.clone(),
        generation.clone(),
    );
    match source {
        Interruption::Gateway => cancel.cancel(),
        Interruption::Host => retired.cancel(),
        Interruption::Generation => generation.cancel(),
    }
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), response)
        .await
        .expect("consent operation should be cancelled");
    if queued_denial {
        assert!(matches!(result, Err(NativeStatus::Denied)));
    } else {
        assert!(matches!(result, Err(NativeStatus::Unavailable)));
    }
    assert_eq!(
        cancel.is_cancelled(),
        matches!(source, Interruption::Gateway)
    );
}

#[tokio::test]
async fn guided_independent_enrollments_and_revocation() {
    let hosts = ActiveHosts::default();
    let (install, _, first) = host_fixture(EnrollmentPurpose::Install);
    let (login, _, second) = host_fixture(EnrollmentPurpose::Login {
        host: "github.com".into(),
        account: "alice".into(),
        scopes: vec!["read:org".into()],
    });
    let (unlock, _, third) = fixture();
    for host in [install, login, unlock] {
        hosts.insert(host).unwrap();
    }
    assert_eq!(hosts.targets("alice").len(), 3);
    assert_eq!(hosts.verified_sessions().await.unwrap().len(), 1);
    assert!(hosts.targets("bob").is_empty());
    for target in hosts.targets("alice") {
        assert!(hosts
            .select(&target.binding, &target.operation, Some("alice"))
            .is_some());
        assert!(hosts
            .select(&target.binding, &target.operation, Some("bob"))
            .is_none());
    }
    let (replacement, _, new_install) = host_fixture(EnrollmentPurpose::Install);
    hosts.insert(replacement).unwrap();
    assert!(first.is_cancelled());
    assert_eq!(hosts.targets("alice").len(), 3);
    second.cancel();
    assert_eq!(hosts.targets("alice").len(), 2);
    new_install.cancel();
    assert!(matches!(
        hosts.targets("alice")[0].operation,
        NativeRequest::Unlock { .. }
    ));
    third.cancel();
    assert!(hosts.targets("alice").is_empty());
}

#[test]
fn guided_ssh_enrollment_is_exact_and_revocable() {
    let (host, _, retired) = host_fixture(EnrollmentPurpose::SshConnect {
        host: "127.0.0.1".into(),
        account: "Fixture".into(),
    });
    let targets = host.targets("alice");
    assert_eq!(targets.len(), 1);
    assert!(host.targets("bob").is_empty());
    let mut wrong = targets[0].clone();
    let NativeRequest::SshConnect { account, .. } = &mut wrong.operation else {
        panic!("expected an SSH target");
    };
    *account = TargetLabel::new("fixture").unwrap();
    assert!(!host.bound().unwrap().matches(&wrong));
    retired.cancel();
    assert!(host.targets("alice").is_empty());
}
