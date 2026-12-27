//! Real claims and native admission, with no external worker or global users slot.
use super::*;
use crate::agents::subagent_spawner::background_child_session_key;
use crate::gateway::{
    agent_instance::AgentInstance,
    event_emitter::EventEmitter,
    execution_engine::{ExecutionError, RunRequest, RunStatus},
    security::store::{SecurityStore, UserRole, UserStatus},
    session_manager::{SessionManager, SessionManagerConfig},
    subagents::Lease,
};
use crate::session::events::{MessageContent, SessionEvent, TurnId};
use crate::tasks::coordination::{
    CompiledLaunch, NewCoordTask, Priority, ScheduledClaim, TaskRunStatus,
};
use aleph_protocol::subagents_provider::{
    ChildHandle, ChildIdentity, ChildScope, ExecutionSettings, ModelTarget, StartChild,
};
use serde_json::json;

tokio::task_local! {
    pub(super) static USERS: SecurityStore;
}

#[tokio::test]
async fn scheduler_confirmed_failure_limits_and_backoff() {
    use crate::tasks::coordination::retry::{is_retry_eligible, read_retry_not_before};
    use crate::tasks::coordination::store::launch_tests::diamond;
    use rusqlite::Connection;
    for (limit, expected) in [(0, 1), (1, 2), (200, 21)] {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let mut graph = diamond();
        graph.tasks[0].metadata["max_retries"] = json!(limit);
        let id = store
            .commit_launch(&graph)
            .await
            .unwrap()
            .task_ids
            .remove(0);
        for attempt in 1..=expected {
            let task = store.get_task(&id).await.unwrap().unwrap();
            assert_eq!(task.status, Status::Pending);
            let claim = store
                .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
                .await
                .unwrap()
                .unwrap();
            let dispatch = store.dispatch_ref(&claim).await.unwrap();
            WorkflowScheduler::finish(
                &store,
                200,
                &claim,
                &dispatch,
                false,
                Outcome::Failed("rejected".into()),
            )
            .await
            .unwrap();
            let task = store.get_task(&id).await.unwrap().unwrap();
            assert_eq!(store.list_task_runs(&id).await.unwrap().len(), attempt);
            if attempt < expected {
                let until = read_retry_not_before(&task.metadata).unwrap();
                assert!(!is_retry_eligible(&task.metadata, until - 1));
                assert!(is_retry_eligible(&task.metadata, until));
            } else {
                assert_eq!(task.status, Status::Failed);
                assert!(store
                    .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
                    .await
                    .unwrap()
                    .is_none());
            }
        }
    }
}

struct NoReplay;

#[async_trait::async_trait]
impl ExecutionAdapter for NoReplay {
    async fn execute(
        &self,
        _: RunRequest,
        _: Arc<AgentInstance>,
        _: Arc<dyn EventEmitter + Send + Sync>,
    ) -> std::result::Result<(), ExecutionError> {
        panic!("an existing dispatch cannot execute again")
    }
    async fn launch_loop_batch_item(
        &self,
        _: RunRequest,
        _: Arc<AgentInstance>,
        _: &str,
        _: serde_json::Value,
        _: CancellationToken,
    ) -> std::result::Result<(), ExecutionError> {
        panic!("an existing dispatch cannot be sent again")
    }
    async fn cancel(&self, _: &str) -> std::result::Result<(), ExecutionError> {
        unreachable!()
    }
    async fn get_status(&self, _: &str) -> Option<RunStatus> {
        None
    }
    async fn active_run_count(&self) -> usize {
        0
    }
}

#[test]
fn notification_defers_unknown_authority_but_refuses_unattributed_work() {
    assert!(Binding::resolve_authority(FireAuthority::Unknown("storage offline".into())).is_err());
    assert!(matches!(
        Binding::resolve_authority(FireAuthority::Legacy),
        Ok(None)
    ));
}

fn users() -> SecurityStore {
    let users = SecurityStore::in_memory().unwrap();
    users
        .create_user("alice", "Alice", UserRole::Member)
        .unwrap();
    users
}

async fn fixture(dir: &std::path::Path) -> (WorkflowScheduler, DispatchGuard, CoordTask) {
    let store = Arc::new(SqliteCoordTaskStore::new(
        rusqlite::Connection::open_in_memory().unwrap(),
    ));
    store.migrate().await.unwrap();
    let sessions: Arc<dyn SessionStore> = Arc::new(
        SessionManager::new(SessionManagerConfig {
            db_path: dir.join("sessions.db"),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::Main {
        agent_id: "main".into(),
        main_key: "main".into(),
        epoch: 0,
    };
    let meta = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal("alice")),
        sessions.get_or_create(&key),
    )
    .await
    .unwrap();
    let root = key.to_key_string();
    let binding = Binding {
        key,
        principal: "alice".into(),
        scope: "personal:alice".into(),
        role: Some("member".into()),
        created_at: meta.created_at,
    };
    let grant = binding.authorize(sessions.as_ref()).await.unwrap();
    let mut launch = CompiledLaunch::new(&root, "alice", "personal:alice", "message", "revision", ("parent", true), json!({
        "manifest": {"name":"example", "steps":[{"id":"work", "agent":"worker", "prompt":"do work"}]},
        "input":"", "ordered":false, "caller_role":"member", "session_created_at":meta.created_at
    })).unwrap();
    launch.tasks.push(NewCoordTask {
        team_id: None, subject: "work".into(), description: String::new(), owner: Some("worker".into()),
        priority: Priority::Normal, blocked_by: vec![], metadata: json!({
            "workflow_run_id":launch.run_id, "workflow_step":"work", "workflow_definition_revision":"revision", "managed_by":"dispatcher"
        }),
    });
    let run = store.commit_launch(&launch).await.unwrap();
    let task = store
        .launch_tasks(&root, "alice", "personal:alice", &run.run_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let claim = store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    let dispatch = store.dispatch_ref(&claim).await.unwrap();
    let child = background_child_session_key("worker", &dispatch.dispatch_id);
    assert!(store
        .reserve_workflow_dispatch(&dispatch, &task.id, &child.to_key_string())
        .await
        .unwrap());
    let guard = DispatchGuard {
        dispatch,
        role: "worker".into(),
        effort: None,
        store: store.clone(),
        sessions: sessions.clone(),
        binding,
        grant,
    };
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::session::store::migrate_add_session_events(&conn).unwrap();
    let journal = Arc::new(
        crate::session::in_process::InProcessActorSessionService::new(Arc::new(
            crate::session::store::SqliteEventStore::new(conn),
        )),
    );
    journal.attach(child).await.unwrap();
    let scheduler = WorkflowScheduler::new(
        store,
        Arc::new(AgentRegistry::new()),
        Arc::new(NoReplay),
        sessions,
        journal,
        Arc::new(SubagentsCapability::default()),
        Arc::new(ChannelRegistry::new()),
        None,
        None,
    );
    (scheduler, guard, (*claim).clone())
}

#[tokio::test]
async fn child_completion_wakes_only_the_owning_scheduler_between_ticks() {
    use futures::FutureExt;
    USERS
        .scope(users(), async {
            let left = tempfile::tempdir().unwrap();
            let right = tempfile::tempdir().unwrap();
            let (scheduler, guard, _) = fixture(left.path()).await;
            let (other, _, _) = fixture(right.path()).await;
            for store in [&scheduler.store, &other.store] {
                // Drain the coalesced insert/claim signal before completing a child.
                assert!(store.workflow_changed().now_or_never().is_some());
                assert!(store.workflow_changed().now_or_never().is_none());
            }
            let signal = guard.completion_signal();
            drop(guard);
            signal();
            assert!(scheduler.store.workflow_changed().now_or_never().is_some());
            assert!(other.store.workflow_changed().now_or_never().is_none());
        })
        .await;
}

#[tokio::test]
async fn unsent_attempts_leave_no_pending_archive_or_unknown_marker() {
    use crate::workflow::control::{apply_step, WorkflowAction, UNKNOWN};
    USERS
        .scope(users(), async {
            for pause in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let (scheduler, guard, task) = fixture(dir.path()).await;
                let store = scheduler.store.as_ref();
                if pause {
                    assert!(apply_step(store, &task, WorkflowAction::Pause)
                        .await
                        .unwrap());
                    assert!(guard
                        .check_start(&CancellationToken::new(), 60)
                        .await
                        .is_err());
                    let current = store.get_task(&task.id).await.unwrap().unwrap();
                    assert_eq!(current.status, Status::Paused);
                    assert!(current.metadata[UNKNOWN].is_null());
                } else {
                    let claim = SqliteCoordTaskStore::workflow_claim(task).unwrap();
                    WorkflowScheduler::finish(
                        store,
                        0,
                        &claim,
                        &guard.dispatch,
                        false,
                        Outcome::TimedOut,
                    )
                    .await
                    .unwrap();
                }
                let pending: i64 = store
                    .connection_handle()
                    .lock()
                    .await
                    .query_row(
                        "SELECT COUNT(*) FROM workflow_archive_dispatches WHERE dispatch=?1",
                        [&guard.dispatch.dispatch_id],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(pending, 0);
            }
        })
        .await;
}

#[tokio::test]
async fn queued_workflow_checks_live_authority_and_claim_before_first_send() {
    for change in ["none", "revoke", "cancel", "token", "expire", "late_revoke"] {
        USERS
            .scope(users(), async {
                let dir = tempfile::tempdir().unwrap();
                let (scheduler, guard, task) = fixture(dir.path()).await;
                guard.check().await.unwrap();
                let (lease, mut received) = Lease::for_test();
                let scope = ChildScope::Session {
                    session: guard.dispatch.root.clone(),
                };
                let owner = CancellationToken::new();
                let blocker = lease.enter_child(&scope, &owner, None, 60).await.unwrap();
                let cancel = CancellationToken::new();
                let queued = lease.enter_child(
                    &scope,
                    &cancel,
                    Some(&guard),
                    if change == "expire" { 0 } else { 60 },
                );
                tokio::pin!(queued);
                assert!(futures::poll!(&mut queued).is_pending());
                match change {
                    "revoke" => USERS.with(|users| {
                        users
                            .update_user("alice", None, None, Some(UserStatus::Deactivated))
                            .unwrap();
                    }),
                    "cancel" => {
                        crate::workflow::control::cancel_step(scheduler.store.as_ref(), &task)
                            .await
                            .unwrap()
                    }
                    "token" => cancel.cancel(),
                    _ => {}
                }
                // No scheduler tick can rescue a missed check here.
                drop(blocker);
                if let Ok(_permit) = queued.await {
                    let start = StartChild {
                        child: ChildIdentity {
                            handle: ChildHandle(uuid::Uuid::new_v4()),
                            request_id: guard.dispatch.dispatch_id.clone(),
                        },
                        scope: scope.clone(),
                        input: "work".into(),
                        settings: ExecutionSettings {
                            max_turns: None,
                            timeout_ms: 60000,
                            consecutive_failure_cap: None,
                            verifier_veto_cap: 1,
                            model: ModelTarget {
                                provider: "test".into(),
                                model: "test".into(),
                                supports_streaming: false,
                            },
                            tools: vec![],
                        },
                    };
                    assert!(
                        matches!(change, "none" | "late_revoke"),
                        "{change} passed admission"
                    );
                    if change == "late_revoke" {
                        let _occupant = lease.start(start.clone(), &owner, None, 60).await.unwrap();
                        let send = lease.start(start, &cancel, Some(&guard), 60);
                        tokio::pin!(send);
                        assert!(futures::poll!(&mut send).is_pending());
                        USERS.with(|users| {
                            users
                                .update_user("alice", None, None, Some(UserStatus::Deactivated))
                                .unwrap()
                        });
                        assert!(received().is_some());
                        assert!(send.await.is_err());
                    } else {
                        lease.start(start, &cancel, Some(&guard), 60).await.unwrap();
                    }
                } else {
                    assert!(!matches!(change, "none" | "late_revoke"));
                }
                assert_eq!(received().is_some(), change == "none", "{change}");
                assert_eq!(lease.available_child_slots(&guard.dispatch.root), 1);
            })
            .await;
    }
}

#[tokio::test]
async fn restart_never_promotes_a_partial_or_unproven_answer() {
    for (label, last, expected) in [
        ("completed", "", None),
        ("completed", "partial", None),
        ("workflow_hit_max_iterations", "", None),
        ("workflow_hit_max_iterations", "partial", None),
        ("workflow_no_output", "", None),
        ("workflow_completed", "", None),
        ("workflow_completed", "  ", None),
        ("workflow_completed", "done", Some("done")),
    ] {
        USERS
            .scope(users(), async {
                let dir = tempfile::tempdir().unwrap();
                let (scheduler, guard, task) = fixture(dir.path()).await;
                let id = &guard.dispatch.dispatch_id;
                let child = background_child_session_key("worker", id);
                for text in ["intermediate", last] {
                    scheduler
                        .journal
                        .emit_event(
                            &child,
                            SessionEvent::AssistantMessage {
                                turn_id: TurnId::new_v4(),
                                content: MessageContent {
                                    text: text.into(),
                                    blocks: if text.is_empty() {
                                        vec![json!({"type":"tool_use", "id":"call", "name":"read", "input":{}})]
                                    } else { Vec::new() },
                                    thinking: None,
                                    thinking_signature: None,
                                },
                                usage: None,
                                at: 1,
                                model: None,
                                model_provider: None,
                                model_generation: None,
                            },
                        )
                        .await
                        .unwrap();
                }
                let path = dir.path().join("receipts");
                {
                    let before = SubagentsCapability::default();
                    let receipts = before.tracker().store();
                    receipts.init_and_reconcile(path.clone());
                    receipts
                        .record_intent(id, &guard.dispatch.root, "work", "worker", None, true)
                        .unwrap();
                    receipts
                        .record_terminal(id, None, label, last, true)
                        .unwrap();
                }
                scheduler
                    .capability
                    .tracker()
                    .store()
                    .init_and_reconcile(path);
                let recovered = scheduler.reconcile(&guard.dispatch).await.unwrap();
                assert_eq!(
                    recovered,
                    expected.map_or(DispatchState::Unknown, |text| DispatchState::Settled(
                        Outcome::Success(text.into())
                    )),
                    "{label} {last:?}"
                );
                assert_eq!(scheduler.tick().await.unwrap(), 0);
                let current = scheduler.store.get_task(&task.id).await.unwrap().unwrap();
                if let Some(text) = expected {
                    assert!(current.status.satisfies_dependency());
                    assert_eq!(current.result.as_deref(), Some(text));
                } else {
                    assert_eq!(current.status, Status::Paused);
                }
            })
            .await;
    }
}

#[tokio::test]
async fn expired_unsent_workflow_obeys_disabled_recovery_before_retry() {
    USERS
        .scope(users(), async {
            let dir = tempfile::tempdir().unwrap();
            let (mut scheduler, _, task) = fixture(dir.path()).await;
            let mut config = crate::Config::default();
            config.resume.enabled = false;
            scheduler.resume = Some(Arc::new(tokio::sync::RwLock::new(config)));
            scheduler.retries = 3;
            let store = &scheduler.store;
            store
                .connection_handle()
                .lock()
                .await
                .execute_batch(
                    "DELETE FROM coord_workflow_dispatches; UPDATE coord_tasks SET started_at=1;",
                )
                .unwrap();
            for _ in 0..2 {
                assert_eq!(scheduler.tick().await.unwrap(), 0);
                let current = store.get_task(&task.id).await.unwrap().unwrap();
                assert_eq!(current.status, Status::Paused);
                assert!(current.result.unwrap().contains("requires confirmation"));
                assert_eq!(store.list_task_runs(&task.id).await.unwrap().len(), 1);
            }
        })
        .await;
}

#[tokio::test]
async fn unsent_timeout_retries_wait_for_shared_recovery_capacity() {
    USERS.scope(users(), async {
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let occupied = slots.clone().acquire_owned().await.unwrap();
        let mut pending = Vec::new();
        for _ in 0..2 {
            let dir = tempfile::tempdir().unwrap();
            let (mut scheduler, _, task) = fixture(dir.path()).await;
            scheduler.recovery_slots = slots.clone();
            scheduler.capability.configure_provider(dir.path().join("aleph-server"), true, None, 1).await;
            scheduler.timeout = 1;
            scheduler.retries = 3;
            let store = &scheduler.store;
            store.connection_handle().lock().await.execute_batch(
                "DELETE FROM coord_workflow_dispatches; UPDATE coord_tasks SET started_at=unixepoch()-5;"
            ).unwrap();
            assert_eq!(scheduler.tick().await.unwrap(), 0);
            let retry = store.get_task(&task.id).await.unwrap().unwrap();
            assert_eq!(retry.status, Status::Pending, "{:?}", retry.result);
            assert_eq!(store.list_task_runs(&task.id).await.unwrap()[0].status, TaskRunStatus::Timeout);
            assert!(retry.metadata["retry_not_before"].is_number());
            store.connection_handle().lock().await.execute_batch(
                "UPDATE coord_tasks SET metadata=json_set(metadata, '$.retry_not_before', unixepoch()-1)"
            ).unwrap();
            pending.push((dir, scheduler, task.id));
        }
        for (_, scheduler, id) in &pending {
            assert_eq!(scheduler.tick().await.unwrap(), 0);
            assert_eq!(scheduler.store.list_task_runs(id).await.unwrap().len(), 1, "a timed-out recovery took a claim without capacity");
        }
        drop(occupied);
        for (_, scheduler, id) in &pending {
            // The fixture has no parent agent. Admission must release its permit on refusal.
            assert_eq!(scheduler.tick().await.unwrap(), 0);
            assert_eq!(scheduler.store.list_task_runs(id).await.unwrap().len(), 2);
            let row = scheduler.store.get_task(id).await.unwrap().unwrap();
            assert_eq!(row.status, Status::Paused);
            assert!(row.result.unwrap().contains("parent agent unavailable"));
            assert_eq!(slots.available_permits(), 1);
        }
    }).await;
}
