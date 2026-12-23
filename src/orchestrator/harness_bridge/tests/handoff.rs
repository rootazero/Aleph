use super::*;
use crate::gateway::handoff::{AdmittedTurn, HandoffFixture};
use crate::orchestrator::{build_sandbox_factory, FlowRegistry, FlowRequest, Orchestrator};
use crate::session::events::RunEnvelopeSnapshot;
use aleph_protocol::chat_handoff::SwitchAgent;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

async fn switch_back(fixture: &HandoffFixture) -> AdmittedTurn {
    crate::gateway::caller_identity::with_verified_caller_identity(
        Some("member".into()),
        Some("alice".into()),
        true,
        None,
        Some("alice".into()),
        async {
            let service = fixture.service();
            service
                .switch_agent(SwitchAgent {
                    session_key: fixture.key.to_key_string(),
                    agent_id: "main".into(),
                    expected_revision: 1,
                    request_id: "switch-back".into(),
                })
                .await
                .unwrap();
            service.admit_turn(&fixture.key, Some(2)).await.unwrap()
        },
    )
    .await
}

#[derive(Default)]
struct RefusingProvider(AtomicBool);

impl AiProvider for RefusingProvider {
    fn process<'a>(
        &'a self,
        _payload: crate::providers::adapter::RequestPayload<'a>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                > + Send
                + 'a,
        >,
    > {
        self.0.store(true, Ordering::SeqCst);
        Box::pin(async {
            Err(crate::providers::MockError::Authentication("fixture".into()).into())
        })
    }
    fn name(&self) -> &str {
        "handoff-fixture"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

async fn dispatch(
    service: Arc<dyn SessionService>,
    turn: AdmittedTurn,
    accepted_run: &str,
    run: &str,
    key: &SessionKey,
    input: FlowInput,
) -> bool {
    let agent = turn.execution_key.agent_id().to_owned();
    let spec = probe_spec(&agent);
    let agents = Arc::new(AgentRegistry::new());
    agents.register(crate::agents::AgentDef::new(
        &agent,
        crate::agents::AgentMode::Primary,
    ));
    let provider = Arc::new(RefusingProvider::default());
    let orch = Orchestrator::new(
        Arc::new(FlowRegistry::new(HashMap::from([(
            spec.id.clone(),
            spec.clone(),
        )]))),
        Arc::new(HashMap::from([(agent.clone(), spec.id.clone())])),
        service.clone(),
        build_sandbox_factory(Arc::new(|_| {
            Ok(Arc::new(crate::sandbox::factory::NoopSandbox))
        })),
        Arc::new(runner_with_default_provider(
            service,
            agents,
            provider.clone(),
        )),
    );
    let mut envelope = crate::thinker::TurnEnvelope::none();
    envelope.human_turn = !matches!(input, FlowInput::Resume);
    let request = FlowRequest {
        flow_id: None,
        agent_id: agent,
        run_id: run.into(),
        input,
        channel: None,
        session_hint: Some(key.to_key_string()),
        scope: crate::scope::FlowScope::unscoped(),
        parent_session: None,
        depth: 0,
        tool_service: None,
        trace_sink: None,
        event_tx: None,
        interaction_manifest: None,
        workspace_override: None,
        max_iterations_override: None,
        transient_context: None,
        think_level: None,
        envelope,
        model_directive: None,
        telecom_public: None,
    };
    let handle = AdmittedTurn::scope(Some(turn), accepted_run.into(), orch.dispatch(request))
        .await
        .unwrap();
    assert_eq!(handle.session_key, key.to_key_string());
    assert!(handle.completion.await.unwrap().is_err());
    provider.0.load(Ordering::SeqCst)
}

#[tokio::test]
async fn handoff_survives_spawn_and_return_to_main_before_any_final_meta() {
    // Both switches must see the same event log as the orchestrator.
    let service = crate::session::in_process::install_test_session_service();
    let (fixture, turn) = HandoffFixture::switched().await;
    let key = fixture.key.clone();
    let away_key = turn.execution_key.clone();
    for run in ["away", "back"] {
        let turn = if run == "away" {
            turn.clone()
        } else {
            switch_back(&fixture).await
        };
        assert!(
            dispatch(
                service.clone(),
                turn,
                run,
                run,
                &key,
                FlowInput::Multimodal(vec![text("secret-body")])
            )
            .await
        );
    }
    let events = service.get_events(&key, None, None).await.unwrap();
    let users: Vec<_> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::UserMessage {
                turn_id,
                synthetic: false,
                ..
            } => Some(*turn_id),
            _ => None,
        })
        .collect();
    assert_eq!(users.len(), 2);
    assert_ne!(users[0], users[1]);
    let seeds: Vec<_> = events
        .iter()
        .filter_map(|record| match &record.event {
            event @ SessionEvent::SeedProvenance { source_run_id, .. } => Some((
                source_run_id.as_deref(),
                serde_json::to_value(event).unwrap()["handoff"].clone(),
            )),
            _ => None,
        })
        .collect();
    let starts: Vec<_> = events
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::RunStarted {
                envelope: Some(snapshot),
                ..
            } => {
                let value = serde_json::to_value(snapshot).unwrap();
                assert_eq!(value["human_turn_id"], value["handoff"]["seed_turn_id"]);
                Some(value["handoff"].clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [
            json!({"agent_id":"second", "revision":1, "owner_user_id":"alice", "input":"human", "seed_turn_id":users[0]}),
            json!({"agent_id":"main", "revision":2, "owner_user_id":"alice", "input":"human", "seed_turn_id":users[1]})
        ]
    );
    assert_eq!(
        seeds,
        [
            (Some("away"), starts[0].clone()),
            (Some("back"), starts[1].clone())
        ]
    );
    assert!(service
        .get_events(&away_key, None, None)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn handoff_ignores_unrelated_run_wrong_chat_and_forged_body() {
    let (fixture, turn) = HandoffFixture::switched().await;
    for (run, key) in [
        ("other", fixture.key.clone()),
        ("accepted", SessionKey::desktop_chat("main", "elsewhere")),
    ] {
        let service = fresh_service();
        let input = FlowInput::Prompt(
            json!({"handoff":{"agent_id":"second", "revision":1, "owner_user_id":"forged"}})
                .to_string(),
        );
        dispatch(service.clone(), turn.clone(), "accepted", run, &key, input).await;
        let events = service.get_events(&key, None, None).await.unwrap();
        let markers: Vec<_> = events
            .iter()
            .filter(|record| {
                matches!(
                    record.event,
                    SessionEvent::RunStarted { .. } | SessionEvent::SeedProvenance { .. }
                )
            })
            .collect();
        assert_eq!(markers.len(), 2);
        for record in markers {
            let value = serde_json::to_value(&record.event).unwrap();
            assert!(value.get("handoff").is_none() && value["envelope"].get("handoff").is_none());
        }
    }
}

#[tokio::test]
async fn handoff_seed_proves_the_unanswered_turn_even_if_start_cannot_be_written() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER fail_start BEFORE INSERT ON session_events
         WHEN NEW.event_type = 'run_started'
         BEGIN SELECT RAISE(ABORT, 'start unavailable'); END;",
    )
    .unwrap();
    let service = Arc::new(InProcessActorSessionService::new(Arc::new(
        SqliteEventStore::new(conn),
    )));
    let (fixture, turn) = HandoffFixture::switched().await;
    let key = fixture.key.clone();
    let called = dispatch(
        service.clone(),
        turn.clone(),
        "accepted",
        "accepted",
        &key,
        FlowInput::History {
            turns: vec![],
            prompt: "secret-body".into(),
        },
    )
    .await;
    assert!(!called);
    let events = service.get_events(&key, None, None).await.unwrap();
    let user = events
        .iter()
        .find(|r| matches!(r.event, SessionEvent::UserMessage { .. }))
        .unwrap();
    let marker = crate::session::reduction::unanswered_seed_marker(&events, user.seq).unwrap();
    let value = serde_json::to_value(marker).unwrap();
    assert_eq!(value["source_run_id"], "accepted");
    assert_eq!(
        value["handoff"],
        json!({"agent_id":"second", "revision":1, "owner_user_id":"alice", "input":"human", "seed_turn_id":value["turn_id"]})
    );
    assert!(!value.to_string().contains("secret-body"));
}

#[tokio::test]
async fn handoff_resume_preserves_seed_without_claiming_another_human_turn() {
    let service = fresh_service();
    let (_fixture, mut turn) = HandoffFixture::switched().await;
    let key = turn.chat_key.clone();
    assert!(
        dispatch(
            service.clone(),
            turn.clone(),
            "first",
            "first",
            &key,
            FlowInput::History {
                turns: vec![],
                prompt: "original".into()
            }
        )
        .await
    );
    let events = service.get_events(&key, None, None).await.unwrap();
    let seed = events
        .iter()
        .find_map(|r| match &r.event {
            SessionEvent::UserMessage {
                turn_id,
                synthetic: false,
                ..
            } => Some(*turn_id),
            _ => None,
        })
        .unwrap();
    assert!(events
        .iter()
        .any(|r| matches!(&r.event, SessionEvent::RunStarted {
        envelope: Some(snapshot), ..
    } if snapshot.human_turn_id == Some(seed))));
    let original = events
        .iter()
        .find_map(|row| match &row.event {
            SessionEvent::SeedProvenance { handoff, .. } => handoff.clone(),
            _ => None,
        })
        .unwrap();
    turn.seed_turn_id = Some(seed);
    assert!(
        dispatch(
            service.clone(),
            turn,
            "resumed",
            "resumed",
            &key,
            FlowInput::Resume
        )
        .await
    );
    let events = service.get_events(&key, None, None).await.unwrap();
    let snapshot = events
        .iter()
        .find_map(|r| match &r.event {
            SessionEvent::RunStarted {
                run_id,
                envelope: Some(snapshot),
                ..
            } if run_id == "resumed" => Some(snapshot),
            _ => None,
        })
        .unwrap();
    assert_eq!(snapshot.human_turn_id, None);
    assert_eq!(snapshot.handoff.as_ref(), Some(&original));
    assert_eq!(
        serde_json::to_value(snapshot).unwrap()["handoff"]["seed_turn_id"],
        json!(seed)
    );
    assert_eq!(
        events
            .iter()
            .filter(|r| matches!(r.event, SessionEvent::UserMessage { .. }))
            .count(),
        1
    );
}

#[test]
fn handoff_is_optional_on_old_logs_and_counts_as_a_run_fact() {
    let old: RunEnvelopeSnapshot = serde_json::from_value(json!({})).unwrap();
    assert!(old.is_empty());
    assert_eq!(serde_json::to_value(old).unwrap(), json!({}));
    let value = json!({"handoff":{"agent_id":"main", "revision":2, "owner_user_id":"owner"}});
    let snapshot: RunEnvelopeSnapshot = serde_json::from_value(value.clone()).unwrap();
    assert!(!snapshot.is_empty());
    assert_eq!(serde_json::to_value(snapshot).unwrap(), value);
}

#[tokio::test]
async fn handoff_directory_and_retry_reuse_the_same_run_after_switch_back() {
    let service = crate::session::in_process::install_test_session_service();
    let (fixture, _) = HandoffFixture::switched().await;
    let turn = switch_back(&fixture).await;
    let key = &turn.chat_key;
    for input in [
        FlowInput::History {
            turns: vec![],
            prompt: "once".into(),
        },
        FlowInput::Resume,
        FlowInput::Resume,
    ] {
        assert!(dispatch(service.clone(), turn.clone(), "same", "same", key, input).await);
    }
    let rows = service.get_events(key, None, None).await.unwrap();
    let users: Vec<_> = rows
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::UserMessage {
                turn_id,
                synthetic: false,
                ..
            } => Some(*turn_id),
            _ => None,
        })
        .collect();
    assert_eq!(users.len(), 1);
    let starts: Vec<_> = rows
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::RunStarted {
                envelope: Some(snapshot),
                ..
            } => Some(snapshot),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 3);
    let proof = starts[0].handoff.as_ref().unwrap();
    assert_eq!(proof.seed_turn_id, Some(users[0]));
    assert_eq!(starts[0].human_turn_id, Some(users[0]));
    for start in &starts[1..] {
        assert_eq!(start.handoff.as_ref(), Some(proof));
        assert_eq!(start.human_turn_id, None);
    }
}

#[tokio::test]
async fn handoff_resume_rejects_a_foreign_run_without_an_explicit_seed() {
    let service = fresh_service();
    let (fixture, turn) = HandoffFixture::switched().await;
    assert!(
        dispatch(
            service.clone(),
            turn.clone(),
            "first",
            "first",
            &fixture.key,
            FlowInput::Multimodal(vec![text("question")])
        )
        .await
    );
    assert!(
        !dispatch(
            service.clone(),
            turn,
            "other",
            "other",
            &fixture.key,
            FlowInput::Resume
        )
        .await
    );
    assert!(!service
        .get_events(&fixture.key, None, None)
        .await
        .unwrap()
        .iter()
        .any(
            |row| matches!(&row.event, SessionEvent::RunStarted {run_id,..} if run_id == "other")
        ));
}
