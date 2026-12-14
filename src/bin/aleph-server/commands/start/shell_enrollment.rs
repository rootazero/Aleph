//! Native enrollment transport owned by one bundled Core launch.

use aleph_desktop::shell_auth::enrollment::{EnrollmentChannel, ENROLLMENT_TIMEOUT};
use aleph_desktop::shell_auth::enrollment::{LocalShellHost, RestrictedShellCatalog};
use alephcore::gateway::security::SecurityStore;
use std::path::Path;
use std::sync::Arc;

pub(super) struct Registration {
    pub host: Arc<LocalShellHost>,
    pub store: Arc<SecurityStore>,
    pub catalog: Option<Arc<dyn RestrictedShellCatalog>>,
}
use std::time::Instant;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

pub(super) struct EnrollmentLaunch {
    lifetime: DropGuard,
    task: JoinHandle<()>,
}

impl EnrollmentLaunch {
    pub(super) fn start(
        endpoint: Option<&Path>,
        registration: Option<Registration>,
    ) -> Option<Self> {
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
            let Ok(Ok(channel)) = tokio::task::spawn_blocking(move || {
                EnrollmentChannel::open_launched_core(stream, retired, deadline)
            })
            .await
            else {
                tracing::warn!("Shell consent unavailable: private launch identity unverified");
                return;
            };
            let Some(Registration {
                host,
                store,
                catalog: Some(catalog),
            }) = registration
            else {
                tracing::warn!(
                    "Shell consent unavailable: no trusted operator scope and native catalog"
                );
                return;
            };
            if let Err(error) = alephcore::gateway::desktop_capability::admit_local_enrollment(
                store, channel, host, catalog,
            )
            .await
            {
                tracing::warn!(%error, "Shell consent unavailable: local enrollment ended");
            }
        });
        Some(Self { lifetime, task })
    }

    pub(super) async fn shutdown(self) {
        drop(self.lifetime);
        let _ = self.task.await;
    }
}
