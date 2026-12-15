//! Explicit local development only. The enrolled key never leaves its worker.
use super::super::{desktop, SessionGetInfo};
use super::*;
use crate::platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation};
use crate::shell_auth::{
    enrollment::{BindingAction, EnrollmentChallenge, EnrollmentPurpose, ENROLLMENT_TIMEOUT},
    identity::{format_label, release::sha256, verify_enrollment_signature},
    HostBinding, NativeProof, NativeRequest, NativeStatus, NativeTarget, Observation,
    OperatorSession, ProtectedKeyAuthentication, ProtectedKeyReadback, TargetLabel,
};
use ring::rand::{SecureRandom, SystemRandom};
use std::time::Instant;
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const PURPOSE: &str = "aleph.local-key-proof";

fn console() -> Result<(String, String), IdentityError> {
    let uid = unsafe { libc::getuid() };
    let (mut audit, mut attributes) = (0, 0);
    if uid == 0
        || uid != unsafe { libc::geteuid() }
        || unsafe { SessionGetInfo(u32::MAX, &mut audit, &mut attributes) } != 0
        || audit == 0
    {
        return Err(IdentityError::DesktopUnavailable);
    }
    let (account, session) = desktop(uid, audit)?;
    Ok((
        format_label("account", account),
        format_label("session", session),
    ))
}

fn nonce() -> Result<[u8; 32], IdentityError> {
    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| INVALID)?;
    Ok(bytes)
}

#[derive(Clone)]
struct Scope {
    operator: OperatorSession,
    target: NativeTarget,
    deadline: Instant,
    retired: CancellationToken,
}

impl Scope {
    fn current(&self) -> bool {
        !self.retired.is_cancelled()
            && Instant::now() < self.deadline
            && console().is_ok_and(|(account, session)| {
                session == self.operator.session() && account == self.operator.binding().operator()
            })
    }
}

struct Start {
    cancel: CancellationToken,
    retired: CancellationToken,
    isolation: ShellConsentIsolation,
    response: oneshot::Sender<crate::shell_auth::NativeRelease>,
}

/// A single console login using a new, non-persistent Secure Enclave key.
/// No Gateway identity or release trust is produced by this capability.
pub struct LocalKeyConsent {
    scope: Scope,
    start: Mutex<Option<oneshot::Sender<Start>>>,
    result: Mutex<Option<tokio::task::JoinHandle<Option<NativeProof>>>>,
}

impl Drop for LocalKeyConsent {
    fn drop(&mut self) {
        self.scope.retired.cancel();
    }
}

impl LocalKeyConsent {
    pub async fn enroll(
        interactive: bool,
        isolation: ShellConsentIsolation,
        retired: CancellationToken,
        workers: &TaskTracker,
    ) -> Result<Self, IdentityError> {
        let deadline = Instant::now() + ENROLLMENT_TIMEOUT;
        let (publish, bound) = oneshot::channel();
        let retired = retired.child_token();
        let guard = retired.clone().drop_guard();
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| INVALID)?;
        let worker = workers.spawn_blocking(move || {
            let init = || {
                if retired.is_cancelled() || Instant::now() >= deadline {
                    return Err(IdentityError::Retired);
                }
                let (account, session) = console()?;
                let auth = Authentication::local(interactive)?;
                let key = auth.watch(deadline, || !retired.is_cancelled(), ephemeral)?;
                let public = public_key(&key)?;
                let installation = sha256(&public);
                let binding = HostBinding::new("localhost", &account)
                    .and_then(|b| b.with_identity(installation, &account))
                    .ok_or(INVALID)?;
                let operator = OperatorSession::new(binding.clone(), &session).ok_or(INVALID)?;
                let target = NativeTarget {
                    binding,
                    operation: NativeRequest::Unlock {
                        purpose: TargetLabel::new(PURPOSE).ok_or(INVALID)?,
                    },
                };
                let scope = Scope {
                    operator,
                    target,
                    deadline,
                    retired,
                };
                let challenge = EnrollmentChallenge {
                    operation: BindingAction::Enroll,
                    nonce: nonce()?,
                    installation,
                    generation: 1,
                    operator: account.clone(),
                    requester: account.clone(),
                    os_account: account,
                    session,
                    connection: format_label("local", nonce()?),
                    purpose: EnrollmentPurpose::Unlock {
                        purpose: PURPOSE.into(),
                    },
                };
                let message = challenge.signing_bytes().ok_or(INVALID)?;
                let sig = auth.watch(
                    deadline,
                    || scope.current(),
                    |ctx| {
                        let sig = sign_message(&key, &message)?;
                        ctx.suppress_ui();
                        Ok(sig)
                    },
                )?;
                verify_enrollment_signature(&message, &public, &sig)?;
                if !scope.current() {
                    return Err(IdentityError::Retired);
                }
                Ok((scope, key, public, auth))
            };
            let (scope, key, public, _context) = match init() {
                Ok(value) => value,
                Err(error) => {
                    let _ = publish.send(Err(error));
                    return None;
                }
            };
            drop(isolation);
            let (start, request) = oneshot::channel::<Start>();
            publish.send(Ok((scope.clone(), start))).ok()?;
            let start = runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = scope.retired.cancelled()=>None,
                    _ = tokio::time::sleep_until(deadline.into())=>None,
                    message=request=>message.ok(),
                }
            });
            execute(&scope, start?, &key, &public)
        });
        let (scope, start) = match bound.await.unwrap_or(Err(INVALID)) {
            Ok(bound) => bound,
            Err(error) => {
                worker.await.map_err(|_| INVALID)?;
                return Err(error);
            }
        };
        guard.disarm();
        Ok(Self {
            scope,
            start: Mutex::new(Some(start)),
            result: Mutex::new(Some(worker)),
        })
    }
}

fn execute(scope: &Scope, start: Start, key: &Owned, public: &[u8; 65]) -> Option<NativeProof> {
    let _isolation = start.isolation;
    let current =
        || scope.current() && !start.cancel.is_cancelled() && !start.retired.is_cancelled();
    if !current() {
        return None;
    }
    let (mut release, mut wait) = scope
        .target
        .protected_rendezvous(
            &scope.operator,
            scope.deadline,
            start.cancel.clone(),
            start.retired.clone(),
        )
        .ok()?;
    let console = scope.clone();
    wait.bind_console(&mut release, move || console.current());
    start.response.send(release).ok()?;
    let released = wait.wait()?;
    if !current() {
        return None;
    }
    let NativeRequest::Unlock { purpose } = &scope.target.operation else {
        return None;
    };
    let auth = ProtectedKeyAuthentication {
        operator: &scope.operator,
        purpose,
        reauthenticated_at: Authentication::reauthenticate(scope.deadline, current, true).ok()?,
    };
    let receipt = std::cell::OnceCell::new();
    let payload = super::super::fingerprint(
        PURPOSE,
        &[&nonce().ok()?, public, scope.operator.session().as_bytes()],
    );
    released.use_protected_key(
        &auth,
        |consume| current() && consume(),
        |expected| {
            expected == purpose
                && sign_message(key, &payload)
                    .is_ok_and(|sig| receipt.set((sig, Instant::now())).is_ok())
        },
        || {
            let (signature, used_at) = receipt.get()?;
            verify_enrollment_signature(&payload, public, signature).ok()?;
            current().then_some(ProtectedKeyReadback {
                operator: &scope.operator,
                purpose,
                used_at: *used_at,
                plaintext_fallback: false,
            })
        },
    )
}

#[async_trait::async_trait]
impl ShellAuthCapability for LocalKeyConsent {
    fn targets(&self, requester: &str) -> Vec<NativeTarget> {
        if self.scope.current() && self.scope.operator.binding().operator() == requester {
            vec![self.scope.target.clone()]
        } else {
            Vec::new()
        }
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        self.scope
            .current()
            .then(|| vec![self.scope.operator.clone()])
            .ok_or(NativeStatus::NeedsOperator)
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator == &self.scope.operator
            && requester == operator.binding().operator()
            && operation == &self.scope.target.operation
            && self.scope.current()
            && release()
    }
    fn begin_consent(
        &self,
        operator: &OperatorSession,
        operation: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        retired: CancellationToken,
    ) -> ConsentResponse {
        let (response, rx) = oneshot::channel();
        let scope = self.scope.clone();
        if operator != &scope.operator
            || operation != &scope.target.operation
            || !scope.current()
            || cancel.is_cancelled()
            || retired.is_cancelled()
        {
            return Box::pin(async { Err(NativeStatus::Denied) });
        }
        let start = Start {
            response,
            isolation,
            cancel: cancel.clone(),
            retired: retired.clone(),
        };
        if !self
            .start
            .try_lock()
            .ok()
            .and_then(|mut tx| tx.take())
            .is_some_and(|tx| tx.send(start).is_ok())
        {
            return Box::pin(async { Err(NativeStatus::Denied) });
        }
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = scope.retired.cancelled()=>Err(NativeStatus::Denied),
                _ = retired.cancelled()=>Err(NativeStatus::Denied),
                _ = cancel.cancelled()=>Err(NativeStatus::Denied),
                _ = tokio::time::sleep_until(scope.deadline.into())=>Err(NativeStatus::Denied),
                result=async {
                    let release = rx.await.map_err(|_| NativeStatus::Unavailable)?;
                    while !release.is_waiting() {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                    Ok(release)
                }=>result,
            }
        })
    }

    async fn observe(&self, target: &NativeTarget) -> Observation {
        if target != &self.scope.target || !self.scope.current() {
            return Observation::Unknown;
        }
        if self.start.try_lock().is_ok_and(|start| start.is_some()) {
            return Observation::Absent;
        }
        let Some(reply) = self.result.try_lock().ok().and_then(|mut rx| rx.take()) else {
            return Observation::Unknown;
        };
        match reply.await {
            Ok(Some(proof)) if self.scope.current() && target.verifies(&proof) => {
                Observation::Present(proof)
            }
            _ => Observation::Unknown,
        }
    }
}

fn ephemeral(context: &Authentication) -> Result<Owned, IdentityError> {
    unsafe {
        generate(
            &[(
                kSecAttrIsPermanent,
                core_foundation::boolean::kCFBooleanFalse.cast(),
            )],
            (kSecUseAuthenticationContext, context.as_ptr()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_enrollment_drains_the_worker_before_provider_shutdown() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let (unblock, paused) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || paused.recv());
            let gate = std::sync::Arc::new(tokio::sync::RwLock::new(()));
            let surface = std::sync::Arc::new(gate.clone().write_owned().await);
            let workers = TaskTracker::new();
            let retired = CancellationToken::new();
            tokio::select! {
                biased;
                _ = LocalKeyConsent::enroll(false, surface, retired.clone(), &workers) => panic!("worker was queued"),
                _ = std::future::ready(()) => {}
            }
            retired.cancel();
            workers.close();
            assert!(!workers.is_empty(), "queued key owner escaped cancellation drain");
            unblock.send(()).unwrap();
            blocker.await.unwrap().unwrap();
            workers.wait().await;
            assert!(gate.try_read().is_ok());
        });
    }

    #[tokio::test]
    async fn retired_enrollment_never_opens_a_key_or_holds_the_surface() {
        let gate = std::sync::Arc::new(tokio::sync::RwLock::new(()));
        let surface = std::sync::Arc::new(gate.clone().write_owned().await);
        let retired = CancellationToken::new();
        retired.cancel();
        assert!(matches!(
            LocalKeyConsent::enroll(false, surface, retired, &TaskTracker::new()).await,
            Err(IdentityError::Retired)
        ));
        let _reader = gate
            .try_read()
            .expect("the worker must exit before rejection");
    }

    #[test]
    #[ignore = "requires macOS LocalAuthentication"]
    fn post_release_authentication_cannot_be_silent() {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        assert!(Authentication::reauthenticate(deadline, || true, false).is_err());
    }

    #[test]
    #[ignore = "requires an unlocked macOS Secure Enclave"]
    fn temporary_enclave_key_requires_a_present_operator_and_rotates() {
        let auth = Authentication::local(false).unwrap();
        let first = ephemeral(&auth).unwrap();
        let second = ephemeral(&auth).unwrap();
        assert_ne!(public_key(&first).unwrap(), public_key(&second).unwrap());
        assert!(sign_message(&first, b"aleph.local-presence.negative").is_err());
    }
}
