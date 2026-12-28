//! Native enrollment transport owned by one bundled Core launch.

use aleph_desktop::shell_auth::enrollment::EnrollmentEndpoint;
use aleph_desktop::shell_auth::enrollment::REOPEN_REQUEST;
use aleph_desktop::shell_auth::enrollment::{EnrollmentChannel, ENROLLMENT_TIMEOUT};
use std::path::Path;
use std::time::Instant;
use tokio::io::AsyncReadExt;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use tokio_util::sync::DropGuard;

pub(super) struct EnrollmentLaunch {
    lifetime: DropGuard,
    task: JoinHandle<()>,
}

impl EnrollmentLaunch {
    pub(super) fn start(
        endpoint: Option<&Path>,
        authorization: alephcore::gateway::security::GatewayAuthorization,
        enrollment: std::sync::Arc<alephcore::gateway::desktop_capability::EnrollmentLifetime>,
    ) -> Option<Self> {
        let endpoint = endpoint?.to_owned();
        if !endpoint.is_absolute() {
            return None;
        }
        let initial_deadline = Instant::now() + ENROLLMENT_TIMEOUT;
        let retired = enrollment.child_token();
        let lifetime = retired.clone().drop_guard();
        let task = tokio::spawn(async move {
            serve_launch(
                &endpoint,
                &retired,
                initial_deadline,
                |stream, attempt, deadline| {
                    let authorization = authorization.clone();
                    let enrollment = enrollment.clone();
                    async move {
                        let Ok(Ok(channel)) = tokio::task::spawn_blocking(move || {
                            EnrollmentChannel::open_launched_core(stream, attempt, deadline)
                        })
                        .await
                        else {
                            return false;
                        };
                        if alephcore::gateway::desktop_capability::admit_local_enrollment(
                            authorization,
                            channel,
                            enrollment,
                        )
                        .await
                        .is_err()
                        {
                            tracing::debug!(
                                "Local Shell enrollment ended without a confirmed binding"
                            );
                        }
                        true
                    }
                },
            )
            .await;
        });
        Some(Self { lifetime, task })
    }

    pub(super) async fn shutdown(self) {
        drop(self.lifetime);
        let _ = self.task.await;
    }
}

#[cfg(unix)]
async fn serve_launch<F: std::future::Future<Output = bool>>(
    endpoint: &Path,
    retired: &tokio_util::sync::CancellationToken,
    initial_deadline: Instant,
    mut exchange: impl FnMut(EnrollmentEndpoint, tokio_util::sync::CancellationToken, Instant) -> F,
) {
    let mut initial = true;
    loop {
        let mut stream = tokio::select! {
            _ = retired.cancelled() => return,
            result = tokio::time::timeout(ENROLLMENT_TIMEOUT, UnixStream::connect(endpoint)) => {
                let Ok(Ok(stream)) = result else { return; };
                stream
            }
        };
        let deadline = if initial {
            initial_deadline
        } else {
            if !requested(&mut stream, retired).await {
                return;
            }
            Instant::now() + ENROLLMENT_TIMEOUT
        };
        let Ok(stream) = stream.into_std() else {
            return;
        };
        // Only an authenticated initial launch can wait for another explicit request.
        if !exchange(stream, retired.child_token(), deadline).await && initial {
            return;
        }
        initial = false;
    }
}

#[cfg(windows)]
async fn serve_launch<F: std::future::Future<Output = bool>>(
    endpoint: &Path,
    retired: &tokio_util::sync::CancellationToken,
    initial_deadline: Instant,
    mut exchange: impl FnMut(EnrollmentEndpoint, tokio_util::sync::CancellationToken, Instant) -> F,
) {
    use aleph_client::local_ipc::windows::{connect_for_pid, validate_endpoint};
    use std::os::windows::io::{AsRawHandle, BorrowedHandle};
    if validate_endpoint(endpoint).is_err() {
        return;
    }
    let pid = sysinfo::Pid::from_u32(std::process::id());
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    let Some(parent) = system
        .process(pid)
        .and_then(|p| p.parent())
        .map(|p| p.as_u32())
    else {
        return;
    };
    let mut initial = true;
    loop {
        let deadline = if initial {
            initial_deadline
        } else {
            Instant::now() + ENROLLMENT_TIMEOUT
        };
        let mut pipe = tokio::select! {
            _=retired.cancelled()=>return,
            result=tokio::time::timeout_at(deadline.into(),connect_for_pid(endpoint,Some(parent)))=>match result {
                Ok(Ok(pipe))=>pipe,
                Ok(Err(err)) if Instant::now()<deadline && (err.kind()==std::io::ErrorKind::NotFound || err.raw_os_error()==Some(231))=>{
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                    continue;
                },
                _=>return,
            }
        };
        if !initial
            && !matches!(
                tokio::time::timeout_at(deadline.into(), requested(&mut pipe, retired)).await,
                Ok(true)
            )
        {
            return;
        }
        // The original pipe stays open and idle until the exchange finishes.
        let Ok(handle) =
            unsafe { BorrowedHandle::borrow_raw(pipe.as_raw_handle()) }.try_clone_to_owned()
        else {
            return;
        };
        let Ok(stream) = EnrollmentEndpoint::launched(handle, parent) else {
            return;
        };
        if !exchange(stream, retired.child_token(), deadline).await && initial {
            return;
        }
        initial = false;
    }
}

async fn requested(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
    retired: &tokio_util::sync::CancellationToken,
) -> bool {
    tokio::select! {
        biased;
        _ = retired.cancelled() => false,
        result = stream.read_u8() => matches!(result, Ok(REOPEN_REQUEST)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn interrupted_reopen_waits_for_another_explicit_request() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("launch.sock");
        let listener = tokio::net::UnixListener::bind(&endpoint).unwrap();
        let owner = CancellationToken::new();
        let retired = owner.clone();
        let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
        let mut attempts = 0;
        let task = tokio::spawn(async move {
            serve_launch(
                &endpoint,
                &retired,
                Instant::now() + ENROLLMENT_TIMEOUT,
                move |_, token, _| {
                    attempts += 1;
                    send.send((attempts, token)).unwrap();
                    std::future::ready(attempts != 2)
                },
            )
            .await;
        });
        let wait = std::time::Duration::from_secs(2);
        for index in 1..=3 {
            let (mut host, _) = tokio::time::timeout(wait, listener.accept())
                .await
                .unwrap()
                .unwrap();
            if index > 1 {
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(10), receive.recv())
                        .await
                        .is_err()
                );
                host.write_u8(REOPEN_REQUEST).await.unwrap();
            }
            let (number, token) = tokio::time::timeout(wait, receive.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(number, index);
            assert!(!token.is_cancelled());
            token.cancel();
        }
        owner.cancel();
        tokio::time::timeout(wait, task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn only_a_new_explicit_request_wakes_a_live_launch() {
        let owner = CancellationToken::new();
        let (mut host, mut core) = UnixStream::pair().unwrap();
        let attempt = owner.child_token();
        attempt.cancel();
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(10),
            requested(&mut core, &owner)
        )
        .await
        .is_err());
        host.write_u8(REOPEN_REQUEST).await.unwrap();
        assert!(requested(&mut core, &owner).await);
        for request in [None, Some(0), Some(REOPEN_REQUEST)] {
            let (mut host, mut core) = UnixStream::pair().unwrap();
            if let Some(byte) = request {
                host.write_u8(byte).await.unwrap();
            }
            if request == Some(REOPEN_REQUEST) {
                owner.cancel();
            }
            drop(host);
            assert!(!requested(&mut core, &owner).await);
        }
    }
}
