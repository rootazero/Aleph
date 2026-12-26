//! Windows Hello gates one operator-approved, configuration-bound HTTPS read.
use super::*;
use crate::{
    platform::ShellConsentIsolation,
    shell_auth::{
        identity::{IdentityError, VerifiedLocalPeer},
        native::{
            NativeAction, NativeAttempt, NativeLauncher, NativeProbe, NativeService, NativeWorker,
            ProtectedUse,
        },
    },
};
use std::{sync::Arc, time::Duration};
use windows::{
    core::{factory, w, HSTRING},
    Security::Credentials::UI::{
        UserConsentVerificationResult as Verification, UserConsentVerifier,
        UserConsentVerifierAvailability,
    },
    Win32::{
        System::WinRT::{
            IUserConsentVerifierInterop, RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED,
        },
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP},
    },
};
use windows_future::{AsyncStatus, IAsyncOperation};

/// Implemented by Core for a single pinned target. Only the response reader
/// can attest the selected fields. No secret or response crosses this interface.
pub trait FixedKeyConsumer: Send + Sync {
    fn purpose(&self) -> &TargetLabel;
    fn current(&self) -> bool;
    fn approve_once(
        &self,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<(), NativeStatus>;
    fn send(
        &self,
        approval: FixedKeyApproval,
        deadline: Instant,
        current: &dyn Fn() -> bool,
    ) -> Option<Box<dyn FnOnce() -> bool>>;
}

struct Apartment;
impl Apartment {
    fn enter() -> Option<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.ok()?;
        Some(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

fn available() -> Option<bool> {
    let _apartment = Apartment::enter()?;
    let check = UserConsentVerifier::CheckAvailabilityAsync().ok()?;
    let until = Instant::now() + Duration::from_secs(3);
    while check.Status().ok()? == AsyncStatus::Started {
        if Instant::now() >= until {
            let _ = check.Cancel();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Some(check.GetResults().ok()? == UserConsentVerifierAvailability::Available)
}

fn authenticate(purpose: &TargetLabel, current: &dyn Fn() -> bool) -> Option<Verification> {
    let _apartment = Apartment::enter()?;
    let verifier: IUserConsentVerifierInterop = factory::<UserConsentVerifier, _>().ok()?;
    // Desktop WinRT requires an HWND owned by the calling process. Never borrow
    // the foreground window from a different process or an untrusted client.
    let owner = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Aleph"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }
    .ok()?;
    let result = (|| {
        if !current() {
            return None;
        }
        let message = HSTRING::from(format!("Aleph: GET {}", purpose.as_str()));
        let request: IAsyncOperation<Verification> =
            unsafe { verifier.RequestVerificationForWindowAsync(owner, &message) }.ok()?;
        while request.Status().ok()? == AsyncStatus::Started {
            if !current() {
                let _ = request.Cancel();
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        request.GetResults().ok()
    })();
    unsafe {
        let _ = DestroyWindow(owner);
    }
    result
}

#[derive(Clone)]
pub(crate) struct Registration {
    archive: [u8; 32],
    pub(crate) purpose: TargetLabel,
    consumer: Arc<dyn FixedKeyConsumer>,
}
impl Registration {
    pub(crate) fn discover(
        archive: [u8; 32],
        keys: Vec<Arc<dyn FixedKeyConsumer>>,
    ) -> Vec<Arc<Self>> {
        if keys.is_empty() || available() != Some(true) {
            return Vec::new();
        }
        keys.iter()
            .filter(|key| {
                keys.iter()
                    .filter(|other| other.purpose() == key.purpose())
                    .count()
                    == 1
            })
            .map(|key| {
                Arc::new(Self {
                    archive,
                    purpose: key.purpose().clone(),
                    consumer: key.clone(),
                })
            })
            .collect()
    }
    pub(crate) fn operation(&self) -> Option<NativeRequest> {
        (self.consumer.current() && self.consumer.purpose() == &self.purpose).then(|| {
            NativeRequest::Unlock {
                purpose: self.purpose.clone(),
            }
        })
    }
}
#[derive(Clone)]
struct Action {
    registration: Registration,
    operator: OperatorSession,
    peer: Arc<VerifiedLocalPeer>,
    retired: CancellationToken,
}
const UNAVAILABLE: IdentityError = IdentityError::PlatformUnavailable;
impl NativeLauncher for Registration {
    fn connect(
        &self,
        service: NativeService,
        peer: Arc<VerifiedLocalPeer>,
        operator: &OperatorSession,
        _: &str,
        retired: CancellationToken,
    ) -> Result<Arc<dyn NativeAction>, IdentityError> {
        if service != NativeService::WindowsCredentialManager
            || peer.archive_fingerprint() != self.archive
            || peer.session() != operator.session()
            || self.operation().is_none()
        {
            return Err(UNAVAILABLE);
        }
        Ok(Arc::new(Action {
            registration: self.clone(),
            operator: operator.clone(),
            peer,
            retired,
        }))
    }
}
impl NativeAction for Action {
    fn resolve(&self) -> Result<NativeRequest, IdentityError> {
        self.peer.revalidate()?;
        if self.retired.is_cancelled() {
            return Err(UNAVAILABLE);
        }
        self.registration.operation().ok_or(UNAVAILABLE)
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator == &self.operator && self.resolve().as_ref() == Ok(operation) && release()
    }
    fn observe(&self, target: &NativeTarget) -> NativeProbe<'_> {
        // A previous GET cannot satisfy a new invocation.
        if target.binding == *self.operator.binding()
            && self.resolve().as_ref() == Ok(&target.operation)
        {
            NativeProbe::Absent
        } else {
            NativeProbe::Unavailable
        }
    }
    fn begin(
        &self,
        attempt: &NativeAttempt,
        isolation: ShellConsentIsolation,
    ) -> Result<NativeWorker, NativeStatus> {
        if attempt.operator != self.operator
            || self.resolve().as_ref() != Ok(&attempt.target.operation)
        {
            return Err(NativeStatus::Unavailable);
        }
        let action = self.clone();
        let cancel = attempt.cancel.clone();
        let deadline = attempt.deadline;
        Ok(NativeWorker::Protected(Box::new(move || {
            let approval = approve(action.registration.consumer.as_ref(), &cancel, deadline)?;
            Ok(ProtectedUse::Fixed(ApprovedUse {
                action,
                _isolation: isolation,
                approval,
            }))
        })))
    }
}
/// Private construction prevents callers of the registered consumer from
/// invoking the HTTPS effect directly or reusing a previous approval.
pub struct FixedKeyApproval {
    purpose: TargetLabel,
    deadline: Instant,
}
impl FixedKeyApproval {
    pub fn permits(self, purpose: &TargetLabel) -> bool {
        self.purpose == *purpose && Instant::now() < self.deadline
    }
}
fn approve(
    key: &dyn FixedKeyConsumer,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<FixedKeyApproval, NativeStatus> {
    if !key.current() || cancel.is_cancelled() || deadline <= Instant::now() {
        return Err(NativeStatus::Unavailable);
    }
    let deadline = deadline.min(Instant::now() + Duration::from_secs(60));
    key.approve_once(cancel, deadline)?;
    Ok(FixedKeyApproval {
        purpose: key.purpose().clone(),
        deadline,
    })
}
pub struct ApprovedUse {
    action: Action,
    _isolation: ShellConsentIsolation,
    approval: FixedKeyApproval,
}
impl ApprovedUse {
    pub(in crate::shell_auth) fn commit(
        self,
        released: ReleasedProtectedOperation,
        attempt: &NativeAttempt,
        refusal: tokio::sync::oneshot::Sender<()>,
    ) -> Option<NativeProof> {
        let protection = released.protection.clone();
        let approval_deadline = self.approval.deadline;
        let current = || {
            Instant::now() < approval_deadline
                && protection.current()
                && attempt.current()
                && self.action.resolve().as_ref() == Ok(&attempt.target.operation)
        };
        let key = self.action.registration.consumer.as_ref();
        let verified = authenticate(key.purpose(), &current)?;
        if verified == Verification::Canceled {
            let _ = refusal.send(());
            return None;
        }
        finish(
            self.approval,
            key,
            released,
            &attempt.operator,
            verified,
            &current,
        )
    }
}
fn finish(
    approval: FixedKeyApproval,
    key: &dyn FixedKeyConsumer,
    released: ReleasedProtectedOperation,
    operator: &OperatorSession,
    verified: Verification,
    current: &dyn Fn() -> bool,
) -> Option<NativeProof> {
    if verified != Verification::Verified || !current() {
        return None;
    }
    let purpose = key.purpose();
    let deadline = released.protection.deadline.min(approval.deadline);
    let response = std::cell::RefCell::new(None);
    released.use_protected_key(
        &ProtectedKeyAuthentication {
            operator,
            purpose,
            reauthenticated_at: Instant::now(),
        },
        |effect| current() && effect(),
        |_| {
            let Some(reader) = key.send(approval, deadline, current) else {
                return false;
            };
            response.replace(Some(reader));
            true
        },
        || {
            let read = response.take()?;
            (current() && read() && current()).then(|| ProtectedKeyReadback {
                operator,
                purpose,
                used_at: Instant::now(),
                plaintext_fallback: false,
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_auth::HostBinding;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Key {
        purpose: TargetLabel,
        approvals: AtomicUsize,
        sends: AtomicUsize,
        response: bool,
    }
    impl FixedKeyConsumer for Key {
        fn purpose(&self) -> &TargetLabel {
            &self.purpose
        }
        fn current(&self) -> bool {
            true
        }
        fn approve_once(&self, _: &CancellationToken, _: Instant) -> Result<(), NativeStatus> {
            if self.approvals.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err(NativeStatus::Denied)
            }
        }
        fn send(
            &self,
            approval: FixedKeyApproval,
            _: Instant,
            _: &dyn Fn() -> bool,
        ) -> Option<Box<dyn FnOnce() -> bool>> {
            assert!(approval.permits(self.purpose()));
            self.sends.fetch_add(1, Ordering::SeqCst);
            let response = self.response;
            Some(Box::new(move || response))
        }
    }
    #[test]
    fn guided_fixed_use_requires_each_approval_authentication_and_readback() {
        for (verification, response, expected) in [
            (Verification::Verified, true, true),
            (Verification::Verified, false, false),
            (Verification::Canceled, true, false),
        ] {
            let key = Key {
                purpose: TargetLabel::new("synthetic").unwrap(),
                approvals: AtomicUsize::new(0),
                sends: AtomicUsize::new(0),
                response,
            };
            let binding = HostBinding::new("local", "admin")
                .unwrap()
                .with_identity([1; 32], "account")
                .unwrap();
            let operator = OperatorSession::new(binding.clone(), "session").unwrap();
            let target = NativeTarget {
                binding,
                operation: NativeRequest::Unlock {
                    purpose: key.purpose.clone(),
                },
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            let cancel = CancellationToken::new();
            let approval = approve(&key, &cancel, deadline).unwrap();
            let (mut release, waiting) = target
                .protected_rendezvous(
                    &operator,
                    deadline,
                    cancel.clone(),
                    CancellationToken::new(),
                )
                .unwrap();
            let worker = std::thread::spawn(move || waiting.wait().unwrap());
            while !release.is_waiting() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert!(release.try_release_before(deadline));
            let proof = finish(
                approval,
                &key,
                worker.join().unwrap(),
                &operator,
                verification,
                &|| true,
            );
            assert_eq!(proof.is_some_and(|proof| target.verifies(&proof)), expected);
            assert!(matches!(
                approve(&key, &cancel, deadline),
                Err(NativeStatus::Denied)
            ));
            assert_eq!(key.approvals.load(Ordering::SeqCst), 2);
            assert_eq!(
                key.sends.load(Ordering::SeqCst),
                usize::from(verification == Verification::Verified)
            );
        }
    }
}
