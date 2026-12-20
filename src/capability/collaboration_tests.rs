use super::facade::{Scope, Zahir};
use super::ownership::OwnershipTree;
use super::projection_host::ProjectionHost;
use crate::gateway::subagents::SubagentsCapability;
use crate::tools::registry::ToolHandlerRegistry;
use std::sync::Arc;

#[tokio::test]
async fn collaboration_sources_follow_registration() {
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let facade = host.facade();
    let subagents = Arc::new(SubagentsCapability::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut handlers, mut requests) = operations(subagents.clone(), dir.path()).await;
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    for (_, req) in &requests {
        let response = handlers.handle(req).await;
        assert!(
            response.error.is_none(),
            "{}: {:?}",
            req.method,
            response.error
        );
    }
    let snapshot = facade.describe(Scope {
        namespace: Some("aleph/agents".into()),
        ..Scope::default()
    });
    for name in [
        "tasks",
        "group_chat",
        "teams",
        "workflow",
        "swarm",
        "subagents",
    ] {
        assert!(
            snapshot
                .capabilities
                .iter()
                .any(|item| item.id.name == name),
            "missing source {name}"
        );
    }
    use super::event_audience::{CapabilityEventAccess, EventAudience, TrustedEventScope};
    use super::events::{CapabilityEvent, EventError, EventFilter};
    use super::provider::ProviderState;
    use crate::gateway::caller_identity::{CALLER_ROLE, CALLER_USER};
    struct Operator;
    #[async_trait::async_trait]
    impl CapabilityEventAccess for Operator {
        async fn admits(&self, record: &super::events::CapabilityEventRecord) -> bool {
            matches!(record.audience(), EventAudience::OperatorOnly)
        }
    }
    let restricted = Scope {
        visibility: super::ownership::VisibilityScope {
            principal: Some("another-user".into()),
            ..Default::default()
        },
        namespace: Some("aleph/agents".into()),
        ..Default::default()
    };
    assert!(facade.describe(restricted).capabilities.is_empty());
    let descriptions = facade.describe_collaboration(&Scope::default());
    assert_eq!(descriptions.len(), requests.len());
    assert_eq!(subagents.worker_state(), ProviderState::Cold);
    for index in 0..requests.len() {
        let (name, req) = &requests[index];
        let (descriptor, schema) = descriptions
            .iter()
            .find(|(d, _)| d.id.name == *name)
            .unwrap();
        assert_eq!(descriptor.schema.version, 1);
        assert_eq!(schema["operations"][0]["method"], req.method);
        assert_eq!(schema["scope"], "caller");
        assert_eq!(schema["events"][0]["type"], "invoked");
        let reference = super::facade::Reference {
            id: descriptor.id.clone(),
            visibility: Default::default(),
        };
        let lease = facade.resolve(reference.clone()).unwrap();
        let mut subscription = facade
            .subscribe_events(
                TrustedEventScope::from_access(Arc::new(Operator)),
                EventFilter {
                    resource: Some(descriptor.id.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        CALLER_ROLE
            .scope(Some("guest".into()), async {
                assert!(handlers.bind_operation(&req.method).is_err());
                assert!(facade.resolve(reference.clone()).is_err());
            })
            .await;
        let _ = CALLER_USER
            .scope(Some("other".into()), handlers.handle(req))
            .await;
        let bound = handlers.bind_operation(&req.method).unwrap();
        assert!(bound
            .invoke(&facade, req.clone())
            .await
            .unwrap()
            .error
            .is_none());
        let event = tokio::time::timeout(std::time::Duration::from_secs(1), subscription.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(event.event(),CapabilityEvent::CapabilityInvoked{id,operation,..} if id==&descriptor.id && operation==&req.method)
        );
        assert_eq!(event.audience(), &EventAudience::OperatorOnly);
        let foreign = handlers.bind_operation(&req.method).unwrap();
        assert!(CALLER_USER
            .scope(
                Some("another-user".into()),
                foreign.invoke(&facade, req.clone())
            )
            .await
            .is_err());
        let old = handlers.bind_operation(&req.method).unwrap();
        let (mut replacement, new_requests) = operations(subagents.clone(), dir.path()).await;
        assert!(handlers.unregister(&req.method));
        assert!(facade.resolve(reference.clone()).is_err());
        host.mount_collaboration(&mut replacement, &subagents, &Default::default())
            .await
            .unwrap();
        assert!(facade.validate_lease(&lease).is_err());
        assert!(old.invoke(&facade, req.clone()).await.is_err());
        assert!(matches!(subscription.recv().await, Err(EventError::Closed)));
        assert!(facade.resolve(reference).is_ok());
        handlers = replacement;
        requests = new_requests;
    }
    assert_eq!(subagents.worker_state(), ProviderState::Cold);
    subagents
        .configure_provider(dir.path().join("missing-server"), true, None, 1)
        .await;
    assert!(subagents
        .acquire(&tokio_util::sync::CancellationToken::new())
        .await
        .is_err());
    assert_eq!(subagents.worker_state(), ProviderState::Failed);
    let old_tree = handlers.bind_operation("subagent.tree").unwrap();
    subagents.shutdown().await;
    assert!(old_tree
        .invoke(&facade, requests.last().unwrap().1.clone())
        .await
        .is_err());
    let _ = host.close_and_await().await;
    assert!(facade.describe_collaboration(&Scope::default()).is_empty());
}

#[tokio::test]
async fn collaboration_sources_follow_registration_settings() {
    use crate::config::{backup::ConfigBackup, patcher::ConfigPatcher};
    use crate::gateway::event_bus::GatewayEventBus;
    use aleph_protocol::capability_settings::SetCapabilitySetting;
    let dir = tempfile::tempdir().unwrap();
    let config = Arc::new(tokio::sync::RwLock::new(crate::Config::default()));
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let subagents = Arc::new(SubagentsCapability::default());
    let (mut handlers, requests) = operations(subagents.clone(), dir.path()).await;
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    let facade = host.facade();
    let patcher = Arc::new(
        ConfigPatcher::new(
            config.clone(),
            dir.path().join("config.toml"),
            ConfigBackup::new(dir.path().join("backups"), 3),
        )
        .with_subagents(subagents.clone())
        .with_collaboration(&facade),
    );
    let bus = Arc::new(GatewayEventBus::new());
    config
        .write()
        .await
        .commands
        .builtin_enabled
        .insert("builtin:task_create".into(), false);
    let list = handlers::capability_settings::list(
        JsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: aleph_protocol::capability_settings::LIST_METHOD.into(),
            params: None,
            id: Some(json!(2)),
        },
        patcher.clone(),
    )
    .await;
    let rows: aleph_protocol::capability_settings::CapabilitySettingsList =
        serde_json::from_value(list.result.unwrap()).unwrap();
    let roundtable = rows
        .items
        .into_iter()
        .find(|row| row.id == "group_chat:native")
        .unwrap();
    let provider_group = super::group::provider_group_fixture();
    assert_ne!(roundtable.id, provider_group.id);
    for name in ["tasks", "group_chat", "teams", "workflow", "swarm"] {
        let id = format!("{name}:native");
        let row = super::settings::list(&patcher)
            .await
            .into_iter()
            .find(|row| row.id == id)
            .expect("missing execution setting");
        assert!(row.configured_enabled && row.effective_enabled);
        let request = &requests
            .iter()
            .find(|(source, _)| *source == name)
            .unwrap()
            .1;
        let bound = handlers.bind_operation(&request.method).unwrap();
        let edit = SetCapabilitySetting {
            id,
            enabled: false,
            revision: row.revision,
        };
        let rpc = JsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: aleph_protocol::capability_settings::SET_METHOD.into(),
            params: Some(json!(edit)),
            id: Some(json!(3)),
        };
        let receipt =
            handlers::capability_settings::set(rpc.clone(), patcher.clone(), bus.clone()).await;
        assert_eq!(receipt.result.unwrap()["outcome"], "applied");
        let stale = handlers::capability_settings::set(rpc, patcher.clone(), bus.clone()).await;
        assert_eq!(
            stale.error.unwrap().code,
            crate::gateway::protocol::REVISION_CONFLICT
        );
        assert!(!facade
            .describe(Scope::default())
            .capabilities
            .iter()
            .any(|d| d.id == super::collaboration::id(name)));
        assert!(handlers.handle(request).await.error.is_some());
        if name == "tasks" {
            assert!(handlers
                .bind_operation("teams.workflow.approve_step")
                .is_err());
            assert!(handlers.bind_operation("teams.list").is_ok());
            let live = config.read().await;
            assert_eq!(
                live.execution
                    .collaboration_tool_enabled("workflow", Some("run")),
                Some(false)
            );
            assert_eq!(
                live.execution
                    .collaboration_tool_enabled("workflow", Some("list")),
                Some(true)
            );
            assert_eq!(
                live.execution
                    .collaboration_tool_enabled("scratchpad", None),
                Some(false)
            );
        }
        let disabled = super::settings::list(&patcher)
            .await
            .into_iter()
            .find(|row| row.id == edit.id)
            .unwrap();
        assert!(!disabled.effective_enabled && !disabled.configured_enabled);
        assert_ne!(disabled.revision, edit.revision);
        assert!(super::settings::set(
            &patcher,
            &bus,
            SetCapabilitySetting {
                id: edit.id,
                enabled: true,
                revision: disabled.revision
            }
        )
        .await
        .is_ok());
        assert!(bound.invoke(&facade, request.clone()).await.is_err());
        assert!(handlers.handle(request).await.error.is_none());
        assert!(!config
            .read()
            .await
            .commands
            .builtin_is_enabled("builtin:task_create"));
    }
    let _ = host.close_and_await().await;
}
use crate::gateway::{
    handlers::{self, HandlerRegistry},
    protocol::JsonRpcRequest,
};
use crate::tasks::coordination::{
    CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, NewCoordTask, Priority, ScheduledClaim,
    ScheduledRunOutcome, TaskRunStatus,
};

use serde_json::json;

async fn operations(
    subagents: Arc<SubagentsCapability>,
    dir: &std::path::Path,
) -> (HandlerRegistry, Vec<(&'static str, JsonRpcRequest)>) {
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use crate::group_chat::GroupChatOrchestrator;
    use crate::tasks::coordination::store::SqliteCoordTaskStore;
    use crate::teams::store::SqliteTeamStore;
    let mut handlers = HandlerRegistry::empty();
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.to_path_buf(),
            ..Default::default()
        })
        .unwrap(),
    );
    handlers.register("subagent.tree", move |req| {
        let subagents = subagents.clone();
        let sessions = sessions.clone();
        async move { handlers::subagent::handle_tree(req, sessions, subagents.view()).await }
    });
    let orch = Arc::new(tokio::sync::Mutex::new(GroupChatOrchestrator::new(
        Default::default(),
        &[],
    )));
    handlers.register("group_chat.list", move |req| {
        handlers::group_chat::handle_list(req, orch.clone())
    });
    let teams = Arc::new(SqliteTeamStore::new(
        rusqlite::Connection::open_in_memory().unwrap(),
    ));
    teams.migrate().await.unwrap();
    teams.insert_team_with_id("T", "T").await.unwrap();
    let tasks = Arc::new(SqliteCoordTaskStore::new(
        rusqlite::Connection::open_in_memory().unwrap(),
    ));
    tasks.migrate().await.unwrap();
    let task = tasks
        .create_task(NewCoordTask {
            team_id: Some("T".into()),
            subject: "Review".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap();
    let claim = tasks
        .claim_scheduled_task(&task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    tasks
        .settle_scheduled_run(
            &claim,
            ScheduledRunOutcome {
                status: TaskRunStatus::Completed,
                summary: Some("output".into()),
                error: None,
                update: CoordTaskUpdate {
                    status: Some(CoordTaskStatus::WaitingReview),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
    let team_list = teams.clone();
    handlers.register("teams.list", move |req| {
        handlers::teams::handle_list(req, team_list.clone())
    });
    let team_tasks = teams.clone();
    let task_list = tasks.clone();
    handlers.register("teams.list_tasks", move |req| {
        handlers::teams::handle_list_tasks(req, team_tasks.clone(), task_list.clone())
    });
    handlers.register("teams.workflow.approve_step", move |req| {
        handlers::teams::handle_workflow_approve_step(req, teams.clone(), tasks.clone())
    });
    handlers.register("swarm.preview", crate::swarm::capability::preview);
    let requests = [
        ("swarm", "swarm.preview", json!({})),
        ("group_chat", "group_chat.list", json!({})),
        ("teams", "teams.list", json!({})),
        ("tasks", "teams.list_tasks", json!({"team_id":"T"})),
        (
            "workflow",
            "teams.workflow.approve_step",
            json!({"task_id": task.id,"comment":"approved"}),
        ),
        ("subagents", "subagent.tree", json!({})),
    ]
    .into_iter()
    .map(|(name, method, params)| {
        (
            name,
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: method.into(),
                params: Some(params),
                id: Some(json!(1)),
            },
        )
    })
    .collect();
    (handlers, requests)
}

#[tokio::test]
async fn collaboration_sources_follow_registration_review_only_publishes_committed_change() {
    use super::event_audience::{CapabilityEventAccess, EventAudience, TrustedEventScope};
    use super::events::{CapabilityEvent, CapabilityEventType, EventFilter};
    struct TeamScope;
    #[async_trait::async_trait]
    impl CapabilityEventAccess for TeamScope {
        async fn admits(&self, record: &super::events::CapabilityEventRecord) -> bool {
            matches!(record.audience(),EventAudience::Team{team_id} if team_id=="T")
        }
    }
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let facade = host.facade();
    let dir = tempfile::tempdir().unwrap();
    let subagents = Arc::new(SubagentsCapability::default());
    let (mut handlers, requests) = operations(subagents.clone(), dir.path()).await;
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    let mut events = facade
        .subscribe_events(
            TrustedEventScope::from_access(Arc::new(TeamScope)),
            EventFilter {
                resource: Some(super::collaboration::id("workflow")),
                event_type: Some(CapabilityEventType::CollaborationChanged),
                actor: None,
            },
        )
        .unwrap();
    let request = &requests
        .iter()
        .find(|(name, _)| *name == "workflow")
        .unwrap()
        .1;
    let mut invalid = request.clone();
    invalid.params = Some(json!({"task_id":"unknown"}));
    assert!(handlers.handle(&invalid).await.error.is_some());
    assert!(handlers.handle(&requests[1].1).await.error.is_none());
    assert!(handlers.handle(request).await.error.is_none());
    assert!(handlers.handle(request).await.error.is_none());
    let event = tokio::time::timeout(std::time::Duration::from_secs(1), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(event.event(),CapabilityEvent::CollaborationChanged{change,operation,..} if change=="step_reviewed" && operation=="teams.workflow.approve_step")
    );
    let snapshot = facade.event_stream().snapshot().unwrap();
    assert_eq!(
        snapshot
            .records()
            .iter()
            .filter(|r| matches!(r.event(), CapabilityEvent::CollaborationChanged { .. }))
            .count(),
        1
    );
    let _ = host.close_and_await().await;
}

#[tokio::test]
async fn collaboration_sources_follow_registration_roundtable_end_uses_the_session_owner() {
    use super::event_audience::EventAudience;
    use super::events::CapabilityEvent;
    use crate::gateway::caller_identity::CALLER_USER;
    use crate::group_chat::{GroupChatOrchestrator, Persona, PersonaSource};
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let subagents = SubagentsCapability::default();
    let mut handlers = HandlerRegistry::new();
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    assert!(host
        .facade()
        .describe_collaboration(&Scope::default())
        .is_empty());
    let mut orch = GroupChatOrchestrator::new(Default::default(), &[]);
    let personas = vec![PersonaSource::Inline(Persona {
        id: "analyst".into(),
        name: "Analyst".into(),
        system_prompt: "Analyze".into(),
        provider: None,
        model: None,
        thinking_level: None,
    })];
    let (session, _) = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal("alice")),
        orch.create_session(
            personas,
            Some("private topic".into()),
            "rpc".into(),
            "rpc:direct".into(),
        ),
    )
    .await
    .unwrap();
    let orch = Arc::new(tokio::sync::Mutex::new(orch));
    handlers.register("group_chat.end", move |req| {
        handlers::group_chat::handle_end(req, orch.clone())
    });
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    let req = JsonRpcRequest::with_id(
        "group_chat.end",
        Some(json!({"session_id":session})),
        json!(1),
    );
    for (user, ok) in [("bob", false), ("alice", true), ("alice", false)] {
        let result = CALLER_USER
            .scope(Some(user.into()), handlers.handle(&req))
            .await;
        assert_eq!(result.error.is_none(), ok);
    }
    let snapshot = host.event_stream().snapshot().unwrap();
    let changes: Vec<_> = snapshot
        .records()
        .iter()
        .filter(|record| matches!(record.event(), CapabilityEvent::CollaborationChanged { .. }))
        .collect();
    assert_eq!(changes.len(), 1);
    assert!(
        matches!(changes[0].audience(),EventAudience::Principal(principal) if principal.user_id()=="alice")
    );
    assert!(!serde_json::to_string(changes[0].event())
        .unwrap()
        .contains("private topic"));
    let _ = host.close_and_await().await;
}

struct RoundOneOperator;
#[async_trait::async_trait]
impl super::event_audience::CapabilityEventAccess for RoundOneOperator {
    async fn admits(&self, record: &super::events::CapabilityEventRecord) -> bool {
        matches!(
            record.audience(),
            super::event_audience::EventAudience::OperatorOnly
        )
    }
}

fn subscribe_teams(
    facade: &super::zahir_facade::ZahirFacade,
) -> Result<super::events::ScopedEventSubscription, super::events::EventError> {
    facade.subscribe_events(
        super::event_audience::TrustedEventScope::from_access(Arc::new(RoundOneOperator)),
        super::events::EventFilter {
            resource: Some(super::collaboration::id("teams")),
            ..Default::default()
        },
    )
}

#[tokio::test]
async fn collaboration_round1_subscription_gap_never_follows_replacement() {
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let facade = host.facade();
    let subagents = Arc::new(SubagentsCapability::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut handlers, _) = operations(subagents.clone(), dir.path()).await;
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    assert!(handlers.unregister("teams.list"));
    let gap = subscribe_teams(&facade);
    let (mut replacement, _) = operations(subagents.clone(), dir.path()).await;
    host.mount_collaboration(&mut replacement, &subagents, &Default::default())
        .await
        .unwrap();
    let mut live = subscribe_teams(&facade).unwrap();
    let req = JsonRpcRequest::with_id("teams.list", Some(json!({})), json!(1));
    assert!(replacement.handle(&req).await.error.is_none());
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), live.recv())
            .await
            .unwrap()
            .is_ok()
    );
    assert!(
        matches!(gap, Err(super::events::EventError::Closed)),
        "subscription during withdrawal must fail"
    );
    let _ = host.close_and_await().await;
}

#[tokio::test]
async fn collaboration_round1_empty_remount_retires_live_registry() {
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let facade = host.facade();
    let subagents = Arc::new(SubagentsCapability::default());
    let dir = tempfile::tempdir().unwrap();
    let (mut handlers, _) = operations(subagents.clone(), dir.path()).await;
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    let bound = handlers.bind_operation("teams.list").unwrap();
    let mut old = subscribe_teams(&facade).unwrap();
    let req = JsonRpcRequest::with_id("teams.list", Some(json!({})), json!(1));
    host.mount_collaboration(
        &mut HandlerRegistry::empty(),
        &subagents,
        &Default::default(),
    )
    .await
    .unwrap();
    assert!(
        facade.describe_collaboration(&Scope::default()).is_empty(),
        "old registry retained"
    );
    assert_eq!(facade.collaboration_enabled("teams"), None);
    assert!(handlers.handle(&req).await.error.is_some());
    host.mount_collaboration(&mut handlers, &subagents, &Default::default())
        .await
        .unwrap();
    assert!(bound.invoke(&facade, req.clone()).await.is_err());
    assert!(handlers.handle(&req).await.error.is_none());
    assert!(matches!(
        old.recv().await,
        Err(super::events::EventError::Closed)
    ));
    drop(handlers);
    assert_eq!(facade.collaboration_enabled("teams"), None);
    let _ = host.close_and_await().await;
}

#[tokio::test]
async fn collaboration_cold_start_and_stop_cancels_inflight_rpc() {
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let subagents = Arc::new(SubagentsCapability::default());
    let mut handlers = HandlerRegistry::empty();
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = entered.clone();
    handlers.register("teams.list", move |_| {
        let signal = signal.clone();
        async move {
            signal.notify_one();
            std::future::pending().await
        }
    });
    let mut config = crate::Config::default().execution;
    host.mount_collaboration(&mut handlers, &subagents, &config)
        .await
        .unwrap();
    let facade = host.facade();
    let request = JsonRpcRequest {
        jsonrpc: "2.0".into(),
        method: "teams.list".into(),
        params: None,
        id: Some(json!(1)),
    };
    let active = handlers.handle(&request);
    tokio::pin!(active);
    tokio::select! { _ = entered.notified() => {}, _ = &mut active => panic!("unexpected early return") }
    config.teams_enabled = false;
    let stop = async {
        facade.apply_collaboration(&config, &mut Vec::new()).await;
    };
    let (response, _) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(active, stop)
    })
    .await
    .expect("stop left the old handler running");
    assert!(response.error.is_some());
}

#[tokio::test]
async fn collaboration_cold_start_and_stop() {
    use crate::tasks::coordination::runtime::CoordRuntime;
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let facade = host.facade();
    let subagents = Arc::new(SubagentsCapability::default());
    let (mut handlers, _) = operations(subagents.clone(), home).await;
    let mut config = crate::Config::default().execution;
    config.tasks_enabled = false;
    host.mount_collaboration(&mut handlers, &subagents, &config)
        .await
        .unwrap();
    let runtime = CoordRuntime::new(
        Some(home.join("data")),
        Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
    );
    facade.attach_coord_runtime(runtime.clone()).unwrap();
    assert!(runtime.acquire().await.is_err());
    assert!(!home.join("data/coord.db").exists());
    config.tasks_enabled = true;
    facade.apply_collaboration(&config, &mut Vec::new()).await;
    assert!(!home.join("data/coord.db").exists());
    let (a, b) = tokio::join!(runtime.acquire(), runtime.acquire());
    let a = a.unwrap();
    let b = b.unwrap();
    let row = a
        .create_task(NewCoordTask {
            team_id: Some("team".into()),
            subject: "durable".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();
    assert!(b.get_task(&row.id).await.unwrap().is_some());
    let admitted = super::collaboration::CallGuard::acquire(&facade, ["tasks"]).unwrap();
    config.tasks_enabled = false;
    {
        let mut applied = Vec::new();
        let stopping = facade.apply_collaboration(&config, &mut applied);
        tokio::pin!(stopping);
        assert!(futures::poll!(&mut stopping).is_pending());
        assert!(facade.collaboration_stop_error("tasks").is_some());
        assert!(runtime.acquire().await.is_err());
        assert!(a
            .claim_scheduled_task(&row, ScheduledClaim::Run)
            .await
            .is_err());
        drop(admitted);
        stopping.await;
    }
    assert!(a.get_task(&row.id).await.is_err());
    config.tasks_enabled = true;
    facade.apply_collaboration(&config, &mut Vec::new()).await;
    assert!(b.get_task(&row.id).await.is_err());
    let fresh = runtime.acquire().await.unwrap();
    let paused = fresh.get_task(&row.id).await.unwrap().unwrap();
    assert_eq!(paused.subject, "durable");
    assert_eq!(paused.status, CoordTaskStatus::Paused);
    assert!(paused.result.unwrap().contains("tasks disabled"));
    fresh
        .control_task(&row.id, crate::tasks::coordination::TaskControl::Resume)
        .await
        .unwrap();
    assert_eq!(
        fresh.get_task(&row.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Pending
    );
    let old_call = super::collaboration::CallGuard::acquire(&facade, ["tasks"]).unwrap();
    let old_connection = runtime.connection_weak().await;
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let (late, mut result) = tokio::sync::oneshot::channel();
    runtime.spawn_team_event(true, async move {
        entered.send(()).unwrap();
        let _ = wait.await;
        let _ = late.send(());
    });
    started.await.unwrap();
    {
        let remount = host.mount_collaboration(&mut handlers, &subagents, &config);
        tokio::pin!(remount);
        assert!(futures::poll!(&mut remount).is_pending());
        assert!(fresh.get_task(&row.id).await.is_err());
        assert!(runtime.acquire().await.is_err());
        drop(old_call);
        remount.await.unwrap();
    }
    assert!(old_connection.upgrade().is_none());
    assert!(release.send(()).is_err());
    assert_eq!(
        result.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    );
    assert!(fresh.get_task(&row.id).await.is_err());
    let replacement = runtime
        .acquire()
        .await
        .expect("replacement must accept new work");
    assert_eq!(
        replacement.get_task(&row.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Paused
    );
    replacement
        .control_task(&row.id, crate::tasks::coordination::TaskControl::Resume)
        .await
        .unwrap();
}

async fn withdraw_during_commit(close_host: bool) {
    use crate::tasks::coordination::runtime::{CoordRuntime, BEFORE_COMMIT};
    let dir = tempfile::tempdir().unwrap();
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let mut handlers = HandlerRegistry::empty();
    handlers.register("teams.list", |_| async { unreachable!() });
    handlers.register("teams.list_tasks", |_| async { unreachable!() });
    host.mount_collaboration(
        &mut handlers,
        &SubagentsCapability::default(),
        &Default::default(),
    )
    .await
    .unwrap();
    let runtime = CoordRuntime::new(
        Some(dir.path().to_owned()),
        Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
    );
    host.facade().attach_coord_runtime(runtime.clone()).unwrap();
    let old = runtime.acquire().await.unwrap();
    let task = old
        .create_task(NewCoordTask {
            team_id: Some("T".into()),
            subject: "withdraw".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();
    let retired = runtime.task_retirement();
    let (entered, mut at_commit) = tokio::sync::mpsc::unbounded_channel();
    let (release, wait) = std::sync::mpsc::channel();
    let store = old.clone();
    let claim = tokio::spawn(BEFORE_COMMIT.scope(
        Box::new(move || {
            entered.send(()).unwrap();
            let _ = wait.recv();
        }),
        async move { store.claim_scheduled_task(&task, ScheduledClaim::Run).await },
    ));
    at_commit.recv().await.unwrap();
    let close = host.clone().close_and_await();
    tokio::pin!(close);
    if close_host {
        assert!(futures::poll!(&mut close).is_pending());
    } else {
        assert!(handlers.unregister("teams.list_tasks"));
    }
    let ordered = !retired.is_cancelled();
    let denied = matches!(
        futures::poll!(old.get_task("missing")),
        std::task::Poll::Ready(Err(_))
    );
    release.send(()).unwrap();
    assert!(claim.await.unwrap().unwrap().is_some());
    assert!(close.await.source_joined);
    assert!(retired.is_cancelled());
    assert!(denied, "old handle accepted after withdrawal");
    assert!(ordered, "runtime retired inside an admitted commit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collaboration_round2_host_close_during_commit() {
    withdraw_during_commit(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collaboration_round2_last_operation_during_commit() {
    withdraw_during_commit(false).await;
}
