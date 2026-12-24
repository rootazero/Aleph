//! One private socket per channel-scoped launch. The provider requests a
//! decision only after staging the command, before taking its cancellation fence.
use super::*;
use crate::sandbox::context::ShellSubmission;
use aleph_sandbox_provider_ipc::workspace_fd::{RecordKind, SPAWN_CONFIRMATION_TIMEOUT};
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
            let deadline = if source.is_panel_submission() {
                deadline.min(Instant::now() + SPAWN_CONFIRMATION_TIMEOUT)
            } else {
                deadline
            };
            let Ok(mut endpoint) = endpoint.into_std() else {
                return;
            };
            tokio::task::spawn_blocking(move || {
                // A queued worker cannot release a turn on cancellation or expiry.
                // Wait only once scheduled, using the deadline set on receipt of R.
                let Ok(_turn) = tokio::runtime::Handle::current().block_on(
                    crate::sandbox::context::panel_shell_turn(
                        Some(source.as_ref()),
                        deadline,
                        &cancelled,
                    ),
                ) else {
                    return;
                };
                if cancelled.is_cancelled() || Instant::now() >= deadline {
                    return;
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::security::store::{ActiveUser, SecurityStore, OWNER_USER_ID};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;

    struct Panel {
        store: Arc<SecurityStore>,
        owner: ActiveUser,
        live: AtomicBool,
        attempts: AtomicUsize,
        queue_checked: tokio::sync::Notify,
    }

    impl ShellSubmission for Panel {
        fn panel_shell_queue(&self) -> Option<&Arc<tokio::sync::Mutex<()>>> {
            self.queue_checked.notify_one();
            Some(&self.store.shell_queue)
        }

        fn submit(&self, send: Box<dyn FnOnce() + '_>) {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.live.load(Ordering::SeqCst) {
                if let Ok(Some(_account)) = self.store.try_desktop_shell_guard(&self.owner) {
                    send();
                }
            }
        }
    }

    async fn request(panel: Arc<Panel>, deadline: Instant) -> (Job, UnixStream) {
        let (mut job, _frames) = connected_test_job().await;
        let launch = Rendezvous::open(panel).unwrap();
        let peer =
            std::os::unix::net::UnixStream::from(OwnedFd::from(launch.peer.try_clone().unwrap()));
        peer.set_nonblocking(true).unwrap();
        let mut peer = UnixStream::from_std(peer).unwrap();
        job._spawn = Some(launch.start(&job.connection, job.id, deadline));
        peer.write_all(b"R").await.unwrap();
        (job, peer)
    }

    fn panel(store: &Arc<SecurityStore>) -> Arc<Panel> {
        Arc::new(Panel {
            owner: store.capture_active_user(OWNER_USER_ID).unwrap(),
            store: store.clone(),
            live: AtomicBool::new(true),
            attempts: AtomicUsize::new(0),
            queue_checked: tokio::sync::Notify::new(),
        })
    }

    #[test]
    fn shell_policy_panel_spawn_keeps_queue_free_while_blocking_pool_is_full() {
        use crate::tools::ScopedToolService;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (release, blocked) = std::sync::mpsc::channel();
            let (started, ready) = tokio::sync::oneshot::channel();
            let worker = tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                let _ = blocked.recv_timeout(Duration::from_secs(5));
            });
            ready.await.unwrap();
            let store = Arc::new(SecurityStore::in_memory().unwrap());
            let publisher = panel(&store);
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut pending = Vec::new();
            for cancel in [true, false] {
                let source = panel(&store);
                let (mut job, peer) = request(source.clone(), deadline).await;
                // The single runtime thread has processed R before we resume.
                time::timeout_at(deadline, source.queue_checked.notified())
                    .await
                    .unwrap();
                if cancel {
                    job._spawn.take();
                } else {
                    time::sleep(SPAWN_CONFIRMATION_TIMEOUT).await;
                }
                assert!(store.shell_queue.try_lock().is_ok(), "cancel={cancel}");
                let published = ScopedToolService::release_shell_output(
                    "bash",
                    true,
                    Some(publisher.as_ref()),
                    deadline,
                    &CancellationToken::new(),
                    || {
                        let mut released = false;
                        publisher.submit(Box::new(|| released = true));
                        Ok(released)
                    },
                )
                .await
                .unwrap();
                assert!(published);
                pending.push((job, peer, source));
            }
            release.send(()).unwrap();
            worker.await.unwrap();
            for (_job, mut peer, source) in pending {
                assert!(time::timeout_at(deadline, peer.read_u8())
                    .await
                    .unwrap()
                    .is_err());
                assert_eq!(source.attempts.load(Ordering::SeqCst), 0);
            }
        });
    }

    #[tokio::test]
    async fn shell_policy_panel_spawn_queues_submission_and_output_before_authority() {
        use super::super::tests::{assert_pending, submit};
        use crate::sandbox::context::SHELL_SUBMISSION;
        use crate::tools::{ScopedToolService, ToolError};
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let first = panel(&store);
        let sender = panel(&store);
        let publisher = panel(&store);
        let revoked = panel(&store);
        let independent = panel(&Arc::new(SecurityStore::in_memory().unwrap()));
        let (mut connection, _frames) = test_connection(2);
        let (descriptors, _peer) =
            aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket::pair().unwrap();
        Arc::get_mut(&mut connection).unwrap().descriptors = descriptors;
        let deadline = Instant::now() + SPAWN_CONFIRMATION_TIMEOUT;
        let (_job, mut peer) = request(first, deadline).await;
        assert_eq!(peer.read_u8().await.unwrap(), b'G');

        let sends = AtomicUsize::new(0);
        let mut send = Box::pin(SHELL_SUBMISSION.scope(
            Some(sender.clone()),
            submit(&connection, deadline, || {
                sends.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        ));
        let publish = async |source: &Panel, cancel: &CancellationToken| {
            ScopedToolService::release_shell_output(
                "bash",
                true,
                Some(source),
                deadline,
                cancel,
                || {
                    let mut output = None;
                    source.submit(Box::new(|| output = Some("settled")));
                    output.ok_or_else(|| ToolError::PermissionDenied {
                        name: "bash".into(),
                        reason: "revoked".into(),
                    })
                },
            )
            .await
        };
        let cancel = CancellationToken::new();
        let stopped = CancellationToken::new();
        let mut output = Box::pin(publish(&publisher, &cancel));
        let mut denied = Box::pin(publish(&revoked, &cancel));
        let mut cancelled = Box::pin(publish(&publisher, &stopped));
        assert_pending(send.as_mut()).await;
        assert!(connection.sequence.try_lock().is_ok());
        assert_pending(output.as_mut()).await;
        assert_pending(denied.as_mut()).await;
        assert_pending(cancelled.as_mut()).await;
        assert_eq!(sender.attempts.load(Ordering::SeqCst), 0);
        assert_eq!(publisher.attempts.load(Ordering::SeqCst), 0);
        assert_eq!(revoked.attempts.load(Ordering::SeqCst), 0);
        assert_eq!(publish(&independent, &cancel).await.unwrap(), "settled");
        stopped.cancel();
        assert!(matches!(
            cancelled.await,
            Err(ToolError::OutputWithheld { .. })
        ));
        revoked.live.store(false, Ordering::SeqCst);
        peer.write_all(b"D").await.unwrap();
        let sent = send.await.unwrap();
        assert_eq!(sent.id.sequence, 1);
        assert_eq!(output.await.unwrap(), "settled");
        assert!(matches!(
            denied.await,
            Err(ToolError::OutputWithheld { .. })
        ));
        assert_eq!(sends.load(Ordering::SeqCst), 1);
        assert_eq!(sender.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(publisher.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(revoked.attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn shell_policy_panel_spawn_releases_turn_while_transport_is_busy() {
        use super::super::tests::{assert_pending, submit};
        use crate::sandbox::context::SHELL_SUBMISSION;
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let source = panel(&store);
        let (connection, _frames) = test_connection(3);
        let sequence = connection.sequence.lock().await;
        let deadline = Instant::now() + SPAWN_CONFIRMATION_TIMEOUT;
        let mut send = Box::pin(SHELL_SUBMISSION.scope(
            Some(source.clone()),
            submit(&connection, deadline, || {
                panic!("closed connection submitted")
            }),
        ));
        assert_pending(send.as_mut()).await;
        assert!(store.shell_queue.try_lock().is_ok());
        connection.closed.cancel();
        assert!(send.await.is_err());
        assert_eq!(*sequence, 0);
        assert_eq!(source.attempts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn shell_policy_panel_spawn_waits_before_live_submission() {
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let source = panel(&store);
        let revoked = panel(&store);
        let deadline = Instant::now() + SPAWN_CONFIRMATION_TIMEOUT;
        let (_first, mut first) = request(source.clone(), deadline).await;
        assert_eq!(first.read_u8().await.unwrap(), b'G');
        let mut waiting = Vec::new();
        for _ in 0..4 {
            waiting.push(request(source.clone(), deadline).await);
        }
        let (_revoked, mut denied) = request(revoked.clone(), deadline).await;
        let (mut cancelled, mut stopped) = request(source.clone(), deadline).await;
        let (_expired, mut late) =
            request(source.clone(), Instant::now() + Duration::from_millis(10)).await;
        assert!(late.read_u8().await.is_err());
        assert_eq!(source.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(revoked.attempts.load(Ordering::SeqCst), 0);
        revoked.live.store(false, Ordering::SeqCst);
        cancelled._spawn.take();
        assert!(stopped.read_u8().await.is_err());
        first.write_all(b"D").await.unwrap();
        let mut tasks = tokio::task::JoinSet::new();
        for (job, mut peer) in waiting {
            tasks.spawn(async move {
                let _job = job;
                assert_eq!(peer.read_u8().await.unwrap(), b'G');
                peer.write_all(b"D").await.unwrap();
                assert!(peer.read_u8().await.is_err());
            });
        }
        while let Some(result) = tasks.join_next().await {
            result.unwrap();
        }
        assert!(denied.read_u8().await.is_err());
        assert_eq!(source.attempts.load(Ordering::SeqCst), 5);
        assert_eq!(revoked.attempts.load(Ordering::SeqCst), 1);
        let (job, mut lost) = request(source.clone(), deadline).await;
        assert_eq!(lost.read_u8().await.unwrap(), b'G');
        drop(lost);
        time::timeout_at(deadline, job.connection.closed.cancelled())
            .await
            .unwrap();
        assert_eq!(source.attempts.load(Ordering::SeqCst), 6);
    }
}
