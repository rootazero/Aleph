//! One private socket per channel-scoped launch. The provider requests a
//! decision only after staging the command, before taking its cancellation fence.
use super::*;
use crate::sandbox::context::ShellSubmission;
use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use tokio::net::UnixStream;

pub(super) struct Rendezvous {
    endpoint: UnixStream,
    peer: std::fs::File,
    source: Arc<dyn ShellSubmission>,
}

impl Rendezvous {
    pub(super) fn open(source: Arc<dyn ShellSubmission>) -> io::Result<Self> {
        let (local, peer) = std::os::unix::net::UnixStream::pair()?;
        local.set_nonblocking(true)?;
        Ok(Self {
            endpoint: UnixStream::from_std(local)?,
            peer: std::fs::File::from(OwnedFd::from(peer)),
            source,
        })
    }

    pub(super) fn attach(&self, connection: &Connection, id: ExecutionId) -> io::Result<()> {
        connection
            .descriptors
            .send(RecordKind::Spawn, id, &self.peer)
    }

    pub(super) fn start(
        self,
        connection: &Arc<Connection>,
        id: ExecutionId,
        deadline: Instant,
    ) -> tokio_util::sync::DropGuard {
        let cancelled = connection.closed.child_token();
        let guard = cancelled.clone().drop_guard();
        let connection = Arc::downgrade(connection);
        let Self {
            mut endpoint,
            peer,
            source,
        } = self;
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = cancelled.cancelled() => return,
                _ = time::sleep_until(deadline) => return,
                ready = endpoint.read_u8() => if !matches!(ready, Ok(b'R')) { return; },
            }
            // Keep the descriptor alive across SCM_RIGHTS transfer. On macOS
            // concurrent child launches can otherwise produce a premature EOF.
            drop(peer);
            // Never block the runtime or send a permit to a queued worker.
            let Ok(mut endpoint) = endpoint.into_std() else {
                return;
            };
            tokio::task::spawn_blocking(move || {
                let Some(connection) = connection.upgrade() else {
                    return;
                };
                source.submit(Box::new(|| {
                    let Ok(jobs) = connection.jobs.lock() else {
                        return;
                    };
                    if !jobs.contains_key(&id)
                        || cancelled.is_cancelled()
                        || Instant::now() >= deadline
                    {
                        return;
                    }
                    // Only the synchronous OS creation call is covered. Never
                    // wait for input, output credits, or child termination here.
                    let limit = Duration::from_millis(300);
                    if endpoint.set_nonblocking(false).is_err()
                        || endpoint.set_write_timeout(Some(limit)).is_err()
                        || endpoint.set_read_timeout(Some(limit)).is_err()
                    {
                        return;
                    }
                    if endpoint.write_all(b"G").is_ok() {
                        let mut ack = [0];
                        if endpoint.read_exact(&mut ack).is_err() || ack != *b"D" {
                            // No reliable evidence about creation. Never replay.
                            connection.closed.cancel();
                        }
                    }
                }));
            });
        });
        guard
    }
}
