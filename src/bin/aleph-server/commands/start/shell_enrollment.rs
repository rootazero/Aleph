//! Native enrollment transport owned by one bundled Core launch.

use aleph_desktop::shell_auth::enrollment::{EnrollmentChannel, ENROLLMENT_TIMEOUT};
use std::path::Path;
use std::time::Instant;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

pub(super) struct EnrollmentLaunch {
    lifetime: DropGuard,
    task: JoinHandle<()>,
}

impl EnrollmentLaunch {
    pub(super) fn start(endpoint: Option<&Path>) -> Option<Self> {
        let endpoint = endpoint?.to_owned();
        if !endpoint.is_absolute() {
            return None;
        }
        let deadline = Instant::now() + ENROLLMENT_TIMEOUT;
        let retired = CancellationToken::new();
        let lifetime = retired.clone().drop_guard();
        let task = tokio::spawn(async move {
            let stream = tokio::select! {
                _ = retired.cancelled() => return,
                result = tokio::time::timeout_at(deadline.into(), UnixStream::connect(endpoint)) => {
                    match result {
                        Ok(Ok(stream)) => stream,
                        _ => return,
                    }
                }
            };
            let Ok(stream) = stream.into_std() else {
                return;
            };
            let _ = tokio::task::spawn_blocking(move || {
                // Only a Core-authorized scope can start a registration.
                let _ = EnrollmentChannel::open_launched_core(stream, retired, deadline);
            })
            .await;
        });
        Some(Self { lifetime, task })
    }

    pub(super) async fn shutdown(self) {
        drop(self.lifetime);
        let _ = self.task.await;
    }
}
