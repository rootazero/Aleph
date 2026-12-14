//! The private rendezvous for an owned packaged Core process.

use aleph_desktop::shell_auth::enrollment::{HostEnrollment, ENROLLMENT_TIMEOUT};
use aleph_desktop::shell_auth::identity::{IdentityError, PeerRole, VerifiedRelease};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::{CancellationToken, DropGuard};

pub(super) struct EnrollmentLaunch {
    listener: UnixListener,
    directory: tempfile::TempDir,
    release: Arc<VerifiedRelease>,
}

impl EnrollmentLaunch {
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
        self.directory.path().join("core.sock")
    }

    pub(super) fn start(
        self,
        child: u32,
        menu: tokio::sync::mpsc::Sender<Vec<crate::shell_operator::NativeEnrollmentSelection>>,
    ) -> Option<DropGuard> {
        let retired = CancellationToken::new();
        let lifetime = retired.clone().drop_guard();
        let deadline = Instant::now() + ENROLLMENT_TIMEOUT;
        std::thread::Builder::new()
            .name("aleph-shell-enrollment".into())
            .spawn(move || {
                let Self {
                    listener,
                    directory,
                    release,
                } = self;
                let Ok(stream) = accept(&listener, &retired, deadline) else {
                    return;
                };
                drop((listener, directory));
                let Ok(host) =
                    HostEnrollment::open_launched(stream, release, child, retired, deadline)
                        .and_then(HostEnrollment::wait_for_local_menu)
                else {
                    return;
                };
                let Ok(settings) = crate::shell_host::HostSettings::for_target(
                    aleph_client::ConnectionTarget::Local,
                    None,
                ) else {
                    return;
                };
                let Ok(Some(credential)) =
                    aleph_client::DeviceCredentialStore::for_gateway(&settings.gateway)
                        .and_then(|store| store.load_for_connect())
                else {
                    return;
                };
                let token = zeroize::Zeroizing::new(credential.device_token);
                let Ok(offer) = host.local_menu(&token) else {
                    return;
                };
                drop(token);
                let _ = menu.try_send(crate::shell_operator::NativeEnrollmentSelection::from_menu(
                    offer,
                ));
            })
            .ok()?;
        Some(lifetime)
    }
}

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
