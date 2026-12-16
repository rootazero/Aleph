use super::*;
use crate::shell_auth::{HostBinding, TargetLabel};
use std::sync::atomic::{AtomicBool, Ordering};

struct Catalog {
    target: NativeTarget,
    operator: OperatorSession,
    ambiguous: AtomicBool,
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
        _: CancellationToken,
        _: CancellationToken,
    ) -> ConsentResponse {
        panic!("no native prompts during discovery")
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
    let binding = HostBinding::new("local", "admin")
        .unwrap()
        .with_identity([1; 32], "account")
        .unwrap();
    let operator = OperatorSession::new(binding.clone(), "session").unwrap();
    let target = NativeTarget {
        binding,
        operation: NativeRequest::Unlock {
            purpose: TargetLabel::new("sign").unwrap(),
        },
    };
    let catalog = Arc::new(Catalog {
        target,
        operator: operator.clone(),
        ambiguous: AtomicBool::new(false),
    });
    let retired = CancellationToken::new();
    let host = LocalShellHost::default();
    let active = ActiveHost {
        operator,
        requester: "alice".into(),
        purpose: EnrollmentPurpose::Unlock {
            purpose: "sign".into(),
        },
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
