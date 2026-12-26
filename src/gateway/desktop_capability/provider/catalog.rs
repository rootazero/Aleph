//! Built once by the trusted launcher. Each lookup reads the current provider targets.
use aleph_desktop::{
    platform::{ConsentResponse, EnrollmentSurface, ShellAuthCapability, ShellConsentIsolation},
    shell_auth::{NativeRequest, NativeStatus, NativeTarget, Observation, OperatorSession},
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

type Provider = Arc<dyn ShellAuthCapability>;

/// Providers share one authenticated host session and enrollment surface.
pub struct ShellCatalog {
    authority: Provider,
    install: Option<Provider>,
    login: Option<Provider>,
    unlock: Option<Provider>,
    ssh: Option<Provider>,
}

impl ShellCatalog {
    pub fn register(
        authority: Provider,
        install: Option<Provider>,
        login: Option<Provider>,
        unlock: Option<Provider>,
        ssh: Option<Provider>,
    ) -> Option<Provider> {
        if install.is_none() && login.is_none() && unlock.is_none() && ssh.is_none() {
            return None;
        }
        Some(Arc::new(Self {
            authority,
            install,
            login,
            unlock,
            ssh,
        }))
    }
    pub fn from_private_host(host: Provider) -> Provider {
        Self::register(
            host.clone(),
            Some(host.clone()),
            Some(host.clone()),
            Some(host),
            None,
        )
        .expect("private host provides the catalog")
    }
    fn provider(&self, operation: &NativeRequest) -> Option<&Provider> {
        match operation {
            NativeRequest::Install(_) => self.install.as_ref(),
            NativeRequest::GitHubLogin { .. } => self.login.as_ref(),
            NativeRequest::SshConnect { .. } => self.ssh.as_ref(),
            NativeRequest::Unlock { .. } => self.unlock.as_ref(),
        }
    }
}

#[async_trait::async_trait]
impl ShellAuthCapability for ShellCatalog {
    fn install_host(&self) -> Option<&aleph_desktop::shell_auth::install::fixed::InstallHost> {
        self.install
            .as_ref()
            .or(self.login.as_ref())
            .or(self.unlock.as_ref())
            .or(self.ssh.as_ref())?
            .install_host()
    }

    fn targets(&self, requester: &str) -> Vec<NativeTarget> {
        let mut targets = Vec::new();
        let mut seen: Vec<&Provider> = Vec::new();
        for provider in [&self.install, &self.login, &self.unlock, &self.ssh]
            .into_iter()
            .flatten()
        {
            if seen.iter().any(|p| Arc::ptr_eq(p, provider)) {
                continue;
            }
            seen.push(provider);
            for target in provider.targets(requester) {
                if self
                    .provider(&target.operation)
                    .is_some_and(|p| Arc::ptr_eq(p, provider))
                    && target.valid()
                    && target.approval_summary().is_some()
                {
                    targets.push(target);
                }
            }
        }
        targets
    }
    async fn observe(&self, target: &NativeTarget) -> Observation {
        match self.provider(&target.operation) {
            Some(host) => host.observe(target).await,
            None => Observation::Unknown,
        }
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        self.authority.verified_sessions().await
    }
    fn begin_consent(
        &self,
        operator: &OperatorSession,
        request: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        generation_retired: CancellationToken,
    ) -> ConsentResponse {
        match self.provider(request) {
            Some(host) => {
                host.begin_consent(operator, request, isolation, cancel, generation_retired)
            }
            None => Box::pin(async { Err(NativeStatus::Unavailable) }),
        }
    }
    fn protect_enrollment(
        &self,
        operator: &OperatorSession,
        connection: &str,
        surface: Arc<EnrollmentSurface>,
    ) -> Result<(), NativeStatus> {
        self.authority
            .protect_enrollment(operator, connection, surface)
    }
    fn try_with_management_session(
        &self,
        operator: &OperatorSession,
        commit: &mut dyn FnMut() -> bool,
    ) -> bool {
        self.authority.try_with_management_session(operator, commit)
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        self.provider(operation)
            .is_some_and(|host| host.try_with_operator(operator, requester, operation, release))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_desktop::shell_auth::{HostBinding, TargetLabel};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct Fixture(AtomicBool);
    #[async_trait::async_trait]
    impl ShellAuthCapability for Fixture {
        fn targets(&self, requester: &str) -> Vec<NativeTarget> {
            if requester != "alice" || !self.0.load(Ordering::Acquire) {
                return vec![];
            }
            vec![NativeTarget {
                binding: HostBinding::new("desktop", "operator")
                    .unwrap()
                    .with_identity([1; 32], "account")
                    .unwrap(),
                operation: NativeRequest::Unlock {
                    purpose: TargetLabel::new("signing-key").unwrap(),
                },
            }]
        }
        async fn observe(&self, _: &NativeTarget) -> Observation {
            Observation::Unknown
        }
        async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
            Ok(vec![])
        }
        fn begin_consent(
            &self,
            _: &OperatorSession,
            _: &NativeRequest,
            _: ShellConsentIsolation,
            _: CancellationToken,
            _: CancellationToken,
        ) -> ConsentResponse {
            panic!("discovery must not launch")
        }
        fn try_with_operator(
            &self,
            _: &OperatorSession,
            _: &str,
            _: &NativeRequest,
            _: &mut dyn FnMut() -> bool,
        ) -> bool {
            false
        }
    }
    #[test]
    fn shell_guided_catalog_rediscovers_only_registered_targets() {
        let host = Arc::new(Fixture::default());
        assert!(ShellCatalog::register(host.clone(), None, None, None, None).is_none());
        let catalog =
            ShellCatalog::register(host.clone(), None, None, Some(host.clone()), None).unwrap();
        let wrong =
            ShellCatalog::register(host.clone(), Some(host.clone()), None, None, None).unwrap();
        assert!(catalog.targets("alice").is_empty());
        host.0.store(true, Ordering::Release);
        assert_eq!(catalog.targets("alice").len(), 1);
        assert!(wrong.targets("alice").is_empty());
        assert!(catalog.targets("bob").is_empty());
        assert_eq!(
            ShellCatalog::from_private_host(host.clone())
                .targets("alice")
                .len(),
            1
        );
        host.0.store(false, Ordering::Release);
        assert!(catalog.targets("alice").is_empty());
    }
}
