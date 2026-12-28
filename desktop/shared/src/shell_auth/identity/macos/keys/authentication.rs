use super::{IdentityError, INVALID};
use crate::shell_auth::enrollment::{BindingAction, EnrollmentChallenge, EnrollmentPurpose};
use core_foundation::base::CFTypeRef;
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::NSString;

#[cfg(feature = "local-shell-auth")]
fn host_locale() -> aleph_i18n::Locale {
    let locale = objc2_foundation::NSLocale::currentLocale();
    aleph_i18n::Locale::resolve(&locale.localeIdentifier().to_string())
}
use std::time::{Duration, Instant};

#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

pub(super) struct Authentication(Retained<AnyObject>);

// SAFETY: The scoped watcher only invokes LAContext.invalidate, which cancels
// an evaluation in progress on the signing thread. It joins before release.
unsafe impl Sync for Authentication {}

impl Authentication {
    pub(super) fn as_ptr(&self) -> CFTypeRef {
        Retained::as_ptr(&self.0).cast()
    }

    fn new(challenge: &EnrollmentChallenge) -> Result<Self, IdentityError> {
        let action = match challenge.operation {
            BindingAction::Enroll => "enroll operator".to_owned(),
            BindingAction::Inspect => "inspect the binding of operator".to_owned(),
            BindingAction::Revoke { binding_generation } => {
                format!("revoke binding {binding_generation} of operator")
            }
        };
        let purpose = match &challenge.purpose {
            EnrollmentPurpose::Install => "Installation".to_owned(),
            EnrollmentPurpose::Unlock { purpose } => format!("Credential {purpose}"),
            EnrollmentPurpose::SshConnect { .. } => return Err(IdentityError::PlatformUnavailable),
            EnrollmentPurpose::Login {
                host,
                account,
                scopes,
            } => format!("{host}/{account} ({})", scopes.join(", ")),
        };
        Self::with_reason(&format!(
            "{action} {} for requester {} · {purpose}",
            challenge.operator, challenge.requester
        ))
    }

    fn with_reason(reason: &str) -> Result<Self, IdentityError> {
        let object: Option<Retained<AnyObject>> = unsafe { msg_send![class!(LAContext), new] };
        let context = Self(object.ok_or(INVALID)?);
        let reason = NSString::from_str(reason);
        unsafe {
            let _: () = msg_send![&*context.0, setLocalizedReason: &*reason];
        }
        Ok(context)
    }

    #[cfg(feature = "local-shell-auth")]
    pub(super) fn local(interactive: bool) -> Result<Self, IdentityError> {
        let auth =
            Self::with_reason(&aleph_i18n::native::verify(host_locale()))?;
        if !interactive {
            auth.suppress_ui();
        }
        Ok(auth)
    }

    #[cfg(feature = "local-shell-auth")]
    pub(super) fn suppress_ui(&self) {
        unsafe {
            let _: () = msg_send![&*self.0, setInteractionNotAllowed: true];
        }
    }

    #[cfg(feature = "local-shell-auth")]
    pub(super) fn reauthenticate(
        deadline: Instant,
        current: impl Fn() -> bool + Sync,
        interactive: bool,
    ) -> Result<Instant, IdentityError> {
        use objc2::runtime::Bool;
        use objc2_foundation::NSError;
        let context = Self::local(interactive)?;
        context.watch(deadline, current, |auth| {
            let (done, result)=std::sync::mpsc::channel();
            let reply=block2::RcBlock::new(move |success:Bool,_error:*mut NSError| {
                let _=done.send(success.as_bool().then(Instant::now));
            });
            let reason=NSString::from_str(&aleph_i18n::native::sign(host_locale()));
            // LAPolicyDeviceOwnerAuthentication. Always use a new context after release.
            unsafe {let _: ()=msg_send![&*auth.0, evaluatePolicy:2isize, localizedReason:&*reason, reply:&*reply];}
            result.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok().flatten().ok_or(INVALID)
        })
    }

    fn invalidate(&self) {
        unsafe {
            let _: () = msg_send![&*self.0, invalidate];
        }
    }

    pub(super) fn run<T>(
        challenge: &EnrollmentChallenge,
        deadline: Instant,
        current: impl Fn() -> bool + Sync,
        sign: impl FnOnce(&Self) -> Result<T, IdentityError>,
    ) -> Result<T, IdentityError> {
        Self::new(challenge)?.watch(deadline, current, sign)
    }

    pub(super) fn watch<T>(
        &self,
        deadline: Instant,
        current: impl Fn() -> bool + Sync,
        sign: impl FnOnce(&Self) -> Result<T, IdentityError>,
    ) -> Result<T, IdentityError> {
        if Instant::now() >= deadline || !current() {
            return Err(IdentityError::Retired);
        }
        std::thread::scope(|scope| {
            let (done, stop) = std::sync::mpsc::channel::<()>();
            let auth = self;
            let current = &current;
            let watcher = std::thread::Builder::new()
                .name("shell-auth-cancel".into())
                .spawn_scoped(scope, move || loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() || !current() {
                        auth.invalidate();
                        return false;
                    }
                    if !matches!(
                        stop.recv_timeout(left.min(Duration::from_millis(50))),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return true;
                    }
                })
                .map_err(|_| INVALID)?;
            let result = sign(auth);
            drop(done);
            if !watcher.join().unwrap_or(false) || Instant::now() >= deadline || !current() {
                return Err(IdentityError::Retired);
            }
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSError;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    fn challenge() -> EnrollmentChallenge {
        EnrollmentChallenge {
            operation: BindingAction::Enroll,
            nonce: [1; 32],
            installation: [2; 32],
            generation: 4,
            operator: "alice".into(),
            requester: "bob".into(),
            os_account: "local-user".into(),
            session: "private-session".into(),
            connection: "private-connection".into(),
            purpose: EnrollmentPurpose::Install,
        }
    }

    #[test]
    fn macos_authentication_identifies_the_selected_binding() {
        let mut selection = challenge();
        for (operation, purpose, expected) in [
            (
                BindingAction::Enroll,
                EnrollmentPurpose::Install,
                "enroll operator alice for requester bob · Installation",
            ),
            (
                BindingAction::Inspect,
                EnrollmentPurpose::Unlock {
                    purpose: "build".into(),
                },
                "inspect the binding of operator alice for requester bob · Credential build",
            ),
            (
                BindingAction::Revoke {
                    binding_generation: 17.try_into().unwrap(),
                },
                EnrollmentPurpose::Login {
                    host: "github.com".into(),
                    account: "octo".into(),
                    scopes: vec!["read:user".into(), "repo".into()],
                },
                "revoke binding 17 of operator alice for requester bob · github.com/octo (read:user, repo)",
            ),
        ] {
            selection.operation = operation;
            selection.purpose = purpose;
            assert!(selection.signing_bytes().is_some());
            let context = Authentication::new(&selection).unwrap();
            let reason: Option<Retained<NSString>> =
                unsafe { msg_send![&*context.0, localizedReason] };
            assert_eq!(reason.map(|s| s.to_string()).as_deref(), Some(expected));
        }
    }

    #[test]
    fn macos_cancellation_invalidates_the_active_authentication_context() {
        let live = AtomicBool::new(true);
        let end = Instant::now() + Duration::from_secs(2);
        let result = Authentication::run(
            &challenge(),
            end,
            || live.load(Ordering::Acquire),
            |context| {
                unsafe {
                    let _: () = msg_send![&*context.0, setInteractionNotAllowed: true];
                }
                live.store(false, Ordering::Release);
                loop {
                    let mut error: *mut NSError = std::ptr::null_mut();
                    let available: bool = unsafe {
                        msg_send![&*context.0, canEvaluatePolicy: 2isize, error: &mut error]
                    };
                    if !available && !error.is_null() && unsafe { (*error).code() } == -10 {
                        break;
                    }
                    assert!(
                        Instant::now() < end,
                        "macOS context remained valid after cancellation"
                    );
                    std::thread::sleep(Duration::from_millis(15));
                }
                Ok(())
            },
        );
        assert_eq!(result, Err(IdentityError::Retired));
    }
}
