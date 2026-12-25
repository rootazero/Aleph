//! Enrollment previews cannot execute. Only a committed binding installs a live host.
use super::*;
#[cfg(windows)]
use crate::shell_auth::protected_use::fixed::{FixedKeyConsumer, Registration};
use crate::{
    platform::{ConsentResponse, EnrollmentSurface, ShellAuthCapability},
    shell_auth::{
        enrollment::{
            host::ActiveHosts, EnrollmentChannel, EnrollmentPurpose, LocalShellHost,
            NativeEnrollmentIntent, RestrictedShellCatalog,
        },
        native::NativeCatalog,
        Observation,
    },
};
use std::sync::Mutex;
type Provider = Arc<dyn ShellAuthCapability>;
pub struct InstallHost {
    archive: [u8; 32],
    launcher: Option<Arc<Launcher>>,
    #[cfg(windows)]
    ssh: Option<Arc<crate::shell_auth::ssh::Registration>>,
    #[cfg(windows)]
    login: Option<Arc<crate::shell_auth::github::windows::Registration>>,
    #[cfg(windows)]
    keys: Vec<Arc<Registration>>,
    active: ActiveHosts,
}
impl InstallHost {
    pub fn discover(platform: Arc<dyn Platform>, service: NativeService) -> Option<Arc<Self>> {
        Self::discover_with_keys(
            platform,
            service,
            #[cfg(windows)]
            Vec::new(),
        )
    }
    pub fn discover_with_keys(
        platform: Arc<dyn Platform>,
        service: NativeService,
        #[cfg(windows)] keys: Vec<Arc<dyn FixedKeyConsumer>>,
    ) -> Option<Arc<Self>> {
        let launcher = platform
            .available()
            .then(|| Package::discover().ok())
            .flatten()
            .map(|package| {
                Arc::new(Launcher {
                    platform,
                    service,
                    package: Arc::new(package),
                })
            });
        let archive = match &launcher {
            Some(launcher) => launcher.package.release.archive_fingerprint(),
            #[cfg(windows)]
            None if !crate::shell_auth::identity::elevated().ok()? => {
                VerifiedRelease::from_windows_installation(PeerRole::Core)
                    .ok()?
                    .archive_fingerprint()
            }
            None => return None,
        };
        #[cfg(windows)]
        let login =
            crate::shell_auth::github::windows::Registration::discover(archive).map(Arc::new);
        let host = Self {
            archive,
            launcher,
            #[cfg(windows)]
            login,
            #[cfg(windows)]
            ssh: crate::shell_auth::ssh::Registration::discover(archive).map(Arc::new),
            #[cfg(windows)]
            keys: Registration::discover(archive, keys),
            active: ActiveHosts::default(),
        };
        (host.has_ssh() || host.has_install() || host.has_login() || host.has_unlock())
            .then(|| Arc::new(host))
    }
    pub fn has_ssh(&self) -> bool {
        #[cfg(windows)]
        return self.ssh.is_some();
        #[cfg(not(windows))]
        false
    }
    pub fn has_unlock(&self) -> bool {
        #[cfg(windows)]
        return !self.keys.is_empty();
        #[cfg(not(windows))]
        false
    }
    pub fn has_install(&self) -> bool {
        self.launcher.is_some()
    }
    pub fn has_login(&self) -> bool {
        #[cfg(windows)]
        return self.login.is_some();
        #[cfg(not(windows))]
        false
    }
    pub fn preview(
        &self,
        channel: &EnrollmentChannel,
        operator: OperatorSession,
    ) -> Result<Provider, IdentityError> {
        let peer = channel.peer().clone();
        peer.enrollment_lifetime()?;
        if peer.archive_fingerprint() != self.archive || operator.session() != peer.session() {
            return Err(INVALID);
        }
        let mut operations = Vec::new();
        if let Some(launcher) = self.launcher.as_ref().filter(|l| l.platform.available()) {
            if let Some(plan) = launcher.package.plan(operator.binding()) {
                operations.push(NativeRequest::Install(Box::new(plan)));
            }
        }
        #[cfg(windows)]
        if let Some(ssh) = &self.ssh {
            operations.push(ssh.operation.clone())
        }
        #[cfg(windows)]
        if let Some(login) = &self.login {
            operations.push(login.operation.clone())
        }
        #[cfg(windows)]
        operations.extend(self.keys.iter().filter_map(|key| key.operation()));
        if operations.is_empty() {
            return Err(INVALID);
        }
        Ok(Arc::new(Preview {
            peer,
            operator,
            operations,
            surface: Mutex::new(None),
        }))
    }
    pub fn activate(
        &self,
        channel: EnrollmentChannel,
        intent: NativeEnrollmentIntent,
        operator: OperatorSession,
        bound: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<(), IdentityError> {
        let peer = channel.peer().clone();
        let retired = peer.enrollment_lifetime()?;
        let (service, launcher): (NativeService, Arc<dyn NativeLauncher>) =
            match intent.clone().into_scope().2 {
                EnrollmentPurpose::Install => {
                    let launcher = self.launcher.clone().ok_or(INVALID)?;
                    (launcher.service, launcher)
                }
                #[cfg(windows)]
                EnrollmentPurpose::SshConnect { .. } => {
                    (NativeService::SshAgent, self.ssh.clone().ok_or(INVALID)?)
                }
                #[cfg(windows)]
                EnrollmentPurpose::Login { .. } => (
                    NativeService::WindowsCredentialManager,
                    self.login.clone().ok_or(INVALID)?,
                ),
                #[cfg(windows)]
                EnrollmentPurpose::Unlock { purpose } => (
                    NativeService::WindowsCredentialManager,
                    self.keys
                        .iter()
                        .find(|key| key.purpose.as_str() == purpose)
                        .cloned()
                        .ok_or(INVALID)?,
                ),
                #[cfg(not(windows))]
                _ => return Err(INVALID),
            };
        let catalog = NativeCatalog::new(intent.clone(), service, Some(launcher))?;
        let operations = catalog.connect(
            peer,
            &operator,
            &intent.clone().into_scope().1,
            retired.clone(),
        )?;
        let host = LocalShellHost::default();
        host.activate(&channel, intent, operator, operations, retired, bound)?;
        self.active.register(host, channel)
    }
}
#[async_trait::async_trait]
impl ShellAuthCapability for InstallHost {
    fn install_host(&self) -> Option<&InstallHost> {
        Some(self)
    }
    fn targets(&self, requester: &str) -> Vec<NativeTarget> {
        self.active.targets(requester)
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        self.active.verified_sessions().await
    }
    async fn observe(&self, target: &NativeTarget) -> Observation {
        match self.active.select(&target.binding, &target.operation, None) {
            Some(h) => h.observe(target).await,
            None => Observation::Unknown,
        }
    }
    fn begin_consent(
        &self,
        operator: &OperatorSession,
        request: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        generation: CancellationToken,
    ) -> ConsentResponse {
        match self.active.select(operator.binding(), request, None) {
            Some(h) => h.begin_consent(operator, request, isolation, cancel, generation),
            None => Box::pin(async { Err(NativeStatus::Unavailable) }),
        }
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        self.active
            .select(operator.binding(), operation, Some(requester))
            .is_some_and(|h| h.try_with_operator(operator, requester, operation, release))
    }
}
struct Preview {
    peer: Arc<VerifiedLocalPeer>,
    operator: OperatorSession,
    operations: Vec<NativeRequest>,
    surface: Mutex<Option<Arc<EnrollmentSurface>>>,
}
#[async_trait::async_trait]
impl ShellAuthCapability for Preview {
    fn targets(&self, _: &str) -> Vec<NativeTarget> {
        if self.peer.revalidate().is_err() {
            return vec![];
        }
        self.operations
            .iter()
            .cloned()
            .map(|operation| NativeTarget {
                binding: self.operator.binding().clone(),
                operation,
            })
            .collect()
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        self.peer
            .revalidate()
            .map_err(|_| NativeStatus::Unavailable)?;
        Ok(vec![self.operator.clone()])
    }
    async fn observe(&self, _: &NativeTarget) -> Observation {
        Observation::Unknown
    }
    fn begin_consent(
        &self,
        _: &OperatorSession,
        _: &NativeRequest,
        _: ShellConsentIsolation,
        _: CancellationToken,
        _: CancellationToken,
    ) -> ConsentResponse {
        Box::pin(async { Err(NativeStatus::Unavailable) })
    }
    fn protect_enrollment(
        &self,
        operator: &OperatorSession,
        connection: &str,
        surface: Arc<EnrollmentSurface>,
    ) -> Result<(), NativeStatus> {
        if operator != &self.operator
            || connection != self.peer.connection()
            || self.peer.revalidate().is_err()
        {
            return Err(NativeStatus::Denied);
        }
        *self.surface.lock().map_err(|_| NativeStatus::Unavailable)? = Some(surface);
        Ok(())
    }
    fn try_with_management_session(
        &self,
        operator: &OperatorSession,
        commit: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator == &self.operator && self.peer.revalidate().is_ok() && commit()
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        _: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        self.operations.contains(operation) && self.try_with_management_session(operator, release)
    }
}
