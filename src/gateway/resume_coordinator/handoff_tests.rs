use super::*;
use crate::gateway::{
    agent_instance::AgentInstanceConfig,
    caller_identity::CALLER_USER,
    event_bus::GatewayEventBus,
    event_emitter::EventEmitter,
    execution_engine::{open_fast_command, ExecutionError, RunStatus},
    handlers::resume::{resume_named_session, ResumeOutcome},
    router::DesktopChat,
    session_store::{
        file_backend::{FileSessionStore, FileSessionStoreConfig},
        SessionStore,
    },
    telecom::persisted_marker::PersistedTelecomMarker,
};
use crate::session::{
    events::{HandoffInput, MessageContent, RunEnvelopeSnapshot, RunHandoff, TurnId},
    replay::fixtures::append_candidate,
    store::{migrate_add_session_events, SqliteEventStore},
    tool_execution::ToolExecutionKey,
};
use crate::tools::descriptor::{
    ReplayContractFingerprint, ReplayPolicy, ToolCallIdentity, SCHEMA_VERSION,
};
use aleph_protocol::chat_handoff::SwitchAgent;
use std::sync::Mutex;

const SEED: TurnId = TurnId::from_u128(42);

#[derive(Default)]
struct Observed {
    runs: Mutex<Vec<(SessionId, String, String, Option<TurnId>)>>,
    checks: Mutex<Vec<(String, String)>>,
    workspace: Mutex<Option<std::path::PathBuf>>,
}

#[async_trait::async_trait]
impl ExecutionAdapter for Observed {
    async fn execute(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        _: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        let turn = AdmittedTurn::capture(&request.run_id, &request.session_key);
        assert_eq!(turn.is_some(), desktop_key(&request.session_key));
        assert!(request.is_resume());
        assert!(request.input.is_empty());
        *self.workspace.lock().unwrap() = request.workspace_path().map(ToOwned::to_owned);
        self.runs.lock().unwrap().push((
            request.session_key.clone(),
            agent.id().into(),
            request.execution_key().agent_id().into(),
            turn.and_then(|turn| turn.seed_turn_id),
        ));
        Ok(())
    }

    async fn allows_recovery_tool(
        &self,
        request: &RunRequest,
        agent: &AgentInstance,
        _: &str,
    ) -> bool {
        self.checks
            .lock()
            .unwrap()
            .push((agent.id().into(), request.execution_key().agent_id().into()));
        true
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        Err(ExecutionError::RunNotFound(run_id.into()))
    }

    async fn get_status(&self, _: &str) -> Option<RunStatus> {
        None
    }

    async fn active_run_count(&self) -> usize {
        0
    }
}

struct Chat {
    dir: tempfile::TempDir,
    key: SessionId,
    coordinator: Arc<ResumeCoordinator>,
    events: Arc<SqliteEventStore>,
    observed: Arc<Observed>,
}

async fn configured<T>(future: impl std::future::Future<Output = T>) -> T {
    use crate::providers::session_model_handle::{
        with_test_selectable_models, SelectableModelsSnapshot,
    };
    let mut config = crate::Config::default();
    config
        .providers
        .insert("relay".into(), crate::ProviderConfig::test_config("active"));
    let names: std::collections::BTreeSet<_> = config.providers.keys().cloned().collect();
    let catalog = SelectableModelsSnapshot::from_config(&config, names.clone(), &names, |_| true);
    with_test_selectable_models(Some(catalog), future).await
}

fn served() -> RunEnvelopeSnapshot {
    RunEnvelopeSnapshot {
        model_provider: Some("relay".into()),
        model: Some("active".into()),
        ..Default::default()
    }
}

impl Chat {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let sessions: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: dir.path().join("sessions"),
                ..Default::default()
            })
            .unwrap(),
        );
        let key = crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            async {
                sessions
                    .create_desktop_chat(DesktopChat::new("main").unwrap())
                    .await
            },
        )
        .await
        .unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let events = Arc::new(SqliteEventStore::new(conn));
        let observed = Arc::new(Observed::default());
        let coordinator = Arc::new(ResumeCoordinator::new(
            events.clone(),
            ResumeConfig {
                enabled: true,
                ..Default::default()
            },
            observed.clone(),
            Arc::new(AgentRegistry::new()),
            sessions,
            Arc::new(GatewayEventBus::new()),
        ));
        let chat = Self {
            dir,
            key,
            coordinator,
            events,
            observed,
        };
        chat.register("main", "alice").await;
        chat.register("work", "alice").await;
        chat
    }

    async fn register(&self, agent: &str, user: &str) {
        let config = AgentInstanceConfig {
            agent_id: agent.into(),
            workspace: self.dir.path().join(agent),
            agent_dir: self.dir.path().join("agents").join(agent),
            allowed_users: Some(vec![user.into()]),
            ..Default::default()
        };
        self.coordinator
            .agent_registry
            .register(AgentInstance::new(config, self.coordinator.session_store.clone()).unwrap())
            .await;
    }

    async fn switch(&self, agent: &str, expected_revision: u64) {
        self.coordinator
            .session_store
            .switch_chat_agent(&SwitchAgent {
                session_key: self.key.to_key_string(),
                agent_id: agent.into(),
                expected_revision,
                request_id: format!("switch-{expected_revision}"),
            })
            .await
            .unwrap();
    }

    async fn record(&self, events: &[SessionEvent]) {
        let head = self.events.load_head_seq(&self.key).await.unwrap();
        let durability = crate::session::events::batch_durability(events.iter());
        let rows: Vec<_> = events
            .iter()
            .cloned()
            .map(|event| (event, now_ms()))
            .collect();
        self.events
            .append_batch(&self.key, head + 1, &rows, None, durability)
            .await
            .unwrap();
    }

    async fn started(&self, handoff: Option<RunHandoff>) {
        self.record(&[marker(SEED, handoff.clone()), input(None), start(handoff)])
            .await;
    }

    async fn refused_unspent(&self) {
        let head = self.events.load_head_seq(&self.key).await.unwrap();
        let report = configured(self.coordinator.resume_session(&self.key))
            .await
            .unwrap();
        assert_eq!(report.refused.len(), 1);
        assert!(!report.refused[0].1.detail().is_empty());
        assert_eq!(self.events.load_head_seq(&self.key).await.unwrap(), head);
        assert!(self.observed.runs.lock().unwrap().is_empty());
    }

    async fn manual(&self) -> ResumeOutcome {
        let key = self.key.to_key_string();
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            CALLER_USER.scope(
                Some("alice".into()),
                resume_named_session(
                    &key,
                    &self.coordinator.session_store,
                    Some(&self.coordinator.agent_registry),
                ),
            ),
        )
        .await
    }

    fn executed_as(&self, agent: &str, seed: Option<TurnId>) {
        assert_eq!(
            *self.observed.runs.lock().unwrap(),
            vec![(self.key.clone(), agent.to_string(), agent.to_string(), seed)]
        );
    }
}

fn marker(turn_id: TurnId, handoff: Option<RunHandoff>) -> SessionEvent {
    SessionEvent::SeedProvenance {
        execution: Some(Box::new(crate::session::events::SeedExecution {
            run_id: "original".into(),
            workspace: crate::session::events::WorkspaceEvidence::NoWorkspace,
            envelope: served(),
        })),
        local_only: false,
        turn_id,
        source_run_id: Some("original".into()),
        loop_wakeup: None,
        handoff,
        telecom_provenance: PersistedTelecomMarker::Ordinary,
        at: now_ms(),
    }
}

fn input(author: Option<&str>) -> SessionEvent {
    user(SEED, author)
}

fn user(turn_id: TurnId, author: Option<&str>) -> SessionEvent {
    SessionEvent::UserMessage {
        turn_id,
        content: MessageContent {
            text: "work".into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        at: now_ms(),
        synthetic: false,
        author_user_id: author.map(str::to_owned),
    }
}

fn start(handoff: Option<RunHandoff>) -> SessionEvent {
    opening("original", handoff, Some(SEED))
}

fn opening(run: &str, handoff: Option<RunHandoff>, human_turn_id: Option<TurnId>) -> SessionEvent {
    SessionEvent::RunStarted {
        run_id: run.into(),
        at: now_ms(),
        project_root: None,
        workspace_evidence: None,
        envelope: Some(RunEnvelopeSnapshot {
            human_turn_id,
            handoff,
            ..served()
        }),
        telecom_provenance: PersistedTelecomMarker::Ordinary,
    }
}

fn proof(agent: &str, revision: u64) -> RunHandoff {
    RunHandoff {
        agent_id: agent.into(),
        revision,
        owner_user_id: "alice".into(),
        seed_turn_id: Some(SEED),
        input: HandoffInput::Human,
    }
}

#[tokio::test]
async fn boot_keeps_the_chat_and_recovers_the_agent_even_after_switching_back() {
    for (agent, revision) in [("main", 0), ("work", 1), ("main", 2)] {
        let chat = Chat::new().await;
        if revision >= 1 {
            chat.switch("work", 0).await;
        }
        if revision == 2 {
            chat.switch("main", 1).await;
        }
        chat.started((revision != 0).then(|| proof(agent, revision)))
            .await;
        let report = configured(chat.coordinator.resume_interrupted_runs()).await;
        assert_eq!(report.resumed, 1, "{:?}", report.refused);
        chat.executed_as(agent, (revision != 0).then_some(SEED));
    }
}

#[tokio::test]
async fn manual_resume_checks_the_bound_agent_even_when_the_creator_was_revoked() {
    let chat = Chat::new().await;
    chat.switch("work", 0).await;
    chat.started(Some(proof("work", 1))).await;
    chat.register("main", "bob").await;
    assert!(matches!(chat.manual().await, ResumeOutcome::Unavailable));
    let report = configured(chat.coordinator.resume_session(&chat.key))
        .await
        .unwrap();
    assert_eq!(report.resumed, 1, "{:?}", report.refused);
    chat.executed_as("work", Some(SEED));
}

#[tokio::test]
async fn manual_resume_rejects_revocation_of_the_bound_agent() {
    let chat = Chat::new().await;
    chat.switch("work", 0).await;
    chat.started(Some(proof("work", 1))).await;
    chat.register("work", "bob").await;
    assert!(matches!(chat.manual().await, ResumeOutcome::AgentForbidden(id) if id == "work"));
    chat.refused_unspent().await;
}

#[tokio::test]
async fn a_successor_uses_its_own_agent_without_the_predecessors_handoff() {
    let mut chat = Chat::new().await;
    chat.switch("work", 0).await;
    chat.key = chat.key.with_next_epoch();
    crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal("alice")),
        chat.coordinator.session_store.get_or_create(&chat.key),
    )
    .await
    .unwrap();
    chat.started(None).await;
    chat.register("work", "bob").await;
    assert!(matches!(chat.manual().await, ResumeOutcome::Unavailable));
    let report = configured(chat.coordinator.resume_session(&chat.key))
        .await
        .unwrap();
    assert_eq!(report.resumed, 1, "{:?}", report.refused);
    chat.executed_as("main", None);
}

#[tokio::test]
async fn directory_and_resume_openings_keep_the_seed_without_another_human_turn() {
    for run in ["original", "resumed"] {
        let chat = Chat::new().await;
        chat.switch("work", 0).await;
        chat.switch("main", 1).await;
        let saved = Some(proof("main", 2));
        chat.started(saved.clone()).await;
        let target = chat.dir.path().join("project B");
        std::fs::create_dir(&target).unwrap();
        let turn_id = TurnId::new_v4();
        let next_phase = |id| {
            let mut phase = opening(id, saved.clone(), None);
            if let SessionEvent::RunStarted {
                workspace_evidence, ..
            } = &mut phase
            {
                *workspace_evidence = Some(crate::session::events::WorkspaceEvidence::capture(
                    Some(&target),
                ));
            }
            phase
        };
        chat.record(&[
            SessionEvent::tool_call_requested(
                turn_id,
                "switch-id".into(),
                "project_manage".into(),
                serde_json::json!({"action":"switch_directory","path":target}),
                None,
            ),
            SessionEvent::ToolResult {
                turn_id,
                call_id: "switch-id".into(),
                output: crate::session::events::ToolOutput {
                    value: serde_json::json!({"cwd":target}),
                    metadata: Default::default(),
                },
                at: now_ms(),
            },
            next_phase("original"),
            next_phase(run),
        ])
        .await;
        let report = configured(chat.coordinator.resume_interrupted_runs()).await;
        assert_eq!(report.resumed, 1, "{:?}", report.refused);
        chat.executed_as("main", Some(SEED));
        assert_eq!(*chat.observed.workspace.lock().unwrap(), Some(target));
    }
}

#[tokio::test]
async fn a_second_opening_cannot_change_the_seed_or_claim_a_new_human_turn() {
    for opening in [
        opening("resumed", Some(proof("work", 1)), Some(SEED)),
        opening(
            "resumed",
            Some(RunHandoff {
                seed_turn_id: None,
                ..proof("work", 1)
            }),
            None,
        ),
        opening(
            "resumed",
            Some(RunHandoff {
                input: HandoffInput::Unverified,
                ..proof("work", 1)
            }),
            None,
        ),
    ] {
        let chat = Chat::new().await;
        chat.switch("work", 0).await;
        chat.started(Some(proof("work", 1))).await;
        chat.record(&[opening]).await;
        chat.refused_unspent().await;
    }
}

#[tokio::test]
async fn interrupted_fast_command_closes_without_replay_and_unblocks_switching() {
    use crate::gateway::continuation_lifecycle::recovery_block;
    use aleph_protocol::chat_handoff::SwitchBlock;

    for (agent, revision) in [("main", 0), ("work", 1)] {
        let chat = Chat::new().await;
        if revision == 1 {
            chat.switch("work", 0).await;
        }
        open_fast_command(
            chat.events.clone(),
            chat.key.clone(),
            proof(agent, revision),
        )
        .await;
        let before = chat.events.load_recovery_events(&chat.key).await.unwrap();
        assert_eq!(recovery_block(&before), Some(SwitchBlock::Uncertain));
        let run = reduce_recovery_run(&before).unwrap().open_run.unwrap();
        let report = if revision == 0 {
            configured(chat.coordinator.resume_interrupted_runs()).await
        } else {
            configured(chat.coordinator.resume_session(&chat.key))
                .await
                .unwrap()
        };
        assert_eq!(report.abandoned, 1, "{:?}", report.refused);
        assert_eq!(report.refused.len(), 1);
        assert!(!report.refused[0].1.detail().is_empty());
        let after = chat.events.load_recovery_events(&chat.key).await.unwrap();
        assert_eq!(recovery_block(&after), None);
        assert!(after.events.iter().any(|row| matches!(&row.event,
            SessionEvent::RunFinished { run_id, outcome: RunOutcome::Abandoned, .. } if run_id == &run.run_id)));
        assert!(!after
            .events
            .iter()
            .any(|row| matches!(row.event, SessionEvent::ResumeAttempted { .. })));
        let again = configured(chat.coordinator.resume_session(&chat.key))
            .await
            .unwrap();
        assert_eq!(again.skipped, 1);
        assert_eq!(
            chat.events.load_head_seq(&chat.key).await.unwrap(),
            after.events.last().unwrap().seq
        );
        assert!(chat.observed.checks.lock().unwrap().is_empty());
        assert!(chat.observed.runs.lock().unwrap().is_empty());
        chat.switch(if revision == 0 { "work" } else { "main" }, revision)
            .await;
    }
}

#[tokio::test]
async fn committed_compact_closes_on_first_recovery_without_replay_and_allows_switch() {
    use crate::context::compact::manual::with_compact_history;
    use crate::gateway::{
        continuation_lifecycle::recovery_block, execution_engine::interrupt_fast_compact,
    };
    use crate::session::tool_execution::ToolExecutionSettlement;

    let chat = Chat::new().await;
    let saved = proof("main", 0);
    let (turn, _) = restore_turn(
        &chat.coordinator.session_store,
        &chat.coordinator.agent_registry,
        &chat.key,
        Some(&saved),
    )
    .await
    .unwrap();
    with_compact_history(
        chat.events.clone(),
        &chat.key,
        interrupt_fast_compact(chat.key.clone(), saved, turn),
    )
    .await;
    let before = chat.events.load_recovery_events(&chat.key).await.unwrap();
    let run = reduce_recovery_run(&before).unwrap().open_run.unwrap();
    assert!(matches!(
        before.events.last().unwrap().event,
        SessionEvent::ViewFoldsCommitted { .. }
    ));

    let first = configured(chat.coordinator.resume_interrupted_runs()).await;
    assert_eq!(first.abandoned, 1, "{:?}", first.refused);
    let after = chat.events.load_recovery_events(&chat.key).await.unwrap();
    let mut added = after
        .events
        .iter()
        .skip(before.events.len())
        .map(|row| &row.event);
    assert!(matches!(
        added.next(),
        Some(SessionEvent::ToolExecutionSettled {
            settlement: ToolExecutionSettlement::Succeeded,
            ..
        })
    ));
    assert!(matches!(
        added.next(),
        Some(SessionEvent::ToolResult { .. })
    ));
    assert!(
        matches!(added.next(), Some(SessionEvent::RunFinished { run_id, outcome: RunOutcome::Abandoned, .. }) if run_id == &run.run_id)
    );
    assert!(matches!(
        added.next(),
        Some(SessionEvent::SystemMessage { content, .. }) if content.contains(FAST_COMMAND_NOTICE)
    ));
    assert!(added.next().is_none());
    assert_eq!(recovery_block(&after), None);
    let reboot = configured(chat.coordinator.resume_interrupted_runs()).await;
    assert_eq!(reboot.skipped, 1, "{:?}", reboot.refused);
    let again = configured(chat.coordinator.resume_session(&chat.key))
        .await
        .unwrap();
    assert_eq!(again.skipped, 1);
    assert_eq!(
        chat.events.load_head_seq(&chat.key).await.unwrap(),
        after.events.last().unwrap().seq
    );
    assert!(chat.observed.checks.lock().unwrap().is_empty());
    assert!(chat.observed.runs.lock().unwrap().is_empty());
    chat.switch("work", 0).await;
}

#[tokio::test]
async fn fast_command_requires_current_authority_and_an_intact_opening_before_repair() {
    let source = Chat::new().await;
    source.switch("work", 0).await;
    open_fast_command(source.events.clone(), source.key.clone(), proof("work", 1)).await;
    source.register("work", "bob").await;
    source.refused_unspent().await;
    let batch: Vec<_> = source
        .events
        .load_all_events(&source.key)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.event)
        .collect();
    let stale = Chat::new().await;
    stale.record(&batch).await;
    stale.refused_unspent().await;

    let missing = Chat::new().await;
    missing.switch("work", 0).await;
    let mut no_envelope = batch.clone();
    if let SessionEvent::RunStarted {
        envelope,
        workspace_evidence,
        ..
    } = &mut no_envelope[3]
    {
        *envelope = None;
        *workspace_evidence = Some(crate::session::events::WorkspaceEvidence::Unverified);
    }
    missing.record(&no_envelope).await;
    missing.refused_unspent().await;

    for index in 0..batch.len() {
        let chat = Chat::new().await;
        chat.switch("work", 0).await;
        let mut broken = batch.clone();
        match &mut broken[index] {
            SessionEvent::TurnStarted { turn_id, .. } => *turn_id = SEED,
            SessionEvent::SeedProvenance { source_run_id, .. } => {
                *source_run_id = Some("foreign".into())
            }
            SessionEvent::UserMessage { author_user_id, .. } => {
                *author_user_id = Some("bob".into())
            }
            SessionEvent::RunStarted {
                envelope: Some(env),
                ..
            } => env.human_turn_id = Some(SEED),
            SessionEvent::ToolCallRequested { turn_id, .. } => {
                *turn_id = SEED;
                if let SessionEvent::ToolExecutionTracked { key, .. } = &mut broken[index + 1] {
                    key.turn_id = SEED;
                }
            }
            SessionEvent::ToolExecutionTracked {
                operation_owner_user_id,
                ..
            } => {
                *operation_owner_user_id = Some("bob".into());
            }
            _ => panic!("unexpected fast command opening"),
        }
        chat.record(&broken).await;
        chat.refused_unspent().await;
    }
}

#[tokio::test]
async fn closing_a_fast_command_must_not_cover_a_later_user_input() {
    let chat = Chat::new().await;
    open_fast_command(chat.events.clone(), chat.key.clone(), proof("main", 0)).await;
    let snapshot = chat.events.load_recovery_events(&chat.key).await.unwrap();
    let parent = reduce_recovery_run(&snapshot).unwrap().open_run.unwrap();
    let inserted = TurnId::new_v4();
    let mut receipt = marker(
        inserted,
        Some(RunHandoff {
            input: HandoffInput::Steering,
            seed_turn_id: Some(inserted),
            ..proof("main", 0)
        }),
    );
    if let SessionEvent::SeedProvenance { source_run_id, .. } = &mut receipt {
        *source_run_id = Some(parent.run_id);
    }
    chat.record(&[receipt, user(inserted, Some("alice"))]).await;
    chat.refused_unspent().await;
}

#[tokio::test]
async fn fast_commands_never_resume_as_model_input_even_on_the_initial_binding() {
    for (agent, revision) in [("main", 0), ("work", 1)] {
        let chat = Chat::new().await;
        if revision != 0 {
            chat.switch("work", 0).await;
        }
        let saved = RunHandoff {
            input: HandoffInput::FastCommand,
            ..proof(agent, revision)
        };
        chat.started(Some(saved.clone())).await;
        chat.refused_unspent().await;
        chat.record(&[opening("resumed", Some(saved), None)]).await;
        chat.refused_unspent().await;
    }
}

#[tokio::test]
async fn an_initial_binding_cannot_drop_a_fast_command_seed_on_a_later_opening() {
    let chat = Chat::new().await;
    chat.started(Some(RunHandoff {
        input: HandoffInput::FastCommand,
        ..proof("main", 0)
    }))
    .await;
    chat.record(&[opening("resumed", None, None)]).await;
    chat.refused_unspent().await;
}

#[tokio::test]
async fn only_steering_from_the_finished_fast_command_can_resume_independently() {
    for parent in ["original", "unrelated"] {
        let chat = Chat::new().await;
        chat.switch("work", 0).await;
        chat.started(Some(RunHandoff {
            input: HandoffInput::FastCommand,
            ..proof("work", 1)
        }))
        .await;
        let inserted = TurnId::new_v4();
        let steering = RunHandoff {
            input: HandoffInput::Steering,
            seed_turn_id: Some(inserted),
            ..proof("work", 1)
        };
        let mut receipt = marker(inserted, Some(steering));
        if let SessionEvent::SeedProvenance { source_run_id, .. } = &mut receipt {
            *source_run_id = Some(parent.into());
        }
        chat.record(&[
            SessionEvent::RunFinished {
                run_id: "original".into(),
                outcome: RunOutcome::Completed,
                at: now_ms(),
            },
            receipt,
            user(inserted, Some("alice")),
        ])
        .await;
        if parent == "original" {
            let report = configured(chat.coordinator.resume_session(&chat.key))
                .await
                .unwrap();
            assert_eq!(report.resumed, 1, "{:?}", report.refused);
            chat.executed_as("work", Some(inserted));
        } else {
            chat.refused_unspent().await;
        }
    }
}

#[tokio::test]
async fn an_intervening_steer_does_not_replace_the_original_background_seed() {
    let chat = Chat::new().await;
    chat.switch("work", 0).await;
    let saved = Some(RunHandoff {
        input: HandoffInput::Unverified,
        ..proof("work", 1)
    });
    let inserted = TurnId::new_v4();
    chat.record(&[
        marker(SEED, saved.clone()),
        input(None),
        opening("original", saved, None),
        marker(
            inserted,
            Some(RunHandoff {
                input: HandoffInput::Steering,
                seed_turn_id: Some(inserted),
                ..proof("work", 1)
            }),
        ),
        user(inserted, Some("alice")),
    ])
    .await;
    let report = configured(chat.coordinator.resume_session(&chat.key))
        .await
        .unwrap();
    assert_eq!(report.resumed, 1, "{:?}", report.refused);
    chat.executed_as("work", Some(SEED));
}

#[tokio::test]
async fn queued_resume_uses_new_unanswered_steering_after_the_parent_finishes() {
    let chat = Chat::new().await;
    chat.switch("work", 0).await;
    chat.started(Some(proof("work", 1))).await;
    let (_, stale) = chat.events.load_run_markers().await.unwrap().pop().unwrap();
    let inserted = TurnId::new_v4();
    let steering = RunHandoff {
        input: HandoffInput::Steering,
        seed_turn_id: Some(inserted),
        ..proof("work", 1)
    };
    chat.record(&[
        SessionEvent::RunFinished {
            run_id: "original".into(),
            outcome: RunOutcome::Completed,
            at: now_ms(),
        },
        marker(inserted, Some(steering)),
        user(inserted, Some("alice")),
    ])
    .await;
    let mut report = ResumeReport::default();
    configured(
        chat.coordinator
            .resume_from_markers(&chat.key, &stale, false, &mut report),
    )
    .await;
    assert_eq!(report.skipped, 0);
    assert_eq!(report.resumed, 1, "{:?}", report.refused);
    chat.executed_as("work", Some(inserted));
}

#[tokio::test]
async fn queued_resume_observes_attempts_spent_after_the_marker_scan() {
    let chat = Chat::new().await;
    chat.switch("work", 0).await;
    chat.started(Some(proof("work", 1))).await;
    let (_, stale) = chat.events.load_run_markers().await.unwrap().pop().unwrap();
    for attempt in 1..=chat.coordinator.config.max_attempts {
        chat.record(&[SessionEvent::ResumeAttempted { target: 3, attempt }])
            .await;
    }
    let mut report = ResumeReport::default();
    configured(
        chat.coordinator
            .resume_from_markers(&chat.key, &stale, false, &mut report),
    )
    .await;
    assert_eq!(report.abandoned, 0);
    assert!(
        matches!(
            report.refused.as_slice(),
            [(_, ResumeRefusal::Policy(HoldReason::AttemptLimit))]
        ),
        "{:?}",
        report.refused
    );
    assert!(chat.observed.runs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn missing_stale_or_wrong_owner_evidence_never_spends_an_attempt() {
    for handoff in [
        None,
        Some(proof("main", 0)),
        Some(proof("work", 2)),
        Some(RunHandoff {
            owner_user_id: "mallory".into(),
            ..proof("main", 2)
        }),
    ] {
        let chat = Chat::new().await;
        chat.switch("work", 0).await;
        chat.switch("main", 1).await;
        chat.started(handoff).await;
        chat.refused_unspent().await;
    }
}

#[tokio::test]
async fn unanswered_recovers_only_the_actual_seeds_handoff() {
    for (handoff, matching) in [
        (Some(proof("work", 1)), true),
        (None, false),
        (
            Some(RunHandoff {
                seed_turn_id: Some(TurnId::new_v4()),
                ..proof("work", 1)
            }),
            false,
        ),
    ] {
        let chat = Chat::new().await;
        chat.switch("work", 0).await;
        chat.record(&[
            marker(TurnId::new_v4(), Some(proof("work", 1))),
            marker(SEED, handoff),
            input(None),
        ])
        .await;
        if matching {
            let report = configured(chat.coordinator.resume_session(&chat.key))
                .await
                .unwrap();
            assert_eq!(report.resumed, 1, "{:?}", report.refused);
            chat.executed_as("work", Some(SEED));
        } else {
            chat.refused_unspent().await;
        }
    }
}

#[tokio::test]
async fn interrupted_recovery_requires_the_matching_input_before_run_started() {
    let saved = || Some(proof("work", 1));
    for events in [
        vec![start(saved())],
        vec![
            marker(SEED, saved()),
            input(Some("mallory")),
            start(saved()),
        ],
        vec![marker(SEED, saved()), start(saved()), input(None)],
        vec![
            marker(SEED, Some(proof("main", 0))),
            input(None),
            start(saved()),
        ],
        vec![
            marker(SEED, saved()),
            input(None),
            start(Some(RunHandoff {
                seed_turn_id: None,
                ..proof("work", 1)
            })),
        ],
    ] {
        let chat = Chat::new().await;
        chat.switch("work", 0).await;
        chat.record(&events).await;
        chat.refused_unspent().await;
    }
}

#[tokio::test]
async fn replay_checks_the_bound_agent_and_rechecks_after_revocation() {
    let chat = Chat::new().await;
    chat.switch("work", 0).await;
    chat.started(Some(proof("work", 1))).await;
    let candidate = append_candidate(
        &chat.events,
        &chat.key,
        ToolExecutionKey {
            turn_id: TurnId::new_v4(),
            call_id: "read".into(),
        },
        "read",
        serde_json::json!({}),
        ToolCallIdentity {
            schema_version: SCHEMA_VERSION,
            revision: 1,
            replay_policy: ReplayPolicy::Safe,
            replay_contract_fingerprint: Some(
                ReplayContractFingerprint::parse(&format!("v1:{}", "b".repeat(64))).unwrap(),
            ),
        },
    )
    .await;
    let snapshot = chat.events.load_recovery_events(&chat.key).await.unwrap();
    let reduction = reduce_recovery_run(&snapshot).unwrap();
    let plan = plan_resume(reduction.open_run.as_ref(), None, &|_| false);
    assert!(chat
        .coordinator
        .authorize_replay(&chat.key, &candidate, &plan)
        .await
        .is_some());
    chat.register("work", "bob").await;
    assert!(chat
        .coordinator
        .authorize_replay(&chat.key, &candidate, &plan)
        .await
        .is_none());
    assert_eq!(
        *chat.observed.checks.lock().unwrap(),
        vec![(String::from("work"), String::from("work"))]
    );
    chat.refused_unspent().await;
}
