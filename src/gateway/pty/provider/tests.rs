use super::*;

use aleph_protocol::capability::PtySpawnParams;
use aleph_protocol::terminal_provider::TerminalSpawn;
use tokio::io::{DuplexStream, ReadHalf, WriteHalf};

use crate::capability::provider::{ProviderId, ProviderLifecycle, ProviderTransport};

// Per-runtime barriers for the cold reload/startup interleaving.
#[derive(Default)]
pub(super) struct StartupOrder {
    pub(super) before_resolve: TestPause,
    pub(super) before_hello: TestPause,
    pub(super) joined: Notify,
}

#[derive(Default)]
pub(super) struct TestPause {
    enabled: std::sync::atomic::AtomicBool,
    reached: Notify,
    resume: Notify,
}

impl TestPause {
    fn enable(&self) {
        self.enabled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(super) async fn pause(&self) {
        if self
            .enabled
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            self.reached.notify_one();
            self.resume.notified().await;
        }
    }
}

#[tokio::test]
#[ignore = "set ALEPH_TASK4A_COMPANION to a compiled native companion with its default build revision"]
async fn terminal_provider_cold_reload_joins_startup_during_resolution() {
    let (_installed, server) = crate::gateway::pty::provider_install::tests::install_companion();
    let terminal = TerminalConfig {
        enabled: true,
        ..TerminalConfig::default()
    };
    let runtime = TerminalProviderRuntime::new(handle(), &terminal, server, |_| {}).unwrap();
    let order = &runtime.inner.startup_order;
    order.before_resolve.enable();
    order.before_hello.enable();
    let reload = runtime.submit_config(&terminal, true).unwrap();
    time::timeout(CONFIG_WAIT, order.before_resolve.reached.notified())
        .await
        .unwrap();
    let startup = async {
        let spawn = runtime.ensure_ready();
        tokio::pin!(spawn);
        tokio::select! {
            outcome = &mut spawn => panic!("startup bypassed the Hello barrier: {outcome:?}"),
            () = order.before_hello.reached.notified() => {}
        }
        assert_eq!(runtime.snapshot().state, ProviderState::Starting);
        order.before_resolve.resume.notify_one();
        time::timeout(CONFIG_WAIT, order.joined.notified())
            .await
            .unwrap();
        assert_eq!(runtime.snapshot().state, ProviderState::Starting);
        order.before_hello.resume.notify_one();
        spawn.await.unwrap()
    };
    let (generation, loaded) = tokio::join!(startup, reload.wait());
    loaded.unwrap();
    let active = runtime.snapshot();
    assert_eq!(
        (active.state, active.generation),
        (ProviderState::Ready, generation)
    );
    assert_eq!(
        active.active_revision.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(active.desired_revision, active.active_revision);
    runtime.disable().await.unwrap();
}

#[tokio::test]
async fn stale_terminal_receipt_preserves_newer_pending_revision() {
    let root = tempfile::tempdir().unwrap();
    let mut config = TerminalConfig {
        enabled: true,
        ..TerminalConfig::default()
    };
    let runtime =
        TerminalProviderRuntime::new(handle(), &config, root.path().join("missing"), |_| {})
            .unwrap();
    let gate = runtime.inner.reconcile_gate.lock().await;
    let old = runtime.submit_config(&config, true).unwrap();
    config.provider_revision = Some("26.9.2".into());
    let newer = runtime.submit_config(&config, false).unwrap();
    drop(gate);
    assert_eq!(
        old.wait().await.unwrap_err().detail,
        "terminal configuration was superseded"
    );
    assert!(newer.wait().await.is_err());
    assert!(runtime.config_pending(&config));
    assert_eq!(
        runtime.inner.state().desired_revision,
        config.provider_revision
    );
}

fn handle() -> ProviderHandle {
    ProviderHandle::new(ProviderLifecycle::new(
        ProviderId::new("terminal/provider-test").unwrap(),
        ProviderTransport::Bridge,
    ))
}

fn spawn_request(session_id: &str) -> ProviderRequest {
    ProviderRequest::Spawn(TerminalSpawn {
        session_id: session_id.into(),
        params: PtySpawnParams::default(),
        scrollback_lines: 100,
    })
}

#[tokio::test]
async fn terminal_provider_cold_enable_and_waiters_share_the_existing_handle() {
    let install = tempfile::tempdir().unwrap();
    let provider = handle();
    let runtime = TerminalProviderRuntime::new(
        provider.clone(),
        &TerminalConfig {
            enabled: false,
            ..TerminalConfig::default()
        },
        install.path().join("missing-server"),
        |_| {},
    )
    .unwrap();
    assert_eq!(runtime.snapshot().state, ProviderState::Disabled);
    assert_eq!(
        runtime.ensure_ready().await,
        Err(TerminalProviderError::Disabled)
    );
    assert_eq!(
        runtime
            .invoke(0, spawn_request("cold"), CancellationToken::new())
            .await,
        Err(TerminalProviderError::Unavailable(0))
    );
    runtime.enable().unwrap();
    assert_eq!(provider.snapshot(), (ProviderState::Cold, 0));
    let (first, second) = tokio::join!(runtime.ensure_ready(), runtime.ensure_ready());
    assert!(matches!(first, Err(TerminalProviderError::Startup(_))));
    assert_eq!(first, second);
    assert_eq!(provider.snapshot(), (ProviderState::Failed, 1));
    assert_eq!(runtime.snapshot().cleanup, Some(CleanupEvidence::NoChild));
    runtime.disable().await.unwrap();
    assert_eq!(provider.snapshot(), (ProviderState::Disabled, 1));
}

#[tokio::test]
async fn terminal_provider_disable_revokes_inflight_start_before_ready_commit() {
    let install = tempfile::tempdir().unwrap();
    let provider = handle();
    let runtime = TerminalProviderRuntime::new(
        provider.clone(),
        &TerminalConfig::default(),
        install.path().to_owned(),
        |_| {},
    )
    .unwrap();
    let start = runtime.ensure_ready();
    tokio::pin!(start);
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(start.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert_eq!(provider.snapshot(), (ProviderState::Starting, 1));
    let disable = runtime.disable();
    tokio::pin!(disable);
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(disable.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert!(!runtime.inner.publish_ready(1, "prepared".into(), [0; 32]));
    assert_eq!(provider.snapshot(), (ProviderState::Stopping, 1));
    drop(start);
    disable.await.unwrap();
    assert_eq!(provider.snapshot(), (ProviderState::Disabled, 1));
}

#[tokio::test]
async fn terminal_provider_hello_requires_every_identity_and_operation_field() {
    let generation = Generation(9);
    let nonce = [7; 16];
    for invalid in [
        None,
        Some("protocol"),
        Some("generation"),
        Some("nonce"),
        Some("revision"),
        Some("operations"),
    ] {
        let (host, peer) = tokio::io::duplex(1024);
        let (mut output, mut input) = tokio::io::split(host);
        let (mut incoming, mut outgoing) = tokio::io::split(peer);
        let serve = async {
            assert_eq!(
                read_frame(&mut incoming).await.unwrap(),
                Some(HostFrame::Hello {
                    protocol: TERMINAL_PROVIDER_PROTOCOL,
                    generation,
                    nonce,
                })
            );
            let mut operations = OPERATIONS.to_vec();
            operations.reverse();
            if invalid == Some("operations") {
                operations[0] = operations[1];
            }
            let reply = ProviderFrame::Hello {
                protocol: TERMINAL_PROVIDER_PROTOCOL + u16::from(invalid == Some("protocol")),
                generation: Generation(generation.0 + u64::from(invalid == Some("generation"))),
                nonce: if invalid == Some("nonce") {
                    [8; 16]
                } else {
                    nonce
                },
                revision: if invalid == Some("revision") {
                    "other"
                } else {
                    "expected"
                }
                .into(),
                operations,
            };
            write_frame(&mut outgoing, &reply).await.unwrap();
        };
        let (host, ()) = tokio::join!(
            handshake(&mut input, &mut output, generation, nonce, "expected"),
            serve
        );
        assert_eq!(host.is_ok(), invalid.is_none(), "{invalid:?}");
    }
}

struct Connection {
    runtime: TerminalProviderRuntime,
    peer: TestPeer,
    notifications: mpsc::UnboundedReceiver<TerminalProviderNotification>,
}

impl Connection {
    fn new() -> Self {
        let provider = handle();
        let (sink, notifications) = mpsc::unbounded_channel();
        let runtime = TerminalProviderRuntime::new(
            provider,
            &TerminalConfig::default(),
            PathBuf::new(),
            move |event| {
                let _ = sink.send(event);
            },
        )
        .unwrap();
        let peer = TestPeer::attach(&runtime);
        Self {
            runtime,
            peer,
            notifications,
        }
    }

    fn submit(&self, request: ProviderRequest, cancel: CancellationToken) -> TerminalRequestTicket {
        self.runtime
            .submit(self.peer.generation, request, cancel)
            .unwrap()
    }
}

pub(in crate::gateway::pty) struct TestPeer {
    pub generation: u64,
    pub engine: JoinHandle<Result<(), TerminalProviderError>>,
    from_host: ReadHalf<DuplexStream>,
    to_host: WriteHalf<DuplexStream>,
    stop: CancellationToken,
    capacity: Arc<Semaphore>,
    finished: watch::Sender<Option<CleanupEvidence>>,
}

impl TestPeer {
    pub fn attach(runtime: &TerminalProviderRuntime) -> Self {
        let provider = &runtime.inner.provider;
        let generation = provider
            .transition(ProviderState::Starting)
            .unwrap()
            .generation;
        let (requests, mut receiver) = mpsc::channel(MAX_IN_FLIGHT);
        let stop = CancellationToken::new();
        let engine_stop = stop.clone();
        let inner = runtime.inner.clone();
        let (host, peer) = tokio::io::duplex(4096);
        let (output, input) = tokio::io::split(host);
        let (from_host, to_host) = tokio::io::split(peer);
        let engine = tokio::spawn(async move {
            connect(
                &inner,
                Generation(generation),
                input,
                output,
                &mut receiver,
                &engine_stop,
            )
            .await
        });
        let capacity = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
        let (finished, finished_rx) = watch::channel(None);
        runtime.inner.state().active = Some(Active {
            identity: Arc::new(()),
            activity: GenerationActivity::new(),
            generation,
            requests,
            stop: stop.clone(),
            retry: Arc::new(Notify::new()),
            ready: watch::channel(Some(Ok(generation))).1,
            finished: finished_rx,
            capacity: capacity.clone(),
            worker: tokio::spawn(async {}),
        });
        assert!(runtime
            .inner
            .publish_ready(generation, "fixture".into(), [0; 32]));
        Self {
            generation,
            engine,
            from_host,
            to_host,
            stop,
            capacity,
            finished,
        }
    }

    pub async fn stopped(&self) {
        self.stop.cancelled().await;
    }

    pub async fn next(&mut self) -> HostFrame {
        time::timeout(Duration::from_secs(2), read_frame(&mut self.from_host))
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }

    pub async fn send(&mut self, frame: ProviderFrame) {
        write_frame(&mut self.to_host, &frame).await.unwrap();
    }

    pub async fn exhaust_capacity(&self) -> OwnedSemaphorePermit {
        time::timeout(
            Duration::from_secs(2),
            self.capacity
                .clone()
                .acquire_many_owned(MAX_IN_FLIGHT as u32),
        )
        .await
        .unwrap()
        .unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_rearms_after_the_last_reservation_and_policy_change() {
    let connection = Connection::new();
    let runtime = &connection.runtime;
    let generation = connection.peer.generation;
    runtime.update_idle_timeout(2);
    let work = runtime.reserve_work(generation).unwrap();
    time::advance(Duration::from_secs(4)).await;
    assert_eq!(runtime.snapshot().state, ProviderState::Ready);

    drop(work);
    time::advance(Duration::from_secs(1)).await;
    runtime.update_idle_timeout(3);
    time::advance(Duration::from_secs(2)).await;
    assert_eq!(runtime.snapshot().state, ProviderState::Ready);

    runtime.update_idle_timeout(0);
    time::advance(Duration::from_secs(10)).await;
    assert_eq!(runtime.snapshot().state, ProviderState::Ready);

    runtime.update_idle_timeout(1);
    time::timeout(Duration::from_secs(2), connection.peer.stop.cancelled())
        .await
        .unwrap();
    assert_eq!(runtime.snapshot().state, ProviderState::Stopping);
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_spawn_waits_only_for_its_idle_cleanup_receipt() {
    let connection = Connection::new();
    let runtime = &connection.runtime;
    let generation = connection.peer.generation;
    runtime.update_idle_timeout(1);
    connection.peer.stopped().await;

    let wait = runtime.ensure_spawn_ready();
    tokio::pin!(wait);
    assert!(time::timeout(Duration::from_secs(1), &mut wait)
        .await
        .is_err());
    assert_eq!(runtime.snapshot().generation, generation);

    let evidence = CleanupEvidence::Unconfirmed(residual(generation, "fixture cleanup failed"));
    runtime
        .inner
        .record_cleanup(generation, evidence.clone(), false);
    connection.peer.finished.send_replace(Some(evidence));
    assert!(
        matches!(wait.await, Err(TerminalProviderError::Unavailable(actual)) if actual == generation)
    );
    assert_eq!(runtime.snapshot().state, ProviderState::Failed);
    assert!(
        matches!(runtime.ensure_spawn_ready().await, Err(TerminalProviderError::Unavailable(actual)) if actual == generation)
    );
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_spawn_wait_is_bounded_without_discarding_cleanup() {
    let connection = Connection::new();
    let runtime = &connection.runtime;
    let generation = connection.peer.generation;
    runtime.update_idle_timeout(1);
    connection.peer.stopped().await;
    let started = Instant::now();
    assert!(matches!(
        runtime.ensure_spawn_ready().await,
        Err(TerminalProviderError::Unavailable(actual)) if actual == generation
    ));
    assert!(started.elapsed() >= IDLE_STOP_WAIT);
    assert_eq!(runtime.snapshot().state, ProviderState::Stopping);
    assert!(connection.peer.finished.borrow().is_none());

    let evidence = CleanupEvidence::ReclaimedCrash {
        status: std::process::ExitStatus::default(),
    };
    runtime
        .inner
        .record_cleanup(generation, evidence.clone(), false);
    assert_eq!(runtime.snapshot().state, ProviderState::Cold);
    let wait = runtime.ensure_spawn_ready();
    tokio::pin!(wait);
    assert!(time::timeout(Duration::from_secs(1), &mut wait)
        .await
        .is_err());
    assert_eq!(runtime.snapshot().generation, generation);

    connection.peer.finished.send_replace(Some(evidence));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(wait.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert!(runtime.snapshot().generation > generation);
    assert_eq!(runtime.snapshot().state, ProviderState::Starting);
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_expiry_rechecks_spawn_admitted_while_waiting_for_reconcile() {
    let connection = Connection::new();
    let runtime = &connection.runtime;
    let gate = runtime.inner.reconcile_gate.lock().await;
    runtime.update_idle_timeout(1);
    tokio::task::yield_now().await;
    time::advance(Duration::from_secs(2)).await;
    tokio::task::yield_now().await;
    let work = runtime.ensure_spawn_ready().await.unwrap();
    assert_eq!(work.generation(), connection.peer.generation);
    drop(gate);
    assert!(
        time::timeout(Duration::from_secs(2), connection.peer.stopped())
            .await
            .is_err()
    );

    drop(work);
    time::timeout(Duration::from_secs(2), connection.peer.stopped())
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_old_deadline_cannot_retire_a_successor_generation() {
    let connection = Connection::new();
    let runtime = &connection.runtime;
    let old = connection.peer.generation;
    runtime.update_idle_timeout(3);
    tokio::task::yield_now().await;
    time::advance(Duration::from_secs(2)).await;

    runtime.reclaim_generation(old);
    let stopped = CleanupEvidence::ReclaimedCrash {
        status: std::process::ExitStatus::default(),
    };
    runtime.inner.record_cleanup(old, stopped.clone(), false);
    connection.peer.finished.send_replace(Some(stopped));
    let successor = TestPeer::attach(runtime);
    assert!(successor.generation > old);
    assert!(time::timeout(Duration::from_secs(2), successor.stopped())
        .await
        .is_err());
    assert_eq!(runtime.snapshot().state, ProviderState::Ready);

    time::timeout(Duration::from_secs(2), successor.stopped())
        .await
        .unwrap();
    assert_eq!(runtime.snapshot().generation, successor.generation);
}

#[tokio::test]
async fn terminal_idle_observer_ends_on_provider_eof_even_with_unloading_disabled() {
    let connection = Connection::new();
    connection.runtime.update_idle_timeout(0);
    let activity = connection
        .runtime
        .inner
        .state()
        .active
        .as_ref()
        .unwrap()
        .activity
        .clone();
    assert_eq!(Arc::strong_count(&activity), 3);
    drop(connection.peer.from_host);
    drop(connection.peer.to_host);
    assert!(connection.peer.engine.await.unwrap().is_err());
    assert!(!connection.peer.stop.is_cancelled());

    time::timeout(Duration::from_secs(1), async {
        while Arc::strong_count(&activity) != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_abandoned_submitted_request_keeps_its_generation_until_reply() {
    let mut connection = Connection::new();
    let ticket = connection.submit(spawn_request("abandoned"), CancellationToken::new());
    let HostFrame::Request { generation, id, .. } = connection.peer.next().await else {
        panic!("expected submitted request");
    };
    drop(ticket);
    connection.runtime.update_idle_timeout(1);
    assert!(
        time::timeout(Duration::from_secs(2), connection.peer.stopped())
            .await
            .is_err()
    );
    assert_eq!(connection.runtime.snapshot().state, ProviderState::Ready);

    connection
        .peer
        .send(ProviderFrame::Response {
            generation,
            id,
            result: Err(ProviderFailure::InvalidRequest {
                message: "fixture".into(),
            }),
        })
        .await;
    time::timeout(Duration::from_secs(3), connection.peer.stopped())
        .await
        .unwrap();
    assert_eq!(connection.runtime.snapshot().state, ProviderState::Stopping);
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_does_not_retire_an_incumbent_after_rejected_revision() {
    let connection = Connection::new();
    let runtime = &connection.runtime;
    runtime.update_idle_timeout(1);
    let changed = TerminalConfig {
        provider_revision: Some("missing-revision".to_owned()),
        idle_timeout_seconds: 1,
        ..TerminalConfig::default()
    };
    assert!(runtime
        .submit_config(&changed, false)
        .unwrap()
        .wait()
        .await
        .is_err());
    assert!(runtime.config_pending(&changed));
    assert!(
        time::timeout(Duration::from_secs(4), connection.peer.stopped())
            .await
            .is_err()
    );
    let work = runtime.ensure_spawn_ready().await.unwrap();
    assert_eq!(work.generation(), connection.peer.generation);
    assert_eq!(
        runtime.snapshot().active_revision.as_deref(),
        Some("fixture")
    );
}

#[tokio::test]
#[ignore = "requires ALEPH_TASK4A_COMPANION pointing to the native companion"]
async fn terminal_idle_reaps_ready_generation_after_startup_caller_cancels() {
    let (_installed, server) = crate::gateway::pty::provider_install::tests::install_companion();
    let terminal = TerminalConfig {
        idle_timeout_seconds: 1,
        ..TerminalConfig::default()
    };
    let runtime = TerminalProviderRuntime::new(handle(), &terminal, server, |_| {}).unwrap();
    let hello = &runtime.inner.startup_order.before_hello;
    hello.enable();
    let mut caller = Box::pin(runtime.ensure_spawn_ready());
    tokio::select! {
        result = &mut caller => panic!("startup bypassed the Hello barrier: {result:?}"),
        () = hello.reached.notified() => {}
    }
    drop(caller);
    let (old, mut retired) = {
        let state = runtime.inner.state();
        let active = state.active.as_ref().unwrap();
        (active.generation, active.finished.clone())
    };
    hello.resume.notify_one();
    let evidence = time::timeout(IDLE_STOP_WAIT, retired.wait_for(Option::is_some))
        .await
        .unwrap()
        .unwrap()
        .clone();
    assert!(
        matches!(evidence, Some(CleanupEvidence::Stopped { .. })),
        "{evidence:?}"
    );
    assert_eq!(runtime.snapshot().state, ProviderState::Cold);
    let ready = runtime.ensure_spawn_ready().await.unwrap();
    assert!(ready.generation() > old);
    assert_eq!(runtime.snapshot().state, ProviderState::Ready);
    runtime.disable().await.unwrap();
}

#[tokio::test]
async fn terminal_provider_submitted_cancelled_spawn_settles_once() {
    let mut connection = Connection::new();
    let generation = Generation(connection.peer.generation);
    let before = CancellationToken::new();
    let cancelled = connection.submit(spawn_request("cancelled-before-write"), before.clone());
    before.cancel();
    let after = CancellationToken::new();
    let submitted = connection.submit(spawn_request("submitted"), after.clone());
    assert_eq!(
        cancelled.wait().await,
        Err(TerminalProviderError::Cancelled)
    );
    let HostFrame::Request {
        generation: actual,
        id,
        request,
    } = connection.peer.next().await
    else {
        panic!("expected exactly one submitted request");
    };
    assert_eq!(actual, generation);
    assert_eq!(id, RequestId(1));
    assert_eq!(request, spawn_request("submitted"));
    after.cancel();
    let reply = ProviderReply::Spawn {
        terminal: aleph_protocol::pty::PtySpawnResponse {
            session_id: "submitted".into(),
            shell: "sh".into(),
            seq: 0,
            rows: 24,
            cols: 80,
        },
        pid: Some(123),
    };
    connection
        .peer
        .send(ProviderFrame::Response {
            generation,
            id,
            result: Ok(reply.clone()),
        })
        .await;
    assert_eq!(submitted.wait().await, Ok(reply));
    connection.peer.stop.cancel();
    assert_eq!(connection.peer.next().await, HostFrame::Stop { generation });
    connection
        .peer
        .send(ProviderFrame::Stopped { generation })
        .await;
    assert_eq!(connection.peer.engine.await.unwrap(), Ok(()));
}

#[tokio::test]
async fn terminal_provider_stale_wire_frame_fences_generation_and_settles_unknown() {
    let mut connection = Connection::new();
    let generation = connection.peer.generation;
    let pending = connection.submit(spawn_request("pending"), CancellationToken::new());
    assert!(matches!(
        connection.peer.next().await,
        HostFrame::Request {
            id: RequestId(1),
            ..
        }
    ));
    connection
        .peer
        .send(ProviderFrame::Event {
            generation: Generation(generation + 1),
            session_id: "pending".into(),
            event: ProviderEvent::Exit {
                exit_code: Some(0),
                screen: String::new(),
            },
        })
        .await;
    assert!(
        matches!(pending.wait().await, Err(TerminalProviderError::UnknownOutcome { generation: actual, id: RequestId(1), .. }) if actual == generation)
    );
    assert!(
        matches!(connection.notifications.try_recv(), Ok(TerminalProviderNotification::Revoked { generation: actual }) if actual == generation)
    );
    assert!(connection.notifications.try_recv().is_err());
    assert!(matches!(
        connection
            .runtime
            .submit(generation, spawn_request("retry"), CancellationToken::new()),
        Err(TerminalProviderError::Unavailable(_))
    ));
    assert!(matches!(
        connection.peer.engine.await.unwrap(),
        Err(TerminalProviderError::Connection(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn terminal_provider_limits_pending_and_expires_submitted_work() {
    let mut connection = Connection::new();
    let mut pending = Vec::new();
    for index in 0..MAX_IN_FLIGHT {
        pending.push(connection.submit(
            spawn_request(&format!("pending-{index}")),
            CancellationToken::new(),
        ));
    }
    assert!(matches!(
        connection.runtime.submit(
            connection.peer.generation,
            spawn_request("over-capacity"),
            CancellationToken::new()
        ),
        Err(TerminalProviderError::Busy)
    ));
    for serial in 1..=MAX_IN_FLIGHT {
        assert!(
            matches!(connection.peer.next().await, HostFrame::Request { id, .. } if id.0 == serial as u64)
        );
    }
    time::advance(REQUEST_WAIT).await;
    for (index, ticket) in pending.into_iter().enumerate() {
        assert!(
            matches!(ticket.wait().await, Err(TerminalProviderError::UnknownOutcome { id, .. }) if id.0 == index as u64 + 1)
        );
    }
    assert!(matches!(
        connection.peer.engine.await.unwrap(),
        Err(TerminalProviderError::Connection(_))
    ));
}

#[tokio::test]
async fn terminal_provider_unconfirmed_cleanup_fences_restart_across_enable() {
    let connection = Connection::new();
    let generation = connection.peer.generation;
    connection.runtime.inner.revoke(generation, true);
    let evidence = CleanupEvidence::Unconfirmed(residual(generation, "fixture cleanup unresolved"));
    connection
        .runtime
        .inner
        .record_cleanup(generation, evidence.clone(), true);
    connection.runtime.inner.state().enabled = false;
    connection.runtime.enable().unwrap();
    assert_eq!(
        connection.runtime.ensure_ready().await,
        Err(TerminalProviderError::Unavailable(generation))
    );
    let snapshot = connection.runtime.snapshot();
    assert_eq!(snapshot.state, ProviderState::Failed);
    assert_eq!(snapshot.generation, generation);
    assert_eq!(snapshot.cleanup, Some(evidence));
}

#[cfg(unix)]
#[tokio::test]
async fn terminal_provider_stopped_receipt_requires_successful_guardian_exit() {
    use std::os::unix::process::ExitStatusExt;

    for publish_early_residual in [false, true] {
        let Connection {
            runtime,
            peer:
                TestPeer {
                    generation,
                    engine,
                    mut from_host,
                    mut to_host,
                    stop,
                    ..
                },
            ..
        } = Connection::new();
        let (finished, cleanup) = watch::channel(None);
        let identity = {
            let mut state = runtime.inner.state();
            let active = state.active.as_mut().unwrap();
            active.finished = cleanup;
            active.identity.clone()
        };
        let instance = Instance {
            inner: runtime.inner.clone(),
            identity,
            generation,
            requests: mpsc::channel(1).1,
            stop,
            retry: Arc::new(Notify::new()),
            ready: watch::channel(None).0,
            finished,
        };
        let prior = residual(generation, "child exit wait expired");
        let settle = async {
            let wire_generation = Generation(generation);
            assert_eq!(
                read_frame(&mut from_host).await.unwrap(),
                Some(HostFrame::Stop {
                    generation: wire_generation,
                })
            );
            write_frame(
                &mut to_host,
                &ProviderFrame::Stopped {
                    generation: wire_generation,
                },
            )
            .await
            .unwrap();
            let receipt = engine.await.unwrap();
            assert_eq!(receipt, Ok(()));
            if publish_early_residual {
                instance.finish(CleanupEvidence::Unconfirmed(prior.clone()), true);
            }
            instance.settle_child(
                ExitStatus::from_raw(1 << 8),
                true,
                receipt.is_ok(),
                &TerminalProviderError::Unavailable(generation),
            );
        };
        let (disabled, ()) = tokio::join!(runtime.disable(), settle);
        let error = disabled.unwrap_err();
        assert_eq!(error.generation, generation);
        if publish_early_residual {
            assert_eq!(error, prior);
        } else {
            assert!(error.detail.contains("guardian exited unsuccessfully"));
        }
        assert_eq!(
            runtime.snapshot().cleanup,
            Some(CleanupEvidence::Unconfirmed(error))
        );
        runtime.enable().unwrap();
        assert_eq!(
            runtime.ensure_ready().await,
            Err(TerminalProviderError::Unavailable(generation))
        );
        let snapshot = runtime.snapshot();
        assert_eq!(snapshot.state, ProviderState::Failed);
        assert_eq!(snapshot.generation, generation);
    }
}

#[tokio::test]
#[ignore = "set ALEPH_TASK4A_COMPANION to a compiled native companion with its default build revision"]
async fn terminal_provider_runs_from_a_verified_native_install() {
    let companion = std::env::var_os("ALEPH_TASK4A_COMPANION")
        .map(PathBuf::from)
        .expect("compiled companion path");
    let fixture = tempfile::tempdir().unwrap();
    let revision = env!("CARGO_PKG_VERSION");
    let (server, _) =
        super::super::provider_install::tests::stage(fixture.path(), revision, &companion);
    let provider = handle();
    let (sink, mut notifications) = mpsc::unbounded_channel();
    let runtime = TerminalProviderRuntime::new(
        provider.clone(),
        &TerminalConfig::default(),
        server,
        move |event| {
            let _ = sink.send(event);
        },
    )
    .unwrap();
    assert_eq!(provider.snapshot(), (ProviderState::Cold, 0));
    let (first, second) = tokio::join!(runtime.ensure_ready(), runtime.ensure_ready());
    assert_eq!(first, Ok(1));
    assert_eq!(first, second);
    assert_eq!(
        runtime.snapshot().active_revision.as_deref(),
        Some(revision)
    );
    let mut request = spawn_request("native-session");
    let ProviderRequest::Spawn(spawn) = &mut request else {
        unreachable!()
    };
    if cfg!(windows) {
        spawn.params.command = Some("cmd.exe".into());
        spawn.params.args = vec!["/D".into(), "/Q".into()];
    } else {
        spawn.params.command = Some("/bin/sh".into());
    }
    let reply = runtime
        .invoke(1, request, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        matches!(reply, ProviderReply::Spawn { terminal, pid: Some(pid) } if terminal.session_id == "native-session" && pid > 0)
    );
    assert!(matches!(
        runtime
            .invoke(
                1,
                ProviderRequest::Snapshot {
                    session_id: "native-session".into()
                },
                CancellationToken::new()
            )
            .await
            .unwrap(),
        ProviderReply::Snapshot(_)
    ));
    runtime.disable().await.unwrap();
    assert_eq!(provider.snapshot(), (ProviderState::Disabled, 1));
    assert!(
        matches!(runtime.snapshot().cleanup, Some(CleanupEvidence::Stopped { status }) if status.success())
    );
    let notifications = std::iter::from_fn(|| notifications.try_recv().ok()).collect::<Vec<_>>();
    assert!(matches!(
        notifications.as_slice(),
        [
            ..,
            TerminalProviderNotification::Revoked { generation: 1 },
            TerminalProviderNotification::Settled {
                generation: 1,
                evidence: CleanupEvidence::Stopped { .. }
            }
        ]
    ));
    assert_eq!(
        notifications
            .iter()
            .filter(|event| matches!(event, TerminalProviderNotification::Revoked { .. }))
            .count(),
        1
    );
}
