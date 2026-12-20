use super::*;
use crate::gateway::{
    agent_instance::{AgentInstance, AgentRegistry},
    channel::{ChannelCapabilities, ChannelInfo, ChannelState, ChannelStatus},
    event_emitter::EventEmitter,
    execution_adapter::ExecutionAdapter,
    execution_engine::{ExecutionError, RunRequest, RunStatus},
    inbound_context::{InboundContext, ReplyRoute},
    security::store::{install_users_store, SecurityStore, OWNER_USER_ID},
    session_store::sqlite_backend::{SqliteSessionStore, SqliteSessionStoreConfig},
};
use crate::routing::session_key::SessionKey;
use crate::tasks::coordination::{
    store::SqliteCoordTaskStore, CompiledLaunch, CoordTask, CoordTaskStatus, CoordTaskStore,
    CoordTaskUpdate, NewCoordTask, Priority, ScheduledClaim,
};
use crate::workflow::{
    clarify::{self, ClarifyTaskMeta, CLARIFY_META_KEY, CLARIFY_OWNER},
    control::{apply_step, require_direction, WorkflowAction, LEGACY_TEST_TEXT, UNKNOWN},
};
use serde_json::json;

struct NoChildren;

#[async_trait::async_trait]
impl ExecutionAdapter for NoChildren {
    async fn execute(
        &self,
        _: RunRequest,
        _: Arc<AgentInstance>,
        _: Arc<dyn EventEmitter + Send + Sync>,
    ) -> std::result::Result<(), ExecutionError> {
        panic!("a clarification must not launch an agent")
    }
    async fn cancel(&self, _: &str) -> std::result::Result<(), ExecutionError> {
        Ok(())
    }
    async fn get_status(&self, _: &str) -> Option<RunStatus> {
        None
    }
    async fn active_run_count(&self) -> usize {
        0
    }
}

async fn tick(
    store: Arc<SqliteCoordTaskStore>,
    sessions: Arc<SqliteSessionStore>,
    channels: Arc<ChannelRegistry>,
) {
    use crate::session::{
        in_process::InProcessActorSessionService,
        store::{migrate_add_session_events, SqliteEventStore},
    };
    let events = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&events).unwrap();
    let scheduler = crate::workflow::scheduler::WorkflowScheduler::new(
        store,
        Arc::new(AgentRegistry::new()),
        Arc::new(NoChildren),
        sessions,
        Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(events),
        ))),
        Arc::new(crate::gateway::subagents::SubagentsCapability::default()),
        channels,
        None,
        None,
    );
    assert_eq!(scheduler.tick().await.unwrap(), 0);
    scheduler.notify_settled().await.unwrap();
}

async fn launch(
    store: &SqliteCoordTaskStore,
    root: &str,
    created_at: i64,
    message: &str,
) -> CoordTask {
    let scope = crate::scope::ScopeId::Personal(OWNER_USER_ID.into()).render();
    let def = serde_json::from_value(json!({"name":"question", "steps":[{
        "id":"ask", "kind":"clarify", "prompt":"Which environment?", "choices":["staging","production"]
    }]})).unwrap();
    let manifest = crate::workflow::WorkflowManifest::from_def(&def);
    let mut graph = CompiledLaunch::new(
        root,
        OWNER_USER_ID,
        &scope,
        message,
        "revision",
        ("personal", false),
        json!({"session_created_at":created_at,"manifest":manifest,"ordered":false,"input":"",
            "notification_origin": ["telegram", "123"]}),
    )
    .unwrap();
    let question = ClarifyTaskMeta {
        question: "Which environment?".into(),
        choices: vec!["staging".into(), "production".into()],
        channel_id: "telegram".into(),
        conversation_id: "123".into(),
        session_key: root.into(),
    };
    graph.tasks.push(NewCoordTask {
        team_id: None,
        subject: "ask".into(),
        description: String::new(),
        owner: Some(CLARIFY_OWNER.into()),
        priority: Priority::Normal,
        blocked_by: vec![],
        metadata: json!({"workflow_definition_revision":"revision", "workflow_step":"ask",
            "workflow_run_id":graph.run_id, CLARIFY_META_KEY:question.to_value()}),
    });
    let run = store.commit_launch(&graph).await.unwrap();
    store
        .observe_launch(root, &run.run_id)
        .await
        .unwrap()
        .remove(0)
}

fn reply(key: SessionKey) -> InboundContext {
    let mut message = cb_message();
    message.id = MessageId::new("answer");
    message.text = "2".into();
    let route = ReplyRoute::new(message.channel_id.clone(), message.conversation_id.clone());
    let mut ctx = InboundContext::new(message, route, key).authorize();
    ctx.sender_user_id = Some(OWNER_USER_ID.into());
    ctx
}

#[tokio::test]
async fn confirmed_question_survives_reopen_and_only_the_launch_user_can_answer_once() {
    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    install_users_store(Arc::new(SecurityStore::in_memory().unwrap()));
    let temp = tempfile::tempdir().unwrap();
    let sessions = Arc::new(
        SqliteSessionStore::new(SqliteSessionStoreConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::main("test");
    let session = sessions.get_or_create(&key).await.unwrap();
    let open = || {
        SqliteCoordTaskStore::new(rusqlite::Connection::open(temp.path().join("tasks.db")).unwrap())
    };
    let store = Arc::new(open());
    store.migrate().await.unwrap();
    sessions
        .set_source_channel(&key, "telegram", Some("123"))
        .await
        .unwrap();
    let task = launch(&store, &session.key, session.created_at, "confirmed").await;
    let channels = Arc::new(ChannelRegistry::new());
    let (replies, mut sent) = tokio::sync::mpsc::unbounded_channel();
    channels
        .register(Box::new(RecordingReplyChannel {
            info: ChannelInfo {
                id: ChannelId::new("telegram"),
                name: "Workflow test".into(),
                channel_type: "test".into(),
                status: ChannelStatus::Connected,
                capabilities: ChannelCapabilities::default(),
            },
            state: ChannelState::new(8),
            replies,
        }))
        .await;
    tick(store.clone(), sessions.clone(), channels.clone()).await;
    let message = sent.try_recv().unwrap();
    assert_eq!(message.conversation_id.as_str(), "123");
    assert!(message.text.contains("2. production"));
    drop(store);

    let store = Arc::new(open());
    store.migrate().await.unwrap();
    tick(store.clone(), sessions.clone(), channels.clone()).await;
    let scope = crate::scope::ScopeId::Personal(OWNER_USER_ID.into()).render();
    for (principal, scope, created_at) in [
        ("other", scope.as_str(), session.created_at),
        (OWNER_USER_ID, "other", session.created_at),
        (OWNER_USER_ID, scope.as_str(), session.created_at + 1),
    ] {
        assert!(store
            .scoped_workflow_questions(&session.key, principal, scope, created_at)
            .await
            .unwrap()
            .is_empty());
    }
    let router = InboundMessageRouter::new(
        channels.clone(),
        Arc::new(SqlitePairingStore::in_memory().unwrap()),
        RoutingConfig::default(),
    )
    .with_session_store(sessions.clone())
    .with_workflow_clarify(store.clone(), Arc::new(tokio::sync::Notify::new()));
    let mut invalid = reply(key.clone());
    invalid.is_authorized = false;
    assert!(!router.try_intercept_hitl(&invalid).await);
    invalid.is_authorized = true;
    invalid.sender_user_id = Some("someone-else".into());
    assert!(!router.try_intercept_hitl(&invalid).await);
    invalid.sender_user_id = None;
    assert!(!router.try_intercept_hitl(&invalid).await);
    let mut wrong = reply(key.clone());
    wrong.reply_route.channel_id = ChannelId::new("other");
    assert!(!router.try_intercept_hitl(&wrong).await);
    let mut wrong = reply(key.clone());
    wrong.reply_route.conversation_id = ConversationId::new("other");
    assert!(!router.try_intercept_hitl(&wrong).await);
    assert!(
        !router
            .try_intercept_hitl(&reply(SessionKey::main("other")))
            .await
    );
    let ctx = reply(key);
    assert!(router.try_intercept_hitl(&ctx).await);
    assert!(!router.try_intercept_hitl(&ctx).await);
    let done = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(done.status, CoordTaskStatus::Completed);
    assert_eq!(done.result.as_deref(), Some("production"));
    assert!(sent.try_recv().is_err());
    drop(router);
    drop(store);
    let reopened = Arc::new(open());
    reopened.migrate().await.unwrap();
    let peer = Arc::new(open());
    peer.migrate().await.unwrap();
    tokio::join!(
        tick(reopened.clone(), sessions.clone(), channels.clone()),
        tick(peer, sessions.clone(), channels.clone()),
    );
    let summary = sent.try_recv().unwrap();
    assert_eq!(summary.conversation_id.as_str(), "123");
    assert!(summary.text.contains("1 completed"));
    assert!(!summary.text.contains("production"));
    drop(reopened);
    let reopened = Arc::new(open());
    reopened.migrate().await.unwrap();
    tick(reopened, sessions, channels).await;
    assert!(sent.try_recv().is_err());
}

#[tokio::test]
async fn interrupted_question_is_fenced_after_reopen_until_explicit_risk_acceptance() {
    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    install_users_store(Arc::new(SecurityStore::in_memory().unwrap()));
    let temp = tempfile::tempdir().unwrap();
    let sessions = Arc::new(
        SqliteSessionStore::new(SqliteSessionStoreConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::main("test");
    let session = sessions.get_or_create(&key).await.unwrap();
    let open = || {
        SqliteCoordTaskStore::new(rusqlite::Connection::open(temp.path().join("tasks.db")).unwrap())
    };
    let store = open();
    store.migrate().await.unwrap();
    let task = launch(&store, &session.key, session.created_at, "interrupted").await;
    let run = task.metadata["workflow_run_id"].as_str().unwrap();
    let claim = store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Clarification)
        .await
        .unwrap()
        .unwrap();
    assert!(store.workflow_runs_due().await.unwrap().is_empty());
    let fresh = store.get_task(&task.id).await.unwrap().unwrap();
    assert!(clarify::clarify_delivery_pending_at(&fresh.metadata).is_some());
    store.connection_handle().lock().await.execute(
        "UPDATE coord_tasks SET metadata=json_set(metadata, '$.clarify_delivery_pending', 1) WHERE id=?1",
        [&task.id],
    ).unwrap();
    let stale = store.get_task(&task.id).await.unwrap().unwrap();
    drop(store);
    let store = Arc::new(open());
    store.migrate().await.unwrap();
    let channels = Arc::new(ChannelRegistry::new());
    tick(store.clone(), sessions.clone(), channels.clone()).await;
    let router = InboundMessageRouter::new(
        channels.clone(),
        Arc::new(SqlitePairingStore::in_memory().unwrap()),
        RoutingConfig::default(),
    )
    .with_session_store(sessions.clone())
    .with_workflow_clarify(store.clone(), Arc::new(tokio::sync::Notify::new()));
    assert!(!router.try_intercept_hitl(&reply(key.clone())).await);
    let unknown = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(unknown.status, CoordTaskStatus::Paused);
    assert_eq!(unknown.metadata[UNKNOWN], claim.claim_id().as_str());
    assert!(unknown.locked_by.is_none());
    assert!(clarify::clarify_delivery_pending_at(&unknown.metadata).is_none());
    assert!(!clarify::clarify_delivered(&unknown.metadata));
    assert!(store
        .complete_claim(
            &stale,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            }
        )
        .await
        .unwrap()
        .is_none());
    for (verb, action) in [
        ("resume", WorkflowAction::Resume),
        ("retry", WorkflowAction::Retry),
    ] {
        assert!(LEGACY_TEST_TEXT
            .scope(
                format!("{verb} {run}"),
                apply_step(store.as_ref(), &unknown, action)
            )
            .await
            .is_err());
    }
    LEGACY_TEST_TEXT
        .scope(format!("retry {run} accept-duplicate-risk"), async {
            require_direction(run, WorkflowAction::Retry, true).unwrap();
            // Even correct wording cannot manufacture a live root grant.
            assert!(apply_step(store.as_ref(), &unknown, WorkflowAction::Retry)
                .await
                .is_err());
        })
        .await;
    assert!(store.workflow_runs_due().await.unwrap().is_empty());
    // A new question with an unavailable channel cannot consume the next reply.
    let next = launch(&store, &session.key, session.created_at, "missing-channel").await;
    tick(store.clone(), sessions.clone(), channels.clone()).await;
    let refused = store.get_task(&next.id).await.unwrap().unwrap();
    assert_eq!(refused.status, CoordTaskStatus::Paused);
    assert_ne!(refused.claim_id, unknown.claim_id);
    assert!(!refused.metadata[UNKNOWN].is_null());
    assert!(!router.try_intercept_hitl(&reply(key)).await);
    tick(store.clone(), sessions, channels).await;
    assert_eq!(
        store.get_task(&next.id).await.unwrap().unwrap().claim_id,
        refused.claim_id
    );
}
