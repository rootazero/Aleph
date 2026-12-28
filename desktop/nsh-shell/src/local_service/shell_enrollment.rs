//! The private rendezvous for an owned packaged Core process.

use crate::shell_operator::NativeEnrollmentSelection;
use aleph_desktop::shell_auth::enrollment::REOPEN_REQUEST;
use aleph_desktop::shell_auth::enrollment::{HostEnrollment, ENROLLMENT_TIMEOUT};
use aleph_desktop::shell_auth::identity::{IdentityError, PeerRole, VerifiedRelease};
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::{CancellationToken, DropGuard};

pub(super) struct EnrollmentLaunch {
    #[cfg(windows)]
    endpoint: PathBuf,
    #[cfg(unix)]
    listener: UnixListener,
    #[cfg(unix)]
    directory: tempfile::TempDir,
    release: Arc<VerifiedRelease>,
}

impl EnrollmentLaunch {
    #[cfg(windows)]
    pub(super) fn prepare() -> Option<Self> {
        let release = Arc::new(VerifiedRelease::from_windows_installation(PeerRole::Host).ok()?);
        let endpoint = PathBuf::from(format!(
            r"\\.\pipe\aleph-enrollment-{}",
            uuid::Uuid::new_v4()
        ));
        Some(Self { release, endpoint })
    }
    #[cfg(unix)]
    pub(super) fn prepare() -> Option<Self> {
        let release = Arc::new(VerifiedRelease::from_unix_installation(PeerRole::Host).ok()?);
        let directory = tempfile::Builder::new()
            .prefix("aleph-shell-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(if cfg!(target_os = "macos") {
                "/private/tmp"
            } else {
                "/tmp"
            })
            .ok()?;
        let listener = UnixListener::bind(directory.path().join("core.sock")).ok()?;
        listener.set_nonblocking(true).ok()?;
        Some(Self {
            listener,
            directory,
            release,
        })
    }

    pub(super) fn endpoint(&self) -> PathBuf {
        #[cfg(windows)]
        return self.endpoint.clone();
        #[cfg(unix)]
        self.directory.path().join("core.sock")
    }

    pub(super) fn start(
        self,
        child: u32,
        menu: tokio::sync::mpsc::Sender<Vec<NativeEnrollmentSelection>>,
    ) -> Option<DropGuard> {
        let retired = CancellationToken::new();
        let lifetime = retired.clone().drop_guard();
        let deadline = Instant::now() + ENROLLMENT_TIMEOUT;
        std::thread::Builder::new()
            .name("aleph-shell-enrollment".into())
            .spawn(move || {
                if let Ok(group) = Arc::new(self).exchange(child, retired, deadline, None) {
                    let _ = menu.try_send(group);
                }
            })
            .ok()?;
        Some(lifetime)
    }

    fn exchange(
        self: Arc<Self>,
        child: u32,
        owner: CancellationToken,
        deadline: Instant,
        reopen: Option<CancellationToken>,
    ) -> Result<Vec<NativeEnrollmentSelection>, IdentityError> {
        let attempt = reopen.clone().unwrap_or_else(|| owner.child_token());
        #[cfg(windows)]
        let stream = self.accept(child, &attempt, deadline, reopen.is_some())?;
        #[cfg(unix)]
        let mut stream = accept(&self.listener, &attempt, deadline)?;
        #[cfg(unix)]
        if reopen.is_some() {
            stream
                .write_all(&[REOPEN_REQUEST])
                .map_err(|_| IdentityError::EndpointUnverified)?;
        }
        let host = HostEnrollment::open_launched(
            stream,
            self.release.clone(),
            child,
            attempt.clone(),
            deadline,
        )?
        .wait_for_menu_or_retry()?;
        let load_menu = || {
            let Some(host) = host else {
                return Ok(vec![NativeEnrollmentSelection::retry_only()]);
            };
            let settings = crate::shell_host::HostSettings::for_target(
                aleph_client::ConnectionTarget::Local,
                None,
            )
            .map_err(|_| IdentityError::AccountUnverified)?;
            NativeEnrollmentSelection::check_unlock(!attempt.is_cancelled(), deadline)?;
            let credential = aleph_client::DeviceCredentialStore::for_gateway(&settings.gateway)
                .and_then(|store| store.load_for_connect())
                .map_err(|_| IdentityError::AccountUnverified)?
                .ok_or(IdentityError::AccountUnverified)?;
            let token = zeroize::Zeroizing::new(credential.device_token);
            NativeEnrollmentSelection::check_unlock(!attempt.is_cancelled(), deadline)?;
            let offer = host.menu_for_launch(&token, Some(owner.clone()))?;
            drop(token);
            Ok(NativeEnrollmentSelection::from_menu(offer))
        };
        let mut group = if reopen.is_none() {
            initial_menu(&owner, deadline, load_menu)?
        } else {
            load_menu()?
        };
        let first = group.first_mut().ok_or(IdentityError::InvalidProof)?;
        first.allow_reopen(owner.clone(), move |attempt| {
            self.clone().exchange(
                child,
                owner.clone(),
                Instant::now() + ENROLLMENT_TIMEOUT,
                Some(attempt),
            )
        });
        Ok(group)
    }
}

fn initial_menu(
    owner: &CancellationToken,
    deadline: Instant,
    load: impl FnOnce() -> Result<Vec<NativeEnrollmentSelection>, IdentityError>,
) -> Result<Vec<NativeEnrollmentSelection>, IdentityError> {
    let menu = load();
    // Dropping the wire retires the attempt even when its owning launch is still live.
    if owner.is_cancelled() {
        return Err(IdentityError::Retired);
    }
    // Core may close the verified ready link before the host deadline. No selection
    // has been sent at this stage. Offer only a new, independently verified exchange.
    NativeEnrollmentSelection::after_ready(match menu {
        Err(IdentityError::Retired) if Instant::now() >= deadline => {
            Err(IdentityError::AccountUnverified)
        }
        other => other,
    })
}

#[test]
fn initial_transport_expiry_keeps_only_a_live_launch_recoverable() {
    let owner = CancellationToken::new();
    let expired = Instant::now();
    let transport = || Err(IdentityError::Retired);
    assert!(initial_menu(&owner, expired + ENROLLMENT_TIMEOUT, transport).is_err());
    assert!(initial_menu(&owner, expired, || Err(IdentityError::InvalidProof)).is_err());
    let group = initial_menu(&owner, expired, transport).expect("explicit retry after wire expiry");
    assert_eq!(group.len(), 1);
    let closed = initial_menu(&owner, expired + ENROLLMENT_TIMEOUT, || {
        Err(IdentityError::PeerClosed)
    });
    assert_eq!(closed.expect("Core closed the ready link first").len(), 1);
    assert!(matches!(
        initial_menu(&owner, expired + ENROLLMENT_TIMEOUT, || {
            Err(IdentityError::EndpointUnverified)
        }),
        Err(IdentityError::EndpointUnverified)
    ));
    assert!(initial_menu(&owner, expired, || {
        owner.cancel();
        Err(IdentityError::AccountUnverified)
    })
    .is_err());
}

#[cfg(windows)]
impl EnrollmentLaunch {
    fn accept(
        &self,
        child: u32,
        retired: &CancellationToken,
        deadline: Instant,
        reopen: bool,
    ) -> Result<aleph_desktop::shell_auth::enrollment::EnrollmentEndpoint, IdentityError> {
        use std::os::windows::io::{AsRawHandle, BorrowedHandle};
        use tokio::io::AsyncWriteExt;
        tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|IdentityError::EndpointUnverified)?.block_on(async {
            let exchange=async {
                let account=aleph_client::local_ipc::windows::PipeAccount::current()?;
                let mut pipe=account.create(&self.endpoint,!reopen,2)?;
                pipe.connect().await?;
                account.authenticate_client(&mut pipe).await?;
                if reopen {pipe.write_u8(REOPEN_REQUEST).await?;}
                // Duplicate while the authenticated pipe is live. No other reader is retained.
                unsafe{BorrowedHandle::borrow_raw(pipe.as_raw_handle())}.try_clone_to_owned()
            };
            tokio::select!{
                _=retired.cancelled()=>Err(IdentityError::Retired),
                result=tokio::time::timeout_at(deadline.into(),exchange)=>{
                    let handle=result.ok().and_then(Result::ok).ok_or(IdentityError::EndpointUnverified)?;
                    aleph_desktop::shell_auth::enrollment::EnrollmentEndpoint::launched(handle,child)
                }
            }
        })
    }
}
#[cfg(unix)]
fn accept(
    listener: &UnixListener,
    retired: &CancellationToken,
    deadline: Instant,
) -> Result<UnixStream, IdentityError> {
    while !retired.is_cancelled() && Instant::now() < deadline {
        match listener.accept() {
            Ok((stream, _)) => return Ok(stream),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return Err(IdentityError::EndpointUnverified),
        }
    }
    Err(IdentityError::Retired)
}
