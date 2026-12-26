//! Select the platform service before issuing a private enrollment offer.
#[cfg(target_os = "windows")]
pub mod install;
#[cfg(target_os = "windows")]
pub use install::signed_host;
use aleph_desktop::shell_auth::{
    enrollment::{EnrollmentPurpose, NativeEnrollmentIntent},
    identity::IdentityError,
    native::{NativeCatalog, NativeLauncher, NativeService},
};
use std::sync::Arc;

pub fn catalog(
    scope: NativeEnrollmentIntent,
    launcher: Option<Arc<dyn NativeLauncher>>,
) -> Result<NativeCatalog, IdentityError> {
    let kind = service(&scope.clone().into_scope().2);
    NativeCatalog::new(scope, kind, launcher)
}

fn service(purpose: &EnrollmentPurpose) -> NativeService {
    match purpose {
        EnrollmentPurpose::Install => NativeService::Uac,
        EnrollmentPurpose::SshConnect { .. } => NativeService::SshAgent,
        EnrollmentPurpose::Login { .. } | EnrollmentPurpose::Unlock { .. } => {
            NativeService::WindowsCredentialManager
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_desktop::shell_auth::enrollment::BindingAction;
    #[test]
    fn shell_policy_native_denial_without_signed_service() {
        let scope = NativeEnrollmentIntent::new(
            BindingAction::Enroll,
            "admin".into(),
            "paired".into(),
            EnrollmentPurpose::Install,
        )
        .unwrap();
        assert!(matches!(
            catalog(scope, None),
            Err(IdentityError::PlatformUnavailable)
        ));
        assert_eq!(service(&EnrollmentPurpose::Install), NativeService::Uac);
        assert_eq!(
            service(&EnrollmentPurpose::Unlock {
                purpose: "sign".into()
            }),
            NativeService::WindowsCredentialManager
        );
    }
}
