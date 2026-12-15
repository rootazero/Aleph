use super::{IdentityError, INVALID};
use core_foundation::base::CFTypeRef;
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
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

    fn new() -> Result<Self, IdentityError> {
        let object: Option<Retained<AnyObject>> = unsafe { msg_send![class!(LAContext), new] };
        object.map(Self).ok_or(INVALID)
    }

    fn invalidate(&self) {
        unsafe {
            let _: () = msg_send![&*self.0, invalidate];
        }
    }

    pub(super) fn run<T>(
        deadline: Instant,
        current: impl Fn() -> bool + Sync,
        sign: impl FnOnce(&Self) -> Result<T, IdentityError>,
    ) -> Result<T, IdentityError> {
        let context = Self::new()?;
        if Instant::now() >= deadline || !current() {
            return Err(IdentityError::Retired);
        }
        std::thread::scope(|scope| {
            let (done, stop) = std::sync::mpsc::channel::<()>();
            let auth = &context;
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

    #[test]
    fn macos_cancellation_invalidates_the_active_authentication_context() {
        let live = AtomicBool::new(true);
        let end = Instant::now() + Duration::from_secs(2);
        let result = Authentication::run(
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
