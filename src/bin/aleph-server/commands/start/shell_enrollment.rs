//! Native enrollment transport owned by one bundled Core launch.

use aleph_desktop::shell_auth::enrollment::{EnrollmentChannel, ENROLLMENT_TIMEOUT};
use std::path::Path;
use std::time::Instant;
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
        let deadline = Instant::now() + ENROLLMENT_TIMEOUT;
        let retired = enrollment.child_token();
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
            let Ok(Ok(channel)) = tokio::task::spawn_blocking(move || {
                EnrollmentChannel::open_launched_core(stream, retired, deadline)
            })
            .await
            else {
                return;
            };
            if alephcore::gateway::desktop_capability::admit_local_enrollment(
                authorization,
                channel,
                enrollment,
            )
            .await
            .is_err()
            {
                tracing::debug!("Local Shell enrollment ended without a confirmed binding");
            }
        });
        Some(Self { lifetime, task })
    }

    pub(super) async fn shutdown(self) {
        drop(self.lifetime);
        let _ = self.task.await;
    }
}
