use super::*;

use aleph_protocol::terminal_provider::{Generation, HostFrame, ProviderFrame, RequestId};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tokio::time::{self, Duration};

use crate::capability::ownership::OwnerRef;
use crate::capability::policy_runtime::CapabilityCallContext;
use crate::capability::provider::ProviderState;
use crate::capability::special::CapabilityHandlerCall;
use crate::capability::zahir_facade::ZahirFacade;
use crate::gateway::capability_terminal_tests::terminal_tool_domain_with_config;

use super::super::provider::tests::TestPeer;

struct Fixture {
    _facade: Arc<ZahirFacade>,
    _source: Arc<TerminalCapabilitySource>,
    config: Arc<RwLock<crate::Config>>,
    manager: Arc<PtyManager>,
    peer: TestPeer,
}

impl Fixture {
    fn new() -> Self {
        let mut config = crate::Config::default();
        config.policies.terminal.enabled = true;
        let config = Arc::new(RwLock::new(config));
        let (facade, source, _, _) =
            terminal_tool_domain_with_config(Default::default(), config.clone());
        source
            .mount_terminal(Default::default(), Arc::new(GatewayEventBus::new()))
            .unwrap();
        let manager = source.manager().unwrap().clone();
        let peer = TestPeer::attach(&manager.runtime);
        Self {
            _facade: facade,
            _source: source,
            config,
            manager,
            peer,
        }
    }

    async fn request(&mut self) -> (RequestId, ProviderRequest) {
        match self.peer.next().await {
            HostFrame::Request {
                generation,
                id,
                request,
            } => {
                assert_eq!(generation, Generation(self.peer.generation));
                (id, request)
            }
            frame => panic!("expected request, got {frame:?}"),
        }
    }

    async fn reply(
        &mut self,
        id: RequestId,
        result: Result<ProviderReply, aleph_protocol::terminal_provider::ProviderFailure>,
    ) {
        self.peer
            .send(ProviderFrame::Response {
                generation: Generation(self.peer.generation),
                id,
                result,
            })
            .await;
    }

    fn start_spawn(
        &self,
        config: crate::config::TerminalConfig,
    ) -> JoinHandle<Result<PtySpawnResponse, TerminalProviderError>> {
        let manager = self.manager.clone();
        let call = Arc::new(CapabilityHandlerCall::new(
            CapabilityCallContext::from_trusted_parts(
                OwnerRef::Runtime,
                Some("owner".into()),
                None,
                None,
                None,
                "terminal-test".into(),
            ),
            Vec::new(),
        ));
        tokio::spawn(async move {
            manager
                .spawn(
                    Default::default(),
                    Some("owner".into()),
                    config,
                    CancellationToken::new(),
                    call,
                )
                .await
        })
    }

    async fn begin_spawn(
        &mut self,
    ) -> (
        JoinHandle<Result<PtySpawnResponse, TerminalProviderError>>,
        RequestId,
        String,
    ) {
        let task = self.start_spawn(Default::default());
        let (id, request) = self.request().await;
        let ProviderRequest::Spawn(spawn) = request else {
            panic!("expected spawn: {request:?}")
        };
        (task, id, spawn.session_id)
    }

    async fn launched(&mut self, request: RequestId, id: &str) {
        self.reply(
            request,
            Ok(ProviderReply::Spawn {
                terminal: PtySpawnResponse {
                    session_id: id.into(),
                    shell: "shell".into(),
                    seq: 0,
                    rows: 24,
                    cols: 80,
                },
                pid: Some(std::process::id()),
            }),
        )
        .await;
    }

    async fn spawn(&mut self) -> String {
        let (task, request, id) = self.begin_spawn().await;
        self.launched(request, &id).await;
        complete(task).await.unwrap();
        id
    }

    async fn natural_exit(&mut self, id: &str, code: u32, screen: &str) {
        self.peer
            .send(ProviderFrame::Event {
                generation: Generation(self.peer.generation),
                session_id: id.into(),
                event: ProviderEvent::Exit {
                    exit_code: Some(code),
                    screen: screen.into(),
                },
            })
            .await;
    }

    fn resize(
        &self,
        id: &str,
        connection: &str,
        dims: (u16, u16),
        cancel: CancellationToken,
    ) -> JoinHandle<Result<ProviderReply, TerminalProviderError>> {
        let manager = self.manager.clone();
        let generation = self.peer.generation;
        let (id, connection) = (id.to_owned(), connection.to_owned());
        tokio::spawn(async move {
            manager
                .resize(generation, id, Some(connection), dims, cancel)
                .await
        })
    }

    async fn resize_request(&mut self, session_id: &str, (rows, cols): (u16, u16)) -> RequestId {
        let (id, request) = self.request().await;
        assert_eq!(
            request,
            ProviderRequest::Resize {
                session_id: session_id.into(),
                rows,
                cols
            }
        );
        id
    }

    async fn apply_size(
        &mut self,
        id: &str,
        connection: &str,
        dims: (u16, u16),
        expected: (u16, u16),
    ) {
        let result = self.resize(id, connection, dims, CancellationToken::new());
        let request = self.resize_request(id, expected).await;
        self.reply(request, Ok(ProviderReply::Resize)).await;
        assert_eq!(complete(result).await, Ok(ProviderReply::Resize));
    }
}

async fn complete<T>(task: JoinHandle<T>) -> T {
    time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap()
}

async fn until(mut condition: impl FnMut() -> bool) {
    time::timeout(Duration::from_secs(2), async {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("condition must be reached");
}

fn assert_row(id: &str, outcome: &str, code: Option<i32>, screen: &str) {
    let row = process_journal::lookup_pty(id).expect("Core journal row");
    assert_eq!(row.record.outcome.as_deref(), Some(outcome));
    assert_eq!(row.record.exit_code, code);
    assert_eq!(row.record.pid, Some(std::process::id()));
    assert!(
        row.recorded_output.contains(screen),
        "{}",
        row.recorded_output
    );
}

#[tokio::test(start_paused = true)]
async fn terminal_idle_waits_for_early_exit_spawn_settlement() {
    let _journal = process_journal::test_gate();
    let root = tempfile::tempdir().unwrap();
    process_journal::init_and_reconcile(root.path().to_owned());
    let mut fixture = Fixture::new();
    fixture.manager.update_idle_timeout(1);
    let (task, request, id) = fixture.begin_spawn().await;
    fixture.natural_exit(&id, 0, "exited during spawn").await;
    assert!(
        time::timeout(Duration::from_secs(2), fixture.peer.stopped())
            .await
            .is_err()
    );
    assert_eq!(fixture.manager.snapshot().state, ProviderState::Ready);
    assert!(fixture
        .manager
        .sessions()
        .active
        .get(&id)
        .is_some_and(|session| session.natural_exit.is_some()));

    fixture.launched(request, &id).await;
    complete(task).await.unwrap();
    assert!(!fixture.manager.sessions().active.contains_key(&id));
    time::timeout(Duration::from_secs(3), fixture.peer.stopped())
        .await
        .unwrap();
    assert_eq!(fixture.manager.snapshot().state, ProviderState::Stopping);
}

#[tokio::test]
async fn terminal_journal_preserves_exact_exit_before_publication_and_cleanup() {
    let _journal = process_journal::test_gate();
    let root = tempfile::tempdir().unwrap();
    process_journal::init_and_reconcile(root.path().to_owned());
    for mode in ["normal", "approved", "refused", "revoked"] {
        let mut fixture = Fixture::new();
        let mut events = fixture.manager.bus.subscribe();
        let (task, request, id) = fixture.begin_spawn().await;
        let config = fixture.config.clone();
        let mut guard = config.write().await;
        fixture.launched(request, &id).await;
        let screen = format!("last screen {mode}");
        if mode == "normal" {
            drop(guard);
            complete(task).await.unwrap();
            fixture.natural_exit(&id, 7, &screen).await;
        } else {
            fixture.natural_exit(&id, 7, &screen).await;
            until(|| {
                fixture
                    .manager
                    .sessions()
                    .active
                    .get(&id)
                    .is_some_and(|s| s.natural_exit.is_some())
            })
            .await;
            if mode == "refused" {
                guard.policies.terminal.enabled = false;
            }
            if mode == "revoked" {
                fixture
                    .manager
                    .runtime
                    .reclaim_generation(fixture.peer.generation);
                fixture
                    .manager
                    .receive(TerminalProviderNotification::Revoked {
                        generation: fixture.peer.generation,
                    });
                fixture
                    .manager
                    .receive(TerminalProviderNotification::Settled {
                        generation: fixture.peer.generation,
                        evidence: CleanupEvidence::Unconfirmed(TerminalResidual {
                            generation: fixture.peer.generation,
                            detail: "unconfirmed fixture cleanup".into(),
                        }),
                    });
            }
            drop(guard);
            assert_eq!(complete(task).await.is_ok(), mode == "approved");
        }
        until(|| {
            process_journal::lookup_pty(&id).is_some_and(|row| row.record.exit_code == Some(7))
        })
        .await;
        assert_row(&id, "exited", Some(7), &screen);
        fixture.natural_exit(&id, 9, "duplicate exit").await;
        fixture.manager.retire(
            fixture.peer.generation,
            &id,
            Some((Verdict::Killed, "later cleanup")),
        );
        assert_row(&id, "exited", Some(7), &screen);
        if matches!(mode, "normal" | "approved") {
            let frame = time::timeout(Duration::from_secs(2), events.recv())
                .await
                .unwrap()
                .unwrap();
            let frame: Value = serde_json::from_str(&frame).unwrap();
            assert_eq!(frame["topic"], PTY_EXIT_TOPIC);
            assert_eq!(frame["data"]["exit_code"], 7);
            assert!(fixture.manager.owner_of(&id).admits(Some("owner")));
            assert!(!fixture.manager.owner_of(&id).admits(Some("other")));
        } else {
            assert!(matches!(
                fixture.manager.owner_of(&id),
                SessionOwner::Unknown
            ));
        }
        assert!(
            events.try_recv().is_err(),
            "at most one public exit for {mode}"
        );
    }
}

#[tokio::test]
async fn terminal_unpublished_spawn_waits_for_capacity_and_settles_its_only_close() {
    let _journal = process_journal::test_gate();
    let root = tempfile::tempdir().unwrap();
    process_journal::init_and_reconcile(root.path().to_owned());
    let mut fixture = Fixture::new();
    let (task, request, id) = fixture.begin_spawn().await;
    let config = fixture.config.clone();
    let mut guard = config.write().await;
    fixture.launched(request, &id).await;
    let capacity = fixture.peer.exhaust_capacity().await;
    guard.policies.terminal.enabled = false;
    drop(guard);
    until(|| {
        fixture
            .manager
            .sessions()
            .active
            .get(&id)
            .is_some_and(|s| !s.spawn_pending)
    })
    .await;
    assert!(!task.is_finished(), "retained spawn still owes cleanup");
    assert!(process_journal::lookup_pty(&id)
        .unwrap()
        .record
        .outcome
        .is_none());
    assert!(fixture
        .manager
        .list(Some("owner"), None)
        .sessions
        .is_empty());
    drop(capacity);
    let (request, frame) = fixture.request().await;
    assert_eq!(
        frame,
        ProviderRequest::Close {
            session_id: id.clone()
        }
    );
    fixture
        .reply(
            request,
            Ok(ProviderReply::Close {
                screen: "compensated close".into(),
            }),
        )
        .await;
    assert!(complete(task).await.is_err());
    assert_row(&id, "killed", None, "compensated close");
    assert_eq!(fixture.manager.snapshot().state, ProviderState::Ready);
}

#[tokio::test]
async fn terminal_unconfirmed_compensation_reclaims_generation_without_resending_close() {
    let _journal = process_journal::test_gate();
    let root = tempfile::tempdir().unwrap();
    process_journal::init_and_reconcile(root.path().to_owned());
    let mut fixture = Fixture::new();
    let (task, request, id) = fixture.begin_spawn().await;
    let config = fixture.config.clone();
    let mut guard = config.write().await;
    fixture.launched(request, &id).await;
    guard.policies.terminal.enabled = false;
    drop(guard);
    let (request, frame) = fixture.request().await;
    assert_eq!(
        frame,
        ProviderRequest::Close {
            session_id: id.clone()
        }
    );
    fixture
        .reply(
            request,
            Err(
                aleph_protocol::terminal_provider::ProviderFailure::CleanupFailure {
                    message: "companion could not confirm Close".into(),
                },
            ),
        )
        .await;
    let generation = fixture.peer.generation;
    assert_eq!(
        fixture.peer.next().await,
        HostFrame::Stop {
            generation: Generation(generation)
        }
    );
    assert!(complete(task).await.is_err());
    assert_eq!(fixture.manager.snapshot().state, ProviderState::Stopping);
    assert!(process_journal::lookup_pty(&id)
        .unwrap()
        .record
        .outcome
        .is_none());
    fixture
        .peer
        .send(ProviderFrame::Stopped {
            generation: Generation(generation),
        })
        .await;
    assert_eq!(complete(fixture.peer.engine).await, Ok(()));
    fixture
        .manager
        .receive(TerminalProviderNotification::Settled {
            generation,
            evidence: CleanupEvidence::Unconfirmed(TerminalResidual {
                generation,
                detail: "fixture has no native process receipt".into(),
            }),
        });
    assert_row(&id, "settled_unknown", None, "could not verify");
}

#[tokio::test]
async fn terminal_resize_drop_before_writer_admission_cancels_only_the_queued_request() {
    let _journal = process_journal::test_gate();
    let root = tempfile::tempdir().unwrap();
    process_journal::init_and_reconcile(root.path().to_owned());
    let mut fixture = Fixture::new();
    let session_id = fixture.spawn().await;
    let initial = (40, 100);
    fixture
        .apply_size(&session_id, "owner", initial, initial)
        .await;
    let gate = fixture.manager.sessions().active[&session_id]
        .viewport
        .gate
        .clone();
    let parent = CancellationToken::new();
    let generation = fixture.peer.generation;
    let mut abandoned = Box::pin(fixture.manager.resize(
        generation,
        session_id.clone(),
        Some("owner".into()),
        (20, 60),
        parent.clone(),
    ));
    // On this current-thread runtime, polling once queues the request without
    // yielding to the writer. The retained task has already taken the gate.
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(abandoned.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert!(gate.try_lock().is_err());
    drop(abandoned);
    assert!(!parent.is_cancelled());

    let snapshot = ProviderRequest::Snapshot {
        session_id: session_id.clone(),
    };
    let ticket = fixture
        .manager
        .runtime
        .submit(generation, snapshot.clone(), parent.clone())
        .unwrap();
    // The snapshot is a FIFO barrier. Any abandoned Resize would appear first.
    let (request_id, request) = fixture.request().await;
    assert_eq!(request, snapshot);
    assert_eq!(request_id, RequestId(3));
    let screen = aleph_protocol::pty::PtyAttachResponse {
        seq: 1,
        rows: initial.0,
        cols: initial.1,
        patch: Default::default(),
        scrollback_len: 0,
    };
    fixture
        .reply(request_id, Ok(ProviderReply::Snapshot(screen.clone())))
        .await;
    assert_eq!(ticket.wait().await, Ok(ProviderReply::Snapshot(screen)));
    let _ordered = time::timeout(Duration::from_secs(2), gate.lock_owned())
        .await
        .unwrap();
    let sessions = fixture.manager.sessions();
    assert_eq!(
        sessions.active[&session_id].viewport.committed,
        HashMap::from([("owner".into(), initial)])
    );
}

#[tokio::test]
async fn terminal_resize_orders_disconnect_and_commits_only_acknowledged_viewports() {
    let _journal = process_journal::test_gate();
    let root = tempfile::tempdir().unwrap();
    process_journal::init_and_reconcile(root.path().to_owned());
    let mut fixture = Fixture::new();
    let first = fixture.spawn().await;
    let second = fixture.spawn().await;
    fixture
        .apply_size(&first, "surviving", (40, 100), (40, 100))
        .await;
    fixture
        .apply_size(&first, "departing", (20, 60), (20, 60))
        .await;
    let held = fixture.peer.exhaust_capacity().await;
    let failed = fixture.resize(&first, "unsubmitted", (10, 30), CancellationToken::new());
    assert_eq!(complete(failed).await, Err(TerminalProviderError::Busy));
    drop(held);

    let cancelling = CancellationToken::new();
    let resize = fixture.resize(&first, "surviving", (36, 96), cancelling.clone());
    let submitted = fixture.resize_request(&first, (20, 60)).await;
    cancelling.cancel();
    resize.abort();
    fixture.manager.release_conn("departing");
    fixture
        .apply_size(&second, "independent", (50, 110), (50, 110))
        .await;
    fixture.reply(submitted, Ok(ProviderReply::Resize)).await;
    let recomputed = fixture.resize_request(&first, (36, 96)).await;
    let later = fixture.resize(&first, "surviving", (44, 106), CancellationToken::new());
    fixture.reply(recomputed, Ok(ProviderReply::Resize)).await;
    let updated = fixture.resize_request(&first, (44, 106)).await;
    fixture.reply(updated, Ok(ProviderReply::Resize)).await;
    assert_eq!(complete(later).await, Ok(ProviderReply::Resize));
    let sessions = fixture.manager.sessions();
    assert_eq!(
        sessions.active[&first].viewport.committed,
        HashMap::from([("surviving".into(), (44, 106))])
    );
    assert_eq!(
        sessions.active[&second].viewport.committed["independent"],
        (50, 110)
    );
}

#[tokio::test]
async fn worktree_pty_ownership_concurrent_full_scope_replaces_each_session_once() {
    let mut fixture = Fixture::new();
    let first = fixture.spawn().await;
    let second = fixture.spawn().await;
    let config = crate::config::TerminalConfig {
        max_sessions: 2,
        ..Default::default()
    };
    let a = fixture.start_spawn(config.clone());
    let (close_a, request) = fixture.request().await;
    assert!(matches!(request, ProviderRequest::Close { session_id } if session_id == first));
    let b = fixture.start_spawn(config);
    let (close_b, request) = fixture.request().await;
    assert!(matches!(request, ProviderRequest::Close { session_id } if session_id == second));
    for close in [close_b, close_a] {
        fixture
            .reply(
                close,
                Ok(ProviderReply::Close {
                    screen: String::new(),
                }),
            )
            .await;
        let (request, ProviderRequest::Spawn(spawn)) = fixture.request().await else {
            panic!("expected one launch per eviction");
        };
        fixture.launched(request, &spawn.session_id).await;
    }
    let ids = [
        complete(a).await.unwrap().session_id,
        complete(b).await.unwrap().session_id,
    ];
    let sessions = fixture.manager.sessions();
    assert_eq!(sessions.active.len(), 2);
    assert!(ids.iter().all(|id| sessions.active.contains_key(id)));
}

#[tokio::test]
async fn worktree_pty_ownership_dropped_eviction_holds_slot_until_close_failure() {
    let mut fixture = Fixture::new();
    let original = fixture.spawn().await;
    let config = crate::config::TerminalConfig {
        max_sessions: 1,
        ..Default::default()
    };
    let task = fixture.start_spawn(config.clone());
    let (close, request) = fixture.request().await;
    assert!(matches!(request, ProviderRequest::Close { session_id } if session_id == original));
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(complete(fixture.start_spawn(config.clone())).await.is_err());
    fixture
        .reply(
            close,
            Err(
                aleph_protocol::terminal_provider::ProviderFailure::NativeFailure {
                    message: "close failed".into(),
                },
            ),
        )
        .await;
    until(|| fixture.manager.sessions().evictions.is_empty()).await;
    let retry = fixture.start_spawn(config);
    let (close, request) = fixture.request().await;
    assert!(matches!(request, ProviderRequest::Close { session_id } if session_id == original));
    fixture
        .reply(
            close,
            Ok(ProviderReply::Close {
                screen: String::new(),
            }),
        )
        .await;
    let (request, ProviderRequest::Spawn(spawn)) = fixture.request().await else {
        panic!("expected replacement after retry");
    };
    fixture.launched(request, &spawn.session_id).await;
    complete(retry).await.unwrap();
}

#[tokio::test]
async fn worktree_pty_ownership_independent_launches_do_not_wait_for_settlement() {
    let mut fixture = Fixture::new();
    let (first, request, id) = fixture.begin_spawn().await;
    let (second, next, other) = time::timeout(Duration::from_secs(2), fixture.begin_spawn())
        .await
        .expect("an outstanding spawn must not hold a global gate");
    fixture.launched(next, &other).await;
    assert_eq!(complete(second).await.unwrap().session_id, other);
    fixture.launched(request, &id).await;
    assert_eq!(complete(first).await.unwrap().session_id, id);
}

#[tokio::test]
async fn worktree_lifecycle_guards_close_only_matching_terminal_after_provider_ack() {
    let mut fixture = Fixture::new();
    let id = fixture.spawn().await;
    let legacy = fixture.spawn().await;
    let tree = WorktreeId("a".into());
    let manager = fixture.manager.clone();
    {
        let mut sessions = manager.sessions();
        let session = sessions.active.get_mut(&id).unwrap();
        session.owner = SessionOwner::Known {
            created_by: Some("owner".into()),
            worktree_id: Some(tree.clone()),
        };
        session.info.as_mut().unwrap().worktree_id = Some(tree.clone());
        session.spawn_pending = true;
    }
    assert!(!manager.stop_worktree("owner", &tree).await);
    manager
        .sessions()
        .active
        .get_mut(&id)
        .unwrap()
        .spawn_pending = false;
    let stop = tokio::spawn(async move { manager.stop_worktree("owner", &tree).await });
    let (request, frame) = fixture.request().await;
    assert_eq!(
        frame,
        ProviderRequest::Close {
            session_id: id.clone()
        }
    );
    assert!(!stop.is_finished());
    fixture
        .reply(
            request,
            Ok(ProviderReply::Close {
                screen: String::new(),
            }),
        )
        .await;
    assert!(complete(stop).await);
    let sessions = fixture.manager.sessions();
    assert!(!sessions.active.contains_key(&id));
    assert!(sessions.active.contains_key(&legacy));
}

#[tokio::test]
async fn worktree_pty_ownership_filters_generation_list_and_exit_cache() {
    let mut fixture = Fixture::new();
    let id = fixture.spawn().await;
    let legacy = fixture.spawn().await;
    let tree = WorktreeId("a".into());
    let other = WorktreeId("b".into());
    let manager = &fixture.manager;
    // Exercise the lookup boundary independently of the project database.
    {
        let mut sessions = manager.sessions();
        let session = sessions.active.get_mut(&id).unwrap();
        session.owner = SessionOwner::Known {
            created_by: Some("owner".into()),
            worktree_id: Some(tree.clone()),
        };
        session.info.as_mut().unwrap().worktree_id = Some(tree.clone());
    }
    let owner = Some("owner");
    let ids = |tree| {
        manager
            .list(owner, tree)
            .sessions
            .into_iter()
            .map(|row| row.session_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(None), vec![legacy]);
    assert_eq!(ids(Some(&tree)), vec![id.clone()]);
    assert!(ids(Some(&other)).is_empty());
    assert!(manager.list(Some("other"), Some(&tree)).sessions.is_empty());
    assert_eq!(
        manager.owned_generation(&id, owner, Some(&tree)),
        Some(fixture.peer.generation)
    );
    assert_eq!(manager.owned_generation(&id, owner, Some(&other)), None);
    assert_eq!(manager.owned_generation(&id, owner, None), None);
    fixture.natural_exit(&id, 0, "done").await;
    until(|| {
        fixture
            .manager
            .owned_generation(&id, owner, Some(&tree))
            .is_none()
    })
    .await;
    assert!(fixture
        .manager
        .owner_of(&id)
        .matches_scope(owner, Some(&tree)));
    assert!(!fixture.manager.owner_of(&id).matches_scope(owner, None));
    let manager = &fixture.manager;
    assert!(manager.list(owner, Some(&tree)).exited);
    assert!(!manager.list(owner, None).exited);
    assert!(!manager.list(owner, Some(&other)).exited);
    assert!(!manager.list(Some("other"), Some(&tree)).exited);
}

#[test]
fn worktree_pty_ownership_marker_writes_follow_session_order_per_tree() {
    use crate::projects::ProjectStore;
    use rusqlite::Connection;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("projects.sqlite");
    let store = ProjectStore::new(Connection::open(&db).unwrap());
    store.create_schema().unwrap();
    Connection::open(&db).unwrap().execute_batch(
        "INSERT INTO projects(id,name,created_at,updated_at,last_used_at) VALUES('p','test',1,1,1);
         INSERT INTO worktrees(id,project_id,creator_id,title,repository,path,branch,base_ref,base_commit,state,revision)
         VALUES('a','p','owner','A','/repo','/a','a','main','commit','ready',1);",
    ).unwrap();
    let owner = |id: &str| SessionOwner::Known {
        created_by: Some("owner".into()),
        worktree_id: Some(WorktreeId(id.into())),
    };
    let mut sessions = Sessions::default();
    for exited in [true, false] {
        let first = sessions.marker_write(&owner("a"), exited).unwrap();
        let second = sessions.marker_write(&owner("a"), !exited).unwrap();
        let other = sessions.marker_write(&owner("b"), true).unwrap();
        assert!(other.previous.is_none());
        assert!(first.previous.is_none());
        assert!(second.previous.is_some());
        let (tx, rx) = mpsc::channel();
        let store = &store;
        std::thread::scope(|scope| {
            // Start the later write first, as if the earlier thread had been
            // descheduled just after releasing the session table.
            scope.spawn(move || {
                second.persist(Some(store));
                tx.send(()).unwrap();
            });
            assert_eq!(
                rx.recv_timeout(Duration::from_millis(50)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            first.persist(Some(store));
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
        });
        assert_eq!(
            store
                .terminal_exited("owner", &WorktreeId("a".into()))
                .unwrap(),
            !exited
        );
    }
}
