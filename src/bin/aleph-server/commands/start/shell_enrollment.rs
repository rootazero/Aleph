//! Native enrollment transport owned by one bundled Core launch.

use aleph_desktop::shell_auth::enrollment::REOPEN_REQUEST;
use aleph_desktop::shell_auth::enrollment::{EnrollmentChannel, ENROLLMENT_TIMEOUT};
use std::path::Path;
use std::time::Instant;
use tokio::io::AsyncReadExt;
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
            let mut initial = true;
            loop {
                let mut stream = tokio::select! {
                    _ = retired.cancelled() => return,
                    result = tokio::time::timeout(ENROLLMENT_TIMEOUT, UnixStream::connect(&endpoint)) => {
                        let Ok(Ok(stream)) = result else { return; };
                        stream
                    }
                };
                let deadline = if initial {
                    initial_deadline
                } else {
                    if !requested(&mut stream, &retired).await {
                        return;
                    }
                    Instant::now() + ENROLLMENT_TIMEOUT
                };
                let Ok(stream) = stream.into_std() else {
                    return;
                };
                let attempt = retired.child_token();
                let Ok(Ok(channel)) = tokio::task::spawn_blocking(move || {
                    EnrollmentChannel::open_launched_core(stream, attempt, deadline)
                })
                .await
                else {
                    return;
                };
                if alephcore::gateway::desktop_capability::admit_local_enrollment(
                    authorization.clone(),
                    channel,
                    enrollment.clone(),
                )
                .await
                .is_err()
                {
                    tracing::debug!("Local Shell enrollment ended without a confirmed binding");
                }
                initial = false;
            }
        });
        Some(Self { lifetime, task })
    }

    pub(super) async fn shutdown(self) {
        drop(self.lifetime);
        let _ = self.task.await;
    }
}

async fn requested(stream: &mut UnixStream, retired: &tokio_util::sync::CancellationToken) -> bool {
    tokio::select! {
        biased;
        _ = retired.cancelled() => false,
        result = stream.read_u8() => matches!(result, Ok(REOPEN_REQUEST)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;
    use tokio_util::sync::CancellationToken;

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
